//! The persistent ids of a boolean's result faces, one rule for both booleans.
//!
//! A recorded history names faces by these ids: a fillet of the rim a cut
//! made, a dimension, a datum. Replaying the history on the other boolean
//! must therefore give every face the id it had, so neither pipeline names
//! faces for itself.

use crate::primitives::face::FaceId;
use crate::primitives::persistent_id::{PersistentId, Role};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

use super::BooleanOp;
use std::collections::BTreeMap;

/// One face a boolean's result has from one operand face.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Offspring {
    /// The operand face it was cut from, and that face's solid.
    pub parent: FaceId,
    pub from: SolidId,
    /// Whether the boolean cut the operand face (even into one piece).
    pub cut: bool,
    /// The mean of its outer boundary's edge ends, which orders the pieces of
    /// one operand face.
    pub centre: [f64; 3],
}

/// The persistent id of each of `faces`, before the operands retire.
///
/// Every id comes from the operand face's own ([`Role::BooleanFromA`] /
/// [`Role::BooleanFromB`]) and the operand solid's, so a face that survives
/// the boolean (and a later mould of an operand) keeps an id traceable to
/// where it came from.
///
/// A face taken WHOLE, the one face its parent gave and that parent named,
/// INHERITS its parent's id: identity follows the entity across unrelated
/// booleans (dimension ids must not drift). A cut face gets a derived id even
/// when it stays one piece: a plate's top that gained a bore's loop is a
/// different entity, and inheriting there would silently re-bind labels and
/// GD&T anchored to the face before the cut.
///
/// The pieces of one operand face are ordered by centre and the ordinal
/// folded into the operation's tag, so each gets its own id. The order is
/// geometric: stable under a structure-preserving mould, best-effort under an
/// edit that reorders the pieces.
pub(crate) fn boolean_face_ids(
    model: &BRepModel,
    faces: &[Offspring],
    operation: BooleanOp,
    solid_b: SolidId,
) -> Vec<PersistentId> {
    let op_tag = format!("boolean_{operation:?}");
    let mut groups: BTreeMap<(FaceId, SolidId), Vec<usize>> = BTreeMap::new();
    for (i, f) in faces.iter().enumerate() {
        groups.entry((f.parent, f.from)).or_default().push(i);
    }
    let mut ids = vec![PersistentId::root(&[]); faces.len()];
    for ((parent, from), mut pieces) in groups {
        // A parent that carries no id (a solid built without an event key)
        // gets one keyed on its solid: traceable, not mould-stable.
        let parent_pid = model.face_pid(parent).unwrap_or_else(|| {
            let seed = match model.solid_pid(from) {
                Some(sp) => format!("{}|origface|{}", sp.as_u128(), parent),
                None => format!("origface|{from}|{parent}"),
            };
            PersistentId::root(seed.as_bytes())
        });
        let role = if from == solid_b {
            Role::BooleanFromB {
                source_face_pid: parent_pid,
            }
        } else {
            Role::BooleanFromA {
                source_face_pid: parent_pid,
            }
        };
        // The operand solid's id binds the face to this boolean of it.
        let mut parents: Vec<PersistentId> = Vec::with_capacity(2);
        parents.extend(model.solid_pid(from));
        parents.push(parent_pid);

        if let [only] = pieces[..] {
            let cut = faces[only].cut;
            ids[only] = if !cut && model.face_pids.contains_key(&parent) {
                parent_pid
            } else {
                PersistentId::derive(&parents, &op_tag, &role)
            };
            continue;
        }
        pieces.sort_by(|&a, &b| {
            faces[a]
                .centre
                .partial_cmp(&faces[b].centre)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for (k, &i) in pieces.iter().enumerate() {
            ids[i] = PersistentId::derive(&parents, &format!("{op_tag}#{k}"), &role);
        }
    }
    ids
}
