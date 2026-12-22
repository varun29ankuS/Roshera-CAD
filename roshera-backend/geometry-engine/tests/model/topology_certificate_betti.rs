// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The topology certificate: every certified solid's Betti numbers
//! `(b0, b1, b2)` -- lumps, tunnels, voids -- counted from the exact B-Rep and
//! from the certification mesh, independently, and required to agree.
//!
//! The positive cases go through `certify_solid`, so they prove the check is
//! wired into the certificate and not merely correct. The negative cases hand
//! the comparison a mesh that was broken on purpose -- a bore's wall dropped,
//! a void's shell dropped, a through-hole capped -- and require the B-Rep
//! numbers to stay right while the verdict turns `Inconsistent`.

use geometry_engine::harness::betti::topology_certificate;
use geometry_engine::harness::watertight::manifold_report_mesh;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
};
use geometry_engine::primitives::provenance::{
    BettiNumbers, TopologyCertificate, TopologyConsistency,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::tessellation::{tessellate_solid, TessellationParams, TriangleMesh};

fn solid(id: Result<GeometryId, impl std::fmt::Debug>) -> SolidId {
    match id {
        Ok(GeometryId::Solid(s)) => s,
        other => panic!("expected a solid; got {other:?}"),
    }
}

fn b(b0: usize, b1: usize, b2: usize) -> BettiNumbers {
    BettiNumbers { b0, b1, b2 }
}

fn cut(model: &mut BRepModel, a: SolidId, tool: SolidId) -> SolidId {
    boolean_operation(
        model,
        a,
        tool,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference")
}

/// The certificate's topology, required to read `want` on BOTH counts and
/// to be `Consistent`.
fn assert_betti(model: &mut BRepModel, id: SolidId, want: BettiNumbers, label: &str) {
    let cert = model.certify_solid(id);
    let t = &cert.topology;
    assert_eq!(t.brep, Some(want), "{label}: B-Rep count; {t:?}");
    assert_eq!(t.mesh, Some(want), "{label}: mesh count; {t:?}");
    assert_eq!(
        t.consistent,
        TopologyConsistency::Consistent,
        "{label}: verdict; {t:?}"
    );
    assert!(t.notes.is_empty(), "{label}: {t:?}");
}

/// A 50 × 50 × 16 plate with a Ø20 through-bore on its axis.
fn plate_with_hole(model: &mut BRepModel) -> SolidId {
    let plate = solid(TopologyBuilder::new(model).create_box_3d(50.0, 50.0, 16.0));
    let bore = solid(TopologyBuilder::new(model).create_cylinder_3d(
        Point3::new(0.0, 0.0, -20.0),
        Vector3::Z,
        10.0,
        80.0,
    ));
    cut(model, plate, bore)
}

/// A 20³ box minus a 6³ box at its centre: a hollow box.
fn hollow_box(model: &mut BRepModel) -> SolidId {
    let outer = solid(TopologyBuilder::new(model).create_box_3d(20.0, 20.0, 20.0));
    let inner = solid(TopologyBuilder::new(model).create_box_3d(6.0, 6.0, 6.0));
    cut(model, outer, inner)
}

fn mesh_of(model: &BRepModel, id: SolidId) -> TriangleMesh {
    let s = model.solids.get(id).expect("solid");
    tessellate_solid(s, model, &TessellationParams::default())
}

/// The topology verdict on `mesh` as `id`'s mesh.
fn topology_against(model: &BRepModel, id: SolidId, mesh: &TriangleMesh) -> TopologyCertificate {
    let report = manifold_report_mesh(mesh, 1e-6).expect("a non-empty mesh");
    topology_certificate(model, id, Some((&report, mesh)))
}

/// `mesh` without the triangles of the faces `drop`.
fn without_faces(mesh: &TriangleMesh, drop: &[u32]) -> TriangleMesh {
    let mut out = mesh.clone();
    let keep: Vec<bool> = mesh.face_map.iter().map(|f| !drop.contains(f)).collect();
    let mut k = keep.iter();
    out.triangles.retain(|_| *k.next().unwrap_or(&true));
    let mut k = keep.iter();
    out.face_map.retain(|_| *k.next().unwrap_or(&true));
    out
}

#[test]
fn a_box_is_one_lump_with_no_tunnel_and_no_void() {
    let mut m = BRepModel::new();
    let id = solid(TopologyBuilder::new(&mut m).create_box_3d(10.0, 20.0, 30.0));
    assert_betti(&mut m, id, b(1, 0, 0), "box");
}

#[test]
fn a_cylinder_is_one_lump() {
    let mut m = BRepModel::new();
    let id = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::ORIGIN,
        Vector3::Z,
        7.0,
        12.0,
    ));
    assert_betti(&mut m, id, b(1, 0, 0), "cylinder");
}

#[test]
fn a_torus_has_one_tunnel() {
    let mut m = BRepModel::new();
    let id =
        solid(TopologyBuilder::new(&mut m).create_torus_3d(Point3::ORIGIN, Vector3::Z, 10.0, 3.0));
    assert_betti(&mut m, id, b(1, 1, 0), "torus");
}

#[test]
fn a_plate_with_one_through_hole_has_one_tunnel() {
    let mut m = BRepModel::new();
    let id = plate_with_hole(&mut m);
    assert_betti(&mut m, id, b(1, 1, 0), "plate with one hole");
}

#[test]
fn a_plate_with_four_through_holes_has_four_tunnels() {
    let mut m = BRepModel::new();
    let mut id = solid(TopologyBuilder::new(&mut m).create_box_3d(50.0, 50.0, 16.0));
    for (x, y) in [(-12.0, -12.0), (12.0, -12.0), (12.0, 12.0), (-12.0, 12.0)] {
        let bore = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
            Point3::new(x, y, -20.0),
            Vector3::Z,
            4.0,
            80.0,
        ));
        id = cut(&mut m, id, bore);
    }
    assert_betti(&mut m, id, b(1, 4, 0), "plate with four holes");
}

#[test]
fn a_hollow_box_and_a_box_with_a_spherical_cavity_have_one_void() {
    let mut m = BRepModel::new();
    let id = hollow_box(&mut m);
    assert_betti(&mut m, id, b(1, 0, 1), "hollow box");

    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(20.0, 20.0, 20.0));
    let ball = solid(TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, 4.0));
    let id = cut(&mut m, block, ball);
    assert_betti(&mut m, id, b(1, 0, 1), "box with a spherical cavity");
}

#[test]
fn two_disjoint_boxes_are_two_lumps() {
    let mut m = BRepModel::new();
    let a = solid(TopologyBuilder::new(&mut m).create_box_3d(10.0, 10.0, 10.0));
    let c = solid(TopologyBuilder::new(&mut m).create_box_3d(10.0, 10.0, 10.0));
    transform_solid(
        &mut m,
        c,
        Matrix4::from_translation(&Vector3::new(30.0, 0.0, 0.0)),
        TransformOptions::default(),
    )
    .expect("translate");
    let id = boolean_operation(&mut m, a, c, BooleanOp::Union, BooleanOptions::default())
        .expect("disjoint union");
    assert_betti(&mut m, id, b(2, 0, 0), "two disjoint boxes");
}

#[test]
fn a_box_with_a_torus_shaped_void_has_one_tunnel_and_one_void() {
    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(30.0, 30.0, 20.0));
    let ring =
        solid(TopologyBuilder::new(&mut m).create_torus_3d(Point3::ORIGIN, Vector3::Z, 8.0, 2.0));
    let id = cut(&mut m, block, ring);
    assert_betti(&mut m, id, b(1, 1, 1), "box with a torus void");
}

/// A tube (one through-bore) with a toroidal cavity in its wall: genus 1 +
/// genus 1, one void.
#[test]
fn a_tube_with_a_toroidal_cavity_has_two_tunnels_and_one_void() {
    let mut m = BRepModel::new();
    let outer = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::ORIGIN,
        Vector3::Z,
        9.0,
        6.0,
    ));
    let bore = solid(TopologyBuilder::new(&mut m).create_cylinder_3d(
        Point3::new(0.0, 0.0, -1.0),
        Vector3::Z,
        4.0,
        8.0,
    ));
    let tube = cut(&mut m, outer, bore);
    let ring = solid(TopologyBuilder::new(&mut m).create_torus_3d(
        Point3::new(0.0, 0.0, 3.0),
        Vector3::Z,
        6.5,
        1.0,
    ));
    let id = cut(&mut m, tube, ring);
    assert_betti(&mut m, id, b(1, 2, 1), "tube with a toroidal cavity");
}

/// A lump floating inside a cavity is at nesting depth 2: material, a second
/// lump -- not a second void. Two lumps, one void.
#[test]
fn an_island_inside_a_cavity_is_a_second_lump_not_a_second_void() {
    let mut m = BRepModel::new();
    let block = solid(TopologyBuilder::new(&mut m).create_box_3d(20.0, 20.0, 20.0));
    let ball = solid(TopologyBuilder::new(&mut m).create_sphere_3d(Point3::ORIGIN, 8.0));
    let hollow = cut(&mut m, block, ball);
    let island = solid(TopologyBuilder::new(&mut m).create_box_3d(4.0, 4.0, 4.0));
    let id = boolean_operation(
        &mut m,
        hollow,
        island,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("hollow ∪ island");
    assert_betti(&mut m, id, b(2, 0, 1), "island inside a cavity");
}

/// The bore's wall faces dropped from the mesh: the mesh is open, so it
/// bounds no solid and cannot agree -- while the B-Rep still reads one
/// tunnel.
#[test]
fn a_mesh_missing_the_bore_wall_is_inconsistent() {
    let mut m = BRepModel::new();
    let id = plate_with_hole(&mut m);
    let walls: Vec<u32> = {
        let s = m.solids.get(id).expect("solid");
        let shell = m.shells.get(s.outer_shell).expect("shell");
        shell
            .faces
            .iter()
            .copied()
            .filter(|&f| {
                m.faces
                    .get(f)
                    .and_then(|face| m.surfaces.get(face.surface_id))
                    .is_some_and(|srf| srf.surface_type() == SurfaceType::Cylinder)
            })
            .collect()
    };
    assert!(!walls.is_empty(), "the plate has a bore wall");
    let mesh = mesh_of(&m, id);
    assert_eq!(
        topology_against(&m, id, &mesh).consistent,
        TopologyConsistency::Consistent,
        "guard: the intact mesh agrees"
    );
    let broken = without_faces(&mesh, &walls);
    let t = topology_against(&m, id, &broken);
    assert_eq!(
        t.brep,
        Some(b(1, 1, 0)),
        "the B-Rep count is untouched: {t:?}"
    );
    assert_eq!(t.mesh, None, "an open mesh has no Betti numbers: {t:?}");
    assert_eq!(t.consistent, TopologyConsistency::Inconsistent, "{t:?}");
}

/// The void's shell dropped from the mesh: still closed, manifold and
/// consistently wound -- every other mesh check passes it -- but it has lost
/// the void.
#[test]
fn a_mesh_missing_the_void_shell_is_inconsistent() {
    let mut m = BRepModel::new();
    let id = hollow_box(&mut m);
    let void_faces: Vec<u32> = {
        let s = m.solids.get(id).expect("solid");
        assert_eq!(s.inner_shells.len(), 1, "guard: the hollow box has a void");
        m.shells
            .get(s.inner_shells[0])
            .expect("shell")
            .faces
            .clone()
    };
    let mesh = mesh_of(&m, id);
    let broken = without_faces(&mesh, &void_faces);
    let report = manifold_report_mesh(&broken, 1e-6).expect("report");
    assert!(
        report.closed && report.manifold && report.oriented,
        "guard: the broken mesh passes the closure checks: {report:?}"
    );
    let t = topology_against(&m, id, &broken);
    assert_eq!(t.brep, Some(b(1, 0, 1)), "{t:?}");
    assert_eq!(t.mesh, Some(b(1, 0, 0)), "{t:?}");
    assert_eq!(t.consistent, TopologyConsistency::Inconsistent, "{t:?}");
}

/// A mesh that quietly caps the through-hole (the mesh of the plate before
/// it was bored): closed and clean, one tunnel short.
#[test]
fn a_mesh_that_fills_the_through_hole_is_inconsistent() {
    let mut m = BRepModel::new();
    let id = plate_with_hole(&mut m);
    let mut other = BRepModel::new();
    let unbored = solid(TopologyBuilder::new(&mut other).create_box_3d(50.0, 50.0, 16.0));
    let filled = mesh_of(&other, unbored);
    let t = topology_against(&m, id, &filled);
    assert_eq!(t.brep, Some(b(1, 1, 0)), "{t:?}");
    assert_eq!(t.mesh, Some(b(1, 0, 0)), "{t:?}");
    assert_eq!(t.consistent, TopologyConsistency::Inconsistent, "{t:?}");
}

/// No mesh at all is not a pass.
#[test]
fn no_mesh_is_not_run() {
    let mut m = BRepModel::new();
    let id = solid(TopologyBuilder::new(&mut m).create_box_3d(10.0, 10.0, 10.0));
    let t = topology_certificate(&m, id, None);
    assert_eq!(t.brep, Some(b(1, 0, 0)));
    assert_eq!(t.consistent, TopologyConsistency::NotRun, "{t:?}");
}
