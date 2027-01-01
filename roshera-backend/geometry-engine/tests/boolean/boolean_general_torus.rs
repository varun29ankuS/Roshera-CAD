// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Phase P3d5-T: tori in the general boolean, end to end, judged as the
//! suite judges a result: the certificate's solidity flags, the exact
//! boundary integral labelled so, volume and area to 1e-9 of closed forms
//! computed here, and the bodies and voids the peer-body contract lays out.
//!
//! - a torus apart from a ball, and a torus inside a box (a void): faces
//!   nothing cuts;
//! - a torus against the half-space through its axis (the suite's
//!   torus-halfspace): the half x > 0 straddles the torus's seam meridian;
//! - a torus against the half-space whose plane runs along its seam
//!   meridians, and the one whose plane runs along its seam parallel (the
//!   suite's seams-poles).
//!
//! Every case runs unrotated (the operands axis-aligned, as the suite places
//! them) and turned about a direction off every axis.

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

/// The torus about the line through `c` along z, placed by `pose`.
fn ring(m: &mut BRepModel, pose: Matrix4, c: Point3, big: f64, small: f64) -> u32 {
    let id = solid(
        TopologyBuilder::new(m)
            .create_torus_3d(c, Vector3::Z, big, small)
            .unwrap(),
    );
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

fn report(failures: Vec<String>) {
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A torus (R 3, r 1) and a ball of radius 2 two millimetres clear of it.
#[test]
fn a_torus_apart_from_a_ball() {
    let mut failures = Vec::new();
    let (vt, at) = (2.0 * PI * PI * 3.0, 4.0 * PI * PI * 3.0);
    let (vb, ab) = (32.0 * PI / 3.0, 16.0 * PI);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ring(m, pose, Point3::ORIGIN, 3.0, 1.0),
                ball(m, pose, Point3::new(8.0, 0.0, 0.0), 2.0),
            )
        };
        all_ops(
            &format!("torus apart from a ball, {pose_name}"),
            &make,
            [
                want(vt + vb, at + ab, 2, 0),
                None,
                want(vt, at, 1, 0),
                want(vb, ab, 1, 0),
            ],
            &mut failures,
        );
    }
    report(failures);
}

/// A torus (R 2.5, r 1) inside a box of 12: a void.
#[test]
fn a_torus_inside_a_box() {
    let mut failures = Vec::new();
    let (vt, at) = (2.0 * PI * PI * 2.5, 4.0 * PI * PI * 2.5);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                boxed(m, pose, [0.0; 3], [12.0; 3]),
                ring(m, pose, Point3::new(6.0, 6.0, 6.0), 2.5, 1.0),
            )
        };
        all_ops(
            &format!("torus inside a box, {pose_name}"),
            &make,
            [
                want(1728.0, 864.0, 1, 0),
                want(vt, at, 1, 0),
                want(1728.0 - vt, 864.0 + at, 1, 1),
                None,
            ],
            &mut failures,
        );
    }
    report(failures);
}

/// A torus (R 6, r 2) against a box whose face is a plane through the
/// torus's axis: `half` is the box's extent, `area` its own area, `cut` the
/// area of the torus's section in that plane, `inside` its volume less the
/// half torus.
fn torus_against_a_half_space(
    name: &str,
    lo: [f64; 3],
    hi: [f64; 3],
    section: f64,
    failures: &mut Vec<String>,
) {
    let (big, small) = (6.0, 2.0);
    let half_v = PI * PI * big * small * small;
    let half_a = 2.0 * PI * PI * big * small;
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let box_v = size[0] * size[1] * size[2];
    let box_a = 2.0 * (size[0] * size[1] + size[1] * size[2] + size[0] * size[2]);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ring(m, pose, Point3::ORIGIN, big, small),
                boxed(m, pose, lo, hi),
            )
        };
        all_ops(
            &format!("{name}, {pose_name}"),
            &make,
            [
                want(box_v + half_v, box_a - section + half_a, 1, 0),
                want(half_v, half_a + section, 1, 0),
                want(half_v, half_a + section, 1, 0),
                want(box_v - half_v, box_a - section + half_a, 1, 0),
            ],
            failures,
        );
    }
}

/// The suite's torus-halfspace: the box x ≥ 0 about the torus; the half
/// x > 0 straddles the torus's seam meridian (u = 0, along x).
#[test]
fn a_torus_and_the_half_space_through_its_axis() {
    let mut failures = Vec::new();
    torus_against_a_half_space(
        "torus and the half-space x > 0",
        [0.0, -16.0, -16.0],
        [16.0, 16.0, 16.0],
        2.0 * PI * 4.0,
        &mut failures,
    );
    report(failures);
}

/// The suite's seams-poles, torus cut across its seam: the plane y = 0 holds
/// the torus's seam meridian.
#[test]
fn a_torus_cut_along_its_seam_meridian() {
    let mut failures = Vec::new();
    torus_against_a_half_space(
        "torus and the half-space y > 0",
        [-9.0, 0.0, -9.0],
        [9.0, 9.0, 9.0],
        2.0 * PI * 4.0,
        &mut failures,
    );
    report(failures);
}

/// The suite's seams-poles, torus cut along its seam: the plane z = 0 holds
/// the torus's seam parallel (its outside equator) and its inside equator.
#[test]
fn a_torus_cut_along_its_seam_parallel() {
    let mut failures = Vec::new();
    torus_against_a_half_space(
        "torus and the half-space z > 0",
        [-9.0, -9.0, 0.0],
        [9.0, 9.0, 9.0],
        PI * 4.0 * 6.0 * 2.0,
        &mut failures,
    );
    report(failures);
}

/// A box (1 × 1 × 1) inside the tube of a torus (R 6, r 2): nothing cuts,
/// and every face of the box is placed by a ray against the torus.
#[test]
fn a_box_inside_a_torus_tube() {
    let mut failures = Vec::new();
    let (vt, at) = (2.0 * PI * PI * 6.0 * 4.0, 4.0 * PI * PI * 12.0);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ring(m, pose, Point3::ORIGIN, 6.0, 2.0),
                boxed(m, pose, [5.5, -0.5, -0.5], [6.5, 0.5, 0.5]),
            )
        };
        all_ops(
            &format!("box inside a torus tube, {pose_name}"),
            &make,
            [
                want(vt, at, 1, 0),
                want(1.0, 6.0, 1, 0),
                want(vt - 1.0, at + 6.0, 1, 1),
                None,
            ],
            &mut failures,
        );
    }
    report(failures);
}

/// A torus with itself (two solids built alike, the suite's self-booleans):
/// one surface, read as a same-surface pair, never intersected.
#[test]
fn a_torus_with_itself() {
    let mut failures = Vec::new();
    let (vt, at) = (2.0 * PI * PI * 3.0 * 0.81, 4.0 * PI * PI * 3.0 * 0.9);
    for (pose_name, pose) in poses() {
        let make = move |m: &mut BRepModel| {
            (
                ring(m, pose, Point3::new(1.0, -2.0, 0.5), 3.0, 0.9),
                ring(m, pose, Point3::new(1.0, -2.0, 0.5), 3.0, 0.9),
            )
        };
        all_ops(
            &format!("torus with itself, {pose_name}"),
            &make,
            [want(vt, at, 1, 0), want(vt, at, 1, 0), None, None],
            &mut failures,
        );
    }
    report(failures);
}

/// The volume of the torus (R `big`, r `small`) about the z axis beyond the
/// plane x = `c` (`c > 0`): `∫ 4 acos(c/ρ) ρ √(r² − (ρ − R)²) dρ` over the
/// tube's radii past `c`, by tanh–sinh quadrature (its end singularities are
/// square roots).
fn ring_beyond(big: f64, small: f64, c: f64) -> f64 {
    let (a, b) = (c.max(big - small), big + small);
    if a >= b {
        return 0.0;
    }
    let f = |rho: f64| {
        let w = (small * small - (rho - big) * (rho - big)).max(0.0).sqrt();
        4.0 * (c / rho).clamp(-1.0, 1.0).acos() * rho * w
    };
    let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
    let h = 1.0 / 64.0;
    let mut sum = 0.0;
    for k in -400..=400 {
        let t = k as f64 * h;
        let s = (0.5 * PI * t.sinh()).tanh();
        let w = 0.5 * PI * t.cosh() / (0.5 * PI * t.sinh()).cosh().powi(2);
        let x = mid + half * s;
        if x > a && x < b {
            sum += f(x) * w;
        }
    }
    sum * half * h
}

/// A torus (R 6, r 2) and a slab whose side touches the inside of its tube, on each side of
/// it, across its seam and clear of it: the section is a figure eight, and every result is
/// made.
#[test]
fn a_slab_that_touches_the_inside_of_a_tube() {
    let (big, small) = (6.0, 2.0);
    let whole = 2.0 * PI * PI * big * small * small;
    let beyond = ring_beyond(big, small, big - small);
    let slab = 20.0 * 20.0 * 6.0;
    // Of the suite's torus-cut-parallel-to-its-axis.
    let tilted = Matrix4::from_cols(
        Vector3::new(
            -0.8896655596628136,
            -0.15542152146136637,
            0.4293475778626068,
        ),
        Vector3::new(0.2656631993648084, 0.5885709207332013, 0.7635491704995336),
        Vector3::new(
            -0.37137347300676604,
            0.7933652512770557,
            -0.4823414989537884,
        ),
        Vector3::new(0.92967154229569, 2.8162325514838553, -1.563098836405393),
    );
    let mut placed = poses();
    placed.push(("tilted", tilted));
    let sides = [
        ([4.0, -10.0], [10.0, 10.0]),
        ([-10.0, -10.0], [-4.0, 10.0]),
        ([-10.0, 4.0], [10.0, 10.0]),
        ([-10.0, -10.0], [10.0, -4.0]),
    ];
    let mut failures = Vec::new();
    for (pose_name, pose) in placed {
        for (lo, hi) in sides {
            for (what, want) in [
                ("both", beyond),
                ("either", slab + whole - beyond),
                ("the ring less the slab", whole - beyond),
                ("the slab less the ring", slab - beyond),
            ] {
                let mut m = BRepModel::new();
                let a = ring(&mut m, pose, Point3::ORIGIN, big, small);
                let b = boxed(&mut m, pose, [lo[0], lo[1], -10.0], [hi[0], hi[1], 10.0]);
                let (x, y, op) = match what {
                    "both" => (a, b, Inter),
                    "either" => (a, b, Union),
                    "the ring less the slab" => (a, b, Diff),
                    _ => (b, a, Diff),
                };
                let name = format!("{what}, from {lo:?} to {hi:?}, {pose_name}");
                match boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default()) {
                    Err(e) => failures.push(format!("{name}: refused: {e}")),
                    Ok(id) => {
                        let sound = m.certify_solid(id).oriented;
                        let volume = m.mass_properties_for(id).map(|p| p.volume);
                        let right = volume.is_some_and(|v| (v - want).abs() <= 1e-6 * want);
                        if !(sound && right) {
                            failures.push(format!("{name}: {volume:?} for {want}, {sound}"));
                        }
                    }
                }
            }
        }
    }
    report(failures);
}

/// A torus (R 6, r 2) against the half-space x > c, the plane parallel to
/// its axis, at the two places where the plane is tangent to the torus and a
/// hair either side: c = 8 touches the tube's outside at a point, c = 4 its
/// inside (where the section is a figure eight). Every result returned must
/// be right: certified, measured by the exact integral, and within 1e-9 of
/// the closed form. The outcomes are printed.
#[test]
fn a_torus_and_a_plane_near_tangent() {
    let (big, small) = (6.0, 2.0);
    let (vt, at) = (
        2.0 * PI * PI * big * small * small,
        4.0 * PI * PI * big * small,
    );
    let _ = at;
    let mut failures = Vec::new();
    let mut table = Vec::new();
    for (pose_name, pose) in poses().into_iter().take(2) {
        for (base, gaps) in [
            (
                8.0,
                vec![0.0, 1e-9, -1e-9, 2e-6, -2e-6, 1e-5, -1e-5, 1e-4, -1e-4],
            ),
            (
                4.0,
                vec![1e-9, -1e-9, 2e-6, -2e-6, 1e-5, -1e-5, 1e-4, -1e-4],
            ),
        ] {
            for g in gaps {
                let c: f64 = base + g;
                let v = ring_beyond(big, small, c);
                let bx = 20.0 * 40.0 * 40.0;
                for (op, want) in [(Inter, v), (Union, bx + vt - v), (Diff, vt - v)] {
                    let mut m = BRepModel::new();
                    let a = ring(&mut m, pose, Point3::ORIGIN, big, small);
                    let b = boxed(&mut m, pose, [c, -20.0, -20.0], [c + 20.0, 20.0, 20.0]);
                    let r = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default());
                    let name = format!("c = {base} {g:+e} {op:?} {pose_name}");
                    let outcome = match r {
                        Err(GeneralBooleanError::EmptyResult) if want <= 1e-9 => {
                            "empty".to_string()
                        }
                        Err(e) => format!("refused: {e}"),
                        Ok(id) => {
                            let bad = m.certify_solid(id);
                            let ok_cert = bad.brep_valid
                                && bad.watertight
                                && bad.manifold
                                && bad.oriented
                                && bad.self_intersection_free;
                            match m.mass_properties_for(id) {
                                Some(p)
                                    if ok_cert
                                        && matches!(p.method, MassPropertiesMethod::Analytical)
                                        && (p.volume - want).abs() <= 1e-9 * want.max(1.0) =>
                                {
                                    "right".to_string()
                                }
                                Some(p) => {
                                    failures.push(format!(
                                        "{name}: WRONG answer: volume {} want {want}, cert {ok_cert}, {:?}",
                                        p.volume, p.method
                                    ));
                                    "WRONG".to_string()
                                }
                                None => {
                                    failures.push(format!("{name}: not measured"));
                                    "unmeasured".to_string()
                                }
                            }
                        }
                    };
                    table.push(format!("{name}: {outcome}"));
                }
            }
        }
    }
    eprintln!("{}", table.join("\n"));
    report(failures);
}
