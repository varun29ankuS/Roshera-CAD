//! Surface–surface intersection of the five analytic surfaces in general
//! position.
//!
//! Planes against the analytic surfaces, coaxial surfaces of revolution,
//! parallel cylinders, equal crossing cylinders, tori of one tube on parallel
//! axes in one plane ([`tori`]), a plane against a cone ([`conic`]) and
//! surfaces swept by a one-parameter family of lines or circles ([`sweep`])
//! have closed forms; so do a cylinder's or a cone's rulings crossing a
//! sphere, a cylinder or a cone, and a cylinder's generators along a torus's
//! axis ([`ruled`]), and a cone meeting a sphere or another cone at its apex
//! alone ([`apex`]), and a turned conic or spindle meeting what it does in
//! closed form ([`quadric`]; its other pairs are refused). Every other pair
//! the boolean solves ([`solve`], through `exact`): its branches are the exact
//! solution on both surfaces ([`SolvedBranch`]), each proved and none missed,
//! or the pair is refused, typed ([`GeneralSsiError::Unproved`]).
//! [`intersect`] marches the same pairs ([`march`]) to fitted branches; the
//! boolean does not take those. A helicoid is met over a face's own window of
//! it, in closed form or not at all ([`threads`]).
//!
//! Each result is a set of branches: an exact line, circle, ellipse or conic
//! where there is one; an exact swept or ruled branch ([`SweptBranch`]);
//! otherwise (the marcher's, and two tori of one tube) a fitted cubic with
//! the two surfaces it lies on. Plus the points the branches do not carry:
//! isolated touching points, nodes where two branches cross, and the cuts
//! where one loop was parted into open branches.
//!
//! Ported from springrep `src/boolean/ssi.rs` (MIT OR Apache-2.0, Copyright
//! (c) 2026 Springcraft, Inc.). See `geometry-engine/NOTICE`.

use super::curve::IntersectionCurve;
use super::error::GeneralSsiError;
use super::meridian::Meridian as Turned;
use super::recognise::recognise;
use super::solved::SolvedBranch;
use super::surface::{AnalyticSurface, Frame};
use super::swept::SweptBranch;
use crate::math::{BBox, Point3, Vector3};
use crate::primitives::curve::{Circle, Curve, Ellipse, Line, NurbsCurve};
use crate::primitives::spiral::Spiral;
use crate::primitives::surface::Surface;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// A branch's curve.
#[derive(Clone, Debug)]
pub enum BranchCurve {
    /// A segment of a line, through the region asked about.
    Line(Line),
    /// A whole circle.
    Circle(Circle),
    /// A whole ellipse.
    Ellipse(Ellipse),
    /// An exact conic arc (a hyperbola's or parabola's piece) as a rational
    /// quadratic NURBS curve.
    Conic(NurbsCurve),
    /// A fitted cubic with the two surfaces it lies on.
    Fitted(Box<IntersectionCurve>),
    /// A branch of a swept family or of a ruled surface's rulings, evaluated
    /// exactly from the family's angle and the root's sign.
    Swept(Box<SweptBranch>),
    /// A branch no closed form holds, solved for on both surfaces wherever
    /// it is read.
    Solved(Box<SolvedBranch>),
    /// A spiral about a thread's axis.
    Spiral(Spiral),
    /// The exact section of a wall swept from a spline or a conic.
    Spline(Box<NurbsCurve>),
}

impl BranchCurve {
    /// The curve, through the kernel's curve trait.
    pub fn as_curve(&self) -> &dyn Curve {
        match self {
            BranchCurve::Line(c) => c,
            BranchCurve::Circle(c) => c,
            BranchCurve::Ellipse(c) => c,
            BranchCurve::Conic(c) => c,
            BranchCurve::Fitted(c) => &c.approx,
            BranchCurve::Swept(c) => c.as_ref(),
            BranchCurve::Solved(c) => c.as_ref(),
            BranchCurve::Spiral(c) => c,
            BranchCurve::Spline(c) => c.as_ref(),
        }
    }

    /// Whether the curve is the intersection itself, not a fit of it: a swept
    /// branch is, unless it was bent onto a node by more than rounding.
    pub fn is_exact(&self) -> bool {
        match self {
            BranchCurve::Fitted(_) => false,
            BranchCurve::Swept(b) => b.is_exact(),
            _ => true,
        }
    }
}

/// One branch of an intersection.
#[derive(Clone, Debug)]
pub struct IntersectionBranch {
    /// The branch's curve.
    pub curve: BranchCurve,
    /// Whether the branch is a closed loop.
    pub closed: bool,
    /// Whether the surfaces are tangent all along it.
    pub tangent: bool,
    /// The end points of an open branch; `None` for a closed one.
    pub ends: Option<[Point3; 2]>,
}

impl IntersectionBranch {
    /// The curve's parameter range.
    pub fn range(&self) -> (f64, f64) {
        let r = self.curve.as_curve().parameter_range();
        (r.start, r.end)
    }
}

/// The intersection of two surfaces.
#[derive(Clone, Debug)]
pub enum SurfaceIntersection {
    /// The surfaces are the same point set.
    Coincident,
    /// The surfaces meet in these branches and points (all empty where they
    /// miss).
    Meets {
        /// The curves.
        branches: Vec<IntersectionBranch>,
        /// Isolated points where the surfaces touch and no branch passes.
        touching: Vec<Point3>,
        /// Points where branches cross, the surfaces tangent there.
        nodes: Vec<Point3>,
        /// Points where one loop is parted into open branches, which end
        /// there; the surfaces cross there, not tangent.
        cuts: Vec<Point3>,
    },
}

/// The intersection of two kernel surfaces within `region`, each read as an
/// analytic surface; any other surface is refused.
pub fn intersect_surfaces(
    a: &dyn Surface,
    b: &dyn Surface,
    region: &BBox,
) -> Result<SurfaceIntersection> {
    let a = recognise(a)?;
    let b = recognise(b)?;
    intersect(&a, &b, region)
}

mod apex;
mod conic;
mod march;
mod quadric;
mod ruled;
mod shelf;
pub mod solve;
pub(crate) mod sweep;
pub(crate) mod threads;
mod tori;

use super::tol;
use std::f64::consts::TAU;

/// A curve as the closed forms make it, before it becomes a kernel curve.
#[derive(Clone, Debug)]
pub(crate) enum RawCurve {
    /// The line `origin + t·dir`, `dir` unit.
    Line { origin: Point3, dir: Vector3 },
    /// The circle about `frame.z` through `frame.origin`.
    Circle { frame: Frame, radius: f64 },
    /// The ellipse `origin + x·major·cos t + y·minor·sin t`.
    Ellipse {
        frame: Frame,
        major: f64,
        minor: f64,
    },
    /// A rational quadratic conic arc.
    Conic(NurbsCurve),
    /// A fitted cubic.
    Fitted(IntersectionCurve),
    /// A swept or ruled family's exact branch.
    Swept(SweptBranch),
}

/// One curve of a raw intersection, over `range` of its parameter.
#[derive(Clone, Debug)]
pub(crate) struct SsiCurve {
    pub curve: RawCurve,
    pub range: (f64, f64),
    pub closed: bool,
    pub tangent: bool,
}

/// A raw intersection's curves and points, each point kept as the kind the
/// closed form that made it knows it to be.
#[derive(Clone, Debug, Default)]
pub(crate) struct Curves {
    pub curves: Vec<SsiCurve>,
    pub touching: Vec<Point3>,
    pub nodes: Vec<Point3>,
    pub cuts: Vec<Point3>,
}

#[derive(Clone, Debug)]
pub(crate) enum Ssi {
    /// The surfaces are the same point set.
    Coincident,
    Curves(Curves),
}

fn none() -> Ssi {
    Ssi::Curves(Curves::default())
}

fn curves_only(curves: Vec<SsiCurve>) -> Ssi {
    Ssi::Curves(Curves {
        curves,
        ..Curves::default()
    })
}

pub(crate) fn parallel(a: Vector3, b: Vector3) -> bool {
    a.cross(&b).magnitude() <= tol::ANGULAR
}

/// The distance from `p` to the line through `o` along the unit `d`.
fn line_distance(p: Point3, o: Point3, d: Vector3) -> f64 {
    let w = p - o;
    (w - d * w.dot(&d)).magnitude()
}

/// An axis of symmetry: a surface of revolution's, or any line through a
/// sphere's centre.
#[derive(Clone, Copy, Debug)]
struct Axis {
    origin: Point3,
    dir: Vector3,
}

fn axis_of(s: &AnalyticSurface) -> Option<Axis> {
    match s {
        AnalyticSurface::Plane { .. } => None,
        _ => {
            let f = s.frame();
            Some(Axis {
                origin: f.origin,
                dir: f.z,
            })
        }
    }
}

fn same_axis(a: Axis, b: Axis) -> bool {
    parallel(a.dir, b.dir) && line_distance(b.origin, a.origin, a.dir) <= tol::LINEAR
}

/// Whether two surfaces are the same point set.
pub fn same_domain(a: &AnalyticSurface, b: &AnalyticSurface) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() <= tol::LINEAR;
    let (fa, fb) = (a.frame(), b.frame());
    let axes = || {
        same_axis(
            Axis {
                origin: fa.origin,
                dir: fa.z,
            },
            Axis {
                origin: fb.origin,
                dir: fb.z,
            },
        )
    };
    match (a, b) {
        (AnalyticSurface::Plane { .. }, AnalyticSurface::Plane { .. }) => {
            parallel(fa.z, fb.z) && (fb.origin - fa.origin).dot(&fa.z).abs() <= tol::LINEAR
        }
        (
            AnalyticSurface::Cylinder { radius: p, .. },
            AnalyticSurface::Cylinder { radius: q, .. },
        ) => close(*p, *q) && axes(),
        (AnalyticSurface::Sphere { radius: p, .. }, AnalyticSurface::Sphere { radius: q, .. }) => {
            close(*p, *q) && fa.origin.distance(&fb.origin) <= tol::LINEAR
        }
        (
            AnalyticSurface::Torus {
                major: pa,
                minor: pi,
                ..
            },
            AnalyticSurface::Torus {
                major: qa,
                minor: qi,
                ..
            },
        ) => {
            close(*pa, *qa)
                && close(*pi, *qi)
                && fa.origin.distance(&fb.origin) <= tol::LINEAR
                && parallel(fa.z, fb.z)
        }
        // The kernel's cone is one nappe: the same apex, the same opening
        // direction and the same half angle.
        (
            AnalyticSurface::Cone { half_angle: p, .. },
            AnalyticSurface::Cone { half_angle: q, .. },
        ) => {
            fa.origin.distance(&fb.origin) <= tol::LINEAR
                && parallel(fa.z, fb.z)
                && fa.z.dot(&fb.z) > 0.0
                && (p - q).abs() <= tol::ANGULAR
        }
        (
            AnalyticSurface::Revolved { meridian: p, .. },
            AnalyticSurface::Revolved { meridian: q, .. },
        ) => super::revolved::offset((fa, p), (fb, q), tol::MODEL_SIZE)
            .is_some_and(|off| off <= tol::LINEAR),
        (AnalyticSurface::Helicoid { .. }, AnalyticSurface::Helicoid { .. }) => {
            threads::offset(a, b, tol::MODEL_SIZE).is_some_and(|off| off <= tol::LINEAR)
        }
        _ => false,
    }
}

/// The part of the line `o + t·d` inside `region`, as a parameter range.
pub(crate) fn clip_line(o: Point3, d: Vector3, region: &BBox) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (ok, dk, mn, mx) in [
        (o.x, d.x, region.min.x, region.max.x),
        (o.y, d.y, region.min.y, region.max.y),
        (o.z, d.z, region.min.z, region.max.z),
    ] {
        if dk.abs() < 1e-300 {
            if ok < mn || ok > mx {
                return None;
            }
            continue;
        }
        let (a, b) = ((mn - ok) / dk, (mx - ok) / dk);
        lo = lo.max(a.min(b));
        hi = hi.min(a.max(b));
    }
    (hi > lo).then_some((lo, hi))
}

pub(crate) fn line_curve(o: Point3, d: Vector3, region: &BBox, tangent: bool) -> Option<SsiCurve> {
    let (t0, t1) = clip_line(o, d, region)?;
    Some(SsiCurve {
        curve: RawCurve::Line { origin: o, dir: d },
        range: (t0, t1),
        closed: false,
        tangent,
    })
}

fn circle_curve(frame: Frame, radius: f64, tangent: bool) -> SsiCurve {
    SsiCurve {
        curve: RawCurve::Circle { frame, radius },
        range: (0.0, TAU),
        closed: true,
        tangent,
    }
}

fn region_corners(region: &BBox) -> [Point3; 8] {
    let pick = |k: usize, bit: usize, lo: f64, hi: f64| if k & bit == 0 { lo } else { hi };
    let (mn, mx) = (region.min, region.max);
    let corner = |k: usize| {
        Point3::new(
            pick(k, 1, mn.x, mx.x),
            pick(k, 2, mn.y, mx.y),
            pick(k, 4, mn.z, mx.z),
        )
    };
    [
        corner(0),
        corner(1),
        corner(2),
        corner(3),
        corner(4),
        corner(5),
        corner(6),
        corner(7),
    ]
}

fn plane_plane(a: &Frame, b: &Frame, region: &BBox) -> Ssi {
    let (n1, n2) = (a.z, b.z);
    let d = n1.cross(&n2);
    if d.magnitude() <= tol::ANGULAR {
        return none();
    }
    let (h1, h2) = (n1.dot(&a.origin), n2.dot(&b.origin));
    // n1·(h1 − h2·c)/(1 − c²) + n2·(h2 − h1·c)/(1 − c²), arranged so planes a
    // hair off parallel do not take the difference of two large numbers.
    let p0 = (n2 * h1 - n1 * h2).cross(&d) * (1.0 / d.dot(&d));
    let Some(dir) = super::surface::unit(d) else {
        return none();
    };
    curves_only(line_curve(p0, dir, region, false).into_iter().collect())
}

/// How near two surfaces come where they are read as touching, not as
/// crossing in two curves or standing apart. A plane 5e-8 mm into a ball of
/// radius 5 mm cuts it in a circle of radius 7e-4 mm, thousands of times the
/// tolerance; read as a touch, the plane's face would have no boundary there
/// and be judged by a point inside that circle. The same limit as for their
/// edges (`cci::grazes`): a rod's end circles would cross a plane at two
/// points each, and its side touch it along one line.
fn touch() -> f64 {
    super::swept::EXACT
}

fn plane_cylinder(p: &Frame, c: &Frame, r: f64, region: &BBox) -> Ssi {
    let (n, a) = (p.z, c.z);
    let an = a.dot(&n);
    if parallel(a, n) {
        let h = (p.origin - c.origin).dot(&a);
        let fr = Frame {
            origin: c.origin + a * h,
            ..*c
        };
        return curves_only(vec![circle_curve(fr, r, false)]);
    }
    if an.abs() <= tol::ANGULAR {
        let delta = (c.origin - p.origin).dot(&n);
        let foot = c.origin - n * delta;
        if delta.abs() > r + touch() {
            return none();
        }
        let curves = if delta.abs() >= r - touch() {
            // Midway between the plane and the cylinder's nearest line, so
            // within the tolerance of both however the gap falls in the band.
            let mid = c.origin - n * (0.5 * (delta + delta.signum() * r));
            line_curve(mid, a, region, true).into_iter().collect()
        } else {
            let Some(w) = super::surface::unit(a.cross(&n)) else {
                return none();
            };
            let s = ((r - delta.abs()) * (r + delta.abs())).sqrt();
            [foot + w * s, foot - w * s]
                .into_iter()
                .filter_map(|q| line_curve(q, a, region, false))
                .collect()
        };
        return curves_only(curves);
    }
    if an.abs() <= NEARLY_ALONG {
        if let Some(curves) = nearly_lines(p, c, r, region) {
            return curves_only(curves);
        }
    }
    let t = (p.origin - c.origin).dot(&n) / an;
    let centre = c.origin + a * t;
    let Some(w) = super::surface::unit(a.cross(&n)) else {
        return none();
    };
    let m = n.cross(&w);
    let frame = Frame {
        origin: centre,
        x: m,
        y: n.cross(&m),
        z: n,
    };
    curves_only(vec![SsiCurve {
        curve: RawCurve::Ellipse {
            frame,
            major: r / an.abs(),
            minor: r,
        },
        range: (0.0, TAU),
        closed: true,
        tangent: false,
    }])
}

/// How far off lying along a plane, in radians, a cylinder's axis may be for
/// [`nearly_lines`] to try lines for their crossing.
const NEARLY_ALONG: f64 = 1e-6;

/// The plane `p` across the cylinder `c` whose axis lies a hair off along
/// it, as two lines through `region`, where those lines lie within a tenth of
/// the tolerance of the crossing. `None` where they do not, or where the
/// plane touches the cylinder or misses it somewhere across the region.
fn nearly_lines(p: &Frame, c: &Frame, r: f64, region: &BBox) -> Option<Vec<SsiCurve>> {
    let (n, a) = (p.z, c.z);
    let o = c.origin;
    let (ax, ay) = (c.x.dot(&n), c.y.dot(&n));
    let rho = ax.hypot(ay);
    let phase = ay.atan2(ax);
    let lift = (o - p.origin).dot(&n);
    let (lo, hi) = region_corners(region)
        .into_iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), q| {
            let t = (q - o).dot(&a);
            (lo.min(t), hi.max(t))
        });
    if lo >= hi {
        return None;
    }
    let at = |t: f64, side: f64| -> Option<Point3> {
        let k = -(lift + a.dot(&n) * t) / (r * rho);
        if k.abs() >= 1.0 - 1e-9 {
            return None;
        }
        let theta = phase + side * k.acos();
        Some(o + a * t + (c.x * theta.cos() + c.y * theta.sin()) * r)
    };
    let mut out = Vec::new();
    for side in [1.0, -1.0] {
        let (q0, q1, qm) = (at(lo, side)?, at(hi, side)?, at(0.5 * (lo + hi), side)?);
        let dir = super::surface::unit(q1 - q0)?;
        let off = (qm - q0) - dir * (qm - q0).dot(&dir);
        if off.magnitude() > 0.1 * tol::LINEAR {
            return None;
        }
        out.extend(line_curve(q0, dir, region, false));
    }
    Some(out)
}

fn plane_sphere(p: &Frame, centre: Point3, r: f64, x_hint: Vector3) -> Ssi {
    let n = p.z;
    let delta = (centre - p.origin).dot(&n);
    let foot = centre - n * delta;
    if delta.abs() > r + touch() {
        none()
    } else if delta.abs() >= r - touch() {
        Ssi::Curves(Curves {
            touching: vec![centre - n * (0.5 * (delta + delta.signum() * r))],
            ..Curves::default()
        })
    } else {
        let rho = ((r - delta.abs()) * (r + delta.abs())).sqrt();
        match Frame::new(foot, n, x_hint) {
            Some(frame) => curves_only(vec![circle_curve(frame, rho, false)]),
            None => none(),
        }
    }
}

/// A meridian of a surface of revolution, in the half plane `(ρ, z)` about
/// an axis.
#[derive(Clone, Copy, Debug)]
enum Meridian {
    /// Through `p` along the unit `d`.
    Line {
        p: [f64; 2],
        d: [f64; 2],
    },
    Circle {
        c: [f64; 2],
        r: f64,
    },
}

fn meridian(s: &AnalyticSurface, axis: Axis) -> Option<Meridian> {
    let z_of = |p: Point3| (p - axis.origin).dot(&axis.dir);
    match *s {
        AnalyticSurface::Cylinder { frame, radius } => Some(Meridian::Line {
            p: [radius, z_of(frame.origin)],
            d: [0.0, 1.0],
        }),
        AnalyticSurface::Cone { frame, half_angle } => {
            let (sa, ca) = half_angle.sin_cos();
            let flip = if frame.z.dot(&axis.dir) > 0.0 {
                1.0
            } else {
                -1.0
            };
            Some(Meridian::Line {
                p: [0.0, z_of(frame.origin)],
                d: [sa, ca * flip],
            })
        }
        AnalyticSurface::Sphere { frame, radius } => Some(Meridian::Circle {
            c: [0.0, z_of(frame.origin)],
            r: radius,
        }),
        AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } => Some(Meridian::Circle {
            c: [major, z_of(frame.origin)],
            r: minor,
        }),
        AnalyticSurface::Revolved {
            frame,
            meridian: Turned::Spindle { major, minor },
        } => Some(Meridian::Circle {
            c: [major, z_of(frame.origin)],
            r: minor,
        }),
        AnalyticSurface::Plane { .. }
        | AnalyticSurface::Revolved { .. }
        | AnalyticSurface::Helicoid { .. } => None,
    }
}

/// The meridians' common points, each with whether they touch there; `None`
/// when they coincide.
fn meridian_points(a: Meridian, b: Meridian) -> Option<Vec<([f64; 2], bool)>> {
    let cross = |u: [f64; 2], v: [f64; 2]| u[0] * v[1] - u[1] * v[0];
    let sub = |u: [f64; 2], v: [f64; 2]| [u[0] - v[0], u[1] - v[1]];
    let line_circle = |p: [f64; 2], d: [f64; 2], c: [f64; 2], r: f64| {
        let w = sub(p, c);
        let t_near = -(w[0] * d[0] + w[1] * d[1]);
        let q = [p[0] + d[0] * t_near, p[1] + d[1] * t_near];
        let m = sub(q, c);
        let m = m[0].hypot(m[1]);
        if m > r + touch() {
            Vec::new()
        } else if m >= r - touch() {
            vec![(q, true)]
        } else {
            let h = ((r - m) * (r + m)).sqrt();
            vec![
                ([q[0] + d[0] * h, q[1] + d[1] * h], false),
                ([q[0] - d[0] * h, q[1] - d[1] * h], false),
            ]
        }
    };
    match (a, b) {
        (Meridian::Line { p: p1, d: d1 }, Meridian::Line { p: p2, d: d2 }) => {
            let den = cross(d1, d2);
            let w = sub(p2, p1);
            if den.abs() <= tol::ANGULAR {
                return if cross(w, d1).abs() <= tol::LINEAR {
                    None
                } else {
                    Some(Vec::new())
                };
            }
            let t = cross(w, d2) / den;
            Some(vec![([p1[0] + d1[0] * t, p1[1] + d1[1] * t], false)])
        }
        (Meridian::Line { p, d }, Meridian::Circle { c, r })
        | (Meridian::Circle { c, r }, Meridian::Line { p, d }) => Some(line_circle(p, d, c, r)),
        (Meridian::Circle { c: c1, r: r1 }, Meridian::Circle { c: c2, r: r2 }) => {
            let w = sub(c2, c1);
            let d = w[0].hypot(w[1]);
            if d <= tol::LINEAR {
                return if (r1 - r2).abs() <= tol::LINEAR {
                    None
                } else {
                    Some(Vec::new())
                };
            }
            if d > r1 + r2 + touch() || d < (r1 - r2).abs() - touch() {
                return Some(Vec::new());
            }
            let ex = [w[0] / d, w[1] / d];
            let ey = [-ex[1], ex[0]];
            let x = (d * d + r1 * r1 - r2 * r2) / (2.0 * d);
            let touching =
                (d - (r1 + r2)).abs() <= touch() || (d - (r1 - r2).abs()).abs() <= touch();
            if touching {
                return Some(vec![([c1[0] + ex[0] * x, c1[1] + ex[1] * x], true)]);
            }
            let y = (r1 * r1 - x * x).max(0.0).sqrt();
            Some(vec![
                (
                    [c1[0] + ex[0] * x + ey[0] * y, c1[1] + ex[1] * x + ey[1] * y],
                    false,
                ),
                (
                    [c1[0] + ex[0] * x - ey[0] * y, c1[1] + ex[1] * x - ey[1] * y],
                    false,
                ),
            ])
        }
    }
}

/// The meridian turned half a turn about the axis: its mirror across `ρ = 0`.
fn mirrored(m: Meridian) -> Meridian {
    match m {
        Meridian::Line { p, d } => Meridian::Line {
            p: [-p[0], p[1]],
            d: [-d[0], d[1]],
        },
        Meridian::Circle { c, r } => Meridian::Circle {
            c: [-c[0], c[1]],
            r,
        },
    }
}

/// Two surfaces of revolution about one axis meet in circles about it. A
/// whole meridian plane cuts each surface in its meridian and that
/// meridian's mirror across the axis, so one meridian is met by the other
/// and by its mirror. The kernel's cone is one nappe: a circle on the other
/// nappe lies on neither face and is dropped.
fn coaxial(a: &AnalyticSurface, b: &AnalyticSurface, axis: Axis) -> Option<Ssi> {
    let (ma, mb) = (meridian(a, axis)?, meridian(b, axis)?);
    let (Some(mut pts), Some(across)) =
        (meridian_points(ma, mb), meridian_points(ma, mirrored(mb)))
    else {
        // Two cones whose meridians lie on one line share the apex and the
        // half angle: one double cone. Opening the same way they are one
        // nappe (`same_domain`); opening opposite ways their nappes meet
        // at the apex alone.
        if let (AnalyticSurface::Cone { frame: fa, .. }, AnalyticSurface::Cone { frame: fb, .. }) =
            (a, b)
        {
            if fa.z.dot(&fb.z) < 0.0 {
                return Some(Ssi::Curves(Curves {
                    touching: vec![fa.origin],
                    ..Curves::default()
                }));
            }
        }
        return Some(Ssi::Coincident);
    };
    pts.extend(across);
    let keep = |q: Point3| a.distance(q) <= tol::LINEAR && b.distance(q) <= tol::LINEAR;
    Some(circles_about(axis, a.frame().x, pts, &keep))
}

/// The circles about `axis` through meridian points; a point on the axis is a
/// single point, and a point at negative `ρ` is the circle of its distance.
/// Only circles `keep` holds on both surfaces are kept.
fn circles_about(
    axis: Axis,
    x_hint: Vector3,
    pts: Vec<([f64; 2], bool)>,
    keep: &dyn Fn(Point3) -> bool,
) -> Ssi {
    let mut out = Curves::default();
    let mut seen: Vec<(f64, f64)> = Vec::new();
    for ([rho, z], touching) in pts {
        let rho = rho.abs();
        if seen
            .iter()
            .any(|&(r, h)| (r - rho).abs() <= tol::LINEAR && (h - z).abs() <= tol::LINEAR)
        {
            continue;
        }
        seen.push((rho, z));
        let centre = axis.origin + axis.dir * z;
        let Some(frame) = Frame::new(centre, axis.dir, x_hint) else {
            continue;
        };
        if !keep(centre + frame.x * rho) {
            continue;
        }
        if rho <= tol::LINEAR {
            out.touching.push(centre);
        } else {
            out.curves.push(circle_curve(frame, rho, touching));
        }
    }
    Ssi::Curves(out)
}

/// Two cylinders of one radius whose axes cross meet in two ellipses, in the
/// planes bisecting the axes, which cross where the common perpendicular
/// meets the cylinders: the two nodes.
fn equal_crossing_cylinders(o: Point3, a1: Vector3, a2: Vector3, r: f64) -> Option<Ssi> {
    let unit = super::surface::unit;
    let nhat = unit(a1.cross(&a2))?;
    let mut curves = Vec::new();
    for m in [a1 - a2, a1 + a2] {
        let m = unit(m)?;
        let e = m.cross(&nhat);
        let frame = Frame {
            origin: o,
            x: e,
            y: m.cross(&e),
            z: m,
        };
        curves.push(SsiCurve {
            curve: RawCurve::Ellipse {
                frame,
                major: r / e.cross(&a1).magnitude(),
                minor: r,
            },
            range: (0.0, TAU),
            closed: true,
            tangent: false,
        });
    }
    Some(Ssi::Curves(Curves {
        curves,
        nodes: vec![o + nhat * r, o - nhat * r],
        ..Curves::default()
    }))
}

/// The closest points of two lines, as parameters along each; `None` when
/// they are parallel.
fn closest(o1: Point3, d1: Vector3, o2: Point3, d2: Vector3) -> Option<(f64, f64)> {
    let w = o1 - o2;
    let c = d1.dot(&d2);
    let den = 1.0 - c * c;
    if den.sqrt() <= tol::ANGULAR {
        return None;
    }
    let (d, e) = (d1.dot(&w), d2.dot(&w));
    Some(((c * e - d) / den, (e - c * d) / den))
}

fn cylinder_cylinder(a: (&Frame, f64), b: (&Frame, f64), region: &BBox) -> Option<Ssi> {
    let ((fa, ra), (fb, rb)) = (a, b);
    let (a1, a2) = (fa.z, fb.z);
    if parallel(a1, a2) {
        // Parallel axes: the circles of a cross-section meet at points along
        // the axis.
        let w = fb.origin - fa.origin;
        let off = w - a1 * w.dot(&a1);
        let d = off.magnitude();
        if d > ra + rb + touch() || d < (ra - rb).abs() - touch() || d <= 1e-300 {
            return Some(none());
        }
        let ex = off * (1.0 / d);
        let ey = a1.cross(&ex);
        let x = (d * d + ra * ra - rb * rb) / (2.0 * d);
        let touching = (d - (ra + rb)).abs() <= touch() || (d - (ra - rb).abs()).abs() <= touch();
        let feet: Vec<Point3> = if touching {
            vec![fa.origin + ex * x]
        } else {
            let y = (ra * ra - x * x).max(0.0).sqrt();
            vec![fa.origin + ex * x + ey * y, fa.origin + ex * x - ey * y]
        };
        return Some(curves_only(
            feet.into_iter()
                .filter_map(|q| line_curve(q, a1, region, touching))
                .collect(),
        ));
    }
    if (ra - rb).abs() <= tol::LINEAR {
        let (s, t) = closest(fa.origin, a1, fb.origin, a2)?;
        let (p, q) = (fa.origin + a1 * s, fb.origin + a2 * t);
        // About the axes' midpoint with the mean radius, the ellipses lie
        // within half the radii's and the axes' gaps of each surface: the
        // intersection itself where the gaps are what placing the cylinders
        // left. Past that the generators sweep (`sweep.rs`), whose curves pass
        // the nodes apart: two ellipses 5e-8 off both surfaces measured
        // 8e-7 mm³ off the parts they bound.
        if p.distance(&q) + (ra - rb).abs() <= super::swept::EXACT {
            let r = 0.5 * (ra + rb);
            return equal_crossing_cylinders((p + q) * 0.5, a1, a2, r);
        }
    }
    None
}

/// Whether the surfaces are tangent at `p`.
pub(crate) fn tangent_at(a: &AnalyticSurface, b: &AnalyticSurface, p: Point3) -> bool {
    match (a.normal_near(p), b.normal_near(p)) {
        (Some(x), Some(y)) => x.cross(&y).magnitude() <= tol::TANGENT,
        _ => false,
    }
}

/// The intersection of `a` and `b` where a closed form or a swept family
/// gives all of it; `None` where neither does.
fn closed_form(a: &AnalyticSurface, b: &AnalyticSurface, region: &BBox) -> Option<Result<Ssi>> {
    use AnalyticSurface as A;
    let keep = |q: Point3| a.distance(q) <= tol::LINEAR && b.distance(q) <= tol::LINEAR;
    match (a, b) {
        (A::Plane { frame: p }, A::Plane { frame: q }) => {
            return Some(Ok(plane_plane(p, q, region)));
        }
        (A::Plane { frame: p }, A::Cylinder { frame, radius }) => {
            return Some(Ok(plane_cylinder(p, frame, *radius, region)));
        }
        (A::Plane { frame: p }, A::Sphere { frame, radius }) => {
            return Some(Ok(plane_sphere(p, frame.origin, *radius, frame.x)));
        }
        (A::Plane { frame: p }, A::Torus { frame, .. }) => {
            if let Some(r) = sweep::plane_through_axis(b, p) {
                return Some(Ok(r));
            }
            if parallel(p.z, frame.z) {
                let axis = axis_of(b)?;
                let h = (p.origin - axis.origin).dot(&axis.dir);
                let plane_meridian = Meridian::Line {
                    p: [0.0, h],
                    d: [1.0, 0.0],
                };
                let pts = meridian_points(plane_meridian, meridian(b, axis)?)?;
                return Some(Ok(circles_about(axis, frame.x, pts, &keep)));
            }
            return sweep::intersect(a, b, region);
        }
        (A::Plane { frame: p }, A::Cone { frame, half_angle }) => {
            if parallel(p.z, frame.z) {
                // A plane across the axis is a degenerate surface of
                // revolution about it.
                let axis = axis_of(b)?;
                let h = (p.origin - axis.origin).dot(&axis.dir);
                let plane_meridian = Meridian::Line {
                    p: [0.0, h],
                    d: [1.0, 0.0],
                };
                let pts = meridian_points(plane_meridian, meridian(b, axis)?)?;
                return Some(Ok(circles_about(axis, frame.x, pts, &keep)));
            }
            return conic::plane_cone(p, frame, *half_angle, region, a, b).map(Ok);
        }
        (
            A::Cylinder {
                frame: x,
                radius: rx,
            },
            A::Cylinder {
                frame: y,
                radius: ry,
            },
        ) => {
            return match cylinder_cylinder((x, *rx), (y, *ry), region) {
                Some(r) => Some(Ok(r)),
                None => sweep::intersect(a, b, region),
            };
        }
        (A::Torus { .. }, A::Torus { .. }) => {
            if let Some(r) = tori::intersect(a, b).or_else(|| shelf::intersect(a, b)) {
                return Some(Ok(r));
            }
        }
        (A::Torus { .. }, A::Cylinder { .. }) | (A::Cylinder { .. }, A::Torus { .. }) => {
            if let Some(r) = shelf::intersect(a, b).or_else(|| shelf::intersect(b, a)) {
                return Some(Ok(r));
            }
            if let Some(r) = ruled::elbow(a, b, region) {
                return Some(Ok(r));
            }
        }
        _ => {}
    }
    let (xa, xb) = (axis_of(a)?, axis_of(b)?);
    let symmetric = match (a, b) {
        (
            A::Sphere {
                frame: sa,
                radius: ra,
            },
            A::Sphere {
                frame: sb,
                radius: rb,
            },
        ) => {
            match super::surface::unit(sb.origin - sa.origin) {
                Some(dir) => coaxial(
                    a,
                    b,
                    Axis {
                        origin: sa.origin,
                        dir,
                    },
                ),
                // Concentric spheres of other radii never meet (equal ones are
                // the same point set, caught before).
                None if (ra - rb).abs() > tol::LINEAR => Some(none()),
                None => None,
            }
        }
        (A::Sphere { frame: sp, .. }, _) => (line_distance(sp.origin, xb.origin, xb.dir)
            <= tol::LINEAR)
            .then(|| coaxial(a, b, xb))
            .flatten(),
        (_, A::Sphere { frame: sp, .. }) => (line_distance(sp.origin, xa.origin, xa.dir)
            <= tol::LINEAR)
            .then(|| coaxial(a, b, xa))
            .flatten(),
        _ => same_axis(xa, xb).then(|| coaxial(a, b, xa)).flatten(),
    };
    match symmetric {
        Some(r) => Some(Ok(r)),
        None => sweep::intersect(a, b, region).or_else(|| ruled::intersect(a, b, region)),
    }
}

/// The intersection of `a` and `b` within `region`. Lines are cut to the
/// region; branches of a swept or ruled family are kept only where they pass
/// through it; a pair with neither a closed form nor a family is marched
/// within it. A refusal is typed: the marcher past a work bound
/// ([`GeneralSsiError::MarchBudget`]), a singular meeting
/// ([`GeneralSsiError::Singular`]) or a fit past its cap.
pub fn intersect(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
) -> Result<SurfaceIntersection> {
    if same_domain(a, b) {
        return Ok(SurfaceIntersection::Coincident);
    }
    if let Some(r) = quadric::intersect(a, b, region) {
        return publish(r?);
    }
    let raw = match closed_form(a, b, region) {
        Some(r) => r?,
        None => match closed_form(b, a, region) {
            Some(r) => r?,
            // Every other pair is marched: no pair of the five kinds is left
            // without an answer, only with a typed refusal where the marcher
            // runs past its bounds or meets a singular point.
            None => match apex::intersect(a, b, region) {
                Some(r) => r,
                None => march::intersect(a, b, region)?,
            },
        },
    };
    publish(raw)
}

/// An intersection the boolean may cut with: every branch exact, and none
/// missing.
#[derive(Clone, Debug)]
pub(crate) struct Exact {
    /// The branches and points.
    pub meets: SurfaceIntersection,
    /// Whether the surfaces come so near touching that what is made of them
    /// is to be checked.
    pub near: bool,
}

/// The intersection of two surfaces with every branch exact: from the closed
/// forms over `region` where they give one, solved for inside the box from
/// `reach.0` to `reach.1` where they do not ([`solve`]). Nothing here is
/// marched or fitted: a pair neither holds is refused.
pub(crate) fn exact(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
    reach: (Point3, Point3),
) -> Result<Exact> {
    let whole = |meets| Exact { meets, near: false };
    if same_domain(a, b) {
        return Ok(whole(SurfaceIntersection::Coincident));
    }
    // A turned conic or spindle has its closed forms alone: the solver has
    // no bound of its bend yet.
    if let Some(r) = quadric::intersect(a, b, region) {
        return publish(r?).map(whole);
    }
    let closed = closed_form(a, b, region).or_else(|| closed_form(b, a, region));
    // A closed form's refusal is of its own family: the solver may still
    // prove the pair.
    let raw = match closed {
        Some(r) => r.ok(),
        None => apex::intersect(a, b, region),
    };
    if let Some(raw) = raw {
        let meets = publish(raw)?;
        let taken = match &meets {
            SurfaceIntersection::Coincident => true,
            SurfaceIntersection::Meets { branches, .. } => {
                branches.iter().all(|b| b.tangent || b.curve.is_exact())
            }
        };
        if taken {
            return Ok(whole(meets));
        }
    }
    let found = solve::intersect(a, b, reach.0, reach.1)
        .inspect_err(|e| tracing::debug!("{e}: {a:?} and {b:?} in {reach:?}"))?;
    let branches = found
        .branches
        .into_iter()
        .map(|b| {
            let (lo, hi) = b.domain();
            let closed = b.is_closed();
            IntersectionBranch {
                ends: (!closed).then(|| [b.position(lo), b.position(hi)]),
                curve: BranchCurve::Solved(Box::new(b)),
                closed,
                tangent: false,
            }
        })
        .collect();
    Ok(Exact {
        meets: SurfaceIntersection::Meets {
            branches,
            touching: found.touching,
            nodes: found.nodes,
            cuts: Vec::new(),
        },
        near: found.near,
    })
}

/// The raw intersection as kernel curves.
fn publish(raw: Ssi) -> Result<SurfaceIntersection> {
    let Ssi::Curves(c) = raw else {
        return Ok(SurfaceIntersection::Coincident);
    };
    let bad = |_| GeneralSsiError::Numerical("a closed-form curve is degenerate");
    let mut branches = Vec::with_capacity(c.curves.len());
    for sc in c.curves {
        let (t0, t1) = sc.range;
        let (curve, ends) = match sc.curve {
            RawCurve::Line { origin, dir } => {
                let (p, q) = (origin + dir * t0, origin + dir * t1);
                (BranchCurve::Line(Line::new(p, q)), Some([p, q]))
            }
            RawCurve::Circle { frame, radius } => {
                let start = frame.origin + frame.x * radius;
                let circle =
                    Circle::new_starting_at(frame.origin, frame.z, radius, start).map_err(bad)?;
                (BranchCurve::Circle(circle), None)
            }
            RawCurve::Ellipse {
                frame,
                major,
                minor,
            } => {
                let e = Ellipse::new(frame.origin, frame.x, frame.y, major, minor).map_err(bad)?;
                (BranchCurve::Ellipse(e), None)
            }
            RawCurve::Conic(n) => {
                let r = n.parameter_range();
                let p = n.point_at(r.start).map_err(bad)?;
                let q = n.point_at(r.end).map_err(bad)?;
                (BranchCurve::Conic(n), Some([p, q]))
            }
            RawCurve::Fitted(f) => {
                let (lo, hi) = f.domain();
                let ends = (!sc.closed).then(|| [f.point_at(lo), f.point_at(hi)]);
                (BranchCurve::Fitted(Box::new(f)), ends)
            }
            RawCurve::Swept(b) => {
                let (lo, hi) = b.domain();
                let ends = (!sc.closed).then(|| [b.point_at_chart(lo), b.point_at_chart(hi)]);
                (BranchCurve::Swept(Box::new(b)), ends)
            }
        };
        let closed = sc.closed;
        branches.push(IntersectionBranch {
            curve,
            closed,
            tangent: sc.tangent,
            ends: if closed { None } else { ends },
        });
    }
    Ok(SurfaceIntersection::Meets {
        branches,
        touching: c.touching,
        nodes: c.nodes,
        cuts: c.cuts,
    })
}
