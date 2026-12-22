//! Frames: the timeline as a video.
//!
//! A frame is the replay state after one event -- the model, the recorded ->
//! live id remap, the assemblies, and the replay counts so far. Frames are
//! keyed by a hash chain over the EFFECTIVE events up to that point (each
//! event as it replays, with any `param.mould` override folded in), so:
//!
//! - stepping back or forward to a position already shot reads its frame:
//!   nothing is re-executed;
//! - an edit (a mould) changes the effective event it targets, so every key
//!   from that event on changes and only that suffix is re-shot; the frames
//!   before it are reused;
//! - two branches that share a prefix share its frames.
//!
//! A frame is only ever a shortcut to what [`rebuild_model_from_events`]
//! produces from the same slice: the replay loop below is the same loop, the
//! snapshot is a [`ModelSnapshot`] deep copy that keeps every store's id
//! counter (so the suffix allocates the same ids a full replay would), and
//! the tests compare the two digest for digest.
//!
//! Memory is bounded: past `max_frames`, the least-recently-used frames are
//! dropped. A dropped frame costs replay time when next needed, never
//! correctness.
//!
//! [`rebuild_model_from_events`]: crate::replay::rebuild_model_from_events

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use dashmap::DashMap;
use geometry_engine::drawing::types::{Drawing, ProjectedView};
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::topology_builder::BRepModel;
use sha2::{Digest, Sha256};

use crate::mould::{is_param_meta, OverrideSet};
use crate::replay::{apply_event, AssemblyStore, ReplayError, ReplayFailure, ReplayOutcome};
use crate::types::{Operation, TimelineEvent};

/// What one replayed (non-`param.*`) event did: the rebuild certificate's
/// per-feature input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepVerdict {
    /// Applied.
    Ok,
    /// Failed for a reason other than a dangling reference.
    Failed(String),
    /// A reference it names no longer resolves.
    Dangling(String),
    /// A non-geometry document event with no replay arm.
    Stale(String),
}

impl StepVerdict {
    fn of(result: &Result<(), ReplayError>) -> Self {
        match result {
            Ok(()) => StepVerdict::Ok,
            Err(ReplayError::DanglingReference { entity, .. }) => {
                StepVerdict::Dangling(entity.clone())
            }
            Err(ReplayError::NonGeometryStale { reason, .. }) => StepVerdict::Stale(reason.clone()),
            Err(other) => StepVerdict::Failed(other.to_string()),
        }
    }
}

/// The replay state after one event.
struct Frame {
    model: BRepModel,
    id_remap: HashMap<u64, u64>,
    assemblies: AssemblyStore,
    events_applied: usize,
    events_skipped: usize,
    first_failure: Option<ReplayFailure>,
    /// `(sequence, verdict)` of every non-`param.*` event up to this one.
    verdicts: Arc<Vec<(u64, StepVerdict)>>,
    last_used: AtomicU64,
}

/// What one [`FrameCache::replay`] did -- what a caller (or a test) checks
/// instead of a clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Events in the slice.
    pub events_total: usize,
    /// Events whose state came from a stored frame.
    pub events_reused: usize,
    /// Events re-executed (including folded `param.*` metadata events).
    pub events_reexecuted: usize,
}

/// Stored frames, shared across requests and branches.
pub struct FrameCache {
    frames: DashMap<[u8; 32], Arc<Frame>>,
    clock: AtomicU64,
    max_frames: usize,
    /// Sheets derived from a part (hidden-line projection, dimensions),
    /// keyed by [`FrameCache::derived_key`]: the geometry they came from and
    /// the event that derived them. Edits are re-applied to a clone; the
    /// stored sheet is never changed.
    sheets: DashMap<[u8; 32], Arc<(uuid::Uuid, Drawing)>>,
    /// Views projected for `drawing.add_view`, keyed the same way.
    views: DashMap<[u8; 32], Arc<ProjectedView>>,
    /// Bytes derived from a frame for display -- a step's serialized meshes,
    /// its picture -- keyed by [`FrameCache::presentation_key`]. Sliding back
    /// and forth through the history re-reads these instead of re-tessellating
    /// and re-encoding the part on every visit.
    presentations: DashMap<[u8; 32], Arc<Vec<u8>>>,
    /// The head frame of each open document, most recently opened last:
    /// never evicted while pinned, so reopening a document replays nothing
    /// (2026-12-12: Varun's 569-event document opened in 0.5 s with its head
    /// cached, 143 s without). One pin per document; the
    /// [`FrameCache::MAX_PINNED`] most recent documents keep theirs.
    pins: std::sync::Mutex<Vec<(String, [u8; 32])>>,
}

impl std::fmt::Debug for FrameCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameCache")
            .field("frames", &self.frames.len())
            .field("max_frames", &self.max_frames)
            .finish()
    }
}

/// Does the geometry of `events` rebuild sound? The rebuild certificate's
/// own measure (no skipped geometry event, at least one solid, the B-Rep
/// validates), on the geometry alone -- document events (drawings,
/// annotations) are left out, so no sheet is re-derived -- through `frames`.
pub fn geometry_sound(events: &[TimelineEvent], frames: &FrameCache) -> bool {
    let geometry: Vec<TimelineEvent> = events
        .iter()
        .filter(|e| match &e.operation {
            Operation::Generic { command_type, .. } => {
                is_param_meta(command_type) || !command_type.contains('.')
            }
            _ => false,
        })
        .cloned()
        .collect();
    let (model, outcome, _) = frames.replay(&geometry);
    crate::rebuild_certificate::measure_is_sound(&model, outcome.events_skipped)
}

fn copy_model(model: &BRepModel) -> BRepModel {
    let mut out = BRepModel::new();
    ModelSnapshot::take(model).restore(&mut out);
    out
}

impl FrameCache {
    /// A cache holding at most `max_frames` frames (at least one).
    pub fn new(max_frames: usize) -> Self {
        Self {
            frames: DashMap::new(),
            clock: AtomicU64::new(0),
            max_frames: max_frames.max(1),
            sheets: DashMap::new(),
            views: DashMap::new(),
            presentations: DashMap::new(),
            pins: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// How many documents keep their head frame pinned: the open tabs a
    /// person moves between. Each pinned frame is one model copy beyond the
    /// LRU budget.
    pub const MAX_PINNED: usize = 4;

    /// Pin `key` as `owner`'s head frame, replacing `owner`'s previous pin.
    /// Only a stored frame can be pinned: `false` (and the previous pin kept)
    /// when no frame has that key, so a pin always names something to reuse.
    pub fn pin(&self, owner: &str, key: [u8; 32]) -> bool {
        if !self.frames.contains_key(&key) {
            return false;
        }
        let mut pins = self
            .pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pins.retain(|(o, _)| o != owner);
        pins.push((owner.to_string(), key));
        let excess = pins.len().saturating_sub(Self::MAX_PINNED);
        pins.drain(..excess);
        true
    }

    /// How many documents have a head frame pinned.
    pub fn pinned(&self) -> usize {
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    fn pinned_keys(&self) -> Vec<[u8; 32]> {
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(_, k)| *k)
            .collect()
    }

    /// The key of the state after all of `events` (the frame key of the last
    /// one; all-zero for none). Two slices with the same key replay to the
    /// same model.
    pub fn key_of(events: &[TimelineEvent]) -> [u8; 32] {
        let overrides = OverrideSet::collect(events);
        Self::keys(events, &overrides)
            .last()
            .copied()
            .unwrap_or([0u8; 32])
    }

    /// The key of something `event` derives from the geometry `geometry_key`
    /// (plus any `extra` input that changes the result).
    pub fn derived_key(geometry_key: &[u8; 32], event: &TimelineEvent, extra: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(geometry_key);
        h.update(event.sequence_number.to_le_bytes());
        h.update(event.id.0.as_bytes());
        h.update(serde_json::to_vec(&event.operation).unwrap_or_default());
        h.update(extra);
        h.finalize().into()
    }

    /// A derived sheet stored under `key`.
    pub fn sheet(&self, key: &[u8; 32]) -> Option<Arc<(uuid::Uuid, Drawing)>> {
        self.sheets.get(key).map(|s| Arc::clone(s.value()))
    }

    /// Store a derived sheet. Bounded like the frames: a dropped sheet costs a
    /// re-derivation, never correctness.
    pub fn store_sheet(&self, key: [u8; 32], id: uuid::Uuid, sheet: Drawing) {
        if self.sheets.len() >= self.max_frames {
            if let Some(k) = self.sheets.iter().next().map(|kv| *kv.key()) {
                self.sheets.remove(&k);
            }
        }
        self.sheets.insert(key, Arc::new((id, sheet)));
    }

    /// A projected view stored under `key`.
    pub fn view(&self, key: &[u8; 32]) -> Option<Arc<ProjectedView>> {
        self.views.get(key).map(|v| Arc::clone(v.value()))
    }

    /// Store a projected view (bounded like the frames).
    pub fn store_view(&self, key: [u8; 32], view: ProjectedView) {
        if self.views.len() >= self.max_frames {
            if let Some(k) = self.views.iter().next().map(|kv| *kv.key()) {
                self.views.remove(&k);
            }
        }
        self.views.insert(key, Arc::new(view));
    }

    /// The key of a presentation of the state `geometry_key` (from
    /// [`FrameCache::key_of`]): `what` names the presentation and everything
    /// that changes it (format version, image size, ...).
    pub fn presentation_key(geometry_key: &[u8; 32], what: &str) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"presentation ");
        h.update(geometry_key);
        h.update(what.as_bytes());
        h.finalize().into()
    }

    /// Presentation bytes stored under `key`.
    pub fn presentation(&self, key: &[u8; 32]) -> Option<Arc<Vec<u8>>> {
        self.presentations.get(key).map(|b| Arc::clone(b.value()))
    }

    /// Store presentation bytes (bounded like the frames: a dropped entry
    /// costs a re-render, never correctness).
    pub fn store_presentation(&self, key: [u8; 32], bytes: Vec<u8>) -> Arc<Vec<u8>> {
        if self.presentations.len() >= self.max_frames {
            if let Some(k) = self.presentations.iter().next().map(|kv| *kv.key()) {
                self.presentations.remove(&k);
            }
        }
        let bytes = Arc::new(bytes);
        self.presentations.insert(key, Arc::clone(&bytes));
        bytes
    }

    /// Frames currently stored.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// True when no frame is stored.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Drop every frame (e.g. after a kernel upgrade changes what a replay
    /// produces).
    pub fn clear(&self) {
        self.frames.clear();
        self.sheets.clear();
        self.views.clear();
        self.presentations.clear();
    }

    /// The frame keys of `events`: key `i` identifies the state after events
    /// `0..=i`, as those events replay (overrides folded in).
    fn keys(events: &[TimelineEvent], overrides: &OverrideSet) -> Vec<[u8; 32]> {
        let mut prev = [0u8; 32];
        events
            .iter()
            .map(|e| {
                let effective = overrides.overridden_event(e);
                let deleted = overrides.is_suppressed(e.sequence_number);
                let e = effective.as_ref().unwrap_or(e);
                let mut h = Sha256::new();
                h.update(prev);
                h.update(e.sequence_number.to_le_bytes());
                h.update(e.id.0.as_bytes());
                // A deleted step replays as nothing: a different state, so a
                // different key (a cached frame of it undeleted is never reused).
                if deleted {
                    h.update(b"deleted");
                } else {
                    h.update(serde_json::to_vec(&e.operation).unwrap_or_default());
                }
                prev = h.finalize().into();
                prev
            })
            .collect()
    }

    /// Replay `events` exactly as [`crate::replay::rebuild_model_from_events`]
    /// would on a fresh model, starting from the latest stored frame of this
    /// slice and storing a frame after each event it re-executes.
    pub fn replay(&self, events: &[TimelineEvent]) -> (BRepModel, ReplayOutcome, FrameStats) {
        let (model, outcome, stats, _verdicts) = self.replay_reporting(events);
        (model, outcome, stats)
    }

    /// [`FrameCache::replay`], plus the verdict of every non-`param.*` event
    /// in `events`, in order -- reused events' verdicts come from the stored
    /// frames, so a certificate built on them needs no full replay.
    pub fn replay_reporting(
        &self,
        events: &[TimelineEvent],
    ) -> (
        BRepModel,
        ReplayOutcome,
        FrameStats,
        Vec<(u64, StepVerdict)>,
    ) {
        self.replay_reporting_in(None, events)
    }

    /// [`FrameCache::replay_reporting`] into a model whose ids are numbered
    /// in `space`: `None` for the document's own model, `Some(part)` for a
    /// pinned part's. A part counts its own ids, and a recorded cursor is
    /// restored only in the model whose numbering it counts, so a part's
    /// steps re-allocate the ids they recorded only here.
    pub fn replay_reporting_in(
        &self,
        space: Option<uuid::Uuid>,
        events: &[TimelineEvent],
    ) -> (
        BRepModel,
        ReplayOutcome,
        FrameStats,
        Vec<(u64, StepVerdict)>,
    ) {
        let overrides = OverrideSet::collect(events);
        let mut keys = Self::keys(events, &overrides);
        // The same steps numbered in another space are another model.
        if let Some(space) = space {
            for key in &mut keys {
                let mut h = Sha256::new();
                h.update(b"roshera.frame.space");
                h.update(space.as_bytes());
                h.update(*key);
                *key = h.finalize().into();
            }
        }
        let mut stats = FrameStats {
            events_total: events.len(),
            ..FrameStats::default()
        };

        // The latest position already shot.
        let start = keys
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, k)| self.frames.get(k).map(|f| (i, Arc::clone(f.value()))));

        let mut outcome = ReplayOutcome::default();
        let mut verdicts: Vec<(u64, StepVerdict)> = Vec::new();
        let (mut model, mut id_remap, mut assemblies, from) = match start {
            Some((i, frame)) => {
                verdicts = frame.verdicts.as_ref().clone();
                frame.last_used.store(
                    self.clock.fetch_add(1, Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                outcome.events_applied = frame.events_applied;
                outcome.events_skipped = frame.events_skipped;
                outcome.first_failure = frame.first_failure.clone();
                stats.events_reused = i + 1;
                (
                    copy_model(&frame.model),
                    frame.id_remap.clone(),
                    frame.assemblies.clone(),
                    i + 1,
                )
            }
            None => {
                let mut fresh = BRepModel::new();
                fresh.allocation_space = space;
                (fresh, HashMap::new(), AssemblyStore::default(), 0)
            }
        };

        let saved_recorder = model.attach_recorder(None);
        for (i, event) in events.iter().enumerate().skip(from) {
            stats.events_reexecuted += 1;
            // `param.*` overrides are folded; the part graph's target events
            // are requirements with no geometry. Neither is a step verdict.
            let is_meta = matches!(
                &event.operation,
                Operation::Generic { command_type, .. }
                    if is_param_meta(command_type)
                        || crate::part_graph_projection::is_part_graph_kind(command_type)
            );
            if is_meta {
                outcome.events_applied += 1;
            } else if overrides.is_suppressed(event.sequence_number) {
                // A deleted feature's step: skipped, the body flows past it.
                crate::replay::skip_suppressed(event, &mut id_remap);
                outcome.events_applied += 1;
            } else {
                let overridden = overrides.overridden_event(event);
                let dispatched = overridden.as_ref().unwrap_or(event);
                let result = apply_event(&mut model, &mut assemblies, dispatched, &mut id_remap);
                verdicts.push((event.sequence_number, StepVerdict::of(&result)));
                match result {
                    Ok(()) => outcome.events_applied += 1,
                    Err(err) => {
                        tracing::warn!(
                            target: "timeline.replay",
                            event_id = %event.id,
                            sequence = event.sequence_number,
                            error = %err,
                            "replay step failed; skipping"
                        );
                        outcome.events_skipped += 1;
                        if outcome.first_failure.is_none() {
                            outcome.first_failure = Some(ReplayFailure {
                                sequence_number: event.sequence_number,
                                event_id: event.id.to_string(),
                                error: err.to_string(),
                            });
                        }
                    }
                }
            }
            self.store(
                keys[i],
                Frame {
                    model: copy_model(&model),
                    id_remap: id_remap.clone(),
                    assemblies: assemblies.clone(),
                    events_applied: outcome.events_applied,
                    events_skipped: outcome.events_skipped,
                    first_failure: outcome.first_failure.clone(),
                    verdicts: Arc::new(verdicts.clone()),
                    last_used: AtomicU64::new(self.clock.fetch_add(1, Ordering::Relaxed)),
                },
            );
        }
        let _ = model.attach_recorder(saved_recorder);
        outcome.id_remap = id_remap;
        outcome.assemblies = assemblies;
        (model, outcome, stats, verdicts)
    }

    /// Keep `model` -- the replay of `events`, certified by the caller -- as
    /// the slice's last frame, so the next replay of the same steps starts
    /// from a certified copy instead of checking the solids again.
    ///
    /// A frame holds the state as the replay left it, BEFORE any soundness
    /// check; an undo/redo certifies what it rebuilt (`prepare_branch_replay`),
    /// so every redo of the same steps re-checked the same solids (2026-12-14:
    /// 24-29 ms of a 39-45 ms redo on a small part, growing with the part).
    ///
    /// Kept only when it is that frame's state, wholly certified: the same
    /// solids as the stored frame, every one with a cached certificate.
    /// Otherwise nothing changes and `false` is returned.
    pub fn keep_certified(&self, events: &[TimelineEvent], model: &BRepModel) -> bool {
        let overrides = OverrideSet::collect(events);
        let Some(&key) = Self::keys(events, &overrides).last() else {
            return false;
        };
        let Some(frame) = self.frames.get(&key).map(|f| Arc::clone(f.value())) else {
            return false;
        };
        let ids: Vec<_> = model.solids.iter().map(|(id, _)| id).collect();
        let stored: Vec<_> = frame.model.solids.iter().map(|(id, _)| id).collect();
        if ids != stored || ids.iter().any(|&id| model.cached_soundness(id).is_none()) {
            return false;
        }
        self.store(
            key,
            Frame {
                model: copy_model(model),
                id_remap: frame.id_remap.clone(),
                assemblies: frame.assemblies.clone(),
                events_applied: frame.events_applied,
                events_skipped: frame.events_skipped,
                first_failure: frame.first_failure.clone(),
                verdicts: Arc::clone(&frame.verdicts),
                last_used: AtomicU64::new(self.clock.fetch_add(1, Ordering::Relaxed)),
            },
        );
        true
    }

    fn store(&self, key: [u8; 32], frame: Frame) {
        self.frames.insert(key, Arc::new(frame));
        // Evict least-recently-used frames past the budget. A pinned frame
        // (an open document's head) is neither evicted nor counted.
        let pinned = self.pinned_keys();
        let held = |k: &[u8; 32]| pinned.contains(k);
        while self.frames.len()
            - pinned
                .iter()
                .filter(|k| self.frames.contains_key(*k))
                .count()
            > self.max_frames
        {
            let oldest = self
                .frames
                .iter()
                .filter(|kv| !held(kv.key()))
                .min_by_key(|kv| kv.value().last_used.load(Ordering::Relaxed))
                .map(|kv| *kv.key());
            match oldest {
                Some(k) => {
                    self.frames.remove(&k);
                }
                None => break,
            }
        }
    }
}
