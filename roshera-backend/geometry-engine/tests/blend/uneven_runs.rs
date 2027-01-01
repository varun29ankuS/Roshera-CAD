// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Bevels with two distances along edges that run on into one another: the side
//! named at one edge holds all the way round, a run is made whole or not at all,
//! and none starts further in than the edge bends.
//!
//! A bevel `a` in on the top and `b` down a straight wall takes the triangle
//! `a b / 2`, whose middle is `a / 3` in from the wall: round a corner of radius
//! `R` turning by `f` it takes `f (a b / 2) (R - a / 3)` where the solid is inside
//! the corner and `f (a b / 2) (R + a / 3)` where it is outside. Round a closed
//! curve of length `L` that turns once it takes `L a b / 2 - pi a^2 b / 3`.

use super::changing_round::volume;
use super::joined_blends::{cut_by_plane, level, outline, prism, Outline, HEIGHT};
use super::mixed_corner::edges_of;
use geometry_engine::math::Vector3;
use geometry_engine::operations::chamfer::{
    chamfer_edges, ChamferOptions, ChamferType, PropagationMode,
};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

fn bevel(
    m: &mut BRepModel,
    s: SolidId,
    edge: EdgeId,
    sizes: [f64; 2],
    first: Option<FaceId>,
) -> OperationResult<Vec<FaceId>> {
    let o = ChamferOptions {
        chamfer_type: ChamferType::TwoDistances(sizes[0], sizes[1]),
        distance1: sizes[0],
        distance2: sizes[1],
        symmetric: false,
        propagation: PropagationMode::Tangent,
        first_faces: first
            .map(|f| (edge, f))
            .into_iter()
            .collect::<HashMap<_, _>>(),
        ..Default::default()
    };
    chamfer_edges(m, s, vec![edge], o)
}

/// The two faces of `edge`, the one all of whose edges are at the top first.
fn top_and_wall(m: &BRepModel, s: SolidId, edge: EdgeId) -> [FaceId; 2] {
    let all = edges_of(m, s);
    let top = level(m, s, HEIGHT, &|_| true);
    let mut faces = all[&edge].clone();
    faces.sort_by_key(|f| {
        all.iter()
            .any(|(e, own)| own.contains(f) && !top.contains(e))
    });
    [faces[0], faces[1]]
}

/// What a bevel `a` in on the top and `b` down the wall takes along the outline.
fn taken(shape: &Outline, a: f64, b: f64) -> f64 {
    let section = a * b / 2.0;
    let straight: f64 = shape.straights.iter().sum::<f64>() * section;
    let round = |&(r, turn, convex): &(f64, f64, bool)| {
        turn * section * (r + if convex { -a / 3.0 } else { a / 3.0 })
    };
    straight + shape.arcs.iter().map(round).sum::<f64>()
}

fn sound(m: &mut BRepModel, s: SolidId, want: f64, what: &str) {
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-7 * want,
        "{what}: {got} mm3, not {want}"
    );
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
}

/// Five corners, one of them turning in.
fn plate() -> Outline {
    outline(
        &[
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 20.0],
            [16.0, 12.0],
            [0.0, 20.0],
        ],
        &[3.0, 4.0, 2.5, 5.0, 3.5],
    )
}

/// The side named at any one edge is the side all the way round, whichever edge
/// it is named at.
#[test]
fn the_side_named_at_one_edge_holds_all_round() {
    let shape = plate();
    for k in 0..shape.pieces() {
        for on_top in [true, false] {
            let mut m = BRepModel::new();
            let s = prism(&mut m, &shape, None);
            let edge = level(&m, s, HEIGHT, &|_| true)[k];
            let [top, wall] = top_and_wall(&m, s, edge);
            let first = if on_top { top } else { wall };
            let what = format!("named at edge {k}, on the top {on_top}");
            let made = bevel(&mut m, s, edge, [1.5, 0.75], Some(first));
            let made = made.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(made.len(), shape.pieces(), "{what}");
            let (a, b) = if on_top { (1.5, 0.75) } else { (0.75, 1.5) };
            sound(&mut m, s, shape.area * HEIGHT - taken(&shape, a, b), &what);
        }
    }
}

/// With no side named, the first distance still goes to one side all round.
#[test]
fn an_unnamed_side_is_one_side_all_round() {
    let shape = plate();
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let edge = level(&m, s, HEIGHT, &|_| true)[0];
    let before = volume(&mut m, s);
    bevel(&mut m, s, edge, [1.5, 0.75], None).unwrap();
    let lost = before - volume(&mut m, s);
    let either = [taken(&shape, 1.5, 0.75), taken(&shape, 0.75, 1.5)];
    assert!(
        either.iter().any(|t| (lost - t).abs() < 1e-7 * before),
        "took {lost}, not {either:?}"
    );
}

/// Half the axes of an upright drum with an ellipse for a foot, in four parts.
const DRUM: [f64; 2] = [10.0, 6.0];

fn drum(m: &mut BRepModel) -> SolidId {
    let [a, b] = DRUM;
    let ends = [[a, 0.0], [0.0, b], [-a, 0.0], [0.0, -b]];
    let quarter = |i: usize| {
        let (p, q) = (ends[i], ends[(i + 1) % 4]);
        ProfileEdge::Nurbs {
            control_points: vec![p, [p[0] + q[0], p[1] + q[1]], q],
            weights: Some(vec![1.0, FRAC_1_SQRT_2, 1.0]),
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            degree: 2,
        }
    };
    let shape = Outline {
        edges: (0..4).map(quarter).collect(),
        straights: Vec::new(),
        arcs: Vec::new(),
        area: PI * a * b,
    };
    prism(m, &shape, None)
}

/// The length of the ellipse: the mean of its speed at even steps.
fn round_the_drum() -> f64 {
    let [a, b] = DRUM;
    let steps = 4096;
    let speed = |i: usize| {
        let t = TAU * i as f64 / steps as f64;
        (a * t.sin()).hypot(b * t.cos())
    };
    TAU * (0..steps).map(speed).sum::<f64>() / steps as f64
}

#[test]
fn two_distances_round_an_elliptic_drum() {
    for on_top in [true, false] {
        let mut m = BRepModel::new();
        let s = drum(&mut m);
        let edge = level(&m, s, HEIGHT, &|_| true)[1];
        let [top, wall] = top_and_wall(&m, s, edge);
        let first = if on_top { top } else { wall };
        bevel(&mut m, s, edge, [2.0, 1.0], Some(first)).unwrap();
        let (a, b) = if on_top { (2.0, 1.0) } else { (1.0, 2.0) };
        let taken = round_the_drum() * a * b / 2.0 - PI * a * a * b / 3.0;
        let got = volume(&mut m, s);
        let want = PI * DRUM[0] * DRUM[1] * HEIGHT - taken;
        assert!((got - want).abs() < 1e-3, "{on_top}: {got}, not {want}");
        assert!(m.certify_solid(s).is_sound());
    }
}

/// The ellipse bends tightest where its long axis ends, by `b^2 / a` = 3.6. In on
/// the top a bevel goes just that far; down the wall it may go further.
#[test]
fn no_bevel_starts_further_in_than_the_edge_bends() {
    let tightest = DRUM[1] * DRUM[1] / DRUM[0];
    for past in [1e-5, 1e-3, 0.5] {
        let mut m = BRepModel::new();
        let s = drum(&mut m);
        let before = volume(&mut m, s);
        let edge = level(&m, s, HEIGHT, &|_| true)[1];
        let [top, _] = top_and_wall(&m, s, edge);
        let sizes = [tightest + past, 1.0];
        let refused = bevel(&mut m, s, edge, sizes, Some(top)).unwrap_err();
        let said = refused.to_string();
        assert!(
            said.contains("just under 3.6") || said.contains("just under 3.599"),
            "{said}"
        );
        assert_eq!(volume(&mut m, s), before);
    }
    let mut m = BRepModel::new();
    let s = drum(&mut m);
    let edge = level(&m, s, HEIGHT, &|_| true)[1];
    let [_, wall] = top_and_wall(&m, s, edge);
    bevel(&mut m, s, edge, [tightest + 0.5, 1.0], Some(wall)).unwrap();
    assert!(m.certify_solid(s).is_sound());
}

/// A run one of whose edges cannot be made is refused, not made in part.
#[test]
fn a_run_is_made_whole_or_not_at_all() {
    // The third corner is tighter than the bevel is wide.
    let shape = outline(
        &[[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], [0.0, 20.0]],
        &[3.0, 4.0, 1.0, 3.5],
    );
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    let before = volume(&mut m, s);
    let edge = level(&m, s, HEIGHT, &|_| true)[0];
    let [top, _] = top_and_wall(&m, s, edge);
    assert!(bevel(&mut m, s, edge, [1.5, 0.75], Some(top)).is_err());
    assert_eq!(volume(&mut m, s), before);
}

/// Four edges meet at one corner of the top, where no bevel is made: a run round
/// the rest of the top comes to it at both ends, and is not made without them.
#[test]
fn a_run_into_a_corner_that_is_not_made() {
    let shape = outline(
        &[[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], [0.0, 20.0]],
        &[0.0, 4.0, 3.0, 5.0],
    );
    let mut m = BRepModel::new();
    let s = prism(&mut m, &shape, None);
    // Through the corner at the top, taking the upright below it away.
    let out = Vector3::new(-1.0, -1.0, -5.0 / HEIGHT).normalize().unwrap();
    let s = cut_by_plane(&mut m, s, Vector3::Z * HEIGHT, out);
    let before = volume(&mut m, s);
    let far = level(&m, s, HEIGHT, &|p| p.x > 30.0 - 1e-9);
    assert_eq!(far.len(), 1);
    let o = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(1.0),
        distance1: 1.0,
        distance2: 1.0,
        propagation: PropagationMode::Tangent,
        ..Default::default()
    };
    let why = chamfer_edges(&mut m, s, far, o).unwrap_err().to_string();
    assert!(why.contains("runs on smoothly into edge"), "{why}");
    assert_eq!(volume(&mut m, s), before);
}

/// A quarter of the drum's foot, its curved edge between two sharp corners. A hair
/// past the bend the border folds over by less than any check of the result sees:
/// an older chamfer was made there, and replays to what it was.
#[test]
fn an_older_bevel_a_hair_past_the_bend_is_still_made() {
    let [a, b] = DRUM;
    let line = |start: [f64; 2], end: [f64; 2]| ProfileEdge::Line { start, end };
    let shape = Outline {
        edges: vec![
            ProfileEdge::Nurbs {
                control_points: vec![[a, 0.0], [a, b], [0.0, b]],
                weights: Some(vec![1.0, FRAC_1_SQRT_2, 1.0]),
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                degree: 2,
            },
            line([0.0, b], [0.0, 0.0]),
            line([0.0, 0.0], [a, 0.0]),
        ],
        straights: Vec::new(),
        arcs: Vec::new(),
        area: PI * a * b / 4.0,
    };
    let far = b * b / a + 1e-5;
    let made = |join_corners: bool| {
        let mut m = BRepModel::new();
        let s = prism(&mut m, &shape, None);
        let edge = level(&m, s, HEIGHT, &|p| p.x / a + p.y / b > 1.0 - 1e-9);
        assert_eq!(edge.len(), 1);
        let [top, _] = top_and_wall(&m, s, edge[0]);
        let o = ChamferOptions {
            chamfer_type: ChamferType::TwoDistances(far, 1.0),
            first_faces: [(edge[0], top)].into_iter().collect(),
            join_corners,
            ..Default::default()
        };
        chamfer_edges(&mut m, s, edge, o).map(|_| m.certify_solid(s).is_sound())
    };
    assert!(made(false).unwrap());
    let why = made(true).unwrap_err().to_string();
    assert!(why.contains("just under 3.6"), "{why}");
}
