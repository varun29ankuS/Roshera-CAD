//! Sheets rebuilt from their history.
//!
//! A drawing is created from a part and then edited: renamed, its title block
//! filled in (material, approval), views added and removed, deleted. Every
//! edit is a recorded event, the annotations of its dimensions (tolerance,
//! text, move, suppression: `drawing.dimension.update`) included.
//! [`rebuild_drawings`] replays them all, in order, on top of the sheet re-derived from the part as it stands at the drawing's
//! position in the history (moulds folded in, so the sheet follows the part).
//!
//! Before this, only the creation and a projection switch were replayed: a
//! server restart lost every sheet, and a dimension edit -- which rebuilds the
//! part and re-derives its sheets -- silently reset the title block and dropped
//! added views.
//!
//! The part's state at each position comes from the [`FrameCache`], so a
//! history with many sheet edits costs one geometry replay, not one per edit.

use std::collections::HashMap;

use geometry_engine::drawing::added_view;
use geometry_engine::drawing::types::{Drawing, ProjectionType, TitleBlock, ViewSource};
use serde_json::Value;
use uuid::Uuid;

use crate::frames::FrameCache;
use crate::mould::{is_param_meta, OverrideSet};
use crate::replay::{
    rederive_part_drawing, sheet_switches, with_followed_solid, DrawingRederive, SheetSwitch,
};
use crate::types::{Operation, TimelineEvent};

/// The sheets a history rebuilds, and what it could not.
#[derive(Debug, Default)]
pub struct DrawingRebuild {
    /// Rebuilt sheets, keyed by their recorded drawing id.
    pub drawings: HashMap<Uuid, Drawing>,
    /// Sheets or edits that could not be replayed, stated by event.
    pub issues: Vec<String>,
    /// What was derived and what was reused (a test checks this, not a clock).
    pub stats: RebuildStats,
}

/// Derivation work one [`rebuild_drawings`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RebuildStats {
    /// Sheets derived from the part (hidden lines, dimensions).
    pub sheets_derived: usize,
    /// Sheets taken from the cache: same geometry, same creation event.
    pub sheets_reused: usize,
    /// Added views projected.
    pub views_projected: usize,
    /// Added views taken from the cache.
    pub views_reused: usize,
}

fn refs(e: &TimelineEvent, key: &str, kind: &str) -> Vec<Uuid> {
    let Operation::Generic { parameters, .. } = &e.operation else {
        return Vec::new();
    };
    parameters
        .get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str()?.strip_prefix(kind)?.parse::<Uuid>().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn params(e: &TimelineEvent) -> Option<&Value> {
    let Operation::Generic { parameters, .. } = &e.operation else {
        return None;
    };
    Some(parameters.get("params").unwrap_or(parameters))
}

fn kind(e: &TimelineEvent) -> &str {
    match &e.operation {
        Operation::Generic { command_type, .. } => command_type.as_str(),
        _ => "",
    }
}

/// The sheet-cache key of the sheet `event` (a `drawing.create_from_part`)
/// derives from `geometry` (the effective geometry events before it) under
/// projection `switch`. Certification and [`rebuild_drawings`] both use it,
/// so a sheet derived by one is reused by the other.
pub fn sheet_key(
    geometry: &[TimelineEvent],
    event: &TimelineEvent,
    switch: Option<&SheetSwitch>,
) -> [u8; 32] {
    FrameCache::derived_key(
        &FrameCache::key_of(geometry),
        event,
        format!("{switch:?}").as_bytes(),
    )
}

/// Is `event` part of the geometry a sheet is derived from (what
/// [`rebuild_drawings`] replays): not a `param.*` override, not a document
/// event (`drawing.*`, annotations -- anything with a dotted kind)?
pub(crate) fn is_geometry_event(event: &TimelineEvent) -> bool {
    let k = kind(event);
    !is_param_meta(k) && !k.contains('.')
}

/// The edits of one layout event: one verb's (`edit`), or a batch's in the
/// order they were made (`edits`). `None` when any cannot be read.
fn layout_edits(params: Option<&Value>) -> Option<Vec<geometry_engine::drawing::LayoutEdit>> {
    let params = params?;
    match params.get("edits") {
        Some(edits) => serde_json::from_value(edits.clone()).ok(),
        None => Some(vec![
            serde_json::from_value(params.get("edit")?.clone()).ok()?
        ]),
    }
}

/// Rebuild every sheet `events` creates, with its recorded edits applied.
pub fn rebuild_drawings(events: &[TimelineEvent], frames: &FrameCache) -> DrawingRebuild {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    // The part as it stands NOW: the whole history's geometry, moulds folded
    // into the events they target, document events (drawings, annotations)
    // left out. A sheet is a sheet of its part -- the part followed through
    // every later feature (`with_followed_solid`) -- not of the part as it
    // stood when the sheet was made: fillets added after a drawing never
    // reached it, and the export refused the stale sheet for good.
    let overrides = OverrideSet::collect(events);
    let switches = sheet_switches(events);
    let geometry: Vec<TimelineEvent> = ordered
        .iter()
        // Deletes travel with the geometry: the replay below skips the deleted
        // feature's steps (the sheet must not show a feature that is gone).
        .filter(|e| is_geometry_event(e) || kind(e) == crate::mould::SUPPRESS_COMMAND)
        .map(|e| {
            overrides
                .overridden_event(e)
                .unwrap_or_else(|| (*e).clone())
        })
        .collect();
    let mut out = DrawingRebuild::default();

    for e in ordered {
        let k = kind(e);
        if is_param_meta(k) || !k.starts_with("drawing.") {
            continue;
        }
        let target = refs(e, "inputs", "drawing:")
            .into_iter()
            .chain(refs(e, "outputs", "drawing:"))
            .next();
        match k {
            "drawing.create_from_part" => {
                let switch = target.and_then(|id| switches.get(&id).cloned());
                let followed = match with_followed_solid(events, e) {
                    Ok(f) => f,
                    Err(what) => {
                        out.issues.push(format!(
                            "sequence {}: the sheet's part {what} was deleted",
                            e.sequence_number
                        ));
                        continue;
                    }
                };
                // The derived sheet depends only on the part's geometry, the
                // event (its part followed to now), and the projection switch:
                // reuse it when all three are unchanged (an edit-only undo).
                let key = sheet_key(&geometry, &followed, switch.as_ref());
                let derived = match frames.sheet(&key) {
                    Some(hit) => {
                        out.stats.sheets_reused += 1;
                        DrawingRederive::Rebuilt(hit.0, Box::new(hit.1.clone()))
                    }
                    None => {
                        let (model, outcome, _) = frames.replay(&geometry);
                        let d = rederive_part_drawing(&model, &followed, &outcome.id_remap, switch);
                        if let DrawingRederive::Rebuilt(id, sheet) = &d {
                            out.stats.sheets_derived += 1;
                            frames.store_sheet(key, *id, (**sheet).clone());
                        }
                        d
                    }
                };
                match derived {
                    DrawingRederive::Rebuilt(id, sheet) => {
                        let mut sheet = *sheet;
                        // The name the sheet was created with (recorded since
                        // 11-12; older events keep the derived default).
                        if let Some(name) = params(e)
                            .and_then(|p| p.get("name"))
                            .and_then(Value::as_str)
                            .filter(|n| !n.trim().is_empty())
                        {
                            sheet.name = name.to_string();
                        }
                        sheet.stabilize_view_ids();
                        if let Some(why) = sheet
                            .location_scheme
                            .as_ref()
                            .and_then(|s| s.not_applied.as_ref())
                        {
                            out.issues.push(format!(
                                "drawing {id}: its location scheme no longer applies, and it is \
                                 measured from the corner of the part: {why}"
                            ));
                        }
                        out.drawings.insert(id, sheet);
                    }
                    DrawingRederive::Dangling(what) => out.issues.push(format!(
                        "sequence {}: the sheet's part {what} is gone",
                        e.sequence_number
                    )),
                    DrawingRederive::Failed(why) => out.issues.push(format!(
                        "sequence {}: the sheet could not be rebuilt: {why}",
                        e.sequence_number
                    )),
                }
            }
            "drawing.rename" => {
                let name = params(e)
                    .and_then(|p| p.get("new_name"))
                    .and_then(Value::as_str);
                if let (Some(id), Some(name)) = (target, name) {
                    if let Some(d) = out.drawings.get_mut(&id) {
                        d.name = name.to_string();
                    }
                }
            }
            "drawing.title_block.update" => {
                let tb = params(e)
                    .and_then(|p| p.get("title_block"))
                    .and_then(|v| serde_json::from_value::<TitleBlock>(v.clone()).ok());
                match (target, tb) {
                    (Some(id), Some(tb)) => {
                        if let Some(d) = out.drawings.get_mut(&id) {
                            d.title_block = tb;
                        }
                    }
                    _ => out.issues.push(format!(
                        "sequence {}: a title-block edit could not be read",
                        e.sequence_number
                    )),
                }
            }
            "drawing.add_view" => {
                let Some(id) = target else { continue };
                if !out.drawings.contains_key(&id) {
                    continue;
                }
                let p = params(e);
                let parsed = p.and_then(|p| {
                    Some((
                        p.get("name")?.as_str()?.to_string(),
                        serde_json::from_value::<ViewSource>(p.get("source")?.clone()).ok()?,
                        serde_json::from_value::<ProjectionType>(p.get("projection")?.clone())
                            .ok()?,
                        serde_json::from_value::<[f64; 2]>(p.get("position_mm")?.clone()).ok()?,
                        p.get("scale")?.as_f64()?,
                    ))
                });
                let Some((name, source, projection, position, scale)) = parsed else {
                    out.issues.push(format!(
                        "sequence {}: an added view could not be read",
                        e.sequence_number
                    ));
                    continue;
                };
                // The view's part as it stands now (followed through later
                // features): projected once per (geometry, event), reused.
                let followed = match with_followed_solid(events, e) {
                    Ok(f) => f,
                    Err(what) => {
                        out.issues.push(format!(
                            "sequence {}: an added view's part {what} was deleted",
                            e.sequence_number
                        ));
                        continue;
                    }
                };
                let source = params(&followed)
                    .and_then(|p| {
                        serde_json::from_value::<ViewSource>(p.get("source")?.clone()).ok()
                    })
                    .unwrap_or(source);
                // A view added to a sheet drawn in a part frame is projected
                // in that frame (the move is part of the cache key).
                // The frame is the sheet's part's: a view of another part is
                // not moved.
                let drawn_frame = out.drawings.get(&id).and_then(|d| {
                    let ViewSource::Part { part_id, .. } = source;
                    let same_part = d.views.first().is_some_and(|v| {
                        let ViewSource::Part {
                            part_id: sheet_part,
                            ..
                        } = v.source;
                        sheet_part == part_id
                    });
                    d.drawn_frame.clone().filter(|_| same_part)
                });
                let key = FrameCache::derived_key(
                    &FrameCache::key_of(&geometry),
                    &followed,
                    format!("{drawn_frame:?}").as_bytes(),
                );
                let projected = match frames.view(&key) {
                    Some(hit) => {
                        out.stats.views_reused += 1;
                        Ok((*hit).clone())
                    }
                    None => {
                        let (model, outcome, _) = frames.replay(&geometry);
                        let ViewSource::Part { part_id, solid_id } = source;
                        let live = outcome
                            .id_remap
                            .get(&(solid_id as u64))
                            .copied()
                            .unwrap_or(solid_id as u64) as u32;
                        let source_live = ViewSource::Part {
                            part_id,
                            solid_id: live,
                        };
                        let r = match &drawn_frame {
                            Some(f) => {
                                match geometry_engine::drawing::model_in_drawn_frame(
                                    &model, live, f,
                                ) {
                                    Some(framed) => added_view(
                                        &framed,
                                        source_live,
                                        projection,
                                        name,
                                        position,
                                        scale,
                                    ),
                                    None => Err(
                                        geometry_engine::drawing::ProjectionError::SolidNotFound(
                                            live,
                                        ),
                                    ),
                                }
                            }
                            None => {
                                added_view(&model, source_live, projection, name, position, scale)
                            }
                        };
                        if let Ok(v) = &r {
                            out.stats.views_projected += 1;
                            frames.store_view(key, v.clone());
                        }
                        r
                    }
                };
                match projected {
                    Ok(mut view) => {
                        if let Some(vid) = refs(e, "outputs", "view:").into_iter().next() {
                            view.id = geometry_engine::drawing::types::ProjectedViewId(vid);
                        }
                        if let Some(d) = out.drawings.get_mut(&id) {
                            d.add_view(view);
                        }
                    }
                    Err(err) => out.issues.push(format!(
                        "sequence {}: an added view could not be projected: {err}",
                        e.sequence_number
                    )),
                }
            }
            "drawing.remove_view" => {
                let vid = params(e)
                    .and_then(|p| p.get("view_id"))
                    .and_then(|v| serde_json::from_value::<Uuid>(v.clone()).ok());
                if let (Some(id), Some(vid)) = (target, vid) {
                    if let Some(d) = out.drawings.get_mut(&id) {
                        let removed =
                            d.remove_view(geometry_engine::drawing::types::ProjectedViewId(vid));
                        if !removed {
                            out.issues.push(format!(
                                "sequence {}: the removed view {vid} is not on the rebuilt sheet",
                                e.sequence_number
                            ));
                        }
                    }
                }
            }
            "drawing.view.update" => {
                let p = params(e);
                let vid = p
                    .and_then(|p| p.get("view_id"))
                    .and_then(|v| serde_json::from_value::<Uuid>(v.clone()).ok());
                let edit = p.and_then(|p| {
                    serde_json::from_value::<geometry_engine::drawing::types::ViewEdit>(p.clone())
                        .ok()
                });
                // A drag records where it put every view it moved (`moves`:
                // the dragged view and the views FRONT carried), resolved by
                // the kernel when it was made; replay puts them exactly
                // there, checked as the live drag was. An edit recorded
                // before drags were resolved has no `moves` and applies as
                // it always did.
                let moves = match p.and_then(|p| p.get("moves")) {
                    None => Ok(None),
                    Some(m) => serde_json::from_value::<
                        Vec<geometry_engine::drawing::types::ViewMove>,
                    >(m.clone())
                    .map(Some),
                };
                match (target, vid, edit, moves) {
                    (Some(id), Some(vid), Some(mut edit), Ok(moves)) => {
                        if moves.is_some() {
                            edit.position_mm = None;
                        }
                        if let Some(d) = out.drawings.get_mut(&id) {
                            if let Err(err) = d.apply_view_edit(
                                geometry_engine::drawing::types::ProjectedViewId(vid),
                                &edit,
                                moves.as_deref(),
                            ) {
                                out.issues.push(format!(
                                    "sequence {}: a view edit no longer applies: {err}",
                                    e.sequence_number
                                ));
                            }
                        }
                    }
                    _ => out.issues.push(format!(
                        "sequence {}: a view edit could not be read",
                        e.sequence_number
                    )),
                }
            }
            // What was authored on one dimension -- tolerance, text, a move,
            // a suppression -- as the whole record, keyed by the dimension's
            // durable key. It is put back as recorded even when the rebuilt
            // sheet no longer carries that dimension: the sheet certificate
            // then reports the edit as dangling. It is never moved to another
            // dimension, and never dropped here without a trace.
            "drawing.dimension.update" => {
                let p = params(e);
                let key = p.and_then(|p| p.get("key")).and_then(Value::as_str);
                let edit = p.and_then(|p| p.get("edit")).and_then(|v| {
                    serde_json::from_value::<geometry_engine::drawing::DimensionEdit>(v.clone())
                        .ok()
                });
                match (target, key, edit) {
                    (Some(id), Some(key), Some(edit)) => {
                        if let Some(d) = out.drawings.get_mut(&id) {
                            d.apply_dimension_edit(key, edit);
                        }
                    }
                    _ => out.issues.push(format!(
                        "sequence {}: a dimension annotation could not be read",
                        e.sequence_number
                    )),
                }
            }
            // One layout verb (`drawing_move_dimension`, `drawing_align`,
            // `drawing_move_view`, `drawing_reattach_leader`,
            // `drawing_remove_view`, `drawing_remove_dimension`): its whole
            // edit in one event, so one undo takes it back. Applied all or
            // nothing, as the live verb was; an edit that no longer applies
            // (a moved view that no longer fits) is stated, never half-done.
            geometry_engine::drawing::LAYOUT_UPDATE_EVENT => {
                match (target, layout_edits(params(e))) {
                    (Some(id), Some(edits)) => {
                        let Some(d) = out.drawings.get_mut(&id) else {
                            continue;
                        };
                        for edit in edits {
                            if let Err(err) = d.apply_layout_edit(&edit) {
                                out.issues.push(format!(
                                    "sequence {}: a layout edit no longer applies: {err}",
                                    e.sequence_number
                                ));
                            } else if !edit.authored_views.is_empty() {
                                // A chosen view is drawn HERE, not after the
                                // whole history: the events that follow move
                                // it and dimension on it.
                                let (model, _, _) = frames.replay(&geometry);
                                for v in &edit.authored_views {
                                    if let Err(r) = geometry_engine::drawing::authored_view::replay(
                                        &model, d, v,
                                    ) {
                                        out.issues.push(format!(
                                            "sequence {}: {} is not drawn: {}",
                                            e.sequence_number,
                                            v.view.name(),
                                            r.message
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    _ => out.issues.push(format!(
                        "sequence {}: a layout edit could not be read",
                        e.sequence_number
                    )),
                }
            }
            "drawing.delete" => {
                if let Some(id) = target {
                    out.drawings.remove(&id);
                }
            }
            // Applied at creation (`switches`); one that cannot be read was
            // not, and is said.
            crate::replay::DRAWING_SET_SCHEME_KIND => {
                let read = params(e).map(|p| {
                    serde_json::from_value::<crate::replay::ChosenScheme>(p.clone()).is_ok()
                });
                if target.is_none() || read != Some(true) {
                    out.issues.push(format!(
                        "sequence {}: a location scheme could not be read",
                        e.sequence_number
                    ));
                }
            }
            // Projection switches and the paper chosen for a sheet
            // (`drawing.set_sheet`) are applied at creation (`switches`);
            // exports, renders and quality runs change nothing on the sheet.
            _ => {}
        }
    }
    // Dimensions ADDED to a sheet, and the edits that reshape its automatic
    // ones (a chain restyle, an undone count), were replayed above as
    // records; they are measured onto their views on the part as it stands
    // now -- by the persistent ids of their faces. One that no longer
    // measures is left off its view and stated here; the sheet certificate
    // reports it dangling.
    let needs: Vec<Uuid> = out
        .drawings
        .iter()
        .filter(|(_, d)| {
            !d.added_dimensions.is_empty()
                || d.dimension_edits.values().any(|e| {
                    e.uncounted || e.style == Some(geometry_engine::drawing::DimStyle::Chain)
                })
        })
        .map(|(id, _)| *id)
        .collect();
    if !needs.is_empty() {
        let (model, _, _) = frames.replay(&geometry);
        for id in needs {
            if let Some(d) = out.drawings.get_mut(&id) {
                for m in geometry_engine::drawing::materialize_added_dimensions(&model, d, None) {
                    if let Some(r) = m.refused {
                        out.issues.push(if m.reshape {
                            format!(
                                "drawing {id}: the restyle or count authored on {} is not \
                                 applied: {}",
                                m.id, r.message
                            )
                        } else {
                            format!(
                                "drawing {id}: the added dimension {} is not drawn: {}",
                                m.id, r.message
                            )
                        });
                    }
                }
            }
        }
    }
    out
}
