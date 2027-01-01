//! A blend that ends on a flat face which is not square to its edge: the slant
//! of an earlier chamfer, or a leaning wall.
//!
//! The ball stops square to the edge, so left alone the round ends in a quarter
//! circle that stands off such a face. It runs on, or stops short, along its own
//! straight rulings until the face cuts it, in an ellipse: the circle carried
//! along the edge, which is exact. A bevel runs on likewise and ends in a line.
//!
//! On a freeform face it ends in the curve its surface meets that face in
//! ([`super::freeform_end`]). What would end off such a face all the same is
//! refused by [`ends_on_its_faces`].

use super::blend_graph::BlendGraph;
use super::fillet::get_adjacent_faces_safe;
use super::freeform_end::{self, End, FreeCap, FreeFace, Wall};
use super::mixed_corner::{ArcBasis, Trig};
use super::spine_solver::{effective_plane, SpineRail};
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Curve, Line};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Cylinder, Plane, RuledSurface, Sphere, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::BTreeSet;

/// The curves a round ends in, at the start and at the end of its edge.
pub(super) type Caps = (Box<dyn Curve>, Box<dyn Curve>);

/// The flat face a blend ends on where it is the only one at `vertex`, by its
/// normal, with the edges that face shares with the two in `sides`.
pub(super) fn end_face(
    model: &BRepModel,
    vertex: VertexId,
    sides: [FaceId; 2],
    graph: &BlendGraph,
) -> Option<EndFace> {
    flat(model, face_at(model, vertex, sides, graph)?)
}

/// [`across`] at `vertex`, where no other blend ends.
fn face_at(
    model: &BRepModel,
    vertex: VertexId,
    sides: [FaceId; 2],
    graph: &BlendGraph,
) -> Option<(FaceId, [EdgeId; 2])> {
    let corner = graph.vertices.get(&vertex)?;
    if corner.incident_blend_edges.len() != 1 {
        return None;
    }
    across(model, &corner.incident_other_edges, sides)
}

/// The normal of the flat face `edge`, between `sides`, ends in at `vertex`.
pub(super) fn end_face_at(
    model: &BRepModel,
    vertex: VertexId,
    sides: [FaceId; 2],
    edge: EdgeId,
) -> Option<Vector3> {
    let at = across(model, &others_at(model, sides, vertex, edge), sides)?;
    flat(model, at).map(|(normal, _)| normal)
}

/// A flat face by its normal, and the edges it shares with a blend's two sides.
pub(super) type EndFace = (Vector3, [EdgeId; 2]);

/// The one face that `others`, the edges at a vertex that stay, share with the
/// two in `sides`, and the edge it shares with each.
fn across(
    model: &BRepModel,
    others: &[EdgeId],
    sides: [FaceId; 2],
) -> Option<(FaceId, [EdgeId; 2])> {
    let mut found: Option<FaceId> = None;
    let mut borders = [None; 2];
    for &e in others {
        let Ok((a, b)) = get_adjacent_faces_safe(model, e) else {
            continue;
        };
        let (third, side) = match (
            sides.iter().position(|f| *f == a),
            sides.iter().position(|f| *f == b),
        ) {
            (Some(side), None) => (b, side),
            (None, Some(side)) => (a, side),
            _ => return None,
        };
        if found.is_some_and(|f| f != third) || borders[side].is_some() {
            return None;
        }
        found = Some(third);
        borders[side] = Some(e);
    }
    Some((found?, [borders[0]?, borders[1]?]))
}

/// The face by its normal, where it is flat.
fn flat(model: &BRepModel, (face, borders): (FaceId, [EdgeId; 2])) -> Option<EndFace> {
    let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
    let plane = effective_plane(surface, &model.tolerance)?;
    Some((plane.normal, borders))
}

/// What a blend runs on to at one end.
enum Stop {
    /// Nothing: it ends square to its edge.
    Square,
    Flat(EndFace),
    Free(FreeFace),
}

impl Stop {
    /// The stop at `at` for a blend of `size` running `along`; a freeform face is one
    /// only where `freeform`.
    fn read(
        model: &BRepModel,
        at: Option<(FaceId, [EdgeId; 2])>,
        along: Vector3,
        size: f64,
        freeform: bool,
    ) -> Stop {
        let Some(at) = at else {
            return Stop::Square;
        };
        if let Some(face) = flat(model, at) {
            return if slants(face.0, along, size, model.tolerance) {
                Stop::Flat(face)
            } else {
                Stop::Square
            };
        }
        let free = freeform.then(|| freeform_end::freeform(model, at));
        free.flatten().map_or(Stop::Square, Stop::Free)
    }

    fn is_square(&self) -> bool {
        matches!(self, Stop::Square)
    }
}

/// Carries both ends of `rail`, the round of `edge_id` between the flat faces
/// `sides`, to the faces it ends on, and says what it ends in. `None` where both
/// are square to the edge already. On a freeform face, one only where
/// `freeform`, the end is a straight line that [`freeform_end::put_caps`] puts
/// the curve told beside it in place of.
pub(super) fn run_to_end_faces(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    graph: &BlendGraph,
    rail: &mut SpineRail,
    freeform: bool,
) -> OperationResult<Option<(Caps, Vec<FreeCap>)>> {
    let tol = model.tolerance;
    let straight = [&rail.spine, &rail.rail_a, &rail.rail_b]
        .iter()
        .all(|c| c.is_linear(tol));
    let (Some(edge), true) = (model.edges.get(edge_id), straight) else {
        return Ok(None);
    };
    let (Some(first), Some(last)) = (rail.samples.first(), rail.samples.last()) else {
        return Ok(None);
    };
    let numeric = |e| OperationError::NumericalError(format!("round of edge {edge_id}: {e:?}"));
    let along = (last.center - first.center).normalize().map_err(numeric)?;
    let vertices = [edge.start_vertex, edge.end_vertex];
    let faces = vertices.map(|v| {
        let at = face_at(model, v, sides, graph);
        Stop::read(model, at, along, first.radius, freeform)
    });
    if faces.iter().all(Stop::is_square) {
        return Ok(None);
    }

    let mut ends = [
        [first.center, first.contact_a, first.contact_b],
        [last.center, last.contact_a, last.contact_b],
    ];
    let radius = first.radius;
    let mut caps: Vec<Box<dyn Curve>> = Vec::with_capacity(2);
    let mut free = Vec::new();
    for (k, face) in faces.iter().enumerate() {
        let [centre, a, b] = ends[k];
        let vertex = model
            .vertices
            .get(vertices[k])
            .ok_or_else(|| OperationError::InvalidGeometry("Edge vertex not found".to_string()))?;
        let corner = Point3::from(vertex.position);
        if let Stop::Free(face) = face {
            let end = End {
                at_start: k == 0,
                corner,
                along,
                touches: [a, b],
                size: [radius; 2],
            };
            let [a, b] = face.reached(model, &end)?;
            ends[k] = [centre, a, b];
            let (from, to) = if k == 1 { (a, b) } else { (b, a) };
            let wall = Wall::Round { centre, radius };
            free.push(face.cap(model, &end, &wall, [from, to])?);
            caps.push(Box::new(Line::new(from, to)));
            continue;
        }
        // Along the edge to the face, by where a point is and by a direction.
        let slide = |v: Vector3| match face {
            Stop::Flat((n, _)) => slide_onto(*n, along, v),
            _ => Vector3::ZERO,
        };
        let on = |p: Point3| p + slide(corner - p);
        ends[k] = [centre, on(a), on(b)];
        if let Stop::Flat((_, borders)) = face {
            for (&border, p) in borders.iter().zip([on(a), on(b)]) {
                room_along(model, border, p.distance(&corner), radius)?;
            }
        }
        // The end cap runs from the first face to the second, the start cap
        // back, so that the round's boundary is one circuit.
        let (from, to) = if k == 1 { (a, b) } else { (b, a) };
        let x = from - centre;
        let y = to - centre;
        let turn = x.angle(&y).map_err(numeric)?;
        let y = (y - x * turn.cos()) * (1.0 / turn.sin());
        let trig = Trig {
            mid: on(centre),
            x: x - slide(x),
            y: y - slide(y),
        };
        let cap = trig
            .curve(&ArcBasis::new(0.0, turn), 0.0, turn, Vector3::ZERO)
            .map_err(|e| OperationError::NumericalError(format!("{e:?}")))?;
        caps.push(cap);
    }
    for side in [1, 2] {
        let left = (ends[1][side] - ends[0][side]).dot(&along);
        if left <= tol.distance() {
            let len = (last.center - first.center).dot(&along);
            return Err(no_room(edge_id, len, len - left, radius));
        }
    }

    // One stretch for the ball's track and both contacts, over all of the round.
    let mut stations: Vec<f64> = ends
        .iter()
        .flatten()
        .map(|p| (*p - ends[0][0]).dot(&along))
        .collect();
    stations.extend(freeform_end::stretch(&free, ends[0][0], along)?);
    let low = stations.iter().copied().fold(f64::INFINITY, f64::min);
    let high = stations.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let line = |p: Point3| -> Box<dyn Curve> {
        let foot = p - along * (p - ends[0][0]).dot(&along);
        Box::new(Line::new(foot + along * low, foot + along * high))
    };
    rail.spine = line(ends[0][0]);
    rail.rail_a = line(ends[0][1]);
    rail.rail_b = line(ends[0][2]);
    let count = rail.samples.len().max(2) - 1;
    for (i, s) in rail.samples.iter_mut().enumerate() {
        let t = i as f64 / count as f64;
        s.contact_a = ends[0][1] + (ends[1][1] - ends[0][1]) * t;
        s.contact_b = ends[0][2] + (ends[1][2] - ends[0][2]) * t;
    }
    let mut caps = caps.into_iter();
    Ok(caps.next().zip(caps.next()).map(|caps| (caps, free)))
}

/// Whether a blend of `size` that stops square to its edge stands off a flat face of
/// normal `n`: by the angle, or by how far that carries.
fn slants(n: Vector3, along: Vector3, size: f64, tol: Tolerance) -> bool {
    let off = n.cross(&along).magnitude();
    off > tol.angle().sin() || off * size > tol.distance()
}

/// How far along `along` a point standing `v` short of a face of normal `n` is
/// from it.
fn slide_onto(n: Vector3, along: Vector3, v: Vector3) -> Vector3 {
    along * (n.dot(&v) / n.dot(&along))
}

/// Refuses a blend that uses up `border`, the edge it ends on.
pub(super) fn room_along(
    model: &BRepModel,
    border: EdgeId,
    need: f64,
    size: f64,
) -> OperationResult<()> {
    let tol = model.tolerance;
    let len = model
        .edges
        .get(border)
        .and_then(|e| e.compute_arc_length(&model.curves, tol).ok());
    match len {
        Some(len) if need > len - tol.distance() => Err(no_room(border, len, need, size)),
        _ => Ok(()),
    }
}

/// The edges other than `edge` at `vertex` in the loops of `faces`.
fn others_at(model: &BRepModel, faces: [FaceId; 2], vertex: VertexId, edge: EdgeId) -> Vec<EdgeId> {
    let mut found = Vec::new();
    for face in faces {
        for e in loop_edges(model, face) {
            let meets = model
                .edges
                .get(e)
                .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex);
            if e != edge && meets && !found.contains(&e) {
                found.push(e);
            }
        }
    }
    found
}

pub(super) fn loop_edges(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    let Some(face) = model.faces.get(face) else {
        return Vec::new();
    };
    std::iter::once(&face.outer_loop)
        .chain(&face.inner_loops)
        .filter_map(|&l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}

/// Carries both ends of a bevel's two lines, `trails` on the faces `sides`, to
/// the flat faces it ends on. `setbacks` are its distances on the two, `bevelled`
/// every edge the call bevels. What it ends in on a freeform face, one only
/// where `freeform`, is told; [`freeform_end::put_caps`] puts it in.
pub(super) fn run_bevel_to_end_faces(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    setbacks: [f64; 2],
    bevelled: &[EdgeId],
    trails: [&mut Vec<Point3>; 2],
    freeform: bool,
) -> OperationResult<Vec<FreeCap>> {
    let tol = model.tolerance;
    let mut free = Vec::new();
    let Some(edge) = model.edges.get(edge_id) else {
        return Ok(free);
    };
    let level = |f: FaceId| {
        let surface = model.faces.get(f).map(|f| f.surface_id);
        surface
            .and_then(|s| model.surfaces.get(s))
            .is_some_and(|s| effective_plane(s, &tol).is_some())
    };
    let straight = model
        .curves
        .get(edge.curve_id)
        .is_some_and(|c| c.is_linear(tol));
    let vertices = [edge.start_vertex, edge.end_vertex];
    let (Some(from), Some(to)) = (
        model.vertices.get(vertices[0]),
        model.vertices.get(vertices[1]),
    ) else {
        return Ok(free);
    };
    if !straight || edge.is_loop() || !sides.into_iter().all(level) {
        return Ok(free);
    }
    let corners = [Point3::from(from.position), Point3::from(to.position)];
    let along = (corners[1] - corners[0])
        .normalize()
        .map_err(|e| OperationError::NumericalError(format!("bevel of edge {edge_id}: {e:?}")))?;
    let faces = vertices.map(|v| {
        let others = others_at(model, sides, v, edge_id);
        let alone = !others.iter().any(|e| bevelled.contains(e));
        let at = alone.then(|| across(model, &others, sides)).flatten();
        Stop::read(model, at, along, setbacks[0].max(setbacks[1]), freeform)
    });
    if faces.iter().all(Stop::is_square) {
        return Ok(free);
    }
    // Where its two lines reach each freeform face.
    let mut reached = [None; 2];
    for (k, face) in faces.iter().enumerate() {
        let Stop::Free(face) = face else { continue };
        let ends = [&trails[0], &trails[1]].map(|t| if k == 0 { t.first() } else { t.last() });
        let [Some(&a), Some(&b)] = ends else { continue };
        let end = End {
            at_start: k == 0,
            corner: corners[k],
            along,
            touches: [a, b],
            size: setbacks,
        };
        let [a, b] = face.reached(model, &end)?;
        let order = if k == 1 { [a, b] } else { [b, a] };
        free.push(face.cap(model, &end, &Wall::Flat, order)?);
        reached[k] = Some([a, b]);
    }
    for (side, trail) in trails.into_iter().enumerate() {
        let (Some(&first), Some(&last)) = (trail.first(), trail.last()) else {
            continue;
        };
        let mut ends = [first, last];
        for (p, on) in ends.iter_mut().zip(&reached) {
            if let Some(on) = on {
                *p = on[side];
            }
        }
        for ((p, corner), face) in ends.iter_mut().zip(corners).zip(&faces) {
            if let Stop::Flat((n, borders)) = face {
                *p = *p + slide_onto(*n, along, corner - *p);
                room_along(model, borders[side], p.distance(&corner), setbacks[side])?;
            }
        }
        let left = (ends[1] - ends[0]).dot(&along);
        if left <= tol.distance() {
            let len = corners[0].distance(&corners[1]);
            return Err(no_room(edge_id, len, len - left, setbacks[side]));
        }
        let count = trail.len().max(2) - 1;
        for (i, p) in trail.iter_mut().enumerate() {
            *p = ends[0] + (ends[1] - ends[0]) * (i as f64 / count as f64);
        }
    }
    Ok(free)
}

/// Refuses the blend `made` in `solid` if an edge of it stands off a face it ends
/// on or runs beside. The solid's own validation measures this on planes and the
/// round surfaces; on a wall or a slant kept as a ruled surface, which is flat
/// too, and on a freeform one it only warns. Without `freeform` only those ruled
/// flats are asked.
pub(super) fn ends_on_its_faces(
    model: &BRepModel,
    solid: SolidId,
    made: &[FaceId],
    freeform: bool,
) -> OperationResult<()> {
    let edges: BTreeSet<EdgeId> = made.iter().flat_map(|&f| loop_edges(model, f)).collect();
    for face in faces_of(model, solid) {
        let Some(surface) = (model.faces.get(face))
            .and_then(|f| model.surfaces.get(f.surface_id))
            .filter(|s| !validation_measures(*s))
            .filter(|s| freeform || s.as_any().is::<RuledSurface>())
        else {
            continue;
        };
        let Some(plane) = effective_plane(surface, &model.tolerance) else {
            if !freeform || made.contains(&face) {
                continue;
            }
            for id in loop_edges(model, face) {
                if !edges.contains(&id) {
                    continue;
                }
                let (off, allowed) = off_surface(model, id, surface)?;
                if off > allowed {
                    return Err(OperationError::NotImplemented(format!(
                        "the blend would miss face {face}, a freeform one, by {off:.1e} mm, and \
                         {allowed:.0e} is allowed: a blend set back along a wall that curves \
                         this way, or ending on it, cannot be made yet. Blend an edge between \
                         flat or round faces instead"
                    )));
                }
            }
            continue;
        };
        for id in loop_edges(model, face) {
            let Some(edge) = model.edges.get(id).filter(|_| edges.contains(&id)) else {
                continue;
            };
            let off = [0.0, 0.25, 0.5, 0.75, 1.0]
                .iter()
                .filter_map(|&t| edge.evaluate(t, &model.curves).ok())
                .map(|p| (p - plane.origin).dot(&plane.normal).abs())
                .fold(0.0, f64::max);
            if off > model.tolerance.distance().max(edge.tolerance) {
                return Err(OperationError::InvalidGeometry(format!(
                    "the blend would end {off:.3e} off face {face}, which is not square to its \
                     edge"
                )));
            }
        }
    }
    Ok(())
}

/// Whether a solid's validation measures the edges of a face on `surface`.
fn validation_measures(surface: &dyn Surface) -> bool {
    let any = surface.as_any();
    any.is::<Plane>()
        || any.is::<Cylinder>()
        || any.is::<Cone>()
        || any.is::<Sphere>()
        || any.is::<Torus>()
}

/// Steps between the places [`off_surface`] looks at. A blend's rails are
/// fitted through 10 stations, doubled up to 160, or 20 or 64, and are right
/// at each: a prime that divides none of these looks between two of them
/// everywhere but at the ends, and at some all but half way.
const LOOKS: usize = 17;

/// How far edge `id` strays from `surface`, and how far it may: the feet are
/// searched, so never less than it does at the places looked at.
pub(super) fn off_surface(
    model: &BRepModel,
    id: EdgeId,
    surface: &dyn Surface,
) -> OperationResult<(f64, f64)> {
    let Some(edge) = model.edges.get(id) else {
        return Ok((0.0, 0.0));
    };
    let allowed = model.tolerance.distance().max(edge.tolerance);
    // A foot is looked for closer than what is asked of it.
    let fine = Tolerance::from_distance(1e-3 * allowed);
    let mut worst: f64 = 0.0;
    for i in 0..=LOOKS {
        let p = edge.evaluate(i as f64 / LOOKS as f64, &model.curves)?;
        let (u, v) = surface.closest_point(&p, fine)?;
        worst = worst.max(surface.point_at(u, v)?.distance(&p));
    }
    Ok((worst, allowed))
}

pub(super) fn faces_of(model: &BRepModel, solid: SolidId) -> Vec<FaceId> {
    let shells = model.solids.get(solid).map(|s| s.all_shells());
    shells
        .iter()
        .flatten()
        .filter_map(|&s| model.shells.get(s))
        .flat_map(|s| s.faces.iter().copied())
        .collect()
}

/// Refuses the blend `made` in `solid` if it leaves an edge shorter than the
/// tolerance at one of its corners: two blends that all but meet, with a strip
/// between them that no later step can tell from nothing.
pub(super) fn leaves_no_sliver(
    model: &BRepModel,
    solid: SolidId,
    made: &[FaceId],
) -> OperationResult<()> {
    let tol = model.tolerance.distance();
    // Such an edge may have had its two ends made one, so its curve is measured.
    let corners: BTreeSet<VertexId> = made
        .iter()
        .flat_map(|&f| loop_edges(model, f))
        .filter_map(|e| model.edges.get(e))
        .flat_map(|e| [e.start_vertex, e.end_vertex])
        .collect();
    let edges: BTreeSet<EdgeId> = faces_of(model, solid)
        .into_iter()
        .flat_map(|f| loop_edges(model, f))
        .collect();
    for id in edges {
        let Some(edge) = model.edges.get(id) else {
            continue;
        };
        if ![edge.start_vertex, edge.end_vertex]
            .iter()
            .any(|v| corners.contains(v))
        {
            continue;
        }
        let ends = [0.0, 0.5, 1.0].map(|t| edge.evaluate(t, &model.curves));
        let [Ok(a), Ok(mid), Ok(b)] = ends else {
            continue;
        };
        let len = a.distance(&mid) + mid.distance(&b);
        if len < tol {
            return Err(OperationError::InvalidGeometry(format!(
                "the blend would leave an edge {len:.1e} long, under the tolerance of {tol:.1e}: \
                 make it a little smaller"
            )));
        }
    }
    Ok(())
}

pub(super) fn no_room(edge: EdgeId, len: f64, need: f64, size: f64) -> OperationError {
    let fits = if need > 0.0 { size * len / need } else { 0.0 };
    OperationError::InvalidGeometry(format!(
        "a blend of {size} needs {need:.4} of edge {edge}, which is {len:.4} long: the largest \
         that fits is just under {}",
        rounded_down(fits)
    ))
}

/// A size to five figures, never more than it is: the largest that fits, as it
/// is told.
pub(super) fn rounded_down(size: f64) -> f64 {
    if !(size.is_finite() && size > 0.0) {
        return 0.0;
    }
    let places = 4 - size.log10().floor() as i32;
    if places >= 0 {
        let unit = 10f64.powi(places);
        (size * unit).floor() / unit
    } else {
        let unit = 10f64.powi(-places);
        (size / unit).floor() * unit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::{ParameterRange, Polyline};
    use crate::primitives::edge::{Edge, EdgeOrientation};

    /// A rail through `stations` + 1 points of a quarter of a round wall of
    /// radius 10, straight between them: it is on the wall at every one and off
    /// it by the chord's sagitta half way. That is seen at any count of
    /// stations a blend is fitted through.
    #[test]
    fn a_rail_off_its_face_between_its_stations_is_seen() {
        let wall = Cylinder::new(Point3::ORIGIN, Vector3::Z, 10.0).expect("a wall");
        for stations in [10, 20, 40, 64, 80, 160] {
            let turn = std::f64::consts::FRAC_PI_2 / stations as f64;
            let at = |i: usize| {
                let a = turn * i as f64;
                Point3::new(10.0 * a.cos(), 10.0 * a.sin(), 1.0)
            };
            let points: Vec<Point3> = (0..=stations).map(at).collect();
            let mut m = BRepModel::new();
            let ends = [at(0), at(stations)].map(|p| m.vertices.add(p.x, p.y, p.z));
            let curve = m
                .curves
                .add(Box::new(Polyline::new(points).expect("a rail")));
            let id = m.edges.add(Edge::new(
                0,
                ends[0],
                ends[1],
                curve,
                EdgeOrientation::Forward,
                ParameterRange::new(0.0, 1.0),
            ));
            let sagitta = 10.0 * (1.0 - (0.5 * turn).cos());
            let (off, allowed) = off_surface(&m, id, &wall).expect("measured");
            assert!(off > allowed, "{stations} stations: {off:e} of {sagitta:e}");
            assert!(
                (0.95 * sagitta..=1.01 * sagitta).contains(&off),
                "{stations}: {off:e}"
            );
        }
    }
}
