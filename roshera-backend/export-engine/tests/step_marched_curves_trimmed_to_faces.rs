// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! A curve the surface marcher traces is the meet of two UNBOUNDED surfaces:
//! it knows nothing of either face. Unless it is trimmed to both faces it
//! runs past its face into the neighbours' (and a second branch can lie on
//! neither face at all), so the cut ring around a drill through a wall made
//! of several faces overlaps itself and never closes: the wall band merges
//! with the pocket and the hole through it is left open. Found on a FreeCAD
//! blister tray (2026-12-09): an X drill through a drafted pocket wall -- a
//! cone strip between two NURBS faces -- came back with 80 open edges.
//!
//! Fixture: a quarter frustum whose wall is a cone strip, round-tripped
//! through our own STEP export and import (so its faces have the importer's
//! shape), drilled along X across the strip's end face. The drill also meets
//! the cone's unbounded surface on the far side of the axis, where the strip
//! is not. The oracle is material conservation: the difference and the
//! intersection must both be sound and their volumes must add to the part's.

use export_engine::formats::step::export_brep_to_step;
use export_engine::ExportEngine;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::{transform_solid, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use tempfile::TempDir;

fn as_solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// A quarter of a frustum about +Z (r = 12 at z = 0 to r = 10 at z = 10), cut
/// to x >= 0, y >= 0: its wall is a cone STRIP between the flat x = 0 and
/// y = 0 faces. Written to STEP and read back.
async fn imported_quarter_cone() -> BRepModel {
    let mut model = BRepModel::new();
    let frustum = as_solid(
        TopologyBuilder::new(&mut model)
            .create_cone_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 12.0, 10.0, 10.0)
            .expect("frustum"),
    );
    let quarter = as_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 20.0, 12.0)
            .expect("quarter box"),
    );
    transform_solid(
        &mut model,
        quarter,
        Matrix4::from_translation(&Vector3::new(10.0, 10.0, 5.0)),
        TransformOptions::default(),
    )
    .expect("place quarter box");
    boolean_operation(
        &mut model,
        frustum,
        quarter,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("quarter of the frustum");
    let temp = TempDir::new().expect("tmp dir");
    let path = temp.path().join("quarter_cone.step");
    export_brep_to_step(&model, &path)
        .await
        .expect("STEP export");
    let text = std::fs::read_to_string(&path).expect("read STEP");
    let (imported, _report) = ExportEngine::new()
        .import_step_content(&text, "quarter_cone")
        .expect("STEP import");
    imported
}

/// `op` of the imported part with a radius-2 drill along X at height 5,
/// straddling the end face that lies on the part's lowest-y side.
async fn drilled(op: BooleanOp) -> (f64, f64, bool, String) {
    let mut model = imported_quarter_cone().await;
    let ids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "one solid imported");
    let part = ids[0];
    let part_volume = model.calculate_solid_volume(part).expect("part volume");
    assert!(model.certify_solid(part).is_sound(), "imported part sound");
    let bb = model.solid_world_bbox(part).expect("part bbox");
    // The drill crosses the end face at y = bb.min.y: half of it over the
    // part, half beyond the strip.
    let drill = as_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(
                Point3::new(-20.0, bb.min.y + 1.0, 5.0),
                Vector3::X,
                2.0,
                40.0,
            )
            .expect("drill"),
    );
    let result = boolean_operation(&mut model, part, drill, op, BooleanOptions::default())
        .unwrap_or_else(|e| panic!("{op:?} refused: {e:?}"));
    let volume = model.calculate_solid_volume(result).expect("result volume");
    let cert = model.certify_solid(result);
    (
        part_volume,
        volume,
        cert.is_sound(),
        format!("{:?}", cert.errors),
    )
}

#[tokio::test]
async fn a_drill_across_a_cone_strip_conserves_material() {
    let (part, difference, diff_sound, diff_errors) = drilled(BooleanOp::Difference).await;
    let (_, intersection, inter_sound, inter_errors) = drilled(BooleanOp::Intersection).await;
    assert!(diff_sound, "difference must be sound: {diff_errors}");
    assert!(inter_sound, "intersection must be sound: {inter_errors}");
    assert!(
        intersection > 0.0 && difference < part,
        "the drill must remove material: part {part}, difference {difference}, intersection {intersection}"
    );
    let error = (difference + intersection - part).abs();
    assert!(
        error <= 1e-6 * part,
        "difference {difference} + intersection {intersection} must equal the part {part} (error {error})"
    );
}
