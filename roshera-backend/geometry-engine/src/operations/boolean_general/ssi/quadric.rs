//! Turned conics and spindles ([`AnalyticSurface::Revolved`]) against the
//! other surfaces, where the crossing has a closed form.
//!
//! A quadric of revolution is `ρ² = c0 + c1 z + c2 z²` ([`Squared`]), and the
//! plane, the cylinder, the cone and the ball fit beside it:
//!
//! * **A plane.** With `s` along the plane's steepest line and `t` along its
//!   level one, the equation in the plane is `t² + α s² + β s + γ = 0`: an
//!   ellipse, a parabola or a hyperbola with its axis along `s`, drawn from
//!   its vertices. From a vertex a line of slope `1/k` meets it once more, at
//!   `σ = b k²/(1 + a k²)`, `t = b k/(1 + a k²)`, which is the rational
//!   quadratic it is.
//! * **A quadric about the same axis.** Both give `ρ²` by height, and the
//!   heights where they agree solve a quadratic: circles.
//! * **A quadric about a parallel axis with the same `c2`** (two spheroids of
//!   one shape; a paraboloid and a rod). Their equations differ by a linear
//!   one, so they meet where one meets that plane. Two that touch, tip to tip
//!   or side to side, meet a plane that touches both.
//!
//! A spindle turns an arc, and meets a plane square to its axis or through
//! it, and every surface that turns a line or an arc about its axis, as a
//! torus does. A cylinder's or a cone's rulings cross a quadric in
//! [`super::ruled`]. Every other pair is refused, typed: it has no closed
//! form and waits for a solved curve.
//!
//! Which of the cases a pair is, and whether it touches, is decided by
//! distances in millimetres between the surfaces, not by the size of a
//! discriminant.

use std::f64::consts::TAU;

use super::conic::conic_arc;
use super::{
    axis_of, circle_curve, circles_about, coaxial, curves_only, line_curve, line_distance,
    meridian, meridian_points, none, parallel, region_corners, ruled, same_axis, touch, Curves,
    RawCurve, Ssi, SsiCurve,
};
use crate::math::{BBox, Point3, Vector3};
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::meridian::{Meridian, Squared};
use crate::operations::boolean_general::revolved;
use crate::operations::boolean_general::surface::{unit, AnalyticSurface, Frame};
use crate::operations::boolean_general::tol;
use crate::primitives::curve::Curve;

/// The intersection of `a` and `b`, one of them a turned conic or spindle;
/// `None` where neither is.
pub(super) fn intersect(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    region: &BBox,
) -> Option<Result<Ssi, GeneralSsiError>> {
    let (own, other) = match (a, b) {
        (AnalyticSurface::Revolved { .. }, _) => (a, b),
        _ => (b, a),
    };
    let AnalyticSurface::Revolved { frame, meridian } = own else {
        return None;
    };
    if let AnalyticSurface::Plane { frame: p } = other {
        let found = match meridian {
            Meridian::Spindle { .. } => plane_spindle(p, own),
            _ => plane_quadric(p, frame, meridian, region),
        };
        return Some(found.ok_or(GeneralSsiError::NoClosedForm {
            a: a.kind(),
            b: b.kind(),
        }));
    }
    let closed = about_one_axis(a, b).or_else(|| of_one_shape(own, other, region));
    Some(match closed {
        Some(r) => Ok(r),
        None => match ruled::intersect(a, b, region) {
            Some(r) => r,
            None => Err(GeneralSsiError::NoClosedForm {
                a: a.kind(),
                b: b.kind(),
            }),
        },
    })
}

/// `ρ²` by height of a quadric about its frame's axis; `None` for a plane, a
/// torus or a spindle.
fn squared(s: &AnalyticSurface) -> Option<Squared> {
    let of = |c0: f64, c2: f64| Some(Squared { c0, c1: 0.0, c2 });
    match s {
        AnalyticSurface::Cylinder { radius, .. } => of(radius * radius, 0.0),
        AnalyticSurface::Sphere { radius, .. } => of(radius * radius, -1.0),
        AnalyticSurface::Cone { half_angle, .. } => of(0.0, half_angle.tan() * half_angle.tan()),
        AnalyticSurface::Revolved { meridian, .. } => meridian.squared(),
        _ => None,
    }
}

/// The heights, over its frame's origin, at which a surface closes on its
/// axis.
fn poles(s: &AnalyticSurface) -> Vec<f64> {
    match s {
        AnalyticSurface::Sphere { radius, .. } => vec![-radius, *radius],
        AnalyticSurface::Cone { .. } => vec![0.0],
        AnalyticSurface::Revolved { meridian, .. } => {
            let (lo, hi) = meridian.poles();
            [lo, hi]
                .into_iter()
                .flatten()
                .map(|v| meridian.at(v).1)
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The real roots of `a x² + b x + c`, the nearer to zero first.
fn roots(a: f64, b: f64, c: f64) -> Vec<f64> {
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return Vec::new();
    }
    let q = -0.5 * (b + disc.sqrt().copysign(b));
    [c / q, q / a]
        .into_iter()
        .filter(|x| x.is_finite())
        .collect()
}

/// A plane against a spindle: square to its axis, or holding it.
fn plane_spindle(p: &Frame, s: &AnalyticSurface) -> Option<Ssi> {
    let AnalyticSurface::Revolved {
        frame,
        meridian: arc @ Meridian::Spindle { major, minor },
    } = s
    else {
        return None;
    };
    let n = p.z;
    let axis = axis_of(s)?;
    if parallel(n, frame.z) {
        let h = (p.origin - axis.origin).dot(&axis.dir);
        // A plane at a tip meets the arc at the slope the tip has: to the
        // side a point, on the other a circle as wide as the plane is deep.
        let level = super::Meridian::Line {
            p: [0.0, h],
            d: [1.0, 0.0],
        };
        let pts = meridian_points(level, meridian(s, axis)?)?;
        let keep = |q: Point3| s.distance(q) <= tol::LINEAR;
        return Some(circles_about(axis, frame.x, pts, &keep));
    }
    if n.dot(&frame.z).abs() <= tol::ANGULAR
        && n.dot(&(p.origin - frame.origin)).abs() <= 0.5 * tol::LINEAR
    {
        // The arc and its mirror image, each on its whole circle, which the
        // tips cut: the rest of a circle lies off the surface.
        let e = unit(n.cross(&frame.z))?;
        let around = frame.z.cross(&e);
        let circles = [e, -e].map(|e| {
            circle_curve(
                Frame {
                    origin: frame.origin + e * *major,
                    x: e,
                    y: around.cross(&e),
                    z: around,
                },
                *minor,
                false,
            )
        });
        let (lo, hi) = arc.poles();
        return Some(Ssi::Curves(Curves {
            curves: circles.into_iter().collect(),
            nodes: [lo, hi]
                .into_iter()
                .flatten()
                .map(|v| frame.origin + frame.z * arc.at(v).1)
                .collect(),
            ..Curves::default()
        }));
    }
    // Beside the axis, or oblique: clear of it past its farthest points.
    let tops = revolved::facing(frame, arc, n);
    let off = |q: &Point3| n.dot(&(*q - p.origin));
    let clear = tops.iter().all(|q| off(q) > touch()) || tops.iter().all(|q| off(q) < -touch());
    (clear && !tops.is_empty()).then(none)
}

/// A plane against a quadric of revolution.
pub(super) fn plane_quadric(p: &Frame, f: &Frame, m: &Meridian, region: &BBox) -> Option<Ssi> {
    let Squared { c0, c1, c2 } = m.squared()?;
    let n = p.z;
    let h = n.dot(&(p.origin - f.origin));
    // Where the plane comes nearest to lying along the surface.
    let tangent: Vec<Point3> = revolved::facing(f, m, n)
        .into_iter()
        .filter(|q| n.dot(&(*q - p.origin)).abs() <= touch())
        .collect();
    if let (Some(q), false) = (tangent.first(), matches!(m, Meridian::Waist { .. })) {
        // Bent one way everywhere, it lies to one side of the plane.
        return Some(Ssi::Curves(Curves {
            touching: vec![*q - n * (0.5 * n.dot(&(*q - p.origin)))],
            ..Curves::default()
        }));
    }
    let nz = n.dot(&f.z);
    let side = n - f.z * nz;
    let na = side.magnitude();
    if na <= tol::ANGULAR {
        let z = h * nz.signum();
        let rho2 = level(m, z);
        if !(rho2 > 0.0 && revolved::own_sheet(m, z)) {
            return Some(none());
        }
        let frame = Frame {
            origin: f.origin + f.z * z,
            ..*f
        };
        return Some(curves_only(vec![circle_curve(frame, rho2.sqrt(), false)]));
    }
    let e1 = side * (1.0 / na);
    let across = f.z.cross(&e1);
    let up = f.z * na - e1 * nz;
    let foot = f.origin + n * h;
    let a = nz * nz - c2 * na * na;
    let b = -na * (2.0 * nz * h * (1.0 + c2) + c1);
    let c = na * na * h * h - c0 - nz * h * (c1 + c2 * nz * h);
    let far = |q: Point3| {
        region_corners(region)
            .into_iter()
            .map(|corner| corner.distance(&q))
            .fold(0.0, f64::max)
    };
    let height = |q: Point3| (q - f.origin).dot(&f.z);
    if matches!(m, Meridian::Waist { .. }) {
        // A plane that touches a waist holds the two rulings through the
        // point.
        if let Some(q) = tangent.first() {
            let q = *q - n * n.dot(&(*q - p.origin));
            let k = (-a).max(0.0).sqrt();
            let curves = [k, -k]
                .into_iter()
                .filter_map(|k| line_curve(q, unit(up + across * k)?, region, false))
                .collect();
            return Some(Ssi::Curves(Curves {
                curves,
                nodes: vec![q],
                ..Curves::default()
            }));
        }
        // One along a ruling of the cone it nears, through its centre, holds
        // two rulings side by side.
        let reach = far(foot);
        if c < 0.0 {
            let t = (-c).sqrt();
            if (a.abs() * reach + b.abs()) * reach / (2.0 * t) <= touch() {
                return Some(curves_only(
                    [t, -t]
                        .into_iter()
                        .filter_map(|t| line_curve(foot + across * t, up, region, false))
                        .collect(),
                ));
            }
        }
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        if a >= 0.0 {
            return Some(none());
        }
        // `t² = |a| (s − s0)² + d`: a branch to either side.
        let s0 = -b / (2.0 * a);
        let t = (c - 0.25 * b * b / a).abs().sqrt();
        let mid = foot + up * s0;
        let mut curves = Vec::new();
        for e in [across, -across] {
            let vertex = mid + e * t;
            let branch = Branch {
                vertex,
                into: e,
                level: up,
                b: 2.0 * t / -a,
                a: 1.0 / a,
            };
            curves.push(branch.arc(far(vertex))?);
        }
        return Some(curves_only(curves));
    }
    let ends = roots(a, b, c);
    let first = foot + up * *ends.first()?;
    let reach = far(first);
    if let (true, Some(&second)) = (a > 0.0, ends.get(1)) {
        let long = (second - ends[0]).abs();
        if m.closed() || long <= reach {
            let centre = foot + up * (0.5 * (ends[0] + second));
            if !revolved::own_sheet(m, height(centre)) {
                return Some(none());
            }
            let (along, wide) = (0.5 * long, 0.5 * long * a.sqrt());
            if !(along > 0.0 && wide > 0.0) {
                return None;
            }
            let ((x, major), (y, minor)) = if along >= wide {
                ((up, along), (n.cross(&up), wide))
            } else {
                ((across, wide), (n.cross(&across), along))
            };
            let frame = Frame {
                origin: centre,
                x,
                y,
                z: n,
            };
            if (along - wide).abs() <= 1e-14 * along {
                return Some(curves_only(vec![circle_curve(frame, along, false)]));
            }
            return Some(curves_only(vec![SsiCurve {
                curve: RawCurve::Ellipse {
                    frame,
                    major,
                    minor,
                },
                range: (0.0, TAU),
                closed: true,
                tangent: false,
            }]));
        }
    }
    let mut curves = Vec::new();
    for (k, &s) in ends.iter().enumerate() {
        // The other vertex's branch, or the far end of a long ellipse: past
        // the region where the vertex is.
        if k > 0 && (a > 0.0 || (s - ends[0]).abs() > reach) {
            continue;
        }
        let vertex = foot + up * s;
        if !revolved::own_sheet(m, height(vertex)) {
            continue;
        }
        let rise = 2.0 * a * s + b;
        let branch = Branch {
            vertex,
            into: up * -rise.signum(),
            level: across,
            b: disc.sqrt(),
            a,
        };
        curves.push(branch.arc(far(vertex))?);
    }
    Some(curves_only(curves))
}

/// `ρ²` at the height `z`, without the loss near a pole that the powers of
/// `z` have.
fn level(m: &Meridian, z: f64) -> f64 {
    match *m {
        Meridian::Ellipse { a, b } => (a / b) * (a / b) * ((b - z) * (b + z)),
        Meridian::Cup { a, b } => (a / b) * (a / b) * ((z - b) * (z + b)),
        _ => m.squared().map_or(-1.0, |s| s.at(z)),
    }
}

/// A conic's branch from its vertex: `t² = σ (b − a σ)`, `σ` along `into` and
/// `t` along `level`, `b > 0`.
struct Branch {
    vertex: Point3,
    into: Vector3,
    level: Vector3,
    b: f64,
    a: f64,
}

impl Branch {
    /// The part of the branch within `reach` of its vertex, by `k = σ/t =
    /// tan(θ/2)`: `σ = b k²/(1 + a k²)`, `t = b k/(1 + a k²)`. `None` where it
    /// has no arc.
    fn arc(&self, reach: f64) -> Option<SsiCurve> {
        let Branch { a, b, .. } = *self;
        // Where `σ` or `|t|` comes to `reach`, whichever is first.
        let by_t = {
            let disc = b * b - 4.0 * a * reach * reach;
            (disc >= 0.0).then(|| 2.0 * reach / (b + disc.sqrt()))
        };
        let by_s = (b > a * reach).then(|| (reach / (b - a * reach)).sqrt());
        let k = [by_t, by_s]
            .into_iter()
            .flatten()
            .fold(f64::INFINITY, f64::min);
        if !k.is_finite() || !(b > 0.0) {
            return None;
        }
        let t = 2.0 * k.atan();
        let hom = |cos: f64, sin: f64, one: f64| {
            (
                (self.into * (one - cos) + self.level * sin) * (0.5 * b),
                0.5 * ((one + cos) + a * (one - cos)),
            )
        };
        let arc = conic_arc(self.vertex, &hom, (-t, t))?;
        let r = arc.parameter_range();
        Some(SsiCurve {
            curve: RawCurve::Conic(arc),
            range: (r.start, r.end),
            closed: false,
            tangent: false,
        })
    }
}

/// Two surfaces turned about one axis, one of them a turned conic or spindle.
/// `None` where the axes differ, and for a spindle or a torus against a conic
/// that is not a line or a circle: a quartic.
fn about_one_axis(a: &AnalyticSurface, b: &AnalyticSurface) -> Option<Ssi> {
    let (xa, xb) = (axis_of(a)?, axis_of(b)?);
    // Any line through a ball's centre is its axis.
    let axis = match (a, b) {
        (AnalyticSurface::Sphere { frame, .. }, _)
            if line_distance(frame.origin, xb.origin, xb.dir) <= tol::LINEAR =>
        {
            xb
        }
        (_, AnalyticSurface::Sphere { frame, .. })
            if line_distance(frame.origin, xa.origin, xa.dir) <= tol::LINEAR =>
        {
            xa
        }
        _ if same_axis(xa, xb) => xa,
        _ => return None,
    };
    let (Some(qa), Some(qb)) = (squared(a), squared(b)) else {
        return coaxial(a, b, axis);
    };
    // Each by the height along the common axis.
    let along = |s: &AnalyticSurface, q: Squared| {
        let f = s.frame();
        let at = (f.origin - axis.origin).dot(&axis.dir);
        let way = if matches!(s, AnalyticSurface::Sphere { .. }) || f.z.dot(&axis.dir) > 0.0 {
            1.0
        } else {
            -1.0
        };
        let q = Squared {
            c0: q.c0 - way * q.c1 * at + q.c2 * at * at,
            c1: way * q.c1 - 2.0 * q.c2 * at,
            c2: q.c2,
        };
        let tips: Vec<f64> = poles(s).into_iter().map(|z| at + way * z).collect();
        (q, tips)
    };
    let ((qa, ta), (qb, tb)) = (along(a, qa), along(b, qb));
    let (c2, c1, c0) = (qa.c2 - qb.c2, qa.c1 - qb.c1, qa.c0 - qb.c0);
    let mut out = Curves::default();
    // Tips that touch.
    let met: Vec<f64> = ta
        .iter()
        .filter(|z| tb.iter().any(|w| (*z - w).abs() <= touch()))
        .copied()
        .collect();
    for &z in &met {
        out.touching.push(axis.origin + axis.dir * z);
    }
    let x = a.frame().x;
    let x = unit(x - axis.dir * x.dot(&axis.dir)).unwrap_or_else(|| axis.dir.perpendicular());
    let at = |z: f64| {
        let rho2 = qa.at(z);
        let rho = if rho2 > 0.0 { rho2.sqrt() } else { 0.0 };
        (axis.origin + axis.dir * z, rho)
    };
    let on = |z: f64, within: f64| {
        let (o, rho) = at(z);
        let q = o + x * rho;
        rho > 0.0 && a.distance(q) <= within && b.distance(q) <= within
    };
    let mut put = |z: f64, tangent: bool| {
        let (o, rho) = at(z);
        if let Some(frame) = Frame::new(o, axis.dir, x) {
            out.curves.push(circle_curve(frame, rho, tangent));
        }
    };
    // Midway between two crossings, or where they come nearest, they may only
    // touch.
    let mid = -0.5 * c1 / c2;
    if mid.is_finite() && !met.iter().any(|z| (z - mid).abs() <= touch()) && on(mid, touch()) {
        put(mid, true);
        return Some(Ssi::Curves(out));
    }
    for z in roots(c2, c1, c0) {
        if !met.iter().any(|w| (z - w).abs() <= touch()) && on(z, tol::LINEAR) {
            put(z, false);
        }
    }
    Some(Ssi::Curves(out))
}

/// Two quadrics about parallel axes whose equations differ by a linear one:
/// `own` against the plane that is.
fn of_one_shape(own: &AnalyticSurface, other: &AnalyticSurface, region: &BBox) -> Option<Ssi> {
    let AnalyticSurface::Revolved { frame: f, meridian } = own else {
        return None;
    };
    let g = other.frame();
    let (qa, qb) = (squared(own)?, squared(other)?);
    let ball = matches!(other, AnalyticSurface::Sphere { .. });
    if !(ball || parallel(f.z, g.z)) {
        return None;
    }
    // One shape: over the region the two differ from it by less than a touch.
    let reach = region_corners(region)
        .into_iter()
        .map(|q| q.distance(&f.origin).max(q.distance(&g.origin)))
        .fold(0.0, f64::max);
    if (qa.c2 - qb.c2).abs() * reach > touch() {
        return None;
    }
    let way = if ball || f.z.dot(&g.z) > 0.0 {
        1.0
    } else {
        -1.0
    };
    let w = g.origin - f.origin;
    let dz = w.dot(&f.z);
    let level = w - f.z * dz;
    // `ρa² − ρb²` less the same of the heights, along `x − own's origin`.
    let c2 = qa.c2;
    let slope = level * 2.0 + f.z * (way * qb.c1 - qa.c1 - 2.0 * c2 * dz);
    let rest = qb.c0 - qa.c0 - way * qb.c1 * dz + c2 * dz * dz - level.dot(&level);
    let len = slope.magnitude();
    let n = unit(slope)?;
    let plane = Frame::new(f.origin - n * (rest / len), n, f.x)?;
    let cut = plane_quadric(&plane, f, meridian, region)?;
    let Ssi::Curves(mut cut) = cut else {
        return Some(cut);
    };
    // The other's equation holds a second sheet, or a second nappe, too. Its
    // curves pass from one to the other only through a cone's apex.
    if let AnalyticSurface::Cone { frame, .. } = other {
        if own.distance(frame.origin) <= tol::LINEAR {
            return None;
        }
    }
    let mut lost = false;
    cut.curves.retain(|c| match a_point(c) {
        Some(q) => other.distance(q) <= tol::LINEAR,
        None => {
            lost = true;
            false
        }
    });
    cut.touching.retain(|q| other.distance(*q) <= tol::LINEAR);
    (!lost).then_some(Ssi::Curves(cut))
}

/// A point of a closed form's curve.
fn a_point(c: &SsiCurve) -> Option<Point3> {
    match &c.curve {
        RawCurve::Line { origin, dir } => Some(*origin + *dir * (0.5 * (c.range.0 + c.range.1))),
        RawCurve::Circle { frame, radius } => Some(frame.origin + frame.x * *radius),
        RawCurve::Ellipse { frame, major, .. } => Some(frame.origin + frame.x * *major),
        RawCurve::Conic(n) => n.point_at(0.5 * (c.range.0 + c.range.1)).ok(),
        _ => None,
    }
}
