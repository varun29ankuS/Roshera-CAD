//! Set-back corners: where three fillets meet, each stops short of the corner and
//! one smooth patch takes over.
//!
//! The corner is made with a ball first, as without a setback, and then opened up:
//! the fillets' ends move back along their edges, the three faces round off, and
//! the patch fills what is between. In the corner's own axes, the distances `u`
//! from its faces, with fillets of radius `r` set back `s` and `a = s - r`:
//!
//! * by the ball's section, what is kept is everything within `r` of the space
//!   where every `u` is at least `r` and which no more than `√2 a` from
//!   `(s, s, s)`. Its boundary is an arc of radius `a` in each face, a piece of a
//!   ring of tube `r` round each, and a piece of one ball of radius `√2 a + r` in
//!   the middle. All meet with one tangent plane, and all are exact;
//! * by the curvature-continuous section see [`super::set_back_smooth`].
//!
//! That is for a square corner of flat faces. Others are refused.

use super::fillet::FilletOptions;
use super::fillet_clearance::hole_under;
use super::orientation::orient_face_for_outward_at;
use super::section_round::Section;
use super::set_back_smooth::Smooth;
use super::slanted_end::{faces_of, rounded_down};
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Arc, Curve, Line, NurbsCurve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::fillet_surfaces::CylindricalFillet;
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::shell::{Shell, ShellId, ShellType};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cylinder, Plane, RuledSurface, Sphere, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::{HashMap, HashSet};
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, PI, SQRT_2};

pub(super) fn torn() -> OperationError {
    OperationError::InvalidGeometry("a set-back corner's boundary does not close".to_string())
}

pub(super) fn numeric(e: impl std::fmt::Display) -> OperationError {
    OperationError::NumericalError(format!("a set-back corner: {e}"))
}

/// A corner the ball has rounded. Everything threefold goes by axis: `axes[i]`
/// runs along the edge fillet `i` was made on, away from the corner and into the
/// face it is square to, `flats[i]`.
pub(super) struct Corner {
    /// Where the three faces would meet.
    at: Point3,
    axes: [Vector3; 3],
    radius: f64,
    ball: FaceId,
    fillets: [FaceId; 3],
    flats: [FaceId; 3],
    /// The ball's side on each fillet, and its corner on each flat.
    sides: [EdgeId; 3],
    tips: [VertexId; 3],
    /// Fillet `i`'s line on the flat after it and on the one after that.
    lines: [[EdgeId; 2]; 3],
    /// 1 where the corner sticks out of the solid, -1 where it goes in.
    raised: f64,
}

fn point_of(model: &BRepModel, v: VertexId) -> OperationResult<Point3> {
    let v = model.vertices.get(v).ok_or_else(torn)?;
    Ok(Point3::from(v.position))
}

fn ends_of(model: &BRepModel, e: EdgeId) -> OperationResult<[VertexId; 2]> {
    let e = model.edges.get(e).ok_or_else(torn)?;
    Ok([e.start_vertex, e.end_vertex])
}

fn outer_edges(model: &BRepModel, f: FaceId) -> OperationResult<Vec<EdgeId>> {
    let f = model.faces.get(f).ok_or_else(torn)?;
    Ok(model
        .loops
        .get(f.outer_loop)
        .ok_or_else(torn)?
        .edges
        .clone())
}

fn surface_as<T: Surface + Clone + 'static>(model: &BRepModel, f: FaceId) -> Option<T> {
    let surface = model.surfaces.get(model.faces.get(f)?.surface_id)?;
    surface.as_any().downcast_ref::<T>().cloned()
}

/// Whether a face is what a ball leaves along a straight edge.
fn is_ball_run(model: &BRepModel, f: FaceId) -> bool {
    surface_as::<Cylinder>(model, f).is_some()
        || surface_as::<CylindricalFillet>(model, f)
            .is_some_and(|run| run.spine.is_linear(model.tolerance))
}

impl Corner {
    fn read(
        model: &BRepModel,
        solid: SolidId,
        ball: FaceId,
        fillets: &HashSet<FaceId>,
        tol: Tolerance,
    ) -> OperationResult<Self> {
        let unlike = || {
            OperationError::NotImplemented(
                "a set-back is made at a square corner of three flat faces, its three edges \
                 rounded by one radius: a corner here is not one"
                    .to_string(),
            )
        };
        let sphere: Sphere = surface_as(model, ball).ok_or_else(unlike)?;
        let (centre, radius) = (sphere.center, sphere.radius);
        let round = outer_edges(model, ball)?;
        let &[x, y, z] = round.as_slice() else {
            return Err(unlike());
        };
        let around = faces_of(model, solid);
        let beside = |e: EdgeId, not: FaceId| {
            let has =
                |f: &&FaceId| **f != not && outer_edges(model, **f).is_ok_and(|l| l.contains(&e));
            around.iter().find(has).copied()
        };
        // The tip that is on neither end of a side is opposite it.
        let sides = [x, y, z];
        let ends = [ends_of(model, x)?, ends_of(model, y)?, ends_of(model, z)?];
        let mut tips = [0; 3];
        for i in 0..3 {
            let [p, q] = ends[(i + 1) % 3];
            let tip = if ends[i].contains(&p) { q } else { p };
            if ends[i].contains(&tip) || !ends[(i + 2) % 3].contains(&tip) {
                return Err(unlike());
            }
            tips[i] = tip;
        }
        let mut axes = [Vector3::ZERO; 3];
        for i in 0..3 {
            let spoke = centre - point_of(model, tips[i])?;
            if (spoke.magnitude() - radius).abs() > tol.distance() {
                return Err(unlike());
            }
            axes[i] = spoke.normalize().map_err(numeric)?;
        }
        let square = tol.parallel_threshold();
        if (0..3).any(|i| axes[i].dot(&axes[(i + 1) % 3]).abs() > square) {
            return Err(unlike());
        }
        let at = centre - (axes[0] + axes[1] + axes[2]) * radius;

        let mut own = [0; 3];
        let mut lines = [[0; 2]; 3];
        let mut flats = [None; 3];
        for i in 0..3 {
            own[i] = beside(sides[i], ball)
                .filter(|f| fillets.contains(f))
                .ok_or_else(unlike)?;
            if !is_ball_run(model, own[i]) {
                return Err(unlike());
            }
            let bounds = outer_edges(model, own[i])?;
            for (k, line) in lines[i].iter_mut().enumerate() {
                let j = (i + 1 + k) % 3;
                let found = bounds.iter().copied().find(|&e| {
                    e != sides[i] && ends_of(model, e).is_ok_and(|v| v.contains(&tips[j]))
                });
                *line = found.ok_or_else(unlike)?;
                let flat = beside(*line, own[i]).ok_or_else(unlike)?;
                if surface_as::<Plane>(model, flat).is_none()
                    || flats[j].is_some_and(|other| other != flat)
                {
                    return Err(unlike());
                }
                flats[j] = Some(flat);
            }
        }
        let [Some(f), Some(g), Some(h)] = flats else {
            return Err(unlike());
        };
        let middle = centre - (axes[0] + axes[1] + axes[2]) * (radius / 3f64.sqrt());
        let outward = super::fillet::get_face_oriented_normal(model, ball, &middle)?;
        let raised = if outward.dot(&(middle - centre)) > 0.0 {
            1.0
        } else {
            -1.0
        };
        Ok(Corner {
            at,
            axes,
            radius,
            ball,
            fillets: own,
            flats: [f, g, h],
            sides,
            tips,
            lines,
            raised,
        })
    }

    /// The point at distances `u` from the three faces.
    pub(super) fn place(&self, u: [f64; 3]) -> Point3 {
        self.at + self.axes[0] * u[0] + self.axes[1] * u[1] + self.axes[2] * u[2]
    }

    fn distances(&self, p: Point3) -> [f64; 3] {
        self.axes.map(|a| (p - self.at).dot(&a))
    }

    /// Out of the solid, from the middle of the patch.
    pub(super) fn outward(&self) -> Vector3 {
        (self.axes[0] + self.axes[1] + self.axes[2]) * -self.raised
    }

    /// How far back fillet `i` can stop: to its other end, or half-way to the
    /// next corner that is set back too.
    fn room(&self, model: &BRepModel, i: usize, tips: &HashSet<VertexId>) -> OperationResult<f64> {
        let mut room = f64::INFINITY;
        for (k, &line) in self.lines[i].iter().enumerate() {
            let tip = self.tips[(i + 1 + k) % 3];
            let [p, q] = ends_of(model, line)?;
            let far = if p == tip { q } else { p };
            let length = (point_of(model, far)? - self.at).dot(&self.axes[i]);
            room = room.min(if tips.contains(&far) {
                0.5 * (length + self.radius)
            } else {
                length
            });
        }
        Ok(room)
    }

    /// Refuses a patch that something else of the solid comes into.
    fn is_clear(
        &self,
        model: &BRepModel,
        solid: SolidId,
        patch: &Patch,
        tol: Tolerance,
    ) -> OperationResult<()> {
        let s = patch.setback();
        let refuse = |f: FaceId| {
            Err(OperationError::InvalidGeometry(format!(
                "a corner set back by {s} would run into face {f}"
            )))
        };
        let near = tol.distance();
        let taken = |p: Point3| {
            let u = self.distances(p);
            u.iter().all(|x| (-near..=s).contains(x)) && patch.outside(u) > near
        };
        for j in 0..3 {
            let (i, k) = ((j + 1) % 3, (j + 2) % 3);
            let mut outline = vec![self.place(on([(i, self.radius), (k, self.radius)]))];
            outline.extend(patch.border(j).into_iter().map(|u| self.place(u)));
            let own = [self.lines[i][1], self.lines[k][0]];
            if hole_under(model, self.flats[j], &own, &outline) {
                return refuse(self.flats[j]);
            }
        }
        let own: HashSet<FaceId> = self.fillets.into_iter().chain([self.ball]).collect();
        let ours: HashSet<EdgeId> = self
            .lines
            .iter()
            .flatten()
            .chain(&self.sides)
            .copied()
            .collect();
        let size = patch.setback() * 3f64.sqrt();
        let middle = self.place([0.5 * s; 3]);
        for f in faces_of(model, solid) {
            if own.contains(&f) {
                continue;
            }
            let face = model.faces.get(f).ok_or_else(torn)?;
            for l in face.all_loops() {
                for &e in &model.loops.get(l).ok_or_else(torn)?.edges {
                    if ours.contains(&e) {
                        continue;
                    }
                    let edge = model.edges.get(e).ok_or_else(torn)?;
                    for i in 0..=EDGE_LOOKS {
                        let p = edge.evaluate(i as f64 / EDGE_LOOKS as f64, &model.curves)?;
                        if taken(p) {
                            return refuse(f);
                        }
                    }
                }
            }
            // What is kept is convex: a flat face comes in at its boundary or not
            // at all. A curved one is looked at where it is near.
            let surface = model.surfaces.get(face.surface_id).ok_or_else(torn)?;
            if surface.as_any().is::<Plane>() {
                continue;
            }
            let (u, v) = surface.closest_point(&middle, tol)?;
            if surface.point_at(u, v)?.distance(&middle) > size {
                continue;
            }
            if mesh_of(model, f).into_iter().any(taken) {
                return refuse(f);
            }
        }
        Ok(())
    }
}

/// How many pieces an edge is looked at in for what comes into a patch.
const EDGE_LOOKS: usize = 24;

fn mesh_of(model: &BRepModel, face: FaceId) -> Vec<Point3> {
    use crate::tessellation::{
        edge_cache::EdgeSampleCache, tessellate_shell, TessellationParams, TriangleMesh,
    };
    let mut alone = Shell::new(0, ShellType::Open);
    alone.add_face(face);
    let params = TessellationParams::coarse();
    let mut mesh = TriangleMesh::new();
    tessellate_shell(
        &alone,
        model,
        &params,
        &EdgeSampleCache::new(&params),
        &mut mesh,
    );
    mesh.vertices.iter().map(|v| v.position).collect()
}

/// Distances that are nothing but the two given, each with its axis.
fn on(some: [(usize, f64); 2]) -> [f64; 3] {
    let mut u = [0.0; 3];
    for (i, x) in some {
        u[i] = x;
    }
    u
}

/// What closes the corner, in the distances from its faces.
enum Patch {
    Ball { r: f64, s: f64 },
    Smooth(Smooth),
}

impl Patch {
    fn setback(&self) -> f64 {
        match self {
            Patch::Ball { s, .. } => *s,
            Patch::Smooth(smooth) => smooth.setback(),
        }
    }

    /// How far a point is outside what is kept, less than nothing inside.
    fn outside(&self, u: [f64; 3]) -> f64 {
        match self {
            Patch::Smooth(smooth) => smooth.outside(u),
            Patch::Ball { r, s } => {
                let a = s - r;
                // The nearest point with every distance at least r, seen from
                // (s, s, s), and drawn in to the ball there.
                let q = u.map(|x| (s - x).clamp(0.0, a));
                let size = q.iter().map(|x| x * x).sum::<f64>().sqrt();
                let past = |q: [f64; 3]| {
                    let d = [0, 1, 2].map(|i| (s - u[i]).max(0.0) - q[i]);
                    d.iter().map(|x| x * x).sum::<f64>().sqrt() - r
                };
                if size <= SQRT_2 * a {
                    return past(q);
                }
                // On the ball, or on the ring where it meets a face of the cube.
                let v = u.map(|x| (s - x).max(0.0));
                let long = v.iter().map(|x| x * x).sum::<f64>().sqrt();
                let onto = v.map(|x| x * SQRT_2 * a / long);
                let Some(i) = (0..3).max_by(|&i, &j| onto[i].total_cmp(&onto[j])) else {
                    return past(q);
                };
                if onto[i] <= a {
                    return past(onto);
                }
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let flat = v[j].hypot(v[k]);
                let mut ring = [0.0; 3];
                (ring[i], ring[j], ring[k]) = (a, v[j] * a / flat, v[k] * a / flat);
                past(ring)
            }
        }
    }

    /// The new border of flat `j`, from the fillet after it to the one after that.
    fn border(&self, j: usize) -> Vec<[f64; 3]> {
        let (i, k) = ((j + 1) % 3, (j + 2) % 3);
        match self {
            Patch::Ball { r, s } => (0..=16)
                .map(|n| {
                    let (sine, cosine) = (FRAC_PI_2 * n as f64 / 16.0).sin_cos();
                    on([(i, s - (s - r) * sine), (k, s - (s - r) * cosine)])
                })
                .collect(),
            Patch::Smooth(smooth) => {
                let (s, r) = (smooth.setback(), smooth.reach());
                vec![
                    on([(i, s), (k, r)]),
                    on([(i, s), (k, s)]),
                    on([(i, r), (k, s)]),
                ]
            }
        }
    }
}

/// Edges with the vertex each starts from, one after another.
pub(super) type Chain = Vec<(EdgeId, VertexId)>;

/// New edges and faces of the boundary being made.
pub(super) struct Maker<'m> {
    pub(super) model: &'m mut BRepModel,
    shell: ShellId,
    tol: Tolerance,
}

impl Maker<'_> {
    pub(super) fn vertex(&mut self, p: Point3) -> VertexId {
        self.model.vertices.add(p.x, p.y, p.z)
    }

    pub(super) fn edge(
        &mut self,
        curve: Box<dyn Curve>,
        from: VertexId,
        to: VertexId,
    ) -> OperationResult<EdgeId> {
        let range = curve.parameter_range();
        for (t, v) in [(range.start, from), (range.end, to)] {
            let off = curve.point_at(t)?.distance(&point_of(self.model, v)?);
            if off > self.tol.distance() {
                return Err(numeric(format!("an edge ends {off:.1e} off its corner")));
            }
        }
        let curve = self.model.curves.add(curve);
        Ok(self.model.edges.add(Edge::new_with_tolerance(
            0,
            from,
            to,
            curve,
            EdgeOrientation::Forward,
            ParameterRange::new(range.start, range.end),
            self.tol.distance(),
        )))
    }

    fn line(&mut self, from: VertexId, to: VertexId) -> OperationResult<EdgeId> {
        let line = Line::new(point_of(self.model, from)?, point_of(self.model, to)?);
        self.edge(Box::new(line), from, to)
    }

    fn walk(&self, chain: &[(EdgeId, VertexId)]) -> OperationResult<Vec<(EdgeId, bool)>> {
        let way = |&(e, from): &(EdgeId, VertexId)| {
            let [p, q] = ends_of(self.model, e)?;
            if p == from || q == from {
                Ok((e, p == from))
            } else {
                Err(torn())
            }
        };
        chain.iter().map(way).collect()
    }

    /// A face with `sides` round it. Which way round follows from the faces that
    /// have one of them already.
    pub(super) fn face(
        &mut self,
        surface: Box<dyn Surface>,
        middle: Point3,
        outward: Vector3,
        sides: &[(EdgeId, VertexId)],
        used: &mut HashMap<EdgeId, bool>,
    ) -> OperationResult<FaceId> {
        let (u, v) = surface.closest_point(&middle, self.tol)?;
        let orientation = orient_face_for_outward_at(surface.as_ref(), outward, u, v)?;
        let mut walk = self.walk(sides)?;
        let known = walk.iter().find_map(|(e, way)| Some((*used.get(e)?, *way)));
        let (theirs, ours) = known.ok_or_else(torn)?;
        if theirs == ours {
            walk.reverse();
            walk.iter_mut().for_each(|(_, way)| *way ^= true);
        }
        let mut boundary = Loop::new(0, LoopType::Outer);
        for (e, way) in walk {
            boundary.add_edge(e, way);
            used.insert(e, way);
        }
        let boundary = self.model.loops.add(boundary);
        let surface = self.model.surfaces.add(surface);
        let made = Face::new(0, surface, boundary, orientation);
        let made = self.model.faces.add(made);
        crate::tessellation::surface::measure_and_set_face_uv_bounds(self.model, made);
        let shell = self.model.shells.get_mut(self.shell).ok_or_else(torn)?;
        shell.add_face(made);
        Ok(made)
    }

    /// Puts `chain`, from `from` to `to`, into the boundary of `face`: for the edge
    /// `old`, or where the boundary stops at one of the two and goes on from the
    /// other.
    fn mend(
        &mut self,
        face: FaceId,
        old: Option<EdgeId>,
        [from, to]: [VertexId; 2],
        chain: &[(EdgeId, VertexId)],
        used: &mut HashMap<EdgeId, bool>,
    ) -> OperationResult<()> {
        let mut walk = self.walk(chain)?;
        let outer = self.model.faces.get(face).ok_or_else(torn)?.outer_loop;
        let l = self.model.loops.get(outer).ok_or_else(torn)?;
        let n = l.edges.len();
        let run = |i: usize| -> OperationResult<[VertexId; 2]> {
            let [p, q] = ends_of(self.model, l.edges[i % n])?;
            Ok(if l.orientations[i % n] {
                [p, q]
            } else {
                [q, p]
            })
        };
        let mut place = None;
        for i in 0..n {
            let (before, after) = match old {
                Some(e) if e == l.edges[i] => (run(i + n - 1)?[1], run(i + 1)?[0]),
                Some(_) => continue,
                None => (run(i)?[1], run(i + 1)?[0]),
            };
            if [before, after] == [from, to] {
                place = Some((i, true));
            } else if [after, before] == [from, to] {
                place = Some((i, false));
            }
        }
        let (i, forward) = place.ok_or_else(torn)?;
        if !forward {
            walk.reverse();
            walk.iter_mut().for_each(|(_, way)| *way ^= true);
        }
        let at = if old.is_some() {
            i..i + 1
        } else {
            i + 1..i + 1
        };
        let l = self.model.loops.get_mut(outer).ok_or_else(torn)?;
        l.edges.splice(at.clone(), walk.iter().map(|w| w.0));
        l.orientations.splice(at, walk.iter().map(|w| w.1));
        l.invalidate_cache();
        used.extend(walk);
        crate::tessellation::surface::measure_and_set_face_uv_bounds(self.model, face);
        Ok(())
    }
}

impl Corner {
    /// Opens the corner and fills it with `patch`. Gives the new faces.
    fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        patch: &Patch,
        tol: Tolerance,
    ) -> OperationResult<Vec<FaceId>> {
        let shells = model.solids.get(solid).ok_or_else(torn)?.all_shells();
        let holds = |s: &ShellId| {
            let shell = model.shells.get(*s);
            shell.is_some_and(|s| s.faces.contains(&self.ball))
        };
        let shell = shells.into_iter().find(holds).ok_or_else(torn)?;
        let mut make = Maker { model, shell, tol };
        let (r, s) = (self.radius, patch.setback());

        // Fillet i now ends on the flats after it at `feet[i]`.
        let mut feet = [[0; 2]; 3];
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            feet[i] = [
                make.vertex(self.place(on([(i, s), (k, r)]))),
                make.vertex(self.place(on([(i, s), (j, r)]))),
            ];
            for (end, line) in self.lines[i].into_iter().enumerate() {
                let tip = self.tips[(i + 1 + end) % 3];
                make.model.edges.get(line).ok_or_else(torn)?;
                pull_back(make.model, line, tip, feet[i][end], tol)?;
            }
        }
        let mut used = HashMap::new();
        let made = match patch {
            Patch::Ball { .. } => self.rings(&mut make, s, feet, &mut used)?,
            Patch::Smooth(smooth) => {
                // The flats keep their sides straight, out to where the setbacks meet.
                let mut borders = [[0; 2]; 3];
                let mut outs = [0; 3];
                let mut ends = [0; 3];
                for i in 0..3 {
                    let mut apex = [0.0; 3];
                    apex[i] = s;
                    let apex = self.place(apex);
                    let legs = [(i + 2) % 3, (i + 1) % 3].map(|j| self.axes[j] * r);
                    let curve = smooth.section().curve(apex, legs)?;
                    ends[i] = make.edge(Box::new(curve), feet[i][0], feet[i][1])?;
                    let chain = [(ends[i], feet[i][0])];
                    make.mend(
                        self.fillets[i],
                        Some(self.sides[i]),
                        feet[i],
                        &chain,
                        &mut used,
                    )?;
                }
                for j in 0..3 {
                    let (i, k) = ((j + 1) % 3, (j + 2) % 3);
                    outs[j] = make.vertex(self.place(on([(i, s), (k, s)])));
                    borders[j] = [
                        make.line(feet[i][1], outs[j])?,
                        make.line(outs[j], feet[k][0])?,
                    ];
                    let chain = [(borders[j][0], feet[i][1]), (borders[j][1], outs[j])];
                    let gap = [feet[i][1], feet[k][0]];
                    make.mend(self.flats[j], None, gap, &chain, &mut used)?;
                }
                smooth.faces(&mut make, self, feet, ends, outs, borders, &mut used)?
            }
        };

        let shell = make.model.shells.get_mut(shell).ok_or_else(torn)?;
        shell.faces.retain(|f| *f != self.ball);
        let gone = make.model.faces.get(self.ball).ok_or_else(torn)?.outer_loop;
        make.model.faces.remove(self.ball);
        super::delete::purge_face_sidecars(make.model, self.ball);
        make.model.loops.remove(gone);
        for e in self.sides {
            make.model.edges.remove(e);
        }
        for v in self.tips {
            make.model.vertices.remove(v);
        }
        Ok(made)
    }

    /// The exact patch: a piece of a ring at each flat, a piece of a ball between.
    fn rings(
        &self,
        make: &mut Maker,
        s: f64,
        feet: [[VertexId; 2]; 3],
        used: &mut HashMap<EdgeId, bool>,
    ) -> OperationResult<Vec<FaceId>> {
        let r = self.radius;
        let a = s - r;
        let arc = |centre: Point3, x: Vector3, y: Vector3, size: f64, from: f64, turn: f64| {
            let normal = x.cross(&y);
            Arc::with_x_axis(centre, normal, x, size, from, turn)
                .map(|a| Box::new(a) as Box<dyn Curve>)
                .map_err(numeric)
        };
        let low = r - r * FRAC_1_SQRT_2;
        // Each fillet's end, in halves that meet where the ball does.
        let mut halves = [[0; 2]; 3];
        let mut mids = [0; 3];
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let mut u = [low; 3];
            u[i] = s;
            mids[i] = make.vertex(self.place(u));
            let mut c = [r; 3];
            c[i] = s;
            let (c, x, y) = (self.place(c), -self.axes[j], -self.axes[k]);
            let first = arc(c, x, y, r, 0.0, FRAC_PI_4)?;
            let second = arc(c, x, y, r, FRAC_PI_4, FRAC_PI_4)?;
            halves[i] = [
                make.edge(first, feet[i][0], mids[i])?,
                make.edge(second, mids[i], feet[i][1])?,
            ];
            let chain = [(halves[i][0], feet[i][0]), (halves[i][1], mids[i])];
            make.mend(self.fillets[i], Some(self.sides[i]), feet[i], &chain, used)?;
        }
        let mut made = Vec::with_capacity(4);
        let mut inner = Vec::with_capacity(3);
        for j in 0..3 {
            let (i, k) = ((j + 1) % 3, (j + 2) % 3);
            let (x, y) = (-self.axes[k], -self.axes[i]);
            let ground = self.place(on([(i, s), (k, s)]));
            let border = arc(ground, x, y, a, 0.0, FRAC_PI_2)?;
            let border = make.edge(border, feet[i][1], feet[k][0])?;
            let gap = [feet[i][1], feet[k][0]];
            make.mend(self.flats[j], None, gap, &[(border, feet[i][1])], used)?;
            let ring = arc(
                ground + self.axes[j] * low,
                x,
                y,
                a + r * FRAC_1_SQRT_2,
                0.0,
                FRAC_PI_2,
            )?;
            let ring = make.edge(ring, mids[i], mids[k])?;
            inner.push((ring, mids[i], mids[k]));

            let mut surface =
                Torus::new(ground + self.axes[j] * r, -self.axes[j], a, r).map_err(numeric)?;
            // The seam goes on the side away from the piece.
            surface.ref_dir = (x + y) * -FRAC_1_SQRT_2;
            let out = (x + y) * FRAC_1_SQRT_2;
            let (sine, cosine) = (3.0 * PI / 8.0).sin_cos();
            let normal = -self.axes[j] * sine + out * cosine;
            let middle = ground + self.axes[j] * r + out * a + normal * r;
            let sides = [
                (border, feet[i][1]),
                (halves[k][0], feet[k][0]),
                (ring, mids[k]),
                (halves[i][1], mids[i]),
            ];
            let normal = normal * self.raised;
            made.push(make.face(Box::new(surface), middle, normal, &sides, used)?);
        }
        let size = SQRT_2 * a + r;
        let inward = (self.axes[0] + self.axes[1] + self.axes[2]) / 3f64.sqrt();
        let mut ball = Sphere::new(self.place([s; 3]), size).map_err(numeric)?;
        ball.ref_dir = inward;
        ball.north_dir = (self.axes[0] - self.axes[1]) * FRAC_1_SQRT_2;
        // The three rings' edges, end to end.
        let (first, from, mut at) = inner[0];
        let mut sides = vec![(first, from)];
        for _ in 0..2 {
            let next = inner
                .iter()
                .find(|(e, p, q)| (*p == at || *q == at) && !sides.iter().any(|(own, _)| own == e));
            let &(e, p, q) = next.ok_or_else(torn)?;
            sides.push((e, at));
            at = if p == at { q } else { p };
        }
        let middle = ball.center - inward * size;
        made.push(make.face(Box::new(ball), middle, self.outward(), &sides, used)?);
        Ok(made)
    }
}

/// Moves the end of a straight edge at `from` along it to `to`.
fn pull_back(
    model: &mut BRepModel,
    edge: EdgeId,
    from: VertexId,
    to: VertexId,
    tol: Tolerance,
) -> OperationResult<()> {
    let p = point_of(model, to)?;
    let e = model.edges.get(edge).ok_or_else(torn)?;
    let starts = e.start_vertex == from;
    let curve = model.curves.get(e.curve_id).ok_or_else(torn)?;
    let (t, on) = curve.closest_point(&p, tol)?;
    if on.distance(&p) > tol.distance() {
        return Err(torn());
    }
    let first = starts == e.orientation.is_forward();
    let e = model.edges.get_mut(edge).ok_or_else(torn)?;
    if starts {
        e.start_vertex = to;
    } else {
        e.end_vertex = to;
    }
    let range = e.param_range;
    e.param_range = if first {
        ParameterRange::new(t, range.end)
    } else {
        ParameterRange::new(range.start, t)
    };
    Ok(())
}

/// Where the edges to be rounded ran, for a section that is put in afterwards.
pub(super) type Lines = HashMap<EdgeId, [Point3; 2]>;

pub(super) fn lines_of(model: &BRepModel, edges: &[EdgeId]) -> Lines {
    let line = |&e: &EdgeId| {
        let [p, q] = ends_of(model, e).ok()?;
        Some((e, [point_of(model, p).ok()?, point_of(model, q).ok()?]))
    };
    edges.iter().filter_map(line).collect()
}

/// Refuses what no setback can be asked of, before anything is changed.
pub(super) fn check(options: &FilletOptions) -> OperationResult<()> {
    let Some(setback) = options.setback else {
        return Ok(());
    };
    let wrong = |expected: &str| OperationError::InvalidInput {
        parameter: "setback".to_string(),
        expected: expected.to_string(),
        received: setback.to_string(),
    };
    if !(setback.is_finite() && setback > options.common.tolerance.distance()) {
        return Err(wrong("a length above the tolerance"));
    }
    match options.section {
        Section::Circular
        | Section::CurvatureContinuous {
            center_radius: None,
        } => Ok(()),
        _ => Err(OperationError::NotImplemented(format!(
            "a set-back corner joins fillets of a circular section, or curvature-continuous ones \
             that take off as much: not a {} section",
            options.section.name()
        ))),
    }
}

/// Sets back every corner a ball has rounded between `fillets`, whose edges ran
/// along `lines`. In `faces` the new faces take the balls' places. Gives how far
/// at most a fitted face is off its shape.
pub(super) fn set_back(
    model: &mut BRepModel,
    solid: SolidId,
    fillets: &HashMap<EdgeId, FaceId>,
    lines: &Lines,
    faces: &mut Vec<FaceId>,
    options: &FilletOptions,
) -> OperationResult<Option<f64>> {
    let Some(setback) = options.setback else {
        return Ok(None);
    };
    let tol = options.common.tolerance;
    let rolls: HashSet<FaceId> = fillets.values().copied().collect();
    let caps: Vec<FaceId> = faces
        .iter()
        .copied()
        .filter(|f| !rolls.contains(f))
        .collect();
    if caps.is_empty() {
        return Err(OperationError::InvalidInput {
            parameter: "setback".to_string(),
            expected: "edges of which three meet in a corner".to_string(),
            received: "none that do".to_string(),
        });
    }
    let read = |&f: &FaceId| Corner::read(model, solid, f, &rolls, tol);
    let corners = caps.iter().map(read).collect::<OperationResult<Vec<_>>>()?;
    let tips: HashSet<VertexId> = corners.iter().flat_map(|c| c.tips).collect();
    for corner in &corners {
        if setback - corner.radius <= tol.distance() {
            return Err(OperationError::InvalidInput {
                parameter: "setback".to_string(),
                expected: format!("more than the radius, {}", corner.radius),
                received: setback.to_string(),
            });
        }
        for i in 0..3 {
            let room = corner.room(model, i, &tips)?;
            if setback > room - tol.distance() {
                return Err(OperationError::InvalidGeometry(format!(
                    "a setback of {setback} leaves nothing of a fillet between its ends: the \
                     largest that fits is just under {}",
                    rounded_down(room)
                )));
            }
        }
    }
    let mut deviation = None;
    if options.section != Section::Circular {
        let mut each: Vec<(EdgeId, FaceId)> = fillets.iter().map(|(&e, &f)| (e, f)).collect();
        each.sort_unstable();
        for (edge, face) in each {
            let line = lines.get(&edge).ok_or_else(torn)?;
            reshape(model, solid, face, *line, options.section, tol)?;
        }
    }
    // Corners of one size are one shape, fitted once.
    let mut fitted: Vec<(f64, Patch)> = Vec::new();
    for corner in &corners {
        let r = corner.radius;
        if !fitted.iter().any(|(size, _)| *size == r) {
            let patch = if options.section == Section::Circular {
                Patch::Ball { r, s: setback }
            } else {
                let smooth = Smooth::fit(r, setback, tol)?;
                let off: f64 = deviation.unwrap_or(0.0);
                deviation = Some(off.max(smooth.deviation()));
                Patch::Smooth(smooth)
            };
            fitted.push((r, patch));
        }
        let patch = fitted.iter().find(|(size, _)| *size == r);
        let (_, patch) = patch.ok_or_else(torn)?;
        corner.is_clear(model, solid, patch, tol)?;
        let made = corner.build(model, solid, patch, tol)?;
        let i = faces.iter().position(|f| *f == corner.ball);
        let i = i.ok_or_else(torn)?;
        faces.splice(i..=i, made);
    }
    for f in rolls {
        crate::tessellation::surface::measure_and_set_face_uv_bounds(model, f);
    }
    Ok(deviation)
}

/// Gives the fillet `face` on the edge that ran along `line` another section
/// between the same two lines on the faces beside it. A corner's end is left as it
/// is: the corner makes its own.
fn reshape(
    model: &mut BRepModel,
    solid: SolidId,
    face: FaceId,
    line: [Point3; 2],
    section: Section,
    tol: Tolerance,
) -> OperationResult<()> {
    let unlike = || {
        OperationError::NotImplemented(format!(
            "a {} section beside a set-back corner is made on straight edges between flat faces \
             that end on flat faces",
            section.name()
        ))
    };
    if !is_ball_run(model, face) {
        return Err(unlike());
    }
    let along = (line[1] - line[0]).normalize().map_err(numeric)?;
    let edges = outer_edges(model, face)?;
    let (mut lines, mut ends) = (Vec::new(), Vec::new());
    for &e in &edges {
        let [p, q] = ends_of(model, e)?;
        let run = point_of(model, q)? - point_of(model, p)?;
        if run.cross(&along).magnitude() <= tol.distance() {
            lines.push([p, q]);
        } else {
            ends.push((e, [p, q]));
        }
    }
    let (&[one, other], 2) = (lines.as_slice(), ends.len()) else {
        return Err(unlike());
    };
    // Square to the edge, from it to the line's points.
    let square = |v: VertexId| -> OperationResult<Vector3> {
        let d = point_of(model, v)? - line[0];
        Ok(d - along * d.dot(&along))
    };
    let legs = [square(one[0])?, square(other[0])?];
    let around = faces_of(model, solid);
    let mut curves = Vec::with_capacity(2);
    for &(e, [p, q]) in &ends {
        let (from, to) = if one.contains(&p) { (p, q) } else { (q, p) };
        if !one.contains(&from) || !other.contains(&to) {
            return Err(unlike());
        }
        let feet = [point_of(model, from)?, point_of(model, to)?];
        let flat = around.iter().find_map(|&f| {
            let its = f != face && outer_edges(model, f).is_ok_and(|l| l.contains(&e));
            its.then(|| surface_as::<Plane>(model, f)).flatten()
        });
        // Where the edge itself came to that end.
        let slide = |v: Vector3| match &flat {
            Some(plane) => along * (-plane.normal.dot(&v) / plane.normal.dot(&along)),
            None => Vector3::ZERO,
        };
        let apex = feet[0] - legs[0] - slide(legs[0]);
        if (feet[1] - (apex + legs[1] + slide(legs[1]))).magnitude() > tol.distance() {
            return Err(unlike());
        }
        let at = |v: Vector3| apex + v + slide(v);
        let curve = section.carried(legs, at)?;
        // The edge's own goes the edge's way.
        let its = if p == from {
            curve.clone()
        } else {
            section.carried([legs[1], legs[0]], at)?
        };
        curves.push((e, its, curve, (apex - line[0]).dot(&along)));
    }
    let ruled = |i: usize| Box::new(curves[i].2.clone()) as Box<dyn Curve>;
    let first = usize::from(curves[0].3 > curves[1].3);
    let surface: Box<dyn Surface> = Box::new(RuledSurface::new(ruled(first), ruled(1 - first)));
    let normal = {
        let old = model
            .surfaces
            .get(model.faces.get(face).ok_or_else(torn)?.surface_id);
        let old = old.ok_or_else(torn)?;
        let middle = surface.point_at(0.5, 0.5)?;
        let (u, v) = old.closest_point(&middle, tol)?;
        old.normal_at(u, v)? * model.faces.get(face).ok_or_else(torn)?.orientation.sign()
    };
    let orientation = orient_face_for_outward_at(surface.as_ref(), normal, 0.5, 0.5)?;
    let surface = model.surfaces.add(surface);
    let f = model.faces.get_mut(face).ok_or_else(torn)?;
    f.surface_id = surface;
    f.orientation = orientation;
    for (e, its, _, _) in curves {
        let its: NurbsCurve = its;
        let range = its.parameter_range();
        let curve = model.curves.add(Box::new(its));
        let e = model.edges.get_mut(e).ok_or_else(torn)?;
        e.curve_id = curve;
        e.param_range = ParameterRange::new(range.start, range.end);
        e.orientation = EdgeOrientation::Forward;
    }
    Ok(())
}
