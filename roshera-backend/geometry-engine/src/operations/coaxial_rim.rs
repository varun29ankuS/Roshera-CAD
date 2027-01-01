//! Rounds and bevels of a closed rim between two faces turned about one axis:
//! any two of a plane square to it, a cylinder, a cone, a sphere, a torus and any
//! other curve turned about it ([`meridian`]).
//!
//! All of it lies in the half-plane from the axis outward, where each face is a
//! line, an arc or that curve, and the rim one point. A ball rolled round the rim
//! keeps to the lines and arcs its radius away from the two; where they cross is
//! its centre, and the feet of that on the faces are where it touches them. Turned
//! about the axis its arc is a torus, or a sphere where the centre is on the
//! axis. A bevel is the line between two feet, and turns into a cone, a cylinder
//! or a flat ring. All exact, so one section serves every pair.

use super::diagnostics::BlendFailure;
use super::edge_classification::signed_tangent_of_two;
use super::feasibility::validate_radius_against_curvature;
use super::fillet::{get_face_oriented_normal, runs_round};
use super::orientation::orient_face_for_outward_at;
use super::section_round;
use super::slanted_end::rounded_down;
use super::spine_solver::effective_plane;
use super::{OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::{Arc, Circle, Curve, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeId, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::r#loop::{Loop, LoopId, LoopType};
use crate::primitives::surface::{
    Cone, Cylinder, Plane, Sphere, Surface, SurfaceOfRevolution, Torus,
};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::f64::consts::{PI, TAU};

mod leaning;
mod meridian;
mod open;

pub(super) use leaning::{round_fits, round_part, round_whole};
use meridian::{rolled, Meridian};
pub(super) use open::{ball_arc, blend_part};

/// What to make of a rim, the first of two faces first.
#[derive(Debug, Clone, Copy)]
pub(super) enum Size {
    Round(f64),
    /// How far from the rim the bevel starts on each face.
    Bevel([f64; 2]),
    /// How far on the first face, and its angle to that face there.
    Slope(f64, f64),
    /// Another curve from where the ball of `radius` touches the one face to where
    /// it touches the other. `asked` is the number the caller gave for it.
    Shaped {
        radius: f64,
        section: section_round::Section,
        asked: f64,
    },
}

impl Size {
    fn scaled(self, by: f64) -> Self {
        match self {
            Size::Round(r) => Size::Round(r * by),
            Size::Bevel([a, b]) => Size::Bevel([a * by, b * by]),
            Size::Slope(d, angle) => Size::Slope(d * by, angle),
            Size::Shaped {
                radius,
                section,
                asked,
            } => Size::Shaped {
                radius: radius * by,
                section,
                asked: asked * by,
            },
        }
    }

    /// The number it is asked for by.
    fn first(self) -> f64 {
        match self {
            Size::Round(r) => r,
            Size::Bevel([a, _]) => a,
            Size::Slope(d, _) => d,
            Size::Shaped { asked, .. } => asked,
        }
    }
}

/// A point or a direction of the half-plane: away from the axis, and along it.
type P = [f64; 2];

fn add(a: P, b: P, by: f64) -> P {
    [a[0] + b[0] * by, a[1] + b[1] * by]
}

fn sub(a: P, b: P) -> P {
    add(a, b, -1.0)
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn length(a: P) -> f64 {
    a[0].hypot(a[1])
}

/// A quarter turn from `a`.
fn turned(a: P) -> P {
    [-a[1], a[0]]
}

/// The curve a face is in the half-plane, through the rim.
#[derive(Debug, Clone)]
enum Track {
    Line,
    Arc { centre: P, radius: f64 },
    Curve(Meridian),
}

/// One of the two faces at a rim.
#[derive(Debug, Clone)]
struct Side {
    face: FaceId,
    track: Track,
    rim: P,
    /// Out of the solid, at the rim.
    normal: P,
    /// From the rim into the face, along the track.
    into: P,
}

impl Side {
    /// The place of the track `d` straight across from the rim, if it goes there.
    fn across(&self, d: f64) -> Option<P> {
        match &self.track {
            Track::Line => Some(add(self.rim, self.into, d)),
            &Track::Arc { centre, radius } => {
                let half = 0.5 * d / radius;
                if half >= 1.0 {
                    return None;
                }
                let (sin, cos) = (2.0 * half.asin()).sin_cos();
                let along = add(centre, self.into, radius * sin);
                Some(add(along, sub(self.rim, centre), cos))
            }
            Track::Curve(m) => m.across(d),
        }
    }

    /// How far along the track from the rim the place nearest `q` is.
    fn travel(&self, q: P) -> f64 {
        match &self.track {
            Track::Line => dot(sub(q, self.rim), self.into),
            &Track::Arc { centre, radius } => {
                let (from, to) = (sub(self.rim, centre), sub(q, centre));
                let turn = (dot(to, self.into) * radius).atan2(dot(to, from));
                radius * turn.rem_euclid(TAU)
            }
            Track::Curve(m) => m.travel(q),
        }
    }

    /// Out of the solid, at a place `q` of the track.
    fn normal_at(&self, q: P) -> P {
        match &self.track {
            Track::Line => self.normal,
            &Track::Arc { centre, radius } => {
                let away = self.bulge(centre) / radius;
                add([0.0, 0.0], sub(q, centre), away)
            }
            Track::Curve(m) => m.normal_at(q).unwrap_or(self.normal),
        }
    }

    /// 1 where an arc's normal points away from its centre, -1 where at it.
    fn bulge(&self, centre: P) -> f64 {
        dot(self.normal, sub(self.rim, centre)).signum()
    }

    /// Where the centre of a ball that touches the face can be, `by` along the
    /// normal. `None` where the ball is too big for an arc, or the face is a curve.
    fn offset(&self, by: f64) -> Option<Offset> {
        match self.track {
            Track::Line => Some(Offset::Line(add(self.rim, self.normal, by))),
            Track::Arc { centre, radius } => {
                let radius = radius + by * self.bulge(centre);
                (radius > 0.0).then_some(Offset::Arc(centre, radius))
            }
            Track::Curve(_) => None,
        }
    }

    /// Where the ball around `c`, `by` along the normal, touches the face.
    fn foot(&self, c: P, by: f64) -> Option<P> {
        match self.track {
            Track::Line => Some(add(c, self.normal, -by)),
            Track::Arc { centre, radius } => {
                let out = sub(c, centre);
                Some(add(centre, out, radius / length(out)))
            }
            Track::Curve(_) => None,
        }
    }
}

/// The section of a blend: where it leaves each face, and what lies between.
#[derive(Debug, Clone, Copy)]
struct Section {
    feet: [P; 2],
    /// The centre and radius of the ball; nothing for a bevel.
    ball: Option<(P, f64)>,
    /// The curve it is, where neither the ball's arc nor a line.
    shape: Option<section_round::Section>,
}

/// Why a size does not fit.
enum Unfit {
    /// No such ball or bevel.
    TooBig,
    /// It would run over what else bounds a face.
    NoRoom(FaceId),
}

/// A rim in its half-plane.
struct Rim {
    edge: EdgeId,
    vertex: VertexId,
    /// The rim's centre, the axis, and the direction from it to the rim's vertex.
    centre: Point3,
    axis: Vector3,
    out: Vector3,
    sides: [Side; 2],
    /// Material on the inside of the corner: a ball rolls in it.
    raised: bool,
    tol: f64,
}

impl Rim {
    fn point(&self, p: P) -> Point3 {
        self.centre + self.out * p[0] + self.axis * p[1]
    }

    fn direction(&self, p: P) -> Vector3 {
        self.out * p[0] + self.axis * p[1]
    }

    /// The half-plane coordinates of a point.
    fn flat(&self, p: Point3) -> P {
        let d = p - self.centre;
        let h = d.dot(&self.axis);
        [(d - self.axis * h).magnitude(), h]
    }

    /// The section of a blend of `size`, whatever else is on the faces.
    fn section(&self, size: Size) -> Option<Section> {
        let section = match size {
            Size::Round(r) => self.ball(r),
            Size::Bevel(reach) => self.bevel(reach),
            Size::Slope(reach, angle) => self.slope(reach, angle),
            Size::Shaped {
                radius, section, ..
            } => self.ball(radius).map(|s| Section {
                shape: Some(section),
                ..s
            }),
        }?;
        // All of it on this side of the axis.
        let clear = section.feet.iter().all(|f| f[0] > self.tol);
        clear.then_some(section)
    }

    fn ball(&self, r: f64) -> Option<Section> {
        let by = if self.raised { -r } else { r };
        let [a, b] = &self.sides;
        let (centre, feet) = if [a, b].iter().any(|s| matches!(s.track, Track::Curve(_))) {
            rolled([a, b], by, self.tol)?
        } else {
            let centre = meet(a.offset(by)?, b.offset(by)?, [a, b])?;
            (centre, [a.foot(centre, by)?, b.foot(centre, by)?])
        };
        // Past the axis the ball would touch the other side of the faces too.
        if centre[0] < -self.tol {
            return None;
        }
        // The arc between the feet, on the side of the rim, may come nearer to the
        // axis than either.
        let [from, to] = feet.map(|f| sub(f, centre));
        let inward = [-1.0, 0.0];
        let turn = cross(from, to);
        if cross(from, inward) * turn > 0.0
            && cross(inward, to) * turn > 0.0
            && centre[0] - r <= self.tol
        {
            return None;
        }
        Some(Section {
            feet,
            ball: Some((centre, r)),
            shape: None,
        })
    }

    fn bevel(&self, reach: [f64; 2]) -> Option<Section> {
        let mut feet = [[0.0; 2]; 2];
        for ((foot, side), d) in feet.iter_mut().zip(&self.sides).zip(reach) {
            // A distance is straight across, on a curve as on a line.
            *foot = side.across(d)?;
        }
        self.cuts(feet)
    }

    fn slope(&self, reach: f64, angle: f64) -> Option<Section> {
        let from = self.bevel([reach, reach])?.feet[0];
        let [a, b] = &self.sides;
        let n = a.normal_at(from);
        // Back towards the rim along the face, turned off it into the corner.
        let mut back = turned(n);
        if dot(back, sub(a.rim, from)) < 0.0 {
            back = [-back[0], -back[1]];
        }
        let inside = if self.raised { -1.0 } else { 1.0 };
        let ray = add(
            [back[0] * angle.cos(), back[1] * angle.cos()],
            n,
            inside * angle.sin(),
        );
        let t = match &b.track {
            Track::Curve(m) => return self.cuts([from, m.meets(from, ray)?]),
            Track::Line => {
                let across = cross(ray, b.into);
                let t = cross(sub(b.rim, from), b.into) / across;
                (t.is_finite() && t > 0.0).then_some(t)
            }
            &Track::Arc { centre, radius } => {
                let d = sub(from, centre);
                let half = dot(d, ray);
                let root = (half * half - dot(d, d) + radius * radius).sqrt();
                // Of the two, the one the face reaches first.
                [-half - root, -half + root]
                    .into_iter()
                    .filter(|t| t.is_finite() && *t > 0.0)
                    .min_by(|s, t| {
                        let [s, t] = [s, t].map(|t| b.travel(add(from, ray, *t)));
                        s.total_cmp(&t)
                    })
            }
        }?;
        self.cuts([from, add(from, ray, t)])
    }

    /// The bevel between two feet, if it leaves both faces on the corner's side.
    fn cuts(&self, feet: [P; 2]) -> Option<Section> {
        let side = if self.raised { -1.0 } else { 1.0 };
        let across = sub(feet[1], feet[0]);
        let [a, b] = &self.sides;
        let leaves = dot(across, a.normal_at(feet[0])) * side > 0.0
            && dot(across, b.normal_at(feet[1])) * side < 0.0;
        leaves.then_some(Section {
            feet,
            ball: None,
            shape: None,
        })
    }
}

/// Where the centre of a ball that touches a face can be.
#[derive(Debug, Clone, Copy)]
enum Offset {
    /// The line through this place, along the face's own.
    Line(P),
    Arc(P, f64),
}

/// Where two offset tracks cross: of the crossings, the one that comes from the
/// rim as the ball grows from nothing.
fn meet(a: Offset, b: Offset, sides: [&Side; 2]) -> Option<P> {
    match (a, b) {
        (Offset::Line(p), Offset::Line(q)) => {
            let [u, v] = sides.map(|s| s.into);
            let t = cross(sub(q, p), v) / cross(u, v);
            t.is_finite().then(|| add(p, u, t))
        }
        (Offset::Line(p), Offset::Arc(centre, radius)) => line_and_arc(p, sides[0], centre, radius),
        (Offset::Arc(centre, radius), Offset::Line(p)) => line_and_arc(p, sides[1], centre, radius),
        (Offset::Arc(c1, r1), Offset::Arc(c2, r2)) => {
            let between = sub(c2, c1);
            let l = length(between);
            let u = [between[0] / l, between[1] / l];
            let along = (r1 * r1 - r2 * r2 + l * l) / (2.0 * l);
            let up = root(r1 * r1 - along * along)?;
            let side = cross(u, sub(sides[0].rim, c1)).signum();
            Some(add(add(c1, u, along), turned(u), side * up))
        }
    }
}

fn line_and_arc(p: P, line: &Side, centre: P, radius: f64) -> Option<P> {
    let u = line.into;
    let foot = add(p, u, dot(sub(centre, p), u));
    let off = length(sub(centre, foot));
    let half = root(radius * radius - off * off)?;
    let side = dot(sub(line.rim, centre), u).signum();
    Some(add(foot, u, side * half))
}

fn root(x: f64) -> Option<f64> {
    (x >= 0.0).then(|| x.sqrt())
}

fn missing(what: &str) -> OperationError {
    OperationError::InvalidGeometry(format!("a rim without {what}"))
}

fn numeric(e: impl std::fmt::Display) -> OperationError {
    OperationError::NumericalError(format!("the blend of a rim: {e}"))
}

/// The axis a surface is turned about, by a point and a direction; a plane and a
/// sphere have no one axis.
fn axis_of(surface: &dyn Surface) -> Option<(Point3, Vector3)> {
    let any = surface.as_any();
    if let Some((on, axis, _)) = straight_round(surface) {
        Some((on, axis))
    } else if let Some(c) = any.downcast_ref::<Cone>() {
        Some((c.apex, c.axis))
    } else if let Some(t) = any.downcast_ref::<Torus>() {
        Some((t.center, t.axis))
    } else {
        let turned = any.downcast_ref::<SurfaceOfRevolution>()?;
        Some((turned.axis_origin, turned.axis_direction))
    }
}

/// Reads a rim, all of one or a part: nothing where it is not one between two
/// faces about one axis.
fn read(
    model: &BRepModel,
    id: EdgeId,
    faces: [FaceId; 2],
    tol: Tolerance,
) -> OperationResult<Option<Rim>> {
    let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
    let mut surfaces: [Option<&dyn Surface>; 2] = [None; 2];
    for (s, f) in surfaces.iter_mut().zip(faces) {
        let face = model.faces.get(f).ok_or_else(|| missing("a face"))?;
        *s = model.surfaces.get(face.surface_id);
    }
    let [Some(s1), Some(s2)] = surfaces else {
        return Err(missing("a surface"));
    };
    let vertex = model
        .vertices
        .get(edge.start_vertex)
        .ok_or_else(|| missing("a vertex"))?;
    let corner = Point3::from(vertex.position);

    let ball = |s: &dyn Surface| s.as_any().downcast_ref::<Sphere>().copied();
    let flat = |s: &dyn Surface| effective_plane(s, &tol);
    let axis = axis_of(s1).or_else(|| axis_of(s2)).or_else(|| {
        let (b, other) = match (ball(s1), ball(s2)) {
            (Some(b), _) => (b, s2),
            (None, Some(b)) => (b, s1),
            _ => return None,
        };
        match ball(other) {
            Some(c) => Some((b.center, c.center - b.center)),
            None => Some((b.center, flat(other)?.normal)),
        }
    });
    let Some((on, axis)) = axis else {
        return Ok(None);
    };
    let Ok(axis) = axis.normalize() else {
        return Ok(None);
    };
    let centre = on + axis * (corner - on).dot(&axis);
    let Ok(out) = (corner - centre).normalize() else {
        return Ok(None);
    };
    let at = |p: Point3| -> P {
        let d = p - centre;
        let h = d.dot(&axis);
        [(d - axis * h).magnitude(), h]
    };
    let rim = at(corner);
    // A circle about the axis from end to end.
    const LOOKS: usize = 8;
    for i in 1..LOOKS {
        let p = edge.evaluate(i as f64 / LOOKS as f64, &model.curves)?;
        if length(sub(at(p), rim)) > tol.distance() {
            return Ok(None);
        }
    }

    // Which way each face lies is read half-way round, off the seams that start
    // at the vertex.
    let middle = edge.evaluate(0.5, &model.curves)?;
    let here = (middle - (centre + axis * (middle - centre).dot(&axis)))
        .normalize()
        .map_err(numeric)?;
    let plane = |v: Vector3| -> P { [v.dot(&here), v.dot(&axis)] };
    let mut seen = Vec::with_capacity(2);
    for (surface, face) in [s1, s2].into_iter().zip(faces) {
        let Some((track, rim)) = track_of(surface, (centre, axis), rim, tol) else {
            return Ok(None);
        };
        // Exactly square to the track; which way out is the face's own.
        let square = match &track {
            Track::Line => line_normal(surface, axis, rim, centre),
            &Track::Arc { centre, radius } => {
                let spoke = sub(rim, centre);
                [spoke[0] / radius, spoke[1] / radius]
            }
            Track::Curve(m) => turned(m.at_rim().ok_or_else(|| missing("a direction"))?),
        };
        let n = get_face_oriented_normal(model, face, &middle)?;
        let normal = facing(square, plane(n));
        seen.push((face, track, rim, normal, n));
    }
    let [first, second] = &seen[..] else {
        return Ok(None);
    };
    // The two faces go round the rim opposite ways: where one of them lies says
    // where the other does. A face beside part of a rim may be wider than the
    // circle, on both sides of it.
    let round = axis.cross(&here);
    let whole = [(first, 1.0), (second, -1.0)];
    let told = whole.into_iter().filter(|_| edge.is_loop()).find_map(
        |((face, track, rim, normal, n), turn)| {
            let into = lies(
                model, *face, edge, id, track, *rim, *normal, out, axis, &at, tol,
            )?;
            Some(round * (turn * dot(plane(n.cross(&round)), into).signum()))
        },
    );
    let along = match told {
        Some(along) => along,
        None => signed_tangent_of_two(model, id, faces, [first.4, second.4], &middle)?,
    };
    let [a, b] =
        [(first, along), (second, -along)].map(|((face, track, rim, normal, n), along)| {
            let into = facing(turned(*normal), plane(n.cross(&along)));
            let mut track = track.clone();
            if let Track::Curve(m) = &mut track {
                let runs = m.at_rim().unwrap_or(into);
                m.way = dot(runs, into).signum();
                m.left = dot(turned(runs), *normal).signum();
            }
            Side {
                face: *face,
                track,
                rim: *rim,
                normal: *normal,
                into,
            }
        });
    // How far the second face turns away from going straight on.
    let lean = dot(b.into, a.normal);
    if lean.abs() <= tol.angle().sin() {
        return Err(OperationError::InvalidGeometry(format!(
            "the two faces at edge {id} meet without a corner: there is nothing to blend"
        )));
    }
    Ok(Some(Rim {
        edge: id,
        vertex: edge.start_vertex,
        centre,
        axis,
        out,
        sides: [a, b],
        raised: lean < 0.0,
        tol: tol.distance(),
    }))
}

/// `v`, or straight back along it where that is nearer `seen`.
fn facing(v: P, seen: P) -> P {
    if dot(v, seen) < 0.0 {
        [-v[0], -v[1]]
    } else {
        v
    }
}

/// Which way a face lies from its rim `id`, read off its other edges: a seam
/// from the rim's vertex runs into it, and where its track is a line all of it
/// is on one side. Nothing where its edges do not say.
#[allow(clippy::too_many_arguments)] // Reason: one face of a rim being read, not yet a `Side`.
fn lies(
    model: &BRepModel,
    face: FaceId,
    rim_edge: &Edge,
    id: EdgeId,
    track: &Track,
    rim: P,
    normal: P,
    out: Vector3,
    axis: Vector3,
    at: &dyn Fn(Point3) -> P,
    tol: Tolerance,
) -> Option<P> {
    let along = turned(normal);
    let vertex = rim_edge.start_vertex;
    let others: Vec<&Edge> = boundary(model, face)
        .into_iter()
        .filter(|&e| e != id)
        .filter_map(|e| model.edges.get(e))
        .collect();
    for edge in &others {
        let away = if edge.start_vertex == vertex {
            edge.tangent_at(0.0, &model.curves).ok()?
        } else if edge.end_vertex == vertex {
            -edge.tangent_at(1.0, &model.curves).ok()?
        } else {
            continue;
        };
        let away = away.normalize().ok()?;
        let away = [away.dot(&out), away.dot(&axis)];
        if dot(away, along).abs() > tol.angle().sin() {
            return Some(facing(along, away));
        }
    }
    if !matches!(track, Track::Line) {
        return None;
    }
    // The farthest of what bounds it, or else the axis, where it closes.
    let mut far = 0.0_f64;
    for edge in &others {
        for t in [0.0, 0.5] {
            let d = dot(sub(at(edge.evaluate(t, &model.curves).ok()?), rim), along);
            if d.abs() > far.abs() {
                far = d;
            }
        }
    }
    if others.is_empty() {
        far = -along[0];
    }
    (far.abs() > tol.distance()).then(|| [along[0] * far.signum(), along[1] * far.signum()])
}

/// The track of a face about `axis` through `centre`, and the rim on it; nothing
/// where the face is not turned about that axis.
fn track_of(
    surface: &dyn Surface,
    (centre, axis): (Point3, Vector3),
    rim: P,
    tol: Tolerance,
) -> Option<(Track, P)> {
    let any = surface.as_any();
    let aligned = |a: Vector3| a.cross(&axis).magnitude() * rim[0] <= tol.distance();
    let on_axis = |p: Point3| {
        let d = p - centre;
        (d - axis * d.dot(&axis)).magnitude() <= tol.distance()
    };
    let height = |p: Point3| (p - centre).dot(&axis);
    let arc = |centre: P, radius: f64| {
        let spoke = sub(rim, centre);
        let rim = add(centre, spoke, radius / length(spoke));
        Some((Track::Arc { centre, radius }, rim))
    };
    if let Some((on, axis, radius)) = straight_round(surface) {
        return (aligned(axis) && on_axis(on)).then_some((Track::Line, [radius, rim[1]]));
    }
    if let Some(c) = any.downcast_ref::<Cone>() {
        if !(aligned(c.axis) && on_axis(c.apex)) {
            return None;
        }
        let tip = [0.0, height(c.apex)];
        let along = cone_line(c, rim, tip);
        let rim = add(tip, along, dot(sub(rim, tip), along));
        return Some((Track::Line, rim));
    }
    if let Some(s) = any.downcast_ref::<Sphere>() {
        return on_axis(s.center)
            .then(|| arc([0.0, height(s.center)], s.radius))
            .flatten();
    }
    if let Some(t) = any.downcast_ref::<Torus>() {
        return (aligned(t.axis) && on_axis(t.center))
            .then(|| arc([t.major_radius, height(t.center)], t.minor_radius))
            .flatten();
    }
    if let Some(t) = any.downcast_ref::<SurfaceOfRevolution>() {
        if !(aligned(t.axis_direction) && on_axis(t.axis_origin)) {
            return None;
        }
        let (curve, rim) = Meridian::of(t, (centre, axis), rim, tol.distance())?;
        return Some((Track::Curve(curve), rim));
    }
    let plane = effective_plane(surface, &tol)?;
    let h = (plane.origin - centre).dot(&plane.normal) / axis.dot(&plane.normal);
    aligned(plane.normal).then_some((Track::Line, [rim[0], h]))
}

/// The direction of a cone's line from its tip `tip` to the rim.
fn cone_line(cone: &Cone, rim: P, tip: P) -> P {
    let (sin, cos) = cone.half_angle.sin_cos();
    [sin, cos * (rim[1] - tip[1]).signum()]
}

/// Square to the line a plane, a cylinder or a cone is in the half-plane.
fn line_normal(surface: &dyn Surface, axis: Vector3, rim: P, centre: Point3) -> P {
    let any = surface.as_any();
    if straight_round(surface).is_some() {
        [1.0, 0.0]
    } else if let Some(c) = any.downcast_ref::<Cone>() {
        let tip = [0.0, (c.apex - centre).dot(&axis)];
        turned(cone_line(c, rim, tip))
    } else {
        [0.0, 1.0]
    }
}

/// How far a blend of another edge of a call moves the face's boundary there
/// into the face.
pub(super) type Moves<'a> = &'a dyn Fn(EdgeId, FaceId) -> f64;

impl Rim {
    /// How far along each face the blend can go before it meets something.
    fn room(&self, model: &BRepModel, moves: Moves<'_>) -> [f64; 2] {
        [0, 1].map(|k| {
            let side = &self.sides[k];
            let mut least = f64::INFINITY;
            for id in boundary(model, side.face) {
                let Some(edge) = model.edges.get(id).filter(|_| id != self.edge) else {
                    continue;
                };
                // A seam from the rim's own vertex runs along the blend's way.
                if edge.start_vertex == self.vertex || edge.end_vertex == self.vertex {
                    continue;
                }
                let near = nearest(&|t| {
                    let p = edge.evaluate(t, &model.curves).ok()?;
                    Some(side.travel(self.flat(p)))
                });
                least = least.min(near - moves(id, side.face));
            }
            least
        })
    }

    fn fit(&self, size: Size, room: [f64; 2]) -> Result<Section, Unfit> {
        let section = self.section(size).ok_or(Unfit::TooBig)?;
        for ((side, foot), room) in self.sides.iter().zip(section.feet).zip(room) {
            if side.travel(foot) >= room - self.tol {
                return Err(Unfit::NoRoom(side.face));
            }
            if let (Track::Curve(m), Some((centre, r))) = (&side.track, section.ball) {
                if !m.clear_of(centre, r, room, self.tol) {
                    return Err(Unfit::TooBig);
                }
            }
        }
        Ok(section)
    }

    /// The section of a blend of `size`, or a refusal naming the largest.
    fn fitted(&self, model: &BRepModel, size: Size, room: [f64; 2]) -> OperationResult<Section> {
        let unfit = match self.fit(size, room) {
            Ok(section) => return Ok(section),
            Err(unfit) => unfit,
        };
        let (mut fits, mut not) = (0.0, 1.0);
        while (not - fits) * size.first() > 0.5 * self.tol {
            let mid = 0.5 * (fits + not);
            match self.fit(size.scaled(mid), room) {
                Ok(_) => fits = mid,
                Err(_) => not = mid,
            }
        }
        // Where it is one round face that is too small, that face's own radius.
        if let (Unfit::TooBig, Size::Round(r)) = (&unfit, size) {
            let own = validate_radius_against_curvature(model, &[self.edge], r);
            if let Err(limit) = own {
                if matches!(limit, BlendFailure::RadiusExceedsCurvature { r_max, .. }
                    if (r_max - fits * r).abs() <= 10.0 * self.tol)
                {
                    return Err(OperationError::BlendFailed(Box::new(limit)));
                }
            }
        }
        let why = match unfit {
            Unfit::TooBig => "is too big for its two faces".to_string(),
            Unfit::NoRoom(face) => format!("would run over another boundary of face {face}"),
        };
        Err(OperationError::InvalidGeometry(format!(
            "a blend of {} on rim {} {why}: the largest that fits is just under {}",
            size.first(),
            self.edge,
            rounded_down(fits * size.first())
        )))
    }
}

/// The least of a function over `[0, 1]`: the lowest of evenly spread places,
/// and what is lower beside it.
fn nearest(at: &dyn Fn(f64) -> Option<f64>) -> f64 {
    const PLACES: usize = 48;
    const THIRDS: usize = 60;
    let value = |t: f64| at(t).unwrap_or(f64::INFINITY);
    let step = 1.0 / PLACES as f64;
    let (mut best, mut least) = (0.0, f64::INFINITY);
    let mut most = f64::NEG_INFINITY;
    for i in 0..=PLACES {
        let t = i as f64 * step;
        let v = value(t);
        most = most.max(v);
        if v < least {
            (best, least) = (t, v);
        }
    }
    // The same all along, as a circle about the axis is.
    if most - least <= f64::EPSILON * most.abs().max(1.0) * PLACES as f64 {
        return least;
    }
    let (mut lo, mut hi) = ((best - step).max(0.0), (best + step).min(1.0));
    for _ in 0..THIRDS {
        let third = (hi - lo) / 3.0;
        let (a, b) = (lo + third, hi - third);
        if value(a) < value(b) {
            hi = b;
        } else {
            lo = a;
        }
    }
    least.min(value(0.5 * (lo + hi)))
}

fn boundary(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    let loops = model.faces.get(face).map(|f| f.all_loops());
    loops
        .into_iter()
        .flatten()
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}

/// The closed rim `edge`, or why it cannot be blended.
fn whole(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    tol: Tolerance,
) -> OperationResult<Rim> {
    let closed = model.edges.get(edge).is_some_and(Edge::is_loop);
    let rim = if closed {
        read(model, edge, faces, tol)?
    } else {
        None
    };
    rim.ok_or_else(|| not_coaxial(model, edge, faces))
}

/// Whether a blend of `size` fits on the closed rim `edge`, others of the call
/// moving its faces' boundaries by `moves`. An error says why not, and the
/// largest that does.
pub(super) fn check(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    size: Size,
    moves: Moves<'_>,
    tol: Tolerance,
) -> OperationResult<()> {
    let rim = whole(model, edge, faces, tol)?;
    rim.fitted(model, size, rim.room(model, moves)).map(|_| ())
}

/// How far a blend of `size` on the closed rim `edge` goes along `face`.
pub(super) fn reach(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    size: Size,
    face: FaceId,
    tol: Tolerance,
) -> Option<f64> {
    let rim = whole(model, edge, faces, tol).ok()?;
    let feet = rim.section(size)?.feet;
    let k = faces.iter().position(|f| *f == face)?;
    Some(rim.sides[k].travel(feet[k]))
}

fn not_coaxial(model: &BRepModel, edge: EdgeId, faces: [FaceId; 2]) -> OperationError {
    let [a, b] = faces.map(|f| {
        let surface = model.faces.get(f).map(|f| f.surface_id);
        surface
            .and_then(|s| model.surfaces.get(s))
            .map_or("nothing", |s| s.type_name())
    });
    OperationError::NotImplemented(format!(
        "a blend of closed edge {edge}: its two faces, a {a} and a {b}, are not turned about one \
         axis"
    ))
}

/// Blends the closed rim `edge` between `faces` and gives the new face.
pub(super) fn blend(
    model: &mut BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    size: Size,
    tol: Tolerance,
) -> OperationResult<FaceId> {
    let rim = whole(model, edge, faces, tol)?;
    if let Size::Shaped { section, .. } = size {
        if rim.sides.iter().any(|s| !matches!(s.track, Track::Line)) {
            return Err(OperationError::NotImplemented(format!(
                "a {} section round a rim is made between planes, cylinders and cones: a face at \
                 edge {edge} bends along the axis. A circular one can be made there",
                section.name()
            )));
        }
    }
    let section = rim.fitted(model, size, rim.room(model, &|_, _| 0.0))?;
    let runs_round = runs_round(model, edge, rim.axis, rim.out)?;

    // The rim's vertex moves along the seam that starts there; the other face
    // gets one of its own.
    let seams = [0, 1].map(|k| seams_at(model, rim.sides[k].face, edge, rim.vertex));
    let keeps = usize::from(seams[0].is_empty() && !seams[1].is_empty());
    let mut vertices = [rim.vertex; 2];
    for (k, foot) in section.feet.into_iter().enumerate() {
        let p = rim.point(foot);
        if k == keeps {
            if !model.vertices.set_position(rim.vertex, p.x, p.y, p.z) {
                return Err(missing("a vertex"));
            }
        } else {
            vertices[k] = model.vertices.add(p.x, p.y, p.z);
        }
    }
    let mut circles = [edge; 2];
    for k in [0, 1] {
        let face = rim.sides[k].face;
        for &seam in &seams[k] {
            shorten(model, face, seam, rim.vertex, vertices[k], tol)?;
        }
        let [r, h] = section.feet[k];
        let mut circle = Arc::circle(rim.centre + rim.axis * h, rim.axis, r).map_err(numeric)?;
        circle.x_axis = rim.out;
        let circle = Box::new(Circle::from_arc(circle));
        circles[k] = add_edge(model, [vertices[k]; 2], circle, tol);
        replace(model, face, edge, circles[k], |way| way == runs_round)?;
    }
    model.edges.remove(edge);

    let made = rim.blend_face(model, &section, vertices, circles, tol)?;
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, made);
    for side in &rim.sides {
        fit_surface(model, side.face)?;
    }
    Ok(made)
}

/// The edges of `face` other than `rim` that end at `vertex`.
fn seams_at(model: &BRepModel, face: FaceId, rim: EdgeId, vertex: VertexId) -> Vec<EdgeId> {
    let mut found = Vec::new();
    for id in boundary(model, face) {
        let ends = model.edges.get(id).map(|e| [e.start_vertex, e.end_vertex]);
        if id != rim && ends.is_some_and(|e| e.contains(&vertex)) && !found.contains(&id) {
            found.push(id);
        }
    }
    found
}

fn add_edge(
    model: &mut BRepModel,
    [from, to]: [VertexId; 2],
    curve: Box<dyn Curve>,
    tol: Tolerance,
) -> EdgeId {
    let range = curve.parameter_range();
    let curve = model.curves.add(curve);
    model.edges.add(Edge::new_with_tolerance(
        0,
        from,
        to,
        curve,
        EdgeOrientation::Forward,
        ParameterRange::new(range.start, range.end),
        tol.distance(),
    ))
}

/// Puts `new` where `old` is in the loops of `face`, its way turned by `way`.
fn replace(
    model: &mut BRepModel,
    face: FaceId,
    old: EdgeId,
    new: EdgeId,
    way: impl Fn(bool) -> bool,
) -> OperationResult<()> {
    let loops: Vec<LoopId> = model
        .faces
        .get(face)
        .ok_or_else(|| missing("a face"))?
        .all_loops();
    for id in loops {
        let Some(l) = model.loops.get_mut(id).filter(|l| l.edges.contains(&old)) else {
            continue;
        };
        for (e, o) in l.edges.iter_mut().zip(l.orientations.iter_mut()) {
            if *e == old {
                *e = new;
                *o = way(*o);
            }
        }
        l.invalidate_cache();
    }
    Ok(())
}

/// Cuts `seam` of `face` off at its end at `from`, which is `to` now.
fn shorten(
    model: &mut BRepModel,
    face: FaceId,
    seam: EdgeId,
    from: VertexId,
    to: VertexId,
    tol: Tolerance,
) -> OperationResult<()> {
    let edge = model.edges.get(seam).ok_or_else(|| missing("a seam"))?;
    let end = model.vertices.get(to).ok_or_else(|| missing("a vertex"))?;
    let end = Point3::from(end.position);
    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or_else(|| missing("a seam"))?;
    let (at, on) = curve.closest_point(&end, tol)?;
    let t = edge.curve_to_edge_parameter(at);
    if on.distance(&end) > tol.distance() || !(t > 0.0 && t < 1.0) {
        return Err(OperationError::NotImplemented(format!(
            "a blend of the rim edge {seam} of face {face} ends on: that edge does not run \
             straight across the face"
        )));
    }
    let (before, after) = edge.split_at(t);
    let mut kept = if edge.start_vertex == from {
        after
    } else {
        before
    };
    if edge.start_vertex == from {
        kept.start_vertex = to;
    } else {
        kept.end_vertex = to;
    }
    let kept = model.edges.add(kept);
    replace(model, face, seam, kept, |way| way)?;
    model.edges.remove(seam);
    Ok(())
}

impl Rim {
    fn blend_face(
        &self,
        model: &mut BRepModel,
        section: &Section,
        vertices: [VertexId; 2],
        circles: [EdgeId; 2],
        tol: Tolerance,
    ) -> OperationResult<FaceId> {
        let feet = section.feet;
        let across = sub(feet[1], feet[0]);
        // The section itself, from the first foot to the second, where it is
        // neither an arc nor a line.
        let shape = section.shape.map(|shape| {
            let legs = [0, 1].map(|k| self.direction(sub(feet[k], self.sides[k].rim)));
            shape.curve(self.point(self.sides[0].rim), legs)
        });
        let shape = shape.transpose()?;
        // Its parameters run the other way about from the torus's: along the
        // section, and round the axis.
        let (surface, [u, v], outward) = match section.ball {
            Some((centre, r)) => {
                // The middle of the arc, seen from the ball.
                let chord = [
                    0.5 * (feet[0][0] + feet[1][0]),
                    0.5 * (feet[0][1] + feet[1][1]),
                ];
                let mid = sub(chord, centre);
                let out = if self.raised { 1.0 } else { -1.0 };
                let outward = [mid[0] * out, mid[1] * out];
                match &shape {
                    Some(shape) => {
                        let turned = SurfaceOfRevolution::new(
                            self.centre,
                            self.axis,
                            Box::new(shape.clone()),
                            TAU,
                        );
                        let turned = Box::new(turned.map_err(numeric)?) as Box<dyn Surface>;
                        (turned, [0.5, 0.0], outward)
                    }
                    None => {
                        let (surface, v) = self.ball_surface(centre, r, feet)?;
                        (surface, [0.0, v], outward)
                    }
                }
            }
            None => {
                let n = turned(across);
                let sum = add(self.sides[0].normal, self.sides[1].normal, 1.0);
                let n = if dot(n, sum) < 0.0 { [-n[0], -n[1]] } else { n };
                let (surface, v) = self.bevel_surface(feet)?;
                (surface, [0.0, v], n)
            }
        };
        let outward3 = self.direction(outward);
        let orientation = orient_face_for_outward_at(surface.as_ref(), outward3, u, v)?;
        let ring = surface.as_any().is::<Plane>();
        let surface = model.surfaces.add(surface);

        // The face lies on the left of its boundary seen from outside: along the
        // first circle where the way to the second is on the left of it.
        let left = outward3.cross(&self.axis.cross(&self.out));
        let first = left.dot(&self.direction(across)) > 0.0;
        if ring {
            // Two circles and nothing between.
            let outer = usize::from(feet[1][0] > feet[0][0]);
            let mut loops = [0; 2];
            for (k, l) in loops.iter_mut().enumerate() {
                let kind = if k == outer {
                    LoopType::Outer
                } else {
                    LoopType::Inner
                };
                let mut circle = Loop::new(0, kind);
                circle.add_edge(circles[k], (k == 0) == first);
                *l = model.loops.add(circle);
            }
            let mut face = Face::new(0, surface, loops[outer], orientation);
            face.add_inner_loop(loops[1 - outer]);
            return Ok(model.faces.add(face));
        }
        let [from, to] = feet.map(|f| self.point(f));
        let seam: Box<dyn Curve> = match (section.ball, shape) {
            (None, _) => Box::new(Line::new(from, to)),
            (Some(_), Some(shape)) => Box::new(shape),
            (Some((centre, r)), None) => {
                let middle = self.point(centre);
                let [x, y] = [from - middle, to - middle];
                let normal = x.cross(&y).normalize().map_err(numeric)?;
                let turn = x.cross(&y).magnitude().atan2(x.dot(&y));
                let mut arc = Arc::new(middle, normal, r, 0.0, turn).map_err(numeric)?;
                arc.x_axis = x.normalize().map_err(numeric)?;
                Box::new(arc)
            }
        };
        let seam = add_edge(model, vertices, seam, tol);
        let mut boundary = Loop::new(0, LoopType::Outer);
        let walk = if first {
            [
                (circles[0], true),
                (seam, true),
                (circles[1], false),
                (seam, false),
            ]
        } else {
            [
                (circles[1], true),
                (seam, false),
                (circles[0], false),
                (seam, true),
            ]
        };
        for (e, way) in walk {
            boundary.add_edge(e, way);
        }
        let boundary = model.loops.add(boundary);
        Ok(model
            .faces
            .add(Face::new(0, surface, boundary, orientation)))
    }

    /// The surface the ball's arc turns into, and a parameter half-way across it.
    fn ball_surface(
        &self,
        centre: P,
        r: f64,
        feet: [P; 2],
    ) -> OperationResult<(Box<dyn Surface>, f64)> {
        let middle = self.centre + self.axis * centre[1];
        let spokes = feet.map(|f| sub(f, centre));
        if centre[0] <= self.tol {
            let [a, b] = spokes.map(|s| s[0].atan2(s[1]));
            let (lo, hi) = (a.min(b), a.max(b));
            let mut sphere =
                Sphere::with_orientation(middle, r, self.out, self.axis).map_err(numeric)?;
            sphere.param_limits = Some([0.0, TAU, lo, hi]);
            return Ok((Box::new(sphere), 0.5 * (lo + hi)));
        }
        // About the axis the way that has the arc's middle ahead of the tube's
        // outermost circle, so that its parameter does not start over in it.
        let mid = add(spokes[0], spokes[1], 1.0);
        let up = if mid[1] < 0.0 { -1.0 } else { 1.0 };
        let mid = (up * mid[1]).atan2(mid[0]);
        let [a, b] = spokes.map(|s| {
            let v = (up * s[1]).atan2(s[0]);
            // The turn nearest the middle.
            v - TAU * ((v - mid) / TAU).round()
        });
        let (lo, hi) = (a.min(b), a.max(b));
        debug_assert!(lo > -PI && hi < TAU);
        let mut torus = Torus::new(middle, self.axis * up, centre[0], r).map_err(numeric)?;
        torus.ref_dir = self.out;
        torus.param_limits = Some([0.0, TAU, lo, hi]);
        Ok((Box::new(torus), 0.5 * (lo + hi)))
    }

    /// The surface the line between the feet turns into, and a parameter half-way
    /// across it.
    fn bevel_surface(&self, feet: [P; 2]) -> OperationResult<(Box<dyn Surface>, f64)> {
        let [[r1, h1], [r2, h2]] = feet;
        if (r1 - r2).abs() <= self.tol {
            let foot = self.centre + self.axis * h1.min(h2);
            let height = (h1 - h2).abs();
            let mut c =
                Cylinder::new_finite(foot, self.axis, 0.5 * (r1 + r2), height).map_err(numeric)?;
            c.ref_dir = self.out;
            return Ok((Box::new(c), 0.5 * height));
        }
        if (h1 - h2).abs() <= self.tol {
            let at = self.centre + self.axis * (0.5 * (h1 + h2));
            let plane = Plane::new(at, self.axis, self.out).map_err(numeric)?;
            return Ok((Box::new(plane), 0.0));
        }
        // Where the line meets the axis.
        let tip = h1 - r1 * (h2 - h1) / (r2 - r1);
        let up = (0.5 * (h1 + h2) - tip).signum();
        let half_angle = ((r2 - r1) / (h2 - h1)).abs().atan();
        let [a, b] = [h1, h2].map(|h| (h - tip).abs());
        let (lo, hi) = (a.min(b), a.max(b));
        let tip = self.centre + self.axis * tip;
        let mut cone = Cone::truncated(tip, self.axis * up, half_angle, lo, hi).map_err(numeric)?;
        cone.ref_dir = self.out;
        cone.angle_limits = Some([0.0, TAU]);
        Ok((Box::new(cone), 0.5 * (lo + hi)))
    }
}

/// Gives `face` a surface of its own that goes no further than it does: another
/// face may lie on the old.
fn fit_surface(model: &mut BRepModel, face: FaceId) -> OperationResult<()> {
    if !crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face) {
        return Ok(());
    }
    let f = model.faces.get(face).ok_or_else(|| missing("a face"))?;
    let [_, _, lo, hi] = f.uv_bounds;
    let surface = model
        .surfaces
        .get(f.surface_id)
        .ok_or_else(|| missing("a surface"))?;
    if let Some(cut) = limited(surface, lo, hi) {
        let id = model.surfaces.add(cut);
        set_surface(model, face, id)?;
    }
    Ok(())
}

fn set_surface(model: &mut BRepModel, face: FaceId, id: u32) -> OperationResult<()> {
    let face = model.faces.get_mut(face).ok_or_else(|| missing("a face"))?;
    face.surface_id = id;
    Ok(())
}

/// The same wall no higher than from `lo` to `hi`, if it was.
fn limited(surface: &dyn Surface, lo: f64, hi: f64) -> Option<Box<dyn Surface>> {
    let any = surface.as_any();
    let less =
        |limits: Option<[f64; 2]>| limits.is_some_and(|[a, b]| lo < hi && (lo > a || hi < b));
    if let Some(c) = any.downcast_ref::<Cylinder>() {
        let mut c = *c;
        let cut = less(c.height_limits);
        c.height_limits = Some([lo, hi]);
        return cut.then(|| Box::new(c) as Box<dyn Surface>);
    }
    let mut c = any.downcast_ref::<Cone>()?.clone();
    let cut = less(c.height_limits);
    c.height_limits = Some([lo, hi]);
    cut.then(|| Box::new(c) as Box<dyn Surface>)
}
