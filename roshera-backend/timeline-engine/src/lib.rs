//! Timeline Engine - Event-sourced history management for CAD
//!
//! This crate provides a modern alternative to traditional version control
//! for CAD systems, using an event-sourced timeline approach that naturally
//! supports AI-driven design exploration and real-time collaboration.

// Reason: the workspace denies unwrap/expect/panic in PRODUCTION code (this
// attribute is inert outside `cfg(test)`). In unit tests, panicking is the
// test framework's failure mechanism. Enforced since CI clippy exit-code
// hardening (tasks #43/#53).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod timeline;
pub mod timeline_impl;
pub mod types;

// Re-export timeline_impl types
pub use timeline_impl::{BranchInfo, ReplayResult, TimelineState};
mod blend_text;
pub mod branch;
pub mod brep_serialization;
pub mod cache;
pub mod chapters;
pub mod dependency_graph;
pub mod dependency_projection;
pub mod dimension_drive;
pub mod drawing_history;
pub mod entity_mapping;
pub mod event_certificate;
pub mod execution;
pub mod feature_graph;
pub mod frames;
pub mod import_replay;
pub mod incremental;
pub mod kernel_ref;
pub mod lineage;
pub mod mould;
pub mod operations;
pub mod part_graph_projection;
pub mod rebuild_certificate;
pub mod recorder_bridge;
pub mod replay;
pub mod storage;

// Re-export commonly used types.
//
// `BranchManager` is deliberately NOT re-exported (one-lane collapse,
// 2026-07-31): it was a second, parallel branch-creation model whose
// `new()` seeds no branches — every create through it failed
// `BranchNotFound` — and the api-server no longer constructs it. The
// one branch lane is `Timeline::create_branch`. The type itself is
// retained in `branch::` pending explicit deletion approval.
pub use branch::{
    suggest_branch_names, BranchRelationship, MergePreview, MergeResult, MergeStrategy,
    BRANCH_NAME_POOL,
};
pub use cache::{CacheConfig, CacheManager};
pub use dependency_graph::DependencyGraph;
pub use dependency_projection::build_dependency_graph;
pub use error::{TimelineError, TimelineResult};
pub use execution::{ExecutionConfig, ExecutionEngine, OperationImpl};
pub use incremental::{
    incremental_rebuild, incremental_rebuild_verified, IncrementalStats, ModelDigest, PrefixCache,
};
pub use lineage::{EntityRef, EventSummary, LineageEdge, LineageError, LineageGraph};
pub use mould::{
    is_param_meta, mould_operation, name_binding_operation, params_have_numeric,
    resketch_operation, resketch_operation_also, suppress_operation, NameBindings, OverrideSet,
    MOULD_COMMAND, NAME_COMMAND, RESKETCH_COMMAND, SUPPRESS_COMMAND,
};
pub use part_graph_projection::{
    is_part_graph_kind, project_targets, TargetSet, NODE_COMPLETE, NODE_FACET, TARGET_AMEND,
    TARGET_DECLARE,
};
pub use rebuild_certificate::{
    certify_rebuild, certify_rebuild_with_drawings, FeatureStatus, FeatureVerdict,
    RebuildCertificate,
};
pub use recorder_bridge::{
    EventSink, FlushError, RecordFailure, RecordFailureStage, RecordFailures, SharedTimeline,
    TimelineRecorder,
};
pub use replay::{
    apply_event, raw_topology_references, rebuild_model_from_events, recorded_solid_inputs,
    recorded_solid_outputs, rederive_part_drawing, subset_replay_boundary, DrawingRederive,
    DrawingStore, ReplayBoundary, ReplayError, ReplayFailure, ReplayOutcome, FOREIGN_SOLID_INPUT,
    INTERLEAVED_FOREIGN_HISTORY,
};
pub use timeline::{RedoTailDiscard, Timeline};
pub use types::*;

/// Timeline engine configuration
pub use types::TimelineConfig;

/// Prelude for convenient imports
pub mod prelude {
    pub use crate::{
        Author, Branch, BranchId, BranchPurpose, BranchState, Checkpoint, DependencyType, EntityId,
        EventId, Operation, SessionId, Timeline, TimelineConfig, TimelineError, TimelineEvent,
        TimelineResult,
    };
}
