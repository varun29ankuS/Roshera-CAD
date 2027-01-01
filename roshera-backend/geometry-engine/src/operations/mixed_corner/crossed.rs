//! A blend that comes to the end of an earlier round on the same flat face, which
//! stops at the wall the blend is on: the sharp edge between that wall and the round
//! bends the other way than the blended one, and leaves the vertex in line with it.
//!
//! The blend runs straight on, the round is run on past its end, and the two are cut
//! back to where they meet. Where the blend is as wide as the round nothing is left
//! of the edge between the round and the wall.

use super::close::{broken, finish, numeric, Work};
use super::cut_end::{run_on, CutEnd};
use super::joint::{leaving, Around};
use super::narrower::NarrowerEnd;
use super::rims::{follow, Corner, Rim, Strip, SQUARE};
use super::roll::JOIN;
use super::{Blend, Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::{rewire_edge_vertex, BlendEdgeSurgery};
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::orientation::orient_face_for_outward_at;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

/// The end of a blend at a vertex where no other one ends.
pub(crate) enum End {
    Cut(CutEnd),
    Crossed(CrossedEnd),
    Narrower(Box<NarrowerEnd>),
}

impl End {
    pub(super) fn of(
        model: &BRepModel,
        solid: SolidId,
        around: &Around,
        vertex: VertexId,
        edge: EdgeId,
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) -> Option<Result<Self, Unmade>> {
        let size = blend(edge, vertex)?;
        if let Some(c) = CrossedEnd::of(model, around, vertex, edge, size) {
            return Some(c.map(Self::Crossed));
        }
        if let Some(n) = NarrowerEnd::of(model, solid, around, vertex, edge, size) {
            return Some(n.map(|n| Self::Narrower(Box::new(n))));
        }
        CutEnd::of(model, around, vertex, edge, blend).map(|c| c.map(Self::Cut))
    }

    pub(super) fn vertex(&self) -> VertexId {
        match self {
            Self::Cut(c) => c.vertex(),
            Self::Crossed(c) => c.corner.vertex,
            Self::Narrower(n) => n.vertex(),
        }
    }

    /// The edges it takes a part of.
    pub(super) fn edges(&self) -> Vec<EdgeId> {
        match self {
            Self::Cut(c) => c.edges().to_vec(),
            Self::Crossed(c) => vec![c.rim.edge],
            Self::Narrower(n) => vec![n.edge()],
        }
    }

    pub(super) fn takes(&self, edge: EdgeId) -> Option<Take> {
        match self {
            Self::Cut(c) => c.takes(edge),
            Self::Crossed(c) => c.takes(edge),
            Self::Narrower(n) => n.takes(edge),
        }
    }

    /// Builds the end and returns its new face, if it has one of its own.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Option<FaceId>> {
        match self {
            Self::Cut(c) => c.build(model, solid, surgeries, blend_of)?,
            Self::Crossed(c) => c.build(model, solid, surgeries, blend_of)?,
            Self::Narrower(n) => return n.build(model, solid, surgeries, blend_of).map(Some),
        }
        Ok(None)
    }
}

/// The blend's section square to its edge.
#[derive(Clone, Copy)]
enum Section {
    Round(f64),
    /// How far in on the flat face and on the wall.
    Bevel(f64, f64),
}

impl Section {
    /// How far in from the wall, and how far from the flat face, it is at `u`: from
    /// the wall at nothing to the flat face at one.
    fn at(self, u: f64) -> (f64, f64) {
        match self {
            Self::Round(r) => {
                // One less the cosine and one less the sine, without the loss.
                let less = |angle: f64| 2.0 * (0.5 * angle).sin().powi(2);
                (r * less(u * FRAC_PI_2), r * less((1.0 - u) * FRAC_PI_2))
            }
            Self::Bevel(level, wall) => {
                let left = (1.0 - u) * (1.0 - u);
                (level * (1.0 - left), wall * left)
            }
        }
    }

    /// How far in on the flat face and on the wall.
    fn reach(self) -> [f64; 2] {
        match self {
            Self::Round(r) => [r, r],
            Self::Bevel(level, wall) => [level, wall],
        }
    }
}

pub(crate) struct CrossedEnd {
    corner: Corner,
    rim: Rim,
    section: Section,
    /// The earlier round, its smooth border on the flat face, and the way from that
    /// over the round, square to its axis.
    round: FaceId,
    border: EdgeId,
    over: Vector3,
    radius: f64,
    /// The other end of the sharp edge, where the blend uses all of it.
    all: Option<VertexId>,
}

impl CrossedEnd {
    fn of(
        model: &BRepModel,
        around: &Around,
        vertex: VertexId,
        edge: EdgeId,
        blend: Blend,
    ) -> Option<Result<Self, Unmade>> {
        let there = around.ending_at(model, vertex);
        if there.len() != 3 {
            return None;
        }
        let bends = |e: EdgeId| classify_dihedral(model, e).ok().flatten();
        let convex = match bends(edge)? {
            DihedralClass::Convex => true,
            DihedralClass::Concave => false,
            _ => return None,
        };
        let other = if convex {
            DihedralClass::Concave
        } else {
            DihedralClass::Convex
        };
        let mut others = there.iter().copied().filter(|&e| e != edge);
        let two = [others.next()?, others.next()?];
        let (sharp, border) = match two.map(|e| bends(e) == Some(other)) {
            [true, false] => (two[0], two[1]),
            [false, true] => (two[1], two[0]),
            _ => return None,
        };
        let beside = around.beside(edge)?;
        let on = |e: EdgeId| {
            let faces = around.beside(e)?;
            beside.into_iter().find(|f| faces.contains(f))
        };
        let (level, wall) = (on(border)?, on(sharp)?);
        let round = around.beside(border)?.into_iter().find(|&f| f != level)?;
        if level == wall || !around.beside(sharp)?.contains(&round) {
            return None;
        }
        let under = |f: FaceId| model.surfaces.get(model.faces.get(f)?.surface_id);
        if [level, wall]
            .into_iter()
            .any(|f| !under(f).is_some_and(|s| s.as_any().is::<Plane>()))
        {
            return None;
        }
        let (on_axis, axis, radius) = straight_round(under(round)?)?;
        let at: Point3 = model.vertices.get(vertex)?.position.into();
        let normal = get_face_oriented_normal(model, level, &at).ok()?;
        let out = get_face_oriented_normal(model, wall, &at).ok()?;
        let down = if convex { -normal } else { normal };
        let dir = leaving(model, edge, vertex)?;
        let into = if convex { -out } else { out };
        // The round touches the flat face where the blended edge ends.
        let near = model.tolerance.distance();
        let to_axis = on_axis - at;
        let to_axis = to_axis - axis * to_axis.dot(&axis);
        let over = down.cross(&axis);
        let over = if over.dot(&dir) < 0.0 { -over } else { over };
        if out.dot(&down).abs() > SQUARE
            || axis.dot(&down).abs() > SQUARE
            || (to_axis - down * radius).magnitude() > near
            || over.dot(&dir) <= SQUARE
            || leaving(model, border, vertex)?.dot(&into) >= 0.0
            || leaving(model, sharp, vertex)?.dot(&dir) <= 0.0
        {
            return None;
        }
        let section = match blend {
            Blend::Round(r) => Section::Round(r),
            Blend::Bevel {
                first,
                on_first,
                on_other,
            } if first == level => Section::Bevel(on_first, on_other),
            Blend::Bevel {
                on_first, on_other, ..
            } => Section::Bevel(on_other, on_first),
        };
        // How far down the sharp edge goes along the round.
        let e = model.edges.get(sharp)?;
        let far = if e.start_vertex == vertex {
            e.end_vertex
        } else {
            e.start_vertex
        };
        let far_at: Point3 = model.vertices.get(far)?.position.into();
        let deep = (far_at - at).dot(&down);
        let [_, wants] = section.reach();
        if wants > deep.min(radius) + near {
            return Some(Err(Unmade::new(format!(
                "the blend of edge {edge} ends there on an earlier round that goes only \
                 {:.4} down beside it: the largest size that fits is {:.4}",
                deep.min(radius),
                deep.min(radius)
            ))));
        }
        let made = Self {
            corner: Corner {
                vertex,
                at,
                level,
                sharp,
                down,
                convex,
                alike: false,
            },
            rim: Rim {
                edge,
                wall,
                dir,
                level: into,
                bend: 0.0,
            },
            section,
            round,
            border,
            over,
            radius,
            all: (wants >= deep - near).then_some(far),
        };
        let outline: Vec<Point3> = [Vector3::ZERO, made.at(1.0), dir * made.along()]
            .into_iter()
            .map(|p| p + at)
            .collect();
        Some(if hole_under(model, level, &[edge, border], &outline) {
            Err(Unmade::new(format!(
                "the blend of edge {edge} would end over a hole in face {level}"
            )))
        } else {
            Ok(made)
        })
    }

    /// Where the blend and the round meet, at `u` of the blend's section.
    fn at(&self, u: f64) -> Vector3 {
        let (rim, over) = (&self.rim, self.over);
        let (y, t) = self.section.at(u);
        let wide = (t * (2.0 * self.radius - t)).max(0.0).sqrt();
        let along = (wide - y * rim.level.dot(&over)) / rim.dir.dot(&over);
        rim.level * y + rim.dir * along + self.corner.down * t
    }

    /// How much of the blended edge is gone where the two have met.
    fn along(&self) -> f64 {
        let ends = [0.0, 1.0].map(|u| self.at(u).dot(&self.rim.dir));
        ends[0].max(ends[1]).max(0.0)
    }

    fn takes(&self, edge: EdgeId) -> Option<Take> {
        if edge != self.rim.edge {
            return None;
        }
        let (need, [level, wall]) = (self.along(), self.section.reach());
        let size = level.max(wall);
        Some(Take {
            need,
            size,
            slope: need / size,
        })
    }

    fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<()> {
        let (corner, rim) = (&self.corner, &self.rim);
        let [size, _] = self.section.reach();
        let cut = follow(size, &|u| {
            Ok(u.iter().map(|&u| self.at(u) + corner.at).collect())
        })?;
        let strip = Strip::of(corner, rim, surgeries, blend_of)?;
        let (foot, top) = (self.at(0.0), self.at(1.0));
        let mut w = Work::new(model, corner.at, JOIN * size);
        if let Some(far) = self.all {
            // The two are a tolerance apart at most.
            w.take_up(foot, far);
        }
        let (low, high) = (w.vertex(foot), w.vertex(top));
        w.restart(strip.wall, strip.old[1], low, foot)?;
        w.restart(strip.level, strip.old[0], high, top)?;
        w.restart(self.border, corner.vertex, high, top)?;
        match self.section {
            Section::Round(r) => rim.put_on_whole(w.model, corner, &strip, r)?,
            Section::Bevel(level, wall) => {
                // Its whole plane: it may run on past the vertex.
                let (a, b) = (rim.level * level, corner.down * wall);
                let square = rim.dir.cross(&(a - b)).normalize().map_err(numeric)?;
                let plane = Plane::new(a + corner.at, square, rim.dir).map_err(numeric)?;
                let out = (a + b) * if corner.convex { -1.0 } else { 1.0 };
                let orientation = orient_face_for_outward_at(&plane, out, 0.0, 0.0)?;
                let plane = w.model.surfaces.add(Box::new(plane));
                let face = w.model.faces.get_mut(strip.face);
                let face = face.ok_or_else(|| broken("a blend face is missing"))?;
                face.surface_id = plane;
                face.orientation = orientation;
            }
        }
        run_on(w.model, self.round)?;
        let cut = w.edge(cut, foot, top);
        w.close_strip(strip.face, strip.cap, vec![cut])?;
        if self.all.is_some() {
            w.take_from(rim.wall, corner.sharp)?;
            let (lp, at) = w.take_from(self.round, corner.sharp)?;
            w.bridge(lp, at, vec![cut])?;
            w.model.edges.remove(corner.sharp);
        } else {
            let e = w.model.edges.get(corner.sharp);
            let ends_here = e.is_some_and(|e| e.end_vertex == corner.vertex);
            rewire_edge_vertex(w.model, corner.sharp, corner.vertex, low, ends_here, true)?;
            let (lp, at) = w.between(self.round, self.border, corner.sharp)?;
            w.bridge(lp, at, vec![cut])?;
        }
        let touched = [corner.level, rim.wall, self.round, strip.face];
        let old = strip.old.into_iter().chain([corner.vertex]);
        let old = old.filter(|v| ![low, high].contains(v)).collect();
        finish(w.model, solid, &[], touched, old)
    }
}
