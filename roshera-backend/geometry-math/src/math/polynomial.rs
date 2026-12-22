//! Real roots of a polynomial.
//!
//! Between two neighbouring turning points a polynomial only rises or only
//! falls, so it has at most one root there and a change of sign shows it. The
//! turning points are the roots of the derivative, one degree lower, and so on
//! down to a quadratic (C. Yuksel, "High-Performance Polynomial Root Finding
//! for Graphics", 2022). Nothing is compared with a fixed size: whether a
//! value is zero is judged against the rounding of its own evaluation, so a
//! polynomial and any multiple of it have the same roots.

// Reason: every index is below the number of coefficients, itself at most
// `MAX_COEFFICIENTS`.
#![allow(clippy::indexing_slicing)]

/// The most coefficients [`real_roots`] takes: degree 15.
pub const MAX_COEFFICIENTS: usize = 16;

/// The real roots of a polynomial, in ascending order.
#[derive(Clone, Copy, Debug)]
pub struct Roots {
    at: [f64; MAX_COEFFICIENTS],
    n: usize,
}

impl Roots {
    const NONE: Roots = Roots {
        at: [0.0; MAX_COEFFICIENTS],
        n: 0,
    };

    fn push(&mut self, x: f64, apart: f64) {
        let last = self.n.checked_sub(1).map(|i| self.at[i]);
        if last.is_some_and(|l| x - l <= apart) || self.n == MAX_COEFFICIENTS {
            return;
        }
        self.at[self.n] = x;
        self.n += 1;
    }
}

impl std::ops::Deref for Roots {
    type Target = [f64];
    fn deref(&self) -> &[f64] {
        &self.at[..self.n]
    }
}

/// The value at `x`, the slope there, and the most rounding can have moved
/// the value.
#[inline]
fn value(c: &[f64], x: f64) -> (f64, f64, f64) {
    let (mut f, mut d, mut size) = (0.0f64, 0.0f64, 0.0f64);
    for &k in c.iter().rev() {
        d = d.mul_add(x, f);
        f = f.mul_add(x, k);
        size = size.mul_add(x.abs(), k.abs());
    }
    (f, d, size * f64::EPSILON * 2.0 * c.len() as f64)
}

/// The real roots of `c[0] + c[1] x + c[2] x^2 + ...` within `[lo, hi]`, which
/// may be infinite; roots no more than `apart` from one another count as one,
/// and so does a pair that misses meeting the axis by no more than that. None
/// for a polynomial that is zero throughout or has a coefficient that is not
/// a number. Coefficients past [`MAX_COEFFICIENTS`] must be zero.
pub fn real_roots(c: &[f64], lo: f64, hi: f64, apart: f64) -> Option<Roots> {
    let used = c.iter().rposition(|k| *k != 0.0).map_or(0, |i| i + 1);
    let c = &c[..used];
    if used == 0 || used > MAX_COEFFICIENTS || c.iter().any(|k| !k.is_finite()) {
        return None;
    }
    // No root lies farther out than this (Fujiwara).
    let lead = c[used - 1].abs();
    let reach = c[..used - 1]
        .iter()
        .rev()
        .enumerate()
        .map(|(i, k)| (k.abs() / lead).powf(1.0 / (i + 1) as f64))
        .fold(0.0, f64::max)
        * 2.0;
    if !reach.is_finite() {
        // So small a leading term puts its root beyond any number.
        return real_roots(&c[..used - 1], lo, hi, apart);
    }
    let reach = reach * (1.0 + 1e-12);
    Some(within(c, lo.max(-reach), hi.min(reach), apart))
}

fn within(c: &[f64], lo: f64, hi: f64, apart: f64) -> Roots {
    let mut out = Roots::NONE;
    if !(lo <= hi) || c.len() < 2 {
        return out;
    }
    if c.len() == 2 {
        let x = -c[0] / c[1];
        if x >= lo && x <= hi {
            out.push(x, apart);
        }
        return out;
    }
    let mut slope = [0.0; MAX_COEFFICIENTS];
    for (i, s) in slope.iter_mut().enumerate().take(c.len() - 1) {
        *s = c[i + 1] * (i + 1) as f64;
    }
    let turns = within(&slope[..c.len() - 1], lo, hi, 0.0);
    let mut a = lo;
    let (mut fa, _, ea) = value(c, a);
    if fa.abs() <= ea {
        out.push(a, apart);
    }
    for i in 0..=turns.len() {
        let end = i == turns.len();
        let b = if end { hi } else { turns[i] };
        let (fb, _, eb) = value(c, b);
        if fa * fb < 0.0 {
            out.push(between(c, a, fa, b), apart);
        }
        // Where it turns it may touch the axis and go back.
        let near = if end {
            0.0
        } else {
            0.5 * value(&slope[..c.len() - 1], b).1.abs() * apart * apart
        };
        if fb.abs() <= eb.max(near) {
            out.push(b, apart);
        }
        (a, fa) = (b, fb);
    }
    out
}

/// The one root between `a`, where the value is `fa`, and `b`, where it has
/// the other sign.
fn between(c: &[f64], a: f64, fa: f64, b: f64) -> f64 {
    let (mut lo, mut hi) = (a, b);
    let mut x = 0.5 * (a + b);
    let mut last = hi - lo;
    for _ in 0..200 {
        let (f, d, _) = value(c, x);
        if f == 0.0 {
            return x;
        }
        if (f < 0.0) == (fa < 0.0) {
            lo = x;
        } else {
            hi = x;
        }
        let newton = x - f / d;
        // Half the bracket where Newton leaves it or stops gaining on it.
        let next = if newton > lo && newton < hi && (newton - x).abs() < 0.5 * last {
            newton
        } else {
            0.5 * (lo + hi)
        };
        let step = (next - x).abs();
        if step <= f64::EPSILON * next.abs() || next == lo || next == hi {
            return next;
        }
        last = step;
        x = next;
    }
    x
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::math::utils::{solve_cubic, solve_quartic};
    use crate::math::Tolerance;

    /// The coefficients of `k (x - r0) (x - r1) ...`, lowest first.
    fn with_roots(k: f64, roots: &[f64]) -> Vec<f64> {
        let mut c = vec![k];
        for r in roots {
            c.insert(0, 0.0);
            for i in 0..c.len() - 1 {
                c[i] -= r * c[i + 1];
            }
        }
        c
    }

    fn all(c: &[f64]) -> Vec<f64> {
        real_roots(c, f64::NEG_INFINITY, f64::INFINITY, 1e-7)
            .unwrap()
            .to_vec()
    }

    fn same(got: &[f64], want: &[f64], off: f64) {
        assert!(
            got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() <= off),
            "{got:?} for {want:?}"
        );
    }

    #[test]
    fn a_polynomial_times_a_number_keeps_its_roots() {
        for k in [1e-30, 1e-9, 1.0, -3.0, 1e12] {
            let want = [-4.0, 0.5, 2.0, 7.0];
            let c = with_roots(k, &want);
            same(&all(&c), &want, 1e-12);
            let t = Tolerance::from_distance(1e-6);
            same(&solve_quartic(c[4], c[3], c[2], c[1], c[0], t), &want, 1e-9);
            let c = with_roots(k, &want[1..]);
            same(&solve_cubic(c[3], c[2], c[1], c[0], t), &want[1..], 1e-9);
        }
    }

    #[test]
    fn roots_of_small_and_large_parts_are_told_apart() {
        for size in [1e-4, 1e-2, 1e3, 1e5] {
            let want = [-1.5 * size, 0.25 * size, 0.5 * size, 3.0 * size];
            let c = with_roots(1.0, &want);
            let t = Tolerance::from_distance(1e-7);
            same(
                &solve_quartic(c[4], c[3], c[2], c[1], c[0], t),
                &want,
                1e-9 * size,
            );
        }
    }

    #[test]
    fn a_touch_is_one_root() {
        same(&all(&with_roots(2.0, &[1.0, 1.0])), &[1.0], 1e-7);
        same(&all(&with_roots(2.0, &[1.0, 1.0, 4.0])), &[1.0, 4.0], 1e-7);
        let twice = with_roots(1.0, &[-2.0, -2.0, 3.0, 3.0]);
        same(&all(&twice), &[-2.0, 3.0], 1e-7);
        // Lifted clear of the axis there is none.
        let mut clear = twice;
        clear[0] += 1e-6;
        same(&all(&clear), &[], 0.0);
    }

    #[test]
    fn many_roots_and_ranges() {
        let want: Vec<f64> = (0..9).map(|i| i as f64 * 0.7 - 3.0).collect();
        let c = with_roots(0.3, &want);
        same(&all(&c), &want, 1e-9);
        same(&real_roots(&c, -1.0, 1.0, 1e-9).unwrap(), &want[3..6], 1e-9);
        same(&all(&[1.0, 0.0, 1.0]), &[], 0.0);
        same(&all(&[-6.0, 2.0, 0.0, 0.0]), &[3.0], 1e-15);
        same(&all(&[1.0]), &[], 0.0);
        assert!(real_roots(&[0.0, 0.0], 0.0, 1.0, 0.0).is_none());
        assert!(real_roots(&[1.0, f64::NAN], 0.0, 1.0, 0.0).is_none());
    }
}
