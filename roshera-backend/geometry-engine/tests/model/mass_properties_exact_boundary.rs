// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Mass properties of CURVED solids to conformance accuracy (1e-9 relative).
//!
//! The fine-mesh estimate is good to ~1e-4: box ∩ Ø4 cylinder came back as
//! volume 125.645170786875 against the exact 125.66370614359172. These tests
//! pin the boundary (Green's theorem) integrator that `mass_properties_for`
//! now serves for solids bounded by planes, cylinders, cones, spheres and
//! tori — trimmed or not — against closed forms. Tori, whole and trimmed,
//! are pinned in `mass_properties_torus_and_far.rs`; here a whole torus
//! carries the same boundary label as the other surfaces.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::{
    Exactness, MassPropMethod, MassPropertiesMethod, SolidId,
};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::part::MassPropertiesReport;

const REL: f64 = 1e-9;

fn sid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn rel(got: f64, want: f64) -> f64 {
    (got - want).abs() / want.abs()
}

/// Volume, area and centre of mass against closed forms, 1e-9 relative
/// (centre of mass: 1e-9 of the part's size `size`).
fn assert_closed_form(
    name: &str,
    r: &MassPropertiesReport,
    volume: f64,
    area: f64,
    com: [f64; 3],
    size: f64,
) {
    eprintln!(
        "{name}: volume {:.15} (exact {volume:.15}, rel {:.2e}) area {:.15} (exact {area:.15}, rel {:.2e}) com {:?} method {:?} provenance {:?}",
        r.volume,
        rel(r.volume, volume),
        r.surface_area,
        rel(r.surface_area, area),
        r.center_of_mass,
        r.method,
        r.provenance.volume,
    );
    assert!(
        rel(r.volume, volume) < REL,
        "{name}: volume {} vs exact {volume} (rel {:.3e})",
        r.volume,
        rel(r.volume, volume)
    );
    assert!(
        rel(r.surface_area, area) < REL,
        "{name}: area {} vs exact {area} (rel {:.3e})",
        r.surface_area,
        rel(r.surface_area, area)
    );
    for k in 0..3 {
        assert!(
            (r.center_of_mass[k] - com[k]).abs() < REL * size,
            "{name}: centre of mass {:?} vs exact {com:?}",
            r.center_of_mass
        );
    }
}

/// The served label for a boundary-integrated result: the analytic method, and
/// every quantity `Approximate { AnalyticQuadrature }` with a tight bound.
fn assert_boundary_label(name: &str, r: &MassPropertiesReport) {
    assert!(
        matches!(r.method, MassPropertiesMethod::Analytical),
        "{name}: method {:?}",
        r.method
    );
    for e in [
        r.provenance.volume,
        r.provenance.center_of_mass,
        r.provenance.inertia,
    ] {
        match e {
            Exactness::Approximate {
                method: MassPropMethod::AnalyticQuadrature,
                rel_error_bound,
            } => assert!(
                rel_error_bound > 0.0 && rel_error_bound <= 1e-10,
                "{name}: bound {rel_error_bound:e}"
            ),
            other => panic!("{name}: provenance {other:?}"),
        }
    }
}

fn translate(m: &mut BRepModel, id: SolidId, x: f64, y: f64, z: f64) {
    transform_solid(
        m,
        id,
        Matrix4::translation(x, y, z),
        TransformOptions::default(),
    )
    .expect("translate");
}

fn rotate(m: &mut BRepModel, id: SolidId, axis: Vector3, angle: f64) {
    let rot = Matrix4::from_axis_angle(&axis, angle).expect("rotation");
    transform_solid(m, id, rot, TransformOptions::default()).expect("rotate");
}

/// Sorted eigen-values of the served inertia tensor, divided by mass.
fn principal_per_mass(r: &MassPropertiesReport) -> [f64; 3] {
    let mut p = r.principal_moments.map(|x| x / r.mass);
    p.sort_by(|a, b| a.partial_cmp(b).unwrap());
    p
}

#[test]
fn off_axis_cylinder_is_exact_including_inertia_at_its_centre() {
    let mut m = BRepModel::new();
    let base = Point3::new(1.0, -2.0, 3.0);
    let axis = Vector3::new(1.0, 2.0, 2.0) * (1.0 / 3.0);
    let (r, h) = (2.0, 12.0);
    let id = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(base, axis, r, h)
        .unwrap());
    let rep = m.mass_properties_for(id).expect("report");
    let c = base + axis * (h / 2.0);
    assert_closed_form(
        "cylinder",
        &rep,
        PI * r * r * h,
        2.0 * PI * r * h + 2.0 * PI * r * r,
        [c.x, c.y, c.z],
        h,
    );
    assert_boundary_label("cylinder", &rep);
    // Inertia about the centre of mass (proves the parallel-axis shift in
    // `assemble`): axial r²/2, transverse (3r² + h²)/12, per unit mass.
    let p = principal_per_mass(&rep);
    let transverse = (3.0 * r * r + h * h) / 12.0;
    let want = [r * r / 2.0, transverse, transverse];
    for k in 0..3 {
        assert!(rel(p[k], want[k]) < REL, "principal {p:?} vs {want:?}");
    }
}

#[test]
fn cone_frustum_is_exact() {
    let mut m = BRepModel::new();
    let base = Point3::new(0.5, -1.0, 2.0);
    let (r1, r2, h) = (3.0, 1.0, 4.0);
    let id = sid(TopologyBuilder::new(&mut m)
        .create_cone_3d(base, Vector3::Z, r1, r2, h)
        .unwrap());
    let rep = m.mass_properties_for(id).expect("report");
    let volume = PI * h / 3.0 * (r1 * r1 + r1 * r2 + r2 * r2);
    let slant = ((r1 - r2).powi(2) + h * h).sqrt();
    let area = PI * (r1 + r2) * slant + PI * (r1 * r1 + r2 * r2);
    let zbar =
        h * (r1 * r1 + 2.0 * r1 * r2 + 3.0 * r2 * r2) / (4.0 * (r1 * r1 + r1 * r2 + r2 * r2));
    assert_closed_form(
        "frustum",
        &rep,
        volume,
        area,
        [base.x, base.y, base.z + zbar],
        h,
    );
    assert_boundary_label("frustum", &rep);
}

#[test]
fn sphere_is_exact_including_inertia() {
    let mut m = BRepModel::new();
    let c = Point3::new(1.0, 2.0, 3.0);
    let r = 5.0;
    let id = sid(TopologyBuilder::new(&mut m).create_sphere_3d(c, r).unwrap());
    let rep = m.mass_properties_for(id).expect("report");
    assert_closed_form(
        "sphere",
        &rep,
        4.0 / 3.0 * PI * r.powi(3),
        4.0 * PI * r * r,
        [c.x, c.y, c.z],
        r,
    );
    assert_boundary_label("sphere", &rep);
    let p = principal_per_mass(&rep);
    for k in 0..3 {
        assert!(rel(p[k], 0.4 * r * r) < REL, "principal {p:?}");
    }
}

/// The conformance suite's documented example.
#[test]
fn box_intersect_cylinder_is_exact() {
    let mut m = BRepModel::new();
    let b = sid(TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap());
    translate(&mut m, b, 5.0, 5.0, 5.0);
    let c = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::new(5.0, 5.0, -1.0), Vector3::Z, 2.0, 12.0)
        .unwrap());
    let r = boolean_operation(
        &mut m,
        b,
        c,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("box ∩ cylinder");

    let started = std::time::Instant::now();
    let direct = integrate_solid_exact_boundary(r, &m, 1.0).expect("boundary integration");
    eprintln!(
        "box ∩ cylinder boundary integration alone: {:?} (volume {:.15})",
        started.elapsed(),
        direct.properties.volume
    );

    let rep = m.mass_properties_for(r).expect("report");
    assert_closed_form(
        "box ∩ cylinder",
        &rep,
        125.66370614359172,
        150.79644737231007,
        [5.0, 5.0, 5.0],
        10.0,
    );
    assert_boundary_label("box ∩ cylinder", &rep);
}

/// A box in a rotated frame with a cylinder driven through it at a further
/// 0.15 rad to the box's face normal, through the box centre. The bore is an
/// oblique cylinder between two parallel faces: by Cavalieri it removes
/// πr²·t / cos θ, and its wall has area 2πr·t / cos θ; each face loses an
/// ellipse of area πr² / cos θ. The part is point-symmetric about the origin.
#[test]
fn tilted_box_minus_oblique_cylinder_is_exact() {
    let mut m = BRepModel::new();
    let b = sid(TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap());
    let frame_axis = Vector3::new(1.0, 1.0, 0.0);
    let frame = Matrix4::from_axis_angle(&frame_axis, 0.3).unwrap();
    rotate(&mut m, b, frame_axis, 0.3);

    let theta: f64 = 0.15;
    let local_axis = Vector3::new(0.0, -theta.sin(), theta.cos());
    let axis = frame.transform_vector(&local_axis);
    let (r, t) = (2.0, 10.0);
    let c = sid(TopologyBuilder::new(&mut m)
        .create_cylinder_3d(Point3::ORIGIN - axis * 20.0, axis, r, 40.0)
        .unwrap());
    let d = boolean_operation(
        &mut m,
        b,
        c,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("box − cylinder");

    let rep = m.mass_properties_for(d).expect("report");
    let removed = PI * r * r * t / theta.cos();
    let area = 600.0 - 2.0 * PI * r * r / theta.cos() + 2.0 * PI * r * t / theta.cos();
    assert_closed_form(
        "tilted box − cylinder",
        &rep,
        1000.0 - removed,
        area,
        [0.0, 0.0, 0.0],
        10.0,
    );
    assert_boundary_label("tilted box − cylinder", &rep);
}

/// A sphere cut by an off-centre tilted plane, kept on either side, so the
/// spherical face is a cap bounded by one tilted circle that winds once around
/// the integration axis — once with the cap on one pole, once on the other.
#[test]
fn sphere_cut_by_tilted_plane_is_exact_on_both_sides() {
    let r = 5.0;
    let off = 2.0;
    let tilt_axis = Vector3::new(1.0, 0.3, 0.0);
    let tilt = 0.4;
    let n = Matrix4::from_axis_angle(&tilt_axis, tilt)
        .unwrap()
        .transform_vector(&Vector3::Z);

    for (name, op, h, sign) in [
        // Keep the side below the plane n·x = off: a cap of height r + off.
        ("sphere − box", BooleanOp::Difference, r + off, -1.0),
        // Keep the side above it: a cap of height r − off.
        ("sphere ∩ box", BooleanOp::Intersection, r - off, 1.0),
    ] {
        let mut m = BRepModel::new();
        let s = sid(TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ORIGIN, r)
            .unwrap());
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 40.0)
            .unwrap());
        translate(&mut m, b, 0.0, 0.0, 20.0 + off);
        rotate(&mut m, b, tilt_axis, tilt);
        let cut = boolean_operation(&mut m, s, b, op, BooleanOptions::default()).expect(name);
        let rep = m.mass_properties_for(cut).expect("report");

        let volume = PI * h * h * (3.0 * r - h) / 3.0;
        let disk = PI * (r * r - off * off);
        let area = 2.0 * PI * r * h + disk;
        let zbar = sign * 3.0 * (2.0 * r - h).powi(2) / (4.0 * (3.0 * r - h));
        assert_closed_form(
            name,
            &rep,
            volume,
            area,
            [n.x * zbar, n.y * zbar, n.z * zbar],
            r,
        );
        assert_boundary_label(name, &rep);
    }
}

/// A whole torus, periodic in both directions, is the kernel's one face cut
/// open along its two seams. The boundary integrator takes it as the whole
/// torus and serves Pappus with the analytic label (it used to refuse the
/// surface and serve the mesh, 8e-4 low).
#[test]
fn whole_torus_carries_the_boundary_label() {
    let mut m = BRepModel::new();
    let id = sid(TopologyBuilder::new(&mut m)
        .create_torus_3d(Point3::ORIGIN, Vector3::Z, 5.0, 1.0)
        .unwrap());
    let b = integrate_solid_exact_boundary(id, &m, 1.0).expect("torus integrates");
    let pappus = 2.0 * PI * PI * 5.0;
    assert!(
        rel(b.properties.volume, pappus) < 1e-12,
        "torus volume {} vs Pappus {pappus}",
        b.properties.volume
    );
    let rep = m.mass_properties_for(id).expect("report");
    assert_boundary_label("torus", &rep);
    assert!(rel(rep.volume, pappus) < 1e-12, "served {}", rep.volume);
}

/// A pointed cone: the lateral face winds once round the axis and reaches
/// the apex, so it integrates from the apex (`v_ref = 0`).
#[test]
fn pointed_cone_is_exact() {
    let mut m = BRepModel::new();
    let base = Point3::new(-1.0, 2.0, 0.5);
    let (r, h) = (3.0, 5.0);
    let id = sid(TopologyBuilder::new(&mut m)
        .create_cone_3d(base, Vector3::Z, r, 0.0, h)
        .unwrap());
    let rep = m.mass_properties_for(id).expect("report");
    assert_closed_form(
        "pointed cone",
        &rep,
        PI * r * r * h / 3.0,
        PI * r * r + PI * r * (r * r + h * h).sqrt(),
        [base.x, base.y, base.z + h / 4.0],
        h,
    );
    assert_boundary_label("pointed cone", &rep);
}

/// A sphere cap moved AFTER the boolean: rotated half a turn about the
/// sphere's own centre, the cap lands where its complement was. Which side
/// of its circle a sphere face is comes from the face's recorded interior
/// point, so that point must move with the solid; a stale one would select
/// the complement for both the boundary integrator and the mesh oracle,
/// which would then agree on a wrong number.
#[test]
fn sphere_cap_rotated_after_the_boolean_is_exact() {
    let r = 5.0;
    let off = 2.0;
    let mut m = BRepModel::new();
    let s = sid(TopologyBuilder::new(&mut m)
        .create_sphere_3d(Point3::ORIGIN, r)
        .unwrap());
    let b = sid(TopologyBuilder::new(&mut m)
        .create_box_3d(40.0, 40.0, 40.0)
        .unwrap());
    translate(&mut m, b, 0.0, 0.0, 20.0 + off);
    let cap = boolean_operation(
        &mut m,
        s,
        b,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("sphere ∩ box");
    // Half a turn about the x axis through the centre: +z → −z.
    rotate(&mut m, cap, Vector3::X, PI);
    let rep = m.mass_properties_for(cap).expect("report");

    let h = r - off;
    let volume = PI * h * h * (3.0 * r - h) / 3.0;
    let area = 2.0 * PI * r * h + PI * (r * r - off * off);
    let zbar = 3.0 * (2.0 * r - h).powi(2) / (4.0 * (3.0 * r - h));
    assert_closed_form("rotated cap", &rep, volume, area, [0.0, 0.0, -zbar], r);
    assert_boundary_label("rotated cap", &rep);
}

/// A ball cut by a plane, both halves, its caps' recorded interior points
/// taken away: an imported file has none, and one circle bounds two caps. The
/// flat face beside it tells which.
#[test]
fn a_ball_face_with_no_recorded_side_reads_it_from_the_face_beside_it() {
    let (r, h) = (6.0_f64, 2.5_f64);
    // The cap above z = h.
    let cap = PI * (r - h).powi(2) * (2.0 * r + h) / 3.0;
    let whole = 4.0 / 3.0 * PI * r.powi(3);
    for (op, want) in [
        (BooleanOp::Intersection, cap),
        (BooleanOp::Difference, whole - cap),
    ] {
        let mut m = BRepModel::new();
        let ball = sid(TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ZERO, r)
            .unwrap());
        let slab = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 20.0)
            .unwrap());
        translate(&mut m, slab, 0.0, 0.0, h + 10.0);
        let id = boolean_operation(&mut m, ball, slab, op, BooleanOptions::default()).unwrap();
        m.cap_apex_hint.clear();
        let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
        assert!(
            rel(got.properties.volume, want) < 1e-11,
            "{op:?}: {} not {want}",
            got.properties.volume
        );
    }
}
