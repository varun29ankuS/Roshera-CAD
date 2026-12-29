//! Whether a round fits beside its edge.
//!
//! What has to fit is what the round takes of each face: where the ball touches
//! it, square across from the edge. On two flat faces that is the radius times
//! `tan(t/2)`, `t` being how much the surface turns at the edge: next to nothing
//! at an edge that is all but flat, several radii at a sharp one. At each end of
//! the edge that line meets the next edge round the face, which has to be long
//! enough, for this blend and for any that starts from its other end. Between
//! its ends the round may not reach whatever else bounds the face.

use super::blend_graph::BlendRadius;
use super::fillet_clearance::into_face;
use super::slanted_end::rounded_down;
use super::spine_solver::{effective_plane, solve_spine_for_edge_with_schedule, SpineOptions};
use super::OperationError;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Where a blended edge has too little room for its round.
#[derive(Debug, Clone, Copy)]
pub(super) struct Short {
    /// The edge that is blended.
    pub edge: EdgeId,
    /// The edge beside it that is too short, or the one across the face that is
    /// too near.
    pub border: EdgeId,
    /// The face, where it is not wide enough up to `border`.
    pub across: Option<FaceId>,
    /// How long the border is, or how far off.
    pub length: f64,
    /// The radius asked for there, and what is taken of that length.
    pub radius: f64,
    pub taken: f64,
    /// The radius at which it is just long enough, the radii of a call changed
    /// alike.
    pub largest: f64,
}

/// The refusal of a round that has no room beside its edge.
pub(super) fn no_room_beside(short: &Short) -> OperationError {
    let taken = if short.taken.is_finite() {
        format!("takes {:.4} of", short.taken)
    } else {
        "goes past".to_string()
    };
    let largest = rounded_down(short.largest);
    if let Some(face) = short.across {
        return OperationError::InvalidGeometry(format!(
            "a round of {} on edge {} {taken} face {face}, which is {:.4} wide there, up to edge \
             {}: the largest that fits is just under {largest}",
            short.radius, short.edge, short.length, short.border
        ));
    }
    OperationError::InvalidGeometry(format!(
        "a round of {} on edge {} {taken} edge {}, which is {:.4} long: the largest that fits is \
         just under {largest}",
        short.radius, short.edge, short.border, short.length
    ))
}

/// Which edge beside `edge` a round of it runs out of, the one it runs out of
/// first. `radius_at` gives the radius a blended edge has at one of its ends, and
/// nothing for an edge that stays sharp.
pub(super) fn short_beside(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    radius_at: &dyn Fn(EdgeId, VertexId) -> Option<f64>,
    tol: Tolerance,
) -> Option<Short> {
    let ends = {
        let e = model.edges.get(edge)?;
        if e.is_loop() {
            return None;
        }
        [e.start_vertex, e.end_vertex]
    };
    let mut worst: Option<Short> = None;
    for vertex in ends {
        for face in faces {
            let Some(border) = next_round(model, face, edge, vertex) else {
                continue;
            };
            let Some(short) = short_at(model, edge, faces, face, border, vertex, radius_at, tol)
            else {
                continue;
            };
            if worst.is_none_or(|w| short.largest < w.largest) {
                worst = Some(short);
            }
        }
    }
    worst
}

#[allow(clippy::too_many_arguments)] // Reason: one corner of one face, each argument a part of it.
fn short_at(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    face: FaceId,
    border: EdgeId,
    vertex: VertexId,
    radius_at: &dyn Fn(EdgeId, VertexId) -> Option<f64>,
    tol: Tolerance,
) -> Option<Short> {
    let radius = radius_at(edge, vertex)?;
    let length = model
        .edges
        .get(border)?
        .compute_arc_length(&model.curves, tol)
        .ok()?;
    // Also what a blend coming the other way along the border takes of it.
    let far = other_end(model, border, vertex)?;
    let opposite = next_round(model, face, border, far)
        .filter(|&e| e != edge)
        .and_then(|e| Some((e, radius_at(e, far)?)))
        .and_then(|(e, r)| Some((e, both_faces(model, e)?, r)));
    let need = |scale: f64| -> Option<f64> {
        // A border that is blended too gives way as well: the two rounds meet
        // inside the face, not on it.
        let own = |v: VertexId| {
            let r = radius_at(border, v)? * scale;
            let faces = both_faces(model, border)?;
            reach_on(model, border, faces, face, v, r, tol)
        };
        let mine = along_border(
            model,
            edge,
            faces,
            face,
            border,
            vertex,
            [radius * scale, own(vertex).unwrap_or(0.0)],
            tol,
        )?;
        let theirs = opposite.and_then(|(e, faces, r)| {
            let r = [r * scale, own(far).unwrap_or(0.0)];
            along_border(model, e, faces, face, border, far, r, tol)
        });
        Some(mine + theirs.unwrap_or(0.0))
    };
    let taken = need(1.0)?;
    if taken <= length + tol.distance() {
        return None;
    }
    // The least that is too much, by halves: on curved faces what a round takes
    // does not go as its radius.
    let (mut fits, mut not) = (0.0, 1.0);
    while (not - fits) * radius > 0.5 * tol.distance() {
        let mid = 0.5 * (fits + not);
        if need(mid).is_some_and(|n| n <= length) {
            fits = mid;
        } else {
            not = mid;
        }
    }
    Some(Short {
        edge,
        border,
        across: None,
        length,
        radius,
        taken,
        largest: fits * radius,
    })
}

/// How far along `border`, from `vertex`, the ball of `radius` on `edge` touches
/// `face`, the border's own round starting `own` from it. Infinite where the
/// border never gets that far from the edge. `None` where the edge goes on
/// smoothly in the border: then it is no end. Where the face turns back at the
/// corner the round leaves the border alone, and one of the border itself starts
/// before it: less than nothing is taken.
#[allow(clippy::too_many_arguments)] // Reason: as `short_at`.
fn along_border(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    face: FaceId,
    border: EdgeId,
    vertex: VertexId,
    [radius, own]: [f64; 2],
    tol: Tolerance,
) -> Option<f64> {
    let corner = Point3::from(model.vertices.get(vertex)?.position);
    let along = leaving(model, edge, vertex)?;
    let across = leaving(model, border, vertex)?;
    // On from the edge, or straight back along it.
    if along.cross(&across).magnitude() <= tol.angle().sin() {
        return None;
    }
    let from_edge = |p: Point3| {
        let d = p - corner;
        (d - along * d.dot(&along)).magnitude()
    };
    let reach = reach_on(model, edge, faces, face, vertex, radius, tol)?;
    let e = model.edges.get(border)?;
    let forward = e.start_vertex == vertex;
    let at = |t: f64| {
        e.evaluate(if forward { t } else { 1.0 - t }, &model.curves)
            .ok()
    };
    let curve = model.curves.get(e.curve_id)?;
    if curve.is_linear(tol) {
        let inward =
            straight(model, edge, tol).and_then(|(_, runs, _)| into_face(model, face, edge, runs));
        // Which way round the corner the border is, where the face is flat.
        let (cos, sin) = match inward {
            Some(inward) => (along.dot(&across), inward.dot(&across)),
            None => (0.0, along.cross(&across).magnitude()),
        };
        if sin < 0.0 && own == 0.0 {
            return Some(0.0);
        }
        return Some((reach + own * cos) / sin);
    }
    // The first place the border is as far from the edge as the foot.
    const STEPS: usize = 64;
    let length = e.compute_arc_length(&model.curves, tol).ok()?;
    let mut before = 0.0;
    for i in 1..=STEPS {
        let t = i as f64 / STEPS as f64;
        if from_edge(at(t)?) >= reach - tol.distance() {
            let (mut lo, mut hi) = (before, t);
            while (hi - lo) * length > 0.1 * tol.distance() {
                let mid = 0.5 * (lo + hi);
                if from_edge(at(mid)?) >= reach {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return Some(hi * length);
        }
        before = t;
    }
    Some(f64::INFINITY)
}

/// How far from `edge`, square across, the ball of `radius` at its end `vertex`
/// touches `face`.
fn reach_on(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    face: FaceId,
    vertex: VertexId,
    radius: f64,
    tol: Tolerance,
) -> Option<f64> {
    let corner = Point3::from(model.vertices.get(vertex)?.position);
    let along = leaving(model, edge, vertex)?;
    let options = SpineOptions {
        tolerance: tol,
        min_samples: 4,
        ..SpineOptions::default()
    };
    let schedule = BlendRadius::Constant(radius);
    let rail =
        solve_spine_for_edge_with_schedule(model, edge, faces[0], faces[1], &schedule, &options)
            .ok()
            .flatten()?;
    let at_start = model.edges.get(edge)?.start_vertex == vertex;
    let ball = if at_start {
        rail.samples.first()
    } else {
        rail.samples.last()
    }?;
    let foot = if face == faces[0] {
        ball.contact_a
    } else {
        ball.contact_b
    };
    let d = foot - corner;
    Some((d - along * d.dot(&along)).magnitude())
}

/// Which way an edge leaves one of its ends.
fn leaving(model: &BRepModel, edge: EdgeId, vertex: VertexId) -> Option<Vector3> {
    let e = model.edges.get(edge)?;
    let forward = e.start_vertex == vertex;
    let t = e
        .tangent_at(if forward { 0.0 } else { 1.0 }, &model.curves)
        .ok()?
        .normalize()
        .ok()?;
    Some(if forward { t } else { -t })
}

fn other_end(model: &BRepModel, edge: EdgeId, vertex: VertexId) -> Option<VertexId> {
    let e = model.edges.get(edge)?;
    (!e.is_loop()).then_some(if e.start_vertex == vertex {
        e.end_vertex
    } else {
        e.start_vertex
    })
}

/// The edge next to `edge` at `vertex` round `face`.
fn next_round(model: &BRepModel, face: FaceId, edge: EdgeId, vertex: VertexId) -> Option<EdgeId> {
    let face = model.faces.get(face)?;
    let touches = |e: EdgeId| {
        model
            .edges
            .get(e)
            .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
    };
    std::iter::once(&face.outer_loop)
        .chain(&face.inner_loops)
        .filter_map(|&l| model.loops.get(l))
        .find_map(|l| {
            let n = l.edges.len();
            let i = l.edges.iter().position(|&e| e == edge)?;
            [(i + 1) % n, (i + n - 1) % n]
                .into_iter()
                .filter_map(|j| l.edges.get(j).copied())
                .find(|&e| e != edge && touches(e))
        })
}

fn both_faces(model: &BRepModel, edge: EdgeId) -> Option<[FaceId; 2]> {
    let (a, b) = super::fillet::get_adjacent_faces_safe(model, edge).ok()?;
    Some([a, b])
}

/// Which boundary of the flat faces beside the straight `edge` its round reaches
/// between its ends, the one it reaches first. `course` gives the radius of a
/// blended edge at a parameter of it, and nothing for one that stays sharp; it
/// runs evenly between `stations`.
pub(super) fn short_across(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    course: &dyn Fn(EdgeId, f64) -> Option<f64>,
    stations: &[f64],
    tol: Tolerance,
) -> Option<Short> {
    let line = straight(model, edge, tol)?;
    let reach = reach_of_one(model, faces, tol)?;
    let views = faces.map(|face| View::new(model, edge, line, face, tol));
    let met = |scale: f64| -> Option<Short> {
        let course = |e: EdgeId, t: f64| course(e, t).map(|r| r * scale);
        views
            .iter()
            .flatten()
            .filter_map(|v| v.met(model, reach, &course, stations, tol))
            .max_by(|a, b| (a.taken / a.length).total_cmp(&(b.taken / b.length)))
    };
    let mut worst = met(1.0)?;
    // Where the contact lines end moves with the radius: by halves.
    let (mut fits, mut not) = (0.0, 1.0);
    while (not - fits) * worst.radius > 0.5 * tol.distance() {
        let mid = 0.5 * (fits + not);
        if met(mid).is_none() {
            fits = mid;
        } else {
            not = mid;
        }
    }
    worst.largest = fits * worst.radius;
    Some(worst)
}

/// A flat face seen from a straight edge of it: distances along the edge and
/// square across from it.
struct View {
    edge: EdgeId,
    face: FaceId,
    length: f64,
    borders: Vec<Border>,
}

impl View {
    fn new(
        model: &BRepModel,
        edge: EdgeId,
        (from, along, length): (Point3, Vector3, f64),
        face: FaceId,
        tol: Tolerance,
    ) -> Option<Self> {
        let e = model.edges.get(edge)?;
        let across = into_face(model, face, edge, along)?;
        let borders = model
            .faces
            .get(face)?
            .all_loops()
            .into_iter()
            .filter_map(|l| model.loops.get(l))
            .flat_map(|l| l.edges.iter().copied())
            .filter(|&b| b != edge)
            .filter_map(|id| Border::new(model, id, face, e, (from, along, across), tol))
            .collect();
        Some(Self {
            edge,
            face,
            length,
            borders,
        })
    }

    /// Where the round of the edge, touching the face `reach` times its radius
    /// from it, meets a boundary or the round of one.
    fn met(
        &self,
        model: &BRepModel,
        reach: f64,
        course: &dyn Fn(EdgeId, f64) -> Option<f64>,
        stations: &[f64],
        tol: Tolerance,
    ) -> Option<Short> {
        // Past its end the edge's contact line has given way to a corner: what
        // lies across from there is not across from this round.
        let extent = contact_extent(model, self.edge, self.face, course, stations, tol);
        let [lo, hi] = extent.unwrap_or([0.0, self.length]);
        // Between these every distance and every radius runs evenly.
        let mut stops: Vec<f64> = stations.iter().map(|t| t * self.length).collect();
        stops.extend([lo, hi]);
        let corners = self.borders.iter().flat_map(|b| &b.points);
        stops.extend(corners.map(|p| p[0]));
        let widest = stations
            .iter()
            .filter_map(|&t| course(self.edge, t))
            .fold(0.0, f64::max);
        let mut worst: Option<Short> = None;
        for border in self.borders.iter().filter(|b| !b.beside) {
            if border.clear_of(widest * reach, course, stations) {
                continue;
            }
            let round = border.round(model, self.face, course, stations, tol);
            let mut looks = stops.clone();
            looks.extend(round.iter().flat_map(|r| r.over));
            // Just to either side: a border may start or end there.
            let looks = looks
                .iter()
                .flat_map(|s| [s - tol.distance(), s + tol.distance()]);
            for s in looks.filter(|&s| s > lo.max(0.0) && s < hi.min(self.length)) {
                let met = match &round {
                    Some(r) => r.at(s),
                    None => self.first_border(border, s).map(|(far, share)| {
                        let own = course(border.id, share).and_then(|r| border.taken(r));
                        (far, own.unwrap_or(0.0))
                    }),
                };
                let Some((far, others)) = met else {
                    continue;
                };
                let radius = course(self.edge, s / self.length)?;
                let taken = radius * reach + others;
                // The two looks to either side of a stop are a tolerance off.
                if taken <= far + 2.0 * tol.distance() {
                    continue;
                }
                if worst.is_none_or(|w| taken / far > w.taken / w.length) {
                    worst = Some(Short {
                        edge: self.edge,
                        border: border.id,
                        across: Some(self.face),
                        length: far,
                        radius,
                        taken,
                        largest: radius,
                    });
                }
            }
        }
        worst
    }

    /// How far off `border` is at `s`, and at which share of it, where nothing
    /// else is nearer.
    fn first_border(&self, border: &Border, s: f64) -> Option<(f64, f64)> {
        let (far, share) = border.first_met(s)?;
        let nearer = |b: &Border| b.id != border.id && b.first_met(s).is_some_and(|(d, _)| d < far);
        (!self.borders.iter().any(nearer)).then_some((far, share))
    }
}

/// Between which distances from its start the round of one radius on the straight
/// `edge` touches the flat `face` along a line: to where that line meets the one
/// of the round beside it, or the edge beside it where that stays sharp. `None`
/// where a radius changes or an edge beside it is not straight.
fn contact_extent(
    model: &BRepModel,
    edge: EdgeId,
    face: FaceId,
    course: &dyn Fn(EdgeId, f64) -> Option<f64>,
    stations: &[f64],
    tol: Tolerance,
) -> Option<[f64; 2]> {
    let one_reach = |e: EdgeId| -> Option<f64> {
        let radius = course(e, 0.0)?;
        let even = |&t: &f64| course(e, t).is_some_and(|r| r == radius);
        if !stations.iter().chain([&1.0]).all(even) {
            return None;
        }
        Some(radius * reach_of_one(model, both_faces(model, e)?, tol)?)
    };
    let (_, runs, length) = straight(model, edge, tol)?;
    let inward = into_face(model, face, edge, runs)?;
    let reach = one_reach(edge)?;
    let e = model.edges.get(edge)?;
    let mut cut = [0.0; 2];
    for (cut, vertex) in cut.iter_mut().zip([e.start_vertex, e.end_vertex]) {
        let border = next_round(model, face, edge, vertex)?;
        straight(model, border, tol)?;
        let own = if course(border, 0.0).is_some() {
            one_reach(border)?
        } else {
            0.0
        };
        let along = leaving(model, edge, vertex)?;
        let across = leaving(model, border, vertex)?;
        let sin = inward.dot(&across);
        if sin.abs() > tol.angle().sin() {
            *cut = (own + reach * along.dot(&across)) / sin;
        }
    }
    Some([cut[0], length - cut[1]])
}

/// The line along which the round of a straight border touches the face, seen
/// from the edge.
struct Contact {
    /// Between which distances along the edge.
    over: [f64; 2],
    /// How far off the border is at the edge's start, and how that changes.
    far: f64,
    slope: f64,
    /// How much nearer the contact is than the border.
    taken: f64,
}

impl Contact {
    fn at(&self, s: f64) -> Option<(f64, f64)> {
        let [a, b] = self.over;
        let far = self.far + self.slope * s;
        (s > a && s < b && far > 0.0).then_some((far, self.taken))
    }
}

/// A boundary of a face seen from a straight edge of it: points as distance
/// along the edge and away from it.
struct Border {
    id: EdgeId,
    /// It starts from an end of the edge.
    beside: bool,
    points: Vec<[f64; 2]>,
    /// How far off it a round of radius 1 on it touches the face, and how much of
    /// a step along it goes along the edge; none where it is not straight or runs
    /// square to the edge.
    reach: Option<(f64, f64)>,
    /// It is straight and the face lies on the edge's side of it.
    facing: bool,
}

impl Border {
    fn new(
        model: &BRepModel,
        id: EdgeId,
        face: FaceId,
        edge: &crate::primitives::edge::Edge,
        (from, along, across): (Point3, Vector3, Vector3),
        tol: Tolerance,
    ) -> Option<Self> {
        /// Chords a curve that is not straight is looked at in.
        const CHORDS: usize = 256;
        let b = model.edges.get(id)?;
        let curve = model.curves.get(b.curve_id)?;
        let chords = if curve.is_linear(tol) { 1 } else { CHORDS };
        let points = (0..=chords)
            .map(|k| {
                let p = b.evaluate(k as f64 / chords as f64, &model.curves).ok()? - from;
                Some([p.dot(&along), p.dot(&across)])
            })
            .collect::<Option<_>>()?;
        let ends = [edge.start_vertex, edge.end_vertex];
        let runs = straight(model, id, tol).map(|(_, runs, _)| runs);
        let reach = runs
            .map(|runs| runs.dot(&along).abs())
            .filter(|&slant| slant > tol.angle().sin())
            .and_then(|slant| Some((reach_of_one(model, both_faces(model, id)?, tol)?, slant)));
        let inward = runs.and_then(|runs| into_face(model, face, id, runs));
        Some(Self {
            id,
            beside: ends.contains(&b.start_vertex) || ends.contains(&b.end_vertex),
            points,
            reach,
            facing: inward.is_some_and(|i| i.dot(&across) < 0.0),
        })
    }

    /// What a round of `radius` on it takes, square across from the edge.
    fn taken(&self, radius: f64) -> Option<f64> {
        self.reach.map(|(reach, slant)| radius * reach / slant)
    }

    /// Whether neither it nor a round on it comes within `depth` of the edge.
    fn clear_of(
        &self,
        depth: f64,
        course: &dyn Fn(EdgeId, f64) -> Option<f64>,
        stations: &[f64],
    ) -> bool {
        let own = match (course(self.id, 0.0), self.reach) {
            (Some(r), Some((reach, _))) => {
                if !stations.iter().all(|&t| course(self.id, t) == Some(r)) {
                    return false;
                }
                r * reach
            }
            _ => 0.0,
        };
        self.points.iter().all(|p| p[1] - own > depth)
    }

    /// Where the round of one radius on a straight border that faces the edge
    /// touches the face.
    fn round(
        &self,
        model: &BRepModel,
        face: FaceId,
        course: &dyn Fn(EdgeId, f64) -> Option<f64>,
        stations: &[f64],
        tol: Tolerance,
    ) -> Option<Contact> {
        let radius = course(self.id, 0.0)?;
        let taken = self.taken(radius).filter(|_| self.facing)?;
        let extent = contact_extent(model, self.id, face, course, stations, tol)
            .filter(|[from, to]| from < to)?;
        let &[[s0, d0], [s1, d1]] = self.points.as_slice() else {
            return None;
        };
        let (_, _, length) = straight(model, self.id, tol)?;
        let slope = (d1 - d0) / (s1 - s0);
        // The contact lies off the border square to it, so also along the edge.
        let shift = taken * slope / (1.0 + slope * slope);
        let mut over = extent.map(|t| s0 + (s1 - s0) * t / length + shift);
        over.sort_by(f64::total_cmp);
        Some(Contact {
            over,
            far: d0 - slope * s0,
            slope,
            taken,
        })
    }

    /// How far from the edge the border first is, square across from `s`, and at
    /// which share of the border.
    fn first_met(&self, s: f64) -> Option<(f64, f64)> {
        let chords = self.points.len().saturating_sub(1) as f64;
        let mut met: Option<(f64, f64)> = None;
        for (i, w) in self.points.windows(2).enumerate() {
            let [[s0, d0], [s1, d1]] = [w[0], w[1]];
            if (s0 - s) * (s1 - s) > 0.0 || s0 == s1 {
                continue;
            }
            let t = (s - s0) / (s1 - s0);
            let d = d0 + (d1 - d0) * t;
            if d > 0.0 && met.is_none_or(|(m, _)| d < m) {
                met = Some((d, (i as f64 + t) / chords));
            }
        }
        met
    }
}

/// Where a straight edge starts, which way it runs and how far.
fn straight(model: &BRepModel, edge: EdgeId, tol: Tolerance) -> Option<(Point3, Vector3, f64)> {
    let e = model.edges.get(edge)?;
    if e.is_loop() || !model.curves.get(e.curve_id)?.is_linear(tol) {
        return None;
    }
    let from = e.evaluate(0.0, &model.curves).ok()?;
    let whole = e.evaluate(1.0, &model.curves).ok()? - from;
    Some((from, whole.normalize().ok()?, whole.magnitude()))
}

/// How far from the edge between two flat faces a ball of radius 1 touches them.
fn reach_of_one(model: &BRepModel, faces: [FaceId; 2], tol: Tolerance) -> Option<f64> {
    let normal = |f: FaceId| {
        let face = model.faces.get(f)?;
        let plane = effective_plane(model.surfaces.get(face.surface_id)?, &tol)?;
        Some(plane.normal * face.orientation.sign())
    };
    let (a, b) = (normal(faces[0])?, normal(faces[1])?);
    let reach = a.cross(&b).magnitude() / (1.0 + a.dot(&b));
    reach.is_finite().then_some(reach)
}
