//! The plane or cylinder a spline surface exactly is: how many a CAD system
//! writes its flats and its extruded arcs. Proved from the control points, not
//! read off samples.
//!
//! With positive weights a spline surface lies in the hull of its control
//! points, so where those lie in a plane it does. For a cylinder of radius `r`
//! about z, a polynomial piece `(X, Y, Z, W)` in Bernstein form has
//! `g = X² + Y² − r²W²` as another one, whose coefficients are sums of
//! products of its own; the surface stands off the cylinder by
//! `|ρ − r| = |g| / (W² (ρ + r))`, at most the largest coefficient of `g` over
//! `r` and the least weight squared.

// Reason: rows of a net are indexed within the degrees it was checked against.
#![allow(clippy::indexing_slicing)]

use super::surface::{unit, AnalyticSurface};
use crate::math::bezier_patch::BezierPatch;
use crate::math::nurbs::NurbsSurface;
use crate::math::{Point3, Vector3};

/// The plane or the cylinder `s` lies on, everywhere within `within`.
pub(crate) fn spline_form(s: &NurbsSurface, within: f64) -> Option<AnalyticSurface> {
    let positive = |w: &f64| w.is_finite() && *w > 0.0;
    if !s.weights.iter().flatten().all(positive) {
        return None;
    }
    plane(s, within).or_else(|| cylinder(s, within))
}

fn plane(s: &NurbsSurface, within: f64) -> Option<AnalyticSurface> {
    let o = *s.control_points.first()?.first()?;
    let mut all = s.control_points.iter().flatten().map(|p| *p - o);
    // The widest triangle on the first point and the one farthest from it.
    let far = (all.clone()).max_by(|a, b| a.magnitude().total_cmp(&b.magnitude()))?;
    let n = (all.clone().map(|p| far.cross(&p)))
        .max_by(|a, b| a.magnitude().total_cmp(&b.magnitude()))
        .and_then(unit)?;
    all.all(|p| p.dot(&n).abs() <= within)
        .then(|| AnalyticSurface::plane(o, n).ok())?
}

fn cylinder(s: &NurbsSurface, within: f64) -> Option<AnalyticSurface> {
    let on = curved_one_way(s)?;
    let AnalyticSurface::Cylinder { frame, radius } = on else {
        return None;
    };
    // Most splines are no cylinder: their corners tell before any proof.
    let (first, last) = (s.control_points.first()?, s.control_points.last()?);
    let corners = [first.first()?, first.last()?, last.first()?, last.last()?];
    if corners.iter().any(|p| on.distance(**p) > within) {
        return None;
    }
    let seen = |p: &Point3| {
        let d = *p - frame.origin;
        (d.dot(&frame.x), d.dot(&frame.y))
    };
    (s.to_bezier_patches().iter())
        .all(|b| off_cylinder(b, &seen, radius).is_some_and(|d| d <= within))
        .then_some(on)
}

/// The cylinder that fits `s` at its middle, where it bends one way only.
fn curved_one_way(s: &NurbsSurface) -> Option<AnalyticSurface> {
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    let d = s.evaluate_derivatives(0.5 * (u0 + u1), 0.5 * (v0 + v1), 2, 2);
    let (du, dv) = (d.du?, d.dv?);
    let n = unit(du.cross(&dv))?;
    let (e, f, g) = (du.dot(&du), du.dot(&dv), dv.dot(&dv));
    let (l, m, k) = (d.duu?.dot(&n), d.duv?.dot(&n), d.dvv?.dot(&n));
    let area = e * g - f * f;
    let twice = (e * k - 2.0 * f * m + g * l) / area;
    let gauss = (l * k - m * m) / area;
    // The product of the curvatures against the square of their sum.
    if !(twice.abs() > 0.0) || gauss.abs() > 1e-6 * twice * twice {
        return None;
    }
    // Straight along `x·du + y·dv` where the second form of it is nothing.
    let along = if l.abs() * g >= k.abs() * e {
        du * -m + dv * l
    } else {
        du * k - dv * m
    };
    AnalyticSurface::cylinder(d.point + n * (1.0 / twice), unit(along)?, 1.0 / twice.abs()).ok()
}

/// How far a piece stands off the cylinder about the origin of the two
/// coordinates `seen` gives, at most.
fn off_cylinder(b: &BezierPatch, seen: &dyn Fn(&Point3) -> (f64, f64), radius: f64) -> Option<f64> {
    let (p, q) = (b.degree_u, b.degree_v);
    let whole = b.control_points.len() == p + 1
        && b.weights.len() == p + 1
        && b.control_points.iter().all(|r| r.len() == q + 1)
        && b.weights.iter().all(|r| r.len() == q + 1);
    if !whole {
        return None;
    }
    let (cp, cq) = (binomials(p), binomials(q));
    // The control points as `(X, Y, W)`, each with its binomials.
    let mut net = Vec::with_capacity((p + 1) * (q + 1));
    let mut light = f64::INFINITY;
    for i in 0..=p {
        for j in 0..=q {
            let w = b.weights[i][j];
            light = light.min(w);
            let (x, y) = seen(&b.control_points[i][j]);
            let c = cp[i] * cq[j] * w;
            net.push((i, j, [x * c, y * c, radius * c]));
        }
    }
    if !(light > 0.0) {
        return None;
    }
    let mut g = vec![0.0; (2 * p + 1) * (2 * q + 1)];
    for (i, j, a) in &net {
        for (k, l, c) in &net {
            g[(i + k) * (2 * q + 1) + j + l] += a[0] * c[0] + a[1] * c[1] - a[2] * c[2];
        }
    }
    let (dp, dq) = (binomials(2 * p), binomials(2 * q));
    let most = (g.iter().enumerate())
        .map(|(at, x)| x.abs() / (dp[at / (2 * q + 1)] * dq[at % (2 * q + 1)]))
        .fold(0.0, f64::max);
    Some(most / (radius * light * light))
}

fn binomials(n: usize) -> Vec<f64> {
    let mut row = vec![1.0];
    for k in 0..n {
        row.push(row[k] * (n - k) as f64 / (k + 1) as f64);
    }
    row
}

#[cfg(test)]
#[path = "spline_form_tests.rs"]
mod spline_form_tests;
