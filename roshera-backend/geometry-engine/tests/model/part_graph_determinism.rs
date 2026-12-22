// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The kernel is repeatable (part-graph spec §11.2 rule 4): the same build,
//! run in two FRESH models, gives identical geometry -- the same topology
//! counts, the same surface kinds, the same persistent ids, and volume, area
//! and bounding box equal to the model tolerance. A run-to-run difference is a
//! kernel defect, never a reason to compare less.

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::revolve::{revolve_meridian, RevolveOptions};
use geometry_engine::part_graph::fingerprint::{same_geometry, solid_fingerprint};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

fn cylinder(m: &mut BRepModel, base: Point3, axis: Vector3, r: f64, h: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(base, axis, r, h)
            .unwrap(),
    )
}

fn cut(m: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

fn join(m: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Union, BooleanOptions::default()).unwrap()
}

/// Every edge of `solid`, in face-and-loop order.
fn edges_of(m: &BRepModel, s: SolidId) -> Vec<EdgeId> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let sol = m.solids.get(s).unwrap();
    let mut shells = vec![sol.outer_shell];
    shells.extend_from_slice(&sol.inner_shells);
    for sh in shells {
        for &f in &m.shells.get(sh).unwrap().faces {
            for l in m.faces.get(f).unwrap().all_loops() {
                for &e in &m.loops.get(l).unwrap().edges {
                    if seen.insert(e) {
                        out.push(e);
                    }
                }
            }
        }
    }
    out
}

/// The straight edges of `s` running along Z at |x| = hx, |y| = hy.
fn vertical_corner_edges(m: &BRepModel, s: SolidId, hx: f64, hy: f64) -> Vec<EdgeId> {
    edges_of(m, s)
        .into_iter()
        .filter(|&e| {
            let ed = m.edges.get(e).unwrap();
            let a = m.vertices.get_position(ed.start_vertex).unwrap();
            let b = m.vertices.get_position(ed.end_vertex).unwrap();
            let at_corner =
                |p: [f64; 3]| ((p[0].abs() - hx).abs() < 1e-9) && ((p[1].abs() - hy).abs() < 1e-9);
            at_corner(a)
                && at_corner(b)
                && (a[0] - b[0]).abs() < 1e-9
                && (a[1] - b[1]).abs() < 1e-9
                && (a[2] - b[2]).abs() > 1e-6
        })
        .collect()
}

/// Plate 60 x 40 x 10 (centred), two Ø8 through holes at (15, 20) and (45, 20)
/// from its corner, R2 on the four vertical edges.
fn drilled_filleted_plate(m: &mut BRepModel) -> SolidId {
    let plate = solid(
        TopologyBuilder::new(m)
            .create_box_3d(60.0, 40.0, 10.0)
            .unwrap(),
    );
    let h1 = cylinder(m, Point3::new(-15.0, 0.0, -10.0), Vector3::Z, 4.0, 20.0);
    let plate = cut(m, plate, h1);
    let h2 = cylinder(m, Point3::new(15.0, 0.0, -10.0), Vector3::Z, 4.0, 20.0);
    let plate = cut(m, plate, h2);
    let edges = vertical_corner_edges(m, plate, 30.0, 20.0);
    assert_eq!(edges.len(), 4, "the plate has four vertical corner edges");
    fillet_edges(
        m,
        plate,
        edges,
        FilletOptions {
            fillet_type: FilletType::Constant(2.0),
            radius: 2.0,
            ..Default::default()
        },
    )
    .expect("R2 on the vertical edges");
    plate
}

/// A block minus three crossing cylinders (one per axis), a boss unioned on
/// top, a chamfer on the block's vertical edges.
fn boolean_heavy_part(m: &mut BRepModel) -> SolidId {
    let block = solid(
        TopologyBuilder::new(m)
            .create_box_3d(40.0, 30.0, 20.0)
            .unwrap(),
    );
    let along_x = cylinder(m, Point3::new(-30.0, 0.0, 0.0), Vector3::X, 4.0, 60.0);
    let block = cut(m, block, along_x);
    let along_y = cylinder(m, Point3::new(10.0, -25.0, 0.0), Vector3::Y, 3.0, 50.0);
    let block = cut(m, block, along_y);
    let along_z = cylinder(m, Point3::new(-12.0, 8.0, -15.0), Vector3::Z, 2.5, 30.0);
    let block = cut(m, block, along_z);
    let boss = cylinder(m, Point3::new(12.0, 8.0, 10.0), Vector3::Z, 4.0, 6.0);
    let block = join(m, block, boss);
    let edges = vertical_corner_edges(m, block, 20.0, 15.0);
    assert_eq!(edges.len(), 4, "the block keeps four vertical corner edges");
    chamfer_edges(
        m,
        block,
        edges,
        ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(1.0),
            distance1: 1.0,
            distance2: 1.0,
            ..Default::default()
        },
    )
    .expect("C1 on the vertical edges");
    block
}

/// A revolved flange with four bolt holes on a pitch circle of 30 (a circular
/// pattern, built the way the tools build it: one cut per instance).
fn revolved_patterned_flange(m: &mut BRepModel) -> SolidId {
    let meridian = [
        (5.0, 0.0),
        (20.0, 0.0),
        (20.0, 4.0),
        (9.0, 4.0),
        (9.0, 12.0),
        (5.0, 12.0),
    ];
    let mut flange = revolve_meridian(m, &meridian, RevolveOptions::default()).expect("revolve");
    for k in 0..4 {
        let a = std::f64::consts::FRAC_PI_2 * k as f64 + std::f64::consts::FRAC_PI_4;
        let (x, y) = (15.0 * a.cos(), 15.0 * a.sin());
        let bolt = cylinder(m, Point3::new(x, y, -5.0), Vector3::Z, 1.5, 15.0);
        flange = cut(m, flange, bolt);
    }
    flange
}

fn builds_identically_twice(label: &str, build: fn(&mut BRepModel) -> SolidId) {
    let mut first = BRepModel::new();
    let a = build(&mut first);
    let mut second = BRepModel::new();
    let b = build(&mut second);
    let fa = solid_fingerprint(&mut first, a);
    let fb = solid_fingerprint(&mut second, b);
    assert!(fa.faces > 0 && fa.volume > 0.0, "{label}: {fa:?}");
    assert!(
        !fa.persistent_ids.is_empty(),
        "{label}: the part carries persistent ids"
    );
    // Counts and persistent ids EXACTLY; the measures to the model tolerance.
    assert_eq!(fa.faces, fb.faces, "{label}");
    assert_eq!(fa.edges, fb.edges, "{label}");
    assert_eq!(fa.vertices, fb.vertices, "{label}");
    assert_eq!(fa.surface_kinds, fb.surface_kinds, "{label}");
    assert_eq!(fa.persistent_ids, fb.persistent_ids, "{label}");
    assert_eq!(
        same_geometry(&fa, &fb, &Tolerance::default()),
        Ok(()),
        "{label}"
    );
}

#[test]
fn a_drilled_filleted_plate_builds_identically_twice() {
    builds_identically_twice("drilled filleted plate", drilled_filleted_plate);
}

#[test]
fn a_boolean_heavy_part_builds_identically_twice() {
    builds_identically_twice("boolean-heavy part", boolean_heavy_part);
}

#[test]
fn a_revolve_and_pattern_build_identically_twice() {
    builds_identically_twice("revolved patterned flange", revolved_patterned_flange);
}

/// A fingerprint with one more face is named as different, in words.
#[test]
fn same_geometry_names_a_difference() {
    let mut m = BRepModel::new();
    let s = drilled_filleted_plate(&mut m);
    let a = solid_fingerprint(&mut m, s);
    let mut b = a.clone();
    b.faces = a.faces + 1;
    let differences = same_geometry(&a, &b, &Tolerance::default()).unwrap_err();
    let want = format!("faces {} → {}", a.faces, a.faces + 1);
    assert!(
        differences.contains(&want),
        "{want} must be named: {differences:?}"
    );
    assert_eq!(differences.len(), 1, "{differences:?}");

    // Each measure is compared, not volume alone.
    let mut c = a.clone();
    c.bbox[3] += 0.5;
    assert!(same_geometry(&a, &c, &Tolerance::default()).is_err());
    let mut d = a.clone();
    d.persistent_ids.insert("face:extra".to_string());
    assert!(same_geometry(&a, &d, &Tolerance::default()).is_err());
}
