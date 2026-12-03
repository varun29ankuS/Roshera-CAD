// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A turned part's profile is fully stated: every diameter and every
//! shoulder of its meridian, a cone's two ends included.
//!
//! Found 2026-12-02 on an EN 1092-1 DN100 PN16 weld-neck flange exported
//! from FreeCAD as STEP and drawn by the automatic sheet: the hub's taper
//! carried its angle and the Ø114.3 of the weld end, but neither the Ø131
//! where it leaves the plate nor the 48 where it meets the weld end -- and
//! the certificate said complete. A STEP cone is an unbounded surface (the
//! file gives a radius and a semi-angle, never a height), so the dimension
//! table read the frustum's ends off a height it did not have.

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::Cone;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};
use geometry_engine::readable::dimensions::extract_dimensions;

/// Every face of `s`.
fn solid_faces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    let solid = m.solids.get(s).expect("solid");
    let mut shells = vec![solid.outer_shell];
    shells.extend_from_slice(&solid.inner_shells);
    shells.extend_from_slice(&solid.peer_shells);
    let mut out = Vec::new();
    for sh in shells {
        if let Some(shell) = m.shells.get(sh) {
            out.extend(shell.faces.iter().copied());
        }
    }
    out
}

/// EN 1092-1 DN100 PN16 weld neck, axis Z, the raised face at z = 0: raised
/// face Ø158 x 2, plate Ø220 to z = 22, the hub tapering from Ø131 at the
/// plate to Ø114.3 at z = 48, the weld end Ø114.3 to z = 54, the Ø107.1 bore
/// through; 8 x Ø18 THRU on PCD 180, the first at 22.5 deg.
fn dn100_weld_neck() -> (BRepModel, SolidId) {
    dn100(true, 48.0)
}

/// The DN100 weld neck, its bolt holes drilled or not, its taper ending at
/// `z_taper`: the same faces, by the same ids, wherever the taper ends.
fn dn100(holes: bool, z_taper: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let (r_bore, r_rf, r_od) = (107.1 / 2.0, 158.0 / 2.0, 220.0 / 2.0);
    let (r_hub, r_weld) = (131.0 / 2.0, 114.3 / 2.0);
    let meridian = [
        (r_bore, 0.0),
        (r_rf, 0.0),
        (r_rf, 2.0),
        (r_od, 2.0),
        (r_od, 22.0),
        (r_hub, 22.0),
        (r_weld, z_taper),
        (r_weld, 54.0),
        (r_bore, 54.0),
    ];
    let opts = RevolveOptions {
        axis_origin: Point3::new(0.0, 0.0, 0.0),
        axis_direction: Vector3::new(0.0, 0.0, 1.0),
        angle: std::f64::consts::TAU,
        segments: 96,
        ..Default::default()
    };
    let mut s = revolve_meridian(&mut m, &meridian, opts).expect("revolve the weld neck");
    for k in 0..(if holes { 8 } else { 0 }) {
        let a = (22.5 + 45.0 * k as f64).to_radians();
        let hole = match TopologyBuilder::new(&mut m)
            .create_cylinder_3d(
                Point3::new(90.0 * a.cos(), 90.0 * a.sin(), -1.0),
                Vector3::Z,
                9.0,
                30.0,
            )
            .expect("bolt hole")
        {
            GeometryId::Solid(h) => h,
            o => panic!("{o:?}"),
        };
        s = boolean_operation(
            &mut m,
            s,
            hole,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .expect("drill a bolt hole");
    }
    (m, s)
}

/// Every cone of `s` made unbounded, as a STEP file states it: apex, axis and
/// half-angle, no height (`CONICAL_SURFACE` carries a radius and a
/// semi-angle; the importer builds `Cone::new`). The faces' trim edges are
/// untouched.
fn as_imported_from_step(m: &mut BRepModel, s: SolidId) {
    for f in solid_faces(m, s) {
        let sid = m.faces.get(f).expect("face").surface_id;
        let cone = m
            .surfaces
            .get(sid)
            .and_then(|surf| surf.as_any().downcast_ref::<Cone>())
            .copied();
        if let Some(mut c) = cone {
            c.height_limits = None;
            m.surfaces.replace(sid, Box::new(c));
        }
    }
}

/// The hub's taper: the one cone face of the weld neck.
fn hub_cone(m: &BRepModel, s: SolidId) -> u32 {
    let cones: Vec<u32> = attributed_adjacency_graph(m, s)
        .nodes
        .iter()
        .filter(|n| matches!(n.geometry, FaceGeometry::Cone { .. }))
        .map(|n| n.face)
        .collect();
    assert_eq!(cones.len(), 1, "fixture: one cone, the hub's taper");
    cones[0]
}

/// The diameters the dimension table states on `face`, ascending.
fn diameters_on(m: &BRepModel, s: SolidId, face: u32) -> Vec<f64> {
    let mut v: Vec<f64> = extract_dimensions(m, s)
        .iter()
        .filter(|d| d.kind == "diameter" && d.entities == vec![face])
        .map(|d| (d.value * 1000.0).round() / 1000.0)
        .collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v
}

/// The dimension table states a frustum's two end diameters from the
/// face's own trim edges, whether or not the surface carries a height: the
/// kernel's revolved hub and the same hub as a STEP file gives it read Ø114.3
/// and Ø131 alike. RED before: the imported cone had no height, so the large
/// end was read at the apex (radius 0, no row) and the small end, checked
/// against that large end, was dropped too -- the hub kept only its angle.
///
/// Mutation: read the large end off `height_limits` only -> the imported
/// hub states no diameter -> RED.
#[test]
fn a_cone_from_a_step_file_states_both_end_diameters() {
    let (m, s) = dn100_weld_neck();
    let hub = hub_cone(&m, s);
    assert_eq!(
        diameters_on(&m, s, hub),
        vec![114.3, 131.0],
        "the kernel's own hub"
    );

    let (mut imported, s2) = dn100_weld_neck();
    as_imported_from_step(&mut imported, s2);
    let hub2 = hub_cone(&imported, s2);
    assert_eq!(
        diameters_on(&imported, s2, hub2),
        vec![114.3, 131.0],
        "the same hub as a STEP file states it"
    );
}
