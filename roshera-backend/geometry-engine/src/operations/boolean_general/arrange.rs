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

/// `lp` without spikes: half-edges that run out along a piece and straight
/// back (springrep's `without_spikes`, a boundary tangent to itself).
fn without_spikes(lp: Vec<Half>) -> Vec<Half> {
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
    let areas: Vec<f64> = polygons.iter().map(|p| polygon_area(p)).collect();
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
