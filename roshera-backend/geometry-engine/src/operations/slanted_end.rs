//! A blend that ends on a flat face which is not square to its edge: the slant
//! of an earlier chamfer, or a leaning wall.
//!
//! The ball stops square to the edge, so left alone the round ends in a quarter
//! circle that stands off such a face. It runs on, or stops short, along its own
//! straight rulings until the face cuts it, in an ellipse: the circle carried
//! along the edge, which is exact. A bevel runs on likewise and ends in a line.
//!
//! What would end off such a face all the same is refused by
//! [`ends_on_flat_faces`].

use super::blend_graph::BlendGraph;
use super::fillet::get_adjacent_faces_safe;
use super::mixed_corner::{ArcBasis, Trig};
use super::spine_solver::{effective_plane, SpineRail};
use super::{OperationError, OperationResult};
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Curve, Line};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::RuledSurface;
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
    let corner = graph.vertices.get(&vertex)?;
    if corner.incident_blend_edges.len() != 1 {
        return None;
    }
    flat_across(model, &corner.incident_other_edges, sides)
}

/// A flat face by its normal, and the edges it shares with a blend's two sides.
pub(super) type EndFace = (Vector3, [EdgeId; 2]);

/// The one flat face that `others`, the edges at a vertex that stay, share with
/// the two in `sides`.
fn flat_across(model: &BRepModel, others: &[EdgeId], sides: [FaceId; 2]) -> Option<EndFace> {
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
    let surface = model.surfaces.get(model.faces.get(found?)?.surface_id)?;
    let plane = effective_plane(surface, &model.tolerance)?;
    Some((plane.normal, [borders[0]?, borders[1]?]))
}

/// Carries both ends of `rail`, the round of `edge_id` between the flat faces
/// `sides`, to the faces it ends on, and says what it ends in. `None` where both
/// are square to the edge already.
pub(super) fn run_to_end_faces(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    graph: &BlendGraph,
    rail: &mut SpineRail,
) -> OperationResult<Option<Caps>> {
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
        end_face(model, v, sides, graph)
            .filter(|(n, _)| n.cross(&along).magnitude() > tol.angle().sin())
    });
    if faces.iter().all(Option::is_none) {
        return Ok(None);
    }

    let mut ends = [
        [first.center, first.contact_a, first.contact_b],
        [last.center, last.contact_a, last.contact_b],
    ];
    let radius = first.radius;
    let mut caps = Vec::with_capacity(2);
    for (k, face) in faces.iter().enumerate() {
        let [centre, a, b] = ends[k];
        let vertex = model
            .vertices
            .get(vertices[k])
            .ok_or_else(|| OperationError::InvalidGeometry("Edge vertex not found".to_string()))?;
        let corner = Point3::from(vertex.position);
        // Along the edge to the face, by where a point is and by a direction.
        let slide = |v: Vector3| match face {
            Some((n, _)) => slide_onto(*n, along, v),
            None => Vector3::ZERO,
        };
        let on = |p: Point3| p + slide(corner - p);
        ends[k] = [centre, on(a), on(b)];
        if let Some((_, borders)) = face {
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
    let stations: Vec<f64> = ends
        .iter()
        .flatten()
        .map(|p| (*p - ends[0][0]).dot(&along))
        .collect();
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
    Ok(caps.next().zip(caps.next()))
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

fn loop_edges(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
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
/// every edge the call bevels.
pub(super) fn run_bevel_to_end_faces(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    setbacks: [f64; 2],
    bevelled: &[EdgeId],
    trails: [&mut Vec<Point3>; 2],
) -> OperationResult<()> {
    let tol = model.tolerance;
    let Some(edge) = model.edges.get(edge_id) else {
        return Ok(());
    };
    let flat = |f: FaceId| {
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
        return Ok(());
    };
    if !straight || edge.is_loop() || !sides.into_iter().all(flat) {
        return Ok(());
    }
    let corners = [Point3::from(from.position), Point3::from(to.position)];
    let along = (corners[1] - corners[0])
        .normalize()
        .map_err(|e| OperationError::NumericalError(format!("bevel of edge {edge_id}: {e:?}")))?;
    let faces = vertices.map(|v| {
        let others = others_at(model, sides, v, edge_id);
        if others.iter().any(|e| bevelled.contains(e)) {
            return None;
        }
        flat_across(model, &others, sides)
            .filter(|(n, _)| n.cross(&along).magnitude() > tol.angle().sin())
    });
    if faces.iter().all(Option::is_none) {
        return Ok(());
    }
    for (side, trail) in trails.into_iter().enumerate() {
        let (Some(&first), Some(&last)) = (trail.first(), trail.last()) else {
            continue;
        };
        let mut ends = [first, last];
        for ((p, corner), face) in ends.iter_mut().zip(corners).zip(&faces) {
            if let Some((n, borders)) = face {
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
    Ok(())
}

/// Refuses the blend `made` in `solid` if an edge of it stands off a flat face it
/// ends on. The solid's own validation measures this on planes; a wall or a slant
/// kept as a ruled surface is flat too, and there it only warns.
pub(super) fn ends_on_flat_faces(
    model: &BRepModel,
    solid: SolidId,
    made: &[FaceId],
) -> OperationResult<()> {
    let edges: BTreeSet<EdgeId> = made.iter().flat_map(|&f| loop_edges(model, f)).collect();
    for face in faces_of(model, solid) {
        let ruled = model
            .faces
            .get(face)
            .and_then(|f| model.surfaces.get(f.surface_id))
            .filter(|s| s.as_any().is::<RuledSurface>());
        let Some(plane) = ruled.and_then(|s| effective_plane(s, &model.tolerance)) else {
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
