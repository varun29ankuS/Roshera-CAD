//! Linear solvers for spline collocation, and bisection.
//!
//! Ported from springrep `src/numeric.rs` (`solve_dense`, `solve_banded`,
//! `solve_cyclic`, `bisect`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

// Reason: dense and banded elimination index rows and columns by position;
// every index is bounded by the system's size, checked on entry.
#![allow(clippy::indexing_slicing)]

use super::error::GeneralSsiError;

type Result<T> = std::result::Result<T, GeneralSsiError>;

const SINGULAR: GeneralSsiError = GeneralSsiError::Numerical("singular linear system");

/// One row of a sparse system: its first column and the values of the
/// columns that follow.
pub(crate) type SparseRow = (usize, Vec<f64>);

/// Solves `a x = b` by Gaussian elimination with partial pivoting. `a` is
/// row-major `n × n`, and `b` holds `k` right-hand sides as `n` rows of `k`.
pub(crate) fn solve_dense(
    mut a: Vec<f64>,
    mut b: Vec<f64>,
    n: usize,
    k: usize,
) -> Result<Vec<f64>> {
    if a.len() != n * n || b.len() != n * k {
        return Err(SINGULAR);
    }
    for col in 0..n {
        let piv = (col..n)
            .max_by(|&i, &j| a[i * n + col].abs().total_cmp(&a[j * n + col].abs()))
            .unwrap_or(col);
        if a[piv * n + col].abs() < 1e-300 {
            return Err(SINGULAR);
        }
        if piv != col {
            for j in 0..n {
                a.swap(piv * n + j, col * n + j);
            }
            for j in 0..k {
                b.swap(piv * k + j, col * k + j);
            }
        }
        let d = a[col * n + col];
        for row in col + 1..n {
            let f = a[row * n + col] / d;
            if f == 0.0 {
                continue;
            }
            for j in col..n {
                a[row * n + j] -= f * a[col * n + j];
            }
            for j in 0..k {
                b[row * k + j] -= f * b[col * k + j];
            }
        }
    }
    for col in (0..n).rev() {
        let d = a[col * n + col];
        for j in 0..k {
            let mut s = b[col * k + j];
            for i in col + 1..n {
                s -= a[col * n + i] * b[i * k + j];
            }
            b[col * k + j] = s / d;
        }
    }
    Ok(b)
}

/// Solves `a x = b` where each row of `a` is a short run of columns, by
/// Gaussian elimination with partial pivoting among the rows that reach each
/// column. Banded rows (B-spline collocation) cost `O(n w²)` for bandwidth
/// `w`; `b` is as in [`solve_dense`].
pub(crate) fn solve_banded(rows: Vec<SparseRow>, mut b: Vec<f64>, k: usize) -> Result<Vec<f64>> {
    let n = rows.len();
    if b.len() != n * k {
        return Err(SINGULAR);
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&r| rows[r].0);
    let mut rows: Vec<Option<SparseRow>> = rows.into_iter().map(Some).collect();
    let mut next = 0;
    let mut active: Vec<usize> = Vec::new();
    // The pivot row of each column, with its right-hand sides.
    let mut upper: Vec<(Vec<f64>, Vec<f64>)> = Vec::with_capacity(n);
    for col in 0..n {
        while next < n && rows[order[next]].as_ref().is_some_and(|r| r.0 <= col) {
            active.push(order[next]);
            next += 1;
        }
        let piv = active
            .iter()
            .enumerate()
            .filter_map(|(i, &r)| {
                let row = rows[r].as_ref()?;
                (row.0 == col).then(|| (i, row.1.first().copied().unwrap_or(0.0).abs()))
            })
            .max_by(|x, y| x.1.total_cmp(&y.1))
            .filter(|&(_, v)| v >= 1e-300)
            .ok_or(SINGULAR)?
            .0;
        let pr = active.swap_remove(piv);
        let (_, pv) = rows[pr].take().ok_or(SINGULAR)?;
        let pb: Vec<f64> = b[pr * k..pr * k + k].to_vec();
        let p0 = pv.first().copied().ok_or(SINGULAR)?;
        for &r in &active {
            let row = rows[r].as_mut().ok_or(SINGULAR)?;
            if row.0 != col {
                return Err(SINGULAR);
            }
            let f = row.1.first().copied().unwrap_or(0.0) / p0;
            let len = row.1.len().max(pv.len());
            let vals: Vec<f64> = (1..len)
                .map(|j| {
                    row.1.get(j).copied().unwrap_or(0.0) - f * pv.get(j).copied().unwrap_or(0.0)
                })
                .collect();
            *row = (col + 1, vals);
            for j in 0..k {
                b[r * k + j] -= f * pb[j];
            }
        }
        upper.push((pv, pb));
    }
    let mut x = vec![0.0; n * k];
    for col in (0..n).rev() {
        let (pv, pb) = &upper[col];
        for j in 0..k {
            let mut s = pb[j];
            for (i, &a) in pv.iter().enumerate().skip(1) {
                if col + i >= n {
                    return Err(SINGULAR);
                }
                s -= a * x[(col + i) * k + j];
            }
            x[col * k + j] = s / pv[0];
        }
    }
    Ok(x)
}

/// Solves `a x = b` where each row of `a` is a short run of columns that may
/// wrap past the last column to the first, as a periodic spline's collocation
/// does. Each row's largest value should lie on the diagonal: the last `w`
/// rows and columns (`w` the longest run) are solved as a border round the
/// banded rest, so the cost stays linear in `n`.
pub(crate) fn solve_cyclic(rows: Vec<SparseRow>, b: Vec<f64>, k: usize) -> Result<Vec<f64>> {
    let n = rows.len();
    if b.len() != n * k || n == 0 {
        return Err(SINGULAR);
    }
    let w = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    if n <= 4 * w + 4 {
        let mut a = vec![0.0; n * n];
        for (r, (lo, vals)) in rows.iter().enumerate() {
            for (j, v) in vals.iter().enumerate() {
                a[r * n + (lo + j) % n] += v;
            }
        }
        return solve_dense(a, b, n, k);
    }
    let m = n - w;
    // The inner rows, with each one's border columns as extra right-hand sides.
    let kk = k + w;
    let mut inner = Vec::with_capacity(m);
    let mut rhs = vec![0.0; m * kk];
    let mut lower = vec![0.0; w * m];
    let mut corner = vec![0.0; w * w];
    for (r, (lo, vals)) in rows.into_iter().enumerate() {
        let mut band: Vec<(usize, f64)> = Vec::new();
        for (j, v) in vals.into_iter().enumerate() {
            let c = (lo + j) % n;
            match (r < m, c < m) {
                (true, true) => band.push((c, v)),
                (true, false) => rhs[r * kk + k + c - m] += v,
                (false, true) => lower[(r - m) * m + c] += v,
                (false, false) => corner[(r - m) * w + c - m] += v,
            }
        }
        if r < m {
            let lo = band.iter().map(|e| e.0).min().unwrap_or(r);
            let hi = band.iter().map(|e| e.0).max().unwrap_or(r);
            let mut run = vec![0.0; hi + 1 - lo];
            for (c, v) in band {
                run[c - lo] += v;
            }
            inner.push((lo, run));
            rhs[r * kk..r * kk + k].copy_from_slice(&b[r * k..r * k + k]);
        }
    }
    let y = solve_banded(inner, rhs, kk)?;
    // The border's Schur complement, corner − lower · y_border, against
    // b_border − lower · y_b.
    let mut s = corner;
    let mut sb: Vec<f64> = b[m * k..].to_vec();
    for r in 0..w {
        for c in 0..m {
            let l = lower[r * m + c];
            if l == 0.0 {
                continue;
            }
            for j in 0..w {
                s[r * w + j] -= l * y[c * kk + k + j];
            }
            for j in 0..k {
                sb[r * k + j] -= l * y[c * kk + j];
            }
        }
    }
    let border = solve_dense(s, sb, w, k)?;
    let mut x = vec![0.0; n * k];
    for c in 0..m {
        for j in 0..k {
            let mut v = y[c * kk + j];
            for q in 0..w {
                v -= y[c * kk + k + q] * border[q * k + j];
            }
            x[c * k + j] = v;
        }
    }
    x[m * k..].copy_from_slice(&border);
    Ok(x)
}

/// A root of `f` in [a, b] where `f(a)` and `f(b)` differ in sign, by
/// bisection to full precision.
pub(crate) fn bisect(f: &mut impl FnMut(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    let mut fa = f(a);
    for _ in 0..200 {
        let m = 0.5 * (a + b);
        if m <= a || m >= b {
            break;
        }
        let fm = f(m);
        if fm == 0.0 {
            return m;
        }
        if (fm < 0.0) == (fa < 0.0) {
            a = m;
            fa = fm;
        } else {
            b = m;
        }
    }
    0.5 * (a + b)
}
