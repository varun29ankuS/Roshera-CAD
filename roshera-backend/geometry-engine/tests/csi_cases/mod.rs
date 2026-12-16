//! Shared cases for the curve × surface tests (phase P3a): placements, the
//! five surfaces with this file's own signed distance, the edge curves of
//! every kind the kernel carries (and the SSI's own branches), and the dense
//! oracle. Shared by `boolean_general_csi.rs` and
//! `boolean_general_csi_vs_old.rs` through `#[path]`.
//!
//! The oracle evaluates curves through the kernel's own `Curve::point_at`
//! and measures with this file's distances, never the module's.

#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

use geometry_engine::math::{BBox, Point3, Vector3};
use geometry_engine::operations::boolean_general::{
    intersect, tol, AnalyticSurface, BranchCurve, SurfaceIntersection,
};
use geometry_engine::primitives::curve::{Arc, Circle, Curve, Ellipse, Line, NurbsCurve, Polyline};
use geometry_engine::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};

// ---------------------------------------------------------------- placement

/// A rigid motion: rotation rows `r` then translation `t`.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub r: [[f64; 3]; 3],
    pub t: [f64; 3],
}

pub fn rotation(ax: f64, ay: f64, az: f64) -> [[f64; 3]; 3] {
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
pub fn poses() -> Vec<Pose> {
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
    pub fn v(&self, x: f64, y: f64, z: f64) -> Vector3 {
        let r = &self.r;
        Vector3::new(
            r[0][0] * x + r[0][1] * y + r[0][2] * z,
            r[1][0] * x + r[1][1] * y + r[1][2] * z,
            r[2][0] * x + r[2][1] * y + r[2][2] * z,
        )
    }
    pub fn va(&self, a: [f64; 3]) -> Vector3 {
        self.v(a[0], a[1], a[2])
    }
    pub fn p(&self, x: f64, y: f64, z: f64) -> Point3 {
        self.v(x, y, z) + Vector3::new(self.t[0], self.t[1], self.t[2])
    }
    pub fn pa(&self, a: [f64; 3]) -> Point3 {
        self.p(a[0], a[1], a[2])
    }
    pub fn region(&self) -> BBox {
        let c = Vector3::new(self.t[0], self.t[1], self.t[2]);
        let h = Vector3::new(500.0, 500.0, 500.0);
        BBox {
            min: c - h,
            max: c + h,
        }
    }
}

pub fn unit(v: Vector3) -> Vector3 {
    v * (1.0 / v.magnitude())
}

// --------------------------------------------------------------- surfaces

/// A surface as this file describes it, with its own distance.
#[derive(Clone, Copy, Debug)]
pub enum S {
    Plane {
        o: Point3,
        n: Vector3,
    },
    Cyl {
        o: Point3,
        a: Vector3,
        r: f64,
    },
    Sphere {
        c: Point3,
        r: f64,
    },
    Cone {
        apex: Point3,
        a: Vector3,
        half: f64,
    },
    Torus {
        c: Point3,
        a: Vector3,
        big: f64,
        small: f64,
    },
}

impl S {
    pub fn plane(pose: &Pose, o: [f64; 3], n: [f64; 3]) -> S {
        S::Plane {
            o: pose.pa(o),
            n: unit(pose.va(n)),
        }
    }
    pub fn cyl(pose: &Pose, o: [f64; 3], a: [f64; 3], r: f64) -> S {
        S::Cyl {
            o: pose.pa(o),
            a: unit(pose.va(a)),
            r,
        }
    }
    pub fn sphere(pose: &Pose, c: [f64; 3], r: f64) -> S {
        S::Sphere { c: pose.pa(c), r }
    }
    pub fn cone(pose: &Pose, apex: [f64; 3], a: [f64; 3], half: f64) -> S {
        S::Cone {
            apex: pose.pa(apex),
            a: unit(pose.va(a)),
            half,
        }
    }
    pub fn torus(pose: &Pose, c: [f64; 3], a: [f64; 3], big: f64, small: f64) -> S {
        S::Torus {
            c: pose.pa(c),
            a: unit(pose.va(a)),
            big,
            small,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            S::Plane { .. } => "plane",
            S::Cyl { .. } => "cylinder",
            S::Sphere { .. } => "sphere",
            S::Cone { .. } => "cone",
            S::Torus { .. } => "torus",
        }
    }

    /// The module's surface.
    pub fn build(&self) -> AnalyticSurface {
        match *self {
            S::Plane { o, n } => AnalyticSurface::plane(o, n),
            S::Cyl { o, a, r } => AnalyticSurface::cylinder(o, a, r),
            S::Sphere { c, r } => AnalyticSurface::sphere(c, r),
            S::Cone { apex, a, half } => AnalyticSurface::cone(apex, a, half),
            S::Torus { c, a, big, small } => AnalyticSurface::torus(c, a, big, small),
        }
        .expect("surface")
    }

    /// The kernel's surface.
    pub fn kernel(&self) -> Box<dyn Surface> {
        match *self {
            S::Plane { o, n } => Box::new(Plane::new(o, n, n.perpendicular()).expect("plane")),
            S::Cyl { o, a, r } => Box::new(Cylinder::new(o, a, r).expect("cyl")),
            S::Sphere { c, r } => Box::new(Sphere::new(c, r).expect("sphere")),
            S::Cone { apex, a, half } => Box::new(Cone::new(apex, a, half).expect("cone")),
            S::Torus { c, a, big, small } => Box::new(Torus::new(c, a, big, small).expect("torus")),
        }
    }

    /// This file's signed distance: positive outside, its size the distance
    /// to the surface (the cone is one nappe; the torus is a ring here).
    pub fn sd(&self, p: Point3) -> f64 {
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
                let z = w.dot(&a);
                let rho = (w - a * z).magnitude();
                (rho - big).hypot(z) - small
            }
        }
    }
}

/// The five surfaces of the general-position cases, posed.
pub fn surfaces(pose: &Pose) -> Vec<S> {
    vec![
        S::plane(pose, [0.3, -0.2, 0.4], [0.2, -0.3, 1.0]),
        S::cyl(pose, [0.2, 0.1, 0.0], [0.1, 0.2, 1.0], 3.0),
        S::sphere(pose, [0.4, -0.3, 0.2], 4.0),
        S::cone(pose, [0.1, 0.2, -6.0], [0.05, -0.1, 1.0], 0.45),
        S::torus(pose, [0.1, -0.2, 0.3], [0.1, 0.05, 1.0], 5.0, 1.6),
    ]
}

// ------------------------------------------------------------------ curves

/// An edge curve of the cases, with the kind it stands for.
pub struct C {
    pub name: &'static str,
    pub kind: &'static str,
    pub curve: Box<dyn Curve>,
}

impl C {
    pub fn range(&self) -> (f64, f64) {
        let r = self.curve.parameter_range();
        (r.start, r.end)
    }
}

pub fn line(pose: &Pose, a: [f64; 3], b: [f64; 3]) -> Box<dyn Curve> {
    Box::new(Line::new(pose.pa(a), pose.pa(b)))
}

/// A clamped NURBS curve of `degree` through posed control points.
pub fn nurbs(pose: &Pose, degree: usize, pts: &[[f64; 3]], w: &[f64], knots: &[f64]) -> NurbsCurve {
    NurbsCurve::new(
        degree,
        pts.iter().map(|&q| pose.pa(q)).collect(),
        w.to_vec(),
        knots.to_vec(),
    )
    .expect("nurbs")
}

/// The swept branches of an oblique cylinder through a sphere, posed.
pub fn swept_branches(pose: &Pose) -> Vec<Box<dyn Curve>> {
    let a =
        AnalyticSurface::cylinder(pose.p(0.0, 0.0, 0.0), pose.v(1.0, 0.1, 0.05), 2.5).expect("cyl");
    let b = AnalyticSurface::sphere(pose.p(0.5, 0.4, 0.3), 3.5).expect("sphere");
    let SurfaceIntersection::Meets { branches, .. } =
        intersect(&a, &b, &pose.region()).expect("cylinder x sphere")
    else {
        panic!("coincident");
    };
    let out: Vec<Box<dyn Curve>> = branches
        .iter()
        .filter_map(|br| match &br.curve {
            BranchCurve::Swept(s) => Some(s.as_ref().clone_box()),
            _ => None,
        })
        .collect();
    assert!(!out.is_empty(), "cylinder x sphere gave no swept branch");
    out
}

/// The fitted branches of a rod through a torus tube (the marcher's), posed.
pub fn fitted_branches(pose: &Pose) -> Vec<Box<dyn Curve>> {
    let a = AnalyticSurface::torus(pose.p(0.0, 0.0, 0.0), pose.v(0.0, 0.0, 1.0), 3.5, 1.4)
        .expect("torus");
    let b =
        AnalyticSurface::cylinder(pose.p(0.0, 3.5, 0.2), pose.v(1.0, 0.0, 0.0), 0.5).expect("cyl");
    let SurfaceIntersection::Meets { branches, .. } =
        intersect(&a, &b, &pose.region()).expect("torus x rod")
    else {
        panic!("coincident");
    };
    let out: Vec<Box<dyn Curve>> = branches
        .iter()
        .filter_map(|br| match &br.curve {
            BranchCurve::Fitted(f) => Some(f.approx.clone_box()),
            _ => None,
        })
        .collect();
    assert!(!out.is_empty(), "torus x rod gave no fitted branch");
    out
}

/// Every kind of edge curve, posed, in general position against the five
/// surfaces of [`surfaces`].
pub fn curves(pose: &Pose) -> Vec<C> {
    let mut out = vec![
        C {
            name: "line",
            kind: "line",
            curve: line(pose, [-9.0, -2.3, -3.1], [8.7, 3.9, 2.6]),
        },
        C {
            name: "steep line (length 37)",
            kind: "line",
            curve: line(pose, [1.5, -17.0, -8.0], [-2.0, 14.5, 7.5]),
        },
        C {
            name: "arc from 0.7 rad",
            kind: "arc",
            curve: Box::new(
                Arc::with_x_axis(
                    pose.p(0.4, -0.3, 0.2),
                    pose.v(0.3, 0.4, 1.0),
                    pose.v(1.0, 0.0, 0.0),
                    4.6,
                    0.7,
                    4.1,
                )
                .expect("arc"),
            ),
        },
        C {
            name: "arc swept backwards",
            kind: "arc",
            curve: Box::new(
                Arc::with_x_axis(
                    pose.p(-0.5, 0.6, -0.4),
                    pose.v(-0.2, 1.0, 0.3),
                    pose.v(0.0, 0.3, -1.0),
                    5.3,
                    2.0,
                    -3.3,
                )
                .expect("arc"),
            ),
        },
        C {
            name: "circle",
            kind: "circle",
            curve: Box::new(
                Circle::new(pose.p(0.5, 0.2, -0.3), pose.v(0.2, 0.3, 1.0), 3.7).expect("circle"),
            ),
        },
        C {
            name: "reversed circle",
            kind: "circle",
            curve: Circle::new(pose.p(-0.3, 0.4, 0.6), pose.v(1.0, 0.3, 0.4), 4.9)
                .expect("circle")
                .reversed(),
        },
        C {
            name: "circle starting at a point",
            kind: "circle",
            curve: Box::new(
                Circle::new_starting_at(
                    pose.p(0.2, -0.1, 0.5),
                    pose.v(0.1, -0.4, 1.0),
                    5.1,
                    pose.p(-3.0, 2.0, 1.0),
                )
                .expect("circle"),
            ),
        },
        {
            let n = unit(pose.v(-0.1, 0.3, 1.0));
            let major = pose.v(1.0, 0.2, 0.1);
            let major = unit(major - n * major.dot(&n));
            let minor = n.cross(&major);
            C {
                name: "ellipse",
                kind: "ellipse",
                curve: Box::new(
                    Ellipse::new(pose.p(-0.2, 0.3, 0.1), major, minor, 6.5, 2.7).expect("ellipse"),
                ),
            }
        },
        C {
            name: "cubic NURBS",
            kind: "nurbs",
            curve: Box::new(nurbs(
                pose,
                3,
                &[
                    [-8.0, -3.0, -2.0],
                    [-5.0, 4.0, 3.0],
                    [-1.0, -5.0, 1.5],
                    [2.0, 3.5, -2.5],
                    [4.5, -2.0, 2.0],
                    [7.0, 4.0, -1.0],
                    [9.0, -1.0, 2.5],
                ],
                &[1.0; 7],
                &[0.0, 0.0, 0.0, 0.0, 0.3, 0.55, 0.8, 1.0, 1.0, 1.0, 1.0],
            )),
        },
        C {
            name: "rational quadratic NURBS",
            kind: "nurbs",
            curve: Box::new(nurbs(
                pose,
                2,
                &[
                    [-6.0, 2.0, -3.0],
                    [-2.0, 7.0, 2.0],
                    [3.0, 1.0, 3.5],
                    [6.0, -6.0, -1.0],
                    [1.0, -7.0, -2.5],
                ],
                &[1.0, 0.7, 1.3, 0.8, 1.0],
                &[0.0, 0.0, 0.0, 0.4, 0.6, 1.0, 1.0, 1.0],
            )),
        },
        C {
            name: "polyline",
            kind: "polyline",
            curve: Box::new(
                Polyline::new(
                    [
                        [-7.0, -4.0, -2.0],
                        [-3.0, 3.0, 2.5],
                        [0.5, -1.0, -1.5],
                        [3.0, 5.0, 3.0],
                        [6.5, -3.5, 0.5],
                        [8.0, 2.0, -3.0],
                    ]
                    .iter()
                    .map(|&q| pose.pa(q))
                    .collect(),
                )
                .expect("polyline"),
            ),
        },
    ];
    for (i, b) in swept_branches(pose).into_iter().enumerate().take(2) {
        out.push(C {
            name: if i == 0 {
                "swept branch 1"
            } else {
                "swept branch 2"
            },
            kind: "swept",
            curve: b,
        });
    }
    for (i, b) in fitted_branches(pose).into_iter().enumerate().take(2) {
        out.push(C {
            name: if i == 0 {
                "fitted branch 1"
            } else {
                "fitted branch 2"
            },
            kind: "fitted",
            curve: b,
        });
    }
    out
}

// ------------------------------------------------------------------ oracle

/// A meeting the oracle sees: the parameter, the kernel's point, and whether
/// the distance changes sign there (a crossing) or only comes within the
/// tolerance (a touch).
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub t: f64,
    pub point: Point3,
    pub crossing: bool,
}

pub fn at(c: &dyn Curve, t: f64) -> Point3 {
    c.point_at(t).expect("kernel point")
}

/// The dense oracle: `n` readings of this file's signed distance at the
/// kernel's points; each sign change with both readings beyond the tolerance
/// bisected to rounding, and each local least of the size within the
/// tolerance (a touch) settled by golden-section search.
pub fn oracle(c: &dyn Curve, range: (f64, f64), s: &S, n: usize) -> Vec<Seen> {
    let ts: Vec<f64> = (0..=n)
        .map(|k| range.0 + (range.1 - range.0) * k as f64 / n as f64)
        .collect();
    let f = |t: f64| s.sd(at(c, t));
    let vs: Vec<f64> = ts.iter().map(|&t| f(t)).collect();
    let mut out = Vec::new();
    // Sign changes between readings clear of the surface, readings within
    // the tolerance (one landing on a crossing) passed over.
    let clear: Vec<usize> = (0..=n).filter(|&k| vs[k].abs() > tol::LINEAR).collect();
    for w in clear.windows(2) {
        let (ka, kb) = (w[0], w[1]);
        let (a, b) = (vs[ka], vs[kb]);
        if (a < 0.0) != (b < 0.0) {
            let (mut lo, mut hi) = (ts[ka], ts[kb]);
            for _ in 0..80 {
                let m = 0.5 * (lo + hi);
                if (f(m) < 0.0) == (a < 0.0) {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            let t = 0.5 * (lo + hi);
            out.push(Seen {
                t,
                point: at(c, t),
                crossing: true,
            });
        }
    }
    for k in 1..n {
        let (a, b, d) = (vs[k - 1].abs(), vs[k].abs(), vs[k + 1].abs());
        let same = (vs[k - 1] < 0.0) == (vs[k] < 0.0) && (vs[k + 1] < 0.0) == (vs[k] < 0.0);
        if same && b <= a && b <= d && b <= 10.0 * tol::LINEAR {
            let (mut lo, mut hi) = (ts[k - 1], ts[k + 1]);
            let g = 0.5 * (5f64.sqrt() - 1.0);
            for _ in 0..120 {
                let (x1, x2) = (hi - g * (hi - lo), lo + g * (hi - lo));
                if f(x1).abs() <= f(x2).abs() {
                    hi = x2;
                } else {
                    lo = x1;
                }
            }
            let t = 0.5 * (lo + hi);
            if f(t).abs() <= tol::LINEAR {
                out.push(Seen {
                    t,
                    point: at(c, t),
                    crossing: false,
                });
            }
        }
    }
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    out
}

/// The five surfaces built through a point of the curve (at 0.37 of its
/// range), each crossing it there in general position, so that every
/// (curve kind, surface) family meets at least once.
pub fn surfaces_through(c: &dyn Curve, pose: &Pose) -> Vec<S> {
    let r = c.parameter_range();
    let p = at(c, r.start + 0.37 * (r.end - r.start));
    let a = unit(pose.v(0.31, -0.52, 0.79));
    let b = unit(a.cross(&pose.v(0.6, 0.7, -0.2)));
    let w = pose.v(1.3, 2.1, -1.7);
    let cyl_o = p + b * 2.2;
    let half = (2.0f64 / 6.0).atan();
    vec![
        S::Plane {
            o: p,
            n: unit(pose.v(0.43, 0.27, -0.86)),
        },
        S::Cyl {
            o: cyl_o,
            a,
            r: 2.2,
        },
        S::Sphere {
            c: p + w,
            r: w.magnitude(),
        },
        S::Cone {
            apex: p - a * 6.0 + b * 2.0,
            a,
            half,
        },
        S::Torus {
            c: p - b * 5.0,
            a,
            big: 3.5,
            small: 1.5,
        },
    ]
}
