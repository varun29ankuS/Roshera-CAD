//! What every kind of surface promises, checked for each against its own
//! points: derivatives, normal, curvatures, nearest point, movement, offset.

// Reason: test crate -- a panic is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::primitives::curve::{Arc, Line, NurbsCurve};
use geometry_engine::primitives::surface::{
    Cone, Cylinder, GeneralNurbsSurface, Plane, RuledSurface, Sphere, Surface, SurfaceOfRevolution,
    Torus,
};

fn surfaces() -> Vec<(&'static str, Box<dyn Surface>)> {
    let c = Point3::new(7.0, -2.0, 1.0);
    let n = Vector3::new(0.3, -0.4, 0.8).normalize().unwrap();
    let x = n.perpendicular().normalize().unwrap();
    let y = n.cross(&x);
    let at = |p: f64, q: f64, r: f64| c + x * p + y * q + n * r;
    let wavy = |shift: f64| {
        let p: Vec<Point3> = (0..7)
            .map(|i| {
                let t = i as f64;
                at(2.0 * t, (t + shift).sin(), shift)
            })
            .collect();
        NurbsCurve::fit_to_points(&p, 3, 1e-9).unwrap()
    };
    let net: Vec<Vec<Point3>> = (0..6)
        .map(|i| {
            (0..5)
                .map(|j| {
                    let (p, q) = (i as f64, j as f64);
                    at(2.0 * p, 2.0 * q, (p * 0.9).sin() + (q * 1.1).cos())
                })
                .collect()
        })
        .collect();
    let weights = (0..6)
        .map(|i| {
            (0..5)
                .map(|j| 1.0 + 0.15 * ((i + 2 * j) % 3) as f64)
                .collect()
        })
        .collect();
    let freeform = NurbsSurface::new(
        net,
        weights,
        vec![2.0, 2.0, 2.0, 2.0, 3.0, 5.0, 6.0, 6.0, 6.0, 6.0],
        vec![0.0, 0.0, 0.0, 1.0, 2.5, 4.0, 4.0, 4.0],
        3,
        2,
    )
    .unwrap();
    let part = Arc::new(at(9.0, 0.0, 0.0), y, 2.0, 0.3, 2.0).unwrap();
    vec![
        ("plane", Box::new(Plane::new(c, n, x).unwrap())),
        (
            "cylinder",
            Box::new(Cylinder::new_finite(c, n, 3.0, 8.0).unwrap()),
        ),
        (
            "part cylinder",
            Box::new(Cylinder::new_arc(c, n, 3.0, 0.4, 1.9).unwrap()),
        ),
        (
            "late cylinder",
            Box::new(Cylinder::new_arc(c, n, 3.0, 5.0, 7.4).unwrap()),
        ),
        ("sphere", Box::new(Sphere::new(c, 3.0).unwrap())),
        ("cone", Box::new(Cone::new(c, n, 0.5).unwrap())),
        ("torus", Box::new(Torus::new(c, n, 5.0, 1.5).unwrap())),
        (
            "freeform",
            Box::new(GeneralNurbsSurface { nurbs: freeform }),
        ),
        (
            "ruled",
            Box::new(RuledSurface::new(Box::new(wavy(0.0)), Box::new(wavy(4.0)))),
        ),
        (
            "turned arc",
            Box::new(SurfaceOfRevolution::new(c, n, Box::new(part), 2.0).unwrap()),
        ),
        (
            "turned line",
            Box::new(
                SurfaceOfRevolution::new(
                    c,
                    n,
                    Box::new(Line::new(at(3.0, 0.0, 0.0), at(5.0, 0.0, 4.0))),
                    std::f64::consts::TAU,
                )
                .unwrap(),
            ),
        ),
    ]
}

/// The bounds, those that run on for ever cut to a reach of ten.
fn bounds(s: &dyn Surface) -> ((f64, f64), (f64, f64)) {
    let cut = |(a, b): (f64, f64)| (a.max(-10.0), b.min(10.0));
    let (u, v) = s.parameter_bounds();
    (cut(u), cut(v))
}

fn grid(s: &dyn Surface, n: usize) -> Vec<(f64, f64)> {
    let ((u0, u1), (v0, v1)) = bounds(s);
    let k = |a: f64, b: f64, i: usize| a + (b - a) * (i as f64 + 0.37) / (n as f64 + 0.61);
    (0..n * n)
        .map(|i| (k(u0, u1, i / n), k(v0, v1, i % n)))
        .collect()
}

fn all(check: impl Fn(&dyn Surface) -> Result<(), String>) {
    let bad: Vec<String> = surfaces()
        .iter()
        .filter_map(|(name, s)| check(s.as_ref()).err().map(|e| format!("{name}: {e}")))
        .collect();
    assert!(bad.is_empty(), "\n  {}", bad.join("\n  "));
}

fn near(gap: f64, within: f64, what: &str) -> Result<(), String> {
    if gap <= within {
        Ok(())
    } else {
        Err(format!("{what} off by {gap}"))
    }
}

#[test]
fn derivatives_are_those_of_the_points() {
    const H: f64 = 1e-4;
    all(|s| {
        for (u, v) in grid(s, 7) {
            let at = |i: f64, j: f64| s.point_at(u + i * H, v + j * H).unwrap();
            let e = s.evaluate_full(u, v).unwrap();
            let (o, l, r, d, t) = (
                at(0.0, 0.0),
                at(-1.0, 0.0),
                at(1.0, 0.0),
                at(0.0, -1.0),
                at(0.0, 1.0),
            );
            let size = 1.0 + e.du.magnitude() + e.dv.magnitude();
            near(e.position.distance(&o), 1e-12 * size, "point")?;
            near(((r - l) / (2.0 * H) - e.du).magnitude(), 1e-5 * size, "du")?;
            near(((t - d) / (2.0 * H) - e.dv).magnitude(), 1e-5 * size, "dv")?;
            let uu = (r + l - o * 2.0) / (H * H);
            let vv = (t + d - o * 2.0) / (H * H);
            let uv =
                (at(1.0, 1.0) - at(1.0, -1.0) - at(-1.0, 1.0) + at(-1.0, -1.0)) / (4.0 * H * H);
            near((uu - e.duu).magnitude(), 1e-4 * size, "duu")?;
            near((vv - e.dvv).magnitude(), 1e-4 * size, "dvv")?;
            near((uv - e.duv).magnitude(), 1e-4 * size, "duv")?;
            let mut n = e.du.cross(&e.dv).normalize().unwrap();
            if s.type_name() == "Sphere" {
                // Outward, and its parameters are left-handed.
                n = -n;
            }
            near((n - e.normal).magnitude(), 1e-9, "normal")?;
            let quick = s.normal_at(u, v).unwrap();
            near((n - quick).magnitude(), 1e-9, "normal alone")?;
        }
        Ok(())
    });
}

#[test]
fn curvatures_are_those_of_the_derivatives() {
    all(|s| {
        for (u, v) in grid(s, 7) {
            let e = s.evaluate_full(u, v).unwrap();
            let n = e.normal;
            let (ee, ff, gg) = (e.du.dot(&e.du), e.du.dot(&e.dv), e.dv.dot(&e.dv));
            let (l, m, nn) = (e.duu.dot(&n), e.duv.dot(&n), e.dvv.dot(&n));
            let det = ee * gg - ff * ff;
            let gauss = (l * nn - m * m) / det;
            let mean = (ee * nn - 2.0 * ff * m + gg * l) / (2.0 * det);
            near((e.k1 * e.k2 - gauss).abs(), 1e-9, "Gaussian curvature")?;
            // About the normal given, whichever side that is.
            near((0.5 * (e.k1 + e.k2) - mean).abs(), 1e-9, "mean curvature")?;
        }
        Ok(())
    });
}

#[test]
fn the_nearest_point_is_the_nearest() {
    all(|s| {
        let ((u0, u1), (v0, v1)) = bounds(s);
        const N: usize = 160;
        let fine: Vec<Point3> = (0..=N * N + 2 * N)
            .map(|i| {
                let (i, j) = (i / (N + 1), i % (N + 1));
                let k = |a: f64, b: f64, i: usize| a + (b - a) * i as f64 / N as f64;
                s.point_at(k(u0, u1, i), k(v0, v1, j)).unwrap()
            })
            .collect();
        for (k, (u, v)) in grid(s, 6).into_iter().enumerate() {
            let on = s.point_at(u, v).unwrap();
            // Off to both sides, and out past the sides of the surface.
            let way = match k % 3 {
                0 => s.normal_at(u, v).unwrap(),
                1 => s.normal_at(u, v).unwrap() * -0.4,
                _ => Vector3::new(0.7, -1.9, 0.6),
            };
            let p = on + way;
            let (a, b) = s.closest_point(&p, Tolerance::default()).unwrap();
            let ((lu, hu), (lv, hv)) = s.parameter_bounds();
            if a < lu - 1e-9 || a > hu + 1e-9 || b < lv - 1e-9 || b > hv + 1e-9 {
                return Err(format!("nearest at ({a}, {b}), off the surface"));
            }
            let got = s.point_at(a, b).unwrap().distance(&p);
            let least = fine
                .iter()
                .map(|q| q.distance(&p))
                .fold(f64::INFINITY, f64::min);
            if got > least + 1e-9 {
                return Err(format!("nearest at {got}, another at {least}"));
            }
        }
        Ok(())
    });
}

#[test]
fn a_moved_surface_is_the_surface_moved() {
    let turn = Matrix4::from_axis_angle(&Vector3::new(0.6, 0.0, 0.8), 0.9).unwrap();
    let shift = Matrix4::from_translation(&Vector3::new(4.0, 5.0, -6.0));
    for (name, m) in [
        ("turned", shift * turn),
        (
            "doubled",
            shift * Matrix4::from_scale(&Vector3::new(2.0, 2.0, 2.0)),
        ),
        (
            "mirrored",
            Matrix4::from_scale(&Vector3::new(-1.0, 1.0, 1.0)),
        ),
    ] {
        all(|s| {
            let moved = s.transform(&m);
            for (u, v) in grid(s, 6) {
                let want = m.transform_point(&s.point_at(u, v).unwrap());
                let (a, b) = moved.closest_point(&want, Tolerance::default()).unwrap();
                near(moved.point_at(a, b).unwrap().distance(&want), 1e-6, name)?;
            }
            Ok(())
        });
    }
}

#[test]
fn an_offset_is_that_far_off_along_the_normal() {
    all(|s| {
        for d in [0.3, -0.3] {
            let off = s.offset_exact(d, Tolerance::default()).unwrap().surface;
            for (u, v) in grid(s, 5) {
                let e = s.evaluate_full(u, v).unwrap();
                let want = e.position + e.normal * d;
                let (a, b) = off.closest_point(&want, Tolerance::default()).unwrap();
                near(off.point_at(a, b).unwrap().distance(&want), 1e-6, "offset")?;
            }
        }
        Ok(())
    });
}

/// One polynomial piece can wave enough to have several nearest points of
/// its own; the nearest of them is the answer.
#[test]
fn the_nearest_is_found_where_one_piece_has_several() {
    const N: usize = 8;
    let net: Vec<Vec<Point3>> = (0..N)
        .map(|i| {
            (0..N)
                .map(|j| {
                    let up = if (i + j) % 2 == 0 { 40.0 } else { -40.0 };
                    Point3::new(i as f64, j as f64, up)
                })
                .collect()
        })
        .collect();
    let ends: Vec<f64> = [vec![0.0; N], vec![1.0; N]].concat();
    let nurbs =
        NurbsSurface::new(net, vec![vec![1.0; N]; N], ends.clone(), ends, N - 1, N - 1).unwrap();
    let s = GeneralNurbsSurface { nurbs };
    const M: usize = 200;
    let fine: Vec<Point3> = (0..(M + 1) * (M + 1))
        .map(|i| {
            let (a, b) = ((i / (M + 1)) as f64, (i % (M + 1)) as f64);
            s.point_at(a / M as f64, b / M as f64).unwrap()
        })
        .collect();
    let mut bad = 0;
    for i in 0..400 {
        let t = i as f64;
        let p = Point3::new(
            3.5 + 4.5 * (1.7 * t).sin(),
            3.5 + 4.5 * (2.3 * t).cos(),
            3.0 * (0.9 * t).sin(),
        );
        let (u, v) = s.closest_point(&p, Tolerance::default()).unwrap();
        let got = s.point_at(u, v).unwrap().distance(&p);
        let least = fine
            .iter()
            .map(|q| q.distance(&p))
            .fold(f64::INFINITY, f64::min);
        bad += usize::from(got > least + 1e-9);
    }
    assert_eq!(
        bad, 0,
        "of 400 points, a nearer one was missed for this many"
    );
}
