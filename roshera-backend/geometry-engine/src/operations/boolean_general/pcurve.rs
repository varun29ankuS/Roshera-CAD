//! Where a curve lying on a face's surface runs in the surface's parameter
//! plane: its point projected onto the surface and continued from a hint, so
//! that a periodic parameter carries on across the seam rather than jumping
//! back a period, and so that at a pole (a cone's apex, a sphere's pole),
//! where every `u` names the same point, `u` is the angle the curve leaves
//! the pole at.
//!
//! The angle about the surface's axis is followed exactly
//! ([`azimuth_lift`]): it turns by a whole period only where the curve
//! crosses the half plane opposite its start, and those crossings are the
//! curve's meetings with a plane through the axis, found by the general
//! boolean's curve × surface intersection. Where that does not apply (a curve
//! through or along the axis), the image is followed in halving steps
//! ([`follow`]).
//!
//! Ported from springrep `src/topo/pcurve.rs` (`project_on`,
//! `project_continued`, `project_on_poles`, `project_past`, `follow`,
//! `lift_onto`, `angle_axis`, `azimuth_lift`, `pole_param`) (MIT OR
//! Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). See
//! `geometry-engine/NOTICE`. Left out: `settle` and `fit_spline`, which fit
//! a spline image where projection lands on the wrong foot of a nearly
//! singular map (a swept sheet's); the spline surfaces' branches
//! (`NurbsSurface::onto`, `leaving_u`, `leaving_v`, `best_of`) and the
//! surfaces of revolution's, which none of the five analytic surfaces needs;
//! a pole along which `v` is free does not occur on them.

use std::f64::consts::TAU;
use std::fmt;
use std::sync::Arc;

use super::cci::Near;
use super::csi::{curve_surface, minimise, CurveSurfaceMeet};
use super::edge_curve::{EdgeCurve, Form};
use super::surface::{unit, AnalyticSurface};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::curve::{Curve, ParameterRange};
use crate::primitives::spiral::Spiral;

/// A curve a trim runs along: a kernel edge's curve in its form, or the
/// surface's image of a parameter-plane segment, a seam the domain adds where
/// the model carries none.
#[derive(Clone)]
pub(crate) enum TrimCurve<'a> {
    /// A kernel edge's curve.
    Edge(Arc<EdgeCurve<'a>>),
    /// `S(origin + t·dir)` on `surface`.
    Iso {
        surface: AnalyticSurface,
        origin: Vector2,
        dir: Vector2,
    },
}

impl fmt::Debug for TrimCurve<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrimCurve::Edge(e) => write!(f, "Edge({})", e.src.type_name()),
            TrimCurve::Iso { origin, dir, .. } => {
                write!(
                    f,
                    "Iso({}, {} + t·({}, {}))",
                    origin.x, origin.y, dir.x, dir.y
                )
            }
        }
    }
}

impl TrimCurve<'_> {
    /// The point at `t`.
    pub(crate) fn eval(&self, t: f64) -> Point3 {
        match self {
            TrimCurve::Edge(e) => e.eval(t),
            TrimCurve::Iso {
                surface,
                origin,
                dir,
            } => surface.eval(*origin + *dir * t),
        }
    }

    /// The first derivative at `t`.
    pub(crate) fn d1(&self, t: f64) -> Vector3 {
        match self {
            TrimCurve::Edge(e) => e.d1(t),
            TrimCurve::Iso {
                surface,
                origin,
                dir,
            } => {
                let (_, su, sv) = surface.d1(*origin + *dir * t);
                su * dir.x + sv * dir.y
            }
        }
    }

    /// The point and its first and second derivatives at `t`.
    pub(crate) fn d2(&self, t: f64) -> (Point3, Vector3, Vector3) {
        match self {
            TrimCurve::Edge(e) => (e.eval(t), e.d1(t), e.d2(t)),
            TrimCurve::Iso { .. } => {
                let h = 1e-6;
                (
                    self.eval(t),
                    self.d1(t),
                    (self.d1(t + h) - self.d1(t - h)) * (0.5 / h),
                )
            }
        }
    }

    /// The parameters inside `(lo, hi)` where a polynomial piece ends.
    pub(crate) fn breakpoints(&self, lo: f64, hi: f64) -> Vec<f64> {
        match self {
            TrimCurve::Edge(e) => e.breakpoints(lo, hi),
            TrimCurve::Iso { .. } => Vec::new(),
        }
    }

    /// Its image on `s` between `t0` and `t1` where that is known to be a line
    /// of the parameter plane ([`super::screw::image`]).
    pub(crate) fn line_image(
        &self,
        s: &AnalyticSurface,
        ends: (f64, f64),
        hint: Vector2,
    ) -> Option<(Vector2, Vector2)> {
        match self {
            TrimCurve::Edge(e) => match e.form {
                Form::Spiral(spiral) => super::screw::image(s, spiral, ends, hint),
                _ => None,
            },
            TrimCurve::Iso { .. } => None,
        }
    }

    /// Whether it is a spline: polynomial pieces of any shape and length,
    /// where a line's or a conic's lie evenly.
    pub(crate) fn is_spline(&self) -> bool {
        matches!(self, TrimCurve::Edge(e) if matches!(e.form, Form::Spline(_)))
    }

    /// The distance from `p` to the curve over `[lo, hi]`, and the
    /// parameter of the nearest point.
    pub(crate) fn nearest(&self, p: Point3, lo: f64, hi: f64) -> (f64, f64) {
        match self {
            TrimCurve::Edge(e) => Near::new(e, (lo, hi)).distance(p),
            TrimCurve::Iso { .. } => {
                const N: usize = 32;
                let at = |k: usize| lo + (hi - lo) * k as f64 / N as f64;
                let mut best = (f64::INFINITY, 0);
                for k in 0..=N {
                    let d = self.eval(at(k)).distance(&p);
                    if d < best.0 {
                        best = (d, k);
                    }
                }
                let (a, b) = (at(best.1.saturating_sub(1)), at((best.1 + 1).min(N)));
                let t = minimise(&mut |t| self.eval(t).distance_squared(&p), a, b);
                let d = self.eval(t).distance(&p);
                if d <= best.0 {
                    (d, t)
                } else {
                    (best.0, at(best.1))
                }
            }
        }
    }

    /// A box holding the curve over `[lo, hi]`: a line's ends, otherwise 17
    /// readings padded by the longest chord between them.
    pub(crate) fn bbox(&self, lo: f64, hi: f64) -> (Point3, Point3) {
        if let TrimCurve::Edge(e) = self {
            if let Form::Line { .. } = e.form {
                let (a, b) = (e.eval(lo), e.eval(hi));
                return (a.min(&b), a.max(&b));
            }
            if let Form::Spiral(s) = e.form {
                let range = ParameterRange::new(lo, hi);
                return Spiral { range, ..*s }.bounding_box();
            }
        }
        const N: usize = 16;
        let pts: Vec<Point3> = (0..=N)
            .map(|k| self.eval(lo + (hi - lo) * k as f64 / N as f64))
            .collect();
        let mut min = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut chord: f64 = 0.0;
        for (k, q) in pts.iter().enumerate() {
            min = min.min(q);
            max = max.max(q);
            if let Some(prev) = k.checked_sub(1).and_then(|j| pts.get(j)) {
                chord = chord.max(q.distance(prev));
            }
        }
        let pad = Vector3::new(chord, chord, chord);
        (min - pad, max + pad)
    }

    /// The parameters in `(lo, hi)` where the curve meets the plane through
    /// `o` square to `n`; `None` where it lies in the plane over a stretch,
    /// or the intersection refused.
    fn plane_meets(&self, (lo, hi): (f64, f64), o: Point3, n: Vector3) -> Option<Vec<f64>> {
        let TrimCurve::Edge(e) = self else {
            return None;
        };
        let plane = AnalyticSurface::plane(o, n).ok()?;
        match curve_surface(e.src, (lo, hi), &plane).ok()? {
            CurveSurfaceMeet::InSurface => None,
            CurveSurfaceMeet::Meets { hits, along } => {
                along.is_empty().then(|| hits.iter().map(|h| h.t).collect())
            }
        }
    }
}

/// The parameters of the point at `t` of `curve`, which lies on `s`,
/// continued from `hint`. At a pole, where every `u` is the same point, `u`
/// is the angle the curve leaves the pole at towards `toward`, a parameter
/// beside `t`: the limit of its neighbours' `u`.
pub(crate) fn project_on(
    s: &AnalyticSurface,
    curve: &TrimCurve,
    t: f64,
    toward: f64,
    hint: Vector2,
) -> Vector2 {
    project_continued(s, curve, t, toward, hint)
}

/// [`project_on`] on an analytic surface. A plane and a cylinder have no
/// pole, so the foot continued toward the hint is the answer.
fn project_continued(
    s: &AnalyticSurface,
    curve: &TrimCurve,
    t: f64,
    toward: f64,
    hint: Vector2,
) -> Vector2 {
    match s {
        AnalyticSurface::Plane { .. } => s.project(curve.eval(t)),
        AnalyticSurface::Cylinder { .. } => s.project_near(curve.eval(t), hint),
        _ => project_on_poles(s, curve, t, toward, hint),
    }
}

/// [`project_on`] on a surface with poles, with the pole test asked.
fn project_on_poles(
    s: &AnalyticSurface,
    curve: &TrimCurve,
    t: f64,
    toward: f64,
    hint: Vector2,
) -> Vector2 {
    let (p, dp, ddp) = curve.d2(t);
    let (uv, su, sv) = s.project_near_with_d1(p, hint);
    let away = dp * (toward - t).signum();
    // The way the curve bends: its second derivative less its part along the
    // curve.
    let bend = unit(dp).map(|d| ddp - d * ddp.dot(&d));
    match pole_param(s, p, uv, (su, sv), away, bend, hint) {
        Some(u) => Vector2::new(u, uv.y),
        None => uv,
    }
}

/// `p` projected onto `s` near `hint`, a point of an edge between its ends.
/// On the five analytic surfaces no line along `v` is a pole, so this is the
/// foot continued toward the hint.
pub(crate) fn project_past(s: &AnalyticSurface, p: Point3, hint: Vector2) -> Vector2 {
    let (uv, _, sv) = s.project_near_with_d1(p, hint);
    if sv.magnitude() <= tol::LINEAR && s.line_is_point(uv, true) {
        Vector2::new(uv.x, hint.y)
    } else {
        uv
    }
}

/// The deepest [`follow`] halves a step: past it the step's image is taken
/// as found.
const FOLLOW_DEPTH: u32 = 60;

/// [`project_past`] of `curve(t1)`, continued from `hint` at `curve(t0)`. A
/// periodic parameter continues to the image nearest the last one, which is
/// the curve's own only while each step turns it by well under half a
/// period; beside a pole a short step can turn it by nearly half, either way,
/// so such a step is halved until each part turns it by under a quarter. A
/// curve through the pole itself turns `u` by half a period at once, in a
/// step that cannot be halved, and either way round is as near: it turns the
/// way of the sign `side` gives at the parameters before it, which only the
/// face's loops can tell (0: no preference, the image found stands).
pub(crate) fn follow(
    s: &AnalyticSurface,
    curve: &TrimCurve,
    (t0, t1): (f64, f64),
    hint: Vector2,
    side: &dyn Fn(Vector2) -> f64,
) -> Vector2 {
    // In equal steps first: a step whose ends are one point (a whole circle
    // round a torus's tube, its meridian) shows no turn to halve, and the
    // image would come back where it started, a period short.
    let mut uv = hint;
    for k in 0..FOLLOW_STEPS {
        let a = t0 + (t1 - t0) * k as f64 / FOLLOW_STEPS as f64;
        let b = t0 + (t1 - t0) * (k + 1) as f64 / FOLLOW_STEPS as f64;
        uv = follow_at(s, curve, (a, b), uv, side, 0);
    }
    uv
}

/// The equal steps [`follow`] takes before it halves any.
const FOLLOW_STEPS: usize = 16;

fn follow_at(
    s: &AnalyticSurface,
    curve: &TrimCurve,
    (t0, t1): (f64, f64),
    hint: Vector2,
    side: &dyn Fn(Vector2) -> f64,
    depth: u32,
) -> Vector2 {
    let p1 = curve.eval(t1);
    let uv = project_past(s, p1, hint);
    let jumps = |per: Option<f64>, d: f64| per.is_some_and(|p| d.abs() > 0.25 * p);
    let turned = jumps(s.u_period(), uv.x - hint.x) || jumps(s.v_period(), uv.y - hint.y);
    let mid = 0.5 * (t0 + t1);
    // An analytic surface's foot is the nearest point whatever the hint, so
    // no halving finds another (springrep's `lost` test is for splines).
    if mid == t0 || mid == t1 || !turned || depth >= FOLLOW_DEPTH {
        // A step that cannot be halved and still turns `u` by over a quarter
        // passes the pole within rounding: it turns the way the face needs.
        if let Some(period) = s.u_period() {
            if turned && (uv.x - hint.x).abs() > 0.25 * period {
                let (half, d) = (0.5 * period, uv.x - hint.x);
                let way = side(hint);
                if (d.abs() - half).abs() <= 1e-6 * half && way != 0.0 {
                    return Vector2::new(hint.x + half * way, uv.y);
                }
                if way != 0.0 && d.signum() != way {
                    return Vector2::new(uv.x - period * d.signum(), uv.y);
                }
            }
        }
        return uv;
    }
    let h = follow_at(s, curve, (t0, mid), hint, side, depth + 1);
    follow_at(s, curve, (mid, t1), h, side, depth + 1)
}

/// `uv`, an image of curve `c` at `to` continued from `mid` at `tm`, moved by
/// whole periods of `u` onto the image [`azimuth_lift`] follows exactly from
/// there. `None` where the lift does not apply, or where `uv`'s angle is not
/// the lift's but for whole periods (a pole's leaving angle, which the lift
/// does not speak for).
pub(crate) fn lift_onto(
    s: &AnalyticSurface,
    c: &TrimCurve,
    (tm, mid): (f64, Vector2),
    to: f64,
    uv: Vector2,
) -> Option<Vector2> {
    let want = azimuth_lift(s, c, tm, mid, to)?;
    let u = uv.x + ((want - uv.x) / TAU).round() * TAU;
    ((u - want).abs() <= 1e-6 * TAU).then_some(Vector2::new(u, uv.y))
}

/// The `u` of the image of curve `c` at `end`, where its image at `tm` is
/// `mid` and `u` is the angle about the surface's axis, followed exactly
/// along the curve rather than step by step: `None` for a plane, where the
/// curve starts or ends within [`tol::LINEAR`] of the axis, where it lies in
/// the counting plane over a stretch, or where it keeps within the tolerance
/// of that plane between two zeros, so its side there is not told.
///
/// Measure the angle φ about the axis from the half plane through the
/// curve's point at `tm`, in (−π, π]. It jumps by a whole turn only where the
/// curve crosses the opposite half plane, which lies in the plane through the
/// axis square to that one: the curve's zeros there are its meetings with
/// that plane. Between consecutive zeros the curve keeps to one side of the
/// plane, and a zero on the opposite half plane is a crossing, up or down a
/// turn, only where the sides before and after it differ (the unique lift of
/// a path to the circle's covering; Hatcher, *Algebraic Topology*, 2002,
/// §1.1).
pub(crate) fn azimuth_lift(
    s: &AnalyticSurface,
    c: &TrimCurve,
    tm: f64,
    mid: Vector2,
    end: f64,
) -> Option<f64> {
    let (o, z) = s.angle_axis()?;
    let radial = |t: f64| {
        let d = c.eval(t) - o;
        d - z * d.dot(&z)
    };
    let at_mid = radial(tm);
    let at_end = radial(end);
    if at_mid.magnitude() <= tol::LINEAR || at_end.magnitude() <= tol::LINEAR {
        return None;
    }
    let e = unit(at_mid)?;
    let n = z.cross(&e);
    // The sense `u` turns about `z`.
    let (_, su, _) = s.d1(mid);
    if su.dot(&n).abs() <= tol::LINEAR {
        return None;
    }
    let sense = su.dot(&n).signum();
    let g = |t: f64| radial(t).dot(&n);
    let h = |t: f64| radial(t).dot(&e);
    let (lo, hi) = (tm.min(end), tm.max(end));
    if hi <= lo {
        return Some(mid.x);
    }
    let gap = 1e-9 * (hi - lo);
    let mut zeros = c.plane_meets((lo, hi), o, n)?;
    zeros.retain(|&r| r - lo > gap && hi - r > gap);
    if end < tm {
        zeros.reverse();
    }
    let side_of = |d: f64| {
        if d.abs() <= tol::LINEAR {
            0.0
        } else {
            d.signum()
        }
    };
    let mut turns = 0.0;
    let mut from = tm;
    let mut before = 0.0;
    for k in 0..=zeros.len() {
        let to = zeros.get(k).copied().unwrap_or(end);
        let side = side_of(g(0.5 * (from + to)));
        if side == 0.0 {
            return None;
        }
        if k > 0 {
            let across = h(from);
            if across.abs() <= tol::LINEAR {
                return None;
            }
            if across < 0.0 && before != side {
                turns -= side;
            }
        }
        (from, before) = (to, side);
    }
    let last = before;
    if side_of(at_end.dot(&n)) == -last {
        return None;
    }
    let phi = (last * at_end.dot(&n).abs()).atan2(at_end.dot(&e));
    Some(mid.x + sense * (phi + TAU * turns))
}

/// At a pole of `s` where `u` is free, the value of it at which the surface
/// leaves the pole along `away`; `None` away from a pole. A curve leaving
/// along the surface's axis leaves at the angle it bends toward, `bend`.
/// `su` and `sv` are the derivatives at `uv`.
fn pole_param(
    s: &AnalyticSurface,
    p: Point3,
    uv: Vector2,
    (su, _sv): (Vector3, Vector3),
    away: Vector3,
    bend: Option<Vector3>,
    hint: Vector2,
) -> Option<f64> {
    let d = unit(away)?;
    if su.magnitude() > tol::LINEAR || !s.line_is_point(uv, false) {
        return None;
    }
    let (_, z) = s.angle_axis()?;
    let across = |v: Vector3| v - z * v.dot(&z);
    let step = match bend {
        Some(k) if across(d).magnitude() <= 1e-6 => unit(across(k)).unwrap_or(d),
        _ => d,
    };
    // Round a pole of an analytic surface any step along a direction in the
    // tangent plane has the same angle about it.
    let beside = p + step * 1e-3;
    let x = s.project(beside).x;
    Some(match s.u_period() {
        Some(per) => x + ((hint.x - x) / per).round() * per,
        None => x,
    })
}
