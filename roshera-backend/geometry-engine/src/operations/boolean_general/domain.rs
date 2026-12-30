//! A face's trimmed domain: its loops as trims (directed curve pieces with
//! their parameter-plane images), point-in-face classification by an exact
//! winding number, and interior points.
//!
//! A trim's image is its curve projected onto the face's surface and
//! continued along the curve ([`UvMap::Projected`]), or a segment of the
//! parameter plane ([`UvMap::Affine`]) for a seam or a pole the domain adds.
//! The winding of the loops about a point is summed exactly: each chord of a
//! trim's sampled image stands in for its arc only once the arc lies well
//! clear of the point, and otherwise the arc is halved, so a point however
//! near the boundary gets the side it is on.
//!
//! Ported from springrep `src/boolean/domain.rs` (`UvMap`, `Trim`, `uv_rate`,
//! `rate_of`, `pole_rate`, `SegmentGrid`, `chords`, `chord_mids`
//! (here `chord_arcs`), `trim_angle`, `OnBoundary`, `Where`, `DomainOf`/`Domain` and its winding,
//! location and interior-point methods, `scan_candidates`, `polygon_area`,
//! `wrap_angle`, `continue_image`, `direction_angle`) (MIT OR Apache-2.0,
//! Copyright (c) 2026 Springcraft, Inc.). See `geometry-engine/NOTICE`.
//!
//! Departures, each for a reason of this kernel:
//! - Seams and poles are not boundary. springrep's breps carry every seam
//!   and pole as a coedge and its `locate` calls a point on them "on the
//!   boundary"; here a point on a cylinder's seam or at a sphere's pole is
//!   inside the face (only a cone's apex, a singular point and a vertex of
//!   the solid, is boundary), and a point whose image lies on a seam's or a
//!   pole's segment is moved off it by a hundredth of the tolerance before
//!   its winding is read.
//! - Each trim carries its own tolerance, `LINEAR` or the gap the model
//!   leaves at its ends, whichever is wider.
//! - No `Sampler` (springrep's cache of polylines across the domains of one
//!   operation), no `Frozen` domain (springrep's thread-crossing copy: these
//!   trims borrow the model) and no bounding-volume tree over many loops;
//!   the surfaces of revolution's double cover does not arise.
//! - A spline trim is sampled piece by piece, not evenly over its range, and
//!   its arc is read at three places of a chord, not one (`Trim::marks`,
//!   [`arc_of`]): a notch in a long spline lay unseen between two samples, and
//!   a point in it read as inside the face.

// Reason: loop, trim, sample and chord vectors are indexed by positions
// bounded by their own lengths (built together in `Domain::new`), and the
// segment grid's cells by indices clamped into its size.
#![allow(clippy::indexing_slicing)]

use std::f64::consts::TAU;
use std::sync::OnceLock;

use super::cci::solve2;
use super::pcurve::{lift_onto, project_on, TrimCurve};
use super::surface::{unit, AnalyticSurface};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::operations::thread::MOST_TURNS;

/// How a trim's parameter-plane point follows from its curve parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum UvMap {
    /// `origin + t·dir`, exactly.
    Affine { origin: Vector2, dir: Vector2 },
    /// The curve point projected onto the surface, periodic parameters
    /// continued from a hint.
    Projected,
}

/// What a trim is a piece of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrimKind {
    /// A piece of an edge that bounds the face.
    Edge,
    /// A seam: the face lies on both sides (an edge the loop uses both ways,
    /// or a segment the domain adds to close a loop round a period).
    Seam,
    /// The bridge over a gap the model leaves between two edges.
    Join,
    /// A pole, where the `u`-line is one point; `boundary` for a singular
    /// one (a cone's apex).
    Pole { boundary: bool },
}

/// One directed piece of a face's boundary.
#[derive(Clone, Debug)]
pub(crate) struct Trim<'a> {
    /// The piece of edge it runs along (the model's edge id, or
    /// `usize::MAX` for a seam or pole the domain adds).
    pub piece: usize,
    /// Whether it runs along its curve's parameter.
    pub forward: bool,
    /// `None` for a pole, which sits at `pole` while its image runs on.
    pub curve: Option<TrimCurve<'a>>,
    pub pole: Point3,
    /// The curve parameters where it starts and ends.
    pub t0: f64,
    pub t1: f64,
    pub map: UvMap,
    pub uv0: Vector2,
    pub uv1: Vector2,
    /// The vertices it starts and ends at (`usize::MAX` where none).
    pub v0: usize,
    pub v1: usize,
    pub kind: TrimKind,
    /// The distance within which a point is on it, at least `LINEAR`.
    pub tol: f64,
}

/// The fewest steps a domain samples each trim's parameter-plane image at.
pub(crate) const SAMPLES: usize = 8;

impl Trim<'_> {
    pub(crate) fn point(&self, t: f64) -> Point3 {
        match &self.curve {
            Some(c) => c.eval(t),
            None => self.pole,
        }
    }

    pub(crate) fn param(&self, f: f64) -> f64 {
        self.t0 + (self.t1 - self.t0) * f
    }

    /// Whether a point within its tolerance is on the face's boundary.
    pub(crate) fn bounds(&self) -> bool {
        match self.kind {
            TrimKind::Edge | TrimKind::Join => true,
            TrimKind::Seam => false,
            TrimKind::Pole { boundary } => boundary,
        }
    }

    pub(crate) fn uv(&self, s: &AnalyticSurface, t: f64, hint: Vector2) -> Vector2 {
        match self.map {
            UvMap::Affine { origin, dir } => origin + dir * t,
            UvMap::Projected => match &self.curve {
                Some(c) => {
                    // Towards the trim's inside, the side its points near a
                    // pole come from.
                    let inward = if (t - self.t0).abs() <= (t - self.t1).abs() {
                        self.t1
                    } else {
                        self.t0
                    };
                    project_on(s, c, t, inward, hint)
                }
                None => s.project_near(self.pole, hint),
            },
        }
    }

    /// The image at `to`, marched from `uv` at `from` in 16 steps of
    /// [`continue_image`], halving a step that turns a periodic parameter by
    /// over a quarter period (`u` only with `halve_u`).
    fn march(
        &self,
        s: &AnalyticSurface,
        (from, uv): (f64, Vector2),
        to: f64,
        halve_u: bool,
    ) -> Vector2 {
        let (n, mut uv, mut t) = (16, uv, from);
        for k in 1..=n {
            let next = from + (to - from) * k as f64 / n as f64;
            uv = continue_image(self, s, (t, next), uv, halve_u, 0);
            t = next;
        }
        uv
    }

    /// The image at `to` followed exactly from `uv` at `from`, where the
    /// angle about the surface's axis can be: the march gives `v` and an
    /// angle, which [`lift_onto`] moves by whole periods onto the exact lift.
    pub(crate) fn lifted_image(
        &self,
        s: &AnalyticSurface,
        (from, uv): (f64, Vector2),
        to: f64,
    ) -> Option<Vector2> {
        let c = self.curve.as_ref()?;
        lift_onto(s, c, (from, uv), to, self.march(s, (from, uv), to, false))
    }

    /// The parameter-plane point at `t` on the trim's own image, the one
    /// running from its start image to its end image; `None` where the
    /// halving march, carried on to the end, does not arrive there.
    pub(crate) fn uv_along(&self, s: &AnalyticSurface, t: f64) -> Option<Vector2> {
        let periodic = s.u_period().is_some() || s.v_period().is_some();
        if !periodic || !matches!(self.map, UvMap::Projected) {
            return Some(self.uv(s, t, self.uv0));
        }
        if let Some(uv) = self.lifted_image(s, (self.t0, self.uv0), t) {
            return Some(uv);
        }
        let at = self.march(s, (self.t0, self.uv0), t, true);
        let end = self.march(s, (t, at), self.t1, true);
        ((end - self.uv1).magnitude() <= 1e-6 * (1.0 + self.uv1.magnitude())).then_some(at)
    }

    /// `n + 1` parameter-plane points from start to end, each continued from
    /// the last and moved onto the exact lift where the angle is about an
    /// axis; a gap is stepped through more finely until the walk arrives at
    /// the trim's own end.
    pub(crate) fn polyline(&self, s: &AnalyticSurface, n: usize) -> Vec<Vector2> {
        self.polyline_at(s, &self.even(n))
    }

    /// The parameters of `n + 1` points evenly from start to end.
    fn even(&self, n: usize) -> Vec<f64> {
        (0..=n).map(|i| self.param(i as f64 / n as f64)).collect()
    }

    /// [`Trim::polyline`] at these parameters, the trim's ends first and last.
    fn polyline_at(&self, s: &AnalyticSurface, marks: &[f64]) -> Vec<Vector2> {
        let periodic = s.u_period().is_some() || s.v_period().is_some();
        let projected = matches!(self.map, UvMap::Projected);
        let lifts = projected && s.u_period().is_some();
        let mut sub = 1;
        loop {
            let mut out = Vec::with_capacity(marks.len());
            out.push(self.uv0);
            let mut hint = self.uv0;
            let mut at = self.t0;
            let steps = (marks.len() - 1) * sub;
            for j in 1..=steps {
                let (i, part) = ((j - 1) / sub, (j - 1) % sub + 1);
                let t = if part == sub {
                    marks[i + 1]
                } else {
                    marks[i] + (marks[i + 1] - marks[i]) * part as f64 / sub as f64
                };
                let near = self.uv(s, t, hint);
                let uv = match self.curve.as_ref() {
                    Some(c) if lifts => lift_onto(s, c, (at, hint), t, near).unwrap_or(near),
                    _ => near,
                };
                (at, hint) = (t, uv);
                if j % sub == 0 && j < steps {
                    out.push(uv);
                }
            }
            let arrived = (hint - self.uv1).magnitude() <= 1e-6 * (1.0 + self.uv1.magnitude());
            if arrived || !periodic || !projected || sub >= 256 {
                out.push(self.uv1);
                return out;
            }
            sub *= 2;
        }
    }

    /// The parameters its image is sampled at: [`SAMPLES`] steps, or two to
    /// each polynomial piece of its curve where that is more. A spline's
    /// pieces may be of any length, so each has its own steps: a step over a
    /// whole piece would not see what the curve does there.
    fn marks(&self) -> Vec<f64> {
        let (UvMap::Projected, Some(c)) = (&self.map, &self.curve) else {
            return self.even(SAMPLES);
        };
        let mut ends = c.breakpoints(self.t0.min(self.t1), self.t0.max(self.t1));
        let pieces = ends.len() + 1;
        if !c.is_spline() {
            return self.even((2 * pieces).max(SAMPLES));
        }
        if self.t1 < self.t0 {
            ends.reverse();
        }
        ends.push(self.t1);
        let each = SAMPLES.div_ceil(pieces).max(2);
        let mut out = vec![self.t0];
        let mut from = self.t0;
        for to in ends {
            out.extend((1..each).map(|k| from + (to - from) * k as f64 / each as f64));
            out.push(to);
            from = to;
        }
        out
    }

    pub(crate) fn reversed(&self) -> Self {
        Trim {
            forward: !self.forward,
            t0: self.t1,
            t1: self.t0,
            uv0: self.uv1,
            uv1: self.uv0,
            v0: self.v1,
            v1: self.v0,
            ..self.clone()
        }
    }

    /// The parameter-plane direction it leaves its start in.
    pub(crate) fn start_tangent(&self, s: &AnalyticSurface) -> Vector2 {
        let sign = if self.t1 >= self.t0 { 1.0 } else { -1.0 };
        match self.map {
            UvMap::Affine { dir, .. } => dir * sign,
            UvMap::Projected => {
                let Some(c) = &self.curve else {
                    return Vector2::ZERO;
                };
                let (_, su, sv) = s.d1(self.uv0);
                pole_rate(s, (su, sv), c, self.t0, sign)
                    .unwrap_or_else(|| rate_of(su, sv, c.d1(self.t0) * sign))
            }
        }
    }

    /// A box holding the trim.
    pub(crate) fn bbox(&self) -> (Point3, Point3) {
        let (lo, hi) = (self.t0.min(self.t1), self.t0.max(self.t1));
        match &self.curve {
            Some(c) => c.bbox(lo, hi),
            None => (self.pole, self.pole),
        }
    }

    /// The parameter-plane rate at `t`, where its point is `uv`.
    pub(crate) fn uv_rate_at(&self, s: &AnalyticSurface, t: f64, uv: Vector2) -> Vector2 {
        match (&self.map, &self.curve) {
            (UvMap::Affine { dir, .. }, _) => *dir,
            (UvMap::Projected, Some(c)) => uv_rate(s, uv, c.d1(t)),
            (UvMap::Projected, None) => Vector2::ZERO,
        }
    }

    /// The distance from `p` to the trim's curve.
    pub(crate) fn distance(&self, p: Point3) -> f64 {
        match &self.curve {
            Some(c) => {
                let (lo, hi) = (self.t0.min(self.t1), self.t0.max(self.t1));
                c.nearest(p, lo, hi).0
            }
            None => self.pole.distance(&p),
        }
    }

    /// Its ends in the parameter plane where it is a line there.
    fn straight(&self) -> Option<[Vector2; 2]> {
        matches!(self.map, UvMap::Affine { .. }).then_some([self.uv0, self.uv1])
    }
}

/// The parameter-plane rate of a surface curve moving at `dp` through `uv`.
pub(crate) fn uv_rate(s: &AnalyticSurface, uv: Vector2, dp: Vector3) -> Vector2 {
    let (_, su, sv) = s.d1(uv);
    rate_of(su, sv, dp)
}

/// [`uv_rate`] where the surface's derivatives there are `su` and `sv`.
fn rate_of(su: Vector3, sv: Vector3, dp: Vector3) -> Vector2 {
    solve2(
        su.dot(&su),
        su.dot(&sv),
        su.dot(&sv),
        sv.dot(&sv),
        su.dot(&dp),
        sv.dot(&dp),
    )
    .map(|(a, b)| Vector2::new(a, b))
    .unwrap_or(Vector2::ZERO)
}

/// The parameter-plane rate of `curve` leaving a pole of `s` at `t`, along
/// its parameter or against it as `sign` says: `u` is the angle of the
/// curve's step `h·t + k·t²/2` across the axis, `h` and `k` those parts of
/// its first and second derivatives, which turns at `z·(h × k) / 2|h|²`.
/// `None` away from a pole, or for a curve leaving along the axis.
fn pole_rate(
    s: &AnalyticSurface,
    (su, sv): (Vector3, Vector3),
    curve: &TrimCurve,
    t: f64,
    sign: f64,
) -> Option<Vector2> {
    let z = match s {
        AnalyticSurface::Sphere { frame, .. }
        | AnalyticSurface::Cone { frame, .. }
        | AnalyticSurface::Torus { frame, .. }
        | AnalyticSurface::Revolved { frame, .. } => frame.z,
        _ => return None,
    };
    if su.magnitude() > tol::LINEAR || sv.magnitude() <= tol::LINEAR {
        return None;
    }
    let (_, dp, ddp) = curve.d2(t);
    let dp = dp * sign;
    let across = |w: Vector3| w - z * w.dot(&z);
    let (h, k) = (across(dp), across(ddp));
    let hh = h.dot(&h);
    if hh <= 1e-12 * dp.dot(&dp) {
        return None;
    }
    Some(Vector2::new(
        z.dot(&h.cross(&k)) / (2.0 * hh),
        sv.dot(&dp) / sv.dot(&sv),
    ))
}

fn segment_distance(p: Vector2, a: Vector2, b: Vector2) -> f64 {
    segment_distance_squared(p, a, b).sqrt()
}

fn segment_distance_squared(p: Vector2, a: Vector2, b: Vector2) -> f64 {
    let d = b - a;
    let l2 = d.dot(&d);
    let q = if l2 <= 0.0 {
        p - a
    } else {
        let t = ((p - a).dot(&d) / l2).clamp(0.0, 1.0);
        p - (a + d * t)
    };
    q.dot(&q)
}

/// Segments hashed into the square cells their boxes touch, for the distance
/// from a point to the nearest of them.
struct SegmentGrid<'g> {
    segs: &'g [(Vector2, Vector2)],
    lo: Vector2,
    cell: f64,
    nx: usize,
    ny: usize,
    /// Cell `c` holds the segments `held[starts[c]..starts[c + 1]]`; empty
    /// with no cells.
    starts: Vec<usize>,
    held: Vec<u32>,
}

impl SegmentGrid<'_> {
    const MAX_SIDE: usize = 512;

    /// The most segments that are searched one by one, with no cells.
    const FEW: usize = 128;

    fn new(segs: &[(Vector2, Vector2)]) -> SegmentGrid<'_> {
        let empty = SegmentGrid {
            segs,
            lo: Vector2::ZERO,
            cell: 1.0,
            nx: 0,
            ny: 0,
            starts: Vec::new(),
            held: Vec::new(),
        };
        if segs.len() <= Self::FEW {
            return empty;
        }
        let ends = || segs.iter().flat_map(|&(a, b)| [a, b]);
        let lo = ends().fold(Vector2::new(f64::INFINITY, f64::INFINITY), |m, p| {
            Vector2::new(m.x.min(p.x), m.y.min(p.y))
        });
        let hi = ends().fold(lo, |m, p| Vector2::new(m.x.max(p.x), m.y.max(p.y)));
        let (w, h) = ((hi.x - lo.x).max(0.0), (hi.y - lo.y).max(0.0));
        if !(w.is_finite() && h.is_finite()) {
            return empty;
        }
        let even = (w * h / segs.len().max(1) as f64).sqrt();
        let cell = even.max(w.max(h) / Self::MAX_SIDE as f64);
        let cell = if cell > 0.0 && cell.is_finite() {
            cell
        } else {
            1.0
        };
        let side = |len: f64| ((len / cell) as usize + 1).min(Self::MAX_SIDE);
        let (nx, ny) = (side(w), side(h));
        let mut grid = SegmentGrid {
            segs,
            lo,
            cell,
            nx,
            ny,
            starts: vec![0; nx * ny + 1],
            held: Vec::new(),
        };
        let span = |g: &SegmentGrid, (a, b): (Vector2, Vector2)| {
            let (x0, y0) = g.cell_of(Vector2::new(a.x.min(b.x), a.y.min(b.y)));
            let (x1, y1) = g.cell_of(Vector2::new(a.x.max(b.x), a.y.max(b.y)));
            (x0, y0, x1, y1)
        };
        for &seg in segs {
            let (x0, y0, x1, y1) = span(&grid, seg);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    grid.starts[y * nx + x + 1] += 1;
                }
            }
        }
        for c in 0..nx * ny {
            grid.starts[c + 1] += grid.starts[c];
        }
        let mut fill: Vec<usize> = grid.starts[..nx * ny].to_vec();
        let mut held = vec![0; grid.starts[nx * ny]];
        for (i, &seg) in segs.iter().enumerate() {
            let (x0, y0, x1, y1) = span(&grid, seg);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let at = &mut fill[y * nx + x];
                    held[*at] = i as u32;
                    *at += 1;
                }
            }
        }
        grid.held = held;
        grid
    }

    fn cell_of(&self, p: Vector2) -> (usize, usize) {
        let at = |v: f64, n: usize| (v / self.cell).clamp(0.0, (n - 1) as f64) as usize;
        (at(p.x - self.lo.x, self.nx), at(p.y - self.lo.y, self.ny))
    }

    fn in_cell(&self, x: usize, y: usize) -> &[u32] {
        let c = y * self.nx + x;
        &self.held[self.starts[c]..self.starts[c + 1]]
    }

    /// The distance from `p` to the nearest segment, infinite when there is
    /// none.
    fn nearest(&self, p: Vector2) -> f64 {
        if self.starts.is_empty() {
            return self
                .segs
                .iter()
                .map(|&(a, b)| segment_distance_squared(p, a, b))
                .fold(f64::INFINITY, f64::min)
                .sqrt();
        }
        let (cx, cy) = self.cell_of(p);
        let mut best = f64::INFINITY;
        let visit = |x: usize, y: usize, best: &mut f64| {
            for &i in self.in_cell(x, y) {
                let (a, b) = self.segs[i as usize];
                *best = best.min(segment_distance(p, a, b));
            }
        };
        visit(cx, cy, &mut best);
        for r in 1..self.nx.max(self.ny) {
            // A cell in ring `r` or beyond lies at least `r − 1` cells from
            // `p`, wherever `p` is in its own cell.
            if best <= (r - 1) as f64 * self.cell {
                break;
            }
            let (x0, x1) = (cx.saturating_sub(r), (cx + r).min(self.nx - 1));
            let rows = [cy.checked_sub(r), Some(cy + r).filter(|&y| y < self.ny)];
            for y in rows.into_iter().flatten() {
                for x in x0..=x1 {
                    visit(x, y, &mut best);
                }
            }
            let (y0, y1) = ((cy + 1).saturating_sub(r), (cy + r - 1).min(self.ny - 1));
            let cols = [cx.checked_sub(r), Some(cx + r).filter(|&x| x < self.nx)];
            for x in cols.into_iter().flatten() {
                for y in y0..=y1 {
                    visit(x, y, &mut best);
                }
            }
        }
        best
    }
}

fn angle(a: Vector2, b: Vector2) -> f64 {
    a.perp_dot(&b).atan2(a.dot(&b))
}

/// The chords a trim's winding is read from: one for a trim that is a line
/// in the parameter plane, the steps of its polyline otherwise.
fn chords_of<'s>(tr: &Trim, samples: &'s [Vector2], ends: &'s mut [Vector2; 2]) -> &'s [Vector2] {
    match tr.straight() {
        Some(two) => {
            *ends = two;
            ends
        }
        None => samples,
    }
}

/// The parameters [`chords_of`] run between.
fn chord_ends<'s>(tr: &Trim, marks: &'s [f64], ends: &'s mut [f64; 2]) -> &'s [f64] {
    if tr.straight().is_some() {
        *ends = [tr.param(0.0), tr.param(1.0)];
        return ends;
    }
    marks
}

/// Where the trim itself passes at the middle of its chord from `a` to `b`,
/// and how far it stands off the chord: there, and for a spline a quarter of
/// the way from either end as well, since a cubic may cross its chord at the
/// middle. What a cubic in the plane does over the chord follows from two of
/// the three: it stands off no more than 1.2 times the most of them.
fn arc_of(
    s: &AnalyticSurface,
    tr: &Trim,
    (ta, a): (f64, Vector2),
    (tb, b): (f64, Vector2),
) -> (Vector2, f64) {
    let mid = (a + b) * 0.5;
    let m = tr.uv(s, 0.5 * (ta + tb), mid);
    let mut dev = m.distance(&mid);
    if tr.curve.as_ref().is_some_and(TrimCurve::is_spline) {
        for f in [0.25, 0.75] {
            let on = a + (b - a) * f;
            dev = dev.max(tr.uv(s, ta + (tb - ta) * f, on).distance(&on));
        }
    }
    (m, dev)
}

/// [`arc_of`] each of the trim's [`chords_of`].
fn chord_arcs(
    s: &AnalyticSurface,
    tr: &Trim,
    marks: &[f64],
    samples: &[Vector2],
) -> Vec<(Vector2, f64)> {
    let (mut ends, mut at) = ([Vector2::ZERO; 2], [0.0; 2]);
    let pts = chords_of(tr, samples, &mut ends);
    let ts = chord_ends(tr, marks, &mut at);
    (1..pts.len())
        .map(|i| arc_of(s, tr, (ts[i - 1], pts[i - 1]), (ts[i], pts[i])))
        .collect()
}

/// The deepest a chord is halved before it stands in for its arc.
const MAX_DEPTH: u32 = 48;

/// The angle the trim sweeps as seen from `q`, exactly: each chord stands in
/// for its arc only once the arc lies well clear of `q`; and `clear` brought
/// down to how far `q` stands clear of the trim (each chord's distance less
/// four times what its arc stands off it, [`arc_of`]).
fn trim_angle_clear(
    s: &AnalyticSurface,
    tr: &Trim,
    (marks, samples): (&[f64], &[Vector2]),
    arcs: &[(Vector2, f64)],
    q: Vector2,
    clear: &mut f64,
) -> f64 {
    /// The chord from `a` to `b`, whose arc passes through `m` at its middle
    /// and stands off it by `dev`.
    #[allow(clippy::too_many_arguments)]
    fn rec(
        s: &AnalyticSurface,
        tr: &Trim,
        q: Vector2,
        (ta, a): (f64, Vector2),
        (tb, b): (f64, Vector2),
        (m, dev): (Vector2, f64),
        depth: u32,
        clear: &mut f64,
    ) -> f64 {
        let tm = 0.5 * (ta + tb);
        let mid = (a + b) * 0.5;
        let d = segment_distance(q, a, b);
        if depth >= MAX_DEPTH || dev * 4.0 < d || dev <= 1e-15 * (1.0 + mid.magnitude()) {
            // Halved that far, a chord is where the image jumps (a curve
            // through a sphere's pole), and nothing stands off it.
            let jumps = depth >= MAX_DEPTH;
            *clear = clear.min(if jumps { d } else { d - 4.0 * dev });
            return angle(a - q, b - q);
        }
        let mut half = |(t0, p0): (f64, Vector2), (t1, p1): (f64, Vector2)| {
            let arc = arc_of(s, tr, (t0, p0), (t1, p1));
            rec(s, tr, q, (t0, p0), (t1, p1), arc, depth + 1, clear)
        };
        half((ta, a), (tm, m)) + half((tm, m), (tb, b))
    }
    let (mut ends, mut at) = ([Vector2::ZERO; 2], [0.0; 2]);
    let pts = chords_of(tr, samples, &mut ends);
    let ts = chord_ends(tr, marks, &mut at);
    let mut sum = 0.0;
    for (i, &arc) in arcs.iter().enumerate() {
        let (a, b) = ((ts[i], pts[i]), (ts[i + 1], pts[i + 1]));
        sum += rec(s, tr, q, a, b, arc, 0, clear);
    }
    sum
}

/// What part of a face's boundary a point lies on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnBoundary {
    /// An edge, running in this unit direction with the face's loops.
    Edge(Vector3),
    /// Where pieces of the boundary meet at an angle, or a singular pole.
    Corner,
}

/// Where a point lies relative to a face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Where {
    /// Off the face: off its surface, or outside its loops.
    Outside,
    /// Within the tolerance of a boundary curve.
    Boundary,
    /// Inside, at these parameters.
    Inside(Vector2),
}

/// How far `surface` carries a unit step of each parameter at the middle of
/// the window from `lo` to `hi`.
fn scale_over(surface: &AnalyticSurface, lo: Vector2, hi: Vector2) -> Vector2 {
    let (_, su, sv) = surface.d1((lo + hi) * 0.5);
    Vector2::new(su.magnitude().max(1e-12), sv.magnitude().max(1e-12))
}

/// A face's trimmed domain on its surface.
#[derive(Clone, Debug)]
pub(crate) struct Domain<'a> {
    pub surface: AnalyticSurface,
    /// Whether the face's outward normal is against the surface's natural
    /// normal.
    pub reversed: bool,
    /// Whether the model's loops run with the face on their right, seen from
    /// outside.
    pub against: bool,
    /// Each loop's trims, the face on their left in the parameter plane.
    pub loops: Vec<Vec<Trim<'a>>>,
    /// The joints of its loops the model leaves open wider than it may
    /// anywhere the face is cut.
    pub joints: Vec<Joint>,
    pub lo: Vector2,
    pub hi: Vector2,
    boxes: Vec<Vec<(Point3, Point3)>>,
    /// Each trim's [`Trim::marks`], and its polyline through them.
    samples: Vec<Vec<(Vec<f64>, Vec<Vector2>)>>,
    /// Each trim's [`chord_arcs`], worked out at the first winding asked for.
    arcs: OnceLock<Vec<Vec<Vec<(Vector2, f64)>>>>,
    /// [`Domain::past_samples`], worked out with the first image asked for.
    past: OnceLock<f64>,
}

/// A joint of a face's loop whose two edges end apart.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Joint {
    /// The ends of the edge before it and the edge after.
    pub ends: [Point3; 2],
    pub gap: f64,
    /// The loop, and the edge before the joint by its place in it.
    pub lp: usize,
    pub trim: usize,
}

/// How far a seam's or a pole's segment moves a point's image off it, as a
/// fraction of `LINEAR` in space.
const NUDGE: f64 = 1e-2;

/// How near a whole number of turns the winding about a point off every
/// trim is: the halving makes it exact to rounding, while a point on a
/// seam's segment reads half a turn and one at a seam's corner with a pole a
/// quarter.
const WHOLE: f64 = 1e-6;

impl<'a> Domain<'a> {
    pub(crate) fn new(surface: AnalyticSurface, reversed: bool, loops: Vec<Vec<Trim<'a>>>) -> Self {
        let sampled = |tr: &Trim| {
            let marks = tr.marks();
            let points = tr.polyline_at(&surface, &marks);
            (marks, points)
        };
        let samples: Vec<Vec<(Vec<f64>, Vec<Vector2>)>> = loops
            .iter()
            .map(|l| l.iter().map(sampled).collect())
            .collect();
        let boxes = loops
            .iter()
            .map(|l| l.iter().map(Trim::bbox).collect())
            .collect();
        let (mut lo, mut hi) = (
            Vector2::new(f64::INFINITY, f64::INFINITY),
            Vector2::new(f64::NEG_INFINITY, f64::NEG_INFINITY),
        );
        for &p in samples.iter().flatten().flat_map(|(_, points)| points) {
            lo = Vector2::new(lo.x.min(p.x), lo.y.min(p.y));
            hi = Vector2::new(hi.x.max(p.x), hi.y.max(p.y));
        }
        Domain {
            surface,
            reversed,
            against: false,
            joints: Vec::new(),
            loops,
            lo,
            hi,
            boxes,
            samples,
            arcs: OnceLock::new(),
            past: OnceLock::new(),
        }
    }

    /// The widest tolerance of any trim.
    pub(crate) fn widest(&self) -> f64 {
        self.trims().map(|t| t.tol).fold(tol::LINEAR, f64::max)
    }

    pub(crate) fn trims(&self) -> impl Iterator<Item = &Trim<'a>> {
        self.loops.iter().flatten()
    }

    /// Each loop's trims' arcs.
    fn arcs(&self) -> &Vec<Vec<Vec<(Vector2, f64)>>> {
        self.arcs.get_or_init(|| {
            self.loops
                .iter()
                .zip(&self.samples)
                .map(|(l, samples)| {
                    l.iter()
                        .zip(samples)
                        .map(|(tr, (marks, pl))| chord_arcs(&self.surface, tr, marks, pl))
                        .collect()
                })
                .collect()
        })
    }

    /// The winding of the loops about `uv` in turns, unrounded, and a radius
    /// about `uv` within which no trim passes.
    pub(crate) fn turns_clear(&self, uv: Vector2) -> (f64, f64) {
        let mut clear = f64::INFINITY;
        let total: f64 = self
            .trims()
            .zip(self.samples.iter().flatten())
            .zip(self.arcs().iter().flatten())
            .map(|((tr, (marks, pl)), arcs)| {
                trim_angle_clear(&self.surface, tr, (marks, pl), arcs, uv, &mut clear)
            })
            .sum();
        (total / TAU, (0.5 * clear).max(0.0))
    }

    /// The winding number of the loops about `uv`.
    pub(crate) fn winding(&self, uv: Vector2) -> i64 {
        self.turns_clear(uv).0.round() as i64
    }

    /// Whether `p` lies in the face: off its surface or outside its loops,
    /// on a boundary curve (within the tolerance), or inside at `uv`.
    pub(crate) fn locate(&self, p: Point3) -> Where {
        let uv = self.surface.project(p);
        let off = self.surface.eval(uv).distance(&p);
        if off > self.widest() {
            return Where::Outside;
        }
        if self.on_boundary(p) {
            return Where::Boundary;
        }
        if off > tol::LINEAR {
            return Where::Outside;
        }
        self.inside_image(uv).map_or(Where::Outside, Where::Inside)
    }

    /// [`Domain::locate`] for the surface's point at `uv`.
    pub(crate) fn locate_uv(&self, uv: Vector2) -> Where {
        let p = self.surface.eval(uv);
        if self.on_boundary(p) {
            return Where::Boundary;
        }
        self.inside_image(uv).map_or(Where::Outside, Where::Inside)
    }

    /// The image of `uv`, moved by whole periods, that the loops enclose:
    /// the point is the face's where the windings about all its images in
    /// the window sum to other than zero. An image lying on a seam's or a
    /// pole's segment, where the winding is not defined, is first moved off
    /// it along the surface by [`NUDGE`] of the tolerance ([`Domain::nudges`]):
    /// the face lies on both sides of a seam, and round a pole.
    pub(crate) fn inside_image(&self, uv: Vector2) -> Option<Vector2> {
        // An image off every trim has a winding of whole turns to rounding,
        // and a clearance; one on a seam's or a pole's segment has none, and
        // reads half a turn, a quarter at a corner, or (the sign of a zero
        // deciding) a whole one.
        let whole = |turns: &[(Vector2, f64, f64)]| {
            turns.iter().all(|t| {
                t.2 > 1e-13 * (1.0 + t.0.magnitude()) && (t.1 - t.1.round()).abs() <= WHOLE
            })
        };
        let mut turns = self.image_turns(uv);
        if !whole(&turns) {
            if let Some(t) = self
                .nudges(uv)
                .into_iter()
                .map(|q| self.image_turns(q))
                .find(|t| whole(t))
            {
                turns = t;
            }
        }
        let total: i64 = turns.iter().map(|t| t.1.round() as i64).sum();
        if total == 0 {
            return None;
        }
        turns
            .into_iter()
            .find(|t| (t.1.round() as i64).signum() == total.signum())
            .map(|t| t.0)
    }

    /// Each image of `uv` in the window, with the loops' winding about it in
    /// turns, unrounded, and its clearance from the trims.
    fn image_turns(&self, uv: Vector2) -> Vec<(Vector2, f64, f64)> {
        self.images(uv)
            .into_iter()
            .map(|c| {
                let (t, clear) = self.turns_clear(c);
                (c, t, clear)
            })
            .collect()
    }

    /// The points [`NUDGE`] of the tolerance from `uv` along the surface,
    /// along each parameter and both together, that stay on the surface's
    /// range: where an image of `uv` lies on a seam's or a pole's segment
    /// (its winding half way between whole turns), one of them lies off
    /// every such segment.
    fn nudges(&self, uv: Vector2) -> Vec<Vector2> {
        let (_, su, sv) = self.surface.d1(uv);
        let du = (NUDGE * tol::LINEAR / su.magnitude().max(1e-300)).min(1e-6);
        let dv = (NUDGE * tol::LINEAR / sv.magnitude().max(1e-300)).min(1e-6);
        let (vlo, vhi) = self.surface.v_range();
        let mut out = Vec::with_capacity(8);
        for (a, b) in [
            (1.0, 0.0),
            (-1.0, 0.0),
            (0.0, 1.0),
            (0.0, -1.0),
            (1.0, 1.0),
            (-1.0, 1.0),
            (1.0, -1.0),
            (-1.0, -1.0),
        ] {
            let q = uv + Vector2::new(a * du, b * dv);
            if q.y >= vlo && q.y <= vhi {
                out.push(q);
            }
        }
        out
    }

    /// How far a trim may run past the box of its samples, in the parameter
    /// plane: four times what one stands off a chord of them where it is read
    /// ([`arc_of`]).
    fn past_samples(&self) -> f64 {
        *self.past.get_or_init(|| {
            let arcs = self.arcs().iter().flatten().flatten();
            arcs.map(|(_, off)| 4.0 * off)
                .filter(|d| d.is_finite())
                .fold(0.0, f64::max)
        })
    }

    /// `uv` and its images a whole number of periods away within the
    /// domain's parameter window: the box of the trims' samples, and as far
    /// past it as a trim runs. (A hole in a rod's wall reached half a degree
    /// past its samples; a point there was not asked for its image beside
    /// the hole, and read inside the face.)
    fn images(&self, uv: Vector2) -> Vec<Vector2> {
        let past = self.past_samples();
        let images = |x: f64, lo: f64, hi: f64, period: Option<f64>| -> Vec<f64> {
            let Some(p) = period else { return vec![x] };
            let eps = 1e-9 * p + past.min(0.5 * p);
            let first = x + ((lo - eps - x) / p).ceil() * p;
            let mut all = Vec::new();
            let mut c = first;
            while c <= hi + eps && (all.len() as f64) < MOST_TURNS + 2.0 {
                all.push(c);
                c += p;
            }
            if all.is_empty() {
                let mid = 0.5 * (lo + hi);
                vec![x + ((mid - x) / p).round() * p]
            } else {
                all
            }
        };
        let us = images(uv.x, self.lo.x, self.hi.x, self.surface.u_period());
        let vs = images(uv.y, self.lo.y, self.hi.y, self.surface.v_period());
        us.iter()
            .flat_map(|&u| vs.iter().map(move |&v| Vector2::new(u, v)))
            .collect()
    }

    /// Whether `p` lies within the tolerance of a boundary trim (a seam, or a
    /// smooth pole, is not boundary).
    pub(crate) fn on_boundary(&self, p: Point3) -> bool {
        self.loops.iter().zip(&self.boxes).any(|(l, boxes)| {
            l.iter()
                .zip(boxes)
                .any(|(tr, bb)| tr.bounds() && near_box(p, bb, tr.tol) && tr.distance(p) <= tr.tol)
        })
    }

    /// The surface's outward normal at `uv`.
    pub(crate) fn outward(&self, uv: Vector2) -> Vector3 {
        let n = self.surface.normal_at(uv);
        if self.reversed {
            -n
        } else {
            n
        }
    }

    /// What of the boundary `p` lies on, within the tolerance; `None` where
    /// it lies on none.
    pub(crate) fn boundary_at(&self, p: Point3) -> Option<OnBoundary> {
        let mut found: Option<Vector3> = None;
        for (l, boxes) in self.loops.iter().zip(&self.boxes) {
            for (tr, bb) in l.iter().zip(boxes) {
                if !tr.bounds() || !near_box(p, bb, tr.tol) || tr.distance(p) > tr.tol {
                    continue;
                }
                let Some(c) = tr.curve.as_ref() else {
                    return Some(OnBoundary::Corner);
                };
                let (lo, hi) = (tr.t0.min(tr.t1), tr.t0.max(tr.t1));
                let d = c.d1(c.nearest(p, lo, hi).1);
                let Some(d) = unit(if tr.t1 >= tr.t0 { d } else { -d }) else {
                    return Some(OnBoundary::Corner);
                };
                match found {
                    None => found = Some(d),
                    Some(f) if f.cross(&d).magnitude() > tol::TANGENT || f.dot(&d) < 0.0 => {
                        return Some(OnBoundary::Corner);
                    }
                    Some(_) => {}
                }
            }
        }
        found.map(OnBoundary::Edge)
    }

    /// Parameter-plane scale: lengths along `u` and `v` per unit parameter
    /// near the middle.
    pub(crate) fn scale(&self) -> Vector2 {
        scale_over(&self.surface, self.lo, self.hi)
    }

    /// The loops as parameter-plane polygons.
    pub(crate) fn polygons(&self, per_trim: usize) -> Vec<Vec<Vector2>> {
        self.loops
            .iter()
            .map(|l| {
                let mut pts = Vec::new();
                for tr in l {
                    let n = match tr.map {
                        UvMap::Affine { .. } => 1,
                        UvMap::Projected => per_trim,
                    };
                    let pl = tr.polyline(&self.surface, n);
                    pts.extend_from_slice(&pl[..pl.len() - 1]);
                }
                pts
            })
            .collect()
    }

    /// A point well inside the domain: the candidate on a grid of scan lines
    /// farthest from the boundary that the exact winding number confirms is
    /// inside.
    pub(crate) fn interior_point(&self) -> Option<Vector2> {
        self.candidates()
            .into_iter()
            .find(|&c| self.winding(c) != 0)
            .or_else(|| self.interior_point_from_boundary())
    }

    /// The points [`Domain::interior_point`] tries, farthest from the
    /// boundary first.
    pub(crate) fn candidates(&self) -> Vec<Vector2> {
        let polys = self.polygons(48);
        let sc = self.scale();
        let scaled = |p: Vector2| Vector2::new(p.x * sc.x, p.y * sc.y);
        let segs: Vec<(Vector2, Vector2)> = polys
            .iter()
            .flat_map(|poly| (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()])))
            .collect();
        let lengths: Vec<(Vector2, Vector2)> =
            segs.iter().map(|&(a, b)| (scaled(a), scaled(b))).collect();
        let grid = SegmentGrid::new(&lengths);
        let clearance = |p: Vector2| grid.nearest(scaled(p));
        let cands = scan_candidates(&segs, self.lo, self.hi);
        let mut scored: Vec<(f64, Vector2)> =
            cands.into_iter().map(|c| (clearance(c), c)).collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored.into_iter().take(8).map(|(_, c)| c).collect()
    }

    /// An interior point found from the exact boundary rather than its
    /// polygon, for a domain thinner than the polygon's sagitta: from the
    /// middle of each trim, the deepest point along its normal that the exact
    /// winding number places inside.
    pub(crate) fn interior_point_from_boundary(&self) -> Option<Vector2> {
        let (sc, extent) = self.reach_extent();
        let mut best: Option<(f64, Vector2)> = None;
        for tr in self.trims() {
            let Some((m, dirs)) = self.normals_at_middle(tr, sc) else {
                continue;
            };
            for dir in dirs {
                let at = |s: f64| m + dir * s;
                let Some(s) = self.first_inside(&at, extent) else {
                    continue;
                };
                let (mut lo, mut hi) = (s, (2.0 * s).min(extent));
                if self.winding(at(hi)) != 0 {
                    lo = hi;
                } else {
                    for _ in 0..40 {
                        let mid = 0.5 * (lo + hi);
                        if self.winding(at(mid)) != 0 {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                }
                let depth = 0.5 * lo;
                let c = at(if self.winding(at(depth)) != 0 {
                    depth
                } else {
                    s
                });
                if best.is_none_or(|(d, _)| depth > d) {
                    best = Some((depth, c));
                }
            }
        }
        best.map(|(_, c)| c)
    }

    /// The parameter-plane scale and the domain's diagonal in true lengths.
    fn reach_extent(&self) -> (Vector2, f64) {
        let sc = self.scale();
        let extent = ((self.hi.x - self.lo.x) * sc.x).hypot((self.hi.y - self.lo.y) * sc.y);
        (sc, extent)
    }

    /// The middle of `tr` and its two normals there, in true lengths mapped
    /// back to parameters; `None` where its chord there has no length.
    fn normals_at_middle(&self, tr: &Trim, sc: Vector2) -> Option<(Vector2, [Vector2; 2])> {
        let pl = tr.polyline(&self.surface, 16);
        let (m, a, b) = (pl[8], pl[7], pl[9]);
        let t = Vector2::new((b.x - a.x) * sc.x, (b.y - a.y) * sc.y);
        let n = t.magnitude();
        if n <= 0.0 {
            return None;
        }
        let t = t * (1.0 / n);
        let dir = |side: f64| Vector2::new(-t.y * side / sc.x, t.x * side / sc.y);
        Some((m, [dir(1.0), dir(-1.0)]))
    }

    /// The first of the steps half the extent, a quarter, … down to a
    /// millionth of the tolerance at which `at` is inside.
    fn first_inside(&self, at: &dyn Fn(f64) -> Vector2, extent: f64) -> Option<f64> {
        let mut s = 0.5 * extent;
        while s > 1e-6 * tol::LINEAR && self.winding(at(s)) == 0 {
            s *= 0.5;
        }
        (s.is_nan() || s > 1e-6 * tol::LINEAR).then_some(s)
    }
}

/// Whether `p` lies within `t` of the box `bb`.
fn near_box(p: Point3, bb: &(Point3, Point3), t: f64) -> bool {
    let (lo, hi) = bb;
    p.x >= lo.x - t
        && p.x <= hi.x + t
        && p.y >= lo.y - t
        && p.y <= hi.y + t
        && p.z >= lo.z - t
        && p.z <= hi.z + t
}

/// The middles of the spans inside the polygon `segs` along 17 scan lines
/// across each axis of the box from `lo` to `hi`.
fn scan_candidates(segs: &[(Vector2, Vector2)], lo: Vector2, hi: Vector2) -> Vec<Vector2> {
    let mut cands: Vec<Vector2> = Vec::new();
    const N: usize = 17;
    let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); N];
    for axis in 0..2 {
        let (lo, hi) = if axis == 0 {
            (lo.y, hi.y)
        } else {
            (lo.x, hi.x)
        };
        let levels: [f64; N] = std::array::from_fn(|k| {
            let f = (k as f64 + 0.5 + 0.1234 * (k % 3) as f64) / (N as f64 + 0.5);
            lo + (hi - lo) * f
        });
        for list in &mut crossings {
            list.clear();
        }
        for &(a, b) in segs {
            let (ay, by, ax, bx) = if axis == 0 {
                (a.y, b.y, a.x, b.x)
            } else {
                (a.x, b.x, a.y, b.y)
            };
            for (k, &level) in levels.iter().enumerate() {
                if (ay <= level) != (by <= level) {
                    crossings[k].push(ax + (bx - ax) * (level - ay) / (by - ay));
                }
            }
        }
        for (k, xs) in crossings.iter_mut().enumerate() {
            let level = levels[k];
            xs.sort_by(f64::total_cmp);
            for w in xs.chunks(2) {
                if w.len() == 2 {
                    let m = 0.5 * (w[0] + w[1]);
                    cands.push(if axis == 0 {
                        Vector2::new(m, level)
                    } else {
                        Vector2::new(level, m)
                    });
                }
            }
        }
    }
    cands
}

/// The signed area of a closed polygon, positive counter-clockwise.
pub(crate) fn polygon_area(p: &[Vector2]) -> f64 {
    (0..p.len())
        .map(|i| p[i].perp_dot(&p[(i + 1) % p.len()]))
        .sum::<f64>()
        * 0.5
}

/// The deepest [`continue_image`] halves a step.
const CONTINUE_DEPTH: u32 = 60;

/// The parameter-plane image of `tr` at `t1`, continued from `hint`, its image
/// at `t0`. A periodic parameter continues to the image nearest the last one,
/// which is the curve's own only while the step turns it by well under half
/// a period; beside a pole a short step can turn it by more than half, so
/// such a step is halved until each part turns it by under a quarter; a step
/// through the pole itself, which cannot be halved further, keeps the image
/// it lands on. `u` is halved for only with `halve_u`; a torus's tube angle
/// always is.
pub(crate) fn continue_image(
    tr: &Trim,
    s: &AnalyticSurface,
    (t0, t1): (f64, f64),
    hint: Vector2,
    halve_u: bool,
    depth: u32,
) -> Vector2 {
    let uv = tr.uv(s, t1, hint);
    let jumps = |per: Option<f64>, d: f64| per.is_some_and(|p| d.abs() > 0.25 * p);
    let turned =
        (halve_u && jumps(s.u_period(), uv.x - hint.x)) || jumps(s.v_period(), uv.y - hint.y);
    let mid = 0.5 * (t0 + t1);
    if !turned || mid == t0 || mid == t1 || depth >= CONTINUE_DEPTH {
        return uv;
    }
    let h = continue_image(tr, s, (t0, mid), hint, halve_u, depth + 1);
    continue_image(tr, s, (mid, t1), h, halve_u, depth + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::NurbsCurve;
    use std::sync::Arc;

    /// A face of the plane z = 0 whose one edge is the closed cubic spline
    /// through these control points, a piece to each three of them.
    fn turns_about(points: &[[f64; 2]], ends: &[f64], at: [f64; 2]) -> i64 {
        let mut knots = vec![ends[0]; 4];
        ends[1..].iter().for_each(|&k| knots.extend([k; 3]));
        knots.push(ends[ends.len() - 1]);
        let points: Vec<Point3> = points
            .iter()
            .map(|p| Point3::new(p[0], p[1], 0.0))
            .collect();
        let start = Vector2::new(points[0].x, points[0].y);
        let weights = vec![1.0; points.len()];
        let curve = NurbsCurve::new(3, points, weights, knots).unwrap();
        let edge = Arc::new(super::super::edge_curve::EdgeCurve::read(&curve).unwrap());
        let trim = Trim {
            piece: 0,
            forward: true,
            curve: Some(TrimCurve::Edge(edge)),
            pole: Point3::ZERO,
            t0: ends[0],
            t1: ends[ends.len() - 1],
            map: UvMap::Projected,
            uv0: start,
            uv1: start,
            v0: 0,
            v1: 0,
            kind: TrimKind::Edge,
            tol: tol::LINEAR,
        };
        let plane = AnalyticSurface::Plane {
            frame: super::super::surface::Frame {
                origin: Point3::ZERO,
                x: Vector3::X,
                y: Vector3::Y,
                z: Vector3::Z,
            },
        };
        Domain::new(plane, false, vec![vec![trim]])
            .winding(Vector2::new(at[0], at[1]))
            .abs()
    }

    /// The control points between `corners` for straight pieces.
    fn straight(corners: &[[f64; 2]]) -> Vec<[f64; 2]> {
        corners
            .windows(2)
            .flat_map(|w| {
                let at = |f: f64| [0, 1].map(|i| w[0][i] + (w[1][i] - w[0][i]) * f);
                [at(1.0 / 3.0), at(2.0 / 3.0), w[1]]
            })
            .collect()
    }

    /// A square with a notch in its foot that takes a hundredth of the
    /// spline's range.
    #[test]
    fn a_short_piece_of_a_long_spline_is_seen() {
        let corners = [
            [0.0, 0.0],
            [4.0, 0.0],
            [4.0, 8.0],
            [6.0, 8.0],
            [6.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [0.0, 10.0],
            [0.0, 0.0],
        ];
        let mut points = vec![corners[0]];
        points.extend(straight(&corners));
        let ends = [0.0, 1.02, 1.04, 1.06, 1.08, 2.0, 3.0, 4.0, 5.0];
        for (at, turns) in [
            ([5.0, 4.0], 0),
            ([5.0, 9.0], 1),
            ([2.0, 4.0], 1),
            ([5.0, -1.0], 0),
        ] {
            assert_eq!(turns_about(&points, &ends, at), turns, "{at:?}");
        }
    }

    /// `y = 80 x (x - 1/4) (x - 1/2)`: over the first half of the piece it
    /// crosses its chord at the middle, and stands off it either side.
    #[test]
    fn a_cubic_that_crosses_its_chord_is_seen() {
        let mut points = vec![[0.0, 0.0]];
        points.extend([
            [1.0 / 3.0, 10.0 / 3.0],
            [2.0 / 3.0, -40.0 / 3.0],
            [1.0, 30.0],
        ]);
        points.extend(straight(&[
            [1.0, 30.0],
            [5.0, 30.0],
            [5.0, -5.0],
            [0.0, -5.0],
            [0.0, 0.0],
        ]));
        let ends = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let y = |x: f64| 80.0 * x * (x - 0.25) * (x - 0.5);
        for x in [0.05, 0.106, 0.2, 0.3, 0.394, 0.45, 0.7] {
            for by in [-0.3, -0.03, 0.03, 0.3] {
                let turns = turns_about(&points, &ends, [x, y(x) + by]);
                assert_eq!(turns, i64::from(by < 0.0), "{x} {by}");
            }
        }
    }
}
