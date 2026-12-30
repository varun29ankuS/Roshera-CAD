//! A corner where every edge is chamfered, each by a distance of its own.
//!
//! On each face the two bevels beside it start in lines that meet in one point.
//! With three edges those points are joined by one flat face, as where all
//! distances are the same, unless one distance is more than the other two leave
//! room for: then that bevel reaches the face opposite its edge, cuts the lines
//! there short, and takes the corner on its own. No fourth face is made.

use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::BTreeMap;

/// Where two bevels start on the face between their edges. The edges leave the
/// corner along `along`, and the bevels start `back` from them.
pub(super) fn where_lines_meet(
    corner: Point3,
    along: [Vector3; 2],
    back: [f64; 2],
    tol: Tolerance,
) -> Option<Point3> {
    let sine = along[0].cross(&along[1]).magnitude();
    (sine > tol.parallel_threshold())
        .then(|| corner + (along[0] * back[1] + along[1] * back[0]) * (1.0 / sine))
}

/// Why a chamfer of the distances `own` that could not be made has no room: a
/// bevel starts beyond the end of an edge beside it that is chamfered too.
pub(super) fn runs_over(model: &BRepModel, own: &BTreeMap<EdgeId, f64>) -> Option<OperationError> {
    let tol = model.tolerance;
    let run = |e: EdgeId, v: VertexId| {
        let e = model.edges.get(e)?;
        let far = match (e.start_vertex == v, e.end_vertex == v) {
            (true, false) => e.end_vertex,
            (false, true) => e.start_vertex,
            _ => return None,
        };
        let at = |v: VertexId| Some(Point3::from(model.vertices.get(v)?.position));
        Some(at(far)? - at(v)?)
    };
    for (&edge, &back) in own {
        let ends = model
            .edges
            .get(edge)
            .map(|e| [e.start_vertex, e.end_vertex])?;
        for v in ends {
            for &beside in own.keys().filter(|e| **e != edge) {
                let Some((along, border)) = run(edge, v).zip(run(beside, v)) else {
                    continue;
                };
                let Ok(sine) = along.angle(&border).map(f64::sin) else {
                    continue;
                };
                let (need, length) = (back / sine, border.magnitude());
                if sine > tol.parallel_threshold() && need > length - tol.distance() {
                    return Some(super::slanted_end::no_room(beside, length, need, back));
                }
            }
        }
    }
    None
}

/// The bevel, by its place in the round, that reaches the face opposite its
/// edge, and where it cuts the lines of the next bevel and of the one after.
/// `at[i]` lies on the face between edges `i` and `i + 1`.
pub(super) fn reaches_across(
    corner: Point3,
    along: &[Vector3],
    at: &[Point3],
    tol: Tolerance,
) -> OperationResult<Option<(usize, [Point3; 2])>> {
    let n = along.len();
    let mut found = None;
    for k in 0..n {
        let across = along[k].cross(&(at[k] - at[(k + n - 1) % n]));
        let Ok(across) = across.normalize() else {
            continue;
        };
        let side = |p: Point3| (p - at[k]).dot(&across);
        let toward = side(corner).signum();
        let over = |i: usize| side(at[(k + i) % n]) * toward;
        if !(1..n - 1).any(|i| over(i) >= -tol.distance()) {
            continue;
        }
        if n > 3 || found.is_some() {
            return Err(OperationError::InvalidGeometry(format!(
                "chamfer distances too uneven for a corner of {n} edges: one bevel reaches \
                 over the others"
            )));
        }
        let from = at[(k + 1) % n];
        let cut = |i: usize| {
            let d = along[(k + i) % n];
            let rate = d.dot(&across);
            (rate.abs() > tol.parallel_threshold()).then(|| from - d * (side(from) / rate))
        };
        let Some(ends) = cut(1).zip(cut(2)) else {
            return Err(OperationError::InvalidGeometry(
                "a bevel at this corner runs along the edge opposite it".to_string(),
            ));
        };
        found = Some((k, [ends.0, ends.1]));
    }
    Ok(found)
}

/// Closes a corner one bevel takes on its own: its rim gives way to those of the
/// other two and to the edge it makes with the face opposite.
pub(super) fn close(
    model: &mut BRepModel,
    solid: SolidId,
    rim: EdgeId,
    others: [EdgeId; 2],
    opposite: FaceId,
    tol: Tolerance,
) -> OperationResult<()> {
    let torn = || OperationError::InvalidGeometry("an uneven chamfer corner is torn".to_string());
    let ends = |model: &BRepModel, e: EdgeId| -> OperationResult<[VertexId; 2]> {
        let e = model.edges.get(e).ok_or_else(torn)?;
        Ok([e.start_vertex, e.end_vertex])
    };
    // Nothing else has the rim yet.
    let bevel = super::slanted_end::faces_of(model, solid)
        .into_iter()
        .find(|&f| {
            let outer = model
                .faces
                .get(f)
                .and_then(|f| model.loops.get(f.outer_loop));
            outer.is_some_and(|l| l.edges.contains(&rim))
        });
    let bevel = bevel.ok_or_else(torn)?;
    let [from, to] = ends(model, rim)?;
    // The other end of whichever of the two rims has `v`.
    let beside = |model: &BRepModel, v: VertexId| -> OperationResult<(EdgeId, VertexId)> {
        for e in others {
            let [a, b] = ends(model, e)?;
            if a == v || b == v {
                return Ok((e, if a == v { b } else { a }));
            }
        }
        Err(torn())
    };
    let (first, p) = beside(model, from)?;
    let (last, q) = beside(model, to)?;
    if first == last {
        return Err(torn());
    }
    let mut chain = vec![(first, from), (last, q)];
    if p != q {
        let at = |v: VertexId| {
            let v = model.vertices.get(v).ok_or_else(torn)?;
            Ok::<_, OperationError>(Point3::from(v.position))
        };
        let line = crate::primitives::curve::Line::new(at(p)?, at(q)?);
        let curve = model.curves.add(Box::new(line));
        let made = Edge::new_with_tolerance_auto_range(
            0,
            p,
            q,
            curve,
            EdgeOrientation::Forward,
            tol.distance(),
        );
        let made = model.edges.add(made);
        chain.insert(1, (made, p));
        fill_gap(model, opposite, made, [p, q])?;
    }
    let mut walk = Vec::with_capacity(chain.len());
    for (e, starts) in chain {
        walk.push((e, ends(model, e)?[0] == starts));
    }
    let outer = model.faces.get(bevel).ok_or_else(torn)?.outer_loop;
    let l = model.loops.get_mut(outer).ok_or_else(torn)?;
    let i = l.edges.iter().position(|&e| e == rim).ok_or_else(torn)?;
    if !l.orientations[i] {
        walk.reverse();
        walk.iter_mut().for_each(|(_, forward)| *forward ^= true);
    }
    l.edges.splice(i..=i, walk.iter().map(|w| w.0));
    l.orientations.splice(i..=i, walk.iter().map(|w| w.1));
    l.invalidate_cache();
    model.edges.remove(rim);
    whole_plane(model, bevel, tol)?;
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, bevel);
    Ok(())
}

/// Gives a flat bevel the plane it lies in for a surface: it now goes on past the
/// four corners it was made between.
fn whole_plane(model: &mut BRepModel, bevel: FaceId, tol: Tolerance) -> OperationResult<()> {
    let torn = || OperationError::InvalidGeometry("an uneven chamfer corner is torn".to_string());
    let face = model.faces.get(bevel).ok_or_else(torn)?;
    let surface = model.surfaces.get(face.surface_id).ok_or_else(torn)?;
    let plane = super::spine_solver::effective_plane(surface, &tol).ok_or_else(torn)?;
    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
    let outward = surface.normal_at(0.5 * (u0 + u1), 0.5 * (v0 + v1))? * face.orientation.sign();
    let orientation = super::orientation::orient_face_for_outward_at(&plane, outward, 0.0, 0.0)?;
    let surface = model.surfaces.add(Box::new(plane));
    let face = model.faces.get_mut(bevel).ok_or_else(torn)?;
    face.surface_id = surface;
    face.orientation = orientation;
    Ok(())
}

/// Puts an edge between `ends` into the boundary of `face` where that stops at
/// one of them and goes on from the other.
fn fill_gap(
    model: &mut BRepModel,
    face: FaceId,
    edge: EdgeId,
    ends: [VertexId; 2],
) -> OperationResult<()> {
    let torn = || OperationError::InvalidGeometry("an uneven chamfer corner is torn".to_string());
    let loops = model.faces.get(face).ok_or_else(torn)?.all_loops();
    for id in loops {
        let Some(l) = model.loops.get(id) else {
            continue;
        };
        let n = l.edges.len();
        let run = |i: usize| {
            let e = model.edges.get(l.edges[i])?;
            Some(if l.orientations[i] {
                [e.start_vertex, e.end_vertex]
            } else {
                [e.end_vertex, e.start_vertex]
            })
        };
        let gap = (0..n).find_map(|i| {
            let (stops, goes_on) = (run(i)?[1], run((i + 1) % n)?[0]);
            if [stops, goes_on] == ends {
                Some((i + 1, true))
            } else if [goes_on, stops] == ends {
                Some((i + 1, false))
            } else {
                None
            }
        });
        if let Some((i, forward)) = gap {
            let l = model.loops.get_mut(id).ok_or_else(torn)?;
            l.edges.insert(i, edge);
            l.orientations.insert(i, forward);
            l.invalidate_cache();
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
            return Ok(());
        }
    }
    Err(torn())
}
