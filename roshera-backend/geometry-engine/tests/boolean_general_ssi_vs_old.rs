// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Head to head, phase P2 of the general boolean port: the new
//! `boolean_general::intersect` against the old pipeline's
//! `surface_surface_intersection`, on the same surface pairs in the same
//! general-position placements, built once as the kernel's own surface
//! objects and handed to both.
//!
//! For each case and side: the largest distance from either surface over 64
//! samples per branch (this file's own closed-form oracle), whether the
//! branch topology is the known one (count, closed, nodes, touching points),
//! and the median time over 20 runs. The table is printed and written to
//! `.scratch-conformance/p2b/ssi_compare.csv`. Only the new solver's
//! correctness is asserted; the comparison is a report for the owner.

use geometry_engine::math::{BBox, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::old_ssi_for_comparison;
use geometry_engine::operations::boolean_general::{intersect_surfaces, SurfaceIntersection};
use geometry_engine::primitives::curve::Curve;
use geometry_engine::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};
use std::f64::consts::{FRAC_PI_2, PI};
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
struct Pose {
    r: [[f64; 3]; 3],
    t: [f64; 3],
}

fn rotation(ax: f64, ay: f64, az: f64) -> [[f64; 3]; 3] {
    let (sx, cx) = ax.sin_cos();
    let (sy, cy) = ay.sin_cos();
    let (sz, cz) = az.sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let mul = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| {
        let mut m = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        m
    };
    mul(rz, mul(ry, rx))
}

/// The same placements as `boolean_general_ssi.rs`.
fn poses() -> Vec<Pose> {
    vec![
        Pose {
            r: rotation(0.0, 0.0, 0.0),
            t: [0.0, 0.0, 0.0],
        },
        Pose {
            r: rotation(0.3, -1.1, 2.0),
            t: [12.5, -7.25, 3.125],
        },
        Pose {
            r: rotation(2.4, 0.7, -0.9),
            t: [-40.0, 18.0, 55.5],
        },
        Pose {
            r: rotation(-1.7, 2.9, 0.41),
            t: [3.3, 91.0, -27.7],
        },
    ]
}

impl Pose {
    fn v(&self, d: [f64; 3]) -> Vector3 {
        let r = &self.r;
        let v = Vector3::new(
            r[0][0] * d[0] + r[0][1] * d[1] + r[0][2] * d[2],
            r[1][0] * d[0] + r[1][1] * d[1] + r[1][2] * d[2],
            r[2][0] * d[0] + r[2][1] * d[1] + r[2][2] * d[2],
        );
        v * (1.0 / v.magnitude())
    }
    fn p(&self, x: [f64; 3]) -> Point3 {
        let r = &self.r;
        Vector3::new(
            r[0][0] * x[0] + r[0][1] * x[1] + r[0][2] * x[2] + self.t[0],
            r[1][0] * x[0] + r[1][1] * x[1] + r[1][2] * x[2] + self.t[1],
            r[2][0] * x[0] + r[2][1] * x[1] + r[2][2] * x[2] + self.t[2],
        )
    }
    fn region(&self) -> BBox {
        let c = Vector3::new(self.t[0], self.t[1], self.t[2]);
        let h = Vector3::new(500.0, 500.0, 500.0);
        BBox {
            min: c - h,
            max: c + h,
        }
    }
}

/// A surface in the case's own frame.
#[derive(Clone, Copy, Debug)]
enum Spec {
    Plane([f64; 3], [f64; 3]),
    Cyl([f64; 3], [f64; 3], f64),
    Cone([f64; 3], [f64; 3], f64),
    Sphere([f64; 3], f64),
    Torus([f64; 3], [f64; 3], f64, f64),
}

/// A posed surface: the kernel object both solvers take, and this file's
/// closed-form distance to its point set.
struct Posed {
    surface: Box<dyn Surface>,
    dist: Box<dyn Fn(Point3) -> f64>,
}

fn posed(s: Spec, pose: &Pose) -> Posed {
    match s {
        Spec::Plane(o, n) => {
            let (o, n) = (pose.p(o), pose.v(n));
            let u = n.perpendicular();
            Posed {
                surface: Box::new(Plane::new(o, n, u).unwrap()),
                dist: Box::new(move |p| (p - o).dot(&n).abs()),
            }
        }
        Spec::Cyl(o, a, r) => {
            let (o, a) = (pose.p(o), pose.v(a));
            Posed {
                surface: Box::new(Cylinder::new(o, a, r).unwrap()),
                dist: Box::new(move |p| {
                    let w = p - o;
                    ((w - a * w.dot(&a)).magnitude() - r).abs()
                }),
            }
        }
        Spec::Cone(o, a, half) => {
            let (apex, a) = (pose.p(o), pose.v(a));
            Posed {
                surface: Box::new(Cone::new(apex, a, half).unwrap()),
                dist: Box::new(move |p| {
                    let w = p - apex;
                    let along = w.dot(&a);
                    let off = (w - a * along).magnitude();
                    let t = off * half.sin() + along * half.cos();
                    if t <= 0.0 {
                        w.magnitude()
                    } else {
                        (off * half.cos() - along * half.sin()).abs()
                    }
                }),
            }
        }
        Spec::Sphere(c, r) => {
            let c = pose.p(c);
            Posed {
                surface: Box::new(Sphere::new(c, r).unwrap()),
                dist: Box::new(move |p| ((p - c).magnitude() - r).abs()),
            }
        }
        Spec::Torus(c, a, big, small) => {
            let (c, a) = (pose.p(c), pose.v(a));
            Posed {
                surface: Box::new(Torus::new(c, a, big, small).unwrap()),
                dist: Box::new(move |p| {
                    let w = p - c;
                    let h = w.dot(&a);
                    let rho = (w - a * h).magnitude();
                    ((rho - big).hypot(h) - small).abs()
                }),
            }
        }
    }
}

/// Branches, closed branches, nodes, touching points.
type Topo = (usize, usize, usize, usize);

struct Case {
    name: &'static str,
    a: Spec,
    b: Spec,
    /// The known topology; `None` where two answers are both right (at the
    /// closed form's edge).
    expect: Option<Topo>,
}

fn cases() -> Vec<Case> {
    use Spec::*;
    let z = [0.0, 0.0, 1.0];
    let x = [1.0, 0.0, 0.0];
    let y = [0.0, 1.0, 0.0];
    let o = [0.0, 0.0, 0.0];
    let half = 0.5f64;
    vec![
        Case {
            name: "plane x plane",
            a: Plane([0.0, 0.0, 1.0], z),
            b: Plane([2.0, 0.0, 0.0], [1.0, 0.3, 0.2]),
            expect: Some((1, 0, 0, 0)),
        },
        Case {
            name: "plane x cylinder oblique",
            a: Plane([0.0, 0.0, 2.0], [0.7f64.sin(), 0.0, 0.7f64.cos()]),
            b: Cyl([1.0, 2.0, -5.0], z, 4.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "plane along cylinder, 2 lines",
            a: Plane([1.5, 0.0, 0.0], x),
            b: Cyl(o, z, 3.0),
            expect: Some((2, 0, 0, 0)),
        },
        Case {
            name: "plane tangent to cylinder",
            a: Plane([3.0, 0.0, 0.0], x),
            b: Cyl(o, z, 3.0),
            expect: Some((1, 0, 0, 0)),
        },
        Case {
            name: "plane x sphere",
            a: Plane([0.0, 0.0, 3.5], z),
            b: Sphere([1.0, -2.0, 0.5], 5.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "plane tangent to sphere",
            a: Plane([0.0, 0.0, 5.5], z),
            b: Sphere([1.0, -2.0, 0.5], 5.0),
            expect: Some((0, 0, 0, 1)),
        },
        Case {
            name: "sphere x sphere",
            a: Sphere(o, 5.0),
            b: Sphere([2.0, 4.0, -4.0], 4.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "spheres touching outside",
            a: Sphere(o, 5.0),
            b: Sphere([3.0, 6.0, -6.0], 4.0),
            expect: Some((0, 0, 0, 1)),
        },
        Case {
            name: "equal cylinders square",
            a: Cyl(o, x, 2.5),
            b: Cyl(o, y, 2.5),
            expect: Some((2, 2, 2, 0)),
        },
        Case {
            name: "equal cylinders at 60 deg",
            a: Cyl(o, x, 2.5),
            b: Cyl(o, [(PI / 3.0).cos(), (PI / 3.0).sin(), 0.0], 2.5),
            expect: Some((2, 2, 2, 0)),
        },
        Case {
            name: "equal cylinders, axes miss 1e-7",
            a: Cyl(o, x, 2.5),
            b: Cyl([0.0, 0.0, 1e-7], y, 2.5),
            expect: None,
        },
        Case {
            name: "plane x cone ellipse",
            a: Plane([0.0, 0.0, 6.0], [0.4, 0.0, 1.0]),
            b: Cone(o, z, half),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "plane x cone hyperbola",
            a: Plane([1.0, 0.0, 0.0], x),
            b: Cone(o, z, half),
            expect: Some((1, 0, 0, 0)),
        },
        Case {
            name: "cylinder x sphere coaxial",
            a: Cyl([0.0, 0.0, -9.0], z, 3.0),
            b: Sphere(o, 5.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "plane square to torus axis",
            a: Plane([0.0, 0.0, 1.0], z),
            b: Torus(o, z, 6.0, 2.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "thin cylinder through thick",
            a: Cyl(o, x, 5.0),
            b: Cyl([0.0, -10.0, 0.0], y, 2.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "oblique unequal cylinders",
            a: Cyl(o, x, 5.0),
            b: Cyl([0.0, -10.0, 1.5], [0.3, 1.0, 0.0], 2.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "unequal cylinders, one loop",
            a: Cyl(o, x, 5.0),
            b: Cyl([0.0, 0.0, 4.0], y, 2.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "cylinders touching outside",
            a: Cyl(o, x, 4.0),
            b: Cyl([0.0, 0.0, 5.5], y, 1.5),
            expect: Some((0, 0, 0, 1)),
        },
        Case {
            name: "cylinder touching inside",
            a: Cyl(o, x, 5.0),
            b: Cyl([0.0, 0.0, 3.0], y, 2.0),
            expect: Some((4, 0, 1, 0)),
        },
        Case {
            name: "cylinder radii differ 1e-6",
            a: Cyl(o, x, 3.0 + 1e-6),
            b: Cyl(o, y, 3.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cylinder x sphere off axis",
            a: Cyl(o, z, 2.0),
            b: Sphere([5.0, 0.0, 0.0], 4.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "sphere touching cylinder inside",
            a: Cyl(o, z, 2.0),
            b: Sphere([1.0, 0.0, 0.0], 1.0),
            expect: Some((0, 0, 0, 1)),
        },
        Case {
            name: "plane x torus lemniscate",
            a: Torus(o, z, 6.0, 2.0),
            b: Plane([4.0, 0.0, 0.0], x),
            expect: Some((4, 0, 1, 0)),
        },
        Case {
            name: "plane x torus two loops",
            a: Torus(o, z, 6.0, 2.0),
            b: Plane([0.0, 0.0, 1.0], [-0.1, 0.0, 1.0]),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "sphere x torus two loops",
            a: Torus(o, z, 6.0, 2.0),
            b: Sphere([6.0, 0.0, 0.0], 2.5),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "sphere x torus touching",
            a: Torus(o, z, 6.0, 2.0),
            b: Sphere([6.0, 0.0, 3.0], 1.0),
            expect: Some((0, 0, 0, 1)),
        },
        Case {
            name: "equal cylinders square (half pi)",
            a: Cyl(o, z, 1.0),
            b: Cyl(
                [0.0, 0.0, 0.0],
                [FRAC_PI_2.cos(), FRAC_PI_2.sin(), 0.0],
                1.0,
            ),
            expect: Some((2, 2, 2, 0)),
        },
        // P2b: rulings against quadrics, and a cylinder along a torus's axis.
        Case {
            name: "cone x cylinder, through",
            a: Cone(o, z, half),
            b: Cyl([0.0, 0.0, 6.0], y, 1.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cone x cylinder, a bite",
            a: Cone(o, z, half),
            b: Cyl([2.8, 0.0, 6.0], y, 1.0),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "cone x sphere off axis, a bite",
            a: Cone(o, z, half),
            b: Sphere([2.0, 0.0, 6.0], 1.5),
            expect: Some((1, 1, 0, 0)),
        },
        Case {
            name: "cone x sphere off axis, through",
            a: Cone(o, z, half),
            b: Sphere([0.5, 0.0, 6.0], 4.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cone x cone, through",
            a: Cone(o, z, half),
            b: Cone([0.0, -10.0, 6.0], y, 0.2),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cylinder along torus axis, through",
            a: Torus(o, z, 6.0, 2.0),
            b: Cyl([6.0, 0.0, 0.0], z, 1.0),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cylinder along torus axis, a bite",
            a: Torus(o, z, 6.0, 2.0),
            b: Cyl([7.5, 0.0, 0.0], z, 1.0),
            expect: Some((1, 1, 0, 0)),
        },
        // P2b: pairs only the marcher answers.
        Case {
            name: "rod through a torus tube (marched)",
            a: Torus(o, z, 6.0, 2.0),
            b: Cyl([0.0, 6.0, 0.0], x, 0.5),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "cone through a torus tube (marched)",
            a: Torus(o, z, 6.0, 2.0),
            b: Cone([6.0, 0.0, -10.0], z, 0.05),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "thin torus through a thick tube (marched)",
            a: Torus(o, z, 6.0, 1.0),
            b: Torus([9.0, 0.0, 0.0], y, 3.0, 0.6),
            expect: Some((2, 2, 0, 0)),
        },
        Case {
            name: "spindle torus x tilted plane (marched)",
            a: Torus(o, z, 1.0, 2.0),
            b: Plane([0.0, 0.0, 0.5], [0.1, 0.0, 1.0]),
            expect: Some((1, 1, 0, 0)),
        },
    ]
}

const RUNS: usize = 20;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// What one side gave: topology, worst distance, or why it gave nothing.
struct Side {
    topo: Option<Topo>,
    worst: f64,
    note: String,
    micros: f64,
}

fn samples(c: &dyn Curve) -> Vec<Point3> {
    let r = c.parameter_range();
    if !(r.start.is_finite() && r.end.is_finite()) {
        return Vec::new();
    }
    (0..=64)
        .filter_map(|i| {
            c.point_at(r.start + (r.end - r.start) * i as f64 / 64.0)
                .ok()
        })
        .collect()
}

fn new_side(a: &Posed, b: &Posed, pose: &Pose) -> Side {
    let region = pose.region();
    let run = || intersect_surfaces(a.surface.as_ref(), b.surface.as_ref(), &region);
    let mut times = Vec::with_capacity(RUNS);
    let mut last = None;
    for _ in 0..RUNS {
        let t = Instant::now();
        let r = run();
        times.push(t.elapsed().as_secs_f64() * 1e6);
        last = Some(r);
    }
    let micros = median(times);
    match last {
        Some(Ok(SurfaceIntersection::Meets {
            branches,
            touching,
            nodes,
            cuts,
        })) => {
            let mut worst: f64 = 0.0;
            for br in &branches {
                for p in samples(br.curve.as_curve()) {
                    worst = worst.max((a.dist)(p)).max((b.dist)(p));
                }
            }
            for p in touching.iter().chain(&nodes).chain(&cuts) {
                worst = worst.max((a.dist)(*p)).max((b.dist)(*p));
            }
            let closed = branches.iter().filter(|b| b.closed).count();
            Side {
                topo: Some((branches.len(), closed, nodes.len(), touching.len())),
                worst,
                note: format!("{} cuts", cuts.len()),
                micros,
            }
        }
        Some(Ok(SurfaceIntersection::Coincident)) => Side {
            topo: None,
            worst: f64::NAN,
            note: "coincident".into(),
            micros,
        },
        Some(Err(e)) => Side {
            topo: None,
            worst: f64::NAN,
            note: format!("refused: {e}"),
            micros,
        },
        None => Side {
            topo: None,
            worst: f64::NAN,
            note: "not run".into(),
            micros,
        },
    }
}

fn old_side(a: &Posed, b: &Posed) -> Side {
    let tol = Tolerance::default();
    let run = || old_ssi_for_comparison(a.surface.as_ref(), b.surface.as_ref(), &tol);
    let mut times = Vec::with_capacity(RUNS);
    let mut last = None;
    for _ in 0..RUNS {
        let t = Instant::now();
        let r = run();
        times.push(t.elapsed().as_secs_f64() * 1e6);
        last = Some(r);
    }
    let micros = median(times);
    match last {
        Some(Ok(curves)) => {
            let mut worst: f64 = 0.0;
            let mut closed = 0;
            let mut unbounded = 0;
            // The old `crossings` are the points each curve is pre-split at:
            // the saddle's two crossings, carried by both of its ellipses, and
            // four quarter points on each quartic loop, carried by that loop
            // alone. A node is a point two branches share, so only a crossing
            // carried by two or more curves counts as one.
            let mut seen: Vec<(Point3, usize)> = Vec::new();
            for (i, (_, crossings)) in curves.iter().enumerate() {
                for q in crossings {
                    match seen.iter_mut().find(|(p, _)| p.distance(q) <= 1e-7) {
                        Some((_, first)) if *first != i => *first = usize::MAX,
                        Some(_) => {}
                        None => seen.push((*q, i)),
                    }
                }
            }
            let nodes: Vec<Point3> = seen
                .into_iter()
                .filter(|(_, owner)| *owner == usize::MAX)
                .map(|(p, _)| p)
                .collect();
            for (c, _) in &curves {
                let pts = samples(c.as_ref());
                if pts.is_empty() {
                    unbounded += 1;
                }
                for p in &pts {
                    worst = worst.max((a.dist)(*p)).max((b.dist)(*p));
                }
                let r = c.parameter_range();
                let ends_meet = match (c.point_at(r.start), c.point_at(r.end)) {
                    (Ok(p), Ok(q)) => p.distance(&q) <= 1e-7,
                    _ => false,
                };
                if c.is_closed() || ends_meet {
                    closed += 1;
                }
            }
            // The old SSI reports no isolated touching points.
            Side {
                topo: Some((curves.len(), closed, nodes.len(), 0)),
                worst,
                note: if unbounded > 0 {
                    format!("{unbounded} unbounded curves not sampled")
                } else {
                    String::new()
                },
                micros,
            }
        }
        Some(Err(e)) => Side {
            topo: None,
            worst: f64::NAN,
            note: format!("error: {e:?}").replace(['\n', ','], " "),
            micros,
        },
        None => Side {
            topo: None,
            worst: f64::NAN,
            note: "not run".into(),
            micros,
        },
    }
}

fn topo_text(t: Option<Topo>) -> String {
    match t {
        Some((n, c, k, p)) => format!("{n}b/{c}c/{k}n/{p}t"),
        None => "-".into(),
    }
}

fn right(expect: Option<Topo>, got: Option<Topo>) -> &'static str {
    match (expect, got) {
        (_, None) => "no",
        (None, Some(_)) => "either",
        (Some(e), Some(g)) if e == g => "yes",
        _ => "no",
    }
}

#[test]
fn the_new_ssi_against_the_old_on_quality_and_speed() {
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let mut rows = vec![format!(
        "case,pose,expected,new_topology,new_right,new_max_dist_mm,new_median_us,new_note,\
         old_topology,old_right,old_max_dist_mm,old_median_us,old_note,build"
    )];
    let mut failures = Vec::new();
    println!(
        "{:<36} {:>4} {:>12} | {:>12} {:>6} {:>10} {:>10} | {:>12} {:>6} {:>10} {:>10}",
        "case",
        "pose",
        "expected",
        "new",
        "right",
        "max dist",
        "us",
        "old",
        "right",
        "max dist",
        "us"
    );
    for case in cases() {
        for (k, pose) in poses().iter().enumerate() {
            let (a, b) = (posed(case.a, pose), posed(case.b, pose));
            let new = new_side(&a, &b, pose);
            let old = old_side(&a, &b);
            println!(
                "{:<36} {:>4} {:>12} | {:>12} {:>6} {:>10.2e} {:>10.1} | {:>12} {:>6} {:>10.2e} {:>10.1}",
                case.name,
                k,
                topo_text(case.expect),
                topo_text(new.topo),
                right(case.expect, new.topo),
                new.worst,
                new.micros,
                topo_text(old.topo),
                right(case.expect, old.topo),
                old.worst,
                old.micros
            );
            rows.push(format!(
                "{},{},{},{},{},{:e},{:.1},{},{},{},{:e},{:.1},{},{}",
                case.name.replace(',', ";"),
                k,
                topo_text(case.expect),
                topo_text(new.topo),
                right(case.expect, new.topo),
                new.worst,
                new.micros,
                new.note.replace(',', " "),
                topo_text(old.topo),
                right(case.expect, old.topo),
                old.worst,
                old.micros,
                old.note.replace(',', " "),
                build
            ));
            let topo_ok = right(case.expect, new.topo) != "no";
            if !topo_ok || !(new.worst <= 1e-7 + 1e-12) {
                failures.push(format!(
                    "{} pose {k}: {} ({}) worst {:e}",
                    case.name,
                    topo_text(new.topo),
                    new.note,
                    new.worst
                ));
            }
        }
    }
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.scratch-conformance/p2b/ssi_compare.csv");
    std::fs::write(&out, rows.join("\n") + "\n").unwrap();
    println!("written {}", out.display());
    assert!(
        failures.is_empty(),
        "new solver wrong on:\n{}",
        failures.join("\n")
    );
}
