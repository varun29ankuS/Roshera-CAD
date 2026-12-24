// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Operands whose edges are drawn as an earlier step left them: closed edges
//! run the other way round in a mirror image, and the hyperbolas and
//! parabolas a plane leaves on a cone.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::transform::{mirror, transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn place(m: &mut BRepModel, id: u32, pose: Matrix4) -> u32 {
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

fn poses() -> [Matrix4; 2] {
    let axis = Vector3::new(0.3, -0.7, 0.5);
    [
        Matrix4::IDENTITY,
        Matrix4::rotation_axis(Point3::new(5.0, 5.0, 5.0), axis, 0.83).unwrap(),
    ]
}

fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3], pose: Matrix4) -> u32 {
    let made = TopologyBuilder::new(m).create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    let id = solid(made.unwrap());
    let mid = |i: usize| 0.5 * (lo[i] + hi[i]);
    let to = Matrix4::from_translation(&Vector3::new(mid(0), mid(1), mid(2)));
    place(m, id, pose * to)
}

fn go(m: &mut BRepModel, a: u32, b: u32, op: BooleanOp) -> u32 {
    boolean(m, a, b, op, BooleanOptions::default()).unwrap_or_else(|e| panic!("{op:?}: {e}"))
}

fn near(m: &mut BRepModel, s: u32, want: f64, what: &str) {
    let got = m.mass_properties_for(s).unwrap().volume;
    assert!(
        (got - want).abs() < 1e-9 * want,
        "{what}: {got}, want {want}"
    );
}

/// A round part joined to its mirror image across its own end: the circle
/// they share is one edge, run opposite ways by the two.
#[test]
fn a_round_part_joins_its_mirror_image() {
    for (k, pose) in poses().into_iter().enumerate() {
        for top in [2.0, 1.0] {
            let mut m = BRepModel::new();
            let half = |m: &mut BRepModel| {
                let mut b = TopologyBuilder::new(m);
                let made = if top == 2.0 {
                    b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
                } else {
                    b.create_cone_3d(Point3::ORIGIN, Vector3::Z, 2.0, top, 5.0)
                };
                let id = solid(made.unwrap());
                place(m, id, pose)
            };
            let (a, b) = (half(&mut m), half(&mut m));
            let at = pose.transform_point(&Point3::ORIGIN);
            let n = pose.transform_vector(&Vector3::Z);
            mirror(&mut m, vec![b], at, n, TransformOptions::default()).unwrap();
            let s = go(&mut m, a, b, Union);
            let want = 2.0 * PI * 5.0 * (4.0 + 2.0 * top + top * top) / 3.0;
            near(&mut m, s, want, &format!("pose {k} top {top}"));
        }
    }
}

/// A cone cut by a plane along its axis's direction keeps a hyperbola, by one
/// along a ruling a parabola. The cut cone is an operand like any other: a
/// second cut through that edge splits it in two that add up to it. Near the
/// tip of a cone the hyperbola turns too sharply for one arc, and is several.
#[test]
fn a_cone_cut_to_a_hyperbola_or_a_parabola_is_cut_again() {
    for (k, pose) in poses().into_iter().enumerate() {
        for (top, at, lean) in [
            (1.0, 1.5, 0.0),
            (1.0, 1.5, (3.0_f64 / 8.0).atan()),
            (0.0, 0.2, 0.0),
        ] {
            let part = |m: &mut BRepModel| {
                let made = TopologyBuilder::new(m).create_cone_3d(
                    Point3::ORIGIN,
                    Vector3::Z,
                    4.0,
                    top,
                    8.0,
                );
                let id = solid(made.unwrap());
                let cone = place(m, id, pose);
                let turn = Matrix4::rotation_axis(Point3::new(at, 0.0, 0.0), Vector3::Y, -lean);
                let wall = boxed(m, [at, -9.0, -9.0], [30.0, 9.0, 30.0], pose * turn.unwrap());
                go(m, cone, wall, Diff)
            };
            let mut m = BRepModel::new();
            let whole = part(&mut m);
            let whole = m.mass_properties_for(whole).unwrap().volume;
            let half = |op| {
                let mut m = BRepModel::new();
                let a = part(&mut m);
                let b = boxed(&mut m, [-9.0, 0.3, -9.0], [9.0, 9.0, 30.0], pose);
                let s = go(&mut m, a, b, op);
                m.mass_properties_for(s).unwrap().volume
            };
            let (kept, cut) = (half(Diff), half(Inter));
            assert!(
                (kept + cut - whole).abs() < 1e-9 * whole,
                "pose {k} wall at {at} lean {lean}: {kept} + {cut}, want {whole}"
            );
            assert!(kept > cut && cut > 0.1 * whole);
        }
    }
}
