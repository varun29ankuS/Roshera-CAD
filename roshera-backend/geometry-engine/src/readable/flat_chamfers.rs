//! Flat chamfers: the 45° cut along a straight edge, stated "2 × 45°".
//!
//! A chamfer round a bore or a boss is a cone and is read off its two rims
//! (`dimensions::blend_records`). One along a straight edge is a plane between
//! two others, and had no record at all: 28 of the 50 scorecard sheets lacked
//! nothing but the size of their chamfers (2026-12-27).

use super::dimensions::{edge_faces_of, face_edges, BlendCallout, BlendKind, BLEND_GEOM_TOL};
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Line;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use std::collections::HashMap;

/// Most the components of two unit normals may differ and still be the same
/// direction, and most two unit vectors' product may be and still be square.
const DIRECTION_TOL: f64 = 1e-9;

/// A flat side of the part: a point on it and its normal out of the material.
#[derive(Clone, Copy)]
struct Side {
    face: u32,
    on: Point3,
    out: Vector3,
}

/// One flat face across the corner of two others at 45° with equal legs.
struct Cut {
    face: u32,
    /// The two sides whose corner it crosses, by face id.
    sides: [Side; 2],
    out: Vector3,
    leg: f64,
    /// A point of the cut half way between its two edges.
    middle: Point3,
}

fn side(model: &BRepModel, face: u32) -> Option<Side> {
    let f = model.faces.get(face)?;
    let plane = model
        .surfaces
        .get(f.surface_id)?
        .as_any()
        .downcast_ref::<Plane>()?;
    Some(Side {
        face,
        on: plane.origin,
        out: plane.normal.normalize().ok()? * f.orientation.sign(),
    })
}

/// The middle and unit direction of a straight edge.
fn straight(model: &BRepModel, edge: u32) -> Option<(Point3, Vector3)> {
    let e = model.edges.get(edge)?;
    let curve = model.curves.get(e.curve_id)?;
    curve.as_any().downcast_ref::<Line>()?;
    let at = |t: f64| curve.point_at(t).ok();
    let (a, b) = (at(e.param_range.start)?, at(e.param_range.end)?);
    Some((a + (b - a) * 0.5, (b - a).normalize().ok()?))
}

/// The cut `face` makes, when it is one: two sides square to each other, each
/// met along a straight edge that runs the way their corner did, the face
/// between them leaning equally to both. It takes an outside corner off, fills
/// an inside one or steps from one side to the other: which way the two sides
/// face makes no difference to its size.
///
/// What it meets at its two ENDS says nothing about it. Where those ends are
/// bevelled the two bevels are square to each other and lean equally to it as
/// well, a long way apart: the direction in which the face is narrow is the
/// corner's. Along it the face may meet one side again on a step cut into it:
/// the chamfer is as wide as its two outermost edges.
fn cut(model: &BRepModel, edge_faces: &HashMap<u32, Vec<u32>>, face: u32) -> Option<Cut> {
    let own = side(model, face)?;
    let mut met: Vec<(Side, Point3, Vector3)> = Vec::new();
    for e in face_edges(model, model.faces.get(face)?) {
        let Some((middle, along)) = straight(model, e) else {
            continue;
        };
        for &f in edge_faces.get(&e).map(Vec::as_slice).unwrap_or(&[]) {
            if f != face {
                met.extend(side(model, f).map(|s| (s, middle, along)));
            }
        }
    }
    met.sort_by_key(|m| m.0.face);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    // The widest pair for each direction a corner could run in.
    let mut corners: Vec<(Vector3, Cut)> = Vec::new();
    for (i, (a, p, along_a)) in met.iter().enumerate() {
        for (b, q, along_b) in &met[i + 1..] {
            let corner = a.out.cross(&b.out);
            let runs = |d: &Vector3| d.cross(&corner).magnitude() <= DIRECTION_TOL;
            if a.out.dot(&b.out).abs() > DIRECTION_TOL
                || (a.out.dot(&own.out).abs() - half).abs() > DIRECTION_TOL
                || (b.out.dot(&own.out).abs() - half).abs() > DIRECTION_TOL
                || !runs(along_a)
                || !runs(along_b)
            {
                continue;
            }
            // From the edge on `a` to the edge on `b`: one leg square to
            // `a`, the other square to `b`.
            let across = *q - *p;
            let legs = (across.dot(&a.out).abs(), across.dot(&b.out).abs());
            let leg = 0.5 * (legs.0 + legs.1);
            if leg <= BLEND_GEOM_TOL || (legs.0 - legs.1).abs() > BLEND_GEOM_TOL {
                continue;
            }
            let across = across - corner * across.dot(&corner);
            let found = Cut {
                face,
                sides: [*a, *b],
                out: own.out,
                leg,
                middle: *p + across * 0.5,
            };
            match corners
                .iter_mut()
                .find(|(d, _)| d.cross(&corner).magnitude() <= DIRECTION_TOL)
            {
                Some((_, widest)) if widest.leg >= leg => {}
                Some((_, widest)) => *widest = found,
                None => corners.push((corner, found)),
            }
        }
    }
    corners
        .into_iter()
        .map(|(_, c)| c)
        .min_by(|a, b| a.leg.total_cmp(&b.leg))
}

/// How wide `side`'s face is, square to the corner it shares with `cut`.
fn width(model: &BRepModel, cut: &Cut, side: &Side) -> Option<f64> {
    let across = side.out.cross(&cut.out).cross(&side.out).normalize().ok()?;
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for e in face_edges(model, model.faces.get(side.face)?) {
        let edge = model.edges.get(e)?;
        for v in [edge.start_vertex, edge.end_vertex] {
            let at = Point3::from(model.vertices.get(v)?.position).dot(&across);
            (lo, hi) = (lo.min(at), hi.max(at));
        }
    }
    (lo <= hi).then_some(hi - lo)
}

/// Is `v` along a world axis?
fn square_to_world(v: Vector3) -> bool {
    v.x.abs().max(v.y.abs()).max(v.z.abs()) >= 1.0 - DIRECTION_TOL
}

/// The equal-leg flat chamfers of `solid_id`, one callout per chamfered edge.
/// Faces that meet in one plane are one chamfer, naming them all.
///
/// The callout's `axis` and `direction` -- the normals of one side and of the
/// chamfer -- span the plane its profile lies in, so the view that reads it is
/// the one looking along the edge.
pub(super) fn flat_chamfers(model: &BRepModel, solid_id: SolidId) -> Vec<BlendCallout> {
    let edge_faces = edge_faces_of(model, solid_id);
    let mut faces: Vec<u32> = edge_faces.values().flatten().copied().collect();
    faces.sort_unstable();
    faces.dedup();
    let cuts: Vec<Cut> = faces
        .iter()
        .filter_map(|&f| cut(model, &edge_faces, f))
        .collect();
    // Round an octagon every side cuts the corner of its two neighbours. The
    // sides square to the part are its sides and the others its chamfers;
    // where that does not tell them apart, the narrower is the chamfer.
    // So does a face square to the part between two slants narrower than it,
    // whatever those run into on their other side.
    let is_a_side = |c: &Cut| {
        let wide = c.leg * std::f64::consts::SQRT_2;
        c.sides.iter().any(|s| {
            let slant = square_to_world(c.out)
                && !square_to_world(s.out)
                && width(model, c, s).is_some_and(|w| w < wide);
            slant
                || cuts.iter().any(|o| {
                    o.face == s.face
                        && match (square_to_world(c.out), square_to_world(o.out)) {
                            (true, false) => true,
                            (false, true) => false,
                            _ => o.leg <= c.leg + BLEND_GEOM_TOL,
                        }
                })
        })
    };
    // One chamfer in several faces: pieces in one plane that meet along an
    // edge. Pieces that do not meet are chamfers of their own, each a place to
    // cut, though they lie in one plane (either side of a boss, or on two lugs).
    let meet = |a: &Cut, b: &Cut| {
        (a.out - b.out).magnitude() <= DIRECTION_TOL
            && edge_faces
                .values()
                .any(|f| f.contains(&a.face) && f.contains(&b.face))
    };
    let mut wholes: Vec<Vec<&Cut>> = Vec::new();
    for c in cuts.iter().filter(|c| !is_a_side(c)) {
        let (mut joined, apart): (Vec<_>, Vec<_>) = wholes
            .into_iter()
            .partition(|w| w.iter().any(|o| meet(o, c)));
        wholes = apart;
        let mut whole = joined.drain(..).flatten().collect::<Vec<_>>();
        whole.push(c);
        whole.sort_by_key(|c| c.face);
        wholes.push(whole);
    }
    wholes
        .iter()
        .filter_map(|whole| {
            let c = whole.first()?;
            let axis = c.sides[0].out;
            Some(BlendCallout {
                kind: BlendKind::Chamfer,
                value: c.leg,
                faces: whole.iter().map(|c| c.face).collect(),
                anchor: [c.middle.x, c.middle.y, c.middle.z],
                direction: [-c.out.x, -c.out.y, -c.out.z],
                axis: [axis.x, axis.y, axis.z],
            })
        })
        .collect()
}
