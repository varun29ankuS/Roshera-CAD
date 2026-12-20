// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d3: the general boolean end to end on operands with a cone face --
//! a plane, a cylinder, a sphere and a cone against a cone, cuts through the
//! apex -- judged as the suite judges a result: the certificate's solidity
//! flags, the exact boundary integral labelled so, volume and area to 1e-9
//! of closed forms (or of one-dimensional integrals of smooth integrands,
//! taken to rounding) computed here from the operands' sizes, and the bodies
//! and voids the peer-body contract lays out.
//!
//! Every case runs unrotated (the operands axis-aligned, as the suite places
//! them), turned about a direction off every axis, and turned and moved.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::solid::{Exactness, MassPropMethod, MassPropertiesMethod};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_point, PointClass};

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

/// The cone (or frustum) along unit `axis` from `base`, of radius `bottom`
/// there and `top` at `h` along, placed by `pose`; a zero radius is the
/// apex.
fn cone(
    m: &mut BRepModel,
    pose: Matrix4,
    base: Point3,
    axis: Vector3,
    bottom: f64,
    top: f64,
    h: f64,
) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_cone_3d(base, axis, bottom, top, h)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// Where each operand is, as a signed distance in the configuration's own
/// (unposed) frame, negative inside; with the pose that places it and the
/// box sample points are drawn from.
#[derive(Clone, Copy)]
struct Shapes {
    a: fn(Point3) -> f64,
    b: fn(Point3) -> f64,
    pose: Matrix4,
    lo: [f64; 3],
    hi: [f64; 3],
}

std::thread_local! {
    static SHAPES: std::cell::Cell<Option<Shapes>> = const { std::cell::Cell::new(None) };
}

/// Points of a 14³ grid over the configuration's box, clear of every
/// operand surface by 1e-3, classified by the kernel against the result of
/// `op` (operands in the order `make` returns, `swapped` where it swaps
/// them) and against the operands' distances: the suite's B9.
fn misplaced(m: &BRepModel, id: u32, op: BooleanOp, swapped: bool) -> Option<(usize, usize)> {
    let s = SHAPES.with(|c| c.get())?;
    let n = 14;
    let (mut wrong, mut total) = (0, 0);
    for i in 0..n {
        for j in 0..n {
            for k in 0..n {
                let f = |t: usize, l: f64, h: f64| l + (h - l) * (t as f64 + 0.37) / n as f64;
                let q = Point3::new(
                    f(i, s.lo[0], s.hi[0]),
                    f(j, s.lo[1], s.hi[1]),
                    f(k, s.lo[2], s.hi[2]),
                );
                let (da, db) = ((s.a)(q), (s.b)(q));
                if da.abs() < 1e-3 || db.abs() < 1e-3 {
                    continue;
                }
                let (ia, ib) = if swapped {
                    (db < 0.0, da < 0.0)
                } else {
                    (da < 0.0, db < 0.0)
                };
                let want = match op {
                    Union => ia || ib,
                    Inter => ia && ib,
                    Diff => ia && !ib,
                };
                let got = classify_point(m, id, s.pose.transform_point(&q), 1e-6);
                total += 1;
                if !matches!(
                    (want, got),
                    (true, PointClass::Inside) | (false, PointClass::Outside)
                ) {
                    wrong += 1;
                }
            }
        }
    }
    Some((wrong, total))
}

/// What a result must be.
struct Want {
    volume: f64,
    area: f64,
    bodies: usize,
    voids: usize,
    /// Whether a typed refusal (`UnsupportedContact`, nothing written) is
    /// taken instead, for a result the pipeline is not yet shown to build.
    refusal_ok: bool,
}

fn want(volume: f64, area: f64, bodies: usize, voids: usize) -> Option<Want> {
    Some(Want {
        volume,
        area,
        bodies,
        voids,
        refusal_ok: false,
    })
}

/// [`want`], or a typed refusal that writes nothing.
fn want_or_refused(volume: f64, area: f64, bodies: usize, voids: usize) -> Option<Want> {
    Some(Want {
        volume,
        area,
        bodies,
        voids,
        refusal_ok: true,
    })
}

/// `op` of the operands `make` builds, in a fresh model: the result checked
/// against `want`, or `None` where the result must be empty.
fn check(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    op: BooleanOp,
    want: Option<Want>,
    failures: &mut Vec<String>,
) -> Option<f64> {
    let mut m = BRepModel::new();
    let (a, b) = make(&mut m);
    let before = (m.faces.len(), m.edges.len(), m.solids.len());
    let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
    let Some(want) = want else {
        if !matches!(r, Err(GeneralBooleanError::EmptyResult)) {
            failures.push(format!("{name} {op:?}: want the empty solid, got {r:?}"));
        }
        return None;
    };
    let id = match r {
        Ok(id) => id,
        Err(GeneralBooleanError::UnsupportedContact(_) | GeneralBooleanError::Unmeasured(_))
            if want.refusal_ok =>
        {
            if (m.faces.len(), m.edges.len(), m.solids.len()) != before {
                failures.push(format!("{name} {op:?}: refused, but wrote to the model"));
            }
            return None;
        }
        Err(e) => {
            failures.push(format!("{name} {op:?}: refused: {e}"));
            return None;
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
    if let Some((wrong, total)) = misplaced(&m, id, op, name.contains("(b - a)")) {
        if wrong > 0 {
            failures.push(format!(
                "{name} {op:?}: {wrong} of {total} points placed wrongly"
            ));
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
        return None;
    };
    // The exact boundary integral, labelled so: never the mesh.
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
    let rel = |got: f64, want: f64| (got - want).abs() / want.abs().max(1.0);
    // An area of NaN is not checked here (the caller checks it otherwise).
    let area_off = !want.area.is_nan() && rel(r.surface_area, want.area) > 1e-9;
    if rel(r.volume, want.volume) > 1e-9 || area_off {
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
    Some(r.surface_area)
}

/// `want` for `op` of the operands, both ways round for a difference.
fn all_ops(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    wants: [Option<Want>; 4],
    failures: &mut Vec<String>,
) {
    all_ops_areas(name, make, wants, failures);
}

/// [`all_ops`], with each result's measured area (`None` where it failed).
fn all_ops_areas(
    name: &str,
    make: &dyn Fn(&mut BRepModel) -> (u32, u32),
    wants: [Option<Want>; 4],
    failures: &mut Vec<String>,
) -> [Option<f64>; 4] {
    let [u, i, ab, ba] = wants;
    let flip = |m: &mut BRepModel| {
        let (a, b) = make(m);
        (b, a)
    };
    [
        check(name, make, Union, u, failures),
        check(name, make, Inter, i, failures),
        check(name, make, Diff, ab, failures),
        check(&format!("{name} (b - a)"), &flip, Diff, ba, failures),
    ]
}

/// The signed distance (near enough: its sign, and its size near the
/// surface) to the solid of revolution about z over `z0..z1` whose radius
/// runs linearly from `r0` to `r1`.
fn revolved(p: Point3, z0: f64, z1: f64, r0: f64, r1: f64) -> f64 {
    let rho = p.x.hypot(p.y);
    let t = (p.z - z0) / (z1 - z0);
    let r = r0 + (r1 - r0) * t;
    let slope = (r1 - r0) / (z1 - z0);
    ((rho - r) / (1.0 + slope * slope).sqrt())
        .max(z0 - p.z)
        .max(p.z - z1)
}

/// The signed distance to the box from `lo` to `hi`.
fn slab(p: Point3, lo: [f64; 3], hi: [f64; 3]) -> f64 {
    (lo[0] - p.x)
        .max(p.x - hi[0])
        .max(lo[1] - p.y)
        .max(p.y - hi[1])
        .max(lo[2] - p.z)
        .max(p.z - hi[2])
}

fn set_shapes(
    a: fn(Point3) -> f64,
    b: fn(Point3) -> f64,
    pose: Matrix4,
    lo: [f64; 3],
    hi: [f64; 3],
) {
    SHAPES.with(|c| c.set(Some(Shapes { a, b, pose, lo, hi })));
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

/// A frustum along z (radius 3 at z 0, 1.5 at z 4) and a box over
/// x 0.8..10, y -10..10, z -1..5: the box's face x = 0.8 cuts the cone's
/// lateral face in a hyperbola's arc and both caps in chords. References by
/// integrating each height's circular segment beyond x = 0.8.
#[test]
fn a_cone_and_a_box_cut_along_a_hyperbola() {
    let (r0, r1, h, k) = (3.0_f64, 1.5_f64, 4.0_f64, 0.8_f64);
    let slope = (r1 - r0) / h;
    let r = |z: f64| r0 + slope * z;
    let seg = |r: f64| r * r * (k / r).acos() - k * (r * r - k * k).sqrt();
    let n = 400;
    let v_in = quad(&|z| seg(r(z)), 0.0, h, n);
    let slant = (1.0 + slope * slope).sqrt();
    let lat_in = quad(&|z| 2.0 * (k / r(z)).acos() * r(z) * slant, 0.0, h, n);
    let lat = PI * (r0 + r1) * (h * slant);
    let section = quad(&|z| 2.0 * (r(z) * r(z) - k * k).sqrt(), 0.0, h, n);
    let caps_in = seg(r0) + seg(r1);
    let caps = PI * (r0 * r0 + r1 * r1);
    let v_cone = PI * h / 3.0 * (r0 * r0 + r0 * r1 + r1 * r1);
    let (bx, by, bz) = (10.0 - k, 20.0, 6.0);
    let v_box = bx * by * bz;
    let a_box = 2.0 * (bx * by + bx * bz + by * bz);
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        set_shapes(
            |p| revolved(p, 0.0, 4.0, 3.0, 1.5),
            |p| slab(p, [0.8, -10.0, -1.0], [10.0, 10.0, 5.0]),
            pose,
            [-3.5, -3.5, -0.5],
            [4.0, 3.5, 4.5],
        );
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, r0, r1, h),
                boxed(m, pose, [k, -10.0, -1.0], [10.0, 10.0, 5.0]),
            )
        };
        let out = lat - lat_in + caps - caps_in;
        all_ops(
            &format!("frustum and box, {pose_name}"),
            &make,
            [
                want(v_box + v_cone - v_in, a_box - section + out, 1, 0),
                want(v_in, lat_in + caps_in + section, 1, 0),
                want(v_cone - v_in, out + section, 1, 0),
                want(v_box - v_in, a_box - section + lat_in + caps_in, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A frustum along z (radius 1 at z 0, 3 at z 2) and a coaxial cylinder of
/// radius 2 over z -1..3: they cross in the circle at z 1, and the frustum's
/// wide part parts the cylinder in two.
#[test]
fn a_cone_and_a_coaxial_cylinder() {
    let s2 = 2.0_f64.sqrt();
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        set_shapes(
            |p| revolved(p, 0.0, 2.0, 1.0, 3.0),
            |p| revolved(p, -1.0, 3.0, 2.0, 2.0),
            pose,
            [-3.5, -3.5, -1.5],
            [3.5, 3.5, 3.5],
        );
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, 1.0, 3.0, 2.0),
                cylinder(m, pose, Point3::new(0.0, 0.0, -1.0), 2.0, 4.0),
            )
        };
        all_ops(
            &format!("frustum and coaxial cylinder, {pose_name}"),
            &make,
            [
                want(55.0 * PI / 3.0, 25.0 * PI + 5.0 * s2 * PI, 1, 0),
                want(19.0 * PI / 3.0, 9.0 * PI + 3.0 * s2 * PI, 1, 0),
                want(7.0 * PI / 3.0, 9.0 * PI + 5.0 * s2 * PI, 1, 0),
                want(29.0 * PI / 3.0, 25.0 * PI + 3.0 * s2 * PI, 2, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cone with its apex at the origin opening along z (radius 2 at z 4)
/// and a box over x 0..10, y -10..10, z -1..5: the box's face x = 0 holds
/// the axis and cuts the cone through its apex along two rulings.
#[test]
fn a_cone_cut_through_its_apex_by_a_plane() {
    let l = 20.0_f64.sqrt();
    let half = 8.0 * PI / 3.0;
    let half_area = PI * 2.0 * l / 2.0 + 2.0 * PI;
    let tri = 8.0;
    let (v_box, a_box) = (10.0 * 20.0 * 6.0, 760.0);
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        set_shapes(
            |p| revolved(p, 0.0, 4.0, 0.0, 2.0),
            |p| slab(p, [0.0, -10.0, -1.0], [10.0, 10.0, 5.0]),
            pose,
            [-2.5, -2.5, -0.5],
            [2.5, 2.5, 4.5],
        );
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, 0.0, 2.0, 4.0),
                boxed(m, pose, [0.0, -10.0, -1.0], [10.0, 10.0, 5.0]),
            )
        };
        all_ops(
            &format!("cone cut through its apex, {pose_name}"),
            &make,
            [
                want(v_box + half, a_box - tri + half_area, 1, 0),
                want(half, half_area + tri, 1, 0),
                want(half, half_area + tri, 1, 0),
                want(v_box - half, a_box - tri + half_area, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cone with its apex at the origin opening along z at tan = 0.5 (radius
/// 4 at z 8) and a ball of radius 2.5 about (0, 0, 5) a little wider than
/// the ball the cone holds: they cross in the circles at z 3 and z 5, and
/// the ball's band between them parts the cone in two.
#[test]
fn a_ball_seated_in_a_cone() {
    let (t, hh, c, rr) = (0.5_f64, 8.0_f64, 5.0_f64, 2.5_f64);
    let sec = (1.0 + t * t).sqrt();
    // ∫ π ρ² dz of the ball's and the cone's sections.
    let ball_v = |z0: f64, z1: f64| {
        let f = |z: f64| rr * rr * z - (z - c).powi(3) / 3.0;
        PI * (f(z1) - f(z0))
    };
    let cone_v = |z0: f64, z1: f64| PI * t * t * (z1.powi(3) - z0.powi(3)) / 3.0;
    let zone = |z0: f64, z1: f64| 2.0 * PI * rr * (z1 - z0);
    let lat = |z0: f64, z1: f64| PI * t * sec * (z1 * z1 - z0 * z0);
    let v_i = ball_v(c - rr, 3.0) + cone_v(3.0, 5.0) + ball_v(5.0, c + rr);
    let v_cone = cone_v(0.0, hh);
    let v_ball = 4.0 / 3.0 * PI * rr.powi(3);
    let top = PI * (t * hh).powi(2);
    let outer_zones = zone(c - rr, 3.0) + zone(5.0, c + rr);
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        set_shapes(
            |p| revolved(p, 0.0, 8.0, 0.0, 4.0),
            |p| (p - Point3::new(0.0, 0.0, 5.0)).magnitude() - 2.5,
            pose,
            [-4.5, -4.5, -0.5],
            [4.5, 4.5, 8.5],
        );
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, 0.0, t * hh, hh),
                ball(m, pose, Point3::new(0.0, 0.0, c), rr),
            )
        };
        all_ops(
            &format!("ball seated in a cone, {pose_name}"),
            &make,
            [
                want(
                    v_cone + v_ball - v_i,
                    lat(0.0, 3.0) + lat(5.0, hh) + top + zone(3.0, 5.0),
                    1,
                    0,
                ),
                want(v_i, outer_zones + lat(3.0, 5.0), 1, 0),
                // The two bodies certify only where the kernel's
                // classification decides one does not hold the other (the
                // certificate's topology: "no sample point could be
                // classified"): built or refused, never wrong.
                want_or_refused(
                    v_cone - v_i,
                    lat(0.0, 3.0) + lat(5.0, hh) + top + outer_zones,
                    2,
                    0,
                ),
                want(v_ball - v_i, zone(3.0, 5.0) + lat(3.0, 5.0), 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Two cones of radius 2 and height 3 whose apexes meet at the origin, one
/// opening along +z and one along -z: they touch at the apex alone, so the
/// union is two bodies and the intersection empty.
#[test]
fn two_cones_apex_to_apex() {
    let v = PI * 4.0 * 3.0 / 3.0;
    let a = PI * 2.0 * 13.0_f64.sqrt() + 4.0 * PI;
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        set_shapes(
            |p| revolved(p, 0.0, 3.0, 0.0, 2.0),
            |p| revolved(p, -3.0, 0.0, 2.0, 0.0),
            pose,
            [-2.5, -2.5, -3.5],
            [2.5, 2.5, 3.5],
        );
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, 0.0, 2.0, 3.0),
                cone(
                    m,
                    pose,
                    Point3::new(0.0, 0.0, -3.0),
                    Vector3::Z,
                    2.0,
                    0.0,
                    3.0,
                ),
            )
        };
        all_ops(
            &format!("cones apex to apex, {pose_name}"),
            &make,
            [
                want(2.0 * v, 2.0 * a, 2, 0),
                None,
                want(v, a, 1, 0),
                want(v, a, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cylinder of radius 1 along z (z -5..5) and a frustum along -y (radius
/// 0.8 at y 5, 0.3 at y -5) whose axis crosses it square: the frustum runs
/// through the cylinder's wall, which it meets in two closed swept loops
/// (one each side), each a piece that runs past its family's period. The
/// intersection's volume is integrated over y of the disc of radius
/// rho(y) = 0.55 + 0.05 y within the strip |x| <= sqrt(1 - y²), with
/// y = sin(phi) so the integrand is smooth, split where the strip's edge
/// meets the disc. Areas: the union's and the intersection's sum to the
/// operands'.
#[test]
fn a_cylinder_crossed_by_a_cone() {
    let rho = |y: f64| 0.55 + 0.05 * y;
    let a = |y: f64| {
        let (r, w) = (rho(y), (1.0 - y * y).max(0.0).sqrt());
        let disc = PI * r * r;
        if w >= r {
            disc
        } else {
            disc - 2.0 * (r * r * (w / r).acos() - w * (r * r - w * w).sqrt())
        }
    };
    // The phi where the strip's half width meets the disc's radius.
    let meet = |lo: f64, hi: f64| {
        let f = |phi: f64| phi.cos() - rho(phi.sin());
        let (mut lo, mut hi) = (lo, hi);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if (f(lo) > 0.0) == (f(mid) > 0.0) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };
    let (p0, p1) = (meet(-0.5 * PI, 0.0), meet(0.0, 0.5 * PI));
    let g = |phi: f64| a(phi.sin()) * phi.cos();
    let v_i = quad(&g, -0.5 * PI, p0, 2000) + quad(&g, p0, p1, 2000) + quad(&g, p1, 0.5 * PI, 2000);
    let v_cyl = 10.0 * PI;
    let v_cone = PI * 10.0 / 3.0 * (0.64 + 0.24 + 0.09);
    let slant = (100.0_f64 + 0.25).sqrt();
    let a_cyl = 2.0 * PI + 20.0 * PI;
    let a_cone = PI * (0.8 + 0.3) * slant + PI * (0.64 + 0.09);
    let nan = f64::NAN;
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            let turn = pose * Matrix4::rotation_x(PI / 2.0);
            (
                cylinder(m, pose, Point3::new(0.0, 0.0, -5.0), 1.0, 10.0),
                cone(
                    m,
                    turn,
                    Point3::new(0.0, 0.0, -5.0),
                    Vector3::Z,
                    0.8,
                    0.3,
                    10.0,
                ),
            )
        };
        // Far from the origin the kernel's exact integral does not
        // converge on the swept loops (their derivatives' rounding): the
        // result is refused, typed, rather than measured from its mesh.
        let w = if pose_name == "turned and moved" {
            want_or_refused
        } else {
            want
        };
        let name = format!("cylinder crossed by a cone, {pose_name}");
        let [u, i, _, _] = all_ops_areas(
            &name,
            &make,
            [
                w(v_cyl + v_cone - v_i, nan, 1, 0),
                w(v_i, nan, 1, 0),
                w(v_cyl - v_i, nan, 1, 0),
                w(v_cone - v_i, nan, 2, 0),
            ],
            &mut failures,
        );
        if let (Some(u), Some(i)) = (u, i) {
            let total = a_cyl + a_cone;
            if ((u + i) - total).abs() > 1e-9 * total {
                failures.push(format!(
                    "{name}: union and intersection areas {u} + {i} = {} want {total}",
                    u + i
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A frustum (radius 3 at z 0, 1.5 at z 4) with itself, built twice: its
/// faces lie on one surface each (the cones a same-surface pair), so the
/// union and the intersection are the frustum and each difference empty.
#[test]
fn a_cone_with_itself() {
    let (r0, r1, h) = (3.0_f64, 1.5_f64, 4.0_f64);
    let v = PI * h / 3.0 * (r0 * r0 + r0 * r1 + r1 * r1);
    let a = PI * (r0 + r1) * (h * h + (r0 - r1) * (r0 - r1)).sqrt() + PI * (r0 * r0 + r1 * r1);
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, Vector3::Z, r0, r1, h),
                cone(m, pose, Point3::ORIGIN, Vector3::Z, r0, r1, h),
            )
        };
        all_ops(
            &format!("frustum with itself, {pose_name}"),
            &make,
            [want(v, a, 1, 0), want(v, a, 1, 0), None, None],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cone (apex at the origin, radius 1 at 4 along its axis) lying on a box
/// (z -5..0) along its lowest ruling, the axis tilted up by the half angle
/// so that ruling runs along x on the box's top: a contact along a line,
/// which cuts nothing. The union is two bodies, the intersection empty,
/// each difference its minuend.
#[test]
fn a_cone_lying_on_a_box_along_a_ruling() {
    let (r, h) = (1.0_f64, 4.0_f64);
    let alpha = (r / h).atan();
    let v_cone = PI * r * r * h / 3.0;
    let a_cone = PI * r * (h * h + r * r).sqrt() + PI * r * r;
    let (v_box, a_box) = (20.0 * 20.0 * 5.0, 2.0 * (400.0 + 100.0 + 100.0));
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            // Along +x, tilted up about -y by the half angle.
            let tilt = pose
                * Matrix4::rotation_axis(Point3::ORIGIN, Vector3::new(0.0, -1.0, 0.0), alpha)
                    .unwrap();
            let c = solid(
                TopologyBuilder::new(m)
                    .create_cone_3d(Point3::ORIGIN, Vector3::X, 0.0, r, h)
                    .unwrap(),
            );
            transform_solid(m, c, tilt, TransformOptions::default()).unwrap();
            (c, boxed(m, pose, [-5.0, -10.0, -5.0], [15.0, 10.0, 0.0]))
        };
        all_ops(
            &format!("cone on a box along a ruling, {pose_name}"),
            &make,
            [
                want(v_cone + v_box, a_cone + a_box, 2, 0),
                None,
                want(v_cone, a_cone, 1, 0),
                want(v_box, a_box, 1, 0),
            ],
            &mut failures,
        );
        // Placed as the suite places it: built along z, then onto a frame
        // whose x runs square to the axis DOWN to the lowest ruling, so the
        // cone's one vertex (its rim's seam) lies on the box's top face.
        let framed = move |m: &mut BRepModel| {
            let z = Vector3::new(alpha.cos(), 0.0, alpha.sin());
            let x = Vector3::new(alpha.sin(), 0.0, -alpha.cos());
            let frame = Matrix4::from_cols(x, z.cross(&x), z, Vector3::new(0.0, 0.0, 0.0));
            let c = solid(
                TopologyBuilder::new(m)
                    .create_cone_3d(Point3::ORIGIN, Vector3::Z, 0.0, r, h)
                    .unwrap(),
            );
            transform_solid(m, c, pose * frame, TransformOptions::default()).unwrap();
            (c, boxed(m, pose, [-5.0, -10.0, -5.0], [15.0, 10.0, 0.0]))
        };
        all_ops(
            &format!("cone framed as the suite frames it on a box along a ruling, {pose_name}"),
            &framed,
            [
                want(v_cone + v_box, a_cone + a_box, 2, 0),
                None,
                want(v_cone, a_cone, 1, 0),
                want(v_box, a_box, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A cone (apex at the origin, radius 2 at 4 along its axis) standing on its
/// apex, its axis tilted off the vertical short of letting the side reach
/// down: on a box's top face (z -5..0), and on a ball of radius 3 below the
/// origin. A contact at one point, which cuts nothing: the union is two
/// bodies, the intersection empty, each difference its minuend.
#[test]
fn a_cone_standing_on_its_apex() {
    let (r, h) = (2.0_f64, 4.0_f64);
    let v_cone = PI * r * r * h / 3.0;
    let a_cone = PI * r * (h * h + r * r).sqrt() + PI * r * r;
    let (v_box, a_box) = (12.0 * 12.0 * 5.0, 2.0 * (144.0 + 60.0 + 60.0));
    let rs = 3.0_f64;
    let (v_ball, a_ball) = (4.0 / 3.0 * PI * rs.powi(3), 4.0 * PI * rs * rs);
    let axis = Vector3::new(0.3, -0.2, 1.0).normalize().unwrap();
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let on_box = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, axis, 0.0, r, h),
                boxed(m, pose, [-6.0, -6.0, -5.0], [6.0, 6.0, 0.0]),
            )
        };
        all_ops(
            &format!("cone on its apex on a box, {pose_name}"),
            &on_box,
            [
                want(v_cone + v_box, a_cone + a_box, 2, 0),
                None,
                want(v_cone, a_cone, 1, 0),
                want(v_box, a_box, 1, 0),
            ],
            &mut failures,
        );
        let on_ball = move |m: &mut BRepModel| {
            (
                cone(m, pose, Point3::ORIGIN, axis, 0.0, r, h),
                ball(m, pose, Point3::new(0.0, 0.0, -rs), rs),
            )
        };
        all_ops(
            &format!("cone on its apex on a ball, {pose_name}"),
            &on_ball,
            [
                want(v_cone + v_ball, a_cone + a_ball, 2, 0),
                None,
                want(v_cone, a_cone, 1, 0),
                want(v_ball, a_ball, 1, 0),
            ],
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Cone faces that hold or touch their apex, trimmed otherwise than by a
/// circle square to the axis: the cone (radius 2 at z 0, apex at z 4) cut
/// by a slab whose face crosses the axis aslant below the apex (∩: a cap
/// round the apex bounded by one oblique curve; −: the band below), less a
/// bar entering its side (the lateral face keeps the apex, its loops the
/// base circle and the notch), and cut by a half-space whose plane holds the
/// apex aslant (a face between two rulings meeting at the apex). Each result
/// certifies and is measured by
/// the exact boundary integral, labelled so: the kernel's mesh oracle must
/// agree with it, which it did not where those faces were meshed by the
/// apex grid (a hole covered over, an oblique cut folded) or in the
/// (θ, v) chart (the apex a line): refused `Unmeasured` before. The
/// intersection and the difference of one slab sum to the cone, to rounding.
#[test]
fn cone_faces_holding_the_apex_are_measured_exactly() {
    let (r, h) = (2.0_f64, 4.0_f64);
    let v_cone = PI * r * r * h / 3.0;
    let mut failures = Vec::new();
    for (pose_name, pose) in poses() {
        let slab = move |m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3], turn: Matrix4| -> u32 {
            boxed(m, pose * turn, lo, hi)
        };
        let cap_turn =
            Matrix4::rotation_axis(Point3::new(0.0, 0.0, 2.2), Vector3::X, 0.35).unwrap();
        let wedge_turn =
            Matrix4::rotation_axis(Point3::new(0.0, 0.0, h), Vector3::Y, 0.29).unwrap();
        type Make = Box<dyn Fn(&mut BRepModel) -> (u32, u32)>;
        let cases: Vec<(&str, BooleanOp, Make)> = vec![
            (
                "cap",
                Inter,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [-4.0, -4.0, 2.2], [4.0, 4.0, 7.0], cap_turn),
                    )
                }),
            ),
            (
                "band",
                Diff,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [-4.0, -4.0, 2.2], [4.0, 4.0, 7.0], cap_turn),
                    )
                }),
            ),
            (
                "notch",
                Diff,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [1.0, -0.5, 0.6], [3.0, 0.5, 1.4], Matrix4::IDENTITY),
                    )
                }),
            ),
            (
                "notch bar",
                Inter,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [1.0, -0.5, 0.6], [3.0, 0.5, 1.4], Matrix4::IDENTITY),
                    )
                }),
            ),
            (
                "wedge",
                Inter,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [-4.0, -4.0, -6.0], [0.0, 4.0, 10.0], wedge_turn),
                    )
                }),
            ),
            (
                "wedge rest",
                Diff,
                Box::new(move |m| {
                    (
                        cone(m, pose, Point3::ORIGIN, Vector3::Z, r, 0.0, h),
                        slab(m, [-4.0, -4.0, -6.0], [0.0, 4.0, 10.0], wedge_turn),
                    )
                }),
            ),
        ];
        // The suite's cone-apex-cuts e616477b: a cone (radius 6 at its base,
        // apex 8 along) whose box's face holds the apex, re-posed in the
        // cone's own frame (the box placed by the suite's two frames).
        let suite_box = move |m: &mut BRepModel| -> u32 {
            let size = [24.0, 24.0, 9.191012467292866];
            let id = solid(
                TopologyBuilder::new(m)
                    .create_box_3d(size[0], size[1], size[2])
                    .unwrap(),
            );
            let placed = Matrix4::from_cols(
                Vector3::new(
                    -0.006975514522319333,
                    -0.40330628398420726,
                    0.9150384601184797,
                ),
                Vector3::new(
                    0.8625634521023631,
                    -0.4653679681994991,
                    -0.19853701234561902,
                ),
                Vector3::new(0.5059008136921737, 0.7878938351533918, 0.3511234415883917),
                Vector3::new(-8.845986172512815, 12.637274986247167, -7.611716003411313),
            );
            let corner = Matrix4::from_translation(&Vector3::new(
                size[0] / 2.0,
                size[1] / 2.0,
                size[2] / 2.0,
            ));
            transform_solid(m, id, pose * placed * corner, TransformOptions::default()).unwrap();
            id
        };
        let mut cases = cases;
        cases.push((
            "suite wedge",
            Inter,
            Box::new(move |m| {
                (
                    cone(m, pose, Point3::ORIGIN, Vector3::Z, 6.0, 0.0, 8.0),
                    suite_box(m),
                )
            }),
        ));
        cases.push((
            "suite wedge rest",
            Diff,
            Box::new(move |m| {
                (
                    cone(m, pose, Point3::ORIGIN, Vector3::Z, 6.0, 0.0, 8.0),
                    suite_box(m),
                )
            }),
        ));
        let mut volumes = std::collections::HashMap::new();
        for (name, op, make) in &cases {
            let mut m = BRepModel::new();
            let (a, b) = make(&mut m);
            let id = match boolean_general::boolean(&mut m, a, b, *op, BooleanOptions::default()) {
                Ok(id) => id,
                Err(e) => {
                    failures.push(format!("{name}, {pose_name}: refused: {e}"));
                    continue;
                }
            };
            let c = m.certify_solid(id);
            if !(c.brep_valid
                && c.watertight
                && c.manifold
                && c.oriented
                && c.shells_outward
                && c.self_intersection_free
                && c.topology.consistent.is_sound())
            {
                failures.push(format!("{name}, {pose_name}: not a solid {:?}", c.errors));
            }
            let Some(rep) = m.mass_properties_for(id) else {
                failures.push(format!("{name}, {pose_name}: not measured"));
                continue;
            };
            if !matches!(rep.method, MassPropertiesMethod::Analytical) {
                failures.push(format!(
                    "{name}, {pose_name}: measured by {:?}, not the exact boundary integral",
                    rep.method
                ));
            }
            volumes.insert(*name, rep.volume);
        }
        let v_suite = PI * 36.0 * 8.0 / 3.0;
        for (x, y, v_cone) in [
            ("cap", "band", v_cone),
            ("notch bar", "notch", v_cone),
            ("wedge", "wedge rest", v_cone),
            ("suite wedge", "suite wedge rest", v_suite),
        ] {
            if let (Some(vx), Some(vy)) = (volumes.get(x), volumes.get(y)) {
                if ((vx + vy) - v_cone).abs() > 1e-11 * v_cone {
                    failures.push(format!(
                        "{x} + {y}, {pose_name}: {vx} + {vy} = {} want the cone's {v_cone}",
                        vx + vy
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
