//! A round corner that the ball is too big to follow.
//!
//! Two blended straights with an arc between them, on a wall rounded no wider
//! than the ball: the ball rolls along the one straight until it touches the
//! wall of the other too, and goes on along that. It never comes into the round
//! wall. What is left there is closed from the ball's resting place `c`: in every
//! plane through `c` square to the level face, a quarter ellipse about `c` from
//! the wall, as far down as the ball touches the walls beside, up to the one
//! point where the ball touches the level face. It leaves the wall and the level
//! face smoothly, and the two rounds beside it as well, each of which ends in the
//! first or the last of those ellipses.
//!
//! Between drafted walls the corner is a cone about the level face's normal. The
//! ball touches the walls at a slant then, and the curves of the family are the
//! conics from the cone, along its rulings, to the same one point: the first and
//! the last are still the ellipses the rounds beside end in.
//!
//! Where the wall is as round as the ball, the ball lies in it, and the piece is
//! the ball's own; then the wall may lean, and the edges beside it may be arcs on
//! round walls.
//!
//! A bevel as deep into the level face as the wall is round comes to a point there
//! too: the piece is a cone with its tip on the level face, between two flat ones.
//!
//! After springrep's `blend/prism/swallowed.rs` (see NOTICE), which rounds whole
//! loops of such corners.

use super::close::{broken, finish, numeric, wound, Work};
use super::joint::Around;
use super::pair::Blend;
use super::patch::{spline, surface, ArcBasis, Trig};
use super::rig::angle_tol;
use super::roll::JOIN;
use super::Unmade;
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::{rewire_edge_vertex, BlendEdgeSurgery};
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::OperationResult;
use crate::primitives::curve::{Arc, Curve, Line};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::{FaceId, FaceOrientation};
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;

/// A round corner turning further than this is no corner between two walls.
const FLATTEST: f64 = 0.1;

/// The edge on one side of the round corner.
struct Side {
    edge: EdgeId,
    vertex: VertexId,
    wall: FaceId,
    /// A straight one on a flat wall; an arc's round ends where the piece begins.
    straight: bool,
    /// Between its wall and the round one.
    border: EdgeId,
    /// Along the edge, away from the corner, and the wall's normal.
    dir: Vector3,
    normal: Vector3,
    /// Where its round leaves the wall, ending at the corner.
    foot: Vector3,
    /// How far along the edge its round stops on the level face, and how much
    /// further for a ball larger by one.
    back: f64,
    slope: f64,
}

/// The wall between the two beside the corner, a cylinder or a cone. Heights are
/// over the level face, positions relative to where its edge starts.
struct RoundWall {
    /// Its axis crosses the level face there, and moves by `axis` a unit of height.
    foot: Vector3,
    axis: Vector3,
    /// Whether the axis is square to the level face.
    square: bool,
    /// Its radius; a cone's on the level face, the height of its tip and the
    /// cosine of its half angle.
    radius: f64,
    tip: Option<(f64, f64)>,
}

impl RoundWall {
    fn of(wall: &dyn Surface, normal: Vector3, at: Point3) -> Option<Self> {
        let cone = wall.as_any().downcast_ref::<Cone>();
        let (on, axis, radius) = match cone {
            Some(c) => (c.apex, c.axis, 0.0),
            None => straight_round(wall)?,
        };
        let rise = axis.dot(&normal);
        if rise.abs() <= angle_tol() {
            return None;
        }
        let square = axis.cross(&normal).magnitude() <= angle_tol();
        let (own, axis) = (on - at, axis * (1.0 / rise));
        let high = own.dot(&normal);
        let mut out = Self {
            foot: own - axis * high,
            axis,
            square,
            radius,
            tip: None,
        };
        if let Some(c) = cone {
            // Only one that stands square meets the level face in a circle.
            if !square || high == 0.0 {
                return None;
            }
            out.radius = out.foot.magnitude();
            out.tip = Some((high, c.half_angle.cos()));
        }
        Some(out)
    }

    fn axis_at(&self, height: f64) -> Vector3 {
        self.foot + self.axis * height
    }

    /// The radius of the ball that lies in it with its middle `depth` under the
    /// level face.
    fn bend(&self, depth: f64) -> Option<f64> {
        let Some((tip, cos)) = self.tip else {
            return Some(self.radius);
        };
        let there = self.radius * (tip + depth) / tip;
        (there > 0.0).then_some(there * cos)
    }

    /// From `here` on the level face along the wall's own line to `height`.
    fn down(&self, here: Vector3, height: f64) -> Vector3 {
        match self.tip {
            Some((tip, _)) => here + (self.axis_at(tip) - here) * (height / tip),
            None => here + self.axis * height,
        }
    }
}

/// Positions are relative to `at`.
pub(super) struct WallCorner {
    edge: EdgeId,
    at: Point3,
    radius: f64,
    level: FaceId,
    round: FaceId,
    /// +1 where the ball lies in the solid.
    way: f64,
    normal: Vector3,
    sides: [Side; 2],
    /// The ball at rest, and where it touches the level face.
    centre: Vector3,
    top: Vector3,
    /// Middle of the arc the piece leaves the round wall along, on its axis, and
    /// of the edge.
    middle: Vector3,
    rim: Vector3,
    /// Where the edge ends; it starts at `at`.
    far: Vector3,
    piece: Piece,
}

/// What is left between the two blends beside the corner.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Piece {
    /// The conics from the round wall to where the ball touches the level face.
    Conics,
    /// The ball's own.
    Ball,
    /// The cone of a bevel as deep into the level face as the wall is round, and
    /// `down` it: its tip is on the level face.
    Bevel { deep: f64, down: f64 },
}

/// A round edge between two others that get the same, before any size is fitted.
struct Setting {
    at: Point3,
    far: Vector3,
    level: FaceId,
    round: FaceId,
    way: f64,
    normal: Vector3,
    wall: RoundWall,
    sides: [Side; 2],
}

impl Setting {
    /// Reads the corner at `edge`, one of `chosen`; `alike` tells whether another
    /// edge, beside the wall it is given with, gets the same as this one.
    fn read(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        alike: &dyn Fn(EdgeId, FaceId) -> bool,
    ) -> Option<Self> {
        let e = model.edges.get(edge).filter(|e| !e.is_loop())?;
        let ends = [e.start_vertex, e.end_vertex];
        let around = Around::read(model, solid, &|v| ends.contains(&v));
        let flat = |f: FaceId| {
            let s = model.surfaces.get(model.faces.get(f)?.surface_id)?;
            Some(s.as_any().is::<Plane>())
        };
        let (level, round) = match around.beside(edge)? {
            [a, b] if flat(a)? && !flat(b)? => (a, b),
            [b, a] if flat(a)? && !flat(b)? => (a, b),
            _ => return None,
        };
        let wall = model.surfaces.get(model.faces.get(round)?.surface_id)?;
        let place = |v: VertexId| Some(Point3::from(model.vertices.get(v)?.position));
        let at = place(ends[0])?;
        let far = place(ends[1])? - at;
        let class = classify_dihedral(model, edge).ok()??;
        let way = match class {
            DihedralClass::Convex => 1.0,
            DihedralClass::Concave => -1.0,
            _ => return None,
        };
        let normal = get_face_oriented_normal(model, level, &at).ok()?;
        let round_wall = RoundWall::of(wall, normal, at)?;

        let side = |vertex: VertexId, here: Vector3| -> Option<Side> {
            let there = around.ending_at(model, vertex);
            let [a, b] = there.iter().filter(|&&e| e != edge).collect::<Vec<_>>()[..] else {
                return None;
            };
            let (&line, &border) = if chosen.contains(a) { (a, b) } else { (b, a) };
            if !chosen.contains(&line)
                || chosen.contains(&border)
                || classify_dihedral(model, line).ok()?? != class
            {
                return None;
            }
            let curve = model.curves.get(model.edges.get(line)?.curve_id)?;
            let wall = match around.beside(line)? {
                [f, w] | [w, f] if f == level => w,
                _ => return None,
            };
            let beside = around.beside(border)?;
            if !beside.contains(&wall) || !beside.contains(&round) {
                return None;
            }
            if !alike(line, wall) {
                return None;
            }
            let straight = flat(wall)? && curve.is_linear(model.tolerance);
            if !straight {
                // One round wall runs on into the other, square to the level face.
                let s = model.surfaces.get(model.faces.get(wall)?.surface_id)?;
                let (_, along, _) = straight_round(s)?;
                if along.cross(&normal).magnitude() > angle_tol() {
                    return None;
                }
            }
            Some(Side {
                edge: line,
                vertex,
                wall,
                straight,
                border,
                dir: super::joint::leaving(model, line, vertex)?,
                normal: get_face_oriented_normal(model, wall, &(at + here)).ok()?,
                foot: Vector3::ZERO,
                back: 0.0,
                slope: 0.0,
            })
        };
        let sides = [side(ends[0], Vector3::ZERO)?, side(ends[1], far)?];
        Some(Self {
            at,
            far,
            level,
            round,
            way,
            normal,
            wall: round_wall,
            sides,
        })
    }
}

impl WallCorner {
    /// The plan for `edge`, one of `chosen`, all with the round `radius_of` gives;
    /// `None` where it is no such corner.
    pub(super) fn of(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        radius_of: &dyn Fn(EdgeId) -> Option<f64>,
    ) -> Option<Result<Self, Unmade>> {
        let tol = model.tolerance.distance();
        let radius = radius_of(edge)?;
        let same = |a: f64| (a - radius).abs() <= super::roll::SAME * radius;
        let alike = |e: EdgeId, _: FaceId| radius_of(e).is_some_and(same);
        let Setting {
            at,
            far,
            level,
            round,
            way,
            normal,
            wall: round_wall,
            mut sides,
        } = Setting::read(model, solid, chosen, edge, &alike)?;
        // How round the wall is to a ball lying in it at its size's depth.
        let bend = round_wall.bend(way * radius)?;
        let inward =
            |s: &Side, here: Vector3| (round_wall.axis_at(0.0) - here).dot(&s.normal) * way < 0.0;
        if radius < bend - tol || !inward(&sides[0], Vector3::ZERO) || !inward(&sides[1], far) {
            return None;
        }

        // The round wall's axis where the ball's centre comes under the level face.
        let resting = round_wall.axis_at(-way * radius);
        let ball = (bend - radius).abs() <= tol;
        let (centre, faster) = if ball {
            (resting, Vector3::ZERO)
        } else {
            if !round_wall.square || sides.iter().any(|s| !s.straight) {
                return None;
            }
            // The ball touches the level face and both walls: `n x = d` thrice.
            let [a, b, c] = [normal, sides[0].normal, sides[1].normal];
            let det = a.dot(&b.cross(&c));
            if det.abs() <= angle_tol() {
                return None;
            }
            let solve = |d: [f64; 3]| {
                (b.cross(&c) * d[0] + c.cross(&a) * d[1] + a.cross(&b) * d[2]) * (1.0 / det)
            };
            let past = c.dot(&far);
            (
                solve([-way * radius, -way * radius, past - way * radius]),
                solve([-way; 3]),
            )
        };
        let top = centre + normal * (way * radius);
        for (side, here) in sides.iter_mut().zip([Vector3::ZERO, far]) {
            // Down the edge between the walls, as far as the ball touches them.
            let touch = (centre + side.normal * (way * radius)).dot(&normal);
            let under = round_wall.down(here, touch);
            side.foot = under;
            if ball {
                // The wall touches the ball where the edge's own round leaves it.
                side.foot = centre + side.normal * (way * radius);
                let off = if side.straight {
                    (side.foot - here).dot(&side.normal)
                } else {
                    (side.foot - under).magnitude()
                };
                if off.abs() > tol {
                    return None;
                }
            }
            side.back = (top - here).dot(&side.dir).max(0.0);
            side.slope = if ball {
                side.back / radius
            } else {
                faster.dot(&side.dir).max(0.0)
            };
        }
        let low = [0, 1].map(|k| sides[k].foot.dot(&normal));
        if round_wall.square && (low[0] - low[1]).abs() > tol {
            return None;
        }
        let middle = if round_wall.square {
            round_wall.axis_at(0.5 * (low[0] + low[1]))
        } else {
            resting
        };
        let plan = Self {
            edge,
            at,
            radius,
            level,
            round,
            way,
            normal,
            sides,
            centre,
            top,
            middle,
            rim: round_wall.axis_at(0.0),
            far,
            piece: if ball { Piece::Ball } else { Piece::Conics },
        };
        plan.sharp_enough(model)
    }

    /// The plan for `edge`, one of `chosen`, all with the bevel `blend` gives, where
    /// that comes to the middle of the round corner on the level face.
    pub(super) fn of_bevel(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        blend: &dyn Fn(EdgeId) -> Option<Blend>,
    ) -> Option<Result<Self, Unmade>> {
        let tol = model.tolerance.distance();
        let own = blend(edge)?;
        // Which of its two faces a bevel names first says nothing of its size.
        let sizes = |b: Blend, wall: FaceId| Some([b.beside(wall)?, b.on(wall)?]);
        let ours = std::cell::Cell::new(None);
        let alike = |e: EdgeId, wall: FaceId| {
            let Some([deep, down]) = blend(e).and_then(|b| sizes(b, wall)) else {
                return false;
            };
            let [d, h] = ours.get().unwrap_or([deep, down]);
            ours.set(Some([d, h]));
            let same = |a: f64, b: f64| (a - b).abs() <= super::roll::SAME * a.max(b);
            same(deep, d) && same(down, h)
        };
        let set = Setting::read(model, solid, chosen, edge, &alike)?;
        let [deep, down] = sizes(own, set.round)?;
        if !alike(edge, set.round) {
            return None;
        }
        let (way, normal) = (set.way, set.normal);
        let upright = set.wall.square && set.wall.tip.is_none();
        let top = set.wall.axis_at(0.0);
        let mut sides = set.sides;
        for (side, here) in sides.iter_mut().zip([Vector3::ZERO, set.far]) {
            if !upright || (here - side.normal * (way * deep) - top).magnitude() > tol {
                return None;
            }
            // Its bevel stops at the corner, on the wall as on the level face.
            side.straight = false;
            side.foot = here - normal * (way * down);
        }
        let plan = Self {
            edge,
            at: set.at,
            radius: down,
            level: set.level,
            round: set.round,
            way,
            normal,
            sides,
            centre: top,
            top,
            middle: set.wall.axis_at(-way * down),
            rim: top,
            far: set.far,
            piece: Piece::Bevel { deep, down },
        };
        plan.sharp_enough(model)
    }

    /// The plan where the corner turns enough for one, checked.
    fn sharp_enough(self, model: &BRepModel) -> Option<Result<Self, Unmade>> {
        let [a, b] = [0, 1].map(|k| self.sides[k].foot - self.middle);
        if a.dot(&b) + a.magnitude() * b.magnitude()
            <= 2.0 * FLATTEST * FLATTEST * a.magnitude() * b.magnitude()
        {
            return None;
        }
        Some(self.checked(model))
    }

    /// Refuses where something is in the way of the piece.
    fn checked(self, model: &BRepModel) -> Result<Self, Unmade> {
        let far = self.far;
        const LOOKS: usize = 16;
        let own = [self.sides[0].edge, self.edge, self.sides[1].edge];
        let along = |e: EdgeId| {
            let e = model.edges.get(e);
            (0..=LOOKS)
                .filter_map(move |i| e?.evaluate(i as f64 / LOOKS as f64, &model.curves).ok())
        };
        let mut outline = vec![self.at + far, self.at + self.top, self.at];
        outline.extend(along(self.edge).filter(|p| {
            let p = *p - self.at;
            p.magnitude() > 0.0 && (p - far).magnitude() > 0.0
        }));
        if hole_under(model, self.level, &own, &outline) {
            return Err(Unmade::new(format!(
                "the round corner would run over a hole in face {}",
                self.level
            )));
        }
        // On the round wall, everything but the sides has to stay clear.
        let borders = self.sides.each_ref().map(|s| s.border);
        let loops = model.faces.get(self.round).map(|f| f.all_loops());
        let edges = loops
            .into_iter()
            .flatten()
            .filter_map(|l| model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied());
        let up = {
            let level = self.sides[0].foot - self.middle;
            let across = self.sides[1].foot - self.middle;
            let up = level.cross(&across);
            up * (up.dot(&self.normal).signum() * self.way / up.magnitude())
        };
        let clear = edges
            .filter(|e| *e != self.edge && !borders.contains(e))
            .flat_map(along)
            .map(|p| (self.middle - (p - self.at)).dot(&up))
            .fold(f64::INFINITY, f64::min);
        if clear <= model.tolerance.distance() {
            return Err(Unmade::new(format!(
                "a blend of {} takes more than there is of the round wall, face {}: the largest \
                 that fits is just under {:.4}",
                self.radius,
                self.round,
                (self.radius + clear).max(0.0)
            )));
        }
        Ok(self)
    }

    pub(super) fn edge(&self) -> EdgeId {
        self.edge
    }

    pub(super) fn vertices(&self) -> [VertexId; 2] {
        self.sides.each_ref().map(|s| s.vertex)
    }

    pub(super) fn lines(&self) -> [EdgeId; 2] {
        self.sides.each_ref().map(|s| s.edge)
    }

    /// How much of `edge` the corner at `vertex` takes, the size asked for, and
    /// how much more a larger one would take.
    pub(super) fn takes(&self, vertex: VertexId, edge: EdgeId) -> Option<super::Take> {
        let s = self
            .sides
            .iter()
            .find(|s| s.vertex == vertex && s.edge == edge)?;
        Some(super::Take {
            need: s.back,
            size: self.radius,
            slope: s.slope,
        })
    }

    /// Joins the two rounds beside the corner and returns the piece between them.
    pub(super) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<FaceId> {
        let strips = [
            self.strip(0, surgeries, blend_of)?,
            self.strip(1, surgeries, blend_of)?,
        ];
        for (side, strip) in self.sides.iter().zip(&strips) {
            if side.straight {
                self.put_on_whole(model, side, strip.face)?;
            }
        }
        let mut w = Work::new(model, self.at, JOIN * self.radius);
        let top = w.vertex(self.top);
        for (side, strip) in self.sides.iter().zip(&strips) {
            let foot = w.vertex(side.foot);
            if side.straight {
                w.restart(strip.level, strip.old[0], top, self.top)?;
                w.restart(strip.wall, strip.old[1], foot, side.foot)?;
            } else {
                w.end_at(strip.level, strip.old[0], top)?;
                w.end_at(strip.wall, strip.old[1], foot)?;
            }
            let border = w.model.edges.get(side.border);
            let ends_here = border.is_some_and(|e| e.end_vertex == side.vertex);
            rewire_edge_vertex(w.model, side.border, side.vertex, foot, ends_here, true)?;
        }

        let [from, to] = [self.sides[0].foot, self.sides[1].foot];
        let low = w.edge(Box::new(self.low()?), from, to);
        let mut ends = [0; 2];
        for (end, side) in ends.iter_mut().zip(&self.sides) {
            *end = w.edge(self.end(side)?, side.foot, self.top);
        }
        let (lp, at) = w.take_from(self.level, self.edge)?;
        w.bridge(lp, at, Vec::new())?;
        let (lp, at) = w.take_from(self.round, self.edge)?;
        w.bridge(lp, at, vec![low])?;
        for (strip, end) in strips.iter().zip(ends) {
            w.close_strip(strip.face, strip.cap, vec![end])?;
        }
        w.model.edges.remove(self.edge);

        let (piece, inside, outward) = self.piece()?;
        let turn = (to - from).cross(&(self.top - to));
        let boundary = vec![(low, true), (ends[1], true), (ends[0], false)];
        let boundary = wound(boundary, turn.dot(&outward) > 0.0);
        let face = w.face(piece, boundary, inside, outward)?;

        let mut touched = vec![self.level, self.round];
        touched.extend(self.sides.iter().map(|s| s.wall));
        touched.extend(strips.iter().map(|s| s.face));
        let old = strips.iter().flat_map(|s| s.old).chain(self.vertices());
        finish(model, solid, &[face], touched, old.collect())?;
        Ok(face)
    }

    /// The arc the piece leaves the round wall along.
    fn low(&self) -> OperationResult<Arc> {
        self.arc(self.middle, self.sides[0].foot, self.sides[1].foot)
    }

    fn arc(&self, middle: Vector3, from: Vector3, to: Vector3) -> OperationResult<Arc> {
        let (a, b) = (from - middle, to - middle);
        let turn = a.cross(&b);
        Arc::with_x_axis(
            middle + self.at,
            turn,
            a,
            0.5 * (a.magnitude() + b.magnitude()),
            0.0,
            turn.magnitude().atan2(a.dot(&b)),
        )
        .map_err(numeric)
    }

    /// The section it shares with the round beside it, from the wall to the top.
    fn end(&self, side: &Side) -> OperationResult<Box<dyn Curve>> {
        match self.piece {
            Piece::Ball => return Ok(Box::new(self.arc(self.centre, side.foot, self.top)?)),
            Piece::Bevel { .. } => {
                return Ok(Box::new(Line::new(self.at + side.foot, self.at + self.top)));
            }
            Piece::Conics => {}
        }
        // The edge's own end is where the wall's line down from it and the level
        // face meet: seen along the edge the conic is the ball's section.
        let here = if side.vertex == self.sides[0].vertex {
            Vector3::ZERO
        } else {
            self.far
        };
        let upright = (side.foot - here).cross(&self.normal).magnitude() <= JOIN * self.radius;
        let part = if upright {
            let quarter = Trig {
                mid: self.centre,
                x: side.foot - self.centre,
                y: self.top - self.centre,
            };
            let turn = ArcBasis::new(0.0, FRAC_PI_2);
            quarter.curve(&turn, 0.0, FRAC_PI_2, self.at)
        } else {
            let points = [side.foot, here, self.top].map(|p| self.at + p);
            let weights = vec![1.0, (0.5 * self.turned()).cos(), 1.0];
            spline(2, points.to_vec(), weights)
        };
        part.map_err(|why| broken(why.0))
    }

    /// The turn of the ball's section from a wall beside the corner to the level
    /// face: a quarter where they are square.
    fn turned(&self) -> f64 {
        let wall = self.sides[0].normal;
        let across = wall.cross(&self.normal).magnitude();
        across.atan2(wall.dot(&self.normal))
    }

    /// The piece's surface, a place on it, and the way out of the solid there.
    fn piece(&self) -> OperationResult<(Box<dyn Surface>, Vector3, Vector3)> {
        let feet = self.sides.each_ref().map(|s| s.foot);
        let c = self.centre;
        if let Piece::Bevel { deep, down } = self.piece {
            let out = (feet[0] + feet[1] - self.middle * 2.0)
                .normalize()
                .map_err(numeric)?;
            let cone = Cone::new(
                self.top + self.at,
                -self.normal * self.way,
                deep.atan2(down),
            )
            .map_err(numeric)?;
            let on = (self.middle + out * deep + self.top) * 0.5;
            let outward = self.normal * deep + out * (down * self.way);
            let outward = outward.normalize().map_err(numeric)?;
            return Ok((Box::new(cone), on, outward));
        }
        if self.piece == Piece::Ball {
            let mid = ((feet[0] - c) + (feet[1] - c) + (self.top - c))
                .normalize()
                .map_err(numeric)?;
            let ball =
                Sphere::with_orientation(c + self.at, self.radius, -mid, mid.perpendicular())
                    .map_err(numeric)?;
            return Ok((Box::new(ball), c + mid * self.radius, mid * self.way));
        }
        let [a, b] = feet.map(|p| p - self.middle);
        let half = 0.5 * a.cross(&b).magnitude().atan2(a.dot(&b));
        let out = (a + b).normalize().map_err(numeric)?;
        // The arc about `middle` from the one of `ends` to the other: its three
        // points, and its middle one.
        let arc = |ends: [Vector3; 2], middle: Vector3| {
            let bend = 0.5 * ((ends[0] - middle).magnitude() + (ends[1] - middle).magnitude());
            let row = [ends[0], middle + out * (bend / half.cos()), ends[1]];
            (row, middle + out * bend)
        };
        let (foot_row, foot) = arc(feet, self.middle);
        let (rim_row, rim) = arc([Vector3::ZERO, self.far], self.rim);
        let along = [1.0, half.cos(), 1.0];
        let across = (0.5 * self.turned()).cos();
        let column = |points: [Vector3; 3], across: f64| {
            let weights = along.map(|w| w * across);
            let points = [0, 1, 2].map(|i| points[i] * weights[i]);
            (points.to_vec(), weights.to_vec())
        };
        // Every curve leaves the wall along its ruling and comes to the top level.
        let columns = [
            column(foot_row, 1.0),
            column(rim_row, across),
            column([self.top; 3], 1.0),
        ];
        let patch = surface(&columns, self.at).map_err(|why| broken(why.0))?;

        // Half way round and half way up.
        let on = (foot + rim * (2.0 * across) + self.top) * (0.5 / (1.0 + across));
        let round = a.cross(&b).cross(&out);
        let square = round
            .cross(&(self.top - foot))
            .normalize()
            .map_err(numeric)?;
        let outward = square * (square.dot(&(on - c)).signum() * self.way);
        Ok((Box::new(patch), on, outward))
    }

    /// Puts the round beside the corner on its whole cylinder: it may run on past
    /// the corner, further than the surface it was made with.
    fn put_on_whole(
        &self,
        model: &mut BRepModel,
        side: &Side,
        face: FaceId,
    ) -> OperationResult<()> {
        let mut c = Cylinder::new(self.centre + self.at, side.dir, self.radius).map_err(numeric)?;
        // Its seam opposite the strip.
        c.ref_dir = -(self.normal + side.normal).normalize().map_err(numeric)? * self.way;
        let id = model.surfaces.add(Box::new(c));
        let f = model
            .faces
            .get_mut(face)
            .ok_or_else(|| broken("a blend face is missing"))?;
        f.surface_id = id;
        f.orientation = if self.way > 0.0 {
            FaceOrientation::Forward
        } else {
            FaceOrientation::Backward
        };
        Ok(())
    }

    fn strip(
        &self,
        k: usize,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Strip> {
        let side = &self.sides[k];
        let missing = || broken(format!("edge {} has no blend to join", side.edge));
        let s = surgeries
            .iter()
            .find(|s| s.original_edge == side.edge)
            .ok_or_else(missing)?;
        let (cap, on1, on2) = if s.original_v0 == side.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let (level, wall, old) = if s.face1 == self.level {
            (s.trim1_edge, s.trim2_edge, [on1, on2])
        } else {
            (s.trim2_edge, s.trim1_edge, [on2, on1])
        };
        Ok(Strip {
            face: *blend_of.get(&side.edge).ok_or_else(missing)?,
            level,
            wall,
            cap,
            old,
        })
    }
}

/// The round beside the corner, as the ordinary blend left it.
struct Strip {
    face: FaceId,
    level: EdgeId,
    wall: EdgeId,
    cap: EdgeId,
    /// Vertices the level and the wall edge ended on.
    old: [VertexId; 2],
}
