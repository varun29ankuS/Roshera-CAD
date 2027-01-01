//! A round of a straight edge between two faces, each flat or round about a line
//! alongside the edge, that runs straight on past the
//! edge's ends, or stops short of them on one side, and is cut off by the face that
//! ends the edge, that face's own surface going on as far as the round does.
//!
//! One of an arc runs on the same about its axis, between a flat face square to that
//! and one turned about it: a post's foot on a ball, cut off by the post's flat sides.
//! A ring too near the axis to come to such a side anywhere is not made.
//!
//! So ends a round against a corner bevel narrower than itself, past which the wall
//! behind takes the rest, and one along a bridge whose waists curve in from where the
//! edge stops. The section is the plain one, the ball on both faces, swept over the
//! edge and what more its ends need, less what lies beyond their surfaces.
//!
//! A hole in one of the two faces may reach under the round: its walls are cut back
//! with the rest.
//!
//! Two arcs' rounds that meet at a corner, as two feet of a post do, each run on past
//! it, and there what both fill stays. The first takes all of that corner with it: the
//! ring less what is beyond the other's wall and not in the other's ring. The piece of
//! the other's round it brings is one face with that round when it is joined.
//!
//! Left alone: an end with any other faces at it, one whose face goes on neither as
//! far as the round nor into the part behind it, and anything of the part standing in
//! what is filled or taken.

use super::*;
use crate::operations::boolean_general::GeneralBooleanError;
use crate::operations::fillet::get_face_oriented_normal;
use crate::primitives::surface::Plane;
use crate::primitives::vertex::VertexId;
use std::collections::BTreeMap;

/// The surface a swept section is cut off by.
#[derive(Clone, Copy)]
enum Cut {
    /// What is on the side `out` points to goes.
    Flat { at: Point3, out: Vector3 },
    /// What is inside goes, or with `keeps` what is outside.
    Rod {
        at: Point3,
        axis: Vector3,
        radius: f64,
        keeps: bool,
    },
}

/// An edge, with what it goes on into on the same curve between the same faces: where
/// only a face's own seam comes to it, nothing ends there.
pub(super) struct Run {
    /// The edge asked for first, and the others.
    edges: Vec<EdgeId>,
    sheet: Sheet,
    pub(super) ends: [VertexId; 2],
}

impl Run {
    pub(super) fn first(&self) -> Option<EdgeId> {
        self.edges.first().copied()
    }

    /// Those of `edges` that are of it.
    pub(super) fn asked(&self, edges: &[EdgeId]) -> Vec<EdgeId> {
        let own = edges.iter().filter(|e| self.edges.contains(e));
        own.copied().collect()
    }

    fn of(model: &BRepModel, solid: SolidId, edge: EdgeId, tol: Tolerance) -> Option<Self> {
        let sheet = Sheet::of(model, edge, tol)?;
        let near = tol.distance();
        let sides = |e: EdgeId| {
            let (a, b) = get_adjacent_faces(model, solid, e).ok()?;
            Some([a.min(b), a.max(b)])
        };
        let own = sides(edge)?;
        let mut uses = Vec::new();
        for face in faces_of(model, solid) {
            for l in model.faces.get(face)?.all_loops() {
                uses.extend(model.loops.get(l)?.edges.iter().map(|&e| (e, face)));
            }
        }
        let e = model.edges.get(edge)?;
        if e.is_loop() {
            return None;
        }
        let mut edges = vec![edge];
        let mut more = [0.0; 2];
        let mut ends = [e.start_vertex, e.end_vertex];
        for (end, more) in ends.iter_mut().zip(&mut more) {
            loop {
                // Each edge that comes there twice or more, but for the faces' own seams.
                let mut here: Vec<(EdgeId, FaceId)> = uses
                    .iter()
                    .copied()
                    .filter(|(e, _)| !edges.contains(e))
                    .filter(|(e, _)| {
                        let e = model.edges.get(*e);
                        e.is_some_and(|e| e.start_vertex == *end || e.end_vertex == *end)
                    })
                    .collect();
                let all = here.clone();
                here.retain(|one| all.iter().filter(|o| *o == one).count() == 1);
                let Some(&(next, _)) = here.first() else {
                    break;
                };
                if here.iter().any(|(e, _)| *e != next) || sides(next) != Some(own) {
                    break;
                }
                let track = sheet.track(model, next)?;
                if track.iter().any(|(p, _)| super::length(*p) > near) {
                    break;
                }
                let next_edge = model.edges.get(next)?;
                let long = Sheet::of(model, next, tol)?.course.length()?;
                *more += long;
                edges.push(next);
                *end = if next_edge.start_vertex == *end {
                    next_edge.end_vertex
                } else {
                    next_edge.start_vertex
                };
            }
        }
        // All the way round it has no ends.
        (ends[0] != ends[1]).then_some(Run {
            edges,
            sheet: sheet.longer(more[0], more[1]),
            ends,
        })
    }
}

/// `edges` as the runs they are of, in their order.
pub(super) fn runs(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    tol: Tolerance,
) -> Option<Vec<Run>> {
    let mut runs: Vec<Run> = Vec::new();
    for edge in edges {
        if !runs.iter().any(|run| run.edges.contains(edge)) {
            runs.push(Run::of(model, solid, *edge, tol)?);
        }
    }
    Some(runs)
}

/// What is asked for on an edge.
#[derive(Clone, Copy)]
pub(super) enum Size {
    /// A round by a ball of this radius.
    Ball(f64),
    /// A chamfer from as far as this straight from the edge on each of its two faces.
    Back([f64; 2]),
}

/// One end of the edge.
#[derive(Clone, Copy)]
pub(super) struct End {
    cut: Cut,
    /// The face that cuts it.
    ender: FaceId,
    /// How far past the edge's end the sweep goes.
    pub(super) past: f64,
    /// The sides along which the face that cuts it stops before the round does, and
    /// how far along them it goes.
    short: [Option<(Side, f64)>; 2],
    /// The round it goes on into, where this one takes the corner.
    pub(super) mitre: Option<Mitre>,
}

/// The other round at a corner, of two that run on past it.
#[derive(Clone, Copy)]
pub(super) struct Mitre {
    /// Which of the rounds made together it is.
    pub(super) roll: usize,
    sheet: Sheet,
    section: Outline,
    corner: Point3,
    /// Square to this round's wall and to the other's, away from what they bound, and
    /// how far off each its round goes.
    out: [Vector3; 2],
    wide: [f64; 2],
}

impl Mitre {
    /// Whether `face` is of the other round.
    pub(super) fn left(&self, model: &BRepModel, face: FaceId) -> bool {
        super::left_by(model, &self.sheet, &self.section, face)
    }
}

impl Cut {
    /// From where to where along the line from `p` going `way` the cut takes it away.
    fn takes(&self, p: Point3, way: Vector3) -> Option<[f64; 2]> {
        match *self {
            Cut::Flat { at, out } => {
                let slope = out.dot(&way);
                (slope > 0.0).then(|| [(at - p).dot(&out) / slope, f64::INFINITY])
            }
            Cut::Rod {
                at,
                axis,
                radius,
                keeps,
            } => {
                let square = |v: Vector3| v - axis * v.dot(&axis);
                let (d, w) = (square(p - at), square(way));
                let (a, b, c) = (w.dot(&w), d.dot(&w), d.dot(&d) - radius * radius);
                // A line that only touches it meets it once.
                let root = b * b - a * c;
                let small = 1e-9 * radius * radius * a;
                if a <= f64::EPSILON || root < -small {
                    return None;
                }
                let root = root.max(0.0).sqrt();
                let [first, last] = [(-b - root) / a, (-b + root) / a];
                Some(if keeps {
                    [last, f64::INFINITY]
                } else {
                    [first, last]
                })
            }
        }
    }

    /// How far back along the line from `p`, going against `way`, the cut lets it be:
    /// a round wall that holds the end of a sweep may cut its middle too.
    fn lets(&self, p: Point3, way: Vector3) -> Option<f64> {
        match self {
            Cut::Rod { keeps: true, .. } => self.takes(p, -way).map(|[back, _]| back),
            _ => Some(f64::INFINITY),
        }
    }

    /// How far `p` is on the side that stays; less than nothing on the other.
    fn stays(&self, p: Point3) -> f64 {
        match *self {
            Cut::Flat { at, out } => -(p - at).dot(&out),
            Cut::Rod {
                at,
                axis,
                radius,
                keeps,
            } => {
                let d = p - at;
                let off = (d - axis * d.dot(&axis)).magnitude() - radius;
                if keeps {
                    -off
                } else {
                    off
                }
            }
        }
    }
}

/// One of the two faces the round lies on, in the sheet: a line from the edge, or a
/// circle through it.
#[derive(Clone, Copy)]
struct Side {
    /// Which way it goes from the edge.
    way: P,
    /// Square to that, to the side the other face is on.
    over: P,
    round: Option<Round>,
}

impl Side {
    fn of(model: &BRepModel, sheet: &Sheet, face: FaceId, [way, other]: [P; 2]) -> Option<Self> {
        let near = sheet.tol.distance();
        let square = sub(other, times(way, dot(way, other)));
        let sin = super::length(square);
        if sin <= f64::EPSILON.sqrt() {
            return None;
        }
        let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
        let round = if effective_plane(surface, &sheet.tol).is_some() {
            None
        } else {
            match (sheet.course, straight_round(surface)) {
                (Course::Along { way: on, length }, Some((origin, axis, radius))) => {
                    if axis.cross(&on).magnitude() * length > near {
                        return None;
                    }
                    Some(Round {
                        centre: sheet.place(origin).0,
                        radius,
                    })
                }
                (Course::Along { .. }, None) => return None,
                // A cylinder or a cone about the axis is straight in the sheet.
                (Course::About { .. }, _) => sheet.round(model, face),
            }
        };
        let over = times(square, 1.0 / sin);
        Some(Self { way, over, round })
    }

    /// Whether the ball is inside the circle, as 1 or -1.
    fn hollow(&self, round: &Round) -> f64 {
        dot(round.centre, self.over).signum()
    }

    /// How far along it from the edge the place on it nearest `p` is.
    fn along(&self, p: P) -> f64 {
        match self.round {
            None => dot(p, self.way),
            Some(round) => {
                let (out, d) = (times(round.centre, -1.0), sub(p, round.centre));
                let turn = cross(out, d).atan2(dot(out, d));
                turn * round.radius * cross(out, self.way).signum()
            }
        }
    }

    /// How far along it from the edge the place straight `d` from that is.
    fn straight_off(&self, d: f64) -> Option<f64> {
        let Some(Round { radius, .. }) = self.round else {
            return Some(d);
        };
        let half = d / (2.0 * radius);
        (half < 1.0).then(|| 2.0 * radius * half.asin())
    }

    /// The place on it `far` along from the edge.
    fn at(&self, far: f64) -> P {
        match self.round {
            None => times(self.way, far),
            Some(round) => {
                let out = times(round.centre, -1.0);
                let turn = far / round.radius;
                let ahead = times(self.way, round.radius * turn.sin());
                add(round.centre, add(times(out, turn.cos()), ahead))
            }
        }
    }

    /// How far off it `p` is, to the side the ball is on.
    fn off(&self, p: P) -> f64 {
        match self.round {
            None => dot(p, self.over),
            Some(round) => {
                self.hollow(&round) * (round.radius - super::length(sub(p, round.centre)))
            }
        }
    }

    /// Where the middle of a ball of `radius` on it goes: a line, or a circle.
    fn course(&self, radius: f64) -> Option<Self> {
        let round = match self.round {
            None => None,
            Some(round) => {
                let left = round.radius - self.hollow(&round) * radius;
                (left > 0.0).then_some(())?;
                Some(Round {
                    centre: round.centre,
                    radius: left,
                })
            }
        };
        Some(Self { round, ..*self })
    }
}

/// The way each of the faces `sides` goes from the edge, in the sheet.
fn ways_from(
    model: &BRepModel,
    sheet: &Sheet,
    edges: &[EdgeId],
    sides: [FaceId; 2],
    op: BooleanOp,
) -> Option<[P; 2]> {
    let own = |face: FaceId| sheet.way_into(model, face, edges, [0.0, 0.0]);
    let Course::About { axis, .. } = sheet.course else {
        // Out of the part, square to each at the edge.
        let out = |face: FaceId| -> Option<P> {
            let round = sheet.round(model, face);
            let face = model.faces.get(face)?;
            let out = match round {
                Some(round) => times(round.centre, -1.0 / super::length(round.centre)),
                None => {
                    let plane = effective_plane(model.surfaces.get(face.surface_id)?, &sheet.tol)?;
                    let [u, v] = sheet.across;
                    [plane.normal.dot(&u), plane.normal.dot(&v)]
                }
            };
            Some(times(out, face.orientation.sign()))
        };
        let outs = [out(sides[0])?, out(sides[1])?];
        // Each goes to the back of the other where the part is to be taken from, and
        // to its front where the corner is to be filled.
        let way = |i: usize| {
            let tangent = [-outs[i][1], outs[i][0]];
            let front = dot(tangent, outs[1 - i]);
            let ahead = (front > 0.0) == (op == BooleanOp::Union);
            (front.abs() > f64::EPSILON.sqrt())
                .then(|| times(tangent, if ahead { 1.0 } else { -1.0 }))
        };
        return Some([way(0)?, way(1)?]);
    };
    // One is flat. The other goes to its open side, or behind it.
    let up = |face: FaceId| {
        let face = model.faces.get(face)?;
        let plane = effective_plane(model.surfaces.get(face.surface_id)?, &sheet.tol)?;
        Some(plane.normal.dot(&axis) * face.orientation.sign())
    };
    let [a, b] = sides;
    let flat = usize::from(up(a).is_none());
    let (wall, other) = if flat == 0 { (a, b) } else { (b, a) };
    let (open, way) = (up(wall)?, own(wall)?);
    let across = match sheet.round(model, other) {
        None => own(other)?,
        Some(round) => {
            let out = times(round.centre, 1.0 / super::length(round.centre));
            let tangent = [-out[1], out[0]];
            let ahead = (tangent[1] * open > 0.0) == (op == BooleanOp::Union);
            times(tangent, if ahead { 1.0 } else { -1.0 })
        }
    };
    Some(if flat == 0 {
        [way, across]
    } else {
        [across, way]
    })
}

/// How far past the end `s` of an arc, going `on`, the circle through `p` comes to the
/// flat face `cut`. `None` where it does not, or only behind the axis.
fn turns_to(sheet: &Sheet, cut: &Cut, p: P, s: f64, on: f64) -> Option<f64> {
    let (
        Course::About {
            centre,
            axis,
            from_axis,
            ..
        },
        Cut::Flat { at, out },
    ) = (sheet.course, *cut)
    else {
        return None;
    };
    let [u, _] = sheet.across;
    let (x, y) = (out.dot(&u), out.dot(&axis.cross(&u)));
    let reach = (at - centre).dot(&out) / x.hypot(y);
    let cos = reach / (from_axis + p[0]);
    // It has to cross the face, not only touch it.
    if cos.abs() >= 1.0 - f64::EPSILON.sqrt() {
        return None;
    }
    let turn = y.atan2(x) - on * cos.acos();
    let past = on * (turn - s / from_axis);
    let past = (past + PI).rem_euclid(TAU) - PI;
    (past.abs() < 0.5 * PI).then_some(past * from_axis)
}

/// The middle of the ball of `radius` on both sides, the nearest to the edge, and how
/// far along each it touches them.
fn rests_between(sides: &[Side; 2], radius: f64) -> Option<(P, [f64; 2])> {
    let courses = [sides[0].course(radius)?, sides[1].course(radius)?];
    // Both places where a line meets a circle, or a circle another.
    let on_line = |from: P, way: P, round: Round| -> Vec<P> {
        let d = sub(from, round.centre);
        let half = dot(d, way);
        let root = half * half - dot(d, d) + round.radius * round.radius;
        if root < 0.0 {
            return Vec::new();
        }
        let at = |t: f64| add(from, times(way, t));
        vec![at(-half - root.sqrt()), at(-half + root.sqrt())]
    };
    let line = |side: &Side| (times(side.over, radius), side.way);
    let places = match [courses[0].round, courses[1].round] {
        [None, None] => {
            let ((p, way), (q, other)) = (line(&sides[0]), line(&sides[1]));
            let t = cross(sub(q, p), other) / cross(way, other);
            vec![add(p, times(way, t))]
        }
        [None, Some(round)] => on_line(line(&sides[0]).0, sides[0].way, round),
        [Some(round), None] => on_line(line(&sides[1]).0, sides[1].way, round),
        [Some(one), Some(other)] => {
            // They meet on a line square to the one through their middles.
            let d = sub(other.centre, one.centre);
            let apart = super::length(d);
            if apart <= f64::EPSILON * (one.radius + other.radius) {
                return None;
            }
            let way = times(d, 1.0 / apart);
            let squares = one.radius * one.radius - other.radius * other.radius;
            let far = 0.5 * (apart + squares / apart);
            let foot = add(one.centre, times(way, far));
            on_line(foot, [-way[1], way[0]], one)
        }
    };
    let touches = |p: &P| [sides[0].along(*p), sides[1].along(*p)];
    let ahead = |(_, t): &(P, [f64; 2])| t.iter().all(|t| *t > 0.0);
    let places = places.into_iter().map(|p| (p, touches(&p)));
    places
        .filter(ahead)
        .min_by(|a, b| super::length(a.0).total_cmp(&super::length(b.0)))
}

/// Nothing, and in the log why.
pub(super) fn no<T>(why: &str) -> Option<T> {
    tracing::debug!(target: "geometry_engine::blend", "a round does not run on: {why}");
    None
}

/// How a round or a chamfer of `size` along `run` runs on. Where it is so large that it
/// goes about its axis without coming to the face that ends it, that is left in `past`.
pub(super) fn plan(
    model: &BRepModel,
    solid: SolidId,
    run: &Run,
    size: Size,
    tol: Tolerance,
    past: &mut Option<(EdgeId, FaceId)>,
) -> Option<Ride> {
    let near = tol.distance();
    if !model.solids.get(solid)?.inner_shells.is_empty() {
        return no("the part has a void");
    }
    let edge = run.first()?;
    let (a, b) = get_adjacent_faces(model, solid, edge).ok()?;
    let sheet = run.sheet;
    let long = sheet.course.length()?;
    let op = match classify_edge(model, edge).ok()?.dihedral_class()? {
        DihedralClass::Convex => BooleanOp::Difference,
        DihedralClass::Concave => BooleanOp::Union,
        DihedralClass::G1Smooth => return None,
    };
    if a == b {
        return no("it has one face on both sides");
    }
    let flat = |face: FaceId| {
        let surface = model.surfaces.get(model.faces.get(face)?.surface_id)?;
        effective_plane(surface, &tol)
    };
    let ways = ways_from(model, &sheet, &run.edges, [a, b], op);
    let ways = ways.or_else(|| no("its faces are not straight or round along it"))?;
    let side = |face: FaceId, ways: [P; 2]| {
        let side = Side::of(model, &sheet, face, ways);
        side.or_else(|| no("a face of it is of another kind"))
    };
    let sides = [side(a, ways)?, side(b, [ways[1], ways[0]])?];
    let planes: Vec<Plane> = [a, b].into_iter().filter_map(flat).collect();
    let touches = match size {
        Size::Ball(radius) => rests_between(&sides, radius),
        Size::Back([d, e]) => {
            let (one, other) = (sides[0].straight_off(d), sides[1].straight_off(e));
            one.zip(other).map(|(one, other)| ([0.0; 2], [one, other]))
        }
    };
    let (centre, touches) = touches.or_else(|| no("the ball rests nowhere between"))?;
    let contacts = [sides[0].at(touches[0]), sides[1].at(touches[1])];
    let chord = sub(contacts[1], contacts[0]);
    let (centre, radius, flat_blend) = match size {
        Size::Ball(radius) => (centre, radius, false),
        Size::Back(_) => {
            let middle = add(contacts[0], times(chord, 0.5));
            (middle, 0.5 * super::length(chord), true)
        }
    };
    let section = Outline {
        rim: match sides[0].round {
            None => contacts[0],
            Some(_) => [0.0, 0.0],
        },
        earlier: sides[0].round,
        bent: sides[1].round,
        ends: contacts,
        ball: Round { centre, radius },
        outside: 0.0,
        flat: flat_blend,
    };

    if let Course::About { from_axis, .. } = sheet.course {
        if from_axis + centre[0] <= radius + near {
            return no("the ball reaches the axis");
        }
    }

    let mut ends = Vec::new();
    // For each line of the section how far on it is cut, and how far back it may go.
    let mut lines: Vec<Vec<[f64; 2]>> = Vec::new();
    // The faces it may be cut short by.
    let mut open = Vec::new();
    for (vertex, s, sign) in [(run.ends[0], 0.0, -1.0), (run.ends[1], long, 1.0)] {
        let on = sheet.way(s) * sign;
        let mut others = faces_at(model, solid, vertex);
        others.retain(|&f| {
            let level = flat(f).is_some_and(|own| {
                planes.iter().any(|p| {
                    p.normal.cross(&own.normal).magnitude() * long <= near
                        && (own.origin - p.origin).dot(&p.normal).abs() <= near
                })
            });
            f != a && f != b && !level
        });
        // One face ends it, or several in one plane.
        let (&ender, more) = others.split_first()?;
        let level = |f: &FaceId| {
            let (Some(one), Some(other)) = (flat(ender), flat(*f)) else {
                return false;
            };
            one.normal.cross(&other.normal).magnitude() * long <= near
                && (one.origin - other.origin).dot(&one.normal).abs() <= near
        };
        if !more.iter().all(level) {
            return no("faces of several kinds end it");
        }
        let square = |own: Plane| own.normal.cross(&on).magnitude() * long <= near;
        let face = model.faces.get(ender)?;
        if !(face.inner_loops.is_empty() || flat(ender).is_some_and(square)) {
            return no("the face that ends it has holes");
        }
        let surface = model.surfaces.get(face.surface_id)?;
        let corner = sheet.lift([0.0, 0.0], s);
        let cut = if let Some(plane) = flat(ender) {
            let out = plane.normal * plane.normal.dot(&on).signum();
            if let Course::About { axis, .. } = sheet.course {
                // It stands alongside the axis, and the edge does not run into it flat.
                let leans = out.dot(&axis).abs() * long;
                if leans > near || out.dot(&on) <= f64::EPSILON.sqrt() {
                    return no("the face that ends it leans to the axis");
                }
            }
            Cut::Flat { at: corner, out }
        } else {
            if matches!(sheet.course, Course::About { .. }) {
                return no("a round face ends an arc");
            }
            let (origin, axis, radius) = straight_round(surface)?;
            // Out of the rod the edge ends where that does, and into it, outside.
            let across = corner - origin;
            let across = across - axis * across.dot(&axis);
            let leaves = across.dot(&on) / radius;
            let along = leaves.abs() * long <= near;
            if along {
                // A hollow wall comes in over a side of the edge from there, and cuts the
                // round back. A bulging one goes on from the edge.
                let out = get_face_oriented_normal(model, ender, &corner).ok()?;
                if out.dot(&across) > 0.0 {
                    return no("the wall at its end goes on from it smoothly");
                }
            }
            Cut::Rod {
                at: origin,
                axis,
                radius,
                keeps: !along && leaves > 0.0,
            }
        };
        // Every line of the section is cut once, at the end and nowhere before it.
        const PLACES: usize = 16;
        let (mut last, mut until) = (0.0_f64, f64::INFINITY);
        let mut each = Vec::new();
        for i in 0..=PLACES {
            for (side, touches) in sides.iter().zip(touches) {
                let p = side.at(touches * i as f64 / PLACES as f64);
                let [from, to] = match sheet.course {
                    Course::Along { .. } => cut
                        .takes(sheet.lift(p, s), on)
                        .or_else(|| no("the face that ends it is never met"))?,
                    Course::About { .. } => {
                        let turn = turns_to(&sheet, &cut, p, s, sign).or_else(|| {
                            *past = Some((edge, ender));
                            no("the ring never comes to the face that ends it")
                        })?;
                        [turn, f64::INFINITY]
                    }
                };
                if from <= -long + near {
                    return no("it would be cut off all along");
                }
                last = last.max(from);
                until = until.min(to);
                each.push([from, cut.lets(sheet.lift(p, s), on)?]);
            }
        }
        lines.push(each);
        if last > until + near {
            return no("the face that ends it goes back before the round is through");
        }
        // How far the face goes along each side of the edge, if it does at all.
        let reaches = |face: FaceId, side: &Side| -> Option<Option<f64>> {
            let bounds = |f: FaceId| -> Option<Vec<EdgeId>> {
                let loops = model.faces.get(f)?.all_loops().into_iter();
                let loops = loops.filter_map(|l| model.loops.get(l));
                Some(loops.flat_map(|l| l.edges.iter().copied()).collect())
            };
            let mut own = Vec::new();
            for &f in &others {
                own.extend(bounds(f)?);
            }
            let shared = bounds(face)?.into_iter().find(|e| {
                own.contains(e)
                    && model
                        .edges
                        .get(*e)
                        .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
            });
            let Some(shared) = shared else {
                return Some(None);
            };
            let track = sheet.track(model, shared)?;
            let far = track.iter().map(|(p, _)| side.along(*p));
            Some(Some(far.fold(0.0, f64::max)))
        };
        let along = [reaches(a, &sides[0])?, reaches(b, &sides[1])?];
        if along == [None, None] {
            return no("the face that ends it meets neither side");
        }
        let short = [0, 1].map(|i| {
            let far = along[i].filter(|far| *far < touches[i] - near)?;
            let goes_on = match sheet.course {
                // One that turns away from the round there is flush with its end.
                Course::Along { .. } => far <= near,
                // The flat face goes on over the end of a ring, off the other side.
                Course::About { .. } => along[1 - i].is_some_and(|o| o >= touches[1 - i] - near),
            };
            (!goes_on).then_some((sides[i], far))
        });
        ends.push(End {
            cut,
            past: last,
            ender,
            short,
            mitre: None,
        });
        open.extend(others);
    }
    let enders = open.len();

    // A hole in either face is open already: the round only takes less there.
    if op == BooleanOp::Difference {
        for face in [a, b] {
            for hole in &model.faces.get(face)?.inner_loops {
                for &rim in &model.loops.get(*hole)?.edges {
                    let (one, other) = get_adjacent_faces(model, solid, rim).ok()?;
                    let wall = if one == face { other } else { one };
                    let class = classify_edge(model, rim).ok()?.dihedral_class();
                    if class == Some(DihedralClass::Convex) && wall != a && wall != b {
                        open.push(wall);
                    }
                }
            }
        }
    }

    // The two faces hold the round, but for where those come in.
    for (i, face) in [a, b].into_iter().enumerate() {
        let mut tracks = sheet.others(model, face, &run.edges)?;
        let theirs = |e: EdgeId| {
            open.iter().any(|&f| {
                let loops = model
                    .faces
                    .get(f)
                    .map(|f| f.all_loops())
                    .unwrap_or_default();
                let mut loops = loops.into_iter().filter_map(|l| model.loops.get(l));
                loops.any(|l| l.edges.contains(&e))
            })
        };
        tracks.retain(|(e, _)| !theirs(*e));
        // Laid out flat, the edge at nothing.
        for (p, _) in tracks.iter_mut().flat_map(|(_, track)| track) {
            *p = [sides[i].along(*p), 0.0];
        }
        if !sheet.clear(&tracks, [1.0, 0.0], touches[i] + 2.0 * near) {
            return no("its faces are too narrow");
        }
    }
    if let [one, other] = &lines[..] {
        let mut pairs = one.iter().zip(other);
        if pairs.any(|(p, q)| p[1] < long + q[0] - near || q[1] < long + p[0] - near) {
            return no("the round wall that ends it does not hold all of it");
        }
    }
    let ends: [End; 2] = ends.try_into().ok()?;

    // Nothing of the part stands in it.
    let edge_side = cross(chord, times(contacts[0], -1.0)).signum();
    let within = |p: P| {
        sides.iter().all(|side| side.off(p) > near)
            && cross(chord, sub(p, contacts[0])) * edge_side > 0.0
            && (flat_blend || super::length(sub(p, centre)) > radius + near)
            && section.off(p) > near
    };
    for face in faces_of(model, solid) {
        if open[enders..].contains(&face) {
            continue;
        }
        for (edge, track) in sheet.others(model, face, &run.edges)? {
            // What stands on the face that ends it has its foot there.
            let foot = op == BooleanOp::Difference
                && classify_edge(model, edge).ok()?.dihedral_class()
                    == Some(DihedralClass::Concave);
            for pair in track.windows(2) {
                for i in 0..=8 {
                    let t = f64::from(i) / 8.0;
                    let p = add(times(pair[0].0, 1.0 - t), times(pair[1].0, t));
                    let s = pair[0].1 * (1.0 - t) + pair[1].1 * t;
                    let here = s > near - ends[0].past && s < long + ends[1].past - near;
                    let stays = || ends.iter().all(|e| e.cut.stays(sheet.lift(p, s)) > near);
                    let on_an_end = || {
                        let mut off = ends.iter().map(|e| e.cut.stays(sheet.lift(p, s)));
                        foot && off.any(|off| off.abs() <= near)
                    };
                    if within(p) && (here && stays() || on_an_end()) {
                        return no("the part is in its way");
                    }
                }
            }
        }
    }
    Some(Ride {
        sheet,
        section,
        op,
        sides: [a, b],
        shape: [0.0; 5],
        ends: Some(ends),
        mitred: false,
        crosses: [None; 2],
    })
}

/// Places on the outline of a section: the edge, and along its round.
fn places(section: &Outline) -> Vec<P> {
    const PLACES: usize = 16;
    let Round { centre, radius } = section.ball;
    if section.flat {
        return vec![section.ends[0], section.ends[1], [0.0, 0.0]];
    }
    let [from, to] = section.ends.map(|p| sub(p, centre));
    let (start, turn) = (from[1].atan2(from[0]), cross(from, to).atan2(dot(from, to)));
    let round = (0..=PLACES).map(|i| {
        let (sin, cos) = (start + turn * i as f64 / PLACES as f64).sin_cos();
        add(centre, [radius * cos, radius * sin])
    });
    round.chain([[0.0, 0.0]]).collect()
}

/// How two rounds that share a corner end there.
enum Corner {
    /// As by themselves.
    Apart,
    /// Each at the plane that halves the corner: where it is cut, and how far on.
    Halved([(Cut, f64); 2]),
    /// The first takes in all of it, with a piece of the second's round.
    Taken(Cut, f64, Mitre),
    /// As by themselves, and some of the corner is taken by both.
    Crossed,
}

/// Has the rounds that meet at a corner go on into one another there. Two with no side
/// in common end as by themselves; any that would take or fill some of the same show in
/// what they change, and are refused then. `None` where two that go on into one another
/// do not match, or where they meet and no corner is `wanted`.
pub(super) fn mitre(
    model: &BRepModel,
    runs: &[Run],
    plans: &mut [Ride],
    wanted: bool,
) -> Option<()> {
    let mut at: BTreeMap<VertexId, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, run) in runs.iter().enumerate() {
        for (k, vertex) in run.ends.into_iter().enumerate() {
            at.entry(vertex).or_default().push((i, k));
        }
    }
    for meet in at.into_values() {
        let [first, second] = meet[..] else {
            continue;
        };
        let mut cuts: [Option<(Cut, f64)>; 2] = [None, None];
        let mut taken = None;
        match corner(model, plans, first, second)? {
            Corner::Apart => continue,
            _ if !wanted => return no("two meet at a corner, and none is wanted there"),
            Corner::Crossed => {
                for ((i, k), (j, _)) in [(first, second), (second, first)] {
                    *plans.get_mut(i)?.crosses.get_mut(k)? = Some(j);
                }
                continue;
            }
            Corner::Halved(both) => cuts = both.map(Some),
            Corner::Taken(cut, past, made) => {
                cuts[0] = Some((cut, past));
                taken = Some(made);
            }
        }
        for ((i, k), cut) in [first, second].into_iter().zip(cuts) {
            let ride = plans.get_mut(i)?;
            ride.mitred |= ride.op == BooleanOp::Union;
            let end = ride.ends.as_mut()?.get_mut(k)?;
            end.short = [None, None];
            if let Some((cut, past)) = cut {
                (end.cut, end.past) = (cut, past);
                end.mitre = taken.take();
            }
        }
    }
    Some(())
}

/// How the end `k` of one round and the end `l` of another come together at the corner
/// they share.
fn corner(
    model: &BRepModel,
    plans: &[Ride],
    (i, k): (usize, usize),
    (j, l): (usize, usize),
) -> Option<Corner> {
    let (one, other) = (plans.get(i)?, plans.get(j)?);
    let (near, far) = (one.ends.as_ref()?.get(k)?, other.ends.as_ref()?.get(l)?);
    // Along one face, each up to the other's wall.
    let along = one.sides.iter().any(|side| other.sides.contains(side));
    let across = other.sides.contains(&near.ender) && one.sides.contains(&far.ender);
    if i == j || !(along && across) {
        return Some(Corner::Apart);
    }
    if one.op != other.op {
        return no("one of two at a corner fills and the other takes away");
    }
    if let (Course::Along { .. }, Course::Along { .. }) = (one.sheet.course, other.sheet.course) {
        return halved([(one, k), (other, l)]);
    }
    // Where the part ends at both walls their rounds go out through them.
    let out = |ride: &Ride, end: &End, k: usize| {
        let face = model.faces.get(end.ender)?;
        let plane = effective_plane(model.surfaces.get(face.surface_id)?, &ride.sheet.tol)?;
        let (s, on) = if k == 0 {
            (0.0, -1.0)
        } else {
            (ride.sheet.course.length()?, 1.0)
        };
        let out = plane.normal * face.orientation.sign();
        Some(out.dot(&ride.sheet.way(s)) * on > 0.0)
    };
    let ends = out(one, near, k) == Some(true) && out(other, far, l) == Some(true);
    if one.op == BooleanOp::Difference && ends {
        return Some(Corner::Crossed);
    }
    match (one.sheet.course, other.sheet.course) {
        (Course::About { .. }, Course::About { .. }) => {
            let (cut, past, made) = mitred(plans, (i, k), (j, l))?;
            Some(Corner::Taken(cut, past, made))
        }
        _ => no("a straight round and one about an axis at a corner"),
    }
}

/// Two straight ones that are each other's image in the plane that halves their corner.
fn halved(rides: [(&Ride, usize); 2]) -> Option<Corner> {
    let mut at = Vec::new();
    for (ride, k) in rides {
        let (s, on) = if k == 0 {
            (0.0, -1.0)
        } else {
            (ride.sheet.course.length()?, 1.0)
        };
        at.push((ride, s, ride.sheet.way(s) * on));
    }
    let [(one, s, on), (other, t, away)] = at[..] else {
        return None;
    };
    let near = one.sheet.tol.distance();
    let corner = one.sheet.lift([0.0, 0.0], s);
    let out = (on - away).normalize().ok()?;
    let image = |p: Point3| p - out * (2.0 * (p - corner).dot(&out));
    let marks = |ride: &Ride, s: f64| {
        let [a, b] = ride.section.ends;
        [a, b, ride.section.ball.centre].map(|p| ride.sheet.lift(p, s))
    };
    let (own, [a, b, middle]) = (marks(one, s).map(image), marks(other, t));
    let alike = |want: [Point3; 3]| {
        let mut off = own.iter().zip(want).map(|(p, q)| (*p - q).magnitude());
        off.all(|off| off <= near)
    };
    if !alike([a, b, middle]) && !alike([b, a, middle]) {
        return no("two at a corner are not alike");
    }
    let end = |ride: &Ride, s: f64, on: Vector3, out: Vector3| {
        let cut = Cut::Flat { at: corner, out };
        let mut past = 0.0_f64;
        for p in places(&ride.section) {
            past = past.max(cut.takes(ride.sheet.lift(p, s), on)?[0]);
        }
        Some((cut, past))
    };
    Some(Corner::Halved([
        end(one, s, on, out)?,
        end(other, t, away, -out)?,
    ]))
}

/// How the first of two rounds that fill corners about axes, at its end `k`, takes in
/// their corner with the second's end `l`: where it is cut, how far on that is, and
/// what of it is the second's.
fn mitred(
    plans: &[Ride],
    (i, k): (usize, usize),
    (j, l): (usize, usize),
) -> Option<(Cut, f64, Mitre)> {
    let (one, other) = (plans.get(i)?, plans.get(j)?);
    let fills = |ride: &Ride| ride.op == BooleanOp::Union && !ride.section.flat;
    if !fills(one) || !fills(other) {
        return no("arcs are mitred only where rounds fill their corner");
    }
    // Off its own wall, along its axis.
    let off = |ride: &Ride| match ride.sheet.course {
        Course::About { .. } => {
            let [a, b] = ride.section.ends;
            Some(a[1].abs().max(b[1].abs()))
        }
        Course::Along { .. } => None,
    };
    let wide = [off(one)?, off(other)?];
    let (near, far) = (one.ends.as_ref()?.get(k)?, other.ends.as_ref()?.get(l)?);
    let (Cut::Flat { at: corner, out }, Cut::Flat { out: away, .. }) = (near.cut, far.cut) else {
        return no("a round face at a corner");
    };
    let cut = Cut::Flat {
        at: corner + out * (1.25 * wide[1]),
        out,
    };
    let (s, on) = if k == 0 {
        (0.0, -1.0)
    } else {
        (one.sheet.course.length()?, 1.0)
    };
    let mut past = 0.0_f64;
    for p in places(&one.section) {
        past = past.max(turns_to(&one.sheet, &cut, p, s, on)?);
    }
    let made = Mitre {
        roll: j,
        sheet: other.sheet,
        section: other.section,
        corner,
        out: [away, out],
        wide,
    };
    Some((cut, past, made))
}

/// The ring's piece `body` less what is past a corner at its end `k` and not in the
/// other round there too.
fn less_the_corner(
    ride: &Ride,
    model: &mut BRepModel,
    body: SolidId,
    k: usize,
    end: &End,
) -> OperationResult<SolidId> {
    let (Some(mitre), Some(long)) = (end.mitre, ride.sheet.course.length()) else {
        return Ok(body);
    };
    let [away, out] = mitre.out;
    let up = away.cross(&out).normalize()?;
    // As high and low as anything of the piece is there.
    let (s, on) = if k == 0 { (0.0, -1.0) } else { (long, 1.0) };
    let heights: Vec<f64> = places(&ride.section)
        .into_iter()
        .flat_map(|p| (0..=8).map(move |i| (p, s + on * end.past * f64::from(i) / 8.0)))
        .map(|(p, s)| (ride.sheet.lift(p, s) - mitre.corner).dot(&up))
        .collect();
    let low = heights.iter().copied().fold(0.0, f64::min);
    let high = heights.iter().copied().fold(0.0, f64::max);
    let [wide, deep] = mitre.wide;
    let spare = wide + deep;
    let corners = vec![
        [-0.5 * wide, 0.0],
        [1.5 * wide, 0.0],
        [1.5 * wide, 1.5 * deep],
        [-0.5 * wide, 1.5 * deep],
    ];
    let slab = [ProfileRegion {
        outer: ProfileLoop::Polygon(corners),
        holes: Vec::new(),
    }];
    let (slab, _) = extrude_profile_regions_checked(
        model,
        mitre.corner + up * (low - spare),
        out.cross(&up),
        out,
        &slab,
        high - low + 2.0 * spare,
        Some(up),
        ride.sheet.tol,
    )?;
    let other = super::whole_ring(model, &mitre.sheet, &mitre.section)?;
    let op = BooleanOp::Difference;
    let (tool, _) = boolean_step(model, slab, other, op, unchecked(), false).map_err(failed)?;
    let (body, _) = boolean_step(model, body, tool, op, unchecked(), false).map_err(failed)?;
    Ok(body)
}

pub(super) fn faces_at(model: &BRepModel, solid: SolidId, vertex: VertexId) -> Vec<FaceId> {
    let mut faces = faces_of(model, solid);
    faces.retain(|&f| {
        let loops = model
            .faces
            .get(f)
            .map(|f| f.all_loops())
            .unwrap_or_default();
        let loops = loops.into_iter().filter_map(|l| model.loops.get(l));
        let mut edges = loops.flat_map(|l| l.edges.iter().copied());
        edges.any(|e| {
            let e = model.edges.get(e);
            e.is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        })
    });
    faces
}

/// The swept section `body` less what lies past its ends.
pub(super) fn cut_off(
    ride: &Ride,
    model: &mut BRepModel,
    mut body: SolidId,
    ends: &[End; 2],
) -> OperationResult<SolidId> {
    let (way, long) = match ride.sheet.course {
        Course::Along { way, length } => (way, length),
        Course::About { .. } => return between_flats(ride, model, body, ends),
    };
    let tol = ride.sheet.tol;
    let size = 4.0
        * (long
            + ends[0].past
            + ends[1].past
            + 4.0 * ride.section.ball.radius
            + super::length(ride.section.ends[0]));
    for (end, s, on) in [(ends[0], 0.0, -way), (ends[1], long, way)] {
        let corner = ride.sheet.origin + way * s;
        let (region, from, normal, op) = match end.cut {
            Cut::Flat { at, out } => {
                // Square, the sweep ends there by itself.
                if out.cross(&on).magnitude() * long <= tol.distance() {
                    continue;
                }
                let half = 0.5 * size;
                let square = vec![[-half, -half], [half, -half], [half, half], [-half, half]];
                (ProfileLoop::Polygon(square), at, out, BooleanOp::Difference)
            }
            Cut::Rod {
                at,
                axis,
                radius,
                keeps,
            } => {
                let round = ProfileEdge::Circle {
                    center: [0.0, 0.0],
                    radius,
                };
                let from = at + axis * ((corner - at).dot(&axis) - 0.5 * size);
                let op = if keeps {
                    BooleanOp::Intersection
                } else {
                    BooleanOp::Difference
                };
                (ProfileLoop::Edges(vec![round]), from, axis, op)
            }
        };
        let u = normal.perpendicular().normalize()?;
        let region = [ProfileRegion {
            outer: region,
            holes: Vec::new(),
        }];
        let (tool, _) = extrude_profile_regions_checked(
            model,
            from,
            u,
            normal.cross(&u),
            &region,
            size,
            Some(normal),
            tol,
        )?;
        (body, _) = boolean_step(model, body, tool, op, unchecked(), false).map_err(failed)?;
    }
    Ok(body)
}

/// The part of a whole ring of the section between the flat faces that end it, each
/// alongside the axis.
fn between_flats(
    ride: &Ride,
    model: &mut BRepModel,
    ring: SolidId,
    ends: &[End; 2],
) -> OperationResult<SolidId> {
    let Sheet {
        course,
        across: [out, _],
        tol,
        ..
    } = ride.sheet;
    let (
        Course::About {
            centre,
            axis,
            from_axis,
            turn: Some(turn),
        },
        [Cut::Flat { at, out: first }, Cut::Flat {
            at: till,
            out: last,
        }],
    ) = (course, ends.map(|e| e.cut))
    else {
        return Err(failed("only an arc between flat faces is cut off so"));
    };
    // Laid out from the axis to the middle of the arc.
    let (sin, cos) = (0.5 * turn).sin_cos();
    let ahead = out * cos + axis.cross(&out) * sin;
    let aside = axis.cross(&ahead);
    let Outline {
        rim,
        ends: [end, foot],
        ball,
        ..
    } = ride.section;
    let wide = [rim, end, foot].into_iter().map(super::length);
    let size = wide.fold(0.0, f64::max) + 2.0 * ball.radius;
    let half = 0.5 * turn + ends[0].past.max(ends[1].past).max(0.0) / from_axis;
    // Short of all of the section on this side of the axis, and beyond it.
    let near_side = 0.9 * (from_axis - size) * half.cos();
    let far_side = 1.1 * (from_axis + size);
    let corners = if half < 0.45 * PI && near_side > tol.distance() {
        let meets = |on: Point3, square: Vector3, x: f64| {
            let reach = (on - centre).dot(&square) - x * square.dot(&ahead);
            [x, reach / square.dot(&aside)]
        };
        let corners = vec![
            meets(at, first, near_side),
            meets(at, first, far_side),
            meets(till, last, far_side),
            meets(till, last, near_side),
        ];
        let apart = |low: usize, high: usize| corners[high][1] - corners[low][1] > tol.distance();
        if !(apart(0, 3) && apart(1, 2)) {
            return Err(failed("the faces that end it meet before it does"));
        }
        corners
    } else {
        let near_side = 0.9 * (from_axis - size);
        if near_side <= tol.distance() {
            return Err(failed("its arc comes too near its own axis to be cut off"));
        }
        // Where each end is this far from the axis along the way to it: as an angle and
        // a distance.
        let meets = |on: Point3, square: Vector3, angle: f64, x: f64| {
            let (sin, cos) = angle.sin_cos();
            let to = ahead * cos + aside * sin;
            let along = axis.cross(&to);
            let aside = ((on - centre).dot(&square) - x * square.dot(&to)) / square.dot(&along);
            (angle + aside.atan2(x), x.hypot(aside))
        };
        // Round the axis from the one to the other in steps well short of half a turn.
        let steps = (2.0 * half / (0.45 * PI)).ceil();
        let far = far_side / (half / steps).cos();
        let round = |x: f64| -> OperationResult<Vec<P>> {
            let from = meets(at, first, -0.5 * turn, x);
            let to = meets(till, last, 0.5 * turn, x);
            let span = to.0 - from.0;
            let step = span / steps;
            if span <= f64::EPSILON.sqrt() || step >= 0.5 * PI {
                return Err(failed("the faces that end it meet before it does"));
            }
            if span * x >= TAU * x - 4.0 * tol.distance() {
                return Err(failed("its arc comes round to where it started"));
            }
            let place =
                |(angle, from_axis): (f64, f64)| [from_axis * angle.cos(), from_axis * angle.sin()];
            let between = (1..steps as usize).map(|k| place((from.0 + step * k as f64, x)));
            let mut all = vec![place(from)];
            all.extend(between);
            all.push(place(to));
            Ok(all)
        };
        let mut corners = round(near_side)?;
        // Its own inner side clear of the section, where an end stands askew.
        if corners
            .iter()
            .any(|&p| super::length(p) >= from_axis - size)
        {
            return Err(failed("the faces that end it stand too far askew"));
        }
        corners.reverse();
        corners.extend(round(far)?);
        corners
    };
    let slice = [ProfileRegion {
        outer: ProfileLoop::Polygon(corners),
        holes: Vec::new(),
    }];
    let (slice, _) = extrude_profile_regions_checked(
        model,
        centre - axis * (2.0 * size),
        ahead,
        aside,
        &slice,
        4.0 * size,
        Some(axis),
        tol,
    )?;
    let op = BooleanOp::Intersection;
    let (mut body, _) = boolean_step(model, ring, slice, op, unchecked(), false).map_err(failed)?;
    for (k, end) in ends.iter().enumerate() {
        body = less_the_corner(ride, model, body, k, end)?;
    }
    Ok(body)
}

/// How much of the part `solid` is in `body` and in none of `others`. The model is left
/// as it was.
pub(super) fn left_by(
    model: &mut BRepModel,
    solid: SolidId,
    body: SolidId,
    others: &[SolidId],
) -> OperationResult<f64> {
    let mut found = None;
    let undone: OperationResult<()> = lifecycle::with_rollback(model, |model| {
        let part = stand_in_for(model, solid)?;
        let mut rest = body;
        let steps = others.iter().map(|&o| (o, BooleanOp::Difference));
        for (other, op) in steps.chain([(part, BooleanOp::Intersection)]) {
            rest = match boolean_step(model, rest, other, op, unchecked(), false) {
                Ok((rest, _)) => rest,
                Err(GeneralBooleanError::EmptyResult) => {
                    found = Some(0.0);
                    return Err(failed("only measured"));
                }
                Err(e) => return Err(failed(e)),
            };
        }
        found = Some(measured(model, rest)?);
        Err(failed("only measured"))
    });
    match (found, undone) {
        (Some(found), _) => Ok(found),
        (None, Err(e)) => Err(e),
        (None, Ok(())) => Err(failed("what a round shares with the part was not measured")),
    }
}

/// Whether the `round` made goes on past a face that ends it, along the cut, with
/// nothing of the part there.
pub(super) fn ends_in_the_open(ride: &Ride, model: &BRepModel, round: FaceId) -> bool {
    let Some(ends) = &ride.ends else {
        return false;
    };
    let near = ride.sheet.tol.distance();
    let loops = model.faces.get(round).map(|f| f.all_loops());
    let loops = loops.unwrap_or_default().into_iter();
    let loops = loops.filter_map(|l| model.loops.get(l));
    let mut points = loops
        .flat_map(|l| l.edges.iter().copied())
        .filter_map(|e| ride.sheet.track(model, e))
        .flatten();
    points.any(|(p, s)| {
        ends.iter().any(|end| {
            let mut short = end.short.iter().flatten();
            end.cut.stays(ride.sheet.lift(p, s)).abs() <= near
                && short.any(|(side, far)| side.along(p) > far + near)
        })
    })
}
