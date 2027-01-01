// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blends of any two faces that run on past a corner and are trimmed against each other.
//!
//! A post of radius 2 stands parallel to a wall that leans, sunk into it, its axis 1 in
//! front of the wall's face: its foot is an ellipse, and the wall's foot meets it either
//! side at the post's line into the wall. The volume and the area with the feet rounded
//! are the public suite's own figures, worked out along the balls' ways apart from any
//! kernel. The same post taken out of a block with that wall's face turns the solid and the
//! space round it about, so what is taken there is what was filled here.

use super::changing_round::volume;
use super::mixed_corner::{options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletType, PropagationMode};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;

const ROUND: f64 = 0.8;
/// By the lean in degrees: the volume and the area of the part with its feet rounded.
const FIGURES: [(f64, f64, f64); 2] = [
    (8.0, 1650.6483879216942, 1355.0430978413212),
    (-8.0, 1651.4848070998137, 1347.7767869212662),
];

/// How much of the post's section is in front of the wall's face.
fn section() -> f64 {
    8.0 * PI / 3.0 + 3.0_f64.sqrt()
}

fn across(m: &mut BRepModel, corners: Vec<[f64; 2]>) -> SolidId {
    let region = ProfileRegion {
        outer: ProfileLoop::Polygon(corners),
        holes: Vec::new(),
    };
    extrude_profile_regions(
        m,
        Point3::new(-10.0, 0.0, 0.0),
        Vector3::Y,
        Vector3::Z,
        &[region],
        20.0,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

/// The post, from below the floor up to its cap.
fn post(m: &mut BRepModel, lean: f64, below: f64, high: f64) -> SolidId {
    let up = Vector3::new(0.0, lean.sin(), lean.cos());
    let foot = Point3::new(0.0, -1.0 / lean.cos(), 0.0);
    let made = TopologyBuilder::new(m).create_cylinder_3d(foot - up * below, up, 2.0, high + below);
    let GeometryId::Solid(s) = made.unwrap() else {
        panic!("a post")
    };
    s
}

fn sunk(m: &mut BRepModel, lean: f64) -> SolidId {
    let (t, w) = (lean.tan(), 3.0 / lean.cos());
    let floor = block(m, [-10.0, -10.0, -3.0], [20.0, 16.0, 3.0]);
    let wall = across(
        m,
        vec![
            [-t, -1.0],
            [-t + w, -1.0],
            [10.0 * t + w, 10.0],
            [10.0 * t, 10.0],
        ],
    );
    let post = post(m, lean, 1.0 / lean.cos(), 8.0 / lean.cos());
    let s = combined(m, floor, wall, BooleanOp::Union);
    combined(m, s, post, BooleanOp::Union)
}

/// The foot of the post, and of the wall either side of it.
fn feet(m: &BRepModel, s: SolidId, lean: f64) -> Vec<EdgeId> {
    let points = [
        Point3::new(0.0, -3.0 / lean.cos(), 0.0),
        Point3::new(-6.0, 0.0, 0.0),
        Point3::new(6.0, 0.0, 0.0),
    ];
    let edges = super::mixed_corner::edges_of(m, s);
    points
        .iter()
        .map(|p| {
            let off = |e: &EdgeId| {
                let e = m.edges.get(*e).unwrap();
                let at = |i: u32| e.evaluate(f64::from(i) / 400.0, &m.curves).unwrap();
                (0..=400)
                    .map(|i| at(i).distance(p))
                    .fold(f64::MAX, f64::min)
            };
            let near = edges.keys().min_by(|a, b| off(a).total_cmp(&off(b)));
            let near = *near.unwrap();
            assert!(off(&near) < 0.05);
            near
        })
        .collect()
}

fn rounded(m: &mut BRepModel, s: SolidId, lean: f64) -> usize {
    let mut o = options(FilletType::Constant(ROUND), HOLLOW);
    o.propagation = PropagationMode::Tangent;
    let e = feet(m, s, lean);
    let made = fillet_edges(m, s, e, o).unwrap_or_else(|e| panic!("{lean}: {e}"));
    let told = m.certify_solid(s);
    assert!(told.is_sound(), "{lean}: {told:?}");
    made.len()
}

fn near(what: &str, got: f64, want: f64, within: f64) {
    assert!((got - want).abs() < within, "{what}: {got} for {want}");
}

#[test]
fn a_leaning_posts_foot_and_its_walls_are_trimmed_against_each_other() {
    for (degrees, whole, skin) in FIGURES {
        let lean = f64::to_radians(degrees);
        let mut m = BRepModel::new();
        let s = sunk(&mut m, lean);
        assert_eq!(rounded(&mut m, s, lean), 3);
        near("the volume", volume(&m, s), whole, 1e-5);
        let area = m.calculate_solid_surface_area(s).unwrap();
        near("the area", area, skin, 1e-2);
    }
}

#[test]
fn the_same_post_taken_out_of_a_block_is_rounded_as_much() {
    for (degrees, whole, _) in FIGURES {
        let lean = f64::to_radians(degrees);
        let (t, c) = (lean.tan(), lean.cos());
        let before = 960.0 + 600.0 / c + 8.0 / c * section() + 2.0 * 3.0_f64.sqrt() * t;
        let mut m = BRepModel::new();
        let body = across(
            &mut m,
            vec![[-10.0, 0.0], [0.0, 0.0], [6.0 * t, 6.0], [-10.0, 6.0]],
        );
        let post = post(&mut m, lean, 1.0, 10.0);
        let s = combined(&mut m, body, post, BooleanOp::Difference);
        let left = 20.0 * (60.0 + 18.0 * t) - 6.0 / c * section();
        near("the block", volume(&m, s), left, 1e-6);
        assert_eq!(rounded(&mut m, s, lean), 3);
        near("the volume", volume(&m, s), left - (whole - before), 1e-5);
    }
}
