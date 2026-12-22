//! What every kind of curve promises, checked for each against its own
//! points: length, nearest point, parts, reversal, movement, box, and its
//! form as a spline.

// Reason: test crate -- a panic is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::primitives::curve::{
    Arc, Circle, Continuity, Curve, Ellipse, Line, NurbsCurve, ParameterRange, Polyline,
};
use geometry_engine::primitives::surface::{RuledSurface, Surface, SurfaceOfRevolution};

fn curves() -> Vec<(&'static str, Box<dyn Curve>)> {
    let c = Point3::new(7.0, -2.0, 1.0);
    let n = Vector3::new(0.3, -0.4, 0.8).normalize().unwrap();
    let x = n.perpendicular().normalize().unwrap();
    let y = n.cross(&x);
    let ellipse = |lo: f64, hi: f64| {
        let mut e = Ellipse::new(c, x, y, 5.0, 2.0).unwrap();
        e.range = ParameterRange::new(lo, hi);
        e
    };
    let points = |k: usize| -> Vec<Point3> {
        (0..k)
            .map(|i| {
                let t = i as f64 * 0.7;
                c + x * (3.0 * t) + y * (2.0 * t.sin()) + n * (t.cos())
            })
            .collect()
    };
    let s = NurbsCurve::fit_to_points(&points(9), 3, 1e-9).unwrap();
    let knots = s.knots.iter().map(|k| 4.0 + 9.0 * k).collect();
    let weights = (0..s.weights.len())
        .map(|i| 1.0 + 0.1 * (i % 3) as f64)
        .collect();
    let spline = NurbsCurve::new(3, s.control_points, weights, knots).unwrap();
    vec![
        ("line", Box::new(Line::new(c, c + x * 3.0 + n))),
        ("arc", Box::new(Arc::new(c, n, 3.0, 0.4, 1.3).unwrap())),
        ("long arc", Box::new(Arc::new(c, n, 3.0, 5.0, 4.6).unwrap())),
        (
            "backward arc",
            Box::new(Arc::new(c, n, 3.0, 1.0, -2.2).unwrap()),
        ),
        ("circle", Box::new(Circle::new(c, n, 3.0).unwrap())),
        ("ellipse", Box::new(ellipse(0.0, std::f64::consts::TAU))),
        ("trimmed ellipse", Box::new(ellipse(0.3, 2.9))),
        ("late ellipse", Box::new(ellipse(5.0, 7.5))),
        ("polyline", Box::new(Polyline::new(points(6)).unwrap())),
        ("spline", Box::new(spline)),
    ]
}

/// Points of the curve at even steps of its parameter, with the parameters.
fn along(c: &dyn Curve, n: usize) -> Vec<(f64, Point3)> {
    let r = c.parameter_range();
    (0..=n)
        .map(|i| r.start + (r.end - r.start) * i as f64 / n as f64)
        .map(|t| (t, c.point_at(t).unwrap()))
        .collect()
}

/// Runs `check` on every kind of curve and names all that break it.
fn all(check: impl Fn(&dyn Curve) -> Result<(), String>) {
    let bad: Vec<String> = curves()
        .iter()
        .filter_map(|(name, c)| check(c.as_ref()).err().map(|e| format!("{name}: {e}")))
        .collect();
    assert!(bad.is_empty(), "\n  {}", bad.join("\n  "));
}

/// Agreement to 1e-5: the chords a length is checked against cut the corners
/// of a polyline by a few millionths.
fn same(got: f64, want: f64, what: &str) -> Result<(), String> {
    if (got - want).abs() <= 1e-5 {
        Ok(())
    } else {
        Err(format!("{what} {got} for {want}"))
    }
}

/// The length of the chords between fine samples, freed of its leading error
/// by a second, coarser one (Richardson).
fn measured(c: &dyn Curve, a: f64, b: f64) -> f64 {
    let run = |n: usize| -> f64 {
        let p: Vec<Point3> = (0..=n)
            .map(|i| c.point_at(a + (b - a) * i as f64 / n as f64).unwrap())
            .collect();
        p.windows(2).map(|w| w[0].distance(&w[1])).sum()
    };
    (4.0 * run(48_000) - run(24_000)) / 3.0
}

#[test]
fn length_is_the_length_of_the_curve() {
    all(|c| {
        let r = c.parameter_range();
        let tol = Tolerance::default();
        same(c.arc_length(tol), measured(c, r.start, r.end), "length")?;
        let at = |k: f64| r.start + (r.end - r.start) * k;
        let part = c.arc_length_between(at(0.2), at(0.65), tol).unwrap();
        same(part, measured(c, at(0.2), at(0.65)), "part")
    });
}

#[test]
fn a_parameter_at_a_length_is_that_far_along() {
    all(|c| {
        let tol = Tolerance::default();
        let whole = c.arc_length(tol);
        let r = c.parameter_range();
        for k in [0.0, 0.17, 0.5, 0.93, 1.0] {
            let t = c.parameter_at_length(k * whole, tol).unwrap();
            same(measured(c, r.start, t), k * whole, "distance along")?;
        }
        Ok(())
    });
}

#[test]
fn the_nearest_point_is_the_nearest() {
    all(|c| {
        let fine = along(c, 20_000);
        for (i, off) in [
            (0, 0.4),
            (3, 2.0),
            (6, 1.1),
            (11, 3.5),
            (14, 0.0),
            (20, 0.7),
        ] {
            let (_, on) = fine[i * 1000];
            for d in [
                Vector3::X,
                Vector3::Y,
                Vector3::Z,
                Vector3::new(-0.6, 0.0, 0.8),
            ] {
                let p = on + d * off;
                let (t, q) = c.closest_point(&p, Tolerance::default()).unwrap();
                let r = c.parameter_range();
                if t < r.start - 1e-9 || t > r.end + 1e-9 {
                    return Err(format!("nearest at {t}, off the curve"));
                }
                if c.point_at(t).unwrap().distance(&q) > 1e-9 {
                    return Err("nearest point is not the one at its parameter".into());
                }
                let least = fine
                    .iter()
                    .map(|(_, f)| f.distance(&p))
                    .fold(f64::INFINITY, f64::min);
                if q.distance(&p) > least + 1e-9 {
                    return Err(format!("nearest at {}, another at {least}", q.distance(&p)));
                }
            }
        }
        Ok(())
    });
}

#[test]
fn a_point_of_the_curve_is_found_on_it() {
    all(|c| {
        let tol = Tolerance::default();
        for (t, p) in along(c, 7).into_iter().skip(1).take(6) {
            let got = c.parameters_at_point(&p, tol);
            if !got.iter().any(|g| (g - t).abs() < 1e-6) {
                return Err(format!("{t} not among {got:?}"));
            }
        }
        Ok(())
    });
}

/// Whether `part` is the stretch of `c` from `a` to `b`.
fn is_part(part: &dyn Curve, c: &dyn Curve, a: f64, b: f64) -> Result<(), String> {
    let r = part.parameter_range();
    let tol = Tolerance::default();
    let near = |t: f64, u: f64, what: &str| {
        let gap = part.point_at(t).unwrap().distance(&c.point_at(u).unwrap());
        same(gap, 0.0, what)
    };
    near(r.start, a, "start off by")?;
    near(r.end, b, "end off by")?;
    for (_, p) in along(part, 9) {
        let (t, q) = c.closest_point(&p, tol).unwrap();
        same(q.distance(&p), 0.0, "strays by")?;
        let (lo, hi) = (a.min(b) - 1e-6, a.max(b) + 1e-6);
        if (t < lo || t > hi) && !c.is_closed() {
            return Err(format!("reaches {t}, outside {a}..{b}"));
        }
    }
    Ok(())
}

#[test]
fn parts_are_parts_of_the_curve() {
    all(|c| {
        let r = c.parameter_range();
        let at = |k: f64| r.start + (r.end - r.start) * k;
        let (a, b) = c.split(at(0.4)).unwrap();
        is_part(a.as_ref(), c, r.start, at(0.4)).map_err(|e| format!("first half: {e}"))?;
        is_part(b.as_ref(), c, at(0.4), r.end).map_err(|e| format!("second half: {e}"))?;
        let mid = c.subcurve(at(0.25), at(0.7)).unwrap();
        is_part(mid.as_ref(), c, at(0.25), at(0.7)).map_err(|e| format!("middle: {e}"))?;
        if a.check_continuity(b.as_ref(), true, Tolerance::default()) == Continuity::G0
            && c.type_name() != "Polyline"
        {
            return Err("its halves are said not to join smoothly".into());
        }
        Ok(())
    });
}

#[test]
fn reversed_runs_the_other_way() {
    all(|c| {
        let back = c.reversed();
        is_part(
            back.as_ref(),
            c,
            c.parameter_range().end,
            c.parameter_range().start,
        )?;
        let (fwd, bwd) = (along(c, 8), along(back.as_ref(), 8));
        for (f, b) in fwd.iter().rev().zip(&bwd) {
            same(f.1.distance(&b.1), 0.0, "off by")?;
        }
        Ok(())
    });
}

#[test]
fn a_moved_curve_is_the_curve_moved() {
    let turn = Matrix4::from_axis_angle(&Vector3::new(0.6, 0.0, 0.8), 0.9).unwrap();
    let shift = Matrix4::from_translation(&Vector3::new(4.0, 5.0, -6.0));
    let motions = [
        ("turned", shift * turn),
        (
            "doubled",
            shift * Matrix4::from_scale(&Vector3::new(2.0, 2.0, 2.0)),
        ),
        (
            "mirrored",
            Matrix4::from_scale(&Vector3::new(-1.0, 1.0, 1.0)),
        ),
        (
            "stretched",
            turn * Matrix4::from_scale(&Vector3::new(1.0, 1.7, 0.6)),
        ),
    ];
    for (name, m) in motions {
        all(|c| {
            let moved = c.transform(&m);
            let (a, b) = (c.parameter_range(), moved.parameter_range());
            // A mirrored arc is walked backwards: `transform` turns its edge.
            let ends = if name == "mirrored" && moved.type_name() == "Arc" {
                [(a.start, b.end), (a.end, b.start)]
            } else {
                [(a.start, b.start), (a.end, b.end)]
            };
            for (t, u) in ends {
                let want = m.transform_point(&c.point_at(t).unwrap());
                same(want.distance(&moved.point_at(u).unwrap()), 0.0, name)?;
            }
            for (_, p) in along(c, 12) {
                let want = m.transform_point(&p);
                let (_, q) = moved.closest_point(&want, Tolerance::default()).unwrap();
                same(want.distance(&q), 0.0, name)?;
            }
            Ok(())
        });
    }
}

#[test]
fn the_box_holds_the_curve_and_the_spline_form_is_it() {
    all(|c| {
        let (lo, hi) = c.bounding_box();
        for (_, p) in along(c, 500) {
            let out = [
                lo.x - p.x,
                lo.y - p.y,
                lo.z - p.z,
                p.x - hi.x,
                p.y - hi.y,
                p.z - hi.z,
            ];
            if out.iter().any(|d| *d > 1e-9) {
                return Err(format!("{p:?} is outside its box"));
            }
        }
        let r = c.parameter_range();
        is_part(&c.to_nurbs(), c, r.start, r.end).map_err(|e| format!("as a spline: {e}"))
    });
}

/// A surface swept from a curve runs over the whole of it, whatever the
/// curve's own parameters run over.
fn sweeps(s: &dyn Surface, c: &dyn Curve) -> Result<(), String> {
    let ((u0, u1), (v0, _)) = s.parameter_bounds();
    let tol = Tolerance::default();
    let r = c.parameter_range();
    for (u, t) in [(u0, r.start), (u1, r.end)] {
        let gap = s.point_at(u, v0).unwrap().distance(&c.point_at(t).unwrap());
        same(gap, 0.0, "end off by")?;
    }
    for k in 1..12 {
        let p = s.point_at(u0 + (u1 - u0) * k as f64 / 12.0, v0).unwrap();
        let (_, q) = c.closest_point(&p, tol).unwrap();
        same(q.distance(&p), 0.0, "strays by")?;
    }
    for (_, p) in along(c, 12) {
        let (u, v) = s.closest_point(&p, tol).unwrap();
        same(s.point_at(u, v).unwrap().distance(&p), 0.0, "misses it by")?;
    }
    Ok(())
}

#[test]
fn a_wall_ruled_from_a_curve_runs_over_all_of_it() {
    let up = Matrix4::from_translation(&Vector3::new(1.0, 2.0, 9.0));
    all(|c| sweeps(&RuledSurface::new(c.clone_box(), c.transform(&up)), c));
}

#[test]
fn a_surface_turned_from_a_curve_runs_over_all_of_it() {
    let axis = Vector3::new(0.1, 1.0, 0.2).normalize().unwrap();
    let origin = Point3::new(60.0, 0.0, 0.0);
    all(|c| {
        let s = SurfaceOfRevolution::new(origin, axis, c.clone_box(), 1.0).unwrap();
        sweeps(&s, c)
    });
}
