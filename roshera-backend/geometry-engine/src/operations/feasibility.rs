//! F6-α: radius vs. curvature feasibility gate.
//!
//! ## What this is
//!
//! Pre-flight check for fillet operations. Given a set of edges and a
//! requested blend radius, scan each edge's adjacent faces, find the
//! tightest analytic curvature on those faces, and reject if the
//! requested radius would not fit a rolling ball of that size.
//!
//! On rejection the result is the structured Diagnostics-α variant
//! [`BlendFailure::RadiusExceedsCurvature`] carrying the offending
//! edge, the radius the caller asked for, and `r_max = 1 / |κ_max|`
//! at the binding face. The Phase-2 typed surface
//! [`OperationError::BlendFailed`] wraps this for callers that route
//! through the kernel's standard error type.
//!
//! ## Why this matters
//!
//! Without an upper bound on the rolling-ball radius the spine
//! solver in `operations::spine_solver` will run a marching iteration
//! that diverges (a ball larger than the local feature can't sit in
//! the dihedral pocket). The downstream failure mode is either a
//! topology-corruption error a thousand lines deeper, or a
//! `SpineSolverDiverged` after burning the iteration budget. The
//! pre-flight catches the case cheaply and tells the agent /
//! frontend the maximum radius that *will* succeed at this site, so
//! a "try `r_max * 0.95`" recovery loop is trivial.
//!
//! ## What this MVP covers (and what it doesn't)
//!
//! The check inspects analytic surfaces only:
//!
//! | Surface   | Max curvature `κ_max`                |
//! |-----------|--------------------------------------|
//! | `Plane`   | 0 (never binds)                      |
//! | `Cylinder`| `1 / radius`                         |
//! | straight fillet | `1 / radius`                   |
//! | `Sphere`  | `1 / radius`                         |
//! | `Torus`   | `1 / minor_radius` (worst case)      |
//! | other     | skipped (pass-through, no rejection) |
//!
//! Cones (variable-curvature along the axis), `RuledSurface`, and
//! `NurbsSurface` are deliberately *not* checked here — sampling-
//! based curvature evaluation on those surfaces is F6-β work. The
//! MVP catches the common "fillet too big for the cylinder it sits
//! on" failures the integration tests target and leaves the rest as
//! pass-through so the existing dispatch (spine solver, etc.) keeps
//! handling them.
//!
//! ## Which side the ball is on
//!
//! Only a face that curves round the ball limits it: the inside of a hole's
//! wall under a fillet in its corner, the outside of a rod whose rim is
//! rounded. On the other side any radius touches it. The edge says which: a
//! convex one has the ball in the material, a concave one in the open. Where
//! the edge cannot be read the face is taken to limit the ball.
//!
//! ## Where this runs
//!
//! Called from `fillet_edges` (operations/fillet.rs) before the corners are
//! looked at, for the edges asked for and again for those tangent propagation
//! adds; and for a closed rim (`coaxial_rim`) whose ball turns out too big. Pure
//! read-only — never mutates the model.

use crate::operations::diagnostics::BlendFailure;
use crate::operations::edge_classification::{
    classify_dihedral, find_adjacent_faces, DihedralClass,
};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::surface::{Sphere, Torus};
use crate::primitives::topology_builder::BRepModel;

/// Run the F6-α feasibility check.
///
/// Returns `Ok(())` if every selected edge can host a rolling ball
/// of `radius` against every adjacent analytic face. Returns
/// [`BlendFailure::RadiusExceedsCurvature`] for the **first**
/// offending (edge, face) pair found — the failure carries the
/// binding `r_max` so callers can retry below that bound.
///
/// `radius` ≤ 0 is treated as "no upper bound to check" and passes
/// through; the caller's parameter validation handles negative or
/// zero radii.
pub fn validate_radius_against_curvature(
    model: &BRepModel,
    edges: &[EdgeId],
    radius: f64,
) -> Result<(), BlendFailure> {
    if !(radius > 0.0) {
        return Ok(());
    }

    for &edge_id in edges {
        let faces = find_adjacent_faces(model, edge_id);
        // Which way the ball lies from the faces, along their normals.
        let ball = match classify_dihedral(model, edge_id) {
            Ok(Some(DihedralClass::Convex)) => Some(-1.0),
            Ok(Some(DihedralClass::Concave)) => Some(1.0),
            _ => None,
        };
        for face_id in faces {
            let Some(r_max) = hollow(model, edge_id, face_id, ball) else {
                continue;
            };
            if radius >= r_max - model.tolerance.distance() {
                return Err(BlendFailure::RadiusExceedsCurvature {
                    edge: edge_id,
                    // Analytic surfaces in this MVP have uniform
                    // curvature, so the "station" is informational
                    // only. F6-β will report the true arc-length
                    // parameter once we evaluate curve points.
                    station: 0.5,
                    r_requested: radius,
                    r_max,
                });
            }
        }
    }
    Ok(())
}

/// The radius of the round face, or of the tube of the ring, that a ball on the
/// `ball` side of it lies in the hollow of; either side where that is not known.
/// `None` on the outside of it, and on every other surface: a plane limits no
/// ball, and the rest are measured where the blend is made.
fn hollow(model: &BRepModel, edge: EdgeId, face: FaceId, ball: Option<f64>) -> Option<f64> {
    let f = model.faces.get(face)?;
    let surface = model.surfaces.get(f.surface_id)?;
    if let Some(ring) = surface.as_any().downcast_ref::<Torus>() {
        // Its own normal points away from the middle of the tube.
        let inside = ball.is_none_or(|ball| ball * f.orientation.sign() < 0.0);
        return inside.then_some(ring.minor_radius);
    }
    let at = model.edges.get(edge)?.evaluate(0.5, &model.curves).ok()?;
    let (radius, middle) = if let Some((on, axis, radius)) = straight_round(surface) {
        (radius, on + axis * (at - on).dot(&axis))
    } else {
        let ball = surface.as_any().downcast_ref::<Sphere>()?;
        (ball.radius, ball.center)
    };
    let (u, v) = surface.closest_point(&at, model.tolerance).ok()?;
    let normal = surface.normal_at(u, v).ok()? * f.orientation.sign();
    let inside = ball.is_none_or(|ball| ball * normal.dot(&(middle - at)) > 0.0);
    inside.then_some(radius)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    /// Construct a unit cylinder solid and return its solid id.
    fn unit_cylinder(model: &mut BRepModel, radius: f64) -> GeometryId {
        TopologyBuilder::new(model)
            .create_cylinder_3d(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                radius,
                1.0,
            )
            .expect("cylinder construction must succeed for positive dims")
    }

    /// Collect every edge id of the solid (outer + inner shells).
    fn all_edge_ids(model: &BRepModel, solid_id: crate::primitives::solid::SolidId) -> Vec<EdgeId> {
        let mut edges = Vec::new();
        let solid = model.solids.get(solid_id).expect("solid present");
        let shell_ids = std::iter::once(solid.outer_shell)
            .chain(solid.inner_shells.iter().copied())
            .chain(solid.peer_shells.iter().copied());
        for shell_id in shell_ids {
            let shell = model.shells.get(shell_id).expect("shell present");
            for &face_id in &shell.faces {
                let face = model.faces.get(face_id).expect("face present");
                let loop_data = model.loops.get(face.outer_loop).expect("loop present");
                for &eid in &loop_data.edges {
                    if !edges.contains(&eid) {
                        edges.push(eid);
                    }
                }
            }
        }
        edges
    }

    #[test]
    fn empty_edge_set_passes() {
        let model = BRepModel::new();
        assert!(validate_radius_against_curvature(&model, &[], 0.5).is_ok());
    }

    #[test]
    fn zero_or_negative_radius_passes_through() {
        // Negative / zero radius is the caller's parameter problem;
        // the feasibility gate is not the place to reject it.
        let model = BRepModel::new();
        assert!(validate_radius_against_curvature(&model, &[1, 2], 0.0).is_ok());
        assert!(validate_radius_against_curvature(&model, &[1, 2], -1.0).is_ok());
    }

    #[test]
    fn unresolved_edges_are_skipped() {
        // Bogus edge ids resolve to no adjacent faces. The gate is
        // pre-flight — `validate_can_apply` rejects unknown ids
        // earlier with InvalidInput. The feasibility gate must not
        // panic or wrong-reject in that case.
        let model = BRepModel::new();
        assert!(validate_radius_against_curvature(&model, &[9999, 8888], 1.0).is_ok());
    }

    #[test]
    fn small_radius_against_unit_cylinder_passes() {
        let mut model = BRepModel::new();
        let solid_id = match unit_cylinder(&mut model, 1.0) {
            GeometryId::Solid(s) => s,
            other => panic!("expected solid, got {:?}", other),
        };
        let edges = all_edge_ids(&model, solid_id);
        assert!(
            validate_radius_against_curvature(&model, &edges, 0.1).is_ok(),
            "r=0.1 ≪ cylinder radius 1.0 must pass"
        );
    }

    #[test]
    fn oversize_radius_against_unit_cylinder_rejects_with_typed_failure() {
        let mut model = BRepModel::new();
        let solid_id = match unit_cylinder(&mut model, 1.0) {
            GeometryId::Solid(s) => s,
            other => panic!("expected solid, got {:?}", other),
        };
        let edges = all_edge_ids(&model, solid_id);

        let result = validate_radius_against_curvature(&model, &edges, 2.0);
        match result {
            Err(BlendFailure::RadiusExceedsCurvature {
                r_requested, r_max, ..
            }) => {
                assert_eq!(r_requested, 2.0);
                assert!(
                    (r_max - 1.0).abs() < 1e-9,
                    "expected r_max = 1/(1/1.0) = 1.0, got {}",
                    r_max
                );
            }
            Ok(()) => panic!("r=2.0 against cylinder radius=1.0 must be rejected by F6-α"),
            Err(other) => panic!("expected RadiusExceedsCurvature, got {:?}", other),
        }
    }

    #[test]
    fn a_ball_as_large_as_the_wall_is_refused_and_one_just_under_is_not() {
        let mut model = BRepModel::new();
        let solid_id = match unit_cylinder(&mut model, 1.0) {
            GeometryId::Solid(s) => s,
            other => panic!("expected solid, got {:?}", other),
        };
        let edges = all_edge_ids(&model, solid_id);
        assert!(
            validate_radius_against_curvature(&model, &edges, 1.0).is_err(),
            "r=1.0 == r_max must reject"
        );
        assert!(
            validate_radius_against_curvature(&model, &edges, 0.9999).is_ok(),
            "r=0.9999 < r_max must pass"
        );
    }
}
