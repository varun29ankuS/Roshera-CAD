//! Puts a planned corner into the model once the ordinary fillets are in.
//!
//! The ordinary fillets were trimmed short of the vertex. Here each one is ended
//! exactly where the ball leaves it, the patches are added, and the boundary
//! that is left open in every face round the corner is bridged by the curves the
//! ball touches that face along.

use super::rig::Ring;
use super::roll::{End, Support};
use super::CornerPlan;
use crate::math::{Point3, Tolerance, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::orientation::orient_face_for_outward_at;
use crate::operations::{OperationError, OperationResult};
use crate::primitives::curve::{Arc, Curve, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopId, LoopType};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cylinder, Sphere, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::TAU;

/// One ring edge's ordinary fillet, seen from this corner.
pub(super) struct Strip {
    pub(super) face: FaceId,
    /// Its long edges on the face before and the face after, and the arc that
    /// closed it here.
    pub(super) long: [EdgeId; 2],
    pub(super) cap: EdgeId,
    /// Vertices it ended on here before.
    pub(super) old: [VertexId; 2],
}

impl Strip {
    /// The fillet of edge `i` of `ring`.
    pub(super) fn of(
        ring: &Ring,
        i: usize,
        surgeries: &[BlendEdgeSurgery],
        fillet_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Self> {
        let edge = ring.edges[i];
        let missing = || broken(format!("edge {edge} has no fillet to join"));
        let s = surgeries
            .iter()
            .find(|s| s.original_edge == edge)
            .ok_or_else(missing)?;
        let face = *fillet_of.get(&edge).ok_or_else(missing)?;
        let (cap, v1, v2) = if s.original_v0 == ring.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let before = ring.faces[(i + ring.len() - 1) % ring.len()];
        let (long, old) = if s.face1 == before {
            ([s.trim1_edge, s.trim2_edge], [v1, v2])
        } else {
            ([s.trim2_edge, s.trim1_edge], [v2, v1])
        };
        Ok(Self {
            face,
            long,
            cap,
            old,
        })
    }
}

pub(super) struct Work<'m> {
    pub(super) model: &'m mut BRepModel,
    pub(super) at: Vector3,
    same: f64,
    points: Vec<(Point3, VertexId)>,
    /// Curves the ball touches each support along.
    touched: HashMap<SupportKey, Vec<EdgeId>>,
}

/// (`true` for a flat, index).
type SupportKey = (bool, usize);

fn key(s: Support) -> SupportKey {
    match s {
        Support::Flat(i) => (true, i),
        Support::Round(i) => (false, i),
    }
}

pub(super) fn broken(what: impl Into<String>) -> OperationError {
    OperationError::InternalError(format!("mixed corner: {}", what.into()))
}

pub(super) fn numeric(e: crate::math::MathError) -> OperationError {
    OperationError::NumericalError(format!("mixed corner: {e}"))
}

impl<'m> Work<'m> {
    /// A corner round `at`; points within `same` are one vertex.
    pub(super) fn new(model: &'m mut BRepModel, at: Vector3, same: f64) -> Self {
        Self {
            model,
            at,
            same,
            points: Vec::new(),
            touched: HashMap::new(),
        }
    }
}

impl Work<'_> {
    pub(super) fn vertex(&mut self, p: Vector3) -> VertexId {
        let p = p + self.at;
        if let Some(&(_, v)) = self
            .points
            .iter()
            .find(|(q, _)| (*q - p).magnitude() <= self.same)
        {
            return v;
        }
        let v = self.model.vertices.add(p.x, p.y, p.z);
        self.points.push((p, v));
        v
    }

    /// Takes `v` for the vertex at `p` from the corner.
    pub(super) fn take_up(&mut self, p: Vector3, v: VertexId) {
        self.points.push((p + self.at, v));
    }

    pub(super) fn edge(&mut self, curve: Box<dyn Curve>, from: Vector3, to: Vector3) -> EdgeId {
        let (a, b) = (self.vertex(from), self.vertex(to));
        let curve = self.model.curves.add(curve);
        self.model.edges.add(Edge::new(
            0,
            a,
            b,
            curve,
            EdgeOrientation::Forward,
            ParameterRange::unit(),
        ))
    }

    /// The arc of the ball centred at `c` between two of its contacts.
    pub(super) fn arc(
        &mut self,
        c: Vector3,
        from: Vector3,
        to: Vector3,
    ) -> OperationResult<EdgeId> {
        let (a, b) = (from - c, to - c);
        let turn = a.cross(&b);
        let arc = Arc::with_x_axis(
            c + self.at,
            turn,
            a,
            0.5 * (a.magnitude() + b.magnitude()),
            0.0,
            turn.magnitude().atan2(a.dot(&b)),
        )
        .map_err(numeric)?;
        Ok(self.edge(Box::new(arc), from, to))
    }

    fn ends(&self, edge: EdgeId, forward: bool) -> OperationResult<(VertexId, VertexId)> {
        let e = self
            .model
            .edges
            .get(edge)
            .ok_or_else(|| broken(format!("edge {edge} is missing")))?;
        Ok(if forward {
            (e.start_vertex, e.end_vertex)
        } else {
            (e.end_vertex, e.start_vertex)
        })
    }

    /// Fills the gap in `lp` just before position `at` with `pieces`, in
    /// whatever order joins the two sides.
    pub(super) fn bridge(
        &mut self,
        lp: LoopId,
        at: usize,
        mut pieces: Vec<EdgeId>,
    ) -> OperationResult<()> {
        let (before, after) = {
            let l = self
                .model
                .loops
                .get(lp)
                .ok_or_else(|| broken("a face has no boundary"))?;
            let n = l.edges.len();
            if n < 2 {
                return Err(broken("a face has lost its boundary"));
            }
            let (p, s) = ((at + n - 1) % n, at % n);
            (
                (l.edges[p], l.orientations[p]),
                (l.edges[s], l.orientations[s]),
            )
        };
        let mut here = self.ends(before.0, before.1)?.1;
        let goal = self.ends(after.0, after.1)?.0;
        let mut chain = Vec::with_capacity(pieces.len());
        while !pieces.is_empty() {
            let mut next = None;
            for (i, &e) in pieces.iter().enumerate() {
                let (a, b) = self.ends(e, true)?;
                if a == here || b == here {
                    next = Some((i, a == here, if a == here { b } else { a }));
                    break;
                }
            }
            let (i, forward, to) =
                next.ok_or_else(|| broken("the corner's curves do not join up"))?;
            chain.push((pieces.remove(i), forward));
            here = to;
        }
        if here != goal {
            return Err(broken("the corner's curves do not reach across a face"));
        }
        let l = self
            .model
            .loops
            .get_mut(lp)
            .ok_or_else(|| broken("a face has no boundary"))?;
        for (i, (e, forward)) in chain.into_iter().enumerate() {
            l.insert_edge(at + i, e, forward);
        }
        Ok(())
    }

    pub(super) fn face(
        &mut self,
        surface: Box<dyn Surface>,
        boundary: Vec<(EdgeId, bool)>,
        inside: Vector3,
        outward: Vector3,
    ) -> OperationResult<FaceId> {
        let (u, v) = surface
            .closest_point(&(inside + self.at), Tolerance::default())
            .map_err(numeric)?;
        let orientation = orient_face_for_outward_at(surface.as_ref(), outward, u, v)?;
        let surface = self.model.surfaces.add(surface);
        let mut l = Loop::new(0, LoopType::Outer);
        for (e, forward) in boundary {
            l.add_edge(e, forward);
        }
        let l = self.model.loops.add(l);
        let face = self.model.faces.add(Face::new(0, surface, l, orientation));
        crate::tessellation::surface::measure_and_set_face_uv_bounds(self.model, face);
        Ok(face)
    }
}

/// The boundary round a patch, its corners' order given, turned so that the
/// patch lies on its left seen from outside.
pub(super) fn wound(boundary: Vec<(EdgeId, bool)>, left: bool) -> Vec<(EdgeId, bool)> {
    if left {
        boundary
    } else {
        boundary.into_iter().rev().map(|(e, f)| (e, !f)).collect()
    }
}

/// Puts the corner's new faces into the shell the `touched` ones are in,
/// measures those again, and drops the `old` vertices nothing ends on now.
pub(super) fn finish(
    model: &mut BRepModel,
    solid: SolidId,
    faces: &[FaceId],
    touched: impl IntoIterator<Item = FaceId>,
    mut old: Vec<VertexId>,
) -> OperationResult<()> {
    let touched: Vec<FaceId> = touched.into_iter().collect();
    let shells = model.solids.get(solid).map(|s| {
        let inner = s.inner_shells.iter().chain(&s.peer_shells);
        std::iter::once(&s.outer_shell)
            .chain(inner)
            .copied()
            .collect::<Vec<_>>()
    });
    let home = shells.into_iter().flatten().find(|&s| {
        model
            .shells
            .get(s)
            .is_some_and(|s| touched.iter().any(|f| s.faces.contains(f)))
    });
    let shell = home
        .and_then(|s| model.shells.get_mut(s))
        .ok_or_else(|| broken("the corner's faces are in no shell"))?;
    for &f in faces {
        shell.add_face(f);
    }
    for f in touched {
        crate::tessellation::surface::measure_and_set_face_uv_bounds(model, f);
    }
    old.sort_unstable();
    old.dedup();
    for (_, e) in model.edges.iter() {
        old.retain(|&v| v != e.start_vertex && v != e.end_vertex);
    }
    for v in old {
        model.vertices.remove(v);
    }
    Ok(())
}

impl CornerPlan {
    /// Builds the corner and returns its new faces.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        fillet_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Vec<FaceId>> {
        let n = self.ring.len();
        let ball = self.rig.ball;
        let mut strips = Vec::with_capacity(n);
        for i in 0..n {
            strips.push(Strip::of(&self.ring, i, surgeries, fillet_of)?);
        }
        let mut w = Work::new(model, self.ring.at, super::roll::JOIN * ball);

        // End the ordinary fillets where the ball leaves them.
        for (i, strip) in strips.iter().enumerate() {
            for side in 0..2 {
                let p = self.stops[i][side];
                let v = w.vertex(p);
                w.restart(strip.long[side], strip.old[side], v, p)?;
            }
            w.set_cylinder(strip.face, self, i)?;
        }

        // The ball's patches.
        let mut faces = Vec::new();
        let mut rest: Vec<(EdgeId, Vector3)> = Vec::new();
        let mut caps: HashMap<usize, EdgeId> = HashMap::new();
        for (run, patches) in self.runs.iter().zip(&self.patches) {
            let (a, b) = (
                self.rig
                    .contact(Support::Flat(self.rig.before(run.edge)), run.start),
                self.rig.contact(Support::Flat(run.edge), run.start),
            );
            let mut last = w.arc(run.start, a, b)?;
            caps.insert(run.edge, last);
            for (s, made) in run.stretches.iter().zip(patches) {
                if let Some(miss) = made.miss {
                    tracing::info!(
                        target: "geometry_engine::blend",
                        vertex = self.vertex,
                        miss,
                        "corner patch without a closed form, measured distance off"
                    );
                }
                let point = |t: f64| {
                    s.centre
                        .jet(t)
                        .ok_or_else(|| broken("a planned stretch has no centre"))
                };
                let (from, to) = (point(s.from)?.0, point(s.to)?.0);
                let (a0, b0) = (self.rig.contact(s.a, from), self.rig.contact(s.b, from));
                let (a1, b1) = (self.rig.contact(s.a, to), self.rig.contact(s.b, to));
                let on_a = w.edge(made.on_a.clone_box(), a0, a1);
                let on_b = w.edge(made.on_b.clone_box(), b0, b1);
                let end = w.arc(to, a1, b1)?;
                w.touched.entry(key(s.a)).or_default().push(on_a);
                w.touched.entry(key(s.b)).or_default().push(on_b);

                let (c, along, _) = point(0.5 * (s.from + s.to))?;
                let along = along * (s.to - s.from).signum();
                let (na, nb) = (self.rig.toward(s.a, c), self.rig.toward(s.b, c));
                let out = (na + nb).normalize().map_err(numeric)?;
                let outward = out * -self.side;
                let left = along.cross(&(nb - na)).dot(&outward) > 0.0;
                faces.push(w.face(
                    made.surface.clone_box(),
                    wound(
                        vec![(on_a, true), (end, true), (on_b, false), (last, false)],
                        left,
                    ),
                    c + out * ball,
                    outward,
                )?);
                last = end;
            }
            match run.end {
                End::Edge(m) => {
                    caps.insert(m, last);
                }
                End::Rest(c) => rest.push((last, c)),
            }
        }
        if let [(_, c), ..] = rest[..] {
            faces.push(w.ball_piece(c, ball, -self.side, rest.iter().map(|r| r.0).collect())?);
        }

        // Close every face round the corner.
        for (i, strip) in strips.iter().enumerate() {
            let pieces = match caps.get(&i) {
                Some(&cap) => vec![cap],
                None => w.touched.remove(&(false, i)).unwrap_or_default(),
            };
            w.close_strip(strip.face, strip.cap, pieces)?;
        }
        for f in 0..n {
            let (one, two) = (strips[f].long[1], strips[self.rig.after(f)].long[0]);
            let (lp, at) = w.between(self.ring.faces[f], one, two)?;
            let pieces = w.touched.remove(&(true, f)).unwrap_or_default();
            w.bridge(lp, at, pieces)?;
        }
        if w.touched.values().any(|v| !v.is_empty()) {
            return Err(broken("a curve of the corner lies on no face"));
        }

        let touched = strips.iter().map(|s| s.face);
        let touched = touched.chain(self.ring.faces.iter().copied());
        let old = strips.iter().flat_map(|s| s.old).chain([self.vertex]);
        finish(w.model, solid, &faces, touched, old.collect())?;
        Ok(faces)
    }
}

impl Work<'_> {
    /// The piece of the ball `ball` about `c` that `arcs` go round; `side` is +1
    /// where the material is on the ball's own side of it.
    pub(super) fn ball_piece(
        &mut self,
        c: Vector3,
        ball: f64,
        side: f64,
        arcs: Vec<EdgeId>,
    ) -> OperationResult<FaceId> {
        // Walk the arcs into one ring.
        let mut left = arcs;
        let first = left.pop().ok_or_else(|| broken("the ball has no edge"))?;
        let mut ring = vec![(first, true)];
        let mut here = self.ends(first, true)?.1;
        while !left.is_empty() {
            let mut next = None;
            for (i, &e) in left.iter().enumerate() {
                let (a, b) = self.ends(e, true)?;
                if a == here || b == here {
                    next = Some((i, a == here, if a == here { b } else { a }));
                    break;
                }
            }
            let (i, forward, to) = next.ok_or_else(|| broken("the ball's edges do not join"))?;
            ring.push((left.remove(i), forward));
            here = to;
        }
        if here != self.ends(first, true)?.0 {
            return Err(broken("the ball's edges do not close"));
        }
        let mut corners = Vec::with_capacity(ring.len());
        for &(e, forward) in &ring {
            let v = self.ends(e, forward)?.0;
            let p = self
                .points
                .iter()
                .find(|(_, id)| *id == v)
                .ok_or_else(|| broken("a corner of the ball is missing"))?
                .0;
            corners.push(p - self.at - c);
        }
        let mid = corners
            .iter()
            .fold(Vector3::ZERO, |s, &p| s + p)
            .normalize()
            .map_err(numeric)?;
        let outward = mid * side;
        let turn = (corners[1] - corners[0]).cross(&(corners[2] - corners[1]));
        let sphere = Sphere::with_orientation(c + self.at, ball, -mid, mid.perpendicular())
            .map_err(numeric)?;
        self.face(
            Box::new(sphere),
            wound(ring, turn.dot(&outward) > 0.0),
            c + mid * ball,
            outward,
        )
    }

    /// Moves one end of a straight edge to `p`.
    pub(super) fn restart(
        &mut self,
        edge: EdgeId,
        old: VertexId,
        new: VertexId,
        p: Vector3,
    ) -> OperationResult<()> {
        let p = p + self.at;
        let (start, end) = self.ends(edge, true)?;
        let far = if start == old { end } else { start };
        let q = self
            .model
            .vertices
            .get(far)
            .map(|v| Point3::new(v.position[0], v.position[1], v.position[2]))
            .ok_or_else(|| broken("a fillet has no far end"))?;
        let line = if start == old {
            Line::new(p, q)
        } else if end == old {
            Line::new(q, p)
        } else {
            return Err(broken("a fillet does not end at the corner"));
        };
        let curve = self.model.curves.add(Box::new(line));
        let e = self
            .model
            .edges
            .get_mut(edge)
            .ok_or_else(|| broken("a fillet has lost an edge"))?;
        if start == old {
            e.start_vertex = new;
        } else {
            e.end_vertex = new;
        }
        e.curve_id = curve;
        e.param_range = ParameterRange::unit();
        e.invalidate_length_cache();
        Ok(())
    }

    /// Moves one end of an arc about `centre` to `p` on its circle.
    pub(super) fn restart_arc(
        &mut self,
        edge: EdgeId,
        old: VertexId,
        new: VertexId,
        p: Vector3,
        centre: Vector3,
    ) -> OperationResult<()> {
        let (start, end) = self.span(edge, old)?;
        let way = super::joint::leaving(self.model, edge, old)
            .ok_or_else(|| broken("a round's border goes nowhere"))?;
        let ahead = (start - centre).cross(&way).normalize().map_err(numeric)?;
        let (from, end) = (p - centre, end - centre);
        let left = ahead.dot(&from.cross(&end)).atan2(from.dot(&end));
        let left = left.rem_euclid(TAU);
        let far = ahead.cross(&from) * left.sin() + from * left.cos();
        let e = self.model.edges.get_mut(edge);
        let e = e.ok_or_else(|| broken("a round has lost a border"))?;
        let (axis, start) = if e.start_vertex == old {
            e.start_vertex = new;
            (ahead, from)
        } else if e.end_vertex == old {
            e.end_vertex = new;
            (-ahead, far)
        } else {
            return Err(broken("a round does not end at the corner"));
        };
        let arc = Arc::with_x_axis(centre + self.at, axis, start, from.magnitude(), 0.0, left);
        e.curve_id = self.model.curves.add(Box::new(arc.map_err(numeric)?));
        e.param_range = ParameterRange::unit();
        e.invalidate_length_cache();
        Ok(())
    }

    /// Ends `edge` at the vertex `new` in place of `old`, which is there already.
    pub(super) fn end_at(
        &mut self,
        edge: EdgeId,
        old: VertexId,
        new: VertexId,
    ) -> OperationResult<()> {
        let at = |v: VertexId| {
            self.model
                .vertices
                .get(v)
                .map(|v| Vector3::from(v.position))
        };
        let apart = at(old).zip(at(new)).map(|(a, b)| (a - b).magnitude());
        if !apart.is_some_and(|d| d <= self.model.tolerance.distance()) {
            return Err(broken("two blends do not end at one place"));
        }
        let e = self
            .model
            .edges
            .get_mut(edge)
            .ok_or_else(|| broken("a fillet has lost an edge"))?;
        if e.start_vertex == old {
            e.start_vertex = new;
        } else if e.end_vertex == old {
            e.end_vertex = new;
        } else {
            return Err(broken("a fillet does not end at the corner"));
        }
        Ok(())
    }

    /// Puts the strip on the whole cylinder: it may run on past the vertex,
    /// further than the surface it was made with.
    fn set_cylinder(&mut self, face: FaceId, plan: &CornerPlan, i: usize) -> OperationResult<()> {
        let round = plan.rig.round(i);
        let mut c =
            Cylinder::new(round.on_axis + self.at, round.axis, round.radius).map_err(numeric)?;
        // Its seam opposite the strip. A first-made fillet's arc faces `out`,
        // a rolled one's faces back at the edge.
        let facing = round.out(0.5 * round.sweep) * if plan.rig.first[i] { 1.0 } else { -1.0 };
        c.ref_dir = -facing;
        let id = self
            .model
            .faces
            .get(face)
            .ok_or_else(|| broken("a fillet face is missing"))?
            .surface_id;
        self.model.surfaces.replace(id, Box::new(c));
        if let Some(f) = self.model.faces.get_mut(face) {
            f.orientation = if plan.ring.convex[i] {
                FaceOrientation::Forward
            } else {
                FaceOrientation::Backward
            };
        }
        Ok(())
    }

    /// Where `edge` starts and ends, going away from `here`, from the corner.
    pub(super) fn span(&self, edge: EdgeId, here: VertexId) -> OperationResult<(Vector3, Vector3)> {
        let (a, b) = self.ends(edge, true)?;
        let far = if a == here { b } else { a };
        let at = |v: VertexId| {
            self.model
                .vertices
                .get(v)
                .map(|v| Vector3::new(v.position[0], v.position[1], v.position[2]) - self.at)
                .ok_or_else(|| broken("an edge has no end"))
        };
        Ok((at(here)?, at(far)?))
    }

    /// Ends a strip with `pieces` in place of its `cap`.
    pub(super) fn close_strip(
        &mut self,
        face: FaceId,
        cap: EdgeId,
        pieces: Vec<EdgeId>,
    ) -> OperationResult<()> {
        let lp = self.boundary_of(face)?;
        let at = self.take_out(lp, cap)?;
        self.bridge(lp, at, pieces)?;
        self.model.edges.remove(cap);
        Ok(())
    }

    fn boundary_of(&self, face: FaceId) -> OperationResult<LoopId> {
        self.model
            .faces
            .get(face)
            .map(|f| f.outer_loop)
            .ok_or_else(|| broken("a face is missing"))
    }

    /// Removes `edge` from the boundary of `face` it is in; returns that and
    /// where it was.
    pub(super) fn take_from(
        &mut self,
        face: FaceId,
        edge: EdgeId,
    ) -> OperationResult<(LoopId, usize)> {
        let loops = self.model.faces.get(face).map(|f| f.all_loops());
        let lp = loops.into_iter().flatten().find(|&l| {
            let l = self.model.loops.get(l);
            l.is_some_and(|l| l.edges.contains(&edge))
        });
        let lp = lp.ok_or_else(|| broken("a face has lost an edge"))?;
        Ok((lp, self.take_out(lp, edge)?))
    }

    /// Removes `edge` from `lp`; returns where it was.
    fn take_out(&mut self, lp: LoopId, edge: EdgeId) -> OperationResult<usize> {
        let l = self
            .model
            .loops
            .get_mut(lp)
            .ok_or_else(|| broken("a face has no boundary"))?;
        let at = l
            .find_edge(edge)
            .ok_or_else(|| broken("a fillet has lost its end"))?;
        l.remove_edge(at);
        Ok(at)
    }

    /// The boundary of `face` in which `one` and `two` follow each other, and
    /// the position of the later one.
    pub(super) fn between(
        &self,
        face: FaceId,
        one: EdgeId,
        two: EdgeId,
    ) -> OperationResult<(LoopId, usize)> {
        let loops = self
            .model
            .faces
            .get(face)
            .map(|f| f.all_loops())
            .ok_or_else(|| broken("a face is missing"))?;
        for lp in loops {
            let Some(l) = self.model.loops.get(lp) else {
                continue;
            };
            let n = l.edges.len();
            // Either way round: a face's boundary may run left or right.
            for i in 0..n {
                let pair = (l.edges[i], l.edges[(i + 1) % n]);
                if pair == (two, one) || pair == (one, two) {
                    return Ok((lp, (i + 1) % n));
                }
            }
        }
        Err(broken("two fillets on one face do not meet there"))
    }
}
