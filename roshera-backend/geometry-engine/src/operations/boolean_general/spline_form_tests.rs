// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::math::Vector3;

/// A Bezier patch over the unit square, `(x, y, z, w)` its control points.
fn patch(at: Vec<Vec<[f64; 4]>>) -> NurbsSurface {
    let (p, q) = (at.len() - 1, at[0].len() - 1);
    let knots = |n: usize| [vec![0.0; n + 1], vec![1.0; n + 1]].concat();
    let point = |c: &[f64; 4]| Point3::new(c[0], c[1], c[2]);
    NurbsSurface::new(
        at.iter().map(|r| r.iter().map(point).collect()).collect(),
        at.iter()
            .map(|r| r.iter().map(|c| c[3]).collect())
            .collect(),
        knots(p),
        knots(q),
        p,
        q,
    )
    .unwrap()
}

/// The quarter of the cylinder of radius 5 about the line through (1, 2, 0)
/// along z, its far corner of control points raised by `off`.
fn quarter(off: f64) -> NurbsSurface {
    let r = 0.5_f64.sqrt();
    let row = |x: f64, y: f64, w: f64| vec![[1.0 + x, 2.0 + y, 0.0, w], [1.0 + x, 2.0 + y, 8.0, w]];
    patch(vec![
        row(5.0, 0.0, 1.0),
        row(5.0 + off, 5.0 + off, r),
        row(0.0, 5.0, 1.0),
    ])
}

#[test]
fn a_cylinder_is_known_by_its_equation() {
    let on = spline_form(&quarter(0.0), 1e-9).unwrap();
    let AnalyticSurface::Cylinder { frame, radius } = on else {
        panic!("{on:?}")
    };
    assert!((radius - 5.0).abs() < 1e-13 && frame.z.z.abs() > 1.0 - 1e-14);
    let off = frame.origin - Point3::new(1.0, 2.0, frame.origin.z);
    assert!(off.magnitude() < 1e-13);
    // A hair of an arc's middle off the circle is no cylinder.
    assert!(spline_form(&quarter(1e-7), 1e-9).is_none());
}

/// The bound is the proof: it never falls short of what the patch does, and
/// says what a patch off the cylinder is off by, not merely that it is.
#[test]
fn the_offset_from_a_cylinder_is_bounded_from_above() {
    let seen = |p: &Point3| (p.x - 1.0, p.y - 2.0);
    for off in [0.0, 1e-6, 1e-3, 0.2] {
        let s = quarter(off);
        let bound = off_cylinder(&s.to_bezier_patches()[0], &seen, 5.0).unwrap();
        let most = (0..=100)
            .map(|k| {
                let p = s.evaluate(f64::from(k) / 100.0, 0.3).point;
                (seen(&p).0.hypot(seen(&p).1) - 5.0).abs()
            })
            .fold(0.0, f64::max);
        assert!(bound + 1e-14 >= most, "{most} over {bound}");
        assert!(bound <= 8.0 * most + 1e-13, "{bound} for {most}");
    }
}

/// The cubic that follows an arc closely, on its circle at the ends and the
/// middle, is still not the arc.
#[test]
fn a_strip_that_only_nears_a_cylinder_is_none() {
    let r = 5.0_f64;
    let mut worst: f64 = 0.0;
    let row = |x: f64, y: f64| vec![[x, y, 0.0, 1.0], [x, y, 8.0, 1.0]];
    let a = 0.6_f64;
    let (s, c) = (r * a.sin(), r * a.cos());
    let h = 4.0 / 3.0 * (a / 2.0).tan() * r;
    let cubic = patch(vec![
        row(-s, c),
        row(-s + h * a.cos(), c + h * a.sin()),
        row(s - h * a.cos(), c + h * a.sin()),
        row(s, c),
    ]);
    for k in 0..=100 {
        let p = cubic.evaluate(f64::from(k) / 100.0, 0.0).point;
        worst = worst.max((p.x.hypot(p.y) - r).abs());
    }
    assert!(worst > 1e-7);
    assert!(spline_form(&cubic, 1e-9).is_none());
}

/// A strip that has a cylinder's bend in the middle and its own corners on it,
/// and wanders off it between: only the whole of it tells.
#[test]
fn a_strip_that_leaves_its_cylinder_between_is_none() {
    let r = 5.0_f64;
    let (s, c) = (r * 0.6_f64.sin(), r * 0.6_f64.cos());
    let a = 0.62 * s;
    let d = c + (s + 2.0 * a).powi(2) / (6.0 * r);
    let b = (16.0 * r - 2.0 * c - 6.0 * d) / 8.0;
    let row = |x: f64, y: f64| vec![[x, y, 0.0, 1.0], [x, y, 8.0, 1.0]];
    let strip = patch(vec![
        row(-s, c),
        row(-a, b),
        row(0.0, d),
        row(a, b),
        row(s, c),
    ]);
    let on = curved_one_way(&strip).unwrap();
    for (u, v) in [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 1.0), (0.5, 0.5)] {
        assert!(on.distance(strip.evaluate(u, v).point) < 1e-12);
    }
    assert!(on.distance(strip.evaluate(0.2, 0.5).point) > 1e-5);
    assert!(spline_form(&strip, 1e-9).is_none());
}

#[test]
fn a_flat_is_known_by_its_control_points() {
    // A tilted quadrilateral, and one with a corner a micron out of its plane.
    let quad = |lift: f64| {
        let z = |x: f64, y: f64| 0.3 * x - 0.7 * y + 2.0;
        patch(vec![
            vec![[0.0, 0.0, z(0.0, 0.0), 1.0], [1.0, 9.0, z(1.0, 9.0), 1.0]],
            vec![
                [7.0, 1.0, z(7.0, 1.0), 1.0],
                [6.0, 8.0, z(6.0, 8.0) + lift, 1.0],
            ],
        ])
    };
    let on = spline_form(&quad(0.0), 1e-9).unwrap();
    let AnalyticSurface::Plane { frame } = on else {
        panic!("{on:?}")
    };
    let n = unit(Vector3::new(-0.3, 0.7, 1.0)).unwrap();
    assert!(frame.z.cross(&n).magnitude() < 1e-14);
    assert!(spline_form(&quad(1e-3), 1e-9).is_none());
    // Weights that pass through nothing prove nothing.
    let mut bad = quad(0.0);
    bad.weights[0][0] = -1.0;
    assert!(spline_form(&bad, 1e-9).is_none());
}
