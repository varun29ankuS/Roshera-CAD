//! Point spatial queries (#14 slice 1) — classify + nearest.
//!
//! The composable spatial-query core's point primitive, built on the analytic
//! ray-cast: `classify_point` answers inside / outside / on, and
//! `nearest_on_solid` returns the closest boundary point with the face it lies
//! on (recoverable). Sound: classification is exact ray-parity along a generic
//! direction over analytic surface crossings; "on" is exact surface distance —
//! never a tessellation lookup. A point inside a through-hole reads OUTSIDE the
//! solid, because the hole is genuinely not material.

use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::shell::ShellId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Surface;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::tessellation::surface::FaceMembership;

/// Where a point sits relative to a solid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointClass {
    Inside,
    Outside,
    /// Within `tol` of the boundary surface.
    On,
    /// Off the boundary, but no side could be decided: the pseudonormal at
    /// the nearest boundary point could not be evaluated, or `p` lies on its
    /// tangent plane. Never resolved by ray parity, whose ray solver skips
    /// torus, NURBS and ruled faces -- a guessed side is the lie this kernel
    /// refuses to tell (kernel round 2, A7).
    Undetermined,
}

/// Closest point on the solid's boundary to `p`, as `(face_id, surface_point,
/// distance)`. Minimizes over face interiors AND trim edges (edge endpoints
/// included, so vertices are covered too): a query point whose nearest feature
/// is an edge or a corner — the entire Voronoi wedge outside a box corner, for
/// example — gets the exact edge/vertex distance. (Slice 1 considered face
/// interiors only, so those wedges returned `None`, which a dense sampler then
/// silently recorded as `+inf`.)
pub fn nearest_on_solid(
    model: &BRepModel,
    solid_id: SolidId,
    p: Point3,
) -> Option<(FaceId, Point3, f64)> {
    nearest_boundary(model, solid_id, p).map(|n| (n.face, n.point, n.distance))
}

/// Which boundary feature a nearest point lies on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NearestFeature {
    /// The interior of a face.
    Face,
    /// The interior of a trim edge.
    Edge(EdgeId),
    /// A vertex (an edge's endpoint).
    Vertex(VertexId),
}

/// The closest boundary point of a solid to a query point, with the feature
/// it lies on (so the side can be decided from the boundary's own normals).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearestBoundary {
    /// A face owning the nearest point (the face itself, or the first face
    /// walking the nearest edge / vertex) — keeps the answer recoverable.
    pub face: FaceId,
    /// The nearest boundary point.
    pub point: Point3,
    /// Its distance from the query point.
    pub distance: f64,
    /// Face interior, edge or vertex.
    pub feature: NearestFeature,
}

/// [`nearest_on_solid`] with the nearest FEATURE reported (face interior,
/// edge, or vertex) — what the pseudonormal sign test needs.
pub fn nearest_boundary(
    model: &BRepModel,
    solid_id: SolidId,
    p: Point3,
) -> Option<NearestBoundary> {
    let shells = model.solids.get(solid_id)?.all_shells();
    nearest_boundary_in_shells(model, &shells, p)
}

/// [`nearest_boundary`] over the faces of the given shells only.
pub fn nearest_boundary_in_shells(
    model: &BRepModel,
    shells: &[ShellId],
    p: Point3,
) -> Option<NearestBoundary> {
    BoundaryIndex::over_shells(model, shells).nearest(p)
}

/// The boundary of a solid (or of some shells) prepared for many
/// nearest-point queries.
///
/// A face's trim membership needs each of its loops as a `(u, v)` polygon,
/// 20 samples per edge, each a `closest_point` solve. The nearest-point search
/// asks it of every face, so built per query it was the whole cost of a
/// batch: the occupancy X-ray asks n³ points of one solid, and on 2026-12-01
/// the heatsink's n = 20 grid ran past the agent's 120 s timeout while holding
/// the model. Here each face's [`FaceMembership`] is built once and asked
/// for every query.
///
/// The answer is the one the per-query search gave: the same faces in the
/// same shell / face order, the same membership test (`point_inside_face_uv`
/// is `FaceMembership::new(face, model).contains(u, v)`), the same edge pass.
/// The index is `Sync`, so a batch may ask it from several threads.
///
/// Valid for the model state it was built from; build a new one after any
/// change to the model.
pub struct BoundaryIndex<'m> {
    model: &'m BRepModel,
    faces: Vec<IndexedFace<'m>>,
    /// Every boundary edge once, attributed to the first face that walks it
    /// (deterministic: shell / face / loop order is), so an edge-nearest
    /// answer stays recoverable to a real face.
    edges: Vec<(EdgeId, FaceId)>,
}

/// One face of a [`BoundaryIndex`]: its surface and its prepared trim
/// membership.
struct IndexedFace<'m> {
    id: FaceId,
    surface: &'m dyn Surface,
    membership: FaceMembership<'m>,
}

impl<'m> BoundaryIndex<'m> {
    /// Index the faces and boundary edges of `shells`.
    pub fn over_shells(model: &'m BRepModel, shells: &[ShellId]) -> Self {
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        let mut seen_edges = std::collections::HashSet::new();
        for &shell_id in shells {
            let Some(shell) = model.shells.get(shell_id) else {
                continue;
            };
            for &face_id in &shell.faces {
                let Some(face) = model.faces.get(face_id) else {
                    continue;
                };
                // A face's boundary edges join the edge pass even when its
                // surface is missing, as they always have.
                for loop_id in
                    std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
                {
                    if let Some(lp) = model.loops.get(loop_id) {
                        for &eid in &lp.edges {
                            if seen_edges.insert(eid) {
                                edges.push((eid, face_id));
                            }
                        }
                    }
                }
                let Some(surface) = model.surfaces.get(face.surface_id) else {
                    continue;
                };
                faces.push(IndexedFace {
                    id: face_id,
                    surface,
                    membership: FaceMembership::new(face, model),
                });
            }
        }
        Self {
            model,
            faces,
            edges,
        }
    }

    /// Index every shell of `solid_id`; `None` when the solid does not exist.
    pub fn of_solid(model: &'m BRepModel, solid_id: SolidId) -> Option<Self> {
        let shells = model.solids.get(solid_id)?.all_shells();
        Some(Self::over_shells(model, &shells))
    }

    /// The closest boundary point to `p`, with the feature it lies on.
    /// `None` when no face or edge of the index yields a point.
    pub fn nearest(&self, p: Point3) -> Option<NearestBoundary> {
        let model = self.model;
        let mut best: Option<NearestBoundary> = None;

        for face in &self.faces {
            let (u, v) = match face.surface.closest_point(&p, model.tolerance()) {
                Ok(uv) => uv,
                Err(_) => continue,
            };
            if !face.membership.contains(u, v) {
                continue;
            }
            let sp = match face.surface.point_at(u, v) {
                Ok(sp) => sp,
                Err(_) => continue,
            };
            let d = (p - sp).magnitude();
            // `closest_point` on a bounded surface CLAMPS to its parameter
            // limits: a finite cylinder returns its RIM for a point past its
            // end. A clamped point is a boundary point, which the edge pass
            // below finds with the right feature; taken as a face point it
            // carried the wall's normal alone, and a point 4.7 past a tilted
            // cylinder's cap, 0.02 inside its radius, read INSIDE (boolean SDF
            // sweep 2026-12-07, Q3). `exact_uv` is the same projection
            // without the clamp, so the two disagreeing means it clamped.
            if let Ok((eu, ev)) = face.surface.exact_uv(&p) {
                if let Ok(unclamped) = face.surface.point_at(eu, ev) {
                    if (unclamped - sp).magnitude() > model.tolerance().distance() {
                        continue;
                    }
                }
            }
            if best.map(|b| d < b.distance).unwrap_or(true) {
                best = Some(NearestBoundary {
                    face: face.id,
                    point: sp,
                    distance: d,
                    feature: NearestFeature::Face,
                });
            }
        }

        // Edge pass: exact nearest on each boundary edge, clamped to the
        // edge's parameter range; the range endpoints are always candidates,
        // which covers vertices. For periodic curves the clamp is
        // conservative — the endpoint candidates keep it correct at seams.
        for &(eid, face_id) in &self.edges {
            let edge = match model.edges.get(eid) {
                Some(e) => e,
                None => continue,
            };
            let curve = match model.curves.get(edge.curve_id) {
                Some(c) => c,
                None => continue,
            };
            let (t0, t1) = {
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                (a.min(b), a.max(b))
            };
            let (candidates, n) = edge_candidates(curve, p, t0, t1, model.tolerance());
            for &t in &candidates[..n] {
                let cp = match curve.point_at(t) {
                    Ok(cp) => cp,
                    Err(_) => continue,
                };
                let d = (p - cp).magnitude();
                if best.map(|b| d < b.distance).unwrap_or(true) {
                    // A parameter at the edge's range end is its vertex.
                    let feature = if t == edge.param_range.start {
                        NearestFeature::Vertex(edge.start_vertex)
                    } else if t == edge.param_range.end {
                        NearestFeature::Vertex(edge.end_vertex)
                    } else {
                        NearestFeature::Edge(eid)
                    };
                    best = Some(NearestBoundary {
                        face: face_id,
                        point: cp,
                        distance: d,
                        feature,
                    });
                }
            }
        }
        best
    }
}

/// The parameters of `curve` over its edge's range `[t0, t1]` the edge pass
/// measures `p` against, the first `n` of the array: the range's ends, the
/// curve's own closest point clamped into the range, and where the curve
/// needs it ([`needs_range_search`]) the range's own nearest point.
///
/// The curve's own closest point is over its whole curve, and clamped into
/// the range it misses a nearest point inside the range wherever the whole
/// curve has a nearer one outside it: there the range is searched
/// ([`nearest_in_range`]). When that point already lies inside the range
/// unclamped, it is the nearest of the whole curve and so of the range: it
/// is only refined there ([`refine_in_range`]), not searched for. The flag
/// is read from the curve here, not when the index is built:
/// `classify_point` builds an index per query, so a flag kept in the index
/// was a second lookup of every edge per query, on solids with no ellipse
/// too.
fn edge_candidates(
    curve: &dyn Curve,
    p: Point3,
    t0: f64,
    t1: f64,
    tolerance: crate::math::Tolerance,
) -> ([f64; 5], usize) {
    let mut candidates = [t0, t1, t0, t0, t0];
    let mut n = 2;
    let mut own = None;
    if let Ok((t, _)) = curve.closest_point(&p, tolerance) {
        candidates[n] = t.clamp(t0, t1);
        n += 1;
        own = Some(t);
    }
    if needs_range_search(curve) {
        match own {
            Some(t) if t >= t0 && t <= t1 => {
                candidates[n] = refine_in_range(curve, p, t, t0, t1);
                n += 1;
            }
            _ => {
                if let Some([a, b]) = nearest_in_range(curve, p, t0, t1) {
                    candidates[n] = a;
                    candidates[n + 1] = b;
                    n += 2;
                }
            }
        }
    }
    (candidates, n)
}

/// Whether the nearest point of `curve` within an edge's range can lie
/// inside the range while the curve's own closest point, clamped into it,
/// does not give it: on an ellipse, whose kernel closest point samples its
/// whole turn and which has two local nearest points
/// (`tests/boolean_general_curved_pairs.rs::steinmetz_classifies_points_
/// beside_its_edges` reads points Inside without the search). No other
/// curve type has a test showing a wrong answer without it; on a line or a
/// circle the clamped closest point and the range's ends are exact.
fn needs_range_search(curve: &dyn Curve) -> bool {
    curve.as_any().is::<crate::primitives::curve::Ellipse>()
}

/// The parameter of the point of `curve` over `[t0, t1]` nearest `p`: the
/// nearest of samples along the range, refined by Newton's method on
/// `(C(t) − p)·C'(t) = 0` kept inside the range. Each candidate it returns
/// is a parameter of the range, so the caller's least distance only falls.
fn nearest_in_range(curve: &dyn Curve, p: Point3, t0: f64, t1: f64) -> Option<[f64; 2]> {
    const SAMPLES: usize = 32;
    if !(t1 > t0) {
        return None;
    }
    let mut best: Option<(f64, f64)> = None;
    for k in 0..=SAMPLES {
        let t = t0 + (t1 - t0) * k as f64 / SAMPLES as f64;
        if let Ok(q) = curve.point_at(t) {
            let d = (q - p).magnitude_squared();
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((t, d));
            }
        }
    }
    let Some((start, _)) = best else {
        return None;
    };
    Some([start, refine_in_range(curve, p, start, t0, t1)])
}

/// Newton's method on `(C(t) − p)·C'(t) = 0` from `start`, every step kept
/// inside `[t0, t1]`: the parameter of the local nearest point of `curve`
/// to `p` that `start` leads to.
fn refine_in_range(curve: &dyn Curve, p: Point3, start: f64, t0: f64, t1: f64) -> f64 {
    const STEPS: usize = 30;
    let mut t = start;
    for _ in 0..STEPS {
        let Ok(cp) = curve.evaluate(t) else {
            break;
        };
        let w = cp.position - p;
        let d1 = cp.derivative1;
        let d2 = cp.derivative2.unwrap_or(Vector3::ZERO);
        let f = w.dot(&d1);
        let slope = d1.dot(&d1) + w.dot(&d2);
        if !(slope > 0.0) || !f.is_finite() {
            break;
        }
        let next = (t - f / slope).clamp(t0, t1);
        let done = (next - t).abs() <= 1e-15 * (1.0 + t.abs());
        t = next;
        if done {
            break;
        }
    }
    t
}

/// The boundary's ANGLE-WEIGHTED PSEUDONORMAL at a nearest point (Bærentzen &
/// Aanæs, "Signed distance computation using the angle weighted
/// pseudonormal", IEEE TVCG 2005): the outward face normal on a face
/// interior; the sum of the adjacent faces' unit outward normals on an edge;
/// the sum of the incident faces' normals weighted by each face's corner
/// angle at a vertex. Its defining property: for ANY point `p` whose nearest
/// boundary point is `q`, `(p − q) · n(q)` is negative exactly when `p` is
/// inside — the side follows from the boundary's own geometry, for every
/// surface type, with no ray. `None` when no normal can be evaluated there.
pub fn boundary_pseudonormal(
    model: &BRepModel,
    solid_id: SolidId,
    nearest: &NearestBoundary,
) -> Option<Vector3> {
    let shells = model.solids.get(solid_id)?.all_shells();
    boundary_pseudonormal_in_shells(model, &shells, nearest)
}

/// [`boundary_pseudonormal`] over the faces of the given shells only.
pub fn boundary_pseudonormal_in_shells(
    model: &BRepModel,
    shells: &[ShellId],
    nearest: &NearestBoundary,
) -> Option<Vector3> {
    let q = nearest.point;
    let tol = model.tolerance();
    // Outward unit normal of `face_id` at the boundary point `q`.
    let outward = |face_id: FaceId| -> Option<Vector3> {
        let face = model.faces.get(face_id)?;
        let surface = model.surfaces.get(face.surface_id)?;
        let (u, v) = surface.closest_point(&q, tol).ok()?;
        (surface.normal_at(u, v).ok()? * face.orientation.sign())
            .normalize()
            .ok()
    };
    // Every face of the shells with the loop-edge lists it walks.
    let faces_walking = |pred: &dyn Fn(EdgeId) -> bool| -> Vec<(FaceId, Vec<(EdgeId, bool)>)> {
        let mut out = Vec::new();
        for &sh in shells {
            let Some(shell) = model.shells.get(sh) else {
                continue;
            };
            for &fid in &shell.faces {
                let Some(face) = model.faces.get(fid) else {
                    continue;
                };
                let mut uses: Vec<(EdgeId, bool)> = Vec::new();
                for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
                {
                    if let Some(lp) = model.loops.get(lid) {
                        for (k, &eid) in lp.edges.iter().enumerate() {
                            if pred(eid) {
                                uses.push((eid, lp.orientations.get(k).copied().unwrap_or(true)));
                            }
                        }
                    }
                }
                if !uses.is_empty() {
                    out.push((fid, uses));
                }
            }
        }
        out
    };

    let sum = match nearest.feature {
        NearestFeature::Face => outward(nearest.face)?,
        NearestFeature::Edge(eid) => {
            let mut n = Vector3::ZERO;
            for (fid, uses) in faces_walking(&|e| e == eid) {
                // A seam edge is walked twice by the same face: count it once
                // per use, the same direction either way.
                if let Some(nf) = outward(fid) {
                    n = n + nf * uses.len() as f64;
                }
            }
            n
        }
        NearestFeature::Vertex(vid) => {
            let incident = |e: EdgeId| {
                model
                    .edges
                    .get(e)
                    .is_some_and(|ed| ed.start_vertex == vid || ed.end_vertex == vid)
            };
            let mut n = Vector3::ZERO;
            for (fid, uses) in faces_walking(&incident) {
                let Some(nf) = outward(fid) else {
                    continue;
                };
                // Corner angle of this face at the vertex: between its two
                // incident edges' tangents leaving the vertex, in the face's
                // tangent plane. Any other configuration (a single closed
                // edge, a seam vertex) weights the face equally.
                let leaving = |eid: EdgeId| -> Option<Vector3> {
                    let ed = model.edges.get(eid)?;
                    let curve = model.curves.get(ed.curve_id)?;
                    let at_start = ed.start_vertex == vid;
                    let t = if at_start {
                        ed.param_range.start
                    } else {
                        ed.param_range.end
                    };
                    let d1 = curve.evaluate(t).ok()?.derivative1;
                    let d = if at_start { d1 } else { d1 * -1.0 };
                    (d - nf * d.dot(&nf)).normalize().ok()
                };
                let weight = if uses.len() == 2 {
                    match (leaving(uses[0].0), leaving(uses[1].0)) {
                        (Some(a), Some(b)) => a.dot(&b).clamp(-1.0, 1.0).acos(),
                        _ => 1.0,
                    }
                } else {
                    1.0
                };
                n = n + nf * weight;
            }
            n
        }
    };
    sum.normalize().ok()
}

/// `Some(true)` when `p` is inside the solid, decided by the pseudonormal at
/// its nearest boundary point; `None` when that cannot be evaluated (the
/// caller then falls back to ray parity).
pub(crate) fn inside_by_pseudonormal(
    model: &BRepModel,
    solid_id: SolidId,
    p: Point3,
    nearest: &NearestBoundary,
) -> Option<bool> {
    let n = boundary_pseudonormal(model, solid_id, nearest)?;
    pseudonormal_side(p, nearest, n)
}

/// `Some(true)` when `p` is behind the pseudonormal `n` at its nearest point.
/// A side test needs a side: exactly on the tangent plane (a point ON the
/// boundary, or numerically so) is not decided here.
fn pseudonormal_side(p: Point3, nearest: &NearestBoundary, n: Vector3) -> Option<bool> {
    let s = (p - nearest.point).dot(&n);
    (s.abs() > 1e-12 * nearest.distance.max(1.0)).then_some(s < 0.0)
}

/// Which side of ONE shell `p` lies on, read from that shell's faces alone by
/// the pseudonormal at `p`'s nearest point on it: `Some(true)` when `p` is on
/// the side the shell's faces point AWAY from (the inside of a shell whose
/// faces point outward; the outside of a cavity shell, whose faces point into
/// the cavity). `None` when `p` is within `tol` of the shell, or no
/// pseudonormal can be evaluated there -- never a guess, and no ray-parity
/// fallback (the ray solver skips torus and NURBS faces).
///
/// Orientation-free containment follows from two readings: `p` lies in the
/// bounded region the shell encloses exactly when its side differs from the
/// side of a point far outside the shell.
pub fn side_of_shell(model: &BRepModel, shell: ShellId, p: Point3, tol: f64) -> Option<bool> {
    let shells = [shell];
    let nearest = nearest_boundary_in_shells(model, &shells, p)?;
    if nearest.distance <= tol {
        return None;
    }
    let n = boundary_pseudonormal_in_shells(model, &shells, &nearest)?;
    pseudonormal_side(p, &nearest, n)
}

/// Classify `p`: `On` if within `tol` of the boundary, else `Inside`/`Outside`
/// by the PSEUDONORMAL at its nearest boundary point
/// ([`boundary_pseudonormal`]) — exact for every surface type — and
/// [`PointClass::Undetermined`] where no pseudonormal decides the side.
///
/// It used ray parity alone, and the ray solver intersects only Plane,
/// Sphere, Cylinder and Cone: a ray through a torus (a fillet round a circular
/// edge), a NURBS face or a ruled wall (an extruded sketch arc) was not
/// counted, so those solids classified wrong (measured: a point 3 deep inside
/// a torus read Outside). Parity then stayed on as the fallback where no
/// pseudonormal could be evaluated -- the same wrong answer on the same
/// faces, now only rarer. It is gone: undecided is reported as undecided,
/// as [`side_of_shell`] does.
pub fn classify_point(model: &BRepModel, solid_id: SolidId, p: Point3, tol: f64) -> PointClass {
    let Some(nearest) = nearest_boundary(model, solid_id, p) else {
        return PointClass::Undetermined;
    };
    if nearest.distance <= tol {
        return PointClass::On;
    }
    match inside_by_pseudonormal(model, solid_id, p, &nearest) {
        Some(true) => PointClass::Inside,
        Some(false) => PointClass::Outside,
        None => PointClass::Undetermined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Matrix4, Vector3};
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::operations::{transform_solid, TransformOptions};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    /// On a line or a circle edge the clamped closest point and the range's
    /// ends already hold the nearest point within the range: the range
    /// search, skipped there, finds nothing nearer. Checked on every edge
    /// of a box and of a turned cylinder whose seam and rims are lines and
    /// circles, from points all round them.
    #[test]
    fn range_search_finds_nothing_nearer_on_lines_and_circles() {
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(4.0, 3.0, 2.0)
            .expect("box"));
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(1.0, -2.0, 0.5),
                Vector3::new(0.3, -0.7, 0.5),
                1.5,
                3.0,
            )
            .expect("cyl"));
        let mut checked = 0;
        for solid in [b, c] {
            let shells = m.solids.get(solid).expect("solid").all_shells();
            for sh in shells {
                for &fid in &m.shells.get(sh).expect("shell").faces {
                    let face = m.faces.get(fid).expect("face");
                    for lid in
                        std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
                    {
                        for &eid in &m.loops.get(lid).expect("loop").edges {
                            let e = m.edges.get(eid).expect("edge");
                            let curve = m.curves.get(e.curve_id).expect("curve");
                            let (t0, t1) = (
                                e.param_range.start.min(e.param_range.end),
                                e.param_range.start.max(e.param_range.end),
                            );
                            assert!(!needs_range_search(curve), "{}", curve.type_name());
                            for k in 0..64 {
                                let a = k as f64 * 0.37;
                                let p = Point3::new(
                                    3.0 * a.cos(),
                                    2.5 * (1.3 * a).sin(),
                                    2.0 * (0.7 * a).cos(),
                                );
                                let d = |t: f64| (curve.point_at(t).expect("eval") - p).magnitude();
                                let mut quick = d(t0).min(d(t1));
                                if let Ok((t, _)) = curve.closest_point(&p, m.tolerance()) {
                                    quick = quick.min(d(t.clamp(t0, t1)));
                                }
                                let searched = nearest_in_range(curve, p, t0, t1)
                                    .into_iter()
                                    .flatten()
                                    .map(d)
                                    .fold(f64::INFINITY, f64::min);
                                assert!(
                                    searched >= quick - 1e-12,
                                    "edge {eid}: search {searched} < quick {quick}"
                                );
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 1000);
    }

    /// On ellipse arcs the edge pass's candidates hold the arc's nearest
    /// point to every query point, to 1e-9: where the ellipse's own closest
    /// point falls inside the arc it is refined, not searched past; where it
    /// falls outside, the arc is searched. Checked against a dense scan of
    /// each arc refined by Newton's method, on arcs short and long, across
    /// the parameter's wrap and past a whole turn's start, from points all
    /// round and close to the curve.
    #[test]
    fn edge_candidates_hold_an_ellipse_arcs_nearest_point() {
        use crate::primitives::curve::Ellipse;
        let e = Ellipse::new(
            Point3::new(0.5, -1.0, 2.0),
            Vector3::new(0.6, 0.8, 0.0),
            Vector3::new(-0.8, 0.6, 0.0),
            3.0,
            1.2,
        )
        .expect("ellipse");
        let tolerance = BRepModel::new().tolerance();
        let arcs = [(0.3, 1.9), (2.5, 5.8), (-1.0, 0.7), (4.0, 7.5), (1.0, 1.4)];
        let mut checked = 0;
        for (t0, t1) in arcs {
            let dist = |t: f64, p: Point3| (e.point_at(t).expect("eval") - p).magnitude();
            for k in 0..200 {
                let a = k as f64 * 0.731;
                let s = 0.05 + 2.5 * ((k % 7) as f64 / 6.0);
                let p = Point3::new(
                    0.5 + (3.0 + s * a.cos()) * (1.3 * a).cos(),
                    -1.0 + (1.2 + s) * (0.9 * a).sin(),
                    2.0 + 0.4 * (2.1 * a).sin(),
                );
                let (c, n) = edge_candidates(&e, p, t0, t1, tolerance);
                let got = c[..n]
                    .iter()
                    .map(|&t| dist(t, p))
                    .fold(f64::INFINITY, f64::min);
                // Every local least of a dense scan, refined.
                const SCAN: usize = 4000;
                let ts: Vec<f64> = (0..=SCAN)
                    .map(|j| t0 + (t1 - t0) * j as f64 / SCAN as f64)
                    .collect();
                let ds: Vec<f64> = ts.iter().map(|&t| dist(t, p)).collect();
                let mut want = ds[0].min(ds[SCAN]);
                for j in 1..SCAN {
                    if ds[j] <= ds[j - 1] && ds[j] <= ds[j + 1] {
                        want = want
                            .min(ds[j])
                            .min(dist(refine_in_range(&e, p, ts[j], t0, t1), p));
                    }
                }
                assert!(
                    got <= want + 1e-9,
                    "arc ({t0}, {t1}) point {p:?}: candidates {got}, nearest {want}"
                );
                checked += 1;
            }
        }
        assert_eq!(checked, 1000);
    }

    #[test]
    fn box_classify_inside_outside_on() {
        // Box 20³ centred at origin (each half-extent 10).
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box"));
        assert_eq!(
            classify_point(&m, b, Point3::ZERO, 1e-6),
            PointClass::Inside
        );
        assert_eq!(
            classify_point(&m, b, Point3::new(50.0, 0.0, 0.0), 1e-6),
            PointClass::Outside
        );
        // A point exactly on the +Z face.
        assert_eq!(
            classify_point(&m, b, Point3::new(0.0, 0.0, 10.0), 1e-5),
            PointClass::On
        );
        // nearest: a point above the top is nearest the +Z face at distance 5.
        let (_, sp, d) = nearest_on_solid(&m, b, Point3::new(0.0, 0.0, 15.0)).expect("nearest");
        assert!((d - 5.0).abs() < 1e-6, "distance {d} != 5");
        assert!((sp.z - 10.0).abs() < 1e-6, "nearest on top face z=10");
    }

    #[test]
    fn cylinder_and_sphere_classify() {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::Z, 10.0, 30.0)
            .expect("cyl"));
        assert_eq!(
            classify_point(&m, c, Point3::new(0.0, 0.0, 15.0), 1e-6),
            PointClass::Inside
        );
        assert_eq!(
            classify_point(&m, c, Point3::new(20.0, 0.0, 15.0), 1e-6),
            PointClass::Outside
        );

        let mut m2 = BRepModel::new();
        let s = sid(TopologyBuilder::new(&mut m2)
            .create_sphere_3d(Point3::ZERO, 12.0)
            .expect("sphere"));
        assert_eq!(
            classify_point(&m2, s, Point3::ZERO, 1e-6),
            PointClass::Inside
        );
        assert_eq!(
            classify_point(&m2, s, Point3::new(0.0, 0.0, 12.0), 1e-5),
            PointClass::On
        );
        assert_eq!(
            classify_point(&m2, s, Point3::new(0.0, 0.0, 20.0), 1e-6),
            PointClass::Outside
        );
    }

    #[test]
    fn point_in_through_hole_is_outside_the_solid() {
        // A plate with a Ø20 through-bore. A point on the bore AXIS is inside
        // the HOLE, i.e. OUTSIDE the material — the soundness check: the query
        // sees the hole as genuinely not part of the solid.
        let mut m = BRepModel::new();
        let plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(50.0, 50.0, 16.0)
            .expect("plate"));
        let bore = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 10.0, 80.0)
            .expect("bore"));
        let part = boolean_operation(
            &mut m,
            plate,
            bore,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("bore");
        // On the bore axis, mid-plate → inside the hole → OUTSIDE the solid.
        assert_eq!(
            classify_point(&m, part, Point3::ZERO, 1e-6),
            PointClass::Outside,
            "a point in the through-hole is outside the material"
        );
        // In the material (between bore wall r=10 and plate edge) → Inside.
        assert_eq!(
            classify_point(&m, part, Point3::new(20.0, 0.0, 0.0), 1e-6),
            PointClass::Inside,
            "a point in the plate material is inside"
        );
    }

    /// REGRESSION (found by the independent `boolean_sdf_oracle` falsifier,
    /// `tests/boolean_sdf_oracle.rs`): a bare, translated, radius-6 cylinder
    /// with NO boolean involved — `classify_point` alone misclassified two
    /// off-axis points near its top rim, in BOTH directions (a false
    /// `Inside` and a false `Outside`).
    ///
    /// Cylinder: created at base `(0,0,-15)`, axis `+Z`, radius 6, height 30
    /// (so local `v = z + 15`, height range `v ∈ [0, 30]`), then translated
    /// by `(8,0,0)` — axis line is `x=8, y=0`, spanning `z ∈ [-15, 15]`.
    ///
    /// Point `(-4, -6, -9)`: radial distance from the axis line is
    /// `sqrt((-4-8)^2 + (-6-0)^2) = sqrt(144+36) = sqrt(180) = 6*sqrt(5)
    /// ≈ 13.416`, which exceeds the radius (6) on its own — genuinely
    /// `Outside`, independent of height, since `z=-9` is comfortably inside
    /// `[-15, 15]` anyway.
    ///
    /// ROOT CAUSE: `classify_point`'s ray-parity (`raycast_all` with the
    /// fixed `PARITY_DIR`) casts a ray from this point and must cross the
    /// solid boundary an EVEN number of times. The real crossings are: (1)
    /// the lateral wall at `t≈12.10` (entering, valid — local `v≈15.48`,
    /// inside `[0,30]`) and (2) the top cap disk at `t≈30.64` (exiting,
    /// valid). That is 2 — correctly even/`Outside`. But the SAME ray also
    /// solves a second root on the lateral surface's quadratic at
    /// `t≈30.78`, landing at local `v≈30.11` — just PAST the real top rim
    /// (`v=30`). `Cylinder::closest_point` (designed for NEAREST-POINT
    /// projection, where clamping to the finite height is correct) clamped
    /// that `v` back down to exactly `30.0` — precisely on the trimmed
    /// face's own UV-rectangle boundary — and the winding-number trim test
    /// accepted it as a genuine hit due to floating-point noise at that
    /// boundary. That fabricated a 3rd crossing (odd, wrongly `Inside`).
    /// `(8, -2, 9)` shows the same defect producing the opposite flip (a
    /// spurious accepted hit turning a true 1-crossing `Inside` into an
    /// even 2-crossing `Outside`) — both were reproduced directly against
    /// `raycast_all`'s returned hit list before this fix, one extra
    /// `RayHit` on face `Cylinder` at local `v` just over 30 in each case.
    ///
    /// Fix: `Surface::exact_uv` (new trait method) gives the raycast path
    /// the TRUE, unclamped `(u, v)` of a point already known to lie exactly
    /// on the analytic surface, instead of reusing `closest_point`'s
    /// nearest-projection clamp — so a lateral-surface root past the real
    /// rim is correctly reported as out-of-trim-range and rejected.
    #[test]
    fn translated_cylinder_point_beyond_rim_classifies_correctly() {
        let mut m = BRepModel::new();
        let cyl = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -15.0), Vector3::Z, 6.0, 30.0)
            .expect("cylinder"));
        transform_solid(
            &mut m,
            cyl,
            Matrix4::translation(8.0, 0.0, 0.0),
            TransformOptions::default(),
        )
        .expect("translate cylinder off-axis");

        assert_eq!(
            classify_point(&m, cyl, Point3::new(-4.0, -6.0, -9.0), 1e-6),
            PointClass::Outside,
            "radial distance from axis is 6*sqrt(5) ~= 13.416 > radius 6 -> genuinely outside"
        );
        assert_eq!(
            classify_point(&m, cyl, Point3::new(8.0, -2.0, 9.0), 1e-6),
            PointClass::Inside,
            "radial distance from axis is 2 < radius 6, z=9 in [-15,15] -> genuinely inside"
        );
    }
}

#[cfg(test)]
mod undetermined_tests {
    //! A7 (kernel round 2): where no side can be decided, the answer is
    //! `Undetermined` -- never a ray-parity guess.
    use super::*;
    use crate::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    #[test]
    fn a_point_with_no_reachable_boundary_is_undetermined_not_outside() {
        // No solid 7 exists: there is no boundary to read a side from. Ray
        // parity counted zero crossings and answered `Outside`.
        let model = BRepModel::new();
        assert_eq!(
            classify_point(&model, 7, Point3::new(1.0, 2.0, 3.0), 1e-6),
            PointClass::Undetermined
        );
    }

    /// Box 20^3 (centred at the origin) UNION a sphere r 6 centred on its
    /// (10, 10, 10) corner: the box plus 7/8 of the sphere. The sphere face is
    /// the sphere less the octant inside the box, bounded by three quarter
    /// great circles (sdf sweep 2026-12-07, query defect Q1).
    fn box_with_corner_sphere(m: &mut BRepModel) -> SolidId {
        let b = sid(TopologyBuilder::new(m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box"));
        let s = sid(TopologyBuilder::new(m)
            .create_sphere_3d(Point3::new(10.0, 10.0, 10.0), 6.0)
            .expect("sphere"));
        boolean_operation(m, b, s, BooleanOp::Union, BooleanOptions::default())
            .expect("box ∪ corner sphere")
    }

    /// A point deep inside the box read OUTSIDE: its nearest point on the
    /// sphere surface lies in the octant the union removed, and the sphere
    /// face's trim admitted it (sdf sweep, Q1).
    ///
    /// Mutation: let the sphere face admit its removed octant again -> RED.
    #[test]
    fn a_point_inside_a_box_with_a_corner_sphere_reads_inside() {
        let mut m = BRepModel::new();
        let u = box_with_corner_sphere(&mut m);
        for (p, want) in [
            (Point3::new(2.2, 2.2, 2.2), PointClass::Inside),
            (Point3::new(6.0, 6.0, 6.0), PointClass::Inside),
            (Point3::new(13.0, 13.0, 13.0), PointClass::Inside),
            (Point3::new(15.0, 15.0, 15.0), PointClass::Outside),
            (Point3::new(0.0, 0.0, 25.0), PointClass::Outside),
        ] {
            assert_eq!(classify_point(&m, u, p, 1e-6), want, "at {p:?}");
        }
    }

    /// A cylinder r 4, length 40, tilted 30 degrees from z (base
    /// (0, -10, -17.32), axis (0, 0.5, 0.866)). The point (-3.69, 11.07,
    /// 22.15) lies 4.7 PAST its top cap, radially within r: outside (sdf
    /// sweep 2026-12-07, Q3).
    #[test]
    fn a_point_past_the_cap_of_a_tilted_cylinder_reads_outside() {
        use crate::math::Vector3;
        let mut m = BRepModel::new();
        let axis = Vector3::new(0.0, 0.5, 3f64.sqrt() / 2.0);
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, -10.0, -17.320508), axis, 4.0, 40.0)
            .expect("tilted cylinder"));
        // The sweep printed the point to 2 decimals: probe a block around it,
        // every point of which is over 4 past the cap.
        for i in -4..=4 {
            for j in -4..=4 {
                for k in -4..=4 {
                    let p = Point3::new(
                        -3.69 + 0.004 * i as f64,
                        11.07 + 0.004 * j as f64,
                        22.15 + 0.004 * k as f64,
                    );
                    let got = classify_point(&m, c, p, 1e-6);
                    if got != PointClass::Outside {
                        let nb = nearest_boundary(&m, c, p);
                        panic!(
                            "{p:?} read {got:?}; nearest {:?}",
                            nb.map(|b| (b.face, b.feature, b.point, b.distance))
                        );
                    }
                }
            }
        }
        // The sweep's exact configuration: the box built first in the same
        // model, the cylinder's axis as given, and the exact grid point.
        let mut m2 = BRepModel::new();
        let _box = sid(TopologyBuilder::new(&mut m2)
            .create_box_3d(40.0, 40.0, 10.0)
            .expect("box"));
        let c2 = sid(TopologyBuilder::new(&mut m2)
            .create_cylinder_3d(
                Point3::new(0.0, -10.0, -17.32),
                Vector3::new(0.0, 0.5, 0.866025).normalize().expect("axis"),
                4.0,
                40.0,
            )
            .expect("tilted cylinder"));
        let q = Point3::new(-3.6887, 11.0660, 22.1501);
        let got = classify_point(&m2, c2, q, 1e-4);
        let nb = nearest_boundary(&m2, c2, q);
        assert_eq!(
            got,
            PointClass::Outside,
            "nearest {:?}",
            nb.map(|b| (b.face, b.feature, b.point, b.distance))
        );
        // Controls: on the axis just inside the top cap, and just past it.
        let top = Point3::new(0.0, -10.0, -17.320508) + axis * 40.0;
        assert_eq!(
            classify_point(&m, c, top - axis * 1.0, 1e-6),
            PointClass::Inside
        );
        assert_eq!(
            classify_point(&m, c, top + axis * 1.0, 1e-6),
            PointClass::Outside
        );
    }

    /// Cylinder r 10 along x UNION cylinder r 5 along y, axes crossing at the
    /// origin (the smaller fully pierces the larger). The point
    /// (-9.1667, 30.5556, -10.8333) is outside both, so outside the union
    /// (sdf sweep 2026-12-07, Q2).
    #[test]
    fn a_point_outside_both_unequal_crossing_cylinders_reads_outside_their_union() {
        use crate::math::Vector3;
        let mut m = BRepModel::new();
        let a = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(-40.0, 0.0, 0.0), Vector3::X, 10.0, 80.0)
            .expect("A"));
        let b = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, -40.0, 0.0), Vector3::Y, 5.0, 80.0)
            .expect("B"));
        let u = boolean_operation(&mut m, a, b, BooleanOp::Union, BooleanOptions::default())
            .expect("union");
        let p = Point3::new(-9.1667, 30.5556, -10.8333);
        let nb = nearest_boundary(&m, u, p);
        let detail = nb.map(|b| {
            let kind = m
                .faces
                .get(b.face)
                .and_then(|f| m.surfaces.get(f.surface_id))
                .map(|s| format!("{:?}", s.surface_type()));
            (b.face, kind, b.feature, b.point, b.distance)
        });
        assert_eq!(
            classify_point(&m, u, p, 1e-4),
            PointClass::Outside,
            "nearest {detail:?}"
        );
    }
}
