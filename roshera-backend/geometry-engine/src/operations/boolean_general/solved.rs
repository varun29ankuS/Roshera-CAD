//! A branch of two surfaces' intersection that no closed form holds, defined
//! as the exact solution on both: at a parameter between two stations, the one
//! point of both surfaces in the plane across the chord there, near the
//! chord ([`super::guide`] proves there is one, and that the branch joins the
//! stations). It is solved for at every evaluation, so it lies on both
//! surfaces to rounding, as [`super::swept::SweptBranch`] does.
//!
//! **The parameter.** With `m₀`, `m₁` the cosines between a chord and the
//! curve's tangents at its two ends, the length along the chord runs as `s(t)
//! = m₀t + (m₁ − m₀)t²/(2h)` over a parameter length `h = 2c/(m₀ + m₁)`. Then
//! `|x'| = 1` at every station from both sides, so the curve is once
//! continuously differentiable in `t`, and its speed stays near one between.
//! Its second derivative steps at a station ([`Curve::breakpoints`]).
//!
//! **Derivatives.** `x_s = T/(T·D)`, and differentiating `f(x(s)) = 0` twice,
//! `∇f·x_ss = −x_s·∇²f·x_s`, the same for `g`, `x_ss·D = 0`.

mod kept;

use std::sync::Arc;

use super::carrier::Carrier;
use super::curve::fit_points;
use super::guide::{both, join, prove, rounding, size, step_across, Pair, Span, Station};
use super::recognise::kernel_surface;
use super::surface::AnalyticSurface;
use super::swept::{exact_point_polyline, similarity_scale};
use super::tol;
use crate::math::{MathError, MathResult, Matrix4, Point3, Tolerance, Vector2, Vector3};
use crate::primitives::curve::{
    Continuity, Curve, CurveIntersection, CurvePoint, NurbsCurve, ParameterRange,
};
use crate::primitives::surface::{Plane, Surface};

pub use kept::KeptBranch;

/// The stations of a branch, proved to be joined by it.
#[derive(Clone, Debug)]
struct Guide {
    pair: Pair,
    stations: Vec<Station>,
    /// Span `k` runs from station `k` to the next, the last of a closed
    /// branch back to station 0.
    spans: Vec<Span>,
    /// The parameter at each span's start, and at the last one's end.
    knots: Vec<f64>,
    /// The scale of the similarities the branch was carried by: the
    /// parameter keeps the length it was built with.
    scale: f64,
    closed: bool,
}

impl Guide {
    fn ends(&self, k: usize) -> Option<(&Station, &Station, &Span)> {
        let n = self.stations.len();
        Some((
            self.stations.get(k)?,
            self.stations.get((k + 1) % n)?,
            self.spans.get(k)?,
        ))
    }

    fn period(&self) -> f64 {
        self.knots.last().copied().unwrap_or(0.0)
    }

    /// The span parameter `t` falls in, and `t` moved into it by whole
    /// periods on a closed branch.
    fn locate(&self, t: f64) -> (usize, f64) {
        let period = self.period();
        let t = if self.closed && !(0.0..=period).contains(&t) {
            t - (t / period).floor() * period
        } else {
            t
        };
        let k = self.knots.partition_point(|&x| x <= t);
        (
            k.saturating_sub(1).min(self.spans.len().saturating_sub(1)),
            t,
        )
    }

    /// The span at `t`, the length along its chord, and that length's first
    /// two derivatives.
    fn along(&self, t: f64) -> Option<(usize, [f64; 3])> {
        let (k, t) = self.locate(t);
        let (p, q, span) = self.ends(k)?;
        let (t0, t1) = (*self.knots.get(k)?, *self.knots.get(k + 1)?);
        let (m0, m1) = (p.along.dot(&span.dir), q.along.dot(&span.dir));
        let h = t1 - t0;
        let e = t - t0;
        let bend = (m1 - m0) / h;
        // The end of a span is its station whatever `e` rounds to.
        let s = if t >= t1 {
            span.chord
        } else {
            self.scale * (m0 * e + 0.5 * bend * e * e)
        };
        Some((k, [s, self.scale * (m0 + bend * e), self.scale * bend]))
    }

    fn solve(&self, t: f64) -> Option<(usize, Point3, [Vector2; 2])> {
        let (k, [s, ..]) = self.along(t)?;
        let (p, q, span) = self.ends(k)?;
        let (x, uv) = span.solve(&self.pair, p, q, s)?;
        Some((k, x, uv))
    }
}

/// The range of `one` and then `next`, which may be whole `period` on from where the first
/// ends, and whether it is all of one; `None` where the second does not begin there.
pub(crate) fn ranges_joined(
    one: (f64, f64),
    next: (f64, f64),
    period: Option<f64>,
) -> Option<((f64, f64), bool)> {
    let gap = one.1 - next.0;
    let on = period.map_or(0.0, |p| (gap / p).round() * p);
    let near = 1e-9 * (1.0 + period.unwrap_or(0.0));
    if (gap - on).abs() > near {
        return None;
    }
    let end = next.1 + on;
    let closed = period.is_some_and(|p| (end - one.0 - p).abs() <= near);
    let too_long = period.is_some_and(|p| end - one.0 > p + near);
    (!too_long).then_some(((one.0, end), closed))
}

/// A branch of two surfaces' intersection, solved for at every evaluation.
#[derive(Clone, Debug)]
pub struct SolvedBranch {
    guide: Arc<Guide>,
    /// The parameter range kept; a piece of a closed branch may run on past
    /// its period.
    range: (f64, f64),
    /// Whether it is the whole of a closed branch.
    closed: bool,
    /// Read backwards: the parameter `lo + hi − t`.
    reversed: bool,
}

/// What a [`SolvedBranch`] is written to a file as, beside its two surfaces:
/// from these it is proved again ([`SolvedBranch::from_stored`]).
#[derive(Clone, Debug)]
pub struct StoredBranch {
    /// The stations' points, in order.
    pub stations: Vec<Point3>,
    /// The way the branch runs at the first.
    pub along: Vector3,
    /// Whether the last station is joined back to the first.
    pub ring: bool,
    /// Millimetres to the unit of the parameter.
    pub scale: f64,
    /// The parameter range kept.
    pub range: (f64, f64),
    /// Whether the range is the whole of a closed branch.
    pub closed: bool,
    /// Whether it is read backwards.
    pub reversed: bool,
}

impl SolvedBranch {
    /// Its two surfaces as the kernel's own, and the rest of it, to be
    /// written; `None` where a surface is not one of the five.
    pub fn stored(&self) -> Option<([Box<dyn Surface>; 2], StoredBranch)> {
        let g = &self.guide;
        let own = |c: &Arc<dyn Carrier>| kernel_surface(c.analytic()?);
        Some((
            [own(&g.pair[0])?, own(&g.pair[1])?],
            StoredBranch {
                stations: g.stations.iter().map(|s| s.at).collect(),
                along: g.stations.first()?.along,
                ring: g.closed,
                scale: g.scale,
                range: self.range,
                closed: self.closed,
                reversed: self.reversed,
            },
        ))
    }

    /// The branch read back, every span of it proved again; `None` where a
    /// station is off a surface or a span is not proved, so that nothing in a
    /// file is taken at its word.
    pub fn from_stored(on: [&dyn Surface; 2], b: &StoredBranch) -> Option<SolvedBranch> {
        let read = |s: &dyn Surface| -> Option<Arc<dyn Carrier>> {
            Some(Arc::new(AnalyticSurface::from_surface(s).ok()?))
        };
        let pair: Pair = [read(on[0])?, read(on[1])?];
        if !(b.scale > 0.0 && b.scale.is_finite() && b.range.0 < b.range.1) {
            return None;
        }
        let mut stations: Vec<Station> = Vec::with_capacity(b.stations.len());
        for &p in &b.stations {
            // The proof of a span has both its tangents along its chord; one
            // may run more than square to the other.
            let (uv, along) = stations
                .last()
                .map_or(([Vector2::ZERO; 2], b.along), |s| (s.uv, p - s.at));
            let (v, g, _) = both(&pair, p, uv)?;
            let near = 1e-3 * tol::LINEAR + rounding(p, size(&pair));
            if !(0..2).all(|k| v[k].abs() <= near * g[k].magnitude()) {
                return None;
            }
            stations.push(Station::at(&pair, p, uv, Some(along))?);
        }
        let joined = stations.windows(2).map(|w| match w {
            [p, q] => join(&pair, p, q),
            _ => None,
        });
        let mut spans = joined.collect::<Option<Vec<Span>>>()?;
        if b.ring {
            spans.push(prove(&pair, stations.last()?, stations.first()?)?);
        }
        let whole = SolvedBranch::new(pair, stations, spans, b.ring)?;
        let mut guide = Arc::unwrap_or_clone(whole.guide);
        guide.scale = b.scale;
        for t in &mut guide.knots {
            *t /= b.scale;
        }
        let end = guide.period();
        let slack = 1e-9 * end;
        let within = b.range.0 >= -slack && b.range.1 <= end + slack;
        if !(within || b.ring && b.range.1 - b.range.0 <= end + slack) {
            return None;
        }
        Some(SolvedBranch {
            guide: Arc::new(guide),
            range: b.range,
            closed: b.closed && b.ring,
            reversed: b.reversed,
        })
    }

    /// The branch through the stations with the proof of each span; a closed
    /// branch's last span runs back to its first station.
    pub(crate) fn new(
        pair: Pair,
        stations: Vec<Station>,
        spans: Vec<Span>,
        closed: bool,
    ) -> Option<SolvedBranch> {
        let n = stations.len();
        if spans.is_empty() || spans.len() + usize::from(!closed) != n {
            return None;
        }
        let mut knots = vec![0.0];
        let mut t = 0.0;
        for (k, s) in spans.iter().enumerate() {
            let (p, q) = (stations.get(k)?, stations.get((k + 1) % n)?);
            t += 2.0 * s.chord / (p.along.dot(&s.dir) + q.along.dot(&s.dir));
            knots.push(t);
        }
        t.is_finite().then(|| SolvedBranch {
            guide: Arc::new(Guide {
                pair,
                stations,
                spans,
                knots,
                scale: 1.0,
                closed,
            }),
            range: (0.0, t),
            closed,
            reversed: false,
        })
    }

    /// The parameter range.
    pub fn domain(&self) -> (f64, f64) {
        self.range
    }

    /// The two surfaces.
    pub fn surfaces(&self) -> [&Arc<dyn Carrier>; 2] {
        [&self.guide.pair[0], &self.guide.pair[1]]
    }

    /// Whether the point `x`, on both surfaces, lies on this branch.
    pub(crate) fn holds(&self, x: Point3) -> bool {
        let g = &self.guide;
        g.spans
            .iter()
            .zip(&g.stations)
            .any(|(s, p)| s.holds(&g.pair, p, x).is_some())
    }

    /// The parameters on the two surfaces of the point at `t`.
    pub fn images(&self, t: f64) -> Option<[Vector2; 2]> {
        let (_, x, uv) = self.guide.solve(self.inner(t))?;
        let pair = &self.guide.pair;
        Some([pair[0].image(x, uv[0])?, pair[1].image(x, uv[1])?])
    }

    /// The same branch over `range` of its parameter as an edge's curve,
    /// open; `None` for a branch read backwards, whose parameter is mirrored
    /// about its own range.
    pub(crate) fn edge_part(&self, range: (f64, f64)) -> Option<SolvedBranch> {
        (!self.reversed).then(|| self.part(range))
    }

    /// This piece and `next`, which begins where it ends, as one piece of the branch both
    /// are of; `None` where they are not, or one is read backwards.
    pub(crate) fn joined(&self, next: &SolvedBranch) -> Option<SolvedBranch> {
        if self.reversed || next.reversed || !Arc::ptr_eq(&self.guide, &next.guide) {
            return None;
        }
        let period = self.guide.closed.then(|| self.guide.period());
        let (range, closed) = ranges_joined(self.range, next.range, period)?;
        Some(SolvedBranch {
            closed,
            ..self.part(range)
        })
    }

    /// All of the branch as an open curve, read by the parameter it is read
    /// by now; of a ring, the one turn that `middle` is the middle of. `None`
    /// for a branch read backwards.
    pub(crate) fn about(&self, middle: f64) -> Option<SolvedBranch> {
        let end = self.guide.period();
        self.edge_part(if self.guide.closed {
            (middle - 0.5 * end, middle + 0.5 * end)
        } else {
            (0.0, end)
        })
    }

    fn part(&self, range: (f64, f64)) -> SolvedBranch {
        SolvedBranch {
            range,
            closed: false,
            ..self.clone()
        }
    }

    fn inner(&self, t: f64) -> f64 {
        if self.reversed {
            self.range.0 + self.range.1 - t
        } else {
            t
        }
    }

    /// The point at `t`; not finite where it was not found, which the proof
    /// of the spans rules out for a finite `t` in the range.
    pub(crate) fn position(&self, t: f64) -> Point3 {
        self.guide
            .solve(self.inner(t))
            .map_or(Point3::new(f64::NAN, f64::NAN, f64::NAN), |(_, x, _)| x)
    }

    /// How far rounding may leave the derivative summed from `t0` to `t1`,
    /// within one span, from the way between the points there. Each point
    /// carries what rounding leaves of the surfaces' values as many times over
    /// as the surfaces cross at a shallow angle, and the derivative its own.
    pub(crate) fn roughness(&self, t0: f64, t1: f64) -> f64 {
        let mid = 0.5 * (t0 + t1);
        let (k, _) = self.guide.locate(self.inner(mid));
        self.guide.ends(k).map_or(0.0, |(p, _, s)| {
            2.0 * s.lean * rounding(p.at, size(&self.guide.pair))
                + self.evaluation_accuracy(mid) * (t1 - t0).abs()
        })
    }

    /// The point and its first two derivatives at `t`.
    fn eval_all(&self, t: f64) -> MathResult<[Vector3; 3]> {
        let g = &self.guide;
        let solved = || {
            let (k, [_, ds, dds]) = g.along(self.inner(t))?;
            let (_, x, uv) = g.solve(self.inner(t))?;
            let span = g.spans.get(k)?;
            let (_, n, _) = both(&g.pair, x, uv)?;
            let run = n[0].cross(&n[1]);
            let xs = run * (1.0 / run.dot(&span.dir));
            let curl = [
                g.pair[0].second(x, uv[0], xs)?.dot(&xs),
                g.pair[1].second(x, uv[1], xs)?.dot(&xs),
            ];
            let xss = step_across(curl, n, span.dir)?;
            let sign = if self.reversed { -1.0 } else { 1.0 };
            Some([x, xs * (ds * sign), xss * (ds * ds) + xs * dds])
        };
        match solved() {
            Some(d) if d.iter().all(|v| v.is_finite()) => Ok(d),
            _ if !t.is_finite() => Err(MathError::InvalidParameter(
                "SolvedBranch: parameter is not finite".to_string(),
            )),
            _ => Err(MathError::NumericalInstability),
        }
    }

    /// The parameters of the stations strictly inside `(lo, hi)`, ascending.
    pub(crate) fn stations_within(&self, lo: f64, hi: f64) -> Vec<f64> {
        let g = &self.guide;
        let (a, b) = if self.reversed {
            (self.inner(hi), self.inner(lo))
        } else {
            (lo, hi)
        };
        let period = g.period();
        let turns = if g.closed && period > 0.0 {
            (a / period).floor() as i64..=(b / period).floor() as i64
        } else {
            0..=0
        };
        let own = if g.closed {
            g.spans.len()
        } else {
            g.knots.len()
        };
        let gap = 1e-12 * (1.0 + period);
        let mut out: Vec<f64> = turns
            .flat_map(|k| g.knots.iter().take(own).map(move |x| x + k as f64 * period))
            .filter(|&x| x > a + gap && x < b - gap)
            .map(|x| self.inner(x))
            .collect();
        if self.reversed {
            out.reverse();
        }
        out
    }

    /// The range's ends and `each` equal steps between consecutive stations.
    fn readings(&self, each: usize) -> Vec<f64> {
        let (lo, hi) = self.range;
        let mut cuts = vec![lo];
        cuts.extend(self.stations_within(lo, hi));
        cuts.push(hi);
        let mut out = vec![lo];
        for w in cuts.windows(2) {
            if let [a, b] = *w {
                out.extend((1..each).map(|i| a + (b - a) * i as f64 / each as f64));
                out.push(b);
            }
        }
        out
    }

    /// The branch as a cubic spline and how far it strays from the branch and
    /// from both surfaces, in mm, at most half of [`tol::LINEAR`]; `None`
    /// where no such spline was found within the fit's caps.
    pub fn fitted(&self) -> Option<(NurbsCurve, f64)> {
        let gap = |p: Point3, s: f64| {
            let uv = self.images(s).unwrap_or([Vector2::ZERO; 2]);
            let off = |k: usize| self.guide.pair.get(k).and_then(|c| c.local(p, uv[k]));
            [0, 1]
                .into_iter()
                .map(|k| off(k).map_or(f64::INFINITY, |l| l.value.abs()))
                .fold(0.0, f64::max)
        };
        let sample = |t: f64, _: Option<Point3>| self.position(t);
        let steps = self.stations_within(self.range.0, self.range.1).len() + 1;
        let (spline, worst) = fit_points(
            &sample,
            &gap,
            self.range,
            self.closed,
            (2 * steps).clamp(24, 512),
        )
        .ok()?;
        Some((spline.to_nurbs().ok()?, worst))
    }

    /// The image under a similarity of scale `k`.
    fn similar(&self, m: &Matrix4, k: f64) -> Option<SolvedBranch> {
        let g = &self.guide;
        let pair = [g.pair[0].moved(m, k)?, g.pair[1].moved(m, k)?];
        let dir = |v: Vector3| m.transform_vector(&v) * (1.0 / k);
        let stations = g
            .stations
            .iter()
            .map(|s| {
                let at = m.transform_point(&s.at);
                Some(Station {
                    at,
                    along: dir(s.along),
                    uv: [pair[0].image(at, s.uv[0])?, pair[1].image(at, s.uv[1])?],
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let spans = g
            .spans
            .iter()
            .map(|s| Span {
                dir: dir(s.dir),
                chord: s.chord * k,
                tube: s.tube * k,
                stiff: s.stiff / k,
                lean: s.lean,
            })
            .collect();
        Some(SolvedBranch {
            guide: Arc::new(Guide {
                pair,
                stations,
                spans,
                knots: g.knots.clone(),
                scale: g.scale * k,
                closed: g.closed,
            }),
            ..self.clone()
        })
    }
}

impl PartialEq for SolvedBranch {
    /// The same branch read the same way: over one range, through the same
    /// points at its ends and middle.
    fn eq(&self, other: &SolvedBranch) -> bool {
        let (lo, hi) = self.range;
        self.range == other.range
            && [lo, 0.5 * (lo + hi), hi]
                .into_iter()
                .all(|t| self.position(t) == other.position(t))
    }
}

/// Steps between two stations where the branch is read to bracket a nearest
/// point: a span turns by less than a right angle.
const EACH: usize = 4;

impl Curve for SolvedBranch {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let d = self.eval_all(t)?;
        Ok(CurvePoint {
            position: d[0],
            derivative1: d[1],
            derivative2: Some(d[2]),
            derivative3: None,
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let d = self.eval_all(t)?;
        let mut out: Vec<Vector3> = d.iter().take(order.min(2) + 1).copied().collect();
        // Past the second order: central differences of the one below, a step
        // of 1e-4 of the range each.
        let h = 1e-4 * (self.range.1 - self.range.0).abs().max(1e-12);
        let mut below: Box<dyn Fn(f64) -> MathResult<Vector3> + '_> =
            Box::new(move |x| Ok(self.eval_all(x)?[2]));
        for _ in 3..=order {
            let prev = below;
            let next: Box<dyn Fn(f64) -> MathResult<Vector3> + '_> =
                Box::new(move |x| Ok((prev(x + h)? - prev(x - h)?) * (0.5 / h)));
            out.push(next(t)?);
            below = next;
        }
        Ok(out)
    }

    fn parameter_range(&self) -> ParameterRange {
        ParameterRange::new(self.range.0, self.range.1)
    }

    fn is_closed(&self) -> bool {
        self.closed
    }

    fn is_periodic(&self) -> bool {
        self.closed
    }

    fn period(&self) -> Option<f64> {
        self.closed.then(|| self.guide.period())
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_planar(&self, tolerance: Tolerance) -> bool {
        self.get_plane(tolerance).is_some()
    }

    /// The plane one of its surfaces is, where one is.
    fn get_plane(&self, _tolerance: Tolerance) -> Option<Plane> {
        self.guide.pair.iter().find_map(|c| match c.analytic()? {
            super::surface::AnalyticSurface::Plane { frame } => {
                Plane::new(frame.origin, frame.z, frame.x).ok()
            }
            _ => None,
        })
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(SolvedBranch {
            reversed: !self.reversed,
            ..self.clone()
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        // A similarity carries both surfaces and every proof with it: exact.
        // Any other map takes a surface to one of no kind held here: the
        // fit's image.
        match similarity_scale(matrix).and_then(|k| self.similar(matrix, k)) {
            Some(b) => Box::new(b),
            None => self.to_nurbs().transform(matrix),
        }
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        // Simpson's rule on |x'| over each stretch between stations, where it
        // is smooth.
        const STEPS: usize = 16;
        let (lo, hi) = (t1.min(t2), t1.max(t2));
        let mut cuts = vec![lo];
        cuts.extend(self.stations_within(lo, hi));
        cuts.push(hi);
        let mut sum = 0.0;
        for w in cuts.windows(2) {
            let [a, b] = *w else { continue };
            let h = (b - a) / STEPS as f64;
            for i in 0..=STEPS {
                let weight = match i {
                    0 | STEPS => 1.0,
                    _ if i % 2 == 1 => 4.0,
                    _ => 2.0,
                };
                sum += weight * h / 3.0 * self.eval_all(a + h * i as f64)?[1].magnitude();
            }
        }
        Ok(sum)
    }

    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64> {
        let (lo, hi) = self.range;
        let total = self.arc_length_between(lo, hi, tolerance)?;
        if total <= 0.0 || length <= 0.0 {
            return Ok(lo);
        }
        if length >= total {
            return Ok(hi);
        }
        // Newton's method on the length from the start: the speed is near one.
        let mut t = lo + (hi - lo) * length / total;
        for _ in 0..20 {
            let off = self.arc_length_between(lo, t, tolerance)? - length;
            let next = (t - off / self.eval_all(t)?[1].magnitude()).clamp(lo, hi);
            let done = (next - t).abs() <= 1e-13 * (1.0 + hi.abs());
            t = next;
            if done {
                break;
            }
        }
        Ok(t)
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let ts = self.readings(EACH);
        let far = |t: f64| self.position(t).distance(point);
        let Some((k, best)) = ts
            .iter()
            .map(|&t| far(t))
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            return Err(MathError::NumericalInstability);
        };
        let at = |k: usize| ts.get(k).copied().unwrap_or(self.range.1);
        let last = ts.len() - 1;
        let descend = |k: usize| -> MathResult<f64> {
            let (a, b) = (at(k.saturating_sub(1)), at((k + 1).min(last)));
            let mut t = at(k);
            for _ in 0..32 {
                let d = self.eval_all(t)?;
                let r = d[0] - *point;
                let slope = d[1].magnitude_squared() + r.dot(&d[2]);
                if slope <= 0.0 {
                    break;
                }
                let next = (t - r.dot(&d[1]) / slope).clamp(a, b);
                let done = (next - t).abs() <= 1e-15 * (1.0 + t.abs());
                t = next;
                if done {
                    break;
                }
            }
            Ok(if far(t) > best { at(k) } else { t })
        };
        let mut t = descend(k)?;
        // The two ends of a whole closed branch, read as closed or as an
        // edge's curve, are one point: the nearest may lie to either side.
        let ring = || {
            self.position(self.range.0)
                .distance(&self.position(self.range.1))
                <= tol::LINEAR
        };
        if (k == 0 || k == last) && ring() {
            let other = descend(last - k)?;
            if far(other) < far(t) {
                t = other;
            }
        }
        Ok((t, self.position(t)))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        let near = tolerance.distance();
        let ts = self.readings(EACH);
        let ds: Vec<f64> = ts
            .iter()
            .map(|&t| self.position(t).distance(point))
            .collect();
        let mut out: Vec<f64> = Vec::new();
        for (w, d) in ts.windows(2).zip(ds.windows(2)) {
            let ([a, b], [da, db]) = (w, d) else { continue };
            // An arc is at most twice its chord, and the chord at most the
            // parameter's length.
            let reach = 2.0 * self.guide.scale * (b - a);
            if da.min(*db) > reach + near {
                continue;
            }
            let mut t = 0.5 * (a + b);
            for _ in 0..32 {
                let Ok(e) = self.eval_all(t) else { break };
                let step = (e[0] - *point).dot(&e[1]) / e[1].magnitude_squared();
                let next = (t - step).clamp(*a, *b);
                let done = (next - t).abs() <= 1e-14 * (1.0 + t.abs());
                t = next;
                if done {
                    break;
                }
            }
            let fresh = out
                .last()
                .is_none_or(|&l| t - l > 4.0 * near / self.guide.scale);
            if fresh && self.position(t).distance(point) <= near {
                out.push(t);
            }
        }
        out
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let (lo, hi) = self.range;
        Ok((self.subcurve(lo, t)?, self.subcurve(t, hi)?))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let (lo, hi) = self.range;
        if !(t1 >= lo && t2 <= hi && t1 < t2) {
            return Err(MathError::InvalidParameter(format!(
                "SolvedBranch::subcurve: invalid interval [{t1}, {t2}] in [{lo}, {hi}]"
            )));
        }
        let (a, b) = if self.reversed {
            (self.inner(t2), self.inner(t1))
        } else {
            (t1, t2)
        };
        Ok(Box::new(self.part((a, b))))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        crate::primitives::curve::continuity(self, other, at_end, tolerance)
    }

    fn to_nurbs(&self) -> NurbsCurve {
        match self.fitted() {
            Some((c, _)) => c,
            None => exact_point_polyline(
                self.readings(64)
                    .into_iter()
                    .map(|t| self.position(t))
                    .collect(),
            ),
        }
    }

    fn type_name(&self) -> &'static str {
        "SolvedIntersectionBranch"
    }

    fn breakpoints(&self) -> Vec<f64> {
        self.stations_within(self.range.0, self.range.1)
    }

    /// A rounding of the surfaces' values moves the point by `|A⁻¹|` times
    /// it, and the derivatives by the bend times that again.
    fn evaluation_accuracy(&self, t: f64) -> f64 {
        let (k, _) = self.guide.locate(self.inner(t));
        self.guide.ends(k).map_or(f64::EPSILON, |(p, _, s)| {
            f64::EPSILON * s.lean + s.stiff * s.lean * rounding(p.at, size(&self.guide.pair))
        })
    }

    /// An arc is at most twice its chord, so between two readings the branch
    /// keeps within their distance of them.
    fn bounding_box(&self) -> (Point3, Point3) {
        let pts: Vec<Point3> = self
            .readings(EACH)
            .into_iter()
            .map(|t| self.position(t))
            .collect();
        let inf = f64::INFINITY;
        let mut lo = Point3::new(inf, inf, inf);
        let mut hi = -lo;
        let mut step: f64 = 0.0;
        for (i, p) in pts.iter().enumerate() {
            (lo, hi) = (lo.min(p), hi.max(p));
            if let Some(q) = i.checked_sub(1).and_then(|j| pts.get(j)) {
                step = step.max(p.distance(q));
            }
        }
        let pad = Vector3::new(1.0, 1.0, 1.0) * (step + tol::LINEAR);
        (lo - pad, hi + pad)
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        crate::primitives::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(&self, plane: &Plane, tolerance: Tolerance) -> MathResult<Vec<f64>> {
        crate::primitives::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        self.closest_point(point, tolerance).into_iter().collect()
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}
