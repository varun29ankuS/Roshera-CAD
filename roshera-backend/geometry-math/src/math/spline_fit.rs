//! B-spline curves through points, and near them.
//!
//! A B-spline has `degree + 1` basis functions at any parameter, so both the
//! system for a curve through points and the least-squares one for a curve
//! near them are zero but for a band along the diagonal. Factored as a band
//! they cost time in proportion to the points; as full matrices, to their
//! cube.

// Reason: indices are bounded by the counts each function checks on entry.
#![allow(clippy::indexing_slicing)]

use super::spline_view::{basis_values, STACK_DEGREE};
use super::{MathError, MathResult, Point3, Vector3};

/// A square matrix that is zero more than `w` from its diagonal: row `i`
/// holds columns `i - w ..= i + w`.
struct Band {
    n: usize,
    w: usize,
    a: Vec<f64>,
}

impl Band {
    fn new(n: usize, w: usize) -> Self {
        Band {
            n,
            w,
            a: vec![0.0; n * (2 * w + 1)],
        }
    }

    fn at(&mut self, i: usize, j: usize) -> &mut f64 {
        &mut self.a[i * (2 * self.w + 1) + j + self.w - i]
    }

    /// Solves for `x` in place of the right-hand side. No pivoting: a
    /// B-spline's collocation matrix is totally positive and its
    /// least-squares one positive definite, and elimination in order is
    /// stable for both (de Boor & Pinkus, 1977). `None` where a pivot
    /// vanishes.
    fn solve(mut self, x: &mut [Vector3]) -> Option<()> {
        let (n, w) = (self.n, self.w);
        for k in 0..n {
            let pivot = *self.at(k, k);
            if !(pivot.abs() > 1e-14) {
                return None;
            }
            let last = (k + w).min(n - 1);
            for i in k + 1..=last {
                let f = *self.at(i, k) / pivot;
                if f == 0.0 {
                    continue;
                }
                for j in k + 1..=last {
                    let up = *self.at(k, j);
                    *self.at(i, j) -= f * up;
                }
                let up = x[k];
                x[i] -= up * f;
            }
        }
        for k in (0..n).rev() {
            let mut sum = x[k];
            for j in k + 1..=(k + w).min(n - 1) {
                sum -= x[j] * *self.at(k, j);
            }
            x[k] = sum / *self.at(k, k);
        }
        x.iter().all(|p| p.magnitude().is_finite()).then_some(())
    }
}

fn check(points: &[Point3], params: &[f64], degree: usize) -> MathResult<()> {
    let bad = |why: &str| Err(MathError::InvalidParameter(why.to_string()));
    if degree == 0 || degree > STACK_DEGREE || points.len() <= degree {
        return bad("a spline needs a degree from 1 to 15 and more points than that");
    }
    if points.len() != params.len() || !params.windows(2).all(|w| w[0] < w[1]) {
        return bad("a spline needs one parameter for each point, each above the last");
    }
    Ok(())
}

/// Each point's distance along the polygon through them, from 0 to 1. `None`
/// where two neighbours coincide.
pub fn chord_parameters(points: &[Point3]) -> Option<Vec<f64>> {
    let mut out = vec![0.0];
    let mut run = 0.0;
    for w in points.windows(2) {
        let step = w[0].distance(&w[1]);
        if !(step > 0.0) {
            return None;
        }
        run += step;
        out.push(run);
    }
    let n = out.len();
    out.iter_mut().for_each(|t| *t /= run);
    if n > 1 {
        out[n - 1] = 1.0;
    }
    Some(out)
}

/// The control points and knots of the spline of `degree` through every one
/// of `points`, each at its own of `params`: clamped, with averaged knots
/// (Piegl & Tiller A9.1, eq. 9.8).
pub fn interpolate(
    points: &[Point3],
    params: &[f64],
    degree: usize,
) -> MathResult<(Vec<Point3>, Vec<f64>)> {
    check(points, params, degree)?;
    let (n, p) = (points.len(), degree);
    let inside: Vec<f64> = (1..n - p)
        .map(|j| params[j..j + p].iter().sum::<f64>() / p as f64)
        .collect();
    interpolate_over(points, params, degree, &inside)
}

/// The same with the inner knots given, one fewer than there are points past
/// `degree`: a knot given twice lets the second derivative jump there. An
/// error where some stretch has more knots than points to settle them
/// (Schoenberg and Whitney's condition).
pub fn interpolate_over(
    points: &[Point3],
    params: &[f64],
    degree: usize,
    inside: &[f64],
) -> MathResult<(Vec<Point3>, Vec<f64>)> {
    check(points, params, degree)?;
    let (n, p) = (points.len(), degree);
    if inside.len() + p + 1 != n {
        return Err(MathError::InvalidParameter(
            "a spline through points needs a knot for each point past its degree".to_string(),
        ));
    }
    let mut knots = vec![params[0]; p + 1];
    knots.extend(inside);
    knots.extend(std::iter::repeat_n(params[n - 1], p + 1));
    let mut band = Band::new(n, p);
    for (i, &u) in params.iter().enumerate() {
        let (first, basis) = basis_values(&knots, p, n, u);
        for (j, b) in basis[..=p].iter().enumerate() {
            let col = first + j;
            if *b == 0.0 {
                continue;
            }
            if col.abs_diff(i) > p {
                return Err(MathError::SingularMatrix);
            }
            *band.at(i, col) = *b;
        }
    }
    let mut x = points.to_vec();
    band.solve(&mut x).ok_or(MathError::SingularMatrix)?;
    Ok((x, knots))
}

/// The control points `P` of the closed uniform cubic with
/// `(P[i] + 4 P[i+1] + P[i+2]) / 6 = points[i]`, indices round the loop.
pub fn interpolate_closed_uniform(points: &[Point3]) -> MathResult<Vec<Point3>> {
    let n = points.len();
    if n < 3 {
        return Err(MathError::InvalidParameter(
            "a closed cubic needs at least 3 points".to_string(),
        ));
    }
    // For Q[i] = P[i+1] the system is 1-4-1 with a one in each far corner:
    // those are taken out and put back by one correction (Sherman-Morrison).
    let solve = |rhs: &mut [Vector3]| {
        let mut band = Band::new(n, 1);
        for i in 0..n {
            *band.at(i, i) = 4.0;
            if i > 0 {
                *band.at(i, i - 1) = 1.0;
            }
            if i + 1 < n {
                *band.at(i, i + 1) = 1.0;
            }
        }
        *band.at(0, 0) = 8.0;
        *band.at(n - 1, n - 1) = 4.25;
        band.solve(rhs).ok_or(MathError::SingularMatrix)
    };
    let mut y: Vec<Vector3> = points.iter().map(|p| *p * 6.0).collect();
    solve(&mut y)?;
    let mut z = vec![Vector3::ZERO; n];
    z[0].x = -4.0;
    z[n - 1].x = 1.0;
    solve(&mut z)?;
    let last = -0.25;
    let share = 1.0 + z[0].x + last * z[n - 1].x;
    let lift = (y[0] + y[n - 1] * last) / share;
    let q = |i: usize| y[i] - lift * z[i].x;
    Ok((0..n).map(|i| q((i + n - 1) % n)).collect())
}

/// The control points and knots of a spline of `degree` that passes within
/// `tolerance` of every point at its own parameter, and through the first and
/// the last: least squares, with a knot added inside each span that misses
/// until none does. `Ok(None)` where that takes as many control points as
/// there are points to pass, near enough; [`interpolate`] is then the curve.
pub fn approximate(
    points: &[Point3],
    params: &[f64],
    degree: usize,
    tolerance: f64,
) -> MathResult<Option<(Vec<Point3>, Vec<f64>)>> {
    check(points, params, degree)?;
    let (m, p) = (points.len(), degree);
    // The points each span starts and ends with, as indices into `params`.
    let mut cuts = vec![0usize, m - 1];
    loop {
        let count = p + cuts.len() - 1;
        if count + 2 > m / 2 {
            return Ok(None);
        }
        let mut knots = vec![params[0]; p + 1];
        // Half way between two points, so none sits on a knot.
        knots.extend(
            cuts[1..cuts.len() - 1]
                .iter()
                .map(|&i| 0.5 * (params[i] + params[i + 1])),
        );
        knots.extend(std::iter::repeat_n(params[m - 1], p + 1));
        let Some(ctrl) = least_squares(points, params, p, &knots, count) else {
            return Ok(None);
        };
        let mut worst = vec![0.0f64; cuts.len() - 1];
        let mut span = 0;
        for i in 0..m {
            while span + 2 < cuts.len() && i > cuts[span + 1] {
                span += 1;
            }
            let (first, basis) = basis_values(&knots, p, count, params[i]);
            let at = (0..=p).fold(Vector3::ZERO, |s, j| s + ctrl[first + j] * basis[j]);
            worst[span] = worst[span].max(at.distance(&points[i]));
        }
        if worst.iter().all(|e| *e <= tolerance) {
            return Ok(Some((ctrl, knots)));
        }
        let mut next = vec![0usize];
        for (w, e) in cuts.windows(2).zip(&worst) {
            if *e > tolerance {
                // Every span keeps two points, so the system stays definite.
                if w[1] - w[0] < 4 {
                    return Ok(None);
                }
                next.push((w[0] + w[1]) / 2);
            }
            next.push(w[1]);
        }
        cuts = next;
    }
}

/// The `count` control points over `knots` nearest `points` in the sum of
/// squares, the first and the last held on the ends.
fn least_squares(
    points: &[Point3],
    params: &[f64],
    p: usize,
    knots: &[f64],
    count: usize,
) -> Option<Vec<Point3>> {
    let (m, inner) = (points.len(), count - 2);
    let ends = [points[0], points[m - 1]];
    if inner == 0 {
        return Some(ends.to_vec());
    }
    let mut band = Band::new(inner, p);
    let mut x = vec![Vector3::ZERO; inner];
    for i in 1..m - 1 {
        let (first, basis) = basis_values(knots, p, count, params[i]);
        let mut rest = points[i];
        if first == 0 {
            rest -= ends[0] * basis[0];
        }
        if first + p == count - 1 {
            rest -= ends[1] * basis[p];
        }
        for j in 0..=p {
            let row = first + j;
            if row == 0 || row == count - 1 {
                continue;
            }
            x[row - 1] += rest * basis[j];
            for k in 0..=p {
                let col = first + k;
                if col > 0 && col < count - 1 {
                    *band.at(row - 1, col - 1) += basis[j] * basis[k];
                }
            }
        }
    }
    band.solve(&mut x)?;
    let mut out = vec![ends[0]];
    out.extend(x);
    out.push(ends[1]);
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::spline_view::CurveView;
    use super::*;

    fn helix(n: usize) -> Vec<Point3> {
        (0..n)
            .map(|i| {
                let t = 9.0 * (i as f64 / (n - 1) as f64).powf(1.3);
                Point3::new(5.0 * t.cos(), 5.0 * t.sin(), 0.4 * t)
            })
            .collect()
    }

    /// A cubic spline whose third derivative jumps, integrated once more: its
    /// second jumps, and one with a double knot there is through it exactly.
    #[test]
    fn a_double_knot_follows_a_jump_in_the_second_derivative() {
        let f = |t: f64| {
            Point3::new(
                t,
                t * t + if t > 1.0 { (t - 1.0).powi(2) } else { 0.0 },
                0.0,
            )
        };
        let params: Vec<f64> = (0..=8).map(|i| i as f64 * 0.25).collect();
        let points: Vec<Point3> = params.iter().map(|t| f(*t)).collect();
        let inside = [0.5, 1.0, 1.0, 1.3, 1.6];
        let (ctrl, knots) = interpolate_over(&points, &params, 3, &inside).unwrap();
        for i in 0..=100 {
            let u = i as f64 * 0.02;
            let (first, basis) = basis_values(&knots, 3, ctrl.len(), u);
            let q = (0..4).fold(Vector3::ZERO, |s, j| s + ctrl[first + j] * basis[j]);
            assert!(q.distance(&f(u)) < 1e-12);
        }
        assert!(interpolate_over(&points, &params, 3, &inside[1..]).is_err());
    }

    #[test]
    fn the_curve_passes_every_point_at_its_parameter() {
        for degree in 1..=5 {
            for n in [degree + 1, 12, 400] {
                if n <= degree {
                    continue;
                }
                let p = helix(n);
                let t = chord_parameters(&p).unwrap();
                let (c, k) = interpolate(&p, &t, degree).unwrap();
                let w = vec![1.0; c.len()];
                let v = CurveView::new(degree, &c, &w, &k).unwrap();
                for (p, t) in p.iter().zip(&t) {
                    assert!(
                        v.point(*t).distance(p) < 1e-11,
                        "degree {degree}, {n} points"
                    );
                }
            }
        }
    }

    #[test]
    fn the_closed_cubic_passes_every_point() {
        for n in [3, 4, 5, 40] {
            let p: Vec<Point3> = (0..n)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / n as f64;
                    Point3::new(3.0 * a.cos(), 2.0 * a.sin(), (2.0 * a).cos())
                })
                .collect();
            let c = interpolate_closed_uniform(&p).unwrap();
            for i in 0..n {
                let at = (c[i] + c[(i + 1) % n] * 4.0 + c[(i + 2) % n]) / 6.0;
                assert!(at.distance(&p[i]) < 1e-13, "{n} points");
            }
        }
    }

    #[test]
    fn a_fit_keeps_its_tolerance_with_far_fewer_control_points() {
        let p = helix(600);
        let t = chord_parameters(&p).unwrap();
        let mut last = 0;
        for tolerance in [1e-2, 1e-4, 1e-6] {
            let (c, k) = approximate(&p, &t, 3, tolerance).unwrap().unwrap();
            let w = vec![1.0; c.len()];
            let v = CurveView::new(3, &c, &w, &k).unwrap();
            for (p, t) in p.iter().zip(&t) {
                assert!(v.point(*t).distance(p) <= tolerance);
            }
            assert!(c[0] == p[0] && c[c.len() - 1] == p[599]);
            assert!(
                c.len() > last && c.len() < 200,
                "{} for {tolerance}",
                c.len()
            );
            last = c.len();
        }
        // Closer than any fit but the curve through them all.
        assert!(approximate(&p, &t, 3, 0.0).unwrap().is_none());
    }

    #[test]
    fn a_corner_gathers_the_knots() {
        let p: Vec<Point3> = (0..=400)
            .map(|i| {
                let x = i as f64 / 200.0 - 1.0;
                Point3::new(x, x.abs(), 0.0)
            })
            .collect();
        let t = chord_parameters(&p).unwrap();
        let (_, k) = approximate(&p, &t, 3, 5e-3).unwrap().unwrap();
        let near = k[4..k.len() - 4].iter().filter(|u| (*u - 0.5).abs() < 0.13);
        assert!(2 * near.count() > k.len() - 8, "{k:?}");
    }

    #[test]
    fn what_cannot_be_fitted_is_refused() {
        let p = helix(5);
        assert!(interpolate(&p, &[0.0, 0.2, 0.2, 0.6, 1.0], 3).is_err());
        assert!(interpolate(&p, &[0.0, 1.0], 3).is_err());
        assert!(interpolate(&p[..3], &[0.0, 0.5, 1.0], 3).is_err());
        assert!(chord_parameters(&[p[0], p[0], p[1]]).is_none());
        assert!(interpolate_closed_uniform(&p[..2]).is_err());
    }
}
