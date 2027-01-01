//! A curve whose knots run past its domain, clamped, split and cut short: each
//! part held to the curve it came from, point by point.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::NurbsCurve;
use crate::math::Point3;

/// A closed curve of `degree` through no control point, its knots uneven and
/// running `degree` past each end of its domain, its weights given.
fn periodic(degree: usize, weight: fn(usize) -> f64) -> NurbsCurve {
    const ROUND: usize = 7;
    let step = |k: usize| [1.0, 1.5, 0.75, 1.0, 2.0, 1.25, 0.5][k % ROUND];
    let turn: f64 = (0..ROUND).map(step).sum();
    // Knot `i` of the endless vector, knot 0 at 3.
    let knot = |i: i64| {
        let (round, k) = (i.div_euclid(ROUND as i64), i.rem_euclid(ROUND as i64));
        3.0 + turn * round as f64 + (0..k as usize).map(step).sum::<f64>()
    };
    let count = ROUND + degree;
    let points = (0..count)
        .map(|k| {
            let a = (k % ROUND) as f64 * std::f64::consts::TAU / ROUND as f64;
            let r = 10.0 + (k % ROUND % 3) as f64;
            Point3::new(r * a.cos(), r * a.sin(), 0.5 * (k % ROUND) as f64)
        })
        .collect();
    let weights = (0..count).map(|k| weight(k % ROUND)).collect();
    let knots = (0..count + degree + 1)
        .map(|k| knot(k as i64 - degree as i64))
        .collect();
    NurbsCurve::new(points, weights, knots, degree).unwrap()
}

fn curves() -> Vec<NurbsCurve> {
    let even: fn(usize) -> f64 = |_| 1.0;
    let uneven: fn(usize) -> f64 = |k| 1.0 + 0.3 * (k % 3) as f64;
    (1..=5)
        .flat_map(|p| [periodic(p, even), periodic(p, uneven)])
        .collect()
}

/// `part` runs over `[a, b]` of `whole` in its own `[lo, hi]`.
fn held(whole: &NurbsCurve, (a, b): (f64, f64), part: &NurbsCurve) {
    let (lo, hi) = part.parameter_bounds();
    for k in 0..=200 {
        let f = k as f64 / 200.0;
        let p = whole.evaluate(a + (b - a) * f).point;
        let q = part.evaluate(lo + (hi - lo) * f).point;
        let off = p.distance(&q);
        assert!(off < 1e-12, "degree {}, at {f}: {off:e}", whole.degree);
    }
    let last = part.control_points.last().unwrap();
    assert!(part.control_points[0].distance(&whole.evaluate(a).point) < 1e-12);
    assert!(last.distance(&whole.evaluate(b).point) < 1e-12);
}

#[test]
fn a_clamped_curve_is_the_curve() {
    for c in curves() {
        let (lo, hi) = c.parameter_bounds();
        let clamped = c.clamped().unwrap();
        assert_eq!(clamped.parameter_bounds(), (lo, hi));
        let k = clamped.knots.values();
        assert_eq!((k[0], k[k.len() - 1]), (lo, hi));
        held(&c, (lo, hi), &clamped);
    }
}

#[test]
fn both_halves_of_a_split_are_the_curve() {
    for c in curves() {
        let (lo, hi) = c.parameter_bounds();
        // Between two knots, and at one.
        for u in [0.5 * (lo + hi), c.knots.values()[c.degree + 3]] {
            let (left, right) = c.split(u).unwrap();
            held(&c, (lo, u), &left);
            held(&c, (u, hi), &right);
            held(&c, (lo, u), &c.subcurve(lo, u).unwrap());
            held(&c, (u, hi), &c.subcurve(u, hi).unwrap());
        }
        let (a, b) = (lo + 0.21 * (hi - lo), lo + 0.83 * (hi - lo));
        held(&c, (a, b), &c.subcurve(a, b).unwrap());
        held(&c, (lo, hi), &c.subcurve(lo, hi).unwrap());
    }
}

#[test]
fn a_clamped_curve_comes_back_as_it_was() {
    let c = periodic(3, |_| 1.0).clamped().unwrap();
    let again = c.clamped().unwrap();
    assert_eq!(c.knots.values(), again.knots.values());
    for (a, b) in c.control_points.iter().zip(&again.control_points) {
        assert!(a.x == b.x && a.y == b.y && a.z == b.z);
    }
}
