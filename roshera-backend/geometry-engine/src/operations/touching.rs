//! Bodies that touch along an edge and nowhere else.
//!
//! An outline may come back to a corner it has been through, as round two squares
//! that share one: what it sweeps is a body per ring, and they touch along the
//! edge over that corner. Each body keeps its own copy of the edge, as the general
//! boolean leaves two bodies that only touch.

use super::edge_classification::find_adjacent_faces;
use super::extrude::{ProfileLoop, ProfileRegion};
use super::profile_check::signed_area;
use super::{OperationError, OperationResult};
use crate::math::nurbs::NurbsCurve;
use crate::math::{Point3, Tolerance};
use crate::primitives::edge::EdgeId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::sketch2d::sketch_topology::{profile_edge_ends, ProfileEdge};
use std::collections::BTreeSet;

type Pair = [f64; 2];

fn apart(a: Pair, b: Pair) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The rings `outline` goes round between one visit to a corner and the next;
/// nothing where it is only one, or where they do not all turn one way: a ring
/// that turns back is a hole, and one body lies on both sides of the corner.
fn rings(outline: &ProfileLoop, tol: f64) -> Option<Vec<ProfileLoop>> {
    let ends: Vec<(Pair, Pair)> = match outline {
        ProfileLoop::Polygon(p) => {
            let next = p.iter().cycle().skip(1);
            p.iter().copied().zip(next.copied()).collect()
        }
        ProfileLoop::Edges(edges) => edges.iter().map(profile_edge_ends).collect::<Option<_>>()?,
    };
    let mut walked: Vec<(usize, Pair)> = Vec::new();
    let mut found: Vec<ProfileLoop> = Vec::new();
    for (i, &(from, to)) in ends.iter().enumerate() {
        walked.push((i, from));
        let Some(back) = walked.iter().position(|(_, p)| apart(*p, to) <= tol) else {
            continue;
        };
        let ring = walked.split_off(back);
        found.push(match outline {
            ProfileLoop::Polygon(_) => {
                ProfileLoop::Polygon(ring.into_iter().map(|(_, p)| p).collect())
            }
            ProfileLoop::Edges(edges) => ProfileLoop::Edges(
                ring.into_iter()
                    .filter_map(|(i, _)| edges.get(i).cloned())
                    .collect(),
            ),
        });
    }
    if !walked.is_empty() || found.len() < 2 {
        return None;
    }
    let areas: Vec<f64> = found
        .iter()
        .map(|r| signed_area(r).ok())
        .collect::<Option<_>>()?;
    let one_way = areas.iter().all(|a| *a > 0.0) || areas.iter().all(|a| *a < 0.0);
    one_way.then_some(found)
}

/// Points along a loop, close enough to say which ring a hole is in.
fn along(outline: &ProfileLoop) -> Option<Vec<Pair>> {
    const PIECES: usize = 64;
    let edges = match outline {
        ProfileLoop::Polygon(p) => return Some(p.clone()),
        ProfileLoop::Edges(edges) => edges,
    };
    let mut points = Vec::new();
    for e in edges {
        let steps = (0..PIECES).map(|k| k as f64 / PIECES as f64);
        let round = |c: &Pair, r: f64, a: f64| [c[0] + r * a.cos(), c[1] + r * a.sin()];
        match e {
            ProfileEdge::Line { start, .. } => points.push(*start),
            ProfileEdge::Circle { center, radius } => {
                points.extend(steps.map(|s| round(center, *radius, s * std::f64::consts::TAU)));
            }
            ProfileEdge::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                ccw,
            } => {
                let sweep = super::profile_check::arc_sweep(*start_angle, *end_angle, *ccw);
                points.extend(steps.map(|s| round(center, *radius, start_angle + s * sweep)));
            }
            ProfileEdge::Nurbs {
                degree,
                control_points,
                weights,
                knots,
            } => {
                let net = control_points.iter();
                let net = net.map(|p| Point3::new(p[0], p[1], 0.0)).collect();
                let w = weights.clone();
                let w = w.unwrap_or_else(|| vec![1.0; control_points.len()]);
                let curve = NurbsCurve::new(net, w, knots.clone(), *degree).ok()?;
                let (from, to) = (*knots.first()?, *knots.last()?);
                points.extend(steps.map(|s| {
                    let p = curve.evaluate(from + s * (to - from)).point;
                    [p.x, p.y]
                }));
            }
        }
    }
    Some(points)
}

fn inside(ring: &[Pair], q: Pair) -> bool {
    let next = ring.iter().cycle().skip(1);
    let crossed = ring.iter().zip(next).filter(|(a, b)| {
        (a[1] > q[1]) != (b[1] > q[1])
            && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
    });
    crossed.count() % 2 == 1
}

/// `regions` with every outline that comes back to a corner taken as the rings it
/// goes round, each with the holes in it; nothing where there is then only one,
/// or a hole is in none.
pub(super) fn bodies_of(regions: &[ProfileRegion], tol: Tolerance) -> Option<Vec<ProfileRegion>> {
    let mut found = Vec::new();
    for region in regions {
        let Some(outlines) = rings(&region.outer, tol.distance()) else {
            found.push(region.clone());
            continue;
        };
        let round: Vec<Vec<Pair>> = outlines.iter().map(along).collect::<Option<_>>()?;
        let mut holes = vec![Vec::new(); outlines.len()];
        for hole in &region.holes {
            let q = *along(hole)?.first()?;
            let ring = round.iter().position(|r| inside(r, q))?;
            holes.get_mut(ring)?.push(hole.clone());
        }
        let made = outlines.into_iter().zip(holes);
        found.extend(made.map(|(outer, holes)| ProfileRegion { outer, holes }));
    }
    (found.len() > 1).then_some(found)
}

/// Refuses to blend an edge along which the solid touches itself. Four faces meet
/// there, and no two of them are the edge's own: a round of either body's copy
/// would leave the other's where it was.
pub(super) fn refuse_shared(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
) -> OperationResult<()> {
    let near = |a: Point3, b: Point3| a.distance(&b) <= tol.distance();
    let course = |id: EdgeId| -> Option<[Point3; 3]> {
        let e = model.edges.get(id)?;
        let at = |t: f64| e.evaluate(t, &model.curves).ok();
        Some([at(0.0)?, at(0.5)?, at(1.0)?])
    };
    let chosen: Vec<(EdgeId, [Point3; 3])> = edges
        .iter()
        .filter_map(|&e| Some((e, course(e)?)))
        .collect();
    let shells = model.solids.get(solid).map(|s| s.all_shells());
    let faces = shells.into_iter().flatten();
    let faces = faces.filter_map(|s| model.shells.get(s));
    let faces = faces.flat_map(|s| s.faces.iter().copied());
    let loops = faces.filter_map(|f| model.faces.get(f));
    let loops = loops.flat_map(|f| f.all_loops());
    let loops = loops.filter_map(|l| model.loops.get(l));
    let all: BTreeSet<EdgeId> = loops.flat_map(|l| l.edges.iter().copied()).collect();
    for other in all {
        let Some([a, m, b]) = course(other) else {
            continue;
        };
        for (e, [p, q, r]) in &chosen {
            let along = near(m, *q) && (near(a, *p) && near(b, *r) || near(a, *r) && near(b, *p));
            if other == *e || !along {
                continue;
            }
            // Two copies of one edge, each with a face or with one of its faces
            // twice, are a seam that was not sewn, not a contact.
            let sides = [*e, other].map(|e| find_adjacent_faces(model, e));
            let meeting: BTreeSet<_> = sides.iter().flatten().collect();
            if sides.iter().all(|s| s.len() == 2) && meeting.len() == 4 {
                return Err(OperationError::InvalidGeometry(format!(
                    "the solid touches itself along edge {e}: four faces meet there, and there \
                     is no one corner to round or cut"
                )));
            }
        }
    }
    Ok(())
}
