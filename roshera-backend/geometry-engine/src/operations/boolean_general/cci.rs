//! Curve × curve intersection, for edge × edge crossings and grazes between
//! boundaries on a shared surface: the points where two curves meet, each a
//! crossing or a touch, and the stretches along which they run together.
//!
//! A line against a line, a line against a circle or ellipse, and two
//! coplanar circles have closed forms. A curve against a conic it does not
//! share a plane with meets it only where it crosses the conic's plane, which
//! is a curve × surface intersection. Two curves that are each exactly a
//! rational spline are searched as splines. Every other pair is the distance from
//! one curve to the other sampled along the first, each local least settled
//! by golden-section search, the nearest point on the second found through
//! boxes over its spans ([`CurveIndex`]).
//!
//! Ported from springrep `src/boolean/csi.rs` (`curve_curve`, `line_conic`,
//! `grazing`, `curve_curve_near`, `on_three`, `onto_surface`, `GRAZE_GAP`,
//! `CurveIndex`, `sampled_curve_curve`, `curve_distance`, `within`) and
//! `src/numeric.rs` (`solve2`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

// Reason: sample and span vectors are indexed by positions bounded by their
// own lengths, checked inline.
#![allow(clippy::indexing_slicing)]

use std::cell::OnceCell;

use super::csi::{self, foot, minimise, signed_distance, CurveSurfaceMeet, HitKind};
use super::edge_curve::{EdgeCurve, Form, Trig};
use super::error::CsiError;
use super::numeric::bisect;
use super::screw;
use super::surface::{unit, AnalyticSurface};
use super::tol;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Curve, ParameterRange};
use crate::primitives::curve_meet;
use crate::primitives::spiral::Spiral;

type Result<T> = std::result::Result<T, CsiError>;

/// Two vertices closer than this, mm, along curves running nearly together
/// are one meeting.
pub const GRAZE_GAP: f64 = 1e-5;

/// One meeting of two curves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveCurveHit {
    /// The meeting point, within `LINEAR` of both curves.
    pub point: Point3,
    /// The first curve's parameter.
    pub t1: f64,
    /// The second curve's parameter.
    pub t2: f64,
    /// A crossing where the curves' tangents part by more than the tangent
    /// tolerance; a touch otherwise.
    pub kind: HitKind,
}

/// A stretch along which two curves run within `LINEAR` of each other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveOverlap {
    /// The stretch in the first curve's parameter.
    pub t1: (f64, f64),
    /// The stretch in the second curve's parameter, at the same ends (not
    /// necessarily increasing).
    pub t2: (f64, f64),
}

/// Where two curves meet: isolated points, and stretches they share.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurveCurveMeet {
    /// The isolated meetings.
    pub hits: Vec<CurveCurveHit>,
    /// The shared stretches.
    pub overlaps: Vec<CurveOverlap>,
}

/// The parameter range checked against the curve's own.
fn checked(c: &dyn Curve, range: (f64, f64)) -> Result<(f64, f64)> {
    if !(range.0.is_finite() && range.1.is_finite()) {
        return Err(CsiError::BadRange("not finite"));
    }
    if range.1 < range.0 {
        return Err(CsiError::BadRange("runs backwards"));
    }
    let own = c.parameter_range();
    let slack = 1e-12 * (1.0 + own.start.abs().max(own.end.abs()));
    if range.0 < own.start - slack || range.1 > own.end + slack {
        return Err(CsiError::BadRange("outside the curve's parameter range"));
    }
    Ok((range.0.max(own.start), range.1.min(own.end)))
}

// ------------------------------------------------------------ the index

/// The distance from `p` to the curve over `(a, b)`, and the parameter of the
/// nearest point: the least of 8 readings, settled by golden-section search
/// between its neighbours.
fn project_span(e: &EdgeCurve, (a, b): (f64, f64), p: Point3) -> (f64, f64) {
    const N: usize = 8;
    let at = |k: usize| a + (b - a) * k as f64 / N as f64;
    let mut best = (f64::INFINITY, 0);
    for k in 0..=N {
        let d = e.eval(at(k)).distance_squared(&p);
        if d < best.0 {
            best = (d, k);
        }
    }
    let (lo, hi) = (at(best.1.saturating_sub(1)), at((best.1 + 1).min(N)));
    let mut t = minimise(&mut |t: f64| e.eval(t).distance_squared(&p), lo, hi);
    // Comparing values places the least to the root of rounding; Gauss-Newton
    // steps on (C(t) − p)·C'(t) = 0 place it to rounding.
    for _ in 0..4 {
        let d1 = e.d1(t);
        let g = d1.magnitude_squared();
        if !(g.is_finite() && g > 0.0) {
            break;
        }
        let next = (t - (e.eval(t) - p).dot(&d1) / g).clamp(a, b);
        if !next.is_finite() || e.eval(next).distance(&p) > e.eval(t).distance(&p) {
            break;
        }
        t = next;
    }
    let (dt, db) = (e.eval(t).distance(&p), best.0.sqrt());
    if dt <= db {
        (dt, t)
    } else {
        (db, at(best.1))
    }
}

/// A curve's range cut into spans, each with a box that holds it, for
/// nearest-point queries that only project onto the spans that can hold the
/// nearest point.
pub(crate) struct CurveIndex<'a, 'b> {
    curve: &'a EdgeCurve<'b>,
    spans: Vec<(f64, f64, (Point3, Point3))>,
}

impl<'a, 'b> CurveIndex<'a, 'b> {
    pub(crate) fn new(curve: &'a EdgeCurve<'b>, range: (f64, f64)) -> CurveIndex<'a, 'b> {
        let mut cuts = vec![range.0];
        cuts.extend(curve.breakpoints(range.0, range.1));
        cuts.push(range.1);
        if cuts.len() < 9 {
            cuts = (0..=16)
                .map(|i| range.0 + (range.1 - range.0) * i as f64 / 16.0)
                .collect();
        }
        let spans = cuts
            .windows(2)
            .map(|w| {
                let n = 8;
                let pts: Vec<Point3> = (0..=n)
                    .map(|i| curve.eval(w[0] + (w[1] - w[0]) * i as f64 / n as f64))
                    .collect();
                let mut lo = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
                let mut hi = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
                let mut chord: f64 = 0.0;
                for (i, q) in pts.iter().enumerate() {
                    lo = lo.min(q);
                    hi = hi.max(q);
                    if i > 0 {
                        chord = chord.max(q.distance(&pts[i - 1]));
                    }
                }
                // Between samples the curve strays from them by less than a
                // chord.
                let pad = Vector3::new(chord, chord, chord);
                (w[0], w[1], (lo - pad, hi + pad))
            })
            .collect();
        CurveIndex { curve, spans }
    }

    /// The distance from `p` to the curve, and the parameter of the nearest
    /// point.
    pub(crate) fn distance(&self, p: Point3) -> (f64, f64) {
        let gap = |bb: &(Point3, Point3)| {
            let (lo, hi) = bb;
            Vector3::new(
                (lo.x - p.x).max(p.x - hi.x).max(0.0),
                (lo.y - p.y).max(p.y - hi.y).max(0.0),
                (lo.z - p.z).max(p.z - hi.z).max(0.0),
            )
            .magnitude()
        };
        let gaps: Vec<f64> = self.spans.iter().map(|s| gap(&s.2)).collect();
        // The search stops at the first span whose gap passes the best
        // distance, and the span of least gap comes first.
        let Some(first) = (0..gaps.len()).min_by(|&a, &b| gaps[a].total_cmp(&gaps[b])) else {
            return (f64::INFINITY, 0.0);
        };
        let (a, b, _) = self.spans[first];
        let bound = project_span(self.curve, (a, b), p).0;
        let mut order: Vec<(f64, usize)> = gaps
            .iter()
            .enumerate()
            .filter(|&(_, &g)| g <= bound)
            .map(|(i, &g)| (g, i))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best = (f64::INFINITY, self.spans[0].0);
        for (g, i) in order {
            if g > best.0 {
                break;
            }
            let (a, b, _) = self.spans[i];
            let r = project_span(self.curve, (a, b), p);
            if r.0 < best.0 {
                best = r;
            }
        }
        best
    }
}

/// The nearest point of a curve over a range: in closed form on a line or a
/// circle's arc, otherwise through a [`CurveIndex`] built at the first
/// query.
pub(crate) struct Near<'a, 'b> {
    e: &'a EdgeCurve<'b>,
    range: (f64, f64),
    index: OnceCell<CurveIndex<'a, 'b>>,
}

impl<'a, 'b> Near<'a, 'b> {
    pub(crate) fn new(e: &'a EdgeCurve<'b>, range: (f64, f64)) -> Near<'a, 'b> {
        Near {
            e,
            range,
            index: OnceCell::new(),
        }
    }

    /// The distance from `p` to the curve, and the parameter of the nearest
    /// point.
    pub(crate) fn distance(&self, p: Point3) -> (f64, f64) {
        let (lo, hi) = self.range;
        match &self.e.form {
            Form::Line { o, d } => {
                let t = ((p - *o).dot(d) / d.magnitude_squared()).clamp(lo, hi);
                ((*o + *d * t).distance(&p), t)
            }
            Form::Trig(g) if g.circle_radius().is_some() => {
                let q = p - g.c;
                let a = q.dot(&g.v).atan2(q.dot(&g.u));
                let (th0, th1) = (g.angle(lo), g.angle(hi));
                let a = th0 + (a - th0).rem_euclid(std::f64::consts::TAU);
                let mut best = (f64::INFINITY, lo);
                let mut take = |t: f64| {
                    let d = self.e.eval(t).distance(&p);
                    if d < best.0 {
                        best = (d, t);
                    }
                };
                if a <= th1 {
                    take(g.param(a).clamp(lo, hi));
                }
                take(lo);
                take(hi);
                best
            }
            Form::Spiral(s) => {
                let r = ParameterRange::new(lo, hi);
                let t = Spiral { range: r, ..**s }.nearest(p);
                (s.at(t).distance(&p), t)
            }
            _ => {
                let read = self
                    .index
                    .get_or_init(|| CurveIndex::new(self.e, self.range))
                    .distance(p);
                // A point of an ellipse has its angle in closed form, however
                // sharp the ellipse's ends are to samples.
                let own = match &self.e.form {
                    Form::Trig(g) => g.angle_of(p).and_then(|a| {
                        let th0 = g.angle(lo);
                        let a = th0 + (a - th0).rem_euclid(std::f64::consts::TAU);
                        (a <= g.angle(hi)).then(|| g.param(a).clamp(lo, hi))
                    }),
                    _ => None,
                };
                match own.map(|t| (self.e.eval(t).distance(&p), t)) {
                    Some(o) if o.0 < read.0 => o,
                    _ => read,
                }
            }
        }
    }
}

// --------------------------------------------------------- closed forms

/// A line form's origin, unit direction and length (its parameter times the
/// length is mm along it).
fn line_parts(e: &EdgeCurve) -> Option<(Point3, Vector3, f64)> {
    match e.form {
        Form::Line { o, d } => {
            let len = d.magnitude();
            Some((o, d * (1.0 / len), len))
        }
        _ => None,
    }
}

fn in_range(t: f64, range: (f64, f64), pt: f64) -> Option<f64> {
    (t >= range.0 - pt && t <= range.1 + pt).then(|| t.clamp(range.0, range.1))
}

/// Two lines: their crossing, or the stretch they share where they run
/// together.
fn line_line(
    e1: &EdgeCurve,
    r1: (f64, f64),
    e2: &EdgeCurve,
    r2: (f64, f64),
    out: &mut CurveCurveMeet,
) -> Option<Vec<Point3>> {
    let (oa, ua, la) = line_parts(e1)?;
    let (ob, ub, lb) = line_parts(e2)?;
    let w = oa - ob;
    let c = ua.dot(&ub);
    // The sine from the cross product: 1 − c² loses it to rounding below
    // about 1e-8.
    let sine = ua.cross(&ub).magnitude();
    let den = sine * sine;
    if sine <= tol::ANGULAR {
        // Parallel: apart, or one line, sharing the overlap of their ranges.
        let off = w - ub * w.dot(&ub);
        if off.magnitude() > tol::LINEAR {
            return Some(Vec::new());
        }
        // `b`'s ends in `a`'s parameter.
        let to_a = |tb: f64| (ob + ub * (tb * lb) - oa).dot(&ua) / la;
        let (x, y) = (to_a(r2.0), to_a(r2.1));
        let (lo, hi) = (x.min(y).max(r1.0), x.max(y).min(r1.1));
        let to_b = |ta: f64| (oa + ua * (ta * la) - ob).dot(&ub) / lb;
        if (hi - lo) * la > tol::LINEAR {
            out.overlaps.push(CurveOverlap {
                t1: (lo, hi),
                t2: (to_b(lo), to_b(hi)),
            });
            return Some(Vec::new());
        }
        if hi >= lo - tol::LINEAR / la {
            // End to end: one point.
            return Some(vec![e1.eval(0.5 * (lo + hi))]);
        }
        return Some(Vec::new());
    }
    let (d, ee) = (ua.dot(&w), ub.dot(&w));
    let s = (c * ee - d) / den;
    let t = (ee - c * d) / den;
    let (p, q) = (oa + ua * s, ob + ub * t);
    if p.distance(&q) <= tol::LINEAR
        && in_range(s / la, r1, tol::LINEAR / la).is_some()
        && in_range(t / lb, r2, tol::LINEAR / lb).is_some()
    {
        Some(vec![p + (q - p) * 0.5])
    } else {
        Some(Vec::new())
    }
}

/// Whether two curves of one plane that stand `gap` apart at their nearest,
/// or reach `gap` past each other, touch there: exactly, as their surfaces are
/// asked (a plane and a cylinder that reach a hair past each other meet in two
/// lines). A line 5e-8 mm inside a circle of 5 mm crosses it at two points
/// 1.4e-3 mm apart; read as one touch between them, the faces on the line and
/// on the circle were cut at different points, and the result did not close.
fn grazes(gap: f64, at: Point3) -> bool {
    let exact = super::swept::EXACT;
    tol::within(gap.abs(), exact, at)
}

/// A line against a circle or ellipse in the conic's affine coordinates,
/// where the conic is the unit circle and the line is still a line;
/// `from_conic` is a point's distance from the conic.
fn line_conic(
    line: &EdgeCurve,
    rl: (f64, f64),
    g: &Trig,
    from_conic: &dyn Fn(Point3) -> f64,
) -> Vec<Point3> {
    let Some((o, u, len)) = line_parts(line) else {
        return Vec::new();
    };
    let Some(n) = g.normal() else {
        return Vec::new();
    };
    let on_conic = |p: Point3| from_conic(p) <= tol::LINEAR;
    let in_plane = u.dot(&n).abs() <= tol::ANGULAR && (o - g.c).dot(&n).abs() <= tol::LINEAR;
    if !in_plane {
        let Ok(plane) = AnalyticSurface::plane(g.c, n) else {
            return Vec::new();
        };
        return match csi::curve_surface(line.src, rl, &plane) {
            Ok(CurveSurfaceMeet::Meets { hits, .. }) => hits
                .into_iter()
                .map(|h| h.point)
                .filter(|&p| on_conic(p))
                .collect(),
            _ => Vec::new(),
        };
    }
    // q − c = α u + β v, by the Gram matrix of u and v.
    let (uu, uv, vv) = (g.u.dot(&g.u), g.u.dot(&g.v), g.v.dot(&g.v));
    let det = uu * vv - uv * uv;
    if det.abs() <= 1e-300 {
        return Vec::new();
    }
    let coords = |x: Vector3| {
        let (a, b) = (x.dot(&g.u), x.dot(&g.v));
        ((a * vv - b * uv) / det, (b * uu - a * uv) / det)
    };
    let (ox, oy) = coords(o - g.c);
    let (dx, dy) = coords(u);
    let a = dx * dx + dy * dy;
    if a <= 1e-300 {
        return Vec::new();
    }
    let t_near = -(ox * dx + oy * dy) / a;
    let disc = 1.0 - ((ox + dx * t_near).powi(2) + (oy + dy * t_near).powi(2));
    let near = o + u * t_near;
    let ts = if grazes(from_conic(near), near) {
        vec![t_near]
    } else if disc > 0.0 {
        let h = (disc / a).sqrt();
        vec![t_near - h, t_near + h]
    } else {
        Vec::new()
    };
    ts.into_iter()
        .filter_map(|m| in_range(m / len, rl, tol::LINEAR / len))
        .map(|t| line.eval(t))
        .filter(|&p| on_conic(p))
        .collect()
}

/// Two circles in one plane.
fn circle_circle(a: &Trig, ra: f64, b: &Trig, rb: f64, n: Vector3) -> Option<Vec<Point3>> {
    let (eu, ev) = (a.u * (1.0 / ra), a.v * (1.0 / ra));
    let w = b.c - a.c;
    let (lx, ly) = (w.dot(&eu), w.dot(&ev));
    let d = lx.hypot(ly);
    if d <= tol::LINEAR {
        // Concentric: apart, or one circle (left to the sampled search,
        // which reports the stretches they share).
        return if (ra - rb).abs() <= tol::LINEAR {
            None
        } else {
            Some(Vec::new())
        };
    }
    let ex = (eu * lx + ev * ly) * (1.0 / d);
    let ey = n.cross(&ex);
    let x = (d * d + ra * ra - rb * rb) / (2.0 * d);
    let near = a.c + ex * x.clamp(-ra, ra);
    // How far the circles stand clear of each other, side by side or one in
    // the other; negative where they reach past each other.
    let (beside, inside) = (d - (ra + rb), (ra - rb).abs() - d);
    Some(if grazes(beside, near) || grazes(inside, near) {
        vec![near]
    } else if beside > 0.0 || inside > 0.0 {
        Vec::new()
    } else {
        let y = (ra * ra - x * x).max(0.0).sqrt();
        vec![a.c + ex * x + ey * y, a.c + ex * x - ey * y]
    })
}

// --------------------------------------------------------------- sampled

/// Two curves that are each exactly a rational spline, searched as such: no
/// meeting is passed over between samples. `None` for other kinds, and where
/// the curves are too entangled for that search.
fn as_splines(
    e1: &EdgeCurve,
    r1: (f64, f64),
    e2: &EdgeCurve,
    r2: (f64, f64),
    out: &mut CurveCurveMeet,
) -> Option<Vec<Spot>> {
    if !(curve_meet::is_exactly_a_spline(e1.src) && curve_meet::is_exactly_a_spline(e2.src)) {
        return None;
    }
    let near = Tolerance::from_distance(tol::LINEAR);
    let found = curve_meet::between(e1.src, r1, e2.src, r2, near).ok()?;
    let mut points = Vec::new();
    for m in found {
        if curve_meet::is_spot(&m) {
            let (p, q) = (e1.eval(m.at.0), e2.eval(m.at.1));
            points.push(Spot {
                p: p + (q - p) * 0.5,
                t1: Some(m.at.0),
                t2: Some(m.at.1),
            });
        } else {
            out.overlaps.push(CurveOverlap { t1: m.a, t2: m.b });
        }
    }
    Some(points)
}

/// The distance to `c2` sampled along `c1`, each local least settled by
/// golden-section search; runs of readings within the tolerance are the
/// stretches the curves share, whose ends are found by halving.
fn sampled_curve_curve(
    e1: &EdgeCurve,
    r1: (f64, f64),
    e2: &EdgeCurve,
    index: &Near,
    out: &mut CurveCurveMeet,
) -> Result<Vec<Point3>> {
    const N: usize = 16;
    let mut cuts = vec![r1.0];
    cuts.extend(e1.breakpoints(r1.0, r1.1));
    cuts.push(r1.1);
    let spans = cuts.len() - 1;
    if spans.saturating_mul(N) > csi::MAX_SAMPLES {
        return Err(CsiError::Budget {
            what: "distance samples",
            limit: csi::MAX_SAMPLES,
        });
    }
    let mut ts: Vec<f64> = Vec::with_capacity(N * spans + 1);
    for w in cuts.windows(2) {
        ts.extend((0..N).map(|i| w[0] + (w[1] - w[0]) * i as f64 / N as f64));
    }
    ts.push(r1.1);
    let n = ts.len();
    let ds: Vec<f64> = ts.iter().map(|&t| index.distance(e1.eval(t)).0).collect();
    let mut points: Vec<Point3> = Vec::new();
    for k in 0..n {
        let (t, d) = (ts[k], ds[k]);
        let lo = if k > 0 {
            (ts[k - 1], ds[k - 1])
        } else {
            (t, d)
        };
        let hi = if k + 1 < n {
            (ts[k + 1], ds[k + 1])
        } else {
            (t, d)
        };
        if d > lo.1 || d > hi.1 {
            continue;
        }
        // Inside a stretch where the curves run together.
        if (k > 0 && lo.1 <= tol::LINEAR) || (k + 1 < n && hi.1 <= tol::LINEAR) {
            continue;
        }
        let tm = minimise(&mut |x: f64| index.distance(e1.eval(x)).0, lo.0, hi.0);
        let p = e1.eval(tm);
        let (dd, s) = index.distance(p);
        if dd <= tol::LINEAR {
            let q = p + (e2.eval(s) - p) * 0.5;
            if !points.iter().any(|o| o.distance(&q) <= tol::LINEAR) {
                points.push(q);
            }
        }
    }
    // Runs of two or more readings within the tolerance: shared stretches.
    let mut k = 0;
    while k < n {
        if ds[k] > tol::LINEAR {
            k += 1;
            continue;
        }
        let start = k;
        while k + 1 < n && ds[k + 1] <= tol::LINEAR {
            k += 1;
        }
        if k > start {
            let mut gap = |t: f64| index.distance(e1.eval(t)).0 - tol::LINEAR;
            let a = if start > 0 {
                bisect(&mut gap, ts[start - 1], ts[start])
            } else {
                ts[start]
            };
            let b = if k + 1 < n {
                bisect(&mut gap, ts[k], ts[k + 1])
            } else {
                ts[k]
            };
            let (sa, sb) = (index.distance(e1.eval(a)).1, index.distance(e1.eval(b)).1);
            out.overlaps.push(CurveOverlap {
                t1: (a, b),
                t2: (sa, sb),
            });
        }
        k += 1;
    }
    Ok(points)
}

/// A place found for a meeting, with the parameters the search found it at:
/// `None` where it is still to be looked up. A look-up reads samples, and
/// where a curve runs close beside itself may settle on the wrong pass.
struct Spot {
    p: Point3,
    t1: Option<f64>,
    t2: Option<f64>,
}

impl From<Point3> for Spot {
    fn from(p: Point3) -> Spot {
        Spot {
            p,
            t1: None,
            t2: None,
        }
    }
}

/// The meeting points through the plane of a conic: a curve meets a conic
/// only where it crosses the conic's plane. `None` where the curve lies in
/// that plane, and with `proved` where only samples could tell. Each comes
/// with its parameter on `e`.
fn through_plane(
    e: &EdgeCurve,
    range: (f64, f64),
    g: &Trig,
    on_other: &dyn Fn(Point3) -> bool,
    proved: bool,
) -> Result<Option<Vec<(Point3, f64)>>> {
    let Some(n) = g.normal() else {
        return Ok(None);
    };
    let plane =
        AnalyticSurface::plane(g.c, n).map_err(|_| CsiError::DegenerateCurve("conic plane"))?;
    let meet = if proved {
        match csi::proved_curve_surface(e.src, range, &plane)? {
            Some(meet) => meet,
            None => return Ok(None),
        }
    } else {
        csi::curve_surface(e.src, range, &plane)?
    };
    Ok(match meet {
        CurveSurfaceMeet::InSurface => None,
        CurveSurfaceMeet::Meets { hits, along } => {
            if !along.is_empty() {
                None
            } else {
                Some(
                    hits.into_iter()
                        .filter(|h| on_other(h.point))
                        .map(|h| (h.point, h.t))
                        .collect(),
                )
            }
        }
    })
}

/// The points where two curves meet, transversally or touching, and the
/// stretches they share.
pub fn curve_curve(
    c1: &dyn Curve,
    r1: (f64, f64),
    c2: &dyn Curve,
    r2: (f64, f64),
) -> Result<CurveCurveMeet> {
    Ok(meetings(c1, r1, c2, r2, false)?.unwrap_or_default())
}

/// [`curve_curve`] with no sample deciding what is found: `None` where only
/// the sampled search can answer, and where the curves share a stretch and
/// part midway along both.
pub(crate) fn proved_curve_curve(
    c1: &dyn Curve,
    r1: (f64, f64),
    c2: &dyn Curve,
    r2: (f64, f64),
) -> Result<Option<CurveCurveMeet>> {
    meetings(c1, r1, c2, r2, true)
}

/// The meetings of a thread's edge with another about the same axis, or with
/// a line in a plane with it: in closed form, `None` for any other pair.
fn threads(
    (e1, r1): (&EdgeCurve, (f64, f64)),
    (e2, r2): (&EdgeCurve, (f64, f64)),
    out: &mut CurveCurveMeet,
) -> Option<Vec<Spot>> {
    match (&e1.form, &e2.form) {
        (Form::Spiral(a), Form::Spiral(b)) => {
            let (hits, runs) = screw::spiral_spiral((a, r1), (b, r2))?;
            out.overlaps
                .extend(runs.into_iter().map(|(t1, t2)| CurveOverlap { t1, t2 }));
            Some(
                hits.into_iter()
                    .map(|(t, u)| Spot {
                        p: a.at(t) + (b.at(u) - a.at(t)) * 0.5,
                        t1: Some(t.clamp(r1.0, r1.1)),
                        t2: Some(u.clamp(r2.0, r2.1)),
                    })
                    .collect(),
            )
        }
        (Form::Spiral(s), Form::Line { o, d }) => {
            let line = Near::new(e2, r2);
            Some(
                screw::spiral_line(s, r1, (*o, *d))?
                    .into_iter()
                    .filter(|&t| t >= r1.0 - tol::ANGULAR && t <= r1.1 + tol::ANGULAR)
                    .map(|t| t.clamp(r1.0, r1.1))
                    .filter(|&t| line.distance(s.at(t)).0 <= tol::LINEAR)
                    .map(|t| Spot {
                        t1: Some(t),
                        ..Spot::from(s.at(t))
                    })
                    .collect(),
            )
        }
        (Form::Line { .. }, Form::Spiral(_)) => {
            let found = threads((e2, r2), (e1, r1), out)?;
            Some(
                found
                    .into_iter()
                    .map(|s| Spot {
                        t1: s.t2,
                        t2: s.t1,
                        ..s
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// The meetings; with `proved`, `None` in place of a sampled search.
fn meetings(
    c1: &dyn Curve,
    r1: (f64, f64),
    c2: &dyn Curve,
    r2: (f64, f64),
    proved: bool,
) -> Result<Option<CurveCurveMeet>> {
    let (r1, r2) = (checked(c1, r1)?, checked(c2, r2)?);
    let (e1, e2) = (EdgeCurve::read(c1)?, EdgeCurve::read(c2)?);
    let (i1, i2) = (Near::new(&e1, r1), Near::new(&e2, r2));
    let on1 = |p: Point3| i1.distance(p).0 <= tol::LINEAR;
    let on2 = |p: Point3| i2.distance(p).0 <= tol::LINEAR;
    let mut out = CurveCurveMeet::default();
    let looked_up = |v: Vec<Point3>| v.into_iter().map(Spot::from).collect::<Vec<Spot>>();
    let of_a_thread = threads((&e1, r1), (&e2, r2), &mut out);
    let points: Vec<Spot> = match (&e1.form, &e2.form) {
        _ if of_a_thread.is_some() => of_a_thread.unwrap_or_default(),
        (Form::Line { .. }, Form::Line { .. }) => {
            looked_up(line_line(&e1, r1, &e2, r2, &mut out).unwrap_or_default())
        }
        (Form::Line { .. }, Form::Trig(g)) => {
            looked_up(line_conic(&e1, r1, g, &|p| i2.distance(p).0))
        }
        (Form::Trig(g), Form::Line { .. }) => {
            looked_up(line_conic(&e2, r2, g, &|p| i1.distance(p).0))
        }
        _ => {
            let circles = match (&e1.form, &e2.form) {
                (Form::Trig(a), Form::Trig(b)) => {
                    match (a.circle_radius(), b.circle_radius(), a.normal(), b.normal()) {
                        (Some(ra), Some(rb), Some(na), Some(nb))
                            if na.cross(&nb).magnitude() <= tol::ANGULAR
                                && (b.c - a.c).dot(&na).abs() <= tol::LINEAR =>
                        {
                            circle_circle(a, ra, b, rb, na)
                                .map(|pts| pts.into_iter().filter(|&p| on1(p) && on2(p)).collect())
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let planar = match (circles, &e2.form, &e1.form) {
                (Some(p), _, _) => Some(looked_up(p)),
                (None, Form::Trig(g), _) => through_plane(&e1, r1, g, &on2, proved)?.map(|found| {
                    let at = |(p, t)| Spot {
                        t1: Some(t),
                        ..Spot::from(p)
                    };
                    found.into_iter().map(at).collect()
                }),
                _ => None,
            };
            let planar = match (planar, &e1.form) {
                (Some(p), _) => Some(p),
                (None, Form::Trig(g)) => through_plane(&e2, r2, g, &on1, proved)?.map(|found| {
                    let at = |(p, t)| Spot {
                        t2: Some(t),
                        ..Spot::from(p)
                    };
                    found.into_iter().map(at).collect()
                }),
                _ => None,
            };
            match planar {
                Some(p) => p,
                None => match as_splines(&e1, r1, &e2, r2, &mut out) {
                    Some(p) => p,
                    None if proved => return Ok(None),
                    None => {
                        // Sample along the curve with the more pieces.
                        let more1 =
                            e1.breakpoints(r1.0, r1.1).len() >= e2.breakpoints(r2.0, r2.1).len();
                        if more1 {
                            looked_up(sampled_curve_curve(&e1, r1, &e2, &i2, &mut out)?)
                        } else {
                            let mut swapped = CurveCurveMeet::default();
                            let pts = sampled_curve_curve(&e2, r2, &e1, &i1, &mut swapped)?;
                            out.overlaps.extend(
                                swapped
                                    .overlaps
                                    .into_iter()
                                    .map(|o| CurveOverlap { t1: o.t2, t2: o.t1 }),
                            );
                            looked_up(pts)
                        }
                    }
                },
            }
        }
    };
    for Spot { p, t1, t2 } in points {
        if out.hits.iter().any(|h| h.point.distance(&p) <= tol::LINEAR) {
            continue;
        }
        let (d1, t1) = t1.map_or_else(|| i1.distance(p), |t| (e1.eval(t).distance(&p), t));
        let (d2, t2) = t2.map_or_else(|| i2.distance(p), |t| (e2.eval(t).distance(&p), t));
        if d1 > tol::LINEAR || d2 > tol::LINEAR {
            if proved {
                return Ok(None);
            }
            continue;
        }
        if out.overlaps.iter().any(|o| {
            let (a, b) = (o.t1.0.min(o.t1.1), o.t1.0.max(o.t1.1));
            t1 >= a && t1 <= b
        }) {
            continue;
        }
        let (da, db) = (e1.d1(t1), e2.d1(t2));
        let sine = match (unit(da), unit(db)) {
            (Some(a), Some(b)) => a.cross(&b).magnitude(),
            _ => 0.0,
        };
        out.hits.push(CurveCurveHit {
            point: p,
            t1,
            t2,
            kind: if sine > tol::TANGENT {
                HitKind::Crossing
            } else {
                HitKind::Touch
            },
        });
    }
    out.hits.sort_by(|a, b| a.t1.total_cmp(&b.t1));
    if e1.failed() || e2.failed() {
        return Err(CsiError::Numerical("a curve could not be evaluated"));
    }
    // A shared stretch that ends inside both curves has no vertex there yet,
    // and where two smooth curves part is known only to the width they part
    // within: not a proved place.
    let inside = |e: &EdgeCurve, r: (f64, f64), t: f64| {
        let p = e.eval(t);
        p.distance(&e.eval(r.0)) > tol::LINEAR && p.distance(&e.eval(r.1)) > tol::LINEAR
    };
    let parts = |o: &CurveOverlap| {
        [(o.t1.0, o.t2.0), (o.t1.1, o.t2.1)]
            .iter()
            .any(|&(a, b)| inside(&e1, r1, a) && inside(&e2, r2, b))
    };
    if proved && out.overlaps.iter().any(parts) {
        return Ok(None);
    }
    Ok(Some(out))
}

/// Where `c1` crosses `c2` while the two run within [`GRAZE_GAP`] of each
/// other: a local least of the gap over 64 samples, settled by golden-section
/// search, where the offset from one to the other turns round. Two splines a
/// hair apart cross at angles of 1e-7 rad, where a general step loses them; a
/// touch without a crossing is left alone.
pub fn grazing(
    c1: &dyn Curve,
    r1: (f64, f64),
    c2: &dyn Curve,
    r2: (f64, f64),
) -> Result<Vec<CurveCurveHit>> {
    const SAMPLES: usize = 64;
    let (r1, r2) = (checked(c1, r1)?, checked(c2, r2)?);
    let (e1, e2) = (EdgeCurve::read(c1)?, EdgeCurve::read(c2)?);
    let index = CurveIndex::new(&e2, r2);
    let gap = |t: f64| index.distance(e1.eval(t)).0;
    let ts: Vec<f64> = (0..=SAMPLES)
        .map(|k| r1.0 + (r1.1 - r1.0) * k as f64 / SAMPLES as f64)
        .collect();
    let ds: Vec<f64> = ts.iter().map(|&t| gap(t)).collect();
    let mut out: Vec<CurveCurveHit> = Vec::new();
    for k in 1..SAMPLES {
        // Both sides apart by more than rounding, so the offset's turn is a
        // crossing: curves that coincide have offsets that are rounding alone.
        let (lo, hi) = (ds[k - 1].min(ds[k + 1]), ds[k - 1].max(ds[k + 1]));
        if ds[k] > ds[k - 1] || ds[k] > ds[k + 1] || hi > GRAZE_GAP || lo <= 1e-3 * tol::LINEAR {
            continue;
        }
        let (mut a, mut b) = (ts[k - 1], ts[k + 1]);
        let g = 0.5 * (5f64.sqrt() - 1.0);
        for _ in 0..100 {
            let (x1, x2) = (b - g * (b - a), a + g * (b - a));
            if gap(x1) <= gap(x2) {
                b = x2;
            } else {
                a = x1;
            }
        }
        let t = 0.5 * (a + b);
        let offset = |s: f64| {
            let p = e1.eval(s);
            e2.eval(index.distance(p).1) - p
        };
        let crosses = offset(ts[k - 1]).dot(&offset(ts[k + 1])) < 0.0;
        if gap(t) <= 0.5 * tol::LINEAR && crosses {
            let p = e1.eval(t);
            let t2 = index.distance(p).1;
            out.push(CurveCurveHit {
                point: p,
                t1: t,
                t2,
                kind: HitKind::Crossing,
            });
        }
    }
    if e1.failed() || e2.failed() {
        return Err(CsiError::Numerical("a curve could not be evaluated"));
    }
    Ok(out)
}

/// Solves the 2×2 system `[a b; c d] x = [r0 r1]`; `None` where it is
/// singular.
pub(crate) fn solve2(a: f64, b: f64, c: f64, d: f64, r0: f64, r1: f64) -> Option<(f64, f64)> {
    let det = a * d - b * c;
    let scale = (a.abs() + b.abs()) * (c.abs() + d.abs());
    if det.abs() <= 1e-300 || det.abs() <= 1e-14 * scale {
        return None;
    }
    Some(((r0 * d - b * r1) / det, (a * r1 - c * r0) / det))
}

/// Where curve `c` crosses surface `surf` near parameter `s0`, by Newton steps
/// along it; `None` where it does not cross there steeply enough to converge.
fn onto_surface(e: &EdgeCurve, rc: (f64, f64), s0: f64, surf: &AnalyticSurface) -> Option<f64> {
    let mut s = s0;
    for _ in 0..30 {
        let (p, dp) = (e.eval(s), e.d1(s));
        let n = surf.normal_near(p)?;
        let slope = n.dot(&dp);
        if slope.abs() <= tol::TANGENT * dp.magnitude() {
            return None;
        }
        let next = (s - signed_distance(surf, p) / slope).clamp(rc.0, rc.1);
        let still = (next - s).abs() <= 1e-15 * (1.0 + s.abs());
        s = next;
        if still {
            break;
        }
    }
    (signed_distance(surf, e.eval(s)).abs() <= 1e-3 * tol::LINEAR).then_some(s)
}

/// Where curve `c` crosses curve `e` near `e`'s point at `t` near `p`, by
/// Gauss–Newton steps on both parameters from there: the point between them,
/// `e`'s parameter, and the sine of the angle they cross at, where they pass
/// within the tolerance of each other; the point is moved along `c` onto
/// `through` where `c` crosses it there. `None` where the curves run
/// together.
pub fn curve_curve_near(
    c: &dyn Curve,
    rc: (f64, f64),
    e: &dyn Curve,
    re: (f64, f64),
    p: Point3,
    t: f64,
    through: Option<&AnalyticSurface>,
) -> Result<Option<(Point3, f64, f64)>> {
    let (rc, re) = (checked(c, rc)?, checked(e, re)?);
    let (ec, ee) = (EdgeCurve::read(c)?, EdgeCurve::read(e)?);
    let ic = CurveIndex::new(&ec, rc);
    let ie = CurveIndex::new(&ee, re);
    let (mut s, mut t) = (ic.distance(p).1, t.clamp(re.0, re.1));
    let mut solved = true;
    for _ in 0..40 {
        let (a, da) = (ec.eval(s), ec.d1(s));
        let (b, db) = (ee.eval(t), ee.d1(t));
        let r = a - b;
        let (aa, ab, bb) = (da.dot(&da), -da.dot(&db), db.dot(&db));
        let Some((ds, dt)) = solve2(aa, ab, ab, bb, -da.dot(&r), db.dot(&r)) else {
            solved = false;
            break;
        };
        let (ns, nt) = ((s + ds).clamp(rc.0, rc.1), (t + dt).clamp(re.0, re.1));
        let still =
            (ns - s).abs() <= 1e-15 * (1.0 + s.abs()) && (nt - t).abs() <= 1e-15 * (1.0 + t.abs());
        (s, t) = (ns, nt);
        if still {
            break;
        }
    }
    if ec.failed() || ee.failed() {
        return Err(CsiError::Numerical("a curve could not be evaluated"));
    }
    if !solved {
        return Ok(None);
    }
    let (a, b) = (ec.eval(s), ee.eval(t));
    // Nearly parallel curves meet along a stretch, not at a point.
    let sine = match (unit(ec.d1(s)), unit(ee.d1(t))) {
        (Some(x), Some(y)) => x.cross(&y).magnitude(),
        _ => 0.0,
    };
    if a.distance(&b) > tol::LINEAR || sine <= tol::TANGENT {
        return Ok(None);
    }
    // Moved along `c` onto `through` as well, the point lies on every surface
    // of the meeting.
    let on = through.and_then(|surf| {
        let s = onto_surface(&ec, rc, s, surf)?;
        let q = ec.eval(s);
        let (d, tq) = ie.distance(q);
        (d <= tol::LINEAR).then_some((q, tq))
    });
    Ok(Some(match on {
        Some((q, tq)) => (q, tq, sine),
        None => (a + (b - a) * 0.5, t, sine),
    }))
}

/// The point near `p` on all three surfaces, by Newton steps on their tangent
/// planes; `None` where two of them run together there, so the point is not
/// fixed by them.
pub fn on_three(surfs: [&AnalyticSurface; 3], p: Point3) -> Option<Point3> {
    let planes = |p: Point3| -> Option<[(Vector3, f64); 3]> {
        let mut out = [(Vector3::ZERO, 0.0); 3];
        for (slot, s) in out.iter_mut().zip(surfs) {
            let n = s.normal_near(p)?;
            // The signed distance along the normal that points away from the
            // foot, so that a step of −d·n lands on the surface.
            let f = foot(s, p);
            *slot = (n, (p - f).dot(&n));
        }
        Some(out)
    };
    let mut p = p;
    for _ in 0..30 {
        let [(n0, d0), (n1, d1), (n2, d2)] = planes(p)?;
        let det = n0.dot(&n1.cross(&n2));
        if det.abs() <= tol::TANGENT {
            return None;
        }
        let step = (n1.cross(&n2) * -d0 + n2.cross(&n0) * -d1 + n0.cross(&n1) * -d2) * (1.0 / det);
        p = p + step;
        if !p.is_finite() {
            return None;
        }
        if step.magnitude() <= 1e-15 * (1.0 + p.magnitude()) {
            break;
        }
    }
    planes(p)?
        .iter()
        .all(|&(_, d)| d.abs() <= 1e-3 * tol::LINEAR)
        .then_some(p)
}

#[cfg(test)]
#[path = "cci_tests.rs"]
mod cci_tests;
