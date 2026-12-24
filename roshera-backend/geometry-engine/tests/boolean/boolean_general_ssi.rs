// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! The general boolean's surface–surface intersection (phase P2): the
//! tolerance model, the fit contract, the closed forms and the swept-family
//! solver, each pair in several general-position placements fixed here.
//!
//! The on-surface oracle is this file's own closed-form distance, not the
//! module's, so a defect in the module's distances cannot pass both sides.

use geometry_engine::math::{BBox, Point3, Vector3};
use geometry_engine::operations::boolean_general::{
    intersect, tol, AnalyticSurface, BranchCurve, GeneralSsiError, IntersectionBranch,
    IntersectionCurve, SurfaceIntersection,
};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

// ---------------------------------------------------------------- placement

/// A rigid motion: rotation rows `r` then translation `t`.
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

/// The identity and three random-looking placements, fixed.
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
    fn v(&self, x: f64, y: f64, z: f64) -> Vector3 {
        let r = &self.r;
        Vector3::new(
            r[0][0] * x + r[0][1] * y + r[0][2] * z,
            r[1][0] * x + r[1][1] * y + r[1][2] * z,
            r[2][0] * x + r[2][1] * y + r[2][2] * z,
        )
    }
    fn p(&self, x: f64, y: f64, z: f64) -> Point3 {
        self.v(x, y, z) + Vector3::new(self.t[0], self.t[1], self.t[2])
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

// ------------------------------------------------------------------ oracle

/// A surface as this file describes it, with its own distance.
#[derive(Clone, Copy, Debug)]
enum S {
    Plane {
        o: Point3,
        n: Vector3,
    },
    Cyl {
        o: Point3,
        a: Vector3,
        r: f64,
    },
    Cone {
        apex: Point3,
        a: Vector3,
        half: f64,
    },
    Sphere {
        c: Point3,
        r: f64,
    },
    Torus {
        c: Point3,
        a: Vector3,
        big: f64,
        small: f64,
    },
}

fn unitv(v: Vector3) -> Vector3 {
    v * (1.0 / v.magnitude())
}

impl S {
    fn plane(pose: &Pose, o: [f64; 3], n: [f64; 3]) -> S {
        S::Plane {
            o: pose.p(o[0], o[1], o[2]),
            n: unitv(pose.v(n[0], n[1], n[2])),
        }
    }
    fn cyl(pose: &Pose, o: [f64; 3], a: [f64; 3], r: f64) -> S {
        S::Cyl {
            o: pose.p(o[0], o[1], o[2]),
            a: unitv(pose.v(a[0], a[1], a[2])),
            r,
        }
    }
    fn cone(pose: &Pose, apex: [f64; 3], a: [f64; 3], half: f64) -> S {
        S::Cone {
            apex: pose.p(apex[0], apex[1], apex[2]),
            a: unitv(pose.v(a[0], a[1], a[2])),
            half,
        }
    }
    fn sphere(pose: &Pose, c: [f64; 3], r: f64) -> S {
        S::Sphere {
            c: pose.p(c[0], c[1], c[2]),
            r,
        }
    }
    fn torus(pose: &Pose, c: [f64; 3], a: [f64; 3], big: f64, small: f64) -> S {
        S::Torus {
            c: pose.p(c[0], c[1], c[2]),
            a: unitv(pose.v(a[0], a[1], a[2])),
            big,
            small,
        }
    }

    fn build(&self) -> AnalyticSurface {
        match *self {
            S::Plane { o, n } => AnalyticSurface::plane(o, n),
            S::Cyl { o, a, r } => AnalyticSurface::cylinder(o, a, r),
            S::Cone { apex, a, half } => AnalyticSurface::cone(apex, a, half),
            S::Sphere { c, r } => AnalyticSurface::sphere(c, r),
            S::Torus { c, a, big, small } => AnalyticSurface::torus(c, a, big, small),
        }
        .unwrap()
    }

    /// Distance from `p` to the point set, written independently of the
    /// module: a cone is its one nappe along `+a`.
    fn dist(&self, p: Point3) -> f64 {
        match *self {
            S::Plane { o, n } => (p - o).dot(&n).abs(),
            S::Cyl { o, a, r } => {
                let w = p - o;
                let radial = w - a * w.dot(&a);
                (radial.magnitude() - r).abs()
            }
            S::Sphere { c, r } => ((p - c).magnitude() - r).abs(),
            S::Cone { apex, a, half } => {
                // In the half plane through the axis: the nappe is the ray at
                // angle `half` from the axis.
                let w = p - apex;
                let along = w.dot(&a);
                let off = (w - a * along).magnitude();
                let g = (half.sin(), half.cos());
                let t = off * g.0 + along * g.1;
                if t <= 0.0 {
                    w.magnitude()
                } else {
                    let (qx, qy) = (g.0 * t, g.1 * t);
                    ((off - qx).powi(2) + (along - qy).powi(2)).sqrt()
                }
            }
            S::Torus { c, a, big, small } => {
                let w = p - c;
                let h = w.dot(&a);
                let rho = (w - a * h).magnitude();
                (((rho - big).powi(2) + h * h).sqrt() - small).abs()
            }
        }
    }
}

// ------------------------------------------------------------------ checks

/// The result's parts, every point of them checked on both surfaces.
struct Got {
    branches: Vec<IntersectionBranch>,
    touching: Vec<Point3>,
    nodes: Vec<Point3>,
    cuts: Vec<Point3>,
    worst: f64,
}

impl Got {
    fn closed(&self) -> usize {
        self.branches.iter().filter(|b| b.closed).count()
    }
}

/// The oracle's slack over `LINEAR` for its own rounding at coordinates of
/// up to ~1e3: a few ulps.
const SLACK: f64 = 1e-12;

fn samples(b: &IntersectionBranch) -> Vec<Point3> {
    let c = b.curve.as_curve();
    let (lo, hi) = b.range();
    let mut ts: Vec<f64> = (0..=64).map(|i| lo + (hi - lo) * i as f64 / 64.0).collect();
    if let BranchCurve::Fitted(f) = &b.curve {
        // Every interpolation point: the spline's knots inside its domain.
        ts.extend(
            f.approx
                .knots
                .iter()
                .copied()
                .filter(|&k| k >= lo && k <= hi),
        );
    }
    ts.into_iter().map(|t| c.point_at(t).unwrap()).collect()
}

fn meet(a: &S, b: &S, pose: &Pose) -> Got {
    let (sa, sb) = (a.build(), b.build());
    let r = intersect(&sa, &sb, &pose.region())
        .unwrap_or_else(|e| panic!("{a:?} x {b:?}: refused: {e}"));
    let SurfaceIntersection::Meets {
        branches,
        touching,
        nodes,
        cuts,
    } = r
    else {
        panic!("{a:?} x {b:?}: coincident");
    };
    let mut worst: f64 = 0.0;
    let mut on = |p: Point3, what: &str| {
        for s in [a, b] {
            let d = s.dist(p);
            worst = worst.max(d);
            assert!(
                d <= tol::LINEAR + SLACK,
                "{what} {p:?} off {s:?} by {d:e} (pose {pose:?})"
            );
        }
    };
    for br in &branches {
        for p in samples(br) {
            on(p, "branch point");
        }
        if let Some(ends) = br.ends {
            for e in ends {
                on(e, "branch end");
            }
        }
        assert_eq!(br.closed, br.ends.is_none(), "closed iff no ends");
    }
    for p in touching.iter().chain(&nodes).chain(&cuts) {
        on(*p, "point");
    }
    // The other order gives the same counts.
    if let Ok(SurfaceIntersection::Meets {
        branches: b2,
        touching: t2,
        nodes: n2,
        cuts: c2,
    }) = intersect(&sb, &sa, &pose.region())
    {
        assert_eq!(
            (b2.len(), t2.len(), n2.len(), c2.len()),
            (branches.len(), touching.len(), nodes.len(), cuts.len()),
            "order changes the result"
        );
    } else {
        panic!("the other order refused or was coincident");
    }
    Got {
        branches,
        touching,
        nodes,
        cuts,
        worst,
    }
}

fn near(p: Point3, q: Point3, eps: f64) -> bool {
    p.distance(&q) <= eps
}

// ============================================================ 1. tolerances

#[test]
fn tolerances_derive_from_one_linear_tolerance() {
    assert_eq!(tol::LINEAR, 1e-7);
    assert_eq!(tol::ANGULAR, tol::LINEAR / 1000.0);
    assert_eq!(tol::TANGENT, tol::LINEAR / 0.1);
    assert_eq!(tol::param(2.0), 0.5e-7);
    assert_eq!(tol::between(tol::LINEAR, tol::LINEAR), tol::LINEAR);
    assert!((tol::between(3e-7, 2e-7) - 4e-7).abs() <= 1e-22);
}

#[test]
fn a_copy_moved_by_exactly_the_tolerance_is_within_it_however_it_rounds() {
    // A point moved by LINEAR lies LINEAR plus a few ulps of its coordinates
    // away; it is within the tolerance. At least one of these rounds over.
    let mut over = 0;
    for k in 0..200 {
        let x = 1.0 + 4.99 * k as f64;
        let p = Point3::new(x, -x / 3.0, x / 7.0);
        let q = p + Vector3::new(tol::LINEAR, 0.0, 0.0);
        let d = q.distance(&p);
        if d > tol::LINEAR {
            over += 1;
        }
        assert!(tol::within(d, tol::LINEAR, p), "{x}: {d:e}");
    }
    assert!(over > 0, "no case rounded past the tolerance");
    assert!(!tol::within(1.001 * tol::LINEAR, tol::LINEAR, Point3::ZERO));
}

// ============================================================ 2. fit contract

/// The ellipse a plane tilted by `tilt` about y cuts from the cylinder of
/// radius `r` about z, as a closed form `θ → point`.
fn tilted_ellipse(pose: &Pose, r: f64, tilt: f64) -> (S, S, impl Fn(f64) -> Point3 + Copy) {
    let n = [tilt.sin(), 0.0, tilt.cos()];
    let plane = S::plane(pose, [0.0, 0.0, 0.0], n);
    let cyl = S::cyl(pose, [0.0, 0.0, -3.0], [0.0, 0.0, 1.0], r);
    let pose = *pose;
    let f = move |th: f64| {
        let (x, y) = (r * th.cos(), r * th.sin());
        // z on the plane: n·p = 0.
        let z = -(n[0] * x) / n[2];
        pose.p(x, y, z)
    };
    (plane, cyl, f)
}

#[test]
fn a_fit_holds_every_span_within_half_the_tolerance_of_both_surfaces() {
    for pose in poses() {
        let (plane, cyl, f) = tilted_ellipse(&pose, 5.0, 0.7);
        for closed in [true, false] {
            let range = if closed { (0.0, TAU) } else { (0.3, 2.9) };
            let c =
                IntersectionCurve::fit_sampled(&f, range, plane.build(), cyl.build(), closed, 24)
                    .unwrap();
            assert!(
                c.certified_error <= 0.5 * tol::LINEAR,
                "{}",
                c.certified_error
            );
            assert_eq!(c.is_closed(), closed);
            assert_eq!(c.degree(), 3);
            // Through the kernel's own NURBS evaluation, densely, and against
            // the fitted spline evaluated directly.
            let (lo, hi) = c.domain();
            for i in 0..=1024 {
                let t = lo + (hi - lo) * i as f64 / 1024.0;
                let p = geometry_engine::primitives::curve::Curve::point_at(&c.approx, t).unwrap();
                assert!(p.distance(&c.point_at(t)) <= 1e-9, "{t}");
                for s in [&plane, &cyl] {
                    assert!(s.dist(p) <= tol::LINEAR + SLACK, "{t}: {:e}", s.dist(p));
                }
            }
            // An open fit ends on the closed form's ends.
            if !closed {
                let p0 =
                    geometry_engine::primitives::curve::Curve::point_at(&c.approx, lo).unwrap();
                let p1 =
                    geometry_engine::primitives::curve::Curve::point_at(&c.approx, hi).unwrap();
                assert!(near(p0, f(range.0), 1e-9) && near(p1, f(range.1), 1e-9));
            }
        }
    }
}

#[test]
fn a_fit_whose_samples_leave_the_surfaces_is_a_typed_refusal() {
    // Points a micrometre off the cylinder never come within half the
    // tolerance of it, however many there are: the fit gives up at its cap.
    let pose = poses()[1];
    let (plane, cyl, _) = tilted_ellipse(&pose, 5.0, 0.7);
    let (_, _, off) = tilted_ellipse(&pose, 5.0 + 1e-6, 0.7);
    let r = IntersectionCurve::fit_sampled(&off, (0.0, TAU), plane.build(), cyl.build(), true, 24);
    match r {
        Err(GeneralSsiError::FitCapExceeded { worst, .. }) => assert!(worst > 0.5 * tol::LINEAR),
        other => panic!("not refused: {other:?}"),
    }
}

// ============================================================ 3. closed forms

#[test]
fn planes_meet_in_a_line() {
    for pose in poses() {
        let a = S::plane(&pose, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]);
        let b = S::plane(&pose, [2.0, 0.0, 0.0], [1.0, 0.3, 0.2]);
        let g = meet(&a, &b, &pose);
        assert_eq!(g.branches.len(), 1);
        assert!(matches!(g.branches[0].curve, BranchCurve::Line(_)));
        assert!(g.touching.is_empty() && g.nodes.is_empty());
    }
}

#[test]
fn a_plane_across_a_cylinder_cuts_the_ellipse_of_its_axes() {
    for pose in poses() {
        for tilt in [0.2f64, 0.7, 1.3] {
            let r = 4.0;
            let plane = S::plane(&pose, [0.0, 0.0, 2.0], [tilt.sin(), 0.0, tilt.cos()]);
            let cyl = S::cyl(&pose, [1.0, 2.0, -5.0], [0.0, 0.0, 1.0], r);
            let g = meet(&plane, &cyl, &pose);
            assert_eq!((g.branches.len(), g.closed()), (1, 1));
            let BranchCurve::Ellipse(e) = &g.branches[0].curve else {
                panic!("not an ellipse");
            };
            // Axes r / cos(tilt) and r; centre where the axis crosses the plane.
            let (major, minor) = (
                e.major_length.max(e.minor_length),
                e.major_length.min(e.minor_length),
            );
            assert!((major - r / tilt.cos()).abs() <= 1e-9, "{major}");
            assert!((minor - r).abs() <= 1e-9, "{minor}");
            let z = 2.0 - tilt.tan() * 1.0;
            assert!(near(e.center, pose.p(1.0, 2.0, z), 1e-9), "{:?}", e.center);
        }
    }
}

#[test]
fn a_plane_along_a_cylinder_cuts_two_lines_or_touches_along_one() {
    for pose in poses() {
        let cyl = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0);
        let cut = S::plane(&pose, [1.5, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let g = meet(&cut, &cyl, &pose);
        assert_eq!(g.branches.len(), 2);
        assert!(g.branches.iter().all(|b| !b.closed && !b.tangent));
        let touch = S::plane(&pose, [3.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let g = meet(&touch, &cyl, &pose);
        assert_eq!(g.branches.len(), 1);
        assert!(g.branches[0].tangent && matches!(g.branches[0].curve, BranchCurve::Line(_)));
        let miss = S::plane(&pose, [3.0 + 1e-6, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let g = meet(&miss, &cyl, &pose);
        assert!(g.branches.is_empty() && g.touching.is_empty());
        let across = S::plane(&pose, [0.0, 0.0, 7.0], [0.0, 0.0, 1.0]);
        let g = meet(&across, &cyl, &pose);
        let BranchCurve::Circle(c) = &g.branches[0].curve else {
            panic!("not a circle");
        };
        assert!((c.radius() - 3.0).abs() <= 1e-12);
    }
}

#[test]
fn a_plane_cuts_a_sphere_in_a_circle_or_touches_it_at_a_point() {
    for pose in poses() {
        let s = S::sphere(&pose, [1.0, -2.0, 0.5], 5.0);
        let p = S::plane(&pose, [0.0, 0.0, 3.5], [0.0, 0.0, 1.0]);
        let g = meet(&p, &s, &pose);
        let BranchCurve::Circle(c) = &g.branches[0].curve else {
            panic!("not a circle");
        };
        assert!((c.radius() - 4.0).abs() <= 1e-12, "{}", c.radius());
        assert!(near(c.center(), pose.p(1.0, -2.0, 3.5), 1e-9));
        let t = S::plane(&pose, [0.0, 0.0, 5.5], [0.0, 0.0, 1.0]);
        let g = meet(&t, &s, &pose);
        assert!(g.branches.is_empty() && g.touching.len() == 1);
        assert!(near(g.touching[0], pose.p(1.0, -2.0, 5.5), 1e-9));
    }
}

#[test]
fn spheres_meet_in_the_circle_of_their_radical_plane_or_touch() {
    for pose in poses() {
        // Centres 6 apart along a diagonal, radii 5 and 4: the circle lies
        // x = (36 + 25 − 16) / 12 = 3.75 from the first centre, radius √(25 − x²).
        let d = unitv(Vector3::new(1.0, 2.0, -2.0));
        let a = S::sphere(&pose, [0.0, 0.0, 0.0], 5.0);
        let b = S::sphere(&pose, [6.0 * d.x, 6.0 * d.y, 6.0 * d.z], 4.0);
        let g = meet(&a, &b, &pose);
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
        let BranchCurve::Circle(c) = &g.branches[0].curve else {
            panic!("not a circle");
        };
        let x = 3.75;
        assert!((c.radius() - (25.0f64 - x * x).sqrt()).abs() <= 1e-9);
        assert!(near(c.center(), pose.p(x * d.x, x * d.y, x * d.z), 1e-9));
        // Touching outside (5 + 4 = 9) and inside (5 − 4 = 1).
        for (gap, at) in [(9.0, 5.0), (1.0, 5.0)] {
            let b = S::sphere(&pose, [gap * d.x, gap * d.y, gap * d.z], 4.0);
            let g = meet(&a, &b, &pose);
            assert!(g.branches.is_empty() && g.touching.len() == 1, "{gap}");
            assert!(near(
                g.touching[0],
                pose.p(at * d.x, at * d.y, at * d.z),
                1e-9
            ));
        }
        // Concentric spheres of other radii never meet.
        let c = S::sphere(&pose, [0.0, 0.0, 0.0], 2.0);
        let g = meet(&a, &c, &pose);
        assert!(g.branches.is_empty() && g.touching.is_empty());
    }
}

#[test]
fn equal_crossing_cylinders_are_two_ellipses_meeting_at_two_nodes() {
    for pose in poses() {
        for angle in [FRAC_PI_2, PI / 3.0] {
            let r = 2.5;
            let a = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], r);
            let b = S::cyl(&pose, [0.0, 0.0, 0.0], [angle.cos(), angle.sin(), 0.0], r);
            let g = meet(&a, &b, &pose);
            assert_eq!((g.branches.len(), g.closed()), (2, 2), "{angle}");
            assert!(g
                .branches
                .iter()
                .all(|b| matches!(b.curve, BranchCurve::Ellipse(_))));
            assert_eq!(g.nodes.len(), 2);
            assert!(g.touching.is_empty());
            for z in [r, -r] {
                assert!(g.nodes.iter().any(|n| near(*n, pose.p(0.0, 0.0, z), 1e-9)));
            }
        }
        // Axes missing by what a placement leaves are still the closed form;
        // by half the tolerance, one loop that passes the nodes and is on both.
        for (miss, topo) in [(5e-11, (2, 2, 2)), (0.5e-7, (1, 1, 0))] {
            let a = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 2.5);
            let b = S::cyl(&pose, [0.0, 0.0, miss], [0.0, 1.0, 0.0], 2.5);
            let g = meet(&a, &b, &pose);
            assert_eq!(
                (g.branches.len(), g.closed(), g.nodes.len()),
                topo,
                "{miss}"
            );
            assert!(g.branches.iter().all(|b| b.curve.is_exact()), "{miss}");
        }
    }
}

#[test]
fn parallel_cylinders_meet_in_lines_or_touch_along_one() {
    for pose in poses() {
        let a = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0);
        let b = S::cyl(&pose, [4.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0);
        let g = meet(&a, &b, &pose);
        assert_eq!(g.branches.len(), 2);
        let t = S::cyl(&pose, [5.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0);
        let g = meet(&a, &t, &pose);
        assert!(g.branches.len() == 1 && g.branches[0].tangent);
    }
}

#[test]
fn a_plane_cuts_a_cone_in_an_ellipse_hyperbola_or_parabola() {
    for pose in poses() {
        let half = 0.5f64;
        let cone = S::cone(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], half);
        // Across the axis: a circle of radius h·tan(half).
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 6.0], [0.0, 0.0, 1.0]),
            &cone,
            &pose,
        );
        let BranchCurve::Circle(c) = &g.branches[0].curve else {
            panic!("not a circle");
        };
        assert!((c.radius() - 6.0 * half.tan()).abs() <= 1e-9);
        // Below the apex, across the axis: the other nappe, which is no part.
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, -6.0], [0.0, 0.0, 1.0]),
            &cone,
            &pose,
        );
        assert!(g.branches.is_empty() && g.touching.is_empty());
        // Tilted less than the generators: an ellipse.
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 6.0], [0.4, 0.0, 1.0]),
            &cone,
            &pose,
        );
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
        assert!(matches!(g.branches[0].curve, BranchCurve::Ellipse(_)));
        // Along the axis, off it: one branch of a hyperbola on this nappe.
        let g = meet(
            &S::plane(&pose, [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            &cone,
            &pose,
        );
        assert_eq!((g.branches.len(), g.closed()), (1, 0));
        assert!(g.branches[0].curve.is_exact());
        // Parallel to a generator: a parabola.
        let n = [half.cos(), 0.0, -half.sin()];
        let g = meet(&S::plane(&pose, [0.0, 0.0, 2.0], n), &cone, &pose);
        assert_eq!((g.branches.len(), g.closed()), (1, 0));
        // Through the apex holding the axis: two generators crossing there.
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            &cone,
            &pose,
        );
        assert_eq!(g.branches.len(), 2);
        assert_eq!(g.nodes.len(), 1);
        assert!(near(g.nodes[0], pose.p(0.0, 0.0, 0.0), 1e-9));
        // Through the apex, steeper than the cone: the apex alone.
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 0.0], [0.1, 0.0, 1.0]),
            &cone,
            &pose,
        );
        assert!(g.branches.is_empty() && g.touching.len() == 1);
    }
}

#[test]
fn coaxial_surfaces_meet_in_circles_on_the_cones_own_nappe() {
    for pose in poses() {
        // A cylinder r 3 through a sphere r 5 on its axis: circles at z = ±4.
        let cyl = S::cyl(&pose, [0.0, 0.0, -9.0], [0.0, 0.0, 1.0], 3.0);
        let sph = S::sphere(&pose, [0.0, 0.0, 0.0], 5.0);
        let g = meet(&cyl, &sph, &pose);
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
        // A cone of half angle 30° with a sphere centred 10 up its axis:
        // r 6 cuts both of its circles on the nappe, r 12 one (the other lies
        // on the nappe the kernel's cone does not have).
        let cone = S::cone(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], PI / 6.0);
        for (r, want) in [(6.0, 2), (12.0, 1)] {
            let g = meet(&cone, &S::sphere(&pose, [0.0, 0.0, 10.0], r), &pose);
            assert_eq!(g.branches.len(), want, "r {r}");
        }
        // A plane square to a torus's axis at height 1 < minor 2: two circles
        // of radii 6 ± √3; at height 2 one circle along which they touch.
        let torus = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 6.0, 2.0);
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]),
            &torus,
            &pose,
        );
        let mut radii: Vec<f64> = g
            .branches
            .iter()
            .map(|b| match &b.curve {
                BranchCurve::Circle(c) => c.radius(),
                _ => panic!("not a circle"),
            })
            .collect();
        radii.sort_by(f64::total_cmp);
        assert!((radii[0] - (6.0 - 3f64.sqrt())).abs() <= 1e-9);
        assert!((radii[1] - (6.0 + 3f64.sqrt())).abs() <= 1e-9);
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 2.0], [0.0, 0.0, 1.0]),
            &torus,
            &pose,
        );
        assert!(g.branches.len() == 1 && g.branches[0].tangent);
        // A plane holding the axis: the two meridian circles.
        let g = meet(
            &S::plane(&pose, [0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            &torus,
            &pose,
        );
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
        // A sphere about the torus's centre of the spine's radius: two circles.
        let g = meet(&torus, &S::sphere(&pose, [0.0, 0.0, 0.0], 6.0), &pose);
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
    }
}

#[test]
fn a_cone_whose_apex_sits_on_a_sphere_meets_it_there_alone() {
    for pose in poses() {
        // The axis leans 20° off the line to the centre, so no closed form of
        // revolution applies: the apex alone, which is no branch.
        let lean = 20f64.to_radians();
        let cone = S::cone(
            &pose,
            [0.0, 0.0, 0.0],
            [lean.sin(), 0.0, lean.cos()],
            PI / 6.0,
        );
        let ball = S::sphere(&pose, [0.0, 0.0, -3.0], 3.0);
        let g = meet(&cone, &ball, &pose);
        assert!(g.branches.is_empty() && g.nodes.is_empty());
        // On the axis it is the coaxial closed form's single point.
        let upright = S::cone(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], PI / 6.0);
        let g = meet(&upright, &ball, &pose);
        assert!(g.branches.is_empty() && g.touching.len() == 1);
    }
}

#[test]
fn tori_of_one_tube_side_by_side_meet_in_closed_loops_crossing_at_four_nodes() {
    for pose in poses() {
        let a = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 5.0, 1.0);
        let b = S::torus(&pose, [3.0, 0.0, 0.0], [0.0, 0.0, 1.0], 4.0, 1.0);
        let g = meet(&a, &b, &pose);
        assert!(!g.branches.is_empty() && g.closed() == g.branches.len());
        assert_eq!(g.nodes.len(), 4);
    }
}

#[test]
fn a_cone_across_a_cylinder_is_answered_exactly_not_refused() {
    // P2a refused this pair (NoClosedForm). Since P2b the cylinder's
    // generators (or the cone's rays) cross the other quadric along chords:
    // every branch is the exact chord, on both surfaces to rounding.
    let pose = poses()[2];
    let (cone_s, cyl_s) = (
        S::cone(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.4),
        S::cyl(&pose, [1.0, 0.0, 3.0], [0.0, 1.0, 0.2], 1.0),
    );
    let g = meet(&cone_s, &cyl_s, &pose);
    assert!(!g.branches.is_empty());
    assert!(g.branches.iter().all(|b| b.curve.is_exact()));
    assert!(g.worst <= 1e-12, "{:e}", g.worst);
}

// ============================================================ 4. swept family

#[test]
fn perpendicular_cylinders_touching_outside_meet_at_one_point() {
    for pose in poses() {
        let big = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 4.0);
        for dz in [0.0, 5e-8, -5e-8] {
            let small = S::cyl(&pose, [0.0, 0.0, 5.5 + dz], [0.0, 1.0, 0.0], 1.5);
            let g = meet(&big, &small, &pose);
            assert!(g.branches.is_empty() && g.touching.len() == 1, "{dz}");
            assert!(near(g.touching[0], pose.p(0.0, 0.0, 4.0 + 0.5 * dz), 1e-9));
        }
        let apart = S::cyl(&pose, [0.0, 0.0, 5.5 + 1e-6], [0.0, 1.0, 0.0], 1.5);
        let g = meet(&big, &apart, &pose);
        assert!(g.branches.is_empty() && g.touching.is_empty());
        let into = S::cyl(&pose, [0.0, 0.0, 5.5 - 1e-6], [0.0, 1.0, 0.0], 1.5);
        let g = meet(&big, &into, &pose);
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
        assert!(g.touching.is_empty());
    }
}

#[test]
fn unequal_oblique_cylinders_meet_in_one_loop_or_two() {
    for pose in poses() {
        let big = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0);
        // Through the axis, square and oblique, and 1.5 off: two loops.
        for (z, dir) in [
            (0.0, [0.0, 1.0, 0.0]),
            (0.0, [0.6, 0.8, 0.0]),
            (1.5, [0.3, 1.0, 0.0]),
        ] {
            let small = S::cyl(&pose, [0.0, -10.0, z], dir, 2.0);
            let g = meet(&big, &small, &pose);
            assert_eq!((g.branches.len(), g.closed()), (2, 2), "{z} {dir:?}");
            assert!(g.nodes.is_empty() && g.touching.is_empty());
            // Each loop is the swept family's own closed form, not a fit.
            assert!(g.branches.iter().all(|b| b.curve.is_exact()));
        }
        // 4 off: only the generators nearer the axis cross, in one loop.
        let half = S::cyl(&pose, [0.0, 0.0, 4.0], [0.0, 1.0, 0.0], 2.0);
        let g = meet(&big, &half, &pose);
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
    }
}

#[test]
fn cylinders_whose_radii_differ_by_a_micrometre_cross_in_two_loops() {
    for pose in poses() {
        let a = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 3.0 + 1e-6);
        let b = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 1.0, 0.0], 3.0);
        let g = meet(&a, &b, &pose);
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
        assert!(g.nodes.is_empty() && g.touching.is_empty());
    }
}

#[test]
fn equal_cylinders_whose_axes_miss_by_the_tolerance_stay_on_both() {
    // At the closed form's edge: either the two ellipses with their nodes, or
    // the swept family's branches; every point on both surfaces either way.
    for pose in poses() {
        let a = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 2.5);
        let b = S::cyl(&pose, [0.0, 0.0, 1e-7], [0.0, 1.0, 0.0], 2.5);
        let g = meet(&a, &b, &pose);
        // The closed form's two ellipses through two nodes, where the axes'
        // gap rounds to within the tolerance; past it the sweep's one loop:
        // the generators miss the other cylinder about one node (the sheets
        // turn there) and cross it about the other (the sheets pass apart).
        let topo = (
            g.branches.len(),
            g.closed(),
            g.nodes.len(),
            g.touching.len(),
        );
        assert!(topo == (2, 2, 2, 0) || topo == (1, 1, 0, 0), "{topo:?}");
    }
}

#[test]
fn a_cylinder_touching_another_inside_crosses_it_through_the_node() {
    for pose in poses() {
        let big = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0);
        let small = S::cyl(&pose, [0.0, 0.0, 3.0], [0.0, 1.0, 0.0], 2.0);
        let g = meet(&big, &small, &pose);
        let node = pose.p(0.0, 0.0, 5.0);
        assert_eq!(g.nodes.len(), 1);
        assert!(near(g.nodes[0], node, 1e-9));
        assert_eq!(g.branches.len(), 4);
        for b in &g.branches {
            assert!(!b.closed);
            let [p, q] = b.ends.unwrap();
            assert!(near(p, node, 1e-9) || near(q, node, 1e-9));
        }
    }
}

#[test]
fn a_node_off_by_more_than_rounding_is_no_node() {
    // Short of touching by 0.8e-7, or by 1e-9: the members there cross by that
    // margin, and bending both branches onto one point would move them off
    // the surfaces by up to it. They pass 1e-4 apart and more.
    for pose in poses() {
        let big = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0);
        for dz in [-0.8e-7, 0.8e-7, -1e-9, 1e-9] {
            let small = S::cyl(&pose, [0.0, 0.0, 3.0 + dz], [0.0, 1.0, 0.0], 2.0);
            let g = meet(&big, &small, &pose);
            assert!(g.nodes.is_empty(), "{dz}");
            assert!(g.branches.iter().all(|b| b.curve.is_exact()), "{dz}");
        }
    }
}

#[test]
fn spheres_against_cylinders_touch_at_a_point_or_cross_in_loops() {
    for pose in poses() {
        let c = S::cyl(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0);
        let g = meet(&c, &S::sphere(&pose, [5.0, 0.0, 0.0], 3.0), &pose);
        assert!(g.branches.is_empty() && g.touching.len() == 1);
        assert!(near(g.touching[0], pose.p(2.0, 0.0, 0.0), 1e-9));
        let g = meet(&c, &S::sphere(&pose, [5.0, 0.0, 0.0], 4.0), &pose);
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
        // Touching from inside, off the axis.
        let g = meet(&c, &S::sphere(&pose, [1.0, 0.0, 0.0], 1.0), &pose);
        assert!(g.branches.is_empty() && g.touching.len() == 1);
        assert!(near(g.touching[0], pose.p(2.0, 0.0, 0.0), 1e-9));
        let g = meet(&c, &S::sphere(&pose, [1.0, 0.0, 0.0], 3.5), &pose);
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
    }
}

#[test]
fn planes_along_a_torus_touch_it_or_cut_it_in_spiric_sections() {
    for pose in poses() {
        let t = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 6.0, 2.0);
        let g = meet(
            &t,
            &S::plane(&pose, [8.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            &pose,
        );
        assert!(g.branches.is_empty() && g.touching.len() == 1);
        assert!(near(g.touching[0], pose.p(8.0, 0.0, 0.0), 1e-9));
        let g = meet(
            &t,
            &S::plane(&pose, [7.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            &pose,
        );
        assert_eq!((g.branches.len(), g.closed()), (1, 1));
        // x = 4 touches the inner equator: a lemniscate whose lobes cross
        // there, each lobe two branches from the node to the turns at
        // y = ±√48 on the outer equator.
        let g = meet(
            &t,
            &S::plane(&pose, [4.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            &pose,
        );
        assert_eq!(g.branches.len(), 4);
        assert_eq!(g.nodes.len(), 1);
        assert!(near(g.nodes[0], pose.p(4.0, 0.0, 0.0), 1e-9));
        for y in [48f64.sqrt(), -48f64.sqrt()] {
            assert!(g.cuts.iter().any(|p| near(*p, pose.p(4.0, y, 0.0), 1e-8)));
        }
        let g = meet(
            &t,
            &S::plane(&pose, [0.0, 0.0, 1.0], [-0.1, 0.0, 1.0]),
            &pose,
        );
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
    }
}

#[test]
fn spheres_against_a_torus_touch_at_a_point_or_along_a_meridian() {
    for pose in poses() {
        let t = S::torus(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 6.0, 2.0);
        let g = meet(&t, &S::sphere(&pose, [6.0, 0.0, 3.0], 1.0), &pose);
        assert!(g.branches.is_empty() && g.touching.len() == 1);
        assert!(near(g.touching[0], pose.p(6.0, 0.0, 2.0), 1e-9));
        let g = meet(&t, &S::sphere(&pose, [6.0, 0.0, 0.0], 2.0), &pose);
        assert!(g.touching.is_empty() && g.branches.len() == 1 && g.branches[0].tangent);
        let g = meet(&t, &S::sphere(&pose, [6.0, 0.0, 0.0], 2.5), &pose);
        assert_eq!((g.branches.len(), g.closed()), (2, 2));
    }
}

// ======================================================= P2b 1. exact sweeps

/// The swept-family pairs of P2a, each a case: the two surfaces and the
/// branch count. Every one is exact: no node is bent (the nodes here are
/// exact touchings, their margin rounding).
fn swept_cases(pose: &Pose) -> Vec<(&'static str, S, S, usize)> {
    let x = [1.0, 0.0, 0.0];
    let y = [0.0, 1.0, 0.0];
    let z = [0.0, 0.0, 1.0];
    let o = [0.0, 0.0, 0.0];
    let torus = S::torus(pose, o, z, 6.0, 2.0);
    vec![
        (
            "cylinders, two loops",
            S::cyl(pose, o, x, 5.0),
            S::cyl(pose, [0.0, -10.0, 1.5], [0.3, 1.0, 0.0], 2.0),
            2,
        ),
        (
            "cylinders, one loop",
            S::cyl(pose, o, x, 5.0),
            S::cyl(pose, [0.0, 0.0, 4.0], y, 2.0),
            1,
        ),
        (
            "cylinder touching inside",
            S::cyl(pose, o, x, 5.0),
            S::cyl(pose, [0.0, 0.0, 3.0], y, 2.0),
            4,
        ),
        (
            "cylinder radii 1e-6 apart",
            S::cyl(pose, o, x, 3.0 + 1e-6),
            S::cyl(pose, o, y, 3.0),
            2,
        ),
        (
            "cylinder x sphere, one loop",
            S::cyl(pose, o, z, 2.0),
            S::sphere(pose, [5.0, 0.0, 0.0], 4.0),
            1,
        ),
        (
            "cylinder x sphere, two loops",
            S::cyl(pose, o, z, 2.0),
            S::sphere(pose, [1.0, 0.0, 0.0], 3.5),
            2,
        ),
        (
            "plane x torus, one loop",
            torus,
            S::plane(pose, [7.0, 0.0, 0.0], x),
            1,
        ),
        (
            "plane x torus, lemniscate",
            torus,
            S::plane(pose, [4.0, 0.0, 0.0], x),
            4,
        ),
        (
            "plane x torus, two loops",
            torus,
            S::plane(pose, [0.0, 0.0, 1.0], [-0.1, 0.0, 1.0]),
            2,
        ),
        (
            "sphere x torus, two loops",
            torus,
            S::sphere(pose, [6.0, 0.0, 0.0], 2.5),
            2,
        ),
    ]
}

/// The exactness bound: within 1e-12 of both surfaces, the oracle's own
/// rounding at coordinates of ~1e2 included.
const EXACT: f64 = 1e-12;

#[test]
fn swept_branches_are_exact_to_rounding_not_fitted() {
    let mut worst: f64 = 0.0;
    for pose in poses() {
        for (name, a, b, count) in swept_cases(&pose) {
            let g = meet(&a, &b, &pose);
            assert_eq!(g.branches.len(), count, "{name}");
            for br in &g.branches {
                assert!(br.curve.is_exact(), "{name}: a branch is not exact");
                let c = br.curve.as_curve();
                let (lo, hi) = br.range();
                for i in 0..=1024 {
                    let p = c.point_at(lo + (hi - lo) * i as f64 / 1024.0).unwrap();
                    for s in [&a, &b] {
                        let d = s.dist(p);
                        worst = worst.max(d);
                        assert!(d <= EXACT, "{name}: {d:e} off {s:?}");
                    }
                }
            }
        }
    }
    println!("worst distance over every swept branch: {worst:e}");
}

/// The first and second derivatives against central differences of the
/// position, through each branch's turns: the charts make the branch smooth
/// there, and the jets differentiate it exactly.
#[test]
fn swept_branch_derivatives_match_the_position() {
    use geometry_engine::primitives::curve::Curve;
    for pose in poses() {
        for (name, a, b, _) in swept_cases(&pose) {
            let g = meet(&a, &b, &pose);
            for br in &g.branches {
                let c: &dyn Curve = br.curve.as_curve();
                let (lo, hi) = br.range();
                let span = hi - lo;
                let h = 1e-5 * span;
                // Uniformly, and crowded at the ends and the middle, where
                // the charts have their turns.
                let mut ts: Vec<f64> = (1..64).map(|i| lo + span * i as f64 / 64.0).collect();
                for e in [1e-7, 1e-6, 3e-5, 1e-4, 1e-3, 1e-2] {
                    ts.extend([lo + span * e + 2.0 * h, hi - span * e - 2.0 * h]);
                    ts.extend([0.5 * (lo + hi) + span * e, 0.5 * (lo + hi) - span * e]);
                }
                for t in ts {
                    let e = c.evaluate(t).unwrap();
                    // Central differences at h and h/2, Richardson-combined:
                    // O(h⁴), so a feature a few steps wide is still resolved.
                    let cd = |f: &dyn Fn(f64) -> Vector3| {
                        let d = |k: f64| (f(t + k) - f(t - k)) * (0.5 / k);
                        (d(0.5 * h) * 4.0 - d(h)) * (1.0 / 3.0)
                    };
                    let fd1 = cd(&|x| c.point_at(x).unwrap());
                    let scale = e.derivative1.magnitude().max(1.0);
                    assert!(
                        (fd1 - e.derivative1).magnitude() <= 1e-5 * scale,
                        "{name} t {t}: d1 {:?} vs {fd1:?}",
                        e.derivative1
                    );
                    let fd2 = cd(&|x| c.evaluate(x).unwrap().derivative1);
                    let d2 = e.derivative2.unwrap();
                    let scale = d2.magnitude().max(scale);
                    assert!(
                        (fd2 - d2).magnitude() <= 1e-4 * scale,
                        "{name} t {t}: d2 {d2:?} vs {fd2:?}"
                    );
                }
            }
        }
    }
}

/// A turn's point lies where the two signs of the chord meet; the branch
/// passes through it smoothly, its speed bounded away from zero.
#[test]
fn a_loop_passes_its_turns_at_a_finite_nonzero_speed() {
    use geometry_engine::primitives::curve::Curve;
    for pose in poses() {
        let a = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0);
        let b = S::cyl(&pose, [0.0, 0.0, 4.0], [0.0, 1.0, 0.0], 2.0);
        let g = meet(&a, &b, &pose);
        assert_eq!(g.branches.len(), 1);
        let c: &dyn Curve = g.branches[0].curve.as_curve();
        let (lo, hi) = g.branches[0].range();
        let speeds: Vec<f64> = (0..=4096)
            .map(|i| {
                c.evaluate(lo + (hi - lo) * i as f64 / 4096.0)
                    .unwrap()
                    .derivative1
                    .magnitude()
            })
            .collect();
        let (min, max) = speeds
            .iter()
            .fold((f64::INFINITY, 0.0f64), |(a, b), &s| (a.min(s), b.max(s)));
        assert!(min > 1e-3 * max, "speed {min:e} .. {max:e}");
    }
}

// ====================================================== P2b 2. ruled chords

/// Rulings of a cylinder or a cone against a quadric, and a cylinder along a
/// torus's axis: the surfaces and the closed loops they meet in.
fn ruled_cases(pose: &Pose) -> Vec<(&'static str, S, S, usize)> {
    let y = [0.0, 1.0, 0.0];
    let z = [0.0, 0.0, 1.0];
    let o = [0.0, 0.0, 0.0];
    let cone = S::cone(pose, o, z, 0.5);
    let torus = S::torus(pose, o, z, 6.0, 2.0);
    vec![
        // At z = 6 the cone is 3.28 across; a cylinder of radius 1 square to
        // its axis there passes in and out of it.
        (
            "cone x cylinder, through",
            cone,
            S::cyl(pose, [0.0, 0.0, 6.0], y, 1.0),
            2,
        ),
        // Its generators at x = 2.8 + cos θ reach past the wall at θ = 0.
        (
            "cone x cylinder, a bite",
            cone,
            S::cyl(pose, [2.8, 0.0, 6.0], y, 1.0),
            1,
        ),
        // A sphere across the wall, off the axis.
        (
            "cone x sphere, a bite",
            cone,
            S::sphere(pose, [2.0, 0.0, 6.0], 1.5),
            1,
        ),
        // A sphere every ray crosses, in and out: two loops.
        (
            "cone x sphere, through",
            cone,
            S::sphere(pose, [0.5, 0.0, 6.0], 4.0),
            2,
        ),
        // A narrow cone along y passes through the wide one.
        (
            "cone x cone, through",
            cone,
            S::cone(pose, [0.0, -10.0, 6.0], y, 0.2),
            2,
        ),
        // A cylinder along the torus's axis inside the tube's reach: every
        // generator crosses the tube twice, above and below.
        (
            "cylinder along torus, through",
            torus,
            S::cyl(pose, [6.0, 0.0, 0.0], z, 1.0),
            2,
        ),
        // Half out of reach: one loop.
        (
            "cylinder along torus, a bite",
            torus,
            S::cyl(pose, [7.5, 0.0, 0.0], z, 1.0),
            1,
        ),
    ]
}

#[test]
fn rulings_cross_quadrics_in_exact_loops_on_the_cones_own_nappe() {
    let mut worst: f64 = 0.0;
    for pose in poses() {
        for (name, a, b, count) in ruled_cases(&pose) {
            let g = meet(&a, &b, &pose);
            assert_eq!((g.branches.len(), g.closed()), (count, count), "{name}");
            assert!(g.nodes.is_empty() && g.touching.is_empty(), "{name}");
            for br in &g.branches {
                assert!(br.curve.is_exact(), "{name}: not exact");
                let c = br.curve.as_curve();
                let (lo, hi) = br.range();
                for i in 0..=1024 {
                    let p = c.point_at(lo + (hi - lo) * i as f64 / 1024.0).unwrap();
                    for s in [&a, &b] {
                        let d = s.dist(p);
                        worst = worst.max(d);
                        assert!(d <= EXACT, "{name}: {d:e} off {s:?}");
                    }
                }
            }
        }
    }
    println!("worst distance over every ruled branch: {worst:e}");
}

#[test]
fn a_cone_whose_far_nappe_alone_meets_a_quadric_meets_nothing() {
    // The kernel's cone is one nappe: a sphere below the apex meets only the
    // nappe the cone does not have, so the chords' loops there are dropped.
    for pose in poses() {
        let cone = S::cone(&pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.5);
        let g = meet(&cone, &S::sphere(&pose, [0.5, 0.0, -6.0], 4.0), &pose);
        assert!(g.branches.is_empty() && g.touching.is_empty());
        let g = meet(
            &cone,
            &S::cyl(&pose, [0.0, 0.0, -6.0], [0.0, 1.0, 0.0], 1.0),
            &pose,
        );
        assert!(g.branches.is_empty());
    }
}

#[test]
fn ruled_branch_derivatives_match_the_position() {
    use geometry_engine::primitives::curve::Curve;
    for pose in poses() {
        for (name, a, b, _) in ruled_cases(&pose) {
            let g = meet(&a, &b, &pose);
            for br in &g.branches {
                let c: &dyn Curve = br.curve.as_curve();
                let (lo, hi) = br.range();
                let h = 1e-5 * (hi - lo);
                for i in 0..=256 {
                    let t = lo + (hi - lo) * i as f64 / 256.0;
                    let e = c.evaluate(t).unwrap();
                    let d = |k: f64| {
                        (c.point_at(t + k).unwrap() - c.point_at(t - k).unwrap()) * (0.5 / k)
                    };
                    let fd1 = (d(0.5 * h) * 4.0 - d(h)) * (1.0 / 3.0);
                    let scale = e.derivative1.magnitude().max(1.0);
                    assert!(
                        (fd1 - e.derivative1).magnitude() <= 1e-5 * scale,
                        "{name} t {t}: d1 {:?} vs {fd1:?}",
                        e.derivative1
                    );
                }
            }
        }
    }
}

// ====================================================== P2b 3. the marcher

/// A thin torus whose tube pokes `depth` into a thick one's at the thick
/// one's `(u, v) = (0.6, 0.9)`, touching it there from outside at the thin
/// one's `v = π/4`: one small loop, away from every quarter-turn cut of
/// either torus's angles, so that only the normal-cone loop test seeds it.
fn poking_torus(pose: &Pose, depth: f64) -> (S, S) {
    let (big, small) = (6.0, 2.0);
    let (u, v) = (0.6f64, 0.9f64);
    let e = Vector3::new(u.cos(), u.sin(), 0.0);
    let z = Vector3::new(0.0, 0.0, 1.0);
    let p = e * (big + small * v.cos()) + z * (small * v.sin());
    let n = e * v.cos() + z * v.sin();
    let (rb, rs) = (1.5, 0.5);
    // m points into the thick torus; k is square to it.
    let m = -n;
    let k = unitv(m.cross(&Vector3::new(0.3, -0.7, 0.5)));
    let c45 = std::f64::consts::FRAC_1_SQRT_2;
    let eb = m * c45 + k * c45;
    let zb = m * c45 - k * c45;
    // The thin tube's centre at the poke, and its torus's centre.
    let cb = p + n * (rs - depth);
    let ob = cb - eb * rb;
    (
        S::torus(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], big, small),
        S::torus(pose, [ob.x, ob.y, ob.z], [zb.x, zb.y, zb.z], rb, rs),
    )
}

/// Pairs no closed form or family covers: the branch count, all closed.
fn marched_cases(pose: &Pose) -> Vec<(&'static str, S, S, usize)> {
    let x = [1.0, 0.0, 0.0];
    let y = [0.0, 1.0, 0.0];
    let z = [0.0, 0.0, 1.0];
    let o = [0.0, 0.0, 0.0];
    let (thick, poke) = poking_torus(pose, 0.05);
    vec![
        // A rod along x inside the tube for |x| < √28: out through the tube
        // wall at either end.
        (
            "rod through a torus tube",
            S::torus(pose, o, z, 6.0, 2.0),
            S::cyl(pose, [0.0, 6.0, 0.0], x, 0.5),
            2,
        ),
        // A slender cone up through the tube: in at the bottom, out at the
        // top.
        (
            "cone through a torus tube",
            S::torus(pose, o, z, 6.0, 2.0),
            S::cone(pose, [6.0, 0.0, -10.0], z, 0.05),
            2,
        ),
        // A thin torus whose spine crosses the thick one's square to it.
        (
            "thin torus through a thick tube",
            S::torus(pose, o, z, 6.0, 1.0),
            S::torus(pose, [9.0, 0.0, 0.0], y, 3.0, 0.6),
            2,
        ),
        ("thin torus poking a thick one", thick, poke, 1),
        // The spindle torus's outer surface, the apple, cut once.
        (
            "spindle torus cut by a tilted plane",
            S::torus(pose, o, z, 1.0, 2.0),
            S::plane(pose, [0.0, 0.0, 0.5], [0.1, 0.0, 1.0]),
            1,
        ),
    ]
}

#[test]
fn the_marcher_traces_every_loop_no_closed_form_covers() {
    for pose in poses() {
        for (name, a, b, count) in marched_cases(&pose) {
            let g = meet(&a, &b, &pose);
            assert_eq!((g.branches.len(), g.closed()), (count, count), "{name}");
            assert!(g.nodes.is_empty() && g.touching.is_empty(), "{name}");
        }
    }
}

#[test]
fn a_loop_inside_one_cell_pair_is_seeded_by_the_loop_test() {
    // Shallower pokes make smaller loops: a millimetre's hundredth deep is a
    // loop about 0.1 mm across.
    for pose in poses() {
        for depth in [0.05, 0.01] {
            let (thick, poke) = poking_torus(&pose, depth);
            let g = meet(&thick, &poke, &pose);
            assert_eq!((g.branches.len(), g.closed()), (1, 1), "{depth}");
        }
    }
}

#[test]
fn no_pair_of_the_five_kinds_has_no_answer() {
    // One general placement per kind, and a second for pairs of one kind.
    let kinds = |pose: &Pose| {
        [
            [
                S::plane(pose, [0.3, 0.2, 0.5], [0.2, 0.3, 1.0]),
                S::plane(pose, [0.0, 0.0, 0.0], [1.0, 0.2, 0.1]),
            ],
            [
                S::cyl(pose, [0.1, -0.2, 0.0], [0.3, 1.0, 0.2], 1.3),
                S::cyl(pose, [0.4, 0.0, 0.3], [1.0, 0.1, -0.2], 0.9),
            ],
            [
                S::cone(pose, [0.2, 0.1, -4.0], [0.1, 0.05, 1.0], 0.45),
                S::cone(pose, [0.3, -6.0, 0.2], [0.05, 1.0, 0.1], 0.35),
            ],
            [
                S::sphere(pose, [0.5, 0.3, 0.4], 2.1),
                S::sphere(pose, [1.5, 0.2, -0.3], 1.8),
            ],
            [
                S::torus(pose, [0.0, 0.0, 0.0], [0.15, -0.1, 1.0], 3.0, 1.0),
                S::torus(pose, [1.2, 0.4, -0.3], [1.0, 0.2, 0.3], 2.5, 0.8),
            ],
        ]
    };
    for pose in poses() {
        let k = kinds(&pose);
        for i in 0..5 {
            for j in i..5 {
                let (a, b) = (k[i][0], k[j][if i == j { 1 } else { 0 }]);
                match intersect(&a.build(), &b.build(), &pose.region()) {
                    Err(GeneralSsiError::NoClosedForm { .. }) => {
                        panic!("{a:?} x {b:?}: no closed form reached the caller")
                    }
                    Err(e) => panic!("{a:?} x {b:?}: refused: {e}"),
                    Ok(_) => {
                        // Every point of every branch on both surfaces.
                        meet(&a, &b, &pose);
                    }
                }
            }
        }
    }
}

// ================================================ P2b 4. touching, oracle

/// Pairs that touch at one point and cross nowhere: the ruled and swept
/// chords' double roots, and a marched pair grazing.
fn touching_cases(pose: &Pose) -> Vec<(&'static str, S, S, Point3)> {
    let (sa, ca) = 0.5f64.sin_cos();
    // The cone's wall at 6 along its ray in the xz plane, its outward normal.
    let wall = Vector3::new(6.0 * sa, 0.0, 6.0 * ca);
    let n = Vector3::new(ca, 0.0, -sa);
    let c = wall + n;
    let cone = S::cone(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.5);
    let torus = S::torus(pose, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 6.0, 2.0);
    vec![
        (
            "sphere touching a cone's wall",
            cone,
            S::sphere(pose, [c.x, c.y, c.z], 1.0),
            pose.p(wall.x, wall.y, wall.z),
        ),
        (
            "cylinder touching a cone's wall",
            cone,
            S::cyl(pose, [c.x, c.y, c.z], [0.0, 1.0, 0.0], 1.0),
            pose.p(wall.x, wall.y, wall.z),
        ),
        (
            "cylinder along a torus's axis touching its tube",
            torus,
            S::cyl(pose, [9.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0),
            pose.p(8.0, 0.0, 0.0),
        ),
        (
            "rod grazing a torus (marched)",
            torus,
            S::cyl(pose, [0.0, 8.5, 0.0], [1.0, 0.0, 0.0], 0.5),
            pose.p(0.0, 8.0, 0.0),
        ),
    ]
}

#[test]
fn pairs_that_only_touch_give_their_touching_point_never_nothing() {
    for pose in poses() {
        for (name, a, b, at) in touching_cases(&pose) {
            // Two unbounded surfaces touching are marched over the whole
            // region; there the marcher may run past its bound of cell pairs
            // first. That is a typed refusal, never an empty answer.
            if name == "cylinder touching a cone's wall" {
                if let Err(e) = intersect(&a.build(), &b.build(), &pose.region()) {
                    assert!(
                        matches!(e, GeneralSsiError::MarchBudget { .. }),
                        "{name}: {e}"
                    );
                    continue;
                }
            }
            let g = meet(&a, &b, &pose);
            assert!(
                g.branches.is_empty(),
                "{name}: {} branches",
                g.branches.len()
            );
            assert_eq!(g.touching.len(), 1, "{name}");
            assert!(near(g.touching[0], at, 1e-6), "{name}: {:?}", g.touching[0]);
        }
    }
}

#[test]
fn swept_branches_stay_exact_where_a_turn_sits_by_theta_zero() {
    // 0.8e-7 short of touching inside: the turns lie a hair from θ = 0, where
    // the angle is acos of a cosine a hair from one.
    for pose in poses() {
        let big = S::cyl(&pose, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0);
        for dz in [-0.8e-7, 0.8e-7] {
            let small = S::cyl(&pose, [0.0, 0.0, 3.0 + dz], [0.0, 1.0, 0.0], 2.0);
            let g = meet(&big, &small, &pose);
            for br in &g.branches {
                assert!(br.curve.is_exact(), "{dz}");
                let c = br.curve.as_curve();
                let (lo, hi) = br.range();
                let span = hi - lo;
                let mut ts: Vec<f64> = (0..=4096).map(|i| lo + span * i as f64 / 4096.0).collect();
                for i in 0..=256 {
                    let f = 1e-3 * i as f64 / 256.0;
                    ts.extend([lo + span * f, hi - span * f, 0.5 * (lo + hi) + span * f]);
                }
                for t in ts {
                    let p = c.point_at(t).unwrap();
                    for s in [&big, &small] {
                        assert!(s.dist(p) <= EXACT, "{dz} t {t}: {:e}", s.dist(p));
                    }
                }
            }
        }
    }
}

impl S {
    /// The signed distance, negative inside (a cone's one nappe; the apex's
    /// distance past it).
    fn signed(&self, p: Point3) -> f64 {
        match *self {
            S::Plane { o, n } => (p - o).dot(&n),
            S::Cyl { o, a, r } => {
                let w = p - o;
                (w - a * w.dot(&a)).magnitude() - r
            }
            S::Sphere { c, r } => (p - c).magnitude() - r,
            S::Cone { apex, a, half } => {
                let w = p - apex;
                let h = w.dot(&a);
                let rho = (w - a * h).magnitude();
                if rho * half.sin() + h * half.cos() < 0.0 {
                    w.magnitude()
                } else {
                    rho * half.cos() - h * half.sin()
                }
            }
            S::Torus { c, a, big, small } => {
                let w = p - c;
                let h = w.dot(&a);
                (((w - a * h).magnitude() - big).powi(2) + h * h).sqrt() - small
            }
        }
    }

    /// Points of the surface on a grid within about 12 of its origin.
    fn grid(&self) -> Vec<Point3> {
        let basis = |a: Vector3| {
            let e1 = unitv(a.cross(&if a.x.abs() < 0.9 {
                Vector3::new(1.0, 0.0, 0.0)
            } else {
                Vector3::new(0.0, 1.0, 0.0)
            }));
            (e1, a.cross(&e1))
        };
        let n = 96;
        let f = |i: usize| i as f64 / n as f64;
        let mut out = Vec::new();
        for i in 0..=n {
            for j in 0..=n {
                let (s, t) = (f(i), f(j));
                let th = TAU * s;
                out.push(match *self {
                    S::Plane { o, n: nn } => {
                        let (e1, e2) = basis(nn);
                        o + e1 * (24.0 * s - 12.0) + e2 * (24.0 * t - 12.0)
                    }
                    S::Cyl { o, a, r } => {
                        let (e1, e2) = basis(a);
                        o + (e1 * th.cos() + e2 * th.sin()) * r + a * (24.0 * t - 12.0)
                    }
                    S::Cone { apex, a, half } => {
                        let (e1, e2) = basis(a);
                        apex + ((e1 * th.cos() + e2 * th.sin()) * half.sin() + a * half.cos())
                            * (15.0 * t)
                    }
                    S::Sphere { c, r } => {
                        let (e1, e2) = basis(Vector3::new(0.0, 0.0, 1.0));
                        let ph = PI * (t - 0.5);
                        c + ((e1 * th.cos() + e2 * th.sin()) * ph.cos()
                            + Vector3::new(0.0, 0.0, 1.0) * ph.sin())
                            * r
                    }
                    S::Torus { c, a, big, small } => {
                        let (e1, e2) = basis(a);
                        let v = TAU * t;
                        c + (e1 * th.cos() + e2 * th.sin()) * (big + small * v.cos())
                            + a * (small * v.sin())
                    }
                });
            }
        }
        out
    }

    /// Whether the oracle sees the surface cross `other`: two neighbouring
    /// grid points on opposite sides of it.
    fn crosses(&self, other: &S) -> bool {
        let g = self.grid();
        let n = 97;
        let d: Vec<f64> = g.iter().map(|p| other.signed(*p)).collect();
        (0..n).any(|i| {
            (0..n).any(|j| {
                let k = i * n + j;
                (j + 1 < n && (d[k] > 0.0) != (d[k + 1] > 0.0))
                    || (i + 1 < n && (d[k] > 0.0) != (d[k + n] > 0.0))
            })
        })
    }
}

#[test]
fn every_pair_the_oracle_sees_cross_has_a_branch() {
    // The same placements as `no_pair_of_the_five_kinds_has_no_answer`: where
    // the oracle's grid of one surface crosses the other, the answer is not
    // empty.
    let kinds = |pose: &Pose| {
        [
            [
                S::plane(pose, [0.3, 0.2, 0.5], [0.2, 0.3, 1.0]),
                S::plane(pose, [0.0, 0.0, 0.0], [1.0, 0.2, 0.1]),
            ],
            [
                S::cyl(pose, [0.1, -0.2, 0.0], [0.3, 1.0, 0.2], 1.3),
                S::cyl(pose, [0.4, 0.0, 0.3], [1.0, 0.1, -0.2], 0.9),
            ],
            [
                S::cone(pose, [0.2, 0.1, -4.0], [0.1, 0.05, 1.0], 0.45),
                S::cone(pose, [0.3, -6.0, 0.2], [0.05, 1.0, 0.1], 0.35),
            ],
            [
                S::sphere(pose, [0.5, 0.3, 0.4], 2.1),
                S::sphere(pose, [1.5, 0.2, -0.3], 1.8),
            ],
            [
                S::torus(pose, [0.0, 0.0, 0.0], [0.15, -0.1, 1.0], 3.0, 1.0),
                S::torus(pose, [1.2, 0.4, -0.3], [1.0, 0.2, 0.3], 2.5, 0.8),
            ],
        ]
    };
    let mut crossing = 0;
    for pose in poses() {
        let k = kinds(&pose);
        for i in 0..5 {
            for j in i..5 {
                let (a, b) = (k[i][0], k[j][if i == j { 1 } else { 0 }]);
                if a.crosses(&b) || b.crosses(&a) {
                    crossing += 1;
                    let g = meet(&a, &b, &pose);
                    assert!(
                        !g.branches.is_empty(),
                        "{a:?} x {b:?}: crosses, nothing found"
                    );
                }
            }
        }
    }
    assert!(crossing >= 40, "only {crossing} of 60 placements cross");
}
