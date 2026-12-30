//! Timeline API handlers

use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::Json,
};
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use serde::{Deserialize, Serialize};
use session_manager::{BroadcastMessage, PrincipalKind};
use shared_types::{CADObject, ObjectId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
// NOTE: `timeline_engine` also re-exports `lineage::EventSummary`, which
// would collide with THIS module's own `EventSummary` (the history wire
// row). It is deliberately not imported here; the lineage projection is
// reached through `LineageGraph` / `LineageError` only.
use timeline_engine::{
    certify_rebuild, mould_operation, name_binding_operation, params_have_numeric,
    suppress_operation, Author, BranchId, BranchPurpose, EntityId, EventId, EventMetadata,
    LineageGraph, NameBindings, Operation, OperationInputs, RebuildCertificate, ReplayOutcome,
    SessionId, Timeline, TimelineError, TimelineEvent,
};
use tracing::{error, info};
use uuid::Uuid;

use crate::auth_middleware::AuthInfo;
use crate::blackboard::{BlackboardLine, BlackboardScope};
use crate::durability::DurabilityStatus;
use crate::error_catalog::{ApiError, ErrorCode};
use geometry_engine::readable::MassPropertiesReport;
use timeline_engine::event_certificate::EventCertificate;

/// Request to record an operation
///
/// AUTHORSHIP-A1: this DTO used to carry an `author: AuthorDto` field
/// that the client filled in directly — any authenticated caller could
/// claim to be any user or any AI agent, and that claim would be
/// written verbatim into the append-only event log. The field is
/// removed rather than accepted-and-ignored: authorship is now always
/// derived from the request's authenticated `AuthInfo` (see
/// [`author_from_auth_info`]), so a caller who used to send `author`
/// gets a clear rejection (unknown field) instead of a silently
/// discarded one.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordOperationRequest {
    pub session_id: String,
    pub operation: OperationDto,
    pub branch_id: Option<String>,
}

/// Operation DTO for API
#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OperationDto {
    CreatePrimitive {
        primitive_type: String,
        parameters: serde_json::Value,
    },
    Transform {
        entity_id: String,
        transformation: [[f64; 4]; 4],
    },
    Boolean {
        operation: String,
        operand_a: String,
        operand_b: String,
    },
    Delete {
        entity_id: String,
    },
}

/// Response for operation recording
#[derive(Serialize, Deserialize)]
pub struct RecordOperationResponse {
    pub event_id: String,
    pub sequence_number: u64,
    pub entities_created: Vec<String>,
    pub entities_modified: Vec<String>,
}

/// Create branch request
///
/// AUTHORSHIP-A1: `author` used to be client-supplied (`AuthorDto`);
/// removed for the same reason as [`RecordOperationRequest`] — a
/// caller cannot declare its own authorship in an audit trail.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBranchRequest {
    pub name: String,
    pub parent_branch: Option<String>,
    pub purpose: BranchPurposeDto,
}

/// Branch purpose DTO
#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum BranchPurposeDto {
    Feature { description: String },
    Experiment { hypothesis: String },
    AIOptimization { objective: String },
    UserExploration { description: String },
}

/// Branch info response
#[derive(Serialize, Deserialize)]
pub struct BranchInfo {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub event_count: usize,
    pub state: String,
}

/// Timeline status response
#[derive(Serialize, Deserialize)]
pub struct TimelineStatus {
    pub current_branch: String,
    pub total_events: usize,
    pub branches: Vec<BranchInfo>,
}

/// Request to replay timeline events
#[derive(Serialize, Deserialize)]
pub struct ReplayEventsRequest {
    pub session_id: String,
    pub from_event: Option<String>,
    pub to_event: Option<String>,
}

/// Response for replay operation
#[derive(Serialize, Deserialize)]
pub struct ReplayEventsResponse {
    pub success: bool,
    pub events_replayed: Vec<String>,
    pub message: String,
}

/// Ensure the session has a timeline position pointing at the head of
/// the main branch.
///
/// The `TimelineRecorder` (attached at startup) appends every kernel
/// operation under `Author::System` via `Timeline::add_operation`, which
/// does **not** touch `session_positions` — there is no per-session
/// pointer in the kernel call path. As a result a freshly-connected
/// session never has a position registered, and the very first
/// `Timeline::undo` / `Timeline::redo` call would fail with
/// `SessionNotFound`. This helper plants a position at the current head
/// of `main` so that first undo/redo lands on the latest recorded event.
///
/// `event_index` is a *count of applied events* (see `Timeline::undo`'s
/// docstring), so head = `events.len()`.
/// The stable, well-known timeline **session UUID** that backs the live/active
/// state of a given branch (#29 — join the live ActiveModel path to an
/// addressable timeline session).
///
/// The kernel's live recording path (`TimelineRecorder`, attached at startup)
/// appends every op under `Author::System` straight onto a *branch* — it never
/// opens a per-session pointer. So a part built purely through the live geometry
/// tools (`create_box` → `create_cylinder` → `boolean` → …) has a full recorded
/// event log on branch `main`, yet no `session_positions` entry the mould /
/// undo / redo / replay endpoints can address by — the "sessions is empty while
/// parts exist" gap the #64 slice-0 report flagged as a bounded follow-up.
///
/// This derives a DETERMINISTIC session id from the branch id (UUIDv5, URL
/// namespace) so the live session is:
///   * **stable** — the same branch always maps to the same session id, so the
///     mould/certificate/dependency-graph endpoints all address the SAME live
///     session consistently (they already address branch `main`);
///   * **enumerable** — `GET /api/timeline/sessions` lists it (see
///     [`list_timeline_sessions`]) so an agent can discover the handle;
///   * **collision-free** — a v5 hash never aliases a real UI session's v4 id.
///
/// Reference: event-sourcing read-model / "one addressable projection per
/// stream" (Fowler, *Event Sourcing*; Young, *CQRS Documents*). The branch is
/// the stream; this session id is its live read-model handle.
pub fn live_session_id(branch: &BranchId) -> Uuid {
    Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("roshera-live-session:{}", branch.0).as_bytes(),
    )
}

/// Resolve the `session_id` a mould reconciles its live model through, from an
/// optional request field (#29).
///
/// Returns `(session_uuid, is_live)`:
///   * `None`, `"main"`, `"active"`, or `"live"` → the branch's stable
///     [`live_session_id`], with `is_live = true`. This is the natural agent
///     addressing: the mould targets the live branch the same way
///     `dependency-graph/{branch}` and `rebuild-certificate/{branch}` do, with
///     no session UUID to discover.
///   * an explicit UUID string → that session, `is_live = false` (a real UI
///     session carrying its own undo/redo position — back-compat with the
///     existing surface, incl. the MCP tool's per-call random id).
///
/// `is_live` tells the caller to FORCE the session position to the branch head
/// before reconciling (a live session always reflects head — it has no undo
/// cursor), whereas an explicit UI session's existing position is respected.
fn resolve_reconcile_session(
    session_field: Option<&str>,
    branch: &BranchId,
) -> Result<(Uuid, bool), StatusCode> {
    match session_field.map(str::trim) {
        None | Some("") => Ok((live_session_id(branch), true)),
        Some(s)
            if s.eq_ignore_ascii_case("main")
                || s.eq_ignore_ascii_case("active")
                || s.eq_ignore_ascii_case("live") =>
        {
            Ok((live_session_id(branch), true))
        }
        Some(s) => Uuid::parse_str(s)
            .map(|u| (u, false))
            .map_err(|_| StatusCode::BAD_REQUEST),
    }
}

/// Force a session's timeline position to the current head of `branch` — always
/// updating, unlike [`ensure_session_position_at_head`] which no-ops when a
/// position already exists.
///
/// The live session ([`live_session_id`]) must always reflect the branch head:
/// it has no undo cursor, and across repeated moulds (or interleaved live ops)
/// a once-planted position would go stale, so an ensure-if-absent plant would
/// silently reconcile against a truncated prefix. Forcing to head keeps the
/// live model == full branch replay by construction.
async fn force_session_position_at_head(
    state: &AppState,
    session_uuid: Uuid,
    branch: &BranchId,
) -> Result<(), String> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let head_count = timeline
        .get_branch_events(branch, None, None)
        .map(|events| events.len() as u64)
        .unwrap_or(0);
    timeline
        .update_session_position(
            SessionId::new(session_uuid.to_string()),
            *branch,
            head_count,
        )
        .map_err(|e| format!("force session position: {}", e))
}

async fn ensure_session_position_at_head(
    state: &AppState,
    session_uuid: Uuid,
) -> Result<(), String> {
    // Drain in-flight recorder ops before reading branch length.
    // Without this barrier, kernel ops enqueued microseconds earlier
    // may not yet have been applied, so `head_count` undershoots and
    // the planted position lands behind the actual head — the very
    // next undo would then no-op or replay against a stale prefix.
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    if timeline.get_session_position(session_uuid).is_some() {
        return Ok(());
    }
    // A new session starts at the head of the branch the live model holds
    // and records onto — never a hardcoded `main`: after a branch switch,
    // an undo planted on main would replay main into the live model while
    // recording stayed on the switched-to branch. The head is the branch's
    // APPLIED head (`Timeline::applied_count`): the count of events the
    // document holds applied — the whole branch unless an undo left a redo
    // tail, in which case the session starts where the document is, not past
    // operations the user undid. Errors here are non-fatal — an empty branch
    // is a valid state and means `event_index = 0`, which short-circuits undo
    // cleanly via `NoMoreUndo`.
    let branch = state.timeline_recorder.branch_id();
    let head_count = timeline.applied_count(&branch).unwrap_or(0);
    timeline
        .update_session_position(SessionId::new(session_uuid.to_string()), branch, head_count)
        .map_err(|e| format!("update session position: {}", e))
}

/// Before an undo/redo: put `session_uuid` at the document's applied head on
/// the recording branch. The document has ONE live model, so what undo and
/// redo move is the document's applied head, not a private cursor: a session
/// whose pointer fell behind (operations recorded since it last moved, or an
/// undo made through another session) would otherwise undo the wrong
/// operation. A session with no position is planted there; a session
/// positioned on ANOTHER branch is left alone, so
/// [`session_on_recording_branch`] can refuse it, typed.
///
/// Returns the ledger's mark (`Timeline::ledger_mark`) read under the same
/// guard, after the recorder drained: the undo/redo decides from the ledger
/// as it is HERE, so its swap is refused (`history_moved`) if anything lands
/// between this point and the swap — including the window before the
/// rebuild reads the history.
async fn sync_session_to_applied_head(
    state: &AppState,
    session_uuid: Uuid,
) -> Result<(u64, usize), String> {
    let _ = state.timeline_recorder.settle().await;
    let recording = state.timeline_recorder.branch_id();
    let timeline = state.timeline.read().await;
    let mark = timeline.ledger_mark();
    if let Some(position) = timeline.get_session_position(session_uuid) {
        if position.branch_id != recording {
            return Ok(mark);
        }
    }
    let applied = timeline
        .applied_count(&recording)
        .map_err(|e| format!("read the applied head: {e}"))?;
    timeline
        .update_session_position(SessionId::new(session_uuid.to_string()), recording, applied)
        .map_err(|e| format!("update session position: {e}"))?;
    Ok(mark)
}

/// Under ONE timeline guard: prove the ledger is still at `mark`, then set
/// `branch`'s applied head to `count` and read what to write down (the head
/// by sequence and the end of its redo tail). Returns `Ok(None)` when the
/// ledger moved (nothing set), `Ok(Some((durable, set_at)))` otherwise —
/// `set_at` being the ledger mark right after the set.
///
/// One guard, no second acquisition in between: moulds and
/// `/timeline/record` append under the timeline WRITE lock without the model
/// lock, so a check and a set under two separate guards leave a window a
/// queued writer is served in (tokio's `RwLock` is fair) — its operation
/// would be appended past the check and then filed INTO the redo tail as if
/// undone. With one guard such an append lands before the check (the
/// undo/redo is refused, `history_moved`) or after the set (a new operation
/// after the undo: it discards the redo tail, the editor model).
///
/// Called by [`replay_undo_redo`] ONLY under the model write guard,
/// immediately before the durable write and the swap: no kernel operation
/// runs while that guard is held, so no recorded append can act on the head
/// before the rebuild is committed.
async fn check_and_set_applied_head(
    state: &AppState,
    branch: BranchId,
    count: u64,
    mark: (u64, usize),
) -> Result<Option<(Option<crate::durability::DurableHead>, (u64, usize))>, UndoRedoError> {
    let timeline = state.timeline.read().await;
    if timeline.ledger_mark() != mark {
        return Ok(None);
    }
    timeline
        .set_applied_head(branch, count)
        .map_err(UndoRedoError::Timeline)?;
    let durable = match timeline.applied_head(&branch) {
        None => None,
        Some(head) => Some(crate::durability::DurableHead {
            last_applied: timeline
                .applied_head_sequence(&branch, head)
                .map_err(UndoRedoError::Timeline)?,
            tail_end: timeline
                .get_branch_head(&branch)
                .map_err(UndoRedoError::Timeline)?,
        }),
    };
    Ok(Some((durable, timeline.ledger_mark())))
}

/// Why [`replay_undo_redo`] did not make the undo/redo live.
enum UndoReplayError {
    /// The rebuild was refused (or could not be read); nothing moved.
    Refused(ReplayRefusal),
    /// The new applied head could not be written durably; nothing moved (the
    /// in-memory head was put back to its prior state).
    Head(UndoRedoError),
}

/// Rebuild the live model for the position an undo/redo just moved
/// `session_uuid` to, and make that position the document's applied head —
/// both, or neither.
///
/// `mark` is the ledger's mark at the moment the undo/redo decided
/// ([`sync_session_to_applied_head`]). Under the model write guard, after the
/// recorder drained, the ledger must still be at `mark`: an operation that
/// landed anywhere since the decision — before the rebuild read the history
/// or while it ran — is in the live model and the ledger but not in the
/// rebuild, so the swap is refused (`history_moved`). Only then is the head
/// written, in memory and durably, and the rebuild swapped in. A store
/// failure puts the head back to `prior_head` (a state, by sequence) and
/// swaps nothing. Because the head becomes visible only here, a concurrent
/// append during the rebuild never sees it and discards nothing: a refusal
/// really leaves the history intact.
async fn replay_undo_redo(
    state: &AppState,
    session_uuid: Uuid,
    mark: (u64, usize),
    prior_head: Option<Option<u64>>,
    op_label: &'static str,
) -> Result<ReplayOutcome, UndoReplayError> {
    let started = std::time::Instant::now();
    let _ = state.timeline_recorder.settle().await;
    let (branch_id, limit) = {
        let timeline = state.timeline.read().await;
        let position = timeline.get_session_position(session_uuid).ok_or_else(|| {
            UndoReplayError::Refused(ReplayRefusal::Unavailable(
                "session has no timeline position".to_string(),
            ))
        })?;
        (position.branch_id, position.event_index)
    };
    let prepared = prepare_branch_replay(state, branch_id, limit as usize, &HashSet::new())
        .await
        .map_err(UndoReplayError::Refused)?;
    // An undo/redo never commits a rebuild that skipped work: refused
    // before the head moves, so the live model and the head stay as they
    // were.
    if let Some((sequence, reason)) = prepared.geometry_skips.first() {
        return Err(UndoReplayError::Refused(ReplayRefusal::EventsSkipped {
            branch: branch_id,
            skipped: prepared.geometry_skips.len(),
            first: Some((*sequence, reason.clone())),
        }));
    }
    let prepared_at = started.elapsed();
    #[cfg(test)]
    replay_race_hook::pause(session_uuid).await;
    let mut model_guard = state.model.write().await;
    let part_guards = lock_parts(&prepared).await;
    let _ = state.timeline_recorder.settle().await;
    let Some((durable, set_at)) = check_and_set_applied_head(state, branch_id, limit, mark)
        .await
        .map_err(UndoReplayError::Head)?
    else {
        let now = state.timeline.read().await.ledger_mark();
        return Err(UndoReplayError::Refused(ReplayRefusal::HistoryMoved {
            branch: branch_id,
            read_at: mark.0,
            now: now.0,
        }));
    };
    #[cfg(test)]
    replay_race_hook::pause_checked(session_uuid).await;
    // The durable write awaits I/O, so it runs outside the timeline guard;
    // the in-memory head set above is what every concurrent appender sees
    // meanwhile.
    if let Err(e) = crate::durability::persist_applied_head(state, branch_id, durable).await {
        let err = UndoRedoError::Persist {
            op: op_label,
            reason: e.reason(),
        };
        let restored = {
            let timeline = state.timeline.read().await;
            if timeline.ledger_mark() == set_at {
                timeline
                    .restore_applied_head_state(branch_id, prior_head)
                    .map_err(|e| e.to_string())
            } else {
                // A mould or `/timeline/record` append landed after the set
                // and already acted on the head (it discarded the redo tail):
                // the ledger changed, so this is not "rolled back".
                Err(concat!(
                    "an operation recorded meanwhile already discarded the redo tail, so ",
                    "the ledger changed"
                )
                .to_string())
            }
        };
        return Err(UndoReplayError::Head(match restored {
            Ok(()) => err,
            Err(e) => UndoRedoError::Internal(format!(
                concat!(
                    "the {} could not be recorded ({}) and the applied head could not be ",
                    "put back: {}"
                ),
                op_label, err, e
            )),
        }));
    }
    let persisted_at = started.elapsed();
    let outcome = commit_prepared_replay(state, &mut model_guard, part_guards, prepared).await;
    drop(model_guard);
    let committed_at = started.elapsed();
    // The live model was replaced: show it in every open viewport, and
    // rebuild the sheets from the history at the new position (an undone
    // "remove view" brings the view back).
    crate::broadcast_scene_sync(state).await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .unwrap_or_default();
        all.sort_by_key(|e| e.sequence_number);
        all.truncate(limit as usize);
        all
    };
    let scene_at = started.elapsed();
    crate::drawing_mgr::rebuild_sheets_from_history(state, events).await;
    // Where an undo/redo spends its time (engineers wait on it).
    tracing::info!(
        target: "timeline.undo_redo",
        op = op_label,
        events = limit,
        prepare_ms = prepared_at.as_millis() as u64,
        persist_ms = (persisted_at - prepared_at).as_millis() as u64,
        commit_ms = (committed_at - persisted_at).as_millis() as u64,
        scene_ms = (scene_at - committed_at).as_millis() as u64,
        sheets_ms = (started.elapsed() - scene_at).as_millis() as u64,
        total_ms = started.elapsed().as_millis() as u64,
        "undo/redo timings"
    );
    Ok(outcome)
}

/// After a refused undo/redo: put `session_uuid` back at the document's
/// applied head (which the refusal never moved).
async fn resync_session(
    state: &AppState,
    session_uuid: Uuid,
    branch: BranchId,
) -> Result<(), String> {
    let timeline = state.timeline.read().await;
    let applied = timeline
        .applied_count(&branch)
        .map_err(|e| format!("read the applied head: {e}"))?;
    timeline
        .update_session_position(SessionId::new(session_uuid.to_string()), branch, applied)
        .map_err(|e| format!("update session position: {e}"))
}

/// Reconcile the live `BRepModel` with the session's current timeline
/// position by replacing it with a fresh model and replaying every event
/// on the session's branch up to (but not including) the position pointer.
///
/// This is the bridge between the timeline's logical position changes
/// (`undo`, `redo`, `replay`) and the kernel's actual geometry state.
/// `Timeline::undo`/`Timeline::redo` only advance the session position
/// pointer — they do not touch the kernel. Without this reconciliation
/// step the model and the timeline drift out of sync.
///
/// After replay, every connected viewer is brought up-to-date by
/// emitting `ObjectDeleted` frames for every previously-known UUID and
/// `ObjectCreated` frames for every solid in the rebuilt model. The
/// frontend's WS pump only listens to the `geometry_broadcaster`
/// channel (see `protocol/message_handlers.rs`), so the per-session
/// `BroadcastMessage::TimelineUpdate` envelope is informational only —
/// these geometry frames are what actually rerenders the scene.
///
/// # Lock ordering
///
/// Callers MUST drop any `state.timeline` write guard before invoking
/// this helper. The function acquires the timeline read lock to fetch
/// the session position and branch events, then acquires the model
/// write lock to swap in a fresh `BRepModel`. The `TimelineRecorder`
/// worker takes a timeline read lock when draining records, so holding
/// the timeline write lock across this call would deadlock.
///
/// # Recorder lifecycle
///
/// A fresh `TimelineRecorder` is attached to the rebuilt model so that
/// any future kernel ops continue to flow into the timeline.
/// `rebuild_model_from_events` itself temporarily detaches the recorder
/// for the duration of the replay (preventing replayed events from
/// being re-recorded into the timeline) and reattaches it before
/// returning.
/// Fetch the `EventId` of the most-recently-recorded event on the
/// recorder's active branch. Used by consuming handlers (boolean,
/// delete, face-extrude replace) to associate their just-recorded
/// timeline event with the `(kernel_id → uuid)` bindings they
/// consumed, so a later `replay_session_to_model` rolling back across
/// this event can resurrect those UUIDs.
///
/// Flushes the recorder before reading so the event we just enqueued
/// (immediately before this call) is guaranteed to have landed in the
/// timeline. Without the flush the MPSC backlog could leave the just-
/// emitted op invisible to `get_branch_events`, and we'd tombstone
/// against an earlier event — wrong association, lost resurrection.
///
/// Returns `None` if the recorder's active branch has no events yet
/// (which can only happen if the caller is racing the very first
/// kernel op on a fresh branch, and means the consuming op itself
/// hasn't materialised; the caller should treat that as a no-op).
pub async fn latest_event_id_on_active_branch(state: &AppState) -> Option<Uuid> {
    // `settle`, not `flush`: this helper answers "which event did the op
    // just recorded become", it does not surface lost ops — taking them
    // here would make them vanish. They stay pending for the response
    // drain / the next reporting flush.
    if state.timeline_recorder.settle().await.is_err() {
        return None;
    }
    let branch_id = state.timeline_recorder.branch_id();
    let timeline = state.timeline.read().await;
    let events = timeline.get_branch_events(&branch_id, None, None).ok()?;
    events
        .into_iter()
        .max_by_key(|e| e.sequence_number)
        .map(|e| e.id.0)
}

/// Why a replay of a branch history into the live model was not performed.
/// In every case the live model, the uuid registry and the recorder target
/// are left exactly as they were.
#[derive(Debug)]
pub enum ReplayRefusal {
    /// An event of the history cannot be reproduced by replaying that
    /// history alone (`timeline_engine::subset_replay_boundary`).
    Boundary {
        branch: BranchId,
        boundary: timeline_engine::ReplayBoundary,
    },
    /// The ledger moved while the history was being rebuilt off to the side:
    /// an operation recorded meanwhile ran against the live model, and
    /// swapping the rebuild in would drop it from the model while its event
    /// stays in the ledger. Nothing is swapped. Retrying reads the history
    /// as it now is.
    HistoryMoved {
        branch: BranchId,
        read_at: u64,
        now: u64,
    },
    /// The rebuild skipped events: the history replays to a model that is
    /// missing work the history records (NIST CTC 01: an undo came back with
    /// 18 events applied and 12 skipped, and the four fillets were gone).
    /// Committing that model would drop work silently, so nothing is swapped.
    /// Counts GEOMETRY events only (failed, or a lost reference); `first` is
    /// the first one's `(sequence, reason)`.
    EventsSkipped {
        branch: BranchId,
        skipped: usize,
        first: Option<(u64, String)>,
    },
    /// The history could not be read (no session position, unknown branch).
    Unavailable(String),
    /// A pinned part's bodies cannot be rebuilt from this history
    /// ([`part_history_gap`]).
    PartHistory {
        branch: BranchId,
        part: Uuid,
        reason: String,
    },
}

impl std::fmt::Display for ReplayRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReplayRefusal::Boundary { boundary, .. } => write!(f, "{}", boundary.reason),
            ReplayRefusal::HistoryMoved { .. }
            | ReplayRefusal::EventsSkipped { .. }
            | ReplayRefusal::PartHistory { .. }
            | ReplayRefusal::Unavailable(_) => match self.typed_parts() {
                Some((_, _, _, reason)) => write!(f, "{reason}"),
                None => match self {
                    ReplayRefusal::Unavailable(e) => write!(f, "{e}"),
                    _ => Ok(()),
                },
            },
        }
    }
}

impl ReplayRefusal {
    /// `(branch, sequence, kind, reason)` of a refusal that carries a typed
    /// `branch_replay_refused` answer; `None` for [`Self::Unavailable`].
    pub fn typed_parts(&self) -> Option<(BranchId, Option<u64>, String, String)> {
        match self {
            ReplayRefusal::Boundary { branch, boundary } => Some((
                *branch,
                Some(boundary.sequence),
                boundary.kind.clone(),
                boundary.reason.clone(),
            )),
            ReplayRefusal::HistoryMoved {
                branch,
                read_at,
                now,
            } => Some((
                *branch,
                None,
                "history_moved".to_string(),
                format!(
                    concat!(
                        "the ledger moved from sequence {} to {} while the history was ",
                        "being rebuilt, so the rebuild no longer describes it and was ",
                        "not swapped in; retrying reads the history as it now is"
                    ),
                    read_at, now
                ),
            )),
            ReplayRefusal::EventsSkipped {
                branch,
                skipped,
                first,
            } => Some((
                *branch,
                first.as_ref().map(|(seq, _)| *seq),
                "events_skipped".to_string(),
                format!(
                    concat!(
                        "the rebuild skipped {} geometry event(s) the history records{}, ",
                        "so it is not the model the history describes and was not swapped ",
                        "in; the live model and the history are unchanged"
                    ),
                    skipped,
                    first
                        .as_ref()
                        .map(|(seq, why)| format!(" (first: step {seq}: {why})"))
                        .unwrap_or_default()
                ),
            )),
            ReplayRefusal::PartHistory { branch, reason, .. } => Some((
                *branch,
                None,
                "part_history_incomplete".to_string(),
                reason.clone(),
            )),
            ReplayRefusal::Unavailable(_) => None,
        }
    }

    /// The typed answer: `branch_replay_refused` for a refusal with
    /// [`Self::typed_parts`], `internal_error` otherwise.
    pub fn to_api_error(&self, recording_branch: BranchId) -> ApiError {
        match self.typed_parts() {
            Some((branch, sequence, kind, reason)) => {
                branch_replay_refused(branch, sequence, &kind, &reason, recording_branch)
            }
            None => ApiError::new(
                ErrorCode::Internal,
                format!("the live model could not be rebuilt: {self}"),
            ),
        }
    }
}

/// The typed refusal of a replay that would not rebuild the model the
/// history describes. `reason` names the event and the reference; the live
/// model and recording stay where they were.
pub fn branch_replay_refused(
    branch: BranchId,
    sequence: Option<u64>,
    kind: &str,
    reason: &str,
    recording_branch: BranchId,
) -> ApiError {
    ApiError::new(
        ErrorCode::BranchReplayRefused,
        format!(
            concat!(
                "branch {} cannot be rebuilt into the live model: {}; the live model ",
                "and recording stay on {}"
            ),
            branch, reason, recording_branch
        ),
    )
    .with_hint(concat!(
        "The history is intact; only its replay is refused. Read it with ",
        "GET /api/timeline/history/{branch}, or keep working on the branch the ",
        "live model is on."
    ))
    .with_details(serde_json::json!({
        "branch_id": branch.to_string(),
        "sequence": sequence,
        "kind": kind,
        "reason": reason,
        "recording_branch": recording_branch.to_string(),
    }))
}

/// A model rebuilt from a branch history, not yet live.
struct PreparedReplay {
    /// The branch whose history was replayed.
    branch: BranchId,
    /// The rebuilt candidate (the shared recorder attached).
    model: BRepModel,
    /// The replay's outcome.
    outcome: ReplayOutcome,
    /// `(sequence, reason)` of every GEOMETRY event the rebuild skipped
    /// (failed, or lost a reference) — work the history records and the
    /// rebuilt model lacks. Non-geometry stale records are not listed.
    geometry_skips: Vec<(u64, String)>,
    /// The history's events past the replayed prefix (an undo cursor).
    skipped: Vec<TimelineEvent>,
    /// The timeline's next sequence number when the history was read. The
    /// swap is refused if it has moved by then.
    read_at: u64,
    /// The pinned parts whose steps the move takes back or brings back, each
    /// rebuilt from its own steps.
    parts: Vec<PreparedPart>,
}

/// A pinned part's model rebuilt from the steps made in it, not yet live.
struct PreparedPart {
    part: Uuid,
    handle: crate::bounded_exec::ModelHandle,
    model: BRepModel,
}

/// The pinned parts, still registered, that made a step in `events`.
fn parts_in(state: &AppState, events: &[TimelineEvent]) -> HashSet<Uuid> {
    events
        .iter()
        .filter_map(crate::part_mgr::part_of_event)
        .filter(|part| state.parts.get(part).is_some())
        .collect()
}

/// Why `part`'s model cannot be rebuilt from its steps in `events`, if it
/// cannot: a part outlives a document switch, so its first steps may be in
/// another document's history, and a rebuild from the rest would drop the
/// bodies they made.
fn part_history_gap(part: Uuid, events: &[TimelineEvent]) -> Option<String> {
    let first = events
        .iter()
        .filter(|e| crate::part_mgr::part_of_event(e) == Some(part))
        .find_map(timeline_engine::replay::recorded_allocation)?;
    (first.start != geometry_engine::primitives::allocation::AllocationCursor::default()).then(
        || {
            format!(
                "part {part} was begun before this history, so its bodies cannot all be \
                 rebuilt from it"
            )
        },
    )
}

/// Rebuild one pinned part from its own steps among `events`.
fn prepare_part(
    state: &AppState,
    branch: BranchId,
    part: Uuid,
    events: &[TimelineEvent],
) -> Result<Option<PreparedPart>, ReplayRefusal> {
    let Some(handle) = state.parts.get(&part) else {
        return Ok(None);
    };
    // The part's steps, and the edits (`param.*`) that name a step by its
    // sequence: one that names another model's step finds nothing here.
    let mine: Vec<TimelineEvent> = events
        .iter()
        .filter(|e| {
            crate::part_mgr::part_of_event(e) == Some(part)
                || matches!(&e.operation, Operation::Generic { command_type, .. }
                    if timeline_engine::mould::is_param_meta(command_type))
        })
        .cloned()
        .collect();
    if let Some(boundary) =
        timeline_engine::replay::subset_replay_boundary(&mine, None, |_, _| None)
    {
        return Err(ReplayRefusal::Boundary { branch, boundary });
    }
    let (mut model, _outcome, _frames, verdicts) =
        state.frames.replay_reporting_in(Some(part), &mine);
    let skips = geometry_skips(verdicts);
    if let Some(first) = skips.first() {
        return Err(ReplayRefusal::EventsSkipped {
            branch,
            skipped: skips.len(),
            first: Some(first.clone()),
        });
    }
    let rebuilt: Vec<_> = model.solids.iter().map(|(id, _)| id).collect();
    let _ = model.certify_solids(&rebuilt);
    let recorder: Arc<dyn OperationRecorder> = state.timeline_recorder.clone();
    model.attach_recorder(Some(recorder));
    Ok(Some(PreparedPart {
        part,
        handle,
        model,
    }))
}

/// `(sequence, reason)` of every geometry step a replay did not do: one that
/// failed or lost a reference. A `Stale` verdict is a non-geometry document
/// event with no B-Rep replay arm (a drawing record): the geometry is
/// unaffected, so it is not dropped work.
fn geometry_skips(
    verdicts: Vec<(u64, timeline_engine::frames::StepVerdict)>,
) -> Vec<(u64, String)> {
    use timeline_engine::frames::StepVerdict;
    verdicts
        .into_iter()
        .filter_map(|(seq, v)| match v {
            StepVerdict::Failed(why) => Some((seq, why)),
            StepVerdict::Dangling(entity) => {
                Some((seq, format!("a reference no longer resolves: {entity}")))
            }
            StepVerdict::Ok | StepVerdict::Stale(_) => None,
        })
        .collect()
}

/// Rebuild the first `limit` events of `branch`'s history into a FRESH
/// model, off the live one — after refusing, typed, a history whose replay
/// would bind a reference that history never produced
/// (`Timeline::replay_boundary`: Task 68's boot guards, at runtime). Mutates
/// nothing: the live model, registry and recorder are untouched whatever it
/// returns.
///
/// One history holds the steps of the document's model AND of every pinned
/// part (`X-Roshera-Part-Id`). Each model is rebuilt from its own: a part's
/// steps are never replayed into the document's model while the part is
/// registered, and a part is rebuilt when the move crosses one of its steps
/// -- between the applied head and `limit` -- or the caller names it in
/// `touched` (it removed or edited one). Before this (CADGenBench run 101)
/// an undo rebuilt the document's model only, answered `model_reconciled:
/// true`, and left every body in the part.
async fn prepare_branch_replay(
    state: &AppState,
    branch: BranchId,
    limit: usize,
    touched: &HashSet<Uuid>,
) -> Result<PreparedReplay, ReplayRefusal> {
    let (all, limit, head, read_at) = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch, None, None)
            .map_err(|e| {
                ReplayRefusal::Unavailable(format!("failed to fetch branch events: {e}"))
            })?;
        // `event_index` is a count of applied events; replay order is the
        // sequence order (`get_branch_events` sorts, kept explicit here).
        all.sort_by_key(|e| e.sequence_number);
        let limit = limit.min(all.len());
        let head = timeline
            .applied_count(&branch)
            .map(|n| (n as usize).min(all.len()))
            .map_err(|e| {
                ReplayRefusal::Unavailable(format!("failed to read the applied head: {e}"))
            })?;
        (all, limit, head, timeline.next_sequence_number())
    };
    let mut touched: HashSet<Uuid> = touched.clone();
    touched.extend(parts_in(state, &all[head.min(limit)..head.max(limit)]));
    let mut parts = Vec::with_capacity(touched.len());
    for part in touched {
        // Asked of the whole history: the prefix may hold none of its steps.
        if let Some(reason) = part_history_gap(part, &all) {
            return Err(ReplayRefusal::PartHistory {
                branch,
                part,
                reason,
            });
        }
        parts.extend(prepare_part(state, branch, part, &all[..limit])?);
    }
    // Locked in one order, whoever asks.
    parts.sort_by_key(|p| p.part);

    let of_the_document = |e: &TimelineEvent| {
        crate::part_mgr::part_of_event(e).is_none_or(|part| !state.parts.has_its_own_model(&part))
    };
    let mut events = all;
    let skipped: Vec<TimelineEvent> = events
        .split_off(limit)
        .into_iter()
        .filter(of_the_document)
        .collect();
    events.retain(of_the_document);
    {
        let timeline = state.timeline.read().await;
        let boundary = timeline.replay_boundary(&branch, &events).map_err(|e| {
            ReplayRefusal::Unavailable(format!("failed to read branch history: {e}"))
        })?;
        if let Some(boundary) = boundary {
            return Err(ReplayRefusal::Boundary { branch, boundary });
        }
    }

    // The SHARED recorder (the Arc `set_branch_id` retargets) — a fresh
    // `TimelineRecorder` would route every later op to whatever branch it
    // was built with. `rebuild_model_from_events` detaches it for the
    // replay and reattaches it before returning.
    // Through the frame cache: the frames before the first changed event are
    // reused, so an undo/redo/mould reconcile re-shoots only the suffix.
    let (mut model, outcome, _frames, verdicts) = state.frames.replay_reporting(&events);
    // The geometry work the rebuild did NOT do.
    let geometry_skips = geometry_skips(verdicts);
    // The rebuilt solids are certified as they are rebuilt (rules audit C6):
    // every export refuses a solid with no current soundness answer, and a
    // replay (an undo, a redo, a mould's reconcile) is the kernel rebuilding
    // the part -- the rebuilt B-Rep is measured now, off the model lock,
    // rather than a person's export meeting a solid nobody verified.
    let rebuilt: Vec<_> = model.solids.iter().map(|(id, _)| id).collect();
    let _ = model.certify_solids(&rebuilt);
    // Keep the certified rebuild as its frame: the next undo/redo of the
    // same steps starts certified instead of checking the solids again.
    let _kept = state.frames.keep_certified(&events, &model);
    let recorder: Arc<dyn OperationRecorder> = state.timeline_recorder.clone();
    model.attach_recorder(Some(recorder));
    Ok(PreparedReplay {
        branch,
        model,
        outcome,
        geometry_skips,
        skipped,
        read_at,
        parts,
    })
}

/// The write guards of the parts a prepared replay rebuilds. Taken after the
/// document model's, before the ledger is checked: no operation can then run
/// on any model the swap replaces.
async fn lock_parts(
    prepared: &PreparedReplay,
) -> Vec<tokio::sync::OwnedRwLockWriteGuard<BRepModel>> {
    let mut guards = Vec::with_capacity(prepared.parts.len());
    for part in &prepared.parts {
        guards.push(Arc::clone(&part.handle).write_owned().await);
    }
    guards
}

/// Make a rebuilt part its live model: its counters never go back, each body
/// keeps the uuid it is known by (one that comes back gets the one it had,
/// `PartManager::remembered_uuid`), and viewers are told.
fn commit_prepared_part(state: &AppState, live: &mut BRepModel, prepared: PreparedPart) {
    let PreparedPart {
        part,
        handle,
        mut model,
    } = prepared;
    model.raise_allocation_cursor(live.allocation_cursor());
    let mut known: HashMap<u32, Uuid> = HashMap::new();
    for uuid in state.snapshot_registered_uuids() {
        if state.parts.owner_of(&uuid) == Some(part) {
            if let Some(solid) = state.get_local_id(&uuid) {
                known.insert(solid, uuid);
            }
        }
    }
    *live = model;
    let mut kept: HashMap<u32, Uuid> = HashMap::new();
    let mut taken: HashSet<Uuid> = HashSet::new();
    let solids: Vec<u32> = live.solids.iter().map(|(id, _)| id).collect();
    for solid in &solids {
        if let Some(uuid) = known.get(solid) {
            kept.insert(*solid, *uuid);
            taken.insert(*uuid);
        }
    }
    for solid in &solids {
        kept.entry(*solid).or_insert_with(|| {
            state
                .parts
                .remembered_uuid(part, *solid)
                .filter(|uuid| taken.insert(*uuid))
                .unwrap_or_else(Uuid::new_v4)
        });
    }
    let after: HashSet<Uuid> = kept.values().copied().collect();
    for uuid in known.values().filter(|uuid| !after.contains(uuid)) {
        state.unregister_id_mapping(uuid);
        crate::broadcast_object_deleted(&uuid.to_string());
    }
    for (solid, uuid) in &kept {
        state.unregister_id_mapping(uuid);
        state.register_id_mapping_in(&handle, *uuid, *solid);
        broadcast_rebuilt(live, *solid, *uuid, known.values().any(|u| u == uuid));
    }
    tracing::info!(
        target: "timeline.replay",
        %part,
        bodies = kept.len(),
        "pinned part reconciled with the session's timeline position"
    );
}

/// Show a rebuilt solid: `ObjectUpdated` when viewers already hold its uuid,
/// `ObjectCreated` when it came back. The analytic-geometry envelope is empty
/// -- the kernel does not track which primitive produced a replayed solid --
/// so the mesh ships as a generic `"mesh"`.
fn broadcast_rebuilt(model: &BRepModel, solid_id: u32, uuid: Uuid, known: bool) {
    let Some(solid) = model.solids.get(solid_id) else {
        return;
    };
    let mesh = geometry_engine::tessellation::tessellate_solid(
        solid,
        model,
        &geometry_engine::tessellation::TessellationParams::default(),
    );
    let (vertices, indices, normals, face_ids) = crate::flatten_tri_mesh(&mesh);
    let name = solid.name.as_deref().unwrap_or("Solid");
    let announce = if known {
        crate::broadcast_object_updated
    } else {
        crate::broadcast_object_created
    };
    announce(
        &uuid.to_string(),
        name,
        solid_id,
        "mesh",
        &serde_json::json!({}),
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );
}

/// Make a prepared rebuild the live model: swap it in under the caller's
/// model write guard, reconcile the instanced assemblies and the public uuid
/// registry, and broadcast the scene change so every viewer re-syncs.
///
/// The rebuild replays (a prefix of) the history the live model already
/// holds, so a kernel id that survives names the same solid (the
/// deterministic counter re-runs the same prefix identically) and keeps its
/// uuid; a solid a rolled-past event consumed gets its tombstoned uuid back;
/// anything else is minted. A legacy uuid whose solid is gone leaves the
/// registry and is broadcast `ObjectDeleted` (a uuid a part owns is never
/// touched: it names a solid of the part's model, not of the rebuilt one);
/// a kept uuid is `ObjectUpdated` (the
/// viewer keeps selection / gizmo / outliner state); a new one is
/// `ObjectCreated`.
async fn commit_prepared_replay(
    state: &AppState,
    model_guard: &mut BRepModel,
    mut part_guards: Vec<tokio::sync::OwnedRwLockWriteGuard<BRepModel>>,
    prepared: PreparedReplay,
) -> ReplayOutcome {
    let PreparedReplay {
        branch,
        model,
        outcome,
        geometry_skips: _,
        skipped,
        read_at: _,
        parts,
    } = prepared;
    for (live, part) in part_guards.iter_mut().zip(parts) {
        commit_prepared_part(state, live, part);
    }
    drop(part_guards);

    // Snapshot the pre-replay uuid ↔ kernel-id registry of the LEGACY model
    // only. The registry is one namespace shared with every part model, and
    // this replay rebuilds the legacy model alone: a part's uuid names a
    // solid of the part's own model, untouched here. Counted in, it would be
    // unregistered whenever its kernel id is absent from the rebuild (an
    // agent's part handles 404 after someone's undo), or handed to whatever
    // legacy solid shares its small kernel id.
    let pre_replay_kernel_to_uuid: HashMap<u32, Uuid> = {
        let mut map = HashMap::new();
        for uuid in state
            .snapshot_registered_uuids()
            .into_iter()
            .filter(|uuid| !state.parts.owns_uuid(uuid))
        {
            if let Some(kid) = state.get_local_id(&uuid) {
                map.insert(kid, uuid);
            }
        }
        map
    };

    // Remember the uuid of every solid the replaced model held: ids are
    // document-stable, so one that comes back (a switch back, a redo) is the
    // same solid and gets the same uuid.
    for (&kid, &uuid) in &pre_replay_kernel_to_uuid {
        state.solid_uuid_memory.insert(kid, uuid);
    }

    // The counters never go back (document-stable ids): whatever the rebuilt
    // history allocated, the next live op takes ids no event of this
    // document -- on any branch -- and no model before this one has used.
    let high_water = {
        let timeline = state.timeline.read().await;
        timeline.allocation_high_water()
    }
    .max(model_guard.allocation_cursor());
    let mut model = model;
    model.raise_allocation_cursor(high_water);
    *model_guard = model;

    // Assemblies are event-sourced too: the replayed `assembly.*` events
    // rebuilt exactly the documents the history describes.
    state
        .instanced_assemblies
        .replace_all(outcome.assemblies.assemblies.clone());

    // Resurrection table from the rolled-past events' tombstones; earlier
    // skipped events win (the binding active at the moment of consumption).
    let mut resurrection_table: HashMap<u32, Uuid> = HashMap::new();
    for ev in &skipped {
        if let Some(bindings) = state.consumed_uuids_for_event(&ev.id.0) {
            for (kid, uuid) in bindings {
                resurrection_table.entry(kid).or_insert(uuid);
            }
        }
    }
    let mut post_replay_kernel_to_uuid: HashMap<u32, Uuid> = HashMap::new();
    // A remembered uuid is a fallback only: one a surviving solid keeps, or
    // one a rolled-past event's tombstone hands back, wins, and no uuid is
    // ever given to two solids (a boolean result keeps its base's uuid, so
    // two ids can remember the same one).
    let mut taken: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
    for (solid_id, _solid) in model_guard.solids.iter() {
        if let Some(uuid) = pre_replay_kernel_to_uuid
            .get(&solid_id)
            .or_else(|| resurrection_table.get(&solid_id))
        {
            taken.insert(*uuid);
        }
    }
    for (solid_id, _solid) in model_guard.solids.iter() {
        let uuid = pre_replay_kernel_to_uuid
            .get(&solid_id)
            .copied()
            .or_else(|| resurrection_table.get(&solid_id).copied())
            .or_else(|| {
                state
                    .solid_uuid_memory
                    .get(&solid_id)
                    .map(|e| *e.value())
                    .filter(|remembered| taken.insert(*remembered))
            })
            .unwrap_or_else(Uuid::new_v4);
        post_replay_kernel_to_uuid.insert(solid_id, uuid);
    }

    let pre_uuids: std::collections::HashSet<Uuid> =
        pre_replay_kernel_to_uuid.values().copied().collect();
    let post_uuids: std::collections::HashSet<Uuid> =
        post_replay_kernel_to_uuid.values().copied().collect();

    // Stage 1 — uuids whose solid is not in the rebuilt model.
    for uuid in pre_uuids.difference(&post_uuids) {
        state.unregister_id_mapping(uuid);
        crate::broadcast_object_deleted(&uuid.to_string());
    }

    // Stage 2 — register every surviving uuid against its (possibly
    // renumbered) kernel id, then broadcast.
    for (solid_id, _) in model_guard.solids.iter() {
        let Some(uuid) = post_replay_kernel_to_uuid.get(&solid_id).copied() else {
            continue;
        };
        // Clear any stale row before re-registering so id_mapping is
        // single-valued. For fresh UUIDs the unregister is a no-op.
        state.unregister_id_mapping(&uuid);
        state.register_id_mapping(uuid, solid_id);
        broadcast_rebuilt(model_guard, solid_id, uuid, pre_uuids.contains(&uuid));
    }

    tracing::info!(
        target: "timeline.replay",
        branch = %branch,
        events_applied = outcome.events_applied,
        events_skipped = outcome.events_skipped,
        assemblies_rebuilt = outcome.assemblies.len(),
        "live BRepModel reconciled with the session's timeline position"
    );
    outcome
}

/// Reconcile the live model with `session_uuid`'s timeline position: rebuild
/// its branch's history up to the position pointer (undo/redo, replay,
/// truncate, clear, mould) OFF the live model and make that the live model —
/// or refuse, typed, leaving the model, registry and recorder exactly as
/// they were. (Before, the live model was emptied before the replay ran.)
///
/// # Lock ordering
///
/// Callers MUST drop any `state.timeline` write guard first: this reads the
/// timeline, then takes the model write lock for the swap.
///
/// `touched` names the pinned parts one of whose steps the caller removed or
/// edited: they are rebuilt with the document's model.
async fn replay_session_to_model(
    state: &AppState,
    session_uuid: Uuid,
    touched: &HashSet<Uuid>,
) -> Result<ReplayOutcome, ReplayRefusal> {
    // Drain in-flight recorder ops: the replay must see every kernel op
    // recorded so far, not an undrained prefix.
    let _ = state.timeline_recorder.settle().await;
    let (branch_id, limit) = {
        let timeline = state.timeline.read().await;
        let position = timeline.get_session_position(session_uuid).ok_or_else(|| {
            ReplayRefusal::Unavailable("session has no timeline position".to_string())
        })?;
        (position.branch_id, position.event_index as usize)
    };
    let prepared = prepare_branch_replay(state, branch_id, limit, touched).await?;
    #[cfg(test)]
    replay_race_hook::pause(session_uuid).await;
    let mut model_guard = state.model.write().await;
    let part_guards = lock_parts(&prepared).await;
    // The rebuild ran without the model lock. Under it now, no kernel op can
    // run; land whatever ops ran meanwhile and see whether the ledger moved.
    // If it did, those ops are in the live model and the ledger but not in
    // the rebuild: swapping it in would silently drop them from the model.
    let _ = state.timeline_recorder.settle().await;
    let now = state.timeline.read().await.next_sequence_number();
    if now != prepared.read_at {
        return Err(ReplayRefusal::HistoryMoved {
            branch: branch_id,
            read_at: prepared.read_at,
            now,
        });
    }
    let outcome = commit_prepared_replay(state, &mut model_guard, part_guards, prepared).await;
    drop(model_guard);
    // The live model was replaced: show it in every open viewport, and
    // rebuild the sheets from the same history position.
    crate::broadcast_scene_sync(state).await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .unwrap_or_default();
        all.sort_by_key(|e| e.sequence_number);
        all.truncate(limit);
        all
    };
    crate::drawing_mgr::rebuild_sheets_from_history(state, events).await;
    Ok(outcome)
}

/// Make the live model `branch`'s model: rebuild its history up to its
/// applied head off to the side, swap it in, and -- under the same model
/// write guard, so no operation can run in between -- move recording to
/// `branch` (Task 100b; spec `2026-12-11-document-stable-ids.md`).
///
/// `before_swap` runs under that guard, after the history-moved check and
/// before the swap: the switch re-checks there that the branch can still take
/// events (a merge may have retired it while the rebuild ran). An `Err` from
/// it, a replay refusal, a rebuild that skipped geometry, or a ledger that
/// moved meanwhile all leave the live model, the registry and recording
/// exactly as they were. `recording` names the branch recording is on, for
/// the typed refusal.
pub(crate) async fn rebuild_live_model_for_branch<F>(
    state: &AppState,
    branch: BranchId,
    recording: BranchId,
    before_swap: F,
) -> Result<ReplayOutcome, ApiError>
where
    F: FnOnce(&timeline_engine::Timeline) -> Result<(), ApiError>,
{
    let _ = state.timeline_recorder.settle().await;
    let limit = {
        let timeline = state.timeline.read().await;
        timeline.applied_count(&branch).map_err(|e| {
            ReplayRefusal::Unavailable(format!("the branch's applied steps: {e}"))
                .to_api_error(recording)
        })? as usize
    };
    // A pinned part belongs to whoever works in it, not to the branch the
    // document shows, so a switch rebuilds the document's model alone.
    let prepared = prepare_branch_replay(state, branch, limit, &HashSet::new())
        .await
        .map_err(|r| r.to_api_error(recording))?;
    // A switch never makes a model that lacks work its history records.
    if let Some((sequence, reason)) = prepared.geometry_skips.first() {
        return Err(ReplayRefusal::EventsSkipped {
            branch,
            skipped: prepared.geometry_skips.len(),
            first: Some((*sequence, reason.clone())),
        }
        .to_api_error(recording));
    }
    let mut model_guard = state.model.write().await;
    let part_guards = lock_parts(&prepared).await;
    let _ = state.timeline_recorder.settle().await;
    {
        let timeline = state.timeline.read().await;
        let now = timeline.next_sequence_number();
        if now != prepared.read_at {
            return Err(ReplayRefusal::HistoryMoved {
                branch,
                read_at: prepared.read_at,
                now,
            }
            .to_api_error(recording));
        }
        before_swap(&timeline)?;
        state.timeline_recorder.set_branch_id(branch);
    }
    let outcome = commit_prepared_replay(state, &mut model_guard, part_guards, prepared).await;
    drop(model_guard);
    crate::broadcast_scene_sync(state).await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch, None, None)
            .unwrap_or_default();
        all.sort_by_key(|e| e.sequence_number);
        all.truncate(limit);
        all
    };
    crate::drawing_mgr::rebuild_sheets_from_history(state, events).await;
    Ok(outcome)
}

/// Test-only gate between the off-lock rebuild and the swap of
/// [`replay_session_to_model`], keyed by session so parallel tests never
/// meet each other's gate: a test drives an interleaving (an op landing
/// during the rebuild) deterministically instead of racing for it.
#[cfg(test)]
pub(crate) mod replay_race_hook {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use tokio::sync::Notify;
    use uuid::Uuid;

    /// `(rebuilt, proceed)`: the replay signals `rebuilt` once its rebuild
    /// is done, then waits for `proceed` before taking the model lock.
    type Gate = (Arc<Notify>, Arc<Notify>);

    fn gates() -> &'static Mutex<HashMap<Uuid, Gate>> {
        static GATES: OnceLock<Mutex<HashMap<Uuid, Gate>>> = OnceLock::new();
        GATES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Arm the gate for the next replay of `session`.
    pub(crate) fn install(session: Uuid) -> Gate {
        let gate: Gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        if let Ok(mut map) = gates().lock() {
            map.insert(session, gate.clone());
        }
        gate
    }

    /// The gates between an undo/redo's DECISION (the pointer move) and its
    /// rebuild reading the history — a separate map, so a test can drive an
    /// op into that window alone.
    fn decided_gates() -> &'static Mutex<HashMap<Uuid, Gate>> {
        static GATES: OnceLock<Mutex<HashMap<Uuid, Gate>>> = OnceLock::new();
        GATES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Arm the decision gate for the next undo/redo of `session`:
    /// `(decided, proceed)`.
    pub(crate) fn install_decided(session: Uuid) -> Gate {
        let gate: Gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        if let Ok(mut map) = decided_gates().lock() {
            map.insert(session, gate.clone());
        }
        gate
    }

    /// The gates between an undo/redo's ledger check and the moment its
    /// applied head is set — the window a timeline-write-lock appender (a
    /// mould, `/timeline/record`) must never slip into.
    fn checked_gates() -> &'static Mutex<HashMap<Uuid, Gate>> {
        static GATES: OnceLock<Mutex<HashMap<Uuid, Gate>>> = OnceLock::new();
        GATES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Arm the check gate for the next undo/redo of `session`:
    /// `(checked, proceed)`.
    pub(crate) fn install_checked(session: Uuid) -> Gate {
        let gate: Gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        if let Ok(mut map) = checked_gates().lock() {
            map.insert(session, gate.clone());
        }
        gate
    }

    pub(super) async fn pause_checked(session: Uuid) {
        let gate = checked_gates()
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&session));
        if let Some((checked, proceed)) = gate {
            checked.notify_one();
            proceed.notified().await;
        }
    }

    pub(super) async fn pause_decided(session: Uuid) {
        let gate = decided_gates()
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&session));
        if let Some((decided, proceed)) = gate {
            decided.notify_one();
            proceed.notified().await;
        }
    }

    pub(super) async fn pause(session: Uuid) {
        let gate = gates().lock().ok().and_then(|mut map| map.remove(&session));
        if let Some((rebuilt, proceed)) = gate {
            rebuilt.notify_one();
            proceed.notified().await;
        }
    }
}

/// Refuse, BEFORE a ledger mutation that cannot be undone (truncate, clear),
/// a mutation after which `session_uuid`'s replay would be refused: run the
/// shared guard over exactly the history `replay_session_to_model` will
/// replay once `truncated` has lost every key at or after `cut_index` (the
/// session's own branch and pointer, which need not be `truncated`). Answers
/// the pinned parts that lose a step, for the rebuild that follows.
async fn truncate_preflight(
    state: &AppState,
    session_uuid: Uuid,
    truncated: BranchId,
    cut_index: u64,
) -> Result<HashSet<Uuid>, ApiError> {
    let recording = state.timeline_recorder.branch_id();
    let timeline = state.timeline.read().await;
    let position = timeline.get_session_position(session_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::Internal,
            format!("session {session_uuid} has no timeline position"),
        )
    })?;
    // A part's step goes with the rest, so the part must be rebuildable.
    let mut all = timeline
        .get_branch_events(&truncated, None, None)
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the history to cut could not be read: {e}"),
            )
        })?;
    all.sort_by_key(|e| e.sequence_number);
    let going: Vec<TimelineEvent> = timeline
        .get_branch_events(&truncated, Some(cut_index), None)
        .unwrap_or_default();
    let touched = parts_in(state, &going);
    for part in &touched {
        if let Some(reason) = part_history_gap(*part, &all) {
            return Err(branch_replay_refused(
                truncated,
                None,
                "part_history_incomplete",
                &reason,
                recording,
            ));
        }
    }
    let boundary = timeline
        .replay_boundary_after_truncate(
            truncated,
            cut_index,
            position.branch_id,
            position.event_index,
        )
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the history to replay could not be read: {e}"),
            )
        })?;
    match boundary {
        Some(b) => Err(branch_replay_refused(
            position.branch_id,
            Some(b.sequence),
            &b.kind,
            &b.reason,
            recording,
        )),
        None => Ok(touched),
    }
}

/// The body of a ledger mutation whose live-model rebuild then failed: the
/// ledger DID change, the live model did not follow it, so the answer is
/// never `success:true`. 409 with the typed refusal when the replay was
/// refused, 500 otherwise.
fn mutated_but_not_reconciled(
    state: &AppState,
    refusal: &ReplayRefusal,
    mutation: serde_json::Value,
) -> (StatusCode, Json<serde_json::Value>) {
    let error = refusal
        .to_api_error(state.timeline_recorder.branch_id())
        .with_hint(concat!(
            "The ledger DID change and the live model did not follow it. ",
            "POST /api/timeline/replay with the same session_id rebuilds the live ",
            "model from the ledger as it now is."
        ));
    let status = error.code.status();
    let mut body = serde_json::to_value(&error).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = body.as_object_mut() {
        obj.insert("success".to_string(), serde_json::json!(false));
        obj.insert("ledger_changed".to_string(), serde_json::json!(true));
        obj.insert("model_reconciled".to_string(), serde_json::json!(false));
        obj.insert("mutation".to_string(), mutation);
    }
    (status, Json(body))
}

/// Initialize timeline (replaces initialize_version_control)
pub async fn initialize_timeline(
    State(state): State<AppState>,
) -> Result<Json<TimelineStatus>, StatusCode> {
    // Timeline is initialized on first use
    let timeline = state.timeline.read().await;

    Ok(Json(TimelineStatus {
        current_branch: "main".to_string(),
        total_events: 0,
        branches: vec![BranchInfo {
            id: "main".to_string(),
            name: "main".to_string(),
            parent: None,
            event_count: 0,
            state: "active".to_string(),
        }],
    }))
}

/// Record an operation (replaces commit_changes)
///
/// AUTHORSHIP-A1: `author` is derived from the request's authenticated
/// `AuthInfo` (see [`author_from_auth_info`]), never from the request
/// body — the client can no longer declare who made this change.
pub async fn record_operation(
    State(state): State<AppState>,
    auth_info: AuthInfo,
    Json(request): Json<RecordOperationRequest>,
) -> Result<Json<RecordOperationResponse>, StatusCode> {
    let mut timeline = state.timeline.write().await;

    // Convert DTOs to domain types
    let operation =
        convert_operation_dto(request.operation).map_err(|_| StatusCode::BAD_REQUEST)?;

    let author = author_from_auth_info(&auth_info);

    let branch_id = match request.branch_id {
        Some(id) => resolve_branch_ref(&id)?,
        None => BranchId::main(),
    };

    // Parse session ID to UUID
    let session_uuid = Uuid::parse_str(&request.session_id).map_err(|_| StatusCode::BAD_REQUEST)?;

    // Record the operation
    let event_id = timeline
        .record_operation(session_uuid, operation, author)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // For now, return a simple response with the event ID
    // Full event details would require fetching from timeline
    Ok(Json(RecordOperationResponse {
        event_id: event_id.to_string(),
        sequence_number: 0,        // Would need to fetch from timeline
        entities_created: vec![],  // Would need to fetch from timeline
        entities_modified: vec![], // Would need to fetch from timeline
    }))
}

/// Create a new branch
///
/// AUTHORSHIP-A1: `author` is derived from the request's authenticated
/// `AuthInfo` (see [`author_from_auth_info`]), never from the request
/// body.
///
/// One-lane collapse (2026-07-31): this handler used to go through
/// `BranchManager::create_branch`, whose `BranchManager::new()` seeds
/// no branches — the parent-exists check failed `BranchNotFound` for
/// EVERY caller and this route 500'd unconditionally. It also passed
/// fork index `0` with a comment claiming "Fork from latest", when `0`
/// means literally event zero. There is now exactly one branch-creation
/// lane — `Timeline::create_branch` — shared with `POST /api/branches`:
/// recorder flush → `create_branch(.., None, ..)` (fork at the parent's
/// real head) → `durability::persist_branch`.
///
/// The error type is [`ApiError`], not a bare `StatusCode`: the
/// durability refusal below has to carry a machine-readable code
/// (`durability_persist_failed`) and the store's own reason, and a
/// bodiless 500 can carry neither. The status NUMBERS are unchanged —
/// `BranchNotFound` still answers 404, a malformed reference still 400,
/// any other timeline failure still 500 — so a client reading only the
/// status sees exactly what it saw before.
pub async fn create_branch(
    State(state): State<AppState>,
    auth_info: AuthInfo,
    Json(request): Json<CreateBranchRequest>,
) -> Result<Json<BranchInfo>, ApiError> {
    let parent = match request.parent_branch {
        Some(id) => resolve_branch_ref_typed(&id)?,
        None => BranchId::main(),
    };

    let purpose = convert_purpose_dto(request.purpose);
    let author = author_from_auth_info(&auth_info);

    // Drain in-flight kernel events first. The recorder is sync
    // fire-and-forget into an MPSC channel; without the drain the fork
    // point is computed against a stale parent head and the branch
    // forks off an earlier event — which is then persisted as the
    // branch's real fork point. A failed drain is therefore a refusal,
    // not a discarded `Result`.
    if let Err(e) = state.timeline_recorder.flush().await {
        return Err(ApiError::recorder_flush_failed("branch", e));
    }

    // Acquire the timeline write lock for the smallest possible window:
    // create_branch reads parent existence then inserts. Drop before
    // the read-side render to avoid contending with concurrent reads.
    // Fork point `None` resolves to the parent's current head.
    let branch_id = {
        let timeline = state.timeline.write().await;
        timeline
            .create_branch(request.name.clone(), parent, None, author.clone(), purpose)
            .await
            .map_err(|e| match e {
                TimelineError::BranchNotFound(b) => ApiError::new(
                    ErrorCode::BranchNotFound,
                    format!("branch '{b}' does not exist in the timeline"),
                )
                .with_hint("List live branches with GET /api/branches.")
                .with_details(serde_json::json!({ "branch_id": b.to_string() })),
                other => ApiError::new(
                    ErrorCode::Internal,
                    format!("branch could not be created: {other}"),
                ),
            })?
    };

    // Read the created branch's REAL fork point back (rather than
    // re-deriving it from the parent head, which may have moved).
    let (fork_sequence, event_count) = {
        let timeline = state.timeline.read().await;
        let fork = timeline
            .get_branch(&branch_id)
            .map(|b| b.fork_point.event_index)
            .unwrap_or(0);
        let count = timeline
            .get_branch_events(&branch_id, None, None)
            .map(|v| v.len())
            .unwrap_or(0);
        (fork as i64, count)
    };

    // Durability (#39): persist the branch's metadata so its identity, fork
    // point, and authorship survive a restart. The event log already tags each
    // event with its branch_id; this makes the branch itself restorable on
    // boot.
    //
    // A failed store write is a typed refusal with the in-memory create
    // rolled back — never a 200 over a branch that exists only in RAM.
    if let Err(e) = crate::durability::persist_branch(
        &state,
        branch_id,
        Some(parent),
        fork_sequence,
        request.name.clone(),
        author,
    )
    .await
    {
        {
            let timeline = state.timeline.write().await;
            timeline.remove_branch(&branch_id);
        }
        return Err(ApiError::durability_persist_failed(
            e.record(),
            "store_write",
            e.reason(),
        ));
    }

    Ok(Json(BranchInfo {
        id: branch_id.to_string(),
        name: request.name,
        parent: Some(parent.to_string()),
        event_count,
        state: "active".to_string(),
    }))
}

/// `POST /api/timeline/branch/switch/{branch_id}` — a thin wrapper over the
/// one branch switch ([`crate::branches::switch_live_branch`]) that
/// `POST /api/branches/active` and the WS `SwitchBranch` perform: recording
/// moves to the branch, or the switch is refused, typed (`branch_not_found`,
/// `branch_not_active`), with nothing moved. `branch_id` is `main` or a
/// branch UUID. The live model is rebuilt from the branch's history
/// (`live_model: "rebuilt"`, see [`crate::branches::LIVE_MODEL_REBUILT`]).
pub async fn switch_branch(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let bid = resolve_branch_ref_typed(&branch_id)?;
    let switched = crate::branches::switch_live_branch(&state, bid).await?;
    Ok(Json(serde_json::json!({
        "success": true,
        "branch_id": branch_id,
        "previous_branch_id": switched.from.to_string(),
        "live_model": switched.live_model,
    })))
}

/// Resolve a branch reference into a `BranchId`.
///
/// The frontend (and many agent payloads) refer to the trunk by the
/// well-known label `"main"` rather than a UUID. This helper resolves
/// `"main"` to `BranchId::main()` and otherwise parses the input as a
/// UUID. A malformed UUID is reported as `400 BAD_REQUEST` instead of
/// silently being replaced with `Uuid::new_v4()` (which would later
/// 404 against an invented branch and obscure the real cause).
fn resolve_branch_ref(reference: &str) -> Result<BranchId, StatusCode> {
    if reference.eq_ignore_ascii_case("main") {
        Ok(BranchId::main())
    } else {
        Uuid::parse_str(reference)
            .map(BranchId)
            .map_err(|_| StatusCode::BAD_REQUEST)
    }
}

/// Resolve a branch reference for the WS `SwitchBranch` command.
///
/// Unlike [`resolve_branch_ref`] (used by REST routes, which only ever see
/// `"main"` or a UUID because the branch lives in the URL path),
/// `TimelineWSCommand::SwitchBranch { branch_name }` carries the same
/// free-form string `TimelineWSCommand::CreateBranch`'s `name` field
/// accepts — a human-readable label, not necessarily a UUID. This tries
/// the canonical forms first (`"main"` / UUID, verified to exist), then
/// falls back to a name lookup over the timeline's live branches. Returns
/// `None` when neither resolves — the caller must report that as a typed
/// failure, not invent a branch.
pub async fn resolve_branch_by_ref_or_name(state: &AppState, reference: &str) -> Option<BranchId> {
    if let Ok(bid) = resolve_branch_ref(reference) {
        let timeline = state.timeline.read().await;
        if timeline.get_branch(&bid).is_some() {
            return Some(bid);
        }
        return None;
    }
    let timeline = state.timeline.read().await;
    timeline
        .get_all_branches()
        .into_iter()
        .find(|b| b.name == reference)
        .map(|b| b.id)
}

/// Human-friendly label for a branch id — `"main"` for the trunk,
/// otherwise the UUID string. Mirrors the display convention
/// [`resolve_branch_ref`] accepts on input, so a `SwitchBranch` reply's
/// `from`/`to` fields read the same way a caller would address the branch.
pub fn branch_label(bid: BranchId) -> String {
    if bid.is_main() {
        "main".to_string()
    } else {
        bid.to_string()
    }
}

/// `GET /api/timeline/history/{branch}?start=&limit=` query parameters.
///
/// Paging controls for an agent reading its own memory: `start` is the
/// first event sequence number to return (default 0), `limit` the page
/// size (default 100, the pre-paging behaviour). `get_branch_events`
/// orders BEFORE limiting, so a page is always the earliest contiguous
/// run at/after `start` — never an arbitrary subset.
#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    /// First event sequence number to include (default 0).
    #[serde(default)]
    pub start: Option<u64>,
    /// Maximum events to return (default 100).
    #[serde(default)]
    pub limit: Option<usize>,
    /// The branch's NEWEST `tail` events instead of a page from `start`
    /// (`start` and `limit` are then ignored). The answer is wrapped --
    /// `{"events": [...], "earlier": <events before them>}` -- so a reader
    /// knows what it was not shown. The history strip reads this: the
    /// default first page never showed a long history's latest work.
    #[serde(default)]
    pub tail: Option<usize>,
}

/// Get timeline history.
///
/// Returns a bare JSON array of [`EventSummary`] — UNCHANGED — for every
/// document whose durability status is not `Quarantined` (off, empty, or a
/// full clean replay). On a quarantined document (the served events are only
/// the clean prefix of the persisted log; a break exists further on) the
/// response instead becomes `{"events": [...], "durability": <DurabilityStatus>}`
/// so the missing tail is disclosed rather than silently absent. The same
/// wrapped shape is served when the document replayed cleanly but THIS
/// branch's restored history carries a boot fault (`branch_faults`, e.g. a
/// corrupt row on a side branch) — its history is then missing an event. The
/// same
/// honest boot outcome `/api/durability/status` and `manifest.durability`
/// (the evidence pack) already report, carried onto this agent-facing read.
/// Every existing consumer (the frontend panels, `tool-registry-api.ts`,
/// the MCP `timeline_history` tool) already tolerates both shapes.
pub async fn get_history(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
    axum::extract::Query(page): axum::extract::Query<HistoryQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Typed refusals (2026-11-18): this route used to answer a bare 400 /
    // 404 / 500 with an empty body, so the agent's `timeline_history` saw
    // "→ 404: " and nothing else (MCP_AUDIT.md §2).
    // Drain in-flight recorder ops so the response reflects every
    // kernel operation the client has issued, not just the ones the
    // background worker happened to drain by the time the request
    // arrived. Without this the Timeline panel can render empty
    // immediately after creating a primitive.
    let _ = state.timeline_recorder.settle().await;
    // Read once, guard dropped before any further `.await` below.
    let durability_status = state.durability_status.read().await.clone();
    let timeline = state.timeline.read().await;
    let reference = branch_id;
    let branch_id = resolve_branch_ref_typed(&reference)?;

    // `?tail=N`: the newest N, from the branch's own ordered indices, and the
    // count of the events before them.
    let (start, limit, earlier) = match page.tail {
        Some(tail) => {
            let mut indices: Vec<u64> = timeline
                .get_branch_events_map(&branch_id)
                .map(|map| map.iter().map(|entry| *entry.key()).collect())
                .ok_or_else(|| branch_has_no_history(&reference))?;
            indices.sort_unstable();
            let earlier = indices.len().saturating_sub(tail);
            (
                indices.get(earlier).copied().unwrap_or(0),
                tail,
                Some(earlier),
            )
        }
        None => (page.start.unwrap_or(0), page.limit.unwrap_or(100), None),
    };
    let events = timeline
        .get_branch_events(&branch_id, Some(start), Some(limit))
        .map_err(|_| branch_has_no_history(&reference))?;

    let summaries: Vec<EventSummary> = events
        .into_iter()
        .map(|event| {
            let affected_parts = affected_solids(&event);
            let operation =
                serde_json::to_value(&event.operation).unwrap_or(serde_json::Value::Null);
            EventSummary {
                id: event.id.to_string(),
                sequence_number: event.sequence_number,
                timestamp: event.timestamp.to_rfc3339(),
                operation_type: operation_kind(&event.operation),
                operation,
                author: author_label(&event.author),
                author_kind: author_kind(&event.author),
                affected_parts,
            }
        })
        .collect();

    // A quarantined document, or a branch whose restored history lost an
    // event (a `branch_faults` entry naming THIS branch), is disclosed on
    // this read — the history served is then not the whole history.
    let payload = match crate::durability::history_disclosure(&durability_status, &branch_id) {
        Some(status) => {
            let events =
                serde_json::to_value(&summaries).map_err(|_| not_serialisable("the history"))?;
            let durability = serde_json::to_value(status)
                .map_err(|_| not_serialisable("the durability status"))?;
            serde_json::json!({ "events": events, "durability": durability })
        }
        None => serde_json::to_value(&summaries).map_err(|_| not_serialisable("the history"))?,
    };
    // A tail read is always wrapped and says how many events came before it
    // (a durability disclosure, when there is one, is kept beside it).
    let payload = match (earlier, payload) {
        (Some(earlier), serde_json::Value::Object(mut wrapped)) => {
            wrapped.insert("earlier".to_string(), serde_json::json!(earlier));
            serde_json::Value::Object(wrapped)
        }
        (Some(earlier), events) => serde_json::json!({ "events": events, "earlier": earlier }),
        (None, payload) => payload,
    };

    Ok(Json(payload))
}

/// Extract the clean kernel-level kind name from an Operation.
///
/// For `Operation::Generic { command_type, .. }` (which is how the
/// kernel→timeline bridge encodes every recorded kernel call) this is
/// the kernel kind verbatim — `"create_box_3d"`, `"extrude_face"`, …
/// For other variants we surface the serde tag (`"BooleanUnion"`,
/// `"CreateSketch"`, …) which is stable across releases.
pub(crate) fn operation_kind(op: &Operation) -> String {
    if let Operation::Generic { command_type, .. } = op {
        return command_type.clone();
    }
    // Use serde's tag — every variant carries one via `#[serde(tag = "type")]`.
    serde_json::to_value(op)
        .ok()
        .and_then(|v| {
            v.get("type")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// Human-readable display name for an Author.
fn author_label(author: &Author) -> String {
    match author {
        Author::User { name, .. } => name.clone(),
        Author::AIAgent { id, .. } => id.clone(),
        Author::System => "System".to_string(),
    }
}

/// Coarse classification for UI tinting: "user" | "ai" | "system".
fn author_kind(author: &Author) -> String {
    match author {
        Author::User { .. } => "user".to_string(),
        Author::AIAgent { .. } => "ai".to_string(),
        Author::System => "system".to_string(),
    }
}

/// Event summary for history
#[derive(Clone, Serialize, Deserialize)]
pub struct EventSummary {
    /// Event UUID
    pub id: String,
    /// Branch-local monotonic sequence number
    pub sequence_number: u64,
    /// RFC 3339 timestamp
    pub timestamp: String,
    /// Clean kernel-level operation kind ("create_box_3d", "BooleanUnion", …)
    pub operation_type: String,
    /// Full structured operation as tagged JSON
    pub operation: serde_json::Value,
    /// Display name of the author
    pub author: String,
    /// Author classification for UI tinting: "user" | "ai" | "system"
    pub author_kind: String,
    /// Top-level solid parts this event produced or modified — the per-part
    /// swimlane grouping key. Only `solid:*` ids (fillet/chamfer face outputs,
    /// drawing outputs, and no-output parameter moulds are excluded, so no
    /// phantom lanes). Consumed operands live in the operation's `inputs`,
    /// never here: a boolean that consumes `solid:0` + `solid:1` to produce
    /// `solid:2` is one event on `solid:2`'s lane. Empty for non-geometry
    /// events (drawing, mould, checkpoint) → frontend groups them in a
    /// session lane. `#[serde(default)]` keeps older persisted payloads
    /// (pre-this-field) deserializable.
    #[serde(default)]
    pub affected_parts: Vec<String>,
}

// ─── Feature Tree (operation-graph browser) ─────────────────────────
//
// The Feature Tree is the kernel's authoritative answer to "what
// operations stand on top of what". Every kernel call is recorded
// through `OperationRecorder` carrying `inputs` (entity IDs the
// operation consumed) and `outputs` (entity IDs it produced); the
// timeline bridge encodes these as numbers inside
// `Operation::Generic.parameters`. The hierarchy is reconstructed
// here, on the kernel-adjacent layer, so every consumer (Roshera UI,
// agent SDK, future replay tools) sees the same tree without
// reimplementing the lineage rules.

/// Node in the operation-graph hierarchy returned by
/// `GET /api/feature-tree/{branch_id}`.
#[derive(Serialize, Deserialize)]
pub struct FeatureNode {
    /// The recorded event this node represents.
    pub event: EventSummary,
    /// Entity IDs the operation consumed, as canonical decimal strings
    /// (kernel `ObjectId` values are `u64`; we widen to `String` so
    /// the wire shape stays open to UUID-keyed entities in slice 2+).
    pub inputs: Vec<String>,
    /// Entity IDs the operation produced.
    pub outputs: Vec<String>,
    /// Event UUID of this node's parent in the graph, or `None` for
    /// roots. The parent is the earliest prior event that produced
    /// any of `self.inputs`. Roots are events whose inputs reference
    /// no in-window producer (sketches, datums, primitives, or
    /// operations whose producer fell outside the 100-event window).
    pub parent_event_id: Option<String>,
    /// Per-kind running index in branch sequence order
    /// (`create_box_3d`-1, `create_box_3d`-2, `fillet_edges`-1, …).
    /// Counted on the raw `event.operation_type` so the kernel — not
    /// the renderer — decides what counts as "the same kind".
    pub kind_index: usize,
    /// Children sorted by ascending sequence number, mirroring the
    /// order the operations were applied.
    pub children: Vec<FeatureNode>,
}

/// How many of a branch's most recent events the feature tree describes.
///
/// A cap exists because the tree is rebuilt per request and a branch is
/// unbounded; it sits at the RECENT end because the tree's job is to describe
/// the model that exists now. A consequence worth knowing when reading
/// `FeatureNode::parent_event_id`: an operation whose producer fell before the
/// window has no in-window parent and renders as a root.
const FEATURE_TREE_WINDOW: usize = 100;

/// `GET /api/feature-tree/{branch_id}` — derived hierarchy of the
/// branch's recorded operations.
///
/// Same data source as `get_history`, but the parent-child wiring is
/// computed kernel-side so every client renders the exact same tree.
/// The frontend `FeatureTree` panel is a pure renderer over this
/// response — no derivation logic lives in TypeScript.
pub async fn get_feature_tree(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<Vec<FeatureNode>>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let branch_id = resolve_branch_ref(&branch_id)?;

    // THE WINDOW IS THE RECENT END OF THE BRANCH, not the start of it.
    //
    // This was `Some(0), Some(100)` — the FIRST hundred events, fixed. A
    // feature tree describes the model as it stands, so on any branch longer
    // than the window it described a model that no longer exists: a 213-event
    // branch rendered events 0..=99 and nothing after, permanently, so work
    // done in this session could not appear in it at all.
    //
    // Counted by fetching the branch and taking its tail, which is what the
    // branch-summary handler already does for `event_count` — there is no
    // cheaper count on `Timeline`, and doing it twice would cost more than
    // doing it once.
    let all = timeline
        .get_branch_events(&branch_id, None, None)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let skipped = all.len().saturating_sub(FEATURE_TREE_WINDOW);
    let events: Vec<_> = all.into_iter().skip(skipped).collect();

    let paired: Vec<(EventSummary, Lineage)> = events
        .into_iter()
        .map(|event| {
            let lineage = event_lineage(&event);
            let affected_parts = affected_solids_from_lineage(&lineage);
            let operation =
                serde_json::to_value(&event.operation).unwrap_or(serde_json::Value::Null);
            let summary = EventSummary {
                id: event.id.to_string(),
                sequence_number: event.sequence_number,
                timestamp: event.timestamp.to_rfc3339(),
                operation_type: operation_kind(&event.operation),
                operation,
                author: author_label(&event.author),
                author_kind: author_kind(&event.author),
                affected_parts,
            };
            (summary, lineage)
        })
        .collect();

    Ok(Json(build_feature_tree(paired)))
}

#[derive(Default, Clone)]
struct Lineage {
    inputs: Vec<String>,
    outputs: Vec<String>,
}

/// The event's own recorded lineage — `inputs`/`outputs` refs, rendered
/// through `kernel_ref`, in first-seen order, deduplicated.
///
/// Replaces the JSON crawl `lineage_from_operation` used to perform
/// (deleted): the crawl re-derived, by walking the serialized operation
/// for suggestively-named keys (`solid_id`, `target`, `result_id`, …),
/// exactly what the timeline has already computed onto the event's typed
/// channels — `kernel_ref::project_envelope` for a kernel-path
/// (`Operation::Generic`) event, `Timeline::lineage_channels`'s DTO-dialect
/// branch for a typed `Operation` variant recorded through
/// `Timeline::record_operation`. Reading those channels means this
/// projection and `event_refs` (the lineage-map projection) can never
/// disagree about what to call a kind.
///
/// Order is `created` then `modified`, each in the order its typed channel
/// carries it — NOT `event_refs`' alphabetically-sorted union. `affected_parts`
/// is documented as first-seen-order-preserving
/// (`EventSummary::affected_parts`, `multi_solid_output_lands_on_each_lane_
/// deduped`); a sorted union would silently reorder the timeline strip's
/// swimlanes the moment a branch produces a `solid:10`.
///
/// Verified against the one closed-vocabulary edge case this matters for:
/// a drawing-producing event's wire refs use the `drawing:*` kind, which
/// `kernel_ref::entity_type_for_tag` does not recognise, so
/// `project_envelope` refuses the WHOLE event and `Timeline::lineage_channels`
/// substitutes empty typed channels for it (logged, never silently). This
/// function reads exactly what was substituted — an honest empty lineage —
/// rather than re-deriving one from the refused wire strings.
fn event_lineage(ev: &TimelineEvent) -> Lineage {
    use timeline_engine::kernel_ref;

    let mut inputs: Vec<String> = Vec::new();
    let mut seen_inputs: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in ev
        .inputs
        .required_entities
        .iter()
        .chain(ev.inputs.optional_entities.iter())
    {
        let s = kernel_ref::render_ref(r.expected_type, r.id);
        if seen_inputs.insert(s.clone()) {
            inputs.push(s);
        }
    }

    let mut outputs: Vec<String> = Vec::new();
    let mut seen_outputs: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in &ev.outputs.created {
        let s = kernel_ref::render_ref(c.entity_type, c.id);
        if seen_outputs.insert(s.clone()) {
            outputs.push(s);
        }
    }
    for m in &ev.outputs.modified {
        // `project_envelope` refuses the WHOLE event rather than file a
        // `modified` ref that cannot recover its kind (see its doc), so
        // `render_bare` is `Some` on every kernel-path event; the fallback
        // mirrors `event_refs`' `resolved` closure for the one case (a
        // future non-kernel producer of `modified`) where it would not be.
        let s =
            kernel_ref::render_bare(*m).unwrap_or_else(|| format!("{LINEAGE_KIND_UNKNOWN}:{m}"));
        // A modified entity depended on its own prior state AND continues
        // to exist — it participates on both channels, exactly as
        // `event_refs` treats it (`lineage.rs` then drops the degenerate
        // self-edge).
        if seen_inputs.insert(s.clone()) {
            inputs.push(s.clone());
        }
        if seen_outputs.insert(s.clone()) {
            outputs.push(s);
        }
    }

    Lineage { inputs, outputs }
}

/// The top-level solid parts `lineage.outputs` names — the swimlane
/// grouping key. See [`event_lineage`] for where `outputs` comes from.
fn affected_solids_from_lineage(lineage: &Lineage) -> Vec<String> {
    lineage
        .outputs
        .iter()
        .filter(|id| id.starts_with("solid:"))
        .cloned()
        .collect()
}

/// The top-level solid parts an event produced or modified — the swimlane
/// grouping key on `EventSummary::affected_parts`. Reuses [`event_lineage`]'s
/// `outputs`, keeping only `solid:*` ids so that fillet/chamfer face
/// outputs (`face:*`), drawing outputs (`drawing:*`), and parameter moulds
/// (no output at all) never invent phantom lanes. Consumed operands stay in
/// `inputs` and are deliberately excluded: a boolean that consumes `solid:0`
/// + `solid:1` to produce `solid:2` is one event on `solid:2`'s lane only.
/// De-duplicated, first-seen order preserved.
fn affected_solids(ev: &TimelineEvent) -> Vec<String> {
    affected_solids_from_lineage(&event_lineage(ev))
}

/// Build the operation-graph hierarchy from an ascending-sequence list
/// of `EventSummary` rows.
///
/// Parent rule: among all events that produced any of *this* event's
/// inputs, pick the earliest (smallest sequence_number). Earliest-wins
/// matches user expectation for booleans — `box ∪ sphere` is parented
/// to the box (created first) and the sphere remains a sibling root.
/// Slice 2 will add a cross-link badge to the unselected operand.
fn build_feature_tree(mut paired: Vec<(EventSummary, Lineage)>) -> Vec<FeatureNode> {
    paired.sort_by_key(|(e, _)| e.sequence_number);

    // Lineage per event, captured alongside its summary by the caller
    // ([`event_lineage`], read from the event's own typed channels — not
    // re-extracted here) so we can reference it by index without
    // re-deriving it on every parent lookup.
    let (events, lineages): (Vec<EventSummary>, Vec<Lineage>) = paired.into_iter().unzip();

    // All producers of each output id, with their sequence number.
    //
    // Before the slice-1 identity-preserving modify-op refactor the
    // kernel never re-emitted an existing `SolidId` as output (chamfer
    // / fillet / mirror / shell each swapped to a brand-new UUID on
    // the api-server side, so output ids were unique by construction).
    // Now that the kernel preserves `solid_id` across modifying ops —
    // and those ops record `outputs: [solid_id, …new_face_ids]` so the
    // lineage graph picks them up — the same id appears as an output
    // on every event that touches the body. The parent-edge rule
    // therefore needs to pick the *most recent* prior producer of a
    // given input, not the first, otherwise a chain like
    // `Box → Chamfer → Fillet` collapses to `Box → {Chamfer, Fillet}`.
    let mut producers_by_output: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    for (i, lineage) in lineages.iter().enumerate() {
        let event = &events[i];
        for out in &lineage.outputs {
            producers_by_output
                .entry(out.clone())
                .or_default()
                .push((event.sequence_number, event.id.clone()));
        }
    }

    // Build flat node list. `parent_event_id` and `kind_index` are
    // assigned here; children are wired in a second pass below.
    let mut kind_counts: HashMap<String, usize> = HashMap::new();

    let mut flat: Vec<FeatureNode> = Vec::with_capacity(events.len());
    for (i, event) in events.iter().enumerate() {
        let lineage = &lineages[i];
        let counter = kind_counts.entry(event.operation_type.clone()).or_insert(0);
        *counter += 1;
        let kind_index = *counter;

        // Parent rule:
        //   1. For each input id, find the most-recent producer event
        //      whose sequence number is strictly less than ours
        //      (`per_input_latest`).
        //   2. Among those per-input latest producers, pick the one
        //      with the *smallest* sequence number — earliest-among-
        //      latest preserves the historical boolean behaviour
        //      (`box ∪ sphere` parents to the box, with the sphere
        //      remaining a sibling root).
        let current_seq = event.sequence_number;
        let mut parent_id: Option<String> = None;
        let mut parent_seq: u64 = u64::MAX;
        for input in &lineage.inputs {
            let Some(producers) = producers_by_output.get(input) else {
                continue;
            };
            let mut latest_seq: Option<u64> = None;
            let mut latest_id: Option<&String> = None;
            for (seq, id) in producers {
                if *seq >= current_seq {
                    continue;
                }
                if id == &event.id {
                    continue;
                }
                if latest_seq.is_none_or(|s| *seq > s) {
                    latest_seq = Some(*seq);
                    latest_id = Some(id);
                }
            }
            if let (Some(seq), Some(id)) = (latest_seq, latest_id) {
                if seq < parent_seq {
                    parent_seq = seq;
                    parent_id = Some(id.clone());
                }
            }
        }

        flat.push(FeatureNode {
            event: event.clone(),
            inputs: lineage.inputs.clone(),
            outputs: lineage.outputs.clone(),
            parent_event_id: parent_id,
            kind_index,
            children: Vec::new(),
        });
    }

    // Re-parent into a tree. Use a HashMap-keyed assembly so we can
    // move owned `FeatureNode`s without cloning the entire subtree.
    let mut children_by_parent: HashMap<Option<String>, Vec<String>> = HashMap::new();
    for node in &flat {
        children_by_parent
            .entry(node.parent_event_id.clone())
            .or_default()
            .push(node.event.id.clone());
    }

    let mut nodes_by_id: HashMap<String, FeatureNode> =
        flat.into_iter().map(|n| (n.event.id.clone(), n)).collect();

    let root_ids = children_by_parent.get(&None).cloned().unwrap_or_default();

    let mut roots: Vec<FeatureNode> = Vec::with_capacity(root_ids.len());
    for id in root_ids {
        if let Some(node) = assemble_subtree(&id, &mut nodes_by_id, &children_by_parent) {
            roots.push(node);
        }
    }

    // Any node still left in `nodes_by_id` had a `parent_event_id`
    // pointing at an event outside the 100-event window (or otherwise
    // unresolvable). Promote it to a root so the user still sees it —
    // dropping events here would silently hide kernel ops.
    let orphans: Vec<String> = nodes_by_id.keys().cloned().collect();
    for id in orphans {
        if let Some(mut node) = nodes_by_id.remove(&id) {
            node.parent_event_id = None;
            roots.push(node);
        }
    }

    roots.sort_by_key(|n| n.event.sequence_number);
    roots
}

fn assemble_subtree(
    id: &str,
    nodes_by_id: &mut HashMap<String, FeatureNode>,
    children_by_parent: &HashMap<Option<String>, Vec<String>>,
) -> Option<FeatureNode> {
    let mut node = nodes_by_id.remove(id)?;
    let child_ids = children_by_parent
        .get(&Some(id.to_string()))
        .cloned()
        .unwrap_or_default();
    for child_id in child_ids {
        if let Some(child) = assemble_subtree(&child_id, nodes_by_id, children_by_parent) {
            node.children.push(child);
        }
    }
    node.children.sort_by_key(|n| n.event.sequence_number);
    Some(node)
}

/// Query string for [`get_material_change`].
#[derive(Deserialize)]
pub struct MaterialChangeQuery {
    /// The earlier step (sequence number).
    pub from: u64,
    /// The later step.
    pub to: u64,
    /// Cells along the longest axis (kernel clamps to 4..=48; default 24).
    pub n: Option<usize>,
}

/// Exact volume of every solid in `model`, summed (mass properties).
fn total_volume(model: &mut geometry_engine::primitives::topology_builder::BRepModel) -> f64 {
    let ids: Vec<_> = model.solids.iter().map(|(sid, _)| sid).collect();
    ids.into_iter()
        .filter_map(|sid| model.mass_properties_for(sid).map(|r| r.volume))
        .sum()
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// `GET /api/timeline/material-change/{branch}?from=&to=&n=` -- where the
/// material changed between two steps of the history.
///
/// Both steps are rebuilt from the recorded events (the scrubber's replay)
/// and compared by `geometry_engine::queries::change::material_change`: each
/// sample's inside/outside is the EXACT signed distance; region extents,
/// centres and volumes are estimates at the stated cell size. The two
/// states' EXACT volumes (mass properties) ride along, because the grid
/// alone never proves "no change": a change thinner than a cell falls
/// between samples, and a moved hole changes no volume. Refused, never
/// guessed: an unknown step, `from >= to`, or a step whose history does not
/// rebuild cleanly. Regions name a surface KIND and a world point -- never a
/// face id, which would belong to the rebuilt scratch model, not the live one.
pub async fn get_material_change(
    State(state): State<AppState>,
    Path(branch_ref): Path<String>,
    Query(q): Query<MaterialChangeQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _ = state.timeline_recorder.settle().await;
    let mut all = {
        let timeline = state.timeline.read().await;
        let branch_id = resolve_branch_ref_typed(&branch_ref)?;
        timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| branch_has_no_history(&branch_ref))?
    };
    all.sort_by_key(|e| e.sequence_number);
    let last = all.last().map(|e| e.sequence_number);
    let step = |seq: u64| all.iter().any(|e| e.sequence_number == seq);
    if q.from >= q.to {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "from ({}) must be an earlier step than to ({})",
                q.from, q.to
            ),
        ));
    }
    for seq in [q.from, q.to] {
        if !step(seq) {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "no step {seq} on branch '{branch_ref}' (its steps run to {})",
                    last.map_or("none".to_string(), |s| s.to_string())
                ),
            ));
        }
    }
    let before: Vec<_> = all
        .iter()
        .filter(|e| e.sequence_number <= q.from)
        .cloned()
        .collect();
    let after: Vec<_> = all
        .iter()
        .filter(|e| e.sequence_number <= q.to)
        .cloned()
        .collect();
    let n = q.n.unwrap_or(24);
    let (from, to) = (q.from, q.to);

    let frames = state.frames.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (mut a, out_a, _) = frames.replay(&before);
        let (mut b, out_b, _) = frames.replay(&after);
        for (seq, out) in [(from, &out_a), (to, &out_b)] {
            if out.events_skipped > 0 {
                let why = out
                    .first_failure
                    .as_ref()
                    .map(|f| format!("{f:?}"))
                    .unwrap_or_default();
                return Err(format!(
                    "step {seq} does not rebuild cleanly ({} event(s) refused on replay: {why}); \
                     the state is not what the history says, so it is not compared",
                    out.events_skipped
                ));
            }
        }
        let change = geometry_engine::queries::change::material_change(&a, &b, n);
        let va = total_volume(&mut a);
        let vb = total_volume(&mut b);
        Ok((change, va, vb))
    })
    .await
    .map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "material change: the comparison failed",
        )
    })?;
    let (change, va, vb) = result.map_err(|why| ApiError::new(ErrorCode::InvalidParameter, why))?;

    let dv = vb - va;
    let h = change.cell;
    let tol = 1e-6 * va.abs().max(vb.abs()) + 1e-9;
    let note = if !change.regions.is_empty() {
        format!("regions located at cell {:.3} mm: their extents and volumes are estimates at that size; the volumes above are exact", h)
    } else if dv.abs() > tol {
        format!("the exact volume changed by {:.3} mm3, but by less than the cell size {:.3} mm: re-ask with a larger n", dv, h)
    } else {
        format!("no difference detected at cell {:.3} mm and no volume change -- a change thinner than the cell would not show", h)
    };
    let pt = |p: geometry_engine::math::Point3| [round3(p.x), round3(p.y), round3(p.z)];
    Ok(Json(serde_json::json!({
        "branch": branch_ref,
        "from": { "seq": from, "volume_mm3": round3(va) },
        "to": { "seq": to, "volume_mm3": round3(vb) },
        "volume_change_mm3": round3(dv),
        "cell_mm": round3(h),
        "regions": change.regions.iter().map(|r| serde_json::json!({
            "kind": match r.kind {
                geometry_engine::queries::change::ChangeKind::Added => "added",
                geometry_engine::queries::change::ChangeKind::Removed => "removed",
            },
            "center": pt(r.center),
            "min": pt(r.min),
            "max": pt(r.max),
            "volume_estimate_mm3": round3(r.volume_estimate),
            "surface": r.surface,
        })).collect::<Vec<_>>(),
        "note": note,
    })))
}

/// One node of the read-only dependency-graph projection.
#[derive(Serialize)]
pub struct DepGraphNode {
    /// Event UUID.
    pub id: String,
    /// Branch sequence number.
    pub sequence_number: u64,
    /// Kernel operation kind (`create_box_3d`, `fillet_edges`, …).
    pub operation_type: String,
}

/// One producer→consumer edge of the dependency-graph projection.
#[derive(Serialize)]
pub struct DepGraphEdge {
    /// Producer event UUID (the dependency).
    pub from: String,
    /// Consumer event UUID (depends on `from`).
    pub to: String,
    /// Whether the dependency is non-substitutable (a hard data requirement).
    pub critical: bool,
}

/// Read-only dependency-graph projection response.
#[derive(Serialize)]
pub struct DependencyGraphResponse {
    /// Every recorded event in the window, as graph nodes.
    pub nodes: Vec<DepGraphNode>,
    /// Producer→consumer edges inferred from recorded entity lineage.
    pub edges: Vec<DepGraphEdge>,
    /// Present only when `rebuild_from` is supplied: the topologically-ordered
    /// downstream events an edit at that event would dirty. This is a
    /// READ-ONLY query — no rebuild is executed (execution is #64 Slice 2,
    /// which appends override events and is founder-gated).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild_plan: Option<Vec<String>>,
}

/// Query string for [`get_dependency_graph`].
#[derive(Deserialize)]
pub struct DependencyGraphQuery {
    /// Optional event UUID to compute a rebuild plan from.
    pub rebuild_from: Option<String>,
}

/// `GET /api/timeline/dependency-graph/{branch_id}` — read-only feature-DAG
/// projection of the branch's recorded operations (#64 Parametric-DAG,
/// Slice 1).
///
/// Unlike `feature-tree` (a single-parent hierarchy for display), this is the
/// full producer→consumer DAG: a multi-operand boolean carries one in-edge per
/// operand, and `?rebuild_from={event_id}` returns the topologically-ordered
/// set of downstream events an edit there would dirty
/// (`DependencyGraph::compute_rebuild_plan`). No geometry is rebuilt — this is
/// purely a query over the immutable event log.
pub async fn get_dependency_graph(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
    Query(query): Query<DependencyGraphQuery>,
) -> Result<Json<DependencyGraphResponse>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let branch_id = resolve_branch_ref(&branch_id)?;

    // The WHOLE branch: a dependency graph of the first N events is a wrong
    // answer, not a page -- every later feature and every edge into it would
    // be missing, and a rebuild plan would omit what an edit really dirties.
    let events = timeline
        .get_branch_events(&branch_id, Some(0), None)
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let graph = timeline_engine::build_dependency_graph(&events);

    let nodes: Vec<DepGraphNode> = events
        .iter()
        .map(|e| DepGraphNode {
            id: e.id.to_string(),
            sequence_number: e.sequence_number,
            operation_type: operation_kind(&e.operation),
        })
        .collect();

    let mut edges: Vec<DepGraphEdge> = Vec::new();
    for event in &events {
        if let Ok(dependents) = graph.get_dependents(event.id) {
            for (to, edge) in dependents {
                edges.push(DepGraphEdge {
                    from: event.id.to_string(),
                    to: to.to_string(),
                    critical: edge.is_critical,
                });
            }
        }
    }

    let rebuild_plan = match query.rebuild_from {
        Some(raw) => {
            let uuid = Uuid::parse_str(&raw).map_err(|_| StatusCode::BAD_REQUEST)?;
            let event_id = EventId(uuid);
            let plan = graph
                .compute_rebuild_plan(event_id)
                .map_err(|_| StatusCode::NOT_FOUND)?;
            Some(plan.into_iter().map(|id| id.to_string()).collect())
        }
        None => None,
    };

    Ok(Json(DependencyGraphResponse {
        nodes,
        edges,
        rebuild_plan,
    }))
}

// ── Lineage map (the timeline read as a lineage DAG) ─────────────────
//
// `timeline_engine::LineageGraph` is the authority on what derives from
// what: it projects one branch's ordered event slice into an ENTITY-level
// DAG (nodes `"solid:1"` / `"face:20"`, edges input→output per event) and
// refuses a cyclic log with a typed error. The map view needs the same
// truth expressed over EVENTS — one card per operation, connected by the
// entities that actually flowed between them — so this projection turns
// the entity DAG on its side:
//
//   * an event's `inputs` / `outputs` / `deleted` are read from the same
//     two sources `LineageGraph` reads (the `Operation::Generic` wire
//     envelope written by `recorder_bridge::to_timeline_operation`, and
//     the typed `OperationInputs`/`OperationOutputs` channels);
//   * a FLOW edge connects the latest event that produced entity `x`
//     before event `E` to `E`, when `E` consumed `x` — or when `E`
//     re-emitted `x` as its own output (identity-preserving fillet /
//     chamfer / transform keep the same `SolidId`, so the box→fillet→
//     chamfer chain lives entirely in that continuation edge;
//     `LineageGraph` deliberately suppresses the degenerate `x → x`
//     self-edge at the entity level, where it would be a lie);
//   * a RETIRE edge connects a producer of `x` to the event that deleted
//     `x`, so a `delete_solid` (inputs, no outputs) is not silently
//     edgeless.
//
// The two ref readers are a duplicated rule, and duplication is how these
// projections drift apart. `event_refs_reproduce_the_lineage_graph_edges`
// (below) pins them: it asserts, in BOTH directions, that the cross
// product of this module's per-event `inputs × outputs` is exactly the
// edge set `LineageGraph::edges()` attributes to that event. If
// `lineage.rs` changes what it reads, that test goes red. (Same guard
// shape as `regex_copies_agree_across_the_three_packages` further down.)
//
// What this projection deliberately does NOT do: infer that two events
// "belong together" because they share an operation kind, a timestamp, or
// a name. An event that recorded no refs at all is reported `linked:
// false` and the map draws it unattached — an honest "nothing was
// recorded here", never adjacency dressed up as lineage.

/// Default number of events the lineage map reads when the caller does
/// not page explicitly. Deliberately larger than the 100 `get_history` /
/// `feature-tree` default: a map that silently stops at 100 events turns
/// every operation whose producer fell outside the window into a false
/// root. The window is always disclosed on [`LineageWindow`], so a
/// caller can tell "this is the whole branch" from "this is a page".
const DEFAULT_LINEAGE_WINDOW: usize = 500;

/// Kind tag for an entity ref whose type the slice never revealed.
/// Mirrors `lineage::KIND_UNKNOWN` — an honest "we do not know what kind
/// this is", never a guessed kind.
const LINEAGE_KIND_UNKNOWN: &str = "entity";

/// How an entity travelled between two events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineageEdgeKind {
    /// `to` consumed (or re-emitted) the entity `from` produced — the
    /// ordinary "this feature stands on that one" link.
    Flow,
    /// `to` DELETED the entity `from` produced. Drawn distinctly because
    /// it ends a lineage rather than continuing one.
    Retire,
}

/// One event of the lineage map — the map draws exactly one card per node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageMapNode {
    /// Event UUID — the node id every edge endpoint refers to.
    pub id: String,
    /// Branch-local sequence number.
    pub sequence_number: u64,
    /// RFC 3339 timestamp.
    pub timestamp: String,
    /// Kernel operation kind (`create_box_3d`, `boolean_operation`, …).
    pub operation_type: String,
    /// Display name of the author.
    pub author: String,
    /// `"user"` | `"ai"` | `"system"`.
    pub author_kind: String,
    /// Canonical `"kind:id"` refs this event consumed. Sorted, deduplicated.
    pub inputs: Vec<String>,
    /// Canonical refs this event produced. Sorted, deduplicated.
    pub outputs: Vec<String>,
    /// Canonical refs this event deleted. Sorted, deduplicated.
    pub deleted: Vec<String>,
    /// `false` exactly when the event recorded NO entity refs at all —
    /// nothing consumed, nothing produced, nothing deleted (checkpoints,
    /// parameter binds, session events). Such a node is drawn unattached
    /// and says so; it is never quietly chained to its neighbour.
    ///
    /// Note this is NOT the same as "has no inputs": a `create_box_3d`
    /// is a constructive ROOT — `linked: true`, `inputs: []` — and the
    /// map must render the two differently.
    pub linked: bool,
}

/// One producer→consumer edge between two events, naming the entity that
/// actually flowed. `via` is what makes a join readable: a boolean's two
/// in-edges are labelled with the operand each one carried.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LineageMapEdge {
    /// Producer event UUID.
    pub from: String,
    /// Consumer (or deleting) event UUID.
    pub to: String,
    /// The canonical entity ref that travelled between them.
    pub via: String,
    /// Flow or retire.
    pub kind: LineageEdgeKind,
}

/// The slice of branch history this map covers — always disclosed, so a
/// paged read is never mistaken for the whole branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageWindow {
    /// First sequence number requested.
    pub start: u64,
    /// Page size requested.
    pub limit: usize,
    /// Events actually returned.
    pub returned: usize,
    /// `true` when the page filled up — there may be more history, and
    /// producers outside the window are NOT represented, so some nodes
    /// may appear as roots that are not.
    pub truncated: bool,
}

/// `GET /api/timeline/lineage/{branch_id}` success body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageMapResponse {
    /// Branch label (`"main"` or the branch UUID).
    pub branch: String,
    /// One node per event in the window, in (sequence, event id) order.
    pub nodes: Vec<LineageMapNode>,
    /// Deduplicated edges, in (from, to, via, kind) order.
    pub edges: Vec<LineageMapEdge>,
    /// Distinct entities the underlying [`LineageGraph`] saw in this
    /// window — the size of the entity DAG behind the event view.
    pub entity_count: usize,
    /// The history slice this map covers.
    pub window: LineageWindow,
}

/// The three ref channels of one event, sorted and deduplicated.
#[derive(Debug, Default, Clone, PartialEq)]
struct EventRefs {
    inputs: Vec<String>,
    outputs: Vec<String>,
    deleted: Vec<String>,
}

/// Canonical wire refs under `key` in a `Operation::Generic` envelope.
/// Non-arrays and non-string entries are ignored — total over whatever
/// the envelope actually carries, exactly like `lineage::wire_refs`.
fn lineage_wire_refs(parameters: &serde_json::Value, key: &str) -> Vec<String> {
    parameters
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Read one event's `(inputs, outputs, deleted)` ref sets from the same
/// two sources [`LineageGraph`] reads.
///
/// Ref RENDERING is not re-implemented here: `timeline_engine::kernel_ref`
/// owns the kind vocabulary and the `"<kind>:<id>"` form, and this reads
/// through it (`render_ref` / `render_bare` / `wire_tag`) exactly as
/// `lineage.rs` does, so a typed ref and the wire ref it came from can
/// never disagree about what to call a kind.
///
/// `kinds` accumulates `uuid → kind` across the slice in sequence order
/// (first typed sighting wins) so a bare `EntityId` on the untyped
/// `modified` / `deleted` channels — one whose kind is not recoverable
/// from the id itself — can still be rendered with the kind an earlier
/// typed sighting revealed. Call it once per event, in (sequence, event
/// id) order.
fn event_refs(ev: &TimelineEvent, kinds: &mut HashMap<EntityId, &'static str>) -> EventRefs {
    use std::collections::BTreeSet;
    use timeline_engine::kernel_ref;

    for r in ev
        .inputs
        .required_entities
        .iter()
        .chain(ev.inputs.optional_entities.iter())
    {
        kinds
            .entry(r.id)
            .or_insert(kernel_ref::wire_tag(r.expected_type));
    }
    for c in &ev.outputs.created {
        kinds
            .entry(c.id)
            .or_insert(kernel_ref::wire_tag(c.entity_type));
    }
    let resolved = |id: EntityId, kinds: &HashMap<EntityId, &'static str>| -> String {
        // A kernel ref carries its own kind inside the id; only when it
        // does not do we fall back to the learned kind, then to the
        // honest "entity" tag.
        kernel_ref::render_bare(id).unwrap_or_else(|| {
            format!(
                "{}:{}",
                kinds.get(&id).copied().unwrap_or(LINEAGE_KIND_UNKNOWN),
                id
            )
        })
    };

    let mut inputs: BTreeSet<String> = BTreeSet::new();
    let mut outputs: BTreeSet<String> = BTreeSet::new();
    let mut deleted: BTreeSet<String> = BTreeSet::new();

    if let Operation::Generic { parameters, .. } = &ev.operation {
        inputs.extend(lineage_wire_refs(parameters, "inputs"));
        outputs.extend(lineage_wire_refs(parameters, "outputs"));
        deleted.extend(lineage_wire_refs(parameters, "deleted"));
    }
    for r in ev
        .inputs
        .required_entities
        .iter()
        .chain(ev.inputs.optional_entities.iter())
    {
        inputs.insert(kernel_ref::render_ref(r.expected_type, r.id));
    }
    for c in &ev.outputs.created {
        outputs.insert(kernel_ref::render_ref(c.entity_type, c.id));
    }
    // A modified entity depended on its prior state AND continues to
    // exist: it participates on both channels (`lineage.rs` does the
    // same, then drops the degenerate self-edge).
    for m in &ev.outputs.modified {
        let r = resolved(*m, kinds);
        inputs.insert(r.clone());
        outputs.insert(r);
    }
    for d in &ev.outputs.deleted {
        deleted.insert(resolved(*d, kinds));
    }

    EventRefs {
        inputs: inputs.into_iter().collect(),
        outputs: outputs.into_iter().collect(),
        deleted: deleted.into_iter().collect(),
    }
}

/// Project one branch's ordered event slice into the event-level lineage
/// map. Pure — no state, no I/O — so the projection is unit-testable
/// without an `AppState`.
///
/// Returns [`LineageError::CycleDetected`] when the underlying entity DAG
/// is cyclic: a refusal, never an empty graph. (A cycle means an entity
/// id was re-used as both an ancestor and a descendant of itself; the
/// map would draw an arrow that cannot be true.)
fn lineage_map(
    branch: String,
    events: &[TimelineEvent],
    window: LineageWindow,
) -> Result<LineageMapResponse, timeline_engine::LineageError> {
    use std::collections::{BTreeMap, BTreeSet};

    // The authority runs FIRST: its verdict (acyclic or not) gates the
    // whole response, and its node set is the entity count reported below.
    let graph = LineageGraph::build(events)?;

    // Canonical processing order — identical to `LineageGraph::build`'s,
    // so `kinds` learns types in the same order and the two projections
    // cannot disagree about a bare `EntityId`'s kind.
    let mut order: Vec<usize> = (0..events.len()).collect();
    order.sort_by_key(|&i| (events[i].sequence_number, events[i].id.0.as_u128()));

    let mut kinds: HashMap<EntityId, &'static str> = HashMap::new();
    let mut nodes: Vec<LineageMapNode> = Vec::with_capacity(events.len());
    let mut refs: Vec<EventRefs> = Vec::with_capacity(events.len());
    for &i in &order {
        let ev = &events[i];
        let r = event_refs(ev, &mut kinds);
        nodes.push(LineageMapNode {
            id: ev.id.to_string(),
            sequence_number: ev.sequence_number,
            timestamp: ev.timestamp.to_rfc3339(),
            operation_type: operation_kind(&ev.operation),
            author: author_label(&ev.author),
            author_kind: author_kind(&ev.author),
            linked: !(r.inputs.is_empty() && r.outputs.is_empty() && r.deleted.is_empty()),
            inputs: r.inputs.clone(),
            outputs: r.outputs.clone(),
            deleted: r.deleted.clone(),
        });
        refs.push(r);
    }

    // entity → positions (ascending) of the events that produced it.
    let mut producers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, r) in refs.iter().enumerate() {
        for o in &r.outputs {
            producers.entry(o.as_str()).or_default().push(i);
        }
    }
    let latest_producer_before = |entity: &str, before: usize| -> Option<usize> {
        producers
            .get(entity)
            .and_then(|list| list.iter().rev().find(|&&i| i < before).copied())
    };

    // FLOW — consumption: the entity travelled from its most recent
    // producer into this event.
    let mut flow: BTreeSet<(usize, usize, &str)> = BTreeSet::new();
    for (j, r) in refs.iter().enumerate() {
        for x in &r.inputs {
            if let Some(i) = latest_producer_before(x, j) {
                flow.insert((i, j, x.as_str()));
            }
        }
    }
    // FLOW — continuation: the same entity re-emitted by a later event.
    // This is the only place an identity-preserving op (fillet, chamfer,
    // transform — all `solids.get_mut`, same `SolidId` in and out) shows
    // as a chain, because the entity-level `x → x` edge is suppressed.
    for (x, list) in &producers {
        for pair in list.windows(2) {
            flow.insert((pair[0], pair[1], x));
        }
    }
    // RETIRE — the entity ended here. Deduplicated against FLOW so a
    // boolean that both consumes and deletes its operands draws ONE edge
    // per operand, not two stacked on the same pair.
    let mut retire: BTreeSet<(usize, usize, &str)> = BTreeSet::new();
    for (j, r) in refs.iter().enumerate() {
        for x in &r.deleted {
            if let Some(i) = latest_producer_before(x, j) {
                let key = (i, j, x.as_str());
                if !flow.contains(&key) {
                    retire.insert(key);
                }
            }
        }
    }

    let mut wire: BTreeSet<(usize, usize, &str, LineageEdgeKind)> = BTreeSet::new();
    wire.extend(
        flow.into_iter()
            .map(|(i, j, x)| (i, j, x, LineageEdgeKind::Flow)),
    );
    wire.extend(
        retire
            .into_iter()
            .map(|(i, j, x)| (i, j, x, LineageEdgeKind::Retire)),
    );
    let edges: Vec<LineageMapEdge> = wire
        .into_iter()
        .map(|(i, j, x, kind)| LineageMapEdge {
            from: nodes[i].id.clone(),
            to: nodes[j].id.clone(),
            via: x.to_string(),
            kind,
        })
        .collect();

    Ok(LineageMapResponse {
        branch,
        nodes,
        edges,
        entity_count: graph.nodes().len(),
        window,
    })
}

/// `GET /api/timeline/lineage/{branch_id}?start=&limit=` — the branch's
/// recorded lineage, projected onto its events.
///
/// This is the read behind the timeline MAP view. Nodes are operations,
/// edges are the entities that actually flowed between them, and an
/// operation that recorded no lineage is reported as such
/// (`linked: false`) rather than being chained to whatever happened to
/// run next.
///
/// A cyclic event log is REFUSED with `409 Conflict` and the typed
/// `{"status":"LineageRefused","kind":"CycleDetected", …}` body naming the
/// entities — never a silently empty graph. Note this can fire on
/// geometry a user considers ordinary: a face produced by one operation
/// and consumed by a later one that re-emits the producing solid makes
/// `solid → face` and `face → solid` both true, which is a cycle in the
/// entity DAG. That verdict belongs to `timeline_engine::LineageGraph`;
/// this route surfaces it verbatim instead of drawing a graph it cannot
/// stand behind.
pub async fn get_lineage_graph(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
    Query(page): Query<HistoryQuery>,
) -> Result<Json<LineageMapResponse>, (StatusCode, Json<serde_json::Value>)> {
    // Drain in-flight recorder ops so the map reflects every kernel call
    // the client has issued (same reason `get_history` flushes).
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let resolved = resolve_branch_ref(&branch_id).map_err(|status| {
        (
            status,
            Json(serde_json::json!({
                "status": "LineageRefused",
                "kind": "BranchNotFound",
                "reason": format!("no branch resolves from '{}'", branch_id),
            })),
        )
    })?;

    let start = page.start.unwrap_or(0);
    let limit = page.limit.unwrap_or(DEFAULT_LINEAGE_WINDOW);
    let events = timeline
        .get_branch_events(&resolved, Some(start), Some(limit))
        .map_err(|e| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "status": "LineageRefused",
                    "kind": "BranchNotFound",
                    "reason": e.to_string(),
                })),
            )
        })?;

    let window = LineageWindow {
        start,
        limit,
        returned: events.len(),
        truncated: events.len() >= limit,
    };

    let map = lineage_map(branch_label(resolved), &events, window).map_err(|err| {
        let reason = err.to_string();
        let entities = match err {
            timeline_engine::LineageError::CycleDetected { entities } => entities,
        };
        (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "status": "LineageRefused",
                "kind": "CycleDetected",
                "reason": reason,
                "entities": entities
                    .iter()
                    .map(|e| e.as_str().to_string())
                    .collect::<Vec<String>>(),
            })),
        )
    })?;

    Ok(Json(map))
}

// ── Parameter edit ("mould") on the real timeline ─────────────────
//
// #64 Parametric-DAG, Slices 2-3. A mould is an APPENDED `param.mould`
// override event (Decision A1 — the event-sourcing correcting-event
// pattern); the targeted event is NEVER mutated. On success the branch is
// full-replayed with the override folded in (Decision C1 — the correctness
// oracle) so every downstream feature re-derives, and the live model is
// reconciled to the rebuilt state. Broken-downstream edits surface as a
// TYPED refusal (409), never a silent bad model.

/// Request body for `POST /api/timeline/mould`.
#[derive(Deserialize)]
pub struct MouldRequest {
    /// Session whose live model is reconciled after the edit.
    ///
    /// **Optional (#29).** Omit it — or pass `"main"` / `"active"` / `"live"` —
    /// to reconcile the live/active model on the target branch, addressing the
    /// same live session that `dependency-graph/{branch}` and
    /// `rebuild-certificate/{branch}` do (the branch's stable
    /// [`live_session_id`]). Pass an explicit UUID to reconcile a specific UI
    /// session that carries its own undo/redo position.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Branch to mould; defaults to `main`.
    #[serde(default)]
    pub branch_id: Option<String>,
    /// Target by event UUID + raw parameter key (Slice 2). Mutually
    /// exclusive with `name`.
    #[serde(default)]
    pub target_event_id: Option<String>,
    /// Raw parameter key on the target event (e.g. `"radius"`, `"width"`).
    #[serde(default)]
    pub parameter: Option<String>,
    /// Target by stable parameter NAME (Slice 3) — resolved through the
    /// `param.name` bindings in the log.
    #[serde(default)]
    pub name: Option<String>,
    /// The new dimensional value.
    pub value: f64,
    /// Parameters of the SAME feature that take the same value in the same
    /// edit -- e.g. the second cutter of a bore cut twice. They are trialled
    /// together and appended together: changing one alone would leave the
    /// feature split (two almost-coincident cylinders).
    #[serde(default)]
    pub linked: Vec<LinkedMould>,
    /// The drawing policy's decision that authorized this mould, when a
    /// drawing route made it (`drawing_edit::edit_dimension`). Recorded on
    /// the appended `param.mould` event as its `roshera.policy` facet,
    /// beside (never inside) its `params`. Never read from a request body:
    /// a caller cannot claim a decision.
    #[serde(skip)]
    pub policy: Option<serde_json::Value>,
    /// An approval request a person approved: an agent's mould that changes
    /// a value is refused without one (`authority.agent_value_needs_human`),
    /// and the refusal answers the id of the request it opened. Single use.
    #[serde(default)]
    pub approval_request_id: Option<Uuid>,
}

/// One linked member of a mould: an event and its parameter.
#[derive(Debug, Clone, Deserialize)]
pub struct LinkedMould {
    pub target_event_id: String,
    pub parameter: String,
}

/// Compact per-solid summary of the rebuilt scene returned by a mould.
#[derive(Serialize)]
pub struct MouldObjectSummary {
    pub id: String,
    pub name: String,
    pub triangles: usize,
}

/// Extract the recorded parameter payload of a `Operation::Generic` event.
fn generic_parameters(op: &Operation) -> Option<&serde_json::Value> {
    match op {
        Operation::Generic { parameters, .. } => Some(parameters),
        _ => None,
    }
}

/// The parameters of `op` a mould or a name binding may aim at: a generic
/// step's, except a part-graph target event's. A target's sizes are
/// requirements -- changed by an amendment with its reason -- and replay
/// applies target events as no-ops, so a mould of one would be recorded and
/// answered "applied" while changing nothing. The same rule
/// `timeline_engine::dimension_drive::editable_parameters` offers sizes by.
fn mouldable_parameters(op: &Operation) -> Option<&serde_json::Value> {
    match op {
        Operation::Generic { command_type, .. }
            if timeline_engine::is_part_graph_kind(command_type) =>
        {
            None
        }
        other => generic_parameters(other),
    }
}

/// Tessellate the solids of a rebuilt model into compact summaries.
fn summarize_solids(model: &BRepModel) -> Vec<MouldObjectSummary> {
    let tess = geometry_engine::tessellation::TessellationParams::default();
    let mut out = Vec::new();
    for (solid_id, solid) in model.solids.iter() {
        let mesh = geometry_engine::tessellation::tessellate_solid(solid, model, &tess);
        if mesh.triangles.is_empty() {
            continue;
        }
        out.push(MouldObjectSummary {
            id: format!("solid:{}", solid_id),
            name: format!("solid {}", solid_id),
            triangles: mesh.triangles.len(),
        });
    }
    out
}

/// `GET /api/timeline/parameters/{branch_id}` -- every size an edit can
/// change in the branch's applied history (undone steps left out), each
/// with the step it belongs to, its value NOW (edits applied) and whether it
/// was edited. The app's feature edit panel reads it; a value is changed
/// with `POST /api/timeline/mould` on the listed `event_id` + `key`.
pub async fn get_editable_parameters(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let branch_id = resolve_branch_ref(&branch_id)?;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let applied = timeline
            .applied_count(&branch_id)
            .map_err(|_| StatusCode::NOT_FOUND)? as usize;
        all.truncate(applied);
        all
    };
    let parameters = timeline_engine::dimension_drive::editable_parameters(&events);
    Ok(Json(serde_json::json!({ "parameters": parameters })))
}

/// The target a mould names, resolved on the branch's history: (sequence,
/// event id, parameter key, its value now). `None` when it does not resolve
/// or is not an editable size -- the mould then refuses it typed, with
/// nothing changed, so there is no change for the policy to judge.
fn mould_target(
    events: &[TimelineEvent],
    request: &MouldRequest,
) -> Option<(u64, Uuid, String, f64, String)> {
    let (sequence, parameter) = match request.name.as_deref() {
        Some(name) => NameBindings::collect(events).resolve(name)?,
        None => {
            let id = Uuid::parse_str(request.target_event_id.as_deref()?).ok()?;
            let e = events.iter().find(|e| e.id.0 == id)?;
            (e.sequence_number, request.parameter.clone()?)
        }
    };
    let now = timeline_engine::dimension_drive::editable_parameters(events)
        .into_iter()
        .find(|p| p.sequence == sequence && p.key == parameter)?;
    Some((sequence, now.event_id, parameter, now.value, now.command))
}

/// `POST /api/timeline/mould` -- the ROUTE: the drawing policy decides
/// (`mould`) before [`mould_parameter`] commits.
///
/// Changing a part's value is a person's decision: an agent's mould that
/// moves the value (the history's current value of the parameter differs
/// from the one asked for) is refused (`authority.agent_value_needs_human`)
/// unless it presents `approval_request_id`, a request a person approved
/// for exactly this parameter and value. The refusal opens that request
/// (`approval.requested`) and answers its id; the retry spends it
/// (`approval.used`); every refusal is recorded `policy.denied`. The
/// decision rides the `param.mould` event's `roshera.policy` facet. A mould
/// whose target does not resolve is passed through to the mould's own typed
/// refusal (nothing changes).
pub async fn mould_route(
    State(state): State<AppState>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(mut request): Json<MouldRequest>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let principal = crate::policy::Principal::of_request(auth.as_deref(), &headers);
    // A branch reference that does not parse changes nothing: the mould
    // answers it (400) as it always has.
    let branch_ref = request
        .branch_id
        .clone()
        .unwrap_or_else(|| "main".to_string());
    let Ok(branch_id) = resolve_branch_ref(&branch_ref) else {
        return mould_parameter(State(state), Json(request))
            .await
            .into_response();
    };
    let _ = state.timeline_recorder.settle().await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .unwrap_or_default();
        all.sort_by_key(|e| e.sequence_number);
        all
    };
    let mut grant = None;
    if let Some((sequence, event_id, parameter, current, command)) = mould_target(&events, &request)
    {
        // The linked set is the SERVER's (rules audit B1): the members of
        // the same feature, as the dimension drive groups them. A caller's
        // `linked` that names anything else is refused -- one approval of one
        // parameter never moves a parameter it did not name.
        let derived =
            timeline_engine::dimension_drive::linked_parameters(&events, sequence, &parameter);
        let as_set = |v: &mut Vec<(String, String)>| {
            v.sort();
            v.dedup();
        };
        let mut asked: Vec<(String, String)> = request
            .linked
            .iter()
            .map(|l| (l.target_event_id.trim().to_lowercase(), l.parameter.clone()))
            .collect();
        let mut feature: Vec<(String, String)> = derived
            .iter()
            .map(|l| (l.target_event_id.to_string(), l.parameter.clone()))
            .collect();
        as_set(&mut asked);
        as_set(&mut feature);
        if !asked.is_empty() && asked != feature {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "status": "MouldRejected",
                    "kind": "LinkedSetMismatch",
                    "reason": "the parameters that move with this one are the feature's, as the \
                               server derives them; the request named others, so nothing was \
                               changed",
                    "asked": asked,
                    "feature": derived,
                })),
            )
                .into_response();
        }
        request.linked = derived
            .iter()
            .map(|l| LinkedMould {
                target_event_id: l.target_event_id.to_string(),
                parameter: l.parameter.clone(),
            })
            .collect();
        let moves = |now: f64| (request.value - now).abs() > 1e-9 * now.abs().max(1.0);
        let changes_value = moves(current) || derived.iter().any(|l| moves(l.value));
        let branch = if branch_id == BranchId::main() {
            "main".to_string()
        } else {
            branch_id.0.to_string()
        };
        let from = crate::policy::approvals::compact_number(current);
        let to = crate::policy::approvals::compact_number(request.value);
        let decided = crate::policy::approvals::decide_value_change(
            &state,
            &principal,
            crate::policy::approvals::ValueChange {
                action: crate::policy::DrawingAction::Mould,
                binding: crate::policy::approvals::Binding::Parameter {
                    branch,
                    target_event_id: event_id,
                    parameter: parameter.clone(),
                },
                value: request.value,
                changes_value,
                summary: if derived.is_empty() {
                    format!("{command} {parameter} from {from} to {to} (history step {sequence})")
                } else {
                    format!(
                        "{command} {parameter} from {from} to {to} (history step {sequence}), \
                         with the {} parameter(s) of the same feature",
                        derived.len()
                    )
                },
                change: Some(crate::policy::approvals::Change {
                    from,
                    to,
                    unit: None,
                }),
                approval_id: None,
                approval_request_id: request.approval_request_id,
            },
        )
        .await;
        let g = match decided {
            Ok(g) => g,
            Err(refusal) => return refusal.into_response(),
        };
        request.policy = Some(g.decision.facet());
        grant = Some(g);
    }
    match mould_parameter(State(state.clone()), Json(request)).await {
        Ok((status, Json(mut body))) => {
            if let (Some(g), Some(map)) = (&grant, body.as_object_mut()) {
                // The decision that let it through (audit S5).
                map.insert("policy".to_string(), g.decision.facet());
            }
            if status == StatusCode::OK {
                if let Some(g) = grant {
                    g.used(&state, serde_json::json!({ "override_event_id": body["override_event_id"].clone() }));
                }
            }
            (status, Json(body)).into_response()
        }
        // The mould's own refusal; an approval held for it is released.
        Err(status) => status.into_response(),
    }
}

/// `POST /api/timeline/mould` — edit a recorded parameter and re-derive
/// (#64 Parametric-DAG, Slices 2-3). The route is [`mould_route`], which
/// authorizes first; a drawing route that already decided
/// (`drawing_edit::edit_dimension`) calls this directly with its decision.
///
/// The edit is applied by APPENDING a `param.mould` override event and
/// full-replaying the branch with the override folded in — the original
/// event is never mutated (append-only preserved). Before appending, the
/// edit is trialled on a scratch model: if it breaks a downstream feature
/// (an op that no longer rebuilds) or yields an unsound solid, the mould is
/// REFUSED with a typed verdict and nothing is appended. On success the live
/// model is reconciled to the rebuilt state.
pub async fn mould_parameter(
    State(state): State<AppState>,
    Json(request): Json<MouldRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let started = std::time::Instant::now();
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    // #29 — resolve the session whose live model is reconciled. When the caller
    // omits `session_id` (or passes "main"/"active"/"live") the mould addresses
    // the branch's stable live session, so a part built purely through the live
    // geometry tools is mouldable end-to-end without discovering a session UUID.
    let (session_uuid, session_is_live) =
        resolve_reconcile_session(request.session_id.as_deref(), &branch_id)?;

    // Snapshot the branch log (drained), sorted by sequence.
    let _ = state.timeline_recorder.settle().await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };

    // ── Resolve the target (target_sequence, parameter) ──────────────
    let (target_sequence, target_event_id, parameter) = if let Some(name) = request.name.as_deref()
    {
        // Slice 3: resolve a stable NAME through the param.name bindings.
        match NameBindings::collect(&events).resolve(name) {
            Some((seq, param)) => (seq, None, param),
            None => {
                return Ok((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "status": "MouldRejected",
                        "reason": format!("parameter name '{}' does not resolve to any bound (event, parameter)", name),
                        "kind": "UnknownParameterName",
                        "name": name,
                    })),
                ));
            }
        }
    } else {
        // Slice 2: target by event UUID + raw parameter key.
        let (Some(raw_id), Some(param)) = (
            request.target_event_id.as_deref(),
            request.parameter.as_deref(),
        ) else {
            return Err(StatusCode::BAD_REQUEST);
        };
        let target_uuid = Uuid::parse_str(raw_id).map_err(|_| StatusCode::BAD_REQUEST)?;
        let Some(target) = events.iter().find(|e| e.id.0 == target_uuid) else {
            return Ok((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "status": "MouldRejected",
                    "reason": format!("no event {} on this branch", raw_id),
                    "kind": "UnknownTargetEvent",
                })),
            ));
        };
        (target.sequence_number, Some(target_uuid), param.to_string())
    };

    // ── Validate the parameter is an editable numeric dimension ───────
    let Some(target) = events.iter().find(|e| e.sequence_number == target_sequence) else {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "status": "MouldRejected",
                "reason": format!("target sequence {} not present on branch", target_sequence),
                "kind": "UnknownTargetEvent",
            })),
        ));
    };
    // THE resolver (rules audit B2): a size an edit may change is exactly a
    // size the policy can see -- never a direction component, an id, a GD&T
    // zone or a target's requirement. One rule, so a target the policy
    // cannot resolve is refused here, never committed undecided.
    let params_ok = mouldable_parameters(&target.operation)
        .map(|p| params_have_numeric(p, &parameter))
        .unwrap_or(false)
        && timeline_engine::dimension_drive::is_editable(&events, target_sequence, &parameter);
    if !params_ok {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "status": "MouldRejected",
                "reason": format!(
                    "'{}' is not a numeric dimension of event at sequence {}",
                    parameter, target_sequence
                ),
                "kind": "UnknownParameter",
                "target_sequence": target_sequence,
                "parameter": parameter,
            })),
        ));
    }

    if let Some(reason) = timeline_engine::mould::refused_edit(target, &parameter) {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "status": "MouldRejected",
                "reason": reason,
                "kind": "NotOneSize",
                "target_sequence": target_sequence,
                "parameter": parameter,
            })),
        ));
    }

    // ── Honesty pre-check: CERTIFY the edit on a scratch model ────────
    // Build the candidate log (current events + the proposed override) and a
    // baseline (current events), and certify each rebuild (#64 Slice 5,
    // Decision e). If the override REGRESSES soundness — the baseline certified
    // sound but the candidate does not — the mould is refused with the full
    // typed certificate naming the first broken feature; nothing is appended,
    // honouring append-only and "never a silent bad model". The certificate
    // re-measures `is_sound` from the resulting B-Rep, never asserts it.
    let mut mould_event = TimelineEvent {
        id: EventId::new(),
        sequence_number: events.last().map(|e| e.sequence_number + 1).unwrap_or(0),
        timestamp: chrono::Utc::now(),
        author: Author::System,
        operation: mould_operation(target_sequence, target_event_id, &parameter, request.value),
        inputs: OperationInputs::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    };
    // The decision that authorized it rides the event's facets, beside its
    // params: replay reads `params` only, so the edit itself is unchanged.
    if let (Some(decision), Operation::Generic { parameters, .. }) =
        (&request.policy, &mut mould_event.operation)
    {
        if let Some(envelope) = parameters.as_object_mut() {
            let mut facets = serde_json::Map::new();
            facets.insert(crate::policy::POLICY_FACET.to_string(), decision.clone());
            envelope.insert("facets".to_string(), serde_json::Value::Object(facets));
        }
    }
    // Linked members of the same feature: resolved and validated like the
    // target, appended right after it.
    let mut linked_events: Vec<TimelineEvent> = Vec::new();
    for (k, link) in request.linked.iter().enumerate() {
        let resolved = Uuid::parse_str(&link.target_event_id)
            .ok()
            .and_then(|u| events.iter().find(|e| e.id.0 == u).map(|e| (u, e)));
        let Some((link_uuid, link_event)) = resolved else {
            return Ok((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "status": "MouldRejected",
                    "reason": format!("no linked event {} on this branch", link.target_event_id),
                    "kind": "UnknownTargetEvent",
                })),
            ));
        };
        let numeric = mouldable_parameters(&link_event.operation)
            .map(|p| params_have_numeric(p, &link.parameter))
            .unwrap_or(false)
            && timeline_engine::dimension_drive::is_editable(
                &events,
                link_event.sequence_number,
                &link.parameter,
            );
        if !numeric {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "status": "MouldRejected",
                    "reason": format!(
                        "linked '{}' is not a numeric dimension of event at sequence {}",
                        link.parameter, link_event.sequence_number
                    ),
                    "kind": "UnknownParameter",
                })),
            ));
        }
        linked_events.push(TimelineEvent {
            id: EventId::new(),
            sequence_number: mould_event.sequence_number + 1 + k as u64,
            timestamp: chrono::Utc::now(),
            author: Author::System,
            operation: mould_operation(
                link_event.sequence_number,
                Some(link_uuid),
                &link.parameter,
                request.value,
            ),
            inputs: OperationInputs::default(),
            outputs: Default::default(),
            metadata: EventMetadata::default(),
        });
    }
    let mut candidate_events = events.clone();
    candidate_events.push(mould_event.clone());
    candidate_events.extend(linked_events.iter().cloned());

    // ── Pre-flight: the append cannot be undone ───────────────────────
    // Refuse — nothing appended — when a replay the mould depends on would be
    // refused by the shared guard (Task 68's boundaries): the candidate
    // history (it feeds the reported objects and certificate, and is what
    // the live session replays), and, for an explicit UI session, that
    // session's own branch and pointer (which need not be `branch_id`). An
    // explicit session with no position yet is planted AFTER the append at
    // the recording branch's head, so its replay is that branch's whole
    // history (the candidate history when that branch is `branch_id`).
    let preflight = {
        let timeline = state.timeline.read().await;
        let unreadable = |e: TimelineError| {
            let error = ApiError::new(
                ErrorCode::Internal,
                format!("the history the mould replays could not be read: {e}"),
            );
            (
                error.code.status(),
                Json(serde_json::to_value(&error).unwrap_or_default()),
            )
        };
        let mut found = match timeline.replay_boundary(&branch_id, &candidate_events) {
            Ok(b) => b.map(|b| (branch_id, b)),
            Err(e) => return Ok(unreadable(e)),
        };
        if found.is_none() && !session_is_live {
            let (replay_branch, limit) = match timeline.get_session_position(session_uuid) {
                Some(position) => (
                    position.branch_id,
                    usize::try_from(position.event_index).unwrap_or(usize::MAX),
                ),
                None => (state.timeline_recorder.branch_id(), usize::MAX),
            };
            if replay_branch != branch_id || limit < candidate_events.len() {
                let mut history = timeline
                    .get_branch_events(&replay_branch, None, None)
                    .unwrap_or_default();
                history.sort_by_key(|e| e.sequence_number);
                history.truncate(limit);
                found = match timeline.replay_boundary(&replay_branch, &history) {
                    Ok(b) => b.map(|b| (replay_branch, b)),
                    Err(e) => return Ok(unreadable(e)),
                };
            }
        }
        found
    };
    if let Some((refused_branch, boundary)) = preflight {
        let refusal = branch_replay_refused(
            refused_branch,
            Some(boundary.sequence),
            &boundary.kind,
            &boundary.reason,
            state.timeline_recorder.branch_id(),
        );
        return Ok((
            refusal.code.status(),
            Json(serde_json::to_value(&refusal).unwrap_or_default()),
        ));
    }

    // The baseline's soundness, geometry only, through the frame cache (the
    // current history is usually already shot). The candidate is certified
    // in full -- per-feature verdicts -- but without re-deriving sheets: they
    // are rebuilt from history after the live reconcile (`drawing_history`),
    // edits included. Both used to re-derive every sheet: seconds per edit.
    let checks_from = started.elapsed();
    let base_sound = {
        let frames = std::sync::Arc::clone(&state.frames);
        let ev = events.clone();
        tokio::task::spawn_blocking(move || timeline_engine::frames::geometry_sound(&ev, &frames))
            .await
            // A failed check refuses an unsound candidate (the safe side).
            .unwrap_or(true)
    };
    let base_at = started.elapsed();
    // Certified off the async workers; the sheets it derives are left in the
    // sheet cache, so the live rebuild below reuses them.
    let (cand_model, cand_cert) = {
        let frames = std::sync::Arc::clone(&state.frames);
        let ev = candidate_events.clone();
        match tokio::task::spawn_blocking(move || {
            timeline_engine::rebuild_certificate::certify_rebuild_with_frames(
                &ev,
                Some(target_sequence),
                &frames,
            )
        })
        .await
        {
            Ok(r) => r,
            Err(e) => {
                error!(target: "timeline.mould", error = %e, "candidate certification task failed");
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
        }
    };
    let certified_at = started.elapsed();

    // Refuse only a REGRESSION: a sound baseline broken by the edit (a NEW
    // downstream failure, a dangling reference, a collapse, or a self-
    // intersection). If the baseline was already unsound the mould is not the
    // cause and is not blocked here.
    if base_sound && !cand_cert.is_sound() {
        let reason = cand_cert
            .first_break()
            .map(|v| {
                format!(
                    "the edit breaks feature at sequence {} ({}): {}",
                    v.sequence,
                    v.kind,
                    serde_json::to_string(&v.status).unwrap_or_default()
                )
            })
            .unwrap_or_else(|| "the edit produces an unsound model".to_string());
        return Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "status": "MouldRejected",
                "reason": reason,
                "kind": "BrokenDownstream",
                "target_sequence": target_sequence,
                "parameter": parameter,
                "value": request.value,
                "certificate": cand_cert,
            })),
        ));
    }
    let cand_sound = cand_cert.is_sound();

    // ── Commit: append the override at a reserved sequence, reconcile ─
    let mut appended_ids: Vec<EventId> = Vec::new();
    let appended_seq = {
        let timeline = state.timeline.write().await;
        let seq = timeline.reserve_sequence_number();
        mould_event.sequence_number = seq;
        let id = timeline
            .add_operation_reserved(
                mould_event.operation.clone(),
                Author::System,
                branch_id,
                seq,
            )
            .await
            .map_err(|e| {
                error!(target: "timeline.mould", error = %e, "mould append failed");
                StatusCode::INTERNAL_SERVER_ERROR
            })?;
        appended_ids.push(id);
        // The linked members, under the same write lock: no replay can see
        // the feature half-moved.
        for linked in &mut linked_events {
            let lseq = timeline.reserve_sequence_number();
            linked.sequence_number = lseq;
            let id = timeline
                .add_operation_reserved(linked.operation.clone(), Author::System, branch_id, lseq)
                .await
                .map_err(|e| {
                    error!(target: "timeline.mould", error = %e, "linked mould append failed");
                    StatusCode::INTERNAL_SERVER_ERROR
                })?;
            appended_ids.push(id);
        }
        seq
    };
    // Make the edit durable: these appends bypass the recorder's
    // write-through, and a restart used to drop them.
    if let Err(e) = crate::durability::persist_appended(&state, &appended_ids).await {
        error!(target: "timeline.mould", error = %e, "mould not persisted");
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "status": "MouldNotSaved",
                "reason": format!("the edit is applied in memory but could not be saved: {e}"),
                "kind": "NotDurable",
            })),
        ));
    }

    // Advance the session position to include the appended override, then
    // reconcile the live model by replaying the branch (which now folds the
    // mould in automatically — moulds are in-log events).
    //
    // #29 — the live session always reflects the branch head (it has no undo
    // cursor), so its position is FORCED to head; an explicit UI session's
    // existing undo/redo position is respected (ensure-if-absent).
    let seed = if session_is_live {
        force_session_position_at_head(&state, session_uuid, &branch_id).await
    } else {
        ensure_session_position_at_head(&state, session_uuid).await
    };
    if let Err(err) = seed {
        error!(target: "timeline.mould", session = %session_uuid, error = %err, "session seed failed");
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    // The override is appended; if the live model cannot follow it, the
    // answer says so and is never "MouldApplied" over a model that does not
    // hold the reported objects.
    let reconcile_from = started.elapsed();
    let edited: Vec<TimelineEvent> = events
        .iter()
        .filter(|e| e.sequence_number == target_sequence)
        .cloned()
        .collect();
    let touched = parts_in(&state, &edited);
    let (events_applied, events_skipped) = match replay_session_to_model(
        &state,
        session_uuid,
        &touched,
    )
    .await
    {
        Ok(o) => (o.events_applied, o.events_skipped),
        Err(err) => {
            error!(target: "timeline.mould", session = %session_uuid, error = %err, "live reconcile failed");
            return Ok(mutated_but_not_reconciled(
                &state,
                &err,
                serde_json::json!({
                    "operation": "mould",
                    "override_event_id": mould_event.id.to_string(),
                    "override_sequence": appended_seq,
                    "target_sequence": target_sequence,
                    "parameter": parameter,
                    "value": request.value,
                }),
            ));
        }
    };

    // #32: reconcile the drawing registry to the sheets re-derived from the
    // moulded geometry. The sheets were already computed off the model lock
    // (inside `certify_rebuild_with_drawings`); reconciling is DashMap upserts
    // keyed by each drawing's preserved UUID, so a moulded part's sheet updates
    // IN PLACE and every reference (frontend, agents) survives. Only cleanly
    // re-derived sheets are present; a dangling/failed sheet keeps its old slot
    // and is reported in the certificate verdict, never silently wiped.
    //
    // Owner (drawing-ownership fix, 2026-08-16): a UUID that already has a
    // registry slot keeps its EXISTING owner untouched — a mould changes a
    // sheet's CONTENT, never which document/part it belongs to. A UUID with
    // NO existing slot is stamped `ModelKey::Legacy { document_id: <the
    // document this mould just ran against> }` — a STATED decision: this
    // whole route (`mould_parameter`) takes no `X-Roshera-Part-Id` /
    // part-scoping input at all, replaying the CURRENTLY ACTIVE document's
    // own branch/timeline (`state.timeline`), so a drawing surfacing here
    // for the first time can only ever be that document's own.
    // The sheets were rebuilt from history by the live reconcile above
    // (`replay_session_to_model`), edits included.

    // Where a dimension edit spends its time (engineers wait on it).
    tracing::info!(
        target: "timeline.mould",
        events = candidate_events.len(),
        prepare_ms = checks_from.as_millis() as u64,
        baseline_ms = (base_at - checks_from).as_millis() as u64,
        candidate_ms = (certified_at - base_at).as_millis() as u64,
        append_ms = (reconcile_from - certified_at).as_millis() as u64,
        reconcile_ms = (started.elapsed() - reconcile_from).as_millis() as u64,
        total_ms = started.elapsed().as_millis() as u64,
        "mould timings"
    );
    let session_key = session_uuid.to_string();
    let _ = state
        .session_manager
        .broadcast_manager()
        .broadcast_to_session(
            &session_key,
            BroadcastMessage::TimelineUpdate {
                session_id: session_uuid,
                event_id: mould_event.id.to_string(),
                operation: "mould".to_string(),
                user_id: "system".to_string(),
            },
        )
        .await;

    // Summaries come from the trial candidate model (equal to the reconciled
    // state — same events, same deterministic replay).
    let objects = summarize_solids(&cand_model);

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "MouldApplied",
            "override_event_id": mould_event.id.to_string(),
            "override_sequence": appended_seq,
            "target_sequence": target_sequence,
            "parameter": parameter,
            "value": request.value,
            "events_applied": events_applied,
            "events_skipped": events_skipped,
            "is_sound": cand_sound,
            "model_reconciled": true,
            // Append-only: the targeted event is never mutated — this mould is a
            // separate, appended correcting event.
            "original_event_preserved": true,
            "objects": objects,
            // #64 Slice 5: the full honest per-feature rebuild certificate.
            "certificate": cand_cert,
        })),
    ))
}

/// `POST /api/timeline/suppress` body: the steps of ONE feature to delete.
#[derive(Debug, Clone, Deserialize)]
pub struct SuppressRequest {
    /// Session whose live model is reconciled (as for a mould; omit for live).
    #[serde(default)]
    pub session_id: Option<String>,
    /// Branch; defaults to `main`.
    #[serde(default)]
    pub branch_id: Option<String>,
    /// The feature's steps (a chapter's `events`).
    pub target_sequences: Vec<u64>,
}

/// `POST /api/timeline/suppress` -- the ROUTE: the drawing policy decides
/// (`suppress_feature`) first. Deleting a feature changes the part, a
/// person's act: an agent is refused (`authority.agent_part_edit_needs_human`,
/// recorded `policy.denied`), a person goes on to [`suppress_feature`].
pub async fn suppress_route(
    State(state): State<AppState>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<SuppressRequest>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let principal = crate::policy::Principal::of_request(auth.as_deref(), &headers);
    let steps = request
        .target_sequences
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let resource = crate::policy::Resource::Feature {
        branch: request
            .branch_id
            .clone()
            .unwrap_or_else(|| "main".to_string()),
        steps,
    };
    let decision = match crate::policy::authorize(
        &state,
        &principal,
        crate::policy::DrawingAction::SuppressFeature,
        &resource,
        &crate::policy::PartEditFacts {
            logged_in: principal.logged_in,
        },
    ) {
        Ok(d) => d,
        Err(refusal) => return refusal.into_response(),
    };
    with_policy(
        suppress_feature(State(state), Json(request)).await,
        &decision,
    )
}

/// `POST /api/timeline/suppress` -- DELETE a feature (Varun 2026-11-14:
/// "there is no way to delete a feature, only to edit it").
///
/// Like a mould, a delete is an APPENDED correcting step (`param.suppress`,
/// timeline-engine `mould.rs`), never a rewrite: replay skips the feature's
/// steps and the body flows past them; Undo removes the step and the feature
/// returns. It is trialled first exactly as a mould is -- the candidate
/// history certified on a scratch model -- and REFUSED (409, nothing
/// appended) when it would break a sound part: deleting the base a later
/// feature is built on is refused, naming the feature that would break.
pub async fn suppress_feature(
    State(state): State<AppState>,
    Json(request): Json<SuppressRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    let (session_uuid, session_is_live) =
        resolve_reconcile_session(request.session_id.as_deref(), &branch_id)?;
    let _ = state.timeline_recorder.settle().await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };

    // Every target must be a geometry step of this branch, not yet deleted.
    let already = timeline_engine::OverrideSet::collect(&events);
    let refuse = |kind: &str, reason: String| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "status": "DeleteRejected", "kind": kind, "reason": reason })),
        )
    };
    if request.target_sequences.is_empty() {
        return Ok(refuse("NothingToDelete", "no steps named".into()));
    }
    for seq in &request.target_sequences {
        let Some(e) = events.iter().find(|e| e.sequence_number == *seq) else {
            return Ok(refuse(
                "UnknownStep",
                format!("no step {seq} on this branch"),
            ));
        };
        if let Operation::Generic { command_type, .. } = &e.operation {
            if timeline_engine::is_param_meta(command_type) {
                return Ok(refuse(
                    "NotAFeature",
                    format!("step {seq} is an edit, not a feature step"),
                ));
            }
            // A part-graph target event is a requirement: it changes only by
            // an amendment with its reason, never by a delete.
            if timeline_engine::is_part_graph_kind(command_type) {
                return Ok(refuse(
                    "NotAFeature",
                    format!(
                        "step {seq} states the part's target, not a feature step; \
                         a target changes by an amendment with its reason"
                    ),
                ));
            }
        }
        if already.is_suppressed(*seq) {
            return Ok(refuse(
                "AlreadyDeleted",
                format!("step {seq} is already deleted"),
            ));
        }
    }

    let mut targets = request.target_sequences.clone();
    targets.sort_unstable();
    targets.dedup();
    let first_target = targets[0];
    let detail = serde_json::json!({ "target_sequences": targets });
    append_trialled(
        &state,
        branch_id,
        session_uuid,
        session_is_live,
        events,
        suppress_operation(&targets),
        first_target,
        TrialledStep {
            verb: "delete",
            subject: "deleting it",
            rejected: "DeleteRejected",
            applied: "FeatureDeleted",
            not_saved: "DeleteNotSaved",
            detail,
        },
    )
    .await
}

/// How a trialled history step reports itself (delete, resketch ...).
pub(crate) struct TrialledStep<'a> {
    /// The verb for messages and the broadcast ("delete", "resketch").
    pub verb: &'a str,
    /// What breaks, as a sentence subject ("deleting it", "the new sketch").
    pub subject: &'a str,
    /// Status names: refused / applied / applied-but-not-saved.
    pub rejected: &'a str,
    pub applied: &'a str,
    pub not_saved: &'a str,
    /// Fields every reply carries (what was targeted).
    pub detail: serde_json::Value,
}

fn with_detail(mut v: serde_json::Value, detail: &serde_json::Value) -> serde_json::Value {
    if let (Some(o), Some(d)) = (v.as_object_mut(), detail.as_object()) {
        for (k, x) in d {
            o.insert(k.clone(), x.clone());
        }
    }
    v
}

/// Append ONE correcting step (`operation`) to `branch_id` the way an edit
/// is appended: pre-flight replay guard; the candidate history certified on
/// a scratch model; REFUSED (409, nothing appended) when it would break a
/// sound part, naming the feature that breaks; else appended, persisted,
/// and the live model reconciled. Shared by delete and resketch.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn append_trialled(
    state: &AppState,
    branch_id: BranchId,
    session_uuid: Uuid,
    session_is_live: bool,
    events: Vec<TimelineEvent>,
    operation: Operation,
    first_target: u64,
    t: TrialledStep<'_>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let mut appended = TimelineEvent {
        id: EventId::new(),
        sequence_number: events.last().map(|e| e.sequence_number + 1).unwrap_or(0),
        timestamp: chrono::Utc::now(),
        author: Author::System,
        operation,
        inputs: OperationInputs::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    };
    let mut candidate_events = events.clone();
    candidate_events.push(appended.clone());

    // Pre-flight: a history the shared guard would refuse to replay.
    let preflight = {
        let timeline = state.timeline.read().await;
        timeline.replay_boundary(&branch_id, &candidate_events)
    };
    match preflight {
        Ok(Some(boundary)) => {
            let refusal = branch_replay_refused(
                branch_id,
                Some(boundary.sequence),
                &boundary.kind,
                &boundary.reason,
                state.timeline_recorder.branch_id(),
            );
            return Ok((
                refusal.code.status(),
                Json(serde_json::to_value(&refusal).unwrap_or_default()),
            ));
        }
        Ok(None) => {}
        Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    }

    // Trial on a scratch model, as a mould is: refuse a REGRESSION only.
    let base_sound = {
        let frames = std::sync::Arc::clone(&state.frames);
        let ev = events.clone();
        tokio::task::spawn_blocking(move || timeline_engine::frames::geometry_sound(&ev, &frames))
            .await
            .unwrap_or(true)
    };
    let (_cand_model, cand_cert) = {
        let frames = std::sync::Arc::clone(&state.frames);
        let ev = candidate_events.clone();
        match tokio::task::spawn_blocking(move || {
            timeline_engine::rebuild_certificate::certify_rebuild_with_frames(
                &ev,
                Some(first_target),
                &frames,
            )
        })
        .await
        {
            Ok(r) => r,
            Err(e) => {
                error!(target: "timeline.override", error = %e, "candidate certification task failed");
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
        }
    };
    if base_sound && !cand_cert.is_sound() {
        let reason = cand_cert
            .first_break()
            .map(|v| {
                format!(
                    "{} breaks the feature at step {} ({}), which is built on it",
                    t.subject, v.sequence, v.kind
                )
            })
            .unwrap_or_else(|| format!("{} leaves the part unsound", t.subject));
        return Ok((
            StatusCode::CONFLICT,
            Json(with_detail(
                serde_json::json!({
                    "status": t.rejected,
                    "kind": "BrokenDownstream",
                    "reason": reason,
                    "certificate": cand_cert,
                }),
                &t.detail,
            )),
        ));
    }

    // Commit: append the delete, make it durable, reconcile the live model.
    let appended_id = {
        let timeline = state.timeline.write().await;
        let seq = timeline.reserve_sequence_number();
        appended.sequence_number = seq;
        timeline
            .add_operation_reserved(appended.operation.clone(), Author::System, branch_id, seq)
            .await
            .map_err(|e| {
                error!(target: "timeline.override", error = %e, "override append failed");
                StatusCode::INTERNAL_SERVER_ERROR
            })?
    };
    if let Err(e) = crate::durability::persist_appended(state, &[appended_id]).await {
        error!(target: "timeline.override", error = %e, "override not persisted");
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "status": t.not_saved,
                "kind": "NotDurable",
                "reason": format!("the {} is applied in memory but could not be saved: {e}", t.verb),
            })),
        ));
    }
    let seed = if session_is_live {
        force_session_position_at_head(state, session_uuid, &branch_id).await
    } else {
        ensure_session_position_at_head(state, session_uuid).await
    };
    if let Err(err) = seed {
        error!(target: "timeline.override", session = %session_uuid, error = %err, "session seed failed");
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let edited: Vec<TimelineEvent> = events
        .iter()
        .filter(|e| e.sequence_number >= first_target)
        .cloned()
        .collect();
    let touched = parts_in(state, &edited);
    let (events_applied, events_skipped) = match replay_session_to_model(
        state,
        session_uuid,
        &touched,
    )
    .await
    {
        Ok(o) => (o.events_applied, o.events_skipped),
        Err(err) => {
            error!(target: "timeline.override", session = %session_uuid, error = %err, "live reconcile failed");
            return Ok(mutated_but_not_reconciled(
                state,
                &err,
                with_detail(
                    serde_json::json!({
                        "operation": t.verb,
                        "event_id": appended.id.to_string(),
                    }),
                    &t.detail,
                ),
            ));
        }
    };
    let _ = state
        .session_manager
        .broadcast_manager()
        .broadcast_to_session(
            &session_uuid.to_string(),
            BroadcastMessage::TimelineUpdate {
                session_id: session_uuid,
                event_id: appended.id.to_string(),
                operation: t.verb.to_string(),
                user_id: "system".to_string(),
            },
        )
        .await;
    Ok((
        StatusCode::OK,
        Json(with_detail(
            serde_json::json!({
                "status": t.applied,
                "event_id": appended.id.to_string(),
                "sequence": appended.sequence_number,
                "events_applied": events_applied,
                "events_skipped": events_skipped,
                "is_sound": cand_cert.is_sound(),
            }),
            &t.detail,
        )),
    ))
}

/// `POST /api/timeline/sketch/reopen` body: a feature's steps (a chapter's
/// `events`); its sketch step is found among them.
#[derive(Debug, Clone, Deserialize)]
pub struct ReopenSketchRequest {
    pub sequences: Vec<u64>,
    #[serde(default)]
    pub branch_id: Option<String>,
}

/// The sketch step among `sequences`, as the history now reads it (a
/// resketch already applied).
fn sketch_step(
    events: &[TimelineEvent],
    sequences: &[u64],
) -> Option<(u64, String, serde_json::Value)> {
    let overrides = timeline_engine::OverrideSet::collect(events);
    let mut seqs = sequences.to_vec();
    seqs.sort_unstable();
    seqs.into_iter().find_map(|seq| {
        let e = events.iter().find(|e| e.sequence_number == seq)?;
        let effective = overrides.overridden_event(e).unwrap_or_else(|| e.clone());
        let Operation::Generic {
            command_type,
            parameters,
        } = &effective.operation
        else {
            return None;
        };
        // A feature made from a sketch, or a finished sketch of its own.
        if command_type != "sketch_extrude"
            && command_type != "sketch_revolve"
            && command_type != "sketch_create"
        {
            return None;
        }
        let params = parameters.get("params").unwrap_or(parameters).clone();
        Some((seq, command_type.clone(), params))
    })
}

/// The sketch plane of a recorded sketch step: a standard plane when its
/// frame is one, else the frame itself.
fn recorded_plane(params: &serde_json::Value) -> serde_json::Value {
    let v3 = |k: &str| -> Option<[f64; 3]> {
        let a = params.get(k)?.as_array()?;
        Some([
            a.first()?.as_f64()?,
            a.get(1)?.as_f64()?,
            a.get(2)?.as_f64()?,
        ])
    };
    let (Some(o), Some(u), Some(v)) = (v3("origin"), v3("u_axis"), v3("v_axis")) else {
        return serde_json::json!("xy");
    };
    let at_origin = o.iter().all(|c| c.abs() < 1e-12);
    let is = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12);
    if at_origin && is(u, [1.0, 0.0, 0.0]) && is(v, [0.0, 1.0, 0.0]) {
        return serde_json::json!("xy");
    }
    if at_origin && is(u, [1.0, 0.0, 0.0]) && is(v, [0.0, 0.0, 1.0]) {
        return serde_json::json!("xz");
    }
    if at_origin && is(u, [0.0, 1.0, 0.0]) && is(v, [0.0, 0.0, 1.0]) {
        return serde_json::json!("yz");
    }
    serde_json::json!({ "origin": o, "u_axis": u, "v_axis": v })
}

/// `POST /api/timeline/sketch/reopen` -- open a feature's sketch to edit it
/// (Varun 2026-11-14: "no way to edit the sketch"). The sketch is rebuilt
/// from the history (`source`, saved with the feature; a resketch already
/// applied) into a fresh constraint sketch: the same entities, ids and
/// constraints the user drew. A feature whose sketch was never saved (made
/// before sketches were saved with their feature, or not from a sketch) is
/// REFUSED, never handed back as an empty or guessed sketch.
pub async fn reopen_sketch(
    State(state): State<AppState>,
    Json(request): Json<ReopenSketchRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    let _ = state.timeline_recorder.settle().await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };
    let refuse = |kind: &str, reason: &str| {
        Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "status": "ReopenRefused", "kind": kind, "reason": reason })),
        ))
    };
    let Some((seq, command, params)) = sketch_step(&events, &request.sequences) else {
        return refuse("NoSketch", "this feature was not made from a sketch");
    };
    let Some(source) = params.get(timeline_engine::mould::SKETCH_SOURCE_KEY) else {
        return refuse(
            "SketchNotSaved",
            "this feature was made before sketches were saved with their feature; its sketch cannot be reopened",
        );
    };
    let source: geometry_engine::sketch2d::sketch_source::SketchSource =
        match serde_json::from_value(source.clone()) {
            Ok(s) => s,
            Err(e) => {
                return refuse(
                    "SketchUnreadable",
                    &format!("the saved sketch could not be read: {e}"),
                )
            }
        };
    let sketch = match geometry_engine::sketch2d::sketch::Sketch::from_source(
        &source,
        geometry_engine::sketch2d::sketch::SketchAnchor::xy(),
    ) {
        Ok(s) => s,
        Err(e) => {
            return refuse(
                "SketchUnreadable",
                &format!("the saved sketch could not be rebuilt: {e}"),
            )
        }
    };
    // The sketch is paired with a step of the live document's timeline
    // (`target_sequence` below), so the live document owns it: a document
    // switch drops it rather than let a resketch edit the same-numbered
    // step of another document.
    let owner = crate::part_mgr::ModelKey::Legacy {
        document_id: state.active_document.read().await.clone(),
    };
    let id = state.csketches.insert(sketch, owner);
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "csketch_id": id.0,
            "target_sequence": seq,
            "kind": match command.as_str() {
                "sketch_revolve" => "revolve",
                "sketch_create" => "sketch",
                _ => "extrude",
            },
            "plane": recorded_plane(&params),
            "distance": params.get("distance"),
        })),
    ))
}

/// `POST /api/timeline/resketch` body.
#[derive(Debug, Clone, Deserialize)]
pub struct ResketchRequest {
    /// The sketch step of the feature (from `sketch/reopen`).
    pub target_sequence: u64,
    /// The edited sketch.
    pub csketch_id: Uuid,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub branch_id: Option<String>,
}

/// `POST /api/timeline/resketch` -- the ROUTE: the drawing policy decides
/// (`resketch`) first. A new outline changes the part, a person's act: an
/// agent is refused (`authority.agent_part_edit_needs_human`, recorded
/// `policy.denied`), a person goes on to [`resketch_feature`].
pub async fn resketch_route(
    State(state): State<AppState>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<ResketchRequest>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let principal = crate::policy::Principal::of_request(auth.as_deref(), &headers);
    let resource = crate::policy::Resource::Feature {
        branch: request
            .branch_id
            .clone()
            .unwrap_or_else(|| "main".to_string()),
        steps: request.target_sequence.to_string(),
    };
    let decision = match crate::policy::authorize(
        &state,
        &principal,
        crate::policy::DrawingAction::Resketch,
        &resource,
        &crate::policy::PartEditFacts {
            logged_in: principal.logged_in,
        },
    ) {
        Ok(d) => d,
        Err(refusal) => return refusal.into_response(),
    };
    with_policy(
        resketch_feature(State(state), Json(request)).await,
        &decision,
    )
}

/// A history route's answer with the decision that let it through beside
/// its own fields (`policy`, audit S5): the caller is told what was checked
/// and by which rules, not only that it went through.
fn with_policy(
    answer: Result<(StatusCode, Json<serde_json::Value>), StatusCode>,
    decision: &crate::policy::PolicyDecision,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match answer {
        Ok((status, Json(mut body))) => {
            if let Some(map) = body.as_object_mut() {
                map.insert("policy".to_string(), decision.facet());
            }
            (status, Json(body)).into_response()
        }
        Err(status) => status.into_response(),
    }
}

/// The features built from the finished sketch at `sketch_seq` (their
/// `from_sketch`), not deleted, in order -- each with its revolve axis, if
/// it is a revolve.
fn features_built_from(
    events: &[TimelineEvent],
    sketch_seq: u64,
) -> Vec<(u64, Option<([f64; 2], [f64; 2])>)> {
    let overrides = timeline_engine::OverrideSet::collect(events);
    events
        .iter()
        .filter(|e| !overrides.is_suppressed(e.sequence_number))
        .filter_map(|e| {
            let Operation::Generic {
                command_type,
                parameters,
            } = &e.operation
            else {
                return None;
            };
            if command_type != "sketch_extrude" && command_type != "sketch_revolve" {
                return None;
            }
            let p = parameters.get("params").unwrap_or(parameters);
            if p.get("from_sketch").and_then(|v| v.as_u64()) != Some(sketch_seq) {
                return None;
            }
            let v2 = |k: &str| -> Option<[f64; 2]> {
                let a = p.get(k)?.as_array()?;
                Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
            };
            let axis = if command_type == "sketch_revolve" {
                Some((v2("axis_origin")?, v2("axis_direction")?))
            } else {
                None
            };
            Some((e.sequence_number, axis))
        })
        .collect()
}

/// `POST /api/timeline/resketch` -- apply an edited sketch to its feature:
/// the new outline is built with exactly the checks the feature was first
/// built with, then appended as a `param.resketch` step, trialled like an
/// edit and REFUSED (409, nothing appended) when it would break a later
/// feature. Undo takes it back.
pub async fn resketch_feature(
    State(state): State<AppState>,
    Json(request): Json<ResketchRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    let (session_uuid, session_is_live) =
        resolve_reconcile_session(request.session_id.as_deref(), &branch_id)?;
    let _ = state.timeline_recorder.settle().await;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };
    let refuse = |kind: &str, reason: String| {
        Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "status": "SketchRejected", "kind": kind, "reason": reason })),
        ))
    };
    let Some((seq, command, params)) = sketch_step(&events, &[request.target_sequence]) else {
        return refuse(
            "NotASketchFeature",
            format!("step {} is not a sketch feature", request.target_sequence),
        );
    };
    let Some(sketch) = state
        .csketches
        .get(&geometry_engine::sketch2d::SketchId(request.csketch_id))
    else {
        return refuse(
            "UnknownSketch",
            format!("no open sketch {}", request.csketch_id),
        );
    };
    let axis = if command == "sketch_revolve" {
        let v2 = |k: &str| -> Option<[f64; 2]> {
            let a = params.get(k)?.as_array()?;
            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
        };
        match (v2("axis_origin"), v2("axis_direction")) {
            (Some(o), Some(d)) => Some((o, d)),
            _ => return refuse("NoAxis", "the revolve's axis is not recorded".to_string()),
        }
    } else {
        None
    };
    // A finished sketch re-applies to every feature built from it, in the
    // same step (Varun 2026-12-12: "Copy + update on edit").
    let dependents = if command == "sketch_create" {
        features_built_from(&events, seq)
    } else {
        Vec::new()
    };
    let profile_invalid = |e: crate::error_catalog::ApiError| {
        Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "status": "SketchRejected",
                "kind": "ProfileInvalid",
                "reason": e.error, "details": e.details,
            })),
        ))
    };
    let regions = match crate::csketch::feature_regions(&sketch, axis) {
        Ok(r) => r,
        // A sketch of open lines is a sketch too -- unless a feature needs
        // its profile.
        Err(_) if command == "sketch_create" && dependents.is_empty() => serde_json::json!([]),
        Err(e) => return profile_invalid(e),
    };
    let mut also: Vec<(u64, serde_json::Value)> = Vec::with_capacity(dependents.len());
    for (feature, revolve_axis) in &dependents {
        match crate::csketch::feature_regions(&sketch, *revolve_axis) {
            Ok(r) => also.push((*feature, r)),
            Err(e) => return profile_invalid(e),
        }
    }
    let source = serde_json::to_value(sketch.to_source()).unwrap_or_default();
    append_trialled(
        &state,
        branch_id,
        session_uuid,
        session_is_live,
        events,
        timeline_engine::resketch_operation_also(seq, &regions, &source, &also),
        seq,
        TrialledStep {
            verb: "resketch",
            subject: "the new sketch",
            rejected: "SketchRejected",
            applied: "SketchApplied",
            not_saved: "SketchNotSaved",
            detail: serde_json::json!({ "target_sequence": seq }),
        },
    )
    .await
}

/// `GET /api/timeline/rebuild-certificate/{branch_id}` — the honest per-feature
/// rebuild certificate for the branch's CURRENT (moulds folded) state
/// (#64 Parametric-DAG, Slice 5, Decision e).
///
/// Replays the branch, roots the dirty sub-DAG at the earliest active mould
/// target (widest affected set), and returns per-feature verdicts (Rebuilt /
/// Unaffected / Failed / Dangling / Blocked), the dirty sequences, and a
/// re-measured `is_sound` — recomputed from the resulting B-Rep, never asserted.
/// No geometry is committed; this is a query over the immutable log.
pub async fn get_rebuild_certificate(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<RebuildCertificate>, ApiError> {
    let _ = state.timeline_recorder.settle().await;
    let reference = branch_id;
    let branch_id = resolve_branch_ref_typed(&reference)?;
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| branch_has_no_history(&reference))?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };

    // Root the dirty sub-DAG at the earliest active mould target (its downstream
    // set is the widest). No mould → a plain current-state certificate.
    let target = timeline_engine::OverrideSet::collect(&events).min_target_sequence();
    let (_model, cert) = certify_rebuild(&events, target);
    Ok(Json(cert))
}

/// Relative difference in volume or area beyond which the live part and its
/// rebuild are said to differ.
const REBUILD_CHECK_RELATIVE_TOLERANCE: f64 = 1e-9;
/// Absolute difference (mm) in a bounding-box coordinate beyond which the live
/// part and its rebuild are said to differ.
const REBUILD_CHECK_ABSOLUTE_TOLERANCE_MM: f64 = 1e-9;

/// One part measured for [`post_rebuild_check`]: exact volume and area, the
/// world bounding box, its topology counts, and its soundness certificate's
/// verdict. A value the kernel could not measure is `None`, never a guess.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartMeasure {
    pub volume: Option<f64>,
    pub area: Option<f64>,
    pub bbox_min: Option<[f64; 3]>,
    pub bbox_max: Option<[f64; 3]>,
    pub faces: usize,
    pub edges: usize,
    pub vertices: usize,
    pub sound: bool,
}

/// One part of a [`RebuildCheck`]: the live part and its rebuild measured
/// side by side, and every difference in words. `live` is `None` for a part
/// only the rebuild has; `rebuilt` is `None` for a part the recipe does not
/// rebuild.
#[derive(Debug, Clone, Serialize)]
pub struct PartRebuild {
    pub name: String,
    pub live: Option<PartMeasure>,
    pub rebuilt: Option<PartMeasure>,
    pub differences: Vec<String>,
}

/// `POST /api/timeline/rebuild-check/{branch}`: the answer to the Map's
/// "can it be used to rebuild the part" (`roshera-app/src/lib/feature-graph.ts`
/// `RebuildCheck`).
#[derive(Debug, Clone, Serialize)]
pub struct RebuildCheck {
    /// Every part matched and no step of the recipe failed to rebuild.
    pub identical: bool,
    pub parts: Vec<PartRebuild>,
    /// Steps the replay rebuilt.
    pub steps_replayed: u64,
    /// Steps that did not take part: set aside when the document was opened
    /// (durability quarantine), or failed to rebuild now.
    pub steps_set_aside: u64,
    pub elapsed_ms: u64,
}

/// `(steps_total, set_aside_at_open)` of a branch whose applied history has
/// `applied` steps: the steps the durability boot set aside when it opened
/// the document (only the main branch is served at boot) are counted in the
/// total and as set aside. Shared by the Map's summary and the rebuild check,
/// so the two never disagree.
async fn steps_set_aside_at_open(
    state: &AppState,
    branch_id: BranchId,
    applied: u64,
) -> (u64, u64) {
    match &*state.durability_status.read().await {
        crate::durability::DurabilityStatus::Quarantined {
            events_served,
            events_total,
            ..
        } if branch_id == BranchId::main() => {
            let total = (*events_total as u64).max(applied);
            (total, total.saturating_sub(*events_served as u64))
        }
        _ => (applied, 0),
    }
}

/// Measure `solid` of `model` for the rebuild check. Volume and area first
/// (installing their cache clears a cached certificate), then the soundness
/// certificate.
fn measure_part(model: &mut BRepModel, solid: SolidId) -> PartMeasure {
    let volume = model.calculate_solid_volume(solid);
    let area = model.calculate_solid_surface_area(solid);
    let bbox = model.solid_world_bbox(solid);
    let tally = {
        let shared: &BRepModel = model;
        shared
            .solids
            .get(solid)
            .map(|s| geometry_engine::primitives::validation::euler_tally(shared, s))
            .unwrap_or_default()
    };
    let sound = model.certify_solid(solid).is_sound();
    PartMeasure {
        volume,
        area,
        bbox_min: bbox.map(|b| [b.min.x, b.min.y, b.min.z]),
        bbox_max: bbox.map(|b| [b.max.x, b.max.y, b.max.z]),
        faces: tally.faces,
        edges: tally.edges,
        vertices: tally.vertices,
        sound,
    }
}

/// Pair each live solid with the solid its recipe rebuilds. By PERSISTENT id
/// first: a solid's persistent id is seeded from the event that created it
/// and kept by a boolean, so it names the same part in the live model and in
/// any replay of its history -- also after a restart, when the live model is
/// itself a replay and its solid ids are no longer the recorded ones. A solid
/// with no persistent id on either side is paired through the replay's
/// recorded -> rebuilt id remap. What is left unpaired on either side is a
/// part only that side has.
fn pair_rebuilt_parts(
    live: &BRepModel,
    rebuilt: &BRepModel,
    id_remap: &std::collections::HashMap<u64, u64>,
) -> Vec<(Option<SolidId>, Option<SolidId>)> {
    let mut live_ids: Vec<SolidId> = live.solids.iter().map(|(id, _)| id).collect();
    live_ids.sort_unstable();
    let mut taken: std::collections::HashSet<SolidId> = std::collections::HashSet::new();
    let mut pairs = Vec::new();
    for l in live_ids {
        let partner = match live.solid_pid(l) {
            Some(pid) => rebuilt.solid_by_pid(pid),
            None => {
                let r = id_remap.get(&u64::from(l)).copied().unwrap_or(u64::from(l));
                u32::try_from(r)
                    .ok()
                    .filter(|r| rebuilt.solids.get(*r).is_some() && rebuilt.solid_pid(*r).is_none())
            }
        }
        .filter(|r| !taken.contains(r));
        if let Some(r) = partner {
            taken.insert(r);
        }
        pairs.push((Some(l), partner));
    }
    let mut leftover: Vec<SolidId> = rebuilt
        .solids
        .iter()
        .map(|(id, _)| id)
        .filter(|id| !taken.contains(id))
        .collect();
    leftover.sort_unstable();
    pairs.extend(leftover.into_iter().map(|r| (None, Some(r))));
    pairs
}

/// A length or volume as a person reads it: up to four decimals, no
/// trailing zeros past the first.
fn rebuild_number(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0');
    if s.ends_with('.') {
        format!("{s}0")
    } else {
        s.to_string()
    }
}

fn rebuild_point(p: [f64; 3]) -> String {
    format!(
        "({}, {}, {})",
        rebuild_number(p[0]),
        rebuild_number(p[1]),
        rebuild_number(p[2])
    )
}

/// Every way `rebuilt` differs from `live`, in words ("volume 1000.0 →
/// 999.0"). Volume and area differ beyond
/// [`REBUILD_CHECK_RELATIVE_TOLERANCE`], a box coordinate beyond
/// [`REBUILD_CHECK_ABSOLUTE_TOLERANCE_MM`]; counts and soundness must match
/// exactly.
fn rebuild_differences(live: &PartMeasure, rebuilt: &PartMeasure) -> Vec<String> {
    let mut out = Vec::new();
    for (what, a, b) in [
        ("volume", live.volume, rebuilt.volume),
        ("area", live.area, rebuilt.area),
    ] {
        match (a, b) {
            (Some(a), Some(b)) => {
                let scale = a.abs().max(b.abs());
                if (a - b).abs() > REBUILD_CHECK_RELATIVE_TOLERANCE * scale {
                    out.push(format!(
                        "{what} {} → {}",
                        rebuild_number(a),
                        rebuild_number(b)
                    ));
                }
            }
            (Some(_), None) => {
                out.push(format!("{what} could not be measured on the rebuilt part"))
            }
            (None, Some(_)) => out.push(format!("{what} could not be measured on the live part")),
            (None, None) => out.push(format!("{what} could not be measured on either part")),
        }
    }
    for (what, a, b) in [
        ("bounding box min", live.bbox_min, rebuilt.bbox_min),
        ("bounding box max", live.bbox_max, rebuilt.bbox_max),
    ] {
        match (a, b) {
            (Some(a), Some(b)) => {
                if a.iter()
                    .zip(&b)
                    .any(|(x, y)| (x - y).abs() > REBUILD_CHECK_ABSOLUTE_TOLERANCE_MM)
                {
                    out.push(format!(
                        "{what} {} → {}",
                        rebuild_point(a),
                        rebuild_point(b)
                    ));
                }
            }
            (None, None) => {}
            _ => out.push(format!("{what} is known on one part only")),
        }
    }
    for (what, a, b) in [
        ("faces", live.faces, rebuilt.faces),
        ("edges", live.edges, rebuilt.edges),
        ("vertices", live.vertices, rebuilt.vertices),
    ] {
        if a != b {
            out.push(format!("{what} {a} → {b}"));
        }
    }
    if live.sound != rebuilt.sound {
        let word = |s: bool| if s { "sound" } else { "unsound" };
        out.push(format!("{} → {}", word(live.sound), word(rebuilt.sound)));
    }
    out
}

/// `POST /api/timeline/rebuild-check/{branch_id}` -- the Map's "Rebuild &
/// certify" (spec P6; the app called this route before the server had it).
///
/// Replays the branch's applied history into a fresh model (through the frame
/// cache, the same replay the rebuild certificate makes), measures every part
/// of the live model and of the rebuild -- exact volume and area, bounding
/// box, faces / edges / vertices, soundness -- pairs them by persistent id,
/// and names every difference in words. `identical` only when every part
/// matches and no step failed to rebuild. Mutates nothing.
///
/// The live model holds the RECORDING branch's part; another branch's
/// history would be compared with a part it does not describe, so it is
/// refused, typed (`branch_replay_refused`, 409).
pub async fn post_rebuild_check(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<RebuildCheck>, ApiError> {
    let started = std::time::Instant::now();
    let _ = state.timeline_recorder.settle().await;
    let reference = branch_id;
    let branch_id = resolve_branch_ref_typed(&reference)?;
    let recording = state.timeline_recorder.branch_id();
    if branch_id != recording {
        return Err(branch_replay_refused(
            branch_id,
            None,
            "not_the_live_branch",
            "the live model holds the recording branch's part, so this branch's rebuild has \
             nothing to be compared with; switch to the branch first",
            recording,
        ));
    }
    let events = applied_events(&state, &branch_id)
        .await
        .map_err(|_| branch_has_no_history(&reference))?;
    let applied = events.len() as u64;
    let (_, quarantined) = steps_set_aside_at_open(&state, branch_id, applied).await;

    // A copy of the live model, taken under the read lock and measured off
    // it: measuring installs caches, which must not touch the live part.
    let live = {
        let guard = state.model.read().await;
        let mut copy = BRepModel::new();
        geometry_engine::primitives::snapshot::ModelSnapshot::take(&guard).restore(&mut copy);
        copy
    };
    let frames = state.frames.clone();
    let (parts, replayed, broken) = tokio::task::spawn_blocking(move || {
        let mut live = live;
        let (mut rebuilt, cert, id_remap) =
            timeline_engine::rebuild_certificate::certify_rebuild_with_frames_and_remap(
                &events, None, &frames,
            );
        let replayed = cert
            .verdicts
            .iter()
            .filter(|v| {
                matches!(
                    v.status,
                    timeline_engine::FeatureStatus::Rebuilt
                        | timeline_engine::FeatureStatus::Unaffected
                )
            })
            .count() as u64;
        let broken = cert.verdicts.iter().filter(|v| v.status.is_break()).count() as u64;
        let pairs = pair_rebuilt_parts(&live, &rebuilt, &id_remap);
        let mut parts = Vec::with_capacity(pairs.len());
        for (n, (l, r)) in pairs.into_iter().enumerate() {
            let name = l
                .and_then(|id| live.solids.get(id).and_then(|s| s.name.clone()))
                .or_else(|| r.and_then(|id| rebuilt.solids.get(id).and_then(|s| s.name.clone())))
                .unwrap_or_else(|| format!("Part {}", n + 1));
            let live_measure = l.map(|id| measure_part(&mut live, id));
            let rebuilt_measure = r.map(|id| measure_part(&mut rebuilt, id));
            let differences = match (&live_measure, &rebuilt_measure) {
                (Some(a), Some(b)) => rebuild_differences(a, b),
                (Some(_), None) => vec!["the recipe does not rebuild this part".to_string()],
                (None, Some(_)) => {
                    vec!["the recipe rebuilds a part the live model does not have".to_string()]
                }
                (None, None) => Vec::new(),
            };
            parts.push(PartRebuild {
                name,
                live: live_measure,
                rebuilt: rebuilt_measure,
                differences,
            });
        }
        (parts, replayed, broken)
    })
    .await
    .map_err(|e| {
        ApiError::new(
            ErrorCode::Internal,
            format!("the rebuild check could not run: {e}"),
        )
    })?;

    let identical = broken == 0 && parts.iter().all(|p| p.differences.is_empty());
    Ok(Json(RebuildCheck {
        identical,
        parts,
        steps_replayed: replayed,
        steps_set_aside: quarantined + broken,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }))
}

/// `GET /api/timeline/chapters/{branch_id}` — the timeline's rows: the
/// branch's APPLIED history (an undone tail is not part of the part) grouped
/// into engineering features by [`timeline_engine::chapters::chapters`], the
/// way a CAD feature tree reads (Varun 2026-11-13). Each chapter carries:
///
/// * `kind` (the icon key), `name`, `events` (every recorded step in it),
///   `anchor` (the step after which the part shows this feature), and a
///   pattern's `instances`;
/// * `sound` — every step in it re-measured Rebuilt / Unaffected by the
///   frame-backed rebuild certificate; otherwise `refusals` lists each
///   failing step with the kernel's own status and reason;
/// * `author` (`user` / `agent` / `system`, with the agent's model) and the
///   `intent` an agent stated for it, when it stated one.
///
/// A view over the immutable log: nothing is replayed into the live model.
///
/// Kept with the history's frames: every field is a function of this exact
/// history (verdicts, the part each feature ended in, authors, intents), so
/// the response is stored under the history's hash
/// ([`chapters_cache_key`]), like the film strip's pictures, and a history
/// that has not changed is never re-certified. It was, on every request --
/// 41-52 s per call on a document with STEP imports (2026-11-18), during
/// which the app showed its old event row instead of the picture strip.
pub async fn get_chapters(
    State(state): State<AppState>,
    Path(branch_id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let branch_id = resolve_branch_ref(&branch_id)?;
    let events = applied_events(&state, &branch_id).await?;

    let started = std::time::Instant::now();
    let chapters_key = chapters_cache_key(&events, &branch_id);
    if let Some(bytes) = state.frames.presentation(&chapters_key) {
        if let Ok(served) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            tracing::info!(
                target: "timeline.profile",
                total_ms = started.elapsed().as_millis() as u64,
                "chapters: served from the frame cache"
            );
            return Ok(Json(served));
        }
    }
    let frames = state.frames.clone();
    let replayed = events.clone();
    let chapter_list = timeline_engine::chapters::chapters(&events);
    let recorded_parts: Vec<u64> = chapter_list
        .iter()
        .flat_map(|c| std::iter::once(c.part).chain(c.instances.iter().map(|i| i.part)))
        .flatten()
        .collect();
    let (cert, live_part) = tokio::task::spawn_blocking(move || {
        let t = std::time::Instant::now();
        let cert = timeline_engine::rebuild_certificate::certify_rebuild_with_frames(
            &replayed, None, &frames,
        )
        .1;
        let certified_ms = t.elapsed().as_millis() as u64;
        // Each feature's part as the LIVE model numbers it (the replay's id
        // table maps recorded ids to the ids the rebuilt model uses), and
        // only when that part stands now.
        let (model, outcome, stats) = frames.replay(&replayed);
        tracing::info!(
            target: "timeline.profile",
            certified_ms,
            replayed_ms = t.elapsed().as_millis() as u64 - certified_ms,
            events_reused = stats.events_reused,
            events_reexecuted = stats.events_reexecuted,
            "chapters: certificate and replay"
        );
        let live: std::collections::HashMap<u64, u64> = recorded_parts
            .into_iter()
            .filter_map(|rec| {
                let id = outcome.id_remap.get(&rec).copied().unwrap_or(rec);
                let present = u32::try_from(id)
                    .ok()
                    .is_some_and(|sid| model.solids.get(sid).is_some());
                present.then_some((rec, id))
            })
            .collect();
        (cert, live)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let verdict_of: std::collections::HashMap<u64, &timeline_engine::FeatureVerdict> =
        cert.verdicts.iter().map(|v| (v.sequence, v)).collect();
    let event_of: std::collections::HashMap<u64, &TimelineEvent> =
        events.iter().map(|e| (e.sequence_number, e)).collect();

    fn render(
        c: &timeline_engine::chapters::Chapter,
        verdict_of: &std::collections::HashMap<u64, &timeline_engine::FeatureVerdict>,
        event_of: &std::collections::HashMap<u64, &TimelineEvent>,
        live_part: &std::collections::HashMap<u64, u64>,
    ) -> serde_json::Value {
        let refusals: Vec<serde_json::Value> = c
            .events
            .iter()
            .filter_map(|seq| verdict_of.get(seq))
            .filter(|v| {
                !matches!(
                    v.status,
                    timeline_engine::FeatureStatus::Rebuilt
                        | timeline_engine::FeatureStatus::Unaffected
                )
            })
            .map(|v| serde_json::to_value(v).unwrap_or(serde_json::Value::Null))
            .collect();
        let anchor = event_of.get(&c.anchor);
        let author = match anchor.map(|e| &e.author) {
            Some(timeline_engine::Author::User { name, .. }) => {
                serde_json::json!({ "kind": "user", "name": name })
            }
            Some(timeline_engine::Author::AIAgent { model, .. }) => {
                serde_json::json!({ "kind": "agent", "model": model })
            }
            _ => serde_json::json!({ "kind": "system" }),
        };
        let intent = c.events.iter().find_map(|seq| {
            let Operation::Generic { parameters, .. } = &event_of.get(seq)?.operation else {
                return None;
            };
            parameters
                .pointer("/facets/roshera.intent/text")
                .and_then(|t| t.as_str())
                .map(str::to_string)
        });
        serde_json::json!({
            "kind": c.kind,
            "name": c.name,
            "events": c.events,
            "anchor": c.anchor,
            "sound": refusals.is_empty(),
            "refusals": refusals,
            "author": author["kind"],
            "author_detail": author,
            "intent": intent,
            "instances": c.instances.iter().map(|i| render(i, verdict_of, event_of, live_part)).collect::<Vec<_>>(),
            // The part (live kernel solid id) this feature ended up in, when
            // it stands now: the tree nests the feature under it.
            "part": c.part.and_then(|rec| live_part.get(&rec)),
        })
    }

    let chapters: Vec<serde_json::Value> = chapter_list
        .iter()
        .map(|c| render(c, &verdict_of, &event_of, &live_part))
        .collect();
    let served = serde_json::json!({
        "branch": branch_id.to_string(),
        "chapters": chapters,
        "is_sound": cert.is_sound,
    });
    if let Ok(bytes) = serde_json::to_vec(&served) {
        state.frames.store_presentation(chapters_key, bytes);
    }
    tracing::info!(
        target: "timeline.profile",
        total_ms = started.elapsed().as_millis() as u64,
        chapters = served["chapters"].as_array().map_or(0, Vec::len),
        "chapters: certified and kept"
    );
    Ok(Json(served))
}

/// Query for [`get_frame_picture`]: the square image size in pixels
/// (default 256, clamped to 32..=1024).
#[derive(Deserialize)]
pub struct FramePictureQuery {
    #[serde(default)]
    pub size: Option<usize>,
}

/// The branch's APPLIED history in sequence order: every event up to the
/// applied count (an undone tail is not part of the part).
pub(crate) async fn applied_events(
    state: &AppState,
    branch_id: &BranchId,
) -> Result<Vec<TimelineEvent>, StatusCode> {
    let timeline = state.timeline.read().await;
    let mut all = timeline
        .get_branch_events(branch_id, None, None)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    all.sort_by_key(|e| e.sequence_number);
    let applied = timeline
        .applied_count(branch_id)
        .map_err(|_| StatusCode::NOT_FOUND)? as usize;
    all.truncate(applied);
    Ok(all)
}

/// Where a branch's chapters are kept in the frame cache: the history's own
/// hash (any edit, undo or new step changes it) and the branch.
pub(crate) fn chapters_cache_key(events: &[TimelineEvent], branch_id: &BranchId) -> [u8; 32] {
    timeline_engine::frames::FrameCache::presentation_key(
        &timeline_engine::frames::FrameCache::key_of(events),
        &format!("chapters-v1-{branch_id}"),
    )
}

/// Where a branch's feature graph (the timeline Map) is kept: the history's
/// hash and the branch, like its chapters.
pub(crate) fn feature_graph_cache_key(events: &[TimelineEvent], branch_id: &BranchId) -> [u8; 32] {
    timeline_engine::frames::FrameCache::presentation_key(
        &timeline_engine::frames::FrameCache::key_of(events),
        &format!("feature-graph-v1-{branch_id}"),
    )
}

/// `GET /api/timeline/feature-graph/{branch_id}` -- the timeline Map (Varun
/// 2026-11-18: "one look at map should tell everything ... how it was made ..
/// what was agent / what was human ... can it be used to rebuild the part").
///
/// The branch's chapters (`GET /api/timeline/chapters`, its verdicts,
/// authors and intents) with, per feature, its name in words and its sizes as
/// a drawing writes them; `edges` -- which feature each was built on, read off
/// the recorded solid inputs and outputs ([`timeline_engine::feature_graph`]);
/// a `summary` (features, by the agent / by people, steps that rebuild sound
/// out of the total, steps set aside at boot); and the `recipe`, one line per
/// feature in build order. Kept with the history's frames until the history
/// changes; no kernel id appears in its words.
pub async fn get_feature_graph(
    State(state): State<AppState>,
    Path(branch_ref): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let branch_id = resolve_branch_ref(&branch_ref)?;
    let events = applied_events(&state, &branch_id).await?;
    let key = feature_graph_cache_key(&events, &branch_id);
    if let Some(bytes) = state.frames.presentation(&key) {
        if let Ok(served) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            return Ok(Json(served));
        }
    }

    let Json(chapters_json) = get_chapters(State(state.clone()), Path(branch_ref)).await?;
    let chapter_list = timeline_engine::chapters::chapters(&events);
    let params = timeline_engine::dimension_drive::editable_parameters(&events);
    let edges = timeline_engine::feature_graph::feature_edges(&events, &chapter_list);
    let recipe = timeline_engine::feature_graph::recipe(&chapter_list, &edges, &params);
    let by_anchor: std::collections::HashMap<u64, &timeline_engine::chapters::Chapter> =
        chapter_list.iter().map(|c| (c.anchor, c)).collect();

    let mut features: Vec<serde_json::Value> = chapters_json["chapters"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let (mut by_agent, mut by_user, mut steps_sound) = (0u64, 0u64, 0u64);
    for f in &mut features {
        let anchor = f["anchor"].as_u64();
        if let Some(c) = anchor.and_then(|a| by_anchor.get(&a)) {
            f["display_name"] = serde_json::json!(timeline_engine::feature_graph::display_name(c));
            f["sizes"] =
                serde_json::json!(timeline_engine::feature_graph::feature_sizes(c, &params));
        }
        match f["author"].as_str() {
            Some("agent") => by_agent += 1,
            Some("user") => by_user += 1,
            _ => {}
        }
        if f["sound"].as_bool() == Some(true) {
            steps_sound += f["events"].as_array().map_or(0, |e| e.len() as u64);
        }
    }
    // Modelling steps only: a part-graph target event is in no chapter, so it
    // is not a step the Map counts as rebuildable or not.
    let applied = events
        .iter()
        .filter(|e| {
            !matches!(&e.operation, Operation::Generic { command_type, .. }
                if timeline_engine::is_part_graph_kind(command_type))
        })
        .count() as u64;
    let (steps_total, set_aside) = steps_set_aside_at_open(&state, branch_id, applied).await;
    let served = serde_json::json!({
        "branch": branch_id.to_string(),
        "features": features,
        "edges": edges,
        "summary": {
            "features": features.len(),
            "by_agent": by_agent,
            "by_user": by_user,
            "steps_rebuildable": steps_sound,
            "steps_total": steps_total,
            "set_aside": set_aside,
            "branch": branch_id.to_string(),
        },
        "recipe": recipe,
    });
    if let Ok(bytes) = serde_json::to_vec(&served) {
        state.frames.store_presentation(key, bytes);
    }
    Ok(Json(served))
}

/// `GET /api/timeline/frame/{branch_id}/{sequence}/picture` — a picture of
/// the part as it stood right after step `sequence` of the branch's applied
/// history: the film strip's frames (Varun 2026-11-13). The model is the
/// history replayed through the frame cache to that step (cached steps cost
/// nothing), rendered by the kernel's software rasterizer from the fixed
/// isometric view so frames compare, every solid at that step in one image.
/// Served as `image/png`.
///
/// `404` when the applied history has no step `sequence`, or nothing solid
/// stands at that step — never a picture of another step.
pub async fn get_frame_picture(
    State(state): State<AppState>,
    Path((branch_id, sequence)): Path<(String, u64)>,
    Query(q): Query<FramePictureQuery>,
) -> Result<axum::response::Response, StatusCode> {
    use axum::response::IntoResponse;
    use geometry_engine::render::{render_solids_dir_lit, CanonicalView, RenderOptions};

    let _ = state.timeline_recorder.settle().await;
    let branch_id = resolve_branch_ref(&branch_id)?;
    let prefix = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        let applied = timeline
            .applied_count(&branch_id)
            .map_err(|_| StatusCode::NOT_FOUND)? as usize;
        all.truncate(applied);
        let end = all
            .iter()
            .position(|e| e.sequence_number == sequence)
            .ok_or(StatusCode::NOT_FOUND)?;
        all.truncate(end + 1);
        all
    };
    let size = q.size.unwrap_or(256).clamp(32, 1024);
    // Kept with the step's frame, per size: a revisit is a lookup.
    let geometry_key = timeline_engine::frames::FrameCache::key_of(&prefix);
    let pkey = timeline_engine::frames::FrameCache::presentation_key(
        &geometry_key,
        &format!("picture-v2-iso-clear-{size}"),
    );
    if let Some(png) = state.frames.presentation(&pkey) {
        return Ok((
            [
                (axum::http::header::CONTENT_TYPE, "image/png"),
                (axum::http::header::CACHE_CONTROL, "no-store"),
                (
                    axum::http::HeaderName::from_static("x-roshera-frame-cache"),
                    "hit",
                ),
            ],
            png.as_ref().clone(),
        )
            .into_response());
    }
    let frames = state.frames.clone();
    let png = tokio::task::spawn_blocking(move || -> Option<Vec<u8>> {
        let (model, _outcome, _stats) = frames.replay(&prefix);
        let solids: Vec<geometry_engine::primitives::solid::SolidId> =
            model.solids.iter().map(|(id, _)| id).collect();
        if solids.is_empty() {
            return None;
        }
        let opts = RenderOptions {
            width: size,
            height: size,
            view: CanonicalView::Isometric,
            ..Default::default()
        };
        let view = CanonicalView::Isometric;
        // The pictorial key light the drawing's shaded view uses: high and
        // behind-left, so an iso box shows three distinct face shades.
        let key_light = geometry_engine::math::Vector3::new(-0.4, -0.6, 0.8)
            .normalize()
            .ok()?;
        let frame = render_solids_dir_lit(
            &model,
            &solids,
            &[],
            view.direction(),
            view.up_hint(),
            key_light,
            &opts,
        )?;
        // Transparent background: the picture sits on the app's own
        // surface in either theme.
        let png = frame.to_png_transparent().ok()?;
        Some(frames.store_presentation(pkey, png).as_ref().clone())
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "image/png"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (
                axum::http::HeaderName::from_static("x-roshera-frame-cache"),
                "miss",
            ),
        ],
        png,
    )
        .into_response())
}

// ─── Evidence-pack export ───────────────────────────────────────────
//
// One call bundling a document's recorded design history into the
// reviewable-evidence format the AI-training-data industry assembles by
// hand: per-operation record + certificate + measured metrics + the
// agent's notebook, machine-readable.
//
// # Honesty contract (mirrors the rest of the kernel)
//
// The pack REPORTS recorded history — it never fabricates a certificate
// for an operation that carries none, and never recomputes a verdict
// silently:
//   * `operations[].certificate` is read verbatim from the event's
//     metadata via [`EventCertificate::from_metadata`]; absent reads back
//     as `null` with an explicit `certificate_absent_reason`, never a
//     fabricated green.
//   * A live re-measured verdict lives ONLY under the separately-labeled
//     `recomputed` field (a [`RebuildCertificate`] + `recomputed_at`), so
//     a re-measured number can never be mistaken for recorded history.
//   * Quarantined / unreplayable history is surfaced in
//     `manifest.durability` (mirroring [`DurabilityStatus`]), never
//     silently omitted.
//
// Field names are snake_case; every number is a JSON number, not a
// string — a `metrics.json`-shaped bundle.

/// Query string for [`get_evidence_pack`]. Document scope; `branch`
/// selects the recorded history (default `main`), `notebook` selects the
/// blackboard scope (default the document-wide notebook).
#[derive(Deserialize)]
pub struct EvidencePackQuery {
    /// Branch whose recorded operations are bundled. `"main"` or a UUID;
    /// defaults to `main`. Same scoping idiom as `history/{branch_id}` and
    /// `rebuild-certificate/{branch_id}`.
    #[serde(default)]
    pub branch: Option<String>,
    /// Blackboard scope token (`"document"`, `"part:<uuid>"`,
    /// `"assembly:<uuid>"`, a bare part UUID). Defaults to the document
    /// notebook — the document-scope pack's natural home.
    #[serde(default)]
    pub notebook: Option<String>,
}

/// The reviewable-evidence scope this pack was generated for.
#[derive(Serialize)]
pub struct EvidenceScope {
    /// Branch label (`"main"` or a UUID) the operations came from.
    pub branch: String,
    /// Canonical notebook scope key the notebook lines came from.
    pub notebook: String,
}

/// Pack manifest — provenance of the bundle itself.
#[derive(Serialize)]
pub struct EvidenceManifest {
    /// RFC 3339 UTC time the pack was generated.
    pub generated_at: String,
    /// The api-server / kernel package version (compile-time
    /// `CARGO_PKG_VERSION`) — the honest, always-available build stamp.
    pub kernel_version: String,
    /// What this pack covers.
    pub scope: EvidenceScope,
    /// Number of recorded operations bundled.
    pub operation_count: usize,
    /// The durability boot outcome. A quarantined document (an event this
    /// kernel cannot faithfully replay) is reported here — the clean prefix
    /// served + the quarantine boundary + reason — never hidden as if the
    /// history were whole.
    pub durability: DurabilityStatus,
}

/// One recorded operation's evidence row.
#[derive(Serialize)]
pub struct EvidenceOperation {
    /// Branch-local monotonic sequence number.
    pub sequence: u64,
    /// Event UUID.
    pub event_id: String,
    /// Kernel operation kind (`create_box_3d`, `boolean_union`, …).
    pub op_kind: String,
    /// The recorded parameter payload (verbatim recorded truth) — the
    /// `Operation::Generic` parameters, or the full tagged operation for
    /// typed variants.
    pub params: serde_json::Value,
    /// RFC 3339 timestamp the operation was recorded.
    pub timestamp: String,
    /// Display name of the author.
    pub author: String,
    /// Author classification: `"user" | "ai" | "system"`.
    pub author_kind: String,
    /// The certificate AS RECORDED on this event — read from metadata,
    /// NEVER recomputed or invented. `null` when the event carries none.
    pub certificate: Option<EventCertificate>,
    /// Why `certificate` is `null`, present only when it is. An honest
    /// "not certified", never a fabricated verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate_absent_reason: Option<String>,
}

/// One live solid's final-state evidence, with provenance-labeled metrics.
#[derive(Serialize)]
pub struct EvidencePart {
    /// Kernel solid id.
    pub solid_id: u32,
    /// Public UUID, when one is registered for this solid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    /// User-facing name, when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Mass properties WITH their per-quantity exactness provenance labels
    /// (`provenance`, `units`, `method`). `null` for a degenerate solid.
    pub mass_properties: Option<MassPropertiesReport>,
    /// Why `mass_properties` is `null`, present only when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mass_properties_absent_reason: Option<String>,
    /// **P1 enforcement.** Freshness-gated soundness status read through
    /// [`BRepModel::soundness_reading`](geometry_engine::primitives::topology_builder::BRepModel::soundness_reading)
    /// (never recomputed): `"sound"`, `"unsound"`, or `"stale"` when the
    /// part was mutated (or never certified) since its last full
    /// verification. An evidence pack that folded a stale reading into
    /// `sound: true` would be exactly the "laundering a guess as authority"
    /// failure this field exists to prevent.
    pub soundness_status: &'static str,
    /// `Some(bool)` only when `soundness_status` is `"sound"`/`"unsound"`;
    /// `None` (→ JSON `null`) when `"stale"` — a stale reading never reports
    /// a `sound` boolean, fabricated or otherwise.
    pub sound: Option<bool>,
}

/// The document's final geometry state.
#[derive(Serialize)]
pub struct EvidenceFinalState {
    /// Every live solid, ascending by id.
    pub parts: Vec<EvidencePart>,
}

/// A SEPARATELY-LABELED re-measured verdict — recomputed NOW from the
/// immutable log, never conflated with recorded history.
#[derive(Serialize)]
pub struct EvidenceRecompute {
    /// RFC 3339 UTC time the recompute ran.
    pub recomputed_at: String,
    /// Plain-language note that this is a fresh re-measurement, not history.
    pub note: String,
    /// The honest per-feature rebuild certificate (`certify_rebuild`):
    /// Rebuilt/Unaffected/Failed/Dangling/Blocked verdicts + a re-measured
    /// `is_sound`, recomputed from the resulting B-Rep.
    pub rebuild_certificate: RebuildCertificate,
}

/// The full evidence pack — one machine-readable JSON bundle.
#[derive(Serialize)]
pub struct EvidencePack {
    pub manifest: EvidenceManifest,
    pub operations: Vec<EvidenceOperation>,
    pub final_state: EvidenceFinalState,
    /// The agent's notebook — blackboard lines verbatim (id, text, author,
    /// created/updated timestamps).
    pub notebook: Vec<BlackboardLine>,
    pub recomputed: EvidenceRecompute,
}

/// The recorded parameter payload for an operation: the `Operation::Generic`
/// parameters verbatim (the path every live kernel call takes), or the full
/// tagged operation for typed variants.
fn evidence_params(op: &Operation) -> serde_json::Value {
    match generic_parameters(op) {
        Some(params) => params.clone(),
        None => serde_json::to_value(op).unwrap_or(serde_json::Value::Null),
    }
}

/// Human-readable branch label — `"main"` for the trunk, else the UUID.
fn branch_id_label(branch: &BranchId) -> String {
    if branch.is_main() {
        "main".to_string()
    } else {
        branch.to_string()
    }
}

/// `GET /api/evidence-pack` — bundle a document's recorded design history
/// into a single reviewable-evidence JSON pack (document scope;
/// `?branch=` / `?notebook=` optional).
///
/// Authenticated by the global auth layer (`/api/evidence-pack` is not on
/// the public allowlist). The pack REPORTS recorded history: per-operation
/// certificates are read from event metadata (absent → `null` + reason,
/// never fabricated); a re-measured verdict lives only under the labeled
/// `recomputed` field; quarantined history surfaces in `manifest.durability`.
pub async fn get_evidence_pack(
    State(state): State<AppState>,
    Query(query): Query<EvidencePackQuery>,
    headers: axum::http::HeaderMap,
) -> Result<Json<EvidencePack>, StatusCode> {
    let branch_id = match query.branch.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    let notebook_scope = match query.notebook.as_deref() {
        Some(tok) => BlackboardScope::parse(tok).ok_or(StatusCode::BAD_REQUEST)?,
        None => BlackboardScope::Document,
    };

    // Drain in-flight recorder ops so the pack reflects every recorded
    // operation the client has issued, not just those the background
    // worker happened to have drained by the time this request arrived.
    let _ = state.timeline_recorder.settle().await;

    // Recorded history, in sequence order (the immutable event log).
    let events = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        all.sort_by_key(|e| e.sequence_number);
        all
    };

    // Per-operation record. The certificate is read AS RECORDED from the
    // event's metadata; absent reads back as `null` with an explicit reason.
    let operations: Vec<EvidenceOperation> = events
        .iter()
        .map(|event| {
            let certificate = EventCertificate::from_metadata(&event.metadata);
            let certificate_absent_reason = if certificate.is_none() {
                Some(
                    "no certificate is recorded on this event; the pack reports \
                     recorded history and never fabricates one. See the pack's \
                     `recomputed` field for a separately-labeled re-measured verdict."
                        .to_string(),
                )
            } else {
                None
            };
            EvidenceOperation {
                sequence: event.sequence_number,
                event_id: event.id.to_string(),
                op_kind: operation_kind(&event.operation),
                params: evidence_params(&event.operation),
                timestamp: event.timestamp.to_rfc3339(),
                author: author_label(&event.author),
                author_kind: author_kind(&event.author),
                certificate,
                certificate_absent_reason,
            }
        })
        .collect();

    // Final geometry state: every live solid with its mass properties AND
    // their per-quantity exactness provenance labels. `mass_properties_for`
    // is cache-warming (takes `&mut model`), so a write guard is held; a
    // degenerate solid reports `null` + reason, never a fabricated number.
    let parts = {
        let mut model = state.model.write().await;
        let seeds: Vec<(u32, Option<String>)> = model
            .solids
            .iter()
            .map(|(id, solid)| (id, solid.name.clone()))
            .collect();
        // Measure every part in one bounded parallel batch; the per-part
        // `mass_properties_for` below then reads each solid's cache.
        let ids: Vec<u32> = seeds.iter().map(|(id, _)| *id).collect();
        model.calculate_solid_volumes(&ids);
        let mut parts = Vec::with_capacity(seeds.len());
        for (solid_id, name) in seeds {
            let uuid = state.get_uuid(solid_id).map(|u| u.to_string());
            let (mass_properties, mass_properties_absent_reason) =
                match model.mass_properties_for(solid_id) {
                    Some(report) => (Some(report), None),
                    None => (
                        None,
                        Some(
                            "mass properties unavailable: the solid is degenerate or \
                             carries no computable volume."
                                .to_string(),
                        ),
                    ),
                };
            // P1 enforcement: read-only, never recomputes — a stale part
            // reports `"stale"` / `sound: null`, never a fabricated verdict.
            let reading = model.soundness_reading(solid_id);
            let soundness_status = reading.as_ref().map_or("stale", |r| r.status_label());
            let sound = reading
                .as_ref()
                .and_then(|r| (!r.is_stale()).then(|| r.is_sound()));
            parts.push(EvidencePart {
                solid_id,
                uuid,
                name,
                mass_properties,
                mass_properties_absent_reason,
                soundness_status,
                sound,
            });
        }
        parts.sort_by_key(|p| p.solid_id);
        parts
    };

    // The agent's notebook — blackboard lines verbatim (author + timestamps).
    //
    // The default (Document) scope must read through the SAME per-document
    // union `GET /api/blackboard` uses (`BlackboardManager::document_snapshot`)
    // rather than the single-scope `snapshot`: the Blackboard panel shows the
    // Document notebook's own lines UNIONED with every Part-scoped notebook
    // belonging to the document, and an evidence pack that omitted those
    // legacy Part-origin lines would disagree with the surface it is meant to
    // audit. An explicit non-Document scope (`?notebook=part:<id>`) still
    // reads that one notebook directly, unmerged — `document_snapshot` only
    // ever unions Document + Part scopes, so there is nothing to reuse for a
    // scope it was never asked to cover.
    // The notebook half of the pack is per-document state, so it honours the
    // request's own document binding (`X-Roshera-Document`) rather than the
    // process-global cell — otherwise an agent bound to its own document
    // would be handed ANOTHER client's notes as its evidence.
    //
    // Signature note: this handler refuses with a bare `StatusCode`, not the
    // typed `ApiError` every other converted seam returns, so an unknown or
    // undecodable binding collapses to a 404 here. That narrowing is a
    // pre-existing artifact of this one handler's return type; widening it
    // ripples through `evidence_pack_tests` and is deliberately out of
    // scope for this change.
    let evidence_document_id = crate::documents::resolve_document(&state, &headers)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let notebook = if notebook_scope == BlackboardScope::Document {
        state
            .blackboard
            .document_snapshot(&evidence_document_id)
            .await
    } else {
        state
            .blackboard
            .snapshot(&evidence_document_id, &notebook_scope)
            .await
    }
    .lines;

    // A SEPARATE, clearly-labeled re-measured verdict — recomputed NOW from
    // the immutable log via `certify_rebuild`, never conflated with recorded
    // history. Rooted at the earliest active mould target (widest dirty set),
    // matching `get_rebuild_certificate`.
    let target = timeline_engine::OverrideSet::collect(&events).min_target_sequence();
    let (_model, rebuild_certificate) = certify_rebuild(&events, target);
    let recomputed = EvidenceRecompute {
        recomputed_at: chrono::Utc::now().to_rfc3339(),
        note: "Re-measured NOW from the immutable event log — NOT recorded history. \
               Per-feature verdicts (Rebuilt/Unaffected/Failed/Dangling/Blocked) and \
               `is_sound` are recomputed from the resulting B-Rep."
            .to_string(),
        rebuild_certificate,
    };

    let manifest = EvidenceManifest {
        generated_at: chrono::Utc::now().to_rfc3339(),
        kernel_version: env!("CARGO_PKG_VERSION").to_string(),
        scope: EvidenceScope {
            branch: branch_id_label(&branch_id),
            notebook: notebook_scope.key(),
        },
        operation_count: operations.len(),
        durability: state.durability_status.read().await.clone(),
    };

    Ok(Json(EvidencePack {
        manifest,
        operations,
        final_state: EvidenceFinalState { parts },
        notebook,
        recomputed,
    }))
}

/// One addressable timeline session in the `GET /api/timeline/sessions` list.
#[derive(Serialize)]
pub struct TimelineSessionInfo {
    /// The session UUID to pass to `POST /api/timeline/mould` (or omit and pass
    /// the branch — a `live` session is the branch's default).
    pub session_id: String,
    /// The branch this session addresses (`"main"` for the trunk).
    pub branch_id: String,
    /// `"live"` — the branch's default read-model handle, always at head, backing
    /// the live/active model (parts built through the live geometry tools land
    /// here); or `"positioned"` — a real UI/undo session with its own cursor.
    pub kind: String,
    /// Count of applied events this session currently reflects (head for a live
    /// session; the undo cursor for a positioned one).
    pub event_index: u64,
    /// Total events on the branch (head).
    pub branch_event_count: u64,
}

/// `GET /api/timeline/sessions` — enumerate the addressable timeline sessions
/// (#29 — join the live ActiveModel path to an addressable timeline session).
///
/// The kernel's live recording path appends every op straight onto a *branch*
/// without opening a per-session pointer, so a part built purely through the
/// live geometry tools (`create_box` → `boolean` → …) previously left this list
/// empty even though the branch carried a full event log — "sessions is empty
/// while parts exist". This composes:
///   * a **live** session for every branch that has events — the branch's stable
///     [`live_session_id`], always at head — so the live/active part is
///     discoverable and mouldable (address it by omitting `session_id`, by
///     passing `"main"`, or by the listed UUID); and
///   * every **positioned** session actually registered in the timeline (real
///     UI/undo/redo cursors).
///
/// This makes `dependency-graph/{branch}`, `rebuild-certificate/{branch}`, and
/// `mould` all address the SAME live session consistently.
pub async fn list_timeline_sessions(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;

    let mut sessions: Vec<TimelineSessionInfo> = Vec::new();

    // Live sessions: one per branch that has recorded events.
    for branch in timeline.list_branches() {
        let count = match timeline.get_branch_events(&branch, None, None) {
            Ok(events) => events.len() as u64,
            Err(_) => 0,
        };
        if count == 0 {
            continue;
        }
        let branch_label = if branch.is_main() {
            "main".to_string()
        } else {
            branch.to_string()
        };
        sessions.push(TimelineSessionInfo {
            session_id: live_session_id(&branch).to_string(),
            branch_id: branch_label,
            kind: "live".to_string(),
            event_index: count,
            branch_event_count: count,
        });
    }

    // Positioned sessions: real registered undo/redo cursors. Skip any that
    // coincide with a live session id (already listed as `live`).
    let live_ids: std::collections::HashSet<String> =
        sessions.iter().map(|s| s.session_id.clone()).collect();
    for (sid, pos) in timeline.list_session_positions() {
        if live_ids.contains(&sid) {
            continue;
        }
        let branch_label = if pos.branch_id.is_main() {
            "main".to_string()
        } else {
            pos.branch_id.to_string()
        };
        let branch_count = timeline
            .get_branch_events(&pos.branch_id, None, None)
            .map(|e| e.len() as u64)
            .unwrap_or(0);
        sessions.push(TimelineSessionInfo {
            session_id: sid,
            branch_id: branch_label,
            kind: "positioned".to_string(),
            event_index: pos.event_index,
            branch_event_count: branch_count,
        });
    }

    let count = sessions.len();
    Ok(Json(serde_json::json!({
        "sessions": sessions,
        "count": count,
    })))
}

/// Request body for `POST /api/timeline/parameter-name` (#64 Slice 3).
#[derive(Deserialize)]
pub struct BindParameterNameRequest {
    #[serde(default)]
    pub branch_id: Option<String>,
    /// The stable, agent-friendly name to bind (e.g. `"bore_diameter"`).
    pub name: String,
    /// Event UUID whose parameter the name binds to.
    pub target_event_id: String,
    /// The raw numeric parameter key on that event.
    pub parameter: String,
}

/// `POST /api/timeline/parameter-name` — bind a stable NAME to a recorded
/// `(event, parameter)` so a mould can target it by name (#64 Slice 3).
///
/// The binding is an appended `param.name` event (append-only, latest-wins:
/// re-binding a name later supersedes the earlier binding, and both survive
/// replay). The parameter must be an editable numeric dimension of the target
/// event, else the bind is refused with a typed verdict.
pub async fn bind_parameter_name(
    State(state): State<AppState>,
    Json(request): Json<BindParameterNameRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };
    let target_uuid =
        Uuid::parse_str(&request.target_event_id).map_err(|_| StatusCode::BAD_REQUEST)?;

    let _ = state.timeline_recorder.settle().await;
    let (target_sequence, params_ok) = {
        let timeline = state.timeline.read().await;
        let events = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let Some(target) = events.iter().find(|e| e.id.0 == target_uuid) else {
            return Ok((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "status": "BindRejected",
                    "reason": format!("no event {} on this branch", request.target_event_id),
                    "kind": "UnknownTargetEvent",
                })),
            ));
        };
        let ok = mouldable_parameters(&target.operation)
            .map(|p| params_have_numeric(p, &request.parameter))
            .unwrap_or(false);
        (target.sequence_number, ok)
    };

    if !params_ok {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "status": "BindRejected",
                "reason": format!(
                    "'{}' is not a numeric dimension of event {}",
                    request.parameter, request.target_event_id
                ),
                "kind": "UnknownParameter",
            })),
        ));
    }

    let op = name_binding_operation(
        &request.name,
        target_sequence,
        Some(target_uuid),
        &request.parameter,
    );
    let event_id = {
        let timeline = state.timeline.read().await;
        timeline
            .add_operation(op, Author::System, branch_id)
            .await
            .map_err(|e| {
                error!(target: "timeline.mould", error = %e, "name binding append failed");
                StatusCode::INTERNAL_SERVER_ERROR
            })?
    };
    if let Err(e) = crate::durability::persist_appended(&state, &[event_id]).await {
        error!(target: "timeline.mould", error = %e, "name binding not persisted");
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "Bound",
            "binding_event_id": event_id.to_string(),
            "name": request.name,
            "target_sequence": target_sequence,
            "parameter": request.parameter,
        })),
    ))
}

// ─── Checkpoint-name quality floor (REST is the floor beneath all) ──
//
// The MCP tool layer (`GENERIC_CHECKPOINT_NAME` in `roshera-mcp/src/
// gates.ts`) and the frontend picker (`checkpointNameRefusal` in
// `roshera-app/src/lib/timeline-events.ts`) both refuse named-nothing
// checkpoints — but `POST /api/timeline/checkpoint` is the route both
// of them ultimately call, and any client that speaks HTTP directly
// bypasses both. The floor has to live here. The three copies live in
// three different packages (Rust, MCP TypeScript, app TypeScript), so
// they cannot share one constant — instead
// `checkpoint_name_gate_tests::regex_copies_agree_across_the_three_packages`
// embeds both TypeScript sources at compile time and FAILS if any copy's
// pattern text drifts from the consts below. Edit one, and `cargo test
// -p api-server` tells you to edit all three.

/// A generic word, an ordinal, or both — "step 3", "op-2",
/// "checkpoint", "7". A sequence position, not an intent.
/// Pattern text (after the `(?i)`) is byte-identical to the two
/// TypeScript copies — enforced by the parity test named above.
const GENERIC_CHECKPOINT_NAME_PATTERN: &str = r"(?i)^(?:(?:step|op|operation|cut|feature|part|checkpoint|chkpt|cp|test|wip|tmp|temp|misc)[\s\-_#:.]*)?\d*$";

/// A clock or date reading dressed as a name — "Checkpoint 9:59:36 PM",
/// "10:05", "2026-08-01". Slips the generic regex (its tail accepts
/// only a plain ordinal) while carrying even less: every timeline row
/// already shows its own timestamp. This is exactly the shape the UI
/// button used to mint from the system clock.
/// Pattern text is byte-identical to the two TypeScript copies —
/// enforced by the parity test named above.
const CLOCK_CHECKPOINT_NAME_PATTERN: &str = r"(?i)^(?:(?:step|op|operation|checkpoint|chkpt|cp)[\s\-_#:.]*)?\d{1,4}([:\-/.]\d{1,2}){1,2}(\s*(am|pm))?$";

#[allow(clippy::expect_used)]
// Reason: the pattern is a compile-time literal exercised by the
// `checkpoint_name_gate_tests` module below — a non-compiling pattern
// fails the test suite, never a production request.
static GENERIC_CHECKPOINT_NAME: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(GENERIC_CHECKPOINT_NAME_PATTERN)
            .expect("static checkpoint-name regex must compile")
    });

#[allow(clippy::expect_used)]
// Reason: compile-time literal, exercised by the tests below.
static CLOCK_CHECKPOINT_NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(CLOCK_CHECKPOINT_NAME_PATTERN)
        .expect("static checkpoint-name regex must compile")
});

/// Why `name` is not an acceptable checkpoint name, or `None` when it
/// is. A refusal is a typed 422 [`ApiError`] naming the standard (a
/// declared design intent), what was received, and what a passing name
/// looks like — never a bare status code.
pub(crate) fn checkpoint_name_refusal(name: &str) -> Option<ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some(
            ApiError::new(
                ErrorCode::CheckpointNameRejected,
                "checkpoint name is empty — a checkpoint is a declared design \
                 intent, and an unnamed one labels the timeline with nothing",
            )
            .with_hint(
                "Name what a drawing would name: the feature, its governing \
                 dimensions, and where it sits — e.g. 'bolt circle 8 x D18 on \
                 D160 B.C.' or 'M8 clearance holes, close fit, 4x base corners'.",
            )
            .with_details(serde_json::json!({ "rejected_name": "" })),
        );
    }
    if GENERIC_CHECKPOINT_NAME.is_match(trimmed) || CLOCK_CHECKPOINT_NAME.is_match(trimmed) {
        return Some(ApiError::checkpoint_name_rejected(trimmed));
    }
    None
}

/// Typed twin of [`resolve_branch_ref`] for handlers that return
/// [`ApiError`]: a malformed branch reference names what was received
/// and what would fix it, instead of a bodiless 400.
fn resolve_branch_ref_typed(reference: &str) -> Result<BranchId, ApiError> {
    resolve_branch_ref(reference).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("branch reference '{reference}' is neither 'main' nor a branch UUID"),
        )
        .with_hint("Pass 'main' or a branch id from GET /api/branches.")
        .with_details(serde_json::json!({ "parameter": "branch", "received": reference }))
    })
}

/// The typed 404 for a branch the timeline has no events for.
fn branch_has_no_history(reference: &str) -> ApiError {
    ApiError::new(
        ErrorCode::BranchNotFound,
        format!("branch '{reference}' has no history on this timeline"),
    )
    .with_hint("List branches with GET /api/branches; 'main' always exists.")
    .with_details(serde_json::json!({ "branch": reference }))
}

/// The typed 500 for a response this server built but could not serialise.
fn not_serialisable(what: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("the server could not serialise {what}"),
    )
}

/// Checkpoint/tag a specific state
///
/// AUTHORSHIP-A1: this handler previously required `author_id` +
/// `author_name` in the request body — fields the frontend never sent
/// (`Timeline.tsx`'s `handleCheckpoint` posts only `{name}`), so every
/// checkpoint request was rejected by the `Json` extractor before this
/// handler ever ran. Deriving authorship from `AuthInfo` removes the
/// need for those fields entirely, which incidentally makes
/// checkpointing work for the first time.
///
/// Refusals are typed [`ApiError`]s (`checkpoint_name_rejected` 422,
/// `invalid_parameter` 400, `branch_not_found` 404, `internal_error`
/// 500) — this handler used to return bare status codes, so a client
/// could only report "HTTP 500" with no cause.
///
/// On success the created checkpoint is written through to durable
/// storage (`durability::persist_checkpoint`), so the named-intent
/// layer survives a restart exactly as the events it labels do.
pub async fn create_checkpoint(
    State(state): State<AppState>,
    auth_info: AuthInfo,
    Json(request): Json<CreateCheckpointRequest>,
) -> Result<(StatusCode, Json<CheckpointCreatedView>), ApiError> {
    // Name-quality floor first: a named-nothing checkpoint is refused
    // before any state is read, exactly as the MCP gate and the
    // frontend picker refuse it.
    if let Some(refusal) = checkpoint_name_refusal(&request.name) {
        return Err(refusal);
    }
    let name = request.name.trim().to_string();

    // Resolve the target branch — an unknown branch is a typed 404,
    // never a silent checkpoint of `main` in its place.
    let branch = match request.branch.as_deref() {
        Some(b) => resolve_branch_ref_typed(b)?,
        None => BranchId::main(),
    };

    // Drain in-flight recorder ops so the captured event range covers
    // every operation the caller has already issued. The drain is what
    // MAKES the range complete, so a failed drain is a refusal here, not
    // a discarded `Result`: checkpointing over a range that silently
    // omits in-flight work labels the timeline with a lie, and the
    // caller cannot tell.
    if let Err(e) = state.timeline_recorder.flush().await {
        return Err(ApiError::recorder_flush_failed("checkpoint", e));
    }

    let created = {
        let timeline = state.timeline.write().await;
        let checkpoint_id = timeline
            .create_checkpoint(
                name.clone(),
                request.description.clone().unwrap_or_default(),
                branch,
                author_from_auth_info(&auth_info),
                Vec::new(), // No tags for now
                request.skip_verification,
            )
            .await
            .map_err(|e| match e {
                TimelineError::BranchNotFound(b) => ApiError::new(
                    ErrorCode::BranchNotFound,
                    format!("branch '{b}' does not exist in the timeline"),
                )
                .with_hint("List live branches with GET /api/branches, or omit `branch` to checkpoint 'main'.")
                .with_details(serde_json::json!({ "branch_id": b.to_string() })),
                other => ApiError::new(
                    ErrorCode::Internal,
                    format!("checkpoint could not be recorded: {other}"),
                ),
            })?;
        // Read the full record back for durable persistence — the
        // create call returns only the id.
        timeline.get_checkpoint(&checkpoint_id)
    };

    let Some(checkpoint) = created else {
        // Created a moment ago and already gone — only possible if a
        // concurrent document switch reset the timeline mid-request.
        return Err(ApiError::new(
            ErrorCode::Internal,
            "checkpoint was created but could not be read back — a concurrent \
             document switch reset the timeline; retry once the switch settles",
        ));
    };

    // Durability: the named-intent layer must be at least as durable as
    // the events it labels. A failed write-behind used to be logged and
    // dropped while this handler answered 201 CREATED with the id — a
    // checkpoint that lived in RAM only, lost at the next restart, with
    // the caller told the opposite. It is now a typed refusal, and the
    // in-memory create is ROLLED BACK first so the refusal leaves no
    // phantom for `GET /api/timeline/checkpoints` to list.
    if let Err(e) = crate::durability::persist_checkpoint(&state, &checkpoint).await {
        {
            let timeline = state.timeline.write().await;
            timeline.remove_checkpoint(&checkpoint.id);
        }
        return Err(ApiError::durability_persist_failed(
            e.record(),
            "store_write",
            e.reason(),
        ));
    }

    Ok((
        StatusCode::CREATED,
        Json(CheckpointCreatedView {
            id: checkpoint.id.to_string(),
            name,
            branch: branch_ref_string(&branch),
            skip_verification: checkpoint.skip_verification,
        }),
    ))
}

/// Checkpoint request.
///
/// AUTHORSHIP-A1: `author_id`/`author_name` are gone — authorship is
/// derived from `AuthInfo` (see [`create_checkpoint`]). `description`
/// is now optional: the frontend (`Timeline.tsx`'s `handleCheckpoint`)
/// only ever sent `{name}`, and the previous all-required shape meant
/// Axum rejected every real checkpoint request before this handler ran.
/// `branch` (agent surface slice) selects the branch whose event range
/// the checkpoint captures; omitted = `main`, the pre-slice behaviour.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCheckpointRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// `"main"` (default) or a branch UUIDv4 — must already exist.
    #[serde(default)]
    pub branch: Option<String>,
    /// This checkpoint closes the previously-open intent with unverified
    /// mutating work under it, via `roshera-mcp/src/gates.ts`'s gate-6
    /// escape hatch. Read and forwarded ONLY by the MCP `timeline_checkpoint`
    /// tool when the caller explicitly passed `skip_verification: true` —
    /// never defaulted. `#[serde(default)]` keeps a raw HTTP client (or the
    /// frontend, which has no notion of this flag) working unchanged: an
    /// absent flag is `false`, the same as before this field existed.
    /// Recorded verbatim onto the created [`timeline_engine::Checkpoint`]
    /// (2026-08-15, item 4 — closes S3/S11's "escape leaves no durable
    /// record" finding for gate 6).
    #[serde(default)]
    pub skip_verification: bool,
}

/// `POST /api/timeline/checkpoint` response: the created checkpoint's
/// identity, so the caller can find it again in
/// `GET /api/timeline/checkpoints` (the 201 used to carry an empty
/// body — the checkpoint was unaddressable by its creator).
#[derive(Debug, Serialize)]
pub struct CheckpointCreatedView {
    /// Checkpoint UUID.
    pub id: String,
    /// Echo of the requested name.
    pub name: String,
    /// Branch whose event range was captured.
    pub branch: String,
    /// Echo of the recorded `skip_verification` — the caller sees, in the
    /// same response, that its escape from gate 6 is now durable rather
    /// than only having been true in the MCP process's memory.
    pub skip_verification: bool,
}

// Helper functions to convert DTOs

/// Derive the timeline [`Author`] for a request from its authenticated
/// [`AuthInfo`], never from client-supplied data (AUTHORSHIP-A1).
///
/// `record_operation`, `create_branch`, and `create_checkpoint` used to
/// take the `Author` straight out of the request body (`AuthorDto`),
/// so any authenticated caller could write arbitrary authorship —
/// including `Author::AIAgent` for an agent it never was — into an
/// append-only, event-sourced log. That is impersonation in a trail
/// that cannot be healed after the fact. Authorship must instead be
/// *derived* from the principal the auth layer already validated.
///
/// # The principal-kind claim (AUTHORSHIP-A2)
///
/// `AuthInfo.principal` (`session_manager::PrincipalKind`) is the honest
/// human/agent signal `is_api_key` was never able to provide —
/// `is_api_key` is a transport fact (JWT vs. API key) that an agent and
/// a human can both hold either side of, whereas `principal` is minted
/// once, at credential-issue time, by whoever authorized the credential
/// (the login handler for a human; a provisioning caller forwarding its
/// own principal for an API key) and carried verbatim through JWT
/// verification / API-key lookup. It is never inferred from the
/// request here — inferring it would reintroduce exactly the fabricated
/// certainty this function used to warn against.
///
/// `PrincipalKind::Agent { model }` mints `Author::AIAgent` with that
/// same model — never a guessed or hardcoded one, because
/// `Author::AIAgent` carries a model and inventing one would be the
/// fabrication in a new place. `PrincipalKind::Unspecified` (no claim
/// present — a credential minted before this claim existed) and
/// `PrincipalKind::Human` both map to `Author::User`: `Unspecified`
/// must NOT be upgraded to `Author::AIAgent`, because `Author::User {
/// id }` commits only to the *verified* id, while minting `AIAgent`
/// would require a model nobody supplied.
///
/// `name` is set equal to `user_id`: `AuthInfo` carries no separate
/// display name (no email/username field survives JWT verification or
/// API-key lookup today), so inventing one would itself be a
/// fabrication this function exists to avoid.
pub(crate) fn author_from_auth_info(auth: &AuthInfo) -> Author {
    author_from_principal(&auth.user_id, &auth.principal)
}

/// The pure `(verified user id, principal-kind claim) → Author` mapping
/// behind [`author_from_auth_info`], factored out so the WebSocket
/// surface (which authenticates in-band and carries the verified
/// `TokenClaims` as connection state rather than an `AuthInfo`
/// extension — RBAC A3) derives authorship through the SAME logic as
/// REST rather than a parallel copy. All honesty invariants are
/// documented on [`author_from_auth_info`]; in particular
/// `PrincipalKind::Unspecified` maps to `Author::User` and is never
/// upgraded to `Author::AIAgent`.
pub(crate) fn author_from_principal(user_id: &str, principal: &PrincipalKind) -> Author {
    match principal {
        PrincipalKind::Agent { model } => Author::AIAgent {
            id: user_id.to_string(),
            model: model.clone(),
        },
        PrincipalKind::Human | PrincipalKind::Unspecified => Author::User {
            id: user_id.to_string(),
            name: user_id.to_string(),
        },
    }
}

fn convert_operation_dto(dto: OperationDto) -> Result<Operation, ()> {
    match dto {
        OperationDto::CreatePrimitive {
            primitive_type,
            parameters,
        } => Ok(Operation::CreatePrimitive {
            primitive_type: match primitive_type.as_str() {
                "box" => timeline_engine::PrimitiveType::Box,
                "sphere" => timeline_engine::PrimitiveType::Sphere,
                "cylinder" => timeline_engine::PrimitiveType::Cylinder,
                "cone" => timeline_engine::PrimitiveType::Cone,
                "torus" => timeline_engine::PrimitiveType::Torus,
                _ => return Err(()),
            },
            parameters,
        }),
        OperationDto::Transform {
            entity_id,
            transformation,
        } => Ok(Operation::Transform {
            entities: vec![EntityId(Uuid::parse_str(&entity_id).map_err(|_| ())?)],
            transformation,
        }),
        OperationDto::Boolean {
            operation,
            operand_a,
            operand_b,
        } => {
            let a = EntityId(Uuid::parse_str(&operand_a).map_err(|_| ())?);
            let b = EntityId(Uuid::parse_str(&operand_b).map_err(|_| ())?);

            match operation.as_str() {
                "union" => Ok(Operation::BooleanUnion {
                    operands: vec![a, b],
                }),
                "intersection" => Ok(Operation::BooleanIntersection {
                    operands: vec![a, b],
                }),
                "difference" => Ok(Operation::BooleanDifference {
                    target: a,
                    tools: vec![b],
                }),
                _ => Err(()),
            }
        }
        OperationDto::Delete { entity_id } => Ok(Operation::Delete {
            entities: vec![EntityId(Uuid::parse_str(&entity_id).map_err(|_| ())?)],
        }),
    }
}

fn convert_purpose_dto(dto: BranchPurposeDto) -> BranchPurpose {
    match dto {
        BranchPurposeDto::Feature { description } => BranchPurpose::Feature {
            feature_name: description,
        },
        BranchPurposeDto::Experiment { hypothesis } => BranchPurpose::WhatIfAnalysis {
            parameters: vec![hypothesis], // Convert experiment to what-if analysis
        },
        BranchPurposeDto::AIOptimization { objective } => BranchPurpose::AIOptimization {
            objective: timeline_engine::OptimizationObjective::Custom(objective),
        },
        BranchPurposeDto::UserExploration { description } => {
            BranchPurpose::UserExploration { description }
        }
    }
}

/// Replay timeline events
///
/// Two-phase replay:
/// 1. Session-level replay via `SessionManager::replay_session` to drive
///    session-side bookkeeping (broadcast/snapshot housekeeping).
/// 2. Kernel-side replay via [`replay_session_to_model`] which rebuilds
///    the live `BRepModel` from the events on the session's branch up to
///    the current position pointer. This is what makes the geometry the
///    client renders match the timeline's logical state.
pub async fn replay_events(
    State(state): State<AppState>,
    Json(request): Json<ReplayEventsRequest>,
) -> Result<Json<ReplayEventsResponse>, StatusCode> {
    // Parse session ID
    let session_id = SessionId::new(request.session_id.clone());

    // We also need the session UUID for the kernel-side replay step.
    let session_uuid = Uuid::parse_str(&request.session_id).map_err(|_| StatusCode::BAD_REQUEST)?;

    // Parse from_event if provided
    let from_event = if let Some(event_str) = request.from_event {
        Some(EventId(
            Uuid::parse_str(&event_str).map_err(|_| StatusCode::BAD_REQUEST)?,
        ))
    } else {
        None
    };

    // Phase 1: session-side replay.
    let replayed_events = match state
        .session_manager
        .replay_session(session_id, from_event)
        .await
    {
        Ok(events) => events,
        Err(e) => {
            tracing::error!("Failed to replay timeline (session phase): {}", e);
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };

    // Phase 2: rebuild the live BRepModel so geometry matches the
    // timeline. Failures here are logged and surfaced in the response,
    // but don't fail the entire request — the session-level replay
    // already succeeded and clients can re-issue if needed.
    let (model_reconciled, events_applied, events_skipped) =
        match replay_session_to_model(&state, session_uuid, &HashSet::new()).await {
            Ok(outcome) => (true, outcome.events_applied, outcome.events_skipped),
            Err(err) => {
                tracing::error!(
                    target: "timeline.replay",
                    session = %session_uuid,
                    error = %err,
                    "model replay failed during /replay; geometry may be stale"
                );
                (false, 0, 0)
            }
        };

    let event_ids: Vec<String> = replayed_events.iter().map(|e| e.to_string()).collect();
    let summary = if model_reconciled {
        format!(
            "Successfully replayed {} session events; BRepModel reconciled ({} applied, {} skipped)",
            replayed_events.len(),
            events_applied,
            events_skipped
        )
    } else {
        format!(
            "Replayed {} session events; BRepModel reconciliation failed (see server logs)",
            replayed_events.len()
        )
    };

    Ok(Json(ReplayEventsResponse {
        success: true,
        events_replayed: event_ids,
        message: summary,
    }))
}

/// Outcome of a successful undo/redo, shared by the REST `POST
/// /api/timeline/undo` / `/api/timeline/redo` handlers and the WS
/// `TimelineWSCommand::Undo` / `Redo` arms.
///
/// Both surfaces call the SAME [`perform_undo`] / [`perform_redo`] below —
/// there is exactly one undo implementation and exactly one redo
/// implementation in this codebase. A WS-triggered undo performs the
/// identical state transition (timeline pointer move + kernel model
/// reconciliation + broadcast) as a REST-triggered one; two independently
/// maintained undo paths is the exact "two sources of truth" defect class
/// this fix exists to close.
pub struct UndoRedoOutcome {
    pub event_id: EventId,
    /// Every step the undo/redo moved over, in sequence order: one action
    /// (a box's create and placement) is one undo, so there can be several.
    /// A caller that tracks steps (the agent's program rollback) counts
    /// these, not one per undo.
    pub event_ids: Vec<EventId>,
    pub entities_affected: Vec<String>,
    pub operation_type: String,
    pub model_reconciled: bool,
    pub events_applied: usize,
    pub events_skipped: usize,
}

/// Failure modes for [`perform_undo`] / [`perform_redo`]. Every variant
/// must be surfaced to the caller as an HONEST failure — never papered
/// over as a success ack. `Display` gives callers a ready-made message.
#[derive(Debug)]
pub enum UndoRedoError {
    /// The session had no timeline position and one could not be seeded
    /// (e.g. the timeline write failed).
    SessionSeed(String),
    /// The timeline itself refused the undo/redo — nothing to undo/redo,
    /// unknown session, or a lower-level timeline fault.
    Timeline(TimelineError),
    /// An invariant that should never fail did (e.g. the event `undo`/
    /// `redo` just returned the id of could not be read back).
    Internal(String),
    /// The undo/redo would rebuild the live model from a history that
    /// replay cannot reproduce faithfully (`kind`:
    /// `interleaved_foreign_history` / `foreign_solid_input`), or from a
    /// branch the live model is not recording (`session_on_other_branch`).
    /// Nothing moved: the model, the registry and the session's position
    /// are as they were.
    ReplayRefused {
        branch: BranchId,
        sequence: Option<u64>,
        kind: String,
        reason: String,
        recording_branch: BranchId,
    },
    /// The new applied head could not be written to durable storage, so the
    /// undo/redo was not performed: the session's position and the
    /// document's applied head were put back and the live model was never
    /// touched (an undo held only in memory would come undone at the next
    /// restart). `reason` is the store's own error.
    Persist { op: &'static str, reason: String },
}

impl UndoRedoError {
    /// The typed body of a [`Self::ReplayRefused`] (`branch_replay_refused`)
    /// or a [`Self::Persist`] (`durability_persist_failed`, `rolled_back`).
    pub fn typed_error(&self) -> Option<ApiError> {
        match self {
            UndoRedoError::ReplayRefused {
                branch,
                sequence,
                kind,
                reason,
                recording_branch,
            } => Some(branch_replay_refused(
                *branch,
                *sequence,
                kind,
                reason,
                *recording_branch,
            )),
            UndoRedoError::Persist { reason, .. } => Some(ApiError::durability_persist_failed(
                "document position",
                "store_write",
                reason,
            )),
            _ => None,
        }
    }
}

impl std::fmt::Display for UndoRedoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UndoRedoError::SessionSeed(e) => write!(f, "failed to seed session position: {e}"),
            UndoRedoError::Timeline(e) => write!(f, "{e}"),
            UndoRedoError::Internal(e) => write!(f, "internal error: {e}"),
            UndoRedoError::ReplayRefused { reason, .. } => write!(f, "{reason}"),
            UndoRedoError::Persist { op, reason } => {
                write!(f, "the {op} was not made durable: {reason}")
            }
        }
    }
}

/// Undo the most recently applied operation on `session_uuid`'s current
/// branch position. Shared core — see [`UndoRedoOutcome`].
pub async fn perform_undo(
    state: &AppState,
    session_uuid: Uuid,
) -> Result<UndoRedoOutcome, UndoRedoError> {
    // One undo/redo at a time: a second waits, then steps from where the
    // first left the document (see `AppState::undo_redo_gate`).
    let _one_at_a_time = state.undo_redo_gate.lock().await;
    // The recorder bridge appends every kernel op under `Author::System`
    // and never updates `session_positions`, so a session's pointer is
    // absent (freshly connected) or behind (ops recorded since it moved).
    // Put it at the document's applied head before delegating.
    let mark = sync_session_to_applied_head(state, session_uuid)
        .await
        .map_err(UndoRedoError::SessionSeed)?;
    let before = session_on_recording_branch(state, session_uuid).await?;
    let prior_head = {
        let timeline = state.timeline.read().await;
        timeline.applied_head_state(&before.0)
    }
    .map_err(UndoRedoError::Timeline)?;

    // `Timeline::undo` takes `&self` and only mutates `Arc<DashMap>` interior
    // state, so a *read* lock on the outer `RwLock<Timeline>` is sufficient
    // and keeps the lock-across-await non-blocking for other readers.
    let event_id = {
        let timeline = state.timeline.read().await;
        timeline.undo(session_uuid).await
    }
    .map_err(UndoRedoError::Timeline)?;
    #[cfg(test)]
    replay_race_hook::pause_decided(session_uuid).await;

    finish_undo_redo(
        state,
        session_uuid,
        event_id,
        "undo",
        before,
        mark,
        prior_head,
    )
    .await
}

/// Redo the most recently undone operation on `session_uuid`'s current
/// branch position. Shared core — see [`UndoRedoOutcome`].
pub async fn perform_redo(
    state: &AppState,
    session_uuid: Uuid,
) -> Result<UndoRedoOutcome, UndoRedoError> {
    // One undo/redo at a time: a second waits, then steps from where the
    // first left the document (see `AppState::undo_redo_gate`).
    let _one_at_a_time = state.undo_redo_gate.lock().await;
    // Same seeding as the undo path — without a session position at the
    // document's applied head, redo would fail with `SessionNotFound` or
    // redo from the wrong place.
    let mark = sync_session_to_applied_head(state, session_uuid)
        .await
        .map_err(UndoRedoError::SessionSeed)?;
    let before = session_on_recording_branch(state, session_uuid).await?;
    let prior_head = {
        let timeline = state.timeline.read().await;
        timeline.applied_head_state(&before.0)
    }
    .map_err(UndoRedoError::Timeline)?;

    // Read lock is sufficient: `Timeline::redo` takes `&self` and mutates
    // only `Arc<DashMap>` interior state. Mirrors the undo path.
    let event_id = {
        let timeline = state.timeline.read().await;
        timeline.redo(session_uuid).await
    }
    .map_err(UndoRedoError::Timeline)?;
    #[cfg(test)]
    replay_race_hook::pause_decided(session_uuid).await;

    finish_undo_redo(
        state,
        session_uuid,
        event_id,
        "redo",
        before,
        mark,
        prior_head,
    )
    .await
}

/// The session's position before an undo/redo moves it — refusing, typed,
/// a session positioned on a branch other than the one the live model
/// holds and records onto: rebuilding the live model from that branch
/// while recording stays elsewhere is exactly the drift a branch switch
/// exists to prevent.
async fn session_on_recording_branch(
    state: &AppState,
    session_uuid: Uuid,
) -> Result<(BranchId, u64), UndoRedoError> {
    let recording = state.timeline_recorder.branch_id();
    let timeline = state.timeline.read().await;
    let position = timeline
        .get_session_position(session_uuid)
        .ok_or(UndoRedoError::Timeline(TimelineError::SessionNotFound))?;
    if position.branch_id != recording {
        return Err(UndoRedoError::ReplayRefused {
            branch: position.branch_id,
            sequence: None,
            kind: "session_on_other_branch".to_string(),
            reason: format!(
                concat!(
                    "session {} is positioned on branch {}, but the live model holds and ",
                    "records branch {}; switch to branch {} first"
                ),
                session_uuid, position.branch_id, recording, position.branch_id
            ),
            recording_branch: recording,
        });
    }
    Ok((position.branch_id, position.event_index))
}

/// Shared tail of [`perform_undo`] / [`perform_redo`]: snapshot the
/// entities affected by the event now at the session's position,
/// reconcile the live `BRepModel` with the new timeline position, and
/// broadcast the change to connected clients.
async fn finish_undo_redo(
    state: &AppState,
    session_uuid: Uuid,
    event_id: EventId,
    op_label: &'static str,
    before: (BranchId, u64),
    mark: (u64, usize),
    prior_head: Option<Option<u64>>,
) -> Result<UndoRedoOutcome, UndoRedoError> {
    // Snapshot the event details we need for the response under a short
    // read lock so the timeline lock is released before we reconcile the
    // model (which acquires its own read lock).
    let (entities_affected, operation_type_str) = {
        let timeline = state.timeline.read().await;
        let event = timeline.get_event(event_id).ok_or_else(|| {
            UndoRedoError::Internal(format!(
                "{op_label}: recorded event {event_id} vanished before it could be read back"
            ))
        })?;
        // Rendered through `kernel_ref`, exactly as `event_refs` (the
        // lineage-map projection) renders the same ids — a kernel-path id
        // decodes back to `"solid:1"`; the fallback (unreachable on the
        // kernel path, since `project_envelope` refuses the whole event
        // rather than file a `modified`/`deleted` ref that cannot recover
        // its kind) states the id honestly rather than guessing a kind.
        let render_bare_honest = |id: &EntityId| {
            timeline_engine::kernel_ref::render_bare(*id)
                .unwrap_or_else(|| format!("{LINEAGE_KIND_UNKNOWN}:{id}"))
        };
        let mut affected: Vec<String> = event
            .outputs
            .created
            .iter()
            .map(|e| timeline_engine::kernel_ref::render_ref(e.entity_type, e.id))
            .collect();
        affected.extend(event.outputs.modified.iter().map(render_bare_honest));
        affected.extend(event.outputs.deleted.iter().map(render_bare_honest));
        (affected, operation_kind(&event.operation))
    };

    // The steps between the position before and after: what this undo/redo
    // moved over (a whole action).
    let event_ids: Vec<EventId> = {
        let timeline = state.timeline.read().await;
        let after = timeline
            .get_session_position(session_uuid)
            .map(|p| p.event_index)
            .unwrap_or(before.1);
        let (lo, hi) = (before.1.min(after) as usize, before.1.max(after) as usize);
        let mut events = timeline
            .get_branch_events(&before.0, None, None)
            .unwrap_or_default();
        events.sort_by_key(|e| e.sequence_number);
        events
            .get(lo..hi)
            .map(|moved| moved.iter().map(|e| e.id).collect())
            .unwrap_or_default()
    };

    // Reconcile the live BRepModel with the new timeline position and make
    // that position the document's applied head — both, or neither
    // (`replay_undo_redo`). On any refusal the head never moved, so the
    // session is simply put back at it.
    let (before_branch, _) = before;
    let refused = |reason: String, e: String| {
        UndoRedoError::Internal(format!(
            concat!(
                "{} was refused ({}) and the session position could not be put ",
                "back: {}"
            ),
            op_label, reason, e
        ))
    };
    let replay_outcome =
        match replay_undo_redo(state, session_uuid, mark, prior_head, op_label).await {
            Ok(outcome) => outcome,
            Err(UndoReplayError::Head(err)) => {
                if let Err(e) = resync_session(state, session_uuid, before_branch).await {
                    return Err(refused(err.to_string(), e));
                }
                return Err(err);
            }
            Err(UndoReplayError::Refused(
                refusal @ (ReplayRefusal::Boundary { .. }
                | ReplayRefusal::HistoryMoved { .. }
                | ReplayRefusal::EventsSkipped { .. }
                | ReplayRefusal::PartHistory { .. }),
            )) => {
                let (branch, sequence, kind, reason) = refusal.typed_parts().unwrap_or((
                    before_branch,
                    None,
                    String::new(),
                    refusal.to_string(),
                ));
                if let Err(e) = resync_session(state, session_uuid, before_branch).await {
                    return Err(refused(reason, e));
                }
                return Err(UndoRedoError::ReplayRefused {
                    branch,
                    sequence,
                    kind,
                    reason,
                    recording_branch: state.timeline_recorder.branch_id(),
                });
            }
            Err(UndoReplayError::Refused(err)) => {
                tracing::error!(
                    target: "timeline.undo_redo",
                    session = %session_uuid,
                    op = op_label,
                    error = %err,
                    "model replay could not run; nothing moved"
                );
                if let Err(e) = resync_session(state, session_uuid, before_branch).await {
                    return Err(refused(err.to_string(), e));
                }
                return Err(UndoRedoError::Internal(format!(
                    "{op_label}: the live model could not be rebuilt, nothing moved: {err}"
                )));
            }
        };

    // Broadcast to connected clients. `session_uuid.to_string()` matches
    // the pre-extraction call site exactly — the caller there always
    // passed the same string this UUID was parsed from.
    let _ = state
        .session_manager
        .broadcast_manager()
        .broadcast_to_session(
            &session_uuid.to_string(),
            BroadcastMessage::TimelineUpdate {
                session_id: session_uuid,
                event_id: event_id.to_string(),
                operation: op_label.to_string(),
                user_id: "system".to_string(),
            },
        )
        .await;

    let (events_applied, events_skipped) =
        (replay_outcome.events_applied, replay_outcome.events_skipped);

    Ok(UndoRedoOutcome {
        event_id,
        event_ids,
        entities_affected,
        operation_type: operation_type_str,
        model_reconciled: true,
        events_applied,
        events_skipped,
    })
}

/// Undo the last operation.
///
/// Thin REST wrapper over [`perform_undo`] — the same core the WS
/// `TimelineWSCommand::Undo` arm calls (`protocol/message_handlers.rs`),
/// so a WS undo and a REST undo perform the identical state transition.
pub async fn undo_operation(
    State(state): State<AppState>,
    Json(request): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let session_id = request
        .get("session_id")
        .and_then(|s| s.as_str())
        .ok_or_else(|| ApiError::missing_field("session_id"))?;

    // Parse session ID to UUID for timeline operations
    let session_uuid = Uuid::parse_str(session_id).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("session_id must be a UUID, got {session_id:?}"),
        )
        .with_details(serde_json::json!({ "parameter": "session_id" }))
    })?;

    match perform_undo(&state, session_uuid).await {
        Ok(outcome) => Ok(Json(serde_json::json!({
            "success": true,
            "message": "Undo operation completed successfully",
            "event_id": outcome.event_id.to_string(),
            "event_ids": outcome.event_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            "entities_affected": outcome.entities_affected,
            "operation_type": outcome.operation_type,
            "model_reconciled": outcome.model_reconciled,
            "events_applied": outcome.events_applied,
            "events_skipped": outcome.events_skipped,
        }))),
        Err(UndoRedoError::Timeline(TimelineError::NoMoreUndo)) => Ok(Json(serde_json::json!({
            "success": false,
            "message": "Nothing to undo - at beginning of timeline",
            "can_undo": false
        }))),
        Err(UndoRedoError::Timeline(TimelineError::SessionNotFound)) => {
            Ok(Json(serde_json::json!({
                "success": false,
                "message": "Session not found in timeline. Initialize session first.",
                "error_code": "SESSION_NOT_FOUND"
            })))
        }
        Err(UndoRedoError::Timeline(e)) => {
            tracing::error!("Undo operation failed: {}", e);
            Ok(Json(serde_json::json!({
                "success": false,
                "message": format!("Undo operation failed: {}", e),
                "error_code": "UNDO_ERROR"
            })))
        }
        Err(err @ (UndoRedoError::ReplayRefused { .. } | UndoRedoError::Persist { .. })) => {
            let refusal = err
                .typed_error()
                .unwrap_or_else(|| ApiError::new(ErrorCode::Internal, err.to_string()));
            Ok(Json(serde_json::json!({
                "success": false,
                "message": refusal.error,
                "error_code": refusal.code.as_str(),
                "hint": refusal.hint,
                "details": refusal.details,
            })))
        }
        Err(UndoRedoError::SessionSeed(err)) => {
            tracing::error!(
                target: "timeline.undo",
                session = %session_uuid,
                error = %err,
                "failed to seed session position; undo will fail"
            );
            Err(ApiError::new(
                ErrorCode::Internal,
                format!("undo: could not seed this session's undo position: {err}"),
            ))
        }
        Err(UndoRedoError::Internal(err)) => {
            tracing::error!(
                target: "timeline.undo",
                session = %session_uuid,
                error = %err,
                "internal invariant violated during undo"
            );
            Err(ApiError::new(
                ErrorCode::Internal,
                format!("undo: internal invariant violated during undo: {err}"),
            ))
        }
    }
}

/// Request to truncate a branch's history at a specific event.
///
/// `mode = "from_here"` drops the event itself and everything that came
/// after; `mode = "after_here"` keeps the event and only drops what came
/// after. Branch defaults to `main` when unspecified.
#[derive(Serialize, Deserialize)]
pub struct TruncateHistoryRequest {
    pub session_id: String,
    pub event_id: String,
    #[serde(default)]
    pub branch_id: Option<String>,
    #[serde(default = "default_truncate_mode")]
    pub mode: TruncateModeDto,
}

fn default_truncate_mode() -> TruncateModeDto {
    TruncateModeDto::FromHere
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum TruncateModeDto {
    /// Drop the target event and every event after it.
    FromHere,
    /// Keep the target event; drop only events after it.
    AfterHere,
}

/// Truncate a branch by deleting the specified event and (optionally)
/// every event that came after it, then rebuild the live `BRepModel`
/// against the surviving prefix and broadcast the new scene to all
/// connected viewers.
///
/// This is the implementation of the timeline's "delete from here" /
/// "rewind to this point" right-click action. It is a destructive
/// ledger operation — the dropped events are removed from the timeline
/// permanently — so callers (the frontend context menu in particular)
/// must obtain explicit user confirmation before issuing it.
pub async fn truncate_history(
    State(state): State<AppState>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<TruncateHistoryRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), StatusCode> {
    let session_uuid = Uuid::parse_str(&request.session_id).map_err(|_| StatusCode::BAD_REQUEST)?;
    let event_id =
        EventId(Uuid::parse_str(&request.event_id).map_err(|_| StatusCode::BAD_REQUEST)?);
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref(b)?,
        None => BranchId::main(),
    };

    // Locate the event in the branch so we know the cut index.
    let target_index = {
        let timeline = state.timeline.read().await;
        timeline
            .find_event_index(&branch_id, event_id)
            .ok_or(StatusCode::NOT_FOUND)?
    };

    let cut_index = match request.mode {
        TruncateModeDto::FromHere => target_index,
        TruncateModeDto::AfterHere => target_index + 1,
    };

    // Audit B3: a history rewrite is a person's act, and never drops a
    // part's target (Cedar `part_graph.history_rewrite_needs_person`,
    // `part_graph.history_keeps_target`). Decided before anything changes.
    let principal = crate::policy::Principal::of_request(auth.as_deref(), &headers);
    if let Err(refusal) = crate::part_graph::decide_history_rewrite(
        &state,
        &principal,
        crate::policy::DrawingAction::TruncateHistory,
        &branch_id,
        usize::try_from(cut_index).unwrap_or(usize::MAX),
    )
    .await
    {
        return Ok((
            refusal.code.status(),
            Json(serde_json::to_value(&refusal).unwrap_or_default()),
        ));
    }

    // Make sure the requesting session has a position planted before we
    // mutate the branch — otherwise the post-truncate replay step would
    // 404 with `SessionNotFound`.
    if let Err(err) = ensure_session_position_at_head(&state, session_uuid).await {
        tracing::error!(
            target: "timeline.truncate",
            session = %session_uuid,
            error = %err,
            "failed to seed session position; truncate aborted"
        );
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }

    // The protected-branch refusal is the more fundamental one: answer it
    // (as `truncate_branch` does) before asking whether a rebuild would be
    // refused.
    let protected = {
        let timeline = state.timeline.read().await;
        timeline.get_branch(&branch_id).is_some_and(|b| b.protected)
    };
    if protected {
        // A refusal, not a fault: well-formed, forbidden by the branch's
        // state. It was a bare 500 with no body, so the app's "Delete from
        // here" on main failed with nothing on screen (2026-12-11).
        tracing::info!(
            target: "timeline.truncate",
            branch = %branch_id,
            "branch is protected; truncate refused"
        );
        let refusal = ApiError::new(
            ErrorCode::BranchInvalidState,
            format!("branch {branch_id} is protected: its steps are not deleted from a point on"),
        )
        .with_hint(concat!(
            "To work from an earlier step, make a branch there and continue on it; ",
            "to start the design over, clear the history (POST /api/timeline/clear)."
        ))
        .with_details(serde_json::json!({
            "branch_id": branch_id.to_string(),
            "protected": true,
        }));
        return Ok((
            refusal.code.status(),
            Json(serde_json::to_value(&refusal).unwrap_or_default()),
        ));
    }

    // A truncate cannot be undone. Refuse it — nothing changed — when the
    // live-model rebuild that must follow it would be refused.
    let touched = match truncate_preflight(&state, session_uuid, branch_id, cut_index).await {
        Ok(touched) => touched,
        Err(refusal) => {
            let status = refusal.code.status();
            return Ok((
                status,
                Json(serde_json::to_value(&refusal).unwrap_or_default()),
            ));
        }
    };

    // Drop events from the branch. `Timeline::truncate_branch` clamps
    // any session pointer past `cut_index` down to the new head, so the
    // following replay sees a consistent (position, branch_events) pair.
    let removed = {
        let timeline = state.timeline.read().await;
        // `force = false` — HTTP-driven truncate never overrides the
        // `Branch.protected` gate. Protected branches (main) reject
        // truncation with a clean 500 here; admin tooling that needs
        // to rewrite main's ledger goes through a separate path.
        timeline
            .truncate_branch(branch_id, cut_index, false)
            .map_err(|e| {
                tracing::error!(
                    target: "timeline.truncate",
                    branch = %branch_id,
                    cut = cut_index,
                    error = %e,
                    "branch truncate failed"
                );
                StatusCode::INTERNAL_SERVER_ERROR
            })?
    };

    // Rebuild the live model from the surviving event prefix and push
    // ObjectDeleted/Created frames so every connected client refreshes.
    let replay_outcome = match replay_session_to_model(&state, session_uuid, &touched).await {
        Ok(outcome) => outcome,
        Err(err) => {
            tracing::error!(
                target: "timeline.truncate",
                session = %session_uuid,
                error = %err,
                "model replay after truncate failed; the live model is stale"
            );
            return Ok(mutated_but_not_reconciled(
                &state,
                &err,
                serde_json::json!({
                    "operation": "truncate",
                    "events_removed": removed,
                    "cut_index": cut_index,
                }),
            ));
        }
    };

    let _ = state
        .session_manager
        .broadcast_manager()
        .broadcast_to_session(
            &request.session_id,
            BroadcastMessage::TimelineUpdate {
                session_id: session_uuid,
                event_id: event_id.to_string(),
                operation: "truncate".to_string(),
                user_id: "system".to_string(),
            },
        )
        .await;

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "events_removed": removed,
            "model_reconciled": true,
            "events_applied": replay_outcome.events_applied,
            "events_skipped": replay_outcome.events_skipped,
            "cut_index": cut_index,
        })),
    ))
}

/// Request to clear a branch's history outright.
///
/// Unlike [`TruncateHistoryRequest`] this carries no `event_id` — it
/// drops *every* event on the branch (cut at index 0) and rebuilds the
/// live model against the now-empty prefix, leaving a clean slate.
/// `branch_id` defaults to `main`.
#[derive(Serialize, Deserialize)]
pub struct ClearHistoryRequest {
    pub session_id: String,
    #[serde(default)]
    pub branch_id: Option<String>,
}

/// Clear an entire branch's timeline back to zero events and wipe the
/// live model to match.
///
/// This is the "start over" / "reset timeline" action the UI needs when
/// a session has accumulated stale events that per-event truncation
/// can't reach (the user has no specific event to cut from, they just
/// want an empty ledger). Because `main` is a protected branch, the
/// HTTP truncate path refuses it; this endpoint force-truncates from
/// index 0 so the trunk itself can be reset. It is destructive and
/// irreversible — the frontend must confirm before issuing it.
pub async fn clear_history(
    State(state): State<AppState>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<ClearHistoryRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let session_uuid = Uuid::parse_str(&request.session_id).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("session_id must be a UUID, got {:?}", request.session_id),
        )
    })?;
    let branch_id = match request.branch_id.as_deref() {
        Some(b) => resolve_branch_ref_typed(b)?,
        None => BranchId::main(),
    };

    // Audit B3: as `truncate_history` -- a person's act that never drops a
    // part's target.
    let principal = crate::policy::Principal::of_request(auth.as_deref(), &headers);
    crate::part_graph::decide_history_rewrite(
        &state,
        &principal,
        crate::policy::DrawingAction::ClearHistory,
        &branch_id,
        0,
    )
    .await?;

    // Seed a session position before we mutate, so the post-clear replay
    // step doesn't 404 with `SessionNotFound`.
    if let Err(err) = ensure_session_position_at_head(&state, session_uuid).await {
        tracing::error!(
            target: "timeline.clear",
            session = %session_uuid,
            error = %err,
            "failed to seed session position; clear aborted"
        );
        return Err(ApiError::new(
            ErrorCode::Internal,
            format!("clear refused before changing anything: could not seed the session position: {err}"),
        ));
    }

    // A clear cannot be undone. Refuse it — nothing changed — when the
    // live-model rebuild that must follow it would be refused (the session
    // may sit on another branch, whose history the rebuild replays).
    let touched = match truncate_preflight(&state, session_uuid, branch_id, 0).await {
        Ok(touched) => touched,
        Err(refusal) => {
            let status = refusal.code.status();
            return Ok((
                status,
                Json(serde_json::to_value(&refusal).unwrap_or_default()),
            ));
        }
    };

    // Drop every event on the branch. `force = true` — this endpoint is
    // the deliberate admin/reset path that is allowed to rewrite the
    // protected `main` trunk, unlike the per-event truncate handler.
    let removed = {
        let timeline = state.timeline.read().await;
        timeline.truncate_branch(branch_id, 0, true).map_err(|e| {
            tracing::error!(
                target: "timeline.clear",
                branch = %branch_id,
                error = %e,
                "branch clear failed"
            );
            ApiError::new(ErrorCode::Internal, format!("branch clear failed: {e}"))
        })?
    };

    // Rebuild the live model from the now-empty prefix and push
    // ObjectDeleted frames so every connected client refreshes to empty.
    if let Err(err) = replay_session_to_model(&state, session_uuid, &touched).await {
        tracing::error!(
            target: "timeline.clear",
            session = %session_uuid,
            error = %err,
            "model replay after clear failed; the live model is stale"
        );
        return Ok(mutated_but_not_reconciled(
            &state,
            &err,
            serde_json::json!({
                "operation": "clear",
                "events_removed": removed,
                "branch_id": branch_id.to_string(),
            }),
        ));
    }

    let _ = state
        .session_manager
        .broadcast_manager()
        .broadcast_to_session(
            &request.session_id,
            BroadcastMessage::TimelineUpdate {
                session_id: session_uuid,
                event_id: String::new(),
                operation: "clear".to_string(),
                user_id: "system".to_string(),
            },
        )
        .await;

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "events_removed": removed,
            "model_reconciled": true,
            "branch_id": branch_id.to_string(),
        })),
    ))
}

/// Redo the last undone operation.
///
/// Thin REST wrapper over [`perform_redo`] — the same core the WS
/// `TimelineWSCommand::Redo` arm calls (`protocol/message_handlers.rs`),
/// so a WS redo and a REST redo perform the identical state transition.
pub async fn redo_operation(
    State(state): State<AppState>,
    Json(request): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let session_id = request
        .get("session_id")
        .and_then(|s| s.as_str())
        .ok_or_else(|| ApiError::missing_field("session_id"))?;

    // Parse session ID to UUID for timeline operations
    let session_uuid = Uuid::parse_str(session_id).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("session_id must be a UUID, got {session_id:?}"),
        )
        .with_details(serde_json::json!({ "parameter": "session_id" }))
    })?;

    match perform_redo(&state, session_uuid).await {
        Ok(outcome) => Ok(Json(serde_json::json!({
            "success": true,
            "message": "Redo operation completed successfully",
            "event_id": outcome.event_id.to_string(),
            "event_ids": outcome.event_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            "entities_affected": outcome.entities_affected,
            "operation_type": outcome.operation_type,
            "model_reconciled": outcome.model_reconciled,
            "events_applied": outcome.events_applied,
            "events_skipped": outcome.events_skipped,
        }))),
        Err(UndoRedoError::Timeline(TimelineError::NoMoreRedo)) => Ok(Json(serde_json::json!({
            "success": false,
            "message": "Nothing to redo - at end of timeline",
            "can_redo": false
        }))),
        Err(UndoRedoError::Timeline(TimelineError::SessionNotFound)) => {
            Ok(Json(serde_json::json!({
                "success": false,
                "message": "Session not found in timeline. Initialize session first.",
                "error_code": "SESSION_NOT_FOUND"
            })))
        }
        Err(UndoRedoError::Timeline(e)) => {
            tracing::error!("Redo operation failed: {}", e);
            Ok(Json(serde_json::json!({
                "success": false,
                "message": format!("Redo operation failed: {}", e),
                "error_code": "REDO_ERROR"
            })))
        }
        Err(err @ (UndoRedoError::ReplayRefused { .. } | UndoRedoError::Persist { .. })) => {
            let refusal = err
                .typed_error()
                .unwrap_or_else(|| ApiError::new(ErrorCode::Internal, err.to_string()));
            Ok(Json(serde_json::json!({
                "success": false,
                "message": refusal.error,
                "error_code": refusal.code.as_str(),
                "hint": refusal.hint,
                "details": refusal.details,
            })))
        }
        Err(UndoRedoError::SessionSeed(err)) => {
            tracing::error!(
                target: "timeline.redo",
                session = %session_uuid,
                error = %err,
                "failed to seed session position; redo will fail"
            );
            Err(ApiError::new(
                ErrorCode::Internal,
                format!("redo: could not seed this session's redo position: {err}"),
            ))
        }
        Err(UndoRedoError::Internal(err)) => {
            tracing::error!(
                target: "timeline.redo",
                session = %session_uuid,
                error = %err,
                "internal invariant violated during redo"
            );
            Err(ApiError::new(
                ErrorCode::Internal,
                format!("redo: internal invariant violated during redo: {err}"),
            ))
        }
    }
}

// ─── Recipes from lineage (task #10) ────────────────────────────────
//
// A certified past build is only reusable if it can be RETRIEVED as a
// plan. `GET /api/timeline/recipe/{branch_or_document}` is that
// retrieval: a pure PROJECTION of the immutable event log into the
// ordered op kinds, their RECORDED parameters (the numbers a client
// edits to re-parameterize), the intent recorded on each event, the
// checkpoint declarations covering them, and a summary of the
// certificates AS RECORDED. No new storage, no recompute, no
// fabricated verdict.
//
// Two sources, because a proven build is usually NOT the document you
// are working in:
//
//   * a live branch ref (`main` / a branch UUID) — the in-memory
//     timeline, exactly what `dependency-graph/{branch}` reads;
//   * a registered DOCUMENT id — that document's persisted log, read
//     straight out of durable storage (`load_all_timeline_events` +
//     `load_checkpoints`, the same two reads `durability::boot_replay`
//     performs). Deliberately NOT `documents::activate`: retrieving a
//     recipe must never disturb the caller's live model, and the whole
//     point is reading a proven plan while working somewhere else.
//
// Why the recorded parameters are not enough on their own (measured,
// not assumed): the recorded `revolve_typed.profile_segments` tags its
// variants `{"kind":"line"}` while `POST /api/geometry/revolve` parses
// `{"type":"line"}`; a recorded `create_cylinder_3d` carries scalar
// `base_x/base_y/base_z` while the creation route takes
// `center:[x,y,z]`; a recorded boolean names kernel integer operands
// while the route takes object UUIDs. Verbatim params are therefore a
// LOG, not a plan. Each step accordingly carries `reissue` — the route
// and body that actually re-issues it — and an honest
// `reissue_absent_reason` for every kind with no mapping, so a client
// is never left guessing which of the two it is holding.

/// `GET /api/timeline/recipe/{branch_or_document}` query string.
#[derive(Debug, Deserialize)]
pub struct RecipeQuery {
    /// First event sequence number to include (inclusive). Omitted = from
    /// the start of the log.
    #[serde(default)]
    pub from: Option<u64>,
    /// Last event sequence number to include (inclusive). Omitted = to the
    /// end of the log.
    #[serde(default)]
    pub to: Option<u64>,
}

/// Where a recipe's steps came from — always disclosed, because the two
/// sources answer at different freshness (a live branch includes ops the
/// durable writer has not flushed; a durable document is exactly what
/// survived).
#[derive(Serialize)]
pub struct RecipeSource {
    /// `"live_branch"` or `"durable_document"`.
    pub kind: &'static str,
    /// The reference the caller supplied, echoed verbatim.
    pub reference: String,
    /// Branch label the steps belong to — `"main"`, a branch UUID, or
    /// `"*"` when a durable document's log spans several branches.
    pub branch: String,
    /// Document id, present when the durable path served the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// Plain-language statement of what was read.
    pub note: &'static str,
}

/// A checkpoint declaration as a recipe carries it — the same wire shape
/// `GET /api/timeline/checkpoints` serves, plus the explicit empty-span
/// flag, so a consumer can see when a declaration authored nothing of its
/// own rather than inferring it from `first > last`.
#[derive(Serialize)]
pub struct RecipeCheckpoint {
    pub id: String,
    pub name: String,
    pub description: String,
    pub branch_id: String,
    /// Restore marker `[min_sequence, max_sequence]` (see [`CheckpointSummary`]).
    pub event_range: [u64; 2],
    /// The span this declaration actually AUTHORED (see [`fill_covers`]).
    pub covers: [u64; 2],
    /// `true` when `covers` is empty (`first > last`) — the honest reading
    /// of "this declaration covers no operations of its own", which happens
    /// whenever two checkpoints end on the same event.
    pub covers_is_empty: bool,
    pub author: String,
    pub timestamp: String,
}

/// The checkpoint a step is attributed to. DERIVED (from `covers`), never
/// recorded on the event — kept structurally separate from
/// [`RecipeStep::intent`], which IS recorded truth.
#[derive(Serialize)]
pub struct RecipeStepCheckpoint {
    pub id: String,
    pub name: String,
}

/// The call that re-issues one recorded step. Backend-owned contract (a
/// route this server serves), so it cannot drift against a client's tool
/// table the way a named agent verb would.
#[derive(Serialize)]
pub struct RecipeReissue {
    pub method: &'static str,
    pub path: &'static str,
    /// The request body, with the recorded numbers in the route's own
    /// spelling — edit these to re-parameterize.
    pub body: serde_json::Value,
    /// Body keys whose value is a SYMBOLIC entity token (`"solid:0"`),
    /// not a literal the route accepts: the caller must bind each to the
    /// id its own re-issue of the producing step returned. Empty for a
    /// step whose body is directly issuable.
    pub symbolic_operands: Vec<String>,
}

/// One ordered step of a recipe.
#[derive(Serialize)]
pub struct RecipeStep {
    /// Branch-local sequence number — the stable address of this step.
    pub sequence: u64,
    /// Event UUID.
    pub event_id: String,
    /// Kernel operation kind (`revolve_typed`, `create_cylinder_3d`, …).
    pub op_kind: String,
    /// The RECORDED parameter payload, verbatim — the symbolic edit
    /// surface. Never normalized, never rounded, never re-derived.
    pub params: serde_json::Value,
    /// Symbolic entity tokens this step consumed (`"solid:0"`).
    pub inputs: Vec<String>,
    /// Symbolic entity tokens this step produced.
    pub outputs: Vec<String>,
    /// The intent RECORDED on this event (`facets."roshera.intent".text`).
    /// Primary, because it is per-operation recorded truth rather than a
    /// span derived after the fact.
    pub intent: Option<String>,
    /// The checkpoint declaration whose `covers` span contains this step.
    /// Secondary and derived; `null` when no declaration covers it.
    pub checkpoint: Option<RecipeStepCheckpoint>,
    /// Why `checkpoint` is `null`, present only when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_absent_reason: Option<String>,
    /// The route + body that re-issues this step, or `null`.
    pub reissue: Option<RecipeReissue>,
    /// Why `reissue` is `null`, present only when it is — an honest "this
    /// kind has no re-issue mapping", never a guessed call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reissue_absent_reason: Option<String>,
    /// The certificate AS RECORDED on this event; `null` when none.
    pub certificate: Option<EventCertificate>,
    pub author: String,
    pub author_kind: String,
    pub timestamp: String,
}

/// Roll-up of the certificates AS RECORDED across the recipe's steps.
/// Counted, never recomputed: a recipe reports what the log proves and
/// points elsewhere for a fresh measurement.
#[derive(Serialize)]
pub struct RecipeCertificateSummary {
    pub steps_total: usize,
    pub steps_with_recorded_certificate: usize,
    /// Steps whose recorded certificate says `is_sound == true`.
    pub sound: usize,
    /// Steps whose recorded certificate says `is_sound == false`.
    pub unsound: usize,
    /// Steps carrying a certificate that states no soundness verdict (a
    /// `fast:true` op that computed none) — counted, never coerced.
    pub indeterminate: usize,
    /// Sequence of the last step carrying a recorded certificate.
    pub last_certified_sequence: Option<u64>,
    /// Where to get a RE-MEASURED verdict, since this summary is not one.
    pub note: &'static str,
}

/// The full recipe.
#[derive(Serialize)]
pub struct RecipeResponse {
    pub source: RecipeSource,
    /// Number of steps returned after any `?from=`/`?to=` window.
    pub step_count: usize,
    /// `[first, last]` sequence numbers of the returned steps; `null` when
    /// the recipe is empty.
    pub sequence_range: Option<[u64; 2]>,
    /// `false` when the returned sequence numbers have gaps — a log whose
    /// events were truncated or recorded on another lane. A recipe that
    /// presented a gapped log as a whole plan would be a silent wrong
    /// answer, so the gap is stated rather than smoothed over.
    pub sequence_contiguous: bool,
    /// Events found in the source that could not be decoded (durable path
    /// only) — disclosed, never dropped in silence.
    pub undecodable_events: usize,
    pub steps: Vec<RecipeStep>,
    /// Every checkpoint declaration on the source, with its spans.
    pub checkpoints: Vec<RecipeCheckpoint>,
    pub certificate_summary: RecipeCertificateSummary,
    /// How to use this: the contract a re-parameterizing client follows.
    pub reparameterize: &'static str,
}

/// The recorded op parameters of a step — `parameters.params` for the
/// `Operation::Generic` events every live kernel call records, or the full
/// tagged operation for typed variants.
fn recipe_params(op: &Operation) -> serde_json::Value {
    match generic_parameters(op) {
        Some(params) => params
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        None => serde_json::to_value(op).unwrap_or(serde_json::Value::Null),
    }
}

/// The intent RECORDED on an event, read from the provenance facet the
/// recorder bridge writes (`roshera.intent`). Never derived, never
/// substituted from a checkpoint — an absent facet reads back as `None`.
fn recipe_intent(op: &Operation) -> Option<String> {
    generic_parameters(op)?
        .get("facets")?
        .get("roshera.intent")?
        .get("text")?
        .as_str()
        .map(str::to_string)
}

/// Read a `[f64; 3]` out of three recorded scalar keys.
fn recorded_triple(params: &serde_json::Value, keys: [&str; 3]) -> Option<[f64; 3]> {
    Some([
        params.get(keys[0])?.as_f64()?,
        params.get(keys[1])?.as_f64()?,
        params.get(keys[2])?.as_f64()?,
    ])
}

/// Rewrite one recorded `ProfileEdge` (serde tag `kind`) into the wire
/// shape `POST /api/geometry/revolve` parses (tag `type`). `None` for a
/// variant the route does not accept — `circle` is a legal recorded edge
/// with no counterpart on that route, and inventing one would produce a
/// call that 400s at the caller.
fn revolve_segment_for_reissue(seg: &serde_json::Value) -> Option<serde_json::Value> {
    let obj = seg.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    if !matches!(kind, "line" | "arc" | "nurbs") {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert(
        "type".to_string(),
        serde_json::Value::String(kind.to_string()),
    );
    for (k, v) in obj {
        if k != "kind" {
            out.insert(k.clone(), v.clone());
        }
    }
    Some(serde_json::Value::Object(out))
}

/// The call that re-issues one recorded step, or the reason there is none.
///
/// Mapped kinds are exactly the ones the proven corpus is built from
/// (revolve + primitives + booleans). Everything else — renames, deletes,
/// drawing events, sketch sessions — returns a stated reason: a recipe
/// that guessed a call for an op it does not understand would hand an
/// agent a request that fails, or worse, one that succeeds differently.
fn recipe_reissue(
    op_kind: &str,
    params: &serde_json::Value,
    inputs: &[String],
) -> Result<RecipeReissue, String> {
    let create3d = |key_path: &serde_json::Value| -> Option<serde_json::Value> {
        key_path.get("Create3D")?.get("parameters").cloned()
    };
    match op_kind {
        "create_cylinder_3d" => {
            let p = create3d(params)
                .ok_or_else(|| "recorded cylinder carries no Create3D parameters".to_string())?;
            let center = recorded_triple(&p, ["base_x", "base_y", "base_z"])
                .ok_or_else(|| "recorded cylinder carries no base point".to_string())?;
            let axis = recorded_triple(&p, ["axis_x", "axis_y", "axis_z"])
                .ok_or_else(|| "recorded cylinder carries no axis".to_string())?;
            let radius = p
                .get("radius")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| "recorded cylinder carries no radius".to_string())?;
            let height = p
                .get("height")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| "recorded cylinder carries no height".to_string())?;
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/cylinder",
                body: serde_json::json!({
                    "center": center,
                    "axis": axis,
                    "radius": radius,
                    "height": height,
                }),
                symbolic_operands: Vec::new(),
            })
        }
        "create_box_3d" => {
            let p = create3d(params)
                .ok_or_else(|| "recorded box carries no Create3D parameters".to_string())?;
            let num = |k: &str| p.get(k).and_then(serde_json::Value::as_f64);
            let (Some(width), Some(height), Some(depth)) =
                (num("width"), num("height"), num("depth"))
            else {
                return Err("recorded box carries no width/height/depth".to_string());
            };
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/box",
                body: serde_json::json!({
                    "width": width,
                    "depth": depth,
                    "height": height,
                }),
                symbolic_operands: Vec::new(),
            })
        }
        "helical_sweep" => {
            use geometry_engine::operations::{revolve::axis_frame, thread::ThreadSpec};
            let spec = ThreadSpec::from_recorded(params)
                .map_err(|field| format!("recorded thread carries no usable {field}"))?;
            // The route draws the profile in the axis's own frame, from no angle.
            let framed = axis_frame(spec.axis)
                .is_ok_and(|(_, out, _)| (out - spec.out).magnitude() <= 1e-12);
            if !framed || spec.from != 0.0 {
                return Err(
                    "recorded thread starts at an angle POST /api/geometry/revolve does not \
                     take; the recorded params are still exact"
                        .to_string(),
                );
            }
            let sweep = spec.to;
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/revolve",
                body: serde_json::json!({
                    "profile": spec.profile,
                    "axis_origin": [spec.origin.x, spec.origin.y, spec.origin.z],
                    "axis_direction": [spec.axis.x, spec.axis.y, spec.axis.z],
                    "pitch": (spec.rise * std::f64::consts::TAU).abs(),
                    "turns": sweep.abs() / std::f64::consts::TAU,
                    "left_handed": spec.rise * sweep.signum() < 0.0,
                }),
                symbolic_operands: Vec::new(),
            })
        }
        "revolve_typed" => {
            let segments = params
                .get("profile_segments")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| "recorded revolve carries no profile_segments".to_string())?;
            let mut wire = Vec::with_capacity(segments.len());
            for (i, seg) in segments.iter().enumerate() {
                let mapped = revolve_segment_for_reissue(seg).ok_or_else(|| {
                    format!(
                        "profile_segments[{i}] is a recorded edge kind that \
                         POST /api/geometry/revolve does not accept (it takes \
                         line/arc/nurbs); the recorded params are still exact"
                    )
                })?;
                wire.push(mapped);
            }
            let mut body = serde_json::Map::new();
            body.insert(
                "profile_segments".to_string(),
                serde_json::Value::Array(wire),
            );
            for key in [
                "axis_origin",
                "axis_direction",
                "angle_deg",
                "segments",
                "name",
            ] {
                if let Some(v) = params.get(key) {
                    body.insert(key.to_string(), v.clone());
                }
            }
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/revolve",
                body: serde_json::Value::Object(body),
                symbolic_operands: Vec::new(),
            })
        }
        "boolean_union" | "boolean_difference" | "boolean_intersection" => {
            let operation = match op_kind {
                "boolean_union" => "union",
                "boolean_difference" => "difference",
                _ => "intersection",
            };
            // The recorded operands are kernel integer ids, which no client
            // can re-issue. The event's own lineage refs ARE the symbolic
            // form: the caller binds each token to the id its re-issue of
            // the producing step returned.
            let (Some(a), Some(b)) = (inputs.first(), inputs.get(1)) else {
                return Err(
                    "recorded boolean does not name two operands in its lineage refs".to_string(),
                );
            };
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/boolean",
                body: serde_json::json!({
                    "operation": operation,
                    "object_a": a,
                    "object_b": b,
                }),
                symbolic_operands: vec!["object_a".to_string(), "object_b".to_string()],
            })
        }
        "boolean_union_all" | "boolean_difference_all" => {
            // The base first, then the tools, as the kernel names its inputs.
            let Some((base, tools)) = inputs.split_first().filter(|(_, t)| !t.is_empty()) else {
                return Err(
                    "recorded boolean of many solids does not name them in its lineage refs"
                        .to_string(),
                );
            };
            let operation = match op_kind {
                "boolean_union_all" => "union",
                _ => "difference",
            };
            Ok(RecipeReissue {
                method: "POST",
                path: "/api/geometry/boolean",
                body: serde_json::json!({
                    "operation": operation,
                    "object_a": base,
                    "tools": tools,
                }),
                symbolic_operands: vec!["object_a".to_string(), "tools".to_string()],
            })
        }
        other => Err(format!(
            "no re-issue mapping is defined for `{other}`; the recorded \
             parameters above are still the verbatim truth — re-issue it \
             through whichever route records this kind"
        )),
    }
}

/// Map a [`timeline_engine::Checkpoint`] onto the wire summary
/// `GET /api/timeline/checkpoints` serves. `covers` is a placeholder here;
/// [`fill_covers`] is the only writer, exactly as in [`list_checkpoints`].
fn checkpoint_summary(c: timeline_engine::Checkpoint) -> CheckpointSummary {
    CheckpointSummary {
        id: c.id.to_string(),
        name: c.name,
        description: c.description,
        event_range: [c.event_range.0, c.event_range.1],
        covers: [c.event_range.0, c.event_range.1],
        branch_id: branch_ref_string(&c.branch_id),
        author: author_label(&c.author),
        timestamp: c.timestamp.to_rfc3339(),
        tags: c.tags,
        skip_verification: c.skip_verification,
    }
}

/// Project an ordered event slice + its checkpoint declarations into a
/// recipe body. Shared by both sources so the live and durable paths
/// cannot answer differently about the same log.
fn build_recipe(
    source: RecipeSource,
    mut events: Vec<TimelineEvent>,
    mut summaries: Vec<CheckpointSummary>,
    window: &RecipeQuery,
    undecodable_events: usize,
) -> RecipeResponse {
    events.sort_by_key(|e| e.sequence_number);
    if let Some(from) = window.from {
        events.retain(|e| e.sequence_number >= from);
    }
    if let Some(to) = window.to {
        events.retain(|e| e.sequence_number <= to);
    }
    fill_covers(&mut summaries);

    let checkpoints: Vec<RecipeCheckpoint> = summaries
        .iter()
        .map(|s| RecipeCheckpoint {
            id: s.id.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            branch_id: s.branch_id.clone(),
            event_range: s.event_range,
            covers: s.covers,
            covers_is_empty: s.covers[0] > s.covers[1],
            author: s.author.clone(),
            timestamp: s.timestamp.clone(),
        })
        .collect();

    let mut steps: Vec<RecipeStep> = Vec::with_capacity(events.len());
    let mut sound = 0usize;
    let mut unsound = 0usize;
    let mut indeterminate = 0usize;
    let mut certified = 0usize;
    let mut last_certified_sequence: Option<u64> = None;

    for event in &events {
        let lineage = event_lineage(event);
        let params = recipe_params(&event.operation);
        let op_kind = operation_kind(&event.operation);
        let (reissue, reissue_absent_reason) =
            match recipe_reissue(&op_kind, &params, &lineage.inputs) {
                Ok(r) => (Some(r), None),
                Err(reason) => (None, Some(reason)),
            };

        // Attribution by `covers`, and ONLY by a span that is unambiguous:
        // consecutive checkpoints that end on the same event produce an
        // empty span, and more than one non-empty match would mean the
        // declarations overlap. Either way the honest answer is "no
        // attribution + the reason", not the most recent declaration —
        // a confidently wrong label is worse than none.
        let matching: Vec<&RecipeCheckpoint> = checkpoints
            .iter()
            .filter(|c| {
                !c.covers_is_empty
                    && c.covers[0] <= event.sequence_number
                    && event.sequence_number <= c.covers[1]
            })
            .collect();
        let (checkpoint, checkpoint_absent_reason) = match matching.as_slice() {
            [one] => (
                Some(RecipeStepCheckpoint {
                    id: one.id.clone(),
                    name: one.name.clone(),
                }),
                None,
            ),
            [] => (
                None,
                Some(
                    "no checkpoint declaration covers this step; its `intent` \
                     field (recorded on the event itself) is the authority here"
                        .to_string(),
                ),
            ),
            many => (
                None,
                Some(format!(
                    "{} checkpoint declarations cover this step; the attribution \
                     is ambiguous and is NOT guessed — read `checkpoints` and decide",
                    many.len()
                )),
            ),
        };

        let certificate = EventCertificate::from_metadata(&event.metadata);
        if let Some(cert) = &certificate {
            certified += 1;
            last_certified_sequence = Some(event.sequence_number);
            match cert.is_sound {
                Some(true) => sound += 1,
                Some(false) => unsound += 1,
                None => indeterminate += 1,
            }
        }

        steps.push(RecipeStep {
            sequence: event.sequence_number,
            event_id: event.id.to_string(),
            op_kind,
            params,
            inputs: lineage.inputs,
            outputs: lineage.outputs,
            intent: recipe_intent(&event.operation),
            checkpoint,
            checkpoint_absent_reason,
            reissue,
            reissue_absent_reason,
            certificate,
            author: author_label(&event.author),
            author_kind: author_kind(&event.author),
            timestamp: event.timestamp.to_rfc3339(),
        });
    }

    let sequence_range = match (steps.first(), steps.last()) {
        (Some(f), Some(l)) => Some([f.sequence, l.sequence]),
        _ => None,
    };
    let sequence_contiguous = match sequence_range {
        Some([first, last]) => last.saturating_sub(first) as usize + 1 == steps.len(),
        None => true,
    };

    RecipeResponse {
        source,
        step_count: steps.len(),
        sequence_range,
        sequence_contiguous,
        undecodable_events,
        certificate_summary: RecipeCertificateSummary {
            steps_total: steps.len(),
            steps_with_recorded_certificate: certified,
            sound,
            unsound,
            indeterminate,
            last_certified_sequence,
            note: "counted from the certificates RECORDED on the events; this is \
                   not a re-measurement. For a fresh verdict call \
                   GET /api/timeline/rebuild-certificate/{branch}.",
        },
        steps,
        checkpoints,
        reparameterize: "Re-issue `steps` in order, each through its `reissue.method` \
                         + `reissue.path`, editing the numbers in `reissue.body`. Any \
                         body key listed in `reissue.symbolic_operands` holds a recipe-local \
                         entity token (`solid:0`) naming the step that PRODUCED it — bind \
                         each to the id your own re-issue of that step returned. A step \
                         with `reissue: null` states why in `reissue_absent_reason`; its \
                         `params` remain the verbatim recorded truth.",
    }
}

/// `GET /api/timeline/recipe/{branch_or_document}` — project a proven
/// build into a retrievable, re-parameterizable plan.
///
/// Read-only in every sense: no model is touched, no document is
/// activated, nothing is written. An unknown reference is a TYPED 404
/// (`ApiError::document_not_found`) — an empty recipe for a document that
/// does not exist would be exactly the silent wrong answer this kernel
/// refuses to give.
pub async fn get_recipe(
    State(state): State<AppState>,
    Path(reference): Path<String>,
    Query(window): Query<RecipeQuery>,
) -> Result<Json<RecipeResponse>, ApiError> {
    // Drain in-flight recorder ops so a recipe of the live branch reflects
    // every operation the client has issued, not just those the background
    // worker happened to have drained.
    let _ = state.timeline_recorder.settle().await;

    // 1. A live branch ref that actually exists wins — the freshest truth,
    //    and the same read `dependency-graph/{branch}` performs.
    if let Ok(branch_id) = resolve_branch_ref(&reference) {
        let live = {
            let timeline = state.timeline.read().await;
            timeline.get_branch(&branch_id).map(|_| {
                let events = timeline
                    .get_branch_events(&branch_id, None, None)
                    .unwrap_or_default();
                let label = branch_ref_string(&branch_id);
                let summaries: Vec<CheckpointSummary> = timeline
                    .list_checkpoints()
                    .into_iter()
                    .map(checkpoint_summary)
                    .filter(|c| c.branch_id == label)
                    .collect();
                (events, summaries, label)
            })
        };
        if let Some((events, summaries, label)) = live {
            let document = state.active_document.read().await.clone();
            return Ok(Json(build_recipe(
                RecipeSource {
                    kind: "live_branch",
                    reference: reference.clone(),
                    branch: label,
                    document: Some(document),
                    note: "projected from the LIVE in-memory timeline of the open \
                           document, after draining the recorder — it includes \
                           operations the durable writer may not have flushed yet.",
                },
                events,
                summaries,
                &window,
                0,
            )));
        }
    }

    // 2. The document currently open answers from the live timeline too:
    //    same log, and it is strictly fresher than its persisted copy.
    if *state.active_document.read().await == reference {
        let (events, summaries) = {
            let timeline = state.timeline.read().await;
            let branch = BranchId::main();
            let events = timeline
                .get_branch_events(&branch, None, None)
                .unwrap_or_default();
            let summaries: Vec<CheckpointSummary> = timeline
                .list_checkpoints()
                .into_iter()
                .map(checkpoint_summary)
                .collect();
            (events, summaries)
        };
        return Ok(Json(build_recipe(
            RecipeSource {
                kind: "live_branch",
                reference: reference.clone(),
                branch: "main".to_string(),
                document: Some(reference.clone()),
                note: "this document is the one currently open, so its recipe is \
                       projected from the LIVE in-memory timeline rather than from \
                       durable storage — the fresher of the two.",
            },
            events,
            summaries,
            &window,
            0,
        )));
    }

    // 3. Any OTHER registered document is read straight out of durable
    //    storage. No activation: retrieving a proven plan must never
    //    disturb the caller's live model.
    let known = state
        .database
        .load_documents()
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("could not read the document registry: {e}"),
            )
        })?
        .into_iter()
        .any(|r| r.id == reference);
    if !known {
        return Err(ApiError::document_not_found(&reference));
    }

    let rows = state
        .database
        .load_all_timeline_events(&reference)
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("could not read the persisted event log: {e}"),
            )
        })?;
    let mut events: Vec<TimelineEvent> = Vec::with_capacity(rows.len());
    let mut undecodable = 0usize;
    for row in &rows {
        match serde_json::from_value::<TimelineEvent>(row.data.clone()) {
            Ok(event) => events.push(event),
            Err(_) => undecodable += 1,
        }
    }
    let branches: std::collections::BTreeSet<String> = rows
        .iter()
        .map(|r| r.branch_id.clone().unwrap_or_else(|| "main".to_string()))
        .collect();
    let branch = match branches.len() {
        1 => branches
            .iter()
            .next()
            .cloned()
            .unwrap_or_else(|| "main".to_string()),
        _ => "*".to_string(),
    };

    let summaries: Vec<CheckpointSummary> = state
        .database
        .load_checkpoints(&reference)
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("could not read the persisted checkpoints: {e}"),
            )
        })?
        .into_iter()
        .filter_map(|record| {
            serde_json::from_value::<timeline_engine::Checkpoint>(record.data).ok()
        })
        .map(checkpoint_summary)
        .collect();

    Ok(Json(build_recipe(
        RecipeSource {
            kind: "durable_document",
            reference: reference.clone(),
            branch,
            document: Some(reference.clone()),
            note: "projected from the document's PERSISTED event log; the document \
                   was NOT opened and the live model was not touched.",
        },
        events,
        summaries,
        &window,
        undecodable,
    )))
}

#[cfg(test)]
mod undo_redo_entities_affected_tests {
    use super::*;
    use crate::durability_boot_tests::{dispatch, post};
    use crate::router_integration_tests::make_test_state;
    use axum::http::StatusCode;
    use serde_json::json;

    /// `entities_affected` on `POST /api/timeline/undo` must render the
    /// kernel ref (`"solid:1"`), not `EntityId`'s bare `Display` (a raw
    /// UUID) — the same rendering `event_refs` already gives the lineage
    /// map for the identical id, via `kernel_ref::render_ref` /
    /// `render_bare`. An agent reading the undo response could not
    /// otherwise recover which entity kind it just undid.
    #[tokio::test]
    async fn undo_response_renders_kernel_ref_not_a_bare_uuid() {
        let state = make_test_state().await;
        let (status, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "box create must 200; body = {body}");

        // Box creation lands more than one event on main (the kernel create
        // plus follow-on metadata such as `set_name`); walk undo backwards
        // until an event actually reports something affected — that is the
        // `create_box_3d` event, and it is what this test pins.
        let session_id = uuid::Uuid::new_v4().to_string();
        let mut body = serde_json::Value::Null;
        for _ in 0..10 {
            let (status, resp) = dispatch(
                &state,
                post(
                    "/api/timeline/undo",
                    json!({ "session_id": session_id.clone() }),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "undo must 200; body = {resp}");
            let non_empty = resp["entities_affected"]
                .as_array()
                .is_some_and(|a| !a.is_empty());
            body = resp;
            if non_empty {
                break;
            }
        }
        let affected = body["entities_affected"]
            .as_array()
            .expect("entities_affected must be an array");
        assert!(
            !affected.is_empty(),
            "undoing back through the box's events must eventually report the \
             created solid; last response = {body}"
        );
        let first = affected[0]
            .as_str()
            .expect("entities_affected[0] is a string");
        assert!(
            first.starts_with("solid:"),
            "entities_affected must render the kernel ref (\"solid:<n>\"), not a bare \
             UUID; got {first:?}"
        );
    }

    /// NIST CTC 01 defect (e): an undo whose rebuild SKIPS an event of the
    /// history is refused, typed, and commits nothing. Here the history holds
    /// an event replay cannot run (a raw `/api/timeline/record` primitive);
    /// undoing the box made after it would rebuild a model missing that
    /// event's work. Before the fix the rebuild was swapped in anyway and the
    /// undo answered success.
    ///
    /// Mutation proof: drop the `events_skipped > 0` refusal in
    /// `replay_undo_redo` and the undo answers `success: true`.
    #[tokio::test]
    async fn an_undo_whose_rebuild_skips_an_event_is_refused_and_commits_nothing() {
        let state = make_test_state().await;
        let (status, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "first box; body = {body}");
        let _ = state.timeline_recorder.settle().await;
        let recording_session = uuid::Uuid::new_v4().to_string();
        {
            let timeline = state.timeline.write().await;
            let head = timeline
                .applied_count(&timeline_engine::BranchId::main())
                .expect("applied head");
            timeline
                .update_session_position(
                    timeline_engine::SessionId::new(recording_session.clone()),
                    timeline_engine::BranchId::main(),
                    head,
                )
                .expect("seed the recording session at the head");
        }
        let session_id = uuid::Uuid::new_v4().to_string();
        let (status, body) = dispatch(
            &state,
            post(
                "/api/timeline/record",
                json!({
                    "session_id": recording_session,
                    "operation": {
                        "type": "CreatePrimitive",
                        "primitive_type": "box",
                        "parameters": {"width": 1.0, "depth": 1.0, "height": 1.0},
                    },
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "raw record; body = {body}");
        let (status, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 20.0, "depth": 20.0, "height": 20.0 }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "second box; body = {body}");
        let solids_before = state.model.read().await.solids.len();

        let (status, resp) = dispatch(
            &state,
            post("/api/timeline/undo", json!({ "session_id": session_id })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body = {resp}");
        assert_eq!(resp["success"], false, "the undo is refused; body = {resp}");
        assert_eq!(resp["error_code"], "branch_replay_refused", "body = {resp}");
        assert_eq!(resp["details"]["kind"], "events_skipped", "body = {resp}");
        assert_eq!(
            state.model.read().await.solids.len(),
            solids_before,
            "nothing was committed"
        );
    }
}

// ── Named design states + non-destructive time scrub ───────────────
//
// "Better-than-git" exploration slice 1 (2026-06-13). git can show you
// an old state only by checking it out; these two endpoints make the
// design history browsable IN PLACE:
//
//   GET /api/timeline/checkpoints           — named design states
//   GET /api/timeline/scrub/{branch}/{seq}  — the full scene AS OF
//                                             event `seq`, rebuilt in a
//                                             scratch model. READ-ONLY:
//                                             the live model, the
//                                             recorder, and the
//                                             viewport are untouched.
//
// The scrub payload is shaped like /api/scene/snapshot so any client
// that can render a snapshot can render a historical state — including
// an agent diffing two moments of the design without disturbing the
// user's scene.

/// Wire form of a [`timeline_engine::Checkpoint`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct CheckpointSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `[first, last]` event indices captured by the checkpoint.
    ///
    /// ★ This is a RESTORE MARKER, not an authorship span. Per
    /// `Timeline::create_checkpoint`'s contract it is
    /// `(min_sequence, max_sequence)` over every event on the branch, so
    /// replaying `[0, last]` reproduces the state. On a branch that starts
    /// at 0 that makes `first` always 0, and successive checkpoints NEST
    /// rather than partition: `[0,8] [0,17] [0,36] [0,45] [0,47] [0,72]`.
    /// Correct for restoring; useless for "which decision produced this
    /// operation". Use `covers` for that.
    pub event_range: [u64; 2],
    /// `[first, last]` events this decision actually AUTHORED — the span
    /// since the previous checkpoint on the same branch, so consecutive
    /// checkpoints partition the branch instead of nesting.
    ///
    /// Derived at read time from the ordered checkpoint list rather than
    /// stored: it is a pure function of `event_range` plus ordering, so
    /// deriving it cannot drift from the stored data, needs no migration,
    /// and leaves the restore contract above untouched. The first
    /// checkpoint on a branch keeps `event_range.0` as its start.
    ///
    /// Why it matters: attributing intent by `event_range` alone credits
    /// an operation to whichever checkpoint sorts last among those whose
    /// range covers it — which, since they all start at 0, is the most
    /// RECENT one. The bolt-circle operations get labelled with the
    /// raised-face decision. A confidently wrong label is worse than none.
    pub covers: [u64; 2],
    /// The branch the checkpoint was created against — `"main"` for the
    /// trunk, otherwise the branch UUID. `event_range` indexes into
    /// THIS branch's sequence numbers; without it a consumer could only
    /// overlay declared intent onto the main lane, mis-attributing a
    /// child branch's numbers to the trunk's events. ADDITIVE field:
    /// `Timeline.tsx` / `TimelineDecisions.tsx` predate it and keep
    /// working untouched (extra JSON fields are ignored).
    pub branch_id: String,
    pub author: String,
    pub timestamp: String,
    pub tags: Vec<String>,
    /// This checkpoint closed the previous intent with unverified mutating
    /// work under it via the MCP gate's explicit `skip_verification: true`
    /// escape (see [`timeline_engine::Checkpoint::skip_verification`]).
    /// `false` for every checkpoint recorded before this field existed —
    /// the honest reading, since the escape did not exist to have been
    /// taken. Makes the escape genuinely RETRIEVABLE, not merely accepted:
    /// an agent (or a human reviewing the timeline) can list checkpoints and
    /// see which ones closed unverified work on purpose.
    pub skip_verification: bool,
}

/// The wire spelling for a branch reference: the well-known label
/// `"main"` for the trunk (what `resolve_branch_ref` accepts back),
/// otherwise the branch UUID.
pub(crate) fn branch_ref_string(branch: &BranchId) -> String {
    if branch.is_main() {
        "main".to_string()
    } else {
        branch.to_string()
    }
}

/// Fill each summary's `covers` span: per BRANCH, order the checkpoints by
/// the end of their restore marker and hand each one the events since the
/// previous checkpoint ended. Per branch and not globally, because
/// `event_range` indexes into its own branch's sequence numbers — mixing
/// branches would let a sibling's numbers truncate this one's span.
///
/// Ties (two checkpoints ending on the same event, i.e. a decision that
/// authored nothing new) yield an EMPTY span `[end + 1, end]` where first >
/// last. That is deliberate: it is the honest representation of "this
/// declaration covers no operations of its own", and it makes the reader's
/// `first <= seq <= last` test naturally match nothing rather than silently
/// claiming its predecessor's work.
fn fill_covers(summaries: &mut [CheckpointSummary]) {
    use std::collections::HashMap;
    let mut by_branch: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, s) in summaries.iter().enumerate() {
        by_branch.entry(s.branch_id.clone()).or_default().push(i);
    }
    for idxs in by_branch.values_mut() {
        idxs.sort_by_key(|&i| summaries[i].event_range[1]);
        let mut prev_end: Option<u64> = None;
        for &i in idxs.iter() {
            let end = summaries[i].event_range[1];
            let start = match prev_end {
                // Saturating: a checkpoint ending at u64::MAX cannot
                // produce a start beyond it, and an empty span is the
                // correct answer there too.
                Some(p) => p.saturating_add(1),
                None => summaries[i].event_range[0],
            };
            summaries[i].covers = [start, end];
            prev_end = Some(end);
        }
    }
}

/// `GET /api/timeline/checkpoints` — list named design states.
pub async fn list_checkpoints(State(state): State<AppState>) -> Json<Vec<CheckpointSummary>> {
    let timeline = state.timeline.read().await;
    let mut out: Vec<CheckpointSummary> = timeline
        .list_checkpoints()
        .into_iter()
        .map(|c| CheckpointSummary {
            id: c.id.to_string(),
            name: c.name,
            description: c.description,
            event_range: [c.event_range.0, c.event_range.1],
            // Placeholder; `fill_covers` below is the only writer.
            covers: [c.event_range.0, c.event_range.1],
            branch_id: branch_ref_string(&c.branch_id),
            author: author_label(&c.author),
            timestamp: c.timestamp.to_rfc3339(),
            tags: c.tags,
            skip_verification: c.skip_verification,
        })
        .collect();
    fill_covers(&mut out);
    Json(out)
}

/// `GET /api/timeline/scrub/{branch_id}/{sequence}` — rebuild the
/// scene as of event `sequence` (inclusive) on `branch_id`, in a
/// scratch model, and return it snapshot-shaped. Mutates nothing.
/// Query for [`scrub_timeline`]: `format=bin` for the binary answer.
#[derive(Deserialize, Default)]
pub struct ScrubQuery {
    #[serde(default)]
    pub format: Option<String>,
}

/// The binary form of a step's meshes (`RSCB` v1, little-endian): the magic
/// `RSCB`, a u32 version (1), a u32 length and that many bytes of JSON
/// (`{"at_sequence", "objects": [{"id", "name", "nv", "ni", "nn", "nf"}]}`),
/// zero padding to a 4-byte boundary, then per object in order its vertices
/// (f32 × nv), indices (u32 × ni), normals (f32 × nn) and face ids (u32 × nf).
/// The app reads the arrays in place -- no text to parse -- which for a
/// 3 MB step is most of the cost of showing it.
fn scrub_binary(
    sequence: u64,
    meshes: &[(String, String, Vec<f32>, Vec<u32>, Vec<f32>, Vec<u32>)],
) -> Vec<u8> {
    let header = serde_json::json!({
        "at_sequence": sequence,
        "objects": meshes
            .iter()
            .map(|(id, name, v, i, n, f)| serde_json::json!({
                "id": id, "name": name,
                "nv": v.len(), "ni": i.len(), "nn": n.len(), "nf": f.len(),
            }))
            .collect::<Vec<_>>(),
    });
    let json = serde_json::to_vec(&header).unwrap_or_default();
    let arrays: usize = meshes
        .iter()
        .map(|(_, _, v, i, n, f)| 4 * (v.len() + i.len() + n.len() + f.len()))
        .sum();
    let mut out = Vec::with_capacity(16 + json.len() + arrays);
    out.extend_from_slice(b"RSCB");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    for (_, _, v, i, n, f) in meshes {
        for x in v {
            out.extend_from_slice(&x.to_le_bytes());
        }
        for x in i {
            out.extend_from_slice(&x.to_le_bytes());
        }
        for x in n {
            out.extend_from_slice(&x.to_le_bytes());
        }
        for x in f {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    out
}

pub async fn scrub_timeline(
    State(state): State<AppState>,
    Path((branch_ref, sequence)): Path<(String, u64)>,
    Query(q): Query<ScrubQuery>,
) -> Result<axum::response::Response, ApiError> {
    // Drain in-flight recorder ops so "as of event N" is exact even
    // for events recorded microseconds ago.
    let _ = state.timeline_recorder.settle().await;

    let (total, events) = {
        let timeline = state.timeline.read().await;
        let branch_id = resolve_branch_ref_typed(&branch_ref)?;
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(|_| branch_has_no_history(&branch_ref))?;
        all.sort_by_key(|e| e.sequence_number);
        let total = all.len();
        all.retain(|e| e.sequence_number <= sequence);
        (total, all)
    };

    // A step's meshes are kept with its frame (`presentation_key` of the
    // prefix's frame key): sliding back and forth re-reads them instead of
    // re-replaying, re-tessellating and re-encoding the part on every visit.
    let geometry_key = timeline_engine::frames::FrameCache::key_of(&events);

    // Binary: the same meshes as raw arrays, kept with the frame.
    if q.format.as_deref() == Some("bin") {
        use axum::response::IntoResponse;
        let bkey =
            timeline_engine::frames::FrameCache::presentation_key(&geometry_key, "scrub-bin-v1");
        let (bytes, cache) = match state.frames.presentation(&bkey) {
            Some(b) => (b, "hit"),
            None => {
                let frames = state.frames.clone();
                let b = tokio::task::spawn_blocking(move || {
                    let (scratch, _outcome, _stats) = frames.replay(&events);
                    let tess = geometry_engine::tessellation::TessellationParams::default();
                    let meshes: Vec<(String, String, Vec<f32>, Vec<u32>, Vec<f32>, Vec<u32>)> =
                        scratch
                            .solids
                            .iter()
                            .filter_map(|(solid_id, solid)| {
                                let mesh = geometry_engine::tessellation::tessellate_solid(
                                    solid, &scratch, &tess,
                                );
                                if mesh.triangles.is_empty() {
                                    return None;
                                }
                                let (v, i, n, f) = crate::flatten_tri_mesh(&mesh);
                                Some((
                                    format!("scrub:{solid_id}"),
                                    format!("solid {solid_id} @ event {sequence}"),
                                    v,
                                    i,
                                    n,
                                    f,
                                ))
                            })
                            .collect();
                    frames.store_presentation(bkey, scrub_binary(sequence, &meshes))
                })
                .await
                .map_err(|_| {
                    ApiError::new(
                        ErrorCode::Internal,
                        "scrub: building the frame at this step failed",
                    )
                })?;
                (b, "miss")
            }
        };
        return Ok((
            [
                (axum::http::header::CONTENT_TYPE, "application/octet-stream"),
                (
                    axum::http::HeaderName::from_static("x-roshera-frame-cache"),
                    cache,
                ),
            ],
            bytes.as_ref().clone(),
        )
            .into_response());
    }

    let pkey = timeline_engine::frames::FrameCache::presentation_key(&geometry_key, "scrub-v1");
    let prefix_len = events.len();
    let (fragment, frames_json) = match state.frames.presentation(&pkey) {
        Some(bytes) => (
            bytes,
            serde_json::json!({
                "events_reused": prefix_len,
                "events_reexecuted": 0,
                "step_cached": true,
            }),
        ),
        None => {
            // Rebuild into a SCRATCH model — the live model handle is never
            // touched, which is the whole point of a scrub. Stepping through
            // the timeline reads stored frames; only positions never shot
            // before are replayed (and stored).
            let frames = state.frames.clone();
            let (bytes, frames_json) = tokio::task::spawn_blocking(move || {
                let (scratch, outcome, frame_stats) = frames.replay(&events);
                let tess_params = geometry_engine::tessellation::TessellationParams::default();
                let mut objects = Vec::new();
                for (solid_id, solid) in scratch.solids.iter() {
                    let mesh = geometry_engine::tessellation::tessellate_solid(
                        solid,
                        &scratch,
                        &tess_params,
                    );
                    if mesh.triangles.is_empty() {
                        continue;
                    }
                    let (vertices, indices, normals, face_ids) = crate::flatten_tri_mesh(&mesh);
                    objects.push(serde_json::json!({
                        // Synthetic id: scrub views are ephemeral and own no
                        // UUID mappings in the live registry.
                        "id": format!("scrub:{}", solid_id),
                        "name": format!("solid {} @ event {}", solid_id, sequence),
                        "mesh": {
                            "vertices": vertices,
                            "indices":  indices,
                            "normals":  normals,
                            "face_ids": face_ids,
                        },
                        "analytical_geometry": serde_json::Value::Null,
                        "transform": serde_json::Value::Null,
                    }));
                }
                // Assembly documents as of this event — replay rebuilds them
                // alongside the scratch model (assemblies are event-sourced,
                // kinematic-assembly campaign Slice 1). Compact projection.
                let assemblies: Vec<serde_json::Value> = outcome
                    .assemblies
                    .assemblies
                    .values()
                    .map(|a| {
                        serde_json::json!({
                            "id": a.id,
                            "name": a.name,
                            "instance_count": a.instance_count(),
                            "unique_part_count": a.unique_part_count(),
                        })
                    })
                    .collect();
                // The step's own part of the answer, stored as the JSON
                // members it contributes (no surrounding braces), so a cached
                // visit splices it in without decoding it.
                let whole = serde_json::to_vec(&serde_json::json!({
                    "events_applied": outcome.events_applied,
                    "events_skipped": outcome.events_skipped,
                    "objects": objects,
                    "assemblies": assemblies,
                }))
                .unwrap_or_else(|_| b"{}".to_vec());
                let members = whole
                    .get(1..whole.len().saturating_sub(1))
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default();
                let bytes = frames.store_presentation(pkey, members);
                let frames_json = serde_json::json!({
                    "events_reused": frame_stats.events_reused,
                    "events_reexecuted": frame_stats.events_reexecuted,
                    "step_cached": false,
                });
                (bytes, frames_json)
            })
            .await
            .map_err(|_| {
                ApiError::new(
                    ErrorCode::Internal,
                    "scrub: building the frame at this step failed",
                )
            })?;
            (bytes, frames_json)
        }
    };
    let head = serde_json::to_vec(&serde_json::json!({
        "branch": branch_ref,
        "at_sequence": sequence,
        "events_total": total,
        "frames": frames_json,
    }))
    .map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "scrub: building the frame at this step failed",
        )
    })?;
    // `head` is a JSON object: open it, add the step's members, close it.
    let mut out = Vec::with_capacity(head.len() + fragment.len() + 2);
    out.extend_from_slice(head.get(..head.len().saturating_sub(1)).unwrap_or_default());
    if !fragment.is_empty() {
        out.push(b',');
        out.extend_from_slice(&fragment);
    }
    out.push(b'}');
    use axum::response::IntoResponse;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        out,
    )
        .into_response())
}

#[cfg(test)]
mod lineage_map_tests {
    use super::*;
    use timeline_engine::{
        CreatedEntity, EntityReference, EntityType, OperationOutputs, ValidationRequirement,
    };

    fn window() -> LineageWindow {
        LineageWindow {
            start: 0,
            limit: 500,
            returned: 0,
            truncated: false,
        }
    }

    /// A kernel-shaped event: `Operation::Generic` carrying the wire
    /// envelope `recorder_bridge::to_timeline_operation` actually writes
    /// (`"deleted"` present only when the op removed something).
    fn wire_event(
        seq: u64,
        kind: &str,
        inputs: &[&str],
        outputs: &[&str],
        deleted: &[&str],
    ) -> TimelineEvent {
        let mut envelope = serde_json::json!({
            "params": {},
            "inputs": inputs,
            "outputs": outputs,
        });
        if !deleted.is_empty() {
            envelope["deleted"] = serde_json::json!(deleted);
        }
        TimelineEvent {
            id: EventId::new(),
            sequence_number: seq,
            timestamp: chrono::Utc::now(),
            author: Author::System,
            operation: Operation::Generic {
                command_type: kind.to_string(),
                parameters: envelope,
            },
            inputs: OperationInputs::default(),
            outputs: OperationOutputs::default(),
            metadata: EventMetadata::default(),
        }
    }

    fn map_of(events: &[TimelineEvent]) -> LineageMapResponse {
        match lineage_map("main".to_string(), events, window()) {
            Ok(map) => map,
            Err(e) => panic!("lineage map must build for an acyclic slice: {e}"),
        }
    }

    /// `(from_seq, to_seq, via, kind)` for every edge — sequence numbers
    /// read far better in a failure message than event UUIDs.
    fn edge_view(map: &LineageMapResponse) -> Vec<(u64, u64, String, LineageEdgeKind)> {
        let seq_of = |id: &str| -> u64 {
            map.nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.sequence_number)
                .unwrap_or(u64::MAX)
        };
        let mut view: Vec<(u64, u64, String, LineageEdgeKind)> = map
            .edges
            .iter()
            .map(|e| (seq_of(&e.from), seq_of(&e.to), e.via.clone(), e.kind))
            .collect();
        view.sort();
        view
    }

    /// THE document from the brief: box → cylinder → boolean → fillet.
    /// The edges must be the REAL input→output relationships, and the
    /// boolean must carry TWO in-edges (one per operand) — the join that
    /// contiguous-run grouping could never express.
    #[test]
    fn box_cylinder_boolean_fillet_produces_the_real_lineage_edges() {
        // Wire shapes taken from the kernel's own recorders:
        // `boolean.rs:747` (two input solids, one output, both operands
        // deleted) and `fillet.rs:1235` (input solid, SAME solid back out
        // plus the new fillet faces — identity is preserved).
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            wire_event(2, "create_cylinder_3d", &[], &["solid:2"], &[]),
            wire_event(
                3,
                "boolean_operation",
                &["solid:1", "solid:2"],
                &["solid:3"],
                &["solid:1", "solid:2"],
            ),
            wire_event(
                4,
                "fillet_edges",
                &["solid:3"],
                &["solid:3", "face:20"],
                &[],
            ),
        ];
        let map = map_of(&events);

        assert_eq!(
            edge_view(&map),
            vec![
                (1, 3, "solid:1".to_string(), LineageEdgeKind::Flow),
                (2, 3, "solid:2".to_string(), LineageEdgeKind::Flow),
                (3, 4, "solid:3".to_string(), LineageEdgeKind::Flow),
            ],
            "edges must be the recorded input→output relationships: both operands \
             flow into the boolean, and the boolean's result flows into the fillet. \
             The operand retirements collapse onto the same two pairs — a consumed-\
             and-deleted operand is ONE edge, not two."
        );

        // The join, stated directly.
        let boolean = map
            .nodes
            .iter()
            .find(|n| n.sequence_number == 3)
            .expect("boolean node");
        let into_boolean: Vec<&LineageMapEdge> =
            map.edges.iter().filter(|e| e.to == boolean.id).collect();
        assert_eq!(
            into_boolean.len(),
            2,
            "the boolean consumes two solids, so its node has two input edges"
        );
        let mut via: Vec<&str> = into_boolean.iter().map(|e| e.via.as_str()).collect();
        via.sort_unstable();
        assert_eq!(via, vec!["solid:1", "solid:2"]);
        assert_eq!(boolean.deleted, vec!["solid:1", "solid:2"]);

        // Every event here recorded refs, so nothing is unlinked, and the
        // two creates are ROOTS (no inputs) — not the same fact.
        assert!(map.nodes.iter().all(|n| n.linked));
        assert!(map.nodes[0].inputs.is_empty() && !map.nodes[0].outputs.is_empty());
    }

    /// The chain the brief names: box → fillet → chamfer on ONE solid.
    /// fillet/chamfer preserve the `SolidId` (`solids.get_mut`), so the
    /// entity-level DAG suppresses the `solid:1 → solid:1` self-edge; the
    /// continuation rule is what keeps the chain connected.
    #[test]
    fn identity_preserving_chain_reads_as_one_connected_chain() {
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            wire_event(
                2,
                "fillet_edges",
                &["solid:1"],
                &["solid:1", "face:20"],
                &[],
            ),
            wire_event(
                3,
                "chamfer_edges",
                &["solid:1"],
                &["solid:1", "face:30"],
                &[],
            ),
        ];
        let map = map_of(&events);

        assert_eq!(
            edge_view(&map),
            vec![
                (1, 2, "solid:1".to_string(), LineageEdgeKind::Flow),
                (2, 3, "solid:1".to_string(), LineageEdgeKind::Flow),
            ],
            "box → fillet → chamfer on the same solid is ONE chain of two edges — \
             not three unconnected cards, and not a chamfer parented to the box"
        );
    }

    /// A delete records an input and no output at all — it must still be
    /// attached to the thing it retired, and drawn as an ending.
    #[test]
    fn a_deletion_is_a_retire_edge_not_an_edgeless_node() {
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            // `delete_solid`'s real shape: the doomed solid is both an
            // input and a deletion.
            wire_event(2, "delete_solid", &["solid:1"], &[], &["solid:1"]),
        ];
        let map = map_of(&events);

        assert_eq!(
            edge_view(&map),
            vec![(1, 2, "solid:1".to_string(), LineageEdgeKind::Flow)],
            "the delete consumed solid:1, so the flow edge already states the link; \
             the retire edge must not double it"
        );

        // A delete that never listed its victim as an input still links.
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            wire_event(2, "datum_delete", &[], &[], &["solid:1"]),
        ];
        assert_eq!(
            edge_view(&map_of(&events)),
            vec![(1, 2, "solid:1".to_string(), LineageEdgeKind::Retire)],
            "a deletion with no recorded input is still lineage — a RETIRE edge, \
             visibly an ending rather than a continuation"
        );
    }

    /// An event that recorded no refs is reported unlinked — and a
    /// constructive root is NOT. Conflating the two is the failure mode
    /// this flag exists to prevent.
    #[test]
    fn an_event_with_no_recorded_refs_is_unlinked_but_a_root_is_not() {
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            // A checkpoint / parameter bind: parameters, no entity refs.
            TimelineEvent {
                id: EventId::new(),
                sequence_number: 2,
                timestamp: chrono::Utc::now(),
                author: Author::System,
                operation: Operation::Generic {
                    command_type: "timeline.checkpoint".to_string(),
                    parameters: serde_json::json!({ "params": { "name": "bolt circle" } }),
                },
                inputs: OperationInputs::default(),
                outputs: OperationOutputs::default(),
                metadata: EventMetadata::default(),
            },
            wire_event(3, "create_sphere_3d", &[], &["solid:2"], &[]),
        ];
        let map = map_of(&events);

        let checkpoint = &map.nodes[1];
        assert!(
            !checkpoint.linked,
            "an event with no recorded refs must report linked:false so the map can \
             draw it unattached instead of chaining it to its neighbour"
        );
        assert!(map.nodes[0].linked && map.nodes[2].linked);
        assert!(
            map.edges.is_empty(),
            "nothing here derives from anything else — adjacency is NOT lineage"
        );
    }

    /// A cycle is a typed refusal, never an empty graph.
    #[test]
    fn a_cycle_surfaces_as_the_typed_error_not_an_empty_graph() {
        // Entity-id reuse manufactures solid:1 → solid:2 → solid:1.
        let events = vec![
            wire_event(1, "op_a", &["solid:1"], &["solid:2"], &[]),
            wire_event(2, "op_b", &["solid:2"], &["solid:1"], &[]),
        ];
        match lineage_map("main".to_string(), &events, window()) {
            Err(timeline_engine::LineageError::CycleDetected { entities }) => {
                let named: Vec<&str> = entities.iter().map(|e| e.as_str()).collect();
                assert_eq!(named, vec!["solid:1", "solid:2"]);
            }
            Ok(map) => panic!(
                "a cyclic log must REFUSE, not render {} nodes / {} edges",
                map.nodes.len(),
                map.edges.len()
            ),
        }
    }

    /// **Consolidation guard.** This module reads the event ref channels a
    /// second time (`event_refs`) so the map can show what an op consumed
    /// even when that produced no edge. Two readers drift; this test makes
    /// drift impossible to land silently by asserting, in BOTH directions,
    /// that `inputs × outputs` (minus the suppressed self-pair) is exactly
    /// the edge set `LineageGraph` attributes to the same event.
    ///
    /// Same guard shape as `regex_copies_agree_across_the_three_packages`
    /// below: the copies are not hand-synced on trust.
    #[test]
    fn event_refs_reproduce_the_lineage_graph_edges() {
        use std::collections::BTreeSet;

        let sketch = EntityId::new();
        let solid = EntityId::new();
        let events = vec![
            wire_event(1, "create_box_3d", &[], &["solid:1"], &[]),
            wire_event(2, "create_cylinder_3d", &[], &["solid:2"], &[]),
            wire_event(
                3,
                "boolean_operation",
                &["solid:1", "solid:2"],
                &["solid:3"],
                &["solid:1", "solid:2"],
            ),
            wire_event(
                4,
                "fillet_edges",
                &["solid:3", "edge:7"],
                &["solid:3", "face:20"],
                &[],
            ),
            wire_event(5, "delete_solid", &["solid:3"], &[], &["solid:3"]),
            // Typed channels too — created / modified / deleted / required.
            TimelineEvent {
                id: EventId::new(),
                sequence_number: 6,
                timestamp: chrono::Utc::now(),
                author: Author::System,
                operation: Operation::Generic {
                    command_type: "typed_create".to_string(),
                    parameters: serde_json::json!({ "params": {} }),
                },
                inputs: OperationInputs::default(),
                outputs: OperationOutputs {
                    created: vec![CreatedEntity {
                        id: sketch,
                        entity_type: EntityType::Sketch,
                        name: None,
                    }],
                    modified: Vec::new(),
                    deleted: Vec::new(),
                    side_effects: Vec::new(),
                },
                metadata: EventMetadata::default(),
            },
            TimelineEvent {
                id: EventId::new(),
                sequence_number: 7,
                timestamp: chrono::Utc::now(),
                author: Author::System,
                operation: Operation::Generic {
                    command_type: "typed_extrude".to_string(),
                    parameters: serde_json::json!({ "params": {} }),
                },
                inputs: OperationInputs {
                    required_entities: vec![EntityReference {
                        id: sketch,
                        expected_type: EntityType::Sketch,
                        validation: ValidationRequirement::MustExist,
                    }],
                    optional_entities: Vec::new(),
                    parameters: serde_json::Value::Null,
                },
                outputs: OperationOutputs {
                    created: vec![CreatedEntity {
                        id: solid,
                        entity_type: EntityType::Solid,
                        name: None,
                    }],
                    modified: Vec::new(),
                    deleted: Vec::new(),
                    side_effects: Vec::new(),
                },
                metadata: EventMetadata::default(),
            },
            TimelineEvent {
                id: EventId::new(),
                sequence_number: 8,
                timestamp: chrono::Utc::now(),
                author: Author::System,
                operation: Operation::Generic {
                    command_type: "typed_modify".to_string(),
                    parameters: serde_json::json!({ "params": {} }),
                },
                inputs: OperationInputs::default(),
                outputs: OperationOutputs {
                    created: Vec::new(),
                    modified: vec![solid],
                    deleted: Vec::new(),
                    side_effects: Vec::new(),
                },
                metadata: EventMetadata::default(),
            },
        ];

        let map = map_of(&events);
        let graph = match LineageGraph::build(&events) {
            Ok(g) => g,
            Err(e) => panic!("fixture must be acyclic: {e}"),
        };

        for node in &map.nodes {
            let mut ours: BTreeSet<(String, String)> = BTreeSet::new();
            for i in &node.inputs {
                for o in &node.outputs {
                    if i != o {
                        ours.insert((i.clone(), o.clone()));
                    }
                }
            }
            let theirs: BTreeSet<(String, String)> = graph
                .edges()
                .iter()
                .filter(|e| e.event.event_id.to_string() == node.id)
                .map(|e| (e.from.as_str().to_string(), e.to.as_str().to_string()))
                .collect();
            assert_eq!(
                ours, theirs,
                "event {} ({}) — this module's inputs×outputs must be EXACTLY the \
                 edges LineageGraph attributes to it. A mismatch means the two ref \
                 readers have drifted and the map is showing a different lineage \
                 than the kernel's own projection.",
                node.sequence_number, node.operation_type
            );
        }

        // And the deletion channel, which produces no entity edge at all:
        // the graph cannot state it, so the map's own reading is the only
        // record — pin it explicitly.
        let deleting = &map.nodes[4];
        assert_eq!(deleting.deleted, vec!["solid:3"]);
        assert_eq!(map.entity_count, graph.nodes().len());
    }
}

#[cfg(test)]
mod affected_parts_tests {
    use super::*;

    /// A kernel-path `TimelineEvent`, built the SAME way production events
    /// are: a `Operation::Generic` wire envelope run through
    /// `kernel_ref::project_envelope` — the exact call `Timeline::
    /// lineage_channels` makes when the event is recorded. This is what
    /// makes these fixtures pin `affected_solids` against the real
    /// projection rather than a hand-built shortcut that proves nothing
    /// about production. (Pre-refactor, these same four cases were pinned
    /// against `affected_solids(&op_json)` reading the JSON crawl
    /// `lineage_from_operation`; the expected values below are unchanged —
    /// that is the before/after pin gap 3 requires.)
    fn kernel_event(inputs: &[&str], outputs: &[&str]) -> TimelineEvent {
        let parameters = serde_json::json!({
            "command_type": "test_op",
            "params": {},
            "inputs": inputs,
            "outputs": outputs,
        });
        let (typed_inputs, typed_outputs) =
            timeline_engine::kernel_ref::project_envelope(&parameters)
                .expect("fixture envelope must project onto the typed channels");
        TimelineEvent {
            id: EventId::new(),
            sequence_number: 1,
            timestamp: chrono::Utc::now(),
            author: Author::System,
            operation: Operation::Generic {
                command_type: "test_op".to_string(),
                parameters,
            },
            inputs: typed_inputs,
            outputs: typed_outputs,
            metadata: EventMetadata::default(),
        }
    }

    #[test]
    fn boolean_lands_on_produced_solid_not_consumed_operands() {
        // A boolean consumes solid:0 + solid:1 and produces solid:2. The event
        // belongs on solid:2's lane ONLY — the operands are inputs, not parts
        // this op affected. (Mutation guard: an impl that read `inputs` instead
        // of `outputs` returns [solid:0, solid:1] and fails here.)
        let event = kernel_event(&["solid:0", "solid:1"], &["solid:2"]);
        let parts = affected_solids(&event);
        assert_eq!(parts, vec!["solid:2".to_string()]);
        assert!(!parts.contains(&"solid:0".to_string()));
        assert!(!parts.contains(&"solid:1".to_string()));
    }

    #[test]
    fn fillet_keeps_solid_drops_face_sub_entities() {
        // fillet/chamfer record outputs [solid, ...new faces]; a face is not a
        // part and must never become a phantom lane. (Mutation guard: an impl
        // without the `solid:` filter returns the faces too and fails.)
        let event = kernel_event(&["solid:0"], &["solid:0", "face:5", "face:6"]);
        assert_eq!(affected_solids(&event), vec!["solid:0".to_string()]);
    }

    #[test]
    fn drawing_and_mould_have_no_part_lane() {
        // A drawing's wire outputs use the `drawing:*` kind, which
        // `kernel_ref` does not recognise (it is not a kernel entity kind),
        // so `project_envelope` refuses the whole event and production
        // (`Timeline::lineage_channels`) substitutes empty typed channels —
        // reproduced directly here rather than via `kernel_event`, which
        // would panic on the same refusal. A parameter-mould (no output at
        // all) is the ordinary empty case. Both belong in the session lane
        // (empty affected_parts), never on a solid lane.
        let drawing = TimelineEvent {
            id: EventId::new(),
            sequence_number: 1,
            timestamp: chrono::Utc::now(),
            author: Author::System,
            operation: Operation::Generic {
                command_type: "make_drawing".to_string(),
                parameters: serde_json::json!({
                    "outputs": ["drawing:a28f4179-aa3c-4752-b680-b975a6fe3496"],
                }),
            },
            inputs: OperationInputs::default(),
            outputs: timeline_engine::OperationOutputs::default(),
            metadata: EventMetadata::default(),
        };
        assert!(affected_solids(&drawing).is_empty());

        let mould = kernel_event(&[], &[]);
        assert!(affected_solids(&mould).is_empty());
    }

    #[test]
    fn multi_solid_output_lands_on_each_lane_deduped() {
        // A split-style op producing two solids lands on both lanes; a repeated
        // id is de-duplicated, first-seen order preserved.
        let event = kernel_event(&["solid:9"], &["solid:3", "solid:4", "solid:3"]);
        assert_eq!(
            affected_solids(&event),
            vec!["solid:3".to_string(), "solid:4".to_string()]
        );
    }

    #[test]
    fn order_is_first_seen_not_lexicographic() {
        // "solid:10" sorts BEFORE "solid:2" lexicographically. First-seen
        // wire order must still put solid:2 first — the swimlane grouping
        // key is documented as first-seen-order-preserving. (Mutation
        // guard: an impl that routes through a sorted-set union, e.g.
        // `event_refs`'s BTreeSet, returns ["solid:10", "solid:2"] and
        // fails here.)
        let event = kernel_event(&["solid:9"], &["solid:2", "solid:10"]);
        assert_eq!(
            affected_solids(&event),
            vec!["solid:2".to_string(), "solid:10".to_string()]
        );
    }
}

/// Item 1 (2026-08-01 audit): the REST route is the floor beneath the
/// MCP gate and the frontend picker — these tests pin the floor
/// itself. Every `refused` case FAILS without `checkpoint_name_refusal`
/// wired into `create_checkpoint` (the route accepted any string), and
/// the clock-reading cases fail against a port of the MCP regex alone
/// (its tail accepts only a plain ordinal — the hole the frontend
/// found and patched first).
#[cfg(test)]
mod checkpoint_name_gate_tests {
    use super::*;
    use crate::error_catalog::ErrorCode;

    fn refused(name: &str) -> bool {
        checkpoint_name_refusal(name).is_some()
    }

    #[test]
    fn sequence_position_names_are_refused() {
        for bad in [
            "step 3",
            "cp 2",
            "7",
            "checkpoint",
            "op-2",
            "Checkpoint #4",
            "wip",
            "tmp 12",
            "",
            "   ",
        ] {
            assert!(refused(bad), "'{bad}' names a position, must be refused");
        }
    }

    /// The hole the MCP regex has and the frontend already patched:
    /// a clock or date reading is named-nothing. All three layers now
    /// agree.
    #[test]
    fn clock_and_date_readings_are_refused() {
        for bad in [
            "Checkpoint 9:59:36 PM",
            "checkpoint 9:59",
            "10:05",
            "10:05 am",
            "2026-08-01",
            "cp 12/31/26",
            "op 8.1.26",
        ] {
            assert!(
                refused(bad),
                "'{bad}' is a clock/date reading, must be refused"
            );
        }
    }

    #[test]
    fn real_intent_phrases_pass() {
        for good in [
            "bolt circle 8 x D18 on D160 B.C.",
            "M8 clearance holes, close fit, 4x base corners",
            "cut cylinders",
            "50 mm cube, base square centred on origin, extruded +Z",
            "counterbore relief before flange blend",
        ] {
            assert!(
                checkpoint_name_refusal(good).is_none(),
                "'{good}' is a real intent phrase, must pass"
            );
        }
    }

    /// The checkpoint-name rule exists in THREE packages — here, the MCP
    /// gate (`roshera-mcp/src/gates.ts`) and the frontend picker
    /// (`roshera-app/src/lib/timeline-events.ts`) — because Rust and two
    /// separately-built TypeScript bundles cannot share one constant. A
    /// hand-synced copy with no test is a future bug, so this test embeds
    /// both TypeScript sources at compile time, extracts their regex
    /// literals, and fails if any copy's pattern text differs from the
    /// Rust consts. Verified equivalent behaviourally on a 38-name corpus
    /// across all three engines on 2026-08-02 (0 disagreements).
    ///
    /// Known, accepted engine-semantics gap the textual check cannot see:
    /// Rust's `\d`/`\s` are Unicode-aware while JavaScript's are ASCII, so
    /// this floor refuses slightly MORE than the TS layers (e.g. a name
    /// that is a bare Arabic-Indic numeral). The floor being the strictest
    /// layer is the safe direction; the reverse would be a hole.
    #[test]
    fn regex_copies_agree_across_the_three_packages() {
        // Path anchors: this file is api-server/src/handlers/timeline.rs,
        // four levels below the repo root.
        let mcp_src = include_str!("../../../../roshera-mcp/src/gates.ts");
        let app_src = include_str!("../../../../roshera-app/src/lib/timeline-events.ts");

        /// The `^...$` body of `const <ident> = /^...$/i` in a TS source.
        /// `None` (a failed assert) means the declaration moved or was
        /// renamed — which is exactly a sync break, so the test fails.
        fn ts_regex_literal(source: &str, ident: &str) -> Option<String> {
            let decl = source.find(&format!("{ident} ="))?;
            let rest = &source[decl..];
            let start = rest.find("/^")?;
            let body = &rest[start + 1..];
            let end = body.find("$/i")?;
            Some(body[..end + 1].to_string())
        }

        for (ident, rust_pattern) in [
            ("GENERIC_CHECKPOINT_NAME", GENERIC_CHECKPOINT_NAME_PATTERN),
            ("CLOCK_CHECKPOINT_NAME", CLOCK_CHECKPOINT_NAME_PATTERN),
        ] {
            // The Rust pattern carries case-insensitivity inline; the TS
            // literals carry it as the /i flag.
            let rust_body = rust_pattern.strip_prefix("(?i)").map(str::to_string);
            assert!(
                rust_body.is_some(),
                "{ident}: Rust pattern must start with (?i) — it mirrors the TS /i flag"
            );
            for (package, source) in [
                ("roshera-mcp/src/gates.ts", mcp_src),
                ("roshera-app/src/lib/timeline-events.ts", app_src),
            ] {
                let ts_body = ts_regex_literal(source, ident);
                assert!(
                    ts_body.is_some(),
                    "{ident}: no `/^...$/i` literal found after `{ident} =` in \
                     {package} — the declaration moved or was renamed; the three \
                     packages are out of sync"
                );
                assert_eq!(
                    ts_body, rust_body,
                    "{ident}: the copy in {package} no longer matches this REST \
                     floor's pattern. A name one layer accepts and another refuses \
                     is a live inconsistency — update all three copies together \
                     (gates.ts, timeline-events.ts, timeline.rs)"
                );
            }
        }
    }

    /// The refusal is the typed 422 from the error catalog, carrying
    /// the rejected name — never a bare status code (item 2).
    #[test]
    fn refusal_is_typed_422_with_rejected_name() {
        let err = checkpoint_name_refusal("Checkpoint 9:59:36 PM").expect("must refuse");
        assert_eq!(err.code, ErrorCode::CheckpointNameRejected);
        assert_eq!(err.code.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let v = serde_json::to_value(&err).expect("serializes");
        assert_eq!(v["error_code"], "checkpoint_name_rejected");
        assert_eq!(v["details"]["rejected_name"], "Checkpoint 9:59:36 PM");
        assert_eq!(v["retryable"], false);
    }

    /// Item 3: the wire summary carries the branch the checkpoint was
    /// created against, `"main"` spelled as the label the rest of the
    /// API accepts back. Fails without `CheckpointSummary::branch_id`.
    #[test]
    fn checkpoint_summary_serializes_branch_id() {
        let summary = CheckpointSummary {
            id: "cp-1".to_string(),
            name: "base plate 120x80x12".to_string(),
            description: String::new(),
            event_range: [0, 4],
            covers: [0, 4],
            branch_id: branch_ref_string(&BranchId::main()),
            author: "System".to_string(),
            timestamp: "2026-08-01T00:00:00Z".to_string(),
            tags: vec![],
            skip_verification: false,
        };
        let v = serde_json::to_value(&summary).expect("serializes");
        assert_eq!(v["branch_id"], "main");

        let child = BranchId(Uuid::from_u128(0xBEEF));
        assert_eq!(branch_ref_string(&child), child.to_string());
    }

    fn cp(id: &str, branch: &str, range: [u64; 2]) -> CheckpointSummary {
        CheckpointSummary {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            event_range: range,
            covers: range,
            branch_id: branch.to_string(),
            author: "user".to_string(),
            timestamp: "2026-08-08T00:00:00Z".to_string(),
            tags: vec![],
            skip_verification: false,
        }
    }

    /// The real flange ranges, read off the running server: every
    /// checkpoint's restore marker starts at 0, so they NEST. Attributing
    /// intent by `event_range` credits an operation to whichever
    /// checkpoint sorts last among those covering it — the most RECENT
    /// decision — so the bolt-circle operations (seq 9..17) get labelled
    /// with the raised-face decision. `covers` must partition instead.
    #[test]
    fn covers_partitions_nested_restore_markers() {
        let mut cps = vec![
            cp("body", "main", [0, 8]),
            cp("bolt-circle", "main", [0, 17]),
            cp("restate-EN", "main", [0, 36]),
            cp("bore", "main", [0, 45]),
            cp("raised-face", "main", [0, 47]),
            cp("back-to-ASME", "main", [0, 72]),
        ];
        fill_covers(&mut cps);

        let spans: Vec<[u64; 2]> = cps.iter().map(|c| c.covers).collect();
        assert_eq!(
            spans,
            vec![[0, 8], [9, 17], [18, 36], [37, 45], [46, 47], [48, 72]],
            "consecutive decisions must partition the branch, not nest"
        );

        // Restore markers are untouched — replaying [0, last] must still
        // reproduce the state, which is what that field is FOR.
        assert!(
            cps.iter().all(|c| c.event_range[0] == 0),
            "event_range is a restore marker and must not be rewritten"
        );

        // The defect this fixes, stated as the reader would hit it:
        // operation 12 belongs to the bolt circle, not the raised face.
        let owner = cps
            .iter()
            .find(|c| c.covers[0] <= 12 && 12 <= c.covers[1])
            .map(|c| c.name.as_str());
        assert_eq!(owner, Some("bolt-circle"));
        let last_by_event_range = cps
            .iter()
            .filter(|c| c.event_range[0] <= 12 && 12 <= c.event_range[1])
            .next_back()
            .map(|c| c.name.as_str());
        assert_eq!(
            last_by_event_range,
            Some("back-to-ASME"),
            "documents the WRONG answer the old rule gives, so this test \
             fails loudly if someone points the reader back at event_range"
        );
    }

    /// Branches are independent number spaces: a sibling's checkpoints
    /// must not truncate this branch's spans.
    #[test]
    fn covers_is_computed_per_branch() {
        let mut cps = vec![
            cp("main-a", "main", [0, 10]),
            cp("child-a", "b-1", [0, 40]),
            cp("main-b", "main", [0, 20]),
            cp("child-b", "b-1", [0, 50]),
        ];
        fill_covers(&mut cps);
        let get = |n: &str| cps.iter().find(|c| c.name == n).expect("present").covers;
        assert_eq!(get("main-a"), [0, 10]);
        assert_eq!(
            get("main-b"),
            [11, 20],
            "must follow main's own predecessor"
        );
        assert_eq!(get("child-a"), [0, 40]);
        assert_eq!(
            get("child-b"),
            [41, 50],
            "must follow b-1's own predecessor"
        );
    }

    /// A declaration that authored nothing new reports an EMPTY span
    /// (first > last) rather than claiming its predecessor's work.
    #[test]
    fn covers_is_empty_when_a_decision_added_no_events() {
        let mut cps = vec![cp("first", "main", [0, 12]), cp("second", "main", [0, 12])];
        fill_covers(&mut cps);
        assert_eq!(cps[0].covers, [0, 12]);
        assert_eq!(cps[1].covers, [13, 12], "empty span: first > last");
        assert!(
            !(cps[1].covers[0] <= 12 && 12 <= cps[1].covers[1]),
            "an empty span must match no operation"
        );
    }
}

/// AUTHORSHIP-A1: direct unit tests of the pure `author_from_auth_info`
/// mapping, independent of any router/handler plumbing. This is the
/// mapping every one of `record_operation`, `create_branch`, and
/// `create_checkpoint` now uses instead of trusting a client-supplied
/// `AuthorDto`.
#[cfg(test)]
mod author_from_auth_info_tests {
    use super::*;

    fn auth_info(user_id: &str, is_api_key: bool) -> AuthInfo {
        // No principal claim supplied — this models a credential that
        // predates AUTHORSHIP-A2 (or simply never asserted a kind).
        // `PrincipalKind::Unspecified` is the honest value here, never
        // `Human`: see `unspecified_principal_never_mints_aiagent` below.
        auth_info_with(user_id, is_api_key, PrincipalKind::Unspecified)
    }

    fn auth_info_with(user_id: &str, is_api_key: bool, principal: PrincipalKind) -> AuthInfo {
        AuthInfo {
            user_id: user_id.to_string(),
            session_id: None,
            permissions: vec![],
            roles: vec![],
            is_api_key,
            principal,
            rejected_credential: None,
        }
    }

    /// A JWT-session principal maps to `Author::User` keyed on its
    /// `user_id` — never `Author::System` and never a client-suppliable
    /// value.
    #[test]
    fn jwt_session_principal_maps_to_author_user() {
        let auth = auth_info("alice", false);
        assert_eq!(
            author_from_auth_info(&auth),
            Author::User {
                id: "alice".to_string(),
                name: "alice".to_string(),
            }
        );
    }

    /// An API-key principal maps to the SAME `Author::User` shape.
    /// `is_api_key` is a transport distinction (JWT session vs. API-key
    /// credential), not an honest human/agent signal — see the doc
    /// comment on `author_from_auth_info` for why guessing
    /// `Author::AIAgent` from it would be a fabrication this function
    /// deliberately avoids.
    #[test]
    fn api_key_principal_also_maps_to_author_user_not_agent() {
        let auth = auth_info("svc-integration", true);
        assert_eq!(
            author_from_auth_info(&auth),
            Author::User {
                id: "svc-integration".to_string(),
                name: "svc-integration".to_string(),
            },
            "an API-key principal must map to Author::User, exactly like a JWT \
             principal — is_api_key must not be used to guess Author::AIAgent"
        );
    }

    /// The mapping is keyed on the real principal id, not a constant:
    /// two different authenticated users must never collapse to the
    /// same recorded author.
    #[test]
    fn different_principals_yield_different_authors() {
        let alice = author_from_auth_info(&auth_info("alice", false));
        let bob = author_from_auth_info(&auth_info("bob", false));
        assert_ne!(
            alice, bob,
            "distinct authenticated principals must never be recorded as the \
             same author"
        );
    }

    /// AUTHORSHIP-A2: the payoff. A credential minted with
    /// `PrincipalKind::Agent { model }` — the honest signal that did not
    /// exist before this slice — mints `Author::AIAgent` carrying that
    /// SAME model, never a guessed or hardcoded one.
    #[test]
    fn agent_principal_mints_author_aiagent() {
        let auth = auth_info_with(
            "svc-integration",
            true,
            PrincipalKind::Agent {
                model: "claude-opus-5".to_string(),
            },
        );
        assert_eq!(
            author_from_auth_info(&auth),
            Author::AIAgent {
                id: "svc-integration".to_string(),
                model: "claude-opus-5".to_string(),
            }
        );
    }

    /// The mutation-proof for the honesty rule: an `Unspecified`
    /// principal (no claim present — a credential minted before
    /// AUTHORSHIP-A2, or one that simply never asserted a kind) must
    /// NEVER mint `Author::AIAgent`. A "helpful" default of unknown →
    /// agent would fabricate exactly the certainty this type exists to
    /// prevent — this test must fail if that default is ever introduced.
    #[test]
    fn unspecified_principal_never_mints_aiagent() {
        let auth = auth_info_with("legacy-caller", true, PrincipalKind::Unspecified);
        let author = author_from_auth_info(&auth);
        assert!(
            !matches!(author, Author::AIAgent { .. }),
            "an Unspecified principal must never mint Author::AIAgent, got {author:?}"
        );
        assert_eq!(
            author,
            Author::User {
                id: "legacy-caller".to_string(),
                name: "legacy-caller".to_string(),
            }
        );
    }
}
