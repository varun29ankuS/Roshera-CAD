//! The intersection curve where no exact line, circle, ellipse or conic is
//! the answer: a cubic B-spline through points exactly on both surfaces, held
//! to the fit contract, with the two surfaces it lies on.
//!
//! **The fit contract.** The spline interpolates the closed form's points at
//! its spans' ends. At a quarter, a half and three quarters of every span the
//! error, the larger of the spline's distance to each surface and its
//! distance from the closed form's own point there, is at most
//! `0.5 · LINEAR`. Spans that fail are parted in two, four or eight by how
//! far they stray, and so are their neighbours, a level less each span out.
//! The rounds and the points are capped; past the cap the fit is a typed
//! refusal, never a curve.
//!
//! Ported from springrep `src/geom/intersection.rs` (`IntersectionCurve`,
//! `fit_sampled`, `fit_sampled_seeded`, `span_distance`, `SHORT_BRANCH`)
//! (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). See
//! `geometry-engine/NOTICE`.

// Reason: span indices run over `0..n_seg` and `ss`/`params` hold one more
// entry than there are spans; every index is bounded by those lengths.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;

use super::error::GeneralSsiError;
use super::spline::{chord_params, Spline};
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::Point3;
use crate::primitives::curve::NurbsCurve;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// The most refinement rounds a fit runs.
pub const FIT_ROUNDS: usize = 24;

/// The most points a fit's interpolant takes.
pub const FIT_POINTS: usize = 1 << 14;

/// A fitted intersection curve: a polynomial cubic B-spline (as the kernel's
/// NURBS curve) and the two surfaces it lies on.
#[derive(Clone, Debug)]
pub struct IntersectionCurve {
    /// The spline, every weight one. Its domain is `approx.range`.
    pub approx: NurbsCurve,
    /// The two surfaces the curve lies on.
    pub surfaces: [AnalyticSurface; 2],
    /// The largest error measured at the last round's quarter, half and
    /// three-quarter points: at most `0.5 · LINEAR`.
    pub certified_error: f64,
    spline: Spline,
}

/// The distance from `p` to the span `[lo, hi]` of `c`, by Newton steps from
/// the fraction `f` of it, where `first` is `c.eval_ders(lo + (hi - lo) * f)`.
fn span_distance(c: &Spline, p: Point3, (lo, hi): (f64, f64), f: f64, first: [Point3; 3]) -> f64 {
    let mut t = lo + (hi - lo) * f;
    for k in 0..8 {
        let [q, d1, d2] = if k == 0 { first } else { c.eval_ders(t) };
        let r = q - p;
        let df = d1.magnitude_squared() + r.dot(&d2);
        if df <= 0.0 {
            break;
        }
        let next = (t - r.dot(&d1) / df).clamp(lo, hi);
        let done = (next - t).abs() <= 1e-14 * (hi - lo);
        t = next;
        if done {
            break;
        }
    }
    c.eval(t).distance(&p)
}

impl IntersectionCurve {
    /// The curve through `sample(s)` for `s` over `range`, where `sample`
    /// gives points exactly on both surfaces (a closed form of the
    /// intersection), held to the fit contract.
    pub fn fit_sampled(
        sample: &dyn Fn(f64) -> Point3,
        range: (f64, f64),
        a: AnalyticSurface,
        b: AnalyticSurface,
        closed: bool,
        n0: usize,
    ) -> Result<IntersectionCurve> {
        Self::fit_sampled_seeded(&|s, _| sample(s), range, a, b, closed, n0)
    }

    /// [`Self::fit_sampled`], with `sample` also given a seed where there is
    /// one: the curve so far at the same fraction of its span.
    pub(crate) fn fit_sampled_seeded(
        sample: &dyn Fn(f64, Option<Point3>) -> Point3,
        range: (f64, f64),
        a: AnalyticSurface,
        b: AnalyticSurface,
        closed: bool,
        n0: usize,
    ) -> Result<IntersectionCurve> {
        let gap = |p: Point3, _: f64| a.distance(p).max(b.distance(p));
        let (spline, certified_error) = fit_points(sample, &gap, range, closed, n0)?;
        Ok(IntersectionCurve {
            approx: spline.to_nurbs()?,
            surfaces: [a, b],
            certified_error,
            spline,
        })
    }

    /// The curve's parameter domain.
    pub fn domain(&self) -> (f64, f64) {
        self.spline.domain()
    }

    /// Whether the curve is closed (periodic).
    pub fn is_closed(&self) -> bool {
        self.spline.is_periodic()
    }

    /// The spline's degree.
    pub fn degree(&self) -> usize {
        self.spline.degree()
    }

    /// The point at `t`, from the fitted spline directly.
    pub fn point_at(&self, t: f64) -> Point3 {
        self.spline.eval(t)
    }
}

/// The cubic through `sample(s)` for `s` over `range` under the fit contract
/// (see the module's head), and the largest error measured in its last
/// round. `sample` gives points exactly on the surfaces, with a guess where
/// there is one; `gap` is how far a point beside `sample(s)` stands off them.
pub(crate) fn fit_points(
    sample: &dyn Fn(f64, Option<Point3>) -> Point3,
    gap: &dyn Fn(Point3, f64) -> f64,
    range: (f64, f64),
    closed: bool,
    n0: usize,
) -> Result<(Spline, f64)> {
    if !(range.0.is_finite() && range.1.is_finite() && range.1 > range.0) {
        return Err(GeneralSsiError::ShortBranch);
    }
    let n0 = n0.max(if closed { 3 } else { 1 });
    let at = |k: usize, n: usize| range.0 + (range.1 - range.0) * k as f64 / n as f64;
    let mut ss: Vec<f64> = (0..n0).map(|k| at(k, n0)).collect();
    if !closed {
        ss.push(range.1);
    }
    let mut known: HashMap<u64, Point3> = HashMap::new();
    let mut exact =
        |s: f64, near: Option<Point3>| *known.entry(s.to_bits()).or_insert_with(|| sample(s, near));
    let mut worst = f64::INFINITY;
    let mut last_points = 0;
    for _ in 0..FIT_ROUNDS {
        let mut pts: Vec<Point3> = Vec::with_capacity(ss.len());
        let mut keep: Vec<f64> = Vec::with_capacity(ss.len());
        for &s in &ss {
            let p = exact(s, None);
            if !p.is_finite() {
                return Err(GeneralSsiError::Numerical(
                    "an intersection sample is not finite",
                ));
            }
            if pts
                .last()
                .is_none_or(|q: &Point3| q.distance(&p) > tol::LINEAR)
            {
                pts.push(p);
                keep.push(s);
            }
        }
        if closed {
            while pts.len() > 1 && pts[0].distance(&pts[pts.len() - 1]) <= tol::LINEAR {
                pts.pop();
                keep.pop();
            }
        } else if keep.len() > 1 && keep[keep.len() - 1] != range.1 {
            // The end point merged into its neighbour: the end is the one kept.
            let n = keep.len();
            keep[n - 1] = range.1;
            pts[n - 1] = exact(range.1, None);
        }
        if pts.len() < if closed { 3 } else { 2 } {
            return Err(GeneralSsiError::ShortBranch);
        }
        ss = keep;
        last_points = pts.len();
        if ss.len() > FIT_POINTS {
            break;
        }
        let params = chord_params(&pts, closed)?;
        let approx = if closed {
            Spline::interpolate_periodic_at(&pts, &params)
        } else {
            Spline::interpolate_at(&pts, &params)
        }?;
        let n_seg = if closed { pts.len() } else { pts.len() - 1 };
        let err: Vec<f64> = (0..n_seg)
            .map(|i| {
                let (lo, hi) = (params[i], params[i + 1]);
                let (s0, s1) = (ss[i], ss.get(i + 1).copied().unwrap_or(range.1));
                [0.25, 0.5, 0.75]
                    .iter()
                    .map(|&f| {
                        let ders = approx.eval_ders(lo + (hi - lo) * f);
                        let on = ders[0];
                        // Where the surfaces nearly touch, a point within the
                        // tolerance of both can still lie far along the band
                        // from the curve: the closed form is the curve, so the
                        // spline must pass within it of the form.
                        let exact = exact(s0 + (s1 - s0) * f, Some(on));
                        gap(on, s0 + (s1 - s0) * f).max(span_distance(
                            &approx,
                            exact,
                            (lo, hi),
                            f,
                            ders,
                        ))
                    })
                    .fold(0.0, f64::max)
            })
            .collect();
        worst = err.iter().copied().fold(0.0, f64::max);
        if err.iter().all(|&e| e <= 0.5 * tol::LINEAR) {
            return Ok((approx, worst));
        }
        let beside = |i: usize, d: isize| {
            let k = i as isize + d;
            if closed {
                Some(k.rem_euclid(n_seg as isize) as usize)
            } else {
                (0..n_seg as isize).contains(&k).then_some(k as usize)
            }
        };
        // How many times each span is halved: enough to bring what it
        // strays by, falling sixteenfold each time, under an eighth of the
        // tolerance. The spans beside one that is parted are parted with
        // it, so spacing stays even.
        let wanted: Vec<u32> = err
            .iter()
            .map(|&e| {
                let over = e / (0.125 * tol::LINEAR);
                if over > 1.0 {
                    ((over.log2() / 4.0).ceil() as u32).clamp(1, 3)
                } else {
                    0
                }
            })
            .collect();
        let mut halvings: Vec<u32> = (0..n_seg)
            .map(|i| {
                [-1, 0, 1]
                    .into_iter()
                    .filter_map(|d| beside(i, d))
                    .map(|k| wanted[k])
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        loop {
            let mut grew = false;
            for i in 0..n_seg {
                let least = [-1, 1]
                    .into_iter()
                    .filter_map(|d| beside(i, d))
                    .map(|k| halvings[k])
                    .max()
                    .unwrap_or(0);
                if halvings[i] + 1 < least {
                    halvings[i] = least - 1;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut next = Vec::with_capacity(4 * ss.len());
        for i in 0..n_seg {
            next.push(ss[i]);
            let hi = if i + 1 < ss.len() { ss[i + 1] } else { range.1 };
            let parts = 1u32 << halvings[i];
            for k in 1..parts {
                next.push(ss[i] + (hi - ss[i]) * (f64::from(k) / f64::from(parts)));
            }
        }
        if !closed {
            next.push(range.1);
        }
        ss = next;
    }
    Err(GeneralSsiError::FitCapExceeded {
        rounds: FIT_ROUNDS,
        points: last_points,
        worst,
    })
}
