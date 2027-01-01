//! Constrained Delaunay Triangulation (CDT) for curved B-Rep faces.
//!
//! Curved-surface tessellation runs on the same `cdt::triangulate_contours`
//! pipeline the planar path uses. Each face's trim loops are projected
//! from 3D into the surface's UV parameter space via
//! `surface.closest_point`, interior Steiner points are sprinkled on a
//! curvature-driven grid, the polygon + Steiner set is handed to the
//! CDT crate as constraint segments, and the resulting 2D triangulation
//! is iteratively refined (Ruppert-style: chord/normal violations,
//! skinny triangles, and boundary encroachment). The returned 2D
//! triangles are then lifted back to 3D through `surface.point_at` —
//! except for boundary vertices, which must come from
//! `EdgeSampleCache` so adjacent faces sharing an edge end up
//! bit-identical at the seam.
//!
//! Historical: CDT-α (commit `14bb061`) migrated the curved path off a
//! legacy quadtree (`tessellate_curved_adaptive`) keeping the quadtree
//! as a fallback. CDT-β.1 (`064762a`) added Ruppert refinement. CDT-β.2
//! retired the legacy quadtree entirely once the test corpus showed
//! zero fallback firings; an `Err` from this module now produces an
//! empty per-face mesh and a `tracing::warn!`, and the caller
//! (`tessellate_shell`) proceeds with the rest of the shell.
//!
//! See `plans/federated-soaring-nebula.md` for the design walk-through.
//!
//! ## Failure model
//!
//! Every failure produces `Err(CurvedCdtError::…)`. Post-β.2 the
//! caller logs a `tracing::warn!` and leaves the per-face mesh empty;
//! shell-level emission continues unaffected. This module never
//! panics on bad input.
//!
//! Indexed access into projected boundary arrays and CDT-output
//! triangle index triples is the canonical idiom — bounds are
//! guaranteed by the polygon lengths established up-front. Matches
//! the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::edge_cache::{BoundaryClashKind, EdgeSampleCache};
use super::surface::polygon_signed_area_uv;
use super::trim_index::TrimIndex;
use super::{MeshVertex, TessellationParams, TriangleMesh};
use crate::math::spacing::SpacedPoints;
use crate::math::{MathResult, Point3, Tolerance, Vector3};
use crate::primitives::development::Development;
use crate::primitives::face::Face;
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::surface::Surface;
use crate::primitives::surface::SurfacePoint;
use crate::primitives::topology_builder::BRepModel;
use rustc_hash::FxHashMap;

/// Failure modes for `tessellate_curved_cdt`.
///
/// Post-CDT-β.2: every variant is logged via `tracing::warn!` at the
/// call site and produces an empty per-face mesh; shell-level
/// emission continues. This module never panics on degenerate input.
#[derive(Debug)]
pub(crate) enum CurvedCdtError {
    /// Outer loop sampled to fewer than 3 points, or every sample
    /// projected to the same UV; equivalent to a zero-area polygon.
    DegenerateLoop,
    /// `surface.closest_point` returned `Err` on a boundary sample;
    /// the UV projection of the loop is incomplete. Also surfaced
    /// from Step 5 mesh emission when `surface.point_at` fails on
    /// an interior Steiner / refinement vertex.
    ProjectionFailed,
    /// Polygon-level validity check failed: outer self-intersects,
    /// inner bbox not contained in outer bbox, or signed area zero
    /// after unwrap.
    PolygonInvalid,
    /// The triangulator rejected the point set itself (a coordinate it
    /// cannot represent, e.g. non-finite or beyond its exact-predicate
    /// range), or every point was collinear so no triangle exists.
    CdtFailed(spade::InsertionError),
    /// Two boundary segments of the projected trim cross each other. A
    /// crossing outline has no well-defined inside, and meshing it would
    /// need a new vertex at the crossing that the neighbouring face does
    /// not have (a crack in the solid's mesh). Refused, never meshed. A
    /// crossing is almost always a projection fault (a boundary sample
    /// put on the wrong branch of the surface), not real geometry.
    OutlineCrossesItself {
        /// Boundary segments that could not be inserted.
        conflicts: usize,
    },
    /// Two boundary segments of the projected trim run over each other
    /// along a length (a loop doubling back over its own samples). Like a
    /// crossing this has no well-defined inside and is a projection fault --
    /// typically an edge unwrapped one period off, its gap closed by a
    /// segment lying over other samples. Meshing it would leave one long
    /// mesh edge where the neighbouring face has many: refused.
    OutlineOverlapsItself {
        /// Boundary segments another segment runs along.
        segments: usize,
    },
    /// A hole crosses the branch cut of the unrolled chart and the outer
    /// loop could not be re-cut around it, so no single-branch polygon set
    /// exists for this face. The outer loop of a full-wrap lateral carries
    /// its parametric seam as a REAL edge walked once at each end of the
    /// period, which pins the chart's branch; a hole straddling that branch
    /// overhangs the outer bbox by the same amount whichever whole period
    /// [`run_boundary_projection`] shifts it onto. Distinct from
    /// `PolygonInvalid` so the trace names the geometry rather than the
    /// symptom: the hole is real, the chart cannot express it.
    SeamStraddlingHole,
    /// The triangulator panicked internally. It reports every known bad
    /// input as a value (crossings, unrepresentable points), so this is a
    /// backstop: caught via `catch_unwind` so a third-party assert can never
    /// abort the whole tessellation pass.
    CdtPanicked,
}

impl std::fmt::Display for CurvedCdtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CurvedCdtError::DegenerateLoop => write!(f, "degenerate loop in curved CDT input"),
            CurvedCdtError::ProjectionFailed => {
                write!(f, "closest_point failed on a boundary sample")
            }
            CurvedCdtError::PolygonInvalid => write!(f, "projected polygon is invalid"),
            CurvedCdtError::CdtFailed(e) => write!(f, "triangulator rejected input: {:?}", e),
            CurvedCdtError::OutlineOverlapsItself { segments } => write!(
                f,
                "the projected outline overlaps itself ({segments} boundary                  segment(s) run along another)"
            ),
            CurvedCdtError::OutlineCrossesItself { conflicts } => write!(
                f,
                "the projected outline crosses itself ({conflicts} boundary \
                 segment(s) cross another)"
            ),
            CurvedCdtError::SeamStraddlingHole => write!(
                f,
                "an inner loop crosses the chart's branch cut and the outer \
                 loop could not be re-cut around it"
            ),
            CurvedCdtError::CdtPanicked => {
                write!(f, "triangulator panicked internally on degenerate input")
            }
        }
    }
}

/// Parallel arrays describing one projected loop: cached 3D samples
/// (verbatim from `EdgeSampleCache::get_or_compute`) and their UV
/// inverses (with periodicity-unwrap applied so the polygon is a
/// continuous trace in parameter space).
///
/// `points_3d.len() == points_uv.len()` is an invariant maintained
/// by `project_loop_to_uv`; downstream consumers index both arrays
/// with the same `i`.
#[derive(Debug, Clone)]
pub(crate) struct ProjectedLoop {
    /// Cached 3D positions, in the order the loop was walked.
    pub(crate) points_3d: Vec<Point3>,
    /// UV inverses, parallel to `points_3d`.
    pub(crate) points_uv: Vec<(f64, f64)>,
    /// Loop classification — interior-vs-exterior membership is
    /// resolved downstream by indexing into outer/inner ranges, so
    /// the discriminant is preserved here for debug-trace / future
    /// consumers but not read on the happy path.
    #[allow(dead_code)]
    loop_type: LoopType,
}

/// Bounding box in UV (u_min, u_max, v_min, v_max).
type UvBBox = (f64, f64, f64, f64);

/// U-period of a surface **as the curved-CDT loop unwrap needs it**.
///
/// `surface.period_u()` reports a period only when the surface advertises
/// itself as closed/periodic in U (`is_closed_u()` = first control row ==
/// last). That signal is SILENT for a genuinely periodic NURBS built with a
/// WRAPPED control net (`skin_surface_periodic_u`): the first and last control
/// rows differ even though `S(u_min, v) == S(u_max, v)` for every `v` (a smooth
/// closed seam). Without a period the seam-crossing trim loop's UV samples jump
/// the full domain at the seam, the polygon folds, and the face tessellates with
/// a crack along the seam — the exact boundary-edge leak a seam-straddling pocket
/// on a lofted barrel produces (#17 watertight). This mirrors the arrangement's
/// `effective_period_u`: take the advertised period, else probe geometrically.
/// Confined to this module so the surface's globally-reported periodicity (and
/// therefore every other tessellation/routing decision) is unchanged.
fn effective_period_u_tess(surface: &dyn Surface) -> Option<f64> {
    if let Some(p) = surface.period_u() {
        return Some(p);
    }
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    if seam_closes_in_u_tess(surface, u_min, u_max, v_min, v_max) {
        Some(u_max - u_min)
    } else {
        None
    }
}

/// V-axis analogue of [`effective_period_u_tess`].
fn effective_period_v_tess(surface: &dyn Surface) -> Option<f64> {
    if let Some(p) = surface.period_v() {
        return Some(p);
    }
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    if seam_closes_in_v_tess(surface, u_min, u_max, v_min, v_max) {
        Some(v_max - v_min)
    } else {
        None
    }
}

/// Geometric closure probe: `true` when `S(u_min, v) == S(u_max, v)` across a
/// short `v` sweep, i.e. the surface seams onto itself in U.
fn seam_closes_in_u_tess(
    surface: &dyn Surface,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
) -> bool {
    if !(u_max > u_min) {
        return false;
    }
    const SAMPLES: usize = 5;
    const SEAM_TOL: f64 = 1e-7;
    for k in 0..=SAMPLES {
        let t = k as f64 / SAMPLES as f64;
        let v = v_min + (v_max - v_min) * t;
        let (a, b) = match (surface.point_at(u_min, v), surface.point_at(u_max, v)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => return false,
        };
        if (a - b).magnitude() > SEAM_TOL {
            return false;
        }
    }
    true
}

/// V-axis analogue of [`seam_closes_in_u_tess`].
fn seam_closes_in_v_tess(
    surface: &dyn Surface,
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
) -> bool {
    if !(v_max > v_min) {
        return false;
    }
    const SAMPLES: usize = 5;
    const SEAM_TOL: f64 = 1e-7;
    for k in 0..=SAMPLES {
        let t = k as f64 / SAMPLES as f64;
        let u = u_min + (u_max - u_min) * t;
        let (a, b) = match (surface.point_at(u, v_min), surface.point_at(u, v_max)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => return false,
        };
        if (a - b).magnitude() > SEAM_TOL {
            return false;
        }
    }
    true
}

/// Walk one B-Rep loop, fetch cached 3D samples per edge in canonical
/// curve-forward order honoring `loop.orientations`, project each 3D
/// sample to UV via `surface.closest_point`, and apply periodicity-
/// unwrap against the previous sample.
///
/// **Shared-edge coherence contract.** The 3D positions returned here
/// are taken **verbatim** from `EdgeSampleCache::get_or_compute` — no
/// re-evaluation through `surface.point_at`. This guarantees that
/// adjacent faces sharing the same B-Rep edge see exactly the same
/// 3D points at the seam, which is the precondition
/// `weld_mesh_watertight_range` relies on (it compares with bit-exact
/// equality after a tolerance filter).
///
/// Drop-last convention matches `surface::sample_loop_3d_polygon` and
/// the planar path: each edge contributes `n` of its `n + 1` cache
/// samples; the omitted endpoint is supplied by the next edge's
/// first sample (or, for the loop's final edge, by the first edge's
/// first sample — i.e. the polygon closes implicitly).
///
/// Returns `Err(ProjectionFailed)` if any sample's `closest_point`
/// fails.
pub(crate) fn project_loop_to_uv(
    loop_data: &Loop,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
) -> Result<ProjectedLoop, CurvedCdtError> {
    let u_period = effective_period_u_tess(surface);
    let v_period = effective_period_v_tess(surface);

    let mut points_3d: Vec<Point3> = Vec::new();
    let mut points_uv: Vec<(f64, f64)> = Vec::new();
    let mut last_uv: Option<(f64, f64)> = None;
    // Each sample's edge tolerance: how far it may lie off the surface.
    let mut points_tol: Vec<f64> = Vec::new();

    for (i, &edge_id) in loop_data.edges.iter().enumerate() {
        let forward = loop_data.orientations.get(i).copied().unwrap_or(true);
        let samples = cache.get_or_compute(edge_id, model);
        let edge_tol = model.edges.get(edge_id).map_or(0.0, |e| e.tolerance);
        let n = samples.len();
        if n < 2 {
            // Degenerate or unfetchable edge; skip but keep walking.
            // The drop-last convention means a skipped edge does not
            // create a hole as long as the *next* edge contributes a
            // sample that lands on the shared vertex.
            continue;
        }

        // `slice` enumerates the samples to emit in the order required
        // by the loop's edge orientation. Forward emits samples[0..n-1];
        // reversed emits samples[n-1..1] (down to but not including
        // index 0). The omitted endpoint in both cases is shared with
        // the next edge's first sample.
        let emit_indices: Vec<usize> = if forward {
            (0..n - 1).collect()
        } else {
            (1..n).rev().collect()
        };

        for idx in emit_indices {
            let p_3d = samples[idx];
            // #70 — straight-spine cylindrical fillets invert their chart
            // in closed form. The trait's iterative `closest_point` is
            // seeded at (0.5, 0.5) with a damped 20-iteration budget and
            // is unreliable near the domain corners a crossing-notched
            // trim loop must hit exactly; the exact inversion keeps the
            // projected boundary consistent with the cached 3D stream.
            let analytic = surface
                .as_any()
                .downcast_ref::<crate::primitives::fillet_surfaces::CylindricalFillet>()
                .and_then(|cf| cf.closest_point_analytic(&p_3d));
            let (mut u, mut v) = match analytic {
                Some(uv) => uv,
                None => march_footpoint(surface, &p_3d, last_uv, u_period, v_period)?,
            };

            // Periodicity unwrap against the previous sample. Mirrors
            // `project_loop_uv_unwrapped` in `tessellation::surface`,
            // but driven off the cached 3D stream rather than
            // `curve.point_at(t)` re-evaluations so the resulting
            // boundary 3D ↔ UV map is consistent with the cache.
            if let Some((prev_u, prev_v)) = last_uv {
                if let Some(period) = u_period {
                    let half = period * 0.5;
                    while u - prev_u > half {
                        u -= period;
                    }
                    while u - prev_u < -half {
                        u += period;
                    }
                }
                if let Some(period) = v_period {
                    let half = period * 0.5;
                    while v - prev_v > half {
                        v -= period;
                    }
                    while v - prev_v < -half {
                        v += period;
                    }
                }
            }

            points_3d.push(p_3d);
            points_tol.push(edge_tol);
            points_uv.push((u, v));
            last_uv = Some((u, v));
        }
    }

    // Samples on a pole -- where the surface collapses so that sweeping u
    // (or v) over its whole domain does not move the point -- get an
    // arbitrary footpoint parameter. Take it from the loop's neighbours.
    let ((u_lo, u_hi), (v_lo, v_hi)) = surface.parameter_bounds();
    let finite = |a: f64, b: f64| a.is_finite() && b.is_finite() && b > a;
    let collapsed = |u: f64, v: f64| -> (bool, bool) {
        let Ok(p) = surface.point_at(u, v) else {
            return (false, false);
        };
        let tol = POLE_DISTANCE_RATIO * (1.0 + p.magnitude());
        let still = |q: MathResult<Point3>| q.is_ok_and(|q| (q - p).magnitude() <= tol);
        let free_u = finite(u_lo, u_hi)
            && still(surface.point_at(u_lo, v))
            && still(surface.point_at(0.5 * (u_lo + u_hi), v))
            && still(surface.point_at(u_hi, v));
        let free_v = finite(v_lo, v_hi)
            && still(surface.point_at(u, v_lo))
            && still(surface.point_at(u, 0.5 * (v_lo + v_hi)))
            && still(surface.point_at(u, v_hi));
        (free_u, free_v)
    };
    let on_pole: Vec<bool> = points_uv
        .iter()
        .map(|&(u, v)| {
            let (fu, fv) = collapsed(u, v);
            fu || fv
        })
        .collect();
    research_missed_footpoints(
        surface,
        &points_3d,
        &mut points_uv,
        &on_pole,
        &points_tol,
        (u_period, v_period),
    );
    super::near_samples::part(surface, &points_3d, &mut points_uv);
    let flags: Vec<(bool, bool)> = points_uv.iter().map(|&(u, v)| collapsed(u, v)).collect();
    let free_u: Vec<bool> = flags.iter().map(|f| f.0).collect();
    let free_v: Vec<bool> = flags.iter().map(|f| f.1).collect();
    // A pole sample's free parameter is whatever the projection landed on,
    // and the walk above unwrapped the NEXT sample against it. On a periodic
    // surface that can carry the rest of the loop a whole period away, so
    // that it no longer closes (CADGenBench part 244: half of a drill-point
    // cone between u = pi/2 and 3 pi/2; its apex came back as u = 0, the
    // side after it was unwrapped to u + 2 pi, the outline ran along itself
    // and the half was meshed by an untrimmed grid). The samples that are
    // not on a pole are unwrapped again against each other.
    if let Some(period) = u_period {
        unwrap_past_pole_samples(&mut points_uv, &free_u, period, true);
    }
    if let Some(period) = v_period {
        unwrap_past_pole_samples(&mut points_uv, &free_v, period, false);
    }
    take_pole_parameters_from_neighbours(&mut points_uv, &free_u, true);
    take_pole_parameters_from_neighbours(&mut points_uv, &free_v, false);
    untangle_outline(surface, &points_3d, &mut points_uv, &points_tol);

    Ok(ProjectedLoop {
        points_3d,
        points_uv,
        loop_type: loop_data.loop_type,
    })
}

/// The crossing segment pairs of a closed outline, segment `i` running from
/// point `i` to point `i + 1` (wrapping). Segments sharing a point are not
/// tested. A sweep over the segments' u extents, so an outline that does
/// not cross itself costs about a sort.
fn outline_crossings(pts: &[(f64, f64)]) -> Vec<(usize, usize)> {
    let n = pts.len();
    if n < 4 {
        return Vec::new();
    }
    let seg = |i: usize| (pts[i], pts[(i + 1) % n]);
    let mut order: Vec<usize> = (0..n).collect();
    let lo = |i: usize| {
        let (a, b) = seg(i);
        a.0.min(b.0)
    };
    order.sort_by(|&a, &b| {
        lo(a)
            .partial_cmp(&lo(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let mut out = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        let (a, b) = seg(i);
        let hi_i = a.0.max(b.0);
        let (vlo, vhi) = (a.1.min(b.1), a.1.max(b.1));
        for &j in &order[k + 1..] {
            if lo(j) > hi_i {
                break;
            }
            let adjacent = (i + 1) % n == j || (j + 1) % n == i;
            if adjacent {
                continue;
            }
            let (c, d) = seg(j);
            if c.1.max(d.1) < vlo || c.1.min(d.1) > vhi {
                continue;
            }
            if side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0 {
                out.push((i.min(j), i.max(j)));
            }
        }
    }
    out
}

/// Untangle an outline that crosses itself by less than its edges'
/// tolerance. Its points' 3D positions are fixed (the shared edge samples
/// the mesh is built from); only their chart `(u, v)` -- which decides the
/// triangulation's connectivity -- may move, and only to a `(u, v)` still
/// within its edge's tolerance of its sample. For each crossing pair the one
/// endpoint that can be put back on its own segment's side of the other
/// segment with the smallest move is moved there; a crossing no such move
/// clears is left for the triangulator to refuse, as before.
///
/// CADGenBench 207: a torus face whose two fillet edges leave the top arc
/// (exactly on v = pi/2) tangentially, 1.4 um off the torus inside the
/// file's 10 um tolerance; near the tangency that wobble put a sample on the
/// far side of the arc, the outline crossed itself, and the face meshed to
/// nothing.
fn untangle_outline(
    surface: &dyn Surface,
    points_3d: &[Point3],
    points_uv: &mut [(f64, f64)],
    tolerance: &[f64],
) {
    let n = points_uv.len().min(points_3d.len());
    let first = outline_crossings(&points_uv[..n]);
    if first.is_empty() {
        return;
    }
    let allowed = |k: usize| MARCH_ACCEPT.max(1.5 * tolerance.get(k).copied().unwrap_or(0.0));
    let miss = |k: usize, uv: (f64, f64)| {
        surface
            .point_at(uv.0, uv.1)
            .map_or(f64::INFINITY, |q| (q - points_3d[k]).magnitude())
    };
    // A crossing pair of segments encloses a POCKET of the loop: the points
    // between them the short way round. The fold is a run of pocket points
    // on the wrong side; the repair lays one contiguous run of pocket points
    // on the straight chart chord between the run's two neighbours. Of the
    // runs that keep every point within tolerance and lower the crossing
    // count, the one moving the points least is taken.
    for _ in 0..(2 * first.len() + 2) {
        let crossings = outline_crossings(&points_uv[..n]);
        let Some(&(i, j)) = crossings.first() else {
            return;
        };
        let count = crossings.len();
        // Pocket: from segment j's end round to segment i's end, or from
        // segment i's end round to segment j's end -- the shorter.
        let fwd = (i + n - j) % n; // points j+1 ..= i
        let bwd = (j + n - i) % n; // points i+1 ..= j
        let (start, len) = if fwd <= bwd {
            ((j + 1) % n, fwd)
        } else {
            ((i + 1) % n, bwd)
        };
        if len == 0 || len > MAX_UNTANGLE_POCKET {
            return;
        }
        let idx = |m: usize| (start + m) % n;
        let mut best: Option<(f64, Vec<(usize, (f64, f64))>)> = None;
        for a in 0..len {
            for b in a..len {
                // Replace pocket points a..=b by the chord between their
                // neighbours (indices a-1 and b+1 round the loop).
                let before = points_uv[(idx(a) + n - 1) % n];
                let after = points_uv[(idx(b) + 1) % n];
                let m = b - a + 1;
                let mut moves = Vec::with_capacity(m);
                let mut moved = 0.0;
                let mut ok = true;
                for r in 0..m {
                    let t = (r + 1) as f64 / (m + 1) as f64;
                    let k = idx(a + r);
                    let target = (
                        before.0 + (after.0 - before.0) * t,
                        before.1 + (after.1 - before.1) * t,
                    );
                    if miss(k, target) > allowed(k) {
                        ok = false;
                        break;
                    }
                    moved += (target.0 - points_uv[k].0).hypot(target.1 - points_uv[k].1);
                    moves.push((k, target));
                }
                if !ok || best.as_ref().is_some_and(|(bm, _)| moved >= *bm) {
                    continue;
                }
                let saved: Vec<(usize, (f64, f64))> =
                    moves.iter().map(|&(k, _)| (k, points_uv[k])).collect();
                for &(k, t) in &moves {
                    points_uv[k] = t;
                }
                let after_count = outline_crossings(&points_uv[..n]).len();
                for &(k, p) in &saved {
                    points_uv[k] = p;
                }
                if after_count < count {
                    best = Some((moved, moves));
                }
            }
        }
        let Some((_, moves)) = best else {
            return; // no run within tolerance clears it
        };
        for (k, t) in moves {
            points_uv[k] = t;
        }
    }
}

/// Most points a fold's pocket may hold for [`untangle_outline`] to lay a run
/// of them straight: a tolerance-level wobble at a tangency spans a few
/// samples; a longer pocket is a real projection fault and stays refused.
const MAX_UNTANGLE_POCKET: usize = 32;

/// A boundary sample whose footpoint MISSES it -- farther from it than
/// [`MARCH_ACCEPT`] -- is searched for again from its nearest loop
/// neighbours not on a pole, keeping whichever footpoint lands closest. The
/// search cannot tell which way to leave a pole, so a sample next to one can
/// stall on it; and near a pole the pole test cannot see (CADGenBench 122: a
/// patch whose collapsed row lies 2.6e-6 outside its v domain, so sweeping u
/// at v_min still moves the point) the sample next to the corner landed at
/// u = 1.35 on that row, 0.05 mm from where it is, the outline crossed
/// itself, and the face meshed to nothing. A footpoint found from a seed is
/// unwrapped to the seed's period branch, so a periodic face's outline stays
/// continuous. A sample genuinely on a pole is left to
/// [`take_pole_parameters_from_neighbours`].
///
/// The outline's `(u, v)` are UNWRAPPED past a periodic seam, so both the
/// residual and the seeds are taken in the surface's own domain
/// ([`into_domain`]): a NURBS evaluator clamps a parameter outside it.
/// Measured at its unwrapped parameter, a sample sitting on its footpoint
/// just past the seam read as a miss, was searched again from neighbours
/// clamped the same way, and landed on the domain's corner (CADGenBench
/// part 246, faces 609 and 611: NURBS cones closed in v; their outlines ran
/// back along themselves and both faces meshed to nothing, 246 open mesh
/// edges on their neighbours).
fn research_missed_footpoints(
    surface: &dyn Surface,
    points_3d: &[Point3],
    points_uv: &mut [(f64, f64)],
    on_pole: &[bool],
    tolerance: &[f64],
    (u_period, v_period): (Option<f64>, Option<f64>),
) {
    let n_pts = points_uv.len().min(points_3d.len()).min(on_pole.len());
    let periods = (u_period, v_period);
    let residual = |i: usize, uv: (f64, f64)| -> f64 {
        let (u, v) = into_domain(surface, uv, periods);
        surface
            .point_at(u, v)
            .map_or(f64::INFINITY, |q| (q - points_3d[i]).magnitude())
    };
    let unwrap_to = |x: f64, seed: f64, period: Option<f64>| match period {
        Some(t) if t > 0.0 => x - ((x - seed) / t).round() * t,
        _ => x,
    };
    for i in 0..n_pts {
        let here = residual(i, points_uv[i]);
        let accept = if on_pole[i] {
            // On the pole: genuinely there unless it misses by more than this.
            POLE_DISTANCE_RATIO * (1.0 + points_3d[i].magnitude()) * 1e3
        } else {
            // Off it: a footpoint may lie as far from its sample as the
            // sample's edge is allowed to lie off the surface (its
            // tolerance, raised where import repaired a gap). Re-searching
            // within that cannot help: CADGenBench 208 (file tolerance 5 um)
            // has ~30,000 samples 1e-4..3e-2 mm off, all fine, and searching
            // them all again doubled the import.
            MARCH_ACCEPT.max(1.5 * tolerance.get(i).copied().unwrap_or(0.0))
        };
        if here <= accept {
            continue;
        }
        let neighbour = |step: isize| -> Option<(f64, f64)> {
            (1..n_pts as isize).find_map(|k| {
                let j = (i as isize + step * k).rem_euclid(n_pts as isize) as usize;
                (!on_pole[j]).then(|| points_uv[j])
            })
        };
        let mut best = (here, points_uv[i]);
        for seed in [neighbour(-1), neighbour(1)].into_iter().flatten() {
            if let Ok((u, v)) = surface.closest_point_near(
                &points_3d[i],
                into_domain(surface, seed, periods),
                Tolerance::default(),
            ) {
                let uv = (
                    unwrap_to(u, seed.0, u_period),
                    unwrap_to(v, seed.1, v_period),
                );
                let r = residual(i, uv);
                if r < best.0 {
                    best = (r, uv);
                }
            }
        }
        points_uv[i] = best.1;
    }
}

/// `(u, v)` folded into the surface's own parameter domain along each
/// periodic direction (`periods`, as the outline was unwrapped with): the
/// same point, at the parameter the surface's evaluator and local solver
/// are defined on. An analytic surface reads any angle alike; a NURBS one
/// clamps a parameter outside its knot domain to the domain's edge.
fn into_domain(
    surface: &dyn Surface,
    (u, v): (f64, f64),
    (u_period, v_period): (Option<f64>, Option<f64>),
) -> (f64, f64) {
    let ((u_lo, _), (v_lo, _)) = surface.parameter_bounds();
    let fold = |x: f64, lo: f64, period: Option<f64>| match period {
        Some(t) if t > 0.0 && lo.is_finite() => lo + (x - lo).rem_euclid(t),
        _ => x,
    };
    (fold(u, u_lo, u_period), fold(v, v_lo, v_period))
}

/// A boundary sample is ON A POLE in u when sweeping u over its whole domain
/// moves the point less than this fraction of its distance from the origin
/// (plus one, so the bound is absolute near the origin).
const POLE_DISTANCE_RATIO: f64 = 1e-9;

/// Unwrap a periodic coordinate of a loop's samples again, each against the
/// last sample before it that is NOT on a pole (`free[i]`: the coordinate
/// does not move the point there, so its value there is arbitrary). Does
/// nothing unless some sample is free and some is not. `along_u` picks the
/// coordinate.
///
/// Across a pole the step is not just unanchored but undetermined: the two
/// sides of a cone sector meet at the apex any angle apart, and "the nearer
/// way round" is the wrong way for every sector wider than half a turn (and
/// a coin toss at exactly half). What decides it is that the loop CLOSES:
/// if, unwrapped the nearer way, the last sample is a whole number of
/// periods from the first, the samples after the first pole run are moved by
/// that many periods.
pub(crate) fn unwrap_past_pole_samples(
    uv: &mut [(f64, f64)],
    free: &[bool],
    period: f64,
    along_u: bool,
) {
    let n = uv.len().min(free.len());
    if n < 3 || !(period > 0.0) || !free.iter().take(n).any(|&f| f) {
        return;
    }
    let Some(start) = (0..n).find(|&i| !free[i]) else {
        return;
    };
    let get = |p: (f64, f64)| if along_u { p.0 } else { p.1 };
    let mut previous = get(uv[start]);
    let half = 0.5 * period;
    for k in 1..n {
        let i = (start + k) % n;
        if free[i] {
            continue;
        }
        let mut value = get(uv[i]);
        while value - previous > half {
            value -= period;
        }
        while value - previous < -half {
            value += period;
        }
        if along_u {
            uv[i].0 = value;
        } else {
            uv[i].1 = value;
        }
        previous = value;
    }
    // Closure: `previous` is the last fixed sample, `get(uv[start])` the first.
    let miss = ((previous - get(uv[start])) / period).round();
    if miss == 0.0 {
        return;
    }
    let mut past_a_pole = false;
    for k in 1..n {
        let i = (start + k) % n;
        if free[i] {
            past_a_pole = true;
            continue;
        }
        if past_a_pole {
            if along_u {
                uv[i].0 -= miss * period;
            } else {
                uv[i].1 -= miss * period;
            }
        }
    }
}

/// Give every run of consecutive pole samples (`free[i]`: the parameter does
/// not move the point there) the parameter of its loop neighbours: the run's
/// first sample takes the incoming neighbour's value, its last the outgoing
/// neighbour's, the ones between are spaced evenly; a lone pole sample takes
/// the mean. The loop is closed. `along_u` picks which coordinate is free.
///
/// A pole's footpoint parameter is arbitrary, so the projection returns
/// whatever the solver lands on. On CADGenBench part 104 a NURBS patch with a
/// pole along v = 1 got u = 0.0 for the sample on the pole while its
/// neighbours sat at u = 1.0 and 0.0: the outline crossed itself and the face
/// meshed to nothing.
pub(crate) fn take_pole_parameters_from_neighbours(
    uv: &mut [(f64, f64)],
    free: &[bool],
    along_u: bool,
) {
    let n = uv.len().min(free.len());
    if n < 3 || free.iter().take(n).all(|&f| f) || !free.iter().take(n).any(|&f| f) {
        return;
    }
    let get = |p: (f64, f64)| if along_u { p.0 } else { p.1 };
    // Start just after a fixed sample so a run never wraps mid-walk.
    let Some(start) = (0..n).find(|&i| !free[i]) else {
        return;
    };
    let mut k = 1;
    while k <= n {
        let i = (start + k) % n;
        if !free[i] {
            k += 1;
            continue;
        }
        let mut len = 0;
        while len < n && free[(start + k + len) % n] {
            len += 1;
        }
        let before = get(uv[(start + k - 1) % n]);
        let after = get(uv[(start + k + len) % n]);
        for m in 0..len {
            let t = if len == 1 {
                0.5
            } else {
                m as f64 / (len - 1) as f64
            };
            let value = before + (after - before) * t;
            let idx = (start + k + m) % n;
            if along_u {
                uv[idx].0 = value;
            } else {
                uv[idx].1 = value;
            }
        }
        k += len;
    }
}

/// The footpoint of a loop sample, marching from the previous one.
///
/// Consecutive samples of a loop are close on the surface (they share an edge,
/// or a vertex across an edge boundary), so the previous sample's `(u, v)` is
/// an excellent seed: the local solver converges in a few steps and stays on
/// the loop's branch. Searching the whole domain for every sample -- what this
/// replaces -- cost a grid search per point and could jump to the wrong side of
/// a fold, making an outline that crosses itself (the face then meshed to
/// nothing; the GrabCAD bench vice lost NURBS faces this way).
///
/// The marched result is checked: a sample lies ON the face, so a footpoint
/// farther from it than [`MARCH_ACCEPT`] means the march went astray, and the
/// global search decides instead (keeping whichever lands closer).
fn march_footpoint(
    surface: &dyn Surface,
    p: &Point3,
    previous: Option<(f64, f64)>,
    u_period: Option<f64>,
    v_period: Option<f64>,
) -> Result<(f64, f64), CurvedCdtError> {
    let tol = Tolerance::default();
    let miss = |uv: (f64, f64)| {
        surface
            .point_at(uv.0, uv.1)
            .map(|q| q.distance(p))
            .unwrap_or(f64::INFINITY)
    };
    let global = || {
        surface
            .closest_point(p, tol)
            .map_err(|_| CurvedCdtError::ProjectionFailed)
    };
    let Some(prev) = previous else {
        return global();
    };
    // The previous sample may be unwrapped past the period (a loop that winds
    // across a seam); seed the solver inside the chart.
    let ((u_lo, _), (v_lo, _)) = surface.parameter_bounds();
    let into_chart = |x: f64, lo: f64, period: Option<f64>| match period {
        Some(t) if t > 0.0 => lo + (x - lo).rem_euclid(t),
        _ => x,
    };
    let seed = (
        into_chart(prev.0, u_lo, u_period),
        into_chart(prev.1, v_lo, v_period),
    );
    let marched = surface
        .closest_point_near(p, seed, tol)
        .map_err(|_| CurvedCdtError::ProjectionFailed)?;
    let marched_miss = miss(marched);
    if marched_miss <= MARCH_ACCEPT {
        return Ok(marched);
    }
    let searched = global()?;
    Ok(if miss(searched) < marched_miss {
        searched
    } else {
        marched
    })
}

/// A loop sample lies on its face; a marched footpoint within this distance
/// of it (mm) is accepted without a global search. Far looser than any
/// solver residual, far tighter than a wrong branch.
const MARCH_ACCEPT: f64 = 1.0e-4;

/// A place in a chart.
pub(super) type UvPoint = (f64, f64);

/// Compute the UV bbox of a polygon. Returns `None` for empty input
/// so the caller can short-circuit with `Err(DegenerateLoop)`.
fn uv_bbox_of(polygon: &[(f64, f64)]) -> Option<UvBBox> {
    if polygon.is_empty() {
        return None;
    }
    let mut u_lo = f64::INFINITY;
    let mut u_hi = f64::NEG_INFINITY;
    let mut v_lo = f64::INFINITY;
    let mut v_hi = f64::NEG_INFINITY;
    for &(u, v) in polygon {
        if u < u_lo {
            u_lo = u;
        }
        if u > u_hi {
            u_hi = u;
        }
        if v < v_lo {
            v_lo = v;
        }
        if v > v_hi {
            v_hi = v;
        }
    }
    Some((u_lo, u_hi, v_lo, v_hi))
}

/// Validate a single projected outer/inner loop. Outer must have
/// at least 3 samples and non-zero signed area. Inner must satisfy
/// the same and additionally be contained in `outer_bbox`.
fn validate_loop(
    projected: &ProjectedLoop,
    outer_bbox: Option<UvBBox>,
) -> Result<(), CurvedCdtError> {
    if projected.points_uv.len() < 3 {
        return Err(CurvedCdtError::DegenerateLoop);
    }
    let area = polygon_signed_area_uv(&projected.points_uv);
    if area.abs() < 1e-18 {
        // Zero-area polygon: either a collapsed seam or a self-folding
        // path that the CDT crate would reject anyway. Funnel to
        // PolygonInvalid so the caller can fall through to legacy.
        return Err(CurvedCdtError::PolygonInvalid);
    }
    if let Some(outer) = outer_bbox {
        // Inner-loop bbox must sit strictly inside the outer-loop bbox.
        // The CDT crate also requires non-touching outer/inner contours
        // when the contours are simple; bbox containment is a cheap
        // first-line filter.
        let inner_bbox = match uv_bbox_of(&projected.points_uv) {
            Some(b) => b,
            None => return Err(CurvedCdtError::DegenerateLoop),
        };
        let (ou_lo, ou_hi, ov_lo, ov_hi) = outer;
        let (iu_lo, iu_hi, iv_lo, iv_hi) = inner_bbox;
        if iu_lo < ou_lo || iu_hi > ou_hi || iv_lo < ov_lo || iv_hi > ov_hi {
            return Err(CurvedCdtError::PolygonInvalid);
        }
    }
    Ok(())
}

/// Run Step 0 (boundary projection + validation) for a face.
/// Returns the outer loop's projection, every inner loop's projection,
/// and the OUTER loop's UV bbox — every inner is validated as contained
/// in it, so it is already the union.
///
/// On `Ok`, all per-loop validity checks have passed:
/// - outer has ≥ 3 samples, non-zero signed area;
/// - every inner has ≥ 3 samples, non-zero signed area, and its
///   bbox is contained in the outer's bbox.
///
/// The outer returned is not always the outer loop's own projection: a face
/// whose hole straddles the chart's branch cut comes back with the outer
/// RE-CUT at a hole-free branch (see [`reproject_at_hole_free_branch`]). The
/// bbox returned is always that of the outer returned.
pub(crate) fn run_boundary_projection(
    face: &Face,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
) -> Result<(ProjectedLoop, Vec<ProjectedLoop>, UvBBox), CurvedCdtError> {
    // --- Outer loop -----------------------------------------------------
    let outer_loop = model
        .loops
        .get(face.outer_loop)
        .ok_or(CurvedCdtError::DegenerateLoop)?;
    let outer = project_loop_to_uv(outer_loop, model, cache, surface)?;
    validate_loop(&outer, None)?;
    let outer_bbox = uv_bbox_of(&outer.points_uv).ok_or(CurvedCdtError::DegenerateLoop)?;

    match align_inner_loops(face, model, cache, surface, outer_bbox) {
        Ok(inners) => Ok((outer, inners, outer_bbox)),
        // SEAM-STRADDLING HOLE: the whole-period alignment below cannot seat a
        // hole that crosses the chart's BRANCH CUT — every integer shift leaves
        // the same overhang on one side or the other. Re-cut the branch into a
        // hole-free gap and try once more; declining leaves the original error
        // (and with it the caller's existing fallback) exactly as it was.
        Err(err) => match reproject_at_hole_free_branch(
            face, outer_loop, model, cache, surface, outer_bbox, &err,
        ) {
            Some(rebuilt) => rebuilt,
            None => Err(err),
        },
    }
}

/// Does the outer trim loop NOTCH the chart's periodic border -- i.e. does it
/// detour inward from `u_lo` / `u_hi` at a height strictly inside the band?
///
/// This is the exact signature of a seam-straddling window absorbed into a
/// cylinder lateral's OUTER loop (Task 34): the window's two half-chains sit on
/// the two periodic branches, so the projected polygon is the chart rectangle
/// with a bite taken out of EACH vertical edge, and the bite's corners are
/// boundary vertices that lie ON `u_lo` / `u_hi` at a `v` in the band interior.
///
/// Two independent signals must agree, because each alone has a false positive:
///
/// * **A vertex on the u-border at an interior height.** An untouched full-wrap
///   lateral has border vertices only where its two seam columns meet the rims,
///   i.e. at `v_lo` and `v_hi`, so it scores zero. A seam column sampled at
///   intermediate heights would score above zero without any bite, which is why
///   this is not sufficient on its own.
/// * **Less area than the bounding rectangle.** The bite removes 3.9% on the
///   Task 34 fixture. Measured false positive: a filleted block's blend band
///   (`fillet_post_boolean`, face 11) projects with a MONOTONE unwrap spanning
///   `u in [-10.933, 1.571]` -- about two periods -- so its bbox is twice the
///   band's true width and its area reads exactly half the rectangle
///   (37.699112 = 2*pi*6) with no bite anywhere. Hence the border test above.
///
/// Returns `false` (grid permitted) when the outer loop cannot be projected: an
/// unprojectable outer IS the chart failure the untrimmed-grid fallback exists
/// for, and inventing a refusal there would drop walls this kernel meshes today
/// (the #24 rotated-cylinder guard, where a dropped lateral collapses the
/// divergence-theorem volume to a third of the truth).
pub(crate) fn outer_trim_notches_the_chart_border(
    face: &Face,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
) -> bool {
    let Some(outer_loop) = model.loops.get(face.outer_loop) else {
        return false;
    };
    match project_loop_to_uv(outer_loop, model, cache, surface) {
        Ok(p) => polygon_notches_its_bbox_border(&p.points_uv),
        Err(_) => false,
    }
}

/// The pure test behind [`outer_trim_notches_the_chart_border`], so the rule can
/// be exercised without a `BRepModel`.
fn polygon_notches_its_bbox_border(polygon: &[(f64, f64)]) -> bool {
    let Some((u_lo, u_hi, v_lo, v_hi)) = uv_bbox_of(polygon) else {
        return false;
    };
    let u_span = u_hi - u_lo;
    let v_span = v_hi - v_lo;
    let rect = u_span * v_span;
    if !rect.is_finite() || rect <= 0.0 {
        // A degenerate chart carries no statement either way; leave the
        // caller's existing behaviour alone rather than inventing a verdict.
        return false;
    }
    // Signal 1: the polygon encloses less than its bounding rectangle. The
    // relative tolerance is generous by six orders of magnitude for the
    // intended false case -- an untouched full-wrap lateral's rims sit at
    // exactly `v_lo` / `v_hi` and its seam columns at exactly `u_lo` / `u_hi`,
    // so the shoelace sum reproduces the rectangle to float noise.
    if polygon_signed_area_uv(polygon).abs() >= rect * (1.0 - 1e-6) {
        return false;
    }
    // Signal 2: some vertex sits ON a vertical border at a height strictly
    // inside the band -- the bite's corner.
    let eps_u = u_span * 1e-6;
    let eps_v = v_span * 1e-6;
    polygon.iter().any(|&(u, v)| {
        ((u - u_lo).abs() < eps_u || (u - u_hi).abs() < eps_u)
            && v > v_lo + eps_v
            && v < v_hi - eps_v
    })
}

/// Project, chart-align and validate every inner loop of `face` against an
/// outer loop whose UV bbox is `outer_bbox`.
///
/// Split out of [`run_boundary_projection`] verbatim so the same walk can be
/// re-run against a re-cut outer chart without duplicating the alignment rule.
fn align_inner_loops(
    face: &Face,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
    outer_bbox: UvBBox,
) -> Result<Vec<ProjectedLoop>, CurvedCdtError> {
    let mut inners: Vec<ProjectedLoop> = Vec::with_capacity(face.inner_loops.len());
    for &inner_id in &face.inner_loops {
        let inner_loop = match model.loops.get(inner_id) {
            Some(l) => l,
            None => continue,
        };
        let mut inner = project_loop_to_uv(inner_loop, model, cache, surface)?;
        // PERIODIC CHART ALIGNMENT (#35 Slices 2-3, hole-carrying laterals):
        // each loop unwraps independently, so on a periodic surface the
        // outer may span e.g. u ∈ [−2π, 0] (walked in the −u direction)
        // while an interior hole's principal projection lands in [0, 2π] —
        // a whole-period offset that fails bbox containment and forfeited
        // the face to the untrimmed-grid fallback (bore covered, hundreds
        // of open mesh edges). Shifting the hole by an integer number of
        // periods maps to the SAME 3D points (boundary 3D comes from the
        // cached samples by index, untouched); only the chart coordinates
        // move, which is exactly what the CDT needs. Align each inner's
        // bbox centre to the outer's by whole periods before validating.
        for (period_opt, pick) in [
            (effective_period_u_tess(surface), 0usize),
            (effective_period_v_tess(surface), 1usize),
        ] {
            let Some(period) = period_opt else { continue };
            if inner.points_uv.is_empty() {
                continue;
            }
            let (o_lo, o_hi, ov_lo, ov_hi) = outer_bbox;
            let (outer_c, i_c) = if pick == 0 {
                let i_c =
                    inner.points_uv.iter().map(|p| p.0).sum::<f64>() / inner.points_uv.len() as f64;
                (0.5 * (o_lo + o_hi), i_c)
            } else {
                let i_c =
                    inner.points_uv.iter().map(|p| p.1).sum::<f64>() / inner.points_uv.len() as f64;
                (0.5 * (ov_lo + ov_hi), i_c)
            };
            let k = ((outer_c - i_c) / period).round();
            if k != 0.0 {
                for p in &mut inner.points_uv {
                    if pick == 0 {
                        p.0 += k * period;
                    } else {
                        p.1 += k * period;
                    }
                }
            }
        }
        validate_loop(&inner, Some(outer_bbox))?;
        inners.push(inner);
    }

    Ok(inners)
}

/// Fractional part of `u - delta` on the circle of circumference `period`.
#[inline]
fn branch_phase(u: f64, delta: f64, period: f64) -> f64 {
    (u - delta).rem_euclid(period)
}

/// Shortest signed step `d` on a circle of circumference `period`.
///
/// Closed-form via `rem_euclid`, like [`branch_phase`] above: a subtract-in-a-
/// loop form is O(|d| / period) on a wild input and does not terminate at all
/// for a non-positive period. `period <= 0` is not reachable from the re-cut
/// (which declines such a surface before calling this), so it is answered here
/// as the identity rather than by a second refusal channel.
#[inline]
fn wrapped_delta(d: f64, period: f64) -> f64 {
    if period <= 0.0 || !period.is_finite() || !d.is_finite() {
        return d;
    }
    let half = 0.5 * period;
    let wrapped = (d + half).rem_euclid(period) - half;
    // `rem_euclid` maps exactly `-half` and `+half` to `-half`; keep the sign of
    // the input there so a half-period step is not silently flipped.
    if wrapped == -half && d > 0.0 {
        half
    } else {
        wrapped
    }
}

/// Second chance for a face whose inner-loop validation failed: re-cut the
/// unrolled chart's branch so no hole crosses it, then re-run the alignment.
///
/// **Why the whole-period alignment above cannot do this.** A full-wrap lateral
/// carries its parametric seam as a REAL pair of boundary edges -- the outer
/// loop walks the same edge ids twice, once at `u = 0` and once at
/// `u = period` -- so the projected outer polygon is a rectangle pinned to the
/// branch at `u = 0` no matter where the walk starts. A hole crossing that
/// branch projects to an interval straddling it, and shifting the hole by whole
/// periods (the `#35` rule above) only moves the overhang from one side of the
/// rectangle to the other. Measured on a cylinder `r=10 h=20` with a window cut
/// across the seam: outer bbox `u` in `[0, 2pi]`, hole `u` in
/// `[2pi - 0.3047, 2pi + 0.3047]` -- the same `0.3047` rad overhangs for every
/// whole-period shift.
///
/// Returns `None` when this is not that situation, in which case the caller
/// keeps its original error and its existing fallback untouched:
/// * the failure was not a containment rejection, or
/// * the surface is not periodic in `u`, or
/// * the outer does not sweep a full period (there is no branch to move), or
/// * no inner loop actually straddles the branch.
///
/// Returns `Some(Err(SeamStraddlingHole))` when it IS that situation and the
/// re-cut could not be made: the geometry is named rather than passed off as a
/// generic `PolygonInvalid`.
fn reproject_at_hole_free_branch(
    face: &Face,
    outer_loop: &Loop,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
    outer_bbox: UvBBox,
    err: &CurvedCdtError,
) -> Option<Result<(ProjectedLoop, Vec<ProjectedLoop>, UvBBox), CurvedCdtError>> {
    if !matches!(err, CurvedCdtError::PolygonInvalid) {
        return None;
    }
    let period = effective_period_u_tess(surface)?;
    // A non-positive or non-finite period is not a period; every arithmetic
    // step below (phase, wrap, gap search) is meaningless on one, so decline
    // rather than compute on it.
    if period <= 0.0 || !period.is_finite() {
        return None;
    }
    let (ou_lo, ou_hi, _, _) = outer_bbox;
    // The branch only exists where the chart wraps a whole period.
    if ((ou_hi - ou_lo) - period).abs() > 1e-6 * period {
        return None;
    }

    // Re-project the inners raw (no chart alignment): their own unwrapped
    // extents are what decide where a hole-free branch can go.
    let mut raw: Vec<ProjectedLoop> = Vec::with_capacity(face.inner_loops.len());
    for &inner_id in &face.inner_loops {
        let inner_loop = model.loops.get(inner_id)?;
        raw.push(project_loop_to_uv(inner_loop, model, cache, surface).ok()?);
    }
    if raw.is_empty() {
        return None;
    }

    // Does any hole genuinely straddle the branch? A hole narrower than the
    // period that no whole-period shift can seat inside the outer's u-range is
    // exactly the straddle; anything else is a different failure.
    let mut straddles = false;
    for inner in &raw {
        let (iu_lo, iu_hi, _, _) = uv_bbox_of(&inner.points_uv)?;
        if iu_hi - iu_lo >= period {
            continue;
        }
        let k = ((0.5 * (ou_lo + ou_hi) - 0.5 * (iu_lo + iu_hi)) / period).round();
        if iu_lo + k * period < ou_lo || iu_hi + k * period > ou_hi {
            straddles = true;
        }
    }
    if !straddles {
        return None;
    }

    let Some(delta) = hole_free_branch_u(&raw, period) else {
        return Some(Err(CurvedCdtError::SeamStraddlingHole));
    };
    let Some(outer) = rebuild_outer_at_branch(outer_loop, model, cache, surface, delta, period)
    else {
        return Some(Err(CurvedCdtError::SeamStraddlingHole));
    };
    if validate_loop(&outer, None).is_err() {
        return Some(Err(CurvedCdtError::SeamStraddlingHole));
    }
    let Some(bbox) = uv_bbox_of(&outer.points_uv) else {
        return Some(Err(CurvedCdtError::SeamStraddlingHole));
    };
    match align_inner_loops(face, model, cache, surface, bbox) {
        Ok(inners) => Some(Ok((outer, inners, bbox))),
        Err(_) => Some(Err(CurvedCdtError::SeamStraddlingHole)),
    }
}

/// The `u` at which the chart's branch cut can be placed so that no inner loop
/// crosses it: the centre of the widest hole-free gap around the period.
///
/// Sibling of `tessellation::surface::compute_skin_seam_shift`, which picks the
/// wrap column of the structured skin-lateral grid by the same argument (that
/// one normalises the period to 1; this one carries the surface's own). Returns
/// `None` when the holes leave no gap at all.
fn hole_free_branch_u(inners: &[ProjectedLoop], period: f64) -> Option<f64> {
    // Margin so the branch never lands ON a hole rim.
    let margin = 1e-3 * period;
    let mut occupied: Vec<(f64, f64)> = Vec::new();
    for inner in inners {
        let (lo, hi, _, _) = uv_bbox_of(&inner.points_uv)?;
        if hi - lo + 2.0 * margin >= period {
            return None;
        }
        let a = (lo - margin).rem_euclid(period);
        let b = (hi + margin).rem_euclid(period);
        if a <= b {
            occupied.push((a, b));
        } else {
            occupied.push((a, period));
            occupied.push((0.0, b));
        }
    }
    occupied.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for &(a, b) in &occupied {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    let last_hi = merged.last()?.1;
    let first_lo = merged[0].0;
    let mut best_gap = (first_lo + period) - last_hi;
    let mut best_mid = (0.5 * (last_hi + first_lo + period)).rem_euclid(period);
    for w in merged.windows(2) {
        let gap = w[1].0 - w[0].1;
        if gap > best_gap {
            best_gap = gap;
            best_mid = 0.5 * (w[0].1 + w[1].0);
        }
    }
    if best_gap <= 0.0 {
        return None;
    }
    Some(best_mid)
}

/// Rebuild a full-wrap outer loop's UV projection with the chart's branch cut
/// moved to `delta`.
///
/// The seam edges are the only edge ids the outer loop walks TWICE (once at each
/// end of the period). Dropping them leaves the two rim chains; each is
/// re-started at its sample nearest the new branch and unwrapped from there, so
/// the polygon becomes the same rectangle re-cut at `delta` instead of at the
/// seam. Every emitted 3D position is still a cached sample taken VERBATIM, in
/// the chain's original traversal order, so the shared-edge coherence contract
/// `project_loop_to_uv` documents holds unchanged; only chart coordinates move.
/// The two chart columns that close the polygon run between the SAME two 3D
/// samples (a chain's re-emitted start point closes it a whole period later), so
/// they weld to each other exactly as the `u = 0` / `u = period` seam pair does
/// today.
///
/// Declines (`None`) unless the loop is exactly that structure: at least one
/// doubled edge id, the remaining edges forming exactly two cyclic runs, and
/// each run sweeping one full period in `u`.
fn rebuild_outer_at_branch(
    outer_loop: &Loop,
    model: &BRepModel,
    cache: &EdgeSampleCache,
    surface: &dyn Surface,
    delta: f64,
    period: f64,
) -> Option<ProjectedLoop> {
    let n = outer_loop.edges.len();
    if n < 2 {
        return None;
    }
    let is_seam: Vec<bool> = outer_loop
        .edges
        .iter()
        .map(|e| outer_loop.edges.iter().filter(|o| *o == e).count() > 1)
        .collect();
    // Start the cyclic scan on a seam edge so the runs come out whole.
    let start = is_seam.iter().position(|&b| b)?;
    let mut runs: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for k in 0..n {
        let i = (start + k) % n;
        if is_seam[i] {
            if !current.is_empty() {
                runs.push(std::mem::take(&mut current));
            }
        } else {
            current.push(i);
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    if runs.len() != 2 {
        return None;
    }

    // Same positivity contract as `period`: a surface that advertises a
    // non-positive v-period gets no v-unwrap rather than nonsense arithmetic.
    let v_period = effective_period_v_tess(surface).filter(|p| *p > 0.0 && p.is_finite());
    let mut points_3d: Vec<Point3> = Vec::new();
    let mut points_uv: Vec<(f64, f64)> = Vec::new();

    for run in &runs {
        // Cached 3D of the chain, drop-last per edge exactly as
        // `project_loop_to_uv` does -- the omitted endpoint of the run's final
        // edge is the run's own first sample, which the re-cut re-emits.
        let mut chain: Vec<Point3> = Vec::new();
        for &i in run {
            let samples = cache.get_or_compute(outer_loop.edges[i], model);
            let m = samples.len();
            if m < 2 {
                return None;
            }
            if outer_loop.orientations.get(i).copied().unwrap_or(true) {
                chain.extend_from_slice(&samples[..m - 1]);
            } else {
                chain.extend(samples[1..m].iter().rev().copied());
            }
        }
        let m = chain.len();
        if m < 3 {
            return None;
        }
        let mut raw: Vec<(f64, f64)> = Vec::with_capacity(m);
        for p in &chain {
            raw.push(surface.closest_point(p, Tolerance::default()).ok()?);
        }
        // A chain that does not sweep exactly one period is not a rim of a
        // full-wrap band, and re-cutting its branch would be meaningless.
        let net: f64 = (0..m)
            .map(|k| wrapped_delta(raw[(k + 1) % m].0 - raw[k].0, period))
            .sum();
        if (net.abs() - period).abs() > 1e-6 * period {
            return None;
        }
        // Enter the chain where it crosses the new branch: an ascending chain
        // starts just above `delta` and climbs a period; a descending one starts
        // just below `delta + period` and falls a period. Either way the chain
        // then spans the branch-to-branch interval exactly once.
        let phase = |k: usize| branch_phase(raw[k].0, delta, period);
        let cmp = |a: &usize, b: &usize| {
            phase(*a)
                .partial_cmp(&phase(*b))
                .unwrap_or(std::cmp::Ordering::Equal)
        };
        let pivot = if net > 0.0 {
            (0..m).min_by(cmp)?
        } else {
            (0..m).max_by(cmp)?
        };
        let mut u = delta + phase(pivot);
        let mut v = raw[pivot].1;
        points_3d.push(chain[pivot]);
        points_uv.push((u, v));
        // `m` steps: the last returns to the pivot, re-emitted one period on,
        // which is where the closing chart column stands.
        for k in 1..=m {
            let i = (pivot + k) % m;
            let prev = (pivot + k - 1) % m;
            u += wrapped_delta(raw[i].0 - raw[prev].0, period);
            v = match v_period {
                Some(pv) => v + wrapped_delta(raw[i].1 - raw[prev].1, pv),
                None => raw[i].1,
            };
            points_3d.push(chain[i]);
            points_uv.push((u, v));
        }
    }

    Some(ProjectedLoop {
        points_3d,
        points_uv,
        loop_type: outer_loop.loop_type,
    })
}

/// The surface AS THE MESHER SEES IT after Step 0 — evaluated at the 2D chart
/// coordinates the CDT works in. Steps 1–5 (handedness, Steiner seeding, CDT,
/// refinement, emission) only ever evaluate the surface through this, so the
/// chart can be swapped without touching them: the native `(u, v)` chart (the
/// surface itself), or the isometric development of a developable surface
/// ([`DevelopedChart`]).
pub(crate) trait MeshChart {
    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint>;
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3>;
    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3>;
    fn is_developable(&self) -> bool;
    fn type_name(&self) -> &'static str;
    /// The surface's NATIVE `(u, v)` at chart `(u, v)`. Emitted mesh vertices
    /// carry native coordinates — downstream checks (the certificate's
    /// period-spanning boundary-crossing test) read them against the
    /// surface's own period.
    fn native_uv(&self, u: f64, v: f64) -> (f64, f64);
    /// `true` when the chart's `v` axis is KNOWN to run along the surface's
    /// straight rulings (iso-`u` lines are straight segments in 3D). The
    /// seeding economy then needs no probe — and a probe can be fooled: a
    /// ruling parametrised at non-uniform speed (the conformal cone's
    /// `b = ln ρ`) is straight but its chart midpoint is not its 3D midpoint.
    fn rulings_along_v(&self) -> bool;
}

impl MeshChart for dyn Surface {
    fn native_uv(&self, u: f64, v: f64) -> (f64, f64) {
        (u, v)
    }
    fn rulings_along_v(&self) -> bool {
        false
    }
    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        Surface::evaluate_full(self, u, v)
    }
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        Surface::point_at(self, u, v)
    }
    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
        Surface::normal_at(self, u, v)
    }
    fn is_developable(&self) -> bool {
        Surface::is_developable(self)
    }
    fn type_name(&self) -> &'static str {
        Surface::type_name(self)
    }
}

/// Where a chart's `(u, v)` must be folded back into the surface's own
/// domain before the surface is evaluated: `(domain start, period)` along
/// each periodic direction of a NURBS surface, `None` otherwise.
///
/// A face's outline is unwrapped past a periodic seam, so its chart can
/// reach outside the surface's parameter domain -- an outline walked
/// against `v` round a surface closed in `v` lies in `v` in `[-1, 0]` for a
/// domain `[0, 1]`. An analytic surface evaluates any angle alike; a NURBS
/// evaluator CLAMPS a parameter outside its knot domain to the domain's
/// edge, so every interior point of such a chart landed on the seam and
/// half the facets folded onto it, turned against the wall (CADGenBench
/// part 246, faces 609 and 611). Folded by whole periods the point is the
/// same point of the surface, read where its evaluator is defined. The
/// periods are the ones the outline was unwrapped with.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PeriodicFold {
    u: Option<(f64, f64)>,
    v: Option<(f64, f64)>,
}

impl PeriodicFold {
    /// The fold `surface`'s chart needs: none unless it is a NURBS surface
    /// closed on itself.
    pub(crate) fn of(surface: &dyn Surface) -> Self {
        if surface.type_name() != "NurbsSurface" {
            return Self::default();
        }
        let ((u_lo, _), (v_lo, _)) = surface.parameter_bounds();
        let along = |lo: f64, period: Option<f64>| {
            period
                .filter(|&t| t > 0.0 && t.is_finite() && lo.is_finite())
                .map(|t| (lo, t))
        };
        Self {
            u: along(u_lo, effective_period_u_tess(surface)),
            v: along(v_lo, effective_period_v_tess(surface)),
        }
    }

    pub(crate) fn is_identity(&self) -> bool {
        self.u.is_none() && self.v.is_none()
    }

    /// `(u, v)` moved by whole periods into the surface's domain.
    pub(crate) fn apply(&self, u: f64, v: f64) -> (f64, f64) {
        let fold = |x: f64, along: Option<(f64, f64)>| match along {
            Some((lo, t)) => lo + (x - lo).rem_euclid(t),
            None => x,
        };
        (fold(u, self.u), fold(v, self.v))
    }
}

/// The native chart of a surface whose evaluator does not read its own
/// periods ([`PeriodicFold`]): `(u, v)` are folded into the domain before
/// every evaluation, and emitted vertices carry the folded `(u, v)` -- the
/// parameters the surface's own solver and evaluator are defined on.
pub(crate) struct FoldedChart<'a> {
    inner: &'a dyn Surface,
    fold: PeriodicFold,
}

impl MeshChart for FoldedChart<'_> {
    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        let (u, v) = self.fold.apply(u, v);
        Surface::evaluate_full(self.inner, u, v)
    }
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        let (u, v) = self.fold.apply(u, v);
        Surface::point_at(self.inner, u, v)
    }
    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
        let (u, v) = self.fold.apply(u, v);
        Surface::normal_at(self.inner, u, v)
    }
    fn is_developable(&self) -> bool {
        Surface::is_developable(self.inner)
    }
    fn type_name(&self) -> &'static str {
        Surface::type_name(self.inner)
    }
    fn native_uv(&self, u: f64, v: f64) -> (f64, f64) {
        self.fold.apply(u, v)
    }
    fn rulings_along_v(&self) -> bool {
        false
    }
}

/// The face's outward normal at chart `(u, v)`: the chart's surface normal
/// signed by the face orientation (what `Face::normal_at` computes for the
/// native chart).
fn oriented_normal<S: MeshChart + ?Sized>(
    surface: &S,
    face: &Face,
    u: f64,
    v: f64,
) -> MathResult<Vector3> {
    Ok(surface.normal_at(u, v)? * face.orientation.sign())
}

/// A developable face meshed in its CONFORMAL development chart
/// ([`Development::to_conformal`]): angles in the chart are true 3D angles,
/// so Delaunay maximises the true minimum angle, and the surface's straight
/// rulings stay on the chart's `v` axis, so the straight-direction seeding
/// economy below still applies. The native `(θ, v)` chart is anisotropic (a
/// θ unit is `r` long, and on a cone `r` varies across the face) — a triangle
/// well-shaped there can be a 0.5° sliver in 3D with a facet normal tens of
/// degrees off the surface (measured: cone minus a square prism, 48°,
/// failing the certificate's mesh quality). The ISOMETRIC development was
/// tried first: it destroys the ruling alignment, so the economy collapsed
/// nothing and the cone faces were seeded with 25–41 k points each.
///
/// Built from the ALREADY-PROJECTED, periodicity-unwrapped boundary (Step 0
/// stays in `(u, v)`, where the seam logic lives).
pub(crate) struct DevelopedChart<'a> {
    inner: &'a dyn Surface,
    development: Development,
}

impl<'a> DevelopedChart<'a> {
    /// `uv_points`: every projected (unwrapped) boundary sample of the face.
    pub(crate) fn for_face(inner: &'a dyn Surface, uv_points: &[(f64, f64)]) -> Option<Self> {
        // A cone face that reaches its apex has no development here: the
        // chart is log-polar, and the apex is infinitely far down it.
        // `Development::for_region` declines a sample AT the apex (v = 0),
        // but an imported apex vertex projects a few nanometres up the cone
        // (v = 2e-9 on CADGenBench part 244), which is not zero: the chart
        // was then built 20 units deep for a face 2 units high, and the
        // mesh grew a ring of points a micrometre from the apex -- facets
        // 0.002 mm long with an aspect ratio of 65000. A sample within the
        // kernel's coincidence distance of the apex is the apex.
        if let Some(cone) = inner
            .as_any()
            .downcast_ref::<crate::primitives::surface::Cone>()
        {
            let cos_a = cone.half_angle.cos();
            let on_the_apex = crate::math::tolerance::authority::TAU_WELD;
            if cos_a > 0.0 && uv_points.iter().any(|&(_, v)| v / cos_a <= on_the_apex) {
                return None;
            }
        }
        Development::for_region(inner, uv_points).map(|development| Self { inner, development })
    }

    /// Native `(u, v)` → conformal chart.
    pub(crate) fn to_chart(&self, (u, v): (f64, f64)) -> (f64, f64) {
        self.development.to_conformal(u, v)
    }
}

impl MeshChart for DevelopedChart<'_> {
    fn evaluate_full(&self, x: f64, y: f64) -> MathResult<SurfacePoint> {
        let ((u, v), j) = self.development.from_conformal(x, y);
        let mut e = Surface::evaluate_full(self.inner, u, v)?;
        let (pu, pv) = (e.du, e.dv);
        e.du = pu * j[0][0] + pv * j[1][0];
        e.dv = pu * j[0][1] + pv * j[1][1];
        // Second derivatives in the development: not read by Steps 1–5
        // (position, first derivatives and normal only); zero rather than a
        // wrong chain-rule value.
        e.duu = Vector3::ZERO;
        e.duv = Vector3::ZERO;
        e.dvv = Vector3::ZERO;
        Ok(e)
    }
    fn point_at(&self, x: f64, y: f64) -> MathResult<Point3> {
        let ((u, v), _) = self.development.from_conformal(x, y);
        Surface::point_at(self.inner, u, v)
    }
    fn normal_at(&self, x: f64, y: f64) -> MathResult<Vector3> {
        let ((u, v), _) = self.development.from_conformal(x, y);
        Surface::normal_at(self.inner, u, v)
    }
    fn is_developable(&self) -> bool {
        true
    }
    fn type_name(&self) -> &'static str {
        Surface::type_name(self.inner)
    }
    fn native_uv(&self, x: f64, y: f64) -> (f64, f64) {
        self.development.from_conformal(x, y).0
    }
    fn rulings_along_v(&self) -> bool {
        // The conformal development puts every ruling on an iso-`a` line.
        true
    }
}

/// A doubly curved face meshed in its native `(u, v)` rescaled so a unit
/// step is about the same length on the surface in both directions: `x =
/// su * u`, `y = sv * v`, with `su`, `sv` the face's mean `|dP/du|`,
/// `|dP/dv|` over its boundary samples. Delaunay maximises the minimum angle
/// IN THE CHART, so in a chart stretched 60 times one way (CADGenBench part
/// 146: a 0.03-0.3 mm wide, 18 mm long NURBS blend strip spanning 64 units
/// of u across its width and 23 of v along it) the "best" triangles are
/// needles on the surface; on a strip curving hard across its width the
/// needles tilt over and come out wound against the surface. Used only when
/// the stretch exceeds [`ANISOTROPY_LIMIT`]; otherwise the native chart
/// stands, byte for byte.
pub(crate) struct ScaledChart<'a> {
    inner: &'a dyn Surface,
    su: f64,
    sv: f64,
    /// Native `(u, v)` folded into the domain before evaluation (a periodic
    /// NURBS surface; see [`PeriodicFold`]).
    fold: PeriodicFold,
}

/// Above this ratio of mean `|dP/du|` to mean `|dP/dv|` (either way) a
/// face is meshed in its [`ScaledChart`].
const ANISOTROPY_LIMIT: f64 = 4.0;

/// Total turning (radians) below which a parameter line across the whole
/// face counts as straight.
const STRAIGHT_TURNING: f64 = 1e-6;

impl<'a> ScaledChart<'a> {
    /// `uv_points`: the face's projected boundary samples (native chart).
    /// `allow_torus`: a torus is rescaled too (only as the retry of a
    /// native-chart mesh that left facets turned; see
    /// [`tessellate_curved_cdt`]).
    pub(crate) fn for_face(
        inner: &'a dyn Surface,
        uv_points: &[(f64, f64)],
        allow_torus: bool,
    ) -> Option<Self> {
        // Not for a developable (it has its own development) nor a surface
        // that closes on itself: the seam and period handling of a torus or
        // revolution lives in native coordinates, and rescaling those faces
        // was measured to break their meshes (part 146's tori and revolution
        // patches opened and folded).
        let periodic = inner.period_u().is_some() || inner.period_v().is_some();
        let torus_allowed = allow_torus && inner.type_name() == "Torus";
        if inner.is_developable()
            || (periodic
                && !torus_allowed
                && !matches!(inner.type_name(), "NurbsSurface" | "SurfaceOfRevolution"))
        {
            return None;
        }
        let (mut su, mut sv, mut n) = (0.0, 0.0, 0usize);
        for &(u, v) in uv_points.iter().step_by((uv_points.len() / 64).max(1)) {
            if let Ok(e) = Surface::evaluate_full(inner, u, v) {
                let (a, b) = (e.du.magnitude(), e.dv.magnitude());
                if a.is_finite() && b.is_finite() && a > 0.0 && b > 0.0 {
                    su += a;
                    sv += b;
                    n += 1;
                }
            }
        }
        if n == 0 {
            return None;
        }
        let (su, sv) = (su / n as f64, sv / n as f64);
        let ratio = (su / sv).max(sv / su);
        if ratio <= ANISOTROPY_LIMIT {
            return None;
        }
        // The native chart stretches its triangles along the long-step
        // direction. Where that direction is a straight line on the surface
        // (a fillet cylinder's axis) the stretch is the right shape, and an
        // equal-step chart only multiplies the triangles needed across the
        // curve until refinement hits its budget: a trimmed r = 1 fillet
        // froze at 3.5e-3 mm chord error against a 1e-4 tolerance (the
        // chamfer-crosses-fillet volume gates).
        let long_u = su > sv;
        let (mut lo, mut hi, mut turning) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for &(u, v) in uv_points.iter().step_by((uv_points.len() / 64).max(1)) {
            let w = if long_u { u } else { v };
            lo = lo.min(w);
            hi = hi.max(w);
            if let Ok(e) = Surface::evaluate_full(inner, u, v) {
                let (d, dd) = if long_u { (e.du, e.duu) } else { (e.dv, e.dvv) };
                let m = d.magnitude();
                if m > 0.0 {
                    turning = turning.max(d.cross(&dd).magnitude() / (m * m * m));
                }
            }
        }
        let extent = (hi - lo) * if long_u { su } else { sv };
        if turning * extent <= STRAIGHT_TURNING {
            return None;
        }
        Some(Self {
            inner,
            su,
            sv,
            fold: PeriodicFold::of(inner),
        })
    }

    /// Native `(u, v)` -> chart.
    pub(crate) fn to_chart(&self, (u, v): (f64, f64)) -> (f64, f64) {
        (u * self.su, v * self.sv)
    }
}

impl MeshChart for ScaledChart<'_> {
    fn evaluate_full(&self, x: f64, y: f64) -> MathResult<SurfacePoint> {
        let (u, v) = self.fold.apply(x / self.su, y / self.sv);
        let mut e = Surface::evaluate_full(self.inner, u, v)?;
        e.du = e.du * (1.0 / self.su);
        e.dv = e.dv * (1.0 / self.sv);
        e.duu = e.duu * (1.0 / (self.su * self.su));
        e.duv = e.duv * (1.0 / (self.su * self.sv));
        e.dvv = e.dvv * (1.0 / (self.sv * self.sv));
        Ok(e)
    }
    fn point_at(&self, x: f64, y: f64) -> MathResult<Point3> {
        let (u, v) = self.fold.apply(x / self.su, y / self.sv);
        Surface::point_at(self.inner, u, v)
    }
    fn normal_at(&self, x: f64, y: f64) -> MathResult<Vector3> {
        let (u, v) = self.fold.apply(x / self.su, y / self.sv);
        Surface::normal_at(self.inner, u, v)
    }
    fn is_developable(&self) -> bool {
        false
    }
    fn type_name(&self) -> &'static str {
        Surface::type_name(self.inner)
    }
    fn native_uv(&self, x: f64, y: f64) -> (f64, f64) {
        self.fold.apply(x / self.su, y / self.sv)
    }
    fn rulings_along_v(&self) -> bool {
        false
    }
}

/// A face that TAPERS -- far wider across at one end than at the other, down
/// to a patch with one side collapsed to a point -- meshed in a chart that
/// has the face's own shape: `x` is the length along the face, `y` the
/// distance across it at that station.
///
/// With `t` the parameter the face runs along and `c` the one across it,
/// `x = S(t)` and `y = (c - c0) W(t)`, where `S` is the mean arc length
/// along and `W(t)` the mean length of a unit step across at station `t`.
/// A fan-shaped patch (three-sided, written as a four-sided NURBS with one
/// side of no length) becomes a wedge in this chart, as it is on the
/// surface.
///
/// Why neither other chart will do there: the native chart and the
/// [`ScaledChart`] (ONE scale each way for the whole face) both show the
/// fan as a rectangle. Near the collapsed side a step across is hundreds of
/// times shorter on the surface than the same step at the wide end, so
/// triangles that are well shaped in the chart are needles on the surface,
/// refinement never settles, and where the surface also twists the needles
/// stand edge-on to it (CADGenBench part 240, face 905: 79 facets more than
/// 70 degrees off the surface within 0.3 mm of the patch's point, one of
/// them turned over).
///
/// Used only as a second attempt, when the face's established chart left
/// facets turned or could not mesh it at all, and kept only if it does
/// better ([`prefer_tapered_chart`]).
pub(crate) struct TaperedChart<'a> {
    inner: &'a dyn Surface,
    /// `true`: the face runs along `u` (`t = u`, `c = v`); `false`: along
    /// `v`.
    along_u: bool,
    /// Stations `t0 + k dt`, `k = 0..=TAPER_STATIONS`.
    t0: f64,
    dt: f64,
    /// Arc length along the face at each station (strictly increasing).
    s: Vec<f64>,
    /// Length of a unit step across at each station (positive).
    w: Vec<f64>,
    /// The cross parameter that maps to `y = 0`, and the range the face
    /// spans in it.
    c0: f64,
    c_range: (f64, f64),
}

/// Stations along a [`TaperedChart`].
const TAPER_STATIONS: usize = 64;

/// Lines across the face the station metrics are averaged over.
const TAPER_LINES: usize = 5;

/// A face tapers when its widest station is more than this many times its
/// narrowest.
const TAPER_LIMIT: f64 = 4.0;

/// The narrowest a station is taken to be, as a fraction of the widest: a
/// side collapsed to a point keeps this much width in the chart, so the
/// chart stays one-to-one.
const TAPER_FLOOR: f64 = 1e-3;

impl<'a> TaperedChart<'a> {
    /// `uv_points`: the face's projected boundary samples (native chart).
    /// `None` for a developable or periodic surface (they have their own
    /// charts and seam handling), and for a face that does not taper.
    pub(crate) fn for_face(inner: &'a dyn Surface, uv_points: &[(f64, f64)]) -> Option<Self> {
        if inner.is_developable() || inner.period_u().is_some() || inner.period_v().is_some() {
            return None;
        }
        let (mut u_lo, mut u_hi, mut v_lo, mut v_hi) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for &(u, v) in uv_points {
            u_lo = u_lo.min(u);
            u_hi = u_hi.max(u);
            v_lo = v_lo.min(v);
            v_hi = v_hi.max(v);
        }
        if !(u_hi > u_lo && v_hi > v_lo) {
            return None;
        }
        // The metrics at each station, for the face taken as running along
        // u and as running along v: (speed along, width across).
        let profile = |along_u: bool| -> Option<(Vec<f64>, Vec<f64>)> {
            let ((t_lo, t_hi), (c_lo, c_hi)) = if along_u {
                ((u_lo, u_hi), (v_lo, v_hi))
            } else {
                ((v_lo, v_hi), (u_lo, u_hi))
            };
            let (mut speed, mut width) = (Vec::new(), Vec::new());
            for k in 0..=TAPER_STATIONS {
                let t = t_lo + (t_hi - t_lo) * k as f64 / TAPER_STATIONS as f64;
                let (mut along, mut across, mut n) = (0.0, 0.0, 0usize);
                for j in 0..TAPER_LINES {
                    let c = c_lo + (c_hi - c_lo) * (j as f64 + 0.5) / TAPER_LINES as f64;
                    let (u, v) = if along_u { (t, c) } else { (c, t) };
                    if let Ok(e) = Surface::evaluate_full(inner, u, v) {
                        let (a, b) = if along_u {
                            (e.du.magnitude(), e.dv.magnitude())
                        } else {
                            (e.dv.magnitude(), e.du.magnitude())
                        };
                        if a.is_finite() && b.is_finite() {
                            along += a;
                            across += b;
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    return None;
                }
                speed.push(along / n as f64);
                width.push(across / n as f64);
            }
            Some((speed, width))
        };
        let taper = |width: &[f64]| {
            let widest = width.iter().copied().fold(0.0, f64::max);
            let narrowest = width.iter().copied().fold(f64::INFINITY, f64::min);
            if widest > 0.0 {
                widest / narrowest.max(widest * TAPER_FLOOR)
            } else {
                0.0
            }
        };
        let (by_u, by_v) = (profile(true), profile(false));
        let (taper_u, taper_v) = (
            by_u.as_ref().map_or(0.0, |p| taper(&p.1)),
            by_v.as_ref().map_or(0.0, |p| taper(&p.1)),
        );
        let along_u = taper_u >= taper_v;
        if taper_u.max(taper_v) <= TAPER_LIMIT {
            return None;
        }
        let (speed, mut w) = if along_u { by_u? } else { by_v? };
        let ((t_lo, t_hi), (c_lo, c_hi)) = if along_u {
            ((u_lo, u_hi), (v_lo, v_hi))
        } else {
            ((v_lo, v_hi), (u_lo, u_hi))
        };
        let widest = w.iter().copied().fold(0.0, f64::max);
        for x in &mut w {
            *x = x.max(widest * TAPER_FLOOR);
        }
        // Arc length along: the speeds integrated, each floored so the
        // length strictly increases (a station where the surface stands
        // still along the face would make the chart fold).
        let fastest = speed.iter().copied().fold(0.0, f64::max);
        if !(fastest > 0.0 && widest > 0.0) {
            return None;
        }
        let dt = (t_hi - t_lo) / TAPER_STATIONS as f64;
        let floor = fastest * TAPER_FLOOR;
        let mut s = Vec::with_capacity(speed.len());
        let mut total = 0.0;
        s.push(total);
        for pair in speed.windows(2) {
            total += 0.5 * (pair[0].max(floor) + pair[1].max(floor)) * dt;
            s.push(total);
        }
        Some(Self {
            inner,
            along_u,
            t0: t_lo,
            dt,
            s,
            w,
            c0: 0.5 * (c_lo + c_hi),
            c_range: (c_lo, c_hi),
        })
    }

    /// The station interval `t` falls in and how far through it (clamped to
    /// the face's range).
    fn station(&self, t: f64) -> (usize, f64) {
        let x = ((t - self.t0) / self.dt).clamp(0.0, TAPER_STATIONS as f64);
        let k = (x.floor() as usize).min(TAPER_STATIONS - 1);
        (k, x - k as f64)
    }

    /// Native `(u, v)` -> chart.
    pub(crate) fn to_chart(&self, (u, v): (f64, f64)) -> (f64, f64) {
        let (t, c) = if self.along_u { (u, v) } else { (v, u) };
        let (k, f) = self.station(t);
        let x = self.s[k] + f * (self.s[k + 1] - self.s[k]);
        let width = self.w[k] + f * (self.w[k + 1] - self.w[k]);
        (x, (c - self.c0) * width)
    }

    /// Chart -> `(t, c)` and the derivatives `(dt/dx, dc/dx, dc/dy)` there
    /// (`dt/dy` is zero).
    fn from_chart(&self, x: f64, y: f64) -> ((f64, f64), (f64, f64, f64)) {
        let x = x.clamp(self.s[0], self.s[TAPER_STATIONS]);
        // The station interval holding x: `s` is strictly increasing.
        let k = self
            .s
            .partition_point(|&at| at <= x)
            .saturating_sub(1)
            .min(TAPER_STATIONS - 1);
        let span = self.s[k + 1] - self.s[k];
        let f = ((x - self.s[k]) / span).clamp(0.0, 1.0);
        let t = self.t0 + (k as f64 + f) * self.dt;
        let width = self.w[k] + f * (self.w[k + 1] - self.w[k]);
        let dt_dx = self.dt / span;
        let dwidth_dx = (self.w[k + 1] - self.w[k]) / span;
        let offset = y / width;
        let c = (self.c0 + offset).clamp(self.c_range.0, self.c_range.1);
        ((t, c), (dt_dx, -offset * dwidth_dx / width, 1.0 / width))
    }

    fn native(&self, x: f64, y: f64) -> (f64, f64) {
        let ((t, c), _) = self.from_chart(x, y);
        if self.along_u {
            (t, c)
        } else {
            (c, t)
        }
    }
}

impl MeshChart for TaperedChart<'_> {
    fn evaluate_full(&self, x: f64, y: f64) -> MathResult<SurfacePoint> {
        let ((t, c), (dt_dx, dc_dx, dc_dy)) = self.from_chart(x, y);
        let (u, v) = if self.along_u { (t, c) } else { (c, t) };
        let mut e = Surface::evaluate_full(self.inner, u, v)?;
        let (along, across) = if self.along_u {
            (e.du, e.dv)
        } else {
            (e.dv, e.du)
        };
        e.du = along * dt_dx + across * dc_dx;
        e.dv = across * dc_dy;
        // Second derivatives in this chart: not read by Steps 1-5 (as in
        // `DevelopedChart`); zero rather than a wrong chain-rule value.
        e.duu = Vector3::ZERO;
        e.duv = Vector3::ZERO;
        e.dvv = Vector3::ZERO;
        Ok(e)
    }
    fn point_at(&self, x: f64, y: f64) -> MathResult<Point3> {
        let (u, v) = self.native(x, y);
        Surface::point_at(self.inner, u, v)
    }
    fn normal_at(&self, x: f64, y: f64) -> MathResult<Vector3> {
        let (u, v) = self.native(x, y);
        Surface::normal_at(self.inner, u, v)
    }
    fn is_developable(&self) -> bool {
        false
    }
    fn type_name(&self) -> &'static str {
        Surface::type_name(self.inner)
    }
    fn native_uv(&self, x: f64, y: f64) -> (f64, f64) {
        self.native(x, y)
    }
    fn rulings_along_v(&self) -> bool {
        false
    }
}

/// Compute the "chart handedness" of a surface at the centre of an
/// unwrapped UV bbox. Returns `+1` if `(∂P/∂u × ∂P/∂v)` is parallel
/// to the face's outward normal at that point, `-1` if anti-parallel.
///
/// Why this matters: the CDT crate emits triangles in CCW order in
/// the 2D `(u, v)` plane (standard Delaunay convention). For a right-
/// handed parametrization where `(∂P/∂u × ∂P/∂v)` agrees with the
/// surface normal, CCW-in-UV ⇒ positive-3D-normal. For a left-handed
/// chart — e.g. a negative-offset `OffsetSurface` that flips the
/// effective `(u, v)` basis — CCW-in-UV ⇒ *negative*-3D-normal, so
/// Step 5 must flip the triangle winding.
///
/// The returned sign is multiplicatively combined with
/// `face.orientation.sign()` at emission time.
///
/// Fallback: if either `evaluate_full` or `face.normal_at` fails at
/// the centre, default to `+1`. The resulting triangulation is still
/// valid mesh data — only the per-triangle winding may be inverted,
/// which `weld_mesh_watertight` tolerates within `weld_tolerance`.
fn compute_chart_sign<S: MeshChart + ?Sized>(surface: &S, bbox: UvBBox) -> i32 {
    let (u_lo, u_hi, v_lo, v_hi) = bbox;
    let u_mid = (u_lo + u_hi) * 0.5;
    let v_mid = (v_lo + v_hi) * 0.5;

    let eval = match surface.evaluate_full(u_mid, v_mid) {
        Ok(e) => e,
        Err(_) => return 1,
    };
    let chart_normal = match eval.du.cross(&eval.dv).normalize() {
        Ok(n) => n,
        Err(_) => return 1,
    };
    // The chart-handedness question is whether `(∂u × ∂v)` agrees with the
    // SURFACE's declared positive normal (the face orientation is applied
    // separately at emission). Read from the chart, so a developed chart's
    // handedness is judged in its own coordinates.
    let intrinsic_normal = match surface.normal_at(u_mid, v_mid) {
        Ok(n) => n,
        Err(_) => return 1,
    };
    if chart_normal.dot(&intrinsic_normal) >= 0.0 {
        1
    } else {
        -1
    }
}

/// Step 2 — generate interior Steiner candidates and filter them
/// against the projected outer + inner polygons.
///
/// Algorithm:
/// 1. Estimate 3D edge lengths along chart axes at the bbox centre:
///    `du_3d = ||∂P/∂u||·(u_hi - u_lo)`, `dv_3d = ||∂P/∂v||·(v_hi - v_lo)`.
/// 2. `nu = clamp(ceil(du_3d / max_edge_length), min_segments, max_segments)`,
///    same for `nv`.
/// 3. Generate `(nu+1) × (nv+1)` candidate `(u, v)` on a uniform grid
///    spanning the unwrapped bbox. Skip the four corners (they collide
///    with potential boundary points and would not be constraint-
///    anchored anyway).
/// 4. Filter via in-house winding-number test: inside outer, outside
///    every inner.
///
/// Returns the filtered Steiner set in (u, v) coordinates.
/// Euclidean distance from a UV point to a UV segment `[a, b]`.
fn point_segment_distance_uv(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (px, py) = p;
    let (ax, ay) = a;
    let (bx, by) = b;
    let (dx, dy) = (bx - ax, by - ay);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Number of segments needed to span a parametric direction so that the chord
/// between consecutive samples deviates from the true surface by no more than
/// `chord_tolerance` (the sagitta criterion — the standard CAD curve-density
/// control). The deviation is MEASURED, not derived from an analytic radius, so
/// it is correct for any surface: starting at `min_segments`, the segment count
/// is doubled while the worst sampled sagitta over the supplied cross-parameter
/// levels exceeds the tolerance, capped at `max_segments`.
///
/// `along_u == true` sweeps the primary parameter over `[p_lo, p_hi]` at each
/// fixed `cross` value (an iso-`v` line); `false` sweeps `v` at each fixed `u`.
/// A straight direction has zero sagitta at every level, so it returns
/// `min_segments` immediately — the developable economy is preserved.
fn chord_segments<S: MeshChart + ?Sized>(
    surface: &S,
    params: &TessellationParams,
    along_u: bool,
    p_lo: f64,
    p_hi: f64,
    cross: &[f64],
) -> usize {
    let span = p_hi - p_lo;
    if !(span > 0.0) || params.chord_tolerance <= 0.0 {
        return params.min_segments;
    }
    let eval = |p: f64, c: f64| -> Option<Point3> {
        let (u, v) = if along_u { (p, c) } else { (c, p) };
        surface.evaluate_full(u, v).ok().map(|e| e.position)
    };
    // Worst sagitta over all cross levels for a given segment count: each
    // segment's true midpoint vs the straight chord midpoint.
    let worst_sagitta = |n: usize| -> f64 {
        let mut worst = 0.0_f64;
        for &c in cross {
            for i in 0..n {
                let a_p = p_lo + span * (i as f64) / (n as f64);
                let b_p = p_lo + span * ((i + 1) as f64) / (n as f64);
                let m_p = 0.5 * (a_p + b_p);
                if let (Some(a), Some(m), Some(b)) = (eval(a_p, c), eval(m_p, c), eval(b_p, c)) {
                    let chord_mid =
                        Point3::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5, (a.z + b.z) * 0.5);
                    worst = worst.max((m - chord_mid).magnitude());
                }
            }
        }
        worst
    };
    let mut n = params.min_segments.max(1);
    let cap = params.max_segments.max(n);
    while n < cap && worst_sagitta(n) > params.chord_tolerance {
        n = (n * 2).min(cap);
    }
    n.clamp(params.min_segments, params.max_segments)
}

/// Samples used to measure how far a parametric direction's tangent turns.
const ANGLE_PROBE_SAMPLES: usize = 64;

/// Number of segments needed so that no segment along a parametric direction
/// turns by more than `max_angle_deviation`, the limit face-boundary edges are
/// already sampled to. The turning is MEASURED: the angle the iso-line's
/// tangent sweeps over the span, summed between [`ANGLE_PROBE_SAMPLES`]
/// samples and taken at the worst cross level. A straight direction turns by
/// zero and returns `min_segments`, so developable economy is preserved.
fn angle_segments<S: MeshChart + ?Sized>(
    surface: &S,
    params: &TessellationParams,
    along_u: bool,
    p_lo: f64,
    p_hi: f64,
    cross: &[f64],
) -> usize {
    let span = p_hi - p_lo;
    if !(span > 0.0) || params.max_angle_deviation <= 0.0 {
        return params.min_segments;
    }
    let tangent = |p: f64, c: f64| -> Option<Vector3> {
        let (u, v) = if along_u { (p, c) } else { (c, p) };
        let e = surface.evaluate_full(u, v).ok()?;
        let t = if along_u { e.du } else { e.dv };
        let len = t.magnitude();
        (len > 1e-12).then(|| t * (1.0 / len))
    };
    let mut worst_turn = 0.0_f64;
    for &c in cross {
        let mut turn = 0.0_f64;
        let mut prev = tangent(p_lo, c);
        for i in 1..=ANGLE_PROBE_SAMPLES {
            let p = p_lo + span * (i as f64) / (ANGLE_PROBE_SAMPLES as f64);
            let next = tangent(p, c);
            if let (Some(a), Some(b)) = (prev, next) {
                turn += a.dot(&b).clamp(-1.0, 1.0).acos();
            }
            prev = next;
        }
        worst_turn = worst_turn.max(turn);
    }
    let n = (worst_turn / params.max_angle_deviation).ceil();
    if n.is_finite() && n > 0.0 {
        (n as usize).clamp(params.min_segments, params.max_segments)
    } else {
        params.min_segments
    }
}

fn generate_steiner_candidates<S: MeshChart + ?Sized>(
    surface: &S,
    bbox: UvBBox,
    outer_polygon: &[(f64, f64)],
    inner_polygons: &[Vec<(f64, f64)>],
    params: &TessellationParams,
) -> Vec<(f64, f64)> {
    let (u_lo, u_hi, v_lo, v_hi) = bbox;
    let u_span = u_hi - u_lo;
    let v_span = v_hi - v_lo;
    if u_span <= 0.0 || v_span <= 0.0 {
        return Vec::new();
    }
    // A thread's flank is alike turn after turn: its grid is made for one, and
    // laid down as often as it goes round. Read over all of them, its middle
    // stands over its ends and it seems straight.
    let flank = surface.type_name() == "Helicoid";
    let turns = if flank {
        (u_span / std::f64::consts::TAU).ceil().max(1.0) as usize
    } else {
        1
    };
    let (u_all, u_hi, u_span) = (
        (u_hi, u_span),
        u_lo + u_span / turns as f64,
        u_span / turns as f64,
    );
    let u_mid = (u_lo + u_hi) * 0.5;
    let v_mid = (v_lo + v_hi) * 0.5;

    // Derivative magnitudes at the centre. Fallback to a conservative
    // (large) step count when evaluation fails — the worst case is
    // an over-tessellated face, never an under-tessellated one.
    let (du_mag, dv_mag) = match surface.evaluate_full(u_mid, v_mid) {
        Ok(e) => (e.du.magnitude(), e.dv.magnitude()),
        Err(_) => (u_span, v_span),
    };

    let du_3d = du_mag * u_span;
    let dv_3d = dv_mag * v_span;

    let max_edge = if params.max_edge_length > 0.0 {
        params.max_edge_length
    } else {
        // Lint policy denies panics; treat zero/negative as "use a
        // single segment" rather than infinity, so we clamp later.
        f64::INFINITY
    };
    let nu_raw = if du_3d > 0.0 && max_edge.is_finite() {
        (du_3d / max_edge).ceil() as usize
    } else {
        params.min_segments
    };
    let nv_raw = if dv_3d > 0.0 && max_edge.is_finite() {
        (dv_3d / max_edge).ceil() as usize
    } else {
        params.min_segments
    };
    let mut nu = nu_raw.max(params.min_segments).min(params.max_segments);
    let mut nv = nv_raw.max(params.min_segments).min(params.max_segments);

    // CHORD-HEIGHT (sagitta) criterion. The edge-length-driven `nu`/`nv` above
    // collapse to `min_segments` whenever `max_edge_length` is unset or large
    // (the chord-tolerance-only tessellation regime), because they divide a 3D
    // arc length by `max_edge` alone and never consult `chord_tolerance`. A
    // CURVED parametric direction then gets only `min_segments` segments — e.g.
    // a full cylinder lateral collapsed to nu=3, so its interior Steiner rows
    // chorded 120° of the circle each, folding the wall across its own interior
    // and under-measuring the enclosed volume by ~40% (and starving a
    // NURBS-loft wall's per-station rings). The standard CAD density control is
    // the sagitta: refine a direction until the chord between consecutive
    // samples deviates from the true surface by ≤ `chord_tolerance`. This is
    // measured GEOMETRICALLY (no analytic radius needed, so it is exact for any
    // NURBS / ruled / analytic surface) and folded in via `max`, so a genuinely
    // STRAIGHT direction (zero sagitta — a cylinder/cone generator) still needs
    // only `min_segments` and the developable economy is preserved.
    let nu_chord = chord_segments(surface, params, true, u_lo, u_hi, &[v_lo, v_mid, v_hi]);
    let nv_chord = chord_segments(surface, params, false, v_lo, v_hi, &[u_lo, u_mid, u_hi]);
    nu = nu.max(nu_chord).min(params.max_segments);
    nv = nv.max(nv_chord).min(params.max_segments);

    // ANGLE criterion. A face's boundary edges are sampled so that no segment
    // turns by more than `max_angle_deviation` (edge_cache); the interior grid
    // must honour the same limit or the wall between two finely sampled
    // boundary circles is chorded by the coarse interior rows. The angle is
    // scale-free, so it bounds the error relative to the FEATURE: the
    // size-floored chord and edge length alone gave a Ø2 bore in an 80 mm
    // plate 13 interior segments against 315 on its boundary, and 2.2 % of
    // the bore's volume went missing.
    let nu_angle = angle_segments(surface, params, true, u_lo, u_hi, &[v_lo, v_mid, v_hi]);
    let nv_angle = angle_segments(surface, params, false, v_lo, v_hi, &[u_lo, u_mid, u_hi]);
    nu = nu.max(nu_angle).min(params.max_segments);
    nv = nv.max(nv_angle).min(params.max_segments);
    if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
        eprintln!(
            "[curved-cdt]   steiner grid: bbox=({u_lo:.3},{u_hi:.3},{v_lo:.3},{v_hi:.3}) nu={nu} (chord {nu_chord}) nv={nv} (chord {nv_chord})"
        );
    }

    // Developable-direction collapse (TESS-PERF / BOOL #86). `nu`/`nv` above
    // are driven by raw 3D arc length (`d*_3d / max_edge_length`), so a
    // parametric direction that is geometrically STRAIGHT — a cylinder or cone
    // generator, any ruled/developable axis — is still gridded to the edge-
    // length cap even though every interior sample along it is COLLINEAR and
    // adds no shape (a r9×h20 cylinder wall seeded a 100×100 ≈ 20k-vertex grid).
    // Collapse such a direction to `min_segments`: geometry-preserving (the
    // removed rows/columns are collinear, so boundary, validity, watertightness
    // and normals are unchanged) and the now-elongated interior triangles are
    // ACCEPTED downstream because developable surfaces skip Ruppert refinement
    // entirely (`refine_to_convergence` fast-path; the skinny scan's
    // `triangle_fails_fidelity` gate is the developable-only backstop) —
    // without that, refinement re-added the rows, which is why this collapse
    // alone (earlier attempt) only cut ~20%.
    // The sagitta criterion above already returns `min_segments` for a straight
    // direction, so this is a belt-and-braces clamp that also neutralises any
    // sampling noise in the chord measure for an exactly-collinear chain.
    let pos =
        |u: f64, v: f64| -> Option<Point3> { surface.evaluate_full(u, v).ok().map(|e| e.position) };
    let straight_chain = |a: Option<Point3>, m: Option<Point3>, b: Option<Point3>| -> bool {
        match (a, m, b) {
            (Some(a), Some(m), Some(b)) => {
                let mid = Point3::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5, (a.z + b.z) * 0.5);
                (m - mid).magnitude() <= params.chord_tolerance.max(1e-9)
            }
            _ => false,
        }
    };
    // u straight ⇔ every iso-v line (lo/mid/hi) is straight in u; v likewise.
    let u_straight = [v_lo, v_mid, v_hi]
        .iter()
        .all(|&v| straight_chain(pos(u_lo, v), pos(u_mid, v), pos(u_hi, v)));
    let v_straight = surface.rulings_along_v()
        || [u_lo, u_mid, u_hi]
            .iter()
            .all(|&u| straight_chain(pos(u, v_lo), pos(u, v_mid), pos(u, v_hi)));
    // SCOPE, not idea. The collapse is right for a hole-free lateral: every
    // interior sample along a straight generator is collinear, adds no shape,
    // and the elongated triangles it leaves are safe because nothing can
    // connect ACROSS the face — the only vertices are on the outer rim, and a
    // rim-to-rim chord is short.
    //
    // A TRIMMED lateral breaks that. Interior loops put vertices in the middle
    // of the face, and with the u-grid collapsed to `min_segments` there is
    // nothing between them for the Delaunay criterion to prefer: on a hollow
    // skirt with one cross bore, the CDT joined a vertex on one breakout
    // straight to a vertex on the antipodal breakout — du = pi, an 86mm chord
    // through the middle of a part of radius 43, 90 degrees off the true
    // normal. That is the `worst_aspect_ratio` 456.2 the piston certifies with.
    //
    // Restoring the grid on trimmed faces does not merely give refinement a
    // chance to repair the chord — it makes the chord UNSELECTABLE, because a
    // candidate spanning half the period has a circumcircle containing dozens
    // of grid vertices and Delaunay rejects it locally. The initial
    // triangulation is chord-faithful by construction, which is what the
    // collapse's own comment claimed already held.
    //
    // Deliberately NOT fixed by re-enabling refinement for developables: a
    // chord scan fires on ordinary cylinders wherever R*du exceeds tolerance
    // and multiplies triangles on the most common primitive in the kernel.
    // This predicate leaves the untrimmed wall byte-identical.
    // Restoring only the PERIODIC direction was tried and measured: it reverts
    // the fix completely (11600 tris, aspect 456.2, 4 wings — identical to no
    // fix at all), because `effective_period_u_tess` reports None for this
    // face. The narrower predicate was a guess about the data that the data
    // refused, so the gate stays on trimming alone.
    //
    // The collapse overrides the edge-length and chord counts, never the
    // ANGLE count: "straight" is read by the chord, and a whole turn of a
    // rod thinner than the chord reads straight (the start, middle and end
    // of a full period stand within a diameter of each other), yet its
    // tangent turns all the way round. Collapsing that direction to
    // `min_segments` left a 0.0036 mm rod's wall 8 columns round against
    // its rim's 400 samples, 8.7 % short in volume. A genuinely straight
    // direction turns by nothing, its angle count is `min_segments`, and
    // the collapse is as before.
    let trimmed = !inner_polygons.is_empty();
    if u_straight && !trimmed {
        nu = params.min_segments.max(nu_angle);
    }
    if v_straight && !trimmed {
        nv = params.min_segments.max(nv_angle);
    }
    if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
        eprintln!(
            "[curved-cdt]   collapse: u_straight={u_straight} v_straight={v_straight} → nu={nu} nv={nv}; probe pos(u_mid,v_lo)={:?}",
            pos(u_mid, v_lo)
        );
    }
    let (u_hi, u_span) = u_all;
    nu = nu.saturating_mul(turns);

    // Keep-out band around every constraint edge: a Steiner point that lands
    // ON a fixed (boundary) segment makes the `cdt` crate reject the whole
    // triangulation as `PointOnFixedEdge`. The bbox-boundary skip below guards
    // the axis-aligned outer trim, but an INNER loop (a hole — e.g. an off-axis
    // cylinder's window) sits in the bbox interior, so a grid row/column
    // coincident with a hole edge would collide. Reject any candidate within a
    // quarter-cell of any inner-polygon edge.
    let u_cell = u_span / (nu as f64);
    let v_cell = v_span / (nv as f64);
    let keepout = 0.25 * u_cell.min(v_cell);
    // Indexed once per face: a query visits the segments near it, not every
    // segment of every loop (see `trim_index`).
    let hole_refs: Vec<&[(f64, f64)]> = inner_polygons.iter().map(Vec::as_slice).collect();
    let domain = TrimIndex::new(outer_polygon, &hole_refs);
    let holes_only = match hole_refs.split_first() {
        Some((first, rest)) => Some(TrimIndex::new(first, rest)),
        None => None,
    };
    let outer_only = TrimIndex::new(outer_polygon, &[]);
    let near_inner_edge =
        |u: f64, v: f64| -> bool { holes_only.as_ref().is_some_and(|h| h.near((u, v), keepout)) };
    // The OUTER boundary too: a notched face's outer loop runs through the
    // middle of its box, and a grid column can land ON one of its segments
    // (CADGenBench part 116: a point on a cylinder's straight rail, 7e-15
    // off it, joined its two neighbours along the rail into a zero-area
    // facet). The bbox-boundary skip below only guards a rectangular trim.
    let near_outer_edge = |u: f64, v: f64| -> bool { outer_only.near((u, v), keepout) };

    // Generate interior grid (skip the four corners so we don't
    // collide with boundary samples that may sit on the bbox edge).
    let mut candidates: Vec<(f64, f64)> = Vec::with_capacity((nu + 1) * (nv + 1));
    for j in 0..=nv {
        let v = v_lo + (j as f64) * v_span / (nv as f64);
        for i in 0..=nu {
            let u = u_lo + (i as f64) * u_span / (nu as f64);
            // Skip the entire bbox boundary (corners + edges). Grid
            // points on `u = u_lo`, `u = u_hi`, `v = v_lo`, or
            // `v = v_hi` collide with the projected outer polygon's
            // constraint segments when the outer trim is axis-aligned
            // with the bbox (the common case for rectangular faces).
            // The `cdt` crate rejects Steiner points coincident with
            // a fixed-edge interior as `PointOnFixedEdge`. Filtering
            // all boundary points keeps Steiner strictly interior to
            // the bbox; the polygon-winding test downstream then
            // additionally rejects points outside the actual outer
            // polygon (when the polygon differs from its bbox).
            let on_boundary = i == 0 || i == nu || j == 0 || j == nv;
            if on_boundary {
                continue;
            }
            // Inside-outer, outside-every-inner test against the
            // **projected** polygons from Step 0 (not
            // `point_inside_face_uv`, which would re-project and risk
            // drift).
            if !domain.inside((u, v)) {
                continue;
            }
            if near_inner_edge(u, v) || near_outer_edge(u, v) {
                continue;
            }
            candidates.push((u, v));
        }
    }

    // TRIM-ALIGNED rows. The developable v-collapse (nv → min_segments) leaves the
    // interior grid too sparse in v to follow a TRIMMED boundary: where the outer
    // (or an inner) loop has vertices at intermediate heights — a bore interrupted
    // by a pocket/slot — the CDT has no interior point to connect those heights to
    // and bridges the gap with a single diameter-spanning triangle (the bore
    // "wing": aspect ~98 vs the developable norm ~20). Seed an interior row of
    // u-samples at each DISTINCT intermediate boundary height so the grid follows
    // the trim and the CDT produces well-shaped local triangles instead of a
    // bridge. Bounded — only the heights the boundary actually introduces, deduped
    // — and strictly interior (keepout from every boundary edge) so no Steiner
    // lands on a fixed edge. A no-op on a clean rectangular wall (no intermediate
    // heights), so the lean clean-cylinder mesh is unchanged.
    let v_eps = v_span * 1e-3;
    // Grid-row keepout (Task 4C sliver factory). A boundary vertex whose
    // TRUE height coincides with a main grid row projects with
    // `closest_point` solver noise (~1e-7), so its trim row would run
    // PARALLEL to the grid row at a sub-cell offset, sharing the exact
    // same u columns — the CDT then triangulates the empty micro-strip
    // between the two rows as degenerate ribbons (measured: 276
    // slivers at 0.001° on the bicubic bump fixture, rows 7.6e-7
    // apart). A trim height within a quarter cell of a grid row is
    // already served by that row (worst local aspect ~4, versus the
    // ~98 bridge the trim rows exist to prevent), so skip it. Quarter
    // cell matches the constraint-edge keepout philosophy above.
    //
    // MEASURE THE RIBBON IN 3D, NOT IN v (Task 34b). "Already served, worst
    // local aspect ~4" is a statement about the ribbon between the trim height
    // and the grid row: it is `dv` tall and one u-column wide, so its 3D aspect
    // is `u_cell_3d / dv_3d`, and the height at which it stops being degenerate
    // is `0.25 * u_cell * du_mag / dv_mag`. A quarter of a v-cell is the same
    // number only while the two cells are 3D-comparable — which the
    // DEVELOPABLE COLLAPSE above deliberately breaks: it sets `nv =
    // min_segments`, so on a r10 h20 wall a quarter cell became 1.667 mm of
    // height and swallowed the trim rows the boundary genuinely needed.
    // Measured: a seam-straddling window absorbed into the wall's OUTER loop
    // (Task 34) puts boundary vertices at v = 6 and v = 14 with grid rows at
    // 6.667 and 13.333; both were skipped as "already served", the CDT then had
    // no interior point at the window's own heights and fanned the window's
    // corner vertices across the whole period — chart-valid triangles (the
    // chart triangulation's area was exactly the polygon's, 120.788624) that
    // lift to 3D blades spanning up to 2.02 rad, 87.6 deg off the true normal,
    // and sum to 1477.55 mm2 against a 1207.89 mm2 wall.
    // Taking the MIN of the two thresholds is never WORSE than the old rule:
    // the threshold can only shrink, so no height the old rule admitted is
    // newly rejected, and a face whose grid is not collapsed (u and v cells
    // 3D-comparable) is untouched. It is NOT literally "only ever adds rows",
    // and two limits are worth naming rather than discovering later. First, the
    // TRIM-ROW BUDGET below thins a dense height set to an evenly spaced
    // subset, so a larger admitted set can re-select DIFFERENT heights. Second,
    // `du_mag` is sampled at the chart CENTRE, so on a cone it is the MEAN
    // radius: at the narrow end the true `u_cell_3d` is smaller than this
    // estimate, the keepout is correspondingly too large, and a trim height
    // there can still be skipped exactly as before.
    let u_cell_in_v = if dv_mag > 1e-12 && du_mag.is_finite() {
        u_cell * du_mag / dv_mag
    } else {
        v_cell
    };
    let v_row_keepout = (0.25 * v_cell).min(0.25 * u_cell_in_v);
    let near_grid_row = |v: f64| -> bool {
        let rel = (v - v_lo) / v_span * (nv as f64);
        (rel - rel.round()).abs() * v_cell < v_row_keepout
    };
    // Distinct trim heights, `v_eps` apart. Sorted then swept: the
    // keep-if-far-from-every-kept-height scan this replaces was quadratic in
    // the boundary (a curved trim has a distinct height at nearly every
    // sample). Same rule -- a height is kept when no kept height is within
    // `v_eps` -- applied in ascending order.
    let mut heights: Vec<f64> = std::iter::once(outer_polygon)
        .chain(inner_polygons.iter().map(|p| p.as_slice()))
        .flat_map(|poly| poly.iter().map(|&(_, v)| v))
        .filter(|&v| v > v_lo + v_eps && v < v_hi - v_eps && !near_grid_row(v))
        .collect();
    heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut trim_vs: Vec<f64> = Vec::with_capacity(heights.len());
    for v in heights {
        if trim_vs.last().is_none_or(|&t| v - t >= v_eps) {
            trim_vs.push(v);
        }
    }
    // TRIM-ROW BUDGET (#35 Slices 2-3). The rows above were designed for
    // FLAT trim features — a slot/pocket introduces a handful of distinct
    // heights. A CURVED trim boundary (the cyl-cyl quartic ovals; any wavy
    // marched trim) has a distinct height at nearly EVERY boundary sample,
    // so the unbounded per-height row seeding degenerated into an
    // O(boundary × nu) Steiner flood (measured: a cross-drilled r30 wall at
    // display quality seeded 3992 Steiner points → 8684 triangles vs the
    // 798-clean contract of `trimmed_full_wrap_cylinder_has_no_refinement_
    // explosion`). Thin dense height sets to an evenly-spaced budget: the
    // rows' purpose — breaking diameter-spanning bridge triangles — needs
    // rows at the SCALE of the trim feature, not at boundary-sample pitch.
    // Slots/pockets (≤ budget heights) are untouched; on developables the
    // ruled v-direction makes enclosed volume insensitive to row thinning,
    // and doubly-curved surfaces still run Ruppert refinement, which
    // re-adds interior points wherever fidelity demands them.
    // Budget scales with the angular grid (rows cost ~nu candidates each,
    // and the useful row pitch tracks the u-resolution): display-quality
    // params (nu ≈ 100) keep ≤16 rows — the measured 798-clean regime —
    // while dense verification meshes (nu 200-800) retain proportional
    // v-resolution along curved trims.
    let trim_row_budget = (nu / 6).max(16);
    if trim_vs.len() > trim_row_budget {
        trim_vs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = trim_vs.len();
        trim_vs = (0..trim_row_budget)
            .map(|k| trim_vs[k * (n - 1) / (trim_row_budget - 1)])
            .collect();
        trim_vs.dedup_by(|a, b| (*a - *b).abs() < v_eps);
    }
    // A thread's flank is refined wherever it needs points. A row at a height
    // its run-out reaches would go round all of its turns for the one that
    // runs out.
    if flank {
        trim_vs.clear();
    }
    for &v in &trim_vs {
        for i in 1..nu {
            let u = u_lo + (i as f64) * u_span / (nu as f64);
            if !domain.inside((u, v)) {
                continue;
            }
            if near_outer_edge(u, v) || near_inner_edge(u, v) {
                continue;
            }
            candidates.push((u, v));
        }
    }

    candidates
}

/// Step 3 — assemble pts2d (`outer_uv ++ each inner_uv ++ steiner`)
/// and contours (one closed contour per loop, last index repeats
/// first), then triangulate (see [`triangulate_trimmed_domain`]).
///
/// Returns the assembled point list (so Step 5 can index into it
/// when emitting the mesh) and the resulting triangle index triples.
///
/// A crossing outline returns `Err(OutlineCrossesItself)`; a point set
/// the triangulator cannot represent returns `Err(CdtFailed(_))`.
pub(crate) fn run_cdt(
    outer_uv: &[(f64, f64)],
    inner_uvs: &[Vec<(f64, f64)>],
    steiner: &[(f64, f64)],
) -> Result<(Vec<(f64, f64)>, Vec<[usize; 3]>), CurvedCdtError> {
    let mut pts2d: Vec<(f64, f64)> = Vec::with_capacity(
        outer_uv.len() + inner_uvs.iter().map(|p| p.len()).sum::<usize>() + steiner.len(),
    );
    let mut contours: Vec<Vec<usize>> = Vec::with_capacity(1 + inner_uvs.len());

    // Outer contour.
    let outer_start = pts2d.len();
    pts2d.extend_from_slice(outer_uv);
    let outer_end = pts2d.len();
    if outer_end - outer_start < 3 {
        return Err(CurvedCdtError::DegenerateLoop);
    }
    let outer_contour: Vec<usize> = (outer_start..outer_end)
        .chain(std::iter::once(outer_start))
        .collect();
    contours.push(outer_contour);

    // Inner contours.
    for inner in inner_uvs {
        let s = pts2d.len();
        pts2d.extend_from_slice(inner);
        let e = pts2d.len();
        if e - s < 3 {
            // Skip degenerate inner; outer remains valid.
            continue;
        }
        let inner_contour: Vec<usize> = (s..e).chain(std::iter::once(s)).collect();
        contours.push(inner_contour);
    }

    // Steiner points are added to pts2d but NOT to any contour;
    // CDT treats them as floating constraint anchors.
    pts2d.extend_from_slice(steiner);

    // ── Constraint sanitiser (curved-CDT robustness) ───────────────────────
    // The `cdt` crate `assert!`s "failed to create fixed edge" whenever two of
    // the points it is given are coincident — it dedups them, and if either was
    // a fixed-edge (contour) endpoint the edge collapses to a point. This is the
    // dominant curved-CDT failure on a TRIMMED cylinder — a bore interrupted by
    // a pocket — where shared boundary vertices (and steiner anchors landing on
    // them) project to identical UV (panic trace: `on_outer_edge=0`,
    // `dup_pairs≫0`, `min_pair_dist≈1e-16`). Unsanitised it panicked → the
    // catch_unwind fallback produced the skewed "scribble" at the junction.
    //
    // Fix: build a COMPACT, duplicate-free point set for `cdt` by welding
    // coincident points to their FIRST occurrence — which (because `pts2d` is
    // laid out outer | inner | steiner) is a *boundary* sample whenever one
    // coincides, so the watertight cached-sample contract is preserved. Remap
    // the contours onto the compact set, run `cdt` on it, then map the output
    // triangle indices BACK to the original `pts2d` layout so the downstream
    // boundary/steiner index→3D resolution is unchanged.
    const WELD_UV: f64 = 1e-9;
    let mut canon: FxHashMap<(i64, i64), usize> =
        FxHashMap::with_capacity_and_hasher(pts2d.len(), Default::default());
    let mut orig_to_compact: Vec<usize> = Vec::with_capacity(pts2d.len());
    let mut compact_to_orig: Vec<usize> = Vec::new();
    let mut compact_pts: Vec<(f64, f64)> = Vec::new();
    for (i, &p) in pts2d.iter().enumerate() {
        let k = (
            (p.0 / WELD_UV).round() as i64,
            (p.1 / WELD_UV).round() as i64,
        );
        let c = *canon.entry(k).or_insert_with(|| {
            compact_to_orig.push(i);
            compact_pts.push(p);
            compact_pts.len() - 1
        });
        orig_to_compact.push(c);
    }
    let mut compact_contours: Vec<Vec<usize>> = Vec::with_capacity(contours.len());
    for (ci, c) in contours.iter().enumerate() {
        // Remap and drop consecutive duplicates (contours are stored closed,
        // i.e. last == first).
        let mut rc: Vec<usize> = Vec::with_capacity(c.len());
        for &vi in c {
            let r = orig_to_compact[vi];
            if rc.last() != Some(&r) {
                rc.push(r);
            }
        }
        if rc.len() >= 2 && rc.first() == rc.last() {
            rc.pop();
        }
        if rc.len() < 3 {
            if ci == 0 {
                return Err(CurvedCdtError::DegenerateLoop);
            }
            continue; // inner loop collapsed by welding — drop it
        }
        let first = rc[0];
        rc.push(first); // re-close
        compact_contours.push(rc);
    }

    // Constrained Delaunay triangulation of the compact set (spade, exact
    // predicates). A point lying exactly on another boundary segment -- a hole
    // touching the outer loop, a loop pinched at a point -- is a valid trim:
    // the segment is split AT THAT EXISTING VERTEX, so no new point appears.
    // Two segments that properly cross are a conflict, reported, and the face
    // is refused (see `OutlineCrossesItself`). `catch_unwind` is a backstop
    // only; spade reports bad input as values.
    // Compact indices are assigned in input order, so the boundary samples
    // (outer | inners) come first and the free (Steiner) points after them.
    let boundary_orig = pts2d.len() - steiner.len();
    let first_free = compact_to_orig.partition_point(|&o| o < boundary_orig);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        triangulate_trimmed_domain(&compact_pts, &compact_contours, first_free)
    }));
    match outcome {
        Ok(Ok(tris)) => {
            // Map compact indices back to the original `pts2d` layout so the
            // caller's boundary/steiner resolution still applies.
            let triangles: Vec<[usize; 3]> = tris
                .into_iter()
                .map(|[a, b, c]| [compact_to_orig[a], compact_to_orig[b], compact_to_orig[c]])
                .collect();
            Ok((pts2d, triangles))
        }
        Ok(Err(e)) => {
            if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
                eprintln!(
                    "[tess] run_cdt refused: {e} | pts={} outer={} steiner={}",
                    pts2d.len(),
                    outer_uv.len(),
                    steiner.len()
                );
            }
            Err(e)
        }
        Err(_) => Err(CurvedCdtError::CdtPanicked),
    }
}

/// Triangulate the region bounded by `contours` (closed index loops into
/// `pts`, last index repeating the first; the first is the outer loop, the
/// rest holes) with the remaining points as interior vertices.
///
/// Returns counter-clockwise triangles as indices into `pts`. `pts` must be
/// free of exact duplicates (the caller welds them), so the triangulator's
/// vertex handles coincide with `pts` indices; that is checked, not assumed.
/// `pts[first_free..]` are free interior points (Steiner); the rest are
/// boundary samples.
///
/// A free point lying exactly on a boundary segment would split it: the
/// split vertex is not one of that edge's cached samples, so the
/// neighbouring face would meet a crack there. Such points are dropped and
/// the domain triangulated again; the result keeps every boundary segment
/// as one mesh edge. (A BOUNDARY sample on another segment -- a hole
/// touching the outer loop -- is real geometry and splits it legitimately.)
///
/// Which triangles are inside is decided by parity across boundary
/// segments: walking from the unbounded outside, every boundary segment
/// crossed toggles inside/outside. For loops that do not cross (crossings
/// are refused before this point) that is exactly "inside the outer loop
/// and outside every hole", independent of each loop's orientation, and it
/// costs one pass over the triangles.
fn triangulate_trimmed_domain(
    pts: &[(f64, f64)],
    contours: &[Vec<usize>],
    first_free: usize,
) -> Result<Vec<[usize; 3]>, CurvedCdtError> {
    let mut segments: Vec<[usize; 2]> = Vec::new();
    for c in contours {
        for w in c.windows(2) {
            if w[0] != w[1] {
                segments.push([w[0], w[1]]);
            }
        }
    }
    let first = triangulate_segments(pts, &segments)?;
    let overlapping = segments_overlapping_others(pts, &segments, first_free, &first.1);
    if overlapping > 0 {
        return Err(CurvedCdtError::OutlineOverlapsItself {
            segments: overlapping,
        });
    }
    let on_boundary = free_points_splitting_segments(pts, &segments, first_free, &first.1);
    if std::env::var("ROSHERA_TESS_TRACE").is_ok() && !first.1.is_empty() {
        let shown: Vec<_> = first
            .1
            .iter()
            .take(4)
            .map(|&k| {
                let [a, b] = segments[k];
                (a, b, pts[a], pts[b])
            })
            .collect();
        eprintln!(
            "[tess] {} of {} boundary segments split ({} by free points) e.g. {:?}",
            first.1.len(),
            segments.len(),
            on_boundary.len(),
            shown
        );
    }
    if on_boundary.is_empty() {
        return Ok(first.0);
    }
    // Drop the offending free points and triangulate again; map back.
    let kept: Vec<usize> = (0..pts.len())
        .filter(|i| !on_boundary.contains(i))
        .collect();
    let mut old_to_new = vec![usize::MAX; pts.len()];
    for (new, &old) in kept.iter().enumerate() {
        old_to_new[old] = new;
    }
    let kept_pts: Vec<(f64, f64)> = kept.iter().map(|&i| pts[i]).collect();
    let kept_segments: Vec<[usize; 2]> = segments
        .iter()
        .map(|&[a, b]| [old_to_new[a], old_to_new[b]])
        .collect();
    let (tris, missing) = triangulate_segments(&kept_pts, &kept_segments)?;
    if !free_points_splitting_segments(&kept_pts, &kept_segments, first_free, &missing).is_empty() {
        return Err(CurvedCdtError::DegenerateLoop);
    }
    Ok(tris.into_iter().map(|t| t.map(|i| kept[i])).collect())
}

/// How many of the `missing` (split) boundary segments another boundary
/// segment runs along -- an overlap of positive length, not a touch at a
/// point. A boundary sample lying on segment `k` whose own next sample also
/// lies on `k` means the loop walks along `k`: a doubled-back outline. A
/// sample on `k` whose neighbours leave it (a hole touching the outer loop
/// at a vertex) is a legitimate touch and is not counted.
fn segments_overlapping_others(
    pts: &[(f64, f64)],
    segments: &[[usize; 2]],
    first_free: usize,
    missing: &[usize],
) -> usize {
    if missing.is_empty() {
        return 0;
    }
    let mut next: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
    for &[a, b] in segments {
        next.entry(a).or_default().push(b);
    }
    let mut count = 0;
    for &k in missing {
        let [a, b] = segments[k];
        let (pa, pb) = (pts[a], pts[b]);
        let len = ((pb.0 - pa.0).powi(2) + (pb.1 - pa.1).powi(2)).sqrt();
        let tol = 1e-9 * len.max(f64::MIN_POSITIVE);
        let on = |i: usize| point_segment_distance_uv(pts[i], pa, pb) <= tol;
        let doubled = (0..first_free.min(pts.len())).any(|c| {
            c != a
                && c != b
                && on(c)
                && next
                    .get(&c)
                    .is_some_and(|ns| ns.iter().any(|&n| n != c && on(n)))
        });
        if doubled {
            count += 1;
        }
    }
    count
}

/// Free points (index `>= first_free`) lying on one of the `missing`
/// boundary segments -- segments the triangulation split instead of
/// keeping whole.
fn free_points_splitting_segments(
    pts: &[(f64, f64)],
    segments: &[[usize; 2]],
    first_free: usize,
    missing: &[usize],
) -> Vec<usize> {
    let mut out = Vec::new();
    for &k in missing {
        let [a, b] = segments[k];
        let (pa, pb) = (pts[a], pts[b]);
        let len = ((pb.0 - pa.0).powi(2) + (pb.1 - pa.1).powi(2)).sqrt();
        for (i, &q) in pts.iter().enumerate().skip(first_free) {
            if point_segment_distance_uv(q, pa, pb) <= 1e-9 * len.max(f64::MIN_POSITIVE) {
                out.push(i);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// One constrained triangulation of `pts` with `segments` as boundary,
/// keeping the triangles inside. Also returns the indices of segments the
/// triangulation did not keep as single edges (split by a point on them).
pub(crate) fn triangulate_segments(
    pts: &[(f64, f64)],
    segments: &[[usize; 2]],
) -> Result<(Vec<[usize; 3]>, Vec<usize>), CurvedCdtError> {
    use spade::handles::FixedVertexHandle;
    use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};

    // A coordinate that is not zero but smaller than the triangulator can
    // represent (2^-142) is refused outright (`TooSmall`). Such a value is
    // rounding noise on a boundary sample that sits ON a chart axis: a
    // cylinder face whose lowest edge is at v = 0 projected one sample a
    // denormal away from it, the whole face was refused, and it fell back to the
    // untrimmed grid -- a band covering what is not the face, crossing its
    // neighbour (CADGenBench part 243, face 53: the wedge where a thread
    // runs out). It is zero, and is handed over as zero.
    let vertices: Vec<Point2<f64>> = pts
        .iter()
        .map(|&(u, v)| spade::mitigate_underflow(Point2::new(u, v)))
        .collect();
    let segments = segments.to_vec();
    let mut conflicts = 0usize;
    let cdt = ConstrainedDelaunayTriangulation::<Point2<f64>>::try_bulk_load_cdt(
        vertices,
        segments.clone(),
        |_| conflicts += 1,
    )
    .map_err(CurvedCdtError::CdtFailed)?;
    if conflicts > 0 {
        if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
            // Name the crossing boundary segments (index pairs and uv ends).
            let cross = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
                (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
            };
            for (i, &[a, b]) in segments.iter().enumerate() {
                for &[c, d] in segments.iter().skip(i + 1) {
                    if a == c || a == d || b == c || b == d {
                        continue;
                    }
                    let (pa, pb, pc, pd) = (pts[a], pts[b], pts[c], pts[d]);
                    if cross(pa, pb, pc) * cross(pa, pb, pd) < 0.0
                        && cross(pc, pd, pa) * cross(pc, pd, pb) < 0.0
                    {
                        eprintln!(
                            "[tess] crossing: seg {a}-{b} {pa:?}->{pb:?} x seg {c}-{d} {pc:?}->{pd:?}"
                        );
                    }
                }
            }
        }
        return Err(CurvedCdtError::OutlineCrossesItself { conflicts });
    }
    if cdt.num_vertices() != pts.len() {
        // A duplicate slipped past the weld: handles no longer match indices.
        return Err(CurvedCdtError::DegenerateLoop);
    }

    // Flood fill from the outside: a triangle on the convex hull is inside
    // exactly when its hull edge is a boundary segment.
    let mut inside: Vec<Option<bool>> = vec![None; cdt.num_all_faces()];
    let mut stack: Vec<(
        spade::handles::FixedFaceHandle<spade::handles::InnerTag>,
        bool,
    )> = Vec::new();
    for face in cdt.inner_faces() {
        for e in face.adjacent_edges() {
            if e.rev().face().is_outer() {
                stack.push((face.fix(), cdt.is_constraint_edge(e.as_undirected().fix())));
                break;
            }
        }
    }
    while let Some((f, state)) = stack.pop() {
        let slot = &mut inside[f.index()];
        if slot.is_some() {
            continue;
        }
        *slot = Some(state);
        for e in cdt.face(f).adjacent_edges() {
            if let Some(next) = e.rev().face().as_inner() {
                if inside[next.fix().index()].is_none() {
                    let crossed = cdt.is_constraint_edge(e.as_undirected().fix());
                    stack.push((next.fix(), state != crossed));
                }
            }
        }
    }

    let triangles: Vec<[usize; 3]> = cdt
        .inner_faces()
        .filter(|f| inside[f.fix().index()] == Some(true))
        .map(|f| f.vertices().map(|v| v.fix().index()))
        .collect();
    if triangles.is_empty() {
        return Err(CurvedCdtError::DegenerateLoop);
    }
    let missing: Vec<usize> = segments
        .iter()
        .enumerate()
        .filter(|(_, &[a, b])| {
            cdt.get_edge_from_neighbors(
                FixedVertexHandle::from_index(a),
                FixedVertexHandle::from_index(b),
            )
            .is_none()
        })
        .map(|(k, _)| k)
        .collect();
    Ok((triangles, missing))
}

/// Resolve the 3D position for a CDT-output point at index `i` in
/// the assembled `pts2d` array. Boundary indices (outer + inners)
/// must come from the cached 3D samples — this is the shared-edge
/// coherence contract. Interior (Steiner / refinement) indices are
/// lifted via `surface.point_at`.
///
/// Returns `Err(ProjectionFailed)` if `surface.point_at` fails on an
/// interior point.
fn resolve_position_3d<S: MeshChart + ?Sized>(
    i: usize,
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    pts2d: &[(f64, f64)],
    surface: &S,
) -> Result<Point3, CurvedCdtError> {
    // pts2d layout (matches run_cdt's append order):
    //   [0 .. outer.len())                              → outer boundary
    //   [outer.len() .. outer.len() + inner_k.len())    → inner k boundary
    //   [boundary_total ..)                             → Steiner / refinement
    let outer_n = outer.points_3d.len();
    if i < outer_n {
        return Ok(outer.points_3d[i]);
    }
    let mut cursor = outer_n;
    for inner in inners {
        let inner_n = inner.points_3d.len();
        if i < cursor + inner_n {
            return Ok(inner.points_3d[i - cursor]);
        }
        cursor += inner_n;
    }
    // Interior point — lift through the surface.
    let (u, v) = pts2d[i];
    surface
        .point_at(u, v)
        .map_err(|_| CurvedCdtError::ProjectionFailed)
}

/// Per-triangle geometric-fidelity test: does the surface deviate from
/// the flat triangle (chord error) or do the corner normals diverge
/// (normal deviation) beyond tolerance? This is the ONLY thing a CAD
/// display/export tessellation must satisfy — faithfulness of the facets
/// to the surface — and is surface-agnostic.
///
/// It is also the discriminator that keeps the skinny-triangle
/// (mesh-quality) refinement from exploding on DEVELOPABLE surfaces. A
/// cylinder or cone lateral is flat along its generator, so a long thin
/// triangle aligned with that direction has zero axial chord error and a
/// constant normal — it is geometrically PERFECT despite a high
/// radius-edge ratio. Refining it (Ruppert's quality criterion, meant for
/// FEA volume meshing, not surface display) only multiplies triangles: a
/// r9×h20 boss wall blew up to ~20k triangles / ~4 s, and the GWN boolean
/// classifier tessellates every operand, so chained builds appeared to
/// hang (BOOL #86, root cause). A sphere/torus sliver, by contrast, has
/// diverging corner normals and so still FAILS this test and is refined —
/// quality where it matters, none where it doesn't. Returns `false` on any
/// evaluation failure (treat as not-failing → do not force refinement).
#[allow(clippy::too_many_arguments)]
fn triangle_fails_fidelity<S: MeshChart + ?Sized>(
    tri: &[usize; 3],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    params: &TessellationParams,
) -> bool {
    let (ia, ib, ic) = (tri[0], tri[1], tri[2]);
    if ia >= pts2d.len() || ib >= pts2d.len() || ic >= pts2d.len() {
        return false;
    }
    let (pa, pb, pc) = match (
        resolve_position_3d(ia, outer, inners, pts2d, surface),
        resolve_position_3d(ib, outer, inners, pts2d, surface),
        resolve_position_3d(ic, outer, inners, pts2d, surface),
    ) {
        (Ok(a), Ok(b), Ok(c)) => (a, b, c),
        _ => return false,
    };
    let (ua, va) = pts2d[ia];
    let (ub, vb) = pts2d[ib];
    let (uc, vc) = pts2d[ic];
    let u_c = (ua + ub + uc) / 3.0;
    let v_c = (va + vb + vc) / 3.0;
    let p_centroid = match surface.point_at(u_c, v_c) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let e1 = pb - pa;
    let e2 = pc - pa;
    let plane_normal = match e1.cross(&e2).normalize() {
        Ok(n) => n,
        Err(_) => return false,
    };
    let plane_centroid = Point3::new(
        (pa.x + pb.x + pc.x) / 3.0,
        (pa.y + pb.y + pc.y) / 3.0,
        (pa.z + pb.z + pc.z) / 3.0,
    );
    let chord_error = (p_centroid - plane_centroid).dot(&plane_normal).abs();
    let normal_centroid = oriented_normal(surface, face, u_c, v_c).unwrap_or(plane_normal);
    let ang = |u: f64, v: f64| -> f64 {
        let n = oriented_normal(surface, face, u, v).unwrap_or(plane_normal);
        normal_centroid.dot(&n).clamp(-1.0, 1.0).acos()
    };
    let max_dev = ang(ua, va).max(ang(ub, vb)).max(ang(uc, vc));
    let chord_fail = params.chord_tolerance > 0.0 && chord_error > params.chord_tolerance;
    let angle_fail = params.max_angle_deviation > 0.0 && max_dev > params.max_angle_deviation;
    chord_fail || angle_fail
}

/// Whether a facet's own plane faces against the surface, judged as the
/// emitted mesh will be: a triangle counter-clockwise in the chart is
/// emitted facing `chart_sign`'s side of the surface's own normal, so with
/// `face_normal` the ORIENTED normal at the facet's centre (the surface
/// normal times `face_sign`) the two must agree. A sliver whose corner
/// normals all agree can still have its plane turned over -- an interior
/// point a hair inside a boundary lies beyond the chord of its two boundary
/// neighbours (CADGenBench part 142).
fn facet_turned_against_chart(
    corners_uv: [(f64, f64); 3],
    plane_normal: Vector3,
    face_normal: Vector3,
    chart_sign: i32,
    face_sign: f64,
) -> bool {
    let [a, b, c] = corners_uv;
    let area_uv = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    if area_uv == 0.0 {
        return false;
    }
    area_uv.signum() * f64::from(chart_sign) * face_sign * plane_normal.dot(&face_normal) < 0.0
}

/// Rounds of [`drop_points_under_turned_facets`].
const TURNED_FACET_PASSES: usize = 4;

/// Further rounds of [`drop_points_under_turned_facets`] taken only when the
/// first rounds leave facets turned: every round removes at least one point
/// beyond a boundary chord, so this bounds how deep a crowd of them is
/// cleared.
const TURNED_FACET_EXHAUST_PASSES: usize = 64;

/// The facets of `triangles` turned against the surface, with the interior
/// point to drop for each: the corner opposite the facet's longest 3D edge
/// (a sliver's middle point), when that corner is not a boundary point.
fn turned_facets<S: MeshChart + ?Sized>(
    triangles: &[[usize; 3]],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> (usize, std::collections::HashSet<(u64, u64)>) {
    let boundary = outer.points_3d.len() + inners.iter().map(|l| l.points_3d.len()).sum::<usize>();
    let mut turned = 0usize;
    let mut drop = std::collections::HashSet::new();
    for tri in triangles {
        let corners = (
            cache.position(tri[0], outer, inners, pts2d, surface),
            cache.position(tri[1], outer, inners, pts2d, surface),
            cache.position(tri[2], outer, inners, pts2d, surface),
        );
        let (Ok(p0), Ok(p1), Ok(p2)) = corners else {
            continue;
        };
        let Ok(n) = (p1 - p0).cross(&(p2 - p0)).normalize() else {
            continue;
        };
        let (a, b, c) = (pts2d[tri[0]], pts2d[tri[1]], pts2d[tri[2]]);
        // The same centroid the refinement scan evaluated: a cache hit.
        let (u, v) = ((a.0 + b.0 + c.0) / 3.0, (a.1 + b.1 + c.1) / 3.0);
        let Ok(face_normal) = cache.normal(surface, face, u, v) else {
            continue;
        };
        if !facet_turned_against_chart(
            [a, b, c],
            n,
            face_normal,
            chart_sign,
            face.orientation.sign(),
        ) {
            continue;
        }
        turned += 1;
        let lengths = [
            (p1 - p2).magnitude(),
            (p2 - p0).magnitude(),
            (p0 - p1).magnitude(),
        ];
        let mut k = 0;
        for j in 1..3 {
            if lengths[j] > lengths[k] {
                k = j;
            }
        }
        if tri[k] >= boundary {
            drop.insert(FidelityCache::key(pts2d[tri[k]]));
        }
    }
    (turned, drop)
}

/// A facet turned against the surface cannot be fixed by inserting a point:
/// it is a sliver whose middle corner -- an interior point a hair inside a
/// curved boundary -- lies beyond the chord of its two boundary neighbours
/// in 3D (CADGenBench part 142), and its circumcentre is outside the face.
/// The point itself is the defect, so it is removed and the face
/// re-triangulated; a round is kept only if it leaves fewer turned facets.
fn drop_points_under_turned_facets<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    inner_polygons: &[Vec<(f64, f64)>],
    pts2d: Vec<(f64, f64)>,
    triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> (Vec<(f64, f64)>, Vec<[usize; 3]>, usize) {
    let boundary = outer.points_3d.len() + inners.iter().map(|l| l.points_3d.len()).sum::<usize>();
    let (mut pts2d, mut triangles) = (pts2d, triangles);
    let (mut turned, mut drop) = turned_facets(
        &triangles, &pts2d, outer, inners, surface, face, chart_sign, cache,
    );
    for _ in 0..TURNED_FACET_PASSES {
        if turned == 0 || drop.is_empty() || boundary > pts2d.len() {
            break;
        }
        let steiner: Vec<(f64, f64)> = pts2d[boundary..]
            .iter()
            .copied()
            .filter(|&p| !drop.contains(&FidelityCache::key(p)))
            .collect();
        let Ok((next_pts, next_tris)) = run_cdt(&outer.points_uv, inner_polygons, &steiner) else {
            break;
        };
        let (next_turned, next_drop) = turned_facets(
            &next_tris, &next_pts, outer, inners, surface, face, chart_sign, cache,
        );
        if next_turned >= turned {
            break;
        }
        pts2d = next_pts;
        triangles = next_tris;
        turned = next_turned;
        drop = next_drop;
    }
    // Those rounds stop at the first one that does not leave fewer turned
    // facets. Where several interior points lie beyond the same boundary
    // chord -- refinement crowds a curved boundary it cannot make finer --
    // removing the nearest only hands the chord to the next, the count
    // stays where it was and the round was thrown away with the facets
    // still turned (CADGenBench parts 217 and 203). Only then are the
    // points under turned facets removed round after round, each of them a
    // point beyond a chord, until none is left to remove; the
    // triangulation with the fewest turned facets is kept, and the one
    // above stays unless a later one beats it.
    if turned > 0 && !drop.is_empty() && boundary <= pts2d.len() {
        let (mut round_pts, mut round_drop) = (pts2d.clone(), drop);
        for _round in 0..TURNED_FACET_EXHAUST_PASSES {
            let steiner: Vec<(f64, f64)> = round_pts[boundary..]
                .iter()
                .copied()
                .filter(|&p| !round_drop.contains(&FidelityCache::key(p)))
                .collect();
            let Ok((next_pts, next_tris)) = run_cdt(&outer.points_uv, inner_polygons, &steiner)
            else {
                break;
            };
            let (next_turned, next_drop) = turned_facets(
                &next_tris, &next_pts, outer, inners, surface, face, chart_sign, cache,
            );
            if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
                eprintln!(
                    "[turned] {} round {_round}: {} point(s) removed, {next_turned} facet(s) turned (best {turned})",
                    surface.type_name(),
                    round_drop.len()
                );
            }
            if next_turned < turned {
                pts2d = next_pts.clone();
                triangles = next_tris;
                turned = next_turned;
            }
            if next_turned == 0 || next_drop.is_empty() || boundary > next_pts.len() {
                break;
            }
            round_pts = next_pts;
            round_drop = next_drop;
        }
    }
    if std::env::var("ROSHERA_TESS_TRACE").is_ok() && turned > 0 {
        eprintln!(
            "[turned] {} {turned} of {} facet(s) still turned against the surface",
            surface.type_name(),
            triangles.len()
        );
    }
    (pts2d, triangles, turned)
}

/// Passes of [`flip_edges_under_turned_facets`].
const TURNED_FACET_FLIP_PASSES: usize = 4;

/// The least a facet made by swapping a diagonal must face its surface: the
/// cosine of the angle between its plane and the surface normal (60
/// degrees). A swap that only trades a turned sliver for a needle standing
/// nearly edge-on to the surface is no cure -- a stretched torus band has
/// such slivers by the dozen, each too thin to have a direction, and
/// swapping them made needles 2.6 mm long standing at 90 degrees
/// (CADGenBench part 149, which certified before and must still).
const FLIPPED_FACET_MIN_FACING: f64 = 0.5;

/// How squarely the facet `tri` faces its surface: the cosine of the angle
/// between its plane and the oriented surface normal at its centre, negative
/// when it faces against the surface (as [`turned_facets`] judges it);
/// `None` where it cannot be judged.
fn facet_facing<S: MeshChart + ?Sized>(
    tri: [usize; 3],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> Option<f64> {
    let p0 = cache.position(tri[0], outer, inners, pts2d, surface).ok()?;
    let p1 = cache.position(tri[1], outer, inners, pts2d, surface).ok()?;
    let p2 = cache.position(tri[2], outer, inners, pts2d, surface).ok()?;
    let n = (p1 - p0).cross(&(p2 - p0)).normalize().ok()?;
    let (a, b, c) = (pts2d[tri[0]], pts2d[tri[1]], pts2d[tri[2]]);
    let area_uv = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    if area_uv == 0.0 {
        return None;
    }
    let (u, v) = ((a.0 + b.0 + c.0) / 3.0, (a.1 + b.1 + c.1) / 3.0);
    let face_normal = cache.normal(surface, face, u, v).ok()?.normalize().ok()?;
    Some(area_uv.signum() * f64::from(chart_sign) * face.orientation.sign() * n.dot(&face_normal))
}

/// Whether the facet `tri` faces against the surface, as
/// [`turned_facets`] judges it; `None` where it cannot be judged.
fn facet_is_turned<S: MeshChart + ?Sized>(
    tri: [usize; 3],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> Option<bool> {
    let p0 = cache.position(tri[0], outer, inners, pts2d, surface).ok()?;
    let p1 = cache.position(tri[1], outer, inners, pts2d, surface).ok()?;
    let p2 = cache.position(tri[2], outer, inners, pts2d, surface).ok()?;
    let n = (p1 - p0).cross(&(p2 - p0)).normalize().ok()?;
    let (a, b, c) = (pts2d[tri[0]], pts2d[tri[1]], pts2d[tri[2]]);
    let (u, v) = ((a.0 + b.0 + c.0) / 3.0, (a.1 + b.1 + c.1) / 3.0);
    let face_normal = cache.normal(surface, face, u, v).ok()?;
    Some(facet_turned_against_chart(
        [a, b, c],
        n,
        face_normal,
        chart_sign,
        face.orientation.sign(),
    ))
}

/// A turned facet that removing points did not cure is a sliver lying along
/// its longest edge, its third corner a hair across that edge in 3D though
/// on the right side of it in the chart -- and that corner is a boundary
/// sample, or the last interior point near it (CADGenBench part 207: a
/// facet 0.0005 mm high at the pointed end of a blend patch). When the long
/// edge is an interior one, the facet across it and the sliver make a
/// quadrilateral, and its OTHER diagonal divides it into two facets that do
/// not lie along the long edge. The diagonal is swapped only when both new
/// facets keep the chart's winding and both face the surface squarely
/// ([`FLIPPED_FACET_MIN_FACING`]), so every swap leaves one turned facet
/// fewer and none standing edge-on; a facet whose long edge is a boundary
/// segment is left to the boundary resampling.
fn flip_edges_under_turned_facets<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    pts2d: &[(f64, f64)],
    mut triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> (Vec<[usize; 3]>, usize) {
    let area_uv = |t: [usize; 3]| {
        let (a, b, c) = (pts2d[t[0]], pts2d[t[1]], pts2d[t[2]]);
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    for _pass in 0..TURNED_FACET_FLIP_PASSES {
        let mut users: FxHashMap<(usize, usize), Vec<usize>> = FxHashMap::default();
        for (t, tri) in triangles.iter().enumerate() {
            for k in 0..3 {
                users
                    .entry(edge_key(tri[k], tri[(k + 1) % 3]))
                    .or_default()
                    .push(t);
            }
        }
        let mut changed: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for t in 0..triangles.len() {
            if changed.contains(&t) {
                continue;
            }
            let tri = triangles[t];
            if facet_is_turned(tri, pts2d, outer, inners, surface, face, chart_sign, cache)
                != Some(true)
            {
                continue;
            }
            let corners = (
                cache.position(tri[0], outer, inners, pts2d, surface),
                cache.position(tri[1], outer, inners, pts2d, surface),
                cache.position(tri[2], outer, inners, pts2d, surface),
            );
            let (Ok(p0), Ok(p1), Ok(p2)) = corners else {
                continue;
            };
            // The corner opposite the longest edge, and that edge a -> b in
            // the facet's own winding.
            let lengths = [
                (p1 - p2).magnitude(),
                (p2 - p0).magnitude(),
                (p0 - p1).magnitude(),
            ];
            let mut k = 0;
            for j in 1..3 {
                if lengths[j] > lengths[k] {
                    k = j;
                }
            }
            let (c, a, b) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
            let Some(across) = users.get(&edge_key(a, b)) else {
                continue;
            };
            let [first, second] = across[..] else {
                continue; // a boundary segment, or not a manifold edge
            };
            let other = if first == t { second } else { first };
            if other == t || changed.contains(&other) {
                continue;
            }
            let Some(&d) = triangles[other].iter().find(|&&i| i != a && i != b) else {
                continue;
            };
            let (new_one, new_two) = ([c, a, d], [c, d, b]);
            let winding = area_uv(tri);
            if winding == 0.0
                || area_uv(new_one) * winding <= 0.0
                || area_uv(new_two) * winding <= 0.0
            {
                continue; // the quadrilateral is not convex in the chart
            }
            let sound = |tri, cache: &mut FidelityCache| {
                facet_facing(tri, pts2d, outer, inners, surface, face, chart_sign, cache)
                    .is_some_and(|facing| facing >= FLIPPED_FACET_MIN_FACING)
            };
            if !sound(new_one, cache) || !sound(new_two, cache) {
                continue;
            }
            triangles[t] = new_one;
            triangles[other] = new_two;
            changed.insert(t);
            changed.insert(other);
        }
        if changed.is_empty() {
            break;
        }
    }
    let (turned, _) = turned_facets(
        &triangles, pts2d, outer, inners, surface, face, chart_sign, cache,
    );
    if turned == 0 {
        return (triangles, turned);
    }
    walk_points_out_from_under_facets(
        outer, inners, pts2d, triangles, surface, face, chart_sign, cache,
    )
}

/// Passes of [`walk_points_out_from_under_facets`]: a point walks one facet
/// per pass.
const TURNED_FACET_WALK_PASSES: usize = 64;

/// The area of facet `tri` that lies turned over on the surface -- its area
/// times how squarely it faces AGAINST the surface, zero for a facet facing
/// with it -- and how squarely it faces ([`facet_facing`]). `None` where it
/// cannot be judged.
#[allow(clippy::too_many_arguments)]
fn turned_over_area<S: MeshChart + ?Sized>(
    tri: [usize; 3],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> Option<(f64, f64)> {
    let facing = facet_facing(tri, pts2d, outer, inners, surface, face, chart_sign, cache)?;
    let p0 = cache.position(tri[0], outer, inners, pts2d, surface).ok()?;
    let p1 = cache.position(tri[1], outer, inners, pts2d, surface).ok()?;
    let p2 = cache.position(tri[2], outer, inners, pts2d, surface).ok()?;
    let area = 0.5 * (p1 - p0).cross(&(p2 - p0)).magnitude();
    Some((area * (-facing).max(0.0), facing))
}

/// What is left turned after [`flip_edges_under_turned_facets`]'s swaps: a
/// point that is on one side of a row of facets in the chart and on the
/// other side of them on the surface.
///
/// Where the chart's parameter lines bow within the surface, a straight
/// facet edge joining two points far apart along them cuts across the bow,
/// and a point just beside that edge in the chart lies beyond it on the
/// surface -- under the facet across the edge, and under the next one of
/// the fan, and the next (CADGenBench part 240, face 406: a point 0.004 mm
/// from the face's edge, lying under four facets of a fan 0.14 mm long).
/// No single swap cures that: swapping the edge the point is beyond only
/// moves the turned facet one step along the fan, and the rule above
/// refuses a swap that leaves a facet turned.
///
/// Here such a swap is taken when it is a step in the right direction:
/// the area lying turned over on the surface must get strictly smaller.
/// That quantity is zero exactly when no facet is turned, and a swap that
/// lowers it can never be undone by a later one, so the walk ends -- with
/// the point out from under the fan, or stuck with less turned over than
/// before. Both new facets must still keep the chart's winding and lie IN
/// the surface, facing it or squarely against it ([`FLIPPED_FACET_MIN_FACING`]
/// either way): a facet standing edge-on is never made, turned or not.
#[allow(clippy::too_many_arguments)]
fn walk_points_out_from_under_facets<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    pts2d: &[(f64, f64)],
    mut triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> (Vec<[usize; 3]>, usize) {
    let area_uv = |t: [usize; 3]| {
        let (a, b, c) = (pts2d[t[0]], pts2d[t[1]], pts2d[t[2]]);
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    for _pass in 0..TURNED_FACET_WALK_PASSES {
        let mut users: FxHashMap<(usize, usize), Vec<usize>> = FxHashMap::default();
        for (t, tri) in triangles.iter().enumerate() {
            for k in 0..3 {
                users
                    .entry(edge_key(tri[k], tri[(k + 1) % 3]))
                    .or_default()
                    .push(t);
            }
        }
        let mut changed: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for t in 0..triangles.len() {
            if changed.contains(&t) {
                continue;
            }
            let tri = triangles[t];
            let Some((turned_over, _)) =
                turned_over_area(tri, pts2d, outer, inners, surface, face, chart_sign, cache)
            else {
                continue;
            };
            if turned_over <= 0.0 {
                continue;
            }
            let corners = (
                cache.position(tri[0], outer, inners, pts2d, surface),
                cache.position(tri[1], outer, inners, pts2d, surface),
                cache.position(tri[2], outer, inners, pts2d, surface),
            );
            let (Ok(p0), Ok(p1), Ok(p2)) = corners else {
                continue;
            };
            // Its edges, longest first, each as the corner opposite it.
            let mut by_length = [
                ((p1 - p2).magnitude(), 0usize),
                ((p2 - p0).magnitude(), 1usize),
                ((p0 - p1).magnitude(), 2usize),
            ];
            by_length.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
            for (_, k) in by_length {
                let (c, a, b) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
                let Some(across) = users.get(&edge_key(a, b)) else {
                    continue;
                };
                let [first, second] = across[..] else {
                    continue; // a boundary segment, or not a manifold edge
                };
                let other = if first == t { second } else { first };
                if other == t || changed.contains(&other) {
                    continue;
                }
                let Some(&d) = triangles[other].iter().find(|&&i| i != a && i != b) else {
                    continue;
                };
                let (new_one, new_two) = ([c, a, d], [c, d, b]);
                let winding = area_uv(tri);
                if winding == 0.0
                    || area_uv(new_one) * winding <= 0.0
                    || area_uv(new_two) * winding <= 0.0
                {
                    continue; // the quadrilateral is not convex in the chart
                }
                let Some((other_over, _)) = turned_over_area(
                    triangles[other],
                    pts2d,
                    outer,
                    inners,
                    surface,
                    face,
                    chart_sign,
                    cache,
                ) else {
                    continue;
                };
                let (Some((one_over, one_facing)), Some((two_over, two_facing))) = (
                    turned_over_area(
                        new_one, pts2d, outer, inners, surface, face, chart_sign, cache,
                    ),
                    turned_over_area(
                        new_two, pts2d, outer, inners, surface, face, chart_sign, cache,
                    ),
                ) else {
                    continue;
                };
                if one_facing.abs() < FLIPPED_FACET_MIN_FACING
                    || two_facing.abs() < FLIPPED_FACET_MIN_FACING
                {
                    continue; // one would stand edge-on to the surface
                }
                if one_over + two_over >= turned_over + other_over {
                    continue; // not a step out from under
                }
                triangles[t] = new_one;
                triangles[other] = new_two;
                changed.insert(t);
                changed.insert(other);
                break;
            }
        }
        if changed.is_empty() {
            break;
        }
    }
    let (turned, _) = turned_facets(
        &triangles, pts2d, outer, inners, surface, face, chart_sign, cache,
    );
    (triangles, turned)
}

/// Phase H — Step 4 refinement. For each output triangle, evaluate
/// the UV centroid, lift it to 3D, and compare against the planar
/// triangle formed by the three corner 3D positions. If chord error
/// exceeds `params.chord_tolerance` OR the max corner-normal
/// deviation exceeds `params.max_angle_deviation`, push a refinement
/// candidate for the triangle.
///
/// Insertion location (Task 4C): the UV CIRCUMCENTER when it is a
/// valid interior site, falling back to the centroid otherwise.
/// Ruppert/Chew's analysis (Shewchuk 1996, §3) is specific about WHY:
/// the circumcenter of a Delaunay triangle is at least a circumradius
/// away from every existing vertex, so its insertion kills the
/// triangle without manufacturing short edges. The centroid carries no
/// such guarantee — on an already-anisotropic triangle it lands close
/// to the long edge, and iterating centroid insertions is what ground
/// the bump-patch fixture down to 0.57° slivers. The centroid remains
/// the fallback because it is unconditionally interior to its (domain-
/// contained) triangle, so a candidate is never lost — only relocated.
///
/// Returns the (possibly empty) refinement set.
fn collect_refinement_centroids<S: MeshChart + ?Sized>(
    triangles: &[[usize; 3]],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    params: &TessellationParams,
    cache: &mut FidelityCache,
) -> Vec<((f64, f64), f64)> {
    use crate::math::circumcircle::{circumcircle_2d, radius_edge_ratio_sq};
    use crate::math::Vector2;

    let keepout = boundary_keepout_uv(outer);
    let hole_refs: Vec<&[(f64, f64)]> = inners.iter().map(|p| p.points_uv.as_slice()).collect();
    let domain = TrimIndex::new(&outer.points_uv, &hole_refs);
    let mut out: Vec<((f64, f64), f64)> = Vec::new();
    for tri in triangles {
        // A triangle unchanged since an earlier pass (same corners, same
        // order) gets the verdict it got then: same inputs, same answer.
        let key = cache.triangle_key(tri, pts2d);
        if let Some(&outcome) = key.as_ref().and_then(|k| cache.verdicts.get(k)) {
            if let Some(candidate) = outcome {
                out.push(candidate);
            }
            continue;
        }
        let outcome: Option<((f64, f64), f64)> = 'tri: {
            let (ia, ib, ic) = (tri[0], tri[1], tri[2]);
            if ia >= pts2d.len() || ib >= pts2d.len() || ic >= pts2d.len() {
                break 'tri None;
            }
            let pa = match cache.position(ia, outer, inners, pts2d, surface) {
                Ok(p) => p,
                Err(_) => break 'tri None,
            };
            let pb = match cache.position(ib, outer, inners, pts2d, surface) {
                Ok(p) => p,
                Err(_) => break 'tri None,
            };
            let pc = match cache.position(ic, outer, inners, pts2d, surface) {
                Ok(p) => p,
                Err(_) => break 'tri None,
            };

            let (ua, va) = pts2d[ia];
            let (ub, vb) = pts2d[ib];
            let (uc, vc) = pts2d[ic];
            let u_c = (ua + ub + uc) / 3.0;
            let v_c = (va + vb + vc) / 3.0;

            let p_centroid = match surface.point_at(u_c, v_c) {
                Ok(p) => p,
                Err(_) => break 'tri None,
            };

            // Build the planar triangle's outward normal from the 3D
            // corners. Skip degenerate triangles (cross product near
            // zero).
            let e1 = pb - pa;
            let e2 = pc - pa;
            let plane_normal = match e1.cross(&e2).normalize() {
                Ok(n) => n,
                Err(_) => break 'tri None,
            };
            // Plane-corner triangle centroid in 3D (linear combination).
            let plane_centroid = Point3::new(
                (pa.x + pb.x + pc.x) / 3.0,
                (pa.y + pb.y + pc.y) / 3.0,
                (pa.z + pb.z + pc.z) / 3.0,
            );
            // Chord error: ⊥distance from surface-evaluated centroid to
            // the plane spanned by the three corners.
            let delta = p_centroid - plane_centroid;
            let chord_error = delta.dot(&plane_normal).abs();

            // Normal deviation: max angle between the surface normal at
            // the centroid and the three corner normals.
            let normal_centroid = cache
                .normal(surface, face, u_c, v_c)
                .unwrap_or(plane_normal);
            let normal_a = cache.normal(surface, face, ua, va).unwrap_or(plane_normal);
            let normal_b = cache.normal(surface, face, ub, vb).unwrap_or(plane_normal);
            let normal_c = cache.normal(surface, face, uc, vc).unwrap_or(plane_normal);
            let ang = |n: Vector3| -> f64 {
                let d = normal_centroid.dot(&n).clamp(-1.0, 1.0);
                d.acos()
            };
            let max_dev = ang(normal_a).max(ang(normal_b)).max(ang(normal_c));

            // A non-positive tolerance DISABLES that criterion (the
            // project-wide `TessellationParams` convention; see the `> 0.0`
            // guards in `edge_cache::sample_count_from_length_angle`). Comparing
            // directly against `0.0` would instead flag *every* curved triangle
            // — on an analytic face like a cylinder the centroid normal always
            // deviates from the corner normals, so refinement would never
            // converge and would subdivide maximally through all
            // `RUPPERT_MAX_PASSES`, exploding the triangle count.
            let chord_fail = params.chord_tolerance > 0.0 && chord_error > params.chord_tolerance;
            let angle_fail =
                params.max_angle_deviation > 0.0 && max_dev > params.max_angle_deviation;
            if chord_fail || angle_fail {
                // Circumcenter when it is a valid interior insertion site
                // (inside the outer trim, outside every hole, clear of the
                // fixed constraint segments); centroid fallback otherwise.
                let a2 = Vector2::new(ua, va);
                let b2 = Vector2::new(ub, vb);
                let c2 = Vector2::new(uc, vc);
                let circumcenter = circumcircle_2d(a2, b2, c2)
                    .map(|(center, r_sq)| ((center.x, center.y), r_sq.max(0.0).sqrt()))
                    .filter(|&(cc, _r)| domain.inside(cc) && !domain.near(cc, keepout));
                match circumcenter {
                    Some(candidate) => break 'tri Some(candidate),
                    // The centroid fallback is only sound for a WELL-SHAPED
                    // triangle. For a skinny one whose circumcenter is not a
                    // valid interior site, the triangle is structurally
                    // unfixable by interior insertion — splitting a
                    // near-degenerate UV ribbon at its centroid just halves
                    // it into two finer ribbons (the pre-Task-4C sliver
                    // cascade: 84 slivers at 0.57°). Skip it; the skinny
                    // scan owns the quality criterion and its circumcenter
                    // rejection is the same verdict.
                    None if radius_edge_ratio_sq(a2, b2, c2) <= RADIUS_EDGE_LIMIT_SQ => {
                        // Fallback spacing radius: the centroid's clearance
                        // to the nearest corner (the centroid is
                        // unconditionally interior to its triangle, so this
                        // is a genuine local length scale).
                        let d = |x: f64, y: f64| ((u_c - x).powi(2) + (v_c - y).powi(2)).sqrt();
                        break 'tri Some(((u_c, v_c), d(ua, va).min(d(ub, vb)).min(d(uc, vc))));
                    }
                    None => {}
                }
            }
            None
        };
        if let Some(k) = key {
            cache.verdicts.insert(k, outcome);
        }
        if let Some(candidate) = outcome {
            out.push(candidate);
        }
    }
    out
}

/// Surface evaluations of one face's refinement, memoised by exact (u, v)
/// bits. Refinement re-triangulates every pass, so vertex indices change,
/// but a vertex keeps its (u, v), and an unchanged triangle keeps its
/// corners: a hit returns exactly what the evaluation returned the first
/// time. Boundary vertices are never evaluated -- their 3D positions are the
/// edges' cached samples (the shared-edge contract) -- so only interior
/// positions are stored.
#[derive(Default)]
pub(crate) struct FidelityCache {
    positions: FxHashMap<(u64, u64), Option<Point3>>,
    normals: FxHashMap<(u64, u64), Option<Vector3>>,
    verdicts: FxHashMap<[(u64, u64); 3], Option<((f64, f64), f64)>>,
    /// Time in each refinement-scan stage, for `ROSHERA_TESS_PROFILE`:
    /// fidelity scan, skinny scan, batch conflict filter, encroachment.
    stage: [std::time::Duration; 4],
}

impl FidelityCache {
    fn key(p: (f64, f64)) -> (u64, u64) {
        (p.0.to_bits(), p.1.to_bits())
    }

    fn triangle_key(&self, tri: &[usize; 3], pts2d: &[(f64, f64)]) -> Option<[(u64, u64); 3]> {
        let at = |i: usize| pts2d.get(i).map(|&p| Self::key(p));
        Some([at(tri[0])?, at(tri[1])?, at(tri[2])?])
    }

    /// [`resolve_position_3d`], evaluating each interior (u, v) once.
    fn position<S: MeshChart + ?Sized>(
        &mut self,
        i: usize,
        outer: &ProjectedLoop,
        inners: &[ProjectedLoop],
        pts2d: &[(f64, f64)],
        surface: &S,
    ) -> Result<Point3, CurvedCdtError> {
        let boundary =
            outer.points_3d.len() + inners.iter().map(|l| l.points_3d.len()).sum::<usize>();
        if i < boundary || i >= pts2d.len() {
            return resolve_position_3d(i, outer, inners, pts2d, surface);
        }
        let key = Self::key(pts2d[i]);
        let found = match self.positions.get(&key) {
            Some(&p) => p,
            None => {
                let p = resolve_position_3d(i, outer, inners, pts2d, surface).ok();
                self.positions.insert(key, p);
                p
            }
        };
        found.ok_or(CurvedCdtError::ProjectionFailed)
    }

    /// [`oriented_normal`], evaluating each (u, v) once.
    fn normal<S: MeshChart + ?Sized>(
        &mut self,
        surface: &S,
        face: &Face,
        u: f64,
        v: f64,
    ) -> MathResult<Vector3> {
        let key = Self::key((u, v));
        let found = match self.normals.get(&key) {
            Some(&n) => n,
            None => {
                let n = oriented_normal(surface, face, u, v).ok();
                self.normals.insert(key, n);
                n
            }
        };
        found.ok_or(crate::math::MathError::InvalidParameter(
            "surface normal undefined at this (u, v)".to_string(),
        ))
    }
}

/// Maximum number of Ruppert refinement passes. Ruppert is proven to
/// terminate for input segments meeting at angles ≥ 60°, but the
/// projected outer/inner loops in our pipeline routinely produce
/// sharper subtended angles after periodicity-unwrap. The cap defends
/// against the resulting potential for unbounded refinement; in
/// practice well-behaved curved faces converge in 1–3 passes.
const RUPPERT_MAX_PASSES: usize = 12;

/// Boundary-scaled component of the interior-Steiner budget. For a
/// chord-tolerance surface mesh whose density is boundary-driven, the
/// interior vertex count scales with the boundary's, so a healthy
/// refinement converges well under this. Exceeding it means refinement
/// is NOT converging — the classic case is a boundary already sampled
/// *at* `chord_tolerance` (so boundary-adjacent triangles sit at the
/// threshold) on a high-aspect face: interior insertion cannot beat the
/// immutable per-edge cache resolution, so the same borderline
/// triangles are re-flagged every pass. We then freeze on the densest
/// valid triangulation rather than pile on an ever-denser,
/// near-degenerate point set (which also tips the `cdt` crate into its
/// internal `assert!`). 16× is generous: real faces converge far below
/// it.
const STEINER_BUDGET_FACTOR: usize = 16;

/// Curvature-scaled component of the interior-Steiner budget, as a
/// multiple of the Step-2 seed size. The sagitta-driven Steiner grid
/// (`generate_steiner_candidates` + `chord_segments`) is itself the
/// MEASURED estimate of how many interior points the face's curvature
/// demands at `chord_tolerance`, so it — not the boundary count — is
/// the right yardstick on a face whose trim edges are geometrically
/// straight (a doubly-curved NURBS patch bounded by lines: 4 boundary
/// points, hundreds of curvature-demanded interior points). Before
/// Task 4C the budget was `16 × boundary` with the seed COUNTED AGAINST
/// it, so such a face froze on pass 0 with zero effective refinement
/// (tess_curved_cdt: 8.3 % chord violators, 0.57° slivers). Refinement
/// may now add up to 4× the seed on top of the seed — bounded (the seed
/// is finite and curvature-proportional; [`RUPPERT_MAX_PASSES`] still
/// caps the pass count), so the #58 developable-explosion guard-budget
/// discipline is preserved (developables never reach refinement at all
/// — see the `is_developable` fast-path).
const SEED_BUDGET_FACTOR: usize = 4;

/// Skinny-triangle threshold: squared radius-edge ratio. Triangles
/// with `circumradius² / shortest_edge² > 2.0` (equivalent to min
/// angle below ~20.7°) are flagged for circumcenter insertion.
/// Shewchuk 1996, *Delaunay Refinement Mesh Generation*, §6.
const RADIUS_EDGE_LIMIT_SQ: f64 = 2.0;

/// UV-distance threshold for the Steiner sort/dedup pass. Matches
/// CDT-α's existing constant; finer than `chord_tolerance` so that
/// near-duplicate refinement candidates separated by sub-tolerance
/// distance are still kept distinct (the `cdt` crate tolerates them).
const STEINER_DEDUP_TOL: f64 = 1e-12;

/// Batch-insertion spacing factor (fraction of a candidate's own
/// circumradius). Ruppert's termination proof assumes SEQUENTIAL
/// insertion: each circumcenter is ≥ its circumradius from every
/// existing vertex (empty-circumcircle property), so no short edge is
/// ever created. Our per-pass batch re-runs CDT once for MANY
/// candidates, and two adjacent flagged triangles have near-cocircular
/// circumcircles — their circumcenters can be arbitrarily close to
/// EACH OTHER, manufacturing a tiny edge that spawns new slivers and
/// cascades (instrumented on the bump-patch fixture: 1764 → 5508 tris
/// in 3 passes with the worst angle collapsing to 0.01°). The filter
/// restores the guarantee within the batch: candidates are accepted
/// greedily in descending-circumradius order, and a candidate closer
/// than `0.7 × its own circumradius` to an already-accepted one is
/// deferred to the next pass (its triangle is usually killed by the
/// accepted neighbour's insertion anyway). 0.7 ≈ 1/√2: a skinny
/// triangle's shortest edge is < r/√2 by definition (radius-edge
/// ratio > √2), so accepted insertions never create an edge shorter
/// than the local existing scale.
const BATCH_SPACING_FACTOR: f64 = 0.7;

/// Outcome of a single Ruppert pass over the current triangulation.
struct RefinementDelta {
    /// New Steiner UVs to be appended to the cumulative set.
    new_steiner: Vec<(f64, f64)>,
    /// True iff no triangle violated any criterion (tolerance,
    /// skinny, encroachment). The outer loop terminates.
    converged: bool,
}

/// Walk the boundary edges of every loop (outer first, then inners)
/// and call `f(a, b)` for each consecutive pair `(pts2d[a], pts2d[b])`,
/// closing each loop by connecting the last index back to the first.
///
/// `outer_uv_len` and `inner_uv_lens` describe the layout of `pts2d`:
///   `[0, outer_uv_len)`         → outer boundary indices
///   `[cursor, cursor + n_k)`    → inner k boundary indices
/// (matching `run_cdt`'s append order).
fn for_each_boundary_edge<F: FnMut(usize, usize)>(
    outer_uv_len: usize,
    inner_uv_lens: &[usize],
    mut f: F,
) {
    if outer_uv_len >= 2 {
        for i in 0..outer_uv_len {
            let j = (i + 1) % outer_uv_len;
            f(i, j);
        }
    }
    let mut cursor = outer_uv_len;
    for &n in inner_uv_lens {
        if n >= 2 {
            for i in 0..n {
                let j = (i + 1) % n;
                f(cursor + i, cursor + j);
            }
        }
        cursor += n;
    }
}

/// Total number of boundary vertices (outer + all inner loops).
/// Indices `< this` in `pts2d` are boundary; indices `≥ this` are
/// interior (Steiner / refinement).
#[inline]
fn boundary_total(outer_uv_len: usize, inner_uv_lens: &[usize]) -> usize {
    outer_uv_len + inner_uv_lens.iter().copied().sum::<usize>()
}

/// Constraint-segment keepout distance for refinement candidates,
/// relative to the outer loop's UV extent. Wide enough to clear the
/// `cdt` crate's on-fixed-edge detection, narrow enough never to
/// exclude a genuinely interior insertion site.
fn boundary_keepout_uv(outer: &ProjectedLoop) -> f64 {
    match uv_bbox_of(&outer.points_uv) {
        Some((u_lo, u_hi, v_lo, v_hi)) => {
            let du = u_hi - u_lo;
            let dv = v_hi - v_lo;
            (du * du + dv * dv).sqrt().max(f64::MIN_POSITIVE) * 1e-7
        }
        None => 1e-9,
    }
}

/// Scan for skinny triangles (squared radius-edge ratio above
/// [`RADIUS_EDGE_LIMIT_SQ`]) and return their circumcenters as
/// refinement candidates, filtered to the face's UV domain.
///
/// A skinny triangle whose circumcenter falls outside the outer loop
/// or inside any inner-loop hole is skipped — that circumcenter
/// cannot be a valid Steiner point. The triangle then survives the
/// pass; the chord/normal guard from
/// [`collect_refinement_centroids`] may still flag it on a
/// subsequent pass.
///
/// On a DEVELOPABLE surface, skinny refinement is GATED on
/// [`triangle_fails_fidelity`]: a skinny triangle that is already faithful
/// to the surface (chord + normal within tolerance) is accepted as-is.
/// This is what a CAD display/export mesh wants — Parasolid/ACIS facet a
/// cylinder wall with long thin triangles — and it stops the Ruppert
/// quality pass from exploding developable (cylinder/cone) laterals
/// (BOOL #86 / TESS-PERF). Developables normally never even reach this
/// scan (see the `is_developable` fast-path in [`refine_to_convergence`]);
/// the gate here is defence-in-depth. On a doubly-curved surface
/// (sphere/torus/NURBS) the gate is NOT applied — a skinny-but-faithful
/// triangle in a locally-flat region of a NURBS patch is still a mesh-
/// quality defect (the CDT-β.1 18°/5 % spec), and skipping it left 0.57°
/// slivers on the bump-patch fixture (Task 4C).
#[allow(clippy::too_many_arguments)]
fn scan_skinny_triangles<S: MeshChart + ?Sized>(
    triangles: &[[usize; 3]],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    params: &TessellationParams,
) -> Vec<((f64, f64), f64)> {
    use crate::math::circumcircle::{circumcircle_2d, radius_edge_ratio_sq};
    use crate::math::Vector2;

    let keepout = boundary_keepout_uv(outer);
    let hole_refs: Vec<&[(f64, f64)]> = inners.iter().map(|p| p.points_uv.as_slice()).collect();
    let domain = TrimIndex::new(&outer.points_uv, &hole_refs);
    let developable = surface.is_developable();
    let mut out = Vec::new();
    for tri in triangles {
        let (ia, ib, ic) = (tri[0], tri[1], tri[2]);
        if ia >= pts2d.len() || ib >= pts2d.len() || ic >= pts2d.len() {
            continue;
        }
        let a = Vector2::new(pts2d[ia].0, pts2d[ia].1);
        let b = Vector2::new(pts2d[ib].0, pts2d[ib].1);
        let c = Vector2::new(pts2d[ic].0, pts2d[ic].1);
        if radius_edge_ratio_sq(a, b, c) <= RADIUS_EDGE_LIMIT_SQ {
            continue;
        }
        // Developable lateral only: quality refinement only where it buys
        // geometric fidelity — a skinny but faithful triangle is left alone
        // (see the doc comment). Doubly-curved surfaces refine every skinny
        // triangle: the 18°/5 % spec is a mesh-quality bar, not a fidelity
        // bar.
        if developable && !triangle_fails_fidelity(tri, pts2d, outer, inners, surface, face, params)
        {
            continue;
        }
        let (center, r_sq) = match circumcircle_2d(a, b, c) {
            Some(x) => x,
            None => continue,
        };
        // Inside-outer / outside-every-inner check via winding number
        // against the projected polygons (same convention as Step 2).
        // `calculate_winding_number` returns the geometric winding
        // (≈ ±1 for inside, ≈ 0 for outside); 0.5 is a generous floor.
        let center_pt = (center.x, center.y);
        if !domain.inside(center_pt) {
            continue;
        }
        // Never hand the triangulator a floating point ON a fixed edge (the
        // right-triangle hypotenuse-midpoint case): it would split a trim
        // segment, so it is dropped there -- keep it from being proposed.
        if domain.near(center_pt, keepout) {
            continue;
        }
        out.push((center_pt, r_sq.max(0.0).sqrt()));
    }
    out
}

/// Scan for boundary segments encroached by interior Steiner points
/// and return the UVs of the offending interior vertices (so the
/// caller can drop them from the augmentation set).
///
/// Encroachment predicate: a point `p` encroaches on segment `(a, b)`
/// iff `(p - a) · (p - b) ≤ 0` (Shewchuk 1996, §3). We test only
/// interior vertices (index ≥ boundary_total) against every boundary
/// segment; encroachment between two boundary points is part of the
/// constraint geometry and not actionable here.
///
/// This implements option (c) of the CDT-β plan: rather than splitting
/// boundary segments (which would violate the per-edge
/// [`EdgeSampleCache`] contract), we mark the *interior* points that
/// triggered the encroachment for removal. The caller `retain`s the
/// augmentation set against this drop list.
fn scan_encroached_segments(
    pts2d: &[(f64, f64)],
    outer_uv_len: usize,
    inner_uv_lens: &[usize],
) -> Vec<(f64, f64)> {
    use crate::math::circumcircle::is_encroached;
    use crate::math::Vector2;

    let n_boundary = boundary_total(outer_uv_len, inner_uv_lens);
    if pts2d.len() <= n_boundary {
        return Vec::new();
    }
    // The boundary loops as stored (outer first, then each inner), indexed:
    // a point can only encroach a segment whose diametral circle -- radius
    // half the segment, centred on its midpoint -- contains it, so only
    // segments within the longest half-segment are candidates. The exact
    // predicate then decides, as the all-pairs scan this replaces did.
    let mut loops: Vec<&[(f64, f64)]> = Vec::with_capacity(1 + inner_uv_lens.len());
    let mut start = 0;
    for len in std::iter::once(outer_uv_len).chain(inner_uv_lens.iter().copied()) {
        let end = (start + len).min(pts2d.len());
        loops.push(&pts2d[start..end]);
        start = end;
    }
    let Some((outer, holes)) = loops.split_first() else {
        return Vec::new();
    };
    let index = super::trim_index::TrimIndex::new(outer, holes);
    let reach = index.longest_half_segment();
    let mut drops: Vec<(f64, f64)> = Vec::new();
    for &(px, py) in &pts2d[n_boundary..] {
        let p = Vector2::new(px, py);
        for [a, b] in index.segments_near((px, py), reach) {
            if is_encroached(Vector2::new(a.0, a.1), Vector2::new(b.0, b.1), p) {
                drops.push((px, py));
            }
        }
    }
    drops
}

/// Combined per-pass scan: chord/normal-violating centroids (α's
/// criterion) + skinny-triangle circumcenters + encroached-segment
/// diagnostic drops. Returns the augmentation set with `converged`
/// signalling whether the pass produced any insertion.
#[allow(clippy::too_many_arguments)]
fn scan_one_pass<S: MeshChart + ?Sized>(
    triangles: &[[usize; 3]],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    outer_uv_len: usize,
    inner_uv_lens: &[usize],
    surface: &S,
    face: &Face,
    params: &TessellationParams,
    cache: &mut FidelityCache,
) -> RefinementDelta {
    // (1) α-style chord & normal violations (circumcenter insertion,
    //     centroid fallback).
    let t_stage = std::time::Instant::now();
    let mut candidates = collect_refinement_centroids(
        triangles, pts2d, outer, inners, surface, face, params, cache,
    );

    cache.stage[0] += t_stage.elapsed();
    // (2) Skinny-triangle circumcenters (fidelity-gated on developables
    //     only).
    let t_stage = std::time::Instant::now();
    candidates.extend(scan_skinny_triangles(
        triangles, pts2d, outer, inners, surface, face, params,
    ));
    cache.stage[1] += t_stage.elapsed();
    let t_stage = std::time::Instant::now();

    // (3) Batch-insertion conflict filter: greedy independent set in
    //     descending-circumradius order; a candidate closer than
    //     `BATCH_SPACING_FACTOR ×` its own spacing radius to an
    //     already-accepted candidate is deferred (its triangle is
    //     re-scanned next pass if it survives). Restores Ruppert's
    //     no-short-edge guarantee within the batch — without it the
    //     batch cascaded into ever-finer slivers.
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut spaced = SpacedPoints::default();
    for &(p, r) in &candidates {
        spaced.offer(p, BATCH_SPACING_FACTOR * r);
    }
    let mut additions = spaced.into_points();

    cache.stage[2] += t_stage.elapsed();
    // (4) Drop any candidate equal to (or within dedup tolerance of)
    //     an interior Steiner that's encroaching a boundary segment.
    //     The boundary itself is never mutated (per-edge cache contract).
    let t_stage = std::time::Instant::now();
    let drops = scan_encroached_segments(pts2d, outer_uv_len, inner_uv_lens);
    if !drops.is_empty() {
        additions.retain(|p| {
            !drops.iter().any(|d| {
                (d.0 - p.0).abs() < STEINER_DEDUP_TOL && (d.1 - p.1).abs() < STEINER_DEDUP_TOL
            })
        });
    }

    cache.stage[3] += t_stage.elapsed();
    let converged = additions.is_empty();
    RefinementDelta {
        new_steiner: additions,
        converged,
    }
}

/// `true` when points `a` and `b` are consecutive on one loop (a boundary
/// segment the triangulation must keep). `loops`: each loop's (first index,
/// length) in the point list.
fn boundary_segment(loops: &[(usize, usize)], a: usize, b: usize) -> bool {
    loops.iter().any(|&(s, len)| {
        len > 1 && a >= s && a < s + len && b >= s && b < s + len && {
            let (x, y) = (a - s, b - s);
            (x + 1) % len == y || (y + 1) % len == x
        }
    })
}

/// The midpoint of the longest edge of `tri` that is not a boundary
/// segment and whose midpoint `usable` accepts, trying the edges longest
/// first; `None` when there is none.
fn longest_interior_edge_midpoint(
    tri: [usize; 3],
    pts: &[(f64, f64)],
    is_boundary: impl Fn(usize, usize) -> bool,
    usable: impl Fn((f64, f64)) -> bool,
) -> Option<(f64, f64)> {
    let [a, b, c] = tri;
    let mut edges = [(a, b), (b, c), (c, a)];
    let len2 =
        |(i, j): (usize, usize)| (pts[i].0 - pts[j].0).powi(2) + (pts[i].1 - pts[j].1).powi(2);
    edges.sort_by(|x, y| {
        len2(*y)
            .partial_cmp(&len2(*x))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    edges.into_iter().find_map(|(i, j)| {
        let m = ((pts[i].0 + pts[j].0) / 2.0, (pts[i].1 + pts[j].1) / 2.0);
        (!is_boundary(i, j) && usable(m)).then_some(m)
    })
}

/// A developable facet standing more than this far off its surface (degrees)
/// is split. Long thin facets along a cylinder's or cone's rulings lie on the
/// wall and are left alone; a facet this far off cuts across the curve. Kept
/// below the certificate's mesh-quality bound (40 degrees).
const DEVELOPABLE_FACET_OFF_WALL_DEG: f64 = 30.0;

/// At most this many split-and-retriangulate passes on a developable face.
const DEVELOPABLE_SPLIT_PASSES: usize = 4;

/// The one refinement a developable face gets: split every facet standing
/// more than [`DEVELOPABLE_FACET_OFF_WALL_DEG`] off the surface at its centre,
/// and triangulate again, for a few passes.
///
/// Developables skip Ruppert refinement because their first triangulation is
/// usually already faithful and refinement only multiplied triangles (the bore
/// wall that doubled every pass, BOOL #86). But it is not always faithful:
/// with no interior points along the rulings, the triangulator can join
/// samples of a shallow slanted rim -- or a notch corner and a row of grid
/// points -- straight across the curve, a facet lying flat across the wall
/// (CADGenBench part 130, 77 degrees; part 146, 51). Only those facets are
/// split, at their centroid, which is inside the facet and so inside the face;
/// faithful facets, however thin, are untouched. On a retriangulation failure
/// the last good triangulation stands.
#[allow(clippy::too_many_arguments)]
fn split_developable_facets_off_the_wall<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    inner_polygons: &[Vec<(f64, f64)>],
    initial_steiner: Vec<(f64, f64)>,
    initial_pts2d: Vec<(f64, f64)>,
    initial_triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
) -> (Vec<(f64, f64)>, Vec<[usize; 3]>) {
    // The established split (down the ruling) first. Only where it leaves
    // facets off the wall is the face split again from its first
    // triangulation with each facet's longest interior edge halved first,
    // and the result with fewer off-wall facets kept: every face the
    // established split finishes is meshed exactly as before.
    let (pts, tris, remaining) = split_off_wall_passes(
        outer,
        inners,
        inner_polygons,
        initial_steiner.clone(),
        initial_pts2d.clone(),
        initial_triangles.clone(),
        surface,
        face,
        false,
    );
    if remaining == 0 {
        return (pts, tris);
    }
    let (pts_m, tris_m, remaining_m) = split_off_wall_passes(
        outer,
        inners,
        inner_polygons,
        initial_steiner,
        initial_pts2d,
        initial_triangles,
        surface,
        face,
        true,
    );
    if remaining_m < remaining {
        (pts_m, tris_m)
    } else {
        (pts, tris)
    }
}

/// The split passes of [`split_developable_facets_off_the_wall`]:
/// `midpoint_first` tries each off-wall facet's longest interior edge
/// midpoint before the point down the ruling. Returns the final
/// triangulation and how many facets in it still stand off the wall.
#[allow(clippy::too_many_arguments)]
fn split_off_wall_passes<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    inner_polygons: &[Vec<(f64, f64)>],
    initial_steiner: Vec<(f64, f64)>,
    initial_pts2d: Vec<(f64, f64)>,
    initial_triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
    midpoint_first: bool,
) -> (Vec<(f64, f64)>, Vec<[usize; 3]>, usize) {
    let keepout = boundary_keepout_uv(outer);
    let hole_refs: Vec<&[(f64, f64)]> = inners.iter().map(|p| p.points_uv.as_slice()).collect();
    let domain = TrimIndex::new(&outer.points_uv, &hole_refs);
    let limit = DEVELOPABLE_FACET_OFF_WALL_DEG.to_radians().cos();
    // Each loop's (first index, length) in `pts2d`: outer first, then the
    // inner loops, as `run_cdt` lays them out.
    let mut loop_ranges: Vec<(usize, usize)> = vec![(0, outer.points_uv.len())];
    let mut next_start = outer.points_uv.len();
    for l in inners {
        loop_ranges.push((next_start, l.points_uv.len()));
        next_start += l.points_uv.len();
    }
    let mut steiner = initial_steiner;
    let mut pts2d = initial_pts2d;
    let mut triangles = initial_triangles;
    let mut remaining = 0usize;
    for _pass in 0..=DEVELOPABLE_SPLIT_PASSES {
        let mut splits: Vec<(f64, f64)> = Vec::new();
        let mut off_wall = 0usize;
        for tri in &triangles {
            let (ia, ib, ic) = (tri[0], tri[1], tri[2]);
            if ia >= pts2d.len() || ib >= pts2d.len() || ic >= pts2d.len() {
                continue;
            }
            let (Ok(pa), Ok(pb), Ok(pc)) = (
                resolve_position_3d(ia, outer, inners, &pts2d, surface),
                resolve_position_3d(ib, outer, inners, &pts2d, surface),
                resolve_position_3d(ic, outer, inners, &pts2d, surface),
            ) else {
                continue;
            };
            let Ok(facet) = (pb - pa).cross(&(pc - pa)).normalize() else {
                continue;
            };
            let centre = (
                (pts2d[ia].0 + pts2d[ib].0 + pts2d[ic].0) / 3.0,
                (pts2d[ia].1 + pts2d[ib].1 + pts2d[ic].1) / 3.0,
            );
            let Ok(n) = oriented_normal(surface, face, centre.0, centre.1) else {
                continue;
            };
            // Either winding: the facet's tilt, not its side, is judged here.
            if facet.dot(&n).abs() >= limit {
                continue;
            }
            off_wall += 1;
            if _pass == DEVELOPABLE_SPLIT_PASSES {
                continue; // the last round only counts
            }
            // When no interior edge can be split (every edge a rim segment, or
            // no midpoint usable): such a facet lies flat along a rim, its
            // corners rim samples. A point at its centre is close to the rim
            // too and only makes smaller flat facets, so the new point goes
            // DOWN THE RULING (the chart's v), about the facet's own length
            // into the face -- the rim samples then join a point below them
            // and the facets stand along the wall. Halved until it lands
            // inside the face; the centre is the last resort.
            let length = (pb - pa)
                .magnitude()
                .max((pc - pb).magnitude())
                .max((pa - pc).magnitude());
            let along_v = surface
                .evaluate_full(centre.0, centre.1)
                .map(|sp| sp.dv.magnitude())
                .unwrap_or(0.0);
            // A new point too close to an existing one only makes a sliver:
            // keep a quarter of the facet's length (in the chart) clear of
            // every point, old or new this pass.
            let chart_length = {
                let d = |i: usize, j: usize| {
                    ((pts2d[i].0 - pts2d[j].0).powi(2) + (pts2d[i].1 - pts2d[j].1).powi(2)).sqrt()
                };
                d(ia, ib).max(d(ib, ic)).max(d(ic, ia))
            };
            let clear_sq = (0.25 * chart_length).powi(2);
            let clear = |p: (f64, f64)| {
                pts2d
                    .iter()
                    .chain(splits.iter())
                    .all(|q| (q.0 - p.0).powi(2) + (q.1 - p.1).powi(2) >= clear_sq)
            };
            let usable = |p: (f64, f64)| domain.inside(p) && !domain.near(p, keepout) && clear(p);
            // First: the midpoint of the facet's longest edge that is not a
            // boundary segment. A facet lying flat across the wall is long
            // ROUND the curve (CADGenBench 148: slivers between a rim and the
            // interior row tangent to its highest point, 0.5-0.7 mm round an
            // r = 3.5 wall and 0.02 mm across it); halving that extent cuts
            // its drop off the wall four-fold, and the pieces stand along the
            // wall. A point down the ruling cannot shorten it: inserting
            // there fanned the row out round the wall, and each pass made
            // more such facets (2, 7, 5, 12) until 46-49 degrees remained.
            let mut chosen = if midpoint_first {
                longest_interior_edge_midpoint(
                    [ia, ib, ic],
                    &pts2d,
                    |a, b| boundary_segment(&loop_ranges, a, b),
                    |p| domain.inside(p) && !domain.near(p, keepout),
                )
            } else {
                None
            };
            if chosen.is_none() && along_v > 0.0 && length > 0.0 {
                let step = length / along_v;
                'search: for t in [1.0, 0.5, 0.25] {
                    for sign in [1.0, -1.0] {
                        let p = (centre.0, centre.1 + sign * t * step);
                        if usable(p) {
                            chosen = Some(p);
                            break 'search;
                        }
                    }
                }
            }
            if chosen.is_none() && usable(centre) {
                chosen = Some(centre);
            }
            if let Some(p) = chosen {
                splits.push(p);
            }
        }
        remaining = off_wall;
        if splits.is_empty() {
            break;
        }
        if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
            eprintln!(
                "[developable] face {:?} pass {_pass}: {} facet(s) off the wall split",
                face.id,
                splits.len()
            );
        }
        steiner.extend(splits);
        match run_cdt(&outer.points_uv, inner_polygons, &steiner) {
            Ok((next_pts, next_tris)) => {
                pts2d = next_pts;
                triangles = next_tris;
            }
            Err(_) => break,
        }
    }
    (pts2d, triangles, remaining)
}

/// Ruppert-style iterative refinement to convergence (or
/// [`RUPPERT_MAX_PASSES`] cap, whichever comes first).
///
/// Each pass runs [`scan_one_pass`]; if any candidates emerge, they
/// are appended to the cumulative Steiner set (sorted + deduped),
/// CDT is re-run from scratch on the augmented input, and the loop
/// re-iterates. On a re-run failure, we freeze on the previous
/// successful triangulation — same recovery semantics as α.
///
/// Returns the final `(pts2d, triangles)` pair, ready for Step 5
/// mesh emission.
#[allow(clippy::too_many_arguments)]
fn refine_to_convergence<S: MeshChart + ?Sized>(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    inner_polygons: &[Vec<(f64, f64)>],
    initial_steiner: Vec<(f64, f64)>,
    initial_pts2d: Vec<(f64, f64)>,
    initial_triangles: Vec<[usize; 3]>,
    surface: &S,
    face: &Face,
    params: &TessellationParams,
    cache: &mut FidelityCache,
) -> (Vec<(f64, f64)>, Vec<[usize; 3]>) {
    // Developable fast-path (cylinder / cone). A zero-Gaussian-curvature lateral
    // is already chord-faithful after the initial CDT: the developable-direction
    // collapse plus the curvature-driven `EdgeSampleCache` rim give the optimal
    // mesh, and interior Ruppert refinement cannot improve it — it only cascades.
    // On a full-2π TRIMMED bore wall the per-pass chord + skinny scans both fire
    // on the coarse-rim skinny triangles and DOUBLE the triangle count every pass
    // (instrumented: 798 → 1834 → 4048 → 9618, with ~15k boundary-encroachment
    // drops), producing the sliver "wings" the user reported on the inner bore.
    // A partial (un-seamed) wall happens to stay under tolerance and converges
    // with zero additions, which is why only the full-2π trimmed wall exploded;
    // gating on the surface (not the symptom) covers both. Emit the initial
    // triangulation directly. Doubly-curved surfaces (sphere/torus/NURBS) fall
    // through and refine; correctness on these laterals is held by the curved
    // poke matrix + analytic-watertight + HARNESS-1000 gates.
    if surface.is_developable() {
        return split_developable_facets_off_the_wall(
            outer,
            inners,
            inner_polygons,
            initial_steiner,
            initial_pts2d,
            initial_triangles,
            surface,
            face,
        );
    }
    let outer_uv_len = outer.points_uv.len();
    let inner_uv_lens: Vec<usize> = inners.iter().map(|p| p.points_uv.len()).collect();
    let boundary_points = outer_uv_len + inner_uv_lens.iter().sum::<usize>();
    // Refinement allowance ON TOP of the Step-2 curvature-driven seed:
    // the larger of the boundary-scaled and the seed-scaled (measured
    // face curvature) components. The seed itself is never charged
    // against the allowance — it is the demanded starting density, not
    // refinement churn. See `SEED_BUDGET_FACTOR`.
    let seed_len = initial_steiner.len();
    let refinement_allowance = boundary_points
        .saturating_mul(STEINER_BUDGET_FACTOR)
        .max(seed_len.saturating_mul(SEED_BUDGET_FACTOR));
    let steiner_budget = seed_len.saturating_add(refinement_allowance);

    let mut steiner = initial_steiner;
    let mut pts2d = initial_pts2d;
    let mut triangles = initial_triangles;

    let mut profile = RefineProfile {
        face: face.id,
        passes: 0,
        retriangulate: std::time::Duration::ZERO,
        started: std::time::Instant::now(),
    };
    for _pass in 0..RUPPERT_MAX_PASSES {
        profile.passes += 1;
        let delta = scan_one_pass(
            &triangles,
            &pts2d,
            outer,
            inners,
            outer_uv_len,
            &inner_uv_lens,
            surface,
            face,
            params,
            cache,
        );
        if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
            eprintln!(
                "[refine] face={} pass={} tris={} steiner={} budget={} boundary={} new={} converged={}",
                face.id,
                _pass,
                triangles.len(),
                steiner.len(),
                steiner_budget,
                boundary_points,
                delta.new_steiner.len(),
                delta.converged
            );
        }
        if delta.converged {
            return (pts2d, triangles);
        }

        steiner.extend(delta.new_steiner);
        steiner.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        steiner.dedup_by(|a, b| {
            (a.0 - b.0).abs() < STEINER_DEDUP_TOL && (a.1 - b.1).abs() < STEINER_DEDUP_TOL
        });

        // Non-convergence guard: refinement that blows past the budget is
        // churning on borderline triangles it cannot improve. Freeze on
        // the last successful triangulation rather than re-running CDT on
        // an ever-denser, near-degenerate set. See `STEINER_BUDGET_FACTOR`.
        if steiner.len() > steiner_budget {
            if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
                eprintln!(
                    "[refine] face={} BUDGET FREEZE at pass={} steiner={} budget={}",
                    face.id,
                    _pass,
                    steiner.len(),
                    steiner_budget
                );
            }
            return (pts2d, triangles);
        }

        let t_rerun = std::time::Instant::now();
        let rerun = run_cdt(&outer.points_uv, inner_polygons, &steiner);
        profile.retriangulate += t_rerun.elapsed();
        match rerun {
            Ok((next_pts, next_tris)) => {
                pts2d = next_pts;
                triangles = next_tris;
            }
            Err(_) => {
                // Re-run failed; freeze on the previous successful
                // triangulation (α recovery semantics).
                return (pts2d, triangles);
            }
        }
    }
    // Forced termination at the cap. Return the most recent successful
    // triangulation; residual high-error triangles are out-of-budget.
    (pts2d, triangles)
}

/// CDT-driven curved-surface tessellator. Public to the crate so
/// `tessellation::surface` dispatchers can call it; never re-exported.
///
/// On `Ok(())` the caller's `mesh` has been populated with the face's
/// triangles (vertices and indices both pushed). On `Err`, `mesh` is
/// left untouched; post-CDT-β.2 the caller logs the error and the
/// face contributes zero triangles to the shell.
///
/// Pipeline: Step 0 boundary projection → Step 1 chart handedness →
/// Step 2 Steiner candidates → Step 3 CDT call → Step 4 Ruppert-style
/// iterative refinement (chord/normal violations + skinny triangles +
/// boundary-encroachment drops, iterated to convergence or
/// [`RUPPERT_MAX_PASSES`] cap) → Step 5 mesh emission with cached-
/// boundary 3D and chart-sign × orientation triangle-winding flip.
pub(crate) fn tessellate_curved_cdt(
    surface: &dyn Surface,
    face: &Face,
    model: &BRepModel,
    params: &TessellationParams,
    cache: &EdgeSampleCache,
    mesh: &mut TriangleMesh,
) -> Result<(), CurvedCdtError> {
    // Step 0 — boundary projection, in the surface's native (u, v) with the
    // periodicity unwrap and branch re-cuts.
    let t_projection = std::time::Instant::now();
    let (mut outer, mut inners, outer_bbox) = run_boundary_projection(face, model, cache, surface)?;
    if tess_profile_enabled() {
        eprintln!(
            "[tess-profile] face {} {} projection {:.1?} ({} outer samples)",
            face.id,
            surface.type_name(),
            t_projection.elapsed(),
            outer.points_uv.len()
        );
    }

    // A developable face (cylinder / cone) is then meshed in its ISOMETRIC
    // development: the projected boundary is mapped into it and Steps 1–5 run
    // in true lengths and angles (see `DevelopedChart`). Every other surface
    // keeps its native chart unchanged.
    let all_uv: Vec<(f64, f64)> = outer
        .points_uv
        .iter()
        .chain(inners.iter().flat_map(|l| l.points_uv.iter()))
        .copied()
        .collect();
    if let Some(chart) = DevelopedChart::for_face(surface, &all_uv) {
        for lp in std::iter::once(&mut outer).chain(inners.iter_mut()) {
            for p in &mut lp.points_uv {
                *p = chart.to_chart(*p);
            }
        }
        let bbox = outer.points_uv.iter().fold(
            (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ),
            |(ul, uh, vl, vh), &(u, v)| (ul.min(u), uh.max(u), vl.min(v), vh.max(v)),
        );
        let mut attempt = ChartAttempt::default();
        let (vertex_base, triangle_base) = (mesh.vertices.len() as u32, mesh.triangles.len());
        let outcome = mesh_in_chart(
            &chart,
            face,
            params,
            mesh,
            outer,
            inners,
            bbox,
            &mut attempt,
        );
        return settle_attempt(
            cache,
            face,
            mesh,
            vertex_base,
            triangle_base,
            outcome,
            attempt,
        );
    }
    // A doubly curved face whose chart is strongly stretched one way is
    // meshed in the chart rescaled to equal step lengths (`ScaledChart`).
    // The boundary in the surface's own (u, v), kept for a second attempt in
    // the face's tapered chart should the established one fail.
    let native_loops =
        (!surface.is_developable() && surface.period_u().is_none() && surface.period_v().is_none())
            .then(|| (outer.clone(), inners.clone()));
    if let Some(chart) = ScaledChart::for_face(surface, &all_uv, false) {
        for lp in std::iter::once(&mut outer).chain(inners.iter_mut()) {
            for p in &mut lp.points_uv {
                *p = chart.to_chart(*p);
            }
        }
        let bbox = outer.points_uv.iter().fold(
            (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ),
            |(ul, uh, vl, vh), &(u, v)| (ul.min(u), uh.max(u), vl.min(v), vh.max(v)),
        );
        let mut scaled = TriangleMesh::new();
        let mut attempt = ChartAttempt::default();
        let outcome = mesh_in_chart(
            &chart,
            face,
            params,
            &mut scaled,
            outer,
            inners,
            bbox,
            &mut attempt,
        );
        let (mut chosen, outcome, attempt) = prefer_tapered_chart(
            surface,
            face,
            params,
            native_loops,
            &all_uv,
            scaled,
            outcome,
            attempt,
        );
        settle_attempt(cache, face, &mut chosen, 0, 0, outcome, attempt)?;
        append_mesh(mesh, &chosen);
        return Ok(());
    }
    // Every other face is meshed in its native chart. A torus band whose
    // chart is strongly stretched (CADGenBench 141: R 115 / r 1, so equal
    // steps in (u, v) are 1:115 on the surface) can come out with facets
    // turned against the surface: its native triangles are needles round the
    // big circle and refinement only multiplies them. Only then is it meshed
    // again in its rescaled chart, and the mesh with fewer turned facets
    // kept -- a torus that meshes clean natively is meshed exactly as before
    // (rescaling every torus was measured to break others: part 146 once,
    // 214 when tried for all).
    let rescaled = (surface.type_name() == "Torus").then(|| (outer.clone(), inners.clone()));
    let mut native = TriangleMesh::new();
    let mut attempt = ChartAttempt::default();
    // A periodic NURBS surface is meshed in its native chart folded into its
    // own domain: the unwrapped outline can lie outside it, where its
    // evaluator clamps ([`PeriodicFold`]). Every other surface is meshed in
    // its native chart as it always was.
    let fold = PeriodicFold::of(surface);
    let native_outcome = if fold.is_identity() {
        mesh_in_chart(
            surface,
            face,
            params,
            &mut native,
            outer,
            inners,
            outer_bbox,
            &mut attempt,
        )
    } else {
        mesh_in_chart(
            &FoldedChart {
                inner: surface,
                fold,
            },
            face,
            params,
            &mut native,
            outer,
            inners,
            outer_bbox,
            &mut attempt,
        )
    };
    let turned = match &native_outcome {
        Ok(turned) => *turned,
        Err(_) => {
            let (mut chosen, outcome, attempt) = prefer_tapered_chart(
                surface,
                face,
                params,
                native_loops,
                &all_uv,
                native,
                native_outcome,
                attempt,
            );
            settle_attempt(cache, face, &mut chosen, 0, 0, outcome, attempt)?;
            append_mesh(mesh, &chosen);
            return Ok(());
        }
    };
    let mut kept_turned = turned;
    let mut chosen = native;
    // A native mesh with no facet turned can still have facets standing on
    // edge to the band: a needle long round the ring whose chord sags
    // deeper into the tube than the needle is wide (CADGenBench part 249:
    // R 135 / r 1, facets 8.7 by 0.05 mm, 88-91 degrees off the surface).
    // Chord error, corner normals and chart shape all pass such a facet;
    // the rescaled chart, whose triangles are not needles on the surface,
    // does not make it. So such a band is meshed again in that chart as
    // well, and that mesh kept only if it too has no facet turned and has
    // fewer standing.
    let standing = attempt.standing;
    if turned > 0 || standing > 0 {
        if let (Some((mut outer, mut inners)), Some(chart)) =
            (rescaled, ScaledChart::for_face(surface, &all_uv, true))
        {
            for lp in std::iter::once(&mut outer).chain(inners.iter_mut()) {
                for p in &mut lp.points_uv {
                    *p = chart.to_chart(*p);
                }
            }
            let bbox = outer.points_uv.iter().fold(
                (
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ),
                |(ul, uh, vl, vh), &(u, v)| (ul.min(u), uh.max(u), vl.min(v), vh.max(v)),
            );
            let mut scaled = TriangleMesh::new();
            let mut scaled_attempt = ChartAttempt::default();
            if let Ok(turned_scaled) = mesh_in_chart(
                &chart,
                face,
                params,
                &mut scaled,
                outer,
                inners,
                bbox,
                &mut scaled_attempt,
            ) {
                let fewer_standing =
                    turned == 0 && turned_scaled == 0 && scaled_attempt.standing < standing;
                if turned_scaled < turned || fewer_standing {
                    chosen = scaled;
                    kept_turned = turned_scaled;
                    attempt = scaled_attempt;
                }
            }
        }
    }
    // The mesh chosen as it always was; only then, for facets still turned,
    // the face's tapered chart if it has one, and the swapped division of
    // whichever stands.
    let (mut chosen, outcome, attempt) = prefer_tapered_chart(
        surface,
        face,
        params,
        native_loops,
        &all_uv,
        chosen,
        Ok(kept_turned),
        attempt,
    );
    settle_attempt(cache, face, &mut chosen, 0, 0, outcome, attempt)?;
    append_mesh(mesh, &chosen);
    Ok(())
}

/// The fewest turned facets a meshing attempt can be settled with: its own
/// count, or that of the swapped division it offers ([`ChartAttempt`]).
fn least_turned(turned: usize, attempt: &ChartAttempt) -> usize {
    let swapped = attempt.swapped.as_ref().map_or(turned, |m| m.turned);
    turned.min(swapped)
}

/// The face's established attempt, or -- only where that one failed, leaving
/// facets turned however it is settled or meshing nothing at all -- the
/// face meshed again in its [`TaperedChart`], if it has one and that does
/// better: fewer turned facets, or a mesh where there was none.
///
/// `native_loops`: the face's boundary in the surface's own `(u, v)`, as
/// projected (the established attempt consumed its copy, in its own chart).
#[allow(clippy::too_many_arguments)]
fn prefer_tapered_chart(
    surface: &dyn Surface,
    face: &Face,
    params: &TessellationParams,
    native_loops: Option<(ProjectedLoop, Vec<ProjectedLoop>)>,
    all_uv: &[(f64, f64)],
    established: TriangleMesh,
    outcome: Result<usize, CurvedCdtError>,
    attempt: ChartAttempt,
) -> (TriangleMesh, Result<usize, CurvedCdtError>, ChartAttempt) {
    let failed = match &outcome {
        Ok(turned) => least_turned(*turned, &attempt) > 0,
        Err(_) => true,
    };
    let (true, Some((mut outer, mut inners))) = (failed, native_loops) else {
        return (established, outcome, attempt);
    };
    let Some(chart) = TaperedChart::for_face(surface, all_uv) else {
        return (established, outcome, attempt);
    };
    for lp in std::iter::once(&mut outer).chain(inners.iter_mut()) {
        for p in &mut lp.points_uv {
            *p = chart.to_chart(*p);
        }
    }
    let bbox = outer.points_uv.iter().fold(
        (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ),
        |(ul, uh, vl, vh), &(u, v)| (ul.min(u), uh.max(u), vl.min(v), vh.max(v)),
    );
    let mut tapered = TriangleMesh::new();
    let mut tapered_attempt = ChartAttempt::default();
    let tapered_outcome = mesh_in_chart(
        &chart,
        face,
        params,
        &mut tapered,
        outer,
        inners,
        bbox,
        &mut tapered_attempt,
    );
    let better = match (&outcome, &tapered_outcome) {
        (Ok(turned), Ok(tapered_turned)) => {
            least_turned(*tapered_turned, &tapered_attempt) < least_turned(*turned, &attempt)
        }
        (Err(_), Ok(_)) => !tapered.triangles.is_empty(),
        (_, Err(_)) => false,
    };
    if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
        eprintln!(
            "[curved-cdt] face {} tapered chart (along {}): established {:?}, tapered {:?} -> {}",
            face.id,
            if chart.along_u { "u" } else { "v" },
            outcome.as_ref().map(|t| least_turned(*t, &attempt)).ok(),
            tapered_outcome
                .as_ref()
                .map(|t| least_turned(*t, &tapered_attempt))
                .ok(),
            if better {
                "tapered kept"
            } else {
                "established kept"
            }
        );
    }
    if better {
        (tapered, tapered_outcome, tapered_attempt)
    } else {
        (established, outcome, attempt)
    }
}

/// Append `part`'s vertices and triangles to `mesh`, rebasing the indices.
fn append_mesh(mesh: &mut TriangleMesh, part: &TriangleMesh) {
    let base = mesh.vertices.len() as u32;
    for v in &part.vertices {
        mesh.add_vertex(*v);
    }
    for t in &part.triangles {
        mesh.add_triangle(t[0] + base, t[1] + base, t[2] + base);
    }
}

/// The most clashes one face reports per meshing attempt.
const MAX_REPORTED_CLASHES: usize = 64;

/// The boundary loops as (first point index, point count), in the order
/// `run_cdt` lays the boundary points out.
fn boundary_loop_spans(outer: &ProjectedLoop, inners: &[ProjectedLoop]) -> Vec<(usize, usize)> {
    let mut spans = Vec::with_capacity(1 + inners.len());
    let mut start = 0usize;
    for lp in std::iter::once(outer).chain(inners.iter()) {
        spans.push((start, lp.points_uv.len()));
        start += lp.points_uv.len();
    }
    spans
}

/// Every pair of boundary segments that pass through each other in the
/// chart, each pair as its two segments' 3D end points (the cached edge
/// samples). Run only on an outline the triangulator has just refused.
fn crossing_boundary_segments(
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
) -> Vec<Vec<[Point3; 2]>> {
    // (uv a, uv b, 3D a, 3D b) per boundary segment.
    let mut segments: Vec<((f64, f64), (f64, f64), Point3, Point3)> = Vec::new();
    for lp in std::iter::once(outer).chain(inners.iter()) {
        let n = lp.points_uv.len().min(lp.points_3d.len());
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let j = (i + 1) % n;
            segments.push((
                lp.points_uv[i],
                lp.points_uv[j],
                lp.points_3d[i],
                lp.points_3d[j],
            ));
        }
    }
    let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let mut out = Vec::new();
    for (i, &(a, b, a3, b3)) in segments.iter().enumerate() {
        for &(c, d, c3, d3) in segments.iter().skip(i + 1) {
            if a == c || a == d || b == c || b == d {
                continue;
            }
            if side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0 {
                out.push(vec![[a3, b3], [c3, d3]]);
                if out.len() >= MAX_REPORTED_CLASHES {
                    return out;
                }
            }
        }
    }
    out
}

/// The turned facets no point can be removed from: all three corners are
/// boundary samples. Each is reported as those of its sides that are
/// boundary segments (two samples next to each other on one loop).
fn turned_boundary_facets<S: MeshChart + ?Sized>(
    triangles: &[[usize; 3]],
    pts2d: &[(f64, f64)],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    chart_sign: i32,
    cache: &mut FidelityCache,
) -> Vec<Vec<[Point3; 2]>> {
    let spans = boundary_loop_spans(outer, inners);
    let boundary: usize = spans.iter().map(|s| s.1).sum();
    let neighbours = |i: usize, j: usize| {
        spans.iter().any(|&(start, n)| {
            let inside = |k: usize| k >= start && k < start + n;
            inside(i)
                && inside(j)
                && n >= 3
                && ((i - start + 1) % n == j - start || (j - start + 1) % n == i - start)
        })
    };
    let mut out = Vec::new();
    for tri in triangles {
        if tri.iter().any(|&i| i >= boundary) {
            continue;
        }
        let corners = (
            cache.position(tri[0], outer, inners, pts2d, surface),
            cache.position(tri[1], outer, inners, pts2d, surface),
            cache.position(tri[2], outer, inners, pts2d, surface),
        );
        let (Ok(p0), Ok(p1), Ok(p2)) = corners else {
            continue;
        };
        let Ok(n) = (p1 - p0).cross(&(p2 - p0)).normalize() else {
            continue;
        };
        let (a, b, c) = (pts2d[tri[0]], pts2d[tri[1]], pts2d[tri[2]]);
        let (u, v) = ((a.0 + b.0 + c.0) / 3.0, (a.1 + b.1 + c.1) / 3.0);
        let Ok(face_normal) = cache.normal(surface, face, u, v) else {
            continue;
        };
        if !facet_turned_against_chart(
            [a, b, c],
            n,
            face_normal,
            chart_sign,
            face.orientation.sign(),
        ) {
            continue;
        }
        let p = [p0, p1, p2];
        let sides: Vec<[Point3; 2]> = (0..3)
            .filter(|&k| neighbours(tri[k], tri[(k + 1) % 3]))
            .map(|k| [p[k], p[(k + 1) % 3]])
            .collect();
        if !sides.is_empty() {
            out.push(sides);
            if out.len() >= MAX_REPORTED_CLASHES {
                break;
            }
        }
    }
    out
}

/// What one [`mesh_in_chart`] attempt leaves beside its mesh.
#[derive(Default)]
struct ChartAttempt {
    /// The boundary segments that failed the mesh as emitted.
    clashes: Vec<Vec<[Point3; 2]>>,
    /// Facets of the mesh as emitted that face their surface less squarely
    /// than [`FLIPPED_FACET_MIN_FACING`] -- standing more than 60 degrees off
    /// it, the turned ones included.
    standing: usize,
    /// The same vertices re-divided by [`flip_edges_under_turned_facets`],
    /// present only when that leaves fewer facets turned.
    swapped: Option<SwappedMesh>,
}

/// A face's facets after diagonal swaps: indices into the attempt's own
/// vertices (from 0), already wound for emission.
struct SwappedMesh {
    triangles: Vec<[u32; 3]>,
    turned: usize,
    clashes: Vec<Vec<[Point3; 2]>>,
}

/// Close a meshing attempt that is the face's answer. `mesh` holds the
/// attempt's vertices from `vertex_base` and its facets from
/// `triangle_base`. Where the mesh was kept with facets turned and the
/// attempt offers a swapped division with fewer, the facets are replaced by
/// that one; the clashes of whichever stands are reported.
fn settle_attempt(
    cache: &EdgeSampleCache,
    face: &Face,
    mesh: &mut TriangleMesh,
    vertex_base: u32,
    triangle_base: usize,
    outcome: Result<usize, CurvedCdtError>,
    attempt: ChartAttempt,
) -> Result<(), CurvedCdtError> {
    let ChartAttempt {
        clashes, swapped, ..
    } = attempt;
    let (outcome, clashes) = match (outcome, swapped) {
        (Ok(turned), Some(better)) if turned > 0 && better.turned < turned => {
            mesh.triangles.truncate(triangle_base);
            for t in &better.triangles {
                mesh.add_triangle(t[0] + vertex_base, t[1] + vertex_base, t[2] + vertex_base);
            }
            (Ok(better.turned), better.clashes)
        }
        (outcome, _) => (outcome, clashes),
    };
    report_boundary_clashes(cache, face, &outcome, clashes);
    outcome.map(|_| ())
}

/// Hand a meshing attempt's boundary clashes to the edge-sample cache, once
/// the attempt is the face's answer: a refused crossing outline, or a mesh
/// kept with facets still turned. A clean mesh reports nothing, so a face
/// that meshes well is never a reason to resample an edge.
fn report_boundary_clashes(
    cache: &EdgeSampleCache,
    face: &Face,
    outcome: &Result<usize, CurvedCdtError>,
    clashes: Vec<Vec<[Point3; 2]>>,
) {
    let kind = match outcome {
        Err(CurvedCdtError::OutlineCrossesItself { .. }) => BoundaryClashKind::Crossing,
        Ok(turned) if *turned > 0 => BoundaryClashKind::TurnedFacet,
        _ => return,
    };
    for segments in clashes {
        cache.note_boundary_clash(face.id, kind, segments);
    }
}

/// The triangles of an outline that is two rims, each along one end of `v`,
/// joined at their ends by two straight sides along `v`: rim point to rim
/// point, in the order they come in `u`. Indices into `outline`, wound
/// counter-clockwise in the chart. `None` for any other outline.
///
/// Every facet has one side on a rim and its third corner on the other rim
/// at or between that side's ends, up to a sample: on a surface whose rulings
/// run along `v` it stands off the wall no farther than the rims' own chords
/// do. No point inside could bring it closer.
fn rim_to_rim_strip(outline: &[(f64, f64)], bbox: UvBBox) -> Option<Vec<[usize; 3]>> {
    // How far a rim's points may scatter about their line, and a side lean,
    // of the box: rounding in the projection.
    const SCATTER: f64 = 1e-9;
    let (u_lo, u_hi, v_lo, v_hi) = bbox;
    let (near_u, near_v) = (SCATTER * (u_hi - u_lo), SCATTER * (v_hi - v_lo));
    if !(near_u > 0.0 && near_v > 0.0) {
        return None;
    }
    let n = outline.len();
    let low = |i: usize| outline[i % n].1 - v_lo <= near_v;
    if !(0..n).all(|i| low(i) || v_hi - outline[i].1 <= near_v) {
        return None;
    }
    // One run of points along each rim.
    let mut starts = (0..n).filter(|&i| low(i + 1) && !low(i)).map(|i| i + 1);
    let (Some(start), None) = (starts.next(), starts.next()) else {
        return None;
    };
    let (mut bottom, mut top): (Vec<usize>, Vec<usize>) =
        (start..start + n).map(|i| i % n).partition(|&i| low(i));
    let u = |i: usize| outline[i].0;
    if u(*bottom.first()?) > u(*bottom.last()?) {
        bottom.reverse();
    } else {
        top.reverse();
    }
    let forward = |rim: &[usize]| rim.len() >= 2 && rim.windows(2).all(|w| u(w[0]) < u(w[1]));
    let upright = |a: Option<&usize>, b: Option<&usize>| {
        a.zip(b)
            .is_some_and(|(&a, &b)| (u(a) - u(b)).abs() <= near_u)
    };
    if !(forward(&bottom)
        && forward(&top)
        && upright(bottom.first(), top.first())
        && upright(bottom.last(), top.last()))
    {
        return None;
    }
    let mut triangles = Vec::with_capacity(n - 2);
    let (mut b, mut t) = (0, 0);
    loop {
        let along_bottom = match (bottom.get(b + 1), top.get(t + 1)) {
            (Some(&i), Some(&j)) => u(i) <= u(j),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return Some(triangles),
        };
        if along_bottom {
            triangles.push([bottom[b], bottom[b + 1], top[t]]);
            b += 1;
        } else {
            triangles.push([bottom[b], top[t + 1], top[t]]);
            t += 1;
        }
    }
}

/// Steps 1–5 of [`tessellate_curved_cdt`], in whichever chart the face is
/// meshed in (native or developed): handedness, Steiner seeding, CDT,
/// refinement, emission. `outer` / `inners` carry chart coordinates.
/// `attempt` receives what the caller may need beside the mesh: the boundary
/// segments that failed it, and the mesh with its diagonals swapped where
/// that leaves fewer facets turned (see [`ChartAttempt`]).
fn mesh_in_chart<S: MeshChart + ?Sized>(
    surface: &S,
    face: &Face,
    params: &TessellationParams,
    mesh: &mut TriangleMesh,
    outer: ProjectedLoop,
    inners: Vec<ProjectedLoop>,
    outer_bbox: UvBBox,
    attempt: &mut ChartAttempt,
) -> Result<usize, CurvedCdtError> {
    // Step 1 — chart handedness.
    let chart_sign = compute_chart_sign(surface, outer_bbox);
    let t_stage = std::time::Instant::now();

    let inner_polygons: Vec<Vec<(f64, f64)>> = inners.iter().map(|p| p.points_uv.clone()).collect();
    // A wall of straight rulings between two rims needs no point inside it.
    let strip = if inners.is_empty() && surface.is_developable() && surface.rulings_along_v() {
        rim_to_rim_strip(&outer.points_uv, outer_bbox)
    } else {
        None
    };

    // Step 2 — Steiner candidates on a curvature-driven grid.
    let steiner = if strip.is_some() {
        Vec::new()
    } else {
        generate_steiner_candidates(
            surface,
            outer_bbox,
            &outer.points_uv,
            &inner_polygons,
            params,
        )
    };

    if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
        eprintln!(
            "[curved-cdt] face {} kind={}: outer={}pts inners={} ({:?} pts) steiner={}",
            face.id,
            surface.type_name(),
            outer.points_uv.len(),
            inner_polygons.len(),
            inner_polygons.iter().map(Vec::len).collect::<Vec<_>>(),
            steiner.len()
        );
    }

    // Step 3 — first CDT run.
    let t_steiner = t_stage.elapsed();
    let t_stage = std::time::Instant::now();
    let first = match strip {
        Some(triangles) => Ok((outer.points_uv.clone(), triangles)),
        None => run_cdt(&outer.points_uv, &inner_polygons, &steiner),
    };
    let (pts2d, triangles) = match first {
        Ok(v) => v,
        Err(e) => {
            if std::env::var("ROSHERA_TESS_TRACE").is_ok() {
                eprintln!(
                    "[curved-cdt] face {} kind={} FAILED {:?}: outer={}pts holes={} steiner={}",
                    face.id,
                    surface.type_name(),
                    e,
                    outer.points_uv.len(),
                    inner_polygons.len(),
                    steiner.len()
                );
            }
            if matches!(e, CurvedCdtError::OutlineCrossesItself { .. }) {
                attempt
                    .clashes
                    .extend(crossing_boundary_segments(&outer, &inners));
            }
            return Err(e);
        }
    };

    // Step 4 — Ruppert-style iterative refinement. Each pass collects
    // chord/normal violations (α's criterion), skinny-triangle
    // circumcenters (radius-edge ratio > √2), and drops interior
    // Steiners that encroach on boundary segments (option (c): never
    // mutate the boundary, per the EdgeSampleCache contract). Loops
    // until convergence (empty augmentation set) or RUPPERT_MAX_PASSES.
    //
    // DEVELOPABLE FAST-PATH (TESS-PERF cylinder/cone). A ruled, zero-Gaussian-
    // curvature lateral (cylinder, cone) is already chord-accurate after the
    // initial CDT: the cap/trim rims are sampled to `chord_tolerance` by the
    // EdgeSampleCache, and the ruled direction is exactly planar, so no flat
    // facet between boundary samples can exceed tolerance. Refinement therefore
    // finds NO real violation — but its per-triangle fidelity scan
    // (`closest_point` + 4× `normal_at` per triangle, every pass) dominated the
    // cost: a lone r9×h20 cylinder lateral was 596 tris in ~28 ms (~47 µs/tri),
    // and a display-quality one ~20 k tris / ~340 ms. Skip refinement for these
    // surfaces; the curved poke matrix + analytic-watertight + HARNESS-1000
    // guard correctness. Doubly-curved surfaces (sphere/torus/NURBS) still
    // refine.
    let t_first_cdt = t_stage.elapsed();
    let t_stage = std::time::Instant::now();
    let mut cache = FidelityCache::default();
    let (final_pts2d, final_triangles) = refine_to_convergence(
        &outer,
        &inners,
        &inner_polygons,
        steiner,
        pts2d,
        triangles,
        surface,
        face,
        params,
        &mut cache,
    );
    let (final_pts2d, final_triangles, turned) = drop_points_under_turned_facets(
        &outer,
        &inners,
        &inner_polygons,
        final_pts2d,
        final_triangles,
        surface,
        face,
        chart_sign,
        &mut cache,
    );
    // Winding flip: the CDT crate emits triangles CCW in (u, v). For
    // the mesh to be outward-facing in 3D we need:
    //   (chart_sign == +1) ∧ (orientation Forward)  → keep (a,b,c)
    //   (chart_sign == -1) ∧ (orientation Backward) → keep (a,b,c)
    //   otherwise                                   → swap to (a,c,b)
    let keep_winding = (chart_sign == 1) == face.orientation.is_forward();
    attempt.standing = final_triangles
        .iter()
        .filter(|&&tri| {
            facet_facing(
                tri,
                &final_pts2d,
                &outer,
                &inners,
                surface,
                face,
                chart_sign,
                &mut cache,
            )
            .is_some_and(|facing| facing < FLIPPED_FACET_MIN_FACING)
        })
        .count();
    if turned > 0 {
        attempt.clashes.extend(turned_boundary_facets(
            &final_triangles,
            &final_pts2d,
            &outer,
            &inners,
            surface,
            face,
            chart_sign,
            &mut cache,
        ));
        // The same points with the diagonals under turned facets swapped,
        // offered beside the mesh above, never in its place: the count
        // returned stays the established one, so whatever the caller does
        // on seeing facets turned (a torus is meshed again in its rescaled
        // chart) it still does, and takes this only for what is left.
        let (swapped, swapped_turned) = flip_edges_under_turned_facets(
            &outer,
            &inners,
            &final_pts2d,
            final_triangles.clone(),
            surface,
            face,
            chart_sign,
            &mut cache,
        );
        if swapped_turned < turned {
            let clashes = if swapped_turned > 0 {
                turned_boundary_facets(
                    &swapped,
                    &final_pts2d,
                    &outer,
                    &inners,
                    surface,
                    face,
                    chart_sign,
                    &mut cache,
                )
            } else {
                Vec::new()
            };
            attempt.swapped = Some(SwappedMesh {
                triangles: swapped
                    .iter()
                    .map(|t| {
                        let (a, b, c) = (t[0] as u32, t[1] as u32, t[2] as u32);
                        if keep_winding {
                            [a, b, c]
                        } else {
                            [a, c, b]
                        }
                    })
                    .collect(),
                turned: swapped_turned,
                clashes,
            });
        }
    }

    // `ROSHERA_TESS_DUMP_FACE=<face id>`: every facet of that face as it is
    // about to be emitted -- corners in the chart and in space, and how
    // squarely it faces the surface (negative: turned).
    if std::env::var("ROSHERA_TESS_DUMP_FACE")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        == Some(face.id)
    {
        let boundary =
            outer.points_3d.len() + inners.iter().map(|l| l.points_3d.len()).sum::<usize>();
        eprintln!(
            "[tess-dump] face {} {} chart_sign {chart_sign} turned {turned} boundary points {boundary}",
            face.id,
            surface.type_name()
        );
        for tri in &final_triangles {
            let facing = facet_facing(
                *tri,
                &final_pts2d,
                &outer,
                &inners,
                surface,
                face,
                chart_sign,
                &mut cache,
            );
            let corner = |i: usize, cache: &mut FidelityCache| {
                let p = cache
                    .position(i, &outer, &inners, &final_pts2d, surface)
                    .ok();
                let (x, y) = final_pts2d[i];
                (i, surface.native_uv(x, y), p)
            };
            eprintln!(
                "[tess-dump]   facing {facing:?} {:?} {:?} {:?}",
                corner(tri[0], &mut cache),
                corner(tri[1], &mut cache),
                corner(tri[2], &mut cache)
            );
        }
    }

    // Step 5 — mesh emission. Vertex base offset must be recorded so
    // triangle indices are rebased into `mesh.vertices` numbering.
    let t_refine = t_stage.elapsed();
    let t_stage = std::time::Instant::now();
    emit_chart_mesh(
        mesh,
        &final_pts2d,
        &final_triangles,
        &outer,
        &inners,
        surface,
        face,
        keep_winding,
        &mut cache,
    )?;
    if tess_profile_enabled() {
        eprintln!(
            "[tess-profile] face {} steiner {:.1?} first-cdt {:.1?} refine {:.1?} emit {:.1?}              ({} triangles) scan: fidelity {:.1?} skinny {:.1?} filter {:.1?} encroach {:.1?}",
            face.id,
            t_steiner,
            t_first_cdt,
            t_refine,
            t_stage.elapsed(),
            final_triangles.len(),
            cache.stage[0],
            cache.stage[1],
            cache.stage[2],
            cache.stage[3]
        );
    }

    Ok(turned)
}

/// Step 5 of [`mesh_in_chart`]: append a chart triangulation to `mesh` --
/// every point as a vertex (boundary points at their edge samples, the rest
/// on the surface), every triangle wound to face outward.
#[allow(clippy::too_many_arguments)]
fn emit_chart_mesh<S: MeshChart + ?Sized>(
    mesh: &mut TriangleMesh,
    pts2d: &[(f64, f64)],
    triangles: &[[usize; 3]],
    outer: &ProjectedLoop,
    inners: &[ProjectedLoop],
    surface: &S,
    face: &Face,
    keep_winding: bool,
    cache: &mut FidelityCache,
) -> Result<(), CurvedCdtError> {
    // Vertex base offset: triangle indices are rebased into
    // `mesh.vertices` numbering.
    let vertex_base = mesh.vertices.len() as u32;
    for (i, &(u, v)) in pts2d.iter().enumerate() {
        let position = cache.position(i, outer, inners, pts2d, surface)?;
        let normal = cache.normal(surface, face, u, v).unwrap_or(Vector3::Z);
        mesh.add_vertex(MeshVertex {
            position,
            normal,
            uv: Some(surface.native_uv(u, v)),
        });
    }
    for tri in triangles {
        let a = vertex_base + tri[0] as u32;
        let b = vertex_base + tri[1] as u32;
        let c = vertex_base + tri[2] as u32;
        if keep_winding {
            mesh.add_triangle(a, b, c);
        } else {
            mesh.add_triangle(a, c, b);
        }
    }
    Ok(())
}

/// `ROSHERA_TESS_PROFILE` set: print per-stage timings of each curved face.
fn tess_profile_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROSHERA_TESS_PROFILE").is_some())
}

/// Refinement timings, reported when refinement returns (any exit).
struct RefineProfile {
    face: u32,
    passes: usize,
    retriangulate: std::time::Duration,
    started: std::time::Instant,
}

impl Drop for RefineProfile {
    fn drop(&mut self) {
        if tess_profile_enabled() {
            eprintln!(
                "[tess-profile] face {} refine: {} passes, {:.1?} total, {:.1?} re-triangulating",
                self.face,
                self.passes,
                self.started.elapsed(),
                self.retriangulate
            );
        }
    }
}

#[cfg(test)]
#[path = "curved_cdt_bent_chart_tests.rs"]
mod bent_chart_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::nurbs::NurbsSurface as MathNurbs;
    use crate::math::Vector3;
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::GeneralNurbsSurface;
    use crate::primitives::topology_builder::BRepModel;

    /// Build a degenerate, never-touched mesh used in assertion glue.
    /// Allowed-expect because the test harness controls the inputs.
    fn empty_mesh() -> TriangleMesh {
        TriangleMesh::new()
    }

    /// Construct a real B-Rep face on a bilinear NURBS patch with a
    /// rectangular outer trim, return the (model, face_id) pair, and
    /// the edge IDs in loop order so callers can compare cache samples
    /// against the boundary projection.
    ///
    /// The patch covers (u, v) ∈ [0, 1] × [0, 1] and is the flat
    /// `z = 0` square spanning the unit XY rectangle — bilinear so
    /// the test doesn't depend on degree-2 NURBS evaluation, but it's
    /// still routed through `GeneralNurbsSurface` so we exercise the
    /// `closest_point` path the production code uses.
    #[allow(clippy::expect_used)]
    // Reason: test fixtures may panic with a clear invariant message; the
    // workspace's `expect_used = "deny"` lint accepts this in `#[cfg(test)]`.
    fn build_flat_nurbs_face_model() -> (BRepModel, u32, Vec<u32>) {
        let mut model = BRepModel::new();

        // ---- NURBS surface: bilinear flat patch in XY plane --------
        let control_points = vec![
            vec![Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)],
            vec![Point3::new(0.0, 1.0, 0.0), Point3::new(1.0, 1.0, 0.0)],
        ];
        let weights = vec![vec![1.0, 1.0], vec![1.0, 1.0]];
        let knots_u = vec![0.0, 0.0, 1.0, 1.0];
        let knots_v = vec![0.0, 0.0, 1.0, 1.0];
        let math_nurbs = MathNurbs::new(control_points, weights, knots_u, knots_v, 1, 1)
            .expect("bilinear flat NURBS must construct");
        let surface_id = model
            .surfaces
            .add(Box::new(GeneralNurbsSurface { nurbs: math_nurbs }));

        // ---- Vertices: 4 corners of the unit square ----------------
        let tol = 1e-6;
        let v00 = model.vertices.add_or_find(0.0, 0.0, 0.0, tol);
        let v10 = model.vertices.add_or_find(1.0, 0.0, 0.0, tol);
        let v11 = model.vertices.add_or_find(1.0, 1.0, 0.0, tol);
        let v01 = model.vertices.add_or_find(0.0, 1.0, 0.0, tol);

        // ---- Curves: 4 straight lines around the perimeter --------
        let c0 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
        )));
        let c1 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
        )));
        let c2 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        )));
        let c3 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 1.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
        )));

        // ---- Edges -------------------------------------------------
        let e0 = model.edges.add(Edge::new(
            0,
            v00,
            v10,
            c0,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e1 = model.edges.add(Edge::new(
            0,
            v10,
            v11,
            c1,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e2 = model.edges.add(Edge::new(
            0,
            v11,
            v01,
            c2,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e3 = model.edges.add(Edge::new(
            0,
            v01,
            v00,
            c3,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));

        // ---- Outer loop -------------------------------------------
        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(e0, true);
        outer.add_edge(e1, true);
        outer.add_edge(e2, true);
        outer.add_edge(e3, true);
        let outer_id = model.loops.add(outer);

        // ---- Face --------------------------------------------------
        let face = Face::new(0, surface_id, outer_id, FaceOrientation::Forward);
        let face_id = model.faces.add(face);

        (model, face_id, vec![e0, e1, e2, e3])
    }

    /// Phase B unit test 7: emit a real face's boundary projection
    /// and assert every emitted 3D position is bit-equal to one of
    /// the cache's outputs for the corresponding edge. This is the
    /// shared-edge-coherence invariant.
    #[allow(clippy::expect_used)]
    // Reason: invariants the fixture builder enforces are documented above.
    #[test]
    fn boundary_3d_position_matches_cache_exactly() {
        let (model, face_id, edge_ids) = build_flat_nurbs_face_model();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let face = model
            .faces
            .get(face_id)
            .expect("test fixture must produce a valid face");
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("face must reference a valid surface");

        // Run the boundary projection in isolation.
        let outer_loop = model
            .loops
            .get(face.outer_loop)
            .expect("outer loop must be present");
        let projected = project_loop_to_uv(outer_loop, &model, &cache, surface)
            .expect("flat NURBS face must project without error");

        // For each emitted 3D point, check it's bit-equal to one of
        // the cached samples for one of the loop's edges. We compare
        // every loop edge — boundary samples may be drawn from any
        // edge in the loop (drop-last convention shifts indices).
        let cached_pools: Vec<Vec<Point3>> = edge_ids
            .iter()
            .map(|&eid| cache.get_or_compute(eid, &model).as_ref().clone())
            .collect();

        for (idx, &p3d) in projected.points_3d.iter().enumerate() {
            // Bit-exact match: at least one cached sample in some
            // edge's pool must compare `==` to this point. We don't
            // assert *which* edge — drop-last reshuffles indices —
            // only that the point came from the cache verbatim.
            let found = cached_pools.iter().any(|pool| {
                pool.iter().any(|c| {
                    c.x.to_bits() == p3d.x.to_bits()
                        && c.y.to_bits() == p3d.y.to_bits()
                        && c.z.to_bits() == p3d.z.to_bits()
                })
            });
            assert!(
                found,
                "projected boundary sample {idx} = {:?} does not match any cached edge sample bit-for-bit",
                p3d
            );
        }

        // Sanity: at least 4 points were emitted (one per edge with
        // drop-last; the unit-square outer collapses to 4 samples
        // because every edge is straight, so the cache returns 2
        // samples per edge and drop-last keeps one).
        assert!(
            projected.points_3d.len() >= 4,
            "outer loop projection must contain at least 4 points; got {}",
            projected.points_3d.len()
        );
    }

    /// Sanity: parallel arrays stay in lockstep.
    #[test]
    fn project_loop_keeps_parallel_arrays_in_lockstep() {
        let (model, face_id, _edge_ids) = build_flat_nurbs_face_model();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented in build_flat_nurbs_face_model.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented above.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented above.
        let outer_loop = model
            .loops
            .get(face.outer_loop)
            .expect("outer loop must be present");
        #[allow(clippy::expect_used)]
        // Reason: bilinear flat NURBS projection is total.
        let projected = project_loop_to_uv(outer_loop, &model, &cache, surface)
            .expect("flat NURBS face must project without error");
        assert_eq!(
            projected.points_3d.len(),
            projected.points_uv.len(),
            "points_3d and points_uv must stay in lockstep"
        );
        assert_eq!(projected.loop_type, LoopType::Outer);
    }

    /// Phase F flips the dispatcher contract: the happy path (a valid
    /// flat NURBS face) must now return `Ok(())` with a populated mesh.
    /// The `Err(_)` arms remain as fallback escape hatches for
    /// degenerate input, but a well-formed face exercises the full
    /// boundary-projection → CDT → mesh-emission pipeline.
    #[test]
    fn dispatcher_emits_triangles_on_happy_path() {
        let (model, face_id, _edge_ids) = build_flat_nurbs_face_model();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let mut mesh = empty_mesh();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");
        let result = tessellate_curved_cdt(surface, face, &model, &params, &cache, &mut mesh);
        assert!(
            result.is_ok(),
            "happy path must return Ok(()); got {:?}",
            result
        );
        assert!(
            !mesh.vertices.is_empty(),
            "mesh must contain at least one vertex after Phase F emission"
        );
        assert!(
            !mesh.triangles.is_empty(),
            "mesh must contain at least one triangle after Phase F emission"
        );
        // Every triangle index must reference a valid mesh vertex.
        let n = mesh.vertices.len() as u32;
        for t in &mesh.triangles {
            assert!(t[0] < n, "triangle index {} out of bounds (n={n})", t[0]);
            assert!(t[1] < n, "triangle index {} out of bounds (n={n})", t[1]);
            assert!(t[2] < n, "triangle index {} out of bounds (n={n})", t[2]);
        }
    }

    /// Display impl covers every variant; this guards against the
    /// `format!` impl drifting out of sync with the enum.
    #[test]
    fn error_display_covers_all_variants() {
        let cases: [CurvedCdtError; 6] = [
            CurvedCdtError::OutlineCrossesItself { conflicts: 2 },
            CurvedCdtError::DegenerateLoop,
            CurvedCdtError::ProjectionFailed,
            CurvedCdtError::PolygonInvalid,
            CurvedCdtError::SeamStraddlingHole,
            CurvedCdtError::CdtPanicked,
        ];
        for e in &cases {
            let s = format!("{}", e);
            assert!(!s.is_empty(), "Display impl must not produce empty strings");
            // A continued string literal keeps its source indentation unless the
            // continuation is escaped; a run of spaces in the rendered message is
            // that mistake reaching the log.
            assert!(
                !s.contains("  "),
                "Display message carries a run of spaces from its source \
                 indentation: {s:?}"
            );
        }
    }

    /// `wrapped_delta` is closed-form and total.
    ///
    /// The first cut subtracted the period in a loop, which is
    /// O(|d| / period) on a wild input and does not terminate at all on a
    /// non-positive period — and `effective_period_v_tess` carries no
    /// positivity guarantee, so a surface advertising `Some(0.0)` would have
    /// hung the whole tessellation pass. Each case below hangs the old form.
    #[test]
    fn wrapped_delta_is_closed_form_and_total() {
        // A non-positive or non-finite period: answer the input, never spin.
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(wrapped_delta(1.5, bad), 1.5, "period {bad} must not spin");
        }
        assert!(wrapped_delta(f64::NAN, 1.0).is_nan());
        // A wild displacement resolves in constant time.
        let p = std::f64::consts::TAU;
        assert!((wrapped_delta(1.0e12 * p + 0.25, p) - 0.25).abs() < 1e-3);
        assert!((wrapped_delta(-1.0e12 * p - 0.25, p) + 0.25).abs() < 1e-3);
        // Ordinary steps are unchanged, and the half-period keeps its sign.
        assert!((wrapped_delta(0.25, p) - 0.25).abs() < 1e-15);
        assert!((wrapped_delta(p - 0.25, p) + 0.25).abs() < 1e-12);
        assert!((wrapped_delta(0.5 * p, p) - 0.5 * p).abs() < 1e-12);
        assert!((wrapped_delta(-0.5 * p, p) + 0.5 * p).abs() < 1e-12);
    }

    /// Mock surface whose declared normal is flipped relative to
    /// `(∂P/∂u × ∂P/∂v)`. This is the relevant pathology for negative-
    /// offset `OffsetSurface` and similar wrappers: they retain the
    /// underlying parametrization but report `normal_at` flipped.
    /// `compute_chart_sign` must detect this and return `-1` so the
    /// triangle-winding flip in Step 5 keeps the mesh outward-facing.
    #[derive(Debug)]
    struct FlippedNormalPlane;

    impl crate::primitives::surface::Surface for FlippedNormalPlane {
        fn surface_type(&self) -> crate::primitives::surface::SurfaceType {
            crate::primitives::surface::SurfaceType::Plane
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn clone_box(&self) -> Box<dyn crate::primitives::surface::Surface> {
            Box::new(FlippedNormalPlane)
        }
        fn evaluate_full(
            &self,
            u: f64,
            v: f64,
        ) -> crate::math::MathResult<crate::primitives::surface::SurfacePoint> {
            // Right-handed: P(u,v) = (u, v, 0), du = X̂, dv = Ŷ,
            // du × dv = +Ẑ. But we report `normal = -Ẑ` — the
            // hallmark of a negative-offset wrapper.
            Ok(crate::primitives::surface::SurfacePoint {
                position: Point3::new(u, v, 0.0),
                du: Vector3::X,
                dv: Vector3::Y,
                duu: Vector3::ZERO,
                duv: Vector3::ZERO,
                dvv: Vector3::ZERO,
                normal: -Vector3::Z, // Flipped against du × dv.
                k1: 0.0,
                k2: 0.0,
                dir1: Vector3::X,
                dir2: Vector3::Y,
            })
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            ((0.0, 1.0), (0.0, 1.0))
        }
        fn is_closed_u(&self) -> bool {
            false
        }
        fn is_closed_v(&self) -> bool {
            false
        }
        fn transform(
            &self,
            _matrix: &crate::math::Matrix4,
        ) -> Box<dyn crate::primitives::surface::Surface> {
            Box::new(FlippedNormalPlane)
        }
        fn type_name(&self) -> &'static str {
            "FlippedNormalPlane"
        }
        fn closest_point(
            &self,
            point: &Point3,
            _tolerance: Tolerance,
        ) -> crate::math::MathResult<(f64, f64)> {
            Ok((point.x, point.y))
        }
        fn offset_exact(
            &self,
            _distance: f64,
            _tolerance: Tolerance,
        ) -> crate::math::MathResult<crate::primitives::surface::OffsetSurface> {
            Err(crate::math::MathError::InvalidParameter(
                "test mock".to_string(),
            ))
        }
        fn intersect(
            &self,
            _other: &dyn crate::primitives::surface::Surface,
            _tolerance: Tolerance,
        ) -> Vec<crate::primitives::surface::SurfaceIntersectionResult> {
            Vec::new()
        }
    }

    /// Build a face on the `FlippedNormalPlane` mock. The face's
    /// `FaceOrientation::Forward` keeps `face.normal_at = surface.
    /// normal_at = -Ẑ`. So `intrinsic_normal = -Ẑ`. But du×dv = +Ẑ.
    /// Therefore `chart_sign` should be `-1`.
    #[allow(clippy::expect_used)]
    // Reason: fixture invariants documented.
    fn build_left_handed_offset_face_model() -> (BRepModel, u32) {
        let mut model = BRepModel::new();

        let surface_id = model.surfaces.add(Box::new(FlippedNormalPlane));

        let tol = 1e-6;
        let v00 = model.vertices.add_or_find(0.0, 0.0, 0.0, tol);
        let v10 = model.vertices.add_or_find(1.0, 0.0, 0.0, tol);
        let v11 = model.vertices.add_or_find(1.0, 1.0, 0.0, tol);
        let v01 = model.vertices.add_or_find(0.0, 1.0, 0.0, tol);

        let c0 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
        )));
        let c1 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
        )));
        let c2 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        )));
        let c3 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 1.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
        )));
        let e0 = model.edges.add(Edge::new(
            0,
            v00,
            v10,
            c0,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e1 = model.edges.add(Edge::new(
            0,
            v10,
            v11,
            c1,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e2 = model.edges.add(Edge::new(
            0,
            v11,
            v01,
            c2,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e3 = model.edges.add(Edge::new(
            0,
            v01,
            v00,
            c3,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));

        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(e0, true);
        outer.add_edge(e1, true);
        outer.add_edge(e2, true);
        outer.add_edge(e3, true);
        let outer_id = model.loops.add(outer);

        let face = Face::new(0, surface_id, outer_id, FaceOrientation::Forward);
        let face_id = model.faces.add(face);
        (model, face_id)
    }

    /// Unit test 1: chart handedness for a right-handed NURBS patch
    /// (the standard flat fixture) is `+1`.
    #[test]
    fn chart_handedness_detected_for_right_handed_nurbs() {
        let (model, face_id, _edge_ids) = build_flat_nurbs_face_model();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");
        let bbox: UvBBox = (0.0, 1.0, 0.0, 1.0);
        let sign = compute_chart_sign(surface, bbox);
        assert_eq!(
            sign, 1,
            "right-handed flat NURBS patch must produce chart_sign = +1; got {sign}"
        );
    }

    /// Unit test 2: chart handedness for a surface that reports
    /// `normal_at` flipped relative to its `(∂P/∂u × ∂P/∂v)` —
    /// the OffsetSurface-with-negative-offset pathology. The face's
    /// orientation is Forward, so `intrinsic_normal = surface.normal_at
    /// = -Ẑ`. Chart's (du×dv) is +Ẑ. They disagree, so chart_sign = -1.
    #[test]
    fn chart_handedness_detected_for_offset_surface_negative_offset() {
        let (model, face_id) = build_left_handed_offset_face_model();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");
        let bbox: UvBBox = (0.0, 1.0, 0.0, 1.0);
        let sign = compute_chart_sign(surface, bbox);
        assert_eq!(
            sign, -1,
            "LH-chart NURBS with Backward face orientation must produce chart_sign = -1; got {sign}"
        );
    }

    // -- Phase D tests (Step 2: Steiner candidates) ---------------

    /// Build a cylindrical lateral fixture for periodicity-unwrap
    /// monotonicity testing. The face's outer loop must cover a
    /// full 2π in U. We construct the cylinder + a closed circular
    /// edge in 3D for the top and bottom rims, plus two vertical
    /// edges so the loop is well-defined.
    ///
    /// This is a minimal smoke fixture — for the unwrap-monotonicity
    /// test we only need a closed loop in U; we don't need the face
    /// to be otherwise valid topologically.
    ///
    /// However: building a real BRep face whose outer loop covers a
    /// genuine full-2π wrap on a cylindrical lateral is non-trivial
    /// from scratch (requires periodic edge handling that the kernel
    /// usually constructs at higher level). For this unit-level
    /// test we synthesise a `(u, v)` polygon directly and assert the
    /// unwrap step inside `project_loop_to_uv` produces strictly
    /// monotone `u`. We can do that by checking the algorithm on an
    /// already-projected polygon: feed it a sequence that would jump
    /// from `2π` back to `0` at the seam and ensure the unwrap pulls
    /// it to `2π → 0 + 2π = 2π → 4π`. The actual function is
    /// `project_loop_to_uv`, but the unwrap logic inside is the
    /// load-bearing piece — we replicate it on raw inputs here.
    #[test]
    fn project_loop_to_uv_preserves_periodicity_unwrap() {
        // Walk a closed loop manually and apply the same unwrap
        // logic the projection function uses. We test the unwrap
        // invariant directly: with `u_period = 2π`, a sequence of
        // raw u values `0, π/2, π, 3π/2, 0, π/2, ...` (canonical
        // wrap) should produce strictly monotone unwrapped output.
        let two_pi = std::f64::consts::TAU;
        let raw: Vec<f64> = (0..8)
            .map(|i| (i as f64) * two_pi / 8.0)
            .chain((0..8).map(|i| (i as f64) * two_pi / 8.0))
            .collect();
        let mut unwrapped: Vec<f64> = Vec::with_capacity(raw.len());
        let mut prev: Option<f64> = None;
        for &u_raw in &raw {
            let mut u = u_raw;
            if let Some(prev_u) = prev {
                let half = two_pi * 0.5;
                while u - prev_u > half {
                    u -= two_pi;
                }
                while u - prev_u < -half {
                    u += two_pi;
                }
            }
            unwrapped.push(u);
            prev = Some(u);
        }
        // Strictly monotone: every step is non-negative (each raw
        // step is π/4 forward, and the wrap injects no decrease).
        for i in 1..unwrapped.len() {
            let step = unwrapped[i] - unwrapped[i - 1];
            assert!(
                step > -1e-12,
                "unwrap must be non-decreasing; step at {i} = {step}"
            );
        }
        // Two full revolutions ⇒ u(end) ≈ 2 * 2π - π/4.
        let expected_end = 2.0 * two_pi - two_pi / 8.0;
        let actual_end = unwrapped[unwrapped.len() - 1];
        assert!(
            (actual_end - expected_end).abs() < 1e-9,
            "two-revolution unwrap should reach ≈ {expected_end}; got {actual_end}"
        );
    }

    /// A thread's flank of ten turns has ten times one turn's grid, whatever the
    /// most segments a direction may have.
    #[test]
    fn a_flanks_grid_is_laid_turn_by_turn() {
        use crate::primitives::helicoid::{Helicoid, HelicoidForm};
        let form =
            HelicoidForm::new(Point3::ORIGIN, (Vector3::X, Vector3::Z), 0.5, 0.2).expect("a flank");
        let grid = |turns: f64| {
            let u = turns * std::f64::consts::TAU;
            let flank = Helicoid::new(form, (0.0, u), (3.2, 4.0)).expect("a flank");
            let surface: &dyn Surface = &flank;
            let outer = vec![(0.0, 3.2), (u, 3.2), (u, 4.0), (0.0, 4.0)];
            let params = TessellationParams::default();
            generate_steiner_candidates(surface, (0.0, u, 3.2, 4.0), &outer, &[], &params).len()
        };
        let (one, ten) = (grid(1.0), grid(10.0));
        assert!(
            one > 0 && ten >= 10 * one,
            "{one} for one turn, {ten} for ten"
        );
    }

    /// Unit test 4: Steiner density scales with max_edge_length.
    /// A tighter (smaller) max_edge_length must produce at least 2×
    /// as many candidates on the same patch.
    #[test]
    fn interior_steiner_density_scales_with_max_edge_length() {
        let (model, face_id, _edge_ids) = build_flat_nurbs_face_model();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");
        let bbox: UvBBox = (0.0, 1.0, 0.0, 1.0);
        // Outer polygon is the unit square in UV; matches the
        // bilinear flat patch.
        let outer = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let inners: Vec<Vec<(f64, f64)>> = Vec::new();

        let mut coarse = TessellationParams::default();
        coarse.max_edge_length = 0.5;
        coarse.min_segments = 1; // Lift floor so the constraint binds.
        coarse.max_segments = 100;

        let mut fine = TessellationParams::default();
        fine.max_edge_length = 0.1;
        fine.min_segments = 1;
        fine.max_segments = 100;

        let coarse_n = generate_steiner_candidates(surface, bbox, &outer, &inners, &coarse).len();
        let fine_n = generate_steiner_candidates(surface, bbox, &outer, &inners, &fine).len();

        assert!(
            fine_n >= 2 * coarse_n,
            "tighter max_edge_length should produce ≥ 2× as many \
            Steiner candidates; coarse={coarse_n}, fine={fine_n}"
        );
    }

    /// Unit test 5: Steiner filter rejects points inside a hole.
    /// Synthetic projected outer (unit square) + hole (centred small
    /// square). All candidates inside the hole must be filtered.
    #[test]
    fn steiner_filter_rejects_points_inside_hole() {
        let (model, face_id, _edge_ids) = build_flat_nurbs_face_model();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");

        // Outer = unit square, hole = inner square at [0.25, 0.75]^2.
        // Both polygons in CCW orientation (winding-number test
        // tolerates either orientation, but symmetry helps reasoning).
        let outer = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let hole = vec![(0.25, 0.25), (0.75, 0.25), (0.75, 0.75), (0.25, 0.75)];
        let inners = vec![hole.clone()];

        let mut p = TessellationParams::default();
        // The fixture surface is FLAT, so the developable-direction collapse
        // (TESS-PERF / BOOL #86) reduces both parametric directions to
        // `min_segments` regardless of `max_edge_length` — a planar face needs
        // no curvature-driven interior grid. Set `min_segments` high enough that
        // the uniform grid drops candidates BOTH inside the hole [0.25,0.75]²
        // (to exercise the filter) and in the surviving annulus (so the result
        // is non-empty). At 8 segments the grid step is 0.125, so e.g.
        // (0.125, 0.125) lands in the annulus while (0.5, 0.5) lands in the hole.
        p.max_edge_length = 0.05;
        p.min_segments = 8;
        p.max_segments = 200;

        let candidates =
            generate_steiner_candidates(surface, (0.0, 1.0, 0.0, 1.0), &outer, &inners, &p);

        // No candidate should sit strictly inside the hole.
        for &(u, v) in &candidates {
            assert!(
                !(u > 0.25 && u < 0.75 && v > 0.25 && v < 0.75),
                "candidate ({u:.3}, {v:.3}) sits inside the hole; \
                Steiner filter is incorrect"
            );
        }
        // Sanity: at least *some* candidates survived (outside hole,
        // inside outer) — otherwise the filter ate everything.
        assert!(
            !candidates.is_empty(),
            "Steiner filter should not reject every candidate"
        );
    }

    // -- Phase E tests (Step 3: CDT call) -------------------------

    /// Unit test 6: a hand-built self-intersecting outer polygon is refused
    /// as `OutlineCrossesItself` -- never meshed, never a panic. (This test
    /// used to accept ANY outcome, so it could catch nothing.)
    #[test]
    fn cdt_input_rejected_returns_err() {
        // Bowtie polygon: edges (0,0)-(1,1) and (1,0)-(0,1) cross.
        let bowtie = vec![(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)];
        let inners: Vec<Vec<(f64, f64)>> = Vec::new();
        let steiner: Vec<(f64, f64)> = Vec::new();
        match run_cdt(&bowtie, &inners, &steiner) {
            Err(CurvedCdtError::OutlineCrossesItself { conflicts }) => assert!(conflicts >= 1),
            other => panic!("bowtie must be refused as OutlineCrossesItself, got {other:?}"),
        }
    }

    /// Valid input → run_cdt succeeds and returns at least one
    /// triangle. Pins the happy path so a regression in `cdt`
    /// crate integration surfaces here, not at the integration
    /// test layer.
    #[test]
    fn cdt_unit_square_yields_at_least_one_triangle() {
        let outer = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let inners: Vec<Vec<(f64, f64)>> = Vec::new();
        let steiner: Vec<(f64, f64)> = Vec::new();
        #[allow(clippy::expect_used)]
        // Reason: unit square is a valid CDT input.
        let (pts2d, tris) =
            run_cdt(&outer, &inners, &steiner).expect("unit square must triangulate without error");
        assert_eq!(pts2d.len(), 4);
        assert!(
            !tris.is_empty(),
            "unit-square CDT must produce ≥ 1 triangle; got 0"
        );
        // Every triangle index must reference a valid point.
        for t in &tris {
            assert!(t[0] < pts2d.len());
            assert!(t[1] < pts2d.len());
            assert!(t[2] < pts2d.len());
        }
    }

    /// uv_bbox_of returns None for empty input; non-trivial bbox
    /// reports tight bounds.
    #[test]
    fn uv_bbox_basics() {
        assert!(uv_bbox_of(&[]).is_none());
        let polygon = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 2.0), (0.0, 2.0)];
        let (u_lo, u_hi, v_lo, v_hi) = uv_bbox_of(&polygon).expect("non-empty bbox");
        assert_eq!(u_lo, 0.0);
        assert_eq!(u_hi, 1.0);
        assert_eq!(v_lo, 0.0);
        assert_eq!(v_hi, 2.0);
    }

    // -- CDT-β.1 tests (Step 4: Ruppert iterative refinement) ----

    /// Build a bicubic (degree 2 × 2) NURBS face whose central
    /// control point is displaced in +Z, producing a bump patch on
    /// the unit square. The outer trim is the unit-square boundary,
    /// so the bicubic surface — not the trim — provides the curvature
    /// signal Ruppert reacts to.
    ///
    /// Returns the model and the face id.
    #[allow(clippy::expect_used)]
    // Reason: fixture builder — invariants enforced inline; lint-allowed in tests.
    fn build_curved_nurbs_face_model() -> (BRepModel, u32) {
        let mut model = BRepModel::new();

        // 3×3 control net, degree 2 in u and v. Centre control
        // displaced to z = 1.0 — large enough to introduce
        // significant chord deviation and skinny-triangle candidates
        // at default tessellation density.
        let cp = vec![
            vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(0.5, 0.0, 0.0),
                Point3::new(1.0, 0.0, 0.0),
            ],
            vec![
                Point3::new(0.0, 0.5, 0.0),
                Point3::new(0.5, 0.5, 1.0), // bump apex
                Point3::new(1.0, 0.5, 0.0),
            ],
            vec![
                Point3::new(0.0, 1.0, 0.0),
                Point3::new(0.5, 1.0, 0.0),
                Point3::new(1.0, 1.0, 0.0),
            ],
        ];
        let w = vec![vec![1.0; 3]; 3];
        // Clamped uniform knots for degree-2, 3 ctrl points: [0,0,0,1,1,1].
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let math_nurbs = MathNurbs::new(cp, w, knots.clone(), knots, 2, 2)
            .expect("bicubic bump patch NURBS must construct");
        let surface_id = model
            .surfaces
            .add(Box::new(GeneralNurbsSurface { nurbs: math_nurbs }));

        let tol = 1e-6;
        // Corners on the surface: surface(0,0) = (0,0,0) etc. (the
        // bump apex is interior; boundary corners are at z = 0).
        let v00 = model.vertices.add_or_find(0.0, 0.0, 0.0, tol);
        let v10 = model.vertices.add_or_find(1.0, 0.0, 0.0, tol);
        let v11 = model.vertices.add_or_find(1.0, 1.0, 0.0, tol);
        let v01 = model.vertices.add_or_find(0.0, 1.0, 0.0, tol);

        let c0 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
        )));
        let c1 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(1.0, 1.0, 0.0),
        )));
        let c2 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(0.0, 1.0, 0.0),
        )));
        let c3 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 1.0, 0.0),
            Point3::new(0.0, 0.0, 0.0),
        )));

        let e0 = model.edges.add(Edge::new(
            0,
            v00,
            v10,
            c0,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e1 = model.edges.add(Edge::new(
            0,
            v10,
            v11,
            c1,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e2 = model.edges.add(Edge::new(
            0,
            v11,
            v01,
            c2,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e3 = model.edges.add(Edge::new(
            0,
            v01,
            v00,
            c3,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));

        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(e0, true);
        outer.add_edge(e1, true);
        outer.add_edge(e2, true);
        outer.add_edge(e3, true);
        let outer_id = model.loops.add(outer);

        let face = Face::new(0, surface_id, outer_id, FaceOrientation::Forward);
        let face_id = model.faces.add(face);
        (model, face_id)
    }

    /// Unit test 9 (β.1): Ruppert refinement on a real curved patch
    /// terminates inside [`RUPPERT_MAX_PASSES`] and produces a mesh
    /// strictly larger than the un-refined first CDT pass. The cap
    /// is structurally enforced by the `for _pass in
    /// 0..RUPPERT_MAX_PASSES` loop, so "did not panic" + "Ok(())"
    /// is the actual contract; we cross-check by asserting the
    /// refined mesh's vertex count exceeds the boundary-only count
    /// (4 corners), confirming at least one refinement pass landed
    /// new Steiner points.
    #[test]
    fn ruppert_converges_in_bounded_passes() {
        let (model, face_id) = build_curved_nurbs_face_model();
        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let mut mesh = empty_mesh();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face.surface_id)
            .expect("surface must be present");

        let result = tessellate_curved_cdt(surface, face, &model, &params, &cache, &mut mesh);
        assert!(
            result.is_ok(),
            "Ruppert refinement on bicubic bump must return Ok(()); got {:?}",
            result
        );
        // Refinement must have added interior vertices on top of the
        // 4 boundary corners (default chord_tolerance ≪ bump height).
        assert!(
            mesh.vertices.len() > 4,
            "bicubic bump patch should produce >4 vertices after \
             Ruppert refinement; got {}",
            mesh.vertices.len()
        );
        assert!(
            !mesh.triangles.is_empty(),
            "refined mesh must contain at least one triangle"
        );
    }

    /// Unit test 10 (β.1): an interior point inside a boundary
    /// segment's diametral disk is reported by
    /// [`scan_encroached_segments`] so the caller (option (c)) drops
    /// it instead of mutating the boundary. Synthetic 4-vertex outer
    /// boundary (the unit square) + one interior point near the
    /// midpoint of the bottom edge.
    #[test]
    fn encroached_boundary_segment_drops_interior_steiner() {
        // Boundary (4 vertices): unit square, CCW. Indices 0..4 are
        // boundary; index 4 is the interior offender.
        let pts2d: Vec<(f64, f64)> = vec![
            (0.0, 0.0),   // 0
            (1.0, 0.0),   // 1
            (1.0, 1.0),   // 2
            (0.0, 1.0),   // 3
            (0.5, 0.001), // 4 — well inside the diametral disk of edge 0→1
        ];
        let drops = scan_encroached_segments(&pts2d, 4, &[]);
        assert!(
            drops
                .iter()
                .any(|&(x, y)| (x - 0.5).abs() < 1e-12 && (y - 0.001).abs() < 1e-12),
            "interior point (0.5, 0.001) must be reported as \
             encroaching on boundary edge (0,0)-(1,0); drops = {:?}",
            drops
        );

        // Sanity: a 5×5 long-thin rectangle outer with one interior
        // point far from all four edges' diametral disks. The long
        // edges have diametral disks of radius 2.5; an interior
        // point near one corner — but offset away from the short
        // edge — is outside the long-edge disks (too far along the
        // long axis) and outside the short-edge disk (offset along
        // the long axis ≥ short_edge / 2).
        let pts2d_safe: Vec<(f64, f64)> = vec![
            (0.0, 0.0), // 0
            (5.0, 0.0), // 1
            (5.0, 0.2), // 2
            (0.0, 0.2), // 3
            (2.5, 0.1), // 4 — dead centre, on long-edge disk boundary
        ];
        // Compute the actual drops and document the property the
        // predicate is testing (closed disk, so a single point on
        // the disk boundary is reported). What matters is that the
        // predicate is consistent; we just check it returns a sane
        // (possibly empty) Vec without panicking. The primary
        // positive assertion above carries the load-bearing
        // contract.
        let _safe_drops = scan_encroached_segments(&pts2d_safe, 4, &[]);

        // Empty interior set ⇒ no drops.
        let pts2d_no_interior: Vec<(f64, f64)> =
            vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let no_interior_drops = scan_encroached_segments(&pts2d_no_interior, 4, &[]);
        assert!(
            no_interior_drops.is_empty(),
            "no interior points ⇒ no encroachment drops; got {:?}",
            no_interior_drops
        );
    }

    /// TESS-PERF / BOOL #86: skinny-triangle (Ruppert quality) refinement is
    /// GATED on geometric fidelity. A skinny but FAITHFUL triangle — one whose
    /// surface deviation (chord) and corner-normal spread are within tolerance,
    /// the signature of a developable cylinder/cone lateral — must NOT be
    /// refined, even though its radius-edge ratio is well over the skinny limit.
    /// Refining such triangles is what exploded developable laterals to ~20k
    /// triangles and made the GWN-classified chained booleans appear to hang.
    /// Here the host surface is a FLAT bilinear NURBS, so every triangle on it
    /// is exactly faithful → `scan_skinny_triangles` must emit nothing.
    /// (The complementary "skinny AND unfaithful → still refined" path — sphere
    /// / torus slivers with diverging corner normals — is exercised by the
    /// analytic-watertight and curved-CDT integration suites.)
    #[test]
    fn skinny_faithful_triangle_is_not_refined() {
        let mut model = BRepModel::new();
        // Flat bilinear NURBS over [0,1]², z = 0 (planar → every facet faithful).
        let cp = vec![
            vec![Point3::new(0.0, 0.0, 0.0), Point3::new(2.0, 0.0, 0.0)],
            vec![Point3::new(0.0, 2.0, 0.0), Point3::new(2.0, 2.0, 0.0)],
        ];
        let w = vec![vec![1.0, 1.0], vec![1.0, 1.0]];
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let math_nurbs =
            MathNurbs::new(cp, w, knots.clone(), knots, 1, 1).expect("nurbs construct");
        let surface_id = model
            .surfaces
            .add(Box::new(GeneralNurbsSurface { nurbs: math_nurbs }));
        // Minimal face (its outer loop is irrelevant to normal_at, which reads
        // the surface). Build a trivial degenerate loop just to construct it.
        let outer_loop_id = model.loops.add(Loop::new(0, LoopType::Outer));
        let face = Face::new(0, surface_id, outer_loop_id, FaceOrientation::Forward);
        let face_id = model.faces.add(face);
        #[allow(clippy::expect_used)]
        let face_ref = model.faces.get(face_id).expect("face present");
        #[allow(clippy::expect_used)]
        let surface = model.surfaces.get(surface_id).expect("surface present");
        let params = TessellationParams::default();

        // Indices 0..4 = outer rectangle in [0,1]²; 4,5,6 = an interior sliver
        // (base ~0.8, height 0.05 ⇒ radius-edge ratio ≫ skinny limit).
        let outer_uv = vec![(0.05, 0.05), (0.95, 0.05), (0.95, 0.95), (0.05, 0.95)];
        let pts2d: Vec<(f64, f64)> = vec![
            (0.05, 0.05),
            (0.95, 0.05),
            (0.95, 0.95),
            (0.05, 0.95),
            (0.1, 0.5),  // 4 sliver corner
            (0.9, 0.5),  // 5 sliver corner
            (0.5, 0.55), // 6 sliver apex
        ];
        let triangles = vec![[4usize, 5, 6]];

        // Confirm the triangle really is "skinny" so the test is meaningful.
        use crate::math::circumcircle::radius_edge_ratio_sq;
        use crate::math::Vector2;
        let ratio_sq = radius_edge_ratio_sq(
            Vector2::new(0.1, 0.5),
            Vector2::new(0.9, 0.5),
            Vector2::new(0.5, 0.55),
        );
        assert!(
            ratio_sq > RADIUS_EDGE_LIMIT_SQ,
            "fixture must be skinny (ratio² {ratio_sq} > {RADIUS_EDGE_LIMIT_SQ})"
        );

        let outer = ProjectedLoop {
            points_3d: outer_uv
                .iter()
                .map(|&(u, v)| surface.point_at(u, v).unwrap_or(Point3::ZERO))
                .collect(),
            points_uv: outer_uv,
            loop_type: LoopType::Outer,
        };

        let circs =
            scan_skinny_triangles(&triangles, &pts2d, &outer, &[], surface, face_ref, &params);
        assert!(
            circs.is_empty(),
            "a skinny but geometrically faithful (flat-surface) triangle must NOT \
             be refined; got {} circumcenter candidate(s)",
            circs.len()
        );
    }

    /// Unit test 12 (β.1): a pathological outer loop with a 5°
    /// acute corner (Ruppert is not proven to terminate for angles
    /// below 60°) must still return cleanly because the explicit
    /// pass-count cap forces termination at
    /// [`RUPPERT_MAX_PASSES`]. The mesh may contain residual
    /// skinny triangles near the corner — that's expected and
    /// out-of-budget per the plan's pitfall #1.
    #[test]
    fn ruppert_terminates_on_pathological_input() {
        let mut model = BRepModel::new();

        // Bilinear flat NURBS large enough to host the triangle.
        let cp = vec![
            vec![Point3::new(-1.0, -0.5, 0.0), Point3::new(2.0, -0.5, 0.0)],
            vec![Point3::new(-1.0, 0.5, 0.0), Point3::new(2.0, 0.5, 0.0)],
        ];
        let w = vec![vec![1.0, 1.0], vec![1.0, 1.0]];
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let math_nurbs =
            MathNurbs::new(cp, w, knots.clone(), knots, 1, 1).expect("nurbs construct");
        let surface_id = model
            .surfaces
            .add(Box::new(GeneralNurbsSurface { nurbs: math_nurbs }));

        // Triangle with a 5° acute angle at the origin: apex at
        // (0, 0), one side along +x to (1, 0), other side rotated 5°
        // CCW to (cos(5°), sin(5°)).
        let theta = 5.0_f64.to_radians();
        let tol = 1e-6;
        let v0 = model.vertices.add_or_find(0.0, 0.0, 0.0, tol);
        let v1 = model.vertices.add_or_find(1.0, 0.0, 0.0, tol);
        let v2 = model
            .vertices
            .add_or_find(theta.cos(), theta.sin(), 0.0, tol);

        let c0 = model.curves.add(Box::new(Line::new(
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.0, 0.0, 0.0),
        )));
        let c1 = model.curves.add(Box::new(Line::new(
            Point3::new(1.0, 0.0, 0.0),
            Point3::new(theta.cos(), theta.sin(), 0.0),
        )));
        let c2 = model.curves.add(Box::new(Line::new(
            Point3::new(theta.cos(), theta.sin(), 0.0),
            Point3::new(0.0, 0.0, 0.0),
        )));

        let e0 = model.edges.add(Edge::new(
            0,
            v0,
            v1,
            c0,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e1 = model.edges.add(Edge::new(
            0,
            v1,
            v2,
            c1,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));
        let e2 = model.edges.add(Edge::new(
            0,
            v2,
            v0,
            c2,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ));

        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(e0, true);
        outer.add_edge(e1, true);
        outer.add_edge(e2, true);
        let outer_id = model.loops.add(outer);

        let face = Face::new(0, surface_id, outer_id, FaceOrientation::Forward);
        let face_id = model.faces.add(face);

        let params = TessellationParams::default();
        let cache = EdgeSampleCache::new(&params);
        let mut mesh = empty_mesh();
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let face_ref = model.faces.get(face_id).expect("face must be present");
        #[allow(clippy::expect_used)]
        // Reason: fixture invariants documented.
        let surface = model
            .surfaces
            .get(face_ref.surface_id)
            .expect("surface must be present");

        // The load-bearing assertion: `tessellate_curved_cdt`
        // returns (does not loop forever, does not panic) on this
        // input. We accept either `Ok(_)` with possibly-residual
        // sliver triangles, or `Err(_)` if the CDT crate rejected
        // the highly-acute polygon outright. Both demonstrate
        // bounded termination.
        let result = tessellate_curved_cdt(surface, face_ref, &model, &params, &cache, &mut mesh);
        match result {
            Ok(()) => {
                // Sanity: indices in-range.
                let n = mesh.vertices.len() as u32;
                for t in &mesh.triangles {
                    assert!(t[0] < n);
                    assert!(t[1] < n);
                    assert!(t[2] < n);
                }
            }
            Err(_) => { /* CDT rejected the 5° corner — also terminating. */ }
        }
    }

    /// The rectangle test that decides whether an untrimmed grid means the
    /// same region as the face's own trim.
    #[test]
    fn only_a_bite_out_of_the_periodic_border_counts_as_a_notch() {
        let rect = [(0.0, 0.0), (6.0, 0.0), (6.0, 20.0), (0.0, 20.0)];
        assert!(
            !polygon_notches_its_bbox_border(&rect),
            "the rectangle IS its bbox; an untrimmed grid over it meshes the same region"
        );
        // A rectangle sampled along its sides (the shape a real projected
        // full-band lateral takes) is still the rectangle.
        let mut sampled: Vec<(f64, f64)> = Vec::new();
        for i in 0..60 {
            sampled.push((6.0 * f64::from(i) / 60.0, 0.0));
        }
        sampled.push((6.0, 0.0));
        sampled.push((6.0, 20.0));
        for i in 0..60 {
            sampled.push((6.0 - 6.0 * f64::from(i) / 60.0, 20.0));
        }
        sampled.push((0.0, 20.0));
        assert!(
            !polygon_notches_its_bbox_border(&sampled),
            "sampling the straight sides must not move the area"
        );
        // The Task 34 detoured wall in miniature: a bite out of EACH vertical
        // side, the shape a seam-straddling window absorbed into the outer
        // loop projects to.
        let bitten = [
            (0.0, 0.0),
            (6.0, 0.0),
            (6.0, 6.0),
            (5.7, 6.0),
            (5.7, 14.0),
            (6.0, 14.0),
            (6.0, 20.0),
            (0.0, 20.0),
            (0.0, 14.0),
            (0.3, 14.0),
            (0.3, 6.0),
            (0.0, 6.0),
        ];
        assert!(
            polygon_notches_its_bbox_border(&bitten),
            concat!(
                "a polygon that detours around removed material does NOT fill its bbox, ",
                "so an untrimmed grid over that bbox re-covers the material"
            )
        );
        // MEASURED FALSE POSITIVE of the area signal alone: a filleted block's
        // blend band (`fillet_post_boolean`, face 11) projects with a monotone
        // unwrap across about two periods, so its bbox is twice the band's true
        // width and its area is half the rectangle -- with no bite anywhere.
        // Refusing it dropped the band and left the filleted solid with 200
        // boundary mesh edges. The border signal is what separates the two.
        let period = std::f64::consts::TAU;
        let sheared = [
            (0.0, 0.0),
            (period, 0.0),
            (2.0 * period, 6.0),
            (period, 6.0),
        ];
        assert!(
            (polygon_signed_area_uv(&sheared).abs() - 0.5 * (2.0 * period) * 6.0).abs() < 1e-9,
            "fixture: the sheared band must read half its bbox, like the measured face 11"
        );
        assert!(
            !polygon_notches_its_bbox_border(&sheared),
            concat!(
                "a band whose chart unwrap spans more than one period is not notched -- ",
                "no vertex sits on a vertical border at an interior height"
            )
        );
        // ...and the border signal alone is not sufficient either: an extra
        // collinear sample partway up a seam column touches the border at an
        // interior height while the polygon still fills its rectangle.
        let resampled_seam = [
            (0.0, 0.0),
            (6.0, 0.0),
            (6.0, 10.0),
            (6.0, 20.0),
            (0.0, 20.0),
            (0.0, 10.0),
        ];
        assert!(
            !polygon_notches_its_bbox_border(&resampled_seam),
            concat!(
                "a seam column sampled at an intermediate height is not a notch -- ",
                "the polygon still encloses its whole bounding rectangle"
            )
        );
    }

    /// The predicate on real kernel output: a pristine cylinder wall does NOT
    /// notch its chart border; the same wall after a seam-straddling window is
    /// cut DOES.
    ///
    /// This is the production input the refusal in `surface.rs`'s `"Cylinder"`
    /// arm exists for, asserted directly. The refusal's own behaviour is pinned
    /// end-to-end by
    /// `tests/tessellated_window.rs::successive_window_cuts_never_mesh_material_that_was_removed`,
    /// where a third window cut into the same wall makes the curved CDT fail
    /// and the grid would otherwise re-cover all three; this test pins the
    /// discriminator on the simplest face that carries it.
    #[test]
    #[allow(clippy::expect_used)]
    fn a_seam_straddling_window_notches_the_walls_chart_border() {
        use crate::math::{Matrix4, Vector3 as V3};
        use crate::operations::{
            boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
        };
        use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

        let wall_of = |model: &BRepModel, solid| -> u32 {
            let s = model.solids.get(solid).expect("solid");
            let shell = model.shells.get(s.outer_shell).expect("shell");
            *shell
                .faces
                .iter()
                .find(|&&fid| {
                    model
                        .faces
                        .get(fid)
                        .and_then(|f| model.surfaces.get(f.surface_id))
                        .is_some_and(|s| s.type_name() == "Cylinder")
                })
                .expect("the solid must keep a cylinder lateral")
        };

        let mut model = BRepModel::new();
        let made =
            TopologyBuilder::new(&mut model).create_cylinder_3d(Point3::ORIGIN, V3::Z, 10.0, 20.0);
        let Ok(GeometryId::Solid(cyl)) = made else {
            unreachable!("create_cylinder_3d must yield a solid, got {made:?}")
        };
        let cache = EdgeSampleCache::new(&TessellationParams::default());
        let pristine = wall_of(&model, cyl);
        let f = model.faces.get(pristine).expect("wall").clone();
        let s = model.surfaces.get(f.surface_id).expect("surface");
        assert!(
            !outer_trim_notches_the_chart_border(&f, &model, &cache, s),
            "an untouched full-wrap lateral IS its chart rectangle"
        );

        let made_win = TopologyBuilder::new(&mut model).create_box_3d(30.0, 6.0, 8.0);
        let Ok(GeometryId::Solid(win)) = made_win else {
            unreachable!("create_box_3d must yield a solid, got {made_win:?}")
        };
        transform_solid(
            &mut model,
            win,
            Matrix4::from_translation(&V3::new(15.0, 0.0, 10.0)),
            TransformOptions::default(),
        )
        .expect("translate the window");
        let cut = boolean_operation(
            &mut model,
            cyl,
            win,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("difference");
        let cache2 = EdgeSampleCache::new(&TessellationParams::default());
        let wall = wall_of(&model, cut);
        let fw = model.faces.get(wall).expect("wall").clone();
        assert!(
            fw.inner_loops.is_empty(),
            "fixture precondition: the straddling window is absorbed into the OUTER loop"
        );
        let sw = model.surfaces.get(fw.surface_id).expect("surface");
        assert!(
            outer_trim_notches_the_chart_border(&fw, &model, &cache2, sw),
            concat!(
                "the detoured wall is 3.9% short of its chart rectangle -- an untrimmed ",
                "grid over that rectangle re-covers the window"
            )
        );
    }

    // Silence unused-import warnings for symbols Phase C+ will use.
    #[allow(dead_code)]
    fn _phase_b_unused_imports_anchor() {
        let _ = Vector3::Z;
    }
}

/// The trimmed-domain triangulator (`run_cdt`) judged against an oracle that
/// shares none of its code: an integer winding number per triangle, exact
/// shoelace areas, and a check that every boundary segment survives as a mesh
/// edge (what keeps a face watertight against its neighbours).
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod trim_triangulation_tests {
    use super::*;
    use std::collections::HashSet;

    fn shoelace(poly: &[(f64, f64)]) -> f64 {
        let n = poly.len();
        (0..n)
            .map(|i| {
                let (a, b) = (poly[i], poly[(i + 1) % n]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum::<f64>()
            * 0.5
    }

    /// Integer winding number by upward/downward crossings: a different method
    /// from the triangulator's own inside test.
    fn winding(p: (f64, f64), poly: &[(f64, f64)]) -> i32 {
        let n = poly.len();
        let mut w = 0;
        for i in 0..n {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            let side = (b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1);
            if a.1 <= p.1 {
                if b.1 > p.1 && side > 0.0 {
                    w += 1;
                }
            } else if b.1 <= p.1 && side < 0.0 {
                w -= 1;
            }
        }
        w
    }

    fn tri_area(pts: &[(f64, f64)], t: &[usize; 3]) -> f64 {
        let (a, b, c) = (pts[t[0]], pts[t[1]], pts[t[2]]);
        0.5 * ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1))
    }

    /// Every property a trimmed-domain triangulation owes its caller.
    fn assert_true_triangulation(
        outer: &[(f64, f64)],
        inners: &[Vec<(f64, f64)>],
        steiner: &[(f64, f64)],
        pts: &[(f64, f64)],
        tris: &[[usize; 3]],
    ) {
        assert!(!tris.is_empty(), "no triangles");
        let mut edges: HashSet<(usize, usize)> = HashSet::new();
        let mut used: HashSet<usize> = HashSet::new();
        let mut area = 0.0;
        for t in tris {
            let a = tri_area(pts, t);
            assert!(
                a > 0.0,
                "triangle {t:?} is not counter-clockwise (area {a:e})"
            );
            area += a;
            let c = (
                (pts[t[0]].0 + pts[t[1]].0 + pts[t[2]].0) / 3.0,
                (pts[t[0]].1 + pts[t[1]].1 + pts[t[2]].1) / 3.0,
            );
            assert!(
                winding(c, outer) != 0,
                "triangle {t:?} lies outside the outer loop"
            );
            for h in inners {
                assert_eq!(winding(c, h), 0, "triangle {t:?} lies inside a hole");
            }
            for k in 0..3 {
                let (i, j) = (t[k], t[(k + 1) % 3]);
                edges.insert((i.min(j), i.max(j)));
                used.insert(i);
            }
        }
        let expect = shoelace(outer).abs() - inners.iter().map(|h| shoelace(h).abs()).sum::<f64>();
        assert!(
            (area - expect).abs() <= 1e-9 * expect.abs().max(1.0),
            "triangles cover {area}, the trimmed domain is {expect}"
        );
        // Watertightness: each boundary segment is a mesh edge, unsplit.
        let mut start = 0;
        for lp in std::iter::once(outer).chain(inners.iter().map(Vec::as_slice)) {
            let n = lp.len();
            for k in 0..n {
                let (i, j) = (start + k, start + (k + 1) % n);
                assert!(
                    edges.contains(&(i.min(j), i.max(j))),
                    "boundary segment {i}-{j} is not a mesh edge: the neighbouring face \
                     would meet a crack or T-junction here"
                );
            }
            start += n;
        }
        // Every interior Steiner point is a vertex of the mesh.
        let base = pts.len() - steiner.len();
        for (k, &s) in steiner.iter().enumerate() {
            let inside = winding(s, outer) != 0 && inners.iter().all(|h| winding(s, h) == 0);
            if inside {
                assert!(
                    used.contains(&(base + k)),
                    "interior Steiner point {s:?} was dropped"
                );
            }
        }
    }

    /// Small deterministic generator (no dependency, reproducible failures).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
        }
    }

    fn star(rng: &mut Lcg, c: (f64, f64), r: f64, n: usize, ccw: bool) -> Vec<(f64, f64)> {
        let mut p: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / n as f64;
                let rr = r * (0.6 + 0.4 * rng.next());
                (c.0 + rr * a.cos(), c.1 + rr * a.sin())
            })
            .collect();
        if !ccw {
            p.reverse();
        }
        p
    }

    /// A loop that touches itself: a vertex sits exactly on another of its own
    /// segments (two lobes pinched at a point). The `cdt` crate refused this
    /// with `PointOnFixedEdge`, one way faces of an imported part came out
    /// empty.
    #[test]
    fn a_loop_that_touches_itself_still_triangulates() {
        let outer = vec![
            (0.0, 0.0),
            (2.0, 0.0),
            (4.0, 0.0),
            (4.0, 3.0),
            (2.0, 0.0),
            (0.0, 3.0),
        ];
        let left = [(0.0, 0.0), (2.0, 0.0), (0.0, 3.0)];
        let right = [(2.0, 0.0), (4.0, 0.0), (4.0, 3.0)];
        let (pts, tris) = run_cdt(&outer, &[], &[]).expect("a pinched loop is a valid trim");
        let area: f64 = tris.iter().map(|t| tri_area(&pts, t)).sum();
        let expect = shoelace(&left).abs() + shoelace(&right).abs();
        assert!(
            (area - expect).abs() < 1e-12,
            "covers {area}, expected {expect}"
        );
    }

    /// A hole whose sample lies exactly on the outer boundary (a pocket that
    /// meets the face edge at a point).
    #[test]
    fn a_hole_touching_the_outer_boundary_still_triangulates() {
        let outer = vec![(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        let hole = vec![(2.0, 0.0), (1.0, 2.0), (3.0, 2.0)];
        let (pts, tris) = run_cdt(&outer, &[hole.clone()], &[(2.0, 3.0)])
            .expect("a hole touching the boundary at a point is a valid trim");
        let area: f64 = tris.iter().map(|t| tri_area(&pts, t)).sum();
        assert!(
            (area - (16.0 - shoelace(&hole).abs())).abs() < 1e-12,
            "covers {area}"
        );
    }

    /// An outline that crosses itself has no inside: triangulating it would
    /// mean inventing boundary vertices the neighbouring face does not have.
    /// It is refused, by name; never meshed and never a panic.
    #[test]
    fn an_outline_that_crosses_itself_is_refused_by_name() {
        let bowtie = vec![(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)];
        let refusal = run_cdt(&bowtie, &[], &[]).err().map(|e| e.to_string());
        assert!(
            refusal
                .as_deref()
                .is_some_and(|s| s.contains("outline crosses itself")),
            "a crossing outline must be refused by name, got {refusal:?}"
        );
    }

    /// An interior point that lands exactly ON a boundary segment (a grid
    /// node on a slanted trim edge) must not split that segment: the split
    /// vertex is not one of the edge's cached samples, so the neighbouring
    /// face would meet a crack there. The point is dropped; the segment stays
    /// one mesh edge.
    #[test]
    fn a_steiner_point_on_the_boundary_never_splits_it() {
        let outer = vec![(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        let hole = vec![(1.0, 1.0), (1.0, 3.0), (3.0, 3.0)];
        // (2, 0) on the outer's bottom edge; (2, 2) on the hole's hypotenuse.
        let steiner = vec![(2.0, 0.0), (2.0, 2.0), (3.0, 1.0)];
        let (pts, tris) = run_cdt(&outer, &[hole.clone()], &steiner)
            .expect("points on the boundary are dropped, not fatal");
        let base = pts.len() - steiner.len();
        let used: HashSet<usize> = tris.iter().flatten().copied().collect();
        assert!(
            !used.contains(&base) && !used.contains(&(base + 1)),
            "a point on the boundary was meshed as a vertex (it splits a trim edge)"
        );
        assert!(
            used.contains(&(base + 2)),
            "the interior point (3, 1) was dropped"
        );
        // The oracle: exact area, CCW, every trim segment one mesh edge.
        assert_true_triangulation(&outer, &[hole], &[], &pts, &tris);
    }

    /// A loop that doubles back over its own samples -- the through-bore
    /// with both rims filleted: the wall's bottom rim was unwrapped one
    /// period off, and the loop's closing segment ran back along the rim
    /// samples, silently standing in for the real bottom edge. Meshing that
    /// "succeeds" with ONE long edge where the neighbouring face has a
    /// hundred samples: 103 open mesh edges. Two boundary segments that
    /// overlap along a length are not a trim, they are a projection fault:
    /// refused by name, like a crossing.
    #[test]
    fn a_loop_that_doubles_back_over_itself_is_refused_by_name() {
        let outer = vec![
            (3.0, 0.0),
            (2.0, 0.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (-1.0, 1.0),
            (-1.0, 0.0),
        ];
        let refusal = run_cdt(&outer, &[], &[(0.0, 0.5)])
            .err()
            .map(|e| e.to_string());
        assert!(
            refusal
                .as_deref()
                .is_some_and(|s| s.contains("overlaps itself")),
            "a doubled-back outline must be refused by name, got {refusal:?}"
        );
    }

    /// The indexed encroachment scan finds exactly the (segment, point)
    /// encroachments the all-pairs scan finds, on random domains.
    #[test]
    fn indexed_encroachment_matches_the_all_pairs_scan() {
        use crate::math::circumcircle::is_encroached;
        use crate::math::Vector2;
        let mut rng = Lcg(0xE1C);
        for case in 0..150 {
            let n = 4 + (rng.next() * 200.0) as usize;
            let outer = star(&mut rng, (0.0, 0.0), 10.0, n, case % 2 == 0);
            let m = 3 + (rng.next() * 30.0) as usize;
            let hole = star(&mut rng, (2.0, 1.0), 2.0, m, true);
            let mut pts = outer.clone();
            pts.extend(hole.iter().copied());
            for _ in 0..(rng.next() * 400.0) as usize {
                pts.push((rng.next() * 24.0 - 12.0, rng.next() * 24.0 - 12.0));
            }
            let lens = [hole.len()];
            let mut fast = scan_encroached_segments(&pts, outer.len(), &lens);
            let mut slow = Vec::new();
            let nb = outer.len() + hole.len();
            for (start, len) in [(0usize, outer.len()), (outer.len(), hole.len())] {
                for k in 0..len {
                    let (a, b) = (pts[start + k], pts[start + (k + 1) % len]);
                    if a == b {
                        continue;
                    }
                    for &p in &pts[nb..] {
                        if is_encroached(
                            Vector2::new(a.0, a.1),
                            Vector2::new(b.0, b.1),
                            Vector2::new(p.0, p.1),
                        ) {
                            slow.push(p);
                        }
                    }
                }
            }
            let key = |v: &mut Vec<(f64, f64)>| {
                v.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
            };
            key(&mut fast);
            key(&mut slow);
            assert_eq!(fast, slow, "case {case}");
        }
    }

    /// 300 random trimmed domains (star-shaped outers of 6-400 samples, up to
    /// four holes of either orientation, interior Steiner points): every one
    /// must triangulate exactly, judged by the oracle above.
    #[test]
    fn random_trimmed_domains_triangulate_exactly() {
        let mut rng = Lcg(0x5eed_cad);
        for case in 0..300 {
            let n = 6 + (rng.next() * 394.0) as usize;
            let outer = star(&mut rng, (0.0, 0.0), 10.0, n, case % 2 == 0);
            let holes_n = (rng.next() * 5.0) as usize;
            let mut inners = Vec::new();
            for h in 0..holes_n.min(4) {
                let a = h as f64 * std::f64::consts::TAU / 4.0 + 0.3;
                let c = (3.0 * a.cos(), 3.0 * a.sin());
                let m = 3 + (rng.next() * 40.0) as usize;
                let ccw = rng.next() < 0.5;
                inners.push(star(&mut rng, c, 1.0, m, ccw));
            }
            let mut steiner = Vec::new();
            for _ in 0..(rng.next() * 300.0) as usize {
                let p = (rng.next() * 12.0 - 6.0, rng.next() * 12.0 - 6.0);
                if winding(p, &outer) != 0 && inners.iter().all(|h| winding(p, h) == 0) {
                    let clear = std::iter::once(&outer)
                        .chain(inners.iter())
                        .flat_map(|lp| (0..lp.len()).map(move |k| (lp[k], lp[(k + 1) % lp.len()])))
                        .all(|(a, b)| point_segment_distance_uv(p, a, b) > 1e-3);
                    if clear {
                        steiner.push(p);
                    }
                }
            }
            let (pts, tris) = run_cdt(&outer, &inners, &steiner)
                .unwrap_or_else(|e| panic!("case {case}: valid domain refused: {e:?}"));
            assert_true_triangulation(&outer, &inners, &steiner, &pts, &tris);
        }
    }
}

/// Refinement must not re-evaluate the surface for work it has already done.
///
/// On the GrabCAD bench vice, refinement was 88 % of curved-face meshing
/// (143 s of 163 s): every pass re-evaluated the surface at every triangle's
/// corners and centroid, including triangles unchanged since the last pass
/// and corners shared by six triangles. Evaluations are counted through a
/// wrapping chart on a doubly-curved (sphere) patch.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod refinement_cost_tests {
    use super::*;
    use crate::primitives::face::FaceOrientation;
    use crate::primitives::surface::Sphere;
    use std::cell::Cell;

    struct Counting<'a> {
        inner: &'a dyn Surface,
        evaluations: Cell<usize>,
    }

    impl MeshChart for Counting<'_> {
        fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
            self.evaluations.set(self.evaluations.get() + 1);
            MeshChart::evaluate_full(self.inner, u, v)
        }
        fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
            self.evaluations.set(self.evaluations.get() + 1);
            MeshChart::point_at(self.inner, u, v)
        }
        fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
            self.evaluations.set(self.evaluations.get() + 1);
            MeshChart::normal_at(self.inner, u, v)
        }
        fn is_developable(&self) -> bool {
            MeshChart::is_developable(self.inner)
        }
        fn type_name(&self) -> &'static str {
            MeshChart::type_name(self.inner)
        }
        fn native_uv(&self, u: f64, v: f64) -> (f64, f64) {
            MeshChart::native_uv(self.inner, u, v)
        }
        fn rulings_along_v(&self) -> bool {
            MeshChart::rulings_along_v(self.inner)
        }
    }

    fn sphere_patch_mesh(chart: &Counting<'_>) -> TriangleMesh {
        // v is the angle from the pole (0..pi): the patch stays clear of it.
        // (It once ran v = -0.5..0.5, through the pole, where the chart
        // folds and half the patch meshed inside out.)
        let (u0, u1, v0, v1) = (0.3, 1.3, 0.6, 1.6);
        let n = 24;
        let mut uv = Vec::new();
        for i in 0..n {
            uv.push((u0 + (u1 - u0) * i as f64 / n as f64, v0));
        }
        for i in 0..n {
            uv.push((u1, v0 + (v1 - v0) * i as f64 / n as f64));
        }
        for i in 0..n {
            uv.push((u1 - (u1 - u0) * i as f64 / n as f64, v1));
        }
        for i in 0..n {
            uv.push((u0, v1 - (v1 - v0) * i as f64 / n as f64));
        }
        let outer = ProjectedLoop {
            points_3d: uv
                .iter()
                .map(|&(u, v)| chart.inner.point_at(u, v).expect("on the sphere"))
                .collect(),
            points_uv: uv,
            loop_type: LoopType::Outer,
        };
        let face = Face::new(0, 0, 0, FaceOrientation::Forward);
        let params = TessellationParams {
            chord_tolerance: 0.01,
            max_angle_deviation: 0.05,
            ..TessellationParams::default()
        };
        let mut mesh = TriangleMesh::new();
        mesh_in_chart(
            chart,
            &face,
            &params,
            &mut mesh,
            outer,
            Vec::new(),
            (u0, u1, v0, v1),
            &mut ChartAttempt::default(),
        )
        .expect("a sphere patch meshes");
        mesh
    }

    fn mesh_hash(mesh: &TriangleMesh) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for v in &mesh.vertices {
            (
                v.position.x.to_bits(),
                v.position.y.to_bits(),
                v.position.z.to_bits(),
            )
                .hash(&mut h);
            (
                v.normal.x.to_bits(),
                v.normal.y.to_bits(),
                v.normal.z.to_bits(),
            )
                .hash(&mut h);
        }
        for t in &mesh.triangles {
            t.hash(&mut h);
        }
        h.finish()
    }

    #[test]
    fn refinement_evaluates_each_vertex_and_triangle_once() {
        let sphere = Sphere::new(Point3::ZERO, 10.0).expect("sphere");
        let surface: &dyn Surface = &sphere;
        let chart = Counting {
            inner: surface,
            evaluations: Cell::new(0),
        };
        let mesh = sphere_patch_mesh(&chart);
        let (evals, tris, verts) = (
            chart.evaluations.get(),
            mesh.triangles.len(),
            mesh.vertices.len(),
        );
        println!(
            "sphere patch: {tris} triangles, {verts} vertices, {evals} surface evaluations, \
             mesh hash {:016x}",
            mesh_hash(&mesh)
        );
        assert!(
            tris > 500,
            "the patch must actually refine ({tris} triangles)"
        );
        // Each vertex needs its position and normal once; each triangle
        // ever built needs its centroid position and normal once (about
        // 1.5x the final count across passes); emission reads each vertex
        // again. Anything near 8 evaluations per triangle per pass is
        // repeated work.
        assert!(
            evals <= 8 * tris,
            "{evals} surface evaluations for {tris} triangles ({:.1} per triangle): \
             refinement is re-evaluating unchanged work",
            evals as f64 / tris as f64
        );
    }
}

#[cfg(test)]
mod stretched_torus_chart_tests {
    use super::ScaledChart;
    use crate::math::{Point3, Vector3};
    use crate::primitives::surface::Torus;

    /// A torus R 115 / r 1 (CADGenBench 141's band): its chart is stretched
    /// 1:115, past the rescale limit. A torus is rescaled only when the
    /// caller asks -- the retry of a native mesh that left facets turned --
    /// never by default (rescaling every torus broke others: 146, 214).
    #[test]
    fn a_stretched_torus_is_rescaled_only_on_request() {
        let torus = Torus::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 115.0, 1.0)
            .unwrap_or_else(|e| panic!("torus: {e:?}"));
        // A sector of the band: u over 3 rad, v from the equator up.
        let uv: Vec<(f64, f64)> = (0..=40)
            .map(|k| (4.8 + 3.0 * k as f64 / 40.0, 0.0))
            .chain((0..=40).map(|k| (7.8, 1.2 * k as f64 / 40.0)))
            .chain((0..=40).map(|k| (7.8 - 3.0 * k as f64 / 40.0, 1.2)))
            .collect();
        assert!(
            ScaledChart::for_face(&torus, &uv, false).is_none(),
            "a torus must keep its native chart by default"
        );
        assert!(
            ScaledChart::for_face(&torus, &uv, true).is_some(),
            "a 1:115 torus is rescaled when the retry asks"
        );
    }
}

#[cfg(test)]
mod off_wall_split_tests {
    use super::{boundary_segment, longest_interior_edge_midpoint};

    /// The 148 sliver: rim samples 0 and 1 (a boundary segment) and an
    /// interior row point 5 far round the curve. The split halves the long
    /// interior edge -- shortening the facet ROUND the wall -- never the
    /// rim segment.
    #[test]
    fn a_facet_long_round_the_wall_is_split_on_its_longest_interior_edge() {
        let loops = [(0usize, 5usize)];
        let mut pts = vec![
            (-6.33, 17.315),
            (-6.12, 17.3335),
            (0.0, 30.0),
            (-9.0, 30.0),
            (-9.0, 17.0),
        ];
        pts.push((-6.817, 17.335)); // 5: interior row point
        let m = longest_interior_edge_midpoint(
            [0, 1, 5],
            &pts,
            |a, b| boundary_segment(&loops, a, b),
            |_| true,
        );
        // Longest edge is 1-5 (0.697), interior: its midpoint.
        let want = ((-6.12 + -6.817) / 2.0, (17.3335 + 17.335) / 2.0);
        let m = m.unwrap_or_else(|| panic!("no split chosen"));
        assert!(
            (m.0 - want.0).abs() < 1e-12 && (m.1 - want.1).abs() < 1e-12,
            "split at {m:?}"
        );
    }

    /// A rim segment is never split, however long; with no usable interior
    /// edge there is no choice (the caller falls back).
    #[test]
    fn a_rim_segment_is_never_split() {
        let loops = [(0usize, 3usize)];
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (5.0, 0.1)];
        // Every edge of this facet is a boundary segment.
        assert!(boundary_segment(&loops, 0, 1) && boundary_segment(&loops, 2, 0));
        assert_eq!(
            longest_interior_edge_midpoint(
                [0, 1, 2],
                &pts,
                |a, b| boundary_segment(&loops, a, b),
                |_| true
            ),
            None
        );
        // Not consecutive on the loop: interior.
        let loops5 = [(0usize, 5usize)];
        assert!(!boundary_segment(&loops5, 0, 2));
        assert!(boundary_segment(&loops5, 4, 0), "the loop wraps");
    }
}

#[cfg(test)]
mod missed_footpoint_tests {
    use super::research_missed_footpoints;
    use crate::math::{Point3, Vector3};
    use crate::primitives::surface::{Cylinder, Plane, Surface};

    /// A sample whose footpoint missed it, on no pole, is searched again
    /// from its neighbours (CADGenBench 122: the miss sat next to a pole
    /// the pole test could not see, and the face meshed to nothing).
    #[test]
    fn a_footpoint_that_misses_its_sample_is_searched_again() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X)
            .unwrap_or_else(|e| panic!("plane: {e:?}"));
        let pts: Vec<Point3> = (0..5).map(|k| Point3::new(0.0, k as f64, 0.0)).collect();
        let mut uv: Vec<(f64, f64)> = pts
            .iter()
            .map(|p| {
                plane
                    .closest_point(p, crate::math::Tolerance::default())
                    .unwrap_or_else(|e| panic!("project: {e:?}"))
            })
            .collect();
        let right = uv[2];
        uv[2] = (1.35, 0.0); // 2.2 mm from its sample, as the march left it
        research_missed_footpoints(&plane, &pts, &mut uv, &[false; 5], &[0.0; 5], (None, None));
        let d = ((uv[2].0 - right.0).powi(2) + (uv[2].1 - right.1).powi(2)).sqrt();
        assert!(
            d < 1e-6,
            "sample 2 still at {:?}, belongs at {right:?}",
            uv[2]
        );
    }

    /// A sample off its surface by less than its edge's tolerance is not a
    /// miss: its footpoint stands (re-searching such samples -- ~30,000 on
    /// CADGenBench 208 -- doubled the import and changed nothing).
    #[test]
    fn a_sample_within_its_edge_tolerance_is_left_alone() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X)
            .unwrap_or_else(|e| panic!("plane: {e:?}"));
        // Samples 3 um above the plane, edge tolerance 5 um.
        let pts: Vec<Point3> = (0..5).map(|k| Point3::new(0.0, k as f64, 3e-3)).collect();
        let mut uv: Vec<(f64, f64)> = pts
            .iter()
            .map(|p| {
                plane
                    .closest_point(p, crate::math::Tolerance::default())
                    .unwrap_or_else(|e| panic!("project: {e:?}"))
            })
            .collect();
        // Sample 2's footpoint 1 um along the plane from its true foot: a
        // 3.2 um miss, inside the tolerance -- a re-search would move it.
        uv[2].0 += 1e-3;
        let before = uv[2];
        research_missed_footpoints(&plane, &pts, &mut uv, &[false; 5], &[5e-3; 5], (None, None));
        assert_eq!(uv[2], before, "a footpoint within tolerance was moved");
        // And with a zero tolerance the same footpoint IS a miss.
        research_missed_footpoints(&plane, &pts, &mut uv, &[false; 5], &[0.0; 5], (None, None));
        assert!(
            uv[2].0.abs() < 1e-6,
            "with no tolerance the miss is searched again"
        );
    }

    /// The 207 shape on a plane: boundary B runs along v = 0 into vertex
    /// P0; edge A leaves P0 tangentially, its first samples 1e-4 on the
    /// wrong side of B (a tolerance-level wobble), so the outline crosses
    /// itself. Laying A's wobbling samples on the chord clears it.
    fn tangential_fold(w: f64) -> (Plane, Vec<Point3>, Vec<(f64, f64)>) {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X)
            .unwrap_or_else(|e| panic!("plane: {e:?}"));
        let uv = vec![
            (1.0, 0.0),
            (0.6, 0.0),
            (0.4, 0.0),
            (0.2, 0.0),
            (0.0, 0.0), // P0
            (0.1, -w),
            (0.2, -w),
            (0.3, w),
            (0.3, 1.0),
            (1.0, 1.0),
        ];
        let pts: Vec<Point3> = uv
            .iter()
            .map(|&(u, v)| {
                plane
                    .point_at(u, v)
                    .unwrap_or_else(|e| panic!("eval: {e:?}"))
            })
            .collect();
        (plane, pts, uv)
    }

    #[test]
    fn a_tangential_fold_within_tolerance_is_untangled() {
        let (plane, pts, mut uv) = tangential_fold(1e-4);
        assert!(
            !super::outline_crossings(&uv).is_empty(),
            "fixture: the outline crosses itself"
        );
        let tol = vec![1e-3; uv.len()];
        super::untangle_outline(&plane, &pts, &mut uv, &tol);
        assert!(
            super::outline_crossings(&uv).is_empty(),
            "still crossing: {:?}",
            super::outline_crossings(&uv)
        );
    }

    /// A fold the tolerance does not cover stays: the triangulator refuses
    /// it, as before -- no point is moved farther than its edge allows.
    #[test]
    fn a_fold_beyond_tolerance_is_left_crossing() {
        let (plane, pts, mut uv) = tangential_fold(5e-3);
        let before = uv.clone();
        super::untangle_outline(&plane, &pts, &mut uv, &[0.0; 10]);
        assert_eq!(uv, before, "a point moved beyond its tolerance");
    }

    /// On a periodic face the repaired footpoint stays on its neighbours'
    /// branch: an outline unwrapped past the seam must not jump a period.
    #[test]
    fn a_repaired_footpoint_keeps_its_neighbours_period_branch() {
        let cyl = Cylinder::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 10.0)
            .unwrap_or_else(|e| panic!("cylinder: {e:?}"));
        let tau = std::f64::consts::TAU;
        // Unwrapped just past the seam: u = 2pi - 0.2 .. 2pi + 0.2.
        let us: Vec<f64> = (0..5).map(|k| tau - 0.2 + 0.1 * k as f64).collect();
        let pts: Vec<Point3> = us
            .iter()
            .map(|&u| {
                cyl.point_at(u, 1.0)
                    .unwrap_or_else(|e| panic!("eval: {e:?}"))
            })
            .collect();
        let mut uv: Vec<(f64, f64)> = us.iter().map(|&u| (u, 1.0)).collect();
        uv[3] = (3.0, 1.0); // a miss across the cylinder
        research_missed_footpoints(
            &cyl,
            &pts,
            &mut uv,
            &[false; 5],
            &[0.0; 5],
            (Some(tau), None),
        );
        assert!(
            (uv[3].0 - us[3]).abs() < 1e-6 && (uv[3].1 - 1.0).abs() < 1e-6,
            "sample 3 at {:?}, belongs at ({}, 1.0) on its neighbours' branch",
            uv[3],
            us[3]
        );
    }

    /// A NURBS cylinder closed in u over [0, 1]: a rational full circle of
    /// radius 10 (z 0..10), starting and ending at (10, 0, z). Unlike an
    /// analytic cylinder, its evaluator CLAMPS a parameter outside [0, 1].
    fn nurbs_ring() -> crate::primitives::surface::GeneralNurbsSurface {
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, h),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, h),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, h),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, h),
            (1.0, 0.0, 1.0),
        ];
        let nurbs = crate::math::nurbs::NurbsSurface::new(
            ring.iter()
                .map(|&(x, y, _)| {
                    vec![
                        Point3::new(10.0 * x, 10.0 * y, 0.0),
                        Point3::new(10.0 * x, 10.0 * y, 10.0),
                    ]
                })
                .collect(),
            ring.iter().map(|&(_, _, w)| vec![w, w]).collect(),
            vec![
                0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
            ],
            vec![0.0, 0.0, 1.0, 1.0],
            2,
            1,
        )
        .unwrap_or_else(|e| panic!("ring: {e}"));
        crate::primitives::surface::GeneralNurbsSurface { nurbs }
    }

    /// Loop samples on the NURBS ring just either side of its seam, each at
    /// its footpoint, unwrapped past u = 1 as the walk leaves them. Like an
    /// imported edge's samples they lie a little off the surface (0.1 um,
    /// along the axis), far inside any tolerance.
    fn across_the_seam(
        ring: &crate::primitives::surface::GeneralNurbsSurface,
    ) -> (Vec<Point3>, Vec<(f64, f64)>) {
        let uv: Vec<(f64, f64)> = (0..5)
            .map(|k| (0.96 + 0.02 * k as f64, 5.0 / 10.0))
            .collect();
        let pts = uv
            .iter()
            .map(|&(u, v)| {
                ring.point_at(u.rem_euclid(1.0), v)
                    .unwrap_or_else(|e| panic!("eval: {e:?}"))
                    + Vector3::new(0.0, 0.0, 1e-7)
            })
            .collect();
        (pts, uv)
    }

    /// CADGenBench part 246 (faces 609, 611: NURBS cones closed in v): a
    /// sample unwrapped past the seam is ON its footpoint, but measured at
    /// its unwrapped parameter -- which the NURBS evaluator clamps to the
    /// domain's edge -- it read as a miss, was searched again from seeds
    /// clamped the same way, and landed on the domain corner. Its outline
    /// then ran back along itself and the face meshed to nothing.
    #[test]
    fn a_footpoint_unwrapped_past_a_nurbs_seam_is_not_a_miss() {
        let ring = nurbs_ring();
        let (pts, mut uv) = across_the_seam(&ring);
        let before = uv.clone();
        research_missed_footpoints(
            &ring,
            &pts,
            &mut uv,
            &[false; 5],
            &[0.0; 5],
            (Some(1.0), None),
        );
        for (k, (got, want)) in uv.iter().zip(&before).enumerate() {
            assert!(
                (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
                "sample {k} was on its footpoint at {want:?} and was moved to {got:?}"
            );
        }
    }

    /// And a real miss past a NURBS seam is repaired onto its neighbours'
    /// branch, as on the analytic cylinder above.
    #[test]
    fn a_miss_past_a_nurbs_seam_is_repaired_on_its_neighbours_branch() {
        let ring = nurbs_ring();
        let (pts, mut uv) = across_the_seam(&ring);
        let right = uv[3];
        uv[3] = (0.4, 0.5); // a miss across the ring
        research_missed_footpoints(
            &ring,
            &pts,
            &mut uv,
            &[false; 5],
            &[0.0; 5],
            (Some(1.0), None),
        );
        assert!(
            (uv[3].0 - right.0).abs() < 1e-6 && (uv[3].1 - right.1).abs() < 1e-6,
            "sample 3 at {:?}, belongs at {right:?} on its neighbours' branch",
            uv[3]
        );
    }
}

#[cfg(test)]
mod pole_parameter_tests {
    use super::take_pole_parameters_from_neighbours;

    fn crosses(p: (f64, f64), q: (f64, f64), r: (f64, f64), s: (f64, f64)) -> bool {
        let c = |a: (f64, f64), b: (f64, f64), x: (f64, f64)| {
            (b.0 - a.0) * (x.1 - a.1) - (b.1 - a.1) * (x.0 - a.0)
        };
        c(p, q, r) * c(p, q, s) < 0.0 && c(r, s, p) * c(r, s, q) < 0.0
    }

    /// CADGenBench part 104's outline at its pole (v = 1): pole samples
    /// projected to u = 0.0 and 0.3 between neighbours at u = 1.0 (incoming)
    /// and u ~ 0 (outgoing), so the outline crossed itself.
    #[test]
    fn pole_samples_take_their_neighbours_parameter() {
        let mut uv = vec![
            (0.0, 1.0),
            (0.3, 1.0),
            (1.365_657_655_601_313_5e-6, 0.937_500_451_091_535_7),
            (0.0, 0.5),
            (1.0, 0.5),
            (1.0, 0.979_166_666_666_676),
        ];
        let n = uv.len();
        assert!(crosses(uv[1], uv[2], uv[n - 1], uv[0]), "the input crosses");
        let free = [true, true, false, false, false, false];
        take_pole_parameters_from_neighbours(&mut uv, &free, true);
        assert_eq!(uv[0].0, 1.0, "the first pole sample takes the incoming u");
        assert!(
            uv[1].0.abs() < 1e-5,
            "the last takes the outgoing u: {:?}",
            uv[1]
        );
        assert_eq!((uv[0].1, uv[1].1), (1.0, 1.0), "v is untouched");
        for i in 0..n {
            for j in i + 2..n {
                if (j + 1) % n == i {
                    continue;
                }
                assert!(
                    !crosses(uv[i], uv[(i + 1) % n], uv[j], uv[(j + 1) % n]),
                    "segments {i} and {j} cross: {uv:?}"
                );
            }
        }
    }

    #[test]
    fn a_loop_with_no_pole_is_untouched() {
        let before = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let mut uv = before.clone();
        take_pole_parameters_from_neighbours(&mut uv, &[false; 4], true);
        assert_eq!(uv, before);
    }
}

#[cfg(test)]
mod outer_keepout_tests {
    use super::generate_steiner_candidates;
    use crate::math::{Point3, Vector3};
    use crate::primitives::surface::{Plane, Surface};
    use crate::tessellation::TessellationParams;

    fn distance_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
        ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
    }

    /// No interior grid point may sit ON the face's outer boundary. A
    /// notched face's outer loop runs through the middle of its box; the
    /// grid used to keep clear of holes and of the box's own edges only, so
    /// a grid column could land on a notch segment and the triangulator
    /// joined it to its neighbours along that segment -- a zero-area facet
    /// (CADGenBench part 116).
    #[test]
    fn interior_grid_points_keep_clear_of_a_notched_outer_boundary() {
        use crate::primitives::surface::Cylinder;
        let cyl = Cylinder::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 10.0).expect("cylinder");
        let surface: &dyn Surface = &cyl;
        let _ = Plane::new;
        let params = TessellationParams::default();
        let (u1, z1) = (std::f64::consts::FRAC_PI_2, 10.0);
        // Learn where the grid's columns fall on the plain quarter wall,
        // then notch it with a straight rail (along the axis, like part
        // 116's) a hair BEYOND one column, so grid points sit just inside.
        let wall = vec![(0.0, 0.0), (u1, 0.0), (u1, z1), (0.0, z1)];
        let grid = generate_steiner_candidates(surface, (0.0, u1, 0.0, z1), &wall, &[], &params);
        let mut us: Vec<f64> = grid.iter().map(|p| p.0).collect();
        us.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        us.dedup_by(|a, b| (*a - *b).abs() < 1e-12);
        assert!(us.len() > 2, "grid columns: {}", us.len());
        let un = us[us.len() / 2] + 1e-13;
        // The notch: the region u > un, z > 5 is cut away.
        let outer = vec![
            (0.0, 0.0),
            (u1, 0.0),
            (u1, 5.0),
            (un, 5.0),
            (un, z1),
            (0.0, z1),
        ];
        let candidates =
            generate_steiner_candidates(surface, (0.0, u1, 0.0, z1), &outer, &[], &params);
        assert!(!candidates.is_empty(), "the L gets interior points");
        let worst = candidates
            .iter()
            .map(|&p| {
                (0..outer.len())
                    .map(|k| distance_to_segment(p, outer[k], outer[(k + 1) % outer.len()]))
                    .fold(f64::INFINITY, f64::min)
            })
            .fold(f64::INFINITY, f64::min);
        assert!(
            worst > 1e-9,
            "an interior grid point lies on the outer boundary (distance {worst:.3e})"
        );
    }
}

#[cfg(test)]
mod turned_facet_tests {
    use super::{
        drop_points_under_turned_facets, flip_edges_under_turned_facets, run_cdt, turned_facets,
        FidelityCache, LoopType, ProjectedLoop,
    };

    /// A boundary sample in the middle of the bottom edge sits 0.01 inward
    /// in 3D (within its edge's tolerance of the surface), and two interior
    /// points lie 0.006 above that edge either side of it: in the chart the
    /// sample is below the line joining them, in 3D above it, so the sliver
    /// on the three faces down. Its long edge joins the two interior points
    /// and the corner across it is the boundary sample: there is no point to
    /// remove. The quadrilateral it makes with the facet above has another
    /// diagonal -- from the sample up -- and both facets on that one face up.
    #[test]
    fn a_turned_sliver_on_a_boundary_sample_is_cured_by_the_other_diagonal() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X).expect("plane");
        let surface: &dyn Surface = &plane;
        let face = Face::new(0, 0, 0, FaceOrientation::Forward);
        let outer_uv = vec![(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let outer = ProjectedLoop {
            points_3d: vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(0.5, 0.01, 0.0),
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(1.0, 1.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
            ],
            points_uv: outer_uv.clone(),
            loop_type: LoopType::Outer,
        };
        // 5, 6: the two interior points by the bottom edge; 7: the middle.
        let mut pts2d = outer_uv;
        pts2d.extend([(0.25, 0.006), (0.75, 0.006), (0.5, 0.5)]);
        let triangles: Vec<[usize; 3]> = vec![
            [0, 1, 5],
            [1, 2, 6],
            [5, 1, 6], // the sliver on the displaced sample
            [5, 6, 7],
            [0, 5, 4],
            [5, 7, 4],
            [2, 3, 6],
            [6, 3, 7],
            [7, 3, 4],
        ];
        let area = |tris: &[[usize; 3]]| -> f64 {
            tris.iter()
                .map(|t| {
                    let (a, b, c) = (pts2d[t[0]], pts2d[t[1]], pts2d[t[2]]);
                    0.5 * ((b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0))
                })
                .sum()
        };
        assert!(
            (area(&triangles) - 1.0).abs() < 1e-12,
            "the fixture tiles the square"
        );
        let mut cache = FidelityCache::default();
        let (before, droppable) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(before, 1, "the fixture has one turned facet");
        assert!(droppable.is_empty(), "and no point to remove under it");
        // Removing points leaves it as it is.
        let (pts_after, tris_after, still) = drop_points_under_turned_facets(
            &outer,
            &[],
            &[],
            pts2d.clone(),
            triangles.clone(),
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(still, 1);
        assert_eq!((pts_after, tris_after), (pts2d.clone(), triangles.clone()));

        let (flipped, after) = flip_edges_under_turned_facets(
            &outer,
            &[],
            &pts2d,
            triangles.clone(),
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(after, 0, "no facet is left turned");
        assert_eq!(flipped.len(), triangles.len(), "the same number of facets");
        assert!(
            (area(&flipped) - 1.0).abs() < 1e-12,
            "still tiling the square"
        );
        for t in &flipped {
            let (a, b, c) = (pts2d[t[0]], pts2d[t[1]], pts2d[t[2]]);
            assert!(
                (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) > 0.0,
                "every facet keeps the chart's winding: {t:?}"
            );
        }
        assert!(
            flipped.contains(&[1, 6, 7]) && flipped.contains(&[1, 7, 5]),
            "the sliver and the facet above were re-divided from the sample up: {flipped:?}"
        );
    }

    /// The same sliver, but the sample also stands 0.02 off the surface and
    /// the facet above it is only 0.006 high: the other diagonal would make
    /// two facets standing nearly edge-on to the surface (84 degrees off
    /// it). That trades one bad facet for two; the diagonal is left alone.
    #[test]
    fn a_diagonal_that_would_leave_facets_edge_on_is_not_swapped() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X).expect("plane");
        let surface: &dyn Surface = &plane;
        let face = Face::new(0, 0, 0, FaceOrientation::Forward);
        let outer_uv = vec![(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let outer = ProjectedLoop {
            points_3d: vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(0.5, 0.01, 0.02),
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(1.0, 1.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
            ],
            points_uv: outer_uv.clone(),
            loop_type: LoopType::Outer,
        };
        let mut pts2d = outer_uv;
        pts2d.extend([(0.25, 0.006), (0.75, 0.006), (0.5, 0.012)]);
        let triangles: Vec<[usize; 3]> = vec![
            [0, 1, 5],
            [1, 2, 6],
            [5, 1, 6], // the sliver on the displaced sample
            [5, 6, 7],
            [0, 5, 4],
            [5, 7, 4],
            [2, 3, 6],
            [6, 3, 7],
            [7, 3, 4],
        ];
        let mut cache = FidelityCache::default();
        let (before, _) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(before, 1, "the fixture has one turned facet");
        let (after_tris, after) = flip_edges_under_turned_facets(
            &outer,
            &[],
            &pts2d,
            triangles.clone(),
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(after_tris, triangles, "nothing was swapped");
        assert_eq!(after, 1, "and the facet is still reported turned");
    }
    use crate::math::{Point3, Vector3};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::surface::{Plane, Surface};

    /// A boundary point's 3D position is its edge's own sample, which may
    /// sit up to the edge's tolerance off the surface. Here the corner at
    /// uv (1, 0) sits 2 micrometres inward in 3D, and an interior point
    /// lies 0.5 micrometres inside the bottom edge: in 3D it is beyond the
    /// chord from (0, 0) to that corner, so the facet joining them faces
    /// down. Inserting points cannot fix it; dropping the interior point
    /// does.
    #[test]
    fn an_interior_point_beyond_a_boundary_chord_is_dropped() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X).expect("plane");
        let surface: &dyn Surface = &plane;
        let face = Face::new(0, 0, 0, FaceOrientation::Forward);
        let outer_uv = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let outer = ProjectedLoop {
            points_3d: vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(1.0, 0.002, 0.0),
                Point3::new(1.0, 1.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
            ],
            points_uv: outer_uv.clone(),
            loop_type: LoopType::Outer,
        };
        let steiner = vec![(0.5, 0.0005), (0.5, 0.5)];
        let (pts2d, triangles) = run_cdt(&outer_uv, &[], &steiner).expect("cdt");
        let mut cache = FidelityCache::default();
        let (before, _) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert!(before > 0, "the fixture has a turned facet");
        let (pts2d, triangles, _) = drop_points_under_turned_facets(
            &outer,
            &[],
            &[],
            pts2d,
            triangles,
            surface,
            &face,
            1,
            &mut cache,
        );
        let (after, _) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(after, 0, "no facet is left turned ({before} before)");
        assert!(
            pts2d.contains(&(0.5, 0.5)),
            "the well-placed interior point is kept"
        );
    }

    /// The same boundary with a CROWD of interior points beyond its chord
    /// (the chord passes uv (0.5, 0.001); refinement piles points against a
    /// curved boundary it cannot make finer). Removing the nearest hands the
    /// chord to the next one: the facet on the chord is still turned, the
    /// count is no smaller, and a rule that keeps a round only when the
    /// count falls gave up with the facet still turned. Every point beyond
    /// the chord has to go, however many rounds that takes; the points
    /// inside it stay.
    #[test]
    fn a_crowd_of_interior_points_beyond_a_boundary_chord_is_cleared() {
        let plane = Plane::new(Point3::new(0.0, 0.0, 0.0), Vector3::Z, Vector3::X).expect("plane");
        let surface: &dyn Surface = &plane;
        let face = Face::new(0, 0, 0, FaceOrientation::Forward);
        let outer_uv = vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let outer = ProjectedLoop {
            points_3d: vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(1.0, 0.002, 0.0),
                Point3::new(1.0, 1.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
            ],
            points_uv: outer_uv.clone(),
            loop_type: LoopType::Outer,
        };
        // Nine points stacked beyond the chord at u = 0.5, one above the
        // other, and two well inside the face.
        let mut steiner: Vec<(f64, f64)> = (1..=9).map(|k| (0.5, 0.0001 * k as f64)).collect();
        steiner.extend([(0.5, 0.5), (0.25, 0.75)]);
        let (pts2d, triangles) = run_cdt(&outer_uv, &[], &steiner).expect("cdt");
        let mut cache = FidelityCache::default();
        let (before, _) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert!(before > 0, "the fixture has a turned facet");
        let (pts2d, triangles, reported) = drop_points_under_turned_facets(
            &outer,
            &[],
            &[],
            pts2d,
            triangles,
            surface,
            &face,
            1,
            &mut cache,
        );
        let (after, _) = turned_facets(
            &triangles,
            &pts2d,
            &outer,
            &[],
            surface,
            &face,
            1,
            &mut cache,
        );
        assert_eq!(after, 0, "no facet is left turned ({before} before)");
        assert_eq!(reported, 0, "and the count returned says so");
        for kept in [(0.5, 0.5), (0.25, 0.75)] {
            assert!(pts2d.contains(&kept), "{kept:?} is inside and is kept");
        }
        assert_eq!(
            triangles
                .iter()
                .flatten()
                .filter(|&&i| i >= pts2d.len())
                .count(),
            0,
            "every facet refers to a point that is there"
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod standing_facet_tests {
    //! A thin torus band meshed in its native chart, where a unit of `u` is
    //! a hundred and more times longer on the surface than a unit of `v`
    //! (CADGenBench part 249: ring radius 135, tube radius 1). Delaunay
    //! makes triangles that are well shaped in the chart, which are needles
    //! on the surface; where a needle is long round the ring and narrow
    //! across the tube, the chord round the ring sags farther into the tube
    //! than the needle is wide, and the facet stands on edge to the surface
    //! (part 249: 8.7 mm by 0.05 mm, 88-91 degrees off its surface). Chord
    //! error, corner normals and the chart's own triangle shape all pass
    //! such a facet; only its facing shows it.
    use super::*;
    use crate::primitives::curve::{Arc, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::Torus;
    use crate::primitives::topology_builder::BRepModel;

    const BIG: f64 = 135.0;
    const SMALL: f64 = 1.0;

    /// A fillet quarter of the torus running `sweep` radians round the ring:
    /// round the ring at the outer equator (radius BIG + SMALL, z = 0),
    /// across the tube at ring angle `sweep`, back round the ring along the
    /// top of the tube (radius BIG, z = SMALL), back across the tube at ring
    /// angle 0.
    fn quarter_band(sweep: f64) -> (BRepModel, u32) {
        let mut m = BRepModel::new();
        let (c, s) = (sweep.cos(), sweep.sin());
        let outer = BIG + SMALL;
        let a = m.vertices.add(outer, 0.0, 0.0);
        let b = m.vertices.add(outer * c, outer * s, 0.0);
        let cc = m.vertices.add(BIG * c, BIG * s, SMALL);
        let d = m.vertices.add(BIG, 0.0, SMALL);
        let quarter = std::f64::consts::FRAC_PI_2;
        let arc_edge = |m: &mut BRepModel,
                        sweep: f64,
                        centre: Point3,
                        normal: Vector3,
                        x_axis: Vector3,
                        r: f64,
                        from: u32,
                        to: u32| {
            let arc = Arc::with_x_axis(centre, normal, x_axis, r, 0.0, sweep).expect("arc");
            let cid = m.curves.add(Box::new(arc));
            m.edges.add(Edge::new(
                0,
                from,
                to,
                cid,
                EdgeOrientation::Forward,
                ParameterRange::new(0.0, 1.0),
            ))
        };
        let p = Point3::new;
        let radial = Vector3::new(c, s, 0.0);
        let e0 = arc_edge(
            &mut m,
            sweep,
            p(0.0, 0.0, 0.0),
            Vector3::Z,
            Vector3::X,
            outer,
            a,
            b,
        );
        let e1 = arc_edge(
            &mut m,
            quarter,
            p(BIG * c, BIG * s, 0.0),
            Vector3::new(s, -c, 0.0),
            radial,
            SMALL,
            b,
            cc,
        );
        let e2 = arc_edge(
            &mut m,
            sweep,
            p(0.0, 0.0, SMALL),
            Vector3::Z,
            Vector3::X,
            BIG,
            d,
            cc,
        );
        let e3 = arc_edge(
            &mut m,
            quarter,
            p(BIG, 0.0, 0.0),
            -Vector3::Y,
            Vector3::X,
            SMALL,
            a,
            d,
        );
        let mut lp = Loop::new(0, LoopType::Outer);
        lp.add_edge(e0, true);
        lp.add_edge(e1, true);
        lp.add_edge(e2, false);
        lp.add_edge(e3, false);
        let lid = m.loops.add(lp);
        let torus = Torus::new(Point3::ZERO, Vector3::Z, BIG, SMALL).expect("torus");
        let sid = m.surfaces.add(Box::new(torus));
        let fid = m
            .faces
            .add(Face::new(0, sid, lid, FaceOrientation::Forward));
        (m, fid)
    }

    /// The facets of `mesh` standing more than 60 degrees off the torus
    /// (turned ones included), judged at the footpoint of each centroid.
    fn standing_facets(mesh: &TriangleMesh) -> Vec<(f64, [(f64, f64); 3])> {
        let torus = Torus::new(Point3::ZERO, Vector3::Z, BIG, SMALL).expect("torus");
        let tol = Tolerance::default();
        mesh.triangles
            .iter()
            .filter_map(|tri| {
                let [a, b, c] = tri.map(|i| mesh.vertices[i as usize].position);
                let n = (b - a).cross(&(c - a)).normalize().ok()?;
                let centre = Point3::new(
                    (a.x + b.x + c.x) / 3.0,
                    (a.y + b.y + c.y) / 3.0,
                    (a.z + b.z + c.z) / 3.0,
                );
                let (u, v) = torus.closest_point(&centre, tol).ok()?;
                let facing = n.dot(&torus.normal_at(u, v).ok()?);
                let uv = |p: Point3| torus.closest_point(&p, tol).unwrap_or((f64::NAN, f64::NAN));
                (facing < FLIPPED_FACET_MIN_FACING)
                    .then(|| (facing.acos().to_degrees(), [uv(a), uv(b), uv(c)]))
            })
            .collect()
    }

    /// Part 249's band, at the parameters its 580 mm part is meshed with
    /// (chord and edge cap floored to the part's size): no facet of it may
    /// stand on edge to the surface -- within 15 degrees of perpendicular to
    /// it. Meshed in the native chart, 121 of its facets stood more than 60
    /// degrees off, up to 89. What the rescaled chart leaves past 60 degrees
    /// (three, 60.4-60.7) are slivers of the other kind: a point 0.002 mm
    /// inside the rim, under a 2.9 mm rim chord (CADGenBench part 142); they
    /// still face the surface.
    #[test]
    fn a_thin_torus_band_has_no_facet_standing_on_edge() {
        let (model, fid) = quarter_band(1.8);
        let face = model.faces.get(fid).expect("face");
        let surface = model.surfaces.get(face.surface_id).expect("surface");
        let params = TessellationParams {
            max_edge_length: 2.9,
            max_angle_deviation: 0.1,
            chord_tolerance: 0.29,
            min_segments: 3,
            max_segments: 100,
        };
        let cache = EdgeSampleCache::new(&params);
        let mut mesh = TriangleMesh::new();
        tessellate_curved_cdt(surface, face, &model, &params, &cache, &mut mesh)
            .expect("the band meshes");
        assert!(!mesh.triangles.is_empty(), "the band meshes");
        let standing = standing_facets(&mesh);
        let on_edge: Vec<_> = standing.iter().filter(|(deg, _)| *deg > 75.0).collect();
        assert!(
            on_edge.is_empty(),
            "{} of {} facets stand on edge to the band ({} more than 60 degrees off): {on_edge:?}",
            on_edge.len(),
            mesh.triangles.len(),
            standing.len()
        );
    }
}

#[cfg(test)]
mod rim_to_rim_strip_tests {
    use super::rim_to_rim_strip;

    type Uv = (f64, f64);

    fn twice_area(p: &[Uv], t: [usize; 3]) -> f64 {
        let [a, b, c] = t.map(|i| p[i]);
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    }

    /// The rims `bottom` and `top`, each given left to right, as an outline.
    fn outline(bottom: &[f64], top: &[f64]) -> Vec<Uv> {
        let below = bottom.iter().map(|&u| (u, 0.0));
        below.chain(top.iter().rev().map(|&u| (u, 2.0))).collect()
    }

    /// Rims sampled alike, unlike, and one with a single chord; walked either
    /// way round and from any first point: the wall is covered once, each
    /// facet counter-clockwise, and none is longer along the rims than one
    /// chord of either.
    #[test]
    fn a_wall_between_two_rims_is_one_strip() {
        for (bottom, top) in [
            (vec![0.0, 1.0, 2.0, 3.0], vec![0.0, 1.0, 2.0, 3.0]),
            (vec![0.0, 0.4, 1.1, 3.0], vec![0.0, 0.9, 1.7, 2.2, 3.0]),
            (vec![0.0, 3.0], vec![0.0, 1.5, 3.0]),
        ] {
            let ahead = outline(&bottom, &top);
            let mut back = ahead.clone();
            back.reverse();
            for walk in [ahead, back] {
                for first in 0..walk.len() {
                    let mut p = walk.clone();
                    p.rotate_left(first);
                    let strip = rim_to_rim_strip(&p, (0.0, 3.0, 0.0, 2.0)).expect("a strip");
                    assert_eq!(strip.len(), p.len() - 2);
                    let areas: Vec<f64> = strip.iter().map(|&t| twice_area(&p, t)).collect();
                    assert!(areas.iter().all(|&a| a > 0.0), "{areas:?}");
                    assert!((areas.iter().sum::<f64>() - 12.0).abs() < 1e-12);
                    let chord =
                        |rim: &[f64]| rim.windows(2).map(|w| w[1] - w[0]).fold(0.0_f64, f64::max);
                    let most = chord(&bottom).max(chord(&top));
                    for t in strip {
                        let us = t.map(|i| p[i].0);
                        let wide = us.iter().copied().fold(f64::MIN, f64::max)
                            - us.iter().copied().fold(f64::MAX, f64::min);
                        assert!(wide <= most + 1e-12, "{us:?}");
                    }
                }
            }
        }
    }

    /// A rim that rises, a point on a side, a side that leans, a notch, and a
    /// rim that turns back are not two rims and two rulings.
    #[test]
    fn any_other_outline_is_not_a_strip() {
        let square = outline(&[0.0, 1.0, 3.0], &[0.0, 1.0, 3.0]);
        let with = |at: usize, p: Uv| {
            let mut o = square.clone();
            o[at] = p;
            o
        };
        let on_a_side = {
            let mut o = square.clone();
            o.insert(3, (3.0, 1.0));
            o
        };
        let notch = vec![
            (0.0, 0.0),
            (1.0, 0.0),
            (1.0, 2.0),
            (2.0, 2.0),
            (2.0, 0.0),
            (3.0, 0.0),
            (3.0, 2.0),
            (0.0, 2.0),
        ];
        for (what, o) in [
            ("a rim that rises", with(1, (1.0, 1e-3))),
            ("a point on a side", on_a_side),
            ("a side that leans", with(5, (0.1, 2.0))),
            ("a notch", notch),
            ("a rim that turns back", with(1, (3.5, 0.0))),
        ] {
            assert!(
                rim_to_rim_strip(&o, (0.0, 3.0, 0.0, 2.0)).is_none(),
                "{what}"
            );
        }
        assert!(rim_to_rim_strip(&[], (0.0, 3.0, 0.0, 2.0)).is_none());
        assert!(rim_to_rim_strip(&square, (0.0, 3.0, 0.0, 0.0)).is_none());
    }
}
