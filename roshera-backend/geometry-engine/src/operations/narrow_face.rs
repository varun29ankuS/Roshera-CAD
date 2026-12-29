//! Faces a round leaves nothing of.
//!
//! Between two named edges a face can be too narrow for both rounds. Then one
//! ball bridges it, resting on the faces either side, as if those had run on to
//! meet in one edge: so that edge is made first, and rounded. And two rounds
//! that take just all of the face between them touch along one line: the strip
//! of no width between is taken out, and they meet there.

use super::spine_solver::effective_plane;
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance};
use crate::primitives::curve::{Line, ParameterRange};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::r#loop::LoopId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Takes out every flat face between two of `edges` that rounds of one `radius`
/// along both would cross on, and runs the flat faces beside it on to meet in
/// one edge. Each of these goes by the name of the first of the two; given back
/// are the edges that are gone, each with the one that stands for it.
pub(super) fn swallow(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    radius: &dyn Fn(EdgeId) -> Option<f64>,
    tol: Tolerance,
) -> OperationResult<Vec<(EdgeId, EdgeId)>> {
    let mut gone: Vec<(EdgeId, EdgeId)> = Vec::new();
    loop {
        let named: Vec<EdgeId> = edges
            .iter()
            .copied()
            .filter(|e| gone.iter().all(|(g, _)| g != e))
            .collect();
        let found = super::slanted_end::faces_of(model, solid)
            .into_iter()
            .find_map(|f| Bridged::read(model, solid, f, &named, radius, tol));
        let Some(face) = found else {
            return Ok(gone);
        };
        gone.push((face.long[1], face.long[0]));
        face.take_out(model, solid, tol)?;
    }
}

/// A flat face with four straight sides, two of them named and opposite, and
/// where the faces beside those meet.
struct Bridged {
    face: FaceId,
    /// The two named sides, and the two between: `ends[i]` joins `corners[i]`.
    long: [EdgeId; 2],
    ends: [EdgeId; 2],
    /// At each end, the corner on the first named side and that on the second.
    corners: [[VertexId; 2]; 2],
    meets: [Point3; 2],
}

impl Bridged {
    fn read(
        model: &BRepModel,
        solid: SolidId,
        face: FaceId,
        named: &[EdgeId],
        radius: &dyn Fn(EdgeId) -> Option<f64>,
        tol: Tolerance,
    ) -> Option<Self> {
        let f = model.faces.get(face).filter(|f| f.inner_loops.is_empty())?;
        let sides: [EdgeId; 4] = model
            .loops
            .get(f.outer_loop)?
            .edges
            .as_slice()
            .try_into()
            .ok()?;
        let [a, b, c, d] = sides;
        let (long, ends) = match sides.map(|e| named.contains(&e)) {
            [true, false, true, false] => ([a, c], [b, d]),
            [false, true, false, true] => ([b, d], [a, c]),
            _ => return None,
        };
        let vertices = |e: EdgeId| model.edges.get(e).map(|e| [e.start_vertex, e.end_vertex]);
        let shared = |e: EdgeId, g: EdgeId| {
            let (e, g) = (vertices(e)?, vertices(g)?);
            e.into_iter().find(|v| g.contains(v))
        };
        let mut corners = [[0; 2]; 2];
        for (pair, end) in corners.iter_mut().zip(ends) {
            for (v, side) in pair.iter_mut().zip(long) {
                *v = shared(end, side)?;
            }
        }
        // Straight edges and flat faces all round, three of each at a corner.
        let around = super::slanted_end::faces_of(model, solid);
        for v in corners.into_iter().flatten() {
            let here = edges_at(model, &around, v);
            if here.len() != 3 || !here.iter().all(|&e| straight(model, e, tol)) {
                return None;
            }
        }
        let flat = |f: FaceId| -> Option<Plane> {
            let face = model.faces.get(f)?;
            let mut plane = effective_plane(model.surfaces.get(face.surface_id)?, &tol)?;
            plane.normal = plane.normal * face.orientation.sign();
            Some(plane)
        };
        let beyond = |e: EdgeId| -> Option<Plane> {
            let (f, g) = super::fillet::get_adjacent_faces_safe(model, e).ok()?;
            flat(if f == face { g } else { f })
        };
        let narrow = flat(face)?;
        let beside = [beyond(long[0])?, beyond(long[1])?];
        let caps = [beyond(ends[0])?, beyond(ends[1])?];
        let at = |v: VertexId| model.vertices.get(v).map(|v| Point3::from(v.position));

        // One ball, so one radius.
        let radius = radius(long[0]).filter(|r| radius(long[1]) == Some(*r))?;
        // What the two rounds take of the face, against how wide it is.
        let mut taken = 0.0;
        let mut raised = [true; 2];
        for (k, plane) in beside.iter().enumerate() {
            let turn = narrow.normal.dot(&plane.normal).clamp(-1.0, 1.0).acos();
            taken += radius * (0.5 * turn).tan();
            let inward = at(corners[0][1 - k])? - at(corners[0][k])?;
            raised[k] = plane.normal.dot(&inward) < 0.0;
        }
        if raised[0] != raised[1] {
            return None;
        }
        let run = (at(corners[1][0])? - at(corners[0][0])?).normalize().ok()?;
        for [p, q] in corners {
            let across = at(q)? - at(p)?;
            let width = (across - run * across.dot(&run)).magnitude();
            if !(taken > width + tol.distance()) {
                return None;
            }
        }

        // The faces beside have to meet past this one, on the side the corner is.
        let out = if raised[0] { 1.0 } else { -1.0 };
        let mut meets = [Point3::ORIGIN; 2];
        for (p, cap) in meets.iter_mut().zip(&caps) {
            *p = meet([&beside[0], &beside[1], cap], tol)?;
            if (*p - narrow.origin).dot(&narrow.normal) * out <= 0.0 {
                return None;
            }
        }
        Some(Bridged {
            face,
            long,
            ends,
            corners,
            meets,
        })
    }

    fn take_out(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        tol: Tolerance,
    ) -> OperationResult<()> {
        for (&[kept, gone], p) in self.corners.iter().zip(&self.meets) {
            merge(model, solid, gone, kept);
            if !model.vertices.set_position(kept, p.x, p.y, p.z) {
                return Err(missing("a corner"));
            }
        }
        for e in self.ends {
            drop_edge(model, solid, e);
        }
        one_edge(model, solid, self.long)?;
        drop_face(model, solid, self.face);
        // The edges that ended at the corners run on to where the faces meet.
        let around = super::slanted_end::faces_of(model, solid);
        for [kept, _] in self.corners {
            for id in edges_at(model, &around, kept) {
                let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
                let ends = [edge.start_vertex, edge.end_vertex];
                let [Some(a), Some(b)] = ends.map(|v| model.vertices.get(v)) else {
                    return Err(missing("a corner"));
                };
                let (a, b) = (Point3::from(a.position), Point3::from(b.position));
                if a.distance(&b) <= tol.distance() {
                    return Err(missing("room for the edges beside it"));
                }
                let line = model.curves.add(Box::new(Line::new(a, b)));
                if let Some(edge) = model.edges.get_mut(id) {
                    edge.curve_id = line;
                    edge.param_range = ParameterRange::new(0.0, 1.0);
                }
            }
        }
        for f in around {
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, f);
        }
        Ok(())
    }
}

fn straight(model: &BRepModel, edge: EdgeId, tol: Tolerance) -> bool {
    let curve = model.edges.get(edge).map(|e| e.curve_id);
    curve
        .and_then(|c| model.curves.get(c))
        .is_some_and(|c| c.is_linear(tol))
}

/// The one point on three planes.
fn meet(planes: [&Plane; 3], tol: Tolerance) -> Option<Point3> {
    let [a, b, c] = planes.map(|p| p.normal);
    let volume = a.dot(&b.cross(&c));
    if volume.abs() <= tol.angle().sin() {
        return None;
    }
    // Measured from the first plane's own origin, so nothing large cancels.
    let from = planes[0].origin;
    let [h, k] = [planes[1], planes[2]].map(|p| (p.origin - from).dot(&p.normal));
    Some(from + (c.cross(&a) * h + a.cross(&b) * k) / volume)
}

/// Takes out the faces of no width that the blends `made` left between them:
/// two sides that are the same line, and nothing else longer than the tolerance.
pub(super) fn close_strips(
    model: &mut BRepModel,
    solid: SolidId,
    made: &[FaceId],
) -> OperationResult<()> {
    let tol = model.tolerance;
    let beside: Vec<EdgeId> = made.iter().flat_map(|&f| loop_edges(model, f)).collect();
    for face in super::slanted_end::faces_of(model, solid) {
        let sides = loop_edges(model, face);
        if made.contains(&face) || !sides.iter().any(|e| beside.contains(e)) {
            continue;
        }
        let (short, long): (Vec<EdgeId>, Vec<EdgeId>) = sides
            .into_iter()
            .partition(|&e| length(model, e, tol).is_some_and(|l| l < tol.distance()));
        let [a, b] = long[..] else { continue };
        if !same_line(model, a, b, tol) {
            continue;
        }
        for e in short {
            if let Some([s, t]) = model.edges.get(e).map(|e| [e.start_vertex, e.end_vertex]) {
                if s != t {
                    merge(model, solid, t, s);
                }
            }
            drop_edge(model, solid, e);
        }
        one_edge(model, solid, [a, b])?;
        drop_face(model, solid, face);
    }
    Ok(())
}

fn length(model: &BRepModel, edge: EdgeId, tol: Tolerance) -> Option<f64> {
    model
        .edges
        .get(edge)?
        .compute_arc_length(&model.curves, tol)
        .ok()
}

fn same_line(model: &BRepModel, a: EdgeId, b: EdgeId, tol: Tolerance) -> bool {
    const LOOKS: usize = 8;
    let (Some(ea), Some(eb)) = (model.edges.get(a), model.edges.get(b)) else {
        return false;
    };
    let Some(curve) = model.curves.get(eb.curve_id) else {
        return false;
    };
    (0..=LOOKS).all(|i| {
        ea.evaluate(i as f64 / LOOKS as f64, &model.curves)
            .and_then(|p| Ok((p, curve.closest_point(&p, tol)?.1)))
            .is_ok_and(|(p, q)| p.distance(&q) <= tol.distance())
    })
}

fn loop_edges(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    let loops = model.faces.get(face).map(|f| f.all_loops());
    loops
        .into_iter()
        .flatten()
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}

/// The edges of `faces` that end at `vertex`.
fn edges_at(model: &BRepModel, faces: &[FaceId], vertex: VertexId) -> Vec<EdgeId> {
    let mut found: Vec<EdgeId> = faces
        .iter()
        .flat_map(|&f| loop_edges(model, f))
        .filter(|&e| {
            model
                .edges
                .get(e)
                .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn loops_of(model: &BRepModel, solid: SolidId) -> Vec<LoopId> {
    super::slanted_end::faces_of(model, solid)
        .into_iter()
        .filter_map(|f| model.faces.get(f))
        .flat_map(|f| f.all_loops())
        .collect()
}

/// Ends at `kept` every edge that ends at `gone`.
fn merge(model: &mut BRepModel, solid: SolidId, gone: VertexId, kept: VertexId) {
    let around = super::slanted_end::faces_of(model, solid);
    for id in edges_at(model, &around, gone) {
        if let Some(e) = model.edges.get_mut(id) {
            for v in [&mut e.start_vertex, &mut e.end_vertex] {
                if *v == gone {
                    *v = kept;
                }
            }
        }
    }
    model.vertices.remove(gone);
}

fn drop_edge(model: &mut BRepModel, solid: SolidId, edge: EdgeId) {
    for id in loops_of(model, solid) {
        if let Some(l) = model.loops.get_mut(id) {
            while let Some(i) = l.edges.iter().position(|&e| e == edge) {
                l.remove_edge(i);
            }
        }
    }
    model.edges.remove(edge);
}

/// Puts the first of two edges with the same ends where the second is.
fn one_edge(
    model: &mut BRepModel,
    solid: SolidId,
    [kept, gone]: [EdgeId; 2],
) -> OperationResult<()> {
    let [Some(k), Some(g)] = [kept, gone].map(|e| model.edges.get(e)) else {
        return Err(missing("an edge"));
    };
    let ends = [k, g].map(|e| [e.start_vertex, e.end_vertex]);
    let same = ends[0] == ends[1];
    if !same && ends[0] != [ends[1][1], ends[1][0]] {
        return Err(missing("ends its two sides share"));
    }
    for id in loops_of(model, solid) {
        let Some(l) = model.loops.get_mut(id) else {
            continue;
        };
        for (e, way) in l.edges.iter_mut().zip(l.orientations.iter_mut()) {
            if *e == gone {
                *e = kept;
                *way = *way == same;
            }
        }
        l.invalidate_cache();
    }
    model.edges.remove(gone);
    Ok(())
}

fn drop_face(model: &mut BRepModel, solid: SolidId, face: FaceId) {
    let shells = model.solids.get(solid).map(|s| s.all_shells());
    for id in shells.into_iter().flatten() {
        if let Some(shell) = model.shells.get_mut(id) {
            shell.faces.retain(|f| *f != face);
        }
    }
    for l in model
        .faces
        .get(face)
        .map(|f| f.all_loops())
        .unwrap_or_default()
    {
        model.loops.remove(l);
    }
    model.faces.remove(face);
    super::delete::purge_face_sidecars(model, face);
}

fn missing(what: &str) -> OperationError {
    OperationError::InvalidGeometry(format!("a face the round takes all of, without {what}"))
}
