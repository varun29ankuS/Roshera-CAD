// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Two edges of a flat face rounded in one call, then the upright at their corner
//! with a larger radius: the ball that made the two rolls on round the upright's
//! round, a piece of a ring.
//!
//! What the second call takes (or adds, in a room) is summed over the height: at
//! each the corner is that of two walls, drawn in by what the first rounds take
//! there, and rounded by a circle smaller by as much.

use super::changing_round::volume;
use super::joined_blends::{blend, level, outline, prism, HEIGHT};
use super::mixed_corner::{assert_smooth_within, boxed, edges_of, options, position};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;

/// The first two rounds.
const SMALL: f64 = 1.5;
const LONG: f64 = 16.0;

/// A block, or a room in one, with a corner of the angle `wide` at the origin between
/// a wall along x and one `short` long. Its flat face is up for a block and the floor
/// for a room.
struct Corner {
    m: BRepModel,
    s: SolidId,
    room: bool,
    wide: f64,
    side: [f64; 2],
}

impl Corner {
    fn new(room: bool, degrees: f64, short: f64) -> Self {
        let mut m = BRepModel::new();
        let wide = degrees.to_radians();
        let side = [short * wide.cos(), short * wide.sin()];
        let points = [[0.0, 0.0], [LONG, 0.0], [LONG + side[0], side[1]], side];
        let shape = outline(&points, &[0.0; 4]);
        let s = if room {
            let block = outline(
                &[[-20.0, -6.0], [40.0, -6.0], [40.0, 24.0], [-20.0, 24.0]],
                &[0.0; 4],
            );
            let ring = prism(&mut m, &block, Some(&shape));
            let under = boxed(&mut m, [-20.0, -6.0, -5.0], [40.0, 24.0, 0.0]);
            let options = BooleanOptions::default();
            boolean_operation(&mut m, under, ring, BooleanOp::Union, options).unwrap()
        } else {
            prism(&mut m, &shape, None)
        };
        Self {
            m,
            s,
            room,
            wide,
            side,
        }
    }

    fn flat(&self) -> f64 {
        if self.room {
            0.0
        } else {
            HEIGHT
        }
    }

    /// The two edges of the flat face at the corner.
    fn rims(&self) -> Vec<EdgeId> {
        let long = self.side[0].hypot(self.side[1]);
        let off = [self.side[1] / long, -self.side[0] / long];
        let on = |p: Vector3| {
            let along = (p.x * self.side[0] + p.y * self.side[1]) / long;
            let on_x = p.y.abs() < 1e-9 && (-1e-6..LONG + 1e-6).contains(&p.x);
            let on_side = (p.x * off[0] + p.y * off[1]).abs() < 1e-9;
            on_x || on_side && (-1e-6..long + 1e-6).contains(&along)
        };
        level(&self.m, self.s, self.flat(), &on)
    }

    fn upright(&self) -> EdgeId {
        let there = |p: Vector3| p.x.hypot(p.y) < 1e-9;
        let mut found = edges_of(&self.m, self.s).into_keys().filter(|&e| {
            let e = self.m.edges.get(e).unwrap();
            there(position(&self.m, e.start_vertex)) && there(position(&self.m, e.end_vertex))
        });
        let one = found.next().unwrap();
        assert_eq!(found.next(), None);
        one
    }

    fn first(&mut self) {
        let rims = self.rims();
        assert_eq!(rims.len(), 2);
        blend(&mut self.m, self.s, rims, SMALL, true).unwrap();
    }

    /// What a round of radius `r` changes between the two walls, of its own square.
    fn corner(&self) -> f64 {
        1.0 / (0.5 * self.wide).tan() - 0.5 * (PI - self.wide)
    }

    fn second(&self, big: f64) -> f64 {
        let (r, more) = (SMALL, big - SMALL);
        let over = more * more * r + 0.5 * more * PI * r * r + 2.0 / 3.0 * r.powi(3);
        self.corner() * (big * big * (HEIGHT - r) + over)
    }

    fn check(&mut self, big: f64) {
        let what = format!("room {}, {} rad, {big}", self.room, self.wide);
        self.first();
        let (before, faces) = (volume(&self.m, self.s), self.faces());
        let upright = self.upright();
        let made = blend(&mut self.m, self.s, vec![upright], big, true)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!((made.len(), self.faces()), (2, faces + 2), "{what}");
        let ring = self.m.faces.get(made[1]).unwrap().surface_id;
        let ring = self.m.surfaces.get(ring).unwrap().surface_type();
        assert_eq!(ring, SurfaceType::Torus, "{what}");
        let way = if self.room { 1.0 } else { -1.0 };
        let (got, want) = (volume(&self.m, self.s), before + way * self.second(big));
        assert!(
            (got - want).abs() < 1e-9 * want,
            "{what}: {got}, not {want}"
        );
        let (wide, side) = (self.wide, self.side);
        let high = self.flat();
        let room = self.room;
        // The edges the calls left sharp, at the far walls and the other flat face.
        let sharp = move |p: Vector3| {
            let v = p.y / wide.sin();
            let u = p.x - v * wide.cos();
            let far = side[0].hypot(side[1]);
            u > LONG - 1e-6
                || v > far - 1e-6
                || (p.z - (HEIGHT - high)).abs() < 1e-6
                || room && (u < -1e-6 || v < -1e-6 || p.z < -1e-6)
        };
        assert_smooth_within(&mut self.m, self.s, &sharp, 2e-9, &what);
    }

    fn faces(&self) -> usize {
        let shell = self.m.solids.get(self.s).unwrap().outer_shell;
        self.m.shells.get(shell).unwrap().faces.len()
    }
}

#[test]
fn a_larger_round_up_to_two_smaller() {
    for room in [false, true] {
        for big in [1.6, 2.0, 4.0] {
            Corner::new(room, 90.0, 12.0).check(big);
        }
    }
}

#[test]
fn at_a_corner_that_is_not_square() {
    for room in [false, true] {
        for wide in [65.0, 130.0] {
            Corner::new(room, wide, 12.0).check(2.2);
        }
    }
}

/// Larger by a hair, where the ring is all but a ball.
#[test]
fn larger_by_a_hair() {
    for room in [false, true] {
        for more in [2e-6, 1e-4] {
            Corner::new(room, 90.0, 12.0).check(SMALL + more);
        }
    }
}

/// The two smaller rounds at both ends of the upright.
#[test]
fn between_two_pairs_of_smaller_rounds() {
    let big = 2.5;
    let mut c = Corner::new(false, 90.0, 12.0);
    c.first();
    let below = level(&c.m, c.s, 0.0, &|p| p.x.min(p.y).abs() < 1e-9);
    assert_eq!(below.len(), 2);
    blend(&mut c.m, c.s, below, SMALL, true).unwrap();
    let before = volume(&c.m, c.s);
    let upright = c.upright();
    let made = blend(&mut c.m, c.s, vec![upright], big, true).unwrap();
    assert_eq!(made.len(), 3);
    assert!(c.m.certify_solid(c.s).is_sound());
    // The two ends, and the upright between them.
    let straight = c.corner() * big * big;
    let took = 2.0 * c.second(big) - straight * HEIGHT;
    let got = before - volume(&c.m, c.s);
    assert!((got - took).abs() < 1e-9 * before, "{got}, not {took}");
}

fn refused(c: &mut Corner, big: f64) -> String {
    let (before, upright) = (volume(&c.m, c.s), c.upright());
    let no = blend(&mut c.m, c.s, vec![upright], big, true).unwrap_err();
    assert_eq!(volume(&c.m, c.s), before);
    no.to_string()
}

/// One of the smaller rounds stops before the larger one would: it is told the size
/// that fits, and that size is made.
#[test]
fn past_the_end_of_a_smaller_one() {
    let mut c = Corner::new(false, 90.0, 3.0);
    c.first();
    let no = refused(&mut c, 3.5);
    let tail = no.rsplit("just under ").next().unwrap();
    let number: String = tail
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let fits: f64 = number.trim_end_matches('.').parse().expect(&no);
    assert!(
        no.contains("largest size that fits") && fits > 2.99 && fits <= 3.0,
        "{no}"
    );
    let mut c = Corner::new(false, 90.0, 3.0);
    c.first();
    let upright = c.upright();
    blend(&mut c.m, c.s, vec![upright], 0.99 * fits, true).unwrap();
    assert!(c.m.certify_solid(c.s).is_sound());
}

/// A hole in the flat face where the ring would be, and one just past it.
#[test]
fn over_a_hole_in_the_flat_face() {
    for (at, fits) in [(1.9, false), (4.2, true)] {
        let mut c = Corner::new(false, 90.0, 12.0);
        c.first();
        let pin = boxed(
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

/// A notch across one of the smaller rounds, short of where it would be cut back to.
#[test]
fn over_a_notch_in_a_smaller_one() {
    for (at, fits) in [(2.5, false), (5.0, true)] {
        let mut c = Corner::new(false, 90.0, 12.0);
        c.first();
        // It leaves the round's borders alone.
        let pin = boxed(
            &mut c.m,
            [at, -1.0, HEIGHT - 0.7],
            [at + 0.4, 0.6, HEIGHT - 0.4],
        );
        let options = BooleanOptions::default();
        c.s = boolean_operation(&mut c.m, c.s, pin, BooleanOp::Difference, options).unwrap();
        if fits {
            let upright = c.upright();
            blend(&mut c.m, c.s, vec![upright], 4.0, true).unwrap();
            assert!(c.m.certify_solid(c.s).is_sound());
        } else {
            refused(&mut c, 4.0);
        }
    }
}

/// Asked for the upright alone it is the same solid; a recorded fillet from before
/// corners of this sort were made is refused, as then.
#[test]
fn the_upright_alone_and_an_older_event() {
    let big = 2.5;
    let ask = |propagation, mixed_corner| {
        let mut c = Corner::new(false, 90.0, 12.0);
        c.first();
        let (before, upright) = (volume(&c.m, c.s), c.upright());
        let o = FilletOptions {
            propagation,
            ..options(FilletType::Constant(big), mixed_corner)
        };
        let made = fillet_edges(&mut c.m, c.s, vec![upright], o);
        let took = before - volume(&c.m, c.s);
        (made.map(|f| f.len()), took, c.second(big))
    };
    let (made, took, want) = ask(PropagationMode::None, MixedCornerShape::Hollow);
    assert_eq!(made.unwrap(), 2);
    assert!((took - want).abs() < 1e-8 * want, "{took}, not {want}");
    for propagation in [PropagationMode::None, PropagationMode::Tangent] {
        let (made, took, _) = ask(propagation, MixedCornerShape::Refuse);
        assert!(made.is_err());
        assert_eq!(took, 0.0);
    }
}
