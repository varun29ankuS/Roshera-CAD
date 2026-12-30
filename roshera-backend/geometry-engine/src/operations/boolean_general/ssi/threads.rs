//! A thread's flank against what shares its axis, in closed form.
//!
//! On the helicoid `P(u, v) = o + v·e(u) + (slope·v + rise·u)·z` a plane square
//! to the axis, a cylinder, a cone and another helicoid about the axis are each
//! one linear equation in `u` and `v`: the cut is a straight line of the
//! parameter plane, a ruling where it runs along `v` and a spiral
//! ([`Spiral`]) otherwise. A plane that holds the axis cuts it along a ruling
//! every half turn.
//!
//! A helicoid winds without end, so it is met over the part of it a face fills
//! ([`Part`]), taken a little past the face's edges so that the cuts cross
//! them. Every other pair is refused by name, unless the two faces are shown to
//! stand clear of each other by where they lie about the axis
//! ([`stand_apart`]).

use std::f64::consts::{PI, TAU};

use super::{parallel, BranchCurve, IntersectionBranch, Result};
use crate::math::{Point3, Vector3};
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::screw::{heights, shared_frames};
use crate::operations::boolean_general::surface::{helicoid_form, AnalyticSurface};
use crate::operations::boolean_general::tol;
use crate::primitives::curve::Line;
use crate::primitives::helicoid::HelicoidForm;
use crate::primitives::spiral::Spiral;

/// The part of a surface one face fills: its parameters' ranges and its box.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub surface: AnalyticSurface,
    pub u: (f64, f64),
    pub v: (f64, f64),
    pub bbox: (Point3, Point3),
}

/// How far past a face's edges round the axis its cuts are run, in radians.
const PAST: f64 = 0.05;

/// The largest length that comes to nothing, to rounding: a term this small
/// over the whole of a face is none.
const ROUNDING: f64 = 1e-10;

/// How far a spiral's constants may take its points off through rounding.
const HELD: f64 = 1e-9;

/// The cut `a·v + b·u + c = 0` of the window, `a` in lengths a length and `b`
/// in lengths a radian.
struct Cut<'a> {
    form: &'a HelicoidForm,
    u: (f64, f64),
    v: (f64, f64),
}

impl Cut<'_> {
    fn spiral(&self, r0: f64, r1: f64, us: (f64, f64)) -> Result<Option<IntersectionBranch>> {
        let f = self.form;
        let (mut lo, mut hi) = us;
        if r1 == 0.0 {
            if r0 < self.v.0 || r0 > self.v.1 {
                return Ok(None);
            }
        } else {
            let (a, b) = ((self.v.0 - r0) / r1, (self.v.1 - r0) / r1);
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
        if !(hi > lo) {
            return Ok(None);
        }
        let curve = Spiral::new(
            f.origin,
            (f.x, f.z),
            (r0, r1),
            (f.slope * r0, f.slope * r1 + f.rise),
            (lo, hi),
        )
        .map_err(|_| GeneralSsiError::Numerical("a thread's cut is degenerate"))?;
        Ok(Some(IntersectionBranch {
            ends: Some([curve.at(lo), curve.at(hi)]),
            curve: BranchCurve::Spiral(curve),
            closed: false,
            tangent: false,
        }))
    }

    /// The ruling at the angle `u`, where it is in the window.
    fn ruling(&self, u: f64) -> Option<IntersectionBranch> {
        if u < self.u.0 || u > self.u.1 {
            return None;
        }
        let ends = [self.form.point(u, self.v.0), self.form.point(u, self.v.1)];
        Some(IntersectionBranch {
            curve: BranchCurve::Line(Line::new(ends[0], ends[1])),
            closed: false,
            tangent: false,
            ends: Some(ends),
        })
    }

    /// The cut `a·v + b·u + c = 0` over the angles `us`: along a ruling, a
    /// helix or a spiral. `None` where rounding would move the spiral off the
    /// surfaces, or the equation says nothing.
    fn linear(
        &self,
        (a, b, c): (f64, f64, f64),
        us: (f64, f64),
        out: &mut Vec<IntersectionBranch>,
    ) -> Result<Option<()>> {
        let flat = a.abs() * self.v.1 <= ROUNDING;
        let level = b.abs() * (us.1 - us.0) <= ROUNDING;
        match (flat, level) {
            // Nowhere, or everywhere: two faces of one surface are cut by each
            // other's edges, not by it.
            (true, true) => {}
            (true, false) => {
                let u = -c / b;
                if u >= us.0 && u <= us.1 {
                    out.extend(self.ruling(u));
                }
            }
            (false, _) => {
                // On one distance from the axis all along, where it is so to
                // rounding.
                let (r0, r1) = if level {
                    (-(c + b * 0.5 * (us.0 + us.1)) / a, 0.0)
                } else {
                    (-c / a, -b / a)
                };
                if r0.abs() * (1.0 + self.form.slope.abs()) * f64::EPSILON > HELD {
                    return Ok(None);
                }
                out.extend(self.spiral(r0, r1, us)?);
            }
        }
        Ok(Some(()))
    }
}

/// The cuts of the helicoid part `own` by `other`; refused by name where no
/// closed form gives them and the two are not shown to stand apart.
pub(crate) fn intersect(own: &Part, other: &Part) -> Result<Vec<IntersectionBranch>> {
    let AnalyticSurface::Helicoid { frame, slope, rise } = own.surface else {
        return Err(refused(own, other));
    };
    let form = helicoid_form(&frame, slope, rise);
    let rim = 0.01 * (own.v.1 - own.v.0);
    let cut = Cut {
        form: &form,
        u: (own.u.0 - PAST, own.u.1 + PAST),
        v: (own.v.0 - rim.min(0.5 * own.v.0), own.v.1 + rim),
    };
    let mut out = Vec::new();
    let done = match other.surface {
        AnalyticSurface::Plane { frame: p } => {
            let n = p.z;
            let w = p.origin - frame.origin;
            if parallel(n, frame.z) {
                // `slope·v + rise·u = h`.
                let h = w.dot(&n) * n.dot(&frame.z).signum();
                cut.linear((slope, rise, -h), cut.u, &mut out)?
            } else if n.dot(&frame.z).abs() <= tol::ANGULAR && w.dot(&n).abs() <= tol::LINEAR {
                let first = (-frame.x.dot(&n)).atan2(frame.y.dot(&n));
                let from = ((cut.u.0 - first) / PI).ceil();
                let to = ((cut.u.1 - first) / PI).floor();
                let mut k = from;
                while k <= to {
                    out.extend(cut.ruling(first + PI * k));
                    k += 1.0;
                }
                Some(())
            } else {
                None
            }
        }
        AnalyticSurface::Cylinder { frame: f, radius } => {
            shared_frames(&f, &frame).and_then(|_| {
                // A cylinder through the face's own edge is met there.
                cut.spiral(radius, 0.0, cut.u).map(|b| out.extend(b)).ok()
            })
        }
        AnalyticSurface::Cone {
            frame: f,
            half_angle,
        } => match shared_frames(&f, &frame) {
            Some(by) => {
                // `v = k·(slope·v + rise·u − lift)`.
                let k = half_angle.tan() * by.sense;
                cut.linear((1.0 - k * slope, -k * rise, k * by.lift), cut.u, &mut out)?
            }
            None => None,
        },
        AnalyticSurface::Helicoid {
            frame: f,
            slope: b2,
            rise: c2,
        } => match shared_frames(&frame, &f) {
            Some(by) => {
                // Seen from the other: at the angle `turn + sense·u`, the
                // height `lift + sense·(slope·v + rise·u)`; on its sheet `k`
                // turns on.
                let ends = [by.turn + by.sense * cut.u.0, by.turn + by.sense * cut.u.1];
                let (lo, hi) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
                let there = (other.u.0 - PAST, other.u.1 + PAST);
                let mut k = ((there.0 - hi) / TAU).ceil();
                let last = ((there.1 - lo) / TAU).floor();
                let mut all = Some(());
                while k <= last && all.is_some() {
                    let on = |angle: f64| by.sense * (angle - TAU * k - by.turn);
                    let (p, q) = (on(there.0), on(there.1));
                    let us = (cut.u.0.max(p.min(q)), cut.u.1.min(p.max(q)));
                    if us.1 > us.0 {
                        all = cut.linear(
                            (
                                by.sense * slope - b2,
                                by.sense * (rise - c2),
                                by.lift - c2 * (by.turn + TAU * k),
                            ),
                            us,
                            &mut out,
                        )?;
                    }
                    k += 1.0;
                }
                all
            }
            None => None,
        },
        _ => None,
    };
    if done.is_some() {
        return Ok(out);
    }
    if stand_apart(own, other) {
        return Ok(Vec::new());
    }
    Err(refused(own, other))
}

fn refused(own: &Part, other: &Part) -> GeneralSsiError {
    GeneralSsiError::NoClosedForm {
        a: own.surface.kind(),
        b: other.surface.kind(),
    }
}

/// How far apart two helicoids about one axis lie from being one surface: the
/// largest of their axes' offsets over `reach`, and of how far their rulings
/// part `reach` out and `reach` along. `None` for two that are not nearly
/// about one axis.
pub(crate) fn offset(x: &AnalyticSurface, y: &AnalyticSurface, reach: f64) -> Option<f64> {
    let (
        AnalyticSurface::Helicoid {
            frame: fa,
            slope: ba,
            rise: ca,
        },
        AnalyticSurface::Helicoid {
            frame: fb,
            slope: bb,
            rise: cb,
        },
    ) = (x, y)
    else {
        return None;
    };
    let off = |p: Point3| {
        let w = p - fb.origin;
        (w - fb.z * w.dot(&fb.z)).magnitude()
    };
    let axes = off(fa.origin)
        .max(off(fa.origin + fa.z * reach))
        .max(off(fa.origin - fa.z * reach));
    let sense = fa.z.dot(&fb.z).signum();
    let turn = fa.x.dot(&fb.y).atan2(fa.x.dot(&fb.x));
    let lift = (fa.origin - fb.origin).dot(&fb.z);
    // The one from the other's frame: `h = sense·ba·v + ca·angle + phase`.
    let phase = lift - ca * turn;
    let whole = TAU * cb;
    let phase = phase - whole * (phase / whole).round();
    Some(
        axes.max((sense * ba - bb).abs() * reach)
            .max((ca - cb).abs() * reach / cb.abs())
            .max(phase.abs()),
    )
}

/// Whether the two parts lie apart, by the ranges of their distances from the
/// helicoid's axis and of their heights along it.
fn stand_apart(own: &Part, other: &Part) -> bool {
    let AnalyticSurface::Helicoid { frame, slope, rise } = own.surface else {
        return false;
    };
    let (h0, h1) = heights(slope, rise, own.u, own.v);
    let level = |w: Vector3| w - frame.z * w.dot(&frame.z);
    let far = |p: Point3| level(p - frame.origin).magnitude();
    let (lo, hi) = other.bbox;
    let mut along = (f64::INFINITY, f64::NEG_INFINITY);
    let mut out: f64 = 0.0;
    for k in 0..8 {
        let p = Point3::new(
            if k & 1 == 0 { lo.x } else { hi.x },
            if k & 2 == 0 { lo.y } else { hi.y },
            if k & 4 == 0 { lo.z } else { hi.z },
        );
        let h = (p - frame.origin).dot(&frame.z);
        along = (along.0.min(h), along.1.max(h));
        out = out.max(far(p));
    }
    // No nearer the axis than its box, nor than its surface.
    let mut near = far((lo + hi) * 0.5) - 0.5 * lo.distance(&hi);
    match other.surface {
        AnalyticSurface::Plane { frame: p } if p.z.dot(&frame.z).abs() <= tol::ANGULAR => {
            near = near.max((p.origin - frame.origin).dot(&p.z).abs());
        }
        AnalyticSurface::Cylinder { frame: f, radius } if parallel(f.z, frame.z) => {
            let d = far(f.origin);
            near = near.max((d - radius).abs());
            out = out.min(d + radius);
        }
        AnalyticSurface::Sphere { frame: f, radius } => {
            let d = far(f.origin);
            near = near.max(d - radius);
            out = out.min(d + radius);
        }
        _ => {}
    }
    along.0 > h1 + tol::BAND
        || along.1 < h0 - tol::BAND
        || near > own.v.1 + tol::BAND
        || out < own.v.0 - tol::BAND
}
