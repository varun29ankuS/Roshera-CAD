//! Rounds of a rim between a flat face and a cylinder that leans on it, all the way
//! round or a part of the way between two other rounds.
//!
//! The ball's centre goes round on an ellipse: on a cylinder about the same axis,
//! its radius further out or in, and on a plane its radius off the flat face. It
//! touches the cylinder where it is itself round the axis, and the flat face straight
//! across. So both borders are ellipses, and the round has a closed form too: see
//! [`pipe`]. A part ends where the ball touches the cylinder on the line through the
//! rim's own end, where a flat wall beside is touched as well.

use super::*;
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::edge_classification::{classify_dihedral, DihedralClass};
use crate::operations::mixed_corner::{pipe, Trig};

/// How often the round is looked at on its way.
const PLACES: usize = 256;

struct Leaning {
    edge: EdgeId,
    /// The flat face and the cylinder.
    level: FaceId,
    wall: FaceId,
    /// A place on the axis, the axis, and the radius.
    on: Point3,
    axis: Vector3,
    big: f64,
    /// Out of the flat face, and where the rim starts.
    normal: Vector3,
    start: Point3,
    /// The ball is on this side of the flat face, and further out than the cylinder
    /// (+1) or inside it.
    side: f64,
    outside: f64,
    /// Square to the axis, from it to the start of the rim, and on round it.
    x: Vector3,
    y: Vector3,
    /// How far round the rim goes.
    turn: f64,
}

/// A place the ball goes through: its centre and where it touches the flat face and
/// the cylinder.
struct Place {
    centre: Point3,
    feet: [Point3; 2],
}

impl Leaning {
    /// The rim `id` between `faces`; nothing where it is no such rim.
    fn read(
        model: &BRepModel,
        id: EdgeId,
        faces: [FaceId; 2],
        tol: Tolerance,
    ) -> OperationResult<Option<Self>> {
        let on = |f: FaceId| {
            let surface = model.faces.get(f).map(|f| f.surface_id);
            surface.and_then(|s| model.surfaces.get(s))
        };
        let flat = |f: FaceId| on(f).is_some_and(|s| s.as_any().is::<Plane>());
        let (level, wall) = match faces.map(flat) {
            [true, false] => (faces[0], faces[1]),
            [false, true] => (faces[1], faces[0]),
            _ => return Ok(None),
        };
        let Some((foot, axis, big)) = on(wall).and_then(|s| straight_round(s)) else {
            return Ok(None);
        };
        let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
        let start = edge.evaluate(0.0, &model.curves)?;
        let normal = get_face_oriented_normal(model, level, &start)?;
        let lean = axis.cross(&normal).magnitude();
        // Square, or no further off than an edge may lie off its face, it is a torus;
        // along the flat face it is no rim.
        let square = lean * big <= tol.distance().max(edge.tolerance);
        if square || axis.dot(&normal).abs() <= tol.angle() {
            return Ok(None);
        }
        let side = match classify_dihedral(model, id)? {
            Some(DihedralClass::Convex) => -1.0,
            Some(DihedralClass::Concave) => 1.0,
            _ => return Ok(None),
        };
        let square = |p: Point3| {
            let d = p - foot;
            d - axis * d.dot(&axis)
        };
        let x = square(start).normalize().map_err(numeric)?;
        let y = axis.cross(&x);
        let out = get_face_oriented_normal(model, wall, &start)?;
        // Step by step, each far less than half a turn.
        const STEPS: usize = 32;
        let (mut turn, mut last) = (0.0, 0.0);
        for i in 1..=STEPS {
            let d = square(edge.evaluate(i as f64 / STEPS as f64, &model.curves)?);
            let now = d.dot(&y).atan2(d.dot(&x));
            let step: f64 = now - last;
            turn += step - TAU * (step / TAU).round();
            last = now;
        }
        if edge.is_loop() {
            turn = TAU * turn.signum();
        }
        Ok(Some(Self {
            edge: id,
            level,
            wall,
            on: foot,
            axis,
            big,
            normal,
            start,
            side,
            outside: side * out.dot(&x).signum(),
            x,
            y,
            turn,
        }))
    }

    /// The way of the ball's centre by the angle from the rim's start round the axis;
    /// nothing where the cylinder is too tight for the ball.
    fn way(&self, r: f64) -> Option<Trig> {
        let far = self.big + self.outside * r;
        if far <= 0.0 {
            return None;
        }
        let rise = self.axis.dot(&self.normal);
        let level = self.side * r - self.normal.dot(&(self.on - self.start));
        let up = |v: Vector3| v - self.axis * (v.dot(&self.normal) / rise);
        Some(Trig {
            mid: self.on + self.axis * (level / rise),
            x: up(self.x * far),
            y: up(self.y * far),
        })
    }

    /// The ways from the centre to the flat face and to the cylinder.
    fn toward(&self) -> [Trig; 2] {
        [
            Trig {
                mid: self.normal * -self.side,
                x: Vector3::ZERO,
                y: Vector3::ZERO,
            },
            Trig {
                mid: Vector3::ZERO,
                x: self.x * -self.outside,
                y: self.y * -self.outside,
            },
        ]
    }

    fn place(&self, r: f64, angle: f64) -> OperationResult<Place> {
        let way = self.way(r).ok_or_else(|| missing("room for the ball"))?;
        let centre = way.at(angle);
        Ok(Place {
            centre,
            feet: self.toward().map(|t| centre + t.at(angle) * r),
        })
    }

    /// Whether the ball goes round without its section running into itself.
    fn goes_round(&self, r: f64) -> bool {
        const ACROSS: usize = 8;
        let Some(way) = self.way(r) else {
            return false;
        };
        let toward = self.toward();
        (0..=PLACES).all(|i| {
            let angle = self.turn * i as f64 / PLACES as f64;
            let along = way.x * -angle.sin() + way.y * angle.cos();
            let bend = way.mid - way.at(angle);
            let [a, b] = [toward[0].at(angle), toward[1].at(angle)];
            (0..=ACROSS).all(|j| {
                let t = j as f64 / ACROSS as f64;
                let out = a * (1.0 - t) + b * t;
                r * bend.dot(&out) < along.dot(&along) * out.magnitude()
            })
        })
    }

    /// A face something else bounds where the round would lie on it.
    fn crossed(&self, model: &BRepModel, r: f64) -> Option<FaceId> {
        let way = self.way(r)?;
        let rise = self.axis.dot(&self.normal);
        let round = |p: Point3| {
            let d = p - self.on;
            let (a, b) = (d.dot(&self.x), d.dot(&self.y));
            (b.atan2(a), a.hypot(b), d.dot(&self.axis))
        };
        let whole = self.turn.abs() >= TAU;
        let hand = self.turn.signum();
        let near = model.tolerance.distance();
        // The border on the flat face, by how far round the axis it is and how far out.
        let foot = self.toward()[0].mid * r;
        let border: Vec<(f64, f64)> = {
            let mut last = 0.0;
            let places = (0..=4 * PLACES).map(|i| {
                let angle = self.turn * i as f64 / (4 * PLACES) as f64;
                let (now, out, _) = round(way.at(angle) + foot);
                let step = hand * now - last;
                last += step - TAU * (step / TAU).round();
                (last, out)
            });
            places.collect()
        };
        let reach = |on: f64| {
            // Every turn the border could be met in.
            [on - TAU, on, on + TAU].into_iter().find_map(|on| {
                let k = border.windows(2).find(|w| w[0].0 <= on && on < w[1].0)?;
                let t = (on - k[0].0) / (k[1].0 - k[0].0);
                Some(k[0].1 + (k[1].1 - k[0].1) * t)
            })
        };
        let slack = 10.0 * near / self.big;
        let own = model
            .edges
            .get(self.edge)
            .map(|e| [e.start_vertex, e.end_vertex])?;
        [self.level, self.wall].into_iter().find(|&face| {
            boundary(model, face).into_iter().any(|id| {
                let Some(edge) = model.edges.get(id).filter(|_| id != self.edge) else {
                    return false;
                };
                // The seam of the cylinder starts at the rim.
                if whole && (own.contains(&edge.start_vertex) || own.contains(&edge.end_vertex)) {
                    return false;
                }
                (0..=PLACES).any(|i| {
                    let Ok(p) = edge.evaluate(i as f64 / PLACES as f64, &model.curves) else {
                        return false;
                    };
                    let (angle, out, high) = round(p);
                    let on = (hand * angle).rem_euclid(TAU);
                    if !whole && !(slack..self.turn.abs() - slack).contains(&on) {
                        return false;
                    }
                    // Between the rim and the round's border, and on neither.
                    let (rim, foot, here) = if face == self.level {
                        let Some(foot) = reach(on) else {
                            return false;
                        };
                        (self.big, foot, out)
                    } else {
                        let d = self.x * angle.cos() + self.y * angle.sin();
                        let level = self.normal.dot(&(self.start - self.on));
                        let rim = (level - self.big * self.normal.dot(&d)) / rise;
                        let foot = (way.at(angle) - self.on).dot(&self.axis);
                        (rim, foot, high)
                    };
                    here > rim.min(foot) + near && here < rim.max(foot) - near
                })
            })
        })
    }

    /// Whether a ball of radius `r` goes round, or the refusal that names the largest
    /// that does.
    fn fitted(&self, model: &BRepModel, r: f64) -> OperationResult<()> {
        let fits = |r: f64| self.goes_round(r) && self.crossed(model, r).is_none();
        if fits(r) {
            return Ok(());
        }
        let why = match self.crossed(model, r) {
            Some(face) if self.goes_round(r) => {
                format!("would run over another boundary of face {face}")
            }
            _ => "is too big for its two faces".to_string(),
        };
        let (mut most, mut not) = (0.0, r);
        while not - most > 0.5 * model.tolerance.distance() {
            let mid = 0.5 * (most + not);
            if fits(mid) {
                most = mid;
            } else {
                not = mid;
            }
        }
        Err(OperationError::InvalidGeometry(format!(
            "a blend of {r} on rim {} {why}: the largest that fits is just under {}",
            self.edge,
            rounded_down(most)
        )))
    }

    /// The round's surface and its borders on `faces`, and half-way along it a place on
    /// it and the way out of the solid.
    #[allow(clippy::type_complexity)] // Reason: one shape, named where it is taken apart.
    fn shape(
        &self,
        faces: [FaceId; 2],
        r: f64,
    ) -> OperationResult<(Box<dyn Surface>, [Box<dyn Curve>; 2], (Point3, Vector3))> {
        let way = self.way(r).ok_or_else(|| missing("room for the ball"))?;
        let [level, wall] = self.toward();
        let made =
            pipe(way, [level, wall], r, [0.0, self.turn]).map_err(|why| numeric(why.reason()))?;
        let (surface, on_level, on_wall) = made;
        let tracks = if faces[0] == self.level {
            [on_level, on_wall]
        } else {
            [on_wall, on_level]
        };
        let half = 0.5 * self.turn;
        let out = level.at(half) + wall.at(half);
        let out = out.normalize().map_err(numeric)?;
        let middle = way.at(half) + out * r;
        Ok((surface, tracks, (middle, out * -self.side)))
    }
}

/// Rounds `edge`, a part of a leaning rim, where another round is `joined` to it at
/// both its ends. Nothing elsewhere.
pub(in crate::operations) fn round_part(
    model: &mut BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    r: f64,
    joined: &dyn Fn(VertexId) -> bool,
    tol: Tolerance,
) -> OperationResult<Option<(FaceId, BlendEdgeSurgery)>> {
    let e = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
    if e.is_loop() || !joined(e.start_vertex) || !joined(e.end_vertex) {
        return Ok(None);
    }
    let Some(rim) = Leaning::read(model, edge, faces, tol)? else {
        return Ok(None);
    };
    rim.fitted(model, r)?;
    let (surface, tracks, middle) = rim.shape(faces, r)?;
    // At the start from the second face to the first, at the end back.
    let cap = |angle: f64, from: usize| -> OperationResult<Box<dyn Curve>> {
        let at = rim.place(r, angle)?;
        let k = usize::from(faces[from] == rim.wall);
        Ok(Box::new(ball_arc(
            at.centre,
            r,
            at.feet[k],
            at.feet[1 - k],
        )?))
    };
    let caps = (cap(0.0, 1)?, cap(rim.turn, 0)?);
    open::strip(model, edge, faces, surface, middle, tracks, caps, tol).map(Some)
}

/// Whether a round of `r` fits on the whole leaning rim `edge`; nothing where it is no
/// such rim.
pub(in crate::operations) fn round_fits(
    model: &BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    r: f64,
    tol: Tolerance,
) -> Option<OperationResult<()>> {
    let closed = model.edges.get(edge).is_some_and(Edge::is_loop);
    let rim = closed.then(|| Leaning::read(model, edge, faces, tol));
    match rim? {
        Ok(rim) => rim.map(|rim| rim.fitted(model, r)),
        Err(why) => Some(Err(why)),
    }
}

/// Rounds the whole leaning rim `edge` and gives the new face; nothing where it is no
/// such rim.
pub(in crate::operations) fn round_whole(
    model: &mut BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    r: f64,
    tol: Tolerance,
) -> OperationResult<Option<FaceId>> {
    let Some(rim) = Leaning::read(model, edge, faces, tol)? else {
        return Ok(None);
    };
    rim.fitted(model, r)?;
    let vertex = model.edges.get(edge).map(|e| e.start_vertex);
    let vertex = vertex.ok_or_else(|| missing("an edge"))?;
    let (surface, tracks, (middle, away)) = rim.shape(faces, r)?;
    let first = rim.place(r, 0.0)?;
    let feet = if faces[0] == rim.level {
        first.feet
    } else {
        [first.feet[1], first.feet[0]]
    };
    let ahead = tracks[0].evaluate(tracks[0].parameter_range().start)?;
    let ahead = ahead.derivative1;

    // The rim's vertex moves along the seam that starts there; the other face
    // gets one of its own.
    let seams = faces.map(|f| seams_at(model, f, edge, vertex));
    let keeps = usize::from(seams[0].is_empty() && !seams[1].is_empty());
    let mut vertices = [vertex; 2];
    for (k, p) in feet.into_iter().enumerate() {
        if k != keeps {
            vertices[k] = model.vertices.add(p.x, p.y, p.z);
        } else if !model.vertices.set_position(vertex, p.x, p.y, p.z) {
            return Err(missing("a vertex"));
        }
    }
    let mut borders = [edge; 2];
    for (k, track) in tracks.into_iter().enumerate() {
        for &seam in &seams[k] {
            shorten(model, faces[k], seam, vertex, vertices[k], tol)?;
        }
        borders[k] = add_edge(model, [vertices[k]; 2], track, tol);
        replace(model, faces[k], edge, borders[k], |way| way)?;
    }
    model.edges.remove(edge);

    let (u, v) = surface.closest_point(&middle, tol).map_err(numeric)?;
    let orientation = orient_face_for_outward_at(surface.as_ref(), away, u, v)?;
    let surface = model.surfaces.add(surface);
    let seam = ball_arc(first.centre, r, feet[0], feet[1])?;
    let seam = add_edge(model, vertices, Box::new(seam), tol);
    // The face lies on the left of its boundary seen from outside.
    let out = (feet[0] - first.centre) + (feet[1] - first.centre);
    let left = (out * -rim.side).cross(&ahead);
    let [near, far] = if left.dot(&(feet[1] - feet[0])) > 0.0 {
        [0, 1]
    } else {
        [1, 0]
    };
    let mut around = Loop::new(0, LoopType::Outer);
    for (e, way) in [
        (borders[near], true),
        (seam, near == 0),
        (borders[far], false),
        (seam, near != 0),
    ] {
        around.add_edge(e, way);
    }
    let around = model.loops.add(around);
    let face = Face::new(0, surface, around, orientation);
    let made = model.faces.add(face);
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, made);
    for face in faces {
        fit_surface(model, face)?;
    }
    Ok(Some(made))
}
