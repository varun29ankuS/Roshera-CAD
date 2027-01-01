// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Every edge of a prism with round walls rounded in one call, and corners whose
//! upright edge has a radius of its own: the uprights go first and the rims run on
//! round them.
//!
//! Rounding every edge of a convex solid leaves all the places a ball inside it
//! reaches: the solid shrunk by the radius and grown again. For a prism on a
//! region of area `A` and outline `P`, `h` high, Steiner's formula gives that as
//! `A h + (2 A + P h) r + pi (h + P / 2) r^2 + 4/3 pi r^3`, all of the shrunk one.

use super::changing_round::volume;
use super::joined_blends::{blend, level, outline, prism, round_section, Outline, HEIGHT};
use super::mixed_corner::{assert_smooth, boxed, edges_of, fillet, options, position, HOLLOW};
use super::swallowed_corners::lean;
use geometry_engine::math::Vector3;
use geometry_engine::operations::fillet::{fillet_edges, fillet_edges_reported, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::PI;

fn grown(area: f64, around: f64, h: f64, r: f64) -> f64 {
    area * h
        + (2.0 * area + around * h) * r
        + PI * (h + around / 2.0) * r * r
        + 4.0 / 3.0 * PI * r.powi(3)
}

/// The part of a disc of radius `r` beyond a chord `d` from its middle: area,
/// arc, chord.
fn segment(r: f64, d: f64) -> [f64; 3] {
    let half = (d / r).acos();
    [
        r * r * (half - half.sin() * half.cos()),
        2.0 * r * half,
        2.0 * r * half.sin(),
    ]
}

const R: f64 = 6.0;

/// Half a disc; and two arcs that meet at two sharp edges, `d` either side.
fn half_disc() -> Outline {
    Outline {
        edges: vec![
            ProfileEdge::Line {
                start: [-R, 0.0],
                end: [R, 0.0],
            },
            ProfileEdge::Arc {
                center: [0.0; 2],
                radius: R,
                start_angle: 0.0,
                end_angle: PI,
                ccw: true,
            },
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.5 * PI * R * R,
    }
}

fn lens(d: f64) -> Outline {
    let half = (d / R).acos();
    let arc = |x: f64, at: f64| ProfileEdge::Arc {
        center: [x, 0.0],
        radius: R,
        start_angle: at - half,
        end_angle: at + half,
        ccw: true,
    };
    Outline {
        edges: vec![arc(-d, 0.0), arc(d, PI)],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 2.0 * segment(R, d)[0],
    }
}

fn all(m: &BRepModel, s: SolidId) -> Vec<EdgeId> {
    let mut edges: Vec<EdgeId> = edges_of(m, s).into_keys().collect();
    edges.sort_unstable();
    edges
}

fn upright(m: &BRepModel, e: EdgeId) -> bool {
    let e = m.edges.get(e).unwrap();
    let [a, b] = [e.start_vertex, e.end_vertex].map(|v| position(m, v));
    (a.z - b.z).abs() > 1.0
}

fn assert_volume(m: &BRepModel, s: SolidId, want: f64, what: &str) {
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-7 * want,
        "{what}: {got}, not {want}"
    );
}

#[test]
fn every_edge_of_a_prism_with_round_walls() {
    for r in [0.8, 2.0] {
        let [a, arc, chord] = segment(R - r, r);
        let [b, side, _] = segment(R - r, 1.5);
        for (shape, area, around, what) in [
            (half_disc(), a, arc + chord, "half a disc"),
            (lens(1.5), 2.0 * b, 2.0 * side, "a lens"),
        ] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &shape, None);
            let edges = all(&m, s);
            assert_eq!(edges.len(), 6);
            let one = options(FilletType::Constant(r), HOLLOW);
            let report = fillet_edges_reported(&mut m, s, edges.clone(), one).unwrap();
            let what = format!("{what}, {r}");
            assert_eq!(
                report.built_edges, edges,
                "{what}: the caller's edges and no others"
            );
            assert_eq!(
                report.faces.len(),
                10,
                "{what}: six rounds and four corners"
            );
            assert_volume(&m, s, grown(area, around, HEIGHT - 2.0 * r, r), &what);
            assert_smooth(&mut m, s, &|_| false, &what);
        }
    }
}

/// The two sharp edges alone: each end cuts across a face of two edges.
#[test]
fn the_tips_of_a_lens_alone() {
    let r = 0.9;
    let mut m = BRepModel::new();
    let s = prism(&mut m, &lens(1.5), None);
    let edges = all(&m, s).into_iter().filter(|&e| upright(&m, e)).collect();
    fillet(&mut m, s, edges, FilletType::Constant(r), HOLLOW).unwrap();
    let [a, side, _] = segment(R - r, 1.5);
    let want = (2.0 * a + 2.0 * side * r + PI * r * r) * HEIGHT;
    assert_volume(&m, s, want, "the tips");
    assert!(m.certify_solid(s).is_sound());
}

/// The uprights of a block with one radius, the edges on top with another: larger,
/// smaller, all in one call.
#[test]
fn uprights_with_a_radius_of_their_own() {
    let square = [[0.0, 0.0], [14.0, 0.0], [14.0, 11.0], [0.0, 11.0]];
    for (corner, rim) in [(2.5, 1.2), (0.6, 1.4)] {
        let what = format!("corners {corner}, rims {rim}");
        let mut m = BRepModel::new();
        let s = boxed(&mut m, [0.0; 3], [14.0, 11.0, HEIGHT]);
        let mut edges: Vec<EdgeId> = level(&m, s, HEIGHT, &|_| true);
        let radii = edges.iter().map(|&e| (e, rim));
        let mut radii: std::collections::HashMap<EdgeId, f64> = radii.collect();
        for e in all(&m, s).into_iter().filter(|&e| upright(&m, e)) {
            edges.push(e);
            radii.insert(e, corner);
        }
        assert_eq!(edges.len(), 8);
        let mut other = radii.clone();
        fillet(
            &mut m,
            s,
            edges.clone(),
            FilletType::PerEdgeConstant(radii),
            HOLLOW,
        )
        .unwrap_or_else(|e| panic!("{what}: {e}"));
        let shape = outline(&square, &[corner; 4]);
        let (a, x) = round_section(rim);
        let straights: f64 = shape.straights.iter().sum();
        let taken = if rim < corner {
            a * straights + 2.0 * PI * (corner * a - x)
        } else {
            super::swallowed_corners::taken(&shape, &square, &[corner; 4], rim)
        };
        assert_volume(&m, s, shape.area * HEIGHT - taken, &what);
        let rest = |p: Vector3| p.z < HEIGHT - rim - 1e-9;
        assert_smooth(&mut m, s, &rest, &what);

        // Another size on one rim: round a larger upright the ball changes on its
        // way, round a smaller one it has no way.
        let mut m = BRepModel::new();
        let s = boxed(&mut m, [0.0; 3], [14.0, 11.0, HEIGHT]);
        let before = volume(&m, s);
        other.insert(edges[0], 1.1 * rim);
        let kind = FilletType::PerEdgeConstant(other);
        let made = fillet_edges(&mut m, s, edges, options(kind, HOLLOW));
        assert_eq!(made.is_ok(), rim < corner, "{what}");
        if made.is_ok() {
            assert_smooth(&mut m, s, &rest, &what);
        } else {
            assert_eq!(volume(&m, s), before);
        }
    }
}

/// The rims of a box with leaning walls round a corner rounded before: that round is
/// a straight one between two caps it does not meet square, and the ball touches the
/// walls past the ends of its edge. How much they take is measured in `leaning_rims`.
#[test]
fn the_rim_over_a_round_that_leans() {
    let mut m = BRepModel::new();
    let mut s = boxed(&mut m, [-10.0, -9.0, 0.0], [10.0, 9.0, 8.0]);
    s = lean(&mut m, s, 0, 1.0);
    s = lean(&mut m, s, 1, 1.0);
    let corner = |p: Vector3| p.x > 8.0 && p.y > 7.0;
    let picks: Vec<EdgeId> = all(&m, s)
        .into_iter()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            corner(position(&m, e.start_vertex)) && corner(position(&m, e.end_vertex))
        })
        .collect();
    assert_eq!(picks.len(), 1);
    fillet_edges(&mut m, s, picks, options(FilletType::Constant(2.0), HOLLOW)).unwrap();
    let before = volume(&m, s);
    let run = level(&m, s, 8.0, &|p| p.x > 9.1 || p.y > 8.1 || corner(p));
    assert_eq!(run.len(), 3, "two walls and the round between them");
    let made = blend(&mut m, s, vec![run[0]], 1.0, true).unwrap();
    assert_eq!(made.len(), 3);
    assert!(volume(&m, s) < before);
    let rest = |p: Vector3| p.z < 7.0 || p.x.min(p.y) < -7.0;
    assert_smooth(&mut m, s, &rest, "over the leaning round");
}
