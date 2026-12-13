//! Fold detection for dimension edits.
//!
//! A sketch's constraints often leave a mirror choice open: three
//! distances fix a triangle's shape but not which way it turns, an
//! unsigned point-to-line distance does not say which side of the line,
//! a tangency does not say which side the circle touches from. A solve
//! after a dimension edit can land on the other choice -- the triangle
//! turned over, the hole on the wrong side of its edge -- and still
//! satisfy every constraint. That is a different design, not the edited
//! one, so the edit is refused rather than shown as if it were the
//! user's.
//!
//! [`orientations`] records the open choices a sketch has made, with
//! the constraints that leave each open; [`flipped`] names the
//! constraints whose choice a later configuration has turned the other
//! way. The idea follows SolidCraft's `orients` / `senses` / `folded`
//! (solidcraft-sketch `solver.rs`, MIT OR Apache-2.0); this is an
//! implementation on Roshera's sketch structures, not a copy.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::constraints::{
    ConstraintId, ConstraintType, DimensionalConstraint, EntityRef, GeometricConstraint,
};
use super::line2d::LineGeometry;
use super::point2d::{Point2d, Point2dId, Vector2d};
use super::sketch::Sketch;

/// More triangles than this are not tracked: the scan is quadratic in a
/// point's distance count, and a sketch with this many distance
/// triangles is past what one edit's check should cost.
const MAX_TRIANGLES: usize = 4096;

/// A choice the constraints leave open, read from a configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// Three points whose pairwise distances are all dimensioned: the
    /// way the triangle turns.
    Triangle([Point2dId; 3]),
    /// A point dimensioned from a line: its side of the line.
    PointLine(Point2dId, EntityRef),
    /// A circle or arc tangent to a line: its centre's side.
    RoundLine(EntityRef, EntityRef),
    /// Two circles or arcs tangent: one inside the other, or apart.
    RoundRound(EntityRef, EntityRef),
}

/// One open choice, the way the recorded configuration took it, and the
/// constraints that leave it open.
#[derive(Debug, Clone)]
pub struct Orientation {
    choice: Choice,
    sense: bool,
    constraints: Vec<ConstraintId>,
}

/// Every open choice the sketch's current configuration has made, with
/// the constraints that leave each open. A degenerate configuration (a
/// flat triangle, a point on its line) has made no choice and is left
/// out.
pub fn orientations(sketch: &Sketch) -> Vec<Orientation> {
    let mut out = Vec::new();
    let constraints = sketch.all_constraints();

    // Coincident points are one point for a triangle's corners.
    let mut rep: BTreeMap<Point2dId, Point2dId> = BTreeMap::new();
    for c in &constraints {
        if let (
            ConstraintType::Geometric(GeometricConstraint::Coincident),
            [EntityRef::Point(a), EntityRef::Point(b)],
        ) = (&c.constraint_type, c.entities.as_slice())
        {
            let (ra, rb) = (find(&rep, *a), find(&rep, *b));
            if ra != rb {
                let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
                rep.insert(hi, lo);
            }
        }
    }

    let mut edges: BTreeMap<(Point2dId, Point2dId), ConstraintId> = BTreeMap::new();
    for c in &constraints {
        let (ConstraintType::Dimensional(DimensionalConstraint::Distance(_)), entities) =
            (&c.constraint_type, c.entities.as_slice())
        else {
            continue;
        };
        let choice = match entities {
            [EntityRef::Point(a), EntityRef::Point(b)] => {
                let (ra, rb) = (find(&rep, *a), find(&rep, *b));
                if ra != rb {
                    edges.entry(ordered(ra, rb)).or_insert(c.id);
                }
                None
            }
            [EntityRef::Point(p), line @ EntityRef::Line(_)]
            | [line @ EntityRef::Line(_), EntityRef::Point(p)] => {
                Some(Choice::PointLine(*p, *line))
            }
            _ => None,
        };
        if let Some(choice) = choice {
            push(sketch, &mut out, choice, vec![c.id]);
        }
    }
    for c in &constraints {
        if let (ConstraintType::Geometric(GeometricConstraint::Tangent), [a, b]) =
            (&c.constraint_type, c.entities.as_slice())
        {
            let choice = match (a, b) {
                (EntityRef::Line(_), r) | (r, EntityRef::Line(_)) if r.is_round() => {
                    let line = if matches!(a, EntityRef::Line(_)) {
                        *a
                    } else {
                        *b
                    };
                    Some(Choice::RoundLine(*r, line))
                }
                (a, b) if a.is_round() && b.is_round() => Some(Choice::RoundRound(*a, *b)),
                _ => None,
            };
            if let Some(choice) = choice {
                push(sketch, &mut out, choice, vec![c.id]);
            }
        }
    }

    // Triangles: a pair of edges sharing a corner, closed by a third.
    let mut neighbours: BTreeMap<Point2dId, BTreeSet<Point2dId>> = BTreeMap::new();
    for &(a, b) in edges.keys() {
        neighbours.entry(a).or_default().insert(b);
        neighbours.entry(b).or_default().insert(a);
    }
    let mut triangles = 0usize;
    'scan: for (&p, around) in &neighbours {
        for &q in around.range(p..).skip_while(|&&q| q == p) {
            for &r in around.range(q..).skip_while(|&&r| r == q) {
                let (Some(&pq), Some(&pr), Some(&qr)) = (
                    edges.get(&ordered(p, q)),
                    edges.get(&ordered(p, r)),
                    edges.get(&ordered(q, r)),
                ) else {
                    continue;
                };
                push(
                    sketch,
                    &mut out,
                    Choice::Triangle([p, q, r]),
                    vec![pq, pr, qr],
                );
                triangles += 1;
                if triangles >= MAX_TRIANGLES {
                    break 'scan;
                }
            }
        }
    }
    out
}

/// The constraints whose open choice `sketch` now takes the other way
/// from `recorded`, each named once, in the order recorded. A choice the
/// configuration no longer makes (gone degenerate, an entity deleted)
/// is not counted as turned.
pub fn flipped(sketch: &Sketch, recorded: &[Orientation]) -> Vec<ConstraintId> {
    let mut seen: HashSet<ConstraintId> = HashSet::new();
    let mut out = Vec::new();
    for o in recorded {
        if sense(sketch, o.choice).is_some_and(|now| now != o.sense) {
            for id in &o.constraints {
                if seen.insert(*id) {
                    out.push(*id);
                }
            }
        }
    }
    out
}

fn push(
    sketch: &Sketch,
    out: &mut Vec<Orientation>,
    choice: Choice,
    constraints: Vec<ConstraintId>,
) {
    if let Some(sense) = sense(sketch, choice) {
        out.push(Orientation {
            choice,
            sense,
            constraints,
        });
    }
}

fn find(rep: &BTreeMap<Point2dId, Point2dId>, mut p: Point2dId) -> Point2dId {
    while let Some(&up) = rep.get(&p) {
        p = up;
    }
    p
}

fn ordered(a: Point2dId, b: Point2dId) -> (Point2dId, Point2dId) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Which way the configuration takes a choice; `None` where it makes
/// none (degenerate) or an entity is gone.
fn sense(sketch: &Sketch, choice: Choice) -> Option<bool> {
    match choice {
        Choice::Triangle([p, q, r]) => {
            let (p, q, r) = (point(sketch, p)?, point(sketch, q)?, point(sketch, r)?);
            let u = Vector2d::new(q.x - p.x, q.y - p.y);
            let v = Vector2d::new(r.x - p.x, r.y - p.y);
            decided(u.x * v.y - u.y * v.x, u.magnitude() * v.magnitude())
        }
        Choice::PointLine(p, line) => {
            let p = point(sketch, p)?;
            side_of_line(sketch, line, p)
        }
        Choice::RoundLine(round, line) => {
            let (centre, _) = round_of(sketch, round)?;
            side_of_line(sketch, line, centre)
        }
        Choice::RoundRound(a, b) => {
            let (ca, ra) = round_of(sketch, a)?;
            let (cb, rb) = round_of(sketch, b)?;
            let apart = ca.distance_to(&cb);
            // Inside: the centres closer than the larger radius.
            Some(apart < ra.max(rb))
        }
    }
}

/// The sign of `cross`, unless it is lost in rounding against `scale`.
fn decided(cross: f64, scale: f64) -> Option<bool> {
    if !cross.is_finite() || cross.abs() <= scale * 1e-9 {
        None
    } else {
        Some(cross > 0.0)
    }
}

fn point(sketch: &Sketch, id: Point2dId) -> Option<Point2d> {
    sketch.points().get(&id).map(|e| e.value().position)
}

fn side_of_line(sketch: &Sketch, line: EntityRef, p: Point2d) -> Option<bool> {
    let EntityRef::Line(id) = line else {
        return None;
    };
    let entry = sketch.lines().get(&id)?;
    let (origin, dir) = match &entry.value().geometry {
        LineGeometry::Infinite(l) => (l.point, l.direction),
        LineGeometry::Ray(r) => (r.origin, r.direction),
        LineGeometry::Segment(s) => (
            s.start,
            Vector2d::new(s.end.x - s.start.x, s.end.y - s.start.y),
        ),
    };
    let w = Vector2d::new(p.x - origin.x, p.y - origin.y);
    decided(dir.x * w.y - dir.y * w.x, dir.magnitude() * w.magnitude())
}

fn round_of(sketch: &Sketch, round: EntityRef) -> Option<(Point2d, f64)> {
    match round {
        EntityRef::Circle(id) => sketch
            .circles()
            .get(&id)
            .map(|e| (e.value().circle.center, e.value().circle.radius)),
        EntityRef::Arc(id) => sketch
            .arcs()
            .get(&id)
            .map(|e| (e.value().arc.center, e.value().arc.radius)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::sketch2d::constraints::{Constraint, ConstraintPriority};
    use crate::sketch2d::sketch::SketchAnchor;

    #[test]
    fn a_triangle_of_distances_turned_over_names_its_three_distances() {
        let sketch = Sketch::new("fold".to_string(), SketchAnchor::xy());
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(10.0, 0.0));
        let c = sketch.add_point(Point2d::new(4.0, 3.0));
        let ids: Vec<_> = [(a, b, 10.0), (b, c, 45f64.sqrt()), (c, a, 5.0)]
            .iter()
            .map(|&(u, v, d)| {
                sketch.add_constraint(Constraint::new_dimensional(
                    DimensionalConstraint::Distance(d),
                    vec![EntityRef::Point(u), EntityRef::Point(v)],
                    ConstraintPriority::Required,
                ))
            })
            .collect();
        let recorded = orientations(&sketch);
        assert!(flipped(&sketch, &recorded).is_empty(), "nothing moved yet");
        // The same three distances, mirrored across AB.
        sketch.points().get_mut(&c).expect("c").value_mut().position = Point2d::new(4.0, -3.0);
        let turned = flipped(&sketch, &recorded);
        assert_eq!(turned.len(), 3, "{turned:?}");
        for id in &ids {
            assert!(turned.contains(id));
        }
        // Flattened onto AB, the triangle has made no choice: not a flip.
        sketch.points().get_mut(&c).expect("c").value_mut().position = Point2d::new(4.0, 0.0);
        assert!(flipped(&sketch, &recorded).is_empty());
    }
}
