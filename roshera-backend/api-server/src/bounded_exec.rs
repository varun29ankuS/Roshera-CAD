//! Bounded execution for heavy mutating kernel ops (Task #41).
//!
//! # The failure this closes
//!
//! On 2026-07-19 a thin-wall boolean union (two revolve segments sharing a
//! coincident throat ring) spun for >120 s at ~1.1 cores **under the model
//! write lock** and never terminated — the process had to be killed. Every
//! mutating handler acquires `model_handle.write().await` and runs the kernel
//! op inline, so a non-converging corefinement holds the write lock forever
//! and every subsequent request (even `create_box`) blocks behind it. A
//! deployed instance cannot need a process kill.
//!
//! # What can and cannot be guaranteed
//!
//! A Rust compute loop cannot be cancelled cooperatively — `tokio::time::
//! timeout` around a `spawn_blocking` task does **not** stop the thread; on
//! timeout the runaway thread keeps burning CPU until it finishes on its own.
//! What this module *does* guarantee on a budget overrun:
//!
//! 1. the request returns a typed [`ErrorCode::OpTimeout`] **promptly**
//!    (at the budget, not when the thread finally exits);
//! 2. the live model is **not corrupted** — the op ran on a throwaway clone,
//!    never on the live model;
//! 3. the model write lock is **not held** by the abandoned computation — it
//!    was released before the compute began and re-acquired only for the
//!    sub-millisecond swap.
//!
//! That forces the operate-on-clone-then-swap shape below.
//!
//! # The clone-swap shape
//!
//! ```text
//!  spawn_blocking:
//!    ├─ brief blocking_read  ── ModelSnapshot::take + recorder + fingerprint
//!    ├─ (lock released)
//!    ├─ restore snapshot into an owned clone, attach a SwapGatedRecorder
//!    ├─ run the kernel op ON THE CLONE                 ← the heavy, unbounded part
//!    └─ certify the result ON THE CLONE (ResultGate)  ← unsound → refused
//!  timeout(budget, join):
//!    ├─ Elapsed ─────────────── OpTimeout (clone + zombie thread + held records discarded)
//!    ├─ op returned typed err ─ propagate it (live model untouched, nothing recorded)
//!    └─ Ok(value) ───────────── re-acquire write lock, verify unchanged, SWAP,
//!                               forward the held records under the same guard
//! ```
//!
//! `ModelSnapshot` is the kernel's own deep-copy primitive (the same one
//! `reconcile_task` and the F2-δ rollback path use); its docs cite "well
//! under a millisecond and well under 10 MB" for a 10 k-vertex part, so the
//! per-op clone is negligible for the demo-scale models this protects. The
//! clone records into a [`SwapGatedRecorder`] that holds its events until
//! the swap, so a successful op records exactly as an in-place op would and
//! an abandoned or refused one records nothing; the live recorder is
//! re-attached to the clone before it becomes the live model.
//!
//! # Honest residuals
//!
//! - **Zombie thread.** On timeout the abandoned `spawn_blocking` thread runs
//!   to completion on the discarded clone, burning one core until it exits.
//!   Its work is thrown away. This is the irreducible cost of un-cancellable
//!   compute; it is bounded by however long the op *would* have taken and
//!   costs nothing on the live model.
//! - **Concurrency window.** Between snapshot and swap the write lock is free,
//!   so a concurrent writer could mutate the live model. A cheap fingerprint
//!   (topology cardinalities + the root-id counter) is captured at snapshot
//!   time and re-checked under the swap lock; a mismatch is refused
//!   (retryably) rather than silently clobbering the concurrent write. The
//!   real protection is that the agent workload is serialized — one op at a
//!   time per model — so the check effectively never trips. The fingerprint
//!   does not detect a pure in-place coordinate edit that changes no
//!   cardinality and mints no id (e.g. a bare transform); such an interleave
//!   would be lost on swap. Documented, not defended, for slice 1.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use geometry_engine::operations::recorder::{
    OperationRecorder, Origin, RecordedOperation, RecorderError,
};
use geometry_engine::primitives::provenance::ValidityCertificate;
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use timeline_engine::recorder_bridge::{
    IntentContext, NodeContext, ACK_UNSOUND_OVERRIDE, AUTHOR_OVERRIDE, DOCUMENT_OVERRIDE,
    INTENT_OVERRIDE, NODE_OVERRIDE, ORIGIN_OVERRIDE,
};
use timeline_engine::Author;
use tokio::sync::RwLock;

use crate::error_catalog::{ApiError, ErrorCode};

/// The four per-request provenance task-locals [`TimelineRecorder::record`]
/// consults (`AUTHOR_OVERRIDE` / `INTENT_OVERRIDE` / `ORIGIN_OVERRIDE` /
/// `DOCUMENT_OVERRIDE`), snapshotted together so a `bounded_model_op` caller
/// does not need to know their names individually.
///
/// # Why this exists
///
/// `agent_author_layer` / `agent_intent_layer` / `agent_origin_layer` /
/// `document_scope_layer` (`main.rs`) scope these four task-locals on the
/// REQUEST task. `bounded_model_op` runs its `op` closure inside
/// `spawn_blocking` — a DIFFERENT OS thread — where none of them are visible
/// by inheritance: a Tokio task-local scoped on one task is simply absent on
/// another, blocking or not. Read here, on the request task, `try_with`
/// still sees whatever the middleware scoped; carried across the boundary as
/// plain owned values and re-applied via [`with_request_scope`] on the
/// blocking thread that actually runs the kernel op.
///
/// This is the SAME shape `37541ab3` already proved for a FIFTH override on
/// this exact route (`ACK_UNSOUND_OVERRIDE`, scoped by the handler rather
/// than by request middleware) — a task-local scoped on the request task
/// does not survive `spawn_blocking` by inheritance, only by being
/// explicitly re-entered on the thread that runs the call. That commit's own
/// doc comment flagged, but did not fix, whether these four survive the same
/// boundary; they did not — `TimelineRecorder::record()` fell back to its
/// defaults (`Author::System`, no intent facet, `Origin::NotDetermined`, no
/// bound document) even when the caller had declared all four, which this
/// project names as worse than an honest absence.
///
/// [`TimelineRecorder::record`]: timeline_engine::recorder_bridge::TimelineRecorder::record
struct RequestScopeOverrides {
    author: Option<Author>,
    intent: Option<IntentContext>,
    origin: Option<Origin>,
    document: Option<String>,
    /// The target node the request builds for (X-Roshera-Node).
    node: Option<NodeContext>,
}

/// Snapshot the four provenance task-locals from whatever is live on the
/// CURRENT task. Must be called on the request task, before crossing into
/// `spawn_blocking` — see [`RequestScopeOverrides`]. A dimension the request
/// never declared resolves to `None` here (`try_with` fails with no live
/// scope), and stays `None` all the way through — [`with_request_scope`]
/// leaves an absent dimension unscoped, never substituting a default.
fn snapshot_request_scope() -> RequestScopeOverrides {
    RequestScopeOverrides {
        author: AUTHOR_OVERRIDE.try_with(Clone::clone).ok(),
        intent: INTENT_OVERRIDE.try_with(Clone::clone).ok(),
        origin: ORIGIN_OVERRIDE.try_with(|o| *o).ok(),
        document: DOCUMENT_OVERRIDE.try_with(Clone::clone).ok(),
        node: NODE_OVERRIDE.try_with(Clone::clone).ok(),
    }
}

/// Re-enter, on the CURRENT thread, whichever of the four provenance
/// task-locals were live on the request task when [`snapshot_request_scope`]
/// captured them. Each dimension nests independently: a request that
/// declared an agent but no document re-enters `AUTHOR_OVERRIDE` and leaves
/// `DOCUMENT_OVERRIDE` unscoped, so `TimelineRecorder::record()` sees
/// exactly the same presence/absence pattern it would have seen running
/// in-place on the request task — never a fabricated value for a dimension
/// the caller did not declare.
fn with_request_scope<R>(overrides: RequestScopeOverrides, op: impl FnOnce() -> R) -> R {
    fn with_document<R>(document: Option<String>, op: impl FnOnce() -> R) -> R {
        match document {
            Some(d) => DOCUMENT_OVERRIDE.sync_scope(d, op),
            None => op(),
        }
    }
    fn with_origin<R>(
        origin: Option<Origin>,
        document: Option<String>,
        op: impl FnOnce() -> R,
    ) -> R {
        match origin {
            Some(o) => ORIGIN_OVERRIDE.sync_scope(o, || with_document(document, op)),
            None => with_document(document, op),
        }
    }
    fn with_intent<R>(
        intent: Option<IntentContext>,
        origin: Option<Origin>,
        document: Option<String>,
        op: impl FnOnce() -> R,
    ) -> R {
        match intent {
            Some(i) => INTENT_OVERRIDE.sync_scope(i, || with_origin(origin, document, op)),
            None => with_origin(origin, document, op),
        }
    }
    let RequestScopeOverrides {
        author,
        intent,
        origin,
        document,
        node,
    } = overrides;
    let with_author = move || match author {
        Some(a) => AUTHOR_OVERRIDE.sync_scope(a, || with_intent(intent, origin, document, op)),
        None => with_intent(intent, origin, document, op),
    };
    match node {
        Some(n) => NODE_OVERRIDE.sync_scope(n, with_author),
        None => with_author(),
    }
}

/// One record the clone's op emitted, held back until the swap, with the
/// five provenance task-locals `TimelineRecorder::record` stamps captured
/// as they were AT RECORD TIME (on the blocking thread, where
/// [`with_request_scope`] and the handler's own `ACK_UNSOUND_OVERRIDE`
/// scope are live) so forwarding later, from the request task, stamps
/// exactly what an in-place record would have.
struct HeldRecord {
    operation: RecordedOperation,
    scope: RequestScopeOverrides,
    ack_unsound: Option<bool>,
}

/// The records a clone's op emitted, plus the open `begin_pending` marks.
#[derive(Default)]
struct HeldRecords {
    records: Vec<HeldRecord>,
    /// Buffer length at each open `begin_pending`; `abort_pending`
    /// truncates back to its mark, `commit_pending` just pops it.
    marks: Vec<usize>,
}

/// The recorder a bounded op's CLONE carries: it HOLDS every record the op
/// emits and forwards them to the live recorder only from
/// [`bounded_model_op`]'s success arm, under the swap write guard.
///
/// # The defect this closes (A1, 2026-12-06)
///
/// The clone used to carry the LIVE recorder itself. A record is emitted
/// mid-op, on the blocking thread, before the executor knows whether the
/// op's result will ever reach the live model — so an op that blew its
/// budget (its zombie thread finishing later on the discarded clone) or
/// lost the concurrent-write race still put an event on the timeline for
/// a result the live model never got, and replay diverged from the live
/// model.
///
/// # What is delegated and what is held
///
/// - `record` is HELD (with its provenance captured, see [`HeldRecord`]).
/// - The `begin_pending` / `commit_pending` / `abort_pending` trio is run
///   LOCALLY on the held buffer, never on the live recorder: the live
///   `TimelineRecorder`'s staging depth is one counter shared by every
///   request, and a held record never reaches it until the swap, so its
///   staging could not discard what it never saw. A local abort truncates
///   exactly the records its scope emitted.
/// - `reserve_event_key` and the discard-scope trio are DELEGATED: the
///   sequence a root persistent-id is seeded from must come from the live
///   timeline counter, at the moment the id is minted, or replay re-derives
///   different ids. An abandoned op's reservation becomes a sequence hole,
///   which the timeline already tolerates (see `begin_discard_scope`).
pub(crate) struct SwapGatedRecorder {
    live: Arc<dyn OperationRecorder>,
    held: Mutex<HeldRecords>,
}

impl std::fmt::Debug for SwapGatedRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let held = self.lock_held();
        f.debug_struct("SwapGatedRecorder")
            .field("live", &self.live)
            .field("held_records", &held.records.len())
            .field("open_pending_scopes", &held.marks.len())
            .finish()
    }
}

/// Make `copy` the live model: it carries the live recorder again (a gate left
/// attached would hold every later op's record in a buffer nobody drains),
/// takes the live model's place, and only then do its held records reach the
/// timeline. Runs under the model's write guard.
pub(crate) fn land(live: &mut BRepModel, mut copy: BRepModel, gated: Option<&SwapGatedRecorder>) {
    if let Some(gated) = gated {
        copy.attach_recorder(Some(gated.live()));
    }
    std::mem::swap(live, &mut copy);
    if let Some(gated) = gated {
        gated.forward_to_live();
    }
}

impl SwapGatedRecorder {
    pub(crate) fn new(live: Arc<dyn OperationRecorder>) -> Self {
        Self {
            live,
            held: Mutex::new(HeldRecords::default()),
        }
    }

    /// Poisoning only means another thread panicked while holding the
    /// buffer; the `Vec` itself is still structurally sound, so keep it.
    fn lock_held(&self) -> std::sync::MutexGuard<'_, HeldRecords> {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The live recorder this gate holds records for — re-attached to the
    /// clone before it becomes the live model, so every LATER op records
    /// straight to the timeline, never into a buffer nobody drains.
    fn live(&self) -> Arc<dyn OperationRecorder> {
        Arc::clone(&self.live)
    }

    /// Forward every held record to the live recorder, in emission order,
    /// each inside the provenance scopes captured when it was recorded.
    /// Called ONLY from the swap arm, under the model write guard. Records
    /// still inside a `begin_pending` scope the op never resolved were never
    /// committed by it, so they are dropped (and logged), exactly as the
    /// live recorder would never have forwarded them.
    fn forward_to_live(&self) {
        let (records, unresolved) = {
            let mut held = self.lock_held();
            let cut = held.marks.first().copied().unwrap_or(held.records.len());
            let mut records = std::mem::take(&mut held.records);
            let unresolved = records.split_off(cut.min(records.len()));
            held.marks.clear();
            (records, unresolved)
        };
        if !unresolved.is_empty() {
            tracing::warn!(
                dropped = unresolved.len(),
                "bounded op left a pending recording scope open; its records were never \
                 committed and are not forwarded"
            );
        }
        for HeldRecord {
            operation,
            scope,
            ack_unsound,
        } in records
        {
            let kind = operation.kind.clone();
            let live = &self.live;
            let outcome = with_request_scope(scope, || match ack_unsound {
                Some(ack) => ACK_UNSOUND_OVERRIDE.sync_scope(ack, || live.record(operation)),
                None => live.record(operation),
            });
            if let Err(e) = outcome {
                // Same posture as `BRepModel::record_operation`: the geometry
                // op is complete; a recorder failure is logged, never turned
                // into a geometry failure (the timeline recorder also lists
                // the loss for the next response to disclose).
                tracing::warn!(kind = %kind, error = %e, "live recorder rejected a forwarded record");
            }
        }
    }
}

impl OperationRecorder for SwapGatedRecorder {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        let held = HeldRecord {
            operation,
            scope: snapshot_request_scope(),
            ack_unsound: ACK_UNSOUND_OVERRIDE.try_with(|v| *v).ok(),
        };
        self.lock_held().records.push(held);
        Ok(())
    }

    fn begin_pending(&self) {
        let mut held = self.lock_held();
        let mark = held.records.len();
        held.marks.push(mark);
    }

    fn commit_pending(&self) {
        if self.lock_held().marks.pop().is_none() {
            tracing::warn!("commit_pending with no open pending scope on a bounded op; ignoring");
        }
    }

    fn abort_pending(&self) {
        let mut held = self.lock_held();
        match held.marks.pop() {
            Some(mark) => held.records.truncate(mark),
            None => {
                tracing::warn!("abort_pending with no open pending scope on a bounded op; ignoring")
            }
        }
    }

    fn begin_discard_scope(&self) {
        self.live.begin_discard_scope();
    }

    fn end_discard_scope(&self) {
        self.live.end_discard_scope();
    }

    fn records_are_discarded(&self) -> bool {
        self.live.records_are_discarded()
    }

    fn reserve_event_key(&self) -> Option<String> {
        self.live.reserve_event_key()
    }
}

/// The certificate gate a bounded op's RESULT must pass before it may be
/// swapped into the live model (A2, 2026-12-06).
///
/// Before this, the boolean route swapped its result in first and certified
/// it afterwards, so an unsound result was already live — and recorded —
/// by the time the response said `sound: false`. Now the full certificate
/// runs on the CLONE, off the write lock, and an unsound result is refused
/// with [`ApiError::unsound_result`] and never swapped (nor recorded: its
/// held records die with the clone). The certificate is memoised on the
/// solid, and the solid moves into the live model with the swap, so the
/// response's own certification afterwards is a cache hit.
pub struct ResultGate<T> {
    operation: &'static str,
    acknowledge_unsound: bool,
    result_solids: fn(&T) -> Vec<SolidId>,
}

impl<T> ResultGate<T> {
    /// Certify every solid `result_solids` names in the op's value; refuse
    /// the swap on any unsound one unless the caller acknowledged it.
    pub fn certify(
        operation: &'static str,
        acknowledge_unsound: bool,
        result_solids: fn(&T) -> Vec<SolidId>,
    ) -> Self {
        Self {
            operation,
            acknowledge_unsound,
            result_solids,
        }
    }

    /// Run the gate on the clone. `acknowledge_unsound` skips it entirely:
    /// the caller has said an unsound result is deliberate, and the
    /// response will still carry the full verdict.
    fn check(&self, model: &mut BRepModel, value: &T) -> Result<(), ApiError> {
        if self.acknowledge_unsound {
            return Ok(());
        }
        for solid_id in (self.result_solids)(value) {
            let cert = model.certify_solid(solid_id);
            if !cert.is_sound() {
                return Err(ApiError::unsound_result(
                    self.operation,
                    solid_id,
                    &failing_checks(&cert),
                    crate::certificate_json(&cert),
                ));
            }
        }
        Ok(())
    }
}

/// The names of the [`ValidityCertificate::is_sound`] conjuncts that fail,
/// in that function's order, under the keys `certificate_json` uses.
pub(crate) fn failing_checks(cert: &ValidityCertificate) -> Vec<&'static str> {
    let checks = [
        ("brep_valid", cert.brep_valid),
        ("watertight", cert.watertight),
        ("manifold", cert.manifold),
        ("oriented", cert.oriented),
        ("shells_outward", cert.shells_outward),
        ("self_intersection_free", cert.self_intersection_free),
        (
            "construction_consistent",
            cert.construction_consistent.is_sound(),
        ),
        ("eyes_consistent", cert.eyes_consistent.is_sound()),
        ("tessellation_clean", cert.tessellation.clean),
        ("mesh_quality_clean", cert.mesh_quality.clean),
        ("topology_consistent", cert.topology.consistent.is_sound()),
    ];
    checks
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(name, _)| *name)
        .collect()
}

/// Handle to the model a bounded op runs against — the same
/// `Arc<RwLock<BRepModel>>` the `ActiveModel` extractor yields.
pub type ModelHandle = Arc<RwLock<BRepModel>>;

/// Per-class wall-clock budget classes for heavy mutating ops.
///
/// The class picks the default budget and the env override key. Booleans
/// and blends run arbitrary corefinement (the proven hang class) and get the
/// tighter 60 s default; everything else routed through the executor gets a
/// more generous 120 s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpClass {
    /// Boolean union / intersection / difference — the class of the live hang.
    Boolean,
    /// Fillet / chamfer / shell / other blend-family corefinement.
    Blend,
    /// Any other heavy mutating op routed through the executor.
    Other,
}

impl OpClass {
    /// Stable identifier used in the timeout error's `op_kind` detail and in
    /// the per-class env-override key.
    fn key(self) -> &'static str {
        match self {
            OpClass::Boolean => "boolean",
            OpClass::Blend => "blend",
            OpClass::Other => "other",
        }
    }

    /// The per-class env-override variable name.
    fn env_key(self) -> &'static str {
        match self {
            OpClass::Boolean => "ROSHERA_OP_TIMEOUT_BOOLEAN_SECS",
            OpClass::Blend => "ROSHERA_OP_TIMEOUT_BLEND_SECS",
            OpClass::Other => "ROSHERA_OP_TIMEOUT_OTHER_SECS",
        }
    }

    /// Compiled-in default budget in seconds. Default ON with generous
    /// budgets — a factory instance is protected out of the box, and 60 s is
    /// far beyond any healthy boolean (the internal regression budget for a
    /// 1 k-face union is < 100 ms), so a legitimate op never trips it.
    fn default_secs(self) -> u64 {
        match self {
            OpClass::Boolean | OpClass::Blend => 60,
            OpClass::Other => 120,
        }
    }
}

/// Resolved, immutable per-class budgets. Baked into `AppState` at startup by
/// [`OpBudgets::from_env`] so enforcement is deterministic and cannot be
/// changed by a mid-flight env mutation. `Copy` so it threads through the
/// `Clone` on `AppState` for free.
#[derive(Debug, Clone, Copy)]
pub struct OpBudgets {
    boolean: Duration,
    blend: Duration,
    other: Duration,
}

impl OpBudgets {
    /// Resolve budgets from the environment.
    ///
    /// Precedence per class: the class-specific key
    /// (`ROSHERA_OP_TIMEOUT_{BOOLEAN,BLEND,OTHER}_SECS`) → the global
    /// `ROSHERA_OP_TIMEOUT_SECS` → the compiled-in default. A value of `0`
    /// or an unparseable value is ignored (falls through to the next source):
    /// disabling the guard is deliberately not expressible, because an
    /// un-protected factory instance is the exact failure this closes.
    pub fn from_env() -> Self {
        let global = parse_secs_var("ROSHERA_OP_TIMEOUT_SECS");
        Self {
            boolean: resolve_class(OpClass::Boolean, global),
            blend: resolve_class(OpClass::Blend, global),
            other: resolve_class(OpClass::Other, global),
        }
    }

    /// Construct explicit budgets (test fixtures pin a tiny budget here
    /// without touching the process environment).
    pub fn from_durations(boolean: Duration, blend: Duration, other: Duration) -> Self {
        Self {
            boolean,
            blend,
            other,
        }
    }

    /// The budget for `class`.
    pub fn budget(&self, class: OpClass) -> Duration {
        match class {
            OpClass::Boolean => self.boolean,
            OpClass::Blend => self.blend,
            OpClass::Other => self.other,
        }
    }
}

impl Default for OpBudgets {
    /// The compiled-in defaults, ignoring the environment. Used where a
    /// non-env-driven default is wanted; production goes through `from_env`.
    fn default() -> Self {
        Self {
            boolean: Duration::from_secs(OpClass::Boolean.default_secs()),
            blend: Duration::from_secs(OpClass::Blend.default_secs()),
            other: Duration::from_secs(OpClass::Other.default_secs()),
        }
    }
}

/// Parse a positive-seconds env var. Returns `None` when unset, empty, `0`,
/// or unparseable — every "no usable value" case funnels to one `None` so the
/// precedence chain in `resolve_class` reads cleanly.
fn parse_secs_var(name: &str) -> Option<u64> {
    match std::env::var(name) {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(secs) if secs > 0 => Some(secs),
            _ => None,
        },
        Err(_) => None,
    }
}

/// Resolve one class's budget: class-specific env → global env → default.
fn resolve_class(class: OpClass, global: Option<u64>) -> Duration {
    let secs = parse_secs_var(class.env_key())
        .or(global)
        .unwrap_or_else(|| class.default_secs());
    Duration::from_secs(secs)
}

/// Cheap change-detection fingerprint of a model: topology cardinalities plus
/// the monotonic root-id counter. Any op that creates or deletes topology, or
/// mints a root persistent-id, moves at least one component. Captured under
/// the snapshot lock and re-checked under the swap lock to refuse a swap that
/// would clobber a concurrent write. See the module "Concurrency window" note
/// for what it deliberately does not catch.
fn model_fingerprint(m: &BRepModel) -> (usize, usize, usize, usize, usize, usize, u64) {
    (
        m.vertices.len(),
        m.edges.len(),
        m.loops.len(),
        m.faces.len(),
        m.shells.len(),
        m.solids.len(),
        m.root_counter,
    )
}

/// Run a heavy mutating kernel op under a bounded executor.
///
/// `op` receives an exclusive `&mut BRepModel` — a deep clone of the live
/// model taken off the write lock — and returns whatever the caller needs
/// out of the op (typically the result solid id), or a typed [`ApiError`]
/// (e.g. `BooleanDisjoint`) which is propagated verbatim with the live model
/// left untouched. On success the clone is swapped into the live model under
/// a brief write lock and `commit(&value)` runs **under that same guard** so
/// any out-of-model bookkeeping (id-mapping flips, etc.) is atomic with the
/// swap.
///
/// On budget overrun the op is abandoned (its thread keeps running on the
/// discarded clone), the live model is untouched, and
/// [`ErrorCode::OpTimeout`] is returned with the operand ids and budget.
///
/// `operands` are the solid ids surfaced in the timeout error's details.
///
/// # Provenance across the `spawn_blocking` boundary
///
/// `op` runs on a blocking-pool thread, not the request task — see
/// [`RequestScopeOverrides`]. The four per-request provenance task-locals
/// are snapshotted on the request task BEFORE the boundary and re-entered
/// on the blocking thread around `op`, so every caller of this function
/// inherits correct attribution for free; a future route through
/// `bounded_model_op` cannot reintroduce this hole by forgetting to repeat
/// the re-entry itself.
pub async fn bounded_model_op<T, F, C>(
    model_handle: ModelHandle,
    class: OpClass,
    budgets: OpBudgets,
    operands: Vec<u32>,
    gate: ResultGate<T>,
    op: F,
    commit: C,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut BRepModel) -> Result<T, ApiError> + Send + 'static,
    C: FnOnce(&T),
{
    let budget = budgets.budget(class);

    // Snapshot the four per-request provenance task-locals HERE, on the
    // request task — the only place `try_with` can see what
    // `agent_author_layer` / `agent_intent_layer` / `agent_origin_layer` /
    // `document_scope_layer` scoped for this request. See
    // `RequestScopeOverrides`.
    let scope_overrides = snapshot_request_scope();

    // spawn_blocking: snapshot under a brief read lock, then run the heavy op
    // on an owned clone with NO lock held. Only the `Arc` handle, the class,
    // the op closure, and the snapshotted overrides cross the boundary —
    // all `Send`.
    let handle = Arc::clone(&model_handle);
    let join = tokio::task::spawn_blocking(move || {
        // Brief read lock: deep-copy + capture recorder + fingerprint, then
        // drop the guard. `blocking_read` is correct on a blocking thread.
        let (snapshot, recorder, fingerprint) = {
            let guard = handle.blocking_read();
            (
                ModelSnapshot::take(&guard),
                guard.recorder.clone(),
                model_fingerprint(&guard),
            )
        };
        // Independent owned model. It carries a SwapGatedRecorder around the
        // live recorder, never the live recorder itself: the op's records
        // are held until the swap arm forwards them under the write guard,
        // so an op that times out or loses the race records nothing (A1).
        let mut clone = BRepModel::new();
        snapshot.restore(&mut clone);
        let gated = recorder.map(|live| Arc::new(SwapGatedRecorder::new(live)));
        clone.attach_recorder(
            gated
                .as_ref()
                .map(|g| Arc::clone(g) as Arc<dyn OperationRecorder>),
        );
        // Re-enter the snapshotted scopes HERE, on the thread that actually
        // runs the kernel op — see `with_request_scope`.
        let outcome = with_request_scope(scope_overrides, || {
            let value = op(&mut clone)?;
            // A2: certify the result on the clone, off the write lock; an
            // unsound result never reaches the swap.
            gate.check(&mut clone, &value)?;
            Ok(value)
        });
        (outcome, clone, fingerprint, gated)
    });

    match tokio::time::timeout(budget, join).await {
        // Budget blown. Dropping the `join` future detaches the blocking
        // task (a blocking task cannot be aborted); it finishes on the
        // discarded clone. The live model was never touched and its write
        // lock is free.
        Err(_elapsed) => {
            tracing::warn!(
                op_kind = class.key(),
                budget_secs = budget.as_secs_f64(),
                ?operands,
                "bounded op exceeded its budget; abandoned on a clone (model unchanged)"
            );
            Err(ApiError::op_timeout(
                class.key(),
                budget.as_secs_f64(),
                &operands,
            ))
        }
        // The blocking task panicked (kernel defect on unsound geometry).
        // With inline execution this would have unwound the handler task;
        // here it is captured, the live model is untouched, and a clean
        // 500 is returned instead of a dropped connection.
        Ok(Err(join_err)) => {
            tracing::error!(
                op_kind = class.key(),
                error = %join_err,
                "bounded op panicked inside spawn_blocking (model unchanged)"
            );
            Err(ApiError::new(
                ErrorCode::Internal,
                format!("bounded op '{}' panicked during execution", class.key()),
            ))
        }
        // Op returned a typed error (BooleanDisjoint, kernel_error, …). The
        // clone is dropped; the live model was never touched.
        // Its held records die with the clone's gate.
        Ok(Ok((Err(api_err), _clone, _fp, _gated))) => Err(api_err),
        // Success. Re-acquire the write lock, verify no concurrent writer
        // changed the live model since the snapshot, then swap the mutated
        // clone in, forward its held records, and run `commit` — all
        // atomically under the same guard.
        Ok(Ok((Ok(value), clone, fingerprint, gated))) => {
            let mut guard = model_handle.write().await;
            if model_fingerprint(&guard) != fingerprint {
                tracing::warn!(
                    op_kind = class.key(),
                    "bounded op raced a concurrent write; refusing swap (retry)"
                );
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "the model was modified concurrently while this operation \
                     computed; the change was not applied — retry",
                ));
            }
            #[cfg(test)]
            crate::atomic_op::fault::check()?;
            // The clone (with the op applied) becomes the live model and its
            // held records reach the timeline (A1), under this guard.
            land(&mut guard, clone, gated.as_deref());
            commit(&value);
            drop(guard);
            Ok(value)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use timeline_engine::recorder_bridge::ACTION_OVERRIDE;

    /// M3 (2026-08-15 closeout residual) — THE unit pin the review named as
    /// both the higher-value and the cheaper fix. `router_integration_tests
    /// ::boolean_route_carries_declared_facets_across_the_spawn_blocking_
    /// boundary` only drove the all-four-declared case through the full
    /// router; `with_request_scope`'s four-level independent nesting
    /// (`with_document` / `with_origin` / `with_intent` above) exists ONLY
    /// for partial presence, and that all-or-none integration test never
    /// executed a single intermediate `None` branch. This exercises every
    /// one of the 2^4 = 16 presence combinations directly against
    /// `with_request_scope` and, inside the closure, reads back what is
    /// ACTUALLY visible on the current thread via `try_with` on each of the
    /// four task-locals — so a dimension that was declared absent but
    /// fabricated a value (the `unwrap_or_default()` slip the review named)
    /// or a dimension that was declared present but silently dropped both
    /// fail here, for every mixed combination, not just all-set/all-unset.
    #[test]
    fn with_request_scope_enters_exactly_the_declared_dimensions_over_every_presence_combination() {
        use timeline_engine::recorder_bridge::{
            AUTHOR_OVERRIDE, DOCUMENT_OVERRIDE, INTENT_OVERRIDE, ORIGIN_OVERRIDE,
        };

        let test_author = Author::AIAgent {
            id: "test-agent".to_string(),
            model: "test-agent".to_string(),
        };
        let test_intent = IntentContext {
            text: "test intent".to_string(),
            turn_id: Some("42".to_string()),
        };
        let test_origin = Origin::Mcp;
        let test_document = "test-doc".to_string();

        for bits in 0u8..16 {
            let has_author = bits & 0b0001 != 0;
            let has_intent = bits & 0b0010 != 0;
            let has_origin = bits & 0b0100 != 0;
            let has_document = bits & 0b1000 != 0;

            let overrides = RequestScopeOverrides {
                author: has_author.then(|| test_author.clone()),
                intent: has_intent.then(|| test_intent.clone()),
                origin: has_origin.then_some(test_origin),
                document: has_document.then(|| test_document.clone()),
                node: None,
            };

            with_request_scope(overrides, || {
                match AUTHOR_OVERRIDE.try_with(Clone::clone) {
                    Ok(a) => {
                        assert!(
                            has_author,
                            "bits={bits:#06b}: author visible but was NOT declared \
                             — a fabricated value for an absent dimension"
                        );
                        assert_eq!(a, test_author, "bits={bits:#06b}: wrong author");
                    }
                    Err(_) => assert!(
                        !has_author,
                        "bits={bits:#06b}: declared author is NOT visible — silently dropped"
                    ),
                }
                match INTENT_OVERRIDE.try_with(Clone::clone) {
                    Ok(i) => {
                        assert!(
                            has_intent,
                            "bits={bits:#06b}: intent visible but was NOT declared \
                             — a fabricated value for an absent dimension"
                        );
                        assert_eq!(
                            i.text, test_intent.text,
                            "bits={bits:#06b}: wrong intent text"
                        );
                        assert_eq!(
                            i.turn_id, test_intent.turn_id,
                            "bits={bits:#06b}: wrong intent turn_id"
                        );
                    }
                    Err(_) => assert!(
                        !has_intent,
                        "bits={bits:#06b}: declared intent is NOT visible — silently dropped"
                    ),
                }
                match ORIGIN_OVERRIDE.try_with(|o| *o) {
                    Ok(o) => {
                        assert!(
                            has_origin,
                            "bits={bits:#06b}: origin visible but was NOT declared \
                             — a fabricated value for an absent dimension"
                        );
                        assert_eq!(o, test_origin, "bits={bits:#06b}: wrong origin");
                    }
                    Err(_) => assert!(
                        !has_origin,
                        "bits={bits:#06b}: declared origin is NOT visible — silently dropped"
                    ),
                }
                match DOCUMENT_OVERRIDE.try_with(Clone::clone) {
                    Ok(d) => {
                        assert!(
                            has_document,
                            "bits={bits:#06b}: document visible but was NOT declared \
                             — a fabricated value for an absent dimension"
                        );
                        assert_eq!(d, test_document, "bits={bits:#06b}: wrong document");
                    }
                    Err(_) => assert!(
                        !has_document,
                        "bits={bits:#06b}: declared document is NOT visible — silently dropped"
                    ),
                }
            });
        }
    }

    // ── A1 / A2 (2026-12-06): a bounded op's records reach the live
    // recorder only through the swap, and an unsound result never swaps.
    // Every interleaving below is DRIVEN by channels — the op closure blocks
    // until the test releases it — never by sleeping and hoping.

    use std::sync::mpsc;
    use std::sync::OnceLock;

    /// What the live recorder saw, per record: the kind, the ack facet in
    /// scope when `record` ran, and whether the live model's lock was held
    /// at that moment (true ⇔ the record arrived under the swap guard).
    #[derive(Debug, Clone, PartialEq)]
    struct Seen {
        kind: String,
        ack_unsound: Option<bool>,
        under_swap_guard: bool,
        /// The request's action as the live recorder sees it at forward
        /// time (one request = one undo step).
        action: Option<uuid::Uuid>,
    }

    #[derive(Debug, Default)]
    struct LiveCapture {
        seen: Mutex<Vec<Seen>>,
        model: OnceLock<ModelHandle>,
    }

    impl LiveCapture {
        fn kinds(&self) -> Vec<String> {
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .map(|s| s.kind.clone())
                .collect()
        }
        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
    }

    impl OperationRecorder for LiveCapture {
        fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
            let under_swap_guard = self
                .model
                .get()
                .map(|m| m.try_read().is_err())
                .unwrap_or(false);
            self.seen
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(Seen {
                    kind: operation.kind,
                    ack_unsound: ACK_UNSOUND_OVERRIDE.try_with(|v| *v).ok(),
                    under_swap_guard,
                    action: ACTION_OVERRIDE.try_with(|a| *a).ok(),
                });
            Ok(())
        }
    }

    fn live_model_with_capture() -> (ModelHandle, Arc<LiveCapture>) {
        let capture = Arc::new(LiveCapture::default());
        let mut model = BRepModel::new();
        model.attach_recorder(Some(capture.clone() as Arc<dyn OperationRecorder>));
        let handle: ModelHandle = Arc::new(RwLock::new(model));
        let _ = capture.model.set(Arc::clone(&handle));
        (handle, capture)
    }

    fn no_gate() -> ResultGate<()> {
        ResultGate::certify("test_op", true, |_| Vec::new())
    }

    fn tight(boolean: Duration) -> OpBudgets {
        OpBudgets::from_durations(boolean, Duration::from_secs(60), Duration::from_secs(60))
    }

    /// Wait (off the runtime) for the abandoned op to signal it recorded.
    async fn await_signal(rx: mpsc::Receiver<()>) {
        let got = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(60)))
            .await
            .unwrap_or(Err(mpsc::RecvTimeoutError::Disconnected));
        assert!(got.is_ok(), "the released op must finish and signal");
    }

    /// A1, timeout half: the op blows its budget, THEN records on its
    /// zombie thread. The live timeline must never see that record.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_timed_out_op_records_nothing_on_the_live_timeline() {
        let (handle, capture) = live_model_with_capture();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let result = bounded_model_op(
            Arc::clone(&handle),
            OpClass::Boolean,
            tight(Duration::from_millis(50)),
            vec![1, 2],
            no_gate(),
            move |model| {
                let _ = release_rx.recv();
                model.record_operation(RecordedOperation::new("zombie_boolean"));
                let _ = done_tx.send(());
                Ok(())
            },
            |_| {},
        )
        .await;
        assert!(
            matches!(&result, Err(e) if e.code == ErrorCode::OpTimeout),
            "the op must time out; got {result:?}"
        );
        let _ = release_tx.send(());
        await_signal(done_rx).await;
        assert!(
            capture.kinds().is_empty(),
            "a timed-out op's record reached the live timeline: {:?}",
            capture.kinds()
        );
        // The live model still records straight to its own recorder.
        handle
            .read()
            .await
            .record_operation(RecordedOperation::new("after"));
        assert_eq!(capture.kinds(), vec!["after".to_string()]);
    }

    /// A1, race half: a concurrent write lands while the op computes, the
    /// swap is refused — and the refused op's record must not be live.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_race_refused_op_records_nothing_on_the_live_timeline() {
        let (handle, capture) = live_model_with_capture();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let op_handle = Arc::clone(&handle);
        let op = tokio::spawn(async move {
            bounded_model_op(
                op_handle,
                OpClass::Boolean,
                tight(Duration::from_secs(60)),
                vec![1, 2],
                no_gate(),
                move |model| {
                    let _ = started_tx.send(());
                    let _ = release_rx.recv();
                    model.record_operation(RecordedOperation::new("raced_boolean"));
                    Ok(())
                },
                |_| {},
            )
            .await
        });
        await_signal(started_rx).await;
        // The concurrent writer: moves the fingerprint, records nothing.
        handle.write().await.root_counter += 1;
        let _ = release_tx.send(());
        let result = op
            .await
            .unwrap_or_else(|e| Err(ApiError::new(ErrorCode::Internal, e.to_string())));
        assert!(result.is_err(), "the raced swap must be refused");
        assert!(
            capture.kinds().is_empty(),
            "a race-refused op's record reached the live timeline: {:?}",
            capture.kinds()
        );
    }

    /// A1, success half: exactly one record, forwarded under the swap
    /// guard, carrying the ack facet the op scoped on its own thread; and
    /// the live model keeps recording to the live recorder afterwards.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_swapped_op_forwards_its_record_once_under_the_guard_with_its_facets() {
        let (handle, capture) = live_model_with_capture();
        // The request's action reaches the live recorder with the op's
        // records: they are forwarded from the request task, inside its
        // action, so a boolean undoes as one step with the rest of its
        // request.
        let action = uuid::Uuid::new_v4();
        let result = ACTION_OVERRIDE
            .scope(
                action,
                bounded_model_op(
                    Arc::clone(&handle),
                    OpClass::Boolean,
                    tight(Duration::from_secs(60)),
                    vec![1, 2],
                    no_gate(),
                    move |model| {
                        ACK_UNSOUND_OVERRIDE.sync_scope(true, || {
                            model.record_operation(RecordedOperation::new("swapped_boolean"))
                        });
                        // A rolled-back inner scope must not reach the timeline.
                        if let Some(rec) = model.recorder.clone() {
                            rec.begin_pending();
                            model.record_operation(RecordedOperation::new("rolled_back_inner"));
                            rec.abort_pending();
                        }
                        Ok(())
                    },
                    |_| {},
                ),
            )
            .await;
        assert!(result.is_ok(), "the op must swap; got {result:?}");
        assert_eq!(
            capture.seen(),
            vec![Seen {
                kind: "swapped_boolean".to_string(),
                ack_unsound: Some(true),
                under_swap_guard: true,
                action: Some(action),
            }],
            "exactly the committed record, forwarded under the swap guard, facet intact"
        );
        handle
            .read()
            .await
            .record_operation(RecordedOperation::new("after"));
        assert_eq!(
            capture.kinds(),
            vec!["swapped_boolean".to_string(), "after".to_string()],
            "after the swap the live model must record straight to the live recorder"
        );
    }

    /// A solid whose full certificate is NOT sound: a valid box whose
    /// linked construction geometry sits ~1000 units away (the same
    /// fixture as `router_integration_tests::seed_box_with_drifted_construction`).
    fn drifted_box(model: &mut BRepModel) -> Result<SolidId, ApiError> {
        use geometry_engine::math::Point3;
        use geometry_engine::primitives::provenance::ConstructionGeometry;
        use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};
        let id = match TopologyBuilder::new(model).create_box_3d(10.0, 10.0, 10.0) {
            Ok(GeometryId::Solid(id)) => id,
            other => {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    format!("box fixture did not build a solid: {other:?}"),
                ))
            }
        };
        let far = Point3::new(1000.0, 1000.0, 1000.0);
        model.set_solid_construction(
            id,
            ConstructionGeometry::new(far, vec![far, Point3::new(1001.0, 1000.0, 1000.0)]),
        );
        Ok(id)
    }

    /// A2: an unsound result is refused with the typed 422 naming the
    /// failing check, the clone is NOT swapped (the live model has no
    /// solid) and nothing is recorded.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unsound_result_is_refused_and_never_swapped() {
        let (handle, capture) = live_model_with_capture();
        let result = bounded_model_op(
            Arc::clone(&handle),
            OpClass::Boolean,
            tight(Duration::from_secs(60)),
            vec![],
            ResultGate::certify("boolean", false, |id: &SolidId| vec![*id]),
            drifted_box,
            |_| {},
        )
        .await;
        let err = match result {
            Err(e) => e,
            Ok(id) => panic!("an unsound result was swapped in as solid {id}"),
        };
        assert_eq!(err.code, ErrorCode::ResultInvalid);
        let details = err.details.clone().unwrap_or_default();
        assert_eq!(details["gate"], "unsound_result");
        assert!(
            details["failing_checks"]
                .as_array()
                .is_some_and(|a| a.iter().any(|c| c == "construction_consistent")),
            "the refusal must name the failing check; details = {details}"
        );
        assert_eq!(details["certificate"]["sound"], false);
        assert_eq!(
            handle.read().await.solids.len(),
            0,
            "the live model must be unchanged"
        );
        assert!(
            capture.kinds().is_empty(),
            "a refused result must record nothing"
        );
    }

    /// A2 escape: `acknowledge_unsound` keeps the unsound result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_acknowledged_unsound_result_is_swapped() {
        let (handle, _capture) = live_model_with_capture();
        let result = bounded_model_op(
            Arc::clone(&handle),
            OpClass::Boolean,
            tight(Duration::from_secs(60)),
            vec![],
            ResultGate::certify("boolean", true, |id: &SolidId| vec![*id]),
            drifted_box,
            |_| {},
        )
        .await;
        assert!(result.is_ok(), "acknowledged: must swap; got {result:?}");
        assert_eq!(handle.read().await.solids.len(), 1);
    }

    #[test]
    fn default_budgets_are_generous_and_on() {
        let b = OpBudgets::default();
        assert_eq!(b.budget(OpClass::Boolean), Duration::from_secs(60));
        assert_eq!(b.budget(OpClass::Blend), Duration::from_secs(60));
        assert_eq!(b.budget(OpClass::Other), Duration::from_secs(120));
    }

    #[test]
    fn from_durations_threads_each_class() {
        let b = OpBudgets::from_durations(
            Duration::from_millis(1),
            Duration::from_secs(5),
            Duration::from_secs(7),
        );
        assert_eq!(b.budget(OpClass::Boolean), Duration::from_millis(1));
        assert_eq!(b.budget(OpClass::Blend), Duration::from_secs(5));
        assert_eq!(b.budget(OpClass::Other), Duration::from_secs(7));
    }

    #[test]
    fn parse_secs_var_rejects_zero_and_garbage() {
        // Isolation comes from the variable NAME, not a lock: this dedicated
        // key is read and written only by this test, so no other test in the
        // process can observe or disturb it.
        let name = "ROSHERA_TEST_BOUNDED_SECS_PARSE";
        std::env::set_var(name, "0");
        assert_eq!(parse_secs_var(name), None, "0 disables → treated as unset");
        std::env::set_var(name, "notanumber");
        assert_eq!(parse_secs_var(name), None);
        std::env::set_var(name, "  30 ");
        assert_eq!(parse_secs_var(name), Some(30), "whitespace tolerated");
        std::env::remove_var(name);
        assert_eq!(parse_secs_var(name), None);
    }

    #[test]
    fn resolve_class_precedence_class_over_global_over_default() {
        // `resolve_class` reads the production per-class env vars, so this
        // test ESTABLISHES the state it depends on instead of assuming it:
        // under the shared process-env lock it snapshots and removes all
        // three class keys, resolves, restores the snapshot, and only then
        // asserts — so a red run cannot leave the process env dirty for
        // tests that run after it.
        let _guard = crate::ai_provider_config::process_env_test_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let keys = [
            OpClass::Boolean.env_key(),
            OpClass::Blend.env_key(),
            OpClass::Other.env_key(),
        ];
        let snapshot = keys.map(std::env::var_os);
        for key in keys {
            std::env::remove_var(key);
        }
        let boolean_with_global = resolve_class(OpClass::Boolean, Some(99));
        let other_no_env = resolve_class(OpClass::Other, None);
        for (key, saved) in keys.iter().zip(snapshot) {
            match saved {
                Some(val) => std::env::set_var(key, val),
                None => std::env::remove_var(key),
            }
        }
        // Class key removed → class-specific absent, the global 99 wins.
        assert_eq!(boolean_with_global.as_secs(), 99);
        // No class key, no global → compiled-in default.
        assert_eq!(other_no_env, Duration::from_secs(120));
    }
}
