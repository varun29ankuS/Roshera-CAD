// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::primitives::curve::{Line, NurbsCurve};

fn at(x: f64, y: f64) -> Point3 {
    Point3::new(x, y, 0.0)
}

/// A cubic with `spans` even spans, C2 at its knots.
fn cubic(points: Vec<Point3>) -> NurbsCurve {
    let spans = points.len() - 3;
    let mut knots = vec![0.0; 3];
    knots.extend((0..=spans).map(|k| k as f64));
    knots.extend([spans as f64; 3]);
    let weights = vec![1.0; points.len()];
    NurbsCurve::new(3, points, weights, knots).unwrap()
}

/// A curve that runs back a hundredth of a millimetre beside itself: every
/// line across it meets both passes, however the look-up's samples fall.
#[test]
fn both_passes_of_a_hairpin_are_met() {
    // Pieces enough for the look-up to read each at eight places, and one of
    // them the hairpin.
    let w = 0.01;
    let mut knots = vec![0.0; 4];
    let mut points = vec![at(0.0, 0.0), at(10.0, 0.0), at(12.0, w), at(3.0, w)];
    for k in 1..=9 {
        knots.extend([k as f64; 3]);
        let x = 3.0 - 3.0 * k as f64;
        if k < 9 {
            points.extend([at(x + 2.0, w), at(x + 1.0, w), at(x, w)]);
        }
    }
    knots.push(9.0);
    let c = NurbsCurve::new(3, points.clone(), vec![1.0; points.len()], knots).unwrap();
    let r = (0.0, 9.0);
    for k in 0..52 {
        let x = 3.3 + 0.1 * k as f64;
        let l = Line::new(at(x, -1.0), at(x, 1.0));
        let m = proved_curve_curve(&c, r, &l, (0.0, 1.0)).unwrap().unwrap();
        assert_eq!(m.hits.len(), 2, "at x = {x}: {:?}", m.hits);
        assert!(m.hits.iter().all(|h| (h.point.x - x).abs() < 1e-7));
    }
}

/// Two splines that run together and part at a knot inside both: no proved
/// place to cut them, so no proved answer; where one ends there, there is.
#[test]
fn splines_that_part_midway_are_not_proved() {
    let shared: Vec<Point3> = (0..8)
        .map(|k| at(k as f64, (1.3 * k as f64).sin()))
        .collect();
    let mut other = shared.clone();
    other[7] = at(7.0, 6.0);
    let (a, b) = (cubic(shared), cubic(other));
    let whole = (0.0, 5.0);
    // The last control point moves the last span only.
    assert!(proved_curve_curve(&a, whole, &b, whole).unwrap().is_none());
    let m = proved_curve_curve(&a, (0.0, 4.0), &b, whole)
        .unwrap()
        .unwrap();
    assert_eq!(m.overlaps.len(), 1, "{m:?}");
    assert!(m.hits.is_empty(), "{m:?}");
}
