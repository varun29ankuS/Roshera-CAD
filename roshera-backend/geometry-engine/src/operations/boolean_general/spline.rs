//! The polynomial B-spline an intersection curve is fitted as: open with
//! not-a-knot ends, or closed and C² through its first point, at
//! chord-length parameters.
//!
//! Ported from springrep `src/geom/bspline.rs` (`interpolate`,
//! `interpolate_at`, `interpolate_periodic`, `interpolate_periodic_at`,
//! `chord_params`, `basis_row`, `domain`, `wrap`) and `src/geom/nurbs.rs`
//! (`basis_derivatives`, `raised`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

// Reason: knot and control-point indices come from the span search, which
// keeps them inside `p ..= ctrl.len() - 1`, and from loops bounded by the
// degree.
#![allow(clippy::indexing_slicing)]

use super::error::GeneralSsiError;
use super::numeric::{solve_banded, solve_cyclic};
use super::tol;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::NurbsCurve;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// The largest degree held: cubic.
const W: usize = 4;

/// A polynomial B-spline of degree 1 to 3, open or periodic.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spline {
    degree: usize,
    knots: Vec<f64>,
    ctrl: Vec<Point3>,
    periodic: bool,
}

/// The values at `t` of the degree-`q` B-spline functions of knots `u` nonzero
/// on span `i`, from those of degree `q − 1` in `below`.
fn raised(u: &[f64], i: usize, t: f64, q: usize, below: &[f64; W]) -> [f64; W] {
    let ratio = |a: f64, b: f64| if b == 0.0 { 0.0 } else { a / b };
    let mut out = [0.0; W];
    for (j, o) in out.iter_mut().enumerate().take(q + 1) {
        let f = i + j - q;
        if j > 0 {
            *o += ratio(t - u[f], u[f + q] - u[f]) * below[j - 1];
        }
        if j < q {
            *o += ratio(u[f + q + 1] - t, u[f + q + 1] - u[f + 1]) * below[j];
        }
    }
    out
}

/// The values and first `nd` derivatives at `t` of the degree-`p` B-spline
/// functions of knots `u` that are nonzero on span `i`: `out[k][j]` is the
/// `k`-th derivative of function `i − p + j`.
fn basis_derivatives(p: usize, u: &[f64], i: usize, t: f64, nd: usize) -> [[f64; W]; W] {
    let ratio = |a: f64, b: f64| if b == 0.0 { 0.0 } else { a / b };
    let mut by_degree = [[0.0; W]; W];
    by_degree[0][0] = 1.0;
    for q in 1..=p {
        by_degree[q] = raised(u, i, t, q, &by_degree[q - 1]);
    }
    let mut out = [[0.0; W]; W];
    for (k, slot) in out.iter_mut().enumerate().take(nd.min(p) + 1) {
        let mut row = by_degree[p - k];
        for q in p - k + 1..=p {
            let mut up = [0.0; W];
            for (j, r) in up.iter_mut().enumerate().take(q + 1) {
                let f = i + j - q;
                let mut d = 0.0;
                if j > 0 {
                    d += ratio(row[j - 1], u[f + q] - u[f]);
                }
                if j < q {
                    d -= ratio(row[j], u[f + q + 1] - u[f + 1]);
                }
                *r = q as f64 * d;
            }
            row = up;
        }
        *slot = row;
    }
    out
}

/// Chord-length parameters through `points`, one more than the points for a
/// closed run (back to the first). Points closer than the tolerance are
/// refused.
pub(crate) fn chord_params(points: &[Point3], closed: bool) -> Result<Vec<f64>> {
    let n = points.len();
    if n < 2 {
        return Err(GeneralSsiError::ShortBranch);
    }
    let mut params = Vec::with_capacity(n + 1);
    params.push(0.0);
    let count = if closed { n } else { n - 1 };
    for i in 0..count {
        let d = points[i].distance(&points[(i + 1) % n]);
        if d <= tol::LINEAR {
            return Err(GeneralSsiError::Numerical(
                "interpolation points must be distinct",
            ));
        }
        params.push(params[i] + d);
    }
    Ok(params)
}

impl Spline {
    pub(crate) fn degree(&self) -> usize {
        self.degree
    }

    pub(crate) fn is_periodic(&self) -> bool {
        self.periodic
    }

    pub(crate) fn domain(&self) -> (f64, f64) {
        (self.knots[self.degree], self.knots[self.ctrl.len()])
    }

    fn wrap(&self, t: f64) -> f64 {
        let (a, b) = self.domain();
        if self.periodic {
            let w = a + (t - a).rem_euclid(b - a);
            if w >= b {
                a
            } else {
                w
            }
        } else {
            t
        }
    }

    /// The span `i` with `knots[i] ≤ t < knots[i + 1]`, clamped to the domain.
    fn span(&self, t: f64) -> usize {
        let (p, m) = (self.degree, self.ctrl.len());
        if t >= self.knots[m] {
            let mut i = m - 1;
            while i > p && self.knots[i] >= self.knots[m] {
                i -= 1;
            }
            return i;
        }
        if t <= self.knots[p] {
            let mut i = p;
            while i + 1 < m && self.knots[i + 1] <= self.knots[p] {
                i += 1;
            }
            return i;
        }
        let (mut lo, mut hi) = (p, m);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if t < self.knots[mid] {
                hi = mid
            } else {
                lo = mid
            }
        }
        lo
    }

    /// The point and its first two derivatives at `t`.
    pub(crate) fn eval_ders(&self, t: f64) -> [Vector3; 3] {
        let t = self.wrap(t);
        let i = self.span(t);
        let p = self.degree;
        let b = basis_derivatives(p, &self.knots, i, t, 2);
        let mut out = [Vector3::ZERO; 3];
        for (k, o) in out.iter_mut().enumerate() {
            for j in 0..=p {
                *o = *o + self.ctrl[i - p + j] * b[k][j];
            }
        }
        out
    }

    pub(crate) fn eval(&self, t: f64) -> Point3 {
        self.eval_ders(t)[0]
    }

    /// The basis function values of every control point at `t`.
    fn basis_row(&self, t: f64) -> (usize, Vec<f64>) {
        let i = self.span(t);
        (
            i - self.degree,
            basis_derivatives(self.degree, &self.knots, i, t, 0)[0][..=self.degree].to_vec(),
        )
    }

    /// The open spline through `points` at the increasing parameters
    /// `params`: a cubic with not-a-knot ends from four points, a quadratic
    /// through three, a line through two.
    pub(crate) fn interpolate_at(points: &[Point3], params: &[f64]) -> Result<Spline> {
        let n = points.len();
        if n < 2 || params.len() != n {
            return Err(GeneralSsiError::ShortBranch);
        }
        let p = (n - 1).min(3);
        let mut knots = vec![params[0]; p + 1];
        if p == 3 {
            knots.extend_from_slice(&params[2..n - 2]);
        }
        knots.extend(std::iter::repeat_n(params[n - 1], p + 1));
        let shape = Spline {
            degree: p,
            knots,
            ctrl: vec![Vector3::ZERO; n],
            periodic: false,
        };
        let rows = params.iter().map(|&t| shape.basis_row(t)).collect();
        let b: Vec<f64> = points.iter().flat_map(|q| [q.x, q.y, q.z]).collect();
        let x = solve_banded(rows, b, 3)?;
        let ctrl = x
            .chunks(3)
            .map(|c| Vector3::new(c[0], c[1], c[2]))
            .collect();
        Ok(Spline {
            degree: p,
            knots: shape.knots,
            ctrl,
            periodic: false,
        })
    }

    /// The closed C² cubic through `points` at `params[..n]`, back to the
    /// first at `params[n]`, one period on.
    pub(crate) fn interpolate_periodic_at(points: &[Point3], params: &[f64]) -> Result<Spline> {
        let n = points.len();
        if n < 3 || params.len() != n + 1 || params.windows(2).any(|w| w[1] <= w[0]) {
            return Err(GeneralSsiError::ShortBranch);
        }
        let period = params[n] - params[0];
        let p = 3;
        // Knots u_{-3} .. u_{n+3}, with u_{i+n} = u_i + period.
        let knot = |i: isize| -> f64 {
            let k = i.rem_euclid(n as isize) as usize;
            params[k] + period * (i.div_euclid(n as isize)) as f64
        };
        let knots: Vec<f64> = (-3..=(n as isize + 3)).map(knot).collect();
        let shape = Spline {
            degree: p,
            knots,
            ctrl: vec![Vector3::ZERO; n + p],
            periodic: false,
        };
        // Unknown `q` is control point `q + 1`, which puts each row's largest
        // basis value, at the point's own knot, on the diagonal.
        let rows = params[..n]
            .iter()
            .map(|&t| {
                let (first, vals) = shape.basis_row(t);
                ((first + n - 1) % n, vals)
            })
            .collect();
        let b: Vec<f64> = points.iter().flat_map(|q| [q.x, q.y, q.z]).collect();
        let x = solve_cyclic(rows, b, 3)?;
        let mut ctrl: Vec<Point3> = (0..n)
            .map(|i| {
                let q = (i + n - 1) % n;
                Vector3::new(x[3 * q], x[3 * q + 1], x[3 * q + 2])
            })
            .collect();
        for i in 0..p {
            ctrl.push(ctrl[i]);
        }
        Ok(Spline {
            degree: p,
            knots: shape.knots,
            ctrl,
            periodic: true,
        })
    }

    /// The kernel's NURBS curve of this spline, every weight one. A periodic
    /// spline becomes the unclamped curve on the same knots and control
    /// points (its first three repeated at the end), whose domain is one
    /// period: the same point set, parameter for parameter.
    pub(crate) fn to_nurbs(&self) -> Result<NurbsCurve> {
        NurbsCurve::from_bspline(self.degree, self.ctrl.clone(), self.knots.clone())
            .map_err(|_| GeneralSsiError::Numerical("fitted spline is not a valid NURBS curve"))
    }
}
