//! A part's identity across the server: its PART KEY, the model's scope with
//! the solid's persistent id. A solid's persistent id is seeded from the
//! event that created it and kept by a boolean (the base's), so the key is
//! the same after a restart, a document reopen, an undo or a timeline replay
//! -- where the public object UUID is minted afresh and the part id may
//! change. Shared by the agent guidance (its evidence index) and the part
//! graph (each part's target).

use geometry_engine::primitives::topology_builder::BRepModel;

use crate::part_mgr::ModelKey;

/// The scope of a model: its document (`doc:<id>`) or its part document
/// (`part:<uuid>`). Two models never share a scope, so their solids never
/// share a part key.
pub(crate) fn scope_of(key: &ModelKey) -> String {
    match key {
        ModelKey::Part { id } => format!("part:{id}"),
        ModelKey::Legacy { document_id } => format!("doc:{document_id}"),
    }
}

/// The part key of `solid` in `model` (of scope `scope`): `<scope>/pid:<hex>`
/// by the solid's persistent id, or `<scope>/solid:<id>` for a solid without
/// one (not stable across a replay). See the module documentation.
pub(crate) fn part_key(scope: &str, model: &BRepModel, solid: u32) -> String {
    match model.solid_pid(solid) {
        Some(pid) => format!("{scope}/pid:{:032x}", pid.0),
        None => format!("{scope}/solid:{solid}"),
    }
}
