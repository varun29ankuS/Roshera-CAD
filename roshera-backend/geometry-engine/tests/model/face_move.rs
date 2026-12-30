//! Moving a flat face of a part, in and out.
//!
//! Until 2026-12-30 the new walls were always built on the moved face's own
//! rim: pushed into the part they lay on the walls already there, and pulled
//! up a pocket they lay on the pocket's. Every size here is a closed form, and
//! each result is asked for its certificate and its faces as well, because a
//! folded wall cancels itself out of the volume.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::operations::{extrude_face, ExtrudeOptions, OperationError};
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("a solid, not {other:?}"),
    }
}

/// A box on z = `z0`, centred on x and y.
fn block(m: &mut BRepModel, w: f64, d: f64, h: f64, z0: f64) -> SolidId {
    let s = solid(TopologyBuilder::new(m).create_box_3d(w, d, h).unwrap());
    let up = z0 + h / 2.0;
    if up != 0.0 {
        translate(m, vec![s], Vector3::Z, up, TransformOptions::default()).unwrap();
    }
    s
}

fn combined(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> SolidId {
    boolean_operation(m, a, b, op, BooleanOptions::default()).unwrap()
}

fn faces(m: &BRepModel, s: SolidId) -> Vec<FaceId> {
    let solid = m.solids.get(s).unwrap();
    solid
        .all_shells()
        .into_iter()
        .flat_map(|sh| m.shells.get(sh).unwrap().faces.clone())
        .collect()
}

/// The flat face of `s` looking up at height `z`.
fn up_at(m: &BRepModel, s: SolidId, z: f64) -> FaceId {
    faces(m, s)
        .into_iter()
        .find(|&f| {
            let face = m.faces.get(f).unwrap();
            let kind = m.surfaces.get(face.surface_id).unwrap();
            kind.type_name() == "Plane"
                && face.normal_at(0.5, 0.5, &m.surfaces).unwrap().z > 0.999
                && (face.point_at(0.5, 0.5, &m.surfaces).unwrap().z - z).abs() < 1e-9
        })
        .unwrap_or_else(|| panic!("no face looks up at {z}"))
}

fn moved(m: &mut BRepModel, f: FaceId, distance: f64) -> Result<SolidId, OperationError> {
    let options = ExtrudeOptions {
        direction: Vector3::Z,
        distance,
        ..ExtrudeOptions::default()
    };
    extrude_face(m, f, options)
}

#[track_caller]
fn is(m: &mut BRepModel, s: SolidId, volume: f64, face_count: usize) {
    let v = m.calculate_solid_volume(s).unwrap();
    assert!((v - volume).abs() < 1e-7 * volume, "{v}, not {volume}");
    assert_eq!(faces(m, s).len(), face_count, "faces");
    let certificate = m.certify_solid(s);
    assert!(certificate.is_sound(), "not sound: {certificate:?}");
}

#[test]
fn a_plate_is_thinned_and_stays_the_same_part() {
    let mut m = BRepModel::new();
    let s = block(&mut m, 40.0, 30.0, 10.0, 0.0);
    m.solids.get_mut(s).unwrap().name = Some("plate".into());
    let bottom = faces(&m, s)
        .into_iter()
        .find(|&f| {
            m.faces
                .get(f)
                .unwrap()
                .normal_at(0.5, 0.5, &m.surfaces)
                .unwrap()
                .z
                < -0.999
        })
        .unwrap();
    let (pid, bottom_pid) = (m.solid_pid(s), m.face_pid(bottom));
    let top = up_at(&m, s, 10.0);
    let out = moved(&mut m, top, -3.0).unwrap();
    assert_eq!(out, s, "the part keeps its id");
    is(&mut m, s, 1200.0 * 7.0, 6);
    assert_eq!(m.solids.iter().count(), 1, "nothing is left over");
    assert_eq!(m.solids.get(s).unwrap().name.as_deref(), Some("plate"));
    assert_eq!(m.solid_pid(s), pid);
    assert!(bottom_pid.is_some());
    assert!(
        faces(&m, s).iter().any(|&f| m.face_pid(f) == bottom_pid),
        "a face the move left alone keeps its name"
    );
    let top = up_at(&m, s, 7.0);
    moved(&mut m, top, 5.0).unwrap();
    is(&mut m, s, 1200.0 * 12.0, 10);
}

#[test]
fn a_face_pushed_out_of_the_far_side_is_refused_and_changes_nothing() {
    let mut m = BRepModel::new();
    let s = block(&mut m, 40.0, 30.0, 10.0, 0.0);
    let top = up_at(&m, s, 10.0);
    for far in [-10.0, -12.0] {
        let refused = moved(&mut m, top, far);
        assert!(
            matches!(refused, Err(OperationError::EmptyResult)),
            "{far}: {refused:?}"
        );
        is(&mut m, s, 12000.0, 6);
    }
}

#[test]
fn a_bored_plate_keeps_its_bore_both_ways() {
    let mut m = BRepModel::new();
    let s = block(&mut m, 40.0, 30.0, 10.0, 0.0);
    let at = Point3::new(5.0, 3.0, -5.0);
    let pin = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(at, Vector3::Z, 4.0, 20.0)
            .unwrap(),
    );
    let s = combined(&mut m, s, pin, BooleanOp::Difference);
    let area = 1200.0 - PI * 16.0;
    let before = faces(&m, s).len();
    let top = up_at(&m, s, 10.0);
    moved(&mut m, top, -4.0).unwrap();
    is(&mut m, s, area * 6.0, before);
}

#[test]
fn a_pocket_floor_goes_down_up_and_through() {
    let pocketed = |m: &mut BRepModel| {
        let s = block(m, 40.0, 30.0, 10.0, 0.0);
        let tool = block(m, 20.0, 10.0, 10.0, 4.0);
        combined(m, s, tool, BooleanOp::Difference)
    };
    let want = |floor: f64| 12000.0 - 200.0 * (10.0 - floor);
    let mut m = BRepModel::new();
    let s = pocketed(&mut m);
    is(&mut m, s, want(4.0), 11);
    let floor = up_at(&m, s, 4.0);
    moved(&mut m, floor, -2.0).unwrap();
    is(&mut m, s, want(2.0), 11);
    let floor = up_at(&m, s, 2.0);
    moved(&mut m, floor, 5.0).unwrap();
    is(&mut m, s, want(7.0), 11);
    // Up to the top: the pocket is gone.
    let floor = up_at(&m, s, 7.0);
    moved(&mut m, floor, 3.0).unwrap();
    is(&mut m, s, 12000.0, 6);
    // Down past the bottom: a window.
    let mut m = BRepModel::new();
    let s = pocketed(&mut m);
    let floor = up_at(&m, s, 4.0);
    moved(&mut m, floor, -6.0).unwrap();
    is(&mut m, s, want(0.0), 10);
}

/// A step has the block's upper wall on one side and empty space on the
/// other three.
#[test]
fn a_step_is_raised_and_lowered_beside_its_wall() {
    let stepped = |m: &mut BRepModel| {
        let s = block(m, 40.0, 30.0, 10.0, 0.0);
        let tool = block(m, 40.0, 30.0, 10.0, 6.0);
        translate(m, vec![tool], Vector3::X, 20.0, TransformOptions::default()).unwrap();
        combined(m, s, tool, BooleanOp::Difference)
    };
    for (by, level) in [(2.0, 8.0), (-3.0, 3.0)] {
        let mut m = BRepModel::new();
        let s = stepped(&mut m);
        let step = up_at(&m, s, 6.0);
        moved(&mut m, step, by).unwrap();
        is(&mut m, s, 600.0 * 10.0 + 600.0 * level, 8);
    }
}

#[test]
fn a_curved_face_is_refused() {
    let mut m = BRepModel::new();
    let pin = TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 4.0, 20.0)
        .unwrap();
    let s = solid(pin);
    let round = faces(&m, s)
        .into_iter()
        .find(|&f| {
            let face = m.faces.get(f).unwrap();
            m.surfaces.get(face.surface_id).unwrap().type_name() != "Plane"
        })
        .unwrap();
    let refused = moved(&mut m, round, 1.0);
    assert!(
        matches!(refused, Err(OperationError::InvalidInput { .. })),
        "{refused:?}"
    );
    is(&mut m, s, PI * 16.0 * 20.0, 3);
}
