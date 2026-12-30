//! Split curves: every edge curve and every intersection branch cut at the
//! pool's vertices that lie on it, into pieces that each run between two
//! vertices; pieces of different curves that run along each other are one
//! piece, kept once with every curve it came from.
//!
//! A vertex lies on a curve where the curve passes within the two's
//! tolerances together ([`tol::between`]); where it passes farther off than
//! the vertex's own tolerance, the vertex's tolerance grows to the distance,
//! never past the pool's cap, since the piece must end within it. A curve
//! that passes a vertex twice (a loop at its corner, a curve that crosses
//! itself) is cut there twice. Vertices that cut one curve less than the
//! tolerance apart along it are one place on it: they merge into one vertex,
//! at their middle where that holds them all, its tolerance grown to hold
//! each. A closed curve is cut into pieces round from its first vertex and
//! back to it; one that meets no vertex stays whole and closed.
//!
//! This is a stage of its own: curves and the pool in, pieces with their end
//! vertices and origins out. Phase P3c consumes it.
//!
//! Ported from springrep `src/boolean/mod.rs` (`splits`, `split_curves`,
//! `add_piece`, `dedup`) (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft,
//! Inc.). See `geometry-engine/NOTICE`. Left out, for phase P3c, where the
//! faces' domains decide them: dropping an intersection piece that lies
//! outside either face (`cut_inside_both`, `locate_piece`), the reach of a
//! grazing meeting and of a branch point (`grazing`, `branch_point`,
//! `crossing_spread`). springrep gives a closed curve that meets no vertex a
//! vertex of its own; here it stays a whole closed piece with no ends.

// Reason: plans, pieces and union-find parents are indexed by positions
// bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::BTreeMap;

use super::cci::Near;
use super::edge_curve::{EdgeCurve, Form};
use super::error::CsiError;
use super::pool::VertexPool;
use super::tol;
use crate::math::{Point3, Vector3};
use crate::primitives::curve::Curve;

type Result<T> = std::result::Result<T, CsiError>;

/// What a curve came from: an edge of the model, or an intersection branch.
/// Edges come first: of pieces that are one, the earliest edge's is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// An edge, by its id.
    Edge(u32),
    /// An intersection branch, by the caller's index.
    Branch(usize),
}

/// One curve to split.
#[derive(Clone, Copy, Debug)]
pub struct BaseCurve<'a> {
    /// The curve.
    pub curve: &'a dyn Curve,
    /// The parameter range it runs over, increasing.
    pub range: (f64, f64),
    /// Whether it closes on itself over the range (a circle, a loop of an
    /// intersection); its pieces then run round, past the range's end and on
    /// from its start, as [`Piece::wrap`] reads them.
    pub closed: bool,
    /// The pool vertices at its start and end, where it has them (an edge
    /// does; an intersection branch that ends at no vertex does not).
    pub ends: Option<(usize, usize)>,
    /// Its tolerance, at least `LINEAR`.
    pub tol: f64,
    /// What it came from.
    pub origin: Origin,
}

/// One piece of a split curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// The curve it is a piece of, by its index in the input.
    pub base: usize,
    /// Its parameter range on that curve, increasing; on a closed curve it
    /// may run past the curve's end (read it through [`Piece::wrap`]).
    pub range: (f64, f64),
    /// The pool vertices at its start and end; `None` for a closed curve
    /// that meets no vertex, which is one whole closed piece.
    pub ends: Option<(usize, usize)>,
    /// Every curve this piece runs along, the first the one kept.
    pub origins: Vec<Origin>,
}

impl Piece {
    /// The base curve's own parameter for `t` of the piece's range: `t`
    /// moved by whole periods into the curve's range where the curve closes.
    pub fn wrap(&self, base: &BaseCurve, t: f64) -> f64 {
        let (lo, hi) = base.range;
        let period = hi - lo;
        if !base.closed || period <= 0.0 || (t >= lo && t <= hi) {
            return t;
        }
        lo + (t - lo).rem_euclid(period)
    }
}

/// The split: each kept piece once, and each curve's pieces in order, as
/// indices into the kept pieces (a piece that is one with an earlier one is
/// that one).
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    /// The kept pieces.
    pub pieces: Vec<Piece>,
    /// Each input curve's pieces in its parameter's order.
    pub of_base: Vec<Vec<usize>>,
}

/// A curve read for the stage: its form, a box holding it padded by its
/// sampling chord, and its range checked.
struct Read<'a> {
    e: EdgeCurve<'a>,
    range: (f64, f64),
    bbox: (Point3, Point3),
}

impl Read<'_> {
    fn point(&self, closed: bool, t: f64) -> Point3 {
        let (lo, hi) = self.range;
        let period = hi - lo;
        let t = if closed && period > 0.0 && (t < lo || t > hi) {
            lo + (t - lo).rem_euclid(period)
        } else {
            t
        };
        self.e.eval(t)
    }

    /// The distance from `p` to the curve over `(lo, hi)` and the parameter
    /// of the nearest point (springrep's `curve_distance`).
    fn distance(&self, (lo, hi): (f64, f64), p: Point3) -> (f64, f64) {
        Near::new(&self.e, (lo, hi)).distance(p)
    }
}

fn read<'a>(b: &BaseCurve<'a>) -> Result<Read<'a>> {
    let (lo, hi) = b.range;
    if !(lo.is_finite() && hi.is_finite() && hi > lo) {
        return Err(CsiError::BadRange("a curve to split runs over no range"));
    }
    if !(b.tol.is_finite() && b.tol > 0.0) {
        return Err(CsiError::NotFinite("a curve's tolerance"));
    }
    let e = EdgeCurve::read(b.curve)?;
    if let Form::Spiral(s) = e.form {
        // Its turns may outnumber any samples of it.
        let part = s
            .over(lo, hi)
            .map_err(|_| CsiError::Numerical("a curve to split does not evaluate"))?;
        let bbox = part.bounding_box();
        return Ok(Read {
            e,
            range: (lo, hi),
            bbox,
        });
    }
    const N: usize = 64;
    let mut min = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut max = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut chord: f64 = 0.0;
    let mut prev: Option<Point3> = None;
    for k in 0..=N {
        let q = e.eval(lo + (hi - lo) * k as f64 / N as f64);
        if !q.is_finite() {
            return Err(CsiError::Numerical("a curve to split does not evaluate"));
        }
        min = min.min(&q);
        max = max.max(&q);
        if let Some(p) = prev {
            chord = chord.max(q.distance(&p));
        }
        prev = Some(q);
    }
    let pad = Vector3::new(chord, chord, chord);
    Ok(Read {
        e,
        range: (lo, hi),
        bbox: (min - pad, max + pad),
    })
}

/// The pool vertices that lie on base `bi`, as `(parameter, vertex,
/// distance)` in order of the parameter, its own end vertices left out.
fn splits(b: &BaseCurve, r: &Read, pool: &VertexPool) -> Vec<(f64, usize, f64)> {
    let (r0, r1) = r.range;
    let span = r1 - r0;
    let pad = b.tol + pool.widest();
    let (lo, hi) = r.bbox;
    let in_box = |p: Point3| {
        p.x >= lo.x - pad
            && p.x <= hi.x + pad
            && p.y >= lo.y - pad
            && p.y <= hi.y + pad
            && p.z >= lo.z - pad
            && p.z <= hi.z + pad
    };
    // A curve that turns a corner where its range closes (a loop traced
    // through a sharp tip) starts and ends there.
    let corner = {
        let unit = |v: Vector3| super::surface::unit(v);
        match (unit(r.e.d1(r0)), unit(r.e.d1(r1))) {
            (Some(a), Some(c)) => a.cross(&c).magnitude() > tol::TANGENT || a.dot(&c) < 0.0,
            _ => false,
        }
    };
    let (e0, e1) = match b.ends {
        Some((a, c)) => (Some(a), Some(c)),
        None => (None, None),
    };
    let mut out: Vec<(f64, usize, f64)> = Vec::new();
    for vi in 0..pool.len() {
        if Some(vi) == e0 || Some(vi) == e1 {
            continue;
        }
        let (Some(p), Some(vt)) = (pool.point(vi), pool.tolerance(vi)) else {
            continue;
        };
        if !in_box(p) {
            continue;
        }
        let (d, t) = r.distance(r.range, p);
        let within = tol::between(b.tol, vt);
        if !tol::within(d, within, p) {
            continue;
        }
        out.push((t, vi, d));
        // A curve that crosses itself passes such a vertex twice, as does a
        // loop at its corner.
        let gap = 1e-3 * span;
        for (a, c) in [(r0, t - gap), (t + gap, r1)] {
            if c - a <= gap {
                continue;
            }
            let (d2, t2) = r.distance((a, c), p);
            let from = t2 - a > 0.5 * gap || (corner && a == r0 && e0.is_none());
            let to = c - t2 > 0.5 * gap || (corner && c == r1 && e1.is_none());
            if tol::within(d2, within, p) && from && to {
                out.push((t2, vi, d2));
            }
        }
    }
    out.sort_by(|a, c| a.0.total_cmp(&c.0).then(a.1.cmp(&c.1)));
    out.dedup_by(|x, y| x.1 == y.1 && (x.0 - y.0).abs() <= 1e-6 * span);
    out
}

/// The root of `i` in the union-find `p`, halving the path.
fn root(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// Each curve cut at the pool's vertices into pieces (springrep's
/// `split_curves` and `add_piece`), and pieces of different curves that run
/// along each other made one (`dedup`).
pub fn split_curves(bases: &[BaseCurve], pool: &mut VertexPool) -> Result<Split> {
    let reads: Vec<Read> = bases.iter().map(read).collect::<Result<_>>()?;
    for b in bases {
        if let Some((a, c)) = b.ends {
            if pool.point(a).is_none() || pool.point(c).is_none() {
                return Err(CsiError::NotFinite(
                    "a curve's end vertex is not in the pool",
                ));
            }
        }
    }
    // Each curve's stops: its parameters and vertices, in order.
    let mut plans: Vec<(Vec<f64>, Vec<usize>)> = Vec::with_capacity(bases.len());
    for (b, r) in bases.iter().zip(&reads) {
        let mut sp = splits(b, r, pool);
        for s in &mut sp {
            // The piece ends where the curve passes the vertex, which must
            // hold it.
            if pool.tolerance(s.1).is_some_and(|vt| s.2 > vt) {
                pool.grow(s.1, s.2);
            }
        }
        let (r0, r1) = r.range;
        let (mut ts, mut vs) = (Vec::new(), Vec::new());
        match b.ends {
            Some((v0, v1)) => {
                ts.push(r0);
                vs.push(v0);
                for &(t, v, _) in &sp {
                    ts.push(t);
                    vs.push(v);
                }
                ts.push(r1);
                vs.push(v1);
            }
            None if b.closed => {
                if let Some(&(t0, v0, _)) = sp.first() {
                    for &(t, v, _) in &sp {
                        ts.push(t);
                        vs.push(v);
                    }
                    ts.push(t0 + (r1 - r0));
                    vs.push(v0);
                }
            }
            None => {
                for &(t, v, _) in &sp {
                    ts.push(t);
                    vs.push(v);
                }
            }
        }
        plans.push((ts, vs));
    }
    // Vertices that split one curve less than the tolerance apart along it
    // are one place on it.
    let mut parent: Vec<usize> = (0..pool.len()).collect();
    let shorts: Vec<Vec<bool>> = plans
        .iter()
        .zip(bases.iter().zip(&reads))
        .map(|((ts, _), (b, r))| {
            (0..ts.len().saturating_sub(1))
                .map(|k| {
                    let (t0, t1) = (ts[k], ts[k + 1]);
                    let a = r.point(b.closed, t0);
                    a.distance(&r.point(b.closed, t1)) <= tol::LINEAR
                        && a.distance(&r.point(b.closed, 0.5 * (t0 + t1))) <= tol::LINEAR
                })
                .collect()
        })
        .collect();
    for ((_, vs), short) in plans.iter().zip(&shorts) {
        for k in 0..vs.len().saturating_sub(1) {
            if vs[k] != vs[k + 1] && short[k] {
                let (a, c) = (root(&mut parent, vs[k]), root(&mut parent, vs[k + 1]));
                parent[a.max(c)] = a.min(c);
            }
        }
    }
    // Each merged vertex at its members' centroid where that holds them all.
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for v in 0..parent.len() {
        let r = root(&mut parent, v);
        if r != v {
            groups.entry(r).or_insert_with(|| vec![r]).push(v);
        }
    }
    for (&r, members) in &groups {
        let pts: Vec<Point3> = members.iter().filter_map(|&m| pool.point(m)).collect();
        let sum = pts.iter().fold(Vector3::ZERO, |acc, &p| acc + p);
        let c = sum * (1.0 / pts.len().max(1) as f64);
        if pts.iter().all(|p| p.distance(&c) <= tol::LINEAR) {
            pool.move_to(r, c);
        }
    }
    for v in 0..parent.len() {
        let r = root(&mut parent, v);
        if r == v {
            continue;
        }
        let (Some(pr), Some(pv), Some(tv), Some(trr)) = (
            pool.point(r),
            pool.point(v),
            pool.tolerance(v),
            pool.tolerance(r),
        ) else {
            continue;
        };
        let gap = pr.distance(&pv) + tv;
        if gap > trr {
            pool.grow(r, gap);
        }
    }
    // The pieces, each curve's in order.
    struct Raw {
        base: usize,
        range: (f64, f64),
        ends: Option<(usize, usize)>,
    }
    let mut raws: Vec<Raw> = Vec::new();
    let mut raw_of: Vec<Vec<usize>> = vec![Vec::new(); bases.len()];
    for (bi, ((ts, met), short)) in plans.into_iter().zip(shorts).enumerate() {
        let b = &bases[bi];
        let r = &reads[bi];
        if b.closed && b.ends.is_none() && ts.is_empty() {
            raw_of[bi].push(raws.len());
            raws.push(Raw {
                base: bi,
                range: r.range,
                ends: None,
            });
            continue;
        }
        let vs: Vec<usize> = met.iter().map(|&v| root(&mut parent, v)).collect();
        let mut ts = ts;
        // Two vertices another curve made one may lie over the tolerance
        // apart along this one: the curve passes the vertex once, where it
        // comes nearest.
        for k in 0..ts.len().saturating_sub(1) {
            let (a, c) = (met[k], met[k + 1]);
            if a == c || vs[k] != vs[k + 1] || short[k] {
                continue;
            }
            let (Some(pa), Some(pc), Some(ta), Some(tc), Some(at)) = (
                pool.point(a),
                pool.point(c),
                pool.tolerance(a),
                pool.tolerance(c),
                pool.point(vs[k]),
            ) else {
                continue;
            };
            let reach = pa.distance(&pc) + tol::between(ta, tc);
            let (from, to) = (r.point(b.closed, ts[k]), r.point(b.closed, ts[k + 1]));
            let mid = r.point(b.closed, 0.5 * (ts[k] + ts[k + 1]));
            if from.distance(&to) <= reach && from.distance(&mid) <= reach {
                let t = if from.distance(&at) <= to.distance(&at) {
                    ts[k]
                } else {
                    ts[k + 1]
                };
                (ts[k], ts[k + 1]) = (t, t);
            }
        }
        for k in 0..ts.len().saturating_sub(1) {
            if vs[k] == vs[k + 1] && (short[k] || ts[k] == ts[k + 1]) {
                continue;
            }
            raw_of[bi].push(raws.len());
            raws.push(Raw {
                base: bi,
                range: (ts[k], ts[k + 1]),
                ends: Some((vs[k], vs[k + 1])),
            });
        }
    }
    // Pieces that run along each other become one: the one of the earliest
    // origin (edges before branches), then the earliest.
    let n = raws.len();
    let mut canon: Vec<usize> = (0..n).collect();
    let key = |i: usize| (bases[raws[i].base].origin, i);
    let mut by_ends: BTreeMap<Option<(usize, usize)>, Vec<usize>> = BTreeMap::new();
    for (i, p) in raws.iter().enumerate() {
        let k = p.ends.map(|(a, c)| (a.min(c), a.max(c)));
        by_ends.entry(k).or_default().push(i);
    }
    for group in by_ends.values() {
        for (k, &i) in group.iter().enumerate() {
            for &j in &group[k + 1..] {
                let (pi, pj) = (&raws[i], &raws[j]);
                if pi.base == pj.base {
                    continue;
                }
                let (bi, bj) = (&bases[pi.base], &bases[pj.base]);
                let within = tol::between(bj.tol, bi.tol);
                let rj = &reads[pj.base];
                let ri = &reads[pi.base];
                let same = [0.25, 0.5, 0.75].iter().all(|&f| {
                    let t = pi.range.0 + (pi.range.1 - pi.range.0) * f;
                    let q = ri.point(bi.closed, t);
                    let (d, _) = distance_on(rj, bj.closed, pj.range, q);
                    tol::within(d, within, q)
                });
                if same {
                    let (a, c) = (root(&mut canon, i), root(&mut canon, j));
                    if a != c {
                        if key(a) < key(c) {
                            canon[c] = a;
                        } else {
                            canon[a] = c;
                        }
                    }
                }
            }
        }
    }
    let roots: Vec<usize> = (0..n).map(|i| root(&mut canon, i)).collect();
    // The kept pieces in order of their first appearance, each with every
    // origin of the pieces made one with it.
    let mut index: BTreeMap<usize, usize> = BTreeMap::new();
    let mut pieces: Vec<Piece> = Vec::new();
    for i in 0..n {
        let r = roots[i];
        if index.contains_key(&r) {
            continue;
        }
        index.insert(r, pieces.len());
        let mut origins: Vec<Origin> = (0..n)
            .filter(|&j| roots[j] == r)
            .map(|j| bases[raws[j].base].origin)
            .collect();
        let first = bases[raws[r].base].origin;
        origins.sort();
        origins.dedup();
        origins.retain(|&o| o != first);
        origins.insert(0, first);
        pieces.push(Piece {
            base: raws[r].base,
            range: raws[r].range,
            ends: raws[r].ends,
            origins,
        });
    }
    let of_base = raw_of
        .iter()
        .map(|ids| {
            ids.iter()
                .filter_map(|&i| index.get(&roots[i]).copied())
                .collect()
        })
        .collect();
    Ok(Split { pieces, of_base })
}

/// The distance from `q` to a piece `(a, b)` of a curve, a closed curve's
/// piece read across the end of its range in two parts.
fn distance_on(r: &Read, closed: bool, (a, b): (f64, f64), q: Point3) -> (f64, f64) {
    let (lo, hi) = r.range;
    let period = hi - lo;
    if closed && period > 0.0 && b > hi {
        let first = r.distance((a.max(lo), hi), q);
        let second = r.distance((lo, (b - period).min(hi)), q);
        return if first.0 <= second.0 { first } else { second };
    }
    r.distance((a.max(lo), b.min(hi)), q)
}
