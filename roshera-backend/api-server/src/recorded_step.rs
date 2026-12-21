//! The timeline step a modelling request recorded, put on its reply.
//!
//! # Why (Blackboard round R, 2026-12-22)
//!
//! The Blackboard writes one row per operation (`roshera-mcp/src/step_rows.ts`),
//! and a row can show the part at its step, or open the step's feature, only
//! when it knows which step of the history the operation made. Finishing a
//! sketch and the trialled timeline edits already answer their step
//! (`csketch::finish_csketch`, `handlers::timeline::append_trialled`); the
//! modelling routes (box, cylinder, boolean, fillet, ...) did not, so those
//! rows could not find themselves in the timeline.
//!
//! # How: the mechanism the sketch finish already uses
//!
//! A kernel operation records through the recorder attached to its model,
//! inside geometry-engine, with a non-blocking `try_send` -- the sequence
//! number does not exist yet when the operation returns. So, as
//! `finish_csketch` does: settle the recorder (a FIFO barrier: every event
//! recorded before it is on the timeline afterwards), then read the sequence
//! the timeline assigned.
//!
//! Which event is "this request's" is decided by the request's ACTION, not by
//! "the newest event": `agent_origin_layer` scopes one fresh action id per
//! request and the recorder stamps it on every event the request records
//! (`facets["roshera.action"]`, the same facet undo groups by). Another
//! request's event recorded in between can never be mistaken for this one.
//! A request records several events for one operation (a box is built, then
//! placed); the LAST of them is the step whose model is the finished result,
//! so the highest sequence of the action is answered.
//!
//! The number is only ever one the timeline assigned. No action in scope, a
//! recorder that cannot settle, or no event of this action on the branch
//! (recording failed, or staged and not yet committed): the field is left
//! out, never guessed.

use crate::AppState;
use geometry_engine::operations::recorder::ActionFacet;

/// The reply field that carries the step. The same name as the sketch finish
/// and the timeline edits answer, and the one the MCP step rows read.
pub(crate) const STEP_FIELD: &str = "sequence";

/// The action stamped on `event`, if any (`Timeline::action_of_key`'s parse).
pub(crate) fn action_of(event: &timeline_engine::TimelineEvent) -> Option<uuid::Uuid> {
    let timeline_engine::Operation::Generic { parameters, .. } = &event.operation else {
        return None;
    };
    let raw = parameters.get("facets")?.get(ActionFacet::NAME)?;
    serde_json::from_value::<ActionFacet>(raw.clone())
        .ok()
        .map(|facet| facet.id)
}

/// The highest sequence the timeline gave an event of THIS request's action
/// on the recorder's branch, or `None` (see the module doc). Call it after the
/// operation, with no model lock held: it awaits the recorder's drain.
pub(crate) async fn recorded_step(state: &AppState) -> Option<u64> {
    let action = timeline_engine::recorder_bridge::ACTION_OVERRIDE
        .try_with(|a| *a)
        .ok()?;
    state.timeline_recorder.settle().await.ok()?;
    let branch = state.timeline_recorder.branch_id();
    let timeline = state.timeline.read().await;
    let mut keys: Vec<(u64, timeline_engine::EventId)> = {
        let map = timeline.get_branch_events_map(&branch)?;
        map.iter().map(|e| (*e.key(), *e.value())).collect()
    };
    // Newest first: this request's events are the last ones on the branch
    // unless another request recorded after them, so the scan is short, and
    // the first match is the action's highest sequence.
    keys.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    keys.into_iter().find_map(|(_, id)| {
        let event = timeline.get_event_internal(&id)?;
        (action_of(&event) == Some(action)).then_some(event.sequence_number)
    })
}

/// Put [`recorded_step`] on a reply object as [`STEP_FIELD`]; a reply with
/// no step found is left exactly as it was.
pub(crate) async fn attach_recorded_step(state: &AppState, body: &mut serde_json::Value) {
    if let Some(sequence) = recorded_step(state).await {
        if let serde_json::Value::Object(map) = body {
            map.insert(STEP_FIELD.to_string(), serde_json::json!(sequence));
        }
    }
}
