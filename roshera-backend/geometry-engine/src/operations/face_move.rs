//! Moving a flat face of a part that already exists.
//!
//! [`super::extrude::extrude_face`] can build new walls onto the face's own
//! rim. That is the right part only while the swept face runs through empty
//! space. Pushed into the part, the new walls lie on the old ones and nothing
//! is taken away; pulled up a pocket, they lie on the pocket's walls. Those
//! two moves are what they are at a machine: material taken off the part, or
//! put on it. So the volume the face sweeps is built as a body of its own and
//! cut from the part or joined to it.
//!
//! The part keeps its id. The boolean runs on a stand-in that holds the
//! part's shells, and the part then takes the result's shells, so its name,
//! tolerances and mates stay on it.

use super::boolean::{BooleanOp, BooleanOptions};
use super::boolean_general::{boolean_step, GeneralBooleanError};
use super::deep_clone::deep_clone_faces;
use super::delete::{prune_boolean_orphan_topology, EntityType};
use super::extrude::create_fresh_extrusion;
use super::{CommonOptions, OperationError, OperationResult};
use crate::math::{Point3, Vector3};
use crate::primitives::face::FaceId;
use crate::primitives::persistent_id::{PersistentId, Role};
use crate::primitives::solid::{Solid, SolidId};
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;

/// How a face of an existing part is moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FaceMove {
    /// New walls on the face's own rim: nothing stands where it goes.
    Stitched,
    /// The swept volume is taken off the part.
    Cut,
    /// The swept volume is put on the part, and meets more of it than the
    /// face itself.
    Joined,
}

impl FaceMove {
    /// The recorded word.
    pub(super) fn word(self) -> &'static str {
        match self {
            FaceMove::Stitched => "stitched",
            FaceMove::Cut => "cut",
            FaceMove::Joined => "joined",
        }
    }
}

/// Points of an edge read to find how far a face reaches.
const EDGE_POINTS: usize = 8;

/// A box in the coordinates of a sweep: two across it, one along it.
struct Reach {
    low: [f64; 3],
    high: [f64; 3],
}

impl Reach {
    /// The reach of a face's edges, each point taken back along the sweep to
    /// the plane of the moved face: `across` gives the first two coordinates,
    /// the height above that plane is the third.
    fn of(
        model: &BRepModel,
        face: FaceId,
        origin: Point3,
        across: [Vector3; 2],
        normal: Vector3,
        sweep: Vector3,
    ) -> Option<Self> {
        let face = model.faces.get(face)?;
        let mut reach = Reach {
            low: [f64::INFINITY; 3],
            high: [f64::NEG_INFINITY; 3],
        };
        for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for &e in &model.loops.get(l)?.edges {
                let edge = model.edges.get(e)?;
                for i in 0..=EDGE_POINTS {
                    let t = i as f64 / EDGE_POINTS as f64;
                    let from = edge.evaluate(t, &model.curves).ok()? - origin;
                    let height = from.dot(&normal);
                    let flat = from - sweep * (height / sweep.dot(&normal));
                    let at = [flat.dot(&across[0]), flat.dot(&across[1]), height];
                    for ((low, high), x) in reach.low.iter_mut().zip(&mut reach.high).zip(at) {
                        *low = low.min(x);
                        *high = high.max(x);
                    }
                }
            }
        }
        Some(reach)
    }
}

/// How `face` of `solid` is to be moved by `distance` along the unit
/// `direction`.
///
/// Refused: a face that is not flat, and a sweep that slides the face in its
/// own plane; neither sweeps a volume with the face as its end.
pub(super) fn face_move(
    model: &BRepModel,
    solid: SolidId,
    face_id: FaceId,
    direction: Vector3,
    distance: f64,
    tolerance: f64,
) -> OperationResult<FaceMove> {
    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;
    let flat = model
        .surfaces
        .get(face.surface_id)
        .is_some_and(|s| s.as_any().is::<Plane>());
    if !flat {
        return Err(OperationError::InvalidInput {
            parameter: "face_id".into(),
            expected: "a flat face of the part".into(),
            received: format!("face {face_id}, which is curved"),
        });
    }
    let read = |e| OperationError::NumericalError(format!("the moved face: {e:?}"));
    let normal = face.normal_at(0.5, 0.5, &model.surfaces).map_err(read)?;
    let origin = face.point_at(0.5, 0.5, &model.surfaces).map_err(read)?;
    let along = direction.dot(&normal);
    if (along * distance).abs() <= tolerance {
        return Err(OperationError::InvalidInput {
            parameter: "direction".into(),
            expected: "a direction out of the face's own plane".into(),
            received: format!("({}, {}, {})", direction.x, direction.y, direction.z),
        });
    }
    let height = along * distance;
    if height < 0.0 {
        return Ok(FaceMove::Cut);
    }
    let u = normal.perpendicular();
    let across = [u, normal.cross(&u)];
    let missing = || OperationError::InvalidBRep("a face of the part cannot be read".to_string());
    let base = Reach::of(model, face_id, origin, across, normal, direction).ok_or_else(missing)?;
    let owner = model.solids.get(solid).ok_or_else(missing)?;
    for shell in owner.all_shells() {
        for &other in &model.shells.get(shell).ok_or_else(missing)?.faces {
            if other == face_id {
                continue;
            }
            let reach =
                Reach::of(model, other, origin, across, normal, direction).ok_or_else(missing)?;
            let above = reach.high[2] > tolerance && reach.low[2] < height + tolerance;
            let over = (0..2).all(|i| {
                reach.low[i] <= base.high[i] + tolerance && reach.high[i] >= base.low[i] - tolerance
            });
            if above && over {
                return Ok(FaceMove::Joined);
            }
        }
    }
    Ok(FaceMove::Stitched)
}

/// Cuts the volume `face_id` sweeps from `solid`, or joins it on. The solid
/// keeps its id. Returned: what of the part's old boundary is gone.
pub(super) fn cut_or_join(
    model: &mut BRepModel,
    solid: SolidId,
    face_id: FaceId,
    direction: Vector3,
    distance: f64,
    how: FaceMove,
) -> OperationResult<Vec<(EntityType, u32)>> {
    let tool = swept_body(model, face_id, direction, distance)?;
    let owner = model
        .solids
        .get(solid)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent solid not found".to_string()))?;
    let mut stand_in = Solid::new(0, owner.outer_shell);
    stand_in.inner_shells = owner.inner_shells.clone();
    stand_in.peer_shells = owner.peer_shells.clone();
    let stand_in = model.solids.add(stand_in);

    let op = if how == FaceMove::Cut {
        BooleanOp::Difference
    } else {
        BooleanOp::Union
    };
    let options = BooleanOptions {
        common: CommonOptions {
            validate_before: false,
            ..CommonOptions::default()
        },
        ..BooleanOptions::default()
    };
    let (result, _) =
        boolean_step(model, stand_in, tool, op, options, false).map_err(|e| match e {
            GeneralBooleanError::EmptyResult => OperationError::EmptyResult,
            other => OperationError::InvalidGeometry(format!(
                "the face cannot be moved by {distance}: {other}"
            )),
        })?;

    let made = model
        .solids
        .remove(result)
        .ok_or_else(|| OperationError::InvalidBRep("the moved part is missing".to_string()))?;
    let owner = model
        .solids
        .get_mut(solid)
        .ok_or_else(|| OperationError::InvalidGeometry("Parent solid not found".to_string()))?;
    owner.outer_shell = made.outer_shell;
    owner.inner_shells = made.inner_shells;
    owner.peer_shells = made.peer_shells;
    prune_boolean_orphan_topology(model)
}

/// The volume `face_id` sweeps, as a body that shares nothing with the part.
fn swept_body(
    model: &mut BRepModel,
    face_id: FaceId,
    direction: Vector3,
    distance: f64,
) -> OperationResult<SolidId> {
    // The far end may land on corners of the part; it must not take them.
    let prior = model.begin_vertex_reuse_scope_with(std::collections::HashSet::new());
    let built = swept_body_in_scope(model, face_id, direction, distance);
    model.end_vertex_reuse_scope(prior);
    built
}

fn swept_body_in_scope(
    model: &mut BRepModel,
    face_id: FaceId,
    direction: Vector3,
    distance: f64,
) -> OperationResult<SolidId> {
    let copy = deep_clone_faces(model, &[face_id], &[])?
        .first()
        .copied()
        .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;
    // Named after the face that moves, so the faces the move makes are found
    // again when the distance is edited.
    if let Some(source_pid) = model.face_pid(face_id) {
        let role = Role::Generic {
            source_pid,
            label: "swept".to_string(),
        };
        model.set_face_pid(
            copy,
            PersistentId::derive(&[source_pid], "extrude_face", &role),
        );
    }
    let base = model
        .faces
        .get(copy)
        .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?
        .clone();
    // A body is swept forwards: its walls and ends take their outward side
    // from the direction, not from the sign of the distance.
    let forwards = direction * distance.signum();
    let body = create_fresh_extrusion(model, &base, copy, forwards, distance.abs(), true)?;
    model.solid_pids.remove(&body);
    Ok(body)
}
