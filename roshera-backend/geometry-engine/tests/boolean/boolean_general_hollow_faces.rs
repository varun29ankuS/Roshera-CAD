// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A hollow the general boolean only carries along: a spherical dent or a
//! torus groove in a block that is then drilled away from it. The hollow's
//! loops alone do not say which part of the sphere or torus the face is, so
//! a reader that takes the wrong one keeps the rest of the ball or ring.

use std::f64::consts::PI;

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::{boolean_general, boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const TOP: f64 = 20.0;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

fn block(m: &mut BRepModel) -> SolidId {
    let made = TopologyBuilder::new(m).create_box_3d(80.0, 60.0, 2.0 * TOP);
    solid(made.unwrap())
}

fn ball(m: &mut BRepModel, z: f64, r: f64) -> SolidId {
    let made = TopologyBuilder::new(m).create_sphere_3d(Point3::new(0.0, 0.0, z), r);
    solid(made.unwrap())
}

fn ring(m: &mut BRepModel, z: f64, big: f64, small: f64) -> SolidId {
    let at = Point3::new(0.0, 0.0, z);
    let made = TopologyBuilder::new(m).create_torus_3d(at, Vector3::Z, big, small);
    solid(made.unwrap())
}

type Cutter = (&'static str, fn(&mut BRepModel) -> SolidId, f64);

/// Each hollow's cutter and the volume it takes out of the block.
fn cutters() -> Vec<Cutter> {
    vec![
        ("a shallow dent", |m| ball(m, TOP + 2.0, 5.0), 36.0 * PI),
        ("a half-ball dent", |m| ball(m, TOP, 5.0), 250.0 / 3.0 * PI),
        (
            "a deep dent",
            |m| ball(m, TOP - 2.0, 5.0),
            (500.0 / 3.0 - 36.0) * PI,
        ),
        (
            "a half-round groove",
            |m| ring(m, TOP, 12.0, 3.0),
            108.0 * PI * PI,
        ),
    ]
}

#[test]
fn a_hollow_away_from_the_drill_is_carried_whole() {
    let mut wrong = Vec::new();
    for (what, cutter, taken) in cutters() {
        for old_first in [true, false] {
            let who = if old_first { "old" } else { "general" };
            // The old boolean cannot cut a groove in a flat face.
            if old_first && what == "a half-round groove" {
                continue;
            }
            let mut m = BRepModel::new();
            let (b, c) = (block(&mut m), cutter(&mut m));
            let options = BooleanOptions::default();
            let hollowed = if old_first {
                boolean_operation(&mut m, b, c, BooleanOp::Difference, options)
                    .map_err(|e| e.to_string())
            } else {
                boolean_general::boolean(&mut m, b, c, BooleanOp::Difference, options)
                    .map_err(|e| e.to_string())
            };
            let hollowed = match hollowed {
                Ok(s) => s,
                Err(e) => {
                    wrong.push(format!("{what}, {who}: not cut: {e}"));
                    continue;
                }
            };
            let at = Point3::new(30.0, 0.0, -TOP - 1.0);
            let made = TopologyBuilder::new(&mut m).create_cylinder_3d(at, Vector3::Z, 4.0, 42.0);
            let drill = solid(made.unwrap());
            let options = BooleanOptions::default();
            let out =
                boolean_general::boolean(&mut m, hollowed, drill, BooleanOp::Difference, options);
            let out = match out {
                Ok(s) => s,
                Err(e) => {
                    wrong.push(format!("{what}, {who}: not drilled: {e}"));
                    continue;
                }
            };
            let want = 80.0 * 60.0 * 2.0 * TOP - taken - 640.0 * PI;
            let got = m.calculate_solid_volume(out).unwrap_or(f64::NAN);
            let sound = m.certify_solid(out).is_sound();
            if !((got - want).abs() < 1e-6 * want) || !sound {
                wrong.push(format!(
                    "{what}, {who}: volume {got}, want {want}, sound {sound}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
