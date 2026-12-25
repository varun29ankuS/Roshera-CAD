//! Splitting a face by cuts: the face's boundary pieces and both directions
//! of every cut form a graph drawn in the face's chart ([`super::chart`]),
//! whose regions, traced with the face's material on the left, are the
//! pieces of the face. Each region is an outer loop and the holes it holds,
//! nested by area: a hole goes to the smallest region round it, so an island
//! inside a hole and a hole inside that island each land in the right
//! region. On a closed surface's chart (a sphere's) the holes no region
//! holds are the holes of the one unbounded region, which holds the chart's
//! pole.
//!
//! A graph node is a pool vertex. A straight piece on a plane is the segment
//! between its two vertices' images, so its departure is exact and a loop's
//! area is the shoelace sum of its vertices, as in phase P3c. A curved piece
//! is drawn by its image sampled along it ([`Geometry::image`]); it leaves a
//! node in the direction of its chord to its point a short way along, and
//! two pieces leaving along one tangent are ordered by their chords a little
//! further along (springrep's bends). The turn rule keeps springrep's shape:
//! the first departure clockwise from the arrival's way back.
//!
//! Ported from springrep `src/boolean/arrange.rs` (`split_sampled`,
//! `node_ids`, `without_spikes`, `retraces`, `clockwise_turn`, the dead-end
//! pruning, cycle tracing, area signs, hole hosting, chords and bends at
//! tangent departures) and `src/boolean/domain.rs` (`polygon_area`,
//! `scan_candidates`) (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft,
//! Inc.). See `geometry-engine/NOTICE`.
//!
//! Left out: springrep's parameter-plane images with seams and the nodes a
//! vertex has at several images (the charts here have no seam), its sampler
//! and `swept_area`. Slits (contacts that end inside a face) are not kept:
//! each touching body keeps its own copy of a contact, so a cut with a dead
//! end bounds nothing here and is pruned.

// Reason: half-edges, nodes and cycles are indexed by positions bounded by
// their own lengths, built together in `split`.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;
use std::f64::consts::TAU;

use crate::math::Vector2;

/// A directed use of a piece, from one pool vertex to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Half {
    /// The piece, by its index in the split.
    pub piece: usize,
    /// The pool vertex it leaves.
    pub from: usize,
    /// The pool vertex it reaches.
    pub to: usize,
    /// Whether it runs along the piece's parameter: the only way to tell
    /// the two directions of a piece that starts and ends at one vertex (a
    /// whole circle).
    pub fwd: bool,
}

impl Half {
    /// The same piece the other way.
    pub(crate) fn reversed(self) -> Half {
        Half {
            piece: self.piece,
            from: self.to,
            to: self.from,
            fwd: !self.fwd,
        }
    }
}

/// A region of a face: its loops, the outer one first; in the unbounded
/// region of a closed surface's chart, holes only.
pub(crate) type Region = Vec<Vec<Half>>;

/// How a face's chart draws its half-edges.
pub(crate) trait Geometry {
    /// The half's image from its start to its end, both included.
    fn image(&self, h: &Half) -> Vec<Vector2>;
    /// The angle the half leaves its start at, and the angle of its chord a
    /// little further along, which orders two that leave along one tangent.
    fn leave(&self, h: &Half) -> (f64, f64);
}

/// Straight pieces between vertices whose images `at` gives: phase P3c's
/// planar faces.
pub(crate) struct Straight<'a>(pub &'a dyn Fn(usize) -> Vector2);

impl Geometry for Straight<'_> {
    fn image(&self, h: &Half) -> Vec<Vector2> {
        vec![(self.0)(h.from), (self.0)(h.to)]
    }

    fn leave(&self, h: &Half) -> (f64, f64) {
        let (p, q) = ((self.0)(h.from), (self.0)(h.to));
        let a = direction_angle(Vector2::new(q.x - p.x, q.y - p.y)).unwrap_or(0.0);
        (a, a)
    }
}

/// Why a face's graph could not be traced into regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrangeError {
    /// A cycle met a half-edge another cycle already took.
    NotClosed,
    /// A half-edge reaches a node with no way on.
    DeadEnd,
    /// A hole lies in no region.
    Unhosted,
}

impl ArrangeError {
    pub(crate) fn what(self) -> &'static str {
        match self {
            ArrangeError::NotClosed => "a region's boundary does not close",
            ArrangeError::DeadEnd => "a boundary ends at a node with no way on",
            ArrangeError::Unhosted => "a hole lies in no region",
        }
    }
}

/// `a` in `[0, 2π)`.
pub(crate) fn wrap_angle(a: f64) -> f64 {
    let w = a.rem_euclid(TAU);
    if w >= TAU {
        0.0
    } else {
        w
    }
}

/// The direction of `d` as an angle in `[0, 2π)`, `None` for a zero vector.
pub(crate) fn direction_angle(d: Vector2) -> Option<f64> {
    (d.x != 0.0 || d.y != 0.0).then(|| wrap_angle(d.y.atan2(d.x)))
}

/// The clockwise turn from the arrival's way back, at angle `back`, to a
/// departure at angle `c`, in `(0, 2π]`: the departure met first turning
/// clockwise from the way back keeps the region on the left the smallest.
pub(crate) fn clockwise_turn(back: f64, c: f64) -> f64 {
    let d = wrap_angle(back - c);
    if d == 0.0 {
        TAU
    } else {
        d
    }
}

/// Twice the signed area of a closed polygon, `Σ x_i y_{i+1} − x_{i+1} y_i`,
/// halved: positive counter-clockwise.
pub(crate) fn polygon_area(p: &[Vector2]) -> f64 {
    let n = p.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        s += a.x * b.y - a.y * b.x;
    }
    0.5 * s
}

/// Whether `q` lies inside the closed polygon `p`, by the crossing number of
/// a ray along `+x`.
pub(crate) fn inside_polygon(p: &[Vector2], q: Vector2) -> bool {
    let n = p.len();
    let mut inside = false;
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        if (a.y > q.y) != (b.y > q.y) {
            let x = a.x + (q.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if q.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// The distance from `q` to the segment `a b`.
pub(crate) fn segment_distance(q: Vector2, a: Vector2, b: Vector2) -> f64 {
    let ab = Vector2::new(b.x - a.x, b.y - a.y);
    let aq = Vector2::new(q.x - a.x, q.y - a.y);
    let len2 = ab.x * ab.x + ab.y * ab.y;
    let t = if len2 > 0.0 {
        ((aq.x * ab.x + aq.y * ab.y) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (dx, dy) = (aq.x - ab.x * t, aq.y - ab.y * t);
    (dx * dx + dy * dy).sqrt()
}

/// A point well inside the region whose loops are `loops` (each closed, the
/// region on their left), and its distance from the nearest loop: of the
/// midpoints of the inside stretches of scan lines run halfway between the
/// loops' vertex heights (springrep's `scan_candidates`), the one farthest
/// from every loop. `None` where no scan line finds an inside stretch.
pub(crate) fn interior_point(loops: &[Vec<Vector2>]) -> Option<(Vector2, f64)> {
    interior_points(loops).into_iter().next()
}

/// Every candidate [`interior_point`] weighs, farthest from the loops first
/// (of two as far, the one met first), for a caller whose first choice
/// proves ambiguous.
pub(crate) fn interior_points(loops: &[Vec<Vector2>]) -> Vec<(Vector2, f64)> {
    let mut ys: Vec<f64> = loops.iter().flatten().map(|p| p.y).collect();
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    if ys.len() < 2 {
        return Vec::new();
    }
    // At most this many scan lines, spread over the heights.
    const LINES: usize = 48;
    let gaps = ys.len() - 1;
    let step = gaps.div_ceil(LINES).max(1);
    let mut found: Vec<(Vector2, f64)> = Vec::new();
    let clearance = |q: Vector2| -> f64 {
        let mut d = f64::INFINITY;
        for lp in loops {
            let n = lp.len();
            for i in 0..n {
                d = d.min(segment_distance(q, lp[i], lp[(i + 1) % n]));
            }
        }
        d
    };
    let mut k = 0;
    while k < gaps {
        // The widest gap of each stride, where the line stands clearest.
        let g = (k..(k + step).min(gaps))
            .max_by(|&a, &b| (ys[a + 1] - ys[a]).total_cmp(&(ys[b + 1] - ys[b])))
            .unwrap_or(k);
        k += step;
        let y = 0.5 * (ys[g] + ys[g + 1]);
        let mut xs: Vec<f64> = Vec::new();
        for lp in loops {
            let n = lp.len();
            for i in 0..n {
                let (a, b) = (lp[i], lp[(i + 1) % n]);
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            let q = Vector2::new(0.5 * (pair[0] + pair[1]), y);
            let c = clearance(q);
            if c > 0.0 {
                found.push((q, c));
            }
        }
    }
    // Stable: of candidates as far from the loops, the one met first.
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found
}

/// More points inside the region whose loops are `loops` than
/// [`interior_points`] finds where the loops have few distinct heights (a
/// rectangle has one scan line): on seven lines spread evenly over its
/// heights, the points a third, half and two thirds along each inside
/// stretch, farthest from the loops first.
pub(crate) fn spread_points(loops: &[Vec<Vector2>]) -> Vec<(Vector2, f64)> {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in loops.iter().flatten() {
        lo = lo.min(p.y);
        hi = hi.max(p.y);
    }
    if !(hi > lo) {
        return Vec::new();
    }
    let clearance = |q: Vector2| -> f64 {
        let mut d = f64::INFINITY;
        for lp in loops {
            let n = lp.len();
            for i in 0..n {
                d = d.min(segment_distance(q, lp[i], lp[(i + 1) % n]));
            }
        }
        d
    };
    let mut found: Vec<(Vector2, f64)> = Vec::new();
    for k in 1..8 {
        let y = lo + (hi - lo) * k as f64 / 8.0;
        let mut xs: Vec<f64> = Vec::new();
        for lp in loops {
            let n = lp.len();
            for i in 0..n {
                let (a, b) = (lp[i], lp[(i + 1) % n]);
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            for f in [1.0 / 3.0, 0.5, 2.0 / 3.0] {
                let q = Vector2::new(pair[0] + (pair[1] - pair[0]) * f, y);
                let c = clearance(q);
                if c > 0.0 {
                    found.push((q, c));
                }
            }
        }
    }
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found
}

/// A loop's image as one closed polygon: each half's image less its end,
/// which the next half starts at.
pub(crate) fn loop_polygon(geo: &dyn Geometry, lp: &[Half]) -> Vec<Vector2> {
    let mut out = Vec::new();
    for h in lp {
        let im = geo.image(h);
        out.extend_from_slice(&im[..im.len().saturating_sub(1)]);
    }
    out
}

/// A loop's signed area with its curved pieces followed: [`polygon_area`] of
/// its polygon and, over each chord of a curved piece, the segment of the
/// circle that bends as the piece's samples do there. By its chords alone a
/// region between two arcs closer than their chords stand off them, each
/// sampled at its own steps, can come out turned over.
pub(crate) fn loop_area(geo: &dyn Geometry, lp: &[Half]) -> f64 {
    let over: f64 = lp.iter().map(|h| segments_area(&geo.image(h))).sum();
    polygon_area(&loop_polygon(geo, lp)) + over
}

/// [`loop_polygon`] with each chord of a curved piece drawn in this many, along
/// the arc its samples bend in: it stands off the piece by thousands of times
/// less, for a region thinner than its chords stand off it.
pub(crate) fn followed_polygon(geo: &dyn Geometry, lp: &[Half]) -> Vec<Vector2> {
    const PARTS: usize = 8;
    let mut out = Vec::new();
    for h in lp {
        let im = geo.image(h);
        let Some(bends) = bends(&im) else {
            out.extend_from_slice(&im[..im.len().saturating_sub(1)]);
            continue;
        };
        for (w, bend) in im.windows(2).zip(bends) {
            let along = w[1] - w[0];
            // The arc stands off its chord to the right of its way.
            let off = Vector2::new(along.y, -along.x) * (0.5 * bend * along.magnitude());
            out.extend((0..PARTS).map(|k| {
                let t = k as f64 / PARTS as f64;
                w[0] + along * t + off * (t * (1.0 - t))
            }));
        }
    }
    out
}

/// How a sampled curve bends over each of its chords, to the left positive;
/// `None` for a chord alone. The bend at a sample is that of the circle
/// through it and its neighbours, a chord's the mean of its ends': exact on a
/// circle, whatever its steps. None is read over a chord that would span more
/// than a radian: the samples do not follow a circle there.
fn bends(p: &[Vector2]) -> Option<Vec<f64>> {
    let n = p.len();
    if n < 3 {
        return None;
    }
    let at: Vec<f64> = p
        .windows(3)
        .map(|w| {
            let (a, b) = (w[1] - w[0], w[2] - w[1]);
            let sides = a.magnitude() * b.magnitude() * (w[2] - w[0]).magnitude();
            if sides > 0.0 {
                2.0 * (a.x * b.y - a.y * b.x) / sides
            } else {
                0.0
            }
        })
        .collect();
    let chords = p.windows(2).enumerate().map(|(i, w)| {
        // The samples inside the curve have a bend: 1 to n − 2.
        let k = 0.5 * (at[i.max(1) - 1] + at[i.min(n - 3)]);
        let within = (k * (w[1] - w[0]).magnitude()).abs() <= 1.0;
        if within {
            k
        } else {
            0.0
        }
    });
    Some(chords.collect())
}

/// The area between a sampled curve and its chords ([`bends`]), positive to
/// the right of its way.
fn segments_area(p: &[Vector2]) -> f64 {
    let Some(bends) = bends(p) else {
        return 0.0;
    };
    let segment = |(w, bend): (&[Vector2], f64)| {
        let chord = (w[1] - w[0]).magnitude();
        // The segment r²(φ − sin φ cos φ) with sin φ = `half`, over sin³ φ:
        // by its series where the difference would round away.
        let half = 0.5 * bend * chord;
        let q = half * half;
        let part = if q < 1e-3 {
            2.0 / 3.0 + q * (1.0 / 5.0 + q * (3.0 / 28.0 + q * (5.0 / 72.0)))
        } else {
            let phi = half.abs().asin();
            (phi - half.abs() * phi.cos()) / (q * half.abs())
        };
        0.25 * chord * chord * half * part
    };
    p.windows(2).zip(bends).map(segment).sum()
}

/// `lp` without spikes: half-edges that run out along a piece and straight
/// back (springrep's `without_spikes`, a boundary tangent to itself).
pub(crate) fn without_spikes(lp: Vec<Half>) -> Vec<Half> {
    let spike = |a: &Half, b: &Half| *b == a.reversed() && a.from != a.to;
    let mut out: Vec<Half> = Vec::with_capacity(lp.len());
    for h in lp {
        if out.last().is_some_and(|l| spike(l, &h)) {
            out.pop();
        } else {
            out.push(h);
        }
    }
    while out.len() >= 2 && spike(&out[out.len() - 1], &out[0]) {
        out.pop();
        out.remove(0);
    }
    out
}

/// The regions of a face whose boundary loops are `boundary` (each a closed
/// chain of half-edges keeping the material on its left) cut by `cuts` (each
/// given in one direction), straight pieces between the images `at` gives in
/// the face's plane seen from outside. Each region is its loops, outer first.
/// A cut that ends where nothing else does bounds nothing and is dropped.
pub(crate) fn split(
    at: &dyn Fn(usize) -> Vector2,
    boundary: Vec<Vec<Half>>,
    cuts: Vec<Half>,
) -> Result<Vec<Region>, ArrangeError> {
    split_on(&Straight(at), boundary, cuts, false).map(|(r, _)| r)
}

/// [`split`] in a chart drawn by `geo`. With `unbounded` (the chart of a
/// closed surface whose face holds the chart's pole) the holes no region
/// holds are the holes of one more region, the unbounded one, whose index
/// comes back with the regions; a face with no boundary and no cut is that
/// region alone, with no loop.
pub(crate) fn split_on(
    geo: &dyn Geometry,
    boundary: Vec<Vec<Half>>,
    cuts: Vec<Half>,
    unbounded: bool,
) -> Result<(Vec<Region>, Option<usize>), ArrangeError> {
    let boundary: Vec<Vec<Half>> = boundary
        .into_iter()
        .map(without_spikes)
        .filter(|lp| !lp.is_empty())
        .collect();
    if cuts.is_empty() {
        return trace_on(
            geo,
            boundary.into_iter().flatten().collect(),
            Vec::new(),
            unbounded,
        );
    }
    let mut hs: Vec<Half> = Vec::new();
    let mut twin: Vec<Option<usize>> = Vec::new();
    for h in boundary.into_iter().flatten() {
        hs.push(h);
        twin.push(None);
    }
    for c in cuts {
        let i = hs.len();
        hs.push(c.reversed());
        hs.push(c);
        twin.push(Some(i + 1));
        twin.push(Some(i));
    }
    trace_on(geo, hs, twin, unbounded)
}

/// Two departure angles closer than this are one tangent, ordered by their
/// chords further along.
const TIE: f64 = 1e-9;

/// The cycles of the half-edges `hs` (`twin` pairs a cut's two directions;
/// empty where there are no cuts), traced with the material on the left in
/// a chart drawn by `geo`, gathered into regions, with the unbounded region
/// of [`split_on`].
pub(crate) fn trace_on(
    geo: &dyn Geometry,
    hs: Vec<Half>,
    twin: Vec<Option<usize>>,
    unbounded: bool,
) -> Result<(Vec<Region>, Option<usize>), ArrangeError> {
    let twin_of = |h: usize| twin.get(h).copied().flatten();
    // Nodes: one per pool vertex.
    let mut node_of: HashMap<usize, usize> = HashMap::new();
    let mut node = |v: usize| -> usize {
        let n = node_of.len();
        *node_of.entry(v).or_insert(n)
    };
    let start: Vec<usize> = hs.iter().map(|h| node(h.from)).collect();
    let end: Vec<usize> = hs.iter().map(|h| node(h.to)).collect();
    let nodes = node_of.len();
    let mut alive = vec![true; hs.len()];
    // A cut that ends where nothing else does bounds no region.
    loop {
        let mut degree = vec![0usize; nodes];
        for h in 0..hs.len() {
            if alive[h] {
                degree[start[h]] += 1;
                degree[end[h]] += 1;
            }
        }
        let mut changed = false;
        for h in 0..hs.len() {
            if let Some(t) = twin_of(h) {
                if alive[h] && start[h] != end[h] && (degree[start[h]] == 2 || degree[end[h]] == 2)
                {
                    alive[h] = false;
                    alive[t] = false;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut out_of: Vec<Vec<usize>> = vec![Vec::new(); nodes];
    for h in 0..hs.len() {
        if alive[h] {
            out_of[start[h]].push(h);
        }
    }
    let leaves: Vec<(f64, f64)> = hs.iter().map(|h| geo.leave(h)).collect();
    let backs: Vec<f64> = hs.iter().map(|h| geo.leave(&h.reversed()).0).collect();
    let next = |h: usize| -> Option<usize> {
        let outs = &out_of[end[h]];
        // A boundary turns straight back along the piece it came by only at
        // a dead end.
        let back = |o: usize| Some(o) == twin_of(h) || hs[o] == hs[h].reversed() || o == h;
        let others: Vec<usize> = outs.iter().copied().filter(|&o| !back(o)).collect();
        let pool = if others.is_empty() {
            outs.clone()
        } else {
            others
        };
        if let [only] = pool[..] {
            return Some(only);
        }
        let way_back = backs[h];
        pool.into_iter().min_by(|&a, &b| {
            let ka = clockwise_turn(way_back, leaves[a].0);
            let kb = clockwise_turn(way_back, leaves[b].0);
            if (ka - kb).abs() > TIE {
                return ka.total_cmp(&kb);
            }
            let la = clockwise_turn(way_back, leaves[a].1);
            let lb = clockwise_turn(way_back, leaves[b].1);
            la.total_cmp(&lb).then(ka.total_cmp(&kb)).then(a.cmp(&b))
        })
    };
    let mut seen = vec![false; hs.len()];
    let mut cycles: Vec<Vec<usize>> = Vec::new();
    for h0 in 0..hs.len() {
        if !alive[h0] || seen[h0] {
            continue;
        }
        let mut cyc = Vec::new();
        let mut h = h0;
        loop {
            if seen[h] {
                if h == h0 {
                    break;
                }
                return Err(ArrangeError::NotClosed);
            }
            seen[h] = true;
            cyc.push(h);
            h = next(h).ok_or(ArrangeError::DeadEnd)?;
        }
        cycles.push(cyc);
    }
    let halves = |cyc: &[usize]| -> Vec<Half> { cyc.iter().map(|&h| hs[h]).collect() };
    let polygons: Vec<Vec<Vector2>> = cycles
        .iter()
        .map(|c| loop_polygon(geo, &halves(c)))
        .collect();
    let areas: Vec<f64> = cycles.iter().map(|c| loop_area(geo, &halves(c))).collect();
    let outers: Vec<usize> = (0..cycles.len()).filter(|&i| areas[i] > 0.0).collect();
    let mut regions: Vec<Region> = outers.iter().map(|&i| vec![halves(&cycles[i])]).collect();
    let mut open: Option<usize> = None;
    for (i, cyc) in cycles.iter().enumerate() {
        if areas[i] > 0.0 {
            continue;
        }
        let first = hs[cyc[0]];
        let im = geo.image(&first);
        let probe = if im.len() == 2 {
            let (a, b) = (im[0], im[1]);
            Vector2::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y))
        } else {
            im[im.len() / 2]
        };
        let pieces_of = |c: &[usize]| -> Vec<usize> { c.iter().map(|&h| hs[h].piece).collect() };
        let mine = pieces_of(cyc);
        // A region on the other side of any of the hole's pieces cannot
        // hold it; of the rest round it, the smallest does.
        let host = (0..outers.len())
            .filter(|&k| {
                !pieces_of(&cycles[outers[k]])
                    .iter()
                    .any(|p| mine.contains(p))
            })
            .filter(|&k| inside_polygon(&polygons[outers[k]], probe))
            .min_by(|&a, &b| areas[outers[a]].total_cmp(&areas[outers[b]]));
        match (host, unbounded) {
            (Some(k), _) => regions[k].push(halves(cyc)),
            (None, true) => {
                let k = *open.get_or_insert_with(|| {
                    regions.push(Vec::new());
                    regions.len() - 1
                });
                regions[k].push(halves(cyc));
            }
            (None, false) => return Err(ArrangeError::Unhosted),
        }
    }
    if unbounded && cycles.is_empty() {
        regions.push(Vec::new());
        open = Some(regions.len() - 1);
    }
    Ok((regions, open))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(piece: usize, from: usize, to: usize) -> Half {
        Half {
            piece,
            from,
            to,
            fwd: true,
        }
    }

    /// Halves drawn by the images they are given.
    struct Drawn(Vec<Vec<Vector2>>);

    impl Geometry for Drawn {
        fn image(&self, h: &Half) -> Vec<Vector2> {
            let mut im = self.0[h.piece].clone();
            if !h.fwd {
                im.reverse();
            }
            im
        }

        fn leave(&self, h: &Half) -> (f64, f64) {
            let im = self.image(h);
            let a = direction_angle(im[1] - im[0]).unwrap_or(0.0);
            (a, a)
        }
    }

    /// The arc of a circle about the origin from angle `a` to `b`.
    fn arc(r: f64, a: f64, b: f64, steps: usize) -> Vec<Vector2> {
        (0..=steps)
            .map(|k| a + (b - a) * k as f64 / steps as f64)
            .map(|t| Vector2::new(r * t.cos(), r * t.sin()))
            .collect()
    }

    #[test]
    fn a_strip_between_two_arcs_sampled_at_their_own_steps_is_a_region() {
        use std::f64::consts::FRAC_PI_2;
        // A strip 1e-4 wide along a quarter turn. The outer arc's 32 chords
        // stand 3e-3 off it, the inner arc's 256 hardly at all: by the
        // chords, the strip is turned over.
        let (r, w) = (9.425, 1e-4);
        let outer = arc(r + w, 0.0, FRAC_PI_2, 32);
        let inner = arc(r, FRAC_PI_2, 0.0, 256);
        let ends = [vec![outer[32], inner[0]], vec![inner[256], outer[0]]];
        let [up, down] = ends;
        let geo = Drawn(vec![outer, up, inner, down]);
        let lp = vec![h(0, 0, 1), h(1, 1, 2), h(2, 2, 3), h(3, 3, 0)];
        let want = 0.5 * FRAC_PI_2 * w * (2.0 * r + w);
        assert!(polygon_area(&loop_polygon(&geo, &lp)) < 0.0);
        let area = loop_area(&geo, &lp);
        assert!((area - want).abs() < 1e-11, "{area} for {want}");
        let (regions, _) = split_on(&geo, vec![lp.clone()], vec![], false).unwrap_or_default();
        assert_eq!(regions.len(), 1);
        // Drawn along its arcs, the strip has points inside it.
        let (at, _) = interior_point(&[followed_polygon(&geo, &lp)]).unwrap_or_default();
        assert!(at.magnitude() > r && at.magnitude() < r + w, "{at:?}");
    }

    #[test]
    fn a_cut_across_a_square_makes_two_regions_whose_areas_sum_to_its_own() {
        let pts = [
            Vector2::new(0.0, 0.0),
            Vector2::new(2.0, 0.0),
            Vector2::new(2.0, 2.0),
            Vector2::new(0.0, 2.0),
            Vector2::new(1.0, 0.0),
            Vector2::new(1.0, 2.0),
        ];
        let at = |v: usize| pts[v];
        // The boundary already split at the cut's ends.
        let lp = vec![
            h(0, 0, 4),
            h(1, 4, 1),
            h(2, 1, 2),
            h(3, 2, 5),
            h(4, 5, 3),
            h(5, 3, 0),
        ];
        let cut = h(6, 4, 5);
        let regions = split(&at, vec![lp], vec![cut]).unwrap_or_default();
        assert_eq!(regions.len(), 2);
        let total: f64 = regions
            .iter()
            .map(|r| polygon_area(&r[0].iter().map(|h| at(h.from)).collect::<Vec<_>>()))
            .sum();
        assert!((total - 4.0).abs() < 1e-12);
    }
}
