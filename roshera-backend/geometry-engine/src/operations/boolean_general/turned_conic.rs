//! Which quadric of revolution, or which torus, a profile turned about an
//! axis makes, read exactly from what draws the profile.
//!
//! A stretch of a conic drawn as a rational quadratic has three control
//! points `P0, P1, P2` in homogeneous `(ρ, z, w)`. A point `x` is `β0 P0 + β1
//! P1 + β2 P2` with `β` its coordinates over them, and the curve is where `β`
//! are the Bernstein functions, `β1² = 4 β0 β2`. The `β` are linear in `x`, so
//! that is the conic's own equation `A ρ² + B ρz + C z² + D ρ + E z + F = 0`
//! (Farin, *Curves and Surfaces for CAGD*, 5th ed. 2002, section 12.5). No
//! point of the curve is fitted.
//!
//! What the equation says is then put to every stretch: along one, the
//! surface's equation is a quartic in the parameter, so where it vanishes at
//! five points it vanishes.

use super::edge_curve::{EdgeCurve, Form};
use super::meridian::Meridian;
use super::surface::{unit, AnalyticSurface};
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;

/// Points of a stretch at which its equation, a quartic, is read.
const QUARTIC: usize = 5;

/// A profile's plane through the axis: a point is `ρ` along `e` and `z` along
/// `axis` from `origin`.
struct HalfPlane {
    origin: Point3,
    axis: Vector3,
    e: Vector3,
}

impl HalfPlane {
    /// A homogeneous point's `(ρ w, z w, w)`.
    fn flat(&self, [x, y, z, w]: [f64; 4]) -> Vector3 {
        let p = Vector3::new(x, y, z) - self.origin * w;
        Vector3::new(p.dot(&self.e), p.dot(&self.axis), w)
    }
}

/// The surface `profile` makes turned about the line through `origin` along
/// the unit `axis`, where the profile is a conic, or a circle anywhere in a
/// plane with the axis; `exact` is how far, in mm, it may lie off it.
pub(crate) fn turned(
    origin: Point3,
    axis: Vector3,
    profile: &dyn Curve,
    exact: f64,
) -> Option<AnalyticSurface> {
    let read = EdgeCurve::read(profile).ok()?;
    let arcs = arcs(&read)?;
    // Five points of every stretch the profile runs through.
    let range = profile.parameter_range();
    let mut ends = vec![range.start];
    if matches!(read.form, Form::Spline(_)) {
        ends.extend(read.breakpoints(range.start, range.end));
    }
    ends.push(range.end);
    let points: Vec<Point3> = ends
        .iter()
        .zip(ends.iter().skip(1))
        .flat_map(|(a, b)| (0..QUARTIC).map(move |k| a + (b - a) * k as f64 / QUARTIC as f64))
        .map(|t| read.eval(t))
        .collect();
    // The direction the profile lies in, from its point farthest out.
    let out = points
        .iter()
        .map(|&p| (p - origin) - axis * (p - origin).dot(&axis))
        .max_by(|a, b| a.magnitude().total_cmp(&b.magnitude()))?;
    let half = HalfPlane {
        origin,
        axis,
        e: unit(out)?,
    };
    // The longest stretch says what the conic is, least touched by rounding.
    let chord = |a: &[[f64; 4]; 3]| at(a, 0.0).distance(&at(a, 1.0));
    let longest = arcs.iter().max_by(|a, b| chord(a).total_cmp(&chord(b)))?;
    candidates(&half, longest).into_iter().flatten().find(|s| {
        points
            .iter()
            .all(|&p| s.distance(p) <= exact * (1.0 + p.magnitude() * 1e-3))
    })
}

/// The profile's stretches as rational quadratics, homogeneous control points
/// each; `None` where it is not drawn as conics.
fn arcs(read: &EdgeCurve<'_>) -> Option<Vec<[[f64; 4]; 3]>> {
    match &read.form {
        Form::Trig(t) => {
            // The quarter from `θ = 0` to `π/2`; the rest is the same conic.
            let w = std::f64::consts::FRAC_1_SQRT_2;
            let h = |p: Point3, w: f64| [p.x * w, p.y * w, p.z * w, w];
            Some(vec![[
                h(t.c + t.u, 1.0),
                h(t.c + t.u + t.v, w),
                h(t.c + t.v, 1.0),
            ]])
        }
        Form::Spline(r) if r.degree == 2 => {
            let mut ends = vec![r.lo];
            ends.extend(r.breakpoints(r.lo, r.hi));
            ends.push(r.hi);
            let mut out = Vec::new();
            for (a, b) in ends.iter().zip(ends.iter().skip(1)) {
                if b <= a {
                    continue;
                }
                let mid = 0.5 * (a + b);
                let k = r.span(mid);
                let (p, m, q) = (r.eval_h_in(k, *a), r.eval_h_in(k, mid), r.eval_h_in(k, *b));
                let mut c = [0.0; 4];
                for (c, ((p, m), q)) in c.iter_mut().zip(p.iter().zip(&m).zip(&q)) {
                    *c = 2.0 * m - 0.5 * (p + q);
                }
                out.push([p, c, q]);
            }
            Some(out)
        }
        _ => None,
    }
}

/// The point at `t` in `0..1` of a stretch.
fn at(a: &[[f64; 4]; 3], t: f64) -> Point3 {
    let s = 1.0 - t;
    let [p, m, q] = a;
    let f = |i: fn(&[f64; 4]) -> f64| s * s * i(p) + 2.0 * s * t * i(m) + t * t * i(q);
    let w = f(|h| h[3]);
    Point3::new(f(|h| h[0]) / w, f(|h| h[1]) / w, f(|h| h[2]) / w)
}

/// What the stretch may be, the simplest first: a conic only rounding away
/// from a circle or a parabola is one.
fn candidates(half: &HalfPlane, arc: &[[f64; 4]; 3]) -> [Option<AnalyticSurface>; 4] {
    // About its middle and at its own size, so that the coefficients compare.
    let mid = at(arc, 0.5);
    let height = (mid - half.origin).dot(&half.axis);
    let size = at(arc, 0.0).distance(&mid).max(at(arc, 1.0).distance(&mid));
    if !(size > 0.0) {
        return [None; 4];
    }
    let own = |h: [f64; 4]| {
        let f = half.flat(h);
        Vector3::new(f.x / size, (f.y - height * f.z) / size, f.z)
    };
    let [p0, p1, p2] = arc.map(own);
    let (r0, r1, r2) = (p1.cross(&p2), p2.cross(&p0), p0.cross(&p1));
    // `(r1·x)² − 4 (r0·x)(r2·x)`.
    let square = |i: fn(&Vector3) -> f64| i(&r1) * i(&r1) - 4.0 * i(&r0) * i(&r2);
    let mixed = |i: fn(&Vector3) -> f64, j: fn(&Vector3) -> f64| {
        2.0 * i(&r1) * j(&r1) - 4.0 * (i(&r0) * j(&r2) + j(&r0) * i(&r2))
    };
    let (rho, z, one): (
        fn(&Vector3) -> f64,
        fn(&Vector3) -> f64,
        fn(&Vector3) -> f64,
    ) = (|v| v.x, |v| v.y, |v| v.z);
    let a = square(rho);
    let (c, d, e, f) = (
        square(z) / a,
        mixed(rho, one) / a,
        mixed(z, one) / a,
        square(one) / a,
    );
    if ![c, d, e, f].iter().all(|x| x.is_finite()) {
        return [None; 4];
    }
    let on_axis = |h: f64| half.origin + half.axis * (height + h * size);
    // A circle: `ρ² + z² + dρ + ez + f = 0`, on the axis or off it.
    let (reach, up) = (-0.5 * d, -0.5 * e);
    let radius = (reach * reach + up * up - f).max(0.0).sqrt() * size;
    let ball = AnalyticSurface::sphere(on_axis(up), radius).ok();
    let ring = off_axis(on_axis(up), half.axis, reach * size, radius);
    // Symmetric about the axis: `ρ² = −f − e z − c z²`.
    let paraboloid = (e != 0.0)
        .then(|| {
            AnalyticSurface::revolved(
                on_axis(-f / e),
                half.axis * -e.signum(),
                Meridian::Parabola {
                    k: 1.0 / (e.abs() * size),
                },
            )
            .ok()
        })
        .flatten();
    let top = -0.5 * e / c;
    // `ρ² = m − c (z − top)²`.
    let m = 0.25 * e * e / c - f;
    let (a, b) = (m.abs().sqrt() * size, (m / c).abs().sqrt() * size);
    let (meridian, z) = match (c > 0.0, m > 0.0) {
        (true, true) => (Meridian::Ellipse { a, b }, half.axis),
        (false, true) => (Meridian::Waist { a, b }, half.axis),
        // The sheet the stretch lies on, its middle at height 0.
        (false, false) => (
            Meridian::Cup { a, b },
            half.axis * if top < 0.0 { 1.0 } else { -1.0 },
        ),
        (true, false) => return [ball, ring, paraboloid, None],
    };
    let conic = AnalyticSurface::revolved(on_axis(top), z, meridian).ok();
    [ball, ring, paraboloid, conic]
}

/// The surface of a circle of `radius` about a point `reach` off the axis,
/// towards the side the profile lies on, turned: a torus, or where the circle
/// crosses the axis the lemon or the apple that its arc on this side makes.
pub(crate) fn off_axis(
    centre: Point3,
    axis: Vector3,
    reach: f64,
    radius: f64,
) -> Option<AnalyticSurface> {
    if reach.abs() < radius {
        let meridian = Meridian::Spindle {
            major: reach,
            minor: radius,
        };
        return AnalyticSurface::revolved(centre, axis, meridian).ok();
    }
    AnalyticSurface::torus(centre, axis, reach, radius).ok()
}
