//! A round alone at a vertex, that ends on a wall not square to it, or on a round
//! one.
//!
//! The ball stops square to the edge. The wall the round ends on goes on past the
//! upright, or back from it, as the plane or the cylinder it is, and cuts the round
//! over the wall's own line on the level face: `y` in from the rim at a height the
//! quarter circle has there.
//!
//! Where the wall stands on the other side of the level face the upright goes away
//! from the ball, and the wall is run on past it, down to where the round leaves
//! its own wall. It may start out along the rim there.

use super::close::{broken, finish, numeric, Work};
use super::joint::Around;
use super::pair::Blend;
use super::rig::angle_tol;
use super::rims::{section_through, Corner, Rim, Strip};
use super::roll::JOIN;
use super::{Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Cylinder;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::PI;

pub(crate) struct CutEnd {
    corner: Corner,
    radius: f64,
    /// The blended rim, and the one of the wall it ends on.
    rim: Rim,
    end: Rim,
    /// Where the round leaves the level face.
    top: Vector3,
}

impl CutEnd {
    /// The end of the round of `edge` at `vertex`, the only blend there; `None`
    /// where it is not of this sort, or square to a flat wall already.
    pub(super) fn of(
        model: &BRepModel,
        around: &Around,
        vertex: VertexId,
        edge: EdgeId,
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) -> Option<Result<Self, Unmade>> {
        let Blend::Round(radius) = blend(edge, vertex)? else {
            return None;
        };
        let there = around.ending_at(model, vertex);
        let (corner, [rim, end]) = there
            .into_iter()
            .filter(|&e| e != edge)
            .find_map(|e| Corner::of(model, around, vertex, [edge, e]))?;
        // Two flat walls are made by the straight round itself.
        if corner.alike && rim.bend == 0.0 && end.bend == 0.0 {
            return None;
        }
        let near = model.tolerance.distance();
        if rim.bend > 0.0 && 1.0 / rim.bend - radius <= near {
            return None;
        }
        // Where the wall only goes on from the rim's own nothing is cut there.
        if end.dir.dot(&rim.level).abs() <= angle_tol() && end.dir.dot(&rim.dir) < 0.0 {
            return None;
        }
        // The arc the ball stops in may lie on the wall as it is.
        let stands = (0..=8).map(|i| end.depth(rim.level * (radius * f64::from(i) / 8.0)));
        if corner.alike && stands.fold(0.0f64, |off, d| off.max(d.abs())) <= near {
            return None;
        }
        let top = end.meets(&rim, radius)?;
        let made = Self {
            corner,
            radius,
            rim,
            end,
            top,
        };
        Some(match made.hole(model) {
            Some(face) => Err(Unmade::new(format!(
                "the round of edge {edge} would end over a hole in face {face}"
            ))),
            None => Ok(made),
        })
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.corner.vertex
    }

    /// The edges it takes a part of.
    pub(super) fn edges(&self) -> [EdgeId; 3] {
        [self.rim.edge, self.end.edge, self.corner.sharp]
    }

    pub(super) fn takes(&self, edge: EdgeId) -> Option<Take> {
        let need = if edge == self.rim.edge {
            self.rim.along(self.top)
        } else if edge == self.end.edge {
            self.end.along(self.top)
        } else if edge == self.corner.sharp && self.corner.alike {
            self.radius
        } else {
            return None;
        };
        Some(Take {
            need,
            size: self.radius,
            slope: need / self.radius,
        })
    }

    /// The level face, where a hole in it lies under the end of the round.
    fn hole(&self, model: &BRepModel) -> Option<FaceId> {
        let rim = self.rim.border(self.radius, self.top);
        let outline: Vec<Point3> = std::iter::once(Vector3::ZERO)
            .chain(rim.into_iter().rev())
            .map(|p| p + self.corner.at)
            .collect();
        let own = [self.rim.edge, self.end.edge];
        hole_under(model, self.corner.level, &own, &outline).then_some(self.corner.level)
    }

    /// Ends the round where the wall cuts it.
    pub(super) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<()> {
        let (r, corner) = (self.radius, &self.corner);
        let lost = || broken("a round leaves the wall it ends on");
        let cut = section_through(corner, r, &|y| {
            y.iter()
                .map(|&y| self.end.meets(&self.rim, y).ok_or_else(lost))
                .collect()
        })?;
        let strip = Strip::of(corner, &self.rim, surgeries, blend_of)?;
        let foot = corner.down * r;
        let mut w = Work::new(model, corner.at, JOIN * r);
        let (low, top) = (w.vertex(foot), w.vertex(self.top));
        w.end_at(strip.wall, strip.old[1], low)?;
        self.rim
            .restart(&mut w, strip.level, strip.old[0], top, self.top)?;
        self.end
            .restart(&mut w, self.end.edge, corner.vertex, top, self.top)?;
        w.restart(corner.sharp, corner.vertex, low, foot)?;
        self.rim.put_on_whole(w.model, corner, &strip, r)?;
        // Past the upright, or on the other side of the level face, the wall goes on
        // further than it did.
        if !corner.alike || self.end.along(self.top) < 0.0 {
            run_on(w.model, self.end.wall)?;
        }
        let cut = w.edge(cut, foot, self.top);
        w.close_strip(strip.face, strip.cap, vec![cut])?;
        let (lp, at) = w.between(self.end.wall, self.end.edge, corner.sharp)?;
        w.bridge(lp, at, vec![cut])?;
        let touched = [corner.level, self.rim.wall, self.end.wall, strip.face];
        let old = strip.old.into_iter().chain([corner.vertex]);
        let old = old.filter(|v| ![low, top].contains(v)).collect();
        finish(w.model, solid, &[], touched, old)
    }
}

/// Takes the ends off the cylinder or the straight round `wall` lies on.
pub(super) fn run_on(model: &mut BRepModel, wall: FaceId) -> OperationResult<()> {
    let missing = || broken("a wall is missing");
    let on = model.faces.get(wall).ok_or_else(missing)?.surface_id;
    let on = model.surfaces.get(on).ok_or_else(missing)?;
    let whole = match on.as_any().downcast_ref::<Cylinder>() {
        Some(c) => {
            let mut whole = Cylinder {
                height_limits: None,
                angle_limits: None,
                ..*c
            };
            if let Some([from, to]) = c.angle_limits {
                // Its seam opposite the middle of what it was.
                let (sin, cos) = (0.5 * (from + to) + PI).sin_cos();
                whole.ref_dir = c.ref_dir * cos + c.axis.cross(&c.ref_dir) * sin;
            }
            whole
        }
        None => {
            let Some((at, axis, radius)) = straight_round(on) else {
                return Ok(());
            };
            let ((u0, u1), (v0, v1)) = on.parameter_bounds();
            let middle = on.point_at(0.5 * (u0 + u1), 0.5 * (v0 + v1));
            let middle = middle.map_err(numeric)?;
            let mut c = Cylinder::new(at, axis, radius).map_err(numeric)?;
            // Its seam opposite the round.
            let to = at - middle;
            c.ref_dir = (to - axis * to.dot(&axis)).normalize().map_err(numeric)?;
            // The way out of the material stays what it was.
            let out = on.normal_at(0.5 * (u0 + u1), 0.5 * (v0 + v1));
            let turned = out.map_err(numeric)?.dot(&c.ref_dir) > 0.0;
            let f = model.faces.get_mut(wall).ok_or_else(missing)?;
            if turned {
                f.orientation = f.orientation.flipped();
            }
            c
        }
    };
    let whole = model.surfaces.add(Box::new(whole));
    model.faces.get_mut(wall).ok_or_else(missing)?.surface_id = whole;
    Ok(())
}
