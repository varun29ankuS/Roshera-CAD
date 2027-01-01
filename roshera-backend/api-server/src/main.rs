//! Enhanced API Server for RosheraCAD B-Rep Engine
//!
//! This version integrates all advanced session-manager features:
//! - Authentication (JWT + API keys)
//! - Permissions and authorization
//! - Caching for performance
//! - Delta updates for real-time sync
//! - Full AI integration with session awareness

// Reason: the workspace denies unwrap/expect/panic in PRODUCTION code (this
// attribute is inert outside `cfg(test)`). In unit tests, panicking is the
// test framework's failure mechanism.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod acp_gate;
mod acp_orphan_reaper;
mod acp_provider_epoch;
mod agent_activity;
mod agent_registry;
#[cfg(test)]
mod agent_registry_tests;
mod agent_show;
mod agent_tools;
mod ai_provider_config;
mod assembly_instances;
mod assembly_mates;
mod assembly_mgr;
mod atomic_op;
mod audit_log;
mod auth_middleware;
mod auth_revocation_tests;
mod auth_slice1_tests;
mod auth_slice4_tests;
mod auth_slice5_tests;
mod blackboard;
#[cfg(test)]
mod blend_failed_harness;
mod bounded_exec;
#[cfg(test)]
mod branch_switch_tests;
mod branches;
mod change_ledger;
mod child_process_lifetime;
mod csketch;
#[cfg(test)]
mod document_ids_tests;
mod documents;
mod documents_tests;
mod drawing_annotate;
mod drawing_composition;
#[cfg(test)]
mod drawing_composition_tests;
mod drawing_dimensions;
#[cfg(test)]
mod drawing_dimensions_tests;
mod drawing_edit;
mod drawing_hands;
mod drawing_mgr;
#[cfg(test)]
mod drawing_ownership_tests;
mod drawing_scheme;
#[cfg(test)]
mod drawing_scheme_tests;
mod durability;
#[cfg(test)]
mod durability_boot_tests;
#[cfg(test)]
mod egress_gate_tests;
mod error_catalog;
mod evidence_pack_tests;
#[cfg(test)]
mod export_unsound_gate_tests;
#[cfg(test)]
mod failed_ops_tests;
mod fillet_payload;
#[cfg(test)]
mod fillet_radius_harness;
mod fillet_shape;
mod frame;
#[cfg(test)]
mod gate3_drift_set_equality_tests;
#[cfg(test)]
mod gdt_history_tests;
#[cfg(test)]
mod geometry_routes_coverage_tests;
mod goose_acp;
mod guidance;
mod handlers;
mod home;
#[cfg(test)]
mod home_tests;
mod idempotency;
mod import_blobs;
#[cfg(test)]
mod import_durability_tests;
#[cfg(test)]
mod import_perf_probe_tests;
#[cfg(test)]
mod intent_required_mode_tests;
mod kernel_state;
mod lens_routes;
mod metrics;
mod ontology;
#[cfg(test)]
mod op_speed_gate_tests;
#[cfg(test)]
mod open_snapshot_tests;
mod part_graph;
#[cfg(test)]
mod part_graph_route_tests;
mod part_identity;
mod part_mgr;
mod policy;
#[cfg(test)]
mod policy_route_tests;
mod protocol; // ClientMessage/ServerMessage protocol (WebSocket is just transport)
mod reconcile_task;
mod recorded_step;
#[cfg(test)]
mod recorded_step_tests;
#[cfg(test)]
mod refusal_token_tests;
mod request_values;
#[cfg(test)]
mod ros_document_tests;
#[cfg(test)]
mod router_integration_tests;
#[cfg(test)]
mod rules_audit_tests;
#[cfg(test)]
mod sheet_export_gate_tests;
#[cfg(test)]
mod sheet_orientation_tests;
#[cfg(test)]
mod sheet_resize_tests;
mod sketch;
#[cfg(test)]
mod state_model_gate_tests;
mod transactions;
mod ui_shell;
#[cfg(test)]
mod ui_shell_tests;
#[cfg(test)]
mod unsound_base_gate_tests;
#[cfg(test)]
mod unsound_solid_sheet_gate_tests;
mod user_context;
mod verification_scope;
mod verification_scope_tests;
mod viewport_bridge;
mod ws_identity_tests;
// Using core geometry-engine directly
use axum::{
    extract::{DefaultBodyLimit, Extension, Path, Query, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Sse},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use uuid::Uuid;

// Import enhanced components
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean_general::GeneralBooleanError;

// AI provider registry (Claude / OpenAI-compatible, API-only).
use ai_integration::providers::ProviderManager;

// Import enhanced session management
use session_manager::{
    CacheManager, DatabasePersistence, HierarchyManager, Permission, PermissionManager,
    PostgresDatabase, SessionManager,
};

// Import timeline
use timeline_engine::Timeline;

// Import shared types
use shared_types::{CommandResult, GeometryId};

// Import regex for pattern matching
use regex::Regex;

// AUDIT-M6: `handlers_impl` deleted; all of its `pub async fn`s were
// shadowed by either `handlers/*` modules or in-file `main.rs` handlers
// (cargo had flagged every one of them as never-used). The `use
// handlers_impl::*` glob is gone with the module.
use part_mgr::ActiveModel;

// Import handlers - modules are now in separate files
use handlers::*;

/// Frames kept in memory (LRU beyond this). A dropped frame costs replay
/// time when next needed, never correctness.
pub(crate) const FRAME_BUDGET: usize = 512;

/// Enhanced application state with all new features
#[derive(Clone)]
pub struct AppState {
    // Core geometry
    model: Arc<tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>>,
    solids: Arc<tokio::sync::RwLock<HashMap<u32, String>>>,

    // ID mapping for hybrid architecture (local u32 <-> global UUID)
    uuid_to_local: Arc<DashMap<uuid::Uuid, u32>>,
    local_to_uuid: Arc<DashMap<u32, uuid::Uuid>>,

    /// Tombstone table: bindings (kernel solid id → public UUID) that
    /// a given timeline event consumed when it ran. Keyed by the
    /// **raw `Uuid` inside `EventId`** (so callers that don't import
    /// timeline-engine types still construct the key trivially).
    ///
    /// The id-mapping above is single-valued — when an operation
    /// consumes a solid (boolean, delete, face-extrude replace), the
    /// handler calls `unregister_id_mapping(uuid)` and the UUID
    /// disappears. Pre-fix, Ctrl-Z replayed the timeline minus the
    /// consuming op, the kernel produced the operands again under
    /// their original deterministic `solid_id`s, but the public
    /// UUIDs were gone — so the operands reappeared with fresh
    /// v4 UUIDs, losing selection / outliner / AI references.
    ///
    /// The fix: every handler that unregisters a UUID also tombstones
    /// `(kernel_id, uuid)` against the consuming event's `EventId`.
    /// `replay_session_to_model` consults this table for events it's
    /// **skipping** (i.e. sequence_number ≥ the rollback cutoff) and
    /// resurrects the original UUID for surviving kernel ids that
    /// have no pre-replay mapping. See `handlers/timeline.rs`.
    pub consumed_uuids: Arc<DashMap<uuid::Uuid, HashMap<u32, uuid::Uuid>>>,

    /// The public uuid every legacy-model solid id was last shown under, kept
    /// after the solid leaves the live model. Kernel ids are document-stable
    /// (spec `2026-12-11-document-stable-ids.md`): an id names one solid on
    /// every branch for the life of the document, so a part that leaves the
    /// model on a branch switch and comes back on the switch back gets the
    /// uuid it had, not a fresh one -- selections, outliner rows and agent
    /// references keep working. Written by every live-model rebuild
    /// (`commit_prepared_replay`) from the registry it replaces.
    pub solid_uuid_memory: Arc<DashMap<u32, uuid::Uuid>>,

    /// Per-solid display colour (RGB), set via POST /api/agent/parts/{id}/color
    /// and consumed by the scene-eye (`/api/agent/scene/orbit`) so the agent sees
    /// a coloured assembly (black tyres, livery body, …) instead of grey clay.
    pub solid_colors: Arc<DashMap<u32, [u8; 3]>>,

    /// Per-solid generating revolve profile (the editable `[r,z]` meridian).
    /// Stored here — not only in kernel construction geometry — so it survives a
    /// timeline replay (the construction sidecar is set outside the recorded op,
    /// so a replay drops it) and `GET /parts/{id}/profile` can always recover it.
    pub solid_profiles: Arc<DashMap<u32, Vec<[f64; 2]>>>,
    /// Each document's current study (mesh -> set-up -> result), keyed by the
    /// document a request resolves to, whoever drives it (an agent, the app):
    /// the Simulate tab follows it (`GET /api/agent/sim/session`).
    pub sim_sessions: Arc<DashMap<String, Arc<handlers::agent::SimSession>>>,
    /// Kernel Lens: what the importer decided, by face persistent id
    /// (served by `lens_routes`).
    pub lens: lens_routes::LensStore,

    /// The registered LLM providers (`PUT`/`DELETE /api/ai/provider` swap
    /// them live; `GET /api/ai/status` reports them).
    provider_manager: Arc<Mutex<ProviderManager>>,

    /// True iff a real, REST-usable LLM credential (api_key or
    /// oauth_profile) is currently active — from server start OR from a
    /// later `PUT /api/ai/provider` / `DELETE /api/ai/provider`.
    /// `GET /api/ai/status` reports `not_configured` (with the
    /// `ai_not_configured` code) when this is false.
    /// There is no mock fallback in production — silent mock responses
    /// would make the system look like it works while quietly returning
    /// placeholder text, which is worse than failing loudly.
    ///
    /// `Arc<AtomicBool>` (not `bool`) so `PUT`/`DELETE
    /// /api/ai/provider` can flip it live — configuring a provider from
    /// the dialog takes effect immediately, no restart. Deliberately
    /// NEVER flipped true for `subscription_cli` mode: that mode wires
    /// the `/acp` agent surface via a spawned CLI, not the REST
    /// tool_use protocol these routes speak (see
    /// `allowlist.rs`'s `SubscriptionCli` doc comment) — flipping this
    /// for it would report a REST-usable provider that is not there.
    ai_configured: Arc<AtomicBool>,

    /// Persistence + resolution for the AI provider connection dialog
    /// (`GET/PUT/DELETE /api/ai/provider`, `POST
    /// /api/ai/provider/test`). Captures the boot-time env snapshot
    /// used for shadow reporting before anything can scrub the
    /// credential env vars. See `ai_provider_config.rs`.
    ai_provider_manager: Arc<ai_provider_config::AiProviderManager>,

    /// Provider epoch for the `/acp` agent surface. `PUT
    /// /api/ai/provider`'s success path bumps it so every ACP connection
    /// minted under the previous provider is refused (bare 404 — the
    /// client's existing reestablish signature) and the next prompt
    /// necessarily starts a fresh session on the new provider. See
    /// `acp_provider_epoch.rs` for why goose's per-session provider
    /// restore made this necessary.
    acp_provider_epoch: Arc<acp_provider_epoch::AcpProviderEpoch>,

    // Vision pipeline (not yet implemented)
    // smart_router: Option<Arc<SmartRouter>>,

    // Enhanced session management.
    //
    // There is deliberately no `auth_manager` field here. The process's
    // single `AuthManager` lives inside `SessionManager` and is reached
    // via `session_manager.auth_manager()` / `auth_manager_arc()`. This
    // state used to carry a second, independently-constructed manager
    // keyed with a hardcoded literal; `handlers::auth::*` signed tokens
    // with it while the middleware verified with SessionManager's, so
    // login minted credentials that were rejected on the next request.
    // Keeping one manager reachable from one place makes that class of
    // divergence unrepresentable.
    session_manager: Arc<SessionManager>,
    permission_manager: Arc<PermissionManager>,
    cache_manager: Arc<CacheManager>,

    /// The process's authentication posture, resolved once from the
    /// environment at startup (`AuthPosture::from_env`) and baked into
    /// the router by `build_router`. Threaded through state rather than
    /// read per-request so enforcement is deterministic and cannot be
    /// changed by mid-flight env mutation. Default is
    /// `AuthPosture::Required`.
    auth_posture: auth_middleware::AuthPosture,

    /// Audit item 10 / S2 (2026-08-15 closeout): whether the ten gate-3
    /// mutating routes require a declared `X-Roshera-Intent` header.
    /// Resolved once at startup (`IntentPosture::from_env`) and baked into
    /// the router, same discipline as `auth_posture` immediately above and
    /// for the same reason — deterministic enforcement, immune to
    /// mid-flight env mutation. Default is `IntentPosture::Optional`
    /// (absent-is-legal, `documents.rs:56-78`'s explicit design decision;
    /// flipping this is an explicit opt-in, never a default).
    intent_posture: IntentPosture,

    /// Four-eyes on approvals (a per-installation option, OFF by default):
    /// the person deciding an agent's approval request must not be the user
    /// it was made under (`policy/policies/authority.cedar`,
    /// `authority.four_eyes`). Read once at startup from `ROSHERA_FOUR_EYES`
    /// (`1`/`true`), like the postures above.
    pub four_eyes: bool,

    /// The part graph each graph had at its previous delta (spec part-graph
    /// Task 9): a rebuildable cache, so the next delta lists only what changed.
    pub part_graph_prev:
        Arc<dashmap::DashMap<geometry_engine::part_graph::GraphRef, part_graph::PartGraph>>,

    /// Gate 6 (2026-11-04): per-agent-session tally of geometry changes not
    /// yet verified — written by `require_declared_intent`, read and settled
    /// by `verification_scope::verification_scope_layer`.
    verification_ledger: Arc<verification_scope::VerificationLedger>,

    // Timeline and collaboration
    timeline: Arc<RwLock<Timeline>>,
    /// The kernel's `OperationRecorder`, kept as a concrete type so the
    /// `POST /api/branches/active` handler can swap which branch new
    /// kernel operations are recorded against. The same Arc is also
    /// attached to the `BRepModel` as `Arc<dyn OperationRecorder>`.
    pub timeline_recorder: Arc<timeline_engine::TimelineRecorder>,
    /// Undo and redo of this document run one at a time, decision through
    /// swap. Two at once (a double-pressed Ctrl+Z) both decided from the same
    /// applied head and both answered success for the same step.
    pub undo_redo_gate: Arc<tokio::sync::Mutex<()>>,
    /// Opening a document -- its reset and its replay -- runs one at a time:
    /// the boot replay, a tab, an agent and a new document all go through
    /// it. Two at once ended with the active document, the live model and
    /// the live timeline belonging to different documents (2026-12-12,
    /// `documents_tests::concurrent_switches_end_in_one_consistent_document`).
    pub document_switch: Arc<tokio::sync::Mutex<()>>,
    /// The live document's audit log: approvals and policy decisions, kept
    /// apart from the design history so undo, truncate and clear never
    /// rewrite them. See [`audit_log`].
    pub audit_log: Arc<audit_log::AuditLog>,
    /// Agent guidance: the evidence index of each part's reading, its
    /// cached facts and latest verdicts (guidance). Rebuilt from the
    /// audit log when a document opens.
    pub guidance: Arc<guidance::GuidanceState>,
    // `branch_manager` (timeline-engine `BranchManager`) was removed in the
    // one-lane collapse (2026-07-31): it was a parallel, broken branch model
    // (never seeded `main`, so every create through it 500'd). The one
    // branch lane is `Timeline::create_branch` on `timeline` above.
    hierarchy_manager: Arc<HierarchyManager>,

    // Database
    database: Arc<dyn DatabasePersistence + Send + Sync>,

    // Durability (task #39): the honest, typed boot outcome — whether the
    // persisted event log replayed cleanly, was quarantined, or was disabled.
    // Read by `GET /api/durability/status`.
    durability_status: durability::SharedDurabilityStatus,

    /// The document id every new event is durably persisted under and the
    /// one `durability::boot_replay` (re)loads on the next call — i.e. the
    /// live server's ONE open document ("Roshera has no New", task doc-1).
    /// Starts at `durability::DURABILITY_SESSION_ID` (the pre-documents
    /// default) and is flipped by `documents::activate`, which also resets
    /// every other piece of in-memory document state before calling
    /// `boot_replay` again against the new value. The SAME `Arc` is shared
    /// with the `DatabaseEventSink` the recorder writes through, so a
    /// switch retargets both "what's live" and "where new events land" in
    /// one write. See `documents.rs`.
    ///
    /// AMBIENT BY NATURE — read it directly ONLY where the process-global
    /// fact is the one you actually mean (what the viewport is showing, what
    /// the recorder persists under, what boot replayed). A handler serving
    /// per-document state must instead call
    /// `documents::resolve_document(&state, &headers)`, which honours the
    /// caller's own `X-Roshera-Document` binding and falls back to this cell
    /// only when the request declares none. Reading this cell ambiently is
    /// what let a second client's `/open` silently retarget a first client's
    /// notebook (demonstrated 2026-08-09).
    pub active_document: Arc<RwLock<String>>,

    // Additional fields for handlers
    export_engine: Arc<export_engine::ExportEngine>,
    request_metrics: Arc<dashmap::DashMap<String, u64>>,

    // Performance and command metrics
    command_metrics: Arc<Mutex<metrics::CommandMetrics>>,
    performance_metrics: Arc<Mutex<metrics::PerformanceTracker>>,

    /// Debug viewport bridge — gives Claude/dev tools eyes into the live
    /// Three.js viewport. Routes are mounted only when
    /// `ROSHERA_DEV_BRIDGE=1`; the bridge state is always present so the
    /// `Clone` impl on `AppState` stays cheap.
    pub viewport_bridge: Arc<viewport_bridge::ViewportBridge>,

    /// Atomic transaction registry. Mutating handlers honour the
    /// `X-Roshera-Tx-Id` header by routing newly-created solids
    /// through `track_solid`; `POST /api/tx/{id}/rollback` then
    /// removes them from the kernel store. See `transactions.rs`.
    pub transactions: Arc<transactions::TransactionManager>,

    /// In-progress 2D sketch sessions. Frontend creates one per
    /// click-to-place workflow; finalising via `POST /api/sketch/{id}/extrude`
    /// materialises the polygon, lifts it onto the chosen plane, and
    /// hands it to the existing `extrude_profile` pipeline. See
    /// `sketch.rs`.
    pub sketches: Arc<sketch::SketchManager>,

    /// Constrained 2D sketches (kernel `Sketch` from
    /// `geometry-engine::sketch2d`). Distinct from `sketches` above,
    /// which holds the click-to-place sessions: this manager exposes
    /// the parametric/constraint surface (points, lines, circles,
    /// geometric & dimensional constraints, Newton solver, drag,
    /// DOF analysis) over REST. See `csketch.rs`.
    pub csketches: Arc<csketch::CSketchManager>,

    /// Kernel assemblies (multi-part scenes with mate constraints,
    /// solver, exploded views). Distinct from `hierarchy_manager`,
    /// which owns the simpler project-tree DTOs from `shared-types`.
    /// See `assembly_mgr.rs`.
    pub assemblies: Arc<assembly_mgr::AssemblyManager>,

    /// Positioned-INSTANCE assemblies (#19): reference-only part instances
    /// (`part_id` + transform), the scaling pillar for 100-part scenes.
    /// Distinct from `assemblies` above (mate-centric, copies geometry):
    /// here geometry is referenced and composited at render time, never
    /// copied. See `assembly_instances.rs`.
    pub instanced_assemblies: Arc<assembly_instances::InstancedAssemblyManager>,
    /// Drawing registry — 2D views projected from kernel solids,
    /// SVG-renderable. Distinct lifecycle from assemblies; views
    /// resolve solid ids against the active model at projection time.
    /// See `drawing_mgr.rs`.
    pub drawings: Arc<drawing_mgr::DrawingManager>,
    /// Timeline frames: the replay state after each event, shared across
    /// requests and branches, so scrubbing reads frames and an edit re-shoots
    /// only from the edited event (`timeline_engine::frames`).
    pub frames: Arc<timeline_engine::frames::FrameCache>,
    /// Multi-document Part registry. Each tab in the frontend
    /// addresses a distinct `BRepModel` owned by this manager. The
    /// legacy `model` field is the implicit "active part" until the
    /// active-part header routing (P.2) lands. See `part_mgr.rs`.
    pub parts: Arc<part_mgr::PartManager>,

    /// Blackboard notebook store — the agent/human shared document of
    /// editable, event-logged lines. Backend-persisted so a line written
    /// by an agent (over MCP / REST) appears in every connected client and
    /// a frontend reload rehydrates from here instead of `localStorage`.
    /// See `blackboard.rs`.
    pub blackboard: Arc<blackboard::BlackboardManager>,

    /// Dual-eye reconcile: completed advisory reports keyed by
    /// `(solid_id, perception_fingerprint)`. Populated OFF the write lock by
    /// `reconcile_task::spawn_reconcile`; read by the reconcile GET path.
    pub reconcile_cache: reconcile_task::ReconcileCache,
    /// In-flight guard set (same key) so a burst of ops does not spawn
    /// duplicate reconciles for one solid state.
    pub reconcile_inflight: reconcile_task::ReconcileInflight,
    /// Global concurrency cap on reconcile workers
    /// (`MAX_CONCURRENT_RECONCILES`). Machine-safety: concurrent multi-
    /// viewpoint renders are the burst hazard this bounds.
    pub reconcile_limiter: reconcile_task::ReconcileLimiter,

    /// Per-op-class wall-clock budgets for the bounded executor (Task #41).
    /// Resolved once from the environment at startup (`OpBudgets::from_env`)
    /// and baked in so enforcement is deterministic. Default ON with
    /// generous budgets — a heavy mutating op that blows its budget returns
    /// `504 op_timeout` promptly instead of pinning the model write lock
    /// forever. See `bounded_exec.rs`.
    pub op_budgets: bounded_exec::OpBudgets,

    /// RBAC A4: bounds on the pre-authentication WebSocket window — a
    /// cap on concurrently-unauthenticated sockets plus an in-band
    /// handshake deadline. Compiled-in defaults; tests overwrite with
    /// tiny values (same pattern as `op_budgets`). See
    /// `protocol::message_handlers::WsAuthLimits`.
    pub ws_auth_limits: protocol::message_handlers::WsAuthLimits,
}

impl AppState {
    /// Record request metrics
    pub fn record_request(&self, endpoint: &str, duration_ms: u64) {
        self.request_metrics
            .entry(endpoint.to_string())
            .and_modify(|e| *e += 1)
            .or_insert(1);
    }

    /// Register a new UUID-to-local ID mapping
    pub fn register_id_mapping(&self, uuid: uuid::Uuid, local_id: u32) {
        self.uuid_to_local.insert(uuid, local_id);
        self.local_to_uuid.insert(local_id, uuid);
    }

    /// Register a UUID-to-local ID mapping for a solid that lives in
    /// `model`, and when `model` is a part's model, record that the part
    /// owns the uuid (`PartManager::claim_uuid`).
    ///
    /// The uuid maps are one namespace shared by the legacy model and every
    /// part model, so ownership is the only thing that lets a document
    /// switch keep a part's handles while dropping the outgoing document's
    /// (`documents::activate`). Every handler that mints a uuid for a solid
    /// of the model it resolved through `ActiveModel` uses this; the plain
    /// [`Self::register_id_mapping`] is for paths that only ever touch the
    /// legacy model (replay, boot, the WebSocket surface), and for
    /// re-pointing a uuid whose ownership was already recorded at mint.
    pub fn register_id_mapping_in(
        &self,
        model: &Arc<tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>>,
        uuid: uuid::Uuid,
        local_id: u32,
    ) {
        self.register_id_mapping(uuid, local_id);
        if let Some(part) = self.parts.part_of_model(model) {
            self.parts.claim_uuid(part, uuid);
            self.parts.remember_solid(part, local_id, uuid);
        } else {
            // An operation that gives a body a new number (a shell) re-points
            // its uuid; undone, the old number is the same body again.
            self.solid_uuid_memory.insert(local_id, uuid);
        }
    }

    /// The model that holds the solid `uuid` names: the part that minted it,
    /// or the document's model. Never the model a request happens to be
    /// pinned to -- the same small number names a different solid there.
    pub fn model_of_uuid(
        &self,
        uuid: &uuid::Uuid,
    ) -> Arc<tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>> {
        self.parts
            .owner_of(uuid)
            .and_then(|part| self.parts.get(&part))
            .unwrap_or_else(|| self.model.clone())
    }

    /// The public uuid of solid `local_id` of `model`, if it has one.
    pub fn uuid_in_model(
        &self,
        model: &Arc<tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>>,
        local_id: u32,
    ) -> Option<uuid::Uuid> {
        let part = self.parts.part_of_model(model);
        self.uuid_to_local
            .iter()
            .filter(|e| *e.value() == local_id && self.parts.owner_of(e.key()) == part)
            .map(|e| *e.key())
            .min()
    }

    /// Drop a UUID-to-local ID mapping. Called by every endpoint that
    /// retires a kernel solid (boolean ops consume their operands; the
    /// face-extrude path replaces the host solid with a new one; the
    /// DELETE endpoint removes the solid outright). Leaving stale rows
    /// behind would let a subsequent request resolve the UUID to a
    /// non-existent solid_id.
    pub fn unregister_id_mapping(&self, uuid: &uuid::Uuid) {
        if let Some((_, local_id)) = self.uuid_to_local.remove(uuid) {
            // Two models number their solids alike, so the reverse row may be
            // another model's: only this uuid's own row goes.
            self.local_to_uuid
                .remove_if(&local_id, |_, holder| holder == uuid);
        }
    }

    /// Get local ID from UUID
    pub fn get_local_id(&self, uuid: &uuid::Uuid) -> Option<u32> {
        self.uuid_to_local.get(uuid).map(|entry| *entry.value())
    }

    /// Get UUID from local ID
    pub fn get_uuid(&self, local_id: u32) -> Option<uuid::Uuid> {
        self.local_to_uuid
            .get(&local_id)
            .map(|entry| *entry.value())
    }

    /// Generate a new mapping for a given local ID
    pub fn create_uuid_for_local(&self, local_id: u32) -> uuid::Uuid {
        let uuid = uuid::Uuid::new_v4();
        self.register_id_mapping(uuid, local_id);
        uuid
    }

    /// Snapshot every UUID currently registered in the id_mapping.
    ///
    /// The timeline replay path uses this to drop stale UUIDs (whose
    /// backing kernel `solid_id` no longer exists in the rebuilt model)
    /// and broadcast `ObjectDeleted` for each before re-broadcasting the
    /// rebuilt geometry under fresh UUIDs.
    pub fn snapshot_registered_uuids(&self) -> Vec<uuid::Uuid> {
        self.uuid_to_local
            .iter()
            .map(|entry| *entry.key())
            .collect()
    }

    /// Tombstone the consumed-UUID bindings for `event_id`. Called by
    /// every handler that retires a kernel solid as part of an
    /// operation it just recorded into the timeline, immediately after
    /// the recorder flush confirms the consuming event was persisted.
    /// `bindings` is `(kernel_solid_id, public_uuid)` pairs — one per
    /// consumed operand.
    ///
    /// Idempotent: re-tombstoning the same `event_id` overwrites the
    /// prior entry (which only matters if the same event was retried,
    /// which the timeline doesn't currently support but the table
    /// tolerates).
    pub fn tombstone_consumed_uuids(
        &self,
        event_id: uuid::Uuid,
        bindings: impl IntoIterator<Item = (u32, uuid::Uuid)>,
    ) {
        let map: HashMap<u32, uuid::Uuid> = bindings.into_iter().collect();
        if map.is_empty() {
            return;
        }
        self.consumed_uuids.insert(event_id, map);
    }

    /// Fetch the consumed-UUID bindings for `event_id`, if any.
    pub fn consumed_uuids_for_event(
        &self,
        event_id: &uuid::Uuid,
    ) -> Option<HashMap<u32, uuid::Uuid>> {
        self.consumed_uuids
            .get(event_id)
            .map(|entry| entry.value().clone())
    }
}

// AUDIT-M6: the local `AuthenticationRequest`, `AuthenticationResponse`,
// and `HealthResponse` structs were removed — none were ever
// constructed. Auth payloads now flow through `handlers::auth::*` types
// and the `/health` route uses an inline `Json` value.

// AUDIT-M6: the 13 `*_wrapper` shims (get_geometry, update_geometry,
// delete_geometry, process_enhanced_ai_command, process_voice_command,
// list_sessions, create_session, get_session, delete_session,
// join_session, leave_session, get_user_permissions, list_roles) were
// removed — every one was flagged dead by cargo because the router
// mounts the underlying `handlers::*` functions directly. Keeping
// untyped forwarders around invites future drift between the wrapper
// arg order and the real handler signature.

/// Create a primitive solid via the live B-Rep kernel and return its
/// tessellated mesh in a shape the frontend can drop straight into the
/// scene store.
///
/// Request:
/// ```json
/// { "shape_type": "box|sphere|cylinder|cone|torus",
///   "parameters": { ... shape-specific ... },
///   "position":   [x, y, z]  // optional, default [0,0,0]
/// }
/// ```
///
/// Response on success:
/// ```json
/// { "success": true,
///   "object": {
///     "id":         "<uuid>",
///     "name":       "Box 1",
///     "objectType": "box",
///     "mesh":       { "vertices": [...], "indices": [...], "normals": [...] },
///     "position":   [0, 0, 0],
///     "rotation":   [0, 0, 0],
///     "scale":      [1, 1, 1]
///   },
///   "stats": { "vertex_count": N, "triangle_count": M, "tessellation_ms": ms },
///   "solid_id": <u32>
/// }
/// ```
async fn create_geometry(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    headers: axum::http::HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    use geometry_engine::math::Matrix4;
    use geometry_engine::primitives::topology_builder::{
        GeometryId as KernelGeometryId, TopologyBuilder,
    };

    // Optional `X-Roshera-Tx-Id` header opts the request into an
    // active transaction. Validating it up front (before doing any
    // kernel work) means a bad UUID surfaces as a 400 without
    // leaving an orphan solid behind.
    let tx_id: Option<Uuid> = match headers.get(transactions::TX_ID_HEADER) {
        None => None,
        Some(v) => {
            let s = v
                .to_str()
                .map_err(|_| error_catalog::ApiError::missing_field(transactions::TX_ID_HEADER))?;
            Some(Uuid::parse_str(s).map_err(|_| {
                error_catalog::ApiError::new(
                    error_catalog::ErrorCode::InvalidParameter,
                    format!("'{}' header is not a UUID: {s}", transactions::TX_ID_HEADER),
                )
            })?)
        }
    };
    // Pre-flight: if a transaction was named, fail fast when it is
    // missing or terminal so we never create a solid we cannot track.
    if let Some(id) = tx_id {
        let view = state.transactions.view(id).ok_or_else(|| {
            error_catalog::ApiError::new(
                error_catalog::ErrorCode::TransactionNotFound,
                format!("transaction {id} is unknown or has been pruned"),
            )
        })?;
        if view.status != transactions::TxStatus::Active {
            return Err(error_catalog::ApiError::new(
                error_catalog::ErrorCode::TransactionNotActive,
                format!("transaction {id} is no longer active"),
            )
            .into());
        }
    }

    let shape_type = payload
        .get("shape_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| error_catalog::ApiError::missing_field("shape_type"))?
        .to_lowercase();

    let parameters = payload
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    tracing::info!(
        shape_type = %shape_type,
        parameters = %parameters,
        "POST /api/geometry — primitive create request received"
    );

    // Optional; omitted means the origin. Present, it must be 3 finite numbers.
    let position: [f32; 3] = {
        let p = request_values::optional_vec3(&payload, "position", "position", [0.0; 3])?;
        [p[0] as f32, p[1] as f32, p[2] as f32]
    };

    // Per-shape parameters are required input from the caller — never
    // silently substitute defaults. Missing or non-numeric values surface
    // as a 400 BAD_REQUEST with `error_code = "missing_parameter"` so
    // agents pattern-match on the code, not the prose.
    let require = |k: &str| -> Result<f64, error_catalog::ApiError> {
        parameters
            .get(k)
            .and_then(|v| v.as_f64())
            .ok_or_else(|| error_catalog::ApiError::missing_parameter(k))
    };

    // Optional datum anchoring (Slice 2). Shape:
    //   "anchor": {
    //     "datum_id": <u32>,                 // required when anchor is present
    //     "translation":   [x, y, z],        // optional, defaults to [0,0,0]
    //     "rotation_euler":[rx,ry,rz]        // optional XYZ-Euler radians
    //   }
    // When `anchor` is absent the legacy non-anchored creators are used,
    // which keeps every existing client working unchanged.
    let anchor: Option<(u32, Matrix4)> = match parameters.get("anchor") {
        None => None,
        Some(node) => {
            let datum_id = node
                .get("datum_id")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| error_catalog::ApiError::missing_parameter("anchor.datum_id"))?
                as u32;
            // Both optional (omitted = no offset / no rotation); present,
            // each must be 3 finite numbers.
            let t =
                request_values::optional_vec3(node, "translation", "anchor.translation", [0.0; 3])?;
            let r = request_values::optional_vec3(
                node,
                "rotation_euler",
                "anchor.rotation_euler",
                [0.0; 3],
            )?;
            let local =
                Matrix4::translation(t[0], t[1], t[2]) * Matrix4::from_euler_xyz(r[0], r[1], r[2]);
            Some((datum_id, local))
        }
    };

    // Drive the kernel. The model is the single source of truth — every
    // call funnels through TopologyBuilder so the timeline records the op.
    //
    // All or nothing (`atomic_op`): the solid is built, meshed and tracked
    // under its transaction on a copy of the model, and only a complete
    // result lands -- with its name and uuid, under the same lock.
    let object_uuid = Uuid::new_v4();
    let display_name_of = |solid_id: u32| format!("{} {}", capitalize(&shape_type), solid_id);
    let (solid_id, tri_mesh, tessellation_ms) = atomic_op::atomic_model_op(
        &model_handle,
        |model| {
            let mut builder = TopologyBuilder::new(model);

            let result = match shape_type.as_str() {
                "box" | "cube" => {
                    let w = require("width")?;
                    let h = require("height")?;
                    let d = require("depth")?;
                    match anchor {
                        Some((datum_id, local)) => {
                            builder.create_box_3d_anchored(w, h, d, datum_id, local)
                        }
                        None => builder.create_box_3d(w, h, d),
                    }
                }
                "sphere" => {
                    let r = require("radius")?;
                    match anchor {
                        Some((datum_id, local)) => {
                            builder.create_sphere_3d_anchored(r, datum_id, local)
                        }
                        // Build the sphere at `position` in the KERNEL (world-absolute
                        // mesh), matching the dedicated /api/geometry/{cylinder,box,cone}
                        // endpoints. Previously this hardcoded the origin and `position`
                        // moved only the display transform, so booleans / mass-properties /
                        // placement() all saw the sphere at (0,0,0) — see
                        // dogfood-findings-primitive-placement-2026-07-09.md.
                        None => builder.create_sphere_3d(
                            Point3::new(position[0] as f64, position[1] as f64, position[2] as f64),
                            r,
                        ),
                    }
                }
                "cylinder" => {
                    let r = require("radius")?;
                    let h = require("height")?;
                    tracing::info!(radius = r, height = h, "create_cylinder_3d entry");
                    let res = match anchor {
                        Some((datum_id, local)) => {
                            builder.create_cylinder_3d_anchored(r, h, datum_id, local)
                        }
                        None => builder.create_cylinder_3d(
                            Point3::new(0.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 1.0),
                            r,
                            h,
                        ),
                    };
                    tracing::info!(result = ?res, "create_cylinder_3d returned");
                    res
                }
                "cone" => {
                    let r = require("radius")?;
                    let h = require("height")?;
                    // True cone: base radius `r`, apex (top_radius = 0).
                    // `create_cone_3d` accepts a frustum signature; passing 0.0
                    // for the top radius collapses it to a single-apex cone.
                    match anchor {
                        Some((datum_id, local)) => {
                            builder.create_cone_3d_anchored(r, 0.0, h, datum_id, local)
                        }
                        None => builder.create_cone_3d(
                            Point3::new(0.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 1.0),
                            r,
                            0.0,
                            h,
                        ),
                    }
                }
                "torus" => {
                    let major = require("major_radius")?;
                    let minor = require("minor_radius")?;
                    match anchor {
                        Some((datum_id, local)) => {
                            builder.create_torus_3d_anchored(major, minor, datum_id, local)
                        }
                        None => builder.create_torus_3d(
                            Point3::new(0.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 1.0),
                            major,
                            minor,
                        ),
                    }
                }
                other => {
                    return Err(error_catalog::ApiError::unknown_shape_type(other));
                }
            };

            let solid_id = match result {
                Ok(KernelGeometryId::Solid(id)) => id,
                Ok(other) => {
                    return Err(error_catalog::ApiError::kernel_returned_wrong_type(
                        format!("{other:?}"),
                    ));
                }
                Err(e) => {
                    return Err(error_catalog::ApiError::kernel_error(e));
                }
            };
            let (mesh, tessellation_ms) = atomic_op::display_mesh(model, solid_id)?;
            if let Some(solid) = model.solids.get_mut(solid_id) {
                solid.name = Some(display_name_of(solid_id));
            }
            // The transaction tracks the solid last: a solid it cannot track is
            // never made.
            if let Some(id) = tx_id {
                state.transactions.track_solid_in(
                    id,
                    state.parts.part_of_model(&model_handle),
                    solid_id,
                )?;
            }
            Ok::<_, error_catalog::ApiError>((solid_id, mesh, tessellation_ms))
        },
        |(solid_id, _, _), model| {
            state.register_id_mapping_in(&model_handle, object_uuid, *solid_id);
            record_set_name(
                &state,
                model.allocation_space,
                *solid_id,
                &display_name_of(*solid_id),
            );
        },
    )
    .await?;

    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);

    let object_id = object_uuid.to_string();
    let display_name = display_name_of(solid_id);

    // The `sphere` arm bakes `position` into the kernel solid (world-absolute
    // mesh), so its DISPLAY transform must be zero — echoing `position` too
    // would double-offset it in the viewport. The other generic-handler shapes
    // still build at the origin and carry `position` as a display transform
    // (unchanged). See dogfood-findings-primitive-placement-2026-07-09.md.
    let display_position: [f32; 3] = if shape_type == "sphere" {
        [0.0, 0.0, 0.0]
    } else {
        position
    };

    // Side-channel mutators (curl, AI runners, scripts) bypass the
    // frontend's REST→store path. Broadcast an `ObjectCreated` frame so
    // every connected WS subscriber sees the new solid in the viewport.
    broadcast_object_created(
        &object_id,
        &display_name,
        solid_id,
        &shape_type,
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        display_position,
    );

    let shape_type_copy = shape_type.clone();
    // Feedback-as-default: a primitive is sound by construction, but report the
    // SOUND (B-Rep) verdict anyway so EVERY mutating op has a uniform contract.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };
    let mut reply = serde_json::json!({
        "success": true,
        "solid_id": solid_id,
        "perception": perception,
        "object": {
            "id":         object_id,
            "name":       display_name,
            "objectType": shape_type_copy,
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": {
                "type":   shape_type,
                "params": parameters,
            },
            "position": display_position,
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// `POST /api/tx/begin` — open a fresh atomic transaction.
///
/// Response: `{ "tx_id": "<uuid>", "status": "active", "created_solids": [], "age_seconds": 0 }`.
/// The agent quotes the returned `tx_id` in subsequent mutation
/// requests via the `X-Roshera-Tx-Id` header.
async fn tx_begin(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let id = state.transactions.begin();
    let view = state.transactions.view(id).ok_or_else(|| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::Internal,
            "freshly-opened transaction vanished",
        )
    })?;
    Ok(Json(serde_json::to_value(view).map_err(|e| {
        error_catalog::ApiError::new(error_catalog::ErrorCode::Internal, e.to_string())
    })?))
}

/// `GET /api/tx/{id}` — inspect a transaction's current state.
async fn tx_get(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let tx_id = Uuid::parse_str(&id).map_err(|_| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::InvalidParameter,
            format!("tx id is not a UUID: {id}"),
        )
    })?;
    let view = state.transactions.view(tx_id).ok_or_else(|| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::TransactionNotFound,
            format!("transaction {tx_id} is unknown or has been pruned"),
        )
    })?;
    Ok(Json(serde_json::to_value(view).map_err(|e| {
        error_catalog::ApiError::new(error_catalog::ErrorCode::Internal, e.to_string())
    })?))
}

/// `POST /api/tx/{id}/commit` — promote every solid created under the
/// transaction into the permanent kernel state. Idempotent only via
/// the standard `Idempotency-Key` middleware; calling commit twice on
/// the same `tx_id` returns `transaction_not_active`.
async fn tx_commit(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let tx_id = Uuid::parse_str(&id).map_err(|_| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::InvalidParameter,
            format!("tx id is not a UUID: {id}"),
        )
    })?;
    let view = state.transactions.commit(tx_id)?;
    Ok(Json(serde_json::to_value(view).map_err(|e| {
        error_catalog::ApiError::new(error_catalog::ErrorCode::Internal, e.to_string())
    })?))
}

/// `POST /api/tx/{id}/rollback` — flip the transaction to RolledBack
/// and remove every solid it produced from the kernel store. Lock
/// order: model write lock first, then transaction inner mutex —
/// matches the discipline used elsewhere in the server.
async fn tx_rollback(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let tx_id = Uuid::parse_str(&id).map_err(|_| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::InvalidParameter,
            format!("tx id is not a UUID: {id}"),
        )
    })?;
    let solids = state.transactions.begin_rollback(tx_id)?;
    let (removed, not_removed) = remove_transaction_solids(&state, &solids).await;

    let view = state.transactions.view(tx_id).ok_or_else(|| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::Internal,
            "rolled-back transaction vanished from registry",
        )
    })?;
    Ok(Json(serde_json::json!({
        "tx": view,
        "removed_solids": removed,
        // Bodies the transaction made that are no longer there to remove (a
        // later boolean consumed them), or that the kernel refused to delete.
        "not_removed": not_removed,
    })))
}

/// Take the solids a transaction made out of the models that hold them,
/// through the canonical deletion ([`delete_solid_core`]): the topology goes,
/// the uuid is unmapped, viewers are told, and the history records it -- so a
/// restart does not bring a rolled-back body back. Answers what was removed
/// and what was not there to remove.
async fn remove_transaction_solids(
    state: &AppState,
    solids: &[(Option<Uuid>, u32)],
) -> (Vec<u32>, Vec<u32>) {
    let (mut removed, mut not_removed) = (Vec::new(), Vec::new());
    for (part, solid_id) in solids {
        let model = match part {
            None => Some(state.model.clone()),
            Some(part) => state.parts.get(part),
        };
        let gone = match model {
            Some(model) => {
                let uuid = state.uuid_in_model(&model, *solid_id);
                delete_solid_core(state, &model, uuid, *solid_id).await
            }
            None => Err(error_catalog::ApiError::solid_not_found(*solid_id)),
        };
        match gone {
            Ok(()) => removed.push(*solid_id),
            Err(e) => {
                tracing::warn!(solid_id, error = %e.error, "transaction solid not removed");
                not_removed.push(*solid_id);
            }
        }
    }
    (removed, not_removed)
}

/// Roll back every transaction past its time limit. The background sweeper's
/// step, on its own so it is tested as it runs.
async fn sweep_expired_transactions(state: &AppState) {
    for (tx, solids) in state.transactions.sweep_expired() {
        let (removed, not_removed) = remove_transaction_solids(state, &solids).await;
        tracing::warn!(
            %tx,
            solids_removed = removed.len(),
            solids_not_removed = not_removed.len(),
            "tx sweeper rolled back an expired transaction"
        );
    }
}

/// Execute a boolean operation on two existing solids, return the
/// tessellated result + the input UUIDs that should be retired from
/// the scene.
///
/// Request:
/// ```json
/// { "operation":  "union|intersection|difference",
///   "object_a":   "<uuid of operand A>",
///   "object_b":   "<uuid of operand B>"
/// }
/// ```
///
/// or, for a union or a difference, many tools at once: `"tools": ["<uuid>",
/// ...]` in place of `object_b`. That is ONE operation (one timeline step,
/// one certificate), whole or nothing. Solids the kernel cannot combine at
/// once are refused as `unsupported` with every solid as it was; the same
/// tools may still go in one call each.
///
/// Response on success matches `create_geometry`, plus a `consumed`
/// list of the operand UUIDs the frontend should drop from its scene.
/// FEEDBACK-AS-DEFAULT (memory feedback-is-default): count OPEN (boundary) and
/// NON-MANIFOLD (3+ triangle) undirected edges directly off an already-built
/// mesh — so a mutating endpoint can report its result's watertightness without
/// re-tessellating or forcing the caller into a second query. Mirrors the
/// kernel's `manifold_report` weld+edge-count, applied to the mesh in hand.
fn mesh_open_nonmanifold(mesh: &geometry_engine::tessellation::TriangleMesh) -> (usize, usize) {
    use std::collections::HashMap;
    const Q: f64 = 1.0e5; // 1e-5 length weld
    let key = |p: &geometry_engine::math::Point3| -> (i64, i64, i64) {
        (
            (p.x * Q).round() as i64,
            (p.y * Q).round() as i64,
            (p.z * Q).round() as i64,
        )
    };
    let mut canon: HashMap<(i64, i64, i64), usize> = HashMap::new();
    let vc: Vec<usize> = mesh
        .vertices
        .iter()
        .enumerate()
        .map(|(i, v)| *canon.entry(key(&v.position)).or_insert(i))
        .collect();
    let mut edge_count: HashMap<(usize, usize), u32> = HashMap::new();
    for t in &mesh.triangles {
        let cs = [vc[t[0] as usize], vc[t[1] as usize], vc[t[2] as usize]];
        for k in 0..3 {
            let (a, b) = (cs[k], cs[(k + 1) % 3]);
            if a == b {
                continue;
            }
            let e = if a < b { (a, b) } else { (b, a) };
            *edge_count.entry(e).or_insert(0) += 1;
        }
    }
    let mut open = 0usize;
    let mut nm = 0usize;
    for &c in edge_count.values() {
        if c == 1 {
            open += 1;
        } else if c >= 3 {
            nm += 1;
        }
    }
    (open, nm)
}

/// FEEDBACK-AS-DEFAULT: the LIGHTWEIGHT perception SEED — B-Rep validity
/// (`validate_solid_scoped`, reported as `brep_valid`), provenance, and world
/// dims (`solid_world_bbox`). The inner core every mutating endpoint embeds.
///
/// It states NO verdict and no edge count: B-Rep validity is ONE conjunct of
/// soundness, not soundness, and an edge count is a measurement. The seed IS
/// returned on its own — [`certified_response`] with `full == false` (the
/// `"fast": true` opt-out) — so every verdict-bearing key is added by the
/// caller from what it actually computed: [`insert_full_certificate`] when the
/// certificate ran, [`insert_certificate_not_run`] when it did not.
///
/// Returns the seed and the B-Rep validity it measured (the reconcile
/// fingerprint's second input).
fn perception_json(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid_id: geometry_engine::primitives::solid::SolidId,
) -> (serde_json::Value, bool) {
    let valid = geometry_engine::primitives::validation::validate_solid_scoped(
        model,
        solid_id,
        geometry_engine::math::Tolerance::default(),
        geometry_engine::primitives::validation::ValidationLevel::Standard,
    )
    .is_valid;
    (perception_seed(model, solid_id, valid), valid)
}

/// The perception seed for a solid whose B-Rep validity is already known
/// (e.g. from a certificate just computed): [`perception_json`] without its
/// own whole-model validation sweep.
fn perception_seed(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid_id: geometry_engine::primitives::solid::SolidId,
    valid: bool,
) -> serde_json::Value {
    let dims = model.solid_world_bbox(solid_id).map(|b| {
        let s = b.size();
        vec![s.x, s.y, s.z]
    });
    // PILLAR 1 — ground-truth provenance on every build response: WHAT operation
    // made this solid and whether it is a designed surface vs a bare primitive
    // stand-in. Cheap O(1) sidecar lookup (no extra tessellation). The full
    // computed certificate is on GET /api/agent/parts/{id}/truth.
    let provenance = model.solid_provenance(solid_id).map(|p| {
        serde_json::json!({
            "created_by": p.created_by.label(),
            "designed":   p.created_by.is_designed(),
            "primitive":  p.created_by.is_primitive(),
            "inputs":     p.inputs,
        })
    });
    let seed = serde_json::json!({
        // B-Rep topology validity, reported explicitly so a caller (and the MCP
        // `import_step` surface) always has the mesh-independent half even on
        // the lightweight seed. When the full certificate runs it is
        // overwritten with the certificate's own `brep_valid` (the same check).
        "brep_valid":        valid,
        "dims":              dims,
        "provenance":        provenance,
    });
    seed
}

/// The FULL-certificate half of a mutating op's perception block: the
/// authoritative `sound` (`is_sound()`), each conjunct under its own name, the
/// certificate's own measured edge counts, and the per-check breakdown under
/// `cert`. `valid` is the seed's B-Rep validity, kept under its historical key
/// on this path only — it rides BESIDE `sound`, which is the verdict.
fn insert_full_certificate(
    map: &mut serde_json::Map<String, serde_json::Value>,
    cert: &geometry_engine::primitives::provenance::ValidityCertificate,
    valid: bool,
) {
    let sound = cert.is_sound();
    map.insert("sound".into(), serde_json::json!(sound));
    map.insert("valid".into(), serde_json::json!(valid));
    map.insert("brep_valid".into(), serde_json::json!(cert.brep_valid));
    map.insert("watertight".into(), serde_json::json!(cert.watertight));
    map.insert("manifold".into(), serde_json::json!(cert.manifold));
    map.insert("oriented".into(), serde_json::json!(cert.oriented));
    map.insert(
        "self_intersection_free".into(),
        serde_json::json!(cert.self_intersection_free),
    );
    // The certificate's OWN measured counts (its certification-chord mesh).
    // These used to come from the seed, which wrote `(0, 0)` for any B-Rep-
    // valid solid without measuring — so a solid the certificate found open
    // reported `open_edges: 0` beside `watertight: false`.
    map.insert("open_edges".into(), serde_json::json!(cert.boundary_edges));
    map.insert(
        "nonmanifold_edges".into(),
        serde_json::json!(cert.nonmanifold_edges),
    );
    let verdict = if sound {
        VERDICT_SOUND
    } else {
        VERDICT_UNSOUND
    };
    map.insert("verdict".into(), serde_json::json!(verdict));
    map.insert("cert".into(), certificate_json(cert));
}

/// The NOT-RUN half: what a `"fast": true` response says instead of a verdict.
///
/// No `sound`, `watertight`, `valid`, `open_edges` or `nonmanifold_edges` key —
/// absent, because nothing computed them (a reader that falls back from `sound`
/// to `valid` finds neither). An explicit `certificate: "not_run"` marker, a
/// verdict string that says no soundness verdict was reached, and the
/// display-mesh counts that WERE measured, under names that say which mesh they
/// were measured on (the coarse live-view tessellation, whose T-junctions are
/// not defects — KNOWN_BUGS #65 / EYE-SOUND).
fn insert_certificate_not_run(
    map: &mut serde_json::Map<String, serde_json::Value>,
    valid: bool,
    mesh: &geometry_engine::tessellation::TriangleMesh,
) {
    let (mesh_open, mesh_nm) = mesh_open_nonmanifold(mesh);
    map.insert("certificate".into(), serde_json::json!(CERTIFICATE_NOT_RUN));
    let verdict = if valid {
        VERDICT_CERT_NOT_RUN
    } else {
        VERDICT_BREP_INVALID_CERT_NOT_RUN
    };
    map.insert("verdict".into(), serde_json::json!(verdict));
    map.insert(
        "display_mesh_open_edges".into(),
        serde_json::json!(mesh_open),
    );
    map.insert(
        "display_mesh_nonmanifold_edges".into(),
        serde_json::json!(mesh_nm),
    );
}

/// Serialize a computed [`ValidityCertificate`](geometry_engine::primitives::provenance::ValidityCertificate)
/// to the same wire shape as `GET /api/agent/parts/{id}/truth`. The single source
/// of truth for cert JSON, so the ambient (mutating-endpoint) and on-demand
/// (truth endpoint) paths can never drift in what they report.
///
/// `sound` here is the FULL verdict (`is_sound()` — brep_valid ∧ watertight ∧
/// manifold ∧ oriented ∧ shells-outward ∧ self-intersection-free ∧ construction-consistent ∧
/// tessellation-clean ∧ mesh-quality-clean ∧ topology-consistent), not the shallow B-Rep-only flag the
/// lightweight perception reports.
pub(crate) fn certificate_json(
    c: &geometry_engine::primitives::provenance::ValidityCertificate,
) -> serde_json::Value {
    let tess = &c.tessellation;
    let mq = &c.mesh_quality;
    let mut cert = serde_json::json!({
        "sound":                   c.is_sound(),
        "brep_valid":              c.brep_valid,
        "watertight":              c.watertight,
        "manifold":                c.manifold,
        "oriented":                c.oriented,
        "self_intersection_free":  c.self_intersection_free,
        "euler_characteristic":    c.euler_characteristic,
        "boundary_edges":          c.boundary_edges,
        "nonmanifold_edges":       c.nonmanifold_edges,
        "inconsistent_directed_edges": c.inconsistent_directed_edges,
        "shells_outward":          c.shells_outward,
        "misoriented_shells": c.misoriented_shells.iter().map(|m| serde_json::json!({
            "shell_id":      m.shell_id,
            "role":          m.role.label(),
            "signed_volume": m.signed_volume,
            "verified":      m.verified,
        })).collect::<Vec<_>>(),
        "construction_consistent": c.construction_consistent.label(),
        "labels_consistent":       c.labels_consistent.label(),
        "tessellation_clean":      tess.clean,
        "tessellation": {
            "clean":                      tess.clean,
            "triangles":                  tess.triangles,
            "degenerate_triangles":       tess.degenerate_triangles,
            "normal_agreement":           tess.normal_agreement,
            "analytic_normal_agreement":  tess.analytic_normal_agreement,
            "inconsistent_facets":        tess.inconsistent_facets,
            "off_surface_facets":         tess.off_surface_facets,
            "worst_face": tess.worst_face.as_ref().map(|w| serde_json::json!({
                "face_id":                   w.face_id,
                "triangles":                 w.triangles,
                "degenerate_triangles":      w.degenerate_triangles,
                "normal_agreement":          w.normal_agreement,
                "analytic_normal_agreement": w.analytic_normal_agreement,
            })),
        },
        "mesh_quality_clean":      mq.clean,
        "mesh_quality": {
            "clean":                    mq.clean,
            "triangles":                mq.triangles,
            "worst_aspect_ratio":       mq.worst_aspect_ratio,
            "min_angle_deg":            mq.min_angle_deg,
            "max_normal_deviation_deg": mq.max_normal_deviation_deg,
            "boundary_crossing_facets": mq.boundary_crossing_facets,
            "worst_face": mq.worst_face.as_ref().map(|w| serde_json::json!({
                "face_id":                   w.face_id,
                "worst_aspect_ratio":        w.worst_aspect_ratio,
                "min_angle_deg":             w.min_angle_deg,
                "max_normal_deviation_deg":  w.max_normal_deviation_deg,
                "boundary_crossing_facets":  w.boundary_crossing_facets,
            })),
        },
        "eyes_consistent":         c.eyes_consistent.label(),
        // TOPOLOGY — the Betti numbers (lumps b0, tunnels b1, voids b2) from
        // the exact B-Rep and from the certification mesh, counted
        // independently. "consistent" | "inconsistent" | "not_run"; either
        // count is null when it could not be taken (`notes` says why).
        "topology_consistent":     c.topology.consistent.label(),
        "topology": {
            "consistent": c.topology.consistent.label(),
            "brep": c.topology.brep.map(|b| serde_json::json!({"b0": b.b0, "b1": b.b1, "b2": b.b2})),
            "mesh": c.topology.mesh.map(|b| serde_json::json!({"b0": b.b0, "b1": b.b1, "b2": b.b2})),
            "notes": c.topology.notes,
        },
        "errors":                  c.errors,
        // FIDELITY WARNINGS (F1) -- never ANDed into `sound`: a fan of narrow
        // planar faces tangent to one cylinder is a polyline/STEP faceting
        // standing in for a round. Each names its faces, axis and radius.
        "fidelity_warnings": c.faceted_curves.iter().map(|f| serde_json::json!({
            "kind":           "faceted_curve",
            "faces":          f.faces,
            "axis_point":     f.axis_point,
            "axis_direction": f.axis_direction,
            "radius":         f.radius,
            "tangent_radius": f.tangent_radius,
            "facet_turn_deg": f.facet_turn_deg,
            "convex":         f.convex,
            "message": format!(
                "{} flat faces stand in for an R{:.4} {} (every {:.2} deg about the axis \
                 through ({:.4}, {:.4}, {:.4})) -- not a true round: rebuild it from an arc \
                 or circle so it can be dimensioned",
                f.faces.len(),
                f.radius,
                if f.convex { "round" } else { "bore" },
                f.facet_turn_deg,
                f.axis_point[0],
                f.axis_point[1],
                f.axis_point[2],
            ),
        })).collect::<Vec<_>>(),
        // MODEL-level debris — faces live in the store but owned by no solid
        // (orphan topology a broken boolean can leave). NOT this part's fault
        // and NOT ANDed into `sound`; surfaced so debris stays visible without
        // poisoning this part's verdict. `0` on a clean model.
        "model_debris_orphan_faces": c.model_debris_orphan_faces,
    });
    stamp_certificate_id(&mut cert);
    cert
}

/// The certificate's id: `sha256:` + the SHA-256 of the certificate's own
/// serialized content (every field above), put on it as `certificate_id`
/// (Blackboard round R, 2026-12-22: "Copy certificate id").
///
/// A CONTENT hash, not an event-scoped id, because a certificate is not always
/// an event: `verify_part` reads `/perception?full=1`, which records nothing,
/// and the ambient certificate on a create reply and the explicit one of the
/// same unchanged solid must be one certificate with one id. A content hash
/// is also checkable -- anyone holding the certificate removes the id,
/// serializes the rest and gets the id back -- so a card whose numbers were
/// changed no longer matches its id. What it names is the content: a solid
/// that certifies to the same content (an untouched part re-verified, or a
/// part moved without changing what was checked) has the same id, and any
/// change to what was checked gives another.
fn stamp_certificate_id(cert: &mut serde_json::Value) {
    use sha2::{Digest, Sha256};
    // `to_vec` of a `Value` cannot fail (string keys, no custom serializers);
    // if it ever did, the certificate goes out without an id -- an absent id,
    // never an invented one.
    let Ok(bytes) = serde_json::to_vec(&*cert) else {
        return;
    };
    let hex: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if let serde_json::Value::Object(map) = cert {
        map.insert(
            "certificate_id".to_string(),
            serde_json::json!(format!("sha256:{hex}")),
        );
    }
}

/// FIDELITY — "is the geometry you asked for the geometry you got?", rendered
/// for the wire.
///
/// The certificate above measures TOPOLOGY. The loft octagon shipped CERTIFIED
/// SOUND carrying a 9.97% volume shortfall because nothing compared the RESULT
/// to the REQUEST; `geometry_engine::queries::fidelity` is that comparison and
/// this is its JSON projection.
///
/// Three properties this shape must keep:
///
/// 1. **`fidelity_ok` is NOT `sound`.** A deviation beyond the band never flips
///    `sound`: the topology of an octagonal frustum genuinely IS closed,
///    manifold and self-intersection-free, and claiming otherwise would swap
///    one false statement for another. The two verdicts sit side by side and
///    disagree when the geometry warrants it.
/// 2. **Numbers travel with the verdict.** `requested` / `measured` /
///    `relative_deviation` ride on every quantity, plus the `method` that
///    produced the measurement, so a caller whose contract is tighter (or
///    looser) than the 2% band can judge for itself instead of re-measuring.
/// 3. **A gap is never a zero, and never a green boolean either.** A quantity
///    that could not be measured appears in `gaps` with a stated reason.
///    Emitting `requested: 7, measured: 0` for "not measured" would read as a
///    catastrophic defect — a louder lie than the silence it replaced. And when
///    NOTHING was measured, the `fidelity_ok` KEY IS OMITTED rather than set
///    `true`: a thin client that keys off the boolean and never reads
///    `quantities` would otherwise be handed a pass over an unmeasured
///    quantity, which is the "certified sound at 9.97%" pattern this block
///    exists to end. Absence forces the reader to meet `gaps`.
/// 4. **The deviation carries its SIGN.** `signed_relative_deviation` is
///    negative when the kernel built LESS than was asked for (the octagon
///    class — an inscribed polygon where a curve was requested) and positive
///    when it built more (typically a smooth interpolation running outside a
///    coarsely-sampled request). Same magnitude, different diagnosis; a caller
///    that only sees the magnitude cannot tell them apart.
///
/// `serde_json::to_value` on the plain-`f64`/`String` report cannot fail for any
/// value the fidelity module can produce; the `Err` arm is handled and logged
/// (never `unwrap`ped) so a future field that broke that invariant would be
/// loud rather than a quietly-omitted disclosure — the same discipline the
/// durability disclosure in `certified_response` uses.
pub(crate) fn fidelity_json(
    report: &geometry_engine::queries::fidelity::FidelityReport,
) -> serde_json::Value {
    let quantities = match serde_json::to_value(&report.quantities) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(
                target: "fidelity",
                error = %e,
                "fidelity: measured quantities failed to serialize — disclosure DEGRADED \
                 (this should be unreachable for FidelityQuantity)"
            );
            serde_json::Value::Array(vec![])
        }
    };
    let gaps = match serde_json::to_value(&report.gaps) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(
                target: "fidelity",
                error = %e,
                "fidelity: gaps failed to serialize — disclosure DEGRADED \
                 (this should be unreachable for FidelityGap)"
            );
            serde_json::Value::Array(vec![])
        }
    };
    let mut block = serde_json::Map::new();
    block.insert("op".into(), serde_json::json!(report.op));
    // OMITTED, not `true`, when nothing was measured — see property 3 above.
    if let Some(ok) = report.fidelity_ok() {
        block.insert("fidelity_ok".into(), serde_json::json!(ok));
    }
    block.insert("tolerance".into(), serde_json::json!(report.tolerance));
    block.insert(
        "worst".into(),
        match report.worst() {
            Some(w) => serde_json::json!({
                "name":                      w.name,
                "requested":                 w.requested,
                "measured":                  w.measured,
                "relative_deviation":        w.relative_deviation,
                "signed_relative_deviation": w.signed_relative_deviation,
                "direction": if w.signed_relative_deviation < 0.0 {
                    "built SMALLER than requested"
                } else {
                    "built LARGER than requested"
                },
            }),
            None => serde_json::Value::Null,
        },
    );
    block.insert("quantities".into(), quantities);
    block.insert("gaps".into(), gaps);
    block.insert(
        "note".into(),
        serde_json::json!(
            "fidelity compares the REQUEST to the RESULT; `sound` compares the \
             result to the laws of topology. They are independent verdicts — a \
             fidelity deviation does NOT make a solid unsound, and a sound solid \
             is not thereby the shape that was asked for. When nothing could be \
             measured, `fidelity_ok` is ABSENT and `gaps` says why: there is no \
             verdict to give, and a green one would be the same silent pass this \
             block exists to remove."
        ),
    );
    serde_json::Value::Object(block)
}

/// Insert a fidelity block into a perception object, beside `sound` /
/// `verdict` / `durability` rather than inside `cert`.
///
/// Placed at the same level as the durability disclosure, and for the same
/// reason that comment gives: the certificate block is skipped by
/// `"fast": true`, but a caller who opted out of the expensive topology
/// certificate has NOT opted out of knowing that what it got is not what it
/// asked for. An EMPTY report (nothing measured and nothing to explain) inserts
/// nothing at all, so an op with no measurable requested parameters is
/// byte-for-byte unchanged — absent, never a block of zeros.
fn attach_fidelity(
    perception: &mut serde_json::Value,
    report: &geometry_engine::queries::fidelity::FidelityReport,
) {
    if report.is_empty() {
        return;
    }
    if let serde_json::Value::Object(map) = perception {
        map.insert("fidelity".to_string(), fidelity_json(report));
    }
}

/// The kernel's one-line soundness verdicts, in ONE place.
///
/// Three surfaces quote these: the ambient perception block every mutating
/// endpoint embeds (`certified_response` below), the read-side
/// `GET /api/agent/parts/{id}/perception` (`handlers::agent::part_perception`),
/// and the unsound-base gate's refusal ([`refuse_unsound_base`]).
///
/// They MUST be one string, not three copies, because the MCP client gate
/// (`roshera-mcp/src/gates.ts::liveVerdict`) reads `verdict` off the
/// perception endpoint and interpolates it into ITS refusal. Sharing the
/// constant is what makes the Rust refusal and the TypeScript refusal quote
/// the kernel identically by construction rather than by hand-syncing prose
/// across a language boundary.
pub const VERDICT_SOUND: &str = "SOUND — full kernel certificate clean (closed, manifold, self-intersection-free, mesh-quality-clean)";
/// See [`VERDICT_SOUND`].
pub const VERDICT_UNSOUND: &str = "UNSOUND — full kernel certificate flags a defect (see cert)";
/// The verdict string of a response whose full certificate did NOT run (the
/// `"fast": true` / `?fast=1` opt-out) over a B-Rep-valid solid: it names the
/// absence of a verdict instead of reading as one.
pub const VERDICT_CERT_NOT_RUN: &str = concat!(
    "NO VERDICT — full kernel certificate NOT run (fast opt-out); B-Rep validity ",
    "is one conjunct of soundness, not soundness. Call verify_part for the verdict"
);
/// The not-run verdict over a B-Rep-INVALID solid: the one conjunct that was
/// checked failed, which is stated; the certificate still did not run.
pub const VERDICT_BREP_INVALID_CERT_NOT_RUN: &str = concat!(
    "BROKEN — B-Rep invalid (a real topological defect); full kernel ",
    "certificate NOT run (fast opt-out)"
);
/// Value of the `certificate` marker on a perception block whose full
/// certificate did not run.
pub const CERTIFICATE_NOT_RUN: &str = "not_run";

/// ★ **THE UNSOUND-BASE GATE.** Refuse a mutating operation whose base solid
/// is unsound by the kernel's LIVE verdict.
///
/// # Why this exists in Rust
///
/// Roshera's thesis is that an agent cannot build on a lie. This rule used to
/// live only in `roshera-mcp/src/gates.ts` — TypeScript, in the MCP client —
/// which made it a linter rather than a gate: the same kernel operations are
/// exposed over plain REST, so an agent that spoke REST instead of MCP could
/// stack a fillet, a shell or a boolean onto a solid the kernel had already
/// certified `sound: false`, and every downstream certificate would inherit
/// the defect. By the project's own moat test — *does this survive swapping
/// the host?* — a client-side gate does not even survive swapping the client.
///
/// # Where it sits, and why not a middleware
///
/// One helper, called per handler immediately after the base UUID resolves to
/// a kernel `SolidId` and before any kernel work. A `route_layer` was the
/// obvious alternative and is the wrong shape here: every route names its base
/// with a DIFFERENT field (`object_a`/`object_b`, `object`, `object_uuid`), so
/// a middleware would need body buffering, re-injection, and a per-route field
/// map — more coupling, further from the resolution site, and unable to reuse
/// each handler's own `SolidNotFound` 404. The rule itself lives here exactly
/// once; only the call is per-handler.
///
/// # The three properties it must hold
///
/// 1. **Live, never memoized.** `certify_solid` is consulted on every call.
///    Its per-solid cache is invalidated by the kernel's own mutation seams,
///    so a base repaired by ANY author unblocks the very next request — no
///    restart, no cache flush. This deliberately mirrors `gates.ts`, which
///    lists `unsound_base` in `LIVE_FACT_GATES` and never caches its refusal.
/// 2. **The escape hatch is preserved.** `acknowledge_unsound: true` proceeds.
///    An agent that KNOWINGLY builds on a defect (a boolean used to heal an
///    open shell, a rebuild from a known-good state) is behaving correctly —
///    the defect is doing it unknowingly. Only a literal JSON `true` opens it.
/// 3. **An unresolvable base is not gated.** A `SolidId` with no solid behind
///    it is skipped, so the handler still produces its own precise error —
///    the same call `gates.ts` makes (`partId === null → continue`).
///
/// Takes ALREADY-RESOLVED ids so each handler keeps its own 404 for an unknown
/// UUID. `bases` is every operand the result would inherit from: a boolean
/// passes BOTH, because an unsound TOOL poisons the result exactly as an
/// unsound base does (`gates.ts::BASE_REFS` gates both operands too).
///
/// The write guard is scoped to its own block and dropped before this returns
/// (`certify_solid` needs `&mut`, and every caller goes on to take the write
/// lock again through `bounded_exec`); no guard is ever held across an `.await`.
pub(crate) async fn refuse_unsound_base(
    model_handle: &Arc<RwLock<geometry_engine::primitives::topology_builder::BRepModel>>,
    payload: &serde_json::Value,
    operation: &str,
    bases: &[geometry_engine::primitives::solid::SolidId],
) -> Result<(), error_catalog::ApiError> {
    // The documented bypass. `as_bool() == Some(true)` and not a truthiness
    // test: a string "true", a 1, or a missing field must NOT open the gate.
    if payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(());
    }

    let offender = {
        let mut model = model_handle.write().await;
        let mut found = None;
        for &solid_id in bases {
            // Unresolvable → not our refusal to make; the handler fails loudly.
            if model.solids.get(solid_id).is_none() {
                continue;
            }
            if !model.certify_solid(solid_id).is_sound() {
                found = Some(solid_id);
                break;
            }
        }
        found
    }; // write guard dropped here, before the `.await`-free return below

    match offender {
        Some(solid_id) => Err(error_catalog::ApiError::unsound_base(
            operation,
            solid_id,
            VERDICT_UNSOUND,
        )),
        None => Ok(()),
    }
}

/// THE CHOKEPOINT (AMBIENT VERIFICATION). The perception block every mutating
/// endpoint embeds in its response.
///
/// SOUNDNESS CONTRACT — the verdict must NEVER claim `sound: true` it has not
/// actually verified. This runs SYNCHRONOUSLY, under the model write lock, on
/// EVERY create/loft/boolean/etc., so it must be both TRUSTWORTHY and FAST.
///
/// We run the FULL kernel certificate (`certify_solid` → `is_sound()`:
/// brep_valid ∧ watertight ∧ manifold ∧ oriented ∧ self-intersection-free ∧
/// construction-consistent ∧ tessellation-clean ∧ mesh-quality-clean) on this
/// path. Historically the O(n²) self-intersection pass dominated op latency, so
/// it (and the rest of the cert) was pulled off the hot path — but that left the
/// ambient verdict reporting `sound: true` from only the cheap O(n) checks
/// (brep_valid + display-mesh watertight), so a self-intersecting / non-
/// watertight solid was reported sound on every build. That defeats the moat: a
/// verdict that asserts soundness it never checked.
///
/// The fix is to make the full check FAST, not to drop it:
/// `harness::self_intersection::mesh_self_intersects` now uses a uniform
/// spatial-hash grid (≈O(n) broad phase) over an AUDIT-quality (segment-capped)
/// mesh, so even a ≥20k-triangle part certifies well under a second. The cert is
/// memoised per solid (`BRepModel::certify_solid` caches; the op that produced
/// this solid invalidated the cache), so a repeated call on an unmutated solid
/// is free. `certificate_json` carries the per-check breakdown so a caller can
/// see exactly WHAT was verified.
///
/// `full` is `true` unless the body opted out with `"fast": true`
/// ([`body_verify_flag`]). When `true`, the top-level `sound`/`watertight`/
/// `verdict` are the full-certificate answer and `cert` carries the breakdown.
/// When `false`, the certificate did NOT run and the block carries NO verdict
/// key at all — `certificate: "not_run"`, `brep_valid`, a verdict string that
/// says no verdict was reached, and display-mesh counts under their own names
/// ([`insert_certificate_not_run`]). It never states `sound` from B-Rep
/// validity alone.
///
/// Takes `&mut model` because `certify_solid` warms the per-face centroid cache
/// (D4 label selectors) and `calculate_solid_volume` warms the mass-props cache;
/// the geometry itself is never mutated.
///
/// After the response is built, it spawns the ADVISORY dual-eye reconcile OFF
/// this write lock (`reconcile_task::spawn_reconcile`): the worker deep-copies
/// the model under a brief read lock — waiting microseconds for THIS caller's
/// write guard to drop — then renders/certifies lock-free. `model_arc` is the
/// ACTIVE model handle (may be a branch model, not `state.model`).
///
/// `durability` is the document-level disclosure (`durability::disclosure`,
/// read by the caller BEFORE this sync function runs — `AppState.durability_status`
/// is a `tokio::sync::RwLock` and this function cannot `.await`). `None` in the
/// common case (off/empty/active) leaves the response byte-for-byte unchanged;
/// `Some` carries the full `Quarantined` variant, inserted under the same
/// `"durability"` key `part_perception`/`get_history` already use, so a
/// `create_box`/`boolean`/`fillet_edges` response on a quarantined document
/// discloses the break instead of answering as if the document were whole.
fn certified_response(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    model_arc: &reconcile_task::ModelHandle,
    state: &AppState,
    solid_id: geometry_engine::primitives::solid::SolidId,
    mesh: &geometry_engine::tessellation::TriangleMesh,
    full: bool,
    durability: Option<durability::DurabilityStatus>,
) -> serde_json::Value {
    certified_response_given(
        model, model_arc, state, solid_id, mesh, full, durability, None,
    )
}

/// [`certified_response`] for a caller that already knows the solid's B-Rep
/// validity (`known_brep_valid`), so the seed skips its own whole-model
/// validation sweep. The batch import path passes its certificate's
/// `brep_valid` — the same check the seed would run.
#[allow(clippy::too_many_arguments)]
fn certified_response_given(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    model_arc: &reconcile_task::ModelHandle,
    state: &AppState,
    solid_id: geometry_engine::primitives::solid::SolidId,
    mesh: &geometry_engine::tessellation::TriangleMesh,
    full: bool,
    durability: Option<durability::DurabilityStatus>,
    known_brep_valid: Option<bool>,
) -> serde_json::Value {
    // VALIDATE ONCE (speed round, 2026-12-06): with the full certificate on
    // (the default), certify FIRST and hand its `brep_valid` — the same
    // `validate_solid_scoped` Standard verdict `perception_json` would
    // compute — to the seed, instead of validating the solid twice per
    // response. The certificate is memoised on the solid, so this is the
    // same work the block below used to do, moved up. (The certificate
    // validates at `model.tolerance`, which no production path changes from
    // the `Tolerance::default()` `perception_json` and `GET /perception`'s
    // fingerprint use, so the reconcile cache key is unchanged.)
    let cert = full.then(|| model.certify_solid(solid_id));
    let known_brep_valid = known_brep_valid.or_else(|| cert.as_ref().map(|c| c.brep_valid));
    let (mut base, valid) = match known_brep_valid {
        Some(valid) => (perception_seed(model, solid_id, valid), valid),
        None => perception_json(model, solid_id),
    };

    // CHEAP structural facts (O(n)): the agent's fast "what is this" signal.
    // `calculate_solid_volume` hits the per-solid mass-props cache; `face_count`
    // is an outer-shell length read.
    let volume = model.calculate_solid_volume(solid_id);
    let face_count = model.solid_outer_face_count(solid_id);
    if let serde_json::Value::Object(map) = &mut base {
        map.insert("volume".into(), serde_json::json!(volume));
        map.insert("face_count".into(), serde_json::json!(face_count));
    }

    // Reconcile cache key — derived from cheap, mesh-render-INDEPENDENT structural
    // facts so both this write path and the read path (perception endpoint) can
    // reproduce the same key without re-tessellating or running certify_solid.
    // Fields: see `perception_fingerprint` doc comment for the exact sequence
    // Task 9 must match.
    let fingerprint = perception_fingerprint(
        solid_id,
        valid,
        face_count.unwrap_or(0) as u64,
        volume.unwrap_or(0.0),
    );

    // FULL CERTIFICATE — DEFAULT on every mutating op response. `certify_solid`
    // uses a COARSE internal tessellation (manifold @ chord 0.1, self-intersection
    // @ chord 0.5) and is MEMOIZED per solid (repeat calls on an unmutated solid
    // are O(1) cache hits). The previously measured ~44 ms ceiling on a 19.8k-tri
    // part (release) is acceptable on the hot path; the O(n) spatial-hash
    // self-intersection pass no longer hangs. Callers that genuinely need lower
    // latency opt OUT via `"fast": true` in the request body, which skips this
    // block: the response then carries the seed plus an explicit NOT-RUN
    // marker and NO verdict key (see `insert_certificate_not_run`).
    if let Some(cert) = &cert {
        if let serde_json::Value::Object(map) = &mut base {
            insert_full_certificate(map, cert, valid);
        }
    } else if let serde_json::Value::Object(map) = &mut base {
        insert_certificate_not_run(map, valid, mesh);
    }

    // Document-level durability disclosure — BESIDE the part-level `sound`/
    // `verdict` above, never rewriting them (those stay true statements about
    // THIS solid; a quarantine is a fact about the whole document). Inserted
    // unconditionally of `full`: the `fast: true` opt-out skips the expensive
    // certificate block above, not the cheap disclosure — an agent that opts
    // out of the certificate has not opted out of knowing its document is
    // incomplete. `None` (the common case) leaves `base` byte-for-byte
    // unchanged; `Some` serializes the exact `DurabilityStatus::Quarantined`
    // variant `part_perception` discloses on `GET /perception`.
    if let Some(status) = durability {
        if let serde_json::Value::Object(map) = &mut base {
            // `DurabilityStatus` serializes losslessly (String/u64/usize
            // fields only — no NaN floats, no non-string map keys), so this
            // cannot fail for any value `quarantine_disclosure` can produce.
            // The `Err` arm is unreachable in practice; it is handled (not
            // `unwrap`ped) and logged rather than silently dropped, so a
            // future change to `DurabilityStatus` that broke this invariant
            // would be loud, never a quietly-omitted disclosure.
            match serde_json::to_value(&status) {
                Ok(value) => {
                    map.insert("durability".to_string(), value);
                }
                Err(e) => {
                    tracing::error!(
                        target: "durability",
                        error = %e,
                        "durability: quarantine status failed to serialize — \
                         disclosure OMITTED from a mutating-op response \
                         (this should be unreachable for DurabilityStatus)"
                    );
                }
            }
        }
    }

    // Recording disclosure — operations an EARLIER request's `record()`
    // accepted that were then lost (refused append: their branch was
    // retired; refused persist: in memory only). A mutating REST op does not
    // flush, so without this the loss reached no caller at all — only a log
    // line. Taken here (each loss is reported once) and only when non-empty,
    // so the common response is byte-for-byte unchanged. THIS op's own
    // record is usually still queued; if it is lost, a later response (or
    // the next flushing route) reports it.
    if let serde_json::Value::Object(map) = &mut base {
        let lost = state.timeline_recorder.take_failures();
        if !lost.is_empty() {
            map.insert(
                "recording_failures".to_string(),
                serde_json::json!(lost.failures),
            );
            if lost.unlisted > 0 {
                map.insert(
                    "recording_failures_unlisted".to_string(),
                    serde_json::json!(lost.unlisted),
                );
            }
        }
    }

    // What this operation changed, by persistent id: faces and solids
    // created, deleted and modified since this model's previous mutating
    // response (`change_ledger`). Lets the agent act on the faces it just
    // made without re-querying; `baseline: false` on a model's first report.
    if let serde_json::Value::Object(map) = &mut base {
        let delta = change_ledger::report(model_arc, model);
        match serde_json::to_value(&delta) {
            Ok(value) => {
                map.insert("changes".to_string(), value);
            }
            Err(e) => {
                tracing::error!(error = %e, "change set failed to serialize; omitted");
            }
        }
    }

    // The part graph's delta, on a part with a target (part_graph): the
    // nodes whose status changed, measured on this result, progress, what is
    // ready next and what is unplanned. Absent on a part with no target.
    if let serde_json::Value::Object(map) = &mut base {
        part_graph::attach_delta(state, model, solid_id, 0, map);
    }

    // Advisory dual-eye reconcile, OFF this write lock (fire-and-forget; skips
    // if already cached/in-flight or the concurrency cap is reached).
    reconcile_task::spawn_reconcile(
        model_arc.clone(),
        state.reconcile_cache.clone(),
        state.reconcile_inflight.clone(),
        state.reconcile_limiter.clone(),
        solid_id,
        fingerprint,
    );

    base
}

/// Stable, mesh-render-independent reconcile cache key.
///
/// Hashes a FIXED tuple of cheap, structural fields in this EXACT order.
/// Task 9's read path (`part_perception` / `GET …/perception`) must call this
/// function with the same arguments — derived identically from the cheap O(n)
/// per-solid verdicts — so the lookup always hits the cached report:
///
///   1. `solid_id: u32`
///   2. `brep_valid: bool`  — `validate_solid_scoped(…, Standard).is_valid`
///   3. `face_count: u64`   — `solid_outer_face_count(solid_id).unwrap_or(0) as u64`
///   4. `volume_scaled: i64` — `(volume.unwrap_or(0.0) * 1_000_000.0).round() as i64`
///
/// Fields intentionally OMITTED (unavailable without a tessellation render or
/// the expensive `certify_solid` pass):
///   - `boundary_edges`, `nonmanifold_edges`: depend on the display mesh quality;
///     the write and read paths would use different tessellations → omitted to
///     keep the key reproducible.
///   - `watertight`, `manifold`, `oriented`, `self_intersection_free`,
///     `euler_characteristic`: require `certify_solid` (O(n²) on the hot path).
///
/// NOT the full-cert hash (`perception_fingerprint`), which requires the expensive
/// per-mesh self-intersection scan that is off the interactive hot path.
pub(crate) fn perception_fingerprint(
    solid_id: u32,
    brep_valid: bool,
    face_count: u64,
    volume: f64,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    solid_id.hash(&mut h);
    brep_valid.hash(&mut h);
    face_count.hash(&mut h);
    let volume_scaled = (volume * 1_000_000.0).round() as i64;
    volume_scaled.hash(&mut h);
    h.finish()
}

/// Determine whether the full certificate should run for this request body.
///
/// DEFAULT (absent / `"fast": false`) → `true` (full cert runs on every mutating
/// op response). Callers opt OUT via `"fast": true` / `"fast": 1` / `"fast": "1"`,
/// which returns `false` — only the lightweight perception block is emitted.
///
/// The historical `"verify": true` flag is still accepted as an explicit no-op
/// confirmation (the full cert already runs by default), so older callers that
/// sent `"verify": true` continue to receive the full cert without error.
fn body_verify_flag(payload: &serde_json::Value) -> bool {
    let truthy = |v: &serde_json::Value| match v {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        serde_json::Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    };
    // `"fast": true` is the OPT-OUT; everything else (absent, false, "0") keeps
    // the full cert on (return true).
    !payload.get("fast").map(truthy).unwrap_or(false)
}

/// POST /api/assembly/verify — certify a kinematic assembly declared over the
/// LIVE kernel parts. The agent works in part UUIDs + instance ids; the server
/// tessellates each part into the assembly mesh, runs the kinematic certificate
/// (grounding · mate-consistency · DOF · static interference · swept clearance),
/// and returns the verdict. Body:
/// ```json
/// { "ground": <u32>,
///   "parts": [{ "object": "<uuid>", "instance_id": <u32>,
///               "translation": [x,y,z], "rotation": [x,y,z,w] }],
///   "mates": [ <Mate> ... ], "mechanisms": [ <Mechanism> ... ], "epsilon": <f64> }
/// ```
async fn assembly_verify(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use assembly_engine::{Assembly, Instance, InstanceId, Mate, Mechanism, Mesh};
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

    let ground = payload
        .get("ground")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| ApiError::missing_field("ground"))? as u32;
    let parts = payload
        .get("parts")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::missing_field("parts"))?;

    let mut assembly = Assembly::new(InstanceId(ground));
    {
        // Tessellation is read-only; hold the read lock for all parts.
        let model = model_handle.read().await;
        for part in parts {
            let uuid_s = part
                .get("object")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ApiError::missing_field("parts[].object"))?;
            let uuid = Uuid::parse_str(uuid_s).map_err(|_| {
                ApiError::new(ErrorCode::InvalidParameter, format!("bad uuid: {uuid_s}"))
            })?;
            let solid_id = state.get_local_id(&uuid).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("no kernel solid registered for {uuid}"),
                )
            })?;
            let instance_id = part
                .get("instance_id")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| ApiError::missing_field("parts[].instance_id"))?
                as u32;

            let solid = model.solids.get(solid_id).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("kernel solid for {uuid} missing from the model"),
                )
            })?;
            let tri = tessellate_solid(solid, &model, &TessellationParams::default());
            let mesh = Mesh {
                vertices: tri
                    .vertices
                    .iter()
                    .map(|v| [v.position.x, v.position.y, v.position.z])
                    .collect(),
                triangles: tri.triangles.clone(),
            };
            let mut instance =
                Instance::new(InstanceId(instance_id), format!("part_{instance_id}"), mesh);
            if let Some(t) = part.get("translation").and_then(|v| v.as_array()) {
                for (k, slot) in instance.translation.iter_mut().enumerate() {
                    if let Some(x) = t.get(k).and_then(|v| v.as_f64()) {
                        *slot = x;
                    }
                }
            }
            if let Some(r) = part.get("rotation").and_then(|v| v.as_array()) {
                for (k, slot) in instance.rotation.iter_mut().enumerate() {
                    if let Some(x) = r.get(k).and_then(|v| v.as_f64()) {
                        *slot = x;
                    }
                }
            }
            assembly.add_instance(instance);
        }
        // model read guard drops here
    }

    // Mates + mechanisms deserialize directly off the assembly-engine serde types.
    if let Some(v) = payload.get("mates") {
        let mates: Vec<Mate> = serde_json::from_value(v.clone())
            .map_err(|e| ApiError::new(ErrorCode::InvalidParameter, format!("mates: {e}")))?;
        for mate in mates {
            assembly.add_mate(mate);
        }
    }
    let mechanisms: Vec<Mechanism> = match payload.get("mechanisms") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| ApiError::new(ErrorCode::InvalidParameter, format!("mechanisms: {e}")))?,
        None => Vec::new(),
    };
    // ε honesty (Slice 4, spec §2.5/§3.5): the collision dimensions run
    // at max(kernel floor, request) — the floor is derived from the
    // ACTUAL tessellation parameters used above (each mesh deviates
    // ≤ chord_tolerance from its true surface). The old
    // default-to-0.0 lie is dead; a caller may only RAISE ε, and the
    // certificate records the resolved EpsilonFact.
    let requested_epsilon = payload.get("epsilon").and_then(|v| v.as_f64());
    let cert = assembly.certify_v2(
        &mechanisms,
        assembly_engine::EpsilonSpec {
            kernel_floor: assembly_mates::kernel_epsilon_floor(&TessellationParams::default()),
            requested: requested_epsilon,
        },
    );
    let grounding = assembly.grounding_report();
    // Where the constraint solve actually PLACES each part: the fixed ground
    // instance stays put, every other part is positioned by its mates relative
    // to it. This is the assembly being SOLVED, not merely checked.
    let (solve_report, solved) = assembly.solved_poses();
    let verdict = if cert.is_sound() {
        "SOUND — the assembly goes together and moves without collision"
    } else {
        "NOT SOUND — a certificate dimension failed (see floating / mates / interference / clearance)"
    };

    Ok(Json(serde_json::json!({
        "is_sound": cert.is_sound(),
        "certificate": serde_json::to_value(&cert).unwrap_or(serde_json::Value::Null),
        "floating_instances": grounding.floating.iter().map(|i| i.0).collect::<Vec<_>>(),
        "solve": {
            "converged": solve_report.converged,
            "iterations": solve_report.iterations,
            "residual_norm": solve_report.final_residual_norm,
        },
        "solved_poses": serde_json::to_value(&solved).unwrap_or(serde_json::Value::Null),
        "verdict": verdict,
    })))
}

type BooleanBuilt = (
    geometry_engine::primitives::solid::SolidId,
    geometry_engine::tessellation::TriangleMesh,
    u64,
);

/// Most tools one boolean request takes, as the agent tool `boolean_many`.
const BOOLEAN_TOOLS_MAX: usize = 64;

/// The `tools` of a boolean request that names many.
fn boolean_tools(
    payload: &serde_json::Value,
    operation: geometry_engine::operations::boolean::BooleanOp,
) -> Result<Vec<Uuid>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    let refused = |why: String| ApiError::new(ErrorCode::InvalidParameter, why);
    if payload.get("object_b").is_some() {
        return Err(refused(
            "give 'object_b' (one tool) or 'tools' (many), not both".to_string(),
        ));
    }
    if operation == geometry_engine::operations::boolean::BooleanOp::Intersection {
        return Err(refused(
            "'tools' takes a union or a difference; an intersection takes 'object_b'".to_string(),
        ));
    }
    let named = payload
        .get("tools")
        .and_then(|v| v.as_array())
        .filter(|t| !t.is_empty() && t.len() <= BOOLEAN_TOOLS_MAX)
        .ok_or_else(|| {
            refused(format!(
                "'tools' must be an array of 1 to {BOOLEAN_TOOLS_MAX} UUIDs"
            ))
        })?;
    named
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| refused(format!("'tools' holds {v}, which is not a valid UUID")))
        })
        .collect()
}

/// `target` with every solid of `tools` joined to it or cut from it, as one
/// kernel operation.
fn kernel_boolean_many(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    target: geometry_engine::primitives::solid::SolidId,
    tools: &[geometry_engine::primitives::solid::SolidId],
    operation: geometry_engine::operations::boolean::BooleanOp,
    options: geometry_engine::operations::boolean::BooleanOptions,
) -> Result<geometry_engine::primitives::solid::SolidId, GeneralBooleanError> {
    use geometry_engine::operations::boolean_general::{difference_all, union_all};
    match operation {
        geometry_engine::operations::boolean::BooleanOp::Difference => {
            difference_all(model, target, tools, options)
        }
        _ => {
            let solids: Vec<_> = std::iter::once(target)
                .chain(tools.iter().copied())
                .collect();
            union_all(model, &solids, options)
        }
    }
}

/// A boolean of many tools the kernel refused: nothing changed, and the same
/// tools may still go one at a time.
fn many_refused(e: &GeneralBooleanError) -> error_catalog::ApiError {
    error_catalog::ApiError::new(
        error_catalog::ErrorCode::Unsupported,
        format!("the tools were not applied at once: {e}"),
    )
    .with_hint("Nothing changed. Apply the tools one call each, with 'object_b'.".to_string())
}

async fn boolean_operation(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::boolean::{
        boolean_operation as kernel_boolean, BooleanOp, BooleanOptions,
    };
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
    use std::time::Instant;

    let op_str = payload
        .get("operation")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("operation"))?
        .to_lowercase();
    let operation = match op_str.as_str() {
        "union" | "add" => BooleanOp::Union,
        "intersection" | "intersect" => BooleanOp::Intersection,
        "difference" | "subtract" | "minus" => BooleanOp::Difference,
        other => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "unknown boolean operation '{other}' — expected one of \
                     union|intersection|difference"
                ),
            ));
        }
    };

    let parse_uuid_field = |key: &str| -> Result<Uuid, ApiError> {
        let s = payload
            .get(key)
            .and_then(|v| v.as_str())
            .ok_or_else(|| ApiError::missing_field(key))?;
        Uuid::parse_str(s).map_err(|_| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{key}' is not a valid UUID: {s}"),
            )
        })
    };
    let uuid_a = parse_uuid_field("object_a")?;
    // One tool (`object_b`), or many in one operation (`tools`).
    let many = payload.get("tools").is_some();
    let tool_uuids: Vec<Uuid> = if many {
        boolean_tools(&payload, operation)?
    } else {
        vec![parse_uuid_field("object_b")?]
    };

    // The id-mapping is the bridge between the public UUID surface and
    // the kernel's u32 solid IDs. A missing entry means the client
    // referenced a solid that was never created (or has been removed).
    // Surface that as a 404 SolidNotFound so agents can disambiguate
    // "you sent garbage" from "the server forgot".
    let solid_a = state.get_local_id(&uuid_a).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object_a={uuid_a}"),
        )
    })?;
    let tool_field = if many { "tools" } else { "object_b" };
    let mut operands = vec![solid_a];
    for uuid in &tool_uuids {
        let solid = state.get_local_id(uuid).ok_or_else(|| {
            ApiError::new(
                ErrorCode::SolidNotFound,
                format!("no kernel solid registered for {tool_field}={uuid}"),
            )
        })?;
        if operands.contains(&solid) {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                if many {
                    format!("'tools' names {uuid} twice, or names object_a")
                } else {
                    "object_a and object_b refer to the same kernel solid".to_string()
                },
            ));
        }
        operands.push(solid);
    }
    let tool_solids: Vec<_> = operands.iter().copied().skip(1).collect();

    // ★ UNSOUND-BASE GATE. Every operand: the result inherits from each, so
    // an unsound TOOL poisons it exactly as an unsound base does.
    refuse_unsound_base(&model_handle, &payload, "boolean", &operands).await?;

    // The escape argument, read exactly as `refuse_unsound_base` reads it.
    // Captured here (not inside the `spawn_blocking` closure below) so it
    // can be `move`d into that closure as a plain `bool` — the closure runs
    // on a different OS thread, off this request's task, so a task-local
    // scoped OUT HERE would not be visible inside it; see the `sync_scope`
    // call inside the closure, which re-enters the scope on the thread that
    // actually runs the kernel call.
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    // Task #41 — BOUNDED execution. The kernel boolean runs arbitrary
    // corefinement and has spun >120 s under the write lock on a
    // thin-wall coincident-throat union, pinning the whole instance. Route
    // it through the bounded executor: the op runs on a deep CLONE off the
    // write lock inside `spawn_blocking` under a per-class time budget; on
    // overrun the request returns `504 op_timeout` promptly, the live model
    // is untouched, and the write lock stays free. On success the mutated
    // clone is swapped into the live model under a brief write lock, and the
    // id-mapping flip runs in the `commit` hook UNDER THAT SAME GUARD so the
    // {kernel mutation, UUID remap} pair is still observed atomically (a cut
    // is a feature ON operand A: A's UUID re-points at the result, the tools'
    // mappings are dropped). The base operand's kernel name is captured and
    // re-applied inside the op closure — on the clone — BEFORE the swap, so
    // the result inherits A's name instead of the generated "Difference N"
    // label (which would rename the part on reload).
    let state_for_commit = state.clone();
    let cut_uuids = tool_uuids.clone();
    let cut_solids = tool_solids.clone();
    let (result_solid_id, tri_mesh, tessellation_ms) = bounded_exec::bounded_model_op(
        Arc::clone(&model_handle),
        bounded_exec::OpClass::Boolean,
        state.op_budgets,
        operands,
        // A2: the result is certified on the clone; an unsound one is
        // refused (422 result_invalid, failing checks named) and never
        // swapped in, unless the caller sent `acknowledge_unsound: true`.
        bounded_exec::ResultGate::certify("boolean", ack_unsound, |built: &BooleanBuilt| {
            vec![built.0]
        }),
        move |model| {
            let base_kernel_name = model.solids.get(solid_a).and_then(|s| s.name.clone());
            // Re-enter the `ACK_UNSOUND_OVERRIDE` scope HERE, on the
            // `spawn_blocking` thread that actually runs the kernel call —
            // see the doc comment where `ack_unsound` was captured above.
            // Product policy (task #34): at the API surface a difference
            // that removes nothing is a caller positioning error, not a
            // silent no-op. Opt into the typed DisjointDifference refusal
            // so a bore-miss surfaces `boolean_disjoint` (mapped below).
            // The kernel primitive itself stays honest math (A∖B = A for
            // disjoint B) for direct callers via the default options.
            let options = BooleanOptions {
                refuse_disjoint_difference: true,
                ..BooleanOptions::default()
            };
            // Honesty gate: a difference whose tool never touches the
            // target is a caller positioning error, not a kernel fault —
            // surface the typed refusal (400, non-retryable) instead of
            // the generic 500 kernel_error. Every operand is rolled
            // back intact (on the clone) and keeps its UUID mapping —
            // the live model was never touched.
            let missed = |tool: Uuid| {
                ApiError::new(
                    ErrorCode::BooleanDisjoint,
                    format!(
                        "difference removed nothing: tool {tool} does not \
                         intersect target {uuid_a} — the cut misses the part \
                         entirely, so no hole was drilled"
                    ),
                )
                .with_hint(
                    "Re-position the tool so it overlaps the target (check the \
                     pattern center / axis against the part's actual location), \
                     then retry."
                        .to_string(),
                )
                .with_details(serde_json::json!({
                    "object_a": uuid_a.to_string(),
                    "object_b": tool.to_string(),
                }))
            };
            let id = timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE.sync_scope(
                ack_unsound,
                || match (many, cut_solids.as_slice(), cut_uuids.as_slice()) {
                    (false, &[solid_b], &[uuid_b]) => {
                        kernel_boolean(model, solid_a, solid_b, operation, options).map_err(|e| {
                            match e {
                                geometry_engine::operations::OperationError::DisjointDifference => {
                                    missed(uuid_b)
                                }
                                other => ApiError::from(other),
                            }
                        })
                    }
                    _ => kernel_boolean_many(model, solid_a, &cut_solids, operation, options)
                        .map_err(|e| match e {
                            GeneralBooleanError::DisjointTool { tool } => cut_solids
                                .iter()
                                .position(|&s| s == tool)
                                .and_then(|i| cut_uuids.get(i))
                                .map_or_else(|| many_refused(&e), |&uuid| missed(uuid)),
                            e => many_refused(&e),
                        }),
                },
            )?;
            if let (Some(name), Some(result)) = (base_kernel_name, model.solids.get_mut(id)) {
                result.name = Some(name);
            }
            // Meshed here, on the copy: a result with no display mesh is
            // refused before it lands, not after.
            let (mesh, tessellation_ms) = atomic_op::display_mesh(model, id)?;
            Ok((id, mesh, tessellation_ms))
        },
        // Runs under the swap write guard, atomic with the model swap:
        // the tools are consumed → their mappings are dropped; operand A persists
        // as the result → its UUID is re-pointed at the new solid. Done
        // outside the lock, a window opened where `uuid_a` still resolved to
        // the just-deleted `solid_a`, so a concurrent UUID-addressed request
        // (e.g. rename_part_by_uuid) 404'd SolidNotFound against a part that
        // is live before and after.
        |built: &BooleanBuilt| {
            for uuid in &tool_uuids {
                state_for_commit.unregister_id_mapping(uuid);
            }
            state_for_commit.unregister_id_mapping(&uuid_a);
            state_for_commit.register_id_mapping_in(&model_handle, uuid_a, built.0);
        },
    )
    .await?;

    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Tombstone the consumed `(kernel_id → uuid)` bindings against the
    // boolean event the kernel just recorded. If the user later rolls
    // the session back past this point with Ctrl-Z,
    // `replay_session_to_model` consults this table and restores
    // `uuid_a` / the tools' UUIDs against the resurrected kernel solids
    // instead of minting fresh v4 UUIDs. Without this slice the
    // operands reappear under new identities and lose selection /
    // outliner placement / AI references.
    if let Some(event_id) = handlers::timeline::latest_event_id_on_active_branch(&state).await {
        state.tombstone_consumed_uuids(
            event_id,
            std::iter::once((solid_a, uuid_a))
                .chain(tool_solids.iter().copied().zip(tool_uuids.iter().copied())),
        );
    }

    // The tools are consumed and gone; operand A (the base)
    // PERSISTS as the result and keeps its UUID so the part retains its
    // identity, name, selection and outliner place across the feature —
    // a cut/boss/blend is a feature ON the part, not a brand-new part.
    // The id-mapping was already flipped under the model write lock above
    // (unregister the tools, remap uuid_a → result) to keep it atomic with
    // the kernel mutation; only the display bindings are derived here.
    let result_uuid = uuid_a;
    let result_id_str = result_uuid.to_string();

    let op_label = match operation {
        BooleanOp::Union => "union",
        BooleanOp::Intersection => "intersection",
        BooleanOp::Difference => "difference",
    };
    let display_name = format!("{} {}", capitalize(op_label), result_solid_id);
    let parameters = serde_json::json!({ "operation": op_label });

    // The tools are removed; operand A is upserted in place (same UUID) so the
    // base part keeps its identity and name across the feature.
    for uuid in &tool_uuids {
        broadcast_object_deleted(&uuid.to_string());
    }
    broadcast_object_created(
        &result_id_str,
        &display_name,
        result_solid_id,
        op_label,
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // Feedback-as-default: the boolean reports its OWN validity — watertight +
    // valid + dims — so a caller learns whether the result is sound from the
    // operation itself, no second query. open/nonmanifold are read off the mesh
    // we already tessellated (no extra work); valid + dims from the kernel.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "consumed": tool_uuids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "object": {
            "id":         result_id_str,
            "name":       display_name,
            "objectType": op_label,
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":   tri_mesh.vertices.len(),
            "triangle_count": tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// A shell request, read once: commit and the preview run the same plan
/// through [`shell_apply`].
struct ShellPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    thickness: f64,
    faces_to_remove: Vec<geometry_engine::primitives::face::FaceId>,
}
/// Read a shell request into its plan (every wire-shape check).
fn shell_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<ShellPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::face::FaceId;

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    let thickness = payload
        .get("thickness")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("thickness"))?;
    if !thickness.is_finite() || thickness.abs() < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'thickness' must be a non-zero finite number, got {thickness}"),
        ));
    }

    // `faces_to_remove` is optional — an empty list yields a fully closed
    // hollow solid (useful for material-property analysis but rarely the
    // user intent). Validate every entry is a non-negative integer that
    // fits in u32; surface garbage early as 400 rather than letting it
    // reach the kernel as an out-of-range FaceId.
    let mut faces_to_remove: Vec<FaceId> = Vec::new();
    if let Some(arr) = payload.get("faces_to_remove") {
        let list = arr.as_array().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                "'faces_to_remove' must be a JSON array of face ids".to_string(),
            )
        })?;
        for (i, item) in list.iter().enumerate() {
            let n = item.as_u64().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'faces_to_remove[{i}]' must be a non-negative integer, got {item}"),
                )
            })?;
            if n > u32::MAX as u64 {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'faces_to_remove[{i}]'={n} exceeds u32::MAX"),
                ));
            }
            faces_to_remove.push(n as FaceId);
        }
    }

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(ShellPlan {
        object_uuid,
        solid_id,
        thickness,
        faces_to_remove,
    })
}

/// Run a shell plan on `model`: the kernel call only. Returns the shelled
/// solid's id (the kernel may mint a new one).
fn shell_apply(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &ShellPlan,
) -> Result<geometry_engine::primitives::solid::SolidId, error_catalog::ApiError> {
    use error_catalog::ApiError;
    use geometry_engine::operations::offset::{
        offset_solid as kernel_offset_solid, IntersectionHandling, OffsetOptions, OffsetType,
    };
    let thickness_abs = plan.thickness.abs();
    kernel_offset_solid(
        model,
        plan.solid_id,
        thickness_abs,
        plan.faces_to_remove.clone(),
        OffsetOptions {
            offset_type: OffsetType::Distance(thickness_abs),
            intersection_handling: IntersectionHandling::Trim,
            ..OffsetOptions::default()
        },
    )
    .map_err(ApiError::from)
}
/// POST /api/geometry/shell — hollow a solid with constant wall
/// thickness. The faces in `faces_to_remove` are opened up to expose
/// the interior cavity (e.g., the top face of a box to make an
/// open-top container).
///
/// Request:
/// ```json
/// { "object":          "<uuid>",
///   "thickness":       1.0,
///   "faces_to_remove": [face_id_u32, ...]   // optional; defaults to []
/// }
/// ```
///
/// Response mirrors `boolean_operation`: a new UUID + tessellated
/// mesh for the hollow solid, with the source UUID dropped from the
/// id-mapping table and broadcast as deleted (the agent / UI sees
/// the hollow solid replacing the original).
async fn shell_solid(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = shell_plan(&state, &payload)?;
    let (object_uuid, solid_id, thickness) = (plan.object_uuid, plan.solid_id, plan.thickness);

    // ★ UNSOUND-BASE GATE.
    refuse_unsound_base(&model_handle, &payload, "shell", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    let thickness_abs = thickness.abs();
    // All or nothing (`atomic_op`): the shell and its mesh are made on a copy;
    // the host uuid is re-pointed under the same lock when the kernel gave
    // the result a new id.
    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || shell_apply(model, &plan))
            .map(|id| (id, ()))
    })
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) = (done.id, done.mesh, done.tessellation_ms);

    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Identity-preserving modify: the user's intent is "hollow this
    // body". The body keeps its UUID and its user-visible name; only the
    // topology changes. The id-mapping was already re-pointed under the
    // model write lock above (atomic with the kernel mutation); only the
    // display binding is derived here.
    let result_id_str = object_uuid.to_string();

    let display_name = format!("Shell {}", result_solid_id);
    let parameters = serde_json::json!({
        "thickness": thickness_abs,
        "source": object_uuid.to_string(),
    });

    broadcast_object_updated(
        &result_id_str,
        &display_name,
        result_solid_id,
        "shell",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // Feedback-as-default: shell can leave a self-intersecting or open wall, so
    // it reports its own SOUND (B-Rep) verdict like the boolean.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };
    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "consumed": [],
        "object": {
            "id":         result_id_str,
            "name":       display_name,
            "objectType": "shell",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":   tri_mesh.vertices.len(),
            "triangle_count": tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// A mirror request, read once: commit and the preview run the same plan
/// through [`mirror_apply`].
struct MirrorPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    origin: [f64; 3],
    normal: [f64; 3],
}
/// Read a mirror request into its plan (every wire-shape check).
fn mirror_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<MirrorPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    // Parse a 3-element numeric array; bail with InvalidParameter on the
    // first malformed entry. Used for both plane_origin and plane_normal.
    let parse_vec3 = |key: &str, required: bool, default: [f64; 3]| -> Result<[f64; 3], ApiError> {
        let raw = match payload.get(key) {
            Some(v) => v,
            None if !required => return Ok(default),
            None => return Err(ApiError::missing_field(key)),
        };
        let arr = raw.as_array().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{key}' must be a 3-element JSON array of numbers"),
            )
        })?;
        if arr.len() != 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{key}' must have exactly 3 entries, got {}", arr.len()),
            ));
        }
        let mut out = [0.0_f64; 3];
        for (i, item) in arr.iter().enumerate() {
            let v = item.as_f64().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'{key}[{i}]' must be a finite number, got {item}"),
                )
            })?;
            if !v.is_finite() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'{key}[{i}]' must be finite, got {v}"),
                ));
            }
            out[i] = v;
        }
        Ok(out)
    };

    let origin = parse_vec3("plane_origin", false, [0.0, 0.0, 0.0])?;
    let normal = parse_vec3("plane_normal", true, [0.0, 0.0, 1.0])?;

    let normal_len_sq = normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2];
    if normal_len_sq < 1e-18 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'plane_normal' must be a non-zero vector".to_string(),
        ));
    }

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(MirrorPlan {
        object_uuid,
        solid_id,
        origin,
        normal,
    })
}

/// Run a mirror plan on `model`: the kernel call only (in place).
fn mirror_apply(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &MirrorPlan,
) -> Result<(), error_catalog::ApiError> {
    use error_catalog::ApiError;
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::operations::transform::{mirror as kernel_mirror, TransformOptions};
    let (o, n) = (plan.origin, plan.normal);
    kernel_mirror(
        model,
        vec![plan.solid_id],
        Point3::new(o[0], o[1], o[2]),
        Vector3::new(n[0], n[1], n[2]),
        TransformOptions::default(),
    )
    .map(|_| ())
    .map_err(ApiError::from)
}
/// POST /api/geometry/mirror — mirror a solid across a plane in place.
///
/// Request:
/// ```json
/// { "object":       "<uuid>",
///   "plane_origin": [0.0, 0.0, 0.0],   // optional, defaults to origin
///   "plane_normal": [0.0, 0.0, 1.0]    // required; non-zero
/// }
/// ```
///
/// The kernel mirror op transforms the solid in place (vertices, curves,
/// surface parameterization) and reverses face orientations to keep
/// outward normals consistent. `Solid::id` is preserved across the
/// transform, so the public UUID survives — the frontend keeps the
/// user-visible name and the feature tree nests `Mirror-N` as a child
/// of the original body event rather than replacing it.
async fn mirror_solid(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = mirror_plan(&state, &payload)?;
    let (object_uuid, solid_id, origin, normal) =
        (plan.object_uuid, plan.solid_id, plan.origin, plan.normal);

    // ★ UNSOUND-BASE GATE.
    refuse_unsound_base(&model_handle, &payload, "mirror", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || mirror_apply(model, &plan))
            .map(|()| (solid_id, ()))
    })
    .await?;
    let (tri_mesh, tessellation_ms) = (done.mesh, done.tessellation_ms);

    let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Identity-preserving modify: same kernel solid_id, same public
    // UUID. See chamfer / fillet for the identity rationale.
    let display_name = format!("Mirror {}", solid_id);
    let parameters = serde_json::json!({
        "plane_origin": origin,
        "plane_normal": normal,
        "source": object_uuid.to_string(),
    });
    let result_id_str = object_uuid.to_string();

    broadcast_object_updated(
        &result_id_str,
        &display_name,
        solid_id,
        "mirror",
        &parameters,
        &vertices,
        &indices,
        &normals_buf,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // AMBIENT VERIFICATION (outlier closed): mirror previously emitted no verdict.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    Ok(Json(serde_json::json!({
        "success":  true,
        "solid_id": solid_id,
        "consumed": [],
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       display_name,
            "objectType": "mirror",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals_buf,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":   tri_mesh.vertices.len(),
            "triangle_count": tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    })))
}

/// POST /api/geometry/fillet — round one or more edges of a solid with
/// a constant, linear, or per-station variable radius.
///
/// Request shapes (every field except `object`/`edges` is optional but
/// exactly one of `radius` / `radii` MUST be present):
///
/// ```json
/// // Legacy uniform constant — every edge gets the same r.
/// { "object": "<uuid>", "edges": [12, 13], "radius": 2.0 }
///
/// // Legacy per-edge constant — `radii[i]` pairs with `edges[i]`.
/// { "object": "<uuid>", "edges": [12, 13], "radii": [1.0, 3.0] }
///
/// // F3-ε.2 uniform variable (linear interp endpoints, every edge).
/// { "object": "<uuid>",
///   "edges":  [12, 13],
///   "radius": { "kind": "Linear", "start": 1.0, "end": 3.0 } }
///
/// // F3-ε.2 per-edge mixed (bare numbers and tagged profiles).
/// { "object": "<uuid>",
///   "edges":  [12, 13, 14],
///   "radii":  [
///     2.0,
///     { "kind": "Linear", "start": 1.0, "end": 3.0 },
///     { "kind": "Variable",
///       "samples": [[0.0, 1.0], [0.5, 3.0], [1.0, 1.0]] }
///   ] }
/// ```
///
/// Other sections, sizes, corners and rounds between faces: see
/// [`fillet_shape`].
///
/// The wire shape mirrors `timeline_engine::BlendRadiusDto` exactly so
/// the same payload survives a timeline replay round-trip. Backward
/// compatibility for bare-number radii is baked into the DTO's manual
/// `Deserialize`; legacy clients keep working unchanged.
///
/// Identity-preserving modify: the kernel rounds edges in place
/// (Solid::id is stable across `fillet_edges`), so the public UUID
/// and the user-visible name (e.g. "Box 1") survive the operation.
/// Frontends receive a single `ObjectUpdated` frame with the new
/// tessellation; the feature tree nests `Fillet-N` as a child of
/// the body event, matching mainstream CAD behaviour.
///
/// CF-β.5.2-C — optional `partial_corner_vertices` (an array of
/// Upper bound on the number of EdgeIds in a single fillet/chamfer
/// request. A single blend call over thousands of edges is not a
/// legitimate use case — even a 256-face brick has < 200 edges. The
/// cap turns "agent typo: pasted vertex array into edges" into a
/// fast 400 instead of a multi-second kernel walk. AUDIT-H3.
const MAX_BLEND_EDGES: usize = 4096;

/// Upper bound on `partial_corner_vertices`. Same rationale as
/// `MAX_BLEND_EDGES`: the kernel's setback-aware corner gate is
/// linear in this set's size, and a model with > 4 k mixed-kind
/// corners would already be unworkable in the editor. AUDIT-H3.
const MAX_PARTIAL_CORNER_VERTICES: usize = 4096;

/// `VertexId` integers). Each entry opts the named vertex out of the
/// F2-γ.1 setback-aware corner gate for the current call. The kernel
/// V-side surgery preserves the vertex and registers it in
/// `Solid::pending_mixed_kind_corners`; the *next* blend call of the
/// opposite kind at that corner synthesises a mixed-kind cap and
/// closes the shell. See the CF-β plan for the order-independence
/// contract. Absent / empty field → CF-α / CF-β.3.4 baseline.
///
/// Parse the optional `partial_corner_vertices` JSON field common to
/// the `/api/geometry/fillet` and `/api/geometry/chamfer` endpoints.
/// Missing or `null` → empty `Vec`. Non-array, non-integer, or
/// out-of-`u32` entries surface as `InvalidParameter` 400. Duplicates
/// are accepted (the kernel dedups internally via `HashSet`).
fn parse_partial_corner_vertices(
    payload: &serde_json::Value,
) -> Result<Vec<geometry_engine::primitives::vertex::VertexId>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::vertex::VertexId;

    let value = match payload.get("partial_corner_vertices") {
        Some(v) if !v.is_null() => v,
        _ => return Ok(Vec::new()),
    };
    let array = value.as_array().ok_or_else(|| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            "'partial_corner_vertices' must be an array of vertex ids (u32 integers)".to_string(),
        )
    })?;
    if array.len() > MAX_PARTIAL_CORNER_VERTICES {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'partial_corner_vertices' has {} entries, exceeds maximum {}",
                array.len(),
                MAX_PARTIAL_CORNER_VERTICES
            ),
        ));
    }
    let mut out: Vec<VertexId> = Vec::with_capacity(array.len());
    for (i, item) in array.iter().enumerate() {
        let n = item.as_u64().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "'partial_corner_vertices[{i}]' must be a non-negative integer, got {item}"
                ),
            )
        })?;
        if n > u32::MAX as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'partial_corner_vertices[{i}]'={n} exceeds u32::MAX"),
            ));
        }
        out.push(n as VertexId);
    }
    Ok(out)
}

/// CF-γ.1 — optional `seam_continuity` field (string: "c0" or "g1").
/// Selects the kernel's mixed-kind cap surface continuity at the
/// rim. Defaults to `c0` (planar N-gon cap — CF-β behaviour).
/// Missing / null / case-insensitive match → `SeamContinuity::C0`;
/// `"g1"` → `SeamContinuity::G1`; any other string is a 400.
///
/// The wire shape is fixed at this slice: changing it is a breaking
/// change to the `/api/geometry/{fillet,chamfer}` endpoint contract.
fn parse_seam_continuity(
    payload: &serde_json::Value,
) -> Result<
    geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity,
    error_catalog::ApiError,
> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity;

    let value = match payload.get("seam_continuity") {
        Some(v) if !v.is_null() => v,
        _ => return Ok(SeamContinuity::default()),
    };
    let s = value.as_str().ok_or_else(|| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'seam_continuity' must be a string (\"c0\" or \"g1\"), got {value}"),
        )
    })?;
    match s.to_ascii_lowercase().as_str() {
        "c0" => Ok(SeamContinuity::C0),
        "g1" => Ok(SeamContinuity::G1),
        other => Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'seam_continuity' must be \"c0\" or \"g1\", got \"{other}\""),
        )),
    }
}

/// Read `mixed_corner`: the shape taken where convex and concave filleted edges
/// meet at one vertex. Absent means the kernel's default, `hollow`.
fn parse_mixed_corner(
    payload: &serde_json::Value,
) -> Result<geometry_engine::operations::mixed_corner::MixedCornerShape, error_catalog::ApiError> {
    use geometry_engine::operations::mixed_corner::MixedCornerShape;
    match payload.get("mixed_corner") {
        None | Some(serde_json::Value::Null) => Ok(MixedCornerShape::default()),
        Some(v) => v
            .as_str()
            .and_then(MixedCornerShape::from_name)
            .ok_or_else(|| {
                error_catalog::ApiError::new(
                    error_catalog::ErrorCode::InvalidParameter,
                    format!("'mixed_corner' must be \"hollow\", \"raised\" or \"refuse\", got {v}"),
                )
            }),
    }
}

/// The fillet response's account of the work: every edge a blend face was
/// built for (in call order, deduplicated) and every skipped edge with its
/// typed reason, merged across the endpoint's kernel calls.
fn fillet_report_echo(
    reports: &[geometry_engine::operations::fillet::FilletReport],
) -> (Vec<u32>, serde_json::Value) {
    let mut built: Vec<u32> = Vec::new();
    let mut skipped: Vec<&geometry_engine::operations::diagnostics::SkippedBlendEdge> = Vec::new();
    for r in reports {
        for &e in &r.built_edges {
            if !built.contains(&e) {
                built.push(e);
            }
        }
        skipped.extend(r.skipped_edges.iter());
    }
    // An edge a later call built is not skipped.
    skipped.retain(|s| !built.contains(&s.edge));
    let skipped = serde_json::to_value(&skipped).unwrap_or(serde_json::Value::Array(Vec::new()));
    (built, skipped)
}

/// A fillet request, read once: the commit endpoint and the preview
/// (`POST /api/geometry/preview`) run the same plan through
/// [`fillet_apply`], so a preview shows exactly what commit would build.
struct FilletPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    edges: Vec<geometry_engine::primitives::edge::EdgeId>,
    radii_parsed: fillet_payload::FilletRadii,
    partial_corner_vertices: Vec<geometry_engine::primitives::vertex::VertexId>,
    seam_continuity: geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity,
    graceful_corner_skip: bool,
    mixed_corner: geometry_engine::operations::mixed_corner::MixedCornerShape,
    /// Section, reach, set-back corners, and the faces of a round between faces
    /// (which has no `edges`: they are looked up on the model).
    shape: fillet_shape::FilletShape,
}

/// Read a fillet request into its plan (every wire-shape check).
fn fillet_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<FilletPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::edge::EdgeId;

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    let shape = fillet_shape::FilletShape::read(payload)?;
    let none = Vec::new();
    let edges_raw = match payload.get("edges").and_then(|v| v.as_array()) {
        Some(edges) => edges,
        None if !shape.faces.is_empty() => &none,
        None => return Err(ApiError::missing_field("edges")),
    };
    if edges_raw.is_empty() && shape.faces.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'edges' must contain at least one EdgeId".to_string(),
        ));
    }
    if edges_raw.len() > MAX_BLEND_EDGES {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'edges' has {} entries, exceeds maximum {}",
                edges_raw.len(),
                MAX_BLEND_EDGES
            ),
        ));
    }
    let mut edges: Vec<EdgeId> = Vec::with_capacity(edges_raw.len());
    for (i, item) in edges_raw.iter().enumerate() {
        let n = item.as_u64().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'edges[{i}]' must be a non-negative integer, got {item}"),
            )
        })?;
        if n > u32::MAX as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'edges[{i}]'={n} exceeds u32::MAX"),
            ));
        }
        edges.push(n as EdgeId);
    }

    // Reject duplicate edge ids. The per-edge loop would hit the second
    // occurrence after the first call has already consumed the edge,
    // which surfaces as a confusing kernel "edge not found" error half-
    // way through a partial commit. Cheap to defend at the boundary.
    {
        let mut seen: std::collections::HashSet<EdgeId> = std::collections::HashSet::new();
        for &eid in &edges {
            if !seen.insert(eid) {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'edges' contains duplicate id {eid}"),
                ));
            }
        }
    }

    // Parse radius/radii into one `FilletType` per edge. All wire-shape
    // validation (`radius` ↔ `radii` exclusivity, missing-field,
    // length-match, range checks on every numeric value, malformed-DTO
    // rejection, and F5-β.5.9 `radius + per_edge_overrides`
    // mutual-exclusion) is encapsulated in
    // `fillet_payload::parse_fillet_radii`. See that module's
    // `tests/` for the full shape harness.
    let radii_parsed = match shape.stand_in() {
        Some(radius) => fillet_payload::parse_fillet_radii(
            &serde_json::json!({ "radius": radius }),
            edges.len().max(1),
        )?,
        None => fillet_payload::parse_fillet_radii(payload, edges.len().max(1))?,
    };

    // F5-β.5.9 — reject `per_edge_overrides` keys that aren't in the
    // `edges` selection. The parser can't do this itself (it doesn't
    // see the parsed edges); the endpoint owns the cross-field
    // check and surfaces it as `InvalidParameter` 400.
    radii_parsed.validate_overrides_against_edges(&edges)?;

    // CF-β.5.2-C — optional opt-in for partial-mixed corners. Threaded
    // unchanged into every kernel dispatch arm below; the kernel's
    // `validate_corner_compatibility` carves these out of the F2-γ.1
    // setback gate so the cross-kind first call can deliberately
    // leave a planar boundary at the corner.
    let partial_corner_vertices = parse_partial_corner_vertices(&payload)?;

    // CF-γ.1 — optional seam-continuity flag at the mixed-kind cap
    // rim. Threaded unchanged into every kernel dispatch arm below;
    // the kernel's `create_fillet_transitions` branches on this at
    // the eager-cap synthesis site. Defaults to `C0` (CF-β planar
    // cap behaviour) when absent.
    let seam_continuity = parse_seam_continuity(&payload)?;

    // ALL-edges "round what it can" opt-in. The MCP `fillet_edges` tool sends
    // `all_edges: true` when the caller omitted an explicit `edge_ids` list (it
    // expanded the selection to every edge). In that mode the kernel
    // PRE-DETECTS and SKIPS edges incident to corners whose same-kind patch
    // synthesis is unimplemented (`ConcaveCorner{degree 1|2}`, `Mixed`, `Cliff`,
    // non-apex degrees) and rounds the rest, instead of refusing the whole op on
    // the first unsupported corner. Absent / false → the explicit-`edge_ids`
    // path, which honest-refuses on an unsupported shared corner (unchanged).
    let graceful_corner_skip = payload
        .get("all_edges")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mixed_corner = parse_mixed_corner(payload)?;

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(FilletPlan {
        object_uuid,
        solid_id,
        edges,
        radii_parsed,
        partial_corner_vertices,
        seam_continuity,
        graceful_corner_skip,
        mixed_corner,
        shape,
    })
}

/// Run a fillet plan on `model`: the kernel calls, nothing else (no id
/// mapping, broadcast or recorder handling -- the caller owns those).
fn fillet_apply(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &FilletPlan,
) -> Result<Vec<geometry_engine::operations::fillet::FilletReport>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::fillet::{
        fillet_edges_reported as kernel_fillet, FilletOptions, FilletReport, FilletType,
        PropagationMode,
    };
    let FilletPlan {
        solid_id,
        edges,
        radii_parsed,
        partial_corner_vertices,
        seam_continuity,
        graceful_corner_skip,
        mixed_corner,
        shape,
        ..
    } = plan;
    let (solid_id, seam_continuity, graceful_corner_skip, mixed_corner) = (
        *solid_id,
        *seam_continuity,
        *graceful_corner_skip,
        *mixed_corner,
    );
    let mut reports: Vec<FilletReport> = Vec::new();
    if !shape.faces.is_empty() {
        use geometry_engine::operations::strip_round::rails_between;
        let edges = rails_between(model, solid_id, &shape.faces).map_err(ApiError::from)?;
        let opts = shape.on(FilletOptions {
            fillet_type: radii_parsed.to_fillet_type(0),
            propagation: PropagationMode::None,
            ..FilletOptions::default()
        });
        reports.push(kernel_fillet(model, solid_id, edges.to_vec(), opts).map_err(ApiError::from)?);
        return Ok(reports);
    }
    if radii_parsed.per_edge_overrides.is_some() {
        // F5-β.5.9 — Mixed{default, overrides} → PerEdgeProfile.
        // The expansion fills every edge in `edges` with either
        // its explicit override profile or the broadcast
        // default. The conservative radius seeded into
        // `FilletOptions.radius` is the max across the default
        // and every override; the kernel's F6-α curvature gate
        // walks the map itself for per-edge bounds.
        let expanded = radii_parsed.expand_to_per_edge_profile(&edges);
        let conservative_radius = expanded
            .values()
            .map(|p| match p {
                geometry_engine::operations::blend_graph::EdgeFilletProfile::Radius(b) => {
                    b.max_value()
                }
                geometry_engine::operations::blend_graph::EdgeFilletProfile::Chord(c) => *c,
            })
            .fold(0.0_f64, f64::max);
        let opts = shape.on(FilletOptions {
            fillet_type: FilletType::PerEdgeProfile(expanded),
            radius: conservative_radius,
            propagation: PropagationMode::None,
            partial_corner_vertices: partial_corner_vertices.clone(),
            seam_continuity,
            graceful_corner_skip,
            mixed_corner,
            ..FilletOptions::default()
        });
        reports.push(kernel_fillet(model, solid_id, edges.clone(), opts).map_err(ApiError::from)?);
    } else if radii_parsed.uniform_constant {
        let opts = shape.on(FilletOptions {
            fillet_type: radii_parsed.to_fillet_type(0),
            propagation: PropagationMode::None,
            partial_corner_vertices: partial_corner_vertices.clone(),
            seam_continuity,
            graceful_corner_skip,
            mixed_corner,
            ..FilletOptions::default()
        });
        reports.push(kernel_fillet(model, solid_id, edges.clone(), opts).map_err(ApiError::from)?);
    } else if radii_parsed.all_constant {
        // F5-β.5.3 — distinct per-edge constants in one atomic
        // call. `to_per_edge_constant_map` returns `Some` iff
        // every profile is `Constant`, which `all_constant`
        // guarantees here; the `None` branch is defensive
        // against future parser drift.
        let map = radii_parsed
            .to_per_edge_constant_map(&edges)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "internal: all_constant flag set but per-edge map empty".to_string(),
                )
            })?;
        let radius_repr = map.values().copied().fold(f64::INFINITY, f64::min);
        let opts = shape.on(FilletOptions {
            fillet_type: FilletType::PerEdgeConstant(map),
            radius: radius_repr,
            propagation: PropagationMode::None,
            partial_corner_vertices: partial_corner_vertices.clone(),
            seam_continuity,
            graceful_corner_skip,
            mixed_corner,
            ..FilletOptions::default()
        });
        reports.push(kernel_fillet(model, solid_id, edges.clone(), opts).map_err(ApiError::from)?);
    } else {
        // Per-edge variable-profile loop. The opt-in vector is
        // cloned per iteration: at each kernel call the same
        // pending-corner set carves out the same corner from
        // F2-γ.1, and the surgery-side dedup is idempotent for
        // already-pending vertices.
        for (i, &edge_id) in edges.iter().enumerate() {
            let opts = shape.on(FilletOptions {
                fillet_type: radii_parsed.to_fillet_type(i),
                propagation: PropagationMode::None,
                partial_corner_vertices: partial_corner_vertices.clone(),
                seam_continuity,
                graceful_corner_skip,
                mixed_corner,
                ..FilletOptions::default()
            });
            reports
                .push(kernel_fillet(model, solid_id, vec![edge_id], opts).map_err(ApiError::from)?);
        }
    }
    Ok(reports)
}

async fn fillet_edges_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = fillet_plan(&state, &payload)?;
    let (object_uuid, solid_id) = (plan.object_uuid, plan.solid_id);
    let radii_parsed = &plan.radii_parsed;
    let partial_corner_vertices = &plan.partial_corner_vertices;
    let seam_continuity = plan.seam_continuity;

    // ★ UNSOUND-BASE GATE.
    refuse_unsound_base(&model_handle, &payload, "fillet", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    // All or nothing (`atomic_op`): every kernel call and the mesh run on a
    // copy that becomes the live model only when all of them succeeded.
    //
    // Four dispatch paths:
    //   - F5-β.5.9 — `per_edge_overrides` present → expand the
    //     (default `radius`, sparse overrides) pair into a full
    //     per-edge profile map and route through
    //     `FilletType::PerEdgeProfile`. Takes priority over the
    //     legacy arms below: even when every override and the
    //     default are `Constant`, the request's Mixed{default,
    //     overrides} shape implies the caller wanted explicit
    //     per-edge profiling, so we keep dispatch consistent and
    //     let the kernel route each entry through the appropriate
    //     surgery. The kernel collapses `Constant` entries to
    //     `create_constant_radius_fillet` automatically.
    //   - All-equal `Constant(r)` across every edge → one atomic
    //     `fillet_edges` call across the whole edge set. Preserves the
    //     kernel's edge-chain grouping (matters for blend continuity
    //     when adjacent edges share a corner) and is byte-identical to
    //     the pre-F3-ε.2 single-radius path.
    //   - F5-β.5.3 — all `Constant(r_i)` but with distinct values →
    //     one atomic `fillet_edges` call via
    //     `FilletType::PerEdgeConstant(map)`. The BlendGraph sees the
    //     shared corner as a single 3-edge vertex (rather than the
    //     three independent vertices the per-edge loop produces),
    //     unblocking the F5-β mixed-radii corner dispatcher from the
    //     wire surface. Returns a typed `BlendFailed` when the cap
    //     circles don't pairwise intersect (e.g. distinct radii on a
    //     rectilinear box corner).
    //   - Anything else (any Variable, any VariableStations, any
    //     mixed-kind profile in `radii`) → one `fillet_edges` call
    //     per edge with `PropagationMode::None`. Propagation is
    //     suppressed so edge K's chain cannot swallow edge K+1 and
    //     break the per-edge profile invariant. A refusal part-way
    //     takes the edges before it back too (`atomic_op`).
    // The DTO → `FilletType` translation is performed inside this
    // model-lock scope via `radii_parsed.to_fillet_type(i)` rather than
    // up-front. Rationale: `BlendRadiusDto` is purely owned wire data,
    // so the parser's `profiles` field is what the canonical-JSON and
    // fast-path decisions read; the kernel dispatch shape is built
    // immediately before the kernel call and never held across a yield
    // point. (This was additionally FORCED until 2026-09-03, when
    // `FilletType::Function` held a bare `Box<dyn Fn>` and made
    // `FilletType` `!Send`; it is now `Arc<… + Send + Sync>`, so the
    // ordering is a design choice rather than a trait-bound
    // requirement.)
    // Every kernel call's report: the edges it BUILT and the edges it
    // skipped with reasons. The response echoes these — never the request —
    // so an agent sees exactly the work done.
    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || fillet_apply(model, &plan))
            .map(|reports| (solid_id, reports))
    })
    .await?;
    let (tri_mesh, tessellation_ms, reports) = (done.mesh, done.tessellation_ms, done.extra);
    let (filleted_edges, skipped_edges) = fillet_report_echo(&reports);

    // Bind for the downstream broadcast block — the canonical per-edge
    // wire echo and uniform flag remain readable below.
    let canonical_per_edge = radii_parsed.canonical_per_edge.clone();
    let uniform_constant = radii_parsed.uniform_constant;

    let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Identity-preserving modify: same kernel solid_id, same public
    // UUID. See chamfer for the identity rationale; same logic applies.
    let display_name = format!("Fillet {}", solid_id);
    // Round-trip the parsed radius profiles in their canonical tagged
    // form so subscribers (timeline mirror, chat, frontend feature
    // tree) don't need to know which legacy wire shape the original
    // POST used. Uniform Constant collapses to a single `radius`
    // field for back-compat with the pre-F3-ε.2 broadcast contract;
    // anything else fans out as `radii: [...]` (one tagged DTO per
    // edge, parallel to `edges`).
    let mut parameters = if uniform_constant {
        serde_json::json!({
            "radius": canonical_per_edge[0].clone(),
            "source": object_uuid.to_string(),
        })
    } else {
        serde_json::json!({
            "radii":  canonical_per_edge,
            "source": object_uuid.to_string(),
        })
    };
    if let Some(obj) = parameters.as_object_mut() {
        if plan.shape.stand_in().is_some() {
            // The size asked for is not a radius.
            obj.remove("radius");
        }
        obj.extend(plan.shape.said.clone());
    }
    // CF-β.5.2-C — echo the opt-in vector so timeline replay /
    // chat subscribers can reproduce the exact partial-mixed contract.
    // Omitted when empty to keep the legacy CF-α broadcast shape
    // byte-identical for callers that don't opt in.
    if !partial_corner_vertices.is_empty() {
        if let Some(obj) = parameters.as_object_mut() {
            obj.insert(
                "partial_corner_vertices".to_string(),
                serde_json::to_value(&partial_corner_vertices).unwrap_or(serde_json::Value::Null),
            );
        }
    }
    // CF-γ.1 — echo the opt-in seam-continuity flag so timeline replay
    // reproduces the exact G1/C0 dispatch. Omitted on the default C0
    // path to keep the pre-CF-γ broadcast shape byte-identical for
    // callers that don't opt in to G1.
    if !matches!(
        seam_continuity,
        geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity::C0
    ) {
        if let Some(obj) = parameters.as_object_mut() {
            obj.insert(
                "seam_continuity".to_string(),
                serde_json::to_value(seam_continuity).unwrap_or(serde_json::Value::Null),
            );
        }
    }
    let result_id_str = object_uuid.to_string();

    broadcast_object_updated(
        &result_id_str,
        &display_name,
        solid_id,
        "fillet",
        &parameters,
        &vertices,
        &indices,
        &normals_buf,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": solid_id,
        "perception": perception,
        "consumed": [],
        // What the kernel BUILT — read off its own report, never the
        // request — and what it skipped with each reason.
        "filleted_edges": filleted_edges,
        "skipped_edges": skipped_edges,
        "object": {
            "id":         result_id_str,
            "name":       display_name,
            "objectType": "fillet",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals_buf,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":   tri_mesh.vertices.len(),
            "triangle_count": tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    if let Some(obj) = reply.as_object_mut() {
        obj.extend(plan.shape.said.clone());
        // How far a face that had to be fitted is off its shape, at most.
        let off = reports.iter().filter_map(|r| r.deviation).reduce(f64::max);
        if let Some(off) = off {
            obj.insert("deviation".to_string(), serde_json::json!(off));
        }
    }
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// A chamfer request, read once: commit and the preview run the same plan
/// through [`chamfer_apply`].
struct ChamferPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    distance: f64,
    /// A distance for each of `edges`, where they are not the same.
    distances: Option<Vec<f64>>,
    edges: Vec<geometry_engine::primitives::edge::EdgeId>,
    partial_corner_vertices: Vec<geometry_engine::primitives::vertex::VertexId>,
    seam_continuity: geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity,
}
/// Read a chamfer request into its plan (every wire-shape check).
fn chamfer_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<ChamferPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::edge::EdgeId;

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    let distances: Option<Vec<f64>> = match payload.get("distances").filter(|v| !v.is_null()) {
        None => None,
        Some(_) if payload.get("distance").is_some_and(|v| !v.is_null()) => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "give 'distance' for every edge alike or 'distances' for each, not both"
                    .to_string(),
            ))
        }
        Some(v) => Some(
            v.as_array()
                .and_then(|a| a.iter().map(|d| d.as_f64()).collect())
                .filter(|d: &Vec<f64>| !d.is_empty() && d.iter().all(|d| *d > 0.0))
                .ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'distances' must be numbers above 0, one per edge, got {v}"),
                    )
                })?,
        ),
    };
    // The largest: what the limit below is on.
    let distance = match &distances {
        Some(own) => own.iter().copied().fold(0.0, f64::max),
        None => payload
            .get("distance")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| ApiError::missing_field("distance"))?,
    };
    if !distance.is_finite() || distance <= 0.0 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'distance' must be a positive finite number, got {distance}"),
        ));
    }
    if distance > fillet_payload::MAX_BLEND_DIMENSION {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'distance'={distance} exceeds maximum blend dimension {}",
                fillet_payload::MAX_BLEND_DIMENSION
            ),
        ));
    }

    let edges_raw = payload
        .get("edges")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::missing_field("edges"))?;
    if edges_raw.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'edges' must contain at least one EdgeId".to_string(),
        ));
    }
    if edges_raw.len() > MAX_BLEND_EDGES {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'edges' has {} entries, exceeds maximum {}",
                edges_raw.len(),
                MAX_BLEND_EDGES
            ),
        ));
    }
    let mut edges: Vec<EdgeId> = Vec::with_capacity(edges_raw.len());
    for (i, item) in edges_raw.iter().enumerate() {
        let n = item.as_u64().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'edges[{i}]' must be a non-negative integer, got {item}"),
            )
        })?;
        if n > u32::MAX as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'edges[{i}]'={n} exceeds u32::MAX"),
            ));
        }
        edges.push(n as EdgeId);
    }

    if let Some(own) = distances.as_ref().filter(|own| own.len() != edges.len()) {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'distances' has {} numbers for {} edges",
                own.len(),
                edges.len()
            ),
        ));
    }

    // CF-β.5.2-C — same opt-in surface as fillet. See
    // `parse_partial_corner_vertices` doc-comment for the contract.
    let partial_corner_vertices = parse_partial_corner_vertices(&payload)?;
    // CF-γ.1 — opt-in seam-continuity flag. Default C0 preserves
    // the pre-CF-γ planar mixed-kind cap; G1 routes to the
    // (γ.2-landing) NURBS synthesizer.
    let seam_continuity = parse_seam_continuity(&payload)?;

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(ChamferPlan {
        object_uuid,
        solid_id,
        distance,
        distances,
        edges,
        partial_corner_vertices,
        seam_continuity,
    })
}

/// Run a chamfer plan on `model`: the kernel call only.
fn chamfer_apply(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &ChamferPlan,
) -> Result<(), error_catalog::ApiError> {
    use error_catalog::ApiError;
    use geometry_engine::operations::chamfer::{
        chamfer_edges as kernel_chamfer, ChamferOptions, ChamferType, PropagationMode,
    };
    let opts = ChamferOptions {
        chamfer_type: match &plan.distances {
            Some(own) => ChamferType::PerEdge(
                plan.edges
                    .iter()
                    .copied()
                    .zip(own.iter().copied())
                    .collect(),
            ),
            None => ChamferType::EqualDistance(plan.distance),
        },
        distance1: plan.distance,
        distance2: plan.distance,
        symmetric: true,
        propagation: PropagationMode::None,
        partial_corner_vertices: plan.partial_corner_vertices.clone(),
        seam_continuity: plan.seam_continuity,
        ..ChamferOptions::default()
    };
    kernel_chamfer(model, plan.solid_id, plan.edges.clone(), opts)
        .map(|_| ())
        .map_err(ApiError::from)
}
/// POST /api/geometry/chamfer — bevel one or more edges of a solid with
/// equal-distance chamfers. Mirrors fillet_edges_endpoint but routes to
/// kernel chamfer_edges with ChamferType::EqualDistance(distance) and
/// PropagationMode::None. Same UUID-swap pattern as Shell, Mirror,
/// Fillet.
async fn chamfer_edges_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = chamfer_plan(&state, &payload)?;
    let (object_uuid, solid_id, distance) = (plan.object_uuid, plan.solid_id, plan.distance);
    let partial_corner_vertices = &plan.partial_corner_vertices;
    let seam_continuity = plan.seam_continuity;

    // ★ UNSOUND-BASE GATE.
    refuse_unsound_base(&model_handle, &payload, "chamfer", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || chamfer_apply(model, &plan))
            .map(|()| (solid_id, ()))
    })
    .await?;
    let (tri_mesh, tessellation_ms) = (done.mesh, done.tessellation_ms);

    let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Identity-preserving modify: the kernel chamfered the same solid
    // in place (Solid::id is stable across `chamfer_edges`), so the
    // public UUID stays on the same kernel id and the frontend keeps
    // its user-visible name ("Box 1" stays "Box 1", with a Chamfer
    // child in the feature tree). The `display_name` carried in the
    // wire frame is a fallback for first-load (a future client that
    // missed the original Box's `ObjectCreated`); the live bridge
    // discards it in favour of the existing name (see
    // `ws-bridge.ts::case 'ObjectUpdated'`).
    let display_name = format!("Chamfer {}", solid_id);
    let mut parameters = match &plan.distances {
        Some(own) => serde_json::json!({
            "distances": own,
            "source": object_uuid.to_string(),
        }),
        None => serde_json::json!({
            "distance": distance,
            "source": object_uuid.to_string(),
        }),
    };
    // CF-β.5.2-C — echo opt-in. Omitted when empty for back-compat.
    if !partial_corner_vertices.is_empty() {
        if let Some(obj) = parameters.as_object_mut() {
            obj.insert(
                "partial_corner_vertices".to_string(),
                serde_json::to_value(&partial_corner_vertices).unwrap_or(serde_json::Value::Null),
            );
        }
    }
    // CF-γ.1 — echo seam-continuity flag. Omitted on default C0 so
    // the pre-CF-γ broadcast shape stays byte-identical for callers
    // that don't opt in to G1.
    if !matches!(
        seam_continuity,
        geometry_engine::operations::mixed_kind_corner_cap::SeamContinuity::C0
    ) {
        if let Some(obj) = parameters.as_object_mut() {
            obj.insert(
                "seam_continuity".to_string(),
                serde_json::to_value(seam_continuity).unwrap_or(serde_json::Value::Null),
            );
        }
    }
    let result_id_str = object_uuid.to_string();

    broadcast_object_updated(
        &result_id_str,
        &display_name,
        solid_id,
        "chamfer",
        &parameters,
        &vertices,
        &indices,
        &normals_buf,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": solid_id,
        "perception": perception,
        "consumed": [],
        "object": {
            "id":         result_id_str,
            "name":       display_name,
            "objectType": "chamfer",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals_buf,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":   tri_mesh.vertices.len(),
            "triangle_count": tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// POST /api/geometry/pattern/linear — replicate a solid along a
/// direction. Backend `deep_clone_solid` + `transform_solid` per
/// instance; broadcasts a fresh `ObjectCreated` for every clone so
/// the viewport renders all copies. The original solid is left in
/// place; only `count - 1` clones are emitted (the original counts
/// as the first instance).
///
/// Request:
/// ```json
/// { "object":    "<uuid>",
///   "direction": [1.0, 0.0, 0.0],   // will be normalized
///   "spacing":   10.0,              // distance between instances (plane units)
///   "count":     3                   // total instances incl. original (≥ 2)
/// }
/// ```
/// POST /api/geometry/transform — move a solid IN PLACE by a translation
/// and/or a rotation, then rebroadcast its mesh under the SAME uuid so the
/// viewport updates the existing object (identity preserved; the kernel
/// transform mutates the solid). Rotation is applied first (about `center`,
/// default origin), then translation.
///
/// Request:
/// ```json
/// { "object": "<uuid>",
///   "translation": [dx, dy, dz],                              // optional
///   "rotation": { "axis": [x,y,z], "angle": <radians>,
///                 "center": [cx,cy,cz] } }                     // optional
/// ```
async fn transform_geometry_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::{Matrix4, Point3, Vector3};
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;
    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    // ★ UNSOUND-BASE GATE.
    refuse_unsound_base(&model_handle, &payload, "transform", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    // Build the matrices to apply, in order: rotation (about center) then
    // translation. Each is applied as its own transform_solid call.
    let mut mats: Vec<Matrix4> = Vec::new();
    if let Some(rot) = payload.get("rotation").filter(|v| v.is_object()) {
        let axis = rot
            .get("axis")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() == 3)
            .ok_or_else(|| ApiError::missing_field("rotation.axis (3 numbers)"))?;
        let [ax, ay, az] = request_values::vec3_elements("rotation.axis", axis)?;
        let av = Vector3::new(ax, ay, az);
        let len = av.magnitude();
        if !len.is_finite() || len < 1e-9 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "rotation.axis must be a non-zero finite vector".to_string(),
            ));
        }
        let axis_norm = Vector3::new(av.x / len, av.y / len, av.z / len);
        let angle = rot
            .get("angle")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| ApiError::missing_field("rotation.angle (radians)"))?;
        // Optional; omitted means rotate about the origin.
        let [cx, cy, cz] =
            request_values::optional_vec3(rot, "center", "rotation.center", [0.0; 3])?;
        let center = Point3::new(cx, cy, cz);
        let rmat = Matrix4::rotation_axis(center, axis_norm, angle).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("rotation_axis failed: {e:?}"),
            )
        })?;
        mats.push(rmat);
    }
    if let Some(t) = payload.get("translation").and_then(|v| v.as_array()) {
        if t.len() != 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "'translation' must be a 3-element array".to_string(),
            ));
        }
        let [tx, ty, tz] = request_values::vec3_elements("translation", t)?;
        mats.push(Matrix4::from_translation(&Vector3::new(tx, ty, tz)));
    }
    if mats.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "provide 'translation' and/or 'rotation'".to_string(),
        ));
    }

    // All or nothing: a rotation is taken back when the translation after it
    // is refused.
    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE.sync_scope(ack_unsound, || {
            for m in &mats {
                transform_solid(model, solid_id, *m, TransformOptions::default())
                    .map_err(ApiError::from)?;
            }
            Ok((solid_id, ()))
        })
    })
    .await?;
    let tri_mesh = done.mesh;
    let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);
    // Rebroadcast under the SAME uuid → the viewport replaces the object's
    // mesh rather than creating a duplicate.
    let params = serde_json::json!({ "object": object_uuid.to_string(), "transform": payload });
    broadcast_object_created(
        object_uuid_str,
        "Transformed",
        solid_id,
        "transform",
        &params,
        &vertices,
        &indices,
        &normals_buf,
        &face_ids,
        [0.0, 0.0, 0.0],
    );
    // AMBIENT VERIFICATION (outlier closed): a transform can drift a sketch off
    // its solid (the construction-consistency defect) — so this endpoint, which
    // previously returned a solid with NO verdict, now routes through the same
    // certified response as every other mutating op.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };
    let mut reply = serde_json::json!({
        "success": true,
        "object": object_uuid.to_string(),
        "solid_id": solid_id,
        "perception": perception,
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// A linear-pattern request, read once: commit and the preview make each
/// copy with [`linear_pattern_copy`].
struct LinearPatternPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    dir_norm: geometry_engine::math::Vector3,
    spacing: f64,
    count: u64,
}
/// Read a linear-pattern request into its plan (every wire-shape check).
fn linear_pattern_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<LinearPatternPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::Vector3;

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    let direction_arr = payload
        .get("direction")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::missing_field("direction"))?;
    if direction_arr.len() != 3 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'direction' must be a 3-element array".to_string(),
        ));
    }
    let mut dir = [0.0f64; 3];
    for (i, v) in direction_arr.iter().enumerate() {
        dir[i] = v.as_f64().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'direction[{i}]' must be a number"),
            )
        })?;
    }
    let dir_vec = Vector3::new(dir[0], dir[1], dir[2]);
    let dir_len = dir_vec.magnitude();
    if !dir_len.is_finite() || dir_len < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'direction' must be a non-zero finite vector".to_string(),
        ));
    }
    let dir_norm = Vector3::new(dir[0] / dir_len, dir[1] / dir_len, dir[2] / dir_len);

    let spacing = payload
        .get("spacing")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("spacing"))?;
    if !spacing.is_finite() || spacing <= 0.0 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'spacing' must be a positive finite number, got {spacing}"),
        ));
    }

    let count = payload
        .get("count")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| ApiError::missing_field("count"))?;
    if !(2..=512).contains(&count) {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'count' must be in [2, 512], got {count}"),
        ));
    }

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(LinearPatternPlan {
        object_uuid,
        solid_id,
        dir_norm,
        spacing,
        count,
    })
}

/// Make copy `i` (1-based) of a linear pattern on `model`: clone the base
/// and move it `i` spacings along the direction. Returns the copy's id.
fn linear_pattern_copy(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &LinearPatternPlan,
    i: u64,
) -> Result<geometry_engine::primitives::solid::SolidId, error_catalog::ApiError> {
    use error_catalog::ApiError;
    use geometry_engine::math::{Matrix4, Vector3};
    use geometry_engine::operations::deep_clone::deep_clone_solid;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    let d = plan.spacing * (i as f64);
    let translation = Vector3::new(
        plan.dir_norm.x * d,
        plan.dir_norm.y * d,
        plan.dir_norm.z * d,
    );
    let cloned = deep_clone_solid(model, plan.solid_id, None).map_err(ApiError::from)?;
    transform_solid(
        model,
        cloned,
        Matrix4::from_translation(&translation),
        TransformOptions::default(),
    )
    .map_err(ApiError::from)?;
    Ok(cloned)
}
async fn pattern_linear_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = linear_pattern_plan(&state, &payload)?;
    let (object_uuid, solid_id, dir_norm, spacing, count) = (
        plan.object_uuid,
        plan.solid_id,
        plan.dir_norm,
        plan.spacing,
        plan.count,
    );

    // ★ UNSOUND-BASE GATE. A pattern REPLICATES the base — an unsound base
    // would be copied N times, not merely inherited from once.
    refuse_unsound_base(&model_handle, &payload, "pattern/linear", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    // Every copy is made, moved and meshed on one copy of the model
    // (`atomic_op`): when one cannot be made, none is.
    let copies: Vec<(
        u64,
        u32,
        geometry_engine::tessellation::TriangleMesh,
        Uuid,
        String,
    )> = atomic_op::atomic_model_op(
        &model_handle,
        |model| {
            let mut copies = Vec::with_capacity((count as usize) - 1);
            for i in 1..count {
                // Both the clone and the move inherit from `solid_id`, so
                // every copy carries the acknowledgement, not only the first.
                let id = timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
                    .sync_scope(ack_unsound, || linear_pattern_copy(model, &plan, i))?;
                let (mesh, _) = atomic_op::display_mesh(model, id)?;
                let name = format!("Linear Pattern {} #{}", solid_id, i);
                if let Some(solid) = model.solids.get_mut(id) {
                    solid.name = Some(name.clone());
                }
                copies.push((i, id, mesh, Uuid::new_v4(), name));
            }
            Ok::<_, ApiError>(copies)
        },
        |copies, model| {
            for (_, id, _, uuid, name) in copies {
                state.register_id_mapping_in(&model_handle, *uuid, *id);
                record_set_name(&state, model.allocation_space, *id, name);
            }
        },
    )
    .await?;

    let mut emitted: Vec<String> = Vec::with_capacity(copies.len());
    for (i, new_solid_id, tri_mesh, result_uuid, display_name) in copies {
        let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);
        let result_id_str = result_uuid.to_string();
        let parameters = serde_json::json!({
            "source": object_uuid.to_string(),
            "instance": i,
            "direction": [dir_norm.x, dir_norm.y, dir_norm.z],
            "spacing": spacing,
        });

        broadcast_object_created(
            &result_id_str,
            &display_name,
            new_solid_id,
            "linear_pattern",
            &parameters,
            &vertices,
            &indices,
            &normals_buf,
            &face_ids,
            [0.0, 0.0, 0.0],
        );
        emitted.push(result_id_str);
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "source":  object_uuid.to_string(),
        "count":   emitted.len(),
        "ids":     emitted,
    })))
}

/// A circular-pattern request, read once: commit and the preview make each
/// copy with [`circular_pattern_copy`].
struct CircularPatternPlan {
    object_uuid: Uuid,
    solid_id: geometry_engine::primitives::solid::SolidId,
    axis_origin: [f64; 3],
    axis_norm: geometry_engine::math::Vector3,
    count: u64,
    total_angle: f64,
}
/// Read a circular-pattern request into its plan (every wire-shape check).
fn circular_pattern_plan(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<CircularPatternPlan, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::Vector3;

    let object_uuid_str = payload
        .get("object")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'object' is not a valid UUID: {object_uuid_str}"),
        )
    })?;

    fn read_vec3(
        payload: &serde_json::Value,
        key: &str,
        default: [f64; 3],
    ) -> Result<[f64; 3], ApiError> {
        let arr = match payload.get(key).and_then(|v| v.as_array()) {
            None => return Ok(default),
            Some(a) => a,
        };
        if arr.len() != 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{key}' must be a 3-element array"),
            ));
        }
        let mut out = [0.0f64; 3];
        for (i, v) in arr.iter().enumerate() {
            out[i] = v.as_f64().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'{key}[{i}]' must be a number"),
                )
            })?;
        }
        Ok(out)
    }

    let axis_origin = read_vec3(&payload, "axis_origin", [0.0, 0.0, 0.0])?;
    let axis = read_vec3(&payload, "axis", [0.0, 0.0, 1.0])?;
    let axis_vec = Vector3::new(axis[0], axis[1], axis[2]);
    let axis_len = axis_vec.magnitude();
    if !axis_len.is_finite() || axis_len < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'axis' must be a non-zero finite vector".to_string(),
        ));
    }
    let axis_norm = Vector3::new(axis[0] / axis_len, axis[1] / axis_len, axis[2] / axis_len);

    let count = payload
        .get("count")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| ApiError::missing_field("count"))?;
    if !(2..=512).contains(&count) {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'count' must be in [2, 512], got {count}"),
        ));
    }

    let total_angle = payload
        .get("total_angle")
        .and_then(|v| v.as_f64())
        .unwrap_or(std::f64::consts::TAU);
    if !total_angle.is_finite() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "'total_angle' must be finite (radians)".to_string(),
        ));
    }

    let solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for object={object_uuid}"),
        )
    })?;

    Ok(CircularPatternPlan {
        object_uuid,
        solid_id,
        axis_origin,
        axis_norm,
        count,
        total_angle,
    })
}

/// Make copy `i` (1-based) of a circular pattern on `model`: clone the base
/// and turn it `i` steps of `total_angle / count` about the axis.
fn circular_pattern_copy(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    plan: &CircularPatternPlan,
    i: u64,
) -> Result<geometry_engine::primitives::solid::SolidId, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::{Matrix4, Point3};
    use geometry_engine::operations::deep_clone::deep_clone_solid;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    let angle = plan.total_angle / (plan.count as f64) * (i as f64);
    let o = plan.axis_origin;
    let rot = Matrix4::rotation_axis(Point3::new(o[0], o[1], o[2]), plan.axis_norm, angle)
        .map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("rotation_axis failed: {e:?}"),
            )
        })?;
    let cloned = deep_clone_solid(model, plan.solid_id, None).map_err(ApiError::from)?;
    transform_solid(model, cloned, rot, TransformOptions::default()).map_err(ApiError::from)?;
    Ok(cloned)
}
/// POST /api/geometry/pattern/circular — replicate a solid by rotating
/// it around an axis. Equivalent to linear pattern but transforms are
/// `Matrix4::rotation_axis(origin, axis, angle * i)` for each instance.
///
/// Request:
/// ```json
/// { "object":      "<uuid>",
///   "axis_origin": [0.0, 0.0, 0.0],
///   "axis":        [0.0, 0.0, 1.0],   // will be normalized
///   "count":       6,                  // ≥ 2
///   "total_angle": 6.2831853             // radians; full circle by default
/// }
/// ```
async fn pattern_circular_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::ApiError;

    let plan = circular_pattern_plan(&state, &payload)?;
    let (object_uuid, solid_id, axis_origin, axis_norm, count, total_angle) = (
        plan.object_uuid,
        plan.solid_id,
        plan.axis_origin,
        plan.axis_norm,
        plan.count,
        plan.total_angle,
    );

    // ★ UNSOUND-BASE GATE. See the linear-pattern note above.
    refuse_unsound_base(&model_handle, &payload, "pattern/circular", &[solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    let step = total_angle / (count as f64);
    // Every copy is made, moved and meshed on one copy of the model
    // (`atomic_op`): when one cannot be made, none is.
    let copies: Vec<(
        u64,
        u32,
        geometry_engine::tessellation::TriangleMesh,
        Uuid,
        String,
    )> = atomic_op::atomic_model_op(
        &model_handle,
        |model| {
            let mut copies = Vec::with_capacity((count as usize) - 1);
            for i in 1..count {
                // Both the clone and the move inherit from `solid_id`, so
                // every copy carries the acknowledgement, not only the first.
                let id = timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
                    .sync_scope(ack_unsound, || circular_pattern_copy(model, &plan, i))?;
                let (mesh, _) = atomic_op::display_mesh(model, id)?;
                let name = format!("Circular Pattern {} #{}", solid_id, i);
                if let Some(solid) = model.solids.get_mut(id) {
                    solid.name = Some(name.clone());
                }
                copies.push((i, id, mesh, Uuid::new_v4(), name));
            }
            Ok::<_, ApiError>(copies)
        },
        |copies, model| {
            for (_, id, _, uuid, name) in copies {
                state.register_id_mapping_in(&model_handle, *uuid, *id);
                record_set_name(&state, model.allocation_space, *id, name);
            }
        },
    )
    .await?;

    let mut emitted: Vec<String> = Vec::with_capacity(copies.len());
    for (i, new_solid_id, tri_mesh, result_uuid, display_name) in copies {
        let (vertices, indices, normals_buf, face_ids) = flatten_tri_mesh(&tri_mesh);
        let result_id_str = result_uuid.to_string();
        // The copy's angle; circular_pattern_copy turns it by the same step
        // (total_angle / count) times i.
        let angle = step * (i as f64);
        let parameters = serde_json::json!({
            "source": object_uuid.to_string(),
            "instance": i,
            "axis_origin": axis_origin,
            "axis": [axis_norm.x, axis_norm.y, axis_norm.z],
            "angle": angle,
        });

        broadcast_object_created(
            &result_id_str,
            &display_name,
            new_solid_id,
            "circular_pattern",
            &parameters,
            &vertices,
            &indices,
            &normals_buf,
            &face_ids,
            [0.0, 0.0, 0.0],
        );
        emitted.push(result_id_str);
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "source":  object_uuid.to_string(),
        "count":   emitted.len(),
        "ids":     emitted,
    })))
}

/// POST /api/geometry/extrude — sketch a closed planar polygon and
/// extrude it into a solid in one shot.
///
/// Request:
/// ```json
/// { "profile":   [[x0,y0,z0], [x1,y1,z1], …],   // ≥3 unique points, closes implicitly
///   "direction": [0.0, 0.0, 1.0],                // optional, defaults to +Z
///   "distance":  5.0,
///   "name":      "MyExtrusion"                   // optional display name
/// }
/// ```
///
/// The handler builds vertices + line edges + a face from the profile
/// using kernel primitives (`VertexStore::add_or_find` + `Line::new` +
/// `EdgeStore::add` + `create_face_from_profile`), then dispatches to
/// `extrude_face`. Result is tessellated, broadcast to every WS
/// subscriber, and returned with the standard `mesh + face_ids`
/// payload.
async fn create_extrude(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::Tolerance;
    use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
    use geometry_engine::operations::OperationError;

    let profile_arr = payload
        .get("profile")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::missing_field("profile"))?;
    if profile_arr.len() < 3 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "profile needs at least 3 points to form a closed polygon (got {})",
                profile_arr.len()
            ),
        ));
    }
    let parse_pt = |v: &serde_json::Value, idx: usize| -> Result<Point3, ApiError> {
        let arr = v.as_array().ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("profile[{idx}] must be an array of 3 numbers"),
            )
        })?;
        if arr.len() != 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("profile[{idx}] needs exactly 3 numbers, got {}", arr.len()),
            ));
        }
        let coord = |i: usize| -> Result<f64, ApiError> {
            arr[i].as_f64().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("profile[{idx}][{i}] is not a number"),
                )
            })
        };
        Ok(Point3::new(coord(0)?, coord(1)?, coord(2)?))
    };
    let mut points: Vec<Point3> = Vec::with_capacity(profile_arr.len());
    for (i, v) in profile_arr.iter().enumerate() {
        points.push(parse_pt(v, i)?);
    }

    let direction = match payload.get("direction") {
        Some(d) => {
            let arr = d.as_array().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "direction must be an array of 3 numbers".to_string(),
                )
            })?;
            if arr.len() != 3 {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("direction needs 3 numbers, got {}", arr.len()),
                ));
            }
            let [dx, dy, dz] = request_values::vec3_elements("direction", arr)?;
            Vector3::new(dx, dy, dz)
        }
        None => Vector3::Z,
    };
    let distance = payload
        .get("distance")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("distance"))?;
    if !distance.is_finite() || distance.abs() < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("distance must be non-zero and finite (got {distance})"),
        ));
    }
    let display_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let tolerance = Tolerance::default();

    // The kernel's own `extrude_face` record names the transient profile face
    // this build creates — a face no replay can rebuild — so it is discarded,
    // and the self-contained `extrude_polygon` event (the polygon itself) is
    // what the timeline keeps. Replay rebuilds it through the same
    // `extrude_polygon` kernel entry.
    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |id| Some(display_name.unwrap_or_else(|| format!("Extrude {id}"))),
        |model| {
            let options = ExtrudeOptions {
                direction,
                distance,
                ..ExtrudeOptions::default()
            };
            let solid_id = atomic_op::without_inner_records(model, |model| {
                extrude_polygon(model, &points, options, tolerance)
            })
            .map_err(|e| match e {
                OperationError::InvalidInput {
                    parameter,
                    received,
                    ..
                } if parameter == "profile" => ApiError::new(ErrorCode::InvalidParameter, received),
                other => ApiError::from(other),
            })?;
            // Per-event certificate, as the sketch extrude does: the solid
            // this op produced is certified before the consolidated event is
            // recorded, so the proof rides on the event.
            let validity = model.certify_solid(solid_id);
            let volume = model.calculate_solid_volume(solid_id);
            let face_count = model.solid_outer_face_count(solid_id);
            let certificate =
                geometry_engine::operations::recorder::RecordedSolidCertificate::from_validity(
                    &validity, volume, face_count,
                );
            let profile_json: Vec<[f64; 3]> = points.iter().map(|p| [p.x, p.y, p.z]).collect();
            let record =
                geometry_engine::operations::recorder::RecordedOperation::new("extrude_polygon")
                    .with_parameters(serde_json::json!({
                        "profile": profile_json,
                        "direction": [direction.x, direction.y, direction.z],
                        "distance": distance,
                    }))
                    .with_output_solids([solid_id as u64])
                    .with_solid_certificate(certificate);
            Ok(atomic_op::Build {
                id: solid_id,
                record: Some(record),
                extra: (),
            })
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built.name.unwrap_or_default();
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();
    let parameters = serde_json::json!({
        "profile":   profile_arr,
        "direction": [direction.x, direction.y, direction.z],
        "distance":  distance,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "extrude",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    Ok(Json(serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "extrude",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    })))
}

/// Refuse a primitive-creation payload that carries keys the endpoint does
/// not read.
///
/// ★ Why this is a REFUSAL and not a warning: these endpoints take
/// `Json<serde_json::Value>` and probe keys by name, so an unrecognized key
/// was silently ignored and its parameter silently DEFAULTED. Measured
/// consequence (2026-08-08): a caller sending `"position": {x,y,z}` — a
/// plausible spelling the schema never had — got `success: true` with every
/// solid placed at the ORIGIN. A full day of kernel capability probing was
/// poisoned by it: every "bore 30mm away" was a coincident re-cut of the
/// first bore at (0,0,0), and the resulting unsound solids were initially
/// filed as a kernel defect. An accepted-but-ignored parameter is the API
/// lying about what it did — same honesty class as a header flag with no
/// chunk behind it. Constraint beats steering: the wrong call becomes
/// inexpressible instead of documented-against.
///
/// The error names every unknown key AND the accepted set, and the common
/// misspelling gets a targeted hint (`position` → `center`, with the shape
/// difference called out: this API takes `[x,y,z]` arrays, not `{x,y,z}`
/// objects).
fn refuse_unknown_keys(
    payload: &serde_json::Value,
    accepted: &'static [&'static str],
) -> Result<(), error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    let Some(obj) = payload.as_object() else {
        // Non-object payloads (null from an empty body included) are the
        // per-field parsers' problem; nothing to check here.
        return Ok(());
    };
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !accepted.contains(k))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let hint = if unknown.contains(&"position") {
        " ('position' is not a parameter here — the placement parameter is \
         'center', an [x,y,z] ARRAY, not a {x,y,z} object)"
    } else {
        ""
    };
    Err(ApiError::new(
        ErrorCode::InvalidParameter,
        format!(
            "unknown parameter(s) {unknown:?} — this endpoint accepts only \
             {accepted:?}, and an unrecognized key would otherwise be \
             silently ignored with its parameter defaulted{hint}"
        ),
    ))
}

/// POST /api/geometry/cylinder — create an ANALYTIC cylinder primitive: one
/// smooth periodic lateral face, NOT a faceted N-gon prism. This is the
/// round-bore / round-boss primitive. Because the wall is a true cylinder
/// surface, it renders smooth (no axial facet seams — KNOWN_BUGS #24) and a
/// boolean against a prismatic block uses the analytic plane∩cylinder path.
///
/// Request: `{ "center":[x,y,z], "axis":[x,y,z], "radius":r, "height":h, "name"?:s }`
/// (center defaults to origin, axis to +Z). Unknown keys are REFUSED — see
/// `refuse_unknown_keys`.
async fn create_cylinder_primitive(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};

    let arr3 = |key: &str, default: Option<[f64; 3]>| -> Result<[f64; 3], ApiError> {
        match payload.get(key) {
            Some(v) => {
                let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'{key}' must be an array of 3 numbers"),
                    )
                })?;
                request_values::vec3_elements(key, a)
            }
            None => default.ok_or_else(|| ApiError::missing_field(key)),
        }
    };
    refuse_unknown_keys(
        &payload,
        &["center", "axis", "radius", "height", "name", "fast"],
    )?;
    let c = arr3("center", Some([0.0, 0.0, 0.0]))?;
    let ax = arr3("axis", Some([0.0, 0.0, 1.0]))?;
    let radius = payload
        .get("radius")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("radius"))?;
    let height = payload
        .get("height")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("height"))?;
    if !(radius.is_finite() && radius > 0.0) || !(height.is_finite() && height > 0.0) {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "radius and height must be positive and finite".to_string(),
        ));
    }
    let display_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // All or nothing (`atomic_op`): made and meshed on a copy of the model.
    // A label nobody chose is not a name. Persisting an invented
    // "Cylinder 93" made it indistinguishable from one the builder meant, and a
    // tree cannot then separate a part from loose stock. The placeholder is
    // still needed for the viewport broadcast below, so it is computed for
    // DISPLAY and never written back to the solid; `PartSummary::named`
    // carries the difference to any reader that asks.
    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |_| display_name,
        |model| {
            let gid = TopologyBuilder::new(model)
                .create_cylinder_3d(
                    Point3::new(c[0], c[1], c[2]),
                    Vector3::new(ax[0], ax[1], ax[2]),
                    radius,
                    height,
                )
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("create_cylinder_3d failed: {e:?}"),
                    )
                })?;
            match gid {
                GeometryId::Solid(id) => Ok(atomic_op::Build::recorded(id)),
                other => Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("create_cylinder_3d returned {other:?}, expected a solid"),
                )),
            }
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built
        .name
        .unwrap_or_else(|| format!("Cylinder {result_solid_id}"));
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();
    let parameters = serde_json::json!({
        "center": c, "axis": ax, "radius": radius, "height": height,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "cylinder",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // AMBIENT VERIFICATION (outlier closed): the dedicated cylinder primitive
    // previously emitted no verdict; it now carries the full certificate.
    let durability = durability::disclosure(&state).await;
    let mut perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    // FIDELITY — THE CALIBRATION CASE. An analytic cylinder is exactly what was
    // asked for, so this block reads ~1e-16 and exists here to prove the
    // statistic is trustworthy before the loft's number is believed.
    attach_fidelity(
        &mut perception,
        &geometry_engine::queries::fidelity::cylinder_fidelity(
            &tri_mesh,
            Point3::new(c[0], c[1], c[2]),
            Vector3::new(ax[0], ax[1], ax[2]),
            radius,
            height,
        ),
    );

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "cylinder",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// POST /api/geometry/box — create an ANALYTIC box primitive placed on a frame.
/// `create_box` uses THIS instead of sketch+extrude: a sketch-extruded box
/// carries a non-canonical (Backward, inward-normal) bottom cap that breaks the
/// boolean's coincident-face dedup in unions (two such boxes → non-manifold,
/// oriented=false) — the same "inside-out" class that moved `create_cylinder`
/// onto the analytic primitive. The box is `width`×`depth` on the (u, v) frame,
/// its BASE at `center`, extruded by `height` along u×v.
///
/// Request: `{ "center":[x,y,z], "u_axis":[x,y,z], "v_axis":[x,y,z],
///             "width":w, "depth":d, "height":h, "name"?:s }`
/// (center defaults to origin, u_axis to +X, v_axis to +Y).
async fn create_box_primitive(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::Matrix4;
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};

    let arr3 = |key: &str, default: Option<[f64; 3]>| -> Result<[f64; 3], ApiError> {
        match payload.get(key) {
            Some(v) => {
                let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'{key}' must be an array of 3 numbers"),
                    )
                })?;
                request_values::vec3_elements(key, a)
            }
            None => default.ok_or_else(|| ApiError::missing_field(key)),
        }
    };
    refuse_unknown_keys(
        &payload,
        &[
            "center", "u_axis", "v_axis", "width", "depth", "height", "name", "fast",
        ],
    )?;
    let center = arr3("center", Some([0.0, 0.0, 0.0]))?;
    let u = arr3("u_axis", Some([1.0, 0.0, 0.0]))?;
    let v = arr3("v_axis", Some([0.0, 1.0, 0.0]))?;
    let num = |key: &str| -> Result<f64, ApiError> {
        payload
            .get(key)
            .and_then(|x| x.as_f64())
            .ok_or_else(|| ApiError::missing_field(key))
    };
    let width = num("width")?;
    let depth = num("depth")?;
    let height = num("height")?;
    if !(width.is_finite() && width > 0.0)
        || !(depth.is_finite() && depth > 0.0)
        || !(height.is_finite() && height > 0.0)
    {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "width, depth, height must be positive and finite".to_string(),
        ));
    }
    let display_name = payload
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());

    // All or nothing (`atomic_op`): made and meshed on a copy of the model.
    // A label nobody chose is not a name. Persisting an invented
    // "Box 93" made it indistinguishable from one the builder meant, and a
    // tree cannot then separate a part from loose stock. The placeholder is
    // still needed for the viewport broadcast below, so it is computed for
    // DISPLAY and never written back to the solid; `PartSummary::named`
    // carries the difference to any reader that asks.
    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |_| display_name,
        |model| {
            // Centered box at the origin, dims (x=width, y=depth, z=height).
            let gid = TopologyBuilder::new(model)
                .create_box_3d(width, depth, height)
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("create_box_3d failed: {e:?}"),
                    )
                })?;
            let solid_id = match gid {
                GeometryId::Solid(id) => id,
                other => {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("create_box_3d returned {other:?}, expected a solid"),
                    ))
                }
            };
            // Place the centered box on the (u, v) frame: local x→u, y→v, z→normal
            // (u×v). The local origin maps to `center + (height/2)·normal`, so the
            // box BASE rests on the plane at `center` and extrudes by `height`. For
            // the default xy plane this is a pure translation → bit-exact (no
            // frame-math ε), so it never trips the coincident-face tolerance gap.
            let uv = Vector3::new(u[0], u[1], u[2]);
            let vv = Vector3::new(v[0], v[1], v[2]);
            let nv = uv.cross(&vv).normalize().map_err(|e| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("u_axis × v_axis is degenerate: {e:?}"),
                )
            })?;
            let box_origin = Vector3::new(
                center[0] + nv.x * height / 2.0,
                center[1] + nv.y * height / 2.0,
                center[2] + nv.z * height / 2.0,
            );
            let placement = Matrix4::from_cols(uv, vv, nv, box_origin);
            transform_solid(model, solid_id, placement, TransformOptions::default()).map_err(
                |e| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("box placement transform failed: {e:?}"),
                    )
                },
            )?;
            Ok(atomic_op::Build::recorded(solid_id))
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built
        .name
        .unwrap_or_else(|| format!("Box {result_solid_id}"));
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();
    let parameters = serde_json::json!({
        "center": center, "u_axis": u, "v_axis": v,
        "width": width, "depth": depth, "height": height,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "box",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let mut perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    // FIDELITY — measured in the box's OWN (u, v, u×v) frame, not a world bbox,
    // so an arbitrarily-posed box is judged against the dimensions that were
    // actually requested. Second calibration case: an analytic box is exact.
    attach_fidelity(
        &mut perception,
        &geometry_engine::queries::fidelity::box_fidelity(
            &tri_mesh,
            Point3::new(center[0], center[1], center[2]),
            Vector3::new(u[0], u[1], u[2]),
            Vector3::new(v[0], v[1], v[2]),
            width,
            depth,
            height,
        ),
    );

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "box",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// POST /api/geometry/cone — create an ANALYTIC cone OR frustum primitive with
/// full control over placement and both radii. This is the round nozzle /
/// taper / countersink primitive. Unlike the generic `/api/geometry` "cone"
/// (true apex cone at the origin on +Z), this exposes the kernel's full
/// `create_cone_3d`: arbitrary `center`/`axis`, a non-zero `top_radius` for a
/// truncated cone (frustum), so a de Laval nozzle's convergent/divergent
/// sections can be built directly.
///
/// Request: `{ "center":[x,y,z], "axis":[x,y,z], "base_radius":rb,
///             "top_radius":rt, "height":h, "name"?:s }`
/// (center defaults to origin, axis to +Z; `top_radius` defaults to 0 = apex
/// cone). `base_radius` is the radius at `center`; `top_radius` is the radius at
/// `center + axis*height`.
async fn create_cone_primitive(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};

    let arr3 = |key: &str, default: Option<[f64; 3]>| -> Result<[f64; 3], ApiError> {
        match payload.get(key) {
            Some(v) => {
                let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'{key}' must be an array of 3 numbers"),
                    )
                })?;
                request_values::vec3_elements(key, a)
            }
            None => default.ok_or_else(|| ApiError::missing_field(key)),
        }
    };
    refuse_unknown_keys(
        &payload,
        &[
            "center",
            "axis",
            "base_radius",
            "top_radius",
            "height",
            "name",
            "fast",
        ],
    )?;
    let c = arr3("center", Some([0.0, 0.0, 0.0]))?;
    let ax = arr3("axis", Some([0.0, 0.0, 1.0]))?;
    let base_radius = payload
        .get("base_radius")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("base_radius"))?;
    let top_radius = payload
        .get("top_radius")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let height = payload
        .get("height")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("height"))?;
    if !(base_radius.is_finite() && base_radius >= 0.0)
        || !(top_radius.is_finite() && top_radius >= 0.0)
        || (base_radius == 0.0 && top_radius == 0.0)
        || !(height.is_finite() && height > 0.0)
    {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "radii must be finite and non-negative (not both zero); height must be positive"
                .to_string(),
        ));
    }

    let display_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // All or nothing (`atomic_op`): made and meshed on a copy of the model.
    // A label nobody chose is not a name. Persisting an invented
    // "Cone 93" made it indistinguishable from one the builder meant, and a
    // tree cannot then separate a part from loose stock. The placeholder is
    // still needed for the viewport broadcast below, so it is computed for
    // DISPLAY and never written back to the solid; `PartSummary::named`
    // carries the difference to any reader that asks.
    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |_| display_name,
        |model| {
            let gid = TopologyBuilder::new(model)
                .create_cone_3d(
                    Point3::new(c[0], c[1], c[2]),
                    Vector3::new(ax[0], ax[1], ax[2]),
                    base_radius,
                    top_radius,
                    height,
                )
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("create_cone_3d failed: {e:?}"),
                    )
                })?;
            match gid {
                GeometryId::Solid(id) => Ok(atomic_op::Build::recorded(id)),
                other => Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("create_cone_3d returned {other:?}, expected a solid"),
                )),
            }
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built
        .name
        .unwrap_or_else(|| format!("Cone {result_solid_id}"));
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();
    let parameters = serde_json::json!({
        "center": c, "axis": ax,
        "base_radius": base_radius, "top_radius": top_radius, "height": height,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "cone",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };
    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "cone",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// Parse the typed `profile_segments` wire array (piecewise-analytic revolve,
/// spec 2026-07-19 Slice B) into kernel `ProfileEdge`s. Entries, in loop-walk
/// order in the `[r, z]` meridian half-plane (axis at r = 0):
///
/// * `{"type":"line",  "start":[r,z], "end":[r,z]}`
/// * `{"type":"arc",   "center":[r,z], "radius", "start_angle", "end_angle", "ccw"}`
/// * `{"type":"nurbs", "degree", "control_points":[[r,z]…], "weights"?, "knots"}`
///
/// The loop auto-closes: a straight segment is appended when the last
/// endpoint differs from the first start (the same rule as the sampled
/// polyline profile; NURBS endpoints are taken from the clamped control
/// polygon ends). Geometric validity — segment continuity, closure of
/// unclamped NURBS, axis crossings — is enforced by the kernel, whose typed
/// errors the endpoint surfaces as 400s.
fn parse_revolve_profile_segments(
    raw: &[serde_json::Value],
) -> Result<Vec<geometry_engine::sketch2d::sketch_topology::ProfileEdge>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

    let bad = |i: usize, msg: String| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("profile_segments[{i}]: {msg}"),
        )
    };
    if raw.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "profile_segments must contain at least one segment".to_string(),
        ));
    }

    let pair = |v: &serde_json::Value| -> Option<[f64; 2]> {
        let a = v.as_array()?;
        if a.len() != 2 {
            return None;
        }
        let x = a[0].as_f64()?;
        let y = a[1].as_f64()?;
        (x.is_finite() && y.is_finite()).then_some([x, y])
    };
    let num = |seg: &serde_json::Value, key: &str| -> Option<f64> {
        seg.get(key)
            .and_then(|v| v.as_f64())
            .filter(|x| x.is_finite())
    };

    let mut edges: Vec<ProfileEdge> = Vec::with_capacity(raw.len() + 1);
    let mut endpoints: Vec<([f64; 2], [f64; 2])> = Vec::with_capacity(raw.len());
    for (i, seg) in raw.iter().enumerate() {
        let ty = seg
            .get("type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| bad(i, "missing 'type' (one of: line, arc, nurbs)".to_string()))?;
        match ty {
            "line" => {
                let start = seg
                    .get("start")
                    .and_then(pair)
                    .ok_or_else(|| bad(i, "line needs finite 'start': [r, z]".to_string()))?;
                let end = seg
                    .get("end")
                    .and_then(pair)
                    .ok_or_else(|| bad(i, "line needs finite 'end': [r, z]".to_string()))?;
                endpoints.push((start, end));
                edges.push(ProfileEdge::Line { start, end });
            }
            "arc" => {
                let center = seg
                    .get("center")
                    .and_then(pair)
                    .ok_or_else(|| bad(i, "arc needs finite 'center': [r, z]".to_string()))?;
                let radius = num(seg, "radius")
                    .filter(|r| *r > 0.0)
                    .ok_or_else(|| bad(i, "arc needs finite 'radius' > 0".to_string()))?;
                let start_angle = num(seg, "start_angle").ok_or_else(|| {
                    bad(i, "arc needs finite 'start_angle' (radians)".to_string())
                })?;
                let end_angle = num(seg, "end_angle")
                    .ok_or_else(|| bad(i, "arc needs finite 'end_angle' (radians)".to_string()))?;
                let ccw = seg
                    .get("ccw")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| bad(i, "arc needs boolean 'ccw'".to_string()))?;
                endpoints.push((
                    [
                        center[0] + radius * start_angle.cos(),
                        center[1] + radius * start_angle.sin(),
                    ],
                    [
                        center[0] + radius * end_angle.cos(),
                        center[1] + radius * end_angle.sin(),
                    ],
                ));
                edges.push(ProfileEdge::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                    ccw,
                });
            }
            "nurbs" => {
                let degree = seg
                    .get("degree")
                    .and_then(|v| v.as_u64())
                    .filter(|d| (1..=7).contains(d))
                    .ok_or_else(|| bad(i, "nurbs needs integer 'degree' in 1..=7".to_string()))?
                    as usize;
                let cps_raw = seg
                    .get("control_points")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| {
                        bad(i, "nurbs needs 'control_points': [[r, z], …]".to_string())
                    })?;
                let mut control_points = Vec::with_capacity(cps_raw.len());
                for p in cps_raw {
                    control_points.push(pair(p).ok_or_else(|| {
                        bad(
                            i,
                            "each nurbs control point must be finite [r, z]".to_string(),
                        )
                    })?);
                }
                if control_points.len() < degree + 1 {
                    return Err(bad(
                        i,
                        format!(
                            "nurbs of degree {degree} needs at least {} control points, got {}",
                            degree + 1,
                            control_points.len()
                        ),
                    ));
                }
                let weights = match seg.get("weights") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(v) => {
                        let arr = v.as_array().ok_or_else(|| {
                            bad(i, "nurbs 'weights' must be an array of numbers".to_string())
                        })?;
                        let mut w = Vec::with_capacity(arr.len());
                        for x in arr {
                            let x = x
                                .as_f64()
                                .filter(|x| x.is_finite() && *x > 0.0)
                                .ok_or_else(|| {
                                    bad(i, "nurbs weights must be finite and > 0".to_string())
                                })?;
                            w.push(x);
                        }
                        if w.len() != control_points.len() {
                            return Err(bad(
                                i,
                                format!(
                                    "nurbs weights count {} must equal control point count {}",
                                    w.len(),
                                    control_points.len()
                                ),
                            ));
                        }
                        Some(w)
                    }
                };
                let knots_raw = seg
                    .get("knots")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| bad(i, "nurbs needs 'knots': [f64, …]".to_string()))?;
                let mut knots = Vec::with_capacity(knots_raw.len());
                for k in knots_raw {
                    knots.push(
                        k.as_f64().filter(|k| k.is_finite()).ok_or_else(|| {
                            bad(i, "nurbs knots must be finite numbers".to_string())
                        })?,
                    );
                }
                let first = control_points[0];
                let last = control_points[control_points.len() - 1];
                endpoints.push((first, last));
                edges.push(ProfileEdge::Nurbs {
                    degree,
                    control_points,
                    weights,
                    knots,
                });
            }
            other => {
                return Err(bad(
                    i,
                    format!("unknown segment type '{other}' (expected line, arc or nurbs)"),
                ));
            }
        }
    }

    // Auto-close (same rule as the sampled polyline profile).
    if let (Some(&(first_start, _)), Some(&(_, last_end))) = (endpoints.first(), endpoints.last()) {
        let gap = ((first_start[0] - last_end[0]).powi(2) + (first_start[1] - last_end[1]).powi(2))
            .sqrt();
        if gap > 1e-9 {
            edges.push(ProfileEdge::Line {
                start: last_end,
                end: first_start,
            });
        }
    }
    Ok(edges)
}

/// The thread `POST /api/geometry/revolve` is asked for by `pitch` and `turns`;
/// `None` where it names neither. One without the other, or beside a key that
/// says how a plain revolve is made, is refused: ignoring either would answer
/// with another part than the one asked for.
fn thread_spec(
    payload: &serde_json::Value,
    arr3: &dyn Fn(&str, [f64; 3]) -> Result<[f64; 3], error_catalog::ApiError>,
) -> Result<Option<geometry_engine::operations::thread::ThreadSpec>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    let bad = |what: String| ApiError::new(ErrorCode::InvalidParameter, what);
    let given = |key: &str| payload.get(key).filter(|v| !v.is_null());
    if !["pitch", "turns", "left_handed"]
        .iter()
        .any(|k| given(k).is_some())
    {
        return Ok(None);
    }
    let above_zero = |key: &str| {
        given(key)
            .and_then(|v| v.as_f64())
            .filter(|x| x.is_finite() && *x > 0.0)
            .ok_or_else(|| {
                bad(format!(
                    "a helical revolve (a thread) needs both 'pitch' (mm a turn) and 'turns', each \
                     a number above zero; '{key}' is not one"
                ))
            })
    };
    let (pitch, turns) = (above_zero("pitch")?, above_zero("turns")?);
    let left = match given("left_handed") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| bad("'left_handed' must be true or false".to_string()))?,
    };
    for key in [
        "profile_segments",
        "angle_deg",
        "segments",
        "smooth",
        "bore_radius",
        "wall_thickness",
    ] {
        if given(key).is_some() {
            return Err(bad(format!(
                "'{key}' says how a plain revolve is made and has no meaning for a helical one (a thread): give \
                 'profile' (straight sides), 'pitch' and 'turns'"
            )));
        }
    }
    let profile: Vec<[f64; 2]> = given("profile")
        .ok_or_else(|| ApiError::missing_field("profile"))
        .and_then(|v| {
            serde::Deserialize::deserialize(v)
                .map_err(|_| bad("'profile' must be a list of [r, z] points".to_string()))
        })?;
    let [ox, oy, oz] = arr3("axis_origin", [0.0; 3])?;
    let [ax, ay, az] = arr3("axis_direction", [0.0, 0.0, 1.0])?;
    let (axis, out, _) = geometry_engine::operations::revolve::axis_frame(Vector3::new(ax, ay, az))
        .map_err(|e| bad(format!("revolve axis_direction invalid: {e:?}")))?;
    let rise = pitch / std::f64::consts::TAU;
    Ok(Some(geometry_engine::operations::thread::ThreadSpec {
        origin: Point3::new(ox, oy, oz),
        axis,
        out,
        profile,
        rise: if left { -rise } else { rise },
        from: 0.0,
        to: turns * std::f64::consts::TAU,
    }))
}

/// POST /api/geometry/revolve — build a SOLID OF REVOLUTION from a closed
/// meridian profile. This is the correct primitive for any axisymmetric part
/// (nozzles, pulleys, bottles, rocket engines): one profile revolved 360°
/// yields the whole body — including hollows — as a single clean surface of
/// revolution, with NO booleans (so no coincident-rim weld cost) and a
/// structured ring×station mesh (no chaotic CDT on the inner walls).
///
/// Request: `{ "profile": [[r,z], …], "axis_origin"?:[x,y,z],
///             "axis_direction"?:[x,y,z], "angle_deg"?:f64, "segments"?:u32,
///             "name"?:s }`
///
/// OR (piecewise-analytic, spec 2026-07-19): `{ "profile_segments":
/// [{type:"line"|"arc"|"nurbs", …}, …], … }` — typed segments revolve to
/// EXACT per-segment surfaces (line → cylinder/cone/plane, arc →
/// torus/sphere, nurbs → one smooth revolved wall). Full-360° only;
/// mutually exclusive with `profile` / `smooth` / `bore_radius` /
/// `wall_thickness` (typed refusals name the limitation). See
/// [`parse_revolve_profile_segments`] for the exact wire shape.
/// The profile is a closed polygon in the meridian half-plane: each `[r,z]` is
/// (radius-from-axis, height-along-axis). Points are placed at `(r,0,z)` and
/// revolved about the axis (default +Z through the origin, full 360°). The loop
/// auto-closes (last→first); give ≥3 points, all with r ≥ 0, non-self-
/// intersecting. A hollow part is one profile whose outline traces the wall
/// cross-section (outer contour out, inner contour back).
///
/// `pitch` (mm a turn) with `turns` (any number above zero, whole or not), and
/// `left_handed` where it is, raise the profile along the axis as it turns: a
/// thread's ridge or the groove that cuts one, its flanks helicoids and its
/// edges helices ([`thread_spec`]). The profile is then the section of the one
/// ridge, clear of the axis.
///
/// Unknown keys are REFUSED (`refuse_unknown_keys`).
async fn create_revolve_primitive(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::revolve::{
        axis_frame, revolve_profile_regions_strict, revolve_sampled_dispatch, RevolveOptions,
    };

    let arr3 = |key: &str, default: [f64; 3]| -> Result<[f64; 3], ApiError> {
        match payload.get(key) {
            Some(v) => {
                let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'{key}' must be an array of 3 numbers"),
                    )
                })?;
                request_values::vec3_elements(key, a)
            }
            None => Ok(default),
        }
    };

    // Unknown-key guard (see `refuse_unknown_keys`). Revolve shipped
    // without one, so every plausible misspelling — `pitch_mm`, `axis`,
    // `profile_points` — was accepted and silently defaulted.
    refuse_unknown_keys(
        &payload,
        &[
            "profile",
            "profile_segments",
            "axis_origin",
            "axis_direction",
            "angle_deg",
            "segments",
            "smooth",
            "bore_radius",
            "wall_thickness",
            "pitch",
            "turns",
            "left_handed",
            "name",
            "fast",
        ],
    )?;

    let thread = thread_spec(&payload, &arr3)?;

    // Typed piecewise-analytic profile (spec 2026-07-19 Slice B): each
    // segment revolves to its EXACT surface (line → cylinder/cone/plane,
    // arc → torus/sphere, nurbs → smooth revolved wall). Mutually
    // exclusive with the sampled `profile` polyline.
    let profile_segments = match payload.get("profile_segments") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "'profile_segments' must be an array of typed segment objects".to_string(),
                )
            })?;
            Some(parse_revolve_profile_segments(arr)?)
        }
    };
    if profile_segments.is_some() && payload.get("profile").is_some_and(|v| !v.is_null()) {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "give exactly one of 'profile' (sampled [r,z] polyline) or \
             'profile_segments' (typed analytic segments), not both"
                .to_string(),
        ));
    }

    let profile: Option<Vec<(f64, f64)>> = if profile_segments.is_some() {
        None
    } else {
        let profile_raw = payload
            .get("profile")
            .and_then(|v| v.as_array())
            .ok_or_else(|| ApiError::missing_field("profile"))?;
        if profile_raw.len() < 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "profile needs at least 3 [r,z] points".to_string(),
            ));
        }
        let mut profile: Vec<(f64, f64)> = Vec::with_capacity(profile_raw.len());
        for p in profile_raw {
            let pair = p.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "each profile point must be [r, z]".to_string(),
                )
            })?;
            let r = pair[0].as_f64().unwrap_or(f64::NAN);
            let z = pair[1].as_f64().unwrap_or(f64::NAN);
            if !r.is_finite() || !z.is_finite() || r < -1e-9 {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("profile point [{r}, {z}] invalid (r must be finite and >= 0)"),
                ));
            }
            profile.push((r, z));
        }
        Some(profile)
    };

    let axis_origin = arr3("axis_origin", [0.0, 0.0, 0.0])?;
    let axis_dir = arr3("axis_direction", [0.0, 0.0, 1.0])?;
    let angle_deg = payload
        .get("angle_deg")
        .and_then(|v| v.as_f64())
        .unwrap_or(360.0);
    let segments = payload
        .get("segments")
        .and_then(|v| v.as_u64())
        .unwrap_or(48)
        .clamp(3, 512) as u32;
    let display_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    // Smooth (NURBS-spline) wall: treat `profile` as the OUTER wall, fit a smooth
    // curve through it, and hollow it with `bore_radius` so the revolved wall is
    // ONE smooth surface instead of a faceted polyline (#9 — the nozzle wall).
    let smooth = payload
        .get("smooth")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let bore_radius = payload
        .get("bore_radius")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    // Smooth CONTOURED shell (Rao nozzle / vessel): `profile` is the INNER flow
    // contour; the outer wall is offset radially by `wall_thickness`. BOTH walls
    // are fit as NURBS and revolved → one smooth SurfaceOfRevolution each (exact
    // circles, smooth contour, no band rings, no loft seam).
    let wall_thickness = payload
        .get("wall_thickness")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    // Typed-profile refusals (honest, BEFORE any kernel mutation): the
    // analytic-band builder is full-revolution-only, and the smooth /
    // bore / wall fitting modes consume the sampled polyline form.
    if profile_segments.is_some() {
        if smooth || bore_radius > 0.0 || wall_thickness > 0.0 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "'profile_segments' is mutually exclusive with 'smooth' / \
                 'bore_radius' / 'wall_thickness': typed segments already carry \
                 exact per-segment geometry (use a 'nurbs' segment for a smooth \
                 wall)"
                    .to_string(),
            ));
        }
        if (angle_deg - 360.0).abs() > 1e-9 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "typed 'profile_segments' revolve full-360° only: the exact \
                     analytic bands (cylinder/cone/torus/sphere/revolved-spline) \
                     have no partial-angle form yet, got angle_deg = {angle_deg}; \
                     use the sampled 'profile' polyline for partial revolves"
                ),
            ));
        }
    }

    // DURABILITY Slice 1.2: revolve builds through the kernel entries whose
    // internal `revolve_face`/boolean steps reference SESSION-LOCAL profile
    // faces — ids that were never emitted as recorded outputs, so a
    // per-`revolve_face` event cannot be faithfully replayed at boot (it would
    // revolve whatever unrelated live face happened to share that id — a silent
    // wrong-solid / no-op). Discard those inner records and emit ONE
    // self-contained, replayable event below (mirrors the csketch revolve
    // route).
    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |id| {
            Some(
                display_name
                    .clone()
                    .unwrap_or_else(|| format!("Revolve {id}")),
            )
        },
        |model| {
            let solid_id = atomic_op::without_inner_records(model, |model| {
                let built = if let Some(spec) = &thread {
                    geometry_engine::operations::thread::helical_sweep(model, spec).map_err(
                        |e| ApiError::new(ErrorCode::InvalidParameter, format!("thread: {e}")),
                    )?
                } else if let Some(edges) = &profile_segments {
                    // Piecewise-analytic revolve (spec 2026-07-19 Slice B): lift the
                    // [r,z] segments through the SAME axis frame as revolve_meridian
                    // (r along ê1, z along the axis; axis at r = 0) and dispatch to the
                    // STRICT typed kernel entry — a failed analytic build surfaces its
                    // error, never a silent facet fallback.
                    let (axis, e1, _e2) =
                        axis_frame(Vector3::new(axis_dir[0], axis_dir[1], axis_dir[2])).map_err(
                            |e| {
                                ApiError::new(
                                    ErrorCode::InvalidParameter,
                                    format!("revolve axis_direction invalid: {e:?}"),
                                )
                            },
                        )?;
                    let region = geometry_engine::operations::extrude::ProfileRegion {
                        outer: geometry_engine::operations::extrude::ProfileLoop::Edges(
                            edges.clone(),
                        ),
                        holes: Vec::new(),
                    };
                    revolve_profile_regions_strict(
                        model,
                        Point3::new(axis_origin[0], axis_origin[1], axis_origin[2]),
                        e1,
                        axis,
                        &[region],
                        [0.0, 0.0],
                        [0.0, 1.0],
                        std::f64::consts::TAU,
                        segments,
                        geometry_engine::math::Tolerance::default(),
                    )
                    .map_err(|e| {
                        ApiError::new(
                            ErrorCode::InvalidParameter,
                            format!("typed analytic revolve failed: {e:?}"),
                        )
                    })?
                } else if let Some(profile) = &profile {
                    // Parametric revolve: revolve the (r, z) meridian AND retain it as the
                    // part's construction geometry, so the part remembers how it was made and
                    // its profile is recoverable + editable (the #25 edit→regenerate loop).
                    // `revolve_sampled_dispatch` is the SINGLE mode-selection shared with the
                    // `revolve_meridian` replay arm — the live build and its durable replay
                    // run the identical kernel entry.
                    let opts = RevolveOptions {
                        axis_origin: Point3::new(axis_origin[0], axis_origin[1], axis_origin[2]),
                        axis_direction: Vector3::new(axis_dir[0], axis_dir[1], axis_dir[2]),
                        angle: angle_deg.to_radians(),
                        segments,
                        ..Default::default()
                    };
                    revolve_sampled_dispatch(
                        model,
                        profile,
                        smooth,
                        bore_radius,
                        wall_thickness,
                        opts,
                    )
                    .map_err(|e| {
                        ApiError::new(
                            ErrorCode::InvalidParameter,
                            format!("revolve failed: {e:?}"),
                        )
                    })?
                } else {
                    // Unreachable by construction (`profile` is Some exactly when
                    // `profile_segments` is None), kept as an honest typed error
                    // rather than a panic path.
                    return Err(ApiError::missing_field("profile"));
                };
                Ok::<_, ApiError>(built)
            })?;
            // The replayable record — everything needed to rebuild this solid from an
            // empty model, applied through the SAME kernel entry (no session-local ids).
            // The typed path records `revolve_typed` (piecewise-analytic strict); the
            // sampled path records `revolve_meridian` (carrying the mode flags so replay
            // selects the identical `revolve_sampled_dispatch` branch).
            let record = if let Some(spec) = &thread {
                let mut params = spec.recorded();
                if let (Some(p), Some(name)) = (params.as_object_mut(), &display_name) {
                    p.insert("name".into(), serde_json::json!(name));
                }
                geometry_engine::operations::recorder::RecordedOperation::new("helical_sweep")
                    .with_parameters(params)
                    .with_output_solids([solid_id as u64])
            } else if let Some(edges) = &profile_segments {
                geometry_engine::operations::recorder::RecordedOperation::new("revolve_typed")
                    .with_parameters(serde_json::json!({
                        "profile_segments": edges,
                        "axis_origin": axis_origin,
                        "axis_direction": axis_dir,
                        "angle_deg": angle_deg,
                        "segments": segments,
                        "name": display_name,
                    }))
                    .with_output_solids([solid_id as u64])
            } else {
                geometry_engine::operations::recorder::RecordedOperation::new("revolve_meridian")
                    .with_parameters(serde_json::json!({
                        "profile": profile,
                        "axis_origin": axis_origin,
                        "axis_direction": axis_dir,
                        "angle_deg": angle_deg,
                        "segments": segments,
                        "smooth": smooth,
                        "bore_radius": bore_radius,
                        "wall_thickness": wall_thickness,
                        "name": display_name,
                    }))
                    .with_output_solids([solid_id as u64])
            };
            Ok(atomic_op::Build {
                id: solid_id,
                record: Some(record),
                extra: (),
            })
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built.name.unwrap_or_default();
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();

    // Persist the generating profile (replay-proof) so it is always recoverable
    // via GET /api/agent/parts/{id}/profile for the edit→regenerate loop. A
    // typed-segment part carries no sampled polyline — persisting a fake one
    // would misrepresent the part, so only the polyline path registers here.
    // Nor does a thread: turned from its profile alone it would be a ring.
    if let Some(profile) = profile.as_ref().filter(|_| thread.is_none()) {
        state.solid_profiles.insert(
            result_solid_id,
            profile.iter().map(|&(r, z)| [r, z]).collect(),
        );
    }
    let parameters = serde_json::json!({
        "profile": profile,
        "profile_segments": profile_segments,
        "pitch": payload.get("pitch"), "turns": payload.get("turns"),
        "left_handed": payload.get("left_handed"),
        "axis_origin": axis_origin, "axis_direction": axis_dir,
        "angle_deg": angle_deg, "segments": segments,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "revolve",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // Feedback-as-default: a self-intersecting / axis-touching profile can yield
    // an unsound solid, so revolve reports its own SOUND (B-Rep) verdict.
    let durability = durability::disclosure(&state).await;
    let mut perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    // FIDELITY — the requested meridian's extents against the solid of
    // revolution actually built. Only the SAMPLED `[r,z]` profile carries
    // extents that can be read off the request: a typed `profile_segments`
    // arc's extreme radius is NOT one of its endpoints, so deriving "requested
    // r_max" from segment endpoints would be a guess. That arm reports a stated
    // gap instead — absent with a reason, never a fabricated number.
    let revolve_report = match profile.as_deref() {
        Some(points) => geometry_engine::queries::fidelity::revolve_fidelity(
            &tri_mesh,
            Point3::new(axis_origin[0], axis_origin[1], axis_origin[2]),
            Vector3::new(axis_dir[0], axis_dir[1], axis_dir[2]),
            points,
        ),
        None => {
            let mut report = geometry_engine::queries::fidelity::FidelityReport::new("revolve");
            report.gap(
                "meridian_max_radius,meridian_axial_extent",
                "the profile was given as typed analytic 'profile_segments'; an arc \
                 segment's extreme radius is not one of its endpoints, so the requested \
                 extents are not derivable from the request without evaluating each \
                 segment — not measured in this slice, and not guessed",
            );
            report
        }
    };
    attach_fidelity(&mut perception, &revolve_report);

    // An argument the build does not honour is said so, never silently
    // dropped (CADGenBench 105 #175/#176: `segments: 36` for a part named
    // `..._poly36` came back smooth, and nothing said so). `segments` never
    // shapes a revolve: every revolved wall is an exact surface of
    // revolution, split into `segments` faces on the per-segment path and
    // not split at all on the analytic-band path.
    if let (Some(requested), serde_json::Value::Object(map)) = (
        payload.get("segments").filter(|v| !v.is_null()),
        &mut perception,
    ) {
        map.insert(
            "argument_notes".to_string(),
            serde_json::json!([{
                "argument": "segments",
                "requested": requested,
                "shapes_the_solid": false,
                "why": "every revolved wall is an exact surface of revolution: `segments` only \
                        splits a wall into faces on the per-segment build path (the analytic \
                        path does not split it at all), so it never makes a faceted or \
                        polygonal solid. For an N-sided body, sketch the polygon and extrude \
                        it, or cut flats into the revolved part.",
            }]),
        );
    }

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "revolve",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// POST /api/geometry/import_step — reconstruct B-Rep solids from a STEP
/// (ISO 10303-21) exchange structure supplied inline and splice them
/// into the live session model.
///
/// Request: `{ "content": "ISO-10303-21;…", "name"?: "label" }` OR
/// `{ "path": "C:/…/part.step", "name"?: "label" }`.
/// `content` is the full text of a STEP file (AP203 / AP214 / AP242);
/// `path` is a filesystem path the SERVER reads directly (#34 — a real
/// CAD STEP export runs 10-500MB, so routing it through the client as
/// inline JSON `content` is both wasteful and hits the HTTP body-size
/// ceiling twice — once client→proxy, once here — for no benefit when
/// the file already lives on a disk this process can read).
///
/// Mirrors the export endpoint's shape: the geometry kernel
/// reconstructs a genuine shared B-Rep via the phased import handlers
/// (`export_engine::formats::step`), every materialised solid is
/// validated (`validate_solid_scoped`, folded into `report.ok`), then
/// each solid is merged into the live `BRepModel`, registered with a
/// fresh object UUID, tessellated, and broadcast to viewport clients —
/// exactly as `create_*` primitives are. The structured
/// [`export_engine::ImportReport`] is returned verbatim so the agent
/// sees the reconstruct-coverage matrix and any unsupported entities.
async fn import_step_geometry(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};

    // Sanity ceiling for a server-local `path` read: generous for any
    // real CAD STEP export, small enough that a caller pointing at the
    // wrong (huge) file gets a clear error instead of a multi-minute
    // stall reading it into memory.
    const MAX_STEP_FILE_BYTES: u64 = 512 * 1024 * 1024; // 512MB

    let path_field = payload.get("path").and_then(|v| v.as_str());
    let content_field = payload.get("content").and_then(|v| v.as_str());

    // `raw` is the file's exact bytes — what the document stores and what a
    // replay of this import re-reads; `content` is their decoded text.
    let (content, raw): (String, Vec<u8>) = if let Some(c) = content_field {
        (c.to_string(), c.as_bytes().to_vec())
    } else if let Some(p) = path_field {
        let metadata = tokio::fs::metadata(p).await.map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("cannot read STEP file at path {p:?}: {e}"),
            )
        })?;
        if !metadata.is_file() {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("path {p:?} is not a regular file"),
            ));
        }
        if metadata.len() > MAX_STEP_FILE_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "STEP file at {p:?} is {} bytes, exceeds the {MAX_STEP_FILE_BYTES}-byte import ceiling",
                    metadata.len()
                ),
            ));
        }
        // Bytes, not `read_to_string`: real exporters write part names in the
        // local code page, and a strict UTF-8 read refused whole assemblies
        // over a name (see `decode_step_bytes`).
        let bytes = tokio::fs::read(p).await.map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("failed to read STEP file at {p:?}: {e}"),
            )
        })?;
        (
            export_engine::formats::step::parser::decode_step_bytes(bytes.clone()),
            bytes,
        )
    } else {
        return Err(ApiError::missing_field(
            "content or path (STEP file text or a server-readable file location)",
        ));
    };
    let base_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    // What the parts came from, as a reader would name it: the file's name
    // when the server read a path, else a caller-supplied `filename` (a
    // browser drag-drop sends content plus the dropped file's name).
    let source_label = path_field
        .and_then(|p| std::path::Path::new(p).file_name())
        .map(|f| f.to_string_lossy().to_string())
        .or_else(|| {
            payload
                .get("filename")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "pasted STEP".to_string());

    // Reconstruct into a fresh model + honest report. This is a pure CPU
    // pass (parse → dispatch → validate) once `content` is in memory —
    // the only file I/O is the optional `path` read above.
    //
    // Minutes of CPU on a large assembly, so it runs on the blocking pool,
    // not an async worker. A request dropped here lands nothing: the model
    // is untouched until the splice below.
    let engine = state.export_engine.clone();
    let import_label = source_label.clone();
    let (imported, mut report) = tokio::task::spawn_blocking(move || {
        // Certified ONCE, below, in the document the parts land in --
        // not here as well (that ran every check twice).
        engine.import_step_content_uncertified(&content, &import_label)
    })
    .await
    .map_err(|e| ApiError::new(ErrorCode::Internal, format!("STEP import task failed: {e}")))?
    .map_err(|e| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("STEP import failed: {e:?}"),
        )
    })?;

    if imported.solids.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "STEP file produced no solids (roots_resolved={}, unsupported entities: {:?})",
                report.roots_resolved, report.counts.unsupported
            ),
        ));
    }

    // The file's exact bytes go into the document's store BEFORE the model
    // is touched: the history names them, and replaying it re-imports from
    // them. A store that cannot keep them refuses the import.
    let stored = import_blobs::store(
        &state,
        import_blobs::ImportFormat::Step,
        raw,
        &source_label,
        base_name.as_deref(),
    )
    .await?;

    // Splice the reconstructed solids into the live session model
    // (remapping ids so they don't collide with existing parts), record the
    // import step, then register + broadcast each one exactly like a
    // primitive create.
    let (objects, certificates) = splice_imported_model(
        &state,
        &model_handle,
        imported,
        stored,
        base_name,
        "import_step",
        "step_import",
    )
    .await?;
    // The report's verdicts are the document's certificates -- the same ones
    // each object's perception reports -- keyed by the ids the parts have
    // now.
    export_engine::formats::step::apply_certificates(&mut report, &certificates);
    // Kernel Lens: keep what the importer decided, by face persistent id --
    // the ids the merged faces still carry -- for `GET /api/lens/{part}`.
    state.lens.record(&report.lens);

    let mut reply = serde_json::json!({
        "success": report.ok,
        "objects": objects,
        "report": report,
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// IMP-1: merge an imported model into the live session and register every
/// solid it brings, as ONE unit that a dropped request cannot cut in half.
///
/// The work runs in a detached task the request only awaits: when a client
/// hangs up (axum drops the handler future), the task still finishes, so
/// the model never holds solids the scene does not show. Before this, a
/// robot-arm import cut at the client's timeout left 33 of 572 parts
/// registered while the model held all of them. A server crash mid-import
/// is a durability question, not this one.
async fn splice_imported_model(
    state: &AppState,
    model_handle: &reconcile_task::ModelHandle,
    imported: geometry_engine::primitives::topology_builder::BRepModel,
    stored: import_blobs::StoredImport,
    base_name: Option<String>,
    object_type: &'static str,
    source: &'static str,
) -> Result<(Vec<serde_json::Value>, ImportCertificates), error_catalog::ApiError> {
    let state = state.clone();
    let model_handle = model_handle.clone();
    // The request's bound document (`X-Roshera-Document`) is a task-local of
    // the REQUEST task; it does not cross `tokio::spawn`. Carried into the
    // detached task so the import step and its `set_name` steps persist under
    // the same document `import_blobs::store` kept the file's bytes under —
    // otherwise the step would land in the ambient document, the blob in the
    // bound one, and the next open of either would refuse the import.
    let bound_document = timeline_engine::recorder_bridge::DOCUMENT_OVERRIDE
        .try_with(Clone::clone)
        .ok();
    // The request's ACTION does not cross `tokio::spawn` either. Carried for
    // the same reason: the import step and the `set_name` steps after it are
    // this request's one action -- one undo takes them together, and the
    // reply finds its timeline step by it (`recorded_step`). Without it they
    // were recorded with no action at all.
    let action = timeline_engine::recorder_bridge::ACTION_OVERRIDE
        .try_with(|a| *a)
        .ok();
    let splice = async move {
        // The import step is recorded under the same lock as the merge, so no
        // other operation's event can land between the parts and their step,
        // and before the `set_name` steps that name them.
        let new_solid_ids: Vec<u32> = atomic_op::atomic_model_op(
            &model_handle,
            |model| {
                Ok::<_, error_catalog::ApiError>(export_engine::formats::step::merge_solids_into(
                    model, &imported,
                ))
            },
            |ids, model| import_blobs::record(&state, &stored, model, ids),
        )
        .await?;
        let registered = register_imported_solids(
            &state,
            &model_handle,
            &new_solid_ids,
            base_name.as_deref(),
            object_type,
            source,
        )
        .await;
        if registered.is_err() {
            // The parts landed but could not be certified, so none was given
            // a uuid: they would stand in the model as bodies nothing can
            // name. They are deleted, and the deletes recorded.
            for solid_id in &new_solid_ids {
                if let Err(e) = delete_solid_core(&state, &model_handle, None, *solid_id).await {
                    tracing::error!(target: "import", solid_id, error = %e.error, "imported body not removed");
                }
            }
        }
        registered
    };
    let splice = async move {
        match action {
            Some(id) => {
                timeline_engine::recorder_bridge::ACTION_OVERRIDE
                    .scope(id, splice)
                    .await
            }
            None => splice.await,
        }
    };
    tokio::spawn(async move {
        match bound_document {
            Some(document) => {
                timeline_engine::recorder_bridge::DOCUMENT_OVERRIDE
                    .scope(document, splice)
                    .await
            }
            None => splice.await,
        }
    })
    .await
    .map_err(|e| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::Internal,
            format!("import splice task failed: {e}"),
        )
    })?
}

/// Splice-registration shared by the geometry import routes
/// (`/api/geometry/import_step`, `/api/geometry/import_ros`): name each
/// freshly merged solid, FULL-certify the batch (ignore any fast/verify
/// preference), tessellate, mint + register an object UUID, and broadcast
/// to viewport clients exactly like a `create_*` primitive. An imported
/// file is UNTRUSTED external input — the exact case where the lightweight
/// seed's "valid B-Rep ⟹ watertight" shortcut lies (a re-imported blend rim
/// can be B-Rep-valid yet tessellate open). The certificate makes the
/// per-object `perception.sound`/`watertight`/`brep_valid` the TRUE mesh
/// verdict. One loop, two callers — the import paths cannot drift.
///
/// IMP-2: the batch is certified with ONE model-wide validation sweep
/// (`certify_solids`), on the blocking pool under one write lock, instead of
/// one sweep per part under a lock per part (quadratic in the part count).
/// The response carries each part's id, name, placement and verdict — not
/// its mesh: neither client reads it, and 572 meshes held as JSON values
/// ran the server out of memory. Meshes reach viewers through the
/// broadcast and the scene snapshot.
/// Each registered part's certificate, in registration order.
type ImportCertificates = Vec<(
    u32,
    geometry_engine::primitives::provenance::ValidityCertificate,
)>;

async fn register_imported_solids(
    state: &AppState,
    model_handle: &reconcile_task::ModelHandle,
    new_solid_ids: &[u32],
    base_name: Option<&str>,
    object_type: &str,
    source: &str,
) -> Result<(Vec<serde_json::Value>, ImportCertificates), error_catalog::ApiError> {
    // Read once for the whole splice — the document's durability status
    // cannot change mid-request.
    let durability = durability::disclosure(state).await;

    // Names FIRST, in one lock. A part an assembly placed keeps the name the
    // FILE gave it (its product, plus the use when it repeats); single-body
    // imports keep the caller's label. Writing a name is a mutable touch that
    // clears the solid's cached certificate, so naming after certifying would
    // leave every part uncertified in the snapshot. Same writes as
    // `atomic_op::create_solid`, batched.
    let (space, named) = {
        let mut model = model_handle.write().await;
        let mut named = Vec::with_capacity(new_solid_ids.len());
        for (i, &solid_id) in new_solid_ids.iter().enumerate() {
            let Some(solid) = model.solids.get(solid_id) else {
                continue;
            };
            let kernel_name = solid.name.clone().filter(|n| !n.trim().is_empty());
            let occurrence = model.solid_occurrence(solid_id).cloned();
            let name = match (&occurrence, kernel_name, base_name) {
                (Some(_), Some(k), _) => k,
                (_, _, Some(b)) if new_solid_ids.len() == 1 => b.to_string(),
                (_, _, Some(b)) => format!("{b} {}", i + 1),
                (_, _, None) => format!("Imported {solid_id}"),
            };
            if let Some(solid) = model.solids.get_mut(solid_id) {
                solid.name = Some(name.clone());
            }
            named.push((solid_id, i, name, occurrence));
        }
        (model.allocation_space, named)
    };
    for (solid_id, _, name, _) in &named {
        record_set_name(state, space, *solid_id, name);
    }

    // The heavy half — volumes, one batch certificate, display meshes — on
    // the blocking pool, under a READ lock wherever the kernel allows, so the
    // scene, the parts list and drawings keep reading while a large import
    // certifies (one write lock for all of it froze the app for minutes).
    // Only the installs take the write lock, briefly:
    //   1. read:  measure mass properties (the measuring half of
    //             `calculate_solid_volumes`);
    //   2. write: install them — a mutable touch that clears a certificate,
    //             so it comes BEFORE certifying — then DOWNGRADE to read
    //             atomically (no writer can land between install and certify);
    //   3. read:  certify the batch (`certify_solids_shared`, the same single
    //             computation as `certify_solids`) and tessellate, seeding each
    //             part's cached display mesh;
    //   4. write: the perception blocks, from those caches (cache hits; a part
    //             another request changed in between is simply recomputed).
    // A measurement or mesh of a part touched in between is dropped by its
    // mutation epoch, never installed as the part's own. Results are the ones
    // the single-lock version produced: same certificates, meshes and ids.
    let ids: Vec<u32> = named.iter().map(|(id, ..)| *id).collect();
    let heavy_state = state.clone();
    let heavy_handle = model_handle.clone();
    let heavy_durability = durability.clone();
    let heavy = async {
        #[cfg(test)]
        atomic_op::fault::fail_import(base_name).await?;
        let read = model_handle.clone().read_owned().await;
        let measure_ids = ids.clone();
        let measured =
            tokio::task::spawn_blocking(move || read.measure_solid_volumes(&measure_ids)).await?;

        let mut write = model_handle.clone().write_owned().await;
        write.install_measured_volumes(measured);
        let read = write.downgrade();
        let cert_ids = ids.clone();
        let (shared_certs, meshes) = tokio::task::spawn_blocking(move || {
            let model = &*read;
            let certs = model.certify_solids_shared(&cert_ids);
            let meshes = display_meshes(model, &cert_ids);
            (certs, meshes)
        })
        .await?;
        // `None`: the model carries labels, whose consistency check needs
        // `&mut` — certified under the write lock below instead.
        let labelled = shared_certs.is_none();

        let mut guard = model_handle.clone().write_owned().await;
        tokio::task::spawn_blocking(move || {
            let model = &mut *guard;
            // Cache hits for every part certified above; the authoritative
            // read of each verdict under the lock the response is built in.
            let certs = model.certify_solids(&ids);
            let mut meshes = if labelled {
                display_meshes(model, &ids)
            } else {
                meshes
            };
            let mut out = Vec::with_capacity(certs.len());
            for (id, cert) in certs {
                let Some(tri_mesh) = meshes.remove(&id) else {
                    continue;
                };
                let perception = certified_response_given(
                    model,
                    &heavy_handle,
                    &heavy_state,
                    id,
                    &tri_mesh,
                    true,
                    heavy_durability.clone(),
                    Some(cert.brep_valid),
                );
                out.push((id, tri_mesh, perception, cert));
            }
            out
        })
        .await
    }
    .await;
    let heavy = match heavy {
        Ok(heavy) => heavy,
        Err(e) => {
            tracing::error!(
                target: "import",
                error = %e,
                "import registration task failed; {} merged solids are taken back",
                new_solid_ids.len()
            );
            return Err(error_catalog::ApiError::new(
                error_catalog::ErrorCode::Internal,
                format!("the imported parts could not be certified, so none was kept: {e}"),
            ));
        }
    };

    let mut objects = Vec::with_capacity(heavy.len());
    let mut certificates: ImportCertificates = Vec::with_capacity(heavy.len());
    for (solid_id, tri_mesh, perception, cert) in heavy {
        certificates.push((solid_id, cert));
        let Some((_, i, name, occurrence)) = named.iter().find(|(id, ..)| *id == solid_id) else {
            continue;
        };
        let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
        drop(tri_mesh);
        let object_uuid = Uuid::new_v4();
        let id_str = object_uuid.to_string();
        state.register_id_mapping_in(model_handle, object_uuid, solid_id);
        let parameters = serde_json::json!({ "source": source, "index": i });
        let sound = perception.get("sound").and_then(|v| v.as_bool());
        let extra = serde_json::json!({ "assembly": occurrence, "sound": sound });
        broadcast_object_created_with(
            &id_str,
            name,
            solid_id,
            object_type,
            &parameters,
            &vertices,
            &indices,
            &normals,
            &face_ids,
            [0.0, 0.0, 0.0],
            &extra,
        );
        objects.push(serde_json::json!({
            "id":         id_str,
            "name":       name,
            "solid_id":   solid_id,
            "objectType": object_type,
            "assembly":   occurrence,
            "sound":      sound,
            "perception": perception,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        }));
    }
    Ok((objects, certificates))
}

/// POST /api/geometry/import_ros — read a native `.ros` v3.1 file and
/// splice its solids into the live session model.
///
/// Request: `{ "path": "C:/…/part.ros", "password"?: "…", "name"?: "label" }`
/// OR `{ "filename": "part.ros", … }` where `filename` is a file inside the
/// server's export directory — exactly the `filename` a `/api/export`
/// `format: "ROS"` response returned, so export → import round-trips
/// without the caller ever learning the directory layout. `.ros` is a
/// binary container (chunked, optionally AES-256-GCM encrypted), so there
/// is no inline `content` variant — the SERVER reads the bytes (same #34
/// rationale as the STEP route: never buffer a binary file through JSON).
///
/// This is the read counterpart of the `/api/export` ROS arm
/// (`handlers::export::export_mesh`, `ExportFormat::ROS`): the export
/// engine reads header + chunk table, decrypts when a password is
/// supplied, and returns the FULL structured `RosImport` (timeline,
/// branches, PROV, optional GEOM snapshot). Geometry is materialised
/// from the GEOM cache — or, when the file omitted GEOM, by replaying
/// its HIST timeline events (`RosImport::into_model`) — and the
/// HIST/PROV counts are reported in the response rather than dropped.
/// Every solid is then merged into the live model, registered,
/// tessellated, broadcast, and FULL-certified exactly like the STEP
/// import path — same splice (`merge_solids_into`), same
/// `register_imported_solids` loop.
/// Read a full [`export_engine::formats::ros::RosImport`] from an import
/// request payload (`path` | `filename`, optional `password`). Shared by
/// the geometry-splice route ([`import_ros_geometry`]) and the
/// document-import route ([`documents::import_ros_document`]) so the two
/// can never drift on the traversal guard, the size ceiling, or the
/// typed-error contract.
pub(crate) async fn read_ros_import_request(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<export_engine::formats::ros::RosImport, error_catalog::ApiError> {
    read_ros_import_request_with_bytes(state, payload)
        .await
        .map(|(ros, _bytes, _label)| ros)
}

/// [`read_ros_import_request`] plus the file's exact bytes and the name it
/// was read under — what the geometry-splice route stores with the document
/// so the import step can be replayed.
pub(crate) async fn read_ros_import_request_with_bytes(
    state: &AppState,
    payload: &serde_json::Value,
) -> Result<(export_engine::formats::ros::RosImport, Vec<u8>, String), error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};

    // Same sanity ceiling as the STEP route: generous for any real .ros
    // file, small enough that a caller pointing at the wrong (huge) file
    // gets a clear error instead of a multi-minute stall reading it.
    const MAX_ROS_FILE_BYTES: u64 = 512 * 1024 * 1024; // 512MB

    let password = payload.get("password").and_then(|v| v.as_str());
    // Read the bytes once, then decode them with the same reader the file
    // routes used (`import_ros_bytes` is `import_ros` minus the file read).
    let decode = |path: &std::path::Path, bytes: std::io::Result<Vec<u8>>, label: String| {
        let bytes = bytes.map_err(|_| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    ".ros import failed: Failed to read file: {}",
                    path.to_string_lossy()
                ),
            )
        })?;
        let ros = export_engine::formats::ros::import_ros_bytes(bytes.clone(), password).map_err(
            |e| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!(".ros import failed: {e}"),
                )
            },
        )?;
        Ok((ros, bytes, label))
    };

    if let Some(p) = payload.get("path").and_then(|v| v.as_str()) {
        let metadata = tokio::fs::metadata(p).await.map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("cannot read .ros file at path {p:?}: {e}"),
            )
        })?;
        if !metadata.is_file() {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("path {p:?} is not a regular file"),
            ));
        }
        if metadata.len() > MAX_ROS_FILE_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    ".ros file at {p:?} is {} bytes, exceeds the {MAX_ROS_FILE_BYTES}-byte import ceiling",
                    metadata.len()
                ),
            ));
        }
        let path = std::path::Path::new(p);
        let label = path
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| p.to_string());
        decode(path, tokio::fs::read(path).await, label)
    } else if let Some(f) = payload.get("filename").and_then(|v| v.as_str()) {
        // Same traversal guard as `/api/download/{filename}` — the value
        // is resolved inside the export directory, never outside it.
        if f.contains("..") || f.contains('/') || f.contains('\\') {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "filename {f:?} must be a bare file name inside the export \
                     directory (no path separators)"
                ),
            ));
        }
        let path = state.export_engine.output_path(f);
        decode(&path, tokio::fs::read(&path).await, f.to_string())
    } else {
        Err(ApiError::missing_field(
            "path or filename (a server-readable .ros file location, or a file \
             name a /api/export ROS response returned)",
        ))
    }
}

/// Signature verdict as wire JSON — three states, never a bool:
/// "unsigned" and "signature failed" are different facts and must not
/// collapse. (A header that CLAIMS a signature over a file with no SIGN
/// chunk never reaches here — `import_ros` refuses it with a typed
/// error.) Shared by both .ros import routes.
pub(crate) fn ros_signature_json(
    signature: &export_engine::formats::ros::RosSignatureVerdict,
) -> serde_json::Value {
    match signature {
        export_engine::formats::ros::RosSignatureVerdict::Unsigned => {
            serde_json::json!({ "status": "unsigned" })
        }
        export_engine::formats::ros::RosSignatureVerdict::Verified {
            signer_id,
            public_key,
        } => serde_json::json!({
            "status": "verified",
            "signer_id": signer_id,
            "public_key": public_key,
        }),
        export_engine::formats::ros::RosSignatureVerdict::Invalid { reason } => {
            serde_json::json!({ "status": "invalid", "reason": reason })
        }
        // The signature is cryptographically genuine but the identity
        // attached to it is not derivable from its own public key. A
        // distinct status, never folded into "invalid": the caller must
        // be able to tell "these bytes are not what was signed" from
        // "these bytes ARE what was signed, under a forged name".
        export_engine::formats::ros::RosSignatureVerdict::ForgedSignerId {
            declared_signer_id,
            derived_signer_id,
            public_key,
        } => serde_json::json!({
            "status": "forged_signer_id",
            "declared_signer_id": declared_signer_id,
            "derived_signer_id": derived_signer_id,
            "public_key": public_key,
        }),
        // Signed under the .ros ≤3.1 scheme, whose coverage excluded the
        // header and chunk index. Not a failure and not a pass.
        export_engine::formats::ros::RosSignatureVerdict::SupersededScheme {
            file_version,
            reason,
        } => serde_json::json!({
            "status": "superseded_scheme",
            "file_version": file_version,
            "reason": reason,
        }),
    }
}

async fn import_ros_geometry(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};

    let base_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let (ros, raw, source_label) = read_ros_import_request_with_bytes(&state, &payload).await?;

    // An encrypted file cannot be part of a document's history: replaying
    // the history re-imports the stored bytes, which needs the password, and
    // the password is never stored. Splicing it anyway would land parts the
    // next open refuses. Refused here, with the routes that do work.
    if durability::durability_enabled()
        && export_engine::formats::ros::ros_bytes_encrypted(&raw).map_err(|e| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!(".ros import failed: {e}"),
            )
        })?
    {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "an encrypted .ros file cannot be spliced into a document: the document's \
             history re-imports the stored file when it is rebuilt, and that needs the \
             password, which is never stored. Open it as its own document with \
             POST /api/documents/import_ros, or splice an unencrypted copy."
                .to_string(),
        ));
    }

    // What the file's mandatory HIST/PROV chunks carried — surfaced
    // verbatim in the response below so the caller can tell a
    // provenance-bearing file from a bare geometry snapshot.
    //
    // SCOPE: the HIST/PROV payload is REPORTED, not ingested. Merging a
    // foreign timeline into the live one would rebase sequence numbers
    // and break every recorded persistent id (pids derive from
    // `evt:{sequence_number}`), so it stays permanently out of scope for
    // THIS route — it splices geometry and tells the caller what else
    // the file contained. To ingest the timeline, use the sibling
    // `POST /api/documents/import_ros` (`documents::import_ros_document`),
    // which rehydrates the file into a FRESH document where every
    // sequence number is preserved verbatim.
    let hist_event_count = ros.timeline.len();
    let hist_branch_count = ros.branches.len();
    let prov_command_count = ros.aipr.commands.len();
    let prov_session_id = ros.aipr.session;

    let signature_json = ros_signature_json(&ros.signature);

    let imported = ros.into_model().map_err(|e| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!(".ros import failed: {e}"),
        )
    })?;

    if imported.solids.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            ".ros file materialised no solids (empty GEOM snapshot and no \
             rebuildable HIST events)"
                .to_string(),
        ));
    }

    // Splice into the live session model, remapping ids so they don't
    // collide with existing parts. `merge_solids_into` is the generic
    // BRepModel→BRepModel splice (it lives in `formats::step` because the
    // STEP route grew it first; nothing about it is STEP-specific).
    // Each object's perception already carries its certificate.
    let stored = import_blobs::store(
        &state,
        import_blobs::ImportFormat::Ros,
        raw,
        &source_label,
        base_name.as_deref(),
    )
    .await?;
    let (objects, _certificates) = splice_imported_model(
        &state,
        &model_handle,
        imported,
        stored,
        base_name,
        "import_ros",
        "ros_import",
    )
    .await?;

    // Honesty: `success` reports the certificates' verdict, not merely
    // "the file parsed" — a .ros file carries no ImportReport, so the
    // per-solid full certificate IS the import verdict.
    let all_sound = objects.iter().all(|o| {
        o.get("perception")
            .and_then(|p| p.get("sound"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });

    Ok(Json(serde_json::json!({
        "success": all_sound,
        "objects": objects,
        "imported_solids": objects.len(),
        "file_contents": {
            "hist_event_count": hist_event_count,
            "hist_branch_count": hist_branch_count,
            "prov_command_count": prov_command_count,
            "prov_session_id": prov_session_id,
            "signature": signature_json,
        },
    })))
}

/// POST /api/geometry/nurbs_loft — skin a watertight NURBS solid through a stack
/// of cross-section rings. The lateral wall is a single freeform NURBS surface
/// (`GeneralNurbsSurface`) interpolated through the sections; at the default
/// `degree_v = 3` it is G2 (curvature-continuous) along the loft. Request:
/// `{ "sections": [[[x,y,z],...], ...], "degree_u": 3, "degree_v": 3, "name": ? }`
/// — each section an OPEN ring of equal point count (the op closes the ring); the
/// first and last sections must be planar (they become the end caps).
async fn create_nurbs_loft_primitive(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::nurbs_loft::{nurbs_loft, NurbsLoftOptions};

    let sections_raw = payload
        .get("sections")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::missing_field("sections"))?;
    if sections_raw.len() < 2 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "nurbs_loft needs at least 2 sections".to_string(),
        ));
    }
    let mut sections: Vec<Vec<Point3>> = Vec::with_capacity(sections_raw.len());
    for (si, sec) in sections_raw.iter().enumerate() {
        let pts = sec.as_array().filter(|a| a.len() >= 3).ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("section {si} must be an array of at least 3 [x,y,z] points"),
            )
        })?;
        let mut ring = Vec::with_capacity(pts.len());
        for p in pts {
            let a = p.as_array().filter(|a| a.len() == 3).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("each point in section {si} must be [x, y, z]"),
                )
            })?;
            let (x, y, z) = (
                a[0].as_f64().unwrap_or(f64::NAN),
                a[1].as_f64().unwrap_or(f64::NAN),
                a[2].as_f64().unwrap_or(f64::NAN),
            );
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("section {si} has a non-finite point"),
                ));
            }
            ring.push(Point3::new(x, y, z));
        }
        sections.push(ring);
    }
    let degree_u = payload
        .get("degree_u")
        .and_then(|v| v.as_u64())
        .unwrap_or(3)
        .clamp(1, 7) as usize;
    let degree_v = payload
        .get("degree_v")
        .and_then(|v| v.as_u64())
        .unwrap_or(3)
        .clamp(1, 7) as usize;
    let display_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let n_sections = sections.len();
    let ring_points = sections[0].len();
    // FIDELITY needs the REQUEST after the op has consumed it. `nurbs_loft`
    // takes `sections` by value, so the requested rings are kept here — the
    // comparison is meaningless without the side of it the caller supplied.
    let requested_sections = sections.clone();

    let built = atomic_op::create_solid(
        &state,
        &model_handle,
        |id| Some(display_name.unwrap_or_else(|| format!("NURBS Loft {id}"))),
        |model| {
            nurbs_loft(
                model,
                sections,
                NurbsLoftOptions {
                    degree_u,
                    degree_v,
                    ..Default::default()
                },
            )
            .map(atomic_op::Build::recorded)
            .map_err(|e| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("nurbs_loft failed: {e:?}"),
                )
            })
        },
    )
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) =
        (built.id, built.mesh, built.tessellation_ms);
    let name = built.name.unwrap_or_default();
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let result_id_str = built.uuid.to_string();
    let parameters = serde_json::json!({
        "sections": n_sections, "ring_points": ring_points,
        "degree_u": degree_u, "degree_v": degree_v,
    });
    broadcast_object_created(
        &result_id_str,
        &name,
        result_solid_id,
        "nurbs_loft",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    let durability = durability::disclosure(&state).await;
    let mut perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    // FIDELITY — THE MOTIVATING CASE. A loft is where "sound" and "the shape I
    // asked for" came apart: the octagon defect built a genuinely closed,
    // genuinely manifold solid 9.97% short of the requested cross-section, and
    // the certificate could not see it. The two end caps ARE faces of the built
    // solid, so their cross-section area is a direct reading of what the kernel
    // produced against the rings the caller supplied. Measured on this path: a
    // 64-point ring reads 0.16%; the same ring at the historical 8-vertex
    // density reads 10.94% and this block says so while `sound` stays true.
    let fidelity_report = {
        // Write lock: the cap's exact trimmed area integral caches per-loop
        // stats in the loop store (the face itself is measured on a clone).
        let mut model = model_handle.write().await;
        geometry_engine::queries::fidelity::loft_fidelity(
            &mut model,
            &tri_mesh,
            result_solid_id,
            &requested_sections,
            geometry_engine::math::Tolerance::default().distance(),
        )
    };
    attach_fidelity(&mut perception, &fidelity_report);

    let mut reply = serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "nurbs_loft",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    });
    // The timeline step this request recorded (`recorded_step`): the board
    // row of this operation shows the part at that step.
    crate::recorded_step::attach_recorded_step(&state, &mut reply).await;
    Ok(Json(reply))
}

/// POST /api/geometry/face/extrude — direct-modeling face-pull. Pick a face
/// of an existing solid + a distance + (optional) direction; the kernel
/// extrudes that face into the parent solid.
///
/// Request:
/// ```json
/// { "object_uuid": "<uuid of host solid>",
///   "face_id":     17,                          // FaceId from `mesh.face_ids`
///   "distance":    5.0,
///   "direction":   [0.0, 0.0, 1.0]              // optional; defaults to face normal
/// }
/// ```
///
/// Identity-preserving modify: the host body keeps its UUID and
/// user-visible name across the operation — pulling a face is a
/// modification of the host, not a replacement. The kernel may
/// internally mint a fresh `SolidId` (it can when the topology
/// change is structural); we re-point the existing UUID at that
/// new kernel id rather than swapping the UUID itself. The frontend
/// receives an `ObjectUpdated` frame with the new tessellation and
/// merges it into the existing scene row.
async fn extrude_face_endpoint(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::extrude::{extrude_face, ExtrudeOptions};

    let object_uuid_str = payload
        .get("object_uuid")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object_uuid"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("object_uuid is not a valid UUID: {object_uuid_str}"),
        )
    })?;
    let face_id = payload
        .get("face_id")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| ApiError::missing_field("face_id"))? as u32;
    let distance = payload
        .get("distance")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("distance"))?;
    if !distance.is_finite() || distance.abs() < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("distance must be non-zero and finite (got {distance})"),
        ));
    }

    // Resolve UUID → kernel solid_id and assert the face actually lives
    // on that solid before spending a write lock on extrude_face.
    let host_solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for {object_uuid}"),
        )
    })?;

    // ★ UNSOUND-BASE GATE. Runs the moment the base resolves — before the
    // face-ownership check below — so no work is spent validating a
    // selection on a solid the operation is not allowed to touch.
    refuse_unsound_base(&model_handle, &payload, "face/extrude", &[host_solid_id]).await?;
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    {
        let model = model_handle.read().await;
        let solid = model
            .solids
            .get(host_solid_id)
            .ok_or_else(|| ApiError::solid_not_found(host_solid_id))?;
        // A solid's faces span the outer shell and any inner (void) shells.
        // The kernel models them in two separate fields rather than a unified
        // `shells: Vec<ShellId>` so the outer is structurally distinguished
        // from voids — chain both when answering "does this face belong to
        // this solid?".
        let mut owns_face = false;
        let outer = std::iter::once(&solid.outer_shell);
        for &shell_id in outer
            .chain(solid.inner_shells.iter())
            .chain(solid.peer_shells.iter())
        {
            if let Some(shell) = model.shells.get(shell_id) {
                if shell.faces.contains(&face_id) {
                    owns_face = true;
                    break;
                }
            }
        }
        if !owns_face {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "face_id {face_id} does not belong to solid {host_solid_id} \
                     (uuid {object_uuid})"
                ),
            ));
        }
    }

    // Fall back to the face's own surface normal when the caller didn't
    // pin a direction. Sample at the surface mid-parameter — Face stores
    // its uv extents but not a single canonical evaluation point.
    let direction = match payload.get("direction") {
        Some(d) => {
            let arr = d.as_array().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "direction must be an array of 3 numbers".to_string(),
                )
            })?;
            if arr.len() != 3 {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("direction needs 3 numbers, got {}", arr.len()),
                ));
            }
            {
                let [x, y, z] = request_values::vec3_elements("direction", arr)?;
                Vector3::new(x, y, z)
            }
        }
        None => {
            let model = model_handle.read().await;
            let face = model.faces.get(face_id).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("face {face_id} not found"),
                )
            })?;
            face.normal_at(0.5, 0.5, &model.surfaces).map_err(|e| {
                ApiError::new(
                    ErrorCode::Internal,
                    format!("failed to evaluate normal on face {face_id}: {e}"),
                )
            })?
        }
    };

    let done = atomic_op::modify_solid(&state, &model_handle, object_uuid, |model| {
        let options = ExtrudeOptions {
            direction,
            distance,
            ..ExtrudeOptions::default()
        };
        timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || extrude_face(model, face_id, options))
            .map(|id| (id, ()))
            .map_err(ApiError::from)
    })
    .await?;
    let (result_solid_id, tri_mesh, tessellation_ms) = (done.id, done.mesh, done.tessellation_ms);

    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);

    // Preserve the host UUID across the operation. The mapping was
    // already re-pointed under the model write lock above (atomic with
    // the kernel mutation) when the kernel minted a fresh `SolidId`; the
    // user-facing UUID stays put either way so the browser / feature
    // tree / selection / agent reports survive the modification.
    let result_id_str = object_uuid.to_string();

    let name = format!("FaceExtrude {result_solid_id}");
    let parameters = serde_json::json!({
        "host_uuid": object_uuid_str,
        "face_id":   face_id,
        "direction": [direction.x, direction.y, direction.z],
        "distance":  distance,
    });
    broadcast_object_updated(
        &result_id_str,
        &name,
        result_solid_id,
        "face_extrude",
        &parameters,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // AMBIENT VERIFICATION (outlier closed): face-extrude previously returned a
    // solid with NO verdict; it now carries the full certificate like every
    // other mutating op.
    let durability = durability::disclosure(&state).await;
    let perception = {
        let mut model = model_handle.write().await;
        certified_response(
            &mut model,
            &model_handle,
            &state,
            result_solid_id,
            &tri_mesh,
            body_verify_flag(&payload),
            durability,
        )
    };

    Ok(Json(serde_json::json!({
        "success":  true,
        "solid_id": result_solid_id,
        "consumed": [],
        "perception": perception,
        "object": {
            "id":         result_id_str,
            "name":       name,
            "objectType": "face_extrude",
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": serde_json::Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale":    [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    })))
}

/// POST /api/geometry/face/extrude/preview — live-drag preview for the
/// push-pull gizmo. Same inputs as `/api/geometry/face/extrude`; runs
/// the extrude against a snapshot of the model, tessellates the result
/// with realtime-quality params, then restores. Side-effect-free: the
/// model is unchanged on success or failure, no UUID mapping is
/// rewritten, no WebSocket frame is broadcast, no recorder event is
/// emitted.
///
/// Intended for 50 ms-debounced drag ticks. The frontend (PP-2)
/// renders the returned mesh as a translucent ghost overlay; the user
/// commits via the regular extrude endpoint when they release the
/// gizmo.
///
/// Response shape mirrors the commit endpoint's `object.mesh` block so
/// the frontend can feed the same buffer-builder for both:
/// ```json
/// { "mesh": { "vertices": [...], "indices": [...],
///             "normals": [...], "face_ids": [...] },
///   "stats": { "vertex_count": …, "triangle_count": …,
///              "tessellation_ms": … } }
/// ```
async fn preview_face_extrude(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::operations::extrude::{extrude_face, ExtrudeOptions};
    use geometry_engine::primitives::snapshot::ModelSnapshot;
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
    use std::time::Instant;

    let object_uuid_str = payload
        .get("object_uuid")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("object_uuid"))?;
    let object_uuid = Uuid::parse_str(object_uuid_str).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("object_uuid is not a valid UUID: {object_uuid_str}"),
        )
    })?;
    let face_id = payload
        .get("face_id")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| ApiError::missing_field("face_id"))? as u32;
    let distance = payload
        .get("distance")
        .and_then(|v| v.as_f64())
        .ok_or_else(|| ApiError::missing_field("distance"))?;
    if !distance.is_finite() || distance.abs() < 1e-9 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("distance must be non-zero and finite (got {distance})"),
        ));
    }

    let host_solid_id = state.get_local_id(&object_uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for {object_uuid}"),
        )
    })?;

    // Pre-flight face ownership + direction resolution under a read
    // lock — same shape as the commit endpoint, so a drag tick that
    // would commit-fail doesn't even enter the write phase here.
    let direction = {
        let model = model_handle.read().await;
        let solid = model
            .solids
            .get(host_solid_id)
            .ok_or_else(|| ApiError::solid_not_found(host_solid_id))?;
        let mut owns_face = false;
        let outer = std::iter::once(&solid.outer_shell);
        for &shell_id in outer
            .chain(solid.inner_shells.iter())
            .chain(solid.peer_shells.iter())
        {
            if let Some(shell) = model.shells.get(shell_id) {
                if shell.faces.contains(&face_id) {
                    owns_face = true;
                    break;
                }
            }
        }
        if !owns_face {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "face_id {face_id} does not belong to solid {host_solid_id} \
                     (uuid {object_uuid})"
                ),
            ));
        }
        match payload.get("direction") {
            Some(d) => {
                let arr = d.as_array().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        "direction must be an array of 3 numbers".to_string(),
                    )
                })?;
                if arr.len() != 3 {
                    return Err(ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("direction needs 3 numbers, got {}", arr.len()),
                    ));
                }
                {
                    let [x, y, z] = request_values::vec3_elements("direction", arr)?;
                    Vector3::new(x, y, z)
                }
            }
            None => {
                let face = model.faces.get(face_id).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("face {face_id} not found"),
                    )
                })?;
                face.normal_at(0.5, 0.5, &model.surfaces).map_err(|e| {
                    ApiError::new(
                        ErrorCode::Internal,
                        format!("failed to evaluate normal on face {face_id}: {e}"),
                    )
                })?
            }
        }
    };

    // The transactional core. Detach the recorder so the kernel's
    // success-path event emission for `extrude_face` never reaches
    // the timeline — this op is a what-if, not history. Take a deep
    // snapshot, run the op, tessellate on success, then restore. The
    // snapshot path is on both the success and failure exits; the
    // model is provably identical when this scope ends.
    let outcome: Result<
        (
            geometry_engine::tessellation::TriangleMesh,
            u64,
            geometry_engine::primitives::solid::SolidId,
        ),
        ApiError,
    > = {
        let mut model = model_handle.write().await;
        let saved_recorder = model.attach_recorder(None);
        let snap = ModelSnapshot::take(&model);

        let options = ExtrudeOptions {
            direction,
            distance,
            ..ExtrudeOptions::default()
        };
        let op_result = extrude_face(&mut model, face_id, options);

        let outcome = match op_result {
            Ok(preview_solid_id) => {
                let solid = match model.solids.get(preview_solid_id) {
                    Some(s) => s,
                    None => {
                        snap.restore(&mut model);
                        model.attach_recorder(saved_recorder);
                        return Err(ApiError::solid_not_found(preview_solid_id));
                    }
                };
                let tess_start = Instant::now();
                // As finely as the committed part is shown: a preview at
                // realtime quality (8 segments a curve) drew a round face
                // as a polygon (Varun 2026-12-14).
                let mesh = tessellate_solid(solid, &model, &TessellationParams::default());
                let elapsed = tess_start.elapsed().as_millis() as u64;
                Ok((mesh, elapsed, preview_solid_id))
            }
            Err(e) => Err(ApiError::from(e)),
        };

        snap.restore(&mut model);
        model.attach_recorder(saved_recorder);
        outcome
    };

    let (tri_mesh, tessellation_ms, preview_solid_id) = outcome?;
    if tri_mesh.triangles.is_empty() {
        return Err(ApiError::tessellation_empty(
            preview_solid_id,
            tri_mesh.vertices.len(),
        ));
    }
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);

    Ok(Json(serde_json::json!({
        "success": true,
        "mesh": {
            "vertices": vertices,
            "indices":  indices,
            "normals":  normals,
            "face_ids": face_ids,
        },
        "stats": {
            "vertex_count":    tri_mesh.vertices.len(),
            "triangle_count":  tri_mesh.triangles.len(),
            "tessellation_ms": tessellation_ms,
        }
    })))
}

/// One modelling operation, read for a preview: the same plan its commit
/// endpoint reads.
enum PreviewPlan {
    Fillet(FilletPlan),
    Chamfer(ChamferPlan),
    Shell(ShellPlan),
    Mirror(MirrorPlan),
    LinearPattern(LinearPatternPlan),
    CircularPattern(CircularPatternPlan),
    SketchExtrude(csketch::SketchStepExtrudePlan),
}

impl PreviewPlan {
    /// The base solid, and the unsound-base gate's name for the operation
    /// (the same one its commit endpoint checks); `None` for an operation
    /// that makes a new body from nothing (an extruded sketch).
    fn gate(&self) -> Option<(geometry_engine::primitives::solid::SolidId, &'static str)> {
        match self {
            PreviewPlan::Fillet(p) => Some((p.solid_id, "fillet")),
            PreviewPlan::Chamfer(p) => Some((p.solid_id, "chamfer")),
            PreviewPlan::Shell(p) => Some((p.solid_id, "shell")),
            PreviewPlan::Mirror(p) => Some((p.solid_id, "mirror")),
            PreviewPlan::LinearPattern(p) => Some((p.solid_id, "pattern/linear")),
            PreviewPlan::CircularPattern(p) => Some((p.solid_id, "pattern/circular")),
            PreviewPlan::SketchExtrude(_) => None,
        }
    }

    /// Run the operation on `model` and name the solids its result shows:
    /// the modified part, or the pattern's new copies.
    fn apply(
        &self,
        model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    ) -> Result<Vec<geometry_engine::primitives::solid::SolidId>, error_catalog::ApiError> {
        match self {
            PreviewPlan::Fillet(p) => fillet_apply(model, p).map(|_| vec![p.solid_id]),
            PreviewPlan::Chamfer(p) => chamfer_apply(model, p).map(|_| vec![p.solid_id]),
            PreviewPlan::Shell(p) => shell_apply(model, p).map(|id| vec![id]),
            PreviewPlan::Mirror(p) => mirror_apply(model, p).map(|_| vec![p.solid_id]),
            PreviewPlan::LinearPattern(p) => (1..p.count)
                .map(|i| linear_pattern_copy(model, p, i))
                .collect(),
            PreviewPlan::CircularPattern(p) => (1..p.count)
                .map(|i| circular_pattern_copy(model, p, i))
                .collect(),
            PreviewPlan::SketchExtrude(p) => {
                csketch::sketch_step_extrude_apply(model, p).map(|id| vec![id])
            }
        }
    }
}

/// POST /api/geometry/preview -- what a modelling operation would make,
/// without making it. The body is the operation's own commit body plus
/// `"op"`: `fillet`, `chamfer`, `shell`, `mirror`, `pattern/linear` or
/// `pattern/circular`. It is read into the SAME plan and run through the
/// SAME kernel step as the commit, against a snapshot of the model with the
/// history recorder detached; the result is tessellated as finely as the
/// committed part is shown (`TessellationParams::default()` -- realtime
/// quality, 8 segments a curve, drew a cylinder as an octagon, Varun
/// 2026-12-14) and the snapshot restored on every exit. No id is mapped, no frame is
/// broadcast, no event is recorded -- the model is identical after.
///
/// The unsound-base gate is the commit's: an operation its commit would
/// refuse is refused here too, so a ghost never shows what OK cannot do.
///
/// Response: `{ "success": true, "mesh": { vertices, indices, normals,
/// face_ids }, "stats": { ... } }` -- one mesh, every result solid in it.
async fn preview_operation(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::primitives::snapshot::ModelSnapshot;
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams, TriangleMesh};
    use std::time::Instant;

    let op = payload
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::missing_field("op"))?;
    let plan = match op {
        "fillet" => PreviewPlan::Fillet(fillet_plan(&state, &payload)?),
        "chamfer" => PreviewPlan::Chamfer(chamfer_plan(&state, &payload)?),
        "shell" => PreviewPlan::Shell(shell_plan(&state, &payload)?),
        "mirror" => PreviewPlan::Mirror(mirror_plan(&state, &payload)?),
        "pattern/linear" => PreviewPlan::LinearPattern(linear_pattern_plan(&state, &payload)?),
        "pattern/circular" => {
            PreviewPlan::CircularPattern(circular_pattern_plan(&state, &payload)?)
        }
        "sketch_extrude" => {
            PreviewPlan::SketchExtrude(csketch::sketch_step_extrude_plan(&state, &payload).await?)
        }
        other => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "no preview for op '{other}': fillet, chamfer, shell, mirror, \
                     pattern/linear, pattern/circular and sketch_extrude have one"
                ),
            ))
        }
    };
    if let Some((base, gate)) = plan.gate() {
        refuse_unsound_base(&model_handle, &payload, gate, &[base]).await?;
    }
    let ack_unsound = payload.get("acknowledge_unsound").and_then(|v| v.as_bool()) == Some(true);

    let outcome: Result<(Vec<TriangleMesh>, u64), ApiError> = {
        let mut model = model_handle.write().await;
        let saved_recorder = model.attach_recorder(None);
        let snap = ModelSnapshot::take(&model);
        let applied = timeline_engine::recorder_bridge::ACK_UNSOUND_OVERRIDE
            .sync_scope(ack_unsound, || plan.apply(&mut model));
        let outcome = applied.and_then(|solids| {
            let start = Instant::now();
            let meshes = solids
                .iter()
                .map(|&id| {
                    model
                        .solids
                        .get(id)
                        .map(|solid| {
                            tessellate_solid(solid, &model, &TessellationParams::default())
                        })
                        .ok_or_else(|| ApiError::solid_not_found(id))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((meshes, start.elapsed().as_millis() as u64))
        });
        snap.restore(&mut model);
        model.attach_recorder(saved_recorder);
        outcome
    };
    let (meshes, tessellation_ms) = outcome?;

    // One mesh: each result solid's triangles, indices offset past the
    // vertices before them.
    let (mut vertices, mut indices, mut normals, mut face_ids) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for mesh in &meshes {
        let (v, i, n, f) = flatten_tri_mesh(mesh);
        let offset = (vertices.len() / 3) as u32;
        vertices.extend(v);
        indices.extend(i.into_iter().map(|k| k + offset));
        normals.extend(n);
        face_ids.extend(f);
    }
    if indices.is_empty() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "the preview tessellated to no triangles",
        ));
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "mesh": {
            "vertices": vertices,
            "indices":  indices,
            "normals":  normals,
            "face_ids": face_ids,
        },
        "stats": {
            "solid_count":     meshes.len(),
            "triangle_count":  indices.len() / 3,
            "tessellation_ms": tessellation_ms,
        }
    })))
}

/// Plane-solid section preview.
///
/// Computes filled cross-section "cap" meshes where a cutting plane
/// intersects the solids in the active model. Returns one cap per
/// closed cross-section loop per solid. The plane is a pure display
/// query — no model mutation, no timeline event, no WS broadcast.
///
/// Body:
///   { plane_origin: [f64;3],
///     plane_normal: [f64;3],
///     solids?: [Uuid] }    // None = all solids in the active model
///
/// Response:
///   { caps: [{ solid_id: Uuid,
///              plane_origin: [f64;3],
///              plane_normal: [f64;3],
///              vertices: Vec<f32>,
///              indices:  Vec<u32>,
///              normals:  Vec<f32> }] }
///
/// Empty result when the plane misses every solid (the kernel proves the
/// miss before it returns no caps). A solid whose section the kernel cannot
/// decide refuses the request with the kernel's error (422 `unsupported`,
/// the faces in `details.faces`): no partial cap set is returned.
async fn post_section_preview(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::math::{Point3, Tolerance, Vector3};
    use geometry_engine::operations::section::section_solid_by_plane;

    let parse_vec3 = |field: &str| -> Result<[f64; 3], ApiError> {
        let arr = payload
            .get(field)
            .and_then(|v| v.as_array())
            .ok_or_else(|| ApiError::missing_field(field))?;
        if arr.len() != 3 {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{field}' must be an array of 3 numbers, got {}", arr.len()),
            ));
        }
        let mut out = [0.0_f64; 3];
        for (i, v) in arr.iter().enumerate() {
            let n = v.as_f64().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'{field}[{i}]' must be a number, got {v}"),
                )
            })?;
            if !n.is_finite() {
                return Err(ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("'{field}[{i}]' must be finite, got {n}"),
                ));
            }
            out[i] = n;
        }
        Ok(out)
    };

    let plane_origin = parse_vec3("plane_origin")?;
    let plane_normal = parse_vec3("plane_normal")?;
    let normal_mag_sq = plane_normal[0].powi(2) + plane_normal[1].powi(2) + plane_normal[2].powi(2);
    if normal_mag_sq < 1e-18 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "'plane_normal' must be non-zero, got [{:.6},{:.6},{:.6}]",
                plane_normal[0], plane_normal[1], plane_normal[2]
            ),
        ));
    }

    // Resolve target solids. `solids` is optional: when present, every
    // entry must resolve to a registered kernel solid; when absent we
    // section every live solid in the active model. The all-solids
    // path is what the frontend will use 99% of the time — a single
    // section plane sliced across the whole scene.
    let requested_uuids: Option<Vec<uuid::Uuid>> = match payload.get("solids") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    "'solids' must be an array of UUID strings".to_string(),
                )
            })?;
            let mut uuids = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                let s = item.as_str().ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'solids[{i}]' must be a UUID string"),
                    )
                })?;
                let u = uuid::Uuid::parse_str(s).map_err(|_| {
                    ApiError::new(
                        ErrorCode::InvalidParameter,
                        format!("'solids[{i}]' is not a valid UUID: {s}"),
                    )
                })?;
                uuids.push(u);
            }
            Some(uuids)
        }
    };

    let origin = Point3::new(plane_origin[0], plane_origin[1], plane_origin[2]);
    let normal = Vector3::new(plane_normal[0], plane_normal[1], plane_normal[2]);
    let tolerance = Tolerance::default();

    // Section preview is a read-only query: a read lock is sufficient
    // and lets multiple concurrent slider drags / collaborator previews
    // proceed without serialising on the write lock used by mutation
    // endpoints.
    let model = model_handle.read().await;

    // Build the (solid_id, uuid) work list. When no specific solids are
    // requested we walk every live solid in the model; otherwise each
    // requested UUID resolves to its kernel SolidId (drop anything that
    // doesn't — the caller may have included a stale id from a
    // collaborator-deleted body).
    let mut targets: Vec<(geometry_engine::primitives::solid::SolidId, uuid::Uuid)> = Vec::new();
    match requested_uuids {
        Some(uuids) => {
            for u in uuids {
                if let Some(local) = state.get_local_id(&u) {
                    targets.push((local, u));
                }
            }
        }
        None => {
            for (sid, _solid) in model.solids.iter() {
                if let Some(u) = state.get_uuid(sid) {
                    targets.push((sid, u));
                }
            }
        }
    }

    let mut caps_dto: Vec<serde_json::Value> = Vec::new();
    for (solid_id, uuid) in targets {
        // A solid whose section the kernel cannot decide refuses the whole
        // preview (422 naming the faces): skipping it drew the scene's other
        // caps and left this one looking like a plane that misses it.
        let caps =
            section_solid_by_plane(&model, solid_id, origin, normal, tolerance).map_err(|e| {
                tracing::warn!("section_preview: solid {solid_id} ({uuid}) refused: {e}");
                ApiError::from(e)
            })?;
        for cap in caps {
            let mut vertices: Vec<f32> = Vec::with_capacity(cap.vertices.len() * 3);
            for v in &cap.vertices {
                vertices.push(v.x as f32);
                vertices.push(v.y as f32);
                vertices.push(v.z as f32);
            }
            let mut indices: Vec<u32> = Vec::with_capacity(cap.indices.len() * 3);
            for tri in &cap.indices {
                indices.push(tri[0]);
                indices.push(tri[1]);
                indices.push(tri[2]);
            }
            let mut normals: Vec<f32> = Vec::with_capacity(cap.normals.len() * 3);
            for n in &cap.normals {
                normals.push(n.x as f32);
                normals.push(n.y as f32);
                normals.push(n.z as f32);
            }
            caps_dto.push(serde_json::json!({
                "solid_id": uuid.to_string(),
                "plane_origin": [
                    cap.plane_origin.x,
                    cap.plane_origin.y,
                    cap.plane_origin.z,
                ],
                "plane_normal": [
                    cap.plane_normal.x,
                    cap.plane_normal.y,
                    cap.plane_normal.z,
                ],
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
            }));
        }
    }

    Ok(Json(serde_json::json!({ "caps": caps_dto })))
}

// Auth handlers (login, logout, refresh_token) live in handlers::auth and are
// brought into scope via `use handlers::*;`. The export endpoint dispatches to
// handlers::export::export_mesh.

// AUDIT-M6: legacy keyword-scraping AI command parsers removed
// (extract_coordinates_from_text, extract_intent_from_command,
// extract_parameters_from_command, calculate_command_confidence,
// extract_angle_from_text, extract_axis_from_text, extract_scale_factor,
// extract_line_points, extract_arc_parameters). All nine were flagged
// dead by cargo; intent / parameter extraction now flows through the
// Claude provider's structured tool-call interface, not in-band regex.

/// GET /api/geometry/:id — return a structured summary of the solid with the
/// given numeric id. The path parameter must parse as a `u32` (SolidId);
/// canonical UUID-keyed lookups go through the scene endpoints.
async fn get_geometry(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !auth_info.permissions.contains(&Permission::ViewGeometry) {
        return Err(StatusCode::FORBIDDEN);
    }

    let solid_id: u32 = id.parse().map_err(|_| {
        tracing::warn!(received_id = %id, "GET /api/geometry/:id received non-numeric id");
        StatusCode::BAD_REQUEST
    })?;

    let model = model_handle.read().await;
    let solid = model.solids.get(solid_id).ok_or(StatusCode::NOT_FOUND)?;

    Ok(Json(serde_json::json!({
        "id": solid.id,
        "name": solid.name.clone().unwrap_or_default(),
        "outer_shell": solid.outer_shell,
        "inner_shells": solid.inner_shells,
        "peer_shells": solid.peer_shells,
        "parent_assembly": solid.parent_assembly,
    })))
}

/// PUT /api/geometry/:id — direct in-place mutation of a solid is not
/// supported through this endpoint by design: every kernel mutation must
/// flow through the timeline so it can be replayed, branched, and
/// audited. Clients must POST a new operation against `/api/timeline` /
/// `/api/geometry` (create_*, transform_*, boolean_*) which the
/// command executor will record on the active branch.
///
/// We still gate on permissions and validate that the solid exists, so
/// callers see `403`/`404` before the architectural `405`.
async fn update_geometry(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<String>,
    Json(payload): Json<serde_json::Value>,
    auth_info: auth_middleware::AuthInfo,
) -> Result<StatusCode, error_catalog::ApiError> {
    if !auth_info.permissions.contains(&Permission::ModifyGeometry) {
        return Err(error_catalog::ApiError::permission_denied("ModifyGeometry"));
    }

    let solid_id: u32 = id.parse().map_err(|_| {
        error_catalog::ApiError::new(
            error_catalog::ErrorCode::InvalidParameter,
            format!("solid id '{id}' is not a u32"),
        )
        .with_details(serde_json::json!({ "received": id }))
    })?;
    let model = model_handle.read().await;
    if model.solids.get(solid_id).is_none() {
        return Err(error_catalog::ApiError::solid_not_found(solid_id));
    }
    drop(model);

    tracing::warn!(
        solid_id = solid_id,
        payload = %payload,
        "Direct PUT /api/geometry/:id is not supported; use the timeline-recorded \
         operation endpoints so mutations are replayable"
    );
    Err(error_catalog::ApiError::method_not_allowed(
        "Direct PUT /api/geometry/{id} is disabled; mutations must flow through \
         the timeline so they remain replayable.",
        "Use POST /api/timeline/record (or a higher-level operation endpoint) \
         instead. See GET /api/capabilities for the supported timeline routes.",
    ))
}

/// DELETE /api/geometry/:id — logical delete.
///
/// Accepts either a UUID (preferred) or the legacy numeric solid id.
/// The kernel's `SolidStore::remove` shifts every subsequent solid id,
/// which would corrupt the id-mapping for unrelated objects, so we do
/// **not** call it. Instead we drop the UUID↔solid_id rows from the
/// id-mapping table and publish an `ObjectDeleted` frame so every
/// connected viewer drops the solid from its scene. The kernel solid
/// remains in `BRepModel.solids` as an orphan — it is no longer
/// reachable via REST and is no longer broadcast on subsequent state
/// pushes, but the underlying topology lives until the model is
/// rebuilt from the timeline.
async fn delete_geometry(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};

    // AUDIT-H7: route through the canonical `enforce_permission`
    // helper so this handler honours the same soft-mode-passthrough /
    // strict-mode-enforce matrix as every other mutation endpoint.
    // The prior unconditional check rejected anonymous callers in
    // soft mode, which was inconsistent with how every other handler
    // behaves and broke dev frontends that have not yet wired
    // Authorization headers.
    auth_middleware::enforce_permission(&auth_info, Permission::DeleteGeometry, "delete_geometry")?;

    // Two id forms accepted: canonical UUID (the form the WS frame
    // ships under `payload.id`) and the legacy numeric local solid id
    // (CLI / debugging path). Try UUID first; fall through to numeric.
    // A uuid names one body in the model that owns it, whatever part the
    // request is pinned to; a number is a body of the addressed model.
    let (model_handle, uuid, solid_id) = if let Ok(parsed) = Uuid::parse_str(&id) {
        let solid_id = state.get_local_id(&parsed).ok_or_else(|| {
            ApiError::new(
                ErrorCode::SolidNotFound,
                format!("no kernel solid registered for {parsed}"),
            )
        })?;
        (state.model_of_uuid(&parsed), Some(parsed), solid_id)
    } else if let Ok(numeric) = id.parse::<u32>() {
        let model = model_handle.read().await;
        if model.solids.get(numeric).is_none() {
            return Err(ApiError::solid_not_found(numeric));
        }
        drop(model);
        // Numeric form: derive the UUID via the reverse mapping when one
        // exists. ORPHAN solids (no mapping — cascade residue or
        // unregistered intermediates) are still deletable; the deletion
        // core skips tombstone/broadcast for them. Refusing here made
        // orphans permanently undeletable through the API.
        let uuid = state.uuid_in_model(&model_handle, numeric);
        (model_handle, uuid, numeric)
    } else {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'{id}' is neither a UUID nor a numeric solid id"),
        ));
    };

    // Cascade-delete the kernel-side B-Rep so the model isn't left holding
    // dangling shells/faces/edges; record the operation through the
    // attached `OperationRecorder` so the timeline panel reflects deletes
    // alongside creates and edits. Without this hook, deletes were
    // invisible to the timeline (only the UUID mapping was being dropped),
    // leaving the history desynced from the visible scene.
    //
    // Order matters: we capture the `(solid_id, uuid)` binding **before**
    // unregistering, then record the delete event, then look up the
    // recorder's just-persisted event id and tombstone the binding
    // against it. A Ctrl-Z that rolls past this delete consults the
    // tombstone and resurrects `uuid` against the restored kernel
    // solid — without it the resurrected solid would appear under a
    // fresh v4 UUID, losing selection / outliner / AI references.
    delete_solid_core(&state, &model_handle, uuid, solid_id).await?;

    Ok(Json(serde_json::json!({
        "success":  true,
        "id":       uuid.map(|u| u.to_string()),
        "solid_id": solid_id,
    })))
}

/// The canonical solid-deletion sequence, shared by `DELETE
/// /api/geometry/{id}`, its `/api/agent/parts/{id}` alias, and the
/// clear-all endpoint: kernel cascade delete → timeline record →
/// tombstone the (solid, uuid) binding against the recorded event (so
/// Ctrl-Z resurrects the original UUID) → unregister the id mapping →
/// broadcast `ObjectDeleted`.
///
/// `uuid` is `None` for ORPHAN solids — kernel solids with no public
/// UUID mapping (delete-cascade residue, unregistered intermediates).
/// Orphans are still deleted and timeline-recorded; the tombstone,
/// mapping removal, and broadcast are skipped because there is no
/// public identity to tombstone or announce. Refusing to delete them
/// (the previous behaviour of the numeric path) made them permanently
/// undeletable through the API.
async fn delete_solid_core(
    state: &AppState,
    model_handle: &Arc<
        tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>,
    >,
    uuid: Option<Uuid>,
    solid_id: u32,
) -> Result<(), error_catalog::ApiError> {
    {
        let mut model = model_handle.write().await;
        // `delete_solid` returns the entities it actually removed (always
        // including the solid itself; plus its cascaded shells/faces when
        // `cascade` is set) — the honest source for the deletion channel
        // below. A delete the kernel refuses rolled itself back: it is an
        // error, not a step. (It used to be recorded, unmapped and announced
        // as done.)
        if model.solids.get(solid_id).is_none() {
            return Err(error_catalog::ApiError::solid_not_found(solid_id));
        }
        let removed = geometry_engine::operations::delete::delete_solid(
            &mut model, solid_id, /* cascade */ true,
        )
        .map_err(error_catalog::ApiError::from)?;
        // Shells are never part of the wire entity taxonomy (there is no
        // `with_input_shells` / `with_output_shells` either — see
        // `recorder.rs`'s `ENTITY_*` constants), so they are omitted here
        // too rather than inventing a new kind for one channel only. Loops,
        // edges, and vertices DO have wire kinds and now show up in `removed`
        // (the model-wide orphan prune folds them into `delete_solid`'s
        // return), so they are mapped here too — otherwise they would
        // silently vanish at this recording site the same way the prune
        // itself used to silently discard them.
        use geometry_engine::operations::delete::EntityType as DeletedKind;
        use geometry_engine::operations::recorder::{
            entity_ref, ENTITY_EDGE, ENTITY_FACE, ENTITY_LOOP, ENTITY_SOLID, ENTITY_VERTEX,
        };
        let deleted_refs: Vec<String> = removed
            .iter()
            .filter_map(|(kind, id)| match kind {
                DeletedKind::Solid => Some(entity_ref(ENTITY_SOLID, *id as u64)),
                DeletedKind::Face => Some(entity_ref(ENTITY_FACE, *id as u64)),
                DeletedKind::Loop => Some(entity_ref(ENTITY_LOOP, *id as u64)),
                DeletedKind::Edge => Some(entity_ref(ENTITY_EDGE, *id as u64)),
                DeletedKind::Vertex => Some(entity_ref(ENTITY_VERTEX, *id as u64)),
                DeletedKind::Shell => None,
            })
            .collect();
        model.record_operation(
            geometry_engine::operations::recorder::RecordedOperation::new("delete_solid")
                .with_parameters(serde_json::json!({
                    "uuid":     uuid.map(|u| u.to_string()),
                    "solid_id": solid_id,
                    "cascade":  true,
                }))
                .with_input_solids([solid_id as u64])
                .with_deleted_refs(deleted_refs),
        );
    }

    if let Some(uuid) = uuid {
        if let Some(event_id) = handlers::timeline::latest_event_id_on_active_branch(&state).await {
            state.tombstone_consumed_uuids(event_id, [(solid_id, uuid)]);
        }

        state.unregister_id_mapping(&uuid);

        broadcast_object_deleted(&uuid.to_string());
    }

    tracing::info!(
        solid_id = solid_id,
        uuid = ?uuid,
        "solid deleted and recorded (broadcast skipped for orphans)"
    );
    Ok(())
}

/// `DELETE /api/agent/parts` — clear the model: delete every part
/// through the canonical deletion sequence (timeline-recorded,
/// tombstoned, broadcast — NOT a silent wipe). The agent's "clean the
/// viewport" verb as one call.
async fn clear_all_geometry(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    auth_middleware::enforce_permission(
        &auth_info,
        Permission::DeleteGeometry,
        "clear_all_geometry",
    )?;

    // Sweep the KERNEL store, not the uuid mapping — orphan solids
    // (no public uuid) must be cleared too, or "clear" leaves invisible
    // residue an agent can list but never remove.
    let solid_ids: Vec<u32> = {
        let model = model_handle.read().await;
        model.solids.iter().map(|(id, _)| id).collect()
    };
    let mut deleted = 0usize;
    let mut kept = Vec::new();
    for solid_id in solid_ids {
        let uuid = state.uuid_in_model(&model_handle, solid_id);
        match delete_solid_core(&state, &model_handle, uuid, solid_id).await {
            Ok(()) => deleted += 1,
            Err(e) => kept.push(serde_json::json!({ "part_id": solid_id, "reason": e.error })),
        }
    }
    if !kept.is_empty() {
        // The sweep below empties the whole model; a body that is still
        // there, mapped and unrecorded as deleted, is not swept away.
        return Ok(Json(serde_json::json!({
            "success": false,
            "deleted": deleted,
            "kept": kept,
        })));
    }

    // Sweep orphaned geometry (vertices/edges/curves/surfaces left by an
    // upstream op that materialised entities then failed — e.g. a sketch
    // lifted into edges followed by a revolve that failed validation). Deleting
    // solids does not remove these, and they poison later op validation with
    // phantom connectivity errors. clear_geometry makes "clear" a true reset,
    // matching clear_timeline, without needing a full timeline rewind.
    //
    // Every solid above was already timeline-recorded individually by
    // `delete_solid_core`, so `swept` here is normally just the true
    // orphans — but `clear_geometry` also reports any solid it had to wipe
    // (e.g. one whose `delete_solid_core` call hit the `Err` / rollback
    // path and was left behind), so this stays honest even off the happy
    // path. `clear_geometry` itself never records (see its doc comment —
    // it has test call sites with no recorder attached); this is the one
    // production caller, and the one place a "clear" is a genuine,
    // user-visible, once-per-call event, so recording lives here rather
    // than inside the kernel primitive.
    let swept = model_handle.write().await.clear_geometry();
    if !swept.is_empty() {
        let model = model_handle.read().await;
        // Both channels declare the SAME refs: `deleted` is the honest
        // "this stopped existing" fact (the whole point of this fix —
        // before it, this sweep left zero trace); `inputs` satisfies the
        // lineage ratchet's real question — an operation that consumed
        // model entities must name them as inputs, not just as an
        // allowlisted "constructive root" — which a clear genuinely is
        // not: it consumes exactly the orphans it destroys. Mirrors
        // `delete_solid_core`'s `with_input_solids` + `with_deleted_refs`
        // pairing on the SAME id above.
        model.record_operation(
            geometry_engine::operations::recorder::RecordedOperation::new("clear_geometry")
                .with_parameters(serde_json::json!({ "swept": swept.len() }))
                .with_input_refs(swept.clone())
                .with_deleted_refs(swept),
        );
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "deleted": deleted,
    })))
}

/// `GET /api/scene/snapshot` — the full scene for (re)connecting clients.
///
/// The viewport's scene state is otherwise populated ONLY by WS
/// broadcasts, so a client that connects late — or reconnects after a
/// server restart — could never recover the model (stale scenes, dead
/// UUIDs, "deletes do nothing": the 2026-06-12 live-session strand).
/// Returns every mapped solid in the same payload shape as the
/// `ObjectCreated` broadcast so the frontend reuses its existing
/// conversion path. Orphan solids (no public UUID) are skipped — they
/// have no client-addressable identity.
async fn scene_snapshot(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
) -> Json<serde_json::Value> {
    // Meshing every part is the expensive part of a snapshot (hundreds of
    // parts after an assembly import), so it runs on the blocking pool, in
    // parallel, never on an async worker.
    let model = model_handle.clone().read_owned().await;
    let local_to_uuid = state.local_to_uuid.clone();
    let solid_colors = state.solid_colors.clone();
    let built = tokio::task::spawn_blocking(move || {
        scene_snapshot_body(&model, &local_to_uuid, &solid_colors)
    })
    .await;
    match built {
        Ok(body) => Json(body),
        Err(e) => {
            tracing::error!(target: "snapshot", error = %e, "scene snapshot task failed");
            Json(serde_json::json!({ "objects": [], "missing": [], "error": "snapshot failed" }))
        }
    }
}

/// Display meshes (DEFAULT tessellation parameters — what the snapshot and
/// the viewport broadcasts carry) for `ids`: each solid's cached mesh where
/// it still has one, the rest tessellated in one parallel batch and cached on
/// the solid for the next reader. The cache is cleared by every mutation seam
/// that clears the solid's certificate (`Solid::invalidate_certificate`), and
/// a mesh is only stored if the solid was not touched while it was being
/// built, so a cached mesh is always the mesh of the solid as it stands.
/// Ids not in the model are skipped.
pub(crate) fn display_meshes(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    ids: &[u32],
) -> HashMap<u32, Arc<geometry_engine::tessellation::TriangleMesh>> {
    use geometry_engine::tessellation::{tessellate_solids, TessellationParams};
    let mut out = HashMap::with_capacity(ids.len());
    let mut cold: Vec<u32> = Vec::new();
    let mut epochs: HashMap<u32, u64> = HashMap::new();
    for &id in ids {
        let Some(solid) = model.solids.get(id) else {
            continue;
        };
        match solid.cached_display_mesh() {
            Some(mesh) => {
                out.insert(id, mesh);
            }
            None => {
                epochs.insert(id, solid.mutation_epoch());
                cold.push(id);
            }
        }
    }
    if !cold.is_empty() {
        for (id, mesh) in tessellate_solids(model, &cold, &TessellationParams::default()) {
            let mesh = Arc::new(mesh);
            if let (Some(solid), Some(&epoch)) = (model.solids.get(id), epochs.get(&id)) {
                solid.store_display_mesh(Arc::clone(&mesh), epoch);
            }
            out.insert(id, mesh);
        }
    }
    out
}

/// The scene snapshot's body: every registered part with its mesh, placement,
/// verdict and colour, plus the imported uses that built no solid.
fn scene_snapshot_body(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    local_to_uuid: &DashMap<u32, uuid::Uuid>,
    solid_colors: &DashMap<u32, [u8; 3]>,
) -> serde_json::Value {
    let registered: Vec<(u32, uuid::Uuid)> = model
        .solids
        .iter()
        .filter_map(|(solid_id, _)| {
            local_to_uuid
                .get(&solid_id)
                .map(|entry| (solid_id, *entry.value()))
        })
        .collect();
    let ids: Vec<u32> = registered.iter().map(|(id, _)| *id).collect();
    // Each part's cached display mesh; only parts that changed since their
    // last one (or never had one) are tessellated, and their meshes cached.
    let mut meshes = display_meshes(model, &ids);
    let mut objects: Vec<serde_json::Value> = Vec::with_capacity(registered.len());

    for (solid_id, uuid) in registered {
        let (Some(solid), Some(mesh)) = (model.solids.get(solid_id), meshes.remove(&solid_id))
        else {
            continue;
        };
        let mesh = mesh.to_threejs();
        let name = solid
            .name
            .clone()
            .unwrap_or_else(|| format!("solid_{solid_id}"));
        objects.push(serde_json::json!({
            "id": uuid.to_string(),
            "name": name,
            "mesh": {
                "vertices": mesh.positions,
                "indices":  mesh.indices,
                "normals":  mesh.normals,
                "face_ids": mesh.face_map.unwrap_or_default(),
            },
            "analytical_geometry": {
                "solid_id": solid_id,
                "primitive_type": "snapshot",
                "parameters": serde_json::Value::Null,
            },
            "transform": {
                "translation": [0.0, 0.0, 0.0],
                "rotation":    [0.0, 0.0, 0.0, 1.0],
                "scale":       [1.0, 1.0, 1.0],
            },
            // Same state the live `ObjectCreated` push declares. The client
            // reads these verbatim: omitting them hydrated every part HIDDEN
            // on page load.
            "visible": true,
            "locked":  false,
            // Where the part sits in an imported assembly (null for a part
            // no assembly placed), and its cached soundness verdict (null =
            // not certified since it last changed; never computed here).
            "assembly": model.solid_occurrence(solid_id),
            "sound":    model.cached_soundness(solid_id),
            // The part's registered colour (`set_part_color`), so the
            // snapshot alone restores it — it is the one path a
            // (re)connecting client hydrates from. Absent → client default.
            "material": solid_colors.get(&solid_id).map(|c| {
                let [r, g, b] = *c;
                serde_json::json!({
                    "diffuse_color": [
                        f64::from(r) / 255.0,
                        f64::from(g) / 255.0,
                        f64::from(b) / 255.0,
                        1.0,
                    ],
                    "metallic":  0.1,
                    "roughness": 0.8,
                    "emission":  [0.0, 0.0, 0.0],
                    "name":      "registered",
                })
            }),
        }));
    }

    // Uses of imported parts that built no solid: not objects (nothing to
    // draw), listed so the browser shows what is ABSENT and why.
    let missing: Vec<serde_json::Value> = model
        .missing_occurrences()
        .iter()
        .map(|(occ, reason)| serde_json::json!({ "assembly": occ, "reason": reason }))
        .collect();

    serde_json::json!({ "objects": objects, "missing": missing })
}

/// `POST /api/parts/uuid/{uuid}/name` — rename a part, durably.
///
/// Writes the new name into the kernel solid (`Solid::name`) — the single
/// source every name reader derives from (`/api/scene/snapshot` reload
/// hydration, the readable layer, `/api/agent/parts`) — then rebroadcasts
/// the object under its existing UUID so every connected client's tree
/// updates live. Renames were previously frontend-local only, so a reload
/// reverted them to the `solid_{id}` fallback.
async fn rename_part_by_uuid(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(uuid): Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, error_catalog::ApiError> {
    use error_catalog::{ApiError, ErrorCode};
    use geometry_engine::tessellation::{tessellate_solid, TessellationParams};

    let uuid = Uuid::parse_str(&uuid).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("not a valid UUID: {uuid}"),
        )
    })?;
    let name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::missing_field("name"))?;
    if name.chars().count() > 200 {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "name too long (max 200 characters)".to_string(),
        ));
    }
    let solid_id = state.get_local_id(&uuid).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("no kernel solid registered for {uuid}"),
        )
    })?;

    {
        let mut model = model_handle.write().await;
        let solid = model
            .solids
            .get_mut(solid_id)
            .ok_or_else(|| ApiError::solid_not_found(solid_id))?;
        solid.name = Some(name.to_string());
    }

    // Rebroadcast under the same UUID (same-UUID upsert replaces in place)
    // so other connected clients pick the rename up live.
    let tri_mesh = {
        let model = model_handle.read().await;
        let solid = model
            .solids
            .get(solid_id)
            .ok_or_else(|| ApiError::solid_not_found(solid_id))?;
        tessellate_solid(solid, &model, &TessellationParams::default())
    };
    let (vertices, indices, normals, face_ids) = flatten_tri_mesh(&tri_mesh);
    let params = serde_json::json!({ "renamed": true });
    broadcast_object_updated(
        &uuid.to_string(),
        name,
        solid_id,
        "rename",
        &params,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );

    // DURABILITY Slice 3 (#39): the rename is now a recorded event, so it
    // survives a replay-only boot. Before this, the endpoint wrote `Solid::name`
    // in RAM and rebroadcast only — a restart lost the rename.
    record_set_name(
        &state,
        state.parts.part_of_model(&model_handle),
        solid_id,
        name,
    );

    Ok(Json(serde_json::json!({
        "success":  true,
        "solid_id": solid_id,
        "name":     name,
    })))
}

// Session lifecycle handlers (real implementations follow).
//
// `process_voice_command` is a thin discovery endpoint: the ASR provider
// is configured per-deployment (Whisper / Azure / Google) and full
// audio→geometry flow lives behind `/api/ai/process` once a transcript
// is available. This endpoint exists so AI agents and frontend clients
// can discover the supported capability set without uploading audio.
async fn process_voice_command(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(_state): State<AppState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if !auth_info.permissions.contains(&Permission::CreateGeometry) {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "message": "Voice command discovery — POST audio transcripts to /api/ai/process",
        "capabilities": ["create", "modify", "query"],
        "audio_pipeline_endpoint": "/api/ai/process",
        "user_id": auth_info.user_id
    })))
}

async fn list_sessions(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    // Get active sessions
    let sessions = state.session_manager.list_sessions().await;

    // Filter sessions based on user permissions
    let visible_sessions: Vec<_> = sessions
        .into_iter()
        .filter(|s| {
            // Users can see their own sessions or all sessions if admin
            let session_owner_id = s.get("owner_id").and_then(|v| v.as_str()).unwrap_or("");
            session_owner_id == auth_info.user_id
                || auth_info.permissions.contains(&Permission::ViewAllSessions)
        })
        .collect();

    Ok(Json(serde_json::json!({
        "success": true,
        "sessions": visible_sessions,
        "count": visible_sessions.len()
    })))
}

async fn create_session(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    // Check permissions
    if !auth_info.permissions.contains(&Permission::CreateSession) {
        return Err(StatusCode::FORBIDDEN);
    }

    // Create new session
    let session_id = state
        .session_manager
        .create_session(auth_info.user_id.clone())
        .await;

    Ok(Json(serde_json::json!({
        "success": true,
        "session_id": session_id,
        "owner_id": auth_info.user_id,
        "created_at": chrono::Utc::now()
    })))
}

async fn get_session(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    // Get session details
    let session_ref = state
        .session_manager
        .get_session(&id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let session = session_ref.read().await;

    // Check permissions - users can see their own sessions or all if admin
    if session.owner_id != auth_info.user_id
        && !auth_info.permissions.contains(&Permission::ViewAllSessions)
    {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "session": *session
    })))
}

async fn delete_session(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    // Get session to check ownership
    let session_ref = state
        .session_manager
        .get_session(&id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let session = session_ref.read().await;

    // Check permissions - users can delete their own sessions or all if admin
    if session.owner_id != auth_info.user_id
        && !auth_info
            .permissions
            .contains(&Permission::DeleteAllSessions)
    {
        return Err(StatusCode::FORBIDDEN);
    }

    drop(session); // Release the read lock

    // Delete session
    state
        .session_manager
        .delete_session(&id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to delete session: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    Ok(StatusCode::NO_CONTENT)
}

async fn join_session(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    // Check if session exists
    let session = state
        .session_manager
        .get_session(&id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    // Check permissions
    if !auth_info.permissions.contains(&Permission::JoinSession) {
        return Err(StatusCode::FORBIDDEN);
    }

    // Add user to session
    state
        .session_manager
        .join_session(&id, &auth_info.user_id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to join session: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    Ok(StatusCode::OK)
}

async fn leave_session(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    // Remove user from session
    state
        .session_manager
        .leave_session(&id, &auth_info.user_id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to leave session: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    Ok(StatusCode::OK)
}

async fn get_user_permissions(
    State(state): State<AppState>,
    auth_info: auth_middleware::AuthInfo,
) -> Result<Json<serde_json::Value>, StatusCode> {
    // Return user's current permissions
    let permission_strings: Vec<String> = auth_info
        .permissions
        .iter()
        .map(|p| format!("{:?}", p))
        .collect();

    Ok(Json(serde_json::json!({
        "success": true,
        "user_id": auth_info.user_id,
        "permissions": permission_strings,
        "is_api_key": auth_info.is_api_key
    })))
}

async fn update_user_permissions(
    Extension(auth_info): Extension<auth_middleware::AuthInfo>,
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    Json(permissions): Json<serde_json::Value>,
) -> Result<StatusCode, StatusCode> {
    // Check if user has admin permissions
    if !auth_info
        .permissions
        .contains(&Permission::ManagePermissions)
    {
        return Err(StatusCode::FORBIDDEN);
    }

    // Parse new permissions from JSON
    let new_permissions = permissions
        .get("permissions")
        .and_then(|p| p.as_array())
        .ok_or(StatusCode::BAD_REQUEST)?;

    // Convert string permissions to Permission enum
    let parsed_permissions: Vec<Permission> = new_permissions
        .iter()
        .filter_map(|p| {
            p.as_str().and_then(|s| match s {
                "CreateGeometry" => Some(Permission::CreateGeometry),
                "ModifyGeometry" => Some(Permission::ModifyGeometry),
                "DeleteGeometry" => Some(Permission::DeleteGeometry),
                "ViewGeometry" => Some(Permission::ViewGeometry),
                "ExportGeometry" => Some(Permission::ExportGeometry),
                "RecordSession" => Some(Permission::RecordSession),
                _ => None,
            })
        })
        .collect();

    // Update permissions across all sessions where user is a member
    // Since permission system is session-based, we need to update each session
    let session_ids = state.session_manager.list_session_ids().await;
    let mut updated_sessions = 0;

    for session_id in session_ids {
        // Check if user is in this session
        if let Ok(session_users) = state.permission_manager.get_session_users(&session_id) {
            if session_users.iter().any(|u| u.user_id == user_id) {
                // Grant each permission to the user in this session
                for permission in &parsed_permissions {
                    let _ = state.permission_manager.grant_permission(
                        &session_id,
                        &user_id,
                        *permission,
                        &auth_info.user_id,
                    );
                }
                updated_sessions += 1;
            }
        }
    }

    tracing::info!(
        "Updated permissions for user {} across {} sessions",
        user_id,
        updated_sessions
    );

    Ok(StatusCode::OK)
}

async fn list_roles(
    State(state): State<AppState>,
    auth_info: auth_middleware::AuthInfo,
) -> Result<Json<serde_json::Value>, StatusCode> {
    // Define available roles
    let roles = vec![
        serde_json::json!({
            "id": "admin",
            "name": "Administrator",
            "permissions": [
                "CreateGeometry", "ModifyGeometry", "DeleteGeometry",
                "ViewGeometry", "ExportGeometry", "RecordSession",
                "ManagePermissions", "ViewAllSessions", "DeleteAllSessions"
            ]
        }),
        serde_json::json!({
            "id": "designer",
            "name": "Designer",
            "permissions": [
                "CreateGeometry", "ModifyGeometry", "ViewGeometry",
                "ExportGeometry", "RecordSession"
            ]
        }),
        serde_json::json!({
            "id": "viewer",
            "name": "Viewer",
            "permissions": ["ViewGeometry"]
        }),
    ];

    Ok(Json(serde_json::json!({
        "success": true,
        "roles": roles,
        "current_user_role": if auth_info.permissions.contains(&Permission::ManagePermissions) {
            "admin"
        } else if auth_info.permissions.contains(&Permission::CreateGeometry) {
            "designer"
        } else {
            "viewer"
        }
    })))
}

// Basic API endpoints
async fn root() -> axum::response::Html<String> {
    // Read the dashboard HTML from file - try multiple locations
    let html = std::fs::read_to_string("dashboard.html")
        .or_else(|_| std::fs::read_to_string("api-server/dashboard.html"))
        .or_else(|_| std::fs::read_to_string("roshera-backend/api-server/dashboard.html"))
        .unwrap_or_else(|_| {
            // Fallback if file not found
            r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>Roshera CAD API</title>
</head>
<body>
    <h1>Dashboard file not found</h1>
    <p>Please ensure dashboard.html is in the working directory.</p>
</body>
</html>"#
                .to_string()
        });

    axum::response::Html(html)
}

// Global metrics tracking
use axum::response::sse::Event as SseEvent;
use futures::stream::Stream;
use std::sync::atomic::AtomicUsize; // `Ordering` already imported at the top of this file
use tokio::sync::broadcast;

static TOTAL_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_WEBSOCKETS: AtomicUsize = AtomicUsize::new(0);
static SERVER_START_TIME: std::sync::LazyLock<std::time::Instant> =
    std::sync::LazyLock::new(|| std::time::Instant::now());

// Global system monitor for accurate CPU readings
static SYSTEM_MONITOR: std::sync::LazyLock<Arc<Mutex<sysinfo::System>>> =
    std::sync::LazyLock::new(|| {
        let mut sys = sysinfo::System::new();
        // Initial refresh to establish baseline
        sys.refresh_cpu_usage();
        std::thread::sleep(std::time::Duration::from_millis(200));
        sys.refresh_cpu_usage();
        Arc::new(Mutex::new(sys))
    });

// Create a global log broadcaster
static LOG_BROADCASTER: std::sync::LazyLock<broadcast::Sender<LogMessage>> =
    std::sync::LazyLock::new(|| {
        let (tx, _) = broadcast::channel(100);
        tx
    });

#[derive(Clone, serde::Serialize)]
struct LogMessage {
    timestamp: String,
    level: String,
    message: String,
}

// Function to broadcast logs
fn broadcast_log(level: &str, message: &str) {
    let log_msg = LogMessage {
        timestamp: chrono::Utc::now().to_rfc3339(),
        level: level.to_string(),
        message: message.to_string(),
    };
    let _ = LOG_BROADCASTER.send(log_msg);
}

/// Pre-serialized `ServerMessage` JSON frames pushed by side-channel
/// kernel mutators (REST `/api/geometry`, AI command runners, etc.).
/// Every WS connection subscribes once on connect and forwards
/// received frames straight to its peer, so a human watching the
/// viewport sees live updates regardless of who poked the kernel.
static GEOMETRY_BROADCASTER: std::sync::LazyLock<broadcast::Sender<String>> =
    std::sync::LazyLock::new(|| {
        let (tx, _) = broadcast::channel(256);
        tx
    });

/// Push the whole live scene to every connected client as one `SceneSync`
/// frame (the app replaces its scene from it). Sent after a history replay
/// replaces the live model -- an edit from the sheet, undo, redo, a branch
/// switch -- so the 3D view shows what the server now holds. Before, those
/// paths sent no geometry frame and the viewport kept the old meshes.
pub(crate) async fn broadcast_scene_sync(state: &AppState) {
    let model = state.model.clone().read_owned().await;
    let local_to_uuid = state.local_to_uuid.clone();
    let solid_colors = state.solid_colors.clone();
    let built = tokio::task::spawn_blocking(move || {
        scene_snapshot_body(&model, &local_to_uuid, &solid_colors)
    })
    .await;
    match built {
        Ok(body) => {
            let frame = serde_json::json!({
                "type": "SceneSync",
                "payload": { "objects": body["objects"].clone() },
            });
            if let Ok(text) = serde_json::to_string(&frame) {
                let _ = GEOMETRY_BROADCASTER.send(text);
            }
        }
        Err(e) => {
            tracing::error!(target: "snapshot", error = %e, "scene sync broadcast failed");
        }
    }
}

/// Subscriber handle for `protocol::message_handlers::handle_websocket_connection`.
pub fn geometry_broadcaster() -> &'static broadcast::Sender<String> {
    &GEOMETRY_BROADCASTER
}

/// Flatten a `TriangleMesh` into the wire-friendly Three.js layout: a
/// flat `vertices` / `normals` array (3 floats per vertex), an `indices`
/// array (3 u32 per triangle), and a `face_ids` array (one `FaceId` per
/// triangle, length = `indices.len() / 3`). The `face_ids` payload is
/// what the frontend uses to resolve a Three.js raycast hit (which
/// gives a triangle index) back to the kernel `FaceId` — the unlock
/// for interactive face picking. `face_map` is sized by tessellation
/// per the kernel's contract; if it ever comes back shorter than the
/// triangle count we pad with `0` rather than panic — the frontend
/// just won't be able to face-pick those triangles.
pub(crate) fn flatten_tri_mesh(
    tri_mesh: &geometry_engine::tessellation::TriangleMesh,
) -> (Vec<f32>, Vec<u32>, Vec<f32>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(tri_mesh.vertices.len() * 3);
    let mut normals = Vec::with_capacity(tri_mesh.vertices.len() * 3);
    for v in &tri_mesh.vertices {
        vertices.push(v.position.x as f32);
        vertices.push(v.position.y as f32);
        vertices.push(v.position.z as f32);
        normals.push(v.normal.x as f32);
        normals.push(v.normal.y as f32);
        normals.push(v.normal.z as f32);
    }
    let mut indices = Vec::with_capacity(tri_mesh.triangles.len() * 3);
    for tri in &tri_mesh.triangles {
        indices.push(tri[0]);
        indices.push(tri[1]);
        indices.push(tri[2]);
    }
    let mut face_ids = Vec::with_capacity(tri_mesh.triangles.len());
    for i in 0..tri_mesh.triangles.len() {
        face_ids.push(tri_mesh.face_map.get(i).copied().unwrap_or(0));
    }
    (vertices, indices, normals, face_ids)
}

/// Compute the axis-aligned bounding box of a flat `[x0, y0, z0, x1, y1, z1, …]`
/// vertex array. Returns `([min_x, min_y, min_z], [max_x, max_y, max_z],
/// [center_x, center_y, center_z])`. An empty input yields the origin in
/// all three slots — callers should treat that as a degenerate fall-back.
fn compute_bbox_and_center(vertices: &[f32]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    if vertices.len() < 3 {
        return ([0.0; 3], [0.0; 3], [0.0; 3]);
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for chunk in vertices.chunks_exact(3) {
        for axis in 0..3 {
            if chunk[axis] < min[axis] {
                min[axis] = chunk[axis];
            }
            if chunk[axis] > max[axis] {
                max[axis] = chunk[axis];
            }
        }
    }
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    (min, max, center)
}

/// Stamp a record a handler forwards itself (a consolidated event built after
/// its sub-operations' records were suppressed) with the allocation cursor of
/// the model the operation ran on -- the pinned part's or the document's
/// (`ActiveModel`) -- where it began and where it ended, so a replay
/// allocates exactly its ids (document-stable ids,
/// `geometry_engine::primitives::allocation`). The caller must not hold that
/// model's lock.
pub(crate) async fn stamp_with_model(
    model_handle: &crate::bounded_exec::ModelHandle,
    record: &mut geometry_engine::operations::recorder::RecordedOperation,
) {
    model_handle.read().await.stamp_allocation(record);
}

/// DURABILITY Slice 3 (#39, spec §2.3) — append a durable `set_name` event so a
/// part's display name survives a replay-only boot. `atomic_op::create_solid`
/// writes the name to `Solid::name` in memory; this records the SAME binding as
/// a timeline event (target solid in `inputs[0]`, string in `params.name`) so a
/// rebuilt model re-attaches it via the `set_name` replay arm. The name thus
/// rides the model and survives every replay path, not just a boot restore.
/// `part` is the pinned part whose solid it is (`None` for the document's
/// model): solid numbers repeat across models, so the step says which.
/// Best-effort: an event that fails to enqueue is logged, never fatal — the live
/// in-memory name is unaffected. Skipped when durability is disabled, for parity
/// with the pre-durability server.
pub(crate) fn record_set_name(
    state: &AppState,
    part: Option<Uuid>,
    solid_id: geometry_engine::primitives::solid::SolidId,
    name: &str,
) {
    if !durability::durability_enabled() {
        return;
    }
    use geometry_engine::operations::recorder::OperationRecorder as _;
    let mut record = geometry_engine::operations::recorder::RecordedOperation::new("set_name")
        .with_parameters(serde_json::json!({ "name": name }))
        .with_input_solids([solid_id as u64]);
    part_mgr::stamp_part(&mut record, part);
    if let Err(e) = state.timeline_recorder.record(record) {
        tracing::warn!(target: "durability", "set_name event not recorded: {e}");
    }
}

/// DURABILITY Slice 3 (#39, spec §2.3) — append a durable `set_color` event so a
/// part's display colour survives a replay-only boot. `set_part_color` writes
/// the colour to `AppState.solid_colors` (a display registry outside the B-Rep
/// model); this records it as a timeline event (target solid in `inputs[0]`,
/// RGB in `params.rgb`) so `durability::boot_replay` re-keys it onto the rebuilt
/// solid through the replay id-remap. Best-effort + durability-gated as above.
pub(crate) fn record_set_color(state: &AppState, part: Option<Uuid>, solid_id: u32, rgb: [u8; 3]) {
    if !durability::durability_enabled() {
        return;
    }
    use geometry_engine::operations::recorder::OperationRecorder as _;
    let mut record = geometry_engine::operations::recorder::RecordedOperation::new("set_color")
        .with_parameters(serde_json::json!({ "rgb": [rgb[0], rgb[1], rgb[2]] }))
        .with_input_solids([solid_id as u64]);
    part_mgr::stamp_part(&mut record, part);
    if let Err(e) = state.timeline_recorder.record(record) {
        tracing::warn!(target: "durability", "set_color event not recorded: {e}");
    }
}

/// Build an `ObjectCreated` frame matching `roshera-app/src/lib/ws-schemas.ts`
/// and publish it. Field names are snake_case to match `cadObjectSchema`.
///
/// `face_ids` is the per-triangle B-Rep `FaceId` array from
/// `TriangleMesh::face_map`. Length is `indices.len() / 3`. Frontend uses
/// it to map a Three.js raycast hit (which gives a triangle index) back
/// to a kernel face — that's what unlocks interactive face picking.
///
/// Bounding box and center are computed from the vertex array; volume
/// and surface area remain zero until the kernel exposes a per-solid
/// query for them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn broadcast_object_created(
    object_id: &str,
    name: &str,
    solid_id: u32,
    primitive_type: &str,
    parameters: &serde_json::Value,
    vertices: &[f32],
    indices: &[u32],
    normals: &[f32],
    face_ids: &[u32],
    position: [f32; 3],
) {
    broadcast_object_created_with(
        object_id,
        name,
        solid_id,
        primitive_type,
        parameters,
        vertices,
        indices,
        normals,
        face_ids,
        position,
        &serde_json::Value::Null,
    );
}

/// [`broadcast_object_created`] plus `extra` payload fields (an object whose
/// keys are merged into the frame's payload, e.g. an imported part's
/// `assembly` placement and `sound` verdict). `Null` adds nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn broadcast_object_created_with(
    object_id: &str,
    name: &str,
    solid_id: u32,
    primitive_type: &str,
    parameters: &serde_json::Value,
    vertices: &[f32],
    indices: &[u32],
    normals: &[f32],
    face_ids: &[u32],
    position: [f32; 3],
    extra: &serde_json::Value,
) {
    let now = chrono::Utc::now().timestamp_millis();
    let (bbox_min, bbox_max, center) = compute_bbox_and_center(vertices);
    let mut frame = serde_json::json!({
        "type": "ObjectCreated",
        "payload": {
            "id": object_id,
            "name": name,
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analytical_geometry": {
                "solid_id":       solid_id,
                "primitive_type": primitive_type,
                "parameters":     parameters,
                "properties": {
                    "volume":         0.0,
                    "surface_area":   0.0,
                    "bounding_box":   { "min": bbox_min, "max": bbox_max },
                    "center_of_mass": center,
                }
            },
            "transform": {
                "translation": position,
                "rotation":    [0.0, 0.0, 0.0, 1.0],
                "scale":       [1.0, 1.0, 1.0],
            },
            "material": {
                "diffuse_color": [0.7, 0.7, 0.75, 1.0],
                "metallic":      0.1,
                "roughness":     0.8,
                "emission":      [0.0, 0.0, 0.0],
                "name":          "default",
            },
            "visible":     true,
            "locked":      false,
            "children":    [],
            "metadata":    {},
            "created_at":  now,
            "modified_at": now,
        }
    });
    if let (Some(extra), Some(payload)) = (
        extra.as_object(),
        frame.get_mut("payload").and_then(|p| p.as_object_mut()),
    ) {
        for (k, v) in extra {
            payload.insert(k.clone(), v.clone());
        }
    }
    if let Ok(text) = serde_json::to_string(&frame) {
        let _ = GEOMETRY_BROADCASTER.send(text);
    }
}

/// Publish an `ObjectDeleted` frame so every connected viewer drops the
/// solid from its scene. Used by the boolean op (consumed operands) and
/// the DELETE endpoint. Modifying ops (shell, mirror, fillet, chamfer,
/// face-extrude) deliberately do NOT use this — they preserve UUID and
/// emit `ObjectUpdated` instead so body identity survives across the
/// modification (browser keeps "Box 1" as "Box 1" with a Fillet child,
/// not a fresh "Fillet 7" replacement).
pub(crate) fn broadcast_object_deleted(object_id: &str) {
    let frame = serde_json::json!({
        "type": "ObjectDeleted",
        "payload": { "id": object_id }
    });
    if let Ok(text) = serde_json::to_string(&frame) {
        let _ = GEOMETRY_BROADCASTER.send(text);
    }
}

/// Build an `ObjectUpdated` frame matching `roshera-app/src/lib/ws-schemas.ts`
/// `cadObjectSchema` and publish it. Frame shape is byte-identical to
/// `ObjectCreated` — the discriminant just signals "merge into existing
/// id, do not destroy" to the WS bridge (`updateObject(id, patch)` in
/// scene-store, vs the create-side upsert that also pushes into
/// `objectOrder` and clears related selection state).
///
/// Use this from every modifying op (shell, mirror, fillet, chamfer,
/// face-extrude) so the body's UUID survives the kernel mutation,
/// preserving lineage in the browser / feature tree / agent reports.
/// `solid_id` is the kernel solid id post-modification; it may differ
/// from the pre-op id if the kernel chose to mint a fresh `SolidId`
/// internally — the public UUID does not care, only the kernel mapping
/// does. The caller is responsible for re-pointing the UUID mapping
/// (unregister + register with the same UUID) when that happens.
///
/// `name` should be the existing user-visible name of the object — the
/// frontend bridge merges fields, but defensively pinning the name
/// here means a future bridge refactor cannot accidentally rename a
/// body via a modifying op. Callers typically look the name up from
/// scene state or, if unavailable, pass through whatever name the
/// kernel parameters carry.
#[allow(clippy::too_many_arguments)]
pub(crate) fn broadcast_object_updated(
    object_id: &str,
    name: &str,
    solid_id: u32,
    primitive_type: &str,
    parameters: &serde_json::Value,
    vertices: &[f32],
    indices: &[u32],
    normals: &[f32],
    face_ids: &[u32],
    position: [f32; 3],
) {
    let now = chrono::Utc::now().timestamp_millis();
    let (bbox_min, bbox_max, center) = compute_bbox_and_center(vertices);
    let frame = serde_json::json!({
        "type": "ObjectUpdated",
        "payload": {
            "id": object_id,
            "name": name,
            "mesh": {
                "vertices": vertices,
                "indices":  indices,
                "normals":  normals,
                "face_ids": face_ids,
            },
            "analytical_geometry": {
                "solid_id":       solid_id,
                "primitive_type": primitive_type,
                "parameters":     parameters,
                "properties": {
                    "volume":         0.0,
                    "surface_area":   0.0,
                    "bounding_box":   { "min": bbox_min, "max": bbox_max },
                    "center_of_mass": center,
                }
            },
            "transform": {
                "translation": position,
                "rotation":    [0.0, 0.0, 0.0, 1.0],
                "scale":       [1.0, 1.0, 1.0],
            },
            "material": {
                "diffuse_color": [0.7, 0.7, 0.75, 1.0],
                "metallic":      0.1,
                "roughness":     0.8,
                "emission":      [0.0, 0.0, 0.0],
                "name":          "default",
            },
            "visible":     true,
            "locked":      false,
            "children":    [],
            "metadata":    {},
            "created_at":  now,
            "modified_at": now,
        }
    });
    if let Ok(text) = serde_json::to_string(&frame) {
        let _ = GEOMETRY_BROADCASTER.send(text);
    }
}

/// Publish an `ObjectColor` frame so every connected viewer recolours the
/// solid in its live 3D viewport. Lightweight (no mesh re-send) — the body
/// is the existing object UUID plus an RGB triple in 0..=255. The WS bridge
/// maps this onto the scene-store object's material (see `setObjectColor`),
/// keeping the live viewport in sync with the colour registry that the
/// agent-eye render (`/api/agent/scene/orbit`) already consumes. This closes
/// the "#12" wiring: `set_part_color` now reaches the browser, not just the
/// render. Frame shape mirrors `ObjectDeleted` (thin `type` + `payload`).
pub(crate) fn broadcast_object_color(object_id: &str, color: [u8; 3]) {
    let frame = serde_json::json!({
        "type": "ObjectColor",
        "payload": {
            "object_id": object_id,
            "color": color,
        }
    });
    if let Ok(text) = serde_json::to_string(&frame) {
        let _ = GEOMETRY_BROADCASTER.send(text);
    }
}

// SSE endpoint for streaming logs
async fn stream_logs() -> Sse<impl Stream<Item = Result<SseEvent, std::convert::Infallible>>> {
    let mut rx = LOG_BROADCASTER.subscribe();

    let stream = async_stream::stream! {
        // Send initial connection message. Falls back to a plain-text event
        // if JSON serialization of the static connect message ever fails.
        let connect_msg = LogMessage {
            timestamp: chrono::Utc::now().to_rfc3339(),
            level: "INFO".to_string(),
            message: "Connected to log stream".to_string(),
        };
        let connect_event = SseEvent::default()
            .json_data(&connect_msg)
            .unwrap_or_else(|_| SseEvent::default().data("Connected to log stream"));
        yield Ok(connect_event);

        // Stream logs as they come. Skip any log entry whose JSON encoding
        // fails rather than terminating the stream.
        while let Ok(log) = rx.recv().await {
            match SseEvent::default().json_data(&log) {
                Ok(event) => yield Ok(event),
                Err(err) => {
                    tracing::warn!("Dropped log SSE event due to serialization error: {err}");
                    continue;
                }
            }
        }
    };

    Sse::new(stream)
}

/// `GET /api/durability/status` — the honest, typed durability boot outcome
/// (task #39). Surfaces whether the persisted event log replayed cleanly, was
/// quarantined (and where it broke), was empty, or is disabled. A quarantined
/// document is reported here, never silently served as complete.
async fn durability_status_endpoint(State(state): State<AppState>) -> Json<serde_json::Value> {
    let status = state.durability_status.read().await.clone();
    let quarantined = matches!(status, durability::DurabilityStatus::Quarantined { .. });
    let document_id = state.active_document.read().await.clone();
    Json(serde_json::json!({
        "session_id": document_id,
        "durability_enabled": durability::durability_enabled(),
        "quarantined": quarantined,
        "status": status,
    }))
}

async fn enhanced_health(State(state): State<AppState>) -> Json<serde_json::Value> {
    // Increment request counter
    TOTAL_REQUESTS.fetch_add(1, Ordering::Relaxed);

    // Calculate real uptime
    let uptime_secs = SERVER_START_TIME.elapsed().as_secs();
    let hours = uptime_secs / 3600;
    let minutes = (uptime_secs % 3600) / 60;
    let seconds = uptime_secs % 60;
    let uptime_str = if hours > 0 {
        format!("{}h {}m {}s", hours, minutes, seconds)
    } else if minutes > 0 {
        format!("{}m {}s", minutes, seconds)
    } else {
        format!("{}s", seconds)
    };

    // Get real session count
    let active_sessions = state.session_manager.list_sessions().await.len();

    let mut health_status = serde_json::json!({
        "status": "healthy",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "version": "0.1.0",
        // PROVENANCE: what this binary actually is, so a client records what the
        // SERVER said rather than what its operator claimed. Emitted by build.rs;
        // empty means the build had no git context, which is stated as an absence
        // rather than reported as a fabricated sha.
        "build": ({
            let sha = env!("ROSHERA_BUILD_SHA");
            let dirty = env!("ROSHERA_BUILD_DIRTY");
            if sha.is_empty() || dirty.is_empty() {
                serde_json::json!({
                    "absent": "this binary was built without git context, so it \
                               cannot state its own commit; rebuild inside the \
                               repository to make the build identifiable"
                })
            } else {
                serde_json::json!({ "sha": sha, "dirty": dirty == "1" })
            }
        }),
        "uptime": uptime_str,
        "metrics": {
            "total_requests": TOTAL_REQUESTS.load(Ordering::Relaxed),
            "active_sessions": active_sessions,
            "websocket_connections": ACTIVE_WEBSOCKETS.load(Ordering::Relaxed),
            "memory_usage_mb": 0, // Could get from system
        },
        "components": {}
    });

    // Check geometry engine health
    let geometry_health = match state.model.try_read() {
        Ok(_) => "healthy",
        Err(_) => "unhealthy",
    };
    health_status["components"]["geometry_engine"] = geometry_health.into();

    // Check session manager health
    let active_sessions = state.session_manager.list_session_ids().await.len();
    health_status["components"]["session_manager"] = serde_json::json!({
        "status": "healthy",
        "active_sessions": active_sessions
    });

    // Check timeline engine health
    let timeline_health = match state.timeline.try_read() {
        Ok(_) => "healthy",
        Err(_) => "unhealthy",
    };
    health_status["components"]["timeline_engine"] = timeline_health.into();

    // Overall status
    if geometry_health == "unhealthy" || timeline_health == "unhealthy" {
        health_status["status"] = "degraded".into();
    }

    Json(health_status)
}

/// Honest AI subsystem status.
///
/// Returns `status: "operational"` only if a real LLM provider key was
/// configured at server start. When `ai_configured` is false the
/// endpoint reports `status: "not_configured"` plus a remediation
/// hint, so agents can branch their behaviour off this single GET.
async fn get_ai_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    if !state.ai_configured.load(Ordering::SeqCst) {
        return Json(serde_json::json!({
            "status": "not_configured",
            "error_code": "ai_not_configured",
            "providers": {
                "llm": "unavailable",
            },
            "hint": "Connect a provider from the UI (Settings → AI Provider) \
                     or via PUT /api/ai/provider — no restart required. \
                     Alternatively set ANTHROPIC_API_KEY in the server \
                     environment before start.",
            "missing_env": ["ANTHROPIC_API_KEY"],
        }));
    }

    let active_llm = {
        let mgr = state.provider_manager.lock().await;
        mgr.llm()
            .map(|p| p.capabilities().name)
            .unwrap_or_else(|_| "unknown".to_string())
    };

    Json(serde_json::json!({
        "status": "operational",
        "providers": {
            "llm": active_llm,
        },
        "features": {
            "natural_language": true,
            "context_awareness": true,
            "session_integration": true,
            "streaming": true,
        },
    }))
}

/// Calculate confidence score from command text based on keyword analysis and complexity
/// Range: 0.0 (no confidence) to 1.0 (maximum confidence)
fn calculate_confidence_from_command(command: &str) -> f32 {
    let command_lower = command.to_lowercase();
    let words: Vec<&str> = command_lower.split_whitespace().collect();

    if words.is_empty() {
        return 0.0;
    }

    // Base confidence starts at moderate level
    let mut confidence = 0.6;

    // High confidence geometric keywords
    let high_confidence_keywords = [
        "create",
        "box",
        "sphere",
        "cylinder",
        "cone",
        "torus",
        "extrude",
        "revolve",
        "boolean",
        "union",
        "intersection",
        "difference",
        "fillet",
        "chamfer",
        "export",
        "import",
        "stl",
        "obj",
    ];

    // Medium confidence keywords
    let medium_confidence_keywords = [
        "make",
        "build",
        "generate",
        "add",
        "modify",
        "transform",
        "move",
        "rotate",
        "scale",
        "duplicate",
        "copy",
        "delete",
    ];

    // Low confidence or ambiguous keywords
    let low_confidence_keywords = [
        "maybe",
        "perhaps",
        "possibly",
        "might",
        "could",
        "probably",
        "think",
        "guess",
        "assume",
        "about",
        "around",
        "approximately",
    ];

    // Count keyword matches
    let mut high_matches = 0;
    let mut medium_matches = 0;
    let mut low_matches = 0;

    for word in &words {
        if high_confidence_keywords.contains(word) {
            high_matches += 1;
        } else if medium_confidence_keywords.contains(word) {
            medium_matches += 1;
        } else if low_confidence_keywords.contains(word) {
            low_matches += 1;
        }
    }

    // Adjust confidence based on keyword matches
    confidence += (high_matches as f32 * 0.15); // +15% per high-confidence word
    confidence += (medium_matches as f32 * 0.08); // +8% per medium-confidence word
    confidence -= (low_matches as f32 * 0.12); // -12% per uncertainty word

    // Boost for dimensional information (numbers with units)
    let has_dimensions = words.iter().any(|word| {
        word.chars().any(|c| c.is_ascii_digit())
            && (word.contains("mm")
                || word.contains("cm")
                || word.contains("m")
                || word.contains("inch")
                || word.contains("ft")
                || word.parse::<f64>().is_ok())
    });

    if has_dimensions {
        confidence += 0.1; // +10% for specific dimensions
    }

    // Length penalty for overly complex commands
    if words.len() > 20 {
        confidence -= 0.1; // -10% for very long commands
    } else if words.len() > 10 {
        confidence -= 0.05; // -5% for moderately long commands
    }

    // Bonus for complete command structure
    let has_action = words
        .iter()
        .any(|w| high_confidence_keywords.contains(w) || medium_confidence_keywords.contains(w));
    let has_object = words
        .iter()
        .any(|w| ["box", "sphere", "cylinder", "cone", "torus", "object"].contains(w));

    if has_action && has_object {
        confidence += 0.08; // +8% for complete command structure
    }

    // Clamp to valid range [0.0, 1.0]
    confidence.max(0.0).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feedback-as-default: the perception helper a mutating endpoint uses to
    /// self-report watertightness must read a watertight box as (0 open, 0 nm).
    #[test]
    fn boolean_perception_reads_watertight_box() {
        use geometry_engine::primitives::topology_builder::{
            BRepModel, GeometryId, TopologyBuilder,
        };
        use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
        let mut m = BRepModel::new();
        let gid = TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box");
        let sid = match gid {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        let solid = m.solids.get(sid).expect("solid in store");
        let mesh = tessellate_solid(solid, &m, &TessellationParams::default());
        let (open, nm) = mesh_open_nonmanifold(&mesh);
        assert_eq!(
            (open, nm),
            (0, 0),
            "a watertight box must self-report (0 open, 0 nm); got ({open}, {nm})"
        );
    }

    /// `decode_intent_header` must reverse exactly what the MCP client's
    /// `encodeURIComponent` produced — including non-ASCII — and treat
    /// anything undecodable as ABSENT (`None`), never a guessed string.
    #[test]
    fn intent_header_decodes_utf8_and_refuses_malformed() {
        // encodeURIComponent("Ø160 bolt circle — 8 × M8")
        assert_eq!(
            decode_intent_header("%C3%98160%20bolt%20circle%20%E2%80%94%208%20%C3%97%20M8")
                .as_deref(),
            Some("Ø160 bolt circle — 8 × M8")
        );
        // Plain ASCII passes through untouched; '+' is literal, not a space
        // (encodeURIComponent never emits '+').
        assert_eq!(
            decode_intent_header("8+holes%2C%20close%20fit").as_deref(),
            Some("8+holes, close fit")
        );
        // Truncated escape → absent, not a partial guess.
        assert_eq!(decode_intent_header("cut%2"), None);
        // Non-hex escape → absent.
        assert_eq!(decode_intent_header("cut%zz"), None);
        // Escapes decoding to invalid UTF-8 → absent, never lossy-replaced.
        assert_eq!(decode_intent_header("%C3%28"), None);
    }

    /// `agent_intent_layer` must scope the DECODED phrase (and the turn)
    /// into `INTENT_OVERRIDE` on the request task, and leave the task
    /// scope-free when the header is absent — the exact task-local the
    /// `TimelineRecorder` reads at `record()` time.
    #[tokio::test]
    async fn agent_intent_layer_scopes_the_decoded_header_per_request() {
        use axum::routing::get;
        use tower::ServiceExt;

        async fn probe() -> String {
            timeline_engine::recorder_bridge::INTENT_OVERRIDE
                .try_with(|ctx| format!("{}|{}", ctx.text, ctx.turn_id.as_deref().unwrap_or("-")))
                .unwrap_or_else(|_| "NO-SCOPE".to_string())
        }
        let router = axum::Router::new()
            .route("/probe", get(probe))
            .layer(axum::middleware::from_fn(agent_intent_layer));

        let with_intent = router
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .uri("/probe")
                    .header(
                        "X-Roshera-Intent",
                        "%C3%98160%20bolt%20circle%20%E2%80%94%208%20%C3%97%20M8",
                    )
                    .header("X-Roshera-Intent-Turn", "14")
                    .body(axum::body::Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("router responds");
        let body = axum::body::to_bytes(with_intent.into_body(), 1024)
            .await
            .expect("body reads");
        assert_eq!(
            std::str::from_utf8(&body).expect("utf8 body"),
            "Ø160 bolt circle — 8 × M8|14",
            "the decoded phrase + turn must be live in INTENT_OVERRIDE on the request task"
        );

        let without_intent = router
            .oneshot(
                axum::extract::Request::builder()
                    .uri("/probe")
                    .body(axum::body::Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("router responds");
        let body = axum::body::to_bytes(without_intent.into_body(), 1024)
            .await
            .expect("body reads");
        assert_eq!(
            std::str::from_utf8(&body).expect("utf8 body"),
            "NO-SCOPE",
            "no header → no scope: absence must stay absent, never defaulted"
        );
    }

    /// `agent_origin_layer` stamps `Mcp` ONLY on the conjunction of both
    /// headers the MCP client actually sends (`X-Roshera-Agent` +
    /// decodable, non-empty `X-Roshera-Intent`) — not on either alone —
    /// and, unlike `agent_intent_layer`, NEVER passes through unscoped:
    /// every request lands in `ORIGIN_OVERRIDE`, defaulting to `Rest` when
    /// the conjunction is not met.
    #[tokio::test]
    async fn agent_origin_layer_stamps_mcp_only_on_the_conjunction() {
        use axum::routing::get;
        use tower::ServiceExt;

        async fn probe() -> String {
            timeline_engine::recorder_bridge::ORIGIN_OVERRIDE
                .try_with(|origin| format!("{:?}", origin))
                .unwrap_or_else(|_| "NO-SCOPE".to_string())
        }
        let router = axum::Router::new()
            .route("/probe", get(probe))
            .layer(axum::middleware::from_fn(agent_origin_layer));

        async fn probe_with(router: axum::Router, headers: &[(&str, &str)]) -> String {
            let mut builder = axum::extract::Request::builder().uri("/probe");
            for (name, value) in headers {
                builder = builder.header(*name, *value);
            }
            let response = router
                .oneshot(
                    builder
                        .body(axum::body::Body::empty())
                        .expect("request builds"),
                )
                .await
                .expect("router responds");
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .expect("body reads");
            std::str::from_utf8(&body).expect("utf8 body").to_string()
        }

        // Both headers (the MCP client's actual wire signature) → Mcp.
        assert_eq!(
            probe_with(
                router.clone(),
                &[
                    ("X-Roshera-Agent", "Claude"),
                    ("X-Roshera-Intent", "bolt%20circle"),
                ],
            )
            .await,
            "Mcp",
            "both headers together must stamp Mcp"
        );

        // Intent header alone (no agent header) → Rest, NOT Mcp. This is
        // the exact case the task called out: a hand-rolled REST caller
        // could send only this header, and it must not be believed alone.
        assert_eq!(
            probe_with(router.clone(), &[("X-Roshera-Intent", "bolt%20circle")]).await,
            "Rest",
            "the intent header alone must never be inferred as Mcp"
        );

        // Agent header alone (no intent header) → Rest, NOT Mcp. Matches
        // `agent_author_layer`'s own doc: this header is sent by the MCP
        // server AND any direct agent caller, so it alone cannot mean Mcp.
        assert_eq!(
            probe_with(router.clone(), &[("X-Roshera-Agent", "Claude")]).await,
            "Rest",
            "the agent header alone must never be inferred as Mcp"
        );

        // No headers at all → Rest, and — unlike agent_intent_layer — NOT
        // NO-SCOPE: origin is scoped unconditionally.
        assert_eq!(
            probe_with(router.clone(), &[]).await,
            "Rest",
            "with no distinguishing headers the request is still scoped, as Rest"
        );
    }

    /// End-to-end pin (origin-provenance tests #2 and #3): a plain REST
    /// call records `roshera.origin.channel = rest`; a call carrying the
    /// MCP client's actual wire signature (both `X-Roshera-Agent` and a
    /// decodable `X-Roshera-Intent`) records `roshera.origin.channel = mcp`
    /// AND its `roshera.intent` facet — proving `agent_intent_layer` and
    /// `agent_origin_layer` compose correctly when stacked exactly as they
    /// are in the real router, all the way through a REAL
    /// `TimelineRecorder` onto a REAL timeline event (not just the
    /// task-local probe above).
    #[tokio::test]
    async fn rest_and_mcp_requests_record_the_right_facets_through_a_real_recorder() {
        use axum::extract::State;
        use axum::routing::post;
        use geometry_engine::operations::recorder::{
            IntentFacet, OperationRecorder, OriginFacet, RecordedOperation,
        };
        use tower::ServiceExt;

        let timeline: timeline_engine::SharedTimeline =
            std::sync::Arc::new(tokio::sync::RwLock::new(timeline_engine::Timeline::new(
                timeline_engine::TimelineConfig::default(),
            )));
        let recorder = timeline_engine::TimelineRecorder::new(
            std::sync::Arc::clone(&timeline),
            timeline_engine::Author::System,
            timeline_engine::BranchId::main(),
        );

        async fn probe(State(recorder): State<timeline_engine::TimelineRecorder>) -> &'static str {
            recorder
                .record(RecordedOperation::new("probe-op"))
                .expect("record succeeds");
            "ok"
        }

        let router = axum::Router::new()
            .route("/probe", post(probe))
            .layer(axum::middleware::from_fn(agent_intent_layer))
            .layer(axum::middleware::from_fn(agent_origin_layer))
            .with_state(recorder.clone());

        router
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .method("POST")
                    .uri("/probe")
                    .body(axum::body::Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("plain REST call responds");

        router
            .oneshot(
                axum::extract::Request::builder()
                    .method("POST")
                    .uri("/probe")
                    .header("X-Roshera-Agent", "Claude")
                    .header("X-Roshera-Intent", "bolt%20circle%208%20x%20D18")
                    .header("X-Roshera-Intent-Turn", "3")
                    .body(axum::body::Body::empty())
                    .expect("request builds"),
            )
            .await
            .expect("mcp-signature call responds");

        recorder.flush().await.expect("flush drains both records");
        let events = timeline
            .read()
            .await
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("branch events");
        assert_eq!(events.len(), 2, "both probe calls recorded");

        fn facet<'a>(
            event: &'a timeline_engine::TimelineEvent,
            name: &str,
        ) -> Option<&'a serde_json::Value> {
            match &event.operation {
                timeline_engine::Operation::Generic { parameters, .. } => {
                    parameters.get("facets").and_then(|f| f.get(name))
                }
                _ => None,
            }
        }

        let rest_event = &events[0];
        let rest_origin = facet(rest_event, OriginFacet::NAME)
            .expect("the plain REST call must carry an origin facet");
        assert_eq!(rest_origin["channel"], "rest");
        assert!(
            facet(rest_event, IntentFacet::NAME).is_none(),
            "the plain REST call opened no intent — none must be recorded"
        );

        let mcp_event = &events[1];
        let mcp_origin = facet(mcp_event, OriginFacet::NAME)
            .expect("the mcp-signature call must carry an origin facet");
        assert_eq!(mcp_origin["channel"], "mcp");
        let mcp_intent = facet(mcp_event, IntentFacet::NAME)
            .expect("the mcp-signature call opened an intent checkpoint — it must be recorded");
        assert_eq!(mcp_intent["text"], "bolt circle 8 x D18");
        assert_eq!(mcp_intent["source"], "agent_stated");
    }

    #[tokio::test]
    async fn test_enhanced_server() {
        // Test implementation
    }

    #[tokio::test]
    async fn test_health_endpoint() {
        // Test health check functionality
    }

    #[tokio::test]
    async fn test_root_endpoint() {
        // Test root endpoint
    }

    // -----------------------------------------------------------------
    // CF-β.5.2-C — `partial_corner_vertices` wire-shape parser tests.
    // -----------------------------------------------------------------

    #[test]
    fn parse_partial_corner_vertices_missing_field_returns_empty() {
        let payload = serde_json::json!({ "object": "x", "edges": [1] });
        let parsed = parse_partial_corner_vertices(&payload)
            .expect("missing field must default to empty vec");
        assert!(parsed.is_empty());
    }

    #[test]
    fn parse_partial_corner_vertices_null_field_returns_empty() {
        let payload = serde_json::json!({
            "object": "x",
            "edges": [1],
            "partial_corner_vertices": serde_json::Value::Null,
        });
        let parsed =
            parse_partial_corner_vertices(&payload).expect("null field must default to empty vec");
        assert!(parsed.is_empty());
    }

    #[test]
    fn parse_partial_corner_vertices_valid_u32_array_round_trips() {
        let payload = serde_json::json!({
            "partial_corner_vertices": [0_u64, 1, 42, u32::MAX as u64],
        });
        let parsed = parse_partial_corner_vertices(&payload).expect("valid u32 array must parse");
        assert_eq!(parsed, vec![0_u32, 1, 42, u32::MAX]);
    }

    #[test]
    fn parse_partial_corner_vertices_rejects_non_array() {
        let payload = serde_json::json!({ "partial_corner_vertices": 7 });
        let err = parse_partial_corner_vertices(&payload)
            .expect_err("scalar must reject as InvalidParameter");
        assert_eq!(err.code, error_catalog::ErrorCode::InvalidParameter);
    }

    #[test]
    fn parse_partial_corner_vertices_rejects_non_integer_entry() {
        let payload = serde_json::json!({ "partial_corner_vertices": [1, "two", 3] });
        let err = parse_partial_corner_vertices(&payload).expect_err("string entry must reject");
        assert_eq!(err.code, error_catalog::ErrorCode::InvalidParameter);
    }

    #[test]
    fn parse_partial_corner_vertices_rejects_negative_entry() {
        let payload = serde_json::json!({ "partial_corner_vertices": [1, -2, 3] });
        let err = parse_partial_corner_vertices(&payload).expect_err("negative entry must reject");
        assert_eq!(err.code, error_catalog::ErrorCode::InvalidParameter);
    }

    #[test]
    fn parse_partial_corner_vertices_rejects_overflow_entry() {
        let overflow = (u32::MAX as u64) + 1;
        let payload = serde_json::json!({ "partial_corner_vertices": [overflow] });
        let err = parse_partial_corner_vertices(&payload).expect_err("u32 overflow must reject");
        assert_eq!(err.code, error_catalog::ErrorCode::InvalidParameter);
    }

    // AUDIT-H3: length cap on partial_corner_vertices to bound the
    // kernel's per-call corner-gate work.
    #[test]
    fn parse_partial_corner_vertices_rejects_oversize_array() {
        let oversized: Vec<u64> = (0..=(MAX_PARTIAL_CORNER_VERTICES as u64)).collect();
        let payload = serde_json::json!({ "partial_corner_vertices": oversized });
        let err = parse_partial_corner_vertices(&payload)
            .expect_err("array longer than MAX_PARTIAL_CORNER_VERTICES must reject");
        assert_eq!(err.code, error_catalog::ErrorCode::InvalidParameter);
        assert!(
            err.error.contains("exceeds maximum"),
            "error must surface the cap; got: {}",
            err.error
        );
    }

    #[test]
    fn parse_partial_corner_vertices_accepts_at_max_array_length() {
        // Boundary: exactly MAX_PARTIAL_CORNER_VERTICES entries must
        // parse (the gate is `len() > MAX`, not `len() >= MAX`).
        let at_cap: Vec<u64> = (0..(MAX_PARTIAL_CORNER_VERTICES as u64)).collect();
        let payload = serde_json::json!({ "partial_corner_vertices": at_cap });
        let parsed = parse_partial_corner_vertices(&payload)
            .expect("array at exactly MAX_PARTIAL_CORNER_VERTICES must parse");
        assert_eq!(parsed.len(), MAX_PARTIAL_CORNER_VERTICES);
    }

    // Task 7 — eyes_consistent serialization.
    // Uses a real kernel cert (box primitive → certify_solid) because
    // fully_sound_for_test() is #[cfg(test)] inside geometry-engine and
    // is not visible from this crate's tests.

    #[test]
    fn certificate_json_includes_eyes_consistent() {
        use geometry_engine::primitives::topology_builder::{
            BRepModel, GeometryId, TopologyBuilder,
        };
        let mut m = BRepModel::new();
        let gid = TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box build must succeed");
        let sid = match gid {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        let cert = m.certify_solid(sid);
        let v = certificate_json(&cert);
        assert!(
            v["eyes_consistent"].is_string(),
            "certificate_json must include eyes_consistent as a string; got {:?}",
            v["eyes_consistent"]
        );
        // A bare box has no recognized features → NotApplicable.
        assert_eq!(
            v["eyes_consistent"],
            serde_json::json!("not_applicable"),
            "bare box must produce not_applicable; got {:?}",
            v["eyes_consistent"]
        );
    }

    /// The topology certificate reaches the wire: the verdict word, and both
    /// Betti counts, which `verify_part` (roshera-mcp) and the app's
    /// Soundness card read.
    #[test]
    fn certificate_json_includes_the_topology_certificate() {
        use geometry_engine::primitives::topology_builder::{
            BRepModel, GeometryId, TopologyBuilder,
        };
        let mut m = BRepModel::new();
        let gid = TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box build must succeed");
        let sid = match gid {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        let v = certificate_json(&m.certify_solid(sid));
        assert_eq!(v["topology_consistent"], serde_json::json!("consistent"));
        let one = serde_json::json!({"b0": 1, "b1": 0, "b2": 0});
        assert_eq!(v["topology"]["brep"], one, "{v}");
        assert_eq!(v["topology"]["mesh"], one, "{v}");
        assert_eq!(v["topology"]["consistent"], serde_json::json!("consistent"));
    }

    /// Task 67 — on the full-certificate path the top-level `open_edges` /
    /// `nonmanifold_edges` are the CERTIFICATE's measured counts. The seed
    /// used to write `(0, 0)` for any B-Rep-valid solid and the full path never
    /// overwrote them, so an OPEN certificate over a B-Rep-valid solid read
    /// `open_edges: 0` beside `watertight: false`. A real box certificate with
    /// its counts set to that shape is the fixture (no live kernel op produces
    /// B-Rep-valid-but-open on demand).
    #[test]
    fn full_certificate_edge_counts_are_the_certificates_own() {
        use geometry_engine::primitives::topology_builder::{
            BRepModel, GeometryId, TopologyBuilder,
        };
        let mut m = BRepModel::new();
        let gid = TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box build must succeed");
        let sid = match gid {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        let mut cert = m.certify_solid(sid);
        assert!(
            cert.brep_valid,
            "fixture precondition: the box B-Rep is valid"
        );
        cert.watertight = false;
        cert.boundary_edges = 7;
        cert.nonmanifold_edges = 3;

        let (mut seed, valid) = perception_json(&m, sid);
        assert!(
            valid,
            "fixture precondition: the seed measured a valid B-Rep"
        );
        let map = seed.as_object_mut().expect("the seed is a JSON object");
        insert_full_certificate(map, &cert, valid);

        assert_eq!(seed["open_edges"], serde_json::json!(7), "seed = {seed}");
        assert_eq!(
            seed["nonmanifold_edges"],
            serde_json::json!(3),
            "seed = {seed}"
        );
        assert_eq!(
            seed["watertight"],
            serde_json::json!(false),
            "seed = {seed}"
        );
        assert_eq!(seed["sound"], serde_json::json!(false), "seed = {seed}");
    }

    /// Task 67 — the seed alone states no verdict and no edge count: every
    /// such key is added by the caller from what it computed.
    #[test]
    fn perception_seed_states_no_verdict() {
        use geometry_engine::primitives::topology_builder::{
            BRepModel, GeometryId, TopologyBuilder,
        };
        let mut m = BRepModel::new();
        let gid = TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box build must succeed");
        let sid = match gid {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        let (seed, valid) = perception_json(&m, sid);
        assert!(valid);
        for key in [
            "sound",
            "valid",
            "watertight",
            "open_edges",
            "nonmanifold_edges",
            "verdict",
        ] {
            assert!(
                seed.get(key).is_none(),
                "seed must not carry `{key}`; seed = {seed}"
            );
        }
        assert_eq!(seed["brep_valid"], serde_json::json!(true), "seed = {seed}");
    }

    // Task 8 — perception_fingerprint is mesh-independent and field-sensitive.
    // RED-first intent: the OLD implementation hashed a JSON blob and would
    // produce a DIFFERENT key for identical solid state (same solid, same
    // topology) whenever float formatting or tessellation varied — these tests
    // would fail against the old implementation because they verify stability
    // from raw primitives, not from a JSON string.

    #[test]
    fn perception_fingerprint_stable_across_identical_inputs() {
        // Calling with the same arguments twice must produce the same key.
        let a = perception_fingerprint(42, true, 6, 1234.5678);
        let b = perception_fingerprint(42, true, 6, 1234.5678);
        assert_eq!(a, b, "perception_fingerprint must be deterministic");
    }

    #[test]
    fn perception_fingerprint_changes_when_face_count_changes() {
        let base = perception_fingerprint(1, true, 6, 100.0);
        let other = perception_fingerprint(1, true, 7, 100.0);
        assert_ne!(
            base, other,
            "perception_fingerprint must change when face_count changes"
        );
    }

    #[test]
    fn perception_fingerprint_changes_when_solid_id_changes() {
        let a = perception_fingerprint(1, true, 6, 100.0);
        let b = perception_fingerprint(2, true, 6, 100.0);
        assert_ne!(
            a, b,
            "perception_fingerprint must change when solid_id changes"
        );
    }

    #[test]
    fn perception_fingerprint_changes_when_brep_valid_changes() {
        let a = perception_fingerprint(1, true, 6, 100.0);
        let b = perception_fingerprint(1, false, 6, 100.0);
        assert_ne!(
            a, b,
            "perception_fingerprint must change when brep_valid changes"
        );
    }

    #[test]
    fn perception_fingerprint_volume_stable_to_sub_microcube() {
        // Volumes differing by < 1e-6 (below the rounding threshold) map to
        // the same scaled integer and must produce the same key.
        let a = perception_fingerprint(1, true, 6, 1000.000_000_1);
        let b = perception_fingerprint(1, true, 6, 1000.000_000_2);
        assert_eq!(
            a, b,
            "sub-microsub-unit volume noise must not change the fingerprint"
        );
    }

    #[test]
    fn perception_fingerprint_changes_when_volume_changes() {
        let a = perception_fingerprint(1, true, 6, 100.0);
        let b = perception_fingerprint(1, true, 6, 101.0);
        assert_ne!(
            a, b,
            "perception_fingerprint must change when volume changes by 1.0"
        );
    }
}

/// What [`restore_durable_auth`] brought back from the store at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DurableAuthRestore {
    /// API keys restored (`None` when they could not be loaded — logged,
    /// and those keys fail closed: they simply do not authenticate).
    pub(crate) api_keys: Option<usize>,
    /// Token revocations restored.
    pub(crate) revocations: usize,
}

/// Boot-time auth durability: attach the database as the `AuthManager`'s
/// durable store and restore what it holds. The one function production
/// boot (`main`) and the restart tests both call, so the tests exercise
/// the boot path rather than a copy of it.
///
/// The two restores fail differently, on purpose:
///
/// - API keys that cannot be loaded fail CLOSED — a key that is not in
///   memory does not authenticate — so that is logged and boot continues
///   (auth Slice 3's behaviour, unchanged).
/// - A revocation list that cannot be loaded would fail OPEN: serving with
///   it empty silently un-does every logout and re-arms every spent refresh
///   token. That is an `Err`, and `main` refuses to boot on it (Task 72).
pub(crate) async fn restore_durable_auth(
    state: &AppState,
) -> Result<DurableAuthRestore, session_manager::SessionError> {
    let auth_manager = state.session_manager.auth_manager();
    auth_manager.attach_api_key_store(state.database.clone());
    let api_keys = match auth_manager.load_persisted_api_keys().await {
        Ok(restored) => {
            tracing::info!(
                target: "auth",
                restored,
                "auth: restored {restored} persisted API key(s) at boot"
            );
            Some(restored)
        }
        Err(e) => {
            tracing::error!(
                target: "auth",
                error = %e,
                "{}",
                concat!(
                    "auth: failed to restore persisted API keys at boot — ",
                    "previously provisioned keys may not authenticate until reprovisioned"
                )
            );
            None
        }
    };
    let revocations = match auth_manager.load_persisted_revocations().await {
        Ok(restored) => restored,
        Err(e) => {
            tracing::error!(
                target: "auth",
                error = %e,
                "{}",
                concat!(
                    "auth: failed to restore token revocations at boot — refusing to serve, ",
                    "since an empty list would re-admit every logged-out or spent token"
                )
            );
            return Err(e);
        }
    };
    tracing::info!(
        target: "auth",
        revocations,
        "auth: restored {revocations} token revocation(s) at boot"
    );
    Ok(DurableAuthRestore {
        api_keys,
        revocations,
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Load `roshera-backend/.env` into the process environment (gitignored —
    // local dev only, never shipped). Fix #30: `dotenvy` has been a declared
    // dependency since this crate's Cargo.toml was written, but nothing ever
    // called it, so every var documented in `.env` (most importantly
    // `ROSHERA_DEV_BRIDGE`, which mounts `/ws/viewport-bridge` +
    // `/api/viewport/*` — see `viewport_bridge::enabled()`) silently had no
    // effect unless the launching shell happened to export it directly. A
    // dev running the server per the `.env` file's own inline docs ("Set to
    // 1 to mount...") got a 404 on the frontend's bridge socket with no
    // indication why. `.ok()`: a missing `.env` (e.g. a fresh checkout, or a
    // production host with no such file) is not an error — every var falls
    // back to being genuinely absent, matching today's behaviour exactly.
    dotenvy::dotenv().ok();

    // The single-user app's folder and defaults (`ROSHERA_HOME`), before
    // anything reads the variables they fill in.
    let boot = home::settle()?;

    // Initialize tracing with timestamped, leveled output.
    //
    // Provenance requires every log line to carry a wall-clock
    // timestamp so post-hoc audits can reconstruct the order and
    // exact moment of every operation across hosts and time zones.
    // The default `fmt::init()` falls back to a `SystemTime` formatter
    // that prints `SystemTime { intervals: ... }` on Windows — not
    // human-readable and not aligned with the `DateTime<Utc>`
    // timestamps already stored on every recorded timeline event
    // (timeline-engine `RecordedOperation::timestamp`).
    //
    // We pin the format to RFC 3339 UTC (e.g.
    // `2026-05-14T15:30:45.123456Z`) so audit logs match what the
    // timeline persists and what cross-host log aggregators expect.
    // Log level is governed by `RUST_LOG` (env-filter), defaulting
    // to INFO when unset — verbose enough to capture every mutating
    // request without drowning in DEBUG noise.
    use tracing_subscriber::{fmt::time::ChronoUtc, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_timer(ChronoUtc::rfc_3339())
        .with_target(true)
        .with_thread_ids(false)
        .with_env_filter(filter)
        .init();

    // Before anything is spawned: every child this process starts from here
    // on (each agent session's `node roshera-mcp` server) dies with it, even
    // when the server is killed outright. Logs its own outcome and never
    // refuses to boot. See `child_process_lifetime.rs`.
    child_process_lifetime::bind_child_processes_to_server_lifetime();

    // Boot-time construction of the provider-config manager. Moved ahead
    // of the goose lockdown below (it used to sit down near the AI
    // component wiring) because the lockdown now needs to know what the
    // user last persisted BEFORE it pins goose's provider — see the note
    // there. This ordering is still the one that matters most:
    // `AiProviderManager::boot` MUST run before anything reads/scrubs
    // ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN, because it captures the
    // env-var-presence snapshot the resolution chain's shadow reporting
    // depends on (see `ai_provider_config.rs`) — `AiProviderManager::boot`
    // itself never touches goose's `Config::global()` (it only reads a
    // JSON file and two env vars), so moving it earlier does not disturb
    // the goose-lockdown ordering invariant below.
    let ai_provider_manager = Arc::new(ai_provider_config::AiProviderManager::boot());

    // Goose ACP hard lockdown. MUST stay ahead of anything that could
    // touch a goose code path: goose's `Config::global()` is a
    // process-lifetime `OnceCell` that captures `GOOSE_PATH_ROOT` on
    // first use, so this is the only point in the program where the
    // override is guaranteed to land. A failure here is a refusal to
    // boot — an api-server that cannot prove goose's built-in tool
    // surface is disabled must not serve `/acp` (and `build_router`
    // will not mount it: see `goose_acp::acp_router`).
    //
    // The provider pin honors whatever the user last persisted through
    // the connection dialog (`ai_provider_config::boot_provider_pin_for`)
    // instead of unconditionally overwriting it — a Claude Max/Pro
    // subscription connected via `subscription_cli` mode used to get
    // silently clobbered back to the hardcoded `anthropic` default on
    // every restart (no API key there, so every turn failed with
    // "Provider not set"); now a restart re-pins `claude-code` right
    // back. Nothing else about the lockdown's fail-closed ordering
    // changes — this only decides WHICH provider gets pinned.
    let provider_pin =
        ai_provider_config::boot_provider_pin_for(ai_provider_manager.stored().await.as_ref());
    let goose_root = goose_acp::initialize(&provider_pin)?;
    tracing::info!(
        target: "goose_acp",
        root = %goose_root.display(),
        "goose lockdown complete — platform extensions disabled, provider pinned"
    );

    // Initialize geometry model
    let model = Arc::new(RwLock::new(
        geometry_engine::primitives::topology_builder::BRepModel::with_estimated_capacity(
            geometry_engine::primitives::topology_builder::EstimatedComplexity::Medium,
        ),
    ));

    // The one open document. Starts at the pre-documents default so a fresh
    // boot serves exactly what it always served (task doc-1, "Roshera has
    // no New"); `documents::activate` flips this — and only this Arc, no
    // rebuild — when the caller switches documents.
    let active_document = Arc::new(RwLock::new(durability::DURABILITY_SESSION_ID.to_string()));

    // Initialize database connection
    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgresql://postgres:postgres@localhost/roshera".to_string());

    let db_config = session_manager::database::DatabaseConfig {
        db_type: home::database_type(&database_url)?,
        url: database_url,
        max_connections: 10,
        connect_timeout: 5,
        run_migrations: true,
    };

    let database: Arc<dyn DatabasePersistence + Send + Sync> =
        session_manager::database::create_database(&db_config).await?;

    // Initialize session management components
    let broadcast_manager = session_manager::broadcast::BroadcastManager::new();
    let session_manager = Arc::new(SessionManager::new(broadcast_manager));
    // The process's only `AuthManager` is the one `SessionManager`
    // built (see `session_manager::manager::build_auth_manager`): keyed
    // from `ROSHERA_JWT_SECRET` or a per-process random secret, and
    // configured from `ROSHERA_*` via `AuthConfig::from_env` (AUDIT-M5).
    //
    // A second manager used to be constructed here with a hardcoded
    // `"secret_key"` literal and stored in `AppState.auth_manager`.
    // `handlers::auth::{login, register, refresh_token, logout}` — all
    // routed since the initial commit — signed and verified with that
    // literal, while `auth_middleware` and the WebSocket `Authenticate`
    // handler used SessionManager's. The keys never matched, so login
    // issued tokens the middleware rejected. Both the literal and the
    // field are gone; `handlers::auth::*` now reaches this manager
    // through `state.session_manager.auth_manager()`.
    let permission_manager = Arc::new(PermissionManager::new());
    let cache_config = session_manager::cache::CacheConfig {
        session_capacity: 1000,
        object_capacity: 10000,
        permission_capacity: 500,
        command_capacity: 1000,
        max_size_mb: 100,
        session_ttl: std::time::Duration::from_secs(3600), // 1 hour
        object_ttl: std::time::Duration::from_secs(3600),
        permission_ttl: std::time::Duration::from_secs(3600),
        command_ttl: std::time::Duration::from_secs(3600),
        enable_warming: true,
        cleanup_interval: std::time::Duration::from_secs(300), // 5 minutes
    };
    let cache_manager = Arc::new(CacheManager::new(cache_config));
    let hierarchy_manager = Arc::new(HierarchyManager::new());

    // Initialize AI components.
    //
    // Policy: API-only providers (Claude/OpenAI). Local-model runtimes are
    // not permitted.
    //
    // Failure mode: if no provider key is set at server start,
    // `GET /api/ai/status` reports `not_configured` — see
    // `AppState.ai_configured`. We deliberately DO NOT register
    // `MockLLMProvider` as the active LLM in production: silent mock
    // responses would make the AI surface look like it works while
    // returning placeholder text, which is worse than failing loudly
    // with `ai_not_configured`. The mock provider stays available
    // in the codebase for in-process tests that construct their own
    // `ProviderManager` directly.
    // `ai_provider_manager` was already constructed above, ahead of the
    // goose lockdown — see that call site's comment for why the ordering
    // moved.
    let mut provider_manager = ProviderManager::new();
    // Resolution priority mirrors `GET /api/ai/provider`'s chain:
    // a persisted runtime config (saved via a previous PUT) outranks
    // the ANTHROPIC_API_KEY env var, so a key saved through the dialog
    // survives a restart and keeps winning over a stale env var.
    let persisted_api_key = ai_provider_manager
        .stored()
        .await
        .filter(|s| s.mode == "api_key")
        .and_then(|s| s.api_key)
        .filter(|k| !k.is_empty());

    let ai_configured = if let Some(key) = persisted_api_key {
        tracing::info!(
            "Persisted AI provider config found (state/ai-provider.json); \
             registering Claude provider from the saved runtime key"
        );
        let claude_config = ai_integration::providers::claude::ClaudeConfig {
            credential: Some(ai_integration::providers::claude::ClaudeCredential::ApiKey(
                key,
            )),
            ..Default::default()
        };
        provider_manager.register_llm(
            "claude".to_string(),
            Box::new(ai_integration::providers::ClaudeProvider::with_config(
                claude_config,
            )),
        );
        provider_manager.set_active(String::new(), "claude".to_string(), None);
        true
    } else if let Ok(anthropic_key) = std::env::var("ANTHROPIC_API_KEY") {
        tracing::info!("Anthropic API key detected, registering Claude provider");
        let claude_config = ai_integration::providers::claude::ClaudeConfig {
            credential: Some(ai_integration::providers::claude::ClaudeCredential::ApiKey(
                anthropic_key,
            )),
            ..Default::default()
        };
        provider_manager.register_llm(
            "claude".to_string(),
            Box::new(ai_integration::providers::ClaudeProvider::with_config(
                claude_config,
            )),
        );
        provider_manager.set_active(String::new(), "claude".to_string(), None);
        true
    } else {
        tracing::warn!(
            "No LLM API key configured (ANTHROPIC_API_KEY unset, no \
             persisted state/ai-provider.json). AI routes will return \
             503 ai_not_configured until a provider is connected — via \
             PUT /api/ai/provider (no restart needed) or by setting \
             ANTHROPIC_API_KEY and restarting."
        );
        false
    };
    let ai_configured = Arc::new(AtomicBool::new(ai_configured));

    let provider_manager_arc = Arc::new(Mutex::new(provider_manager));

    // Initialize timeline components
    let timeline_config = timeline_engine::TimelineConfig::default();
    let timeline = Arc::new(RwLock::new(Timeline::new(timeline_config)));

    // Wire the kernel's OperationRecorder to the timeline. This is what
    // turns every successful kernel mutation (extrude, boolean, fillet,
    // transform, ...) into a permanent timeline event that the UI's
    // history panel and undo/redo machinery can consume.
    //
    // Without this attach call the kernel's `record_operation` calls all
    // hit `None` and silently no-op, leaving the timeline empty regardless
    // of what the user does. See timeline-engine/src/recorder_bridge.rs
    // for the sync→async bridge implementation.
    // Durability (task #39): when enabled, the recorder's drain worker writes
    // every event through to the persisted event log (`DatabaseEventSink`),
    // off the kernel's synchronous record path. `ROSHERA_DURABILITY=off`
    // disables it and yields the pre-durability in-memory-only recorder.
    let timeline_recorder = if durability::durability_enabled() {
        let sink: Arc<dyn timeline_engine::EventSink> = Arc::new(
            durability::DatabaseEventSink::new(database.clone(), active_document.clone()),
        );
        Arc::new(timeline_engine::TimelineRecorder::new_with_sink(
            Arc::clone(&timeline),
            timeline_engine::Author::System,
            timeline_engine::BranchId::main(),
            sink,
        ))
    } else {
        Arc::new(timeline_engine::TimelineRecorder::new(
            Arc::clone(&timeline),
            timeline_engine::Author::System,
            timeline_engine::BranchId::main(),
        ))
    };
    {
        // Attach the same recorder twice: once to the kernel (as a
        // trait object) so it gets called on every successful op, and
        // keep a concrete Arc in `AppState` so the
        // `POST /api/branches/active` handler can swap its target
        // branch without restarting the worker.
        let recorder: Arc<dyn geometry_engine::operations::recorder::OperationRecorder> =
            timeline_recorder.clone();
        let mut model_guard = model.write().await;
        model_guard.attach_recorder(Some(recorder));
        tracing::info!(
            "TimelineRecorder attached to BRepModel (events flow into Timeline on every kernel op)"
        );
    }

    // Initialize export engine
    let export_engine = Arc::new(export_engine::ExportEngine::with_output_directory(
        home::export_dir().to_string_lossy().to_string(),
    ));
    // Import steps in a document's history replay by re-importing their
    // stored files; this process is the one that holds the store.
    import_blobs::install();

    // Vision pipeline not yet implemented

    // Create application state
    let audit_log = Arc::new(audit_log::AuditLog::new(
        database.clone(),
        &active_document.read().await.clone(),
    ));
    let state = AppState {
        undo_redo_gate: Arc::new(tokio::sync::Mutex::new(())),
        document_switch: Arc::new(tokio::sync::Mutex::new(())),
        audit_log,
        guidance: Arc::new(guidance::GuidanceState::new()),
        model: model.clone(),
        solids: Arc::new(RwLock::new(HashMap::new())),
        uuid_to_local: Arc::new(DashMap::new()),
        local_to_uuid: Arc::new(DashMap::new()),
        consumed_uuids: Arc::new(DashMap::new()),
        solid_uuid_memory: Arc::new(DashMap::new()),
        solid_colors: Arc::new(DashMap::new()),
        solid_profiles: Arc::new(DashMap::new()),
        sim_sessions: Arc::new(DashMap::new()),
        lens: lens_routes::LensStore::default(),
        provider_manager: provider_manager_arc.clone(),
        ai_configured,
        ai_provider_manager,
        acp_provider_epoch: Arc::new(acp_provider_epoch::AcpProviderEpoch::new()),
        // smart_router: not yet implemented,
        session_manager,
        permission_manager,
        auth_posture: auth_middleware::AuthPosture::from_env(),
        intent_posture: IntentPosture::from_env(),
        four_eyes: policy::four_eyes_from_env(),
        part_graph_prev: Arc::new(dashmap::DashMap::new()),
        verification_ledger: Arc::new(verification_scope::VerificationLedger::new()),
        cache_manager,
        timeline,
        timeline_recorder: timeline_recorder.clone(),
        hierarchy_manager,
        database,
        durability_status: Arc::new(RwLock::new(durability::DurabilityStatus::Empty)),
        active_document: active_document.clone(),
        export_engine,
        request_metrics: Arc::new(DashMap::new()),
        command_metrics: Arc::new(Mutex::new(metrics::CommandMetrics::default())),
        performance_metrics: Arc::new(Mutex::new(metrics::PerformanceTracker::default())),
        viewport_bridge: viewport_bridge::ViewportBridge::new(),
        transactions: Arc::new(transactions::TransactionManager::new()),
        sketches: Arc::new(sketch::SketchManager::new()),
        csketches: Arc::new(csketch::CSketchManager::new()),
        // Share the same `TimelineRecorder` that's already attached
        // to the BRepModel — assembly events land on the active
        // branch via the same sync→async bridge, no duplicate
        // recorder needed. See assembly_mgr::AssemblyManager docs.
        assemblies: Arc::new(assembly_mgr::AssemblyManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        // Positioned-instance assemblies (#19). Reference-only, no
        // geometry copy. Shares the same `TimelineRecorder` as the
        // BRepModel so `assembly.*` events land on the active branch and
        // timeline replay rebuilds the documents (assemblies are
        // event-sourced — kinematic-assembly campaign, Slice 1). See
        // assembly_instances.rs.
        instanced_assemblies: Arc::new(
            assembly_instances::InstancedAssemblyManager::with_recorder(timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>),
        ),
        // Drawings share the same timeline recorder so view-add /
        // view-remove events land on the active branch alongside
        // every other kernel mutation. See drawing_mgr.rs.
        frames: Arc::new(timeline_engine::frames::FrameCache::new(FRAME_BUDGET)),
        drawings: Arc::new(drawing_mgr::DrawingManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        // Per-tab Part manager. Shares the same `TimelineRecorder` so
        // kernel mutations in any open part land on the active
        // branch — see the note above on assemblies.
        parts: Arc::new(part_mgr::PartManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        // Shared Blackboard notebook store. In-memory + event-logged; the
        // single default notebook is created lazily on first access.
        blackboard: Arc::new(blackboard::BlackboardManager::new()),

        // Dual-eye reconcile substrate. Reports/in-flight are DashMaps; the
        // limiter bounds concurrent workers to MAX_CONCURRENT_RECONCILES.
        reconcile_cache: Arc::new(DashMap::new()),
        reconcile_inflight: Arc::new(DashMap::new()),
        reconcile_limiter: Arc::new(tokio::sync::Semaphore::new(
            reconcile_task::MAX_CONCURRENT_RECONCILES,
        )),
        // Bounded-executor budgets (Task #41): default ON, generous, env-
        // overridable via ROSHERA_OP_TIMEOUT*_SECS. Resolved once here.
        op_budgets: bounded_exec::OpBudgets::from_env(),
        // RBAC A4: compiled-in defaults (64 pre-auth sockets / 30 s
        // handshake deadline). See `WsAuthLimits` for the rationale.
        ws_auth_limits: protocol::message_handlers::WsAuthLimits::default(),
    };

    // Durability boot replay (task #39). Load the persisted event log and
    // replay it into the fresh model BEFORE the server starts serving, so a
    // reconnecting client sees the document it left. A fresh/empty database
    // boots blank exactly as before; a log the kernel cannot faithfully
    // rebuild is quarantined (clean prefix served, break named on
    // `/api/durability/status`), never served as a wrong model.
    // Reopen the document the server last had open (a restart must not move
    // the app and every agent to a different document).
    if let Some(id) = documents::reopen_last_document(&state).await {
        tracing::info!(document = %id, "documents: reopening the last open document");
    }
    // The boot replay is a document opening like any other: no switch may
    // interleave with it.
    let boot_switch = state.document_switch.lock().await;
    let boot_status = durability::boot_replay(&state).await;
    drop(boot_switch);
    match boot_status {
        durability::DurabilityStatus::Quarantined {
            first_break_sequence,
            first_break_kind,
            events_served,
            events_total,
            ..
        } => {
            tracing::error!(
                first_break_sequence,
                %first_break_kind,
                events_served,
                events_total,
                "durability: booted with a QUARANTINED document — serving the clean prefix only"
            );
        }
        other => {
            tracing::info!(?other, "durability: boot replay complete");
        }
    }

    // Documents (task doc-1, "Roshera has no New"): register the default
    // document if this is a pre-documents database — a self-heal so `GET
    // /api/documents` lists the events just replayed above instead of
    // reporting an empty catalog for a non-empty document.
    documents::ensure_default_document_registered(&state).await;

    // Auth Slice 3 (task #42): restore persisted API keys. Before this,
    // provisioned keys lived only in the in-memory DashMap and died on
    // restart — the last volatile auth state after the durability work.
    // Attach the shared database as the AuthManager's key store (write-
    // through for `provision_api_key`) and rehydrate every persisted key so
    // it authenticates again after a reboot. Gated on the same flag as the
    // event log: `ROSHERA_DURABILITY=off` keeps the instance a fully-volatile
    // scratch server. Restored keys carry their real `active` flag, so a
    // revoked key stays denied across the restart.
    //
    // Task 72: the same store carries token revocations; a revocation list
    // that cannot be restored stops the boot (see `restore_durable_auth`).
    if durability::durability_enabled() {
        restore_durable_auth(&state).await?;
    }

    // Background sweeper for expired transactions. The TX_TTL inside
    // `TransactionManager` (1 hour) only documents intent; without an
    // active driver, an agent that crashed between `begin` and
    // `commit`/`rollback` would leak its tracked solids forever.
    // Tick every five minutes — coarse enough to be invisible on the
    // model write lock, fine enough that an expired tx is reaped
    // within ~5 minutes of its TTL elapsing. The model lock is taken
    // only when there is actual cleanup to do, so idle servers pay
    // nothing.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
            // Skip the immediate first tick; first sweep happens one
            // interval after startup, never at startup itself.
            interval.tick().await;
            loop {
                interval.tick().await;
                sweep_expired_transactions(&state).await;
            }
        });
    }

    let app = build_router(state);
    // The installed app's UI from this same origin, when `ROSHERA_UI_DIST`
    // names a built UI folder (see `ui_shell`). A folder without an
    // index.html refuses the boot.
    let app = match ui_shell::UiDist::from_env()? {
        Some(ui) => {
            tracing::info!("serving the UI from {}", ui.root().display());
            ui_shell::serve_with_ui(app, &ui)
        }
        None => app,
    };

    // Start server. `SERVER_PORT` runs a second instance beside the usual one
    // (a debug build checked against a live release server); unset, 8081 as
    // always. A value that is not a port refuses to boot rather than quietly
    // taking 8081 -- and the port the other server holds (`home::read`).
    let port = boot.port;
    let addr = std::net::SocketAddr::new(boot.host, port);
    tracing::info!("Starting Roshera CAD API server on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;

    // Roshera startup banner — the orange 🅡 mark (filled-circle R) printed once
    // the server is actually listening. ANSI truecolor orange (#FF8C00).
    println!(
        "\n  \x1b[1;38;2;255;140;0m🅡  ROSHERA\x1b[0m   \x1b[38;5;245magent-native geometry kernel\x1b[0m\n     \x1b[38;5;245mlistening on\x1b[0m http://localhost:{port}\n"
    );

    axum::serve(listener, app).await?;

    Ok(())
}

/// Compose the full Axum router. Extracted from `main()` so integration
/// tests can build the same routing surface and drive it through
/// `tower::ServiceExt::oneshot` without standing up a TCP listener.
///
/// State threading: handlers are registered against `Router<AppState>`
/// during the route chain; `.with_state(state)` collapses the generic
/// to `Router<()>` at the end so the returned router can be served
/// directly or composed into a test harness.
///
/// The viewport-bridge sub-surface is mounted only when
/// `ROSHERA_DEV_BRIDGE=1` is in the environment — matching the
/// production gate so tests pick up exactly the routes a real server
/// would expose.
pub(crate) fn build_router(state: AppState) -> Router {
    // Copied out (not moved) before `state` is consumed by `.with_state`
    // far below — `IntentPosture` is `Copy`, so each of the ten gate-3
    // route registrations below can capture its own copy for its
    // `route_layer(from_fn_with_state(intent_posture, require_declared_
    // intent))`. Read once here rather than per-route so every route
    // provably shares the exact same resolved posture.
    let intent_gate = IntentGate {
        posture: state.intent_posture,
        ledger: state.verification_ledger.clone(),
    };
    let verification_ledger = state.verification_ledger.clone();
    let mut app = Router::new()
        // Root and health
        .route("/", get(root))
        .route("/health", get(enhanced_health))
        // Durability (task #39): honest, typed boot outcome — clean / empty /
        // quarantined / disabled. Never serves a partial model as complete.
        .route("/api/durability/status", get(durability_status_endpoint))
        // WebSocket
        .route("/ws", get(protocol::message_handlers::websocket_handler))
        // AI endpoints
        .route("/api/ai/status", get(get_ai_status))
        // AI provider connection dialog. Gated end-to-end (including the
        // GET) on `Permission::ModifySettings` — the response surfaces
        // CLI sign-in state and the resolution/shadow chain, which is
        // configuration surface a Viewer-role caller has no business
        // probing even though none of it is a raw secret.
        .route(
            "/api/ai/provider",
            get(handlers::ai_provider::get_provider)
                .put(handlers::ai_provider::put_provider)
                .delete(handlers::ai_provider::delete_provider)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_settings,
                )),
        )
        .route(
            "/api/ai/provider/test",
            post(handlers::ai_provider::test_provider).route_layer(axum::middleware::from_fn(
                auth_middleware::require_modify_settings,
            )),
        )
        // Live model discovery — `GET {base_url}/models` against the
        // real vendor instead of trusting a hardcoded default (see
        // `ai_provider_config`'s "Live model discovery" section doc for
        // the sarvam-30b drift this closes). Same permission gate as
        // `/test`: it accepts a raw API key in the body.
        .route(
            "/api/ai/provider/models",
            post(handlers::ai_provider::discover_provider_models).route_layer(
                axum::middleware::from_fn(auth_middleware::require_modify_settings),
            ),
        )
        // ACP session config — the working directory `session/new` will
        // use, so `roshera-app`'s `acp-client.ts` can ask the backend
        // instead of independently hardcoding a copy (see
        // `goose_acp::agent_workspace_dir`'s doc for the defect this
        // closes). No extra permission gate beyond the standard
        // `Authorization` credential every non-exempt route already
        // needs — the path itself carries no secret.
        .route("/api/acp/config", get(goose_acp::get_acp_config))
        // Observed agent activity for the caller's ACP sessions — what
        // the agent is doing NOW, reconstructed from this server's own
        // inbound MCP-driven requests (the claude-code ACP stream
        // carries zero tool_call frames; see `agent_activity`'s module
        // doc for the honesty contract and the polled-delivery
        // rationale). Read-only snapshot; classified into the Poll
        // rate bucket (`auth_middleware::POLL_PREFIXES`).
        .route("/api/acp/activity", get(agent_activity::get_acp_activity))
        // Metrics endpoint
        .route("/api/metrics", get(metrics::get_metrics))
        // Geometry endpoints
        // AUDIT-H7: every kernel-mutation route below is wrapped in
        // a `route_layer` that gates the request on a typed scope
        // from `session_manager::Permission`. In soft mode (default,
        // `ROSHERA_REQUIRE_AUTH` unset) the layer is a no-op so dev
        // frontends without Authorization headers continue working;
        // flipping `ROSHERA_REQUIRE_AUTH=1` activates strict
        // enforcement and any caller missing the listed scope gets a
        // catalogued 403 (`permission_denied`). The choice of scope
        // per route is fixed at the router definition site so that
        // adding a new mutation forces an explicit policy decision.
        .route(
            "/api/geometry",
            post(create_geometry)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        // NB: `/api/geometry/{id}` carries an inline
        // `Permission::DeleteGeometry` check inside `delete_geometry`
        // itself, so a `.route_layer(require_delete_geometry)` is not
        // applied here (it would gate the read verb too). The inline
        // check uses the same `enforce_permission` semantics in spirit
        // — soft-mode-permissive, strict-mode-enforcing — via the
        // AuthInfo populated by `auth_middleware`.
        .route(
            "/api/geometry/{id}",
            get(get_geometry).delete(delete_geometry).route_layer(
                axum::middleware::from_fn_with_state(intent_gate.clone(), require_declared_intent),
            ),
        )
        .route(
            "/api/geometry/boolean",
            post(boolean_operation)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route("/api/assembly/verify", post(assembly_verify))
        .route(
            "/api/geometry/extrude",
            post(create_extrude)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/box",
            post(create_box_primitive)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/cylinder",
            post(create_cylinder_primitive)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/cone",
            post(create_cone_primitive)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/revolve",
            post(create_revolve_primitive)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/nurbs_loft",
            post(create_nurbs_loft_primitive)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/height_field",
            post(handlers::height_field::create_height_field)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/scaled_loft",
            post(handlers::outlines::create_scaled_loft)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/path_sweep",
            post(handlers::outlines::create_path_sweep)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/import_step",
            post(import_step_geometry)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                ))
                // #34: real CAD STEP exports run 10-500MB inline `content`;
                // axum's implicit default (2MB, via `DefaultBodyLimit`) is
                // toy-scale for this route specifically. Raised HERE only —
                // every other route keeps the 2MB default.
                .route_layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            // Native .ros import: `path`/`filename` only (binary container,
            // the server reads the bytes), so the 2MB default body limit is
            // ample for its small JSON payload.
            "/api/geometry/import_ros",
            post(import_ros_geometry)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/face/extrude",
            post(extrude_face_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/face/extrude/preview",
            post(preview_face_extrude),
        )
        .route("/api/geometry/preview", post(preview_operation))
        .route(
            "/api/geometry/shell",
            post(shell_solid)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/mirror",
            post(mirror_solid)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/fillet",
            post(fillet_edges_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/chamfer",
            post(chamfer_edges_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/transform",
            post(transform_geometry_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/pattern/linear",
            post(pattern_linear_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/geometry/pattern/circular",
            post(pattern_circular_endpoint)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route("/api/section/preview", post(post_section_preview))
        // 2D sketch sessions — backend-owned source of truth for the
        // click-to-place workflow. Frontend creates a session, streams
        // points / plane / tool changes through the REST surface, and
        // finalises with `/extrude` to lift the polygon into a solid.
        // Every mutation publishes a Sketch* WS frame so collaborators
        // see each other's drawings live. See `sketch.rs`.
        .route(
            "/api/sketch",
            post(sketch::create_sketch).get(sketch::list_sketches),
        )
        .route(
            "/api/sketch/{id}",
            get(sketch::get_sketch).delete(sketch::delete_sketch),
        )
        .route("/api/sketch/{id}/point", post(sketch::add_sketch_point))
        .route(
            "/api/sketch/{id}/point/last",
            delete(sketch::pop_sketch_point),
        )
        .route(
            "/api/sketch/{id}/point/{idx}",
            put(sketch::set_sketch_point),
        )
        .route(
            "/api/sketch/{id}/points",
            delete(sketch::clear_sketch_points),
        )
        .route("/api/sketch/{id}/plane", put(sketch::set_sketch_plane))
        .route("/api/sketch/{id}/tool", put(sketch::set_sketch_tool))
        .route(
            "/api/sketch/{id}/circle-segments",
            put(sketch::set_sketch_circle_segments),
        )
        // Extrude/revolve turn a sketch profile into a NEW SOLID, so they
        // carry the same `Permission::CreateGeometry` gate as
        // `/api/geometry/extrude` and `/api/geometry/revolve` above —
        // `require_create_geometry`'s own doc-comment has named these two
        // routes since AUDIT-H7 while the router declared them bare, so an
        // authenticated credential minted WITHOUT the create scope (an
        // API key provisioned read-only, say) could create geometry
        // anyway. The front door cannot catch that: the caller is
        // authenticated; what they lack is the scope, and only a
        // per-route layer tests scope.
        .route(
            "/api/sketch/{id}/extrude",
            post(sketch::extrude_sketch)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        // `extrude_cut` keeps the intent gate and NOT the create gate: it
        // removes material from an existing solid rather than introducing
        // one, so its policy question is "was this destructive edit
        // declared?", not "may this caller create?".
        .route(
            "/api/sketch/{id}/extrude_cut",
            post(sketch::extrude_cut_sketch).route_layer(axum::middleware::from_fn_with_state(
                intent_gate.clone(),
                require_declared_intent,
            )),
        )
        .route(
            "/api/sketch/{id}/revolve",
            post(sketch::revolve_sketch)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route("/api/sketch/plane-from-face", post(sketch::plane_from_face))
        // Region preview — server-authoritative outer/hole topology
        // classification for the multi-shape extrusion workflow. The
        // GET form reads the regions for a stored session; the POST
        // form is stateless (caller supplies polygons directly) for
        // clients that materialise their own shapes. WS clients also
        // receive `SketchRegionsUpdated` frames on every mutation,
        // so polling these endpoints is not required.
        .route("/api/sketch/{id}/regions", get(sketch::get_sketch_regions))
        .route(
            "/api/sketch/{id}/recognize",
            get(sketch::recognize_sketch_handler),
        )
        .route(
            "/api/sketch/{id}/certify",
            get(sketch::certify_sketch_handler),
        )
        .route(
            "/api/sketch/{id}/render",
            get(sketch::render_sketch_handler),
        )
        .route("/api/sketch/regions/preview", post(sketch::preview_regions))
        // Multi-shape control — a sketch session may carry multiple
        // shapes; outer/hole classification is decided geometrically
        // at extrude time, so there is no per-shape role tag. The
        // legacy `/point` and `/tool` routes target the active
        // (last) shape; the routes below are the explicit form for
        // adding, removing, and addressing shapes by index.
        .route("/api/sketch/{id}/shape", post(sketch::add_sketch_shape))
        .route(
            "/api/sketch/{id}/shape/{idx}",
            delete(sketch::delete_sketch_shape),
        )
        .route(
            "/api/sketch/{id}/shape/{idx}/tool",
            put(sketch::set_sketch_shape_tool),
        )
        .route(
            "/api/sketch/{id}/shape/{idx}/point",
            post(sketch::add_sketch_shape_point),
        )
        // Constrained 2D sketches — the parametric/constraint surface of
        // the kernel `sketch2d::Sketch`. Independent of the click-to-place
        // sketches above: this is where agents build sketches that need
        // dimensional and geometric relationships (coincident, parallel,
        // distance, equal, …) and want a Newton solver to enforce them.
        // See `csketch.rs`.
        .route(
            "/api/csketch",
            post(csketch::create_csketch).get(csketch::list_csketches),
        )
        .route(
            "/api/csketch/{id}",
            get(csketch::get_csketch).delete(csketch::delete_csketch),
        )
        .route("/api/csketch/{id}/point", post(csketch::add_point))
        .route("/api/csketch/{id}/line", post(csketch::add_line))
        .route("/api/csketch/{id}/circle", post(csketch::add_circle))
        .route("/api/csketch/{id}/spline", post(csketch::add_spline))
        .route("/api/csketch/{id}/arc", post(csketch::add_arc))
        .route("/api/csketch/{id}/rectangle", post(csketch::add_rectangle))
        .route("/api/csketch/{id}/ellipse", post(csketch::add_ellipse))
        .route("/api/csketch/{id}/polyline", post(csketch::add_polyline))
        // The constrained-sketch twins of the two routes above, and the
        // pair agents actually build on. Same gate for the same reason:
        // both run the kernel extrude/revolve against the active model
        // and introduce a new solid.
        .route(
            "/api/csketch/{id}/extrude",
            post(csketch::extrude_csketch)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        // Finish keeps the sketch as a step of its own (a sketch that stays
        // a sketch); it builds nothing, so it takes no create gate.
        .route("/api/csketch/{id}/finish", post(csketch::finish_csketch))
        .route("/api/timeline/sketches", get(csketch::list_sketches))
        // Extrude a finished sketch (its step), as SolidCraft's Extrude
        // after Finish Sketch: a new solid, so the same gates as the
        // csketch extrude.
        .route(
            "/api/geometry/sketch-extrude",
            post(csketch::sketch_extrude_from_step)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/csketch/{id}/revolve",
            post(csketch::revolve_csketch)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_create_geometry,
                ))
                .route_layer(axum::middleware::from_fn_with_state(
                    intent_gate.clone(),
                    require_declared_intent,
                )),
        )
        .route(
            "/api/csketch/{id}/constraint",
            post(csketch::add_constraint),
        )
        .route(
            "/api/csketch/{id}/constraint/{cid}",
            delete(csketch::delete_constraint),
        )
        .route(
            "/api/csketch/{id}/constraint/{cid}/value",
            axum::routing::patch(csketch::update_constraint_value),
        )
        .route(
            "/api/csketch/{id}/constraints",
            get(csketch::list_constraints),
        )
        // Slice-6 sketch ops (SKETCH-DCM #45, spec §3.4).
        .route("/api/csketch/{id}/delete", post(csketch::delete_entities))
        .route("/api/csketch/{id}/build", post(csketch::build_op))
        .route("/api/csketch/{id}/trim", post(csketch::trim_op))
        .route("/api/csketch/{id}/trim-at", post(csketch::trim_at_op))
        .route("/api/csketch/{id}/fillet", post(csketch::fillet_op))
        .route("/api/csketch/{id}/chamfer", post(csketch::chamfer_op))
        .route("/api/csketch/{id}/slot", post(csketch::slot_op))
        .route(
            "/api/csketch/{id}/rounded-rectangle",
            post(csketch::rounded_rectangle_op),
        )
        .route("/api/csketch/{id}/extend", post(csketch::extend_op))
        .route("/api/csketch/{id}/offset", post(csketch::offset_op))
        .route("/api/csketch/{id}/mirror", post(csketch::mirror_op))
        .route(
            "/api/csketch/{id}/pattern/linear",
            post(csketch::linear_pattern_op),
        )
        .route(
            "/api/csketch/{id}/pattern/circular",
            post(csketch::circular_pattern_op),
        )
        .route(
            "/api/csketch/{id}/pattern/curve",
            post(csketch::curve_pattern_op),
        )
        .route(
            "/api/csketch/{id}/pattern/phyllotaxis",
            post(csketch::phyllotaxis_pattern_op),
        )
        .route(
            "/api/csketch/{id}/construction",
            axum::routing::patch(csketch::set_construction_op),
        )
        .route("/api/csketch/{id}/solve", post(csketch::solve))
        .route("/api/csketch/{id}/certify", post(csketch::certify))
        .route("/api/csketch/{id}/drag", post(csketch::drag))
        .route("/api/csketch/{id}/dof", get(csketch::dof))
        .route("/api/csketch/{id}/snap", post(csketch::snap))
        .route(
            "/api/csketch/{id}/infer-constraints",
            post(csketch::infer_constraints_handler),
        )
        // Positioned-INSTANCE assemblies (#19) — reference-only part
        // instances composited at render time (no geometry copy). The
        // scaling pillar for 100-part scenes. Singular `/api/assembly`
        // namespace, distinct from the mate-centric plural
        // `/api/assemblies` below. See `assembly_instances.rs`.
        .route(
            "/api/assembly",
            post(assembly_instances::create_assembly).get(assembly_instances::list_assemblies),
        )
        .route(
            "/api/assembly/{id}",
            get(assembly_instances::get_assembly).delete(assembly_instances::delete_assembly),
        )
        .route(
            "/api/assembly/{id}/instance",
            post(assembly_instances::add_instance),
        )
        .route(
            "/api/assembly/{id}/instance/{iid}",
            axum::routing::patch(assembly_instances::transform_instance)
                .delete(assembly_instances::remove_instance),
        )
        .route(
            "/api/assembly/{id}/view",
            get(assembly_instances::view_assembly),
        )
        // Mate connectors + mates + solve on the instanced document
        // (kinematic-assembly campaign, Slice 2). See assembly_mates.rs.
        .route(
            "/api/assembly/{id}/connector",
            post(assembly_mates::create_connector),
        )
        .route(
            "/api/assembly/{id}/connector/{cid}",
            delete(assembly_mates::delete_connector),
        )
        .route("/api/assembly/{id}/mate", post(assembly_mates::create_mate))
        // Connectors + mate as ONE change (the agent's `assembly_mate`).
        .route(
            "/api/assembly/{id}/joint",
            post(assembly_mates::create_joint),
        )
        .route(
            "/api/assembly/{id}/mate/{mid}",
            axum::routing::patch(assembly_mates::patch_mate).delete(assembly_mates::delete_mate),
        )
        .route("/api/assembly/{id}/solve", post(assembly_mates::solve))
        .route("/api/assembly/{id}/certify", post(assembly_mates::certify))
        .route("/api/assembly/{id}/dof", get(assembly_mates::dof))
        // Slice 5 — the motion surface: drive a joint, and read the
        // motion-stamped interference table the drive is judged against.
        .route("/api/assembly/{id}/drag", post(assembly_mates::drag))
        .route(
            "/api/assembly/{id}/interference",
            get(assembly_mates::interference),
        )
        // Kernel assemblies — multi-part scenes, mates, solver,
        // exploded views, interference reports. Distinct from the
        // `/api/hierarchy/...` project-tree surface; see
        // `assembly_mgr.rs`.
        .route(
            "/api/assemblies",
            post(assembly_mgr::create_assembly).get(assembly_mgr::list_assemblies),
        )
        .route(
            "/api/assemblies/{id}",
            get(assembly_mgr::get_assembly).delete(assembly_mgr::delete_assembly),
        )
        .route(
            "/api/assemblies/{id}/components",
            post(assembly_mgr::add_component),
        )
        .route(
            "/api/assemblies/{id}/components/{comp}",
            delete(assembly_mgr::remove_component),
        )
        .route(
            "/api/assemblies/{id}/components/{comp}/transform",
            axum::routing::patch(assembly_mgr::set_component_transform),
        )
        .route(
            "/api/assemblies/{id}/components/{comp}/mesh",
            get(assembly_mgr::get_component_mesh),
        )
        .route(
            "/api/assemblies/{id}/references",
            post(assembly_mgr::register_mate_reference),
        )
        .route("/api/assemblies/{id}/mates", post(assembly_mgr::add_mate))
        .route(
            "/api/assemblies/{id}/mates/{mate}",
            delete(assembly_mgr::remove_mate).patch(assembly_mgr::patch_mate),
        )
        .route("/api/assemblies/{id}/solve", post(assembly_mgr::solve))
        .route("/api/assemblies/{id}/explode", post(assembly_mgr::explode))
        .route(
            "/api/assemblies/{id}/interferences",
            get(assembly_mgr::interferences),
        )
        .route(
            "/api/assemblies/{id}/simulate",
            post(assembly_mgr::simulate_motion),
        )
        // Document-level settings — display unit (not a timeline event).
        .route(
            "/api/document/units",
            get(handlers::document::get_document_units)
                .patch(handlers::document::patch_document_units),
        )
        // Kernel drawings — 2D projected views of solids, SVG export.
        // Distinct from assemblies; see `drawing_mgr.rs`.
        .route(
            "/api/drawings",
            post(drawing_mgr::create_drawing).get(drawing_mgr::list_drawings),
        )
        .route(
            "/api/drawings/{id}",
            get(drawing_mgr::get_drawing).delete(drawing_mgr::delete_drawing),
        )
        .route(
            "/api/drawings/{id}/rename",
            axum::routing::patch(drawing_mgr::rename_drawing),
        )
        .route(
            "/api/drawings/{id}/title-block",
            axum::routing::patch(drawing_mgr::update_title_block),
        )
        .route("/api/drawings/{id}/views", post(drawing_mgr::add_view))
        .route(
            "/api/drawings/{id}/views/chosen",
            post(drawing_dimensions::choose_view),
        )
        .route(
            "/api/drawings/{id}/dimensions",
            get(drawing_annotate::list_dimensions),
        )
        .route(
            "/api/drawings/{id}/dimensions/{dim_id}",
            // POST changes the PART (the value); PATCH annotates the SHEET
            // (tolerance, text, move, suppress).
            post(drawing_edit::edit_dimension).patch(drawing_annotate::annotate_dimension),
        )
        .route("/api/iso286", get(drawing_annotate::iso286_limits))
        .route(
            "/api/drawings/{id}/dimensions/{dim_id}/driver",
            get(drawing_edit::dimension_driver),
        )
        // The agent's dimensioning tools (drawing tools slice 2): add what
        // the kernel measures, reattach, delete, restore, restyle, count --
        // each planned on a copy, decided by the drawing policy and the
        // certificate gate, recorded as one `drawing.layout.update`.
        .route(
            "/api/drawings/{id}/added-dimensions",
            post(drawing_dimensions::add_dimension),
        )
        .route(
            "/api/drawings/{id}/added-dimensions/{dim_id}",
            axum::routing::patch(drawing_dimensions::reattach_dimension)
                .delete(drawing_dimensions::delete_dimension),
        )
        .route(
            "/api/drawings/{id}/dimensions/{dim_id}/restore",
            post(drawing_dimensions::restore_dimension),
        )
        .route(
            "/api/drawings/{id}/suppressed-dimensions",
            get(drawing_dimensions::list_suppressed),
        )
        .route(
            "/api/drawings/{id}/restyle",
            post(drawing_dimensions::restyle_dimensions),
        )
        .route(
            "/api/drawings/{id}/count",
            post(drawing_dimensions::count_dimensions),
        )
        .route(
            "/api/drawings/{id}/edits",
            post(drawing_dimensions::make_edits),
        )
        .route(
            "/api/drawings/{id}/notes",
            post(drawing_dimensions::set_notes),
        )
        .route(
            "/api/drawings/{id}/projection",
            axum::routing::patch(drawing_edit::set_projection),
        )
        .route(
            "/api/drawings/{id}/sheet",
            axum::routing::patch(drawing_mgr::set_sheet),
        )
        .route(
            "/api/drawings/{id}/scheme",
            get(drawing_scheme::read_scheme)
                .patch(drawing_scheme::set_scheme)
                .delete(drawing_scheme::clear_scheme),
        )
        .route(
            "/api/drawings/{id}/views/{view_id}",
            delete(drawing_mgr::remove_view).patch(drawing_mgr::update_view),
        )
        .route("/api/drawings/{id}/svg", get(drawing_mgr::export_svg))
        .route(
            "/api/drawings/{id}/preview.svg",
            get(drawing_mgr::preview_svg),
        )
        .route("/api/drawings/{id}/pdf", get(drawing_mgr::export_pdf))
        .route("/api/drawings/{id}/dxf", get(drawing_mgr::export_dxf))
        // One-call "right-click → drawing": third-angle Front/Top/Right with
        // hidden-line removal + centerlines + auto dimensions, as SVG.
        .route(
            "/api/parts/{id}/drawing.svg",
            get(drawing_mgr::part_drawing_svg),
        )
        .route(
            "/api/parts/uuid/{uuid}/drawing.svg",
            get(drawing_mgr::part_drawing_svg_by_uuid),
        )
        // …and the registry variant: build the same standard sheet but
        // register it so the Drawing workspace can open / edit / export it.
        .route(
            "/api/parts/{id}/drawing",
            post(drawing_mgr::create_part_drawing),
        )
        .route(
            "/api/parts/uuid/{uuid}/drawing",
            post(drawing_mgr::create_part_drawing_by_uuid),
        )
        // Durable rename: writes Solid::name (the single name source every
        // reader derives from) and rebroadcasts under the same UUID.
        .route(
            "/api/parts/uuid/{uuid}/name",
            post(rename_part_by_uuid).route_layer(axum::middleware::from_fn(
                auth_middleware::require_modify_geometry,
            )),
        )
        // Drawing quality oracle (2D perception layer): re-check any
        // registered drawing's layout/annotation quality.
        .route(
            "/api/drawings/{id}/quality",
            get(drawing_mgr::drawing_quality),
        )
        // The space map (agent eyes on a sheet, slice 1): every space of the
        // sheet with its findings and score, graded by the worst space.
        .route(
            "/api/drawings/{id}/spaces",
            get(drawing_mgr::drawing_spaces),
        )
        // The sheet's composition for the agent (drawing tools slice 1): the
        // layout summary, the issues with ids and fixing tools, the score --
        // three readings of one kernel composition (drawing_composition.rs).
        .route(
            "/api/drawings/{id}/layout-summary",
            get(drawing_composition::layout_summary),
        )
        .route(
            "/api/drawings/{id}/issues",
            get(drawing_composition::issues),
        )
        .route("/api/drawings/{id}/score", get(drawing_composition::score))
        // Agent guidance (phase 1): where the work stands against the
        // rulebook, every verdict in full, and a stated decision recorded as
        // evidence of the part's reading (guidance/routes.rs).
        .route("/api/guidance/status", get(guidance::routes::status))
        .route("/api/guidance/review", get(guidance::routes::review))
        .route("/api/guidance/decisions", post(guidance::routes::decide))
        // Agent eyes (slice 2): the sheet, or one space of it, as a PNG; an
        // agent's look is also shown in every open app (AgentShow frame).
        .route(
            "/api/drawings/{id}/render.png",
            get(drawing_mgr::render_png),
        )
        // Agent hands (slice 3): one layout verb per call, certificate-gated,
        // recorded as one `drawing.layout.update` event, answered with the
        // space-map delta, shown in every open app for an agent's call.
        .route(
            "/api/drawings/{id}/layout",
            post(drawing_hands::layout_verb),
        )
        // Semantic readback (campaign #55 Slice 2): the queryable sheet model +
        // live-checked certificate, and the certificate-only cheap poll.
        .route(
            "/api/drawings/{id}/semantic",
            get(drawing_mgr::drawing_semantic),
        )
        .route(
            "/api/drawings/{id}/certificate",
            get(drawing_mgr::drawing_certificate),
        )
        // Typed query surface (campaign #55 Slice 5): scoped, certified answers
        // (toleranced diameter, FCF datum, section cut-through, entity-at) with
        // provenance + live-check + honest render_only/unprovenanced refusals.
        .route(
            "/api/drawings/{id}/query",
            post(drawing_mgr::drawing_query_handler),
        )
        // A person's confirmation of one drawing change (policy::approvals):
        // only a Human principal creates one; an agent presents its id.
        .route("/api/approvals", post(policy::approvals::create_approval))
        // An agent's value change refused for want of a person opens an
        // approval request; the person decides it in the app; every step is
        // an entry in the document's audit log (policy::approvals).
        .route(
            "/api/approvals/requests",
            get(policy::approvals::list_requests),
        )
        // The document's audit log with its chain check (audit_log.rs).
        .route("/api/audit", get(audit_log::get_audit_log))
        .route(
            "/api/approvals/requests/{id}",
            get(policy::approvals::get_request),
        )
        .route(
            "/api/approvals/requests/{id}/decision",
            post(policy::approvals::decide_request),
        )
        // The ontology graph, read from the Omnigraph sidecar (ontology.rs):
        // a typed refusal naming the URL when it is not running.
        .route("/api/ontology/resolve", get(ontology::resolve))
        .route("/api/ontology/issue-fix", get(ontology::issue_fix))
        .route("/api/ontology/explain", get(ontology::explain))
        // Part documents — one per frontend tab. CRUD on the registry;
        // geometry/sketch endpoints continue to route through the
        // legacy `state.model` until P.2 wires per-part extraction.
        .route(
            "/api/parts",
            post(part_mgr::create_part).get(part_mgr::list_parts),
        )
        // The light id lookup: {part_id, object_uuid, name, alive} without
        // building the scene snapshot (speed round, 2026-12-06).
        .route("/api/parts/resolve", get(part_mgr::resolve_part_ref))
        .route(
            "/api/parts/{id}",
            get(part_mgr::get_part)
                .delete(part_mgr::delete_part)
                .patch(part_mgr::rename_part),
        )
        // Blackboard — the agent/human shared notebook of editable,
        // event-logged lines. Backend-persisted so an agent-written line
        // (over MCP / REST) appears in every connected client and a reload
        // rehydrates from here. GET is open (read); the mutations reuse the
        // same modify-geometry scope gate as every other mutating route so
        // the policy decision stays at the router definition site.
        .route("/api/blackboard", get(blackboard::get_blackboard))
        .route(
            "/api/blackboard/entries",
            post(blackboard::add_entry).route_layer(axum::middleware::from_fn(
                auth_middleware::require_modify_geometry,
            )),
        )
        .route(
            "/api/blackboard/entries/{id}",
            axum::routing::patch(blackboard::edit_entry)
                .delete(blackboard::delete_entry)
                .route_layer(axum::middleware::from_fn(
                    auth_middleware::require_modify_geometry,
                )),
        )
        .route(
            "/api/blackboard/clear",
            post(blackboard::clear_blackboard).route_layer(axum::middleware::from_fn(
                auth_middleware::require_modify_geometry,
            )),
        )
        // Capability discovery — agent-readable surface description.
        // Agents call this once per session to learn which primitives /
        // operations exist and the exact parameter contract for each.
        .route(
            "/api/capabilities",
            get(handlers::capabilities::capabilities),
        )
        // Atomic transactions: agents wrap multi-step plans in a tx so a
        // mid-plan failure doesn't pollute the model. The tx_id from
        // /begin is quoted in the X-Roshera-Tx-Id header on subsequent
        // mutations; commit promotes, rollback removes.
        .route("/api/tx/begin", post(tx_begin))
        .route("/api/tx/{id}", get(tx_get))
        .route("/api/tx/{id}/commit", post(tx_commit))
        .route("/api/tx/{id}/rollback", post(tx_rollback))
        // Kernel introspection (proprioception) — read-only model snapshot
        .route("/api/kernel/state", get(kernel_state::kernel_state))
        // Frame readback (exteroception) — server-rendered PNG of the
        // live scene. Multimodal LLMs consume the image directly.
        .route("/api/frame", get(frame::get_frame))
        .route("/api/lens/{part}", get(lens_routes::get_part_lens))
        .route(
            "/api/lens/{part}/face/{face_id}",
            get(lens_routes::get_face_lens),
        )
        // Documents (task doc-1, "Roshera has no New") — the top-level
        // scope above branches. POST creates an empty, unopened document;
        // GET lists every registered document (flagged with which one is
        // live); POST .../open makes one live, resetting the in-memory
        // model/timeline/blackboard and replaying that document's own
        // persisted log. No extra permission layer, matching `/api/branches`
        // below — authenticated is sufficient.
        .route(
            "/api/documents",
            get(documents::list_documents).post(documents::create_document),
        )
        .route("/api/documents/{id}/open", post(documents::open_document))
        // Import a .ros file AS a document: registers a fresh document,
        // persists the file's HIST events/branches under it verbatim
        // (sequence numbers preserved — persistent ids derive from
        // `evt:{sequence_number}`), and activates it through the same
        // `documents::activate` path `/open` uses. Static segment, so it
        // must precede nothing here — axum ranks it above `{id}` routes.
        // Same create-geometry gate as `/api/geometry/import_ros`: both
        // routes materialise geometry from an untrusted file.
        .route(
            "/api/documents/import_ros",
            post(documents::import_ros_document).route_layer(axum::middleware::from_fn(
                auth_middleware::require_create_geometry,
            )),
        )
        // PATCH renames; DELETE is the only destructive route in the API —
        // it refuses the active / last-remaining / default document (see
        // documents.rs) and is transactional across the registry row and
        // every scoped timeline/branch row. Same "authenticated is
        // sufficient" gate as the routes above.
        .route(
            "/api/documents/{id}",
            axum::routing::patch(documents::rename_document).delete(documents::delete_document),
        )
        // Sandbox branches per agent. Each agent claims a branch via
        // POST /api/branches; mutations land on that branch in the
        // event log; a human approves via POST /api/branches/{id}/merge
        // or rejects via DELETE /api/branches/{id}.
        .route(
            "/api/branches",
            get(branches::list_branches).post(branches::create_branch),
        )
        // Switch the kernel's currently-recording branch. Must precede
        // the `{id}` route so axum doesn't treat "active" as a UUID.
        .route(
            "/api/branches/active",
            get(branches::get_active_branch).post(branches::set_active_branch),
        )
        // Curated branch-name suggestions. Same precedence reason —
        // must come before `/api/branches/{id}`.
        .route(
            "/api/branches/name-suggestions",
            get(branches::suggest_names),
        )
        .route(
            "/api/branches/{id}",
            get(branches::get_branch).delete(branches::delete_branch),
        )
        .route("/api/branches/{id}/merge", post(branches::merge_branch))
        // Read-only merge preview: typed relationship + the exact
        // conflict witnesses a three-way merge would report, with
        // nothing merged and no state flipped. Backs the agent's
        // `timeline_conflicts` verb.
        .route(
            "/api/branches/{id}/conflicts",
            get(branches::preview_conflicts),
        )
        // Datum endpoints (Origin, reference planes, reference axes).
        // Slice 1 surfaced read + visibility; slice 4a adds CRUD for
        // user-authored datums (defaults remain unrenameable /
        // unmodifiable / undeletable — `409 Conflict`).
        .route(
            "/api/datums",
            get(handlers::datums::list_datums).post(handlers::datums::create_datum),
        )
        .route(
            "/api/datums/{id}",
            axum::routing::patch(handlers::datums::update_datum)
                .delete(handlers::datums::delete_datum),
        )
        .route(
            "/api/datums/{id}/visibility",
            axum::routing::patch(handlers::datums::set_datum_visibility),
        )
        // Slice 2 — anchor metadata for an existing solid. 404 when the
        // solid doesn't exist or was created before anchoring landed.
        .route(
            "/api/solids/{id}/anchor",
            get(handlers::datums::get_solid_anchor),
        )
        // Real mass properties (volume, COG, inertia tensor) for a single solid
        .route(
            "/api/geometry/{id}/properties",
            get(kernel_state::solid_properties),
        )
        // ─── Datum 6: agent-readable surface ──────────────────────────────
        // Thin REST projection of the kernel's `readable/` query module.
        // Wire shapes are the kernel report types (`PartReport`,
        // `PartSummary`, `DatumSummary`, …) — no DTO translation, so
        // backend / agent drift is impossible.
        //
        // Lock discipline: read-mostly endpoints take `model.read()`;
        // cache-warming endpoints (`/mass`, `/obb`, `/faces/{id}`,
        // `/edges/{id}`) and the mutating reanchor take `model.write()`
        // because the kernel populates per-entity caches on first call
        // (volume integral, face area, edge length).
        .route(
            "/api/agent/parts",
            get(handlers::agent::list_parts).delete(clear_all_geometry),
        )
        .route(
            "/api/agent/parts/{id}",
            get(handlers::agent::query_part).delete(delete_geometry),
        )
        .route(
            "/api/agent/parts/{id}/mass",
            get(handlers::agent::part_mass_properties),
        )
        .route(
            "/api/agent/parts/uuid/{uuid}/mass",
            get(handlers::agent::part_mass_properties_by_uuid),
        )
        .route(
            "/api/agent/verify-claim",
            post(handlers::agent::verify_claim_handler),
        )
        .route(
            "/api/agent/parts/{id}/profile",
            get(handlers::agent::part_revolve_profile),
        )
        .route(
            "/api/agent/parts/{id}/obb",
            get(handlers::agent::part_oriented_bbox),
        )
        .route(
            "/api/agent/parts/{id}/render",
            get(handlers::agent::render_part),
        )
        .route(
            "/api/agent/parts/{id}/dimensioned",
            get(handlers::agent::render_dimensioned),
        )
        .route(
            "/api/agent/parts/{id}/dimensions",
            get(handlers::agent::part_dimensions),
        )
        .route(
            "/api/agent/parts/{id}/features",
            get(handlers::agent::part_features),
        )
        // DFM (design-for-manufacturability) — spec S6/S7: runs a rule pack
        // (`fdm` | `injection_molding`) against a solid and returns the
        // kernel's own `DfmReport` verbatim (dfm/ subsystem module docs).
        .route(
            "/api/agent/parts/{id}/dfm",
            post(handlers::agent::part_dfm_check),
        )
        // Simulation — a linear static study (sim-engine): set-up checks,
        // mesh and solve through the engines, a verdict with its evidence.
        .route(
            "/api/agent/parts/{id}/sim/static",
            post(handlers::agent::part_sim_static),
        )
        .route(
            "/api/agent/parts/{id}/sim/static/mesh",
            post(handlers::agent::part_sim_mesh),
        )
        .route(
            "/api/agent/parts/{id}/sim/static/setup",
            post(handlers::agent::part_sim_setup),
        )
        .route("/api/agent/sim/session", get(handlers::agent::sim_session))
        .route(
            "/api/agent/sim/materials",
            get(handlers::agent::sim_materials),
        )
        .route(
            "/api/agent/parts/{id}/perception",
            get(handlers::agent::part_perception),
        )
        .route(
            "/api/agent/parts/{id}/coverage",
            get(handlers::agent::part_coverage),
        )
        .route(
            "/api/agent/parts/{id}/section",
            get(handlers::agent::part_section),
        )
        .route(
            "/api/agent/parts/{id}/best-view",
            get(handlers::agent::part_best_view),
        )
        .route(
            "/api/agent/parts/{id}/orbit",
            get(handlers::agent::part_orbit),
        )
        .route("/api/agent/scene/orbit", get(handlers::agent::scene_orbit))
        // Kernel-served tool registry (MCP scale architecture Slice 1 / Layer 0):
        // single source of truth for the agent-facing operation inventory.
        .route(
            "/api/agent/tool-registry",
            get(crate::agent_registry::tool_registry),
        )
        // Backend-owned agent tool definitions (single-registry stage 1):
        // the assembly bench, served verbatim; roshera-mcp registers them.
        .route("/api/agent/tools", get(crate::agent_tools::list_tools))
        .route(
            "/api/agent/parts/{id}/truth",
            get(handlers::agent::part_truth),
        )
        .route(
            "/api/agent/parts/{id}/occupancy",
            get(handlers::agent::part_occupancy),
        )
        .route(
            "/api/agent/parts/{id}/color",
            post(handlers::agent::set_part_color).get(handlers::agent::get_part_color),
        )
        .route(
            "/api/agent/parts/{id}/select-face",
            post(handlers::agent::select_face),
        )
        .route(
            "/api/agent/parts/{id}/select-edge",
            post(handlers::agent::select_edge),
        )
        .route(
            "/api/agent/parts/{id}/labels",
            post(handlers::agent::create_label).get(handlers::agent::list_labels),
        )
        .route(
            "/api/agent/parts/{id}/labels/{name}/resolve",
            get(handlers::agent::resolve_label),
        )
        .route(
            "/api/agent/parts/{id}/labels/{name}",
            delete(handlers::agent::delete_label).patch(handlers::agent::rename_label),
        )
        .route(
            "/api/agent/parts/{id}/propose-labels",
            get(handlers::agent::propose_labels),
        )
        .route(
            "/api/agent/parts/{id}/faces/{face_id}/tolerance",
            post(handlers::agent::attach_face_tolerance),
        )
        .route(
            "/api/agent/parts/{id}/faces/{face_id}/verify",
            get(handlers::agent::verify_face_tolerances),
        )
        .route(
            "/api/agent/parts/{id}/edges/{edge_id}/tolerance",
            post(handlers::agent::attach_edge_tolerance),
        )
        .route(
            "/api/agent/parts/{id}/edges/{edge_id}/verify",
            get(handlers::agent::verify_edge_tolerances),
        )
        // ── GD&T (Spec C) — datum reference frames + feature control frames ──
        .route(
            "/api/agent/parts/{id}/datums",
            post(handlers::gdt::designate_datum_handler).get(handlers::gdt::list_datums_handler),
        )
        // Edits are recorded design events (`gdt_*`): undoable, durable,
        // re-derived by every sheet rebuild (founder decision 2026-11-13).
        .route(
            "/api/agent/parts/{id}/datums/{label}",
            patch(handlers::gdt::update_datum_handler).delete(handlers::gdt::delete_datum_handler),
        )
        .route(
            "/api/agent/parts/{id}/fcf",
            post(handlers::gdt::author_fcf_handler),
        )
        .route(
            "/api/agent/parts/{id}/fcf/{annotation_id}",
            patch(handlers::gdt::update_fcf_handler).delete(handlers::gdt::delete_fcf_handler),
        )
        // Dimensional (size) tolerance authoring (campaign #55 Slice 4): binds a
        // ±/limits/fit tolerance to a feature so the sheet readback answers "the
        // toleranced diameter" with limits + provenance.
        .route(
            "/api/agent/parts/{id}/size-tolerance",
            post(handlers::gdt::author_size_tolerance_handler),
        )
        .route(
            "/api/agent/parts/{id}/size-tolerance/{annotation_id}",
            delete(handlers::gdt::delete_size_tolerance_handler),
        )
        // Which holes are tapped: asked, proposed, confirmed.
        .route(
            "/api/agent/parts/{id}/threads",
            get(handlers::threads::list_threads_handler)
                .post(handlers::threads::state_thread_handler),
        )
        .route(
            "/api/agent/parts/{id}/threads/{annotation_id}",
            delete(handlers::threads::delete_thread_handler),
        )
        .route(
            "/api/agent/parts/{id}/gdt",
            get(handlers::gdt::get_gdt_handler),
        )
        // A person confirms GD&T an agent proposed (rules audit B10).
        .route(
            "/api/agent/parts/{id}/gdt/confirm",
            post(handlers::gdt::confirm_gdt_handler),
        )
        .route(
            "/api/agent/pointer",
            get(handlers::agent::get_pointer).post(handlers::agent::set_pointer),
        )
        .route("/api/scene/snapshot", get(scene_snapshot))
        .route(
            "/api/agent/parts/{id}/reanchor",
            post(handlers::agent::reanchor_part),
        )
        .route(
            "/api/agent/parts/distance/{a}/{b}",
            get(handlers::agent::part_distance),
        )
        .route(
            "/api/agent/parts/distance/uuid/{a}/{b}",
            get(handlers::agent::part_distance_by_uuid),
        )
        // Spatial primitives — point / ray / region (SDF-verified kernel core).
        .route(
            "/api/agent/parts/{id}/point-query",
            post(handlers::agent::point_query),
        )
        .route(
            "/api/agent/parts/{id}/ray-query",
            post(handlers::agent::ray_query),
        )
        .route(
            "/api/agent/region-query",
            post(handlers::agent::region_query),
        )
        .route("/api/agent/measure", post(handlers::agent::measure))
        .route("/api/agent/datums", get(handlers::agent::list_datums))
        .route(
            "/api/agent/datums/{id}/parts",
            get(handlers::agent::parts_near_datum),
        )
        .route("/api/agent/faces/{id}", get(handlers::agent::query_face))
        .route("/api/agent/edges/{id}", get(handlers::agent::query_edge))
        .route("/api/agent/hover/{id}", get(handlers::agent::query_hover))
        // The agent shows the user something in the app (agent_show.rs).
        .route("/api/agent/show", post(agent_show::show))
        // The person's live context -- hover, selection, tool, camera --
        // reported by the app and read by agents (user_context.rs).
        .route(
            "/api/agent/user-context",
            get(user_context::read).post(user_context::publish),
        )
        // Session endpoints
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route(
            "/api/sessions/{id}",
            get(get_session).delete(delete_session),
        )
        .route("/api/sessions/{id}/join", post(join_session))
        .route("/api/sessions/{id}/leave", post(leave_session))
        // Export endpoints
        .route(
            "/api/export",
            post(export_mesh).route_layer(axum::middleware::from_fn(
                auth_middleware::require_export_geometry,
            )),
        )
        .route("/api/download/{filename}", get(download_file))
        // Auth endpoints
        .route("/api/auth/login", post(login))
        .route("/api/auth/register", post(register))
        .route("/api/auth/setup", get(handlers::auth::account_setup))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/refresh", post(refresh_token))
        // Password rotation. Deliberately NOT in the auth-middleware
        // open-path list: unlike login/register/refresh, which exist to
        // ISSUE a credential to someone who has none, this one CHANGES a
        // credential and so must only ever run for an already-identified
        // caller. Left open it would be an unauthenticated account
        // takeover for any known username.
        .route("/api/auth/password", post(change_password))
        // API-key lifecycle (Slice 5). Deliberately NOT in the
        // auth-middleware open-path list: every route here requires a
        // validated credential, and provisioning is self-service only.
        .route(
            "/api/auth/keys",
            post(provision_api_key_handler).get(list_api_keys_handler),
        )
        .route("/api/auth/keys/{id}", delete(revoke_api_key_handler))
        // Admin endpoints
        .route(
            "/api/admin/users/{id}/permissions",
            put(update_user_permissions),
        )
        .route("/api/admin/roles", get(list_roles))
        // Monitoring endpoints
        .route("/api/logs/stream", get(stream_logs))
        // ==================================================================
        // Timeline endpoints — event-sourced design history.
        // Handlers are implemented in handlers/timeline.rs and were
        // previously orphaned (defined but no routes). Mounting them here
        // closes Gap #2 from the timeline integration audit: the frontend
        // Timeline panel + undo/redo/branch buttons can now reach the
        // backend instead of receiving 404s.
        // ==================================================================
        .route("/api/timeline/init", post(initialize_timeline))
        .route("/api/timeline/record", post(record_operation))
        .route("/api/timeline/history/{branch_id}", get(get_history))
        // Lineage DAG of the same branch — the ONE answer to "what
        // belongs together", projected by `timeline_engine::LineageGraph`
        // from the refs each operation actually recorded. The timeline
        // map renders this; it no longer groups by op-kind adjacency,
        // which was a guess wearing the costume of a fact (an event with
        // no recorded refs now renders as visibly unlinked instead).
        .route(
            "/api/timeline/lineage/{branch_id}",
            get(crate::handlers::timeline::get_lineage_graph),
        )
        // Operation-graph view of the same branch — kernel-derived
        // hierarchy (parent = earliest event that produced any of this
        // event's inputs). Consumed by the frontend FeatureTree panel
        // as a pure renderer; no derivation lives client-side.
        .route(
            "/api/feature-tree/{branch_id}",
            get(crate::handlers::timeline::get_feature_tree),
        )
        // Read-only feature-DAG projection (#64 Parametric-DAG, Slice 1):
        // the full producer→consumer dependency graph plus an optional
        // `?rebuild_from={event_id}` topologically-ordered dirty-set query.
        // No geometry is rebuilt — pure projection over the immutable log.
        .route(
            "/api/timeline/dependency-graph/{branch_id}",
            get(crate::handlers::timeline::get_dependency_graph),
        )
        .route(
            "/api/timeline/material-change/{branch_id}",
            get(crate::handlers::timeline::get_material_change),
        )
        // Task #10 — RECIPES FROM LINEAGE. Projects a proven build's event
        // log into a retrievable, re-parameterizable PLAN: ordered op kinds,
        // their RECORDED parameters, the intent recorded on each event, the
        // checkpoint declarations covering them, and a roll-up of the
        // certificates AS RECORDED. Addressable by live branch ref OR by any
        // registered document id (read from durable storage — the document is
        // never opened, the live model never touched). A mid-tier model
        // retrieving a certified plan beats a frontier model planning a known
        // part class from scratch; this route is that retrieval.
        .route(
            "/api/timeline/recipe/{branch_or_document}",
            get(crate::handlers::timeline::get_recipe),
        )
        // #29: enumerate the addressable timeline sessions — a `live` session
        // per branch that has events (the branch's stable read-model handle,
        // backing a part built through the live geometry tools) plus every
        // registered UI/undo cursor. Makes the live-created part discoverable
        // and mouldable (previously `sessions` was empty while parts existed).
        .route(
            "/api/timeline/sessions",
            get(crate::handlers::timeline::list_timeline_sessions),
        )
        // #64 Parametric-DAG Slices 2-3: edit a recorded parameter ("mould").
        // Appends a `param.mould` override event and full-replays the branch
        // with the override folded in (Decision A1 + C1); the original event is
        // never mutated. Broken-downstream edits are refused with a typed
        // verdict (409). Also targets by stable parameter NAME (Slice 3).
        .route(
            "/api/timeline/mould",
            // A parameter edit re-derives geometry: building, under the same
            // intent rule and gate-6 bookkeeping as every other change (the
            // MCP gate has always counted `timeline_mould` as one).
            // `mould_route` asks the drawing policy first: an agent's value
            // change waits on a person's approval (policy::approvals).
            post(crate::handlers::timeline::mould_route).route_layer(
                axum::middleware::from_fn_with_state(intent_gate.clone(), require_declared_intent),
            ),
        )
        // Edit a feature's sketch: reopen it from the history, then apply
        // the edited sketch as an appended param.resketch step.
        .route(
            "/api/timeline/sketch/reopen",
            post(crate::handlers::timeline::reopen_sketch),
        )
        .route(
            "/api/timeline/resketch",
            post(crate::handlers::timeline::resketch_route).route_layer(
                axum::middleware::from_fn_with_state(intent_gate.clone(), require_declared_intent),
            ),
        )
        // Delete a feature: an appended param.suppress step, trialled like a
        // mould and refused when it would break what is built on it.
        .route(
            "/api/timeline/suppress",
            post(crate::handlers::timeline::suppress_route).route_layer(
                axum::middleware::from_fn_with_state(intent_gate.clone(), require_declared_intent),
            ),
        )
        // #64 Slice 3: bind a stable NAME to a recorded (event, parameter) so a
        // mould can target it by name. Appended `param.name` event, latest-wins.
        // Every size an edit can change, with its value now (the feature edit
        // panel; Varun 2026-11-13).
        .route(
            "/api/timeline/parameters/{branch_id}",
            get(crate::handlers::timeline::get_editable_parameters),
        )
        .route(
            "/api/timeline/parameter-name",
            post(crate::handlers::timeline::bind_parameter_name),
        )
        // #64 Slice 5: the honest per-feature rebuild certificate for the
        // branch's current (moulds folded) state — Rebuilt/Unaffected/Failed/
        // Dangling/Blocked verdicts + a re-measured is_sound.
        .route(
            "/api/timeline/rebuild-certificate/{branch_id}",
            get(crate::handlers::timeline::get_rebuild_certificate),
        )
        // The Map's "Rebuild & certify": the recipe replayed into a fresh
        // model and measured part by part against the live model.
        .route(
            "/api/timeline/rebuild-check/{branch_id}",
            post(crate::handlers::timeline::post_rebuild_check),
        )
        // The part graph: the target a part must meet, a person's approval and
        // waivers, a node's completion, and the graph measured against it.
        .route("/api/part-graph", get(crate::part_graph::get_graph))
        .route(
            "/api/part-graph/target/declare",
            post(crate::part_graph::declare),
        )
        .route(
            "/api/part-graph/target/amend",
            post(crate::part_graph::amend),
        )
        .route(
            "/api/part-graph/target/approve",
            post(crate::part_graph::approve),
        )
        .route(
            "/api/part-graph/target/waive",
            post(crate::part_graph::waive),
        )
        .route(
            "/api/part-graph/node/complete",
            post(crate::part_graph::complete),
        )
        // The timeline's rows: the applied history grouped into engineering
        // features (chapters), each with its verdict, author and intent.
        .route(
            "/api/timeline/feature-graph/{branch_id}",
            get(handlers::timeline::get_feature_graph),
        )
        .route(
            "/api/timeline/chapters/{branch_id}",
            get(crate::handlers::timeline::get_chapters),
        )
        // The film strip's frames: a picture of the part right after a step.
        .route(
            "/api/timeline/frame/{branch_id}/{sequence}/picture",
            get(crate::handlers::timeline::get_frame_picture),
        )
        // Evidence-pack export (document scope): one call bundling a
        // branch's recorded operations + their certificates AS RECORDED,
        // final-state mass properties with provenance, and the agent's
        // notebook into a single machine-readable JSON pack. Authenticated
        // by the global auth layer (non-exempt path). Honest by
        // construction: an absent per-op certificate is `null` with a
        // reason (never fabricated), a re-measured verdict lives only under
        // the labeled `recomputed` field, and quarantined history surfaces
        // in `manifest.durability`.
        .route(
            "/api/evidence-pack",
            get(crate::handlers::timeline::get_evidence_pack),
        )
        // Disambiguate against the session-scoped undo/redo also re-
        // exported via `handlers::*` (handlers/session.rs). The
        // timeline-scoped variant takes `Json<Value>` carrying a
        // `session_id`; the session-scoped one takes `Path<String>`.
        .route(
            "/api/timeline/undo",
            post(crate::handlers::timeline::undo_operation),
        )
        .route(
            "/api/timeline/redo",
            post(crate::handlers::timeline::redo_operation),
        )
        .route("/api/timeline/replay", post(replay_events))
        .route(
            "/api/timeline/truncate",
            post(crate::handlers::timeline::truncate_history),
        )
        .route(
            "/api/timeline/clear",
            post(crate::handlers::timeline::clear_history),
        )
        .route("/api/timeline/checkpoint", post(create_checkpoint))
        .route(
            "/api/timeline/checkpoints",
            get(handlers::timeline::list_checkpoints),
        )
        .route(
            "/api/timeline/scrub/{branch_id}/{sequence}",
            get(handlers::timeline::scrub_timeline),
        )
        .route("/api/timeline/branch/create", post(create_branch))
        .route(
            "/api/timeline/branch/switch/{branch_id}",
            post(switch_branch),
        )
        // ==================================================================
        // Note: branch merging is exposed exclusively under
        // /api/branches/{id}/merge (handled by `branches::merge_branch`).
        // The earlier duplicate /api/timeline/merge route was removed
        // because two surfaces calling the same kernel function only
        // multiplied the test matrix and let agents discover an
        // undocumented spelling.
        // ==================================================================
        // Hierarchy endpoints — assembly/part tree the frontend ModelTree
        // panel reads. Handlers are in handlers/hierarchy.rs. Closing
        // Gap #3 from the audit so ModelTree.tsx stops falling back to
        // its local scene store on 404.
        // ==================================================================
        .route("/api/hierarchy/{session_id}", get(get_hierarchy))
        .route(
            "/api/hierarchy/{session_id}/command",
            post(execute_hierarchy_command),
        )
        .route("/api/hierarchy/{session_id}/parts", post(create_part))
        .route(
            "/api/hierarchy/{session_id}/assemblies/{assembly_id}/parts",
            post(add_part_to_assembly),
        )
        .route(
            "/api/hierarchy/{session_id}/workflow",
            post(set_workflow_stage),
        );

    // Optional viewport debug bridge — gated by ROSHERA_DEV_BRIDGE=1.
    // Mounted only when explicitly enabled so production builds never expose
    // an unauthenticated control surface.
    if viewport_bridge::enabled() {
        tracing::info!(
            "viewport bridge: ENABLED (ROSHERA_DEV_BRIDGE=1) — mounting /ws/viewport-bridge + /api/viewport/*"
        );
        app = app
            .route("/ws/viewport-bridge", get(viewport_bridge::ws_handler))
            .route("/api/viewport/snapshot", post(viewport_bridge::snapshot))
            .route("/api/viewport/camera", post(viewport_bridge::set_camera))
            .route("/api/viewport/load_stl", post(viewport_bridge::load_stl))
            .route("/api/viewport/shading", post(viewport_bridge::set_shading))
            .route("/api/viewport/clear", post(viewport_bridge::clear_scene))
            .route("/api/viewport/status", get(viewport_bridge::status));
    }

    // Idempotency layer — every mutating route honours the
    // `Idempotency-Key` header so agents can retry without
    // double-creating geometry. See `idempotency.rs` for the contract;
    // unkeyed requests pass through unchanged. The store is kept
    // outside `AppState` because its lifecycle is the router's, not
    // the kernel's, and its `from_fn_with_state` plumbing is cleanest
    // when its state is its own.
    let idempotency_store = Arc::new(idempotency::IdempotencyStore::new());

    // Wire the canonical `auth_middleware` as a global layer. The
    // middleware exempts `/`, `/health`, and the `/ws` upgrade
    // internally (the WebSocket enforces auth in-band, per connection,
    // in `protocol::message_handlers`). Enforcement is on by default:
    // the posture is resolved from the environment at startup and
    // carried on `AppState`, so `build_router` bakes it into the layer
    // rather than reading the environment on every request. See
    // `auth_middleware::AuthPosture`.
    let auth_layer_state = auth_middleware::AuthLayerState {
        auth_manager: state.session_manager.auth_manager_arc(),
        posture: state.auth_posture,
    };

    // The rate limiter (`auth_middleware::rate_limit_middleware`) is
    // keyed on the authenticated identity when present and the peer IP
    // (`x-forwarded-for`) otherwise — so it also throttles the public
    // credential-issuing routes (login/register) by source, which is the
    // brute-force protection that matters most for them. It runs one
    // independent budget per `RateLimitClass` (poll / agent / mutation /
    // provider-config / provider-test — see that enum's doc for the
    // numbers and the resulting worst-case total) so the viewport's
    // continuous poll traffic can no longer exhaust the budget a
    // low-frequency action like opening the AI-provider dialog needs. It
    // shares `AuthLayerState` with `auth_middleware` because it needs the
    // same resolved posture: under `AuthPosture::InsecureDevBypass` every
    // request collapses to one sentinel identity, so a per-client limit
    // becomes a single shared bucket that a polling dev frontend alone
    // exhausts — the limiter bypasses in that posture (see
    // `rate_limit_middleware`). In `AuthPosture::Required` it stays on.
    let rate_limit_layer_state = auth_layer_state.clone();

    // Cloned out before `state` moves into `.with_state` below —
    // `goose_acp::acp_router`'s own inner middleware needs it to read
    // the user's persisted model selection (`PUT /api/ai/provider`'s
    // `model` field) at `session/new`/`session/load` time, same reason
    // `auth_layer_state.auth_manager` is captured the same way just
    // above.
    let ai_provider_manager_for_acp = state.ai_provider_manager.clone();

    // Same capture pattern, same reason: `goose_acp::acp_router` layers
    // the provider-epoch middleware around `/acp`, and `PUT
    // /api/ai/provider` bumps the SAME instance out of `AppState` — one
    // shared epoch, or the invalidation would be theater.
    let acp_provider_epoch_for_acp = state.acp_provider_epoch.clone();

    // Add state and the middleware stack. axum applies layers from
    // innermost outward, so on the request path CORS runs first
    // (including preflight OPTIONS), then `auth_middleware` enforces
    // credentials (or, under the dev bypass, injects a permissive
    // identity), then the rate limiter throttles admitted requests
    // keyed on that identity, then idempotency intercepts mutating
    // verbs, then the inner router dispatches to the handler.
    // The part graph's tag layer reads the history and the audit log.
    let part_graph_state = state.clone();
    let app = app.with_state(state);

    // Goose ACP surface (slice 1). Merged — not nested — because goose's
    // `create_acp_router` binds the `/acp` path internally (nesting under
    // "/acp" would yield /acp/acp). Merged HERE, between `.with_state`
    // and the middleware stack, for two reasons that are both
    // load-bearing:
    //   1. Type: before `.with_state(state)` the chain is
    //      `Router<AppState>`; goose returns a state-erased `Router`,
    //      and the two only unify after the state is applied.
    //   2. Security: layers applied below cover only routes already
    //      present, so merging here places `/acp` behind the same
    //      auth/rate-limit stack as every geometry route (`/acp` is not
    //      in `auth_middleware::path_is_exempt`, so even the WebSocket
    //      upgrade requires a credential).
    // `acp_router()` is `None` unless `goose_acp::initialize()` ran and
    // passed — the surface structurally cannot be mounted un-locked-down
    // (test-built routers never call `initialize`, so they carry no
    // `/acp`).
    //
    // `acp_method_gate` wraps the goose router BEFORE the merge, so it
    // covers `/acp` and nothing else: a default-deny method allowlist
    // over the JSON-RPC body, plus body-level `_meta` inspection on
    // `session/new`/`session/load` (see `acp_gate`'s module doc) and the
    // `_goose/*` config RPCs that could otherwise re-enable the
    // extensions `initialize()` disabled. Layering here rather than
    // below `.with_state` keeps the gate inside Roshera's auth stack: a
    // caller must authenticate first, then clear the allowlist.
    //
    // `acp_router` needs the process `AuthManager` to mint the per-
    // session agent key its own inner middleware injects alongside
    // Roshera's MCP server (slice 2) — `auth_layer_state.auth_manager`
    // is the same `Arc<AuthManager>` the auth middleware layer below is
    // about to be built from, cloned here (still owned, not yet moved:
    // that happens at the final `.layer(from_fn_with_state(auth_layer_state, ...))`
    // below) rather than threading a second `Arc<SessionManager>` through
    // for a call site that only ever needs the auth manager.
    let app = match goose_acp::acp_router(
        auth_layer_state.auth_manager.clone(),
        ai_provider_manager_for_acp,
        acp_provider_epoch_for_acp,
    ) {
        Some(acp) => app.merge(acp.layer(axum::middleware::from_fn(acp_gate::acp_method_gate))),
        None => app,
    };

    // Innermost: the part graph's node tag (X-Roshera-Node), decided by Cedar
    // over the target the history projects; it needs the credential and the
    // provenance scopes the layers below set up.
    app.layer(axum::middleware::from_fn_with_state(
        part_graph_state,
        part_graph::node_tag_layer,
    ))
    .layer(axum::middleware::from_fn(agent_author_layer))
    // Intent provenance: the same attribution problem as
    // `agent_author_layer`, for the *why* instead of the *who* — see
    // that middleware's doc. Scoped per request task, never shared.
    .layer(axum::middleware::from_fn(agent_intent_layer))
    // Gate 6, server-side: an agent session that built geometry must
    // verify it (or skip explicitly) before its next checkpoint closes
    // the intent. See `verification_scope`.
    .layer(axum::middleware::from_fn_with_state(
        verification_ledger,
        verification_scope::verification_scope_layer,
    ))
    // Origin provenance: which CHANNEL initiated the operation (mcp /
    // rest / websocket / …), the `roshera.origin` counterpart of
    // `agent_intent_layer`'s `roshera.intent`. Unlike intent, this
    // layer NEVER passes through unscoped — every request, HTTP by
    // definition, has SOME channel to report, even if only the honest
    // `not_determined`. See `agent_origin_layer`'s doc for how `mcp`
    // vs `rest` is decided.
    .layer(axum::middleware::from_fn(agent_origin_layer))
    // Document scope: WHICH DOCUMENT this request's recorded events,
    // checkpoints and branches are persisted under. The fourth
    // task-local in the same family, and the only one that governs
    // where a row lands rather than how it is labelled — see
    // `document_scope_layer`.
    .layer(axum::middleware::from_fn(document_scope_layer))
    // Observed-agent-activity recorder (`agent_activity`): for any
    // request whose validated credential is a
    // `PrincipalKind::Agent` API key, records what/when/outcome
    // against the ACP session that key was minted for — after the
    // response exists, never speculatively. Sits inside the auth
    // layer (it needs the extensions auth inserts) alongside
    // `agent_author_layer`, which solves the same attribution
    // problem for the timeline.
    .layer(axum::middleware::from_fn(
        agent_activity::record_agent_operations,
    ))
    .layer(axum::middleware::from_fn_with_state(
        idempotency_store,
        idempotency::idempotency_layer,
    ))
    .layer(axum::middleware::from_fn_with_state(
        rate_limit_layer_state,
        auth_middleware::rate_limit_middleware,
    ))
    .layer(axum::middleware::from_fn_with_state(
        auth_layer_state,
        auth_middleware::auth_middleware,
    ))
    .layer(build_cors_layer())
}

/// Attribute kernel ops to the requesting agent on the timeline.
///
/// The `TimelineRecorder` attached to the `BRepModel` is a single
/// process-wide instance whose default author is `System` — so every
/// REST-driven kernel op used to land on the timeline as an anonymous
/// system event, and the Timeline strip could not show *who* built
/// what. Requests carrying an `X-Roshera-Agent: <name>` header (sent by
/// the MCP server and any direct agent caller) run inside a
/// `AUTHOR_OVERRIDE` task-local scope; `TimelineRecorder::record`
/// snapshots that author synchronously on the request task, so
/// attribution is exact even under concurrent human + agent traffic.
/// Header absent → zero-cost passthrough (human/UI requests keep the
/// recorder's default author).
async fn agent_author_layer(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // The policy's one definition of an agent (audit C7): an agent's
    // credential is attributed as the agent it was minted for, with or
    // without the header. A credential of UNKNOWN kind gets an agent's
    // rights from the policy but is not recorded as an agent's work: its
    // authorship stays the minimal `Author::User` with its verified id
    // (AUTHORSHIP-A2) -- a record never names an agent it cannot name.
    let agent = verification_scope::acting_agent(
        request.extensions().get::<auth_middleware::AuthInfo>(),
        request.headers(),
    )
    .and_then(|p| p.agent);
    match agent {
        Some(name) if !name.is_empty() => {
            timeline_engine::recorder_bridge::AUTHOR_OVERRIDE
                .scope(
                    timeline_engine::Author::AIAgent {
                        id: name.clone(),
                        model: name,
                    },
                    next.run(request),
                )
                .await
        }
        _ => next.run(request).await,
    }
}

/// Attribute kernel ops to the design intent the agent already declared.
///
/// The MCP intent gate refuses every solid-mutating call until the agent
/// opens an intent checkpoint with a real engineering phrase; the MCP
/// client then sends that phrase on every backend call as
/// `X-Roshera-Intent` (URL-encoded — it is free text and may contain
/// non-ASCII) plus `X-Roshera-Intent-Turn`. This layer decodes the phrase
/// and runs the request inside an `INTENT_OVERRIDE` task-local scope;
/// `TimelineRecorder::record` reads it synchronously on this same task and
/// stamps an `IntentFacet` onto each recorded op.
///
/// A task-local, NOT `AppState` / a `DashMap` / any shared slot: two
/// concurrent requests carrying different intents would cross-attribute
/// through an ambient slot, producing provenance that is confidently wrong
/// — worse than absent. Header absent or undecodable → zero-cost
/// passthrough; the op records with no facet, and that absence stays
/// absent and legible (never defaulted, never back-filled).
async fn agent_intent_layer(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let text = request
        .headers()
        .get("x-roshera-intent")
        .and_then(|v| v.to_str().ok())
        .and_then(decode_intent_header);
    match text {
        Some(text) if !text.is_empty() => {
            let turn_id = request
                .headers()
                .get("x-roshera-intent-turn")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            timeline_engine::recorder_bridge::INTENT_OVERRIDE
                .scope(
                    timeline_engine::recorder_bridge::IntentContext { text, turn_id },
                    next.run(request),
                )
                .await
        }
        _ => next.run(request).await,
    }
}

/// Percent-decode an `X-Roshera-Intent` header value into UTF-8 text.
///
/// The MCP client encodes the checkpoint phrase with `encodeURIComponent`
/// so the header value stays ASCII; this reverses exactly that encoding
/// (`%XX` escapes; every other byte is literal — `encodeURIComponent`
/// never emits `+` for a space, so `+` stays `+`). Returns `None` for a
/// malformed escape or bytes that are not valid UTF-8: an undecodable
/// intent is treated as ABSENT, never guessed at — fabricated provenance
/// is worse than none.
fn decode_intent_header(raw: &str) -> Option<String> {
    fn hex_val(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex_val)?;
            let lo = bytes.get(i + 2).copied().and_then(hex_val)?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether the ten gate-3 mutating routes (`boolean`, `shell`, `mirror`,
/// `fillet`, `chamfer`, `transform`, `pattern/linear`, `pattern/circular`,
/// `face/extrude`, `sketch/extrude_cut` — the same set `refuse_unsound_
/// base` protects) require a declared `X-Roshera-Intent` header before the
/// operation runs (audit item 10 / S2, 2026-08-15 closeout: "gate 2's
/// presence half is TS-only — a REST-speaking agent mutates freely with no
/// declared intent at all").
///
/// # Why opt-in, not a hard requirement
///
/// A hard requirement would break the frontend (which never sends this
/// header) and every legacy REST client. Absent-is-legal is an explicit,
/// pre-existing design decision (`documents.rs:56-78`) that this mode does
/// NOT reverse — it adds a second, OFF-by-default posture for the
/// deployment that wants to demand declared intent (an RL run, most
/// concretely), exactly the audit's own proposal.
///
/// # Resolved once, not read per request
///
/// Same discipline as [`auth_middleware::AuthPosture`] and for the same
/// reason: reading `ROSHERA_REQUIRE_INTENT` on every request would make
/// enforcement racy against a mid-flight env mutation (and, in tests,
/// against the process-global environment other tests also touch).
/// Resolved once at startup, baked into [`AppState`], and threaded to each
/// gated route's `route_layer` from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentPosture {
    /// `ROSHERA_REQUIRE_INTENT=0` / `false` / `off` — the rule is switched
    /// off: a mutating call with no intent header runs exactly as it did
    /// before this gate existed (proven by `intent_required_mode_tests::
    /// default_off_*`, which pin this variant on the test state).
    Optional,
    /// DEFAULT since 2026-11-04. "Declare intent before you build" is a rule
    /// of Roshera's agent policy (`roshera-agent-policy.md`), so it is
    /// enforced here for every AGENT request — one carrying `X-Roshera-
    /// Agent`, which every agent client sends — whatever host or channel the
    /// agent came through. Before, only `roshera-mcp`'s client-side gate
    /// held it, so an agent reaching REST directly skipped it. Requests
    /// without the agent header (the app, the viewport) are humans and are
    /// not asked.
    AgentRequests,
    /// `ROSHERA_REQUIRE_INTENT=1` (or `true`, case-insensitive). A
    /// mutating call on one of the ten gate-3 routes with no declared
    /// intent is refused, typed (`ApiError::intent_required`), before the
    /// handler runs.
    Required,
}

impl IntentPosture {
    /// Resolve from the real process environment. Called once, at
    /// `AppState` construction.
    pub fn from_env() -> Self {
        Self::from_env_with(|k| std::env::var(k).ok())
    }

    /// Environment-getter seam for [`IntentPosture::from_env`] — same
    /// pattern as `AuthPosture::from_env_with`, so a test can resolve a
    /// posture deterministically without racing the process-global
    /// environment.
    pub fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        match get("ROSHERA_REQUIRE_INTENT").as_deref().map(str::trim) {
            Some(v) if v == "1" || v.eq_ignore_ascii_case("true") => IntentPosture::Required,
            Some(v)
                if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off") =>
            {
                IntentPosture::Optional
            }
            _ => IntentPosture::AgentRequests,
        }
    }
}

/// Route layer for the ten gate-3 mutating routes: in `IntentPosture::
/// Required`, refuse a request carrying no declared `X-Roshera-Intent`
/// header (or one that is present but undecodable/empty — the SAME "absent
/// or undecodable → treated as absent" rule `agent_intent_layer` /
/// `decode_intent_header` already document; an undecodable intent must not
/// be treated as more legitimate than a missing one). In `IntentPosture::
/// Optional` — the default — this is a complete no-op: `next.run(request)`
/// on the very first line, nothing inspected, nothing logged. That is what
/// makes default-OFF byte-identical to today, not merely "usually passes".
///
/// Reads the raw header directly rather than the `INTENT_OVERRIDE`
/// task-local `agent_intent_layer` scopes: `route_layer`s run INSIDE the
/// global `.layer(...)` stack (per-route, closer to the handler), so this
/// layer executes AFTER `agent_intent_layer` has already run and scoped (or
/// not scoped) that task-local for the current task — reading it back here
/// would work too, but reading the header directly keeps this layer legible
/// on its own, with no ordering dependency on a sibling layer to reason
/// about.
/// State for [`require_declared_intent`]: the resolved posture plus the
/// verification ledger it records successful agent changes into (gate 6 —
/// see `verification_scope`). One value per router, cloned per route.
#[derive(Clone)]
pub(crate) struct IntentGate {
    posture: IntentPosture,
    ledger: Arc<verification_scope::VerificationLedger>,
}

async fn require_declared_intent(
    axum::extract::State(gate): axum::extract::State<IntentGate>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let response = check_declared_intent(gate.posture, request, next, &gate.ledger).await;
    response
}

/// The intent check proper, plus gate-6 bookkeeping: a SUCCESSFUL change by
/// an agent session on one of these routes is unchecked work until that
/// session verifies it (`verification_scope`). Recorded here because this
/// layer already sits on exactly the geometry-changing routes — so "what
/// counts as building" has one definition, not two that can drift apart.
async fn check_declared_intent(
    posture: IntentPosture,
    request: axum::extract::Request,
    next: axum::middleware::Next,
    ledger: &verification_scope::VerificationLedger,
) -> axum::response::Response {
    let session = verification_scope::agent_session_key(
        request.extensions().get::<auth_middleware::AuthInfo>(),
        request.headers(),
    );
    let builds = !matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) && !request.uri().path().ends_with("/preview");
    let what = format!("{} {}", request.method(), request.uri().path());
    let response = gate_on_declared_intent(posture, request, next).await;
    if let (Some(key), true) = (session, builds) {
        if response.status().is_success() {
            ledger.record_built(&key, what);
        }
    }
    response
}

async fn gate_on_declared_intent(
    posture: IntentPosture,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // Reads never need a declared intent — building does. Some routes share
    // a path between a read and a mutation (`GET`/`DELETE /api/geometry/
    // {id}`), so the verb is checked here rather than by route.
    if matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let applies = match posture {
        IntentPosture::Optional => false,
        IntentPosture::Required => true,
        // The policy's one definition of an agent (audit C7): an agent's
        // credential is asked for its intent with or without the header.
        IntentPosture::AgentRequests => verification_scope::acting_agent(
            request.extensions().get::<auth_middleware::AuthInfo>(),
            request.headers(),
        )
        .is_some(),
    };
    if !applies {
        return next.run(request).await;
    }
    let declared = request
        .headers()
        .get("x-roshera-intent")
        .and_then(|v| v.to_str().ok())
        .and_then(decode_intent_header)
        .filter(|s| !s.is_empty());
    if declared.is_some() {
        return next.run(request).await;
    }
    let operation = request.uri().path().to_string();
    error_catalog::ApiError::intent_required(&operation).into_response()
}

/// Attribute kernel ops to the CHANNEL that initiated them.
///
/// Every operation `TimelineRecorder` records now carries a `roshera.origin`
/// facet (see `geometry_engine::operations::recorder::OriginFacet`) — the
/// gap this closes is that `agent_intent_layer` only scopes `INTENT_OVERRIDE`
/// when the MCP gate's checkpoint header is present, and the WebSocket /
/// viewport-bridge / direct-REST channels never carry it at all, so an
/// absent intent facet was ambiguous: "an agent that should have declared
/// intent didn't" and "this channel doesn't declare intent" looked
/// identical. This layer makes the channel explicit and unconditional —
/// unlike `agent_intent_layer`'s zero-cost passthrough, it ALWAYS scopes
/// `ORIGIN_OVERRIDE`, because every HTTP request structurally has some
/// channel to report.
///
/// # Distinguishing `mcp` from `rest`
///
/// The MCP client (`roshera-mcp/src/core.ts`) is the only caller this
/// backend knows of that sends BOTH `X-Roshera-Agent` (unconditionally, on
/// every call) AND a decodable, non-empty `X-Roshera-Intent` (whenever its
/// client-side intent gate has an open checkpoint). Neither header alone is
/// a safe signal: `X-Roshera-Agent` is documented on `agent_author_layer`
/// as sent "by the MCP server and any direct agent caller", and
/// `X-Roshera-Intent` alone is exactly the signal this task was told NOT to
/// trust, because nothing stops a hand-rolled REST client from sending it
/// too. The CONJUNCTION is at least the MCP client's actual, narrower wire
/// signature — no other known caller (frontend, viewport bridge, WebSocket)
/// sends either header. It is still a claim the caller makes, not one the
/// server verifies cryptographically, which is exactly why `OriginFacet`
/// carries a `basis` field: `Mcp` records `basis: ClientHeader` so a reader
/// can see this is a self-reported claim, never presented with the same
/// confidence as a server-observed channel like `Websocket`. Every request
/// that does not match the conjunction is `Rest` — including a real MCP
/// call before its first intent checkpoint opens, which is the honest
/// answer: at that moment the request carries no MCP-distinguishing signal
/// at all.
async fn agent_origin_layer(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let has_agent_header = request
        .headers()
        .get("x-roshera-agent")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| !s.is_empty());
    let has_intent_header = request
        .headers()
        .get("x-roshera-intent")
        .and_then(|v| v.to_str().ok())
        .and_then(decode_intent_header)
        .is_some_and(|s| !s.is_empty());
    let origin = if has_agent_header && has_intent_header {
        geometry_engine::operations::recorder::Origin::Mcp
    } else {
        geometry_engine::operations::recorder::Origin::Rest
    };
    // One request is one action: every step it records undoes together.
    timeline_engine::recorder_bridge::ORIGIN_OVERRIDE
        .scope(
            origin,
            timeline_engine::recorder_bridge::ACTION_OVERRIDE
                .scope(uuid::Uuid::new_v4(), next.run(request)),
        )
        .await
}

/// Bind a request's durable writes to the document the request NAMED.
///
/// # The defect this closes
///
/// Everything the recorder persists — events, and (via `persist_checkpoint` /
/// `persist_branch`) checkpoints and branch records — used to be keyed by the
/// process-global `AppState.active_document`. That cell has exactly one
/// writer, `POST /api/documents/{id}/open`, and `POST /api/documents`
/// deliberately does not activate. So a client that registered a document and
/// then stated it per request via `X-Roshera-Document` had every row filed
/// under whatever document happened to be globally active, while every read
/// scoped to its own document honestly found nothing. Measured as
/// `recipe_get` returning `step_count: 0` for an agent's own document.
///
/// The sink could not fix this itself: it persists on the recorder's drain
/// worker, a different task from the request, where no request-scoped value
/// exists. Hence the same shape `agent_author_layer` and `agent_intent_layer`
/// already use — scope a task-local here, snapshot it synchronously inside
/// `TimelineRecorder::record` on the request task, carry it to the worker
/// with the op.
///
/// # Contract
///
/// * **Header absent, empty, or undecodable → no scope at all**, and the sink
///   falls back to the ambient active document. Byte-for-byte the previous
///   behaviour, which every unbound client (the viewport, the WebSocket
///   surface, the eval harness) depends on.
/// * **Header present → that document, verbatim, not validated here.** This
///   layer is a pure carrier: it performs no catalog lookup and can therefore
///   change no route's status code. `documents::resolve_document` — which
///   404s an unknown id and 400s an undecodable one — remains the validating
///   entry point for the handlers that call it. Adding validation HERE would
///   start refusing requests on routes that ignore the header today, which is
///   a behaviour change well beyond scoping a write. The consequence is
///   named rather than hidden: a request that binds to an unregistered id
///   gets its events filed under that id, and the read path's registry check
///   surfaces the mistake as the caller's, not as a silently redirected
///   write.
async fn document_scope_layer(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let document = request
        .headers()
        .get(documents::DOCUMENT_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    match document {
        Some(id) => {
            timeline_engine::recorder_bridge::DOCUMENT_OVERRIDE
                .scope(id, next.run(request))
                .await
        }
        None => next.run(request).await,
    }
}

/// Construct the outermost CORS layer.
///
/// Replaces the previous unconditional `allow_origin(Any)` /
/// `allow_methods(Any)` / `allow_headers(Any)` policy (AUDIT-C1),
/// which allowed any browser-origin to issue authenticated cross-site
/// requests against the api-server — a CSRF + credential-replay
/// primitive against any logged-in operator.
///
/// Policy:
///
/// * **Origins** — read from `ROSHERA_CORS_ALLOWED_ORIGINS`, a
///   comma-separated list of origins (scheme + host + port). When
///   unset, defaults to the standard Vite dev origins
///   (`http://localhost:5173`, `http://127.0.0.1:5173`) so the
///   bundled frontend works out of the box. The literal `*` is
///   honoured as an explicit "any origin" escape hatch for operators
///   who genuinely need it (e.g. a public read-only deployment);
///   when `*` is used, credentials are *not* allowed (browsers
///   reject `Access-Control-Allow-Credentials: true` together with
///   `Access-Control-Allow-Origin: *`).
/// * **Methods** — only the verbs the router actually serves: GET,
///   POST, PUT, PATCH, DELETE, OPTIONS. Pre-flight `OPTIONS` is
///   always permitted regardless of route existence; that is
///   tower-http's standard behaviour.
/// * **Headers** — `Content-Type`, `Authorization`, `Accept`, and
///   `Idempotency-Key`. The first three are the standard set every
///   browser SPA needs; `Idempotency-Key` is the api-server's
///   custom mutation key (see `idempotency::IDEMPOTENCY_KEY_HEADER`).
/// * **Exposed headers** — `X-Roshera-Dev-Insecure`
///   (`auth_middleware::DEV_INSECURE_HEADER`), so the app can read on any
///   response that the server runs in dev mode.
/// * **Credentials** — allowed when origins are explicit, disabled
///   when origins are `*`. Required for cookie-based session auth
///   to survive a cross-origin request.
fn build_cors_layer() -> CorsLayer {
    use axum::http::{HeaderName, HeaderValue, Method};

    const DEFAULT_ORIGINS: &str = "http://localhost:5173,http://127.0.0.1:5173";
    let raw = std::env::var("ROSHERA_CORS_ALLOWED_ORIGINS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ORIGINS.to_string());

    let methods = [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ];

    // `Idempotency-Key` is a custom header; the rest are standard.
    let headers: Vec<HeaderName> = vec![
        HeaderName::from_static("content-type"),
        HeaderName::from_static("authorization"),
        HeaderName::from_static("accept"),
        HeaderName::from_static(idempotency::IDEMPOTENCY_KEY_HEADER),
    ];

    // The app reads the dev-mode header (`X-Roshera-Dev-Insecure`) on every
    // response to warn its user; it calls this server cross-origin, so a
    // browser hides the header unless CORS exposes it.
    let base = CorsLayer::new()
        .allow_methods(methods)
        .allow_headers(headers)
        .expose_headers([HeaderName::from_static(
            auth_middleware::DEV_INSECURE_HEADER,
        )]);

    let trimmed = raw.trim();
    if trimmed == "*" {
        // Explicit any-origin opt-in: credentials disabled by
        // browser policy when combined with `*`.
        tracing::warn!(
            target: "api_server.cors",
            "ROSHERA_CORS_ALLOWED_ORIGINS=`*` — CORS open to any origin. \
             Credentials disabled for browser-policy compatibility."
        );
        return base.allow_origin(Any);
    }

    let parsed: Vec<HeaderValue> = trimmed
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter_map(|s| match s.parse::<HeaderValue>() {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(
                    target: "api_server.cors",
                    origin = %s,
                    error = %e,
                    "Ignoring malformed entry in ROSHERA_CORS_ALLOWED_ORIGINS"
                );
                None
            }
        })
        .collect();

    if parsed.is_empty() {
        // Every entry rejected. Fall back to dev defaults rather
        // than serving with `allow_origin([])` (which blocks every
        // browser request).
        tracing::warn!(
            target: "api_server.cors",
            "ROSHERA_CORS_ALLOWED_ORIGINS yielded zero valid origins — \
             falling back to dev defaults ({DEFAULT_ORIGINS})"
        );
        let fallback: Vec<HeaderValue> = DEFAULT_ORIGINS
            .split(',')
            .filter_map(|s| s.parse::<HeaderValue>().ok())
            .collect();
        return base
            .allow_origin(AllowOrigin::list(fallback))
            .allow_credentials(true);
    }

    base.allow_origin(AllowOrigin::list(parsed))
        .allow_credentials(true)
}
