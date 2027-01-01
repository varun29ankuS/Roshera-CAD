// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on walls swept from splines and conics: cut by flats
//! and rods, stood on a flat, and cut by each other. Every volume is worked
//! out here from the plane curves alone, not by the kernel's own measure.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{self, error::GeneralBooleanError};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

type P2 = [f64; 2];

/// A closed plane curve, as the kernel is given it and as this file reads it.
#[derive(Clone)]
enum Round {
    /// About a centre, by its half axes.
    Ellipse(P2, P2),
    /// The periodic cubic with these control points and even knots, which run
    /// three past each end of it.
    Spline(Vec<P2>),
}

impl Round {
    fn edges(&self) -> Vec<ProfileEdge> {
        match self {
            Round::Ellipse(c, r) => {
                let at = |x: f64, y: f64| [c[0] + r[0] * x, c[1] + r[1] * y];
                let quarter = |a: P2, b: P2, d: P2| ProfileEdge::Nurbs {
                    degree: 2,
                    control_points: vec![at(a[0], a[1]), at(b[0], b[1]), at(d[0], d[1])],
                    weights: Some(vec![1.0, FRAC_1_SQRT_2, 1.0]),
                    knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                };
                vec![
                    quarter([1.0, 0.0], [1.0, 1.0], [0.0, 1.0]),
                    quarter([0.0, 1.0], [-1.0, 1.0], [-1.0, 0.0]),
                    quarter([-1.0, 0.0], [-1.0, -1.0], [0.0, -1.0]),
                    quarter([0.0, -1.0], [1.0, -1.0], [1.0, 0.0]),
                ]
            }
            Round::Spline(net) => {
                let n = net.len();
                vec![ProfileEdge::Nurbs {
                    degree: 3,
                    control_points: (0..n + 3).map(|k| net[k % n]).collect(),
                    weights: None,
                    knots: (0..n + 7).map(|k| k as f64 - 3.0).collect(),
                }]
            }
        }
    }

    /// Its point at `t` of a turn.
    fn at(&self, t: f64) -> P2 {
        match self {
            Round::Ellipse(c, r) => {
                let (s, k) = (t * TAU).sin_cos();
                [c[0] + r[0] * k, c[1] + r[1] * s]
            }
            Round::Spline(net) => {
                let n = net.len();
                let x = t.rem_euclid(1.0) * n as f64;
                let (i, f) = (x.floor() as usize, x.fract());
                let b = [
                    (1.0 - f).powi(3) / 6.0,
                    (3.0 * f.powi(3) - 6.0 * f * f + 4.0) / 6.0,
                    (-3.0 * f.powi(3) + 3.0 * f * f + 3.0 * f + 1.0) / 6.0,
                    f.powi(3) / 6.0,
                ];
                [0, 1].map(|k| (0..4).map(|j| b[j] * net[(i + j) % n][k]).sum())
            }
        }
    }

    /// `∮ f(p) × dp / 2` over its polygon of `m` corners.
    fn round(&self, m: usize, f: impl Fn(P2, P2) -> f64) -> f64 {
        (0..m)
            .map(|k| {
                f(
                    self.at(k as f64 / m as f64),
                    self.at((k + 1) as f64 / m as f64),
                )
            })
            .sum()
    }

    /// Its area and first moments: the polygon's of two sizes, the error's
    /// first term taken out.
    fn moments(&self) -> [f64; 3] {
        let of = |m: usize| {
            let cross = |p: P2, q: P2| p[0] * q[1] - p[1] * q[0];
            [
                self.round(m, |p, q| cross(p, q) / 2.0),
                self.round(m, |p, q| cross(p, q) * (p[0] + q[0]) / 6.0),
                self.round(m, |p, q| cross(p, q) * (p[1] + q[1]) / 6.0),
            ]
        };
        let (a, b) = (of(8400), of(16800));
        [0, 1, 2].map(|k| b[k] + (b[k] - a[k]) / 3.0)
    }

    fn area(&self) -> f64 {
        self.moments()[0]
    }

    /// How far out it is from `c`, a point it is star-shaped about, along the
    /// angle `a`.
    fn reach(&self, c: P2, a: f64) -> f64 {
        let (s, k) = a.sin_cos();
        let side = |t: f64| {
            let p = self.at(t);
            (
                k * (p[1] - c[1]) - s * (p[0] - c[0]),
                k * (p[0] - c[0]) + s * (p[1] - c[1]),
            )
        };
        const N: usize = 64;
        for i in 0..N {
            let (mut lo, mut hi) = (i as f64 / N as f64, (i + 1) as f64 / N as f64);
            if !(side(lo).0 <= 0.0 && side(hi).0 > 0.0 && side(lo).1 > 0.0) {
                continue;
            }
            for _ in 0..60 {
                let mid = 0.5 * (lo + hi);
                if side(mid).0 <= 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return side(lo).1;
        }
        panic!("no point of the curve along {a}");
    }
}

/// The area inside both, each star-shaped about `c`: by the midpoint rule
/// over the angle.
fn shared(a: &Round, b: &Round, c: P2) -> f64 {
    const N: usize = 40_000;
    let step = TAU / N as f64;
    (0..N)
        .map(|k| {
            let angle = (k as f64 + 0.5) * step;
            0.5 * a.reach(c, angle).min(b.reach(c, angle)).powi(2) * step
        })
        .sum()
}

fn blob() -> Round {
    Round::Spline(vec![
        [12.0, 0.0],
        [9.0, 9.0],
        [0.0, 11.0],
        [-9.0, 7.0],
        [-11.0, -1.0],
        [-6.0, -10.0],
        [3.0, -9.0],
    ])
}

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

/// `of` swept from height `lo` to `hi`.
fn prism(m: &mut BRepModel, of: &Round, lo: f64, hi: f64) -> SolidId {
    extrude_profile_regions(
        m,
        Point3::new(0.0, 0.0, lo),
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(of.edges()),
            holes: Vec::new(),
        }],
        hi - lo,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

fn block(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
            .unwrap(),
    );
    let mid = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let pose = Matrix4::from_translation(&Vector3::new(mid[0], mid[1], mid[2]));
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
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

/// The `ops` on the two, each sound and of the volume that `va`, `vb` and the
/// volume `both` of what they share make it, to `within`.
fn check(
    what: &str,
    ops: &[Op],
    a: impl Fn(&mut BRepModel) -> SolidId,
    b: impl Fn(&mut BRepModel) -> SolidId,
    [va, vb, both]: [f64; 3],
    within: f64,
) {
    for &(op, swapped) in ops {
        let want = match (op, swapped) {
            (BooleanOp::Union, _) => va + vb - both,
            (BooleanOp::Intersection, _) => both,
            (BooleanOp::Difference, false) => va - both,
            (BooleanOp::Difference, true) => vb - both,
        };
        let mut m = BRepModel::new();
        let (x, y) = (a(&mut m), b(&mut m));
        let (x, y) = if swapped { (y, x) } else { (x, y) };
        let got = boolean(&mut m, x, y, op);
        if want.abs() <= within {
            assert!(
                matches!(got, Err(GeneralBooleanError::EmptyResult)),
                "{what} {op:?}"
            );
            continue;
        }
        let got = got.unwrap_or_else(|e| panic!("{what} {op:?} swapped {swapped}: {e}"));
        assert!(m.certify_solid(got).is_sound(), "{what} {op:?}");
        let v = volume(&m, got);
        assert!((v - want).abs() <= within, "{what} {op:?}: {v} for {want}");
    }
}

#[test]
fn a_prism_of_a_periodic_spline_is_its_area_times_its_height() {
    let mut m = BRepModel::new();
    let s = prism(&mut m, &blob(), 2.0, 9.0);
    assert!(m.certify_solid(s).is_sound());
    let (got, want) = (volume(&m, s), 7.0 * blob().area());
    assert!((got - want).abs() < 1e-8 * want, "{got} for {want}");
}

/// Through a flat from inside, through two, and up to one from inside; then on
/// it.
fn stands_in_and_on_a_flat(name: &str, curve: &Round) {
    let area = curve.area();
    let slab = |m: &mut BRepModel| block(m, [-30.0, -30.0, 0.0], [30.0, 30.0, 10.0]);
    for (lo, hi, inside, ops) in [
        (4.0, 22.0, 6.0, [JOIN, CUT_FROM].as_slice()),
        (-5.0, 15.0, 10.0, &[CUT]),
        (4.0, 10.0, 6.0, &[SHARE, CUT_FROM]),
    ] {
        check(
            &format!("{name} from {lo} to {hi}"),
            ops,
            slab,
            |m| prism(m, curve, lo, hi),
            [36000.0, area * (hi - lo), area * inside],
            1e-5,
        );
    }
    // Stood on the flat, the two share a face and nothing more.
    let mut m = BRepModel::new();
    let (a, b) = (slab(&mut m), prism(&mut m, curve, 10.0, 25.0));
    let got = boolean(&mut m, a, b, BooleanOp::Union).unwrap();
    assert!(m.certify_solid(got).is_sound(), "{name}");
    let (v, want) = (volume(&m, got), 36000.0 + 15.0 * area);
    assert!(
        (v - want).abs() < 1e-5,
        "{name} on the flat: {v} for {want}"
    );
}

#[test]
fn an_oval_wall_stands_in_and_on_a_flat() {
    let oval = Round::Ellipse([1.0, 2.0], [12.0, 7.0]);
    assert!((oval.area() - 84.0 * PI).abs() < 1e-9);
    stands_in_and_on_a_flat("oval", &oval);
}

#[test]
fn a_spline_wall_stands_in_and_on_a_flat() {
    stands_in_and_on_a_flat("blob", &blob());
}

/// A flat across the sweep leaves the wall in the rail carried onto it.
fn is_cut_across(name: &str, curve: &Round) {
    let [area, mx, _] = curve.moments();
    // Everything below z = 10 + x tan a.
    for (a, ops) in [
        (0.0_f64, [SHARE].as_slice()),
        (0.3, &[JOIN, CUT]),
        (-0.45, &[CUT_FROM]),
    ] {
        let under = |m: &mut BRepModel| {
            let s = block(m, [-60.0, -60.0, -80.0], [60.0, 60.0, 0.0]);
            let pose = Matrix4::from_translation(&Vector3::new(0.0, 0.0, 10.0))
                * Matrix4::from_axis_angle(&Vector3::Y, -a).unwrap();
            transform_solid(m, s, pose, TransformOptions::default()).unwrap();
            s
        };
        check(
            &format!("{name} under a slope of {a}"),
            ops,
            |m| prism(m, curve, 0.0, 20.0),
            under,
            [20.0 * area, 1_152_000.0, 10.0 * area + a.tan() * mx],
            1e-4,
        );
    }
}

#[test]
fn an_oval_wall_is_cut_across() {
    is_cut_across("oval", &Round::Ellipse([1.0, 2.0], [12.0, 7.0]));
}

#[test]
fn a_spline_wall_is_cut_across() {
    is_cut_across("blob", &blob());
}

/// A flat that holds the sweep leaves the wall in two rulings: the parts on
/// either side of one are the whole.
#[test]
fn a_swept_wall_is_cut_along() {
    for (name, curve) in [
        ("oval", Round::Ellipse([1.0, 2.0], [12.0, 7.0])),
        ("blob", blob()),
    ] {
        let [area, mx, _] = curve.moments();
        let cx = mx / area;
        let mut sum = 0.0;
        for (lo, hi) in [(-60.0, cx), (cx, 60.0)] {
            let mut m = BRepModel::new();
            let p = prism(&mut m, &curve, 0.0, 20.0);
            let b = block(&mut m, [lo, -60.0, -5.0], [hi, 60.0, 25.0]);
            let got = boolean(&mut m, p, b, BooleanOp::Intersection).unwrap();
            assert!(m.certify_solid(got).is_sound(), "{name}");
            sum += volume(&m, got);
        }
        assert!((sum - 20.0 * area).abs() < 1e-5, "{name}: {sum}");
    }
}

fn rod(m: &mut BRepModel, at: Point3, along: Vector3) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(at, along, 3.0, 40.0)
            .unwrap(),
    )
}

/// The second level with the first, inside its height, and past it.
fn cut_each_other(name: &str, a: &Round, b: &Round, c: P2) {
    let (aa, ab, both) = (a.area(), b.area(), shared(a, b, c));
    for (lo, hi, h, ops) in [
        (0.0, 10.0, 10.0, [JOIN].as_slice()),
        (3.0, 8.0, 5.0, &[CUT]),
        (4.0, 17.0, 6.0, &[CUT_FROM]),
    ] {
        check(
            &format!("{name}, the second from {lo} to {hi}"),
            ops,
            |m| prism(m, a, 0.0, 10.0),
            |m| prism(m, b, lo, hi),
            [10.0 * aa, (hi - lo) * ab, h * both],
            1e-3,
        );
    }
}

#[test]
fn two_ovals_swept_one_way_cut_each_other() {
    let a = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    let b = Round::Ellipse([9.0, 1.0], [8.0, 11.0]);
    cut_each_other("oval and oval", &a, &b, [6.0, 0.5]);
}

#[test]
fn an_oval_and_a_spline_swept_one_way_cut_each_other() {
    let a = Round::Ellipse([9.0, 1.0], [12.0, 7.0]);
    cut_each_other("oval and blob", &a, &blob(), [4.0, 0.0]);
}

#[test]
fn a_rod_along_the_sweep_cuts_the_wall() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    // Over the oval's end.
    let round = Round::Ellipse([11.0, 0.0], [3.0, 3.0]);
    let both = shared(&oval, &round, [10.5, 0.0]);
    check(
        "a rod along the sweep",
        &[JOIN, CUT],
        |m| prism(m, &oval, 0.0, 20.0),
        |m| rod(m, Point3::new(11.0, 0.0, -10.0), Vector3::Z),
        [1680.0 * PI, 360.0 * PI, 20.0 * both],
        1e-3,
    );
}

#[test]
fn a_rod_across_the_sweep_cuts_the_wall_twice() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    let (n, mut inside) = (4000, 0.0);
    for k in 0..n {
        // The rod's strip at x = 3 sin b, 6 cos b high, the oval's chord there.
        let b = (-0.5 + (k as f64 + 0.5) / n as f64) * PI;
        let x = 3.0 * b.sin();
        inside += 6.0 * b.cos() * 14.0 * (1.0 - x * x / 144.0).sqrt() * 3.0 * b.cos();
    }
    inside *= PI / n as f64;
    check(
        "a rod across the sweep",
        &[SHARE, CUT],
        |m| prism(m, &oval, 0.0, 20.0),
        |m| rod(m, Point3::new(0.0, -20.0, 10.0), Vector3::Y),
        [1680.0 * PI, 360.0 * PI, inside],
        1e-3,
    );
}

#[test]
fn a_ball_cuts_a_swept_wall() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    // A ball half way up: over the angle about its middle, what of each upright
    // line is inside it out to the wall.
    let (r, mut inside) = (4.0_f64, 0.0);
    const N: usize = 40_000;
    for k in 0..N {
        let out = oval.reach([11.0, 0.0], (k as f64 + 0.5) / N as f64 * TAU);
        let left = (r * r - out.min(r).powi(2)).max(0.0);
        inside += 2.0 / 3.0 * (r.powi(3) - left.powf(1.5));
    }
    inside *= TAU / N as f64;
    check(
        "a ball",
        &[JOIN, CUT_FROM],
        |m| prism(m, &oval, 0.0, 20.0),
        |m| {
            solid(
                TopologyBuilder::new(m)
                    .create_sphere_3d(Point3::new(11.0, 0.0, 10.0), r)
                    .unwrap(),
            )
        },
        [1680.0 * PI, 4.0 / 3.0 * PI * r.powi(3), inside],
        1e-4,
    );
}

#[test]
fn a_cone_cuts_a_swept_wall() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    const N: usize = 40_000;
    // A cone 14 long with its nose inside at x = 4: over x, what of its
    // section lies between the two sides of the oval.
    let mut inside = 0.0;
    for k in 0..N {
        let x = 4.0 + 8.0 * (k as f64 + 0.5) / N as f64;
        let (c, side) = (0.4 * (x - 4.0), 7.0 * (1.0 - x * x / 144.0).sqrt());
        let y = side.min(c);
        inside += 2.0 * (y * (c * c - y * y).max(0.0).sqrt() + c * c * (y / c).asin());
    }
    inside *= 8.0 / N as f64;
    check(
        "a cone",
        &[SHARE, CUT],
        |m| prism(m, &oval, 0.0, 20.0),
        |m| {
            solid(
                TopologyBuilder::new(m)
                    .create_cone_3d(Point3::new(18.0, 0.0, 10.0), -Vector3::X, 5.6, 0.0, 14.0)
                    .unwrap(),
            )
        },
        [1680.0 * PI, PI * 5.6 * 5.6 * 14.0 / 3.0, inside],
        1e-3,
    );
}

/// A rod whose end stops in the wall: its rim goes through a wall that no
/// shadow of it tells of. It is refused, and never taken for one that stays
/// clear.
#[test]
fn a_rim_through_a_swept_wall_is_refused() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    let mut m = BRepModel::new();
    let a = prism(&mut m, &oval, 0.0, 20.0);
    let b = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(11.5, 0.0, 10.0), Vector3::X, 3.0, 8.0)
            .unwrap(),
    );
    let got = boolean(&mut m, a, b, BooleanOp::Union);
    assert!(
        matches!(got, Err(GeneralBooleanError::UnsupportedSurface { .. })),
        "{got:?}"
    );
}

/// A spline that goes round as an eight bounds nothing.
#[test]
fn a_spline_that_crosses_itself_is_no_outline() {
    let net = (0..12)
        .map(|k| f64::from(k) * TAU / 12.0)
        .map(|t| [9.0 * t.cos(), 4.0 * (2.0 * t).sin()])
        .collect();
    let mut m = BRepModel::new();
    let got = extrude_profile_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(Round::Spline(net).edges()),
            holes: Vec::new(),
        }],
        5.0,
        None,
        Tolerance::default(),
    );
    let why = got.expect_err("an eight was swept").to_string();
    assert!(why.contains("meets itself at (0.0000, 0.0000"), "{why}");
}

/// Walls that run along each other, or touch, are not cut: a refusal that
/// leaves both parts as they were, never a guess.
#[test]
fn walls_that_touch_are_refused() {
    let oval = Round::Ellipse([0.0, 0.0], [12.0, 7.0]);
    let small = Round::Ellipse([6.0, 0.0], [6.0, 2.0]);
    for other in [oval.clone(), small] {
        let mut m = BRepModel::new();
        let a = prism(&mut m, &oval, 0.0, 10.0);
        let b = prism(&mut m, &other, 3.0, 17.0);
        let before = m.solids.len();
        let got = boolean(&mut m, a, b, BooleanOp::Union);
        assert!(got.is_err(), "touching walls were joined");
        assert_eq!(m.solids.len(), before);
    }
}
