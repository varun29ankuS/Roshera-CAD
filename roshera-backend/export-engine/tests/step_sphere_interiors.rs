// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A trimmed sphere face read from a STEP file carries a point of itself
//! (`BRepModel::cap_apex_hint`): on the sphere, and in the part of it the file
//! means. Its loops alone do not say which part that is, and the general
//! boolean refused to measure such a face.

use export_engine::formats::step::import_step_text_uncertified;
use export_engine::ExportEngine;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::surface::Sphere;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use tempfile::TempDir;

/// The ball's radius, the rod's, and how far the rod stands off the ball's
/// middle: it holds both poles.
const BALL: f64 = 10.0;
const ROD: f64 = 2.0;
const OFF: f64 = 1.5;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("not a solid: {other:?}"),
    }
}

/// `op` of a ball and a rod through it (or of the rod and the ball), written
/// to STEP and read back.
async fn read_back(op: BooleanOp, rod_first: bool, pose: Matrix4) -> BRepModel {
    let mut m = BRepModel::new();
    let ball = TopologyBuilder::new(&mut m)
        .create_sphere_3d(Point3::ORIGIN, BALL)
        .expect("ball");
    let rod = TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(OFF, 0.0, -13.0), Vector3::Z, ROD, 26.0)
        .expect("rod");
    let (ball, rod) = (solid(ball), solid(rod));
    for s in [ball, rod] {
        transform_solid(&mut m, s, pose, TransformOptions::default()).expect("pose");
    }
    let (a, b) = if rod_first { (rod, ball) } else { (ball, rod) };
    let got = boolean_operation(&mut m, a, b, op, BooleanOptions::default()).expect("boolean");
    let temp = TempDir::new().expect("tmp");
    let engine = ExportEngine::with_output_directory(temp.path().to_string_lossy().to_string());
    let file = engine
        .export_step_solids(&m, &[got], "ball")
        .await
        .expect("written");
    let text = std::fs::read_to_string(temp.path().join(file)).expect("read");
    import_step_text_uncertified(&text, "ball")
        .expect("imported")
        .0
}

/// Every sphere face's recorded point, in the ball's own frame.
fn points(m: &BRepModel, pose: &Matrix4) -> Vec<Option<Point3>> {
    let back = pose.inverse().expect("a pose turns back");
    m.solids
        .iter()
        .flat_map(|(_, s)| s.all_shells())
        .flat_map(|s| m.shells.get(s).unwrap().faces.clone())
        .filter(|&f| {
            let id = m.faces.get(f).unwrap().surface_id;
            m.surfaces.get(id).unwrap().as_any().is::<Sphere>()
        })
        .map(|f| m.cap_apex_hint.get(&f).map(|p| back.transform_point(&p)))
        .collect()
}

#[tokio::test]
async fn a_trimmed_sphere_from_a_file_carries_a_point_of_itself() {
    let turned = Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.3, -0.7, 0.5), 0.83);
    for pose in [Matrix4::IDENTITY, turned.expect("rotation")] {
        for (what, op, rod_first, in_rod) in [
            ("ball - rod", BooleanOp::Difference, false, false),
            ("rod - ball", BooleanOp::Difference, true, true),
            ("ball * rod", BooleanOp::Intersection, false, true),
            ("ball + rod", BooleanOp::Union, false, false),
        ] {
            let m = read_back(op, rod_first, pose).await;
            let points = points(&m, &pose);
            assert!(!points.is_empty(), "{what}: no sphere face");
            for p in points {
                let p = p.unwrap_or_else(|| panic!("{what}: a sphere face without a point"));
                assert!((p.magnitude() - BALL).abs() < 1e-9, "{what}: {p:?} is off");
                let off = (p.x - OFF).hypot(p.y) - ROD;
                assert!(off.abs() > 1e-3, "{what}: {p:?} is on the rim");
                assert_eq!(off < 0.0, in_rod, "{what}: {p:?} is the other part's");
            }
            for (s, _) in m.solids.iter() {
                integrate_solid_exact_boundary(s, &m, 1.0)
                    .unwrap_or_else(|e| panic!("{what}: not measured: {e:?}"));
            }
        }
    }
}
