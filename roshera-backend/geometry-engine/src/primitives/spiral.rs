//! A curve that goes round an axis at a steady rate while its distance from
//! the axis and its height change steadily: a helix where the distance does
//! not change, a flat (Archimedean) spiral where the height does not, a spiral
//! on a cone where both do.
//!
//! These are the edges of a screw thread. A straight-sided profile turned and
//! raised about an axis meets a plane square to the axis, a cylinder or a cone
//! about it, and another such surface of the same rise, in curves of this one
//! family and no other, so none of them is ever fitted.

use super::curve::{Continuity, Curve, CurveIntersection, CurvePoint, NurbsCurve, ParameterRange};
use super::surface::Plane;
use crate::math::{MathError, MathResult, Matrix4, Point3, Tolerance, Vector3};
use crate::operations::boolean_general::swept::similarity_scale;
use std::f64::consts::{FRAC_PI_2, TAU};

/// How far the spline form ([`Curve::to_nurbs`]) may lie off the spiral, mm.
pub const SPLINE_ERROR: f64 = 1e-8;

/// `o + (r0 + r1·t)·e(t) + (z0 + z1·t)·z`, `e(t) = cos t·x + sin t·y`. The
/// parameter is the angle about the axis, over any number of turns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spiral {
    /// A point of the axis.
    pub origin: Point3,
    /// The direction the angle is measured from, square to the axis.
    pub x: Vector3,
    /// The axis.
    pub z: Vector3,
    /// The distance from the axis at angle 0, and what each radian adds.
    pub r0: f64,
    pub r1: f64,
    /// The height at angle 0, and what each radian adds.
    pub z0: f64,
    pub z1: f64,
    pub range: ParameterRange,
}

impl Spiral {
    /// A spiral over the angles `range`; an error where the frame is not two
    /// unit directions square to each other, the range is empty, or the curve
    /// meets its axis within it.
    pub fn new(
        origin: Point3,
        (x, z): (Vector3, Vector3),
        (r0, r1): (f64, f64),
        (z0, z1): (f64, f64),
        range: (f64, f64),
    ) -> MathResult<Self> {
        let bad = |what: &str| Err(MathError::InvalidParameter(format!("spiral: {what}")));
        if ![r0, r1, z0, z1, range.0, range.1]
            .iter()
            .all(|v| v.is_finite())
            || !origin.is_finite()
        {
            return bad("a value is not finite");
        }
        let unit = |v: Vector3| (v.magnitude() - 1.0).abs() < 1e-9;
        if !(unit(x) && unit(z) && x.dot(&z).abs() < 1e-9) {
            return bad("the frame is not two unit directions square to each other");
        }
        if !(range.1 > range.0) {
            return bad("the range of angles is empty");
        }
        if !((r0 + r1 * range.0).min(r0 + r1 * range.1) > 0.0) {
            return bad("the curve meets its axis");
        }
        Ok(Self {
            origin,
            x,
            z,
            r0,
            r1,
            z0,
            z1,
            range: ParameterRange::new(range.0, range.1),
        })
    }

    #[inline]
    pub fn y(&self) -> Vector3 {
        self.z.cross(&self.x)
    }

    /// The distance from the axis at `t`.
    #[inline]
    pub fn radius(&self, t: f64) -> f64 {
        self.r0 + self.r1 * t
    }

    /// The height over the origin at `t`.
    #[inline]
    pub fn height(&self, t: f64) -> f64 {
        self.z0 + self.z1 * t
    }

    #[inline]
    pub fn at(&self, t: f64) -> Point3 {
        let (s, c) = t.sin_cos();
        self.origin + (self.x * c + self.y() * s) * self.radius(t) + self.z * self.height(t)
    }

    /// The derivatives of order `n` = 1, 2, ... : by Leibniz's rule
    /// `(r e)⁽ⁿ⁾ = r e⁽ⁿ⁾ + n r1 e⁽ⁿ⁻¹⁾`, and `e` turned a quarter for each.
    pub fn derivative(&self, t: f64, n: usize) -> Vector3 {
        let turned = |k: usize| {
            let (s, c) = t.sin_cos();
            let (x, y) = (self.x, self.y());
            match k % 4 {
                0 => x * c + y * s,
                1 => y * c - x * s,
                2 => -(x * c + y * s),
                _ => x * s - y * c,
            }
        };
        if n == 0 {
            return self.at(t) - self.origin;
        }
        let lift = if n == 1 {
            self.z * self.z1
        } else {
            Vector3::ZERO
        };
        turned(n) * self.radius(t) + turned(n - 1) * (self.r1 * n as f64) + lift
    }

    /// The same curve over other angles.
    pub fn over(&self, t0: f64, t1: f64) -> MathResult<Self> {
        Self::new(
            self.origin,
            (self.x, self.z),
            (self.r0, self.r1),
            (self.z0, self.z1),
            (t0, t1),
        )
    }

    /// The largest the `n`-th derivative (`n ≥ 2`) gets over the range.
    pub(crate) fn largest_derivative(&self, n: usize) -> f64 {
        let r = self
            .radius(self.range.start)
            .max(self.radius(self.range.end));
        r.hypot(self.r1 * n as f64)
    }

    /// `q` as its distance from the axis, its angle about it, and its height.
    pub(crate) fn about(&self, q: Point3) -> (f64, f64, f64) {
        let w = q - self.origin;
        let (lx, ly) = (w.dot(&self.x), w.dot(&self.y()));
        (lx.hypot(ly), ly.atan2(lx), w.dot(&self.z))
    }

    /// The angle, within the range, of the point nearest `q`.
    ///
    /// The square of the distance is `(r − ρ)² + (h − ζ)² + 2rρ(1 − cos(t − φ))`.
    /// The first two terms are a parabola in `t` that nothing of the curve
    /// comes nearer than, so the turns are taken outwards from its lowest
    /// point only while it is below the best found.
    pub fn nearest(&self, q: Point3) -> f64 {
        const STEP: f64 = TAU / 16.0;
        let (rho, phi, zeta) = self.about(q);
        let (lo, hi) = (self.range.start, self.range.end);
        let floor = |t: f64| {
            let (dr, dz) = (self.radius(t) - rho, self.height(t) - zeta);
            dr * dr + dz * dz
        };
        let square = |t: f64| {
            let half = (0.5 * (t - phi)).sin();
            floor(t) + 4.0 * self.radius(t) * rho * half * half
        };
        let slope2 = self.r1 * self.r1 + self.z1 * self.z1;
        let start = if slope2 > 0.0 {
            -((self.r0 - rho) * self.r1 + (self.z0 - zeta) * self.z1) / slope2
        } else {
            phi
        }
        .clamp(lo, hi);
        // A minimum within a step of `t`: Newton's on half the derivative,
        // held inside the step.
        let refine = |t: f64| {
            let (a, b) = ((t - STEP).max(lo), (t + STEP).min(hi));
            let mut t = t;
            for _ in 0..32 {
                let (s, c) = (t - phi).sin_cos();
                let r = self.radius(t);
                let g = self.r1 * (r - rho * c) + rho * r * s + self.z1 * (self.height(t) - zeta);
                let dg = slope2 + 2.0 * self.r1 * rho * s + rho * r * c;
                let next = if dg > 0.0 {
                    (t - g / dg).clamp(a, b)
                } else {
                    (t - g.signum() * 0.25 * STEP).clamp(a, b)
                };
                let done = (next - t).abs() <= 2.0 * f64::EPSILON * (1.0 + t.abs());
                t = next;
                if done {
                    break;
                }
            }
            t
        };
        let mut best = (square(start), start);
        let mut offer = |t: f64| {
            let d = square(t);
            if d < best.0 {
                best = (d, t);
            }
            best.0
        };
        // The angle straight below `q` nearest the start, first: with it known
        // few turns are left to look at.
        let straight = phi + TAU * ((start - phi) / TAU).round();
        let mut least = offer(refine(straight.clamp(lo, hi)));
        for way in [1.0, -1.0] {
            let mut t = start;
            loop {
                let (p, n) = (t - way * STEP, t + way * STEP);
                let (here, there) = (t.clamp(lo, hi), n.clamp(lo, hi));
                if square(here) <= square(p.clamp(lo, hi)) && square(here) <= square(there) {
                    least = offer(refine(here));
                }
                least = least.min(offer(here));
                if here == there || floor(here) > least {
                    break;
                }
                t = n;
            }
        }
        best.1
    }

    /// The length from `a` to `b`: the speed is `√(r² + k²)`, `k² = r1² + z1²`.
    pub(crate) fn length(&self, a: f64, b: f64) -> f64 {
        let k2 = self.r1 * self.r1 + self.z1 * self.z1;
        let speed = |t: f64| (self.radius(t) * self.radius(t) + k2).sqrt();
        // Where the radius hardly changes the closed form subtracts nearly
        // equal lengths; Simpson's rule on that nearly constant speed does not.
        let change = self.r1 * (b - a);
        if change.abs() <= 1e-3 * self.radius(a).abs() {
            return ((speed(a) + 4.0 * speed(0.5 * (a + b)) + speed(b)) / 6.0 * (b - a)).abs();
        }
        let k = k2.sqrt();
        let whole = |t: f64| {
            let r = self.radius(t);
            0.5 * (r * speed(t) + k2 * (r / k).asinh())
        };
        ((whole(b) - whole(a)) / self.r1).abs()
    }

    /// The equal steps of [`Self::spline`] that keep it within
    /// [`SPLINE_ERROR`] of the spiral.
    pub fn spline_steps(&self) -> usize {
        let step = (46080.0 * SPLINE_ERROR / self.largest_derivative(6)).powf(1.0 / 6.0);
        (self.range.span() / step).ceil().max(1.0) as usize
    }

    /// A quintic spline of `n` equal steps with the spiral's own parameters,
    /// its points and first two derivatives at each knot the spiral's: off it
    /// by at most `M h⁶ / 46080` over a step `h`, `M` the largest sixth
    /// derivative.
    pub fn spline(&self, n: usize) -> NurbsCurve {
        let n = n.max(1);
        let (lo, hi) = (self.range.start, self.range.end);
        let h = (hi - lo) / n as f64;
        let knot = |i: usize| if i == n { hi } else { lo + h * i as f64 };
        // The blossom of the quintic that agrees with the spiral at a knot to
        // two derivatives, at the knot three times and at `x` and `y` over.
        let mut points = Vec::with_capacity(3 * n + 3);
        let mut knots = vec![lo; 6];
        for i in 0..=n {
            let t = if i == n { hi } else { lo + h * i as f64 };
            let (p, d1, d2) = (self.at(t), self.derivative(t, 1), self.derivative(t, 2));
            let at = |x: f64, y: f64| p + d1 * (0.2 * h * (x + y)) + d2 * (0.05 * h * h * x * y);
            let own: [(f64, f64); 3] = if i == 0 {
                [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]
            } else if i == n {
                [(-1.0, -1.0), (-1.0, 0.0), (0.0, 0.0)]
            } else {
                knots.extend([t; 3]);
                [(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
            };
            points.extend(own.map(|(x, y)| at(x, y)));
        }
        knots.extend([hi; 6]);
        NurbsCurve {
            degree: 5,
            weights: vec![1.0; points.len()],
            control_points: points,
            knots,
            range: self.range,
        }
    }
}

/// How many times round its axis a thread's edge goes over `t0..t1`, a part turn
/// counted as one; 1 for every other curve. Samples are given to a turn, not to
/// an edge: spread over eight turns they draw a zigzag.
pub(crate) fn turns_in(curve: &dyn Curve, t0: f64, t1: f64) -> usize {
    if !curve.as_any().is::<Spiral>() {
        return 1;
    }
    (((t1 - t0).abs() / std::f64::consts::TAU).ceil() as usize).max(1)
}

impl Curve for Spiral {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        Ok(CurvePoint {
            position: self.at(t),
            derivative1: self.derivative(t, 1),
            derivative2: Some(self.derivative(t, 2)),
            derivative3: Some(self.derivative(t, 3)),
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let mut out = vec![self.at(t)];
        out.extend((1..=order).map(|n| self.derivative(t, n)));
        Ok(out)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_planar(&self, tolerance: Tolerance) -> bool {
        self.z1.abs() * self.range.span() <= tolerance.distance()
    }

    fn get_plane(&self, tolerance: Tolerance) -> Option<Plane> {
        if !self.is_planar(tolerance) {
            return None;
        }
        let mid = 0.5 * (self.range.start + self.range.end);
        Plane::new(self.origin + self.z * self.height(mid), self.z, self.x).ok()
    }

    /// The angle taken the other way over the same range: the frame turned
    /// over about a line square to the axis.
    fn reversed(&self) -> Box<dyn Curve> {
        let ends = self.range.start + self.range.end;
        let (s, c) = ends.sin_cos();
        Box::new(Spiral {
            origin: self.origin,
            x: self.x * c + self.y() * s,
            z: -self.z,
            r0: self.r0 + self.r1 * ends,
            r1: -self.r1,
            z0: -(self.z0 + self.z1 * ends),
            z1: self.z1,
            range: self.range,
        })
    }

    /// Exact under a similarity, a mirror's too; under any other map the image
    /// is no spiral, and is the image of the spline form.
    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        let Some(k) = similarity_scale(matrix) else {
            return self.to_nurbs().transform(matrix);
        };
        let image = |v: Vector3| matrix.transform_vector(&v) * (1.0 / k);
        let (x, y) = (image(self.x), image(self.y()));
        let z = x.cross(&y);
        // A mirror turns the axis's image over: the same heights run down it.
        let up = k * z.dot(&image(self.z)).signum();
        Box::new(Spiral {
            origin: matrix.transform_point(&self.origin),
            x,
            z,
            r0: self.r0 * k,
            r1: self.r1 * k,
            z0: self.z0 * up,
            z1: self.z1 * up,
            range: self.range,
        })
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        Ok(self.length(t1, t2))
    }

    fn parameter_at_length(&self, length: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let (lo, hi) = (self.range.start, self.range.end);
        let total = self.length(lo, hi);
        if !(length > 0.0) {
            return Ok(lo);
        }
        if length >= total {
            return Ok(hi);
        }
        let (mut a, mut b) = (lo, hi);
        let mut t = lo + (hi - lo) * length / total;
        for _ in 0..64 {
            let over = self.length(lo, t) - length;
            if over > 0.0 {
                b = t;
            } else {
                a = t;
            }
            let next = t - over / self.derivative(t, 1).magnitude();
            let next = if next > a && next < b {
                next
            } else {
                0.5 * (a + b)
            };
            let done = (next - t).abs() <= 4.0 * f64::EPSILON * (1.0 + t.abs());
            t = next;
            if done {
                break;
            }
        }
        Ok(t)
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let t = self.nearest(*point);
        Ok((t, self.at(t)))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        // It passes no point twice: at one angle its distance from the axis or
        // its height differs from turn to turn.
        let t = self.nearest(*point);
        if self.at(t).distance(point) <= tolerance.distance() {
            vec![t]
        } else {
            Vec::new()
        }
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        Ok((
            self.subcurve(self.range.start, t)?,
            self.subcurve(t, self.range.end)?,
        ))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        Ok(Box::new(self.over(t1, t2)?))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        let r = other.parameter_range();
        let (mine, theirs) = if at_end {
            (self.range.end, r.start)
        } else {
            (self.range.start, r.end)
        };
        let Ok(o) = other.evaluate(theirs) else {
            return Continuity::G0;
        };
        if self.at(mine).distance(&o.position) > tolerance.distance() {
            return Continuity::G0;
        }
        match (self.derivative(mine, 1).normalize(), o.tangent()) {
            (Ok(a), Ok(b)) if a.dot(&b).clamp(-1.0, 1.0).acos() < tolerance.angle() => {
                Continuity::G1
            }
            _ => Continuity::G0,
        }
    }

    /// [`Self::spline`] in as many steps as keep it within [`SPLINE_ERROR`].
    fn to_nurbs(&self) -> NurbsCurve {
        self.spline(self.spline_steps())
    }

    fn type_name(&self) -> &'static str {
        "Spiral"
    }

    /// Every quarter turn: a rule or a sampling that takes the curve between
    /// two of these for one smooth arc is right to.
    fn breakpoints(&self) -> Vec<f64> {
        let (lo, hi) = (self.range.start, self.range.end);
        let n = ((hi - lo) / FRAC_PI_2).ceil().max(1.0) as usize;
        (1..n)
            .map(|i| lo + (hi - lo) * i as f64 / n as f64)
            .collect()
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        // Between two samples `h` apart the curve is within `M h² / 8` of
        // their chord.
        let (lo, hi) = (self.range.start, self.range.end);
        let n = ((hi - lo) / (TAU / 64.0)).ceil().max(1.0) as usize;
        let h = (hi - lo) / n as f64;
        let first = self.at(lo);
        let (mut a, mut b) = (first, first);
        for i in 1..=n {
            let p = self.at(lo + h * i as f64);
            a = a.min(&p);
            b = b.max(&p);
        }
        let pad = Vector3::new(1.0, 1.0, 1.0) * (self.largest_derivative(2) * h * h / 8.0);
        (a - pad, b + pad)
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(&self, plane: &Plane, tolerance: Tolerance) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, _tolerance: Tolerance) -> Vec<(f64, Point3)> {
        let t = self.nearest(*point);
        vec![(t, self.at(t))]
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(*self)
    }
}
