//! The seam of a round wall, turned about the wall's axis out of a blend's way.
//!
//! The wall's boundary goes up its seam and down it again. Where a hole lies across the
//! seam its rim is part of that boundary, and what goes along the wall's foot below the hole
//! would cut the face in two. The wall is as round anywhere: with the seam where there is no
//! hole, the hole is one like any other.

use std::collections::HashSet;

use super::join::{edge_between, Chain};
use super::path::missing;
use crate::math::{Matrix4, Point3, Tolerance, Vector3};
use crate::operations::boolean_general::solved::SolvedBranch;
use crate::operations::boolean_general::swept::SweptBranch;
use crate::operations::OperationResult;
use crate::primitives::curve::{Curve, Line, NurbsCurve};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::FaceId;
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::surface::{Cone, Cylinder, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// The boundary of a wall whose seam holes lie across.
struct Crossed {
    /// The rings it ends at, at the seam's one end and its other.
    rings: [(EdgeId, bool); 2],
    seam: Vec<EdgeId>,
    holes: Vec<Chain>,
}

/// Turns the seam of `face`, one of whose rings is `rim`, away from the holes across it, and
/// says whether there was one.
pub(super) fn turned(
    model: &mut BRepModel,
    rim: EdgeId,
    face: FaceId,
    tol: Tolerance,
) -> OperationResult<bool> {
    let Some((crossed, turn)) = planned(model, rim, face, tol) else {
        return Ok(false);
    };
    let mut ends = [0; 2];
    for ((ring, _), end) in crossed.rings.into_iter().zip(&mut ends) {
        let edge = model.edges.get(ring).ok_or_else(|| missing("a ring"))?;
        let (was, curve) = (edge.start_vertex, edge.curve_id);
        let curve = model.curves.get(curve).ok_or_else(|| missing("a curve"))?;
        let curve = curve.transform(&turn);
        let at = model.vertices.get(was).ok_or_else(|| missing("a corner"))?;
        let at = turn.transform_point(&at.point());
        *end = model.vertices.add(at.x, at.y, at.z);
        let curve = model.curves.add(curve);
        if let Some(edge) = model.edges.get_mut(ring) {
            edge.curve_id = curve;
            (edge.start_vertex, edge.end_vertex) = (*end, *end);
        }
        model.vertices.remove(was);
    }
    let [low, high] = ends.map(|v| model.vertices.get(v).map(|v| v.point()));
    let (Some(low), Some(high)) = (low, high) else {
        return Err(missing("a corner"));
    };
    let line = model.curves.add(Box::new(Line::new(low, high)));
    let seam = edge_between(model, ends, line, [0.0, 1.0], tol);
    let [one, other] = crossed.rings;
    let around = vec![one, (seam, true), other, (seam, false)];
    let around = boundary(model, around, LoopType::Outer);
    // The seam ended at the holes' corners, which are to go.
    for edge in crossed.seam {
        model.edges.remove(edge);
    }
    let mut holes = Vec::with_capacity(crossed.holes.len());
    for hole in crossed.holes {
        let hole = one_edge(model, hole, low, tol);
        holes.push(boundary(model, hole, LoopType::Inner));
    }
    let surface = model.faces.get(face).map(|f| f.surface_id);
    let surface = surface.and_then(|s| model.surfaces.get(s));
    let surface = surface
        .ok_or_else(|| missing("a surface"))?
        .transform(&turn);
    let surface = model.surfaces.add(surface);
    let held = model.faces.get_mut(face).ok_or_else(|| missing("a face"))?;
    held.surface_id = surface;
    held.outer_loop = around;
    held.inner_loops.extend(holes);
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
    Ok(true)
}

/// The curve `one` and then `next`, as one curve of their kind.
fn joined(one: &dyn Curve, next: &dyn Curve) -> Option<Box<dyn Curve>> {
    fn both<'a, T: 'static>(one: &'a dyn Curve, next: &'a dyn Curve) -> Option<(&'a T, &'a T)> {
        let next = next.as_any().downcast_ref::<T>()?;
        Some((one.as_any().downcast_ref::<T>()?, next))
    }
    if let Some((a, b)) = both::<SweptBranch>(one, next) {
        return Some(Box::new(a.joined(b)?));
    }
    if let Some((a, b)) = both::<SolvedBranch>(one, next) {
        return Some(Box::new(a.joined(b)?));
    }
    let (a, b) = both::<NurbsCurve>(one, next)?;
    Some(Box::new(a.joined(b)?))
}

/// The rim of a hole that the seam cut in pieces as one edge again, which begins at the one
/// of its corners something else ends at, as the seam of a bore through there does, or else at
/// the one farthest from `from`. As it is where they are not pieces of one curve, or
/// something else ends at two of the corners.
fn one_edge(model: &mut BRepModel, hole: Chain, from: Point3, tol: Tolerance) -> Chain {
    struct Whole {
        pieces: HashSet<EdgeId>,
        along: bool,
        curve: Box<dyn Curve>,
        start: VertexId,
        gone: Vec<VertexId>,
    }
    let made = |model: &BRepModel| -> Option<Whole> {
        let along = hole.first()?.1;
        let mut left: Vec<(EdgeId, &Edge)> = hole
            .iter()
            .map(|(id, way)| Some((*id, model.edges.get(*id).filter(|_| *way == along)?)))
            .collect::<Option<_>>()?;
        if left.len() < 2 || left.iter().any(|(_, e)| e.is_loop()) {
            return None;
        }
        let far = |v: VertexId| Some(model.vertices.get(v)?.point().distance(&from));
        let mut corners = Vec::with_capacity(left.len());
        for (_, e) in &left {
            corners.push((far(e.start_vertex)?, e.start_vertex));
        }
        let pieces: HashSet<EdgeId> = hole.iter().map(|(e, _)| *e).collect();
        let others = model.edges.iter().filter(|(id, _)| !pieces.contains(id));
        let held: HashSet<VertexId> = others
            .flat_map(|(_, e)| [e.start_vertex, e.end_vertex])
            .collect();
        let mut kept = corners.iter().map(|c| c.1).filter(|v| held.contains(v));
        let start = match (kept.next(), kept.next()) {
            (None, _) => corners.iter().max_by(|a, b| a.0.total_cmp(&b.0))?.1,
            (Some(only), None) => only,
            _ => return None,
        };
        // One after the other, from there round to there again.
        let mut at = start;
        let mut curve: Option<Box<dyn Curve>> = None;
        while !left.is_empty() {
            let next = left.iter().position(|(_, e)| e.start_vertex == at)?;
            let (_, edge) = left.swap_remove(next);
            let piece = model.curves.get(edge.curve_id)?;
            let (all, held) = (piece.parameter_range(), edge.param_range);
            let whole = all.start == held.start && all.end == held.end;
            if !whole || edge.orientation != EdgeOrientation::Forward {
                return None;
            }
            curve = Some(match curve {
                Some(so_far) => joined(so_far.as_ref(), piece)?,
                None => piece.clone_box(),
            });
            at = edge.end_vertex;
        }
        let gone: Vec<VertexId> = corners.into_iter().map(|c| c.1).collect();
        let gone: Vec<VertexId> = gone.into_iter().filter(|v| *v != start).collect();
        (at == start).then_some(Whole {
            pieces,
            along,
            curve: curve?,
            start,
            gone,
        })
    };
    let whole = made(model);
    let Some(whole) = whole else {
        return hole;
    };
    let range = whole.curve.parameter_range();
    let curve = model.curves.add(whole.curve);
    let ends = [whole.start; 2];
    let edge = edge_between(model, ends, curve, [range.start, range.end], tol);
    let loops: Vec<u32> = model.loops.iter().map(|(id, _)| id).collect();
    for id in loops {
        let Some(l) = model.loops.get_mut(id) else {
            continue;
        };
        let mut kept: Chain = Vec::with_capacity(l.edges.len());
        for (&e, &way) in l.edges.iter().zip(&l.orientations) {
            if !whole.pieces.contains(&e) {
                kept.push((e, way));
            } else if !kept.iter().any(|k| k.0 == edge) {
                kept.push((edge, way));
            }
        }
        if kept.len() < l.edges.len() {
            (l.edges, l.orientations) = kept.into_iter().unzip();
            l.invalidate_cache();
        }
    }
    for piece in whole.pieces {
        model.edges.remove(piece);
    }
    for corner in whole.gone {
        model.vertices.remove(corner);
    }
    vec![(edge, whole.along)]
}

fn boundary(model: &mut BRepModel, chain: Chain, kind: LoopType) -> u32 {
    let mut out = Loop::new(0, kind);
    for (edge, forward) in chain {
        out.add_edge(edge, forward);
    }
    model.loops.add(out)
}

/// The boundary of `face` from `rim` round, if holes lie across its seam.
fn crossed(model: &BRepModel, rim: EdgeId, face: FaceId) -> Option<Crossed> {
    let around = model.loops.get(model.faces.get(face)?.outer_loop)?;
    let sides = around.edges.iter().zip(&around.orientations);
    let mut sides: Chain = sides.map(|(e, forward)| (*e, *forward)).collect();
    let first = sides.iter().position(|(e, _)| *e == rim)?;
    sides.rotate_left(first);
    let uses = |e: EdgeId| sides.iter().filter(|s| s.0 == e).count();
    // What comes after each stretch of the seam, which ends where it began.
    let mut seam: Vec<EdgeId> = Vec::new();
    let mut after: Vec<Chain> = Vec::new();
    for &side in &sides[1..] {
        if uses(side.0) == 2 {
            seam.push(side.0);
            after.push(Vec::new());
        } else {
            after.last_mut()?.push(side);
        }
    }
    let n = seam.len() / 2;
    let there_and_back = seam.iter().eq(seam.iter().rev());
    if n < 2 || !there_and_back || !after[2 * n - 1].is_empty() {
        return None;
    }
    let [far] = after[n - 1][..] else {
        return None;
    };
    let hole = |k: usize| [&after[k][..], &after[2 * n - 2 - k][..]].concat();
    let holes: Vec<Chain> = (0..n - 1).map(hole).filter(|h| !h.is_empty()).collect();
    seam.truncate(n);
    let whole = |e: EdgeId| model.edges.get(e).is_some_and(|e| e.is_loop());
    (!holes.is_empty() && whole(rim) && whole(far.0)).then_some(Crossed {
        rings: [sides[0], far],
        seam,
        holes,
    })
}

fn planned(
    model: &BRepModel,
    rim: EdgeId,
    face: FaceId,
    tol: Tolerance,
) -> Option<(Crossed, Matrix4)> {
    const LOOKS: u32 = 32;
    let crossed = crossed(model, rim, face)?;
    let held = model.faces.get(face)?;
    let surface = model.surfaces.get(held.surface_id)?;
    let (on, axis) = about(surface)?;
    let points = |e: EdgeId, looks: u32| -> Option<Vec<Point3>> {
        let e = model.edges.get(e)?;
        let at = |i: u32| e.evaluate(f64::from(i) / f64::from(looks), &model.curves);
        (0..=looks).map(|i| at(i).ok()).collect()
    };
    // Nothing else ends at the rings' corners: they go with the seam.
    let corner = |(e, _): (EdgeId, bool)| model.edges.get(e).map(|e| e.start_vertex);
    let [low, high] = [corner(crossed.rings[0])?, corner(crossed.rings[1])?];
    let own: HashSet<EdgeId> = crossed.seam.iter().copied().collect();
    let alone = model.edges.iter().all(|(id, e)| {
        let ends = [e.start_vertex, e.end_vertex];
        let here = |v: VertexId| ends.contains(&v);
        !(here(low) || here(high)) || own.contains(&id) || crossed.rings.iter().any(|r| r.0 == id)
    });
    if !alone || low == high {
        return None;
    }

    // As far round from everything there is as it can be, from where it was.
    let start = model.vertices.get(low)?.point() - on;
    let start = (start - axis * start.dot(&axis)).normalize().ok()?;
    let side = axis.cross(&start);
    let inner = held.inner_loops.iter().filter_map(|l| model.loops.get(*l));
    let others = crossed.holes.iter().flatten().map(|h| h.0);
    let others = others.chain(inner.flat_map(|l| l.edges.iter().copied()));
    let mut angles = Vec::new();
    for e in others {
        let round = points(e, LOOKS)?.into_iter().map(|p| p - on);
        angles.extend(round.map(|p| p.dot(&side).atan2(p.dot(&start))));
    }
    angles.sort_by(f64::total_cmp);
    let first = *angles.first()? + std::f64::consts::TAU;
    let next = angles.iter().copied().skip(1).chain([first]);
    let gaps = angles.iter().zip(next);
    let (from, to) = gaps.max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))?;
    // Wider than any two places looked at on one hole.
    if to - from <= 2.0 * std::f64::consts::TAU / f64::from(LOOKS) {
        return None;
    }
    let turn = Matrix4::rotation_axis(on, axis, 0.5 * (from + to)).ok()?;

    // The rings are the same when they are turned.
    for (ring, _) in crossed.rings {
        let curve = model.curves.get(model.edges.get(ring)?.curve_id)?;
        for p in points(ring, 8)? {
            let there = turn.transform_point(&p);
            let (_, near) = curve.closest_point(&there, tol).ok()?;
            if near.distance(&there) > tol.distance() {
                return None;
            }
        }
    }
    Some((crossed, turn))
}

/// A point of the axis of a round wall, and the axis.
fn about(surface: &dyn Surface) -> Option<(Point3, Vector3)> {
    let any = surface.as_any();
    let rod = any.downcast_ref::<Cylinder>().map(|c| (c.origin, c.axis));
    rod.or_else(|| any.downcast_ref::<Cone>().map(|c| (c.apex, c.axis)))
}
