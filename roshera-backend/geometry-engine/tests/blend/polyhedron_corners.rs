// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Every edge of a polyhedron in one fillet, at corners where any number of flat
//! faces meet.
//!
//! What a ball inside a convex solid reaches is the solid moved in by its radius
//! and then swelled by it again. Steiner's formula measures that from the moved-in
//! solid alone: its volume, its area, and its edges times the angles between their
//! faces.

use super::joined_blends::{beyond, blend};
use super::mixed_corner::position;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::{PI, TAU};

/// An outward unit normal and how far along it the face lies.
type Half = (Vector3, f64);

fn half(n: [f64; 3], on: [f64; 3]) -> Half {
    let n = Vector3::new(n[0], n[1], n[2]).normalize().unwrap();
    (n, n.dot(&Vector3::new(on[0], on[1], on[2])))
}

/// Every place three faces meet and nothing is outside of, and the faces on it.
fn corners(halves: &[Half]) -> Vec<(Vector3, Vec<usize>)> {
    let mut out: Vec<(Vector3, Vec<usize>)> = Vec::new();
    let k = halves.len();
    for a in 0..k {
        for b in a + 1..k {
            for c in b + 1..k {
                let [(n, d), (m, e), (l, f)] = [halves[a], halves[b], halves[c]];
                let whole = n.cross(&m).dot(&l);
                if whole.abs() < 1e-9 {
                    continue;
                }
                let p = (m.cross(&l) * d + l.cross(&n) * e + n.cross(&m) * f) * (1.0 / whole);
                let inside = halves.iter().all(|(n, d)| n.dot(&p) <= d + 1e-9);
                if inside && out.iter().all(|(q, _)| (*q - p).magnitude() > 1e-8) {
                    let on = (0..k).filter(|&i| (halves[i].0.dot(&p) - halves[i].1).abs() < 1e-8);
                    out.push((p, on.collect()));
                }
            }
        }
    }
    out
}

/// The volume of the solid within `halves` after a ball of radius `r` has gone
/// round every edge from inside, and the number of balls it leaves a piece of.
fn swelled(halves: &[Half], r: f64) -> (f64, usize) {
    let inner: Vec<Half> = halves.iter().map(|&(n, d)| (n, d - r)).collect();
    let at = corners(&inner);
    let (mut volume, mut area, mut bend) = (0.0, 0.0, 0.0);
    for (f, (n, d)) in inner.iter().enumerate() {
        let on: Vec<Vector3> = at
            .iter()
            .filter(|c| c.1.contains(&f))
            .map(|c| c.0)
            .collect();
        let mid = on.iter().fold(Vector3::ZERO, |s, &p| s + p) * (1.0 / on.len() as f64);
        let x = (on[0] - mid).normalize().unwrap();
        let y = n.cross(&x);
        let turn = |p: &Vector3| (*p - mid).dot(&y).atan2((*p - mid).dot(&x));
        let mut round = on.clone();
        round.sort_by(|p, q| turn(p).total_cmp(&turn(q)));
        let a: f64 = (0..round.len())
            .map(|i| {
                let (p, q) = (round[i] - mid, round[(i + 1) % round.len()] - mid);
                0.5 * p.cross(&q).dot(n)
            })
            .sum();
        area += a;
        volume += a * d / 3.0;
        for (g, (m, _)) in inner.iter().enumerate().skip(f + 1) {
            let both = |c: &&(Vector3, Vec<usize>)| c.1.contains(&f) && c.1.contains(&g);
            let ends: Vec<Vector3> = at.iter().filter(both).map(|c| c.0).collect();
            if let [p, q] = ends[..] {
                bend += (p - q).magnitude() * n.dot(m).clamp(-1.0, 1.0).acos() / 2.0;
            }
        }
    }
    let whole = volume + area * r + bend * r * r + 4.0 / 3.0 * PI * r.powi(3);
    (whole, at.len())
}

/// The solid within `halves`, cut from a block round the origin.
fn solid(m: &mut BRepModel, halves: &[Half]) -> SolidId {
    let GeometryId::Solid(mut s) = TopologyBuilder::new(m)
        .create_box_3d(50.0, 50.0, 50.0)
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    for &(n, d) in halves {
        // More than three of the planes may go through one point.
        let (away, options) = (beyond(m, n * d, n), BooleanOptions::default());
        s = boolean(m, s, away, BooleanOp::Difference, options).unwrap();
    }
    s
}

fn faces(m: &BRepModel, s: SolidId) -> usize {
    let s = m.solids.get(s).unwrap();
    let shells = std::iter::once(s.outer_shell).chain(s.inner_shells.iter().copied());
    shells.map(|k| m.shells.get(k).unwrap().faces.len()).sum()
}

fn edges(m: &BRepModel, s: SolidId) -> Vec<EdgeId> {
    let shell = m.solids.get(s).unwrap().outer_shell;
    edges_of_shell(m, shell)
}

fn edges_of_shell(m: &BRepModel, shell: u32) -> Vec<EdgeId> {
    let faces = &m.shells.get(shell).unwrap().faces;
    let loops = faces
        .iter()
        .flat_map(|&f| m.faces.get(f).unwrap().all_loops());
    let mut out: Vec<EdgeId> = loops
        .flat_map(|l| m.loops.get(l).unwrap().edges.clone())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn volume(m: &mut BRepModel, s: SolidId) -> f64 {
    m.calculate_solid_volume(s).unwrap()
}

/// Rounds every edge and checks the volume, the soundness and how many faces there
/// are: one to each face, to each edge the moved-in solid has, and to each ball.
fn all_round(halves: &[Half], r: f64, balls: usize) {
    let mut m = BRepModel::new();
    let s = solid(&mut m, halves);
    let all = edges(&m, s);
    blend(&mut m, s, all, r, true).unwrap();
    let (want, places) = swelled(halves, r);
    assert_eq!(places, balls);
    let got = volume(&mut m, s);
    assert!((got - want).abs() < 1e-9 * want, "{got}, not {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    // Euler: edges = faces + corners - 2.
    assert_eq!(faces(&m, s), 2 * (halves.len() + balls) - 2);
}

/// `sides` faces up to one point over a foot whose distances from the middle go by
/// `lean`.
fn spire(sides: usize, lean: impl Fn(f64) -> f64) -> Vec<Half> {
    let top = [0.0, 0.0, 12.0];
    let mut out = vec![half([0.0, 0.0, -1.0], [0.0, 0.0, 0.0])];
    out.extend((0..sides).map(|i| {
        let t = TAU * i as f64 / sides as f64;
        half([12.0 * t.cos(), 12.0 * t.sin(), lean(t)], top)
    }));
    out
}

#[test]
fn four_faces_that_all_touch_one_ball() {
    let mut halves = Vec::new();
    for x in [1.0, -1.0] {
        for y in [1.0, -1.0] {
            for z in [1.0, -1.0] {
                halves.push(half([x, y, z], [10.0 * x, 0.0, 0.0]));
            }
        }
    }
    all_round(&halves, 1.7, 6);
}

/// Faces of a roof steeper one way than the other: a ridge between two balls.
#[test]
fn a_ridge_between_two_balls() {
    let roof = |t: f64| if t.sin().abs() > 0.5 { 6.0 } else { 10.0 };
    all_round(&spire(4, roof), 1.4, 4 + 2);
}

/// More faces, no two alike: a tree of ridges between all the balls there can be,
/// two fewer than faces.
#[test]
fn many_faces_and_a_tree_of_ridges() {
    for (sides, r) in [(5, 0.8), (6, 1.1), (7, 0.6)] {
        let uneven = |t: f64| 8.0 + 1.3 * (2.0 * t + 0.4).cos() + 0.7 * (3.0 * t + 1.0).sin();
        all_round(&spire(sides, uneven), r, sides + sides - 2);
    }
}

/// As many faces as one likes on one ball.
#[test]
fn eight_faces_on_one_ball() {
    all_round(&spire(8, |_| 8.0), 0.9, 8 + 1);
}

/// A roof whose ends fall more gently than its sides: at either end of the ridge the
/// ball comes to rest past the end of it.
#[test]
fn a_ball_that_rests_behind_the_corner() {
    let slope = |x: f64, y: f64, fall: f64, on: [f64; 3]| {
        let (sin, cos) = fall.to_radians().sin_cos();
        half([x * sin, y * sin, cos], on)
    };
    let halves = [
        half([0.0, 0.0, -1.0], [0.0; 3]),
        slope(0.0, 1.0, 50.0, [0.0, 0.0, 6.0]),
        slope(0.0, -1.0, 50.0, [0.0, 0.0, 6.0]),
        slope(1.0, 0.0, 20.0, [4.0, 0.0, 6.0]),
        slope(-1.0, 0.0, 20.0, [-4.0, 0.0, 6.0]),
    ];
    all_round(&halves, 0.5, 6);
}

/// A hole in one of four faces near their point, off every edge: the edges alone would
/// clear it, the corner they meet in would not.
#[test]
fn a_hole_under_a_corner_of_four_faces() {
    let halves = spire(4, |_| 8.0);
    let mut m = BRepModel::new();
    let s = solid(&mut m, &halves);
    let (n, d) = halves[1];
    // Down the middle of the face from the point.
    let top = Vector3::new(0.0, 0.0, 12.0);
    let down = (n * n.z - Vector3::Z).normalize().unwrap();
    let on = top + down * 1.4;
    assert!((on.dot(&n) - d).abs() < 1e-9);
    let from = on - n * 1.0;
    let from = Point3::new(from.x, from.y, from.z);
    let GeometryId::Solid(tool) = TopologyBuilder::new(&mut m)
        .create_cylinder_3d(from, n, 0.2, 3.0)
        .unwrap()
    else {
        panic!("a cylinder is a solid")
    };
    let options = BooleanOptions::default();
    let s = boolean(&mut m, s, tool, BooleanOp::Difference, options).unwrap();
    let before = volume(&mut m, s);
    let ridges: Vec<EdgeId> = edges(&m, s)
        .into_iter()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            let ends = [e.start_vertex, e.end_vertex].map(|v| position(&m, v));
            ends.iter().any(|p| (*p - top).magnitude() < 1e-6)
        })
        .collect();
    assert_eq!(ridges.len(), 4);
    let why = blend(&mut m, s, ridges, 1.5, true).unwrap_err().to_string();
    assert!(why.contains("the corner would run over a hole"), "{why}");
    assert_eq!(volume(&mut m, s), before);
}

/// The same corners in a hollow, the ball outside the material: what it leaves is
/// the block less the rounded solid.
#[test]
fn the_corners_of_a_hollow() {
    let roof = |t: f64| if t.sin().abs() > 0.5 { 6.0 } else { 10.0 };
    let halves = spire(4, roof);
    let mut m = BRepModel::new();
    let core = solid(&mut m, &halves);
    let GeometryId::Solid(block) = TopologyBuilder::new(&mut m)
        .create_box_3d(60.0, 60.0, 60.0)
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    let options = BooleanOptions::default();
    let s = boolean_operation(&mut m, block, core, BooleanOp::Difference, options).unwrap();
    let inner = m.solids.get(s).unwrap().inner_shells.clone();
    assert_eq!(inner.len(), 1);
    assert!(m.certify_solid(s).is_sound());
    let all = edges_of_shell(&m, inner[0]);
    blend(&mut m, s, all, 1.4, true).unwrap();
    let want = 60f64.powi(3) - swelled(&halves, 1.4).0;
    let got = volume(&mut m, s);
    assert!((got - want).abs() < 1e-9 * want, "{got}, not {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    // All of it is the hollow's.
    let outer = m.solids.get(s).unwrap().outer_shell;
    assert_eq!(m.shells.get(outer).unwrap().faces.len(), 6);
}

/// One edge of a hollow alone, rounded or bevelled: it ends on the hollow's faces.
#[test]
fn one_edge_of_a_hollow() {
    for round in [true, false] {
        let mut m = BRepModel::new();
        let mut block = |side: f64| {
            let made = TopologyBuilder::new(&mut m).create_box_3d(side, side, side);
            let GeometryId::Solid(s) = made.unwrap() else {
                panic!("a box is a solid")
            };
            s
        };
        let (outer, core) = (block(20.0), block(8.0));
        let options = BooleanOptions::default();
        let s = boolean_operation(&mut m, outer, core, BooleanOp::Difference, options).unwrap();
        let inner = m.solids.get(s).unwrap().inner_shells.clone();
        let one = edges_of_shell(&m, inner[0])[0];
        blend(&mut m, s, vec![one], 1.0, round).unwrap();
        let section = if round { 1.0 - PI / 4.0 } else { 0.5 };
        let want = 8000.0 - 512.0 + 8.0 * section;
        let got = volume(&mut m, s);
        assert!(
            (got - want).abs() < 1e-9 * want,
            "{round}: {got}, not {want}"
        );
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{round}: {c:?}");
        assert_eq!(m.shells.get(inner[0]).unwrap().faces.len(), 7);
    }
}

/// A radius the edges have no room for is refused with the size that fits, which
/// does; and a fillet from before such corners were made is refused as it was.
#[test]
fn what_does_not_fit_and_what_is_older() {
    let halves = spire(4, |_| 8.0);
    let mut m = BRepModel::new();
    let s = solid(&mut m, &halves);
    let before = volume(&mut m, s);
    let all = edges(&m, s);
    let why = blend(&mut m, s, all.clone(), 5.0, true).unwrap_err();
    let why = why.to_string();
    let fits = why.split("just under ").nth(1).expect(&why);
    let end = fits.find(|c: char| c != '.' && !c.is_ascii_digit());
    let fits: f64 = fits[..end.unwrap_or(fits.len())]
        .trim_end_matches('.')
        .parse()
        .unwrap();
    assert!(fits < 5.0, "{why}");
    assert_eq!(volume(&mut m, s), before);
    let older = FilletOptions {
        fillet_type: FilletType::Constant(1.0),
        mixed_corner: MixedCornerShape::Refuse,
        ..Default::default()
    };
    assert!(fillet_edges(&mut m, s, all.clone(), older).is_err());
    assert_eq!(volume(&mut m, s), before);
    let r = 0.999 * fits;
    blend(&mut m, s, all, r, true).unwrap();
    let want = swelled(&halves, r).0;
    let got = volume(&mut m, s);
    assert!((got - want).abs() < 1e-9 * want, "{got}, not {want}");
}
