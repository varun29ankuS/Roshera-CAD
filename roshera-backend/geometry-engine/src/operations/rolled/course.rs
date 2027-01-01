//! The course of a blend: its edges in turn, with the faces either side, and how it ends.

use super::flush::flush;
use super::path::{missing, wrong};
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::fillet::get_adjacent_faces;
use crate::operations::OperationResult;
use crate::primitives::boundary_mass_properties::measure_face;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Edges that go on into one another, and faces that do, turn by less than this there.
pub(super) const SMOOTH: f64 = 1e-5;

/// An edge of the rim, gone along or against its own way, and the face on its left, seen
/// from outside, and on its right.
#[derive(Clone, Copy)]
pub(super) struct Link {
    pub edge: EdgeId,
    pub forward: bool,
    pub sides: [FaceId; 2],
}

/// Edges that go on into one another smoothly.
pub(super) struct Course {
    pub links: Vec<Link>,
    pub closed: bool,
}

/// The courses `edges` make: all round a rim, or from one end to another. One ends where
/// the next edge goes off at a corner, or where the two faces are flush.
pub(super) fn courses(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
) -> OperationResult<Vec<Course>> {
    let mut left: Vec<EdgeId> = Vec::new();
    for &e in edges {
        if !left.contains(&e) {
            left.push(e);
        }
    }
    let smooth = |one: Link, next: Link| -> OperationResult<bool> {
        let (a, b) = (on(model, one, 1.0)?.1, on(model, next, 0.0)?.1);
        let smooth = a.cross(&b).magnitude() <= SMOOTH && a.dot(&b) > 0.0;
        Ok(smooth && !flush(model, one, 1.0, tol)?)
    };
    let mut out = Vec::new();
    while let Some(&first) = left.first() {
        left.remove(0);
        let mut links = vec![link(model, solid, first, true)?];
        // On from its end, then back from its start.
        for onwards in [true, false] {
            loop {
                let (first, last) = (links[0], links[links.len() - 1]);
                let (from, to) = (ends(model, first)?.0, ends(model, last)?.1);
                if from == to {
                    break;
                }
                let at = if onwards { to } else { from };
                let mut found = None;
                for (i, &id) in left.iter().enumerate() {
                    let Some(e) = model.edges.get(id) else {
                        continue;
                    };
                    if e.start_vertex != at && e.end_vertex != at {
                        continue;
                    }
                    let next = link(model, solid, id, (e.start_vertex == at) == onwards)?;
                    let goes_on = if onwards {
                        smooth(last, next)?
                    } else {
                        smooth(next, first)?
                    };
                    if goes_on {
                        found = Some((i, next));
                        break;
                    }
                }
                let Some((i, next)) = found else {
                    break;
                };
                left.remove(i);
                if onwards {
                    links.push(next);
                } else {
                    links.insert(0, next);
                }
            }
        }
        let (first, last) = (links[0], links[links.len() - 1]);
        let closed = ends(model, first)?.0 == ends(model, last)?.1
            && !(flush(model, last, 1.0, tol)? && flush(model, first, 0.0, tol)?);
        if closed && !smooth(last, first)? {
            return Err(wrong("its edges meet at a corner"));
        }
        out.push(Course { links, closed });
    }
    Ok(out)
}

pub(super) fn ends(model: &BRepModel, link: Link) -> OperationResult<(VertexId, VertexId)> {
    let e = model
        .edges
        .get(link.edge)
        .ok_or_else(|| missing("an edge"))?;
    Ok(if link.forward {
        (e.start_vertex, e.end_vertex)
    } else {
        (e.end_vertex, e.start_vertex)
    })
}

/// Whether the boundary of `face` goes the way of its edge `edge`.
pub(super) fn goes(model: &BRepModel, face: FaceId, edge: EdgeId) -> Option<bool> {
    let loops = model.faces.get(face)?.all_loops();
    loops.into_iter().find_map(|l| {
        let l = model.loops.get(l)?;
        let i = l.edges.iter().position(|&e| e == edge)?;
        l.orientations.get(i).copied()
    })
}

/// Whether the boundary of `face` that `edge` is of has it on the left, seen from outside.
/// Some of the kernel's own operations keep it the other way round, and so do some files:
/// so it is measured, and only where the face has no measure taken by the rule.
fn turns(model: &BRepModel, face: FaceId, edge: EdgeId) -> Option<bool> {
    const LOOKS: u32 = 8;
    let held = model.faces.get(face)?;
    let mut points = Vec::new();
    let mut of = None;
    for (i, l) in held.all_loops().into_iter().enumerate() {
        let l = model.loops.get(l)?;
        if l.edges.contains(&edge) {
            of = Some(i);
        }
        for e in l.edges.iter().filter_map(|&e| model.edges.get(e)) {
            let at = |i: u32| e.evaluate(f64::from(i) / f64::from(LOOKS), &model.curves);
            points.extend((0..=LOOKS).filter_map(|i| at(i).ok()));
        }
    }
    let about = *points.first()?;
    let size = points
        .iter()
        .map(|p| p.distance(&about))
        .fold(0.0, f64::max);
    match measure_face(face, model, about, size) {
        Ok(share) => share.left.get(of?).copied(),
        Err(_) => Some(held.orientation.is_forward()),
    }
}

/// `edge` gone along its own way or against it, with its faces to the left and right.
pub(super) fn link(
    model: &BRepModel,
    solid: SolidId,
    edge: EdgeId,
    forward: bool,
) -> OperationResult<Link> {
    let (a, b) = get_adjacent_faces(model, solid, edge)?;
    if a == b {
        return Err(wrong("it has one face on both sides"));
    }
    let left =
        |face: FaceId| Some((goes(model, face, edge)? == forward) == turns(model, face, edge)?);
    let sides = match (left(a), left(b)) {
        (Some(true), Some(false)) => [a, b],
        (Some(false), Some(true)) => [b, a],
        _ => return Err(wrong("its faces do not go round it opposite ways")),
    };
    Ok(Link {
        edge,
        forward,
        sides,
    })
}

/// The point `f` of the way along `link`, and the way it goes there.
pub(super) fn on(model: &BRepModel, link: Link, f: f64) -> OperationResult<(Point3, Vector3)> {
    let edge = model
        .edges
        .get(link.edge)
        .ok_or_else(|| missing("an edge"))?;
    let t = if link.forward { f } else { 1.0 - f };
    let p = edge.evaluate(t, &model.curves)?;
    let way = edge.tangent_at(t, &model.curves)?.normalize()?;
    // Along the link, whichever way the curve itself is gone.
    const STEP: f64 = 1e-3;
    let (a, b) = ((t - STEP).max(0.0), (t + STEP).min(1.0));
    let chord = edge.evaluate(b, &model.curves)? - edge.evaluate(a, &model.curves)?;
    let same = (chord.dot(&way) > 0.0) == link.forward;
    Ok((p, if same { way } else { -way }))
}

/// How a course that is not closed ends.
#[derive(Clone, Copy)]
pub(super) enum End {
    /// On a flat face square to it, which the edges `over` part from the faces to its left
    /// and right.
    Cut { on: FaceId, over: [EdgeId; 2] },
    /// On the face `on`, which the edges `over` part from the faces to its left and right:
    /// it runs on past the end of its edge and is trimmed there. Where one of those edges is
    /// blended too, on the side `with`, the two are trimmed against each other.
    Trim {
        on: FaceId,
        over: [EdgeId; 2],
        with: Option<usize>,
    },
    /// In a point, where its two faces come to touch.
    Vanishes,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Tolerance;
    use crate::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
    use crate::sketch2d::sketch_topology::ProfileEdge;
    use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4};

    /// Two arcs that touch where they meet, one gone the way the other came, are two
    /// courses: no ball rolls round a cusp.
    #[test]
    fn a_cusp_ends_a_course() {
        const SMALL: f64 = 2.5;
        let along = SMALL * FRAC_1_SQRT_2;
        let outer = vec![
            ProfileEdge::Arc {
                center: [0.0, 5.0],
                radius: 5.0,
                start_angle: -FRAC_PI_2,
                end_angle: 0.0,
                ccw: true,
            },
            ProfileEdge::Line {
                start: [5.0, 5.0],
                end: [along, SMALL + along],
            },
            ProfileEdge::Arc {
                center: [0.0, SMALL],
                radius: SMALL,
                start_angle: FRAC_PI_4,
                end_angle: -FRAC_PI_2,
                ccw: false,
            },
        ];
        let region = ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: Vec::new(),
        };
        let mut m = BRepModel::new();
        let (at, x, y) = (Point3::ORIGIN, Vector3::X, Vector3::Y);
        let tol = Tolerance::default();
        let s =
            extrude_profile_regions(&mut m, at, x, y, &[region], 4.0, None, tol).expect("a horn");
        let arcs: Vec<EdgeId> = (m.edges.iter())
            .filter(|(_, e)| {
                let p = |t| e.evaluate(t, &m.curves).expect("a point");
                let (a, b, c) = (p(0.0), p(0.5), p(1.0));
                [a, b, c].iter().all(|p| (p.z - 4.0).abs() < 1e-9)
                    && (b - a).cross(&(c - a)).magnitude() > 1e-3
            })
            .map(|(id, _)| id)
            .collect();
        assert_eq!(arcs.len(), 2);
        let found = courses(&m, s, &arcs, Tolerance::default()).expect("courses");
        let long: Vec<usize> = found.iter().map(|c| c.links.len()).collect();
        assert_eq!(long, [1, 1]);
    }
}
