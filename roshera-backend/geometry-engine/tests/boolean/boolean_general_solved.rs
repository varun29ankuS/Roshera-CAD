// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Branches no closed form holds, solved for on both surfaces: what the
//! proofs trust the surfaces for (`carrier.rs`), the curve (`solved.rs`), and
//! the search for every branch (`ssi/solve.rs`). Distances are this file's own.

use std::f64::consts::TAU;
use std::sync::Arc;

use geometry_engine::math::{BBox, Matrix4, Point3, Tolerance, Vector2, Vector3};
use geometry_engine::operations::boolean_general::carrier::{Carrier, Cell, Patch};
use geometry_engine::operations::boolean_general::ssi::solve::{intersect_carriers, Found};
use geometry_engine::operations::boolean_general::ssi::{
    intersect, BranchCurve, SurfaceIntersection,
};
use geometry_engine::operations::boolean_general::{AnalyticSurface as A, SolvedBranch};
use geometry_engine::primitives::curve::Curve;

/// A small fixed generator (xorshift), so every run reads the same cases.
struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn within(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }
    fn vector(&mut self, r: f64) -> Vector3 {
        Vector3::new(self.within(-r, r), self.within(-r, r), self.within(-r, r))
    }
    fn direction(&mut self) -> Vector3 {
        loop {
            let v = self.vector(1.0);
            let m = v.magnitude();
            if m > 0.1 && m < 1.0 {
                return v * (1.0 / m);
            }
        }
    }
}

/// The distance from `p` to a torus, a cylinder or a cone given as made.
#[derive(Clone, Copy, Debug)]
enum S {
    Torus(Point3, Vector3, f64, f64),
    Rod(Point3, Vector3, f64),
    Cone(Point3, Vector3, f64),
}

impl S {
    fn build(&self) -> A {
        match *self {
            S::Torus(c, a, big, small) => A::torus(c, a, big, small),
            S::Rod(o, a, r) => A::cylinder(o, a, r),
            S::Cone(o, a, half) => A::cone(o, a, half),
        }
        .unwrap()
    }
    fn off(&self, p: Point3) -> f64 {
        let (o, a) = match *self {
            S::Torus(o, a, ..) | S::Rod(o, a, _) | S::Cone(o, a, _) => (o, a),
        };
        let h = (p - o).dot(&a);
        let rho = (p - o - a * h).magnitude();
        match *self {
            S::Torus(_, _, big, small) => (rho - big).hypot(h) - small,
            S::Rod(_, _, r) => rho - r,
            S::Cone(_, _, half) => rho * half.cos() - h * half.sin(),
        }
    }
}

fn solve(a: &S, b: &S, half: f64) -> Result<Found, String> {
    let (sa, sb) = (a.build(), b.build());
    let (ca, cb): (Arc<dyn Carrier>, Arc<dyn Carrier>) = (Arc::new(sa), Arc::new(sb));
    let h = Vector3::new(half, half, half);
    intersect_carriers(&sa, &ca, &cb, -h, h).map_err(|e| e.to_string())
}

fn pairs() -> Vec<(&'static str, S, S)> {
    let ring = S::Torus(Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
    let dir = |x: f64, y: f64, z: f64| {
        let v = Vector3::new(x, y, z);
        v * (1.0 / v.magnitude())
    };
    vec![
        (
            "rod across the tube",
            ring,
            S::Rod(Point3::new(5.7, 0.4, 0.0), dir(0.3, 0.2, 1.0), 0.8),
        ),
        (
            "rod through both sides",
            ring,
            S::Rod(Point3::new(0.0, 0.7, 0.3), dir(1.0, 0.1, 0.05), 1.1),
        ),
        (
            "cone",
            ring,
            S::Cone(Point3::new(5.0, 1.0, -7.0), dir(0.1, -0.15, 1.0), 0.2),
        ),
        (
            "ring",
            ring,
            S::Torus(Point3::new(9.0, 0.3, 0.2), dir(0.2, 1.0, 0.3), 3.0, 1.0),
        ),
        (
            "wide rod",
            ring,
            S::Rod(Point3::new(2.0, 1.0, 0.0), dir(0.1, 0.4, 1.0), 4.5),
        ),
    ]
}

/// The bounds a proof trusts hold: read densely over balls and cells, no
/// derivative is larger than the bound, and the bound is not idle.
#[test]
fn the_bounds_over_a_ball_and_a_cell_hold() {
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let all = [
        A::plane(Point3::ORIGIN, Vector3::Z).unwrap(),
        A::cylinder(Point3::ORIGIN, Vector3::Z, 2.0).unwrap(),
        A::cone(Point3::ORIGIN, Vector3::Z, 0.5).unwrap(),
        A::sphere(Point3::ORIGIN, 3.0).unwrap(),
        A::torus(Point3::ORIGIN, Vector3::Z, 6.0, 2.0).unwrap(),
        A::torus(Point3::ORIGIN, Vector3::Z, 2.0, 3.0).unwrap(),
    ];
    let near = Vector2::ZERO;
    for s in &all {
        let (mut read, mut tight): (usize, f64) = (0, 0.0);
        for _ in 0..300 {
            let c = rng.vector(8.0);
            let r = rng.within(0.01, 1.0);
            let Some(bend) = s.bend(c, r, near) else {
                continue;
            };
            let twist = s.twist(c, r, near).unwrap();
            read += 1;
            for _ in 0..40 {
                let p = c + rng.direction() * (r * rng.unit().cbrt());
                let d = rng.direction();
                let e = rng.direction();
                let h = 1e-5;
                let l = s.local(p, near).unwrap();
                assert!((l.grad.magnitude() - 1.0).abs() < 1e-12);
                let g = |q: Point3| s.local(q, near).unwrap();
                // The gradient is the value's derivative, the second
                // derivative the gradient's.
                let slope = (g(p + d * h).value - g(p - d * h).value) / (2.0 * h);
                assert!(
                    (slope - l.grad.dot(&d)).abs() < 1e-5 * (1.0 + bend * bend),
                    "{s:?}"
                );
                let w = Carrier::second(s, p, near, d).unwrap();
                let turn = (g(p + d * h).grad - g(p - d * h).grad) * (0.5 / h);
                assert!(
                    (turn - w).magnitude() < 1e-5 * (1.0 + bend + bend.powi(3)),
                    "{s:?} {turn:?} {w:?}"
                );
                assert!(
                    w.magnitude() <= bend * (1.0 + 1e-12),
                    "{s:?}: {} > {bend}",
                    w.magnitude()
                );
                let third = (Carrier::second(s, p + e * h, near, d).unwrap()
                    - Carrier::second(s, p - e * h, near, d).unwrap())
                    * (0.5 / h);
                assert!(
                    third.magnitude() <= twist * (1.0 + 1e-6) + 1e-6,
                    "{s:?}: third {} > {twist}",
                    third.magnitude()
                );
                if bend > 0.0 {
                    tight = tight.max(w.magnitude() / bend);
                }
            }
            if s.clear(c, r, near) {
                assert!(s.distance(c) > r);
            }
        }
        assert!(read > 20, "{s:?}: {read} balls read");
        assert!(
            matches!(s, A::Plane { .. }) || tight > 0.5,
            "{s:?}: idle bound {tight}"
        );
        for cell in s.cells(Point3::new(-9.0, -9.0, -9.0), Point3::new(9.0, 9.0, 9.0)) {
            let part = Cell {
                u: (cell.u.0, 0.5 * (cell.u.0 + cell.u.1)),
                v: (0.5 * (cell.v.0 + cell.v.1), cell.v.1),
            };
            let (r, third) = (s.reach(&part), s.third(&part).unwrap());
            for _ in 0..50 {
                let uv = Vector2::new(
                    rng.within(part.u.0, part.u.1),
                    rng.within(part.v.0, part.v.1),
                );
                let (p, su, sv) = s.jet(uv);
                assert!(s.distance(p) < 1e-12);
                let [a, b, c] = Patch::second(s, uv);
                for (got, most) in [(su, r.su), (sv, r.sv), (a, r.suu), (b, r.suv), (c, r.svv)] {
                    assert!(
                        got.magnitude() <= most * (1.0 + 1e-12),
                        "{s:?} {} > {most}",
                        got.magnitude()
                    );
                }
                let h = 1e-5;
                let (du, dv) = (Vector2::new(h, 0.0), Vector2::new(0.0, h));
                let by = |d: Vector2| (s.jet(uv + d), s.jet(uv - d));
                let (pu, mu) = by(du);
                let (pv, mv) = by(dv);
                for (got, fd) in [
                    (su, (pu.0 - mu.0) * (0.5 / h)),
                    (sv, (pv.0 - mv.0) * (0.5 / h)),
                    (a, (pu.1 - mu.1) * (0.5 / h)),
                    (b, (pv.1 - mv.1) * (0.5 / h)),
                    (c, (pv.2 - mv.2) * (0.5 / h)),
                ] {
                    assert!((got - fd).magnitude() < 1e-7, "{s:?}: {got:?} {fd:?}");
                }
                let fd3 = (Patch::second(s, uv + du)[0] - Patch::second(s, uv - du)[0]) * (0.5 / h);
                assert!(fd3.magnitude() <= third + 1e-6);
            }
        }
    }
}

/// 1,000 points of every branch lie on both surfaces to 1e-12, the first two
/// derivatives are the curve's, and a closed branch closes smoothly after one
/// period.
#[test]
fn a_branch_is_the_solution_on_both_surfaces() {
    let (mut open, mut closed) = (0, 0);
    // In a box that holds them whole, and in one that cuts them.
    let cases = pairs()
        .into_iter()
        .flat_map(|(n, a, b)| [(n, a, b, 12.0), (n, a, b, 1.2), (n, a, b, 5.5)]);
    for (name, a, b, half) in cases {
        let found = solve(&a, &b, half).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            half < 12.0 || !found.branches.is_empty(),
            "{name}: no branch"
        );
        for c in &found.branches {
            let (lo, hi) = c.domain();
            if c.is_closed() {
                closed += 1;
            } else {
                open += 1;
                for t in [lo, hi] {
                    let p = c.point_at(t).unwrap();
                    assert!(
                        p.x.abs().max(p.y.abs()).max(p.z.abs()) > half,
                        "{name}: ends inside at {p:?}"
                    );
                }
            }
            let mut worst: f64 = 0.0;
            for k in 0..=1000 {
                let t = lo + (hi - lo) * k as f64 / 1000.0;
                let q = c.evaluate(t).unwrap();
                worst = worst
                    .max(a.off(q.position).abs())
                    .max(b.off(q.position).abs());
                let v = q.derivative1.magnitude();
                assert!(v > 0.7 && v < 1.4, "{name}: speed {v}");
                let h = 1e-5;
                let near_station = c.stations_near(t, 2.0 * h);
                if t - h > lo && t + h < hi && !near_station {
                    let (p, m) = (c.evaluate(t + h).unwrap(), c.evaluate(t - h).unwrap());
                    let d1 = (p.position - m.position) * (0.5 / h);
                    let d2 = (p.derivative1 - m.derivative1) * (0.5 / h);
                    assert!(
                        (d1 - q.derivative1).magnitude() < 1e-8,
                        "{name}: {d1:?} {:?}",
                        q.derivative1
                    );
                    let own = q.derivative2.unwrap();
                    assert!(
                        (d2 - own).magnitude() < 1e-7 * (1.0 + own.magnitude().powi(3)),
                        "{name}: {d2:?} {own:?}"
                    );
                }
            }
            assert!(worst < 1e-12, "{name}: off by {worst:e}");
            // Once continuously differentiable across each station.
            for t in c.breakpoints() {
                let h = 1e-9;
                let (p, m) = (c.evaluate(t + h).unwrap(), c.evaluate(t - h).unwrap());
                assert!(
                    (p.derivative1 - m.derivative1).magnitude() < 1e-7,
                    "{name}: a corner at {t}"
                );
                assert!((p.derivative1.magnitude() - 1.0).abs() < 1e-7);
            }
            if c.is_closed() {
                let period = c.period().unwrap();
                assert_eq!(period, hi - lo);
                let (p, q) = (c.evaluate(lo).unwrap(), c.evaluate(hi).unwrap());
                assert!(p.position.distance(&q.position) < 1e-12);
                assert!((p.derivative1 - q.derivative1).magnitude() < 1e-12);
                // No smaller period: nothing inside comes back to the start.
                for k in 1..400 {
                    let t = lo + period * k as f64 / 400.0;
                    let d = c.point_at(t).unwrap().distance(&p.position);
                    assert!(d > 1e-3 * period, "{name}: back at {t}");
                }
            }
        }
    }
    assert!(open > 0 && closed > 5, "{open} open, {closed} closed");
}

/// Whether a reading's step crosses a station, where the second derivative
/// steps.
trait Near {
    fn stations_near(&self, t: f64, h: f64) -> bool;
}
impl Near for SolvedBranch {
    fn stations_near(&self, t: f64, h: f64) -> bool {
        self.breakpoints().iter().any(|b| (b - t).abs() <= h)
    }
}

/// Every branch is found: wherever the other surface's distance changes sign
/// between two neighbours of a fine grid on the first, a branch passes
/// between them; and no branch comes twice.
#[test]
fn no_branch_is_missed_and_none_comes_twice() {
    let mut rng = Rng(0x2545f4914f6cdd1d);
    let (mut solved, mut refused, mut loops) = (0, Vec::new(), 0);
    for case in 0..60 {
        let ring = S::Torus(Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
        let o = rng.vector(5.0);
        let d = rng.direction();
        let other = match case % 3 {
            0 => S::Rod(o, d, rng.within(0.3, 5.0)),
            1 => S::Cone(o - d * 8.0, d, rng.within(0.1, 0.9)),
            _ => S::Torus(o, d, rng.within(3.0, 7.0), rng.within(0.5, 2.5)),
        };
        let found = match solve(&ring, &other, 9.0) {
            Ok(f) => f,
            Err(e) => {
                refused.push(format!("{other:?}: {e}"));
                continue;
            }
        };
        solved += 1;
        loops += found.branches.len();
        const N: usize = 160;
        let at = |i: usize, j: usize| {
            let (su, cu) = (TAU * i as f64 / N as f64).sin_cos();
            let (sv, cv) = (TAU * j as f64 / N as f64).sin_cos();
            let rho = 6.0 + 2.0 * cv;
            Point3::new(rho * cu, rho * su, 2.0 * sv)
        };
        let step = TAU * 8.0 / N as f64;
        let traced: Vec<Vec<Point3>> = found
            .branches
            .iter()
            .map(|b| {
                let (lo, hi) = b.domain();
                let n = ((hi - lo) / (0.25 * step)).ceil() as usize + 1;
                (0..=n)
                    .map(|k| b.point_at(lo + (hi - lo) * k as f64 / n as f64).unwrap())
                    .collect()
            })
            .collect();
        for i in 0..N {
            for j in 0..N {
                let p = at(i, j);
                for q in [at(i + 1, j), at(i, j + 1)] {
                    let (x, y) = (other.off(p), other.off(q));
                    // The cone's formula is its one nappe's near it alone.
                    let real = !matches!(other, S::Cone(o, d, _) if (p - o).dot(&d) < 0.5);
                    if real && (x < 0.0) != (y < 0.0) {
                        let d = traced
                            .iter()
                            .flatten()
                            .map(|t| t.distance(&p))
                            .fold(f64::INFINITY, f64::min);
                        assert!(
                            d < 1.5 * step,
                            "{other:?}: nothing passes {p:?} (nearest {d})"
                        );
                    }
                }
            }
        }
        for (i, b) in found.branches.iter().enumerate() {
            let (lo, hi) = b.domain();
            for c in &found.branches[i + 1..] {
                let p = b.point_at(0.37 * lo + 0.63 * hi).unwrap();
                let (_, q) = c.closest_point(&p, Tolerance::default()).unwrap();
                assert!(p.distance(&q) > 1e-6, "{other:?}: one branch twice");
            }
        }
    }
    eprintln!("{solved} solved, {loops} branches, refused {refused:#?}");
    assert!(refused.is_empty());
    assert!(loops > solved);
}

/// Two branches a few micrometres apart are two, each its own.
#[test]
fn branches_a_hair_apart_are_kept_apart() {
    // A rod through the tube's outside, its far line `gap` inside the tube's
    // outermost circle where it runs along it.
    let ring = S::Torus(Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
    for gap in [1e-2, 1e-4, 1e-6, 1e-7] {
        // The rod's axis runs along y at x = 8 + 1 - gap: its nearest line
        // stands `gap` inside the outermost point (8, 0, 0): one small loop.
        let rod = S::Rod(Point3::new(9.0 - gap, 0.0, 0.0), Vector3::Y, 1.0);
        let f = solve(&ring, &rod, 12.0).unwrap_or_else(|e| panic!("gap {gap}: {e}"));
        assert_eq!(f.branches.len(), 1, "gap {gap}");
        assert!(f.branches[0].is_closed(), "gap {gap}");
        assert!(f.near || gap > 1e-6, "gap {gap}: not told near");
        // Inside the ring's hole: the rod's surface crosses the inner circle
        // `gap` past a saddle, two branches that nearly meet.
        for side in [gap, -gap] {
            let rod = S::Rod(Point3::new(3.0 + side, 0.0, 0.0), Vector3::Y, 1.0);
            let f = solve(&ring, &rod, 12.0).unwrap_or_else(|e| panic!("saddle {side}: {e}"));
            // The two loops on the inside join in one past the saddle.
            assert_eq!(
                f.branches.len(),
                if side > 0.0 { 3 } else { 4 },
                "saddle {side}"
            );
            assert!(f.branches.iter().all(|b| b.is_closed()));
        }
    }
}

/// A touch at a point is told, proved, and a node with the branches that cross
/// there; surfaces tangent along a curve are refused.
#[test]
fn a_touch_and_a_node_are_told() {
    // Refused where the tangency is found, not later by a branch lost at it.
    let tangent = |r: &Result<Found, String>| {
        r.as_ref()
            .is_err_and(|e| e.to_string().contains("no single touching point"))
    };
    let ring = S::Torus(Point3::ORIGIN, Vector3::Z, 6.0, 2.0);
    let tilt = Vector3::new(0.0, 0.6, 0.8);
    let f = solve(&ring, &S::Rod(Point3::new(9.0, 0.0, 0.0), tilt, 1.0), 12.0).unwrap();
    assert!(f.branches.is_empty() && f.near, "{f:?}");
    assert_eq!(f.touching.len(), 1);
    assert!(f.touching[0].distance(&Point3::new(8.0, 0.0, 0.0)) < 1e-9);
    // Inside the tube's outermost point the two cross: a node, that four arms run to. The
    // other ring's tube is by the innermost point as well.
    for (other, at) in [
        (
            S::Rod(Point3::new(7.0, 0.0, 0.0), Vector3::Y, 1.0),
            vec![8.0],
        ),
        (
            S::Torus(Point3::new(6.0, 0.0, 0.0), tilt, 3.0, 1.0),
            vec![8.0, 4.0],
        ),
    ] {
        let f = solve(&ring, &other, 12.0).unwrap();
        assert_eq!(f.nodes.len(), at.len(), "{:?}", f.nodes);
        for at in at.into_iter().map(|x| Point3::new(x, 0.0, 0.0)) {
            let there = f.nodes.iter().filter(|n| n.distance(&at) < 1e-6);
            assert_eq!(there.count(), 1, "{:?}", f.nodes);
            let ends = f.branches.iter().flat_map(|b| {
                let (lo, hi) = b.domain();
                [lo, hi].map(|t| b.evaluate(t).unwrap().position)
            });
            assert_eq!(ends.filter(|p| p.distance(&at) <= 1e-6).count(), 4);
        }
    }
    // Tangent along the outermost circle.
    let band = solve(&ring, &S::Rod(Point3::ORIGIN, Vector3::Z, 8.0), 12.0);
    assert!(tangent(&band), "{band:?}");
    // Apart by a hair: nothing, proved.
    let apart = solve(
        &ring,
        &S::Rod(Point3::new(9.0 + 1e-8, 0.0, 0.0), tilt, 1.0),
        12.0,
    )
    .unwrap();
    assert!(apart.branches.is_empty() && apart.touching.is_empty() && apart.near);
}

/// Carried by a similarity it is the exact branch of the images, at the same
/// parameters; read backwards, cut and carried on past its period it is the
/// same curve.
#[test]
fn it_is_carried_cut_and_reversed_exactly() {
    let (_, a, b) = pairs()[0];
    let f = solve(&a, &b, 12.0).unwrap();
    let c = &f.branches[0];
    let (lo, hi) = c.domain();
    let m = Matrix4::from_translation(&Vector3::new(30.0, -4.0, 11.0))
        * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.3, -0.7, 0.5), 1.3).unwrap()
        * Matrix4::uniform_scale(2.5);
    let moved = c.transform(&m);
    let back = c.reversed();
    assert_eq!(moved.type_name(), c.type_name());
    let mid = 0.4 * lo + 0.6 * hi;
    let (first, second) = c.split(mid).unwrap();
    for k in 0..=200 {
        let t = lo + (hi - lo) * k as f64 / 200.0;
        let p = c.evaluate(t).unwrap();
        let q = moved.evaluate(t).unwrap();
        assert!(m.transform_point(&p.position).distance(&q.position) < 1e-12 * 50.0);
        assert!((m.transform_vector(&p.derivative1) - q.derivative1).magnitude() < 1e-11);
        let r = back.evaluate(lo + hi - t).unwrap();
        assert!(r.position.distance(&p.position) < 1e-12);
        assert!((r.derivative1 + p.derivative1).magnitude() < 1e-10);
        let part = if t <= mid { &first } else { &second };
        assert!(part.point_at(t).unwrap().distance(&p.position) < 1e-13);
        let (s, near) = c.closest_point(&p.position, Tolerance::default()).unwrap();
        assert!(near.distance(&p.position) < 1e-11, "closest at {s} for {t}");
        let own = c.parameters_at_point(&p.position, Tolerance::default());
        assert!(
            own.iter()
                .any(|x| (x - t).abs() < 1e-6 || (hi - lo - (x - t).abs()).abs() < 1e-6),
            "{own:?} {t}"
        );
        for (s, uv) in [a.build(), b.build()].iter().zip(c.images(t).unwrap()) {
            assert!(s.jet(uv).0.distance(&p.position) < 1e-11);
        }
    }
    let (n, off) = c.fitted().unwrap();
    assert!(off <= 5e-8);
    for k in 0..=500 {
        let t = lo + (hi - lo) * k as f64 / 500.0;
        let p = n.point_at(t).unwrap();
        assert!(a.off(p).abs() < 1e-7 && b.off(p).abs() < 1e-7);
        let (_, q) = c.closest_point(&p, Tolerance::default()).unwrap();
        assert!(p.distance(&q) < 1e-7, "{t}: {:e}", p.distance(&q));
    }
    let len = c.arc_length_between(lo, hi, Tolerance::default()).unwrap();
    let chords: f64 = (0..20000)
        .map(|k| {
            let at = |k: usize| c.point_at(lo + (hi - lo) * k as f64 / 20000.0).unwrap();
            at(k).distance(&at(k + 1))
        })
        .sum();
    assert!((len - chords).abs() < 1e-6 * len, "{len} {chords}");
}

/// A rod as wide as a ring's tube with its axis in the ring's plane. Beside its nearest
/// point `y` along the axis, `y² = (R − d)(R + d + 2r cos θ)` on one branch and
/// `y² = (R + d)(R − d − 2r cos θ)` on the other.
#[test]
fn a_rod_that_runs_into_a_bend_of_its_own_width() {
    let mut rng = Rng(77);
    for turn in 0..60 {
        let (small, big) = (rng.within(0.2, 1.0), rng.within(2.5, 6.0));
        // On the centre circle, inside it and beyond it.
        let d = match turn % 3 {
            0 => big,
            1 => big - rng.within(0.05, 1.9 * small),
            _ => big + rng.within(0.05, 1.9 * small),
        };
        let (at, up) = (rng.vector(5.0), rng.direction());
        let out = up.perpendicular().normalize().unwrap();
        let along = up.cross(&out);
        let at = Point3::ORIGIN + at;
        let ring = S::Torus(at, up, big, small);
        let slid = rng.within(-9.0, 9.0);
        let rod = S::Rod(at + out * d + along * slid, along, small);
        let h = Vector3::new(40.0, 40.0, 40.0);
        let region = BBox::new(at - h, at + h);
        let (a, b) = (ring.build(), rod.build());
        let met = intersect(&a, &b, &region).unwrap();
        let SurfaceIntersection::Meets {
            branches, nodes, ..
        } = met
        else {
            panic!("{turn}: one surface")
        };
        let what = format!("{turn}: R {big} r {small} d {d}");
        let mut widest = [0.0_f64; 2];
        for branch in &branches {
            assert!(branch.curve.is_exact(), "{what}");
            assert_eq!(
                branch.tangent,
                matches!(branch.curve, BranchCurve::Circle(_)),
                "{what}"
            );
            let (lo, hi) = branch.range();
            for i in 0..200 {
                let t = lo + (hi - lo) * f64::from(i) / 200.0;
                let p = branch.curve.as_curve().evaluate(t).unwrap().position;
                assert!(ring.off(p).abs() < 1e-10, "{what}: {}", ring.off(p));
                assert!(rod.off(p).abs() < 1e-10, "{what}: {}", rod.off(p));
                let v = p - at;
                let (y, c) = (v.dot(&along), v.dot(&out) - d);
                let one = (big - d) * (big + d + 2.0 * c);
                let other = (big + d) * (big - d - 2.0 * c);
                let on = usize::from((y * y - one).abs() > (y * y - other).abs());
                assert!((y * y - [one, other][on]).abs() < 1e-8, "{what}: {y}");
                widest[on] = widest[on].max(y.abs());
            }
        }
        // As far along as each branch reaches: at θ = 0 and at θ = π.
        let reach = |h2: f64| h2.max(0.0).sqrt();
        let want = [
            reach((big - d) * (big + d + 2.0 * small)),
            reach((big + d) * (big - d + 2.0 * small)),
        ];
        for k in 0..2 {
            assert!(
                (widest[k] - want[k]).abs() < 2e-2 * big,
                "{what}: {widest:?} {want:?}"
            );
        }
        let crossings = match turn % 3 {
            0 => 2,
            1 => 4,
            _ => 0,
        };
        assert_eq!(nodes.len(), crossings, "{what}");
        for p in nodes {
            let v = p - at;
            assert!((v.dot(&up).abs() - small).abs() < 1e-10, "{what}");
            assert!((v - up * v.dot(&up)).magnitude() - big < 1e-10, "{what}");
        }
    }
}
