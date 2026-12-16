// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A solid combined with ITSELF, and solids whose faces lie on the SAME
//! surface over part of their area.
//!
//! Before 2026-12-16 `A ∪ A` ran for over a minute (release) on a cone or a
//! torus: the boolean had no closed form for a cone×cone or torus×torus pair,
//! so two coincident lateral faces went to the general marcher -- and on two
//! identical surfaces every point is an intersection point, so the marcher
//! seeded everywhere and walked without end. Two coincident surfaces have no
//! intersection CURVE; their faces share area ("same domain"), which the
//! boolean answers by classification, never by marching.
//!
//! Every case runs on its own thread under a time limit, so a regression to
//! the hang fails the test instead of hanging the test binary:
//!
//! * the boolean itself must finish in [`BOOLEAN_BUDGET`] (debug build);
//! * the result must be right: `A ∪ A` and `A ∩ A` have A's volume and
//!   certify sound, `A − A` is the typed `EmptyResult`.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::deep_clone::deep_clone_solid;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions, OperationError};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// The boolean's own wall-clock budget in the debug test build.
const BOOLEAN_BUDGET: Duration = Duration::from_secs(2);
/// How long the test waits for the boolean before calling it hung. Longer than
/// the budget so a slow-but-finishing boolean reports its real time.
const HANG_GUARD: Duration = Duration::from_secs(12);
/// How long the test waits for the measurement of a finished result.
const MEASURE_GUARD: Duration = Duration::from_secs(60);
/// Relative volume agreement required of a correct result.
const VOLUME_REL_TOL: f64 = 1e-6;

fn sid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        o => panic!("expected a solid, got {o:?}"),
    }
}

/// Rotation by `angle` about the unit `axis`, then translation by `t`.
fn placement(axis: [f64; 3], angle: f64, t: [f64; 3]) -> Matrix4 {
    let n = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let [x, y, z] = [axis[0] / n, axis[1] / n, axis[2] / n];
    let (s, c) = angle.sin_cos();
    let k = 1.0 - c;
    Matrix4::from_cols(
        Vector3::new(c + x * x * k, y * x * k + z * s, z * x * k - y * s),
        Vector3::new(x * y * k - z * s, c + y * y * k, z * y * k + x * s),
        Vector3::new(x * z * k + y * s, y * z * k - x * s, c + z * z * k),
        Vector3::new(t[0], t[1], t[2]),
    )
}

/// The oblique frame every "placed" case is moved into: no axis of it lies
/// along a world axis, and it is far from the origin.
fn oblique() -> Matrix4 {
    placement([0.3, 0.4, 0.866], 1.1, [40.0, -15.0, 7.0])
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Box,
    Cylinder,
    Frustum,
    PointedCone,
    Sphere,
    Torus,
}

fn build(m: &mut BRepModel, shape: Shape) -> SolidId {
    let mut b = TopologyBuilder::new(m);
    sid(match shape {
        Shape::Box => b.create_box_3d(4.0, 3.0, 2.0),
        Shape::Cylinder => b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0),
        Shape::Frustum => b.create_cone_3d(Point3::ORIGIN, Vector3::Z, 3.0, 1.0, 5.0),
        Shape::PointedCone => b.create_cone_3d(Point3::ORIGIN, Vector3::Z, 3.0, 0.0, 5.0),
        Shape::Sphere => b.create_sphere_3d(Point3::ORIGIN, 3.0),
        Shape::Torus => b.create_torus_3d(Point3::ORIGIN, Vector3::Z, 5.0, 1.0),
    }
    .expect("primitive"))
}

/// The primitive's exact volume, where `mass_properties_for` measures that
/// surface type exactly (planes, cylinders, cones, spheres); `None` for the
/// torus, whose volume is measured from a mesh.
fn analytic_volume(shape: Shape) -> Option<f64> {
    use std::f64::consts::PI;
    match shape {
        Shape::Box => Some(4.0 * 3.0 * 2.0),
        Shape::Cylinder => Some(PI * 4.0 * 5.0),
        Shape::Frustum => Some(PI * 5.0 * (9.0 + 3.0 + 1.0) / 3.0),
        Shape::PointedCone => Some(PI * 9.0 * 5.0 / 3.0),
        Shape::Sphere => Some(4.0 / 3.0 * PI * 27.0),
        Shape::Torus => None,
    }
}

fn place(m: &mut BRepModel, s: SolidId, frame: Option<Matrix4>) {
    if let Some(t) = frame {
        transform_solid(m, s, t, TransformOptions::default()).expect("placement");
    }
}

/// What a finished boolean produced, measured.
#[derive(Debug)]
enum Verdict {
    /// A solid, its volume and the expected volume, and its certificate.
    Solid {
        volume: f64,
        want: f64,
        sound: bool,
        /// The result's (faces, edges).
        counts: (usize, usize),
        detail: String,
    },
    /// The typed empty result.
    Empty,
    /// Any other error, by its display text.
    Error(String),
}

/// Run `body` on its own thread. Returns the boolean's elapsed time and the
/// measured verdict, or a description of the hang. `body` reports the boolean's
/// elapsed time on `done` as soon as the boolean returns, then measures.
fn guarded<T, F>(name: &str, body: F) -> Result<(Duration, T), String>
where
    T: Send + 'static,
    F: FnOnce(mpsc::Sender<Duration>) -> T + Send + 'static,
{
    let (done_tx, done_rx) = mpsc::channel::<Duration>();
    let (verdict_tx, verdict_rx) = mpsc::channel::<T>();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let v = body(done_tx);
            let _ = verdict_tx.send(v);
        })
        .expect("spawn case thread");
    let elapsed = done_rx.recv_timeout(HANG_GUARD).map_err(|_| {
        format!(
            "{name}: the boolean did not return within {:?} (budget {:?}) -- HUNG",
            HANG_GUARD, BOOLEAN_BUDGET
        )
    })?;
    let verdict = verdict_rx
        .recv_timeout(MEASURE_GUARD)
        .map_err(|_| format!("{name}: measuring the result did not finish"))?;
    Ok((elapsed, verdict))
}

/// A solid's face count and distinct edge count (over every loop of every
/// face of every shell).
fn topology_counts(m: &BRepModel, s: SolidId) -> (usize, usize) {
    let mut faces = 0usize;
    let mut edges = std::collections::HashSet::new();
    let Some(solid) = m.solids.get(s) else {
        return (0, 0);
    };
    for sh in solid.shell_ids() {
        let Some(shell) = m.shells.get(sh) else {
            continue;
        };
        for f in shell.face_ids() {
            let Some(face) = m.faces.get(*f) else {
                continue;
            };
            faces += 1;
            for lid in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
                if let Some(lp) = m.loops.get(lid) {
                    edges.extend(lp.edges.iter().copied());
                }
            }
        }
    }
    (faces, edges.len())
}

/// Measure a boolean outcome against the expected volume.
fn measure(m: &mut BRepModel, r: Result<SolidId, OperationError>, want: f64) -> Verdict {
    match r {
        Ok(s) => {
            let volume = m
                .mass_properties_for(s)
                .map(|p| p.volume)
                .unwrap_or(f64::NAN);
            let cert = m.certify_solid(s);
            let counts = topology_counts(m, s);
            Verdict::Solid {
                volume,
                want,
                sound: cert.is_sound(),
                counts,
                detail: format!(
                    "faces={} edges={} brep_valid={} watertight={} oriented={} self_x_free={} errors={:?}",
                    counts.0,
                    counts.1,
                    cert.brep_valid,
                    cert.watertight,
                    cert.oriented,
                    cert.self_intersection_free,
                    cert.errors
                ),
            }
        }
        Err(OperationError::EmptyResult) => Verdict::Empty,
        Err(e) => Verdict::Error(e.to_string()),
    }
}

/// Surface types for which same-domain handling is genuinely missing, so a
/// typed refusal is the honest answer. Empty: every primitive is answered.
const REFUSAL_ALLOWED: &[&str] = &[];

fn allowed_refusal(shape: &str, msg: &str) -> bool {
    REFUSAL_ALLOWED.contains(&shape) && msg.starts_with("Not implemented")
}

/// `A op A`, both operands `deep_clone_solid` copies of one primitive.
fn self_case(shape: Shape, placed: bool, op: BooleanOp) {
    let name = format!(
        "{shape:?} {op:?} itself ({})",
        if placed { "placed" } else { "origin" }
    );
    let frame = placed.then(oblique);
    let out = guarded(&name, move |done| {
        let mut m = BRepModel::new();
        let a = build(&mut m, shape);
        place(&mut m, a, frame);
        let want = m.mass_properties_for(a).expect("operand volume").volume;
        if let Some(exact) = analytic_volume(shape) {
            assert!(
                (want - exact).abs() <= VOLUME_REL_TOL * exact,
                "operand {shape:?} measures {want}, exactly {exact}"
            );
        }
        let a_counts = topology_counts(&m, a);
        let a1 = deep_clone_solid(&mut m, a, None).expect("clone 1");
        let a2 = deep_clone_solid(&mut m, a, None).expect("clone 2");
        let t0 = Instant::now();
        let r = boolean_operation(&mut m, a1, a2, op, BooleanOptions::default());
        let _ = done.send(t0.elapsed());
        (a_counts, measure(&mut m, r, want))
    });
    let (elapsed, (a_counts, verdict)) = out.unwrap_or_else(|e| panic!("{e}"));
    assert!(
        elapsed <= BOOLEAN_BUDGET,
        "{name}: the boolean took {elapsed:?}, over the {BOOLEAN_BUDGET:?} budget ({verdict:?})"
    );
    let shape_name = format!("{shape:?}");
    match (op, verdict) {
        (BooleanOp::Difference, Verdict::Empty) => {}
        (
            BooleanOp::Union | BooleanOp::Intersection,
            Verdict::Solid {
                volume,
                want,
                sound,
                counts,
                detail,
            },
        ) => {
            assert!(
                (volume - want).abs() <= VOLUME_REL_TOL * want,
                "{name}: volume {volume} but A has {want} ({detail})"
            );
            assert!(sound, "{name}: result must certify sound ({detail})");
            // A ∪ A and A ∩ A are A: the same faces and edges, not A cut
            // along its own boundary into extra pieces.
            assert_eq!(
                counts, a_counts,
                "{name}: (faces, edges) of the result vs A ({detail})"
            );
        }
        (_, Verdict::Error(msg)) if allowed_refusal(&shape_name, &msg) => {}
        (_, v) => panic!("{name}: wrong answer {v:?} in {elapsed:?}"),
    }
}

macro_rules! self_cases {
    ($($test:ident: $shape:expr, $placed:expr, $op:expr;)*) => {
        $(
            #[test]
            fn $test() {
                self_case($shape, $placed, $op);
            }
        )*
    };
}

self_cases! {
    box_union_itself: Shape::Box, false, BooleanOp::Union;
    box_intersect_itself: Shape::Box, false, BooleanOp::Intersection;
    box_minus_itself: Shape::Box, false, BooleanOp::Difference;
    box_union_itself_placed: Shape::Box, true, BooleanOp::Union;
    box_intersect_itself_placed: Shape::Box, true, BooleanOp::Intersection;
    box_minus_itself_placed: Shape::Box, true, BooleanOp::Difference;

    cylinder_union_itself: Shape::Cylinder, false, BooleanOp::Union;
    cylinder_intersect_itself: Shape::Cylinder, false, BooleanOp::Intersection;
    cylinder_minus_itself: Shape::Cylinder, false, BooleanOp::Difference;
    cylinder_union_itself_placed: Shape::Cylinder, true, BooleanOp::Union;
    cylinder_intersect_itself_placed: Shape::Cylinder, true, BooleanOp::Intersection;
    cylinder_minus_itself_placed: Shape::Cylinder, true, BooleanOp::Difference;

    frustum_union_itself: Shape::Frustum, false, BooleanOp::Union;
    frustum_intersect_itself: Shape::Frustum, false, BooleanOp::Intersection;
    frustum_minus_itself: Shape::Frustum, false, BooleanOp::Difference;
    frustum_union_itself_placed: Shape::Frustum, true, BooleanOp::Union;
    frustum_intersect_itself_placed: Shape::Frustum, true, BooleanOp::Intersection;
    frustum_minus_itself_placed: Shape::Frustum, true, BooleanOp::Difference;

    pointed_cone_union_itself: Shape::PointedCone, false, BooleanOp::Union;
    pointed_cone_intersect_itself: Shape::PointedCone, false, BooleanOp::Intersection;
    pointed_cone_minus_itself: Shape::PointedCone, false, BooleanOp::Difference;
    pointed_cone_union_itself_placed: Shape::PointedCone, true, BooleanOp::Union;
    pointed_cone_intersect_itself_placed: Shape::PointedCone, true, BooleanOp::Intersection;
    pointed_cone_minus_itself_placed: Shape::PointedCone, true, BooleanOp::Difference;

    sphere_union_itself: Shape::Sphere, false, BooleanOp::Union;
    sphere_intersect_itself: Shape::Sphere, false, BooleanOp::Intersection;
    sphere_minus_itself: Shape::Sphere, false, BooleanOp::Difference;
    sphere_union_itself_placed: Shape::Sphere, true, BooleanOp::Union;
    sphere_intersect_itself_placed: Shape::Sphere, true, BooleanOp::Intersection;
    sphere_minus_itself_placed: Shape::Sphere, true, BooleanOp::Difference;

    torus_union_itself: Shape::Torus, false, BooleanOp::Union;
    torus_intersect_itself: Shape::Torus, false, BooleanOp::Intersection;
    torus_minus_itself: Shape::Torus, false, BooleanOp::Difference;
    torus_union_itself_placed: Shape::Torus, true, BooleanOp::Union;
    torus_intersect_itself_placed: Shape::Torus, true, BooleanOp::Intersection;
    torus_minus_itself_placed: Shape::Torus, true, BooleanOp::Difference;
}

// ---------------------------------------------------------------------------
// Partial coincidence: faces on the same surface over PART of their area.
// ---------------------------------------------------------------------------

/// Run a two-operand case built by `make`, expecting a sound solid of
/// `want_volume`.
fn partial_case<F>(name: &str, make: F, op: BooleanOp, want_volume: f64)
where
    F: FnOnce(&mut BRepModel) -> (SolidId, SolidId) + Send + 'static,
{
    let out = guarded(name, move |done| {
        let mut m = BRepModel::new();
        let (a, b) = make(&mut m);
        let t0 = Instant::now();
        let r = boolean_operation(&mut m, a, b, op, BooleanOptions::default());
        let _ = done.send(t0.elapsed());
        measure(&mut m, r, want_volume)
    });
    let (elapsed, verdict) = out.unwrap_or_else(|e| panic!("{e}"));
    assert!(
        elapsed <= BOOLEAN_BUDGET,
        "{name}: the boolean took {elapsed:?}, over the {BOOLEAN_BUDGET:?} budget ({verdict:?})"
    );
    match verdict {
        Verdict::Solid {
            volume,
            want,
            sound,
            detail,
            ..
        } => {
            assert!(
                (volume - want).abs() <= VOLUME_REL_TOL * want,
                "{name}: volume {volume}, expected {want} ({detail})"
            );
            assert!(sound, "{name}: result must certify sound ({detail})");
        }
        v => panic!("{name}: wrong answer {v:?} in {elapsed:?}"),
    }
}

/// Frustum volume between radii `r0` and `r1` over height `h`.
fn frustum_volume(r0: f64, r1: f64, h: f64) -> f64 {
    std::f64::consts::PI * h * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0
}

/// Two frustums of ONE cone (apex (0,0,5), half-angle atan(3/5)): the first
/// spans z ∈ [0, 4], the second z ∈ [−5, 2]. Their lateral faces lie on the
/// same cone over z ∈ [0, 2] only. The union is the frustum z ∈ [−5, 4].
fn coaxial_frustums(m: &mut BRepModel, frame: Option<Matrix4>) -> (SolidId, SolidId) {
    let a = sid(TopologyBuilder::new(m)
        .create_cone_3d(Point3::ORIGIN, Vector3::Z, 3.0, 0.6, 4.0)
        .expect("cone a"));
    let b = sid(TopologyBuilder::new(m)
        .create_cone_3d(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 6.0, 1.8, 7.0)
        .expect("cone b"));
    place(m, a, frame);
    place(m, b, frame);
    (a, b)
}

#[test]
fn cone_union_a_longer_cone_on_the_same_surface() {
    partial_case(
        "frustum ∪ longer frustum of the same cone",
        |m| coaxial_frustums(m, None),
        BooleanOp::Union,
        frustum_volume(6.0, 0.6, 9.0),
    );
}

#[test]
fn cone_union_a_longer_cone_on_the_same_surface_placed() {
    partial_case(
        "frustum ∪ longer frustum of the same cone (placed)",
        |m| coaxial_frustums(m, Some(oblique())),
        BooleanOp::Union,
        frustum_volume(6.0, 0.6, 9.0),
    );
}

#[test]
fn pointed_cone_union_a_longer_pointed_cone_with_the_same_apex() {
    // Apex (0,0,5) shared; the short cone's lateral lies wholly on the long
    // cone's. The union is the long cone.
    partial_case(
        "pointed cone ∪ longer pointed cone, same apex and angle",
        |m| {
            let a = sid(TopologyBuilder::new(m)
                .create_cone_3d(Point3::ORIGIN, Vector3::Z, 3.0, 0.0, 5.0)
                .expect("cone a"));
            let b = sid(TopologyBuilder::new(m)
                .create_cone_3d(Point3::new(0.0, 0.0, -5.0), Vector3::Z, 6.0, 0.0, 10.0)
                .expect("cone b"));
            (a, b)
        },
        BooleanOp::Union,
        std::f64::consts::PI * 36.0 * 10.0 / 3.0,
    );
}

/// Volume of the spherical cap of height `h` on a sphere of radius `r`.
fn cap_volume(r: f64, h: f64) -> f64 {
    std::f64::consts::PI * h * h * (3.0 * r - h) / 3.0
}

#[test]
fn sphere_cap_union_the_full_sphere() {
    // Cap = sphere(r=3) minus the box z ∈ [−4, 1] (a 10×10×10 box centred at
    // (0,0,−4)... see below); the cap's spherical face lies on the full
    // sphere's surface. Cap ∪ sphere = sphere.
    let r = 3.0;
    partial_case(
        "sphere cap ∪ the full sphere",
        move |m| {
            let s = sid(TopologyBuilder::new(m)
                .create_sphere_3d(Point3::ORIGIN, r)
                .expect("sphere"));
            let tool = sid(TopologyBuilder::new(m)
                .create_box_3d(10.0, 10.0, 10.0)
                .expect("box"));
            // Box centred at the origin spans z ∈ [−5, 5]; move it down so its
            // top is the plane z = 1.
            place(m, tool, Some(Matrix4::translation(0.0, 0.0, -4.0)));
            let cap =
                boolean_operation(m, s, tool, BooleanOp::Difference, BooleanOptions::default())
                    .expect("sphere − box = cap");
            let full = sid(TopologyBuilder::new(m)
                .create_sphere_3d(Point3::ORIGIN, r)
                .expect("sphere 2"));
            (cap, full)
        },
        BooleanOp::Union,
        4.0 / 3.0 * std::f64::consts::PI * r * r * r,
    );
}

#[test]
fn sphere_cap_intersect_the_full_sphere_is_the_cap() {
    let r = 3.0;
    partial_case(
        "sphere cap ∩ the full sphere",
        move |m| {
            let s = sid(TopologyBuilder::new(m)
                .create_sphere_3d(Point3::ORIGIN, r)
                .expect("sphere"));
            let tool = sid(TopologyBuilder::new(m)
                .create_box_3d(10.0, 10.0, 10.0)
                .expect("box"));
            place(m, tool, Some(Matrix4::translation(0.0, 0.0, -4.0)));
            let cap =
                boolean_operation(m, s, tool, BooleanOp::Difference, BooleanOptions::default())
                    .expect("sphere − box = cap");
            let full = sid(TopologyBuilder::new(m)
                .create_sphere_3d(Point3::ORIGIN, r)
                .expect("sphere 2"));
            (cap, full)
        },
        BooleanOp::Intersection,
        cap_volume(r, r - 1.0),
    );
}

fn shifted_cylinders(m: &mut BRepModel, frame: Option<Matrix4>) -> (SolidId, SolidId) {
    let a = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 2.0, 5.0)
        .expect("cylinder a"));
    let b = sid(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(0.0, 0.0, 2.0), Vector3::Z, 2.0, 5.0)
        .expect("cylinder b"));
    place(m, a, frame);
    place(m, b, frame);
    (a, b)
}

#[test]
fn cylinder_union_a_coaxial_cylinder_shifted_along_its_axis() {
    partial_case(
        "cylinder ∪ the same cylinder shifted along its axis",
        |m| shifted_cylinders(m, None),
        BooleanOp::Union,
        std::f64::consts::PI * 4.0 * 7.0,
    );
}

#[test]
fn cylinder_union_a_coaxial_cylinder_shifted_along_its_axis_placed() {
    partial_case(
        "cylinder ∪ the same cylinder shifted along its axis (placed)",
        |m| shifted_cylinders(m, Some(oblique())),
        BooleanOp::Union,
        std::f64::consts::PI * 4.0 * 7.0,
    );
}

// ---------------------------------------------------------------------------
// The general marcher's work bound.
// ---------------------------------------------------------------------------

/// Two identical tori handed straight to the general marcher: every point is
/// on both, so the marcher must refuse -- typed, and quickly -- not walk.
/// (The marcher's step/branch/iteration bounds are proven by its own unit
/// tests, which hand it a deliberately tiny budget: identical surfaces are
/// refused at seeding and never reach them.)
#[test]
fn the_marcher_refuses_two_identical_tori_quickly() {
    use geometry_engine::math::surface_intersection::intersect_surfaces;
    use geometry_engine::primitives::surface::Torus;
    let out = guarded("marcher: torus × the same torus", |done| {
        let t = Torus::new(
            Point3::new(1.0, 2.0, 3.0),
            Vector3::new(0.0, 0.6, 0.8),
            5.0,
            1.0,
        )
        .expect("torus");
        let t0 = Instant::now();
        let r = intersect_surfaces(&t, &t.clone(), &Tolerance::default());
        let _ = done.send(t0.elapsed());
        match r {
            Ok(curves) => {
                Verdict::Error(format!("returned {} curve(s), not a refusal", curves.len()))
            }
            Err(e) => Verdict::Error(format!("REFUSED: {e}")),
        }
    });
    let (elapsed, verdict) = out.unwrap_or_else(|e| panic!("{e}"));
    assert!(
        elapsed <= BOOLEAN_BUDGET,
        "the marcher took {elapsed:?} ({verdict:?})"
    );
    match verdict {
        Verdict::Error(msg)
            if msg.starts_with("REFUSED: ") && msg.contains("surfaces coincide over an area") => {}
        v => panic!("the marcher must refuse the shared patch, typed, got {v:?}"),
    }
}

/// Two identical NURBS patches (a doubly curved bicubic) handed to the general
/// marcher: the same refusal.
#[test]
fn the_marcher_refuses_two_identical_nurbs_patches_quickly() {
    use geometry_engine::math::nurbs::NurbsSurface;
    use geometry_engine::math::surface_intersection::intersect_surfaces;
    use geometry_engine::primitives::surface::GeneralNurbsSurface;
    let out = guarded("marcher: NURBS patch × the same patch", |done| {
        let n = 4;
        let mut cps = Vec::new();
        for i in 0..n {
            let mut row = Vec::new();
            for j in 0..n {
                let (x, y) = (i as f64 * 2.0, j as f64 * 2.0);
                row.push(Point3::new(
                    x,
                    y,
                    0.3 * (x - 3.0).powi(2) - 0.2 * (y - 3.0).powi(2),
                ));
            }
            cps.push(row);
        }
        let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let nurbs = NurbsSurface::new(cps, vec![vec![1.0; n]; n], knots.clone(), knots, 3, 3)
            .expect("patch");
        let s = GeneralNurbsSurface { nurbs };
        let s2 = GeneralNurbsSurface {
            nurbs: s.nurbs.clone(),
        };
        let t0 = Instant::now();
        let r = intersect_surfaces(&s, &s2, &Tolerance::default());
        let _ = done.send(t0.elapsed());
        match r {
            Ok(curves) => {
                Verdict::Error(format!("returned {} curve(s), not a refusal", curves.len()))
            }
            Err(e) => Verdict::Error(format!("REFUSED: {e}")),
        }
    });
    let (elapsed, verdict) = out.unwrap_or_else(|e| panic!("{e}"));
    assert!(
        elapsed <= BOOLEAN_BUDGET,
        "the marcher took {elapsed:?} ({verdict:?})"
    );
    match verdict {
        Verdict::Error(msg)
            if msg.starts_with("REFUSED: ") && msg.contains("surfaces coincide over an area") => {}
        v => panic!("the marcher must refuse the shared patch, typed, got {v:?}"),
    }
}
