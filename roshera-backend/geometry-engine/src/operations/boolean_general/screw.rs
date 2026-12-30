//! How the surfaces and edges of a thread meet what shares their axis, and
//! where any curve meets a helicoid.
//!
//! **One axis.** A spiral ([`Spiral`]) seen from a frame about its own axis
//! has an angle, a distance from the axis and a height that all run linearly
//! in its parameter ([`Seen`]). So on a cylinder, a cone or a helicoid about
//! that axis its image in the parameter plane is a straight line
//! ([`image`]), and where it meets such a surface, a plane square to the axis
//! or another such spiral is the root of a linear equation.
//!
//! **A helicoid's sheets.** A point `ρ` from the axis, at the angle `θ` and
//! the height `h`, is `G = (h − slope·ρ − rise·θ) / (2π·rise)` turns above
//! the helicoid's sheet through `θ`: the point is on the helicoid where `G` is
//! a whole number. Followed along a curve, with `θ` running on from turn to
//! turn, `G` is smooth, and between two of its stationary points the curve
//! meets each sheet once at most. On a straight line the stationary points are
//! the roots of a quadratic ([`line`]), so every meeting is found; along any
//! other curve they are searched for between samples, and the answer says it
//! is not proved.

// Reason: knots and samples are indexed by positions bounded by their own
// lengths.
#![allow(clippy::indexing_slicing)]

use std::f64::consts::{PI, TAU};

use super::csi::{signed_distance, MAX_SAMPLES, TOUCH};
use super::edge_curve::{EdgeCurve, Form};
use super::error::CsiError;
use super::numeric::bisect;
use super::ssi::parallel;
use super::surface::{helicoid_form, AnalyticSurface, Frame};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::spiral::Spiral;

/// A frame about the same axis as another, seen from it: a point at the angle
/// `a` and the height `h` of the one is at `turn + sense·a` and
/// `lift + sense·h` of the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shared {
    /// −1 where the two axes run opposite ways.
    pub sense: f64,
    pub turn: f64,
    pub lift: f64,
}

/// The frame at `o` with the axis `z` and the direction `x`, seen from `on`;
/// `None` where the two axes are not one line.
pub(crate) fn shared(o: Point3, x: Vector3, z: Vector3, on: &Frame) -> Option<Shared> {
    let w = o - on.origin;
    let lift = w.dot(&on.z);
    if !parallel(z, on.z) || (w - on.z * lift).magnitude() > tol::LINEAR {
        return None;
    }
    Some(Shared {
        sense: z.dot(&on.z).signum(),
        turn: x.dot(&on.y).atan2(x.dot(&on.x)),
        lift,
    })
}

/// [`shared`] for two surfaces' frames.
pub(crate) fn shared_frames(a: &Frame, on: &Frame) -> Option<Shared> {
    shared(a.origin, a.x, a.z, on)
}

/// A spiral seen from a frame about its axis: at the parameter `t` its angle is
/// `turn + sense·t`, its distance from the axis `r.0 + r.1·t` and its height
/// `h.0 + h.1·t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seen {
    pub sense: f64,
    pub turn: f64,
    pub r: (f64, f64),
    pub h: (f64, f64),
}

impl Seen {
    pub(crate) fn of(s: &Spiral, on: &Frame) -> Option<Seen> {
        let by = shared(s.origin, s.x, s.z, on)?;
        Some(Seen {
            sense: by.sense,
            turn: by.turn,
            r: (s.r0, s.r1),
            h: (by.lift + by.sense * s.z0, by.sense * s.z1),
        })
    }
}

fn at((a, b): (f64, f64), t: f64) -> f64 {
    a + b * t
}

/// The distance from `s` of the spiral's point at `t`, signed and linear in
/// `t`, as `(at 0, for each radian)`; `None` where it is not linear. For a
/// cone it is the distance from the line its nappe runs along, so read only
/// where the spiral is on the nappe's side of the apex.
fn linear_gap(spiral: &Spiral, s: &AnalyticSurface) -> Option<(f64, f64)> {
    let seen = Seen::of(spiral, s.frame())?;
    match *s {
        AnalyticSurface::Plane { .. } => Some(seen.h),
        AnalyticSurface::Cylinder { radius, .. } => Some((seen.r.0 - radius, seen.r.1)),
        AnalyticSurface::Cone { half_angle, .. } => {
            let (sa, ca) = half_angle.sin_cos();
            Some((seen.r.0 * ca - seen.h.0 * sa, seen.r.1 * ca - seen.h.1 * sa))
        }
        _ => None,
    }
}

/// What a route found: parameters, each with whether it is known to be a
/// touch, and whether the whole range lies in the surface.
#[derive(Clone, Debug, Default)]
pub(crate) struct Found {
    pub ts: Vec<(f64, bool)>,
    pub whole: bool,
    pub proved: bool,
}

impl Found {
    fn none() -> Found {
        Found {
            proved: true,
            ..Found::default()
        }
    }

    fn whole() -> Found {
        Found {
            whole: true,
            proved: true,
            ..Found::default()
        }
    }
}

/// Where the spiral meets a surface it stands to in closed form: a plane
/// square to its axis or holding it, a cylinder, a cone or a helicoid about
/// it. `None` for any other.
pub(crate) fn spiral_surface(
    spiral: &Spiral,
    range: (f64, f64),
    s: &AnalyticSurface,
) -> Result<Option<Found>, CsiError> {
    if let AnalyticSurface::Helicoid { frame, slope, rise } = *s {
        let Some(seen) = Seen::of(spiral, &frame) else {
            return Ok(None);
        };
        let turns = |t: f64| {
            (at(seen.h, t) - slope * at(seen.r, t) - rise * (seen.turn + seen.sense * t))
                / (TAU * rise)
        };
        let point = |t: f64| spiral.at(t);
        let knots = [(range.0, true), (range.1, true)];
        let mut found = Found::none();
        found.whole = lies_in(&point, range, s, &turns);
        if !found.whole {
            sheets(&turns, &point, s, &knots, &mut found.ts)?;
        }
        return Ok(Some(found));
    }
    if let AnalyticSurface::Plane { frame } = s {
        // A plane that holds the axis is met at one angle and half a turn on.
        let w = spiral.origin - frame.origin;
        if spiral.z.dot(&frame.z).abs() <= tol::ANGULAR && w.dot(&frame.z).abs() <= tol::LINEAR {
            let (c, sn) = (spiral.x.dot(&frame.z), spiral.y().dot(&frame.z));
            let first = (-c).atan2(sn);
            return Ok(Some(Found {
                ts: angles(first, PI, range).map(|t| (t, false)).collect(),
                ..Found::none()
            }));
        }
    }
    let Some(gap) = linear_gap(spiral, s) else {
        return Ok(None);
    };
    if at(gap, range.0).abs() <= tol::LINEAR && at(gap, range.1).abs() <= tol::LINEAR {
        // On a cone, on the nappe's own side of the apex.
        if signed_distance(s, spiral.at(range.0)).abs() <= 2.0 * tol::LINEAR {
            return Ok(Some(Found::whole()));
        }
        return Ok(Some(Found::none()));
    }
    let root = -gap.0 / gap.1;
    let t = root.clamp(range.0, range.1);
    let on = root.is_finite() && signed_distance(s, spiral.at(t)).abs() <= tol::LINEAR;
    Ok(Some(Found {
        ts: if on { vec![(t, false)] } else { Vec::new() },
        ..Found::none()
    }))
}

/// `first` and every `step` on from it within `range`, and one past each end:
/// the reader holds them to the range with its own tolerance.
fn angles(first: f64, step: f64, range: (f64, f64)) -> impl Iterator<Item = f64> {
    let from = ((range.0 - first) / step).floor();
    let n = ((range.1 - first) / step).ceil() - from;
    (0..=n.max(0.0) as usize).map(move |k| first + step * (from + k as f64))
}

/// Whether the curve lies in the surface all along `range`: at five readings,
/// and on one sheet.
fn lies_in(
    point: &dyn Fn(f64) -> Point3,
    range: (f64, f64),
    s: &AnalyticSurface,
    turns: &dyn Fn(f64) -> f64,
) -> bool {
    (turns(range.1) - turns(range.0)).abs() < 0.25
        && (0..=4).all(|k| {
            let t = range.0 + (range.1 - range.0) * k as f64 / 4.0;
            signed_distance(s, point(t)).abs() <= tol::LINEAR
        })
}

/// The meetings with the helicoid `s` of the curve `point`, `turns` its `G`
/// ([module](self)), over the stretches between `knots`, on each of which `G`
/// runs one way. A knot within [`TOUCH`] of the surface is a meeting there; one
/// within the tolerance of a sheet that is crossed on neither side of it is a
/// touch. A knot marked `false` is only a cut, and is not read.
fn sheets(
    turns: &dyn Fn(f64) -> f64,
    point: &dyn Fn(f64) -> Point3,
    s: &AnalyticSurface,
    knots: &[(f64, bool)],
    out: &mut Vec<(f64, bool)>,
) -> Result<(), CsiError> {
    let read: Vec<(f64, f64, f64)> = knots
        .iter()
        .map(|&(t, own)| {
            let gap = if own {
                signed_distance(s, point(t)).abs()
            } else {
                f64::INFINITY
            };
            (t, turns(t), gap)
        })
        .collect();
    let mut near: Vec<(usize, i64)> = read
        .iter()
        .enumerate()
        .filter(|(_, r)| r.2 <= tol::LINEAR)
        .map(|(i, r)| (i, r.1.round() as i64))
        .collect();
    for &(i, _) in near.iter().filter(|&&(i, _)| read[i].2 <= TOUCH) {
        out.push((read[i].0, false));
    }
    for i in 0..read.len().saturating_sub(1) {
        let ((ta, a, _), (tb, b, _)) = (read[i], read[i + 1]);
        let (lo, hi) = (a.min(b).ceil(), a.max(b).floor());
        if !(hi - lo <= MAX_SAMPLES as f64) {
            return Err(CsiError::Budget {
                what: "turns of a helicoid",
                limit: MAX_SAMPLES,
            });
        }
        let mut level = lo;
        while level <= hi {
            let sheet = level as i64;
            let met = near
                .iter()
                .any(|&(k, n)| (k == i || k == i + 1) && n == sheet && read[k].2 <= TOUCH);
            if !met {
                out.push((bisect(&mut |t| turns(t) - level, ta, tb), false));
                near.retain(|&(k, n)| !((k == i || k == i + 1) && n == sheet));
            }
            level += 1.0;
        }
    }
    for (i, _) in near {
        if read[i].2 > TOUCH {
            out.push((read[i].0, true));
        }
    }
    Ok(())
}

/// Where the line `o + t·d` over the finite `range` meets the helicoid.
pub(crate) fn line(
    o: Point3,
    d: Vector3,
    range: (f64, f64),
    s: &AnalyticSurface,
) -> Result<Found, CsiError> {
    let AnalyticSurface::Helicoid { frame, slope, rise } = *s else {
        return Ok(Found::default());
    };
    let w = o - frame.origin;
    let (x, y, h) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
    let (dx, dy, dh) = (d.dot(&frame.x), d.dot(&frame.y), d.dot(&frame.z));
    let m = dx.hypot(dy);
    let point = |t: f64| o + d * t;
    let whole = TAU * rise;
    let mut found = Found::none();
    let ends = [(range.0, true), (range.1, true)];
    if m <= tol::ANGULAR * d.magnitude() {
        // Along the axis: one distance and one angle.
        let base = slope * x.hypot(y) + rise * y.atan2(x);
        let turns = |t: f64| (h + dh * t - base) / whole;
        sheets(&turns, &point, s, &ends, &mut found.ts)?;
        return Ok(found);
    }
    // The foot of the axis on the line seen along the axis, and on which side
    // of it the line passes.
    let t0 = -(x * dx + y * dy) / (m * m);
    let off = (x * dy - y * dx) / m;
    let heading = dy.atan2(dx);
    if off.abs() <= 1e-12 * (1.0 + x.hypot(y)) {
        // Through the axis: one angle on each side of it.
        for (lo, hi, angle) in [
            (range.0, range.1.min(t0), heading + PI),
            (range.0.max(t0), range.1, heading),
        ] {
            if !(hi > lo) {
                continue;
            }
            let turns = |t: f64| (h + dh * t - slope * m * (t - t0).abs() - rise * angle) / whole;
            if lies_in(&point, (lo, hi), s, &turns) {
                return Ok(if (lo, hi) == range {
                    Found::whole()
                } else {
                    // A ruling run past the axis: its part in the surface is
                    // no face's, for none reaches the axis.
                    Found::none()
                });
            }
            let knots = [
                (lo, lo == range.0 && lo != t0),
                (hi, hi == range.1 && hi != t0),
            ];
            sheets(&turns, &point, s, &knots, &mut found.ts)?;
        }
        return Ok(found);
    }
    let side = off.signum();
    let away = off.abs();
    // The angle about the axis: a quarter turn short of the heading at the
    // foot, and `atan` of the way along on from there.
    let turns = |t: f64| {
        let along = m * (t - t0);
        let angle = heading - side * 0.5 * PI + side * along.atan2(away);
        (h + dh * t - slope * along.hypot(away) - rise * angle) / whole
    };
    if lies_in(&point, range, s, &turns) {
        return Ok(Found::whole());
    }
    // `dG/dt = 0`: with `σ = sin φ`, `tan φ = along / away`,
    // `dh − slope·m·σ − (side·rise·m/away)(1 − σ²) = 0`.
    let k = side * rise * m / away;
    let (a, b, c) = (k, -slope * m, dh - k);
    let disc = b * b - 4.0 * a * c;
    let mut knots = vec![ends[0], ends[1]];
    if disc >= 0.0 {
        let q = -0.5 * (b + disc.sqrt().copysign(b));
        for sine in [q / a, if q != 0.0 { c / q } else { 0.0 }] {
            // `1 − σ²` from the equation itself, not by a difference.
            let rest = (dh - slope * m * sine) / k;
            if sine.abs() <= 1.0 && rest > 0.0 {
                let t = t0 + away * sine / rest.sqrt() / m;
                if t > range.0 && t < range.1 {
                    knots.push((t, true));
                }
            }
        }
    }
    knots.sort_by(|p, q| p.0.total_cmp(&q.0));
    sheets(&turns, &point, s, &knots, &mut found.ts)?;
    Ok(found)
}

/// Where the curve `e`, of any form, meets the helicoid over `range`.
pub(crate) fn curve(
    e: &EdgeCurve,
    range: (f64, f64),
    s: &AnalyticSurface,
) -> Result<Found, CsiError> {
    match &e.form {
        Form::Line { o, d } => return line(*o, *d, range, s),
        Form::Spiral(spiral) => {
            if let Some(found) = spiral_surface(spiral, range, s)? {
                return Ok(found);
            }
        }
        _ => {}
    }
    let AnalyticSurface::Helicoid { frame, slope, rise } = *s else {
        return Ok(Found::default());
    };
    if let Form::Trig(g) = &e.form {
        // A circle about the axis: one distance, one height.
        if let (Some(r), Some(n)) = (g.circle_radius(), g.normal()) {
            if let Some(by) = shared(g.c, g.u * (1.0 / r), n, &frame) {
                let base = by.lift - slope * r - rise * by.turn;
                let turns = |t: f64| (base - rise * by.sense * g.angle(t)) / (TAU * rise);
                let mut found = Found::none();
                let knots = [(range.0, true), (range.1, true)];
                sheets(&turns, &|t| e.eval(t), s, &knots, &mut found.ts)?;
                return Ok(found);
            }
        }
    }
    sampled(e, range, s, (&frame, slope, rise))
}

/// The smallest step a search halves to beside the axis, where the angle
/// about it turns without bound.
const LEAST: f64 = 1e-12;

/// [`curve`] by samples: the angle about the axis followed from one to the
/// next, `G`'s stationary points bisected where its rate changes sign between
/// two.
fn sampled(
    e: &EdgeCurve,
    range: (f64, f64),
    s: &AnalyticSurface,
    (frame, slope, rise): (&Frame, f64, f64),
) -> Result<Found, CsiError> {
    let over = |limit| CsiError::Budget {
        what: "readings beside a helicoid",
        limit,
    };
    let level = |p: Point3| {
        let w = p - frame.origin;
        (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z))
    };
    let angle = |t: f64| {
        let (x, y, _) = level(e.eval(t));
        y.atan2(x)
    };
    let mut cuts = vec![range.0];
    cuts.extend(e.breakpoints(range.0, range.1));
    cuts.push(range.1);
    let each = if cuts.len() > 2 { 12 } else { 96 };
    if (cuts.len() - 1).saturating_mul(each) > MAX_SAMPLES {
        return Err(over(MAX_SAMPLES));
    }
    let mut ts = Vec::with_capacity((cuts.len() - 1) * each + 1);
    for w in cuts.windows(2) {
        ts.extend((0..each).map(|i| w[0] + (w[1] - w[0]) * i as f64 / each as f64));
    }
    ts.push(range.1);
    // The angle followed, a new run begun where the curve passes the axis.
    let least = LEAST * (1.0 + (range.1 - range.0).abs());
    let mut runs: Vec<Vec<(f64, f64)>> = vec![vec![(range.0, angle(range.0))]];
    let mut taken = 0usize;
    for w in ts.windows(2) {
        let mut stack = vec![w[1]];
        while let Some(t) = stack.pop() {
            taken += 1;
            if taken > MAX_SAMPLES {
                return Err(over(MAX_SAMPLES));
            }
            let Some(run) = runs.last_mut() else {
                return Err(over(0));
            };
            let Some(&(from, was)) = run.last() else {
                return Err(over(0));
            };
            let raw = angle(t);
            let step = (raw - was) - TAU * ((raw - was) / TAU).round();
            if step.abs() <= 0.5 {
                run.push((t, was + step));
            } else if t - from <= least {
                runs.push(vec![(t, raw)]);
            } else {
                stack.push(t);
                stack.push(0.5 * (from + t));
            }
        }
    }
    if e.failed() {
        return Err(CsiError::Numerical("the curve could not be evaluated"));
    }
    let mut found = Found::default();
    let point = |t: f64| e.eval(t);
    for run in &runs {
        let (Some(&(lo, _)), Some(&(hi, _))) = (run.first(), run.last()) else {
            continue;
        };
        if !(hi > lo) {
            continue;
        }
        let turns = |t: f64| {
            let i = run.partition_point(|r| r.0 <= t).clamp(1, run.len()) - 1;
            let (x, y, h) = level(e.eval(t));
            let raw = y.atan2(x);
            let on = raw + TAU * ((run[i].1 - raw) / TAU).round();
            (h - slope * x.hypot(y) - rise * on) / (TAU * rise)
        };
        let rate = |t: f64| {
            let ((x, y, _), d) = (level(e.eval(t)), e.d1(t));
            let (dx, dy, dh) = (d.dot(&frame.x), d.dot(&frame.y), d.dot(&frame.z));
            let rho = x.hypot(y);
            dh * rho * rho - slope * (x * dx + y * dy) * rho - rise * (x * dy - y * dx)
        };
        if lies_in(&point, (lo, hi), s, &turns) && (lo, hi) == range {
            found.whole = true;
            return Ok(found);
        }
        let mut knots = vec![(lo, lo == range.0)];
        for w in run.windows(2) {
            let (a, b) = (rate(w[0].0), rate(w[1].0));
            if a == 0.0 && w[0].0 > lo {
                knots.push((w[0].0, true));
            } else if a * b < 0.0 {
                knots.push((bisect(&mut |t| rate(t), w[0].0, w[1].0), true));
            }
        }
        knots.push((hi, hi == range.1));
        sheets(&turns, &point, s, &knots, &mut found.ts)?;
    }
    found.ts.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(found)
}

/// The spiral's image on `s`, a cylinder, a cone or a helicoid about its own
/// axis that it lies on, as the line `origin + t·dir` of the parameter plane:
/// the whole number of periods on that brings its point at `t0` nearest
/// `hint`. `None` where it is not on such a surface.
pub(crate) fn image(
    s: &AnalyticSurface,
    spiral: &Spiral,
    (t0, t1): (f64, f64),
    hint: Vector2,
) -> Option<(Vector2, Vector2)> {
    let seen = Seen::of(spiral, s.frame())?;
    if !matches!(
        s,
        AnalyticSurface::Cylinder { .. }
            | AnalyticSurface::Cone { .. }
            | AnalyticSurface::Helicoid { .. }
    ) || [t0, t1]
        .iter()
        .any(|&t| s.distance(spiral.at(t)) > tol::LINEAR)
    {
        return None;
    }
    let (across, on) = match *s {
        AnalyticSurface::Cone { half_angle, .. } => {
            let (sa, ca) = half_angle.sin_cos();
            let along = (seen.r.0 * sa + seen.h.0 * ca, seen.r.1 * sa + seen.h.1 * ca);
            (along, None)
        }
        AnalyticSurface::Helicoid { slope, rise, .. } => {
            // The sheet: the same at both ends.
            let turns = |t: f64| {
                (at(seen.h, t) - slope * at(seen.r, t) - rise * (seen.turn + seen.sense * t))
                    / (TAU * rise)
            };
            let sheet = turns(t0).round();
            if (turns(t1) - sheet).abs() > 0.25 {
                return None;
            }
            (seen.r, Some(sheet))
        }
        _ => (seen.h, None),
    };
    let sheet = on.unwrap_or_else(|| ((hint.x - (seen.turn + seen.sense * t0)) / TAU).round());
    Some((
        Vector2::new(seen.turn + TAU * sheet, across.0),
        Vector2::new(seen.sense, across.1),
    ))
}

/// The points at which two spirals about one axis meet, and the stretch
/// `(t of a, t of b)` they share; `None` where the axes are not one.
#[allow(clippy::type_complexity)]
pub(crate) fn spiral_spiral(
    (a, ra): (&Spiral, (f64, f64)),
    (b, rb): (&Spiral, (f64, f64)),
) -> Option<(Vec<(f64, f64)>, Vec<((f64, f64), (f64, f64))>)> {
    let frame = Frame {
        origin: a.origin,
        x: a.x,
        y: a.y(),
        z: a.z,
    };
    let seen = Seen::of(b, &frame)?;
    // `b`'s parameter at the angle `t + 2πk` of `a`.
    let to_b = |t: f64, k: f64| seen.sense * (t + TAU * k - seen.turn);
    let mut hits = Vec::new();
    let mut runs = Vec::new();
    let ends = [seen.turn + seen.sense * rb.0, seen.turn + seen.sense * rb.1];
    let (lo_b, hi_b) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
    let mut k = ((lo_b - ra.1) / TAU - 1e-9).ceil();
    let last = ((hi_b - ra.0) / TAU + 1e-9).floor();
    while k <= last {
        let (lo, hi) = (ra.0.max(lo_b - TAU * k), ra.1.min(hi_b - TAU * k));
        let gap = |t: f64| {
            let u = to_b(t, k);
            (
                at((a.r0, a.r1), t) - at(seen.r, u),
                at((a.z0, a.z1), t) - at(seen.h, u),
            )
        };
        let size = |t: f64| {
            let (r, h) = gap(t);
            r.hypot(h)
        };
        if hi > lo && size(lo) <= tol::LINEAR && size(hi) <= tol::LINEAR {
            if a.length(lo, hi) > tol::LINEAR {
                runs.push(((lo, hi), (to_b(lo, k), to_b(hi, k))));
            } else {
                let t = 0.5 * (lo + hi);
                hits.push((t, to_b(t, k)));
            }
        } else {
            // The difference is linear in `t`: its least size is where its
            // rate is square to it.
            let ((r0, h0), (r1, h1)) = (gap(0.0), gap(1.0));
            let (dr, dh) = (r1 - r0, h1 - h0);
            let speed = dr * dr + dh * dh;
            let t = if speed > 0.0 {
                -(r0 * dr + h0 * dh) / speed
            } else {
                lo
            };
            let t = t.clamp(lo.min(hi), hi.max(lo));
            if size(t) <= tol::LINEAR {
                hits.push((t, to_b(t, k)));
            }
        }
        k += 1.0;
    }
    Some((hits, runs))
}

/// The points at which a spiral meets the line `o + t·d` where the line lies in
/// a plane with the spiral's axis, as parameters of the spiral; `None` where it
/// does not.
pub(crate) fn spiral_line(
    spiral: &Spiral,
    range: (f64, f64),
    (o, d): (Point3, Vector3),
) -> Option<Vec<f64>> {
    let w = o - spiral.origin;
    let level = |v: Vector3| v - spiral.z * v.dot(&spiral.z);
    let (w, d) = (level(w), level(d));
    // The direction of the plane, square to the axis: along the line, or out
    // to it where it runs with the axis.
    let e = if d.magnitude() > tol::ANGULAR {
        let e = d * (1.0 / d.magnitude());
        if (w - e * w.dot(&e)).magnitude() > 1e-3 * tol::LINEAR {
            return None;
        }
        e
    } else {
        super::surface::unit(w)?
    };
    let first = e.dot(&spiral.y()).atan2(e.dot(&spiral.x));
    Some(angles(first, PI, range).collect())
}

/// The heights over the helicoid's own origin between which the part of it at
/// `u` and `v` lies.
pub(crate) fn heights(slope: f64, rise: f64, u: (f64, f64), v: (f64, f64)) -> (f64, f64) {
    let ends = [
        slope * v.0 + rise * u.0,
        slope * v.0 + rise * u.1,
        slope * v.1 + rise * u.0,
        slope * v.1 + rise * u.1,
    ];
    ends.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &h| {
            (lo.min(h), hi.max(h))
        })
}

/// Where the ray from `p` along the unit `d` meets the helicoid within the
/// stretch `span` of it, each with whether it only grazes it there; `None` where
/// it runs along it.
pub(crate) fn ray(
    s: &AnalyticSurface,
    p: Point3,
    d: Vector3,
    span: (f64, f64),
) -> Option<Vec<(f64, bool)>> {
    let AnalyticSurface::Helicoid { frame, slope, rise } = *s else {
        return Some(Vec::new());
    };
    let found = line(p, d, span, s).ok()?;
    if found.whole {
        return None;
    }
    let form = helicoid_form(&frame, slope, rise);
    let grazes = |t: f64| {
        let (u, v) = form.invert(p + d * t);
        form.normal(u, v).dot(&d).abs() < tol::TANGENT
    };
    Some(
        found
            .ts
            .into_iter()
            .map(|(t, touch)| (t, touch || grazes(t)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helix on a cylinder, a spiral on a cone and both on a helicoid lie in
    /// it, and their images there are the lines that run through them, on the
    /// flank's own turn.
    #[test]
    fn a_spiral_lies_in_what_it_was_drawn_on() {
        let frame = Frame {
            origin: Point3::new(1.0, -2.0, 3.0),
            x: Vector3::X,
            y: Vector3::Y,
            z: Vector3::Z,
        };
        let half_angle: f64 = 0.4;
        let cone = AnalyticSurface::Cone { frame, half_angle };
        let cylinder = AnalyticSurface::Cylinder { frame, radius: 4.0 };
        let flank = AnalyticSurface::Helicoid {
            frame,
            slope: 0.5,
            rise: 0.2,
        };
        // Two turns on, so that the flank is met on that turn of it.
        let range = (2.0 * TAU + 0.3, 5.0 * TAU + 1.1);
        let spiral = |r: (f64, f64), h: (f64, f64)| {
            Spiral::new(frame.origin, (Vector3::X, Vector3::Z), r, h, range).expect("spiral")
        };
        let slant = half_angle.tan();
        for (s, on) in [
            (cylinder, spiral((4.0, 0.0), (1.0, 0.3))),
            (cone, spiral((2.0, 0.1), (2.0 / slant, 0.1 / slant))),
            (flank, spiral((3.0, 0.0), (1.5, 0.2))),
            (flank, spiral((3.0, 0.02), (1.5, 0.21))),
        ] {
            let what = s.kind();
            let found = spiral_surface(&on, range, &s)
                .expect("met")
                .expect("a closed form");
            assert!(found.whole, "{what}: {found:?}");
            let (o, d) = image(&s, &on, range, Vector2::new(range.0, 0.0)).expect("an image");
            for k in 0..=16 {
                let t = range.0 + (range.1 - range.0) * f64::from(k) / 16.0;
                let off = s.eval(o + d * t).distance(&on.at(t));
                assert!(off < 1e-9, "{what}: {off} at {t}");
            }
        }
    }
}
