//! Plane-solid section: produce cap meshes that fill the cross-section
//! of a solid cut by an arbitrary plane.
//!
//! # Why kernel-side caps?
//!
//! Three.js (and every other GPU-clipping renderer) supports clipping
//! planes that discard fragments on one side of a plane, but the cut
//! through a solid is rendered as a *hole*, not a filled cross-section:
//! back-facing inner walls leak through the opening, so the solid
//! appears hollow. The standard fix in mechanical-CAD viewers
//! (SolidWorks, Fusion, NX) is to draw a filled polygon at every
//! intersection of the cutting plane with a solid — the "section cap".
//!
//! The cap is geometry, not a rendering trick. Drawing exports,
//! measurement tools, hatching, and downstream AI all need access to
//! it as a typed polygon. This module computes that polygon from the
//! actual B-Rep — never from a screen-space stencil.
//!
//! # Algorithm
//!
//! 1. Find where the solid's edges cross the plane, once per edge.
//! 2. Join those crossings in pairs across each face, along the curve in
//!    which the face's surface meets the plane.
//! 3. Walk the pieces from crossing to crossing into closed loops. The cut
//!    of a closed solid is a set of closed loops: a face whose crossings
//!    cannot be joined, or a chain that does not close, leaves the section
//!    undecided, and the call returns `OperationError::SectionUndecided`
//!    naming the faces, never the caps that did close.
//!
//! These three are [`super::section_graph`]. Then:
//!
//! 4. Project each closed loop to 2D in the cutting plane's tangent
//!    basis using [`crate::tessellation::adaptive::compute_plane_axes`].
//! 5. Classify outer loops vs holes by signed-area sign and pairwise
//!    point-in-polygon nesting (even depth = outer, odd = hole).
//! 6. Triangulate each (outer + holes) group via
//!    [`crate::tessellation::surface::triangulate_planar_polygon`].
//! 7. Lift the 2D vertices back into 3D and emit one [`SectionCap`]
//!    per top-level outer loop.
//!
//! Cap vertex normals are all `plane_normal` (already normalised on
//! entry); callers that want the cap to face the *visible* half-space
//! after a section "flip" simply negate this once on the receiving end.

use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::section_fill::{clip_ears, fills};
use crate::operations::section_graph::{cut_loops, trace_enabled, CutLoop};
use crate::operations::{OperationError, OperationResult};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::adaptive::compute_plane_axes;
use crate::tessellation::surface::triangulate_planar_polygon;

/// Result of intersecting a single solid with a plane. One cap per
/// top-level closed outer loop (a solid that the plane cuts through
/// twice — two separate boxes joined logically by the cut — yields
/// two caps).
///
/// Vertices are 3D points lying exactly on the cutting plane. Indices
/// are triangle triples into `vertices`. Normals are per-vertex but
/// all identical to `plane_normal` since the cap is planar.
#[derive(Debug, Clone)]
pub struct SectionCap {
    /// Source solid this cap was produced from.
    pub solid_id: SolidId,
    /// Cutting plane origin (one of the input points used at section
    /// time; preserved for traceability / regen).
    pub plane_origin: Point3,
    /// Cutting plane normal, normalised on construction.
    pub plane_normal: Vector3,
    /// Vertex positions (3D, on the plane).
    pub vertices: Vec<Point3>,
    /// Triangle indices into `vertices`.
    pub indices: Vec<[u32; 3]>,
    /// Per-vertex normals (constant = `plane_normal`).
    pub normals: Vec<Vector3>,
}

/// Cut a solid by an arbitrary plane and produce triangulated cap
/// meshes filling every closed cross-section loop.
///
/// Returns `Ok(vec![])` when the plane misses the solid entirely
/// (no zero-crossings on any face surface). Returns
/// `Err(OperationError::InvalidInput { … })` when `plane_normal` is
/// degenerate (zero-length).
///
/// Returns `Err(OperationError::SectionUndecided { faces, .. })` when the
/// section cannot be decided: the plane cannot be intersected with a face, a
/// face's pieces cannot be told apart, or the pieces do not close into loops
/// (an open chain). The faces at the
/// failure are named. Neither case is returned as fewer caps or none: a
/// partial or empty cap set reads as "this is the section" or "the plane
/// misses the part", and a drawing would print it as such.
///
/// A plane that holds a face, an edge or a vertex of the part cuts what
/// stands BEHIND it (against `plane_normal`, the half a section view keeps);
/// where nothing does, what stands in front of it.
pub fn section_solid_by_plane(
    model: &BRepModel,
    solid_id: SolidId,
    plane_origin: Point3,
    plane_normal: Vector3,
    tolerance: Tolerance,
) -> OperationResult<Vec<SectionCap>> {
    let normal = plane_normal
        .normalize()
        .map_err(|_| OperationError::InvalidInput {
            parameter: "plane_normal".to_string(),
            expected: "non-zero vector".to_string(),
            received: format!(
                "({:.6}, {:.6}, {:.6})",
                plane_normal.x, plane_normal.y, plane_normal.z
            ),
        })?;

    let solid = match model.get_solid(solid_id) {
        Some(s) => s,
        None => {
            return Err(OperationError::InvalidInput {
                parameter: "solid_id".to_string(),
                expected: "existing solid id".to_string(),
                received: format!("{}", solid_id),
            })
        }
    };

    let faces: Vec<FaceId> = solid
        .all_shells()
        .iter()
        .filter_map(|sh| model.shells.get(*sh))
        .flat_map(|sh| sh.faces.iter().copied())
        .collect();
    let raw_loops = cut_loops(model, &faces, plane_origin, normal, &tolerance)?;
    // No face was cut. That reads "the plane misses the part" only where it
    // is proven: every face's proven enclosure lies wholly on one side of
    // the plane. A face whose enclosure the plane crosses (or that has no
    // proven enclosure) may still be cut where its cut was not found.
    if raw_loops.is_empty() {
        let crossed = faces_the_plane_may_cut(model, &faces, plane_origin, normal, &tolerance);
        if crossed.is_empty() {
            return Ok(Vec::new());
        }
        return Err(OperationError::SectionUndecided {
            reason: format!(
                "no cut was found, but the plane crosses the bounds of {} face(s), so it is \
                 not proven to miss the part",
                crossed.len()
            ),
            faces: crossed,
        });
    }

    caps_from_closed_loops(solid_id, plane_origin, normal, raw_loops, &tolerance)
}

/// Simplify, nest and triangulate the closed cut loops (each
/// with the faces it was cut from) into caps. A loop that cannot be
/// triangulated refuses the section, naming its faces.
fn caps_from_closed_loops(
    solid_id: SolidId,
    plane_origin: Point3,
    normal: Vector3,
    raw_loops: Vec<CutLoop>,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SectionCap>> {
    let sec_trace = trace_enabled();
    let n_raw = raw_loops.len();
    // A piece ends wherever two faces meet, also along one straight line, and
    // CDT chokes on collinear runs (no triangulation is well-defined), so
    // simplify each loop to its corners before triangulation. The chord deviation threshold is
    // `tolerance.distance()` so curved arcs (cylinder caps) keep enough
    // resolution to render as smooth polygons.
    //
    // A closed loop that simplifies to fewer than three points has every
    // point within `simplify_eps` of the chord between two of them: the
    // region it bounds is narrower than 2 * `simplify_eps` (a cut grazing a
    // face, a tangency), so it holds no section area at the tolerance the
    // section is drawn to, and dropping it changes no cap. That is the
    // proof the drop rests on, not a guess.
    let simplify_eps = tolerance.distance().max(1e-6);
    let (loops, loop_faces): (Vec<Vec<Point3>>, Vec<Vec<FaceId>>) = raw_loops
        .into_iter()
        .map(|(l, faces)| (simplify_loop_rdp(&l, simplify_eps), faces))
        .filter(|(l, _)| l.len() >= 3)
        .unzip();
    if sec_trace {
        eprintln!("[sec] raw_loops={} simplified(>=3)={}", n_raw, loops.len());
    }
    if loops.is_empty() {
        return Ok(Vec::new());
    }

    // Project each loop to 2D in the cut plane and build caps.
    let (u_axis, v_axis) = compute_plane_axes(&normal);
    let projected: Vec<Loop2D> = loops
        .iter()
        .map(|loop3d| project_loop_to_2d(loop3d, plane_origin, u_axis, v_axis))
        .collect();

    let nesting = classify_loop_nesting(&projected);

    let mut caps: Vec<SectionCap> = Vec::with_capacity(nesting.outers.len());
    for (outer_idx, hole_idxs) in &nesting.outers {
        let cap = triangulate_cap(
            solid_id,
            plane_origin,
            normal,
            *outer_idx,
            hole_idxs,
            &loops,
            &projected,
        );
        match cap {
            Some(cap) => caps.push(cap),
            // A closed loop the triangulator cannot fill is a cap the
            // section would silently lose: refuse, naming its faces.
            None => {
                let mut faces: Vec<FaceId> = std::iter::once(*outer_idx)
                    .chain(hole_idxs.iter().copied())
                    .filter_map(|i| loop_faces.get(i))
                    .flatten()
                    .copied()
                    .collect();
                faces.sort_unstable();
                faces.dedup();
                return Err(OperationError::SectionUndecided {
                    faces,
                    reason: format!(
                        "a closed cut loop of {} points could not be triangulated into a cap",
                        loops.get(*outer_idx).map_or(0, |l| l.len())
                    ),
                });
            }
        }
    }

    if sec_trace {
        eprintln!(
            "[sec] loops={} outers={} caps={}",
            projected.len(),
            nesting.outers.len(),
            caps.len()
        );
    }
    Ok(caps)
}

/// The faces the plane may cut: those whose proven enclosure
/// ([`crate::queries::distance::face_enclosure`]) has corners strictly on
/// both sides of the plane (beyond `tolerance`), or that have no proven
/// enclosure. Empty means every face lies on one side: the plane misses.
///
/// A plane, cylinder, cone or sphere face is not asked: its curve in the
/// plane is known in closed form, so a cut there cannot go unfound.
fn faces_the_plane_may_cut(
    model: &BRepModel,
    faces: &[FaceId],
    origin: Point3,
    normal: Vector3,
    tolerance: &Tolerance,
) -> Vec<FaceId> {
    use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Torus};
    let tol = tolerance.distance();
    let crosses = |lo: f64, hi: f64| lo < -tol && hi > tol;
    let face_may_be_cut = |f: FaceId| -> bool {
        let surface = model
            .faces
            .get(f)
            .and_then(|face| model.surfaces.get(face.surface_id));
        let any = surface.map(|s| s.as_any());
        if any.is_some_and(|a| {
            a.is::<Plane>() || a.is::<Cylinder>() || a.is::<Cone>() || a.is::<Sphere>()
        }) {
            return false;
        }
        // A torus face reaches no further along the normal than its whole
        // surface does: an exact support, tighter than its box when the plane
        // is oblique.
        if let Some(t) = any.and_then(|a| a.downcast_ref::<Torus>()) {
            if let Ok(axis) = t.axis.normalize() {
                let d = (t.center - origin).dot(&normal);
                let k = axis.dot(&normal);
                let reach = t.major_radius * (1.0 - k * k).max(0.0).sqrt() + t.minor_radius;
                return crosses(d - reach, d + reach);
            }
        }
        match crate::queries::distance::face_enclosure(model, f, None) {
            None => true,
            Some(b) => {
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for i in 0..8 {
                    let c = Point3::new(
                        if i & 1 == 0 { b.min.x } else { b.max.x },
                        if i & 2 == 0 { b.min.y } else { b.max.y },
                        if i & 4 == 0 { b.min.z } else { b.max.z },
                    );
                    let d = (c - origin).dot(&normal);
                    lo = lo.min(d);
                    hi = hi.max(d);
                }
                crosses(lo, hi)
            }
        }
    };
    faces
        .iter()
        .copied()
        .filter(|&f| face_may_be_cut(f))
        .collect()
}

/// Iterative Ramer–Douglas–Peucker simplification on a closed 3D loop.
///
/// The chord deviation threshold `eps` measures the maximum perpendicular
/// distance from a retained point to the segment connecting its kept
/// neighbours; everything closer than that is collapsed. Straight runs
/// collapse to two endpoints; arcs keep enough samples to approximate
/// themselves within `eps`.
fn simplify_loop_rdp(loop3d: &[Point3], eps: f64) -> Vec<Point3> {
    let n = loop3d.len();
    if n < 4 {
        return loop3d.to_vec();
    }
    // Split the closed loop at two diametrically opposed points so we
    // can run RDP on two open polylines (RDP needs explicit endpoints).
    let mid = n / 2;
    let mut a = rdp_open(&loop3d[..=mid], eps);
    let mut b = rdp_open(&loop3d[mid..], eps);
    // Drop the duplicate joint at b[0] = a.last().
    if !b.is_empty() && !a.is_empty() {
        b.remove(0);
    }
    a.append(&mut b);
    // a.last() == loop3d.last(); we want it removed only if it
    // duplicates loop3d[0] — fragment chaining already stripped that
    // duplicate, so leave the result as a closed cycle without the
    // explicit repeat.
    if a.len() >= 2 {
        let first = a[0];
        let last = *a.last().unwrap_or(&first);
        if points_close(first, last, eps * 0.5) {
            a.pop();
        }
    }
    a
}

fn rdp_open(pts: &[Point3], eps: f64) -> Vec<Point3> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    rdp_recurse(pts, 0, pts.len() - 1, eps * eps, &mut keep);
    pts.iter()
        .zip(keep.iter())
        .filter_map(|(p, &k)| if k { Some(*p) } else { None })
        .collect()
}

fn rdp_recurse(pts: &[Point3], lo: usize, hi: usize, eps_sq: f64, keep: &mut [bool]) {
    if hi <= lo + 1 {
        return;
    }
    let a = pts[lo];
    let b = pts[hi];
    let ab = b - a;
    let ab_len_sq = ab.dot(&ab);
    let mut max_d_sq = 0.0;
    let mut max_i = lo;
    for i in (lo + 1)..hi {
        let ap = pts[i] - a;
        let d_sq = if ab_len_sq < 1e-30 {
            ap.dot(&ap)
        } else {
            let cross = ap.cross(&ab);
            cross.dot(&cross) / ab_len_sq
        };
        if d_sq > max_d_sq {
            max_d_sq = d_sq;
            max_i = i;
        }
    }
    if max_d_sq > eps_sq {
        keep[max_i] = true;
        rdp_recurse(pts, lo, max_i, eps_sq, keep);
        rdp_recurse(pts, max_i, hi, eps_sq, keep);
    }
}

fn points_close(a: Point3, b: Point3, eps: f64) -> bool {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = a.z - b.z;
    (dx * dx + dy * dy + dz * dz).sqrt() <= eps
}

// ---------------------------------------------------------------------------
// Internal: 2D projection + nesting classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Loop2D {
    pts: Vec<(f64, f64)>,
}

fn project_loop_to_2d(
    loop3d: &[Point3],
    plane_origin: Point3,
    u_axis: Vector3,
    v_axis: Vector3,
) -> Loop2D {
    let pts: Vec<(f64, f64)> = loop3d
        .iter()
        .map(|p| {
            let r = *p - plane_origin;
            (r.dot(&u_axis), r.dot(&v_axis))
        })
        .collect();
    Loop2D { pts }
}

struct LoopNesting {
    /// Each entry: `(outer_loop_index, indices of direct holes)`.
    outers: Vec<(usize, Vec<usize>)>,
}

/// Classify every 2D loop by its containment depth in the others.
/// Depth 0 (or any even depth) is an outer cap boundary; depth 1
/// (or any odd depth) is a hole inside its enclosing outer. Depth ≥ 2
/// outer loops (an island inside a hole inside a cap) become standalone
/// caps with their own holes — handled by re-rooting at every even
/// depth.
fn classify_loop_nesting(loops: &[Loop2D]) -> LoopNesting {
    let n = loops.len();
    if n == 0 {
        return LoopNesting { outers: Vec::new() };
    }

    // Containment depth = number of OTHER loops that contain this loop's
    // first vertex. We use the first vertex because all our loops are
    // simple closed polygons emitted from a manifold section and won't
    // straddle each other.
    let mut depth = vec![0usize; n];
    for i in 0..n {
        let test_pt = match loops[i].pts.first() {
            Some(p) => *p,
            None => continue,
        };
        for (j, other) in loops.iter().enumerate() {
            if i == j {
                continue;
            }
            if point_in_polygon(test_pt, &other.pts) {
                depth[i] += 1;
            }
        }
    }

    // For each loop, find its parent = the immediate enclosing loop
    // (i.e., the loop with `depth[parent] == depth[i] - 1` that
    // contains loop `i`'s first vertex). Holes attach to their parent
    // outer; outers (even depth) become roots.
    let mut outers: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut hole_owner: std::collections::HashMap<usize, usize> = Default::default();
    for i in 0..n {
        if depth[i] % 2 == 0 {
            outers.push((i, Vec::new()));
        }
    }
    let outer_lookup: std::collections::HashMap<usize, usize> = outers
        .iter()
        .enumerate()
        .map(|(slot, (idx, _))| (*idx, slot))
        .collect();
    for i in 0..n {
        if depth[i] % 2 == 1 {
            // Find parent: an outer (even depth) with depth = depth[i] - 1
            // that contains loop i's first vertex.
            let target_depth = depth[i].saturating_sub(1);
            let test_pt = match loops[i].pts.first() {
                Some(p) => *p,
                None => continue,
            };
            for (j, other) in loops.iter().enumerate() {
                if depth[j] != target_depth {
                    continue;
                }
                if point_in_polygon(test_pt, &other.pts) {
                    hole_owner.insert(i, j);
                    break;
                }
            }
        }
    }

    for (hole, owner) in hole_owner {
        if let Some(&slot) = outer_lookup.get(&owner) {
            outers[slot].1.push(hole);
        }
    }

    LoopNesting { outers }
}

/// Even-odd point-in-polygon test in 2D — the section loop-nesting decision.
///
/// EXACT (Slice 2 of the exact-predicates campaign): delegates to the shared
/// exact ray cast (`math::exact_predicates::point_in_polygon_2d`). The
/// crossing side is an exact `orient2d` sign, which retires this copy's
/// whole `x_cross` division — including the #85b 1e-18
/// magnitude-with-sign denominator clamp that previous fix added (the
/// division no longer exists, so there is no denominator to blow up on
/// near-horizontal edges). Pinned by `point_in_polygon_exact_on_edge_graze`.
fn point_in_polygon(p: (f64, f64), poly: &[(f64, f64)]) -> bool {
    crate::math::point_in_polygon_2d(p.0, p.1, poly)
}

// ---------------------------------------------------------------------------
// Internal: triangulate a (outer + holes) group into a SectionCap
// ---------------------------------------------------------------------------

fn triangulate_cap(
    solid_id: SolidId,
    plane_origin: Point3,
    plane_normal: Vector3,
    outer_idx: usize,
    hole_idxs: &[usize],
    loops_3d: &[Vec<Point3>],
    loops_2d: &[Loop2D],
) -> Option<SectionCap> {
    let outer_3d = loops_3d.get(outer_idx)?;
    let outer_2d = loops_2d.get(outer_idx)?;
    if outer_3d.len() < 3 {
        return None;
    }

    // Make sure the outer loop is CCW in the tangent basis (positive
    // signed area). If not, reverse both the 3D and 2D copies. Holes
    // must run opposite (CW).
    let mut combined_3d: Vec<Point3> = Vec::new();
    let mut loop_boundaries: Vec<(usize, usize, bool)> = Vec::new();

    // EXACT (Slice 2 of the exact-predicates campaign): the CCW/CW DECISION
    // reads the exact expansion sign of the shoelace over the loop's points
    // (Regime E — zero epsilons). `Collinear` (exactly zero area) maps to
    // "not CCW".
    let outer_ccw = matches!(
        crate::math::polygon_orientation_2d(&outer_2d.pts),
        crate::math::Orientation::CounterClockwise
    );
    let mut outer_pts_3d: Vec<Point3> = outer_3d.clone();
    if !outer_ccw {
        outer_pts_3d.reverse();
    }
    let start = combined_3d.len();
    combined_3d.extend_from_slice(&outer_pts_3d);
    let end = combined_3d.len();
    loop_boundaries.push((start, end, true));

    for &hole_idx in hole_idxs {
        let hole_3d = match loops_3d.get(hole_idx) {
            Some(h) => h,
            None => continue,
        };
        let hole_2d = match loops_2d.get(hole_idx) {
            Some(h) => h,
            None => continue,
        };
        if hole_3d.len() < 3 {
            continue;
        }
        let mut hole_pts_3d = hole_3d.clone();
        // Hole opposite winding from outer: hole CW when outer CCW.
        // EXACT winding sign, same contract as `outer_ccw` above.
        let hole_ccw = matches!(
            crate::math::polygon_orientation_2d(&hole_2d.pts),
            crate::math::Orientation::CounterClockwise
        );
        if hole_ccw == outer_ccw {
            hole_pts_3d.reverse();
        }
        let s = combined_3d.len();
        combined_3d.extend_from_slice(&hole_pts_3d);
        let e = combined_3d.len();
        loop_boundaries.push((s, e, false));
    }

    // Triangles that do not cover the outlines are no cap: the hatch and the
    // area would be another section's.
    let (u_axis, v_axis) = compute_plane_axes(&plane_normal);
    let flat = project_loop_to_2d(&combined_3d, plane_origin, u_axis, v_axis).pts;
    let rings: Vec<Vec<usize>> = loop_boundaries
        .iter()
        .map(|&(s, e, _)| (s..e).collect())
        .collect();
    let mut tris = triangulate_planar_polygon(&combined_3d, &loop_boundaries, &plane_normal);
    if !fills(&flat, &rings, &tris) {
        tris = clip_ears(&flat, &rings)?;
        if !fills(&flat, &rings, &tris) {
            return None;
        }
    }

    let indices: Vec<[u32; 3]> = tris
        .into_iter()
        .map(|[a, b, c]| [a as u32, b as u32, c as u32])
        .collect();
    let normals = vec![plane_normal; combined_3d.len()];

    Some(SectionCap {
        solid_id,
        plane_origin,
        plane_normal,
        vertices: combined_3d,
        indices,
        normals,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::operations::revolve::{revolve_smooth_nozzle, revolve_smooth_solid, RevolveOptions};
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// EXACT PREDICATES Slice-2 RED (spec 2026-07-16, census §2.3 rows
    /// #10/#11): the section loop-nesting ray cast lies on an edge-graze
    /// query. Case found by `tests/adversarial_predicate_census.rs` against a
    /// BigRational oracle (truth: OUTSIDE — even crossing parity); the
    /// division-based cast (even with the #85b 1e-18 denominator clamp)
    /// counted one crossing too many. GREEN since the Slice-2 exact-core
    /// migration; this is its mutation proof (reverting `point_in_polygon`
    /// to the float compare re-fails it).
    #[test]
    fn point_in_polygon_exact_on_edge_graze() {
        let poly: Vec<(f64, f64)> = vec![
            (7.225625928452673, 2.7768500608312636),
            (6.072631636028047, 2.672881766295894),
            (-2.5291854002345886, 4.638069284829017),
            (-7.650869387878803, 2.918458308232573),
            (8.586012336985753, -2.444888441654245),
        ];
        let p = (2.5467869206826865, -0.45001894902491996);
        assert!(
            !point_in_polygon(p, &poly),
            "rational-oracle truth is OUTSIDE (census first v3 lie); \
             the raw f64 ray cast reports inside"
        );
    }

    /// Rao-bell nozzle inner flow contour (r, z) from the live #section-404
    /// dogfood: revolve with wall_thickness=2 → two smooth SurfaceOfRevolution
    /// walls + 2 planar annular rims.
    const NOZZLE_INNER: &[(f64, f64)] = &[
        (16.0, 0.0),
        (16.0, 15.0),
        (12.0, 25.0),
        (10.0, 32.0),
        (11.5, 40.0),
        (14.0, 50.0),
        (17.0, 62.0),
        (19.0, 72.0),
        (20.0, 80.0),
    ];

    /// #section-axial: a Rao-bell nozzle (revolve + wall_thickness=2 → two
    /// smooth `SurfaceOfRevolution` walls + 2 planar annular rims) MUST section
    /// with a MERIDIAN (axis-containing) plane — SECTION A-A for every
    /// axisymmetric aerospace part. The y=0 plane (normal +Y, containing the +Z
    /// revolve axis) cuts the tube wall in TWO closed C-shaped profiles (the +X
    /// and −X wall cross-sections). Before the fix this returned ZERO caps —
    /// the marching contour was clean but the winding-number face trim clipped
    /// the wall meridians short of the rims (and the over-period search
    /// duplicated the seam meridian), so nothing chained → `render_section` None
    /// → HTTP 404.
    ///
    /// Analytic area: the outer contour is the inner offset by +wall_thickness
    /// in radius at every station (same z), so each side's cross-section is a
    /// constant-width-`t` band along the profile height ⇒ area = t·Δz per side.
    /// Here t=2, z ∈ [0, 80] ⇒ 160 per side, 320 total.
    #[test]
    fn section_nozzle_axial_meridian_yields_two_wall_profiles() {
        let mut model = BRepModel::new();
        let s = revolve_smooth_nozzle(&mut model, NOZZLE_INNER, 2.0, RevolveOptions::default())
            .expect("nozzle build");

        // GUARD: transverse cut (normal +Z, through the throat) still yields the
        // clean annulus it always did.
        let transverse = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 0.0, 40.0),
            Vector3::new(0.0, 0.0, 1.0),
            Tolerance::default(),
        )
        .expect("transverse section");
        assert_eq!(
            transverse.len(),
            1,
            "transverse cut must stay one annular cap, got {}",
            transverse.len()
        );

        // The meridian (axial) cut — the case that 404'd.
        let axial = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 0.0, 40.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("axial section must not error");
        assert_eq!(
            axial.len(),
            2,
            "meridian cut of a tube wall must yield 2 wall profiles, got {}",
            axial.len()
        );
        let total: f64 = axial.iter().map(cap_area).sum();
        let expected = 2.0 * 2.0 * 80.0; // 2 sides × width 2 × height 80
        let rel = (total - expected).abs() / expected;
        assert!(
            rel < 0.03,
            "axial wall cross-section area {total:.3} vs analytic {expected:.3} (rel {rel})"
        );
        // Every cap vertex lies on the cut plane (y = 0).
        for c in &axial {
            for vtx in &c.vertices {
                assert!(
                    vtx.y.abs() < 1e-4,
                    "cap vertex off meridian plane: y={}",
                    vtx.y
                );
            }
        }
    }

    /// GUARD: a smooth SOLID of revolution (revolve WITHOUT wall_thickness — one
    /// `SurfaceOfRevolution` wall closing to caps, no bore) sectioned by a
    /// meridian plane yields ONE closed profile (the filled cross-section spans
    /// the axis). Exercises the same tier-2 surface∩plane fragment path as the
    /// nozzle but with a single wall, so it independently covers the
    /// boundary-inclusive trim without depending on the tube topology.
    #[test]
    fn section_solid_of_revolution_axial_meridian_yields_one_profile() {
        let mut model = BRepModel::new();
        let s = revolve_smooth_solid(&mut model, NOZZLE_INNER, RevolveOptions::default())
            .expect("solid vase build");
        let axial = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 0.0, 40.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("axial section must not error");
        assert!(
            !axial.is_empty(),
            "solid-of-revolution meridian cut returned EMPTY caps"
        );
        let total: f64 = axial.iter().map(cap_area).sum();
        assert!(
            total > 1.0,
            "solid-of-revolution meridian cross-section area {total:.3} implausibly small"
        );
        for c in &axial {
            for vtx in &c.vertices {
                assert!(
                    vtx.y.abs() < 1e-4,
                    "cap vertex off meridian plane: y={}",
                    vtx.y
                );
            }
        }
    }

    /// Trimming a section curve to a curved face projects each of the
    /// face's loops into (u, v) ONCE, not once per curve sample and
    /// bisection step: that per-query rebuild -- a closest-point solve per
    /// edge sample -- held part 109's sheet in one NURBS face for over twelve
    /// minutes. Same answer, measured on the solid-of-revolution meridian.
    ///
    /// Mutation: trim with the uncached `point_inside_face_uv` -> hundreds
    /// of projections -> RED.
    #[test]
    fn a_section_projects_each_loop_once_per_face() {
        let mut model = BRepModel::new();
        let s = revolve_smooth_solid(&mut model, NOZZLE_INNER, RevolveOptions::default())
            .expect("solid vase build");
        let loops: usize = model
            .get_solid(s)
            .and_then(|solid| model.shells.get(solid.outer_shell))
            .map(|shell| {
                shell
                    .faces
                    .iter()
                    .filter_map(|f| model.faces.get(*f))
                    .map(|f| 1 + f.inner_loops.len())
                    .sum()
            })
            .unwrap_or(0);
        crate::tessellation::surface::LOOP_UV_PROJECTIONS.with(|c| c.set(0));
        let caps = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 0.0, 40.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("axial section");
        assert!(!caps.is_empty(), "the meridian cut has a profile");
        let projections = crate::tessellation::surface::LOOP_UV_PROJECTIONS.with(|c| c.get());
        // Once per loop: a face the plane cuts in several curves (two
        // meridians here; fifteen on part 109's NURBS faces) still projects
        // its loops once, not once per curve.
        assert!(
            projections <= loops,
            "{projections} loop projections for {loops} loops"
        );
    }

    /// A boolean-trimmed analytic face (a cross-drilled bore wall, trimmed by
    /// the other bore) is trimmed by the even-odd test on its UV loops. Those
    /// loops are the face's, not the sample's: they are built once per face,
    /// not once per sample and bisection step (part 109's one such cone took
    /// 5.4 s for 98 samples, rebuilding its loops every time).
    #[test]
    fn a_trimmed_analytic_face_projects_its_loops_once() {
        let mut model = BRepModel::new();
        let block = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(60.0, 40.0, 40.0)
            .expect("block"));
        let bore_z = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -40.0), Vector3::Z, 8.0, 80.0)
            .expect("bore z"));
        let after_z = boolean_operation(
            &mut model,
            block,
            bore_z,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("block - bore z");
        let bore_x = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(-40.0, 0.0, 0.0), Vector3::X, 8.0, 80.0)
            .expect("bore x"));
        let s = boolean_operation(
            &mut model,
            after_z,
            bore_x,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("cross-drilled block");
        let loops: usize = model
            .get_solid(s)
            .and_then(|solid| model.shells.get(solid.outer_shell))
            .map(|shell| {
                shell
                    .faces
                    .iter()
                    .filter_map(|f| model.faces.get(*f))
                    .map(|f| 1 + f.inner_loops.len())
                    .sum()
            })
            .unwrap_or(0);
        crate::tessellation::surface::LOOP_UV_PROJECTIONS.with(|c| c.set(0));
        let caps = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 5.0, 0.0),
            Vector3::Y,
            Tolerance::default(),
        )
        .expect("offset section through the crossing");
        assert_eq!(caps.len(), 4, "the four corner pieces");
        let projections = crate::tessellation::surface::LOOP_UV_PROJECTIONS.with(|c| c.get());
        assert!(
            projections <= 2 * loops,
            "{projections} loop projections for {loops} loops"
        );
    }

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    fn cap_area(c: &SectionCap) -> f64 {
        c.indices
            .iter()
            .map(|t| {
                let a = c.vertices[t[0] as usize];
                let b = c.vertices[t[1] as usize];
                let e = c.vertices[t[2] as usize];
                let e1 = Vector3::new(b.x - a.x, b.y - a.y, b.z - a.z);
                let e2 = Vector3::new(e.x - a.x, e.y - a.y, e.z - a.z);
                e1.cross(&e2).magnitude() * 0.5
            })
            .sum()
    }

    /// A box with a single vertical (Z-axis) through-bore, embedded (not a
    /// standalone cylinder) — matches the live-reported #section-404 repro
    /// shape (pocketed+4-bore block) minus the pocket and 3 of the 4 bores.
    fn box_with_vertical_bore(bx: f64, by: f64, bz: f64, bore_r: f64) -> (BRepModel, SolidId) {
        let mut model = BRepModel::new();
        let block = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(bx, by, bz)
            .expect("block"));
        let bore = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, -bz),
                Vector3::new(0.0, 0.0, 1.0),
                bore_r,
                bz * 4.0,
            )
            .expect("bore"));
        let s = boolean_operation(
            &mut model,
            block,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("through bore");
        (model, s)
    }

    /// #section-404 investigation: TWO horizontal (Y-axis) through-bores at
    /// different X positions, cut PERPENDICULAR to their axis (cut normal = Y
    /// = bore axis) — the outer rectangle carries 2 separate circular HOLE
    /// loops (true nesting, not the "comb" case below). This is one plausible
    /// reading of the live repro ("bores at ±7.07" as horizontal cross-bores).
    /// GUARD: multiple simultaneous holes in one cap must classify as depth-1
    /// children of the SAME outer (one cap, not 3) and their combined area
    /// must match the analytic rectangle-minus-2-circles value.
    #[test]
    fn section_perpendicular_cut_through_two_holes_nests_both_under_one_outer() {
        let mut model = BRepModel::new();
        let block = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(30.0, 30.0, 20.0)
            .expect("block"));
        let bore1 = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(7.07, -20.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                3.0,
                80.0,
            )
            .expect("bore1"));
        let after1 = boolean_operation(
            &mut model,
            block,
            bore1,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore1 cut");
        let bore2 = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(-7.07, -20.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                3.0,
                80.0,
            )
            .expect("bore2"));
        let s = boolean_operation(
            &mut model,
            after1,
            bore2,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore2 cut");

        let caps = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 7.07, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("section call must not error");
        assert_eq!(
            caps.len(),
            1,
            "2 holes nested under 1 outer must yield exactly 1 cap, got {}",
            caps.len()
        );
        let expected = 30.0 * 20.0 - 2.0 * std::f64::consts::PI * 9.0;
        let area = cap_area(&caps[0]);
        let rel = (area - expected).abs() / expected;
        assert!(
            rel < 0.03,
            "cap area {area:.3} vs analytic {expected:.3} (rel {rel})"
        );
    }

    /// #section-404 investigation: a box with TWO vertical through-bores
    /// (cascaded differences, matching the pocketed+4-bore block's
    /// construction history), cut by a plane whose normal equals the world Y
    /// axis at y = 7.07 (both bore centres sit at y=+7.07) — an AXIAL cut
    /// through both bores simultaneously, the same shape as the live repro's
    /// cutting plane. This is a "comb": the plane's own extent matches the
    /// bores' full through-height, so the two notches split one outer into
    /// 3 disjoint simple loops rather than nesting a hole inside one outer.
    /// GUARD: all 3 strips must come back (not dropped by a broken chain)
    /// and their combined area must match the analytic value.
    #[test]
    fn section_axial_cut_through_two_embedded_bores_yields_three_strips() {
        let mut model = BRepModel::new();
        let block = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(30.0, 30.0, 20.0)
            .expect("block"));
        let bore1 = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(7.07, 7.07, -20.0),
                Vector3::new(0.0, 0.0, 1.0),
                3.0,
                80.0,
            )
            .expect("bore1"));
        let after1 = boolean_operation(
            &mut model,
            block,
            bore1,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore1 cut");
        let bore2 = sid(TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(-7.07, 7.07, -20.0),
                Vector3::new(0.0, 0.0, 1.0),
                3.0,
                80.0,
            )
            .expect("bore2"));
        let s = boolean_operation(
            &mut model,
            after1,
            bore2,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore2 cut");

        let caps = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 7.07, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("section call must not error");
        assert_eq!(
            caps.len(),
            3,
            "axial cut through 2 through-bores must yield 3 disjoint strips, got {}",
            caps.len()
        );
        let total: f64 = caps.iter().map(cap_area).sum();
        let expected = 30.0 * 20.0 - 2.0 * (2.0 * 3.0) * 20.0;
        let rel = (total - expected).abs() / expected;
        assert!(
            rel < 0.03,
            "total strip area {total:.3} vs analytic {expected:.3} (rel {rel})"
        );
    }

    /// #section-404 REPRO: the EXACT live-failing topology. Block 60×40×30
    /// centred, SUBTRACT a top pocket (a 40×20×20 box raised +15 in z so it
    /// removes the top 10 mm over a 40(x)×20(y) footprint — a REENTRANT outer
    /// notch), then SUBTRACT 4 vertical through-bores r2.5 at (±7.07,±7.07).
    /// Section by a Y-normal plane at y=7.07 that crosses BOTH the pocket notch
    /// AND the 2 bores centred at y=+7.07.
    ///
    /// The y=7.07 cross-section is 3 DISJOINT pieces: two reentrant L-shaped
    /// outer pieces (pocket carves the top-middle away) flanking one central
    /// rectangle, split apart by the two bore slots (full-height at this y):
    ///   left/right L  = (30−9.57)·20 + 10·10 = 508.6 each
    ///   central rect  = (2·(7.07−2.5))·20    = 182.8
    ///   total         = 1200 mm²
    /// Bores-only (no pocket) works (3-strip test); pocket-only works (y=0 →
    /// 1400). Their COMBINATION — reentrant outer + interior slots at once —
    /// 404s live. This test MUST reproduce (empty / wrong area) before the fix.
    #[test]
    fn section_pocket_notch_plus_two_bores_yields_three_reentrant_pieces() {
        use crate::math::Matrix4;
        use crate::operations::transform::{transform_solid, TransformOptions};
        let mut model = BRepModel::new();
        // Block 60×40×30 centred: x∈[-30,30], y∈[-20,20], z∈[-15,15].
        let block = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(60.0, 40.0, 30.0)
            .expect("block"));
        // Pocket 40×20×20, translated +15 in z → spans z∈[5,25], removing the
        // block's top 10 mm over a 40(x)×20(y) footprint.
        let pocket = sid(TopologyBuilder::new(&mut model)
            .create_box_3d(40.0, 20.0, 20.0)
            .expect("pocket"));
        transform_solid(
            &mut model,
            pocket,
            Matrix4::from_translation(&Vector3::new(0.0, 0.0, 15.0)),
            TransformOptions::default(),
        )
        .expect("translate pocket");
        let mut cur = boolean_operation(
            &mut model,
            block,
            pocket,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("pocket cut");

        // 4 vertical through-bores r2.5 at (±r45, ±r45), z∈[-30,30], where
        // r45 = 10·cos(45°) = 7.0710678… — the EXACT ring-radius-10 hole centres
        // the live `drill_pattern` computes. The section plane sits at y=7.07
        // (below), so it does NOT pass exactly through the bore axis but is
        // offset by ~1.07 µm — the near-axial (not on-axis) cut is what the
        // live repro exercises.
        let r45 = 10.0 * std::f64::consts::FRAC_1_SQRT_2;
        for (cx, cy) in [(r45, r45), (-r45, r45), (r45, -r45), (-r45, -r45)] {
            let bore = sid(TopologyBuilder::new(&mut model)
                .create_cylinder_3d(
                    Point3::new(cx, cy, -30.0),
                    Vector3::new(0.0, 0.0, 1.0),
                    2.5,
                    60.0,
                )
                .expect("bore"));
            cur = boolean_operation(
                &mut model,
                cur,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("bore cut");
        }

        let caps = section_solid_by_plane(
            &model,
            cur,
            Point3::new(0.0, 7.07, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            Tolerance::default(),
        )
        .expect("section call must not error");

        assert!(
            !caps.is_empty(),
            "pocket+bores section returned EMPTY caps (#section-404 repro)"
        );
        let total: f64 = caps.iter().map(cap_area).sum();
        let expected = 1200.0;
        let rel = (total - expected).abs() / expected;
        assert!(
            rel < 0.03,
            "cap total area {total:.3} vs analytic {expected:.3} (rel {rel}); caps={}",
            caps.len()
        );
    }

    /// A single embedded through-bore, axial cut (cut plane contains the
    /// bore's own Z axis) — the minimal case backing the two multi-bore
    /// guards above. Splits one outer into 2 strips of equal area.
    #[test]
    fn section_axial_cut_through_one_embedded_bore_yields_two_strips() {
        let (model, s) = box_with_vertical_bore(40.0, 40.0, 20.0, 5.0);
        let caps = section_solid_by_plane(
            &model,
            s,
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
            Tolerance::default(),
        )
        .expect("section call must not error");
        assert_eq!(caps.len(), 2, "expected 2 strips, got {}", caps.len());
        let expected_each = (20.0 - 5.0) * 20.0;
        for (i, c) in caps.iter().enumerate() {
            let area = cap_area(c);
            let rel = (area - expected_each).abs() / expected_each;
            assert!(
                rel < 0.03,
                "cap{i} area {area:.3} vs analytic {expected_each:.3} (rel {rel})"
            );
        }
    }

    fn build_box_model(size: f64) -> (BRepModel, SolidId) {
        let mut model = BRepModel::new();
        let geom = {
            let mut builder = TopologyBuilder::new(&mut model);
            builder
                .create_box_3d(size, size, size)
                .expect("create_box_3d")
        };
        let solid_id = match geom {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        (model, solid_id)
    }

    fn build_cylinder_model(radius: f64, height: f64) -> (BRepModel, SolidId) {
        let mut model = BRepModel::new();
        let geom = {
            let mut builder = TopologyBuilder::new(&mut model);
            builder
                .create_cylinder_3d(Vector3::ZERO, Vector3::new(0.0, 0.0, 1.0), radius, height)
                .expect("create_cylinder_3d")
        };
        let solid_id = match geom {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        (model, solid_id)
    }

    /// #83 GUARD: a z=0 section through boxes of any aspect ratio must yield
    /// exactly one cap of area w·h. Wide/short boxes (60×60×20, 60×40×20) used
    /// to give 0 caps because the marching SSI fragmented the straight cut line
    /// on the side faces; the exact Plane×Plane clip fixes every aspect ratio.
    #[test]
    fn section_planar_box_dims_match_analytic() {
        // Section a z=0 plane (normal +Z) through boxes of varying dims.
        for (w, h, d) in [
            (10.0, 10.0, 10.0),
            (40.0, 40.0, 40.0),
            (60.0, 60.0, 20.0),
            (60.0, 40.0, 20.0),
            (20.0, 20.0, 60.0),
        ] {
            let mut model = BRepModel::new();
            let gid = {
                let mut b = TopologyBuilder::new(&mut model);
                b.create_box_3d(w, h, d).expect("box")
            };
            let sid = match gid {
                GeometryId::Solid(id) => id,
                o => panic!("{o:?}"),
            };
            let caps = section_solid_by_plane(
                &model,
                sid,
                Vector3::ZERO,
                Vector3::new(0.0, 0.0, 1.0),
                Tolerance::default(),
            )
            .expect("section");
            let area: f64 = caps
                .iter()
                .flat_map(|c| c.indices.iter().map(move |t| (c, t)))
                .map(|(c, t)| {
                    let a = c.vertices[t[0] as usize];
                    let b = c.vertices[t[1] as usize];
                    let e = c.vertices[t[2] as usize];
                    let e1 = Vector3::new(b.x - a.x, b.y - a.y, b.z - a.z);
                    let e2 = Vector3::new(e.x - a.x, e.y - a.y, e.z - a.z);
                    e1.cross(&e2).magnitude() * 0.5
                })
                .sum();
            assert_eq!(
                caps.len(),
                1,
                "box {w}x{h}x{d}: expected 1 cap, got {}",
                caps.len()
            );
            assert!(
                (area - w * h).abs() < 0.5,
                "box {w}x{h}x{d}: section area {area:.2} != {:.2}",
                w * h
            );
        }
    }

    #[test]
    fn section_misses_box_returns_empty() {
        // Box is centred at origin spanning [-5, 5] on every axis.
        let (model, solid_id) = build_box_model(10.0);
        let caps = section_solid_by_plane(
            &model,
            solid_id,
            Point3::new(0.0, 0.0, 100.0),
            Vector3::new(0.0, 0.0, 1.0),
            Tolerance::default(),
        )
        .expect("section call");
        assert!(caps.is_empty(), "expected no caps, got {}", caps.len());
    }

    #[test]
    fn section_box_through_middle_produces_one_cap() {
        let (model, solid_id) = build_box_model(10.0);
        let caps = section_solid_by_plane(
            &model,
            solid_id,
            Vector3::ZERO,
            Vector3::new(0.0, 0.0, 1.0),
            Tolerance::default(),
        )
        .expect("section call");
        assert_eq!(caps.len(), 1, "expected exactly one cap");
        let cap = &caps[0];
        assert!(!cap.indices.is_empty(), "expected at least one triangle");
        assert_eq!(cap.normals.len(), cap.vertices.len());
        for v in &cap.vertices {
            assert!(v.z.abs() < 1e-6, "cap vertex off plane: z = {}", v.z);
        }
    }

    #[test]
    fn section_oblique_plane_through_box() {
        let (model, solid_id) = build_box_model(10.0);
        let n = Vector3::new(1.0, 1.0, 0.0);
        let caps = section_solid_by_plane(&model, solid_id, Vector3::ZERO, n, Tolerance::default())
            .expect("section call");
        assert_eq!(caps.len(), 1, "expected one cap for oblique cut");
        let cap = &caps[0];
        assert!(
            cap.vertices.len() >= 4,
            "expected at least 4 vertices on the oblique cap, got {}",
            cap.vertices.len()
        );
    }

    #[test]
    fn section_zero_normal_rejected() {
        let (model, solid_id) = build_box_model(10.0);
        let err = section_solid_by_plane(
            &model,
            solid_id,
            Vector3::ZERO,
            Vector3::new(0.0, 0.0, 0.0),
            Tolerance::default(),
        )
        .expect_err("zero normal should error");
        assert!(
            matches!(err, OperationError::InvalidInput { ref parameter, .. } if parameter == "plane_normal"),
            "expected InvalidInput on plane_normal, got {:?}",
            err
        );
    }

    #[test]
    fn section_cylinder_axial_plane_produces_rectangle_85() {
        // SECTION #85: a plane CONTAINING the cylinder axis (here x = 0, normal
        // +X, through the z-axis) cuts the solid in a rectangle 2r × h, NOT a
        // circle. Cylinder r2 h10, z ∈ [0,10] ⇒ rectangle 4 × 10, area 40.
        let (model, solid_id) = build_cylinder_model(2.0, 10.0);
        let caps = section_solid_by_plane(
            &model,
            solid_id,
            Point3::new(0.0, 0.0, 5.0),
            Vector3::new(1.0, 0.0, 0.0),
            Tolerance::default(),
        )
        .expect("section call");
        assert_eq!(caps.len(), 1, "axial cylinder section: expected one cap");
        let area: f64 = caps
            .iter()
            .flat_map(|c| c.indices.iter().map(move |t| (c, t)))
            .map(|(c, t)| {
                let a = c.vertices[t[0] as usize];
                let b = c.vertices[t[1] as usize];
                let e = c.vertices[t[2] as usize];
                let e1 = Vector3::new(b.x - a.x, b.y - a.y, b.z - a.z);
                let e2 = Vector3::new(e.x - a.x, e.y - a.y, e.z - a.z);
                e1.cross(&e2).magnitude() * 0.5
            })
            .sum();
        assert!(
            (area - 40.0).abs() < 0.5,
            "axial cylinder section area {area:.2} != 40.0 (2r×h rectangle)"
        );
        for v in &caps[0].vertices {
            assert!(v.x.abs() < 1e-4, "cap vertex off plane: x = {}", v.x);
        }
    }

    #[test]
    fn section_cylinder_through_middle_produces_cap() {
        // Cylinder base at origin, axis +Z, radius 2, height 10 ⇒
        // spans z ∈ [0, 10]. Plane at z = 5 cuts through the middle.
        let (model, solid_id) = build_cylinder_model(2.0, 10.0);
        let caps = section_solid_by_plane(
            &model,
            solid_id,
            Point3::new(0.0, 0.0, 5.0),
            Vector3::new(0.0, 0.0, 1.0),
            Tolerance::default(),
        )
        .expect("section call");
        assert_eq!(caps.len(), 1, "expected one cap for cylinder section");
        let cap = &caps[0];
        assert!(
            cap.vertices.len() >= 8,
            "expected a discretised circle (≥ 8 vertices), got {}",
            cap.vertices.len()
        );
        for v in &cap.vertices {
            assert!(
                (v.z - 5.0).abs() < 1e-4,
                "cap vertex off plane: z = {}",
                v.z
            );
            let r = (v.x * v.x + v.y * v.y).sqrt();
            assert!(r <= 2.0 + 1e-3, "cap vertex outside cylinder: r = {}", r);
        }
    }

    /// The plate of `an_undecided_section_is_reported_not_dropped`'s sibling:
    /// a 40 x 40 x 20 plate bored through (r 5), posed, with every cylinder
    /// wall put on the same cylinder as a two-point polyline revolved about
    /// the bore's axis, reaching `reach` each way from the bore's middle: past
    /// the wall's edges it is the same part, short of them the wall has no
    /// surface at its own edges.
    /// Returns the model, the part, the cut through the bore's axis, the
    /// changed walls and the section's area before the change.
    fn bored_plate_with_a_revolved_wall(
        pose: crate::math::Matrix4,
        reach: f64,
    ) -> (BRepModel, SolidId, Point3, Vector3, Vec<FaceId>, f64) {
        use crate::primitives::surface::{Cylinder, Surface, SurfaceOfRevolution};
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
            .expect("bore"));
        let part = boolean_operation(
            &mut m,
            plate,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("difference");
        crate::operations::transform::transform_solid(
            &mut m,
            part,
            pose,
            crate::operations::transform::TransformOptions::default(),
        )
        .expect("pose");
        let axis_pt = pose.transform_point(&Point3::new(0.0, 0.0, 0.0));
        let cut_n = pose
            .transform_vector(&Vector3::X)
            .normalize()
            .expect("normal");
        let area_before: f64 =
            section_solid_by_plane(&m, part, axis_pt, cut_n, Tolerance::default())
                .expect("the plain plate sections")
                .iter()
                .map(cap_area)
                .sum();
        let walls: Vec<(FaceId, Cylinder)> = m
            .faces
            .iter()
            .filter_map(|(id, f)| {
                let c = m
                    .surfaces
                    .get(f.surface_id)?
                    .as_any()
                    .downcast_ref::<Cylinder>()?;
                Some((id, c.clone()))
            })
            .collect();
        let mut changed = Vec::new();
        for (wall, cyl) in walls {
            let foot = cyl.origin + cyl.ref_dir * cyl.radius;
            let mid = foot + cyl.axis * (axis_pt - cyl.origin).dot(&cyl.axis);
            let rev = SurfaceOfRevolution::new(
                cyl.origin,
                cyl.axis,
                Box::new(
                    crate::primitives::curve::Polyline::new(vec![
                        mid - cyl.axis * reach,
                        mid + cyl.axis * reach,
                    ])
                    .expect("profile"),
                ),
                std::f64::consts::TAU,
            )
            .expect("revolution");
            let (u, v) = rev
                .closest_point(&foot, Tolerance::default())
                .expect("foot");
            let flip = rev.normal_at(u, v).expect("normal").dot(&cyl.ref_dir) < 0.0;
            let surface = m.surfaces.add(Box::new(rev));
            if let Some(f) = m.faces.get_mut(wall) {
                f.surface_id = surface;
                if flip {
                    f.orientation = match f.orientation {
                        crate::primitives::face::FaceOrientation::Forward => {
                            crate::primitives::face::FaceOrientation::Backward
                        }
                        crate::primitives::face::FaceOrientation::Backward => {
                            crate::primitives::face::FaceOrientation::Forward
                        }
                    };
                }
            }
            changed.push(wall);
        }
        (m, part, axis_pt, cut_n, changed, area_before)
    }

    /// R2.3: a section the kernel cannot decide is refused, naming the face,
    /// not returned as no caps ("the plane misses the part"): the wall's
    /// surface stops 8 short of the wall's own edges.
    #[test]
    fn a_section_through_a_wall_it_cannot_cut_is_refused_naming_it() {
        let turned = turned_pose();
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned),
        ] {
            let (m, part, origin, normal, walls, area_before) =
                bored_plate_with_a_revolved_wall(pose, 2.0);
            assert!(
                (area_before - 600.0).abs() < 1e-6,
                "{pose_name}: fixture: the plain plate's section is 40 x 20 less the bore: {area_before}"
            );
            assert_eq!(walls.len(), 1, "{pose_name}: fixture: one bore wall");
            match section_solid_by_plane(&m, part, origin, normal, Tolerance::default()) {
                Ok(caps) => panic!(
                    "{pose_name}: an undecidable section came back as {} caps, area {:.4}",
                    caps.len(),
                    caps.iter().map(cap_area).sum::<f64>()
                ),
                Err(OperationError::SectionUndecided { faces, reason }) => {
                    println!("{pose_name}: faces {faces:?}: {reason}");
                    assert!(
                        faces.contains(&walls[0]),
                        "{pose_name}: names the wall {}: {faces:?}",
                        walls[0]
                    );
                }
                Err(other) => panic!("{pose_name}: refused, but not as undecided: {other:?}"),
            }
        }
    }

    /// The same wall on a surface that reaches its edges is traced, not
    /// known in closed form, and sections to the same area as the cylinder.
    #[test]
    fn a_section_through_a_traced_wall_has_the_plain_walls_area() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned_pose()),
        ] {
            let (m, part, origin, normal, walls, area_before) =
                bored_plate_with_a_revolved_wall(pose, 200.0);
            assert_eq!(walls.len(), 1, "{pose_name}: fixture: one bore wall");
            let caps = section_solid_by_plane(&m, part, origin, normal, Tolerance::default())
                .unwrap_or_else(|e| panic!("{pose_name}: {e}"));
            let area: f64 = caps.iter().map(cap_area).sum();
            assert_eq!(
                caps.len(),
                2,
                "{pose_name}: one piece each side of the bore"
            );
            assert!(
                (area - area_before).abs() < 1e-3,
                "{pose_name}: {area} against {area_before}"
            );
        }
    }

    /// A blind hole closed by a ball end (the lower half of a sphere, bounded
    /// by one circle at its equator), under a counterbore, cut through its
    /// axis. The sphere face was trimmed as if it covered its whole `(u, v)`
    /// box (its one loop collapses to a line in `(u, v)`), the arc came back
    /// as a stray piece near the top of the sphere, the loop did not close
    /// and the section vanished (`drawing_hole_features`, the ball-end sheet).
    /// The section is the plate's 60 x 20 less the counterbore (14 x 4), the
    /// bore (8 x 8) and the half disc of radius 4; unrotated and turned.
    #[test]
    fn a_ball_ended_hole_sections_to_its_true_area() {
        let turned = crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        let want = 60.0 * 20.0 - 14.0 * 4.0 - 8.0 * 8.0 - 0.5 * std::f64::consts::PI * 16.0;
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned),
        ] {
            let mut m = BRepModel::new();
            let plate = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(80.0, 60.0, 20.0)
                .expect("plate"));
            let mut part = plate;
            let tools = [
                TopologyBuilder::new(&mut m)
                    .create_cylinder_3d(Point3::new(0.0, 0.0, -2.0), Vector3::Z, 4.0, 17.0)
                    .expect("bore"),
                TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::new(0.0, 0.0, -2.0), 4.0)
                    .expect("ball"),
                TopologyBuilder::new(&mut m)
                    .create_cylinder_3d(Point3::new(0.0, 0.0, 6.0), Vector3::Z, 7.0, 10.0)
                    .expect("counterbore"),
            ];
            for tool in tools {
                part = boolean_operation(
                    &mut m,
                    part,
                    sid(tool),
                    BooleanOp::Difference,
                    BooleanOptions::default(),
                )
                .expect("cut");
            }
            crate::operations::transform::transform_solid(
                &mut m,
                part,
                pose,
                crate::operations::transform::TransformOptions::default(),
            )
            .expect("pose");
            let origin = pose.transform_point(&Point3::new(0.0, 0.0, 0.0));
            let normal = pose
                .transform_vector(&Vector3::X)
                .normalize()
                .expect("normal");
            let caps = section_solid_by_plane(&m, part, origin, normal, Tolerance::default())
                .unwrap_or_else(|e| panic!("{pose_name}: the section is decided: {e}"));
            let area: f64 = caps.iter().map(cap_area).sum();
            println!(
                "{pose_name}: {} caps, area {area:.6} (want {want:.6})",
                caps.len()
            );
            assert!(
                (area - want).abs() < 0.05,
                "{pose_name}: area {area:.6}, want {want:.6}"
            );
        }
    }

    /// A bare sphere (the face `create_sphere_3d` mints, seam and all) cut
    /// through its centre and 0.6 r off it is the disc of radius
    /// sqrt(r^2 - d^2): sphere faces are read by their membership,
    /// which must read a whole sphere as whole.
    /// Unrotated and turned.
    #[test]
    fn a_bare_sphere_sections_to_its_disc() {
        let turned = crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        let r = 5.0;
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned),
        ] {
            for d in [0.0, 0.6 * r] {
                let mut m = BRepModel::new();
                let ball = sid(TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::new(1.0, 2.0, 3.0), r)
                    .expect("sphere"));
                crate::operations::transform::transform_solid(
                    &mut m,
                    ball,
                    pose,
                    crate::operations::transform::TransformOptions::default(),
                )
                .expect("pose");
                let normal = pose
                    .transform_vector(&Vector3::new(0.0, 1.0, 1.0))
                    .normalize()
                    .expect("normal");
                let origin = pose.transform_point(&Point3::new(1.0, 2.0, 3.0)) + normal * d;
                let caps = section_solid_by_plane(&m, ball, origin, normal, Tolerance::default())
                    .unwrap_or_else(|e| panic!("{pose_name} d {d}: the section is decided: {e}"));
                let area: f64 = caps.iter().map(cap_area).sum();
                let want = std::f64::consts::PI * (r * r - d * d);
                println!(
                    "{pose_name} d {d}: {} caps, area {area:.6} (want {want:.6})",
                    caps.len()
                );
                assert!(
                    (area - want).abs() < 2e-3 * want,
                    "{pose_name} d {d}: area {area:.6}, want {want:.6}"
                );
            }
        }
    }

    /// A test double for a face the section cannot handle: another surface
    /// whose evaluation fails for `u` in `fail_u` (a surface its evaluator
    /// cannot evaluate there), or is moved by `shift` (a face whose cut the
    /// marcher never finds where the face really is).
    #[derive(Debug)]
    struct Patchy {
        inner: Box<dyn crate::primitives::surface::Surface>,
        fail_u: Option<(f64, f64)>,
        shift: Vector3,
    }

    impl Patchy {
        fn check(&self, u: f64) -> crate::math::MathResult<()> {
            match self.fail_u {
                Some((a, b)) if u > a && u < b => Err(crate::math::MathError::InvalidParameter(
                    "Patchy: no evaluation here".to_string(),
                )),
                _ => Ok(()),
            }
        }
    }

    impl crate::primitives::surface::Surface for Patchy {
        fn surface_type(&self) -> crate::primitives::surface::SurfaceType {
            crate::primitives::surface::SurfaceType::BSpline
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn clone_box(&self) -> Box<dyn crate::primitives::surface::Surface> {
            Box::new(Patchy {
                inner: self.inner.clone_box(),
                fail_u: self.fail_u,
                shift: self.shift,
            })
        }
        fn evaluate_full(
            &self,
            u: f64,
            v: f64,
        ) -> crate::math::MathResult<crate::primitives::surface::SurfacePoint> {
            self.check(u)?;
            let mut p = self.inner.evaluate_full(u, v)?;
            p.position = p.position + self.shift;
            Ok(p)
        }
        fn point_at(&self, u: f64, v: f64) -> crate::math::MathResult<Point3> {
            self.check(u)?;
            Ok(self.inner.point_at(u, v)? + self.shift)
        }
        fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
            self.inner.parameter_bounds()
        }
        fn is_closed_u(&self) -> bool {
            self.inner.is_closed_u()
        }
        fn is_closed_v(&self) -> bool {
            self.inner.is_closed_v()
        }
        fn period_u(&self) -> Option<f64> {
            self.inner.period_u()
        }
        fn period_v(&self) -> Option<f64> {
            self.inner.period_v()
        }
        fn transform(
            &self,
            m: &crate::math::Matrix4,
        ) -> Box<dyn crate::primitives::surface::Surface> {
            Box::new(Patchy {
                inner: self.inner.transform(m),
                fail_u: self.fail_u,
                shift: m.transform_vector(&self.shift),
            })
        }
        fn type_name(&self) -> &'static str {
            "Patchy"
        }
        fn closest_point(&self, p: &Point3, t: Tolerance) -> crate::math::MathResult<(f64, f64)> {
            self.inner.closest_point(&(*p - self.shift), t)
        }
        fn offset(&self, d: f64) -> Box<dyn crate::primitives::surface::Surface> {
            self.inner.offset(d)
        }
        fn offset_exact(
            &self,
            d: f64,
            t: Tolerance,
        ) -> crate::math::MathResult<crate::primitives::surface::OffsetSurface> {
            self.inner.offset_exact(d, t)
        }
        fn offset_variable(
            &self,
            f: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
            t: Tolerance,
        ) -> crate::math::MathResult<Box<dyn crate::primitives::surface::Surface>> {
            self.inner.offset_variable(f, t)
        }
        fn intersect(
            &self,
            other: &dyn crate::primitives::surface::Surface,
            t: Tolerance,
        ) -> Vec<crate::primitives::surface::SurfaceIntersectionResult> {
            self.inner.intersect(other, t)
        }
    }

    /// The turned pose every geometric test here also runs in.
    fn turned_pose() -> crate::math::Matrix4 {
        crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn")
    }

    /// Put face `face`'s surface inside a [`Patchy`].
    fn make_patchy(m: &mut BRepModel, face: FaceId, fail_u: Option<(f64, f64)>, shift: Vector3) {
        let Some(sid) = m.faces.get(face).map(|f| f.surface_id) else {
            panic!("face {face}");
        };
        let inner = m.surfaces.get(sid).expect("surface").clone_box();
        let patchy = m.surfaces.add(Box::new(Patchy {
            inner,
            fail_u,
            shift,
        }));
        if let Some(f) = m.faces.get_mut(face) {
            f.surface_id = patchy;
        }
    }

    /// R3 G1b: a face the plane cannot be intersected with (its surface fails
    /// to evaluate over part of the cut) refuses the section naming that
    /// face. It used to be logged and skipped, and the other faces' pieces
    /// then failed to close (or, on a face the plane only grazes, the section
    /// came back without it). Unrotated and turned.
    #[test]
    fn a_face_the_plane_cannot_be_intersected_with_refuses_the_section() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned_pose()),
        ] {
            let mut m = BRepModel::new();
            let plate = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(40.0, 40.0, 20.0)
                .expect("plate"));
            let bore = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
                .expect("bore"));
            let part = boolean_operation(
                &mut m,
                plate,
                bore,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("difference");
            crate::operations::transform::transform_solid(
                &mut m,
                part,
                pose,
                crate::operations::transform::TransformOptions::default(),
            )
            .expect("pose");
            let wall = m
                .faces
                .iter()
                .find(|(_, f)| {
                    m.surfaces
                        .get(f.surface_id)
                        .is_some_and(|s| s.as_any().is::<crate::primitives::surface::Cylinder>())
                })
                .map(|(id, _)| id)
                .expect("the bore wall");
            make_patchy(&mut m, wall, Some((2.0, 2.6)), Vector3::ZERO);
            let origin = pose.transform_point(&Point3::new(0.0, 0.0, 0.0));
            let normal = pose
                .transform_vector(&Vector3::X)
                .normalize()
                .expect("normal");
            match section_solid_by_plane(&m, part, origin, normal, Tolerance::default()) {
                Err(OperationError::SectionUndecided { faces, reason }) => {
                    println!("{pose_name}: {faces:?}: {reason}");
                    assert_eq!(faces, vec![wall], "{pose_name}: names the wall alone");
                    assert!(
                        reason.contains("cannot be intersected"),
                        "{pose_name}: {reason}"
                    );
                }
                other => panic!("{pose_name}: not refused as undecided: {other:?}"),
            }
        }
    }

    /// R3 G1b: no cut found reads "the plane misses" only where that is
    /// proven -- every face's proven box on one side of the plane. A sphere
    /// whose cut the marcher misses (its surface reported 100 away from the
    /// face, along the plane's normal) refuses a plane through its centre, naming the face; the true
    /// sphere and a box missed by a plane 1 past them give no caps, proven.
    /// Unrotated and turned.
    #[test]
    fn no_cut_found_is_a_miss_only_where_proven() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned_pose()),
        ] {
            let build = |patch: bool| {
                let mut m = BRepModel::new();
                let ball = sid(TopologyBuilder::new(&mut m)
                    .create_sphere_3d(Point3::new(0.0, 0.0, 0.0), 5.0)
                    .expect("sphere"));
                crate::operations::transform::transform_solid(
                    &mut m,
                    ball,
                    pose,
                    crate::operations::transform::TransformOptions::default(),
                )
                .expect("pose");
                let faces: Vec<FaceId> = m.faces.iter().map(|(id, _)| id).collect();
                if patch {
                    for f in &faces {
                        make_patchy(&mut m, *f, None, pose.transform_vector(&Vector3::Z) * 100.0);
                    }
                }
                (m, ball, faces)
            };
            let normal = pose
                .transform_vector(&Vector3::Z)
                .normalize()
                .expect("normal");
            let centre = pose.transform_point(&Point3::new(0.0, 0.0, 0.0));
            let (m, ball, faces) = build(true);
            match section_solid_by_plane(&m, ball, centre, normal, Tolerance::default()) {
                Err(OperationError::SectionUndecided {
                    faces: named,
                    reason,
                }) => {
                    println!("{pose_name}: {named:?}: {reason}");
                    assert_eq!(named, faces, "{pose_name}: names the sphere's face");
                }
                other => panic!("{pose_name}: a cut not found was read as a miss: {other:?}"),
            }
            let (m, ball, _) = build(false);
            let past = centre + normal * 6.0;
            let caps = section_solid_by_plane(&m, ball, past, normal, Tolerance::default())
                .expect("a plane past the sphere is a proven miss");
            assert!(caps.is_empty(), "{pose_name}");
            let mut m = BRepModel::new();
            let block = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(10.0, 10.0, 10.0)
                .expect("box"));
            crate::operations::transform::transform_solid(
                &mut m,
                block,
                pose,
                crate::operations::transform::TransformOptions::default(),
            )
            .expect("pose");
            let caps = section_solid_by_plane(&m, block, past, normal, Tolerance::default())
                .expect("a plane past the box is a proven miss");
            assert!(caps.is_empty(), "{pose_name}");
        }
    }

    /// The outline of CADGenBench part 139 cut at y = -72.31, thinned to its
    /// corners. `cdt` answers it with triangles that cover 5 % too much, in
    /// every frame tried, and the section was drawn and measured so.
    /// Mutation: take the triangulator's answer unchecked, or no second try
    /// -> RED.
    #[test]
    fn a_cap_covers_its_outline_and_no_more() {
        let outline: [(f64, f64); 37] = [
            (61.704, 256.866),
            (69.219, 270.0),
            (82.866, 270.0),
            (85.516, 267.35),
            (85.516, 258.0),
            (141.85, 258.0),
            (141.85, 267.35),
            (144.5, 270.0),
            (150.0, 270.0),
            (150.0, 235.0),
            (83.581, 235.0),
            (83.581, 120.0),
            (125.683, 120.0),
            (125.683, 35.0),
            (150.0, 35.0),
            (150.0, 0.0),
            (-150.0, 0.0),
            (-150.0, 35.0),
            (-125.683, 35.0),
            (-125.683, 120.0),
            (-83.581, 120.0),
            (-83.581, 235.0),
            (-150.0, 235.0),
            (-150.0, 270.0),
            (-144.5, 270.0),
            (-141.85, 267.35),
            (-141.85, 258.0),
            (-85.516, 258.0),
            (-85.516, 267.35),
            (-82.866, 270.0),
            (-69.219, 270.0),
            (-61.704, 256.866),
            (-61.704, 233.228),
            (-57.584, 214.9),
            (-47.874, 170.0),
            (47.874, 170.0),
            (61.704, 233.228),
        ];
        let ring: Vec<Point3> = outline
            .iter()
            .map(|&(x, z)| Point3::new(x, 0.0, z))
            .collect();
        let twice = |i: usize| {
            let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
            a.0 * b.1 - b.0 * a.1
        };
        let want = 0.5 * (0..outline.len()).map(twice).sum::<f64>().abs();
        let caps = caps_from_closed_loops(
            0,
            Point3::ZERO,
            Vector3::Y,
            vec![(ring, vec![1])],
            &Tolerance::default(),
        )
        .expect("filled");
        let area: f64 = caps.iter().map(cap_area).sum();
        assert!((area - want).abs() < 1e-6 * want, "{area} against {want}");
    }

    /// An outline pinched to a point is an outline.
    #[test]
    fn a_pinched_cut_loop_is_filled() {
        let ring: Vec<Point3> = [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (20.0, 10.0),
            (20.0, 20.0),
            (10.0, 20.0),
            (10.0, 10.0),
            (0.0, 10.0),
        ]
        .iter()
        .map(|&(x, y)| Point3::new(x, y, 0.0))
        .collect();
        let caps = caps_from_closed_loops(
            0,
            Point3::ZERO,
            Vector3::Z,
            vec![(ring, vec![1])],
            &Tolerance::default(),
        )
        .expect("filled");
        let area: f64 = caps.iter().map(cap_area).sum();
        assert!((area - 200.0).abs() < 1e-9, "{area}");
    }

    /// R3 G1b: a closed cut loop the triangulator cannot fill (here a
    /// self-crossing one) refuses the section naming the loop's faces; it
    /// used to be dropped and the section shipped without that cap.
    /// Unrotated and turned.
    #[test]
    fn a_cut_loop_that_cannot_be_triangulated_refuses_naming_its_faces() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned_pose()),
        ] {
            let bow_tie: Vec<Point3> = [(0.0, 0.0), (3.0, 2.0), (3.0, 0.0), (0.0, 1.0)]
                .iter()
                .map(|&(x, y)| pose.transform_point(&Point3::new(x, y, 0.0)))
                .collect();
            let origin = pose.transform_point(&Point3::new(0.0, 0.0, 0.0));
            let normal = pose
                .transform_vector(&Vector3::Z)
                .normalize()
                .expect("normal");
            match caps_from_closed_loops(
                0,
                origin,
                normal,
                vec![(bow_tie, vec![7, 9])],
                &Tolerance::default(),
            ) {
                Err(OperationError::SectionUndecided { faces, reason }) => {
                    println!("{pose_name}: {faces:?}: {reason}");
                    assert_eq!(faces, vec![7, 9], "{pose_name}");
                }
                other => panic!("{pose_name}: the unfillable loop was not refused: {other:?}"),
            }
        }
    }
}
