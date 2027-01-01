//! Whether a plane spline meets itself.
//!
//! The curve is cut until the legs of each piece's control polygon all point
//! within [`TURN`] of the way the piece goes. Such a piece runs one way and so
//! never meets itself (its weights are positive: a line crosses it no more
//! often than it does the polygon), nor does it meet the next where both run
//! one way along the leg they share. Any other two are intersected.

use super::cci::proved_curve_curve;
use super::error::GeneralBooleanError;
use super::tol;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Curve, NurbsCurve};

/// The least cosine between a leg of a piece's control polygon and the way the
/// piece goes: forty degrees, so that two pieces that go on smoothly are both
/// within eighty of the way they meet in.
const TURN: f64 = 0.766;
/// How often a stretch between two knots is halved before it is given up.
const HALVINGS: usize = 24;

/// A stretch of the curve and its control points, coincident ones once.
struct Stretch {
    range: (f64, f64),
    net: Vec<Point3>,
}

impl Stretch {
    fn of(curve: &NurbsCurve, range: (f64, f64)) -> Option<Self> {
        let cut = curve.subcurve(range.0, range.1).ok()?;
        let cut = cut.as_any().downcast_ref::<NurbsCurve>()?;
        let mut net = cut.control_points.clone();
        net.dedup_by(|a, b| a.distance(b) <= f64::EPSILON * (1.0 + b.magnitude()));
        Some(Self { range, net })
    }

    fn legs(&self) -> impl DoubleEndedIterator<Item = Vector3> + '_ {
        self.net.windows(2).map(|w| w[1] - w[0])
    }

    /// Whether every leg points within the angle of cosine `least` of `way`.
    fn runs(&self, way: Vector3, least: f64) -> bool {
        self.legs()
            .all(|l| l.dot(&way) > least * l.magnitude() * way.magnitude())
    }

    fn one_way(&self) -> bool {
        match (self.net.first(), self.net.last()) {
            (Some(a), Some(b)) => self.net.len() > 1 && self.runs(*b - *a, TURN),
            _ => false,
        }
    }

    fn apart(&self, other: &Self) -> bool {
        let span = |s: &Self, of: fn(&Point3) -> f64| {
            (s.net.iter().map(of)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                (lo.min(x), hi.max(x))
            })
        };
        [|p: &Point3| p.x, |p: &Point3| p.y, |p: &Point3| p.z]
            .into_iter()
            .any(|of| {
                let (a, b) = (span(self, of), span(other, of));
                a.0 > b.1 + tol::LINEAR || b.0 > a.1 + tol::LINEAR
            })
    }
}

/// Where the plane spline `curve` crosses or touches itself, the two ends of a
/// closed one not counted.
pub(crate) fn own_crossing(curve: &NurbsCurve) -> Result<Option<Point3>, GeneralBooleanError> {
    let untold = || {
        GeneralBooleanError::UnsupportedContact(
            "a spline could not be shown not to cross itself".to_string(),
        )
    };
    let ends = curve.parameter_range();
    let mut stops = vec![ends.start];
    let inside = |k: &&f64| **k > ends.start && **k < ends.end;
    stops.extend(curve.knots.iter().filter(inside));
    stops.push(ends.end);
    stops.dedup();
    let mut all: Vec<Stretch> = Vec::new();
    for w in stops.windows(2) {
        let mut left = vec![((w[0], w[1]), 0)];
        while let Some((range, halved)) = left.pop() {
            let piece = Stretch::of(curve, range).ok_or_else(untold)?;
            if piece.one_way() {
                all.push(piece);
                continue;
            }
            if halved == HALVINGS {
                return Err(untold());
            }
            let mid = 0.5 * (range.0 + range.1);
            left.push(((mid, range.1), halved + 1));
            left.push(((range.0, mid), halved + 1));
        }
    }
    let closed = match (all.first(), all.last()) {
        (Some(a), Some(b)) => match (a.net.first(), b.net.last()) {
            (Some(p), Some(q)) => p.distance(q) <= tol::LINEAR,
            _ => false,
        },
        _ => false,
    };
    let count = all.len();
    for (i, a) in all.iter().enumerate() {
        for (j, b) in all.iter().enumerate().skip(i + 1) {
            if a.apart(b) {
                continue;
            }
            // Where one goes on from the other, once or, in a closed curve of
            // two pieces, twice.
            let mut shared: Vec<Point3> = Vec::new();
            if j == i + 1 {
                let way = a.legs().next_back();
                if (count > 2 || !closed) && way.is_some_and(|w| a.runs(w, 0.0) && b.runs(w, 0.0)) {
                    continue;
                }
                shared.extend(a.net.last());
            }
            if closed && i == 0 && j == count - 1 {
                let way = b.legs().next_back();
                if count > 2 && way.is_some_and(|w| a.runs(w, 0.0) && b.runs(w, 0.0)) {
                    continue;
                }
                shared.extend(a.net.first());
            }
            let met = proved_curve_curve(curve, a.range, curve, b.range)?.ok_or_else(untold)?;
            let other = |p: &Point3| shared.iter().all(|s| s.distance(p) > tol::BAND);
            if let Some(hit) = met.hits.iter().map(|h| h.point).find(other) {
                return Ok(Some(hit));
            }
            if let Some(run) = met.overlaps.first() {
                let at = curve.point_at(run.t1.0).map_err(|_| untold())?;
                return Ok(Some(at));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A periodic spline of degree `p` with `points` as its control points.
    fn ring(p: usize, points: &[[f64; 2]]) -> NurbsCurve {
        let mut net: Vec<Point3> = (points.iter())
            .map(|p| Point3::new(p[0], p[1], 0.0))
            .collect();
        net.extend_from_within(..p);
        let knots = (0..net.len() + p + 1).map(|k| k as f64).collect();
        let weights = vec![1.0; net.len()];
        NurbsCurve::new(p, net, weights, knots)
            .and_then(|c| c.clamped())
            .unwrap()
    }

    fn round(n: usize, x: impl Fn(f64) -> f64, y: impl Fn(f64) -> f64) -> Vec<[f64; 2]> {
        (0..n)
            .map(|k| k as f64 / n as f64 * std::f64::consts::TAU)
            .map(|t| [x(t), y(t)])
            .collect()
    }

    #[test]
    fn an_oval_does_not_meet_itself() {
        for p in [2, 3, 5] {
            for n in [5, 9, 16] {
                let c = ring(p, &round(n, |t| 9.0 * t.cos(), |t| 4.0 * t.sin()));
                assert_eq!(own_crossing(&c).unwrap(), None, "degree {p}, {n} points");
            }
        }
    }

    #[test]
    fn a_figure_of_eight_meets_itself_in_its_middle() {
        for p in [2, 3, 5] {
            let c = ring(p, &round(12, |t| 9.0 * t.cos(), |t| 4.0 * (2.0 * t).sin()));
            let at = own_crossing(&c).unwrap().expect("a crossing");
            assert!(at.distance(&Point3::ORIGIN) < 1e-6, "degree {p}: {at:?}");
        }
    }

    /// Two walls of a waist that pass each other by, and that touch.
    #[test]
    fn a_narrow_waist_is_told_from_a_touch() {
        let waist = |gap: f64| {
            let side = |y: f64| [[-9.0, 6.0], [-3.0, y], [0.0, y], [3.0, y], [9.0, 6.0]];
            let mut net = side(gap).to_vec();
            net.extend(side(gap).iter().rev().map(|q| [q[0], -q[1]]));
            ring(2, &net)
        };
        assert_eq!(own_crossing(&waist(1e-3)).unwrap(), None);
        assert!(own_crossing(&waist(0.0)).unwrap().is_some());
    }
}
