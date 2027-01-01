// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An outline that comes back to a corner sweeps bodies that touch along the edge
//! over it: built, blended everywhere else, and refused on that edge.

use super::changing_round::volume;
use super::mixed_corner::{edges_of, position};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::PI;

pub(super) const SIDE: f64 = 8.0;
const TWO: [[f64; 2]; 8] = [
    [0.0, 0.0],
    [SIDE, 0.0],
    [SIDE, SIDE],
    [2.0 * SIDE, SIDE],
    [2.0 * SIDE, 2.0 * SIDE],
    [SIDE, 2.0 * SIDE],
    [SIDE, SIDE],
    [0.0, SIDE],
];

fn lines(points: &[[f64; 2]]) -> ProfileLoop {
    let next = points.iter().cycle().skip(1);
    let edges = points.iter().zip(next);
    let edge = |(a, b): (&[f64; 2], &[f64; 2])| ProfileEdge::Line { start: *a, end: *b };
    ProfileLoop::Edges(edges.map(edge).collect())
}

fn swept(m: &mut BRepModel, regions: &[ProfileRegion]) -> OperationResult<SolidId> {
    extrude_profile_regions(
        m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        regions,
        SIDE,
        None,
        Tolerance::default(),
    )
}

fn sound(m: &mut BRepModel, s: SolidId, bodies: usize, want: f64) {
    let got = volume(m, s);
    assert!((got - want).abs() < 1e-8, "{got} for {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    let solid = m.solids.get(s).unwrap();
    assert_eq!(1 + solid.peer_shells.len(), bodies);
}

fn one(outer: ProfileLoop, holes: Vec<ProfileLoop>) -> Vec<ProfileRegion> {
    vec![ProfileRegion { outer, holes }]
}

#[test]
fn an_outline_through_one_corner_twice_is_two_bodies() {
    let mut back = TWO;
    back.reverse();
    for outline in [
        lines(&TWO),
        ProfileLoop::Polygon(TWO.to_vec()),
        lines(&back),
    ] {
        let mut m = BRepModel::new();
        let s = swept(&mut m, &one(outline, Vec::new())).unwrap();
        sound(&mut m, s, 2, 2.0 * SIDE.powi(3));
    }
}

#[test]
fn three_bodies_and_two_regions_touch_too() {
    let square = |k: f64| {
        let [a, b] = [k * SIDE, (k + 1.0) * SIDE];
        [[a, a], [b, a], [b, b], [a, b]]
    };
    let step = [
        [0.0, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [2.0, 1.0],
        [2.0, 2.0],
        [3.0, 2.0],
        [3.0, 3.0],
        [2.0, 3.0],
        [2.0, 2.0],
        [1.0, 2.0],
        [1.0, 1.0],
        [0.0, 1.0],
    ];
    let mut m = BRepModel::new();
    let s = swept(
        &mut m,
        &one(lines(&step.map(|p| p.map(|x| x * SIDE))), Vec::new()),
    );
    sound(&mut m, s.unwrap(), 3, 3.0 * SIDE.powi(3));

    let mut m = BRepModel::new();
    let regions = [square(0.0), square(1.0)].map(|p| ProfileRegion {
        outer: lines(&p),
        holes: Vec::new(),
    });
    let s = swept(&mut m, &regions).unwrap();
    sound(&mut m, s, 2, 2.0 * SIDE.powi(3));
}

/// Each hole goes with the ring it is in.
#[test]
fn a_hole_stays_in_its_own_body() {
    for middle in [0.5 * SIDE, 1.5 * SIDE] {
        let mut m = BRepModel::new();
        let hole = ProfileLoop::Edges(vec![ProfileEdge::Circle {
            center: [middle, middle],
            radius: 2.0,
        }]);
        let s = swept(&mut m, &one(lines(&TWO), vec![hole])).unwrap();
        sound(&mut m, s, 2, 2.0 * SIDE.powi(3) - 4.0 * PI * SIDE);
    }
}

/// Where the outline turns back round a hole, one body lies on both sides of the
/// corner: not this route's, and refused as it was.
#[test]
fn a_hole_that_touches_the_outline_is_not_two_bodies() {
    let pinched = [
        [0.0, 0.0],
        [9.0, 0.0],
        [9.0, 9.0],
        [0.0, 9.0],
        [0.0, 0.0],
        [3.0, 6.0],
        [6.0, 6.0],
        [6.0, 3.0],
    ];
    let mut m = BRepModel::new();
    assert!(swept(&mut m, &one(lines(&pinched), Vec::new())).is_err());
    assert_eq!(m.solids.len(), 0);
}

pub(super) fn cubes() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let s = swept(&mut m, &one(lines(&TWO), Vec::new())).unwrap();
    (m, s)
}

/// The first edge over the corner `(x, x)`: the bodies each have one over the
/// corner they share.
fn upright(m: &BRepModel, s: SolidId, x: f64) -> EdgeId {
    let over = |v| {
        let p = position(m, v);
        (p.x - x).hypot(p.y - x) < 1e-9
    };
    let mut found: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            over(e.start_vertex) && over(e.end_vertex)
        })
        .collect();
    found.sort_unstable();
    assert_eq!(found.len(), if x == SIDE { 2 } else { 1 });
    found.remove(0)
}

pub(super) fn cut(d: f64) -> ChamferOptions {
    ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(d),
        distance1: d,
        distance2: d,
        ..Default::default()
    }
}

pub(super) fn round(radius: f64) -> FilletOptions {
    FilletOptions {
        fillet_type: FilletType::Constant(radius),
        radius,
        ..Default::default()
    }
}

#[test]
fn the_far_edge_is_blended_and_the_shared_one_refused() {
    let whole = 2.0 * SIDE.powi(3);
    let (mut m, s) = cubes();
    let far = upright(&m, s, 0.0);
    fillet_edges(&mut m, s, vec![far], round(1.5)).unwrap();
    sound(&mut m, s, 2, whole - (1.0 - PI / 4.0) * 2.25 * SIDE);

    let (mut m, s) = cubes();
    let far = upright(&m, s, 0.0);
    chamfer_edges(&mut m, s, vec![far], cut(1.5)).unwrap();
    sound(&mut m, s, 2, whole - 2.25 / 2.0 * SIDE);

    let (mut m, s) = cubes();
    let shared = upright(&m, s, SIDE);
    let rounded = fillet_edges(&mut m, s, vec![shared], round(1.5)).unwrap_err();
    let bevelled = chamfer_edges(&mut m, s, vec![shared], cut(1.5)).unwrap_err();
    for why in [rounded, bevelled] {
        assert!(why.to_string().contains("touches itself"), "{why}");
    }
    sound(&mut m, s, 2, whole);
}
