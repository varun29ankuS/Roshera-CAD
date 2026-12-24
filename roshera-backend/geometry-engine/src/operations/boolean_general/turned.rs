//! Proof that a face on a surface of revolution stands clear of another face.
//!
//! A revolved surface is a whole turn of its profile (always so in a STEP
//! file), and the face on it is often a corner blend of a quarter turn or
//! less: the rest of the turn may run through a tool that never comes near
//! the face. So the surface is cut down to what the face can reach first.
//!
//! **What the face cannot reach.** A stretch of the surface that no edge of
//! the face enters lies in the face all of it or none of it. None of it
//! - where the stretch runs out at the surface's own rim, for the face would
//!   have an edge there; or
//! - where it is larger than the face.
//!
//! Two kinds of stretch are tried: the turn past the wedge about the axis that
//! holds every edge, over the whole profile; and, all the way round, the parts
//! of the profile at whose height and radius there is no edge. Edges are read
//! in the hulls of their control points, let out by more than their rounding.
//!
//! What is left is a product of pieces of the profile and an arc, each a
//! rational Bezier patch, and is held to [`super::standoff`]'s proof.

// Reason: bands are indexed round a profile of the length they were built to.
#![allow(clippy::indexing_slicing)]

use super::standoff::{self, Against, Homogeneous, Net};
use super::surface::{unit, Frame};
use super::tol;
use crate::math::enclosure::Interval;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::{Arc, Curve};
use crate::primitives::surface::SurfaceOfRevolution;
use std::f64::consts::{PI, TAU};

/// Pieces the profile and each edge are at least cut into, and the face's
/// reach again ([`cut_to`]): a window is found to about one of them.
const PIECES: usize = 32;

/// How much wider than its edges' the wedge is taken, of its own width.
const WIDER: f64 = 0.01;

/// An edge of the face: its curve and the range it runs over.
pub(crate) type Run<'m> = (&'m dyn Curve, (f64, f64));

/// Whether the face on `s` that `edges` bound is proved clear of `face`. An
/// edge may stand `stray` off the surface, which the margin of `face` already
/// counts; `area` measures the face, and is asked only where nothing else
/// tells which side of an edge it lies.
pub(crate) fn turned_clear(
    s: &SurfaceOfRevolution,
    edges: &[Run<'_>],
    stray: f64,
    area: impl FnOnce() -> Option<f64>,
    face: &Against,
) -> bool {
    window(s, edges, stray, area)
        .is_some_and(|nets| nets.iter().all(|n| standoff::net_clear(n, face)))
}

/// What a piece of a curve reaches in its hull: along the axis, out from it,
/// and how far it runs from end to end in those two.
struct Band {
    net: Net,
    high: (f64, f64),
    out: (f64, f64),
    long: f64,
    /// The angles of its control points about the axis, where they stand off it.
    angles: Vec<f64>,
}

impl Band {
    fn read(net: Net, axis: &Frame, off: f64) -> Option<Band> {
        let points: Vec<Vector3> = net.at.iter().map(point).collect::<Option<_>>()?;
        let of = |p: &Vector3| {
            let w = *p - axis.origin;
            (w.dot(&axis.x), w.dot(&axis.y), w.dot(&axis.z))
        };
        let all: Vec<(f64, f64, f64)> = points.iter().map(of).collect();
        let span = |f: &dyn Fn(&(f64, f64, f64)) -> f64| {
            all.iter()
                .map(f)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |m, x| {
                    (m.0.min(x), m.1.max(x))
                })
        };
        // No nearer the axis than along the way its points lie on the whole.
        let (mx, my) = all.iter().fold((0.0, 0.0), |m, q| (m.0 + q.0, m.1 + q.1));
        let len = f64::hypot(mx, my);
        let near = if len > 0.0 {
            span(&|q| (q.0 * mx + q.1 * my) / len).0.max(0.0)
        } else {
            0.0
        };
        let ends = |q: &(f64, f64, f64)| (q.0.hypot(q.1), q.2);
        let (a, b) = (ends(all.first()?), ends(all.last()?));
        Some(Band {
            high: span(&|q| q.2),
            out: (near, span(&|q| q.0.hypot(q.1)).1),
            long: (a.0 - b.0).hypot(a.1 - b.1),
            angles: all
                .iter()
                .filter(|q| q.0.hypot(q.1) > off)
                .map(|q| q.1.atan2(q.0))
                .collect(),
            net,
        })
    }

    /// Whether nothing of either comes within `by` of the other's height and
    /// radius.
    fn apart(&self, o: &Band, by: f64) -> bool {
        self.beyond(o.high, o.out, by)
    }

    /// Whether nothing of it comes within `by` of the heights `high` and the
    /// radii `out`.
    fn beyond(&self, high: (f64, f64), out: (f64, f64), by: f64) -> bool {
        let past = |a: (f64, f64), b: (f64, f64)| a.0 > b.1 + by || b.0 > a.1 + by;
        past(self.high, high) || past(self.out, out)
    }
}

/// A homogeneous control point in space, to rounding.
fn point(c: &Homogeneous) -> Option<Vector3> {
    let mid = |i: &Interval| 0.5 * (i.lo() + i.hi());
    let w = mid(&c[3]);
    let p = Vector3::new(mid(&c[0]) / w, mid(&c[1]) / w, mid(&c[2]) / w);
    (w > 0.0 && p.is_finite()).then_some(p)
}

/// `c` over `range`, in order, in [`PIECES`] or more.
fn bands(c: &dyn Curve, range: (f64, f64), axis: &Frame, off: f64) -> Option<Vec<Band>> {
    let mut nets = standoff::curve_nets(c, range)?;
    while nets.len() < PIECES {
        nets = nets
            .iter()
            .map(Net::along)
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
    }
    nets.into_iter().map(|n| Band::read(n, axis, off)).collect()
}

/// `profile` with its pieces that come where `rims` do cut down to a share of
/// the rims' own reach: a face may take a few millimetres of a profile metres
/// round.
fn cut_to(profile: Vec<Band>, rims: &[Band], axis: &Frame, off: f64) -> Option<Vec<Band>> {
    let reach = |of: fn(&Band) -> (f64, f64)| {
        rims.iter()
            .map(of)
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    };
    let (high, out) = (reach(|b| b.high)?, reach(|b| b.out)?);
    let small = ((high.1 - high.0).hypot(out.1 - out.0) / PIECES as f64).max(off);
    let mut left = profile;
    left.reverse();
    let mut done = Vec::with_capacity(left.len());
    while let Some(b) = left.pop() {
        if b.long <= small || b.beyond(high, out, off) {
            done.push(b);
            continue;
        }
        for half in b.net.along()?.into_iter().rev() {
            left.push(Band::read(half, axis, off)?);
        }
    }
    Some(done)
}

/// The narrowest wedge about the axis that holds every angle, as its middle
/// and half its width; `None` where it is not narrower than half a turn.
fn wedge(mut angles: Vec<f64>) -> Option<(f64, f64)> {
    angles.sort_by(f64::total_cmp);
    let (first, last) = (*angles.first()?, *angles.last()?);
    let (mut gap, mut from) = (first + TAU - last, first);
    for w in angles.windows(2) {
        if w[1] - w[0] > gap {
            (gap, from) = (w[1] - w[0], w[1]);
        }
    }
    let wide = TAU - gap;
    let half = 0.5 * wide * (1.0 + WIDER) + tol::BAND;
    (half < 0.5 * PI * (1.0 - WIDER)).then_some((from + 0.5 * wide, half))
}

/// The part of `s` the face can reach, as Bezier patches; `None` where it
/// cannot be told.
fn window(
    s: &SurfaceOfRevolution,
    edges: &[Run<'_>],
    stray: f64,
    area: impl FnOnce() -> Option<f64>,
) -> Option<Vec<Net>> {
    let axis = Frame::from_axis(s.axis_origin, unit(s.axis_direction)?)?;
    let (lo, hi) = s.profile_curve.bounding_box();
    let size = [lo, hi]
        .iter()
        .map(|p| (*p - axis.origin).magnitude() + p.magnitude())
        .fold(axis.origin.magnitude(), f64::max);
    let off = stray + tol::BAND + 1e-9 * size;
    if !(off.is_finite() && s.angle.is_finite()) || edges.is_empty() {
        return None;
    }
    let ends = s.profile_curve.parameter_range();
    let profile = bands(s.profile_curve.as_ref(), (ends.start, ends.end), &axis, off)?;
    let mut rims = Vec::new();
    for (c, range) in edges {
        rims.extend(bands(*c, *range, &axis, off)?);
    }
    let profile = cut_to(profile, &rims, &axis, off)?;
    let n = profile.len();
    let closed = s.profile_curve.is_closed();
    let round = s.angle.abs() >= TAU * (1.0 - 1e-12);
    // Whether the surface has a rim at the start of its profile, and at the end.
    let rim = |k: usize| !closed && profile[k].out.0 > off;
    let (starts, stops) = (rim(0), rim(n - 1));

    let mut area = Some(area);
    let mut known: Option<f64> = None;
    let mut larger = |stretch: f64| {
        if let Some(measure) = area.take() {
            known = measure();
        }
        known.is_some_and(|face| stretch > 1.01 * face)
    };
    let about = |bs: &mut dyn Iterator<Item = &Band>| bs.map(|b| b.out.0 * b.long).sum::<f64>();

    let turn = round
        .then(|| wedge(rims.iter().flat_map(|r| r.angles.iter().copied()).collect()))
        .flatten()
        .filter(|(_, half)| {
            starts || stops || larger((TAU - 2.0 * half) * about(&mut profile.iter()))
        });

    let mut kept: Vec<bool> = profile
        .iter()
        .map(|b| rims.iter().any(|r| !b.apart(r, off)))
        .collect();
    let first = kept.iter().position(|&k| k)?;
    // The stretches between edges, from one that has some; an open profile's
    // ends part the first from the last.
    let mut free: Vec<Vec<usize>> = vec![Vec::new()];
    for i in (first..n).chain(0..first) {
        if i == 0 && !closed {
            free.push(Vec::new());
        }
        if kept[i] {
            free.push(Vec::new());
        } else if let Some(run) = free.last_mut() {
            run.push(i);
        }
    }
    for run in free.into_iter().filter(|r| !r.is_empty()) {
        let open = !round || (starts && run.contains(&0)) || (stops && run.contains(&(n - 1)));
        if !open && !larger(TAU * about(&mut run.iter().map(|&i| &profile[i]))) {
            run.iter().for_each(|&i| kept[i] = true);
        }
    }

    let mut out = Vec::new();
    for (b, _) in profile.iter().zip(&kept).filter(|(_, k)| **k) {
        for arc in standoff::curve_nets(&swing(s.angle, b, turn)?, (0.0, 1.0))? {
            out.push(turned(&b.net, &arc, s)?);
        }
    }
    Some(out)
}

/// The turn, as an arc of the unit circle, that carries piece `b` of the
/// profile over the wedge `turn`, or over all of `angle`.
fn swing(angle: f64, b: &Band, turn: Option<(f64, f64)>) -> Option<Arc> {
    let arc = |from: f64, by: f64| Arc::new(Point3::ZERO, Vector3::Z, 1.0, from, by).ok();
    // Its own angle, where it keeps to one side of the axis.
    let own = wedge(b.angles.clone());
    let (Some((middle, half)), Some((at, wide))) = (turn, own) else {
        return arc(0.0, angle);
    };
    let half = half + wide;
    if half >= PI {
        return arc(0.0, angle);
    }
    arc(middle - at - half, 2.0 * half)
}

/// `profile` carried round `s`'s axis over `arc`: the point `x` turned by `φ`
/// is `o + a(a·w) + (w − a(a·w)) cos φ + a × w sin φ`, `w = x − o`, as the
/// surface itself is worked out.
fn turned(profile: &Net, arc: &Net, s: &SurfaceOfRevolution) -> Option<Net> {
    let known = |v: [f64; 3]| -> Option<[Interval; 3]> {
        let [x, y, z] = v.map(|x| Interval::point(x).ok());
        Some([x?, y?, z?])
    };
    let (o, a) = (s.axis_origin, s.axis_direction);
    let (o, a) = (known([o.x, o.y, o.z])?, known([a.x, a.y, a.z])?);
    let mut at = Vec::with_capacity(profile.at.len() * arc.at.len());
    for p in &profile.at {
        let w: [Interval; 3] = std::array::from_fn(|i| p[i].sub(&o[i].mul(&p[3])));
        let high = w[0].mul(&a[0]).add(&w[1].mul(&a[1])).add(&w[2].mul(&a[2]));
        for q in &arc.at {
            let x = |i: usize| {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let along = a[i].mul(&high);
                let still = o[i].mul(&p[3]).add(&along).mul(&q[3]);
                let across = a[j].mul(&w[k]).sub(&a[k].mul(&w[j]));
                still
                    .add(&w[i].sub(&along).mul(&q[0]))
                    .add(&across.mul(&q[1]))
            };
            at.push([x(0), x(1), x(2), p[3].mul(&q[3])]);
        }
    }
    Some(Net {
        p: profile.p,
        q: arc.p,
        at,
    })
}

#[cfg(test)]
#[path = "turned_tests.rs"]
mod tests;
