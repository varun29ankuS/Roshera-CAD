// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! A cylinder face read from a STEP file carries no `height_limits`: its
//! extent is its boundary, not its surface. The boolean's broad phase gave
//! such a face an INFINITE box, so it was tested against every face of the
//! other operand, and two cylinders whose axes are skew -- a drafted pocket
//! corner and a drill beside it -- met on their UNBOUNDED surfaces far
//! outside both faces. That phantom curve was imprinted as a cut and shred
//! the corner face into fragments the result could not assemble
//! ("shell faces inward but reads outside the outer shell"). Found on a
//! FreeCAD blister tray (2026-12-09): a centre drill 18 mm from four drafted
//! corner faces was refused.
//!
//! Fixture: a 3-degree tilted cylinder round-tripped through our own STEP
//! export and import (so its face has the importer's shape), and a vertical
//! drill beside it that touches nothing. The difference is the part itself.

use export_engine::formats::step::export_brep_to_step;
use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::surface::Cylinder;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use tempfile::TempDir;

fn as_solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// A radius-3 cylinder at x = 20 spanning z in [-20, 0], its axis tilted
/// 3 degrees towards the origin, written to STEP and read back.
async fn imported_tilted_cylinder() -> (BRepModel, u32) {
    let tilt = 3.0_f64.to_radians();
    let mut model = BRepModel::new();
    TopologyBuilder::new(&mut model)
        .create_cylinder_3d(
            Point3::new(20.0, 0.0, -20.0),
            Vector3::new(-tilt.sin(), 0.0, tilt.cos()),
            3.0,
            20.0,
        )
        .expect("tilted cylinder");
    let temp = TempDir::new().expect("tmp dir");
    let path = temp.path().join("tilted.step");
    export_brep_to_step(&model, &path)
        .await
        .expect("STEP export");
    let text = std::fs::read_to_string(&path).expect("read STEP");
    let (imported, _report) = ExportEngine::new()
        .import_step_content(&text, "tilted")
        .expect("STEP import");
    let ids: Vec<u32> = imported.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "one solid imported");
    (imported, ids[0])
}

#[tokio::test]
async fn a_drill_beside_an_imported_tilted_cylinder_leaves_it_whole() {
    let (mut model, part) = imported_tilted_cylinder().await;

    // Precondition: the importer's cylinder face has no height limits --
    // the shape that met the infinite-box branch. If the importer starts
    // writing limits, this fixture no longer tests the broad phase.
    let unbounded_cylinders = model
        .faces
        .iter()
        .filter_map(|(_, f)| model.surfaces.get(f.surface_id))
        .filter_map(|s| s.as_any().downcast_ref::<Cylinder>())
        .filter(|c| c.height_limits.is_none())
        .count();
    assert!(
        unbounded_cylinders >= 1,
        "the imported lateral must be a Cylinder without height_limits"
    );

    let volume_before = model.calculate_solid_volume(part).expect("part volume");
    assert!(model.certify_solid(part).is_sound(), "imported part sound");
    let faces_before = face_count(&model, part);

    // A vertical drill at the origin: 17 mm from the part, touching nothing.
    // The two infinite surfaces meet only far above both solids.
    let drill = as_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -25.0), Vector3::Z, 6.9, 30.0)
            .expect("drill"),
    );

    let result = boolean_operation(
        &mut model,
        part,
        drill,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("a drill that touches nothing leaves the part whole, never refused");

    let volume_after = model.calculate_solid_volume(result).expect("result volume");
    assert!(
        (volume_after - volume_before).abs() <= 1e-6 * volume_before,
        "volume must be unchanged: before {volume_before}, after {volume_after}"
    );
    let cert = model.certify_solid(result);
    assert!(cert.is_sound(), "result must be sound: {cert:?}");
    assert_eq!(
        face_count(&model, result),
        faces_before,
        "no face of the part may be split by a phantom cut"
    );
}

fn face_count(model: &BRepModel, solid: u32) -> usize {
    model
        .solids
        .get(solid)
        .map(|s| {
            s.all_shells()
                .iter()
                .filter_map(|sh| model.shells.get(*sh))
                .map(|sh| sh.faces.len())
                .sum()
        })
        .unwrap_or(0)
}
