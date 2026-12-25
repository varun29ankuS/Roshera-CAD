//! The wall of a curved profile that runs from the axis to the axis: a
//! lemon, an apple, a drop drawn as one curve.
//!
//! It closes at both ends and has no rim, so its boundary is what cuts it
//! open: the profile itself, turned to the seam's half-plane, run up and
//! back between the two points where it meets the axis. The surface is the
//! exact one, the profile turned about the axis.

use super::super::{OperationError, OperationResult};
use crate::math::{Matrix4, Point3, Vector3};
use crate::operations::orientation::orient_face_for_outward;
use crate::primitives::curve::{Curve, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceId};
use crate::primitives::r#loop::{Loop, LoopId, LoopType};
use crate::primitives::surface::{SurfaceId, SurfaceOfRevolution};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::f64::consts::{PI, TAU};

/// The loop that cuts such a wall open: `seam` from `s` to `e` and back.
fn up_and_back(model: &mut BRepModel, seam: Box<dyn Curve>, [s, e]: [VertexId; 2]) -> LoopId {
    let range = seam.parameter_range();
    let seam = model.curves.add(seam);
    let seam = model.edges.add(Edge::new(
        0,
        s,
        e,
        seam,
        EdgeOrientation::Forward,
        ParameterRange::new(range.start, range.end),
    ));
    let mut around = Loop::new(0, LoopType::Outer);
    around.add_edge(seam, true);
    around.add_edge(seam, false);
    model.loops.add(around)
}

/// The loop of a face that is the whole of `surface`: its profile, up and
/// back, between new vertices where it meets the axis. `None` where the
/// profile does not run from the axis to the axis, or not all the way round.
pub(crate) fn cut_open(model: &mut BRepModel, surface: SurfaceId) -> Option<LoopId> {
    let surface = model.surfaces.get(surface)?;
    let surface = surface.as_any().downcast_ref::<SurfaceOfRevolution>()?;
    let profile = surface.profile_curve.clone_box();
    let range = profile.parameter_range();
    let mut ends = [Point3::ORIGIN; 2];
    for (end, t) in ends.iter_mut().zip([range.start, range.end]) {
        *end = profile.point_at(t).ok()?;
        let w = *end - surface.axis_origin;
        let off = w - surface.axis_direction * w.dot(&surface.axis_direction);
        if off.magnitude() > model.tolerance().distance() {
            return None;
        }
    }
    let closed = (surface.angle.abs() - TAU).abs() <= 1e-12 * TAU;
    if !closed || ends[0].distance(&ends[1]) <= model.tolerance().distance() {
        return None;
    }
    let tips = ends.map(|p| model.vertices.add_unchecked(p.x, p.y, p.z));
    Some(up_and_back(model, profile, tips))
}

/// The wall `profile` sweeps in a full turn about the axis through
/// `origin`, from the vertex `s` to `e`, both on the axis, its seam in the
/// half-plane `seam_way` points into. The profile stays on one side of the
/// axis; the solid lies to the side every other band's does.
pub(super) fn wall(
    model: &mut BRepModel,
    profile: &dyn Curve,
    [s, e]: [VertexId; 2],
    origin: Point3,
    axis: Vector3,
    seam_way: Vector3,
) -> OperationResult<FaceId> {
    let invalid = |what: &str| OperationError::InvalidGeometry(format!("revolve: {what}"));
    let number = |e| OperationError::NumericalError(format!("revolve closed wall: {e}"));
    let tol = model.tolerance().distance();
    let start = model
        .vertices
        .get_position(s)
        .map(Point3::from)
        .ok_or_else(|| invalid("closed wall start vertex"))?;

    let range = profile.parameter_range();
    let middle = profile
        .evaluate(0.5 * (range.start + range.end))
        .map_err(number)?;
    let out_of_axis = |p: Point3| {
        let w = p - origin;
        w - axis * w.dot(&axis)
    };
    let away = out_of_axis(middle.position).normalize()?;
    let forward =
        (profile.evaluate(range.start).map_err(number)?.position - start).magnitude() <= tol;
    // The solid lies to one side of the profile's travel, as for a straight
    // band: outward is the half-plane's normal crossed with the travel.
    let travel = if forward {
        middle.derivative1
    } else {
        -middle.derivative1
    };
    let outward = axis.cross(&away).cross(&travel).normalize()?;

    let turned = axis.dot(&seam_way.cross(&away)).atan2(seam_way.dot(&away));
    let mut seam = profile
        .clone_box()
        .transform(&Matrix4::rotation_axis(origin, axis, -turned)?);
    if !forward {
        seam = seam.reversed();
    }
    let surface = SurfaceOfRevolution::new(origin, axis, seam.clone_box(), TAU).map_err(number)?;
    let surface = model.surfaces.add(Box::new(surface));
    let around = up_and_back(model, seam, [s, e]);

    // The surface's side is read half a turn from the seam.
    let there = Matrix4::from_axis_angle(&axis, PI - turned)?.transform_vector(&outward);
    let on = model
        .surfaces
        .get(surface)
        .ok_or_else(|| invalid("closed wall surface"))?;
    let side = orient_face_for_outward(on, there)?;
    let mut face = Face::new(0, surface, around, side);
    face.outer_loop = around;
    let face = model.faces.add(face);
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face);
    Ok(face)
}
