//! Where two curves meet, and where a curve meets a plane, for every kind of
//! curve.
//!
//! A line, arc, circle, ellipse, polyline or spline is exactly a rational
//! spline, so every pair of them is one search,
//! [`CurveView::meetings`](crate::math::spline_view::CurveView::meetings),
//! which leaves out nothing between samples. Any other kind is searched
//! through its own [`Curve::to_nurbs`], which is as close to it as that is.

use std::borrow::Cow;

use super::curve::{
    Arc, Circle, Curve, CurveIntersection, Ellipse, IntersectionType, Line, NurbsCurve, Polyline,
};
use super::surface::Plane;
use crate::math::spline_meet::Meeting;
use crate::math::{MathError, MathResult, Tolerance};

/// Whether [`Curve::to_nurbs`] is the curve itself, not a fit to it.
pub(crate) fn is_exactly_a_spline(c: &dyn Curve) -> bool {
    let a = c.as_any();
    same_parameters(c) || a.is::<Arc>() || a.is::<Circle>() || a.is::<Ellipse>()
}

/// Whether the spline form has the curve's own parameters too.
fn same_parameters(c: &dyn Curve) -> bool {
    let a = c.as_any();
    a.is::<NurbsCurve>() || a.is::<Line>() || a.is::<Polyline>()
}

/// A curve and the spline it is searched as.
struct Form<'a> {
    own: &'a dyn Curve,
    spline: Cow<'a, NurbsCurve>,
    same: bool,
}

impl<'a> Form<'a> {
    fn new(own: &'a dyn Curve) -> Self {
        let spline = match own.as_any().downcast_ref::<NurbsCurve>() {
            Some(c) => Cow::Borrowed(c),
            None => Cow::Owned(own.to_nurbs()),
        };
        Form {
            own,
            spline,
            same: same_parameters(own),
        }
    }

    fn own_range(&self) -> (f64, f64) {
        let r = self.own.parameter_range();
        (r.start, r.end)
    }

    /// The spline's parameter at the curve's parameter `t`.
    fn to_spline(&self, t: f64) -> MathResult<f64> {
        if self.same {
            return Ok(t);
        }
        let from = self.own_range();
        let view = self.spline.view()?;
        let near = |p| Ok(view.closest_point(&p).0);
        carried(t, from, view.bounds(), || near(self.own.point_at(t)?))
    }

    /// The curve's parameter at the spline's parameter `u`.
    fn to_own(&self, u: f64, tolerance: Tolerance) -> MathResult<f64> {
        if self.same {
            return Ok(u);
        }
        let view = self.spline.view()?;
        carried(u, view.bounds(), self.own_range(), || {
            Ok(self.own.closest_point(&view.point(u), tolerance)?.0)
        })
    }
}

/// The parameter in `to` of the point at `t` in `from`, `nearest` finding it
/// by its place. Both run the same way at nearly the same pace, which tells
/// the two ends of a closed curve apart.
fn carried(
    t: f64,
    from: (f64, f64),
    to: (f64, f64),
    nearest: impl FnOnce() -> MathResult<f64>,
) -> MathResult<f64> {
    if t <= from.0 {
        return Ok(to.0);
    }
    if t >= from.1 {
        return Ok(to.1);
    }
    let found = nearest()?;
    let whole = to.1 - to.0;
    let about = to.0 + whole * (t - from.0) / (from.1 - from.0);
    Ok(if found - about > 0.5 * whole {
        to.0
    } else if about - found > 0.5 * whole {
        to.1
    } else {
        found
    })
}

/// Where `a` over `range_a` and `b` over `range_b` come within `tolerance`,
/// in each curve's own parameters and in order along `a`.
pub(crate) fn between(
    a: &dyn Curve,
    range_a: (f64, f64),
    b: &dyn Curve,
    range_b: (f64, f64),
    tolerance: Tolerance,
) -> MathResult<Vec<Meeting>> {
    let near = tolerance.distance();
    let ((lo_a, hi_a), (lo_b, hi_b)) = (a.bounding_box(), b.bounding_box());
    let clear = |hi: f64, lo: f64| lo - hi > near;
    if clear(hi_a.x, lo_b.x)
        || clear(hi_b.x, lo_a.x)
        || clear(hi_a.y, lo_b.y)
        || clear(hi_b.y, lo_a.y)
        || clear(hi_a.z, lo_b.z)
        || clear(hi_b.z, lo_a.z)
    {
        return Ok(Vec::new());
    }
    let (fa, fb) = (Form::new(a), Form::new(b));
    let along = |f: &Form<'_>, r: (f64, f64)| {
        Ok::<_, MathError>((f.to_spline(r.0.min(r.1))?, f.to_spline(r.0.max(r.1))?))
    };
    let (ra, rb) = (along(&fa, range_a)?, along(&fb, range_b)?);
    let found = fa
        .spline
        .view()?
        .meetings(ra, &fb.spline.view()?, rb, near)
        .ok_or(MathError::NumericalInstability)?;
    let mut out: Vec<Meeting> = Vec::with_capacity(found.len());
    for m in found {
        let one = |u| fa.to_own(u, tolerance);
        let two = |u| fb.to_own(u, tolerance);
        let m = Meeting {
            at: (one(m.at.0)?, two(m.at.1)?),
            a: (one(m.a.0)?, one(m.a.1)?),
            b: (two(m.b.0)?, two(m.b.1)?),
        };
        // A closed curve met where it closes is met at both its ends.
        let known = out.iter().any(|k| {
            is_spot(k)
                && is_spot(&m)
                && one_place(a, k.at.0, m.at.0)
                && one_place(b, k.at.1, m.at.1)
        });
        if !known {
            out.push(m);
        }
    }
    Ok(out)
}

/// Whether the curves cross or touch there, and do not run together.
pub(crate) fn is_spot(m: &Meeting) -> bool {
    m.a.0 == m.a.1
}

/// Whether `s` and `t` are one parameter, or the two ends of a closed curve.
fn one_place(c: &dyn Curve, s: f64, t: f64) -> bool {
    let r = c.parameter_range();
    let (whole, off) = ((r.end - r.start).abs(), (s - t).abs());
    off <= 1e-9 * whole || (c.is_closed() && whole - off <= 1e-9 * whole)
}

/// Every meeting of two whole curves ([`Curve::intersect_curve`]).
pub(crate) fn intersections(
    a: &dyn Curve,
    b: &dyn Curve,
    tolerance: Tolerance,
) -> MathResult<Vec<CurveIntersection>> {
    let (ra, rb) = (a.parameter_range(), b.parameter_range());
    between(a, (ra.start, ra.end), b, (rb.start, rb.end), tolerance)?
        .into_iter()
        .map(|m| {
            let (t1, t2) = m.at;
            let (p, q) = (a.evaluate(t1)?, b.evaluate(t2)?);
            let across = match (p.derivative1.normalize(), q.derivative1.normalize()) {
                (Ok(x), Ok(y)) => x.cross(&y).magnitude(),
                _ => 0.0,
            };
            let intersection_type = if !is_spot(&m) {
                IntersectionType::Overlap
            } else if across <= tolerance.parallel_threshold() {
                IntersectionType::Tangent
            } else {
                IntersectionType::Transverse
            };
            Ok(CurveIntersection {
                t1,
                t2,
                point: (p.position + q.position) * 0.5,
                intersection_type,
            })
        })
        .collect()
}

/// The parameters where a curve crosses or touches a plane, a stretch lying
/// in it given by its ends ([`Curve::intersect_plane`]).
pub(crate) fn with_plane(
    c: &dyn Curve,
    plane: &Plane,
    tolerance: Tolerance,
) -> MathResult<Vec<f64>> {
    let form = Form::new(c);
    let found = form
        .spline
        .view()?
        .plane_meetings(&plane.origin, &plane.normal, tolerance.distance())
        .ok_or_else(|| {
            MathError::InvalidParameter("a spline of too high a degree to search".to_string())
        })?;
    let mut out: Vec<f64> = Vec::with_capacity(found.len());
    for u in found {
        let t = form.to_own(u, tolerance)?;
        if !out.iter().any(|&k| one_place(c, k, t)) {
            out.push(t);
        }
    }
    Ok(out)
}
