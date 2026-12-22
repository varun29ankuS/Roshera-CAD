// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! N4 (Neon pilot 2026-12-04, part 105): a stepped port cutter revolved about
//! the world Y axis came back UNSOUND although its B-Rep was valid, watertight
//! and manifold -- `construction_consistent = inconsistent`. The meridian
//! starts at z = 10 along the axis, so the axis ORIGIN (0, 0, 0) lies 10 mm
//! outside the solid, and the co-location check demanded that every
//! construction point -- the axis origin included -- sit inside the solid's
//! bounding box. The axis origin is a point on the revolution axis, not a
//! point of the drawn profile: any point of the axis may be named.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
use geometry_engine::primitives::provenance::ConstructionConsistency;
use geometry_engine::primitives::topology_builder::BRepModel;

fn port_cutter(axis: Vector3, z0: f64) -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let profile = [
        (0.0, z0),
        (7.5, z0),
        (7.5, 30.0),
        (10.0, 30.0),
        (10.0, 40.0),
        (15.0, 40.0),
        (15.0, 46.0),
        (0.0, 46.0),
    ];
    let s = revolve_meridian(
        &mut m,
        &profile,
        RevolveOptions {
            axis_origin: Point3::new(0.0, 0.0, 0.0),
            axis_direction: axis,
            angle: std::f64::consts::TAU,
            segments: 36,
            ..Default::default()
        },
    )
    .expect("revolve");
    (m, s)
}

#[test]
fn a_revolve_whose_axis_origin_lies_off_the_solid_is_sound() {
    for (axis, z0) in [(Vector3::Y, 10.0), (-Vector3::Y, 16.0), (Vector3::Z, 10.0)] {
        let (mut m, s) = port_cutter(axis, z0);
        assert_eq!(
            m.construction_consistency(s),
            ConstructionConsistency::Consistent,
            "axis {axis:?}: the meridian lies on the solid"
        );
        let cert = m.certify_solid(s);
        assert!(cert.is_sound(), "axis {axis:?}: {:?}", cert.blocking);
    }
}

#[test]
fn a_revolve_whose_meridian_drifted_off_the_solid_is_still_inconsistent() {
    // The gate still catches an orphaned profile: move the recorded
    // meridian 500 mm away and the verdict must turn.
    let (mut m, s) = port_cutter(Vector3::Y, 10.0);
    let cg = m
        .solid_construction(s)
        .cloned()
        .expect("construction recorded");
    let moved = cg.transformed(&geometry_engine::math::Matrix4::from_translation(
        &Vector3::new(500.0, 0.0, 0.0),
    ));
    m.set_solid_construction(s, moved);
    assert_eq!(
        m.construction_consistency(s),
        ConstructionConsistency::Inconsistent
    );
}
