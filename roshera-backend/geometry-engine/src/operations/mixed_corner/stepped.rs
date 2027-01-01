//! Two rounds on the edges of one wall that run on across the end of an earlier,
//! narrower round between them.
//!
//! The first edge stands square to the flat face the second is on, and the earlier
//! round lies between that face and the first edge's other one. The ball that is to
//! roll from the one edge to the other is too big for the edge the earlier round
//! left on the wall. So the first round goes on to where the second begins, and round
//! it the ball changes from the earlier size to its own, as it would have done had the
//! first edge gone before the other two. Its section stands square to the first
//! round all the way, and at the wall, where the two are as large, its foot on the
//! flat face comes to the first round's axis. The change has no slope at either end,
//! so everything is tangent. The surface is an exact rational spline.
//!
//! Positions are relative to the point on the flat face over the edge's start.

use super::close::{broken, finish, numeric, wound, Work};
use super::joint::{leaving, Around};
use super::patch::{spline, surface, times, ArcBasis};
use super::rig::angle_tol;
use super::rims::SQUARE;
use super::roll::{JOIN, SAME};
use super::{Take, Unmade};
use crate::math::{Point3, Vector3};
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::fillet::get_face_oriented_normal;
use crate::operations::fillet_clearance::hole_under;
use crate::operations::orientation::orient_face_for_outward_at;
use crate::operations::OperationResult;
use crate::primitives::curve::Curve;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cylinder, Plane, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, TAU};

/// One of the two blended edges.
struct Side {
    edge: EdgeId,
    vertex: VertexId,
    /// Its face besides the wall, and the earlier round's border there.
    face: FaceId,
    border: EdgeId,
    /// Along it, away from the earlier round, and to the ball from its face.
    dir: Vector3,
    into: Vector3,
}

/// What the flat face's neighbour is, seen along the first edge.
#[derive(Clone, Copy)]
enum Across {
    Flat,
    /// Where its axis meets the flat face, its radius, and whether the ball lies in it.
    Round(Vector3, f64, bool),
}

pub(crate) struct Stepped {
    /// The edge the earlier round left on the wall.
    edge: EdgeId,
    at: Point3,
    wall: FaceId,
    round: FaceId,
    /// Of the first edge, square to the flat face, and of the second.
    first: Side,
    second: Side,
    across: Across,
    /// To the ball from the wall.
    into: Vector3,
    convex: bool,
    small: f64,
    big: f64,
    /// Where the first round's axis meets the flat face, and from there to its
    /// foot on the first edge's other face.
    middle: Vector3,
    out: Vector3,
    /// Where the second edge starts.
    far: Vector3,
}

impl Stepped {
    /// The plan for `edge`, one of `chosen`; `None` where it is no such edge.
    pub(super) fn of(
        model: &BRepModel,
        solid: SolidId,
        chosen: &[EdgeId],
        edge: EdgeId,
        radius_of: &dyn Fn(EdgeId) -> Option<f64>,
    ) -> Option<Result<Self, Unmade>> {
        let big = radius_of(edge)?;
        let near = model.tolerance.distance();
        let e = model.edges.get(edge).filter(|e| !e.is_loop())?;
        let ends = [e.start_vertex, e.end_vertex];
        let around = Around::read(model, solid, &|v| ends.contains(&v));
        let on = |f: FaceId| model.surfaces.get(model.faces.get(f)?.surface_id);
        let flat = |f: FaceId| on(f).is_some_and(|s| s.as_any().is::<Plane>());
        let [a, b] = around.beside(edge)?;
        let (wall, round) = match [flat(a), flat(b)] {
            [true, false] => (a, b),
            [false, true] => (b, a),
            _ => return None,
        };
        let small = narrow(on(round)?)?;
        if big <= small + near {
            return None;
        }
        let point = |v: VertexId| Some(Point3::from(model.vertices.get(v)?.position));
        let class = |e: EdgeId| classify_dihedral(model, e).ok().flatten();
        let convex = match class(edge)? {
            DihedralClass::Convex => true,
            DihedralClass::Concave => false,
            _ => return None,
        };
        let to_ball = |f: FaceId, v: VertexId| {
            let out = get_face_oriented_normal(model, f, &point(v)?).ok()?;
            Some(if convex { -out } else { out })
        };
        let side = |vertex: VertexId| -> Option<Side> {
            let there = around.ending_at(model, vertex);
            let two: Vec<EdgeId> = there.into_iter().filter(|&e| e != edge).collect();
            let [a, b] = two[..] else {
                return None;
            };
            let on_wall = |e: EdgeId| around.beside(e).is_some_and(|f| f.contains(&wall));
            let (line, border) = if on_wall(a) { (a, b) } else { (b, a) };
            let face = around.beside(line)?.into_iter().find(|&f| f != wall)?;
            let between = around.beside(border)?;
            let curve = model.curves.get(model.edges.get(line)?.curve_id)?;
            let same = (radius_of(line)? - big).abs() <= SAME * big;
            if !chosen.contains(&line)
                || chosen.contains(&border)
                || !same
                || class(line) != class(edge)
                || !curve.is_linear(model.tolerance)
                || !between.contains(&face)
                || !between.contains(&round)
            {
                return None;
            }
            Some(Side {
                edge: line,
                vertex,
                face,
                border,
                dir: leaving(model, line, vertex)?,
                into: to_ball(face, vertex)?,
            })
        };
        let [a, b] = [side(ends[0])?, side(ends[1])?];
        let stands = |one: &Side, other: &Side| {
            flat(other.face) && one.dir.cross(&other.into).magnitude() <= SQUARE
        };
        let (first, second) = if stands(&a, &b) {
            (a, b)
        } else if stands(&b, &a) {
            (b, a)
        } else {
            return None;
        };
        let down = second.into;
        let into = to_ball(wall, first.vertex)?;
        let from = point(first.vertex)?;
        let at = from - down * small;
        let far = point(second.vertex)? - at;
        // The first edge's other face, from the point over its end.
        let across = match on(first.face)? {
            s if s.as_any().is::<Plane>() => Across::Flat,
            s => {
                let (foot, axis, radius) = straight_round(s)?;
                if axis.cross(&down).magnitude() > SQUARE {
                    return None;
                }
                let to = foot - at;
                let to = to - down * to.dot(&down);
                if (to.magnitude() - radius).abs() > near {
                    return None;
                }
                Across::Round(to, radius, to.dot(&first.into) > 0.0)
            }
        };
        if into.dot(&down).abs() > SQUARE
            || first.into.dot(&down).abs() > SQUARE
            || second.dir.dot(&down).abs() > SQUARE
            || first.dir.dot(&down) <= 0.0
            || far.dot(&down).abs() > near
            || far.dot(&into).abs() > near
            || into.cross(&first.into).magnitude() <= angle_tol()
        {
            return None;
        }
        let mut made = Self {
            edge,
            at,
            wall,
            round,
            first,
            second,
            across,
            into,
            convex,
            small,
            big,
            middle: Vector3::ZERO,
            out: Vector3::ZERO,
            far,
        };
        if !made.lies(on(round)?, near) {
            return None;
        }
        Some(match made.resting() {
            Some((middle, out)) => {
                (made.middle, made.out) = (middle, out);
                made.checked(model)
            }
            None => Err(Unmade::new(format!(
                "a ball of {big} is too big for the faces beside edge {}",
                made.first.edge
            ))),
        })
    }

    fn down(&self) -> Vector3 {
        self.second.into
    }

    /// Whether the earlier round lies on the two faces it is between.
    fn lies(&self, round: &dyn Surface, near: f64) -> bool {
        let down = self.down();
        let low = down * self.small;
        match self.across {
            Across::Flat => straight_round(round).is_some_and(|(foot, axis, _)| {
                let to = foot - self.at - low - self.first.into * self.small;
                axis.cross(&down.cross(&self.first.into)).magnitude() <= SQUARE
                    && (to - axis * to.dot(&axis)).magnitude() <= near
            }),
            Across::Round(foot, radius, inside) => {
                let major = if inside {
                    radius - self.small
                } else {
                    radius + self.small
                };
                let ring = round.as_any().downcast_ref::<Torus>();
                ring.is_some_and(|t| {
                    t.axis.cross(&down).magnitude() <= SQUARE
                        && (t.center - self.at - low - foot).magnitude() <= near
                        && (t.major_radius - major).abs() <= near
                })
            }
        }
    }

    /// Where the ball rests between the wall and the first edge's other face, on the
    /// flat one, and the way from there to its foot on that other face.
    fn resting(&self) -> Option<(Vector3, Vector3)> {
        let along = self.second.dir;
        let start = self.into * self.big;
        let far = match self.across {
            Across::Flat => {
                let own = self.first.into;
                self.big * (1.0 - self.into.dot(&own)) / along.dot(&own)
            }
            Across::Round(foot, radius, inside) => {
                let off = start - foot;
                let reach = if inside {
                    radius - self.big
                } else {
                    radius + self.big
                };
                if reach <= 0.0 {
                    return None;
                }
                // `|off + along t| = reach`, the nearest ahead.
                let (even, level) = (off.dot(&along), off.dot(&off) - reach * reach);
                let under = even * even - level;
                if under < 0.0 {
                    return None;
                }
                let root = under.sqrt();
                let two = if even < 0.0 {
                    [level / (root - even), root - even]
                } else {
                    [-level / (root + even), f64::INFINITY]
                };
                two.into_iter().find(|&t| t > 0.0)?
            }
        };
        if !(far.is_finite() && far > 0.0) {
            return None;
        }
        let middle = start + along * far;
        let out = match self.across {
            Across::Flat => -self.first.into,
            Across::Round(foot, _, inside) => {
                let out = (middle - foot).normalize().ok()?;
                if inside {
                    out
                } else {
                    -out
                }
            }
        };
        Some((middle, out))
    }

    /// The feet of the first round where the change begins, on the first edge's
    /// other face, and where it ends, on the wall.
    fn feet(&self) -> [Vector3; 2] {
        let down = self.down();
        [
            self.middle + self.out * self.big + down * self.small,
            self.middle - self.into * self.big + down * self.big,
        ]
    }

    /// Where the earlier round's border on the flat face begins now.
    fn head(&self) -> Vector3 {
        self.middle + self.out * (self.big - self.small)
    }

    /// Refuses where something is in the way.
    fn checked(self, model: &BRepModel) -> Result<Self, Unmade> {
        /// Places an edge is looked at in.
        const PLACES: usize = 32;
        let near = model.tolerance.distance();
        let places = |e: EdgeId| -> Vec<Vector3> {
            let e = model.edges.get(e);
            let on = (0..=PLACES).filter_map(|i| {
                let p = e?.evaluate(i as f64 / PLACES as f64, &model.curves);
                Some(p.ok()? - self.at)
            });
            on.collect()
        };
        let edges = |f: FaceId| {
            let loops = model.faces.get(f).map(|f| f.all_loops());
            let loops = loops.into_iter().flatten();
            let edges = loops.filter_map(|l| model.loops.get(l));
            edges
                .flat_map(|l| l.edges.iter().copied())
                .collect::<Vec<EdgeId>>()
        };
        // The earlier round is cut square to itself, and what was between there and
        // the wall is gone.
        let gone = places(self.edge).into_iter().map(|p| self.ahead(p));
        let gone = gone.fold(f64::INFINITY, |a, b| if b > 0.0 { a.min(b) } else { a });
        let beyond = |p: &Vector3| (near..gone).contains(&self.ahead(*p));
        let borders = [self.first.border, self.second.border];
        let clear = edges(self.round)
            .into_iter()
            .filter(|&e| e != self.edge)
            .all(|e| {
                let mut on = places(e);
                if borders.contains(&e) {
                    let ends = [on.first().copied(), on.last().copied()];
                    let start = if e == self.first.border {
                        self.down() * self.small
                    } else {
                        self.far
                    };
                    // Its other end only.
                    on = ends.into_iter().flatten().collect();
                    on.sort_by(|p, q| {
                        let far = |p: &Vector3| (*p - start).magnitude();
                        far(q).total_cmp(&far(p))
                    });
                    on.truncate(1);
                }
                on.iter().all(beyond)
            });
        if !clear {
            return Err(Unmade::new(format!(
                "a round of {} on edge {} would take all there is of the earlier round, face {}, \
                 beside it",
                self.big, self.first.edge, self.round
            )));
        }

        let lift = |p: Vector3| p + self.at;
        let [_, foot] = self.feet();
        let on_edge = places(self.edge);
        let outline: Vec<Point3> = on_edge.iter().copied().chain([foot]).map(lift).collect();
        let own = [self.first.edge, self.edge, self.second.edge];
        let turn = self.basis();
        let on_level = (0..=PLACES).map(|i| {
            let (out, r) = self.course(&turn, i as f64 / PLACES as f64);
            self.middle + out * (self.big - r)
        });
        let level: Vec<Point3> = std::iter::once(self.far)
            .chain(on_level)
            .map(lift)
            .collect();
        let beside = [self.second.edge, self.second.border];
        for (face, own, outline) in [
            (self.wall, &own[..], outline),
            (self.second.face, &beside[..], level),
        ] {
            if hole_under(model, face, own, &outline) {
                return Err(Unmade::new(format!(
                    "the round corner would run over a hole in face {face}"
                )));
            }
        }
        Ok(self)
    }

    /// How far along the earlier round `p` lies beyond where that is cut: along the
    /// first edge's other face, and all the way round where that is.
    fn ahead(&self, p: Vector3) -> f64 {
        let on = self.down().cross(&self.out);
        let on = on * on.dot(&self.into).signum();
        match self.across {
            Across::Flat => (p - self.middle).dot(&on),
            Across::Round(foot, radius, inside) => {
                let out = if inside { self.out } else { -self.out };
                let p = p - foot;
                let round = p.dot(&on).atan2(p.dot(&out));
                radius * round.rem_euclid(TAU)
            }
        }
    }

    /// Whether this one and `other`, at the other end of the same round, leave some of
    /// it between them.
    pub(super) fn clears(&self, other: &Self, near: f64) -> bool {
        if self.round != other.round {
            return true;
        }
        // Where the round ends there now, less what is cut off it.
        let end = other.at - self.at + other.down() * other.small;
        self.ahead(end) - other.taken() > near
    }

    /// How much of the earlier round is cut off, along the first edge's other face.
    fn taken(&self) -> f64 {
        let end = self.ahead(self.down() * self.small);
        match self.across {
            Across::Flat => -end,
            Across::Round(_, radius, _) => TAU * radius - end,
        }
    }

    /// The turn from the first edge's other face to the wall: the frame, and its
    /// cosine and sine as splines.
    fn basis(&self) -> (Vector3, ArcBasis) {
        let to = -self.into;
        let square = to - self.out * to.dot(&self.out);
        let sin = square.magnitude();
        (
            square * (1.0 / sin),
            ArcBasis::new(0.0, sin.atan2(to.dot(&self.out))),
        )
    }

    /// The way out from the axis at `t` of the turn, and the ball's radius there.
    fn course(&self, (square, turn): &(Vector3, ArcBasis), t: f64) -> (Vector3, f64) {
        let on = |p: &[f64]| {
            let u = 1.0 - t;
            p[0] * u * u + 2.0 * p[1] * u * t + p[2] * t * t
        };
        let [cos, sin, w] = turn.columns();
        let out = (self.out * on(cos) + *square * on(sin)) * (1.0 / on(w));
        let r = self.small + (self.big - self.small) * t * t * (3.0 - 2.0 * t);
        (out, r)
    }

    pub(super) fn edge(&self) -> EdgeId {
        self.edge
    }

    pub(super) fn vertices(&self) -> [VertexId; 2] {
        [self.first.vertex, self.second.vertex]
    }

    pub(super) fn lines(&self) -> [EdgeId; 2] {
        [self.first.edge, self.second.edge]
    }

    /// How much of `edge` is gone at `vertex`.
    pub(super) fn takes(&self, vertex: VertexId, edge: EdgeId) -> Option<Take> {
        let is = |s: &Side| s.vertex == vertex && s.edge == edge;
        if is(&self.first) {
            return Some(Take {
                need: self.big - self.small,
                size: self.big,
                slope: 1.0,
            });
        }
        let need = (self.middle - self.far).dot(&self.second.dir).max(0.0);
        is(&self.second).then(|| Take {
            need,
            size: self.big,
            slope: need / self.big,
        })
    }

    /// The surface round the first one, and its two borders: on the first round, and
    /// on the flat face.
    #[allow(clippy::type_complexity)] // Reason: one shape, named where it is taken apart.
    fn piece(&self) -> OperationResult<(Box<dyn Surface>, Box<dyn Curve>, Box<dyn Curve>)> {
        let wrong = |why: Unmade| broken(why.0);
        let (square, turn) = self.basis();
        let [cos, sin, w] = turn.columns();
        let out = [0, 1, 2].map(|i| self.out * cos[i] + square * sin[i]);
        let r = [self.small, self.small, self.big, self.big];
        // Times one, so that all are of one degree.
        let whole = times(&[1.0; 4], w, 0.0);
        let ways = times(&[1.0; 4], &out, Vector3::ZERO);
        let along = |by: &dyn Fn(usize) -> Vector3| -> Vec<Vector3> {
            (0..whole.len())
                .map(|i| self.middle * whole[i] + by(i))
                .collect()
        };
        let down = self.down();
        let sizes = times(&r, w, 0.0);
        let short = times(&r, &out, Vector3::ZERO);
        let foot = along(&|i| ways[i] * self.big + down * sizes[i]);
        let rim = along(&|i| ways[i] * self.big);
        let head = along(&|i| ways[i] * self.big - short[i]);
        let curve = |points: &[Vector3]| {
            let points = points.iter().zip(&whole);
            let points = points.map(|(p, w)| *p * (1.0 / w) + self.at).collect();
            spline(5, points, whole.clone()).map_err(wrong)
        };
        let (low, high) = (curve(&foot)?, curve(&head)?);
        let half: Vec<f64> = whole.iter().map(|w| w * FRAC_1_SQRT_2).collect();
        let rim = rim.into_iter().map(|p| p * FRAC_1_SQRT_2).collect();
        let columns = [(foot, whole.clone()), (rim, half), (head, whole.clone())];
        let patch = surface(&columns, self.at).map_err(wrong)?;
        Ok((Box::new(patch), low, high))
    }

    /// Joins the two rounds and returns the piece between them.
    pub(super) fn build(
        &self,
        model: &mut BRepModel,
        solid: SolidId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<FaceId> {
        let strips = [
            Strip::of(&self.first, self.wall, surgeries, blend_of)?,
            Strip::of(&self.second, self.wall, surgeries, blend_of)?,
        ];
        let down = self.down();
        let [from, to] = self.feet();
        let (head, end) = (self.head(), self.middle);
        for (side, strip, on_axis) in [
            (&self.first, &strips[0], self.middle),
            (&self.second, &strips[1], self.middle + down * self.big),
        ] {
            let facing = if side.edge == self.first.edge {
                self.out - self.into
            } else {
                -down - self.into
            };
            self.put_on_whole(model, strip.face, side.dir, on_axis, facing)?;
        }

        let (patch, low, high) = self.piece()?;
        let mut w = Work::new(model, self.at, JOIN * self.small);
        let [at_from, at_to, at_head, at_end] = [from, to, head, end].map(|p| w.vertex(p));
        w.restart(strips[0].on_face, strips[0].old[0], at_from, from)?;
        w.restart(strips[0].on_wall, strips[0].old[1], at_to, to)?;
        w.restart(strips[1].on_face, strips[1].old[0], at_end, end)?;
        w.restart(strips[1].on_wall, strips[1].old[1], at_to, to)?;
        for (side, new, p, high) in [
            (&self.first, at_from, from, self.small),
            (&self.second, at_head, head, 0.0),
        ] {
            match self.across {
                Across::Flat => w.restart(side.border, side.vertex, new, p)?,
                Across::Round(foot, ..) => {
                    let centre = foot + down * high;
                    w.restart_arc(side.border, side.vertex, new, p, centre)?;
                }
            }
        }
        let low = w.edge(low, from, to);
        let high = w.edge(high, head, end);
        let near = w.arc(head + down * self.small, from, head)?;
        let last = w.arc(end + down * self.big, to, end)?;

        let (out, r) = self.course(&self.basis(), 0.5);
        let mid = (out - down) * FRAC_1_SQRT_2;
        let inside = self.middle + out * (self.big - r) + down * r + mid * r;
        let outward = if self.convex { mid } else { -mid };
        let left = (to - from).cross(&-down).dot(&outward) > 0.0;
        let round = vec![(low, true), (last, true), (high, false), (near, false)];
        let made = w.face(patch, wound(round, left), inside, outward)?;

        w.close_strip(strips[0].face, strips[0].cap, vec![low])?;
        w.close_strip(strips[1].face, strips[1].cap, vec![last])?;
        let (lp, at) = w.take_from(self.wall, self.edge)?;
        w.bridge(lp, at, Vec::new())?;
        let (lp, at) = w.take_from(self.round, self.edge)?;
        w.bridge(lp, at, vec![near])?;
        w.model.edges.remove(self.edge);
        let level = self.second.face;
        let (lp, at) = w.between(level, strips[1].on_face, self.second.border)?;
        w.bridge(lp, at, vec![high])?;

        let mut touched = vec![self.wall, self.round, self.first.face, level];
        touched.extend(strips.iter().map(|s| s.face));
        let old = strips.iter().flat_map(|s| s.old).chain(self.vertices());
        let old = old.filter(|v| ![at_from, at_to, at_head, at_end].contains(v));
        finish(w.model, solid, &[made], touched, old.collect())?;
        Ok(made)
    }

    /// Puts a round on its whole cylinder about the line through `on` along `dir`: it
    /// may run on further than the surface it was made with.
    fn put_on_whole(
        &self,
        model: &mut BRepModel,
        face: FaceId,
        dir: Vector3,
        on: Vector3,
        facing: Vector3,
    ) -> OperationResult<()> {
        let facing = facing.normalize().map_err(numeric)?;
        let mut c = Cylinder::new(on + self.at, dir, self.big).map_err(numeric)?;
        // Its seam opposite the strip.
        c.ref_dir = -facing;
        let (u, v) = c
            .closest_point(&(on + facing * self.big + self.at), model.tolerance)
            .map_err(numeric)?;
        let outward = if self.convex { facing } else { -facing };
        let orientation = orient_face_for_outward_at(&c, outward, u, v)?;
        let id = model.surfaces.add(Box::new(c));
        let f = model.faces.get_mut(face);
        let f = f.ok_or_else(|| broken("a blend face is missing"))?;
        f.surface_id = id;
        f.orientation = orientation;
        Ok(())
    }
}

/// The radius of a straight round, or of a ring's tube.
fn narrow(surface: &dyn Surface) -> Option<f64> {
    let ring = surface.as_any().downcast_ref::<Torus>();
    ring.map(|t| t.minor_radius)
        .or_else(|| straight_round(surface).map(|(_, _, r)| r))
}

/// A round as the ordinary blend left it.
struct Strip {
    face: FaceId,
    on_face: EdgeId,
    on_wall: EdgeId,
    cap: EdgeId,
    /// Vertices the two ended on.
    old: [VertexId; 2],
}

impl Strip {
    fn of(
        side: &Side,
        wall: FaceId,
        surgeries: &[BlendEdgeSurgery],
        blend_of: &HashMap<EdgeId, FaceId>,
    ) -> OperationResult<Self> {
        let missing = || broken(format!("edge {} has no blend to join", side.edge));
        let s = surgeries.iter().find(|s| s.original_edge == side.edge);
        let s = s.ok_or_else(missing)?;
        let (cap, v1, v2) = if s.original_v0 == side.vertex {
            (s.cap_v0_edge, s.v_t1_start, s.v_t2_start)
        } else {
            (s.cap_v1_edge, s.v_t1_end, s.v_t2_end)
        };
        let (on_face, on_wall, old) = if s.face1 == wall {
            (s.trim2_edge, s.trim1_edge, [v2, v1])
        } else {
            (s.trim1_edge, s.trim2_edge, [v1, v2])
        };
        Ok(Self {
            face: *blend_of.get(&side.edge).ok_or_else(missing)?,
            on_face,
            on_wall,
            cap,
            old,
        })
    }
}
