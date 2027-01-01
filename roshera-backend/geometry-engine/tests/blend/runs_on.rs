// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round whose edge stops at a face narrower than it, or curving in from there.
//!
//! Its volume is worked out here slice by slice: how long the round is at each depth
//! from one of its faces, times how much of it there is there.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::{edges_of, Piece};
use super::mixed_corner::{options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::chamfer::{
    chamfer_edges, ChamferOptions, ChamferType, PropagationMode as ChamferPropagation,
};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{
    fillet_edges, fillet_edges_reported, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;
use Piece::{Arc, Line};

fn prism(m: &mut BRepModel, low: f64, tall: f64, outline: &[Piece]) -> SolidId {
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges_of(outline)),
        holes: Vec::new(),
    };
    let base = Point3::new(0.0, 0.0, low);
    let (x, y, tol) = (Vector3::X, Vector3::Y, Tolerance::default());
    extrude_profile_regions(m, base, x, y, &[region], tall, None, tol).unwrap()
}

/// Upright through a part `tall`, over `(x, 0)`.
fn rod(m: &mut BRepModel, x: f64, radius: f64, tall: f64) -> SolidId {
    let from = Point3::new(x, 0.0, -1.0);
    let made = TopologyBuilder::new(m).create_cylinder_3d(from, Vector3::Z, radius, tall + 2.0);
    match made.unwrap() {
        GeometryId::Solid(s) => s,
        other => panic!("a rod is a solid, not {other:?}"),
    }
}

/// Of a round of `r`, by the depth `t` from one face, times `long(t)`.
fn slices(r: f64, long: impl Fn(f64) -> f64) -> f64 {
    // Even in the angle, where the ball's circle is smooth.
    let steps = 20_000;
    let da = PI / 2.0 / f64::from(steps);
    (0..steps)
        .map(|i| {
            let a = (f64::from(i) + 0.5) * da;
            let depth = r * (1.0 - a.cos());
            r * (1.0 - a.sin()) * long(depth) * r * a.sin() * da
        })
        .sum()
}

fn rounded(m: &mut BRepModel, s: SolidId, edges: Vec<EdgeId>, r: f64) -> Result<f64, String> {
    let before = volume(m, s);
    let n = edges.len();
    let made = fillet_edges(m, s, edges, options(FilletType::Constant(r), HOLLOW));
    match made {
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

/// A block with a pocket whose corners are bevelled `leg`, and its floor's two long
/// edges.
fn pocket(m: &mut BRepModel, leg: f64) -> (SolidId, Vec<EdgeId>) {
    let part = block(m, [-5.0, -5.0, -4.0], [30.0, 22.0, 10.0]);
    let (x, y) = (20.0, 12.0);
    let hole = prism(
        m,
        0.0,
        8.0,
        &[
            Line(leg, 0.0, x - leg, 0.0),
            Line(x - leg, 0.0, x, leg),
            Line(x, leg, x, y - leg),
            Line(x, y - leg, x - leg, y),
            Line(x - leg, y, leg, y),
            Line(leg, y, 0.0, y - leg),
            Line(0.0, y - leg, 0.0, leg),
            Line(0.0, leg, leg, 0.0),
        ],
    );
    let s = combined(m, part, hole, BooleanOp::Difference);
    let edge = |y: f64| {
        let at = |x: f64| Vector3::new(x, y, 0.0);
        edge_between(m, s, at(leg), at(x - leg))
    };
    let edges = vec![edge(0.0), edge(y)];
    (s, edges)
}

#[test]
fn a_round_runs_on_past_a_bevel_narrower_than_itself() {
    for (r, leg) in [(1.5_f64, 0.4_f64), (2.0, 1.7), (1.0, 0.15), (1.2, 1.9)] {
        let mut m = BRepModel::new();
        let (s, edges) = pocket(&mut m, leg);
        let got = rounded(&mut m, s, edges, r).unwrap();
        let want = 2.0 * slices(r, |t| 20.0 - 2.0 * leg + 2.0 * t.min(leg));
        assert!((got - want).abs() < 1e-6, "{r}, {leg}: {got} for {want}");
    }
}

const WAIST: f64 = 5.0;

/// A plate from `x = -30` to `40` that narrows past `x = 0` to a bridge, with waists
/// rounded into it that start along `x = 0`; or the bridge by itself.
fn waisted(m: &mut BRepModel, low: f64, tall: f64, bridge: bool) -> SolidId {
    let mut outline = vec![
        Arc(WAIST, -15.0, WAIST, PI, PI / 2.0),
        Line(WAIST, -10.0, 40.0, -10.0),
        Line(40.0, -10.0, 40.0, 10.0),
        Line(40.0, 10.0, WAIST, 10.0),
        Arc(WAIST, 15.0, WAIST, -PI / 2.0, -PI),
    ];
    if bridge {
        outline.push(Line(0.0, 15.0, 0.0, -15.0));
    } else {
        outline.extend([
            Line(0.0, 15.0, 0.0, 20.0),
            Line(0.0, 20.0, -30.0, 20.0),
            Line(-30.0, 20.0, -30.0, -20.0),
            Line(-30.0, -20.0, 0.0, -20.0),
            Line(0.0, -20.0, 0.0, -15.0),
        ]);
    }
    prism(m, low, tall, &outline)
}

/// How wide the bridge is `t` past its root.
fn wide(t: f64) -> f64 {
    30.0 - 2.0 * (t * (2.0 * WAIST - t)).sqrt()
}

#[test]
fn a_round_is_cut_back_by_the_waists_at_its_ends() {
    let root = |m: &BRepModel, s, z: f64| {
        let at = |y: f64| Vector3::new(0.0, y, z);
        edge_between(m, s, at(-15.0), at(15.0))
    };
    for r in [1.0_f64, 2.0, 3.5] {
        // The step down from the bridge to the plate.
        let mut m = BRepModel::new();
        let low = waisted(&mut m, 0.0, 5.0, false);
        let high = waisted(&mut m, 5.0, 5.0, true);
        let s = combined(&mut m, low, high, BooleanOp::Union);
        let e = root(&m, s, 10.0);
        let got = rounded(&mut m, s, vec![e], r).unwrap();
        let want = -slices(r, wide);
        assert!((got - want).abs() < 1e-6, "taken, {r}: {got} for {want}");

        // The corner under the bridge, against a lug below the plate.
        let mut m = BRepModel::new();
        let plate = waisted(&mut m, 0.0, 10.0, false);
        let lug = block(&mut m, [-30.0, -20.0, -10.0], [30.0, 40.0, 10.0]);
        let s = combined(&mut m, plate, lug, BooleanOp::Union);
        let e = root(&m, s, 0.0);
        let got = rounded(&mut m, s, vec![e], r).unwrap();
        let want = slices(r, wide);
        assert!((got - want).abs() < 1e-6, "filled, {r}: {got} for {want}");
    }
}

/// The waist's arc leaves the step's end beside the step's edge, in a cusp, so a call
/// that follows smooth chains takes the edge alone, rounded or bevelled.
#[test]
fn a_chain_does_not_turn_back_in_a_cusp() {
    let step = |m: &mut BRepModel| {
        let low = waisted(m, 0.0, 5.0, false);
        let high = waisted(m, 5.0, 5.0, true);
        let s = combined(m, low, high, BooleanOp::Union);
        let at = |y: f64| Vector3::new(0.0, y, 10.0);
        (s, edge_between(m, s, at(-15.0), at(15.0)))
    };
    let r = 2.0;
    let mut m = BRepModel::new();
    let (s, e) = step(&mut m);
    let before = volume(&mut m, s);
    let chained = FilletOptions {
        propagation: PropagationMode::Tangent,
        ..options(FilletType::Constant(r), HOLLOW)
    };
    assert_eq!(fillet_edges(&mut m, s, vec![e], chained).unwrap().len(), 1);
    let got = volume(&mut m, s) - before;
    assert!((got + slices(r, wide)).abs() < 1e-6, "round: {got}");

    let mut m = BRepModel::new();
    let (s, e) = step(&mut m);
    let before = volume(&mut m, s);
    let chained = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(r),
        propagation: ChamferPropagation::Tangent,
        ..Default::default()
    };
    assert_eq!(chamfer_edges(&mut m, s, vec![e], chained).unwrap().len(), 1);
    let steps = 20_000;
    let dt = r / f64::from(steps);
    let depths = (0..steps).map(|i| (f64::from(i) + 0.5) * dt);
    let want: f64 = depths.map(|t| (r - t) * wide(t) * dt).sum();
    let got = volume(&mut m, s) - before;
    assert!((got + want).abs() < 1e-4, "bevel: {got} for {want}");
}

/// How much of a round's section is from `from` to `to` in from one of its faces.
fn strip(r: f64, from: f64, to: f64) -> f64 {
    let under = |u: f64| 0.5 * (u * (r * r - u * u).sqrt() + r * r * (u / r).asin());
    let (far, near) = (r - from.min(r), r - to.min(r));
    r * (far - near) - (under(far) - under(near))
}

#[test]
fn a_round_goes_over_the_mouth_of_a_hole() {
    let long = 40.0;
    // From where to where the hole is, in from the face, and how deep it goes.
    for (r, from, to, deep) in [
        (6.4_f64, 1.8, 9.8, 20.0),
        (6.4, 1.8, 4.0, 20.0),
        (3.0, 0.5, 6.0, 8.0),
        (3.0, 2.5, 6.0, 20.0),
    ] {
        let mut m = BRepModel::new();
        let part = block(&mut m, [0.0; 3], [long, 30.0, 20.0]);
        let hole = block(&mut m, [10.0, from, 20.0 - deep], [8.0, to - from, deep]);
        let s = combined(&mut m, part, hole, BooleanOp::Difference);
        let at = |x: f64| Vector3::new(x, 0.0, 20.0);
        let e = edge_between(&m, s, at(0.0), at(long));
        let got = rounded(&mut m, s, vec![e], r).unwrap();
        let want = 8.0 * strip(r, from, to) - long * strip(r, 0.0, r);
        assert!(
            (got - want).abs() < 1e-8,
            "{r}, {from} to {to}: {got} for {want}"
        );
    }
}

/// A corner between a flat face and a round one, or two round ones, whose ball does not
/// touch where it does between their flats: what it fills is worked out by summing
/// how far the ball is from each side over the angle at its middle.
#[test]
fn a_round_between_a_bore_and_a_flat_key_or_another_bore() {
    // What lies between the corner at `p`, the contacts and the ball at `c`: the
    // polygon through them and the bulges of the two sides, less the ball's sector.
    let fill = |p: [f64; 2],
                c: [f64; 2],
                r: f64,
                sides: [Option<([f64; 2], f64)>; 2],
                n: [[f64; 2]; 2]| {
        let touch = |i: usize| match sides[i] {
            None => [c[0] + n[i][0] * r, c[1] + n[i][1] * r],
            Some((k, radius)) => {
                let d = [c[0] - k[0], c[1] - k[1]];
                let long = d[0].hypot(d[1]);
                [k[0] + d[0] * radius / long, k[1] + d[1] * radius / long]
            }
        };
        let (a, b) = (touch(0), touch(1));
        let area = |q: &[[f64; 2]]| -> f64 {
            let next = q.iter().cycle().skip(1);
            0.5 * q
                .iter()
                .zip(next)
                .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
                .sum::<f64>()
        };
        let turn = |k: [f64; 2], a: [f64; 2], b: [f64; 2]| {
            let (u, v) = ([a[0] - k[0], a[1] - k[1]], [b[0] - k[0], b[1] - k[1]]);
            (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1])
        };
        let mut total = area(&[p, a, c, b]);
        let sense = total.signum();
        for (i, from, to) in [(0, p, a), (1, b, p)] {
            if let Some((k, radius)) = sides[i] {
                let t = turn(k, from, to);
                total += 0.5 * radius * radius * (t - t.sin());
            }
        }
        total * sense - 0.5 * r * r * turn(c, a, b).abs()
    };
    let (bore, tall) = (20.0_f64, 10.0);
    for (half, r) in [(3.0_f64, 1.0_f64), (2.2, 1.45), (3.7, 0.55)] {
        let mut m = BRepModel::new();
        let plate = block(&mut m, [-30.0, -30.0, 0.0], [60.0, 60.0, tall]);
        let hole = rod(&mut m, 0.0, bore, tall);
        let s = combined(&mut m, plate, hole, BooleanOp::Difference);
        let key = block(&mut m, [15.0, -half, 0.0], [6.0, 2.0 * half, tall]);
        let s = combined(&mut m, s, key, BooleanOp::Union);
        let x = (bore * bore - half * half).sqrt();
        let edges = [half, -half]
            .map(|y| edge_between(&m, s, Vector3::new(x, y, 0.0), Vector3::new(x, y, tall)));
        let got = rounded(&mut m, s, edges.to_vec(), r).unwrap();
        let y = half + r;
        let c = [((bore - r) * (bore - r) - y * y).sqrt(), y];
        let sides = [Some(([0.0, 0.0], bore)), None];
        let want = 2.0 * tall * fill([x, half], c, r, sides, [[0.0; 2], [0.0, -1.0]]);
        assert!(
            (got - want).abs() < 1e-7,
            "key {half}, {r}: {got} for {want}"
        );
    }
    // The cusps two bores leave where they run into each other.
    for r in [0.5_f64, 1.0] {
        let (radius, off) = (8.0_f64, 5.0_f64);
        let mut m = BRepModel::new();
        let mut s = block(&mut m, [-20.0, -15.0, 0.0], [40.0, 30.0, tall]);
        for x in [-off, off] {
            let bore = rod(&mut m, x, radius, tall);
            s = combined(&mut m, s, bore, BooleanOp::Difference);
        }
        let y = (radius * radius - off * off).sqrt();
        let e = edge_between(&m, s, Vector3::new(0.0, y, 0.0), Vector3::new(0.0, y, tall));
        let got = -rounded(&mut m, s, vec![e], r).unwrap();
        let c = [0.0, ((radius + r) * (radius + r) - off * off).sqrt()];
        let sides = [Some(([-off, 0.0], radius)), Some(([off, 0.0], radius))];
        let want = tall * fill([0.0, y], c, r, sides, [[0.0; 2]; 2]);
        assert!((got - want).abs() < 1e-7, "bores, {r}: {got} for {want}");
    }
}

/// A peg on the face, where the ball would have to go through it.
#[test]
fn a_round_that_would_undercut_a_peg_is_refused() {
    let mut m = BRepModel::new();
    let part = block(&mut m, [0.0; 3], [40.0, 30.0, 20.0]);
    let peg = block(&mut m, [10.0, 2.0, 20.0], [5.0, 5.0, 5.0]);
    let s = combined(&mut m, part, peg, BooleanOp::Union);
    let at = |x: f64| Vector3::new(x, 0.0, 20.0);
    let e = edge_between(&m, s, at(0.0), at(40.0));
    rounded(&mut m, s, vec![e], 4.0).unwrap_err();
}

/// A wall on a floor, `y` from 0 to 4, whose low end goes back from the edge's as `end`
/// does, and the edge along its foot at `y = 4` from `x = 5` to `15`.
fn wall_on_a_floor(m: &mut BRepModel, end: &[[f64; 2]]) -> (SolidId, EdgeId) {
    let floor = block(m, [-10.0, -5.0, -2.0], [30.0, 25.0, 2.0]);
    let mut corners = vec![[5.0, 0.0], [15.0, 0.0], [15.0, 4.0], [5.0, 4.0]];
    corners.extend(end);
    let next = corners.iter().cycle().skip(1);
    let outline: Vec<Piece> = corners
        .iter()
        .zip(next)
        .map(|(a, b)| Line(a[0], a[1], b[0], b[1]))
        .collect();
    let wall = prism(m, 0.0, 6.0, &outline);
    let s = combined(m, floor, wall, BooleanOp::Union);
    let at = |x: f64| Vector3::new(x, 4.0, 0.0);
    let e = edge_between(m, s, at(5.0), at(15.0));
    (s, e)
}

/// The end of the wall leans back from the edge: the round stops flush with it.
#[test]
fn a_round_ends_flush_with_a_bevel_that_turns_away() {
    let mut m = BRepModel::new();
    let (s, e) = wall_on_a_floor(&mut m, &[[4.6, 3.6], [4.6, 0.4]]);
    let got = rounded(&mut m, s, vec![e], 1.5).unwrap();
    let want = slices(1.5, |t| 10.0 - t);
    assert!((got - want).abs() < 1e-8, "{got} for {want}");
}

/// A lug beside the edge, bevelled where it meets it, is narrower than the round: past
/// it the round would stand in the air, and is refused with the part as it was.
#[test]
fn a_round_that_would_end_in_the_open_is_refused() {
    let lug = [[4.6, 4.4], [3.0, 4.4], [3.0, 0.0]];
    let mut m = BRepModel::new();
    let (s, e) = wall_on_a_floor(&mut m, &lug);
    rounded(&mut m, s, vec![e], 1.5).unwrap_err();

    // One it does not go past holds it.
    let mut m = BRepModel::new();
    let (s, e) = wall_on_a_floor(&mut m, &lug);
    let got = rounded(&mut m, s, vec![e], 0.3).unwrap();
    let want = slices(0.3, |t| 10.0 + t);
    assert!((got - want).abs() < 1e-8, "{got} for {want}");
}

/// A boss over the side of a block: three lines on which an edge turns from concave to
/// convex. Those of each kind come first, then one of the other kind on the same line.
fn overhung(m: &mut BRepModel) -> (SolidId, [Vec<EdgeId>; 2]) {
    let part = block(m, [-10.0, -10.0, 0.0], [20.0, 20.0, 10.0]);
    let boss = block(m, [5.0, -5.0, 10.0], [10.0, 10.0, 5.0]);
    let s = combined(m, part, boss, BooleanOp::Union);
    let p = |x: f64, y: f64| Point3::new(x, y, 10.0);
    let mut edge = |a: Point3, b: Point3| edge_between(m, s, a, b);
    let concave = vec![
        edge(p(5.0, 5.0), p(10.0, 5.0)),
        edge(p(5.0, -5.0), p(10.0, -5.0)),
        edge(p(10.0, -5.0), p(10.0, 5.0)),
    ];
    let convex = vec![
        edge(p(10.0, 5.0), p(15.0, 5.0)),
        edge(p(10.0, -5.0), p(15.0, -5.0)),
        edge(p(10.0, 5.0), p(10.0, 10.0)),
        edge(p(10.0, -5.0), p(10.0, -10.0)),
    ];
    (s, [concave, convex])
}

/// Each ends where its line turns, and the two that meet there lie on opposite sides.
#[test]
fn rounds_end_where_their_line_turns_the_other_way() {
    for kind in 0..2 {
        for r in [0.5, 1.0, 1.9] {
            let mut m = BRepModel::new();
            let (s, edges) = overhung(&mut m);
            let edges = edges[kind].clone();
            let count = edges.len();
            let asked = FilletOptions {
                propagation: PropagationMode::Tangent,
                ..options(FilletType::Constant(r), HOLLOW)
            };
            let made = fillet_edges_reported(&mut m, s, edges, asked);
            let made = made.unwrap_or_else(|e| panic!("{kind} {r}: {e}"));
            assert_eq!(made.built_edges.len(), count);
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{kind} {r}: {c:?}");
            let by = 20.0 * r * r * (1.0 - PI / 4.0);
            let want = if kind == 0 { 4500.0 + by } else { 4500.0 - by };
            let got = volume(&m, s);
            assert!(
                (got - want).abs() < 1e-9 * want,
                "{kind} {r}: {got}, {want}"
            );
        }
    }
}

/// And so do bevels.
#[test]
fn bevels_end_where_their_line_turns_the_other_way() {
    for kind in 0..2 {
        let mut m = BRepModel::new();
        let (s, edges) = overhung(&mut m);
        let asked = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(1.0),
            propagation: ChamferPropagation::None,
            ..Default::default()
        };
        let edges = edges[kind].clone();
        let count = edges.len();
        let made = chamfer_edges(&mut m, s, edges, asked);
        assert_eq!(made.unwrap_or_else(|e| panic!("{kind}: {e}")).len(), count);
        assert!(m.certify_solid(s).is_sound());
        let want = if kind == 0 { 4510.0 } else { 4490.0 };
        let got = volume(&m, s);
        assert!((got - want).abs() < 1e-9 * want, "{kind}: {got}, {want}");
    }
}

/// Two that take some of the same are refused, and the part is as it was.
#[test]
fn rounds_that_take_some_of_the_same_are_refused() {
    let mut m = BRepModel::new();
    let s = block(&mut m, [0.0; 3], [6.0, 2.0, 5.0]);
    let up = |m: &BRepModel, y: f64| {
        edge_between(m, s, Point3::new(6.0, y, 0.0), Point3::new(6.0, y, 5.0))
    };
    let edges = vec![up(&m, 0.0), up(&m, 2.0)];
    let asked = options(FilletType::Constant(1.05), HOLLOW);
    let why = fillet_edges(&mut m, s, edges, asked).unwrap_err();
    assert!(why.to_string().contains("just under"), "{why}");
    assert!((volume(&m, s) - 60.0).abs() < 1e-9);
}

/// The rim of a square pocket with sharp corners: each round goes on past the corner to
/// the plane that halves it, and so do two of the four by themselves. With two sizes
/// they meet where the two rounds cross: at each height the pocket is wider by the one
/// and longer by the other.
#[test]
fn rounds_round_a_sharp_inside_corner_meet_in_the_plane_that_halves_it() {
    let (low, side, deep, tall) = (5.0, 10.0, 4.0, 10.0);
    let made = |m: &mut BRepModel| {
        let part = block(m, [0.0; 3], [20.0, 20.0, tall]);
        let hole = block(m, [low, low, tall - deep], [side, side, deep + 1.0]);
        let s = combined(m, part, hole, BooleanOp::Difference);
        let high = low + side;
        let p = [[low, low], [high, low], [high, high], [low, high]];
        let p = p.map(|[x, y]| Point3::new(x, y, tall));
        let edges: Vec<EdgeId> = (0..4)
            .map(|i| edge_between(m, s, p[i], p[(i + 1) % 4]))
            .collect();
        (s, edges)
    };
    let before = 20.0 * 20.0 * tall - side * side * deep;
    for r in [0.7, 1.5] {
        for count in [2, 4] {
            let mut m = BRepModel::new();
            let (s, edges) = made(&mut m);
            let got = rounded(&mut m, s, edges[..count].to_vec(), r);
            let got = got.unwrap_or_else(|e| panic!("{r} {count}: {e}"));
            // Past each corner, two halves of a square at each height.
            let corners = if count == 4 { 4.0 } else { 1.0 };
            let long = count as f64 * side;
            let slab = r * r * (1.0 - PI / 4.0) * long;
            let ends = corners * r * r * r * (5.0 / 3.0 - PI / 2.0);
            let want = -(slab + ends);
            assert!(
                (got - want).abs() < 1e-9 * before,
                "{r} {count}: {got}, {want}"
            );
        }
    }
    let mut m = BRepModel::new();
    let (s, edges) = made(&mut m);
    let radii = edges.iter().copied().zip([1.0, 1.2, 1.0, 1.2]).collect();
    let asked = options(FilletType::PerEdgeConstant(radii), HOLLOW);
    fillet_edges(&mut m, s, edges, asked).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    // Simpson's rule down the smaller round, at `1 - cos t` under the top.
    let steps = 2000;
    let both = |t: f64| {
        let down = 1.0 - t.cos();
        let wide = |r: f64| r - (r * r - (r - down) * (r - down)).max(0.0).sqrt();
        wide(1.0) * wide(1.2) * t.sin()
    };
    let h = PI / 2.0 / f64::from(steps);
    let corners: f64 = (0..=steps)
        .map(|i| {
            let weight = match i {
                0 => 1.0,
                i if i == steps => 1.0,
                i if i % 2 == 1 => 4.0,
                _ => 2.0,
            };
            weight * both(f64::from(i) * h) * h / 3.0
        })
        .sum();
    let slabs = 2.0 * side * (1.0 - PI / 4.0) * (1.0 + 1.2 * 1.2);
    let (got, want) = (volume(&m, s), before - slabs - 4.0 * corners);
    assert!((got - want).abs() < 1e-7 * before, "{got} for {want}");
}

/// A half disc's upright edge, cut back by one distance along the flat and by another
/// straight across to the round face, whichever of the two is named first.
#[test]
fn a_bevel_of_two_distances_beside_a_round_wall() {
    let (big, tall) = (6.0_f64, 9.0);
    for (on_flat, on_round) in [(1.0, 2.4), (2.6, 0.7), (1.5, 1.5)] {
        for flat_first in [true, false] {
            let mut m = BRepModel::new();
            let half = [Line(-big, 0.0, big, 0.0), Arc(0.0, 0.0, big, 0.0, PI)];
            let s = prism(&mut m, 0.0, tall, &half);
            let at = |z: f64| Vector3::new(big, 0.0, z);
            let e = edge_between(&m, s, at(0.0), at(tall));
            let has = |l| m.loops.get(l).unwrap().edges.contains(&e);
            let beside: Vec<_> = m
                .faces
                .iter()
                .filter(|(_, f)| has(f.outer_loop))
                .map(|(id, f)| (id, f.surface_id))
                .collect();
            let kind = |id| m.surfaces.get(id).unwrap().type_name();
            let is_first = |id| (kind(id) == "Plane") == flat_first;
            let first = beside.iter().find(|(_, surface)| is_first(*surface));
            let first = first.expect("a face on each side").0;
            let (d1, d2) = if flat_first {
                (on_flat, on_round)
            } else {
                (on_round, on_flat)
            };
            let asked = ChamferOptions {
                chamfer_type: ChamferType::TwoDistances(d1, d2),
                symmetric: false,
                first_faces: std::iter::once((e, first)).collect(),
                ..Default::default()
            };
            let before = volume(&m, s);
            let what = format!("{on_flat} {on_round} {flat_first}");
            let made = chamfer_edges(&mut m, s, vec![e], asked);
            assert_eq!(made.unwrap_or_else(|e| panic!("{what}: {e}")).len(), 1);
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{what}: {c:?}");
            // The triangle between the edge and the two contacts, and the round face's
            // bulge past the chord to its own.
            let turn = 2.0 * (on_round / (2.0 * big)).asin();
            let triangle = 0.5 * on_flat * big * turn.sin();
            let bulge = 0.5 * big * big * (turn - turn.sin());
            let got = before - volume(&m, s);
            let want = (triangle + bulge) * tall;
            assert!((got - want).abs() < 1e-6, "{what}: {got} for {want}");
        }
    }
}
