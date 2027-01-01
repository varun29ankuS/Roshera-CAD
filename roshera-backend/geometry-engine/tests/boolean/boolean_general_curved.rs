// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d1: the general boolean end to end on a box against a cylinder
//! and against a ball, judged as the suite judges a result: the
//! certificate's solidity flags, the exact boundary integral labelled so,
//! volume and area to 1e-9 of closed forms computed here from the operands'
//! sizes, and the bodies and voids the peer-body contract lays out.
//!
//! Every case runs unrotated (the operands axis-aligned, as the suite
//! places them) and turned about a direction off every axis.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

use BooleanOp::{Difference as Diff, Intersection as Inter, Union};

/// The poses the whole configuration is placed in.
fn poses() -> Vec<(&'static str, Matrix4)> {
    let turned = Matrix4::rotation_axis(
        Point3::new(5.0, 5.0, 5.0),
        Vector3::new(0.3, -0.7, 0.5),
        0.83,
    )
    .unwrap();
    let moved = Matrix4::from_translation(&Vector3::new(-12.5, 3.25, 40.0))
        * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(-0.6, 0.2, 0.9), 2.1).unwrap();
    vec![
        ("unrotated", Matrix4::IDENTITY),
        ("turned", turned),
        ("turned and moved", moved),
    ]
}

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The box from `lo` to `hi`, placed by `pose`.
fn boxed(m: &mut BRepModel, pose: Matrix4, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    let centre = Vector3::new(
        0.5 * (lo[0] + hi[0]),
        0.5 * (lo[1] + hi[1]),
        0.5 * (lo[2] + hi[2]),
    );
    transform_solid(
        m,
        id,
        pose * Matrix4::from_translation(&centre),
        TransformOptions::default(),
    )
    .unwrap();
    id
}

/// The cylinder of radius `r` along z from `base` up `h`, placed by `pose`.
fn cylinder(m: &mut BRepModel, pose: Matrix4, base: Point3, r: f64, h: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(base, Vector3::Z, r, h)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// The ball of radius `r` about `c`, placed by `pose`.
fn ball(m: &mut BRepModel, pose: Matrix4, c: Point3, r: f64) -> u32 {
    let id = solid(TopologyBuilder::new(m).create_sphere_3d(c, r).unwrap());
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// What a result must be.
struct Want {
    volume: f64,
    area: f64,
    bodies: usize,
    voids: usize,
}

/// `op` of the operands `make` builds, in a fresh model: the result checked
/// against `want`, or `None` where the result must be empty.
fn check(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    op: BooleanOp,
    want: Option<Want>,
    failures: &mut Vec<String>,
) {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
    let Some(want) = want else {
        if !matches!(r, Err(GeneralBooleanError::EmptyResult)) {
            failures.push(format!("{name} {op:?}: want the empty solid, got {r:?}"));
        }
        return;
    };
    let id = match r {
        Ok(id) => id,
        Err(e) => {
            failures.push(format!("{name} {op:?}: refused: {e}"));
            return;
        }
    };
    let c = m.certify_solid(id);
    let flags = [
        (c.brep_valid, "B-rep validation failed"),
        (c.watertight, "not watertight"),
        (c.manifold, "not manifold"),
        (c.oriented, "inconsistently oriented"),
        (c.shells_outward, "a shell faces inward"),
        (c.self_intersection_free, "self-intersecting"),
        (c.topology.consistent.is_sound(), "topology inconsistent"),
    ];
    for (ok, what) in flags {
        if !ok {
            failures.push(format!("{name} {op:?}: {what} {:?}", c.errors));
        }
    }
    let s = m.solids.get(id).unwrap();
    let (bodies, voids) = (1 + s.peer_shells.len(), s.inner_shells.len());
    if (bodies, voids) != (want.bodies, want.voids) {
        failures.push(format!(
            "{name} {op:?}: {bodies} bodies and {voids} voids, want {} and {}",
            want.bodies, want.voids
        ));
    }
    let Some(r) = m.mass_properties_for(id) else {
        failures.push(format!("{name} {op:?}: not measured"));
        return;
    };
    // The exact boundary integral, or (a result of planes alone) the exact
    // polyhedron sum: never the mesh.
    let exact = matches!(r.method, MassPropertiesMethod::Analytical)
        && matches!(
            r.provenance.volume,
            Exactness::Exact
                | Exactness::Approximate {
                    method: MassPropMethod::AnalyticQuadrature,
                    ..
                }
        );
    if !exact {
        failures.push(format!(
            "{name} {op:?}: measured by {:?} ({:?}), not the exact boundary integral",
            r.method, r.provenance.volume
        ));
    }
    let rel = |got: f64, want: f64| (got - want).abs() / want;
    if rel(r.volume, want.volume) > 1e-9 || rel(r.surface_area, want.area) > 1e-9 {
        failures.push(format!(
            "{name} {op:?}: volume {} want {} (rel {:.2e}), area {} want {} (rel {:.2e})",
            r.volume,
            want.volume,
            rel(r.volume, want.volume),
            r.surface_area,
            want.area,
            rel(r.surface_area, want.area)
        ));
    }
}

fn want(volume: f64, area: f64, bodies: usize, voids: usize) -> Option<Want> {
    Some(Want {
        volume,
        area,
        bodies,
        voids,
    })
}

/// A box [0, 10]³ and a cylinder of radius 2 along z through it, from
/// z = −1 to 11: the bore, the plug, the box with stubs, and the stubs.
#[test]
fn a_box_and_a_cylinder_through_it() {
    let mut failures = Vec::new();
    let (s, r, over) = (10.0, 2.0, 1.0);
    let disc = PI * r * r;
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [0.0; 3], [s; 3]),
                cylinder(m, pose, Point3::new(5.0, 5.0, -over), r, s + 2.0 * over),
            )
        };
        let name = format!("box and cylinder, {pose_name}");
        let side = 2.0 * PI * r;
        check(
            &name,
            &make,
            Diff,
            want(
                s * s * s - disc * s,
                6.0 * s * s - 2.0 * disc + side * s,
                1,
                0,
            ),
            &mut failures,
        );
        check(
            &name,
            &make,
            Union,
            want(
                s * s * s + disc * 2.0 * over,
                6.0 * s * s + side * 2.0 * over,
                1,
                0,
            ),
            &mut failures,
        );
        check(
            &name,
            &make,
            Inter,
            want(disc * s, side * s + 2.0 * disc, 1, 0),
            &mut failures,
        );
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        check(
            &name,
            &flip,
            Diff,
            want(disc * 2.0 * over, 2.0 * (side * over + 2.0 * disc), 2, 0),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A box [0, 10]³ less a cylinder of radius 1.5 through it at 30° to its
/// axis: elliptic ends on two faces.
#[test]
fn a_box_less_a_slanted_bore() {
    let mut failures = Vec::new();
    let (s, r, tilt) = (10.0_f64, 1.5_f64, PI / 6.0);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            let slant =
                Matrix4::from_translation(&Vector3::new(5.0, 5.0, 5.0)) * Matrix4::rotation_y(tilt);
            (
                boxed(m, pose, [0.0; 3], [s; 3]),
                cylinder(m, pose * slant, Point3::new(0.0, 0.0, -8.0), r, 16.0),
            )
        };
        let c = tilt.cos();
        let length = s / c;
        check(
            &format!("box less a slanted bore, {pose_name}"),
            &make,
            Diff,
            want(
                s * s * s - PI * r * r * length,
                6.0 * s * s - 2.0 * PI * r * (r / c) + 2.0 * PI * r * length,
                1,
                0,
            ),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball of radius 5 about the origin and a box above the plane z = 2 (the
/// suite's sphere-and-half-space): a cap cut off by one face.
#[test]
fn a_ball_and_a_half_space() {
    let mut failures = Vec::new();
    let (big, h, side, top) = (5.0_f64, 2.0_f64, 30.0_f64, 20.0_f64);
    let cap_h = big - h;
    let cap_v = PI * cap_h * cap_h * (3.0 * big - cap_h) / 3.0;
    let cap_a = 2.0 * PI * big * cap_h;
    let disc = PI * (big * big - h * h);
    let ball_v = 4.0 / 3.0 * PI * big.powi(3);
    let ball_a = 4.0 * PI * big * big;
    let box_v = side * side * top;
    let box_a = 2.0 * side * side + 4.0 * side * top;
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::ORIGIN, big),
                boxed(
                    m,
                    pose,
                    [-side / 2.0, -side / 2.0, h],
                    [side / 2.0, side / 2.0, h + top],
                ),
            )
        };
        let name = format!("ball and half-space, {pose_name}");
        check(
            &name,
            &make,
            Diff,
            want(ball_v - cap_v, ball_a - cap_a + disc, 1, 0),
            &mut failures,
        );
        check(
            &name,
            &make,
            Inter,
            want(cap_v, cap_a + disc, 1, 0),
            &mut failures,
        );
        check(
            &name,
            &make,
            Union,
            want(box_v + ball_v - cap_v, box_a - disc + ball_a - cap_a, 1, 0),
            &mut failures,
        );
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        check(
            &name,
            &flip,
            Diff,
            want(box_v - cap_v, box_a - disc + cap_a, 1, 0),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball inside a box (a void), and a ball apart from a box (two bodies).
#[test]
fn a_ball_inside_a_box_and_a_ball_apart_from_one() {
    let mut failures = Vec::new();
    let r = 2.0_f64;
    let (ball_v, ball_a) = (4.0 / 3.0 * PI * r.powi(3), 4.0 * PI * r * r);
    for (pose_name, pose) in poses() {
        let inside = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [0.0; 3], [10.0; 3]),
                ball(m, pose, Point3::new(5.0, 5.0, 5.0), r),
            )
        };
        let name = format!("ball inside a box, {pose_name}");
        check(
            &name,
            &inside,
            Diff,
            want(1000.0 - ball_v, 600.0 + ball_a, 1, 1),
            &mut failures,
        );
        check(
            &name,
            &inside,
            Union,
            want(1000.0, 600.0, 1, 0),
            &mut failures,
        );
        check(
            &name,
            &inside,
            Inter,
            want(ball_v, ball_a, 1, 0),
            &mut failures,
        );
        let apart = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [0.0; 3], [2.0; 3]),
                ball(m, pose, Point3::new(5.0, 5.0, 5.0), r),
            )
        };
        let name = format!("ball apart from a box, {pose_name}");
        check(
            &name,
            &apart,
            Union,
            want(8.0 + ball_v, 24.0 + ball_a, 2, 0),
            &mut failures,
        );
        check(&name, &apart, Inter, None, &mut failures);
        check(&name, &apart, Diff, want(8.0, 24.0, 1, 0), &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cylinder crossed by a torus (their axes square): the cut has no closed
/// form and is solved. The three results add up. (Until M13 this pair was
/// refused, and this test held the refusal.)
#[test]
fn a_cylinder_crossed_by_a_ring_adds_up() {
    let volume = |op: BooleanOp| {
        let mut m = BRepModel::new();
        let (a, b) = rod_and_ring(&mut m, 1.0, Point3::ORIGIN);
        let id = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        assert!(m.certify_solid(id).is_sound(), "{op:?}");
        m.calculate_solid_volume(id).unwrap()
    };
    let (rod, ring) = (10.0 * PI, 2.0 * PI * PI * 0.09);
    let (u, i, d) = (volume(Union), volume(Inter), volume(Diff));
    assert!(i > 0.0 && i < ring, "{i}");
    assert!((u + i - rod - ring).abs() < 1e-9 * rod, "{u} + {i}");
    assert!((d + i - rod).abs() < 1e-9 * rod, "{d} + {i}");
}

/// A cylinder up the z axis and a ring of radius 1 and tube 0.3 about y, `at`.
fn rod_and_ring(m: &mut BRepModel, r: f64, at: Point3) -> (u32, u32) {
    let a = cylinder(m, Matrix4::IDENTITY, Point3::new(0.0, 0.0, -5.0), r, 10.0);
    let b = solid(
        TopologyBuilder::new(m)
            .create_torus_3d(Point3::ORIGIN, Vector3::Z, 1.0, 0.3)
            .unwrap(),
    );
    let to = Matrix4::from_translation(&(at - Point3::ORIGIN)) * Matrix4::rotation_x(PI / 2.0);
    transform_solid(m, b, to, TransformOptions::default()).unwrap();
    (a, b)
}

/// A thinner cylinder within the ring's tube, its far line touching the tube's
/// outermost point: across, the cylinder is the rounder of the two, and along,
/// the ring is, so they cross there as well, along two curves through one
/// point. What they share, by quadrature over the cylinder's end of how far
/// along it the ring reaches.
#[test]
fn a_cylinder_and_a_ring_whose_cut_crosses_itself() {
    const SHARED: f64 = 0.156_489_391_08;
    let (rod, ring) = (0.4 * PI, 2.0 * PI * PI * 0.09);
    for (op, turned, want) in [
        (Union, false, rod + ring - SHARED),
        (Inter, false, SHARED),
        (Diff, false, rod - SHARED),
        (Diff, true, ring - SHARED),
    ] {
        let mut m = BRepModel::new();
        let (a, b) = rod_and_ring(&mut m, 0.2, Point3::new(-1.1, 0.0, 0.0));
        let (a, b) = if turned { (b, a) } else { (a, b) };
        let id = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?} {turned}: {e}"));
        let c = m.certify_solid(id);
        assert!(c.is_sound(), "{op:?} {turned}: {c:?}");
        let got = m.calculate_solid_volume(id).unwrap();
        assert!(
            (got - want).abs() < 1e-8,
            "{op:?} {turned}: {got} for {want}"
        );
    }
}

/// Two equal cylinders on one axis but for less than a point is held to, as coordinates
/// that have been rounded leave them: end to end or one reaching into the other, their
/// sides are one surface.
#[test]
fn cylinders_nearly_on_one_axis() {
    const R: f64 = 5.0;
    let area = PI * R * R;
    for (pose_name, pose) in poses() {
        for aside in [1e-8, 6e-8] {
            for (low, op, high) in [
                (4.0, Union, 10.0),
                (3.0, Union, 9.0),
                (3.0, Inter, 1.0),
                (3.0, Diff, 3.0),
            ] {
                let what = format!("{pose_name}, {aside:e} aside from {low}, {op:?}");
                let mut m = BRepModel::new();
                let a = cylinder(&mut m, pose, Point3::ORIGIN, R, 4.0);
                let b = cylinder(&mut m, pose, Point3::new(aside, 0.0, low), R, 6.0);
                let id = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                let c = m.certify_solid(id);
                assert!(c.is_sound(), "{what}: {c:?}");
                let (got, want) = (m.calculate_solid_volume(id).unwrap(), area * high);
                assert!((got - want).abs() < 1e-5, "{what}: {got} for {want}");
            }
        }
    }
}

/// A cylinder lying on a box's top face, touching it along a line: the
/// contact cuts nothing. A union is two bodies, each with its own copy of
/// the line; an intersection is empty; each difference is its minuend.
#[test]
fn a_cylinder_lying_on_a_box_touches_it_along_a_line() {
    let mut failures = Vec::new();
    let (r, len) = (2.0_f64, 12.0_f64);
    let (cyl_v, cyl_a) = (PI * r * r * len, 2.0 * PI * r * len + 2.0 * PI * r * r);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            // Along +x, its seam turned to the top: the certificate's mesh
            // count of bodies reads a few mesh vertices of each body inside
            // or outside the other, and one ON the other (a seam vertex on
            // the contact line) reads half a turn, which it does not decide
            // (`topology_consistent = not_run`): a limit of that count, not
            // of this result.
            let lie = Matrix4::from_translation(&Vector3::new(-1.0, 5.0, 10.0 + r))
                * Matrix4::rotation_x(PI)
                * Matrix4::rotation_y(PI / 2.0);
            (
                boxed(m, pose, [0.0; 3], [10.0; 3]),
                cylinder(m, pose * lie, Point3::ORIGIN, r, len),
            )
        };
        let name = format!("cylinder on a box, {pose_name}");
        check(
            &name,
            &make,
            Union,
            want(1000.0 + cyl_v, 600.0 + cyl_a, 2, 0),
            &mut failures,
        );
        check(&name, &make, Inter, None, &mut failures);
        check(&name, &make, Diff, want(1000.0, 600.0, 1, 0), &mut failures);
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        check(&name, &flip, Diff, want(cyl_v, cyl_a, 1, 0), &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cylinder inside a box touching one of its walls along a line (the
/// suite's void touching the skin): the box less it is one body with a void
/// that keeps its own copy of the line.
#[test]
fn a_void_touching_the_skin_along_a_line() {
    let mut failures = Vec::new();
    let (r, h) = (2.0_f64, 6.0_f64);
    let (cyl_v, cyl_a) = (PI * r * r * h, 2.0 * PI * r * h + 2.0 * PI * r * r);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [0.0; 3], [10.0; 3]),
                cylinder(m, pose, Point3::new(5.0, r, 2.0), r, h),
            )
        };
        let name = format!("void touching the skin, {pose_name}");
        check(
            &name,
            &make,
            Diff,
            want(1000.0 - cyl_v, 600.0 + cyl_a, 1, 1),
            &mut failures,
        );
        check(&name, &make, Inter, want(cyl_v, cyl_a, 1, 0), &mut failures);
        check(
            &name,
            &make,
            Union,
            want(1000.0, 600.0, 1, 0),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same cylinder with its seam turned onto the contact line: the box's
/// side planes cut the seam there, and the vertices that leaves on a
/// straight seam are dropped on both of its sides in the cylinder's one
/// loop. Each difference is its minuend. (The union is left out: its two
/// bodies touch at the seam's mesh vertices, which the certificate's mesh
/// count of bodies cannot decide; see the test above.)
#[test]
fn a_cylinder_lying_on_a_box_with_its_seam_on_the_contact() {
    let mut failures = Vec::new();
    let (r, len) = (2.0_f64, 12.0_f64);
    let (cyl_v, cyl_a) = (PI * r * r * len, 2.0 * PI * r * len + 2.0 * PI * r * r);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            let lie = Matrix4::from_translation(&Vector3::new(-1.0, 5.0, 10.0 + r))
                * Matrix4::rotation_y(PI / 2.0);
            (
                boxed(m, pose, [0.0; 3], [10.0; 3]),
                cylinder(m, pose * lie, Point3::ORIGIN, r, len),
            )
        };
        let name = format!("cylinder on a box, seam on the contact, {pose_name}");
        check(&name, &make, Diff, want(1000.0, 600.0, 1, 0), &mut failures);
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        check(&name, &flip, Diff, want(cyl_v, cyl_a, 1, 0), &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball shaved by a box face a hair below its top (the suite's
/// sphere-shaved-by-a-hair, case sphere-shaved-317f1133cf107344): the ball
/// less the shaving and the union are measured by the exact boundary
/// integral, which puts one pole at the face's recorded point and the
/// other opposite, both clear of the tiny rim. (The shaving itself is a cap
/// too small for any pole to clear its rim, and is measured from the mesh.)
#[test]
fn a_ball_shaved_by_a_hair() {
    let mut failures = Vec::new();
    let r = 5.7960865625990605_f64;
    let low = 5.795506953942801_f64;
    let (side, top) = (34.77651937559436_f64, 11.592752733854379_f64);
    let h = r - low;
    let (cap_v, cap_a) = (PI * h * h * (3.0 * r - h) / 3.0, 2.0 * PI * r * h);
    let disc = PI * (r * r - low * low);
    let (ball_v, ball_a) = (4.0 / 3.0 * PI * r.powi(3), 4.0 * PI * r * r);
    let (box_v, box_a) = (side * side * top, 2.0 * side * side + 4.0 * side * top);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::ORIGIN, r),
                boxed(
                    m,
                    pose,
                    [-side / 2.0, -side / 2.0, low],
                    [side / 2.0, side / 2.0, low + top],
                ),
            )
        };
        let name = format!("ball shaved by a hair, {pose_name}");
        check(
            &name,
            &make,
            Diff,
            want(ball_v - cap_v, ball_a - cap_a + disc, 1, 0),
            &mut failures,
        );
        check(
            &name,
            &make,
            Union,
            want(box_v + ball_v - cap_v, box_a - disc + ball_a - cap_a, 1, 0),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Whether `r` is the typed refusal of a contact the general boolean does
/// not take yet, with the model left as it was: the operands still there,
/// nothing else written.
fn refused_untouched(
    name: &str,
    op: BooleanOp,
    r: &Result<u32, GeneralBooleanError>,
    m: &BRepModel,
    operands: (u32, u32),
    solids_before: usize,
    failures: &mut Vec<String>,
) {
    if !matches!(r, Err(GeneralBooleanError::UnsupportedContact(_))) {
        failures.push(format!("{name} {op:?}: want UnsupportedContact, got {r:?}"));
        return;
    }
    if m.solids.len() != solids_before
        || m.solids.get(operands.0).is_none()
        || m.solids.get(operands.1).is_none()
    {
        failures.push(format!("{name} {op:?}: refused, but the model was changed"));
    }
}

/// A plane a hair clear of a cylinder or a ball, with the line or point of
/// nearest approach well inside the plane's face: nothing lies between
/// them to hold, so the operands are apart there and every operation is
/// answered exactly (the suite's hole-a-hair-from-breaking-through, rod
/// still inside the block). A refusal here gives up answers the general
/// boolean gets right.
#[test]
fn a_plane_a_hair_clear_of_a_curved_face_is_answered_exactly() {
    let mut failures = Vec::new();
    let disc = PI * 25.0;
    for g in [5e-8_f64, 1e-6] {
        for (pose_name, pose) in poses() {
            // A block 20 × 20 × 10 and a rod of radius 5 through it whose
            // wall passes g inside the face x = 0.
            let make = move |m: &mut BRepModel| {
                (
                    boxed(m, pose, [0.0; 3], [20.0, 20.0, 10.0]),
                    cylinder(m, pose, Point3::new(5.0 + g, 10.0, -1.0), 5.0, 12.0),
                )
            };
            let name = format!("rod {g:e} inside a block's face, {pose_name}");
            let side = 10.0 * PI;
            check(
                &name,
                &make,
                Diff,
                want(4000.0 - 10.0 * disc, 1600.0 + 2.0 * disc, 1, 0),
                &mut failures,
            );
            check(
                &name,
                &make,
                Union,
                want(4000.0 + 2.0 * disc, 1600.0 + 2.0 * side, 1, 0),
                &mut failures,
            );
            check(
                &name,
                &make,
                Inter,
                want(10.0 * disc, 10.0 * side + 2.0 * disc, 1, 0),
                &mut failures,
            );
            let flip = move |m: &mut BRepModel| {
                let (a, b) = make(m);
                (b, a)
            };
            check(
                &name,
                &flip,
                Diff,
                want(2.0 * disc, 2.0 * (side + 2.0 * disc), 2, 0),
                &mut failures,
            );
        }
    }
    let (ball_v, ball_a) = (500.0 / 3.0 * PI, 100.0 * PI);
    let h = 3.0 - 5e-8;
    let (box_v, box_a) = (36.0 * h, 72.0 + 24.0 * h);
    for (pose_name, pose) in poses() {
        // A box's floor 5e-8 above the top of a ball of radius 5.
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::ORIGIN, 5.0),
                boxed(m, pose, [-3.0, -3.0, 5.0 + 5e-8], [3.0, 3.0, 8.0]),
            )
        };
        let name = format!("box a hair above a ball, {pose_name}");
        check(
            &name,
            &make,
            Union,
            want(ball_v + box_v, ball_a + box_a, 2, 0),
            &mut failures,
        );
        check(&name, &make, Inter, None, &mut failures);
        check(
            &name,
            &make,
            Diff,
            want(ball_v, ball_a, 1, 0),
            &mut failures,
        );
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        check(&name, &flip, Diff, want(box_v, box_a, 1, 0), &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball and a cylinder inscribed in a box, each touching its walls: the
/// box less either is a box with a void touching its skin at points or
/// along lines, which the general boolean does not split the walls along
/// (a tangent contact cuts nothing). Such a result is checked before it is
/// returned: it comes back a sound solid, or it is refused with its type
/// and nothing is written; never an unsound solid.
#[test]
fn a_tangent_contact_returns_a_sound_solid_or_a_refusal() {
    let mut failures = Vec::new();
    type Make = Box<dyn Fn(&mut BRepModel, Matrix4) -> (u32, u32)>;
    let cases: Vec<(&str, Make)> = vec![
        (
            "ball inscribed in a box",
            Box::new(|m: &mut BRepModel, pose: Matrix4| {
                (
                    boxed(m, pose, [0.0; 3], [10.0; 3]),
                    ball(m, pose, Point3::new(5.0, 5.0, 5.0), 5.0),
                )
            }),
        ),
        (
            "cylinder inscribed in a box",
            Box::new(|m: &mut BRepModel, pose: Matrix4| {
                (
                    boxed(m, pose, [0.0; 3], [10.0; 3]),
                    cylinder(m, pose, Point3::new(5.0, 5.0, 1.0), 5.0, 8.0),
                )
            }),
        ),
    ];
    for (case, make) in &cases {
        for (pose_name, pose) in poses() {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m, pose);
            let before = m.solids.len();
            let r = boolean_general::boolean(&mut m, a, b, Diff, BooleanOptions::default());
            let name = format!("{case}, {pose_name}");
            match r {
                Ok(id) => {
                    let c = m.certify_solid(id);
                    let flags = [
                        (c.brep_valid, "B-rep validation failed"),
                        (c.watertight, "not watertight"),
                        (c.manifold, "not manifold"),
                        (c.oriented, "inconsistently oriented"),
                        (c.shells_outward, "a shell faces inward"),
                        (c.self_intersection_free, "self-intersecting"),
                        (c.topology.consistent.is_sound(), "topology inconsistent"),
                    ];
                    for (ok, what) in flags {
                        if !ok {
                            failures.push(format!("{name}: returned, but {what}"));
                        }
                    }
                }
                Err(_) => {
                    refused_untouched(&name, Diff, &r, &m, (a, b), before, &mut failures);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
