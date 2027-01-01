//! Where a foot of the ball goes over a smooth edge of the face it is on and rolls on on
//! the face across it: an earlier round along the edge of a ledge too narrow for the foot.
//!
//! The edge does not end at the rim, so the boundary of the narrow face, there and back
//! round what stands on it, opens into the one it has on the other side of the ledge. From
//! where the foot goes over to where it comes back nothing of the edge is left; at an end of
//! the blend that is where the face the blend ends on goes on over the edge.

use std::collections::HashSet;

use super::course::{End, SMOOTH};
use super::join::{edge_between, Chain};
use super::path::{missing, wrong, Crossing, Path, Size};
use super::wall::Off;
use crate::math::{Point3, Tolerance};
use crate::operations::edge_classification::find_adjacent_faces;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Where the foot on one side is over a smooth edge of its face.
#[derive(Clone, Copy, Debug)]
pub(super) struct Over {
    pub edge: EdgeId,
    /// The face it leaves, and the one it rolls on on.
    pub face: FaceId,
    pub beyond: FaceId,
    /// The places it goes over and comes back, round past the first place of the rim if the
    /// second is the smaller; without end where it is over at an end of the blend.
    pub span: [f64; 2],
    /// Where on the edge that is; at an end, where the face there goes over it.
    pub on_edge: [f64; 2],
}

impl Over {
    /// Whether the foot is over the edge at `place`.
    pub(super) fn holds(&self, place: f64) -> bool {
        let [from, to] = self.span;
        if from <= to {
            from <= place && place <= to
        } else {
            place >= from || place <= to
        }
    }

    /// Whether it is over the edge at the blend's first end, or its last.
    pub(super) fn at_end(&self, e: usize) -> bool {
        self.span[e].is_infinite()
    }
}

impl Path<'_> {
    /// Finds them, for a ball: what is cut back flat stays on the face it is measured along.
    pub(super) fn find_overs(&mut self) -> OperationResult<()> {
        if !matches!(self.size, Size::Ball(_)) || self.by_apex {
            return Ok(());
        }
        let mut found = [Vec::new(), Vec::new()];
        for k in [0, 1] {
            for face in self.faces_on(k) {
                for (edge, forward, beyond) in self.smooth_beside(face)? {
                    found[k].extend(self.over(k, face, (edge, forward), beyond)?);
                }
            }
            let mut faces: Vec<FaceId> = found[k].iter().map(|o: &Over| o.beyond).collect();
            faces.sort_unstable();
            faces.dedup();
            if faces.len() < found[k].len() {
                return Err(wrong("it goes over onto one face beside it twice"));
            }
        }
        if found.iter().all(Vec::is_empty) {
            return Ok(());
        }
        self.overs = found;
        // Where the ball rests otherwise, it goes from face to face elsewhere.
        self.settle_crossings()?;
        for k in [0, 1] {
            for over in &self.overs[k] {
                self.lies_beyond(k, over)?;
            }
        }
        Ok(())
    }

    /// The faces the feet on side `k` are on.
    pub(super) fn faces_on(&self, k: usize) -> Vec<FaceId> {
        let mut faces: Vec<FaceId> = self.crossings[k].iter().map(|c| c.faces[1]).collect();
        faces.push(self.rim_face(k, 0.0));
        faces.extend(self.overs[k].iter().map(|o| o.beyond));
        faces.sort_unstable();
        faces.dedup();
        faces
    }

    /// The edges of `face` in other loops than the rim's that it goes on over smoothly, each
    /// with whether it has the face on its left, seen from outside, and the face across it.
    fn smooth_beside(&self, face: FaceId) -> OperationResult<Vec<(EdgeId, bool, FaceId)>> {
        let f = self.model.faces.get(face);
        let f = f.ok_or_else(|| missing("a face"))?;
        let out = f.orientation.is_forward();
        let rim: HashSet<EdgeId> = self.links.iter().map(|l| l.edge).collect();
        let mut all = Vec::new();
        for l in f.all_loops() {
            let Some(l) = self.model.loops.get(l) else {
                continue;
            };
            if l.edges.iter().any(|e| rim.contains(e)) {
                continue;
            }
            for (&edge, &forward) in l.edges.iter().zip(&l.orientations) {
                let faces = find_adjacent_faces(self.model, edge);
                let Some(&beyond) = faces.iter().find(|f| **f != face) else {
                    continue;
                };
                let e = self.model.edges.get(edge);
                let e = e.ok_or_else(|| missing("an edge"))?;
                let p = e.evaluate(0.5, &self.model.curves)?;
                let [mut one, mut other] = self.walls([face, beyond])?;
                let (Some((_, a, _)), Some((_, b, _))) = (one.off(p), other.off(p)) else {
                    continue;
                };
                if a.cross(&b).magnitude() <= SMOOTH && a.dot(&b) > 0.0 {
                    all.push((edge, forward == out, beyond));
                }
            }
        }
        Ok(all)
    }

    /// Where the foot on `face` is over its edge `side`, across which is `beyond`.
    fn over(
        &self,
        k: usize,
        face: FaceId,
        side: (EdgeId, bool),
        beyond: FaceId,
    ) -> OperationResult<Vec<Over>> {
        const LOOKS: usize = 48;
        let looks = LOOKS * self.links.len();
        let step = 1.0 / LOOKS as f64;
        // Where on the edge the foot is nearest, if the edge is between it and the rim.
        let past = |place: f64| -> OperationResult<Option<f64>> {
            let place = self.on_it(place);
            if self.face_at(k, place) != face {
                return Ok(None);
            }
            let faces = [self.face_at(0, place), self.face_at(1, place)];
            let foot = self.section(faces, place)?.feet[k];
            let rim = self.inside(face, side, self.at(place)?.0)?;
            let foot = self.inside(face, side, foot)?;
            Ok(match (rim, foot) {
                (Some((from, ..)), Some((to, t, _))) if from > 0.0 && to < 0.0 => Some(t),
                _ => None,
            })
        };
        let open = self.ends.is_some();
        let mut told = Vec::with_capacity(looks + 1);
        for i in 0..=looks {
            // A place where it rests nowhere is told of by what comes after.
            let Ok(t) = past(i as f64 * step) else {
                return Ok(Vec::new());
            };
            told.push(t);
        }
        // A rim that is closed is looked round from where the foot is not over.
        let first = if open {
            Some(0)
        } else {
            told.iter().position(Option::is_none)
        };
        let Some(first) = first else {
            return Ok(Vec::new());
        };
        let count = if open { looks + 1 } else { looks };
        let is_over = |i: usize| told[if open { i } else { (first + i) % looks }].is_some();
        let place = |i: usize| (first + i) as f64 * step;
        let turns = |mut off: f64, mut on: f64| -> OperationResult<f64> {
            for _ in 0..80 {
                let middle = 0.5 * (off + on);
                if past(middle)?.is_some() {
                    on = middle;
                } else {
                    off = middle;
                }
            }
            Ok(on)
        };
        let mut out = Vec::new();
        let mut i = 0;
        while i < count {
            if !is_over(i) {
                i += 1;
                continue;
            }
            let from = i;
            while i < count && is_over(i) {
                i += 1;
            }
            let last = i - 1;
            let mut span = [f64::NEG_INFINITY, f64::INFINITY];
            let mut on_edge = [0.0; 2];
            for (e, (at, open_there)) in [(from, open && from == 0), (last, open && last == looks)]
                .into_iter()
                .enumerate()
            {
                if open_there {
                    let near = past(place(at))?.ok_or_else(|| missing("a place"))?;
                    on_edge[e] = self.end_goes_over(e, side.0, near)?;
                } else {
                    let beside = if e == 0 {
                        place(at) - step
                    } else {
                        place(at) + step
                    };
                    let at = turns(beside, place(at))?;
                    on_edge[e] = past(at)?.ok_or_else(|| missing("a place"))?;
                    span[e] = self.on_it(at);
                }
            }
            out.push(Over {
                edge: side.0,
                face,
                beyond,
                span,
                on_edge,
            });
        }
        Ok(out)
    }

    /// Where on `edge`, near its place `near`, the face at the first end of the blend or its
    /// last goes over it.
    fn end_goes_over(&self, e: usize, edge: EdgeId, near: f64) -> OperationResult<f64> {
        const STEPS: usize = 40;
        const STEP: f64 = 1e-5;
        let none = || wrong("the face at its end does not come to an edge it goes over");
        let on = match self.ends.map(|ends| ends[e].1) {
            Some(End::Cut { on, .. } | End::Trim { on, with: None, .. }) => on,
            _ => {
                return Err(wrong(
                    "it goes over an edge beside it where it meets another at its end",
                ))
            }
        };
        let edge = self.model.edges.get(edge);
        let edge = edge.ok_or_else(|| missing("an edge"))?;
        let off = |t: f64| -> OperationResult<f64> {
            let [mut wall, _] = self.walls([on; 2])?;
            let p = edge.evaluate(t, &self.model.curves)?;
            Ok(wall.off(p).ok_or_else(none)?.0)
        };
        let mut t = near;
        for _ in 0..STEPS {
            let here = off(t)?;
            if here.abs() <= 1e-3 * self.tol.distance() {
                return Ok(t);
            }
            let rate = (off(t + STEP)? - off(t - STEP)?) / (2.0 * STEP);
            t -= here / rate;
            if !(t > STEP && t < 1.0 - STEP) {
                break;
            }
        }
        Err(none())
    }

    /// The place by the blend's first end or its last where the foot on side `k` comes to
    /// the surface of `on`, the face there.
    pub(super) fn comes_to(&self, k: usize, e: usize, on: FaceId) -> OperationResult<f64> {
        const STEPS: usize = 40;
        const STEP: f64 = 1e-5;
        let none = || wrong("a side of it does not come to the face at its end");
        let off = |place: f64| -> OperationResult<f64> {
            let [mut wall, _] = self.walls([on; 2])?;
            let foot = self.section_at(place)?.feet[k];
            Ok(wall.off(foot).ok_or_else(none)?.0)
        };
        let start = self.end_place(e);
        let mut place = start;
        for _ in 0..STEPS {
            let here = off(place)?;
            if here.abs() <= 1e-3 * self.tol.distance() {
                return Ok(place);
            }
            let rate = (off(place + STEP)? - off(place - STEP)?) / (2.0 * STEP);
            place -= here / rate;
            if !((place - start).abs() <= 0.5 * self.round()) {
                break;
            }
        }
        Err(none())
    }

    /// That the foot of `over` on side `k` is on the face it goes over onto, and comes there
    /// smoothly.
    fn lies_beyond(&self, k: usize, over: &Over) -> OperationResult<()> {
        const LOOKS: usize = 16;
        for at in over.span.into_iter().filter(|at| at.is_finite()) {
            let (link, vertex, faces) = (0, 0, [over.face, over.beyond]);
            let crossing = Crossing {
                at,
                link,
                vertex,
                over: over.edge,
                faces,
            };
            self.goes_on_smoothly(k, crossing)?;
        }
        let f = self.model.faces.get(over.beyond);
        let out = f.ok_or_else(|| missing("a face"))?.orientation;
        let goes = super::course::goes(self.model, over.beyond, over.edge);
        let goes = goes.ok_or_else(|| missing("an edge"))? == out.is_forward();
        let from = over.span[0].max(0.0);
        let mut to = over.span[1].min(self.round());
        if to < from {
            to += self.round();
        }
        for i in 1..LOOKS {
            let place = from + (to - from) * i as f64 / LOOKS as f64;
            let foot = self.section_at(self.on_it(place))?.feet[k];
            let deep = self.inside(over.beyond, (over.edge, goes), foot)?;
            if deep.is_some_and(|(deep, ..)| deep < -self.tol.distance()) {
                return Err(wrong(format!(
                    "past edge {} beside it the ball does not come to rest on face {}",
                    over.edge, over.beyond
                )));
            }
        }
        Ok(())
    }
}

/// An edge gone over, cut where the foot goes over it and comes back.
pub(super) struct Opened {
    /// Where that is.
    pub ends: [VertexId; 2],
    /// What the boundary of the face the foot leaves goes along instead, from the first of
    /// them to the second.
    pub kept: Chain,
    /// The piece between them, gone that way as told.
    taken: (EdgeId, bool),
}

impl Opened {
    pub(super) fn of(
        model: &mut BRepModel,
        over: &Over,
        along: bool,
        rim: &[(EdgeId, bool)],
    ) -> OperationResult<Self> {
        let faces = [over.face, over.beyond];
        let cut = super::join::opened(model, over.edge, faces, over.on_edge, along, rim)?;
        let [taken] = cut.taken[..] else {
            return Err(wrong(
                "what it goes over beside it is on the wrong side of its face",
            ));
        };
        Ok(Opened {
            ends: cut.ends,
            kept: cut.kept,
            taken,
        })
    }

    /// Puts `instead`, from the first of its ends to the second, where the piece between
    /// them was in the boundary of `beyond`.
    pub(super) fn close(
        self,
        model: &mut BRepModel,
        beyond: FaceId,
        instead: Chain,
    ) -> OperationResult<()> {
        let (piece, way) = self.taken;
        let loops = model.faces.get(beyond).map(|f| f.all_loops());
        for l in loops.unwrap_or_default() {
            let Some(l) = model.loops.get_mut(l) else {
                continue;
            };
            let Some(i) = l.edges.iter().position(|e| *e == piece) else {
                continue;
            };
            let instead = if l.orientations[i] == way {
                instead
            } else {
                super::join::back(instead)
            };
            let (edges, ways): (Vec<_>, Vec<_>) = instead.into_iter().unzip();
            l.edges.splice(i..=i, edges);
            l.orientations.splice(i..=i, ways);
            l.invalidate_cache();
            model.edges.remove(piece);
            return Ok(());
        }
        Err(wrong("the face it goes over onto does not go along it"))
    }
}

/// The face `on` at an end goes on over the edge gone over: from the vertex `from`, where its
/// edge `last` now ends, to the blend's corner `to`, along `beyond`. Gives the new edge.
pub(super) fn run_on(
    model: &mut BRepModel,
    [on, beyond]: [FaceId; 2],
    last: EdgeId,
    [from, to]: [VertexId; 2],
    tol: Tolerance,
) -> OperationResult<EdgeId> {
    let at = |v: VertexId| -> OperationResult<Point3> {
        let v = model.vertices.get(v).ok_or_else(|| missing("a corner"))?;
        Ok(v.point())
    };
    let curve = super::meet::shared_by(model, [on, beyond], [at(from)?, at(to)?], tol)?;
    let curve = model.curves.add(Box::new(curve));
    let edge = edge_between(model, [from, to], curve, [0.0, 1.0], tol);
    let ends = model
        .edges
        .get(last)
        .map(|e| [e.start_vertex, e.end_vertex]);
    let [_, stop] = ends.ok_or_else(|| missing("an edge"))?;
    let loops = model.faces.get(on).map(|f| f.all_loops());
    for l in loops.unwrap_or_default() {
        let Some(l) = model.loops.get_mut(l) else {
            continue;
        };
        let Some(i) = l.edges.iter().position(|e| *e == last) else {
            continue;
        };
        // After it where the boundary comes to that vertex on it, before it where it leaves.
        let comes = l.orientations[i] == (stop == from);
        let i = if comes { i + 1 } else { i };
        l.edges.insert(i, edge);
        l.orientations.insert(i, comes);
        l.invalidate_cache();
        return Ok(edge);
    }
    Err(wrong("the face at its end does not meet it"))
}
