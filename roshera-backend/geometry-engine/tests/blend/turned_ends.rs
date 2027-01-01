// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rounds of an arc that run on about its axis and end on flat sides: the feet of a
//! square post on a ball, and the rims of a square hole in one.
//!
//! The ball rolls about the line through the big ball's middle square to the wall. Of
//! the round's section, each place `s` off that line sweeps from the one side to the
//! other, `s (acos(y0 / s) - acos(y1 / s))` long, and the volume is the sum of those.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::largest_named;
use super::mixed_corner::{options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;

/// The big ball's radius.
const BIG: f64 = 8.0;

/// A post on the ball, or a hole in it, over `x` and `y`.
struct Square {
    x: [f64; 2],
    y: [f64; 2],
    hole: bool,
}

impl Square {
    fn made(&self, m: &mut BRepModel) -> SolidId {
        let ball = TopologyBuilder::new(m).create_sphere_3d(Point3::ORIGIN, BIG);
        let GeometryId::Solid(ball) = ball.unwrap() else {
            panic!("a solid")
        };
        let ([x0, x1], [y0, y1]) = (self.x, self.y);
        let post = block(m, [x0, y0, 0.3 * BIG], [x1 - x0, y1 - y0, BIG]);
        let op = if self.hole {
            BooleanOp::Difference
        } else {
            BooleanOp::Union
        };
        combined(m, ball, post, op)
    }

    /// The edge the wall at `x` meets the ball in.
    fn edge(&self, m: &BRepModel, s: SolidId, x: f64) -> EdgeId {
        let at = |y: f64| Vector3::new(x, y, (BIG * BIG - x * x - y * y).sqrt());
        edge_between(m, s, at(self.y[0]), at(self.y[1]))
    }

    /// The same with `x` and `y` the other way round.
    fn turned(&self) -> Square {
        Square {
            x: self.y,
            y: self.x,
            hole: self.hole,
        }
    }

    /// The edge the wall at `y` meets the ball in.
    fn edge_across(&self, m: &BRepModel, s: SolidId, y: f64) -> EdgeId {
        let at = |x: f64| Vector3::new(x, y, (BIG * BIG - x * x - y * y).sqrt());
        edge_between(m, s, at(self.x[0]), at(self.x[1]))
    }

    /// What two rounds fill past the post's corner at both its low walls: up to the
    /// lower of the two.
    fn past_the_corner(&self, [r, q]: [f64; 2]) -> f64 {
        // How far off the wall a round goes, and its top `u` off it, `along` the wall.
        let round = |wall: f64, r: f64| {
            let middle = wall - r;
            let off = ((BIG + r).powi(2) - middle * middle).sqrt();
            let top = move |u: f64, along: f64| {
                let s = off - (u * (2.0 * r - u)).sqrt();
                (s * s - along * along).sqrt()
            };
            (wall - middle * BIG / (BIG + r), top)
        };
        let (x0, y0) = (self.x[0], self.y[0]);
        let ((wide, one), (deep, other)) = (round(x0, r), round(y0, q));
        let n = 600;
        let at = |i: i32| (f64::from(i) + 0.5) / f64::from(n);
        let mut sum = 0.0;
        for i in 0..n {
            let u = wide * at(i) * at(i);
            for j in 0..n {
                let v = deep * at(j) * at(j);
                let (x, y) = (x0 - u, y0 - v);
                let ball = (BIG * BIG - x * x - y * y).sqrt();
                sum += (one(u, y).min(other(v, x)) - ball) * at(i) * at(j);
            }
        }
        sum * 4.0 * wide * deep / f64::from(n * n)
    }

    /// What a chamfer of `d` on the low wall fills, or takes: from as far as that
    /// straight up the wall to as far as that straight over the ball.
    fn bevelled(&self, d: f64) -> f64 {
        let k = if self.hole { -1.0 } else { 1.0 };
        let wall = self.x[0];
        let edge = (BIG * BIG - wall * wall).sqrt();
        let (sin, cos) = (edge.atan2(wall) + 2.0 * (d / (2.0 * BIG)).asin()).sin_cos();
        let (x0, low, high) = (BIG * cos, BIG * sin, edge + k * d);
        let steps = 2000;
        let dx = (wall - x0) / f64::from(steps);
        let mut sum = 0.0;
        for i in 0..steps {
            let along = (f64::from(i) + 0.5) / f64::from(steps);
            let x = x0 + (wall - x0) * along;
            let ball = (BIG * BIG - x * x).sqrt();
            let deep = low + (high - low) * along - ball;
            for j in 0..40 {
                let s = ball + deep * (f64::from(j) + 0.5) / 40.0;
                let long = s * ((self.y[0] / s).acos() - (self.y[1] / s).acos());
                sum += long * deep / 40.0 * dx;
            }
        }
        sum
    }

    /// What a round of `r` on the low wall fills, or takes.
    fn changes(&self, r: f64) -> f64 {
        let k = if self.hole { -1.0 } else { 1.0 };
        let (wall, middle) = (self.x[0], self.x[0] - r);
        let off = ((BIG + k * r).powi(2) - middle * middle).sqrt();
        let touches = middle * BIG / (BIG + k * r);
        let from = ((touches - middle) / r).asin();
        assert!(wall > touches);
        let steps = 1200;
        let turn = (PI / 2.0 - from) / f64::from(steps);
        let mut sum = 0.0;
        for i in 0..steps {
            let (sin, cos) = (from + (f64::from(i) + 0.5) * turn).sin_cos();
            let x = middle + r * sin;
            let (ball, round) = ((BIG * BIG - x * x).sqrt(), off - k * r * cos);
            let deep = k * (round - ball);
            for j in 0..40 {
                let s = ball + k * deep * (f64::from(j) + 0.5) / 40.0;
                let long = s * ((self.y[0] / s).acos() - (self.y[1] / s).acos());
                sum += long * deep / 40.0 * r * cos * turn;
            }
        }
        k * sum
    }
}

fn rounded(m: &mut BRepModel, s: SolidId, edges: Vec<EdgeId>, r: f64) -> Result<f64, String> {
    let before = volume(m, s);
    let n = edges.len();
    match fillet_edges(m, s, edges, options(FilletType::Constant(r), HOLLOW)) {
        Ok(faces) => {
            assert_eq!(faces.len(), n);
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{r}: {c:?}");
            Ok(volume(m, s) - before)
        }
        Err(e) => {
            assert_eq!(volume(m, s), before);
            Err(e.to_string())
        }
    }
}

#[test]
fn a_foot_on_a_ball_is_rounded_up_to_the_posts_sides() {
    for hole in [false, true] {
        // In the middle, off it both ways, and with the wall through the pole.
        for (x, y) in [(-1.5, -1.5), (-2.2, -0.4), (0.0, -2.6), (0.01, -1.0)] {
            let part = Square {
                x: [x, x + 3.0],
                y: [y, y + 3.0],
                hole,
            };
            let mut m = BRepModel::new();
            let s = part.made(&mut m);
            let e = part.edge(&m, s, x);
            let got = rounded(&mut m, s, vec![e], 0.35).unwrap();
            let want = part.changes(0.35);
            let what = format!("{hole} {x} {y}: {got} for {want}");
            assert!((got - want).abs() < 2e-5 * want.abs(), "{what}");
        }
    }
}

#[test]
fn two_feet_across_from_each_other_are_rounded_together() {
    for hole in [false, true] {
        let part = Square {
            x: [-1.5, 1.5],
            y: [-1.0, 2.0],
            hole,
        };
        let mut m = BRepModel::new();
        let s = part.made(&mut m);
        let edges = vec![part.edge(&m, s, -1.5), part.edge(&m, s, 1.5)];
        let got = rounded(&mut m, s, edges, 0.4).unwrap();
        let want = 2.0 * part.changes(0.4);
        assert!(
            (got - want).abs() < 2e-5 * want.abs(),
            "{hole}: {got} for {want}"
        );
    }
}

/// Each round goes on past the corner, and there is filled what both would: the piece of
/// the second is one face with it.
#[test]
fn two_feet_beside_each_other_are_mitred() {
    for (x, y, r, q) in [
        (-1.5, -1.5, 0.35, 0.35),
        (-1.9, -1.2, 0.35, 0.35),
        (0.0, -2.6, 0.3, 0.3),
        (-1.4, -1.7, 0.4, 0.3),
    ] {
        let part = Square {
            x: [x, x + 3.0],
            y: [y, y + 3.0],
            hole: false,
        };
        let mut m = BRepModel::new();
        let s = part.made(&mut m);
        let edges = [part.edge(&m, s, x), part.edge_across(&m, s, y)];
        let before = volume(&mut m, s);
        let radii = FilletType::PerEdgeConstant(edges.into_iter().zip([r, q]).collect());
        let made = fillet_edges(&mut m, s, edges.to_vec(), options(radii, HOLLOW)).unwrap();
        assert_eq!(made.len(), 2);
        // The rounds are the two only faces on a ring.
        let shell = m.solids.get(s).unwrap().outer_shell;
        let faces = m.shells.get(shell).unwrap().faces.clone();
        assert_eq!(faces.len(), 8, "a ball's, five of the post and two rounds");
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{x} {y}: {c:?}");
        let got = volume(&mut m, s) - before;
        let own = part.changes(r) + part.turned().changes(q);
        let want = own + part.past_the_corner([r, q]);
        let what = format!("{x} {y} {r} {q}: {got} for {want}");
        assert!((got - want).abs() < 2e-5 * want, "{what}");
    }
}

/// All the way round, each corner one crease.
#[test]
fn all_four_feet_are_mitred() {
    let part = Square {
        x: [-1.5, 1.5],
        y: [-1.5, 1.5],
        hole: false,
    };
    let mut m = BRepModel::new();
    let s = part.made(&mut m);
    let edges = vec![
        part.edge(&m, s, -1.5),
        part.edge_across(&m, s, -1.5),
        part.edge(&m, s, 1.5),
        part.edge_across(&m, s, 1.5),
    ];
    let got = rounded(&mut m, s, edges, 0.35).unwrap();
    let want = 4.0 * (part.changes(0.35) + part.past_the_corner([0.35; 2]));
    assert!((got - want).abs() < 2e-5 * want, "{got} for {want}");
}

/// A narrow post off the ball's middle: past a corner its foot is seen from the wall
/// across, which is not in its way.
#[test]
fn the_feet_of_a_narrow_post_off_the_middle_are_mitred() {
    const R: f64 = 0.1586;
    let ([x0, x1], [y0, y1]) = ([0.194, 1.746], [-2.328, 3.493]);
    let post = |x: [f64; 2], y: [f64; 2]| Square { x, y, hole: false };
    let part = post([x0, x1], [y0, y1]);
    let mut m = BRepModel::new();
    let s = part.made(&mut m);
    let edges = vec![
        part.edge(&m, s, x0),
        part.edge_across(&m, s, y0),
        part.edge(&m, s, x1),
        part.edge_across(&m, s, y1),
    ];
    let got = rounded(&mut m, s, edges, R).unwrap();
    // Each wall by itself, and each corner, seen as the low ones the measures are for.
    let (mirrored, over) = ([-x1, -x0], [-y1, -y0]);
    let walls = [
        post([x0, x1], [y0, y1]),
        post(mirrored, [y0, y1]),
        post([y0, y1], [x0, x1]),
        post(over, [x0, x1]),
    ];
    let corners = [
        post([x0, x1], [y0, y1]),
        post(mirrored, [y0, y1]),
        post([x0, x1], over),
        post(mirrored, over),
    ];
    let alone: f64 = walls.iter().map(|w| w.changes(R)).sum();
    let past: f64 = corners.iter().map(|c| c.past_the_corner([R; 2])).sum();
    let want = alone + past;
    assert!((got - want).abs() < 2e-5 * want, "{got} for {want}");
}

#[test]
fn a_chamfer_of_an_arc_runs_on_to_the_sides() {
    for hole in [false, true] {
        for (x, y) in [(-1.5, -1.5), (-2.2, -0.4), (0.01, -1.0)] {
            let part = Square {
                x: [x, x + 3.0],
                y: [y, y + 3.0],
                hole,
            };
            let mut m = BRepModel::new();
            let s = part.made(&mut m);
            let e = part.edge(&m, s, x);
            let before = volume(&mut m, s);
            let asked = ChamferOptions {
                chamfer_type: ChamferType::EqualDistance(0.4),
                ..Default::default()
            };
            assert_eq!(chamfer_edges(&mut m, s, vec![e], asked).unwrap().len(), 1);
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{hole} {x} {y}: {c:?}");
            let (got, want) = (volume(&mut m, s) - before, part.bevelled(0.4));
            let what = format!("{hole} {x} {y}: {got} for {want}");
            assert!((got - want).abs() < 2e-5 * want.abs(), "{what}");
        }
    }
}

/// A set-back is from a corner between edges asked for: one by itself has none.
#[test]
fn a_foot_by_itself_is_not_set_back() {
    let part = Square {
        x: [-1.5, 1.5],
        y: [-1.0, 2.0],
        hole: false,
    };
    let mut m = BRepModel::new();
    let s = part.made(&mut m);
    let e = part.edge(&m, s, -1.5);
    let before = volume(&mut m, s);
    let mut asked = options(FilletType::Constant(0.35), HOLLOW);
    asked.setback = Some(0.5);
    fillet_edges(&mut m, s, vec![e], asked).unwrap();
    let (got, want) = (volume(&mut m, s) - before, part.changes(0.35));
    assert!((got - want).abs() < 2e-5 * want, "{got} for {want}");
}

/// The big ball less the round's own leaves its middle nearer the axis than the sides
/// are, so it never comes to them.
#[test]
fn a_ring_that_never_comes_to_the_sides_is_refused() {
    let part = Square {
        x: [-3.1, -1.55],
        y: [-2.91, 2.91],
        hole: true,
    };
    let mut m = BRepModel::new();
    let s = part.made(&mut m);
    let e = part.edge(&m, s, -3.1);
    let r = 2.3;
    let off = ((BIG - r).powi(2) - (part.x[0] - r).powi(2)).sqrt();
    assert!(off < 0.98 * 2.91, "{off}");
    assert!(rounded(&mut m, s, vec![e], r).is_err());
}

/// The wall's own circle is so small that its round goes about the axis without coming
/// to the planes of the walls beside: no ball ends there.
#[test]
fn a_round_that_never_comes_to_its_ends_is_too_large() {
    let k = BIG / 41.23;
    for (y, size) in [(-15.0, 11.5), (-14.4, 12.0)] {
        let part = Square {
            x: [8.0 * k, 16.0 * k],
            y: [y * k, (y + 30.0) * k],
            hole: true,
        };
        let mut m = BRepModel::new();
        let s = part.made(&mut m);
        let before = volume(&mut m, s);
        let e = part.edge(&m, s, 16.0 * k);
        let asked = options(FilletType::Constant(size * k), HOLLOW);
        let why = fillet_edges(&mut m, s, vec![e], asked)
            .unwrap_err()
            .to_string();
        assert_eq!(volume(&mut m, s), before);
        if why.contains("too large") {
            continue;
        }
        // Or it says how large one may be, and that is made.
        let fits = largest_named(&why);
        assert!(fits < size * k, "{why}");
        rounded(&mut m, s, vec![e], 0.99 * fits).unwrap();
    }
}
