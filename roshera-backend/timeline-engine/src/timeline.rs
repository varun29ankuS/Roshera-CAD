//! Core Timeline implementation
//!
//! # Concurrency & atomicity boundary
//!
//! The Timeline is built on `DashMap` (shard-per-bucket) rather than a
//! single coarse `RwLock`. This is what makes parallel AI branch
//! exploration cheap: independent branches never contend on a global
//! lock. The cost is that **no operation is atomic across more than one
//! map** — `branches`, `branch_events`, `events`, `entity_events` and
//! `session_positions` each linearize independently.
//!
//! Each public mutating method that touches more than one map documents
//! the order in which it writes and the linearization point a concurrent
//! reader can rely on. The general pattern is:
//!
//! 1. **Validate first, mutate later.** Read-only checks come before
//!    any `insert` / `remove` / `state =`. A rejected request leaves
//!    every map exactly as it was.
//! 2. **Sequence-number burn is the linearization point for appends.**
//!    `event_counter.fetch_add(SeqCst)` orders two concurrent
//!    `add_operation` calls; subsequent `branch_events.insert(seq, …)`
//!    is non-clobbering by construction.
//! 3. **State flips are the linearization point for destructive ops.**
//!    `truncate_branch` and `abandon_branch` flip `branch.state` last
//!    so a reader who observes `Active` is guaranteed to see the
//!    pre-truncate event prefix; a reader who observes `Abandoned`
//!    sees the post-truncate prefix (with cascaded children scrubbed).
//! 4. **`protected` is load-bearing.** Branches with `protected = true`
//!    (currently only `BranchId::main`) reject destructive ops unless
//!    the caller supplies `force = true`. The append path
//!    (`add_operation`) does **not** check `protected` — main must
//!    accept normal event appends — only the destructive paths do.
//!
//! This file intentionally does not introduce a per-branch `RwLock`.
//! No known concurrency bug requires it, and adding one would
//! re-introduce the contention the DashMap split was added to avoid.
//! If a future invariant cannot be expressed with the above linearization
//! points, revisit this comment first.

use crate::branch::{
    get_affected_subjects, operations_identical, AffectedSubjects, BranchRelationship,
    ConflictSubject, ConflictType, MergeConflict, MergePreview, MergeResult, MergeStatistics,
    MergeStrategy,
};
use crate::error::{TimelineError, TimelineResult};
use crate::types::{
    Author, Branch, BranchId, BranchState, Checkpoint, CheckpointId, EntityId, EntityReference,
    EntityType, EventId, EventIndex, EventMetadata, ForkPoint, Operation, OperationInputs,
    OperationOutputs, SessionId, TimelineConfig, TimelineEvent,
};
use chrono::Utc;
use dashmap::DashMap;
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use uuid;

/// What one `truncate_branch` removes (see `Timeline::truncate_plan`).
struct TruncatePlan {
    /// The truncated branch.
    branch: BranchId,
    /// `(key, id)` pairs dropped from `branch`.
    removed: Vec<(EventIndex, EventId)>,
    /// Active children forked from `branch` at or after the cut: they lose
    /// the same keys and are abandoned.
    cascaded: Vec<BranchId>,
    /// Dropped events no remaining index references: they leave the global
    /// event table.
    purged: HashSet<EventId>,
}

/// A redo tail an append discarded for good (see
/// [`Timeline::set_applied_head`]): what the in-memory discard removed, in
/// the terms a durable store needs to remove the same thing.
///
/// Built from the same [`TruncatePlan`] a truncate applies, so the discard
/// and a truncate at the same cut remove exactly the same things.
#[derive(Debug, Clone)]
pub struct RedoTailDiscard {
    /// The branch whose redo tail was discarded (after the discard: its
    /// applied head is its full history again).
    pub branch: Branch,
    /// The sequence numbers dropped from `branch`'s history — and from the
    /// history of every branch in `cascaded` — ascending.
    pub removed_sequences: Vec<u64>,
    /// The sequence numbers of the dropped events no history references any
    /// more: they left the timeline's event table.
    pub purged_sequences: Vec<u64>,
    /// Active branches forked from `branch` inside the discarded tail: their
    /// fork anchor is gone, so they lost the same entries and are now
    /// abandoned (snapshots taken after the abandonment).
    pub cascaded: Vec<Branch>,
}

/// Main Timeline structure - the heart of the event-sourced system
pub struct Timeline {
    /// Configuration
    pub(crate) config: TimelineConfig,

    /// All events across all branches - using DashMap for concurrent access
    pub(crate) events: Arc<DashMap<EventId, TimelineEvent>>,

    /// Event ordering within branches
    pub(crate) branch_events: Arc<DashMap<BranchId, DashMap<EventIndex, EventId>>>,

    /// Global event counter
    pub(crate) event_counter: Arc<AtomicU64>,

    /// All branches
    pub(crate) branches: Arc<DashMap<BranchId, Branch>>,

    /// Checkpoints
    pub(crate) checkpoints: Arc<DashMap<CheckpointId, Checkpoint>>,

    /// Entity to event mapping (which events created/modified each entity)
    pub(crate) entity_events: Arc<DashMap<EntityId, Vec<EventId>>>,

    /// Session positions (where each session is in the timeline)
    pub(crate) session_positions: Arc<DashMap<SessionId, SessionPosition>>,

    /// Active operations being executed
    pub(crate) active_operations: Arc<DashMap<EventId, OperationState>>,

    /// The applied head of every branch that has a redo tail: the count of
    /// its history (in sequence order) the document currently holds applied.
    /// A branch with no entry holds its whole history applied. See
    /// [`Timeline::set_applied_head`].
    pub(crate) applied_heads: Arc<DashMap<BranchId, EventIndex>>,
}

/// Session position in timeline
#[derive(Debug, Clone)]
pub struct SessionPosition {
    /// Current branch
    pub branch_id: BranchId,
    /// Current event index
    pub event_index: EventIndex,
    /// Last update time
    pub last_updated: chrono::DateTime<Utc>,
}

/// State of an operation being executed
#[derive(Debug, Clone)]
pub enum OperationState {
    /// Operation is queued
    Queued,
    /// Operation is being validated
    Validating,
    /// Operation is being executed
    Executing,
    /// Operation completed successfully
    Completed,
    /// Operation failed
    Failed(String),
}

impl Timeline {
    /// Create a new timeline with the given configuration
    pub fn new(config: TimelineConfig) -> Self {
        let branches = DashMap::new();

        // Create main branch — protected by default. Truncate/abandon
        // require force=true on protected branches (see
        // `truncate_branch` / `abandon_branch`).
        let main_branch = Branch {
            id: BranchId::main(),
            name: "main".to_string(),
            fork_point: ForkPoint {
                branch_id: BranchId::main(),
                event_index: 0,
                timestamp: Utc::now(),
            },
            parent: None,
            events: Arc::new(DashMap::new()),
            state: BranchState::Active,
            metadata: crate::BranchMetadata {
                created_by: Author::System,
                created_at: Utc::now(),
                purpose: crate::BranchPurpose::UserExploration {
                    description: "Main timeline".to_string(),
                },
                ai_context: None,
                checkpoints: Vec::new(),
            },
            protected: true,
            hidden: false,
        };

        branches.insert(BranchId::main(), main_branch);

        let branch_events = DashMap::new();
        branch_events.insert(BranchId::main(), DashMap::new());

        Self {
            config,
            events: Arc::new(DashMap::new()),
            branch_events: Arc::new(branch_events),
            event_counter: Arc::new(AtomicU64::new(0)),
            branches: Arc::new(branches),
            checkpoints: Arc::new(DashMap::new()),
            entity_events: Arc::new(DashMap::new()),
            session_positions: Arc::new(DashMap::new()),
            active_operations: Arc::new(DashMap::new()),
            applied_heads: Arc::new(DashMap::new()),
        }
    }

    /// Peek the sequence number the next successfully-appended event will
    /// receive on this timeline.
    ///
    /// This is the value `add_operation` will hand to
    /// `event_counter.fetch_add(1, SeqCst)` for the next event that passes
    /// validation. Replay seeds each event's persistent-id lineage from
    /// `format!("evt:{sequence_number}")` (`replay::apply_event`), so a live
    /// operation that sets `model.set_event_key(Some(format!("evt:{}", next)))`
    /// with this value *before* invoking the kernel mints the SAME root
    /// persistent-ids a subsequent replay of that event will re-derive
    /// (#11 slice 40-G live-path parity). This is the decision-independent
    /// seam the parametric-DAG campaign (#64) builds references on.
    ///
    /// # Async-recorder caveat
    ///
    /// The counter advances only when an event is actually appended, which —
    /// on the live api-server path — happens asynchronously as the recorder
    /// bridge's background worker drains the MPSC channel
    /// (`recorder_bridge`). This peek is therefore exact only when there are
    /// no un-drained records ahead of the next append (the common serial,
    /// one-op-per-record case, and every synchronous test). A correct
    /// live-path closure that tolerates un-drained records must reserve the
    /// sequence number synchronously at op time rather than peeking — see the
    /// Slice-0 disposition notes in the campaign report.
    pub fn next_sequence_number(&self) -> u64 {
        self.event_counter.load(Ordering::SeqCst)
    }

    /// The document's allocation high-water mark: the cursor past every
    /// kernel id any recorded step of any branch allocated
    /// (the max of every step's recorded `alloc` end). A rebuilt live model is
    /// raised to it before it becomes live (document-stable ids, spec
    /// `2026-12-11-document-stable-ids.md`).
    pub fn allocation_high_water(
        &self,
    ) -> geometry_engine::primitives::allocation::AllocationCursor {
        self.events
            .iter()
            .filter_map(|e| crate::replay::recorded_allocation(e.value()))
            // The document model's numbering only: a pinned part's model
            // counts its own ids.
            .filter(|facet| facet.space.is_none())
            .fold(Default::default(), |hw, facet| hw.max(facet.end))
    }

    /// Append a new operation event to a branch.
    ///
    /// # Validation (all performed *before* any state mutation)
    ///
    /// 1. The branch must exist in `self.branches` and `self.branch_events`
    ///    *and* both maps must agree. If either is missing, returns
    ///    `TimelineError::BranchNotFound` and no state is modified.
    /// 2. The branch must be in `BranchState::Active`. Merged, abandoned,
    ///    and completed branches are immutable — appending to them would
    ///    silently invalidate the merge target / abandon reason / final
    ///    score. Returns `TimelineError::InvalidOperation` instead.
    /// 3. Operation entities are extracted (this is a pure read).
    ///
    /// # Atomicity
    ///
    /// On success, the event is inserted into `self.events` and
    /// `self.branch_events[branch_id]` together; on any pre-insertion
    /// failure neither map is touched. We deliberately don't burn a
    /// `sequence_number` from `self.event_counter` until validation has
    /// passed — failed appends no longer leave a hole in the global
    /// sequence space.
    ///
    /// # Concurrency
    ///
    /// `event_counter.fetch_add(SeqCst)` is the linearization point: two
    /// concurrent appends to the same branch get distinct, ordered
    /// sequence numbers, so `branch_events.insert(seq, event_id)` is
    /// always non-clobbering. The two `DashMap` inserts that follow are
    /// independent (different maps, different keys), so concurrent
    /// readers see either both entries or neither.
    pub async fn add_operation(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
    ) -> TimelineResult<EventId> {
        // Reserve `None` — the sequence number is burned internally *after*
        // validation, so a rejected append leaves no gap in the sequence space.
        self.append_internal(operation, author, branch_id, None, None)
            .map(|(event_id, _)| event_id)
    }

    /// [`add_operation`](Self::add_operation) plus a per-event certificate —
    /// the kernel proof for the geometry this operation produced, stored on
    /// the event's metadata under
    /// [`EVENT_CERTIFICATE_KEY`](crate::event_certificate::EVENT_CERTIFICATE_KEY)
    /// at creation time, so it is part of the serialized event from the first
    /// instant (persistence and replay carry it unchanged; nothing ever
    /// back-patches an already-visible event).
    ///
    /// `None` stores no certificate — an honest "not certified", never a
    /// fabricated one. This is the append entry the recorder bridge uses for
    /// records that carry a `RecordedSolidCertificate`.
    pub async fn add_operation_certified(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
        certificate: Option<crate::event_certificate::EventCertificate>,
    ) -> TimelineResult<EventId> {
        self.append_internal(operation, author, branch_id, None, certificate.as_ref())
            .map(|(event_id, _)| event_id)
    }

    /// Atomically reserve the next sequence number (the write-half of the
    /// live-path persistent-id parity seam, #64 Parametric-DAG Slice 2).
    ///
    /// [`next_sequence_number`](Self::next_sequence_number) is the *read* half:
    /// it only peeks the counter and is exact merely when nothing is in flight.
    /// This is the *write* half — it `fetch_add`s the counter and returns the
    /// value the reserving caller now owns. A caller that wants live-created
    /// persistent-ids to match a later replay's must:
    ///
    /// 1. `let seq = timeline.reserve_sequence_number();`
    /// 2. `model.set_event_key(Some(format!("evt:{seq}")))` *before* the kernel op,
    /// 3. append the recorded operation via
    ///    [`add_operation_reserved`](Self::add_operation_reserved) with `seq`,
    ///
    /// so the event lands at exactly the sequence its persistent-ids were seeded
    /// from. Because the reservation happens before the op runs, a reserved
    /// sequence whose op ultimately fails leaves a hole in the sequence space —
    /// the deliberate trade for synchronous, race-free parity (contrast
    /// `add_operation`, which reserves after validation).
    pub fn reserve_sequence_number(&self) -> u64 {
        self.event_counter.fetch_add(1, Ordering::SeqCst)
    }

    /// Append an operation at a **pre-reserved** sequence number (see
    /// [`reserve_sequence_number`](Self::reserve_sequence_number)).
    ///
    /// The event's `sequence_number` is the reserved value rather than a freshly
    /// burned one, so a live persistent-id lineage seeded from
    /// `format!("evt:{sequence_number}")` before the op ran matches the id a
    /// subsequent replay re-derives. Validation is identical to
    /// [`add_operation`](Self::add_operation); on rejection the reserved
    /// sequence is not reused (the caller already spent it).
    pub async fn add_operation_reserved(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
        sequence_number: u64,
    ) -> TimelineResult<EventId> {
        self.append_internal(operation, author, branch_id, Some(sequence_number), None)
            .map(|(event_id, _)| event_id)
    }

    /// [`add_operation_reserved`](Self::add_operation_reserved) plus a
    /// per-event certificate — the write-half counterpart of
    /// [`add_operation_certified`](Self::add_operation_certified) for a
    /// pre-reserved sequence.
    ///
    /// Added for the recorder bridge's root-pid live/replay parity fix:
    /// `add_operation_reserved` alone hardcodes `certificate: None`, so a
    /// caller that switched a certified append over to the reserved path
    /// would silently lose the event's `EventCertificate` — a regression,
    /// not a detail, since every op that reserves its sequence (root-pid
    /// on-demand reservation, `topology_builder::next_root_seed`) still
    /// certifies at record time. Purely additive: existing callers of
    /// `add_operation_reserved` / `add_operation_certified` are unaffected
    /// and keep compiling unchanged.
    pub async fn add_operation_reserved_certified(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
        sequence_number: u64,
        certificate: Option<crate::event_certificate::EventCertificate>,
    ) -> TimelineResult<EventId> {
        self.append_internal(
            operation,
            author,
            branch_id,
            Some(sequence_number),
            certificate.as_ref(),
        )
        .map(|(event_id, _)| event_id)
    }

    /// The recorder bridge's append: [`add_operation_certified`] /
    /// [`add_operation_reserved_certified`] (by `reserved`) that also hands
    /// back the redo tail the append discarded, if the branch had one — the
    /// drain worker must make that discard durable together with the new
    /// event (see [`crate::EventSink::persist_discarding`]).
    ///
    /// [`add_operation_certified`]: Self::add_operation_certified
    /// [`add_operation_reserved_certified`]: Self::add_operation_reserved_certified
    pub(crate) fn append_recorded(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
        reserved: Option<u64>,
        certificate: Option<&crate::event_certificate::EventCertificate>,
    ) -> TimelineResult<(EventId, Option<RedoTailDiscard>)> {
        self.append_internal(operation, author, branch_id, reserved, certificate)
    }

    /// Clone of the raw sequence-counter handle, for a caller that needs to
    /// reserve sequence numbers synchronously without acquiring whatever
    /// lock this `Timeline` happens to be shared behind (e.g. the recorder
    /// bridge's `reserve_event_key`, which runs on the kernel's synchronous
    /// operation thread and cannot `.await` a `tokio::sync::RwLock` read
    /// guard). Reading/incrementing the returned handle is exactly
    /// equivalent to calling
    /// [`reserve_sequence_number`](Self::reserve_sequence_number) on
    /// `self` — both operate on the SAME underlying atomic, so the two can
    /// never disagree or double-allocate a sequence number.
    pub fn event_counter_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.event_counter)
    }

    /// Shared validate-then-insert core for the append paths. `reserved`:
    /// `None` burns a fresh sequence after validation (the `add_operation`
    /// contract); `Some(seq)` uses a pre-reserved sequence (the
    /// `add_operation_reserved` contract). `certificate`: `Some` stores the
    /// per-event proof on the event's metadata before the event becomes
    /// visible (the `add_operation_certified` contract); `None` stores no
    /// certificate. No `.await` occurs — every store is interior-mutable —
    /// so the async wrappers delegate here synchronously.
    ///
    /// A NEW operation on a branch with a redo tail (an applied head short of
    /// its history, see [`Self::set_applied_head`]) discards that tail for
    /// good before the event is inserted — the standard editor model: once
    /// you do something new after an undo, the undone operations cannot be
    /// redone. The discard is returned so a durable caller can remove the
    /// same thing from the store.
    fn append_internal(
        &self,
        operation: Operation,
        author: Author,
        branch_id: BranchId,
        reserved: Option<u64>,
        certificate: Option<&crate::event_certificate::EventCertificate>,
    ) -> TimelineResult<(EventId, Option<RedoTailDiscard>)> {
        // ---- Validation phase (no mutation) ---------------------------
        let branch_ref = self
            .branches
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        match &branch_ref.state {
            BranchState::Active => {}
            BranchState::Merged { into, .. } => {
                return Err(TimelineError::InvalidOperation(format!(
                    "branch {} is merged into {}; cannot append events",
                    branch_id, into
                )));
            }
            BranchState::Abandoned { reason } => {
                return Err(TimelineError::InvalidOperation(format!(
                    "branch {} is abandoned ({}); cannot append events",
                    branch_id, reason
                )));
            }
            BranchState::Completed { score } => {
                return Err(TimelineError::InvalidOperation(format!(
                    "branch {} is completed (score={}); cannot append events",
                    branch_id, score
                )));
            }
        }
        drop(branch_ref);
        // The two maps must agree. If `branches` has the entry but
        // `branch_events` doesn't, we'd silently drop the new event.
        // Surface it as BranchNotFound — caller's contract is violated.
        if !self.branch_events.contains_key(&branch_id) {
            return Err(TimelineError::BranchNotFound(branch_id));
        }

        let (inputs, outputs) = self.lineage_channels(&operation)?;

        // A new operation discards the redo tail; a tail that holds a part's
        // target (`target.*`, `node.complete`) is never discarded that way:
        // a target changes by amendment, and another build is a branch (D2).
        if self.redo_tail_holds_target(&branch_id)? {
            return Err(TimelineError::InvalidOperation(format!(
                "branch {branch_id} has undone steps that hold a part's target; a new step \
                 would delete them for good: redo them, change the target by amendment, or \
                 make the new step on a branch"
            )));
        }

        // ---- Mutation phase -------------------------------------------
        // A redo tail cannot outlive a new operation: drop it first, by the
        // same plan a truncate at the tail's first entry applies.
        let discarded = self.discard_redo_tail(branch_id)?;

        // Allocate the sequence number only after validation. This means
        // a rejected append no longer creates a gap in the global
        // sequence space, which keeps `validate()`'s contiguity check
        // (within a single branch) tight.
        let sequence_number =
            reserved.unwrap_or_else(|| self.event_counter.fetch_add(1, Ordering::SeqCst));
        let event_id = EventId::new();

        let mut event = TimelineEvent {
            id: event_id,
            sequence_number,
            timestamp: Utc::now(),
            author,
            operation,
            inputs,
            outputs,
            metadata: EventMetadata {
                description: None,
                branch_id,
                tags: Vec::new(),
                properties: std::collections::HashMap::new(),
            },
        };

        // Store the per-event certificate BEFORE the event becomes visible,
        // so every reader (in-memory, persistence sink, replay) sees the same
        // event — the proof is part of the event, never a back-patch. A
        // serialization failure (e.g. a non-finite volume) drops the
        // certificate, not the event: the op already happened, and an absent
        // certificate is an honest "not certified", never a fabricated one.
        if let Some(cert) = certificate {
            if let Err(err) = cert.store_in(&mut event.metadata) {
                tracing::warn!(
                    target: "timeline",
                    sequence = sequence_number,
                    error = %err,
                    "failed to serialize per-event certificate — event stored WITHOUT one"
                );
            }
        }

        // Insert into the global event store first; if the per-branch
        // index is missing (race with branch removal), roll back the
        // global insert so we never leave a phantom event behind.
        self.events.insert(event_id, event);
        match self.branch_events.get(&branch_id) {
            Some(branch_events) => {
                branch_events.insert(sequence_number, event_id);
            }
            None => {
                self.events.remove(&event_id);
                return Err(TimelineError::BranchNotFound(branch_id));
            }
        }

        // Index only once the event is durably visible, so a rolled-back
        // append never leaves a phantom entry behind. Read from the stored
        // event rather than re-deriving — one rule, one place.
        if let Some(stored) = self.events.get(&event_id) {
            self.index_event_entities(event_id, &stored.inputs, &stored.outputs);
        }

        self.active_operations
            .insert(event_id, OperationState::Validating);

        Ok((event_id, discarded))
    }

    /// Add one event to the entity→events index.
    ///
    /// Both the live append and [`rehydrate_events`](Self::rehydrate_events)
    /// call this with the event's OWN typed channels, so a restored timeline's
    /// index is identical to the live one it restores. Every entity the event
    /// names — consumed, created, modified or deleted — is indexed: the index
    /// answers "which events mention this entity", and an entity that was
    /// deleted by an event is very much mentioned by it.
    fn index_event_entities(
        &self,
        event_id: EventId,
        inputs: &OperationInputs,
        outputs: &OperationOutputs,
    ) {
        let mentioned = inputs
            .required_entities
            .iter()
            .chain(inputs.optional_entities.iter())
            .map(|r| r.id)
            .chain(outputs.created.iter().map(|c| c.id))
            .chain(outputs.modified.iter().copied())
            .chain(outputs.deleted.iter().copied());

        let mut seen: HashSet<EntityId> = HashSet::new();
        for entity in mentioned {
            if !seen.insert(entity) {
                continue;
            }
            let mut events = self.entity_events.entry(entity).or_default();
            if !events.contains(&event_id) {
                events.push(event_id);
            }
        }
    }

    /// The event's typed lineage channels, for either of the timeline's two
    /// event dialects.
    ///
    /// # Two dialects, one discriminator
    ///
    /// * **Kernel dialect** — [`Operation::Generic`], the only variant the
    ///   recorder bridge emits and the only one replay dispatches. It is a
    ///   record of an operation that has **already run**, so the kernel's own
    ///   `RecordedOperation` inputs / outputs / deleted are carried verbatim in
    ///   the envelope. The typed channels are READ from that envelope by
    ///   [`kernel_ref::project_envelope`] — never re-derived from the
    ///   operation's parameters. If any recorded ref cannot be represented, the
    ///   typed channels are left EMPTY for the whole event and the reason is
    ///   logged: the envelope then remains this event's sole lineage channel,
    ///   which is exactly its status before it could be projected.
    /// * **DTO dialect** — every typed variant, constructed by the api-server /
    ///   session-manager command layers from a client request. There is no
    ///   kernel record to read: the DTO *is* the record, and it names its
    ///   entities in its own fields. Those fields are therefore the source, and
    ///   each carries the [`EntityType`] its own field name states — a
    ///   `Fillet { edges }` yields `Edge`, not `Solid`.
    ///
    /// The discriminator is structural and needs no extra field: `Generic` ⇒
    /// kernel dialect, any typed variant ⇒ DTO dialect. It is reinforced inside
    /// the ids themselves — a kernel entity id decodes under
    /// [`kernel_ref::decode`], a DTO id (a viewport `v4` UUID) does not.
    ///
    /// # The one asymmetry, stated
    ///
    /// A DTO event is appended **before** its operation executes, so its outputs
    /// are not knowable at append time; [`ExecutionEngine`](crate::ExecutionEngine)
    /// computes them into its own `ExecutionResult` and nothing writes them back
    /// onto the event. Its `outputs` therefore stay empty — unchanged by this
    /// method, and the one place where the dialects still differ. Kernel-dialect
    /// events, being post-hoc records, always know their outputs.
    fn lineage_channels(
        &self,
        operation: &Operation,
    ) -> TimelineResult<(OperationInputs, OperationOutputs)> {
        if let Operation::Generic {
            command_type,
            parameters,
        } = operation
        {
            return Ok(match crate::kernel_ref::project_envelope(parameters) {
                Ok(channels) => channels,
                Err(err) => {
                    tracing::warn!(
                        target: "timeline",
                        command_type = %command_type,
                        error = %err,
                        "recorded lineage could not be projected onto the event's typed \
                         channels; they are left EMPTY and the wire envelope remains this \
                         event's only lineage channel"
                    );
                    (OperationInputs::default(), OperationOutputs::default())
                }
            });
        }

        // DTO dialect: the operation's own fields, each with the kind that field
        // names. `optional_entities` stays empty — no DTO variant expresses an
        // input that merely *may* influence the result.
        let required: Vec<(EntityId, EntityType)> = match operation {
            // Creation operations don't require existing entities.
            Operation::CreatePrimitive { .. } | Operation::CreateSketch { .. } => Vec::new(),
            // A sketch-consuming feature requires a sketch, not a solid.
            Operation::Extrude { sketch_id, .. } | Operation::Revolve { sketch_id, .. } => {
                vec![(*sketch_id, EntityType::Sketch)]
            }
            Operation::Loft { profiles, .. } => profiles
                .iter()
                .map(|id| (*id, EntityType::Sketch))
                .collect(),
            Operation::Sweep { profile, path, .. } => {
                vec![(*profile, EntityType::Sketch), (*path, EntityType::Curve)]
            }
            // Note: There is no generic Operation::Boolean, only specific
            // boolean operations. Every operand is a solid.
            Operation::BooleanUnion { operands } | Operation::BooleanIntersection { operands } => {
                operands.iter().map(|id| (*id, EntityType::Solid)).collect()
            }
            Operation::BooleanDifference { target, tools } => {
                let mut required = vec![(*target, EntityType::Solid)];
                required.extend(tools.iter().map(|id| (*id, EntityType::Solid)));
                required
            }
            // Blends select EDGES. Typing these `Solid` was the DTO path's own
            // version of the kind-coercion defect.
            Operation::Fillet { edges, .. } | Operation::Chamfer { edges, .. } => {
                edges.iter().map(|id| (*id, EntityType::Edge)).collect()
            }
            // The DTO surface addresses parts: `OperationDto::{Transform,
            // Delete}` and the session-manager's command mapping both parse a
            // part UUID, and a pattern is seeded from part-level features.
            Operation::Pattern { features, .. } => {
                features.iter().map(|id| (*id, EntityType::Solid)).collect()
            }
            Operation::Transform { entities, .. } | Operation::Delete { entities, .. } => {
                entities.iter().map(|id| (*id, EntityType::Solid)).collect()
            }
            Operation::Modify { entity, .. } => vec![(*entity, EntityType::Solid)],
            _ => Vec::new(),
        };

        Ok((
            OperationInputs {
                required_entities: required
                    .into_iter()
                    .map(|(id, expected_type)| EntityReference {
                        id,
                        expected_type,
                        validation: crate::types::ValidationRequirement::MustExist,
                    })
                    .collect(),
                optional_entities: Vec::new(),
                parameters: serde_json::Value::Null,
            },
            OperationOutputs::default(),
        ))
    }

    /// Create a named checkpoint snapshot of a branch's current state.
    ///
    /// `event_range` is `(min_sequence, max_sequence)` — the global
    /// sequence-number range of events that exist in this branch at the
    /// moment of the checkpoint. This is a *position marker*, not a
    /// copy: replaying `[0, max_sequence]` of the branch reproduces the
    /// state. The previous implementation hard-coded a "last 10 events"
    /// window which was meaningless.
    ///
    /// Empty branches produce a `(0, 0)` range. Caller is responsible
    /// for deciding whether checkpointing an empty branch is sensible
    /// (we don't reject it — system / scheduled checkpoints may legitimately
    /// fire before any events have arrived).
    ///
    /// `skip_verification` records whether THIS checkpoint closed the
    /// previous intent via the MCP gate's explicit escape (see
    /// [`Checkpoint::skip_verification`]'s doc comment) — every caller other
    /// than the REST handler that actually reads the request flag passes
    /// `false`, which is the correct answer for an auto/system checkpoint or
    /// a test fixture that never went through gate 6 at all.
    pub async fn create_checkpoint(
        &self,
        name: String,
        description: String,
        branch_id: BranchId,
        author: Author,
        tags: Vec<String>,
        skip_verification: bool,
    ) -> TimelineResult<CheckpointId> {
        let branch_events = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        let (min_seq, max_seq) = if branch_events.is_empty() {
            (0u64, 0u64)
        } else {
            let mut keys: Vec<EventIndex> = branch_events.iter().map(|e| *e.key()).collect();
            keys.sort_unstable();
            (*keys.first().unwrap_or(&0), *keys.last().unwrap_or(&0))
        };
        drop(branch_events);

        let checkpoint = Checkpoint {
            id: CheckpointId::new(),
            name,
            description,
            event_range: (min_seq, max_seq),
            branch_id,
            author,
            timestamp: Utc::now(),
            tags,
            skip_verification,
        };

        self.checkpoints.insert(checkpoint.id, checkpoint.clone());

        if let Some(mut branch) = self.branches.get_mut(&branch_id) {
            branch.metadata.checkpoints.push(checkpoint.id);
        }

        Ok(checkpoint.id)
    }

    /// Get events for a branch

    /// Every checkpoint on the timeline, newest first. Read-only
    /// accessor for the api-server's named-design-states surface; the
    /// store itself stays crate-private.
    pub fn list_checkpoints(&self) -> Vec<Checkpoint> {
        let mut all: Vec<Checkpoint> = self.checkpoints.iter().map(|e| e.value().clone()).collect();
        all.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        all
    }

    /// One checkpoint by id, or `None`. Exists so the api-server can
    /// read the full record it just created back for durable
    /// persistence (`create_checkpoint` returns only the id).
    pub fn get_checkpoint(&self, id: &CheckpointId) -> Option<Checkpoint> {
        self.checkpoints.get(id).map(|e| e.value().clone())
    }

    /// Undo a [`create_checkpoint`](Self::create_checkpoint) whose
    /// DURABLE write then failed. Returns the removed record, or `None`
    /// if the id is not present.
    ///
    /// A checkpoint lives in two places — the `checkpoints` map and the
    /// owning branch's `metadata.checkpoints` index — and both are
    /// undone here. Removing only the map would leave the branch
    /// pointing at an id nothing can resolve: `GET
    /// /api/timeline/checkpoints` would agree the checkpoint is gone
    /// while `get_branch_checkpoints` still named it.
    ///
    /// This is the compensating half of the api-server's
    /// create-then-persist sequence, NOT a user-facing delete: a
    /// checkpoint that was successfully persisted is never removed
    /// (deleting a declared design intent is a different operation with
    /// different semantics, and there is no durable delete to pair it
    /// with).
    pub fn remove_checkpoint(&self, id: &CheckpointId) -> Option<Checkpoint> {
        let (_, checkpoint) = self.checkpoints.remove(id)?;
        if let Some(mut branch) = self.branches.get_mut(&checkpoint.branch_id) {
            branch.metadata.checkpoints.retain(|c| c != id);
        }
        Some(checkpoint)
    }

    /// Undo a [`create_branch`](Self::create_branch) whose DURABLE write
    /// then failed. Returns `true` if a branch was removed.
    ///
    /// `create_branch` writes two entries — the `Branch` record and the
    /// branch's own `branch_events` map (seeded with the parent's
    /// pre-fork event indices) — and both are undone here. Removing only
    /// the record would leave `get_branch_events` answering for a branch
    /// `list_branches` no longer knows.
    ///
    /// Only the trunk's own events are shared state; a freshly created
    /// branch's `branch_events` map holds copies of the parent's
    /// (index → event id) pairs, so dropping it removes nothing the
    /// parent still needs. Events in `self.events` are untouched: they
    /// are the parent's, and were never this branch's to delete.
    ///
    /// Refuses to remove `main` (or any protected branch) — the trunk is
    /// never the product of a create that could be rolled back.
    pub fn remove_branch(&self, id: &BranchId) -> bool {
        if self.branches.get(id).map(|b| b.protected).unwrap_or(false) || *id == BranchId::main() {
            return false;
        }
        let removed = self.branches.remove(id).is_some();
        self.branch_events.remove(id);
        removed
    }

    /// Durability boot restore: reinsert a persisted checkpoint
    /// verbatim — original `id`, `event_range`, `branch_id`, `author`,
    /// and `timestamp` all preserved, so `GET /api/timeline/checkpoints`
    /// returns byte-identical rows after a restart. The named-intent
    /// layer must be at least as durable as the events it labels.
    ///
    /// Idempotent: re-inserting an id that is already present replaces
    /// it with the identical record and does not duplicate the branch
    /// metadata entry. A checkpoint whose branch no longer exists is
    /// still restored into the store (the record is a position marker,
    /// and listing it is honest — its branch reference names history),
    /// it just cannot be indexed on the missing branch's metadata.
    pub fn rehydrate_checkpoint(&self, checkpoint: Checkpoint) {
        let id = checkpoint.id;
        let branch_id = checkpoint.branch_id;
        self.checkpoints.insert(id, checkpoint);
        if let Some(mut branch) = self.branches.get_mut(&branch_id) {
            if !branch.metadata.checkpoints.contains(&id) {
                branch.metadata.checkpoints.push(id);
            }
        }
    }

    pub fn get_branch_events(
        &self,
        branch_id: &BranchId,
        start: Option<EventIndex>,
        limit: Option<usize>,
    ) -> TimelineResult<Vec<TimelineEvent>> {
        let branch_events = self
            .branch_events
            .get(branch_id)
            .ok_or(TimelineError::BranchNotFound(*branch_id))?;

        let start_idx = start.unwrap_or(0);
        let limit = limit.unwrap_or(usize::MAX);

        // Snapshot and ORDER the (index, id) pairs BEFORE applying the
        // limit. DashMap iteration is hash-ordered, so the previous
        // take-then-sort collected an ARBITRARY `limit`-sized subset and
        // only then sorted it — a limited query could return e.g. events
        // {3, 17, 90} instead of the first `limit` events at/after
        // `start`. For an agent paging history that is a silent wrong
        // answer, not a truncation.
        let mut keyed: Vec<(EventIndex, EventId)> = branch_events
            .iter()
            .map(|entry| (*entry.key(), *entry.value()))
            .collect();
        drop(branch_events);
        keyed.sort_unstable_by_key(|(idx, _)| *idx);

        let mut events: Vec<TimelineEvent> = keyed
            .into_iter()
            .filter(|(idx, _)| *idx >= start_idx)
            .take(limit)
            .filter_map(|(_, event_id)| self.events.get(&event_id).map(|e| e.clone()))
            .collect();

        // Branch index order and burned sequence order coincide today;
        // keep the explicit sort so the contract ("ascending sequence
        // numbers") holds even if a future path lets them diverge.
        events.sort_by_key(|e| e.sequence_number);

        Ok(events)
    }

    /// The first event of `replayed` — a slice of `branch_id`'s history in
    /// ascending sequence order (the whole history, or an undo prefix of it)
    /// — that a replay of that history alone cannot reproduce, per
    /// [`crate::replay::subset_replay_boundary`]; `None` when it replays
    /// faithfully.
    ///
    /// Every branch of this timeline ran in ONE runtime model, so the
    /// "foreign" events are every event this timeline holds outside
    /// `branch_id`'s index (its fork prefix and merged-in events are its
    /// own). The runtime twin of the durability boot guard, which derives the
    /// same two inputs from the persisted rows.
    pub fn replay_boundary(
        &self,
        branch_id: &BranchId,
        replayed: &[TimelineEvent],
    ) -> TimelineResult<Option<crate::replay::ReplayBoundary>> {
        let in_history: HashSet<EventId> = self
            .branch_events
            .get(branch_id)
            .ok_or(TimelineError::BranchNotFound(*branch_id))?
            .iter()
            .map(|entry| *entry.value())
            .collect();
        Ok(self.boundary_over(&in_history, replayed, &HashSet::new()))
    }

    /// [`Self::replay_boundary`] for a history whose events are
    /// `in_history`, with the events in `absent` treated as gone from the
    /// timeline (neither foreign nor producers).
    fn boundary_over(
        &self,
        in_history: &HashSet<EventId>,
        replayed: &[TimelineEvent],
        absent: &HashSet<EventId>,
    ) -> Option<crate::replay::ReplayBoundary> {
        let first_foreign = self
            .events
            .iter()
            .filter(|entry| !in_history.contains(entry.key()) && !absent.contains(entry.key()))
            .map(|entry| (entry.sequence_number, entry.metadata.branch_id))
            .min_by_key(|(seq, _)| *seq);
        let producer_outside = |solid: u64, before: u64| {
            self.events
                .iter()
                .filter(|entry| !absent.contains(entry.key()))
                .filter(|entry| entry.sequence_number < before)
                .filter(|entry| crate::replay::recorded_solid_outputs(entry).contains(&solid))
                .map(|entry| (entry.sequence_number, entry.metadata.branch_id))
                .max_by_key(|(seq, _)| *seq)
        };
        crate::replay::subset_replay_boundary(replayed, first_foreign, producer_outside)
    }

    /// What `truncate_branch(branch_id, cut_index, _)` removes, computed
    /// once, before any mutation, by the ONE set of rules both the real
    /// truncate ([`Self::truncate_branch`]) and its simulation
    /// ([`Self::replay_boundary_after_truncate`]) apply — so the two cannot
    /// drift:
    ///
    /// * `branch_id` loses every key at or after `cut_index`;
    /// * so does every Active child forked from it at or after `cut_index`
    ///   (its inherited copies are scrubbed; the child is then abandoned);
    /// * a dropped event that no index still references once those keys are
    ///   gone leaves the global event table (a sibling's or descendant's
    ///   copy keeps it).
    fn truncate_plan(
        &self,
        branch_id: BranchId,
        cut_index: EventIndex,
    ) -> TimelineResult<TruncatePlan> {
        let removed: Vec<(EventIndex, EventId)> = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?
            .iter()
            .filter(|entry| *entry.key() >= cut_index)
            .map(|entry| (*entry.key(), *entry.value()))
            .collect();
        // Anything forked from `branch_id` at or after `cut_index` had its
        // anchor pulled out from under it.
        let cascaded: Vec<BranchId> = self
            .branches
            .iter()
            .filter(|entry| {
                let b = entry.value();
                b.parent == Some(branch_id)
                    && b.fork_point.event_index >= cut_index
                    && matches!(b.state, BranchState::Active)
            })
            .map(|entry| *entry.key())
            .collect();
        let mut plan = TruncatePlan {
            branch: branch_id,
            removed,
            cascaded,
            purged: HashSet::new(),
        };
        // Keys first, then per-branch reads: never read the map while an
        // iterator holds one of its shards.
        let branches: Vec<BranchId> = self.branch_events.iter().map(|e| *e.key()).collect();
        let still_referenced: HashSet<EventId> = branches
            .iter()
            .flat_map(|branch| self.post_truncate_index(&plan, branch))
            .map(|(_, id)| id)
            .collect();
        plan.purged = plan
            .removed
            .iter()
            .map(|(_, id)| *id)
            .filter(|id| !still_referenced.contains(id))
            .collect();
        Ok(plan)
    }

    /// `branch`'s index, ascending, as it will be once `plan` is applied.
    fn post_truncate_index(
        &self,
        plan: &TruncatePlan,
        branch: &BranchId,
    ) -> Vec<(EventIndex, EventId)> {
        let scrubbed = *branch == plan.branch || plan.cascaded.contains(branch);
        let removed_keys: HashSet<EventIndex> = plan.removed.iter().map(|(k, _)| *k).collect();
        let mut index: Vec<(EventIndex, EventId)> = self
            .branch_events
            .get(branch)
            .map(|m| {
                m.iter()
                    .map(|entry| (*entry.key(), *entry.value()))
                    .filter(|(k, _)| !(scrubbed && removed_keys.contains(k)))
                    .collect()
            })
            .unwrap_or_default();
        index.sort_unstable_by_key(|(k, _)| *k);
        index
    }

    /// What [`Self::replay_boundary`] would report, AFTER
    /// [`Self::truncate_branch`]`(truncated, cut_index, _)`, for the first
    /// `replay_limit` events of `replay_branch` (a session pointer; the
    /// truncate clamps it to the branch's new length) — computed without
    /// mutating anything, from the same [`TruncatePlan`] the truncate
    /// applies.
    ///
    /// A truncate cannot be undone (it purges events and abandons cascaded
    /// children), so a caller that will rebuild the live model from a
    /// session's history after the truncate runs this FIRST and refuses the
    /// truncate when the rebuild would be refused.
    pub fn replay_boundary_after_truncate(
        &self,
        truncated: BranchId,
        cut_index: EventIndex,
        replay_branch: BranchId,
        replay_limit: u64,
    ) -> TimelineResult<Option<crate::replay::ReplayBoundary>> {
        let plan = self.truncate_plan(truncated, cut_index)?;
        let history = self.post_truncate_index(&plan, &replay_branch);
        let in_history: HashSet<EventId> = history.iter().map(|(_, id)| *id).collect();
        let limit = usize::try_from(replay_limit)
            .unwrap_or(usize::MAX)
            .min(history.len());
        let mut replayed: Vec<TimelineEvent> = history
            .iter()
            .filter_map(|(_, id)| self.events.get(id).map(|e| e.clone()))
            .collect();
        replayed.sort_by_key(|e| e.sequence_number);
        replayed.truncate(limit);
        Ok(self.boundary_over(&in_history, &replayed, &plan.purged))
    }

    /// Create a new branch
    pub async fn create_branch(
        &self,
        name: String,
        parent_branch: BranchId,
        fork_point: Option<EventIndex>,
        author: Author,
        purpose: crate::BranchPurpose,
    ) -> TimelineResult<BranchId> {
        // Validate parent branch exists
        if !self.branches.contains_key(&parent_branch) {
            return Err(TimelineError::BranchNotFound(parent_branch));
        }

        let branch_id = BranchId::new();
        let fork_index =
            fork_point.unwrap_or_else(|| self.get_branch_head(&parent_branch).unwrap_or(0));

        let branch = Branch {
            id: branch_id,
            name,
            fork_point: ForkPoint {
                branch_id: parent_branch,
                event_index: fork_index,
                timestamp: Utc::now(),
            },
            parent: Some(parent_branch),
            events: Arc::new(DashMap::new()),
            state: BranchState::Active,
            metadata: crate::BranchMetadata {
                created_by: author,
                created_at: Utc::now(),
                purpose,
                ai_context: None,
                checkpoints: Vec::new(),
            },
            protected: false,
            hidden: false,
        };

        // Copy events up to the fork point into a fresh map, THEN insert it.
        //
        // CRITICAL — DashMap shard self-deadlock: `parent_events` is a `Ref`
        // into the `branch_events` DashMap (a read guard on the parent's
        // shard). The child's entry is inserted into that SAME map. Holding the
        // parent's shard-read guard across the child insert deadlocks whenever
        // the child `BranchId` hashes to the parent's shard. Because the child
        // id is a fresh random `BranchId::new()`, the collision is
        // probabilistic — so this hung INTERMITTENTLY (a different fork each
        // run), which is exactly why the timeline tests timed out under load.
        // Collecting first and dropping the guard before the insert removes the
        // overlap. (Same bug class as the verify_api_key DashMap deadlock.)
        let new_branch_events = DashMap::new();
        if let Some(parent_events) = self.branch_events.get(&parent_branch) {
            for entry in parent_events.iter() {
                let idx = *entry.key();
                if idx <= fork_index {
                    new_branch_events.insert(idx, *entry.value());
                }
            }
        }
        self.branch_events.insert(branch_id, new_branch_events);

        self.branches.insert(branch_id, branch);

        Ok(branch_id)
    }

    /// Get current head of a branch
    pub fn get_branch_head(&self, branch_id: &BranchId) -> TimelineResult<EventIndex> {
        let branch_events = self
            .branch_events
            .get(branch_id)
            .ok_or(TimelineError::BranchNotFound(*branch_id))?;

        Ok(branch_events
            .iter()
            .map(|entry| *entry.key())
            .max()
            .unwrap_or(0))
    }

    /// Get timeline statistics
    pub fn get_stats(&self) -> TimelineStats {
        TimelineStats {
            total_events: self.events.len(),
            total_branches: self.branches.len(),
            total_checkpoints: self.checkpoints.len(),
            active_operations: self.active_operations.len(),
            active_sessions: self.session_positions.len(),
        }
    }

    /// Update session position.
    ///
    /// `event_index` is a *count* of applied events on `branch_id`, in
    /// the same sense used by [`Self::undo`] / [`Self::redo`] and
    /// `handlers/timeline.rs::reload_session_model`. Validated against
    /// the actual branch length so a stale or fabricated count cannot
    /// poison the session pointer (which would otherwise propagate an
    /// out-of-range `Internal` error on the next undo).
    ///
    /// Errors:
    /// - `BranchNotFound` if `branch_id` doesn't exist.
    /// - `InvalidOperation` if `event_index` exceeds the branch's
    ///   event count.
    pub fn update_session_position(
        &self,
        session_id: SessionId,
        branch_id: BranchId,
        event_index: EventIndex,
    ) -> TimelineResult<()> {
        let branch_events = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        let len = branch_events.len() as u64;
        drop(branch_events);
        if event_index > len {
            return Err(TimelineError::InvalidOperation(format!(
                "event_index {} exceeds branch length {} on {}",
                event_index, len, branch_id
            )));
        }

        let position = SessionPosition {
            branch_id,
            event_index,
            last_updated: Utc::now(),
        };

        self.session_positions.insert(session_id, position);
        Ok(())
    }

    /// The applied head of `branch_id` when it has a redo tail: the count of
    /// its history, in sequence order, the document holds applied (the
    /// events past it were undone and can be redone). `None` when the whole
    /// history is applied — every branch's state until an undo moves it.
    pub fn applied_head(&self, branch_id: &BranchId) -> Option<EventIndex> {
        self.applied_heads.get(branch_id).map(|head| *head)
    }

    /// The count of `branch_id`'s history the document holds applied: its
    /// [applied head](Self::applied_head), or the whole history when it has
    /// no redo tail. A session that starts working on the branch starts
    /// here, never past it.
    pub fn applied_count(&self, branch_id: &BranchId) -> TimelineResult<EventIndex> {
        let len = self
            .branch_events
            .get(branch_id)
            .ok_or(TimelineError::BranchNotFound(*branch_id))?
            .len() as u64;
        Ok(self
            .applied_head(branch_id)
            .map_or(len, |head| head.min(len)))
    }

    /// Set the applied head of `branch_id` to `count` (the same count sense
    /// as a session position). The applied head is per branch, not per
    /// session: the document has ONE live model, and undo/redo move what it
    /// holds. `count` equal to the history's length clears the redo tail.
    ///
    /// While a branch has a redo tail, the next operation appended to it
    /// discards that tail for good (see [`Self::add_operation`]).
    ///
    /// Errors: `BranchNotFound`; `InvalidOperation` when `count` exceeds the
    /// branch's history (nothing is changed).
    pub fn set_applied_head(&self, branch_id: BranchId, count: EventIndex) -> TimelineResult<()> {
        let len = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?
            .len() as u64;
        if count > len {
            return Err(TimelineError::InvalidOperation(format!(
                "applied head {} exceeds branch length {} on {}",
                count, len, branch_id
            )));
        }
        if count == len {
            self.applied_heads.remove(&branch_id);
        } else {
            self.applied_heads.insert(branch_id, count);
        }
        Ok(())
    }

    /// `branch_id`'s applied head as a STATE that survives later appends:
    /// `None` — no redo tail (the whole history is applied); `Some(None)` —
    /// nothing applied; `Some(Some(seq))` — applied through sequence `seq`.
    /// Restore it with [`Self::restore_applied_head_state`], never with a
    /// count read before the history changed.
    pub fn applied_head_state(&self, branch_id: &BranchId) -> TimelineResult<Option<Option<u64>>> {
        match self.applied_head(branch_id) {
            None => Ok(None),
            Some(count) => self.applied_head_sequence(branch_id, count).map(Some),
        }
    }

    /// Put back an applied head read with [`Self::applied_head_state`]:
    /// `None` clears it; otherwise the head covers exactly the history
    /// entries at or below the recorded sequence, counted against the
    /// history as it is NOW.
    pub fn restore_applied_head_state(
        &self,
        branch_id: BranchId,
        state: Option<Option<u64>>,
    ) -> TimelineResult<()> {
        match state {
            None => {
                self.branch_event_keys_sorted(&branch_id)?;
                self.applied_heads.remove(&branch_id);
                Ok(())
            }
            Some(last) => {
                let keys = self.branch_event_keys_sorted(&branch_id)?;
                let count = match last {
                    None => 0,
                    Some(seq) => keys.iter().filter(|key| **key <= seq).count() as u64,
                };
                self.set_applied_head(branch_id, count)
            }
        }
    }

    /// A mark that moves whenever the ledger does: the next sequence number
    /// (burned by every append and every reservation) and the number of
    /// events held (which also moves when a reserved sequence lands or a
    /// discard purges). A caller that decides from the ledger and acts later
    /// compares marks to know nothing landed in between.
    pub fn ledger_mark(&self) -> (u64, usize) {
        (self.next_sequence_number(), self.events.len())
    }

    /// The sequence number of the last event applied when `count` events of
    /// `branch_id`'s history (in sequence order) are applied — `None` for
    /// `count == 0`. This is how an applied head is written down durably: a
    /// sequence number names the same event however the history's count
    /// later shifts.
    ///
    /// Errors: `BranchNotFound`; `InvalidOperation` when `count` exceeds the
    /// branch's history.
    pub fn applied_head_sequence(
        &self,
        branch_id: &BranchId,
        count: EventIndex,
    ) -> TimelineResult<Option<u64>> {
        let keys = self.branch_event_keys_sorted(branch_id)?;
        match (count as usize).checked_sub(1) {
            None => Ok(None),
            Some(last) => keys.get(last).copied().map(Some).ok_or_else(|| {
                TimelineError::InvalidOperation(format!(
                    "applied head {} exceeds branch length {} on {}",
                    count,
                    keys.len(),
                    branch_id
                ))
            }),
        }
    }

    /// Discard `branch_id`'s redo tail for good, if it has one — called by
    /// the append path before a new event lands. The tail is removed by the
    /// plan a truncate at the tail's first entry applies
    /// ([`Self::truncate_plan`]): the branch loses those entries, a child
    /// forked inside the tail loses them too and is abandoned, and an event
    /// no history references any more leaves the event table. `main`'s
    /// protection guards a caller-requested truncate; it does not keep an
    /// undone operation alive past a new one.
    /// Whether `branch_id`'s redo tail (the steps undone and not redone)
    /// holds a part-graph event (`target.*`, `node.complete`): a new step
    /// would discard it, which the history refuses (see `append_internal`).
    pub fn redo_tail_holds_target(&self, branch_id: &BranchId) -> TimelineResult<bool> {
        let Some(count) = self.applied_head(branch_id) else {
            return Ok(false);
        };
        let keys = self.branch_event_keys_sorted(branch_id)?;
        let Some(events) = self.branch_events.get(branch_id) else {
            return Ok(false);
        };
        Ok(keys.iter().skip(count as usize).any(|key| {
            events
                .get(key)
                .and_then(|id| self.events.get(id.value()).map(|e| e.operation.clone()))
                .is_some_and(|op| match op {
                    Operation::Generic { command_type, .. } => {
                        crate::part_graph_projection::is_part_graph_kind(&command_type)
                    }
                    _ => false,
                })
        }))
    }

    fn discard_redo_tail(&self, branch_id: BranchId) -> TimelineResult<Option<RedoTailDiscard>> {
        let Some(count) = self.applied_head(&branch_id) else {
            return Ok(None);
        };
        let keys = self.branch_event_keys_sorted(&branch_id)?;
        let Some(&cut) = keys.get(count as usize) else {
            // The head reaches the history's end: there is no tail.
            self.applied_heads.remove(&branch_id);
            return Ok(None);
        };
        let plan = self.truncate_plan(branch_id, cut)?;
        self.apply_truncate_plan(&plan, cut);
        // The head stopped short of the end; it is gone with its tail.
        self.applied_heads.remove(&branch_id);
        let mut removed_sequences: Vec<u64> = plan.removed.iter().map(|(key, _)| *key).collect();
        removed_sequences.sort_unstable();
        let mut purged_sequences: Vec<u64> = plan
            .removed
            .iter()
            .filter(|(_, id)| plan.purged.contains(id))
            .map(|(key, _)| *key)
            .collect();
        purged_sequences.sort_unstable();
        let branch = self
            .branches
            .get(&branch_id)
            .map(|b| b.clone())
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        let cascaded = plan
            .cascaded
            .iter()
            .filter_map(|child| self.branches.get(child).map(|b| b.clone()))
            .collect();
        Ok(Some(RedoTailDiscard {
            branch,
            removed_sequences,
            purged_sequences,
            cascaded,
        }))
    }

    /// Get an event by ID
    pub fn get_event(&self, event_id: EventId) -> Option<TimelineEvent> {
        self.events.get(&event_id).map(|entry| entry.clone())
    }

    /// Durability boot restore: reinstate a persisted branch (by its metadata)
    /// and seed an empty per-branch event index for it. The branch's events are
    /// restored separately by [`rehydrate_events`](Self::rehydrate_events); this
    /// only re-establishes the branch's existence and fork point so those events
    /// have a home. `main` always exists (created by [`Timeline::new`]) and is
    /// never overwritten. A restored branch is reinstated `Active`; a persisted
    /// `Merged` / `Abandoned` state is applied afterwards by
    /// [`restore_branch_state`](Self::restore_branch_state), and the history
    /// entries its own events do not cover (the fork prefix, merged-in
    /// events) by [`rehydrate_branch_entries`](Self::rehydrate_branch_entries).
    ///
    /// `created_by` is the branch's PERSISTED author, restored verbatim so a
    /// reboot does not heal-away authorship (events already round-trip their
    /// authors verbatim; branches must too). `None` means the record predates
    /// author persistence — those restore as `Author::System`, the value every
    /// pre-field record was rehydrated with, never an upgraded guess.
    pub fn rehydrate_branch(
        &self,
        id: BranchId,
        name: String,
        parent: Option<BranchId>,
        fork_event_index: EventIndex,
        created_by: Option<Author>,
    ) {
        if id == BranchId::main() {
            return;
        }
        let branch = Branch {
            id,
            name,
            fork_point: ForkPoint {
                branch_id: parent.unwrap_or_else(BranchId::main),
                event_index: fork_event_index,
                timestamp: Utc::now(),
            },
            parent,
            events: Arc::new(DashMap::new()),
            state: BranchState::Active,
            metadata: crate::BranchMetadata {
                created_by: created_by.unwrap_or(Author::System),
                created_at: Utc::now(),
                purpose: crate::BranchPurpose::UserExploration {
                    description: "restored from durable storage".to_string(),
                },
                ai_context: None,
                checkpoints: Vec::new(),
            },
            protected: false,
            hidden: false,
        };
        self.branch_events.entry(id).or_default();
        self.branches.insert(id, branch);
    }

    /// Durability boot restore: reinsert persisted events verbatim, preserving
    /// their original `id`, `sequence_number`, `timestamp`, and `author`.
    ///
    /// This is deliberately NOT `add_operation`: re-appending would mint fresh
    /// ids/timestamps and re-burn sequence numbers, so the restored history
    /// would no longer match what was persisted (the timeline history endpoint
    /// must return byte-identical event ids/sequences after a restart). Events
    /// must be pre-sorted by `sequence_number`. Any event whose branch does not
    /// exist is an error — a corrupt/truncated log surfaces loudly rather than
    /// silently dropping events.
    ///
    /// After restoring, the global `event_counter` is advanced past the highest
    /// restored sequence so subsequent live appends never collide with a
    /// restored one.
    pub fn rehydrate_events(&self, events: Vec<TimelineEvent>) -> TimelineResult<()> {
        let mut next_seq = self.event_counter.load(Ordering::SeqCst);
        for event in events {
            let branch_id = event.metadata.branch_id;
            let seq = event.sequence_number;
            let event_id = event.id;

            let branch_events = self
                .branch_events
                .get(&branch_id)
                .ok_or(TimelineError::BranchNotFound(branch_id))?;
            branch_events.insert(seq, event_id);
            drop(branch_events);

            // Mirror the entity→event index so entity-scoped queries (and the
            // dependency projection) work on a restored log exactly as on a
            // live one. A restored event already CARRIES its typed channels,
            // so they are read straight off it — re-deriving them from the
            // operation here would let a restored index disagree with the live
            // one it is supposed to reproduce.
            self.index_event_entities(event_id, &event.inputs, &event.outputs);

            self.events.insert(event_id, event);
            next_seq = next_seq.max(seq.saturating_add(1));
        }

        // Advance the counter past every restored sequence (monotonic CAS).
        self.ensure_next_sequence_at_least(next_seq);
        Ok(())
    }

    /// Advance the sequence counter so the next appended event is numbered at
    /// least `next` (monotonic: never moves the counter backwards).
    ///
    /// Durability boot calls this with one past the highest sequence held by
    /// ANY stored row — including a quarantined tail, corrupt rows and rows
    /// from unknown branches, none of which are rehydrated. Advancing only past
    /// the restored events would number the next operation inside the stored
    /// tail and persist a second row under an existing sequence.
    pub fn ensure_next_sequence_at_least(&self, next: u64) {
        let mut cur = self.event_counter.load(Ordering::SeqCst);
        while cur < next {
            match self
                .event_counter
                .compare_exchange(cur, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Durability boot restore: add entries to a branch's history index for
    /// events that are ALREADY in the timeline (restored by
    /// [`rehydrate_events`](Self::rehydrate_events) under their origin
    /// branch).
    ///
    /// `rehydrate_events` files each event only under the branch that
    /// recorded it. The in-memory rules give a branch more than that: a fork
    /// copies the parent's prefix into the child's index
    /// ([`create_branch`](Self::create_branch)), and a merge inserts the
    /// source's events into the target's index
    /// ([`merge_branches`](Self::merge_branches)). This is how a restored
    /// branch gets those entries back, under their original sequence numbers.
    ///
    /// Validate first, mutate later: the branch must exist and every
    /// `(sequence, event id)` pair must name an event present in the timeline
    /// under exactly that sequence number. On any mismatch nothing is inserted
    /// and the first mismatch is returned — a restored history never points at
    /// an event the timeline does not hold.
    pub fn rehydrate_branch_entries(
        &self,
        branch_id: BranchId,
        entries: &[(EventIndex, EventId)],
    ) -> TimelineResult<()> {
        if !self.branches.contains_key(&branch_id) {
            return Err(TimelineError::BranchNotFound(branch_id));
        }
        for (sequence, event_id) in entries {
            let recorded = self
                .events
                .get(event_id)
                .map(|event| event.sequence_number)
                .ok_or(TimelineError::EventNotFound(*event_id))?;
            if recorded != *sequence {
                return Err(TimelineError::Internal(format!(
                    "event {event_id} is recorded at sequence {recorded}, not {sequence}; \
                     refusing to file it in branch {branch_id} under the wrong position"
                )));
            }
        }
        let index = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        for (sequence, event_id) in entries {
            index.insert(*sequence, *event_id);
        }
        Ok(())
    }

    /// Durability boot restore: remove `sequences` from `branch_id`'s history
    /// index — the entries [`rehydrate_events`](Self::rehydrate_events) filed
    /// under the branch that recorded them although that branch's durable
    /// history discarded them (a redo tail a later operation dropped, whose
    /// event another branch still holds). The events stay in the timeline for
    /// the branches that hold them.
    ///
    /// Errors: `BranchNotFound` (nothing removed).
    pub fn remove_branch_entries(
        &self,
        branch_id: BranchId,
        sequences: &[EventIndex],
    ) -> TimelineResult<()> {
        let index = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        for sequence in sequences {
            index.remove(sequence);
        }
        Ok(())
    }

    /// Reinstate a branch's lifecycle state from the durable store.
    ///
    /// Two callers, one meaning — "the store is the truth for this state":
    /// boot, where [`rehydrate_branch`](Self::rehydrate_branch) creates every
    /// branch `Active` and this applies the persisted `Merged` / `Abandoned`
    /// state (including `main`'s, which `rehydrate_branch` never touches);
    /// and a refused transition, where the in-memory flip is undone because
    /// its durable write failed and the store still holds the old state.
    pub fn restore_branch_state(
        &self,
        branch_id: BranchId,
        state: BranchState,
    ) -> TimelineResult<()> {
        let mut branch = self
            .branches
            .get_mut(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        branch.state = state;
        Ok(())
    }

    /// Undo a merge whose durable write failed: remove exactly the entries the
    /// merge inserted into `target` and return `source` to `Active`.
    ///
    /// `inserted` must be the keys the merge ADDED (target-after minus
    /// target-before), never the source's whole history — entries the target
    /// already held stay. Refuses, without touching anything, unless `source`
    /// is currently `Merged` into `target`: reverting a merge that did not
    /// happen would re-open a branch some other transition closed.
    pub fn revert_merge(
        &self,
        source: BranchId,
        target: BranchId,
        inserted: &[EventIndex],
    ) -> TimelineResult<()> {
        {
            let branch = self
                .branches
                .get(&source)
                .ok_or(TimelineError::BranchNotFound(source))?;
            match &branch.state {
                BranchState::Merged { into, .. } if *into == target => {}
                other => {
                    return Err(TimelineError::InvalidOperation(format!(
                        "branch {source} is not merged into {target} (state={other:?}); \
                         refusing to revert a merge that did not happen"
                    )));
                }
            }
        }
        {
            let index = self
                .branch_events
                .get(&target)
                .ok_or(TimelineError::BranchNotFound(target))?;
            for sequence in inserted {
                index.remove(sequence);
            }
        }
        if let Some(mut branch) = self.branches.get_mut(&source) {
            branch.state = BranchState::Active;
        }
        Ok(())
    }

    /// Get checkpoints for a branch
    pub fn get_branch_checkpoints(&self, branch_id: &BranchId) -> Vec<CheckpointId> {
        self.branches
            .get(branch_id)
            .map(|branch| branch.metadata.checkpoints.clone())
            .unwrap_or_default()
    }

    /// Get entities affected by an event
    pub fn get_event_entities(&self, event_id: &EventId) -> TimelineResult<Vec<EntityId>> {
        let event = self
            .events
            .get(event_id)
            .ok_or(TimelineError::EventNotFound(*event_id))?;

        let mut entities = Vec::new();

        // Add created entities
        entities.extend(event.outputs.created.iter().map(|e| e.id));

        // Add modified entities
        entities.extend(event.outputs.modified.iter().cloned());

        // Add deleted entities
        entities.extend(event.outputs.deleted.iter().cloned());

        Ok(entities)
    }

    /// Record an operation in the timeline on the session's active branch.
    ///
    /// Returns `SessionNotFound` if the session has no recorded position
    /// — previously this fell back to `BranchId::main()`, which silently
    /// routed every untracked session's operations onto main and made
    /// "lost session" failures invisible. Loud failure is correct here:
    /// the api-server seeds every session's position at connect time
    /// (see `handlers/timeline.rs::ensure_session_position_at_head`), so
    /// a missing entry is genuinely a programmer error.
    ///
    /// AUTHORSHIP-A1: `author` is a required parameter, not an internal
    /// default. This function used to hardcode `Author::System` for
    /// every call regardless of who made the request, which silently
    /// discarded whatever authorship the caller intended to record.
    /// Callers must derive `author` from an authenticated principal
    /// (see `api-server`'s `author_from_auth_info`) rather than trusting
    /// client-supplied data.
    pub async fn record_operation(
        &self,
        session_id: uuid::Uuid,
        operation: Operation,
        author: Author,
    ) -> TimelineResult<EventId> {
        let session = SessionId::new(session_id.to_string());
        let position = self
            .session_positions
            .get(&session)
            .map(|p| p.clone())
            .ok_or(TimelineError::SessionNotFound)?;

        self.add_operation(operation, author, position.branch_id)
            .await
    }

    /// Undo the last operation for a session.
    ///
    /// Takes `&self` (not `&mut self`): all underlying state lives behind
    /// `Arc<DashMap>` / `AtomicU64`, so callers may hold a read lock on the
    /// outer `RwLock<Timeline>` while invoking this. That's important because
    /// the API server's request handlers `.await` this call, and a write lock
    /// held across an `.await` would serialize all timeline traffic.
    ///
    /// # Position semantics
    ///
    /// `event_index` is the *count of applied events on this branch*
    /// (matching `handlers/timeline.rs::reload_session_model`, which
    /// truncates the sorted-by-sequence-number event list to that
    /// length). `event_index == 0` means nothing is applied. `K` means
    /// the K-th event in branch-order is the last applied one.
    ///
    /// `branch_events` keys are *global sequence numbers*, not 0..N
    /// counts. When a fork creates a child that inherits parent events
    /// `[0..fork_index]`, then sibling traffic on the parent advances
    /// the global counter, the child's keys can be sparse (e.g.
    /// `{0, 1, 7, 9}`). To stay consistent with the count-based
    /// `event_index`, we sort the keys and walk by index, never by key.
    ///
    /// We deliberately do **not** record an "Undo" marker event: markers
    /// would pollute `branch_events` with synthetic entries the replay
    /// layer can't apply, and would shift the head past the session's
    /// logical position so subsequent undo/redo arithmetic drifts. Undo
    /// is a position-pointer move, not a new event.
    pub async fn undo(&self, session_id: uuid::Uuid) -> TimelineResult<EventId> {
        let session = SessionId::new(session_id.to_string());

        // Snapshot under a short-lived guard so the DashMap reference is
        // dropped before we re-acquire write access via
        // `update_session_position`.
        let position = self
            .session_positions
            .get(&session)
            .map(|p| p.clone())
            .ok_or(TimelineError::SessionNotFound)?;

        if position.event_index == 0 {
            return Err(TimelineError::NoMoreUndo);
        }

        // Walk the branch's events in sorted-by-key order; the K-th
        // applied event is `sorted_keys[K - 1]`. This is gap-safe — keys
        // can be sparse from cross-branch traffic without breaking undo.
        let sorted_keys = self.branch_event_keys_sorted(&position.branch_id)?;
        let kth = (position.event_index as usize)
            .checked_sub(1)
            .ok_or(TimelineError::NoMoreUndo)?;
        if kth >= sorted_keys.len() {
            // Position pointer is past the end of the branch — caller
            // contract violated (e.g. truncate happened without
            // clamping, or position was never refreshed). Be loud.
            return Err(TimelineError::Internal(format!(
                "session position event_index={} exceeds branch length {} on {}",
                position.event_index,
                sorted_keys.len(),
                position.branch_id
            )));
        }
        let target_key = sorted_keys[kth];

        // Move the session pointer back over the whole ACTION the undone
        // step belongs to (one request -- a box's create and placement), so
        // one click is one undo. A step with no action moves alone. Replay
        // rebuilds the live model from the first `new_index` events of the
        // branch (sorted by sequence_number).
        let action = self.action_of_key(&position.branch_id, target_key);
        let mut new_index = kth;
        while action.is_some()
            && new_index > 0
            && self.action_of_key(&position.branch_id, sorted_keys[new_index - 1]) == action
        {
            new_index -= 1;
        }
        // The action's FIRST step names what was undone (a box's create, not
        // its placement), as redo names the first step it brings back.
        let first_key = sorted_keys[new_index];
        let event_id = {
            let branch_events = self
                .branch_events
                .get(&position.branch_id)
                .ok_or(TimelineError::BranchNotFound(position.branch_id))?;
            branch_events.get(&first_key).map(|r| *r).ok_or_else(|| {
                TimelineError::Internal(format!(
                    "branch {} lost event at key {} between key-snapshot and lookup",
                    position.branch_id, first_key
                ))
            })?
        };
        self.update_session_position(session, position.branch_id, new_index as EventIndex)?;

        Ok(event_id)
    }

    /// Redo the last undone operation for a session.
    ///
    /// Takes `&self` for the same reason as [`Self::undo`]: `Arc<DashMap>`
    /// interior state means concurrent reads through the outer `RwLock` are
    /// safe, which keeps the API server's `.await` on this call from
    /// monopolizing the timeline.
    ///
    /// Position semantics: same as [`Self::undo`]. Redo advances the
    /// count-pointer by one when there is a *next* event in branch
    /// order; the returned `EventId` is the event that has just become
    /// "applied". As with undo, no marker event is written — redo is a
    /// pointer move.
    pub async fn redo(&self, session_id: uuid::Uuid) -> TimelineResult<EventId> {
        let session = SessionId::new(session_id.to_string());

        let position = self
            .session_positions
            .get(&session)
            .map(|p| p.clone())
            .ok_or(TimelineError::SessionNotFound)?;

        let sorted_keys = self.branch_event_keys_sorted(&position.branch_id)?;
        let next_kth = position.event_index as usize;
        if next_kth >= sorted_keys.len() {
            return Err(TimelineError::NoMoreRedo);
        }
        let target_key = sorted_keys[next_kth];
        let next_event_id = {
            let branch_events = self
                .branch_events
                .get(&position.branch_id)
                .ok_or(TimelineError::BranchNotFound(position.branch_id))?;
            branch_events.get(&target_key).map(|r| *r).ok_or_else(|| {
                TimelineError::Internal(format!(
                    "branch {} lost event at key {} between key-snapshot and lookup",
                    position.branch_id, target_key
                ))
            })?
        };

        // Forward over the whole action the next step belongs to (see
        // `undo`); a step with no action moves alone.
        let action = self.action_of_key(&position.branch_id, target_key);
        let mut new_index = next_kth + 1;
        while action.is_some()
            && new_index < sorted_keys.len()
            && self.action_of_key(&position.branch_id, sorted_keys[new_index]) == action
        {
            new_index += 1;
        }
        self.update_session_position(session, position.branch_id, new_index as EventIndex)?;

        Ok(next_event_id)
    }

    /// The action (`roshera.action`) of the step at `key` on `branch`:
    /// `None` for a step recorded before actions were stamped, or one with
    /// no request behind it.
    fn action_of_key(&self, branch: &BranchId, key: EventIndex) -> Option<uuid::Uuid> {
        let event_id = *self.branch_events.get(branch)?.get(&key)?;
        let event = self.events.get(&event_id)?;
        let Operation::Generic { parameters, .. } = &event.operation else {
            return None;
        };
        let raw = parameters
            .get("facets")?
            .get(geometry_engine::operations::recorder::ActionFacet::NAME)?;
        serde_json::from_value::<geometry_engine::operations::recorder::ActionFacet>(raw.clone())
            .ok()
            .map(|facet| facet.id)
    }

    /// Sorted snapshot of a branch's `branch_events` keys.
    ///
    /// `branch_events` is a `DashMap<EventIndex, EventId>` — its keys are
    /// global sequence numbers and its iteration order is non-deterministic.
    /// Many places in the engine (undo, redo, position validation, replay)
    /// need *branch-local ordinal* access ("the K-th event on this
    /// branch"); this helper materializes that ordering once.
    ///
    /// Cost is O(N log N) per call where N is the branch's event count.
    /// Branches are bounded in practice (10²–10³ events), and the call
    /// happens at most once per undo/redo/replay tick, so we don't
    /// cache.
    fn branch_event_keys_sorted(&self, branch_id: &BranchId) -> TimelineResult<Vec<EventIndex>> {
        let branch_events = self
            .branch_events
            .get(branch_id)
            .ok_or(TimelineError::BranchNotFound(*branch_id))?;
        let mut keys: Vec<EventIndex> = branch_events.iter().map(|e| *e.key()).collect();
        keys.sort_unstable();
        Ok(keys)
    }

    /// Verify a branch exists; the actual geometry replay that "switches"
    /// the live `BRepModel` happens in the api-server, which calls
    /// `get_branch_events(...)` and replays via the kernel. The timeline
    /// itself does not own a current-branch pointer — multiple sessions
    /// can live on different branches simultaneously, and the
    /// "active branch" concept exists only at the recorder/session
    /// layer. So this is a validating no-op, not a stub.
    ///
    /// Takes `&self` (downgraded from `&mut self`) so it composes with
    /// concurrent readers — the api-server holds a write lock when
    /// calling this, but downgrading makes it possible for callers that
    /// already hold a read guard (recorder bridge, snapshot exporters)
    /// to validate without dropping their guard.
    pub async fn switch_branch(&self, branch_id: BranchId) -> TimelineResult<()> {
        if !self.branches.contains_key(&branch_id) {
            return Err(TimelineError::BranchNotFound(branch_id));
        }
        Ok(())
    }

    /// Merge `source_branch` into `target_branch`.
    ///
    /// * **Existence + state checks.** Both branches must exist and be
    ///   distinct. Source must be `Active` (merging an already-merged
    ///   or abandoned branch is a no-op at best, a corruption at
    ///   worst). Target must be `Active` to receive events.
    ///
    /// * **Fast-forward detection.** Source can fast-forward into target
    ///   when target's sorted event keys are a *prefix* of source's. In
    ///   that case we copy the source-only suffix into target's
    ///   `branch_events` (preserving global sequence numbers — they're
    ///   still valid IDs in `events`) and report success with zero
    ///   conflicts. This applies regardless of `strategy` — a clean
    ///   fast-forward never needs conflict resolution, exactly as
    ///   `git merge` fast-forwards even without `--ff-only`.
    ///
    /// * **Divergent detection + `strategy` dispatch.** If both branches
    ///   have events the other doesn't:
    ///   - `MergeStrategy::FastForward` refuses with `BranchConflict`
    ///     naming the divergence shape — this is git's `merge --ff-only`
    ///     contract, and `tests/git_semantics.rs` pins it byte-for-byte.
    ///   - Every other strategy attempts a real three-way merge: each
    ///     side's post-fork events are classified into
    ///     [`crate::branch::ConflictSubject`]s via
    ///     [`get_affected_subjects`], and subjects touched by both sides
    ///     are run through the taxonomy in
    ///     `Roshera-vault/Research/2026-07-29-timeline-beyond-git.md`
    ///     §3.1 (`classify_subject_conflict`, below). If any conflicts
    ///     are found, they are returned in `MergeResult` (`success:
    ///     false`, populated `conflicts`) — **not** an `Err` — because
    ///     an agent needs the witnesses to resolve them, not just a
    ///     failure. `ConflictStrategy` (nested inside `ThreeWay`) is
    ///     not consulted for auto-resolution in this slice: detection
    ///     and reporting are implemented; resolution is not, and
    ///     `conflict.resolution` is always `None` on the way out.
    ///   - If no conflicts are found, the merge proceeds: source-only
    ///     events are appended into target's `branch_events` (their
    ///     global sequence numbers are preserved, so replay interleaves
    ///     both sides' events by the order they were originally
    ///     created — there is no synthetic "merge commit" event).
    ///
    /// * **State transition.** On success, source is marked
    ///   `BranchState::Merged { into: target_branch, at: now }`.
    pub async fn merge_branches(
        &self,
        source_branch: BranchId,
        target_branch: BranchId,
        strategy: MergeStrategy,
    ) -> TimelineResult<MergeResult> {
        let started = std::time::Instant::now();

        if source_branch == target_branch {
            return Err(TimelineError::InvalidOperation(
                "cannot merge a branch into itself".to_string(),
            ));
        }

        // Existence + state checks.
        let source_state = self
            .branches
            .get(&source_branch)
            .ok_or(TimelineError::BranchNotFound(source_branch))?
            .state
            .clone();
        let target_state = self
            .branches
            .get(&target_branch)
            .ok_or(TimelineError::BranchNotFound(target_branch))?
            .state
            .clone();
        if !matches!(source_state, BranchState::Active) {
            return Err(TimelineError::InvalidOperation(format!(
                "source branch {} is not active (state={:?})",
                source_branch, source_state
            )));
        }
        if !matches!(target_state, BranchState::Active) {
            return Err(TimelineError::InvalidOperation(format!(
                "target branch {} is not active (state={:?})",
                target_branch, target_state
            )));
        }

        // Snapshot both branches' (key, event_id) sequences in sorted
        // order. This is the basis for FF detection. Shared with
        // `preview_merge` so the preview and the merge read the exact
        // same sequence shape (one lane).
        let source_seq = self.branch_sequence(&source_branch)?;
        let target_seq = self.branch_sequence(&target_branch)?;

        // Already up-to-date: target already contains every event source has.
        // The event-sequence prefix IS the git commit-DAG ancestry test: if
        // source's sequence is a prefix of target's, then source's head event is
        // an ancestor of target's head, so target already incorporates source.
        if source_seq.len() <= target_seq.len()
            && source_seq
                .iter()
                .zip(target_seq.iter())
                .all(|(s, t)| s == t)
        {
            // Mark source merged anyway — semantically it's "merged into
            // target", just with nothing new to copy.
            if let Some(mut branch) = self.branches.get_mut(&source_branch) {
                branch.state = BranchState::Merged {
                    into: target_branch,
                    at: Utc::now(),
                };
            }
            return Ok(MergeResult {
                success: true,
                merged_events: Vec::new(),
                conflicts: Vec::new(),
                modified_entities: HashSet::new(),
                statistics: MergeStatistics {
                    events_merged: 0,
                    conflicts_count: 0,
                    auto_resolved: 0,
                    entities_affected: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                },
            });
        }

        // Fast-forward case: target_seq is a strict prefix of source_seq — i.e.
        // target's head event is an ancestor of source's head in the commit DAG,
        // which is exactly git's fast-forward precondition. (Two branches that
        // merely share a common base but have each advanced are NOT a prefix of
        // one another and fall through to the divergent path below.)
        let ff =
            target_seq.len() < source_seq.len() && source_seq[..target_seq.len()] == target_seq[..];
        if ff {
            // Copy source's suffix (events target doesn't yet have) into
            // target's branch_events. Sequence numbers are preserved —
            // they're already valid IDs in `self.events`.
            let suffix = &source_seq[target_seq.len()..];
            let merged_events: Vec<TimelineEvent> = {
                let target_events = self
                    .branch_events
                    .get(&target_branch)
                    .ok_or(TimelineError::BranchNotFound(target_branch))?;
                let mut copied = Vec::with_capacity(suffix.len());
                for (idx, eid) in suffix {
                    target_events.insert(*idx, *eid);
                    if let Some(ev) = self.events.get(eid) {
                        copied.push(ev.clone());
                    }
                }
                copied
            };

            let mut affected: HashSet<EntityId> = HashSet::new();
            for ev in &merged_events {
                affected.extend(ev.outputs.created.iter().map(|c| c.id));
                affected.extend(ev.outputs.modified.iter().copied());
                affected.extend(ev.outputs.deleted.iter().copied());
            }

            if let Some(mut branch) = self.branches.get_mut(&source_branch) {
                branch.state = BranchState::Merged {
                    into: target_branch,
                    at: Utc::now(),
                };
            }

            let n = merged_events.len();
            let affected_count = affected.len();
            return Ok(MergeResult {
                success: true,
                merged_events,
                conflicts: Vec::new(),
                modified_entities: affected,
                statistics: MergeStatistics {
                    events_merged: n,
                    conflicts_count: 0,
                    auto_resolved: 0,
                    entities_affected: affected_count,
                    duration_ms: started.elapsed().as_millis() as u64,
                },
            });
        }

        // Divergent — neither prefix nor identical.
        let common_prefix_len = source_seq
            .iter()
            .zip(target_seq.iter())
            .take_while(|(s, t)| s == t)
            .count();

        // Strategy dispatch on divergence. `FastForward` is git's
        // `merge --ff-only`: it refuses rather than fabricating a merge
        // (`tests/git_semantics.rs` pins this exact error shape).
        // `ThreeWay` runs the real taxonomy below. `Squash` / `Rebase` /
        // `CherryPick` are declared strategy variants with no divergent-
        // merge implementation in this slice — dispatching them into the
        // `ThreeWay` taxonomy would silently give a caller who asked for
        // "squash the branch into one commit" or "rebase onto target"
        // plain three-way semantics instead, with nothing telling it.
        // Refuse loudly by name instead, the same contract AUDIT-M3 set
        // for `ConflictStrategy::AI` below.
        match &strategy {
            MergeStrategy::FastForward => {
                return Err(TimelineError::BranchConflict(format!(
                    "branches {} and {} have diverged: common prefix = {} events, source-only = {}, target-only = {}; \
                     fast-forward-only merge cannot resolve divergence — retry with \
                     MergeStrategy::ThreeWay for a real three-way merge",
                    source_branch,
                    target_branch,
                    common_prefix_len,
                    source_seq.len() - common_prefix_len,
                    target_seq.len() - common_prefix_len,
                )));
            }
            MergeStrategy::ThreeWay { conflict_strategy } => {
                // AUDIT-M3 (carried forward from the deleted `BranchMerger`):
                // a caller that explicitly asks for AI-resolved conflicts
                // must be told no model dispatcher is wired, not silently
                // downgraded to a strategy it didn't choose.
                if let crate::branch::ConflictStrategy::AI { model, .. } = conflict_strategy {
                    return Err(TimelineError::NotImplemented(format!(
                        "ConflictStrategy::AI requested model '{model}' but no model dispatcher \
                         is wired into Timeline::merge_branches; use PreferSource / PreferTarget \
                         / PreferNewest / Manual instead, or resolve the reported conflicts \
                         yourself and retry",
                    )));
                }
                // Every other ConflictStrategy (PreferSource / PreferTarget
                // / PreferNewest / Manual) is accepted but, in this slice,
                // not consulted for auto-resolution — conflicts are
                // detected and reported (see below), never silently
                // resolved. `conflict.resolution` stays `None`.
            }
            MergeStrategy::Squash { .. }
            | MergeStrategy::Rebase
            | MergeStrategy::CherryPick { .. } => {
                return Err(TimelineError::NotImplemented(format!(
                    "MergeStrategy::{:?} has no divergent-merge implementation; \
                     branches {} and {} have diverged (common prefix = {} events, \
                     source-only = {}, target-only = {}) — use MergeStrategy::ThreeWay to \
                     detect and report conflicts",
                    strategy,
                    source_branch,
                    target_branch,
                    common_prefix_len,
                    source_seq.len() - common_prefix_len,
                    target_seq.len() - common_prefix_len,
                )));
            }
        }

        // Real three-way merge (spec: 2026-07-29-timeline-beyond-git.md
        // §3.1, §5 step 3). Resolve each side's post-common-prefix events.
        let source_only = self.events_for(&source_seq[common_prefix_len..]);
        let target_only = self.events_for(&target_seq[common_prefix_len..]);

        let conflicts = classify_divergence_conflicts(&source_only, &target_only);

        if !conflicts.is_empty() {
            let conflicts_count = conflicts.len();
            // A conflicted merge is reported, not erred: an agent needs
            // the typed witnesses (subject, conflict_type, both events)
            // to decide how to resolve, not just that resolution failed.
            return Ok(MergeResult {
                success: false,
                merged_events: Vec::new(),
                conflicts,
                modified_entities: HashSet::new(),
                statistics: MergeStatistics {
                    events_merged: 0,
                    conflicts_count,
                    auto_resolved: 0,
                    entities_affected: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                },
            });
        }

        // No conflicts: source-only events are independently mergeable.
        // Append them into target's branch_events, preserving their
        // global sequence numbers (same mechanism as the fast-forward
        // path above). Target-only events are already present.
        let merged_events: Vec<TimelineEvent> = {
            let target_events = self
                .branch_events
                .get(&target_branch)
                .ok_or(TimelineError::BranchNotFound(target_branch))?;
            for ev in &source_only {
                target_events.insert(ev.sequence_number, ev.id);
            }
            source_only.clone()
        };

        let mut affected: HashSet<EntityId> = HashSet::new();
        for ev in &merged_events {
            affected.extend(ev.outputs.created.iter().map(|c| c.id));
            affected.extend(ev.outputs.modified.iter().copied());
            affected.extend(ev.outputs.deleted.iter().copied());
        }

        if let Some(mut branch) = self.branches.get_mut(&source_branch) {
            branch.state = BranchState::Merged {
                into: target_branch,
                at: Utc::now(),
            };
        }

        let n = merged_events.len();
        let affected_count = affected.len();
        Ok(MergeResult {
            success: true,
            merged_events,
            conflicts: Vec::new(),
            modified_entities: affected,
            statistics: MergeStatistics {
                events_merged: n,
                conflicts_count: 0,
                auto_resolved: 0,
                entities_affected: affected_count,
                duration_ms: started.elapsed().as_millis() as u64,
            },
        })
    }

    /// One branch's `(EventIndex, EventId)` sequence in ascending index
    /// order — the shape both `merge_branches` and [`preview_merge`]
    /// reason over. Private: the sorted-pair form is a merge-lane
    /// implementation detail, not a public read model.
    fn branch_sequence(&self, branch: &BranchId) -> TimelineResult<Vec<(EventIndex, EventId)>> {
        let m = self
            .branch_events
            .get(branch)
            .ok_or(TimelineError::BranchNotFound(*branch))?;
        let mut v: Vec<(EventIndex, EventId)> = m.iter().map(|e| (*e.key(), *e.value())).collect();
        drop(m);
        v.sort_unstable_by_key(|(k, _)| *k);
        Ok(v)
    }

    /// Materialize the events behind a `(EventIndex, EventId)` slice, in
    /// slice order. Ids whose event has been garbage-collected are
    /// skipped (mirrors the long-standing `filter_map` behaviour).
    fn events_for(&self, seq: &[(EventIndex, EventId)]) -> Vec<TimelineEvent> {
        seq.iter()
            .filter_map(|(_, eid)| self.events.get(eid).map(|e| e.clone()))
            .collect()
    }

    /// Read-only merge preview: how `source` relates to `target` and the
    /// exact typed conflict set a three-way merge would report — WITHOUT
    /// merging anything or flipping any branch state.
    ///
    /// This is the `timeline_conflicts` agent verb (spec
    /// `2026-07-29-timeline-beyond-git.md` §6): an agent decides *how*
    /// to resolve before committing to a merge, instead of learning the
    /// shape only from a failed attempt.
    ///
    /// Gate parity: the same self-merge / existence / `Active`-state
    /// checks as [`merge_branches`](Self::merge_branches), so a
    /// successful preview implies the merge gate will admit the same
    /// branch pair. The sequencing (`branch_sequence`) and taxonomy
    /// (`classify_divergence_conflicts`) are the shared single-lane
    /// helpers `merge_branches` itself uses — the preview cannot drift
    /// from the merge because they run the same code.
    pub fn preview_merge(
        &self,
        source_branch: BranchId,
        target_branch: BranchId,
    ) -> TimelineResult<MergePreview> {
        if source_branch == target_branch {
            return Err(TimelineError::InvalidOperation(
                "cannot merge a branch into itself".to_string(),
            ));
        }
        let source_state = self
            .branches
            .get(&source_branch)
            .ok_or(TimelineError::BranchNotFound(source_branch))?
            .state
            .clone();
        let target_state = self
            .branches
            .get(&target_branch)
            .ok_or(TimelineError::BranchNotFound(target_branch))?
            .state
            .clone();
        if !matches!(source_state, BranchState::Active) {
            return Err(TimelineError::InvalidOperation(format!(
                "source branch {} is not active (state={:?})",
                source_branch, source_state
            )));
        }
        if !matches!(target_state, BranchState::Active) {
            return Err(TimelineError::InvalidOperation(format!(
                "target branch {} is not active (state={:?})",
                target_branch, target_state
            )));
        }

        let source_seq = self.branch_sequence(&source_branch)?;
        let target_seq = self.branch_sequence(&target_branch)?;

        // Already up-to-date: source's sequence is a prefix of target's.
        if source_seq.len() <= target_seq.len()
            && source_seq
                .iter()
                .zip(target_seq.iter())
                .all(|(s, t)| s == t)
        {
            return Ok(MergePreview {
                relationship: BranchRelationship::UpToDate,
                conflicts: Vec::new(),
            });
        }

        // Fast-forward: target's sequence is a strict prefix of source's.
        if target_seq.len() < source_seq.len() && source_seq[..target_seq.len()] == target_seq[..] {
            return Ok(MergePreview {
                relationship: BranchRelationship::FastForward {
                    events_ahead: source_seq.len() - target_seq.len(),
                },
                conflicts: Vec::new(),
            });
        }

        // Divergent: classify with the same taxonomy the merge runs.
        let common_prefix_len = source_seq
            .iter()
            .zip(target_seq.iter())
            .take_while(|(s, t)| s == t)
            .count();
        let source_only = self.events_for(&source_seq[common_prefix_len..]);
        let target_only = self.events_for(&target_seq[common_prefix_len..]);
        let conflicts = classify_divergence_conflicts(&source_only, &target_only);

        Ok(MergePreview {
            relationship: BranchRelationship::Divergent {
                // Counted from the sequences (not the materialized
                // events) so these numbers match the divergence shape
                // `merge_branches`'s ff-only refusal reports.
                common_prefix: common_prefix_len,
                source_only: source_seq.len() - common_prefix_len,
                target_only: target_seq.len() - common_prefix_len,
            },
            conflicts,
        })
    }

    /// Create a new branch with purpose (simplified interface)
    pub async fn create_branch_simple(
        &self,
        name: String,
        description: Option<String>,
        purpose: crate::BranchPurpose,
    ) -> TimelineResult<BranchId> {
        let branch_purpose = if let Some(desc) = description {
            crate::BranchPurpose::UserExploration { description: desc }
        } else {
            purpose
        };

        self.create_branch(name, BranchId::main(), None, Author::System, branch_purpose)
            .await
    }

    /// Get the branch ID for a session
    pub fn get_session_branch(&self, session_id: uuid::Uuid) -> Option<BranchId> {
        self.session_positions
            .get(&SessionId(session_id.to_string()))
            .map(|pos| pos.branch_id)
    }

    /// Get the session position
    pub fn get_session_position(&self, session_id: uuid::Uuid) -> Option<SessionPosition> {
        self.session_positions
            .get(&SessionId(session_id.to_string()))
            .map(|pos| pos.clone())
    }

    /// List every registered session position as `(session id string,
    /// position)`.
    ///
    /// A *session position* is the per-session pointer into a branch's event
    /// log — the read-model handle the mould / undo / redo / replay endpoints
    /// address. The kernel's live recording path (`TimelineRecorder`) appends
    /// events under `Author::System` via [`Self::add_operation`] and does NOT
    /// register a session position, so the live/active branch state is not
    /// enumerable through `session_positions` alone. `GET /api/timeline/sessions`
    /// composes this list with the live branch heads (see
    /// `handlers::timeline::list_timeline_sessions`) to expose the live session
    /// that backs a live-created part — the addressable handle a mould targets.
    pub fn list_session_positions(&self) -> Vec<(String, SessionPosition)> {
        self.session_positions
            .iter()
            .map(|entry| (entry.key().0.clone(), entry.value().clone()))
            .collect()
    }

    /// Get branch events map
    pub fn get_branch_events_map(
        &self,
        branch_id: &BranchId,
    ) -> Option<dashmap::mapref::one::Ref<'_, BranchId, DashMap<EventIndex, EventId>>> {
        self.branch_events.get(branch_id)
    }

    /// Get an event by ID (internal)
    pub fn get_event_internal(&self, event_id: &EventId) -> Option<TimelineEvent> {
        self.events.get(event_id).map(|e| e.clone())
    }

    /// Set operation state
    pub fn set_operation_state(&self, event_id: EventId, state: OperationState) {
        self.active_operations.insert(event_id, state);
    }

    /// Find the branch-local `EventIndex` of a given event.
    ///
    /// Linear scan over the branch's `(EventIndex → EventId)` map, which is
    /// cheap for the typical 10²–10³ events per branch. Returns `None` if
    /// the branch doesn't exist or the event isn't in this branch.
    pub fn find_event_index(&self, branch_id: &BranchId, event_id: EventId) -> Option<EventIndex> {
        let branch_events = self.branch_events.get(branch_id)?;
        // The `Iter` returned by DashMap holds a borrow into `branch_events`,
        // so its lifetime is tied to the local. Bind the result to a local
        // before the block ends to keep NLL happy under edition-2024 drop
        // ordering — otherwise the temporary outlives the binding it
        // borrows from. (Compiler hint: E0597.)
        let index = branch_events
            .iter()
            .find(|entry| *entry.value() == event_id)
            .map(|entry| *entry.key());
        index
    }

    /// Drop every event at or after `cut_index` from the given branch.
    ///
    /// `cut_index` is a *global sequence number* — the smallest key in
    /// `branch_events[branch_id]` that we want to drop. Passing the
    /// target event's own key deletes it and everything that came after
    /// it ("delete from here forward"); passing the next key keeps the
    /// target and drops only what came after ("rewind to this point").
    /// Use [`Self::find_event_index`] to obtain the key from an
    /// `EventId`.
    ///
    /// Effects (all atomic w.r.t. each other from the perspective of
    /// readers, modulo DashMap shard granularity — there's no truly
    /// transactional cross-map mutation):
    ///
    /// 1. Remove dropped entries from `branch_events[branch_id]`.
    /// 2. Remove dropped events from the global `events` table.
    /// 3. Scrub dropped event IDs out of `entity_events` (so per-entity
    ///    history queries don't surface dangling refs).
    /// 4. **Cascade**: every active downstream branch whose
    ///    `fork_point.branch_id == branch_id` and
    ///    `fork_point.event_index >= cut_index` is now rooted at an
    ///    event that no longer exists. Mark those branches as
    ///    `Abandoned { reason: "parent truncated" }`. Without this, undo
    ///    on those children would walk into deleted events. Their
    ///    inherited copies of the dropped events are also removed so
    ///    `validate()` stays clean.
    /// 5. Clamp any session pointer on `branch_id` whose count exceeds
    ///    the new branch length down to the new length. Sessions on
    ///    cascaded children are clamped the same way. Sessions on
    ///    untouched branches are not modified.
    ///
    /// A `protected` branch (currently only `BranchId::main`) is
    /// refused unless `force = true`. This is the runtime enforcement
    /// of the previously-advisory `Branch.protected` flag — callers
    /// that genuinely intend to rewrite main's ledger (admin tooling,
    /// targeted tests of the cascade machinery) opt in explicitly.
    /// Returns the number of events removed from the *targeted* branch
    /// (cascaded removals from children are not counted).
    pub fn truncate_branch(
        &self,
        branch_id: BranchId,
        cut_index: EventIndex,
        force: bool,
    ) -> TimelineResult<usize> {
        // Protected-branch gate — fires *before* any read of
        // `branch_events`, so a rejected call doesn't touch state.
        if let Some(branch) = self.branches.get(&branch_id) {
            if branch.protected && !force {
                return Err(TimelineError::InvalidOperation(format!(
                    "branch {} is protected; truncate requires force=true",
                    branch_id
                )));
            }
        }

        // What to remove — the ONE plan the pre-flight simulation reads too.
        let plan = self.truncate_plan(branch_id, cut_index)?;
        self.apply_truncate_plan(&plan, cut_index);
        Ok(plan.removed.len())
    }

    /// Apply a [`TruncatePlan`] computed for a cut at `cut_index` — the
    /// mutation half of [`Self::truncate_branch`], shared with the redo-tail
    /// discard of an append ([`Self::discard_redo_tail`]).
    fn apply_truncate_plan(&self, plan: &TruncatePlan, cut_index: EventIndex) {
        let branch_id = plan.branch;
        let to_remove = &plan.removed;
        let cascaded_children = &plan.cascaded;

        if let Some(branch_events) = self.branch_events.get(&branch_id) {
            for (idx, _) in to_remove {
                branch_events.remove(idx);
            }
        }

        // Scrub inherited copies of dropped events from each cascaded
        // child's branch_events. (Their own post-fork events stay; only
        // the inherited prefix is invalid.) We mutate before flipping
        // state so a concurrent reader who manages to dodge the state
        // flip still doesn't see deleted events on the child.
        for child in cascaded_children {
            if let Some(child_events) = self.branch_events.get(child) {
                for (idx, _) in to_remove {
                    child_events.remove(idx);
                }
            }
        }

        // Purge from the GLOBAL event table only events that NO branch index
        // still references (the plan's purge set). Inherited events are
        // SHARED across branches — `create_branch` copies the parent's
        // `branch_events` entries, so the same EventId appears in the
        // parent's and every descendant's index — hence a truncate on one
        // branch must not delete an event a sibling or ancestor still points
        // at (the surviving references would dangle and `validate()` would
        // catch "branch … references missing event id …").
        let purged = &plan.purged;
        for event_id in purged {
            self.events.remove(event_id);
        }

        if !purged.is_empty() {
            for mut entry in self.entity_events.iter_mut() {
                entry.value_mut().retain(|eid| !purged.contains(eid));
            }
        }

        // Mark cascaded children abandoned. We do this last so concurrent
        // readers either see (active, intact prefix) or (abandoned,
        // truncated prefix) — never (active, truncated prefix).
        for child in cascaded_children {
            if let Some(mut entry) = self.branches.get_mut(child) {
                entry.state = BranchState::Abandoned {
                    reason: format!(
                        "parent branch {} was truncated at sequence {}",
                        branch_id, cut_index
                    ),
                };
            }
        }

        // Clamp every session pointer that may have been invalidated.
        // For the truncated branch, we clamp by the *new branch length*
        // (count semantics), not by `cut_index` (which is a key, not a
        // count). For cascaded children, clamp the same way.
        let new_len_for = |bid: &BranchId| -> u64 {
            self.branch_events
                .get(bid)
                .map(|m| m.len() as u64)
                .unwrap_or(0)
        };
        let truncated_len = new_len_for(&branch_id);
        let mut child_lens: std::collections::HashMap<BranchId, u64> =
            std::collections::HashMap::new();
        for c in cascaded_children {
            child_lens.insert(*c, new_len_for(c));
        }
        for mut entry in self.session_positions.iter_mut() {
            let pos = entry.value_mut();
            if pos.branch_id == branch_id && pos.event_index > truncated_len {
                pos.event_index = truncated_len;
                pos.last_updated = Utc::now();
            } else if let Some(&clen) = child_lens.get(&pos.branch_id) {
                if pos.event_index > clen {
                    pos.event_index = clen;
                    pos.last_updated = Utc::now();
                }
            }
        }

        // The applied heads follow the same clamp; a head that now reaches
        // its branch's end is no redo tail any more.
        let mut heads = vec![(branch_id, truncated_len)];
        heads.extend(child_lens.iter().map(|(b, len)| (*b, *len)));
        for (branch, len) in heads {
            self.applied_heads
                .remove_if(&branch, |_, head| *head >= len);
        }
    }

    /// List all branches in the timeline
    pub fn list_branches(&self) -> Vec<BranchId> {
        self.branches.iter().map(|entry| *entry.key()).collect()
    }

    /// Get branch details
    pub fn get_branch(&self, branch_id: &BranchId) -> Option<Branch> {
        self.branches.get(branch_id).map(|b| b.clone())
    }

    /// Get all branches with details
    pub fn get_all_branches(&self) -> Vec<Branch> {
        self.branches
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    /// Mark a branch as abandoned. The branch and its events stay in the
    /// timeline (so a `get_branch_events` call still returns them, e.g.
    /// for forensics) but the state transitions to
    /// `BranchState::Abandoned { reason }` so listing endpoints can
    /// filter it out and merge endpoints can refuse to operate on it.
    ///
    /// A `protected` branch (currently only `BranchId::main`) is
    /// refused unless `force = true`. This replaces the previous
    /// hardcoded `is_main()` check with a load-bearing read of the
    /// `Branch.protected` field, so any future protected branch (e.g.
    /// a release-tagged baseline) is covered without further edits.
    pub fn abandon_branch(
        &self,
        branch_id: BranchId,
        reason: String,
        force: bool,
    ) -> TimelineResult<()> {
        let mut branch = self
            .branches
            .get_mut(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;
        if branch.protected && !force {
            return Err(TimelineError::InvalidOperation(format!(
                "branch {} is protected; abandon requires force=true",
                branch_id
            )));
        }
        match branch.state {
            BranchState::Active => {
                branch.state = BranchState::Abandoned { reason };
                Ok(())
            }
            BranchState::Merged { .. }
            | BranchState::Abandoned { .. }
            | BranchState::Completed { .. } => Err(TimelineError::InvalidOperation(format!(
                "branch {} is not active (state={:?}); cannot abandon",
                branch_id, branch.state
            ))),
        }
    }

    /// Whether this branch is in `BranchState::Active` (the only state
    /// in which it accepts new events / undo / redo).
    pub fn is_branch_active(&self, branch_id: &BranchId) -> bool {
        self.branches
            .get(branch_id)
            .map(|b| matches!(b.state, BranchState::Active))
            .unwrap_or(false)
    }

    /// Run an invariant check across the entire timeline.
    ///
    /// Returns `Ok(())` only if every cross-map relationship the engine
    /// depends on holds. On failure returns the *first* invariant
    /// violation as a `TimelineError::Internal` with a descriptive
    /// message (sufficient for tests; production diagnostics can call
    /// this on a hot path and log).
    ///
    /// Invariants checked:
    ///
    /// 1. Every branch in `self.branches` has a matching entry in
    ///    `self.branch_events` and vice versa (the two maps must agree
    ///    on which branches exist).
    /// 2. Every `(idx → event_id)` in any `branch_events` resolves to an
    ///    event present in `self.events`.
    /// 3. Each event's `metadata.branch_id` matches the branch it lives
    ///    under (no orphaned events; a single event ID never lives in
    ///    two branches' maps under different identities).
    ///    *Exception*: when a branch forks from a parent, the child's
    ///    inherited prefix copies the parent's events with their
    ///    original `metadata.branch_id` (the parent's). That's fine —
    ///    we accept it iff the host branch is descended from the
    ///    metadata-branch.
    /// 4. Every non-main branch's `parent` exists.
    /// 5. Every non-main branch's `fork_point.branch_id` matches its
    ///    `parent` (they describe the same parent and must agree).
    /// 6. Sequence numbers within `events` are unique (they come from
    ///    a SeqCst counter, but the check is cheap and catches data
    ///    that's been mutated outside `add_operation`).
    /// 7. Each session position's `branch_id` exists and `event_index`
    ///    does not exceed that branch's length.
    ///
    /// This is O(events + branches × depth) and is intended to be run
    /// on a cold path (tests, periodic audit, post-snapshot-load).
    pub fn validate(&self) -> TimelineResult<()> {
        // 1. branches ↔ branch_events agreement.
        for entry in self.branches.iter() {
            if !self.branch_events.contains_key(entry.key()) {
                return Err(TimelineError::Internal(format!(
                    "branch {} is in `branches` but not in `branch_events`",
                    entry.key()
                )));
            }
        }
        for entry in self.branch_events.iter() {
            if !self.branches.contains_key(entry.key()) {
                return Err(TimelineError::Internal(format!(
                    "branch {} is in `branch_events` but not in `branches`",
                    entry.key()
                )));
            }
        }

        // Reverse-merge edges: target `W` → branches `Z` that were Merged into W.
        let mut merged_in: std::collections::HashMap<BranchId, Vec<BranchId>> =
            std::collections::HashMap::new();
        for entry in self.branches.iter() {
            if let BranchState::Merged { into, .. } = entry.value().state {
                merged_in.entry(into).or_default().push(entry.value().id);
            }
        }

        // 2 + 3. Every entry in any branch_events resolves to an event, its
        // stored key equals the event's sequence number, and the event's origin
        // branch is REACHABLE from the host. Reachability is git's commit
        // reachability: walk both the fork-PARENT chain (a branch incorporates
        // its ancestors' events) AND MERGE edges (a branch merged into something
        // already incorporated brings its entire reachable history). A
        // fast-forward records a merge edge, so a chain of fast-forwards A→B→C
        // transitively makes C incorporate A — exactly as a commit reachable
        // through merge parents in git is reachable from the merged-into ref.
        for branch_entry in self.branch_events.iter() {
            let host = *branch_entry.key();

            // Incorporated set: the reachability closure from `host` over
            // parent + reverse-merge edges.
            let mut incorporated: std::collections::HashSet<BranchId> =
                std::collections::HashSet::new();
            let mut stack = vec![host];
            let mut guard = 0usize;
            while let Some(b) = stack.pop() {
                guard += 1;
                if guard > 8192 {
                    break; // pathological-cycle backstop
                }
                if !incorporated.insert(b) {
                    continue;
                }
                if let Some(p) = self.branches.get(&b).and_then(|x| x.parent) {
                    stack.push(p);
                }
                if let Some(zs) = merged_in.get(&b) {
                    stack.extend(zs.iter().copied());
                }
            }

            for ev_entry in branch_entry.value().iter() {
                let key = *ev_entry.key();
                let event_id = *ev_entry.value();
                let event = self.events.get(&event_id).ok_or_else(|| {
                    TimelineError::Internal(format!(
                        "branch {} references missing event id {} at key {}",
                        host, event_id, key
                    ))
                })?;
                if event.sequence_number != key {
                    return Err(TimelineError::Internal(format!(
                        "branch {} stores event {} under key {} but event.sequence_number={}",
                        host, event_id, key, event.sequence_number
                    )));
                }
                let origin = event.metadata.branch_id;
                if !incorporated.contains(&origin) {
                    return Err(TimelineError::Internal(format!(
                        "branch {} hosts event {} whose branch_id={} is neither an ancestor nor merged into one",
                        host, event_id, origin
                    )));
                }
            }
        }

        // 4 + 5. Non-main branches must have an existing parent that
        // matches their fork_point.
        for entry in self.branches.iter() {
            let b = entry.value();
            if b.id.is_main() {
                continue;
            }
            let parent = b.parent.ok_or_else(|| {
                TimelineError::Internal(format!("non-main branch {} has no parent", b.id))
            })?;
            if !self.branches.contains_key(&parent) {
                return Err(TimelineError::Internal(format!(
                    "branch {} parent {} does not exist",
                    b.id, parent
                )));
            }
            if b.fork_point.branch_id != parent {
                return Err(TimelineError::Internal(format!(
                    "branch {} fork_point.branch_id={} does not match parent={}",
                    b.id, b.fork_point.branch_id, parent
                )));
            }
        }

        // 6. Sequence numbers unique across events.
        let mut seen: std::collections::HashSet<EventIndex> =
            std::collections::HashSet::with_capacity(self.events.len());
        for entry in self.events.iter() {
            let s = entry.value().sequence_number;
            if !seen.insert(s) {
                return Err(TimelineError::Internal(format!(
                    "duplicate sequence_number {} (event id {})",
                    s,
                    entry.value().id
                )));
            }
        }

        // 7. Session positions point to valid (branch, count) pairs.
        for entry in self.session_positions.iter() {
            let pos = entry.value();
            let len = self
                .branch_events
                .get(&pos.branch_id)
                .map(|m| m.len() as u64)
                .ok_or_else(|| {
                    TimelineError::Internal(format!(
                        "session {:?} points at non-existent branch {}",
                        entry.key(),
                        pos.branch_id
                    ))
                })?;
            if pos.event_index > len {
                return Err(TimelineError::Internal(format!(
                    "session {:?} event_index {} exceeds branch {} length {}",
                    entry.key(),
                    pos.event_index,
                    pos.branch_id,
                    len
                )));
            }
        }

        Ok(())
    }

    /// Reconstruct complete entity state at a specific event point
    /// This performs incremental replay of events to build accurate state
    pub async fn reconstruct_entities_at_event(
        &self,
        target_event_id: EventId,
    ) -> TimelineResult<std::collections::HashMap<EntityId, crate::execution::EntityState>> {
        use crate::execution::{EntityState, EntityStateStore};

        // Find the branch and sequence number of the target event
        let target_event = self
            .events
            .get(&target_event_id)
            .ok_or(TimelineError::EventNotFound(target_event_id))?;

        let branch_id = target_event.metadata.branch_id;
        let target_sequence = target_event.sequence_number;

        // Get all events in this branch up to and including the target
        let branch_events = self
            .branch_events
            .get(&branch_id)
            .ok_or(TimelineError::BranchNotFound(branch_id))?;

        // Create a temporary entity store for reconstruction
        let entity_store = Arc::new(EntityStateStore::new());

        // Replay events in order up to the target sequence
        for sequence in 0..=target_sequence {
            if let Some(event_id) = branch_events.get(&sequence) {
                let event = self
                    .events
                    .get(&event_id)
                    .ok_or(TimelineError::EventNotFound(*event_id))?;

                // Apply event outputs to entity store
                // Process created entities
                for created in &event.outputs.created {
                    // Create minimal entity state for tracking
                    let entity_state = EntityState {
                        id: created.id,
                        entity_type: created.entity_type,
                        geometry_data: Vec::new(), // Would be populated from operation results
                        properties: serde_json::json!({
                            "name": created.name.clone().unwrap_or_default(),
                            "created_by_event": *event_id,  // Dereference DashMap reference
                            "sequence": sequence,
                            "parent_solid": null,  // Track parent relationship in properties
                            "dependencies": [],    // Track dependencies in properties
                        }),
                        is_deleted: false, // New entity is not deleted
                    };
                    entity_store.add_entity(entity_state)?;
                }

                // Process modified entities - mark them as updated
                for modified_id in &event.outputs.modified {
                    // In a full implementation, we'd update the entity state here
                    // For now, just track that it was modified
                    if let Ok(mut entity) = entity_store.get_entity(*modified_id) {
                        entity.properties["last_modified_by_event"] = serde_json::json!(*event_id); // Dereference
                        entity.properties["last_modified_sequence"] = serde_json::json!(sequence);
                        entity_store.update_entity(entity)?;
                    }
                }

                // Process deleted entities.
                //
                // This store only ever holds entities some earlier event listed
                // as CREATED, and a real operation routinely deletes
                // sub-topology it never announced as an output — an
                // `extrude_face` consumes `face:7` and records it deleted
                // without any prior event having created `face:7` as a
                // top-level output. Deleting something this projection never
                // materialised is therefore normal and means "already absent",
                // not "the log is inconsistent": propagating
                // `EntityNotFound` here would fail the whole reconstruction
                // (and, through `SnapshotManager::create_snapshot_at`, silently
                // degrade every snapshot to empty). Any other error still
                // propagates.
                for deleted_id in &event.outputs.deleted {
                    match entity_store.remove_entity(*deleted_id) {
                        Ok(()) | Err(TimelineError::EntityNotFound(_)) => {}
                        Err(err) => return Err(err),
                    }
                }
            }
        }

        // Extract all entities from the store
        let mut result = std::collections::HashMap::new();

        // Get all entity types and collect entities
        for entity_type in [
            EntityType::Solid,
            EntityType::Face,
            EntityType::Edge,
            EntityType::Vertex,
            EntityType::Sketch,
        ] {
            for entity_id in entity_store.get_entities_by_type(entity_type) {
                if let Ok(entity) = entity_store.get_entity(entity_id) {
                    result.insert(entity_id, entity);
                }
            }
        }

        Ok(result)
    }
}

/// One side's last-write-wins view of a subject, used by
/// [`classify_subject_conflict`]. A subject can be reachable through
/// more than one event on the same side (e.g. required by an early
/// event, then touched by a later one); this struct keeps only the
/// most recent event per role, which is what actually matters for
/// deciding whether the two sides' *current* results collide.
#[derive(Debug, Clone, Default)]
struct SubjectRole {
    /// Most recent event on this side that deleted the subject.
    deleted_by: Option<TimelineEvent>,
    /// Most recent event on this side that created/mutated the subject.
    touched_by: Option<TimelineEvent>,
    /// Most recent event on this side that merely required the subject.
    required_by: Option<TimelineEvent>,
}

/// Build a per-subject, last-write-wins index of one side's post-fork
/// events. `events` must already be in ascending sequence order (as
/// `source_only` / `target_only` are, since they're sliced from a
/// sorted `(EventIndex, EventId)` sequence) so "last" means
/// "chronologically most recent on this branch".
/// The single conflict-classification lane: index each side's post-fork
/// events by subject role and run every subject touched by both sides
/// through [`classify_subject_conflict`]. Used verbatim by BOTH
/// `Timeline::merge_branches` and `Timeline::preview_merge`, so a
/// preview reports exactly the conflicts the merge would.
///
/// Conflicts are returned in a deterministic order (sorted by subject
/// display form) — `index_subjects_by_role` returns a `HashMap`, and an
/// agent diffing two previews must never see phantom churn from map
/// iteration order.
fn classify_divergence_conflicts(
    source_only: &[TimelineEvent],
    target_only: &[TimelineEvent],
) -> Vec<MergeConflict> {
    let source_index = index_subjects_by_role(source_only);
    let target_index = index_subjects_by_role(target_only);

    let mut conflicts: Vec<MergeConflict> = Vec::new();
    for (subject, s_role) in &source_index {
        if let Some(t_role) = target_index.get(subject) {
            if let Some((conflict_type, source_event, target_event)) =
                classify_subject_conflict(s_role, t_role)
            {
                conflicts.push(MergeConflict {
                    subject: subject.clone(),
                    conflict_type,
                    source_event: Some(source_event),
                    target_event: Some(target_event),
                    resolution: None,
                });
            }
        }
    }
    conflicts.sort_by_key(|c| c.subject.to_string());
    conflicts
}

fn index_subjects_by_role(events: &[TimelineEvent]) -> HashMap<ConflictSubject, SubjectRole> {
    let mut index: HashMap<ConflictSubject, SubjectRole> = HashMap::new();
    for event in events {
        let subjects: AffectedSubjects = get_affected_subjects(&event.operation);
        for s in subjects.deleted {
            index.entry(s).or_default().deleted_by = Some(event.clone());
        }
        for s in subjects.touched {
            index.entry(s).or_default().touched_by = Some(event.clone());
        }
        for s in subjects.required {
            index.entry(s).or_default().required_by = Some(event.clone());
        }
    }
    index
}

/// Classify how a subject touched by *both* sides actually collides,
/// per the taxonomy in
/// `Roshera-vault/Research/2026-07-29-timeline-beyond-git.md` §3.1.
/// Returns `None` when the two sides' touches don't actually conflict
/// (identical operation, both merely reading, both deleting the same
/// thing). `TopologicalConflict` is deliberately never returned here —
/// it requires replaying the merge and certifying the result, which is
/// out of scope for this slice (see the doc comment on
/// [`crate::branch::ConflictType::TopologicalConflict`]).
fn classify_subject_conflict(
    source: &SubjectRole,
    target: &SubjectRole,
) -> Option<(ConflictType, TimelineEvent, TimelineEvent)> {
    // Neither side actually writes (creates/mutates/deletes) the
    // subject — both merely require it to exist. Two reads never
    // conflict.
    if source.deleted_by.is_none()
        && source.touched_by.is_none()
        && target.deleted_by.is_none()
        && target.touched_by.is_none()
    {
        return None;
    }

    // Both sides deleted it and neither also touched it afterward —
    // same outcome either way, idempotent.
    if source.deleted_by.is_some()
        && target.deleted_by.is_some()
        && source.touched_by.is_none()
        && target.touched_by.is_none()
    {
        return None;
    }

    // Delete-vs-modify, in either direction. Checked before
    // touched-vs-touched so a side that both touched and later deleted
    // the subject (final state: deleted) is judged by its final state.
    if let Some(sd) = &source.deleted_by {
        if let Some(tt) = &target.touched_by {
            return Some((ConflictType::DeleteModify, sd.clone(), tt.clone()));
        }
        if let Some(tr) = &target.required_by {
            // Target's op depends on a subject source deleted, without
            // itself modifying that subject — a dependency conflict,
            // not a same-subject edit collision.
            return Some((ConflictType::DependencyConflict, sd.clone(), tr.clone()));
        }
    }
    if let Some(td) = &target.deleted_by {
        if let Some(st) = &source.touched_by {
            return Some((ConflictType::DeleteModify, st.clone(), td.clone()));
        }
        if let Some(sr) = &source.required_by {
            return Some((ConflictType::DependencyConflict, sr.clone(), td.clone()));
        }
    }

    // Both sides touched (created/mutated) it.
    if let (Some(st), Some(tt)) = (&source.touched_by, &target.touched_by) {
        if operations_identical(&st.operation, &tt.operation) {
            return None; // idempotent — same operation replayed on both sides
        }
        return Some((ConflictType::ConcurrentModification, st.clone(), tt.clone()));
    }

    // One side touches, the other only requires (no delete anywhere):
    // the reader coexists with the writer. Not flagged — the taxonomy
    // table does not list this as a conflict, and fabricating one here
    // would be a false positive the spec explicitly warns against.
    None
}

/// Timeline statistics
#[derive(Debug, Clone)]
pub struct TimelineStats {
    /// Total number of events
    pub total_events: usize,
    /// Total number of branches
    pub total_branches: usize,
    /// Total number of checkpoints
    pub total_checkpoints: usize,
    /// Number of active operations
    pub active_operations: usize,
    /// Number of active sessions
    pub active_sessions: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_timeline_creation() {
        let timeline = Timeline::new(TimelineConfig::default());

        // Should have main branch
        assert!(timeline.branches.contains_key(&BranchId::main()));

        // Should have no events initially
        assert_eq!(timeline.get_stats().total_events, 0);
    }

    #[tokio::test]
    async fn test_add_operation() {
        let timeline = Timeline::new(TimelineConfig::default());

        let op = Operation::CreatePrimitive {
            primitive_type: crate::PrimitiveType::Box,
            parameters: serde_json::json!({"width": 10, "height": 10, "depth": 10}),
        };

        let event_id = timeline
            .add_operation(op, Author::System, BranchId::main())
            .await
            .unwrap();

        assert!(timeline.events.contains_key(&event_id));
        assert_eq!(timeline.get_stats().total_events, 1);
    }

    #[tokio::test]
    async fn test_create_branch() {
        let timeline = Timeline::new(TimelineConfig::default());

        let branch_id = timeline
            .create_branch(
                "test-branch".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "Testing branch creation".to_string(),
                },
            )
            .await
            .unwrap();

        assert!(timeline.branches.contains_key(&branch_id));
        assert_eq!(timeline.get_stats().total_branches, 2); // main + new
    }

    /// A checkpoint must capture the branch it was created against —
    /// its `event_range` indexes into THAT branch's sequence numbers,
    /// and a consumer overlaying intent onto history needs to know
    /// whose numbers they are. Fails without `Checkpoint::branch_id`
    /// (the field did not exist; every checkpoint could only be read
    /// as a `main` annotation).
    #[tokio::test]
    async fn checkpoint_captures_the_branch_active_at_creation() {
        let timeline = Timeline::new(TimelineConfig::default());
        let branch_id = timeline
            .create_branch(
                "counterbore exploration".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "checkpoint branch attribution".to_string(),
                },
            )
            .await
            .unwrap();

        let cp_id = timeline
            .create_checkpoint(
                "counterbore 4x M8, 14 deep".to_string(),
                String::new(),
                branch_id,
                Author::System,
                Vec::new(),
                false,
            )
            .await
            .unwrap();

        let cp = timeline.get_checkpoint(&cp_id).expect("just created");
        assert_eq!(
            cp.branch_id, branch_id,
            "checkpoint must record the branch whose event range it captured"
        );
    }

    /// Durability restore: a rehydrated checkpoint is byte-identical to
    /// the persisted one (id, range, branch, author, timestamp) and is
    /// indexed on its branch's metadata exactly once, however many
    /// times the restore runs. Fails without `rehydrate_checkpoint`
    /// (checkpoints had NO restore path — they vanished on restart).
    #[tokio::test]
    async fn rehydrate_checkpoint_restores_verbatim_and_is_idempotent() {
        let source = Timeline::new(TimelineConfig::default());
        let cp_id = source
            .create_checkpoint(
                "base plate 120x80x12".to_string(),
                "datum face established".to_string(),
                BranchId::main(),
                Author::System,
                vec!["intent".to_string()],
                false,
            )
            .await
            .unwrap();
        let persisted = source.get_checkpoint(&cp_id).expect("just created");

        // A fresh timeline — the post-restart world.
        let restored = Timeline::new(TimelineConfig::default());
        restored.rehydrate_checkpoint(persisted.clone());
        restored.rehydrate_checkpoint(persisted.clone()); // restore is re-runnable

        let back = restored.get_checkpoint(&cp_id).expect("survived restart");
        assert_eq!(back.name, persisted.name);
        assert_eq!(back.description, persisted.description);
        assert_eq!(back.event_range, persisted.event_range);
        assert_eq!(back.branch_id, persisted.branch_id);
        assert_eq!(back.timestamp, persisted.timestamp);
        assert_eq!(back.tags, persisted.tags);
        assert_eq!(
            back.skip_verification, persisted.skip_verification,
            "the gate-6 escape record must survive restart exactly as every other field does"
        );

        let on_branch = restored.get_branch_checkpoints(&BranchId::main());
        assert_eq!(
            on_branch.iter().filter(|id| **id == cp_id).count(),
            1,
            "double restore must not double-index the branch metadata"
        );
    }

    /// A checkpoint serialized before `branch_id` existed must still
    /// deserialize — defaulting to `main`, the branch every pre-field
    /// checkpoint was in fact created against.
    #[test]
    fn pre_branch_field_checkpoint_json_deserializes_to_main() {
        let legacy = serde_json::json!({
            "id": CheckpointId::new(),
            "name": "legacy row",
            "description": "",
            "event_range": [0, 4],
            "author": "System",
            "timestamp": Utc::now(),
            "tags": [],
        });
        let cp: Checkpoint = serde_json::from_value(legacy).unwrap();
        assert_eq!(cp.branch_id, BranchId::main());
        // Same discipline for `skip_verification` (2026-08-15, item 4): a row
        // persisted before the field existed must deserialize, defaulting to
        // `false` — the honest reading, since the gate-6 escape did not exist
        // to have been taken when this row was written.
        assert_eq!(cp.skip_verification, false);
    }

    // ---------------------------------------------------------------
    // Hardening invariant tests (task #65).
    //
    // Every test in this block proves an invariant that the bullet-proof
    // contract relies on. They are grouped by the contract they cover:
    // validate(), add_operation atomicity, session-position validation,
    // undo/redo across sparse keys, truncate cascading, and merge.
    // ---------------------------------------------------------------

    fn dummy_create_op() -> Operation {
        Operation::CreatePrimitive {
            primitive_type: crate::PrimitiveType::Box,
            parameters: serde_json::json!({}),
        }
    }

    /// #64 Slice 2 — the sequence-reservation write-half: a reserved sequence
    /// number is exactly the one the appended event lands at, so a live
    /// persistent-id lineage seeded from `evt:{reserved}` matches the event's
    /// own `sequence_number` (and hence a later replay's re-derivation).
    #[tokio::test]
    async fn reserved_sequence_is_the_events_sequence() {
        let timeline = Timeline::new(TimelineConfig::default());

        // Burn one ordinary append so the counter is non-zero.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        // Reserve synchronously, then append at the reserved sequence.
        let reserved = timeline.reserve_sequence_number();
        let event_id = timeline
            .add_operation_reserved(
                dummy_create_op(),
                Author::System,
                BranchId::main(),
                reserved,
            )
            .await
            .expect("reserved append succeeds");

        let event = timeline.get_event(event_id).expect("event exists");
        assert_eq!(
            event.sequence_number, reserved,
            "the event lands at exactly the reserved sequence — evt:{{reserved}} == the replay key"
        );
        timeline
            .validate()
            .expect("reserved append keeps the timeline consistent");
    }

    /// `validate()` returns Ok on a freshly constructed timeline.
    #[tokio::test]
    async fn validate_ok_on_empty_timeline() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline.validate().expect("fresh timeline must validate");
    }

    /// `validate()` returns Ok after a sequence of legitimate appends and
    /// branch creation — i.e., ordinary use never produces an invariant
    /// violation.
    #[tokio::test]
    async fn validate_ok_on_populated_timeline() {
        let timeline = Timeline::new(TimelineConfig::default());
        for _ in 0..3 {
            timeline
                .add_operation(dummy_create_op(), Author::System, BranchId::main())
                .await
                .unwrap();
        }
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "child".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();
        timeline
            .validate()
            .expect("populated timeline must validate");
    }

    /// `add_operation` refuses to write to a merged branch — the
    /// branch's state guarantee (immutable suffix) is not silently
    /// violated by another append.
    #[tokio::test]
    async fn add_operation_rejects_merged_branch() {
        let timeline = Timeline::new(TimelineConfig::default());

        // Build a side branch and fast-forward-merge it into main so it
        // ends up Merged.
        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "ff".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .unwrap();
        timeline
            .merge_branches(side, BranchId::main(), MergeStrategy::FastForward)
            .await
            .unwrap();

        let err = timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .expect_err("must reject append to merged branch");
        match err {
            TimelineError::InvalidOperation(_) => {}
            other => panic!("expected InvalidOperation, got {:?}", other),
        }
        timeline
            .validate()
            .expect("rejected append must not corrupt state");
    }

    /// Same contract for abandoned branches.
    #[tokio::test]
    async fn add_operation_rejects_abandoned_branch() {
        let timeline = Timeline::new(TimelineConfig::default());
        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "abandon".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .abandon_branch(side, "user discarded".to_string(), false)
            .unwrap();

        let err = timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .expect_err("must reject append to abandoned branch");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));
        timeline
            .validate()
            .expect("rejected append must not corrupt state");
    }

    /// `update_session_position` must reject counts that exceed the
    /// branch's actual length. A poisoned pointer would otherwise
    /// surface as `Internal` on the next undo, defeating loud-failure.
    #[tokio::test]
    async fn update_session_position_rejects_out_of_range() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        let session = SessionId::new(uuid::Uuid::new_v4().to_string());
        timeline
            .update_session_position(session.clone(), BranchId::main(), 1)
            .expect("count==len ok");
        let err = timeline
            .update_session_position(session, BranchId::main(), 5)
            .expect_err("count>len must error");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));
    }

    /// `record_operation` must fail with `SessionNotFound` when the
    /// session has no recorded position. Previously this fell through
    /// to main and silently ate untracked operations.
    #[tokio::test]
    async fn record_operation_requires_session_position() {
        let timeline = Timeline::new(TimelineConfig::default());
        let unknown = uuid::Uuid::new_v4();
        let err = timeline
            .record_operation(unknown, dummy_create_op(), Author::System)
            .await
            .expect_err("unknown session must error");
        assert!(matches!(err, TimelineError::SessionNotFound));
    }

    /// One click is one undo: every step one action recorded (a box is its
    /// create and its placement, one request) is undone and redone
    /// together. A step with no action (recorded before actions were
    /// stamped) still moves one at a time. Before (2026-12-11) undo moved one
    /// STEP, so a box took two Ctrl+Z and visibly jumped back to its
    /// unplaced position in between, while the history strip showed it as
    /// one card.
    ///
    /// Mutation: step one event regardless of action -> RED.
    #[tokio::test]
    async fn undo_and_redo_step_over_one_whole_action() {
        let timeline = Timeline::new(TimelineConfig::default());
        let op = |action: Option<&str>| {
            let mut parameters = serde_json::json!({ "params": {} });
            if let Some(a) = action {
                parameters["facets"] = serde_json::json!({ "roshera.action": { "id": a } });
            }
            Operation::Generic {
                command_type: "create_box_3d".to_string(),
                parameters,
            }
        };
        let a = "6f1c7f8e-0000-4000-8000-00000000000a";
        let b = "6f1c7f8e-0000-4000-8000-00000000000b";
        let mut ids = Vec::new();
        for action in [Some(a), Some(b), Some(b), None] {
            ids.push(
                timeline
                    .add_operation(op(action), Author::System, BranchId::main())
                    .await
                    .unwrap(),
            );
        }
        let session_uuid = uuid::Uuid::new_v4();
        timeline
            .update_session_position(
                SessionId::new(session_uuid.to_string()),
                BranchId::main(),
                4,
            )
            .unwrap();
        let at = |t: &Timeline| t.get_session_position(session_uuid).unwrap().event_index;

        timeline.undo(session_uuid).await.unwrap();
        assert_eq!(at(&timeline), 3, "an untagged step undoes alone");
        let undone = timeline.undo(session_uuid).await.unwrap();
        assert_eq!(at(&timeline), 1, "both steps of action b undo together");
        assert_eq!(undone, ids[1], "undo names the action's first step");
        let redone = timeline.redo(session_uuid).await.unwrap();
        assert_eq!(at(&timeline), 3, "and redo together");
        assert_eq!(redone, ids[1], "redo names the same first step");
        timeline.redo(session_uuid).await.unwrap();
        assert_eq!(at(&timeline), 4);
    }

    /// `undo` then `redo` returns the session pointer to its original
    /// position and yields the same event id as the most-recently
    /// applied event.
    #[tokio::test]
    async fn undo_redo_round_trip() {
        let timeline = Timeline::new(TimelineConfig::default());
        let _e0 = timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let e1 = timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        let session_uuid = uuid::Uuid::new_v4();
        let session = SessionId::new(session_uuid.to_string());
        timeline
            .update_session_position(session, BranchId::main(), 2)
            .unwrap();

        let undone = timeline.undo(session_uuid).await.unwrap();
        assert_eq!(
            undone, e1,
            "undo returns the most-recently applied event id"
        );
        assert_eq!(
            timeline
                .get_session_position(session_uuid)
                .unwrap()
                .event_index,
            1
        );

        let redone = timeline.redo(session_uuid).await.unwrap();
        assert_eq!(redone, e1, "redo returns the just-re-applied event id");
        assert_eq!(
            timeline
                .get_session_position(session_uuid)
                .unwrap()
                .event_index,
            2
        );
    }

    /// Task 104: an append onto a branch whose applied head stops short of
    /// its history discards the redo tail for good — even on protected
    /// `main` — hands the discard back for the durable store, and leaves no
    /// head behind. A child forked inside the tail is cascaded like a
    /// truncate's.
    #[tokio::test]
    async fn an_append_past_an_applied_head_discards_the_redo_tail() {
        let timeline = Timeline::new(TimelineConfig::default());
        let main = BranchId::main();
        let e0 = timeline
            .append_recorded(dummy_create_op(), Author::System, main, None, None)
            .unwrap()
            .0;
        let e1 = timeline
            .append_recorded(dummy_create_op(), Author::System, main, None, None)
            .unwrap()
            .0;
        let child = timeline
            .create_branch(
                "inside-the-tail".to_string(),
                main,
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "forked after e1".to_string(),
                },
            )
            .await
            .unwrap();
        timeline.set_applied_head(main, 1).unwrap();
        assert_eq!(timeline.applied_head(&main), Some(1));
        assert_eq!(timeline.applied_count(&main).unwrap(), 1);

        let (e2, discarded) = timeline
            .append_recorded(dummy_create_op(), Author::System, main, None, None)
            .unwrap();
        let discard = discarded.expect("the append must discard the redo tail");
        let e1_seq = 1;
        assert_eq!(discard.branch.id, main);
        assert_eq!(discard.removed_sequences, vec![e1_seq]);
        assert_eq!(
            discard.purged_sequences,
            vec![e1_seq],
            "the cascaded child loses e1 too, so nothing references it any more"
        );
        assert!(timeline.get_event(e1).is_none(), "e1 left the event table");
        assert_eq!(
            discard.cascaded.iter().map(|b| b.id).collect::<Vec<_>>(),
            vec![child]
        );
        assert!(matches!(
            discard.cascaded[0].state,
            BranchState::Abandoned { .. }
        ));
        let history: Vec<EventId> = timeline
            .get_branch_events(&main, None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(history, vec![e0, e2], "e1 is gone from main for good");
        assert!(!history.contains(&e1));
        assert_eq!(timeline.applied_head(&main), None, "no redo tail is left");

        // With no head, an append discards nothing.
        let (_, none) = timeline
            .append_recorded(dummy_create_op(), Author::System, main, None, None)
            .unwrap();
        assert!(none.is_none());
        timeline.validate().unwrap();
    }

    /// Task 104: a head at the end of the history is no redo tail; a head past
    /// it is refused; `applied_head_sequence` names the last applied event.
    #[tokio::test]
    async fn applied_head_bounds_and_its_sequence() {
        let timeline = Timeline::new(TimelineConfig::default());
        let main = BranchId::main();
        for _ in 0..3 {
            timeline
                .add_operation(dummy_create_op(), Author::System, main)
                .await
                .unwrap();
        }
        assert!(timeline.set_applied_head(main, 4).is_err());
        assert_eq!(timeline.applied_head(&main), None);
        timeline.set_applied_head(main, 0).unwrap();
        assert_eq!(timeline.applied_head(&main), Some(0));
        assert_eq!(timeline.applied_head_sequence(&main, 0).unwrap(), None);
        assert_eq!(timeline.applied_head_sequence(&main, 2).unwrap(), Some(1));
        timeline.set_applied_head(main, 3).unwrap();
        assert_eq!(
            timeline.applied_head(&main),
            None,
            "a head at the end clears the tail"
        );
        // A truncate clamps a head the same way it clamps a session.
        timeline.set_applied_head(main, 2).unwrap();
        timeline.truncate_branch(main, 1, true).unwrap();
        assert_eq!(timeline.applied_head(&main), None);
    }

    /// Undo on a forked child branch must work even when the child's
    /// `branch_events` keys are sparse — the gap-safe sorted-key walk
    /// must not be confused by missing global sequence numbers.
    #[tokio::test]
    async fn undo_works_with_sparse_branch_keys() {
        let timeline = Timeline::new(TimelineConfig::default());

        // Two events on main → keys {0, 1}.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        // Fork from main at head; child inherits {0, 1}.
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "sparse".to_string(),
                },
            )
            .await
            .unwrap();

        // Sibling traffic on main (key 2). Child does NOT see this key.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        // Append on child → key 3, so child's keys become {0, 1, 3} (gap at 2).
        let child_last = timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();

        let session_uuid = uuid::Uuid::new_v4();
        let session = SessionId::new(session_uuid.to_string());
        timeline.update_session_position(session, child, 3).unwrap();

        // The 3rd applied event in branch order is the child's own
        // append (sorted_keys[2] == 3). A naive `branch_events.get(idx-1)`
        // implementation would lookup key 2, which doesn't exist → bug.
        let undone = timeline.undo(session_uuid).await.unwrap();
        assert_eq!(
            undone, child_last,
            "undo must walk sorted keys, not assume contiguous keys"
        );
        timeline.validate().expect("undo must not corrupt state");
    }

    /// `truncate_branch` must mark every active downstream branch
    /// whose fork point is at or after the cut as Abandoned, and clamp
    /// any session pointer on the truncated branch.
    #[tokio::test]
    async fn truncate_branch_cascades_abandonment() {
        let timeline = Timeline::new(TimelineConfig::default());

        // Three events on main → keys {0, 1, 2}.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        // child forked from main at head (fork_point.event_index = 2).
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "child".to_string(),
                },
            )
            .await
            .unwrap();
        // The child's anchor (fork at key 2) ought to be invalidated when
        // we cut main at key 2.
        assert!(timeline.is_branch_active(&child));

        let session_uuid = uuid::Uuid::new_v4();
        let session = SessionId::new(session_uuid.to_string());
        timeline
            .update_session_position(session, BranchId::main(), 3)
            .unwrap();

        // force=true: this test exercises the cascade machinery on main,
        // which is the protected branch.
        let removed = timeline.truncate_branch(BranchId::main(), 2, true).unwrap();
        assert_eq!(removed, 1, "exactly one event removed from main (key 2)");

        // Cascade: child's fork_point.event_index (2) >= cut_index (2),
        // so child must now be Abandoned.
        assert!(
            !timeline.is_branch_active(&child),
            "child fork at the cut must be cascaded to Abandoned"
        );

        // Session pointer clamped from 3 → 2 (new branch length).
        let pos = timeline.get_session_position(session_uuid).unwrap();
        assert_eq!(pos.event_index, 2, "session pointer clamped");

        timeline
            .validate()
            .expect("truncate must not corrupt state");
    }

    /// `merge_branches` performs a fast-forward when the target's
    /// sorted keys are a prefix of the source's. The source-only suffix
    /// is copied into the target; source becomes `Merged`.
    #[tokio::test]
    async fn merge_branches_fast_forward() {
        let timeline = Timeline::new(TimelineConfig::default());

        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "ff".to_string(),
                },
            )
            .await
            .unwrap();
        // Two events on side; main is empty so target is a strict prefix.
        timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .unwrap();

        let res = timeline
            .merge_branches(side, BranchId::main(), MergeStrategy::FastForward)
            .await
            .unwrap();
        assert!(res.success);
        assert_eq!(res.statistics.events_merged, 2);

        // Main now has both events.
        let main_events = timeline
            .get_branch_events(&BranchId::main(), None, None)
            .unwrap();
        assert_eq!(main_events.len(), 2);

        // Side is now Merged → further appends rejected.
        let err = timeline
            .add_operation(dummy_create_op(), Author::System, side)
            .await
            .expect_err("source branch must be Merged after FF");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));

        timeline
            .validate()
            .expect("FF merge must not corrupt state");
    }

    /// `merge_branches` rejects divergent histories with a
    /// `BranchConflict` rather than silently dropping one side.
    #[tokio::test]
    async fn merge_branches_rejects_divergent() {
        let timeline = Timeline::new(TimelineConfig::default());

        // One event on main, then fork — child inherits {0}.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "div".to_string(),
                },
            )
            .await
            .unwrap();
        // Each branch advances independently → divergent.
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();

        let err = timeline
            .merge_branches(child, BranchId::main(), MergeStrategy::FastForward)
            .await
            .expect_err("divergent merge must error");
        assert!(matches!(err, TimelineError::BranchConflict(_)));
        // Both branches still active — failed merge must not flip state.
        assert!(timeline.is_branch_active(&child));
        timeline
            .validate()
            .expect("rejected merge must not corrupt state");
    }

    /// Self-merge is meaningless and must error.
    #[tokio::test]
    async fn merge_branches_rejects_self_merge() {
        let timeline = Timeline::new(TimelineConfig::default());
        let err = timeline
            .merge_branches(
                BranchId::main(),
                BranchId::main(),
                MergeStrategy::FastForward,
            )
            .await
            .expect_err("self-merge must error");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));
    }

    // ---------------------------------------------------------------
    // Real three-way merge (spec: 2026-07-29-timeline-beyond-git.md
    // §3.1, §5 step 3). Every case below uses a non-FastForward
    // strategy so it exercises the new taxonomy path, not the
    // git-faithful FF-only refusal pinned by `merge_branches_rejects_divergent`.
    // ---------------------------------------------------------------

    /// A `Generic` operation carrying `inputs`/`outputs`, matching the
    /// shape `recorder_bridge::to_timeline_operation` produces for real
    /// kernel operations.
    fn generic_op(kind: &str, inputs: &[&str], outputs: &[&str]) -> Operation {
        Operation::Generic {
            command_type: kind.to_string(),
            parameters: serde_json::json!({
                "params": {},
                "inputs": inputs,
                "outputs": outputs,
            }),
        }
    }

    fn three_way() -> MergeStrategy {
        MergeStrategy::ThreeWay {
            conflict_strategy: crate::branch::ConflictStrategy::Manual,
        }
    }

    /// Two branches that touch different kernel refs after diverging
    /// must merge cleanly — disjoint subject sets are independently
    /// mergeable, never a false conflict (spec §3.1 table, row 2).
    #[tokio::test]
    async fn three_way_merge_disjoint_kernel_refs_merges_cleanly() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "disjoint".to_string(),
                },
            )
            .await
            .unwrap();

        timeline
            .add_operation(
                generic_op("extrude_face", &[], &["face:3"]),
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                generic_op("extrude_face", &[], &["face:2"]),
                Author::System,
                child,
            )
            .await
            .unwrap();

        let result = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("disjoint-subject merge must not error");

        assert!(
            result.success,
            "disjoint kernel refs must not be reported as conflicting: {:?}",
            result.conflicts
        );
        assert!(result.conflicts.is_empty());
        assert_eq!(result.statistics.events_merged, 1);
        timeline
            .validate()
            .expect("clean three-way merge must not corrupt state");

        // child is now folded into main.
        assert!(!timeline.is_branch_active(&child));
    }

    /// Two branches that touch the SAME kernel ref with different
    /// operations must conflict as `ConcurrentModification`, with both
    /// the source and target event attached — an agent cannot resolve
    /// a conflict it cannot see (spec §3.1 table, row 4).
    #[tokio::test]
    async fn three_way_merge_same_kernel_ref_conflicts_with_both_events_attached() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "same-ref".to_string(),
                },
            )
            .await
            .unwrap();

        timeline
            .add_operation(
                generic_op("fillet_edge", &["edge:7"], &["solid:9"]),
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                generic_op("chamfer_edge", &["edge:7"], &["solid:9"]),
                Author::System,
                child,
            )
            .await
            .unwrap();

        let result = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("a conflicted merge is reported, not erred");

        assert!(!result.success);
        assert_eq!(result.conflicts.len(), 1);
        let conflict = &result.conflicts[0];
        assert_eq!(
            conflict.subject,
            crate::branch::ConflictSubject::KernelRef("solid:9".to_string())
        );
        assert_eq!(conflict.conflict_type, ConflictType::ConcurrentModification);
        assert!(
            conflict.source_event.is_some() && conflict.target_event.is_some(),
            "both witnesses must be attached — an agent cannot resolve a conflict it cannot see"
        );
        assert_eq!(result.statistics.conflicts_count, 1);
        // A reported (not erred) conflict must not flip source's state.
        assert!(timeline.is_branch_active(&child));
        timeline
            .validate()
            .expect("a reported conflict must not corrupt state");
    }

    /// `preview_merge` on a conflicting divergence reports the SAME
    /// typed witnesses `merge_branches` would — and mutates NOTHING:
    /// both branches stay `Active`, both event sets keep their exact
    /// lengths. This is the read-only half of the `timeline_conflicts`
    /// agent verb; if a future change routes the preview through the
    /// mutating merge path, the state assertions here go red.
    #[tokio::test]
    async fn preview_merge_reports_typed_conflicts_without_mutating() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "preview".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                generic_op("fillet_edge", &["edge:7"], &["solid:9"]),
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                generic_op("chamfer_edge", &["edge:7"], &["solid:9"]),
                Author::System,
                child,
            )
            .await
            .unwrap();

        let preview = timeline
            .preview_merge(child, BranchId::main())
            .expect("preview of a divergent pair must succeed");

        assert_eq!(
            preview.relationship,
            crate::branch::BranchRelationship::Divergent {
                common_prefix: 1,
                source_only: 1,
                target_only: 1,
            },
            "preview must report the typed divergence shape"
        );
        assert_eq!(preview.conflicts.len(), 1);
        let conflict = &preview.conflicts[0];
        assert_eq!(
            conflict.subject,
            crate::branch::ConflictSubject::KernelRef("solid:9".to_string())
        );
        assert_eq!(conflict.conflict_type, ConflictType::ConcurrentModification);
        // Witness ORIENTATION is load-bearing: `source_event` must be
        // the source branch's op (child's chamfer), `target_event` the
        // target branch's (main's fillet). A swap would send an agent
        // to resolve the wrong side.
        let witness_kind = |ev: &Option<TimelineEvent>| -> String {
            match &ev.as_ref().expect("witness must be attached").operation {
                Operation::Generic { command_type, .. } => command_type.clone(),
                other => panic!("witness must be the recorded Generic op, got {other:?}"),
            }
        };
        assert_eq!(
            witness_kind(&conflict.source_event),
            "chamfer_edge",
            "source witness must come from the source (child) branch"
        );
        assert_eq!(
            witness_kind(&conflict.target_event),
            "fillet_edge",
            "target witness must come from the target (main) branch"
        );

        // READ-ONLY: no state flip, no event copied anywhere.
        assert!(timeline.is_branch_active(&child), "source must stay Active");
        assert!(
            timeline.is_branch_active(&BranchId::main()),
            "target must stay Active"
        );
        assert_eq!(
            timeline
                .get_branch_events(&BranchId::main(), None, None)
                .unwrap()
                .len(),
            2,
            "preview must not append anything to the target"
        );
        assert_eq!(
            timeline
                .get_branch_events(&child, None, None)
                .unwrap()
                .len(),
            2,
            "preview must not touch the source's events"
        );

        // The real merge afterwards reports the identical conflict —
        // preview and merge run the same classification lane.
        let merged = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("conflicted merge is reported, not erred");
        assert!(!merged.success);
        assert_eq!(merged.conflicts.len(), 1);
        assert_eq!(merged.conflicts[0].subject, preview.conflicts[0].subject);
        assert_eq!(
            merged.conflicts[0].conflict_type,
            preview.conflicts[0].conflict_type
        );
        timeline
            .validate()
            .expect("preview + reported conflict must not corrupt state");
    }

    /// Multiple conflicting subjects come back in a DETERMINISTIC order
    /// (sorted by subject display form). `index_subjects_by_role` is a
    /// `HashMap`; without the explicit sort, an agent diffing two
    /// previews of the same divergence would see phantom churn.
    #[tokio::test]
    async fn preview_merge_conflict_order_is_deterministic() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "ordering".to_string(),
                },
            )
            .await
            .unwrap();

        // Both sides touch the same THREE subjects with different ops.
        for (branch, kind) in [(BranchId::main(), "op_main"), (child, "op_child")] {
            for subject in ["solid:2", "solid:10", "face:1"] {
                timeline
                    .add_operation(
                        generic_op(&format!("{kind}_{subject}"), &[], &[subject]),
                        Author::System,
                        branch,
                    )
                    .await
                    .unwrap();
            }
        }

        let a = timeline.preview_merge(child, BranchId::main()).unwrap();
        let b = timeline.preview_merge(child, BranchId::main()).unwrap();
        let subjects = |p: &crate::branch::MergePreview| -> Vec<String> {
            p.conflicts.iter().map(|c| c.subject.to_string()).collect()
        };
        assert_eq!(a.conflicts.len(), 3, "all three collisions must surface");
        assert_eq!(
            subjects(&a),
            vec!["face:1", "solid:10", "solid:2"],
            "conflicts must be sorted by subject display form"
        );
        assert_eq!(
            subjects(&a),
            subjects(&b),
            "two previews of the same divergence must agree exactly"
        );
    }

    /// `preview_merge` reports `FastForward`/`UpToDate` relationships
    /// typed — and, unlike the real merge's up-to-date path (which
    /// marks the source `Merged`), flips no state at all.
    #[tokio::test]
    async fn preview_merge_reports_fast_forward_and_up_to_date_without_state_flip() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "ff-preview".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();

        // child is ahead of main by 1 → merging child INTO main is a
        // fast-forward of exactly that 1 event.
        let ff = timeline.preview_merge(child, BranchId::main()).unwrap();
        assert_eq!(
            ff.relationship,
            crate::branch::BranchRelationship::FastForward { events_ahead: 1 }
        );
        assert!(ff.conflicts.is_empty());

        // main is a prefix of child → merging main INTO child is a no-op.
        let utd = timeline.preview_merge(BranchId::main(), child).unwrap();
        assert_eq!(
            utd.relationship,
            crate::branch::BranchRelationship::UpToDate
        );
        assert!(utd.conflicts.is_empty());

        // The merge's own up-to-date path marks source Merged; the
        // preview must NOT have — both branches still active, both
        // sequences untouched.
        assert!(timeline.is_branch_active(&child));
        assert!(timeline.is_branch_active(&BranchId::main()));
        assert_eq!(
            timeline
                .get_branch_events(&BranchId::main(), None, None)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            timeline
                .get_branch_events(&child, None, None)
                .unwrap()
                .len(),
            2
        );
    }

    /// A LIMITED history page must be the earliest events at/after
    /// `start`, in ascending order — not an arbitrary hash-ordered
    /// subset. 150 events with `limit=100` make a hash-order coincidence
    /// astronomically unlikely, so the pre-fix take-then-sort
    /// implementation fails this deterministically in practice.
    #[tokio::test]
    async fn get_branch_events_limited_page_is_the_earliest_contiguous_run() {
        let timeline = Timeline::new(TimelineConfig::default());
        for _ in 0..150 {
            timeline
                .add_operation(dummy_create_op(), Author::System, BranchId::main())
                .await
                .unwrap();
        }

        let first_page = timeline
            .get_branch_events(&BranchId::main(), Some(0), Some(100))
            .unwrap();
        let seqs: Vec<u64> = first_page.iter().map(|e| e.sequence_number).collect();
        assert_eq!(
            seqs,
            (0u64..100).collect::<Vec<_>>(),
            "limit=100 must return sequences 0..=99 in order, not an arbitrary subset"
        );

        let mid_page = timeline
            .get_branch_events(&BranchId::main(), Some(120), Some(10))
            .unwrap();
        let mid_seqs: Vec<u64> = mid_page.iter().map(|e| e.sequence_number).collect();
        assert_eq!(
            mid_seqs,
            (120u64..130).collect::<Vec<_>>(),
            "start=120 limit=10 must return sequences 120..=129 in order"
        );

        // Paging past the end is an honest empty page, not an error.
        let past_end = timeline
            .get_branch_events(&BranchId::main(), Some(150), Some(10))
            .unwrap();
        assert!(
            past_end.is_empty(),
            "start beyond the head must return an empty page"
        );
    }

    /// One branch deletes an entity, the other modifies it — this is
    /// `DeleteModify`, distinct from `ConcurrentModification` (spec
    /// §3.1 table, row 3). Uses typed `Operation::Delete`/`Modify`
    /// since only the typed `Delete` variant unambiguously signals
    /// deletion (see `AffectedSubjects` doc comment on why `Generic`
    /// never populates the `deleted` bucket).
    #[tokio::test]
    async fn three_way_merge_delete_vs_modify_yields_delete_modify() {
        let timeline = Timeline::new(TimelineConfig::default());
        let entity = EntityId::new();

        // Seed the entity into the common prefix so both sides start
        // from a shared reference to it.
        timeline
            .add_operation(
                Operation::Modify {
                    entity,
                    modifications: vec![],
                },
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "delete-vs-modify".to_string(),
                },
            )
            .await
            .unwrap();

        timeline
            .add_operation(
                Operation::Delete {
                    entities: vec![entity],
                },
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                Operation::Modify {
                    entity,
                    modifications: vec![crate::types::Modification::SetName("x".to_string())],
                },
                Author::System,
                child,
            )
            .await
            .unwrap();

        let result = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("a conflicted merge is reported, not erred");

        assert!(!result.success);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(
            result.conflicts[0].conflict_type,
            ConflictType::DeleteModify
        );
        assert_eq!(
            result.conflicts[0].subject,
            crate::branch::ConflictSubject::Entity(entity)
        );
    }

    /// The identical operation replayed on both sides (idempotent) must
    /// not be reported as a conflict, even though both sides touch the
    /// same subject (spec §3.1 table, row 1).
    #[tokio::test]
    async fn three_way_merge_identical_operation_both_sides_is_not_a_conflict() {
        let timeline = Timeline::new(TimelineConfig::default());

        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "idempotent".to_string(),
                },
            )
            .await
            .unwrap();

        let op = generic_op("extrude_face", &["face:1"], &["solid:5"]);
        timeline
            .add_operation(op.clone(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(op, Author::System, child)
            .await
            .unwrap();

        let result = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("identical-operation merge must not error");

        assert!(
            result.success,
            "identical operation on both sides is idempotent, not a conflict: {:?}",
            result.conflicts
        );
        assert!(result.conflicts.is_empty());
        timeline
            .validate()
            .expect("clean three-way merge must not corrupt state");
    }

    /// One branch deletes a sketch, the other extrudes it — the extrude
    /// depends on (requires) the sketch without itself touching it, so
    /// this is `DependencyConflict`, distinct from `DeleteModify` (spec
    /// §3.1 table, row 5).
    #[tokio::test]
    async fn three_way_merge_edit_depending_on_deleted_subject_yields_dependency_conflict() {
        let timeline = Timeline::new(TimelineConfig::default());
        let sketch = EntityId::new();

        // Seed the sketch into the common prefix.
        timeline
            .add_operation(
                Operation::Modify {
                    entity: sketch,
                    modifications: vec![],
                },
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "dependency-conflict".to_string(),
                },
            )
            .await
            .unwrap();

        timeline
            .add_operation(
                Operation::Delete {
                    entities: vec![sketch],
                },
                Author::System,
                BranchId::main(),
            )
            .await
            .unwrap();
        timeline
            .add_operation(
                Operation::Extrude {
                    sketch_id: sketch,
                    distance: 5.0,
                    direction: None,
                },
                Author::System,
                child,
            )
            .await
            .unwrap();

        let result = timeline
            .merge_branches(child, BranchId::main(), three_way())
            .await
            .expect("a conflicted merge is reported, not erred");

        assert!(!result.success);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(
            result.conflicts[0].conflict_type,
            ConflictType::DependencyConflict,
            "an edit depending on a deleted subject must be DependencyConflict, not DeleteModify \
             (the extrude never touches the sketch, it only requires it)"
        );
        assert_eq!(
            result.conflicts[0].subject,
            crate::branch::ConflictSubject::Entity(sketch)
        );
    }

    /// `Squash` / `Rebase` / `CherryPick` have no divergent-merge
    /// implementation in this slice. Dispatching a divergent merge
    /// under one of them must refuse loudly by name, never silently
    /// fall through to plain three-way semantics the caller didn't ask
    /// for (CLAUDE.md: "honest refusal over silent wrong answers").
    #[tokio::test]
    async fn divergent_merge_with_unimplemented_strategy_refuses_by_name() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "unimplemented-strategy".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();

        for strategy in [
            MergeStrategy::Squash {
                message: "squash it".to_string(),
            },
            MergeStrategy::Rebase,
            MergeStrategy::CherryPick { events: vec![] },
        ] {
            let err = timeline
                .merge_branches(child, BranchId::main(), strategy)
                .await
                .expect_err("unimplemented divergent-merge strategy must refuse, not fall through");
            assert!(
                matches!(err, TimelineError::NotImplemented(_)),
                "expected NotImplemented, got {:?}",
                err
            );
        }
        assert!(timeline.is_branch_active(&child));
    }

    /// AUDIT-M3, enforced live: `ThreeWay { conflict_strategy: AI }` on a
    /// divergent merge must refuse by name (naming the requested model),
    /// never silently downgrade to `PreferSource` and report
    /// `auto_resolved` without having consulted anything.
    #[tokio::test]
    async fn divergent_merge_with_ai_conflict_strategy_refuses_by_name() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let child = timeline
            .create_branch(
                "child".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "ai-strategy".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, child)
            .await
            .unwrap();

        let err = timeline
            .merge_branches(
                child,
                BranchId::main(),
                MergeStrategy::ThreeWay {
                    conflict_strategy: crate::branch::ConflictStrategy::AI {
                        model: "claude-opus-4-6".to_string(),
                        criteria: vec![],
                    },
                },
            )
            .await
            .expect_err("AI conflict strategy must refuse, not silently downgrade");
        match err {
            TimelineError::NotImplemented(msg) => {
                assert!(
                    msg.contains("claude-opus-4-6"),
                    "must name the requested model: {msg}"
                );
            }
            other => panic!("expected NotImplemented, got {:?}", other),
        }
    }

    /// `is_branch_active` is the source of truth for "may receive
    /// events" and tracks state transitions correctly.
    #[tokio::test]
    async fn is_branch_active_tracks_state() {
        let timeline = Timeline::new(TimelineConfig::default());
        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "x".to_string(),
                },
            )
            .await
            .unwrap();
        assert!(timeline.is_branch_active(&side));
        timeline
            .abandon_branch(side, "drop".to_string(), false)
            .unwrap();
        assert!(!timeline.is_branch_active(&side));
        // Unknown branch — also not active.
        assert!(!timeline.is_branch_active(&BranchId::new()));
    }

    fn box_op() -> Operation {
        Operation::CreatePrimitive {
            primitive_type: crate::PrimitiveType::Box,
            parameters: serde_json::json!({"width": 10, "height": 10, "depth": 10}),
        }
    }

    /// `revert_merge` undoes exactly the entries a merge inserted and
    /// re-opens the source — and refuses, touching nothing, when the source
    /// is not merged into that target (a revert of a merge that did not
    /// happen would re-open a branch some other transition closed).
    #[tokio::test]
    async fn revert_merge_undoes_only_a_real_merge() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .add_operation(box_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "t".to_string(),
                },
            )
            .await
            .unwrap();
        timeline
            .add_operation(box_op(), Author::System, side)
            .await
            .unwrap();

        let refused = timeline
            .revert_merge(side, BranchId::main(), &[1])
            .expect_err("an Active source was never merged; the revert must refuse");
        assert!(matches!(refused, TimelineError::InvalidOperation(_)));
        assert!(timeline.is_branch_active(&side));

        let before = timeline
            .branch_event_keys_sorted(&BranchId::main())
            .unwrap();
        timeline
            .merge_branches(side, BranchId::main(), MergeStrategy::FastForward)
            .await
            .unwrap();
        let after = timeline
            .branch_event_keys_sorted(&BranchId::main())
            .unwrap();
        let inserted: Vec<EventIndex> = after
            .iter()
            .filter(|k| !before.contains(k))
            .copied()
            .collect();
        assert_eq!(
            inserted,
            vec![1],
            "the fast-forward inserted the side event"
        );

        timeline
            .revert_merge(side, BranchId::main(), &inserted)
            .unwrap();
        assert_eq!(
            timeline
                .branch_event_keys_sorted(&BranchId::main())
                .unwrap(),
            before,
            "the revert removes exactly the inserted entries"
        );
        assert!(
            timeline.is_branch_active(&side),
            "the source is Active again"
        );
        timeline
            .validate()
            .expect("a reverted merge leaves a valid timeline");
    }

    /// `rehydrate_branch_entries` validates every entry before inserting
    /// any: an entry naming an event under the wrong sequence is refused and
    /// the index is left exactly as it was.
    #[tokio::test]
    async fn rehydrate_branch_entries_refuses_a_mismatched_entry_without_inserting() {
        let timeline = Timeline::new(TimelineConfig::default());
        let first = timeline
            .add_operation(box_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        let side = timeline
            .create_branch(
                "side".to_string(),
                BranchId::main(),
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: "t".to_string(),
                },
            )
            .await
            .unwrap();
        timeline.branch_events.insert(side, DashMap::new());

        let err = timeline
            .rehydrate_branch_entries(side, &[(0, first), (7, first)])
            .expect_err("sequence 7 does not hold that event");
        assert!(matches!(err, TimelineError::Internal(_)));
        assert!(
            timeline.branch_event_keys_sorted(&side).unwrap().is_empty(),
            "a refused restore inserts nothing, not even the valid entry"
        );

        timeline
            .rehydrate_branch_entries(side, &[(0, first)])
            .unwrap();
        assert_eq!(timeline.branch_event_keys_sorted(&side).unwrap(), vec![0]);
    }

    /// A protected branch (`main`) must refuse `abandon_branch` when
    /// `force = false`, and the rejection must not flip its state.
    #[tokio::test]
    async fn abandon_branch_rejects_protected_without_force() {
        let timeline = Timeline::new(TimelineConfig::default());
        let err = timeline
            .abandon_branch(BranchId::main(), "should be refused".to_string(), false)
            .expect_err("protected branch must reject abandon without force");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));
        assert!(
            timeline.is_branch_active(&BranchId::main()),
            "rejected abandon must not flip state"
        );
        timeline
            .validate()
            .expect("rejected abandon must not corrupt state");
    }

    /// A protected branch (`main`) accepts `abandon_branch` when the
    /// caller opts in with `force = true`.
    #[tokio::test]
    async fn abandon_branch_accepts_protected_with_force() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .abandon_branch(BranchId::main(), "admin override".to_string(), true)
            .expect("force=true must override protection");
        assert!(!timeline.is_branch_active(&BranchId::main()));
        timeline
            .validate()
            .expect("forced abandon must leave timeline valid");
    }

    /// A protected branch (`main`) must refuse `truncate_branch` when
    /// `force = false`, and no events may be removed.
    #[tokio::test]
    async fn truncate_branch_rejects_protected_without_force() {
        let timeline = Timeline::new(TimelineConfig::default());
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();
        timeline
            .add_operation(dummy_create_op(), Author::System, BranchId::main())
            .await
            .unwrap();

        let err = timeline
            .truncate_branch(BranchId::main(), 0, false)
            .expect_err("protected branch must reject truncate without force");
        assert!(matches!(err, TimelineError::InvalidOperation(_)));

        // Event count unchanged.
        let events = timeline
            .get_branch_events(&BranchId::main(), None, None)
            .expect("main branch events");
        assert_eq!(
            events.len(),
            2,
            "rejected truncate must leave event prefix intact"
        );
        timeline
            .validate()
            .expect("rejected truncate must not corrupt state");
    }

    // ---------------------------------------------------------------
    // Task 100 round 3 — the pre-flight simulation of a truncate
    // (`replay_boundary_after_truncate`) must say exactly what running the
    // truncate and then `replay_boundary` over the clamped pointer says.
    // ---------------------------------------------------------------

    /// The branches and sequence numbers of [`truncate_equivalence_fixture`].
    struct TruncateFixture {
        timeline: Timeline,
        side: BranchId,
        forked_before: BranchId,
        forked_after: BranchId,
        side_box_seq: u64,
        main_pull_seq: u64,
    }

    async fn seq_of(timeline: &Timeline, id: EventId) -> u64 {
        timeline.get_event(id).unwrap().sequence_number
    }

    async fn fork(timeline: &Timeline, name: &str, parent: BranchId) -> BranchId {
        timeline
            .create_branch(
                name.to_string(),
                parent,
                None,
                Author::System,
                crate::BranchPurpose::UserExploration {
                    description: name.to_string(),
                },
            )
            .await
            .unwrap()
    }

    /// main: box (`solid:0`) → fork `forked_before` and `side` → side: box
    /// (`solid:1`, the event foreign to main) → optionally fork `holder`
    /// from side and abandon it (an inactive branch still holding a copy of
    /// the side box) → main: a raw face reference (`transform_faces`
    /// `face:3`) AFTER the side box — the interleaved region → fork
    /// `forked_after` from main → `forked_before`: its own raw face
    /// reference.
    async fn truncate_equivalence_fixture(with_holder: bool) -> TruncateFixture {
        let timeline = Timeline::new(TimelineConfig::default());
        let main = BranchId::main();
        timeline
            .add_operation(
                generic_op("create_box_3d", &[], &["solid:0"]),
                Author::System,
                main,
            )
            .await
            .unwrap();
        let forked_before = fork(&timeline, "forked-before", main).await;
        let side = fork(&timeline, "side", main).await;
        let side_box = timeline
            .add_operation(
                generic_op("create_box_3d", &[], &["solid:1"]),
                Author::System,
                side,
            )
            .await
            .unwrap();
        if with_holder {
            let holder = fork(&timeline, "holder", side).await;
            timeline
                .abandon_branch(holder, "keeps a copy".to_string(), false)
                .unwrap();
        }
        let main_pull = timeline
            .add_operation(
                generic_op("transform_faces", &["face:3"], &["solid:0"]),
                Author::System,
                main,
            )
            .await
            .unwrap();
        let forked_after = fork(&timeline, "forked-after", main).await;
        timeline
            .add_operation(
                generic_op("transform_faces", &["face:4"], &["solid:0"]),
                Author::System,
                forked_before,
            )
            .await
            .unwrap();
        let side_box_seq = seq_of(&timeline, side_box).await;
        let main_pull_seq = seq_of(&timeline, main_pull).await;
        TruncateFixture {
            timeline,
            side,
            forked_before,
            forked_after,
            side_box_seq,
            main_pull_seq,
        }
    }

    /// `(sequence, kind)` of a boundary — the reason names random branch
    /// ids, which differ between two fixtures built alike.
    fn shape(b: Option<crate::replay::ReplayBoundary>) -> Option<(u64, String)> {
        b.map(|b| (b.sequence, b.kind))
    }

    /// Simulated vs real for one case. `pick` selects the truncated branch,
    /// the cut and the replayed branch from a fixture; the replay pointer is
    /// the replayed branch's length BEFORE the truncate (so a truncate that
    /// shortens it must clamp it). Returns (simulated, real, before).
    async fn simulated_and_real(
        with_holder: bool,
        pick: fn(&TruncateFixture) -> (BranchId, u64, BranchId),
    ) -> (
        Option<(u64, String)>,
        Option<(u64, String)>,
        Option<(u64, String)>,
    ) {
        let f = truncate_equivalence_fixture(with_holder).await;
        let (truncated, cut, replayed) = pick(&f);
        let full = f.timeline.get_branch_events(&replayed, None, None).unwrap();
        let before = shape(f.timeline.replay_boundary(&replayed, &full).unwrap());
        let pointer = full.len() as u64;
        let simulated = shape(
            f.timeline
                .replay_boundary_after_truncate(truncated, cut, replayed, pointer)
                .unwrap(),
        );

        let g = truncate_equivalence_fixture(with_holder).await;
        let (truncated, cut, replayed) = pick(&g);
        let session = uuid::Uuid::new_v4();
        g.timeline
            .update_session_position(SessionId::new(session.to_string()), replayed, pointer)
            .unwrap();
        g.timeline.truncate_branch(truncated, cut, true).unwrap();
        let clamped = g
            .timeline
            .get_session_position(session)
            .unwrap()
            .event_index;
        let mut prefix = g.timeline.get_branch_events(&replayed, None, None).unwrap();
        prefix.truncate(clamped as usize);
        let real = shape(g.timeline.replay_boundary(&replayed, &prefix).unwrap());
        (simulated, real, before)
    }

    /// Cascade + clamp: truncating main at its raw face reference removes it
    /// from the Active child forked after it too (the child's pointer, 2, is
    /// clamped to its new length, 1). Before the truncate the child's
    /// replay is refused; after it, it is not.
    #[tokio::test]
    async fn truncate_simulation_matches_truncate_for_a_child_forked_after_the_cut() {
        let (simulated, real, before) = simulated_and_real(false, |f| {
            (BranchId::main(), f.main_pull_seq, f.forked_after)
        })
        .await;
        assert!(
            before.is_some(),
            "the child's replay is refused before the truncate"
        );
        assert_eq!(real, None, "the cascade scrubs the child's copy");
        assert_eq!(simulated, real);
    }

    /// No cascade for a child forked BEFORE the cut: it keeps its own raw
    /// face reference, still after the side box, so it is refused both ways.
    #[tokio::test]
    async fn truncate_simulation_matches_truncate_for_a_child_forked_before_the_cut() {
        let (simulated, real, before) = simulated_and_real(false, |f| {
            (BranchId::main(), f.main_pull_seq, f.forked_before)
        })
        .await;
        assert!(before.is_some());
        assert!(
            real.is_some(),
            "no cascade: the child's own history is kept"
        );
        assert_eq!(simulated, real);
    }

    /// Purge: truncating the side branch at its box, with nothing else
    /// holding a copy, removes the box from the timeline — main's raw face
    /// reference no longer follows a foreign event, so main replays.
    #[tokio::test]
    async fn truncate_simulation_matches_truncate_when_the_dropped_event_is_purged() {
        let (simulated, real, before) =
            simulated_and_real(false, |f| (f.side, f.side_box_seq, BranchId::main())).await;
        assert!(
            before.is_some(),
            "main is refused while the side box exists"
        );
        assert_eq!(real, None, "the purged side box is no longer foreign");
        assert_eq!(simulated, real);
    }

    /// Kept: an abandoned branch still holds a copy of the side box, so the
    /// truncate does not purge it; it stays foreign and main is still
    /// refused.
    #[tokio::test]
    async fn truncate_simulation_matches_truncate_when_another_branch_keeps_the_dropped_event() {
        let (simulated, real, before) =
            simulated_and_real(true, |f| (f.side, f.side_box_seq, BranchId::main())).await;
        assert!(before.is_some());
        assert!(real.is_some(), "a kept copy stays foreign");
        assert_eq!(simulated, real);
    }
}
