//! A round whose radius changes along its edge.
//!
//! On a straight edge between two flat faces, with the radius changing evenly,
//! every ball is the first one scaled about the point of the edge line where the
//! radius would come to nothing, so all of them touch one cone with its tip
//! there. The cone meets each face along the line of the ball's feet, and a flat
//! end cuts it in a conic: both exact. [`even_change`] makes that one.
//!
//! Any other course of the radius, or any other edge, takes the ball's own arc in
//! the section through its centre and its two feet, exact at each station, with a
//! spline through the stations between. [`along_stations`] sets as many stations
//! as it takes to hold the ball to the model's tolerance, or says it cannot.

use super::blend_graph::{BlendGraph, BlendRadius};
use super::slanted_end::{end_face, no_room, room_along, Caps};
use super::spine_solver::{
    effective_plane, solve_spine_for_edge_with_schedule, ParamTrim, SpineOptions, SpineRailSample,
};
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Curve, Line, NurbsCurve};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::{BallSection, VariableRadiusFillet};
use crate::primitives::surface::{Cone, Surface};
use crate::primitives::topology_builder::BRepModel;

/// The radius asked for along an edge, over `[0, 1]`.
pub(super) struct Course<'a> {
    pub at: &'a dyn Fn(f64) -> f64,
    /// Where, inside the edge, its rate of change jumps.
    pub bends: Vec<f64>,
    /// The part of the tolerance the fitted surface stays within, where another
    /// blend is to go on from it smoothly.
    pub close: f64,
}

/// A blend face's surface and borders before it goes into the model.
pub(super) struct Round {
    pub surface: Box<dyn Surface>,
    /// The curves on the first and on the second face, from the edge's start.
    pub feet: [Box<dyn Curve>; 2],
    /// At the start from the second face to the first, at the end back.
    pub caps: Caps,
    /// The ball's centre and radius at the edge's start and at its end.
    pub ends: [(Point3, f64); 2],
}

fn numeric(e: impl std::fmt::Display) -> OperationError {
    OperationError::NumericalError(format!("a round of changing radius: {e}"))
}

/// How many places a course is looked at to tell whether it is even or constant.
const LOOKS: usize = 64;

impl Course<'_> {
    /// Its radius at the start and at the end if it changes evenly between.
    fn even(&self, tol: Tolerance) -> Option<[f64; 2]> {
        let ends = [(self.at)(0.0), (self.at)(1.0)];
        (0..=LOOKS)
            .map(|i| i as f64 / LOOKS as f64)
            .chain(self.bends.iter().copied())
            .all(|t| {
                let line = ends[0] + (ends[1] - ends[0]) * t;
                ((self.at)(t) - line).abs() <= tol.distance()
            })
            .then_some(ends)
    }

    /// Its one radius, if it has only one.
    pub(super) fn constant(&self, tol: Tolerance) -> Option<f64> {
        let [a, b] = self.even(tol)?;
        ((a - b).abs() <= tol.distance()).then_some(a)
    }
}

/// The balls at `count` stations spread evenly over `[from, to]` of the edge.
fn balls(
    model: &BRepModel,
    edge: EdgeId,
    sides: [FaceId; 2],
    course: &Course<'_>,
    [from, to]: [f64; 2],
    count: usize,
    tol: Tolerance,
) -> OperationResult<Vec<SpineRailSample>> {
    let schedule = (0..count)
        .map(|i| from + (to - from) * i as f64 / (count - 1) as f64)
        .map(|t| (t, (course.at)(t)))
        .collect();
    let options = SpineOptions {
        tolerance: tol,
        min_samples: count,
        max_samples: count,
        edge_param_trim: ParamTrim {
            t_start: from,
            t_end: to,
        },
        ..SpineOptions::default()
    };
    let rail = solve_spine_for_edge_with_schedule(
        model,
        edge,
        sides[0],
        sides[1],
        &BlendRadius::Variable(schedule),
        &options,
    )?;
    match rail {
        Some(rail) if rail.samples.len() == count => Ok(rail.samples),
        _ => Err(OperationError::InternalError(format!(
            "no balls along edge {edge}"
        ))),
    }
}

/// The round of `edge` between the faces `sides`.
pub(super) fn round(
    model: &BRepModel,
    edge: EdgeId,
    sides: [FaceId; 2],
    course: &Course<'_>,
    graph: &BlendGraph,
    tol: Tolerance,
) -> OperationResult<Round> {
    let flat = |f: FaceId| {
        let surface = model.faces.get(f).map(|f| f.surface_id);
        surface
            .and_then(|s| model.surfaces.get(s))
            .is_some_and(|s| effective_plane(s, &tol).is_some())
    };
    let straight = model
        .edges
        .get(edge)
        .and_then(|e| model.curves.get(e.curve_id))
        .is_some_and(|c| c.is_linear(tol));
    match course.even(tol) {
        Some(_) if straight && sides.into_iter().all(flat) => {
            even_change(model, edge, sides, course, graph, tol)
        }
        _ => along_stations(model, edge, sides, course, tol),
    }
}

fn even_change(
    model: &BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    course: &Course<'_>,
    graph: &BlendGraph,
    tol: Tolerance,
) -> OperationResult<Round> {
    let missing = || OperationError::InvalidGeometry(format!("edge {edge_id} has no ends"));
    let edge = model.edges.get(edge_id).ok_or_else(missing)?;
    let vertices = [edge.start_vertex, edge.end_vertex];
    let mut corners = [Point3::ORIGIN; 2];
    for (c, v) in corners.iter_mut().zip(vertices) {
        *c = Point3::from(model.vertices.get(v).ok_or_else(missing)?.position);
    }
    let length = corners[0].distance(&corners[1]);
    let along = (corners[1] - corners[0]).normalize().map_err(numeric)?;
    // Two balls give the lot. The solver wants a few more.
    let found = balls(model, edge_id, sides, course, [0.0, 1.0], 4, tol)?;
    let (Some(first), Some(last)) = (found.first(), found.last()) else {
        return Err(missing());
    };
    let (small, large) = if first.radius < last.radius {
        (first, last)
    } else {
        (last, first)
    };
    let grows = large.radius - small.radius;
    let track = large.center - small.center;
    if grows >= track.magnitude() - tol.distance() {
        return Err(OperationError::InvalidGeometry(format!(
            "the radius goes from {} to {} over edge {edge_id}, {length:.4} long: the larger ball \
             would hold the smaller one. It has to change more slowly",
            first.radius, last.radius
        )));
    }
    // Where the radius would be nothing.
    let tip = small.center - track * (small.radius / grows);
    let axis = track.normalize().map_err(numeric)?;
    let half_angle = (grows / track.magnitude()).asin();
    let feet = [large.contact_a, large.contact_b].map(|p| p - tip);

    let mut meets = [[Point3::ORIGIN; 2]; 2];
    let mut heights = [f64::INFINITY, f64::NEG_INFINITY];
    let mut caps = Vec::with_capacity(2);
    for k in [0, 1] {
        let ball = if k == 0 { first } else { last };
        let face = end_face(model, vertices[k], sides, graph);
        let square = face.map_or(along, |(n, _)| n);
        let out = corners[k] - tip;
        for (meet, foot) in meets[k].iter_mut().zip(feet) {
            // Along the line of feet from the tip to the end.
            let reach = square.dot(&out) / square.dot(&foot);
            if !(reach.is_finite() && reach * foot.magnitude() > tol.distance()) {
                return Err(OperationError::InvalidGeometry(format!(
                    "the round of edge {edge_id} comes to nothing before it reaches the face it \
                     ends on"
                )));
            }
            *meet = tip + foot * reach;
        }
        if let Some((_, borders)) = face {
            for (border, p) in borders.into_iter().zip(meets[k]) {
                room_along(model, border, p.distance(&corners[k]), ball.radius)?;
            }
        }
        for p in [meets[k][0], meets[k][1], corners[k]] {
            let h = (p - tip).dot(&axis);
            heights = [heights[0].min(h), heights[1].max(h)];
        }
        let [a, b] = meets[k];
        let [from, to] = if k == 0 { [b, a] } else { [a, b] };
        caps.push(conic(tip, axis, half_angle, from, corners[k], to)?);
    }
    for side in [0, 1] {
        let left = (meets[1][side] - meets[0][side]).dot(&along);
        if left <= tol.distance() {
            return Err(no_room(edge_id, length, length - left, large.radius));
        }
    }

    // The patch lies about `u = pi`, clear of where `u` starts over.
    let out = corners[0] - tip;
    let mut cone = Cone::new(tip, axis, half_angle).map_err(numeric)?;
    cone.ref_dir = (axis * out.dot(&axis) - out).normalize().map_err(numeric)?;
    cone.height_limits = Some(heights);
    let line =
        |side: usize| -> Box<dyn Curve> { Box::new(Line::new(meets[0][side], meets[1][side])) };
    let mut caps = caps.into_iter();
    let caps = caps.next().zip(caps.next()).ok_or_else(missing)?;
    Ok(Round {
        surface: Box::new(cone),
        feet: [line(0), line(1)],
        caps,
        ends: [first, last].map(|s| (s.center, s.radius)),
    })
}

/// Where a flat face through `corner` cuts the cone, between two points of it
/// where the cone touches planes through `corner`: a quadratic, exact.
fn conic(
    tip: Point3,
    axis: Vector3,
    half_angle: f64,
    from: Point3,
    corner: Point3,
    to: Point3,
) -> OperationResult<Box<dyn Curve>> {
    // From the middle of the chord to the corner it is on the cone once, at the
    // curve's middle: `|x|^2 cos^2 a = (x . axis)^2`.
    let middle = from + (to - from) * 0.5;
    // Written across the axis and along it, `|across|^2 cos^2 a` against
    // `along^2 sin^2 a`: where the radius hardly changes the tip is far off, and
    // the plain form would be a small difference of two huge numbers.
    let parts = |p: Vector3| {
        let along = p.dot(&axis);
        (along, p - axis * along)
    };
    let (m, d) = (parts(middle - tip), parts(corner - middle));
    let (s2, c2) = (half_angle.sin().powi(2), half_angle.cos().powi(2));
    let form = |p: (f64, Vector3), q: (f64, Vector3)| s2 * p.0 * q.0 - c2 * p.1.dot(&q.1);
    let (a, b, c) = (form(d, d), form(m, d), form(m, m));
    // Inside at the middle (c > 0), outside at the corner (a + 2b + c < 0).
    let root = (b * b - a * c).max(0.0).sqrt();
    let s = [c / (root - b), c / (-root - b)]
        .into_iter()
        .find(|s| *s > 0.0 && *s < 1.0)
        .ok_or_else(|| numeric("its end does not cut it"))?;
    let weight = s / (1.0 - s);
    NurbsCurve::new(
        2,
        vec![from, corner, to],
        vec![1.0, weight, 1.0],
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    )
    .map(|c| Box::new(c) as Box<dyn Curve>)
    .map_err(numeric)
}

/// Pieces a stretch without a bend is first cut into, and how often they are
/// halved before the course is given up.
const PIECES: usize = 8;
const HALVINGS: usize = 7;

fn along_stations(
    model: &BRepModel,
    edge: EdgeId,
    sides: [FaceId; 2],
    course: &Course<'_>,
    tol: Tolerance,
) -> OperationResult<Round> {
    let mut stops = vec![0.0];
    stops.extend(
        course
            .bends
            .iter()
            .copied()
            .filter(|t| *t > 0.0 && *t < 1.0),
    );
    stops.push(1.0);
    let mut stretches = Vec::new();
    for w in stops.windows(2) {
        stretches.push(stretch(model, edge, sides, course, [w[0], w[1]], tol)?);
    }
    let surface = VariableRadiusFillet::through_balls(&stretches).map_err(numeric)?;
    let [start, end] = surface.end_sections().map_err(numeric)?;
    let ends = [
        stretches.first().and_then(|s| s.first()),
        stretches.last().and_then(|s| s.last()),
    ];
    let [Some(first), Some(last)] = ends else {
        return Err(numeric("no stations"));
    };
    let ends = [first, last].map(|s| (s.centre, s.centre.distance(&s.feet[0])));
    Ok(Round {
        feet: [surface.contact1.clone_box(), surface.contact2.clone_box()],
        surface: Box::new(surface),
        caps: (Box::new(start), Box::new(end)),
        ends,
    })
}

/// Stations over one stretch, enough that the balls half-way between them, which
/// the surface was not told of, touch it within the tolerance.
fn stretch(
    model: &BRepModel,
    edge: EdgeId,
    sides: [FaceId; 2],
    course: &Course<'_>,
    over: [f64; 2],
    tol: Tolerance,
) -> OperationResult<Vec<BallSection>> {
    let mut off = f64::INFINITY;
    for k in 0..HALVINGS {
        let count = (PIECES << k) * 2 + 1;
        let all: Vec<BallSection> = balls(model, edge, sides, course, over, count, tol)?
            .iter()
            .map(|s| BallSection {
                at: s.edge_parameter,
                centre: s.center,
                feet: [s.contact_a, s.contact_b],
            })
            .collect();
        let told: Vec<BallSection> = all.iter().step_by(2).copied().collect();
        let tried = VariableRadiusFillet::through_balls(std::slice::from_ref(&told));
        let tried = tried.map_err(numeric)?;
        off = 0.0;
        for s in all.iter().skip(1).step_by(2) {
            let radius = s.centre.distance(&s.feet[0]);
            for v in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let p = tried.point_at(s.at, v).map_err(numeric)?;
                off = off.max((p.distance(&s.centre) - radius).abs());
            }
            for (v, foot) in [(0.0, s.feet[0]), (1.0, s.feet[1])] {
                off = off.max(tried.point_at(s.at, v).map_err(numeric)?.distance(&foot));
            }
        }
        if off <= tol.distance() * course.close {
            return Ok(all);
        }
    }
    Err(OperationError::InvalidGeometry(format!(
        "the round of edge {edge} stays {off:.1e} off its ball between the stations: its radius \
         changes too sharply"
    )))
}
