//! A blend of part of a rim: an open arc between two faces turned about one
//! axis, as a rounded corner is in the loop of edges round a plate.
//!
//! It has the section of the whole rim and ends square, in planes through the
//! axis. So does whatever it runs on into, which makes the end of the one the end
//! of the other.

use super::*;
use crate::operations::edge_blend_topology::BlendEdgeSurgery;
use crate::operations::slanted_end::{end_face_at, Caps};
use crate::primitives::curve::CurveId;

/// A part of a rim and how far round the axis it goes.
struct Part {
    rim: Rim,
    /// From the edge's start to its end, right-handed about the axis.
    turn: f64,
}

/// `v` turned by `angle` about the unit vector `axis`.
fn turned_about(v: Vector3, axis: Vector3, angle: f64) -> Vector3 {
    let (sin, cos) = angle.sin_cos();
    v * cos + axis.cross(&v) * sin + axis * (axis.dot(&v) * (1.0 - cos))
}

impl Part {
    fn read(
        model: &BRepModel,
        id: EdgeId,
        faces: [FaceId; 2],
        tol: Tolerance,
    ) -> OperationResult<Option<Self>> {
        let edge = model.edges.get(id).ok_or_else(|| missing("an edge"))?;
        if edge.is_loop() {
            return Ok(None);
        }
        let Some(rim) = read(model, id, faces, tol)? else {
            return Ok(None);
        };
        // Step by step, each far less than half a turn.
        const STEPS: usize = 16;
        let side = rim.axis.cross(&rim.out);
        let angle = |t: f64| -> OperationResult<f64> {
            let d = edge.evaluate(t, &model.curves)? - rim.centre;
            Ok(d.dot(&side).atan2(d.dot(&rim.out)))
        };
        let (mut turn, mut last) = (0.0, 0.0);
        for i in 1..=STEPS {
            let now = angle(i as f64 / STEPS as f64)?;
            let step: f64 = now - last;
            turn += step - TAU * (step / TAU).round();
            last = now;
        }
        Ok(Some(Self { rim, turn }))
    }

    /// Away from the axis, a share `t` of the way along.
    fn out(&self, t: f64) -> Vector3 {
        turned_about(self.rim.out, self.rim.axis, self.turn * t)
    }

    fn point(&self, t: f64, p: P) -> Point3 {
        self.rim.centre + self.out(t) * p[0] + self.rim.axis * p[1]
    }

    /// Whether the edge ends at `t` in a plane through the axis: where another
    /// blend takes over, or in a flat face lying so.
    fn ends_square(
        &self,
        model: &BRepModel,
        t: f64,
        vertex: VertexId,
        joined: &dyn Fn(VertexId) -> bool,
        tol: Tolerance,
    ) -> bool {
        let along = self.rim.axis.cross(&self.out(t));
        joined(vertex)
            || end_face_at(
                model,
                vertex,
                self.rim.sides.each_ref().map(|s| s.face),
                self.rim.edge,
            )
            .is_some_and(|n| n.cross(&along).magnitude() <= tol.angle().sin())
    }

    /// A face something else bounds where the blend would lie on it.
    /// What ends where this does, and another blend does too, is that one's to look at.
    fn crossed(
        &self,
        model: &BRepModel,
        feet: [P; 2],
        joined: &dyn Fn(VertexId) -> bool,
    ) -> Option<FaceId> {
        const PLACES: usize = 48;
        let rim = &self.rim;
        let own = model.edges.get(rim.edge);
        let ends = own.map(|e| [e.start_vertex, e.end_vertex])?;
        let theirs = |v: VertexId| ends.contains(&v) && joined(v);
        let side = rim.axis.cross(&rim.out) * self.turn.signum();
        let reach = rim.sides[0].rim[0].max(feet[0][0]).max(feet[1][0]);
        for (s, foot) in rim.sides.iter().zip(feet) {
            let taken = s.travel(foot);
            for id in boundary(model, s.face) {
                let Some(edge) = model.edges.get(id).filter(|_| id != rim.edge) else {
                    continue;
                };
                if theirs(edge.start_vertex) || theirs(edge.end_vertex) {
                    continue;
                }
                for i in 0..=PLACES {
                    let Ok(p) = edge.evaluate(i as f64 / PLACES as f64, &model.curves) else {
                        continue;
                    };
                    let d = p - rim.centre;
                    let round = d.dot(&side).atan2(d.dot(&rim.out)).rem_euclid(TAU);
                    let slack = 10.0 * rim.tol / reach;
                    let within = round > slack && round < self.turn.abs() - slack;
                    let far = s.travel(rim.flat(p));
                    // Off the axis: there every way round is as good.
                    let off = rim.flat(p)[0] > rim.tol;
                    if within && off && far > rim.tol && far < taken - rim.tol {
                        return Some(s.face);
                    }
                }
            }
        }
        None
    }

    /// The section, or a refusal naming the largest that fits.
    fn fitted(
        &self,
        model: &BRepModel,
        size: Size,
        joined: &dyn Fn(VertexId) -> bool,
    ) -> OperationResult<Section> {
        let free = [f64::INFINITY; 2];
        let section = self.rim.fitted(model, size, free)?;
        let Some(face) = self.crossed(model, section.feet, joined) else {
            return Ok(section);
        };
        let (mut fits, mut not) = (0.0, 1.0);
        while (not - fits) * size.first() > 0.5 * self.rim.tol {
            let mid = 0.5 * (fits + not);
            let clear = |s: Section| self.crossed(model, s.feet, joined).is_none();
            if self.rim.section(size.scaled(mid)).is_some_and(clear) {
                fits = mid;
            } else {
                not = mid;
            }
        }
        Err(OperationError::InvalidGeometry(format!(
            "a blend of {} on edge {} would run over another boundary of face {face}: the largest \
             that fits is just under {}",
            size.first(),
            self.rim.edge,
            rounded_down(fits * size.first())
        )))
    }

    /// The circle `foot` goes round on, from the edge's start to its end.
    fn track(&self, foot: P) -> OperationResult<Box<dyn Curve>> {
        let arc = Arc::with_x_axis(
            self.rim.centre + self.rim.axis * foot[1],
            self.rim.axis * self.turn.signum(),
            self.rim.out,
            foot[0],
            0.0,
            self.turn.abs(),
        );
        Ok(Box::new(arc.map_err(numeric)?))
    }

    /// The section itself at `t`, from the foot on one face to that on the other.
    fn across(&self, section: &Section, t: f64, from: usize) -> OperationResult<Box<dyn Curve>> {
        let [a, b] = [from, 1 - from].map(|k| self.point(t, section.feet[k]));
        let Some((centre, r)) = section.ball else {
            return Ok(Box::new(Line::new(a, b)));
        };
        Ok(Box::new(ball_arc(self.point(t, centre), r, a, b)?))
    }

    /// The blend's surface and the way out of the solid half-way along it.
    fn surface(&self, section: &Section) -> OperationResult<(Box<dyn Surface>, Vector3, Point3)> {
        // Its parameter starts over behind the strip, not in it.
        let mid = self.out(0.5);
        let rim = Rim {
            out: -mid,
            sides: self.rim.sides.clone(),
            ..self.rim
        };
        let feet = section.feet;
        let half = |p: P| mid * p[0] + rim.axis * p[1];
        let chord = [
            0.5 * (feet[0][0] + feet[1][0]),
            0.5 * (feet[0][1] + feet[1][1]),
        ];
        match section.ball {
            Some((centre, r)) => {
                let spoke = sub(chord, centre);
                let spoke = add([0.0; 2], spoke, r / length(spoke));
                let (surface, _) = rim.ball_surface(centre, r, feet)?;
                let away = half(spoke) * if rim.raised { 1.0 } else { -1.0 };
                Ok((surface, away, rim.centre + half(add(centre, spoke, 1.0))))
            }
            None => {
                let square = turned(sub(feet[1], feet[0]));
                let sum = add(rim.sides[0].normal, rim.sides[1].normal, 1.0);
                let away = half(square) * dot(square, sum).signum();
                let (surface, _) = rim.bevel_surface(feet)?;
                Ok((surface, away, rim.centre + half(chord)))
            }
        }
    }
}

/// The shorter arc of the ball `r` round `centre` from `a` to `b`.
pub(in crate::operations) fn ball_arc(
    centre: Point3,
    r: f64,
    a: Point3,
    b: Point3,
) -> OperationResult<Arc> {
    let (x, y) = (a - centre, b - centre);
    let normal = x.cross(&y);
    let turn = normal.magnitude().atan2(x.dot(&y));
    Arc::with_x_axis(centre, normal, x, r, 0.0, turn).map_err(numeric)
}

/// Blends `edge`, part of a rim, where it ends square at both its ends and at one
/// of them in another blend, as `joined` tells. Nothing elsewhere: such an edge is
/// the ordinary blend's.
pub(in crate::operations) fn blend_part(
    model: &mut BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    size: Size,
    joined: &dyn Fn(VertexId) -> bool,
    tol: Tolerance,
) -> OperationResult<Option<(FaceId, BlendEdgeSurgery)>> {
    let ends = {
        let e = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
        [e.start_vertex, e.end_vertex]
    };
    if !ends.into_iter().any(joined) {
        return Ok(None);
    }
    let Some(part) = Part::read(model, edge, faces, tol)? else {
        return Ok(None);
    };
    let square = |(t, v)| part.ends_square(model, t, v, joined, tol);
    if ![(0.0, ends[0]), (1.0, ends[1])].into_iter().all(square) {
        return Ok(None);
    }
    let section = part.fitted(model, size, joined)?;
    let (surface, away, middle) = part.surface(&section)?;
    let tracks = [part.track(section.feet[0])?, part.track(section.feet[1])?];
    let caps = (
        part.across(&section, 0.0, 1)?,
        part.across(&section, 1.0, 0)?,
    );
    strip(
        model,
        edge,
        faces,
        surface,
        (middle, away),
        tracks,
        caps,
        tol,
    )
    .map(Some)
}

/// The four-sided face of a blend on `surface`: `tracks` are the curves it leaves
/// the two faces along, from the edge's start, and `caps` those it ends in, at the
/// start from the second face to the first and at the end back. `away` points out
/// of the solid at `middle`, a place on it.
#[allow(clippy::too_many_arguments)] // Reason: one face, each argument a part of its boundary.
pub(in crate::operations) fn strip(
    model: &mut BRepModel,
    edge: EdgeId,
    faces: [FaceId; 2],
    surface: Box<dyn Surface>,
    (middle, away): (Point3, Vector3),
    tracks: [Box<dyn Curve>; 2],
    caps: Caps,
    tol: Tolerance,
) -> OperationResult<(FaceId, BlendEdgeSurgery)> {
    let ends = {
        let e = model.edges.get(edge).ok_or_else(|| missing("an edge"))?;
        [e.start_vertex, e.end_vertex]
    };
    let (u, v) = surface.closest_point(&middle, tol).map_err(numeric)?;
    let orientation = orient_face_for_outward_at(surface.as_ref(), away, u, v)?;
    // The face lies on the left of its loop seen from outside, whichever of the
    // edge's two faces is the first.
    let half = |track: &dyn Curve| {
        let range = track.parameter_range();
        track.evaluate(0.5 * (range.start + range.end))
    };
    let [one, other] = [half(tracks[0].as_ref())?, half(tracks[1].as_ref())?];
    let across = other.position - one.position;
    let on_the_left = away.cross(&one.derivative1).dot(&across) >= 0.0;
    let surface = model.surfaces.add(surface);

    let mut corners = [[0; 2]; 2];
    let mut trims: [(EdgeId, CurveId); 2] = [(0, 0); 2];
    for (k, track) in tracks.into_iter().enumerate() {
        let range = track.parameter_range();
        for (corner, t) in corners[k].iter_mut().zip([range.start, range.end]) {
            let p = track.point_at(t).map_err(numeric)?;
            *corner = model.vertices.add_or_find(p.x, p.y, p.z, tol.distance());
        }
        let id = add_edge(model, corners[k], track, tol);
        let curve = model.edges.get(id).map(|e| e.curve_id);
        trims[k] = (id, curve.ok_or_else(|| missing("an edge"))?);
    }
    let [[a0, a1], [b0, b1]] = corners;
    let first = add_edge(model, [b0, a0], caps.0, tol);
    let last = add_edge(model, [a1, b1], caps.1, tol);
    let mut boundary = Loop::new(0, LoopType::Outer);
    let [near, far] = if on_the_left { [0, 1] } else { [1, 0] };
    for (e, way) in [
        (trims[near].0, true),
        (last, on_the_left),
        (trims[far].0, false),
        (first, on_the_left),
    ] {
        boundary.add_edge(e, way);
    }
    let boundary = model.loops.add(boundary);
    let face = model
        .faces
        .add(Face::new(0, surface, boundary, orientation));
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
    let surgery = BlendEdgeSurgery {
        original_edge: edge,
        original_v0: ends[0],
        original_v1: ends[1],
        face1: faces[0],
        face2: faces[1],
        trim1_edge: trims[0].0,
        trim2_edge: trims[1].0,
        trim1_curve: trims[0].1,
        trim2_curve: trims[1].1,
        cap_v0_edge: first,
        cap_v1_edge: last,
        v_t1_start: a0,
        v_t1_end: a1,
        v_t2_start: b0,
        v_t2_end: b1,
        original_v0_corner_shared: false,
        original_v1_corner_shared: false,
    };
    Ok((face, surgery))
}
