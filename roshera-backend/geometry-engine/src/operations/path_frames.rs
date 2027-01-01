//! An outline's frame carried along a path without turning about it, and one
//! spline of it.
//!
//! The frame `(N, B)` square to the path turns only as the path makes it:
//! `N' = −(N·T')T`, the rotation-minimising frame. That has no closed form on
//! a spline, so it is run along the path in steps far shorter than its bends,
//! by the classical fourth-order rule, and set square again after each. A
//! twist turns it further, evenly in the length gone.
//!
//! A wall of a sweep is `C(t) + a·N(t) + b·B(t)`, so one spline of the three
//! holds every wall. [`Fitted`] goes through them at the Greville abscissae of
//! a quintic on the path's own knots, each span halved until what is off
//! *between* those abscissae, measured there, is as little as asked.

// Reason: rows and columns of one square band of the size it is built with.
#![allow(clippy::indexing_slicing)]

use super::{OperationError, OperationResult};
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Curve, NurbsCurve};

/// The degree the frame is fitted at.
const DEGREE: usize = 5;
/// Places looked at in each span of the fit, none of them an abscissa it goes
/// through: those are the means of five knots, tenths of a span at most, and
/// these are odd elevenths' halves.
const LOOKS: usize = 11;
/// The most spans a fit is given.
const MOST_SPANS: usize = 256;
/// Steps the frame is run in, a radian the path turns, and in all at least.
const STEPS_A_RADIAN: f64 = 128.0;
const LEAST_STEPS: usize = 256;

/// The path and the frame on it at one parameter.
#[derive(Clone, Copy, Debug)]
pub(super) struct Station {
    pub at: Point3,
    /// Unit tangent, and the two axes square to it, with the twist.
    pub t: Vector3,
    pub n: Vector3,
    pub b: Vector3,
    /// The length gone.
    pub gone: f64,
}

impl Station {
    /// Where the outline's point `(a, b)` stands.
    pub fn point(&self, [a, b]: [f64; 2]) -> Point3 {
        self.at + self.n * a + self.b * b
    }
}

/// A path with the frame run along it.
pub(super) struct Carried<'c> {
    path: &'c NurbsCurve,
    /// Parameters of the steps, and the untwisted frame at each.
    steps: Vec<(f64, Station)>,
    twist: f64,
}

/// The path's point, unit tangent, speed, and the tangent's rate.
fn moving(path: &NurbsCurve, t: f64) -> OperationResult<(Point3, Vector3, f64, Vector3)> {
    let d = path.evaluate_derivatives(t, 2)?;
    let (Some(&at), Some(&d1), Some(&d2)) = (d.first(), d.get(1), d.get(2)) else {
        return Err(OperationError::InternalError("a path's derivatives".into()));
    };
    let speed = d1.magnitude();
    let unit = d1.normalize().map_err(|_| {
        OperationError::InvalidGeometry(format!(
            "the path stands still at ({:.4}, {:.4}, {:.4}): a sweep needs a path with a \
             direction everywhere",
            at.x, at.y, at.z
        ))
    })?;
    let rate = (d2 - unit * d2.dot(&unit)) / speed;
    Ok((at, unit, speed, rate))
}

/// The knots inside the path's range and how often each is held.
fn inner_knots(path: &NurbsCurve) -> Vec<(f64, usize)> {
    let mut out: Vec<(f64, usize)> = Vec::new();
    for &k in &path.knots {
        if k <= path.range.start || k >= path.range.end {
            continue;
        }
        match out.last_mut() {
            Some((last, held)) if *last == k => *held += 1,
            _ => out.push((k, 1)),
        }
    }
    out
}

impl<'c> Carried<'c> {
    /// The frame that starts as `x` and `T × x`, turned by `twist` more by the
    /// end. Refused where the path bends abruptly.
    pub fn new(path: &'c NurbsCurve, x: Vector3, twist: f64) -> OperationResult<Self> {
        let inner = inner_knots(path);
        if let Some((k, _)) = inner.iter().find(|(_, held)| held + 2 > path.degree) {
            let p = path.point_at(*k)?;
            return Err(OperationError::InvalidGeometry(format!(
                "the path bends abruptly at ({:.4}, {:.4}, {:.4}), at its knot {k}: a sweep \
                 needs a path whose curvature has no jump. Sweep it in parts and join them",
                p.x, p.y, p.z
            )));
        }
        let mut ends = vec![path.range.start];
        ends.extend(inner.iter().map(|k| k.0));
        ends.push(path.range.end);
        let (at, t, _, _) = moving(path, path.range.start)?;
        let n = (x - t * x.dot(&t)).normalize()?;
        let start = Station {
            at,
            t,
            n,
            b: t.cross(&n),
            gone: 0.0,
        };
        let mut out = Carried {
            path,
            steps: vec![(path.range.start, start)],
            twist,
        };
        for span in ends.windows(2) {
            // How far the path turns over the span, roughly.
            const ROUGH: usize = 32;
            let long = (span[1] - span[0]) / ROUGH as f64;
            let mut turned = 0.0;
            for k in 0..ROUGH {
                turned += moving(path, span[0] + long * (k as f64 + 0.5))?
                    .3
                    .magnitude()
                    * long;
            }
            let least = LEAST_STEPS.div_ceil(ends.len() - 1);
            let count = least.max((turned * STEPS_A_RADIAN).ceil() as usize);
            for k in 1..=count {
                let to = span[0] + (span[1] - span[0]) * k as f64 / count as f64;
                let next = out.stepped(to)?;
                out.steps.push((to, next));
            }
        }
        Ok(out)
    }

    /// The untwisted frame at `to`, from the last step before it.
    fn stepped(&self, to: f64) -> OperationResult<Station> {
        let i = self.steps.partition_point(|s| s.0 <= to).max(1) - 1;
        let (from, s) = self.steps[i];
        let h = to - from;
        let ((_, _, v0, r0), (_, tm, vm, rm), (at, t, v1, r1)) = (
            moving(self.path, from)?,
            moving(self.path, from + 0.5 * h)?,
            moving(self.path, to)?,
        );
        if h == 0.0 {
            return Ok(s);
        }
        let rate = |n: Vector3, t: Vector3, r: Vector3| t * -n.dot(&r);
        let k1 = rate(s.n, s.t, r0);
        let k2 = rate(s.n + k1 * (0.5 * h), tm, rm);
        let k3 = rate(s.n + k2 * (0.5 * h), tm, rm);
        let k4 = rate(s.n + k3 * h, t, r1);
        let n = s.n + (k1 + k2 * 2.0 + k3 * 2.0 + k4) * (h / 6.0);
        let n = (n - t * n.dot(&t)).normalize()?;
        Ok(Station {
            at,
            t,
            n,
            b: t.cross(&n),
            gone: s.gone + h * (v0 + 4.0 * vm + v1) / 6.0,
        })
    }

    /// `∫ (m·N + n·B)·T' dt` over the path, by three Gauss points a step.
    pub fn turning(&self, [m, n]: [f64; 2]) -> OperationResult<f64> {
        const AT: f64 = 0.774_596_669_241_483_4;
        let mut sum = 0.0;
        for w in self.steps.windows(2) {
            let (mid, half) = (0.5 * (w[0].0 + w[1].0), 0.5 * (w[1].0 - w[0].0));
            for (x, weight) in [(-AT, 5.0), (0.0, 8.0), (AT, 5.0)] {
                let t = mid + half * x;
                let s = self.at(t)?;
                let rate = moving(self.path, t)?.3;
                sum += half * weight / 9.0 * (s.n * m + s.b * n).dot(&rate);
            }
        }
        Ok(sum)
    }

    pub fn length(&self) -> f64 {
        self.steps.last().map_or(0.0, |s| s.1.gone)
    }

    /// The frame at `t`, twisted.
    pub fn at(&self, t: f64) -> OperationResult<Station> {
        let mut s = self.stepped(t)?;
        if self.twist != 0.0 {
            let (sin, cos) = (self.twist * s.gone / self.length()).sin_cos();
            (s.n, s.b) = (s.n * cos + s.b * sin, s.b * cos - s.n * sin);
        }
        Ok(s)
    }

    pub fn ends(&self) -> OperationResult<[Station; 2]> {
        Ok([
            self.at(self.path.range.start)?,
            self.at(self.path.range.end)?,
        ])
    }

    /// Refuses a sweep of an outline that reaches `reach` from the path, where
    /// the path bends tighter than that or comes back beside itself: its walls
    /// would run through one another.
    ///
    /// While the path bends with radii over `R > reach`, two sections less than
    /// `πR` apart along it do not meet; two that are farther apart meet only
    /// where the path comes within twice the reach of itself.
    pub fn clears(&self, reach: f64) -> OperationResult<()> {
        let mut tightest = (f64::INFINITY, Point3::ZERO);
        let mut long = 0.0_f64;
        for (i, (t, s)) in self.steps.iter().enumerate() {
            let (_, _, speed, rate) = moving(self.path, *t)?;
            let radius = speed / rate.magnitude().max(f64::MIN_POSITIVE);
            if radius < tightest.0 {
                tightest = (radius, s.at);
            }
            if i > 0 {
                long = long.max(s.gone - self.steps[i - 1].1.gone);
            }
        }
        let (radius, at) = tightest;
        // The bend is read at the steps, a hundredth of a radian apart.
        if radius * 0.999 <= reach {
            return Err(OperationError::InvalidGeometry(format!(
                "the path bends with a radius of {radius:.4} at ({:.4}, {:.4}, {:.4}) and the \
                 outline reaches {reach:.4} from it, so the walls would cross: an outline that \
                 reaches less than {:.4}, or a path that bends no tighter than {reach:.4}, fits",
                at.x,
                at.y,
                at.z,
                super::slanted_end::rounded_down(radius * 0.999)
            )));
        }
        let near = 2.0 * reach + long;
        let apart = std::f64::consts::PI * radius;
        for (i, (_, a)) in self.steps.iter().enumerate() {
            let beyond = self.steps.partition_point(|s| s.1.gone <= a.gone + apart);
            // What is nearer than some distance is passed over that distance on.
            let mut k = beyond.max(i + 1);
            while let Some((_, b)) = self.steps.get(k) {
                let gap = a.at.distance(&b.at);
                if gap <= near {
                    return Err(OperationError::InvalidGeometry(format!(
                        "the path comes back within {gap:.4} of itself at ({:.4}, {:.4}, \
                         {:.4}) and the outline reaches {reach:.4} from it, so the walls may \
                         meet: a sweep needs a path that stays {near:.4} from itself",
                        b.at.x, b.at.y, b.at.z
                    )));
                }
                let free = b.gone + gap - near;
                k = (self.steps.partition_point(|s| s.1.gone < free)).max(k + 1);
            }
        }
        Ok(())
    }
}

/// One quintic spline of the path and its frame.
pub(super) struct Fitted {
    pub degree: usize,
    pub knots: Vec<f64>,
    /// Control points of the path and of the two axes.
    pub path: Vec<Point3>,
    pub n: Vec<Vector3>,
    pub b: Vec<Vector3>,
    /// The most a point of the outline, `reach` from the path, was found off
    /// where it stands, in mm.
    pub off: f64,
}

/// The values of the `DEGREE + 1` basis functions of `knots` that are not
/// zero over the span `s` at `t`: functions `s − DEGREE ..= s`.
fn basis(knots: &[f64], s: usize, t: f64) -> [f64; DEGREE + 1] {
    let mut n = [0.0; DEGREE + 1];
    n[0] = 1.0;
    for p in 1..=DEGREE {
        let mut carry = 0.0;
        for r in 0..p {
            let (lo, hi) = (knots[s + 1 + r - p], knots[s + 1 + r]);
            let part = n[r] / (hi - lo);
            n[r] = carry + (hi - t) * part;
            carry = (t - lo) * part;
        }
        n[p] = carry;
    }
    n
}

/// The span of `knots` that holds `t`, the last one at the end.
fn span(knots: &[f64], t: f64) -> usize {
    let last = knots.len() - DEGREE - 2;
    (knots.partition_point(|k| *k <= t))
        .saturating_sub(1)
        .clamp(DEGREE, last)
}

/// `right`, nine numbers a row, by the band matrix whose row `i` holds `rows[i].1`
/// from column `rows[i].0` on: Gauss's rule with the largest of the column
/// taken first.
fn solved(
    rows: &[(usize, [f64; DEGREE + 1])],
    mut right: Vec<[f64; 9]>,
) -> OperationResult<Vec<[f64; 9]>> {
    let n = rows.len();
    let mut full = vec![vec![0.0; n]; n];
    for (row, (first, values)) in full.iter_mut().zip(rows) {
        row[*first..first + DEGREE + 1].copy_from_slice(values);
    }
    // No row reaches farther than this from the diagonal, or, once rows have
    // changed places, twice as far to the right.
    let reach = DEGREE + 1;
    for c in 0..n {
        let below = (c + reach + 1).min(n);
        let best = (c..below)
            .max_by(|&i, &j| full[i][c].abs().total_cmp(&full[j][c].abs()))
            .unwrap_or(c);
        full.swap(c, best);
        right.swap(c, best);
        if !(full[c][c].abs() > 1e-12) {
            return Err(OperationError::NumericalError(
                "the frame along the path has no spline through it".into(),
            ));
        }
        let end = (c + 2 * reach + 1).min(n);
        for i in c + 1..below {
            let by = full[i][c] / full[c][c];
            if by == 0.0 {
                continue;
            }
            let (above, under) = full.split_at_mut(i);
            for (x, y) in under[0][c..end].iter_mut().zip(&above[c][c..end]) {
                *x -= by * y;
            }
            let from = right[c];
            for (x, y) in right[i].iter_mut().zip(&from) {
                *x -= by * y;
            }
        }
    }
    for c in (0..n).rev() {
        let end = (c + 2 * reach + 1).min(n);
        for k in 0..9 {
            let known: f64 = (c + 1..end).map(|j| full[c][j] * right[j][k]).sum();
            right[c][k] = (right[c][k] - known) / full[c][c];
        }
    }
    Ok(right)
}

fn flat(s: &Station) -> [f64; 9] {
    let (p, n, b) = (s.at, s.n, s.b);
    [p.x, p.y, p.z, n.x, n.y, n.z, b.x, b.y, b.z]
}

impl Fitted {
    /// The fit of `along`, within `aim` of it for an outline that reaches
    /// `reach`; the closest there is within [`MOST_SPANS`], with how far off it
    /// was found, where none is.
    pub fn new(along: &Carried<'_>, reach: f64, aim: f64) -> OperationResult<Fitted> {
        let inner = inner_knots(along.path);
        let range = along.path.range;
        let mut parts = 1;
        loop {
            let made = Self::with(along, &inner, (range.start, range.end), parts, reach)?;
            if made.off <= aim || 2 * parts * (inner.len() + 1) > MOST_SPANS {
                return Ok(made);
            }
            parts *= 2;
        }
    }

    /// The fit with each span of the path in `parts`.
    fn with(
        along: &Carried<'_>,
        inner: &[(f64, usize)],
        (start, end): (f64, f64),
        parts: usize,
        reach: f64,
    ) -> OperationResult<Fitted> {
        let mut knots = vec![start; DEGREE + 1];
        let mut from = start;
        let own = inner.iter().copied().chain([(end, 0)]);
        for (to, held) in own {
            knots.extend((1..parts).map(|k| from + (to - from) * k as f64 / parts as f64));
            if held > 0 {
                // The path has `degree − held` derivatives there and its
                // tangent, and so the frame, one fewer.
                let whole = along.path.degree - held;
                knots.extend(vec![to; (DEGREE + 1).saturating_sub(whole).max(1)]);
            }
            from = to;
        }
        knots.extend([end; DEGREE + 1]);
        let count = knots.len() - DEGREE - 1;
        let mut rows = Vec::with_capacity(count);
        let mut right = Vec::with_capacity(count);
        for i in 0..count {
            let t = knots[i + 1..=i + DEGREE].iter().sum::<f64>() / DEGREE as f64;
            let t = t.clamp(start, end);
            let s = span(&knots, t);
            rows.push((s - DEGREE, basis(&knots, s, t)));
            right.push(flat(&along.at(t)?));
        }
        let found = solved(&rows, right)?;
        let part = |k: usize| -> Vec<Vector3> {
            (found.iter())
                .map(|r| Vector3::new(r[k], r[k + 1], r[k + 2]))
                .collect()
        };
        let mut made = Fitted {
            degree: DEGREE,
            path: part(0),
            n: part(3),
            b: part(6),
            knots,
            off: 0.0,
        };
        // Both ends are the frame's own there, not a solution's last digit.
        let [first, last] = along.ends()?;
        let all = made.path.len();
        for (i, s) in [(0, first), (all - 1, last)] {
            (made.path[i], made.n[i], made.b[i]) = (s.at, s.n, s.b);
        }
        for k in DEGREE..all {
            let (lo, hi) = (made.knots[k], made.knots[k + 1]);
            if !(hi > lo) {
                continue;
            }
            for i in 0..LOOKS {
                let t = lo + (hi - lo) * (i as f64 + 0.5) / LOOKS as f64;
                made.off = made.off.max(made.off_at(&along.at(t)?, k, t, reach));
            }
        }
        Ok(made)
    }

    /// How far off `s`, which is the frame at `t` in span `k`, a point `reach`
    /// from the path may stand.
    fn off_at(&self, s: &Station, k: usize, t: f64, reach: f64) -> f64 {
        let n = basis(&self.knots, k, t);
        let sum = |of: &[Vector3]| {
            (n.iter().zip(&of[k - DEGREE..=k])).fold(Vector3::ZERO, |m, (w, p)| m + *p * *w)
        };
        let across = |a: Vector3, b: Vector3| (a - b).magnitude_squared();
        let turned = across(sum(&self.n), s.n) + across(sum(&self.b), s.b);
        (sum(&self.path) - s.at).magnitude() + reach * turned.sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bent() -> NurbsCurve {
        let p = |x: f64, y: f64, z: f64| Point3::new(x, y, z);
        NurbsCurve::bspline(
            3,
            vec![
                p(0.0, 0.0, 0.0),
                p(0.0, 0.0, 7.0),
                p(5.0, 1.0, 11.0),
                p(9.0, 6.0, 12.0),
                p(12.0, 12.0, 9.0),
            ],
            vec![0.0, 0.0, 0.0, 0.0, 0.4, 1.0, 1.0, 1.0, 1.0],
        )
        .expect("a path")
    }

    /// Square, of length one, and not turning about the path, whose turn is
    /// told by the rate of one axis along the other.
    #[test]
    fn the_frame_does_not_turn_about_the_path() {
        let path = bent();
        let c = Carried::new(&path, Vector3::X, 0.0).expect("carried");
        for k in 1..60 {
            let t = k as f64 / 60.0;
            let s = c.at(t).expect("a station");
            assert!((s.n.magnitude() - 1.0).abs() < 1e-12 && s.n.dot(&s.t).abs() < 1e-12);
            assert!((s.t.cross(&s.n) - s.b).magnitude() < 1e-12);
            let d = 1e-3;
            let (a, b) = (c.at(t - d).expect("before"), c.at(t + d).expect("after"));
            let turn = (b.n - a.n).dot(&s.b) / (2.0 * d);
            assert!(turn.abs() < 2e-5, "at {t}: {turn:e}");
        }
    }

    /// The twist asked for is what the end has over the frame without it, and
    /// is spread evenly along the length.
    #[test]
    fn the_twist_is_even_in_length() {
        let path = bent();
        let still = Carried::new(&path, Vector3::X, 0.0).expect("carried");
        let turned = Carried::new(&path, Vector3::X, 0.9).expect("carried");
        for t in [0.0, 0.3, 0.4, 0.77, 1.0] {
            let (a, b) = (still.at(t).expect("still"), turned.at(t).expect("turned"));
            let by = b.n.dot(&a.b).atan2(b.n.dot(&a.n));
            assert!((by - 0.9 * a.gone / still.length()).abs() < 1e-12, "at {t}");
        }
    }

    /// What the fit says it is off by, against places it was not measured at,
    /// and it is what was asked for.
    #[test]
    fn the_fit_is_as_near_as_it_says() {
        let path = bent();
        let c = Carried::new(&path, Vector3::X, 1.3).expect("carried");
        let coarse = Fitted::with(&c, &inner_knots(&path), (0.0, 1.0), 1, 3.0).expect("fit");
        let fine = Fitted::new(&c, 3.0, 1e-8).expect("fit");
        assert!(coarse.off > 1e-5, "one span a part is not enough here");
        assert!(fine.off <= 1e-8, "{:e}", fine.off);
        for f in [coarse, fine] {
            let mut worst: f64 = 0.0;
            for k in 0..=997 {
                let t = k as f64 / 997.0;
                let s = c.at(t).expect("a station");
                worst = worst.max(f.off_at(&s, span(&f.knots, t), t, 3.0));
            }
            assert!(worst <= 1.1 * f.off + 1e-12, "{worst:e} of {:e}", f.off);
        }
    }

    /// A bend tighter than the outline and a path that comes back on itself.
    #[test]
    fn a_path_that_does_not_clear_itself_is_refused() {
        let path = bent();
        let c = Carried::new(&path, Vector3::X, 0.0).expect("carried");
        c.clears(3.0).expect("clear");
        let told = c.clears(40.0).expect_err("tight").to_string();
        assert!(told.contains("bends with a radius of"), "{told}");
        let p = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let back = NurbsCurve::bspline(
            3,
            vec![p(0.0, 0.0), p(40.0, -40.0), p(40.0, 43.0), p(0.0, 3.0)],
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        )
        .expect("a path");
        let c = Carried::new(&back, Vector3::Z, 0.0).expect("carried");
        c.clears(1.0).expect("clear");
        let told = c.clears(2.0).expect_err("near").to_string();
        assert!(told.contains("comes back within"), "{told}");
    }

    #[test]
    fn a_path_with_a_corner_is_refused() {
        let p = |x: f64, y: f64| Point3::new(x, y, 0.0);
        let line = NurbsCurve::bspline(
            1,
            vec![p(0.0, 0.0), p(5.0, 0.0), p(5.0, 5.0)],
            vec![0.0, 0.0, 0.5, 1.0, 1.0],
        )
        .expect("a path");
        let told = Carried::new(&line, Vector3::Z, 0.0).err().expect("refused");
        assert!(told.to_string().contains("bends abruptly"), "{told}");
    }
}
