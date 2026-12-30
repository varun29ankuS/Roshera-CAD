//! The kernel's edge curves, read once into the forms curve × surface and
//! curve × curve intersection work in: a line as a point and a direction, an
//! arc, circle or ellipse as `c + u·cos θ + v·sin θ` in an angle linear in the
//! curve's parameter, a polyline as its vertices, a NURBS curve as its
//! homogeneous control points for a de Boor evaluation that clones nothing,
//! and any other curve (a swept branch) through the kernel's curve trait.
//!
//! Each form evaluates in the kernel curve's own parameter, so a hit found in
//! a form is the kernel curve's point at that parameter; a conic read from
//! evaluations is checked against the kernel's own points before it is used.
//!
//! The pieces (a curve's point times a positive scale as polynomials over a
//! stretch of its parameter) and the polynomial helpers are ported from
//! springrep `src/boolean/csi.rs` (`Piece`, `pieces`, `poly`, `derivative`,
//! `stationary_points`, `fitted`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

// Reason: polynomial coefficients, knot vectors, control points and the de
// Boor triangle are indexed by position; every index is bounded by the
// lengths checked when the form is read (`knots.len() == n + p + 1`, spans in
// `p..n`, coefficients `0..len`).
#![allow(clippy::indexing_slicing)]

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::atomic::{AtomicBool, Ordering};

use super::error::CsiError;
use super::meridian::Meridian;
use super::numeric::bisect;
use super::solved::SolvedBranch;
use super::surface::AnalyticSurface;
use super::swept::SweptBranch;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Circle, Curve, Ellipse, Line, NurbsCurve, Polyline};
use crate::primitives::spiral::Spiral;

type Result<T> = std::result::Result<T, CsiError>;

/// The highest NURBS degree read as polynomial pieces; a curve of higher
/// degree is evaluated through the kernel's trait and searched by sampling.
pub(crate) const MAX_DEGREE: usize = 15;

/// A circle, arc or ellipse: `c + u·cos θ + v·sin θ` with
/// `θ = w·(t − t_ref)`, `w > 0`, in the kernel curve's parameter `t`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Trig {
    pub c: Point3,
    pub u: Vector3,
    pub v: Vector3,
    pub w: f64,
    pub t_ref: f64,
}

impl Trig {
    pub(crate) fn angle(&self, t: f64) -> f64 {
        self.w * (t - self.t_ref)
    }

    pub(crate) fn param(&self, theta: f64) -> f64 {
        self.t_ref + theta / self.w
    }

    pub(crate) fn at_angle(&self, theta: f64) -> Point3 {
        let (s, c) = theta.sin_cos();
        self.c + self.u * c + self.v * s
    }

    /// The angle of the conic's point in the direction of `p` from its
    /// centre, seen in its plane: `p`'s own angle where `p` is on it.
    pub(crate) fn angle_of(&self, p: Point3) -> Option<f64> {
        let q = p - self.c;
        let (uu, uv, vv) = (
            self.u.dot(&self.u),
            self.u.dot(&self.v),
            self.v.dot(&self.v),
        );
        let (a, b) = (q.dot(&self.u), q.dot(&self.v));
        // The coordinates of `q` along `u` and `v`, both by the determinant.
        let (x, y) = (vv * a - uv * b, uu * b - uv * a);
        (x != 0.0 || y != 0.0).then(|| y.atan2(x))
    }

    /// The unit normal of the conic's plane, `u × v`.
    pub(crate) fn normal(&self) -> Option<Vector3> {
        super::surface::unit(self.u.cross(&self.v))
    }

    /// The radius, where the conic is a circle: `u` and `v` equal and square.
    pub(crate) fn circle_radius(&self) -> Option<f64> {
        let (a, b) = (self.u.magnitude(), self.v.magnitude());
        let scale = a.max(b);
        ((a - b).abs() <= 1e-12 * scale && self.u.dot(&self.v).abs() <= 1e-12 * scale * scale)
            .then_some(0.5 * (a + b))
    }
}

/// A NURBS curve's homogeneous control points, for a de Boor evaluation.
#[derive(Clone, Debug)]
pub(crate) struct Rational {
    pub degree: usize,
    pub knots: Vec<f64>,
    /// `(w·x, w·y, w·z, w)` per control point.
    pub pw: Vec<[f64; 4]>,
    pub lo: f64,
    pub hi: f64,
}

impl Rational {
    fn read(n: &NurbsCurve) -> Option<Rational> {
        let p = n.degree;
        let count = n.control_points.len();
        if p == 0
            || p > MAX_DEGREE
            || count <= p
            || n.weights.len() != count
            || n.knots.len() != count + p + 1
            || n.knots.iter().any(|k| !k.is_finite())
            || n.knots.windows(2).any(|w| w[1] < w[0])
        {
            return None;
        }
        let mut pw = Vec::with_capacity(count);
        for (q, &w) in n.control_points.iter().zip(&n.weights) {
            if !(w.is_finite() && w > 0.0 && q.is_finite()) {
                return None;
            }
            pw.push([q.x * w, q.y * w, q.z * w, w]);
        }
        let (lo, hi) = (n.knots[p], n.knots[count]);
        (hi > lo).then(|| Rational {
            degree: p,
            knots: n.knots.clone(),
            pw,
            lo,
            hi,
        })
    }

    /// The span `k` in `p..n` with `knots[k] <= t < knots[k + 1]`, the last
    /// non-empty one at the domain's end.
    pub(crate) fn span(&self, t: f64) -> usize {
        let (p, n) = (self.degree, self.pw.len());
        if t >= self.hi {
            let mut k = n - 1;
            while k > p && self.knots[k] >= self.knots[k + 1] {
                k -= 1;
            }
            return k;
        }
        if t <= self.lo {
            let mut k = p;
            while k + 1 < n && self.knots[k] >= self.knots[k + 1] {
                k += 1;
            }
            return k;
        }
        let (mut a, mut b) = (p, n);
        while b - a > 1 {
            let m = (a + b) / 2;
            if self.knots[m] <= t {
                a = m;
            } else {
                b = m;
            }
        }
        a
    }

    /// The homogeneous point at `t` evaluated on span `k`.
    pub(crate) fn eval_h_in(&self, k: usize, t: f64) -> [f64; 4] {
        let p = self.degree;
        let mut d = [[0.0; 4]; MAX_DEGREE + 1];
        for (j, slot) in d.iter_mut().enumerate().take(p + 1) {
            *slot = self.pw[j + k - p];
        }
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = j + k - p;
                let den = self.knots[i + p + 1 - r] - self.knots[i];
                let a = if den > 0.0 {
                    (t - self.knots[i]) / den
                } else {
                    0.0
                };
                for c in 0..4 {
                    d[j][c] = (1.0 - a) * d[j - 1][c] + a * d[j][c];
                }
            }
        }
        d[p]
    }

    pub(crate) fn eval(&self, t: f64) -> Point3 {
        let t = t.clamp(self.lo, self.hi);
        let h = self.eval_h_in(self.span(t), t);
        Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3])
    }

    /// The distinct knots strictly inside `(lo, hi)`.
    pub(crate) fn breakpoints(&self, lo: f64, hi: f64) -> Vec<f64> {
        let mut out: Vec<f64> = Vec::new();
        for &k in &self.knots {
            if k > lo && k < hi && out.last().is_none_or(|&l| k > l) {
                out.push(k);
            }
        }
        out
    }

    /// The control points of the spans `(lo, hi)` reaches into: with positive
    /// weights the curve over that range lies in their convex hull.
    pub(crate) fn hull(&self, lo: f64, hi: f64) -> Vec<Point3> {
        // At a knot, `span` gives the span after it: the range's end may ask
        // for one more than it needs, never one less.
        let (a, b) = (self.span(lo), self.span(hi));
        self.pw[a - self.degree..=b.max(a)]
            .iter()
            .map(|h| Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]))
            .collect()
    }

    /// The box of the control points of the span holding `t`: by the convex
    /// hull property (positive weights) it holds the curve over that span.
    pub(crate) fn span_box(&self, t: f64) -> (Point3, Point3) {
        let k = self.span(t);
        let mut lo = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for h in &self.pw[k - self.degree..=k] {
            let q = Point3::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]);
            lo = lo.min(&q);
            hi = hi.max(&q);
        }
        (lo, hi)
    }
}

/// The form an edge curve is read into.
#[derive(Clone, Debug)]
pub(crate) enum Form<'a> {
    /// `o + d·t`.
    Line { o: Point3, d: Vector3 },
    /// A circle, arc or ellipse.
    Trig(Trig),
    /// A polyline's vertices, `t = (i + local) / segments` on `[0, 1]`.
    Poly(&'a [Point3]),
    /// A NURBS curve.
    Spline(Rational),
    /// A swept branch, its position read without its derivatives' jets.
    Swept(&'a SweptBranch),
    /// A branch solved for on both surfaces, its position read alone.
    Solved(&'a SolvedBranch),
    /// A thread's edge: a helix, or a spiral on a plane or a cone.
    Spiral(&'a Spiral),
    /// Any other curve, through the kernel's trait.
    Sampled,
}

/// An edge curve in its form, with the kernel curve it was read from.
pub(crate) struct EdgeCurve<'a> {
    pub form: Form<'a>,
    pub src: &'a dyn Curve,
    failed: AtomicBool,
}

/// The conic `c + u cos θ + v sin θ`, `θ = w (t − t_ref)`, read from the kernel
/// curve's point and derivative at the start of its parameter range, checked
/// against three more of its points.
fn trig_from(curve: &dyn Curve, centre: Point3, w: f64) -> Result<Trig> {
    let bad = CsiError::DegenerateCurve("conic parametrisation");
    if !(w.is_finite() && w > 0.0) {
        return Err(bad);
    }
    let r = curve.parameter_range();
    let t_ref = r.start;
    let at = curve.evaluate(t_ref).map_err(|_| bad.clone())?;
    let trig = Trig {
        c: centre,
        u: at.position - centre,
        v: at.derivative1 * (1.0 / w),
        w,
        t_ref,
    };
    let scale = 1.0 + trig.u.magnitude() + trig.v.magnitude() + centre.magnitude();
    for f in [0.25, 0.5, 0.875] {
        let t = r.start + (r.end - r.start) * f;
        let q = curve.point_at(t).map_err(|_| bad.clone())?;
        if trig.at_angle(trig.angle(t)).distance(&q) > 1e-11 * scale {
            return Err(bad);
        }
    }
    Ok(trig)
}

/// An ellipse read from its axes, `θ = t`, checked against the kernel's own
/// points.
fn ellipse_trig(curve: &dyn Curve, e: &Ellipse) -> Result<Trig> {
    let bad = CsiError::DegenerateCurve("conic parametrisation");
    let trig = Trig {
        c: e.center,
        u: e.major_axis * e.major_length,
        v: e.minor_axis * e.minor_length,
        w: 1.0,
        t_ref: 0.0,
    };
    let r = curve.parameter_range();
    let scale = 1.0 + trig.u.magnitude() + trig.v.magnitude() + trig.c.magnitude();
    for f in [0.0, 0.25, 0.5, 0.875] {
        let t = r.start + (r.end - r.start) * f;
        let q = curve.point_at(t).map_err(|_| bad.clone())?;
        if !q.is_finite() || trig.at_angle(t).distance(&q) > 1e-11 * scale {
            return Err(bad);
        }
    }
    Ok(trig)
}

impl<'a> EdgeCurve<'a> {
    /// The curve read into its form.
    pub(crate) fn read(curve: &'a dyn Curve) -> Result<EdgeCurve<'a>> {
        let any = curve.as_any();
        let form = if let Some(l) = any.downcast_ref::<Line>() {
            let d = l.end - l.start;
            if !(l.start.is_finite() && d.is_finite()) || d.magnitude() <= 1e-300 {
                return Err(CsiError::DegenerateCurve("line of zero length"));
            }
            Form::Line { o: l.start, d }
        } else if let Some(a) = any.downcast_ref::<Arc>() {
            Form::Trig(trig_from(curve, a.center, a.sweep_angle.abs())?)
        } else if let Some(c) = any.downcast_ref::<Circle>() {
            Form::Trig(trig_from(curve, c.center(), TAU)?)
        } else if let Some(e) = any.downcast_ref::<Ellipse>() {
            Form::Trig(ellipse_trig(curve, e)?)
        } else if let Some(p) = any.downcast_ref::<Polyline>() {
            if p.vertices.len() < 2 || p.vertices.iter().any(|v| !v.is_finite()) {
                return Err(CsiError::DegenerateCurve("polyline"));
            }
            Form::Poly(&p.vertices)
        } else if let Some(n) = any.downcast_ref::<NurbsCurve>() {
            match Rational::read(n) {
                Some(r) => Form::Spline(r),
                None => Form::Sampled,
            }
        } else if let Some(b) = any.downcast_ref::<SweptBranch>() {
            Form::Swept(b)
        } else if let Some(b) = any.downcast_ref::<SolvedBranch>() {
            Form::Solved(b)
        } else if let Some(s) = any.downcast_ref::<Spiral>() {
            Form::Spiral(s)
        } else {
            Form::Sampled
        };
        Ok(EdgeCurve {
            form,
            src: curve,
            failed: AtomicBool::new(false),
        })
    }

    /// Whether an evaluation through the kernel's trait failed or gave a
    /// non-finite point since the curve was read.
    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    fn flag(&self, p: Point3) -> Point3 {
        if !p.is_finite() {
            self.failed.store(true, Ordering::Relaxed);
        }
        p
    }

    /// The point at `t`.
    pub(crate) fn eval(&self, t: f64) -> Point3 {
        match &self.form {
            Form::Line { o, d } => *o + *d * t,
            Form::Trig(g) => g.at_angle(g.angle(t)),
            Form::Poly(pts) => {
                let (i, local) = poly_locate(pts.len() - 1, t);
                pts[i] + (pts[i + 1] - pts[i]) * local
            }
            Form::Spline(r) => self.flag(r.eval(t)),
            Form::Swept(b) => self.flag(b.position(t)),
            Form::Solved(b) => self.flag(b.position(t)),
            Form::Spiral(s) => s.at(t),
            Form::Sampled => match self.src.point_at(t) {
                Ok(p) => self.flag(p),
                Err(_) => {
                    self.failed.store(true, Ordering::Relaxed);
                    Point3::new(f64::NAN, f64::NAN, f64::NAN)
                }
            },
        }
    }

    /// The first derivative at `t`.
    pub(crate) fn d1(&self, t: f64) -> Vector3 {
        match &self.form {
            Form::Line { d, .. } => *d,
            Form::Trig(g) => {
                let (s, c) = g.angle(t).sin_cos();
                (g.v * c - g.u * s) * g.w
            }
            Form::Spiral(s) => s.derivative(t, 1),
            Form::Poly(pts) => {
                let n = pts.len() - 1;
                let (i, _) = poly_locate(n, t);
                (pts[i + 1] - pts[i]) * n as f64
            }
            Form::Spline(_) | Form::Swept(_) | Form::Solved(_) | Form::Sampled => {
                match self.src.evaluate(t) {
                    Ok(e) => self.flag(e.derivative1),
                    Err(_) => {
                        self.failed.store(true, Ordering::Relaxed);
                        Vector3::new(f64::NAN, f64::NAN, f64::NAN)
                    }
                }
            }
        }
    }

    /// The second derivative at `t`: exact for a line, a polyline's segment
    /// and a conic; the kernel's own where it gives one; otherwise the
    /// central difference of [`EdgeCurve::d1`] over a millionth of the
    /// curve's range (it serves only to tell which way a curve bends as it
    /// leaves a pole).
    pub(crate) fn d2(&self, t: f64) -> Vector3 {
        match &self.form {
            Form::Line { .. } | Form::Poly(_) => Vector3::ZERO,
            Form::Trig(g) => {
                let (s, c) = g.angle(t).sin_cos();
                (g.u * c + g.v * s) * (-g.w * g.w)
            }
            Form::Spiral(s) => s.derivative(t, 2),
            Form::Spline(_) | Form::Swept(_) | Form::Solved(_) | Form::Sampled => {
                if let Ok(Some(d2)) = self.src.evaluate(t).map(|e| e.derivative2) {
                    if d2.is_finite() {
                        return d2;
                    }
                }
                let r = self.src.parameter_range();
                let h = 1e-6 * (r.end - r.start).abs().max(1e-12);
                let (a, b) = ((t - h).max(r.start), (t + h).min(r.end));
                if b <= a {
                    return Vector3::ZERO;
                }
                (self.d1(b) - self.d1(a)) * (1.0 / (b - a))
            }
        }
    }

    /// The parameters inside `(lo, hi)` where the curve is not smooth or a
    /// polynomial piece ends: a NURBS curve's knots, a polyline's vertices,
    /// a conic's and a spiral's quarter turns, a solved branch's stations.
    pub(crate) fn breakpoints(&self, lo: f64, hi: f64) -> Vec<f64> {
        match &self.form {
            Form::Line { .. } | Form::Swept(_) | Form::Sampled => Vec::new(),
            Form::Trig(g) => {
                let (a, b) = (g.angle(lo), g.angle(hi));
                let mut k = (a / FRAC_PI_2).floor() + 1.0;
                let mut out = Vec::new();
                while k * FRAC_PI_2 < b && out.len() < 64 {
                    out.push(g.param(k * FRAC_PI_2));
                    k += 1.0;
                }
                out
            }
            Form::Poly(pts) => {
                let n = pts.len() - 1;
                (1..n)
                    .map(|i| i as f64 / n as f64)
                    .filter(|&t| t > lo && t < hi)
                    .collect()
            }
            Form::Spline(r) => r.breakpoints(lo, hi),
            Form::Solved(b) => b.stations_within(lo, hi),
            Form::Spiral(_) => {
                let n = ((hi - lo) / FRAC_PI_2).ceil().max(1.0) as usize;
                (1..n)
                    .map(|i| lo + (hi - lo) * i as f64 / n as f64)
                    .collect()
            }
        }
    }

    /// The polynomial pieces over `(lo, hi)`, a NURBS curve's spans (those
    /// `keep` takes) or a conic's two half turns (whatever the range: the
    /// caller keeps the angles in its range); `None` for any other form.
    pub(crate) fn pieces(
        &self,
        lo: f64,
        hi: f64,
        keep: &mut dyn FnMut(f64, f64) -> bool,
    ) -> Option<Vec<Piece>> {
        match &self.form {
            Form::Trig(g) => Some(trig_pieces(g)),
            Form::Spline(r) => {
                let mut cuts = vec![lo];
                cuts.extend(r.breakpoints(lo, hi));
                cuts.push(hi);
                let mut out = Vec::with_capacity(cuts.len() - 1);
                for w in cuts.windows(2) {
                    let (a, b) = (w[0], w[1]);
                    if b <= a || !keep(a, b) {
                        continue;
                    }
                    out.push(spline_piece(r, a, b)?);
                }
                Some(out)
            }
            _ => None,
        }
    }
}

/// A polyline of `n` segments at `t`: the segment and the parameter along it.
pub(crate) fn poly_locate(n: usize, t: f64) -> (usize, f64) {
    let scaled = t.clamp(0.0, 1.0) * n as f64;
    let i = (scaled.floor() as usize).min(n - 1);
    (i, scaled - i as f64)
}

/// How a piece's variable `s` in `[0, 1]` maps to the curve's natural
/// parameter: the kernel parameter for a spline span, the conic's angle `θ`
/// for a half turn.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PieceMap {
    /// `t = a + (b − a)·s`.
    Lin { a: f64, b: f64 },
    /// `θ = middle + 2·atan(2s − 1)`.
    Half { middle: f64 },
}

impl PieceMap {
    pub(crate) fn natural(&self, s: f64) -> f64 {
        match *self {
            PieceMap::Lin { a, b } => a + (b - a) * s,
            PieceMap::Half { middle } => middle + 2.0 * (2.0 * s - 1.0).atan(),
        }
    }
}

/// A stretch of a curve over which its point times a positive scale is a
/// polynomial in `s ∈ [0, 1]`: the homogeneous coordinates `(x·w, y·w, z·w,
/// w)` as polynomials, lowest power first.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub h: [Vec<f64>; 4],
    pub map: PieceMap,
}

/// A conic's two half turns, each a quadratic over `1 + τ²` in the tangent
/// `τ = 2s − 1` of the half angle from its middle.
fn trig_pieces(g: &Trig) -> Vec<Piece> {
    // In s: 1 − τ² = 4s − 4s², 2τ = 4s − 2, 1 + τ² = 2 − 4s + 4s².
    let one_minus = [0.0, 4.0, -4.0];
    let two_tau = [-2.0, 4.0, 0.0];
    let w = [2.0, -4.0, 4.0];
    [FRAC_PI_2, 3.0 * FRAC_PI_2]
        .into_iter()
        .map(|m| {
            let (sm, cm) = (m.sin(), m.cos());
            // cos θ (1 + τ²) and sin θ (1 + τ²).
            let cos_h: Vec<f64> = (0..3)
                .map(|k| cm * one_minus[k] - sm * two_tau[k])
                .collect();
            let sin_h: Vec<f64> = (0..3)
                .map(|k| sm * one_minus[k] + cm * two_tau[k])
                .collect();
            let coord = |c: f64, u: f64, v: f64| -> Vec<f64> {
                (0..3)
                    .map(|k| c * w[k] + u * cos_h[k] + v * sin_h[k])
                    .collect()
            };
            Piece {
                h: [
                    coord(g.c.x, g.u.x, g.v.x),
                    coord(g.c.y, g.u.y, g.v.y),
                    coord(g.c.z, g.u.z, g.v.z),
                    w.to_vec(),
                ],
                map: PieceMap::Half { middle: m },
            }
        })
        .collect()
}

/// A NURBS span `[a, b]` (inside one knot span) as homogeneous polynomials of
/// its degree, interpolated at Chebyshev–Lobatto points of the span.
fn spline_piece(r: &Rational, a: f64, b: f64) -> Option<Piece> {
    let p = r.degree;
    let k = r.span(0.5 * (a + b));
    let nodes: Vec<f64> = (0..=p)
        .map(|j| 0.5 - 0.5 * (PI * j as f64 / p as f64).cos())
        .collect();
    let values: Vec<[f64; 4]> = nodes
        .iter()
        .map(|&s| r.eval_h_in(k, a + (b - a) * s))
        .collect();
    let mut h: [Vec<f64>; 4] = Default::default();
    for (c, slot) in h.iter_mut().enumerate() {
        let col: Vec<f64> = values.iter().map(|v| v[c]).collect();
        *slot = fitted_at(&nodes, &col)?;
    }
    Some(Piece {
        h,
        map: PieceMap::Lin { a, b },
    })
}

// ------------------------------------------------------------ polynomials

/// The value of `c[0] + c[1]·t + …` at `t`.
pub(crate) fn poly(c: &[f64], t: f64) -> f64 {
    c.iter().rev().fold(0.0, |acc, &k| acc * t + k)
}

/// The derivative's coefficients.
pub(crate) fn derivative(c: &[f64]) -> Vec<f64> {
    c.iter()
        .enumerate()
        .skip(1)
        .map(|(i, &k)| k * i as f64)
        .collect()
}

pub(crate) fn padd(a: &[f64], b: &[f64]) -> Vec<f64> {
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0))
        .collect()
}

pub(crate) fn pscale(a: &[f64], k: f64) -> Vec<f64> {
    a.iter().map(|x| x * k).collect()
}

pub(crate) fn pmul(a: &[f64], b: &[f64]) -> Vec<f64> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    out
}

/// The polynomial's stationary points inside (lo, hi), in order: each is the
/// one root of its derivative on a stretch where the derivative is monotone,
/// found from the next derivative's stationary points in turn, so a double
/// root is found as a stationary point, not missed between samples.
pub(crate) fn stationary_points(c: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let d = derivative(c);
    if d.len() < 2 {
        return Vec::new();
    }
    let mut knots = vec![lo];
    knots.extend(stationary_points(&d, lo, hi));
    knots.push(hi);
    let mut out = Vec::new();
    for w in knots.windows(2) {
        let (a, b) = (poly(&d, w[0]), poly(&d, w[1]));
        if a == 0.0 && w[0] > lo {
            out.push(w[0]);
        } else if a != 0.0 && b != 0.0 && (a < 0.0) != (b < 0.0) {
            out.push(bisect(&mut |t| poly(&d, t), w[0], w[1]));
        }
    }
    out
}

/// The coefficients of the polynomial of degree `n − 1` through `n` values at
/// `nodes`; `None` where the system is singular.
pub(crate) fn fitted_at(nodes: &[f64], values: &[f64]) -> Option<Vec<f64>> {
    let n = values.len();
    if nodes.len() != n || n == 0 {
        return None;
    }
    let mut m: Vec<Vec<f64>> = (0..n)
        .map(|j| {
            let s = nodes[j];
            let mut row: Vec<f64> = (0..n).map(|k| s.powi(k as i32)).collect();
            row.push(values[j]);
            row
        })
        .collect();
    for col in 0..n {
        let pivot = (col..n).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))?;
        if m[pivot][col].abs() < 1e-300 {
            return None;
        }
        m.swap(col, pivot);
        let by = m[col].clone();
        for (row, values) in m.iter_mut().enumerate() {
            if row != col {
                let f = values[col] / by[col];
                for (x, p) in values.iter_mut().zip(&by).skip(col) {
                    *x -= f * p;
                }
            }
        }
    }
    Some((0..n).map(|i| m[i][n] / m[i][i]).collect())
}

/// The surface's implicit form along a piece, a polynomial in `s` whose sign
/// is the signed distance's away from the surface (a cone's is both nappes'),
/// and its order in the point: the plane's 1, the quadrics' 2, the torus's 4.
pub(crate) fn implicit_along(s: &AnalyticSurface, piece: &Piece) -> Vec<f64> {
    let f = s.frame();
    let [x, y, z, w] = &piece.h;
    // The homogeneous point relative to the frame's origin, in its axes.
    let rel = [
        padd(x, &pscale(w, -f.origin.x)),
        padd(y, &pscale(w, -f.origin.y)),
        padd(z, &pscale(w, -f.origin.z)),
    ];
    let along = |a: Vector3| {
        padd(
            &padd(&pscale(&rel[0], a.x), &pscale(&rel[1], a.y)),
            &pscale(&rel[2], a.z),
        )
    };
    let (lx, ly, lz) = (along(f.x), along(f.y), along(f.z));
    let sq = |p: &[f64]| pmul(p, p);
    let rho2 = padd(&sq(&lx), &sq(&ly));
    let w2 = sq(w);
    match *s {
        AnalyticSurface::Plane { .. } => lz,
        AnalyticSurface::Sphere { radius, .. } => {
            padd(&padd(&rho2, &sq(&lz)), &pscale(&w2, -radius * radius))
        }
        AnalyticSurface::Cylinder { radius, .. } => padd(&rho2, &pscale(&w2, -radius * radius)),
        AnalyticSurface::Cone { half_angle, .. } => {
            let k = half_angle.tan();
            padd(&rho2, &pscale(&sq(&lz), -k * k))
        }
        AnalyticSurface::Torus { major, minor, .. } => {
            let r2 = padd(
                &padd(&rho2, &sq(&lz)),
                &pscale(&w2, major * major - minor * minor),
            );
            padd(&sq(&r2), &pscale(&pmul(&rho2, &w2), -4.0 * major * major))
        }
        AnalyticSurface::Revolved { frame, meridian } => match (meridian.squared(), meridian) {
            (Some(q), _) => {
                let by_height = padd(&pscale(&pmul(&lz, w), q.c1), &pscale(&sq(&lz), q.c2));
                padd(&rho2, &pscale(&padd(&pscale(&w2, q.c0), &by_height), -1.0))
            }
            // The torus's own quartic, of which this is one sheet.
            (None, Meridian::Spindle { major, minor }) => implicit_along(
                &AnalyticSurface::Torus {
                    frame,
                    major: major.abs(),
                    minor,
                },
                piece,
            ),
            // Every other meridian is a quadric's.
            (None, _) => rho2,
        },
        // It has none: the angle about its axis is in its equation. A curve
        // meets it through `screw::curve` instead.
        AnalyticSurface::Helicoid { .. } => rho2,
    }
}
