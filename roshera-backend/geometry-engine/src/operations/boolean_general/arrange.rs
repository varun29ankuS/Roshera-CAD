//! Splitting a planar face by cuts: the face's boundary pieces and both
//! directions of every cut form a planar graph, whose regions, traced with
//! the face's material on the left, are the pieces of the face. Each region
//! is an outer loop and the holes it holds, nested by area: a hole goes to
//! the smallest region round it, so an island inside a hole and a hole
//! inside that island each land in the right region.
//!
//! On a plane every piece is a straight segment between two pool vertices,
//! so a graph node is a pool vertex, a departure's direction is exact, and a
//! loop's area is the shoelace sum. The turn rule keeps springrep's shape
//! (the first departure clockwise from the arrival's way back), so phase P3d
//! can order curved departures by their chords in the same place.
//!
//! Ported from springrep `src/boolean/arrange.rs` (`split_sampled`,
//! `node_ids`, `without_spikes`, `retraces`, `clockwise_turn`, the dead-end
//! pruning, cycle tracing, area signs and hole hosting) and
//! `src/boolean/domain.rs` (`polygon_area`, `scan_candidates`) (MIT OR
//! Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). See
//! `geometry-engine/NOTICE`.
//!
//! Left out, for curved faces (phase P3d): parameter-plane images, the
//! sampler, `swept_area`, chords and bends at tangent departures, seams and
//! the nodes a vertex has at several images. Slits (contacts that end inside
//! a face) are not kept: each touching body keeps its own copy of a contact,
//! so a cut with a dead end bounds nothing here and is pruned.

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
}

impl Half {
    /// The same piece the other way.
    pub(crate) fn reversed(self) -> Half {
        Half {
            piece: self.piece,
            from: self.to,
            to: self.from,
        }
    }
}

/// A region of a face: its loops, the outer one first.
pub(crate) type Region = Vec<Vec<Half>>;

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
fn direction_angle(d: Vector2) -> Option<f64> {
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
    let mut ys: Vec<f64> = loops.iter().flatten().map(|p| p.y).collect();
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    if ys.len() < 2 {
        return None;
    }
    // At most this many scan lines, spread over the heights.
    const LINES: usize = 48;
    let gaps = ys.len() - 1;
    let step = gaps.div_ceil(LINES).max(1);
    let mut best: Option<(Vector2, f64)> = None;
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
            if c > 0.0 && best.is_none_or(|(_, bc)| c > bc) {
                best = Some((q, c));
            }
        }
    }
    best
}

/// `lp` without spikes: half-edges that run out along a piece and straight
/// back (springrep's `without_spikes`, a boundary tangent to itself).
fn without_spikes(lp: Vec<Half>) -> Vec<Half> {
    let spike = |a: &Half, b: &Half| a.piece == b.piece && a.from == b.to && a.to == b.from;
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
/// given in one direction), in the face's plane seen from outside: `at`
/// gives each pool vertex's place there. Each region is its loops, outer
/// first. A cut that ends where nothing else does bounds nothing and is
/// dropped.
pub(crate) fn split(
    at: &dyn Fn(usize) -> Vector2,
    boundary: Vec<Vec<Half>>,
    cuts: Vec<Half>,
) -> Result<Vec<Region>, ArrangeError> {
    let boundary: Vec<Vec<Half>> = boundary
        .into_iter()
        .map(without_spikes)
        .filter(|lp| !lp.is_empty())
        .collect();
    if cuts.is_empty() {
        return trace(at, boundary.into_iter().flatten().collect(), Vec::new());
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
    trace(at, hs, twin)
}

/// The cycles of the half-edges `hs` (`twin` pairs a cut's two directions;
/// empty where there are no cuts), traced with the material on the left,
/// gathered into regions.
pub(crate) fn trace(
    at: &dyn Fn(usize) -> Vector2,
    hs: Vec<Half>,
    twin: Vec<Option<usize>>,
) -> Result<Vec<Region>, ArrangeError> {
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
    let angle = |a: usize, b: usize| -> f64 {
        let (p, q) = (at(a), at(b));
        direction_angle(Vector2::new(q.x - p.x, q.y - p.y)).unwrap_or(0.0)
    };
    let next = |h: usize| -> Option<usize> {
        let outs = &out_of[end[h]];
        // A boundary turns straight back along the piece it came by only at
        // a dead end.
        let back = |o: usize| {
            Some(o) == twin_of(h)
                || (hs[o].piece == hs[h].piece && start[o] == end[h] && end[o] == start[h])
        };
        let others: Vec<usize> = outs.iter().copied().filter(|&o| !back(o)).collect();
        let pool = if others.is_empty() {
            outs.clone()
        } else {
            others
        };
        if let [only] = pool[..] {
            return Some(only);
        }
        let way_back = angle(hs[h].to, hs[h].from);
        pool.into_iter().min_by(|&a, &b| {
            let ka = clockwise_turn(way_back, angle(hs[a].from, hs[a].to));
            let kb = clockwise_turn(way_back, angle(hs[b].from, hs[b].to));
            ka.total_cmp(&kb).then(a.cmp(&b))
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
    let polygon = |cyc: &[usize]| -> Vec<Vector2> { cyc.iter().map(|&h| at(hs[h].from)).collect() };
    let areas: Vec<f64> = cycles.iter().map(|c| polygon_area(&polygon(c))).collect();
    let outers: Vec<usize> = (0..cycles.len()).filter(|&i| areas[i] > 0.0).collect();
    let halves = |cyc: &[usize]| -> Vec<Half> { cyc.iter().map(|&h| hs[h]).collect() };
    let mut regions: Vec<Region> = outers.iter().map(|&i| vec![halves(&cycles[i])]).collect();
    let outer_polygons: Vec<Vec<Vector2>> = outers.iter().map(|&i| polygon(&cycles[i])).collect();
    for (i, cyc) in cycles.iter().enumerate() {
        if areas[i] > 0.0 {
            continue;
        }
        let first = hs[cyc[0]];
        let (a, b) = (at(first.from), at(first.to));
        let probe = Vector2::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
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
            .filter(|&k| inside_polygon(&outer_polygons[k], probe))
            .min_by(|&a, &b| areas[outers[a]].total_cmp(&areas[outers[b]]));
        match host {
            Some(k) => regions[k].push(halves(cyc)),
            None => return Err(ArrangeError::Unhosted),
        }
    }
    Ok(regions)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Half {
                piece: 0,
                from: 0,
                to: 4,
            },
            Half {
                piece: 1,
                from: 4,
                to: 1,
            },
            Half {
                piece: 2,
                from: 1,
                to: 2,
            },
            Half {
                piece: 3,
                from: 2,
                to: 5,
            },
            Half {
                piece: 4,
                from: 5,
                to: 3,
            },
            Half {
                piece: 5,
                from: 3,
                to: 0,
            },
        ];
        let cut = Half {
            piece: 6,
            from: 4,
            to: 5,
        };
        let regions = split(&at, vec![lp], vec![cut]).unwrap_or_default();
        assert_eq!(regions.len(), 2);
        let total: f64 = regions
            .iter()
            .map(|r| polygon_area(&r[0].iter().map(|h| at(h.from)).collect::<Vec<_>>()))
            .sum();
        assert!((total - 4.0).abs() < 1e-12);
    }
}
