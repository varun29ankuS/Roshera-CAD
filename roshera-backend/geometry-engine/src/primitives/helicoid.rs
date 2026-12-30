//! The surface a straight line sweeps as it turns about an axis and rises
//! along it at a steady rate: the flank of a screw thread.
//!
//! `P(u, v) = o + v·e(u) + (slope·v + rise·u)·z`, `e(u) = cos u·x + sin u·y`:
//! `u` is the angle about the axis and `v > 0` the distance from it. `u` runs
//! on from turn to turn and never comes back to where it was, so there is no
//! period and no seam: a point ON the surface has one pair of parameters, read
//! in closed form ([`HelicoidForm::invert`]). A line square to the axis has
//! `slope = 0`; a line along the axis sweeps a cylinder, not this.

use super::surface::{
    dispatch_via_math_ssi, principal_curvatures, RuledSurface, Surface, SurfaceIntersectionResult,
    SurfacePoint, SurfaceType,
};
use crate::math::{MathError, MathResult, Matrix4, Point3, Tolerance, Vector3};
use crate::operations::boolean_general::swept::similarity_scale;
use crate::primitives::curve::{Curve, NurbsCurve};
use crate::primitives::spiral::Spiral;
use std::any::Any;
use std::f64::consts::TAU;

/// A helicoid without bounds: its frame, its slope and its rise per radian.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HelicoidForm {
    /// The point of the axis the line through `u = 0` would meet.
    pub origin: Point3,
    pub x: Vector3,
    pub z: Vector3,
    /// The height gained for each unit away from the axis.
    pub slope: f64,
    /// The height gained for each radian about it: positive on a right-handed
    /// thread, negative on a left-handed one, never zero.
    pub rise: f64,
}

impl HelicoidForm {
    pub fn new(
        origin: Point3,
        (x, z): (Vector3, Vector3),
        slope: f64,
        rise: f64,
    ) -> MathResult<Self> {
        let unit = |v: Vector3| (v.magnitude() - 1.0).abs() < 1e-9;
        if !(origin.is_finite() && unit(x) && unit(z) && x.dot(&z).abs() < 1e-9) {
            return Err(MathError::InvalidParameter(
                "helicoid: the frame is not two unit directions square to each other".into(),
            ));
        }
        if !(slope.is_finite() && rise.is_finite() && rise != 0.0) {
            return Err(MathError::InvalidParameter(
                "helicoid: the slope and the rise must be finite, and the rise not zero".into(),
            ));
        }
        Ok(Self {
            origin,
            x,
            z,
            slope,
            rise,
        })
    }

    #[inline]
    pub fn y(&self) -> Vector3 {
        self.z.cross(&self.x)
    }

    /// Out from the axis at `u`, and on round it.
    #[inline]
    fn level(&self, u: f64) -> (Vector3, Vector3) {
        let (s, c) = u.sin_cos();
        let (x, y) = (self.x, self.y());
        (x * c + y * s, y * c - x * s)
    }

    #[inline]
    pub fn height(&self, u: f64, v: f64) -> f64 {
        self.slope * v + self.rise * u
    }

    #[inline]
    pub fn point(&self, u: f64, v: f64) -> Point3 {
        self.origin + self.level(u).0 * v + self.z * self.height(u, v)
    }

    /// The point and its first derivatives.
    #[inline]
    pub fn partials(&self, u: f64, v: f64) -> (Point3, Vector3, Vector3) {
        let (e, turn) = self.level(u);
        (
            self.origin + e * v + self.z * self.height(u, v),
            turn * v + self.z * self.rise,
            e + self.z * self.slope,
        )
    }

    /// The second derivatives, by `uu`, `uv` and `vv`.
    pub fn seconds(&self, u: f64, v: f64) -> [Vector3; 3] {
        let (e, turn) = self.level(u);
        [e * -v, turn, Vector3::ZERO]
    }

    /// The unit normal, along `∂u × ∂v = slope·v·e + rise·e′ − v·z`. It is
    /// nowhere zero.
    pub fn normal(&self, u: f64, v: f64) -> Vector3 {
        let (e, turn) = self.level(u);
        let n = e * (self.slope * v) + turn * self.rise - self.z * v;
        n * (1.0 / n.magnitude())
    }

    /// `q` as its distance from the axis, its angle about it, and its height.
    pub fn about(&self, q: Point3) -> (f64, f64, f64) {
        let w = q - self.origin;
        let (lx, ly) = (w.dot(&self.x), w.dot(&self.y()));
        (lx.hypot(ly), ly.atan2(lx), w.dot(&self.z))
    }

    /// The parameters of a point of the surface. Off it, those of the point of
    /// the surface level with it along the axis on the nearest turn, which is
    /// not the nearest point ([`Self::nearest`]).
    pub fn invert(&self, q: Point3) -> (f64, f64) {
        let (rho, phi, h) = self.about(q);
        let turns = ((h - self.slope * rho - self.rise * phi) / (self.rise * TAU)).round();
        (phi + TAU * turns, rho)
    }

    /// The parameters of the point of the surface nearest `q`, `u` and `v` held
    /// within the limits.
    ///
    /// At a fixed `u` the squared distance is a parabola in `v`, so `v` is
    /// known in closed form and one unknown is left. A point no farther than
    /// the best found is no farther along the axis either, which bounds `u`;
    /// every local minimum within the bound is taken by Newton's method.
    pub fn nearest(&self, q: Point3, us: (f64, f64), vs: (f64, f64)) -> (f64, f64) {
        const STEP: f64 = TAU / 16.0;
        let (rho, phi, zeta) = self.about(q);
        let (b, c) = (self.slope, self.rise);
        let flat = 1.0 + b * b;
        let across = |u: f64| {
            let free = (rho * (u - phi).cos() + b * (zeta - c * u)) / flat;
            let v = free.clamp(vs.0, vs.1);
            (v, v == free)
        };
        let square = |u: f64| {
            let (v, _) = across(u);
            let half = (0.5 * (u - phi)).sin();
            let (dr, dz) = (v - rho, b * v + c * u - zeta);
            dr * dr + dz * dz + 4.0 * v * rho * half * half
        };
        let held = rho.clamp(vs.0, vs.1);
        let middle = (zeta - b * held) / c;
        let level = (phi + TAU * ((middle - phi) / TAU).round()).clamp(us.0, us.1);
        let refine = |u: f64, step: f64| {
            let (lo, hi) = ((u - step).max(us.0), (u + step).min(us.1));
            let mut u = u;
            for _ in 0..40 {
                let (v, free) = across(u);
                let (s, co) = (u - phi).sin_cos();
                let g = v * rho * s + c * (b * v + c * u - zeta);
                let bent = rho * s + b * c;
                let dg = v * rho * co + c * c - if free { bent * bent / flat } else { 0.0 };
                let next = if dg > 0.0 {
                    (u - g / dg).clamp(lo, hi)
                } else {
                    (u - g.signum() * 0.25 * step).clamp(lo, hi)
                };
                let done = (next - u).abs() <= 2.0 * f64::EPSILON * (1.0 + u.abs());
                u = next;
                if done {
                    break;
                }
            }
            u
        };
        let mut best = level;
        let mut least = square(level);
        let near = refine(level, STEP);
        if square(near) < least {
            best = near;
            least = square(near);
        }
        let off = rho - held;
        let reach = (least - off * off).max(0.0).sqrt() * (1.0 + b.abs()) / c.abs();
        let (lo, hi) = ((middle - reach).max(us.0), (middle + reach).min(us.1));
        if hi > lo {
            let n = ((hi - lo) / STEP).ceil().max(2.0) as usize;
            let h = (hi - lo) / n as f64;
            let at: Vec<f64> = (0..=n).map(|i| square(lo + h * i as f64)).collect();
            for (i, &d) in at.iter().enumerate() {
                let below = i == 0 || at.get(i - 1).is_some_and(|&p| d <= p);
                let above = at.get(i + 1).is_none_or(|&p| d <= p);
                if below && above {
                    let u = refine(lo + h * i as f64, h);
                    if square(u) < least {
                        best = u;
                        least = square(u);
                    }
                }
            }
        }
        (best, across(best).0)
    }

    /// The image under a similarity of scale `k`, a mirror's too. The image of
    /// the point at `u` is at `ends − u` under a mirror and at `u` under any
    /// other, so a face's window (`ends` the sum of its two bounds) stays
    /// where it was; `v` is scaled.
    pub fn similar(&self, m: &Matrix4, k: f64, ends: f64) -> Self {
        let image = |v: Vector3| m.transform_vector(&v) * (1.0 / k);
        let (origin, x, z) = (
            m.transform_point(&self.origin),
            image(self.x),
            image(self.z),
        );
        if m.determinant() >= 0.0 {
            return Self {
                origin,
                x,
                z,
                slope: self.slope,
                rise: self.rise * k,
            };
        }
        Self {
            origin: origin + z * (self.rise * ends * k),
            x: image(self.level(ends).0),
            z,
            slope: self.slope,
            rise: -self.rise * k,
        }
    }
}

/// A part of a helicoid: the kernel's surface of a thread's flank.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Helicoid {
    pub form: HelicoidForm,
    /// The angles, over any number of turns.
    pub u: (f64, f64),
    /// The distances from the axis, above zero.
    pub v: (f64, f64),
}

impl Helicoid {
    pub fn new(form: HelicoidForm, u: (f64, f64), v: (f64, f64)) -> MathResult<Self> {
        if !(u.1 > u.0 && v.1 > v.0 && v.0 > 0.0) || ![u.0, u.1, v.1].iter().all(|x| x.is_finite())
        {
            return Err(MathError::InvalidParameter(
                "helicoid: the bounds are empty, not finite, or reach the axis".into(),
            ));
        }
        Ok(Self { form, u, v })
    }

    /// The helicoid as a spline surface of degree 5 round and 1 along its
    /// rulings: straight between splines of its two edges of the same steps, so
    /// within [`SPLINE_ERROR`](crate::primitives::spiral::SPLINE_ERROR) of it
    /// everywhere, with its own parameters round and the share of the way
    /// across from the inner edge.
    pub fn spline(&self) -> MathResult<(NurbsCurve, NurbsCurve)> {
        let (inner, outer) = (self.helix(self.v.0)?, self.helix(self.v.1)?);
        let steps = inner.spline_steps().max(outer.spline_steps());
        Ok((inner.spline(steps), outer.spline(steps)))
    }

    /// The edge at the distance `v` from the axis: a helix.
    pub fn helix(&self, v: f64) -> MathResult<Spiral> {
        let f = &self.form;
        Spiral::new(
            f.origin,
            (f.x, f.z),
            (v, 0.0),
            (f.slope * v, f.rise),
            self.u,
        )
    }
}

impl Surface for Helicoid {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Helicoid
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        let (position, du, dv) = self.form.partials(u, v);
        let [duu, duv, dvv] = self.form.seconds(u, v);
        let normal = self.form.normal(u, v);
        let (k1, k2) = principal_curvatures(&du, &dv, &duu, &duv, &dvv, &normal);
        // The direction `k1` bends along: `(II − k1·I)·(a, b) = 0`. `II` has no
        // `vv` entry and an `uv` one that is never zero, so neither has it.
        let (f, g) = (du.dot(&dv), dv.dot(&dv));
        let dir1 = (du * (k1 * g) + dv * (duv.dot(&normal) - k1 * f)).normalize()?;
        let dir2 = normal.cross(&dir1);
        Ok(SurfacePoint {
            position,
            du,
            dv,
            duu,
            duv,
            dvv,
            normal,
            k1,
            k2,
            dir1,
            dir2,
        })
    }

    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        Ok(self.form.point(u, v))
    }

    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
        Ok(self.form.normal(u, v))
    }

    fn partials_at(&self, u: f64, v: f64) -> MathResult<(Point3, Vector3, Vector3)> {
        Ok(self.form.partials(u, v))
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        (self.u, self.v)
    }

    fn is_closed_u(&self) -> bool {
        false
    }

    fn is_closed_v(&self) -> bool {
        false
    }

    /// Never. Read at points spread over ten turns it would seem so: the normal
    /// comes back to one direction every turn.
    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_cylindrical(&self, _tolerance: Tolerance) -> bool {
        false
    }

    /// Exact under a similarity. Under any other map the line's image is still
    /// a line, so the image is ruled between the images of its two edges.
    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        if let Some(k) = similarity_scale(matrix) {
            return Box::new(Helicoid {
                form: self.form.similar(matrix, k, self.u.0 + self.u.1),
                u: self.u,
                v: (self.v.0 * k, self.v.1 * k),
            });
        }
        let rail = |v: f64| {
            let f = &self.form;
            Spiral {
                origin: f.origin,
                x: f.x,
                z: f.z,
                r0: v,
                r1: 0.0,
                z0: f.slope * v,
                z1: f.rise,
                range: crate::primitives::curve::ParameterRange::new(self.u.0, self.u.1),
            }
            .transform(matrix)
        };
        Box::new(RuledSurface::new(rail(self.v.0), rail(self.v.1)))
    }

    fn type_name(&self) -> &'static str {
        "Helicoid"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        Ok(self.form.nearest(*point, self.u, self.v))
    }

    /// The same without the bounds, as the cone and the cylinder answer.
    fn exact_uv(&self, point: &Point3) -> MathResult<(f64, f64)> {
        Ok(self.form.nearest(
            *point,
            (f64::NEG_INFINITY, f64::INFINITY),
            (0.0, f64::INFINITY),
        ))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        dispatch_via_math_ssi(self, other, tolerance)
    }
}
