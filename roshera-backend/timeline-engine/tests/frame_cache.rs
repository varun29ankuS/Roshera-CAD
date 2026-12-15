// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The timeline plays like a video: every event's resulting state is a stored
//! frame, so stepping back and forward reads frames instead of replaying from
//! event 0, and an edit re-shoots only from the frame before the edited event.
//!
//! Before: every scrub click and every live reconcile replayed the whole
//! history (4.4 s per step on the live mounting plate). A frame is only ever a
//! shortcut to what a full replay produces -- each test checks the frame-cache
//! result against the full replay, digest for digest.

use chrono::Utc;
use geometry_engine::primitives::topology_builder::BRepModel;
use serde_json::json;
use timeline_engine::frames::FrameCache;
use timeline_engine::incremental::ModelDigest;
use timeline_engine::mould::mould_operation;
use timeline_engine::replay::rebuild_model_from_events;
use timeline_engine::types::{Author, EventId, EventMetadata, Operation, TimelineEvent};
use uuid::Uuid;

fn generic(kind: &str, seq: u64, params: serde_json::Value) -> TimelineEvent {
    TimelineEvent {
        id: EventId(Uuid::new_v4()),
        sequence_number: seq,
        timestamp: Utc::now(),
        author: Author::System,
        operation: Operation::Generic {
            command_type: kind.to_string(),
            parameters: params,
        },
        inputs: Default::default(),
        outputs: Default::default(),
        metadata: EventMetadata::default(),
    }
}

fn box20(seq: u64, out: u64) -> TimelineEvent {
    generic(
        "create_box_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "box",
                "parameters": { "width": 20.0, "height": 20.0, "depth": 20.0 },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

fn drill(seq: u64, out: u64, radius: f64, base_x: f64) -> TimelineEvent {
    generic(
        "create_cylinder_3d",
        seq,
        json!({
            "params": { "Create3D": {
                "primitive_type": "cylinder",
                "parameters": {
                    "base_x": base_x, "base_y": 0.0, "base_z": -20.0,
                    "axis_x": 0.0, "axis_y": 0.0, "axis_z": 1.0,
                    "radius": radius, "height": 40.0
                },
                "timestamp": 0
            }},
            "inputs": [], "outputs": [format!("solid:{out}")]
        }),
    )
}

fn difference(seq: u64, a: u64, b: u64, out: u64) -> TimelineEvent {
    generic(
        "boolean_difference",
        seq,
        json!({
            "params": { "solid_a": a, "solid_b": b },
            "inputs": [format!("solid:{a}"), format!("solid:{b}")],
            "outputs": [format!("solid:{out}")]
        }),
    )
}

/// A box drilled three times: 7 events.
fn history() -> Vec<TimelineEvent> {
    vec![
        box20(0, 1),
        drill(1, 2, 2.0, -5.0),
        difference(2, 1, 2, 3),
        drill(3, 4, 2.0, 0.0),
        difference(4, 3, 4, 5),
        drill(5, 6, 2.0, 5.0),
        difference(6, 5, 6, 7),
    ]
}

fn full(events: &[TimelineEvent]) -> (ModelDigest, usize, usize) {
    let mut m = BRepModel::new();
    let o = rebuild_model_from_events(&mut m, events);
    (ModelDigest::of(&m), o.events_applied, o.events_skipped)
}

#[test]
fn every_frame_is_exactly_what_a_full_replay_produces() {
    let events = history();
    let cache = FrameCache::new(64);
    // Forward, then backward, then forward again: every position, both ways.
    let order: Vec<usize> = (1..=events.len())
        .chain((1..=events.len()).rev())
        .chain(1..=events.len())
        .collect();
    for len in order {
        let prefix = &events[..len];
        let (model, outcome, _) = cache.replay(prefix);
        let (digest, applied, skipped) = full(prefix);
        assert_eq!(
            ModelDigest::of(&model),
            digest,
            "frame at {len} differs from a full replay"
        );
        assert_eq!(
            (outcome.events_applied, outcome.events_skipped),
            (applied, skipped)
        );
    }
}

#[test]
fn stepping_back_and_forward_replays_nothing() {
    let events = history();
    let cache = FrameCache::new(64);
    let (_, _, first) = cache.replay(&events);
    assert_eq!(
        first.events_reexecuted,
        events.len(),
        "first play shoots every frame"
    );
    // Back to event 2, forward to the end: both are stored frames.
    let (_, _, back) = cache.replay(&events[..3]);
    assert_eq!(back.events_reexecuted, 0, "{back:?}");
    let (_, _, fwd) = cache.replay(&events);
    assert_eq!(fwd.events_reexecuted, 0, "{fwd:?}");
}

#[test]
fn an_edit_reshoots_only_from_the_edited_event() {
    let events = history();
    let cache = FrameCache::new(64);
    cache.replay(&events);
    // Mould the middle drill (seq 3): frames before it are reused; seq 3..6
    // and the mould itself are re-shot.
    let mut edited = events.clone();
    let mut m = generic("param.mould", 7, json!(null));
    m.operation = mould_operation(3, None, "radius", 3.0);
    edited.push(m);
    let (model, _, stats) = cache.replay(&edited);
    assert_eq!(
        stats.events_reused, 3,
        "seq 0..=2 come from frames: {stats:?}"
    );
    assert_eq!(
        stats.events_reexecuted, 5,
        "seq 3..=6 + the mould: {stats:?}"
    );
    assert_eq!(
        ModelDigest::of(&model),
        full(&edited).0,
        "the edited result is exact"
    );
}

#[test]
fn a_tiny_memory_budget_is_slower_never_wrong() {
    let events = history();
    let cache = FrameCache::new(2);
    for len in (1..=events.len()).rev().chain(1..=events.len()) {
        let (model, _, _) = cache.replay(&events[..len]);
        assert_eq!(ModelDigest::of(&model), full(&events[..len]).0, "at {len}");
    }
    assert!(cache.len() <= 2, "the budget holds: {} frames", cache.len());
}

// ── Open documents keep their head frame (2026-12-12) ───────────────────
//
// Varun: "why there is a lot of lag for tab change". Opening a document
// replays its history through this cache; with the frame at the head of that
// history still cached, the replay re-executes nothing (measured: his
// 569-event document opened in 0.5 s, against 143 s cold). But the head was
// one LRU frame among every document's, so opening another document evicted
// it. A document's head frame is now pinned while the document is open.

/// A second document's history: three boxes.
fn other_history() -> Vec<TimelineEvent> {
    vec![box20(0, 1), box20(1, 2), box20(2, 3)]
}

#[test]
fn an_open_documents_head_frame_survives_other_documents() {
    let a = history();
    let cache = FrameCache::new(3);
    cache.replay(&a);
    assert!(
        cache.pin("doc-a", FrameCache::key_of(&a)),
        "the head was just shot"
    );
    // Another document's replay fills the 3-frame budget.
    cache.replay(&other_history());
    cache.replay(&other_history()[..2]);
    let (model, _, stats) = cache.replay(&a);
    assert_eq!(
        stats.events_reused,
        a.len(),
        "reopening A reuses its pinned head: {stats:?}"
    );
    assert_eq!(stats.events_reexecuted, 0, "{stats:?}");
    assert_eq!(
        ModelDigest::of(&model),
        full(&a).0,
        "and is exactly a full replay"
    );
}

#[test]
fn a_pin_names_a_stored_frame_and_never_a_missing_one() {
    let a = history();
    let cache = FrameCache::new(64);
    cache.replay(&a[..3]);
    assert!(cache.pin("doc-a", FrameCache::key_of(&a[..3])));
    // The head moved past what any replay has shot: the pin stays where a
    // frame is, instead of naming nothing.
    assert!(!cache.pin("doc-a", FrameCache::key_of(&a)));
    assert_eq!(cache.pinned(), 1);
    let (_, _, stats) = cache.replay(&a);
    assert_eq!(stats.events_reused, 3, "{stats:?}");
}

#[test]
fn pins_are_one_per_document_and_bounded() {
    let cache = FrameCache::new(64);
    let histories: Vec<Vec<TimelineEvent>> = (0..FrameCache::MAX_PINNED + 2)
        .map(|_| other_history())
        .collect();
    for (n, h) in histories.iter().enumerate() {
        cache.replay(h);
        assert!(cache.pin(&format!("doc-{n}"), FrameCache::key_of(h)));
        // Re-pinning the same document replaces its pin.
        cache.replay(&h[..2]);
        assert!(cache.pin(&format!("doc-{n}"), FrameCache::key_of(&h[..2])));
    }
    assert_eq!(
        cache.pinned(),
        FrameCache::MAX_PINNED,
        "the most recent documents keep theirs"
    );
}

/// Redo re-certified the part every time (2026-12-14, measured on the
/// optimised server: 24-29 ms of a 39-45 ms redo on a small part, growing
/// with the part). A frame keeps the model as it was BEFORE the soundness
/// check, so every replay of the same steps started uncertified. Once a
/// caller has certified the replayed model, the frame keeps that certified
/// copy, and the next replay of the same steps reads it already certified.
#[test]
fn a_certified_replay_is_kept_so_the_same_steps_replay_already_certified() {
    let cache = FrameCache::new(64);
    let events = vec![box20(1, 1), drill(2, 2, 3.0, 5.0)];
    let (mut model, _, _) = cache.replay(&events);
    let ids: Vec<_> = model.solids.iter().map(|(id, _)| id).collect();
    assert!(!ids.is_empty());
    assert!(
        ids.iter().all(|&id| model.cached_soundness(id).is_none()),
        "a replay starts uncertified"
    );
    let _ = model.certify_solids(&ids);
    assert!(
        cache.keep_certified(&events, &model),
        "the certified copy is kept"
    );

    let (again, _, stats) = cache.replay(&events);
    assert_eq!(stats.events_reexecuted, 0, "read from the frame");
    let again_ids: Vec<_> = again.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(again_ids, ids);
    assert!(
        again_ids
            .iter()
            .all(|&id| again.cached_soundness(id).is_some()),
        "the same steps replay already certified"
    );
    // Still the same geometry as a full replay.
    assert_eq!(ModelDigest::of(&again), full(&events).0);
}

/// Only a model that IS the frame's state, wholly certified, replaces it: a
/// half-certified model, or one whose solids differ, is refused.
#[test]
fn only_a_wholly_certified_model_of_the_same_solids_is_kept() {
    let cache = FrameCache::new(64);
    let events = vec![box20(1, 1), drill(2, 2, 3.0, 5.0)];
    let (model, _, _) = cache.replay(&events);
    assert!(
        !cache.keep_certified(&events, &model),
        "uncertified: refused"
    );

    let (mut other, _, _) = cache.replay(&events[..1]);
    let ids: Vec<_> = other.solids.iter().map(|(id, _)| id).collect();
    let _ = other.certify_solids(&ids);
    assert!(
        !cache.keep_certified(&events, &other),
        "another state's model: refused"
    );
    assert!(!cache.keep_certified(&[], &other), "no steps, no frame");
}
