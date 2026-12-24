//! A boolean of many solids in one call: every tool cut from a target, or
//! every solid of a list joined.
//!
//! The operands are sorted into groups whose members' boxes stand apart
//! ([`apart_groups`]). Solids whose boxes are apart share no point, so a group
//! is its own union: its members' shells laid in one solid as peer bodies,
//! with nothing computed. Each group is then one boolean, so a drilled
//! pattern costs as many booleans as its overlaps need, not one for each hole.
//!
//! The call is whole or nothing: it runs under one rollback, and a refusal of
//! any group leaves the model, every operand included, as it was. It is
//! recorded as the one operation the caller asked for.
//!
//! The grouping is ported from springrep, `src/boolean/mod.rs`
//! (`apart_groups`, `union_all`, `difference_all`; MIT OR Apache-2.0,
//! Copyright (c) 2026 Springcraft, Inc.; see `geometry-engine/NOTICE`).
//! What differs: the boxes are the pipeline's own for a face it leaves whole
//! ([`super::whole::face_box`]), and a solid with none stands in a group of
//! its own.

use super::error::GeneralBooleanError;
use super::planar::solid_faces;
use super::whole::{clear, face_box, Box3};
use crate::operations::{BooleanOp, BooleanOptions, OperationError};
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;

type Result<T> = std::result::Result<T, GeneralBooleanError>;

/// A box holding every face of `solid`; `None` where a face has no bound.
fn solid_box(model: &BRepModel, solid: SolidId) -> Result<Option<Box3>> {
    let mut all: Option<Box3> = None;
    for face in solid_faces(model, solid)? {
        let Some(bb) = face_box(model, face) else {
            return Ok(None);
        };
        all = Some(match all {
            None => bb,
            Some(a) => (a.0.min(&bb.0), a.1.max(&bb.1)),
        });
    }
    Ok(all)
}

/// `solids` sorted into groups whose members' boxes stand clear of each other,
/// in their order.
fn apart_groups(model: &BRepModel, solids: &[SolidId]) -> Result<Vec<Vec<SolidId>>> {
    let mut groups: Vec<Vec<(SolidId, Option<Box3>)>> = Vec::new();
    for &s in solids {
        let bb = solid_box(model, s)?;
        let apart = |g: &Vec<(SolidId, Option<Box3>)>| {
            g.iter()
                .all(|(_, other)| matches!((&bb, other), (Some(a), Some(b)) if clear(a, b)))
        };
        match groups.iter_mut().find(|g| apart(g)) {
            Some(g) => g.push((s, bb)),
            None => groups.push(vec![(s, bb)]),
        }
    }
    Ok(groups
        .into_iter()
        .map(|g| g.into_iter().map(|(s, _)| s).collect())
        .collect())
}

/// The solids of `group`, which share no point, as one solid: the first, with
/// the others' bodies as peers and their voids as voids. The others are
/// retired and what is written on their drawings handed on.
fn gathered(model: &mut BRepModel, group: &[SolidId]) -> Result<SolidId> {
    let Some((&first, rest)) = group.split_first() else {
        return Err(GeneralBooleanError::Missing("operand solid"));
    };
    if rest.is_empty() {
        return Ok(first);
    }
    let mut peers = Vec::new();
    let mut voids = Vec::new();
    for &s in rest {
        let solid = model
            .solids
            .get(s)
            .ok_or(GeneralBooleanError::Missing("operand solid"))?;
        peers.push(solid.outer_shell);
        peers.extend(solid.peer_shells.iter().copied());
        voids.extend(solid.inner_shells.iter().copied());
    }
    for &s in rest {
        model.solids.remove(s);
    }
    let solid = model
        .solids
        .get_mut(first)
        .ok_or(GeneralBooleanError::Missing("operand solid"))?;
    solid.peer_shells.extend(peers);
    solid.inner_shells.extend(voids);
    solid.invalidate_mass_props_cache();
    model.hand_on_gdt(rest, first);
    Ok(first)
}

/// Every solid of `solids` joined into one, as [`super::boolean`] joins two:
/// the same result as joining them one at a time, in any order. The operands
/// are retired, or, where any part of it is refused, all left as they were.
pub fn union_all(
    model: &mut BRepModel,
    solids: &[SolidId],
    options: BooleanOptions,
) -> Result<SolidId> {
    if solids.len() < 2 {
        return Err(GeneralBooleanError::Operation(
            "a union of many solids needs at least two".into(),
        ));
    }
    many(model, None, solids, options)
}

/// `target` with every solid of `tools` cut away, as [`super::boolean`] cuts
/// one: the same result as cutting them one at a time, in any order. The
/// operands are retired, or, where any part of it is refused, all left as they
/// were.
pub fn difference_all(
    model: &mut BRepModel,
    target: SolidId,
    tools: &[SolidId],
    options: BooleanOptions,
) -> Result<SolidId> {
    if tools.is_empty() {
        return Err(GeneralBooleanError::Operation(
            "a cut by many tools needs at least one".into(),
        ));
    }
    many(model, Some(target), tools, options)
}

fn many(
    model: &mut BRepModel,
    target: Option<SolidId>,
    solids: &[SolidId],
    options: BooleanOptions,
) -> Result<SolidId> {
    let mut seen = std::collections::BTreeSet::new();
    if let Some(twice) = target.iter().chain(solids).find(|s| !seen.insert(**s)) {
        return Err(GeneralBooleanError::Operation(format!(
            "solid {twice} is named twice in one boolean"
        )));
    }
    let mut refusal: Option<GeneralBooleanError> = None;
    let out = crate::operations::lifecycle::with_rollback(model, |model| {
        fold(model, target, solids, &options).map_err(|e| {
            let refused = OperationError::InvalidInput {
                parameter: "operands".into(),
                expected: "operands the general boolean takes".into(),
                received: e.to_string(),
            };
            refusal = Some(e);
            refused
        })
    });
    match (out, refusal) {
        (Ok(id), _) => Ok(id),
        (Err(_), Some(e)) => Err(e),
        (Err(e), None) => Err(GeneralBooleanError::Operation(e.to_string())),
    }
}

/// The groups of `solids` gathered and combined one after another.
fn fold(
    model: &mut BRepModel,
    target: Option<SolidId>,
    solids: &[SolidId],
    options: &BooleanOptions,
) -> Result<SolidId> {
    // Each tool is asked on its own, before any is gathered: in a group one
    // that misses would hide behind the others that cut.
    if let (Some(t), true) = (target, options.refuse_disjoint_difference) {
        if let Some(&tool) = solids.iter().find(|&&s| super::misses(model, t, s)) {
            return Err(GeneralBooleanError::DisjointTool { tool });
        }
    }
    let options = &BooleanOptions {
        refuse_disjoint_difference: false,
        ..options.clone()
    };
    let mut groups = apart_groups(model, solids)?.into_iter();
    let (mut out, op) = match target {
        Some(t) => (t, BooleanOp::Difference),
        None => {
            let first = groups
                .next()
                .ok_or(GeneralBooleanError::Missing("operand solid"))?;
            (gathered(model, &first)?, BooleanOp::Union)
        }
    };
    let mut taken = Vec::new();
    for group in groups {
        let tool = gathered(model, &group)?;
        let (next, contacts) = super::boolean_step(model, out, tool, op, options.clone(), false)?;
        out = next;
        taken.extend(contacts);
    }
    let mut parameters = serde_json::json!({ "target": target, "solids": solids });
    super::write::say_taken(&mut parameters, &taken);
    let named = |ids: &[SolidId]| ids.iter().map(|&s| u64::from(s)).collect::<Vec<u64>>();
    let inputs = named(&target.iter().chain(solids).copied().collect::<Vec<_>>());
    let op_kind = match target {
        Some(_) => "boolean_difference_all",
        None => "boolean_union_all",
    };
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new(op_kind)
            .with_parameters(parameters)
            .with_input_solids(inputs.clone())
            .with_output_solids([u64::from(out)])
            .with_deleted_solids(
                inputs
                    .into_iter()
                    .filter(|&s| s != u64::from(out))
                    .collect::<Vec<u64>>(),
            ),
    );
    Ok(out)
}
