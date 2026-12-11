// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! An ELLIPSE edge is written as an ELLIPSE. The snapshot the STEP writer
//! reads had no ellipse: it fell back to a 20-point polyline sampled over
//! t in [0, 1] -- the first RADIAN of an ellipse whose domain is [0, 2pi] --
//! so every ellipse edge was exported as a stub of the wrong curve. A FreeCAD
//! blister tray re-exported from Roshera read back INVALID in OpenCascade
//! with its volume 3% high, the four tilted corner cylinders out of place by
//! 2 mm (2026-12-10). A plate drilled by a TILTED cylinder carries ellipse
//! edges on both its faces; round-tripped through our own writer and reader
//! it must come back sound with the same volume, its ellipses as ELLIPSEs.

use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn as_solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// Mutation: drop the snapshot's ellipse (and the exact NURBS fallback) again
/// -> the ellipses go out as first-radian polylines -> RED.
#[test]
fn a_plate_drilled_at_a_tilt_round_trips_with_its_ellipses() {
    let mut model = BRepModel::new();
    let plate = as_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 20.0, 10.0)
            .expect("plate"),
    );
    // A cylinder of radius 3 tilted 20 degrees from Z, through the plate's
    // middle: its cuts with the plate's top and bottom are ellipses.
    let tilt = 20.0_f64.to_radians();
    let axis = Vector3::new(tilt.sin(), 0.0, tilt.cos());
    let base = Point3::new(0.0, 0.0, 0.0) - axis * 15.0;
    let drill = as_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(base, axis, 3.0, 30.0)
            .expect("drill"),
    );
    let drilled = boolean_operation(
        &mut model,
        plate,
        drill,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("drilled plate");
    assert!(
        model.certify_solid(drilled).is_sound(),
        "the drilled plate is sound"
    );
    let volume = model.calculate_solid_volume(drilled).expect("volume");

    let mut out: Vec<u8> = Vec::new();
    export_engine::formats::step::write_solid_step(&model, drilled, &mut out).expect("export");
    let text = String::from_utf8(out).expect("utf8");
    let ellipses = text.matches("ELLIPSE(").count();
    assert!(
        ellipses >= 2,
        "the two tilted cuts are written as ELLIPSEs: {ellipses}"
    );

    let (mut back, _report) = ExportEngine::new()
        .import_step_content(&text, "drilled")
        .expect("re-import");
    let solid = back
        .solids
        .iter()
        .map(|(id, _)| id)
        .next()
        .expect("a solid comes back");
    assert!(
        back.certify_solid(solid).is_sound(),
        "the round trip is sound"
    );
    let back_volume = back.calculate_solid_volume(solid).expect("volume back");
    assert!(
        (back_volume - volume).abs() <= 1e-6 * volume,
        "the round trip keeps the volume: {back_volume} vs {volume}"
    );
}
