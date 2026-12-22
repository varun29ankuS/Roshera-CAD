//! Circles and ellipses `c + u cos t + v sin t`: nearest points, lengths,
//! extents and spline forms, each from a closed form.

use super::polynomial::real_roots;
use super::{Point3, Vector3};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Carlson's symmetric elliptic integral of the first kind, `R_F(x, y, z)`,
/// its arguments not negative and at most one of them zero (Carlson,
/// "Numerical computation of real or complex elliptic integrals", 1995).
pub fn carlson_rf(x: f64, y: f64, z: f64) -> f64 {
    let (mut x, mut y, mut z) = (x, y, z);
    let mut mean = (x + y + z) / 3.0;
    // The remainder falls as the sixth power of this.
    let mut spread = (mean - x).abs().max((mean - y).abs()).max((mean - z).abs());
    while spread > 1e-3 * mean {
        let (a, b, c) = (x.sqrt(), y.sqrt(), z.sqrt());
        let l = a * b + a * c + b * c;
        x = 0.25 * (x + l);
        y = 0.25 * (y + l);
        z = 0.25 * (z + l);
        mean = 0.25 * (mean + l);
        spread *= 0.25;
    }
    let (p, q) = ((mean - x) / mean, (mean - y) / mean);
    let r = -(p + q);
    let e2 = p * q - r * r;
    let e3 = p * q * r;
    (1.0 - e2 / 10.0 + e3 / 14.0 + e2 * e2 / 24.0 - 3.0 * e2 * e3 / 44.0) / mean.sqrt()
}

/// Carlson's symmetric elliptic integral of the second kind, `R_D(x, y, z)`:
/// `x` and `y` not negative and at most one of them zero, `z` positive.
pub fn carlson_rd(x: f64, y: f64, z: f64) -> f64 {
    let (mut x, mut y, mut z) = (x, y, z);
    let mut mean = (x + y + 3.0 * z) / 5.0;
    let mut spread = (mean - x).abs().max((mean - y).abs()).max((mean - z).abs());
    let (mut sum, mut scale) = (0.0, 1.0);
    while spread > 1e-3 * mean {
        let (a, b, c) = (x.sqrt(), y.sqrt(), z.sqrt());
        let l = a * b + a * c + b * c;
        sum += scale / (c * (z + l));
        scale *= 0.25;
        x = 0.25 * (x + l);
        y = 0.25 * (y + l);
        z = 0.25 * (z + l);
        mean = 0.25 * (mean + l);
        spread *= 0.25;
    }
    let (p, q) = ((mean - x) / mean, (mean - y) / mean);
    let r = -(p + q) / 3.0;
    let (pq, rr) = (p * q, r * r);
    let e2 = pq - 6.0 * rr;
    let e3 = (3.0 * pq - 8.0 * rr) * r;
    let e4 = 3.0 * (pq - rr) * rr;
    let e5 = pq * rr * r;
    let series = 1.0 - 3.0 * e2 / 14.0 + e3 / 6.0 + 9.0 * e2 * e2 / 88.0
        - 3.0 * e4 / 22.0
        - 9.0 * e2 * e3 / 52.0
        + 3.0 * e5 / 26.0;
    3.0 * sum + scale * series / (mean * mean.sqrt())
}

/// The length of the ellipse `(a cos t, b sin t)` from `t = 0` to `t`, less
/// than nothing for `t` below it: Legendre's integral of the second kind, by
/// way of Carlson's.
pub fn ellipse_length_to(a: f64, b: f64, t: f64) -> f64 {
    let m = 1.0 - (a / b) * (a / b);
    let within = |t: f64| {
        let (s, c) = t.sin_cos();
        let (s2, c2) = (s * s, c * c);
        let y = 1.0 - m * s2;
        b * s * (carlson_rf(c2, y, 1.0) - m * s2 * carlson_rd(c2, y, 1.0) / 3.0)
    };
    let halves = (t / PI).round();
    let whole = if halves == 0.0 {
        0.0
    } else {
        2.0 * halves * within(FRAC_PI_2)
    };
    whole + within(t - halves * PI)
}

/// The parameter `length` on from `from` along the ellipse
/// `(a cos t, b sin t)`.
pub fn ellipse_parameter_at_length(a: f64, b: f64, from: f64, length: f64) -> f64 {
    let start = ellipse_length_to(a, b, from);
    let (slow, fast) = (a.min(b), a.max(b));
    let (mut lo, mut hi) = if length >= 0.0 {
        (from + length / fast, from + length / slow)
    } else {
        (from + length / slow, from + length / fast)
    };
    let mut t = 0.5 * (lo + hi);
    for _ in 0..60 {
        let short = ellipse_length_to(a, b, t) - start - length;
        if short > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        let (s, c) = t.sin_cos();
        let newton = t - short / (a * s).hypot(b * c);
        let next = if newton >= lo && newton <= hi {
            newton
        } else {
            0.5 * (lo + hi)
        };
        let step = (next - t).abs();
        t = next;
        if step <= 4.0 * f64::EPSILON * t.abs().max(1.0) {
            break;
        }
    }
    t
}

/// The parameters in `(-pi, pi]` of the points of the ellipse
/// `(a cos t, b sin t)` where the way to `(x, y)` is square to it: two to
/// four, the nearest and the farthest among them. None where every point is
/// one: the centre of a circle.
pub fn ellipse_feet(a: f64, b: f64, x: f64, y: f64) -> Vec<f64> {
    // With k = b^2 - a^2, the feet are the roots of
    // k sin t cos t + a x sin t - b y cos t, a quartic in tan(t / 2). Each
    // half of the ellipse is taken about its own middle, where that tangent
    // stays within one.
    let k = (b - a) * (b + a);
    let mut out: Vec<f64> = Vec::with_capacity(4);
    for (side, about) in [(1.0, 0.0), (-1.0, PI)] {
        let (ax, by) = (side * a * x, side * b * y);
        let c = [-by, 2.0 * (ax + k), 0.0, 2.0 * (ax - k), by];
        let Some(roots) = real_roots(&c, -1.0, 1.0, 1e-9) else {
            continue;
        };
        for s in roots.iter() {
            let mut t = 2.0 * s.atan();
            for _ in 0..3 {
                let (sn, cs) = t.sin_cos();
                let f = k * sn * cs + ax * sn - by * cs;
                let d = k * (cs * cs - sn * sn) + ax * cs + by * sn;
                let step = f / d;
                if !(step.abs() < 1e-3) {
                    break;
                }
                t -= step;
            }
            let t = t + about;
            let t = if t > PI { t - TAU } else { t };
            if !out.iter().any(|o| (o - t).abs() < 1e-12) {
                out.push(t);
            }
        }
    }
    out
}

/// The parameter in `[lo, hi]` of the point of the ellipse
/// `(a cos t, b sin t)` nearest `(x, y)`.
pub fn ellipse_nearest(a: f64, b: f64, x: f64, y: f64, lo: f64, hi: f64) -> f64 {
    let far = |t: f64| {
        let (s, c) = t.sin_cos();
        (a * c - x).hypot(b * s - y)
    };
    let mut best = (far(lo), lo);
    let mut take = |t: f64| {
        let d = far(t);
        if d < best.0 {
            best = (d, t);
        }
    };
    take(hi);
    for t in ellipse_feet(a, b, x, y) {
        let t = lo + (t - lo).rem_euclid(TAU);
        if t <= hi {
            take(t);
        }
    }
    best.1
}

/// The angle `turn` brought within a sweep from zero to `sweep`, which may run
/// backwards: itself, a whole turn added or taken where that is what it needs,
/// or, in the gap a part turn leaves, the nearer end.
pub fn within_sweep(turn: f64, sweep: f64) -> f64 {
    let whole = sweep.abs();
    let past = (turn * sweep.signum()).rem_euclid(TAU);
    if past <= whole {
        past * sweep.signum()
    } else if past - whole <= TAU - past {
        sweep
    } else {
        0.0
    }
}

/// The least and the greatest of `u cos t + v sin t` over `[lo, hi]`.
pub fn reach(u: f64, v: f64, lo: f64, hi: f64) -> (f64, f64) {
    let at = |t: f64| u * t.cos() + v * t.sin();
    let (p, q) = (at(lo), at(hi));
    let (mut least, mut most) = (p.min(q), p.max(q));
    let top = v.atan2(u);
    let size = u.hypot(v);
    if (top - lo).rem_euclid(TAU) <= hi - lo {
        most = size;
    }
    if (top + PI - lo).rem_euclid(TAU) <= hi - lo {
        least = -size;
    }
    (least, most)
}

/// `c + u cos t + v sin t` from `from` over `sweep` as a rational quadratic
/// spline over `[0, 1]`: its control points, weights and knots. Exact: a
/// quarter turn at most to a piece, the middle control point of each where
/// the tangents at its ends meet.
pub fn as_spline(
    c: Point3,
    u: Vector3,
    v: Vector3,
    from: f64,
    sweep: f64,
) -> (Vec<Point3>, Vec<f64>, Vec<f64>) {
    // A hair over a whole number of quarters is that many.
    let pieces = ((sweep.abs() / FRAC_PI_2 - 1e-12).ceil() as usize).max(1);
    let half = 0.5 * sweep / pieces as f64;
    let w = half.cos();
    let mut points = Vec::with_capacity(2 * pieces + 1);
    let mut weights = Vec::with_capacity(2 * pieces + 1);
    for i in 0..=2 * pieces {
        let (sn, cs) = (from + half * i as f64).sin_cos();
        let out = u * cs + v * sn;
        if i % 2 == 0 {
            points.push(c + out);
            weights.push(1.0);
        } else {
            points.push(c + out / w);
            weights.push(w);
        }
    }
    let mut knots = vec![0.0; 3];
    for i in 1..pieces {
        knots.extend([i as f64 / pieces as f64; 2]);
    }
    knots.extend([1.0; 3]);
    (points, weights, knots)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn carlsons_integrals_match_the_published_values() {
        // Carlson 1995, section 3.
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-13 * b.abs(), "{a} for {b}");
        close(carlson_rf(1.0, 2.0, 0.0), 1.3110287771461);
        close(carlson_rf(2.0, 3.0, 4.0), 0.58408284167715);
        close(carlson_rd(0.0, 2.0, 1.0), 1.7972103521034);
        close(carlson_rd(2.0, 3.0, 4.0), 0.16510527294261);
    }

    #[test]
    fn lengths_match_the_chords_and_come_back() {
        for (a, b) in [(5.0, 2.0), (2.0, 5.0), (3.0, 3.0), (100.0, 0.5)] {
            for (lo, hi) in [(0.0, TAU), (0.3, 2.9), (5.0, 7.5), (-4.0, 9.0)] {
                let run = |n: usize| -> f64 {
                    let p = |i: usize| {
                        let (s, c) = (lo + (hi - lo) * i as f64 / n as f64).sin_cos();
                        (a * c, b * s)
                    };
                    (0..n)
                        .map(|i| (p(i), p(i + 1)))
                        .map(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1))
                        .sum()
                };
                let want = (4.0 * run(200_000) - run(100_000)) / 3.0;
                let got = ellipse_length_to(a, b, hi) - ellipse_length_to(a, b, lo);
                assert!(
                    (got - want).abs() < 1e-8 * want,
                    "{a} {b}: {got} for {want}"
                );
                for k in [0.0, 0.2, 0.77, 1.0] {
                    let t = ellipse_parameter_at_length(a, b, lo, k * got);
                    let there = ellipse_length_to(a, b, t) - ellipse_length_to(a, b, lo);
                    assert!((there - k * got).abs() < 1e-12 * got);
                }
            }
        }
    }

    #[test]
    fn the_nearest_point_beats_every_sample() {
        for (a, b) in [(5.0, 2.0), (2.0, 5.0), (3.0, 3.0), (50.0, 0.2)] {
            for (lo, hi) in [(0.0, TAU), (0.3, 2.9), (5.0, 7.5)] {
                for i in 0..400 {
                    // The centre, both axes and the evolute's cusps with them.
                    let x = [0.0, 0.3, -1.7, a, (a * a - b * b) / a][i % 5];
                    let y = [0.0, 0.2, -2.4, 7.0, (b * b - a * a) / b, 1e-9, b, -b][i % 8];
                    let far = |t: f64| (a * t.cos() - x).hypot(b * t.sin() - y);
                    let t = ellipse_nearest(a, b, x, y, lo, hi);
                    assert!((lo..=hi).contains(&t));
                    let least = (0..=2000)
                        .map(|k| far(lo + (hi - lo) * k as f64 / 2000.0))
                        .fold(f64::INFINITY, f64::min);
                    assert!(
                        far(t) <= least + 1e-13,
                        "({x}, {y}): {} for {least}",
                        far(t)
                    );
                }
            }
        }
    }

    #[test]
    fn a_turn_in_the_gap_goes_to_the_nearer_end() {
        for sweep in [1.0, -1.0] {
            assert_eq!(within_sweep(0.4 * sweep, sweep), 0.4 * sweep);
            let round = within_sweep((0.4 - TAU) * sweep, sweep);
            assert!((round - 0.4 * sweep).abs() < 1e-15);
            assert_eq!(within_sweep(1.2 * sweep, sweep), sweep);
            assert_eq!(within_sweep(-1e-17 * sweep, sweep), 0.0);
            assert_eq!(within_sweep(-0.3 * sweep, sweep), 0.0);
        }
        assert_eq!(within_sweep(3.0, TAU), 3.0);
        assert_eq!(within_sweep(3.0, 0.0), 0.0);
    }

    #[test]
    fn the_reach_is_that_of_the_samples() {
        for (lo, hi) in [(0.0, TAU), (0.3, 2.9), (5.0, 7.5), (-3.0, -2.5)] {
            for (u, v) in [(1.0, 0.0), (0.0, 1.0), (-2.0, 3.0), (0.4, -0.1)] {
                let (least, most) = reach(u, v, lo, hi);
                let (mut p, mut q) = (f64::INFINITY, f64::NEG_INFINITY);
                for k in 0..=20_000 {
                    let t = lo + (hi - lo) * k as f64 / 20_000.0;
                    let r = u * t.cos() + v * t.sin();
                    (p, q) = (p.min(r), q.max(r));
                }
                assert!(least <= p + 1e-15 && p - least < 1e-6);
                assert!(most >= q - 1e-15 && most - q < 1e-6);
            }
        }
    }
}
