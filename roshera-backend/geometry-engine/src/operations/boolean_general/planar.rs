//! The general boolean for operands whose faces are all planes: meet, split
//! curves, split faces, classify and select, ending in the kept faces the
//! sewing stage joins into bodies.
//!
//! The stages, as springrep's `Work::finish` runs them:
//! 1. **Read.** Every face of both operands as its [`Domain`] (phase P3b),
//!    its plane and outward normal, and its loops of edges. A face that is
//!    not a plane, or an edge that is not straight, is refused here.
//! 2. **Meet.** Every operand vertex goes into one [`VertexPool`] at
//!    `LINEAR`. Every edge of one operand meets every face of the other near
//!    it: where it crosses the face's plane, in closed form, kept where the
//!    point is not outside the face; by curve × curve (phase P3a) against the
//!    face's edges where it lies in the face's plane. Two faces whose
//!    vertices all lie within `LINEAR` of each other's plane are coplanar,
//!    and are never intersected.
//! 3. **Split curves.** Every edge, and the line where each pair of
//!    non-coplanar faces' planes meet, cut at the pool's vertices into
//!    pieces (phase P3b `split_curves`); pieces that run together are one.
//! 4. **Split faces.** A line's piece cuts a face of its pair where its
//!    middle is inside that face and not outside the other
//!    (springrep's `cut_inside_both`, `locate_piece`); a coplanar partner's
//!    boundary pieces inside the face cut it too. The face's boundary pieces
//!    and its cuts are arranged into regions ([`arrange`]).
//! 5. **Classify** each region In, Out or On the other operand: On by its
//!    probe point inside a coplanar partner (same or opposite normal), else by
//!    the side of a cut it is bounded by (springrep's `local_class`), else by
//!    ray parity ([`classify`]).
//! 6. **Select** by [`choose`], the one selection table.
//!
//! Ported from springrep `src/boolean/mod.rs` (`Work::finish`,
//! `boundary_trims`, `cut_trim`, `split_faces`, `cut_inside_both`,
//! `locate_piece`, `select`, `local_class`, `classify`, `Class`, `choose`)
//! (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). See
//! `geometry-engine/NOTICE`.
//!
//! Departures: a straight edge crosses a plane in closed form, at a grazing
//! angle too (P3a's curve × surface reads a crossing below its touch angle
//! as a touch it may not polish onto the plane, and refuses it); working
//! faces own their geometry as pool-vertex polygons
//! (every piece of a planar operand is straight), so nothing read from the
//! model is borrowed past this stage; plane × plane lines are built here in
//! closed form; a piece within `LINEAR` of a coplanar partner's boundary is
//! read by the partner's domain (its exact winding), not `exact_side`.

// Reason: faces, pieces, pool vertices and cuts are indexed by positions
// bounded by their own lengths, built together here.
#![allow(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};

use super::arrange::{self, Half, Region};
use super::classify::{self, RayFace};
use super::domain::{Domain, Where};
use super::error::GeneralBooleanError;
use super::face_domain::face_domain;
use super::pool::VertexPool;
use super::split::{split_curves, BaseCurve, Origin, Split};
use super::surface::AnalyticSurface;
use super::tol;
use crate::math::{Point3, Vector2, Vector3};
use crate::operations::BooleanOp;
use crate::primitives::curve::{Curve, Line};
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// The sine below which a cut's side of a face it crosses is not read
/// (springrep's `LOCAL_SINE`).
const LOCAL_SINE: f64 = 1e-3;

/// Where a region of a face lies relative to the other operand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Class {
    In,
    Out,
    /// On a face of the other operand, with the same outward normal or the
    /// opposite one.
    On {
        same: bool,
    },
}

/// The selection table: whether `op` keeps a region of a face of operand
/// `side` (0 for the first) of class `class`, and whether it is turned
/// inside out. Area touching area goes the standard way: a union keeps one
/// copy of coincident faces that face one way and fuses those that face
/// each other; an intersection keeps one copy of the first and drops the
/// second (no volume, so an intersection that is only such a contact is
/// empty); a difference keeps the minuend's face where the tool only rests
/// against it.
pub(crate) fn choose(op: BooleanOp, side: usize, class: Class) -> Option<bool> {
    let a = side == 0;
    match (op, class) {
        (BooleanOp::Union, Class::Out) | (BooleanOp::Intersection, Class::In) => Some(false),
        (BooleanOp::Union | BooleanOp::Intersection, Class::On { same: true }) if a => Some(false),
        (BooleanOp::Difference, Class::Out) if a => Some(false),
        (BooleanOp::Difference, Class::On { same: false }) if a => Some(false),
        (BooleanOp::Difference, Class::In) if !a => Some(true),
        _ => None,
    }
}

/// A face of either operand.
pub(crate) struct OpFace<'m> {
    pub side: usize,
    pub id: FaceId,
    pub dom: Domain<'m>,
    /// A point of its plane.
    pub origin: Point3,
    /// Its outward unit normal.
    pub normal: Vector3,
    /// The plane's frame seen from outside: `e1 × e2 = normal`.
    pub e1: Vector3,
    pub e2: Vector3,
    /// Its loops as `(edge, runs from the edge's start vertex)`.
    pub loops: Vec<Vec<(u32, bool)>>,
    pub bbox: (Point3, Point3),
}

/// An edge of an operand, read once.
struct OpEdge<'m> {
    curve: &'m dyn Curve,
    range: (f64, f64),
    /// The pool vertices at the curve's start and end of the range.
    ends: (usize, usize),
    /// Whether the curve runs from the edge's start vertex.
    forward: bool,
    base: usize,
}

/// A face of the result before sewing: a region of an operand face, turned
/// inside out where the table says.
#[derive(Clone, Debug)]
pub(crate) struct KeptFace {
    /// A point of its plane.
    pub origin: Point3,
    /// Its outward unit normal.
    pub normal: Vector3,
    pub e1: Vector3,
    pub e2: Vector3,
    /// Its loops, outer first, keeping the material on their left seen from
    /// outside.
    pub loops: Vec<Vec<Half>>,
    /// The operand face it was cut from.
    pub from: (usize, FaceId),
}

impl KeptFace {
    /// Turns the face inside out.
    pub(crate) fn flip(&mut self) {
        self.normal = -self.normal;
        self.e2 = self.normal.cross(&self.e1);
        for l in &mut self.loops {
            l.reverse();
            for h in l.iter_mut() {
                *h = h.reversed();
            }
        }
    }

    /// `p` in the face's plane frame.
    pub(crate) fn uv(&self, p: Point3) -> Vector2 {
        let d = p - self.origin;
        Vector2::new(d.dot(&self.e1), d.dot(&self.e2))
    }
}

/// What the read-and-compute pass hands the sewing stage: the pool's points,
/// each piece's end vertices, and the kept faces.
pub(crate) struct Selected {
    pub points: Vec<Point3>,
    pub pieces: Vec<(usize, usize)>,
    pub faces: Vec<KeptFace>,
}

/// One region's account, for the tests of the arrangement's contract.
#[derive(Clone, Debug)]
pub(crate) struct FaceSplit {
    pub side: usize,
    pub face: FaceId,
    /// The face's own area.
    pub area: f64,
    /// Each region's loops as pool-vertex polygons in the face's plane
    /// frame, outer first.
    pub regions: Vec<Vec<Vec<Vector2>>>,
    /// Each region's loops as `(piece, from, to)`.
    pub halves: Vec<Vec<Vec<(usize, usize, usize)>>>,
    /// The face's boundary pieces, each once.
    pub boundary: Vec<usize>,
    /// The face's cuts, each once.
    pub cuts: Vec<usize>,
    /// Each region's class.
    pub classes: Vec<Class>,
}

fn grow(bb: &mut (Point3, Point3), p: Point3) {
    bb.0 = bb.0.min(&p);
    bb.1 = bb.1.max(&p);
}

fn padded(bb: (Point3, Point3), pad: f64) -> (Point3, Point3) {
    let v = Vector3::new(pad, pad, pad);
    (bb.0 - v, bb.1 + v)
}

fn overlap(a: &(Point3, Point3), b: &(Point3, Point3)) -> bool {
    a.0.x <= b.1.x
        && b.0.x <= a.1.x
        && a.0.y <= b.1.y
        && b.0.y <= a.1.y
        && a.0.z <= b.1.z
        && b.0.z <= a.1.z
}

const EMPTY_BOX: (Point3, Point3) = (
    Vector3 {
        x: f64::INFINITY,
        y: f64::INFINITY,
        z: f64::INFINITY,
    },
    Vector3 {
        x: f64::NEG_INFINITY,
        y: f64::NEG_INFINITY,
        z: f64::NEG_INFINITY,
    },
);

/// The faces of solid `solid`: its outer shell's, its peers' and its voids'.
pub(crate) fn solid_faces(model: &BRepModel, solid: SolidId) -> Result<Vec<FaceId>> {
    let s = model
        .solids
        .get(solid)
        .ok_or(GeneralBooleanError::Missing("operand solid"))?;
    let mut out = Vec::new();
    for &sh in std::iter::once(&s.outer_shell)
        .chain(s.peer_shells.iter())
        .chain(s.inner_shells.iter())
    {
        let shell = model
            .shells
            .get(sh)
            .ok_or(GeneralBooleanError::Missing("shell"))?;
        out.extend(shell.faces.iter().copied());
    }
    Ok(out)
}

/// The whole read-and-compute pass.
pub(crate) struct Work<'m> {
    pub faces: Vec<OpFace<'m>>,
    edges: [BTreeMap<u32, OpEdge<'m>>; 2],
    pub pool: VertexPool,
    coplanar: Vec<Vec<usize>>,
    pub split: Split,
    /// Each cut base's face pair, by `Origin::Branch` index.
    cut_pairs: Vec<(usize, usize)>,
    /// Each face's boundary loops as half-edges.
    boundary: Vec<Vec<Vec<Half>>>,
    /// Each face's cuts.
    cuts: Vec<BTreeSet<usize>>,
}

impl<'m> Work<'m> {
    /// Stages 1 to 3, and the boundary and cuts of every face.
    pub(crate) fn new(model: &'m BRepModel, a: SolidId, b: SolidId) -> Result<Work<'m>> {
        let mut faces: Vec<OpFace<'m>> = Vec::new();
        for (side, solid) in [a, b].into_iter().enumerate() {
            for fid in solid_faces(model, solid)? {
                faces.push(read_face(model, side, solid, fid)?);
            }
        }
        let mut pool = VertexPool::new(tol::LINEAR)?;
        let mut edges: [BTreeMap<u32, OpEdge<'m>>; 2] = [BTreeMap::new(), BTreeMap::new()];
        for f in &faces {
            for &(eid, _) in f.loops.iter().flatten() {
                if edges[f.side].contains_key(&eid) {
                    continue;
                }
                let e = read_edge(model, eid, &mut pool)?;
                edges[f.side].insert(eid, e);
            }
        }
        let mut w = Work {
            faces,
            edges,
            pool,
            coplanar: Vec::new(),
            split: Split {
                pieces: Vec::new(),
                of_base: Vec::new(),
            },
            cut_pairs: Vec::new(),
            boundary: Vec::new(),
            cuts: Vec::new(),
        };
        w.find_coplanar();
        w.meet()?;
        let lines = w.plane_lines();
        w.split_all(&lines)?;
        w.face_pieces()?;
        Ok(w)
    }

    fn sides(&self, side: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.faces.len()).filter(move |&i| self.faces[i].side == side)
    }

    /// Coplanar pairs: every vertex of each within `LINEAR` of the other's
    /// plane.
    fn find_coplanar(&mut self) {
        let n = self.faces.len();
        let mut coplanar = vec![Vec::new(); n];
        let pts = |f: &OpFace| -> Vec<Point3> {
            f.loops
                .iter()
                .flatten()
                .filter_map(|&(e, _)| {
                    let oe = self.edges[f.side].get(&e)?;
                    self.pool.point(oe.ends.0)
                })
                .collect()
        };
        for fa in self.sides(0) {
            for fb in self.sides(1) {
                let (x, y) = (&self.faces[fa], &self.faces[fb]);
                if !overlap(&padded(x.bbox, tol::LINEAR), &padded(y.bbox, tol::LINEAR)) {
                    continue;
                }
                if x.normal.cross(&y.normal).magnitude() > 1e-6 {
                    continue;
                }
                let on = |f: &OpFace, ps: &[Point3]| {
                    ps.iter()
                        .all(|p| f.normal.dot(&(*p - f.origin)).abs() <= tol::LINEAR)
                };
                if on(x, &pts(y)) && on(y, &pts(x)) {
                    coplanar[fa].push(fb);
                    coplanar[fb].push(fa);
                }
            }
        }
        self.coplanar = coplanar;
    }

    /// Stage 2: every edge of one operand meets every face of the other near
    /// it, each meeting into the pool.
    fn meet(&mut self) -> Result<()> {
        let mut found: Vec<Point3> = Vec::new();
        for s in 0..2 {
            for oe in self.edges[s].values() {
                let (Some(p0), Some(p1)) = (self.pool.point(oe.ends.0), self.pool.point(oe.ends.1))
                else {
                    continue;
                };
                let mut ebox = EMPTY_BOX;
                grow(&mut ebox, p0);
                grow(&mut ebox, p1);
                let ebox = padded(ebox, tol::LINEAR);
                for g in self.sides(1 - s) {
                    let gf = &self.faces[g];
                    if !overlap(&ebox, &padded(gf.bbox, tol::LINEAR)) {
                        continue;
                    }
                    let in_plane = |p: Point3| gf.normal.dot(&(p - gf.origin)).abs() <= tol::LINEAR;
                    if in_plane(p0) && in_plane(p1) {
                        self.meet_edges(oe, 1 - s, g, &mut found)?;
                        continue;
                    }
                    // A straight edge crosses the plane where the signed
                    // distances of its ends change sign: in closed form, at
                    // a grazing angle too. An end within the tolerance of
                    // the plane is the meeting, a vertex already pooled.
                    let (d0, d1) = (
                        gf.normal.dot(&(p0 - gf.origin)),
                        gf.normal.dot(&(p1 - gf.origin)),
                    );
                    if d0.abs() <= tol::LINEAR
                        || d1.abs() <= tol::LINEAR
                        || (d0 > 0.0) == (d1 > 0.0)
                    {
                        continue;
                    }
                    let q = p0 + (p1 - p0) * (d0 / (d0 - d1));
                    if gf.dom.locate(q) != Where::Outside {
                        found.push(q);
                    }
                }
            }
        }
        for p in found {
            self.pool.vertex(p)?;
        }
        Ok(())
    }

    /// An edge lying in face `g`'s plane meets its boundary edges.
    fn meet_edges(
        &self,
        oe: &OpEdge,
        side: usize,
        g: usize,
        found: &mut Vec<Point3>,
    ) -> Result<()> {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        for &(hid, _) in self.faces[g].loops.iter().flatten() {
            if !seen.insert(hid) {
                continue;
            }
            let Some(he) = self.edges[side].get(&hid) else {
                continue;
            };
            let meet = super::cci::curve_curve(oe.curve, oe.range, he.curve, he.range)?;
            found.extend(meet.hits.iter().map(|h| h.point));
        }
        Ok(())
    }

    /// The line where each pair of non-coplanar faces' planes meet, over the
    /// pair's boxes.
    fn plane_lines(&mut self) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        for fa in self.sides(0) {
            for fb in self.sides(1) {
                if self.coplanar[fa].contains(&fb) {
                    continue;
                }
                let (x, y) = (&self.faces[fa], &self.faces[fb]);
                if !overlap(&padded(x.bbox, tol::LINEAR), &padded(y.bbox, tol::LINEAR)) {
                    continue;
                }
                let d = x.normal.cross(&y.normal);
                let sin = d.magnitude();
                if sin <= 1e-12 {
                    continue;
                }
                let d = d * (1.0 / sin);
                // From the middle of the pair's box, projected into the first
                // plane, square to the line within that plane to the second:
                // its distance from the second plane over the sine. Solving
                // the two plane equations together loses every digit the
                // planes share when they nearly coincide.
                let m = (x.bbox.0 + x.bbox.1 + y.bbox.0 + y.bbox.1) * 0.25;
                let c = m - x.normal * x.normal.dot(&(m - x.origin));
                let w = x.normal.cross(&d);
                let p = c + w * (y.normal.dot(&(c - y.origin)) / sin);
                let mut bb = x.bbox;
                grow(&mut bb, y.bbox.0);
                grow(&mut bb, y.bbox.1);
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for cx in [bb.0.x, bb.1.x] {
                    for cy in [bb.0.y, bb.1.y] {
                        for cz in [bb.0.z, bb.1.z] {
                            let t = (Vector3::new(cx, cy, cz) - p).dot(&d);
                            lo = lo.min(t);
                            hi = hi.max(t);
                        }
                    }
                }
                let pad = 1.0 + (hi - lo);
                let (lo, hi) = (lo - pad, hi + pad);
                if !(lo.is_finite() && hi.is_finite()) {
                    continue;
                }
                lines.push(Line::new(p + d * lo, p + d * hi));
                pairs.push((fa, fb));
            }
        }
        self.cut_pairs = pairs;
        lines
    }

    /// Stage 3: every edge and every plane line cut at the pool's vertices.
    fn split_all(&mut self, lines: &[Line]) -> Result<()> {
        let mut bases: Vec<BaseCurve> = Vec::new();
        for s in 0..2 {
            for (&eid, oe) in self.edges[s].iter_mut() {
                oe.base = bases.len();
                bases.push(BaseCurve {
                    curve: oe.curve,
                    range: oe.range,
                    closed: false,
                    ends: Some(oe.ends),
                    tol: tol::LINEAR,
                    origin: Origin::Edge(eid),
                });
            }
        }
        for (k, line) in lines.iter().enumerate() {
            bases.push(BaseCurve {
                curve: line,
                range: (0.0, 1.0),
                closed: false,
                ends: None,
                tol: tol::LINEAR,
                origin: Origin::Branch(k),
            });
        }
        self.split = split_curves(&bases, &mut self.pool)?;
        Ok(())
    }

    fn point(&self, v: usize) -> Point3 {
        self.pool.point(v).unwrap_or(Point3::ZERO)
    }

    fn ends(&self, piece: usize) -> Option<(usize, usize)> {
        self.split.pieces.get(piece).and_then(|p| p.ends)
    }

    fn piece_mid(&self, piece: usize) -> Option<Point3> {
        let (a, b) = self.ends(piece)?;
        Some((self.point(a) + self.point(b)) * 0.5)
    }

    /// Stage 4's inputs: each face's boundary as half-edges along the pieces
    /// of its edges, and its cuts.
    fn face_pieces(&mut self) -> Result<()> {
        let n = self.faces.len();
        let mut boundary = Vec::with_capacity(n);
        for f in &self.faces {
            let mut loops = Vec::new();
            for lp in &f.loops {
                let mut halves: Vec<Half> = Vec::new();
                for &(eid, fwd) in lp {
                    let oe = self.edges[f.side]
                        .get(&eid)
                        .ok_or(GeneralBooleanError::Missing("edge"))?;
                    let mut seq: Vec<usize> = self.split.of_base[oe.base].clone();
                    let along = fwd == oe.forward;
                    if !along {
                        seq.reverse();
                    }
                    let start = if along { oe.ends.0 } else { oe.ends.1 };
                    let start_point = self.point(start);
                    let mut prev: Option<usize> = None;
                    for p in seq {
                        let Some((a, b)) = self.ends(p) else {
                            return Err(GeneralBooleanError::Arrangement(
                                "an edge's piece has no end vertices",
                            ));
                        };
                        let (from, to) = match prev {
                            None => {
                                if self.point(a).distance(&start_point)
                                    <= self.point(b).distance(&start_point)
                                {
                                    (a, b)
                                } else {
                                    (b, a)
                                }
                            }
                            Some(v) if v == a => (a, b),
                            Some(v) if v == b => (b, a),
                            Some(_) => {
                                return Err(GeneralBooleanError::Arrangement(
                                    "an edge's pieces do not chain",
                                ))
                            }
                        };
                        if from != to {
                            halves.push(Half { piece: p, from, to });
                        }
                        prev = Some(to);
                    }
                }
                if halves.is_empty() {
                    continue;
                }
                let closes = halves.windows(2).all(|w| w[0].to == w[1].from)
                    && halves.last().map(|h| h.to) == halves.first().map(|h| h.from);
                if !closes {
                    return Err(GeneralBooleanError::Arrangement(
                        "a face's loop does not close over its pieces",
                    ));
                }
                loops.push(halves);
            }
            boundary.push(loops);
        }
        let mut cuts: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let base_count = self.split.of_base.len();
        let lines = self.cut_pairs.len();
        for k in 0..lines {
            let bi = base_count - lines + k;
            let (fa, fb) = self.cut_pairs[k];
            for &p in &self.split.of_base[bi] {
                let wa = self.locate_piece(fa, p);
                let wb = self.locate_piece(fb, p);
                if matches!(wa, Where::Inside(_)) && wb != Where::Outside {
                    cuts[fa].insert(p);
                }
                if matches!(wb, Where::Inside(_)) && wa != Where::Outside {
                    cuts[fb].insert(p);
                }
            }
        }
        // A coplanar partner's boundary pieces inside the face cut it.
        for f in 0..n {
            for &g in &self.coplanar[f] {
                for h in boundary[g].iter().flatten() {
                    if matches!(self.locate_piece(f, h.piece), Where::Inside(_)) {
                        cuts[f].insert(h.piece);
                    }
                }
            }
        }
        for f in 0..n {
            let own: BTreeSet<usize> = boundary[f].iter().flatten().map(|h| h.piece).collect();
            cuts[f].retain(|p| !own.contains(p));
        }
        self.boundary = boundary;
        self.cuts = cuts;
        Ok(())
    }

    /// Where piece `p` lies in face `f`: as its middle does (springrep's
    /// `locate_piece`, without its exact side for a piece whose middle lies
    /// within the tolerance of the boundary but not along one trim: no
    /// planar case in the tests or the suite's box families needs it, so it
    /// waits for the curved faces of phase P3d).
    fn locate_piece(&self, f: usize, p: usize) -> Where {
        match self.piece_mid(p) {
            Some(mid) => self.faces[f].dom.locate(mid),
            None => Where::Outside,
        }
    }

    /// The pool vertex `v` in face `f`'s plane frame.
    fn uv(&self, f: usize, v: usize) -> Vector2 {
        let face = &self.faces[f];
        let d = self.point(v) - face.origin;
        Vector2::new(d.dot(&face.e1), d.dot(&face.e2))
    }

    /// Stage 4: face `f`'s regions.
    pub(crate) fn regions(&self, f: usize) -> Result<Vec<Region>> {
        let cuts: Vec<Half> = self.cuts[f]
            .iter()
            .filter_map(|&p| {
                let (a, b) = self.ends(p)?;
                Some(Half {
                    piece: p,
                    from: a,
                    to: b,
                })
            })
            .collect();
        let at = |v: usize| self.uv(f, v);
        arrange::split(&at, self.boundary[f].clone(), cuts)
            .map_err(|e| GeneralBooleanError::Arrangement(e.what()))
    }

    /// The faces of operand `side` as a ray reads them.
    fn ray_faces(&self, side: usize) -> Vec<RayFace<'_>> {
        self.sides(side)
            .map(|i| {
                let f = &self.faces[i];
                RayFace {
                    origin: f.origin,
                    normal: f.normal,
                    bbox: padded(f.bbox, tol::LINEAR),
                    locate: Box::new(move |p| f.dom.locate(p)),
                }
            })
            .collect()
    }

    /// Whether a region of face `f` lies inside the other operand, read
    /// where one of its cuts crosses the inside of a face of that operand:
    /// the region runs into it when the direction into the region, square
    /// to the cut in its plane, opposes that face's outward normal
    /// (springrep's `local_class`). `None` where no cut decides.
    fn local_class(&self, f: usize, region: &Region) -> Option<bool> {
        let face = &self.faces[f];
        for h in region.iter().flatten() {
            let piece = self.split.pieces.get(h.piece)?;
            for o in &piece.origins {
                let Origin::Branch(k) = *o else { continue };
                let Some(&(fa, fb)) = self.cut_pairs.get(k) else {
                    continue;
                };
                let g = if fa == f {
                    fb
                } else if fb == f {
                    fa
                } else {
                    continue;
                };
                let Some(mid) = self.piece_mid(h.piece) else {
                    continue;
                };
                if !matches!(self.faces[g].dom.locate(mid), Where::Inside(_)) {
                    continue;
                }
                let travel = self.point(h.to) - self.point(h.from);
                let into = face.normal.cross(&travel);
                let len = into.magnitude();
                if len <= 0.0 {
                    continue;
                }
                let s = into.dot(&self.faces[g].normal) / len;
                if s.abs() >= LOCAL_SINE {
                    return Some(s < 0.0);
                }
            }
        }
        None
    }

    /// Stage 5: the class of a region of face `f`.
    fn classify(&self, f: usize, region: &Region, other: &[RayFace]) -> Result<Class> {
        let undecided = || GeneralBooleanError::Undecided {
            face: self.faces[f].id,
        };
        let polys: Vec<Vec<Vector2>> = region
            .iter()
            .map(|l| l.iter().map(|h| self.uv(f, h.from)).collect())
            .collect();
        let (q, _) = arrange::interior_point(&polys).ok_or_else(undecided)?;
        let face = &self.faces[f];
        let p = face.origin + face.e1 * q.x + face.e2 * q.y;
        for &g in &self.coplanar[f] {
            let gf = &self.faces[g];
            let on = match gf.dom.locate(p) {
                Where::Inside(_) => true,
                // The region is thinner than twice the tolerance here. It was
                // cut along every stretch of the partner's boundary that
                // crosses it, so its interior lies wholly on one side: the
                // exact one.
                Where::Boundary => gf.dom.winding(gf.dom.surface.project(p)) != 0,
                Where::Outside => false,
            };
            if on {
                return Ok(Class::On {
                    same: face.normal.dot(&gf.normal) > 0.0,
                });
            }
        }
        let inside = self
            .local_class(f, region)
            .or_else(|| classify::contains(other, p))
            .ok_or_else(undecided)?;
        Ok(if inside { Class::In } else { Class::Out })
    }

    /// Stages 4 to 6: every face split, each region classified and kept or
    /// dropped. Also returns each face's account.
    pub(crate) fn select(&self, op: BooleanOp) -> Result<(Selected, Vec<FaceSplit>)> {
        let rays = [self.ray_faces(0), self.ray_faces(1)];
        let reach: [(Point3, Point3); 2] = [0, 1].map(|s| {
            let mut bb = EMPTY_BOX;
            for i in self.sides(s) {
                grow(&mut bb, self.faces[i].bbox.0);
                grow(&mut bb, self.faces[i].bbox.1);
            }
            padded(bb, tol::LINEAR)
        });
        let mut kept = Vec::new();
        let mut accounts = Vec::new();
        for f in 0..self.faces.len() {
            let face = &self.faces[f];
            let regions = self.regions(f)?;
            let apart = !overlap(&padded(face.bbox, tol::LINEAR), &reach[1 - face.side]);
            let mut classes = Vec::with_capacity(regions.len());
            for region in &regions {
                let class = if apart {
                    Class::Out
                } else {
                    self.classify(f, region, &rays[1 - face.side])?
                };
                classes.push(class);
                let Some(flip) = choose(op, face.side, class) else {
                    continue;
                };
                let mut out = KeptFace {
                    origin: face.origin,
                    normal: face.normal,
                    e1: face.e1,
                    e2: face.e2,
                    loops: region.clone(),
                    from: (face.side, face.id),
                };
                if flip {
                    out.flip();
                }
                kept.push(out);
            }
            accounts.push(self.account(f, &regions, classes));
        }
        let points = (0..self.pool.len()).map(|v| self.point(v)).collect();
        let pieces = self
            .split
            .pieces
            .iter()
            .map(|p| p.ends.unwrap_or((usize::MAX, usize::MAX)))
            .collect();
        Ok((
            Selected {
                points,
                pieces,
                faces: kept,
            },
            accounts,
        ))
    }

    fn account(&self, f: usize, regions: &[Region], classes: Vec<Class>) -> FaceSplit {
        let poly =
            |l: &Vec<Half>| -> Vec<Vector2> { l.iter().map(|h| self.uv(f, h.from)).collect() };
        let area = self.boundary[f]
            .iter()
            .map(|l| arrange::polygon_area(&poly(l)))
            .sum();
        FaceSplit {
            side: self.faces[f].side,
            face: self.faces[f].id,
            area,
            regions: regions
                .iter()
                .map(|r| r.iter().map(&poly).collect())
                .collect(),
            halves: regions
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|l| l.iter().map(|h| (h.piece, h.from, h.to)).collect())
                        .collect()
                })
                .collect(),
            boundary: {
                let mut b: Vec<usize> =
                    self.boundary[f].iter().flatten().map(|h| h.piece).collect();
                b.sort_unstable();
                b.dedup();
                b
            },
            cuts: self.cuts[f].iter().copied().collect(),
            classes,
        }
    }

    /// Whether the operands meet anywhere: a face cut, or a coplanar pair.
    pub(crate) fn touches(&self) -> bool {
        self.cuts.iter().any(|c| !c.is_empty()) || self.coplanar.iter().any(|c| !c.is_empty())
    }
}

/// Face `fid` of operand `side` (solid `solid`), read: refused unless its
/// surface is a plane.
fn read_face<'m>(
    model: &'m BRepModel,
    side: usize,
    solid: SolidId,
    fid: FaceId,
) -> Result<OpFace<'m>> {
    let face = model
        .faces
        .get(fid)
        .ok_or(GeneralBooleanError::Missing("face"))?;
    let ks = model
        .surfaces
        .get(face.surface_id)
        .ok_or(GeneralBooleanError::Missing("surface"))?;
    let not_planar = GeneralBooleanError::NotPlanar { solid, face: fid };
    let frame = match AnalyticSurface::from_surface(ks) {
        Ok(AnalyticSurface::Plane { frame }) => frame,
        _ => return Err(not_planar),
    };
    let dom = face_domain(model, fid)?;
    let normal = if dom.reversed { -frame.z } else { frame.z };
    let e1 = frame.x;
    let e2 = normal.cross(&e1);
    let mut loops = Vec::new();
    let mut bbox = EMPTY_BOX;
    for &lid in std::iter::once(&face.outer_loop).chain(face.inner_loops.iter()) {
        let lp = model
            .loops
            .get(lid)
            .ok_or(GeneralBooleanError::Missing("loop"))?;
        if lp.edges.is_empty() {
            continue;
        }
        let mut uses = Vec::with_capacity(lp.edges.len());
        for (&e, &fwd) in lp.edges.iter().zip(&lp.orientations) {
            let edge = model
                .edges
                .get(e)
                .ok_or(GeneralBooleanError::Missing("edge"))?;
            for v in [edge.start_vertex, edge.end_vertex] {
                let p = model
                    .vertices
                    .get(v)
                    .ok_or(GeneralBooleanError::Missing("vertex"))?
                    .point();
                grow(&mut bbox, p);
            }
            uses.push((e, fwd));
        }
        loops.push(uses);
    }
    Ok(OpFace {
        side,
        id: fid,
        dom,
        origin: frame.origin,
        normal,
        e1,
        e2,
        loops,
        bbox: padded(bbox, tol::LINEAR),
    })
}

/// Edge `eid`, read: refused unless it is straight; its vertices go into the
/// pool.
fn read_edge<'m>(model: &'m BRepModel, eid: u32, pool: &mut VertexPool) -> Result<OpEdge<'m>> {
    let edge = model
        .edges
        .get(eid)
        .ok_or(GeneralBooleanError::Missing("edge"))?;
    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or(GeneralBooleanError::Missing("curve"))?;
    let (r0, r1) = (edge.param_range.start, edge.param_range.end);
    let at = |t: f64| -> Result<Point3> {
        curve
            .point_at(t)
            .map_err(|_| GeneralBooleanError::NotLine { edge: eid })
    };
    let (c0, c1) = (at(r0)?, at(r1)?);
    let chord = c1 - c0;
    let len = chord.magnitude();
    for f in [0.25, 0.5, 0.75] {
        let q = at(r0 + (r1 - r0) * f)?;
        let off = if len > 0.0 {
            (q - c0).cross(&chord).magnitude() / len
        } else {
            q.distance(&c0)
        };
        if off > tol::LINEAR {
            return Err(GeneralBooleanError::NotLine { edge: eid });
        }
    }
    let vp = |v: u32| -> Result<Point3> {
        Ok(model
            .vertices
            .get(v)
            .ok_or(GeneralBooleanError::Missing("vertex"))?
            .point())
    };
    let (s, e) = (
        pool.vertex(vp(edge.start_vertex)?)?,
        pool.vertex(vp(edge.end_vertex)?)?,
    );
    let forward = edge.orientation.is_forward();
    Ok(OpEdge {
        curve,
        range: (r0, r1),
        ends: if forward { (s, e) } else { (e, s) },
        forward,
        base: usize::MAX,
    })
}
