// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on walls turned from a periodic spline: cut square to
//! the axis, stood on a plate, bored along the axis. Every volume is worked
//! out here from the profile alone, by Pappus.

use std::f64::consts::{PI, TAU};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{self, error::GeneralBooleanError};
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

/// Control points `(radius, height)` of a closed cubic with even knots.
const NET: [[f64; 2]; 7] = [
    [14.0, 5.0],
    [13.0, 9.0],
    [9.0, 11.0],
    [5.0, 8.0],
    [4.0, 4.0],
    [7.0, 0.0],
    [12.0, 1.0],
];

fn at(t: f64) -> [f64; 2] {
    let n = NET.len();
    let x = t.rem_euclid(1.0) * n as f64;
    let (i, f) = (x.floor() as usize, x.fract());
    let b = [
        (1.0 - f).powi(3) / 6.0,
        (3.0 * f.powi(3) - 6.0 * f * f + 4.0) / 6.0,
        (-3.0 * f.powi(3) + 3.0 * f * f + 3.0 * f + 1.0) / 6.0,
        f.powi(3) / 6.0,
    ];
    [0, 1].map(|k| (0..4).map(|j| b[j] * NET[(i + j) % n][k]).sum())
}

/// The volume the profile turns out between the heights `lo` and `hi` and the
/// radii `from` and `to`: `π ∮ r² dz` over what of it lies there.
fn turned(lo: f64, hi: f64, from: f64, to: f64) -> f64 {
    const N: usize = 700_000;
    let mut sum = 0.0;
    for k in 0..N {
        let (a, b) = (at(k as f64 / N as f64), at((k + 1) as f64 / N as f64));
        let square = |r: f64| r.clamp(from, to).powi(2);
        let dz = b[1].clamp(lo, hi) - a[1].clamp(lo, hi);
        sum += 0.5 * (square(a[0]) + square(b[0])) * dz;
    }
    PI * sum
}

fn ring(m: &mut BRepModel) -> SolidId {
    let n = NET.len();
    let edge = ProfileEdge::Nurbs {
        degree: 3,
        control_points: (0..n + 3).map(|k| NET[k % n]).collect(),
        weights: None,
        knots: (0..n + 7).map(|k| k as f64 - 3.0).collect(),
    };
    revolve_profile_regions_strict(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Z,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(vec![edge]),
            holes: Vec::new(),
        }],
        [0.0, 0.0],
        [0.0, 1.0],
        TAU,
        64,
        Tolerance::default(),
    )
    .unwrap()
}

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

/// A block 60 square about the axis, from height `lo` to `hi`.
fn slab(m: &mut BRepModel, lo: f64, hi: f64) -> SolidId {
    let s = solid(
        TopologyBuilder::new(m)
            .create_box_3d(60.0, 60.0, hi - lo)
            .unwrap(),
    );
    let pose = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 0.5 * (lo + hi)));
    transform_solid(m, s, pose, TransformOptions::default()).unwrap();
    s
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

fn boolean(
    m: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
) -> Result<SolidId, GeneralBooleanError> {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default())
}

/// An op, and whether the two operands are given the other way round.
type Op = (BooleanOp, bool);
const JOIN: Op = (BooleanOp::Union, false);
const SHARE: Op = (BooleanOp::Intersection, false);
const CUT: Op = (BooleanOp::Difference, false);
const CUT_FROM: Op = (BooleanOp::Difference, true);

/// The `ops` on the ring and a tool of volume `tools`, `both` of it inside the
/// ring, each sound and of the volume those make it, to `within`.
fn check(
    what: &str,
    ops: &[Op],
    tool: impl Fn(&mut BRepModel) -> SolidId,
    [tools, both]: [f64; 2],
    within: f64,
) {
    let whole = turned(-90.0, 90.0, 0.0, 90.0);
    for &(op, swapped) in ops {
        let want = match (op, swapped) {
            (BooleanOp::Union, _) => whole + tools - both,
            (BooleanOp::Intersection, _) => both,
            (BooleanOp::Difference, false) => whole - both,
            (BooleanOp::Difference, true) => tools - both,
        };
        let mut m = BRepModel::new();
        let (a, b) = (ring(&mut m), tool(&mut m));
        let (a, b) = if swapped { (b, a) } else { (a, b) };
        let got = boolean(&mut m, a, b, op)
            .unwrap_or_else(|e| panic!("{what} {op:?} swapped {swapped}: {e}"));
        assert!(m.certify_solid(got).is_sound(), "{what} {op:?}");
        let v = volume(&m, got);
        assert!((v - want).abs() < within, "{what} {op:?}: {v} for {want}");
    }
}

#[test]
fn a_turned_spline_is_what_pappus_says() {
    let mut m = BRepModel::new();
    let s = ring(&mut m);
    assert!(m.certify_solid(s).is_sound());
    let (got, want) = (volume(&m, s), turned(-90.0, 90.0, 0.0, 90.0));
    assert!((got - want).abs() < 1e-6, "{got} for {want}");
}

#[test]
fn a_turned_wall_is_cut_square_to_its_axis() {
    for (lo, hi, op) in [(3.0, 30.0, JOIN), (4.0, 6.0, SHARE)] {
        check(
            &format!("from {lo} to {hi}"),
            &[op],
            |m| slab(m, lo, hi),
            [3600.0 * (hi - lo), turned(lo, hi, 0.0, 90.0)],
            1e-5,
        );
    }
}

#[test]
fn a_rod_about_the_axis_cuts_a_turned_wall() {
    let rod = |m: &mut BRepModel| {
        solid(
            TopologyBuilder::new(m)
                .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 9.0, 50.0)
                .unwrap(),
        )
    };
    let inside = turned(-90.0, 90.0, 0.0, 90.0) - turned(-90.0, 90.0, 9.0, 90.0);
    check("a rod", &[JOIN, CUT], rod, [4050.0 * PI, inside], 1e-5);
}

/// The radius of the outer wall at the height `z`.
fn outer(z: f64) -> f64 {
    const N: usize = 64;
    let mut most = 0.0_f64;
    for k in 0..N {
        let (mut a, mut b) = (k as f64 / N as f64, (k + 1) as f64 / N as f64);
        let over = |t: f64| at(t)[1] > z;
        if over(a) == over(b) {
            continue;
        }
        let first = over(a);
        for _ in 0..60 {
            let mid = 0.5 * (a + b);
            if over(mid) == first {
                a = mid;
            } else {
                b = mid;
            }
        }
        most = most.max(at(a)[0]);
    }
    most
}

/// The area two discs of radii `a` and `b` share, `d` between their middles.
fn lens(a: f64, b: f64, d: f64) -> f64 {
    if d >= a + b {
        return 0.0;
    }
    if d <= (a - b).abs() {
        return PI * a.min(b).powi(2);
    }
    let x = (d * d + a * a - b * b) / (2.0 * d);
    let y = (a * a - x * x).max(0.0).sqrt();
    a * a * (x / a).acos() + b * b * ((d - x) / b).acos() - d * y
}

/// The height the tools below are at.
const HIGH: f64 = 5.0;

/// `∫ f(sin, cos)` over the half turn about nothing.
fn over_a_half_turn(f: impl Fn(f64, f64) -> f64) -> f64 {
    const N: usize = 20_000;
    let at = |k: usize| ((k as f64 + 0.5) / N as f64 - 0.5) * PI;
    (0..N).map(|k| f(at(k).sin(), at(k).cos())).sum::<f64>() * PI / N as f64
}

/// A ball in the outer wall's side, `turn` round from the seam.
fn a_ball_at(turn: f64, op: Op) {
    let (r, d) = (3.0_f64, 12.5);
    let both = over_a_half_turn(|s, c| lens(outer(HIGH + r * s), r * c, d) * r * c);
    let (s, c) = turn.sin_cos();
    check(
        &format!("a ball at {turn}"),
        &[op],
        |m| {
            let at = Point3::new(d * c, d * s, HIGH);
            solid(TopologyBuilder::new(m).create_sphere_3d(at, r).unwrap())
        },
        [4.0 / 3.0 * PI * r.powi(3), both],
        1e-3,
    );
}

/// A rod of radius 2 from 9 out, `turn` round from the seam.
fn a_rod_at(turn: f64, op: Op) {
    let both = over_a_half_turn(|s, c| {
        let (w, far) = (2.0 * c, outer(HIGH + 2.0 * s));
        let area = w * (far * far - w * w).sqrt() + far * far * (w / far).asin() - 18.0 * w;
        area * 2.0 * c
    });
    let (s, c) = turn.sin_cos();
    check(
        &format!("a rod at {turn}"),
        &[op],
        |m| {
            let (at, out) = (Point3::new(9.0 * c, 9.0 * s, HIGH), Vector3::new(c, s, 0.0));
            let made = TopologyBuilder::new(m).create_cylinder_3d(at, out, 2.0, 11.0);
            solid(made.unwrap())
        },
        [44.0 * PI, both],
        1e-3,
    );
}

// The cuts run round the wall where its parameters start again, and at a joint
// of its quarters, as they do anywhere else.

#[test]
fn a_ball_cuts_a_turned_wall_at_its_seam() {
    a_ball_at(0.0, JOIN);
}

#[test]
fn a_ball_cuts_a_turned_wall_off_its_seam() {
    a_ball_at(0.7, CUT_FROM);
}

#[test]
fn a_rod_cuts_a_turned_wall_at_its_seam() {
    a_rod_at(0.0, SHARE);
}

#[test]
fn a_rod_cuts_a_turned_wall_at_a_joint_of_its_quarters() {
    a_rod_at(PI / 2.0, CUT);
}

/// Cut off at a height and stood on a plate whose top is that height: the cut
/// face and the plate's top are in one plane, and the wall ends in it.
#[test]
fn a_cut_turned_wall_meets_a_plate_level_with_the_cut() {
    let mut m = BRepModel::new();
    let (r, below) = (ring(&mut m), slab(&mut m, -30.0, 6.0));
    let foot = boolean(&mut m, r, below, BooleanOp::Intersection).unwrap();
    let plate = slab(&mut m, 3.0, 6.0);
    let got = boolean(&mut m, foot, plate, BooleanOp::Union).unwrap();
    assert!(m.certify_solid(got).is_sound());
    let (v, want) = (volume(&m, got), 10800.0 + turned(-90.0, 3.0, 0.0, 90.0));
    assert!((v - want).abs() < 1e-5, "{v} for {want}");
}
