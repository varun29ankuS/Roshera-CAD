//! Parameter-space curve (pcurve) construction for STEP export.
//!
//! ## Why this module exists
//!
//! A STEP `ADVANCED_FACE` trims its surface with an `EDGE_LOOP` of
//! `ORIENTED_EDGE`s; each edge references an `EDGE_CURVE` carrying a *3D*
//! curve. ISO 10303-42 permits — and OpenCascade in practice *requires* for
//! robustness — that the edge ALSO carry the curve's image in the surface's
//! 2D `(u, v)` parameter space (a "pcurve"). When no pcurve is present a STEP
//! reader must REPROJECT the 3D edge back onto the face's surface to recover
//! the trim. For an analytic surface that inverse projection is
//! well-conditioned, but for a **periodic / seam** surface (a closed lofted
//! NURBS lateral) the projection is ambiguous AT THE SEAM — a seam point maps
//! to BOTH `u = u_min` and `u = u_max` — so OpenCascade's reprojection picks a
//! branch heuristically and, for some rotations of the same geometry, picks
//! the wrong one. The face then fails `BRepCheck` with
//! `BRepCheck_UnorientableShape` and is dropped/garbled in FreeCAD.
//!
//! Emitting explicit pcurves removes the reprojection step entirely: the
//! reader uses the supplied `(u, v)` curve verbatim, so the seam branch is
//! never guessed. This module computes those pcurves from the live
//! [`BRepModel`] (which still owns the analytic [`Surface`] objects and the
//! full face↔edge topology that the serialisable snapshot flattens away).
//!
//! ## What is produced
//!
//! For every edge that bounds at least one **non-planar parametric** face we
//! produce an [`EdgePcurves`] entry keyed by the edge's deterministic export
//! UUID (see [`super::super::ros_snapshot`]'s `id_to_uuid`). The entry holds
//! one pcurve per `(face, side)` the edge bounds:
//!
//! - A **regular** edge on a parametric face contributes ONE pcurve on that
//!   face → the writer wraps the 3D curve in a `SURFACE_CURVE`.
//! - A **seam** edge (an edge that appears TWICE in the same loop of a
//!   periodic face — it bounds the surface at both `u = u_min` and
//!   `u = u_max`) contributes TWO pcurves on the SAME surface → the writer
//!   wraps the 3D curve in a `SEAM_CURVE` carrying both.
//!
//! Planar faces are intentionally excluded: their inverse projection is exact
//! and unambiguous, so a reader reconstructs the trim flawlessly without a
//! pcurve, and a plane has no canonical bounded `(u, v)` frame to anchor one
//! to without exporting its placement (added cost, zero robustness gain).
//!
//! ## Source of the 2D curve
//!
//! The pcurve geometry is sourced as follows, in priority order:
//!
//! 1. **Analytic** — a seam edge on a u-periodic surface is, by the loft's
//!    construction (and STEP's own seam definition), the iso-`u` line
//!    `u = const` over the full `v` span. We emit those two iso-`u` lines
//!    directly. Likewise an iso-`v` ring edge (start/end project to the same
//!    `v`) is the iso-`v` line. These are exact, not fitted.
//! 2. **Projected** — any other edge is sampled along its 3D curve, each
//!    sample inverse-projected onto the surface via [`Surface::closest_point`],
//!    and the resulting `(u, v)` polyline emitted as a degree-1
//!    `B_SPLINE_CURVE_WITH_KNOTS` in parameter space. A degree-1 (polyline)
//!    fit is chord-exact at the samples and needs no curve-fitting solve, so
//!    it cannot introduce a spurious wiggle the reader would reject.
//!
//! Each pcurve is validated by lifting it back to 3D (`surface.point_at(u, v)`)
//! and comparing against the 3D curve; an entry whose lift error exceeds a
//! generous tolerance is DROPPED rather than emitted, so a bad pcurve can
//! never make a previously-readable face worse (the reader falls back to
//! reprojection for that one edge).

use std::collections::{HashMap, HashSet};

use geometry_engine::math::{Point2, Tolerance};
use geometry_engine::primitives::surface::{Surface, SurfaceType};
use geometry_engine::primitives::topology_builder::BRepModel;
use uuid::Uuid;

use crate::formats::ros_snapshot::id_to_uuid;

/// Number of interior samples taken along a projected edge when fitting its
/// parameter-space polyline. 24 segments resolve a full-turn ring or a
/// strongly-curved spine to well under the surface's own tessellation chord
/// error; the seam/ring analytic paths bypass sampling entirely.
const PROJECTION_SAMPLES: usize = 24;

/// Maximum permitted lift error (3D distance between the edge's 3D curve and
/// the surface point produced by evaluating the pcurve) for an emitted
/// pcurve, as a fraction of the model's bounding diagonal, plus a small
/// absolute floor. A pcurve exceeding this is dropped.
const LIFT_REL_TOL: f64 = 1e-3;
const LIFT_ABS_TOL: f64 = 1e-4;

/// A 2D curve in a surface's `(u, v)` parameter space.
#[derive(Debug, Clone, PartialEq)]
pub enum Pcurve2d {
    /// Straight segment in parameter space — used for analytic iso-`u`
    /// (seam) and iso-`v` (ring) lines.
    Line {
        /// Parameter-space start `(u, v)`.
        start: Point2,
        /// Parameter-space end `(u, v)`.
        end: Point2,
    },
    /// Degree-1 B-spline (polyline) in parameter space — used for projected
    /// edges. `points` are the ordered `(u, v)` samples; the writer emits a
    /// clamped uniform degree-1 `B_SPLINE_CURVE_WITH_KNOTS`.
    Polyline {
        /// Ordered `(u, v)` samples the polyline interpolates.
        points: Vec<Point2>,
    },
}

/// One pcurve attached to a specific exported surface.
#[derive(Debug, Clone)]
pub struct FacePcurve {
    /// Export UUID of the face's surface (matches the snapshot's surface
    /// key, so the writer resolves it to the already-emitted surface id).
    pub surface_uuid: Uuid,
    /// The parameter-space curve on that surface.
    pub curve: Pcurve2d,
}

/// The pcurve(s) carried by one edge, and how the writer must wrap them.
#[derive(Debug, Clone)]
pub enum EdgePcurves {
    /// A non-seam edge: one pcurve on one parametric face. The writer emits a
    /// `SURFACE_CURVE` with `.PCURVE_S1.` master representation.
    Surface(FacePcurve),
    /// A seam edge on a periodic surface: two pcurves on the SAME surface,
    /// one at the low-`u` boundary and one at the high-`u` boundary. The
    /// writer emits a `SEAM_CURVE` carrying both.
    Seam {
        /// Pcurve at the `u = u_min` boundary.
        low: FacePcurve,
        /// Pcurve at the `u = u_max` boundary.
        high: FacePcurve,
    },
}

/// Map from edge export-UUID to its computed pcurve(s).
pub type PcurveMap = HashMap<Uuid, EdgePcurves>;

/// The full pcurve-export payload threaded into the STEP writer.
///
/// Besides the per-edge pcurves, this carries the **periodicity metadata** the
/// writer needs to emit the closed/periodic flags ISO 10303-42 (and, in
/// practice, OpenCascade) requires. Without the `closed` flags set, a reader
/// reads a u-periodic surface's iso-curves with a COLLAPSED (zero-length) 3D
/// parameter range and manufactures degenerate edges → `UnorientableShape`,
/// EVEN with correct pcurves present. The flags + pcurves together are the
/// fix.
#[derive(Debug, Default)]
pub struct PcurveExport {
    /// Per-edge parameter-space curves, keyed by edge export-UUID.
    pub pcurves: PcurveMap,
    /// Export-UUIDs of surfaces closed/periodic in U.
    pub periodic_u_surfaces: HashSet<Uuid>,
    /// Export-UUIDs of surfaces closed/periodic in V.
    pub periodic_v_surfaces: HashSet<Uuid>,
    /// Export-UUIDs of 3D curves that are geometrically CLOSED (start point ==
    /// end point) — the loft's iso-`v` ring curves. The writer sets their
    /// `closed_curve` flag so a reader reads a non-degenerate range.
    pub closed_curves: HashSet<Uuid>,
    /// Export-UUIDs of loops written REVERSED (`FACE_BOUND(…, .F.)`): their
    /// stored walk does not keep the face on its left under the face normal,
    /// as STEP requires (see `reversed_bounds`).
    pub reversed_bounds: HashSet<Uuid>,
}

impl PcurveExport {
    /// Whether the export carries any pcurve data at all (false for a pure
    /// analytic/box model — the writer then behaves exactly as before).
    pub fn is_empty(&self) -> bool {
        self.pcurves.is_empty()
            && self.periodic_u_surfaces.is_empty()
            && self.periodic_v_surfaces.is_empty()
            && self.closed_curves.is_empty()
            && self.reversed_bounds.is_empty()
    }
}

/// Build the pcurve export payload for `model`.
///
/// Walks every face; for the non-planar parametric ones it computes each
/// bounding edge's parameter-space image and records it under the edge's
/// export UUID, alongside the periodicity metadata. Returns an empty payload
/// when the model has no parametric faces (e.g. a pure box) — the writer then
/// behaves exactly as before.
pub fn build_pcurve_export(model: &BRepModel) -> PcurveExport {
    let mut map: PcurveMap = HashMap::new();
    let mut periodic_u_surfaces: HashSet<Uuid> = HashSet::new();
    let mut periodic_v_surfaces: HashSet<Uuid> = HashSet::new();
    let mut closed_curves: HashSet<Uuid> = HashSet::new();
    let mut reversed: HashSet<Uuid> = HashSet::new();
    let tol = Tolerance::default();
    let lift_tol = lift_tolerance(model);

    for (_fid, face) in model.faces.iter() {
        let surface_id = face.surface_id;
        let Some(surface) = model.surfaces.get(surface_id) else {
            continue;
        };
        // Every face's bounds -- planes too -- in the sense STEP reads.
        if let Some(walked) = walk_face_loops(model, face, surface, tol) {
            for lid in reversed_bounds(face, surface, &walked) {
                reversed.insert(id_to_uuid(lid as u64));
            }
        }
        // Planar faces reproject exactly; skip them (see module docs).
        if surface.surface_type() == SurfaceType::Plane {
            continue;
        }
        let surface_uuid = id_to_uuid(surface_id as u64);
        if surface.is_periodic_u() {
            periodic_u_surfaces.insert(surface_uuid);
        }
        if surface.is_periodic_v() {
            periodic_v_surfaces.insert(surface_uuid);
        }
        // Pcurves only where the written chart is the kernel's (mapped).
        let chart = step_chart(surface);

        // Gather every edge use across the face's loops, counting how many
        // times each edge id appears: a count of 2 within the SAME face marks
        // a seam edge (the closed lateral's seam is walked forward + backward
        // in the single rectangular loop).
        let mut loops: Vec<u32> = Vec::new();
        loops.push(face.outer_loop);
        loops.extend(face.inner_loops.iter().copied());

        let mut edge_uses: HashMap<u32, usize> = HashMap::new();
        for &lid in &loops {
            if let Some(loop_) = model.loops.get(lid) {
                for &eid in &loop_.edges {
                    *edge_uses.entry(eid).or_insert(0) += 1;
                }
            }
        }

        // First choice: the face's loops imaged CONTINUOUSLY in its chart
        // (see `face_loop_images`) -- a seam edge's two uses are its two seam
        // pcurves, every other edge's pcurve meets its neighbours'. An image
        // that does not lift back onto the edge is not used, and the edge
        // falls through to the per-edge builders below.
        let images = chart.and_then(|_| face_loop_images(model, face, surface, tol));
        if let (Some(images), Some(chart)) = (images, chart) {
            let mut by_edge: HashMap<u32, Vec<Vec<Point2>>> = HashMap::new();
            for img in images {
                by_edge.entry(img.edge).or_default().push(img.uv);
            }
            for (eid, mut uses) in by_edge {
                let edge_uuid = id_to_uuid(eid as u64);
                if map.contains_key(&edge_uuid) {
                    continue;
                }
                let (Some(edge), true) = (model.edges.get(eid), uses.len() <= 2) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let stretch = (edge.param_range.start, edge.param_range.end);
                let lifts = |uv: &Vec<Point2>| {
                    pcurve_lifts_ok(
                        surface,
                        curve,
                        stretch,
                        &Pcurve2d::Polyline { points: uv.clone() },
                        lift_tol,
                    )
                };
                if !uses.iter().all(lifts) {
                    continue;
                }
                let face_pcurve = |points: Vec<Point2>| FacePcurve {
                    surface_uuid,
                    curve: into_chart(Pcurve2d::Polyline { points }, chart),
                };
                if uses.len() == 2 {
                    let mean_u = |uv: &Vec<Point2>| {
                        uv.iter().map(|q| q.x).sum::<f64>() / uv.len().max(1) as f64
                    };
                    uses.sort_by(|a, b| {
                        mean_u(a)
                            .partial_cmp(&mean_u(b))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    let high = uses.pop();
                    let low = uses.pop();
                    if let (Some(low), Some(high)) = (low, high) {
                        map.insert(
                            edge_uuid,
                            EdgePcurves::Seam {
                                low: face_pcurve(low),
                                high: face_pcurve(high),
                            },
                        );
                    }
                } else if let Some(uv) = uses.pop() {
                    map.insert(edge_uuid, EdgePcurves::Surface(face_pcurve(uv)));
                }
            }
        }

        for (&eid, &count) in &edge_uses {
            let Some(edge) = model.edges.get(eid) else {
                continue;
            };
            let edge_uuid = id_to_uuid(eid as u64);
            // An edge already resolved on this face from a prior loop pass is
            // skipped (HashMap dedups by key); but an edge SHARED with another
            // face would also be keyed here — we only ever attach the pcurve
            // for the FIRST parametric face that claims the edge, which is the
            // surface the seam/ring analytic form is anchored to. A regular
            // shared edge (ring shared by lateral + planar cap) is attached to
            // the lateral here and the planar cap is skipped above, so there is
            // no conflict in the watertight loft topology.
            if map.contains_key(&edge_uuid) {
                continue;
            }

            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };

            // The pcurve is the image of THIS EDGE's stretch of its curve: a
            // boolean cuts edges out of longer carriers (a drill's seam line,
            // a third of a rim circle), and a pcurve of the whole carrier runs
            // past the edge's ends -- off the face, where a bounded surface
            // clamps it and the pcurve was refused (the seam then went out
            // bare and a reader put both its uses on one side, 2026-12-10).
            let stretch = (edge.param_range.start, edge.param_range.end);
            let is_seam = count >= 2 && surface.is_periodic_u();
            // A ring edge whose two endpoints are the SAME vertex is a CLOSED
            // iso-curve that wraps the periodic surface once (the loft's
            // bottom/top rings). Its parameter-space image is the full-`u`-span
            // iso-`v` line, NOT a projected polyline (whose closed endpoints
            // both collapse near the seam under inverse projection).
            let is_closed_ring = edge.start_vertex == edge.end_vertex;

            // A closed iso-`v` ring curve must declare its `closed_curve` flag
            // so a reader reads its FULL parameter range (an undeclared uniform
            // closed B-spline collapses to a zero-length 3D range → degenerate
            // edges → UnorientableShape). Record the curve's export-UUID.
            if is_closed_ring {
                closed_curves.insert(id_to_uuid(edge.curve_id as u64));
            }

            let Some(chart) = chart else {
                continue;
            };
            if is_seam {
                if let Some(pc) = build_seam_pcurves(surface, curve, stretch, lift_tol) {
                    let (low, high) = pc;
                    map.insert(
                        edge_uuid,
                        EdgePcurves::Seam {
                            low: FacePcurve {
                                surface_uuid,
                                curve: into_chart(low, chart),
                            },
                            high: FacePcurve {
                                surface_uuid,
                                curve: into_chart(high, chart),
                            },
                        },
                    );
                }
            } else if let Some(curve2d) =
                build_surface_pcurve(surface, curve, stretch, tol, lift_tol, is_closed_ring)
            {
                map.insert(
                    edge_uuid,
                    EdgePcurves::Surface(FacePcurve {
                        surface_uuid,
                        curve: into_chart(curve2d, chart),
                    }),
                );
            }
        }
    }

    PcurveExport {
        pcurves: map,
        periodic_u_surfaces,
        periodic_v_surfaces,
        closed_curves,
        reversed_bounds: reversed,
    }
}

/// How a point of `surface`'s KERNEL chart maps into the chart of the STEP
/// surface the writer emits for it -- pcurves are computed and checked in the
/// kernel's chart and stored in the written one. The same for a cylinder,
/// cone (apex placement), torus and B-spline/NURBS surface (their frames now
/// travel with the snapshot); a sphere's kernel `v` is the colatitude, STEP's
/// the latitude. `None` for a surface whose written chart is not the kernel's
/// exactly (a surface of revolution swaps its parameters, a blend is written
/// as a sampled grid, a straight fillet with a derived frame): such a face
/// gets no pcurves, and a reader projects its edges itself.
fn step_chart(surface: &dyn Surface) -> Option<fn(Point2) -> Point2> {
    use geometry_engine::primitives::surface::{
        Cone, Cylinder, GeneralNurbsSurface, Sphere, Torus,
    };
    let any = surface.as_any();
    if any.is::<Cylinder>()
        || any.is::<Cone>()
        || any.is::<Torus>()
        || any.is::<GeneralNurbsSurface>()
    {
        return Some(|p| p);
    }
    if any.is::<Sphere>() {
        return Some(|p| Point2::new(p.x, std::f64::consts::FRAC_PI_2 - p.y));
    }
    None
}

/// `pcurve` carried into the written chart by `chart`.
fn into_chart(pcurve: Pcurve2d, chart: fn(Point2) -> Point2) -> Pcurve2d {
    match pcurve {
        Pcurve2d::Line { start, end } => Pcurve2d::Line {
            start: chart(start),
            end: chart(end),
        },
        Pcurve2d::Polyline { points } => Pcurve2d::Polyline {
            points: points.into_iter().map(chart).collect(),
        },
    }
}

/// One edge use's image in its face's parameter chart: the edge, and its
/// `(u, v)` samples in the edge's NATIVE direction (start vertex first).
struct EdgeUseImage {
    edge: u32,
    uv: Vec<Point2>,
}

/// Every edge use of `face`, imaged in its surface's `(u, v)` chart
/// CONTINUOUSLY along each loop: samples are projected in walk order and each
/// is unwrapped across the periodic seams to the lift nearest its
/// predecessor, so consecutive edges meet in parameter space and a loop is a
/// closed wire there. (Projected one edge at a time, an edge lying ON a seam
/// took `u = 0` or `u = 2π` by chance, and an edge crossing one jumped a whole
/// period mid-polyline: a torus fillet cut through its axis -- the cut is a
/// meridian on the seam -- read back in OpenCascade as two wires round the
/// whole torus, 2026-12-10.) A seam edge's two uses come out one period
/// apart, which is exactly its pair of seam pcurves. `None` when the face
/// cannot be walked or projected.
fn face_loop_images(
    model: &BRepModel,
    face: &geometry_engine::primitives::face::Face,
    surface: &dyn Surface,
    tol: Tolerance,
) -> Option<Vec<EdgeUseImage>> {
    let mut images = Vec::new();
    for walked in walk_face_loops(model, face, surface, tol)? {
        for (eid, fwd, mut uv) in walked.uses {
            if !fwd {
                uv.reverse();
            }
            images.push(EdgeUseImage { edge: eid, uv });
        }
    }
    Some(images)
}

/// One loop of a face walked in its surface's chart: each use's edge, whether
/// it is walked start→end, and its `(u, v)` samples in WALK order.
struct WalkedLoop {
    loop_id: u32,
    uses: Vec<(u32, bool, Vec<Point2>)>,
}

/// The loops of `face`, each walked in order and imaged continuously in the
/// chart of `surface` (see [`face_loop_images`]).
fn walk_face_loops(
    model: &BRepModel,
    face: &geometry_engine::primitives::face::Face,
    surface: &dyn Surface,
    tol: Tolerance,
) -> Option<Vec<WalkedLoop>> {
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let period = |periodic: bool, lo: f64, hi: f64| -> Option<f64> {
        (periodic && lo.is_finite() && hi.is_finite() && hi > lo).then_some(hi - lo)
    };
    let pu = period(surface.is_periodic_u(), u_min, u_max);
    let pv = period(surface.is_periodic_v(), v_min, v_max);
    let near = |x: f64, anchor: f64, p: Option<f64>| -> f64 {
        match p {
            Some(p) => x - ((x - anchor) / p).round() * p,
            None => x,
        }
    };
    let mut out = Vec::new();
    for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let lp = model.loops.get(loop_id)?;
        let n = lp.edges.len();
        if n == 0 {
            continue;
        }
        let ends: Vec<(u32, u32)> = lp
            .edges
            .iter()
            .map(|&e| {
                model
                    .edges
                    .get(e)
                    .map(|ed| (ed.start_vertex, ed.end_vertex))
            })
            .collect::<Option<_>>()?;
        // Walk direction of each use: away from the vertex the previous use
        // ended at; the first toward the vertex it shares with the second; a
        // closed edge (and a lone edge) by the loop's stored flag.
        let flag = |i: usize| lp.orientations.get(i).copied().unwrap_or(true);
        let mut forward = Vec::with_capacity(n);
        let mut cursor: Option<u32> = None;
        for i in 0..n {
            let (s, e) = ends[i];
            let f = if s == e {
                flag(i)
            } else {
                match cursor {
                    Some(c) if c == s => true,
                    Some(c) if c == e => false,
                    Some(_) => flag(i),
                    None => match ends.get((i + 1) % n) {
                        Some(&(s1, e1)) if n > 1 => {
                            if e == s1 || e == e1 {
                                true
                            } else if s == s1 || s == e1 {
                                false
                            } else {
                                flag(i)
                            }
                        }
                        _ => flag(i),
                    },
                }
            };
            cursor = Some(if f { e } else { s });
            forward.push(f);
        }
        // Project every use's samples in walk order, unwrapping as we go.
        let mut prev: Option<(f64, f64)> = None;
        let mut walked: Vec<(u32, bool, Vec<Point2>)> = Vec::with_capacity(n);
        for (i, &eid) in lp.edges.iter().enumerate() {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let (a, b) = (edge.param_range.start, edge.param_range.end);
            let mut uv = Vec::with_capacity(PROJECTION_SAMPLES + 1);
            for k in 0..=PROJECTION_SAMPLES {
                let f = k as f64 / PROJECTION_SAMPLES as f64;
                let t = if forward[i] {
                    a + (b - a) * f
                } else {
                    b + (a - b) * f
                };
                let p = curve.point_at(t).ok()?;
                let (mut u, mut v) = surface.closest_point(&p, tol).ok()?;
                if let Some((lu, lv)) = prev {
                    u = near(u, lu, pu);
                    v = near(v, lv, pv);
                }
                prev = Some((u, v));
                uv.push(Point2::new(u, v));
            }
            walked.push((eid, forward[i], uv));
        }
        // The whole loop moved by whole periods so it starts inside the
        // surface's own parameter box (the chart a reader evaluates in).
        let shift = |x: f64, lo: f64, p: Option<f64>| -> f64 {
            p.map_or(0.0, |p| ((x - lo) / p).floor() * p)
        };
        let (su, sv) = match walked.first().and_then(|w| w.2.first()) {
            Some(q) => (shift(q.x, u_min, pu), shift(q.y, v_min, pv)),
            None => (0.0, 0.0),
        };
        let uses = walked
            .into_iter()
            .map(|(eid, fwd, mut uv)| {
                for q in uv.iter_mut() {
                    *q = Point2::new(q.x - su, q.y - sv);
                }
                (eid, fwd, uv)
            })
            .collect();
        out.push(WalkedLoop { loop_id, uses });
    }
    Some(out)
}

/// The loops of `face` written REVERSED in STEP: a bound must keep the face
/// on its LEFT under the face's normal (the surface normal, flipped for a
/// Backward face) -- an outer loop counter-clockwise about it, a hole
/// clockwise. The kernel does not hold one convention for that (walks the
/// boolean mints are oriented against the raw surface normal, and some are
/// left as produced), so each bound's sense is decided here from geometry:
/// the loop's signed area in the face's chart, times the chart's handedness
/// under the surface normal, times the face's sense. A loop winding round a
/// period has no area: on a band between two such rims the face lies between
/// them, which decides each rim; a lone winding rim is left as it is. (A
/// boolean's torus fillet fragment went out with its loop clockwise about its
/// normal; OpenCascade, unable to tell outer from hole on a torus, read it as
/// the whole torus less the patch, 2026-12-10.)
fn reversed_bounds(
    face: &geometry_engine::primitives::face::Face,
    surface: &dyn Surface,
    walked: &[WalkedLoop],
) -> Vec<u32> {
    let sense = if face.orientation.is_forward() {
        1.0
    } else {
        -1.0
    };
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let fold = |x: f64, lo: f64, hi: f64, periodic: bool| -> f64 {
        let p = hi - lo;
        if periodic && p.is_finite() && p > 0.0 {
            x - ((x - lo) / p).floor() * p
        } else {
            x
        }
    };
    // Handedness of the chart under the surface normal at a sample (a pole
    // gives no answer; the loop's other samples are tried).
    let handedness = |poly: &[Point2]| -> Option<f64> {
        poly.iter().find_map(|q| {
            let e = surface
                .evaluate_full(
                    fold(q.x, u_min, u_max, surface.is_periodic_u()),
                    fold(q.y, v_min, v_max, surface.is_periodic_v()),
                )
                .ok()?;
            let h = e.du.cross(&e.dv).dot(&e.normal);
            (h.is_finite() && h.abs() > 1e-12).then(|| h.signum())
        })
    };
    let polygons: Vec<Vec<Point2>> = walked
        .iter()
        .map(|w| {
            let mut poly: Vec<Point2> = Vec::new();
            for (_, _, uv) in &w.uses {
                for q in uv {
                    if poly.last().map_or(true, |p: &Point2| {
                        (p.x - q.x).abs() > 1e-12 || (p.y - q.y).abs() > 1e-12
                    }) {
                        poly.push(*q);
                    }
                }
            }
            poly
        })
        .collect();
    let mut reversed = Vec::new();
    // Winding loops (open in the chart: they span a period).
    let mut winding: Vec<(usize, bool, f64, f64)> = Vec::new(); // (index, winds_u, across, walk)
    for (k, poly) in polygons.iter().enumerate() {
        let (Some(first), Some(last)) = (poly.first(), poly.last()) else {
            continue;
        };
        let Some(h) = handedness(poly) else {
            continue;
        };
        let scale = poly
            .iter()
            .map(|q| q.x.abs().max(q.y.abs()))
            .fold(1.0, f64::max);
        let closed =
            (last.x - first.x).abs() <= 1e-9 * scale && (last.y - first.y).abs() <= 1e-9 * scale;
        if closed {
            let area: f64 = poly
                .windows(2)
                .map(|w| w[0].x * w[1].y - w[1].x * w[0].y)
                .sum::<f64>()
                + (last.x * first.y - first.x * last.y);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            let ccw_about_face_normal = area * h * sense > 0.0;
            let is_outer = k == 0;
            if ccw_about_face_normal != is_outer {
                reversed.push(walked[k].loop_id);
            }
        } else {
            let (du, dv) = (last.x - first.x, last.y - first.y);
            let winds_u = du.abs() >= dv.abs();
            let n = poly.len().max(1) as f64;
            let across = if winds_u {
                poly.iter().map(|q| q.y).sum::<f64>() / n
            } else {
                poly.iter().map(|q| q.x).sum::<f64>() / n
            };
            let walk = if winds_u { du.signum() } else { dv.signum() } * h * sense;
            winding.push((k, winds_u, across, walk));
        }
    }
    // A band: exactly two rims winding the same way; the face lies between.
    if let [a, b] = winding.as_slice() {
        if a.1 == b.1 {
            let (lower, upper) = if a.2 <= b.2 { (a, b) } else { (b, a) };
            // Left of a +u walk is +v; left of a +v walk is -u (in a chart
            // right-handed under the face normal, which `walk` folds in).
            let left_is_up =
                |winds_u: bool, walk: f64| if winds_u { walk > 0.0 } else { walk < 0.0 };
            if !left_is_up(lower.1, lower.3) {
                reversed.push(walked[lower.0].loop_id);
            }
            if left_is_up(upper.1, upper.3) {
                reversed.push(walked[upper.0].loop_id);
            }
        }
    }
    reversed
}

#[cfg(test)]
mod tests {
    use super::*;
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn solid(g: GeometryId) -> u32 {
        match g {
            GeometryId::Solid(id) => id,
            other => panic!("expected a solid, got {other:?}"),
        }
    }

    /// A bound is written so the face lies on its LEFT under the face normal:
    /// a square outer loop walked clockwise about a Forward plane's normal is
    /// reported reversed (written `.F.`), walked counter-clockwise it is not,
    /// and on a Backward face the verdicts swap. (A torus fillet fragment
    /// went out clockwise about its normal and OpenCascade read it as the
    /// whole torus less the patch, 2026-12-10.)
    ///
    /// Mutation: drop the face's sense from the decision -> the Backward case
    /// is wrong -> RED.
    #[test]
    fn a_bound_is_reversed_exactly_when_it_runs_clockwise_about_the_face_normal() {
        use geometry_engine::primitives::curve::{Line, ParameterRange};
        use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
        use geometry_engine::primitives::face::{Face, FaceOrientation};
        use geometry_engine::primitives::r#loop::{Loop, LoopType};
        use geometry_engine::primitives::surface::Plane;

        for (ccw, orientation, want_reversed) in [
            (true, FaceOrientation::Forward, false),
            (false, FaceOrientation::Forward, true),
            (true, FaceOrientation::Backward, true),
            (false, FaceOrientation::Backward, false),
        ] {
            let mut model = BRepModel::new();
            let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).expect("plane");
            let sid = model.surfaces.add(Box::new(plane));
            let mut corners = vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(4.0, 0.0, 0.0),
                Point3::new(4.0, 4.0, 0.0),
                Point3::new(0.0, 4.0, 0.0),
            ];
            if !ccw {
                corners.reverse();
            }
            let ids: Vec<u32> = corners
                .iter()
                .map(|p| model.vertices.add_or_find(p.x, p.y, p.z, 1e-9))
                .collect();
            let mut lp = Loop::new(0, LoopType::Outer);
            for k in 0..4 {
                let (a, b) = (corners[k], corners[(k + 1) % 4]);
                let cid = model.curves.add(Box::new(Line::new(a, b)));
                let e = model.edges.add(Edge::new(
                    0,
                    ids[k],
                    ids[(k + 1) % 4],
                    cid,
                    EdgeOrientation::Forward,
                    ParameterRange::new(0.0, 1.0),
                ));
                lp.add_edge(e, true);
            }
            let lid = model.loops.add(lp);
            let fid = model.faces.add(Face::new(0, sid, lid, orientation));
            let face = model.faces.get(fid).expect("face").clone();
            let surface = model.surfaces.get(sid).expect("surface");
            let walked =
                walk_face_loops(&model, &face, surface, Tolerance::default()).expect("walked");
            let reversed = reversed_bounds(&face, surface, &walked);
            assert_eq!(
                reversed.contains(&lid),
                want_reversed,
                "counter-clockwise {ccw}, {orientation:?}: reversed should be {want_reversed}"
            );
        }
    }

    /// The images a pcurve entry offers for one use of its edge.
    fn images(p: &EdgePcurves) -> Vec<Vec<Point2>> {
        let pts = |c: &Pcurve2d| match c {
            Pcurve2d::Line { start, end } => vec![*start, *end],
            Pcurve2d::Polyline { points } => points.clone(),
        };
        match p {
            EdgePcurves::Surface(f) => vec![pts(&f.curve)],
            EdgePcurves::Seam { low, high } => vec![pts(&low.curve), pts(&high.curve)],
        }
    }

    /// A face's pcurves form a CLOSED WIRE in its parameter chart: walking
    /// each loop, every edge's pcurve starts where the previous one ended
    /// (no whole-period jump). A face cut through its surface's axis has an
    /// edge ON the seam; projected edge by edge, that edge's pcurve took the
    /// wrong side of the seam (u = 0 for a face spanning u in [pi, 2pi]) and
    /// OpenCascade read a blister tray's fillet ring, cut that way, as two
    /// wires round the whole torus (2026-12-10). The half cylinder y <= 0 has
    /// its generator at u = 0 = 2pi on its boundary.
    ///
    /// Mutation: skip `face_loop_images` (per-edge projection only) -> the
    /// wire breaks at the seam -> RED.
    #[test]
    fn a_face_cut_through_its_axis_has_a_closed_wire_in_its_chart() {
        let mut model = BRepModel::new();
        let rod = solid(
            TopologyBuilder::new(&mut model)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 4.0, 10.0)
                .expect("cylinder"),
        );
        // Keep y <= 0: the cuts are the generators at u = 0 and u = pi.
        let half = solid(
            TopologyBuilder::new(&mut model)
                .create_box_3d(20.0, 10.0, 20.0)
                .expect("box"),
        );
        geometry_engine::operations::transform_solid(
            &mut model,
            half,
            geometry_engine::math::Matrix4::from_translation(&Vector3::new(0.0, -5.0, 0.0)),
            geometry_engine::operations::TransformOptions::default(),
        )
        .expect("place box");
        let kept = boolean_operation(
            &mut model,
            rod,
            half,
            BooleanOp::Intersection,
            BooleanOptions::default(),
        )
        .expect("half cylinder");
        let pc = build_pcurve_export(&model);
        let faces: Vec<u32> = model
            .solids
            .get(kept)
            .map(|s| {
                s.all_shells()
                    .iter()
                    .filter_map(|sh| model.shells.get(*sh))
                    .flat_map(|sh| sh.faces.iter().copied())
                    .collect()
            })
            .unwrap_or_default();
        let mut checked = 0;
        for fid in faces {
            let Some(face) = model.faces.get(fid) else {
                continue;
            };
            let Some(surface) = model.surfaces.get(face.surface_id) else {
                continue;
            };
            if surface.surface_type() == SurfaceType::Plane || !surface.is_periodic_u() {
                continue;
            }
            let ((u0, u1), _) = surface.parameter_bounds();
            let period = u1 - u0;
            for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
                let lp = model.loops.get(lid).expect("loop");
                // Each use's image in walk direction, chained.
                let mut prev_end: Option<Point2> = None;
                let mut first_start: Option<Point2> = None;
                let n = lp.edges.len();
                let ends: Vec<(u32, u32)> = lp
                    .edges
                    .iter()
                    .map(|&e| {
                        let ed = model.edges.get(e).expect("edge");
                        (ed.start_vertex, ed.end_vertex)
                    })
                    .collect();
                let mut cursor: Option<u32> = None;
                for (i, &eid) in lp.edges.iter().enumerate() {
                    let (s, e) = ends[i];
                    let fwd = match cursor {
                        Some(c) => c == s,
                        None => {
                            let (s1, e1) = ends[(i + 1) % n];
                            e == s1 || e == e1
                        }
                    };
                    cursor = Some(if fwd { e } else { s });
                    let entry = pc
                        .pcurves
                        .get(&id_to_uuid(eid as u64))
                        .unwrap_or_else(|| panic!("edge {eid} of the curved face has a pcurve"));
                    let options: Vec<Vec<Point2>> = images(entry)
                        .into_iter()
                        .map(|mut uv| {
                            if !fwd {
                                uv.reverse();
                            }
                            uv
                        })
                        .collect();
                    let pick = match prev_end {
                        None => options[0].clone(),
                        Some(p) => options
                            .iter()
                            .find(|uv| {
                                let q = uv[0];
                                (q.x - p.x).abs() < 1e-6 && (q.y - p.y).abs() < 1e-6
                            })
                            .cloned()
                            .unwrap_or_else(|| {
                                panic!(
                                    "face {fid}: edge {eid}'s pcurve does not start where the \
                                     previous one ended ({p:?}); its images start at {:?} \
                                     (period {period})",
                                    options.iter().map(|uv| uv[0]).collect::<Vec<_>>()
                                )
                            }),
                    };
                    if first_start.is_none() {
                        first_start = Some(pick[0]);
                    }
                    prev_end = pick.last().copied();
                    checked += 1;
                }
                let (a, b) = (first_start.expect("start"), prev_end.expect("end"));
                assert!(
                    (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6,
                    "face {fid}: the wire closes in the chart: starts {a:?}, ends {b:?}"
                );
            }
        }
        assert!(
            checked > 0,
            "the half cylinder has a curved face with edges"
        );
    }
}

/// Lift tolerance for this model: relative to the bounding diagonal with an
/// absolute floor, so the same threshold works for a millimetre part and a
/// metre part.
fn lift_tolerance(model: &BRepModel) -> f64 {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for (_, v) in model.vertices.iter() {
        for k in 0..3 {
            if v.position[k] < min[k] {
                min[k] = v.position[k];
            }
            if v.position[k] > max[k] {
                max[k] = v.position[k];
            }
        }
    }
    if !min[0].is_finite() || !max[0].is_finite() {
        return LIFT_ABS_TOL;
    }
    let diag =
        ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2)).sqrt();
    (diag * LIFT_REL_TOL).max(LIFT_ABS_TOL)
}

/// Build the two seam pcurves for a periodic-u surface: the iso-`u` lines at
/// `u = u_min` and `u = u_max`, each spanning the full `v` range in the
/// direction the edge runs (start vertex → end vertex).
///
/// The seam edge's 3D curve runs from the surface's `S(u_*, v_start)` to
/// `S(u_*, v_end)`; for the loft lateral the seam iso-curve runs `v: 0 → 1`
/// (it is `iso_curve_u(0.0)`). We orient both pcurves the same way as the 3D
/// curve by checking which `v` endpoint the 3D start matches.
fn build_seam_pcurves(
    surface: &dyn Surface,
    curve: &dyn geometry_engine::primitives::curve::Curve,
    (t0, t1): (f64, f64),
    lift_tol: f64,
) -> Option<(Pcurve2d, Pcurve2d)> {
    let ((u_min, u_max), _) = surface.parameter_bounds();
    if !(u_max > u_min) || !u_min.is_finite() || !u_max.is_finite() {
        return None;
    }

    // The seam pcurves run along iso-`u` at both ends of the period, from the
    // `v` of the edge's START to the `v` of its END -- the edge's own stretch.
    // (Taking the surface's whole `v` range assumed every seam spans its
    // surface: a boolean's drilled wall is a BAND whose seam is a piece of the
    // drill's seam line, and a cylinder without height limits has an infinite
    // range -- the pcurves failed, the seam was written bare, and a reader put
    // both its uses on one side of the seam: a band of negative area, an
    // invalid part, 2026-12-10.)
    let start_3d = curve.point_at(t0).ok()?;
    let end_3d = curve.point_at(t1).ok()?;
    let tol = Tolerance::default();
    let (_, v_a) = surface.closest_point(&start_3d, tol).ok()?;
    let (_, v_b) = surface.closest_point(&end_3d, tol).ok()?;
    if !(v_a.is_finite() && v_b.is_finite()) || (v_b - v_a).abs() <= f64::EPSILON {
        return None;
    }

    let low = Pcurve2d::Line {
        start: Point2::new(u_min, v_a),
        end: Point2::new(u_min, v_b),
    };
    let high = Pcurve2d::Line {
        start: Point2::new(u_max, v_a),
        end: Point2::new(u_max, v_b),
    };

    // Validate both branches by lifting back to 3D against the seam curve.
    // Because the seam is geometrically identical at u_min and u_max, both
    // must lift onto the SAME 3D curve.
    if !pcurve_lifts_ok(surface, curve, (t0, t1), &low, lift_tol) {
        return None;
    }
    if !pcurve_lifts_ok(surface, curve, (t0, t1), &high, lift_tol) {
        return None;
    }
    Some((low, high))
}

/// Build a single pcurve for a non-seam edge on a parametric surface.
///
/// First tries the analytic iso-`u`/iso-`v` line (a ring edge whose
/// endpoints share a `u` or `v` coordinate after projection); otherwise
/// falls back to a projected `(u, v)` polyline. Returns `None` if the result
/// cannot be lifted back onto the surface within tolerance.
fn build_surface_pcurve(
    surface: &dyn Surface,
    curve: &dyn geometry_engine::primitives::curve::Curve,
    (t0, t1): (f64, f64),
    tol: Tolerance,
    lift_tol: f64,
    is_closed_ring: bool,
) -> Option<Pcurve2d> {
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();

    // ── Closed iso-`v` ring on a u-periodic surface ──
    // The ring wraps the surface once, so its pcurve is the FULL-`u`-span
    // iso-`v` line `u: u_min → u_max` (or reversed) at the ring's constant
    // `v`. The `v` is found by projecting an INTERIOR sample (not the seam
    // endpoints, which inverse-project ambiguously to both u=u_min and
    // u=u_max). Orientation follows the edge: compare the projected `u` just
    // after `t0` against just before `t1`.
    if is_closed_ring && surface.is_periodic_u() {
        let p_mid = curve.point_at((t0 + t1) * 0.5).ok()?;
        let (_, v_ring) = surface.closest_point(&p_mid, tol).ok()?;

        // Direction: sample near the start and near the end (away from the
        // seam) and see whether u ascends or descends along the edge.
        let p_lo = curve.point_at(t0 + (t1 - t0) * 0.1).ok()?;
        let p_hi = curve.point_at(t0 + (t1 - t0) * 0.9).ok()?;
        let (u_lo, _) = surface.closest_point(&p_lo, tol).ok()?;
        let (u_hi, _) = surface.closest_point(&p_hi, tol).ok()?;
        let ascending = u_hi >= u_lo;

        let (u_a, u_b) = if ascending {
            (u_min, u_max)
        } else {
            (u_max, u_min)
        };
        let candidate = Pcurve2d::Line {
            start: Point2::new(u_a, v_ring),
            end: Point2::new(u_b, v_ring),
        };
        return if pcurve_lifts_ok(surface, curve, (t0, t1), &candidate, lift_tol) {
            Some(candidate)
        } else {
            None
        };
    }

    // ── General (open) edge ── project a dense sample set to (u, v).
    let mut uv: Vec<Point2> = Vec::with_capacity(PROJECTION_SAMPLES + 1);
    for i in 0..=PROJECTION_SAMPLES {
        let t = t0 + (t1 - t0) * (i as f64) / (PROJECTION_SAMPLES as f64);
        let p = curve.point_at(t).ok()?;
        let (u, v) = surface.closest_point(&p, tol).ok()?;
        uv.push(Point2::new(u, v));
    }

    // Try the analytic iso-line: if every projected u (or every v) is constant
    // to a tight fraction of the parameter span, the pcurve IS that iso-line.
    let u_span = (u_max - u_min).abs().max(1e-12);
    let v_span = (v_max - v_min).abs().max(1e-12);
    let iso_tol = 1e-4;

    let u_const = uv.iter().all(|p| (p.x - uv[0].x).abs() <= iso_tol * u_span);
    let v_const = uv.iter().all(|p| (p.y - uv[0].y).abs() <= iso_tol * v_span);

    let candidate = if v_const && !u_const {
        // iso-v edge: a straight v=const line from first u to last u.
        Pcurve2d::Line {
            start: Point2::new(uv[0].x, uv[0].y),
            end: Point2::new(uv[uv.len() - 1].x, uv[0].y),
        }
    } else if u_const && !v_const {
        Pcurve2d::Line {
            start: Point2::new(uv[0].x, uv[0].y),
            end: Point2::new(uv[0].x, uv[uv.len() - 1].y),
        }
    } else {
        Pcurve2d::Polyline { points: uv }
    };

    if pcurve_lifts_ok(surface, curve, (t0, t1), &candidate, lift_tol) {
        Some(candidate)
    } else {
        None
    }
}

/// Check that evaluating `pcurve` and lifting through `surface` stays within
/// `lift_tol` of the edge's 3D `curve` over the edge's stretch `[t0, t1]`.
fn pcurve_lifts_ok(
    surface: &dyn Surface,
    curve: &dyn geometry_engine::primitives::curve::Curve,
    (t0, t1): (f64, f64),
    pcurve: &Pcurve2d,
    lift_tol: f64,
) -> bool {
    // A pcurve continuous across a seam runs past the surface's parameter
    // box by whole periods; evaluate it folded back into the box.
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let fold = |x: f64, lo: f64, hi: f64, periodic: bool| -> f64 {
        let p = hi - lo;
        if periodic && p.is_finite() && p > 0.0 {
            x - ((x - lo) / p).floor() * p
        } else {
            x
        }
    };
    const CHECKS: usize = 12;
    for i in 0..=CHECKS {
        let s = i as f64 / CHECKS as f64;
        let uv = eval_pcurve(pcurve, s);
        let (u, v) = (
            fold(uv.x, u_min, u_max, surface.is_periodic_u()),
            fold(uv.y, v_min, v_max, surface.is_periodic_v()),
        );
        let Ok(on_surf) = surface.point_at(u, v) else {
            return false;
        };
        let t = t0 + (t1 - t0) * s;
        let Ok(on_curve) = curve.point_at(t) else {
            return false;
        };
        if on_surf.distance(&on_curve) > lift_tol {
            return false;
        }
    }
    true
}

/// Evaluate a pcurve at normalised `s ∈ [0, 1]`.
fn eval_pcurve(pcurve: &Pcurve2d, s: f64) -> Point2 {
    match pcurve {
        Pcurve2d::Line { start, end } => {
            let s = s.clamp(0.0, 1.0);
            Point2::new(
                start.x + s * (end.x - start.x),
                start.y + s * (end.y - start.y),
            )
        }
        Pcurve2d::Polyline { points } => {
            if points.is_empty() {
                return Point2::new(0.0, 0.0);
            }
            if points.len() == 1 {
                return points[0];
            }
            let s = s.clamp(0.0, 1.0);
            let seg = s * (points.len() - 1) as f64;
            let i = (seg.floor() as usize).min(points.len() - 2);
            let f = seg - i as f64;
            let a = points[i];
            let b = points[i + 1];
            Point2::new(a.x + f * (b.x - a.x), a.y + f * (b.y - a.y))
        }
    }
}
