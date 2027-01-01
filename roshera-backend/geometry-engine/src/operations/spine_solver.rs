//! Spine and rail computation (F3).
//!
//! Replaces the always-sampled bisector hack in
//! [`compute_rolling_ball_positions`](crate::operations::fillet) with
//! an explicit dispatch on the `(face_a, face_b, edge_kind,
//! radius_schedule)` tuple:
//!
//! * **Analytic arms** for surface pairs that admit a closed-form
//!   spine (plane/plane, plane/cylinder, plane/sphere, coaxial
//!   cylinder/cylinder).
//! * **Marching arm** for NURBS-NURBS and the oblique-axis cases
//!   that don't close in elementary form. Driven by the F1-γ
//!   bisection primitive and the F1-δ SSI-style corrector divergence
//!   guard.
//!
//! F3-α (this slice) lands the module skeleton plus **one** analytic
//! arm — plane/plane. Every other surface pair returns `Ok(None)`,
//! and the caller in [`crate::operations::fillet`] falls through to
//! the legacy bisector path. This keeps the change net-additive: no
//! existing test result moves until F3-γ wires in the marching solver
//! and F3-δ deletes the legacy path entirely.
//!
//! # Why a separate module
//!
//! The legacy bisector path is ~600 LoC inside `fillet.rs` and is
//! load-bearing for chamfer too (chamfer uses the same rolling-ball
//! skeleton; cross-section differs). Pulling it out into a single
//! place lets:
//!
//! * F3-β–δ work on one solver without touching the fillet entry-point.
//! * Chamfer reuse the same dispatch (F3-δ).
//! * Tests pin the **kind** of solver chosen for each surface pair
//!   (analytic vs marched) — a regression that flips a known-analytic
//!   case onto the marched path is visible immediately.

#![allow(clippy::indexing_slicing)] // Indexed access into bounded sample arrays.

use crate::math::frame::{parallel_transport_frames, FrameAtStation};
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::blend_graph::{eased, BlendGraph, BlendRadius};
use crate::operations::diagnostics::BlendFailure;
use crate::operations::edge_classification::{find_adjacent_faces, geometry_signed_edge_tangent};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::fillet_robust::robust_face_angle;
use crate::operations::{OperationError, OperationResult};
use crate::primitives::curve::{Arc, Curve, Line, NurbsCurve};
use crate::primitives::edge::{Edge, EdgeId};
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::surface::{Cylinder, Plane, RuledSurface, Sphere, Surface, SurfaceType};
use crate::primitives::topology_builder::BRepModel;

/// No spine is solved between faces, one of them curved, this near, in radians, to
/// flush or to folded back on each other.
pub(super) const NEAR_FLUSH: f64 = 0.1;

/// Which solver produced this spine. Tests pin the kind so a
/// regression that silently routes plane/plane through marching is
/// surfaced immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolverKind {
    /// Two planes — straight-line spine, exact closed form.
    AnalyticPlanePlane,
    /// Plane + cylinder (perpendicular or axis-parallel) — circular
    /// arc or straight-line spine. Wired in F3-β.
    AnalyticPlaneCylinder,
    /// Plane + sphere — circular arc spine in offset plane. F3-β.
    AnalyticPlaneSphere,
    /// Two walls straight along a straight edge, one of them round —
    /// straight-line spine parallel to the edge, exact closed form.
    AnalyticParallelWalls,
    /// General case: arc-length-marched predictor + alternate-
    /// projection corrector. Wired in F3-γ.
    Marched {
        /// Number of predictor (arc-length) steps taken along the edge.
        predictor_steps: usize,
        /// Worst-case corrector iteration count across the chain.
        corrector_iters: usize,
    },
}

/// A single sampled station along the spine. Each station carries
/// the spine point, both rail (contact) points, and the radius the
/// rolling ball had at this parameter.
#[derive(Debug, Clone, Copy)]
pub struct SpineRailSample {
    /// Parameter on the source edge curve, `[0, 1]`.
    pub edge_parameter: f64,
    /// Cumulative arc length along the spine from the first sample,
    /// in model units. `samples[0].arc_length == 0.0`.
    pub arc_length: f64,
    /// Spine point — locus of the rolling ball centre.
    pub center: Point3,
    /// Rail point on `face_a` — where the ball touches face A.
    pub contact_a: Point3,
    /// Rail point on `face_b` — where the ball touches face B.
    pub contact_b: Point3,
    /// Ball radius at this station (constant for `Constant` schedules,
    /// interpolated for `Linear` / `Variable`).
    pub radius: f64,
}

/// Result of a successful spine solve.
///
/// The three curves (`spine`, `rail_a`, `rail_b`) are fully fitted
/// continuous curves usable by F4 (blend surface construction). For
/// the F3-α plane/plane arm they are exact straight [`Line`]s; F3-β
/// will fit cubic NURBS for the analytic-with-arc cases; F3-γ fits
/// from marched samples. `samples` is the discrete sampling that
/// produced them, retained so the legacy
/// [`crate::operations::fillet`] downstream pipeline can be fed a
/// byte-compatible `RollingBallData` during the F3-α–γ parallel-
/// deployment window.
pub struct SpineRail {
    /// Spine curve — centre of the rolling ball.
    pub spine: Box<dyn Curve>,
    /// Rail curve on face A — contact locus on the first supporting face.
    pub rail_a: Box<dyn Curve>,
    /// Rail curve on face B — contact locus on the second supporting face.
    pub rail_b: Box<dyn Curve>,
    /// Discrete samples used to build the curves. Always non-empty;
    /// `samples.len() >= options.min_samples` for analytic arms.
    pub samples: Vec<SpineRailSample>,
    /// Rotation-minimising frame at each station. Empty for plane/
    /// plane (the spine is a straight line — frames degenerate to a
    /// fixed basis; F4 reconstructs them analytically when needed).
    /// Populated by the marching solver in F3-γ.
    pub frames: Vec<FrameAtStation>,
    /// Which dispatch arm produced this rail.
    pub solver_kind: SolverKind,
}

impl std::fmt::Debug for SpineRail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpineRail")
            .field("solver_kind", &self.solver_kind)
            .field("samples", &self.samples.len())
            .field("frames", &self.frames.len())
            .finish()
    }
}

/// Sub-interval of the edge parameter range `[0, 1]` over which the
/// spine should be solved. Defaults to [`ParamTrim::FULL`] — the
/// entire edge. F3-δ.3 introduces it so [`solve_spine_for_chain`]
/// can retract a spine's endpoints by the corner setbacks stored in
/// [`crate::operations::blend_graph::BlendEdge::start_setback`] /
/// `end_setback`.
///
/// Internal/transient: callers outside [`solve_spine_for_chain`]
/// generally want [`ParamTrim::FULL`]. Stored on [`SpineOptions`]
/// rather than threaded as a separate argument so the solver dispatch
/// signatures stay stable across F3-α/β/γ.
#[derive(Debug, Clone, Copy)]
pub struct ParamTrim {
    /// Lower bound on the trimmed parameter range.
    pub t_start: f64,
    /// Upper bound on the trimmed parameter range.
    pub t_end: f64,
}

impl ParamTrim {
    /// Untrimmed full edge — `[0, 1]`. The pre-F3-δ.3 implicit default.
    pub const FULL: ParamTrim = ParamTrim {
        t_start: 0.0,
        t_end: 1.0,
    };

    /// Map a normalised sample fraction `frac ∈ [0, 1]` into the
    /// trimmed edge parameter range. With `FULL` this is the identity.
    #[inline]
    pub fn map(&self, frac: f64) -> f64 {
        self.t_start + (self.t_end - self.t_start) * frac
    }

    /// `true` iff this trim covers the whole edge — used to gate
    /// closed-edge (full revolution) treatment in the arc-based
    /// analytic solvers. A non-FULL trim implies a corner setback at
    /// at least one endpoint, in which case the edge can no longer be
    /// treated as topologically closed even if [`Edge::is_loop`]
    /// returns true.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.t_start == 0.0 && self.t_end == 1.0
    }
}

impl Default for ParamTrim {
    fn default() -> Self {
        Self::FULL
    }
}

/// Options threaded through every solver arm.
#[derive(Debug, Clone)]
pub struct SpineOptions {
    /// Geometric tolerance — fed into [`robust_face_angle`] and any
    /// internal curve fitting / arc-length integration.
    pub tolerance: Tolerance,
    /// Minimum number of stations sampled along the edge. Analytic
    /// arms may emit exactly this many; marching arms may emit more.
    pub min_samples: usize,
    /// Hard cap on station count. Refinement stops once the cap is
    /// hit even if the curvature-adaptive refinement would request
    /// more.
    pub max_samples: usize,
    /// Trimmed edge parameter sub-range. Defaults to
    /// [`ParamTrim::FULL`]. [`solve_spine_for_chain`] computes a
    /// retracted sub-range from the chain's
    /// [`crate::operations::blend_graph::BlendEdge`] setbacks when
    /// `honor_setbacks` is `true`. All inner solver sample loops
    /// iterate over `trim.map(frac)` rather than the literal
    /// `frac` so analytic and marching arms honour the retraction
    /// uniformly.
    pub edge_param_trim: ParamTrim,
    /// When `true`, [`solve_spine_for_chain`] consults the chain's
    /// [`crate::operations::blend_graph::BlendEdge::start_setback`]
    /// and `end_setback` fields and trims the spine parameter range
    /// accordingly. F3-δ.3 lands the wiring; entry points that don't
    /// build a [`BlendGraph`] (today this is the path through
    /// [`solve_spine_for_edge`]) leave the trim at
    /// [`ParamTrim::FULL`] regardless of this flag.
    pub honor_setbacks: bool,
    /// When `true`, surface pairs that no analytic arm recognises
    /// route to the F3-γ marching solver instead of returning
    /// `Ok(None)` to the caller. **Default is `true`** as of F3-δ.2:
    /// F3-δ.1 added planar-ruled-surface promotion so flat extruded
    /// side walls (the dominant source of marching-corrector noise
    /// against `RuledSurface::closest_point`) route through the
    /// plane/plane analytic arm before marching is even considered.
    /// Genuinely non-planar pairs that survive promotion are exactly
    /// the cases marching exists for, and we want them on the
    /// hardened solver — not the legacy bisector. Callers in hot
    /// paths that have a reason to stay on the analytic-only
    /// envelope (regression fixtures, parallel-deployment toggles)
    /// can still pass `enable_marching: false` explicitly.
    pub enable_marching: bool,
}

impl Default for SpineOptions {
    fn default() -> Self {
        Self {
            tolerance: Tolerance::default(),
            min_samples: 32,
            max_samples: 2048,
            honor_setbacks: true,
            enable_marching: true,
            edge_param_trim: ParamTrim::FULL,
        }
    }
}

/// Sample a [`BlendRadius`] schedule at edge parameter `t ∈ [0, 1]`.
///
/// * `Constant(r)` — returns `r` regardless of `t`.
/// * `Linear { start, end }` — linear interpolation `start + (end −
///   start) · t`, with `t` clamped to `[0, 1]`.
/// * `Variable(samples)` — piecewise-linear interpolation between
///   adjacent `(t_i, r_i)` pairs; `t` outside the sample range
///   clamps to the first/last sample's radius.
/// * `Eased { start, end }` — as [`eased`] goes.
///
/// F3-ε.1: this is the single shared per-station radius resolver
/// used by every analytic arm and by the marching corrector. The
/// arms pass each station's edge parameter through `sample_radius`
/// before computing offsets / contacts, so `Linear` and `Variable`
/// schedules flow end-to-end on the surface pairs whose analytic
/// closed form is parameterised by a single scalar radius per
/// station.
fn sample_radius(schedule: &BlendRadius, t: f64) -> f64 {
    match schedule {
        BlendRadius::Constant(r) => *r,
        BlendRadius::Linear { start, end } => {
            let t_c = t.clamp(0.0, 1.0);
            start + (end - start) * t_c
        }
        BlendRadius::Variable(samples) => interp_variable(samples, t),
        BlendRadius::Eased { start, end } => eased(*start, *end, t),
    }
}

/// Piecewise-linear interpolation over a `Variable` radius schedule.
///
/// Samples are assumed to be sorted by their first component (the
/// schedule parameter). Values of `t` outside the sample range clamp
/// to the nearest endpoint — variable schedules are interpreted as
/// constant-value extensions beyond their first / last sample
/// rather than extrapolated, matching the F2-β
/// [`BlendRadius::Variable`] documentation.
fn interp_variable(samples: &[(f64, f64)], t: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let n = samples.len();
    if t <= samples[0].0 {
        return samples[0].1;
    }
    if t >= samples[n - 1].0 {
        return samples[n - 1].1;
    }
    for window in samples.windows(2) {
        let (t0, r0) = window[0];
        let (t1, r1) = window[1];
        if t >= t0 && t <= t1 {
            let span = t1 - t0;
            if span.abs() < f64::EPSILON {
                return r0;
            }
            let alpha = (t - t0) / span;
            return r0 + (r1 - r0) * alpha;
        }
    }
    samples[n - 1].1
}

/// Return `Some(r)` when `schedule` reduces to a single constant
/// value (within `f64::EPSILON`), `None` otherwise.
///
/// Drives the fast-path branch in analytic arms that emit exact
/// `Line` / `Arc` primitives only for constant radius — variable
/// schedules sample the analytic closed form at uniform stations
/// and fit the spine / rails through those sample arrays.
fn schedule_constant_value(schedule: &BlendRadius) -> Option<f64> {
    match schedule {
        BlendRadius::Constant(r) => Some(*r),
        BlendRadius::Linear { start, end } | BlendRadius::Eased { start, end } => {
            if (start - end).abs() < f64::EPSILON {
                Some(*start)
            } else {
                None
            }
        }
        BlendRadius::Variable(samples) => {
            if samples.is_empty() {
                return None;
            }
            let first = samples[0].1;
            if samples
                .iter()
                .all(|(_, r)| (*r - first).abs() < f64::EPSILON)
            {
                Some(first)
            } else {
                None
            }
        }
    }
}

/// Validate that every radius value in the schedule is strictly
/// positive and finite. Returns the minimum value on success
/// (useful for the F6 over-radius / curvature check), an
/// `InvalidRadius` error on failure.
fn validate_schedule_positive(schedule: &BlendRadius) -> OperationResult<f64> {
    let r_min = schedule.min_value();
    let r_max = schedule.max_value();
    if !(r_min > 0.0 && r_min.is_finite() && r_max.is_finite()) {
        return Err(OperationError::InvalidRadius(r_min));
    }
    Ok(r_min)
}

/// Build a `Box<dyn Curve>` from an ordered sequence of sample
/// points. If the points are colinear within `tol` emit an exact
/// `Line` (matching the analytic-arm fast path for constant
/// radius); otherwise fit a cubic NURBS through the samples.
///
/// `samples.len() >= 2` is required. For `Variable` / `Linear`
/// non-constant schedules the analytic arms enforce
/// `samples.len() >= 4` so the cubic NURBS fit has enough control
/// points; the `points_are_collinear` short-circuit absorbs the
/// (rare) variable-schedule case where the resolved per-station
/// radii happen to leave the sample locus straight in 3D.
fn fit_curve_or_line(samples: &[Point3], tol: f64) -> OperationResult<Box<dyn Curve>> {
    if samples.len() < 2 {
        return Err(OperationError::InternalError(
            "fit_curve_or_line requires at least 2 points".into(),
        ));
    }
    if points_are_collinear(samples, tol) {
        return Ok(Box::new(Line::new(samples[0], samples[samples.len() - 1])));
    }
    let n = samples.len();
    // NurbsCurve::fit_to_points needs at least degree+1 control
    // points; pick the largest degree consistent with `n`, capped
    // at 3 (cubic — matches marched-solver convention and is what
    // F4 expects for downstream pipe / NURBS-skin sampling).
    let degree = 3.min(n.saturating_sub(1)).max(1);
    Ok(Box::new(
        NurbsCurve::fit_to_points(samples, degree, tol).map_err(|e| {
            OperationError::NumericalError(format!("Spine/rail NURBS fit failed: {:?}", e))
        })?,
    ))
}

/// Resolve a spine for one connected blend chain.
///
/// In F3-α we only handle single-edge chains analytically.
/// Multi-edge tangent chains return `Ok(None)` so the caller falls
/// through to the legacy bisector path. F3-γ will wire chain-level
/// marching using the F2-β chain ids.
///
/// `graph` carries the per-edge radius schedule (and setback fields
/// once F3-δ honours them). F3-ε.1 lifts the previous
/// constant-only restriction: `Linear { start, end }` and
/// `Variable(samples)` schedules now flow end-to-end. Each analytic
/// arm samples the schedule per-station at the resolved edge
/// parameter, and the marching corrector threads the per-station
/// radius into its alternate-projection update. The plane/sphere
/// arm retains its closed-form arc construction only for constant
/// schedules; non-constant inputs there route to the marching
/// solver.
pub fn solve_spine_for_chain(
    model: &BRepModel,
    chain: &[EdgeId],
    graph: &BlendGraph,
    options: &SpineOptions,
) -> OperationResult<Option<SpineRail>> {
    if chain.len() != 1 {
        return Ok(None);
    }
    let edge_id = chain[0];
    let blend_edge = match graph.edge(edge_id) {
        Some(b) => b,
        None => return Ok(None),
    };
    let schedule = &blend_edge.radius;
    // F3-ε.1: validate the schedule rather than collapsing it to a
    // scalar. Every station radius must be strictly positive and
    // finite; `min_value` summarises the worst case for the
    // F6 / curvature feasibility check that comes next.
    validate_schedule_positive(schedule)?;

    // Discover the two supporting faces. find_adjacent_faces walks
    // every shell and returns up to N faces incident to the edge.
    // For manifold edges this is exactly two; anything else is not
    // a candidate for analytic dispatch.
    let faces = find_adjacent_faces(model, edge_id);
    if faces.len() != 2 {
        return Ok(None);
    }

    // F3-δ.3: compute the setback-derived parameter trim. With
    // `honor_setbacks` off, or with both setbacks unset/zero, this
    // returns `ParamTrim::FULL` and the solvers iterate the entire
    // edge — preserving pre-F3-δ.3 behaviour. With non-zero
    // setbacks we retract the spine endpoints by converting each
    // setback arc-length to a normalised edge parameter via the
    // edge's total length.
    let trim = if options.honor_setbacks {
        let edge_ref = model.edges.get(edge_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!("Edge {} not found", edge_id))
        })?;
        compute_setback_trim(edge_ref, blend_edge, &model.curves, options.tolerance)?
    } else {
        ParamTrim::FULL
    };

    let mut effective_options = options.clone();
    effective_options.edge_param_trim = trim;
    solve_spine_for_edge_with_schedule(
        model,
        edge_id,
        faces[0],
        faces[1],
        schedule,
        &effective_options,
    )
}

/// Convert a chain edge's [`BlendEdge`] setbacks (arc-length
/// distances stamped at the start and end vertices by the F2-γ
/// setback solver) into a [`ParamTrim`] on the edge's normalised
/// parameter range `[0, 1]`.
///
/// Assumes the edge curve is arc-length-proportional in its native
/// parameterisation — exact for [`Line`] and [`Arc`] (the only
/// curves that back today's analytic-arm-eligible edges), and a
/// close approximation for [`NurbsCurve`] when the curve is fitted
/// to uniform sampling. F4 will refine to inverse arc-length lookup
/// when variable-radius blends require sub-parameter precision.
///
/// Returns `Err` if the setback sum reaches or exceeds the edge
/// length — in that case the corner geometry cannot accommodate a
/// constant-radius blend at the requested setback and the caller
/// must either fall back to a smaller radius or to a variable-
/// radius schedule that vanishes at the corner.
fn compute_setback_trim(
    edge: &Edge,
    blend_edge: &crate::operations::blend_graph::BlendEdge,
    curves: &crate::primitives::curve::CurveStore,
    tolerance: Tolerance,
) -> OperationResult<ParamTrim> {
    let start_setback = blend_edge.start_setback.unwrap_or(0.0).max(0.0);
    let end_setback = blend_edge.end_setback.unwrap_or(0.0).max(0.0);
    if start_setback <= 0.0 && end_setback <= 0.0 {
        return Ok(ParamTrim::FULL);
    }
    let length = edge.compute_arc_length(curves, tolerance).map_err(|e| {
        OperationError::NumericalError(format!("Edge length compute failed: {:?}", e))
    })?;
    if !(length > 0.0) {
        return Err(OperationError::InvalidGeometry(
            "Edge has non-positive arc length; cannot apply setback".into(),
        ));
    }
    if start_setback + end_setback >= length {
        return Err(OperationError::InvalidGeometry(format!(
            "Setbacks ({} + {}) consume entire edge length {}",
            start_setback, end_setback, length
        )));
    }
    Ok(ParamTrim {
        t_start: start_setback / length,
        t_end: 1.0 - end_setback / length,
    })
}

/// Resolve a spine for one blend edge given its two supporting
/// faces and a constant scalar radius.
///
/// Thin wrapper around [`solve_spine_for_edge_with_schedule`] that
/// builds a [`BlendRadius::Constant`] schedule from `radius`. Kept
/// in place so callers (today: every internal test and any
/// external scalar-radius entry point) that don't construct a
/// schedule themselves get the historical signature unchanged.
/// F3-ε.1 added the `_with_schedule` variant for variable-radius
/// flows from the chain-level entry point in
/// [`solve_spine_for_chain`].
pub fn solve_spine_for_edge(
    model: &BRepModel,
    edge_id: EdgeId,
    face_a: FaceId,
    face_b: FaceId,
    radius: f64,
    options: &SpineOptions,
) -> OperationResult<Option<SpineRail>> {
    if !(radius > 0.0 && radius.is_finite()) {
        return Err(OperationError::InvalidRadius(radius));
    }
    let schedule = BlendRadius::Constant(radius);
    solve_spine_for_edge_with_schedule(model, edge_id, face_a, face_b, &schedule, options)
}

/// Resolve a spine for one blend edge given its two supporting
/// faces and a [`BlendRadius`] schedule.
///
/// Returns `Ok(Some(_))` iff the surface pair matches an analytic
/// arm that admits the supplied schedule, or — when
/// [`SpineOptions::enable_marching`] is true — when the marching
/// solver produces a converged spine. Returns `Ok(None)` only when
/// marching is disabled and no analytic arm claims the pair (the
/// legacy bisector path is the caller's fallback). `Err` is
/// reserved for invalid inputs (missing entity, schedule with a
/// non-positive radius value, degenerate near-tangent geometry).
///
/// F3-ε.1: per-station radius variation is supported on plane /
/// plane and plane / cylinder analytic arms. Plane / sphere keeps
/// its closed-form arc construction only for schedules that
/// reduce to a single constant value; non-constant schedules
/// there return `Ok(None)` from the analytic arm so the
/// dispatcher routes them through the marching solver, which hands a
/// straight edge between walls straight along it to
/// [`super::parallel_walls`] first.
pub fn solve_spine_for_edge_with_schedule(
    model: &BRepModel,
    edge_id: EdgeId,
    face_a: FaceId,
    face_b: FaceId,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<Option<SpineRail>> {
    validate_schedule_positive(schedule)?;
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Edge {} not found", edge_id)))?
        .clone();
    let face_a_ref = model
        .faces
        .get(face_a)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {} not found", face_a)))?;
    let face_b_ref = model
        .faces
        .get(face_b)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {} not found", face_b)))?;
    let surface_a = model.surfaces.get(face_a_ref.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface for face {} not found", face_a))
    })?;
    let surface_b = model.surfaces.get(face_b_ref.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface for face {} not found", face_b))
    })?;

    // Dispatch on the (effective) surface-type tuple. F3-α landed
    // plane/plane; F3-β adds plane/cylinder (perpendicular +
    // parallel-tangent sub-cases) and plane/sphere. F3-γ shipped
    // the marching solver; F3-δ.2 promotes it to the default
    // fallback for non-analytic pairs (see
    // [`SpineOptions::enable_marching`] for the per-call opt-out).
    // When `enable_marching` is `true` and no analytic arm claims
    // the pair, marching takes over; when explicitly disabled we
    // return `Ok(None)` so [`fillet`] falls through to the legacy
    // bisector path.
    //
    // F3-δ.1 introduces planar-ruled-surface *promotion*: extrusion
    // produces [`RuledSurface`] side walls (not [`Plane`] faces) but
    // their geometry is exactly a plane whenever both rails are
    // [`Line`](crate::primitives::curve::Line)s with coplanar
    // corners — which is the universal case for prism walls. Without
    // promotion these faces fall through to the wildcard arm and
    // the marching solver's corrector can't beat
    // [`RuledSurface::closest_point`]'s 30×10 grid noise floor
    // (~1e-4 vs target 1e-6). With promotion they route through the
    // plane/plane (or plane/cylinder, plane/sphere) analytic arms
    // exactly as if extrude had emitted [`Plane`] faces directly.
    let effective_plane_a = effective_plane(surface_a, &options.tolerance);
    let effective_plane_b = effective_plane(surface_b, &options.tolerance);
    let effective_type_a = effective_plane_a
        .as_ref()
        .map_or_else(|| surface_a.surface_type(), |_| SurfaceType::Plane);
    let effective_type_b = effective_plane_b
        .as_ref()
        .map_or_else(|| surface_b.surface_type(), |_| SurfaceType::Plane);

    let analytic_result: OperationResult<Option<SpineRail>> =
        match (effective_type_a, effective_type_b) {
            (SurfaceType::Plane, SurfaceType::Plane) => {
                let plane_a = effective_plane_a.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane A missing".into())
                })?;
                let plane_b = effective_plane_b.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane B missing".into())
                })?;
                solve_plane_plane(
                    model, &edge, edge_id, face_a, face_b, plane_a, plane_b, schedule, options,
                )
                .map(Some)
            }
            (SurfaceType::Plane, SurfaceType::Cylinder) => {
                let plane = effective_plane_a.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane A missing".into())
                })?;
                match effective_cylinder(surface_b)? {
                    Some(cylinder) => solve_plane_cylinder(
                        model, &edge, edge_id, face_a, face_b, plane, &cylinder,
                        /*plane_is_a=*/ true, schedule, options,
                    ),
                    None => Ok(None),
                }
            }
            (SurfaceType::Cylinder, SurfaceType::Plane) => {
                let plane = effective_plane_b.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane B missing".into())
                })?;
                match effective_cylinder(surface_a)? {
                    Some(cylinder) => solve_plane_cylinder(
                        model, &edge, edge_id, face_a, face_b, plane, &cylinder,
                        /*plane_is_a=*/ false, schedule, options,
                    ),
                    None => Ok(None),
                }
            }
            (SurfaceType::Plane, SurfaceType::Sphere) => {
                let plane = effective_plane_a.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane A missing".into())
                })?;
                let sphere = surface_b.as_any().downcast_ref::<Sphere>().ok_or_else(|| {
                    OperationError::InternalError("Sphere downcast failed".into())
                })?;
                solve_plane_sphere(
                    model, &edge, edge_id, face_a, face_b, plane, sphere,
                    /*plane_is_a=*/ true, schedule, options,
                )
            }
            (SurfaceType::Sphere, SurfaceType::Plane) => {
                let sphere = surface_a.as_any().downcast_ref::<Sphere>().ok_or_else(|| {
                    OperationError::InternalError("Sphere downcast failed".into())
                })?;
                let plane = effective_plane_b.as_ref().ok_or_else(|| {
                    OperationError::InternalError("Effective plane B missing".into())
                })?;
                solve_plane_sphere(
                    model, &edge, edge_id, face_a, face_b, plane, sphere,
                    /*plane_is_a=*/ false, schedule, options,
                )
            }
            _ => Ok(None),
        };

    match analytic_result {
        Ok(Some(rail)) => Ok(Some(rail)),
        Ok(None) => {
            if options.enable_marching {
                solve_marching(
                    model, &edge, edge_id, face_a, face_b, surface_a, surface_b, schedule, options,
                )
                .map(Some)
            } else {
                Ok(None)
            }
        }
        Err(e) => Err(e),
    }
}

/// Resolve a face's *effective* [`Plane`] for dispatch purposes.
///
/// Returns `Some(_)` when:
/// * `surface` is a [`Plane`] — the stored plane is cloned out.
/// * `surface` is a [`RuledSurface`] whose two rails are
///   [`Line`](crate::primitives::curve::Line)s and whose four corner
///   points are coplanar — a synthesised [`Plane`] through those
///   corners is returned (see [`try_promote_ruled_to_plane`]).
///
/// Returns `None` for every other surface type (and for ruled
/// surfaces with curved rails, with collinear corners, or with
/// non-coplanar corners). Callers fall through to the wildcard
/// dispatch arm, which routes to marching (if
/// [`SpineOptions::enable_marching`]) or returns `Ok(None)` so the
/// legacy bisector path picks the case up.
pub(super) fn effective_plane(surface: &dyn Surface, tolerance: &Tolerance) -> Option<Plane> {
    if let Some(p) = surface.as_any().downcast_ref::<Plane>() {
        return Some(p.clone());
    }
    if let Some(r) = surface.as_any().downcast_ref::<RuledSurface>() {
        return try_promote_ruled_to_plane(r, tolerance);
    }
    None
}

/// Detect when a [`RuledSurface`] is geometrically a plane and, if
/// so, synthesise the corresponding [`Plane`].
///
/// Promotion is conservative — both rails must be
/// [`Line`](crate::primitives::curve::Line)s and the four corner
/// points must be coplanar to within `tolerance.distance()` (scaled
/// by the local diagonal length to absorb large-coordinate models).
/// This is exactly the case extrusion produces: each prism wall has
/// `curve1` = a base-sketch edge and `curve2` = the same edge
/// translated by the extrude vector, so the four corners form a
/// parallelogram and are trivially coplanar.
///
/// Curved-rail ruled surfaces (e.g. the lateral surface of a
/// cylinder built as a ruled surface between two coaxial arcs) are
/// *not* promoted — sampling two coaxial arcs would produce coplanar
/// rail endpoints but the interior of the ruled surface bows away
/// from the chord plane, and only the marching solver handles them
/// correctly.
fn try_promote_ruled_to_plane(ruled: &RuledSurface, tolerance: &Tolerance) -> Option<Plane> {
    let line1 = ruled.curve1.as_any().downcast_ref::<Line>()?;
    let line2 = ruled.curve2.as_any().downcast_ref::<Line>()?;

    let p1 = line1.start;
    let p2 = line1.end;
    let p3 = line2.start;
    let p4 = line2.end;

    let diag = ((p1 - p3).magnitude())
        .max((p1 - p4).magnitude())
        .max((p2 - p3).magnitude())
        .max((p2 - p4).magnitude())
        .max(1.0);
    let abs_tol = tolerance.distance() * diag;

    // Try plane through (p1, p2, p3); if degenerate (collinear), try
    // (p1, p2, p4). If both triangles are degenerate the four points
    // are collinear — a degenerate "ruled surface" we refuse to
    // promote (it's a 1D object, not a plane).
    let v12 = p2 - p1;
    let v13 = p3 - p1;
    let cross_123 = v12.cross(&v13);
    let mag_123 = cross_123.magnitude();
    if mag_123 > 1e-12 {
        let normal = cross_123 / mag_123;
        let dev = (p4 - p1).dot(&normal).abs();
        if dev <= abs_tol {
            return Plane::from_three_points(p1, p2, p3).ok();
        }
        return None;
    }

    let v14 = p4 - p1;
    let cross_124 = v12.cross(&v14);
    let mag_124 = cross_124.magnitude();
    if mag_124 > 1e-12 {
        let normal = cross_124 / mag_124;
        let dev = (p3 - p1).dot(&normal).abs();
        if dev <= abs_tol {
            return Plane::from_three_points(p1, p2, p4).ok();
        }
        return None;
    }

    // All four corners collinear — degenerate ruled surface.
    None
}

/// Closed-form spine + rail solve for two planar faces.
///
/// The two supporting planes have constant outward normals
/// `n_a, n_b`. The rolling-ball centre therefore traces a straight
/// line parallel to the edge, offset by `d = radius / sin(α/2)` in
/// the bisector direction (or `-bisector` for convex edges, where
/// the ball lives inside the solid). Contacts on each face are
/// `center ± radius · n_i` with sign determined by the edge's
/// signed dihedral.
///
/// The math is identical to the legacy
/// [`compute_rolling_ball_positions`](crate::operations::fillet)
/// for the plane/plane special case — that path samples the bisector
/// at every parameter unnecessarily, but the *result* per sample is
/// the same. This is why F3-α is a numerically-conservative landing:
/// the dihedral matrix tests pass within 1e-8 of legacy, by
/// construction.
#[allow(clippy::too_many_arguments)]
fn solve_plane_plane(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face_a: FaceId,
    _face_b: FaceId,
    _plane_a: &Plane,
    _plane_b: &Plane,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<SpineRail> {
    // Outward-oriented face normals at the edge midpoint.
    // `get_face_oriented_normal` bakes in the `FaceOrientation` sign
    // — using the raw plane normals here would silently invert the
    // offset for every Backward-oriented face (half of any solid).
    let midpoint = edge.evaluate(0.5, &model.curves)?;
    let normal_a = get_face_oriented_normal(model, face_a, &midpoint)?;
    let normal_b = get_face_oriented_normal(model, _face_b, &midpoint)?;

    // Signed dihedral. Edge tangent must be rotated into face A's
    // loop direction so the sign is a geometric (convex/concave)
    // invariant rather than an artefact of the curve's parameter
    // direction. Identical to `compute_rolling_ball_positions`'
    // sign-correctness convention.
    // Fix A (wave-3): the loop-direction sign comes from face A's outward
    // normal + edge-local interior geometry, NOT the stored loop-winding flag
    // (which boolean Difference can leave inconsistent with the flipped normal
    // on tool-derived Backward faces — mis-signing the dihedral and hence the
    // ball-side/offset_sign below). Shared with the classifier + fillet +
    // chamfer sites via `geometry_signed_edge_tangent`.
    let edge_tangent_in_loop =
        geometry_signed_edge_tangent(model, edge_id, face_a, &normal_a, &midpoint)?;
    let dihedral = robust_face_angle(
        &normal_a,
        &normal_b,
        &edge_tangent_in_loop,
        &options.tolerance,
    )
    .map_err(|e| OperationError::NumericalError(format!("Dihedral compute failed: {:?}", e)))?;

    let abs_angle = dihedral.abs();
    // Two planes have an exact ball at every angle; only where they are one
    // plane, or folded onto each other, is there no edge to round.
    let least = options.tolerance.angle();
    if abs_angle < least || (std::f64::consts::PI - abs_angle) < least {
        return Err(OperationError::InvalidGeometry(
            "the two faces are one plane, to the tolerance: there is no corner to round"
                .to_string(),
        ));
    }

    let bisector = (normal_a + normal_b).normalize().map_err(|e| {
        OperationError::NumericalError(format!("Bisector normalization failed: {:?}", e))
    })?;
    let bisector_dot_na = bisector.dot(&normal_a);
    if bisector_dot_na.abs() < 1e-9 {
        return Err(OperationError::NumericalError(
            "Bisector orthogonal to face normal — degenerate dihedral".to_string(),
        ));
    }

    // Sign convention matches `compute_rolling_ball_positions`:
    //  - Convex (dihedral > 0): ball lives inside the solid; centre
    //    is offset in the −bisector direction; contacts are at
    //    `centre + r·n_i` (normals point outward from the ball's
    //    occupied volume back onto each face).
    //  - Concave (dihedral < 0): ball lives in the cavity; centre
    //    offset is +bisector; contacts are at `centre − r·n_i`.
    let (offset_sign, contact_sign) = if dihedral > 0.0 {
        (-1.0, 1.0)
    } else {
        (1.0, -1.0)
    };

    // F3-ε.1: the per-station offset distance is `r_t /
    // bisector_dot_na` where `r_t = sample_radius(schedule, t)`.
    // For `Constant` and equal-endpoint `Linear` schedules this is
    // a single scalar shared across every station — same as the
    // pre-F3-ε constant-radius path. For `Linear` ramps and
    // `Variable` tables each station's centre is offset by its own
    // distance and the spine traces a curve through the bisector
    // plane.
    //
    // Non-constant schedules need at least 4 samples so a cubic
    // NURBS fit has enough control points. Constant schedules keep
    // the existing `.max(2)` floor so legacy tests are unaffected.
    let is_constant = schedule_constant_value(schedule);
    let min_required = if is_constant.is_some() { 2 } else { 4 };
    let n_samples = options.min_samples.max(min_required);
    let mut samples: Vec<SpineRailSample> = Vec::with_capacity(n_samples);
    let mut prev_center: Option<Point3> = None;
    let mut cumulative_arc = 0.0;
    for i in 0..n_samples {
        // F3-δ.3: trim-aware parameterisation. `frac` walks `[0, 1]`
        // uniformly; `t` is the corresponding edge parameter under
        // the active [`ParamTrim`]. With `ParamTrim::FULL` this
        // collapses to the legacy uniform-t sampling.
        let frac = i as f64 / (n_samples as f64 - 1.0);
        let t = options.edge_param_trim.map(frac);
        let edge_point = edge.evaluate(t, &model.curves)?;
        // F3-ε.1: per-station radius sampling. `sample_radius` is a
        // no-op pass-through for `Constant`; for `Linear` /
        // `Variable` it returns the schedule's value at the
        // resolved edge parameter `t`.
        let r_t = sample_radius(schedule, t);
        let offset_distance_t = r_t / bisector_dot_na;
        let center = edge_point + bisector * (offset_sign * offset_distance_t);
        let contact_a = center + normal_a * (contact_sign * r_t);
        let contact_b = center + normal_b * (contact_sign * r_t);

        if let Some(prev) = prev_center {
            cumulative_arc += (center - prev).magnitude();
        }
        prev_center = Some(center);

        samples.push(SpineRailSample {
            edge_parameter: t,
            arc_length: cumulative_arc,
            center,
            contact_a,
            contact_b,
            radius: r_t,
        });
    }

    // For constant schedules the three curves are exact straight
    // lines — build them as [`Line`] rather than fitting a degree-3
    // NURBS to 32 colinear points (preserves the pre-F3-ε exact-
    // primitive fast path).
    //
    // For non-constant schedules the spine is generally a planar
    // curve in the (edge × bisector) plane and the rails are
    // planar curves in each supporting face. [`fit_curve_or_line`]
    // short-circuits to `Line` when the resolved sample locus
    // *happens* to come out colinear (e.g. a perfectly linear
    // radius ramp on a straight edge), and otherwise fits a cubic
    // NURBS.
    let tol = options.tolerance.distance();
    let (spine, rail_a, rail_b) = if is_constant.is_some() {
        let spine_start = samples[0].center;
        let spine_end = samples[n_samples - 1].center;
        let rail_a_start = samples[0].contact_a;
        let rail_a_end = samples[n_samples - 1].contact_a;
        let rail_b_start = samples[0].contact_b;
        let rail_b_end = samples[n_samples - 1].contact_b;
        (
            Box::new(Line::new(spine_start, spine_end)) as Box<dyn Curve>,
            Box::new(Line::new(rail_a_start, rail_a_end)) as Box<dyn Curve>,
            Box::new(Line::new(rail_b_start, rail_b_end)) as Box<dyn Curve>,
        )
    } else {
        let centers: Vec<Point3> = samples.iter().map(|s| s.center).collect();
        let contacts_a: Vec<Point3> = samples.iter().map(|s| s.contact_a).collect();
        let contacts_b: Vec<Point3> = samples.iter().map(|s| s.contact_b).collect();
        (
            fit_curve_or_line(&centers, tol)?,
            fit_curve_or_line(&contacts_a, tol)?,
            fit_curve_or_line(&contacts_b, tol)?,
        )
    };

    Ok(SpineRail {
        spine,
        rail_a,
        rail_b,
        samples,
        // F3-γ populates frames for the marching solver. For
        // plane/plane the spine lives in the bisector plane and
        // (for constant radius) is straight: frames are constant
        // and F4 can reconstruct them analytically from `(bisector,
        // edge_tangent)` if it needs them. Variable-radius plane/
        // plane spines also lie in the bisector plane; F4 will
        // attach frames analytically there too once it consumes the
        // F3-ε output (task #8).
        frames: Vec::new(),
        solver_kind: SolverKind::AnalyticPlanePlane,
    })
}

/// Tolerance for classifying plane/cylinder alignment. The plane is
/// "perpendicular" to the cylinder axis when `|n_plane · axis| ≈ 1`
/// (axis is normal to the plane) and "parallel" when `|n_plane ·
/// axis| ≈ 0` (axis lies in the plane). Oblique configurations fall
/// through to the marching solver.
const PLANE_CYL_ALIGNMENT_TOL: f64 = 1e-6;

/// Resolve the (plane_face, cyl_face, plane_normal, cyl_radial)
/// quartet that the plane/cylinder solvers need to evaluate sign
/// conventions consistently. Returns the outward-oriented plane
/// normal, the outward-oriented cylinder normal at the edge midpoint,
/// the radial unit vector from cyl axis to edge midpoint, the
/// signed dihedral (positive convex, negative concave), and the
/// edge midpoint itself.
#[allow(clippy::type_complexity)]
fn evaluate_plane_cyl_geometry(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    plane_face: FaceId,
    cyl_face: FaceId,
    cylinder: &Cylinder,
    options: &SpineOptions,
) -> OperationResult<(Vector3, Vector3, Vector3, f64, Point3)> {
    let edge_mid = edge.evaluate(0.5, &model.curves)?;
    let n_plane = get_face_oriented_normal(model, plane_face, &edge_mid)?;
    let n_cyl = get_face_oriented_normal(model, cyl_face, &edge_mid)?;

    // Radial direction from cyl axis to edge midpoint. For a point
    // on the cylinder surface this has magnitude r_cyl by
    // construction; we still normalise to guard against numerical
    // drift in the midpoint evaluation.
    let edge_offset = edge_mid - cylinder.origin;
    let axial_component = edge_offset.dot(&cylinder.axis);
    let radial_vec = edge_offset - cylinder.axis * axial_component;
    let radial_dir = radial_vec.normalize().map_err(|e| {
        OperationError::NumericalError(format!(
            "Edge midpoint coincides with cylinder axis: {:?}",
            e
        ))
    })?;

    // Signed dihedral. Edge tangent rotated into face A's loop
    // direction so the sign is a geometric invariant — identical
    // convention to plane/plane and the legacy bisector.
    // Fix A (wave-3): geometry-derived loop-tangent sign (see solve_plane_plane).
    // Note: face1 here is the PLANE, so its outward normal is exact; the curved
    // cylinder's full correctness under the separate get_face_oriented_normal
    // seed bug is a documented follow-up.
    let edge_tan_in_loop =
        geometry_signed_edge_tangent(model, edge_id, plane_face, &n_plane, &edge_mid)?;
    let dihedral = robust_face_angle(&n_plane, &n_cyl, &edge_tan_in_loop, &options.tolerance)
        .map_err(|e| OperationError::NumericalError(format!("Dihedral compute failed: {:?}", e)))?;

    Ok((n_plane, n_cyl, radial_dir, dihedral, edge_mid))
}

/// The cylinder a surface that calls itself one is: a wall, or an earlier round
/// along a straight edge. `None` for a round along a bent one.
fn effective_cylinder(surface: &dyn Surface) -> OperationResult<Option<Cylinder>> {
    let Some((on, axis, radius)) = straight_round(surface) else {
        return Ok(None);
    };
    match surface.as_any().downcast_ref::<Cylinder>() {
        Some(whole) => Ok(Some(*whole)),
        None => Ok(Some(Cylinder::new(on, axis, radius)?)),
    }
}

/// Closed-form spine + rail solve for a planar face adjacent to a
/// cylindrical face.
///
/// Three geometric sub-cases:
///
/// * **Perpendicular** (`|n_plane · axis| ≈ 1`): the spine is a
///   circular arc concentric with the cylinder, in a plane offset
///   from the original plane by `±radius * n_plane`. Spine radius
///   from axis = `r_cyl ± radius` with sign determined by edge
///   convexity and the orientation of the cylinder normal. Rails
///   are circular arcs in the original plane (rail on plane) and
///   in the spine's offset plane on the cylinder (rail on
///   cylinder).
/// * **Parallel-tangent** (`|n_plane · axis| ≈ 0` and the plane is
///   tangent to the cylinder, i.e. `n_plane ‖ radial_at_edge`): the
///   spine is a straight line parallel to the cylinder axis, at
///   distance `r_cyl ± radius` from the axis, in the offset plane.
/// * **Oblique** / **parallel-secant**: return `Ok(None)` so the
///   caller routes to F3-γ marching (the spine in those
///   configurations no longer closes in elementary form).
///
/// `plane_is_a` records whether the *original* `face_a` was the
/// plane. The returned `SpineRail.rail_a` always corresponds to the
/// original `face_a`'s contact rail, regardless of which underlying
/// surface that face holds — the dispatcher relies on this so
/// downstream consumers see rails in the same order as their face
/// arguments.
#[allow(clippy::too_many_arguments)] // Reason: one edge, its two faces and what is asked for.
fn solve_plane_cylinder(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face_a: FaceId,
    face_b: FaceId,
    plane: &Plane,
    cylinder: &Cylinder,
    plane_is_a: bool,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<Option<SpineRail>> {
    let (plane_face, cyl_face) = if plane_is_a {
        (face_a, face_b)
    } else {
        (face_b, face_a)
    };

    let (n_plane, n_cyl, radial_dir, dihedral, _edge_mid) = evaluate_plane_cyl_geometry(
        model, edge, edge_id, plane_face, cyl_face, cylinder, options,
    )?;

    let abs_dihedral = dihedral.abs();
    if abs_dihedral < NEAR_FLUSH || (std::f64::consts::PI - abs_dihedral) < NEAR_FLUSH {
        // Near-tangent guard matches the legacy bisector path —
        // analytic dispatch shouldn't accept inputs the bisector
        // would reject. F3-γ may relax this.
        return Err(OperationError::InvalidGeometry(
            "Near-tangent surfaces require special handling".to_string(),
        ));
    }

    // Sign conventions identical to plane/plane:
    //   - convex (dihedral > 0): ball lives in the solid; centre is
    //     offset opposite to each outward normal. offset_sign = -1.
    //   - concave (dihedral < 0): ball lives in the cavity. offset_sign = +1.
    let offset_sign = if dihedral > 0.0 { -1.0 } else { 1.0 };

    // Plane/cylinder alignment classification.
    let axis_alignment = n_plane.dot(&cylinder.axis);
    let abs_alignment = axis_alignment.abs();

    if (abs_alignment - 1.0).abs() < PLANE_CYL_ALIGNMENT_TOL {
        // Perpendicular: spine is a circular arc for constant
        // radius, a more general curve for variable schedules.
        solve_plane_cyl_perpendicular(
            model,
            edge,
            plane,
            cylinder,
            plane_face,
            cyl_face,
            plane_is_a,
            n_plane,
            n_cyl,
            radial_dir,
            axis_alignment,
            offset_sign,
            schedule,
            options,
        )
        .map(Some)
    } else if abs_alignment < PLANE_CYL_ALIGNMENT_TOL {
        // Parallel: only the tangent sub-case is analytic. Tangent
        // means n_plane is colinear with the cylinder's radial
        // direction at the edge midpoint.
        let radial_alignment = n_plane.dot(&radial_dir).abs();
        if (radial_alignment - 1.0).abs() < PLANE_CYL_ALIGNMENT_TOL {
            solve_plane_cyl_parallel_tangent(
                model,
                edge,
                plane,
                cylinder,
                plane_face,
                cyl_face,
                plane_is_a,
                n_plane,
                n_cyl,
                radial_dir,
                offset_sign,
                schedule,
                options,
            )
            .map(Some)
        } else {
            // Secant — closed form is messier; F3-γ marching handles it.
            Ok(None)
        }
    } else {
        // Oblique — defer to marching.
        Ok(None)
    }
}

/// Plane perpendicular to cylinder axis. Spine is a circular arc.
///
/// In axis-frame coordinates with `cyl.axis = ẑ`:
/// * Edge is a circle/arc at axial height `z_plane = (plane.origin -
///   cyl.origin) · cyl.axis`, at radius `r_cyl` from the axis.
/// * Ball-centre constraints:
///   * `(c - plane.origin) · n_plane = offset_sign · radius`
///   * `dist(c, axis) = r_cyl + offset_sign · sign_radial · radius`
///   where `sign_radial = sign(n_cyl · radial_dir)`. For a solid
///   cylinder the cylinder normal points radially outward
///   (`sign_radial = +1`); for a cylindrical hole it points inward
///   (`sign_radial = -1`).
/// * Spine axial height: `z_spine = z_plane + offset_sign · radius ·
///   (n_plane · axis)`. The `n_plane · axis` factor is ±1 in the
///   perpendicular case and absorbs the orientation of the plane
///   normal relative to the axis direction.
/// * Spine radius from axis: `r_spine = r_cyl + offset_sign ·
///   sign_radial · radius`. If this is non-positive the requested
///   `radius` exceeds the cylinder radius and no analytic blend
///   exists; we surface `InvalidRadius`.
#[allow(clippy::too_many_arguments)]
fn solve_plane_cyl_perpendicular(
    model: &BRepModel,
    edge: &Edge,
    plane: &Plane,
    cylinder: &Cylinder,
    _plane_face: FaceId,
    _cyl_face: FaceId,
    plane_is_a: bool,
    n_plane: Vector3,
    n_cyl: Vector3,
    radial_dir: Vector3,
    axis_alignment: f64, // n_plane · cyl.axis ∈ {≈-1, ≈+1}
    offset_sign: f64,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<SpineRail> {
    let sign_radial = if n_cyl.dot(&radial_dir) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let axis_n_plane_sign = if axis_alignment >= 0.0 { 1.0 } else { -1.0 };
    let z_plane = (plane.origin - cylinder.origin).dot(&cylinder.axis);

    // F3-ε.1: every station's per-axis radius `r_t` is sampled from
    // the schedule. The derived geometry (spine radius from axis,
    // axial height, plane-rail circle radius) follows per-station.
    // For `Constant` schedules these all collapse to the legacy
    // single-arc fast path; for non-constant schedules the spine
    // and rails are NURBS curves fitted through the sample arrays.
    let is_constant = schedule_constant_value(schedule);
    let min_required = if is_constant.is_some() { 2 } else { 4 };
    let n_samples = options.min_samples.max(min_required);
    let mut samples: Vec<SpineRailSample> = Vec::with_capacity(n_samples);
    let mut prev_center: Option<Point3> = None;
    let mut cumulative_arc = 0.0;

    // Local orthonormal basis in the plane perpendicular to axis:
    // (cylinder.ref_dir, axis × ref_dir). We measure angle in this
    // basis so it matches the cylinder's own parameterisation.
    let ref_x = cylinder.ref_dir;
    let ref_y = cylinder.axis.cross(&ref_x);

    let mut edge_angles: Vec<f64> = Vec::with_capacity(n_samples);
    for i in 0..n_samples {
        // F3-δ.3: trim-aware parameterisation; see solve_plane_plane.
        let frac = i as f64 / (n_samples as f64 - 1.0);
        let t = options.edge_param_trim.map(frac);
        let r_t = sample_radius(schedule, t);
        let r_spine_t = cylinder.radius + offset_sign * sign_radial * r_t;
        if !(r_spine_t > options.tolerance.distance()) {
            // Per-station feasibility: spine radius from axis must
            // remain strictly positive (otherwise the rolling ball
            // would intersect the cylinder axis at this station).
            return Err(OperationError::InvalidRadius(r_t));
        }
        let z_spine_t = z_plane + offset_sign * r_t * axis_n_plane_sign;

        let edge_point = edge.evaluate(t, &model.curves)?;
        let p_off = edge_point - cylinder.origin;
        let axial_t = p_off.dot(&cylinder.axis);
        let radial_vec_t = p_off - cylinder.axis * axial_t;
        // Normalise locally — guard against drift but don't fail
        // hard, the angle only needs a stable atan2.
        let angle = radial_vec_t.dot(&ref_y).atan2(radial_vec_t.dot(&ref_x));
        edge_angles.push(angle);

        let radial_t = ref_x * angle.cos() + ref_y * angle.sin();
        let center = cylinder.origin + cylinder.axis * z_spine_t + radial_t * r_spine_t;
        // Contact on plane: project centre back onto the original
        // plane along n_plane.
        let contact_plane = center - n_plane * (offset_sign * r_t);
        // Contact on cylinder: same angle as centre, axial position
        // matches centre, radial r_cyl.
        let contact_cyl = cylinder.origin + cylinder.axis * z_spine_t + radial_t * cylinder.radius;

        if let Some(prev) = prev_center {
            cumulative_arc += (center - prev).magnitude();
        }
        prev_center = Some(center);

        let (contact_a, contact_b) = if plane_is_a {
            (contact_plane, contact_cyl)
        } else {
            (contact_cyl, contact_plane)
        };
        samples.push(SpineRailSample {
            edge_parameter: t,
            arc_length: cumulative_arc,
            center,
            contact_a,
            contact_b,
            radius: r_t,
        });
    }

    if let Some(radius_const) = is_constant {
        // Constant-radius fast path: emit exact circular arcs
        // (matching pre-F3-ε behaviour bit-for-bit on every prior
        // dihedral / cylinder regression test).
        let r_spine = cylinder.radius + offset_sign * sign_radial * radius_const;
        let z_spine = z_plane + offset_sign * radius_const * axis_n_plane_sign;

        // Resolve the angular sweep for the analytic arc curves.
        // The Arc primitive parameterises with (start_angle,
        // sweep_angle); we reconstruct both from the first and last
        // edge angles. Closed edges (full rim of cylinder) sweep
        // ±2π — the direction is taken from the angle delta
        // accumulated over samples so that the arc parameterisation
        // tracks the edge curve.
        //
        // F3-δ.3: a non-FULL [`ParamTrim`] means a corner setback
        // at one (or both) endpoints — the edge can no longer be
        // treated as topologically closed even if [`Edge::is_loop`]
        // is true, since the spine is intentionally retracted from
        // at least one end.
        let closed_for_arc = edge.is_loop() && options.edge_param_trim.is_full();
        let (start_angle, sweep_angle) = resolve_arc_parameters(&edge_angles, closed_for_arc);

        let spine_arc = Arc::new(
            cylinder.origin + cylinder.axis * z_spine,
            cylinder.axis,
            r_spine,
            start_angle,
            sweep_angle,
        )
        .map_err(|e| OperationError::NumericalError(format!("Spine arc construction: {:?}", e)))?;

        let rail_plane_arc = Arc::new(
            cylinder.origin + cylinder.axis * z_plane,
            cylinder.axis,
            r_spine,
            start_angle,
            sweep_angle,
        )
        .map_err(|e| OperationError::NumericalError(format!("Plane rail arc: {:?}", e)))?;

        let rail_cyl_arc = Arc::new(
            cylinder.origin + cylinder.axis * z_spine,
            cylinder.axis,
            cylinder.radius,
            start_angle,
            sweep_angle,
        )
        .map_err(|e| OperationError::NumericalError(format!("Cylinder rail arc: {:?}", e)))?;

        let spine: Box<dyn Curve> = Box::new(spine_arc);
        let (rail_a, rail_b): (Box<dyn Curve>, Box<dyn Curve>) = if plane_is_a {
            (Box::new(rail_plane_arc), Box::new(rail_cyl_arc))
        } else {
            (Box::new(rail_cyl_arc), Box::new(rail_plane_arc))
        };

        return Ok(SpineRail {
            spine,
            rail_a,
            rail_b,
            samples,
            frames: Vec::new(),
            solver_kind: SolverKind::AnalyticPlaneCylinder,
        });
    }

    // Non-constant schedule: spine sample locus lies on a helix-
    // like curve whose axis is `cylinder.axis` and whose radius /
    // axial position both vary with the per-station radius. The
    // plane rail sweeps a non-circular curve in the original
    // plane; the cylinder rail stays on the cylinder surface but
    // varies axially. NURBS-fit each sample array.
    let tol = options.tolerance.distance();
    let centers: Vec<Point3> = samples.iter().map(|s| s.center).collect();
    let contacts_a: Vec<Point3> = samples.iter().map(|s| s.contact_a).collect();
    let contacts_b: Vec<Point3> = samples.iter().map(|s| s.contact_b).collect();
    let spine = fit_curve_or_line(&centers, tol)?;
    let rail_a = fit_curve_or_line(&contacts_a, tol)?;
    let rail_b = fit_curve_or_line(&contacts_b, tol)?;

    Ok(SpineRail {
        spine,
        rail_a,
        rail_b,
        samples,
        frames: Vec::new(),
        solver_kind: SolverKind::AnalyticPlaneCylinder,
    })
}

/// Reconstruct (start_angle, sweep_angle) from an array of angles
/// sampled at uniform edge parameters. Closed edges sweep ±2π in
/// the direction implied by the accumulated angle deltas.
fn resolve_arc_parameters(angles: &[f64], closed: bool) -> (f64, f64) {
    if angles.is_empty() {
        return (0.0, 0.0);
    }
    let start_angle = angles[0];
    if angles.len() == 1 {
        return (start_angle, 0.0);
    }

    // Unwrap accumulated deltas so we measure the *signed* swept
    // angle, not the principal-value end-start.
    let mut accum = 0.0_f64;
    for w in angles.windows(2) {
        let mut d = w[1] - w[0];
        while d > std::f64::consts::PI {
            d -= 2.0 * std::f64::consts::PI;
        }
        while d < -std::f64::consts::PI {
            d += 2.0 * std::f64::consts::PI;
        }
        accum += d;
    }

    let sweep = if closed {
        // Closed edge: full revolution in the direction the deltas
        // accumulated. Guard against a zero-net accumulation by
        // defaulting to CCW.
        if accum >= 0.0 {
            2.0 * std::f64::consts::PI
        } else {
            -2.0 * std::f64::consts::PI
        }
    } else {
        accum
    };

    (start_angle, sweep)
}

/// Plane tangent to cylinder, plane normal in the same direction as
/// the cylinder radial. Spine is a straight line parallel to the
/// cylinder axis.
///
/// At every edge sample the radial direction from axis is constant
/// (`= radial_dir`) and equal to `±n_plane`. The spine therefore
/// shares this radial direction but at radius `r_cyl + offset_sign
/// · sign_radial · radius`, and in the plane offset by `offset_sign
/// · radius · n_plane` from the original plane.
#[allow(clippy::too_many_arguments)]
fn solve_plane_cyl_parallel_tangent(
    model: &BRepModel,
    edge: &Edge,
    _plane: &Plane,
    cylinder: &Cylinder,
    _plane_face: FaceId,
    _cyl_face: FaceId,
    plane_is_a: bool,
    n_plane: Vector3,
    n_cyl: Vector3,
    radial_dir: Vector3,
    offset_sign: f64,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<SpineRail> {
    let sign_radial = if n_cyl.dot(&radial_dir) >= 0.0 {
        1.0
    } else {
        -1.0
    };

    // F3-ε.1: per-station spine radius from the cylinder axis.
    // For constant schedules `r_spine_t` reduces to a single
    // scalar shared across every station and the spine collapses
    // to a straight line parallel to the axis (the pre-F3-ε fast
    // path). For variable schedules each station has its own
    // radial offset and the spine is a planar curve in the
    // (cylinder.axis, radial_dir) half-plane.
    let is_constant = schedule_constant_value(schedule);
    let min_required = if is_constant.is_some() { 2 } else { 4 };
    let n_samples = options.min_samples.max(min_required);
    let mut samples: Vec<SpineRailSample> = Vec::with_capacity(n_samples);
    let mut prev_center: Option<Point3> = None;
    let mut cumulative_arc = 0.0;

    for i in 0..n_samples {
        // F3-δ.3: trim-aware parameterisation; see solve_plane_plane.
        let frac = i as f64 / (n_samples as f64 - 1.0);
        let t = options.edge_param_trim.map(frac);
        let r_t = sample_radius(schedule, t);
        let r_spine_t = cylinder.radius + offset_sign * sign_radial * r_t;
        if !(r_spine_t > options.tolerance.distance()) {
            return Err(OperationError::InvalidRadius(r_t));
        }

        let edge_point = edge.evaluate(t, &model.curves)?;
        let p_off = edge_point - cylinder.origin;
        let axial_t = p_off.dot(&cylinder.axis);

        // Spine point: cyl axis projection at axial_t, plus radial
        // offset in the constant radial_dir direction at distance
        // r_spine_t.
        let center = cylinder.origin + cylinder.axis * axial_t + radial_dir * r_spine_t;
        let contact_plane = center - n_plane * (offset_sign * r_t);
        let contact_cyl = cylinder.origin + cylinder.axis * axial_t + radial_dir * cylinder.radius;

        if let Some(prev) = prev_center {
            cumulative_arc += (center - prev).magnitude();
        }
        prev_center = Some(center);

        let (contact_a, contact_b) = if plane_is_a {
            (contact_plane, contact_cyl)
        } else {
            (contact_cyl, contact_plane)
        };
        samples.push(SpineRailSample {
            edge_parameter: t,
            arc_length: cumulative_arc,
            center,
            contact_a,
            contact_b,
            radius: r_t,
        });
    }

    let (spine, rail_a, rail_b): (Box<dyn Curve>, Box<dyn Curve>, Box<dyn Curve>) =
        if is_constant.is_some() {
            // Constant-radius fast path: spine and both rails are
            // exact straight lines parallel to the cylinder axis.
            let spine_start = samples[0].center;
            let spine_end = samples[n_samples - 1].center;
            let plane_rail_start = samples[0].contact_a;
            let plane_rail_end = samples[n_samples - 1].contact_a;
            let cyl_rail_start = samples[0].contact_b;
            let cyl_rail_end = samples[n_samples - 1].contact_b;
            let (rail_a_start, rail_a_end, rail_b_start, rail_b_end) = if plane_is_a {
                (
                    plane_rail_start,
                    plane_rail_end,
                    cyl_rail_start,
                    cyl_rail_end,
                )
            } else {
                (
                    plane_rail_start,
                    plane_rail_end,
                    cyl_rail_start,
                    cyl_rail_end,
                )
            };
            (
                Box::new(Line::new(spine_start, spine_end)),
                Box::new(Line::new(rail_a_start, rail_a_end)),
                Box::new(Line::new(rail_b_start, rail_b_end)),
            )
        } else {
            // Variable schedule: NURBS-fit through samples.
            let tol = options.tolerance.distance();
            let centers: Vec<Point3> = samples.iter().map(|s| s.center).collect();
            let contacts_a: Vec<Point3> = samples.iter().map(|s| s.contact_a).collect();
            let contacts_b: Vec<Point3> = samples.iter().map(|s| s.contact_b).collect();
            (
                fit_curve_or_line(&centers, tol)?,
                fit_curve_or_line(&contacts_a, tol)?,
                fit_curve_or_line(&contacts_b, tol)?,
            )
        };

    Ok(SpineRail {
        spine,
        rail_a,
        rail_b,
        samples,
        frames: Vec::new(),
        solver_kind: SolverKind::AnalyticPlaneCylinder,
    })
}

/// Closed-form spine + rail solve for a planar face adjacent to a
/// spherical face. Plane ∩ sphere is always a single circle (the
/// "small circle"), so the edge is a circular arc and the spine is
/// also a circular arc on a parallel plane.
///
/// Constraints on the ball centre `c`:
/// * `(c - plane.origin) · n_plane = offset_sign · radius`
/// * `|c - sphere.center| = r_sphere + offset_sign · sign_sphere ·
///   radius`
///   where `sign_sphere = +1` when the sphere normal points away
///   from the sphere centre (solid hemisphere) and `-1` when it
///   points toward the centre (spherical cavity).
///
/// The intersection of these two constraints is a circle on the
/// offset plane, centred on the projection of `sphere.center` onto
/// that plane, with radius `√(r_eff² - d²)` where `r_eff = r_sphere
/// + offset_sign · sign_sphere · radius` and `d` is the distance
/// from `sphere.center` to the offset plane.
#[allow(clippy::too_many_arguments)]
fn solve_plane_sphere(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face_a: FaceId,
    face_b: FaceId,
    plane: &Plane,
    sphere: &Sphere,
    plane_is_a: bool,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<Option<SpineRail>> {
    // F3-ε.1: this arm keeps its closed-form arc construction only
    // for schedules that reduce to a single constant value. The
    // sphere-side contact small circle, plane-side contact circle,
    // and spine arc derivation are all parameterised by a single
    // scalar radius — generalising to per-station r along a
    // sphere's small-circle locus is messy enough that F3-ε.1
    // routes non-constant schedules through the marching solver
    // (task #98 follow-up may reinstate an analytic variable-
    // radius arm for the plane / sphere case).
    let radius = match schedule_constant_value(schedule) {
        Some(r) => r,
        None => return Ok(None),
    };

    let (plane_face, sphere_face) = if plane_is_a {
        (face_a, face_b)
    } else {
        (face_b, face_a)
    };

    // Outward normals at edge midpoint, signed dihedral.
    let edge_mid = edge.evaluate(0.5, &model.curves)?;
    let n_plane = get_face_oriented_normal(model, plane_face, &edge_mid)?;
    let n_sphere = get_face_oriented_normal(model, sphere_face, &edge_mid)?;

    // Fix A (wave-3): geometry-derived loop-tangent sign (see solve_plane_plane).
    // face1 is the PLANE (exact normal); the sphere's curved-face correctness is
    // gated on the separate get_face_oriented_normal seed-bug follow-up.
    let edge_tan_in_loop =
        geometry_signed_edge_tangent(model, edge_id, plane_face, &n_plane, &edge_mid)?;
    let dihedral = robust_face_angle(&n_plane, &n_sphere, &edge_tan_in_loop, &options.tolerance)
        .map_err(|e| OperationError::NumericalError(format!("Dihedral compute failed: {:?}", e)))?;

    let abs_dihedral = dihedral.abs();
    if abs_dihedral < NEAR_FLUSH || (std::f64::consts::PI - abs_dihedral) < NEAR_FLUSH {
        return Err(OperationError::InvalidGeometry(
            "Near-tangent surfaces require special handling".to_string(),
        ));
    }

    let offset_sign = if dihedral > 0.0 { -1.0 } else { 1.0 };

    // Radial direction from sphere centre to edge midpoint.
    let centre_to_mid = edge_mid - sphere.center;
    let radial_dir = centre_to_mid.normalize().map_err(|e| {
        OperationError::NumericalError(format!(
            "Edge midpoint coincides with sphere centre: {:?}",
            e
        ))
    })?;
    // sign_sphere: +1 for convex sphere face (normal radially
    // outward), -1 for concave (normal radially inward, i.e.
    // spherical cavity).
    let sign_sphere = if n_sphere.dot(&radial_dir) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let r_eff = sphere.radius + offset_sign * sign_sphere * radius;
    if !(r_eff > options.tolerance.distance()) {
        return Err(OperationError::InvalidRadius(radius));
    }

    // Offset plane: passes through `plane.origin + offset_sign *
    // radius * n_plane`, normal n_plane.
    let offset_plane_origin = plane.origin + n_plane * (offset_sign * radius);

    // Distance from sphere centre to offset plane (signed along
    // n_plane).
    let centre_to_offset_plane = (offset_plane_origin - sphere.center).dot(&n_plane);
    let d_abs = centre_to_offset_plane.abs();
    if d_abs >= r_eff - options.tolerance.distance() {
        // Sphere of radius r_eff does not actually intersect the
        // offset plane in a non-degenerate circle. No analytic
        // spine exists for the requested radius.
        return Err(OperationError::InvalidRadius(radius));
    }

    // Centre of the spine circle: projection of sphere centre onto
    // the offset plane.
    let spine_centre = sphere.center + n_plane * centre_to_offset_plane;
    // Radius of the spine circle.
    let spine_circle_r = (r_eff * r_eff - centre_to_offset_plane * centre_to_offset_plane).sqrt();

    // Build a 2D basis on the offset plane. The arc primitive needs
    // a normal vector (the offset plane's normal, n_plane) and uses
    // its own canonical x-axis derivation; we measure edge angles
    // in the same basis Arc::new uses.
    let probe_arc = Arc::new(
        spine_centre,
        n_plane,
        spine_circle_r,
        0.0,
        std::f64::consts::TAU,
    )
    .map_err(|e| OperationError::NumericalError(format!("Spine arc probe failed: {:?}", e)))?;
    let basis_x = probe_arc.x_axis;
    let basis_y = n_plane.cross(&basis_x);

    let n_samples = options.min_samples.max(2);
    let mut samples: Vec<SpineRailSample> = Vec::with_capacity(n_samples);
    let mut prev_center: Option<Point3> = None;
    let mut cumulative_arc = 0.0;
    let mut edge_angles: Vec<f64> = Vec::with_capacity(n_samples);

    for i in 0..n_samples {
        // F3-δ.3: trim-aware parameterisation; see solve_plane_plane.
        let frac = i as f64 / (n_samples as f64 - 1.0);
        let t = options.edge_param_trim.map(frac);
        let edge_point = edge.evaluate(t, &model.curves)?;

        // Project edge point onto offset plane and measure its
        // angular position in the (basis_x, basis_y) basis around
        // spine_centre.
        let p_offset = edge_point - spine_centre;
        let p_in_plane = p_offset - n_plane * p_offset.dot(&n_plane);
        let angle = p_in_plane.dot(&basis_y).atan2(p_in_plane.dot(&basis_x));
        edge_angles.push(angle);

        let radial = basis_x * angle.cos() + basis_y * angle.sin();
        let center = spine_centre + radial * spine_circle_r;
        // Contact on plane: project centre back onto original plane.
        let contact_plane = center - n_plane * (offset_sign * radius);
        // Contact on sphere: project centre onto sphere surface
        // along the line from sphere.centre through the centre.
        let c_to_sphere = (center - sphere.center).normalize().map_err(|e| {
            OperationError::NumericalError(format!("Centre coincides with sphere centre: {:?}", e))
        })?;
        let contact_sphere = sphere.center + c_to_sphere * sphere.radius;

        if let Some(prev) = prev_center {
            cumulative_arc += (center - prev).magnitude();
        }
        prev_center = Some(center);

        let (contact_a, contact_b) = if plane_is_a {
            (contact_plane, contact_sphere)
        } else {
            (contact_sphere, contact_plane)
        };
        samples.push(SpineRailSample {
            edge_parameter: t,
            arc_length: cumulative_arc,
            center,
            contact_a,
            contact_b,
            radius,
        });
    }

    // F3-δ.3: setback-retracted edges are no longer "closed" for
    // arc-parameter reconstruction; see solve_plane_cyl_perpendicular.
    let closed_for_arc = edge.is_loop() && options.edge_param_trim.is_full();
    let (start_angle, sweep_angle) = resolve_arc_parameters(&edge_angles, closed_for_arc);

    let spine_arc = Arc::new(
        spine_centre,
        n_plane,
        spine_circle_r,
        start_angle,
        sweep_angle,
    )
    .map_err(|e| OperationError::NumericalError(format!("Spine arc construction: {:?}", e)))?;

    // Plane rail: at original plane height, around projection of
    // sphere centre onto original plane. The edge circle itself has
    // a known radius (chord of plane ∩ sphere) but here we want the
    // *contact* locus on the plane, which is the offset spine
    // projected back to the original plane. That's a circle of the
    // same radius `spine_circle_r` but on the original plane.
    let plane_rail_centre = spine_centre - n_plane * (offset_sign * radius);
    let plane_rail_arc = Arc::new(
        plane_rail_centre,
        n_plane,
        spine_circle_r,
        start_angle,
        sweep_angle,
    )
    .map_err(|e| OperationError::NumericalError(format!("Plane rail arc: {:?}", e)))?;

    // Sphere rail: locus of contact points on the sphere. Each
    // sample's contact_sphere lies at angle `angle_i` on a sphere
    // small-circle. The small circle has axis = (sphere.center →
    // spine_centre direction). Build the sphere rail as an arc on
    // the plane parallel to the offset plane, at the height where
    // `c_to_sphere` ray meets the sphere.
    // The contact locus is the small circle on the sphere at axial
    // height `r_sphere · (spine_centre - sphere.center).normalised
    // · n_plane` measured from sphere.center along n_plane... cleanest
    // approach: build it from explicit samples since the underlying
    // ray geometry depends on r_eff in a way that doesn't reduce to
    // a single arc constructor unless we re-derive the small-circle
    // centre on the sphere.
    let sphere_centre_to_spine_centre = spine_centre - sphere.center;
    let scs_proj_n = sphere_centre_to_spine_centre.dot(&n_plane);
    // Direction from sphere.center toward sample contact points'
    // small-circle centre on the sphere.
    // The small circle on the sphere lies on a plane parallel to
    // n_plane (its normal IS n_plane), shifted from sphere.center
    // by `scs_proj_n * (r_sphere / r_eff)` along n_plane (similar
    // triangle: contact points are on the sphere, scaled toward
    // sphere.center).
    let sphere_rail_centre_offset = if r_eff.abs() > options.tolerance.distance() {
        scs_proj_n * (sphere.radius / r_eff)
    } else {
        0.0
    };
    let sphere_rail_centre = sphere.center + n_plane * sphere_rail_centre_offset;
    // Small-circle radius on the sphere: r_sphere · (spine_circle_r
    // / r_eff). This is the radius of the sphere-side contact arc.
    let sphere_rail_r = sphere.radius * spine_circle_r / r_eff;
    let sphere_rail_arc = Arc::new(
        sphere_rail_centre,
        n_plane,
        sphere_rail_r,
        start_angle,
        sweep_angle,
    )
    .map_err(|e| OperationError::NumericalError(format!("Sphere rail arc: {:?}", e)))?;

    let spine: Box<dyn Curve> = Box::new(spine_arc);
    let (rail_a, rail_b): (Box<dyn Curve>, Box<dyn Curve>) = if plane_is_a {
        (Box::new(plane_rail_arc), Box::new(sphere_rail_arc))
    } else {
        (Box::new(sphere_rail_arc), Box::new(plane_rail_arc))
    };

    Ok(Some(SpineRail {
        spine,
        rail_a,
        rail_b,
        samples,
        frames: Vec::new(),
        solver_kind: SolverKind::AnalyticPlaneSphere,
    }))
}

// ---------------------------------------------------------------------------
// F3-γ — Marching solver
// ---------------------------------------------------------------------------
//
// For every surface pair the analytic dispatcher declines to handle, we
// march along the source edge curve sampling the rolling-ball spine at
// uniform parameters. At each station an alternate-projection corrector
// refines an initial bisector seed using each face's `Surface::closest_point`
// — so unlike the legacy bisector path the contacts are *projected* onto
// the supporting faces rather than approximated via `center ± radius·normal`.
//
// The corrector is a Picard-style iteration capped at [`MAX_CORRECTOR_ITERS`]
// rounds with an F1-δ-style monotone-decrease guard: if the worst-case gap
// (max of `||center − contact_i| − radius|` over i ∈ {a, b}) fails to shrink
// for [`CORRECTOR_STALL_LIMIT`] consecutive iterations the corrector returns
// a typed [`BlendFailure::SpineSolverDiverged`] wrapped in
// [`OperationError::BlendFailed`] (Diagnostics-α Phase-2) carrying the
// edge id, station ∈ [0,1], and final residual. F2-δ rollback turns
// that into a clean "model untouched" failure at the fillet entry
// point, and the api-server's `From<OperationError> for ApiError`
// surfaces it as the typed `blend_failed` HTTP wire shape.
//
// Frames are attached after fitting: the marched centres are fitted to a
// cubic NURBS curve, then [`parallel_transport_frames`] produces a
// rotation-minimising frame sequence (Wang/Jüttler double-reflection) along
// it. F4 consumes those frames when stamping the pipe / NURBS-skin blend
// surface — analytic arms re-derive frames from their closed forms so the
// frames field is left empty there.

/// Hard cap on corrector iterations per station. Eight is enough for the
/// quadratic convergence of the alternating projection to reach
/// `tolerance.distance()` on every well-conditioned blend we have measured.
const MAX_CORRECTOR_ITERS: usize = 8;

/// Stall threshold for the F1-δ-style monotone-decrease guard. Three
/// consecutive non-decreasing gaps declare divergence.
const CORRECTOR_STALL_LIMIT: usize = 3;

/// Near-tangent guard for the marching solver. Slightly tighter than the
/// analytic 0.1 rad bound — marching can in principle cope with sharper
/// dihedrals than the bisector heuristic, but anything tighter than ≈3°
/// is almost always a blend-too-large pathology and rejecting it surfaces
/// the failure to the caller instead of silently producing garbage.
const MARCHING_NEAR_TANGENT_RAD: f64 = 0.05;

/// One station of the marching corrector. Given a seed centre, alternates
/// projecting onto `surface_a` and `surface_b` and re-centring at the
/// midpoint of the two `(contact + radius·outward_normal)` targets.
///
/// Returns `(corrected_center, contact_a, contact_b, iterations_used)`.
///
/// On genuine divergence (worst-case `||center − contact| − radius|`
/// fails to monotonically decrease for [`CORRECTOR_STALL_LIMIT`]
/// iterations, or the iteration cap is reached with the residual still
/// more than 10× the target tolerance) the corrector returns
/// [`OperationError::BlendFailed`] wrapping a
/// [`BlendFailure::SpineSolverDiverged`] carrying the edge, station,
/// and final residual — Diagnostics-α Phase-2 typed surface so agents
/// can branch on the structured failure rather than parsing the legacy
/// `PK_BLEND_SPINE_DIVERGED` string. Surface evaluation failures
/// (closest_point, point_at, normal_at) remain
/// [`OperationError::NumericalError`] because they are not blend-
/// specific divergence — they indicate a malformed surface.
fn corrector(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    seed_center: Point3,
    radius: f64,
    tolerance: Tolerance,
    edge_id: EdgeId,
    station: f64,
) -> OperationResult<(Point3, Point3, Point3, usize)> {
    let target = tolerance.distance().max(1e-9);
    let mut center = seed_center;
    let mut prev_gap = f64::INFINITY;
    let mut stall: usize = 0;
    let mut best: Option<(Point3, Point3, Point3, f64)> = None;

    // Debug trace gate: set `ROSHERA_SPINE_TRACE=1` in the env to get
    // a per-iteration residual log on divergence. Compiled into every
    // build so production reproductions can opt in without rebuilding.
    // The std::env::var() call is once-per-station; the inner loop
    // only allocates if the trace is enabled.
    let trace = std::env::var("ROSHERA_SPINE_TRACE").is_ok();
    let mut trajectory: Vec<(usize, f64, f64, f64, Point3)> = if trace {
        Vec::with_capacity(MAX_CORRECTOR_ITERS + 1)
    } else {
        Vec::new()
    };

    for iter in 1..=MAX_CORRECTOR_ITERS {
        let (ua, va) = surface_a.closest_point(&center, tolerance).map_err(|e| {
            OperationError::NumericalError(format!(
                "Marching corrector: closest_point on face A failed: {:?}",
                e
            ))
        })?;
        let contact_a = surface_a.point_at(ua, va).map_err(|e| {
            OperationError::NumericalError(format!(
                "Marching corrector: point_at face A failed: {:?}",
                e
            ))
        })?;
        let (ub, vb) = surface_b.closest_point(&center, tolerance).map_err(|e| {
            OperationError::NumericalError(format!(
                "Marching corrector: closest_point on face B failed: {:?}",
                e
            ))
        })?;
        let contact_b = surface_b.point_at(ub, vb).map_err(|e| {
            OperationError::NumericalError(format!(
                "Marching corrector: point_at face B failed: {:?}",
                e
            ))
        })?;

        let da = (center - contact_a).magnitude();
        let db = (center - contact_b).magnitude();
        let gap_a = (da - radius).abs();
        let gap_b = (db - radius).abs();
        let gap = gap_a.max(gap_b);

        if trace {
            trajectory.push((iter, gap, gap_a, gap_b, center));
        }

        // Track the best (lowest-gap) iterate so we can return it on
        // iteration exhaustion if it's "close enough".
        best = match best {
            Some((_, _, _, g)) if g <= gap => best,
            _ => Some((center, contact_a, contact_b, gap)),
        };

        if gap <= target {
            return Ok((center, contact_a, contact_b, iter));
        }

        // Monotone-decrease guard. A tiny relative slack (1e-6) keeps
        // floating-point noise from declaring divergence on a stalled-
        // but-converged residual.
        if gap >= prev_gap * (1.0 - 1e-6) {
            stall += 1;
            if stall >= CORRECTOR_STALL_LIMIT {
                if let Some(found) = settle([surface_a, surface_b], seed_center, radius, tolerance)
                {
                    return Ok(found);
                }
                if trace {
                    emit_corrector_trace(
                        "stall",
                        edge_id,
                        station,
                        radius,
                        target,
                        seed_center,
                        &trajectory,
                    );
                }
                return Err(OperationError::BlendFailed(Box::new(
                    BlendFailure::SpineSolverDiverged {
                        edge: edge_id,
                        station,
                        residual: gap,
                    },
                )));
            }
        } else {
            stall = 0;
        }
        prev_gap = gap;

        // Picard update. Push each contact outward by `radius` along the
        // (center − contact) direction; the next centre estimate is the
        // midpoint of those two push targets. When the centre coincides
        // with a contact (da or db ≈ 0) we fall back to the surface
        // normal at that contact — that case is rare in practice
        // (corrector should never land on the surface) but is the
        // correct degenerate limit.
        let dir_a = if da > 1e-30 {
            (center - contact_a) * (1.0 / da)
        } else {
            surface_a.normal_at(ua, va).map_err(|e| {
                OperationError::NumericalError(format!(
                    "Marching corrector: normal at contact A: {:?}",
                    e
                ))
            })?
        };
        let dir_b = if db > 1e-30 {
            (center - contact_b) * (1.0 / db)
        } else {
            surface_b.normal_at(ub, vb).map_err(|e| {
                OperationError::NumericalError(format!(
                    "Marching corrector: normal at contact B: {:?}",
                    e
                ))
            })?
        };
        let push_a = contact_a + dir_a * radius;
        let push_b = contact_b + dir_b * radius;
        center = Point3 {
            x: 0.5 * (push_a.x + push_b.x),
            y: 0.5 * (push_a.y + push_b.y),
            z: 0.5 * (push_a.z + push_b.z),
        };
    }

    // Iteration cap reached without converging. Accept the best iterate
    // if its residual is within 10× the target — that's still well
    // inside the supporting-face tolerance budget and avoids rejecting
    // marginally-converged stations on otherwise valid blends. Anything
    // worse declares divergence.
    let (best_c, best_a, best_b, best_gap) = best.ok_or_else(|| {
        OperationError::InternalError(
            "Marching corrector exited without computing any iterate".to_string(),
        )
    })?;
    if best_gap > target * 10.0 {
        if let Some(found) = settle([surface_a, surface_b], seed_center, radius, tolerance) {
            return Ok(found);
        }
        if trace {
            emit_corrector_trace(
                "iter_cap",
                edge_id,
                station,
                radius,
                target,
                seed_center,
                &trajectory,
            );
        }
        return Err(OperationError::BlendFailed(Box::new(
            BlendFailure::SpineSolverDiverged {
                edge: edge_id,
                station,
                residual: best_gap,
            },
        )));
    }
    Ok((best_c, best_a, best_b, MAX_CORRECTOR_ITERS))
}

/// The ball's place by Newton's method, for [`corrector`] where taking the middle
/// comes too slowly: two faces that meet at a sharp or a blunt angle gain hardly
/// half a digit a round there. Each step goes the least way that brings the ball
/// to its radius off both faces' tangent planes. What the middle finds in time
/// stays as it is, so a recorded fillet replays to the same numbers.
fn settle(
    surfaces: [&dyn Surface; 2],
    seed: Point3,
    radius: f64,
    tolerance: Tolerance,
) -> Option<(Point3, Point3, Point3, usize)> {
    const STEPS: usize = 24;
    let target = tolerance.distance().max(1e-9);
    let mut center = seed;
    let mut settled: Option<(Point3, Point3, Point3, usize)> = None;
    let mut last = f64::INFINITY;
    for step in 1..=STEPS {
        let mut contacts = [center; 2];
        let mut away = [Vector3::ZERO; 2];
        let mut short = [0.0; 2];
        for (k, surface) in surfaces.iter().enumerate() {
            let (u, v) = surface.closest_point(&center, tolerance).ok()?;
            contacts[k] = surface.point_at(u, v).ok()?;
            let off = center - contacts[k];
            short[k] = radius - off.magnitude();
            away[k] = off.normalize().ok()?;
        }
        let gap = short[0].abs().max(short[1].abs());
        // On to rounding: a further step costs little and doubles the digits.
        if gap >= last {
            return settled;
        }
        last = gap;
        if gap <= target {
            settled = Some((center, contacts[0], contacts[1], step));
        }
        let along = away[0].dot(&away[1]);
        let det = 1.0 - along * along;
        if det <= f64::EPSILON {
            return settled;
        }
        let one = (short[0] - along * short[1]) / det;
        let two = (short[1] - along * short[0]) / det;
        center = center + away[0] * one + away[1] * two;
    }
    settled
}

/// Print a per-iteration residual trace to stderr for a diverging
/// corrector run. Gated by `ROSHERA_SPINE_TRACE=1` in [`corrector`].
///
/// `kind` is `"stall"` (monotone-decrease guard tripped) or
/// `"iter_cap"` (iteration budget exhausted with residual above the
/// `target * 10.0` acceptance band). The output is a single block per
/// failure so reproduction logs are greppable by edge / station.
fn emit_corrector_trace(
    kind: &str,
    edge_id: EdgeId,
    station: f64,
    radius: f64,
    target: f64,
    seed_center: Point3,
    trajectory: &[(usize, f64, f64, f64, Point3)],
) {
    let mut buf = String::new();
    buf.push_str(&format!(
        "[spine-corrector-diverged kind={} edge={:?} station={:.6} radius={:.6} target={:.3e} seed=({:.6},{:.6},{:.6})]\n",
        kind,
        edge_id,
        station,
        radius,
        target,
        seed_center.x,
        seed_center.y,
        seed_center.z,
    ));
    for &(iter, gap, gap_a, gap_b, center) in trajectory {
        buf.push_str(&format!(
            "  iter={:>2} gap={:.6e} gap_a={:.6e} gap_b={:.6e} center=({:.6},{:.6},{:.6})\n",
            iter, gap, gap_a, gap_b, center.x, center.y, center.z,
        ));
    }
    eprint!("{}", buf);
}

/// Marching solver for surface pairs that no analytic arm recognises.
///
/// The march samples [`SpineOptions::min_samples`] stations at uniform
/// edge-curve parameters. Each station seeds the corrector with either
/// the previous corrected centre (warm-start, used once we have one) or
/// the legacy bisector heuristic (cold-start at the first station). The
/// corrector then alternate-projects onto both supporting faces.
///
/// After all stations succeed, the centre and contact arrays are fitted
/// to cubic NURBS curves and [`parallel_transport_frames`] attaches a
/// rotation-minimising frame sequence to the spine. The returned
/// `SolverKind::Marched` records the worst-case corrector iteration
/// count so callers / tests can monitor convergence quality.
#[allow(clippy::too_many_arguments)]
fn solve_marching(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face_a: FaceId,
    _face_b: FaceId,
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    schedule: &BlendRadius,
    options: &SpineOptions,
) -> OperationResult<SpineRail> {
    // 1. Establish signed dihedral and sign convention once at the
    //    edge midpoint — identical convention to plane/plane and the
    //    legacy bisector. The marching path inherits this so we don't
    //    flip-flop ball-side along the edge.
    let edge_mid = edge.evaluate(0.5, &model.curves)?;
    let n_a_mid = get_face_oriented_normal(model, face_a, &edge_mid)?;
    let n_b_mid = get_face_oriented_normal(model, _face_b, &edge_mid)?;
    // Fix A (wave-3): geometry-derived loop-tangent sign (see solve_plane_plane).
    // Shared helper; face1 = face_a (its outward normal drives the tangent).
    let edge_tangent_in_loop =
        geometry_signed_edge_tangent(model, edge_id, face_a, &n_a_mid, &edge_mid)?;
    let dihedral = robust_face_angle(
        &n_a_mid,
        &n_b_mid,
        &edge_tangent_in_loop,
        &options.tolerance,
    )
    .map_err(|e| {
        OperationError::NumericalError(format!("Marching: dihedral compute failed: {:?}", e))
    })?;

    let abs_dihedral = dihedral.abs();
    if abs_dihedral < MARCHING_NEAR_TANGENT_RAD
        || (std::f64::consts::PI - abs_dihedral) < MARCHING_NEAR_TANGENT_RAD
    {
        return Err(OperationError::InvalidGeometry(
            "Near-tangent surfaces require special handling (marching solver)".to_string(),
        ));
    }

    let offset_sign = if dihedral > 0.0 { -1.0 } else { 1.0 };

    // Between walls that run straight along a straight edge nothing has to be
    // marched.
    if let Some(radius) = schedule_constant_value(schedule) {
        let exact = super::parallel_walls::solve(
            &model.curves,
            edge,
            [surface_a, surface_b],
            [n_a_mid, n_b_mid],
            offset_sign,
            radius,
            (options.edge_param_trim, options.min_samples),
            options.tolerance,
        )?;
        if let Some(rail) = exact {
            return Ok(rail);
        }
    }

    // 2. Sampling cadence. Honor `min_samples`; cap at `max_samples`.
    //    Marching needs ≥ 4 samples to fit a cubic NURBS later, but
    //    `NurbsCurve::fit_to_points` degrades degree gracefully below
    //    that — we still enforce a hard floor of 4 so the frame
    //    sequence is non-trivial.
    let n_samples = options.min_samples.max(4).min(options.max_samples.max(4));

    // 3. March along the edge. Uniform-parameter sampling — adaptive
    //    arc-length refinement is an F3-γ.1 follow-up; for the
    //    landing slice uniform-t is sufficient and matches the
    //    convention used by the analytic arms.
    //
    //    Each station seeds the corrector with the bisector heuristic
    //    evaluated at the *local* edge point. Warm-starting from the
    //    previous corrected centre is tempting (saves 1-2 corrector
    //    iterations on curved spines) but breaks plane/plane: the
    //    corrector's Picard iteration there has an *infinite line*
    //    of fixed points (any point at the correct perpendicular
    //    offset from the edge satisfies `|center−contact_i| = r`
    //    on both faces). Once station 0 lands at the corner's x,
    //    warm-starting holds that x through every subsequent
    //    station, producing a spine parallel to the edge but
    //    anchored at the wrong axial position. Cold-seeding per
    //    station puts the seed on the correct edge-perpendicular
    //    locus before the corrector runs, eliminating the
    //    degeneracy. The 1-2 saved iterations per station on
    //    curved geometry are not worth the plane/plane failure
    //    mode.
    let mut samples: Vec<SpineRailSample> = Vec::with_capacity(n_samples);
    let mut prev_center: Option<Point3> = None;
    let mut cumulative_arc = 0.0_f64;
    let mut worst_iters: usize = 0;

    for i in 0..n_samples {
        // F3-δ.3: trim-aware parameterisation; see solve_plane_plane.
        let frac = i as f64 / (n_samples as f64 - 1.0);
        let t = options.edge_param_trim.map(frac);
        let edge_point = edge.evaluate(t, &model.curves)?;

        // F3-ε.1: per-station radius sampled from the schedule.
        // The corrector receives `r_t` so the alternate-projection
        // Picard update pushes each contact outward by the correct
        // station-local radius. For `Constant` this is the legacy
        // single-scalar path; `Linear` / `Variable` schedules vary
        // `r_t` station-to-station and the rolling ball changes
        // size as it traces the spine.
        let r_t = sample_radius(schedule, t);

        // Bisector seed at this edge parameter — same heuristic as
        // the legacy bisector path and the analytic arms' starting
        // point. Anchors the corrector on the correct edge-
        // perpendicular locus regardless of prior station drift.
        let seed = {
            let n_a = get_face_oriented_normal(model, face_a, &edge_point)?;
            let n_b = get_face_oriented_normal(model, _face_b, &edge_point)?;
            let bisector_raw = n_a + n_b;
            let bisector = bisector_raw.normalize().map_err(|e| {
                OperationError::NumericalError(format!(
                    "Marching: bisector normalize at t={}: {:?}",
                    t, e
                ))
            })?;
            let dot_a = bisector.dot(&n_a);
            let offset_dist = if dot_a.abs() > 1e-9 { r_t / dot_a } else { r_t };
            edge_point + bisector * (offset_sign * offset_dist)
        };

        let (center, contact_a, contact_b, iters) = corrector(
            surface_a,
            surface_b,
            seed,
            r_t,
            options.tolerance,
            edge_id,
            t,
        )?;
        worst_iters = worst_iters.max(iters);

        if let Some(prev) = prev_center {
            cumulative_arc += (center - prev).magnitude();
        }
        prev_center = Some(center);

        samples.push(SpineRailSample {
            edge_parameter: t,
            arc_length: cumulative_arc,
            center,
            contact_a,
            contact_b,
            radius: r_t,
        });
    }

    // 4. Build spine + rail curves. If the marched samples are
    //    collinear within tolerance (which happens whenever the
    //    underlying geometry admits a straight spine — plane/plane
    //    blends, axis-parallel cylinder/plane, etc.), emit exact
    //    [`Line`]s. Otherwise fit cubic NURBS through the samples;
    //    the fitter uses uniform parameterisation and clamped
    //    knot vectors. Three independent fits keep each curve's
    //    parameterisation aligned to the discrete `SpineRailSample`
    //    arrays so F4 / F5 can reason about local frames.
    //
    //    Collinearity detection matters for two reasons:
    //
    //    * Numerical: `NurbsCurve::fit_to_points` with collinear
    //      control points yields a NURBS whose interior derivative
    //      can collapse to zero magnitude (degenerate basis-function
    //      evaluation when control points span no 2D extent),
    //      breaking the downstream `tangent_at(t).normalize()` call
    //      inside [`parallel_transport_frames`].
    //    * Semantic: emitting a `Line` instead of a NURBS for a
    //      provably-straight spine matches the analytic plane/plane
    //      arm and keeps F4's pipe-surface dispatch on the cheap
    //      path.
    let centers: Vec<Point3> = samples.iter().map(|s| s.center).collect();
    let contacts_a: Vec<Point3> = samples.iter().map(|s| s.contact_a).collect();
    let contacts_b: Vec<Point3> = samples.iter().map(|s| s.contact_b).collect();

    let tol = options.tolerance.distance();
    let centers_colinear = points_are_collinear(&centers, tol);
    let rail_a_colinear = points_are_collinear(&contacts_a, tol);
    let rail_b_colinear = points_are_collinear(&contacts_b, tol);

    let spine: Box<dyn Curve> = if centers_colinear {
        Box::new(Line::new(centers[0], centers[centers.len() - 1]))
    } else {
        Box::new(NurbsCurve::fit_to_points(&centers, 3, tol).map_err(|e| {
            OperationError::NumericalError(format!("Marching: spine NURBS fit failed: {:?}", e))
        })?)
    };
    let rail_a: Box<dyn Curve> = if rail_a_colinear {
        Box::new(Line::new(contacts_a[0], contacts_a[contacts_a.len() - 1]))
    } else {
        Box::new(NurbsCurve::fit_to_points(&contacts_a, 3, tol).map_err(|e| {
            OperationError::NumericalError(format!("Marching: rail A NURBS fit failed: {:?}", e))
        })?)
    };
    let rail_b: Box<dyn Curve> = if rail_b_colinear {
        Box::new(Line::new(contacts_b[0], contacts_b[contacts_b.len() - 1]))
    } else {
        Box::new(NurbsCurve::fit_to_points(&contacts_b, 3, tol).map_err(|e| {
            OperationError::NumericalError(format!("Marching: rail B NURBS fit failed: {:?}", e))
        })?)
    };

    // 5. Rotation-minimising frames along the fitted spine. For
    //    genuinely curved spines (NURBS path) we run
    //    `parallel_transport_frames` with a hint derived from the
    //    spine→contact_a direction at station 0 — that vector is
    //    approximately perpendicular to the spine tangent (exactly
    //    so for an exact rolling ball), giving the parallel-
    //    transport seed a well-defined starting normal.
    //
    //    For collinear samples (Line spine) the rotation-minimising
    //    frame is constant along the spine and F4 reconstructs it
    //    analytically from `(bisector, edge_tangent)` — exactly the
    //    same convention as the analytic plane/plane arm, which
    //    returns `frames: Vec::new()`. Emitting an empty frame
    //    vector here keeps marching's output shape consistent with
    //    the analytic arm for the collinear case (no spurious
    //    `parallel_transport_frames` call on a straight curve, which
    //    can degenerate when the underlying tangent derivative
    //    collapses through rounding).
    let frames = if centers_colinear {
        Vec::new()
    } else {
        let frame_hint = (contacts_a[0] - centers[0]).normalize().ok();
        parallel_transport_frames(
            spine.as_ref(),
            n_samples,
            frame_hint.as_ref(),
            options.tolerance,
        )
        .map_err(|e| {
            OperationError::NumericalError(format!("Marching: frame attachment failed: {:?}", e))
        })?
    };

    Ok(SpineRail {
        spine,
        rail_a,
        rail_b,
        samples,
        frames,
        solver_kind: SolverKind::Marched {
            predictor_steps: n_samples,
            corrector_iters: worst_iters,
        },
    })
}

/// Return `true` when every point in `pts` lies within a small
/// envelope of the chord from `pts[0]` to `pts[last]`. The envelope
/// is `max(10·tol, 1e-10)` — large enough to absorb the corrector's
/// own convergence noise (which is `O(tol)`) but tight enough to
/// reject any geometrically-meaningful curvature drift (a typical
/// cylinder-rim spine arc has sagitta in the 10⁻²–10⁻¹ range, many
/// orders of magnitude above this threshold).
///
/// Degenerate single-point or zero-length-chord inputs are treated
/// as trivially collinear.
fn points_are_collinear(pts: &[Point3], tol: f64) -> bool {
    if pts.len() < 3 {
        return true;
    }
    let perp_tol = (10.0 * tol).max(1e-10);
    let perp_tol_sq = perp_tol * perp_tol;
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let chord = last - first;
    let chord_len_sq = chord.dot(&chord);
    if chord_len_sq < f64::EPSILON {
        // Zero-length chord: collinear iff every interior point
        // coincides with `first` within tolerance.
        return pts
            .iter()
            .all(|p| (*p - first).dot(&(*p - first)) <= perp_tol_sq);
    }
    let inv = 1.0 / chord_len_sq;
    for p in &pts[1..pts.len() - 1] {
        let v = *p - first;
        // Perpendicular component squared = |v|² - (v·chord)² / |chord|².
        let v_dot_chord = v.dot(&chord);
        let perp_sq = (v.dot(&v) - v_dot_chord * v_dot_chord * inv).max(0.0);
        if perp_sq > perp_tol_sq {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vector3;
    use crate::operations::blend_graph::{BlendEdge, BlendGraph};
    use crate::primitives::edge::ManifoldKind;
    use crate::primitives::face::FaceId;
    use crate::primitives::solid::SolidId;
    use crate::primitives::surface::SurfaceType;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Build a unit (`w × h × d`) box at the origin and return its
    /// solid id. Used as the canonical plane/plane test fixture: every
    /// box edge has two planar adjacent faces and a 90° dihedral.
    fn make_box(model: &mut BRepModel, w: f64, h: f64, d: f64) -> SolidId {
        let mut builder = TopologyBuilder::new(model);
        match builder
            .create_box_3d(w, h, d)
            .expect("box creation should succeed")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid, got {other:?}"),
        }
    }

    /// Find the first edge that is incident to exactly two faces and
    /// both faces have planar surfaces. Returns `(edge_id, face_a,
    /// face_b)`.
    fn first_manifold_plane_plane_edge(model: &BRepModel) -> Option<(EdgeId, FaceId, FaceId)> {
        for (edge_id, _edge) in model.edges.iter() {
            let faces = find_adjacent_faces(model, edge_id);
            if faces.len() != 2 {
                continue;
            }
            let mut all_planar = true;
            for &fid in &faces {
                let face = match model.faces.get(fid) {
                    Some(f) => f,
                    None => {
                        all_planar = false;
                        break;
                    }
                };
                let surface = match model.surfaces.get(face.surface_id) {
                    Some(s) => s,
                    None => {
                        all_planar = false;
                        break;
                    }
                };
                if surface.surface_type() != SurfaceType::Plane {
                    all_planar = false;
                    break;
                }
            }
            if all_planar {
                return Some((edge_id, faces[0], faces[1]));
            }
        }
        None
    }

    #[test]
    fn plane_plane_box_edge_returns_some() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) =
            first_manifold_plane_plane_edge(&model).expect("box has plane/plane edges");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.25, &opts)
            .expect("solve should not error")
            .expect("plane/plane should match analytic arm");
        assert_eq!(rail.solver_kind, SolverKind::AnalyticPlanePlane);
        assert!(rail.samples.len() >= 2);
    }

    #[test]
    fn plane_plane_solver_kind_is_analytic() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) =
            first_manifold_plane_plane_edge(&model).expect("box has plane/plane edges");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.5, &opts)
            .expect("solve")
            .expect("analytic");
        assert!(matches!(rail.solver_kind, SolverKind::AnalyticPlanePlane));
    }

    #[test]
    fn plane_plane_offset_distance_equals_radius_times_sqrt_two_for_box() {
        // 90° dihedral on a box: spine offset distance from edge =
        // r / sin(45°) = r·√2. Pull the offset out of the sample
        // grid by comparing the centre at midpoint to the edge
        // point at midpoint.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) =
            first_manifold_plane_plane_edge(&model).expect("box edges exist");
        let radius = 0.3;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");

        let mid_idx = rail.samples.len() / 2;
        let center_at_mid = rail.samples[mid_idx].center;
        let edge = model.edges.get(edge_id).expect("edge").clone();
        let edge_at_mid = edge
            .evaluate(rail.samples[mid_idx].edge_parameter, &model.curves)
            .expect("edge eval");
        let observed = (center_at_mid - edge_at_mid).magnitude();
        let expected = radius * 2f64.sqrt();
        assert!(
            (observed - expected).abs() < 1e-8,
            "offset distance {observed} should equal r·√2 = {expected}"
        );
    }

    #[test]
    fn plane_plane_contact_distance_equals_radius() {
        // Both rail contacts sit exactly `radius` away from the
        // spine centre at every sample.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let radius = 0.4;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");
        for s in &rail.samples {
            let da = (s.contact_a - s.center).magnitude();
            let db = (s.contact_b - s.center).magnitude();
            assert!(
                (da - radius).abs() < 1e-9,
                "contact_a-to-center {da} != r {radius}"
            );
            assert!(
                (db - radius).abs() < 1e-9,
                "contact_b-to-center {db} != r {radius}"
            );
        }
    }

    #[test]
    fn plane_plane_spine_length_equals_edge_length() {
        // For two parallel planes the spine is a parallel translate
        // of the edge — its arc length matches the edge length
        // exactly.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.2, &opts)
            .expect("solve")
            .expect("analytic");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let curve = model.curves.get(edge.curve_id).expect("curve");
        let edge_length = curve.arc_length(Tolerance::default());

        // Cumulative arc length stored on the last sample equals the
        // spine total length, exactly (samples are uniformly spaced
        // along the colinear spine).
        let last_arc = rail.samples.last().expect("≥1 sample").arc_length;
        assert!(
            (last_arc - edge_length).abs() < 1e-7,
            "spine length {last_arc} != edge length {edge_length}"
        );
    }

    #[test]
    fn plane_plane_spine_is_a_line() {
        // F3-α emits an exact [`Line`] for the spine — not a NURBS
        // fitted through colinear samples.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.2, &opts)
            .expect("solve")
            .expect("analytic");
        assert!(
            rail.spine.as_any().downcast_ref::<Line>().is_some(),
            "spine should be Line, got {}",
            rail.spine.type_name()
        );
        assert!(rail.rail_a.as_any().downcast_ref::<Line>().is_some());
        assert!(rail.rail_b.as_any().downcast_ref::<Line>().is_some());
    }

    #[test]
    fn plane_plane_spine_tangent_parallel_to_edge_tangent() {
        // Spine is parallel to the edge for two planar faces.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.2, &opts)
            .expect("solve")
            .expect("analytic");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let edge_tan = edge
            .tangent_at(0.5, &model.curves)
            .expect("edge tangent")
            .normalize()
            .expect("normalise edge tangent");
        let spine_tan = rail
            .spine
            .tangent_at(0.5)
            .expect("spine tangent")
            .normalize()
            .expect("normalise spine tangent");
        let alignment = spine_tan.dot(&edge_tan).abs();
        assert!(
            (alignment - 1.0).abs() < 1e-9,
            "spine tangent {spine_tan:?} should be ‖ edge tangent {edge_tan:?} (|dot|={alignment})"
        );
    }

    #[test]
    fn plane_plane_min_samples_honoured() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let mut opts = SpineOptions::default();
        opts.min_samples = 17;
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.1, &opts)
            .expect("solve")
            .expect("analytic");
        assert_eq!(rail.samples.len(), 17);
    }

    /// Find the first edge whose two adjacent faces are exactly one
    /// Plane and one Cylinder. Returns `(edge_id, face_a, face_b,
    /// plane_face_is_a)`. Used as the canonical plane/cylinder
    /// perpendicular test fixture: every cylinder primitive's top
    /// and bottom rim qualifies.
    fn first_plane_cyl_edge(model: &BRepModel) -> Option<(EdgeId, FaceId, FaceId, bool)> {
        for (edge_id, _e) in model.edges.iter() {
            let faces = find_adjacent_faces(model, edge_id);
            if faces.len() != 2 {
                continue;
            }
            let t0 = model
                .surfaces
                .get(model.faces.get(faces[0])?.surface_id)?
                .surface_type();
            let t1 = model
                .surfaces
                .get(model.faces.get(faces[1])?.surface_id)?
                .surface_type();
            if t0 == SurfaceType::Plane && t1 == SurfaceType::Cylinder {
                return Some((edge_id, faces[0], faces[1], true));
            }
            if t0 == SurfaceType::Cylinder && t1 == SurfaceType::Plane {
                return Some((edge_id, faces[0], faces[1], false));
            }
        }
        None
    }

    #[test]
    fn plane_cyl_perpendicular_cylinder_rim_returns_some() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _plane_is_a) =
            first_plane_cyl_edge(&model).expect("cylinder has a plane/cyl rim edge");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.25, &opts)
            .expect("solve should not error")
            .expect("plane/cylinder perpendicular should match analytic arm");
        assert_eq!(rail.solver_kind, SolverKind::AnalyticPlaneCylinder);
        assert!(rail.samples.len() >= 2);
    }

    #[test]
    fn plane_cyl_perpendicular_contact_distance_equals_radius() {
        // Both rail contacts sit exactly `radius` from the spine
        // centre at every station.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let radius = 0.4;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");
        for s in &rail.samples {
            let da = (s.contact_a - s.center).magnitude();
            let db = (s.contact_b - s.center).magnitude();
            assert!(
                (da - radius).abs() < 1e-9,
                "contact_a-to-center {da} != r {radius}"
            );
            assert!(
                (db - radius).abs() < 1e-9,
                "contact_b-to-center {db} != r {radius}"
            );
        }
    }

    #[test]
    fn plane_cyl_perpendicular_spine_curves_are_arcs() {
        // F3-β emits exact `Arc` primitives for the spine and both
        // rails — not fitted NURBS through sampled points.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.3, &opts)
            .expect("solve")
            .expect("analytic");
        assert!(
            rail.spine.as_any().downcast_ref::<Arc>().is_some(),
            "spine should be Arc, got {}",
            rail.spine.type_name()
        );
        assert!(
            rail.rail_a.as_any().downcast_ref::<Arc>().is_some(),
            "rail_a should be Arc, got {}",
            rail.rail_a.type_name()
        );
        assert!(
            rail.rail_b.as_any().downcast_ref::<Arc>().is_some(),
            "rail_b should be Arc, got {}",
            rail.rail_b.type_name()
        );
    }

    #[test]
    fn plane_cyl_perpendicular_spine_radius_matches_formula() {
        // For a solid cylinder of radius r_cyl, perpendicular plane
        // (cap), convex rim, external blend: spine radius from
        // axis = r_cyl - radius. Hoffmann §10.5.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let r_cyl = 2.0;
        let radius = 0.5;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");

        // Every spine sample lies at distance r_spine = r_cyl - radius
        // from the cylinder axis (the Z axis through the origin).
        let r_spine_expected = r_cyl - radius;
        for s in &rail.samples {
            let radial = Vector3::new(s.center.x, s.center.y, 0.0).magnitude();
            assert!(
                (radial - r_spine_expected).abs() < 1e-9,
                "spine radial {radial} != r_cyl - r = {r_spine_expected} (centre={:?})",
                s.center
            );
        }
    }

    #[test]
    fn plane_cyl_perpendicular_spine_lies_in_offset_plane() {
        // Analytic invariant: for a perpendicular plane/cylinder edge
        // the spine sits on a plane parallel to the cap plane,
        // offset by exactly `radius` along the cap normal. We test
        // the *magnitude* of the offset — which side of the cap the
        // spine sits on is governed by the signed-dihedral convention
        // (inherited from the legacy bisector path; same convention
        // F3-α plane/plane uses). The dihedral sign on the
        // cylinder-rim case may flip between top and bottom rim
        // depending on loop orientation; that is the legacy
        // `robust_face_angle` behaviour and is preserved here for
        // bit-compatibility with the legacy fillet output.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let radius = 0.5;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");

        let z0 = rail.samples[0].center.z;
        // All samples share the same z height (perpendicular cap →
        // spine on a single z-plane).
        for s in &rail.samples {
            assert!(
                (s.center.z - z0).abs() < 1e-9,
                "spine z {} drifted from z0 {z0}",
                s.center.z
            );
        }
        // The plane-side contact lies on the original cap plane
        // (z=0 or z=5). The spine sits exactly `radius` from that
        // plane along the cap normal — either side is admissible
        // for this magnitude check.
        let plane_z_options = [0.0_f64, 5.0_f64];
        let matches_any = plane_z_options
            .iter()
            .any(|&zp| ((z0 - zp).abs() - radius).abs() < 1e-9);
        assert!(
            matches_any,
            "spine z {z0} must lie exactly radius={radius} from one of {plane_z_options:?}"
        );
    }

    #[test]
    fn plane_cyl_perpendicular_cylinder_contact_lies_on_cylinder_surface() {
        // The cylinder-side contact lies on the cylinder surface →
        // its distance to the axis equals the cylinder radius.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, plane_is_a) =
            first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let r_cyl = 2.0;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.3, &opts)
            .expect("solve")
            .expect("analytic");
        for s in &rail.samples {
            // Cylinder rail is whichever contact corresponds to the
            // cylinder face (the non-plane one).
            let cyl_contact = if plane_is_a { s.contact_b } else { s.contact_a };
            let radial = Vector3::new(cyl_contact.x, cyl_contact.y, 0.0).magnitude();
            assert!(
                (radial - r_cyl).abs() < 1e-9,
                "cylinder contact radial {radial} != r_cyl {r_cyl}"
            );
        }
    }

    #[test]
    fn plane_cyl_perpendicular_plane_contact_lies_on_plane() {
        // The plane-side contact lies on the original cap plane →
        // its z equals the cap z (0 or 5 for the canonical cylinder).
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, plane_is_a) =
            first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.3, &opts)
            .expect("solve")
            .expect("analytic");
        let plane_contact_0 = if plane_is_a {
            rail.samples[0].contact_a
        } else {
            rail.samples[0].contact_b
        };
        let cap_z = plane_contact_0.z;
        let top = (cap_z - 5.0).abs() < 1e-9;
        let bottom = cap_z.abs() < 1e-9;
        assert!(
            top || bottom,
            "plane contact z {cap_z} must equal cap z (0 or 5)"
        );
        for s in &rail.samples {
            let plane_contact = if plane_is_a { s.contact_a } else { s.contact_b };
            assert!(
                (plane_contact.z - cap_z).abs() < 1e-9,
                "plane contact z {} drifted from cap z {cap_z}",
                plane_contact.z
            );
        }
    }

    #[test]
    fn plane_cyl_perpendicular_min_samples_honoured() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let mut opts = SpineOptions::default();
        opts.min_samples = 19;
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.1, &opts)
            .expect("solve")
            .expect("analytic");
        assert_eq!(rail.samples.len(), 19);
    }

    #[test]
    fn plane_cyl_perpendicular_oversized_radius_rejected() {
        // r >= r_cyl would invert the spine to the other side of
        // the axis — `r_spine = r_cyl - r ≤ 0`. The solver must
        // reject with InvalidRadius rather than build a degenerate
        // arc.
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let _ = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
            .expect("cylinder creation");
        let (edge_id, face_a, face_b, _) = first_plane_cyl_edge(&model).expect("plane/cyl rim");
        let opts = SpineOptions::default();
        // r = 2.0 == r_cyl → r_spine = 0; r = 2.5 > r_cyl → r_spine < 0.
        for bad_r in [2.0, 2.5] {
            let result = solve_spine_for_edge(&model, edge_id, face_a, face_b, bad_r, &opts);
            assert!(
                matches!(result, Err(OperationError::InvalidRadius(_))),
                "radius={bad_r} >= r_cyl=2.0 should error, got {result:?}"
            );
        }
    }

    #[test]
    fn solve_errors_on_non_positive_radius() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let opts = SpineOptions::default();

        for bad_r in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            let r = solve_spine_for_edge(&model, edge_id, face_a, face_b, bad_r, &opts);
            assert!(
                matches!(r, Err(OperationError::InvalidRadius(_))),
                "radius={bad_r} should error, got {r:?}"
            );
        }
    }

    #[test]
    fn solve_errors_on_missing_edge() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (_edge_id, face_a, face_b) =
            first_manifold_plane_plane_edge(&model).expect("box edges");
        let opts = SpineOptions::default();
        // 9999 is far above any id the box construction allocated.
        let r = solve_spine_for_edge(&model, 9_999, face_a, face_b, 0.1, &opts);
        assert!(matches!(r, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn solve_spine_for_chain_multi_edge_returns_none() {
        // Multi-edge chains are F3-γ territory; F3-α returns None
        // so the caller falls through to the legacy bisector path.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id_a, _, _) = first_manifold_plane_plane_edge(&model).expect("box edges");
        // Find a second distinct edge from the model to populate
        // a synthetic two-edge chain.
        let edge_id_b = model
            .edges
            .iter()
            .map(|(id, _)| id)
            .find(|&id| id != edge_id_a)
            .expect("box has many edges");

        let mut graph = BlendGraph::default();
        graph.edges.insert(
            edge_id_a,
            BlendEdge {
                id: edge_id_a,
                radius: BlendRadius::Constant(0.1),
                chain_id: 0,
                dihedral_angle: None,
                convexity: 1,
                manifold_kind: ManifoldKind::Manifold,
                start_setback: None,
                end_setback: None,
            },
        );
        graph.edges.insert(
            edge_id_b,
            BlendEdge {
                id: edge_id_b,
                radius: BlendRadius::Constant(0.1),
                chain_id: 0,
                dihedral_angle: None,
                convexity: 1,
                manifold_kind: ManifoldKind::Manifold,
                start_setback: None,
                end_setback: None,
            },
        );

        let opts = SpineOptions::default();
        let result =
            solve_spine_for_chain(&model, &[edge_id_a, edge_id_b], &graph, &opts).expect("solve");
        assert!(
            result.is_none(),
            "multi-edge chain should return None in F3-α"
        );
    }

    // ---------------------------------------------------------------
    // F3-δ.3: setback wiring tests
    // ---------------------------------------------------------------

    /// Construct a single-edge BlendGraph entry with the given
    /// setbacks. The radius is constant; chain id is irrelevant for
    /// the trim math.
    fn single_edge_graph(
        edge_id: EdgeId,
        radius: f64,
        start_setback: Option<f64>,
        end_setback: Option<f64>,
    ) -> BlendGraph {
        let mut graph = BlendGraph::default();
        graph.edges.insert(
            edge_id,
            BlendEdge {
                id: edge_id,
                radius: BlendRadius::Constant(radius),
                chain_id: 0,
                dihedral_angle: None,
                convexity: 1,
                manifold_kind: ManifoldKind::Manifold,
                start_setback,
                end_setback,
            },
        );
        graph
    }

    #[test]
    fn param_trim_full_is_identity_under_map() {
        let t = ParamTrim::FULL;
        assert!(t.is_full());
        assert_eq!(t.map(0.0), 0.0);
        assert_eq!(t.map(0.5), 0.5);
        assert_eq!(t.map(1.0), 1.0);
    }

    #[test]
    fn param_trim_non_full_maps_linearly() {
        let t = ParamTrim {
            t_start: 0.1,
            t_end: 0.9,
        };
        assert!(!t.is_full());
        assert!((t.map(0.0) - 0.1).abs() < 1e-15);
        assert!((t.map(0.5) - 0.5).abs() < 1e-15);
        assert!((t.map(1.0) - 0.9).abs() < 1e-15);
    }

    #[test]
    fn solve_spine_for_chain_setbacks_retract_endpoints() {
        // Box edge of length 2.0 along Z. Setbacks of 0.4 at each
        // end retract the spine to the parameter window [0.2, 0.8].
        // The spine endpoints must land at z = 0.4 and z = 1.6
        // (assuming the edge runs from z=0 to z=2 — make_box's
        // vertical edges are length = height = 2.0).
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, _, _) = first_manifold_plane_plane_edge(&model).expect("box edges");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let length = edge
            .compute_arc_length(&model.curves, Tolerance::default())
            .expect("length");
        let setback = length * 0.2; // 20% retraction at each end.

        let graph = single_edge_graph(edge_id, 0.25, Some(setback), Some(setback));
        let opts = SpineOptions::default();
        let rail = solve_spine_for_chain(&model, &[edge_id], &graph, &opts)
            .expect("solve")
            .expect("analytic");

        // First and last sample edge_parameters must match the trim
        // window, not [0, 1].
        let first = rail.samples.first().expect("samples non-empty");
        let last = rail.samples.last().expect("samples non-empty");
        assert!(
            (first.edge_parameter - 0.2).abs() < 1e-9,
            "first sample edge_parameter = {} (expected 0.2)",
            first.edge_parameter
        );
        assert!(
            (last.edge_parameter - 0.8).abs() < 1e-9,
            "last sample edge_parameter = {} (expected 0.8)",
            last.edge_parameter
        );

        // Spine arc length must shrink proportionally — for a
        // straight box edge the spine is also a straight line, so
        // the trimmed spine length is 0.6 × (original spine length).
        let spine_len = last.arc_length;
        // The spine parallels the edge for plane/plane; trimmed
        // spine length = (t_end - t_start) × edge length = 0.6 × L.
        let expected_spine_len = 0.6 * length;
        assert!(
            (spine_len - expected_spine_len).abs() < 1e-6,
            "trimmed spine arc length = {} (expected {})",
            spine_len,
            expected_spine_len
        );
    }

    #[test]
    fn solve_spine_for_chain_no_setback_matches_full_edge() {
        // Sanity: setbacks=(None, None) → ParamTrim::FULL → first
        // sample at t=0, last sample at t=1, same as the legacy
        // path. This locks in the pre-F3-δ.3 default behaviour for
        // any chain whose BlendGraph hasn't run F2-γ setback
        // computation.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, _, _) = first_manifold_plane_plane_edge(&model).expect("box edges");

        let graph = single_edge_graph(edge_id, 0.25, None, None);
        let opts = SpineOptions::default();
        let rail = solve_spine_for_chain(&model, &[edge_id], &graph, &opts)
            .expect("solve")
            .expect("analytic");

        let first = rail.samples.first().expect("samples").edge_parameter;
        let last = rail.samples.last().expect("samples").edge_parameter;
        assert!(first.abs() < 1e-12, "first edge_parameter = {}", first);
        assert!((last - 1.0).abs() < 1e-12, "last edge_parameter = {}", last);
    }

    #[test]
    fn solve_spine_for_chain_setback_disabled_ignores_blend_edge() {
        // honor_setbacks=false → setbacks on the BlendEdge are
        // ignored; spine spans the full edge. This is the escape
        // hatch for callers that want raw geometry without the
        // F2-γ retraction (preview paths, debug rails).
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, _, _) = first_manifold_plane_plane_edge(&model).expect("box edges");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let length = edge
            .compute_arc_length(&model.curves, Tolerance::default())
            .expect("length");

        let graph = single_edge_graph(edge_id, 0.25, Some(0.3 * length), Some(0.3 * length));
        let opts = SpineOptions {
            honor_setbacks: false,
            ..SpineOptions::default()
        };
        let rail = solve_spine_for_chain(&model, &[edge_id], &graph, &opts)
            .expect("solve")
            .expect("analytic");

        let first = rail.samples.first().expect("samples").edge_parameter;
        let last = rail.samples.last().expect("samples").edge_parameter;
        assert!(first.abs() < 1e-12);
        assert!((last - 1.0).abs() < 1e-12);
    }

    #[test]
    fn solve_spine_for_chain_setbacks_consuming_edge_errors() {
        // Setbacks whose sum reaches the edge length leave no spine
        // to compute — the corner geometry can't host a blend at
        // the requested setback. compute_setback_trim must return
        // InvalidGeometry rather than silently producing a
        // zero-length or inverted trim.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, _, _) = first_manifold_plane_plane_edge(&model).expect("box edges");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let length = edge
            .compute_arc_length(&model.curves, Tolerance::default())
            .expect("length");

        let graph = single_edge_graph(edge_id, 0.25, Some(0.6 * length), Some(0.5 * length));
        let opts = SpineOptions::default();
        let result = solve_spine_for_chain(&model, &[edge_id], &graph, &opts);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn plane_plane_offset_along_bisector_direction() {
        // The vector from edge midpoint to spine centre must lie in
        // the plane spanned by the two face normals (i.e. it's the
        // bisector of −n_a and −n_b for a convex edge), and must be
        // perpendicular to the edge tangent.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let radius = 0.25;
        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("solve")
            .expect("analytic");

        let edge = model.edges.get(edge_id).expect("edge").clone();
        let edge_tan = edge
            .tangent_at(0.5, &model.curves)
            .expect("tan")
            .normalize()
            .expect("normalise");

        let mid_idx = rail.samples.len() / 2;
        let center = rail.samples[mid_idx].center;
        let edge_pt = edge
            .evaluate(rail.samples[mid_idx].edge_parameter, &model.curves)
            .expect("edge eval");
        let offset_vec: Vector3 = center - edge_pt;
        let along_edge = offset_vec.dot(&edge_tan);
        assert!(
            along_edge.abs() < 1e-9,
            "offset {offset_vec:?} should be ⟂ edge tangent (along={along_edge})"
        );
    }

    // ----------------------------------------------------------------
    // F3-γ — marching solver tests
    //
    // The marching solver is exercised directly (not via
    // `solve_spine_for_edge`, which would route plane/plane into the
    // analytic arm). Calling `solve_marching` on a box edge with
    // plane/plane geometry lets us cross-check marching results
    // against the closed-form analytic result and validate the
    // corrector + NURBS-fit + frame-attachment pipeline end-to-end.
    // ----------------------------------------------------------------

    /// Test helper: gather the (`edge`, `surface_a`, `surface_b`)
    /// references needed to invoke [`solve_marching`] for a given
    /// box edge.
    fn marching_inputs(
        model: &BRepModel,
        edge_id: EdgeId,
        face_a: FaceId,
        face_b: FaceId,
    ) -> (
        Edge,
        crate::primitives::surface::SurfaceId,
        crate::primitives::surface::SurfaceId,
    ) {
        let edge = model.edges.get(edge_id).expect("edge").clone();
        let surface_a_id = model.faces.get(face_a).expect("face a").surface_id;
        let surface_b_id = model.faces.get(face_b).expect("face b").surface_id;
        (edge, surface_a_id, surface_b_id)
    }

    #[test]
    fn marching_box_edge_converges() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");

        let opts = SpineOptions::default();
        let rail = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(0.25),
            &opts,
        )
        .expect("marching should converge on plane/plane");

        assert!(rail.samples.len() >= 4);
    }

    #[test]
    fn marching_solver_kind_is_marched() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");

        let opts = SpineOptions::default();
        let rail = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(0.3),
            &opts,
        )
        .expect("marching");
        match rail.solver_kind {
            SolverKind::Marched {
                predictor_steps,
                corrector_iters,
            } => {
                assert!(predictor_steps >= 4);
                // For two infinite planes the Picard iteration is a
                // contraction; corrector converges in very few steps.
                assert!(
                    corrector_iters <= MAX_CORRECTOR_ITERS,
                    "corrector took {corrector_iters} iters (cap {MAX_CORRECTOR_ITERS})"
                );
            }
            other => panic!("expected Marched, got {other:?}"),
        }
    }

    #[test]
    fn marching_contact_distance_equals_radius() {
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");

        let radius = 0.4;
        let opts = SpineOptions::default();
        let rail = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(radius),
            &opts,
        )
        .expect("marching");

        for s in &rail.samples {
            let da = (s.contact_a - s.center).magnitude();
            let db = (s.contact_b - s.center).magnitude();
            // Corrector convergence target is `tolerance.distance()`
            // (~1e-6); use a slightly looser bound to accommodate the
            // best-iterate fallback envelope.
            assert!(
                (da - radius).abs() < 1e-5,
                "contact_a-to-center {da} != r {radius}"
            );
            assert!(
                (db - radius).abs() < 1e-5,
                "contact_b-to-center {db} != r {radius}"
            );
        }
    }

    #[test]
    fn marching_matches_analytic_for_box_edge() {
        // Marching on a plane/plane configuration must converge to
        // within tolerance of the analytic closed-form solution.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let radius = 0.25;
        let opts = SpineOptions::default();

        // Analytic via the public entry point.
        let analytic = solve_spine_for_edge(&model, edge_id, face_a, face_b, radius, &opts)
            .expect("analytic solve")
            .expect("analytic should match");
        assert_eq!(analytic.solver_kind, SolverKind::AnalyticPlanePlane);

        // Marching via direct call (bypasses analytic dispatch).
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");
        let marched = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(radius),
            &opts,
        )
        .expect("marching");

        // Compare centres at matching edge parameters. Both arms
        // sample uniformly with `options.min_samples` stations, so
        // sample indices align.
        assert_eq!(analytic.samples.len(), marched.samples.len());
        for (a, m) in analytic.samples.iter().zip(marched.samples.iter()) {
            let dc = (a.center - m.center).magnitude();
            assert!(
                dc < 5e-5,
                "centre mismatch at t={}: analytic {:?} vs marched {:?} (Δ={})",
                a.edge_parameter,
                a.center,
                m.center,
                dc
            );
        }
    }

    #[test]
    fn marching_collinear_emits_empty_frames() {
        // Collinear samples (plane/plane spine is straight) take the
        // Line path and return `frames: Vec::new()` — matching the
        // analytic plane/plane arm's convention. F4 reconstructs
        // frames analytically for straight spines.
        //
        // Frame attachment on a genuinely curved (NURBS) marched
        // spine is exercised by F3-γ.1 once a non-analytic curved
        // fixture is in scope.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");

        let opts = SpineOptions {
            min_samples: 16,
            ..SpineOptions::default()
        };
        let rail = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(0.2),
            &opts,
        )
        .expect("marching");
        assert_eq!(rail.samples.len(), 16);
        assert!(
            rail.frames.is_empty(),
            "collinear spine should not emit frames"
        );
    }

    #[test]
    fn marching_emits_line_for_collinear_samples() {
        // Marching on a plane/plane configuration must detect the
        // collinear spine and emit a `Line` (matching the analytic
        // arm's output type), not a degenerate NURBS fit through
        // collinear control points.
        let mut model = BRepModel::new();
        let _solid = make_box(&mut model, 4.0, 3.0, 2.0);
        let (edge_id, face_a, face_b) = first_manifold_plane_plane_edge(&model).expect("box edges");
        let (edge, sa_id, sb_id) = marching_inputs(&model, edge_id, face_a, face_b);
        let surface_a = model.surfaces.get(sa_id).expect("surface a");
        let surface_b = model.surfaces.get(sb_id).expect("surface b");

        let opts = SpineOptions::default();
        let rail = solve_marching(
            &model,
            &edge,
            edge_id,
            face_a,
            face_b,
            surface_a,
            surface_b,
            &BlendRadius::Constant(0.2),
            &opts,
        )
        .expect("marching");

        assert!(
            rail.spine.as_any().downcast_ref::<Line>().is_some(),
            "marched spine on plane/plane should be Line, got {}",
            rail.spine.type_name()
        );
        assert!(
            rail.rail_a.as_any().downcast_ref::<Line>().is_some(),
            "rail_a should be Line for plane/plane, got {}",
            rail.rail_a.type_name()
        );
        assert!(
            rail.rail_b.as_any().downcast_ref::<Line>().is_some(),
            "rail_b should be Line for plane/plane, got {}",
            rail.rail_b.type_name()
        );
    }

    #[test]
    fn points_are_collinear_basic_cases() {
        // Pin the collinearity helper directly so a regression in
        // the tolerance envelope doesn't manifest only through
        // marching's downstream behaviour.
        let p0 = Point3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        let p1 = Point3 {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        };
        let p2 = Point3 {
            x: 2.0,
            y: 0.0,
            z: 0.0,
        };
        let p_off = Point3 {
            x: 1.0,
            y: 0.1,
            z: 0.0,
        };

        assert!(points_are_collinear(&[p0, p1, p2], 1e-6));
        assert!(!points_are_collinear(&[p0, p_off, p2], 1e-6));
        // Singleton / pair → trivially collinear.
        assert!(points_are_collinear(&[p0], 1e-6));
        assert!(points_are_collinear(&[p0, p1], 1e-6));
        // Within-noise drift (1e-7 perpendicular) accepted at tol = 1e-6.
        let p_noisy = Point3 {
            x: 1.0,
            y: 1e-7,
            z: 0.0,
        };
        assert!(points_are_collinear(&[p0, p_noisy, p2], 1e-6));
    }

    #[test]
    fn marching_enabled_by_default_after_promotion() {
        // F3-δ.2: planar-ruled-surface promotion (F3-δ.1) routes
        // flat extruded walls through the plane/plane analytic arm,
        // so the marching corrector no longer fights
        // `RuledSurface::closest_point`'s grid noise floor on the
        // common case. `enable_marching` now defaults to `true` —
        // genuinely non-planar pairs (NURBS/NURBS, cone/torus, etc.)
        // get the hardened marching solver instead of the legacy
        // bisector. Callers that want the analytic-only envelope
        // can still opt out explicitly.
        let default_opts = SpineOptions::default();
        assert!(
            default_opts.enable_marching,
            "marching is the default fallback after F3-δ.1 promotion"
        );
        let opts = SpineOptions {
            enable_marching: false,
            ..SpineOptions::default()
        };
        assert!(!opts.enable_marching, "explicit opt-out still honoured");
    }

    // ----- F3-δ.1: planar-ruled-surface promotion -----

    /// Build a [`RuledSurface`] with two [`Line`] rails between
    /// `(p1, p2)` and `(p3, p4)`.
    fn ruled_from_corners(p1: Point3, p2: Point3, p3: Point3, p4: Point3) -> RuledSurface {
        RuledSurface::new(Box::new(Line::new(p1, p2)), Box::new(Line::new(p3, p4)))
    }

    #[test]
    fn promote_ruled_parallelogram_succeeds() {
        // Two parallel Line rails translated by a constant offset
        // (extrude case). The four corners form a parallelogram and
        // are trivially coplanar — promotion should yield a Plane
        // whose normal is perpendicular to both the edge tangent and
        // the extrude direction.
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(2.0, 0.0, 0.0); // edge tangent +X
        let extrude = Vector3::new(0.0, 0.0, 1.0); // extrude direction +Z
        let p3 = p1 + extrude;
        let p4 = p2 + extrude;
        let ruled = ruled_from_corners(p1, p2, p3, p4);
        let tol = Tolerance::from_distance(1e-6);
        let plane = try_promote_ruled_to_plane(&ruled, &tol).expect("planar rails should promote");
        // Plane normal must be perpendicular to both edge_tangent (X)
        // and extrude (Z) — i.e. ±Y.
        let dot_x = plane.normal.dot(&Vector3::X).abs();
        let dot_z = plane.normal.dot(&Vector3::Z).abs();
        assert!(
            dot_x < 1e-9,
            "plane normal must be ⊥ edge tangent: dot_x={dot_x}"
        );
        assert!(
            dot_z < 1e-9,
            "plane normal must be ⊥ extrude dir: dot_z={dot_z}"
        );
        // Corners lie on the plane (zero signed distance).
        for p in [p1, p2, p3, p4] {
            let signed = (p - plane.origin).dot(&plane.normal).abs();
            assert!(signed < 1e-9, "corner {p:?} off plane by {signed}");
        }
    }

    #[test]
    fn promote_ruled_non_coplanar_rejected() {
        // Skew rails — p4 lifted out of the (p1, p2, p3) plane.
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(1.0, 0.0, 0.0);
        let p3 = Point3::new(0.0, 1.0, 0.0);
        let p4 = Point3::new(1.0, 1.0, 0.5); // out of plane z=0
        let ruled = ruled_from_corners(p1, p2, p3, p4);
        let tol = Tolerance::from_distance(1e-6);
        assert!(
            try_promote_ruled_to_plane(&ruled, &tol).is_none(),
            "non-coplanar rails must not promote"
        );
    }

    #[test]
    fn promote_ruled_curved_rail_rejected() {
        // RuledSurface with one Arc rail (not a Line). Promotion is
        // strictly Line-only — even when the arc lies in a plane its
        // ruling interior bows off the chord plane, so the marching
        // solver must own this case.
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(1.0, 0.0, 0.0);
        let line1 = Box::new(Line::new(p1, p2));
        let arc = Arc::new(
            Point3::new(0.5, 0.5, 0.0),
            Vector3::Z,
            0.5,
            0.0,
            std::f64::consts::PI,
        )
        .expect("arc construction");
        let ruled = RuledSurface::new(line1, Box::new(arc));
        let tol = Tolerance::from_distance(1e-6);
        assert!(
            try_promote_ruled_to_plane(&ruled, &tol).is_none(),
            "curved-rail ruled surface must not promote"
        );
    }

    #[test]
    fn promote_ruled_collinear_corners_rejected() {
        // All four corners on a single line — degenerate.
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(1.0, 0.0, 0.0);
        let p3 = Point3::new(2.0, 0.0, 0.0);
        let p4 = Point3::new(3.0, 0.0, 0.0);
        let ruled = ruled_from_corners(p1, p2, p3, p4);
        let tol = Tolerance::from_distance(1e-6);
        assert!(
            try_promote_ruled_to_plane(&ruled, &tol).is_none(),
            "fully collinear corners are not a plane"
        );
    }

    #[test]
    fn promote_ruled_triangle_case_succeeds() {
        // p1, p2, p3 collinear but p4 off the line — the (p1, p2, p3)
        // triangle is degenerate so the helper must fall back to
        // (p1, p2, p4) and check p3 against that plane.
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(1.0, 0.0, 0.0);
        let p3 = Point3::new(2.0, 0.0, 0.0); // collinear with p1, p2
        let p4 = Point3::new(0.0, 1.0, 0.0); // off the line
        let ruled = ruled_from_corners(p1, p2, p3, p4);
        let tol = Tolerance::from_distance(1e-6);
        let plane = try_promote_ruled_to_plane(&ruled, &tol)
            .expect("fallback triangle (p1,p2,p4) should promote");
        // p3 is on the plane through (p1,p2,p4) (z=0 plane).
        let signed = (p3 - plane.origin).dot(&plane.normal).abs();
        assert!(signed < 1e-9, "p3 off plane: {signed}");
    }

    #[test]
    fn effective_plane_returns_actual_plane_unchanged() {
        // A real Plane round-trips through effective_plane().
        let origin = Point3::new(1.0, 2.0, 3.0);
        let normal = Vector3::new(0.0, 0.0, 1.0);
        let u_dir = Vector3::X;
        let plane = Plane::new(origin, normal, u_dir).expect("plane construction");
        let tol = Tolerance::from_distance(1e-6);
        let eff = effective_plane(&plane, &tol).expect("real plane returns Some");
        assert!((eff.normal - plane.normal).magnitude() < 1e-12);
        assert!((eff.origin - plane.origin).magnitude() < 1e-12);
    }

    #[test]
    fn effective_plane_promotes_ruled_extrude_wall() {
        // Sanity check at the dispatch-layer helper: a planar
        // RuledSurface that mimics an extrude side wall must
        // produce Some(plane).
        let p1 = Point3::new(0.0, 0.0, 0.0);
        let p2 = Point3::new(2.0, 0.0, 0.0);
        let p3 = Point3::new(0.0, 0.0, 1.0);
        let p4 = Point3::new(2.0, 0.0, 1.0);
        let ruled = ruled_from_corners(p1, p2, p3, p4);
        let tol = Tolerance::from_distance(1e-6);
        assert!(
            effective_plane(&ruled, &tol).is_some(),
            "planar extrude-wall ruled surface must promote"
        );
    }

    #[test]
    fn effective_plane_returns_none_for_cylinder() {
        // Non-plane, non-ruled surfaces fall through to None.
        let cyl = Cylinder::new(Point3::ORIGIN, Vector3::Z, 1.0).expect("cylinder construction");
        let tol = Tolerance::from_distance(1e-6);
        assert!(effective_plane(&cyl, &tol).is_none());
    }

    #[test]
    fn extrude_prism_side_walls_route_through_analytic_plane_plane() {
        // Integration check at the spine-solver layer: extruding a
        // triangular profile creates a prism whose three vertical side
        // faces are analytic Planes — a straight-edge extrude wall emits a
        // Plane, not a RuledSurface (B fix 2026-06-27). A vertical-edge
        // fillet between two Plane walls routes through the plane/plane
        // analytic arm directly.
        use crate::operations::extrude::{extrude_profile, ExtrudeOptions};
        use crate::primitives::edge::{Edge, EdgeOrientation};

        let mut model = BRepModel::new();
        let pts: [(f64, f64); 3] = [(0.0, 0.0), (2.0, 0.0), (1.0, 1.5)];
        let mut vertex_ids = Vec::with_capacity(pts.len());
        for &(x, y) in &pts {
            vertex_ids.push(model.vertices.add(x, y, 0.0));
        }
        let mut edge_ids = Vec::with_capacity(pts.len());
        for i in 0..pts.len() {
            let a = vertex_ids[i];
            let b = vertex_ids[(i + 1) % pts.len()];
            let pa = model.vertices.get(a).expect("vertex a exists").position;
            let pb = model.vertices.get(b).expect("vertex b exists").position;
            let line = Line::new(
                Point3::new(pa[0], pa[1], pa[2]),
                Point3::new(pb[0], pb[1], pb[2]),
            );
            let curve_id = model.curves.add(Box::new(line));
            let edge = Edge::new_auto_range(0, a, b, curve_id, EdgeOrientation::Forward);
            edge_ids.push(model.edges.add(edge));
        }
        let extrude_opts = ExtrudeOptions {
            direction: Vector3::Z,
            distance: 1.0,
            cap_ends: true,
            ..Default::default()
        };
        let _ = extrude_profile(&mut model, edge_ids, extrude_opts)
            .expect("triangular prism extrusion");

        // Find an edge whose two adjacent faces are both Ruled — a
        // vertical seam of the prism.
        let mut planar_pair: Option<(EdgeId, FaceId, FaceId)> = None;
        for (edge_id, _) in model.edges.iter() {
            let faces = find_adjacent_faces(&model, edge_id);
            if faces.len() != 2 {
                continue;
            }
            let both_planar = faces.iter().all(|&fid| {
                model
                    .faces
                    .get(fid)
                    .and_then(|f| model.surfaces.get(f.surface_id))
                    .map(|s| s.surface_type() == SurfaceType::Plane)
                    .unwrap_or(false)
            });
            if both_planar {
                planar_pair = Some((edge_id, faces[0], faces[1]));
                break;
            }
        }
        let (edge_id, face_a, face_b) =
            planar_pair.expect("prism must have a plane/plane vertical seam edge");

        let opts = SpineOptions::default();
        let rail = solve_spine_for_edge(&model, edge_id, face_a, face_b, 0.1, &opts)
            .expect("solve")
            .expect("plane/plane prism walls must solve to plane/plane analytic");
        assert_eq!(
            rail.solver_kind,
            SolverKind::AnalyticPlanePlane,
            "extruded straight (now Plane) prism walls solve to plane/plane analytic"
        );
    }
}
