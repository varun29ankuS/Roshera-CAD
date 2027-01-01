// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rounds of a rim between a flat face and a cylinder that leans on it: the top of a
//! block whose walls lean, round its rounded upright, and whole rims.
//!
//! What a round takes or adds lies between its own surface, the wall beneath it and
//! the flat face. With `t` the depth below the flat face that is the flux of `t` along
//! `t` through the first two, summed here from where the ball is and what it touches.

use super::bent_rims::simpson;
use super::changing_round::volume;
use super::coaxial_rims::largest_named;
use super::joined_blends::{beyond, blend, level};
use super::mixed_corner::{assert_smooth, boxed, edges_at};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::TAU;

/// One place of the ball: its centre, the way to where it touches the wall, and the
/// way down the wall from there to the flat face.
struct Place {
    centre: Vector3,
    wall: Vector3,
    fall: Vector3,
}

/// The flux of `t` along `t`, the way of `down`, through what `at` tells of over
/// `[0, 1]`: the surface of a ball of radius `r` and the wall. The flat face is at
/// `t = 0`, the ball touches it along `flat`.
fn flux(r: f64, down: Vector3, zero: f64, flat: Vector3, at: &dyn Fn(f64) -> Place) -> f64 {
    let depth = |p: Vector3| p.dot(&down) - zero;
    let ball = |s: f64, q: f64| {
        let place = at(s);
        let between = flat.dot(&place.wall).clamp(-1.0, 1.0).acos();
        let n = flat * ((1.0 - q) * between).sin() + place.wall * (q * between).sin();
        place.centre + n * (r / between.sin())
    };
    let wall = |s: f64, q: f64| {
        let place = at(s);
        let from = place.centre + place.wall * r;
        from - place.fall * (q * depth(from) / place.fall.dot(&down))
    };
    let through = |p: &dyn Fn(f64, f64) -> Vector3| {
        const STEP: f64 = 1e-5;
        simpson(160, 0.0, 1.0, |s| {
            simpson(80, 0.0, 1.0, |q| {
                let along = (p(s + STEP, q) - p(s - STEP, q)) * (0.5 / STEP);
                let across = (p(s, q + STEP) - p(s, q - STEP)) * (0.5 / STEP);
                depth(p(s, q)) * along.cross(&across).dot(&down)
            })
        })
    };
    through(&ball) + through(&wall)
}

/// A cylinder's axis, its radius, and the ball on the inside of it (-1) or outside.
struct Wall {
    on: Vector3,
    axis: Vector3,
    big: f64,
    side: f64,
}

impl Wall {
    /// The place of the ball that touches the wall `d` from its axis, its centre `t`
    /// deep.
    fn place(&self, d: Vector3, r: f64, down: Vector3, t: f64) -> Place {
        let p = self.on + d * (self.big + self.side * r);
        let up = (t - p.dot(&down)) / self.axis.dot(&down);
        Place {
            centre: p + self.axis * up,
            wall: d * -self.side,
            fall: self.axis,
        }
    }
}

const WIDE: f64 = 20.0;
const TALL: f64 = 10.0;

/// A block whose walls at x and y = 20 lean in by `lean` going up, the upright between
/// them rounded by `big`.
struct Block {
    m: BRepModel,
    s: SolidId,
    normals: [Vector3; 2],
    big: f64,
}

impl Block {
    fn new(lean: [f64; 2], big: f64) -> Self {
        let mut m = BRepModel::new();
        // Wide enough for the walls that lean out.
        let [x, y] = lean.map(|l| WIDE + if l < 0.0 { 5.0 } else { 0.0 });
        let mut s = boxed(&mut m, [0.0; 3], [x, y, TALL]);
        let normals = [
            Vector3::new(lean[0].cos(), 0.0, lean[0].sin()),
            Vector3::new(0.0, lean[1].cos(), lean[1].sin()),
        ];
        let corner = Vector3::new(WIDE, WIDE, 0.0);
        for (n, lean) in normals.iter().zip(lean) {
            if lean != 0.0 {
                // Off by a thousandth is off for this one.
                let (away, options) = (beyond(&mut m, corner, *n), BooleanOptions::default());
                s = boolean(&mut m, s, away, BooleanOp::Difference, options).unwrap();
            }
        }
        let up = normals[0].cross(&normals[1]);
        let upright: Vec<EdgeId> = edges_at(&m, s, corner)
            .into_iter()
            .filter(|(_, way)| way.cross(&up).magnitude() < 1e-9)
            .map(|(e, _)| e)
            .collect();
        assert_eq!(upright.len(), 1);
        blend(&mut m, s, upright, big, true).unwrap();
        Self { m, s, normals, big }
    }

    /// The edges round the top between the two leaning walls and it.
    fn top(&self) -> Vec<EdgeId> {
        let found = level(&self.m, self.s, TALL, &|p| p.x > 1e-6 && p.y > 1e-6);
        let along = level(&self.m, self.s, TALL, &|p| p.x > 12.0 || p.y > 12.0);
        assert_eq!(found.len(), 1, "the arc alone keeps off x = 0 and y = 0");
        assert_eq!(along.len(), 3);
        along
    }

    /// What a round of `r` along the two walls and the upright takes.
    fn taken(&self, r: f64) -> f64 {
        let down = -Vector3::Z;
        let corner = Vector3::new(WIDE, WIDE, 0.0);
        let [n, k] = self.normals;
        let axis = n.cross(&k).normalize().unwrap();
        // `big` in from both walls: a mix of their normals.
        let c = n.dot(&k);
        let wall = Wall {
            on: corner - (n + k) * (self.big / (1.0 + c)),
            axis,
            big: self.big,
            side: -1.0,
        };
        let zero = -TALL;
        let place = |d: Vector3| wall.place(d, r, down, zero + r);
        // Along a wall from where the block ends, square there, to the upright.
        let straight = |d: Vector3, from: usize| {
            let end = place(d).centre;
            let way = [Vector3::X, Vector3::Y][from];
            let long = end.dot(&way);
            let square = d.cross(&way).normalize().unwrap();
            let square = square * (axis.dot(&down) / square.dot(&down)).signum();
            move |s: f64| Place {
                centre: end - way * (long * (1.0 - s)),
                wall: d,
                fall: square * (1.0 - s) + axis * s,
            }
        };
        let flat = -down;
        let turn = c.acos();
        let round = |s: f64| {
            let d = k * ((1.0 - s) * turn).sin() + n * (s * turn).sin();
            place(d * (1.0 / turn.sin()))
        };
        let one = flux(r, down, zero, flat, &straight(k, 0));
        let two = flux(r, down, zero, flat, &round);
        let three = flux(r, down, zero, flat, &straight(n, 1));
        (one + two - three).abs()
    }
}

#[test]
fn round_the_top_of_a_block_whose_walls_lean() {
    for (lean, big, r) in [
        ([0.1, 0.1], 4.0, 1.5),
        ([0.05, 0.2], 3.0, 2.0),
        ([0.15, 0.0], 4.0, 1.0),
        ([-0.1, -0.08], 4.0, 1.5),
        ([1e-3, 1e-3], 3.0, 1.0),
    ] {
        let what = format!("{lean:?}, {big}, {r}");
        let mut b = Block::new(lean, big);
        let before = volume(&b.m, b.s);
        let top = b.top();
        let made = blend(&mut b.m, b.s, top, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(made.len(), 3, "{what}");
        let certificate = b.m.certify_solid(b.s);
        assert!(certificate.is_sound(), "{what}: {certificate:?}");
        let took = before - volume(&b.m, b.s);
        let want = b.taken(r);
        assert!(
            (took - want).abs() < 1e-6 * want,
            "{what}: {took}, not {want}"
        );
        let side = |p: Vector3| p.x.min(p.y).min(p.z) < 1e-6;
        assert_smooth(&mut b.m, b.s, &side, &what);
    }
}

/// The ball does not go round inside a cylinder it fills.
#[test]
fn as_large_as_the_upright_is_told_what_fits() {
    let mut b = Block::new([0.1, 0.1], 2.0);
    let before = volume(&b.m, b.s);
    let top = b.top();
    let no = blend(&mut b.m, b.s, top, 2.5, true)
        .unwrap_err()
        .to_string();
    let fits = largest_named(&no);
    assert!((1.0..=2.0).contains(&fits), "{no}");
    assert_eq!(volume(&b.m, b.s), before);
    let top = b.top();
    blend(&mut b.m, b.s, top, 0.99 * fits, true).unwrap();
    assert!(b.m.certify_solid(b.s).is_sound());
}

/// A pin that leans on the block it stands on (or that ends in a slanted cut).
struct Pin {
    m: BRepModel,
    s: SolidId,
    wall: Wall,
}

impl Pin {
    fn new(big: f64, lean: f64, foot: bool) -> Self {
        let mut m = BRepModel::new();
        let axis = Vector3::new(lean.sin(), 0.0, lean.cos());
        let from = Point3::ORIGIN - axis * 8.0;
        let GeometryId::Solid(pin) = TopologyBuilder::new(&mut m)
            .create_cylinder_3d(from, axis, big, 24.0)
            .unwrap()
        else {
            panic!("a cylinder is a solid")
        };
        let (other, op) = if foot {
            let block = boxed(&mut m, [-20.0, -20.0, -20.0], [20.0, 20.0, 0.0]);
            (block, BooleanOp::Union)
        } else {
            (
                beyond(&mut m, Vector3::ZERO, Vector3::Z),
                BooleanOp::Difference,
            )
        };
        let s = boolean(&mut m, pin, other, op, BooleanOptions::default()).unwrap();
        let side = if foot { 1.0 } else { -1.0 };
        Self {
            m,
            s,
            wall: Wall {
                on: Vector3::ZERO,
                axis,
                big,
                side,
            },
        }
    }

    fn rim(&self) -> Vec<EdgeId> {
        level(&self.m, self.s, 0.0, &|p| p.magnitude() < 15.0)
    }

    fn between(&self, r: f64) -> f64 {
        let y = Vector3::Y;
        let x = y.cross(&self.wall.axis);
        // Up from the foot, down from the cut.
        let down = Vector3::Z * self.wall.side;
        let at = |s: f64| {
            let d = x * (TAU * s).cos() + y * (TAU * s).sin();
            self.wall.place(d, r, down, r)
        };
        flux(r, down, 0.0, -down, &at).abs()
    }
}

#[test]
fn whole_rims() {
    for (big, lean, r) in [(5.0, 0.3, 1.2), (4.0, 0.6, 0.8), (6.0, 1e-3, 2.0)] {
        for foot in [true, false] {
            let what = format!("{big}, {lean}, {r}, foot {foot}");
            let mut p = Pin::new(big, lean, foot);
            let rim = p.rim();
            assert_eq!(rim.len(), 1, "{what}");
            let before = volume(&p.m, p.s);
            blend(&mut p.m, p.s, rim, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
            let certificate = p.m.certify_solid(p.s);
            assert!(certificate.is_sound(), "{what}: {certificate:?}");
            let by = (volume(&p.m, p.s) - before) * p.wall.side;
            let want = p.between(r);
            assert!((by - want).abs() < 1e-6 * want, "{what}: {by}, not {want}");
            let far = |p: Vector3| p.z.abs() > 3.5 || p.x.abs().max(p.y.abs()) > 19.9;
            assert_smooth(&mut p.m, p.s, &far, &what);
        }
    }
}

/// The pin's own radius is too much at a cut, and the block's border at a foot.
#[test]
fn whole_rims_name_the_largest() {
    for foot in [true, false] {
        let mut p = Pin::new(5.0, 0.3, foot);
        let before = volume(&p.m, p.s);
        let rim = p.rim();
        let no = blend(&mut p.m, p.s, rim, 60.0, true)
            .unwrap_err()
            .to_string();
        let fits = largest_named(&no);
        assert_eq!(volume(&p.m, p.s), before, "foot {foot}");
        let rim = p.rim();
        assert!(
            blend(&mut p.m, p.s, rim, 1.01 * fits, true).is_err(),
            "{no}"
        );
        let rim = p.rim();
        blend(&mut p.m, p.s, rim, 0.99 * fits, true).unwrap_or_else(|e| panic!("{no}: {e}"));
        assert!(p.m.certify_solid(p.s).is_sound(), "{no}");
    }
}

/// An outline as it is drawn, and the point of it at a part `0..1` of the way round with
/// the way out of it there.
type Outline = (Vec<ProfileEdge>, Box<dyn Fn(f64) -> ([f64; 2], [f64; 2])>);

/// A circle in four quarters, each a conic arc.
fn quarters(big: f64) -> Outline {
    let turn = |i: usize, x: f64, y: f64| match i {
        0 => [x, y],
        1 => [-y, x],
        2 => [-x, -y],
        _ => [y, -x],
    };
    let quarter = |i: usize| ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![turn(i, big, 0.0), turn(i, big, big), turn(i, 0.0, big)],
        weights: Some(vec![1.0, 0.5_f64.sqrt(), 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    };
    let at = move |s: f64| {
        let (sin, cos) = (TAU * s).sin_cos();
        ([big * cos, big * sin], [cos, sin])
    };
    ((0..4).map(quarter).collect(), Box::new(at))
}

/// A closed cubic of evenly spaced knots, bent both ways.
fn bean() -> Outline {
    let poles: Vec<[f64; 2]> = vec![
        [10.0, 3.0],
        [5.0, 4.5],
        [0.0, 2.5],
        [-5.0, 4.5],
        [-10.0, 3.0],
        [-7.0, -4.0],
        [0.0, -7.0],
        [7.0, -4.0],
    ];
    let n = poles.len();
    let edge = ProfileEdge::Nurbs {
        degree: 3,
        control_points: (0..n + 3).map(|i| poles[i % n]).collect(),
        weights: None,
        knots: (0..n + 7).map(|i| i as f64 - 3.0).collect(),
    };
    let at = move |s: f64| {
        let place = s.rem_euclid(1.0) * n as f64;
        let (i, t) = (place.floor() as usize % n, place.fract());
        let u = 1.0 - t;
        let point = [0, 1].map(|k| {
            let [a, b, c, d] = [0, 1, 2, 3].map(|j| poles[(i + j) % n][k]);
            (u.powi(3) * a
                + (3.0 * t.powi(3) - 6.0 * t * t + 4.0) * b
                + (3.0 * u.powi(3) - 6.0 * u * u + 4.0) * c
                + t.powi(3) * d)
                / 6.0
        });
        let way = [0, 1].map(|k| {
            let [a, b, c, d] = [0, 1, 2, 3].map(|j| poles[(i + j) % n][k]);
            0.5 * (u * u * (b - a) + (1.0 + 2.0 * u * t) * (c - b) + t * t * (d - c))
        });
        let long = way[0].hypot(way[1]);
        (point, [way[1] / long, -way[0] / long])
    };
    (vec![edge], Box::new(at))
}

/// Posts and holes of drawn outlines that lean on a flat face: the rims go along curves
/// that are worked out point by point, not told by a formula.
#[test]
fn whole_rims_of_drawn_outlines() {
    let (big, lean, r) = (3.0, 0.25_f64.atan(), 1.0);
    for (name, outline) in [("quarters", quarters(big)), ("bean", bean())] {
        for post in [true, false] {
            let what = format!("{name}, post {post}");
            let (edges, at) = &outline;
            let axis = Vector3::new(lean.sin(), 0.0, lean.cos());
            let x = Vector3::Y.cross(&axis);
            let mut m = BRepModel::new();
            let region = ProfileRegion {
                outer: ProfileLoop::Edges(edges.clone()),
                holes: Vec::new(),
            };
            let (from, tall) = if post { (-8.0, 24.0) } else { (-40.0, 60.0) };
            let tool = extrude_profile_regions(
                &mut m,
                Point3::ORIGIN + axis * from,
                x,
                Vector3::Y,
                &[region],
                tall,
                None,
                Tolerance::default(),
            )
            .unwrap();
            let block = boxed(&mut m, [-25.0, -25.0, -20.0], [25.0, 25.0, 0.0]);
            let op = if post {
                BooleanOp::Union
            } else {
                BooleanOp::Difference
            };
            let s = boolean(&mut m, block, tool, op, BooleanOptions::default()).unwrap();
            let rim = level(&m, s, 0.0, &|p| p.x.abs().max(p.y.abs()) < 20.0);
            assert!(rim.len() >= edges.len(), "{what}");
            let before = volume(&m, s);
            blend(&mut m, s, rim, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
            let certificate = m.certify_solid(s);
            assert!(certificate.is_sound(), "{what}: {certificate:?}");
            // The post gains what is above the face; the hole loses what is below it.
            let side = if post { 1.0 } else { -1.0 };
            let down = Vector3::Z * side;
            let place = |s: f64| {
                let (p, out) = at(s);
                let out = x * out[0] + Vector3::Y * out[1];
                let p = x * p[0] + Vector3::Y * p[1] + out * r;
                Place {
                    centre: p + axis * ((r - p.dot(&down)) / axis.dot(&down)),
                    wall: -out,
                    fall: axis,
                }
            };
            let want = flux(r, down, 0.0, -down, &place).abs();
            let by = (volume(&m, s) - before) * side;
            assert!((by - want).abs() < 1e-5 * want, "{what}: {by}, not {want}");
        }
    }
}
