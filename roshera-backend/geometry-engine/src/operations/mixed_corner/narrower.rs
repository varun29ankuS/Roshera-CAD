//! A round on an upright that comes to the crease two earlier, narrower rounds on the
//! rims of a flat face meet in.
//!
//! The crease goes straight on from the upright, but the ball of the upright is too
//! big for the rounds beside it and stops there. The ball of the two rounds has room
//! though: beside the upright's round it rolls from the one wall to the other, as it
//! would have done had the upright gone first. That is a quarter of a ring round the
//! axis of the upright's round, tangent to that, to the two rounds and to the flat
//! face. The crease and what the rounds had beyond the ring go.
//!
//! Positions are relative to the vertex, where the crease starts.

use super::close::{finish, numeric, wound, Work};
use super::joint::{leaving, Around};
use super::rims::{Corner, Rim, Strip, SQUARE};
use super::roll::JOIN;
use super::{Blend, Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::edge_classification::{
    classify_dihedral, find_adjacent_faces, DihedralClass,
};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::OperationResult;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Plane, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// Whether `edge` is a crease between two straight rounds that are both narrower than
/// `r`: no ball of that size rolls along it.
pub(in crate::operations) fn too_narrow(model: &BRepModel, edge: EdgeId, r: f64) -> bool {
    let faces = find_adjacent_faces(model, edge);
    let narrow = |&f: &FaceId| {
        let on = model.faces.get(f).map(|f| f.surface_id);
        let round = on.and_then(|s| straight_round(model.surfaces.get(s)?));
        round.is_some_and(|(_, _, own)| r > own + model.tolerance.distance())
    };
    faces.len() == 2 && faces.iter().all(narrow)
}

/// One of the two earlier rounds.
struct Earlier {
    face: FaceId,
    wall: FaceId,
    /// Its borders on the wall and on the flat face.
    low: EdgeId,
    high: EdgeId,
    /// Along it, away from the vertex, and from its wall in over the flat face.
    dir: Vector3,
    into: Vector3,
}

pub(crate) struct NarrowerEnd {
    vertex: VertexId,
    at: Point3,
    edge: EdgeId,
    /// From the vertex to the flat face, square to it.
    up: Vector3,
    level: FaceId,
    crease: EdgeId,
    /// The crease's end on the flat face.
    top: VertexId,
    convex: bool,
    rounds: [Earlier; 2],
    big: f64,
    small: f64,
    /// How far along each wall the upright's round begins.
    far: f64,
}

impl NarrowerEnd {
    /// The end at `vertex` of the round of radius `big` on `edge`; `None` where it is
    /// not of this sort.
    pub(super) fn of(
        model: &BRepModel,
        solid: SolidId,
        around: &Around,
        vertex: VertexId,
        edge: EdgeId,
        blend: Blend,
    ) -> Option<Result<Self, Unmade>> {
        let Blend::Round(big) = blend else {
            return None;
        };
        let near = model.tolerance.distance();
        let there = around.ending_at(model, vertex);
        if there.len() != 4 {
            return None;
        }
        let crease = there
            .iter()
            .copied()
            .find(|&e| e != edge && too_narrow(model, e, big))?;
        let walls = around.beside(edge)?;
        let faces = around.beside(crease)?;
        let low = |wall: FaceId, face: FaceId| {
            there.iter().copied().find(|&e| {
                let beside = around.beside(e);
                beside.is_some_and(|b| b.contains(&wall) && b.contains(&face))
            })
        };
        // Which round is beside which wall.
        let faces = match low(walls[0], faces[0]) {
            Some(_) => faces,
            None => [faces[1], faces[0]],
        };
        let lows = [low(walls[0], faces[0])?, low(walls[1], faces[1])?];

        let point = |v: VertexId| Some(Point3::from(model.vertices.get(v)?.position));
        let at = point(vertex)?;
        let c = model.edges.get(crease).filter(|c| !c.is_loop())?;
        let top = if c.start_vertex == vertex {
            c.end_vertex
        } else {
            c.start_vertex
        };
        let beyond = Around::read(model, solid, &|v| v == top);
        let highs = beyond.ending_at(model, top);
        if highs.len() != 3 {
            return None;
        }
        let high = |face: FaceId| {
            highs.iter().copied().find(|&e| {
                let beside = beyond.beside(e);
                e != crease && beside.is_some_and(|b| b.contains(&face))
            })
        };
        let highs = [high(faces[0])?, high(faces[1])?];
        let across = |i: usize| {
            beyond
                .beside(highs[i])?
                .into_iter()
                .find(|&f| f != faces[i])
        };
        let level = across(0).filter(|&l| across(1) == Some(l))?;

        let on = |f: FaceId| model.surfaces.get(model.faces.get(f)?.surface_id);
        let flat = |f: FaceId| on(f).is_some_and(|s| s.as_any().is::<Plane>());
        if !flat(level) || !walls.into_iter().all(flat) {
            return None;
        }
        let straight = |e: EdgeId| {
            let curve = model
                .edges
                .get(e)
                .and_then(|e| model.curves.get(e.curve_id));
            curve.is_some_and(|c| c.is_linear(model.tolerance))
        };
        if !lows
            .iter()
            .chain(&highs)
            .chain([&edge])
            .all(|&e| straight(e))
        {
            return None;
        }
        let bends = |e: EdgeId| classify_dihedral(model, e).ok().flatten();
        let convex = match bends(edge)? {
            DihedralClass::Convex => true,
            DihedralClass::Concave => false,
            _ => return None,
        };
        if bends(crease) != bends(edge) {
            return None;
        }
        let up = -leaving(model, edge, vertex)?;
        let normal = get_face_oriented_normal(model, level, &point(top)?).ok()?;
        let normal = if convex { normal } else { -normal };
        if (normal - up).magnitude() > SQUARE {
            return None;
        }

        // Both of one radius, on their wall there and flush with the flat face.
        let small = straight_round(on(faces[0])?)?.2;
        let dirs = [
            leaving(model, lows[0], vertex)?,
            leaving(model, lows[1], vertex)?,
        ];
        let mut rounds = Vec::with_capacity(2);
        for i in 0..2 {
            let (dir, other) = (dirs[i], dirs[1 - i]);
            let into = (other - dir * other.dot(&dir)).normalize().ok()?;
            let (foot, axis, own) = straight_round(on(faces[i])?)?;
            let to_axis = foot - at;
            let to_axis = to_axis - axis * to_axis.dot(&axis);
            let run = leaving(model, highs[i], top)?;
            if (own - small).abs() > near
                || dir.dot(&up).abs() > SQUARE
                || axis.cross(&dir).magnitude() > SQUARE
                || (run - dir).magnitude() > SQUARE
                || (to_axis - into * small).magnitude() > near
            {
                return None;
            }
            rounds.push(Earlier {
                face: faces[i],
                wall: walls[i],
                low: lows[i],
                high: highs[i],
                dir,
                into,
            });
        }
        let [a, b]: [Earlier; 2] = rounds.try_into().ok()?;
        // The tangent of half the angle between the walls.
        let half = a.dir.cross(&b.dir).magnitude() / (1.0 + a.dir.dot(&b.dir));
        let made = Self {
            vertex,
            at,
            edge,
            up,
            level,
            crease,
            top,
            convex,
            rounds: [a, b],
            big,
            small,
            far: big / half,
        };
        if (point(top)? - at - made.axis(small / half, small) - up * small).magnitude() > near {
            return None;
        }
        Some(made.fits(model, half).map(|()| made))
    }

    /// The place `far` along the first wall and `in_from` it.
    fn axis(&self, far: f64, in_from: f64) -> Vector3 {
        self.rounds[0].dir * far + self.rounds[0].into * in_from
    }

    /// Whether the earlier rounds go on past the upright's, with nothing in the way.
    fn fits(&self, model: &BRepModel, half: f64) -> Result<(), Unmade> {
        /// Places an edge that is in the way is looked at in.
        const PLACES: usize = 32;
        let near = model.tolerance.distance();
        let edges = |f: FaceId| {
            let loops = model.faces.get(f).map(|f| f.all_loops());
            let loops = loops.into_iter().flatten();
            loops
                .filter_map(|l| model.loops.get(l))
                .flat_map(|l| l.edges.iter().copied())
                .collect::<Vec<EdgeId>>()
        };
        for round in &self.rounds {
            // How far along it the nearest thing is that bounds it.
            let along = |e: EdgeId, t: f64| {
                let p = model.edges.get(e)?.evaluate(t, &model.curves).ok()?;
                Some((p - self.at).dot(&round.dir))
            };
            let mut room = f64::INFINITY;
            for e in edges(round.face) {
                if e == self.crease {
                    continue;
                }
                if e == round.low || e == round.high {
                    // Only where it ends.
                    let ends = [along(e, 0.0), along(e, 1.0)];
                    let far = ends.into_iter().flatten().fold(0.0, f64::max);
                    room = room.min(far);
                    continue;
                }
                for k in 0..=PLACES {
                    let on = along(e, k as f64 / PLACES as f64);
                    room = room.min(on.unwrap_or(0.0));
                }
            }
            if self.far > room - near {
                let most = (room - near).max(0.0) * half;
                return Err(Unmade::new(format!(
                    "the round of edge {} is wider there than two earlier ones, and the one on \
                     face {} goes on beside it for only {room:.4}: the largest size that fits is \
                     just under {:.4}",
                    self.edge,
                    round.face,
                    (most * 1e4).floor() / 1e4
                )));
            }
        }
        let [a, b] = &self.rounds;
        let lift = self.up * self.small;
        let outline: Vec<Point3> = [
            self.axis(self.small / half, self.small),
            a.dir * self.far + a.into * self.small,
            b.dir * self.far + b.into * self.small,
        ]
        .into_iter()
        .map(|p| p + lift + self.at)
        .collect();
        if hole_under(model, self.level, &[a.high, b.high], &outline) {
            return Err(Unmade::new(format!(
                "the round of edge {} would end over a hole in face {}",
                self.edge, self.level
            )));
        }
        Ok(())
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.vertex
    }

    pub(super) fn edge(&self) -> EdgeId {
        self.edge
    }

    /// Nothing: the upright's round ends where the upright does.
    pub(super) fn takes(&self, edge: EdgeId) -> Option<Take> {
        (edge == self.edge).then(Take::default)
    }

    /// Builds the end and returns its new face.
    pub(super) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<FaceId> {
        let [a, b] = &self.rounds;
        // The upright's own round, its first border on the first wall.
        let corner = Corner {
            vertex: self.vertex,
            at: self.at,
            level: a.wall,
            sharp: self.crease,
            down: -self.up,
            convex: self.convex,
            alike: true,
        };
        let rim = Rim {
            edge: self.edge,
            wall: b.wall,
            dir: -self.up,
            level: a.dir,
            bend: 0.0,
        };
        let strip = Strip::of(&corner, &rim, surgeries, blend_of)?;
        let middle = self.axis(self.far, self.big);
        let lift = self.up * self.small;
        let feet = [a, b].map(|r| r.dir * self.far);
        let rests = [a, b].map(|r| r.dir * self.far + r.into * self.small);
        let heads = rests.map(|p| p + lift);

        let mut w = Work::new(model, self.at, JOIN * self.small);
        for (i, (round, border)) in [(a, strip.level), (b, strip.wall)].into_iter().enumerate() {
            let (low, high) = (w.vertex(feet[i]), w.vertex(heads[i]));
            w.restart(border, strip.old[i], low, feet[i])?;
            w.restart(round.low, self.vertex, low, feet[i])?;
            w.restart(round.high, self.top, high, heads[i])?;
        }
        let foot = w.arc(middle, feet[0], feet[1])?;
        let head = w.arc(middle + lift, heads[0], heads[1])?;
        let sides = [
            w.arc(rests[0], feet[0], heads[0])?,
            w.arc(rests[1], feet[1], heads[1])?,
        ];

        // The ring, its seam on the side away from the corner.
        let toward = (-middle).normalize().map_err(numeric)?;
        let major = self.big - self.small;
        let mut ring = Torus::new(middle + self.at, self.up, major, self.small).map_err(numeric)?;
        ring.ref_dir = -toward;
        let out = (toward + self.up).normalize().map_err(numeric)?;
        let outward = if self.convex { out } else { -out };
        let round = [
            (foot, true),
            (sides[1], true),
            (head, false),
            (sides[0], false),
        ];
        // Seen from the ball's far side, from the first wall to the second and up.
        let left = (feet[1] - feet[0]).cross(&self.up).dot(&outward) > 0.0;
        let made = w.face(
            Box::new(ring),
            wound(round.to_vec(), left),
            middle + toward * major + out * self.small,
            outward,
        )?;

        w.close_strip(strip.face, strip.cap, vec![foot])?;
        for (round, side) in self.rounds.iter().zip(sides) {
            let (lp, at) = w.take_from(round.face, self.crease)?;
            w.bridge(lp, at, vec![side])?;
        }
        w.model.edges.remove(self.crease);
        let (lp, at) = w.between(self.level, a.high, b.high)?;
        w.bridge(lp, at, vec![head])?;

        let touched = [a.wall, b.wall, a.face, b.face, self.level, strip.face];
        let kept: Vec<VertexId> = feet.iter().chain(&heads).map(|&p| w.vertex(p)).collect();
        let old = strip.old.into_iter().chain([self.vertex, self.top]);
        let old = old.filter(|v| !kept.contains(v)).collect();
        finish(w.model, solid, &[made], touched, old)?;
        Ok(made)
    }
}
