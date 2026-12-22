// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d2: the general boolean end to end on two curved operands --
//! cylinder against cylinder, sphere against sphere, sphere against
//! cylinder -- judged as the suite judges a result: the certificate's
//! solidity flags, the exact boundary integral labelled so, volume and area
//! to 1e-9 of closed forms computed here from the operands' sizes, and the
//! bodies and voids the peer-body contract lays out.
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
    // Relative, with a floor of 1 mm³ / mm²: a piece a hair thick (the cap
    // a ball pokes out of another by) is held to 1e-9 mm³, the rounding of
    // boundary integrals over parts of a few mm, not to 1e-9 of itself.
    let rel = |got: f64, want: f64| (got - want).abs() / want.abs().max(1.0);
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

/// The cylinder of radius `r` along unit `axis` from `base` for `h`, placed
/// by `pose`.
fn rod(m: &mut BRepModel, pose: Matrix4, base: Point3, axis: Vector3, r: f64, h: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(base, axis, r, h)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// `want` for `op` of the operands, both ways round for a difference.
fn all_ops(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    wants: [Option<Want>; 4],
    failures: &mut Vec<String>,
) {
    let [u, i, ab, ba] = wants;
    check(name, make, Union, u, failures);
    check(name, make, Inter, i, failures);
    check(name, make, Diff, ab, failures);
    let flip = |m: &mut BRepModel| {
        let (a, b) = make(m);
        (b, a)
    };
    check(&format!("{name} (b - a)"), &flip, Diff, ba, failures);
}

/// Coaxial cylinders of radii 2 (z 0..10) and 1 (z -2..12): the thin one
/// runs through the thick one's caps; no two curved faces meet.
#[test]
fn coaxial_cylinders_of_two_radii() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), 2.0, 10.0),
                cylinder(m, pose, Point3::new(0.0, 0.0, -2.0), 1.0, 14.0),
            )
        };
        all_ops(
            &format!("coaxial r 2 and 1, {pose_name}"),
            &make,
            [
                want(44.0 * PI, 56.0 * PI, 1, 0),
                want(10.0 * PI, 22.0 * PI, 1, 0),
                want(30.0 * PI, 66.0 * PI, 1, 0),
                want(4.0 * PI, 12.0 * PI, 2, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Coaxial cylinders of one radius 2, z 0..10 and 5..15: their lateral
/// faces lie on one surface over z 5..10 (a same-surface pair).
#[test]
fn coaxial_cylinders_of_one_radius() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), 2.0, 10.0),
                cylinder(m, pose, Point3::new(0.0, 0.0, 5.0), 2.0, 10.0),
            )
        };
        all_ops(
            &format!("coaxial r 2 overlapping, {pose_name}"),
            &make,
            [
                want(60.0 * PI, 68.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cylinder and a ball with itself: each operation's result is the
/// operand (union, intersection) or empty (difference).
#[test]
fn a_cylinder_and_a_ball_with_themselves() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let cyl = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(1.0, -2.0, 0.5), 2.5, 7.0),
                cylinder(m, pose, Point3::new(1.0, -2.0, 0.5), 2.5, 7.0),
            )
        };
        let (v, a) = (
            PI * 2.5 * 2.5 * 7.0,
            2.0 * PI * 2.5 * 7.0 + 2.0 * PI * 2.5 * 2.5,
        );
        all_ops(
            &format!("cylinder with itself, {pose_name}"),
            &cyl,
            [want(v, a, 1, 0), want(v, a, 1, 0), None, None],
            &mut failures,
        );
        let sph = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::new(1.0, -2.0, 0.5), 3.0),
                ball(m, pose, Point3::new(1.0, -2.0, 0.5), 3.0),
            )
        };
        let (v, a) = (4.0 / 3.0 * PI * 27.0, 4.0 * PI * 9.0);
        all_ops(
            &format!("ball with itself, {pose_name}"),
            &sph,
            [want(v, a, 1, 0), want(v, a, 1, 0), None, None],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `op` of the operands `make` builds: the result `want`, or refused as a
/// tangent contact the certificate does not pass (typed, nothing written).
fn check_or_contact(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    op: BooleanOp,
    want: Option<Want>,
    failures: &mut Vec<String>,
) {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    let before = (m.faces.len(), m.edges.len(), m.solids.len());
    let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
    if let Err(GeneralBooleanError::UnsupportedContact(_)) = r {
        if before != (m.faces.len(), m.edges.len(), m.solids.len()) {
            failures.push(format!("{name} {op:?}: refused but wrote to the model"));
        }
        return;
    }
    check(name, make, op, want, failures);
}

/// Two equal cylinders of radius 2 and length 10 whose axes cross square
/// at their middles (the Steinmetz pair): two ellipses crossing at two
/// nodes where the surfaces touch. Each difference is two bodies touching
/// at the nodes, each pinched to nothing there: right, or refused by the
/// certificate gate.
#[test]
fn equal_cylinders_crossing_square() {
    let mut failures = Vec::new();
    let (r, l) = (2.0, 10.0);
    let lens = 16.0 * r * r * r / 3.0;
    let rod_v = PI * r * r * l;
    let side = 2.0 * PI * r * l;
    let cap = PI * r * r;
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                rod(m, pose, Point3::new(0.0, 0.0, -l / 2.0), Vector3::Z, r, l),
                rod(m, pose, Point3::new(-l / 2.0, 0.0, 0.0), Vector3::X, r, l),
            )
        };
        let name = format!("Steinmetz, {pose_name}");
        check(
            &name,
            &make,
            Union,
            want(
                2.0 * rod_v - lens,
                2.0 * (side - 8.0 * r * r) + 4.0 * cap,
                1,
                0,
            ),
            &mut failures,
        );
        check(
            &name,
            &make,
            Inter,
            want(lens, 16.0 * r * r, 1, 0),
            &mut failures,
        );
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        for (tag, mk) in [
            ("a - b", &make as &dyn Fn(&mut BRepModel) -> (u32, u32)),
            ("b - a", &flip),
        ] {
            check_or_contact(
                &format!("{name} {tag}"),
                mk,
                Diff,
                want(rod_v - lens, side + 2.0 * cap, 2, 0),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Balls of radii 5 (at the origin) and 4 (at x = 6): a circle in the plane
/// x = 3.75 cuts each into two caps.
#[test]
fn two_overlapping_balls() {
    let mut failures = Vec::new();
    let (ra, rb, d): (f64, f64, f64) = (5.0, 4.0, 6.0);
    let x = (d * d + ra * ra - rb * rb) / (2.0 * d);
    let (ha, hb) = (ra - x, rb - (d - x));
    let cap = |r: f64, h: f64| PI * h * h * (3.0 * r - h) / 3.0;
    let zone = |r: f64, h: f64| 2.0 * PI * r * h;
    let (va, vb) = (4.0 / 3.0 * PI * ra.powi(3), 4.0 / 3.0 * PI * rb.powi(3));
    let (sa, sb) = (4.0 * PI * ra * ra, 4.0 * PI * rb * rb);
    let vi = cap(ra, ha) + cap(rb, hb);
    let ai = zone(ra, ha) + zone(rb, hb);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::new(0.0, 0.0, 0.0), ra),
                ball(m, pose, Point3::new(d, 0.0, 0.0), rb),
            )
        };
        all_ops(
            &format!("two balls, {pose_name}"),
            &make,
            [
                want(va + vb - vi, sa + sb - ai, 1, 0),
                want(vi, ai, 1, 0),
                want(va - vi, sa - zone(ra, ha) + zone(rb, hb), 1, 0),
                want(vb - vi, sb - zone(rb, hb) + zone(ra, ha), 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball of radius 3 centred on the top cap of a cylinder of radius 2
/// (z 0..10): circles about the axis at z = 10 - sqrt 5 (on the cylinder)
/// and none on the cap, which lies inside the ball.
#[test]
fn a_ball_on_a_cylinders_axis() {
    let mut failures = Vec::new();
    let (rc, h, rs): (f64, f64, f64) = (2.0, 10.0, 3.0);
    let s5 = 5.0_f64.sqrt();
    let vi = PI * (18.0 - 10.0 * s5 / 3.0);
    let zone_in = 6.0 * PI * (3.0 - s5);
    let side_in = 2.0 * PI * rc * s5;
    let (vc, vs) = (PI * rc * rc * h, 4.0 / 3.0 * PI * rs.powi(3));
    let (disc, sphere) = (PI * rc * rc, 4.0 * PI * rs * rs);
    let side_out = 2.0 * PI * rc * (h - s5);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), rc, h),
                ball(m, pose, Point3::new(0.0, 0.0, h), rs),
            )
        };
        all_ops(
            &format!("ball on a cylinder's axis, {pose_name}"),
            &make,
            [
                want(vc + vs - vi, side_out + disc + sphere - zone_in, 1, 0),
                want(vi, zone_in + side_in + disc, 1, 0),
                want(vc - vi, side_out + disc + zone_in, 1, 0),
                want(vs - vi, sphere - zone_in + side_in + disc, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cylinder of radius 2 (z 0..10, its seam along +x) and a box over
/// y >= 0 whose face y = 0 cuts the cylinder through its axis: exactly
/// along the seam, and along the line opposite it.
#[test]
fn a_cylinder_cut_along_its_seam() {
    let mut failures = Vec::new();
    let (r, h) = (2.0_f64, 10.0_f64);
    let half_v = PI * r * r * h / 2.0;
    let half_side = PI * r * h;
    let flat = 2.0 * r * h;
    let (bv, ba) = (
        10.0 * 5.0 * 12.0,
        2.0 * (10.0 * 5.0 + 10.0 * 12.0 + 5.0 * 12.0),
    );
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), r, h),
                boxed(m, pose, [-5.0, 0.0, -1.0], [5.0, 5.0, 11.0]),
            )
        };
        all_ops(
            &format!("cylinder cut along its seam, {pose_name}"),
            &make,
            [
                want(bv + half_v, ba - flat + half_side + PI * r * r, 1, 0),
                want(half_v, half_side + PI * r * r + flat, 1, 0),
                want(half_v, half_side + PI * r * r + flat, 1, 0),
                want(bv - half_v, ba - flat + half_side + PI * r * r, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `∫ f` over `[a, b]` by Gauss–Legendre (five points) on `n` panels: the
/// reference integrals below are of smooth integrands, to rounding.
fn quad(f: &dyn Fn(f64) -> f64, a: f64, b: f64, n: usize) -> f64 {
    const G: [(f64, f64); 5] = [
        (0.0, 0.568_888_888_888_888_9),
        (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
        (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
        (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
        (0.906_179_845_938_664, 0.236_926_885_056_189_1),
    ];
    let h = (b - a) / n as f64;
    let mut s = 0.0;
    for k in 0..n {
        let (m, w) = (a + h * (k as f64 + 0.5), 0.5 * h);
        for (x, g) in G {
            s += g * w * f(m + w * x);
        }
    }
    s
}

/// A cylinder of radius 2 along z (z -5..5) and one of radius 1.2 along x
/// (x -5..5) whose axes cross square: the thin one runs through the thick
/// one, which it meets in two loops (swept branches of the thin one's
/// generators). The references are one-dimensional integrals of smooth
/// integrands: the volume over the thin one's cross-section, each surface
/// part inside the other by the angle about its own axis (the thick one's
/// by `R sin u = r sin φ`, so the integrand has no root at the ends).
#[test]
fn unequal_cylinders_crossing_square() {
    let mut failures = Vec::new();
    let (big, thin, l) = (2.0_f64, 1.2_f64, 10.0_f64);
    let k = thin / big;
    let half = std::f64::consts::FRAC_PI_2;
    let vi = quad(
        &|t: f64| {
            4.0 * thin * thin * t.cos() * t.cos() * (big * big - (thin * t.sin()).powi(2)).sqrt()
        },
        -half,
        half,
        4000,
    );
    let big_in = 2.0
        * quad(
            &|p: f64| 2.0 * thin * thin * p.cos() * p.cos() / (1.0 - (k * p.sin()).powi(2)).sqrt(),
            -half,
            half,
            4000,
        );
    let thin_in = quad(
        &|v: f64| 2.0 * thin * (big * big - (thin * v.cos()).powi(2)).sqrt(),
        0.0,
        2.0 * PI,
        4000,
    );
    let rod_v = |r: f64| PI * r * r * l;
    let rod_a = |r: f64| 2.0 * PI * r * l + 2.0 * PI * r * r;
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                rod(m, pose, Point3::new(0.0, 0.0, -l / 2.0), Vector3::Z, big, l),
                rod(
                    m,
                    pose,
                    Point3::new(-l / 2.0, 0.0, 0.0),
                    Vector3::X,
                    thin,
                    l,
                ),
            )
        };
        all_ops(
            &format!("unequal crossing cylinders, {pose_name}"),
            &make,
            [
                want(
                    rod_v(big) + rod_v(thin) - vi,
                    rod_a(big) + rod_a(thin) - big_in - thin_in,
                    1,
                    0,
                ),
                want(vi, big_in + thin_in, 1, 0),
                want(rod_v(big) - vi, rod_a(big) - big_in + thin_in, 1, 0),
                want(rod_v(thin) - vi, rod_a(thin) - thin_in + big_in, 2, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball of radius 3 at (2.5, 0, 0) and a cylinder of radius 2 along z
/// (z -5..5): the ball's centre lies off the axis, so the two meet in a
/// swept loop round the cylinder. References over the angle about the
/// ball's centre (volume, the ball's area inside) and about the axis (the
/// cylinder's area inside, by `u = u0 sin t`, smooth at the loop's ends).
#[test]
fn a_ball_beside_a_cylinders_axis() {
    let mut failures = Vec::new();
    let (rc, rs, c, h) = (2.0_f64, 3.0_f64, 2.5_f64, 10.0_f64);
    // The ray from the ball's centre at angle θ leaves the cylinder's
    // cross-section at ρ(θ); the ball's projection ends at rs.
    let reach = |t: f64| {
        let (ct, st) = (t.cos(), t.sin());
        // |(c + ρ cos θ, ρ sin θ)| = rc.
        let b = c * ct;
        let q = b * b - (c * c - rc * rc);
        (-b + q.max(0.0).sqrt()).min(rs).max(0.0) * if q >= 0.0 { 1.0 } else { 0.0 } + 0.0 * st
    };
    // The cross-section circle seen from the ball's centre (outside it,
    // c > rc) spans |θ - π| <= asin(rc / c).
    let span = (rc / c).asin();
    let theta = |t: f64| PI + span * t.sin();
    let jac = |t: f64| span * t.cos();
    let half = std::f64::consts::FRAC_PI_2;
    let near = |t: f64| {
        let th = theta(t);
        let (ct, _) = (th.cos(), th.sin());
        let b = c * ct;
        let q = (b * b - (c * c - rc * rc)).max(0.0).sqrt();
        ((-b - q).max(0.0), (-b + q).min(rs))
    };
    let vi = quad(
        &|t: f64| {
            let (r0, r1) = near(t);
            if r1 <= r0 {
                return 0.0;
            }
            let g = |r: f64| -(2.0 / 3.0) * (rs * rs - r * r).max(0.0).powf(1.5);
            (g(r1) - g(r0)) * jac(t)
        },
        -half,
        half,
        4000,
    );
    // The ball's area inside: over the angle θ about its centre directly
    // (no substitution), split where the ray's far end crosses the ball's
    // rim (|θ − π| = θk): there and at the tangent rays the integrand has a
    // square-root end, which `θ = θa + (θb − θa)(1 − cos πs)/2` smooths.
    let rho = |th: f64| {
        let b = c * th.cos();
        let q = (b * b - (c * c - rc * rc)).max(0.0).sqrt();
        ((-b - q).max(0.0), (-b + q).min(rs))
    };
    let g = |r: f64| -2.0 * rs * (rs * rs - r * r).max(0.0).sqrt();
    let piece = |ta: f64, tb: f64| {
        quad(
            &|s: f64| {
                let th = ta + (tb - ta) * (1.0 - (PI * s).cos()) / 2.0;
                let (r0, r1) = rho(th);
                let f = if r1 > r0 { g(r1) - g(r0) } else { 0.0 };
                f * (tb - ta) * PI * (PI * s).sin() / 2.0
            },
            0.0,
            1.0,
            4000,
        )
    };
    let tk = ((rc * rc - c * c - rs * rs) / (2.0 * rs * c)).acos();
    let ball_in = piece(tk, 2.0 * PI - tk) + 2.0 * piece(PI - span, tk);
    let _ = reach;
    // On the cylinder (rc cos u, rc sin u, z): inside the ball where
    // z² <= rs² - rc² - c² + 2 rc c cos u.
    let kk = (rc * rc + c * c - rs * rs) / (2.0 * rc * c);
    let u0 = kk.acos();
    let cyl_in = quad(
        &|t: f64| {
            let u = u0 * t.sin();
            let z2 = 2.0 * rc * c * (u.cos() - kk);
            2.0 * rc * z2.max(0.0).sqrt() * u0 * t.cos()
        },
        -half,
        half,
        4000,
    );
    let (vc, ac) = (PI * rc * rc * h, 2.0 * PI * rc * h + 2.0 * PI * rc * rc);
    let (vs, as_) = (4.0 / 3.0 * PI * rs.powi(3), 4.0 * PI * rs * rs);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, -h / 2.0), rc, h),
                ball(m, pose, Point3::new(c, 0.0, 0.0), rs),
            )
        };
        all_ops(
            &format!("ball beside a cylinder's axis, {pose_name}"),
            &make,
            [
                want(vc + vs - vi, ac + as_ - cyl_in - ball_in, 1, 0),
                want(vi, cyl_in + ball_in, 1, 0),
                want(vc - vi, ac - cyl_in + ball_in, 1, 0),
                want(vs - vi, as_ - ball_in + cyl_in, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Balls of radii `ra` (at the origin) and `rb` (at x = `d`), every
/// operation against the closed forms of their caps.
fn balls(name: &str, ra: f64, rb: f64, d: f64, failures: &mut Vec<String>) {
    let x = (d * d + ra * ra - rb * rb) / (2.0 * d);
    let (ha, hb) = (ra - x, rb - (d - x));
    let cap = |r: f64, h: f64| PI * h * h * (3.0 * r - h) / 3.0;
    let zone = |r: f64, h: f64| 2.0 * PI * r * h;
    let (va, vb) = (4.0 / 3.0 * PI * ra.powi(3), 4.0 / 3.0 * PI * rb.powi(3));
    let (sa, sb) = (4.0 * PI * ra * ra, 4.0 * PI * rb * rb);
    let vi = cap(ra, ha) + cap(rb, hb);
    let ai = zone(ra, ha) + zone(rb, hb);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::new(0.0, 0.0, 0.0), ra),
                ball(m, pose, Point3::new(d, 0.0, 0.0), rb),
            )
        };
        all_ops(
            &format!("{name}, {pose_name}"),
            &make,
            [
                want(va + vb - vi, sa + sb - ai, 1, 0),
                want(vi, ai, 1, 0),
                want(va - vi, sa - zone(ra, ha) + zone(rb, hb), 1, 0),
                want(vb - vi, sb - zone(rb, hb) + zone(ra, ha), 1, 0),
            ],
            failures,
        );
    }
}

/// The suite's spheres-nearly-touching-6a405c8f1232017c: a small ball all
/// but inside a large one, poking out by 1.9e-3 mm. The cut is a circle a
/// few hundredths of a radian across on each sphere: the caps it bounds
/// must be measured by the exact boundary integral (whose pole sits at the
/// cap's centre), not from the mesh, which reads the volume 2e-4 low.
#[test]
fn a_ball_poking_out_of_another_by_a_hair() {
    let mut failures = Vec::new();
    balls(
        "ball poking out by a hair",
        1.858_853_535_549_261_2,
        3.268_866_627_681_356_3,
        1.411_871_945_667_644_3,
        &mut failures,
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The suite's parallel-cylinders-92a82e31723290fd: cylinders side by side
/// (radii 3.42 and 3.95, axes 7.34 apart, one height) overlapping by
/// 0.034 mm. The intersection is a lens 0.25 mm³ under 22 mm²: its mesh
/// reads 1% low, and the exact value must still be served.
#[test]
fn parallel_cylinders_overlapping_by_a_hair() {
    let mut failures = Vec::new();
    let (ra, rb, d, h): (f64, f64, f64, f64) = (
        3.419_923_206_300_948,
        3.952_499_475_469_315,
        7.338_223_449_707_254,
        15.402_969_100_892_042,
    );
    let al = ((d * d + ra * ra - rb * rb) / (2.0 * d * ra)).acos();
    let be = ((d * d + rb * rb - ra * ra) / (2.0 * d * rb)).acos();
    let lens = ra * ra * al + rb * rb * be
        - 0.5 * ((-d + ra + rb) * (d + ra - rb) * (d - ra + rb) * (d + ra + rb)).sqrt();
    let (da, db) = (PI * ra * ra, PI * rb * rb);
    let (arc_a, arc_b) = (2.0 * ra * al, 2.0 * rb * be);
    let (ca, cb) = (2.0 * PI * ra, 2.0 * PI * rb);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), ra, h),
                cylinder(m, pose, Point3::new(d, 0.0, 0.0), rb, h),
            )
        };
        all_ops(
            &format!("parallel cylinders by a hair, {pose_name}"),
            &make,
            [
                want(
                    (da + db - lens) * h,
                    2.0 * (da + db - lens) + (ca - arc_a + cb - arc_b) * h,
                    1,
                    0,
                ),
                want(lens * h, 2.0 * lens + (arc_a + arc_b) * h, 1, 0),
                want(
                    (da - lens) * h,
                    2.0 * (da - lens) + (ca - arc_a + arc_b) * h,
                    1,
                    0,
                ),
                want(
                    (db - lens) * h,
                    2.0 * (db - lens) + (cb - arc_b + arc_a) * h,
                    1,
                    0,
                ),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The suite's Steinmetz case steinmetz-9dc9071f431b3ad7: equal cylinders
/// of radius 8.03 crossing square. Points outside the intersection near its
/// elliptic edges (the suite's sample points) must classify Outside: the
/// nearest point on an elliptic arc edge is sought within the arc, not on
/// the whole ellipse and clamped.
#[test]
fn steinmetz_classifies_points_beside_its_edges() {
    use geometry_engine::queries::point::{classify_point, PointClass};
    let r = 8.030_935_209_835_864_f64;
    let l = 4.0 * r;
    let mut m = BRepModel::new();
    let a = rod(
        &mut m,
        Matrix4::IDENTITY,
        Point3::new(0.0, 0.0, -l / 2.0),
        Vector3::Z,
        r,
        l,
    );
    let b = rod(
        &mut m,
        Matrix4::IDENTITY,
        Point3::new(-l / 2.0, 0.0, 0.0),
        Vector3::X,
        r,
        l,
    );
    let id = boolean_general::boolean(&mut m, a, b, Inter, BooleanOptions::default()).unwrap();
    let outside = [
        [-6.020775063114959, -6.71635068244413, -6.295161358718235],
        [-6.710933557710229, -7.24513653988188, 7.094013823120118],
        [-5.456099931173375, -6.363826777485626, 5.449278292145731],
        [-4.358120507953628, -7.55359495672057, 4.164328658571993],
        [-6.0521459037783805, -7.421398492361132, -7.117529124205429],
        [-7.008956544012731, -5.482517015089371, 7.299605764491915],
        [6.0, 6.7, 6.3],
        [5.4, -6.4, -5.4],
    ];
    let mut wrong = Vec::new();
    for q in outside {
        let p = Point3::new(q[0], q[1], q[2]);
        let c = classify_point(&m, id, p, 1e-7);
        if c != PointClass::Outside {
            wrong.push(format!("{q:?} read {c:?}"));
        }
    }
    let c = classify_point(&m, id, Point3::new(1.0, -2.0, 0.5), 1e-7);
    if c != PointClass::Inside {
        wrong.push(format!("an inside point read {c:?}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A rod of radius 2 (z -13..13) through a ball of radius 10 at the origin,
/// its axis 1.5 off the ball's (the suite's ball-and-rod-off-axis): a ∩ b
/// keeps two caps of the ball, each round one of the ball's poles, bounded
/// by a swept loop. Points all through and round the result classify as
/// the two closed forms say (points within 1e-6 of either surface left
/// out); the suite read 1681 of 4096 wrong (each cap's loop was no
/// wrapping loop on a sphere), then 41 (points within one sample step of
/// the loop's period window, beside the ball's seam).
#[test]
fn a_ball_and_a_rod_through_its_poles_classify() {
    use geometry_engine::queries::point::{classify_point, PointClass};
    let (rs, rc, off, h) = (10.0_f64, 2.0_f64, 1.5_f64, 26.0_f64);
    let mut wrong = Vec::new();
    // The general path must answer and place every point; the live path's
    // answer, where it gives one, too: the membership the classifier reads
    // is shared, and read the live path's result wrong the same way.
    for (path, pose_name, pose) in poses()
        .into_iter()
        .take(2)
        .flat_map(|(n, p)| [("general", n, p), ("live", n, p)])
    {
        let mut m = BRepModel::new();
        let a = ball(&mut m, pose, Point3::ORIGIN, rs);
        let b = cylinder(&mut m, pose, Point3::new(off, 0.0, -h / 2.0), rc, h);
        let pose_name = format!("{path} {pose_name}");
        let id = if path == "general" {
            match boolean_general::boolean(&mut m, a, b, Inter, BooleanOptions::default()) {
                Ok(id) => id,
                Err(e) => {
                    wrong.push(format!("{pose_name}: refused {e}"));
                    continue;
                }
            }
        } else {
            match geometry_engine::operations::boolean_operation(
                &mut m,
                a,
                b,
                Inter,
                BooleanOptions::default(),
            ) {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("{pose_name}: the live path refused ({e}); not checked");
                    continue;
                }
            }
        };
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut bad = 0;
        let mut tried = 0;
        for _ in 0..2000 {
            // Half the points about the rod, half through the whole ball's
            // box (the suite's sample points read wrong beside the ball's
            // equator, far from the rod).
            let q = if rnd() < 0.5 {
                Point3::new(
                    off + (rnd() - 0.5) * 6.0,
                    (rnd() - 0.5) * 6.0,
                    (rnd() - 0.5) * 24.0,
                )
            } else {
                Point3::new(
                    (rnd() - 0.5) * 22.0,
                    (rnd() - 0.5) * 22.0,
                    (rnd() - 0.5) * 28.0,
                )
            };
            let ds = q.magnitude() - rs;
            let dc = ((q.x - off).powi(2) + q.y * q.y).sqrt() - rc;
            let dz = q.z.abs() - h / 2.0;
            if ds.abs() < 1e-6 || dc.abs() < 1e-6 || dz.abs() < 1e-6 {
                continue;
            }
            tried += 1;
            let inside = ds < 0.0 && dc < 0.0 && dz < 0.0;
            let got = classify_point(&m, id, pose.transform_point(&q), 1e-9);
            let want = if inside {
                PointClass::Inside
            } else {
                PointClass::Outside
            };
            if got != want {
                bad += 1;
                if bad <= 5 {
                    wrong.push(format!("{pose_name}: {q:?} read {got:?}, want {want:?}"));
                }
            }
        }
        eprintln!("{pose_name}: {bad} of {tried} points wrong");
        if bad > 0 {
            wrong.push(format!("{pose_name}: {bad} of {tried} points wrong"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A rod of radius 1 (z -5..5) through a ball of radius 3 at the origin,
/// along the ball's own axis: the cut circles z = ±√8 ring both of the
/// ball's poles. Each result is right, or refused as one that does not
/// certify (typed, nothing written).
#[test]
fn a_rod_through_a_balls_poles() {
    let mut failures = Vec::new();
    let (rs, rc, h): (f64, f64, f64) = (3.0, 1.0, 10.0);
    let zc = (rs * rs - rc * rc).sqrt();
    let cap_h = rs - zc;
    let caps = 2.0 * PI * cap_h * cap_h * (3.0 * rs - cap_h) / 3.0;
    let zones = 2.0 * 2.0 * PI * rs * cap_h;
    let vi = PI * rc * rc * 2.0 * zc + caps;
    let side_in = 2.0 * PI * rc * 2.0 * zc;
    let side_out = 2.0 * PI * rc * (h - 2.0 * zc);
    let (vs, as_) = (4.0 / 3.0 * PI * rs.powi(3), 4.0 * PI * rs * rs);
    let (vc, discs) = (PI * rc * rc * h, 2.0 * PI * rc * rc);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ball(m, pose, Point3::new(0.0, 0.0, 0.0), rs),
                cylinder(m, pose, Point3::new(0.0, 0.0, -h / 2.0), rc, h),
            )
        };
        let name = format!("rod through a ball's poles, {pose_name}");
        let flip = move |m: &mut BRepModel| {
            let (a, b) = make(m);
            (b, a)
        };
        let cases: [(
            &str,
            &dyn Fn(&mut BRepModel) -> (u32, u32),
            BooleanOp,
            Option<Want>,
        ); 4] = [
            (
                "union",
                &make,
                Union,
                want(vs + vc - vi, as_ - zones + side_out + discs, 1, 0),
            ),
            ("inter", &make, Inter, want(vi, side_in + zones, 1, 0)),
            (
                "a - b",
                &make,
                Diff,
                want(vs - vi, as_ - zones + side_in, 1, 0),
            ),
            (
                "b - a",
                &flip,
                Diff,
                want(vc - vi, side_out + discs + zones, 2, 0),
            ),
        ];
        for (tag, mk, op, w) in cases {
            check_or_contact(&format!("{name} {tag}"), mk, op, w, &mut failures);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Two curved faces within the band of touching but past rounding, where the
/// sliver between them cannot be shown right: a ball in a ball a hair (5e-8
/// mm) short of its skin, balls overlapping by ten hairs, cylinders side by
/// side overlapping by a hair, and equal crossing cylinders whose radii differ
/// by one. Each is refused as a contact, with nothing written.
///
/// Until P3d6 this held balls a hair apart and a hair overlapping, and
/// cylinders a hair apart, refused too. Surfaces each outside the other a hair
/// apart meet nowhere, and balls that overlap by less than the tolerance are
/// taken as touching: both are answered now
/// (`tests/boolean_general_contacts.rs`), and the test stands on pairs that
/// are still refused.
#[test]
fn curved_faces_a_hair_from_touching_are_refused() {
    let hair = 5e-8;
    let mut failures = Vec::new();
    type Make = Box<dyn Fn(&mut BRepModel) -> (u32, u32)>;
    let cases: Vec<(&str, Make)> = vec![
        (
            "a ball in a ball a hair short of its skin",
            Box::new(move |m: &mut BRepModel| {
                (
                    ball(m, Matrix4::IDENTITY, Point3::ORIGIN, 2.0),
                    ball(m, Matrix4::IDENTITY, Point3::new(0.5 - hair, 0.0, 0.0), 1.5),
                )
            }),
        ),
        (
            "balls overlapping by ten hairs",
            Box::new(move |m: &mut BRepModel| {
                (
                    ball(m, Matrix4::IDENTITY, Point3::ORIGIN, 2.0),
                    ball(
                        m,
                        Matrix4::IDENTITY,
                        Point3::new(3.5 - 10.0 * hair, 0.0, 0.0),
                        1.5,
                    ),
                )
            }),
        ),
        (
            "cylinders side by side overlapping by a hair",
            Box::new(move |m: &mut BRepModel| {
                (
                    cylinder(m, Matrix4::IDENTITY, Point3::ORIGIN, 2.0, 5.0),
                    cylinder(
                        m,
                        Matrix4::IDENTITY,
                        Point3::new(3.0 - hair, 0.0, 0.0),
                        1.0,
                        5.0,
                    ),
                )
            }),
        ),
        (
            "crossing rods whose radii differ by a hair",
            Box::new(move |m: &mut BRepModel| {
                (
                    rod(
                        m,
                        Matrix4::IDENTITY,
                        Point3::new(0.0, 0.0, -5.0),
                        Vector3::Z,
                        2.0,
                        10.0,
                    ),
                    rod(
                        m,
                        Matrix4::IDENTITY,
                        Point3::new(-5.0, 0.0, 0.0),
                        Vector3::X,
                        2.0 + hair,
                        10.0,
                    ),
                )
            }),
        ),
    ];
    for (name, make) in &cases {
        for op in [Union, Inter, Diff] {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            let before = (m.faces.len(), m.edges.len(), m.solids.len());
            let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
            if !matches!(r, Err(GeneralBooleanError::UnsupportedContact(_))) {
                failures.push(format!("{name} {op:?}: want UnsupportedContact, got {r:?}"));
            }
            if before != (m.faces.len(), m.edges.len(), m.solids.len()) {
                failures.push(format!("{name} {op:?}: wrote to the model"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Coaxial cylinders of one radius whose seams lie a quarter turn apart:
/// the second's seam runs across the first's face inside their common
/// stretch, and bounds nothing there.
#[test]
fn coaxial_cylinders_of_one_radius_seams_apart() {
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), 2.0, 10.0),
                cylinder(
                    m,
                    pose * Matrix4::rotation_z(PI / 2.0),
                    Point3::new(0.0, 0.0, 5.0),
                    2.0,
                    10.0,
                ),
            )
        };
        all_ops(
            &format!("coaxial r 2, seams a quarter turn apart, {pose_name}"),
            &make,
            [
                want(60.0 * PI, 68.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
                want(20.0 * PI, 28.0 * PI, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The Steinmetz pair 3e5 mm from the origin (the suite's
/// far-from-origin-equal-cylinders): its sheets must keep their volumes'
/// signs, so the intersection and union come back whole, not empty.
#[test]
fn equal_cylinders_crossing_far_from_the_origin() {
    let mut failures = Vec::new();
    let (r, l) = (2.0_f64, 10.0_f64);
    let lens = 16.0 * r * r * r / 3.0;
    let rod_v = PI * r * r * l;
    let side = 2.0 * PI * r * l;
    let cap = PI * r * r;
    let far = Matrix4::from_translation(&Vector3::new(-21_809.105, 265_483.834, 107_974.78));
    for (pose_name, pose) in poses() {
        let pose = far * pose;
        let make = move |m: &mut BRepModel| {
            (
                rod(m, pose, Point3::new(0.0, 0.0, -l / 2.0), Vector3::Z, r, l),
                rod(m, pose, Point3::new(-l / 2.0, 0.0, 0.0), Vector3::X, r, l),
            )
        };
        let name = format!("Steinmetz far out, {pose_name}");
        check(
            &name,
            &make,
            Inter,
            want(lens, 16.0 * r * r, 1, 0),
            &mut failures,
        );
        check(
            &name,
            &make,
            Union,
            want(
                2.0 * rod_v - lens,
                2.0 * (side - 8.0 * r * r) + 4.0 * cap,
                1,
                0,
            ),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// V(a ∩ b) for a cylinder of radius `ra` along z through the origin and one
/// of radius `rb` along x through (0, `d`, 0), both longer than the
/// crossing: `∫ 4 √(ra² − y²) √(rb² − (y − d)²) dy`, cosine-substituted at
/// the square-root ends.
fn crossing_volume(ra: f64, rb: f64, d: f64) -> f64 {
    let (y0, y1) = ((d - rb).max(-ra), ra.min(d + rb));
    quad(
        &|s: f64| {
            let y = y0 + (y1 - y0) * (1.0 - (PI * s).cos()) / 2.0;
            let jac = (y1 - y0) * PI * (PI * s).sin() / 2.0;
            4.0 * (ra * ra - y * y).max(0.0).sqrt()
                * (rb * rb - (y - d) * (y - d)).max(0.0).sqrt()
                * jac
        },
        0.0,
        1.0,
        4000,
    )
}

/// Cylinders of radii `ra` (along z) and `rb` (along x, its axis through
/// (0, `d`, 0)), 12 long, placed by `pose`: `op` must be refused as a
/// contact with nothing written (`want` None), or certified and measured
/// by the exact boundary integral to 1e-9 of `want`.
fn crossing_case(
    name: &str,
    (ra, rb, d): (f64, f64, f64),
    op: BooleanOp,
    want: Option<f64>,
    failures: &mut Vec<String>,
) {
    for (pose_name, pose) in poses().into_iter().take(2) {
        let mut m = BRepModel::new();
        let a = rod(
            &mut m,
            pose,
            Point3::new(0.0, 0.0, -6.0),
            Vector3::Z,
            ra,
            12.0,
        );
        let b = rod(
            &mut m,
            pose,
            Point3::new(-6.0, d, 0.0),
            Vector3::X,
            rb,
            12.0,
        );
        let before = (m.faces.len(), m.edges.len(), m.solids.len());
        let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
        let tag = format!("{name}, {pose_name}, {op:?}");
        let Some(v) = want else {
            if !matches!(r, Err(GeneralBooleanError::UnsupportedContact(_))) {
                failures.push(format!("{tag}: want UnsupportedContact, got {r:?}"));
            }
            if before != (m.faces.len(), m.edges.len(), m.solids.len()) {
                failures.push(format!("{tag}: wrote to the model"));
            }
            continue;
        };
        let id = match r {
            Ok(id) => id,
            Err(e) => {
                failures.push(format!("{tag}: refused: {e}"));
                continue;
            }
        };
        let c = m.certify_solid(id);
        if !(c.brep_valid && c.watertight && c.manifold && c.oriented && c.shells_outward) {
            failures.push(format!("{tag}: not certified {:?}", c.errors));
        }
        let Some(p) = m.mass_properties_for(id) else {
            failures.push(format!("{tag}: not measured"));
            continue;
        };
        let exact = matches!(p.method, MassPropertiesMethod::Analytical)
            && matches!(
                p.provenance.volume,
                Exactness::Approximate {
                    method: MassPropMethod::AnalyticQuadrature,
                    ..
                }
            );
        let rel = (p.volume - v).abs() / v.abs().max(1.0);
        if !exact || rel > 1e-9 {
            failures.push(format!(
                "{tag}: volume {} want {v} (rel {rel:.2e}) by {:?}",
                p.volume, p.method
            ));
        }
    }
}

/// Equal crossing cylinders (radius 2) whose axes miss by 3e-3 of the
/// radius lie inside the measured band (p3d2/band_measured.txt: the exact
/// integral does not converge there) and are refused, nothing written; at
/// 2e-2 they are answered exactly.
#[test]
fn equal_crossing_cylinders_just_missing_are_refused_or_exact() {
    let mut failures = Vec::new();
    let r = 2.0;
    for op in [Union, Inter] {
        crossing_case(
            "axes 3e-3 r apart",
            (r, r, 3e-3 * r),
            op,
            None,
            &mut failures,
        );
    }
    let d = 2e-2 * r;
    let vi = crossing_volume(r, r, d);
    let rods = 2.0 * PI * r * r * 12.0;
    crossing_case(
        "axes 2e-2 r apart",
        (r, r, d),
        Inter,
        Some(vi),
        &mut failures,
    );
    crossing_case(
        "axes 2e-2 r apart",
        (r, r, d),
        Union,
        Some(rods - vi),
        &mut failures,
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Crossing cylinders (radii 2 and 1.2) overlapping by 3e-5 of the smaller
/// radius lie inside the measured band (the union's exact integral does
/// not converge there) and are refused, nothing written; overlapping by
/// 1e-3 of it they are answered exactly.
#[test]
fn crossing_cylinders_near_touch_are_refused_or_exact() {
    let mut failures = Vec::new();
    let (ra, rb) = (2.0, 1.2);
    for op in [Union, Inter] {
        crossing_case(
            "overlap 3e-5 r",
            (ra, rb, ra + rb - 3e-5 * rb),
            op,
            None,
            &mut failures,
        );
    }
    let d = ra + rb - 1e-3 * rb;
    let vi = crossing_volume(ra, rb, d);
    let rods = PI * (ra * ra + rb * rb) * 12.0;
    crossing_case(
        "overlap 1e-3 r",
        (ra, rb, d),
        Union,
        Some(rods - vi),
        &mut failures,
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The suite's sphere-shaved-317f1133cf107344: a box face 5.8e-4 below a
/// ball's top shaves off a cap. The cap (a ∩ b) is a sheet of 6e-6 mm³ in
/// a model 35 mm across: measured about the middle of the whole model, its
/// sign was lost in the chart quadrature and it came back empty; measured
/// about its own box it is kept, and its exact volume and area served.
#[test]
fn a_ball_shaved_by_a_hair_keeps_its_cap() {
    let mut failures = Vec::new();
    let r = 5.796_086_562_599_060_5_f64;
    let z0 = 5.795_506_953_942_801_f64;
    let s = 34.776_519_375_594_36_f64;
    let h = r - z0;
    let cap_v = PI * h * h * (3.0 * r - h) / 3.0;
    let cap_a = 2.0 * PI * r * h + PI * (2.0 * r * h - h * h);
    let make = move |m: &mut BRepModel| {
        (
            ball(m, Matrix4::IDENTITY, Point3::ORIGIN, r),
            boxed(
                m,
                Matrix4::IDENTITY,
                [-s / 2.0, -s / 2.0, z0],
                [s / 2.0, s / 2.0, z0 + 11.592_752_733_854_379],
            ),
        )
    };
    check(
        "ball shaved by a hair",
        &make,
        Inter,
        want(cap_v, cap_a, 1, 0),
        &mut failures,
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same hair cap, now one of two sheets far apart: a ball 100 below
/// another (one operand, their union), less a box that takes all of the low
/// ball but its top cap. Each sheet is measured about the middle of its OWN
/// box (`sew`). About one centre for both, half way up, ~47 mm above the
/// cap, the cap's flat face -- whose area is its edge's inscribed polygon's,
/// short by ~1.6e-3 of itself -- takes a share short by ~5e-4 mm³, 90 times
/// the cap's 6e-6 mm³, and the cap's sign is lost. (The centre must lie on
/// the side the error makes negative, and apart along the cap's normal: two
/// balls 100 apart in x, or with the cap facing away from the other ball,
/// did not tell one centre from two.) Unrotated and turned.
#[test]
fn a_hair_cap_far_from_another_sheet_keeps_its_sign() {
    let mut failures = Vec::new();
    let r = 5.796_086_562_599_060_5_f64;
    let z0 = 5.795_506_953_942_801_f64;
    let s = 34.776_519_375_594_36_f64;
    let d = 100.0_f64;
    let h = r - z0;
    let cap_v = PI * h * h * (3.0 * r - h) / 3.0;
    let cap_a = 2.0 * PI * r * h + PI * (2.0 * r * h - h * h);
    let ball_v = 4.0 * PI * r * r * r / 3.0;
    let ball_a = 4.0 * PI * r * r;
    for (pose_name, pose) in poses().into_iter().take(2) {
        let make = move |m: &mut BRepModel| {
            let near = ball(m, pose, Point3::ORIGIN, r);
            let far = ball(m, pose, Point3::new(0.0, 0.0, -d), r);
            let both = boolean_general::boolean(m, near, far, Union, BooleanOptions::default())
                .expect("two balls apart");
            (
                both,
                boxed(
                    m,
                    pose,
                    [-s / 2.0, -s / 2.0, -d - s / 2.0],
                    [s / 2.0, s / 2.0, -d + z0],
                ),
            )
        };
        check(
            &format!("two balls apart, the far one shaved to a hair cap, {pose_name}"),
            &make,
            Diff,
            want(ball_v + cap_v, ball_a + cap_a, 2, 0),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Coaxial cylinders (radius 2, z 0..10) and a shorter one (z 2..8) whose
/// radius is larger by `rel` of it, from 1e-6 to 1e-3: every operation,
/// both differences, comes back exact; only the sleeve b − a at 1e-6 may
/// instead be refused with a type and nothing written (the certificate's
/// mesh does not close round a sleeve that thin); never empty, never
/// wrong. (Round 3 refused the whole
/// pair up to 3e-4 of the radius because the sleeve b − a came back empty;
/// its cause, the sleeve's share measured by chart quadrature, is fixed in
/// `sew::cylinder_measure`.)
#[test]
fn coaxial_cylinders_a_hair_apart_are_refused_or_exact() {
    let mut failures = Vec::new();
    let r = 2.0_f64;
    for rel in [1e-6, 1e-5, 1e-4, 1e-3] {
        let rb = r * (1.0 + rel);
        let ring = PI * (rb * rb - r * r);
        let disc = PI * r * r;
        let wants = [
            (
                Union,
                false,
                disc * 10.0 + ring * 6.0,
                2.0 * PI * r * 4.0 + 2.0 * PI * rb * 6.0 + 2.0 * disc + 2.0 * ring,
                1,
            ),
            (Inter, false, disc * 6.0, 2.0 * PI * r * 6.0 + 2.0 * disc, 1),
            (Diff, false, disc * 4.0, 2.0 * PI * r * 4.0 + 4.0 * disc, 2),
            (
                Diff,
                true,
                ring * 6.0,
                2.0 * PI * (rb + r) * 6.0 + 2.0 * ring,
                1,
            ),
        ];
        for (pose_name, pose) in poses().into_iter().take(2) {
            let make = move |m: &mut BRepModel| {
                (
                    cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), r, 10.0),
                    cylinder(m, pose, Point3::new(0.0, 0.0, 2.0), rb, 6.0),
                )
            };
            let flip = move |m: &mut BRepModel| {
                let (a, b) = make(m);
                (b, a)
            };
            for (op, b_first, volume, area, bodies) in wants {
                let name = format!(
                    "coaxial {rel:e} apart, {pose_name}{}",
                    if b_first { " (b - a)" } else { "" }
                );
                let ops: &dyn Fn(&mut BRepModel) -> (u32, u32) =
                    if b_first { &flip } else { &make };
                // Only the sleeve at 1e-6 of the radius may be refused (its
                // result does not certify); everything else must be exact.
                if !(b_first && rel < 1e-5) {
                    check(&name, ops, op, want(volume, area, bodies, 0), &mut failures);
                    continue;
                }
                let mut m = BRepModel::new();
                let (x, y) = ops(&mut m);
                let before = (m.faces.len(), m.edges.len(), m.solids.len());
                match boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default()) {
                    Ok(_) => check(&name, ops, op, want(volume, area, bodies, 0), &mut failures),
                    Err(GeneralBooleanError::EmptyResult) => {
                        failures.push(format!("{name} {op:?}: came back empty"))
                    }
                    Err(e) if before != (m.faces.len(), m.edges.len(), m.solids.len()) => {
                        failures.push(format!("{name} {op:?}: refused ({e}) but wrote"))
                    }
                    Err(_) => {}
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A ball on a cylinder's axis, its radius `R` a hair over the cylinder's
/// `ρ` (the suite's sphere-in-a-cylinder): b − a is the ring of the ball
/// outside the cylinder, `|z| <= h = √(R² − ρ²)`, of volume `4πh³/3` and
/// area `2π(R + ρ)·2h`. Exact, or refused with a type and nothing written;
/// never empty (at 2.6e-6 of the radius the ring's 1.4e-6 mm³ lost its sign
/// against the ball face's chart-measured share, and came back empty).
#[test]
fn a_ball_a_hair_wider_than_its_cylinder_leaves_a_ring() {
    let mut failures = Vec::new();
    let rho = 3.058_721_005_716_573_f64;
    for rel in [2.6e-6, 1e-2] {
        let rr = rho * (1.0 + rel);
        let h = (rr * rr - rho * rho).sqrt();
        let ring = || {
            want(
                4.0 * PI * h * h * h / 3.0,
                2.0 * PI * (rr + rho) * 2.0 * h,
                1,
                0,
            )
        };
        for (pose_name, pose) in poses().into_iter().take(2) {
            let make = move |m: &mut BRepModel| {
                (
                    ball(m, pose, Point3::ORIGIN, rr),
                    cylinder(m, pose, Point3::new(0.0, 0.0, -5.0), rho, 10.0),
                )
            };
            let name = format!("ball {rel:e} wider than its cylinder, {pose_name}");
            // A ring 1e-2 of the radius wide is no hair: the empty-result
            // guard must not refuse it. (It comes back refused by the
            // curved-cut certificate, which this guard does not touch.)
            if rel > 1e-3 {
                let mut m = BRepModel::new();
                let (b, a) = make(&mut m);
                match boolean_general::boolean(&mut m, b, a, Diff, BooleanOptions::default()) {
                    Ok(_) => check(&name, &make, Diff, ring(), &mut failures),
                    Err(GeneralBooleanError::UnsupportedContact(why))
                        if why.contains("below what its curved faces' measure resolves") =>
                    {
                        failures.push(format!("{name}: refused by the resolution guard"))
                    }
                    Err(GeneralBooleanError::EmptyResult) => {
                        failures.push(format!("{name}: the ring came back empty"))
                    }
                    Err(_) => {}
                }
                continue;
            }
            let mut m = BRepModel::new();
            let (b, a) = make(&mut m);
            let before = (m.faces.len(), m.edges.len(), m.solids.len());
            match boolean_general::boolean(&mut m, b, a, Diff, BooleanOptions::default()) {
                Ok(_) => check(&name, &make, Diff, ring(), &mut failures),
                Err(GeneralBooleanError::EmptyResult) => {
                    failures.push(format!("{name}: the ring came back empty"))
                }
                Err(e) if before != (m.faces.len(), m.edges.len(), m.solids.len()) => {
                    failures.push(format!("{name}: refused ({e}) but wrote to the model"))
                }
                Err(_) => {}
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The thin sleeve a coaxial cylinder (radius `r(1 + rel)`, z 2..8) leaves
/// of a longer one (radius 2, z 0..10), b − a: its volume `π(rb² − r²)·6`
/// is a hair beside each lateral face's share of the enclosed volume, so a
/// share measured to 1e-3 of itself loses the sleeve's sign and the result
/// came back empty. At 1e-4 of the radius it must come back exact; at 1e-6
/// exact or refused with a type, writing nothing; never empty, never wrong.
#[test]
fn a_thin_coaxial_sleeve_keeps_its_volume() {
    let mut failures = Vec::new();
    let r = 2.0_f64;
    for (rel, must_answer) in [(1e-4, true), (1e-6, false)] {
        let rb = r * (1.0 + rel);
        for (pose_name, pose) in poses().into_iter().take(2) {
            let make = move |m: &mut BRepModel| {
                (
                    cylinder(m, pose, Point3::new(0.0, 0.0, 2.0), rb, 6.0),
                    cylinder(m, pose, Point3::new(0.0, 0.0, 0.0), r, 10.0),
                )
            };
            let name = format!("sleeve {rel:e} thick, {pose_name}");
            let ring = PI * (rb * rb - r * r);
            let sleeve = || want(ring * 6.0, 2.0 * PI * (rb + r) * 6.0 + 2.0 * ring, 1, 0);
            if must_answer {
                check(&name, &make, Diff, sleeve(), &mut failures);
                continue;
            }
            let mut m = BRepModel::new();
            let (b, a) = make(&mut m);
            let before = (m.faces.len(), m.edges.len(), m.solids.len());
            match boolean_general::boolean(&mut m, b, a, Diff, BooleanOptions::default()) {
                Ok(_) => check(&name, &make, Diff, sleeve(), &mut failures),
                Err(GeneralBooleanError::EmptyResult) => {
                    failures.push(format!("{name}: the sleeve came back empty"))
                }
                Err(e) if before != (m.faces.len(), m.edges.len(), m.solids.len()) => {
                    failures.push(format!("{name}: refused ({e}) but wrote to the model"))
                }
                Err(_) => {}
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
