//! A plane against a cone whose axis is not square to it: the lines through
//! the apex each meet the plane once, at `s = h / (n·g(θ))` along the
//! generator `g(θ)`, `h` the plane's distance from the apex. Where `n·g`
//! keeps its sign the section is an ellipse, built exactly from its vertices;
//! where it changes sign the branches run out to infinity, and the part of
//! each within reach of the region is the rational quadratic curve it is. A
//! plane through the apex holds the generators it contains, touches the cone
//! along one, or meets it at the apex alone.
//!
//! Ported from springrep `src/boolean/ssi/conic.rs` (`plane_cone`,
//! `conic_arc`) (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.).
//! See `geometry-engine/NOTICE`. Adapted to the kernel's cone, whose frame
//! origin is the apex (springrep's radius at the origin is zero here).

// Reason: three-point arrays indexed 0..=2 and the growing control-point and
// weight lists read at their last entry, which exists by construction.
#![allow(clippy::indexing_slicing)]

use std::f64::consts::{PI, TAU};

use super::{line_curve, region_corners, Curves, RawCurve, Ssi, SsiCurve};
use crate::math::{BBox, Point3, Vector3};
use crate::operations::boolean_general::curve::IntersectionCurve;
use crate::operations::boolean_general::surface::{unit, AnalyticSurface, Frame};
use crate::operations::boolean_general::tol;
use crate::primitives::curve::NurbsCurve;

pub(super) fn plane_cone(
    p: &Frame,
    c: &Frame,
    half_angle: f64,
    region: &BBox,
    sp: &AnalyticSurface,
    sc: &AnalyticSurface,
) -> Option<Ssi> {
    let (sa, ca) = half_angle.sin_cos();
    if sa.abs() <= tol::ANGULAR {
        return None;
    }
    let z = c.z;
    let apex = c.origin;
    let n = p.z;
    let nz = n.dot(&z);
    let perp = n - z * nz;
    let na = perp.magnitude();
    if na <= tol::ANGULAR {
        return None;
    }
    // e1 such that n·g(θ) = a·cos θ + b with a ≥ 0.
    let e1 = perp * (1.0 / na);
    let e2 = z.cross(&e1);
    let (a, b) = (sa.abs() * na, ca * nz);
    let g = |t: f64| (e1 * t.cos() + e2 * t.sin()) * sa.abs() + z * ca;
    let h = (p.origin - apex).dot(&n);
    if h.abs() <= tol::LINEAR {
        // Through the apex. The generator nearest the plane leaves it at the
        // sine |b| − a: past the angular tolerance the plane meets the cone at
        // the apex alone, within it it lies along that generator, and short of
        // it it holds the two generators where n·g = 0, crossing at the apex.
        let on = apex + n * (0.5 * h);
        let w = b.abs() - a;
        // Each generator from the apex onto the cone's own nappe only.
        let along = |t: f64| {
            let d = g(t) * sa.signum();
            unit(d - n * d.dot(&n))
        };
        let ray = |d: Vector3, tangent: bool| {
            let mut c = line_curve(on, d, region, tangent)?;
            c.range.0 = c.range.0.max(0.0);
            (c.range.1 > c.range.0).then_some(c)
        };
        if w > tol::ANGULAR {
            return Some(Ssi::Curves(Curves {
                touching: vec![on],
                ..Curves::default()
            }));
        }
        if w >= -tol::ANGULAR {
            let d = along(if b < 0.0 { 0.0 } else { PI })?;
            return Some(Ssi::Curves(Curves {
                curves: ray(d, true).into_iter().collect(),
                ..Curves::default()
            }));
        }
        let t = (-b / a).acos();
        let curves = [t, -t]
            .into_iter()
            .filter_map(|t| ray(along(t)?, false))
            .collect();
        return Some(Ssi::Curves(Curves {
            curves,
            nodes: vec![on],
            ..Curves::default()
        }));
    }
    let at = |t: f64| apex + g(t) * (h / (a * t.cos() + b));
    // The kernel's cone is the nappe its own parameters run on, where
    // `s·sign(sin a) > 0`; the other nappe is no part of any face.
    let own = |s: f64| s * sa > 0.0;
    // The farthest the region reaches from the apex.
    let reach = region_corners(region)
        .into_iter()
        .map(|corner| corner.distance(&apex))
        .fold(0.0, f64::max);
    // An ellipse wholly within reach is built exactly; one that is not (a
    // plane all but parallel to a generator) is followed, as a parabola or
    // hyperbola is, only as far as the region reaches.
    if b.abs() > a && h.abs() <= reach * (b.abs() - a) {
        if !own(h / (a + b)) {
            return Some(super::none());
        }
        // Every generator meets the plane on one side of the apex: an
        // ellipse, whose long axis lies in the plane through the axis and the
        // normal, from θ = 0 to θ = π.
        let (p0, p1) = (at(0.0), at(PI));
        let centre = (p0 + p1) * 0.5;
        let half = (p0 - p1) * 0.5;
        let major = half.magnitude();
        let x = half * (1.0 / major);
        let y = n.cross(&x);
        let q = at(0.5 * PI) - centre;
        let (qx, qy) = (q.dot(&x) / major, q.dot(&y));
        let minor = qy.abs() / (1.0 - qx * qx).max(0.0).sqrt();
        if !minor.is_finite() || minor <= 0.0 {
            return None;
        }
        let frame = Frame {
            origin: centre,
            x,
            y,
            z: x.cross(&y),
        };
        return Some(Ssi::Curves(Curves {
            curves: vec![SsiCurve {
                curve: RawCurve::Ellipse {
                    frame,
                    major,
                    minor,
                },
                range: (0.0, TAU),
                closed: true,
                tangent: false,
            }],
            ..Curves::default()
        }));
    }
    // Each branch runs over the angles where n·g keeps one sign, and the part
    // of it within reach over those where |n·g| ≥ |h| / reach.
    let k = h.abs() / reach;
    let mut arcs: Vec<(f64, f64)> = Vec::new();
    // a·cos θ + b ≥ k about θ = 0, and ≤ −k about θ = π.
    let c_hi = (k - b) / a;
    if c_hi < 1.0 && own(h) {
        let t = c_hi.max(-1.0).acos();
        arcs.push((-t, t));
    }
    let c_lo = (-k - b) / a;
    if c_lo > -1.0 && own(-h) {
        let t = c_lo.min(1.0).acos();
        arcs.push((t, TAU - t));
    }
    let mut curves = Vec::new();
    for (t0, t1) in arcs {
        // Over the arc about θ = π both parts change sign, so the weights are
        // positive on either.
        let sign = (a * (0.5 * (t0 + t1)).cos() + b).signum();
        let hom = |cos: f64, sin: f64, one: f64| {
            let along = (e1 * cos + e2 * sin) * sa.abs() + z * (ca * one);
            (along * (h * sign), (a * cos + b * one) * sign)
        };
        let (curve, range) = match conic_arc(apex, &hom, (t0, t1)) {
            Some(arc) => {
                let r = crate::primitives::curve::Curve::parameter_range(&arc);
                (RawCurve::Conic(arc), (r.start, r.end))
            }
            None => {
                let sample = |s: f64| at(t0 + (t1 - t0) * s);
                let fit = IntersectionCurve::fit_sampled(&sample, (0.0, 1.0), *sp, *sc, false, 32)
                    .ok()?;
                let range = fit.domain();
                (RawCurve::Fitted(fit), range)
            }
        };
        curves.push(SsiCurve {
            curve,
            range,
            closed: false,
            tangent: false,
        });
    }
    Some(super::curves_only(curves))
}

/// The most pieces [`conic_arc`] cuts an arc into.
const MAX_PIECES: usize = 64;

/// The conic `apex + v / w` for `(v, w) = hom(cos θ, sin θ, 1)`, `hom` linear,
/// over the angles `t0..t1` where `w > 0`: the image of a circle's arc, so
/// each piece of it is a rational quadratic Bézier curve on the images of the
/// arc's own three points, the middle one of weight the cosine of half its
/// angle (Piegl and Tiller 1997, ch. 7). The pieces are cut until none bends
/// through more than a quarter turn or runs far out toward an asymptote, and
/// each takes the parameter in which it starts and ends at unit speed. `None`
/// where a middle weight is not positive, or the arc is shorter than the
/// tolerance.
pub(super) fn conic_arc(
    apex: Point3,
    hom: &dyn Fn(f64, f64, f64) -> (Vector3, f64),
    (t0, t1): (f64, f64),
) -> Option<NurbsCurve> {
    let mut todo = vec![(t0, t1)];
    let mut knots = vec![0.0; 3];
    let mut ctrl: Vec<Point3> = Vec::new();
    let mut weights: Vec<f64> = Vec::new();
    let mut pieces = 0;
    while let Some((lo, hi)) = todo.pop() {
        let (mid, half) = (0.5 * (lo + hi), 0.5 * (hi - lo));
        let (v, w): (Vec<Vector3>, Vec<f64>) = [
            hom(lo.cos(), lo.sin(), 1.0),
            hom(mid.cos(), mid.sin(), half.cos()),
            hom(hi.cos(), hi.sin(), 1.0),
        ]
        .into_iter()
        .unzip();
        if !(w[0] > 0.0 && w[2] > 0.0) {
            return None;
        }
        // 1 for a parabola's piece, and further from it the more unevenly the
        // piece is run.
        let shape = w[1] * w[1] / (w[0] * w[2]);
        let even = w[1] > 0.0 && half <= 0.26 * PI && (0.4..=2.5).contains(&shape);
        if !even && pieces + todo.len() + 2 <= MAX_PIECES && half > 1e-9 {
            todo.push((mid, hi));
            todo.push((lo, mid));
            continue;
        }
        if w[1].is_nan() || w[1] <= 0.0 {
            return None;
        }
        let q = [0, 1, 2].map(|i| apex + v[i] * (1.0 / w[i]));
        let (l0, l1) = (q[1].distance(&q[0]), q[2].distance(&q[1]));
        if !(l0 > 0.0 && l1 > 0.0) {
            return None;
        }
        // Weights w0, k·w1, k²·w2 draw the same piece at another rate: this k
        // makes its speed at the two ends equal, and the knot span that speed
        // makes it 1.
        let k = (w[0] * l1 / (w[2] * l0)).sqrt();
        let span = 2.0 * k * w[1] / w[0] * l0;
        let scale = match weights.last() {
            Some(&last) => last / w[0],
            None => {
                ctrl.push(q[0]);
                weights.push(1.0);
                1.0 / w[0]
            }
        };
        ctrl.extend([q[1], q[2]]);
        weights.extend([scale * k * w[1], scale * k * k * w[2]]);
        let end = knots[knots.len() - 1] + span;
        knots.extend([end, end]);
        pieces += 1;
    }
    knots.push(knots[knots.len() - 1]);
    if ctrl.len() < 3 || ctrl.len() + 3 != knots.len() {
        return None;
    }
    NurbsCurve::new(2, ctrl, weights, knots).ok()
}
