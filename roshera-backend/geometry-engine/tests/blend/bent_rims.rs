// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rims on a flat face that meet at a sharp upright between round walls, or at a
//! bend so slight that it is hardly one: each round is cut by the other.
//!
//! At a depth `z` under the face the section is the outline with those rims moved in
//! by what a quarter circle leaves there, so the solid is measured by the areas of
//! moved-in outlines, each by hand, summed over the depth.

use super::changing_round::volume;
use super::joined_blends::{blend, level, outline, prism, Outline, HEIGHT};
use super::mixed_corner::boxed;
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::{FRAC_PI_2, PI};

pub(super) fn simpson(n: usize, from: f64, to: f64, f: impl Fn(f64) -> f64) -> f64 {
    let step = (to - from) / n as f64;
    let sum: f64 = (0..=n)
        .map(|i| {
            let w = match i {
                0 => 1.0,
                i if i == n => 1.0,
                i if i % 2 == 1 => 4.0,
                _ => 2.0,
            };
            w * f(from + step * i as f64)
        })
        .sum();
    sum * step / 3.0
}

/// What rounds of radius `r` take where the outline moved in by `y` leaves `left(y)`.
fn taken(r: f64, left: impl Fn(f64) -> f64) -> f64 {
    let whole = left(0.0);
    simpson(400, 0.0, FRAC_PI_2, |b| {
        (whole - left(r * (1.0 - b.cos()))) * r * b.cos()
    })
}

type At = [f64; 2];

fn turned(by: f64) -> At {
    [by.cos(), by.sin()]
}

/// A plate from the origin out to an arc about it, round to where a tighter arc
/// leaves at a bend, and straight back to that one's centre and the origin.
struct Plate {
    big: f64,
    small: f64,
    /// Where the big arc starts and ends, about the origin; the tighter one's start.
    from: f64,
    to: f64,
    next: f64,
    sweep: f64,
}

impl Plate {
    fn bent(by: f64) -> Self {
        Self {
            big: 9.0,
            small: 4.0,
            from: 0.2,
            to: 1.3,
            next: 1.3 + by,
            sweep: 1.1,
        }
    }

    fn centre(&self) -> At {
        let (v, u) = (turned(self.to), turned(self.next));
        [0, 1].map(|k| self.big * v[k] - self.small * u[k])
    }

    fn outline(&self) -> Outline {
        let c = self.centre();
        let on = |c: At, r: f64, a: f64| [0, 1].map(|k| c[k] + r * turned(a)[k]);
        let first = on([0.0; 2], self.big, self.from);
        let last = on(c, self.small, self.next + self.sweep);
        let line = |start: At, end: At| ProfileEdge::Line { start, end };
        let arc = |center: At, radius: f64, start_angle: f64, end_angle: f64| ProfileEdge::Arc {
            center,
            radius,
            start_angle,
            end_angle,
            ccw: true,
        };
        Outline {
            edges: vec![
                line([0.0; 2], first),
                arc([0.0; 2], self.big, self.from, self.to),
                arc(c, self.small, self.next, self.next + self.sweep),
                line(last, c),
                line(c, [0.0; 2]),
            ],
            straights: Vec::new(),
            arcs: Vec::new(),
            area: self.left(0.0),
        }
    }

    fn left(&self, y: f64) -> f64 {
        self.left_of(y, y)
    }

    /// The area within, the arcs `one` and `two` smaller: two sectors to where they
    /// cross, and the triangle between their centres and that point.
    fn left_of(&self, one: f64, two: f64) -> f64 {
        let (r1, r2) = (self.big - one, self.small - two);
        let c = self.centre();
        let apart = c[0].hypot(c[1]);
        // The angle at the origin between the other centre and the crossing.
        let cos = (apart * apart + r1 * r1 - r2 * r2) / (2.0 * apart * r1);
        let turn = cos.clamp(-1.0, 1.0).acos();
        let to = c[1].atan2(c[0]);
        let side = (self.to - to).sin().signum();
        let a = to + side * turn;
        let p = turned(a).map(|x| x * r1);
        let b = (p[1] - c[1]).atan2(p[0] - c[0]);
        let triangle = 0.5 * (p[0] * c[1] - p[1] * c[0]);
        0.5 * r1 * r1 * (a - self.from) + 0.5 * r2 * r2 * (self.next + self.sweep - b) + triangle
    }

    fn arcs(&self, m: &BRepModel, s: SolidId, z: f64) -> Vec<EdgeId> {
        let c = self.centre();
        let found = level(m, s, z, &|p| {
            let (r, a) = (p.x.hypot(p.y), p.y.atan2(p.x));
            let (q, b) = (
                (p.x - c[0]).hypot(p.y - c[1]),
                // From where its arc starts.
                ((p.y - c[1]).atan2(p.x - c[0]) - self.next + 1.0).rem_euclid(2.0 * PI) - 1.0,
            );
            ((r - self.big).abs() < 1e-6 && a < self.to + 1e-6)
                || ((q - self.small).abs() < 1e-6 && b > -1e-6 && b < self.sweep + 1e-6)
        });
        assert_eq!(found.len(), 2);
        found
    }
}

fn check(m: &mut BRepModel, s: SolidId, want: f64, what: &str) {
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-8 * want,
        "{what}: {got}, not {want}"
    );
}

const BENDS: [f64; 6] = [3e-6, 1e-5, 5e-4, PI / 180.0, 0.26, 0.9];

/// From a bend of a few millionths to one of fifty degrees, inward and outward.
#[test]
fn two_arcs_at_a_bend() {
    let r = 1.1;
    for by in BENDS.into_iter().flat_map(|b| [b, -b]) {
        let plate = Plate::bent(by);
        let what = format!("bent by {by}");
        let mut m = BRepModel::new();
        let s = prism(&mut m, &plate.outline(), None);
        let edges = plate.arcs(&m, s, HEIGHT);
        blend(&mut m, s, edges, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        let want = plate.left(0.0) * HEIGHT - taken(r, |y| plate.left(y));
        check(&mut m, s, want, &what);
    }
}

/// The same at the foot of a pocket, where the rounds fill it.
#[test]
fn at_the_foot_of_a_pocket() {
    let r = 0.9;
    for by in [5e-4, -5e-4, 0.26, -0.26] {
        let plate = Plate::bent(by);
        let what = format!("a pocket bent by {by}");
        let mut m = BRepModel::new();
        let block = boxed(&mut m, [-20.0, -20.0, -5.0], [20.0, 20.0, 5.0]);
        let tool = prism(&mut m, &plate.outline(), None);
        let options = BooleanOptions::default();
        let s = boolean_operation(&mut m, block, tool, BooleanOp::Difference, options).unwrap();
        let edges = plate.arcs(&m, s, 0.0);
        blend(&mut m, s, edges, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        let want = 16000.0 - plate.left(0.0) * 5.0 + taken(r, |y| plate.left(y));
        check(&mut m, s, want, &what);
    }
}

/// Half a disc's top, its uprights sharp: an arc and a straight at a right angle.
#[test]
fn an_arc_and_a_straight() {
    let (big, r) = (6.0f64, 1.3);
    let mut m = BRepModel::new();
    let half = Outline {
        edges: vec![
            ProfileEdge::Line {
                start: [-big, 0.0],
                end: [big, 0.0],
            },
            ProfileEdge::Arc {
                center: [0.0; 2],
                radius: big,
                start_angle: 0.0,
                end_angle: PI,
                ccw: true,
            },
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.5 * PI * big * big,
    };
    let s = prism(&mut m, &half, None);
    let edges = level(&m, s, HEIGHT, &|_| true);
    assert_eq!(edges.len(), 2);
    blend(&mut m, s, edges, r, true).unwrap();
    let left = |y: f64| {
        let r = big - y;
        let a = (y / r).acos();
        r * r * (a - a.sin() * a.cos())
    };
    let want = left(0.0) * HEIGHT - taken(r, left);
    check(&mut m, s, want, "half a disc");
}

/// A square with a round bite out of one corner: the arc bends away from the face,
/// and the other corners are plain ones.
#[test]
fn an_arc_that_bends_away() {
    let (side, bite, r) = (10.0f64, 4.0f64, 1.2);
    let line = |start: At, end: At| ProfileEdge::Line { start, end };
    let bitten = Outline {
        edges: vec![
            line([bite, 0.0], [side, 0.0]),
            line([side, 0.0], [side, side]),
            line([side, side], [0.0, side]),
            line([0.0, side], [0.0, bite]),
            ProfileEdge::Arc {
                center: [0.0; 2],
                radius: bite,
                start_angle: FRAC_PI_2,
                end_angle: 0.0,
                ccw: false,
            },
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: side * side - PI * bite * bite / 4.0,
    };
    let mut m = BRepModel::new();
    let s = prism(&mut m, &bitten, None);
    let edges = level(&m, s, HEIGHT, &|_| true);
    assert_eq!(edges.len(), 5);
    blend(&mut m, s, edges, r, true).unwrap();
    let left = |y: f64| {
        let big = bite + y;
        let far = (big * big - y * y).sqrt();
        let under = |x: f64| 0.5 * (x * (big * big - x * x).sqrt() + big * big * (x / big).asin());
        let bitten = under(far) - under(y) - y * (far - y);
        (side - 2.0 * y).powi(2) - bitten
    };
    let want = left(0.0) * HEIGHT - taken(r, left);
    check(&mut m, s, want, "a bitten square");
}

/// Two arcs with no room between them for the rounds: refused, the part left as it
/// was. A bend too slight to measure is none: the rounds run on into one another.
#[test]
fn no_room_and_no_bend() {
    let plate = Plate::bent(0.26);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &plate.outline(), None);
    let before = volume(&m, s);
    let edges = plate.arcs(&m, s, HEIGHT);
    assert!(blend(&mut m, s, edges, 4.5, true).is_err());
    assert_eq!(volume(&m, s), before);

    let plate = Plate::bent(1e-8);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &plate.outline(), None);
    let edges = plate.arcs(&m, s, HEIGHT);
    blend(&mut m, s, edges, 1.1, true).unwrap();
    let want = plate.left(0.0) * HEIGHT - taken(1.1, |y| plate.left(y));
    let got = volume(&m, s);
    assert!((got - want).abs() < 1e-6 * want, "{got}, not {want}");
    assert!(m.certify_solid(s).is_sound());
}

/// Straight rims at a bend slighter than any corner.
#[test]
fn two_straights_at_a_slight_bend() {
    for by in [2e-6, 1e-5, -1e-5] {
        let long = 8.0;
        let high = 6.0;
        let corners = [
            [0.0, 0.0],
            [2.0 * long, 0.0],
            [2.0 * long, high],
            [long, high + long * by],
            [0.0, high],
        ];
        let shape = outline(&corners, &[0.0; 5]);
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape, None);
        let edges = level(&m, s, HEIGHT, &|p: Vector3| p.y > high - 1e-3);
        assert_eq!(edges.len(), 2);
        let r = 1.0;
        blend(&mut m, s, edges, r, true).unwrap_or_else(|e| panic!("bent by {by}: {e}"));
        let want = shape.area * HEIGHT - 2.0 * long * r * r * (1.0 - PI / 4.0);
        check(&mut m, s, want, &format!("straights bent by {by}"));
    }
}

/// One of the two arcs alone: its round ends on the other's wall, run on as the
/// cylinder it is, past the upright or short of it.
#[test]
fn one_arc_that_ends_on_the_other_wall() {
    let r = 1.1;
    for by in [0.26, -0.26, 0.9, -0.9] {
        let plate = Plate::bent(by);
        let what = format!("the big arc alone, bent by {by}");
        let mut m = BRepModel::new();
        let s = prism(&mut m, &plate.outline(), None);
        let edges = plate.arcs(&m, s, HEIGHT);
        let big = |e: &EdgeId| {
            let p = m.edges.get(*e).unwrap().evaluate(0.5, &m.curves).unwrap();
            (p.x.hypot(p.y) - plate.big).abs() < 1e-6
        };
        let edges: Vec<EdgeId> = edges.into_iter().filter(big).collect();
        assert_eq!(edges.len(), 1);
        blend(&mut m, s, edges, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        let want = plate.left(0.0) * HEIGHT - taken(r, |y| plate.left_of(y, 0.0));
        check(&mut m, s, want, &what);
    }
}

/// A straight rim that ends on a round wall square to it, and an arc that ends on
/// a flat wall aslant.
#[test]
fn a_straight_and_an_arc_that_end_alone() {
    let (big, r) = (6.0f64, 1.3);
    let cut = -2.5f64;
    // A disc cut off along a chord under its middle: the wall and the arc meet at a
    // slant.
    let half = (big * big - cut * cut).sqrt();
    let low = cut.atan2(half);
    let shape = || Outline {
        edges: vec![
            ProfileEdge::Line {
                start: [-half, cut],
                end: [half, cut],
            },
            ProfileEdge::Arc {
                center: [0.0; 2],
                radius: big,
                start_angle: low,
                end_angle: PI - low,
                ccw: true,
            },
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    };
    // Above the chord `y` in, within the circle `x` smaller.
    let left = |y: f64, x: f64| {
        let r = big - x;
        let a = ((cut + y) / r).acos();
        r * r * (a - a.sin() * a.cos())
    };
    for arc in [true, false] {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape(), None);
        let edges = level(&m, s, HEIGHT, &|p| {
            (p.x.hypot(p.y) - big).abs() < 1e-6 || !arc
        });
        let edges: Vec<EdgeId> = edges
            .into_iter()
            .filter(|&e| {
                let p = m.edges.get(e).unwrap().evaluate(0.5, &m.curves).unwrap();
                (p.y > cut + 1.0) == arc
            })
            .collect();
        assert_eq!(edges.len(), 1);
        blend(&mut m, s, edges, r, true).unwrap_or_else(|e| panic!("arc {arc}: {e}"));
        let gone = taken(r, |y| if arc { left(0.0, y) } else { left(y, 0.0) });
        let want = left(0.0, 0.0) * HEIGHT - gone;
        check(&mut m, s, want, &format!("alone, arc {arc}"));
    }
}

/// A lug under a plate with a round waist beside it: the edge between the lug and
/// the plate's underside ends where the waist's arc sets out along it. The round
/// fills it, and the waist's wall runs on under the plate and cuts it back.
#[test]
fn a_root_round_cut_back_by_the_wall_above_it() {
    let (waist, half, r) = (5.0f64, 15.0f64, 2.0f64);
    let line = |start: At, end: At| ProfileEdge::Line { start, end };
    let arc = |y: f64, start_angle: f64, end_angle: f64| ProfileEdge::Arc {
        center: [waist, y],
        radius: waist,
        start_angle,
        end_angle,
        ccw: false,
    };
    let plate = Outline {
        edges: vec![
            arc(-half, PI, FRAC_PI_2),
            line([waist, -10.0], [40.0, -10.0]),
            line([40.0, -10.0], [40.0, 10.0]),
            line([40.0, 10.0], [waist, 10.0]),
            arc(half, -FRAC_PI_2, -PI),
            line([0.0, half], [0.0, 20.0]),
            line([0.0, 20.0], [-30.0, 20.0]),
            line([-30.0, 20.0], [-30.0, -20.0]),
            line([-30.0, -20.0], [0.0, -20.0]),
            line([0.0, -20.0], [0.0, -half]),
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    };
    let mut m = BRepModel::new();
    let top = prism(&mut m, &plate, None);
    let lug = boxed(&mut m, [-30.0, -20.0, -10.0], [0.0, 20.0, 0.0]);
    let options = BooleanOptions::default();
    let s = boolean_operation(&mut m, top, lug, BooleanOp::Union, options).unwrap();
    let before = volume(&m, s);
    let edges = level(&m, s, 0.0, &|p| p.x.abs() < 1e-9 && p.y.abs() < half + 1e-6);
    assert_eq!(edges.len(), 1);
    blend(&mut m, s, edges, r, true).unwrap();
    // `x` out from the lug the round is this thick, and the plate this wide.
    let more = simpson(400, 0.0, FRAC_PI_2, |t| {
        let x = r * (1.0 - t.cos());
        let wide = 2.0 * half - 2.0 * (x * (2.0 * waist - x)).sqrt();
        r * (1.0 - t.sin()) * wide * r * t.sin()
    });
    check(&mut m, s, before + more, "a root round under a waist");
}

/// The rim of a wall that both waists of a plate set out along: it ends in a cusp at
/// either end, no arc of a waist is one with it, and the waists cut its round back.
#[test]
fn a_rim_that_ends_in_two_cusps() {
    let (waist, half, r) = (5.0f64, 15.0f64, 2.0f64);
    let line = |start: At, end: At| ProfileEdge::Line { start, end };
    let arc = |y: f64, start_angle: f64, end_angle: f64| ProfileEdge::Arc {
        center: [waist, y],
        radius: waist,
        start_angle,
        end_angle,
        ccw: false,
    };
    let plate = Outline {
        edges: vec![
            line([0.0, half], [0.0, -half]),
            arc(-half, PI, FRAC_PI_2),
            line([waist, -10.0], [40.0, -10.0]),
            line([40.0, -10.0], [40.0, 10.0]),
            line([40.0, 10.0], [waist, 10.0]),
            arc(half, -FRAC_PI_2, -PI),
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    };
    // `x` in from the wall this much goes, over this width.
    let gone = simpson(400, 0.0, FRAC_PI_2, |t| {
        let x = r * (1.0 - t.cos());
        let wide = 2.0 * half - 2.0 * (x * (2.0 * waist - x)).sqrt();
        r * (1.0 - t.sin()) * wide * r * t.sin()
    });
    // As it was recorded before a run stopped at a cusp, and as it is asked for now.
    let older = FilletOptions {
        fillet_type: FilletType::Constant(r),
        propagation: PropagationMode::Tangent,
        mixed_corner: MixedCornerShape::Refuse,
        ..Default::default()
    };
    for old in [true, false] {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &plate, None);
        let before = volume(&m, s);
        let edges = level(&m, s, HEIGHT, &|p| p.x.abs() < 1e-9);
        assert_eq!(edges.len(), 1);
        let made = if old {
            fillet_edges(&mut m, s, edges, older.clone()).unwrap()
        } else {
            blend(&mut m, s, edges, r, true).unwrap()
        };
        assert_eq!(made.len(), 1);
        let what = format!("a rim between two cusps, as it was recorded: {old}");
        check(&mut m, s, before - gone, &what);
    }
}

/// The top of a plate with a disc bitten out of one side, less than half of it outside
/// the plate: the bite and the side meet at less than a right angle, so that each
/// round's strip reaches over the edge the other one is on.
#[test]
fn an_arc_and_two_straights_at_sharp_angles() {
    let (big, high, r) = (3.0f64, 1.0f64, 0.8);
    let half = (big * big - high * high).sqrt();
    let turn = high.atan2(half);
    let line = |start: At, end: At| ProfileEdge::Line { start, end };
    let plate = Outline {
        edges: vec![
            line([-20.0, -high], [-half, -high]),
            ProfileEdge::Arc {
                center: [0.0; 2],
                radius: big,
                start_angle: PI + turn,
                end_angle: -turn,
                ccw: false,
            },
            line([half, -high], [20.0, -high]),
            line([20.0, -high], [20.0, 10.0]),
            line([20.0, 10.0], [-20.0, 10.0]),
            line([-20.0, 10.0], [-20.0, -high]),
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    };
    // Above the side `y` in, less the disc `y` larger.
    let left = |y: f64| {
        let (r, d) = (big + y, high - y);
        let disc = r * r * (PI - (d / r).acos()) + d * (r * r - d * d).sqrt();
        40.0 * (10.0 + d) - disc
    };
    let mut m = BRepModel::new();
    let s = prism(&mut m, &plate, None);
    let edges = level(&m, s, HEIGHT, &|p| {
        (p.y + high).abs() < 1e-9 || (p.x.hypot(p.y) - big).abs() < 1e-6
    });
    assert_eq!(edges.len(), 3);
    blend(&mut m, s, edges, r, true).unwrap();
    let want = left(0.0) * HEIGHT - taken(r, left);
    check(&mut m, s, want, "a disc bitten out of a side");
}
