// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! One edge of a flat face rounded, then the upright at its end and the other edge
//! there, in one chain and with a larger radius: the chain runs on over the end of
//! the first round, and on its way round the upright the ball changes from the one
//! size to the other.
//!
//! What is left is measured by hand: the outline of the uprights' rounds all the way
//! up, less what the ball takes along it, the sliver between a wall, the flat face
//! and a quarter circle.

use super::changing_round::volume;
use super::joined_blends::{blend, level, outline, prism, round_section, HEIGHT};
use super::mixed_corner::{assert_smooth_within, edges_of, options, position};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;

const LONG: f64 = 16.0;
const SHORT: f64 = 12.0;

/// What the ball takes on its way round an upright's round of radius `big` through
/// the angle `turn`, growing from `small` to `big`, by Simpson's rule.
fn way_round(big: f64, small: f64, turn: f64) -> f64 {
    const N: usize = 4000;
    // The angle at `t` of an arc drawn as a quadratic with middle weight `cos(turn / 2)`.
    let angle = |t: f64| {
        let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
        let half = 0.5 * turn;
        (b * half.sin() + c * turn.sin()).atan2(a + b * half.cos() + c * turn.cos())
    };
    let taken = |t: f64| {
        let r = small + (big - small) * t * t * (3.0 - 2.0 * t);
        (big - r) * round_section(r).0 + r.powi(3) / 6.0
    };
    let speed = |t: f64| {
        let h = 1e-5;
        (angle(t + h) - angle(t - h)) / (2.0 * h)
    };
    let each = (0..=N).map(|i| {
        let w = match i {
            0 | N => 1.0,
            i if i % 2 == 1 => 4.0,
            _ => 2.0,
        };
        let t = i as f64 / N as f64;
        w * taken(t) * speed(t)
    });
    each.sum::<f64>() / (3 * N) as f64
}

fn uprights(m: &BRepModel, s: SolidId, at: [f64; 2]) -> EdgeId {
    let there = |p: Vector3| (p.x - at[0]).hypot(p.y - at[1]) < 1e-9;
    let mut found = edges_of(m, s).into_keys().filter(|&e| {
        let e = m.edges.get(e).unwrap();
        there(position(m, e.start_vertex)) && there(position(m, e.end_vertex))
    });
    let one = found.next().unwrap();
    assert_eq!(found.next(), None);
    one
}

/// A block whose corner at the origin has the angle `wide`, its flat face's edge along
/// x rounded with `small`.
struct Corner {
    m: BRepModel,
    s: SolidId,
    wide: f64,
    small: f64,
}

impl Corner {
    fn new(degrees: f64, long: f64, small: f64) -> Self {
        let mut m = BRepModel::new();
        let wide = degrees.to_radians();
        let side = [SHORT * wide.cos(), SHORT * wide.sin()];
        let points = [[0.0, 0.0], [long, 0.0], [long + side[0], side[1]], side];
        let s = prism(&mut m, &outline(&points, &[0.0; 4]), None);
        let along_x = level(&m, s, HEIGHT, &|p| p.y.abs() < 1e-9);
        assert_eq!(along_x.len(), 1);
        blend(&mut m, s, along_x, small, true).unwrap();
        Self { m, s, wide, small }
    }

    fn upright(&self) -> EdgeId {
        uprights(&self.m, self.s, [0.0, 0.0])
    }

    /// What the second call takes.
    fn second(&self, big: f64) -> f64 {
        let (w, small) = (self.wide, self.small);
        let far = 1.0 / (0.5 * w).tan();
        let own = big * big * (far - 0.5 * (PI - w)) * HEIGHT;
        let (one, two) = (round_section(small), round_section(big));
        // Along each wall from where the upright's round ends, to a leaning end.
        let gone = one.0 * big * far - one.1 / w.tan();
        let along = two.0 * (SHORT - big * far) + two.1 / w.tan();
        own + along - gone + way_round(big, small, PI - w)
    }

    fn check(&mut self, big: f64) {
        let what = format!("{} rad, {} then {big}", self.wide, self.small);
        let before = volume(&self.m, self.s);
        let upright = self.upright();
        let made = blend(&mut self.m, self.s, vec![upright], big, true)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(made.len(), 3, "{what}");
        let (got, want) = (before - volume(&self.m, self.s), self.second(big));
        assert!(
            (got - want).abs() < 1e-8 * before,
            "{what}: {got}, not {want}"
        );
        let wide = self.wide;
        let sharp = move |p: Vector3| {
            let v = p.y / wide.sin();
            let u = p.x - v * wide.cos();
            u > LONG - 1e-6 || v > SHORT - 1e-6 || p.z < 1e-6
        };
        assert_smooth_within(&mut self.m, self.s, &sharp, 2e-9, &what);
    }
}

#[test]
fn a_larger_chain_over_the_end_of_a_round() {
    for (wide, big) in [(80.0, 1.8), (80.0, 4.0), (65.0, 2.2), (130.0, 2.2)] {
        Corner::new(wide, LONG, 1.5).check(big);
    }
}

#[test]
fn larger_by_a_hair() {
    for more in [2e-6, 1e-5, 1e-3] {
        Corner::new(80.0, LONG, 1.5).check(1.5 + more);
    }
}

/// A rod about the third axis, cut flat along its side at `flat` from it, with the
/// round part of its upper end rounded.
struct Rod {
    m: BRepModel,
    s: SolidId,
}

const HIGH: f64 = 9.0;

impl Rod {
    fn new(big: f64, flat: f64, round: f64) -> Self {
        let mut m = BRepModel::new();
        let rod = TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, big, HIGH)
            .unwrap();
        let GeometryId::Solid(rod) = rod else {
            panic!("a rod is a solid")
        };
        let off = super::mixed_corner::boxed(&mut m, [flat, -9.0, -1.0], [9.0, 9.0, HIGH + 1.0]);
        let options = BooleanOptions::default();
        let s = boolean_operation(&mut m, rod, off, BooleanOp::Difference, options).unwrap();
        let arcs = level(&m, s, HIGH, &|p| (p.x.hypot(p.y) - big).abs() < 1e-9);
        assert_eq!(arcs.len(), 1);
        blend(&mut m, s, arcs, round, true).unwrap();
        Self { m, s }
    }
}

/// The two uprights beside the flat and the straight part of the end in one chain, with
/// a larger ball.
#[test]
fn on_the_end_of_a_rod_with_a_flat() {
    let (r, flat, high, small) = (6.0f64, 4.0f64, HIGH, 1.0);
    for big in [1.0 + 1e-5, 1.3, 1.9] {
        let what = format!("{small} then {big}");
        let Rod { mut m, s } = Rod::new(r, flat, small);
        let end = (r * r - flat * flat).sqrt();
        let both = vec![uprights(&m, s, [flat, end]), uprights(&m, s, [flat, -end])];
        let made = blend(&mut m, s, both, big, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(made.len(), 5, "{what}");

        // Half the outline: the flat, the upright's round, the rod.
        let x = flat - big;
        let y = ((r - big).powi(2) - x * x).sqrt();
        let turn = y.atan2(x);
        let rest = PI - turn;
        let area = 0.5 * flat * y
            + 0.5 * big * (x * turn.sin() - y * (turn.cos() - 1.0) + big * turn)
            + 0.5 * r * r * rest;
        let (one, two) = (round_section(small), round_section(big));
        let taken = two.0 * y + way_round(big, small, turn) + rest * (r * one.0 - one.1);
        let want = 2.0 * (area * high - taken);
        let got = volume(&m, s);
        assert!(
            (got - want).abs() < 1e-8 * want,
            "{what}: {got}, not {want}"
        );
        assert_smooth_within(&mut m, s, &|p| p.z < 1e-6, 2e-9, &what);
    }
}

fn refused(c: &mut Corner, big: f64) -> String {
    let (before, upright) = (volume(&c.m, c.s), c.upright());
    let no = blend(&mut c.m, c.s, vec![upright], big, true).unwrap_err();
    assert_eq!(volume(&c.m, c.s), before);
    no.to_string()
}

/// The chain would take all there is of the first round, from one end or from both.
#[test]
fn past_all_of_the_first_round() {
    let mut c = Corner::new(80.0, 3.0, 1.0);
    let why = refused(&mut c, 3.5);
    assert!(why.contains("largest that fits"), "{why}");
    let mut c = Corner::new(80.0, 5.0, 1.0);
    let both = vec![c.upright(), uprights(&c.m, c.s, [5.0, 0.0])];
    let before = volume(&c.m, c.s);
    let why = blend(&mut c.m, c.s, both, 2.8, true).unwrap_err();
    assert!(why.to_string().contains("largest that fits"), "{why}");
    assert_eq!(volume(&c.m, c.s), before);
}

/// The first round is shorter on top than on its wall, the far end leaning in over it:
/// too short there for the chain, and just long enough.
#[test]
fn past_the_short_side_of_the_first_round() {
    for (top, fits) in [(4.4, false), (5.4, true)] {
        let mut c = leaning_in(80.0, top, 1.5);
        if fits {
            let (before, upright) = (volume(&c.m, c.s), c.upright());
            blend(&mut c.m, c.s, vec![upright], 4.0, true).unwrap();
            let took = before - volume(&c.m, c.s);
            assert!((took - c.second(4.0)).abs() < 1e-8 * before);
        } else {
            let why = refused(&mut c, 4.0);
            assert!(why.contains("all there is of the earlier round"), "{why}");
        }
    }
}

/// A corner like the others, its edge along x only `top` long at the flat face.
fn leaning_in(degrees: f64, top: f64, small: f64) -> Corner {
    let mut m = BRepModel::new();
    let wide = degrees.to_radians();
    let side = [[0.0, 0.0], [LONG, 0.0], [top, HEIGHT], [0.0, HEIGHT]];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(outline(&side, &[0.0; 4]).edges),
        holes: Vec::new(),
    };
    let back = Vector3::new(wide.cos(), wide.sin(), 0.0);
    let (from, u, v) = (Point3::ORIGIN + back * SHORT, Vector3::X, Vector3::Z);
    let tol = Tolerance::default();
    let s =
        extrude_profile_regions(&mut m, from, u, v, &[region], SHORT, Some(-back), tol).unwrap();
    let along_x = level(&m, s, HEIGHT, &|p| p.y.abs() < 1e-9);
    blend(&mut m, s, along_x, small, true).unwrap();
    Corner { m, s, wide, small }
}

/// A hole in the flat face where the ball would come, and one just past it.
#[test]
fn over_a_hole_in_the_flat_face() {
    for (at, fits) in [(2.4, false), (5.4, true)] {
        let mut c = Corner::new(80.0, LONG, 1.5);
        let pin = super::mixed_corner::boxed(
            &mut c.m,
            [at, at, HEIGHT - 1.0],
            [at + 0.3, at + 0.3, HEIGHT + 1.0],
        );
        let options = BooleanOptions::default();
        c.s = boolean_operation(&mut c.m, c.s, pin, BooleanOp::Difference, options).unwrap();
        if fits {
            let (before, upright) = (volume(&c.m, c.s), c.upright());
            blend(&mut c.m, c.s, vec![upright], 4.0, true).unwrap();
            let took = before - volume(&c.m, c.s);
            assert!((took - c.second(4.0)).abs() < 1e-8 * before);
        } else {
            assert!(refused(&mut c, 4.0).contains("hole"));
        }
    }
}

/// A recorded fillet from before corners of this sort were made is refused, as then.
#[test]
fn an_older_event() {
    let mut c = Corner::new(80.0, LONG, 1.5);
    let (before, upright) = (volume(&c.m, c.s), c.upright());
    let o = FilletOptions {
        propagation: PropagationMode::Tangent,
        ..options(FilletType::Constant(2.5), MixedCornerShape::Refuse)
    };
    assert!(fillet_edges(&mut c.m, c.s, vec![upright], o).is_err());
    assert_eq!(volume(&c.m, c.s), before);
}
