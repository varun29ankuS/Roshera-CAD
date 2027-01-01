// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rounds along a loop whose corners are rounded no wider than the ball.
//!
//! The ball rolls along each wall and stops where it touches the next; between
//! the two rounds the corner is the family of quarter ellipses about that resting
//! place. The volumes are closed forms: at the turn `f` of the ball's section
//! (0 on the wall, a quarter turn on the level face) the solid's section is the
//! polygon of the resting places, a strip `r cos f` wide along each side of it,
//! and at each corner the region between the resting place and the round wall,
//! drawn smaller by `cos f`.

use super::changing_round::volume;
use super::coaxial_rims::largest_named;
use super::joined_blends::{
    blend, cut_by_plane, level, outline, prism, round_section, Outline, HEIGHT,
};
use super::mixed_corner::{assert_smooth, boxed, edges_of, options, position, HOLLOW};
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::raycast::raycast_all;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

/// What the loop round `shape`, a convex outline all of whose corners a ball of
/// `r` is too big for, takes of what is inside it.
pub(super) fn taken(shape: &Outline, points: &[[f64; 2]], radii: &[f64], r: f64) -> f64 {
    let n = points.len();
    let mut inner = Vec::new();
    let mut corners = 0.0;
    for i in 0..n {
        let to = |j: usize| {
            let d = [points[j][0] - points[i][0], points[j][1] - points[i][1]];
            let l = d[0].hypot(d[1]);
            [d[0] / l, d[1] / l]
        };
        let (a, b) = (to((i + n - 1) % n), to((i + 1) % n));
        // The angle of the corner, and how far from it the arc and the ball's
        // resting place touch the walls.
        let angle = (a[0] * b[1] - a[1] * b[0])
            .abs()
            .atan2(a[0] * b[0] + a[1] * b[1]);
        let cot = 1.0 / (angle / 2.0).tan();
        let rho = radii[i];
        let turn = std::f64::consts::PI - angle;
        // From the sharp corner: the square to the resting place's contacts, less
        // what is beyond the arc, less the strips' ends.
        let beyond = rho * rho * (cot - turn / 2.0);
        let ends = r * (r - rho) * cot;
        corners += r * r * cot - beyond - ends;
        let half = [a[0] + b[0], a[1] + b[1]];
        let l = half[0].hypot(half[1]);
        let d = r / (angle / 2.0).sin();
        inner.push([
            points[i][0] + half[0] / l * d,
            points[i][1] + half[1] / l * d,
        ]);
    }
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let area: f64 = (0..n)
        .map(|i| 0.5 * cross(inner[i], inner[(i + 1) % n]))
        .sum();
    let mut kept = r * area + 2.0 / 3.0 * r * corners;
    for i in 0..n {
        let j = (i + 1) % n;
        let a = (inner[j][0] - inner[i][0]).hypot(inner[j][1] - inner[i][1]);
        kept += r * r * FRAC_PI_4 * a + r * r * (shape.straights[i] - a) / 3.0;
    }
    shape.area * r - kept
}

const FIVE: [[f64; 2]; 5] = [
    [0.0, 0.0],
    [16.0, 1.0],
    [19.0, 11.0],
    [9.0, 17.0],
    [-2.0, 10.0],
];

fn assert_volume(m: &BRepModel, s: SolidId, want: f64, what: &str) {
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-7 * want,
        "{what}: {got}, not {want}"
    );
}

fn smooth_near(m: &mut BRepModel, s: SolidId, z: f64, r: f64, what: &str) {
    let rest = |p: Vector3| (p.z - z).abs() > r + 1e-9 || (p.z - (HEIGHT - z)).abs() < 1e-9;
    assert_smooth(m, s, &rest, what);
}

/// The top loop of a prism whose corners are all tighter than the ball, or as
/// round as it: from one edge and from all.
#[test]
fn the_top_loop_past_tight_corners() {
    let radii = [
        ([0.4, 0.7, 0.5, 1.1, 0.9], 1.5),
        ([1.5; 5], 1.5),
        ([1.5, 0.2, 1.5, 1.4999, 0.9], 1.5),
    ];
    for (k, (radii, r)) in radii.into_iter().enumerate() {
        for all in [false, true] {
            let shape = outline(&FIVE, &radii);
            let mut m = BRepModel::new();
            let s = prism(&mut m, &shape, None);
            let mut picks = level(&m, s, HEIGHT, &|_| true);
            if !all {
                picks.truncate(1);
            }
            let what = format!("corners {k}, all {all}");
            let made = blend(&mut m, s, picks, r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(made.len(), 10, "{what}: a face an edge");
            let want = shape.area * HEIGHT - taken(&shape, &FIVE, &radii, r);
            assert_volume(&m, s, want, &what);
            smooth_near(&mut m, s, HEIGHT, r, &what);
            let top = level(&m, s, HEIGHT, &|_| true);
            assert_eq!(
                top.len(),
                5,
                "{what}: the level face ends in points at the corners"
            );
        }
    }
}

/// The foot of a pocket: the same with the solid outside.
#[test]
fn the_foot_of_a_tight_pocket() {
    let plate = [[-10.0, -10.0], [30.0, -10.0], [30.0, 30.0], [-10.0, 30.0]];
    let floor = [-10.0, -10.0, -4.0];
    for r in [1.2, 0.9] {
        let radii = [0.4, 0.7, 0.5, 0.9, 0.6];
        let shape = outline(&FIVE, &radii);
        let mut m = BRepModel::new();
        let walls = prism(&mut m, &outline(&plate, &[0.0; 4]), Some(&shape));
        let under = boxed(&mut m, floor, [30.0, 30.0, 0.0]);
        let union = BooleanOptions::default();
        let s = boolean_operation(&mut m, walls, under, BooleanOp::Union, union).unwrap();
        let before = volume(&m, s);
        let inside = |p: Vector3| p.x > -9.0 && p.x < 29.0 && p.y > -9.0 && p.y < 29.0;
        let picks = level(&m, s, 0.0, &inside);
        assert_eq!(picks.len(), 10);
        blend(&mut m, s, vec![picks[0]], r, true).unwrap();
        assert_volume(&m, s, before + taken(&shape, &FIVE, &radii, r), "a pocket");
        smooth_near(&mut m, s, 0.0, r, "a pocket");
    }
}

/// A bar from height 0 to `high` whose walls lean out by `lean` a unit of height
/// and whose corners are cones, `rho` round at the foot.
fn drafted(m: &mut BRepModel, [a, b]: [f64; 2], rho: f64, lean: f64, high: f64) -> SolidId {
    let wide = 5.0;
    let slab = |m: &mut BRepModel, along: Vector3, across: Vector3, long: f64, broad: f64| {
        let from = along * rho - across * wide;
        let to = along * (long - rho) + across * (broad + wide) + Vector3::Z * high;
        let s = boxed(m, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        let out = |way: f64| (across * way - Vector3::Z * lean).normalize().unwrap();
        let s = cut_by_plane(m, s, Vector3::ZERO, out(-1.0));
        cut_by_plane(m, s, across * broad, out(1.0))
    };
    let mut s = slab(m, Vector3::X, Vector3::Y, a, b);
    let mut others = vec![slab(m, Vector3::Y, Vector3::X, b, a)];
    for [x, y] in [
        [rho, rho],
        [a - rho, rho],
        [a - rho, b - rho],
        [rho, b - rho],
    ] {
        let at = Point3::new(x, y, 0.0);
        let cone =
            TopologyBuilder::new(m).create_cone_3d(at, Vector3::Z, rho, rho + lean * high, high);
        let Ok(GeometryId::Solid(cone)) = cone else {
            panic!("a cone");
        };
        others.push(cone);
    }
    for other in others {
        let o = BooleanOptions::default();
        s = boolean_general::boolean(m, s, other, BooleanOp::Union, o).unwrap();
    }
    s
}

/// Between drafted walls the corners are cones: tighter than the ball on the level
/// face and where it rests, whichever way the walls lean, outside and in.
#[test]
fn the_loops_of_drafted_walls_past_tight_corners() {
    let (size, r) = ([14.0, 11.0], 1.3);
    for (pocket, rho, lean) in [
        (false, 1.2, -0.1),
        (false, 0.2, 0.1),
        (true, 0.5, 0.1),
        (true, 1.2, -0.1),
    ] {
        let what = format!("pocket {pocket}, {rho} at the foot, leaning {lean}");
        let mut m = BRepModel::new();
        let mut s = drafted(&mut m, size, rho, lean, HEIGHT);
        let mut z = HEIGHT;
        if pocket {
            z = 0.0;
            let block = boxed(&mut m, [-8.0, -8.0, -4.0], [22.0, 19.0, HEIGHT]);
            let o = BooleanOptions::default();
            s = boolean_general::boolean(&mut m, block, s, BooleanOp::Difference, o).unwrap();
        }
        let before = volume(&m, s);
        let inside = |p: Vector3| p.x > -4.0 && p.x < 18.0 && p.y > -4.0 && p.y < 15.0;
        let picks = level(&m, s, z, &inside);
        assert_eq!(picks.len(), 8, "{what}");
        let made =
            blend(&mut m, s, vec![picks[0]], r, true).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(made.len(), 8, "{what}: a face an edge");
        let rest = |p: Vector3| {
            (p.z - z).abs() > r + 1e-9 || (p.z - (HEIGHT - z)).abs() < 1e-9 || pocket && !inside(p)
        };
        assert_smooth(&mut m, s, &rest, &what);
        // Along the walls the section is the same all the way; the corners take
        // less of it than their length on the level face.
        let slant = if pocket { -lean } else { lean };
        let turn = FRAC_PI_2 + slant.atan();
        let across = r * r * ((turn / 2.0).tan() - turn / 2.0);
        let there = rho + lean * z;
        let round = 2.0 * (size[0] + size[1]) + 8.0 * (lean * z - there) + TAU * there;
        let moved = (volume(&m, s) - before) * if pocket { 1.0 } else { -1.0 };
        assert!(
            moved > 0.8 * across * round && moved < across * round,
            "{what}: {moved} of {}",
            across * round
        );
    }
}

/// Tight corners among others the ball follows, and a run past a single one.
#[test]
fn tight_corners_among_others() {
    let square = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
    let r = 1.4;
    // What one tight corner of 0.5 takes past its straights.
    let tight = outline(&square, &[0.5; 4]);
    let (a, x) = round_section(r);
    let straights: f64 = tight.straights.iter().sum();
    let one = (taken(&tight, &square, &[0.5; 4], r) - a * straights) / 4.0;

    let shape = outline(&square, &[6.0, 0.5, 0.5, 6.0]);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let picks = level(&m, s, HEIGHT, &|p| p.y < 1e-9);
    blend(&mut m, s, picks, r, true).unwrap();
    let round = 2.0 * std::f64::consts::FRAC_PI_2 * (6.0 * a - x);
    let straights: f64 = shape.straights.iter().sum();
    let want = shape.area * HEIGHT - a * straights - round - 2.0 * one;
    assert_volume(&m, s, want, "two of each");
    smooth_near(&mut m, s, HEIGHT, r, "two of each");

    // Between two sharp corners.
    let shape = outline(&square, &[0.0, 0.5, 0.0, 0.0]);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let picks = level(&m, s, HEIGHT, &|p| p.y < 1e-9);
    blend(&mut m, s, picks, r, true).unwrap();
    let want = shape.area * HEIGHT - a * 2.0 * 19.5 - one;
    assert_volume(&m, s, want, "a run past one");
    assert!(m.certify_solid(s).is_sound());
}

/// The walls lean: the corners rounded first and the rims to the same radius in
/// the next call are the three edges of each corner rounded in one.
#[test]
fn the_rims_of_a_leaning_box_at_the_corners_radius() {
    let r = 1.3;
    let leaning = |m: &mut BRepModel| {
        let mut s = boxed(m, [-10.0, -9.0, 0.0], [10.0, 9.0, 8.0]);
        for (axis, side) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
            s = lean(m, s, axis, side);
        }
        s
    };
    let upright = |m: &BRepModel, e: EdgeId| {
        let e = m.edges.get(e).unwrap();
        let (a, b) = (position(m, e.start_vertex), position(m, e.end_vertex));
        (a.z - b.z).abs() > 1.0
    };
    let mut one = BRepModel::new();
    let s1 = leaning(&mut one);
    let mut picks: Vec<EdgeId> = edges_of(&one, s1).into_keys().collect();
    picks.sort_unstable();
    picks.retain(|&e| {
        upright(&one, e) || position(&one, one.edges.get(e).unwrap().start_vertex).z > 1.0
    });
    assert_eq!(picks.len(), 8);
    let kind = || FilletType::Constant(r);
    fillet_edges(&mut one, s1, picks, options(kind(), HOLLOW)).unwrap();

    let mut two = BRepModel::new();
    let s2 = leaning(&mut two);
    let mut picks: Vec<EdgeId> = edges_of(&two, s2).into_keys().collect();
    picks.sort_unstable();
    picks.retain(|&e| upright(&two, e));
    fillet_edges(&mut two, s2, picks, options(kind(), HOLLOW)).unwrap();
    let top = level(&two, s2, 8.0, &|_| true);
    assert_eq!(top.len(), 8);
    blend(&mut two, s2, vec![top[0]], r, true).unwrap();
    assert_volume(&two, s2, volume(&one, s1), "in two calls");
    assert!(two.certify_solid(s2).is_sound());
}

/// Cuts a box so that its wall on `side` of `axis` leans in by one in ten.
pub(super) fn lean(m: &mut BRepModel, s: SolidId, axis: usize, side: f64) -> SolidId {
    let (out, reach) = if axis == 0 {
        (Vector3::X * side, 10.0)
    } else {
        (Vector3::Y * side, 9.0)
    };
    cut_by_plane(
        m,
        s,
        out * reach,
        (out + Vector3::Z * 0.1).normalize().unwrap(),
    )
}

/// A ray straight down beside the point where a corner's piece reaches the level
/// face meets the piece, however near that point it comes.
#[test]
fn rays_down_a_corner_meet_it() {
    let r = 1.5;
    let radii = [0.4, 0.7, 1.4, 1.1, 0.9];
    let shape = outline(&FIVE, &radii);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let edge = level(&m, s, HEIGHT, &|_| true)[0];
    blend(&mut m, s, vec![edge], r, true).unwrap();
    let mut points: Vec<Vector3> = Vec::new();
    for e in level(&m, s, HEIGHT, &|_| true) {
        let e = m.edges.get(e).unwrap();
        for v in [e.start_vertex, e.end_vertex] {
            let p = position(&m, v);
            if points.iter().all(|q| q.distance(&p) > 1e-9) {
                points.push(p);
            }
        }
    }
    assert_eq!(points.len(), 5);
    let mut missed = Vec::new();
    for (k, &top) in points.iter().enumerate() {
        for ring in 1..=8 {
            for i in 0..60 {
                let (sin, cos) = (TAU * (i as f64 + 0.37) / 60.0).sin_cos();
                let off = 0.02 * ring as f64;
                let from = top + Vector3::new(off * cos, off * sin, 1.0);
                let hits = raycast_all(&m, s, from, -Vector3::Z).unwrap();
                // No further down than the ball's own section at that distance.
                let deep = r - (r * r - off * off).sqrt();
                if !hits
                    .first()
                    .is_some_and(|h| h.distance <= 1.0 + deep + 1e-9)
                {
                    missed.push((k, ring, i));
                }
            }
        }
    }
    assert!(missed.is_empty(), "{} missed: {missed:?}", missed.len());
}

/// The refusal names a size that fits, and that fits.
#[test]
fn what_a_tight_corner_has_no_room_for() {
    let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    let radii = [0.5; 4];
    let shape = outline(&square, &radii);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let before = volume(&m, s);
    let top = level(&m, s, HEIGHT, &|_| true);
    let why = blend(&mut m, s, top.clone(), 5.2, true)
        .unwrap_err()
        .to_string();
    assert!(why.contains("that fits is just under"), "{why}");
    assert_eq!(volume(&m, s), before);
    blend(&mut m, s, top, 4.9, true).unwrap();
    assert_volume(&m, s, before - taken(&shape, &square, &radii, 4.9), "4.9");

    // A short side between two flat corners, that the plate is far wider than.
    let cut = [
        [0.0, 0.0],
        [20.0, 0.0],
        [20.0, 20.0],
        [2.0, 20.0],
        [0.0, 18.0],
    ];
    let radii = [0.2; 5];
    let shape = outline(&cut, &radii);
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let before = volume(&m, s);
    let top = level(&m, s, HEIGHT, &|_| true);
    let why = blend(&mut m, s, top.clone(), 3.6, true)
        .unwrap_err()
        .to_string();
    assert!(why.contains("the blends at the ends of edge"), "{why}");
    let most = 2f64.sqrt() / (PI / 8.0).tan();
    assert!((largest_named(&why) - most).abs() < 1e-3, "{most}: {why}");
    assert_eq!(volume(&m, s), before);
    blend(&mut m, s, top, 3.3, true).unwrap();
    assert_volume(&m, s, before - taken(&shape, &cut, &radii, 3.3), "3.3");

    // A small hole where the piece would come down.
    let mut m = BRepModel::new();
    let hole = outline(&[[0.6, 0.6], [0.9, 0.6], [0.9, 0.9], [0.6, 0.9]], &[0.0; 4]);
    let s = prism(&mut m, &shape, Some(&hole));
    let before = volume(&m, s);
    let edge = level(&m, s, HEIGHT, &|p| p.y < 1e-9);
    assert!(blend(&mut m, s, edge, 2.0, true).is_err());
    assert_eq!(volume(&m, s), before);
}
