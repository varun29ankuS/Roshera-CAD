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
use crate::operations::boolean_general::domain::{Domain, Where};
use crate::operations::boolean_general::face_domain::face_domain;
use crate::operations::boolean_general::swept::EXACT;
use crate::operations::boolean_general::tol;
use crate::primitives::curve::Curve;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::VariableRadiusFillet;
use crate::primitives::shell::ShellId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{GeneralNurbsSurface, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::queries::raycast::{raycast_faces_in, FaceTrimCache};
use crate::tessellation::surface::FaceMembership;
use rayon::prelude::*;
use std::sync::OnceLock;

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
    /// The apex of a cone face that holds its apex inside it (no vertex
    /// there: the apex cone primitive's lateral face, bounded by its rim
    /// alone). The surface is singular there, so the face point carries no
    /// normal of its own; its pseudonormal is the face's normals summed
    /// round the apex ([`cone_apex_normal`]).
    ConeApex,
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
/// is `FaceMembership::new(face, model).contains(u, v)`), the same edge pass,
/// except that a face on a plane, cylinder, cone, sphere or torus is asked by
/// its loops' own curves, and where any other face's foot lies within reach
/// of a curved trim's chord the trim itself decides
/// ([`IndexedFace::holds`]).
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
    edges: Vec<IndexedEdge>,
}

/// A boundary edge of a [`BoundaryIndex`], the first face that walks it, and
/// a ball its curve does not leave ([`curve_ball`]).
struct IndexedEdge {
    id: EdgeId,
    face: FaceId,
    ball: Option<(Point3, f64)>,
}

/// A point and a radius the edge's curve stays within, where its kind gives
/// them outright: a line's middle, a circle's centre.
fn curve_ball(model: &BRepModel, eid: EdgeId) -> Option<(Point3, f64)> {
    use crate::primitives::curve::{Arc, Circle, Line};
    let edge = model.edges.get(eid)?;
    let curve = model.curves.get(edge.curve_id)?;
    let any = curve.as_any();
    if let Some(c) = any.downcast_ref::<Circle>() {
        Some((c.center(), c.radius()))
    } else if let Some(a) = any.downcast_ref::<Arc>() {
        Some((a.center, a.radius))
    } else if any.is::<Line>() {
        let a = curve.point_at(edge.param_range.start).ok()?;
        let b = curve.point_at(edge.param_range.end).ok()?;
        Some((a + (b - a) * 0.5, 0.5 * a.distance(&b)))
    } else {
        None
    }
}

/// One face of a [`BoundaryIndex`]: its surface and its prepared trim
/// membership.
struct IndexedFace<'m> {
    id: FaceId,
    surface: &'m dyn Surface,
    membership: FaceMembership<'m>,
    /// The face's loops as the curves they are ([`face_domain`]), read the
    /// first time a point's foot is judged on it; `None` for a freeform
    /// surface, or loops that reader refuses.
    domain: OnceLock<Option<Domain<'m>>>,
    /// Boxes a spline surface lies in, by its control points; none on any other.
    boxes: Vec<[Point3; 2]>,
}

/// The boxes round the control points of stretches of a spline surface along its longer
/// way, which hold it; none where a weight of it is not positive, or it is no spline.
fn spline_boxes(surface: &dyn Surface) -> Vec<[Point3; 2]> {
    const MOST: usize = 32;
    // A rolled round is a spline as well.
    let any = surface.as_any();
    let plain = any.downcast_ref::<GeneralNurbsSurface>().map(|s| &s.nurbs);
    let round = || any.downcast_ref::<VariableRadiusFillet>().map(|s| &s.nurbs);
    let Some(spline) = plain.or_else(round) else {
        return Vec::new();
    };
    let weights = &spline.weights;
    if !weights.iter().flatten().all(|w| *w > 0.0) {
        return Vec::new();
    }
    let rows = spline.control_points.len();
    let columns = spline.control_points.first().map_or(0, Vec::len);
    let by_rows = rows >= columns;
    let (many, degree) = if by_rows {
        (rows, spline.degree_u)
    } else {
        (columns, spline.degree_v)
    };
    let spans = many.saturating_sub(degree);
    if spans == 0 {
        return Vec::new();
    }
    // The part of the surface over a span is held by `degree + 1` points from it on.
    let long = spans.div_ceil(MOST);
    (0..spans)
        .step_by(long)
        .map(|from| {
            let held = from..=((from + long).min(spans) - 1 + degree);
            let mut low = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
            let mut high = -low;
            let mut take = |q: &Point3| {
                low = Point3::new(low.x.min(q.x), low.y.min(q.y), low.z.min(q.z));
                high = Point3::new(high.x.max(q.x), high.y.max(q.y), high.z.max(q.z));
            };
            if by_rows {
                spline.control_points[held]
                    .iter()
                    .flatten()
                    .for_each(&mut take);
            } else {
                let rows = spline.control_points.iter();
                rows.flat_map(|row| &row[held.clone()]).for_each(&mut take);
            }
            [low, high]
        })
        .collect()
}

impl<'m> IndexedFace<'m> {
    /// No point of the surface is nearer to `p` than this, seen from [`Self::boxes`].
    fn no_nearer(&self, p: Point3) -> Option<f64> {
        let off = |low: f64, high: f64, x: f64| (low - x).max(x - high).max(0.0);
        let to = |[low, high]: &[Point3; 2]| {
            let (x, y, z) = (
                off(low.x, high.x, p.x),
                off(low.y, high.y, p.y),
                off(low.z, high.z, p.z),
            );
            (x * x + y * y + z * z).sqrt()
        };
        self.boxes.iter().map(to).reduce(f64::min)
    }

    /// Whether `foot`, the face's surface at `(u, v)`, is on the face.
    ///
    /// The loops themselves say, where the surface is a plane, cylinder,
    /// cone, sphere or torus: the prepared membership reads them as chords,
    /// and lost whole faces by it -- a face with a hole a micrometre across,
    /// a sphere's patch that runs round its pole, a wall between two holes
    /// that touch -- so that the next nearest face, millimetres away,
    /// answered for the point. Within an edge's own tolerance of the edge,
    /// and on every other surface, the membership answers.
    fn holds(&self, model: &'m BRepModel, u: f64, v: f64, foot: Point3) -> bool {
        let domain = self.domain.get_or_init(|| face_domain(model, self.id).ok());
        match domain.as_ref().map(|d| d.locate(foot)) {
            Some(Where::Inside(_)) => true,
            Some(Where::Outside) => false,
            Some(Where::Boundary) | None => {
                if self.membership.near_a_trim_chord(u, v) {
                    self.membership.contains_exact(u, v)
                } else {
                    self.membership.contains(u, v)
                }
            }
        }
    }
}

impl<'m> BoundaryIndex<'m> {
    /// Index the faces and boundary edges of `shells`.
    pub fn over_shells(model: &'m BRepModel, shells: &[ShellId]) -> Self {
        let face_ids: Vec<FaceId> = shells
            .iter()
            .filter_map(|&shell_id| model.shells.get(shell_id))
            .flat_map(|shell| shell.faces.iter().copied())
            .collect();
        Self::over_faces(model, &face_ids)
    }

    /// Index the given faces and their boundary edges (in the order given).
    pub fn over_faces(model: &'m BRepModel, face_ids: &[FaceId]) -> Self {
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        let mut seen_edges = std::collections::HashSet::new();
        {
            for &face_id in face_ids {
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
                                edges.push(IndexedEdge {
                                    id: eid,
                                    face: face_id,
                                    ball: curve_ball(model, eid),
                                });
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
                    domain: OnceLock::new(),
                    boxes: spline_boxes(surface),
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

    /// The prepared trim membership of an indexed face (built when the index
    /// was), so callers asking more of the face need not build it again.
    pub(crate) fn membership(&self, face: FaceId) -> Option<&FaceMembership<'m>> {
        self.faces
            .iter()
            .find(|f| f.id == face)
            .map(|f| &f.membership)
    }

    /// The closest boundary point to `p`, with the feature it lies on.
    /// `None` when no face or edge of the index yields a point. A face foot
    /// within reach of a trim chord is judged by the trim exactly, and only
    /// when it could be the nearest point; elsewhere the chord polygons
    /// answer, which agree with the trim there.
    pub fn nearest(&self, p: Point3) -> Option<NearestBoundary> {
        self.nearest_with(p, false)
    }

    /// [`Self::nearest`] with each face's foot judged on or off the face by
    /// its trim exactly ([`FaceMembership::contains_exact`]) rather than by
    /// the 20-chord loop polygons: a foot just inside a curved trim (between
    /// a chord and its arc) is a face point, one just outside it is not. A
    /// distance query needs this: through the chords a point beside a disc's
    /// rim measured to the rim edge, or to a face point off the material.
    pub fn nearest_exact(&self, p: Point3) -> Option<NearestBoundary> {
        self.nearest_with(p, true)
    }

    fn nearest_with(&self, p: Point3, exact: bool) -> Option<NearestBoundary> {
        let model = self.model;
        let tol = model.tolerance();
        let mut best: Option<NearestBoundary> = None;
        // Every face foot, `(face, u, v)`: judged on its face or off it at the
        // end of this function, nearest first.
        let mut feet: Vec<(usize, f64, f64)> = Vec::new();
        // The spline faces, whose feet take a search, and how near each could be: searched
        // only when nothing nearer than that is met.
        let mut later: Vec<(f64, usize)> = Vec::new();
        // The nearest point that is not a face foot (a held cone apex, an
        // edge, a vertex), kept apart for that judgement.
        let mut other: Option<NearestBoundary> = None;

        for (index, face) in self.faces.iter().enumerate() {
            if let Some(least) = (!exact).then(|| face.no_nearer(p)).flatten() {
                later.push((least, index));
                continue;
            }
            let (u, v) = match face.surface.closest_point(&p, model.tolerance()) {
                Ok(uv) => uv,
                Err(_) => continue,
            };
            // The foot on a cone is its apex (`p` lies beyond it, in the
            // apex's normal cone). A face that holds its apex has it as a
            // face point, but the trim test at the apex row `v = 0` (every
            // `u` the same point, on the edge of the parameter domain) said
            // no, the face point was dropped and the rim's pseudonormal
            // decided: two points beyond an apex cone's tip read Inside
            // (`tests/cone_point_classification.rs`).
            if let Some(apex) = held_cone_apex(face, v, model) {
                let d = (p - apex).magnitude();
                let at_apex = NearestBoundary {
                    face: face.id,
                    point: apex,
                    distance: d,
                    feature: NearestFeature::ConeApex,
                };
                keep_nearer(&mut other, at_apex);
                if best.map(|b| d < b.distance).unwrap_or(true) {
                    best = Some(at_apex);
                }
                continue;
            }
            // Judged on or off the face at the end, and only if it could be
            // the nearest point: a plate's face with hundreds of holes takes
            // longer to ask than every other foot to find.
            if !exact {
                feet.push((index, u, v));
                continue;
            }
            if !face.membership.contains_exact(u, v) {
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
            if clamped(face, p, sp, model) {
                continue;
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
        for &IndexedEdge {
            id: eid,
            face: face_id,
            ball,
        } in &self.edges
        {
            // An edge whose curve stays farther off than the points found so
            // far gives no nearer one (a little is left for the rounding of
            // the ball).
            if let (Some((c, r)), Some(o), Some(b)) = (ball, other, best) {
                let off = p.distance(&c);
                if off - r > o.distance.max(b.distance) + 1e-12 * (1.0 + off + r) {
                    continue;
                }
            }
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
                let nearer = best.map(|b| d < b.distance).unwrap_or(true);
                if nearer || other.map_or(true, |o| d < o.distance) {
                    // Where the edge's end is as near to rounding, it is the
                    // nearest point. From a point on a hole's axis past the
                    // plate the whole rim is as near, and where the next hole
                    // touches it the foot on that one's rim falls a hair
                    // short of the corner the two share: that rim's own two
                    // faces put the point inside the plate, the corner's put
                    // it outside.
                    let as_near = |end: f64| {
                        t == end
                            || curve
                                .point_at(end)
                                .is_ok_and(|e| tol::within(p.distance(&e) - d, 0.0, p))
                    };
                    let (feature, t) = if as_near(edge.param_range.start) {
                        (
                            NearestFeature::Vertex(edge.start_vertex),
                            edge.param_range.start,
                        )
                    } else if as_near(edge.param_range.end) {
                        (
                            NearestFeature::Vertex(edge.end_vertex),
                            edge.param_range.end,
                        )
                    } else {
                        (NearestFeature::Edge(eid), t)
                    };
                    let cp = curve.point_at(t).unwrap_or(cp);
                    let at_edge = NearestBoundary {
                        face: face_id,
                        point: cp,
                        distance: d,
                        feature,
                    };
                    keep_nearer(&mut other, at_edge);
                    if nearer {
                        best = Some(at_edge);
                    }
                }
            }
        }

        if exact {
            return match (best, other) {
                (Some(b), Some(o)) if self.is_boundary_foot(p, &b, &o) => Some(o),
                _ => best,
            };
        }
        // A foot within reach of a trim chord is on the face or off it by
        // the trim itself ([`FaceMembership::contains_exact`]), not by the
        // 20-chord loop polygons: between a chord and its arc the polygons
        // answer wrong, both ways. Read through the chords alone, a foot just
        // inside a curved trim was dropped and the trim edge taken as the
        // nearest point; on the thin lens two crossing cylinders a hair apart
        // cut (the suite's crossing-near-tangent-1f49ac52, 0.28 mm thick),
        // the edge's pseudonormal then put 7 of 20 000 points outside the
        // lens inside it (`tests/boolean_general_honesty.rs`). A foot just
        // past the trim, taken as a face point, reads its surface's side
        // where the other face decides.
        //
        // On the five surfaces with a closed form the loops are read as the
        // curves they are, wherever the foot is ([`IndexedFace::holds`]).
        //
        // The nearest boundary point is the nearest foot on its face by the
        // trims, or the nearest edge point (or held apex) if that is nearer.
        // So the feet no farther than that point, to rounding (a seam that
        // runs along the line where two holes touch is as near a point on the
        // second one's axis as its own wall), are judged nearest first, the
        // trims asked only of a foot near a chord (elsewhere the polygons
        // are right), until one is on its face.
        let bound = other.map_or(f64::INFINITY, |o| o.distance);
        let ranked = |(index, u, v): (usize, f64, f64)| {
            let face = self.faces.get(index)?;
            let sp = face.surface.point_at(u, v).ok()?;
            let d = (p - sp).magnitude();
            let near = d <= bound || tol::within(d - bound, self.tie(), p);
            near.then_some((d, index, u, v, sp))
        };
        // The nearest last.
        let mut feet: Vec<(f64, usize, f64, f64, Point3)> =
            feet.into_iter().rev().filter_map(&ranked).collect();
        feet.sort_by(|a, b| b.0.total_cmp(&a.0));
        later.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut met: Option<NearestBoundary> = None;
        loop {
            let nearest = feet.last().map_or(f64::INFINITY, |f| f.0);
            if let Some((least, index)) = later.pop_if(|(least, _)| *least <= nearest) {
                let limit = met.map_or(bound, |m| m.distance.min(bound));
                if least > limit && !tol::within(least - limit, self.tie(), p) {
                    continue;
                }
                let foot = self.faces.get(index).and_then(|face| {
                    let at = face.surface.closest_point(&p, tol).ok()?;
                    ranked((index, at.0, at.1))
                });
                if let Some(foot) = foot {
                    let after = feet.partition_point(|f| f.0 > foot.0);
                    feet.insert(after, foot);
                }
                continue;
            }
            let Some((d, index, u, v, sp)) = feet.pop() else {
                break;
            };
            let Some(face) = self.faces.get(index) else {
                continue;
            };
            // Past the nearest foot, only another face as near is of
            // interest: as near to rounding. A sliver 1.5e-7 mm thick has two
            // faces, and only the nearer of them has the point beside it.
            if met.is_some_and(|m| !tol::within(d - m.distance, self.tie(), p)) {
                continue;
            }
            if !face.holds(model, u, v, sp) || clamped(face, p, sp, model) {
                continue;
            }
            let foot = NearestBoundary {
                face: face.id,
                point: sp,
                distance: d,
                feature: NearestFeature::Face,
            };
            match met {
                Some(m) => {
                    if self.bounds_before(p, &foot, &m) {
                        met = Some(foot);
                    }
                }
                None => {
                    if let Some(o) = other.filter(|o| self.is_boundary_foot(p, &foot, o)) {
                        return Some(o);
                    }
                    met = Some(foot);
                }
            }
        }
        met.or(other)
    }

    /// How far past the nearest foot another is as near.
    fn tie(&self) -> f64 {
        EXACT
    }

    /// Of two faces as near to `p`, whether that of `a` bounds the space `p`
    /// is in and that of `b` lies behind it: read where the two touch, at the
    /// one's foot if the other has it too. The feet themselves need not be
    /// one point: from a point on a hole's own axis its whole wall is as near,
    /// and its foot is anywhere on it, while the wall of the hole beside it
    /// has its foot where the two touch. Two faces that touch at neither foot
    /// are each nearest in their own right, and either says the side.
    fn bounds_before(&self, p: Point3, a: &NearestBoundary, b: &NearestBoundary) -> bool {
        let at = if (a.point - b.point).magnitude() <= self.model.tolerance().distance() {
            Some((*a, *b))
        } else if self.reaches(a.face, b.point) {
            Some((
                NearestBoundary {
                    point: b.point,
                    ..*a
                },
                *b,
            ))
        } else if self.reaches(b.face, a.point) {
            Some((
                *a,
                NearestBoundary {
                    point: a.point,
                    ..*b
                },
            ))
        } else {
            None
        };
        at.is_some_and(|(a, b)| self.bend_towards(p, &a) > self.bend_towards(p, &b))
    }

    /// Whether face `id` holds the point `q`.
    fn reaches(&self, id: FaceId, q: Point3) -> bool {
        self.faces.iter().find(|f| f.id == id).is_some_and(|f| {
            f.surface
                .closest_point(&q, self.model.tolerance())
                .ok()
                .and_then(|(u, v)| Some((u, v, f.surface.point_at(u, v).ok()?)))
                .is_some_and(|(u, v, sp)| {
                    tol::within(sp.distance(&q), self.tie(), q) && f.holds(self.model, u, v, sp)
                })
        })
    }

    /// How much the face of `foot` bends towards `p` where it is nearest to
    /// it: the sum of its principal curvatures about the way to `p`. Where
    /// two faces touch (the walls of two holes along one line), the point of
    /// contact is on both, as near on the one as on the other, and they face
    /// opposite ways; the one that bends towards `p` more lies on `p`'s side
    /// of the other all round the contact, and bounds the space `p` is in. A
    /// point near the axis of the second of two touching holes read as inside
    /// the plate from the first one's wall.
    fn bend_towards(&self, p: Point3, foot: &NearestBoundary) -> f64 {
        self.faces
            .iter()
            .find(|f| f.id == foot.face)
            .and_then(|f| {
                let (u, v) = f
                    .surface
                    .closest_point(&foot.point, self.model.tolerance())
                    .ok()?;
                let at = f.surface.evaluate_full(u, v).ok()?;
                Some((at.k1 + at.k2) * at.normal.dot(&(p - foot.point)).signum())
            })
            .filter(|bend| bend.is_finite())
            .unwrap_or(f64::NEG_INFINITY)
    }

    /// Whether the face foot `foot` for `p` is really the edge or corner
    /// point `other`. A surface's nearest point inside its limits has `p`
    /// straight off it, along the normal; where `p` stands off to one side
    /// the search stopped at a limit, and the point it stopped at belongs to
    /// the edge or corner found at the same place. The two tie to the last
    /// bit, and the face's normal alone does not tell the side there: a point
    /// beyond a corner of a spline-sided prism read as inside it. This asks
    /// nothing of the surface but its normal, where [`clamped`] needs a
    /// projection without limits, which only some surfaces have.
    fn is_boundary_foot(&self, p: Point3, foot: &NearestBoundary, other: &NearestBoundary) -> bool {
        let tol = self.model.tolerance();
        if foot.feature != NearestFeature::Face
            || (other.point - foot.point).magnitude() > tol.distance()
        {
            return false;
        }
        let normal = self.faces.iter().find(|f| f.id == foot.face).and_then(|f| {
            let (u, v) = f.surface.closest_point(&foot.point, tol).ok()?;
            f.surface.normal_at(u, v).ok()?.normalize().ok()
        });
        normal.is_some_and(|n| {
            let off = p - foot.point;
            (off - n * off.dot(&n)).magnitude() > tol.distance()
        })
    }
}

/// `b` in `slot` where it is nearer than what `slot` holds.
fn keep_nearer(slot: &mut Option<NearestBoundary>, b: NearestBoundary) {
    if slot.map_or(true, |o| b.distance < o.distance) {
        *slot = Some(b);
    }
}

/// Whether `face`'s foot `sp` for `p` is its surface's projection CLAMPED to
/// the surface's parameter limits (see the face pass of
/// [`BoundaryIndex::nearest`]): `exact_uv`, the same projection without the
/// clamp, gives another point.
fn clamped(face: &IndexedFace<'_>, p: Point3, sp: Point3, model: &BRepModel) -> bool {
    face.surface
        .exact_uv(&p)
        .and_then(|(eu, ev)| face.surface.point_at(eu, ev))
        .is_ok_and(|unclamped| (unclamped - sp).magnitude() > model.tolerance().distance())
}

/// The `u` values a cone face is read at round its apex: eight directions,
/// off the seam at `u = 0`.
fn apex_ring() -> impl Iterator<Item = f64> {
    (0..8).map(|k| 0.1 + k as f64 * std::f64::consts::FRAC_PI_4)
}

/// The apex of `face`'s cone when its `closest_point` (at height `v`) is
/// that apex -- the foot floored at `v = 0` -- and the face holds the apex inside
/// it: every direction round the apex, a model tolerance up the surface, is
/// in the face. `None` for any other surface or foot, and for a face whose
/// boundary reaches the apex (a cone cut through its apex: there the apex is
/// a vertex, which the edge pass finds).
fn held_cone_apex(face: &IndexedFace<'_>, v: f64, model: &BRepModel) -> Option<Point3> {
    let cone = face
        .surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Cone>()?;
    if v > 0.0 {
        return None;
    }
    let up = model.tolerance().distance();
    apex_ring()
        .all(|ru| face.membership.contains(ru, up))
        .then_some(cone.apex)
}

/// The outward pseudonormal of `face` at its cone's apex: its outward
/// normals summed round the apex. A cone's normal is constant along each
/// ruling, so the sum over evenly spaced rulings is along the axis, away
/// from the material: every point whose nearest boundary point is the apex
/// lies in the apex's normal cone, on the side of that axis direction
/// exactly when it is outside.
fn cone_apex_normal(model: &BRepModel, face_id: FaceId) -> Option<Vector3> {
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Cone>()?;
    let mut n = Vector3::ZERO;
    for u in apex_ring() {
        n = n + surface.normal_at(u, 1.0).ok()? * face.orientation.sign();
    }
    n.normalize().ok()
}

/// The angle-weighted share of a cone face in the pseudonormal at vertex
/// `vid` when that vertex is the cone's apex and the face meets it in a
/// wedge between two of its edges (a cone cut through its apex): the
/// face's outward normal integrated over the wedge, `∫ n(u) sin a du`.
///
/// The surface is singular at the apex, so the face has no one normal
/// there; read at whatever `u` its `closest_point` gave the apex (`u = 0`),
/// the face counted as the plane tangent along one arbitrary ruling, and
/// points below the apex of a half cone read Inside (6 of 2742 grid points,
/// `a_cone_cut_through_its_apex_by_a_plane`). Cut into thin planar fans
/// from the apex, the wedge's facets meet the apex at corner angles
/// `sin a du` (the rulings' directions are `sin a` from the axis), each with
/// its ruling's normal: this sum is their angle-weighted pseudonormal's
/// limit. The wedge is the side of the two rulings the face holds, read
/// from its trim just off the apex.
///
/// `None` (the caller keeps the plain face normal) for any other face or
/// vertex, and where the wedge cannot be read.
fn cone_apex_corner_normal(
    model: &BRepModel,
    face_id: FaceId,
    vid: VertexId,
    uses: &[(EdgeId, bool)],
) -> Option<Vector3> {
    const STEPS: usize = 64;
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    let cone = surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Cone>()?;
    let vertex = model.vertices.get(vid)?;
    let at = vertex.point();
    let tol = model.tolerance();
    if (at - cone.apex).magnitude() > tol.distance() || uses.len() != 2 {
        return None;
    }
    // Where each edge leaves the apex: its ruling's `u`, and a height just
    // up it.
    let leaving = |eid: EdgeId| -> Option<(f64, f64)> {
        let ed = model.edges.get(eid)?;
        let curve = model.curves.get(ed.curve_id)?;
        let (t0, t1) = (ed.param_range.start, ed.param_range.end);
        let t = if ed.start_vertex == vid {
            t0 + 1e-3 * (t1 - t0)
        } else {
            t1 - 1e-3 * (t1 - t0)
        };
        let p = curve.point_at(t).ok()?;
        surface.closest_point(&p, tol).ok()
    };
    let (ua, va) = leaving(uses[0].0)?;
    let (ub, vb) = leaving(uses[1].0)?;
    let two_pi = std::f64::consts::TAU;
    let span = (ub - ua).rem_euclid(two_pi);
    if !(span > 0.0 && span < two_pi) {
        return None;
    }
    // The face holds the wedge from `ua` round to `ub`, or the other one.
    let membership = crate::tessellation::surface::FaceMembership::new(face, model);
    let up = 0.5 * va.min(vb);
    if !(up > 0.0) {
        return None;
    }
    let (holds_ab, holds_ba) = (
        membership.contains((ua + 0.5 * span).rem_euclid(two_pi), up),
        membership.contains((ub + 0.5 * (two_pi - span)).rem_euclid(two_pi), up),
    );
    let (start, sweep) = match (holds_ab, holds_ba) {
        (true, false) => (ua, span),
        (false, true) => (ub, two_pi - span),
        _ => return None,
    };
    let du = sweep / STEPS as f64;
    let weight = cone.half_angle.sin() * du;
    let mut n = Vector3::ZERO;
    for k in 0..STEPS {
        let u = (start + (k as f64 + 0.5) * du).rem_euclid(two_pi);
        n = n + surface.normal_at(u, 1.0).ok()? * (face.orientation.sign() * weight);
    }
    Some(n)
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
pub(crate) fn edge_candidates(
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
    match pseudonormal_or_cusp(model, shells, nearest)? {
        Side::Normal(n) => Some(n),
        Side::Cusp { .. } => None,
    }
}

/// What the boundary round a nearest point says of the side of every point
/// it is nearest to.
#[derive(Clone, Copy, Debug)]
enum Side {
    /// The angle-weighted pseudonormal ([`boundary_pseudonormal`]).
    Normal(Vector3),
    /// A CUSP: the sheets of the boundary are tangent there and face opposite
    /// ways (two crossing cylinders of one radius part along two arcs that
    /// meet at such a tip), so their weighted normals cancel and no normal
    /// decides. A point nearest to it is outside where the material runs out
    /// to nothing between the sheets, and inside where the empty space does.
    Cusp { inside: bool },
}

/// The fraction of the weights' total at or below which the weighted normals
/// have cancelled: sheets a millionth of a radian from closing on each other,
/// far past what rounding turns a normal by.
const CUSP: f64 = 1e-6;

/// [`boundary_pseudonormal_in_shells`], and where the normals cancel, which
/// side the cusp leaves its nearest points on ([`cusp_side`]).
fn pseudonormal_or_cusp(
    model: &BRepModel,
    shells: &[ShellId],
    nearest: &NearestBoundary,
) -> Option<Side> {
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

    let mut weights = 0.0;
    let (sum, round) = match nearest.feature {
        NearestFeature::Face => return outward(nearest.face).map(Side::Normal),
        NearestFeature::ConeApex => {
            return cone_apex_normal(model, nearest.face).map(Side::Normal);
        }
        NearestFeature::Edge(eid) => {
            let mut n = Vector3::ZERO;
            let round = faces_walking(&|e| e == eid);
            for (fid, uses) in &round {
                // A seam edge is walked twice by the same face: count it once
                // per use, the same direction either way.
                if let Some(nf) = outward(*fid) {
                    n = n + nf * uses.len() as f64;
                    weights += uses.len() as f64;
                }
            }
            (n, round)
        }
        NearestFeature::Vertex(vid) => {
            let incident = |e: EdgeId| {
                model
                    .edges
                    .get(e)
                    .is_some_and(|ed| ed.start_vertex == vid || ed.end_vertex == vid)
            };
            let mut n = Vector3::ZERO;
            let round = faces_walking(&incident);
            for (fid, uses) in &round {
                let fid = *fid;
                // A cone face whose corner is its apex: no one normal there.
                if let Some(nc) = cone_apex_corner_normal(model, fid, vid, uses) {
                    n = n + nc;
                    weights += nc.magnitude();
                    continue;
                }
                // Nor at a lemon's or an apple's tip.
                if let Some((nt, filled)) = super::spindle_tip::corner_normal(model, fid, vid) {
                    n = n + nt;
                    weights += filled;
                    continue;
                }
                let Some(nf) = outward(fid) else {
                    continue;
                };
                // Corner angle of this face at the vertex: between its two
                // incident edges' tangents leaving the vertex, in the face's
                // tangent plane; where the face walks more edges there (its
                // seam runs out of the vertex too), the sum of its corners'
                // ([`corner_angles`]). A corner that cannot be read weights
                // the face as one.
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
                    corner_angles(model, fid, vid, &leaving).unwrap_or(1.0)
                };
                n = n + nf * weight;
                weights += weight;
            }
            (n, round)
        }
    };
    if sum.magnitude() > CUSP * weights {
        return sum.normalize().ok().map(Side::Normal);
    }
    let faces: Vec<FaceId> = round.iter().map(|(f, _)| *f).collect();
    cusp_side(model, q, nearest.feature, &faces).map(|inside| Side::Cusp { inside })
}

/// The angle face `fid` fills round vertex `vid`: over each place one of its
/// loops comes into the vertex along one edge and leaves along the next, the
/// angle between the two, `leaving` giving the direction an edge leaves the
/// vertex in. An edge walked in and straight back out (a seam that ends
/// there) turns all the way round. `None` where a direction cannot be read.
fn corner_angles(
    model: &BRepModel,
    fid: FaceId,
    vid: VertexId,
    leaving: &dyn Fn(EdgeId) -> Option<Vector3>,
) -> Option<f64> {
    let face = model.faces.get(fid)?;
    let mut total = 0.0;
    for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
        let Some(lp) = model.loops.get(lid) else {
            continue;
        };
        let uses: Vec<(EdgeId, bool)> = lp
            .edges
            .iter()
            .copied()
            .zip(lp.orientations.iter().copied())
            .collect();
        let end_of = |(e, forward): (EdgeId, bool), last: bool| {
            let ed = model.edges.get(e)?;
            Some(if forward == last {
                ed.end_vertex
            } else {
                ed.start_vertex
            })
        };
        for (k, &into) in uses.iter().enumerate() {
            let out = *uses.get((k + 1) % uses.len())?;
            if end_of(into, true)? != vid || end_of(out, false)? != vid {
                continue;
            }
            total += if into.0 == out.0 {
                // In and back out along one edge, or once round a closed one,
                // which passes straight through its vertex.
                if into.1 == out.1 {
                    std::f64::consts::PI
                } else {
                    std::f64::consts::TAU
                }
            } else {
                let (a, b) = (leaving(into.0)?, leaving(out.0)?);
                a.dot(&b).clamp(-1.0, 1.0).acos()
            };
        }
    }
    (total > 0.0).then_some(total)
}

/// Which side the points nearest to the cusp at `q` lie on, `Some(true)` for
/// inside: read a short way out from `q`, where the sheets of `faces` have
/// parted. From a point `s` of one sheet, the opposite one's nearest point
/// lies against `s`'s outward normal where the material is between them, and
/// along it where the empty space is. Every pair of opposite sheets, stepped
/// into by each, is read, and the widest gap says (a step that lands on a
/// face's own edge finds the sheets meeting, a gap of nothing whose sign is
/// rounding's); `None` where a gap nearly as wide says the other, or no step
/// off the cusp lies in a face.
fn cusp_side(
    model: &BRepModel,
    q: Point3,
    feature: NearestFeature,
    faces: &[FaceId],
) -> Option<bool> {
    let tol = model.tolerance();
    // The edges at the cusp: the directions they leave it in, and the length
    // of the shortest, which sizes the step.
    let mut along: Vec<Vector3> = Vec::new();
    let mut shortest = f64::INFINITY;
    for &fid in faces {
        let face = model.faces.get(fid)?;
        for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            let Some(lp) = model.loops.get(lid) else {
                continue;
            };
            for &eid in &lp.edges {
                let ed = model.edges.get(eid)?;
                let curve = model.curves.get(ed.curve_id)?;
                let (t0, t1) = (ed.param_range.start, ed.param_range.end);
                let at: Vec<(f64, f64)> = match feature {
                    NearestFeature::Edge(e) if e == eid => {
                        let (t, _) = curve.closest_point(&q, tol).ok()?;
                        vec![(t.clamp(t0, t1), 1.0)]
                    }
                    NearestFeature::Vertex(v) => {
                        [(ed.start_vertex, t0, 1.0), (ed.end_vertex, t1, -1.0)]
                            .into_iter()
                            .filter(|&(x, ..)| x == v)
                            .map(|(_, t, s)| (t, s))
                            .collect()
                    }
                    _ => continue,
                };
                if at.is_empty() {
                    continue;
                }
                let mid = curve.point_at(0.5 * (t0 + t1)).ok()?;
                let end = curve.point_at(t0).ok()?;
                shortest = shortest.min((mid - end).magnitude());
                for (t, sign) in at {
                    let d = curve.evaluate(t).ok()?.derivative1 * sign;
                    along.extend(d.normalize().ok());
                }
            }
        }
    }
    if !(shortest > 0.0 && shortest.is_finite()) {
        return None;
    }
    let read: Vec<(FaceId, &dyn Surface, FaceMembership<'_>, Vector3)> = faces
        .iter()
        .filter_map(|&fid| {
            let face = model.faces.get(fid)?;
            let surface = model.surfaces.get(face.surface_id)?;
            let (u, v) = surface.closest_point(&q, tol).ok()?;
            let n = (surface.normal_at(u, v).ok()? * face.orientation.sign())
                .normalize()
                .ok()?;
            Some((fid, surface, FaceMembership::new(face, model), n))
        })
        .collect();
    for step in [0.05, 0.01, 0.002] {
        let h = step * shortest;
        // The widest gap filled by material, and the widest left empty.
        let (mut filled, mut empty) = (0.0_f64, 0.0_f64);
        for (fid, surface, member, n) in &read {
            // Into the face: between two of its edges, or off to a side of
            // one.
            let mut ways: Vec<Vector3> = Vec::new();
            for (i, a) in along.iter().enumerate() {
                // Between two edges that do not run on from each other.
                ways.extend(
                    along
                        .iter()
                        .skip(i + 1)
                        .map(|b| *a + *b)
                        .filter(|w| w.magnitude() > 0.1),
                );
                // Off to either side of the edge, straight and slanting
                // (straight off one edge by a tip may run along the other).
                for side in [n.cross(a), -n.cross(a)] {
                    ways.extend([side, side + *a, side - *a]);
                }
            }
            let orientation = model.faces.get(*fid)?.orientation.sign();
            for way in ways {
                let Ok(way) = (way - *n * way.dot(n)).normalize() else {
                    continue;
                };
                let Some((s, ns)) = foot(*surface, member, &(q + way * h), tol) else {
                    continue;
                };
                let ns = ns * orientation;
                for (gid, other, theirs, m) in &read {
                    if gid == fid || m.dot(n) >= 0.0 {
                        continue;
                    }
                    let Some((g, _)) = foot(*other, theirs, &s, tol) else {
                        continue;
                    };
                    let gap = (g - s).dot(&ns);
                    if gap < 0.0 {
                        filled = filled.max(-gap);
                    } else {
                        empty = empty.max(gap);
                    }
                }
            }
        }
        let (wide, narrow) = (filled.max(empty), filled.min(empty));
        if wide > 1e-6 * h * h / shortest && wide > 10.0 * narrow {
            return Some(empty > filled);
        }
    }
    None
}

/// The point of `surface` nearest `p` and the surface's normal there, where
/// `member` holds it.
fn foot(
    surface: &dyn Surface,
    member: &FaceMembership<'_>,
    p: &Point3,
    tol: crate::math::Tolerance,
) -> Option<(Point3, Vector3)> {
    let (u, v) = surface.closest_point(p, tol).ok()?;
    if !member.contains(u, v) {
        return None;
    }
    Some((surface.point_at(u, v).ok()?, surface.normal_at(u, v).ok()?))
}

/// `Some(true)` when `p` is inside the solid, decided by the pseudonormal at
/// its nearest boundary point, or by rays where that cannot be evaluated;
/// `None` where those do not tell either.
pub(crate) fn inside_by_pseudonormal(
    model: &BRepModel,
    solid_id: SolidId,
    p: Point3,
    nearest: &NearestBoundary,
) -> Option<bool> {
    let shells = model.solids.get(solid_id)?.all_shells();
    side_in_shells(model, &shells, p, nearest)
}

/// Which side of the boundary of `shells` the point `p`, nearest to it at
/// `nearest`, lies on: by the pseudonormal there, or at a cusp by the cusp, or
/// where neither tells, as at the tip of a cusp, by rays at the faces.
fn side_in_shells(
    model: &BRepModel,
    shells: &[ShellId],
    p: Point3,
    nearest: &NearestBoundary,
) -> Option<bool> {
    let by_rays = || side_by_rays(model, shells, p, nearest.distance);
    match pseudonormal_or_cusp(model, shells, nearest) {
        Some(Side::Normal(n)) => pseudonormal_side(p, nearest, n).or_else(by_rays),
        // Which of the two gaps at a cusp is the solid's is read off samples beside it.
        Some(Side::Cusp { inside }) => by_rays().or(Some(inside)),
        None => by_rays(),
    }
}

/// The side of the boundary of `shells` that `p`, `clear` of it, lies on, by rays from it
/// at points inside the faces: behind the first face it meets, or in front. A ray is read
/// where it goes in and out by turns, out at the last, and through no face at a slant too
/// slight to tell; two that are must agree.
fn side_by_rays(model: &BRepModel, shells: &[ShellId], p: Point3, clear: f64) -> Option<bool> {
    // The least sine at which a ray goes through a face.
    const SLANT: f64 = 1e-3;
    let aside = Vector3::new(0.0037, 0.0059, 0.0071);
    let tol = model.tolerance();
    if clear <= tol.distance() {
        return None;
    }
    let faces = shells.iter().filter_map(|&s| model.shells.get(s));
    let faces: Vec<FaceId> = faces.flat_map(|s| s.faces.iter().copied()).collect();
    let cache = FaceTrimCache::new(model);
    let mut told: Option<bool> = None;
    for &id in &faces {
        let Some(at) = middle_of(model, id) else {
            continue;
        };
        // A little aside: in a row of holes the middles of all the walls lie on one line with
        // their seams, and a ray along that may go by where a wall begins and ends unmet.
        let way = (at - p + aside * (at - p).magnitude()).normalize().ok()?;
        let hits = raycast_faces_in(&cache, faces.iter().copied(), p, way).ok()?;
        let through: Vec<f64> = hits.iter().map(|h| h.normal.dot(&way)).collect();
        let turns = through.windows(2).all(|w| w[0] * w[1] < 0.0);
        let apart = hits.windows(2);
        let mut apart = apart.map(|w| w[1].distance - w[0].distance);
        let (Some(first), Some(last)) = (through.first(), through.last()) else {
            continue;
        };
        let read = through.iter().all(|s| s.abs() > SLANT)
            && apart.all(|gap| gap > tol.distance())
            && turns
            // Out of the solid at the last; a cavity's own faces look the other way.
            && (*last > 0.0 || shells.len() == 1);
        if !read {
            continue;
        }
        let behind = *first > 0.0;
        match told {
            None => told = Some(behind),
            Some(before) => return (before == behind).then_some(behind),
        }
    }
    None
}

/// A point inside a face, about its middle; `None` where the middle of its edges is off it.
fn middle_of(model: &BRepModel, id: FaceId) -> Option<Point3> {
    let face = model.faces.get(id)?;
    let edges = &model.loops.get(face.outer_loop)?.edges;
    let mut sum = Vector3::ZERO;
    for &e in edges {
        let edge = model.edges.get(e)?;
        sum += edge.evaluate(0.5, &model.curves).ok()?;
    }
    let mean = sum * (1.0 / edges.len().max(1) as f64);
    let surface = model.surfaces.get(face.surface_id)?;
    let member = FaceMembership::new(face, model);
    foot(surface, &member, &mean, model.tolerance()).map(|(at, _)| at)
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
/// the cavity). `None` when `p` is within `tol` of the shell, or neither the
/// boundary there nor rays at its faces tell -- never a guess.
///
/// Orientation-free containment follows from two readings: `p` lies in the
/// bounded region the shell encloses exactly when its side differs from the
/// side of a point far outside the shell.
///
/// `index` is that shell's own ([`BoundaryIndex::over_shells`]), built once
/// for all the points asked of it: a plate with a hundred holes that touch
/// falls into as many shells, each asked about every other.
pub fn side_of_shell(
    shell: ShellId,
    index: &BoundaryIndex<'_>,
    p: Point3,
    tol: f64,
) -> Option<bool> {
    let nearest = index.nearest(p)?;
    if nearest.distance <= tol {
        return None;
    }
    side_in_shells(index.model, &[shell], p, &nearest)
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
    classify_points(model, solid_id, &[p], tol)
        .first()
        .copied()
        .unwrap_or(PointClass::Undetermined)
}

/// [`classify_point`] for each of `points`, in order, the solid's faces and
/// edges prepared once for all of them: preparing them is most of the work of
/// a single point.
pub fn classify_points(
    model: &BRepModel,
    solid_id: SolidId,
    points: &[Point3],
    tol: f64,
) -> Vec<PointClass> {
    let field = super::field::SignedDistanceField::new(model, solid_id);
    let class = |&p: &Point3| {
        let probe = field.as_ref().and_then(|f| f.probe(p));
        probe.map_or(PointClass::Undetermined, |at| at.class(tol))
    };
    points.par_iter().map(class).collect()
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
        let field = crate::queries::field::SignedDistanceField::new(&m, b).expect("field");
        for (z, class, signed) in [
            (15.0, PointClass::Outside, 5.0),
            (10.0, PointClass::On, 0.0),
            (7.0, PointClass::Inside, -3.0),
        ] {
            let probe = field.probe(Point3::new(0.0, 0.0, z)).expect("probe");
            assert_eq!(probe.class(1e-6), class, "z = {z}");
            let read = probe.signed_distance().expect("a side");
            assert!((read - signed).abs() < 1e-9, "z = {z}: {read}");
            assert!((probe.nearest.distance - signed.abs()).abs() < 1e-9);
        }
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

    /// Beside the axis of a hole in a row of them, straight on to where its wall begins and
    /// ends, by rays alone.
    #[test]
    fn rays_along_the_seams_of_a_row_of_holes_tell_the_side() {
        use crate::operations::boolean_general::boolean;
        const HOLE: f64 = 1.75;
        let mut m = BRepModel::new();
        let mut plate = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(21.0, 14.0, 2.6)
            .expect("plate"));
        let middles = [-7.0_f64, -3.5, 0.0, 3.5, 7.0].map(|x| Point3::new(1.0003 * x, 0.0, -2.0));
        for at in middles {
            let hole = sid(TopologyBuilder::new(&mut m)
                .create_cylinder_3d(at, Vector3::Z, HOLE, 4.0)
                .expect("hole"));
            let op = BooleanOp::Difference;
            plate = boolean(&mut m, plate, hole, op, BooleanOptions::default()).expect("cut");
        }
        let shells = [m.solids.get(plate).expect("the plate").outer_shell];
        for at in middles {
            for z in [-1.3 - 1e-6, -1.3 + 1e-6, 0.0, 0.7] {
                let p = Point3::new(at.x + 0.043, 0.0, z);
                let told = side_by_rays(&m, &shells, p, 1.0);
                assert_ne!(told, Some(true), "{p:?}");
            }
        }
        // And the web between a hole and the plate's side.
        let p = Point3::new(9.5, 0.0, 0.0);
        assert_eq!(side_by_rays(&m, &shells, p, 0.5), Some(true));
    }

    /// A spline face is searched only for a point nothing nearer has been met by, and the
    /// answer is the one searching every face gives.
    #[test]
    fn a_spline_face_is_searched_only_where_it_could_be_nearest() {
        use crate::math::Vector3;
        use crate::operations::boolean_general::boolean;
        use crate::operations::fillet::{fillet_edges, FilletOptions, FilletType};
        use crate::primitives::surface::GLOBAL_FOOTPOINT_SEARCHES;
        let mut m = BRepModel::new();
        let bar = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(-15.0, 0.0, 0.0), Vector3::X, 6.0, 30.0)
            .expect("bar"));
        let stem = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 3.0, 14.0)
            .expect("stem"));
        let tee = boolean(
            &mut m,
            bar,
            stem,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("union");
        let on_both =
            |p: Point3| (p.x.hypot(p.y) - 3.0).abs() < 1e-5 && (p.y.hypot(p.z) - 6.0).abs() < 1e-5;
        let index = BoundaryIndex::of_solid(&m, tee).expect("the tee");
        let rim: Vec<EdgeId> = index
            .edges
            .iter()
            .map(|e| e.id)
            .filter(|&e| {
                let edge = m.edges.get(e).expect("an edge");
                (0..=4).all(|i| on_both(edge.evaluate(f64::from(i) / 4.0, &m.curves).unwrap()))
            })
            .collect();
        assert!(!rim.is_empty());
        let asked = FilletOptions {
            fillet_type: FilletType::Constant(1.0),
            radius: 1.0,
            ..Default::default()
        };
        fillet_edges(&mut m, tee, rim, asked).expect("the round");

        let index = BoundaryIndex::of_solid(&m, tee).expect("the tee");
        let splines = index.faces.iter().filter(|f| !f.boxes.is_empty()).count();
        assert!(splines > 0, "the round is no spline");
        let mut plain = BoundaryIndex::of_solid(&m, tee).expect("the tee");
        plain.faces.iter_mut().for_each(|f| f.boxes.clear());
        let mut points = Vec::new();
        for i in 0..8 {
            for j in 0..6 {
                for k in 0..7 {
                    let [x, y, z] = [i, j, k].map(f64::from);
                    points.push(Point3::new(-16.3 + 4.7 * x, -7.1 + 2.9 * y, -6.9 + 3.6 * z));
                }
            }
        }
        let searched = |index: &BoundaryIndex<'_>| {
            GLOBAL_FOOTPOINT_SEARCHES.with(|n| n.set(0));
            let found: Vec<f64> = points
                .iter()
                .map(|p| index.nearest(*p).expect("a nearest point").distance)
                .collect();
            (found, GLOBAL_FOOTPOINT_SEARCHES.with(|n| n.get()))
        };
        let (found, few) = searched(&index);
        let (all, many) = searched(&plain);
        for ((p, a), b) in points.iter().zip(&found).zip(&all) {
            assert!((a - b).abs() < 1e-9, "{p:?}: {a} and {b}");
        }
        assert!(many >= points.len() * splines);
        assert!(4 * few < many, "{few} of {many}");
    }
}

#[cfg(test)]
mod cone_tests {
    use super::*;
    use crate::math::{Matrix4, Vector3};
    use crate::operations::boolean::{BooleanOp, BooleanOptions};
    use crate::operations::{transform_solid, TransformOptions};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    fn poses() -> [(&'static str, Matrix4); 2] {
        let turned = Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        [("unrotated", Matrix4::IDENTITY), ("turned", turned)]
    }

    /// The solid of revolution about z over `0..h` whose radius runs from
    /// `r0` at z 0 to `r1` at z h: a signed margin, negative inside,
    /// written from the primitive's parameters, not from any kernel query.
    fn revolved(q: Point3, r0: f64, r1: f64, h: f64) -> f64 {
        let r = r0 + (r1 - r0) * q.z / h;
        (q.x.hypot(q.y) - r).max(-q.z).max(q.z - h)
    }

    /// Points of a 12³ grid over `lo..hi` (clear of every surface by
    /// 1e-3) that `classify_point` places on the wrong side of `truth`,
    /// with the configuration placed by `pose`.
    fn misplaced(
        m: &BRepModel,
        id: SolidId,
        pose: &Matrix4,
        lo: [f64; 3],
        hi: [f64; 3],
        truth: &dyn Fn(Point3) -> Option<bool>,
    ) -> (usize, usize) {
        let n = 12;
        let (mut wrong, mut total) = (0, 0);
        for i in 0..n {
            for j in 0..n {
                for k in 0..n {
                    let f = |t: usize, l: f64, h: f64| l + (h - l) * (t as f64 + 0.37) / n as f64;
                    let q = Point3::new(f(i, lo[0], hi[0]), f(j, lo[1], hi[1]), f(k, lo[2], hi[2]));
                    let Some(inside) = truth(q) else {
                        continue;
                    };
                    total += 1;
                    let got = classify_point(m, id, pose.transform_point(&q), 1e-6);
                    let ok = matches!(
                        (inside, got),
                        (true, PointClass::Inside) | (false, PointClass::Outside)
                    );
                    wrong += usize::from(!ok);
                }
            }
        }
        (wrong, total)
    }

    /// The side of `margin`, `None` within 1e-3 of the surface.
    fn side(margin: f64) -> Option<bool> {
        (margin.abs() >= 1e-3).then_some(margin < 0.0)
    }

    /// Cone and frustum PRIMITIVES, unrotated and turned, against a closed
    /// form. Before: `Cone::exact_uv` took the axial projection while
    /// `closest_point` took the foot on the ruling, the nearest-point
    /// search read the disagreement as a clamp and dropped every cone face
    /// point, and 457 to 1114 of ~1700 points were misplaced; with that
    /// fixed, two points beyond each apex still read Inside (the trim test
    /// at the apex row said no to the apex).
    #[test]
    fn cone_primitives_classify_by_closed_form() {
        let shapes: [(&str, f64, f64, f64); 4] = [
            ("apex up", 2.0, 0.0, 3.0),
            ("apex down", 0.0, 2.0, 3.0),
            ("frustum widening", 1.0, 3.0, 2.0),
            ("frustum narrowing", 3.0, 1.5, 4.0),
        ];
        let mut failures = Vec::new();
        for (name, r0, r1, h) in shapes {
            for (pose_name, pose) in poses() {
                let mut m = BRepModel::new();
                let id = sid(TopologyBuilder::new(&mut m)
                    .create_cone_3d(Point3::ZERO, Vector3::Z, r0, r1, h)
                    .expect("cone"));
                transform_solid(&mut m, id, pose, TransformOptions::default()).expect("pose");
                let rmax = r0.max(r1) + 0.5;
                let (wrong, total) = misplaced(
                    &m,
                    id,
                    &pose,
                    [-rmax, -rmax, -0.5],
                    [rmax, rmax, h + 0.5],
                    &|q| side(revolved(q, r0, r1, h)),
                );
                if wrong > 0 {
                    failures.push(format!("{name}, {pose_name}: {wrong} of {total} misplaced"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Cone faces the general boolean writes, unrotated and turned: a cone
    /// (apex at the origin, radius 2 at z 4) less the box x >= 0, whose
    /// cone face is a wedge between two rulings meeting at a VERTEX at the
    /// apex; and the band of a cone (radius 4 at z 8) inside a ball of
    /// radius 2.5 about (0, 0, 5), bounded by two circles round the axis
    /// with no seam. Before: the wedge's trim polygon went through the
    /// apex at `u = 0` (819 misplaced), the apex vertex's pseudonormal read
    /// the cone at an arbitrary ruling (6), and the band's circles were
    /// read as unclosed polygons (196).
    #[test]
    fn cone_faces_of_general_boolean_results_classify() {
        use crate::operations::boolean_general;
        let mut failures = Vec::new();
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let cone = sid(TopologyBuilder::new(&mut m)
                .create_cone_3d(Point3::ZERO, Vector3::Z, 0.0, 2.0, 4.0)
                .expect("cone"));
            let slab = sid(TopologyBuilder::new(&mut m)
                .create_box_3d(10.0, 20.0, 6.0)
                .expect("box"));
            transform_solid(&mut m, cone, pose, TransformOptions::default()).expect("pose");
            let at = pose * Matrix4::from_translation(&Vector3::new(5.0, 0.0, 2.0));
            transform_solid(&mut m, slab, at, TransformOptions::default()).expect("pose");
            let half = boolean_general::boolean(
                &mut m,
                cone,
                slab,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("cone less box");
            let (wrong, total) =
                misplaced(&m, half, &pose, [-2.5, -2.5, -0.5], [2.5, 2.5, 4.5], &|q| {
                    let a = revolved(q, 0.0, 2.0, 4.0);
                    let b = (-q.x).max(q.z - 5.0).max(-1.0 - q.z);
                    if a.abs() < 1e-3 || b.abs() < 1e-3 {
                        return None;
                    }
                    Some(a < 0.0 && b >= 0.0)
                });
            if wrong > 0 {
                failures.push(format!(
                    "half cone, {pose_name}: {wrong} of {total} misplaced"
                ));
            }

            // A plane through the apex at a slant (x = 0.3 z), not through
            // the axis: wedges of about 106 and 254 degrees, neither a half.
            for op in [BooleanOp::Intersection, BooleanOp::Difference] {
                let mut m = BRepModel::new();
                let cone = sid(TopologyBuilder::new(&mut m)
                    .create_cone_3d(Point3::ZERO, Vector3::Z, 0.0, 2.0, 4.0)
                    .expect("cone"));
                let slab = sid(TopologyBuilder::new(&mut m)
                    .create_box_3d(10.0, 20.0, 15.0)
                    .expect("box"));
                let tilt =
                    Matrix4::rotation_axis(Point3::ZERO, Vector3::Y, 0.3_f64.atan()).expect("tilt");
                let place = tilt * Matrix4::from_translation(&Vector3::new(5.0, 0.0, 2.5));
                let local = place.inverse().expect("inverse");
                transform_solid(&mut m, cone, pose, TransformOptions::default()).expect("pose");
                transform_solid(&mut m, slab, pose * place, TransformOptions::default())
                    .expect("pose");
                let wedge =
                    boolean_general::boolean(&mut m, cone, slab, op, BooleanOptions::default())
                        .expect("cone and slanted box");
                let (wrong, total) = misplaced(
                    &m,
                    wedge,
                    &pose,
                    [-2.5, -2.5, -0.5],
                    [2.5, 2.5, 4.5],
                    &|q| {
                        let a = revolved(q, 0.0, 2.0, 4.0);
                        let l = local.transform_point(&q);
                        let b = (l.x.abs() - 5.0).max(l.y.abs() - 10.0).max(l.z.abs() - 7.5);
                        if a.abs() < 1e-3 || b.abs() < 1e-3 {
                            return None;
                        }
                        Some(a < 0.0 && ((b < 0.0) == (op == BooleanOp::Intersection)))
                    },
                );
                if wrong > 0 {
                    failures.push(format!(
                        "slanted wedge {op:?}, {pose_name}: {wrong} of {total} misplaced"
                    ));
                }
                // Close round the apex, where the wedge's trim polygon ran
                // through `(0, 0)` while the trace jumped to the apex's
                // `u = 0` and back (the grid above rarely comes that close).
                let mut near = 0;
                for z in [0.02, 0.05, 0.1, 0.15] {
                    for k in 0..36 {
                        let t = k as f64 * std::f64::consts::PI / 18.0 + 0.05;
                        let rho = 0.4 * z;
                        let q = Point3::new(rho * t.cos(), rho * t.sin(), z);
                        let l = local.transform_point(&q);
                        let b = (l.x.abs() - 5.0).max(l.y.abs() - 10.0).max(l.z.abs() - 7.5);
                        if b.abs() < 1e-3 {
                            continue;
                        }
                        let inside = (b < 0.0) == (op == BooleanOp::Intersection);
                        let got = classify_point(&m, wedge, pose.transform_point(&q), 1e-6);
                        let ok = matches!(
                            (inside, got),
                            (true, PointClass::Inside) | (false, PointClass::Outside)
                        );
                        near += usize::from(!ok);
                    }
                }
                if near > 0 {
                    failures.push(format!(
                        "slanted wedge {op:?}, {pose_name}: {near} points by the apex misplaced"
                    ));
                }
            }

            let mut m = BRepModel::new();
            let cone = sid(TopologyBuilder::new(&mut m)
                .create_cone_3d(Point3::ZERO, Vector3::Z, 0.0, 4.0, 8.0)
                .expect("cone"));
            let ball = sid(TopologyBuilder::new(&mut m)
                .create_sphere_3d(Point3::new(0.0, 0.0, 5.0), 2.5)
                .expect("ball"));
            transform_solid(&mut m, cone, pose, TransformOptions::default()).expect("pose");
            transform_solid(&mut m, ball, pose, TransformOptions::default()).expect("pose");
            let seated = boolean_general::boolean(
                &mut m,
                cone,
                ball,
                BooleanOp::Intersection,
                BooleanOptions::default(),
            )
            .expect("cone and ball");
            let (wrong, total) = misplaced(
                &m,
                seated,
                &pose,
                [-4.5, -4.5, -0.5],
                [4.5, 4.5, 8.5],
                &|q| {
                    let a = revolved(q, 0.0, 4.0, 8.0);
                    let b = (q - Point3::new(0.0, 0.0, 5.0)).magnitude() - 2.5;
                    if a.abs() < 1e-3 || b.abs() < 1e-3 {
                        return None;
                    }
                    Some(a < 0.0 && b < 0.0)
                },
            );
            if wrong > 0 {
                failures.push(format!(
                    "ball in cone, {pose_name}: {wrong} of {total} misplaced"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
