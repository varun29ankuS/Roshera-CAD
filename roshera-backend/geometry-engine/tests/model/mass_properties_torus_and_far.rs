// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Mass properties of a torus, whole or trimmed, and of any solid far from
//! the world origin, to conformance accuracy.
//!
//! The brep-conformance suite measures every operand before it judges a
//! boolean. Two families failed on the measuring alone:
//!
//! * A torus fell back to the fine mesh, about 8e-4 low in volume
//!   (2π²Rr² = 473.741 served as 473.351 for R = 6, r = 2).
//! * A box, sphere, cylinder or cone placed some 2e4 mm out came back wrong or
//!   not at all: the mesh pass, which runs first, summed tetrahedra fanned
//!   from the WORLD origin, so its terms were ~D³ (volume) and ~D⁵ (second
//!   moments) and rounding swamped them. Its inertia came out indefinite and
//!   was refused (`None`); where it was not refused, its volume and centroid
//!   were wrong enough that the mesh-oracle guard threw away the correct exact
//!   result and served the wrong mesh.
//!
//! Every expected value is a closed form or the same solid measured at the
//! origin. A trimmed torus is pinned by its closed form in the boundary
//! integrator's own tests (a patch bounded by exact arcs); a suite case whose
//! trim curves are fitted is pinned here as an honest, typed refusal.

use std::f64::consts::PI;

use geometry_engine::harness::watertight::analytic_volume;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::{
    integrate_solid_exact_boundary, BoundaryRefusal,
};
use geometry_engine::primitives::solid::{
    Exactness, MassPropMethod, MassPropertiesMethod, SolidId,
};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::readable::part::MassPropertiesReport;

/// Steel, the default material, in kg/mm³ (the report's unit system).
const DENSITY: f64 = 7850e-9;

fn sid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn rel(got: f64, want: f64) -> f64 {
    (got - want).abs() / want.abs()
}

/// A placement as the suite gives it: origin and three orthonormal axes.
#[derive(Clone, Copy)]
struct Frame {
    origin: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
}

impl Frame {
    fn matrix(&self) -> Matrix4 {
        let v = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
        Matrix4::from_cols(v(self.x), v(self.y), v(self.z), v(self.origin))
    }

    fn at_origin(&self) -> Frame {
        Frame {
            origin: [0.0; 3],
            ..*self
        }
    }
}

fn place(m: &mut BRepModel, id: SolidId, frame: &Frame, pre: Matrix4) -> SolidId {
    transform_solid(m, id, frame.matrix() * pre, TransformOptions::default()).unwrap();
    id
}

/// The suite's primitives, built about the origin along +z and moved onto the
/// frame (a box by its corner), as the conformance adapter builds them.
enum Prim {
    Box([f64; 3]),
    Sphere(f64),
    Cylinder(f64, f64),
    Cone(f64, f64, f64),
    Torus(f64, f64),
}

fn build(m: &mut BRepModel, prim: &Prim, frame: &Frame) -> SolidId {
    let mut b = TopologyBuilder::new(m);
    let (id, pre) = match *prim {
        Prim::Box([x, y, z]) => (
            sid(b.create_box_3d(x, y, z).unwrap()),
            Matrix4::from_translation(&Vector3::new(x / 2.0, y / 2.0, z / 2.0)),
        ),
        Prim::Sphere(r) => (
            sid(b.create_sphere_3d(Point3::ORIGIN, r).unwrap()),
            Matrix4::IDENTITY,
        ),
        Prim::Cylinder(r, h) => (
            sid(b
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, r, h)
                .unwrap()),
            Matrix4::IDENTITY,
        ),
        Prim::Cone(r0, r1, h) => (
            sid(b
                .create_cone_3d(Point3::ORIGIN, Vector3::Z, r0, r1, h)
                .unwrap()),
            Matrix4::IDENTITY,
        ),
        Prim::Torus(big, small) => (
            sid(b
                .create_torus_3d(Point3::ORIGIN, Vector3::Z, big, small)
                .unwrap()),
            Matrix4::IDENTITY,
        ),
    };
    place(m, id, frame, pre)
}

fn measure(m: &mut BRepModel, id: SolidId, name: &str) -> MassPropertiesReport {
    let r = m
        .mass_properties_for(id)
        .unwrap_or_else(|| panic!("{name}: the engine could not measure this solid"));
    eprintln!(
        "{name}: volume {:.15} area {:.15} com {:?} method {:?} provenance {:?}",
        r.volume, r.surface_area, r.center_of_mass, r.method, r.provenance
    );
    r
}

fn assert_analytical(name: &str, r: &MassPropertiesReport) {
    assert!(
        matches!(r.method, MassPropertiesMethod::Analytical),
        "{name}: served {:?}, not the exact boundary integral",
        r.method
    );
}

// ── Torus ───────────────────────────────────────────────────────────────────

/// Volume, area, centre and inertia of a whole torus against Pappus and the
/// closed-form tensor: `I_axis = M(R² + ¾r²)`, `I_⊥ = M(½R² + ⅝r²)`.
fn assert_whole_torus(name: &str, big: f64, small: f64, frame: &Frame) {
    let mut m = BRepModel::new();
    let id = build(&mut m, &Prim::Torus(big, small), frame);
    let r = measure(&mut m, id, name);
    let volume = 2.0 * PI * PI * big * small * small;
    let area = 4.0 * PI * PI * big * small;
    assert!(
        rel(r.volume, volume) < 1e-10,
        "{name}: volume {} vs 2π²Rr² = {volume} (rel {:.3e})",
        r.volume,
        rel(r.volume, volume)
    );
    assert!(
        rel(r.surface_area, area) < 1e-10,
        "{name}: area {} vs 4π²Rr = {area} (rel {:.3e})",
        r.surface_area,
        rel(r.surface_area, area)
    );
    let size = big + small;
    for k in 0..3 {
        assert!(
            (r.center_of_mass[k] - frame.origin[k]).abs() < 1e-10 * size,
            "{name}: centre {:?} vs {:?}",
            r.center_of_mass,
            frame.origin
        );
    }
    // The tensor in world axes: Σ I_k e_k e_kᵀ over the frame's axes.
    let mass = DENSITY * volume;
    let i_axis = mass * (big * big + 0.75 * small * small);
    let i_perp = mass * (0.5 * big * big + 0.625 * small * small);
    let axes = [(frame.x, i_perp), (frame.y, i_perp), (frame.z, i_axis)];
    for i in 0..3 {
        for j in 0..3 {
            let want: f64 = axes.iter().map(|(e, ik)| ik * e[i] * e[j]).sum();
            assert!(
                (r.inertia_tensor[i][j] - want).abs() < 1e-10 * i_axis,
                "{name}: I[{i}][{j}] {} vs {want}",
                r.inertia_tensor[i][j]
            );
        }
    }
    assert_analytical(name, &r);
}

/// The suite's `overlap/torus-and-half-space` operand `a` (case
/// torus-halfspace-56e56dc2ebe2b74e): a whole torus at the origin.
#[test]
fn whole_torus_at_the_origin_is_exact() {
    let frame = Frame {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
    };
    assert_whole_torus(
        "torus R 5.16 r 2.21",
        5.16450430835194,
        2.213151546644508,
        &frame,
    );
}

/// The `degenerate/torus-cut-parallel-to-its-axis` operand `a` (case
/// torus-parallel-cuts-e9f7d26bdf6720d1): a whole torus on a turned frame.
#[test]
fn whole_torus_on_a_turned_frame_is_exact() {
    assert_whole_torus("torus R 6 r 2 turned", 6.0, 2.0, &PARALLEL_CUT_TORUS);
}

const PARALLEL_CUT_TORUS: Frame = Frame {
    origin: [-2.8331233975458425, 3.2347700794456973, 4.343741783120176],
    x: [0.04720479598628846, 0.6686440596217905, -0.7420827640960168],
    y: [-0.9135187201977427, 0.3294050780404708, 0.23869612985850788],
    z: [0.4040485801041395, 0.6666388948251092, 0.626368365119269],
};

const PARALLEL_CUT_SLAB: Frame = Frame {
    origin: [-12.491542148285767, 15.660372182527396, 5.49237558518554],
    x: [
        0.9988852322643943,
        -0.03159843133363681,
        0.035068959228362555,
    ],
    y: [
        3.469446951953614e-18,
        -0.7429109372392798,
        -0.6693902743021107,
    ],
    z: [0.04720479598628846, 0.6686440596217905, -0.7420827640960168],
};

/// A torus cut by a plane parallel to its axis: suite case
/// torus-parallel-cuts-e9f7d26bdf6720d1, `a ∩ b`, where a 3 mm slab takes the
/// cap of the tube beyond the plane. The result is a TRIMMED torus face (a
/// disc bounded by four intersection curves) and a plane face. The suite's
/// value is 11.444411571 mm³; the mesh serves 11.4257.
///
/// The torus face is now integrated, but its trim curves are the boolean's
/// FITTED intersection curves, which leave the torus by about 7.5e-6 mm,
/// far outside the 1e-9-of-size band an exact boundary needs. That is a
/// boolean-side defect: the integrator refuses with the typed
/// `CurveOffSurface` (before, it refused the surface itself) and the solid
/// keeps the honestly labelled mesh estimate, never a number called exact.
#[test]
fn torus_cut_parallel_to_its_axis_is_refused_on_its_fitted_curves() {
    let mut m = BRepModel::new();
    let a = build(&mut m, &Prim::Torus(6.0, 2.0), &PARALLEL_CUT_TORUS);
    let b = build(&mut m, &Prim::Box([20.0, 20.0, 3.0]), &PARALLEL_CUT_SLAB);
    let cut = boolean_operation(
        &mut m,
        a,
        b,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("torus ∩ slab");
    match integrate_solid_exact_boundary(cut, &m, DENSITY) {
        Err(BoundaryRefusal::CurveOffSurface {
            deviation,
            tolerance,
        }) => assert!(
            deviation > tolerance,
            "deviation {deviation} within {tolerance}"
        ),
        other => panic!("torus ∩ slab: expected the fitted-curve refusal, got {other:?}"),
    }
    let r = measure(&mut m, cut, "torus ∩ slab");
    assert!(
        matches!(r.method, MassPropertiesMethod::Tessellated { .. })
            && matches!(
                r.provenance.volume,
                Exactness::Approximate {
                    method: MassPropMethod::MeshTonon,
                    ..
                }
            ),
        "torus ∩ slab: served {:?} / {:?}, not the labelled mesh estimate",
        r.method,
        r.provenance.volume
    );
}

/// A void is an inner shell whose faces point INTO the cavity (the kernel's
/// convention: the tessellator and the mesh pass take every face as it is
/// oriented). The boundary integrator also negated the inner shell, so a
/// ball-shaped void was ADDED (torus 473.74 + ball 33.51 = 507.25); the mesh
/// oracle caught the disagreement and the mesh estimate was served instead.
fn assert_void(name: &str, outer: Prim, outer_volume: f64, outer_area: f64) {
    let mut m = BRepModel::new();
    let frame = PARALLEL_CUT_TORUS;
    let body = build(&mut m, &outer, &frame);
    let ball = sid(TopologyBuilder::new(&mut m)
        .create_sphere_3d(Point3::ORIGIN, 1.0)
        .unwrap());
    // The ball's centre: on the torus's tube circle (R = 6 along the frame's
    // x), or at the box's centre.
    let at = match outer {
        Prim::Torus(big, _) => Vector3::new(big, 0.0, 0.0),
        Prim::Box([x, y, z]) => Vector3::new(x / 2.0, y / 2.0, z / 2.0),
        _ => Vector3::ZERO,
    };
    place(&mut m, ball, &frame, Matrix4::from_translation(&at));
    let hollow = boolean_operation(
        &mut m,
        body,
        ball,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("body less ball");
    let r = measure(&mut m, hollow, name);
    let volume = outer_volume - 4.0 / 3.0 * PI;
    let area = outer_area + 4.0 * PI;
    assert!(
        rel(r.volume, volume) < 1e-10,
        "{name}: volume {} vs {volume} (rel {:.3e})",
        r.volume,
        rel(r.volume, volume)
    );
    assert!(
        rel(r.surface_area, area) < 1e-10,
        "{name}: area {} vs {area} (rel {:.3e})",
        r.surface_area,
        rel(r.surface_area, area)
    );
    assert_analytical(name, &r);
}

#[test]
fn torus_with_a_ball_shaped_void_is_exact() {
    assert_void(
        "torus less a ball inside its tube",
        Prim::Torus(6.0, 2.0),
        2.0 * PI * PI * 6.0 * 4.0,
        4.0 * PI * PI * 6.0 * 2.0,
    );
}

#[test]
fn box_with_a_ball_shaped_void_is_exact() {
    assert_void(
        "box less a ball inside it",
        Prim::Box([6.0, 5.0, 4.0]),
        120.0,
        2.0 * (30.0 + 24.0 + 20.0),
    );
}

// ── Far from the origin ─────────────────────────────────────────────────────

/// The turned frame of suite case far-from-origin-ce63104193a899d1, placed
/// about 2.3e4 mm from the origin.
const FAR: Frame = Frame {
    origin: [762.3938056630666, 10870.671835377092, -20349.387910849448],
    x: [
        -0.005438200224439527,
        -0.8870586723430873,
        -0.4616246720001414,
    ],
    y: [-0.7397803749188199, -0.3070336639374689, 0.598711387977633],
    z: [-0.6728264433442619, 0.3447567853285163, -0.6545588866608245],
};

/// The same solid measured far out and at the origin: equal volume, area and
/// inertia about the centre of mass, and the centre moved by the offset.
/// Returns the far report for further checks.
fn assert_translation_invariant(name: &str, prim: &Prim, frame: &Frame) -> MassPropertiesReport {
    let mut near_model = BRepModel::new();
    let near_id = build(&mut near_model, prim, &frame.at_origin());
    let near = measure(&mut near_model, near_id, &format!("{name} at the origin"));
    let mut far_model = BRepModel::new();
    let far_id = build(&mut far_model, prim, frame);
    let far = measure(&mut far_model, far_id, &format!("{name} far out"));

    assert!(
        rel(far.volume, near.volume) < 1e-10,
        "{name}: volume far {} vs near {} (rel {:.3e})",
        far.volume,
        near.volume,
        rel(far.volume, near.volume)
    );
    assert!(
        rel(far.surface_area, near.surface_area) < 1e-10,
        "{name}: area far {} vs near {} (rel {:.3e})",
        far.surface_area,
        near.surface_area,
        rel(far.surface_area, near.surface_area)
    );
    let size = near.volume.cbrt();
    for k in 0..3 {
        let moved = near.center_of_mass[k] + frame.origin[k];
        assert!(
            (far.center_of_mass[k] - moved).abs() < 1e-9 * size,
            "{name}: centre far {:?} vs near + offset (axis {k}: {moved})",
            far.center_of_mass
        );
    }
    let scale = near
        .inertia_tensor
        .iter()
        .flatten()
        .fold(0.0_f64, |a, &b| a.max(b.abs()));
    for i in 0..3 {
        for j in 0..3 {
            assert!(
                (far.inertia_tensor[i][j] - near.inertia_tensor[i][j]).abs() < 1e-9 * scale,
                "{name}: I[{i}][{j}] far {} vs near {}",
                far.inertia_tensor[i][j],
                near.inertia_tensor[i][j]
            );
        }
    }
    assert_analytical(name, &far);
    assert_analytical(&format!("{name} at the origin"), &near);
    far
}

/// A box far out is still an untrimmed polyhedron, integrated exactly: it
/// must come back with the all-exact provenance, not fall through to the
/// boundary integrator's approximate label.
#[test]
fn box_far_from_the_origin_matches_the_box_at_the_origin() {
    let far = assert_translation_invariant("box 1×2×8", &Prim::Box([1.0, 2.0, 8.0]), &FAR);
    for (what, e) in [
        ("volume", &far.provenance.volume),
        ("centre", &far.provenance.center_of_mass),
        ("inertia", &far.provenance.inertia),
    ] {
        assert!(
            matches!(e, Exactness::Exact),
            "far box: {what} provenance {e:?}, not exact"
        );
    }
}

/// Suite case far-from-origin-6c6be91548c5b316 puts a box some 7.4e5 mm out;
/// the mesh pass there was 0.4 % off in volume and refused its own inertia.
#[test]
fn box_very_far_from_the_origin_matches_the_box_at_the_origin() {
    let very_far = Frame {
        origin: [464532.72359820816, -258107.6836630691, 515048.97484489024],
        x: [0.8520850612692452, -0.2468596430449157, -0.4615315427980232],
        y: [
            -0.44018279050980114,
            -0.8150591912394642,
            -0.3767195584451051,
        ],
        z: [
            -0.28317867027866206,
            0.5241553504561479,
            -0.8031631274451048,
        ],
    };
    assert_translation_invariant("box 3×7.5×8", &Prim::Box([3.0, 7.5, 8.0]), &very_far);
}

#[test]
fn sphere_far_from_the_origin_matches_the_sphere_at_the_origin() {
    assert_translation_invariant("sphere r 9.37", &Prim::Sphere(9.37103103310631), &FAR);
}

#[test]
fn cylinder_far_from_the_origin_matches_the_cylinder_at_the_origin() {
    assert_translation_invariant("cylinder r 6.5 h 12", &Prim::Cylinder(6.5, 12.0), &FAR);
}

/// The cone of suite case far-from-origin-4a3535641ce59e28, some 5.8e4 mm
/// out: the mesh pass refused its own inertia there and the engine could not
/// measure the operand at all. (On the frame above, by chance, the mesh
/// stayed inside its band.)
#[test]
fn cone_far_from_the_origin_matches_the_cone_at_the_origin() {
    let frame = Frame {
        origin: [13246.55462927438, -3944.8600246909677, -55908.839291808545],
        x: [0.16793767469963738, 0.9633642370150739, 0.20910830747926631],
        y: [
            0.9545567266659245,
            -0.21189328669061225,
            0.20957740964208402,
        ],
        z: [0.2462080278815347, 0.16440979866119512, -0.9551706785234098],
    };
    assert_translation_invariant("cone 6 → 3 h 9", &Prim::Cone(6.0, 3.0, 9.0), &frame);
}

/// Suite case far-from-origin-5b3076826760baa4 puts a cone some 3.7e5 mm out.
/// There every point the boundary integrator evaluates carries rounding of
/// `ε·|p|` ≈ 6e-11 mm, above the 1e-13-of-size tolerance its edge rules were
/// driven to, so the rules never settled (`NotConverged`) and the mesh was
/// served, 1.6e-4 low.
#[test]
fn cone_very_far_from_the_origin_matches_the_cone_at_the_origin() {
    let frame = Frame {
        origin: [252189.53841862731, -116132.77206101392, 233318.53810339537],
        x: [0.6125314670459363, 0.7026396641701991, -0.3620810740888606],
        y: [
            -0.059951470892083525,
            0.49804911102580185,
            0.8650739298720568,
        ],
        z: [0.7881694126369209, -0.5081777103939117, 0.34719503401168184],
    };
    let far = assert_translation_invariant("cone 2 → 5 h 12", &Prim::Cone(2.0, 5.0, 12.0), &frame);
    // The label must not claim more than the rules could reach there: about
    // 64·ε·|p|/size relative (size ≈ the cone's 18.5 mm diagonal; half of
    // that bound, to leave room for the exact size the integrator measures).
    let reachable = 0.5
        * 64.0
        * f64::EPSILON
        * Vector3::new(frame.origin[0], frame.origin[1], frame.origin[2]).magnitude()
        / 18.5;
    match far.provenance.volume {
        Exactness::Approximate {
            rel_error_bound, ..
        } => assert!(
            rel_error_bound >= reachable,
            "far cone: volume labelled to {rel_error_bound:e}, below the {reachable:e} its coordinates allow"
        ),
        ref other => panic!("far cone: volume provenance {other:?}"),
    }
}

/// Suite case far-from-origin-225335d2dce9b525, operand `b`: a cylinder some
/// 2.9e5 mm out, refused by the edge rules for the same reason.
#[test]
fn cylinder_very_far_from_the_origin_matches_the_cylinder_at_the_origin() {
    let frame = Frame {
        origin: [-21809.383921194974, 265492.43699618545, 107976.93341679279],
        x: [0.9197138318717437, 0.12311608242120597, -0.372785323897077],
        y: [0.3913291730573797, -0.21147291474391144, 0.8956230706295711],
        z: [
            0.031431604763695886,
            -0.9695986987300309,
            -0.24267347948016416,
        ],
    };
    assert_translation_invariant(
        "cylinder r 4.44 h 17.7",
        &Prim::Cylinder(4.436349655200179, 17.745398620800717),
        &frame,
    );
}

/// The audit pass (the harness's own volume, used by its watertightness
/// check) integrates its own mesh: far out it must agree with the same box at
/// the origin as closely as the mesh agrees with itself there.
#[test]
fn audit_volume_far_from_the_origin_matches_the_origin() {
    let prim = Prim::Box([3.0, 7.5, 8.0]);
    let mut near_model = BRepModel::new();
    let near_id = build(&mut near_model, &prim, &FAR.at_origin());
    let near = analytic_volume(&mut near_model, near_id).expect("audit volume at the origin");
    let mut far_model = BRepModel::new();
    let far_id = build(&mut far_model, &prim, &FAR);
    let far = analytic_volume(&mut far_model, far_id).expect("audit volume far out");
    eprintln!("audit volume: near {near:.15} far {far:.15}");
    assert!(
        rel(far, near) < 1e-10 && rel(near, 180.0) < 1e-12,
        "audit volume far {far} vs near {near} (exact 180)"
    );
}
