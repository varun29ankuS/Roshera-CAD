//! A round on an edge beside a face too narrow for it, the ball riding the rim
//! where that face ends.
//!
//! The ball rests on the other face, the wall, and where the narrow one, the
//! ledge, would have to go on for the ball to touch it, on the ledge's far rim
//! instead: its centre is the radius from the wall and the radius from the rim.
//! With the rim alongside the edge the section is the same all the way, so what
//! the round fills or takes is that section swept: along a straight edge an
//! exact cylinder's, about the axis of a turned one an exact ring's. It is
//! joined to the part, or cut from it, by the boolean.
//!
//! Where the ledge runs on into an earlier round there is no rim to ride. One
//! that bends away from the ball is rolled over onto, and the ball rests on it.
//! One that bends the ball's own way would only be met outside the part: the ball
//! keeps the place it has with the ledge going straight on, and the new round
//! ends where the two arcs cross.
//!
//! A round whose edge stops at a face too narrow for it, or curving in from there,
//! runs on and is cut off by that face going on ([`run_on`]).
//!
//! Straight edges and arcs that go on smoothly into one another are done one after
//! the other, each up to where the next begins, where all have the same section.
//!
//! An edge of no angle at all, where a flat runs along a round face that starts
//! there, is the same with no ledge left: the ball rests between the two.
//!
//! Tried only where the round in itself has been refused, so nothing that is
//! built without it is built another way. Left alone, for that refusal to
//! stand: a rim not alongside the edge all the way, anything standing on the
//! strip the round covers, an end of the edge not cut off square, a ring that
//! would cross itself, and a face beyond the rim that the ball would touch first.

use super::boolean::{BooleanOp, BooleanOptions};
use super::boolean_general::boolean_step;
use super::chamfer::{sided_edges, ChamferOptions, ChamferType, SidedEdges};
use super::delete::prune_boolean_orphan_topology;
use super::edge_classification::{classify_edge, DihedralClass};
use super::extrude::{extrude_profile_regions_checked, ProfileLoop, ProfileRegion};
use super::fillet::{
    edge_pid_value, get_adjacent_faces, propagate_edge_selection, FilletOptions, FilletReport,
    FilletType,
};
use super::fillet_clearance::into_face;
use super::mixed_corner::MixedCornerShape;
use super::revolve::revolve_profile_regions_strict;
use super::section_round::{is_straight, Section};
use super::slanted_end::{faces_of, rounded_down};
use super::spine_solver::effective_plane;
use super::{lifecycle, CommonOptions, OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Arc, Circle};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::{Face, FaceId};
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::persistent_id::{PersistentId, Role};
use crate::primitives::solid::{BlendKind, Solid, SolidId};
use crate::primitives::surface::{Cone, Sphere, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::sketch2d::sketch_topology::ProfileEdge;
use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};

mod run_on;

type P = [f64; 2];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn times(a: P, by: f64) -> P {
    [a[0] * by, a[1] * by]
}

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn length(a: P) -> f64 {
    a[0].hypot(a[1])
}

/// The angle between two directions.
fn angle(a: P, b: P) -> f64 {
    cross(a, b).abs().atan2(dot(a, b))
}

/// A circle of the sheet.
#[derive(Clone, Copy)]
struct Round {
    centre: P,
    radius: f64,
}

impl Round {
    /// The shorter arc between two places on it.
    fn arc(&self, from: P, to: P) -> ProfileEdge {
        let at = |p: P| {
            let d = sub(p, self.centre);
            d[1].atan2(d[0])
        };
        let start = at(from);
        let sweep = (at(to) - start + PI).rem_euclid(TAU) - PI;
        ProfileEdge::Arc {
            center: self.centre,
            radius: self.radius,
            start_angle: start,
            end_angle: start + sweep,
            ccw: sweep > 0.0,
        }
    }

    /// What lies between that arc and the line from the one to the other.
    fn segment(&self, from: P, to: P) -> f64 {
        let turn = angle(sub(from, self.centre), sub(to, self.centre));
        0.5 * self.radius * self.radius * (turn - turn.sin())
    }
}

/// How the section runs along the edge.
#[derive(Clone, Copy)]
enum Course {
    /// Straight on, this far.
    Along { way: Vector3, length: f64 },
    /// About the axis, this far from it: once, or the turn of an arc from the
    /// first of the sheet's directions.
    About {
        centre: Point3,
        axis: Vector3,
        from_axis: f64,
        turn: Option<f64>,
    },
}

impl Course {
    /// How far the edge goes, where it has ends.
    fn length(&self) -> Option<f64> {
        match self {
            Course::Along { length, .. } => Some(*length),
            Course::About {
                from_axis, turn, ..
            } => turn.map(|turn| turn * from_axis),
        }
    }
}

/// The plane square to the edge that the section is drawn in: the edge at its
/// origin, and `across` its two directions, for a turned edge out from the axis
/// and along it.
#[derive(Clone, Copy)]
struct Sheet {
    origin: Point3,
    across: [Vector3; 2],
    course: Course,
    tol: Tolerance,
}

/// What a boundary edge is in the sheet: points of it, near enough together to
/// be joined by straight lines, each with how far along the edge it lies.
type Track = Vec<(P, f64)>;

impl Sheet {
    fn of(model: &BRepModel, edge: EdgeId, tol: Tolerance) -> Option<Self> {
        let e = model.edges.get(edge)?;
        if is_straight(model, edge, tol) {
            let start = e.evaluate(0.0, &model.curves).ok()?;
            let chord = e.evaluate(1.0, &model.curves).ok()? - start;
            let way = chord.normalize().ok()?;
            let u = way.perpendicular().normalize().ok()?;
            return Some(Sheet {
                origin: start,
                across: [u, way.cross(&u)],
                course: Course::Along {
                    way,
                    length: chord.magnitude(),
                },
                tol,
            });
        }
        let curve = model.curves.get(e.curve_id)?.as_any();
        let (centre, axis) = if let Some(c) = curve.downcast_ref::<Circle>() {
            (c.arc().center, c.arc().normal)
        } else {
            let a = curve.downcast_ref::<Arc>()?;
            (a.center, a.normal)
        };
        let mut axis = axis.normalize().ok()?;
        let origin = e.evaluate(0.0, &model.curves).ok()?;
        let spoke = origin - centre;
        let turn = if e.is_loop() {
            None
        } else {
            let middle = e.evaluate(0.5, &model.curves).ok()? - centre;
            let half = spoke.cross(&middle).dot(&axis).atan2(spoke.dot(&middle));
            if half < 0.0 {
                axis = -axis;
            }
            Some(2.0 * half.abs())
        };
        Some(Sheet {
            origin,
            across: [spoke.normalize().ok()?, axis],
            course: Course::About {
                centre,
                axis,
                from_axis: spoke.magnitude(),
                turn,
            },
            tol,
        })
    }

    /// The same edge `before` longer at its start and `after` at its end.
    fn longer(self, before: f64, after: f64) -> Self {
        let course = match self.course {
            Course::Along { way, length } => Course::Along {
                way,
                length: before + length + after,
            },
            Course::About {
                centre,
                axis,
                from_axis,
                turn,
            } => Course::About {
                centre,
                axis,
                from_axis,
                turn: turn.map(|turn| turn + (before + after) / from_axis),
            },
        };
        let origin = self.lift([0.0, 0.0], -before);
        let [out, up] = self.across;
        let out = match self.course {
            Course::Along { .. } => out,
            Course::About {
                centre, from_axis, ..
            } => (origin - centre) * (1.0 / from_axis),
        };
        Sheet {
            origin,
            across: [out, up],
            course,
            tol: self.tol,
        }
    }

    fn place(&self, p: Point3) -> (P, f64) {
        match self.course {
            Course::Along { way, .. } => {
                let d = p - self.origin;
                (
                    [d.dot(&self.across[0]), d.dot(&self.across[1])],
                    d.dot(&way),
                )
            }
            Course::About {
                centre,
                axis,
                from_axis,
                turn,
            } => {
                let d = p - centre;
                let up = d.dot(&axis);
                // Counted from the middle of the arc, to be cut open behind it.
                let along = turn.map_or(0.0, |turn| {
                    let [out, _] = self.across;
                    let at = axis.cross(&out).dot(&d).atan2(out.dot(&d)) - 0.5 * turn;
                    ((at + PI).rem_euclid(TAU) - PI + 0.5 * turn) * from_axis
                });
                ([(d - axis * up).magnitude() - from_axis, up], along)
            }
        }
    }

    /// The place at `p` in the sheet and `along` the edge.
    fn lift(&self, p: P, along: f64) -> Point3 {
        let [u, v] = self.across;
        match self.course {
            Course::Along { way, .. } => self.origin + u * p[0] + v * p[1] + way * along,
            Course::About {
                centre,
                axis,
                from_axis,
                ..
            } => {
                let (sin, cos) = (along / from_axis).sin_cos();
                centre + (u * cos + axis.cross(&u) * sin) * (from_axis + p[0]) + axis * p[1]
            }
        }
    }

    /// The way the edge goes, `along` it.
    fn way(&self, along: f64) -> Vector3 {
        match self.course {
            Course::Along { way, .. } => way,
            Course::About {
                axis, from_axis, ..
            } => {
                let (sin, cos) = (along / from_axis).sin_cos();
                let [out, _] = self.across;
                axis.cross(&out) * cos - out * sin
            }
        }
    }

    fn track(&self, model: &BRepModel, edge: EdgeId) -> Option<Track> {
        const PIECES: usize = 64;
        let e = model.edges.get(edge)?;
        // About an axis a straight line is not one in the sheet.
        let straight = matches!(self.course, Course::Along { .. });
        let pieces = if straight && is_straight(model, edge, self.tol) {
            1
        } else {
            PIECES
        };
        (0..=pieces)
            .map(|i| {
                let p = e.evaluate(i as f64 / pieces as f64, &model.curves).ok()?;
                Some(self.place(p))
            })
            .collect()
    }

    /// What bounds `face` besides `edges`. A line the face meets itself in, as a
    /// cylinder's from rim to rim, bounds nothing.
    fn others(
        &self,
        model: &BRepModel,
        face: FaceId,
        edges: &[EdgeId],
    ) -> Option<Vec<(EdgeId, Track)>> {
        let all: Vec<EdgeId> = model
            .faces
            .get(face)?
            .all_loops()
            .into_iter()
            .filter_map(|l| model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied())
            .collect();
        all.iter()
            .filter(|&&e| !edges.contains(&e) && all.iter().filter(|&&o| o == e).count() == 1)
            .map(|&e| Some((e, self.track(model, e)?)))
            .collect()
    }

    /// Which way `face` goes from its boundary edges `edges`, one line at `at` in
    /// the sheet. `None` where the face is not straight that way.
    fn way_into(&self, model: &BRepModel, face: FaceId, edges: &[EdgeId], at: P) -> Option<P> {
        let (axis, centre, from_axis) = match self.course {
            Course::Along { .. } => {
                // The edge's own way: a rim may run against the one rounded.
                let edge = *edges.first()?;
                let e = model.edges.get(edge)?;
                let start = e.evaluate(0.0, &model.curves).ok()?;
                let along = e.evaluate(1.0, &model.curves).ok()? - start;
                let into = into_face(model, face, edge, along)?;
                return Some([into.dot(&self.across[0]), into.dot(&self.across[1])]);
            }
            Course::About {
                centre,
                axis,
                from_axis,
                ..
            } => (axis, centre, from_axis),
        };
        let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
        let any = surface.as_any();
        let near = self.tol.distance();
        let reach = from_axis + at[0];
        let aligned = |a: Vector3| a.cross(&axis).magnitude() * reach <= near;
        let on_axis = |p: Point3| {
            let d = p - centre;
            (d - axis * d.dot(&axis)).magnitude() <= near
        };
        let line = if let Some((on, way, _)) = straight_round(surface) {
            (aligned(way) && on_axis(on)).then_some([0.0, 1.0])?
        } else if let Some(c) = any.downcast_ref::<Cone>() {
            if !(aligned(c.axis) && on_axis(c.apex)) {
                return None;
            }
            let up = at[1] - (c.apex - centre).dot(&axis);
            let long = reach.hypot(up);
            [reach / long, up / long]
        } else {
            let plane = effective_plane(surface, &self.tol)?;
            aligned(plane.normal).then_some([1.0, 0.0])?
        };
        // All of the rest of its boundary beside the edge is on one side; a disc
        // has none, and goes to the axis.
        let beside = |s: f64| {
            let long = self.course.length();
            long.is_none_or(|long| s > near && s < long - near)
        };
        let mut ahead = Vec::new();
        for (_, track) in self.others(model, face, edges)? {
            let track = track.iter().filter(|(_, s)| beside(*s));
            ahead.extend(track.map(|(p, _)| dot(sub(*p, at), line)));
        }
        let most = ahead.iter().copied().fold(0.0, f64::max);
        let least = ahead.iter().copied().fold(0.0, f64::min);
        match (most > near, least < -near) {
            (true, false) => Some(line),
            (false, true) => Some(times(line, -1.0)),
            (false, false) if ahead.is_empty() && line[1] == 0.0 => Some([-1.0, 0.0]),
            _ => None,
        }
    }

    /// Whether nothing of `tracks` enters the strip `upto` wide along `way`,
    /// beside the whole edge.
    fn clear(&self, tracks: &[(EdgeId, Track)], way: P, upto: f64) -> bool {
        let whole = self.course.length().map_or([-1.0, 1.0], |l| [0.0, l]);
        self.clear_beside(tracks, way, upto, whole)
    }

    /// [`Self::clear`] from one place along the edge to another.
    fn clear_beside(&self, tracks: &[(EdgeId, Track)], way: P, upto: f64, span: [f64; 2]) -> bool {
        let near = self.tol.distance();
        let (from, to) = (span[0] + near, span[1] - near);
        if from >= to {
            return true;
        }
        // An arc's sheet is cut open behind it: no piece of a track goes across.
        let behind = match self.course {
            Course::About { from_axis, .. } => PI * from_axis,
            Course::Along { .. } => f64::INFINITY,
        };
        !tracks.iter().any(|(_, track)| {
            let pieces = track.windows(2);
            let mut pieces = pieces.filter(|pair| (pair[0].1 - pair[1].1).abs() < behind);
            pieces.any(|pair| {
                let end = |i: usize| [dot(pair[i].0, way), pair[i].1];
                enters([end(0), end(1)], [near, from], [upto - near, to])
            })
        })
    }

    /// The nearest edge of `tracks` that runs alongside the edge, how far off along
    /// `way`, and from where to where along it.
    fn rim(&self, model: &BRepModel, tracks: &[(EdgeId, Track)], way: P) -> Option<Rim> {
        let near = self.tol.distance();
        let alongside = |(edge, track): &(EdgeId, Track)| {
            let off = dot(track.first()?.0, way);
            let level = track
                .iter()
                .all(|(p, _)| (dot(*p, way) - off).abs() <= near);
            let (runs, span) = match self.course.length() {
                Some(length) => {
                    let least = track.iter().map(|t| t.1).fold(f64::INFINITY, f64::min);
                    let most = track.iter().map(|t| t.1).fold(f64::NEG_INFINITY, f64::max);
                    let span = [least.max(0.0), most.min(length)];
                    let straight = matches!(self.course, Course::Along { .. });
                    let runs = is_straight(model, *edge, self.tol) == straight;
                    (runs && span[1] - span[0] > near, span)
                }
                None => (model.edges.get(*edge)?.is_loop(), [0.0, 0.0]),
            };
            (level && runs && off > near).then_some(Rim {
                edge: *edge,
                off,
                span,
            })
        };
        tracks
            .iter()
            .filter_map(alongside)
            .min_by(|a, b| a.off.total_cmp(&b.off))
    }

    /// How much of the edge is not beside `rim`.
    fn alone(&self, rim: &Rim) -> f64 {
        let long = self.course.length();
        long.map_or(0.0, |long| long - (rim.span[1] - rim.span[0]))
    }

    /// The arc a face is in the sheet, if it is one.
    fn round(&self, model: &BRepModel, face: FaceId) -> Option<Round> {
        let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
        let near = self.tol.distance();
        match self.course {
            Course::Along { way, length } => {
                let (on, axis, radius) = straight_round(surface)?;
                let aligned = axis.cross(&way).magnitude() * length <= near;
                aligned.then(|| Round {
                    centre: self.place(on).0,
                    radius,
                })
            }
            Course::About {
                centre,
                axis,
                from_axis,
                ..
            } => {
                let any = surface.as_any();
                let from = |p: Point3| {
                    let d = p - centre;
                    let up = d.dot(&axis);
                    ((d - axis * up).magnitude() <= near).then_some(up)
                };
                let (up, out, radius) = if let Some(t) = any.downcast_ref::<Torus>() {
                    let aligned = t.axis.cross(&axis).magnitude() * t.major_radius <= near;
                    (
                        from(t.center).filter(|_| aligned)?,
                        t.major_radius,
                        t.minor_radius,
                    )
                } else {
                    let s = any.downcast_ref::<Sphere>()?;
                    (from(s.center)?, 0.0, s.radius)
                };
                Some(Round {
                    centre: [out - from_axis, up],
                    radius,
                })
            }
        }
    }

    /// Whether `face`, the arc `round`, goes from its edge `rim` at `at` as far as
    /// `to` beside all of the rim.
    fn reaches(
        &self,
        model: &BRepModel,
        (face, round): (FaceId, Round),
        rim: &Rim,
        at: P,
        to: P,
    ) -> Option<bool> {
        let near = self.tol.distance();
        let from = sub(at, round.centre);
        let upto = angle(from, sub(to, round.centre)) - near / round.radius;
        let cut = self.course.length().is_some();
        let ends = |s: f64| cut && (s <= rim.span[0] + near || s >= rim.span[1] - near);
        let others = self.others(model, face, &[rim.edge])?;
        let mut all = others.iter().flat_map(|(_, track)| track);
        Some(all.all(|(p, s)| ends(*s) || angle(from, sub(*p, round.centre)) >= upto))
    }
}

/// An edge alongside the one rounded.
struct Rim {
    edge: EdgeId,
    off: f64,
    /// From where to where along the edge it is beside it.
    span: [f64; 2],
}

/// Whether the line from `ends[0]` to `ends[1]` has a point inside the box.
fn enters(ends: [P; 2], low: P, high: P) -> bool {
    let (mut from, mut to) = (0.0_f64, 1.0_f64);
    for i in 0..2 {
        let (a, d) = (ends[0][i], ends[1][i] - ends[0][i]);
        if d == 0.0 {
            if a <= low[i] || a >= high[i] {
                return false;
            }
            continue;
        }
        let (s, t) = ((low[i] - a) / d, (high[i] - a) / d);
        from = from.max(s.min(t));
        to = to.min(s.max(t));
    }
    from < to
}

/// The section of a round that rides a rim, and where it goes.
struct Ride {
    sheet: Sheet,
    section: Outline,
    op: BooleanOp,
    /// The faces beside the edge, as they were.
    sides: [FaceId; 2],
    /// The angle between them, by its cosine, and where the section starts and
    /// ends on them: the same all along a chain.
    shape: [f64; 5],
    /// Where it does not simply end square with the edge.
    ends: Option<[run_on::End; 2]>,
    /// Whether another round meets it at an end.
    mitred: bool,
    /// Those made with it that take some of the same at a corner they share.
    crosses: [Option<usize>; 2],
}

/// What is filled or taken in the sheet: from the edge along the ledge to its rim,
/// along the earlier round there if there is one, along the ball to the wall, and
/// back.
#[derive(Clone, Copy)]
struct Outline {
    rim: P,
    earlier: Option<Round>,
    /// What the wall is round, if it is not straight.
    bent: Option<Round>,
    /// Where the new round ends: on the ledge's side, and on the wall.
    ends: [P; 2],
    ball: Round,
    /// How much of the section, swept, the part has nothing of.
    outside: f64,
    /// A chamfer: straight from end to end, and `ball` the circle about that line.
    flat: bool,
}

impl Outline {
    /// What the round, or the chamfer, is between its ends, from the one to the other.
    fn blend(&self, start: P, end: P) -> ProfileEdge {
        if self.flat {
            return ProfileEdge::Line { start, end };
        }
        self.ball.arc(start, end)
    }

    /// How far `p` is off that.
    fn off(&self, p: P) -> f64 {
        if self.flat {
            let [end, foot] = self.ends;
            let chord = sub(foot, end);
            return cross(chord, sub(p, end)).abs() / length(chord);
        }
        (length(sub(p, self.ball.centre)) - self.ball.radius).abs()
    }

    /// The outline, counterclockwise.
    fn region(&self) -> ProfileRegion {
        let Outline {
            rim,
            earlier,
            bent,
            ends: [end, foot],
            ..
        } = *self;
        let line = |start: P, end: P| ProfileEdge::Line { start, end };
        let zero = [0.0, 0.0];
        let ledge = (rim != zero).then_some(());
        let edges = if cross(end, foot) > 0.0 {
            let mut edges: Vec<ProfileEdge> = ledge.map(|()| line(zero, rim)).into_iter().collect();
            edges.extend(earlier.map(|e| e.arc(rim, end)));
            edges.push(self.blend(end, foot));
            edges.push(bent.map_or(line(foot, zero), |b| b.arc(foot, zero)));
            edges
        } else {
            let wall = bent.map_or(line(zero, foot), |b| b.arc(zero, foot));
            let mut edges = vec![wall, self.blend(foot, end)];
            edges.extend(earlier.map(|e| e.arc(end, rim)));
            edges.extend(ledge.map(|()| line(rim, zero)));
            edges
        };
        ProfileRegion {
            outer: ProfileLoop::Edges(edges),
            holes: Vec::new(),
        }
    }
}

impl Ride {
    fn plan(
        model: &BRepModel,
        solid: SolidId,
        edge: EdgeId,
        (radius, others): (f64, &[EdgeId]),
        tol: Tolerance,
    ) -> Option<Self> {
        let (a, b) = get_adjacent_faces(model, solid, edge).ok()?;
        let sheet = Sheet::of(model, edge, tol)?;
        if a == b || !ends_square(model, solid, (edge, others), [a, b], &sheet) {
            return None;
        }
        let cusp = [[a, b], [b, a]]
            .into_iter()
            .find_map(|sides| in_a_cusp(model, &sheet, edge, sides, run_on::Size::Ball(radius)));
        if let Some((section, op)) = cusp {
            return Some(Ride {
                sheet,
                section,
                op,
                sides: [a, b],
                shape: [0.0; 5],
                ends: None,
                mitred: false,
                crosses: [None; 2],
            });
        }
        let op = match classify_edge(model, edge).ok()?.dihedral_class()? {
            DihedralClass::Convex => BooleanOp::Difference,
            DihedralClass::Concave => BooleanOp::Union,
            DihedralClass::G1Smooth => return None,
        };
        let way = |face| sheet.way_into(model, face, &[edge], [0.0, 0.0]);
        let ways = [way(a)?, way(b)?];
        [(a, b, ways), (b, a, [ways[1], ways[0]])]
            .into_iter()
            .find_map(|(ledge, wall, [out, up])| {
                let near = tol.distance();
                let beside = sheet.others(model, ledge, &[edge])?;
                let rim = sheet.rim(model, &beside, out)?;
                let at = times(out, rim.off);
                let (c, d) = get_adjacent_faces(model, solid, rim.edge).ok()?;
                let beyond = if c == ledge { d } else { c };
                let earlier = sheet
                    .round(model, beyond)
                    .filter(|e| dot(sub(e.centre, at), out).abs() <= near);
                // One that comes just to the rim takes all of the ledge and goes no
                // farther, whatever is beyond.
                let just = (touches_at(radius, out, up)? - rim.off).abs() <= near;
                let met = earlier.filter(|_| just);
                let earlier = earlier.filter(|_| !just);
                let section = match earlier {
                    Some(earlier) => {
                        let (ball, ends) = rests_past(radius, rim.off, out, up, earlier, near)?;
                        if !sheet.reaches(model, (beyond, earlier), &rim, at, ends[0])? {
                            return None;
                        }
                        let alone = sheet.alone(&rim);
                        // Past an earlier round shorter than the edge what is cut
                        // runs on with the section it has beside it, and there is
                        // nothing of the part below the ledge there.
                        let below = if alone > near {
                            let deep = dot(ends[0], out);
                            let long = sheet.course.length()?;
                            let past = [[0.0, rim.span[0]], [rim.span[1], long]];
                            let clear = |s: [f64; 2]| sheet.clear_beside(&beside, out, deep, s);
                            if op != BooleanOp::Difference || !past.into_iter().all(clear) {
                                return None;
                            }
                            below_the_ledge(at, out, earlier, ball, ends[0])?
                        } else {
                            0.0
                        };
                        Outline {
                            rim: at,
                            earlier: Some(earlier),
                            bent: None,
                            ends,
                            ball,
                            outside: below * alone,
                            flat: false,
                        }
                    }
                    None => {
                        let (centre, height) = rests_on(radius, rim.off, out, up, near)?;
                        // The face beyond the rim goes away from the ball.
                        let away = match met {
                            // The round that starts there goes on the way of its bend.
                            Some(round) => sub(round.centre, at),
                            None => sheet.way_into(model, beyond, &[rim.edge], at)?,
                        };
                        if sheet.alone(&rim) > 2.0 * near || dot(away, sub(centre, at)) > near {
                            return None;
                        }
                        Outline {
                            rim: at,
                            earlier: None,
                            bent: None,
                            ends: [at, times(up, height)],
                            ball: Round { centre, radius },
                            outside: 0.0,
                            flat: false,
                        }
                    }
                };
                let height = dot(section.ends[1], up);
                if !sheet.clear(&beside, out, rim.off)
                    || !sheet.clear(
                        &sheet.others(model, wall, &[edge])?,
                        up,
                        height + 2.0 * near,
                    )
                {
                    return None;
                }
                if let Course::About { from_axis, .. } = sheet.course {
                    if from_axis + section.ball.centre[0] <= radius + near {
                        return None;
                    }
                }
                let [end, _] = section.ends;
                let shape = [dot(out, up), rim.off, dot(end, out), dot(end, up), height];
                Some((section, shape))
            })
            .map(|(section, shape)| Ride {
                sheet,
                section,
                op,
                sides: [a, b],
                shape,
                ends: None,
                mitred: false,
                crosses: [None; 2],
            })
    }

    /// The outline swept, sharing nothing with the part.
    fn body(&self, model: &mut BRepModel) -> OperationResult<SolidId> {
        let Sheet {
            origin,
            across: [u, v],
            course,
            tol,
        } = self.sheet;
        let outline = [self.section.region()];
        let past = self.ends.map_or([0.0; 2], |ends| ends.map(|e| e.past));
        // Its corners lie on the part's; it must not take them.
        let prior = model.begin_vertex_reuse_scope_with(HashSet::new());
        let made = match course {
            Course::Along { way, length } => extrude_profile_regions_checked(
                model,
                origin - way * past[0],
                u,
                v,
                &outline,
                length + past[0] + past[1],
                Some(way),
                tol,
            )
            .map(|(body, _)| body),
            Course::About {
                axis,
                from_axis,
                turn,
                ..
            } => whole_ring(model, &self.sheet, &self.section).and_then(|ring| match turn {
                Some(turn) if self.ends.is_none() => {
                    self.sector(model, ring, axis, from_axis, turn)
                }
                _ => Ok(ring),
            }),
        };
        let made = made.and_then(|body| match &self.ends {
            Some(ends) => run_on::cut_off(self, model, body, ends),
            None => Ok(body),
        });
        model.end_vertex_reuse_scope(prior);
        let made = made?;
        model.solid_pids.remove(&made);
        Ok(made)
    }

    /// The part of a whole `ring` of the section over the turn of the arc.
    fn sector(
        &self,
        model: &mut BRepModel,
        ring: SolidId,
        axis: Vector3,
        from_axis: f64,
        turn: f64,
    ) -> OperationResult<SolidId> {
        // Farther out and up than anything of the section.
        let size = self.section.ends.iter().map(|p| length(*p));
        let size = size.fold(length(self.section.rim), f64::max) + self.section.ball.radius;
        // Corners near enough together that the sides between them stay clear of it.
        let steps = (turn / (0.45 * PI)).ceil().max(2.0);
        let step = turn / steps;
        let far = 2.0 * (from_axis + size) / step.cos();
        let at = |k: usize| {
            let angle = step * k as f64;
            [far * angle.cos(), far * angle.sin()]
        };
        let mut corners: Vec<P> = (0..=steps as usize).map(at).collect();
        // Half a turn is cut by one flat face, not by two that meet at the axis.
        if (turn - PI).abs() * far > self.sheet.tol.distance() {
            corners.insert(0, [0.0, 0.0]);
        }
        let slice = [ProfileRegion {
            outer: ProfileLoop::Polygon(corners),
            holes: Vec::new(),
        }];
        let Sheet {
            origin,
            across: [out, _],
            tol,
            ..
        } = self.sheet;
        let (slice, _) = extrude_profile_regions_checked(
            model,
            origin - out * from_axis - axis * (2.0 * size),
            out,
            axis.cross(&out),
            &slice,
            4.0 * size,
            Some(axis),
            tol,
        )?;
        let op = BooleanOp::Intersection;
        let (sector, _) =
            boolean_step(model, ring, slice, op, unchecked(), false).map_err(failed)?;
        Ok(sector)
    }

    /// The face of the swept body the ball leaves.
    fn round_face(&self, model: &BRepModel, body: SolidId) -> Option<FaceId> {
        let mut faces = faces_of(model, body).into_iter();
        faces.find(|&f| left_by(model, &self.sheet, &self.section, f))
    }
}

/// Whether `face` is one the ball leaves on its course through the sheet, or a chamfer.
fn left_by(model: &BRepModel, sheet: &Sheet, section: &Outline, face: FaceId) -> bool {
    let near = sheet.tol.distance();
    let on = || {
        let face = model.faces.get(face)?;
        let loops = face.all_loops().into_iter();
        let edges = loops.filter_map(|l| model.loops.get(l));
        // The round's own curves at its ends, or the ring's circles:
        // all on the ball's course, and the flat faces' are not.
        let mut all = true;
        for e in edges.flat_map(|l| l.edges.iter().copied()) {
            for (p, _) in sheet.track(model, e)? {
                all &= section.off(p) <= near;
            }
        }
        let surface = model.surfaces.get(face.surface_id)?;
        Some(all && (section.flat || effective_plane(surface, &sheet.tol).is_none()))
    };
    on().unwrap_or(false)
}

/// The section turned once about the sheet's axis.
fn whole_ring(model: &mut BRepModel, sheet: &Sheet, section: &Outline) -> OperationResult<SolidId> {
    const SEGMENTS: u32 = 64;
    let Course::About {
        centre,
        axis,
        from_axis,
        turn,
    } = sheet.course
    else {
        return Err(failed("only a section about an axis makes a ring"));
    };
    let [out, _] = sheet.across;
    // An arc's starts across the axis from its middle, so that no seam comes near it.
    let u = match turn {
        Some(turn) => {
            let (sin, cos) = (0.5 * turn).sin_cos();
            -(out * cos + axis.cross(&out) * sin)
        }
        None => out,
    };
    revolve_profile_regions_strict(
        model,
        centre + u * from_axis,
        u,
        axis,
        &[section.region()],
        [-from_axis, 0.0],
        [0.0, 1.0],
        TAU,
        SEGMENTS,
        sheet.tol,
    )
}

/// How far along a flat ledge, going `out`, the ball of `radius` touches it that also
/// touches the wall going `up`.
fn touches_at(radius: f64, out: P, up: P) -> Option<f64> {
    let (cos, sin) = (dot(out, up), cross(out, up).abs());
    (sin > f64::EPSILON.sqrt()).then(|| radius * (1.0 + cos) / sin)
}

/// Where the ball of `radius` rests that touches the wall, going `up`, and the
/// rim `wide` off going `out`: its centre, and how far up the wall it touches.
/// `None` where it would touch the ledge short of the rim, or cannot reach both.
fn rests_on(radius: f64, wide: f64, out: P, up: P, near: f64) -> Option<(P, f64)> {
    let cos = dot(out, up);
    // Square to the wall, to the side the ledge is on.
    let square = sub(out, times(up, cos));
    let sin = square[0].hypot(square[1]);
    if sin <= f64::EPSILON.sqrt() {
        return None;
    }
    let square = times(square, 1.0 / sin);
    let touches = touches_at(radius, out, up)?;
    let (along, off) = (wide * cos, wide * sin);
    if wide >= touches + near || off >= 2.0 * radius {
        return None;
    }
    let height = along + (radius * radius - (radius - off).powi(2)).sqrt();
    let centre = [
        height * up[0] + radius * square[0],
        height * up[1] + radius * square[1],
    ];
    (height > near).then_some((centre, height))
}

/// Where the ball of `radius` rests whose ledge, `wide` going `out`, runs on
/// smoothly into the arc `earlier`: the ball, and where the round it leaves ends
/// on that side and on the wall going `up`.
fn rests_past(
    radius: f64,
    wide: f64,
    out: P,
    up: P,
    earlier: Round,
    near: f64,
) -> Option<(Round, [P; 2])> {
    let cos = dot(out, up);
    // Square to the wall, to the ledge's side, and to the ledge, to the wall's.
    let square = sub(out, times(up, cos));
    let above = sub(up, times(out, cos));
    let sin = length(square);
    if sin <= f64::EPSILON.sqrt() {
        return None;
    }
    let (square, above) = (times(square, 1.0 / sin), times(above, 1.0 / sin));
    let touches = touches_at(radius, out, up)?;
    if wide >= touches - near {
        return None;
    }
    let at = times(out, wide);
    let Round {
        centre: bend,
        radius: own,
    } = earlier;
    if dot(sub(bend, at), above) < 0.0 {
        // Rolled over onto it, as far up the wall as leaves it `radius` off both.
        let from = sub(times(square, radius), bend);
        let half = dot(from, up);
        let apart = own + radius;
        let root = half * half - dot(from, from) + apart * apart;
        let height = -half + (root >= 0.0).then(|| root.sqrt())?;
        let centre = add(times(up, height), times(square, radius));
        let end = add(bend, times(sub(centre, bend), own / apart));
        let ahead = dot(sub(end, at), out) > near && height > near;
        return ahead.then_some((Round { centre, radius }, [end, times(up, height)]));
    }
    // Where the ledge going straight on would have it: the two arcs cross between
    // the rim and where it would touch.
    let centre = add(times(out, touches), times(above, radius));
    let between = sub(bend, centre);
    let apart = length(between);
    let along = (apart * apart + radius * radius - own * own) / (2.0 * apart);
    let half = radius * radius - along * along;
    if apart <= near || half <= 0.0 {
        return None;
    }
    let way = times(between, 1.0 / apart);
    let middle = add(centre, times(way, along));
    let aside = times([-way[1], way[0]], half.sqrt());
    let end = [add(middle, aside), sub(middle, aside)]
        .into_iter()
        .min_by(|a, b| dot(*a, above).total_cmp(&dot(*b, above)))?;
    let along = dot(end, out);
    let crosses = along > wide + near && along < touches - near;
    crosses.then_some((Round { centre, radius }, [end, times(up, touches)]))
}

/// The ball between the flat face `wall` and the round one `other` that starts along it
/// at `edge`, or the chamfer there, and whether it takes or fills what is before it.
fn in_a_cusp(
    model: &BRepModel,
    sheet: &Sheet,
    edge: EdgeId,
    [wall, other]: [FaceId; 2],
    size: run_on::Size,
) -> Option<(Outline, BooleanOp)> {
    let near = sheet.tol.distance();
    let Course::Along { length: long, .. } = sheet.course else {
        return None;
    };
    let plane = effective_plane(
        model.surfaces.get(model.faces.get(wall)?.surface_id)?,
        &sheet.tol,
    )?;
    let zero = [0.0, 0.0];
    let up = sheet.way_into(model, wall, &[edge], zero)?;
    let bend = sheet.round(model, other)?;
    let own = bend.radius;
    if (length(bend.centre) - own).abs() > near || dot(bend.centre, up).abs() > near {
        return None;
    }
    // Both go the same way from the edge.
    let beside = sheet.others(model, other, &[edge])?;
    let ahead = beside.iter().flat_map(|(_, track)| track);
    let ahead: Vec<f64> = ahead.map(|(p, _)| dot(*p, up)).collect();
    if ahead.iter().any(|d| *d < -near) || ahead.iter().all(|d| *d <= near) {
        return None;
    }
    let square = times(bend.centre, 1.0 / own);
    let (height, end, ball, flat) = match size {
        run_on::Size::Ball(radius) => {
            let height = 2.0 * (own * radius).sqrt();
            let centre = add(times(up, height), times(square, radius));
            let to = times(sub(centre, bend.centre), own / (own + radius));
            let ball = Round { centre, radius };
            (height, add(bend.centre, to), ball, false)
        }
        run_on::Size::Back([d, other]) => {
            if d != other {
                return None;
            }
            let half = d / (2.0 * own);
            if half >= 0.5 {
                return None;
            }
            let (sin, cos) = (2.0 * half.asin()).sin_cos();
            let end = add(times(up, own * sin), times(square, own * (1.0 - cos)));
            let chord = sub(times(up, d), end);
            let ball = Round {
                centre: add(end, times(chord, 0.5)),
                radius: 0.5 * length(chord),
            };
            (d, end, ball, true)
        }
    };
    let rim = Rim {
        edge,
        off: 0.0,
        span: [0.0, long],
    };
    let wide = height + 2.0 * near;
    if !sheet.reaches(model, (other, bend), &rim, zero, end)?
        || !sheet.clear(&sheet.others(model, wall, &[edge])?, up, wide)
    {
        return None;
    }
    let out = plane.normal * model.faces.get(wall)?.orientation.sign();
    let out = [out.dot(&sheet.across[0]), out.dot(&sheet.across[1])];
    let op = if dot(out, square) < 0.0 {
        BooleanOp::Difference
    } else {
        BooleanOp::Union
    };
    let section = Outline {
        rim: zero,
        earlier: Some(bend),
        bent: None,
        ends: [end, times(up, height)],
        ball,
        outside: 0.0,
        flat,
    };
    Some((section, op))
}

/// A chamfer of `size` along an edge whose faces start along each other, between flat
/// faces square to it.
fn cusp_bevel(
    model: &BRepModel,
    solid: SolidId,
    edge: EdgeId,
    size: run_on::Size,
    tol: Tolerance,
) -> Option<Ride> {
    let (a, b) = get_adjacent_faces(model, solid, edge).ok()?;
    let sheet = Sheet::of(model, edge, tol)?;
    if a == b || !ends_square(model, solid, (edge, &[]), [a, b], &sheet) {
        return None;
    }
    let (section, op) = [[a, b], [b, a]]
        .into_iter()
        .find_map(|sides| in_a_cusp(model, &sheet, edge, sides, size))?;
    Some(Ride {
        sheet,
        section,
        op,
        sides: [a, b],
        shape: [0.0; 5],
        ends: None,
        mitred: false,
        crosses: [None; 2],
    })
}

/// How much of a section that ends at `end` on the round `earlier`, bending away
/// from the ledge at its rim `at`, is on that side of the ledge.
fn below_the_ledge(at: P, out: P, earlier: Round, ball: Round, end: P) -> Option<f64> {
    // Where the ball goes through the ledge, on the rim's side of its middle.
    let to = sub(ball.centre, at);
    let along = dot(to, out);
    let off = cross(out, to);
    let half = ball.radius * ball.radius - off * off;
    let through = add(at, times(out, along - (half > 0.0).then(|| half.sqrt())?));
    let whole = 0.5 * cross(sub(end, at), sub(through, at)).abs();
    Some(whole - earlier.segment(at, end) - ball.segment(through, end))
}

/// Whether an edge ends on flat faces square to it, or goes on smoothly into one of
/// `others`; a closed one has no ends.
fn ends_square(
    model: &BRepModel,
    solid: SolidId,
    (edge, others): (EdgeId, &[EdgeId]),
    sides: [FaceId; 2],
    sheet: &Sheet,
) -> bool {
    let Some(length) = sheet.course.length() else {
        return true;
    };
    let Some(e) = model.edges.get(edge) else {
        return false;
    };
    // The way the edge goes at each end, and the ends that nothing goes on from.
    let mut ends = Vec::new();
    for (vertex, t) in [(e.start_vertex, 0.0), (e.end_vertex, 1.0)] {
        let way = |id: EdgeId, t: f64| {
            let e = model.edges.get(id)?;
            e.tangent_at(t, &model.curves).ok()?.normalize().ok()
        };
        let Some(own) = way(edge, t) else {
            return false;
        };
        let goes_on = |&other: &EdgeId| {
            let Some(o) = model.edges.get(other).filter(|_| other != edge) else {
                return false;
            };
            let t = if o.start_vertex == vertex {
                0.0
            } else if o.end_vertex == vertex {
                1.0
            } else {
                return false;
            };
            way(other, t).is_some_and(|w| w.cross(&own).magnitude() <= sheet.tol.angle())
        };
        if !others.iter().any(goes_on) {
            ends.push((vertex, own));
        }
    }
    let edges_of = |face: &Face| -> Vec<EdgeId> {
        let loops = face.all_loops().into_iter();
        let loops = loops.filter_map(|l| model.loops.get(l));
        loops.flat_map(|l| l.edges.iter().copied()).collect()
    };
    let faces: Vec<&Face> = faces_of(model, solid)
        .into_iter()
        .filter(|f| !sides.contains(f))
        .filter_map(|f| model.faces.get(f))
        .collect();
    ends.into_iter().all(|(vertex, way)| {
        let meets = |face: &&&Face| {
            let edges = edges_of(face).into_iter();
            let mut edges = edges.filter_map(|e| model.edges.get(e));
            edges.any(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        };
        faces.iter().filter(meets).all(|f| {
            let surface = model.surfaces.get(f.surface_id);
            let plane = surface.and_then(|s| effective_plane(s, &sheet.tol));
            plane.is_some_and(|p| p.normal.cross(&way).magnitude() * length <= sheet.tol.distance())
        })
    })
}

/// The boolean's own options, for parts that need no looking at first.
fn unchecked() -> BooleanOptions {
    BooleanOptions {
        common: CommonOptions {
            validate_before: false,
            ..CommonOptions::default()
        },
        ..BooleanOptions::default()
    }
}

fn failed(why: impl std::fmt::Display) -> OperationError {
    OperationError::InvalidGeometry(format!("a round along a rim: {why}"))
}

/// The round `options` asks for on `edges`, riding the rim of a face too narrow for
/// it. `None`, and the model as it was, where there is no such rim or the result
/// does not check.
pub(super) fn ride(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Result<FilletReport, Option<OperationError>> {
    let courses = courses(model, solid, edges, options).ok_or(None)?;
    for edges in &courses {
        let ridden = one_radius(edges, options)
            .and_then(|radius| Some((radius, plans(model, solid, edges, radius, options)?)));
        if let Some((radius, plans)) = ridden {
            let radii = vec![radius; edges.len()];
            if let Some(made) = tried(model, solid, edges, &plans, &radii, options) {
                return Ok(made);
            }
        }
    }
    let mut past = None;
    let edges = courses.last().ok_or(None)?;
    run_past(model, solid, edges, options, &mut past).ok_or_else(|| {
        let (edge, face) = past?;
        let radius = radius_of(edge, options)?;
        Some(OperationError::InvalidGeometry(format!(
            "a round of {radius} on edge {edge} is too large: its ball goes round without \
             coming to face {face}, where the edge ends"
        )))
    })
}

/// Whether `edges` are all of those at a corner where three raised and three hollow
/// ones meet: what is asked for there is one smooth corner, not rounds that end sharp.
fn corner_of_both(model: &BRepModel, solid: SolidId, edges: &[EdgeId]) -> bool {
    let mut at: HashMap<VertexId, [usize; 2]> = HashMap::new();
    for &edge in edges {
        let class = classify_edge(model, edge)
            .ok()
            .and_then(|k| k.dihedral_class());
        let kind = match class {
            Some(DihedralClass::Convex) => 0,
            Some(DihedralClass::Concave) => 1,
            _ => continue,
        };
        if let Some(e) = model.edges.get(edge).filter(|e| !e.is_loop()) {
            for vertex in [e.start_vertex, e.end_vertex] {
                at.entry(vertex).or_default()[kind] += 1;
            }
        }
    }
    at.into_iter()
        .any(|(vertex, kinds)| kinds == [3, 3] && run_on::faces_at(model, solid, vertex).len() == 6)
}

/// Rounds each of `edges` by itself past its own ends, but for a corner of two.
fn run_past(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    past: &mut Option<(EdgeId, FaceId)>,
) -> Option<FilletReport> {
    let tol = options.common.tolerance;
    if corner_of_both(model, solid, edges) {
        return run_on::no(
            "a corner where three raised and three hollow edges meet has a shape of its own",
        );
    }
    let runs = run_on::runs(model, solid, edges, tol)?;
    let mut radii = Vec::new();
    for run in &runs {
        let own: Vec<EdgeId> = run.asked(edges);
        radii.push(one_radius(&own, options)?);
    }
    let mut plans = Vec::new();
    for (run, &radius) in runs.iter().zip(&radii) {
        let size = run_on::Size::Ball(radius);
        plans.push(run_on::plan(model, solid, run, size, tol, past)?);
    }
    let wanted = options.mixed_corner != MixedCornerShape::Refuse;
    run_on::mitre(model, &runs, &mut plans, wanted)?;
    let edges: Vec<EdgeId> = runs.iter().filter_map(run_on::Run::first).collect();
    tried(model, solid, &edges, &plans, &radii, options)
}

/// [`build`], with the model as it was where that fails.
fn tried(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    plans: &[Ride],
    radii: &[f64],
    options: &FilletOptions,
) -> Option<FilletReport> {
    lifecycle::with_rollback(model, |model| {
        build(model, solid, edges, plans, radii, options)
    })
    .map_err(|e| tracing::debug!(target: "geometry_engine::blend", "edges {edges:?}: {e}"))
    .ok()
}

/// A refusal that names the largest round its two faces hold, with the largest that
/// rides a rim beyond them where that is larger: a trial of it is made and undone.
pub(super) fn or_largest(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    refusal: OperationError,
) -> OperationError {
    let why = match &refusal {
        OperationError::InvalidGeometry(why) => why.clone(),
        OperationError::BlendFailed(_) => refusal.to_string(),
        _ => return refusal,
    };
    if !why.contains("just under ") {
        return refusal;
    }
    let courses = courses(model, solid, edges, options).unwrap_or_default();
    let named = courses.iter().find_map(|edges| {
        let asked = one_radius(edges, options)?;
        let fits = |r: f64| plans(model, solid, edges, r, options).is_some();
        // Downwards, a fifth at a time, and then between the last two.
        let mut not = asked;
        let mut largest = (1..=40).map(|k| asked * 0.8_f64.powi(k)).find(|&r| {
            let fits = fits(r);
            if !fits {
                not = r;
            }
            fits
        })?;
        while not - largest > 1e-6 * largest {
            let middle = 0.5 * (largest + not);
            if fits(middle) {
                largest = middle;
            } else {
                not = middle;
            }
        }
        let mut builds = |size: f64| {
            let Some(plans) = plans(model, solid, edges, size, options) else {
                return false;
            };
            let mut made = false;
            let undone: OperationResult<()> = lifecycle::with_rollback(model, |model| {
                let radii = vec![size; edges.len()];
                let trial = build(model, solid, edges, &plans, &radii, options);
                if let Err(e) = &trial {
                    tracing::debug!(target: "geometry_engine::blend", "a trial of {size}: {e}");
                }
                made = trial.is_ok();
                Err(failed("a trial"))
            });
            made && undone.is_err()
        };
        if builds(0.999 * largest) {
            return Some(rounded_down(largest));
        }
        // There is room for it, but it is not made so near the limit: one that is.
        let less = [0.99, 0.97, 0.9].map(|part| part * largest);
        let less = less.into_iter().find(|&size| builds(size));
        less.map(rounded_down)
    });
    match named {
        Some(radius) => OperationError::InvalidGeometry(format!(
            "{why}, or riding the rim beyond, just under {radius}"
        )),
        None => refusal,
    }
}

/// The edges to try together: the one asked for by itself, and all that they go on
/// into. `None` where a round of this kind rides nothing.
fn courses(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Option<Vec<Vec<EdgeId>>> {
    let all = plain_course(model, solid, edges, options)?;
    let mut courses = Vec::new();
    if edges.len() == 1 {
        courses.push(edges.to_vec());
    }
    let all = of_one_way(model, edges, all);
    if all.len() > 1 {
        courses.push(all);
    }
    Some(courses)
}

/// The edges asked for and all that they go on into. `None` for a round of a kind that is
/// made on them only where nothing is in its way.
pub(super) fn plain_course(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Option<Vec<EdgeId>> {
    let plain = options.section == Section::Circular
        && options.reach.is_none()
        // Set back from a corner of the edges asked for; one by itself has none.
        && (options.setback.is_none() || apart(model, edges))
        && options.partial_corner_vertices.is_empty();
    if !(options.ride_rims && plain) {
        return None;
    }
    followed(model, solid, edges, options)
}

/// The edges asked for and all that they go on into, whatever is made on them.
pub(super) fn followed(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Option<Vec<EdgeId>> {
    let mode = options.propagation;
    let mut all = propagate_edge_selection(model, edges.to_vec(), mode).ok()?;
    let mut seen = HashSet::new();
    // What the edges go on into is looked for in all of the model.
    all.retain(|e| {
        let here = edges.contains(e) || get_adjacent_faces(model, solid, *e).is_ok();
        here && seen.insert(*e)
    });
    Some(all)
}

/// Whether no two of `edges` meet.
fn apart(model: &BRepModel, edges: &[EdgeId]) -> bool {
    let mut corners = HashSet::new();
    let ends = edges.iter().filter_map(|e| model.edges.get(*e));
    ends.filter(|e| !e.is_loop())
        .all(|e| corners.insert(e.start_vertex) && corners.insert(e.end_vertex))
}

/// `all` that `edges` go on into without the corner they round turning the other way:
/// where it does, the round of one ends.
pub(super) fn of_one_way(model: &BRepModel, edges: &[EdgeId], all: Vec<EdgeId>) -> Vec<EdgeId> {
    let way = |e: EdgeId| {
        let kind = classify_edge(model, e).ok()?;
        kind.dihedral_class()
    };
    let ends = |e: EdgeId| model.edges.get(e).map(|e| [e.start_vertex, e.end_vertex]);
    let mut kept = edges.to_vec();
    let mut next = 0;
    while let Some(&from) = kept.get(next) {
        next += 1;
        let (own, Some(at)) = (way(from), ends(from)) else {
            continue;
        };
        for &e in &all {
            let on = ends(e).is_some_and(|ends| ends.iter().any(|v| at.contains(v)));
            if on && !kept.contains(&e) && way(e) == own {
                kept.push(e);
            }
        }
    }
    all.into_iter().filter(|e| kept.contains(e)).collect()
}

/// The one radius asked for on `edge`.
fn radius_of(edge: EdgeId, options: &FilletOptions) -> Option<f64> {
    let radius = match &options.fillet_type {
        FilletType::Constant(r) => Some(*r),
        FilletType::PerEdgeConstant(radii) => radii.get(&edge).copied(),
        _ => None,
    };
    radius.filter(|r| r.is_finite() && *r > 0.0)
}

/// The radius asked for on every one of `edges`, if it is the same.
pub(super) fn one_radius(edges: &[EdgeId], options: &FilletOptions) -> Option<f64> {
    let radius = radius_of(*edges.first()?, options)?;
    let mut all = edges.iter();
    all.all(|e| radius_of(*e, options) == Some(radius))
        .then_some(radius)
}

/// How a round of `radius` rides on each of `edges`, each going on into the next with
/// the same section.
fn plans(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    radius: f64,
    options: &FilletOptions,
) -> Option<Vec<Ride>> {
    let tol = options.common.tolerance;
    let plan = |&edge: &EdgeId| Ride::plan(model, solid, edge, (radius, edges), tol);
    let plans: Vec<Ride> = edges.iter().map(plan).collect::<Option<_>>()?;
    let first = plans.first()?;
    let alike = |p: &Ride| {
        let mut sizes = p.shape.iter().zip(&first.shape);
        p.op == first.op && sizes.all(|(a, b)| (a - b).abs() <= tol.distance())
    };
    plans.iter().all(alike).then_some(plans)
}

fn build(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    plans: &[Ride],
    radii: &[f64],
    options: &FilletOptions,
) -> OperationResult<FilletReport> {
    let edge_pids: Vec<_> = edges.iter().map(|&e| edge_pid_value(model, e)).collect();
    let made = joined(model, solid, edges, plans, BlendKind::Fillet)?;
    let given = radii.iter().map(|r| serde_json::json!(r)).collect();
    record_rounds(model, solid, (edges, edge_pids), given, options, &made);
    Ok(FilletReport {
        faces: made,
        built_edges: edges.to_vec(),
        skipped_edges: Vec::new(),
        deviation: None,
    })
}

/// Records the rounds of `radii`, as [`super::fillet::radius_record`] writes them, made on `edges`, whose names were taken before they went.
pub(super) fn record_rounds(
    model: &mut BRepModel,
    solid: SolidId,
    (edges, edge_pids): (&[EdgeId], Vec<serde_json::Value>),
    radii: Vec<serde_json::Value>,
    options: &FilletOptions,
    made: &[FaceId],
) {
    let numbers: Option<Vec<f64>> = radii.iter().map(serde_json::Value::as_f64).collect();
    let radius = numbers.as_ref().and_then(|all| all.first().copied());
    let alike = radius.is_some() && radii.windows(2).all(|r| r[0] == r[1]);
    let fillet_type = match (radius, numbers) {
        (Some(radius), _) if alike => FilletType::Constant(radius),
        (_, Some(all)) => FilletType::PerEdgeConstant(edges.iter().copied().zip(all).collect()),
        // One that changes along its edge, as it was asked for.
        (_, None) => options.fillet_type.clone(),
    };
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new("fillet_edges")
            .with_parameters(serde_json::json!({
                "solid_id": solid,
                "fillet_type": format!("{fillet_type:?}"),
                "radius": radius,
                "edge_radii": (!alike).then_some(radii),
                "section": options.section.name(),
                "rho": options.section.rho(),
                "center_radius": options.section.center_radius(),
                "reach": options.reach,
                "setback": options.setback,
                "propagation": format!("{:?}", options.propagation),
                "graceful_corner_skip": options.graceful_corner_skip,
                "mixed_corner": options.mixed_corner.name(),
                "ride_rims": true,
                "holds_freeform": options.holds_freeform,
                "edge_pids": edge_pids,
                "skipped_edges": [],
            }))
            .with_input_solids([solid as u64])
            .with_input_edges(edges.iter().map(|&e| e as u64))
            .with_output_solids([solid as u64])
            .with_output_faces(made.iter().map(|&f| f as u64)),
    );
}

/// The chamfers `options` asks for on `edges`, running on past their ends, where their
/// distances are given. `None`, and the model as it was, where they do not or the result
/// does not check. One cut back unevenly is done by itself: the edges it goes on into do
/// not say which of their faces is the first.
pub(super) fn bevel(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> Option<Vec<FaceId>> {
    let tol = options.common.tolerance;
    let given = |e: EdgeId| options.chamfer_type.both_distances(e);
    let uneven = edges.iter().any(|&e| given(e).is_some_and(|[d, e]| d != e));
    if uneven && edges.len() > 1 {
        return None;
    }
    let runs = run_on::runs(model, solid, edges, tol)?;
    let mut distances = Vec::new();
    for run in &runs {
        let own: Option<Vec<[f64; 2]>> = run.asked(edges).iter().map(|&e| given(e)).collect();
        let own = own?;
        let first = *own.first()?;
        own.iter().all(|d| *d == first).then_some(())?;
        distances.push(first);
    }
    let edges: Vec<EdgeId> = runs.iter().filter_map(run_on::Run::first).collect();
    let edges = &edges[..];
    if edges.is_empty() {
        return None;
    }
    let sided = sided_edges(model, solid, edges, options).ok()?;
    let mut sizes = Vec::new();
    for ((&edge, &first), &[d, e]) in edges.iter().zip(&sided.first_faces).zip(&distances) {
        let (a, _) = get_adjacent_faces(model, solid, edge).ok()?;
        sizes.push(run_on::Size::Back(if first == a { [d, e] } else { [e, d] }));
    }
    let plans = runs.iter().zip(sizes).map(|(run, size)| {
        run_on::plan(model, solid, run, size, tol, &mut None)
            .or_else(|| cusp_bevel(model, solid, run.first()?, size, tol))
    });
    let mut plans: Vec<Ride> = plans.collect::<Option<_>>()?;
    run_on::mitre(model, &runs, &mut plans, true)?;
    lifecycle::with_rollback(model, |model| {
        let edge_pids: Vec<_> = edges.iter().map(|&e| edge_pid_value(model, e)).collect();
        let made = joined(model, solid, edges, &plans, BlendKind::Chamfer)?;
        record_bevels(model, solid, (edges, edge_pids), &distances, &sided, &made);
        Ok(made)
    })
    .map_err(|e| tracing::debug!(target: "geometry_engine::blend", "edges {edges:?}: {e}"))
    .ok()
}

/// Records the bevels made on `edges`, whose names were taken before they went, `distances`
/// back along the first and the second face of each, as `sided` has them.
pub(super) fn record_bevels(
    model: &mut BRepModel,
    solid: SolidId,
    (edges, edge_pids): (&[EdgeId], Vec<serde_json::Value>),
    distances: &[[f64; 2]],
    sided: &SidedEdges,
    made: &[FaceId],
) {
    let uneven = distances.iter().any(|[d, e]| d != e);
    let alike = distances.windows(2).all(|d| d[0] == d[1]);
    let one = distances.first().copied().filter(|_| alike);
    let own: Vec<f64> = distances.iter().map(|[d, _]| *d).collect();
    let kind = match one {
        Some([d, e]) if d != e => ChamferType::TwoDistances(d, e),
        Some([d, _]) => ChamferType::EqualDistance(d),
        None => {
            let own = edges.iter().copied().zip(own.iter().copied());
            ChamferType::PerEdge(own.collect())
        }
    };
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new("chamfer_edges")
            .with_parameters(serde_json::json!({
                "solid_id": solid,
                "chamfer_type": format!("{kind:?}"),
                "distance1": one.map(|[d, _]| d),
                "distance2": one.map(|[_, e]| e),
                "edge_distances": one.is_none().then_some(own),
                "first_faces": uneven.then_some(&sided.first_faces),
                "first_face_pids": uneven.then_some(&sided.first_face_pids),
                "symmetric": !uneven,
                "propagation": "None",
                "join_corners": true,
                "holds_freeform": true,
                "edge_pids": edge_pids,
            }))
            .with_input_solids([solid as u64])
            .with_input_edges(edges.iter().map(|&e| e as u64))
            .with_output_solids([solid as u64])
            .with_output_faces(made.iter().map(|&f| f as u64)),
    );
}

/// Whether two alongside each other come together on a flat face between them: no ball
/// of theirs fits there, however little of it both would change.
fn face_each_other(model: &BRepModel, plans: &[Ride]) -> bool {
    // Where one is on `face`: its edge, the way it goes, how far, and how far it comes
    // over the face.
    let on = |ride: &Ride, face: FaceId| {
        let Course::Along { way, length } = ride.sheet.course else {
            return None;
        };
        let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
        effective_plane(surface, &ride.sheet.tol)?;
        let i = ride.sides.iter().position(|&side| side == face)?;
        let edge = ride.sheet.lift([0.0; 2], 0.0);
        let over = ride.sheet.lift(ride.section.ends[i], 0.0) - edge;
        Some((edge, way, length, over))
    };
    let facing = |one: &Ride, other: &Ride, face: FaceId| {
        let ((p, way, long, a), (q, back, far, b)) = on(one, face).zip(on(other, face))?;
        let near = one.sheet.tol.distance();
        if way.cross(&back).magnitude() * long.max(far) > near || a.dot(&b) >= 0.0 {
            return None;
        }
        let from = (q - p).dot(&way);
        let to = from + far * way.dot(&back);
        let beside = from.min(to) < long - near && from.max(to) > near;
        let gap = (q - p) - way * from;
        let toward = gap.dot(&a) > 0.0;
        Some(beside && toward && gap.magnitude() < a.magnitude() + b.magnitude() - near)
    };
    plans.iter().enumerate().any(|(i, one)| {
        let mut others = plans.iter().skip(i + 1);
        others.any(|other| {
            let mut sides = one.sides.iter();
            sides.any(|&face| facing(one, other, face) == Some(true))
        })
    })
}

/// Joins what `plans` lays out for `edges` to the part, one after the other, and marks
/// the faces they leave. The call records itself.
fn joined(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    plans: &[Ride],
    kind: BlendKind,
) -> OperationResult<Vec<FaceId>> {
    let rolls: Vec<PersistentId> = plans
        .iter()
        .map(|plan| {
            let [a, b] = plan.sides;
            let source_edge_pid = model.blend_edge_source_pid(a, b);
            let (call, role) = match kind {
                BlendKind::Fillet => ("fillet_edges", Role::FilletRoll { source_edge_pid }),
                BlendKind::Chamfer => ("chamfer_edges", Role::ChamferBevel { source_edge_pid }),
            };
            PersistentId::derive(&[source_edge_pid], call, &role)
        })
        .collect();
    if face_each_other(model, plans) {
        return Err(failed(
            "two of them do not fit side by side on the face between them",
        ));
    }
    // Only this call is recorded, not the steps it is made of. The name its
    // event goes by is taken first, so that a replay numbers alike.
    model.next_root_seed("rim_ride");
    let recorder = model.attach_recorder(None);
    let joined = swept_apart(model, solid, plans).and_then(|swept| {
        let mut pieces = HashMap::new();
        let mut each = plans.iter().zip(swept).zip(&rolls);
        each.try_for_each(|((plan, swept), &roll)| {
            join(model, solid, (plan, swept), roll, &rolls, &mut pieces).map(|_| ())
        })
    });
    model.attach_recorder(recorder);
    joined?;

    // A later piece gives the faces of the earlier ones new ids, not new names.
    let faces = faces_of(model, solid);
    let made: Vec<FaceId> = rolls
        .iter()
        .map(|&roll| {
            let named = |f: &&FaceId| model.face_pid(**f) == Some(roll);
            let face = faces.iter().find(named).copied();
            face.ok_or_else(|| failed("a round is not on the result"))
        })
        .collect::<OperationResult<_>>()?;
    if let Some(s) = model.solids.get_mut(solid) {
        for (&edge, &face) in edges.iter().zip(&made) {
            s.record_blended_edge(edge, kind);
            s.record_blend_face(face, kind);
        }
    }
    let by = match kind {
        BlendKind::Fillet => crate::primitives::provenance::OperationKind::Fillet,
        BlendKind::Chamfer => crate::primitives::provenance::OperationKind::Chamfer,
    };
    model.set_solid_provenance(solid, by, Vec::new());
    Ok(made)
}

/// A solid of the same shells as `solid`, for a boolean to use up.
fn stand_in_for(model: &mut BRepModel, solid: SolidId) -> OperationResult<SolidId> {
    let owner = model
        .solids
        .get(solid)
        .ok_or_else(|| failed("the part is missing"))?;
    let mut stand_in = Solid::new(0, owner.outer_shell);
    stand_in.inner_shells = owner.inner_shells.clone();
    stand_in.peer_shells = owner.peer_shells.clone();
    Ok(model.solids.add(stand_in))
}

/// The swept section of a plan: how much it is, and how much of it is in the part.
struct Swept {
    body: SolidId,
    volume: f64,
    /// Of that, only what no earlier one that shares a corner with it takes.
    shared: f64,
}

/// What each of `plans` sweeps, measured on the part as it is before any of them: one
/// that then changes it by less than by itself runs over another.
fn swept_apart(
    model: &mut BRepModel,
    solid: SolidId,
    plans: &[Ride],
) -> OperationResult<Vec<Swept>> {
    let mut all: Vec<Swept> = Vec::with_capacity(plans.len());
    for plan in plans {
        let body = plan.body(model)?;
        let volume = measured(model, body)?;
        let before = plan.crosses.into_iter().flatten();
        let before: Vec<SolidId> = before.filter_map(|i| all.get(i).map(|s| s.body)).collect();
        let shared = match plan.ends {
            Some(_) => run_on::left_by(model, solid, body, &before),
            None => Ok(0.0),
        }?;
        all.push(Swept {
            body,
            volume,
            shared,
        });
    }
    Ok(all)
}

fn measured(model: &mut BRepModel, solid: SolidId) -> OperationResult<f64> {
    model
        .calculate_solid_volume(solid)
        .ok_or_else(|| failed("a volume cannot be measured"))
}

/// Joins the swept section to `solid`, or cuts it from it. The solid keeps its
/// id, and its faces the names a round leaves them: a corner's piece of another
/// round that one's, of `rolls`. A ring comes in two where a chart cuts it: the names of
/// the second are kept in `pieces` for the joins after, each with its round's. Returned:
/// the round.
fn join(
    model: &mut BRepModel,
    solid: SolidId,
    (plan, swept): (&Ride, Swept),
    roll: PersistentId,
    rolls: &[PersistentId],
    pieces: &mut HashMap<PersistentId, PersistentId>,
) -> OperationResult<FaceId> {
    let Swept {
        body,
        volume: swept,
        shared,
    } = swept;
    let tag = format!("boolean_{:?}", plan.op);
    // The name the boolean gives a face it cut, and the one it had.
    let mut names: HashMap<PersistentId, PersistentId> = HashMap::new();
    // The same of one it cut into several, which may be one again on the result.
    let mut parts: HashMap<PersistentId, PersistentId> = HashMap::new();
    let mut parts_of = |own: PersistentId, role: &Role| {
        const MANY: usize = 16;
        for k in 0..MANY {
            let part = PersistentId::derive(&[own], &format!("{tag}#{k}"), role);
            parts.insert(part, own);
        }
    };
    let mut blends: HashMap<PersistentId, BlendKind> = HashMap::new();
    for face in faces_of(model, solid) {
        let own = model.ensure_face_annotation_key(face);
        let role = Role::BooleanFromA {
            source_face_pid: own,
        };
        names.insert(PersistentId::derive(&[own], &tag, &role), own);
        parts_of(own, &role);
        let kind = model
            .solids
            .get(solid)
            .and_then(|s| s.blend_kind_at_face(face));
        if let Some(kind) = kind {
            blends.insert(own, kind);
        }
    }
    // Its round, and the pieces of the others' it brings.
    for own in rolls.iter().copied().chain([roll]) {
        let role = Role::BooleanFromB {
            source_face_pid: own,
        };
        names.insert(PersistentId::derive(&[own], &tag, &role), own);
        parts_of(own, &role);
    }

    let round = plan
        .round_face(model, body)
        .ok_or_else(|| failed("the swept section has no round"))?;
    let mut named = HashSet::from([roll]);
    for (i, face) in faces_of(model, body).into_iter().enumerate() {
        let other = plan.ends.iter().flatten();
        let other = other.filter_map(|end| end.mitre.as_ref());
        let mut other = other.filter(|m| m.left(model, face));
        let other = other.next().and_then(|m| rolls.get(m.roll)).copied();
        let more = left_by(model, &plan.sheet, &plan.section, face).then_some(roll);
        let of = other.or(more);
        let first = of.is_some_and(|own| named.insert(own));
        let name = if face == round {
            roll
        } else if let (Some(own), true) = (of, first) {
            own
        } else {
            let role = Role::Generic {
                source_pid: roll,
                label: format!("rim_ride{i}"),
            };
            let name = PersistentId::derive(&[roll], "fillet_edges", &role);
            if let Some(own) = of {
                let role = Role::BooleanFromB {
                    source_face_pid: name,
                };
                names.insert(PersistentId::derive(&[name], &tag, &role), name);
                pieces.insert(name, own);
            }
            name
        };
        model.set_face_pid(face, name);
    }

    let before = measured(model, solid)?;
    let slack = 1e-9 * before.abs() + 1e-6 * swept.abs();
    if plan.mitred && shared.abs() > slack {
        return Err(failed("something of the part stands at a corner of it"));
    }
    let stand_in = stand_in_for(model, solid)?;
    let (result, _) =
        boolean_step(model, stand_in, body, plan.op, unchecked(), false).map_err(failed)?;
    let made = model
        .solids
        .remove(result)
        .ok_or_else(|| failed("the result is missing"))?;
    let owner = model
        .solids
        .get_mut(solid)
        .ok_or_else(|| failed("the part is missing"))?;
    if made.peer_shells.len() > owner.peer_shells.len() {
        return Err(failed("it would come apart"));
    }
    owner.outer_shell = made.outer_shell;
    owner.inner_shells = made.inner_shells;
    owner.peer_shells = made.peer_shells;
    owner.invalidate_mass_props_cache();
    prune_boolean_orphan_topology(model)?;

    let faces = faces_of(model, solid);
    let given: HashSet<PersistentId> = faces.iter().filter_map(|&f| model.face_pid(f)).collect();
    let mut left: HashMap<PersistentId, usize> = HashMap::new();
    for own in given.iter().filter_map(|part| parts.get(part)) {
        *left.entry(*own).or_default() += 1;
    }
    for (part, own) in parts {
        if left.get(&own) == Some(&1) && !given.contains(&own) {
            names.insert(part, own);
        }
    }
    for &face in &faces {
        let Some(given) = model.face_pid(face) else {
            continue;
        };
        if let Some(&own) = names.get(&given) {
            model.pid_to_face.remove(&given);
            model.set_face_pid(face, own);
        }
        let kind = model.face_pid(face).and_then(|own| blends.get(&own));
        if let (Some(&kind), Some(s)) = (kind, model.solids.get_mut(solid)) {
            s.record_blend_face(face, kind);
        }
    }
    // A ring whole again may have kept the name of its second piece.
    for &own in rolls.iter().chain([&roll]) {
        if faces.iter().any(|&f| model.face_pid(f) == Some(own)) {
            continue;
        }
        let of = |f: &FaceId| {
            let name = model.face_pid(*f)?;
            (pieces.get(&name) == Some(&own)).then_some((*f, name))
        };
        let all: Vec<(FaceId, PersistentId)> = faces.iter().filter_map(of).collect();
        if let [(face, name)] = all[..] {
            model.pid_to_face.remove(&name);
            model.set_face_pid(face, own);
        }
    }
    model.assign_canonical_edge_pids(&faces);

    // All of the section, and nothing it met on the way.
    let change = measured(model, solid)? - before;
    let wanted = match (plan.op, plan.ends.is_some()) {
        (BooleanOp::Union, _) => swept - shared,
        (_, true) => -shared,
        (_, false) => plan.section.outside - swept,
    };
    if wanted.abs() <= slack {
        return Err(failed("there is nothing to fill or take"));
    }
    if (change - wanted).abs() > slack {
        return Err(failed(format!(
            "the part changed by {change}, not by {wanted}"
        )));
    }
    let made = faces
        .iter()
        .copied()
        .find(|&f| model.face_pid(f) == Some(roll))
        .ok_or_else(|| {
            let of = |f: &&FaceId| model.face_pid(**f).and_then(|p| pieces.get(&p)) == Some(&roll);
            let pieces = left.get(&roll).copied().unwrap_or(0) + faces.iter().filter(of).count();
            failed(format!(
                "the round is on the result in {pieces} pieces, not in one"
            ))
        })?;
    if run_on::ends_in_the_open(plan, model, made) {
        return Err(failed(
            "it would end in the open, past the face that ends it",
        ));
    }
    Ok(made)
}
