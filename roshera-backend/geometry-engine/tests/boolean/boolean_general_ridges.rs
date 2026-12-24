// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round body cut by the two flat sides of a ridge: each side keeps a face
//! with one straight and one round edge, and the ridge's two ends are the
//! only corners of both. They are two faces, not one.

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const BALL: f64 = 5.0;
const RIDGE: f64 = 2.0;

/// The ball below a roof whose ridge runs along x at `RIDGE` and whose sides
/// fall by `slope`: columns over a grid of the ball's shadow.
fn below_the_roof(slope: f64) -> f64 {
    let n = 2000;
    let step = 2.0 * BALL / n as f64;
    let mut sum = 0.0;
    for i in 0..n {
        for j in 0..n {
            let x = -BALL + (i as f64 + 0.5) * step;
            let y = -BALL + (j as f64 + 0.5) * step;
            let h2 = BALL * BALL - x * x - y * y;
            if h2 > 0.0 {
                let h = h2.sqrt();
                sum += (h.min(RIDGE - y.abs() * slope) + h).max(0.0);
            }
        }
    }
    sum * step * step
}

#[test]
fn the_two_sides_of_a_ridge_stay_two_faces() {
    let turned = Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .unwrap();
    for slope in [0.2_f64, 0.6, 1.0] {
        let want = below_the_roof(slope);
        for (k, pose) in [Matrix4::IDENTITY, turned].into_iter().enumerate() {
            let what = format!("slope {slope} pose {k}");
            let mut m = BRepModel::new();
            let ball = match TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, BALL) {
                Ok(GeometryId::Solid(id)) => id,
                other => panic!("expected a solid, got {other:?}"),
            };
            let eaves = RIDGE - 10.0 * slope;
            let side = [
                Point3::new(-10.0, -10.0, -30.0),
                Point3::new(-10.0, 10.0, -30.0),
                Point3::new(-10.0, 10.0, eaves),
                Point3::new(-10.0, 0.0, RIDGE),
                Point3::new(-10.0, -10.0, eaves),
            ];
            let options = ExtrudeOptions {
                direction: Vector3::X,
                distance: 20.0,
                ..Default::default()
            };
            let roof = extrude_polygon(&mut m, &side, options, Tolerance::default()).unwrap();
            for id in [ball, roof] {
                transform_solid(&mut m, id, pose, TransformOptions::default()).unwrap();
            }
            let s = boolean(
                &mut m,
                ball,
                roof,
                BooleanOp::Intersection,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("{what}: {e}"));
            let shell = m.solids.get(s).unwrap().outer_shell;
            let faces = m.shells.get(shell).unwrap().faces.len();
            assert_eq!(faces, 3, "{what}: two sides and the ball's skin");
            let got = m.mass_properties_for(s).unwrap().volume;
            assert!(
                (got - want).abs() < 1e-3 * want,
                "{what}: {got}, want {want}"
            );
        }
    }
}
