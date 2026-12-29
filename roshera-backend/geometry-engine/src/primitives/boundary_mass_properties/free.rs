//! Faces on surfaces that have no closed-form inversion: turned, ruled and
//! spline surfaces.
//!
//! The same integral as the parent's, `∮ −H(u, v) du` along the loops with
//! `H` the moments' integral up the face from a line `v = v_ref`; what differs
//! is where `(u, v)` comes from. Each edge is given a TRACK: a curve in
//! `(u, v)`, polynomial piece by piece, through the nearest points to a few of
//! the edge's own. The track need not be the edge, nor its nearest point: the
//! strip between the two is measured with the face, so the boundary is closed
//! whatever the track does, and how far it is from the edge is what the bounds
//! are made of. It only has to be smooth, which the nearest point is not: over
//! a hollow it leaps, at the surface's border it turns a corner, and beside a
//! point of the surface it runs round.
//!
//! What the surface may do, and what is done about it:
//!
//! * It closes on itself in `u`: the track is lifted, and a loop closes up to
//!   whole turns. Two uses of a seam a turn apart need no special case.
//! * It is only piecewise smooth: both rules are split at the curve's knots,
//!   where the track crosses a knot line, and at the knot lines in `v`.
//! * A side `v = const` is collapsed to a point (a dome's top). There `u` is
//!   whatever one likes, and a loop through it leaves on another `u` than it
//!   came by. `H` is measured from that point where there is one.
//!   Between the two the track is bridged while the edge stands still.
//!
//! The roles of the surface's own parameters are exchanged where a loop winds
//! in its `v`, so that loops wind in `u` alone, and where `v` is the longer
//! way, in smooth pieces, and no loop can wind in `u`.

use super::*;
use crate::math::Tolerance;

/// The accuracy the rules are driven to, of the parent's scales.
const FREE_REL: f64 = 1e-11;
/// The nearest point's own rounding, in `ε` of the farthest coordinate.
const FOOT_ULPS: f64 = 64.0;
/// Steps of Newton's rule for one nearest point.
const NEWTON_STEPS: usize = 24;
/// The degree of a track's pieces.
const DEGREE: usize = 8;
/// How near the edge a track is brought, of the part's size, where the surface
/// is as near.
const TRACK_REL: f64 = 1e-9;
/// How much farther from the edge than the nearest point a track may run, and
/// the halvings of a piece after which it may run twice as far again.
const TRACK_SLACK: f64 = 1.5;
const TRACK_PATIENCE: u32 = 4;
/// Halvings after which a piece is taken as it is, if it is near enough at all.
const TRACK_HALVINGS: u32 = 40;
/// How far apart, of the part's size, the two ends of a surface may lie for it
/// to close there.
const SEAM_REL_TOL: f64 = 1e-4;
/// A nearest point found from a seed is taken for the nearest of all up to
/// this far away, of the part's size.
const SURE_OF_FOOT: f64 = 1e-7;
/// Another nearest point is taken for one already followed where it is nearer
/// than this part of the distance.
const NEARER: f64 = 0.7;
/// Most equal parts a smooth piece in `v` is cut into.
const MOST_PARTS: usize = 32;

/// A surface read with the direction loops may wind in as `u`.
struct Sheet<'a> {
    surface: &'a dyn Surface,
    swapped: bool,
    /// The ranges of `u` and `v`.
    range: [(f64, f64); 2],
    closed: [bool; 2],
    /// How far from closed it is there.
    seam: f64,
    /// Where the surface is not smooth, inside the ranges and, where it is
    /// closed, at the seam.
    breaks: [Vec<f64>; 2],
    /// Whether the sides `v = lo` and `v = hi` are points.
    collapsed: [bool; 2],
    /// The farthest coordinate, for rounding, and the part's size.
    reach: f64,
    size: f64,
    /// The panels of the inner rule, and its error for the whole of `v`.
    panels: Vec<f64>,
}

/// The surface at a point: position, first and second derivatives.
struct Jet {
    p: Point3,
    d: [Vector3; 2],
    dd: [Vector3; 3],
}

/// A nearest point: its parameters, the surface there, and which of them the
/// surface's own border holds.
struct Foot {
    at: [f64; 2],
    jet: Jet,
    held: [bool; 2],
}

/// A step of a loop while the edge stands at `c`.
#[derive(Clone, Copy)]
struct Leap {
    from: [f64; 2],
    to: [f64; 2],
    c: Point3,
}

fn unusable(what: &'static str) -> BoundaryRefusal {
    BoundaryRefusal::InconsistentDomain(what)
}

impl<'a> Sheet<'a> {
    fn new(surface: &'a dyn Surface, reach: f64, size: f64) -> Result<Self, BoundaryRefusal> {
        let (u, v) = surface.parameter_bounds();
        let finite = |r: (f64, f64)| r.0.is_finite() && r.1.is_finite() && r.1 > r.0;
        if !(finite(u) && finite(v)) {
            return Err(BoundaryRefusal::UnsupportedSurface(surface.type_name()));
        }
        let (bu, bv) = surface.breakpoints();
        let mut sheet = Sheet {
            surface,
            swapped: false,
            range: [u, v],
            closed: [false; 2],
            seam: 0.0,
            breaks: [bu, bv],
            collapsed: [false; 2],
            reach,
            size,
            panels: Vec::new(),
        };
        for k in 0..2 {
            let gap = sheet.side_gap(k)?;
            sheet.closed[k] = gap <= SEAM_REL_TOL * size;
            if sheet.closed[k] {
                sheet.seam = sheet.seam.max(gap);
                let seam = sheet.range[k].0;
                sheet.breaks[k].push(seam);
            }
        }
        sheet.find_collapsed()?;
        Ok(sheet)
    }

    /// Exchanges the two parameters.
    fn swap(&mut self) -> Result<(), BoundaryRefusal> {
        self.swapped = !self.swapped;
        self.range.swap(0, 1);
        self.closed.swap(0, 1);
        self.breaks.swap(0, 1);
        self.find_collapsed()
    }

    /// Whether `v` runs over more smooth pieces than `u` and the two may
    /// change places. The inner rule runs over every piece between a point
    /// and `v_ref`, so up a coil the measure would cost the square of its
    /// length. Not where a loop may wind in `u`, nor where a side in `v` is a
    /// point that `v` is to be measured from.
    fn longer_up(&self) -> bool {
        self.breaks[1].len() > self.breaks[0].len()
            && !self.closed[0]
            && self.collapsed == [false; 2]
    }

    fn span(&self, k: usize) -> f64 {
        self.range[k].1 - self.range[k].0
    }

    /// How far apart the two sides at the ends of parameter `k` lie.
    fn side_gap(&self, k: usize) -> Result<f64, BoundaryRefusal> {
        let mut gap = 0.0_f64;
        for i in 0..=16 {
            let other = self.range[1 - k].0 + self.span(1 - k) * i as f64 / 16.0;
            let mut at = [other; 2];
            at[k] = self.range[k].0;
            let a = self.point(at)?;
            at[k] = self.range[k].1;
            gap = gap.max(a.distance(&self.point(at)?));
        }
        Ok(gap)
    }

    /// Finds the sides `v = const` that are points.
    fn find_collapsed(&mut self) -> Result<(), BoundaryRefusal> {
        for (end, v) in [self.range[1].0, self.range[1].1].into_iter().enumerate() {
            let first = self.point([self.range[0].0, v])?;
            let mut across = 0.0_f64;
            for i in 1..=16 {
                let u = self.range[0].0 + self.span(0) * i as f64 / 16.0;
                across = across.max(first.distance(&self.point([u, v])?));
            }
            self.collapsed[end] = across <= SAME_SURFACE_REL_TOL * self.size;
        }
        Ok(())
    }

    /// The surface's own parameters for `at`: turned into the range where it
    /// is closed, and in its own order.
    fn own(&self, at: [f64; 2]) -> (f64, f64) {
        let mut own = at;
        for k in 0..2 {
            let (lo, hi) = self.range[k];
            if self.closed[k] && !(lo..=hi).contains(&own[k]) {
                own[k] = lo + (own[k] - lo).rem_euclid(hi - lo);
            }
            own[k] = own[k].clamp(lo, hi);
        }
        if self.swapped {
            (own[1], own[0])
        } else {
            (own[0], own[1])
        }
    }

    fn point(&self, at: [f64; 2]) -> Result<Point3, BoundaryRefusal> {
        let (u, v) = self.own(at);
        self.surface
            .point_at(u, v)
            .map_err(|_| BoundaryRefusal::SingularBoundary)
    }

    fn jet(&self, at: [f64; 2]) -> Result<Jet, BoundaryRefusal> {
        let (u, v) = self.own(at);
        let e = self
            .surface
            .evaluate_full(u, v)
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        Ok(if self.swapped {
            Jet {
                p: e.position,
                d: [e.dv, e.du],
                dd: [e.dvv, e.duv, e.duu],
            }
        } else {
            Jet {
                p: e.position,
                d: [e.du, e.dv],
                dd: [e.duu, e.duv, e.dvv],
            }
        })
    }

    /// 1 where the surface's own normal, by which its faces are told front from
    /// back, is along `r_u x r_v`, -1 where it is against it.
    fn handed(&self) -> Result<f64, BoundaryRefusal> {
        let middle = [0, 1].map(|k| self.range[k].0 + 0.5 * self.span(k));
        let (u, v) = self.own(middle);
        let e = self
            .surface
            .evaluate_full(u, v)
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        Ok(if e.normal.dot(&e.du.cross(&e.dv)) < 0.0 {
            -1.0
        } else {
            1.0
        })
    }

    /// The surface at `at` as a nearest point to `c`, and how far that is.
    fn stand(&self, c: &Point3, at: [f64; 2]) -> Result<(Foot, f64), BoundaryRefusal> {
        let jet = self.jet(at)?;
        let gap = *c - jet.p;
        let mut held = [false; 2];
        for k in 0..2 {
            if !self.closed[k] {
                let (lo, hi) = self.range[k];
                let pull = gap.dot(&jet.d[k]);
                held[k] = (at[k] <= lo && pull < 0.0) || (at[k] >= hi && pull > 0.0);
            }
        }
        Ok((Foot { at, jet, held }, gap.magnitude()))
    }

    /// The nearest point to `c`, by Newton's rule from `seed`, every step
    /// shortened until it does not lead away.
    fn foot(&self, c: &Point3, seed: [f64; 2]) -> Result<Foot, BoundaryRefusal> {
        let (mut best, mut away) = self.stand(c, seed)?;
        let floor = 4.0 * f64::EPSILON * self.reach;
        let mut last = f64::INFINITY;
        for _ in 0..NEWTON_STEPS {
            let jet = &best.jet;
            let gap = *c - jet.p;
            let pull = [gap.dot(&jet.d[0]), gap.dot(&jet.d[1])];
            let step = solve(jet, &gap, pull, best.held, true)
                .or_else(|| solve(jet, &gap, pull, best.held, false))
                .unwrap_or([0.0; 2]);
            let moved = (jet.d[0] * step[0] + jet.d[1] * step[1]).magnitude();
            // At rounding, or as near as it gets and no nearer.
            if moved <= floor || (moved >= 0.5 * last && moved <= 1e3 * floor) {
                break;
            }
            last = moved;
            let mut part = 1.0;
            let mut nearer = None;
            for _ in 0..8 {
                let mut at = best.at;
                for k in 0..2 {
                    let most = 0.25 * self.span(k);
                    at[k] += part * step[k].clamp(-most, most);
                    if !self.closed[k] {
                        at[k] = at[k].clamp(self.range[k].0, self.range[k].1);
                    }
                }
                let (next, off) = self.stand(c, at)?;
                if off <= away + floor {
                    nearer = Some((next, off));
                    break;
                }
                part *= 0.25;
            }
            let Some((next, off)) = nearer else { break };
            (best, away) = (next, off);
        }
        Ok(best)
    }

    /// The nearest point to `c` near `seed`, or the nearest of all where the
    /// one near the seed is farther than `allowed`; lifted beside the seed.
    fn foot_near(
        &self,
        c: &Point3,
        seed: Option<[f64; 2]>,
        allowed: f64,
    ) -> Result<Foot, BoundaryRefusal> {
        if let Some(seed) = seed {
            if let Ok(f) = self.foot(c, seed) {
                if f.jet.p.distance(c) <= allowed {
                    return Ok(f);
                }
            }
        }
        let (u, v) = self
            .surface
            .closest_point(c, Tolerance::default())
            .map_err(|_| BoundaryRefusal::SingularBoundary)?;
        let mut at = if self.swapped { [v, u] } else { [u, v] };
        if let Some(seed) = seed {
            self.lift(&mut at, seed);
        }
        self.foot(c, at)
    }

    /// Moves `at` by whole turns to beside `by`.
    fn lift(&self, at: &mut [f64; 2], by: [f64; 2]) {
        for k in 0..2 {
            if self.closed[k] {
                let turn = self.span(k);
                at[k] += turn * ((by[k] - at[k]) / turn).round();
            }
        }
    }

    /// Whether moving the whole of parameter `k` at `jet` goes nowhere.
    fn still(&self, jet: &Jet, k: usize) -> bool {
        jet.d[k].magnitude() * self.span(k) <= 1e-7 * self.size
    }

    /// Which collapsed side `v = const` the entry is on.
    fn side(&self, v: f64) -> Option<usize> {
        let (lo, hi) = self.range[1];
        let near = 1e-6 * (hi - lo);
        if self.collapsed[0] && (v - lo).abs() <= near {
            Some(0)
        } else if self.collapsed[1] && (v - hi).abs() <= near {
            Some(1)
        } else {
            None
        }
    }

    /// The moments per unit of `u` from `v_ref` to `v`, the rule split at the
    /// panels so that it is one smooth function of `v`.
    fn inner(
        &self,
        p0: Point3,
        sigma: f64,
        u: f64,
        v_ref: f64,
        v: f64,
        panels: &[f64],
    ) -> Result<FaceMoments, BoundaryRefusal> {
        let mut acc = FaceMoments::default();
        if v == v_ref {
            return Ok(acc);
        }
        let (lo, hi, way) = if v > v_ref {
            (v_ref, v, 1.0)
        } else {
            (v, v_ref, -1.0)
        };
        // Where `v` closes the panels repeat every turn.
        let turn = self.span(1);
        let turns = if self.closed[1] {
            let k = |x: f64| ((x - self.range[1].0) / turn).floor() as i64;
            (k(lo), k(hi))
        } else {
            (0, 0)
        };
        for k in turns.0..=turns.1 {
            let by = turn * k as f64;
            for w in panels.windows(2) {
                let (a, b) = ((w[0] + by).max(lo), (w[1] + by).min(hi));
                if b <= a {
                    continue;
                }
                let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
                for i in 0..15 {
                    let (x, weight) = kronrod_node(i);
                    let (own_u, own_v) = self.own([u, mid + half * x]);
                    let e = self
                        .surface
                        .partials_at(own_u, own_v)
                        .map_err(|_| BoundaryRefusal::SingularBoundary)?;
                    let (du, dv) = if self.swapped { (e.2, e.1) } else { (e.1, e.2) };
                    accumulate_node(e.0 - p0, du, dv, sigma, way * weight * half, &mut acc);
                }
            }
        }
        Ok(acc)
    }

    /// Cuts `v` into panels on which the inner rule is at rounding, and says
    /// how far it is from there, per value, over a line of the whole of `v`.
    /// Every smooth piece is cut in equal parts, twice as many until twice as
    /// many change nothing on lines across the whole of `u`.
    fn cut_panels(&mut self, p0: Point3, tol: &Vals) -> Result<Vals, BoundaryRefusal> {
        let (lo, hi) = self.range[1];
        let mut edges = vec![lo, hi];
        edges.extend(self.breaks[1].iter().copied().filter(|&b| b > lo && b < hi));
        edges.sort_by(f64::total_cmp);
        edges.dedup();
        let mut across: Vec<f64> = vec![self.range[0].0, self.range[0].1];
        across.extend(self.breaks[0].iter().copied());
        across.sort_by(f64::total_cmp);
        across.dedup();
        // A few lines, spread over the smooth pieces in `u`.
        let pieces: Vec<f64> = across
            .windows(2)
            .map(|w| w[0] + 0.37 * (w[1] - w[0]))
            .collect();
        let every = pieces.len().div_ceil(5).max(1);
        let lines: Vec<f64> = pieces.iter().copied().step_by(every).collect();
        let mut panels = vec![lo];
        let mut left = [0.0; N];
        for w in edges.windows(2) {
            let parts = |n: usize| -> Vec<f64> {
                (0..=n)
                    .map(|i| {
                        if i == n {
                            w[1]
                        } else {
                            w[0] + (w[1] - w[0]) * i as f64 / n as f64
                        }
                    })
                    .collect()
            };
            let measure = |n: usize| -> Result<Vec<Vals>, BoundaryRefusal> {
                lines
                    .iter()
                    .map(|&u| {
                        let mut out = [0.0; N];
                        let h = self.inner(p0, 1.0, u, w[0], w[1], &parts(n))?;
                        add_moments(&mut out, &h, 1.0);
                        Ok(out)
                    })
                    .collect()
            };
            let mut n = 1;
            let mut had = measure(n)?;
            loop {
                let twice = measure(2 * n)?;
                let mut change = [0.0_f64; N];
                for (a, b) in had.iter().zip(&twice) {
                    for i in 0..C_DU {
                        change[i] = change[i].max((a[i] - b[i]).abs());
                    }
                }
                let share = (w[1] - w[0]) / (hi - lo);
                let settled =
                    (0..C_DU).all(|i| change[i] * self.span(0) <= tol[i] * share.max(0.01));
                if settled || 2 * n >= MOST_PARTS {
                    for i in 0..C_DU {
                        left[i] += change[i];
                    }
                    break;
                }
                n *= 2;
                had = twice;
            }
            panels.extend(parts(n).into_iter().skip(1));
        }
        self.panels = panels;
        Ok(left)
    }
}

/// The step in the parameters for the pull `b`, the Hessian of half
/// the squared distance whole or without the surface's bending. `None` where
/// it does not lead to a nearest point.
fn solve(jet: &Jet, gap: &Vector3, b: [f64; 2], held: [bool; 2], whole: bool) -> Option<[f64; 2]> {
    let bend = |k: usize| if whole { gap.dot(&jet.dd[k]) } else { 0.0 };
    let e = jet.d[0].dot(&jet.d[0]) - bend(0);
    let f = jet.d[0].dot(&jet.d[1]) - bend(1);
    let g = jet.d[1].dot(&jet.d[1]) - bend(2);
    let along = |b: f64, h: f64| if h > 0.0 { Some(b / h) } else { None };
    match held {
        [true, true] => Some([0.0; 2]),
        [true, false] => Some([0.0, along(b[1], g)?]),
        [false, true] => Some([along(b[0], e)?, 0.0]),
        [false, false] => {
            let det = e * g - f * f;
            if e > 0.0 && g > 0.0 && det > 1e-12 * e * g {
                Some([(g * b[0] - f * b[1]) / det, (e * b[1] - f * b[0]) / det])
            } else {
                // One of them goes nowhere: a collapsed side.
                match (e > 1e-30, g > 1e-30) {
                    (true, _) if e >= g => Some([b[0] / e, 0.0]),
                    (_, true) => Some([0.0, b[1] / g]),
                    _ => None,
                }
            }
        }
    }
}

/// One piece of a track over `a..b` of the edge: a polynomial in Chebyshev's
/// form, or a straight line where that is as good.
struct Piece {
    a: f64,
    b: f64,
    coeffs: [[f64; DEGREE + 1]; 2],
}

/// Where in a piece its `i`-th point is, `-1..=1`.
fn lobatto(i: usize) -> f64 {
    -(std::f64::consts::PI * i as f64 / DEGREE as f64).cos()
}

impl Piece {
    fn straight(a: f64, b: f64, from: [f64; 2], to: [f64; 2]) -> Self {
        let mut coeffs = [[0.0; DEGREE + 1]; 2];
        for k in 0..2 {
            coeffs[k][0] = 0.5 * (from[k] + to[k]);
            coeffs[k][1] = 0.5 * (to[k] - from[k]);
        }
        Piece { a, b, coeffs }
    }

    /// Through `at`, at the piece's own points.
    fn through(a: f64, b: f64, at: &[[f64; 2]; DEGREE + 1]) -> Self {
        let mut coeffs = [[0.0; DEGREE + 1]; 2];
        for (k, row) in coeffs.iter_mut().enumerate() {
            for (n, c) in row.iter_mut().enumerate() {
                let mut sum = 0.0;
                for (i, value) in at.iter().enumerate() {
                    let end = if i == 0 || i == DEGREE { 0.5 } else { 1.0 };
                    // The points run from -1 up, Chebyshev's from 1 down.
                    let turn = ((DEGREE - i) * n % (2 * DEGREE)) as f64;
                    sum += end * value[k] * (std::f64::consts::PI * turn / DEGREE as f64).cos();
                }
                let end = if n == 0 || n == DEGREE { 0.5 } else { 1.0 };
                *c = end * sum * 2.0 / DEGREE as f64;
            }
        }
        Piece { a, b, coeffs }
    }

    /// The parameters at `x` in `-1..=1`, and their rates in `x`.
    fn read(&self, x: f64) -> ([f64; 2], [f64; 2]) {
        let mut at = [0.0; 2];
        let mut rate = [0.0; 2];
        for k in 0..2 {
            let c = &self.coeffs[k];
            let (mut t0, mut t1, mut d0, mut d1) = (1.0, x, 0.0, 1.0);
            at[k] = c[0] + c[1] * x;
            rate[k] = c[1];
            for &c in &c[2..] {
                let t = 2.0 * x * t1 - t0;
                let d = 2.0 * t1 + 2.0 * x * d1 - d0;
                at[k] += c * t;
                rate[k] += c * d;
                (t0, t1, d0, d1) = (t1, t, d1, d);
            }
        }
        (at, rate)
    }
}

/// The curve over the surface that stands for one segment.
struct Track {
    pieces: Vec<Piece>,
    /// The pieces' own points, in order.
    marks: Vec<[f64; 2]>,
    off: f64,
    /// Its length over the surface, as the chords have it.
    length: f64,
    leaps: Vec<Leap>,
}

/// Follows one segment over the surface.
struct Follower<'a> {
    sheet: &'a Sheet<'a>,
    curve: &'a dyn Curve,
    samples: &'a [Point3],
    allowed: f64,
    /// The nearest of all points to the samples, found when first wanted.
    rough: Vec<[f64; 2]>,
}

impl Follower<'_> {
    fn edge(&self, s: f64) -> Result<Point3, BoundaryRefusal> {
        self.curve
            .point_at(s)
            .map_err(|_| BoundaryRefusal::CurveEvaluation)
    }

    /// The nearest point to the edge's `p`, a part `along` of the way: the one
    /// near `seed`, unless there is a much nearer one.
    fn foot(
        &mut self,
        p: &Point3,
        along: f64,
        seed: Option<[f64; 2]>,
    ) -> Result<(Foot, f64), BoundaryRefusal> {
        let sheet = self.sheet;
        let mut best = sheet.foot_near(p, seed, self.allowed)?;
        let mut gap = best.jet.p.distance(p);
        if gap > SURE_OF_FOOT * sheet.size {
            if self.rough.is_empty() {
                for q in self.samples {
                    let f = sheet.foot_near(q, None, self.allowed)?;
                    self.rough.push(f.at);
                }
            }
            let place = along * (self.rough.len() - 1) as f64;
            for i in [place.floor() as usize, place.ceil() as usize] {
                let Some(&other) = self.rough.get(i) else {
                    continue;
                };
                let f = sheet.foot(p, other)?;
                let away = f.jet.p.distance(p);
                if away < NEARER * gap {
                    (best, gap) = (f, away);
                }
            }
        }
        if gap > self.allowed {
            return Err(BoundaryRefusal::CurveOffSurface {
                deviation: gap,
                tolerance: self.allowed,
            });
        }
        Ok((best, gap))
    }

    /// The farthest a piece runs from the edge, if nowhere much farther than
    /// the nearest points do.
    fn fits(
        &self,
        piece: &Piece,
        gaps: &[f64; DEGREE + 1],
        slack: f64,
    ) -> Result<Option<f64>, BoundaryRefusal> {
        let goal = TRACK_REL * self.sheet.size;
        let mut off = 0.0_f64;
        for i in 0..2 * DEGREE - 1 {
            let (l, r) = (i / 2 + i % 2, i / 2 + 1);
            let x = 0.5 * (lobatto(l) + lobatto(r));
            let s = 0.5 * (piece.a + piece.b) + 0.5 * (piece.b - piece.a) * x;
            let away = self.sheet.point(piece.read(x).0)?.distance(&self.edge(s)?);
            if !(away <= goal.max(slack * gaps[l].max(gaps[r]))) {
                return Ok(None);
            }
            off = off.max(away);
        }
        Ok(Some(off))
    }

    fn follow(mut self, seg: &Segment, from: Option<[f64; 2]>) -> Result<Track, BoundaryRefusal> {
        let sheet = self.sheet;
        let goal = TRACK_REL * sheet.size;
        let (s0, s1) = (seg.s0, seg.s1);
        let mut stops = self.curve.breakpoints();
        in_order(&mut stops, s0, s1);
        stops.push(s1);
        let mut todo: Vec<(f64, u32)> = stops.into_iter().rev().map(|b| (b, 0)).collect();
        let mut track = Track {
            pieces: Vec::new(),
            marks: Vec::new(),
            off: 0.0,
            length: 0.0,
            leaps: Vec::new(),
        };
        let mut a = s0;
        // Where the track is, and whether that is a point of the surface.
        let mut last = from;
        let mut on_point = false;
        while let Some((b, halvings)) = todo.pop() {
            let mut at = [[0.0; 2]; DEGREE + 1];
            let mut gaps = [0.0; DEGREE + 1];
            let mut loose = [[false; 2]; DEGREE + 1];
            let mut seed = if on_point { None } else { last };
            for i in 0..=DEGREE {
                let s = match i {
                    0 => a,
                    DEGREE => b,
                    _ => 0.5 * (a + b) + 0.5 * (b - a) * lobatto(i),
                };
                let p = self.edge(s)?;
                let (f, gap) = self.foot(&p, (s - s0) / (s1 - s0), seed)?;
                at[i] = f.at;
                gaps[i] = gap;
                loose[i] = [sheet.still(&f.jet, 0), sheet.still(&f.jet, 1)];
                if let Some(seed) = seed {
                    sheet.lift(&mut at[i], seed);
                }
                // Beside a point of the surface the next search is anybody's.
                seed = (loose[i] == [false; 2]).then_some(at[i]).or(seed);
            }
            settle(sheet, &mut at, &loose);
            // On from where the track is, if that is as near the edge.
            let mut leap = None;
            if let Some(had) = last {
                let p = self.edge(a)?;
                let mut beside = at[0];
                sheet.lift(&mut beside, had);
                let by = [beside[0] - at[0][0], beside[1] - at[0][1]];
                for at in &mut at {
                    *at = [at[0] + by[0], at[1] + by[1]];
                }
                let away = sheet.point(had)?.distance(&p);
                if loose[0] == [false; 2] && away <= goal.max(1.01 * gaps[0]) {
                    at[0] = had;
                    gaps[0] = away;
                } else if had != at[0] {
                    leap = Some(Leap {
                        from: had,
                        to: at[0],
                        c: p,
                    });
                }
            }
            let slack = TRACK_SLACK * f64::from(1u32 << (halvings / TRACK_PATIENCE));
            let mut piece = Piece::straight(a, b, at[0], at[DEGREE]);
            let mut off = self.fits(&piece, &gaps, slack)?;
            if off.is_none() {
                piece = Piece::through(a, b, &at);
                off = self.fits(&piece, &gaps, slack)?;
            }
            let mid = 0.5 * (a + b);
            let Some(off) = off else {
                if halvings >= TRACK_HALVINGS || mid == a || mid == b {
                    return Err(unusable("an edge jumps over its surface"));
                }
                todo.push((b, halvings + 1));
                todo.push((mid, halvings + 1));
                continue;
            };
            // The leap belongs to the first segment's join when this is one.
            if !track.pieces.is_empty() {
                track.leaps.extend(leap);
            }
            let mut before = sheet.point(at[0])?;
            track.marks.push(at[0]);
            for i in 1..=DEGREE {
                let next = piece.read(lobatto(i)).0;
                let p = sheet.point(next)?;
                track.length += before.distance(&p);
                before = p;
                track.marks.push(next);
            }
            track.off = track.off.max(off);
            track.pieces.push(piece);
            last = Some(at[DEGREE]);
            on_point = loose[DEGREE] != [false; 2];
            a = b;
        }
        Ok(track)
    }
}

/// Gives the points of a piece that are points of the surface, where a
/// parameter is anything, the value the others lead to.
fn settle(sheet: &Sheet, at: &mut [[f64; 2]; DEGREE + 1], loose: &[[bool; 2]; DEGREE + 1]) {
    for k in 0..2 {
        let known: Vec<usize> = (0..=DEGREE).filter(|&i| !loose[i][k]).collect();
        for i in 0..=DEGREE {
            if !loose[i][k] {
                continue;
            }
            let Some(&near) = known.iter().min_by_key(|&&j| j.abs_diff(i)) else {
                continue;
            };
            let mut value = at[near][k];
            if known.len() == DEGREE {
                // The one polynomial through all the others.
                let x = lobatto(i);
                let led: f64 = known
                    .iter()
                    .map(|&j| {
                        let weight: f64 = known
                            .iter()
                            .filter(|&&m| m != j)
                            .map(|&m| (x - lobatto(m)) / (lobatto(j) - lobatto(m)))
                            .product();
                        weight * at[j][k]
                    })
                    .sum();
                if (led - value).abs() <= 0.25 * sheet.span(k) {
                    value = led;
                }
            }
            if !sheet.closed[k] {
                value = value.clamp(sheet.range[k].0, sheet.range[k].1);
            }
            at[i][k] = value;
        }
    }
}

/// Keeps what lies between `s0` and `s1`, in the order from the one to the
/// other.
fn in_order(cuts: &mut Vec<f64>, s0: f64, s1: f64) {
    let (lo, hi) = (s0.min(s1), s0.max(s1));
    cuts.retain(|&t| t > lo && t < hi);
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    if s1 < s0 {
        cuts.reverse();
    }
}

impl Track {
    fn first(&self) -> [f64; 2] {
        self.marks.first().copied().unwrap_or_default()
    }

    fn last(&self) -> [f64; 2] {
        self.marks.last().copied().unwrap_or_default()
    }

    /// Moves the whole track by `by`.
    fn shift(&mut self, by: [f64; 2]) {
        for k in 0..2 {
            for piece in &mut self.pieces {
                piece.coeffs[k][0] += by[k];
            }
            for at in &mut self.marks {
                at[k] += by[k];
            }
            for l in &mut self.leaps {
                l.from[k] += by[k];
                l.to[k] += by[k];
            }
        }
    }

    /// The track at `s` and its rate there, held at the surface's border.
    fn read(&self, sheet: &Sheet, s: f64) -> Option<([f64; 2], [f64; 2])> {
        let up = self.pieces.first()?.a <= self.pieces.last()?.b;
        let i = self
            .pieces
            .partition_point(|p| if up { p.b < s } else { p.b > s })
            .min(self.pieces.len() - 1);
        let piece = &self.pieces[i];
        let half = 0.5 * (piece.b - piece.a);
        let x = ((s - piece.a) / half - 1.0).clamp(-1.0, 1.0);
        let (mut at, mut rate) = piece.read(x);
        for k in 0..2 {
            rate[k] /= half;
            let (lo, hi) = sheet.range[k];
            if !sheet.closed[k] && !(lo..=hi).contains(&at[k]) {
                at[k] = at[k].clamp(lo, hi);
                rate[k] = 0.0;
            }
        }
        Some((at, rate))
    }

    /// The ends of the pieces, and where the track crosses the lines the
    /// surface is not smooth on.
    fn cuts(&self, sheet: &Sheet) -> Vec<f64> {
        const LOOKS: usize = 2 * DEGREE;
        let mut out: Vec<f64> = self.pieces.iter().map(|p| p.b).collect();
        for piece in &self.pieces {
            for k in 0..2 {
                let turn = sheet.span(k);
                // Nearer than this to a line is on it, and does not cross it.
                let on = 1e-9 * turn;
                let looks: Vec<(f64, f64)> = (0..=LOOKS)
                    .map(|i| {
                        let x = 2.0 * i as f64 / LOOKS as f64 - 1.0;
                        (x, piece.read(x).0[k])
                    })
                    .collect();
                let lo = looks.iter().fold(f64::INFINITY, |m, l| m.min(l.1));
                let hi = looks.iter().fold(f64::NEG_INFINITY, |m, l| m.max(l.1));
                for &line in &sheet.breaks[k] {
                    let turns = if sheet.closed[k] {
                        ((lo - line) / turn).ceil() as i64..=((hi - line) / turn).floor() as i64
                    } else {
                        0..=0
                    };
                    for n in turns {
                        let line = line + turn * n as f64;
                        let mut last: Option<(f64, f64)> = None;
                        for &(x, value) in &looks {
                            let side = value - line;
                            if side.abs() <= on {
                                continue;
                            }
                            if let Some((from, was)) = last {
                                if (was < 0.0) != (side < 0.0) {
                                    let (mut l, mut r) = (from, x);
                                    for _ in 0..52 {
                                        let m = 0.5 * (l + r);
                                        if (piece.read(m).0[k] < line) == (was < 0.0) {
                                            l = m;
                                        } else {
                                            r = m;
                                        }
                                    }
                                    out.push(
                                        0.5 * (piece.a + piece.b) + 0.5 * (piece.b - piece.a) * r,
                                    );
                                }
                            }
                            last = Some((x, side));
                        }
                    }
                }
            }
        }
        out
    }
}

/// Follows every loop round the surface: a track per segment, each lifted to
/// go on where the one before it ended, the jumps where a loop passes a point
/// of the surface, and how far each loop is from where it began.
#[allow(clippy::type_complexity)]
fn follow_loops(
    prep: &FacePrep,
    sheet: &Sheet,
    allowed: f64,
) -> Result<(Vec<Track>, Vec<(usize, Leap)>, Vec<[f64; 2]>), BoundaryRefusal> {
    let mut tracks: Vec<Track> = Vec::with_capacity(prep.segments.len());
    let mut leaps = Vec::new();
    let mut ends: Vec<Option<([f64; 2], [f64; 2], Point3)>> = vec![None; prep.loops];
    // A loop that is one seam run up and back between two points holds the
    // whole surface: it comes back a turn on.
    let between = sheet.closed[0] && sheet.collapsed == [true; 2];
    let slits: Vec<bool> = (0..prep.loops)
        .map(|l| between && up_and_back(prep, l))
        .collect();
    let mut run = vec![false; prep.loops];
    // From one end to the next start, the edges standing at one point.
    let meet = |from: [f64; 2], to: [f64; 2], c: Point3, l: usize, leaps: &mut Vec<_>| {
        if from != to {
            leaps.push((l, Leap { from, to, c }));
        }
    };
    for seg in &prep.segments {
        let before = ends[seg.loop_index].map(|(_, end, _)| end);
        let follower = Follower {
            sheet,
            curve: seg.curve.curve(),
            samples: &seg.samples,
            allowed,
            rough: Vec::new(),
        };
        let mut track = follower.follow(seg, before)?;
        match &mut ends[seg.loop_index] {
            Some((_, end, at)) => {
                let mut start = track.first();
                sheet.lift(&mut start, *end);
                if slits[seg.loop_index] && matches!(seg.curve, Along::Edge(_)) {
                    if run[seg.loop_index] {
                        start[0] += sheet.span(0);
                    }
                    run[seg.loop_index] = true;
                }
                let was = track.first();
                track.shift([start[0] - was[0], start[1] - was[1]]);
                meet(*end, track.first(), *at, seg.loop_index, &mut leaps);
                *end = track.last();
                *at = seg.samples[PRE_SAMPLES];
            }
            none => {
                run[seg.loop_index] = matches!(seg.curve, Along::Edge(_));
                *none = Some((track.first(), track.last(), seg.samples[PRE_SAMPLES]));
            }
        }
        leaps.extend(track.leaps.iter().map(|&l| (seg.loop_index, l)));
        tracks.push(track);
    }
    let mut round = vec![[0.0; 2]; prep.loops];
    for (l, end) in ends.iter().enumerate() {
        let Some((start, end, at)) = *end else {
            continue;
        };
        let mut back = start;
        if !slits[l] {
            sheet.lift(&mut back, end);
        }
        meet(end, back, at, l, &mut leaps);
        for k in 0..2 {
            round[l][k] = back[k] - start[k];
        }
    }
    Ok((tracks, leaps, round))
}

/// Turns the leaps along a point of the surface the way a loop with the face
/// on side `keeps` runs there (+1 its left, −1 its right), and says how far
/// each loop then is from where it began.
///
/// Coming up to the point where `v` ends with the face on its left, a loop
/// goes on along that end toward falling `u`, by all the turn there is to
/// where it leaves; where `v` begins, toward rising `u`. A whole turn moves
/// nothing over the surface, so the tracks after the leap stay as they are.
fn turn_leaps(sheet: &Sheet, leaps: &mut [(usize, Leap)], round: &mut [[f64; 2]], keeps: f64) {
    let turn = sheet.span(0);
    for (l, leap) in leaps {
        if !along_a_point(sheet, leap) {
            continue;
        }
        let way = if sheet.side(leap.to[1]) == Some(1) {
            -keeps
        } else {
            keeps
        };
        let by = leap.to[0] - leap.from[0];
        let more = way * (way * by).rem_euclid(turn) - by;
        leap.to[0] += more;
        round[*l][0] += more;
    }
}

/// Whether `leap` runs along a side of the surface that is one point, by more
/// than rounding and less than a turn.
fn along_a_point(sheet: &Sheet, leap: &Leap) -> bool {
    let turn = sheet.span(0);
    let by = (leap.to[0] - leap.from[0]).abs().rem_euclid(turn);
    let side = sheet.side(leap.to[1]);
    side.is_some() && side == sheet.side(leap.from[1]) && by.min(turn - by) > 1e-9 * turn
}

/// Whether the loops, run with the face on side `keeps`, have the point at
/// `at` in it: what they cross first going up from it says, and where they
/// cross nothing, going down.
fn loops_hold(
    sheet: &Sheet,
    tracks: &[Track],
    leaps: &[(usize, Leap)],
    at: [f64; 2],
    keeps: f64,
) -> bool {
    let turn = sheet.span(0);
    let marks = tracks
        .iter()
        .flat_map(|t| t.marks.windows(2).map(|w| (w[0], w[1])));
    let (mut above, mut below) = ((f64::INFINITY, 0.0), (f64::INFINITY, 0.0));
    for (a, b) in marks.chain(leaps.iter().map(|(_, l)| (l.from, l.to))) {
        let (lo, hi) = (a[0].min(b[0]), a[0].max(b[0]));
        let mut u = at[0] + ((lo - at[0]) / turn).ceil() * turn;
        while u < hi {
            let v = a[1] + (b[1] - a[1]) * (u - a[0]) / (b[0] - a[0]);
            let nearest = if v >= at[1] { &mut above } else { &mut below };
            if (v - at[1]).abs() < nearest.0 {
                *nearest = ((v - at[1]).abs(), (b[0] - a[0]) * keeps);
            }
            u += turn;
        }
    }
    if above.0.is_finite() {
        above.1 < 0.0
    } else {
        below.1 > 0.0
    }
}

/// Whether loop `l` is one edge, up and back.
fn up_and_back(prep: &FacePrep, l: usize) -> bool {
    let mut edges = prep
        .segments
        .iter()
        .filter(|s| s.loop_index == l && matches!(s.curve, Along::Edge(_)));
    let (Some(up), Some(down), None) = (edges.next(), edges.next(), edges.next()) else {
        return false;
    };
    up.edge_id == down.edge_id && (up.s0, up.s1) == (down.s1, down.s0)
}

/// The face's integrals about `p0`, as [`FacePrep::integrate`].
pub(super) fn integrate(
    prep: &FacePrep,
    p0: Point3,
    size: f64,
    rel: f64,
    check_size: f64,
) -> Result<FaceOut, BoundaryRefusal> {
    if prep.segments.is_empty() {
        return Err(BoundaryRefusal::EdgelessFace(prep.surface.type_name()));
    }
    let allowed = EDGE_GAP_REL_TOL * check_size;
    let reach = prep
        .segments
        .iter()
        .flat_map(|s| &s.samples)
        .fold(check_size, |m, p| m.max(p.magnitude()));
    let mut sheet = Sheet::new(&*prep.surface, reach, check_size)?;

    if sheet.longer_up() {
        sheet.swap()?;
    }
    // A loop along the seam alone shows no winding: the way the surface is
    // closed says which way it is read.
    if sheet.closed[1] && !sheet.closed[0] && (0..prep.loops).any(|l| up_and_back(prep, l)) {
        sheet.swap()?;
    }

    // ── The loops over the surface, and which way they wind.
    let mut followed = follow_loops(prep, &sheet, allowed)?;
    let winds = |round: &[[f64; 2]], sheet: &Sheet, k: usize| {
        round.iter().any(|r| r[k].abs() > 0.5 * sheet.span(k))
    };
    if winds(&followed.2, &sheet, 1) {
        if winds(&followed.2, &sheet, 0) {
            return Err(unusable("loops wind both ways round the surface"));
        }
        sheet.swap()?;
        followed = follow_loops(prep, &sheet, allowed)?;
        if winds(&followed.2, &sheet, 1) {
            return Err(unusable("loops wind both ways round the surface"));
        }
    }
    let (tracks, mut leaps, mut round) = followed;
    // A loop through a point of the surface may leave it either way round:
    // the way that has the face's recorded point in the face is its own.
    let mut keeps = None;
    if let (true, Some(inside)) = (
        sheet.closed[0] && leaps.iter().any(|(_, l)| along_a_point(&sheet, l)),
        prep.interior_hint,
    ) {
        let at = sheet.foot_near(&inside, None, allowed)?.at;
        let turned = |side: f64| {
            let (mut leaps, mut round) = (leaps.clone(), round.clone());
            turn_leaps(&sheet, &mut leaps, &mut round, side);
            loops_hold(&sheet, &tracks, &leaps, at, side).then_some((leaps, round, side))
        };
        if let (Some(one), None) | (None, Some(one)) = (turned(1.0), turned(-1.0)) {
            (leaps, round) = (one.0, one.1);
            keeps = Some(one.2);
        }
    }
    let mut deviation = tracks.iter().fold(0.0_f64, |m, t| m.max(t.off));
    let sigma = prep.facing() * sheet.handed()? * if sheet.swapped { -1.0 } else { 1.0 };
    let turn = sheet.span(0);
    let winding: Vec<i64> = round.iter().map(|r| (r[0] / turn).round() as i64).collect();
    let winding_loops: Vec<usize> = (0..prep.loops).filter(|&l| winding[l] != 0).collect();
    let mut mean_v = vec![(0.0_f64, 0usize); prep.loops];
    let mut low = f64::INFINITY;
    let mut touched = [false; 2];
    for (seg, track) in prep.segments.iter().zip(&tracks) {
        for at in &track.marks {
            mean_v[seg.loop_index].0 += at[1];
            mean_v[seg.loop_index].1 += 1;
            low = low.min(at[1]);
            if let Some(side) = sheet.side(at[1]) {
                touched[side] = true;
            }
        }
    }
    let mean = |l: usize| mean_v[l].0 / mean_v[l].1.max(1) as f64;

    // ── Where `v` is measured from, and the sign of each winding loop; the
    // others are signed by their own area.
    let mut eps = vec![0.0_f64; prep.loops];
    let sides = [sheet.range[1].0, sheet.range[1].1];
    let v_ref = match winding_loops.as_slice() {
        [] if touched[0] => sides[0],
        [] if touched[1] => sides[1],
        [] => low,
        &[a, b] if winding[a].abs() == 1 && winding[b].abs() == 1 => {
            let (lower, upper) = if mean(a) < mean(b) { (a, b) } else { (b, a) };
            eps[lower] = winding[lower] as f64;
            eps[upper] = -(winding[upper] as f64);
            low
        }
        // The face holds the one collapsed side there is, or the one its own
        // border comes to, or of two the one its recorded point is towards.
        &[l] if winding[l].abs() == 1 => match if let Some(side) = keeps {
            let up = side * winding[l] as f64 > 0.0;
            [!up, up]
        } else if touched[0] != touched[1] {
            touched
        } else if sheet.collapsed == [true; 2] {
            let inside = prep
                .interior_hint
                .ok_or_else(|| unusable("one loop round a surface with two ends"))?;
            let up = sheet.foot_near(&inside, None, allowed)?.at[1] > mean(l);
            [!up, up]
        } else {
            sheet.collapsed
        } {
            [true, false] => {
                eps[l] = -(winding[l] as f64);
                sides[0]
            }
            [false, true] => {
                eps[l] = winding[l] as f64;
                sides[1]
            }
            _ => return Err(unusable("one loop round a surface with no one end")),
        },
        _ => {
            return Err(unusable(
                "loop windings describe no region this surface can bound",
            ))
        }
    };

    // ── Along every edge.
    let scale = Param::Plane {
        o: p0,
        e1: Vector3::X,
        e2: Vector3::Y,
    };
    let rel = rel.max(FREE_REL);
    let tol = component_tolerances(&scale, size, rel);
    let left = sheet.cut_panels(p0, &tol)?;
    let sheet = &sheet;
    let rounding = FOOT_ULPS * f64::EPSILON * (reach / check_size).max(1.0);
    let mut loop_vals = vec![[0.0; N]; prep.loops];
    let mut err = [0.0; N];
    let mut gaps = Gaps::default();
    if sheet.seam > 0.0 {
        gaps.add(sheet.seam, size);
    }
    for (seg, track) in prep.segments.iter().zip(&tracks) {
        let curve = seg.curve.curve();
        let mut off = 0.0_f64;
        // Along a line `v` runs on, `u` stands still and nothing is measured.
        let still = 1e-14 * sheet.span(0) / (seg.s1 - seg.s0).abs();
        let mut eval = |s: f64, out: &mut Vals| -> Result<(), BoundaryRefusal> {
            let c = curve
                .evaluate(s)
                .map_err(|_| BoundaryRefusal::CurveEvaluation)?;
            let (at, [du, dv]) = track
                .read(sheet, s)
                .ok_or(BoundaryRefusal::SingularBoundary)?;
            let (own_u, own_v) = sheet.own(at);
            let e = sheet
                .surface
                .partials_at(own_u, own_v)
                .map_err(|_| BoundaryRefusal::SingularBoundary)?;
            let (su, sv) = if sheet.swapped {
                (e.2, e.1)
            } else {
                (e.1, e.2)
            };
            off = off.max(e.0.distance(&c.position));
            *out = [0.0; N];
            out[C_LEN] = c.derivative1.magnitude();
            if du.abs() > still {
                let h = sheet.inner(p0, sigma, at[0], v_ref, at[1], &sheet.panels)?;
                add_moments(out, &h, -du);
            }
            let strip = strip(
                e.0 - p0,
                su * du + sv * dv,
                c.position - p0,
                c.derivative1,
                sigma,
            );
            add_moments(out, &strip, 1.0);
            Ok(())
        };
        let accuracy = |s: f64| curve.evaluation_accuracy(s) + rounding;
        let (k, e) = between(
            &mut eval,
            track.cuts(sheet),
            seg.s0,
            seg.s1,
            &tol,
            &accuracy,
        )?;
        let lv = &mut loop_vals[seg.loop_index];
        for i in 0..C_LEN {
            lv[i] += k[i];
        }
        lv[C_LEN] += k[C_LEN].abs();
        deviation = deviation.max(off);
        gaps.add(off.max(join_length(seg)), k[C_LEN].abs().max(track.length));
        for i in 0..N {
            err[i] += e[i];
        }
        let walked: f64 = track
            .marks
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs())
            .sum();
        for i in 0..C_DU {
            err[i] += left[i] * walked;
        }
    }
    if deviation > allowed {
        return Err(BoundaryRefusal::CurveOffSurface {
            deviation,
            tolerance: allowed,
        });
    }
    // ── The leaps, bridged over the surface.
    for (l, leap) in &leaps {
        let by = [leap.to[0] - leap.from[0], leap.to[1] - leap.from[1]];
        let mut cuts = Vec::new();
        for k in 0..2 {
            if by[k] == 0.0 {
                continue;
            }
            for &line in &sheet.breaks[k] {
                let (a, b) = (leap.from[k].min(leap.to[k]), leap.from[k].max(leap.to[k]));
                let round = sheet.span(k);
                let mut at = if sheet.closed[k] {
                    line + ((a - line) / round).ceil() * round
                } else {
                    line
                };
                while at < b {
                    cuts.push((at - leap.from[k]) / by[k]);
                    if !sheet.closed[k] {
                        break;
                    }
                    at += round;
                }
            }
        }
        let mut off = 0.0_f64;
        let mut eval = |t: f64, out: &mut Vals| -> Result<(), BoundaryRefusal> {
            *out = [0.0; N];
            let at = [leap.from[0] + by[0] * t, leap.from[1] + by[1] * t];
            let jet = sheet.jet(at)?;
            off = off.max(jet.p.distance(&leap.c));
            if by[0].abs() > 1e-14 * sheet.span(0) {
                let h = sheet.inner(p0, sigma, at[0], v_ref, at[1], &sheet.panels)?;
                add_moments(out, &h, -by[0]);
            }
            let along = jet.d[0] * by[0] + jet.d[1] * by[1];
            let strip = strip(jet.p - p0, along, leap.c - p0, Vector3::ZERO, sigma);
            add_moments(out, &strip, 1.0);
            out[C_LEN] = along.magnitude();
            Ok(())
        };
        let accuracy = |_: f64| rounding;
        let (k, e) = between(&mut eval, cuts, 0.0, 1.0, &tol, &accuracy)?;
        // Bridged only where the surface stays by the edge all the way.
        if off > allowed {
            return Err(unusable("an edge leaps over its surface"));
        }
        gaps.add(off, k[C_LEN]);
        for i in 0..C_DU {
            loop_vals[*l][i] += k[i];
            err[i] += e[i] + left[i] * by[0].abs();
        }
    }

    // ── The loops together: as on a plane, the largest that does not wind is
    // the outline where none winds, and every other a hole.
    let area_floor = rel * size * size;
    let extent = |l: usize| loop_vals[l][C_AREA].abs();
    let outer = (0..prep.loops)
        .filter(|&l| mean_v[l].1 != 0)
        .max_by(|&a, &b| extent(a).total_cmp(&extent(b)))
        .filter(|_| winding_loops.is_empty());
    let mut doubtful = vec![false; prep.loops];
    for l in 0..prep.loops {
        if winding[l] != 0 || mean_v[l].1 == 0 {
            continue;
        }
        let own = loop_vals[l][C_AREA];
        if !(own.abs() > area_floor) {
            doubtful[l] = true;
            for (e, v) in err.iter_mut().zip(&loop_vals[l]).take(C_DU) {
                *e += 2.0 * v.abs();
            }
        }
        eps[l] = if outer == Some(l) {
            own.signum()
        } else {
            -own.signum()
        };
    }
    let mut vals = [0.0; N];
    for (l, lv) in loop_vals.iter().enumerate() {
        for i in 0..C_DU {
            vals[i] += eps[l] * lv[i];
        }
        vals[C_LEN] += lv[C_LEN];
    }
    if !(vals[C_AREA] > 0.0 || outer.is_some_and(|l| doubtful[l])) {
        return Err(unusable("face area is not positive"));
    }
    let senses = prep
        .segments
        .iter()
        .map(|seg| {
            if doubtful[seg.loop_index] {
                0.0
            } else {
                sigma * eps[seg.loop_index]
            }
        })
        .collect();
    Ok(FaceOut {
        vals,
        err,
        deviation,
        gaps,
        senses,
    })
}

/// [`adaptive`] from `s0` to `s1`, piece by piece between `cuts`.
fn between<F>(
    f: &mut F,
    mut cuts: Vec<f64>,
    s0: f64,
    s1: f64,
    tol: &Vals,
    accuracy: &dyn Fn(f64) -> f64,
) -> Result<(Vals, Vals), BoundaryRefusal>
where
    F: FnMut(f64, &mut Vals) -> Result<(), BoundaryRefusal>,
{
    in_order(&mut cuts, s0, s1);
    let mut sum = [0.0; N];
    let mut err = [0.0; N];
    let mut a = s0;
    // Some pieces are next to nothing long: no piece is asked for less than
    // an even share.
    let even = 1.0 / (cuts.len() + 1) as f64;
    for b in cuts.into_iter().chain(std::iter::once(s1)) {
        let share = ((b - a) / (s1 - s0)).abs().max(even);
        let (k, e) = adaptive(f, a, b, &tol.map(|t| t * share), accuracy, 1)?;
        for i in 0..N {
            sum[i] += k[i];
            err[i] += e[i];
        }
        a = b;
    }
    Ok((sum, err))
}
