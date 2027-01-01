// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Bevels round the flat ends of a loft and of a sweep, whose walls end at the very edge.

use super::changing_round::volume;
use super::mixed_corner::edges_of;
use geometry_engine::math::{Matrix4, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::path_sweep::{path_sweep, PathSpline, PathSweep};
use geometry_engine::operations::scaled_loft::{scaled_loft, Outline, ScaledLoft};
use geometry_engine::operations::{
    boolean_general, transform_solid, BooleanOp, BooleanOptions, CommonOptions, TransformOptions,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::TAU;

/// The edges that lie all along at the height `z`.
fn level(m: &BRepModel, s: SolidId, z: f64) -> Vec<EdgeId> {
    let on = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..=8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            (p.z - z).abs() < 1e-7
        })
    };
    edges_of(m, s).into_keys().filter(on).collect()
}

/// What a bevel of `far` at the height `z` takes.
fn taken(m: &mut BRepModel, s: SolidId, z: f64, far: f64) -> f64 {
    super::mixed_corner::say_why();
    let before = volume(m, s);
    let options = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(far),
        ..Default::default()
    };
    let edges = level(m, s, z);
    chamfer_edges(m, s, edges, options).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{z}: {c:?}");
    before - volume(m, s)
}

/// The control points of a closed cubic of ten even spans.
fn bean() -> Vec<[f64; 2]> {
    let point = |k: usize| {
        let t = TAU * (k % 10) as f64 / 10.0;
        [14.0 * t.cos(), 8.0 * t.sin() + 5.0 * (2.0 * t).cos()]
    };
    (0..13).map(point).collect()
}

/// The point of the bean at `t`, and how it goes on there.
fn on_the_bean(t: f64) -> [Vector3; 2] {
    let t = t.rem_euclid(10.0);
    let (span, f) = (t.floor(), t.fract());
    let g = 1.0 - f;
    let at = [
        g * g * g,
        3.0 * f * f * f - 6.0 * f * f + 4.0,
        3.0 * g * g * g - 6.0 * g * g + 4.0,
        f * f * f,
    ];
    let on = [
        -3.0 * g * g,
        9.0 * f * f - 12.0 * f,
        12.0 * g - 9.0 * g * g,
        3.0 * f * f,
    ];
    let c = bean();
    [at, on].map(|w| {
        let sum = |x: usize| (0..4).map(|i| w[i] * c[span as usize + i][x]).sum::<f64>() / 6.0;
        Vector3::new(sum(0), sum(1), 0.0)
    })
}

const APEX: f64 = 25.0;

/// What a bevel of `far` takes off the cone over the bean where it is cut at the share
/// `level` of the way from its tip to its foot, by the flow out of it from the tip, which is
/// none through the cone.
fn off_the_cone(level: f64, far: f64) -> f64 {
    const N: usize = 4000;
    // Into the part from the cut: up from the foot, down from the top.
    let inward = if level == 1.0 { -1.0 } else { 1.0 };
    let wall = |t: f64, l: f64| on_the_bean(t)[0] * l - Vector3::Z * (APEX * l);
    let ends = |i: usize| {
        let t = 10.0 * i as f64 / N as f64;
        let [_, way] = on_the_bean(t);
        let way = way.normalize().unwrap();
        let rim = wall(t, level);
        let flat = rim + Vector3::Z.cross(&way) * far;
        // On the wall, straight across from the rim and `far` off it.
        let (mut u, mut l) = (t, level + inward * far / APEX);
        for _ in 0..30 {
            let off = |u: f64, l: f64| {
                let x = wall(u, l) - rim;
                [x.dot(&way), x.magnitude() - far]
            };
            const H: f64 = 1e-6;
            let here = off(u, l);
            let by = |a: [f64; 2], b: [f64; 2]| [0, 1].map(|k| (a[k] - b[k]) / (2.0 * H));
            let (a, b) = (
                by(off(u + H, l), off(u - H, l)),
                by(off(u, l + H), off(u, l - H)),
            );
            let det = a[0] * b[1] - a[1] * b[0];
            u -= (here[0] * b[1] - here[1] * b[0]) / det;
            l -= (here[1] * a[0] - here[0] * a[1]) / det;
        }
        [rim, flat, wall(u, l)]
    };
    let all: Vec<[Vector3; 3]> = (0..N).map(ends).collect();
    let strip = |from: usize, to: usize, step: usize| -> f64 {
        let at = |i: usize| all[(i * step) % N];
        let quad = |i: usize| {
            let (a, b) = (at(i), at(i + 1));
            let cone = |x: Vector3, y: Vector3, z: Vector3| x.dot(&y.cross(&z)) / 6.0;
            let (p, q, r, s) = (a[from], b[from], b[to], a[to]);
            // Each way of folding it, evenly.
            0.5 * (cone(p, q, r) + cone(p, r, s) + cone(p, q, s) + cone(q, r, s))
        };
        (0..N / step).map(quad).sum()
    };
    let by = |step: usize| (strip(0, 1, step) + strip(1, 2, step)).abs();
    (4.0 * by(1) - by(2)) / 3.0
}

fn cone_over_the_bean() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let loft = ScaledLoft {
        outline: Outline {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            outer: vec![ProfileEdge::Nurbs {
                degree: 3,
                control_points: bean(),
                weights: None,
                knots: (0..17).map(f64::from).collect(),
            }],
            holes: Vec::new(),
        },
        height: 10.0,
        scale: 0.6,
        about: [0.0; 2],
    };
    let s = scaled_loft(&mut m, &loft, &CommonOptions::default()).unwrap();
    (m, s)
}

#[test]
fn the_foot_of_a_loft_is_bevelled() {
    let (mut m, s) = cone_over_the_bean();
    let (got, want) = (taken(&mut m, s, 0.0, 0.5), off_the_cone(1.0, 0.5));
    assert!((got - want).abs() < 1e-5 * want, "{got} for {want}");
}

#[test]
fn the_top_of_a_loft_is_bevelled() {
    let (mut m, s) = cone_over_the_bean();
    let (got, want) = (taken(&mut m, s, 10.0, 0.5), off_the_cone(0.6, 0.5));
    assert!((got - want).abs() < 1e-5 * want, "{got} for {want}");
}

/// The path of a pipe, straight up where it begins, and its radius.
const PATH: [[f64; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [0.0, 0.0, 5.0],
    [2.0, 1.0, 10.0],
    [6.0, 2.0, 12.0],
];
const PIPE: f64 = 2.0;

/// The path as it is seen from its end, going up along it.
fn from_its_end() -> [Vector3; 4] {
    let [.., before, end] = PATH.map(Vector3::from);
    let up = (before - end).normalize().unwrap();
    let x = up.cross(&Vector3::Z).normalize().unwrap();
    let y = up.cross(&x);
    let mut out = PATH.map(|p| {
        let p = Vector3::from(p) - end;
        Vector3::new(p.dot(&x), p.dot(&y), p.dot(&up))
    });
    out.reverse();
    out
}

/// The nearest `path` comes to `x`, by its beginning.
fn from_the_path(path: &[Vector3; 4], x: Vector3) -> f64 {
    let at = |t: f64| {
        let s = 1.0 - t;
        let w = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
        let sum = (0..4).map(|i| path[i] * w[i]);
        x - sum.fold(Vector3::ZERO, |a, b| a + b)
    };
    let (mut low, mut high) = (-0.1, 0.3);
    const SHARE: f64 = 0.381_966_011_250_105_1;
    for _ in 0..70 {
        let (a, b) = (low + SHARE * (high - low), high - SHARE * (high - low));
        if at(a).magnitude() < at(b).magnitude() {
            high = b;
        } else {
            low = a;
        }
    }
    at(0.5 * (low + high)).magnitude()
}

/// What a bevel round where a pipe on `path` begins changes, `flat` along the plane there and
/// `far` up the wall: `flat` below nothing takes, above fills. Its sections are by the planes
/// through the pipe's axis there, each turned about it.
fn round_the_pipe(path: &[Vector3; 4], flat: f64, far: f64) -> f64 {
    const N: usize = 64;
    let halved = |mut low: f64, mut high: f64, past: &dyn Fn(f64) -> bool| {
        for _ in 0..50 {
            let middle = 0.5 * (low + high);
            if past(middle) {
                high = middle;
            } else {
                low = middle;
            }
        }
        0.5 * (low + high)
    };
    let section = |i: usize| {
        let turn = TAU * i as f64 / N as f64;
        let out = Vector3::new(turn.cos(), turn.sin(), 0.0);
        let wall = |z: f64| {
            let past = |x: f64| from_the_path(path, out * x + Vector3::Z * z) > PIPE;
            halved(PIPE - 1.0, PIPE + 1.0, &past)
        };
        let top = halved(0.0, far * 1.1, &|z| (wall(z) - PIPE).hypot(z) > far);
        // Half the square of how far out it is, up the wall and down the bevel.
        const M: usize = 20;
        let h = top / M as f64;
        let up = (0..=M).map(|j| {
            let w = match j {
                0 | M => 1.0,
                j if j % 2 == 1 => 4.0,
                _ => 2.0,
            };
            w * 0.5 * wall(h * j as f64).powi(2)
        });
        let up = up.sum::<f64>() * h / 3.0;
        let (a, b) = (PIPE + flat, wall(top));
        top * (a * a + a * b + b * b) / 6.0 - up
    };
    (0..N).map(section).sum::<f64>() * TAU / N as f64
}

fn bent_pipe() -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let sweep = PathSweep {
        outline: Outline {
            origin: PATH[0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            outer: vec![ProfileEdge::Circle {
                center: [0.0, 0.0],
                radius: PIPE,
            }],
            holes: Vec::new(),
        },
        path: PathSpline {
            degree: 3,
            control_points: PATH.to_vec(),
            weights: None,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        },
        twist: 0.0,
    };
    let made = path_sweep(&mut m, &sweep, &CommonOptions::default());
    let s = made.unwrap().solid;
    (m, s)
}

/// The edges round the pipe where it begins, or where it ends.
fn round_its(m: &BRepModel, s: SolidId, end: bool) -> Vec<EdgeId> {
    let path = PATH.map(Vector3::from);
    let (at, on) = if end {
        (path[3], path[3] - path[2])
    } else {
        (path[0], path[1] - path[0])
    };
    let on = on.normalize().unwrap();
    let round = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..=8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap() - at;
            p.dot(&on).abs() < 1e-6 && (p.magnitude() - PIPE).abs() < 1e-6
        })
    };
    let edges: Vec<EdgeId> = edges_of(m, s).into_keys().filter(round).collect();
    assert!(!edges.is_empty());
    edges
}

/// What a bevel round one end of the pipe changes, `flat` along the plane and `far` up the
/// wall.
fn bevelled(m: &mut BRepModel, s: SolidId, end: bool, [flat, far]: [f64; 2]) -> f64 {
    super::mixed_corner::say_why();
    let before = volume(m, s);
    let edges = round_its(m, s, end);
    let mut first_faces = std::collections::HashMap::new();
    for &e in &edges {
        let faces = geometry_engine::operations::edge_classification::find_adjacent_faces(m, e);
        let flat = faces.iter().find(|&&f| {
            let surface = m.faces.get(f).unwrap().surface_id;
            m.surfaces.get(surface).unwrap().type_name() == "Plane"
        });
        first_faces.insert(e, *flat.unwrap());
    }
    let options = ChamferOptions {
        chamfer_type: ChamferType::TwoDistances(flat, far),
        distance1: flat,
        distance2: far,
        symmetric: false,
        first_faces,
        ..Default::default()
    };
    chamfer_edges(m, s, edges, options).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
    volume(m, s) - before
}

#[test]
fn the_foot_of_a_bent_pipe_is_bevelled() {
    for (flat, far) in [(0.5, 0.5), (0.5, 0.25)] {
        let (mut m, s) = bent_pipe();
        let got = bevelled(&mut m, s, false, [flat, far]);
        let want = round_the_pipe(&PATH.map(Vector3::from), -flat, far);
        assert!(
            (got - want).abs() < 1e-5 * want.abs(),
            "{flat} {far}: {got} for {want}"
        );
    }
}

#[test]
fn the_leaning_top_of_a_bent_pipe_is_bevelled() {
    for (flat, far) in [(0.5, 0.5), (0.5, 0.25)] {
        let (mut m, s) = bent_pipe();
        let got = bevelled(&mut m, s, true, [flat, far]);
        let want = round_the_pipe(&from_its_end(), -flat, far);
        assert!(
            (got - want).abs() < 1e-5 * want.abs(),
            "{flat} {far}: {got} for {want}"
        );
    }
}

#[test]
fn the_foot_of_a_bent_pipe_on_a_plate_is_bevelled() {
    for (flat, far) in [(0.5, 0.5), (0.5, 0.25)] {
        let (mut m, pipe) = bent_pipe();
        let made = TopologyBuilder::new(&mut m).create_box_3d(12.0, 12.0, 6.0);
        let Ok(GeometryId::Solid(plate)) = made else {
            panic!("a plate: {made:?}")
        };
        let down = Matrix4::from_translation(&Vector3::new(0.0, 0.0, -3.0));
        transform_solid(&mut m, plate, down, TransformOptions::default()).unwrap();
        let o = BooleanOptions::default();
        let s = boolean_general::boolean(&mut m, pipe, plate, BooleanOp::Union, o).unwrap();
        let got = bevelled(&mut m, s, false, [flat, far]);
        let want = round_the_pipe(&PATH.map(Vector3::from), flat, far);
        assert!(
            (got - want).abs() < 1e-5 * want.abs(),
            "{flat} {far}: {got} for {want}"
        );
    }
}

/// The wall is some ten long from the foot to the top, and across the foot the outline bends
/// too tightly for as much: each is refused for what is in its own way.
#[test]
fn a_bevel_longer_than_the_wall_is_refused() {
    let mut reasons = Vec::new();
    for (first, second) in [(1.0, 13.0), (13.0, 1.0)] {
        let (mut m, s) = cone_over_the_bean();
        let before = volume(&m, s);
        let options = ChamferOptions {
            chamfer_type: ChamferType::TwoDistances(first, second),
            ..Default::default()
        };
        let edges = level(&m, s, 0.0);
        let told = chamfer_edges(&mut m, s, edges, options).unwrap_err();
        reasons.push(told.to_string());
        assert_eq!(volume(&m, s), before);
    }
    for reason in ["does not go that far back", "exceeds local curvature limit"] {
        let told = reasons.iter().filter(|r| r.contains(reason)).count();
        assert_eq!(told, 1, "{reason}: {reasons:?}");
    }
}
