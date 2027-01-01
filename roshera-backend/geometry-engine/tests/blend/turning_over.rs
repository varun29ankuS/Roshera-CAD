// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round along an edge that stands out on one side of a place and in on the other: a box
//! beside a slab whose top is the saddle `z = 10 + k·x·y`, so that the two tops are flush at
//! `y = 0`. The round takes from one side of it, fills on the other and is nothing there.
//!
//! What it takes and fills is worked out here from its sections by the planes `y = const`:
//! both walls cut those in straight lines through the edge, and the round in a line found
//! place by place from the ball's centre.

use super::changing_round::volume;
use super::ends_on_a_freeform_face::boxed;
use super::mixed_corner::{edges_of, options, HOLLOW};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

#[derive(Clone, Copy, Debug)]
struct Saddle {
    k: f64,
    /// Where it begins and ends along the edge.
    y: [f64; 2],
}

impl Saddle {
    fn solid(self) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let [lo, hi] = self.y;
        let post = boxed(&mut m, [-10.0, lo, 0.0], [0.0, hi, 10.0]);
        let ends = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let height = |i: usize, j: usize| {
            let (u, v) = (i as f64 / 3.0, j as f64 / 3.0);
            10.0 + self.k * 10.0 * u * ((hi - lo) * v + lo)
        };
        let field = HeightField {
            origin: Point3::new(0.0, lo, 0.0),
            x_axis: Vector3::X,
            y_axis: Vector3::Y,
            size: [10.0, hi - lo],
            knots_u: ends.clone(),
            knots_v: ends,
            heights: (0..4)
                .map(|i| (0..4).map(|j| height(i, j)).collect())
                .collect(),
        };
        let slab = height_field_solid(&mut m, &field, &Default::default()).unwrap();
        let s = boolean_general::boolean(&mut m, post, slab, BooleanOp::Union, Default::default());
        (m, s.unwrap())
    }

    /// The ball of `r` that rests on the box's top and, at `y = v`, on the saddle: inside
    /// for `side` -1, outside for 1. Its centre, and its feet from there, the box's first.
    fn ball(self, r: f64, side: f64, v: f64) -> (Vector3, [Vector3; 2]) {
        let normal = |x: f64| {
            Vector3::new(-self.k * v, -self.k * x, 1.0)
                .normalize()
                .unwrap()
        };
        // At `x = lean·v`, where `k·x·v = side·r·(1 - n_z)`: its centre is then as far off
        // the box's top. Each round brings `lean` nearer by some twenty times.
        let mut lean = 0.0_f64;
        for _ in 0..60 {
            let bent = 1.0 + lean * lean;
            let long = (1.0 + (self.k * v).powi(2) * bent).sqrt();
            lean = side * r * self.k * bent / (long * (long + 1.0));
        }
        let x = lean * v;
        let n = normal(x);
        let centre = Vector3::new(x, v, 10.0 + self.k * x * v) + n * (side * r);
        (centre, [Vector3::Z * (-side * r), n * (-side * r)])
    }

    /// The area between the edge and the round in the plane at `y`, on its side of flush.
    fn section(self, r: f64, y: f64) -> f64 {
        const N: usize = 48;
        let side = if y < 0.0 { -1.0 } else { 1.0 };
        let on = |f: f64, v: f64| {
            let (centre, [a, b]) = self.ball(r, side, v);
            let across = (b - a * (a.dot(&b) / a.dot(&a))).normalize().unwrap() * r;
            let (sin, cos) = (f * a.angle(&b).unwrap()).sin_cos();
            centre + a * cos + across * sin
        };
        let trace = |f: f64| {
            let (mut low, mut high) = (y - 2.0, y + 2.0);
            for _ in 0..60 {
                let middle = 0.5 * (low + high);
                if on(f, middle).y < y {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let p = on(f, 0.5 * (low + high));
            [p.x, p.z - 10.0]
        };
        let all: Vec<[f64; 2]> = (0..=N).map(|i| trace(i as f64 / N as f64)).collect();
        let by = |step: usize| {
            let some: Vec<&[f64; 2]> = all.iter().step_by(step).collect();
            let turned = some
                .windows(2)
                .map(|w| w[0][0] * w[1][1] - w[0][1] * w[1][0]);
            0.5 * turned.sum::<f64>()
        };
        // Chords, taken twice to do away with the first of what they leave out.
        ((4.0 * by(1) - by(2)) / 3.0).abs()
    }

    /// What the round fills less what it takes.
    fn change(self, r: f64) -> f64 {
        const N: usize = 40;
        let half = |to: f64| {
            let h = to / N as f64;
            let weigh = |i: usize| match i {
                0 | N => 1.0,
                i if i % 2 == 1 => 4.0,
                _ => 2.0,
            };
            let all = (1..=N).map(|i| weigh(i) * self.section(r, h * i as f64));
            all.sum::<f64>() * h / 3.0
        };
        half(self.y[1]) + half(self.y[0])
    }
}

/// The edge at `x = 0` between the tops.
fn along_the_tops(m: &BRepModel, s: SolidId) -> EdgeId {
    let on = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        [0.0, 0.5, 1.0].iter().all(|t| {
            let p = e.evaluate(*t, &m.curves).unwrap();
            p.x.abs() < 1e-7 && (p.z - 10.0).abs() < 1e-7
        })
    };
    edges_of(m, s).into_keys().find(on).unwrap()
}

#[test]
fn a_round_takes_on_one_side_of_flush_and_fills_on_the_other() {
    for (k, y, r) in [
        (0.04, [-8.0, 12.0], 3.0),
        (0.05, [-12.0, 8.0], 4.0),
        (0.07, [-11.0, 9.0], 5.0),
    ] {
        let saddle = Saddle { k, y };
        let (mut m, s) = saddle.solid();
        let before = volume(&m, s);
        let edge = along_the_tops(&m, s);
        let wanted = options(FilletType::Constant(r), HOLLOW);
        let made = fillet_edges(&mut m, s, vec![edge], wanted).unwrap();
        assert_eq!(made.len(), 2, "one on each side: {saddle:?}");
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{saddle:?} {r}: {c:?}");
        let names: Vec<_> = made.iter().map(|&f| m.face_pid(f)).collect();
        assert!(names[0].is_some() && names[0] != names[1], "{names:?}");
        let (got, want) = (volume(&m, s) - before, saddle.change(r));
        assert!(
            (got - want).abs() < 1e-5,
            "{saddle:?} {r}: {got} for {want}"
        );
    }
}

/// A radius that changes along the edge is told by the share of all of it: it is not taken
/// for that of each side.
#[test]
fn a_changing_round_through_flush_is_refused() {
    let (mut m, s) = Saddle {
        k: 0.04,
        y: [-8.0, 12.0],
    }
    .solid();
    let before = volume(&m, s);
    let edge = along_the_tops(&m, s);
    let wanted = options(FilletType::Variable(2.0, 3.0), HOLLOW);
    assert!(fillet_edges(&mut m, s, vec![edge], wanted).is_err());
    assert_eq!(volume(&m, s), before);
}
