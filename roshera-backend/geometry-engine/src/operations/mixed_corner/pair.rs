//! Two blended edges at a vertex whose third edge stays sharp.
//!
//! Each blend runs on past the vertex and is cut by the other: two bevels meet
//! in a line, two rounds in the curve their cylinders cross in. One radius makes
//! that curve an ellipse; two radii a quartic, which is rational here because
//! both cylinders touch the level face. The blend that goes further down the
//! sharp edge ends on the other wall, below the other blend. The same holds
//! whichever way the sharp edge bends: where it bends back, the two run on over
//! the level face and leave a square notch in it.
//!
//! Positions are relative to the vertex. The level face is the one between the
//! two blended edges; the walls are the two beside the sharp edge.

use super::close::{broken, finish, numeric, Work};
use super::patch::{spline, ArcBasis, Trig};
use super::rig::{angle_tol, Ring};
use super::roll::{JOIN, SAME};
use super::Unmade;
use crate::math::{Point3, Vector3};
use crate::operations::blend_graph::BlendVertexKind;
use crate::operations::diagnostics::{BlendFailure, VertexBlendUnsupportedReason};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::{OperationError, OperationResult};
use crate::primitives::curve::{Curve, Line};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::{FaceId, FaceOrientation};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cylinder, Plane, Surface};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::sketch2d::profile_contacts::binomial;
use std::collections::HashMap;

/// What one edge gets.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Blend {
    Round(f64),
    /// A flat cut: how far in it starts on `first`, and on the other face.
    Bevel {
        first: FaceId,
        on_first: f64,
        on_other: f64,
    },
}

/// One of the two blends, seen in the section square to its edge.
#[derive(Clone, Copy)]
struct Arm {
    edge: EdgeId,
    wall: FaceId,
    /// Along the edge, away from the vertex.
    dir: Vector3,
    /// Square to the edge, into the level face and into the wall.
    level: Vector3,
    down: Vector3,
    /// Setbacks on them.
    c: f64,
    s: f64,
    /// The radius of a round.
    radius: Option<f64>,
}

/// How the two blends are cut against each other, from `top` on the level face.
struct Join {
    top: Vector3,
    /// Where the shared curve ends: on the sharp edge, or on the wall of the
    /// blend that is used up first.
    low: Vector3,
    /// End of the sharp edge.
    foot: Vector3,
    shared: Box<dyn Curve>,
    /// The arm that goes further down, and its curve from `low` to `foot`.
    rest: Option<(usize, Box<dyn Curve>)>,
}

pub(crate) struct PairPlan {
    pub(super) vertex: VertexId,
    at: Point3,
    level: FaceId,
    sharp: EdgeId,
    /// Along the sharp edge, away from the vertex.
    along: Vector3,
    /// From the level face to the side the blends lie on.
    depth: Vector3,
    convex: bool,
    arms: [Arm; 2],
    join: Join,
}

impl PairPlan {
    /// The plan where exactly two of a vertex's three edges, bending one way and
    /// not running on into each other, are blended; `None` elsewhere.
    pub(super) fn of(
        ring: &Ring,
        blend: &dyn Fn(EdgeId) -> Option<Blend>,
        chosen: &dyn Fn(EdgeId) -> bool,
    ) -> Option<Result<Self, Unmade>> {
        if ring.len() != 3 || ring.edges.iter().filter(|&&e| chosen(e)).count() != 2 {
            return None;
        }
        let k = ring.edges.iter().position(|&e| !chosen(e))?;
        let (a, b) = ((k + 1) % 3, (k + 2) % 3);
        if ring.convex[a] != ring.convex[b]
            || ring.dir[a].cross(&ring.dir[b]).magnitude() <= angle_tol()
        {
            return None;
        }
        let (Some(one), Some(two)) = (blend(ring.edges[a]), blend(ring.edges[b])) else {
            return Some(Err(Unmade::new(
                "a size that changes along its edge cannot be carried round such a corner",
            )));
        };
        // Face `i` lies between edge `i` and edge `i + 1`, counter-clockwise.
        let arm = |i: usize, wall: usize, level: Vector3, down: Vector3, blend: Blend| {
            let (c, s, radius) = match blend {
                Blend::Round(r) => {
                    let c = r / half_tan(level, down);
                    (c, c, Some(r))
                }
                Blend::Bevel {
                    first,
                    on_first,
                    on_other,
                } if first == ring.faces[wall] => (on_other, on_first, None),
                Blend::Bevel {
                    on_first, on_other, ..
                } => (on_first, on_other, None),
            };
            Arm {
                edge: ring.edges[i],
                wall: ring.faces[wall],
                dir: ring.dir[i],
                level,
                down,
                c,
                s,
                radius,
            }
        };
        let (n, d) = (&ring.normal, &ring.dir);
        let arms = [
            arm(a, k, n[a].cross(&d[a]), -n[k].cross(&d[a]), one),
            arm(b, b, -n[a].cross(&d[b]), n[b].cross(&d[b]), two),
        ];
        let convex = ring.convex[a];
        let depth = if convex { -n[a] } else { n[a] };
        let join = mitred(&arms, d[k], depth);
        Some(join.map(|join| Self {
            vertex: ring.vertex,
            at: ring.at,
            level: ring.faces[a],
            sharp: ring.edges[k],
            along: d[k],
            depth,
            convex,
            arms,
            join,
        }))
    }
}

/// Tangent of half the angle between two unit directions.
fn half_tan(a: Vector3, b: Vector3) -> f64 {
    a.cross(&b).magnitude() / (1.0 + a.dot(&b))
}

/// The end of each arm's wall setback on the sharp edge, as a distance along it.
fn feet(arms: &[Arm; 2], along: Vector3) -> Result<[f64; 2], Unmade> {
    let mut out = [0.0; 2];
    for (foot, arm) in out.iter_mut().zip(arms) {
        let fall = along.dot(&arm.down);
        if fall <= angle_tol() {
            return Err(Unmade::new(format!(
                "the blend of edge {} never comes to the end of its wall",
                arm.edge
            )));
        }
        *foot = arm.s / fall;
    }
    Ok(out)
}

fn mitred(arms: &[Arm; 2], along: Vector3, depth: Vector3) -> Result<Join, Unmade> {
    let feet = feet(arms, along)?;
    // A point of the level face from its distances in from the two edges.
    let across = [
        arms[1].dir * (1.0 / arms[1].dir.dot(&arms[0].level)),
        arms[0].dir * (1.0 / arms[0].dir.dot(&arms[1].level)),
    ];
    let top = across[0] * arms[0].c + across[1] * arms[1].c;
    let size = arms[0].c.max(arms[1].c);
    let long = usize::from(feet[1] > feet[0]);
    let foot = along * feet[long];
    let even = (feet[0] - feet[1]).abs() <= JOIN * size;
    let (long, short) = (arms[long], arms[1 - long]);
    // The wall the long arm ends on, and its line there.
    let wall = short.down.cross(&short.dir);
    let join = |low: Vector3, shared, rest: Option<Box<dyn Curve>>| Join {
        top,
        low,
        foot,
        shared,
        rest: rest.map(|curve| (usize::from(feet[1] > feet[0]), curve)),
    };

    let (Some(r1), Some(r2)) = (arms[0].radius, arms[1].radius) else {
        let line = |a: Vector3, b: Vector3| Box::new(Line::new(a, b)) as Box<dyn Curve>;
        if even {
            return Ok(join(foot, line(top, foot), None));
        }
        // Where the long bevel's plane crosses the short one's line on its wall.
        let square = long.dir.cross(&(long.down * long.s - long.level * long.c));
        let climb = short.dir.dot(&square);
        if climb.abs() <= angle_tol() * square.magnitude() {
            return Err(Unmade::new("the two bevels there run side by side"));
        }
        let from = short.down * short.s;
        let low = from + short.dir * ((long.level * long.c - from).dot(&square) / climb);
        return Ok(join(low, line(top, low), Some(line(low, foot))));
    };

    // Both cylinders touch the level face, so at one depth z the turns a1, a2
    // from it obey r1 sin^2(a1/2) = r2 sin^2(a2/2). With k = r1 - r2 that is
    // solved for every m by tan(a1/2) = 2 sqrt(r2) m / (1 + k m^2) and
    // tan(a2/2) = 2 sqrt(r1) m / (1 - k m^2), which makes the curve rational.
    let k = if (r1 - r2).abs() <= SAME * r1.max(r2) {
        0.0
    } else {
        r1 - r2
    };
    let (q1, q2) = (r1.sqrt(), r2.sqrt());
    // Where each round runs out on its wall: a = pi less the faces' angle.
    let last = |other: f64, k: f64, arm: &Arm| {
        let g = 1.0 / half_tan(arm.level, arm.down);
        let root = other * other - k * g * g;
        if root < 0.0 {
            f64::INFINITY
        } else {
            g / (other + root.sqrt())
        }
    };
    let ends = [last(q2, k, &arms[0]), last(q1, -k, &arms[1])];
    let end = ends[0].min(ends[1]);
    if !end.is_finite() {
        return Err(Unmade::new("the two rounds there never come apart"));
    }
    // Homogeneous coefficients in t = m / end.
    let (e2, e3, e4) = (end * end, end.powi(3), end.powi(4));
    let weight = [1.0, 0.0, 2.0 * (r1 + r2) * e2, 0.0, k * k * e4];
    let sum = |i: usize| {
        let turn = [
            4.0 * r1 * q2 * [0.0, end, 0.0, k * e3, 0.0][i],
            4.0 * r2 * q1 * [0.0, end, 0.0, -k * e3, 0.0][i],
        ];
        let deep = if i == 2 { 8.0 * r1 * r2 * e2 } else { 0.0 };
        across[0] * (arms[0].c * weight[i] - turn[0])
            + across[1] * (arms[1].c * weight[i] - turn[1])
            + depth * deep
    };
    let degree = if k == 0.0 { 2 } else { 4 };
    let mut points = Vec::with_capacity(degree + 1);
    let mut weights = Vec::with_capacity(degree + 1);
    for j in 0..=degree {
        let part = |i: usize| binomial(j, i) / binomial(degree, i);
        let w: f64 = (0..=j).map(|i| weight[i] * part(i)).sum();
        let p = (0..=j).fold(Vector3::ZERO, |p, i| p + sum(i) * part(i));
        points.push(p * (1.0 / w));
        weights.push(w);
    }
    let low = points[degree];
    let shared = spline(degree, points, weights)?;
    if even {
        return Ok(join(foot, shared, None));
    }

    // The long round's cylinder cut by the other wall: its section circle slid
    // along it.
    let Some(r) = long.radius else {
        return Err(Unmade::new("a round and a bevel meet there"));
    };
    let lean = long.dir.dot(&wall);
    if lean.abs() <= angle_tol() {
        return Err(Unmade::new("a round there runs along the other wall"));
    }
    let slid = |v: Vector3| v - long.dir * (v.dot(&wall) / lean);
    let (other, k) = if feet[1] > feet[0] { (q1, -k) } else { (q2, k) };
    let from = 2.0 * (2.0 * other * end).atan2(1.0 + k * e2);
    let to = 2.0 * (1.0 / half_tan(long.level, long.down)).atan();
    if to <= from {
        return Err(Unmade::new(
            "the two rounds there do not come apart in order",
        ));
    }
    let section = Trig {
        mid: slid(long.level * long.c + depth * r),
        x: slid(depth * -r),
        y: slid(long.level * -r),
    };
    let rest = section.curve(&ArcBasis::new(from, to), from, to, Vector3::ZERO)?;
    Ok(join(low, shared, Some(rest)))
}

impl PairPlan {
    /// How much of `edge` the corner takes, and the size asked for.
    fn takes(&self, edge: EdgeId) -> Option<(f64, f64)> {
        let size = |a: &Arm| a.radius.unwrap_or(a.c.max(a.s));
        let most = self.arms.iter().map(size).fold(0.0, f64::max);
        if edge == self.sharp {
            let foot = self.join.foot.dot(&self.along);
            return Some((foot, most));
        }
        let arm = self.arms.iter().find(|a| a.edge == edge)?;
        let Join { top, low, .. } = &self.join;
        let far = top.dot(&arm.dir).max(low.dot(&arm.dir));
        Some((far, size(arm)))
    }

    /// A face with a hole where the corner lies on it, off the two strips.
    fn hole(&self, model: &BRepModel) -> Option<FaceId> {
        let [one, two] = &self.arms;
        let at = |p: Vector3| p + self.at;
        let ends = [at(one.level * one.c), at(two.level * two.c)];
        let level = [self.at, ends[0], at(self.join.top), ends[1]];
        if hole_under(model, self.level, &[one.edge, two.edge], &level) {
            return Some(self.level);
        }
        let Join {
            low,
            foot,
            rest: Some((long, _)),
            ..
        } = &self.join
        else {
            return None;
        };
        let short = &self.arms[1 - long];
        let wall = [self.at, at(short.down * short.s), at(*low), at(*foot)];
        hole_under(model, short.wall, &[short.edge, self.sharp], &wall).then_some(short.wall)
    }

    pub(super) fn checked(self, model: &BRepModel) -> Result<Self, Unmade> {
        match self.hole(model) {
            Some(face) => Err(Unmade::new(format!(
                "the corner would run over a hole in face {face}"
            ))),
            None => Ok(self),
        }
    }

    /// The first of the corner's edges that the corners in `all` use up.
    pub(super) fn crowded(&self, model: &BRepModel, all: &[PairPlan]) -> Option<Unmade> {
        let own = [self.arms[0].edge, self.arms[1].edge, self.sharp];
        own.into_iter().find_map(|e| {
            let edge = model.edges.get(e)?;
            let len = edge
                .compute_arc_length(&model.curves, model.tolerance)
                .ok()?;
            let ends = [edge.start_vertex, edge.end_vertex];
            let taken = all
                .iter()
                .filter(|p| ends.contains(&p.vertex))
                .filter_map(|p| p.takes(e));
            let (need, size) = taken.fold((0.0, 0.0_f64), |(n, s), (t, size)| (n + t, s.max(size)));
            (need >= len - model.tolerance.distance())
                .then(|| Unmade::new(no_room(e, len, need, size)))
        })
    }

    pub(super) fn vertex(&self) -> VertexId {
        self.vertex
    }

    /// Joins the two blends.
    pub(crate) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<()> {
        let [one, two] = &self.arms;
        let strips = [
            Strip::of(self, one, surgeries, blend_of)?,
            Strip::of(self, two, surgeries, blend_of)?,
        ];
        for (arm, strip) in self.arms.iter().zip(&strips) {
            self.put_on_whole(model, arm, strip.face)?;
        }
        let size = one.c.max(two.c);
        let mut w = Work::new(model, self.at, JOIN * size);
        let Join {
            top,
            low,
            foot,
            shared,
            rest,
        } = &self.join;
        for (i, (arm, strip)) in self.arms.iter().zip(&strips).enumerate() {
            self.stop(&mut w, strip.level, strip.old[0], *top, arm)?;
            // The blend used up first stops on its wall, at `low`.
            let short = rest.as_ref().is_some_and(|(long, _)| *long != i);
            let end = if short { *low } else { *foot };
            self.stop(&mut w, strip.wall, strip.old[1], end, arm)?;
        }
        self.stop_sharp(&mut w, *foot)?;
        let shared = w.edge(shared.transform(&self.placed()), *top, *low);
        let rest = rest
            .as_ref()
            .map(|(long, c)| (*long, w.edge(c.transform(&self.placed()), *low, *foot)));
        for (i, strip) in strips.iter().enumerate() {
            let mut pieces = vec![shared];
            pieces.extend(rest.filter(|r| r.0 == i).map(|r| r.1));
            w.close_strip(strip.face, strip.cap, pieces)?;
        }
        if let Some((long, curve)) = rest {
            let short = 1 - long;
            let wall = self.arms[short].wall;
            let (lp, at) = w.between(wall, strips[short].wall, self.sharp)?;
            w.bridge(lp, at, vec![curve])?;
        }

        let touched = [
            self.level,
            one.wall,
            two.wall,
            strips[0].face,
            strips[1].face,
        ];
        let old = strips.iter().flat_map(|s| s.old).chain([self.vertex]);
        finish(model, solid, &[], touched, old.collect())
    }

    fn placed(&self) -> crate::math::Matrix4 {
        crate::math::Matrix4::from_translation(&self.at)
    }

    /// Ends one long edge of a strip at `p`.
    fn stop(
        &self,
        w: &mut Work<'_>,
        edge: EdgeId,
        old: VertexId,
        p: Vector3,
        arm: &Arm,
    ) -> OperationResult<()> {
        let v = w.vertex(p);
        w.restart(edge, old, v, p)?;
        self.keeps_room(w, edge, v, arm.dir, arm.edge)
    }

    fn stop_sharp(&self, w: &mut Work<'_>, p: Vector3) -> OperationResult<()> {
        let v = w.vertex(p);
        w.restart(self.sharp, self.vertex, v, p)?;
        self.keeps_room(w, self.sharp, v, self.along, self.sharp)
    }

    /// Refuses where the edge just ended at `here` has nothing left.
    fn keeps_room(
        &self,
        w: &Work<'_>,
        edge: EdgeId,
        here: VertexId,
        dir: Vector3,
        name: EdgeId,
    ) -> OperationResult<()> {
        let (near, far) = w.span(edge, here)?;
        if (far - near).dot(&dir) > w.model.tolerance.distance() {
            return Ok(());
        }
        let (need, size) = self.takes(name).unwrap_or((0.0, 0.0));
        let detail = no_room(name, far.dot(&dir), need, size);
        Err(OperationError::BlendFailed(Box::new(
            BlendFailure::VertexBlendUnsupported {
                vertex: self.vertex,
                kind: if self.convex {
                    BlendVertexKind::ConvexCorner { degree: 2 }
                } else {
                    BlendVertexKind::ConcaveCorner { degree: 2 }
                },
                reason: VertexBlendUnsupportedReason::MixedCorner { detail },
            },
        )))
    }

    /// Puts a strip on the whole cylinder or plane: it may run on past the
    /// vertex, further than the surface it was made with.
    fn put_on_whole(&self, model: &mut BRepModel, arm: &Arm, face: FaceId) -> OperationResult<()> {
        let bisector = (arm.level + arm.down).normalize().map_err(numeric)?;
        let (surface, orientation): (Box<dyn Surface>, _) = if let Some(r) = arm.radius {
            let axis = arm.level * arm.c + self.depth * r + self.at;
            let mut c = Cylinder::new(axis, arm.dir, r).map_err(numeric)?;
            // Its seam opposite the strip.
            c.ref_dir = bisector;
            let turn = if self.convex {
                FaceOrientation::Forward
            } else {
                FaceOrientation::Backward
            };
            (Box::new(c), turn)
        } else {
            let square = arm.dir.cross(&(arm.down * arm.s - arm.level * arm.c));
            let inward = square.dot(&bisector) > 0.0;
            let out = if inward == self.convex {
                -square
            } else {
                square
            };
            let plane = Plane::from_point_normal(
                arm.level * arm.c + self.at,
                out.normalize().map_err(numeric)?,
            )
            .map_err(numeric)?;
            (Box::new(plane), FaceOrientation::Forward)
        };
        let id = model.surfaces.add(surface);
        let f = model
            .faces
            .get_mut(face)
            .ok_or_else(|| broken("a blend face is missing"))?;
        f.surface_id = id;
        f.orientation = orientation;
        Ok(())
    }
}

/// One arm's ordinary blend face, seen from the corner.
struct Strip {
    face: FaceId,
    level: EdgeId,
    wall: EdgeId,
    cap: EdgeId,
    /// Vertices the level and the wall edge ended on.
    old: [VertexId; 2],
}

impl Strip {
    fn of(
        plan: &PairPlan,
        arm: &Arm,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Self> {
        let missing = || broken(format!("edge {} has no blend to join", arm.edge));
        let s = surgeries
            .iter()
            .find(|s| s.original_edge == arm.edge)
            .ok_or_else(missing)?;
        let (cap, v1, v2) = if s.original_v0 == plan.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let (level, wall, old) = if s.face1 == plan.level {
            (s.trim1_edge, s.trim2_edge, [v1, v2])
        } else {
            (s.trim2_edge, s.trim1_edge, [v2, v1])
        };
        Ok(Self {
            face: *blend_of.get(&arm.edge).ok_or_else(missing)?,
            level,
            wall,
            cap,
            old,
        })
    }
}

/// `need` of an edge `len` long; sizes scale together.
fn no_room(edge: EdgeId, len: f64, need: f64, size: f64) -> String {
    let fits = if need > 0.0 { size * len / need } else { 0.0 };
    format!(
        "the blends at the ends of edge {edge} need {need:.4} of it and it is {len:.4} long: the \
         largest size that fits is just under {fits:.4}"
    )
}
