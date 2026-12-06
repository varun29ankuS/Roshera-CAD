//! Sketch operations — trim / extend / offset / mirror / patterns
//! (SKETCH-DCM #45 Slice 6, spec §3.4).
//!
//! Design contract shared by every op:
//!
//! 1. **Validate first, mutate second.** A typed refusal
//!    ([`SketchOpError`]) must leave the sketch byte-identical — all
//!    geometry computation and support checks run before the first
//!    entity is created or deleted.
//! 2. **Maintained, not one-shot.** Each op mints the constraints
//!    that make the solver PRESERVE its result: trim/extend mint
//!    `PointOnCurve` contact at the cut/extension, offset mints the
//!    Slice-6-enforced `Offset`/`OffsetDistance` pairs, mirror mints
//!    `Symmetric` (+ `Equal` radius), patterns mint the
//!    `Equal`-chain / `Distance`-spacing / `Angle`-spoke web the
//!    Slice-2/3 decomposition handles well.
//! 3. **Provenance from day one.** Every minted entity records an
//!    [`EntityProvenance`] on the sketch (persistent-ids campaign #11
//!    note: the 3D pattern ops shipped without lineage — the 2D ops
//!    must not repeat that debt).
//! 4. **Re-certifiable.** Ops leave the sketch in a state
//!    `certify_sketch` / `analyze_dofs` account for exactly; the
//!    slice gates hand-count the DOF arithmetic.
//!
//! Scope boundaries (typed refusals, spec §3.4 / §3.6): offset
//! handles line/arc loops and lone circles — NURBS/ellipse offset
//! approximation is out of scope; patterns maintain point/circle
//! instances (the hole-pattern flagship); mirror requires a
//! construction axis and shared-endpoint arcs.

use super::constraints::{
    Constraint, ConstraintId, ConstraintPriority, ConstraintType, DimensionalConstraint, EntityRef,
    GeometricConstraint,
};
use super::line2d::LineGeometry;
use super::sketch_topology::{AnalyticLoop, ProfileEdge, ProfileExtractor, SketchTopology};
use super::{
    Arc2d, Circle2d, Line2d, Line2dId, Point2d, Point2dId, Sketch, Sketch2dError, Tolerance2d,
    Vector2d,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

/// Positional tolerance for op-level joins and interior filtering.
/// Sketch ops work on user-scale geometry (millimetre-class), so this
/// sits well above f64 noise and well below any feature size.
const OP_EPS: f64 = 1e-9;
/// Join tolerance for tangent-continuous offset corners: natural
/// offset endpoints closer than this share one junction point.
const JOIN_EPS: f64 = 1e-6;

// ── Outcome model ───────────────────────────────────────────────────

/// Which sketch operation minted an entity / produced an outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SketchOpKind {
    Trim,
    Extend,
    Offset,
    Mirror,
    LinearPattern,
    CircularPattern,
    /// Instances along a spline/arc rail (SKETCH-DCM #45 Slice 7).
    CurvePattern,
    /// Vogel phyllotaxis spiral: r = c·√n, θ stepped by the exact
    /// golden angle (SKETCH-DCM #45 Slice 7 — biomimicry).
    PhyllotaxisPattern,
    /// A sketch corner rounded by a tangent arc.
    Fillet,
    /// A sketch corner cut straight across.
    Chamfer,
    /// A straight slot: two semicircular ends joined by tangent lines.
    Slot,
    /// A rectangle with every corner rounded by a tangent arc.
    RoundedRectangle,
}

/// Op lineage of one minted entity (stored on the sketch, queryable
/// via [`Sketch::provenance_of`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityProvenance {
    /// The operation that minted the entity.
    pub op: SketchOpKind,
    /// The source entity it derives from (`None` for support geometry
    /// with no single source, e.g. offset corner arcs and pattern
    /// guide lines).
    pub source: Option<EntityRef>,
    /// Pattern instance index (1-based; the source itself is
    /// instance 0). `None` outside patterns.
    pub instance: Option<usize>,
}

/// One constraint that survived a trim by RE-APPLICATION (SKETCH-DCM
/// #45 follow-ups A — Slice-6 residual 9): the original constraint on
/// the trimmed entity was removed with it, and an equivalent
/// maintenance clone was minted on a surviving segment because the
/// relation it encodes pins the CARRIER (infinite line / full
/// circle), which trim preserves.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReappliedConstraint {
    /// The removed original.
    pub original: ConstraintId,
    /// The maintenance clone minted in its place.
    pub minted: ConstraintId,
    /// The surviving entity the clone now targets.
    pub entity: EntityRef,
}

/// Typed result of a sketch operation: everything an agent (or the
/// timeline event) needs to know about what changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchOpOutcome {
    /// The operation performed.
    pub op: SketchOpKind,
    /// Entities minted by the op, in creation order.
    pub created: Vec<EntityRef>,
    /// Entities removed (trim targets, pruned orphan endpoints).
    pub deleted: Vec<EntityRef>,
    /// Entities mutated in place (extend's line + moved endpoint).
    pub modified: Vec<EntityRef>,
    /// Maintenance constraints minted by the op.
    pub constraints_added: Vec<ConstraintId>,
    /// Constraints GENUINELY dropped: they referenced a deleted entity
    /// and their relation is extent-bound (Length, Midpoint, a
    /// PointOnCurve whose point rode the removed span, …), so no
    /// honest re-application onto a survivor exists. Carrier-invariant
    /// constraints are re-applied instead and reported in
    /// [`Self::constraints_reapplied`] (SKETCH-DCM #45 follow-ups A).
    pub constraints_removed: Vec<ConstraintId>,
    /// Constraints re-applied onto surviving entities (trim).
    #[serde(default)]
    pub constraints_reapplied: Vec<ReappliedConstraint>,
    /// Provenance records minted (mirrors what was stored on the
    /// sketch, so the caller need not re-query).
    pub provenance: Vec<(EntityRef, EntityProvenance)>,
}

impl SketchOpOutcome {
    fn new(op: SketchOpKind) -> Self {
        Self {
            op,
            created: Vec::new(),
            deleted: Vec::new(),
            modified: Vec::new(),
            constraints_added: Vec::new(),
            constraints_removed: Vec::new(),
            constraints_reapplied: Vec::new(),
            provenance: Vec::new(),
        }
    }
}

/// Typed refusals — an op either fully applies or reports exactly why
/// it cannot, leaving the sketch untouched.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SketchOpError {
    /// A referenced entity does not exist in the sketch.
    #[error("{op}: entity not found: {entity}")]
    EntityNotFound { op: &'static str, entity: String },
    /// The entity kind (or its configuration) is outside the op's
    /// honest envelope.
    #[error("{op}: unsupported: {reason}")]
    Unsupported { op: &'static str, reason: String },
    /// The op needs an intersection that does not exist.
    #[error("{op}: no intersection: {reason}")]
    NoIntersection { op: &'static str, reason: String },
    /// A scalar input is out of domain.
    #[error("{op}: invalid parameter {parameter}: {reason}")]
    InvalidParameter {
        op: &'static str,
        parameter: &'static str,
        reason: String,
    },
    /// The offset distance exceeds what the loop's local feature
    /// sizes admit (an edge or arc would vanish or invert).
    #[error("offset: distance {distance} exceeds local feature size: {reason}")]
    OffsetTooLarge { distance: f64, reason: String },
    /// Mirror requires a construction-line axis (spec §3.4).
    #[error("{op}: the axis must be a construction line")]
    AxisNotConstruction { op: &'static str },
    /// The offset result would self-intersect: two NON-ADJACENT result
    /// segments cross (SKETCH-DCM #45 follow-ups A — the edge-level
    /// inversion/vanish checks are local; this is the global guard
    /// closing Slice-6 residual 3). Never emitted for adjacent
    /// segments, which share a junction by construction.
    #[error("offset: result self-intersects: {first} crosses {second}")]
    SelfIntersecting { first: String, second: String },
    /// A kernel-level failure while materialising the result.
    #[error(transparent)]
    Sketch(#[from] Sketch2dError),
}

// ── Shared curve utilities ──────────────────────────────────────────

/// Materialised op-level curve of an entity, read from LIVE geometry
/// (shared endpoints / centers resolve through their points).
#[derive(Debug, Clone)]
enum OpCurve {
    Segment {
        a: Point2d,
        b: Point2d,
    },
    Arc(Arc2d),
    Circle {
        c: Point2d,
        r: f64,
    },
    /// A B-spline or NURBS: crossings are found numerically (fine
    /// sampling, then refined by alternating projection).
    Spline(super::Spline2d),
}

/// Samples per spline when looking for its crossings.
const SPLINE_SAMPLES: usize = 256;

/// `(parameter, point)` samples along a spline, ends included.
fn spline_samples(sp: &super::Spline2d) -> Vec<(f64, Point2d)> {
    let (u0, u1) = sp.parameter_range();
    (0..=SPLINE_SAMPLES)
        .filter_map(|i| {
            let u = u0 + (u1 - u0) * i as f64 / SPLINE_SAMPLES as f64;
            sp.evaluate(u.min(u1)).ok().map(|p| (u, p))
        })
        .collect()
}

/// The point of `curve`'s carrier nearest `p` (for a spline, of the curve).
fn project_onto(curve: &OpCurve, p: &Point2d) -> Point2d {
    match curve {
        OpCurve::Segment { a, b } => {
            let t = seg_param(a, b, p);
            Point2d::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
        }
        OpCurve::Arc(arc) => radial(&arc.center, arc.radius, p),
        OpCurve::Circle { c, r } => radial(c, *r, p),
        OpCurve::Spline(sp) => spline_project(sp, p).map(|(q, _)| q).unwrap_or(*p),
    }
}

/// The point of a spline nearest `p`, and its parameter, to full
/// precision: the kernel's coarse search for a start, then Newton on
/// f(u) = (C(u) - p) . C'(u) with f' = |C'|^2 + (C - p) . C'' (first and
/// second derivatives), kept inside the parameter range.
fn spline_project(sp: &super::Spline2d, p: &Point2d) -> Result<(Point2d, f64), SketchOpError> {
    let (u0, u1) = sp.parameter_range();
    let (_, mut u) = sp.closest_point(p, &Tolerance2d::default())?;
    for _ in 0..60 {
        let (c, d1, d2) = sp.derivatives2(u)?;
        let r = Vector2d::from_points(p, &c);
        let f = r.dot(&d1);
        let df = d1.magnitude_squared() + r.dot(&d2);
        if df.abs() < 1e-300 {
            break;
        }
        let next = (u - f / df).clamp(u0, u1);
        let moved = (next - u).abs();
        u = next;
        if moved < 1e-15 {
            break;
        }
    }
    Ok((sp.evaluate(u)?, u))
}

fn radial(c: &Point2d, r: f64, p: &Point2d) -> Point2d {
    let d = Vector2d::from_points(c, p);
    let m = d.magnitude();
    if m < OP_EPS {
        return Point2d::new(c.x + r, c.y);
    }
    Point2d::new(c.x + d.x / m * r, c.y + d.y / m * r)
}

/// The curve as straight pieces (a spline's samples; anything else as is).
fn pieces_of(curve: &OpCurve) -> Vec<OpCurve> {
    match curve {
        OpCurve::Spline(sp) => spline_samples(sp)
            .windows(2)
            .map(|w| OpCurve::Segment {
                a: w[0].1,
                b: w[1].1,
            })
            .collect(),
        other => vec![other.clone()],
    }
}

/// Crossings of two curves at least one of which is a spline: found on
/// their fine samples, then each refined by alternating projection onto
/// the two curves until it lies on both (a crossing the refinement cannot
/// pin to both curves is dropped, never reported approximately).
fn spline_intersections(
    a: &OpCurve,
    b: &OpCurve,
    op: &'static str,
) -> Result<Vec<Point2d>, SketchOpError> {
    let mut raw = Vec::new();
    for pa in pieces_of(a) {
        for pb in pieces_of(b) {
            raw.extend(intersections(&pa, &pb, op)?);
        }
    }
    let mut out: Vec<Point2d> = Vec::new();
    for mut p in raw {
        let mut on_both = false;
        for _ in 0..200 {
            let q = project_onto(b, &project_onto(a, &p));
            let moved = q.distance_to(&p);
            p = q;
            if moved < 1e-13 {
                break;
            }
        }
        let p = project_onto(a, &p);
        if p.distance_to(&project_onto(b, &p)) < 1e-9 && on_extent(a, &p) && on_extent(b, &p) {
            on_both = true;
        }
        if on_both && !out.iter().any(|q| q.distance_to(&p) < 1e-7) {
            out.push(p);
        }
    }
    Ok(out)
}

fn norm_angle(a: f64) -> f64 {
    a.rem_euclid(TAU)
}

/// CCW sweep from `a0` to `a1` in [0, 2π).
fn ccw_sweep(a0: f64, a1: f64) -> f64 {
    (a1 - a0).rem_euclid(TAU)
}

fn op_curve(
    sketch: &Sketch,
    entity: &EntityRef,
    op: &'static str,
) -> Result<OpCurve, SketchOpError> {
    match entity {
        EntityRef::Line(id) => {
            let entry = sketch
                .lines()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: entity.to_string(),
                })?;
            // Live endpoint positions when the segment is derived from
            // shared points; the stored segment otherwise.
            if let Some((sa, sb)) = entry.endpoints {
                drop(entry);
                let a = sketch
                    .get_point(&sa)
                    .ok_or_else(|| SketchOpError::EntityNotFound {
                        op,
                        entity: sa.to_string(),
                    })?;
                let b = sketch
                    .get_point(&sb)
                    .ok_or_else(|| SketchOpError::EntityNotFound {
                        op,
                        entity: sb.to_string(),
                    })?;
                return Ok(OpCurve::Segment { a, b });
            }
            match &entry.geometry {
                LineGeometry::Segment(seg) => Ok(OpCurve::Segment {
                    a: seg.start,
                    b: seg.end,
                }),
                _ => Err(SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{entity} is an unbounded line (ray/infinite); ops need a segment"
                    ),
                }),
            }
        }
        EntityRef::Arc(id) => {
            let entry = sketch
                .arcs()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: entity.to_string(),
                })?;
            Ok(OpCurve::Arc(entry.arc))
        }
        EntityRef::Circle(id) => {
            let entry = sketch
                .circles()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: entity.to_string(),
                })?;
            let r = entry.circle.radius;
            drop(entry);
            let c =
                sketch
                    .circle_center_position(id)
                    .ok_or_else(|| SketchOpError::EntityNotFound {
                        op,
                        entity: entity.to_string(),
                    })?;
            Ok(OpCurve::Circle { c, r })
        }
        EntityRef::Spline(id) => {
            let entry = sketch
                .splines()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: entity.to_string(),
                })?;
            Ok(OpCurve::Spline(entry.spline.clone()))
        }
        other => Err(SketchOpError::Unsupported {
            op,
            reason: format!(
                "{other} is not a trim/extend curve (supported: line segment, arc, circle, spline)"
            ),
        }),
    }
}

/// Unclamped carrier parameter of `p` projected onto segment (a, b)
/// (t = 0 at `a`, 1 at `b`).
fn seg_param(a: &Point2d, b: &Point2d, p: &Point2d) -> f64 {
    let d = Vector2d::from_points(a, b);
    let len2 = d.magnitude_squared();
    if len2 < OP_EPS * OP_EPS {
        return 0.0;
    }
    Vector2d::from_points(a, p).dot(&d) / len2
}

/// Whether `p` lies within the curve's own extent (assumes `p` is on
/// the carrier).
fn on_extent(curve: &OpCurve, p: &Point2d) -> bool {
    match curve {
        OpCurve::Segment { a, b } => {
            let t = seg_param(a, b, p);
            (-OP_EPS..=1.0 + OP_EPS).contains(&t)
        }
        OpCurve::Arc(arc) => arc.contains_angle(arc.center.angle_to(p)),
        OpCurve::Circle { .. } => true,
        // Within its own parameter range by construction (a projection
        // onto the curve never leaves it).
        OpCurve::Spline(_) => true,
    }
}

fn carrier_circle(curve: &OpCurve, op: &'static str) -> Result<Circle2d, SketchOpError> {
    let (c, r) = match curve {
        OpCurve::Arc(arc) => (arc.center, arc.radius),
        OpCurve::Circle { c, r } => (*c, *r),
        OpCurve::Segment { .. } | OpCurve::Spline(_) => {
            return Err(SketchOpError::Unsupported {
                op,
                reason: "internal: this curve has no carrier circle".to_string(),
            })
        }
    };
    Circle2d::new(c, r).map_err(SketchOpError::from)
}

/// Extent-respecting intersection points of two op curves.
fn intersections(
    a: &OpCurve,
    b: &OpCurve,
    op: &'static str,
) -> Result<Vec<Point2d>, SketchOpError> {
    if matches!(a, OpCurve::Spline(_)) || matches!(b, OpCurve::Spline(_)) {
        return spline_intersections(a, b, op);
    }
    let carrier_points: Vec<Point2d> = match (a, b) {
        (OpCurve::Segment { a: a0, b: a1 }, OpCurve::Segment { a: b0, b: b1 }) => {
            let d1 = Vector2d::from_points(a0, a1);
            let d2 = Vector2d::from_points(b0, b1);
            let cross = d1.cross(&d2);
            if cross.abs() < OP_EPS {
                Vec::new() // parallel carriers
            } else {
                let dp = Vector2d::from_points(a0, b0);
                let t = dp.cross(&d2) / cross;
                vec![Point2d::new(a0.x + t * d1.x, a0.y + t * d1.y)]
            }
        }
        (OpCurve::Segment { a: s0, b: s1 }, other) | (other, OpCurve::Segment { a: s0, b: s1 }) => {
            let circle = carrier_circle(other, op)?;
            let dir = Vector2d::from_points(s0, s1);
            circle.intersect_line(s0, &dir).unwrap_or_default()
        }
        (ca, cb) => {
            let c1 = carrier_circle(ca, op)?;
            let c2 = carrier_circle(cb, op)?;
            c1.intersect_circle(&c2).unwrap_or_default()
        }
    };
    Ok(carrier_points
        .into_iter()
        .filter(|p| on_extent(a, p) && on_extent(b, p))
        .collect())
}

/// Is the point referenced by any surviving entity or constraint (or
/// pinned by the user)? Used by trim's orphan pruning.
fn point_in_use(sketch: &Sketch, pid: &Point2dId) -> bool {
    if let Some(p) = sketch.points().get(pid) {
        if p.is_fixed {
            return true;
        }
    } else {
        return false;
    }
    if sketch
        .lines()
        .iter()
        .any(|e| matches!(e.endpoints, Some((a, b)) if a == *pid || b == *pid))
    {
        return true;
    }
    if sketch.arcs().iter().any(|e| {
        matches!(e.endpoints, Some((a, b)) if a == *pid || b == *pid)
            || e.center_point == Some(*pid)
    }) {
        return true;
    }
    if sketch
        .circles()
        .iter()
        .any(|e| e.center_point == Some(*pid))
    {
        return true;
    }
    !sketch
        .get_constraints_by_entity(&EntityRef::Point(*pid))
        .is_empty()
}

fn mint_point(
    sketch: &Sketch,
    pos: Point2d,
    op: SketchOpKind,
    source: Option<EntityRef>,
    instance: Option<usize>,
    outcome: &mut SketchOpOutcome,
) -> Point2dId {
    let id = sketch.add_point(pos);
    let eref = EntityRef::Point(id);
    let prov = EntityProvenance {
        op,
        source,
        instance,
    };
    sketch.set_provenance(eref, prov.clone());
    outcome.created.push(eref);
    outcome.provenance.push((eref, prov));
    id
}

fn record_created(
    sketch: &Sketch,
    eref: EntityRef,
    op: SketchOpKind,
    source: Option<EntityRef>,
    instance: Option<usize>,
    outcome: &mut SketchOpOutcome,
) {
    let prov = EntityProvenance {
        op,
        source,
        instance,
    };
    sketch.set_provenance(eref, prov.clone());
    outcome.created.push(eref);
    outcome.provenance.push((eref, prov));
}

fn mint_constraint(
    sketch: &Sketch,
    constraint: Constraint,
    outcome: &mut SketchOpOutcome,
) -> ConstraintId {
    let id = sketch.add_constraint(constraint);
    outcome.constraints_added.push(id);
    id
}

fn point_on_curve(point: Point2dId, curve: EntityRef) -> Constraint {
    Constraint::new_geometric(
        GeometricConstraint::PointOnCurve,
        vec![EntityRef::Point(point), curve],
        ConstraintPriority::High,
    )
}

/// Is `original` (a constraint that referenced the trimmed `target`)
/// still geometrically meaningful when re-targeted at `survivor`?
///
/// The rule is PRINCIPLED, not heuristic (SKETCH-DCM #45 follow-ups A
/// — Slice-6 residual 9): trim preserves the CARRIER (the infinite
/// line / full circle) and changes only the EXTENT, so a constraint
/// survives iff its residual is a function of the carrier alone.
///
/// - Line survivors: direction/incidence kinds (Horizontal, Vertical,
///   Parallel, Perpendicular, Collinear, Tangent, MultiTangent),
///   Symmetric when the target served as the AXIS, and the
///   carrier-measured dimensions Slope / Angle / OffsetDistance
///   (side-agnostic perpendicular distance to the partner carrier).
///   NOT the geometric `Offset` correspondence — its rows pair the
///   ENDPOINTS perpendicular, which is extent-bound.
/// - Arc survivors (from circle or arc targets): Tangent, Concentric,
///   Equal (radius — including across the circle→arc kind change),
///   the concentric `Offset`, MultiTangent, and Radius / Diameter /
///   OffsetDistance / Curvature. Symmetric survives only for CIRCLE
///   targets (the generic center-reflection arm); the arc-pair
///   Symmetric carries ANGLE rows, which are extent-bound.
/// - PointOnCurve: the carrier is preserved, so it re-attaches to the
///   survivor whose extent contains the point's current position; a
///   point that rode the removed span is genuinely dropped.
/// - Everything else (Length, Midpoint, Distance, Area, Perimeter,
///   ArcLength, continuity joins, inequalities, …) is extent-bound or
///   join-bound: genuinely dropped and reported.
fn trim_reapplicable(
    sketch: &Sketch,
    original: &Constraint,
    target: &EntityRef,
    survivor: &EntityRef,
) -> bool {
    use DimensionalConstraint as DC;
    use GeometricConstraint as GC;
    let target_is_axis = original.entities.get(2) == Some(target);
    match (&original.constraint_type, survivor) {
        (ConstraintType::Geometric(GC::PointOnCurve), _) => {
            let Some(EntityRef::Point(pid)) = original.entities.first() else {
                return false;
            };
            let Some(pos) = sketch.get_point(pid) else {
                return false;
            };
            let Ok(curve) = op_curve(sketch, survivor, "trim") else {
                return false;
            };
            on_extent(&curve, &pos)
        }
        (ConstraintType::Geometric(g), EntityRef::Line(_)) => {
            matches!(
                g,
                GC::Horizontal
                    | GC::Vertical
                    | GC::Parallel
                    | GC::Perpendicular
                    | GC::Collinear
                    | GC::Tangent
                    | GC::MultiTangent
            ) || (matches!(g, GC::Symmetric) && target_is_axis)
        }
        (ConstraintType::Dimensional(d), EntityRef::Line(_)) => {
            matches!(d, DC::Slope(_) | DC::Angle(_) | DC::OffsetDistance(_))
        }
        (ConstraintType::Geometric(g), EntityRef::Arc(_)) => match g {
            GC::Tangent | GC::Concentric | GC::Equal | GC::Offset | GC::MultiTangent => true,
            GC::Symmetric => matches!(target, EntityRef::Circle(_)) && !target_is_axis,
            _ => false,
        },
        (ConstraintType::Dimensional(d), EntityRef::Arc(_)) => matches!(
            d,
            DC::Radius(_) | DC::Diameter(_) | DC::OffsetDistance(_) | DC::Curvature(_)
        ),
        _ => false,
    }
}

/// Re-apply the carrier-invariant constraints of a trimmed entity
/// onto its survivors; report the rest as genuinely dropped.
/// (`originals` is snapshotted BEFORE the target's deletion removed
/// them from the store.)
fn reapply_trim_constraints(
    sketch: &Sketch,
    originals: &[Constraint],
    target: &EntityRef,
    survivors: &[EntityRef],
    outcome: &mut SketchOpOutcome,
) {
    for original in originals {
        let mut reapplied = false;
        for survivor in survivors {
            if !trim_reapplicable(sketch, original, target, survivor) {
                continue;
            }
            let entities: Vec<EntityRef> = original
                .entities
                .iter()
                .map(|e| if e == target { *survivor } else { *e })
                .collect();
            let mut clone = match original.constraint_type {
                ConstraintType::Geometric(g) => {
                    Constraint::new_geometric(g, entities, original.priority)
                }
                ConstraintType::Dimensional(d) => {
                    Constraint::new_dimensional(d, entities, original.priority)
                }
            };
            clone.name.clone_from(&original.name);
            let minted = sketch.add_constraint(clone);
            outcome.constraints_reapplied.push(ReappliedConstraint {
                original: original.id,
                minted,
                entity: *survivor,
            });
            reapplied = true;
        }
        if !reapplied {
            outcome.constraints_removed.push(original.id);
        }
    }
}

// ── trim ────────────────────────────────────────────────────────────

/// Cut away the span of `target` that contains `pick`, bounded by its
/// intersections with `cutter` (or the target's own ends). The
/// surviving spans become new entities re-using the original endpoint
/// points where they survive; each new cut point is held ON the
/// cutter by a minted `PointOnCurve` constraint, so the trim is
/// maintained under later solves. Constraints referencing the deleted
/// target are RE-APPLIED onto the survivors when they pin the carrier
/// (see [`trim_reapplicable`] for the principled rule; reported in
/// [`SketchOpOutcome::constraints_reapplied`]) and genuinely dropped
/// otherwise (reported in [`SketchOpOutcome::constraints_removed`]).
///
/// Supported targets: line segments, arcs, circles (a circle needs at
/// least two intersections and becomes an arc). Supported cutters:
/// line segments, arcs, circles.
pub fn trim(
    sketch: &Sketch,
    target: &EntityRef,
    cutter: &EntityRef,
    pick: Point2d,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "trim";
    if target == cutter {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "cutter",
            reason: "cutter and target are the same entity".to_string(),
        });
    }
    let cutter_curve = op_curve(sketch, cutter, OP)?;
    let target_curve = op_curve(sketch, target, OP)?;
    let hits: Vec<(Point2d, EntityRef)> = intersections(&target_curve, &cutter_curve, OP)?
        .into_iter()
        .map(|p| (p, *cutter))
        .collect();
    trim_with_hits(
        sketch,
        target,
        target_curve,
        &hits,
        pick,
        &cutter.to_string(),
    )
}

/// Trim at a click, as a CAD sketcher's Trim tool does (Varun 2026-11-14:
/// "no trim tool"): the span of `target` under `pick` is cut back to the
/// NEAREST crossing on each side by ANY other curve in the sketch -- not
/// one named cutter -- and each new end is held on the curve that bounds
/// it (`PointOnCurve`). A curve nothing crosses is removed whole (its
/// own points too unless shared), as power-trim does.
pub fn trim_at(
    sketch: &Sketch,
    target: &EntityRef,
    pick: Point2d,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "trim";
    let target_curve = op_curve(sketch, target, OP)?;
    let mut others: Vec<EntityRef> = Vec::new();
    others.extend(sketch.lines().iter().map(|e| EntityRef::Line(*e.key())));
    others.extend(sketch.arcs().iter().map(|e| EntityRef::Arc(*e.key())));
    others.extend(sketch.circles().iter().map(|e| EntityRef::Circle(*e.key())));
    others.extend(sketch.splines().iter().map(|e| EntityRef::Spline(*e.key())));
    let mut hits: Vec<(Point2d, EntityRef)> = Vec::new();
    for other in others.into_iter().filter(|o| o != target) {
        // Unbounded lines and other non-trim curves cannot bound a span.
        let Ok(curve) = op_curve(sketch, &other, OP) else {
            continue;
        };
        for p in intersections(&target_curve, &curve, OP)? {
            hits.push((p, other));
        }
    }
    let interior = |p: &Point2d| match &target_curve {
        OpCurve::Segment { a, b } => (1e-6..=1.0 - 1e-6).contains(&seg_param(a, b, p)),
        _ => true,
    };
    if !hits.iter().any(|(p, _)| interior(p)) {
        let removed = sketch.delete_with_dependents(&[*target])?;
        let mut outcome = SketchOpOutcome::new(SketchOpKind::Trim);
        outcome.deleted.extend(removed);
        return Ok(outcome);
    }
    trim_with_hits(sketch, target, target_curve, &hits, pick, "the sketch")
}

/// The trim itself: `hits` are the crossings on `target`, each with the
/// curve that made it (the new end is held on THAT curve).
fn trim_with_hits(
    sketch: &Sketch,
    target: &EntityRef,
    target_curve: OpCurve,
    hits: &[(Point2d, EntityRef)],
    pick: Point2d,
    cutter_name: &str,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "trim";
    match (target, target_curve) {
        (EntityRef::Line(line_id), OpCurve::Segment { a, b }) => {
            // Interior cut parameters along the target.
            let mut ts: Vec<(f64, EntityRef)> = hits
                .iter()
                .map(|(p, c)| (seg_param(&a, &b, p), *c))
                .filter(|(t, _)| (1e-6..=1.0 - 1e-6).contains(t))
                .collect();
            ts.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            ts.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
            if ts.is_empty() {
                return Err(SketchOpError::NoIntersection {
                    op: OP,
                    reason: format!("{cutter_name} does not cross the interior of {target}"),
                });
            }
            let tp = seg_param(&a, &b, &pick).clamp(0.0, 1.0);
            let lo = ts.iter().copied().rfind(|t| t.0 < tp);
            let hi = ts.iter().copied().find(|t| t.0 > tp);
            if lo.is_none() && hi.is_none() {
                return Err(SketchOpError::InvalidParameter {
                    op: OP,
                    parameter: "pick",
                    reason: "pick sits exactly on the only intersection — ambiguous span"
                        .to_string(),
                });
            }

            let entry =
                sketch
                    .lines()
                    .get(line_id)
                    .ok_or_else(|| SketchOpError::EntityNotFound {
                        op: OP,
                        entity: target.to_string(),
                    })?;
            let endpoint_ids = entry.endpoints;
            drop(entry);

            let mut outcome = SketchOpOutcome::new(SketchOpKind::Trim);
            let original_constraints = sketch.get_constraints_by_entity(target);
            sketch.delete_line(line_id)?;
            outcome.deleted.push(*target);

            let at = |t: f64| Point2d::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
            let make_end =
                |t: f64, cut: Option<EntityRef>, outcome: &mut SketchOpOutcome| -> Point2dId {
                    if t <= OP_EPS {
                        if let Some((sa, _)) = endpoint_ids {
                            return sa;
                        }
                    } else if t >= 1.0 - OP_EPS {
                        if let Some((_, sb)) = endpoint_ids {
                            return sb;
                        }
                    }
                    let pid = mint_point(
                        sketch,
                        at(t),
                        SketchOpKind::Trim,
                        Some(*target),
                        None,
                        outcome,
                    );
                    // Maintained contact: the cut point rides the curve that cut it.
                    if let Some(cutter) = cut {
                        mint_constraint(sketch, point_on_curve(pid, cutter), outcome);
                    }
                    pid
                };

            // (start t, its cutter, end t, its cutter)
            let mut survivors: Vec<(f64, Option<EntityRef>, f64, Option<EntityRef>)> = Vec::new();
            if let Some((t, c)) = lo {
                survivors.push((0.0, None, t, Some(c)));
            }
            if let Some((t, c)) = hi {
                survivors.push((t, Some(c), 1.0, None));
            }
            let mut kept_original = [false, false];
            let mut survivor_refs: Vec<EntityRef> = Vec::new();
            for (t0, c0, t1, c1) in survivors {
                let start_id = make_end(t0, c0, &mut outcome);
                let end_id = make_end(t1, c1, &mut outcome);
                if t0 <= OP_EPS {
                    kept_original[0] = true;
                }
                if t1 >= 1.0 - OP_EPS {
                    kept_original[1] = true;
                }
                let lid = sketch.add_line(start_id, end_id)?;
                survivor_refs.push(EntityRef::Line(lid));
                record_created(
                    sketch,
                    EntityRef::Line(lid),
                    SketchOpKind::Trim,
                    Some(*target),
                    None,
                    &mut outcome,
                );
            }
            reapply_trim_constraints(
                sketch,
                &original_constraints,
                target,
                &survivor_refs,
                &mut outcome,
            );

            // Prune endpoints the trim orphaned (nothing else uses
            // them and the user never pinned them).
            if let Some((sa, sb)) = endpoint_ids {
                for (kept, pid) in [(kept_original[0], sa), (kept_original[1], sb)] {
                    if !kept && !point_in_use(sketch, &pid) {
                        sketch.delete_point(&pid)?;
                        outcome.deleted.push(EntityRef::Point(pid));
                    }
                }
            }
            Ok(outcome)
        }
        (EntityRef::Circle(circle_id), OpCurve::Circle { c, r }) => {
            let mut angles: Vec<(f64, EntityRef)> = hits
                .iter()
                .map(|(p, k)| (norm_angle(c.angle_to(p)), *k))
                .collect();
            angles.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            angles.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
            if angles.len() < 2 {
                return Err(SketchOpError::NoIntersection {
                    op: OP,
                    reason: format!(
                        "trimming a closed circle needs at least two intersections with \
                         {cutter_name}; found {}",
                        angles.len()
                    ),
                });
            }
            let ap = norm_angle(c.angle_to(&pick));
            // The removed span is the cyclic interval (prev, next)
            // containing the pick; the survivor runs CCW next → prev.
            let (next, next_cut) = angles
                .iter()
                .copied()
                .find(|t| t.0 > ap)
                .unwrap_or(angles[0]);
            let (prev, prev_cut) = angles
                .iter()
                .copied()
                .rfind(|t| t.0 < ap)
                .unwrap_or(*angles.last().unwrap_or(&(next, next_cut)));
            let sweep = ccw_sweep(next, prev);
            if sweep < 1e-9 {
                return Err(SketchOpError::InvalidParameter {
                    op: OP,
                    parameter: "pick",
                    reason: "pick coincides with an intersection — ambiguous span".to_string(),
                });
            }

            let center_point = sketch.circles().get(circle_id).and_then(|e| e.center_point);

            let mut outcome = SketchOpOutcome::new(SketchOpKind::Trim);
            let original_constraints = sketch.get_constraints_by_entity(target);
            sketch.delete_circle(circle_id)?;
            outcome.deleted.push(*target);

            let at = |t: f64| Point2d::new(c.x + r * t.cos(), c.y + r * t.sin());
            let start_id = mint_point(
                sketch,
                at(next),
                SketchOpKind::Trim,
                Some(*target),
                None,
                &mut outcome,
            );
            mint_constraint(sketch, point_on_curve(start_id, next_cut), &mut outcome);
            let end_id = mint_point(
                sketch,
                at(prev),
                SketchOpKind::Trim,
                Some(*target),
                None,
                &mut outcome,
            );
            mint_constraint(sketch, point_on_curve(end_id, prev_cut), &mut outcome);
            let aid = sketch.add_arc(start_id, end_id, r, true, sweep > PI)?;
            record_created(
                sketch,
                EntityRef::Arc(aid),
                SketchOpKind::Trim,
                Some(*target),
                None,
                &mut outcome,
            );
            reapply_trim_constraints(
                sketch,
                &original_constraints,
                target,
                &[EntityRef::Arc(aid)],
                &mut outcome,
            );

            // A shared center point the circle owned exclusively is
            // now orphaned.
            if let Some(cp) = center_point {
                if !point_in_use(sketch, &cp) {
                    sketch.delete_point(&cp)?;
                    outcome.deleted.push(EntityRef::Point(cp));
                }
            }
            Ok(outcome)
        }
        (EntityRef::Arc(arc_id), OpCurve::Arc(arc)) => {
            let total = arc.sweep_angle();
            if total < 1e-9 {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: "degenerate arc sweep".to_string(),
                });
            }
            let fraction = |p: &Point2d| -> f64 {
                let theta = norm_angle(arc.center.angle_to(p));
                let swept = if arc.ccw {
                    ccw_sweep(arc.start_angle, theta)
                } else {
                    ccw_sweep(theta, arc.start_angle)
                };
                let f = swept / total;
                if f <= 1.0 {
                    f
                } else {
                    // Outside the span: clamp to the nearer end
                    // (cyclically).
                    let past_end = f - 1.0;
                    let before_start = TAU / total - f;
                    if past_end < before_start {
                        1.0
                    } else {
                        0.0
                    }
                }
            };
            let mut ts: Vec<(f64, EntityRef)> = hits
                .iter()
                .map(|(p, k)| (fraction(p), *k))
                .filter(|(t, _)| (1e-6..=1.0 - 1e-6).contains(t))
                .collect();
            ts.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            ts.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
            if ts.is_empty() {
                return Err(SketchOpError::NoIntersection {
                    op: OP,
                    reason: format!("{cutter_name} does not cross the interior of {target}"),
                });
            }
            let tp = fraction(&pick);
            let lo = ts.iter().copied().rfind(|t| t.0 < tp);
            let hi = ts.iter().copied().find(|t| t.0 > tp);
            if lo.is_none() && hi.is_none() {
                return Err(SketchOpError::InvalidParameter {
                    op: OP,
                    parameter: "pick",
                    reason: "pick sits exactly on the only intersection — ambiguous span"
                        .to_string(),
                });
            }

            let endpoint_ids = sketch.arcs().get(arc_id).and_then(|e| e.endpoints);

            let mut outcome = SketchOpOutcome::new(SketchOpKind::Trim);
            let original_constraints = sketch.get_constraints_by_entity(target);
            sketch.delete_arc(arc_id)?;
            outcome.deleted.push(*target);

            let angle_at = |t: f64| {
                if arc.ccw {
                    norm_angle(arc.start_angle + t * total)
                } else {
                    norm_angle(arc.start_angle - t * total)
                }
            };
            let pos_at = |t: f64| {
                let ang = angle_at(t);
                Point2d::new(
                    arc.center.x + arc.radius * ang.cos(),
                    arc.center.y + arc.radius * ang.sin(),
                )
            };
            let make_end =
                |t: f64, cut: Option<EntityRef>, outcome: &mut SketchOpOutcome| -> Point2dId {
                    if t <= OP_EPS {
                        if let Some((sa, _)) = endpoint_ids {
                            return sa;
                        }
                    } else if t >= 1.0 - OP_EPS {
                        if let Some((_, sb)) = endpoint_ids {
                            return sb;
                        }
                    }
                    let pid = mint_point(
                        sketch,
                        pos_at(t),
                        SketchOpKind::Trim,
                        Some(*target),
                        None,
                        outcome,
                    );
                    if let Some(cutter) = cut {
                        mint_constraint(sketch, point_on_curve(pid, cutter), outcome);
                    }
                    pid
                };

            let mut survivors: Vec<(f64, Option<EntityRef>, f64, Option<EntityRef>)> = Vec::new();
            if let Some((t, c)) = lo {
                survivors.push((0.0, None, t, Some(c)));
            }
            if let Some((t, c)) = hi {
                survivors.push((t, Some(c), 1.0, None));
            }
            let mut kept_original = [false, false];
            let mut survivor_refs: Vec<EntityRef> = Vec::new();
            for (t0, c0, t1, c1) in survivors {
                let start_id = make_end(t0, c0, &mut outcome);
                let end_id = make_end(t1, c1, &mut outcome);
                if t0 <= OP_EPS {
                    kept_original[0] = true;
                }
                if t1 >= 1.0 - OP_EPS {
                    kept_original[1] = true;
                }
                let sub_sweep = (t1 - t0) * total;
                let aid = sketch.add_arc(start_id, end_id, arc.radius, arc.ccw, sub_sweep > PI)?;
                survivor_refs.push(EntityRef::Arc(aid));
                record_created(
                    sketch,
                    EntityRef::Arc(aid),
                    SketchOpKind::Trim,
                    Some(*target),
                    None,
                    &mut outcome,
                );
            }
            reapply_trim_constraints(
                sketch,
                &original_constraints,
                target,
                &survivor_refs,
                &mut outcome,
            );
            if let Some((sa, sb)) = endpoint_ids {
                for (kept, pid) in [(kept_original[0], sa), (kept_original[1], sb)] {
                    if !kept && !point_in_use(sketch, &pid) {
                        sketch.delete_point(&pid)?;
                        outcome.deleted.push(EntityRef::Point(pid));
                    }
                }
            }
            Ok(outcome)
        }
        (EntityRef::Spline(_), OpCurve::Spline(sp)) => {
            let super::Spline2d::BSpline(bs) = &sp else {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: format!(
                        "{target} is a rational (NURBS) spline; trimming one is not supported yet -- a B-spline is"
                    ),
                });
            };
            let (u0, u1) = sp.parameter_range();
            let param = |p: &Point2d| spline_project(&sp, p).map(|(_, u)| u);
            let mut us: Vec<(f64, EntityRef)> = hits
                .iter()
                .filter_map(|(p, k)| param(p).ok().map(|u| (u, *k)))
                .filter(|(u, _)| *u > u0 + 1e-9 && *u < u1 - 1e-9)
                .collect();
            us.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            us.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
            if us.is_empty() {
                return Err(SketchOpError::NoIntersection {
                    op: OP,
                    reason: format!("{cutter_name} does not cross the interior of {target}"),
                });
            }
            let up = param(&pick)?;
            let lo = us.iter().copied().rfind(|t| t.0 < up);
            let hi = us.iter().copied().find(|t| t.0 > up);
            if lo.is_none() && hi.is_none() {
                return Err(SketchOpError::InvalidParameter {
                    op: OP,
                    parameter: "pick",
                    reason: "pick sits exactly on the only crossing -- ambiguous span".to_string(),
                });
            }
            let mut pieces = Vec::new();
            if let Some((u, _)) = lo {
                pieces.push(bs.split(u)?.0);
            }
            if let Some((u, _)) = hi {
                pieces.push(bs.split(u)?.1);
            }
            let mut outcome = SketchOpOutcome::new(SketchOpKind::Trim);
            // The kept spans are exact B-spline pieces of the original
            // curve (split by knot insertion). Their control points are the
            // split's own, so they are not draggable points; constraints
            // on the original spline are reported dropped.
            let originals = sketch.get_constraints_by_entity(target);
            outcome
                .constraints_removed
                .extend(originals.iter().map(|c| c.id));
            outcome
                .deleted
                .extend(sketch.delete_with_dependents(&[*target])?);
            for piece in pieces {
                let id = sketch.add_bspline(
                    piece.degree,
                    piece.control_points.clone(),
                    piece.knots.clone(),
                )?;
                record_created(
                    sketch,
                    EntityRef::Spline(id),
                    SketchOpKind::Trim,
                    Some(*target),
                    None,
                    &mut outcome,
                );
            }
            Ok(outcome)
        }
        _ => Err(SketchOpError::Unsupported {
            op: OP,
            reason: format!(
                "{target} cannot be trimmed (supported: line segment, arc, circle, B-spline)"
            ),
        }),
    }
}

// ── corner fillet / chamfer ─────────────────────────────────────────

/// The two lines meeting at a sketch corner `p`, each with its far end.
fn corner_lines(
    sketch: &Sketch,
    p: &Point2dId,
    op: &'static str,
) -> Result<[(Line2dId, Point2dId); 2], SketchOpError> {
    let mut found: Vec<(Line2dId, Point2dId)> = Vec::new();
    for e in sketch.lines().iter() {
        match e.endpoints {
            Some((a, b)) if a == *p => found.push((*e.key(), b)),
            Some((a, b)) if b == *p => found.push((*e.key(), a)),
            _ => {}
        }
    }
    match found.as_slice() {
        [l1, l2] => Ok([*l1, *l2]),
        _ => Err(SketchOpError::InvalidParameter {
            op,
            parameter: "corner",
            reason: format!(
                "a corner is a point where exactly two lines meet; {} line(s) meet here",
                found.len()
            ),
        }),
    }
}

/// Replace corner line `line` (corner end `p`, far end `far`) by a line
/// from `far` to the new point `to`, carrying over the constraints that
/// survive a shorter line on the same carrier (as trim does).
fn shorten_line(
    sketch: &Sketch,
    line: Line2dId,
    far: Point2dId,
    to: Point2dId,
    kind: SketchOpKind,
    outcome: &mut SketchOpOutcome,
) -> Result<Line2dId, SketchOpError> {
    let target = EntityRef::Line(line);
    let originals = sketch.get_constraints_by_entity(&target);
    sketch.delete_line(&line)?;
    outcome.deleted.push(target);
    let lid = sketch.add_line(far, to)?;
    record_created(
        sketch,
        EntityRef::Line(lid),
        kind,
        Some(target),
        None,
        outcome,
    );
    reapply_trim_constraints(
        sketch,
        &originals,
        &target,
        &[EntityRef::Line(lid)],
        outcome,
    );
    Ok(lid)
}

/// The corner's geometry: unit directions from `p` toward each far end,
/// the lines' lengths, and the half-angle between them.
fn corner_frame(
    sketch: &Sketch,
    p: &Point2dId,
    ends: [(Line2dId, Point2dId); 2],
    op: &'static str,
) -> Result<(Point2d, [Vector2d; 2], [f64; 2], f64), SketchOpError> {
    let missing = |id: &Point2dId| SketchOpError::EntityNotFound {
        op,
        entity: id.to_string(),
    };
    let pp = sketch.get_point(p).ok_or_else(|| missing(p))?;
    let mut dirs = [Vector2d::new(0.0, 0.0); 2];
    let mut lens = [0.0; 2];
    for (i, (_, far)) in ends.iter().enumerate() {
        let q = sketch.get_point(far).ok_or_else(|| missing(far))?;
        let d = Vector2d::from_points(&pp, &q);
        let len = d.magnitude();
        if len < OP_EPS {
            return Err(SketchOpError::InvalidParameter {
                op,
                parameter: "corner",
                reason: "a line at the corner has no length".to_string(),
            });
        }
        dirs[i] = Vector2d::new(d.x / len, d.y / len);
        lens[i] = len;
    }
    let cos = (dirs[0].dot(&dirs[1])).clamp(-1.0, 1.0);
    let half = cos.acos() / 2.0;
    if half < 1e-6 || (PI / 2.0 - half) < 1e-6 {
        return Err(SketchOpError::InvalidParameter {
            op,
            parameter: "corner",
            reason: "the lines are in line with each other: there is no corner to round"
                .to_string(),
        });
    }
    Ok((pp, dirs, lens, half))
}

/// Round a sketch corner (Varun 2026-11-14: "no way to put in fillets"):
/// the two lines meeting at `corner` are cut back to where an arc of
/// `radius` touches them, the arc joins them on shared points, and it is
/// held TANGENT to both, so the round survives later solves. Refused --
/// with nothing changed -- when the round does not fit on the lines.
pub fn fillet_corner(
    sketch: &Sketch,
    corner: &Point2dId,
    radius: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "fillet";
    if !(radius.is_finite() && radius > OP_EPS) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "radius",
            reason: format!("must be a positive length (got {radius})"),
        });
    }
    let ends = corner_lines(sketch, corner, OP)?;
    let (pp, dirs, lens, half) = corner_frame(sketch, corner, ends, OP)?;
    // Tangent points sit `d` along each line from the corner.
    let d = radius / half.tan();
    if d >= lens[0] - OP_EPS || d >= lens[1] - OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "radius",
            reason: format!(
                "a {radius} round needs {d:.3} of each line; the lines are {:.3} and {:.3} long",
                lens[0], lens[1]
            ),
        });
    }
    let t: Vec<Point2d> = dirs
        .iter()
        .map(|u| Point2d::new(pp.x + u.x * d, pp.y + u.y * d))
        .collect();
    let bis = Vector2d::new(dirs[0].x + dirs[1].x, dirs[0].y + dirs[1].y);
    let bl = bis.magnitude();
    let k = radius / half.sin() / bl;
    let c = Point2d::new(pp.x + bis.x * k, pp.y + bis.y * k);
    // From tangent point 0 to tangent point 1, the short way round.
    let v0 = Vector2d::from_points(&c, &t[0]);
    let v1 = Vector2d::from_points(&c, &t[1]);
    let ccw = v0.cross(&v1) > 0.0;

    let mut outcome = SketchOpOutcome::new(SketchOpKind::Fillet);
    let t0 = mint_point(sketch, t[0], SketchOpKind::Fillet, None, None, &mut outcome);
    let t1 = mint_point(sketch, t[1], SketchOpKind::Fillet, None, None, &mut outcome);
    let l0 = shorten_line(
        sketch,
        ends[0].0,
        ends[0].1,
        t0,
        SketchOpKind::Fillet,
        &mut outcome,
    )?;
    let l1 = shorten_line(
        sketch,
        ends[1].0,
        ends[1].1,
        t1,
        SketchOpKind::Fillet,
        &mut outcome,
    )?;
    let aid = sketch.add_arc(t0, t1, radius, ccw, false)?;
    record_created(
        sketch,
        EntityRef::Arc(aid),
        SketchOpKind::Fillet,
        None,
        None,
        &mut outcome,
    );
    for l in [l0, l1] {
        mint_constraint(
            sketch,
            Constraint::new_geometric(
                GeometricConstraint::Tangent,
                vec![EntityRef::Arc(aid), EntityRef::Line(l)],
                ConstraintPriority::High,
            ),
            &mut outcome,
        );
    }
    drop_corner(sketch, corner, &mut outcome)?;
    Ok(outcome)
}

/// Cut a sketch corner straight across (Varun 2026-11-14: "... chamfers"):
/// each line is cut back `distance` from the corner and a new line joins
/// the cut points. Refused, with nothing changed, if it does not fit.
pub fn chamfer_corner(
    sketch: &Sketch,
    corner: &Point2dId,
    distance: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "chamfer";
    if !(distance.is_finite() && distance > OP_EPS) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "distance",
            reason: format!("must be a positive length (got {distance})"),
        });
    }
    let ends = corner_lines(sketch, corner, OP)?;
    let (pp, dirs, lens, _) = corner_frame(sketch, corner, ends, OP)?;
    if distance >= lens[0] - OP_EPS || distance >= lens[1] - OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "distance",
            reason: format!(
                "a {distance} chamfer does not fit: the lines are {:.3} and {:.3} long",
                lens[0], lens[1]
            ),
        });
    }
    let mut outcome = SketchOpOutcome::new(SketchOpKind::Chamfer);
    let cut: Vec<Point2dId> = dirs
        .iter()
        .map(|u| {
            mint_point(
                sketch,
                Point2d::new(pp.x + u.x * distance, pp.y + u.y * distance),
                SketchOpKind::Chamfer,
                None,
                None,
                &mut outcome,
            )
        })
        .collect();
    shorten_line(
        sketch,
        ends[0].0,
        ends[0].1,
        cut[0],
        SketchOpKind::Chamfer,
        &mut outcome,
    )?;
    shorten_line(
        sketch,
        ends[1].0,
        ends[1].1,
        cut[1],
        SketchOpKind::Chamfer,
        &mut outcome,
    )?;
    let lid = sketch.add_line(cut[0], cut[1])?;
    record_created(
        sketch,
        EntityRef::Line(lid),
        SketchOpKind::Chamfer,
        None,
        None,
        &mut outcome,
    );
    drop_corner(sketch, corner, &mut outcome)?;
    Ok(outcome)
}

// ── slot / rounded rectangle (F1, 2026-12-05) ──────────────────────
//
// Agents that could not get an arc to meet a line exactly drew rounded
// outlines as polylines with a vertex every few degrees (the faceted
// cylinders and fillets Varun saw). These two helpers build the two most
// common rounded outlines from EXACT tangent arcs on SHARED points, held
// tangent by minted constraints -- no coordinate of a tangent point is
// ever computed by the caller.

/// A straight slot: two semicircular ends of `radius` centred on `c1` and
/// `c2`, joined by two lines tangent to both (a stadium, width `2·radius`,
/// centre-to-centre length `|c2 − c1|`). The four boundary points are
/// shared by the lines and arcs, so the loop is closed by construction,
/// and each arc is held tangent to both lines.
pub fn add_slot(
    sketch: &Sketch,
    c1: Point2d,
    c2: Point2d,
    radius: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "slot";
    if !(radius.is_finite() && radius > OP_EPS) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "radius",
            reason: format!("must be a positive length (got {radius})"),
        });
    }
    if ![c1.x, c1.y, c2.x, c2.y].iter().all(|v| v.is_finite()) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "centers",
            reason: "centre coordinates must be finite".to_string(),
        });
    }
    let axis = Vector2d::from_points(&c1, &c2);
    let length = axis.magnitude();
    if length <= OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "centers",
            reason: "the two end centres coincide: that is a circle, not a slot".to_string(),
        });
    }
    let u = Vector2d::new(axis.x / length, axis.y / length);
    let n = Vector2d::new(-u.y, u.x);
    let at = |c: Point2d, s: f64| Point2d::new(c.x + n.x * s, c.y + n.y * s);
    let kind = SketchOpKind::Slot;
    let mut outcome = SketchOpOutcome::new(kind);
    // Walk CCW: bottom line c1→c2 on the −n side, the c2 end round, the
    // top line back, the c1 end round.
    let p_bottom_1 = mint_point(sketch, at(c1, -radius), kind, None, None, &mut outcome);
    let p_bottom_2 = mint_point(sketch, at(c2, -radius), kind, None, None, &mut outcome);
    let p_top_2 = mint_point(sketch, at(c2, radius), kind, None, None, &mut outcome);
    let p_top_1 = mint_point(sketch, at(c1, radius), kind, None, None, &mut outcome);
    let bottom = sketch.add_line(p_bottom_1, p_bottom_2)?;
    record_created(
        sketch,
        EntityRef::Line(bottom),
        kind,
        None,
        None,
        &mut outcome,
    );
    let end_2 = sketch.add_arc(p_bottom_2, p_top_2, radius, true, false)?;
    record_created(
        sketch,
        EntityRef::Arc(end_2),
        kind,
        None,
        None,
        &mut outcome,
    );
    let top = sketch.add_line(p_top_2, p_top_1)?;
    record_created(sketch, EntityRef::Line(top), kind, None, None, &mut outcome);
    let end_1 = sketch.add_arc(p_top_1, p_bottom_1, radius, true, false)?;
    record_created(
        sketch,
        EntityRef::Arc(end_1),
        kind,
        None,
        None,
        &mut outcome,
    );
    for (arc, line) in [(end_2, bottom), (end_2, top), (end_1, top), (end_1, bottom)] {
        mint_constraint(
            sketch,
            Constraint::new_geometric(
                GeometricConstraint::Tangent,
                vec![EntityRef::Arc(arc), EntityRef::Line(line)],
                ConstraintPriority::High,
            ),
            &mut outcome,
        );
    }
    Ok(outcome)
}

/// A rectangle `width` × `height` centred on `center`, turned `angle`
/// radians, with every corner rounded by a tangent arc of `radius`
/// ([`fillet_corner`] on each corner: the arcs share their end points with
/// the shortened sides and are held tangent to them). `radius == 0` gives
/// the sharp rectangle. A radius of half the shorter side or more leaves
/// no straight side between two rounds: refused, naming [`add_slot`].
pub fn add_rounded_rectangle(
    sketch: &Sketch,
    center: Point2d,
    width: f64,
    height: f64,
    radius: f64,
    angle: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "rounded_rectangle";
    for (name, v) in [("width", width), ("height", height)] {
        if !(v.is_finite() && v > OP_EPS) {
            return Err(SketchOpError::InvalidParameter {
                op: OP,
                parameter: if name == "width" { "width" } else { "height" },
                reason: format!("must be a positive length (got {v})"),
            });
        }
    }
    if !(radius.is_finite() && radius >= 0.0) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "radius",
            reason: format!("must be zero or a positive length (got {radius})"),
        });
    }
    if !(angle.is_finite() && center.x.is_finite() && center.y.is_finite()) {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "center",
            reason: "centre and angle must be finite".to_string(),
        });
    }
    let short = width.min(height);
    if radius > 0.0 && radius >= 0.5 * short - OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "radius",
            reason: format!(
                "a {radius} round on a {width} x {height} rectangle leaves no straight side \
                 (the radius must be below half the shorter side, {}); for fully rounded ends \
                 use a slot",
                0.5 * short
            ),
        });
    }
    let (s, c) = angle.sin_cos();
    let corner =
        |dx: f64, dy: f64| Point2d::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c);
    let (hw, hh) = (0.5 * width, 0.5 * height);
    let kind = SketchOpKind::RoundedRectangle;
    let mut outcome = SketchOpOutcome::new(kind);
    let corners: Vec<Point2dId> = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)]
        .iter()
        .map(|&(dx, dy)| mint_point(sketch, corner(dx, dy), kind, None, None, &mut outcome))
        .collect();
    for i in 0..4 {
        let line = sketch.add_line(corners[i], corners[(i + 1) % 4])?;
        record_created(
            sketch,
            EntityRef::Line(line),
            kind,
            None,
            None,
            &mut outcome,
        );
    }
    if radius > 0.0 {
        for p in &corners {
            let round = fillet_corner(sketch, p, radius)?;
            outcome.created.extend(round.created);
            outcome.deleted.extend(round.deleted);
            outcome.modified.extend(round.modified);
            outcome.constraints_added.extend(round.constraints_added);
            outcome
                .constraints_removed
                .extend(round.constraints_removed);
            outcome
                .constraints_reapplied
                .extend(round.constraints_reapplied);
            outcome.provenance.extend(round.provenance);
        }
        // Report the net result: entities this call minted and then
        // replaced (the sharp corners, the full-length sides) are neither
        // created nor deleted from the caller's point of view.
        let gone: Vec<EntityRef> = std::mem::take(&mut outcome.deleted);
        outcome.created.retain(|e| !gone.contains(e));
        outcome.provenance.retain(|(e, _)| !gone.contains(e));
    }
    Ok(outcome)
}

/// The sharp corner point is gone once both lines are cut back -- unless
/// something else still uses it.
fn drop_corner(
    sketch: &Sketch,
    corner: &Point2dId,
    outcome: &mut SketchOpOutcome,
) -> Result<(), SketchOpError> {
    if !point_in_use(sketch, corner) {
        sketch.delete_point(corner)?;
        outcome.deleted.push(EntityRef::Point(*corner));
    }
    Ok(())
}

// ── extend ──────────────────────────────────────────────────────────

/// Which end of a line segment an [`extend`] moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnd {
    Start,
    End,
}

/// Extend the chosen end of a shared-endpoint entity along its own
/// carrier to the NEAREST forward intersection with `boundary`
/// (respecting the boundary's extent). The moved endpoint is then
/// held on the boundary by a minted `PointOnCurve` constraint — the
/// same contact contract for lines and arcs (SKETCH-DCM #45
/// follow-ups A closed the Slice-6 arc refusal).
///
/// - **Lines**: the endpoint slides along the segment's carrier line.
/// - **Arcs**: the endpoint slides along the carrier CIRCLE, growing
///   the sweep; the stored arc re-syncs its angle. The extension must
///   fit the remaining sweep (< 2π total — passing the fixed end
///   would degenerate the arc) or the op refuses `NoIntersection`.
///
/// Per-shape typed refusals: legacy center-angle arcs (no endpoint
/// point exists for the contact constraint to bind), splines (no
/// analytic carrier), and every non-curve entity kind.
pub fn extend(
    sketch: &Sketch,
    target: &EntityRef,
    end: LineEnd,
    boundary: &EntityRef,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "extend";
    if boundary == target {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "boundary",
            reason: "boundary and target are the same entity".to_string(),
        });
    }
    match target {
        EntityRef::Line(line) => extend_line(sketch, line, end, boundary),
        EntityRef::Arc(arc) => extend_arc(sketch, arc, end, boundary),
        other => Err(SketchOpError::Unsupported {
            op: OP,
            reason: format!(
                "{other} is not extendable (supported: shared-endpoint line \
                 segments and shared-endpoint arcs)"
            ),
        }),
    }
}

fn extend_line(
    sketch: &Sketch,
    line: &Line2dId,
    end: LineEnd,
    boundary: &EntityRef,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "extend";
    let entry = sketch
        .lines()
        .get(line)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: EntityRef::Line(*line).to_string(),
        })?;
    let Some((sa, sb)) = entry.endpoints else {
        return Err(SketchOpError::Unsupported {
            op: OP,
            reason: "extend needs a shared-endpoint segment".to_string(),
        });
    };
    drop(entry);
    let (moving_id, fixed_id) = match end {
        LineEnd::Start => (sa, sb),
        LineEnd::End => (sb, sa),
    };
    let moving = sketch
        .get_point(&moving_id)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: moving_id.to_string(),
        })?;
    let anchor = sketch
        .get_point(&fixed_id)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: fixed_id.to_string(),
        })?;
    let dir = Vector2d::from_points(&anchor, &moving);
    let dir = dir.normalize().map_err(|_| SketchOpError::Unsupported {
        op: OP,
        reason: "degenerate (zero-length) segment".to_string(),
    })?;

    // Forward hits: carrier line of the segment against the boundary,
    // then keep those strictly beyond the moving end.
    let boundary_curve = op_curve(sketch, boundary, OP)?;
    let far = Point2d::new(moving.x + dir.x, moving.y + dir.y);
    let carrier = OpCurve::Segment { a: anchor, b: far };
    // Widen the carrier segment artificially: intersections() filters
    // by segment extent, but an extension target lies beyond it — use
    // a carrier long enough to reach any boundary hit.
    let reach = {
        let (bmin, bmax) = match boundary_curve {
            OpCurve::Segment { a, b } => (a, b),
            OpCurve::Arc(arc) => (
                Point2d::new(arc.center.x - arc.radius, arc.center.y - arc.radius),
                Point2d::new(arc.center.x + arc.radius, arc.center.y + arc.radius),
            ),
            OpCurve::Circle { c, r } => (
                Point2d::new(c.x - r, c.y - r),
                Point2d::new(c.x + r, c.y + r),
            ),
            OpCurve::Spline(ref sp) => {
                let pts: Vec<Point2d> = spline_samples(sp).into_iter().map(|(_, p)| p).collect();
                let fold = |f: fn(f64, f64) -> f64, init: f64, x: bool| {
                    pts.iter()
                        .fold(init, |m, p| f(m, if x { p.x } else { p.y }))
                };
                (
                    Point2d::new(
                        fold(f64::min, f64::MAX, true),
                        fold(f64::min, f64::MAX, false),
                    ),
                    Point2d::new(
                        fold(f64::max, f64::MIN, true),
                        fold(f64::max, f64::MIN, false),
                    ),
                )
            }
        };
        let d1 = moving.distance_to(&bmin);
        let d2 = moving.distance_to(&bmax);
        d1.max(d2) + 1.0
    };
    let carrier = match carrier {
        OpCurve::Segment { a, .. } => OpCurve::Segment {
            a,
            b: Point2d::new(moving.x + dir.x * reach, moving.y + dir.y * reach),
        },
        other => other,
    };
    let hits = intersections(&carrier, &boundary_curve, OP)?;
    let best = hits
        .into_iter()
        .filter_map(|p| {
            let s = Vector2d::from_points(&moving, &p).dot(&dir);
            (s > 1e-9).then_some((s, p))
        })
        .min_by(|(s1, _), (s2, _)| s1.partial_cmp(s2).unwrap_or(std::cmp::Ordering::Equal));
    let Some((_, hit)) = best else {
        return Err(SketchOpError::NoIntersection {
            op: OP,
            reason: format!("{boundary} has no intersection ahead of the extended end"),
        });
    };

    sketch.update_point(&moving_id, hit)?;
    // Re-sync the stored segment so pre-solve readers (topology, ops)
    // see the extended geometry immediately.
    if let Some(mut e) = sketch.lines().get_mut(line) {
        if let LineGeometry::Segment(seg) = &mut e.value_mut().geometry {
            match end {
                LineEnd::Start => seg.start = hit,
                LineEnd::End => seg.end = hit,
            }
        }
    }

    let mut outcome = SketchOpOutcome::new(SketchOpKind::Extend);
    outcome.modified.push(EntityRef::Line(*line));
    outcome.modified.push(EntityRef::Point(moving_id));
    mint_constraint(sketch, point_on_curve(moving_id, *boundary), &mut outcome);
    Ok(outcome)
}

/// Arc arm of [`extend`]: grow the arc's sweep along its carrier
/// circle to the nearest forward boundary intersection (SKETCH-DCM
/// #45 follow-ups A — closes Slice-6 residual 4). The chosen shared
/// endpoint moves along the circle, the stored arc re-syncs its angle
/// (radius and center are untouched — the carrier is preserved), and
/// the moved endpoint is held on the boundary by `PointOnCurve`.
fn extend_arc(
    sketch: &Sketch,
    arc_id: &super::Arc2dId,
    end: LineEnd,
    boundary: &EntityRef,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "extend";
    let entry = sketch
        .arcs()
        .get(arc_id)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: EntityRef::Arc(*arc_id).to_string(),
        })?;
    let Some((sa, sb)) = entry.endpoints else {
        return Err(SketchOpError::Unsupported {
            op: OP,
            reason: format!(
                "{} is a legacy center-angle arc; extend needs a shared-endpoint \
                 arc (the moved end must be a point the contact constraint can bind)",
                EntityRef::Arc(*arc_id)
            ),
        });
    };
    let arc = entry.arc;
    drop(entry);
    let moving_id = match end {
        LineEnd::Start => sa,
        LineEnd::End => sb,
    };
    if sketch.get_point(&moving_id).is_none() {
        return Err(SketchOpError::EntityNotFound {
            op: OP,
            entity: moving_id.to_string(),
        });
    }
    let total = arc.sweep_angle();

    // Carrier circle against the boundary (the boundary's extent is
    // respected by `intersections`; the carrier is the full circle —
    // forward filtering below owns the angular extent).
    let boundary_curve = op_curve(sketch, boundary, OP)?;
    let carrier = OpCurve::Circle {
        c: arc.center,
        r: arc.radius,
    };
    let hits = intersections(&carrier, &boundary_curve, OP)?;

    // Forward angular growth beyond the moving end, measured in the
    // direction that EXTENDS the sweep. The grown arc must stay short
    // of a full circle: sweeping past the fixed opposite endpoint
    // would degenerate the arc.
    let best = hits
        .into_iter()
        .filter_map(|p| {
            let theta = norm_angle(arc.center.angle_to(&p));
            let delta = match (end, arc.ccw) {
                (LineEnd::End, true) => ccw_sweep(arc.end_angle, theta),
                (LineEnd::End, false) => ccw_sweep(theta, arc.end_angle),
                (LineEnd::Start, true) => ccw_sweep(theta, arc.start_angle),
                (LineEnd::Start, false) => ccw_sweep(arc.start_angle, theta),
            };
            (delta > 1e-9 && total + delta < TAU - 1e-9).then_some((delta, theta, p))
        })
        .min_by(|(d1, _, _), (d2, _, _)| d1.partial_cmp(d2).unwrap_or(std::cmp::Ordering::Equal));
    let Some((_, theta, hit)) = best else {
        return Err(SketchOpError::NoIntersection {
            op: OP,
            reason: format!(
                "{boundary} has no intersection ahead of the extended arc end \
                 (within the remaining sweep)"
            ),
        });
    };

    sketch.update_point(&moving_id, hit)?;
    // Re-sync the stored arc so pre-solve readers (topology, ops) see
    // the grown sweep immediately — the carrier itself is unchanged.
    if let Some(mut e) = sketch.arcs().get_mut(arc_id) {
        match end {
            LineEnd::Start => e.value_mut().arc.start_angle = theta,
            LineEnd::End => e.value_mut().arc.end_angle = theta,
        }
    }

    let mut outcome = SketchOpOutcome::new(SketchOpKind::Extend);
    outcome.modified.push(EntityRef::Arc(*arc_id));
    outcome.modified.push(EntityRef::Point(moving_id));
    mint_constraint(sketch, point_on_curve(moving_id, *boundary), &mut outcome);
    Ok(outcome)
}

// ── offset ──────────────────────────────────────────────────────────

/// One primitive of the offset loop under construction.
#[derive(Debug, Clone)]
enum OffsetPrim {
    Line {
        start: Point2d,
        end: Point2d,
        /// Original (walk-oriented) direction — inversion guard.
        dir: Vector2d,
        source: Line2dId,
        /// Walk order is reversed w.r.t. the source entity's stored
        /// endpoint order: the minted entity flips back so the
        /// `Offset` correspondence rows compare like ends.
        reversed: bool,
    },
    Arc {
        center: Point2d,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        ccw: bool,
        original_sweep: f64,
        source: Option<super::Arc2dId>,
        /// `true` for inserted corner arcs (radius-pinned support
        /// geometry, no source pair).
        corner: bool,
    },
}

impl OffsetPrim {
    fn start_pos(&self) -> Point2d {
        match self {
            OffsetPrim::Line { start, .. } => *start,
            OffsetPrim::Arc {
                center,
                radius,
                start_angle,
                ..
            } => Point2d::new(
                center.x + radius * start_angle.cos(),
                center.y + radius * start_angle.sin(),
            ),
        }
    }
    fn end_pos(&self) -> Point2d {
        match self {
            OffsetPrim::Line { end, .. } => *end,
            OffsetPrim::Arc {
                center,
                radius,
                end_angle,
                ..
            } => Point2d::new(
                center.x + radius * end_angle.cos(),
                center.y + radius * end_angle.sin(),
            ),
        }
    }
    fn sweep(&self) -> f64 {
        match self {
            OffsetPrim::Line { .. } => 0.0,
            OffsetPrim::Arc {
                start_angle,
                end_angle,
                ccw,
                ..
            } => {
                if *ccw {
                    ccw_sweep(*start_angle, *end_angle)
                } else {
                    ccw_sweep(*end_angle, *start_angle)
                }
            }
        }
    }
    /// Travel direction entering / leaving the primitive.
    fn dir_at_start(&self) -> Vector2d {
        match self {
            OffsetPrim::Line { dir, .. } => *dir,
            OffsetPrim::Arc {
                start_angle, ccw, ..
            } => arc_tangent(*start_angle, *ccw),
        }
    }
    fn dir_at_end(&self) -> Vector2d {
        match self {
            OffsetPrim::Line { dir, .. } => *dir,
            OffsetPrim::Arc { end_angle, ccw, .. } => arc_tangent(*end_angle, *ccw),
        }
    }
}

fn arc_tangent(angle: f64, ccw: bool) -> Vector2d {
    if ccw {
        Vector2d::new(-angle.sin(), angle.cos())
    } else {
        Vector2d::new(angle.sin(), -angle.cos())
    }
}

/// Offset the closed loop containing `seed` by `distance`: positive
/// ENLARGES the loop (outward), negative shrinks it. Line/arc loops
/// offset edge-by-edge with arc corner insertion at separating
/// (convex) corners and carrier trimming at closing (reflex) corners;
/// a lone circle offsets to a concentric circle. The result is
/// MAINTAINED: each source/offset line pair gets the Slice-6-enforced
/// `Offset` + `OffsetDistance` constraints, offset arcs get the
/// radial-gap `OffsetDistance`, and corner arcs get `Radius(|d|)` —
/// the DOF arithmetic is exact for loops whose arcs join lines (the
/// spec's "line-arc loops first" class).
///
/// Typed refusals: spline/ellipse loops (NURBS offset approximation
/// is out of scope — spec §3.4), rectangle/polyline loop edges
/// (explode them into lines first), and distances that would invert
/// or vanish an edge ([`SketchOpError::OffsetTooLarge`]).
pub fn offset(
    sketch: &Sketch,
    seed: &EntityRef,
    distance: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "offset";
    if !distance.is_finite() || distance.abs() < OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "distance",
            reason: format!("must be finite and non-zero (got {distance})"),
        });
    }
    let topology = SketchTopology::analyze(sketch, &Tolerance2d::default())?;
    let loop_index = topology
        .loops()
        .iter()
        .position(|lp| {
            lp.edges
                .iter()
                .any(|&ei| topology.edges().get(ei).map(|e| e.entity) == Some(*seed))
        })
        .ok_or_else(|| SketchOpError::Unsupported {
            op: OP,
            reason: format!("{seed} is not part of a closed profile loop"),
        })?;
    let sketch_loop = &topology.loops()[loop_index];

    // Source entity per walk edge (same order analytic_loop_edges
    // walks) + the "line/arc loops first" envelope check.
    let mut edge_entities = Vec::with_capacity(sketch_loop.edges.len());
    for &ei in &sketch_loop.edges {
        let entity = topology.edges().get(ei).map(|e| e.entity).ok_or_else(|| {
            SketchOpError::Unsupported {
                op: OP,
                reason: "loop references a missing topology edge".to_string(),
            }
        })?;
        match entity {
            EntityRef::Line(_) | EntityRef::Arc(_) | EntityRef::Circle(_) => {}
            other => {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: format!(
                        "offset v1 maintains line/arc loops; {other} edges are not \
                         offsetable (explode rectangles/polylines into lines first)"
                    ),
                })
            }
        }
        edge_entities.push(entity);
    }

    let typed = match ProfileExtractor::analytic_loop_edges(sketch, &topology, sketch_loop)? {
        AnalyticLoop::Edges(edges) => edges,
        AnalyticLoop::Unsupported { entity, .. } => {
            return Err(SketchOpError::Unsupported {
                op: OP,
                reason: format!(
                    "loop contains {entity}, which has no analytic offset — NURBS/ellipse \
                     offset approximation is explicitly out of scope (spec §3.4)"
                ),
            })
        }
    };

    // Lone circle: concentric offset.
    if let [ProfileEdge::Circle { radius, .. }] = typed.as_slice() {
        let EntityRef::Circle(circle_id) = edge_entities[0] else {
            return Err(SketchOpError::Unsupported {
                op: OP,
                reason: "circle loop with a non-circle entity".to_string(),
            });
        };
        let new_r = radius + distance;
        if new_r < OP_EPS {
            return Err(SketchOpError::OffsetTooLarge {
                distance,
                reason: format!("circle of radius {radius} would vanish"),
            });
        }
        let center_point = sketch
            .circles()
            .get(&circle_id)
            .and_then(|e| e.center_point);
        let mut outcome = SketchOpOutcome::new(SketchOpKind::Offset);
        let new_circle = match center_point {
            Some(cp) => sketch.add_circle_centered(cp, new_r)?,
            None => {
                let c = sketch.circle_center_position(&circle_id).ok_or_else(|| {
                    SketchOpError::EntityNotFound {
                        op: OP,
                        entity: edge_entities[0].to_string(),
                    }
                })?;
                sketch.add_circle(c, new_r)?
            }
        };
        record_created(
            sketch,
            EntityRef::Circle(new_circle),
            SketchOpKind::Offset,
            Some(edge_entities[0]),
            None,
            &mut outcome,
        );
        if center_point.is_none() {
            // No structural concentricity — maintain it numerically.
            mint_constraint(
                sketch,
                Constraint::new_geometric(
                    GeometricConstraint::Offset,
                    vec![edge_entities[0], EntityRef::Circle(new_circle)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );
        }
        mint_constraint(
            sketch,
            Constraint::new_dimensional(
                DimensionalConstraint::OffsetDistance(distance.abs()),
                vec![edge_entities[0], EntityRef::Circle(new_circle)],
                ConstraintPriority::High,
            ),
            &mut outcome,
        );
        return Ok(outcome);
    }

    // Multi-edge loop. Signed offset along the LEFT of travel: for a
    // CCW walk the interior is left, so outward = −distance to the
    // left; for a CW walk outward = +distance to the left. The walk
    // winding is `SketchLoop::is_ccw` — geometric truth since the
    // follow-ups-A root fix (exact predicate over the walk polygon
    // threaded with the curved edges' interior witnesses), so the op
    // no longer computes its own shoelace to dodge the legacy
    // inverted convention.
    let walk_ccw = sketch_loop.is_ccw;
    let delta_left = if walk_ccw { -distance } else { distance };

    // 1. Offset every edge along its normal (no corners yet).
    let mut prims: Vec<OffsetPrim> = Vec::with_capacity(typed.len());
    for (k, edge) in typed.iter().enumerate() {
        match edge {
            ProfileEdge::Line { start, end } => {
                let s = Point2d::new(start[0], start[1]);
                let e = Point2d::new(end[0], end[1]);
                let d = Vector2d::from_points(&s, &e);
                let d_hat = d.normalize().map_err(|_| SketchOpError::Unsupported {
                    op: OP,
                    reason: "degenerate loop edge".to_string(),
                })?;
                let n_left = Vector2d::new(-d_hat.y, d_hat.x);
                let off = n_left.scale(delta_left);
                let EntityRef::Line(src) = edge_entities[k] else {
                    return Err(SketchOpError::Unsupported {
                        op: OP,
                        reason: "line edge with a non-line entity".to_string(),
                    });
                };
                // Does the walk traverse the source entity forward?
                let reversed = match sketch.lines().get(&src).and_then(|e| e.endpoints) {
                    Some((sa, _)) => sketch
                        .get_point(&sa)
                        .map(|p| p.distance_to(&s) > JOIN_EPS)
                        .unwrap_or(false),
                    None => false,
                };
                prims.push(OffsetPrim::Line {
                    start: Point2d::new(s.x + off.x, s.y + off.y),
                    end: Point2d::new(e.x + off.x, e.y + off.y),
                    dir: d_hat,
                    source: src,
                    reversed,
                });
            }
            ProfileEdge::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ccw,
            } => {
                // The center sits LEFT of travel for a CCW walk;
                // moving the curve left by delta_left therefore
                // shrinks the radius when the center is left.
                let new_r = if *ccw {
                    radius - delta_left
                } else {
                    radius + delta_left
                };
                if new_r < OP_EPS {
                    return Err(SketchOpError::OffsetTooLarge {
                        distance,
                        reason: format!("arc of radius {radius} would vanish or invert"),
                    });
                }
                let source = match edge_entities[k] {
                    EntityRef::Arc(id) => Some(id),
                    _ => {
                        return Err(SketchOpError::Unsupported {
                            op: OP,
                            reason: "arc edge with a non-arc entity".to_string(),
                        })
                    }
                };
                let original_sweep = if *ccw {
                    ccw_sweep(*start_angle, *end_angle)
                } else {
                    ccw_sweep(*end_angle, *start_angle)
                };
                prims.push(OffsetPrim::Arc {
                    center: Point2d::new(center[0], center[1]),
                    radius: new_r,
                    start_angle: *start_angle,
                    end_angle: *end_angle,
                    ccw: *ccw,
                    original_sweep,
                    source,
                    corner: false,
                });
            }
            ProfileEdge::Circle { .. } => {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: "a full circle inside a multi-edge loop is not offsetable".to_string(),
                })
            }
            // Unreachable — spline loop edges refuse at the
            // entity-kind gate above; the typed refusal documents that
            // NURBS offset approximation stays out of the honest
            // envelope (SKETCH-DCM #45 Slice 7 directive note).
            ProfileEdge::Nurbs { .. } => {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: "NURBS loop edges have no honest analytic offset —                              out of scope, typed refusal"
                        .to_string(),
                })
            }
        }
    }

    // 2. Resolve corners: separating corners get an inserted arc
    //    centered at the original vertex; closing corners trim both
    //    carriers to their intersection. Everything is computed
    //    BEFORE any sketch mutation.
    let n = prims.len();
    let original_vertex = |k: usize| -> Point2d {
        // Original (pre-offset) shared vertex between edge k and k+1,
        // from the typed edges.
        match &typed[k] {
            ProfileEdge::Line { end, .. } => Point2d::new(end[0], end[1]),
            ProfileEdge::Arc {
                center,
                radius,
                end_angle,
                ..
            } => Point2d::new(
                center[0] + radius * end_angle.cos(),
                center[1] + radius * end_angle.sin(),
            ),
            ProfileEdge::Circle { .. } => Point2d::new(0.0, 0.0), // unreachable: refused above
            ProfileEdge::Nurbs { control_points, .. } => control_points
                .last()
                .map(|p| Point2d::new(p[0], p[1]))
                .unwrap_or(Point2d::new(0.0, 0.0)), // unreachable: refused above
        }
    };
    #[derive(Debug, Clone, Copy)]
    enum Corner {
        Join,
        Gap { vertex: Point2d },
        TrimTo(Point2d),
    }
    let mut corners: Vec<Corner> = Vec::with_capacity(n);
    for k in 0..n {
        let next = (k + 1) % n;
        let e_end = prims[k].end_pos();
        let s_next = prims[next].start_pos();
        if e_end.distance_to(&s_next) < JOIN_EPS {
            corners.push(Corner::Join);
            continue;
        }
        let turn = prims[k].dir_at_end().cross(&prims[next].dir_at_start());
        if turn * delta_left < 0.0 {
            corners.push(Corner::Gap {
                vertex: original_vertex(k),
            });
        } else {
            // Closing corner: intersect the two offset carriers and
            // trim both to the intersection nearest the corner.
            let mid = e_end.midpoint(&s_next);
            let carrier_hits: Vec<Point2d> = match (&prims[k], &prims[next]) {
                (
                    OffsetPrim::Line {
                        start: a0, end: a1, ..
                    },
                    OffsetPrim::Line {
                        start: b0, end: b1, ..
                    },
                ) => {
                    let (l1, l2) = (
                        Line2d::from_points(a0, a1).map_err(SketchOpError::from)?,
                        Line2d::from_points(b0, b1).map_err(SketchOpError::from)?,
                    );
                    l1.intersect(&l2).map(|p| vec![p]).unwrap_or_default()
                }
                (
                    OffsetPrim::Line {
                        start: a0, end: a1, ..
                    },
                    OffsetPrim::Arc { center, radius, .. },
                )
                | (
                    OffsetPrim::Arc { center, radius, .. },
                    OffsetPrim::Line {
                        start: a0, end: a1, ..
                    },
                ) => {
                    let circle = Circle2d::new(*center, *radius).map_err(SketchOpError::from)?;
                    circle
                        .intersect_line(a0, &Vector2d::from_points(a0, a1))
                        .unwrap_or_default()
                }
                (
                    OffsetPrim::Arc {
                        center: c1,
                        radius: r1,
                        ..
                    },
                    OffsetPrim::Arc {
                        center: c2,
                        radius: r2,
                        ..
                    },
                ) => {
                    let (k1, k2) = (
                        Circle2d::new(*c1, *r1).map_err(SketchOpError::from)?,
                        Circle2d::new(*c2, *r2).map_err(SketchOpError::from)?,
                    );
                    k1.intersect_circle(&k2).unwrap_or_default()
                }
            };
            let best = carrier_hits.into_iter().min_by(|p, q| {
                p.distance_to(&mid)
                    .partial_cmp(&q.distance_to(&mid))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let Some(p) = best else {
                return Err(SketchOpError::OffsetTooLarge {
                    distance,
                    reason: "closing corner has no carrier intersection — adjacent edges \
                             would be consumed"
                        .to_string(),
                });
            };
            corners.push(Corner::TrimTo(p));
        }
    }

    // Apply the trims to the prims (still no sketch mutation).
    for k in 0..n {
        if let Corner::TrimTo(p) = corners[k] {
            let next = (k + 1) % n;
            set_prim_end(&mut prims[k], p);
            set_prim_start(&mut prims[next], p);
        }
    }
    // Validate: no inverted line, no inflated/degenerate arc.
    for prim in &prims {
        match prim {
            OffsetPrim::Line {
                start, end, dir, ..
            } => {
                if Vector2d::from_points(start, end).dot(dir) < OP_EPS {
                    return Err(SketchOpError::OffsetTooLarge {
                        distance,
                        reason: "an offset edge inverted (its trimmed length is not \
                                 positive along the original direction)"
                            .to_string(),
                    });
                }
            }
            OffsetPrim::Arc { original_sweep, .. } => {
                let sweep = prim.sweep();
                if sweep < OP_EPS || sweep > original_sweep + 1e-6 {
                    return Err(SketchOpError::OffsetTooLarge {
                        distance,
                        reason: "an offset arc degenerated (trimmed sweep is empty or \
                                 exceeds the original span)"
                            .to_string(),
                    });
                }
            }
        }
    }

    // Interleave the corner arcs into the final primitive ring.
    let mut finals: Vec<OffsetPrim> = Vec::with_capacity(2 * n);
    for k in 0..n {
        finals.push(prims[k].clone());
        if let Corner::Gap { vertex } = corners[k] {
            let e_end = prims[k].end_pos();
            let s_next = prims[(k + 1) % n].start_pos();
            let a0 = vertex.angle_to(&e_end);
            let a1 = vertex.angle_to(&s_next);
            let ccw = Vector2d::from_points(&vertex, &e_end)
                .cross(&Vector2d::from_points(&vertex, &s_next))
                > 0.0;
            finals.push(OffsetPrim::Arc {
                center: vertex,
                radius: distance.abs(),
                start_angle: a0,
                end_angle: a1,
                ccw,
                original_sweep: TAU,
                source: None,
                corner: true,
            });
        }
    }

    // Global self-intersection guard (SKETCH-DCM #45 follow-ups A —
    // Slice-6 residual 3): the edge-level checks above are LOCAL
    // (inversion, degenerate sweep, missing closing intersection); a
    // large offset whose DISTANT features collide passed them and
    // produced a silently self-intersecting loop. Every non-adjacent
    // pair of final primitives must be disjoint — adjacent pairs share
    // a junction by construction and are excluded. Extent-respecting
    // intersections via the shared op table; typed refusal NAMES the
    // colliding segments. Still before any sketch mutation.
    let prim_curve = |prim: &OffsetPrim| -> Result<OpCurve, SketchOpError> {
        match prim {
            OffsetPrim::Line { start, end, .. } => Ok(OpCurve::Segment { a: *start, b: *end }),
            OffsetPrim::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ccw,
                ..
            } => Arc2d::new(*center, *radius, *start_angle, *end_angle, *ccw)
                .map(OpCurve::Arc)
                .map_err(SketchOpError::from),
        }
    };
    let prim_name = |prim: &OffsetPrim| -> String {
        match prim {
            OffsetPrim::Line { source, .. } => format!("offset of {}", EntityRef::Line(*source)),
            OffsetPrim::Arc {
                source: Some(id),
                corner: false,
                ..
            } => format!("offset of {}", EntityRef::Arc(*id)),
            OffsetPrim::Arc { center, .. } => {
                format!("corner arc at ({:.6}, {:.6})", center.x, center.y)
            }
        }
    };
    let m_final = finals.len();
    for i in 0..m_final {
        for j in (i + 1)..m_final {
            let adjacent = j == i + 1 || (i == 0 && j == m_final - 1);
            if adjacent {
                continue;
            }
            let (ci, cj) = (prim_curve(&finals[i])?, prim_curve(&finals[j])?);
            if !intersections(&ci, &cj, OP)?.is_empty() {
                return Err(SketchOpError::SelfIntersecting {
                    first: prim_name(&finals[i]),
                    second: prim_name(&finals[j]),
                });
            }
        }
    }

    // 3. Materialise: junction points are shared between consecutive
    //    primitives; entities + maintenance constraints + provenance.
    let mut outcome = SketchOpOutcome::new(SketchOpKind::Offset);
    let m = finals.len();
    let mut junction_ids: Vec<Point2dId> = Vec::with_capacity(m);
    for k in 0..m {
        // Junction between prim k and prim k+1 (cyclic) — one point.
        let e_end = finals[k].end_pos();
        let s_next = finals[(k + 1) % m].start_pos();
        debug_assert!(e_end.distance_to(&s_next) < 1e-6);
        let pid = mint_point(
            sketch,
            e_end,
            SketchOpKind::Offset,
            None,
            None,
            &mut outcome,
        );
        junction_ids.push(pid);
    }
    let start_id = |k: usize| -> Point2dId {
        // Prim k starts at the junction AFTER prim k−1.
        junction_ids[(k + m - 1) % m]
    };
    // Per-junction pinning map (follow-ups A): junction j (between
    // prim j and prim j+1) is pinned by the offset-line correspondence
    // rows when either neighbor is a line pair. Junctions with NO line
    // neighbor need the arc-side minting below (concentric Offset on
    // source arcs, vertex Distance rows on corner arcs) — that closes
    // Slice-6 residual 2 for all-arc loops without over-counting the
    // proven line-arc classes.
    let is_line_prim = |k: usize| matches!(finals[k], OffsetPrim::Line { .. });
    let junction_line_pinned = |j: usize| -> bool { is_line_prim(j) || is_line_prim((j + 1) % m) };
    let mut prim_entities: Vec<EntityRef> = Vec::with_capacity(m);
    for (k, prim) in finals.iter().enumerate() {
        let (p_start, p_end) = (start_id(k), junction_ids[k]);
        // Junction indices flanking prim k: start junction = (k-1),
        // end junction = k.
        let (j_start, j_end) = ((k + m - 1) % m, k);
        match prim {
            OffsetPrim::Line {
                source, reversed, ..
            } => {
                let lid = if *reversed {
                    sketch.add_line(p_end, p_start)?
                } else {
                    sketch.add_line(p_start, p_end)?
                };
                prim_entities.push(EntityRef::Line(lid));
                record_created(
                    sketch,
                    EntityRef::Line(lid),
                    SketchOpKind::Offset,
                    Some(EntityRef::Line(*source)),
                    None,
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Offset,
                        vec![EntityRef::Line(*source), EntityRef::Line(lid)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_dimensional(
                        DimensionalConstraint::OffsetDistance(distance.abs()),
                        vec![EntityRef::Line(*source), EntityRef::Line(lid)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
            }
            OffsetPrim::Arc {
                radius,
                ccw,
                source,
                corner,
                ..
            } => {
                let sweep = prim.sweep();
                let aid = sketch.add_arc(p_start, p_end, *radius, *ccw, sweep > PI)?;
                prim_entities.push(EntityRef::Arc(aid));
                let source_ref = source.map(EntityRef::Arc);
                record_created(
                    sketch,
                    EntityRef::Arc(aid),
                    SketchOpKind::Offset,
                    source_ref,
                    None,
                    &mut outcome,
                );
                if *corner {
                    // Support geometry: the corner fillet's radius IS
                    // the offset distance; its endpoints are shared
                    // with the adjacent (already maintained) edges.
                    mint_constraint(
                        sketch,
                        Constraint::new_dimensional(
                            DimensionalConstraint::Radius(distance.abs()),
                            vec![EntityRef::Arc(aid)],
                            ConstraintPriority::High,
                        ),
                        &mut outcome,
                    );
                } else if let Some(src) = source_ref {
                    // Radial gap to the source arc.
                    mint_constraint(
                        sketch,
                        Constraint::new_dimensional(
                            DimensionalConstraint::OffsetDistance(distance.abs()),
                            vec![src, EntityRef::Arc(aid)],
                            ConstraintPriority::High,
                        ),
                        &mut outcome,
                    );
                    // Concentric correspondence (follow-ups A —
                    // Slice-6 residual 2): minted ONLY when neither
                    // neighbor is an offset line pair. For the proven
                    // line-arc classes (rectangle/slot) the arc's
                    // junctions are already pinned by the adjacent
                    // line correspondence rows and the 2-row Offset
                    // would over-count; in all-arc rings it is exactly
                    // the missing carrier pinning (per-junction rule:
                    // both flanking junctions are arc-arc).
                    if !junction_line_pinned(j_start) && !junction_line_pinned(j_end) {
                        mint_constraint(
                            sketch,
                            Constraint::new_geometric(
                                GeometricConstraint::Offset,
                                vec![src, EntityRef::Arc(aid)],
                                ConstraintPriority::High,
                            ),
                            &mut outcome,
                        );
                    }
                }
            }
        }
    }
    // Per-junction tangency maintenance (follow-ups A — the second
    // half of closing Slice-6 residual 2): every junction with NO
    // offset-line correspondence rows gets a G1 `SmoothTangent`
    // constraint between its two arc neighbors AT the junction point.
    // The offset construction is tangent-continuous at gap corners by
    // definition, so the row is exactly satisfied at placement.
    //
    // WHY G1 and not a radial tie (e.g. Distance(junction, vertex)):
    // at a gap junction the offset-arc carrier and the corner-arc
    // carrier are mutually TANGENT — every radial constraint's
    // gradient there is parallel to the carrier rows', leaving the
    // junction's tangential direction pinned only at second order
    // (Newton stalls at ~1e-9, observed). The tangency cross-product
    // is first-order TRANSVERSE, giving the per-junction system full
    // rank — and it needs no vertex point entity, so legacy sources
    // are covered too.
    for j in 0..m {
        if junction_line_pinned(j) {
            continue;
        }
        mint_constraint(
            sketch,
            Constraint::new_geometric(
                GeometricConstraint::SmoothTangent,
                vec![
                    prim_entities[j],
                    prim_entities[(j + 1) % m],
                    EntityRef::Point(junction_ids[j]),
                ],
                ConstraintPriority::High,
            ),
            &mut outcome,
        );
    }
    Ok(outcome)
}

fn set_prim_end(prim: &mut OffsetPrim, p: Point2d) {
    match prim {
        OffsetPrim::Line { end, .. } => *end = p,
        OffsetPrim::Arc {
            center, end_angle, ..
        } => *end_angle = norm_angle(center.angle_to(&p)),
    }
}

fn set_prim_start(prim: &mut OffsetPrim, p: Point2d) {
    match prim {
        OffsetPrim::Line { start, .. } => *start = p,
        OffsetPrim::Arc {
            center,
            start_angle,
            ..
        } => *start_angle = norm_angle(center.angle_to(&p)),
    }
}

// ── mirror ──────────────────────────────────────────────────────────

/// Mirror `entities` about a CONSTRUCTION line, minting `Symmetric`
/// constraints per mirrored point (and `Equal` radii for circles /
/// arcs) so the mirror is MAINTAINED by the solver — edit the source
/// and the copy follows. Shared points among the selected entities
/// are mirrored once.
///
/// Supported: points, shared-endpoint lines, circles, arcs (both
/// shared-endpoint and legacy center-angle — the legacy path mints
/// the 4-row arc-pair `Symmetric` covering center AND angle
/// correspondence, SKETCH-DCM #45 follow-ups A), and shared-CP
/// splines (one `Symmetric` per control point — the Slice-7 point-web
/// model makes spline mirror the line path over n points). Raw-CP
/// splines refuse per-shape: there are no point entities to bind
/// `Symmetric` to. The axis must be marked construction (spec §3.4)
/// — a typed refusal otherwise.
pub fn mirror(
    sketch: &Sketch,
    entities: &[EntityRef],
    axis: &Line2dId,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "mirror";
    let axis_entry = sketch
        .lines()
        .get(axis)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: EntityRef::Line(*axis).to_string(),
        })?;
    if !axis_entry.is_construction {
        return Err(SketchOpError::AxisNotConstruction { op: OP });
    }
    // Axis carrier (live endpoint positions when derived).
    let (a0, d) = match (&axis_entry.geometry, axis_entry.endpoints) {
        (_, Some((sa, sb))) => {
            drop(axis_entry);
            let pa = sketch
                .get_point(&sa)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: sa.to_string(),
                })?;
            let pb = sketch
                .get_point(&sb)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: sb.to_string(),
                })?;
            (pa, Vector2d::from_points(&pa, &pb))
        }
        (LineGeometry::Segment(seg), None) => (seg.start, seg.direction()),
        (LineGeometry::Infinite(line), None) => (line.point, line.direction),
        (LineGeometry::Ray(ray), None) => (ray.origin, ray.direction),
    };
    let d_hat = d.normalize().map_err(|_| SketchOpError::Unsupported {
        op: OP,
        reason: "degenerate mirror axis".to_string(),
    })?;
    let n_hat = Vector2d::new(-d_hat.y, d_hat.x);
    let reflect = |p: &Point2d| -> Point2d {
        let off = 2.0 * Vector2d::from_points(&a0, p).dot(&n_hat);
        Point2d::new(p.x - off * n_hat.x, p.y - off * n_hat.y)
    };

    // Pre-validate every entity BEFORE mutating.
    let mut seen = std::collections::HashSet::new();
    let mut plan: Vec<EntityRef> = Vec::new();
    for e in entities {
        if !seen.insert(*e) {
            continue;
        }
        match e {
            EntityRef::Point(id) => {
                if sketch.get_point(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op: OP,
                        entity: e.to_string(),
                    });
                }
            }
            EntityRef::Line(id) => {
                let entry =
                    sketch
                        .lines()
                        .get(id)
                        .ok_or_else(|| SketchOpError::EntityNotFound {
                            op: OP,
                            entity: e.to_string(),
                        })?;
                if entry.endpoints.is_none() {
                    return Err(SketchOpError::Unsupported {
                        op: OP,
                        reason: format!("{e}: mirror needs shared-endpoint segments"),
                    });
                }
            }
            EntityRef::Circle(id) => {
                if sketch.circles().get(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op: OP,
                        entity: e.to_string(),
                    });
                }
            }
            EntityRef::Arc(id) => {
                // Both representations mirror: shared-endpoint arcs
                // through their endpoint points, legacy center-angle
                // arcs through the 4-row arc-pair Symmetric.
                if sketch.arcs().get(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op: OP,
                        entity: e.to_string(),
                    });
                }
            }
            EntityRef::Spline(id) => {
                let entry =
                    sketch
                        .splines()
                        .get(id)
                        .ok_or_else(|| SketchOpError::EntityNotFound {
                            op: OP,
                            entity: e.to_string(),
                        })?;
                if entry.control_point_ids.is_none() {
                    return Err(SketchOpError::Unsupported {
                        op: OP,
                        reason: format!(
                            "{e}: mirror needs a shared-control-point spline — a raw-CP \
                             spline has no point entities to bind Symmetric to"
                        ),
                    });
                }
            }
            other => {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: format!(
                        "{other} is not mirrorable (supported: point, line, circle, arc, \
                         shared-CP spline)"
                    ),
                })
            }
        }
        plan.push(*e);
    }

    let mut outcome = SketchOpOutcome::new(SketchOpKind::Mirror);
    let mut point_map: std::collections::HashMap<Point2dId, Point2dId> =
        std::collections::HashMap::new();
    let axis_ref = EntityRef::Line(*axis);

    // Mirror a point once, minting its Symmetric maintenance pair.
    macro_rules! mirror_point {
        ($pid:expr) => {{
            let pid = $pid;
            match point_map.get(&pid) {
                Some(m) => *m,
                None => {
                    let pos =
                        sketch
                            .get_point(&pid)
                            .ok_or_else(|| SketchOpError::EntityNotFound {
                                op: OP,
                                entity: pid.to_string(),
                            })?;
                    let mid = mint_point(
                        sketch,
                        reflect(&pos),
                        SketchOpKind::Mirror,
                        Some(EntityRef::Point(pid)),
                        None,
                        &mut outcome,
                    );
                    mint_constraint(
                        sketch,
                        Constraint::new_geometric(
                            GeometricConstraint::Symmetric,
                            vec![EntityRef::Point(pid), EntityRef::Point(mid), axis_ref],
                            ConstraintPriority::High,
                        ),
                        &mut outcome,
                    );
                    point_map.insert(pid, mid);
                    mid
                }
            }
        }};
    }

    for e in plan {
        match e {
            EntityRef::Point(id) => {
                let _ = mirror_point!(id);
            }
            EntityRef::Line(id) => {
                let (sa, sb) = sketch
                    .lines()
                    .get(&id)
                    .and_then(|entry| entry.endpoints)
                    .ok_or_else(|| SketchOpError::EntityNotFound {
                        op: OP,
                        entity: e.to_string(),
                    })?;
                let ma = mirror_point!(sa);
                let mb = mirror_point!(sb);
                let lid = sketch.add_line(ma, mb)?;
                record_created(
                    sketch,
                    EntityRef::Line(lid),
                    SketchOpKind::Mirror,
                    Some(e),
                    None,
                    &mut outcome,
                );
            }
            EntityRef::Circle(id) => {
                let (center_point, radius) =
                    {
                        let entry = sketch.circles().get(&id).ok_or_else(|| {
                            SketchOpError::EntityNotFound {
                                op: OP,
                                entity: e.to_string(),
                            }
                        })?;
                        (entry.center_point, entry.circle.radius)
                    };
                let cid = match center_point {
                    Some(cp) => {
                        let mcp = mirror_point!(cp);
                        sketch.add_circle_centered(mcp, radius)?
                    }
                    None => {
                        let c = sketch.circle_center_position(&id).ok_or_else(|| {
                            SketchOpError::EntityNotFound {
                                op: OP,
                                entity: e.to_string(),
                            }
                        })?;
                        let cid = sketch.add_circle(reflect(&c), radius)?;
                        // No shared center to reflect structurally —
                        // maintain the center numerically.
                        mint_constraint(
                            sketch,
                            Constraint::new_geometric(
                                GeometricConstraint::Symmetric,
                                vec![e, EntityRef::Circle(cid), axis_ref],
                                ConstraintPriority::High,
                            ),
                            &mut outcome,
                        );
                        cid
                    }
                };
                record_created(
                    sketch,
                    EntityRef::Circle(cid),
                    SketchOpKind::Mirror,
                    Some(e),
                    None,
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![e, EntityRef::Circle(cid)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
            }
            EntityRef::Arc(id) => {
                let (endpoints, arc) =
                    {
                        let entry = sketch.arcs().get(&id).ok_or_else(|| {
                            SketchOpError::EntityNotFound {
                                op: OP,
                                entity: e.to_string(),
                            }
                        })?;
                        (entry.endpoints, entry.arc)
                    };
                let aid = match endpoints {
                    Some((sa, sb)) => {
                        let ma = mirror_point!(sa);
                        let mb = mirror_point!(sb);
                        let sweep = arc.sweep_angle();
                        sketch.add_arc(ma, mb, arc.radius, !arc.ccw, sweep > PI)?
                    }
                    None => {
                        // Legacy center-angle arc (SKETCH-DCM #45
                        // follow-ups A — Slice-6 residual 5): mirror
                        // the stored geometry directly and maintain it
                        // with the 4-row arc-pair Symmetric (reflected
                        // center + reflected traversal-normalized
                        // angles). Reflection about the axis at angle
                        // α maps θ → 2α − θ and REVERSES orientation,
                        // so the image's CCW-normalized span is
                        // [2α − end, 2α − start] of the source's
                        // CCW-normalized span.
                        let (s_start, s_end) = if arc.ccw {
                            (arc.start_angle, arc.end_angle)
                        } else {
                            (arc.end_angle, arc.start_angle)
                        };
                        let alpha = d_hat.y.atan2(d_hat.x);
                        let aid = sketch.add_arc_center_angles(
                            reflect(&arc.center),
                            arc.radius,
                            norm_angle(2.0 * alpha - s_end),
                            norm_angle(2.0 * alpha - s_start),
                        )?;
                        mint_constraint(
                            sketch,
                            Constraint::new_geometric(
                                GeometricConstraint::Symmetric,
                                vec![e, EntityRef::Arc(aid), axis_ref],
                                ConstraintPriority::High,
                            ),
                            &mut outcome,
                        );
                        aid
                    }
                };
                record_created(
                    sketch,
                    EntityRef::Arc(aid),
                    SketchOpKind::Mirror,
                    Some(e),
                    None,
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![e, EntityRef::Arc(aid)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
            }
            EntityRef::Spline(id) => {
                // Shared-CP spline (validated above): mirror every
                // control point through the shared point web — the
                // spline itself has ZERO private parameters, so the
                // per-point Symmetric constraints maintain the whole
                // curve (SKETCH-DCM #45 follow-ups A; Slice-7
                // point-web model).
                let (cp_ids, degree, weights) =
                    {
                        let entry = sketch.splines().get(&id).ok_or_else(|| {
                            SketchOpError::EntityNotFound {
                                op: OP,
                                entity: e.to_string(),
                            }
                        })?;
                        let cp_ids = entry.control_point_ids.clone().ok_or_else(|| {
                            SketchOpError::Unsupported {
                                op: OP,
                                reason: format!("{e}: mirror needs a shared-control-point spline"),
                            }
                        })?;
                        let (degree, weights) = match &entry.spline {
                            super::Spline2d::BSpline(bs) => (bs.degree, None),
                            super::Spline2d::Nurbs(nurbs) => {
                                (nurbs.degree, Some(nurbs.weights.clone()))
                            }
                        };
                        (cp_ids, degree, weights)
                    };
                let mut mirrored_ids = Vec::with_capacity(cp_ids.len());
                for cp in &cp_ids {
                    mirrored_ids.push(mirror_point!(*cp));
                }
                // The shared-CP creation paths pin open-uniform knots
                // (Slice-7 contract), so re-creating with the mirrored
                // points in the SAME order reproduces the reflected
                // curve exactly (reflection maps P(u) pointwise; no
                // reversal is involved).
                let sid = match weights {
                    None => sketch.add_bspline_with_control_points(degree, &mirrored_ids)?,
                    Some(w) => sketch.add_nurbs_with_control_points(degree, &mirrored_ids, w)?,
                };
                record_created(
                    sketch,
                    EntityRef::Spline(sid),
                    SketchOpKind::Mirror,
                    Some(e),
                    None,
                    &mut outcome,
                );
            }
            _ => {}
        }
    }
    Ok(outcome)
}

// ── patterns ────────────────────────────────────────────────────────

/// Anchor point of a pattern source: a point IS its own anchor; a
/// circle anchors at its (possibly newly minted, `Coincident`-tied)
/// center point. Returns `(anchor_id, circle_entity)`.
fn pattern_anchor(
    sketch: &Sketch,
    source: &EntityRef,
    op_kind: SketchOpKind,
    op: &'static str,
    outcome: &mut SketchOpOutcome,
) -> Result<(Point2dId, Option<EntityRef>), SketchOpError> {
    match source {
        EntityRef::Point(id) => Ok((*id, None)),
        EntityRef::Circle(id) => {
            let center_point = sketch
                .circles()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: source.to_string(),
                })?
                .center_point;
            match center_point.filter(|cp| sketch.get_point(cp).is_some()) {
                Some(cp) => Ok((cp, Some(*source))),
                None => {
                    // Legacy circle: mint an anchor tied to the center.
                    let c = sketch.circle_center_position(id).ok_or_else(|| {
                        SketchOpError::EntityNotFound {
                            op,
                            entity: source.to_string(),
                        }
                    })?;
                    let anchor = mint_point(sketch, c, op_kind, Some(*source), None, outcome);
                    mint_constraint(
                        sketch,
                        Constraint::new_geometric(
                            GeometricConstraint::Coincident,
                            vec![EntityRef::Point(anchor), *source],
                            ConstraintPriority::High,
                        ),
                        outcome,
                    );
                    Ok((anchor, Some(*source)))
                }
            }
        }
        other => Err(SketchOpError::Unsupported {
            op,
            reason: format!(
                "{other} is not a pattern source — v1 patterns maintain point/circle \
                 instances (the hole-pattern class); mirror covers reflective copies"
            ),
        }),
    }
}

fn validate_pattern_sources(
    sketch: &Sketch,
    sources: &[EntityRef],
    op: &'static str,
) -> Result<(), SketchOpError> {
    if sources.is_empty() {
        return Err(SketchOpError::InvalidParameter {
            op,
            parameter: "sources",
            reason: "at least one source entity is required".to_string(),
        });
    }
    for s in sources {
        match s {
            EntityRef::Point(id) => {
                if sketch.get_point(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op,
                        entity: s.to_string(),
                    });
                }
            }
            EntityRef::Circle(id) => {
                if sketch.circles().get(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op,
                        entity: s.to_string(),
                    });
                }
            }
            other => {
                return Err(SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{other} is not a pattern source — v1 patterns maintain \
                         point/circle instances (the hole-pattern class)"
                    ),
                })
            }
        }
    }
    Ok(())
}

/// Web points of an entity pattern source: the point entities whose
/// per-point webs rigidly carry a translated/rotated instance
/// (SKETCH-DCM #45 follow-ups A — Slice-6 residual 6). Line/arc =
/// the two shared endpoints; shared-CP spline = every control point.
/// Legacy representations (unbounded/legacy lines, center-angle arcs,
/// raw-CP splines) have NO point web and refuse per-shape.
fn web_points_of(
    sketch: &Sketch,
    source: &EntityRef,
    op: &'static str,
) -> Result<Vec<Point2dId>, SketchOpError> {
    match source {
        EntityRef::Line(id) => {
            let entry = sketch
                .lines()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: source.to_string(),
                })?;
            match entry.endpoints {
                Some((a, b)) => Ok(vec![a, b]),
                None => Err(SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{source} is a legacy/unbounded line; pattern sources need \
                         shared-endpoint segments (no point web to maintain)"
                    ),
                }),
            }
        }
        EntityRef::Arc(id) => {
            let entry = sketch
                .arcs()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: source.to_string(),
                })?;
            match entry.endpoints {
                Some((a, b)) => Ok(vec![a, b]),
                None => Err(SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{source} is a legacy center-angle arc; pattern sources need \
                         shared-endpoint arcs (no point web to maintain)"
                    ),
                }),
            }
        }
        EntityRef::Spline(id) => {
            let entry = sketch
                .splines()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: source.to_string(),
                })?;
            entry
                .control_point_ids
                .clone()
                .ok_or_else(|| SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{source} is a raw-CP spline; pattern sources need \
                         shared-control-point splines (no point web to maintain)"
                    ),
                })
        }
        other => Err(SketchOpError::Unsupported {
            op,
            reason: format!("{other} has no pattern point web"),
        }),
    }
}

/// Extended source validation for linear/circular patterns
/// (SKETCH-DCM #45 follow-ups A): points, circles, shared-endpoint
/// lines/arcs, shared-CP splines. Curve/phyllotaxis patterns keep the
/// strict point/circle set ([`validate_pattern_sources`]).
fn validate_web_pattern_sources(
    sketch: &Sketch,
    sources: &[EntityRef],
    op: &'static str,
) -> Result<(), SketchOpError> {
    if sources.is_empty() {
        return Err(SketchOpError::InvalidParameter {
            op,
            parameter: "sources",
            reason: "at least one source entity is required".to_string(),
        });
    }
    for s in sources {
        match s {
            EntityRef::Point(id) => {
                if sketch.get_point(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op,
                        entity: s.to_string(),
                    });
                }
            }
            EntityRef::Circle(id) => {
                if sketch.circles().get(id).is_none() {
                    return Err(SketchOpError::EntityNotFound {
                        op,
                        entity: s.to_string(),
                    });
                }
            }
            EntityRef::Line(_) | EntityRef::Arc(_) | EntityRef::Spline(_) => {
                // Existence + per-shape point-web check.
                web_points_of(sketch, s, op)?;
            }
            other => {
                return Err(SketchOpError::Unsupported {
                    op,
                    reason: format!(
                        "{other} is not a pattern source (supported: point, circle, \
                         shared-endpoint line/arc, shared-CP spline)"
                    ),
                })
            }
        }
    }
    Ok(())
}

/// Shared-CP spline structural metadata needed to mint an instance.
fn spline_shared_parts(
    sketch: &Sketch,
    id: &super::Spline2dId,
    op: &'static str,
) -> Result<(usize, Option<Vec<f64>>), SketchOpError> {
    let entry = sketch
        .splines()
        .get(id)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op,
            entity: EntityRef::Spline(*id).to_string(),
        })?;
    Ok(match &entry.spline {
        super::Spline2d::BSpline(bs) => (bs.degree, None),
        super::Spline2d::Nurbs(nurbs) => (nurbs.degree, Some(nurbs.weights.clone())),
    })
}

/// One source point's LINEAR-pattern web: instances chained by
/// `Distance(spacing)` along a pinned construction guide (k == 1
/// mints the guide + its direction pin; later instances ride it with
/// `PointOnCurve`) — the exact Slice-6 point web, factored so entity
/// sources (line/arc endpoints, spline control points) reuse the
/// scheme unchanged rather than forking it.
struct LinearWeb {
    anchor: Point2dId,
    anchor_pos: Point2d,
    prev: Point2dId,
    guide: Option<Line2dId>,
}

impl LinearWeb {
    fn new(sketch: &Sketch, anchor: Point2dId, op: &'static str) -> Result<Self, SketchOpError> {
        let anchor_pos =
            sketch
                .get_point(&anchor)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: anchor.to_string(),
                })?;
        Ok(Self {
            anchor,
            anchor_pos,
            prev: anchor,
            guide: None,
        })
    }

    #[allow(clippy::too_many_arguments)] // Reason: the web threads the op's full context (kind, step, spacing, outcome) — a params struct would just rename the arity.
    fn mint_instance(
        &mut self,
        sketch: &Sketch,
        source: EntityRef,
        op_kind: SketchOpKind,
        k: usize,
        dx: f64,
        dy: f64,
        spacing: f64,
        outcome: &mut SketchOpOutcome,
    ) -> Result<Point2dId, SketchOpError> {
        let pos = Point2d::new(
            self.anchor_pos.x + k as f64 * dx,
            self.anchor_pos.y + k as f64 * dy,
        );
        let pk = mint_point(sketch, pos, op_kind, Some(source), Some(k), outcome);
        match self.guide {
            None => {
                let gid = sketch.add_line(self.anchor, pk)?;
                sketch.set_construction(&EntityRef::Line(gid), true)?;
                record_created(
                    sketch,
                    EntityRef::Line(gid),
                    op_kind,
                    Some(source),
                    None,
                    outcome,
                );
                let pin = if dy.abs() < OP_EPS {
                    Constraint::new_geometric(
                        GeometricConstraint::Horizontal,
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                } else if dx.abs() < OP_EPS {
                    Constraint::new_geometric(
                        GeometricConstraint::Vertical,
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                } else {
                    Constraint::new_dimensional(
                        DimensionalConstraint::Slope(dy / dx),
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                };
                mint_constraint(sketch, pin, outcome);
                self.guide = Some(gid);
            }
            Some(gid) => {
                mint_constraint(sketch, point_on_curve(pk, EntityRef::Line(gid)), outcome);
            }
        }
        mint_constraint(
            sketch,
            Constraint::new_dimensional(
                DimensionalConstraint::Distance(spacing),
                vec![EntityRef::Point(self.prev), EntityRef::Point(pk)],
                ConstraintPriority::High,
            ),
            outcome,
        );
        self.prev = pk;
        Ok(pk)
    }
}

/// One source point's CIRCULAR-pattern web: construction spokes
/// center→instance chained by `Equal` length + `Angle(step)` — the
/// exact Slice-6 spoke web, factored for entity sources.
struct SpokeWeb {
    anchor_pos: Point2d,
    prev_spoke: Line2dId,
}

impl SpokeWeb {
    fn new(
        sketch: &Sketch,
        center: Point2dId,
        anchor: Point2dId,
        source: EntityRef,
        op_kind: SketchOpKind,
        op: &'static str,
        outcome: &mut SketchOpOutcome,
    ) -> Result<Self, SketchOpError> {
        let anchor_pos =
            sketch
                .get_point(&anchor)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: anchor.to_string(),
                })?;
        let spoke0 = sketch.add_line(center, anchor)?;
        sketch.set_construction(&EntityRef::Line(spoke0), true)?;
        record_created(
            sketch,
            EntityRef::Line(spoke0),
            op_kind,
            Some(source),
            None,
            outcome,
        );
        Ok(Self {
            anchor_pos,
            prev_spoke: spoke0,
        })
    }

    #[allow(clippy::too_many_arguments)] // Reason: the web threads the op's full context — see LinearWeb::mint_instance.
    fn mint_instance(
        &mut self,
        sketch: &Sketch,
        center: Point2dId,
        center_pos: Point2d,
        source: EntityRef,
        op_kind: SketchOpKind,
        k: usize,
        angle_step: f64,
        outcome: &mut SketchOpOutcome,
    ) -> Result<Point2dId, SketchOpError> {
        let angle = k as f64 * angle_step;
        let (sin, cos) = angle.sin_cos();
        let (vx, vy) = (
            self.anchor_pos.x - center_pos.x,
            self.anchor_pos.y - center_pos.y,
        );
        let pos = Point2d::new(
            center_pos.x + cos * vx - sin * vy,
            center_pos.y + sin * vx + cos * vy,
        );
        let pk = mint_point(sketch, pos, op_kind, Some(source), Some(k), outcome);
        let spoke = sketch.add_line(center, pk)?;
        sketch.set_construction(&EntityRef::Line(spoke), true)?;
        record_created(
            sketch,
            EntityRef::Line(spoke),
            op_kind,
            Some(source),
            Some(k),
            outcome,
        );
        mint_constraint(
            sketch,
            Constraint::new_geometric(
                GeometricConstraint::Equal,
                vec![EntityRef::Line(self.prev_spoke), EntityRef::Line(spoke)],
                ConstraintPriority::High,
            ),
            outcome,
        );
        mint_constraint(
            sketch,
            Constraint::new_dimensional(
                DimensionalConstraint::Angle(angle_step),
                vec![EntityRef::Line(self.prev_spoke), EntityRef::Line(spoke)],
                ConstraintPriority::High,
            ),
            outcome,
        );
        self.prev_spoke = spoke;
        Ok(pk)
    }
}

/// Mint one pattern instance ENTITY over freshly minted web points
/// (line between the two endpoint instances, arc + `Equal`-radius
/// chain, spline over the instance control points).
fn mint_web_instance_entity(
    sketch: &Sketch,
    source: &EntityRef,
    instance_points: &[Point2dId],
    prev_entity: &mut EntityRef,
    op_kind: SketchOpKind,
    op: &'static str,
    k: usize,
    outcome: &mut SketchOpOutcome,
) -> Result<(), SketchOpError> {
    match source {
        EntityRef::Line(_) => {
            let [a, b] = instance_points else {
                return Err(SketchOpError::Unsupported {
                    op,
                    reason: "internal: line web must carry exactly two points".to_string(),
                });
            };
            let lid = sketch.add_line(*a, *b)?;
            record_created(
                sketch,
                EntityRef::Line(lid),
                op_kind,
                Some(*source),
                Some(k),
                outcome,
            );
        }
        EntityRef::Arc(id) => {
            let [a, b] = instance_points else {
                return Err(SketchOpError::Unsupported {
                    op,
                    reason: "internal: arc web must carry exactly two points".to_string(),
                });
            };
            let arc = sketch
                .arcs()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op,
                    entity: source.to_string(),
                })?
                .arc;
            let sweep = arc.sweep_angle();
            let aid = sketch.add_arc(*a, *b, arc.radius, arc.ccw, sweep > PI)?;
            record_created(
                sketch,
                EntityRef::Arc(aid),
                op_kind,
                Some(*source),
                Some(k),
                outcome,
            );
            // Equal-radius chain pins the instance's chord-offset DOF
            // and propagates a source radius edit to every instance.
            mint_constraint(
                sketch,
                Constraint::new_geometric(
                    GeometricConstraint::Equal,
                    vec![*prev_entity, EntityRef::Arc(aid)],
                    ConstraintPriority::High,
                ),
                outcome,
            );
            *prev_entity = EntityRef::Arc(aid);
        }
        EntityRef::Spline(id) => {
            let (degree, weights) = spline_shared_parts(sketch, id, op)?;
            let sid = match weights {
                None => sketch.add_bspline_with_control_points(degree, instance_points)?,
                Some(w) => sketch.add_nurbs_with_control_points(degree, instance_points, w)?,
            };
            record_created(
                sketch,
                EntityRef::Spline(sid),
                op_kind,
                Some(*source),
                Some(k),
                outcome,
            );
        }
        other => {
            return Err(SketchOpError::Unsupported {
                op,
                reason: format!("{other} has no pattern point web"),
            })
        }
    }
    Ok(())
}

/// Linear pattern: `count` total instances (source = instance 0) of
/// each source, stepped by `(dx, dy)`. Maintenance is the
/// `Equal`-chain form the Slice-2/3 decomposition handles well: a
/// construction guide line through the source pinned to the step
/// direction, `Distance(spacing)` between consecutive instances,
/// `PointOnCurve` on the guide, and an `Equal`-radius chain for
/// circles. Every instance records provenance lineage.
///
/// Entity sources (SKETCH-DCM #45 follow-ups A — Slice-6 residual 6):
/// shared-endpoint lines/arcs and shared-CP splines pattern through
/// one point web PER endpoint / control point (the same guide +
/// Distance scheme, extended, not forked); arc instances add the
/// `Equal`-radius chain for their chord-offset DOF. Legacy lines,
/// center-angle arcs and raw-CP splines refuse per-shape typed (no
/// point web exists to maintain them).
pub fn linear_pattern(
    sketch: &Sketch,
    sources: &[EntityRef],
    count: usize,
    dx: f64,
    dy: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "linear_pattern";
    if count < 2 {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "count",
            reason: format!("need at least 2 instances (got {count})"),
        });
    }
    let spacing = (dx * dx + dy * dy).sqrt();
    if !spacing.is_finite() || spacing < OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "step",
            reason: format!("step vector must be finite and non-zero (got ({dx}, {dy}))"),
        });
    }
    validate_web_pattern_sources(sketch, sources, OP)?;

    let mut outcome = SketchOpOutcome::new(SketchOpKind::LinearPattern);
    for source in sources {
        // Entity-web sources (follow-ups A): one linear web per
        // endpoint / control point, instance entity over the webs.
        if matches!(
            source,
            EntityRef::Line(_) | EntityRef::Arc(_) | EntityRef::Spline(_)
        ) {
            let web_pts = web_points_of(sketch, source, OP)?;
            let mut webs = web_pts
                .iter()
                .map(|p| LinearWeb::new(sketch, *p, OP))
                .collect::<Result<Vec<_>, _>>()?;
            let mut prev_entity = *source;
            for k in 1..count {
                let mut instance_points = Vec::with_capacity(webs.len());
                for web in &mut webs {
                    instance_points.push(web.mint_instance(
                        sketch,
                        *source,
                        SketchOpKind::LinearPattern,
                        k,
                        dx,
                        dy,
                        spacing,
                        &mut outcome,
                    )?);
                }
                mint_web_instance_entity(
                    sketch,
                    source,
                    &instance_points,
                    &mut prev_entity,
                    SketchOpKind::LinearPattern,
                    OP,
                    k,
                    &mut outcome,
                )?;
            }
            continue;
        }
        let (anchor_id, circle_source) = pattern_anchor(
            sketch,
            source,
            SketchOpKind::LinearPattern,
            OP,
            &mut outcome,
        )?;
        let anchor_pos =
            sketch
                .get_point(&anchor_id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: anchor_id.to_string(),
                })?;
        let source_radius = match circle_source {
            Some(EntityRef::Circle(id)) => sketch.circles().get(&id).map(|e| e.circle.radius),
            _ => None,
        };

        let mut prev_point = anchor_id;
        let mut prev_circle = circle_source;
        let mut guide: Option<Line2dId> = None;
        for k in 1..count {
            let pos = Point2d::new(anchor_pos.x + k as f64 * dx, anchor_pos.y + k as f64 * dy);
            let pk = mint_point(
                sketch,
                pos,
                SketchOpKind::LinearPattern,
                Some(*source),
                Some(k),
                &mut outcome,
            );
            if k == 1 {
                // Construction guide through the source along the
                // pattern direction, pinned so the chain cannot
                // rotate: Horizontal / Vertical for axis-aligned
                // steps, Slope otherwise.
                let gid = sketch.add_line(anchor_id, pk)?;
                sketch.set_construction(&EntityRef::Line(gid), true)?;
                record_created(
                    sketch,
                    EntityRef::Line(gid),
                    SketchOpKind::LinearPattern,
                    Some(*source),
                    None,
                    &mut outcome,
                );
                let pin = if dy.abs() < OP_EPS {
                    Constraint::new_geometric(
                        GeometricConstraint::Horizontal,
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                } else if dx.abs() < OP_EPS {
                    Constraint::new_geometric(
                        GeometricConstraint::Vertical,
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                } else {
                    Constraint::new_dimensional(
                        DimensionalConstraint::Slope(dy / dx),
                        vec![EntityRef::Line(gid)],
                        ConstraintPriority::High,
                    )
                };
                mint_constraint(sketch, pin, &mut outcome);
                guide = Some(gid);
            } else if let Some(gid) = guide {
                mint_constraint(
                    sketch,
                    point_on_curve(pk, EntityRef::Line(gid)),
                    &mut outcome,
                );
            }
            mint_constraint(
                sketch,
                Constraint::new_dimensional(
                    DimensionalConstraint::Distance(spacing),
                    vec![EntityRef::Point(prev_point), EntityRef::Point(pk)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );
            if let (Some(prev), Some(r)) = (prev_circle, source_radius) {
                let ck = sketch.add_circle_centered(pk, r)?;
                record_created(
                    sketch,
                    EntityRef::Circle(ck),
                    SketchOpKind::LinearPattern,
                    Some(*source),
                    Some(k),
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![prev, EntityRef::Circle(ck)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
                prev_circle = Some(EntityRef::Circle(ck));
            }
            prev_point = pk;
        }
    }
    Ok(outcome)
}

/// Circular pattern: `count` total instances of each source, rotated
/// about the `center` point by multiples of `angle_step`. Maintenance
/// is the spoke web: construction spokes center→instance with an
/// `Equal`-length chain and `Angle(angle_step)` between consecutive
/// spokes, plus the `Equal`-radius chain for circles.
///
/// Entity sources (SKETCH-DCM #45 follow-ups A — Slice-6 residual 6):
/// shared-endpoint lines/arcs and shared-CP splines pattern through
/// one SPOKE web per endpoint / control point; arc instances add the
/// `Equal`-radius chain. Every web point must be off-center (a
/// degenerate spoke has no direction). Legacy lines, center-angle
/// arcs and raw-CP splines refuse per-shape typed.
pub fn circular_pattern(
    sketch: &Sketch,
    sources: &[EntityRef],
    center: &Point2dId,
    count: usize,
    angle_step: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "circular_pattern";
    if count < 2 {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "count",
            reason: format!("need at least 2 instances (got {count})"),
        });
    }
    if !angle_step.is_finite() || angle_step.abs() < 1e-12 {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "angle_step",
            reason: format!("must be finite and non-zero (got {angle_step})"),
        });
    }
    let center_pos = sketch
        .get_point(center)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: center.to_string(),
        })?;
    validate_web_pattern_sources(sketch, sources, OP)?;
    // Pre-validate radii: every source anchor / web point must be
    // off-center (a degenerate spoke has no direction to chain).
    for source in sources {
        let check_positions: Vec<Point2d> = match source {
            EntityRef::Point(id) => sketch.get_point(id).into_iter().collect(),
            EntityRef::Circle(id) => sketch.circle_center_position(id).into_iter().collect(),
            EntityRef::Line(_) | EntityRef::Arc(_) | EntityRef::Spline(_) => {
                let mut positions = Vec::new();
                for pid in web_points_of(sketch, source, OP)? {
                    let pos =
                        sketch
                            .get_point(&pid)
                            .ok_or_else(|| SketchOpError::EntityNotFound {
                                op: OP,
                                entity: pid.to_string(),
                            })?;
                    positions.push(pos);
                }
                positions
            }
            _ => Vec::new(),
        };
        if check_positions.is_empty() {
            return Err(SketchOpError::EntityNotFound {
                op: OP,
                entity: source.to_string(),
            });
        }
        for pos in check_positions {
            if pos.distance_to(&center_pos) < OP_EPS {
                return Err(SketchOpError::InvalidParameter {
                    op: OP,
                    parameter: "center",
                    reason: format!("{source} coincides with the pattern center"),
                });
            }
        }
    }

    let mut outcome = SketchOpOutcome::new(SketchOpKind::CircularPattern);
    for source in sources {
        // Entity-web sources (follow-ups A): one spoke web per
        // endpoint / control point, instance entity over the webs.
        if matches!(
            source,
            EntityRef::Line(_) | EntityRef::Arc(_) | EntityRef::Spline(_)
        ) {
            let web_pts = web_points_of(sketch, source, OP)?;
            let mut webs = Vec::with_capacity(web_pts.len());
            for p in &web_pts {
                webs.push(SpokeWeb::new(
                    sketch,
                    *center,
                    *p,
                    *source,
                    SketchOpKind::CircularPattern,
                    OP,
                    &mut outcome,
                )?);
            }
            let mut prev_entity = *source;
            for k in 1..count {
                let mut instance_points = Vec::with_capacity(webs.len());
                for web in &mut webs {
                    instance_points.push(web.mint_instance(
                        sketch,
                        *center,
                        center_pos,
                        *source,
                        SketchOpKind::CircularPattern,
                        k,
                        angle_step,
                        &mut outcome,
                    )?);
                }
                mint_web_instance_entity(
                    sketch,
                    source,
                    &instance_points,
                    &mut prev_entity,
                    SketchOpKind::CircularPattern,
                    OP,
                    k,
                    &mut outcome,
                )?;
            }
            continue;
        }
        let (anchor_id, circle_source) = pattern_anchor(
            sketch,
            source,
            SketchOpKind::CircularPattern,
            OP,
            &mut outcome,
        )?;
        let anchor_pos =
            sketch
                .get_point(&anchor_id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: anchor_id.to_string(),
                })?;
        let source_radius = match circle_source {
            Some(EntityRef::Circle(id)) => sketch.circles().get(&id).map(|e| e.circle.radius),
            _ => None,
        };

        // Spoke 0: center → source anchor (construction, derived).
        let spoke0 = sketch.add_line(*center, anchor_id)?;
        sketch.set_construction(&EntityRef::Line(spoke0), true)?;
        record_created(
            sketch,
            EntityRef::Line(spoke0),
            SketchOpKind::CircularPattern,
            Some(*source),
            None,
            &mut outcome,
        );

        let rotate = |p: &Point2d, angle: f64| -> Point2d {
            let (s, c) = angle.sin_cos();
            let (vx, vy) = (p.x - center_pos.x, p.y - center_pos.y);
            Point2d::new(
                center_pos.x + c * vx - s * vy,
                center_pos.y + s * vx + c * vy,
            )
        };

        let mut prev_spoke = spoke0;
        let mut prev_circle = circle_source;
        for k in 1..count {
            let pos = rotate(&anchor_pos, k as f64 * angle_step);
            let pk = mint_point(
                sketch,
                pos,
                SketchOpKind::CircularPattern,
                Some(*source),
                Some(k),
                &mut outcome,
            );
            let spoke = sketch.add_line(*center, pk)?;
            sketch.set_construction(&EntityRef::Line(spoke), true)?;
            record_created(
                sketch,
                EntityRef::Line(spoke),
                SketchOpKind::CircularPattern,
                Some(*source),
                Some(k),
                &mut outcome,
            );
            mint_constraint(
                sketch,
                Constraint::new_geometric(
                    GeometricConstraint::Equal,
                    vec![EntityRef::Line(prev_spoke), EntityRef::Line(spoke)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );
            mint_constraint(
                sketch,
                Constraint::new_dimensional(
                    DimensionalConstraint::Angle(angle_step),
                    vec![EntityRef::Line(prev_spoke), EntityRef::Line(spoke)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );
            if let (Some(prev), Some(r)) = (prev_circle, source_radius) {
                let ck = sketch.add_circle_centered(pk, r)?;
                record_created(
                    sketch,
                    EntityRef::Circle(ck),
                    SketchOpKind::CircularPattern,
                    Some(*source),
                    Some(k),
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![prev, EntityRef::Circle(ck)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
                prev_circle = Some(EntityRef::Circle(ck));
            }
            prev_spoke = spoke;
        }
    }
    Ok(outcome)
}

// ── generative patterns (SKETCH-DCM #45 Slice 7 — biomimicry) ───────

/// The EXACT golden angle in radians: `2π(1 − 1/φ)` with
/// `φ = (1 + √5)/2` — Vogel's phyllotaxis constant
/// (H. Vogel, "A better way to construct the sunflower head",
/// *Mathematical Biosciences* 44(3-4):179-189, 1979).
/// ≈ 2.399963229728653 rad ≈ 137.50776405003785°. Computed, never a
/// rounded literal.
pub fn golden_angle_rad() -> f64 {
    let phi = (1.0 + 5.0_f64.sqrt()) / 2.0;
    TAU * (1.0 - 1.0 / phi)
}

/// Phyllotaxis pattern: `count` florets per source on the Vogel spiral
/// about `center` — floret n at radius `spacing·√n`, azimuth stepped
/// by the exact golden angle. The SOURCE is floret 1 (its
/// `Distance(center, anchor) = spacing·√1` is minted, so the solver
/// holds it on its own floret radius); florets 2..=count are minted.
///
/// Maintenance web (the Slice-6 pattern scheme): construction spokes
/// center→floret, `Angle(golden angle)` between consecutive spokes,
/// `Distance(center, floretₙ) = spacing·√n` — each floret is fully
/// constrained relative to the center and the previous spoke (2 DOF
/// in, 2 DOF removed; hand-countable). Circle sources add the
/// `Equal`-radius chain, so dimensioning the source re-sizes every
/// floret. Provenance records the floret index n on every instance.
pub fn phyllotaxis_pattern(
    sketch: &Sketch,
    sources: &[EntityRef],
    center: &Point2dId,
    count: usize,
    spacing: f64,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "phyllotaxis_pattern";
    if count < 2 {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "count",
            reason: format!("need at least 2 florets (got {count})"),
        });
    }
    if !spacing.is_finite() || spacing < OP_EPS {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "spacing",
            reason: format!("the Vogel constant c must be finite and positive (got {spacing})"),
        });
    }
    let center_pos = sketch
        .get_point(center)
        .ok_or_else(|| SketchOpError::EntityNotFound {
            op: OP,
            entity: center.to_string(),
        })?;
    validate_pattern_sources(sketch, sources, OP)?;
    // Every source anchor must be off-center: the anchor direction IS
    // the spiral's phase reference.
    for source in sources {
        let anchor_pos = match source {
            EntityRef::Point(id) => sketch.get_point(id),
            EntityRef::Circle(id) => sketch.circle_center_position(id),
            _ => None,
        };
        let Some(pos) = anchor_pos else {
            return Err(SketchOpError::EntityNotFound {
                op: OP,
                entity: source.to_string(),
            });
        };
        if pos.distance_to(&center_pos) < OP_EPS {
            return Err(SketchOpError::InvalidParameter {
                op: OP,
                parameter: "center",
                reason: format!("{source} coincides with the spiral center"),
            });
        }
    }

    let gamma = golden_angle_rad();
    let mut outcome = SketchOpOutcome::new(SketchOpKind::PhyllotaxisPattern);
    for source in sources {
        let (anchor_id, circle_source) = pattern_anchor(
            sketch,
            source,
            SketchOpKind::PhyllotaxisPattern,
            OP,
            &mut outcome,
        )?;
        let anchor_pos =
            sketch
                .get_point(&anchor_id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: anchor_id.to_string(),
                })?;
        let source_radius = match circle_source {
            Some(EntityRef::Circle(id)) => sketch.circles().get(&id).map(|e| e.circle.radius),
            _ => None,
        };
        let theta1 = (anchor_pos.y - center_pos.y).atan2(anchor_pos.x - center_pos.x);

        // Floret 1 = the source: hold it on its Vogel radius.
        mint_constraint(
            sketch,
            Constraint::new_dimensional(
                DimensionalConstraint::Distance(spacing),
                vec![EntityRef::Point(*center), EntityRef::Point(anchor_id)],
                ConstraintPriority::High,
            ),
            &mut outcome,
        );
        let spoke1 = sketch.add_line(*center, anchor_id)?;
        sketch.set_construction(&EntityRef::Line(spoke1), true)?;
        record_created(
            sketch,
            EntityRef::Line(spoke1),
            SketchOpKind::PhyllotaxisPattern,
            Some(*source),
            None,
            &mut outcome,
        );

        let mut prev_spoke = spoke1;
        let mut prev_circle = circle_source;
        for n in 2..=count {
            let n_f = n as f64;
            let r_n = spacing * n_f.sqrt();
            let theta_n = theta1 + (n_f - 1.0) * gamma;
            let pos = Point2d::new(
                center_pos.x + r_n * theta_n.cos(),
                center_pos.y + r_n * theta_n.sin(),
            );
            let pn = mint_point(
                sketch,
                pos,
                SketchOpKind::PhyllotaxisPattern,
                Some(*source),
                Some(n),
                &mut outcome,
            );
            let spoke = sketch.add_line(*center, pn)?;
            sketch.set_construction(&EntityRef::Line(spoke), true)?;
            record_created(
                sketch,
                EntityRef::Line(spoke),
                SketchOpKind::PhyllotaxisPattern,
                Some(*source),
                Some(n),
                &mut outcome,
            );
            mint_constraint(
                sketch,
                Constraint::new_dimensional(
                    DimensionalConstraint::Distance(r_n),
                    vec![EntityRef::Point(*center), EntityRef::Point(pn)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );
            mint_constraint(
                sketch,
                Constraint::new_dimensional(
                    DimensionalConstraint::Angle(gamma),
                    vec![EntityRef::Line(prev_spoke), EntityRef::Line(spoke)],
                    ConstraintPriority::High,
                ),
                &mut outcome,
            );

            if let (Some(prev), Some(r)) = (prev_circle, source_radius) {
                let cn = sketch.add_circle_centered(pn, r)?;
                record_created(
                    sketch,
                    EntityRef::Circle(cn),
                    SketchOpKind::PhyllotaxisPattern,
                    Some(*source),
                    Some(n),
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![prev, EntityRef::Circle(cn)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
                prev_circle = Some(EntityRef::Circle(cn));
            }
            prev_spoke = spoke;
        }
    }
    Ok(outcome)
}

/// Sampled arc-length parameterisation of a pattern rail: cumulative
/// chord table over the rail's native parameter. PLACEMENT machinery
/// only — the maintained truth is the minted constraints
/// (`PointOnCurve` holds instances exactly on the live rail; the
/// chained `Distance` values are exact scalars measured at
/// placement). 512 spans keep the placement error far below solver
/// tolerance for any rail the constraints can subsequently tighten.
struct RailTable {
    /// (cumulative_arc_length, parameter) knots, ascending.
    knots: Vec<(f64, f64)>,
    total: f64,
}

impl RailTable {
    const SPANS: usize = 512;

    fn for_spline(spline: &super::Spline2d) -> Result<Self, SketchOpError> {
        const OP: &str = "curve_pattern";
        let (u0, u1) = spline.parameter_range();
        let mut knots = Vec::with_capacity(Self::SPANS + 1);
        let mut total = 0.0;
        let mut prev = spline
            .evaluate(u0)
            .map_err(|e| SketchOpError::Unsupported {
                op: OP,
                reason: format!("rail spline does not evaluate: {e}"),
            })?;
        knots.push((0.0, u0));
        for i in 1..=Self::SPANS {
            let u = u0 + (u1 - u0) * (i as f64) / (Self::SPANS as f64);
            let p = spline.evaluate(u).map_err(|e| SketchOpError::Unsupported {
                op: OP,
                reason: format!("rail spline does not evaluate: {e}"),
            })?;
            total += prev.distance_to(&p);
            knots.push((total, u));
            prev = p;
        }
        Ok(Self { knots, total })
    }

    /// Parameter at arc length `s` (linear interpolation between
    /// table knots; `s` must be within `[0, total]`).
    fn parameter_at(&self, s: f64) -> f64 {
        let s = s.clamp(0.0, self.total);
        match self
            .knots
            .binary_search_by(|(len, _)| len.partial_cmp(&s).unwrap_or(std::cmp::Ordering::Less))
        {
            Ok(i) => self.knots[i].1,
            Err(i) => {
                if i == 0 {
                    return self.knots[0].1;
                }
                if i >= self.knots.len() {
                    return self.knots[self.knots.len() - 1].1;
                }
                let (s0, u0) = self.knots[i - 1];
                let (s1, u1) = self.knots[i];
                if s1 - s0 < OP_EPS {
                    u0
                } else {
                    u0 + (u1 - u0) * (s - s0) / (s1 - s0)
                }
            }
        }
    }
}

/// Pattern along a curve: `count` total instances per source
/// (source = instance 0) stepped along a spline or arc rail at
/// arc-length intervals from the source anchor's closest point.
///
/// - `spacing = Some(d)` — arc-length step `d`; the run must fit the
///   rail's remaining length (typed `InvalidParameter` otherwise).
/// - `spacing = None` — the remaining length is divided evenly.
///
/// Maintenance: every instance gets `PointOnCurve` on the rail plus a
/// chained spacing link to its predecessor:
///
/// - **Arc rails** (SKETCH-DCM #45 follow-ups A): the link is
///   `ArcLength [rail, prev, next] = step` — r · sweep between the
///   points' angular feet on the LIVE carrier, so the spacing is
///   arc-length-TRUE under rail deformation.
/// - **Spline rails**: the 2D solver has no spline arc-length
///   residual, so the link is a `Distance` whose value is the CHORD
///   measured at placement (documented honestly: arc-length spacing
///   is the placement rule; the maintained invariant is on-rail
///   contact + chord distances).
///
/// Circle sources add the `Equal`-radius chain. Rails may be
/// construction geometry (a guide spline that never enters the
/// profile). Supported rails: splines and arcs — other kinds refuse
/// typed.
pub fn curve_pattern(
    sketch: &Sketch,
    sources: &[EntityRef],
    rail: &EntityRef,
    count: usize,
    spacing: Option<f64>,
) -> Result<SketchOpOutcome, SketchOpError> {
    const OP: &str = "curve_pattern";
    if count < 2 {
        return Err(SketchOpError::InvalidParameter {
            op: OP,
            parameter: "count",
            reason: format!("need at least 2 instances (got {count})"),
        });
    }
    if let Some(d) = spacing {
        if !d.is_finite() || d < OP_EPS {
            return Err(SketchOpError::InvalidParameter {
                op: OP,
                parameter: "spacing",
                reason: format!("must be finite and positive (got {d})"),
            });
        }
    }
    validate_pattern_sources(sketch, sources, OP)?;

    // Rail geometry: a position function over an arc-length domain.
    enum Rail {
        Spline(super::Spline2d, RailTable),
        Arc { arc: Arc2d },
    }
    let rail_geom = match rail {
        EntityRef::Spline(id) => {
            let entry = sketch
                .splines()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: rail.to_string(),
                })?;
            let spline = entry.value().spline.clone();
            drop(entry);
            let table = RailTable::for_spline(&spline)?;
            Rail::Spline(spline, table)
        }
        EntityRef::Arc(id) => {
            let entry = sketch
                .arcs()
                .get(id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: rail.to_string(),
                })?;
            Rail::Arc {
                arc: entry.value().arc,
            }
        }
        other => {
            return Err(SketchOpError::Unsupported {
                op: OP,
                reason: format!(
                    "{other} is not a supported rail — curve patterns run along \
                     splines and arcs"
                ),
            })
        }
    };
    let rail_length = match &rail_geom {
        Rail::Spline(_, table) => table.total,
        Rail::Arc { arc } => arc.radius * arc.sweep_angle().abs(),
    };
    let position_at = |s: f64| -> Point2d {
        match &rail_geom {
            Rail::Spline(spline, table) => {
                let u = table.parameter_at(s);
                spline
                    .evaluate(u)
                    .unwrap_or(Point2d::new(f64::NAN, f64::NAN))
            }
            Rail::Arc { arc } => {
                let dir = if arc.ccw { 1.0 } else { -1.0 };
                let angle = arc.start_angle + dir * s / arc.radius;
                Point2d::new(
                    arc.center.x + arc.radius * angle.cos(),
                    arc.center.y + arc.radius * angle.sin(),
                )
            }
        }
    };
    // Closest arc length of a point on the rail. Arc rails resolve
    // ANALYTICALLY (angular foot about the live center, clamped to
    // the nearer end when outside the span) so placement is exact and
    // the maintained ArcLength links below are satisfied bit-for-bit
    // at mint time; spline rails keep the dense scan over the table
    // resolution (placement machinery only).
    let closest_arc_length = |p: &Point2d| -> f64 {
        if let Rail::Arc { arc } = &rail_geom {
            let theta = norm_angle(arc.center.angle_to(p));
            let sweep = if arc.ccw {
                ccw_sweep(arc.start_angle, theta)
            } else {
                ccw_sweep(theta, arc.start_angle)
            };
            let total = arc.sweep_angle();
            if sweep <= total {
                return sweep * arc.radius;
            }
            // Outside the span: clamp to the cyclically nearer end.
            let past_end = sweep - total;
            let before_start = TAU - sweep;
            return if past_end < before_start {
                rail_length
            } else {
                0.0
            };
        }
        let mut best_s = 0.0;
        let mut best_d = f64::INFINITY;
        let samples = 512;
        for i in 0..=samples {
            let s = rail_length * (i as f64) / (samples as f64);
            let q = position_at(s);
            let d = (q.x - p.x).powi(2) + (q.y - p.y).powi(2);
            if d < best_d {
                best_d = d;
                best_s = s;
            }
        }
        best_s
    };

    // Validate the fit for EVERY source before mutating anything.
    let mut plans: Vec<(EntityRef, f64)> = Vec::with_capacity(sources.len());
    for source in sources {
        let anchor_pos = match source {
            EntityRef::Point(id) => sketch.get_point(id),
            EntityRef::Circle(id) => sketch.circle_center_position(id),
            _ => None,
        };
        let Some(pos) = anchor_pos else {
            return Err(SketchOpError::EntityNotFound {
                op: OP,
                entity: source.to_string(),
            });
        };
        let s0 = closest_arc_length(&pos);
        let step = match spacing {
            Some(d) => d,
            None => (rail_length - s0) / (count as f64 - 1.0),
        };
        let end = s0 + step * (count as f64 - 1.0);
        if step < OP_EPS || end > rail_length + OP_EPS {
            return Err(SketchOpError::InvalidParameter {
                op: OP,
                parameter: "spacing",
                reason: format!(
                    "{count} instances at step {step:.6} from arc length {s0:.6} need \
                     {end:.6} of rail, but the rail is {rail_length:.6} long"
                ),
            });
        }
        plans.push((*source, s0));
    }

    let mut outcome = SketchOpOutcome::new(SketchOpKind::CurvePattern);
    for (source, s0) in plans {
        let (anchor_id, circle_source) = pattern_anchor(
            sketch,
            &source,
            SketchOpKind::CurvePattern,
            OP,
            &mut outcome,
        )?;
        let source_radius = match circle_source {
            Some(EntityRef::Circle(id)) => sketch.circles().get(&id).map(|e| e.circle.radius),
            _ => None,
        };
        let step = match spacing {
            Some(d) => d,
            None => (rail_length - s0) / (count as f64 - 1.0),
        };

        // The first chord is measured from the anchor's ACTUAL
        // position (the source is untouched by the op and need not
        // sit on the rail) so every minted Distance is exactly
        // satisfied at placement.
        let anchor_actual =
            sketch
                .get_point(&anchor_id)
                .ok_or_else(|| SketchOpError::EntityNotFound {
                    op: OP,
                    entity: anchor_id.to_string(),
                })?;
        let mut prev_point = anchor_id;
        let mut prev_pos = anchor_actual;
        let mut prev_circle = circle_source;
        for k in 1..count {
            let pos = position_at(s0 + step * k as f64);
            if !pos.x.is_finite() || !pos.y.is_finite() {
                return Err(SketchOpError::Unsupported {
                    op: OP,
                    reason: "rail evaluation failed during placement".to_string(),
                });
            }
            let pk = mint_point(
                sketch,
                pos,
                SketchOpKind::CurvePattern,
                Some(source),
                Some(k),
                &mut outcome,
            );
            mint_constraint(sketch, point_on_curve(pk, *rail), &mut outcome);
            match rail {
                // Arc rails: maintained spacing is ARC-LENGTH-TRUE
                // (SKETCH-DCM #45 follow-ups A — Slice-7 residual 5):
                // `ArcLength [rail, prev, next] = step` measures
                // r · sweep between the points' angular feet on the
                // LIVE carrier, so deforming the rail re-spaces the
                // instances at the true arc length, not the frozen
                // placement chord.
                EntityRef::Arc(_) => {
                    mint_constraint(
                        sketch,
                        Constraint::new_dimensional(
                            DimensionalConstraint::ArcLength(step),
                            vec![*rail, EntityRef::Point(prev_point), EntityRef::Point(pk)],
                            ConstraintPriority::High,
                        ),
                        &mut outcome,
                    );
                }
                // Spline rails: the 2D solver has no spline arc-length
                // residual — the maintained invariant remains ON-RAIL
                // contact + placement-measured CHORDS (documented on
                // the op; arc-length spacing is the placement rule).
                _ => {
                    let chord = prev_pos.distance_to(&pos);
                    mint_constraint(
                        sketch,
                        Constraint::new_dimensional(
                            DimensionalConstraint::Distance(chord),
                            vec![EntityRef::Point(prev_point), EntityRef::Point(pk)],
                            ConstraintPriority::High,
                        ),
                        &mut outcome,
                    );
                }
            }
            if let (Some(prev), Some(r)) = (prev_circle, source_radius) {
                let ck = sketch.add_circle_centered(pk, r)?;
                record_created(
                    sketch,
                    EntityRef::Circle(ck),
                    SketchOpKind::CurvePattern,
                    Some(source),
                    Some(k),
                    &mut outcome,
                );
                mint_constraint(
                    sketch,
                    Constraint::new_geometric(
                        GeometricConstraint::Equal,
                        vec![prev, EntityRef::Circle(ck)],
                        ConstraintPriority::High,
                    ),
                    &mut outcome,
                );
                prev_circle = Some(EntityRef::Circle(ck));
            }
            prev_point = pk;
            prev_pos = pos;
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod rounded_outline_tests {
    //! F1 helpers: a slot and a rounded rectangle are closed, contact-free,
    //! extrudable profiles of EXACT tangent arcs on shared points.
    use super::*;
    use crate::sketch2d::profile_contacts::profile_contacts;
    use crate::sketch2d::sketch_topology::{ProfileType, SketchTopology};
    use crate::sketch2d::{SketchAnchor, Tolerance2d};

    fn edge_kinds(s: &Sketch) -> (usize, usize) {
        let topo = SketchTopology::analyze(s, &Tolerance2d::default()).expect("topology");
        assert_eq!(
            topo.profile_type(),
            ProfileType::Simple,
            "{:?}",
            topo.issues()
        );
        assert!(topo.is_valid_for_extrusion());
        let AnalyticLoop::Edges(edges) =
            ProfileExtractor::analytic_loop_edges(s, &topo, &topo.loops()[0]).expect("loop")
        else {
            panic!("lines and arcs lift analytically");
        };
        let arcs = edges
            .iter()
            .filter(|e| matches!(e, ProfileEdge::Arc { .. }))
            .count();
        (edges.len() - arcs, arcs)
    }

    #[test]
    fn a_slot_is_two_lines_and_two_tangent_semicircles() {
        let s = Sketch::new("slot".to_string(), SketchAnchor::xy());
        let out =
            add_slot(&s, Point2d::new(-20.0, 5.0), Point2d::new(30.0, 5.0), 6.0).expect("slot");
        assert_eq!(out.op, SketchOpKind::Slot);
        assert_eq!(
            out.constraints_added.len(),
            4,
            "each end round tangent to both lines"
        );
        assert_eq!(edge_kinds(&s), (2, 2));
        assert!(profile_contacts(&s).is_free());
        let cert = s.certify();
        assert!(cert.constraints_satisfied, "tangency holds as built");
        for a in s.arcs().iter() {
            assert!((a.value().arc.radius - 6.0).abs() < 1e-12);
        }
    }

    #[test]
    fn a_rounded_rectangle_is_four_sides_and_four_tangent_rounds() {
        let s = Sketch::new("rr".to_string(), SketchAnchor::xy());
        let out = add_rounded_rectangle(&s, Point2d::new(10.0, -4.0), 80.0, 40.0, 8.0, 0.3)
            .expect("rounded rectangle");
        assert_eq!(out.op, SketchOpKind::RoundedRectangle);
        assert!(
            out.deleted.is_empty(),
            "net result: nothing pre-existing removed"
        );
        assert_eq!(edge_kinds(&s), (4, 4));
        assert!(profile_contacts(&s).is_free());
        assert!(s.certify().constraints_satisfied);
        assert_eq!(s.arcs().len(), 4);
        assert_eq!(s.lines().len(), 4);
    }

    #[test]
    fn a_round_of_half_the_short_side_is_refused_toward_a_slot() {
        let s = Sketch::new("rr".to_string(), SketchAnchor::xy());
        let err = add_rounded_rectangle(&s, Point2d::new(0.0, 0.0), 40.0, 20.0, 10.0, 0.0)
            .expect_err("no straight side left");
        assert!(err.to_string().contains("slot"), "{err}");
        assert!(s.lines().is_empty() && s.arcs().is_empty(), "nothing built");
    }
}
