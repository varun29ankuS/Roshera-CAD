//! Where two curves meet, for every pair of curve kinds: each meeting found
//! once, on both curves, whichever curve asks and whatever its parameters run
//! over.

// Reason: test crate -- a panic is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::primitives::curve::{
    Arc, Circle, Continuity, Curve, CurveIntersection, CurveStore, Ellipse, IntersectionType, Line,
    NurbsCurve, ParameterRange, Polyline,
};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::surface::Plane;

fn p(x: f64, y: f64) -> Point3 {
    Point3::new(x, y, 0.0)
}

fn line(a: Point3, b: Point3) -> Line {
    Line::new(a, b)
}

/// A cubic through a wave of `n` half-turns over x in [0, 10], its knots
/// running over `[lo, hi]`.
fn wave(n: usize, lo: f64, hi: f64) -> NurbsCurve {
    let points: Vec<Point3> = (0..=16 * n)
        .map(|i| {
            let k = i as f64 / (16 * n) as f64;
            p(10.0 * k, (std::f64::consts::PI * n as f64 * k + 0.4).sin())
        })
        .collect();
    let c = NurbsCurve::fit_to_points(&points, 3, 1e-9).unwrap();
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let knots = c
        .knots
        .iter()
        .map(|k| lo + (hi - lo) * (k - a) / (b - a))
        .collect();
    NurbsCurve::new(3, c.control_points, c.weights, knots).unwrap()
}

/// The meetings of `a` with `b`, checked to be on both, and as many when `b`
/// asks.
fn meet(a: &dyn Curve, b: &dyn Curve) -> Vec<CurveIntersection> {
    let tol = Tolerance::default();
    let hits = a.intersect_curve(b, tol).unwrap();
    for h in &hits {
        let (q, r) = (a.point_at(h.t1).unwrap(), b.point_at(h.t2).unwrap());
        assert!(
            q.distance(&r) <= tol.distance() && q.distance(&h.point) <= tol.distance(),
            "{} and {}: {q:?} is not {r:?}",
            a.type_name(),
            b.type_name()
        );
    }
    let back = b.intersect_curve(a, tol).unwrap().len();
    assert_eq!(hits.len(), back, "{} and {}", a.type_name(), b.type_name());
    hits
}

#[test]
fn a_spline_is_searched_over_its_own_parameters() {
    for (lo, hi) in [(0.0, 1.0), (3.0, 40.0), (-7.0, -2.0)] {
        let w = wave(6, lo, hi);
        assert_eq!(meet(&w, &line(p(-1.0, 0.1), p(11.0, 0.1))).len(), 6);
        // sin(6 pi k + 0.4) = sin(pi k + 0.4) at k = 0, 0.4, 0.8 and four of
        // (pi - 0.8 + 2 pi m) / 7 pi.
        assert_eq!(meet(&w, &wave(1, 0.0, 1.0)).len(), 7, "[{lo}, {hi}]");
    }
}

#[test]
fn edges_on_splines_with_their_own_knots_meet() {
    let mut curves = CurveStore::new();
    let w = curves.add(Box::new(wave(6, 3.0, 40.0)));
    let l = curves.add(Box::new(line(p(-1.0, 0.1), p(11.0, 0.1))));
    let edge = |id, curve, a, b| {
        Edge::new(
            id,
            0,
            1,
            curve,
            EdgeOrientation::Forward,
            ParameterRange::new(a, b),
        )
    };
    let along = edge(1, l, 0.0, 1.0);
    let tol = Tolerance::default();
    let whole = edge(0, w, 3.0, 40.0)
        .intersect_edge(&along, &curves, tol)
        .unwrap();
    assert_eq!(whole.len(), 6);
    let half = edge(0, w, 3.0, 21.5)
        .intersect_edge(&along, &curves, tol)
        .unwrap();
    assert_eq!(half.len(), 3);
}

#[test]
fn every_kind_of_curve_meets_a_line_where_it_crosses() {
    let across = line(p(-9.0, 0.3), p(9.0, 0.3));
    let arc = Arc::new(p(1.0, 0.0), Vector3::Z, 3.0, 0.2, 5.8).unwrap();
    let half = Arc::new(p(1.0, 0.0), Vector3::Z, 3.0, 2.0, 3.0).unwrap();
    let circle = Circle::new(p(1.0, 0.0), Vector3::Z, 3.0).unwrap();
    let ellipse = Ellipse::new(p(1.0, 0.0), Vector3::X, Vector3::Y, 4.0, 2.0).unwrap();
    let zigzag = Polyline::new(vec![p(-4.0, -1.0), p(-2.0, 1.0), p(0.0, -1.0)]).unwrap();
    let cases: [(&dyn Curve, usize); 5] = [
        (&arc, 1),
        (&half, 1),
        (&circle, 2),
        (&ellipse, 2),
        (&zigzag, 2),
    ];
    for (c, want) in cases {
        assert_eq!(meet(c, &across).len(), want, "{}", c.type_name());
    }
}

#[test]
fn every_pair_of_round_curves_meets() {
    let circle = Circle::new(p(0.0, 0.0), Vector3::Z, 3.0).unwrap();
    let other = Circle::new(p(4.0, 0.0), Vector3::Z, 3.0).unwrap();
    let ellipse = Ellipse::new(p(0.0, 0.0), Vector3::X, Vector3::Y, 4.0, 2.0).unwrap();
    let ring = Circle::new(p(3.0, 0.0), Vector3::Y, 2.0).unwrap();
    assert_eq!(meet(&circle, &other).len(), 2);
    assert_eq!(meet(&circle, &ellipse).len(), 4);
    assert_eq!(meet(&circle, &wave(1, 0.0, 9.0)).len(), 1);
    // Square to the circle, the ring passes through it once.
    assert_eq!(meet(&circle, &ring).len(), 0);
    let through = Circle::new(p(1.0, 0.0), Vector3::Y, 2.0).unwrap();
    assert_eq!(meet(&circle, &through).len(), 1);
}

#[test]
fn a_crossing_at_a_circles_seam_is_one() {
    let circle = Circle::new(p(0.0, 0.0), Vector3::Z, 3.0).unwrap();
    let seam = circle.point_at(0.0).unwrap();
    assert_eq!(meet(&circle, &line(seam * 0.5, seam * 2.0)).len(), 1);
}

#[test]
fn lines_that_pass_at_a_distance_do_not_meet() {
    let a = line(p(0.0, 0.0), p(2.0, 0.0));
    let over = Line::new(Point3::new(1.0, -1.0, 0.5), Point3::new(1.0, 1.0, 0.5));
    assert!(meet(&a, &over).is_empty());
    assert_eq!(meet(&a, &line(p(1.0, -1.0), p(1.0, 1.0))).len(), 1);
    let arc = Arc::new(p(0.0, 0.0), Vector3::Z, 1.0, 0.0, 3.0).unwrap();
    assert!(meet(&arc, &over).is_empty());
}

#[test]
fn a_shared_stretch_is_said_to_be_one() {
    let a = line(p(0.0, 0.0), p(4.0, 0.0));
    let b = line(p(3.0, 0.0), p(9.0, 0.0));
    let hits = meet(&a, &b);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].intersection_type, IntersectionType::Overlap);
}

#[test]
fn a_plane_meets_a_curve_at_every_crossing() {
    let tol = Tolerance::default();
    let plane = Plane::from_point_normal(p(0.0, 0.1), Vector3::Y).unwrap();
    let w = wave(6, 3.0, 40.0);
    let ellipse = Ellipse::new(p(1.0, 0.0), Vector3::X, Vector3::Y, 4.0, 2.0).unwrap();
    let circle = Circle::new(p(1.0, 0.0), Vector3::Z, 3.0).unwrap();
    let cases: [(&dyn Curve, usize); 3] = [(&w, 6), (&ellipse, 2), (&circle, 2)];
    for (c, want) in cases {
        let got = c.intersect_plane(&plane, tol).unwrap();
        assert_eq!(got.len(), want, "{}", c.type_name());
        for t in got {
            assert!((c.point_at(t).unwrap().y - 0.1).abs() < 1e-9);
        }
    }
}

#[test]
fn continuity_is_judged_at_the_curves_own_ends() {
    let tol = Tolerance::default();
    // One parabola in two pieces, each over its own knots.
    let piece = |a, b, c, lo, hi| {
        NurbsCurve::new(2, vec![a, b, c], vec![1.0; 3], vec![lo, lo, lo, hi, hi, hi]).unwrap()
    };
    let a = piece(p(0.0, 0.0), p(1.0, 0.0), p(2.0, 1.0), 5.0, 7.0);
    let b = piece(p(2.0, 1.0), p(3.0, 2.0), p(4.0, 4.0), 40.0, 42.0);
    assert_ne!(a.check_continuity(&b, true, tol), Continuity::G0);
    assert_ne!(b.check_continuity(&a, false, tol), Continuity::G0);
}
