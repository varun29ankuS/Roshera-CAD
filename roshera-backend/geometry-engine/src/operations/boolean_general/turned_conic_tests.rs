//! Turned conics and spindles against what they are defined as: distances
//! against a search, areas and volumes against quadrature, and the surface
//! read back from the profile that draws it.

use super::chart::{off_ball, onto_ball, Chart};
use super::meridian::Meridian;
use super::recognise::recognise;
use super::revolved;
use super::surface::AnalyticSurface;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, NurbsCurve};
use crate::primitives::surface::SurfaceOfRevolution;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, TAU};

/// One or two of each kind, with a stretch to look at.
fn kinds() -> Vec<(Meridian, (f64, f64))> {
    let whole = |m: Meridian| {
        let (lo, hi) = m.poles();
        (m, (lo.expect("closed"), hi.expect("closed")))
    };
    vec![
        whole(Meridian::Ellipse { a: 6.0, b: 3.0 }),
        whole(Meridian::Ellipse { a: 3.0, b: 6.0 }),
        whole(Meridian::Ellipse { a: 4.0, b: 4.0 }),
        whole(Meridian::Ellipse { a: 50.0, b: 0.4 }),
        (Meridian::Parabola { k: 0.125 }, (0.0, 8.0)),
        (Meridian::Cup { a: 2.0, b: 3.0 }, (0.0, 1.7)),
        (Meridian::Waist { a: 2.0, b: 3.0 }, (-1.4, 1.1)),
        whole(Meridian::Spindle {
            major: -3.0,
            minor: 5.0,
        }),
        whole(Meridian::Spindle {
            major: 3.0,
            minor: 5.0,
        }),
    ]
}

/// The nearest point is no farther than any of a dense row of the
/// meridian's own, and the distance has the sign of the side.
#[test]
fn the_nearest_point_is_the_nearest() {
    let mut rng = StdRng::seed_from_u64(4);
    for (m, (lo, hi)) in kinds() {
        for _ in 0..400 {
            let v = rng.gen_range(lo..hi);
            let (r, z) = m.at(v);
            let (nr, nz) = m.normal(v);
            let off: f64 = rng.gen_range(-3.0..3.0) * if rng.gen_bool(0.3) { 1e-6 } else { 1.0 };
            let (rho, z) = (r + off * nr, z + off * nz);
            if rho < 0.0 {
                continue;
            }
            let near = m.at(m.nearest(rho, z));
            let d = (near.0 - rho).hypot(near.1 - z);
            let searched = (0..=4000)
                .map(|i| {
                    let (r, h) = m.at(lo + (hi - lo) * i as f64 / 4000.0);
                    (r - rho).hypot(h - z)
                })
                .fold(f64::INFINITY, f64::min);
            assert!(d <= searched + 1e-12, "{m:?} ({rho}, {z}): {d} {searched}");
            let signed = m.signed_distance(rho, z);
            assert!((signed.abs() - d).abs() < 1e-12, "{m:?}: {signed} {d}");
            // A hair off the surface it is the way gone.
            if off.abs() < 1e-5 {
                assert!((signed - off).abs() < 1e-12, "{m:?}: {signed} {off}");
            }
        }
    }
}

/// `zone` and `cone_to` against the integrals they stand for, by Simpson's
/// rule.
#[test]
fn zones_are_the_integrals_they_stand_for() {
    let simpson = |f: &dyn Fn(f64) -> f64, a: f64, b: f64| {
        let n = 4000;
        let h = (b - a) / n as f64;
        let mut s = f(a) + f(b);
        for i in 1..n {
            s += f(a + h * i as f64) * if i % 2 == 1 { 4.0 } else { 2.0 };
        }
        s * h / 3.0
    };
    for (m, (lo, hi)) in kinds() {
        for part in [0.13, 0.5, 0.82, 1.0] {
            let v = lo + (hi - lo) * part;
            let area = simpson(
                &|v| {
                    let (dr, dz) = m.rate(v);
                    m.at(v).0 * dr.hypot(dz)
                },
                0.0,
                v,
            );
            let cone = simpson(
                &|v| {
                    let ((r, z), (dr, dz)) = (m.at(v), m.rate(v));
                    r * (r * dz - z * dr)
                },
                0.0,
                v,
            );
            for (got, want) in [(m.zone(v), area), (m.cone_to(v), cone)] {
                assert!(
                    (got - want).abs() <= 1e-9 * (1.0 + want.abs()),
                    "{m:?} to {v}: {got} want {want}"
                );
            }
        }
    }
}

fn placed(m: Meridian) -> AnalyticSurface {
    let axis = Vector3::new(0.3, -0.5, 0.8).normalize().expect("axis");
    AnalyticSurface::revolved(Point3::new(1.0, -2.0, 4.0), axis, m).expect("surface")
}

/// How fast the nearest point moves, against moving it.
#[test]
fn the_foot_moves_as_it_says() {
    let mut rng = StdRng::seed_from_u64(9);
    let mut unit = move || {
        Vector3::new(
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
            rng.gen_range(-1.0..1.0),
        )
        .normalize()
        .expect("direction")
    };
    for (m, (lo, hi)) in kinds() {
        let AnalyticSurface::Revolved { frame, meridian } = placed(m) else {
            panic!("kind");
        };
        for k in 1..12 {
            let v = lo + (hi - lo) * (k as f64 + 0.37) / 13.0;
            let e = frame.x * 0.6 + frame.y * 0.8;
            let on = revolved::point(&frame, &meridian, e, v);
            let n = revolved::normal_near(&frame, &meridian, on).expect("normal");
            let p = on + n * 0.05;
            let d = unit();
            let (at, rate) = revolved::foot_rate(&frame, &meridian, p, d).expect("rate");
            assert!(at.distance(&on) < 1e-11, "{m:?}");
            let h = 1e-6;
            let ahead = revolved::foot(&frame, &meridian, p + d * h);
            let behind = revolved::foot(&frame, &meridian, p - d * h);
            let moved = (ahead - behind) * (0.5 / h);
            assert!(
                (moved - rate).magnitude() < 1e-6 * (1.0 + rate.magnitude()),
                "{m:?} at {v}: {rate:?} {moved:?}"
            );
        }
    }
}

/// Every point is where the chart says its image is, and goes round the same
/// way on the ball.
#[test]
fn charts_come_back() {
    for (m, (lo, hi)) in kinds() {
        let AnalyticSurface::Revolved { frame, meridian } = placed(m) else {
            panic!("kind");
        };
        let chart = if m.closed() {
            let d = Vector3::new(0.2, 0.9, 0.3).normalize().expect("pole");
            Chart::closed(frame, meridian, d)
        } else {
            Chart::open(frame, meridian, m.at(lo).1, m.at(hi).1)
        };
        for i in 0..40 {
            let (s, c) = (0.7 * f64::from(i)).sin_cos();
            let v = lo + (hi - lo) * (f64::from(i) + 0.5) / 40.0;
            let p = revolved::point(&frame, &meridian, frame.x * c + frame.y * s, v);
            let back = chart.inverse(chart.map(p));
            assert!(back.distance(&p) < 1e-9, "{m:?}: {p:?} {back:?}");
            if m.closed() {
                let back = off_ball(&frame, &meridian, onto_ball(&frame, &meridian, p));
                assert!(back.distance(&p) < 1e-10, "{m:?}: {p:?} {back:?}");
            }
        }
    }
}

/// The surface a profile drawn in the plane of the axis turns into.
fn read(points: &[[f64; 2]], weights: &[f64]) -> Option<AnalyticSurface> {
    let AnalyticSurface::Revolved { frame, .. } = placed(Meridian::Ellipse { a: 1.0, b: 1.0 })
    else {
        panic!("kind");
    };
    let points = points
        .iter()
        .map(|[r, z]| frame.origin + frame.x * *r + frame.z * *z)
        .collect();
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let curve = NurbsCurve::new(2, points, weights.to_vec(), knots).expect("curve");
    let s = SurfaceOfRevolution::new(frame.origin, frame.z, Box::new(curve), TAU).expect("turned");
    recognise(&s).ok()
}

/// Quarter conics, by the control points that draw them, are read as what
/// they are.
#[test]
fn a_drawn_conic_is_read_as_what_it_is() {
    let w = FRAC_1_SQRT_2;
    let is = |got: Option<AnalyticSurface>, want: Meridian| {
        let Some(AnalyticSurface::Revolved { frame, meridian }) = got else {
            panic!("{want:?}: read as {got:?}");
        };
        let sizes = |m: Meridian| match m {
            Meridian::Ellipse { a, b } | Meridian::Cup { a, b } | Meridian::Waist { a, b } => {
                [a, b]
            }
            Meridian::Parabola { k } => [k, 0.0],
            Meridian::Spindle { major, minor } => [major, minor],
        };
        assert_eq!(
            std::mem::discriminant(&meridian),
            std::mem::discriminant(&want)
        );
        for (g, w) in sizes(meridian).into_iter().zip(sizes(want)) {
            assert!((g - w).abs() < 1e-12 * (1.0 + w), "{meridian:?} {want:?}");
        }
        assert!(frame.origin.distance(&Point3::new(1.0, -2.0, 4.0)) < 1e-11);
    };
    is(
        read(&[[6.0, 0.0], [6.0, 3.0], [0.0, 3.0]], &[1.0, w, 1.0]),
        Meridian::Ellipse { a: 6.0, b: 3.0 },
    );
    is(
        read(&[[0.0, 0.0], [4.0, 0.0], [8.0, 8.0]], &[1.0; 3]),
        Meridian::Parabola { k: 0.125 },
    );
    // From the neck of `ρ² = 4 + 4z²/9` to `z = 4`, and the cup beside it.
    let r = (4.0_f64 + 64.0 / 9.0).sqrt();
    let t = 1.0 / (0.5 * (r / 2.0 + 1.0)).sqrt();
    let apex = 9.0 * (r / 2.0 - 1.0) / 4.0;
    is(
        read(&[[2.0, 0.0], [2.0, apex], [r, 4.0]], &[1.0, 1.0 / t, 1.0]),
        Meridian::Waist { a: 2.0, b: 3.0 },
    );
    let h = 3.0 * (1.0_f64 + 4.0 / 4.0).sqrt();
    let t = (0.5 * (h / 3.0 + 1.0)).sqrt();
    let apex = 4.0 * (h / 3.0 - 1.0) / 2.0;
    is(
        read(&[[0.0, 3.0], [apex, 3.0], [2.0, h]], &[1.0, t, 1.0]),
        Meridian::Cup { a: 2.0, b: 3.0 },
    );
    // Equal half axes are a ball; an ellipse off the axis is none of these.
    assert!(matches!(
        read(&[[4.0, 0.0], [4.0, 4.0], [0.0, 4.0]], &[1.0, w, 1.0]),
        Some(AnalyticSurface::Sphere { radius, .. }) if (radius - 4.0).abs() < 1e-12
    ));
    assert!(read(&[[9.0, 0.0], [9.0, 2.0], [5.0, 2.0]], &[1.0, w, 1.0]).is_none());
}

/// An arc that ends on the axis is a lemon or an apple by the side it lies
/// on, and not a whole torus of a lesser major radius.
#[test]
fn an_arc_to_the_axis_is_read_by_its_side() {
    let tip = (4.0_f64).atan2(3.0);
    for (centre, from, sweep, major) in [
        (-3.0, -tip, 2.0 * tip, -3.0),
        (3.0, -(TAU / 2.0 - tip), TAU - 2.0 * tip, 3.0),
    ] {
        // In the plane of x and z: the arc's angle runs from x towards z.
        let arc = Arc::with_x_axis(
            Point3::new(centre, 0.0, 0.0),
            -Vector3::Y,
            Vector3::X,
            5.0,
            from,
            sweep,
        )
        .expect("arc");
        let s = SurfaceOfRevolution::new(Point3::ORIGIN, Vector3::Z, Box::new(arc), TAU)
            .expect("turned");
        let got = recognise(&s).expect("read");
        let AnalyticSurface::Revolved {
            meridian: Meridian::Spindle { major: r, minor },
            ..
        } = got
        else {
            panic!("read as {got:?}");
        };
        assert!((r - major).abs() < 1e-12 && (minor - 5.0).abs() < 1e-12);
    }
}

/// The points a plane touches at: the surface's normal there is the plane's.
#[test]
fn a_plane_touches_where_it_says() {
    let mut rng = StdRng::seed_from_u64(5);
    for (m, (lo, hi)) in kinds() {
        let AnalyticSurface::Revolved { frame, meridian } = placed(m) else {
            panic!("kind");
        };
        for _ in 0..60 {
            let v = rng.gen_range(lo..hi) * 0.98;
            let (s, c) = rng.gen_range(0.0..TAU).sin_cos();
            let p = revolved::point(&frame, &meridian, frame.x * c + frame.y * s, v);
            let n = revolved::normal_near(&frame, &meridian, p).expect("normal");
            for n in [n, -n] {
                let near = revolved::facing(&frame, &meridian, n)
                    .into_iter()
                    .map(|q| q.distance(&p))
                    .fold(f64::INFINITY, f64::min);
                assert!(near < 1e-8, "{m:?} at {v} of {FRAC_PI_2}: {near}");
            }
        }
    }
}
