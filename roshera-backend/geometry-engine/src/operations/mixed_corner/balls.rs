//! A corner of flat faces whose edges are all of one kind, filleted with one
//! radius: the ball that rolls along each edge comes to rest there.
//!
//! The ball's centre stays on the faces moved in by its radius, or off them. Those
//! moved faces bound a cone's worth of space without its tip: from each edge of the
//! corner a ray comes in, and where more than three faces meet the rays need not
//! end in one point. They end in several, with straight lines between them, a tree
//! with no way round, since every face goes on for ever. At each of its points the
//! ball rests on three faces or more and leaves a piece of itself; along each line
//! it rolls on two faces that do not meet at the corner, and leaves a piece of a
//! cylinder. Everything is tangent, and nothing is approximated.

use super::close::{broken, finish, numeric, wound, Strip, Work};
use super::rig::Ring;
use super::roll::{JOIN, SAME};
use super::{Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::OperationResult;
use crate::primitives::curve::Line;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::{FaceId, FaceOrientation};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Cylinder;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// Where the ball rests: its centre, from the vertex, and the faces of the ring it
/// touches, in the ring's order.
struct Rest {
    centre: Vector3,
    on: Vec<usize>,
}

/// The ball rolling between two of its places on two faces.
struct Roll {
    rests: [usize; 2],
    on: [usize; 2],
}

/// A corner that can be made, worked out before the model is touched.
pub(crate) struct BallCorner {
    ring: Ring,
    radius: f64,
    /// +1 where the edges are convex and the ball is in the material, -1 where they
    /// are concave.
    side: f64,
    rests: Vec<Rest>,
    /// The place the ball comes to along each edge of the ring.
    ends: Vec<usize>,
    rolls: Vec<Roll>,
}

impl BallCorner {
    /// The corner of `ring`, its edges filleted as `chosen` says. `None` for one
    /// that is not of this sort, or that the ordinary three-edge corner makes.
    pub(super) fn of(
        model: &BRepModel,
        ring: Ring,
        chosen: &HashMap<EdgeId, f64>,
    ) -> Option<Result<Self, Unmade>> {
        let radii: Option<Vec<f64>> = ring.edges.iter().map(|e| chosen.get(e).copied()).collect();
        let radii = radii?;
        let radius = radii[0];
        let one = |r: &f64| (r - radius).abs() <= SAME * radius;
        let kind = ring.convex[0];
        if radius <= 0.0 || !radii.iter().all(one) || ring.convex.iter().any(|&c| c != kind) {
            return None;
        }
        let side = if kind { 1.0 } else { -1.0 };
        let near = model.tolerance.distance();
        let three = ring.len() == 3;
        let made = Self::rest(ring, radius, side, near);
        let behind = |b: &Self| (0..b.ring.len()).any(|i| b.along(i) <= near);
        if three && !made.as_ref().is_ok_and(behind) {
            return None;
        }
        Some(made.and_then(|b| match b.hole(model) {
            Some(face) => Err(Unmade::new(format!(
                "the corner would run over a hole in face {face}"
            ))),
            None => Ok(b),
        }))
    }

    /// Finds the places the ball rests in; those within `near` are one.
    fn rest(ring: Ring, radius: f64, side: f64, near: f64) -> Result<Self, Unmade> {
        let n = ring.len();
        let out: Vec<Vector3> = ring.normal.iter().map(|&v| v * side).collect();
        let mut rests: Vec<Rest> = Vec::new();
        for a in 0..n {
            for b in a + 1..n {
                let across = out[a].cross(&out[b]);
                for c in b + 1..n {
                    let whole = across.dot(&out[c]);
                    if whole.abs() <= SAME {
                        continue;
                    }
                    let sum = out[b].cross(&out[c]) + out[c].cross(&out[a]) + across;
                    let centre = sum * (-radius / whole);
                    let over = |v: &Vector3| v.dot(&centre) + radius;
                    if out.iter().any(|v| over(v) > near)
                        || rests
                            .iter()
                            .any(|r| (r.centre - centre).magnitude() <= near)
                    {
                        continue;
                    }
                    let on = (0..n).filter(|&i| over(&out[i]).abs() <= near).collect();
                    rests.push(Rest { centre, on });
                }
            }
        }
        let open = || Unmade::new("the ball finds no rest there that closes the corner");
        let mut rolls = Vec::new();
        let mut ends = vec![None; n];
        for a in 0..n {
            for b in a + 1..n {
                let both = |r: &Rest| r.on.contains(&a) && r.on.contains(&b);
                let at: Vec<usize> = (0..rests.len()).filter(|&i| both(&rests[i])).collect();
                let edge = if b == a + 1 {
                    Some(b)
                } else {
                    (a == 0 && b == n - 1).then_some(0)
                };
                match (edge, at.as_slice()) {
                    (Some(e), &[only]) => ends[e] = Some(only),
                    (None, &[one, two]) => rolls.push(Roll {
                        rests: [one, two],
                        on: [a, b],
                    }),
                    // Two faces that only touch one ball between others.
                    (None, [] | [_]) => {}
                    _ => return Err(open()),
                }
            }
        }
        let ends: Option<Vec<usize>> = ends.into_iter().collect();
        let ends = ends.ok_or_else(open)?;
        // A tree: each place has as many ways out as faces, and one line fewer than
        // places joins them.
        let ways = |i: usize| {
            let rays = ends.iter().filter(|&&e| e == i).count();
            rays + rolls.iter().filter(|r| r.rests.contains(&i)).count()
        };
        if rolls.len() + 1 != rests.len()
            || (0..rests.len()).any(|i| rests[i].on.len() < 3 || ways(i) != rests[i].on.len())
        {
            return Err(open());
        }
        Ok(Self {
            ring,
            radius,
            side,
            rests,
            ends,
            rolls,
        })
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.ring.vertex
    }

    pub(super) fn edges(&self) -> &[EdgeId] {
        &self.ring.edges
    }

    fn before(&self, i: usize) -> usize {
        (i + self.ring.len() - 1) % self.ring.len()
    }

    /// How far along edge `i` of the ring the ball comes to rest: behind the vertex
    /// where the faces lean over it.
    fn along(&self, i: usize) -> f64 {
        self.rests[self.ends[i]].centre.dot(&self.ring.dir[i])
    }

    /// Where the ball in place `rest` touches ring face `face`.
    fn touch(&self, rest: usize, face: usize) -> Vector3 {
        self.rests[rest].centre + self.ring.normal[face] * (self.side * self.radius)
    }

    /// How far along `edge` the corner reaches.
    pub(super) fn foot(&self, edge: EdgeId) -> Option<f64> {
        let i = self.ring.edges.iter().position(|&e| e == edge)?;
        Some(self.along(i))
    }

    pub(super) fn takes(&self, edge: EdgeId) -> Option<Take> {
        let need = self.foot(edge)?;
        Some(Take {
            need,
            size: self.radius,
            slope: need / self.radius,
        })
    }

    /// How far from the vertex the ordinary fillet of each edge stops: at it, where
    /// the corner reaches behind it.
    pub(super) fn setbacks(&self) -> impl Iterator<Item = (EdgeId, f64)> + '_ {
        let edges = self.ring.edges.iter().enumerate();
        edges.map(|(i, &e)| (e, self.along(i).max(0.0)))
    }

    /// The places the ball touches ring face `f` in, from its first edge to its last.
    fn track(&self, f: usize) -> OperationResult<Vec<usize>> {
        let mut left: Vec<&Roll> = self.rolls.iter().filter(|r| r.on.contains(&f)).collect();
        let mut track = vec![self.ends[f]];
        let mut here = self.ends[f];
        while !left.is_empty() {
            let next = left.iter().position(|r| r.rests.contains(&here));
            let next = next.ok_or_else(|| broken("the ball's track on a face is broken"))?;
            let [a, b] = left.swap_remove(next).rests;
            here = if a == here { b } else { a };
            track.push(here);
        }
        Ok(track)
    }

    /// A face with a hole where the corner lies on it.
    fn hole(&self, model: &BRepModel) -> Option<FaceId> {
        let n = self.ring.len();
        (0..n).find_map(|f| {
            let g = (f + 1) % n;
            let own = [self.ring.edges[f], self.ring.edges[g]];
            let foot = |i: usize| self.ring.dir[i] * self.along(i).max(0.0);
            let track = self.track(f).ok()?;
            let on = track.into_iter().map(|r| self.touch(r, f));
            let outline: Vec<Point3> = [Vector3::ZERO, foot(f)]
                .into_iter()
                .chain(on)
                .chain([foot(g)])
                .map(|p| p + self.ring.at)
                .collect();
            hole_under(model, self.ring.faces[f], &own, &outline).then_some(self.ring.faces[f])
        })
    }

    /// The cylinder the ball sweeps through `centre` along `axis`, its seam away from
    /// `facing`.
    fn cylinder(
        &self,
        centre: Vector3,
        axis: Vector3,
        facing: Vector3,
    ) -> OperationResult<Cylinder> {
        let mut c = Cylinder::new(centre + self.ring.at, axis, self.radius).map_err(numeric)?;
        c.ref_dir = -facing.normalize().map_err(numeric)?;
        Ok(c)
    }

    /// Builds the corner and returns its new faces.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        fillet_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Vec<FaceId>> {
        let n = self.ring.len();
        let strips = (0..n)
            .map(|i| Strip::of(&self.ring, i, surgeries, fillet_of))
            .collect::<OperationResult<Vec<_>>>()?;
        let out = |f: usize| self.ring.normal[f] * self.side;
        let mut w = Work::new(model, self.ring.at, JOIN * self.radius);
        let mut round: Vec<Vec<EdgeId>> = vec![Vec::new(); self.rests.len()];
        let mut lines: Vec<Vec<EdgeId>> = vec![Vec::new(); n];

        // End the ordinary fillets where the ball comes to rest. One may run on past
        // the vertex, further than the surface it was made with.
        for (i, strip) in strips.iter().enumerate() {
            let rest = self.ends[i];
            let ends = [self.touch(rest, self.before(i)), self.touch(rest, i)];
            for (side, p) in ends.into_iter().enumerate() {
                let v = w.vertex(p);
                w.restart(strip.long[side], strip.old[side], v, p)?;
            }
            let centre = self.rests[rest].centre;
            let facing = out(self.before(i)) + out(i);
            let whole = self.cylinder(centre, self.ring.dir[i], facing)?;
            w.put_on(strip.face, whole, self.side > 0.0)?;
            let cap = w.arc(centre, ends[0], ends[1])?;
            w.close_strip(strip.face, strip.cap, vec![cap])?;
            round[rest].push(cap);
        }

        // Between its places the ball rolls.
        let mut faces = Vec::new();
        for r in &self.rolls {
            let [a, b] = r.on;
            let [from, to] = r.rests.map(|i| self.rests[i].centre);
            let ends = r.rests.map(|i| [self.touch(i, a), self.touch(i, b)]);
            let [on_a, on_b] = [0, 1].map(|k| {
                let line = Line::new(ends[0][k] + self.ring.at, ends[1][k] + self.ring.at);
                w.edge(Box::new(line), ends[0][k], ends[1][k])
            });
            lines[a].push(on_a);
            lines[b].push(on_b);
            let first = w.arc(from, ends[0][0], ends[0][1])?;
            let last = w.arc(to, ends[1][0], ends[1][1])?;
            round[r.rests[0]].push(first);
            round[r.rests[1]].push(last);

            let (along, facing) = (to - from, out(a) + out(b));
            let outward = facing.normalize().map_err(numeric)? * self.side;
            let left = along.cross(&(out(b) - out(a))).dot(&outward) > 0.0;
            let boundary = vec![(on_a, true), (last, true), (on_b, false), (first, false)];
            let inside = (from + to) * 0.5 + outward * (self.side * self.radius);
            let axis = along.normalize().map_err(numeric)?;
            let whole = self.cylinder(from, axis, facing)?;
            faces.push(w.face(Box::new(whole), wound(boundary, left), inside, outward)?);
        }
        for (rest, arcs) in self.rests.iter().zip(round) {
            faces.push(w.ball_piece(rest.centre, self.radius, self.side, arcs)?);
        }

        // Close every face round the corner.
        for (f, pieces) in lines.into_iter().enumerate() {
            let (one, two) = (strips[f].long[1], strips[(f + 1) % n].long[0]);
            let (lp, at) = w.between(self.ring.faces[f], one, two)?;
            w.bridge(lp, at, pieces)?;
        }
        let touched = strips.iter().map(|s| s.face);
        let touched = touched.chain(self.ring.faces.iter().copied());
        let old = strips.iter().flat_map(|s| s.old).chain([self.ring.vertex]);
        finish(w.model, solid, &faces, touched, old.collect())?;
        Ok(faces)
    }
}

impl Work<'_> {
    /// Puts a strip on `whole`, its outside the cylinder's own or not.
    fn put_on(&mut self, face: FaceId, whole: Cylinder, outward: bool) -> OperationResult<()> {
        let surface = self.model.surfaces.add(Box::new(whole));
        let face = self.model.faces.get_mut(face);
        let face = face.ok_or_else(|| broken("a fillet face is missing"))?;
        face.surface_id = surface;
        face.orientation = if outward {
            FaceOrientation::Forward
        } else {
            FaceOrientation::Backward
        };
        Ok(())
    }
}
