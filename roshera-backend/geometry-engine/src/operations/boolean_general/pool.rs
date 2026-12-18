//! The vertex pool: every point where an edge crosses a face, two edges
//! cross, or two faces' intersection curves end goes into one pool, and a new
//! point merges into the nearest vertex it coincides with.
//!
//! Each vertex carries its own tolerance (D. J. Jackson, "Boundary
//! representation modelling with local tolerances", Solid Modeling '95). A
//! point with tolerance `t` coincides with a vertex of tolerance `v` within
//! [`tol::between`]`(t, v)`. Where either is wider than `LINEAR`, the vertex's
//! tolerance grows to hold the point's sphere, as every curve that ends at the
//! point must end within it, but never past the widest tolerance the inputs
//! carry (the pool's cap).
//!
//! Points are hashed into a grid of cells `CELL` mm wide, so a lookup reads
//! only the cells a coinciding vertex can lie in, plus the tolerant vertices,
//! which are searched one by one. Of several coinciding vertices the nearest
//! is taken, and of equally near ones the earliest, so the pool's answer
//! depends on the order of insertion alone.
//!
//! Ported from springrep `src/boolean/mod.rs` (`cell`, `CELL`, `vertex`,
//! `vertex_with`, `coincident_vertex`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

use std::collections::HashMap;

use super::error::CsiError;
use super::tol;
use crate::math::Point3;

type Result<T> = std::result::Result<T, CsiError>;

/// The width of a grid cell, mm.
pub const CELL: f64 = 1e-3;

/// The most cells a lookup reads before it scans the pool instead.
const MAX_CELLS: i64 = 4096;

/// The grid cell holding `p` (finite).
fn cell(p: Point3) -> [i64; 3] {
    [
        (p.x / CELL).floor() as i64,
        (p.y / CELL).floor() as i64,
        (p.z / CELL).floor() as i64,
    ]
}

/// A pool of points with per-vertex tolerances.
#[derive(Clone, Debug)]
pub struct VertexPool {
    pool: Vec<Point3>,
    vtol: Vec<f64>,
    /// The vertices whose tolerance is wider than `LINEAR`.
    tolerant: Vec<usize>,
    /// The widest of `vtol`.
    widest: f64,
    /// The widest tolerance of the inputs, which no tolerance grows past.
    cap: f64,
    grid: HashMap<[i64; 3], Vec<usize>>,
}

impl Default for VertexPool {
    fn default() -> Self {
        VertexPool {
            pool: Vec::new(),
            vtol: Vec::new(),
            tolerant: Vec::new(),
            widest: tol::LINEAR,
            cap: tol::LINEAR,
            grid: HashMap::new(),
        }
    }
}

fn checked_tolerance(t: f64) -> Result<f64> {
    if t.is_finite() && t > 0.0 {
        Ok(t.max(tol::LINEAR))
    } else {
        Err(CsiError::NotFinite(
            "a tolerance must be finite and positive",
        ))
    }
}

impl VertexPool {
    /// An empty pool whose tolerances never grow past `cap`, the widest
    /// tolerance of the inputs (at least `LINEAR`).
    pub fn new(cap: f64) -> Result<VertexPool> {
        Ok(VertexPool {
            cap: checked_tolerance(cap)?,
            ..VertexPool::default()
        })
    }

    /// The number of vertices.
    pub fn len(&self) -> usize {
        self.pool.len()
    }

    /// Whether the pool has no vertex.
    pub fn is_empty(&self) -> bool {
        self.pool.is_empty()
    }

    /// Vertex `i`'s point.
    pub fn point(&self, i: usize) -> Option<Point3> {
        self.pool.get(i).copied()
    }

    /// Every vertex's point, by index.
    pub(crate) fn points(&self) -> &[Point3] {
        &self.pool
    }

    /// Vertex `i`'s tolerance.
    pub fn tolerance(&self, i: usize) -> Option<f64> {
        self.vtol.get(i).copied()
    }

    /// The widest tolerance of any vertex.
    pub fn widest(&self) -> f64 {
        self.widest
    }

    /// The cap no tolerance grows past.
    pub fn cap(&self) -> f64 {
        self.cap
    }

    /// Grows vertex `i`'s tolerance to `t`, never past the cap; returns the
    /// tolerance it has. A curve that passes the vertex `t` off it must end
    /// within it (split curves).
    pub(crate) fn grow(&mut self, i: usize, t: f64) -> Option<f64> {
        let cap = self.cap;
        let v = self.vtol.get_mut(i)?;
        if t.is_finite() && t > *v {
            *v = t.min(cap).max(*v);
        }
        let grown = *v;
        if grown > tol::LINEAR && !self.tolerant.contains(&i) {
            self.tolerant.push(i);
        }
        self.widest = self.widest.max(grown);
        Some(grown)
    }

    /// Moves vertex `i` to `p` (vertices merged into one, at their middle),
    /// keeping the grid current.
    pub(crate) fn move_to(&mut self, i: usize, p: Point3) -> Option<()> {
        if !p.is_finite() {
            return None;
        }
        let old = *self.pool.get(i)?;
        if let Some(ids) = self.grid.get_mut(&cell(old)) {
            ids.retain(|&k| k != i);
        }
        self.grid.entry(cell(p)).or_default().push(i);
        *self.pool.get_mut(i)? = p;
        Some(())
    }

    /// The vertex that the exact point `p` coincides with, or a new one.
    pub fn vertex(&mut self, p: Point3) -> Result<usize> {
        self.vertex_with(p, tol::LINEAR)
    }

    /// The pool vertex that `p`, with tolerance `t`, coincides with, or a new
    /// one. A tolerance wider than the cap raises the cap: it is an input's.
    pub fn vertex_with(&mut self, p: Point3, t: f64) -> Result<usize> {
        if !p.is_finite() {
            return Err(CsiError::NotFinite("a point must be finite"));
        }
        let t = checked_tolerance(t)?;
        self.cap = self.cap.max(t);
        if let Some(i) = self.coincident_vertex(p, t) {
            return Ok(i);
        }
        self.pool.push(p);
        self.vtol.push(t);
        self.widest = self.widest.max(t);
        let i = self.pool.len() - 1;
        if t > tol::LINEAR {
            self.tolerant.push(i);
        }
        self.grid.entry(cell(p)).or_default().push(i);
        Ok(i)
    }

    /// The nearest pool vertex within the sum of its tolerance and `t` of `p`
    /// (Jackson 1995), the earliest of equally near ones. Where either is
    /// tolerant, the vertex's tolerance grows to hold `p`'s sphere, but never
    /// past the cap.
    fn coincident_vertex(&mut self, p: Point3, t: f64) -> Option<usize> {
        let mut best: Option<(f64, usize)> = None;
        let pool = &self.pool;
        let vtol = &self.vtol;
        let mut consider = |i: usize| {
            let (Some(q), Some(&v)) = (pool.get(i), vtol.get(i)) else {
                return;
            };
            let d = q.distance(&p);
            let better = match best {
                None => true,
                Some((bd, bi)) => d < bd || (d == bd && i < bi),
            };
            if tol::within(d, tol::between(t, v), p) && better {
                best = Some((d, i));
            }
        };
        // Exact pool vertices lie within `t` of `p`; tolerant ones are
        // searched one by one.
        let reach = (t / CELL).ceil().max(1.0);
        let cells = (2.0 * reach + 1.0).powi(3);
        let c = cell(p);
        // A coordinate so large its cell index saturates has no neighbouring
        // cells to read: the pool is scanned instead (the grid-saturation bug
        // class: `c + dx` would overflow).
        let span = reach.min(MAX_CELLS as f64) as i64;
        let in_grid = c
            .iter()
            .all(|&k| k.checked_sub(span).is_some() && k.checked_add(span).is_some());
        if reach > MAX_CELLS as f64 || cells > pool.len() as f64 || !in_grid {
            (0..pool.len()).for_each(&mut consider);
        } else {
            let reach = span;
            for dx in -reach..=reach {
                for dy in -reach..=reach {
                    for dz in -reach..=reach {
                        let key = [c[0] + dx, c[1] + dy, c[2] + dz];
                        if let Some(ids) = self.grid.get(&key) {
                            ids.iter().for_each(|&i| consider(i));
                        }
                    }
                }
            }
            self.tolerant.iter().for_each(|&i| consider(i));
        }
        let (d, i) = best?;
        let cap = self.cap;
        let v = self.vtol.get_mut(i)?;
        if t > tol::LINEAR || *v > tol::LINEAR {
            let grown = v.max(d + t).min(cap);
            *v = grown;
            if grown > tol::LINEAR && !self.tolerant.contains(&i) {
                self.tolerant.push(i);
            }
            self.widest = self.widest.max(grown);
        }
        Some(i)
    }
}
