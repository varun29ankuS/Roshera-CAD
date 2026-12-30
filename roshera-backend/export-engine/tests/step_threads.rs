// Reason: integration-test crate -- panicking (unwrap/expect/assert/index) is
// the test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A thread written to STEP. No STEP entity is a helicoid or a helix, so each
//! goes out as a spline nearer to it than the uncertainty the file states, on
//! the crest and root cylinders it winds about: read back, the part is sound
//! and holds what it did.

use export_engine::ExportEngine;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::thread::{helical_sweep, ThreadSpec};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::TAU;

fn ridge() -> ThreadSpec {
    ThreadSpec {
        origin: Point3::ZERO,
        axis: Vector3::Z,
        out: Vector3::X,
        profile: vec![[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]],
        rise: 1.25 / TAU,
        from: 0.0,
        to: 5.3 * TAU,
    }
}

fn trip(mut model: BRepModel, solid: u32, what: &str) {
    assert!(model.certify_solid(solid).is_sound(), "{what} is sound");
    let volume = model.mass_properties_for(solid).expect("measured").volume;
    let mut out: Vec<u8> = Vec::new();
    export_engine::formats::step::write_solid_step(&model, solid, &mut out).expect("export");
    let text = String::from_utf8(out).expect("utf8");
    assert!(text.contains("CYLINDRICAL_SURFACE"), "{what}: the crest");
    assert!(text.contains("B_SPLINE_SURFACE"), "{what}: the flanks");
    let (mut back, _) = ExportEngine::new()
        .import_step_content(&text, "thread")
        .expect("re-import");
    let read = back
        .solids
        .iter()
        .map(|(id, _)| id)
        .next()
        .expect("a solid");
    let c = back.certify_solid(read);
    assert!(c.brep_valid && c.watertight && c.oriented, "{what}: {c:?}");
    let again = back.mass_properties_for(read).expect("measured").volume;
    // The skin moved by the file's uncertainty, at most: its area is far under
    // a hundred times the volume's.
    assert!(
        (again - volume).abs() < 1e-5 * volume,
        "{what}: {again} against {volume}"
    );
}

#[test]
fn a_swept_ridge_reads_back_sound_and_as_large() {
    let mut model = BRepModel::new();
    let solid = helical_sweep(&mut model, &ridge()).expect("swept");
    trip(model, solid, "ridge");
}

#[test]
fn a_threaded_rod_reads_back_sound_and_as_large() {
    let mut model = BRepModel::new();
    let thread = helical_sweep(&mut model, &ridge()).expect("swept");
    let GeometryId::Solid(core) = TopologyBuilder::new(&mut model)
        .create_cylinder_3d(Point3::new(0.0, 0.0, -2.0), Vector3::Z, 3.4, 14.0)
        .expect("core")
    else {
        panic!("not a solid");
    };
    let bolt = boolean(
        &mut model,
        core,
        thread,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("joined");
    trip(model, bolt, "threaded rod");
}
