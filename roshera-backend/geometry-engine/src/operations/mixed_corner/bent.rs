//! Two rims on one flat face that meet at a sharp upright, on walls that stand
//! square to it, one of them round, or both all but in line.
//!
//! Each round runs on past the vertex and is cut by the other, as in [`super::pair`],
//! where both walls are flat and the angle is plain. Here the two sections are the
//! same quarter circle, so the rounds cross over the points of the level face that
//! are as far in from the one rim as from the other: on the upright where that is
//! nothing, at the top where it is the radius.
//!
//! With `n1`, `n2` the directions into the level face, `k1`, `k2` the rims'
//! curvatures toward it and `q` a point from the vertex, `y` in from both:
//! `q.n - k |q|^2 / 2 = y - k y^2 / 2` for each. Along the bisector and across it
//! that leaves one quadratic, written in what does not vanish with the angle, so
//! that a bend of a millionth is as exact as one of ninety degrees.

use super::close::{broken, finish, Work};
use super::joint::Around;
use super::pair::Blend;
use super::rig::angle_tol;
use super::rims::{section_through, Corner, Rim, Strip};
use super::roll::{JOIN, SAME};
use super::{Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::OperationResult;
use crate::primitives::curve::Curve;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// Rims that come back on each other sharper than this, by the cosine of half the
/// turn, leave a needle and no corner.
const NEEDLE: f64 = 0.1;

pub(crate) struct BentPair {
    corner: Corner,
    radius: f64,
    rims: [Rim; 2],
    /// Where the rounds cross on the level face.
    top: Vector3,
}

/// The point as far `y` in from both rims.
struct Between {
    /// Along the bisector and across it.
    mid: Vector3,
    side: Vector3,
    /// Sine and cosine of half the turn, the mean curvature and the difference.
    s: f64,
    c: f64,
    mean: f64,
    gap: f64,
}

impl Between {
    fn of(rims: &[Rim; 2], down: Vector3) -> Option<Self> {
        let [one, two] = rims;
        let mid = (one.level + two.level).normalize().ok()?;
        let apart = two.level - one.level;
        let side = down.cross(&mid);
        let side = if side.dot(&apart) < 0.0 { -side } else { side };
        Some(Self {
            mid,
            side,
            s: 0.5 * apart.magnitude(),
            c: 0.5 * (one.level + two.level).magnitude(),
            mean: 0.5 * (one.bend + two.bend),
            gap: two.bend - one.bend,
        })
    }

    fn at(&self, y: f64) -> Option<Vector3> {
        let (s2, gap) = (self.s * self.s, 0.25 * self.gap);
        // Along the bisector it is `y + s^2 (a0 + a1 d)`, across it `s gap d`, where
        // `|q|^2 = y^2 + s^2 d`.
        let a0 = y / ((1.0 + self.c) * self.c);
        let a1 = self.mean / (2.0 * self.c);
        let two = s2 * a1 * a1 + gap * gap;
        let one = a1 * (2.0 * y + s2 * a0) + s2 * a0 * a1 - 1.0;
        let none = a0 * (2.0 * y + s2 * a0);
        let root = one * one - 4.0 * two * none;
        if one >= 0.0 || root < 0.0 {
            return None;
        }
        let d = 2.0 * none / (root.sqrt() - one);
        Some(self.mid * (y + s2 * (a0 + a1 * d)) + self.side * (self.s * gap * d))
    }
}

impl BentPair {
    /// The corner of the two `edges` that end at `vertex`; `None` where it is not
    /// of this sort, or where the two run on into one another.
    pub(super) fn of(
        model: &BRepModel,
        around: &Around,
        vertex: VertexId,
        edges: [EdgeId; 2],
        blend: &dyn Fn(EdgeId, VertexId) -> Option<Blend>,
    ) -> Option<Result<Self, Unmade>> {
        let (Blend::Round(radius), Blend::Round(other)) =
            (blend(edges[0], vertex)?, blend(edges[1], vertex)?)
        else {
            return None;
        };
        if (radius - other).abs() > SAME * radius.max(other) {
            return None;
        }
        let (corner, rims) = Corner::of(model, around, vertex, edges)?;
        if !corner.alike {
            return None;
        }
        let flat = rims.iter().all(|r| r.bend == 0.0);
        let turn = rims[0].dir.cross(&rims[1].dir).magnitude();
        let on = rims[0].dir.dot(&rims[1].dir) < 0.0;
        // Flat walls at a plain angle are a pair's; and where the ends of the two
        // rounds are not a tolerance apart they are one.
        if (flat && turn > angle_tol()) || (on && radius * turn <= 0.5 * model.tolerance.distance())
        {
            return None;
        }
        // A wall as round as the ball: it lies in it, and nothing is cut.
        let near = model.tolerance.distance();
        if rims
            .iter()
            .any(|r| r.bend > 0.0 && 1.0 / r.bend - radius <= near)
        {
            return None;
        }
        let between = Between::of(&rims, corner.down).filter(|b| b.c > NEEDLE)?;
        let made = between.at(radius).map(|top| Self {
            corner,
            radius,
            rims,
            top,
        });
        let made = made.ok_or_else(|| Unmade::new("the two rounds there never come apart"));
        Some(made.and_then(|b| match b.hole(model) {
            Some(face) => Err(Unmade::new(format!(
                "the corner would run over a hole in face {face}"
            ))),
            None => Ok(b),
        }))
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.corner.vertex
    }

    pub(super) fn edges(&self) -> [EdgeId; 3] {
        [self.rims[0].edge, self.rims[1].edge, self.corner.sharp]
    }

    pub(super) fn takes(&self, edge: EdgeId) -> Option<Take> {
        let need = if edge == self.corner.sharp {
            self.radius
        } else {
            let rim = self.rims.iter().find(|r| r.edge == edge)?;
            rim.along(self.top)
        };
        Some(Take {
            need,
            size: self.radius,
            slope: need / self.radius,
        })
    }

    fn hole(&self, model: &BRepModel) -> Option<FaceId> {
        let [one, two] = [0, 1].map(|i| self.rims[i].border(self.radius, self.top));
        let outline: Vec<Point3> = std::iter::once(Vector3::ZERO)
            .chain(one.into_iter().rev())
            .chain(two)
            .map(|p| p + self.corner.at)
            .collect();
        let own = [self.rims[0].edge, self.rims[1].edge];
        hole_under(model, self.corner.level, &own, &outline).then_some(self.corner.level)
    }

    /// The curve the rounds cross in, from the upright to the level face.
    fn crossing(&self) -> OperationResult<Box<dyn Curve>> {
        let lost = || broken("two rounds part before they reach the level face");
        let between = Between::of(&self.rims, self.corner.down).ok_or_else(lost)?;
        section_through(&self.corner, self.radius, &|y| {
            y.iter().map(|&y| between.at(y).ok_or_else(lost)).collect()
        })
    }

    /// Joins the two rounds.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<()> {
        let (r, foot) = (self.radius, self.corner.down * self.radius);
        let crossing = self.crossing()?;
        let mut w = Work::new(model, self.corner.at, JOIN * r);
        let (low, top) = (w.vertex(foot), w.vertex(self.top));
        let mut strips = Vec::with_capacity(2);
        for rim in &self.rims {
            let strip = Strip::of(&self.corner, rim, surgeries, blend_of)?;
            w.end_at(strip.wall, strip.old[1], low)?;
            rim.restart(&mut w, strip.level, strip.old[0], top, self.top)?;
            rim.put_on_whole(w.model, &self.corner, &strip, r)?;
            strips.push(strip);
        }
        w.restart(self.corner.sharp, self.corner.vertex, low, foot)?;
        let shared = w.edge(crossing, foot, self.top);
        for strip in &strips {
            w.close_strip(strip.face, strip.cap, vec![shared])?;
        }
        let touched = strips.iter().map(|s| s.face);
        let touched = touched.chain([self.corner.level, self.rims[0].wall, self.rims[1].wall]);
        let old = strips
            .iter()
            .flat_map(|s| s.old)
            .chain([self.corner.vertex]);
        let old = old.filter(|v| ![low, top].contains(v)).collect();
        finish(w.model, solid, &[], touched, old)
    }
}
