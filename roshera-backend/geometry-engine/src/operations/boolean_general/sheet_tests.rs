// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::operations::boolean_general::surface::AnalyticSurface;

fn surface(p: (usize, usize), knots: [Vec<f64>; 2], at: Vec<Vec<[f64; 4]>>) -> NurbsSurface {
    let point = |c: &[f64; 4]| Point3::new(c[0], c[1], c[2]);
    let [ku, kv] = knots;
    NurbsSurface::new(
        at.iter().map(|r| r.iter().map(point).collect()).collect(),
        at.iter()
            .map(|r| r.iter().map(|c| c[3]).collect())
            .collect(),
        ku,
        kv,
        p.0,
        p.1,
    )
    .unwrap()
}

/// A quarter of the cylinder of radius 5 about z, 8 tall, as the rational
/// patch a STEP file may write.
pub(super) fn quarter() -> Sheet {
    let r = 0.5_f64.sqrt();
    let row = |x: f64, y: f64, w: f64| vec![[x, y, 0.0, w], [x, y, 8.0, w]];
    let s = surface(
        (2, 1),
        [vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
        vec![row(5.0, 0.0, 1.0), row(5.0, 5.0, r), row(0.0, 5.0, 1.0)],
    );
    Sheet::new(&s).unwrap()
}

/// A bent bicubic patch of three pieces by two, its weights uneven, C2 at its
/// knots, away from the origin.
pub(super) fn bent() -> Sheet {
    let mut rows = Vec::new();
    for i in 0..6 {
        let x = i as f64;
        rows.push(
            (0..5)
                .map(|j| {
                    let y = j as f64;
                    let z = (0.9 * x).sin() * 1.5 + (1.1 * y).cos() + 0.2 * x * y;
                    let w = 1.0 + 0.35 * ((3 * i + 5 * j) % 4) as f64;
                    [40.0 + 4.0 * x, -20.0 + 5.0 * y, 7.0 + z, w]
                })
                .collect(),
        );
    }
    let s = surface(
        (3, 3),
        [
            vec![0.0, 0.0, 0.0, 0.0, 0.3, 0.7, 1.0, 1.0, 1.0, 1.0],
            vec![2.0, 2.0, 2.0, 2.0, 3.5, 4.0, 4.0, 4.0, 4.0],
        ],
        rows,
    );
    Sheet::new(&s).unwrap()
}

fn grid(c: &Cell, n: usize) -> Vec<Vector2> {
    let at = |r: (f64, f64), k: usize| r.0 + (r.1 - r.0) * k as f64 / n as f64;
    (0..=n)
        .flat_map(|i| (0..=n).map(move |j| (i, j)))
        .map(|(i, j)| Vector2::new(at(c.u, i), at(c.v, j)))
        .collect()
}

/// The derivatives are those of the map: central differences of the point and
/// of the first derivatives.
#[test]
fn a_patchs_derivatives_are_its_maps() {
    for s in [quarter(), bent()] {
        let d = s.domain();
        let inner = Cell {
            u: (d.u.0 + 0.05, d.u.1 - 0.05),
            v: (d.v.0 + 0.05, d.v.1 - 0.05),
        };
        let h = 1e-5;
        for uv in grid(&inner, 7) {
            let j = s.at(uv);
            let (e, w) = (Vector2::new(h, 0.0), Vector2::new(0.0, h));
            let by = |step: Vector2| (s.at(uv + step), s.at(uv - step));
            let ((a, b), (c, f)) = (by(e), by(w));
            let near = |x: Vector3, y: Vector3| {
                assert!(
                    (x - y).magnitude() < 1e-5 * (1.0 + y.magnitude()),
                    "{x:?} {y:?}"
                )
            };
            near((a.at - b.at) / (2.0 * h), j.du);
            near((c.at - f.at) / (2.0 * h), j.dv);
            near((a.du - b.du) / (2.0 * h), j.duu);
            near((a.dv - b.dv) / (2.0 * h), j.duv);
            near((c.dv - f.dv) / (2.0 * h), j.dvv);
        }
    }
}

/// Bounds over a cell hold everywhere in it, across knots and past the ends
/// too, and close in on the values as the cell shrinks.
#[test]
fn a_cells_bounds_hold_all_over_it() {
    for s in [quarter(), bent()] {
        let d = s.domain();
        let (lu, lv) = (d.u.1 - d.u.0, d.v.1 - d.v.0);
        for (at, size) in [
            ((0.0, 0.0), 1.0),
            ((0.2, 0.1), 0.5),
            ((-0.03, 0.9), 0.12),
            ((0.68, 0.7), 0.1),
            ((0.41, 0.33), 0.01),
        ] {
            let c = Cell {
                u: (d.u.0 + at.0 * lu, d.u.0 + (at.0 + size) * lu),
                v: (d.v.0 + at.1 * lv, d.v.0 + (at.1 + size) * lv),
            };
            let r = Patch::reach(&s, &c);
            let mut most = [0.0_f64; 5];
            for uv in grid(&c, 24) {
                let j = s.at(uv);
                for (m, v) in most.iter_mut().zip([j.du, j.dv, j.duu, j.duv, j.dvv]) {
                    *m = m.max(v.magnitude());
                }
            }
            // Between two points the second derivatives change by no more than
            // the third allow.
            let third = s.third(&c).unwrap();
            for w in grid(&c, 24).windows(2) {
                let way = (w[1].x - w[0].x).abs() + (w[1].y - w[0].y).abs();
                let (a, b) = (Patch::second(&s, w[0]), Patch::second(&s, w[1]));
                for (a, b) in a.iter().zip(b) {
                    assert!((*a - b).magnitude() <= third * way + 1e-9);
                }
            }
            let bounds = [r.su, r.sv, r.suu, r.suv, r.svv];
            for (m, b) in most.iter().zip(bounds) {
                assert!(*m <= b, "{m} over its bound {b} on {c:?}");
                if size <= 0.01 {
                    assert!(b <= 1.3 * m + 0.1 * r.su.max(r.sv), "{b} for {m}");
                }
            }
        }
    }
}

/// Beside a quarter of a cylinder: the cylinder's own distance, gradient,
/// parameters' point and second derivative.
#[test]
fn a_cylinder_written_as_a_patch_answers_as_the_cylinder() {
    let s = quarter();
    let c = AnalyticSurface::cylinder(Point3::ZERO, Vector3::Z, 5.0).unwrap();
    let none = Vector2::new(0.0, 0.0);
    for (r, deg, z) in [(5.0, 40.0, 3.0), (5.3, 12.0, 7.5), (4.8, 80.0, 0.4)] {
        let a = f64::to_radians(deg);
        let p = Point3::new(r * a.cos(), r * a.sin(), z);
        let near = Vector2::new(deg / 90.0 + 0.1, z / 8.0 - 0.1);
        let got = s.local(p, near).unwrap();
        let want = c.local(p, none).unwrap();
        let sign = got.grad.dot(&want.grad).signum();
        assert!((got.value * sign - want.value).abs() < 1e-13);
        assert!((got.grad * sign - want.grad).magnitude() < 1e-13);
        let foot = p - got.grad * got.value;
        assert!(s.point(got.uv).distance(&foot) < 1e-13);
        for d in [Vector3::X, Vector3::Y, Vector3::Z] {
            let h = Carrier::second(&s, p, near, d).unwrap() * sign;
            let want = Carrier::second(&c, p, none, d).unwrap();
            assert!((h - want).magnitude() < 1e-12, "{h:?} {want:?}");
        }
        // The bend of a ball: never under the cylinder's, nor far over it.
        for ball in [0.1, 0.01] {
            let least = 1.0 / (r - ball);
            let b = s.bend(p, ball, near).unwrap();
            assert!(b >= least * (1.0 - 1e-12), "{b} under {least}");
        }
        assert!(s.bend(p, 0.001, near).unwrap() < 1.5 / r);
    }
}

/// The bend over a ball bounds the second derivative at every point of it,
/// and a ball that reaches the focal points of the patch has none.
#[test]
fn a_balls_bend_holds_all_over_it() {
    let s = bent();
    let mut read = 0;
    for uv in grid(&s.domain(), 4) {
        for lift in [0.0, 0.3, -0.2] {
            let j = s.at(uv);
            let centre = j.at + unit(j.du.cross(&j.dv)).unwrap() * lift;
            for radius in [0.3, 0.05] {
                let Some(bound) = s.bend(centre, radius, uv) else {
                    let d = s.domain();
                    let inner = uv.x > d.u.0 && uv.x < d.u.1 && uv.y > d.v.0 && uv.y < d.v.1;
                    assert!(radius > 0.1 || !inner, "no bend of a small ball at {uv:?}");
                    continue;
                };
                read += 1;
                for k in 0..60 {
                    // Points spread through the ball.
                    let (a, b) = (2.4 * k as f64, ((k as f64 + 0.5) / 30.0 - 1.0).acos());
                    let way = Vector3::new(b.sin() * a.cos(), b.sin() * a.sin(), b.cos());
                    let p = centre + way * (radius * (k % 5) as f64 / 4.0);
                    for d in [Vector3::X, Vector3::Y, Vector3::Z, way] {
                        let h = Carrier::second(&s, p, uv, d).unwrap();
                        assert!(h.magnitude() <= bound, "{} over {bound}", h.magnitude());
                    }
                }
            }
        }
    }
    assert!(read >= 60, "{read} balls read");
    let q = quarter();
    assert!(q
        .bend(Point3::new(0.1, 0.1, 4.0), 0.2, Vector2::new(0.5, 0.5))
        .is_none());
}

/// A ball is clear of the patch only where it is: just off it, not just on
/// it.
#[test]
fn a_ball_is_clear_only_where_it_misses_the_patch() {
    let s = quarter();
    let any = Vector2::new(0.5, 0.5);
    let a = f64::to_radians(37.0);
    let at = |r: f64| Point3::new(r * a.cos(), r * a.sin(), 4.0);
    assert!(s.clear(at(7.0), 1.8, any));
    assert!(!s.clear(at(7.0), 2.0 + 1e-9, any));
    assert!(s.clear(at(3.0), 1.7, any));
    // Beside the quarter, where only the cylinder carried on would be.
    assert!(s.clear(Point3::new(-5.0, 0.0, 4.0), 4.0, any));
}

/// Moved patches answer as the moved points do.
#[test]
fn a_moved_patch_is_the_patch_moved() {
    let s = bent();
    let m = Matrix4::from_translation(&Vector3::new(3.0, -8.0, 1.0))
        * Matrix4::from_axis_angle(&Vector3::new(1.0, 2.0, 0.5).normalize().unwrap(), 0.8).unwrap()
        * Matrix4::uniform_scale(2.0);
    let moved = s.moved(&m, 2.0).unwrap();
    for uv in grid(&s.domain(), 5) {
        let j = s.at(uv);
        let p = j.at + unit(j.du.cross(&j.dv)).unwrap() * 0.1;
        let got = moved.local(m.transform_point(&p), uv).unwrap();
        assert!((got.value - 0.2).abs() < 1e-12, "{}", got.value);
        assert!((got.uv - uv).magnitude() < 1e-11);
    }
}

/// Pieces that meet in a crease are no patch a proof can lean on.
#[test]
fn a_crease_is_refused() {
    let row = |x: f64, z: f64| vec![[x, 0.0, z, 1.0], [x, 5.0, z, 1.0]];
    let sheet = |mid: f64| {
        Sheet::new(&surface(
            (2, 1),
            [
                vec![0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 1.0, 1.0],
            ],
            vec![
                row(0.0, 0.0),
                row(1.0, 0.0),
                row(2.0, 0.0),
                row(3.0, mid),
                row(4.0, 1.0),
            ],
        ))
    };
    assert!(sheet(0.0).is_ok());
    assert_eq!(sheet(0.01).err(), Some(Flaw::Crease));
}

/// A flat piece and a bent one in one tangent plane: a ball over the flat one
/// that reaches the bent one bends as that does.
#[test]
fn a_seam_the_curvature_jumps_at_is_seen() {
    let row = |x: f64, z: f64| vec![[x, 0.0, z, 1.0], [x, 5.0, z, 1.0]];
    let s = Sheet::new(&surface(
        (2, 1),
        [
            vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
        ],
        vec![row(0.0, 0.0), row(2.0, 0.0), row(6.0, 0.0), row(8.0, 2.0)],
    ))
    .unwrap();
    let near = Vector2::new(0.45, 0.5);
    let centre = s.point(near);
    assert!(centre.z.abs() < 1e-15 && centre.x < 4.0);
    let over = 4.0 - centre.x + 0.05;
    let past = centre + Vector3::X * over;
    let h = Carrier::second(&s, past, near, Vector3::X)
        .unwrap()
        .magnitude();
    assert!(h > 0.1, "{h}");
    assert!(s.bend(centre, over + 0.01, near).unwrap() >= h);
    assert!(s.bend(centre, 0.01, near).unwrap() < 1e-9);
    let across = Cell {
        u: (0.4, 0.6),
        v: (0.0, 1.0),
    };
    assert!(s.third(&across).is_none());
}

/// A foot is found where the parameter itself is held to fewer places than
/// the point: far along its range, on a patch the parameter runs fast over,
/// the last step only turns over its last digit.
#[test]
fn a_foot_is_found_where_the_parameter_is_the_coarser() {
    let (from, to) = (300.0, 307.0);
    let row = |i: usize| {
        (0..4).map(move |j| {
            let (x, y) = (i as f64 / 3.0, j as f64 / 3.0);
            let z = 0.4 * x * x + 9.0 * y * (1.0 - y);
            [40.0 + 1.6 * x, 252.0 * y - 120.0, 7.0 + z, 1.0]
        })
    };
    let s = surface(
        (3, 3),
        [
            vec![0.0, 0.0, 0.0, 0.0, 1.6, 1.6, 1.6, 1.6],
            vec![from, from, from, from, to, to, to, to],
        ],
        (0..4).map(|i| row(i).collect()).collect(),
    );
    let s = Sheet::new(&s).unwrap();
    let mut lost = Vec::new();
    for i in 1..60 {
        for j in 1..60 {
            let along = |k: i32| f64::from(k) / 60.0;
            let uv = Vector2::new(1.6 * along(i), from + (to - from) * along(j));
            // Half-way between two parameters there are.
            let next = Vector2::new(uv.x, uv.y.next_up());
            let p = (s.point(uv) + s.point(next)) * 0.5;
            let near = |f: Vector2| s.point(f).distance(&p) < 1e-11;
            if !s.image(p, uv).is_some_and(near) {
                lost.push((uv.x, uv.y));
            }
        }
    }
    let some = &lost[..lost.len().min(4)];
    assert!(lost.is_empty(), "{} lost, as {some:?}", lost.len());
}

/// A patch is out of a box its control points reach into, and is not where it
/// passes through a corner of it.
#[test]
fn a_patch_stays_out_of_a_box_only_its_control_points_reach() {
    let s = quarter();
    // The quarter of radius 5 has a control point at (5, 5).
    let bb = |lo: f64| (Point3::new(lo, lo, 1.0), Point3::new(6.0, 6.0, 2.0));
    let on = 5.0 * 0.5_f64.sqrt();
    assert!(s.stays_out(&bb(4.0)));
    assert!(s.stays_out(&bb(on + 0.05)));
    assert!(!s.stays_out(&bb(on - 1e-9)));
}
