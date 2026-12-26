// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::sheet_tests::{bent, quarter};
use super::*;

fn unit(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3::new(x, y, z).normalize().unwrap()
}

/// The quarter cylinder of radius 5: the ray's quadratic says where.
#[test]
fn a_line_meets_a_quarter_cylinder_where_its_quadratic_says() {
    let sheet = quarter();
    for (p, d, met) in [
        (Point3::new(0.5, 0.5, 4.0), unit(1.0, 1.0, 0.1), 1),
        (Point3::new(10.0, 0.0, 4.0), unit(-1.0, 0.55, 0.0), 2),
        (Point3::new(0.5, 0.5, 4.0), unit(-1.0, -1.0, 0.1), 1),
        (Point3::new(0.5, 0.5, 30.0), unit(1.0, 1.0, 0.0), 0),
    ] {
        let found = sheet.met_by(p, d, 0.0).unwrap();
        let ahead = found.iter().filter(|m| m.t > 0.0).count();
        let want = if d.x < 0.0 && d.y < 0.0 { 0 } else { met };
        assert_eq!(ahead, want, "{p:?} {d:?}: {found:?}");
        for m in found {
            let q = p + d * m.t;
            assert!((q.x.hypot(q.y) - 5.0).abs() < 1e-11, "{q:?}");
            assert!(sheet.point(m.uv).distance(&q) < 1e-11);
        }
    }
}

/// A line that touches the cylinder is told by no count.
#[test]
fn a_line_that_touches_the_patch_is_not_told() {
    let sheet = quarter();
    let r = 0.5_f64.sqrt();
    let touch = Point3::new(5.0 * r, 5.0 * r, 4.0);
    let d = unit(1.0, -1.0, 0.0);
    assert!(sheet.met_by(touch - d * 9.0, d, 0.0).is_none());
    let beside = Point3::new(5.01 * r, 5.01 * r, 4.0);
    assert!(sheet.met_by(beside - d * 9.0, d, 0.0).unwrap().is_empty());
}

/// Lines both ways through a bent patch of several pieces: every crossing a
/// fine mesh of it shows, and no other, wherever none passes near a mesh
/// edge or the patch's own.
#[test]
fn every_crossing_of_a_bent_patch_is_found_and_no_other() {
    const N: usize = 160;
    let sheet = bent();
    let whole = sheet.domain();
    let at = |i: usize, j: usize| {
        sheet.point(Vector2::new(
            whole.u.0 + (whole.u.1 - whole.u.0) * i as f64 / N as f64,
            whole.v.0 + (whole.v.1 - whole.v.0) * j as f64 / N as f64,
        ))
    };
    let grid: Vec<Vec<Point3>> = (0..=N)
        .map(|i| (0..=N).map(|j| at(i, j)).collect())
        .collect();
    let inside = |uv: Vector2, by: f64| {
        let (u, v) = (
            (uv.x - whole.u.0) / (whole.u.1 - whole.u.0),
            (uv.y - whole.v.0) / (whole.v.1 - whole.v.0),
        );
        (u.min(1.0 - u).min(v).min(1.0 - v)) > by
    };
    let (mut many, mut compared) = (0, 0);
    for k in 0..90 {
        let turn = |a: f64| (k as f64 * a).fract();
        let (a, b) = (turn(0.618_034), turn(0.414_214));
        let aim = sheet.point(Vector2::new(
            whole.u.0 + (whole.u.1 - whole.u.0) * (0.1037 + 0.8 * a),
            whole.v.0 + (whole.v.1 - whole.v.0) * (0.1019 + 0.8 * b),
        ));
        // From steep to nearly along the patch.
        let d = unit(
            turn(0.324_718) - 0.5,
            turn(0.754_878) - 0.5,
            0.01 + 0.15 * a,
        );
        let p = aim - d * 100.0;
        let Some(found) = sheet.met_by(p, d, 0.0) else {
            continue;
        };
        assert!(
            found.iter().any(|m| (m.t - 100.0).abs() < 1e-9),
            "ray {k} misses the point it is aimed at: {found:?}"
        );
        if found
            .iter()
            .any(|m| inside(m.uv, -0.04) && !inside(m.uv, 0.02))
        {
            continue;
        }
        let mut shown = 0;
        for i in 0..N {
            for j in 0..N {
                let [a, b, c, e] = [
                    grid[i][j],
                    grid[i + 1][j],
                    grid[i + 1][j + 1],
                    grid[i][j + 1],
                ];
                for [a, b, c] in [[a, b, c], [a, c, e]] {
                    let side = |x: Point3, y: Point3| d.dot(&(x - p).cross(&(y - p))) > 0.0;
                    let (s, t, r) = (side(a, b), side(b, c), side(c, a));
                    shown += usize::from(s == t && t == r);
                }
            }
        }
        let within = found.iter().filter(|m| inside(m.uv, 0.0)).count();
        assert_eq!(within, shown, "ray {k}: {found:?}");
        compared += 1;
        many += usize::from(within > 1);
    }
    assert!(
        compared >= 40 && many >= 3,
        "{compared} compared, {many} met more than once"
    );
}
