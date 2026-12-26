//! What a fillet takes of a flat face, against the holes in that face.
//!
//! The strip along an edge, or the piece at a corner, is a polygon in the face's
//! plane. A hole is in the way when its boundary meets the polygon or lies in it.
//! Straight edges and circles are met exactly; any other curve is looked at in
//! short chords.

use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Circle};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::{Face, FaceId};
use crate::primitives::r#loop::LoopId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use std::f64::consts::TAU;

/// Whether a boundary runs with its face on the left seen from outside. Faces in
/// a model may have theirs either way, so it is measured: by the area it goes
/// round (an outer boundary turns left, a hole's turns right). `None` when that
/// area has no part along the face's normal, or the face is not flat.
pub(super) fn face_on_left(model: &BRepModel, f: &Face, id: LoopId) -> Option<bool> {
    let l = model.loops.get(id)?;
    let mut points = Vec::with_capacity(2 * l.edges.len());
    for (&e, &forward) in l.edges.iter().zip(&l.orientations) {
        let e = model.edges.get(e)?;
        for t in if forward { [0.0, 0.5] } else { [1.0, 0.5] } {
            points.push(e.evaluate(t, &model.curves).ok()?);
        }
    }
    let first = *points.first()?;
    let (mut area, mut size) = (Vector3::ZERO, 0.0_f64);
    for w in points.windows(2) {
        let part = (w[0] - first).cross(&(w[1] - first));
        area = area + part;
        size += part.magnitude();
    }
    let plane = model
        .surfaces
        .get(f.surface_id)?
        .as_any()
        .downcast_ref::<Plane>()?;
    let turn = area.dot(&plane.normal) * f.orientation.sign();
    // Below what summing the parts can lose, the sign says nothing.
    (turn.abs() > 1e-12 * size).then_some((turn > 0.0) == (id == f.outer_loop))
}

/// The unit direction in the plane of `face`, square to its straight edge `edge`
/// (which runs along `along`), that leads into the face.
pub(super) fn into_face(
    model: &BRepModel,
    face: FaceId,
    edge: EdgeId,
    along: Vector3,
) -> Option<Vector3> {
    let f = model.faces.get(face)?;
    let plane = model.surfaces.get(f.surface_id)?;
    let normal = plane.as_any().downcast_ref::<Plane>()?.normal * f.orientation.sign();
    let (id, at) = f
        .all_loops()
        .into_iter()
        .find_map(|id| Some((id, model.loops.get(id)?.find_edge(edge)?)))?;
    let forward = model.loops.get(id)?.orientations.get(at).copied()?;
    let left = face_on_left(model, f, id)? == forward;
    let across = normal.cross(&along).normalize().ok()?;
    Some(if left { across } else { -across })
}

type P = [f64; 2];

fn minus(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// Whether two segments share a point.
fn segments_meet(a: P, b: P, c: P, d: P) -> bool {
    let side = |p: P, q: P, r: P| cross(minus(q, p), minus(r, p));
    let within = |p: P, q: P, r: P| dot(minus(p, r), minus(q, r)) <= 0.0;
    let (d1, d2) = (side(c, d, a), side(c, d, b));
    let (d3, d4) = (side(a, b, c), side(a, b, d));
    (d1 * d2 < 0.0 && d3 * d4 < 0.0)
        || (d1 == 0.0 && within(c, d, a))
        || (d2 == 0.0 && within(c, d, b))
        || (d3 == 0.0 && within(a, b, c))
        || (d4 == 0.0 && within(a, b, d))
}

/// Whether `p` lies inside `polygon`: it goes round `p`.
fn goes_round(polygon: &[P], p: P) -> bool {
    let mut turns = 0i32;
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let left = cross(minus(b, a), minus(p, a)) > 0.0;
        if a[1] <= p[1] && b[1] > p[1] && left {
            turns += 1;
        } else if a[1] > p[1] && b[1] <= p[1] && !left {
            turns -= 1;
        }
    }
    turns != 0
}

/// An arc in the plane: centre, radius, angle it starts at and its turn.
struct Round {
    centre: P,
    radius: f64,
    from: f64,
    turn: f64,
}

impl Round {
    fn at(&self, t: f64) -> P {
        let (s, c) = (self.from + self.turn * t).sin_cos();
        [
            self.centre[0] + self.radius * c,
            self.centre[1] + self.radius * s,
        ]
    }

    fn meets(&self, a: P, b: P) -> bool {
        let (d, f) = (minus(b, a), minus(a, self.centre));
        let (qa, qb) = (dot(d, d), dot(d, f));
        let gap = qb * qb - qa * (dot(f, f) - self.radius * self.radius);
        if qa == 0.0 || gap < 0.0 {
            return false;
        }
        [-gap.sqrt(), gap.sqrt()].into_iter().any(|root| {
            let t = (root - qb) / qa;
            let p = [f[0] + d[0] * t, f[1] + d[1] * t];
            let on = (p[1].atan2(p[0]) - self.from) * self.turn.signum();
            (0.0..=1.0).contains(&t) && on.rem_euclid(TAU) <= self.turn.abs()
        })
    }
}

/// Whether a boundary of `face` other than the ones holding an edge of `own`
/// meets the area inside `outline`, a polygon in the face's plane.
pub(super) fn hole_under(
    model: &BRepModel,
    face: FaceId,
    own: &[EdgeId],
    outline: &[Point3],
) -> bool {
    /// Chords a curve that is neither straight nor round is looked at in.
    const CHORDS: usize = 64;
    let Some(f) = model.faces.get(face) else {
        return false;
    };
    let Some(normal) = model
        .surfaces
        .get(f.surface_id)
        .and_then(|s| s.as_any().downcast_ref::<Plane>())
        .map(|p| p.normal)
    else {
        return false;
    };
    let Some(&origin) = outline.first() else {
        return false;
    };
    let x = normal.perpendicular();
    let y = normal.cross(&x);
    let flat = |p: Point3| -> P { [(p - origin).dot(&x), (p - origin).dot(&y)] };
    let polygon: Vec<P> = outline.iter().map(|&p| flat(p)).collect();
    let sides = || (0..polygon.len()).map(|i| (polygon[i], polygon[(i + 1) % polygon.len()]));

    let in_the_way = |e: EdgeId| -> Option<bool> {
        let edge = model.edges.get(e)?;
        let curve = model.curves.get(edge.curve_id)?;
        let point = |t: f64| edge.evaluate(t, &model.curves).ok().map(flat);
        let start = point(0.0)?;
        if goes_round(&polygon, start) {
            return Some(true);
        }
        let any = curve.as_any();
        let arc = any
            .downcast_ref::<Arc>()
            .or_else(|| any.downcast_ref::<Circle>().map(Circle::arc));
        if let Some(arc) = arc {
            let centre = flat(arc.center);
            // The turn seen in this frame, over the part of the arc the edge is.
            let hand = arc.normal.dot(&normal).signum();
            let part = edge.param_range.end - edge.param_range.start;
            let p = minus(start, centre);
            let forward = edge.orientation == crate::primitives::edge::EdgeOrientation::Forward;
            let round = Round {
                centre,
                radius: arc.radius,
                from: p[1].atan2(p[0]),
                turn: arc.sweep_angle * part * hand * if forward { 1.0 } else { -1.0 },
            };
            return Some(sides().any(|(a, b)| round.meets(a, b)));
        }
        let chords = if curve.is_linear(model.tolerance) {
            1
        } else {
            CHORDS
        };
        let mut last = start;
        for k in 1..=chords {
            let here = point(k as f64 / chords as f64)?;
            if sides().any(|(a, b)| segments_meet(last, here, a, b)) || goes_round(&polygon, here) {
                return Some(true);
            }
            last = here;
        }
        Some(false)
    };
    f.all_loops()
        .into_iter()
        .filter_map(|id| model.loops.get(id))
        .filter(|l| !own.iter().any(|e| l.edges.contains(e)))
        .any(|l| l.edges.iter().any(|&e| in_the_way(e).unwrap_or(false)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_round_meets_a_segment_only_where_both_are() {
        let half = Round {
            centre: [0.0, 0.0],
            radius: 1.0,
            from: 0.0,
            turn: std::f64::consts::PI,
        };
        assert!(half.meets([-2.0, 0.5], [2.0, 0.5]));
        assert!(!half.meets([-2.0, -0.5], [2.0, -0.5]));
        assert!(!half.meets([-0.5, 0.5], [0.5, 0.5]));
        assert!(half.meets([0.0, 0.5], [0.0, 1.5]));
        let end = half.at(1.0);
        assert!((end[0] + 1.0).abs() < 1e-15 && end[1].abs() < 1e-15);
        let back = Round { turn: -1.0, ..half };
        assert!(back.meets([0.5, -0.5], [1.0, -0.5]));
        assert!(!back.meets([0.5, 0.5], [1.0, 0.5]));
    }

    #[test]
    fn segments_meet_at_ends_and_crossings() {
        let (o, x) = ([0.0, 0.0], [2.0, 0.0]);
        assert!(segments_meet(o, x, [1.0, -1.0], [1.0, 1.0]));
        assert!(segments_meet(o, x, [1.0, 0.0], [1.0, 1.0]));
        assert!(!segments_meet(o, x, [1.0, 0.1], [1.0, 1.0]));
        assert!(!segments_meet(o, x, [3.0, 0.0], [4.0, 0.0]));
        let square = [o, x, [2.0, 2.0], [0.0, 2.0]];
        assert!(goes_round(&square, [1.0, 1.0]) && !goes_round(&square, [3.0, 1.0]));
    }
}
