//! What a lemon's or an apple's face says at a tip of the side a point is on.
//!
//! The surface is pointed there: it has no one normal, but a cone of them,
//! one along each meridian that leaves the tip. Cut into thin plane fans from
//! the tip, a face that takes in the meridians from `u0` to `u1` meets it in
//! corners of `|ρ'| du`, `(ρ', z')` the meridian's unit tangent there, each
//! with its own meridian's normal. The angle-weighted pseudonormal's share is
//! their limit, `∫ n(u) |ρ'| du`, which is elementary. (The angle weights are
//! those of Bærentzen and Aanæs, "Signed distance computation using the angle
//! weighted pseudonormal", 2005.)

use crate::math::Vector3;
use crate::operations::boolean_general::domain::TrimKind;
use crate::operations::boolean_general::face_domain::face_domain;
use crate::operations::boolean_general::AnalyticSurface;
use crate::primitives::face::FaceId;
use crate::primitives::surface::SurfaceOfRevolution;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;

/// Face `face_id`'s share, summed outward, of the angle-weighted pseudonormal
/// at vertex `vid`, and the angle it fills there; `None` where that vertex is
/// not a tip of a spindle the face lies on.
pub(super) fn corner_normal(
    model: &BRepModel,
    face_id: FaceId,
    vid: VertexId,
) -> Option<(Vector3, f64)> {
    let surface = model.surfaces.get(model.faces.get(face_id)?.surface_id)?;
    surface.as_any().downcast_ref::<SurfaceOfRevolution>()?;
    let at = model.vertices.get(vid)?.point();
    let domain = face_domain(model, face_id).ok()?;
    let AnalyticSurface::Revolved { frame, meridian } = domain.surface else {
        return None;
    };
    if !meridian.pointed() {
        return None;
    }
    let outward = if domain.reversed { -1.0 } else { 1.0 };
    let reach = model.tolerance().distance();
    let mut sum = Vector3::ZERO;
    let mut filled = 0.0;
    // The face's loops run along the tip's line in the parameter plane with
    // the face on their left: toward rising `u` at the lower tip, falling at
    // the upper. What they run back over is not the face's.
    for t in domain.loops.iter().flatten() {
        if !matches!(t.kind, TrimKind::Pole { .. }) || t.pole.distance(&at) > reach {
            continue;
        }
        let (u0, u1) = if t.uv0.y > 0.0 {
            (t.uv1.x, t.uv0.x)
        } else {
            (t.uv0.x, t.uv1.x)
        };
        let (across, along) = meridian.normal(t.uv0.y);
        // `|ρ'|` is the normal's part along the axis.
        let weight = along.abs();
        let round = frame.x * (u1.sin() - u0.sin()) + frame.y * (u0.cos() - u1.cos());
        sum = sum + (round * across + frame.z * (along * (u1 - u0))) * (outward * weight);
        filled += weight * (u1 - u0);
    }
    (filled > 0.0).then_some((sum, filled))
}
