//! Diagnostics-α Phase-3 — true router integration tests.
//!
//! These tests drive [`build_router`] through [`tower::ServiceExt::oneshot`],
//! covering layers the [`blend_failed_harness`](crate::blend_failed_harness)
//! cannot reach on its own:
//!
//! - URL routing (path → handler resolution).
//! - Extractors ([`State<AppState>`](axum::extract::State),
//!   [`ActiveModel`](crate::part_mgr::ActiveModel),
//!   [`Json`](axum::Json)).
//! - The idempotency + CORS middleware stack.
//! - Full request → response pipeline including the HTTP status code
//!   propagated all the way out of the router.
//!
//! The wire-shape contract pinned here is identical to the one the
//! `blend_failed_harness` pins at the `IntoResponse` layer; this
//! harness extends the assertion one layer up (router) and one layer
//! in front (`Json` extractor / middleware), so a regression in
//! Axum's route table, extractor wiring, or middleware ordering
//! fails exactly one of these tests with a stack pointing at the
//! broken seam.

#![cfg(test)]

use crate::{
    assembly_instances, assembly_mgr, build_router, csketch, drawing_mgr, metrics, part_mgr,
    sketch, transactions, viewport_bridge, AppState,
};

use ai_integration::providers::ProviderManager;

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use dashmap::DashMap;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::primitives::vertex::VertexId;
use serde_json::{json, Value};
use session_manager::{
    BroadcastManager, CacheConfig, CacheManager, DatabaseConfig, DatabasePersistence, DatabaseType,
    HierarchyManager, PermissionManager, SessionManager, SqliteDatabase,
};
use std::collections::HashMap;
use std::sync::Arc;
use timeline_engine::{Timeline, TimelineConfig, TimelineRecorder};
use tokio::sync::{Mutex, RwLock};
use tower::ServiceExt;
use uuid::Uuid;

// =====================================================================
// AppState fixture
// =====================================================================

/// Build an in-memory `AppState` for router integration tests.
///
/// Backed by an in-memory SQLite database (`sqlite::memory:`); the
/// fillet endpoint exercised here does not write to the DB, but the
/// `AppState` contract requires a real `DatabasePersistence` impl so
/// we wire one in to keep the fixture honest. The remaining
/// components are constructed identically to the production
/// `main()` startup, with the recorder attached to the kernel
/// `BRepModel` so any successful kernel mutation lands on the
/// timeline exactly as it does in production.
///
/// AI is intentionally left un-configured (`ai_configured = false`);
/// none of the tests in this module exercise the AI surface, and
/// surfacing a real LLM client from a unit-test build would tie
/// the suite to network availability.
pub(crate) async fn make_test_state() -> AppState {
    let db_config = DatabaseConfig {
        db_type: DatabaseType::SQLite,
        url: "sqlite::memory:".to_string(),
        max_connections: 4,
        connect_timeout: 5,
        run_migrations: true,
    };
    let database: Arc<dyn DatabasePersistence + Send + Sync> =
        Arc::new(SqliteDatabase::new(&db_config).await.expect(
            "sqlite::memory: must initialise — sqlx + sqlite feature is in session-manager's deps",
        ));
    make_test_state_with_database(database, None, None).await
}

/// Build an `AppState` over a caller-supplied database and an optional
/// durability [`EventSink`]. Used by [`make_test_state`] (in-memory db, no
/// sink) and by the durability boot tests (a FILE-backed sqlite db + a real
/// sink, so the persisted state survives a simulated restart).
///
/// `active_document`: pass the SAME `Arc` used to construct `sink` (a
/// [`crate::durability::DatabaseEventSink`] reads it per-event) so the
/// fixture's "what's live" and "where events land" agree, exactly as
/// production wires them in `main.rs`. `None` allocates a fresh cell
/// defaulted to [`crate::durability::DURABILITY_SESSION_ID`] — the common
/// case for fixtures that don't exercise document switching.
pub(crate) async fn make_test_state_with_database(
    database: Arc<dyn DatabasePersistence + Send + Sync>,
    sink: Option<Arc<dyn timeline_engine::EventSink>>,
    active_document: Option<Arc<RwLock<String>>>,
) -> AppState {
    let active_document = active_document.unwrap_or_else(|| {
        Arc::new(RwLock::new(
            crate::durability::DURABILITY_SESSION_ID.to_string(),
        ))
    });
    let model = Arc::new(RwLock::new(BRepModel::new()));

    let broadcast_manager = BroadcastManager::new();
    let session_manager = Arc::new(SessionManager::new(broadcast_manager));

    // No `AuthManager` is constructed here. The fixture deliberately
    // mirrors production: the process's only manager is the one inside
    // `SessionManager`, reached via `session_manager.auth_manager()`.
    //
    // This fixture used to build its own with a `"test_secret_key"`
    // literal — faithfully reproducing the production bug it was meant
    // to guard against, and guaranteeing that a token minted by
    // `login` could never be verified by the middleware under test.
    let permission_manager = Arc::new(PermissionManager::new());

    let cache_config = CacheConfig {
        session_capacity: 64,
        object_capacity: 64,
        permission_capacity: 64,
        command_capacity: 64,
        max_size_mb: 8,
        session_ttl: std::time::Duration::from_secs(3600),
        object_ttl: std::time::Duration::from_secs(3600),
        permission_ttl: std::time::Duration::from_secs(3600),
        command_ttl: std::time::Duration::from_secs(3600),
        enable_warming: false,
        cleanup_interval: std::time::Duration::from_secs(300),
    };
    let cache_manager = Arc::new(CacheManager::new(cache_config));
    let hierarchy_manager = Arc::new(HierarchyManager::new());

    // No LLM provider registered: `GET /api/ai/status` reports
    // not_configured, and nothing the geometry surface does gates on it.
    let provider_manager = Arc::new(Mutex::new(ProviderManager::new()));

    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));

    let timeline_recorder = Arc::new(match sink {
        Some(s) => TimelineRecorder::new_with_sink(
            Arc::clone(&timeline),
            timeline_engine::Author::System,
            timeline_engine::BranchId::main(),
            s,
        ),
        None => TimelineRecorder::new(
            Arc::clone(&timeline),
            timeline_engine::Author::System,
            timeline_engine::BranchId::main(),
        ),
    });
    {
        let recorder: Arc<dyn geometry_engine::operations::recorder::OperationRecorder> =
            timeline_recorder.clone();
        let mut model_guard = model.write().await;
        model_guard.attach_recorder(Some(recorder));
    }

    let export_engine = Arc::new(export_engine::ExportEngine::new());

    // Isolated to a private temp path per fixture call — never the real
    // `state/ai-provider.json` — so parallel test threads can't collide
    // on the same file.
    let ai_provider_state_path =
        std::env::temp_dir().join(format!("roshera-test-ai-provider-{}.json", Uuid::new_v4()));
    let ai_provider_manager = Arc::new(crate::ai_provider_config::AiProviderManager::boot_at(
        ai_provider_state_path,
    ));

    let audit_log = Arc::new(crate::audit_log::AuditLog::new(
        database.clone(),
        &active_document.read().await.clone(),
    ));
    AppState {
        undo_redo_gate: Arc::new(tokio::sync::Mutex::new(())),
        document_switch: Arc::new(tokio::sync::Mutex::new(())),
        audit_log,
        guidance: Arc::new(crate::guidance::GuidanceState::new()),
        model: model.clone(),
        solids: Arc::new(RwLock::new(HashMap::new())),
        uuid_to_local: Arc::new(DashMap::new()),
        local_to_uuid: Arc::new(DashMap::new()),
        consumed_uuids: Arc::new(DashMap::new()),
        solid_uuid_memory: Arc::new(DashMap::new()),
        solid_colors: Arc::new(DashMap::new()),
        solid_profiles: Arc::new(DashMap::new()),
        sim_sessions: Arc::new(DashMap::new()),
        lens: crate::lens_routes::LensStore::default(),
        provider_manager,
        ai_configured: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ai_provider_manager,
        acp_provider_epoch: Arc::new(crate::acp_provider_epoch::AcpProviderEpoch::new()),
        session_manager,
        permission_manager,
        // Router integration tests exercise the enforced posture by
        // default; the fillet/CORS wire-shape tests here send no
        // credential, so they select the dev bypass to keep asserting
        // handler behaviour rather than the 401 boundary. Auth-specific
        // behaviour is pinned separately in `auth_slice1_tests`.
        auth_posture: crate::auth_middleware::AuthPosture::InsecureDevBypass,
        // Default OFF (audit item 10 / S2, 2026-08-15 closeout) — every
        // existing test's behaviour must stay byte-identical to before this
        // mode existed. `intent_required_mode_tests` builds its own state
        // with `IntentPosture::Required` explicitly where it needs it.
        intent_posture: crate::IntentPosture::Optional,
        // Four-eyes off, as an installation starts (tests that need it on
        // set it on their own state).
        four_eyes: false,
        part_graph_prev: Arc::new(dashmap::DashMap::new()),
        verification_ledger: std::sync::Arc::new(
            crate::verification_scope::VerificationLedger::new(),
        ),
        cache_manager,
        timeline,
        timeline_recorder: timeline_recorder.clone(),
        hierarchy_manager,
        database,
        durability_status: Arc::new(RwLock::new(crate::durability::DurabilityStatus::Empty)),
        active_document: active_document.clone(),
        export_engine,
        request_metrics: Arc::new(DashMap::new()),
        command_metrics: Arc::new(Mutex::new(metrics::CommandMetrics::default())),
        performance_metrics: Arc::new(Mutex::new(metrics::PerformanceTracker::default())),
        viewport_bridge: viewport_bridge::ViewportBridge::new(),
        transactions: Arc::new(transactions::TransactionManager::new()),
        sketches: Arc::new(sketch::SketchManager::new()),
        csketches: Arc::new(csketch::CSketchManager::new()),
        assemblies: Arc::new(assembly_mgr::AssemblyManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        instanced_assemblies: Arc::new(assembly_instances::InstancedAssemblyManager::new()),
        frames: Arc::new(timeline_engine::frames::FrameCache::new(
            crate::FRAME_BUDGET,
        )),
        drawings: Arc::new(drawing_mgr::DrawingManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        parts: Arc::new(part_mgr::PartManager::with_recorder(
            timeline_recorder.clone()
                as Arc<dyn geometry_engine::operations::recorder::OperationRecorder>,
        )),
        blackboard: Arc::new(crate::blackboard::BlackboardManager::new()),
        reconcile_cache: Arc::new(DashMap::new()),
        reconcile_inflight: Arc::new(DashMap::new()),
        reconcile_limiter: Arc::new(tokio::sync::Semaphore::new(
            crate::reconcile_task::MAX_CONCURRENT_RECONCILES,
        )),
        // Bounded-executor budgets default to the generous compiled-in
        // values; tests that exercise the timeout path overwrite
        // `state.op_budgets` with a tiny budget before dispatching.
        op_budgets: crate::bounded_exec::OpBudgets::default(),
        // RBAC A4 defaults; WS tests that exercise the pre-auth bounds
        // overwrite this with tiny values before serving.
        ws_auth_limits: crate::protocol::message_handlers::WsAuthLimits::default(),
    }
}

// =====================================================================
// Geometry seeding helpers
// =====================================================================

/// Seed a unit-axis cylinder of the given radius and height into
/// `state.model`, register a public UUID for it, and return
/// `(uuid, solid_id, rim_edge_id)`.
///
/// `rim_edge_id` is the closed top-rim edge at `z = height` — the
/// same edge `blend_failed_harness::fixtures::unit_cylinder` returns.
/// Filleting that edge with `r > radius` triggers the F6-α
/// `RadiusExceedsCurvature` rejection.
async fn seed_cylinder(state: &AppState, radius: f64, height: f64) -> (Uuid, SolidId, EdgeId) {
    let solid_id;
    let rim;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        solid_id = {
            let mut builder = TopologyBuilder::new(model);
            match builder
                .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, radius, height)
                .expect("cylinder primitive must build for positive r/h")
            {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {:?}", other),
            }
        };
        rim = find_top_rim_edge(model, height)
            .expect("cylinder kernel build must expose the top rim as a closed topological edge");
    }

    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, solid_id);
    (uuid, solid_id, rim)
}

/// Locate the cylinder's top-rim edge: a closed (start == end)
/// edge whose endpoints sit at `z ≈ height`. Mirrors the helper in
/// `blend_failed_harness::fixtures`.
fn find_top_rim_edge(model: &BRepModel, height: f64) -> Option<EdgeId> {
    model.edges.iter().find_map(|(id, e)| {
        let s = model.vertices.get(e.start_vertex)?.position;
        let t = model.vertices.get(e.end_vertex)?.position;
        let closed =
            (s[0] - t[0]).abs() < 1e-7 && (s[1] - t[1]).abs() < 1e-7 && (s[2] - t[2]).abs() < 1e-7;
        let on_top = (s[2] - height).abs() < 1e-7;
        if closed && on_top {
            Some(id)
        } else {
            None
        }
    })
}

/// Seed a `size × size × size` box centred at the origin into
/// `state.model`, register a public UUID, and return
/// `(uuid, solid_id, [edge0, edge1, edge2])` where the three edges
/// are the ones meeting at corner `(size/2, size/2, size/2)`.
///
/// Mirrors `make_box` + `vertex_at` + `edges_at_vertex` from
/// `tests/fillet_three_edge_corner_mixed_radii.rs`, the kernel
/// fixture the F5-β.5.2 integration test pins. Using the same
/// geometry here keeps the wire-layer assertions aligned with the
/// kernel-level dispatcher contract (a box-corner with mixed
/// constants → `NonManifoldNeighbourhood` rejection by design of
/// the cap-cap intersection sanity gate).
async fn seed_box(state: &AppState, size: f64) -> (Uuid, SolidId, [EdgeId; 3]) {
    let solid_id;
    let corner_edges;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        solid_id = {
            let mut builder = TopologyBuilder::new(model);
            match builder
                .create_box_3d(size, size, size)
                .expect("box primitive must build for positive size")
            {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {:?}", other),
            }
        };
        let half = size / 2.0;
        let corner_vertex = model
            .vertices
            .iter()
            .find_map(|(id, v)| {
                let p = v.position;
                if (p[0] - half).abs() < 1e-9
                    && (p[1] - half).abs() < 1e-9
                    && (p[2] - half).abs() < 1e-9
                {
                    Some(id)
                } else {
                    None
                }
            })
            .expect("box must expose a vertex at (size/2, size/2, size/2)");
        let collected: Vec<EdgeId> = model
            .edges
            .iter()
            .filter(|(_, edge)| {
                edge.start_vertex == corner_vertex || edge.end_vertex == corner_vertex
            })
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            collected.len(),
            3,
            "a box corner must have exactly 3 incident edges; got {}",
            collected.len()
        );
        corner_edges = [collected[0], collected[1], collected[2]];
    }

    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, solid_id);
    (uuid, solid_id, corner_edges)
}

/// SK-C1: extrude builds the sketch AS STORED, so it must refuse a sketch whose
/// stored geometry violates its own constraints. A 10×7 rectangle carrying
/// `Length(40)` on its bottom edge, never solved, used to extrude 10×7 while
/// its certificate (measured on a re-solved copy) read "satisfied".
#[tokio::test]
async fn csketch_extrude_refuses_a_sketch_that_violates_its_constraints() {
    use geometry_engine::sketch2d::{
        Constraint, ConstraintPriority, DimensionalConstraint, EntityRef, Point2d,
    };
    let state = make_test_state().await;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let a = sketch.add_point(Point2d::new(0.0, 0.0));
    let b = sketch.add_point(Point2d::new(10.0, 0.0));
    let c = sketch.add_point(Point2d::new(10.0, 7.0));
    let d = sketch.add_point(Point2d::new(0.0, 7.0));
    let bottom = sketch.add_line(a, b).expect("a-b");
    sketch.add_line(b, c).expect("b-c");
    sketch.add_line(c, d).expect("c-d");
    sketch.add_line(d, a).expect("d-a");
    let length = sketch.add_constraint(Constraint::new_dimensional(
        DimensionalConstraint::Length(40.0),
        vec![EntityRef::Line(bottom)],
        ConstraintPriority::Required,
    ));

    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/csketch/{}/extrude", sid.0))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "distance": 5.0 }).to_string()))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert!(
        !status.is_success(),
        "an unsolved sketch violating Length(40) must not extrude: {status} {body}"
    );
    assert_eq!(
        body["details"]["gate"], "sketch_constraints_unsatisfied",
        "{body}"
    );
    assert_eq!(body["details"]["solvable"], true, "{body}");
    let violated = body["details"]["violated"]
        .as_array()
        .expect("the violated constraints are named");
    assert_eq!(violated.len(), 1, "{body}");
    assert_eq!(violated[0]["constraint"], json!(length), "{body}");
    assert!(
        (violated[0]["residual"].as_f64().unwrap_or(0.0) - 30.0).abs() < 1e-6,
        "{body}"
    );
}

/// A bow-tie: four lines that close one loop but cross at the centre.
fn bow_tie(state: &AppState, x0: f64) -> geometry_engine::sketch2d::SketchId {
    use geometry_engine::sketch2d::Point2d;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let a = sketch.add_point(Point2d::new(x0, 0.0));
    let b = sketch.add_point(Point2d::new(x0 + 10.0, 10.0));
    let c = sketch.add_point(Point2d::new(x0 + 10.0, 0.0));
    let d = sketch.add_point(Point2d::new(x0, 10.0));
    sketch.add_line(a, b).expect("a-b");
    sketch.add_line(b, c).expect("b-c");
    sketch.add_line(c, d).expect("c-d");
    sketch.add_line(d, a).expect("d-a");
    sid
}

fn assert_refused_for_contact(status: StatusCode, body: &serde_json::Value) {
    assert!(
        !status.is_success(),
        "a crossing profile must not build: {status} {body}"
    );
    assert_eq!(body["details"]["gate"], "sketch_profile_contacts", "{body}");
    let contacts = body["details"]["contacts"]
        .as_array()
        .expect("the contacts are named");
    assert_eq!(contacts.len(), 1, "{body}");
    assert_eq!(contacts[0]["kind"], "crossing", "{body}");
}

/// SK-C3: a profile that crosses itself must not extrude.
#[tokio::test]
async fn csketch_extrude_refuses_a_profile_that_crosses_itself() {
    let state = make_test_state().await;
    let sid = bow_tie(&state, 0.0);
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/csketch/{}/extrude", sid.0))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "distance": 5.0 }).to_string()))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_refused_for_contact(status, &body);
}

/// SK-C3: nor revolve.
#[tokio::test]
async fn csketch_revolve_refuses_a_profile_that_crosses_itself() {
    let state = make_test_state().await;
    let sid = bow_tie(&state, 2.0);
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/csketch/{}/revolve", sid.0))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "axis_origin": [0.0, 0.0], "axis_direction": [0.0, 1.0] }).to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_refused_for_contact(status, &body);
}

/// Parts an imported assembly USES but could not build reach the browser:
/// the snapshot lists each with where it sits and why, so the tree can show
/// what is absent instead of the part vanishing without a trace.
#[tokio::test]
async fn scene_snapshot_lists_parts_that_did_not_import() {
    let state = make_test_state().await;
    {
        let mut model = state.model.write().await;
        model.record_missing_occurrence(
            geometry_engine::primitives::provenance::AssemblyOccurrence {
                source: "arm.stp".into(),
                path: vec!["arm".into(), "base".into()],
                part: "cone_cover".into(),
                occurrence: Some("cone_cover:1".into()),
            },
            "the part's geometry did not import".into(),
        );
    }
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/scene/snapshot")
        .body(Body::empty())
        .expect("static request must build");
    let (status, snap) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    let missing = snap["missing"]
        .as_array()
        .expect("snapshot lists missing parts");
    assert_eq!(missing.len(), 1, "{snap}");
    assert_eq!(missing[0]["assembly"]["part"], "cone_cover");
    assert_eq!(missing[0]["assembly"]["path"], json!(["arm", "base"]));
    assert_eq!(missing[0]["reason"], "the part's geometry did not import");
}

/// A part coloured before a reload must come back in its colour from the
/// SNAPSHOT alone — the one path a (re)connecting client hydrates from. The
/// colour used to ride only on a connect-time `ObjectColor` replay frame.
#[tokio::test]
async fn scene_snapshot_carries_the_registered_colour() {
    let state = make_test_state().await;
    let (uuid, solid_id, _edges) = seed_box(&state, 10.0).await;
    state.solid_colors.insert(solid_id, [255, 0, 51]);

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/scene/snapshot")
        .body(Body::empty())
        .expect("static request must build");
    let (status, snap) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    let obj = snap["objects"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["id"] == uuid.to_string()))
        .unwrap_or_else(|| panic!("coloured part missing from snapshot: {snap}"));
    let rgba = obj["material"]["diffuse_color"]
        .as_array()
        .unwrap_or_else(|| panic!("snapshot object carries no material colour: {obj}"));
    let channel = |i: usize| rgba[i].as_f64().unwrap_or(-1.0);
    assert!((channel(0) - 1.0).abs() < 1e-9, "red 255 → 1.0: {obj}");
    assert!(channel(1).abs() < 1e-9, "green 0 → 0.0");
    assert!((channel(2) - 0.2).abs() < 1e-9, "blue 51 → 0.2");
}

/// Seed a `size × size × size` box and return three *mutually
/// vertex-disjoint* edges from it (no two share an endpoint).
///
/// Why this matters: the per-edge fillet fallback loop iterates
/// `edges` and calls `fillet_edges` once per edge. When the input
/// edges meet at a shared vertex, each independent call installs
/// its own cap topology at the corner but no call ever builds a
/// corner-patch face — the resulting solid carries a missing face
/// and fails `V − E + F = 2` validation (genus-1). Using
/// vertex-disjoint edges side-steps the collision so the loop's
/// happy path is observable.
///
/// Strategy: greedily walk edges, accept one iff neither endpoint
/// is already claimed by a previously-accepted edge. A box's 12
/// edges over 8 vertices guarantee at least 3 disjoint edges
/// exist (a 4-matching is achievable on the cube edge graph).
async fn seed_box_disjoint_edges(state: &AppState, size: f64) -> (Uuid, SolidId, [EdgeId; 3]) {
    let solid_id;
    let chosen;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        solid_id = {
            let mut builder = TopologyBuilder::new(model);
            match builder
                .create_box_3d(size, size, size)
                .expect("box primitive must build for positive size")
            {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {:?}", other),
            }
        };

        let mut used_vertices = std::collections::HashSet::new();
        let mut picked: Vec<EdgeId> = Vec::with_capacity(3);
        for (eid, edge) in model.edges.iter() {
            if picked.len() == 3 {
                break;
            }
            let s = edge.start_vertex;
            let t = edge.end_vertex;
            if !used_vertices.contains(&s) && !used_vertices.contains(&t) {
                used_vertices.insert(s);
                used_vertices.insert(t);
                picked.push(eid);
            }
        }
        assert_eq!(
            picked.len(),
            3,
            "box edge graph must yield a 3-matching; got {}",
            picked.len()
        );
        chosen = [picked[0], picked[1], picked[2]];
    }

    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, solid_id);
    (uuid, solid_id, chosen)
}

// =====================================================================
// Request helpers
// =====================================================================

/// Issue a request through the live router and return the parsed
/// `(status, body)` pair. The router is built fresh per call so
/// each test owns its own routing surface; the underlying
/// `AppState` is shared (it carries the `Arc`s the router needs).
async fn dispatch(state: &AppState, request: Request<Body>) -> (StatusCode, Value) {
    let router = build_router(state.clone());
    let response = router
        .oneshot(request)
        .await
        .expect("router must produce a response (oneshot infallibility)");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body must serialize to finite bytes");
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "response body was not valid JSON: {e}; raw bytes = {:?}",
                String::from_utf8_lossy(&bytes)
            )
        })
    };
    (status, body)
}

/// Build a POST `/api/geometry/fillet` request with the given JSON
/// payload. No `Idempotency-Key` header — the idempotency layer
/// passes unkeyed requests straight through.
fn fillet_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/fillet")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

// =====================================================================
// Tests — happy path through the router
// =====================================================================

/// `GET /health` must reach the live router and return 200. This is
/// the sanity bookend: if it fails, the entire harness is broken and
/// every other test in this file is a false negative.
#[tokio::test]
async fn health_endpoint_routes_through_build_router() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "/health must return 200 through the live router; body = {body}"
    );
}

// =====================================================================
// Tests — Diagnostics-α blend_failed wire shape through the router
// =====================================================================

/// F6-α canonical rejection through the live router: filleting a
/// unit cylinder's rim with `r = 2 × cylinder_radius` must surface
/// as HTTP 400 with the typed `blend_failed` payload, internally-
/// tagged `RadiusExceedsCurvature` under `details.failure`.
///
/// This is the same contract `blend_failed_harness` pins at the
/// `IntoResponse` layer; here we pin it one layer up — past URL
/// routing, the `Json` extractor, and the idempotency + CORS
/// middleware stack — to prove the typed wire shape survives the
/// full Axum request pipeline an agent actually hits.
#[tokio::test]
async fn fillet_oversize_radius_routes_to_blend_failed_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [rim],
        "radius": 2.0,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "F6-α rejection must surface as HTTP 400 through the router; body = {body}"
    );
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error_code"], "blend_failed",
        "wire payload must carry the typed error_code; body = {body}"
    );
    assert_eq!(body["retryable"], false);

    let failure = &body["details"]["failure"];
    assert_eq!(
        failure["type"], "RadiusExceedsCurvature",
        "details.failure.type must carry the internally-tagged discriminator; failure = {failure}"
    );
    assert!(
        (failure["r_requested"].as_f64().unwrap_or_default() - 2.0).abs() < 1e-9,
        "r_requested must echo the rejected radius; failure = {failure}"
    );
    let r_max = failure["r_max"]
        .as_f64()
        .expect("r_max must be a JSON number");
    assert!(
        (r_max - 1.0).abs() < 1e-9,
        "r_max for a unit cylinder must be 1.0 (kappa_max = 1/r); got {r_max}"
    );

    let error_str = body["error"]
        .as_str()
        .expect("error field must be a string");
    assert!(
        error_str.starts_with("blend failed:"),
        "error string must carry the typed-surface prefix; got {error_str:?}"
    );
}

/// An L 50 thick with a foot 15 wide, seeded straight into the live model, with
/// its six vertical edges in profile order. No ball of 20 goes round the foot's
/// end, whose two edges stand 15 apart between parallel sides.
async fn seed_foot_prism(state: &AppState) -> (Uuid, Vec<EdgeId>) {
    use geometry_engine::math::{Point3, Tolerance, Vector3};
    use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
    let corners = [
        (0.0, 0.0),
        (100.0, 0.0),
        (100.0, 15.0),
        (50.0, 15.0),
        (50.0, 90.0),
        (0.0, 90.0),
    ];
    let mut model_guard = state.model.write().await;
    let model: &mut BRepModel = &mut *model_guard;
    let pts: Vec<Point3> = corners
        .iter()
        .map(|&(x, y)| Point3::new(x, y, 0.0))
        .collect();
    let opts = ExtrudeOptions {
        direction: Vector3::Z,
        distance: 50.0,
        ..ExtrudeOptions::default()
    };
    let solid_id = extrude_polygon(model, &pts, opts, Tolerance::default()).expect("prism");
    let mut vertical = Vec::new();
    for &(x, y) in &corners {
        let on = |p: [f64; 3]| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6;
        let found: Vec<EdgeId> = model
            .edges
            .iter()
            .filter(|(_, e)| {
                let a = model.vertices.get(e.start_vertex).map(|v| v.position);
                let b = model.vertices.get(e.end_vertex).map(|v| v.position);
                matches!((a, b), (Some(a), Some(b)) if on(a) && on(b))
            })
            .map(|(id, _)| id)
            .collect();
        assert_eq!(found.len(), 1, "one vertical edge at ({x},{y})");
        vertical.push(found[0]);
    }
    drop(model_guard);
    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, solid_id);
    (uuid, vertical)
}

/// NIST CTC 01 defect (d) through the live router: the fillet endpoint
/// never reports an edge the kernel did not build. An explicit list with
/// two unbuildable edges is a typed 400 naming both; the all-edges mode
/// answers 200 with `filleted_edges` read off the kernel's report (the
/// four built edges, not the six requested) and the two skipped edges
/// with their reasons.
#[tokio::test]
async fn fillet_echoes_built_edges_and_refuses_an_unbuildable_explicit_list() {
    let state = make_test_state().await;
    let (uuid, edges) = seed_foot_prism(&state).await;

    let (status, body) = dispatch(
        &state,
        fillet_post(json!({ "object": uuid.to_string(), "edges": edges, "radius": 20.0 })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "explicit list refused; body = {body}"
    );
    assert_eq!(body["error_code"], "blend_failed");
    let failure = &body["details"]["failure"];
    assert_eq!(failure["type"], "EdgesNotBuildable", "failure = {failure}");
    let named: Vec<u64> = failure["edges"]
        .as_array()
        .expect("edges array")
        .iter()
        .filter_map(|s| s["edge"].as_u64())
        .collect();
    assert_eq!(
        named,
        vec![edges[1] as u64, edges[2] as u64],
        "failure = {failure}"
    );
    assert_eq!(
        failure["edges"][0]["reason"]["kind"],
        "radius_exceeds_neighbour"
    );

    let (status, body) = dispatch(
        &state,
        fillet_post(json!({
            "object": uuid.to_string(),
            "edges": edges,
            "radius": 20.0,
            "all_edges": true,
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "round-what-it-can succeeds; body = {body}"
    );
    let built: Vec<u64> = body["filleted_edges"]
        .as_array()
        .expect("filleted_edges array")
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    assert_eq!(
        built,
        vec![
            edges[0] as u64,
            edges[3] as u64,
            edges[4] as u64,
            edges[5] as u64
        ],
        "the echo is what was built, not the request; body = {body}"
    );
    let skipped: Vec<u64> = body["skipped_edges"]
        .as_array()
        .expect("skipped_edges array")
        .iter()
        .filter_map(|s| s["edge"].as_u64())
        .collect();
    assert_eq!(
        skipped,
        vec![edges[1] as u64, edges[2] as u64],
        "body = {body}"
    );
}

// =====================================================================
// Tests — the other shapes a fillet and a chamfer can have
// =====================================================================

/// The part's exact volume in the live model.
async fn volume_of(state: &AppState, uuid: Uuid) -> f64 {
    let solid = state.get_local_id(&uuid).expect("solid");
    let mut model = state.model.write().await;
    model.calculate_solid_volume(solid).expect("volume")
}

/// The faces on either side of an edge.
async fn faces_at(state: &AppState, edge: EdgeId) -> Vec<u32> {
    let model = state.model.read().await;
    model
        .faces
        .iter()
        .filter(|(_, f)| {
            let ring = model.loops.get(f.outer_loop);
            ring.is_some_and(|l| l.edges.contains(&edge))
        })
        .map(|(id, _)| id)
        .collect()
}

/// A conic section sized by its reach is what the endpoint builds, and what it
/// says it built. Mutation: drop `section` from `FilletShape::on` and the
/// volume is the ball's.
#[tokio::test]
async fn a_fillet_takes_a_section_and_a_reach() {
    let state = make_test_state().await;
    let (uuid, edges) = seed_foot_prism(&state).await;
    let before = volume_of(&state, uuid).await;
    let asked = json!({
        "object": uuid.to_string(), "edges": [edges[0]],
        "section": "conic", "rho": 0.5, "reach": 3.0,
    });
    let (status, body) = dispatch(&state, fillet_post(asked)).await;
    assert_eq!(status, StatusCode::OK, "body = {body}");
    assert_eq!(body["section"], "conic", "body = {body}");
    assert_eq!(body["reach"], 3.0, "body = {body}");
    // Under a parabola with legs of 3 lie 3 * 3 / 6 of the corner, over 50.
    let lost = before - volume_of(&state, uuid).await;
    assert!((lost - 75.0).abs() < 1e-5, "took {lost}, not 75");
}

/// Three faces and no radius are a full round of the middle one; two of them
/// with a radius that cannot touch both are refused.
#[tokio::test]
async fn a_fillet_goes_over_the_face_between_two() {
    let state = make_test_state().await;
    let (uuid, edges) = seed_foot_prism(&state).await;
    let (low, high) = (
        faces_at(&state, edges[1]).await,
        faces_at(&state, edges[2]).await,
    );
    let middle = *low.iter().find(|f| high.contains(f)).expect("the end face");
    let side = |of: &[u32]| *of.iter().find(|&&f| f != middle).expect("side");
    let (a, b) = (side(&low), side(&high));

    let two = json!({"object": uuid.to_string(), "faces": [a, b], "radius": 5.0});
    let (status, body) = dispatch(&state, fillet_post(two)).await;
    assert!(status.is_client_error(), "body = {body}");

    let before = volume_of(&state, uuid).await;
    let full = json!({"object": uuid.to_string(), "faces": [a, middle, b]});
    let (status, body) = dispatch(&state, fillet_post(full)).await;
    assert_eq!(status, StatusCode::OK, "body = {body}");
    let lost = before - volume_of(&state, uuid).await;
    let want = 7.5 * 7.5 * (2.0 - std::f64::consts::FRAC_PI_2) * 50.0;
    assert!((lost - want).abs() < 1e-5, "took {lost}, not {want}");
}

/// The three edges at the corner (0, 0, 0) of the foot prism.
async fn corner_edges(state: &AppState) -> Vec<EdgeId> {
    let model = state.model.read().await;
    let at_origin = |v| {
        model
            .vertices
            .get(v)
            .is_some_and(|v| v.position.iter().all(|c| c.abs() < 1e-9))
    };
    model
        .edges
        .iter()
        .filter(|(_, e)| at_origin(e.start_vertex) != at_origin(e.end_vertex))
        .map(|(id, _)| id)
        .collect()
}

/// A set-back corner is a different corner from the ball's, and says so.
#[tokio::test]
async fn a_fillet_sets_its_corner_back() {
    let mut lost = Vec::new();
    for setback in [None, Some(3.0)] {
        let state = make_test_state().await;
        let (uuid, _) = seed_foot_prism(&state).await;
        let edges = corner_edges(&state).await;
        assert_eq!(edges.len(), 3);
        let before = volume_of(&state, uuid).await;
        let asked = json!({
            "object": uuid.to_string(), "edges": edges, "radius": 1.0, "setback": setback,
        });
        let (status, body) = dispatch(&state, fillet_post(asked)).await;
        assert_eq!(status, StatusCode::OK, "body = {body}");
        assert_eq!(body["setback"], json!(setback), "body = {body}");
        lost.push(before - volume_of(&state, uuid).await);
    }
    assert!((lost[0] - lost[1]).abs() > 1e-3, "one corner: {lost:?}");
}

/// Each edge takes its own chamfer distance, in the order given.
#[tokio::test]
async fn a_chamfer_takes_a_distance_for_each_edge() {
    let state = make_test_state().await;
    let (uuid, edges) = seed_foot_prism(&state).await;
    let ask = |more: Value| {
        let mut asked = json!({"object": uuid.to_string(), "edges": [edges[0], edges[5]]});
        if let (Some(to), Some(from)) = (asked.as_object_mut(), more.as_object()) {
            to.extend(from.clone());
        }
        chamfer_post(asked)
    };
    for bad in [
        json!({"distances": [2.0]}),
        json!({"distances": [2.0, -1.0]}),
        json!({"distances": [2.0, 3.0], "distance": 2.0}),
    ] {
        let (status, body) = dispatch(&state, ask(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body = {body}");
        assert_eq!(body["error_code"], "invalid_parameter", "body = {body}");
    }
    let before = volume_of(&state, uuid).await;
    let (status, body) = dispatch(&state, ask(json!({"distances": [2.0, 3.0]}))).await;
    assert_eq!(status, StatusCode::OK, "body = {body}");
    let lost = before - volume_of(&state, uuid).await;
    let want = (4.0 + 9.0) / 2.0 * 50.0;
    assert!((lost - want).abs() < 1e-6, "took {lost}, not {want}");
}

// =====================================================================
// Tests — payload-validation negative paths through the router
// =====================================================================

/// Missing `object` field must surface as 400 `missing_field` —
/// the legacy `ApiError::missing_field` constructor stamps
/// `details.field = "object"` on the wire payload, which agents
/// rely on to know which key to retry with.
#[tokio::test]
async fn fillet_missing_object_field_routes_to_missing_field_400() {
    let state = make_test_state().await;
    let request = fillet_post(json!({
        "edges":  [0_u64],
        "radius": 1.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "missing `object` must surface as 400; body = {body}"
    );
    assert_eq!(body["error_code"], "missing_field");
    assert_eq!(
        body["details"]["field"], "object",
        "missing_field payload must name the absent field; body = {body}"
    );
}

/// Missing `edges` field — same shape as the `object` case but
/// targeting the array key. Pinning both ensures the wire contract
/// is uniform across the two top-level required fields.
#[tokio::test]
async fn fillet_missing_edges_field_routes_to_missing_field_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;
    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "radius": 1.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "missing_field");
    assert_eq!(body["details"]["field"], "edges");
}

/// Empty `edges` array — the handler rejects with
/// `invalid_parameter` rather than letting the kernel see an
/// empty edge set. Agents see "at least one EdgeId" in the error
/// text and can self-correct.
#[tokio::test]
async fn fillet_empty_edges_array_routes_to_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;
    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [],
        "radius": 1.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("at least one EdgeId"),
        "error must describe the empty-edges rejection; got {error_str:?}"
    );
}

/// Non-UUID `object` value — the handler parses the field as a
/// UUID and rejects malformed strings with `invalid_parameter`.
#[tokio::test]
async fn fillet_malformed_object_uuid_routes_to_invalid_parameter_400() {
    let state = make_test_state().await;
    let request = fillet_post(json!({
        "object": "not-a-uuid",
        "edges":  [0_u64],
        "radius": 1.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("not a valid UUID"),
        "error must describe the UUID parse failure; got {error_str:?}"
    );
}

/// Duplicate edge ids inside the `edges` array — the handler
/// rejects ahead of the kernel rather than letting the per-edge
/// loop hit a "edge not found" mid-commit.
#[tokio::test]
async fn fillet_duplicate_edges_routes_to_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;
    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [rim, rim],
        "radius": 0.1,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("duplicate"),
        "error must describe the duplicate-edge rejection; got {error_str:?}"
    );
}

/// Unknown `object` UUID — the handler resolves UUIDs through
/// `state.uuid_to_local`; a UUID with no mapping must surface as
/// `solid_not_found`. Distinct from the malformed-UUID case
/// above: the input is well-formed but unregistered.
#[tokio::test]
async fn fillet_unknown_uuid_routes_to_solid_not_found() {
    let state = make_test_state().await;
    let unknown = Uuid::new_v4();
    let request = fillet_post(json!({
        "object": unknown.to_string(),
        "edges":  [0_u64],
        "radius": 1.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    // `SolidNotFound` is a non-retryable 4xx — the catalog maps it
    // to 404. Pinning the specific status here would couple the
    // test to the catalog's HTTP-mapping decision; assert on the
    // typed `error_code` instead, which is the contract agents
    // consume.
    assert!(
        status.is_client_error(),
        "unknown UUID must surface as a 4xx; got {status} body = {body}"
    );
    assert_eq!(
        body["error_code"], "solid_not_found",
        "wire payload must carry the solid_not_found error_code; body = {body}"
    );
}

/// `handlers/agent.rs` catalog-adoption gate: an unknown solid id on the
/// agent-facing `GET /api/agent/parts/{id}` route must surface the SAME
/// typed `solid_not_found` vocabulary the geometry handlers already use
/// (see `fillet_unknown_uuid_routes_to_solid_not_found` above), not a bare
/// 404 with no body. Before the catalog-adoption fix this handler returned
/// `Err(StatusCode::NOT_FOUND)` with an empty body — `body["error_code"]`
/// deserialized as `Value::Null`, failing this assertion (confirmed RED
/// against the pre-fix handler). The status itself is UNCHANGED (still
/// 404) — only the vocabulary is typed.
#[tokio::test]
async fn agent_query_part_unknown_id_routes_to_solid_not_found() {
    let state = make_test_state().await;
    let request = json_get("/api/agent/parts/999999");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "unknown solid id must still 404 (status unchanged); body = {body}"
    );
    assert_eq!(
        body["error_code"], "solid_not_found",
        "wire payload must carry the solid_not_found error_code, not an empty body; body = {body}"
    );
    assert_eq!(body["success"], false, "body = {body}");
    assert_eq!(
        body["retryable"], false,
        "an unknown id will not resolve on retry; body = {body}"
    );
}

// =====================================================================
// Tests — F5-β.5.3 per-edge-radii dispatch through the router
//
// The three tests below pin the three dispatch arms in
// `fillet_edges_endpoint` (`main.rs` around line 1665), one per
// classification produced by `parse_fillet_radii`:
//
// 1. `uniform_constant == true`  → single atomic `fillet_edges`
//    call carrying `FilletType::Constant(r)`. Box-corner equal-
//    radii routes through F5-α (apex sphere) and succeeds.
// 2. `all_constant == true && !uniform_constant` → single atomic
//    `fillet_edges` call carrying `FilletType::PerEdgeConstant(map)`.
//    Box-corner distinct-radii routes through F5-β's mixed-radii
//    dispatcher, which rejects orthogonal-face caps with
//    `BlendFailure::VertexBlendUnsupported { reason:
//    NonManifoldNeighbourhood }`.
// 3. `!all_constant` (any profile is `Linear`/`Variable`) → falls
//    through to the per-edge fallback loop, one `fillet_edges`
//    call per edge. No corner-blend is triggered (each call sees
//    a single edge); succeeds for small radii.
// =====================================================================

/// Mixed-radii box-corner via the wire — three distinct constants
/// in a single `radii: [...]` payload. The api-server must route
/// through the `FilletType::PerEdgeConstant` arm, where the kernel
/// takes the two smaller rounds round the largest one.
///
/// If the dispatcher silently fell back to the per-edge loop, each
/// edge would fillet independently, and the rounds would run into one
/// another at the corner instead of round it.
#[tokio::test]
async fn fillet_radii_distinct_constants_routes_through_per_edge_variant() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radii":  [1.0, 1.5, 2.0],
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::OK, "body = {body}");
    assert_eq!(body["success"], true);
    let seen = &body["perception"];
    assert_eq!(seen["sound"], true, "body = {body}");
    // Six of the box, the three rounds and the one between the smaller two.
    assert_eq!(seen["face_count"], 10, "body = {body}");
    // The largest round takes its whole edge. The other two take theirs up to it at
    // least, and less than their whole edges.
    let taken = 1000.0 - seen["volume"].as_f64().expect("a volume");
    let section = |r: f64| (1.0 - std::f64::consts::FRAC_PI_4) * r * r;
    let rest = section(1.0) + section(1.5);
    let (least, most) = (
        section(2.0) * 10.0 + rest * 8.0,
        section(2.0) * 10.0 + rest * 10.0,
    );
    assert!(least < taken && taken < most, "{taken} in {least}..{most}");
}

/// Uniform-radii box-corner via the wire — three equal constants
/// collapse to `uniform_constant = true` at parse time, then route
/// through the legacy single-radius atomic path. F5-α handles the
/// three-edge corner via apex-sphere blend and returns 200.
///
/// This pins the *negative* case for F5-β.5.3: equal constants must
/// not detour through the new `PerEdgeConstant` arm (which would
/// still work, but doesn't preserve the F5-α single-radius
/// fast-path's blend-continuity invariants).
#[tokio::test]
async fn fillet_radii_uniform_constants_collapse_to_legacy_path() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radii":  [0.5, 0.5, 0.5],
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "uniform-radii box-corner must succeed via F5-α apex-sphere; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// Mixed *kinds* (any profile is `Linear`/`Variable`) — falls
/// through to the per-edge fallback loop in
/// `fillet_edges_endpoint`. Each edge is filleted independently;
/// no corner blend is triggered.
///
/// The wire shape here mixes `Constant(0.5)` with a small
/// `Linear { 0.5 → 0.7 }`. The three input edges are **vertex-
/// disjoint** by construction (see `seed_box_disjoint_edges`) so
/// the per-edge loop's serial fillets don't collide at a shared
/// corner — that collision is a separate kernel limitation
/// observable from the box-corner fixture and is not what this
/// test is pinning. With disjoint edges + in-range radii, the
/// loop produces a watertight result and the wire surfaces as
/// `200 OK`. Verifies that the `!all_constant` branch routes
/// through the legacy per-edge loop rather than falling into the
/// new `PerEdgeConstant` arm (which would refuse the mixed kinds
/// at the `to_per_edge_constant_map` call).
#[tokio::test]
async fn fillet_radii_mixed_kinds_falls_through_to_per_edge_loop() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box_disjoint_edges(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radii":  [
            0.5,
            { "kind": "linear", "start": 0.5, "end": 0.7 },
            0.5,
        ],
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "mixed-kinds per-edge loop must succeed for in-range disjoint edges; body = {body}"
    );
    assert_eq!(body["success"], true);
}

// =====================================================================
// Tests — middleware coverage
// =====================================================================

/// CORS preflight (`OPTIONS`) must succeed against an arbitrary
/// route. After AUDIT-C1 the router's outermost layer is
/// `build_cors_layer()`, which restricts allowed origins to those in
/// `ROSHERA_CORS_ALLOWED_ORIGINS` (default
/// `http://localhost:5173,http://127.0.0.1:5173`). The test sends
/// `Origin: http://localhost:5173` — in the default allow-list — so
/// the preflight completes with `2xx` regardless of the underlying
/// route's existence.
#[tokio::test]
async fn cors_preflight_succeeds_against_fillet_route() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::OPTIONS)
        .uri("/api/geometry/fillet")
        .header("origin", "http://localhost:5173")
        .header("access-control-request-method", "POST")
        .body(Body::empty())
        .expect("preflight request must build");
    let router = build_router(state);
    let response = router
        .oneshot(request)
        .await
        .expect("router must dispatch the preflight");
    assert!(
        response.status().is_success(),
        "CORS preflight must succeed for an allow-listed origin — got {}",
        response.status()
    );
}

// =====================================================================
// Tests — F5-β.5.9 Mixed{default, overrides} wire-shape expansion
// =====================================================================
//
// The api-server's `fillet_edges_endpoint` accepts a fourth dispatch
// shape on top of the three F5-β.5.3 arms: a default `radius` together
// with a sparse `per_edge_overrides` object keyed by `EdgeId`. The
// payload parser (`fillet_payload::parse_fillet_radii`) lifts the
// overrides into `FilletRadii::per_edge_overrides`; the endpoint then
// calls `expand_to_per_edge_profile(&edges)` to materialise a full
// `HashMap<EdgeId, EdgeFilletProfile>` and routes through
// `FilletType::PerEdgeProfile`.
//
// These tests pin the wire-level surface through the live router:
//   - happy paths: 200 OK on disjoint edges (avoids the corner-blend
//     gap that's a separate F5-β concern).
//   - error paths: the two new mutual-exclusion gates surface as
//     400 `invalid_parameter`.
// =====================================================================

/// Default `radius` with a partial `per_edge_overrides` map. Edge 0
/// is uncovered → expansion fills it from the default; edges 1+2 carry
/// explicit overrides. Three vertex-disjoint edges keep the per-edge
/// fan-out clear of the box-corner collision case.
#[tokio::test]
async fn fillet_default_with_partial_overrides_expands_correctly() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box_disjoint_edges(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radius": 0.4,
        "per_edge_overrides": {
            edges[1].to_string(): 0.6,
            edges[2].to_string(): { "kind": "linear", "start": 0.3, "end": 0.5 },
        },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "partial overrides on disjoint edges must succeed; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// Default `radius` plus a `per_edge_overrides` map covering *every*
/// edge in the selection. The default is then never consulted; the
/// expansion is equivalent to passing the overrides as an explicit
/// per-edge map. Pins that full-coverage overrides behave identically
/// to the partial case from the dispatch's point of view.
#[tokio::test]
async fn fillet_default_with_full_overrides_equivalent_to_per_edge_map() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box_disjoint_edges(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radius": 0.4,
        "per_edge_overrides": {
            edges[0].to_string(): 0.3,
            edges[1].to_string(): 0.5,
            edges[2].to_string(): 0.7,
        },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "full overrides on disjoint edges must succeed; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// `per_edge_overrides` without a default `radius` must be rejected
/// at parse time — the wire shape is well-formed JSON but
/// semantically incomplete (edges without an override have no
/// fallback profile). The parser surfaces this as 400
/// `invalid_parameter`.
#[tokio::test]
async fn fillet_overrides_without_radius_returns_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box_disjoint_edges(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "per_edge_overrides": {
            edges[0].to_string(): 0.5,
        },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "overrides without default radius must reject as 400; body = {body}"
    );
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error_code"], "invalid_parameter",
        "missing-default rejection must surface as invalid_parameter; body = {body}"
    );
}

/// `radii` array combined with `per_edge_overrides` must be rejected
/// at parse time — the array shape is itself a full per-edge spec,
/// so combining the two would duplicate the per-edge surface.
#[tokio::test]
async fn fillet_radii_array_with_overrides_returns_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box_disjoint_edges(&state, 10.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0], edges[1], edges[2]],
        "radii":  [0.3, 0.4, 0.5],
        "per_edge_overrides": {
            edges[0].to_string(): 0.6,
        },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "radii + overrides must reject as 400; body = {body}"
    );
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error_code"], "invalid_parameter",
        "double-spec rejection must surface as invalid_parameter; body = {body}"
    );
}

// =====================================================================
// CF-β.5.2-C — partial_corner_vertices wire-shape through the router
// =====================================================================

/// Build a POST `/api/geometry/chamfer` request with the given JSON
/// payload — sibling of [`fillet_post`].
fn chamfer_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/chamfer")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static chamfer request must build")
}

/// Non-array `partial_corner_vertices` (here: a bare integer) must be
/// rejected at the parser boundary with the typed
/// `invalid_parameter` wire shape, before the kernel ever sees the
/// payload. Pins the contract that the field is an array of u32 ids,
/// nothing else.
#[tokio::test]
async fn fillet_partial_corner_vertices_non_array_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "radius": 0.1,
        "partial_corner_vertices": 7,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "scalar partial_corner_vertices must reject as 400; body = {body}"
    );
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("partial_corner_vertices"),
        "error must name the offending field; got {error_str:?}"
    );
}

/// Negative `partial_corner_vertices` entry — same parser arm as the
/// non-array case but exercises the per-entry u32-range check.
#[tokio::test]
async fn fillet_partial_corner_vertices_negative_entry_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "radius": 0.1,
        "partial_corner_vertices": [1, -2, 3],
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("partial_corner_vertices[1]"),
        "error must name the offending index; got {error_str:?}"
    );
}

/// Identical parser contract for the chamfer endpoint — pins that
/// both blend endpoints expose the same opt-in wire shape.
#[tokio::test]
async fn chamfer_partial_corner_vertices_non_array_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "distance": 0.1,
        "partial_corner_vertices": "not-an-array",
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "scalar partial_corner_vertices must reject as 400 on chamfer too; body = {body}"
    );
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("partial_corner_vertices"),
        "error must name the offending field; got {error_str:?}"
    );
}

/// Empty `partial_corner_vertices` array is accepted as a no-op: the
/// happy path must succeed and return 200 with the standard
/// mesh-bearing wire shape. Pins that the opt-in surface is
/// genuinely optional and does not regress the legacy CF-α
/// contract for callers that don't use the feature.
#[tokio::test]
async fn fillet_empty_partial_corner_vertices_is_noop_returns_200() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [rim],
        "radius": 0.1,
        "partial_corner_vertices": [],
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "empty partial_corner_vertices must be a no-op; body = {body}"
    );
    assert_eq!(body["success"], true);
}

// =====================================================================
// CF-γ.5 — `seam_continuity` wire-shape round-trip
// =====================================================================
//
// Pins the public HTTP contract for the CF-γ.1
// `SeamContinuity { C0, G1 }` opt-in across both
// `/api/geometry/fillet` and `/api/geometry/chamfer`:
//
// 1. **Missing / null → C0 (legacy)**: callers that never opt in
//    must receive byte-identical pre-CF-γ behaviour. Asserted by
//    omitting the field entirely and expecting 200.
// 2. **`"g1"` happy path**: on a non-mixed-corner request the G1
//    dispatcher arm is never entered (no cap is synthesized), so
//    G1 is a no-op — the call returns 200 just like C0 would.
//    This pins that the parser accepts `"g1"` and threads it
//    through `FilletOptions`/`ChamferOptions` without breaking
//    the standard path.
// 3. **Malformed value → 400 `invalid_parameter`**: any string
//    other than `"c0"` / `"g1"` (case-insensitive), or any
//    non-string value, is rejected at the parser boundary with
//    the typed `invalid_parameter` wire shape and a message that
//    names the field. Pins the parser contract in
//    `parse_seam_continuity` (main.rs:1599).
// 4. **G1 mixed-kind cap dispatch → 400 `blend_failed` with
//    typed `SeamContinuityUnreachable` payload**: the CF-γ
//    backout sentinel. End-to-end check that
//    `OperationError::BlendFailed(BlendFailure::
//    SeamContinuityUnreachable { residual, tolerance, station,
//    rim_edge })` survives the kernel → `ApiError::blend_failed`
//    → `Json` chain with the right `type` discriminator and
//    numeric fields.

// ---- Fillet endpoint ------------------------------------------------

/// (1, fillet) — omitting `seam_continuity` must still route through
/// the legacy C0 path and return 200. Catches an accidental
/// requirement-flip of the field in the parser.
#[tokio::test]
async fn fillet_seam_continuity_omitted_routes_to_c0_default() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [rim],
        "radius": 0.1,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "omitted seam_continuity must default to C0 and succeed; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// (2, fillet) — `seam_continuity: "g1"` on a non-mixed-corner
/// fillet must succeed: the G1 dispatcher arm only fires at a
/// mixed-kind 3-corner cap, which a single-rim cylinder fillet
/// never produces. Pins that G1 is a no-op for the common case.
/// Also accepts uppercase (`"G1"`) per the parser's
/// `to_ascii_lowercase` normalisation.
#[tokio::test]
async fn fillet_seam_continuity_g1_round_trips_through_endpoint() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [rim],
        "radius": 0.1,
        "seam_continuity": "g1",
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "g1 opt-in must round-trip on a non-mixed-corner fillet; body = {body}"
    );
    assert_eq!(body["success"], true);

    // Case-insensitive — pins the parser's lowercase normalisation.
    // Fresh state so `find_top_rim_edge` returns the new cylinder's
    // pristine rim, not a previously-filleted edge from `state`.
    let state2 = make_test_state().await;
    let (uuid2, _solid_id2, rim2) = seed_cylinder(&state2, 1.0, 1.0).await;
    let request = fillet_post(json!({
        "object": uuid2.to_string(),
        "edges":  [rim2],
        "radius": 0.1,
        "seam_continuity": "G1",
    }));
    let (status, body) = dispatch(&state2, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "uppercase G1 must normalise; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// (3a, fillet) — non-string `seam_continuity` is rejected at the
/// parser boundary with the typed `invalid_parameter` wire shape.
#[tokio::test]
async fn fillet_seam_continuity_non_string_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "radius": 0.1,
        "seam_continuity": 42,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("seam_continuity"),
        "error must name the offending field; got {error_str:?}"
    );
}

/// (3b, fillet) — unknown string value (neither `"c0"` nor `"g1"`)
/// is rejected at the parser boundary.
#[tokio::test]
async fn fillet_seam_continuity_unknown_string_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _rim) = seed_cylinder(&state, 1.0, 1.0).await;

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "radius": 0.1,
        "seam_continuity": "g2",
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("seam_continuity") && error_str.contains("g2"),
        "error must name field and offending value; got {error_str:?}"
    );
}

/// Three convex and three concave edges meeting at the origin: `mixed_corner`
/// picks the shape, leaving it out makes the hollow one, any other word is a
/// 400. Volumes are the ones worked out by hand for radius 1.
#[tokio::test]
async fn fillet_mixed_corner_picks_the_shape() {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use geometry_engine::operations::transform::{translate, TransformOptions};
    let seed = |model: &mut BRepModel| -> (SolidId, Vec<EdgeId>) {
        let boxed = |model: &mut BRepModel, lo: [f64; 3]| {
            let d = lo.map(|l| 4.0 - l);
            let GeometryId::Solid(id) = TopologyBuilder::new(model)
                .create_box_3d(d[0], d[1], d[2])
                .expect("box")
            else {
                panic!("a box is a solid")
            };
            for (i, axis) in [Vector3::X, Vector3::Y, Vector3::Z].into_iter().enumerate() {
                let mid = 0.5 * (4.0 + lo[i]);
                if mid != 0.0 {
                    translate(model, vec![id], axis, mid, TransformOptions::default())
                        .expect("move");
                }
            }
            id
        };
        let mut solid = boxed(model, [-4.0; 3]);
        for lo in [[0.0, 0.0, -4.0], [0.0, -4.0, 0.0], [-4.0, 0.0, 0.0]] {
            let tool = boxed(model, lo);
            solid = boolean_operation(
                model,
                solid,
                tool,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .expect("cut");
        }
        let zero = |v: u32| {
            model
                .vertices
                .get(v)
                .is_some_and(|v| v.position.iter().all(|c| c.abs() < 1e-9))
        };
        let edges = model
            .edges
            .iter()
            .filter(|(_, e)| zero(e.start_vertex) != zero(e.end_vertex))
            .map(|(id, _)| id)
            .collect();
        (solid, edges)
    };
    for (choice, want) in [
        (None, Some(255.6589837016549)),
        (Some("hollow"), Some(255.6589837016549)),
        (Some("raised"), Some(256.3410162983451)),
        (Some("bumpy"), None),
    ] {
        let state = make_test_state().await;
        let (solid, edges) = seed(&mut *state.model.write().await);
        assert_eq!(edges.len(), 6);
        let uuid = Uuid::new_v4();
        state.register_id_mapping(uuid, solid);
        let mut request = json!({"object": uuid.to_string(), "edges": edges, "radius": 1.0});
        if let Some(c) = choice {
            request["mixed_corner"] = json!(c);
        }
        let (status, body) = dispatch(&state, fillet_post(request)).await;
        let Some(want) = want else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error_code"], "invalid_parameter");
            assert!(body["error"]
                .as_str()
                .unwrap_or("")
                .contains("mixed_corner"));
            continue;
        };
        assert_eq!(status, StatusCode::OK, "{choice:?}: {body}");
        let volume = state
            .model
            .write()
            .await
            .calculate_solid_volume(solid)
            .expect("volume");
        assert!((volume - want).abs() < 1e-6, "{choice:?}: {volume}");
    }
}

/// All eight edges on top of a block with rounded corners: the round and the
/// bevel go all the way about, past corners the ball follows and corners it is
/// too big for. Volumes are closed forms.
#[tokio::test]
async fn a_top_loop_with_round_corners_is_made_whole() {
    use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
    use std::f64::consts::{FRAC_PI_4, PI};
    const SIDE: f64 = 10.0;
    const CORNER: f64 = 2.0;
    let block = SIDE.powi(3) - (4.0 - PI) * CORNER * CORNER * SIDE;
    // A section of area `a` and moment `m` about the wall, along the loop.
    let followed = |a: f64, m: f64| a * 4.0 * (SIDE - 2.0 * CORNER) + 2.0 * PI * (CORNER * a - m);
    let r: f64 = 3.0;
    let tight = (SIDE * SIDE - (4.0 - PI) * CORNER * CORNER) * r
        - r * (SIDE - 2.0 * r).powi(2)
        - r * r * (FRAC_PI_4 * 4.0 * (SIDE - 2.0 * r) + 8.0 * (r - CORNER) / 3.0)
        - 2.0 / 3.0 * r * 4.0 * (r * CORNER - CORNER * CORNER * (1.0 - FRAC_PI_4));
    for (round, size, cut) in [
        (true, 1.0, followed(1.0 - FRAC_PI_4, 5.0 / 6.0 - FRAC_PI_4)),
        (true, r, tight),
        (false, 1.0, followed(0.5, 1.0 / 6.0)),
    ] {
        let state = make_test_state().await;
        let (uuid, solid, _) = seed_box(&state, SIDE).await;
        let edges = {
            let mut model = state.model.write().await;
            let pick = |m: &BRepModel, upright: bool| -> Vec<EdgeId> {
                let at = |v: u32| m.vertices.get(v).expect("vertex").position;
                let mut found: Vec<EdgeId> = m
                    .edges
                    .iter()
                    .filter(|(_, e)| {
                        let (a, b) = (at(e.start_vertex), at(e.end_vertex));
                        if (a[2] - b[2]).abs() > 1.0 {
                            return upright;
                        }
                        !upright && a[2] > 4.9
                    })
                    .map(|(id, _)| id)
                    .collect();
                found.sort_unstable();
                found
            };
            let uprights = pick(&model, true);
            assert_eq!(uprights.len(), 4);
            let options = FilletOptions {
                fillet_type: FilletType::Constant(CORNER),
                ..Default::default()
            };
            fillet_edges(&mut model, solid, uprights, options).expect("corners");
            pick(&model, false)
        };
        assert_eq!(edges.len(), 8, "four straights and four arcs");
        let mut request = json!({"object": uuid.to_string(), "edges": edges});
        let request = if round {
            request["radius"] = json!(size);
            fillet_post(request)
        } else {
            request["distance"] = json!(size);
            chamfer_post(request)
        };
        let (status, body) = dispatch(&state, request).await;
        assert_eq!(status, StatusCode::OK, "round {round}, {size}: {body}");
        let mut model = state.model.write().await;
        let volume = model.calculate_solid_volume(solid).expect("volume");
        let want = block - cut;
        assert!(
            (volume - want).abs() < 1e-6,
            "round {round}, {size}: {volume}, not {want}"
        );
    }
}

// ---- Chamfer endpoint (mirrors of the fillet shape) -----------------

/// (1, chamfer) — omitting `seam_continuity` must default to C0.
#[tokio::test]
async fn chamfer_seam_continuity_omitted_routes_to_c0_default() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 4.0).await;

    let request = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0]],
        "distance": 0.1,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "omitted seam_continuity must default to C0 on chamfer; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// (2, chamfer) — `seam_continuity: "g1"` on a single-edge chamfer
/// (no mixed-corner cap) must succeed.
#[tokio::test]
async fn chamfer_seam_continuity_g1_round_trips_through_endpoint() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 4.0).await;

    let request = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0]],
        "distance": 0.1,
        "seam_continuity": "g1",
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "g1 opt-in must round-trip on a single-edge chamfer; body = {body}"
    );
    assert_eq!(body["success"], true);
}

/// (3, chamfer) — malformed `seam_continuity` is a 400.
#[tokio::test]
async fn chamfer_seam_continuity_unknown_string_returns_invalid_parameter_400() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _edges) = seed_box(&state, 4.0).await;

    let request = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [0_u64],
        "distance": 0.1,
        "seam_continuity": "smooth",
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_code"], "invalid_parameter");
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("seam_continuity") && error_str.contains("smooth"),
        "error must name field and offending value; got {error_str:?}"
    );
}

// ---- Mixed-corner G1 cap dispatch → typed measured-kink refusal ----

/// (4) — End-to-end Task-3C honest G1 contract through the HTTP stack.
///
/// Driver: seed a box, chamfer one corner-incident edge with
/// `seam_continuity: "g1"` AND `partial_corner_vertices: [corner]`
/// (the opt-in that keeps the corner open without synthesizing a
/// cap), then fillet the remaining two corner-incident edges with
/// `seam_continuity: "g1"`. The finalize reaches the mixed-kind cap
/// synthesizer, which (post Task 3C, commit 3b522d6) MEASURES the
/// single-patch cap's rim-seam kink and — because this 1C2F corner's
/// cap kinks far above `G1_CAP_KINK_TOLERANCE_RAD` — refuses loudly
/// with the typed `G1NotAchievable` payload instead of the pre-3C
/// silent downgrade. Agents recover by retrying with
/// `seam_continuity: "c0"` (named in the payload's message).
///
/// History: this test previously pinned the superseded CF-γ.6.2
/// 3-sub-patch 200 contract. Task 3C re-pinned the 8 cf_gamma KERNEL
/// fixtures to the honest single-patch contract, but the api-server
/// suite was not run then, leaving this router twin stale (found
/// during D-1 gate (c) — verified pre-existing at the D-1 base by
/// stash bisect). This is the router-level mirror of
/// `cf_gamma_g1_mixed_kind_corner::assert_g1_not_achievable`.
#[tokio::test]
async fn fillet_g1_mixed_corner_refuses_typed_g1_not_achievable() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 4.0).await;

    // Find the corner vertex shared by all three edges so we can
    // pass it as `partial_corner_vertices` on the first call.
    let corner_vertex_id: u32 = {
        let guard = state.model.read().await;
        let model: &BRepModel = &guard;
        let mut shared: Option<VertexId> = None;
        let candidates = [edges[0], edges[1], edges[2]];
        for (vid, _) in model.vertices.iter() {
            let count = candidates
                .iter()
                .filter(|&&eid| {
                    let edge = model.edges.get(eid).expect("seeded edge id must resolve");
                    edge.start_vertex == vid || edge.end_vertex == vid
                })
                .count();
            if count == 3 {
                shared = Some(vid);
                break;
            }
        }
        shared.expect("box corner shared vertex must exist for seeded 3-edge set")
    };

    // First call: chamfer edge[0] with G1 + partial-corner opt-in.
    // Lands (no cap synthesized yet — corner stays open).
    let first_request = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[0]],
        "distance": 0.5,
        "seam_continuity": "g1",
        "partial_corner_vertices": [corner_vertex_id],
    }));
    let (first_status, first_body) = dispatch(&state, first_request).await;
    assert_eq!(
        first_status,
        StatusCode::OK,
        "G1 + partial-corner chamfer must land; body = {first_body}"
    );

    // Second call: fillet edge[1] + edge[2] with G1 — the finalize.
    // The measured-kink gate refuses G1 on this corner, typed.
    //
    // `acknowledge_unsound` is REQUIRED and CORRECT here for the same reason
    // as `blend_mixed_corner_protocol_reports_honest_certs_per_step`: the
    // first call deliberately leaves the corner OPEN (that is what
    // `partial_corner_vertices` opts into), so the base is knowingly unsound
    // and the unsound-base gate would refuse the finalize before the G1
    // synthesizer ever ran. The flag restores the path under test — this test
    // is about the typed `blend_failed` G1 refusal, not about the presence or
    // absence of the unsound-base gate.
    let second_request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [edges[1], edges[2]],
        "radius": 0.5,
        "seam_continuity": "g1",
        "acknowledge_unsound": true,
    }));
    let (status, body) = dispatch(&state, second_request).await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "Task-3C honest G1 contract: an unreachable-G1 mixed corner must refuse \
         as 400 blend_failed; body = {body}"
    );
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error_code"], "blend_failed",
        "refusal must carry the typed blend_failed code; body = {body}"
    );
    let failure = &body["details"]["failure"];
    assert_eq!(
        failure["type"], "G1NotAchievable",
        "details.failure.type must carry the typed measured-kink discriminator; \
         failure = {failure}"
    );
    let kink = failure["measured_kink_rad"]
        .as_f64()
        .expect("measured_kink_rad must be a JSON number");
    let tolerance = failure["tolerance_rad"]
        .as_f64()
        .expect("tolerance_rad must be a JSON number");
    assert!(
        kink > tolerance,
        "refusal must carry measured kink > tolerance; failure = {failure}"
    );
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("C0"),
        "refusal must name the C0 recovery route; got {error_str:?}"
    );
}

// =====================================================================
// Tests — Blackboard notebook REST surface through the router
// =====================================================================

/// Full Blackboard round-trip through the live router: an empty GET, an
/// agent-authored POST, the line appearing in a subsequent GET with the
/// matching `add` event, a PATCH edit (with its `edit` event), a DELETE,
/// and finally clear. Pins the agent-writable contract end to end past URL
/// routing, the auth middleware (soft mode = permissive), the `Json`
/// extractor, and the event-log wire shape the frontend hydrates from.
#[tokio::test]
async fn blackboard_full_round_trip_through_router() {
    let state = make_test_state().await;

    // Start clean (the default notebook is created lazily on first access).
    let (status, _) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/clear")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear must route to 200");

    // GET — empty document.
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lines"].as_array().map(Vec::len), Some(0));
    assert_eq!(body["events"].as_array().map(Vec::len), Some(0));

    // POST — append an agent line (author defaults to agent when omitted).
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "text": "agent finding $x^2$" }).to_string(),
            ))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "add must route to 200; body = {body}"
    );
    assert_eq!(body["author"], "agent", "omitted author defaults to agent");
    let line_id = body["id"]
        .as_str()
        .expect("add must return a line id")
        .to_string();

    // GET — line + add event present, with frontend-shaped field names.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(body["lines"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["lines"][0]["id"], line_id);
    assert_eq!(body["lines"][0]["text"], "agent finding $x^2$");
    assert!(
        body["lines"][0]["createdAt"].is_number(),
        "camelCase createdAt"
    );
    assert_eq!(body["events"][0]["kind"], "add");
    assert_eq!(body["events"][0]["lineId"], line_id);

    // PATCH — edit the line.
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/blackboard/entries/{line_id}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "text": "edited" }).to_string()))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "edit must route to 200; body = {body}"
    );
    assert_eq!(body["text"], "edited");

    // PATCH unknown id → 400 (InvalidParameter), not a silent success.
    let (status, _body) = dispatch(
        &state,
        Request::builder()
            .method(Method::PATCH)
            .uri("/api/blackboard/entries/does-not-exist")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "text": "x" }).to_string()))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown id must reject");

    // DELETE — remove the line.
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/blackboard/entries/{line_id}"))
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "delete must route to 200; body = {body}"
    );
    assert_eq!(body["success"], true);

    // GET — line gone; the log retains add + edit + delete.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(body["lines"].as_array().map(Vec::len), Some(0));
    assert_eq!(
        body["events"].as_array().map(Vec::len),
        Some(3),
        "event log keeps add + edit + delete; body = {body}"
    );
}

/// A client-supplied line id is honoured verbatim on add — the contract the
/// frontend adapter relies on so a locally-inserted line is addressable by
/// the SAME id for later PATCH / DELETE, and a duplicate re-POST (poll race)
/// is idempotent rather than creating a second row.
#[tokio::test]
async fn blackboard_honours_client_supplied_id_and_dedupes() {
    let state = make_test_state().await;
    let _ = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/clear")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .expect("static request must build"),
    )
    .await;

    let body_json = json!({ "id": "bb-client-1", "text": "from frontend", "author": "user" });
    let post = || {
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(body_json.to_string()))
            .expect("static request must build")
    };

    let (status, body) = dispatch(&state, post()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "bb-client-1", "client id must be kept verbatim");
    assert_eq!(body["author"], "user");

    // Re-POST the same id → idempotent (no duplicate row).
    let (status, _body) = dispatch(&state, post()).await;
    assert_eq!(status, StatusCode::OK);

    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(1),
        "duplicate id must not create a second line; body = {body}"
    );
}

/// THE per-part isolation proof through the live router: a calc posted to
/// part A's notebook and a different calc to part B's notebook never
/// cross-contaminate. A GET scoped to A returns ONLY A's line; B's returns
/// ONLY B's. As of the 2026-08-04 "blackboard is per document" decision the
/// un-scoped (document) GET is no longer expected to be empty — it is the
/// UNION of the Document notebook and every Part notebook belonging to it
/// (see `blackboard.rs::BlackboardManager::document_snapshot`), so it must
/// see BOTH A's and B's lines here.
#[tokio::test]
async fn blackboard_part_scopes_are_isolated_through_router() {
    let state = make_test_state().await;
    // Real parts are addressed by the kernel's integer `SolidId` (e.g. what
    // `GET /api/agent/parts` returns), never a UUID — `part_a`/`part_b` here
    // mirror that shape rather than the UUIDs this test used before the
    // `BlackboardScope::Part` fix, which no real part id could ever match.
    let part_a = "101";
    let part_b = "202";

    // Post a calc to A's notebook.
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "text": "stress in A: $\\sigma=F/A$", "part_id": part_a }).to_string(),
            ))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "post to A must route 200; {body}");

    // Post a different calc to B's notebook.
    let (status, _body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "text": "torque in B: $T=Fr$", "part_id": part_b }).to_string(),
            ))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // GET A → only A's calc.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/blackboard?part_id={part_a}"))
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(1),
        "A: one line"
    );
    assert!(
        body["lines"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("sigma"),
        "A sees ONLY A's calc; body = {body}"
    );

    // GET B → only B's calc.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/blackboard?scope=part:{part_b}"))
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(1),
        "B: one line"
    );
    assert!(
        body["lines"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("T=Fr"),
        "B sees ONLY B's calc; body = {body}"
    );

    // GET document (un-scoped) → the UNION: both A's and B's lines, each
    // tagged with the part it came from.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    let lines = body["lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        lines.len(),
        2,
        "the document view unions in both part notebooks; body = {body}"
    );
    let texts: Vec<&str> = lines.iter().filter_map(|l| l["text"].as_str()).collect();
    assert!(
        texts.iter().any(|t| t.contains("sigma")),
        "A's line is present; body = {body}"
    );
    assert!(
        texts.iter().any(|t| t.contains("T=Fr")),
        "B's line is present; body = {body}"
    );
    for line in &lines {
        assert!(
            line["partId"].is_number(),
            "each unioned line carries the part it came from; body = {body}"
        );
    }
}

/// THE primary RED for the 2026-08-04 "blackboard is per document" decision,
/// through the live router. Seeds a Part-scoped notebook the way durable
/// storage actually holds one — a raw JSON `PersistedNotebook` blob fed
/// straight to `BlackboardManager::hydrate`, deliberately WITHOUT a `partId`
/// key at all (that field did not exist when this row would have been
/// written; `#[serde(default)]` is what makes it still deserialize). No REST
/// write ever touches the part notebook in this test — it proves the READ
/// side alone recovers pre-existing content, not a round trip through `add`.
///
/// Pre-change (`get_blackboard` calling `snapshot` instead of
/// `document_snapshot`), the un-scoped GET returns 0 lines: the part note is
/// invisible. That is the exact RED to quote before wiring the union.
#[tokio::test]
async fn document_view_includes_pre_existing_part_scoped_lines_through_router() {
    let state = make_test_state().await;
    let document_id = state.active_document.read().await.clone();

    let persisted_part_notebook = json!({
        "lines": [{
            "id": "bb-legacy-1",
            "text": "legacy note about finger_L3",
            "author": "user",
            "createdAt": 1000,
            "updatedAt": 1000
            // NOTE: no "partId" key — this is what a row written before
            // that field existed looks like on disk.
        }],
        "events": [{
            "kind": "add",
            "lineId": "bb-legacy-1",
            "text": "legacy note about finger_L3",
            "author": "user",
            "at": 1000,
            "index": 0
        }],
        "counter": 1
    });
    let restored = state.blackboard.hydrate(
        &document_id,
        vec![("part:4242".to_string(), persisted_part_notebook)],
    );
    assert_eq!(
        restored, 1,
        "the part notebook must hydrate into the working set"
    );

    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    let lines = body["lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        lines.len(),
        1,
        "the un-scoped (document) GET must surface the pre-existing part \
         line — before the union this returns 0; body = {body}"
    );
    assert_eq!(lines[0]["text"], "legacy note about finger_L3");
    assert_eq!(
        lines[0]["partId"], 4242,
        "the line still carries which part it was about; body = {body}"
    );

    // And the direct, scoped read of that SAME notebook is untouched: same
    // line, same id, and (because that response is not the union) no
    // `partId` on it — the scope of the whole response already says which
    // part it is about.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard?scope=part:4242")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    let lines = body["lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(lines.len(), 1, "the row itself is untouched; body = {body}");
    assert_eq!(lines[0]["id"], "bb-legacy-1");
    assert_eq!(
        lines[0].get("partId"),
        None,
        "a line read via its own scope is not tagged; body = {body}"
    );
}

/// THE live-measured regression: the frontend's OWN part selection
/// (`stores/scene-store.ts` object id) is the UUID alias registered via
/// `register_id_mapping` — verified 2026-08-02 by watching the running
/// browser issue `GET /api/blackboard?scope=part:dc6e2058-...` — not the
/// bare kernel `SolidId` an agent holds from `GET /api/agent/parts`. A
/// `BlackboardScope::Part` resolver that only accepted one of the two id
/// spaces would 400 on either the live frontend or the live agent. This
/// proves both spellings of the SAME part resolve to the SAME notebook: a
/// line posted under the UUID alias is visible under the bare `SolidId`,
/// and vice versa.
#[tokio::test]
async fn blackboard_part_scope_accepts_both_the_solid_id_and_its_uuid_alias() {
    let state = make_test_state().await;
    let (uuid, solid_id, _corner_edges) = seed_box(&state, 10.0).await;

    // Write under the UUID alias — the shape the live frontend actually
    // sends (`part:<uuid>`, scene-store's object id).
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "text": "written via the frontend's uuid alias",
                    "scope": format!("part:{uuid}"),
                })
                .to_string(),
            ))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "post via uuid alias must route 200; {body}"
    );

    // Read back under the bare kernel SolidId — the shape an agent holds
    // from `GET /api/agent/parts` — and find the SAME line.
    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/blackboard?scope=part:{solid_id}"))
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(1),
        "the solid_id-scoped read must see the uuid-scoped write; body = {body}"
    );
    assert_eq!(
        body["lines"][0]["text"], "written via the frontend's uuid alias",
        "both id spaces must resolve to the SAME notebook; body = {body}"
    );

    // And a second write under the bare SolidId lands in the SAME notebook
    // as the uuid-scoped read.
    let (status, _body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "text": "written via the agent's solid_id",
                    "part_id": solid_id.to_string(),
                })
                .to_string(),
            ))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri(format!("/api/blackboard?scope=part:{uuid}"))
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(2),
        "the uuid-scoped read must see BOTH writes; body = {body}"
    );
}

// =====================================================================
// Tests — SESSION↔DOCUMENT BINDING (`X-Roshera-Document`)
//
// `AppState.active_document` is ONE process-global cell with ONE writer
// (`documents::activate`, backing `POST /api/documents/{id}/open`). Every
// blackboard handler read it ambiently, so a second client opening a
// document silently retargeted the FIRST client's writes: two agents on
// one server could not hold two documents, and neither one was told.
//
// The fix carries the document THROUGH the request (the `X-Roshera-Intent`
// precedent) instead of reading ambient state: an optional
// `X-Roshera-Document` header, resolved per request by
// `documents::resolve_document`. Absent header → the global, unchanged, so
// the viewport and every existing client keep working byte-for-byte.
//
// These tests assert against the blackboard STORE directly rather than
// reading back through `GET /api/blackboard`: the read path is converted
// by the same change, so a round-trip through it would have passed even
// while both ends landed on the WRONG document — a test that cannot fail
// for the defect it names is not a test.
// =====================================================================

/// The binding header's name spelled out on the WIRE, deliberately not
/// `documents::DOCUMENT_HEADER`: these tests pin the contract a client
/// actually sends, so renaming the constant cannot quietly rename the
/// header out from under the MCP client and the viewport.
const DOCUMENT_HEADER_WIRE: &str = "x-roshera-document";

/// Register a document through the live `POST /api/documents` route (the
/// catalog row `resolve_document` validates against) and return its id.
async fn register_document(state: &AppState, name: &str) -> String {
    let (status, body) = dispatch(
        state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/documents")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "name": name }).to_string()))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "document registration must succeed; body = {body}"
    );
    body["id"]
        .as_str()
        .expect("a registered document must carry an id")
        .to_string()
}

/// Append one blackboard line, optionally bound to a document.
fn blackboard_post(text: &str, document: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/api/blackboard/entries")
        .header("content-type", "application/json");
    if let Some(doc) = document {
        builder = builder.header(DOCUMENT_HEADER_WIRE, doc);
    }
    builder
        .body(Body::from(json!({ "text": text }).to_string()))
        .expect("static request must build")
}

/// THE RED for the session↔document bug demonstrated 2026-08-09.
///
/// Two documents, two clients. The process-global `active_document` points
/// at B (client B opened it last — the ONE writer did exactly what it is
/// supposed to do). Client A is still working in A and says so on the
/// wire. A's line must land in A.
///
/// Before the fix this test fails on the FIRST assertion: A's notebook is
/// empty and the line is sitting in B's, because `add_entry` read the
/// global cell and never looked at the request.
#[tokio::test]
async fn blackboard_write_lands_in_the_request_bound_document_not_the_global() {
    let state = make_test_state().await;
    let id_a = register_document(&state, "Doc A").await;
    let id_b = register_document(&state, "Doc B").await;

    // Client B opened B: the global cell now points at B. Written directly
    // rather than through `documents::activate` because the in-memory reset
    // and replay that `activate` also performs are irrelevant here — the
    // defect is the VALUE of this one cell under a different client.
    *state.active_document.write().await = id_b.clone();

    let (status, body) = dispatch(&state, blackboard_post("client A is in A", Some(&id_a))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a bound write must succeed; body = {body}"
    );

    let in_a = state.blackboard.document_snapshot(&id_a).await;
    assert_eq!(
        in_a.lines.len(),
        1,
        "the line must land in the document the REQUEST named, not the \
         process-global one; A's notebook = {:?}",
        in_a.lines
    );
    assert_eq!(in_a.lines[0].text, "client A is in A");

    let in_b = state.blackboard.document_snapshot(&id_b).await;
    assert!(
        in_b.lines.is_empty(),
        "the globally-active document must be UNTOUCHED by a write bound \
         elsewhere; B's notebook = {:?}",
        in_b.lines
    );
}

/// The read half of the same binding: `GET /api/blackboard` bound to A
/// serves A's notebook while the global cell points at B. Without this the
/// write could land correctly and still be unreadable by the client that
/// wrote it.
#[tokio::test]
async fn blackboard_read_serves_the_request_bound_document() {
    let state = make_test_state().await;
    let id_a = register_document(&state, "Doc A").await;
    let id_b = register_document(&state, "Doc B").await;

    // Seed each document's notebook at the store, bypassing the handlers so
    // the read path is the only thing under test.
    state
        .blackboard
        .add(
            &id_a,
            &crate::blackboard::BlackboardScope::Document,
            None,
            "line in A".to_string(),
            crate::blackboard::LineAuthor::Agent,
        )
        .await;
    state
        .blackboard
        .add(
            &id_b,
            &crate::blackboard::BlackboardScope::Document,
            None,
            "line in B".to_string(),
            crate::blackboard::LineAuthor::Agent,
        )
        .await;
    *state.active_document.write().await = id_b.clone();

    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/blackboard")
            .header(DOCUMENT_HEADER_WIRE, &id_a)
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bound read must 200; body = {body}");
    assert_eq!(
        body["lines"].as_array().map(Vec::len),
        Some(1),
        "bound read must serve exactly A's notebook; body = {body}"
    );
    assert_eq!(
        body["lines"][0]["text"], "line in A",
        "bound read served the WRONG document's notebook; body = {body}"
    );
}

/// An unknown document id is a typed 404 (`DocumentNotFound`), never a
/// silent fallback to the global. A stale binding is exactly the condition
/// this feature exists to catch; quietly serving some OTHER document would
/// reproduce the defect with extra steps.
#[tokio::test]
async fn unknown_bound_document_is_a_typed_404() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        blackboard_post("into the void", Some("no-such-document")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an unknown bound document must 404; body = {body}"
    );
    assert_eq!(
        body["error_code"], "document_not_found",
        "the refusal must be the typed document error, not a bare status; \
         body = {body}"
    );
    assert_eq!(
        body["details"]["document_id"], "no-such-document",
        "the refusal must name the id that was not found; body = {body}"
    );
}

/// A present-but-undecodable header value is a typed 400, NOT a fallback.
/// This is where the `X-Roshera-Intent` precedent deliberately diverges:
/// an undecodable intent is treated as absent because a missing provenance
/// facet is honest, but silently answering from the global document when
/// the client demonstrably TRIED to bind elsewhere is the silent wrong
/// answer this task removes.
#[tokio::test]
async fn undecodable_bound_document_is_refused_not_defaulted() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/api/blackboard/entries")
            .header("content-type", "application/json")
            .header(
                DOCUMENT_HEADER_WIRE,
                axum::http::HeaderValue::from_bytes(b"doc-\xff\xfe")
                    .expect("opaque bytes are a legal header value"),
            )
            .body(Body::from(json!({ "text": "x" }).to_string()))
            .expect("static request must build"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a non-ASCII binding must be refused; body = {body}"
    );
}

/// BACKWARD COMPATIBILITY, pinned: no header → the process-global document,
/// exactly as before. The viewport, the WebSocket surface and every
/// existing REST client send no such header, so this is the path almost all
/// live traffic still takes. It is also the reason the fallback is NEVER
/// validated against the catalog: the default `DURABILITY_SESSION_ID` has
/// no registry row in a fresh fixture (and had none in production before
/// `ensure_default_document_registered` ran), so validating it would 404
/// the entire legacy surface.
#[tokio::test]
async fn absent_document_header_keeps_the_legacy_global_behaviour() {
    let state = make_test_state().await;
    let global = state.active_document.read().await.clone();
    assert_eq!(
        global,
        crate::durability::DURABILITY_SESSION_ID,
        "fixture must start on the pre-documents default"
    );

    let (status, body) = dispatch(&state, blackboard_post("legacy client", None)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an unbound write must behave exactly as before; body = {body}"
    );

    let snapshot = state.blackboard.document_snapshot(&global).await;
    assert_eq!(
        snapshot.lines.len(),
        1,
        "an unbound write must land in the process-global document"
    );
}

// =====================================================================
// AMBIENT VERIFICATION — the full soundness certificate is automatic on
// every mutating endpoint (not an opt-in `ground_truth` call).
//
// These gates pin the chokepoint contract: a mutating endpoint's DEFAULT
// response carries the FULL kernel certificate (`sound` + every cert
// dimension); a known-unsound result reports `sound=false` automatically
// (no `/truth` call); `?fast=1` / `"fast": true` returns ONLY the
// lightweight perception; and the auto-cert stays within a bounded
// (coarse-path) latency budget.
// =====================================================================

/// POST `/api/geometry` to create a `size × size × size` box. No
/// `Idempotency-Key`; `fast` (body flag) is threaded straight into the
/// payload so the same helper covers the default and opt-out paths.
fn create_box_post(size: f64, fast: bool) -> Request<Body> {
    let body = json!({
        "shape_type": "box",
        "parameters": { "width": size, "height": size, "depth": size },
        "fast": fast,
    });
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("static request must build")
}

/// The full set of cert dimensions every default response must surface — the
/// dimensions the shallow lightweight perception could NOT report.
const CERT_DIMENSIONS: &[&str] = &[
    "sound",
    "brep_valid",
    "watertight",
    "manifold",
    "self_intersection_free",
    "euler_characteristic",
    "construction_consistent",
    "labels_consistent",
    "tessellation_clean",
    "mesh_quality_clean",
];

/// GATE: a mutating endpoint's DEFAULT response embeds the FULL certificate —
/// `perception.sound` plus every cert dimension under `perception.cert` — with
/// NO `ground_truth` / `/truth` call. A box is sound, so `sound == true`.
#[tokio::test]
async fn create_geometry_default_response_carries_full_certificate() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, create_box_post(10.0, false)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "box create must return 200; body = {body}"
    );
    let perception = &body["perception"];
    assert!(
        perception.is_object(),
        "default response must embed a perception block; body = {body}"
    );
    // Top-level `sound` is the authoritative full verdict, present by default.
    assert_eq!(
        perception["sound"].as_bool(),
        Some(true),
        "a box is sound and the verdict must be reported automatically; \
         perception = {perception}"
    );
    let cert = &perception["cert"];
    assert!(
        cert.is_object(),
        "default response must attach the FULL certificate under `cert`; \
         perception = {perception}"
    );
    for dim in CERT_DIMENSIONS {
        assert!(
            cert.get(dim).is_some(),
            "cert must report dimension `{dim}` (the shallow perception cannot); \
             cert = {cert}"
        );
    }
    assert_eq!(
        cert["sound"].as_bool(),
        Some(true),
        "cert.sound must agree with the box being sound; cert = {cert}"
    );
    // The mesh-quality + tessellation breakdowns must be present (the dimensions
    // the automatic-but-shallow layer would miss entirely).
    assert!(
        cert["tessellation"].is_object() && cert["mesh_quality"].is_object(),
        "cert must carry the tessellation + mesh_quality breakdowns; cert = {cert}"
    );
}

/// GATE: `"fast": true` (the opt-OUT) returns ONLY the lightweight perception —
/// no `cert`, but the cheap structural facts (`open_edges`) are still present.
#[tokio::test]
async fn create_geometry_fast_flag_returns_only_lightweight_perception() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, create_box_post(10.0, true)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "box create must return 200; body = {body}"
    );
    let perception = &body["perception"];
    assert!(
        perception.is_object(),
        "fast path still embeds the lightweight perception; body = {body}"
    );
    assert!(
        perception.get("cert").is_none(),
        "`fast` must NOT run the full certificate; perception = {perception}"
    );
    // The display-mesh counts are still MEASURED on this path — under names
    // that say which mesh they were measured on, never under the certificate's
    // own `open_edges` key (which the seed used to fill with a fabricated 0).
    assert!(
        perception["display_mesh_open_edges"].is_u64()
            && perception["display_mesh_nonmanifold_edges"].is_u64(),
        "the lightweight perception must still report the measured display-mesh \
         counts; perception = {perception}"
    );
}

/// Keys that state a certificate verdict (or a count the certificate owns). A
/// response whose full certificate did not run must carry NONE of them — not
/// `sound: true` from B-Rep validity alone, not `open_edges: 0` for an edge
/// count nobody took.
const CERT_ONLY_KEYS: &[&str] = &[
    "sound",
    "valid",
    "watertight",
    "open_edges",
    "nonmanifold_edges",
    "manifold",
    "oriented",
    "self_intersection_free",
    "cert",
];

/// The shape a `fast: true` mutating response's perception block must have:
/// the B-Rep check it really ran, an explicit `certificate: "not_run"`
/// marker, a verdict that SAYS no soundness verdict was reached, and no key
/// from [`CERT_ONLY_KEYS`].
fn assert_perception_claims_no_uncomputed_verdict(perception: &Value) {
    for key in CERT_ONLY_KEYS {
        assert!(
            perception.get(*key).is_none(),
            "the full certificate did not run, so `{key}` must be absent (a \
             value there is a verdict or a count nobody computed); \
             perception = {perception}"
        );
    }
    assert_eq!(
        perception["certificate"].as_str(),
        Some("not_run"),
        "a response that skipped the certificate must say so; perception = {perception}"
    );
    assert_eq!(
        perception["brep_valid"].as_bool(),
        Some(true),
        "the B-Rep check DID run and must still be reported; perception = {perception}"
    );
    let verdict = perception["verdict"]
        .as_str()
        .expect("the not-run perception must still carry a verdict string");
    assert!(
        verdict.contains("certificate NOT run") && !verdict.starts_with("OK"),
        "the verdict must state that no soundness verdict was reached; verdict = {verdict:?}"
    );
    assert!(
        !verdict.contains("  "),
        "verdict text must not carry absorbed indentation; verdict = {verdict:?}"
    );
}

/// RED-first (audit 2026-09-03, Task 67): a `fast: true` CREATE response
/// never carries `"sound": true` (or any certificate-owned key) — the seed
/// used to write `sound`/`watertight` from B-Rep validity and `open_edges: 0`
/// without measuring, under the certificate's own field names.
#[tokio::test]
async fn fast_create_response_claims_no_verdict_it_did_not_compute() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, create_box_post(10.0, true)).await;
    assert_eq!(status, StatusCode::OK, "box create must 200; body = {body}");
    assert_perception_claims_no_uncomputed_verdict(&body["perception"]);
}

/// RED-first (Task 67): the same for a `fast: true` BOOLEAN — the exact call
/// `boolean_many` / `drill_pattern` made per step, whose embedded seed the MCP
/// per-step halt gate then read as a certified verdict.
#[tokio::test]
async fn fast_boolean_response_claims_no_verdict_it_did_not_compute() {
    let state = make_test_state().await;
    let (bs, bbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 20.0, "depth": 20.0, "height": 20.0}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");
    let box_uuid = bbody["object"]["id"].as_str().expect("box id").to_string();
    let (cs, cbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [0.0, 0.0, -30.0], "axis": [0.0, 0.0, 1.0],
                   "radius": 3.0, "height": 80.0, "fast": true}),
        ),
    )
    .await;
    assert_eq!(
        cs,
        StatusCode::OK,
        "cylinder create must 200; body = {cbody}"
    );
    assert_perception_claims_no_uncomputed_verdict(&cbody["perception"]);
    let cyl_uuid = cbody["object"]["id"].as_str().expect("cyl id").to_string();
    let (os, obody) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": box_uuid,
                   "object_b": cyl_uuid, "fast": true}),
        ),
    )
    .await;
    assert_eq!(os, StatusCode::OK, "boolean must 200; body = {obody}");
    assert_perception_claims_no_uncomputed_verdict(&obody["perception"]);
}

/// Seed a sound `size`-box solid whose linked CONSTRUCTION geometry has DRIFTED
/// far outside the solid (an orphaned sketch). The B-Rep stays valid, but the
/// full certificate's construction-consistency dimension flags it
/// `inconsistent → sound=false` — exactly the defect class the shallow
/// (B-Rep-only) perception cannot see. Returns `(uuid, solid_id)`.
///
/// `pub(crate)` because `unsound_base_gate_tests` needs the same fixture:
/// it is the one reproducible unsound base that is independent of every
/// operation under active repair, and it is reversible through a public
/// kernel seam (which is what lets that module prove the gate re-reads the
/// LIVE verdict).
pub(crate) async fn seed_box_with_drifted_construction(
    state: &AppState,
    size: f64,
) -> (Uuid, SolidId) {
    use geometry_engine::primitives::provenance::ConstructionGeometry;
    let solid_id;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        solid_id = {
            let mut builder = TopologyBuilder::new(model);
            match builder
                .create_box_3d(size, size, size)
                .expect("box primitive must build for positive size")
            {
                GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {:?}", other),
            }
        };
        // Construction geometry that sits ~1000 units away from the box — far
        // outside the consistency tolerance band, so the cert reports
        // `construction_consistent = inconsistent`.
        let far = Point3::new(1000.0, 1000.0, 1000.0);
        model.set_solid_construction(
            solid_id,
            ConstructionGeometry::new(far, vec![far, Point3::new(1001.0, 1000.0, 1000.0)]),
        );
    }
    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, solid_id);
    (uuid, solid_id)
}

/// GATE (the central one): a MUTATING endpoint reports `sound=false`
/// AUTOMATICALLY for a known-unsound result, with NO `ground_truth` / `/truth`
/// call — and specifically catches a defect the shallow perception MISSES
/// (the B-Rep is valid; only the full cert's construction-consistency dimension
/// fails). Exercised through `/api/geometry/transform`, one of the two outliers
/// this change closed (it previously emitted no verdict at all).
#[tokio::test]
async fn transform_outlier_reports_unsound_automatically_via_full_cert() {
    let state = make_test_state().await;
    let (uuid, _solid_id) = seed_box_with_drifted_construction(&state, 10.0).await;

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/transform")
        .header("content-type", "application/json")
        .body(Body::from(
            // `acknowledge_unsound` is REQUIRED here now: the server-side
            // unsound-base gate (`main.rs::refuse_unsound_base`) refuses a
            // mutation on a base whose live verdict is unsound, and this
            // fixture's whole point is that the base IS unsound. The flag is
            // the documented escape for knowingly proceeding, which is
            // exactly what this test does — it asserts what the mutation
            // REPORTS about a defective solid, not that the gate is absent.
            json!({
                "object": uuid.to_string(),
                "translation": [0.0, 0.0, 1.0],
                "acknowledge_unsound": true
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "transform must return 200; body = {body}"
    );
    let perception = &body["perception"];
    assert!(
        perception.is_object(),
        "transform (a previously verdict-less outlier) must now embed perception; \
         body = {body}"
    );
    // The FULL verdict is automatic and reports UNSOUND.
    assert_eq!(
        perception["sound"].as_bool(),
        Some(false),
        "a drifted-construction solid must report sound=false automatically; \
         perception = {perception}"
    );
    let cert = &perception["cert"];
    assert_eq!(
        cert["construction_consistent"].as_str(),
        Some("inconsistent"),
        "the full cert must flag the orphaned construction; cert = {cert}"
    );
    // The shallow B-Rep check would have called this SOUND — prove the cert
    // caught what the lightweight layer cannot.
    assert_eq!(
        cert["brep_valid"].as_bool(),
        Some(true),
        "the B-Rep itself is valid — only the FULL cert catches this defect; \
         cert = {cert}"
    );
}

/// GATE: the ambient GET `/api/agent/parts/{id}/perception` (the path MCP's
/// `perceive()` calls on every tool) returns the FULL certificate by default,
/// and `?fast=1` returns only the lightweight block. This is what surfaces the
/// full cert fields to MCP automatically.
#[tokio::test]
async fn part_perception_endpoint_full_by_default_lightweight_with_fast() {
    let state = make_test_state().await;
    let (_uuid, solid_id) = seed_box_with_drifted_construction(&state, 10.0).await;

    // Default → full cert, sound=false (the drifted construction).
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "perception GET must return 200; body = {body}"
    );
    assert!(
        body["cert"].is_object(),
        "default perception must attach the full cert; body = {body}"
    );
    assert_eq!(
        body["sound"].as_bool(),
        Some(false),
        "default perception must report the full (unsound) verdict; body = {body}"
    );

    // `?fast=1` → lightweight only, no cert.
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?fast=1"))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "fast perception GET must return 200; body = {body}"
    );
    assert!(
        body.get("cert").is_none(),
        "?fast=1 must NOT run the full certificate; body = {body}"
    );
    // The fast path reports the B-Rep check it ran under its own name and NO
    // `sound` key: B-Rep validity is not the soundness verdict (Task 67 — this
    // assertion used to pin `sound: true` on a box whose full certificate says
    // UNSOUND, the lie itself).
    assert!(
        body.get("sound").is_none(),
        "?fast=1 must not state a soundness verdict it did not compute; body = {body}"
    );
    assert_eq!(
        body["brep_valid"].as_bool(),
        Some(true),
        "fast path reports the B-Rep check it ran (valid box → true); body = {body}"
    );
    assert_eq!(
        body["certificate"].as_str(),
        Some("not_run"),
        "fast path must mark the certificate as not run; body = {body}"
    );
    // The same not-run contract as a `fast: true` mutating response: no key
    // the certificate owns — the export-mesh measurements travel under names
    // that say which mesh they were taken on.
    assert_perception_claims_no_uncomputed_verdict(&body);
    assert!(
        body["export_mesh_open_edges"].is_u64()
            && body["export_mesh_nonmanifold_edges"].is_u64()
            && body["export_mesh_watertight"].is_boolean(),
        "?fast=1 must still report its measured export-mesh facts; body = {body}"
    );
}

/// GATE: the auto-cert uses the COARSE / bounded path — `certify_solid`'s
/// internal coarse chords (manifold @ 0.1, self-intersection @ 0.5), never the
/// fine display scan — so the ambient default stays within a bounded latency
/// budget. We assert a generous ceiling (debug builds are slow): a fine-density
/// self-intersection scan on a real part would blow far past this. This is a
/// regression tripwire against accidentally wiring the default to a fine scan.
#[tokio::test]
async fn auto_cert_default_response_is_latency_bounded() {
    let state = make_test_state().await;
    let started = std::time::Instant::now();
    let (status, body) = dispatch(&state, create_box_post(10.0, false)).await;
    let elapsed = started.elapsed();
    assert_eq!(
        status,
        StatusCode::OK,
        "box create must return 200; body = {body}"
    );
    assert!(
        body["perception"]["cert"].is_object(),
        "the bounded default must still produce the full cert; body = {body}"
    );
    // 5s is a deliberately loose ceiling for a debug-build single-box certify;
    // the coarse path lands far under it. A fine-scan misconfiguration would
    // not.
    assert!(
        elapsed.as_secs() < 5,
        "auto-cert default response must be latency-bounded (coarse path); took {elapsed:?}"
    );
}

/// PERF GUARD: the ambient full certificate stays within a bounded latency on a
/// LARGE part (≥20k display triangles from the default tessellation — a sphere of
/// radius 300 hits the `max_segments=100` cap and produces ~20k triangles).
///
/// This proves the cert's internal tessellation uses the COARSE path (chord 0.5
/// for self-intersection, chord 0.1 for manifold) and never regresses to a
/// fine-scan that would blow far past this ceiling on a part of this size.
///
/// The triangle count is verified from `stats.triangle_count` so the test is
/// non-vacuous: if the sphere produces fewer than 20 000 display triangles the
/// assertion fails, revealing a tessellation-parameter regression, not a
/// cert-performance pass.
#[tokio::test]
async fn ambient_cert_large_sphere_stays_within_latency_bound() {
    let state = make_test_state().await;

    let body_json = json!({
        "shape_type": "sphere",
        "parameters": { "radius": 300.0 },
        // default (no "fast") → full ambient cert
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry")
        .header("content-type", "application/json")
        .body(Body::from(body_json.to_string()))
        .expect("static sphere request must build");

    let started = std::time::Instant::now();
    let (status, body) = dispatch(&state, request).await;
    let elapsed = started.elapsed();

    assert_eq!(
        status,
        StatusCode::OK,
        "sphere create must return 200; body = {body}"
    );
    // Full cert must be present in the default response (no fast flag).
    assert!(
        body["perception"]["cert"].is_object(),
        "default ambient cert must be present even for a large sphere; body = {body}"
    );
    assert_eq!(
        body["perception"]["cert"]["sound"].as_bool(),
        Some(true),
        "a sphere is sound; body = {body}"
    );
    // Verify the part is genuinely large: the display mesh must have ≥19 000
    // triangles. With max_segments=100, a sphere produces exactly
    // 2 * 100 * 99 = 19 800 triangles — the `max_segments` cap. If this fails
    // the sphere was tessellated too coarsely and the perf guard would be vacuous.
    let triangle_count = body["stats"]["triangle_count"].as_u64().unwrap_or(0);
    assert!(
        triangle_count >= 19_000,
        "sphere radius 300 must produce ≥19 000 display triangles (max_segments=100 cap → 19 800); \
         got {triangle_count}"
    );
    // 10 s is a generous ceiling for a debug-build sphere certify using the coarse
    // internal path. A fine-scan regression on a 20k-tri part would exceed this
    // ceiling by orders of magnitude.
    assert!(
        elapsed.as_secs() < 10,
        "ambient cert on a large sphere must stay within the coarse-path budget; \
         took {elapsed:?}"
    );
}

/// DOGFOOD (dogfood-findings-primitive-placement-2026-07-09, Finding 2):
/// `POST /api/geometry` with `shape_type:"sphere"` and a top-level `position`
/// must build the sphere at that position IN THE KERNEL (world-absolute mesh),
/// not at the origin with `position` echoed only as a display transform.
///
/// RED before the fix: the `sphere` match arm hardcodes `Point3::new(0,0,0)`,
/// so the mesh centres on x≈0 and `object.position` echoes `[10,0,0]` — the
/// kernel solid, booleans, and `placement()` all see it at the origin.
/// GREEN after: mesh centres on x≈10 and `object.position` is `[0,0,0]`
/// (matching the dedicated `/api/geometry/cylinder` convention).
#[tokio::test]
async fn sphere_honors_position_center() {
    let state = make_test_state().await;

    let body_json = json!({
        "shape_type": "sphere",
        "parameters": { "radius": 2.0 },
        "position": [10.0, 0.0, 0.0],
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry")
        .header("content-type", "application/json")
        .body(Body::from(body_json.to_string()))
        .expect("sphere-with-position request must build");

    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "sphere create must be 200; body={body}"
    );

    // Mesh bbox centre in x — the sphere (r=2) must span x∈[8,12], centred on 10.
    let verts = body["object"]["mesh"]["vertices"]
        .as_array()
        .expect("mesh vertices array present");
    assert!(
        !verts.is_empty(),
        "sphere must tessellate to a non-empty mesh"
    );
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    for chunk in verts.chunks(3) {
        let x = chunk[0].as_f64().expect("vertex x is a number");
        min_x = min_x.min(x);
        max_x = max_x.max(x);
    }
    let center_x = 0.5 * (min_x + max_x);
    assert!(
        (8.0..=12.0).contains(&center_x),
        "sphere built at position [10,0,0] must have its mesh centred on x≈10 \
         (kernel-absolute); got center_x={center_x} (min={min_x}, max={max_x})"
    );

    // Display transform must be zero — the mesh is world-absolute, so echoing
    // `position` too would double-offset the sphere in the viewport.
    let pos = body["object"]["position"]
        .as_array()
        .expect("object.position present");
    let dx = pos[0].as_f64().unwrap_or(f64::NAN);
    assert_eq!(
        dx, 0.0,
        "sphere mesh is kernel-absolute at [10,0,0]; display position.x must be 0 \
         to avoid a double offset, got {dx}"
    );
}

// =====================================================================
// Task 9 — dual-eye reconcile surfaced on the perception endpoint
// =====================================================================

/// GATE (Task 9 RED→GREEN): `GET /api/agent/parts/{id}/perception` surfaces the
/// dual-eye reconcile report by default when a completed report is cached for the
/// current solid state. (`?full=1` is now a backward-compat no-op alias — the
/// reconcile is surfaced on the DEFAULT path since the ambient-cert change.)
///
/// Fingerprint reproducibility proof: the test computes `fp` from the SAME
/// four fields the write path uses in `certified_response` / `perception_fingerprint`
/// and inserts a `ReconcileReport { status: Clean }` at `(solid_id, fp)`.
/// The handler must hash identically — any divergence makes the lookup miss and
/// returns `"pending"`, failing the assertion.
#[tokio::test]
async fn perception_surfaces_reconcile_when_cached() {
    use geometry_engine::math::Tolerance;
    use geometry_engine::perception::reconcile::{Coverage, ReconcileReport, ReconcileStatus};
    use geometry_engine::primitives::validation::{validate_solid_scoped, ValidationLevel};

    let state = make_test_state().await;

    // Build a 2×3×4 box directly in the kernel.
    let solid_id: SolidId;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        let mut builder = TopologyBuilder::new(model);
        // allow-expect-in-tests = true (clippy.toml): invariant holds for
        // positive finite dimensions.
        let geom_id = builder
            .create_box_3d(2.0, 3.0, 4.0)
            .expect("box primitive must build for positive finite dimensions");
        solid_id = match geom_id {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid from create_box_3d, got {:?}", other),
        };
    }

    // Compute the fingerprint identically to the write path (certified_response
    // in main.rs), then insert a Clean report into the cache at that key.
    let fp: u64;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        let brep_valid = validate_solid_scoped(
            model,
            solid_id,
            Tolerance::default(),
            ValidationLevel::Standard,
        )
        .is_valid;
        let face_count = model.solid_outer_face_count(solid_id).unwrap_or(0) as u64;
        let volume = model.calculate_solid_volume(solid_id).unwrap_or(0.0);
        fp = crate::perception_fingerprint(solid_id, brep_valid, face_count, volume);
    }

    let report = ReconcileReport {
        solid_id,
        cert_fingerprint: fp,
        status: ReconcileStatus::Clean,
        discrepancies: vec![],
        coverage: Coverage {
            seen: vec![],
            unseen: vec![],
            total: 0,
        },
        viewpoints: 0,
        duration_ms: 0,
    };
    state
        .reconcile_cache
        .insert((solid_id, fp), std::sync::Arc::new(report));

    // Drive the full perception handler — the handler must reproduce the same fp
    // and find the cached report.
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?full=1"))
        .body(Body::empty())
        .expect("static perception request must build");
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "perception?full=1 must return 200; body = {body}"
    );
    assert_eq!(
        body["reconcile"]["status"], "Clean",
        "reconcile status must be `Clean` when a Clean report is cached at the \
         current (solid_id, fingerprint); body = {body}"
    );
}

/// PERF GUARD (Task 11): a mutating op MUST return before the async
/// 14-viewpoint dual-eye reconcile completes.
///
/// How the "teeth" work: if `certified_response` ran the reconcile
/// SYNCHRONOUSLY — the regression that froze the backend — it would block
/// until all 14 Fibonacci-sphere renders completed and cache the Clean report
/// BEFORE returning the HTTP 200. The immediately-following GET would then find
/// `reconcile.status = "Clean"`, not `"pending"`. The ONLY path to `"pending"`
/// is for the async `spawn_blocking` task to still be running when this GET
/// arrives, which requires the mutating op to have returned WITHOUT blocking on
/// the heavy render tier.
///
/// Reliability: 14 multi-viewpoint renders (tessellation + face-id scan per
/// viewpoint, plus a diagnostic render) cannot complete in the microseconds
/// between two in-process HTTP dispatches. The test is deterministic — no
/// sleep, no yield between the two calls — and the async task is provably
/// slower than two sequential `dispatch()` invocations.
#[tokio::test]
async fn mutating_op_returns_before_reconcile_completes() {
    let state = make_test_state().await;

    // POST the lightest mutating op: create a 1×1×1 box.
    // `certified_response` runs synchronously (cheap), then fires off
    // `reconcile_task::spawn_reconcile` as a background `spawn_blocking` task.
    let (status, body) = dispatch(&state, create_box_post(1.0, false)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "box create must return 200 before the reconcile completes; body = {body}"
    );

    // Extract the kernel solid_id — the perception endpoint URL uses it directly.
    let solid_id = body["solid_id"]
        .as_u64()
        .expect("create-box response must carry solid_id as a JSON number");

    // IMMEDIATELY query the dual-eye tier — no sleep, no explicit yield.
    // Between these two calls the async reconcile task cannot have finished:
    // 14 renders take measurably more time than two in-process HTTP dispatches.
    // The reconcile cache must still be empty, so the handler returns "pending".
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?full=1"))
        .body(Body::empty())
        .expect("static perception request must build");
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "perception?full=1 must return 200; body = {body}"
    );
    // This assertion is ONLY satisfiable when the op returned before the
    // reconcile completed (async, off the hot path). A synchronous
    // (freezing) implementation would populate the cache during the
    // first dispatch and return "Clean" here instead of "pending".
    assert_eq!(
        body["reconcile"]["status"], "pending",
        "reconcile must be `pending` — the 14-viewpoint async task cannot have \
         completed before this GET arrived; a synchronous impl would return `Clean`. \
         body = {body}"
    );
}

/// GATE (Task 9): `GET /api/agent/parts/{id}/perception?full=1` returns
/// `{"status":"pending"}` for `reconcile` when no report is cached for the
/// current solid state — the worker has not yet completed.
#[tokio::test]
async fn perception_returns_pending_when_not_cached() {
    let state = make_test_state().await;

    let solid_id: SolidId;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        let mut builder = TopologyBuilder::new(model);
        // allow-expect-in-tests = true (clippy.toml).
        let geom_id = builder
            .create_box_3d(1.0, 1.0, 1.0)
            .expect("box primitive must build for positive finite dimensions");
        solid_id = match geom_id {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid from create_box_3d, got {:?}", other),
        };
    }
    // No entry inserted into reconcile_cache — the async worker hasn't run yet.

    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?full=1"))
        .body(Body::empty())
        .expect("static perception request must build");
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "perception?full=1 must return 200; body = {body}"
    );
    assert_eq!(
        body["reconcile"]["status"], "pending",
        "reconcile must be `pending` when no report is cached; body = {body}"
    );
}

// =====================================================================
// POST /api/agent/measure — interactive measurement
// =====================================================================

/// Locate the face whose outward plane normal most closely aligns with
/// `target` in the given solid. Used to find the top, bottom, and side
/// faces of a box for measurement tests.
fn find_plane_face_near(model: &BRepModel, solid_id: SolidId, target: Vector3) -> Option<u32> {
    use geometry_engine::primitives::surface::Plane;

    let solid = model.solids.get(solid_id)?;
    let shell = model.shells.get(solid.outer_shell)?;
    let mut best: Option<(f64, u32)> = None;
    for &fid in &shell.faces {
        let face = model.faces.get(fid)?;
        let surf = model.surfaces.get(face.surface_id)?;
        if let Some(pln) = surf.as_any().downcast_ref::<Plane>() {
            let n = pln.normal.normalize().unwrap_or(Vector3::Z) * face.orientation.sign();
            let d = n.dot(&target);
            if best.map_or(true, |(prev, _)| d > prev) {
                best = Some((d, fid));
            }
        }
    }
    Some(best?.1)
}

/// Locate the first cylindrical face in the given solid.
fn find_cyl_face(model: &BRepModel, solid_id: SolidId) -> Option<u32> {
    use geometry_engine::primitives::surface::Cylinder;

    let solid = model.solids.get(solid_id)?;
    let shell = model.shells.get(solid.outer_shell)?;
    for &fid in &shell.faces {
        let face = model.faces.get(fid)?;
        let surf = model.surfaces.get(face.surface_id)?;
        if surf.as_any().downcast_ref::<Cylinder>().is_some() {
            return Some(fid);
        }
    }
    None
}

/// Seed a box of given dimensions into the model and return
/// `(solid_id, top_face_id, bottom_face_id)` — the ±Z faces.
async fn seed_box_for_measure(state: &AppState, x: f64, y: f64, z: f64) -> (SolidId, u32, u32) {
    let solid_id;
    let top_fid;
    let bot_fid;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        let mut builder = TopologyBuilder::new(model);
        let geom_id = builder
            .create_box_3d(x, y, z)
            .expect("box primitive must build");
        solid_id = match geom_id {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        top_fid =
            find_plane_face_near(model, solid_id, Vector3::Z).expect("box must have a +Z face");
        bot_fid = find_plane_face_near(model, solid_id, Vector3::new(0.0, 0.0, -1.0))
            .expect("box must have a −Z face");
    }
    (solid_id, top_fid, bot_fid)
}

/// Seed a cylinder into the model and return
/// `(solid_id, cyl_face_id)`.
async fn seed_cyl_for_measure(state: &AppState, radius: f64, height: f64) -> (SolidId, u32) {
    let solid_id;
    let cyl_fid;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        let mut builder = TopologyBuilder::new(model);
        let geom_id = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, radius, height)
            .expect("cylinder primitive must build");
        solid_id = match geom_id {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        cyl_fid = find_cyl_face(model, solid_id).expect("cylinder must expose a cylindrical face");
    }
    (solid_id, cyl_fid)
}

fn measure_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/agent/measure")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static measure request must build")
}

// ── RED first: route must exist (missing route would give 404 on a
// well-formed body — this is the baseline this harness was written against
// before the route was wired).

/// A well-formed measure request for two parallel box faces must return
/// 200 with `kind = "distance"` and `relation = "plane_plane"`.  This
/// pins the full round-trip: URL routing, `Json` extractor, write-lock
/// acquisition, kernel dispatch, and wire-shape serialization.
#[tokio::test]
async fn measure_parallel_box_faces_returns_plane_plane_distance() {
    let state = make_test_state().await;
    let (solid_id, top_fid, bot_fid) = seed_box_for_measure(&state, 40.0, 40.0, 10.0).await;

    let request = measure_post(json!({
        "a": { "part_id": solid_id, "kind": "face", "id": top_fid },
        "b": { "part_id": solid_id, "kind": "face", "id": bot_fid },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "parallel faces must resolve as 200; body = {body}"
    );
    assert_eq!(
        body["kind"], "distance",
        "plane‖plane must produce kind=distance; body = {body}"
    );
    assert_eq!(
        body["relation"], "plane_plane",
        "parallel planes must carry relation=plane_plane; body = {body}"
    );
    let value = body["value"].as_f64().expect("value must be a JSON number");
    assert!(
        (value - 10.0).abs() < 1e-9,
        "40×40×10 box top-bottom distance must be 10 mm; got {value}"
    );
    assert_eq!(body["unit"], "mm", "distance must be in mm; body = {body}");
    assert!(
        body["pid"].is_null(),
        "pid must always be null for interactive measurements; body = {body}"
    );
}

/// A single cylindrical face must return 200 with `kind = "diameter"`.
/// Pins the single-face measurement path through the router.
#[tokio::test]
async fn measure_single_cylinder_face_returns_diameter() {
    let state = make_test_state().await;
    let (solid_id, cyl_fid) = seed_cyl_for_measure(&state, 5.0, 20.0).await;

    let request = measure_post(json!({
        "a": { "part_id": solid_id, "kind": "face", "id": cyl_fid },
        "b": null,
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "single cylinder face must resolve as 200; body = {body}"
    );
    assert_eq!(
        body["kind"], "diameter",
        "single cylinder face must produce kind=diameter; body = {body}"
    );
    let value = body["value"].as_f64().expect("value must be a JSON number");
    assert!(
        (value - 10.0).abs() < 1e-9,
        "radius=5 → diameter must be 10 mm; got {value}"
    );
    assert_eq!(body["unit"], "mm", "diameter must be in mm; body = {body}");
}

/// A non-existent solid id must return 404 with `error = "not_found"`.
/// Pins the error-mapping branch for `MeasureError::NotFound`.
#[tokio::test]
async fn measure_unknown_solid_returns_404() {
    let state = make_test_state().await;

    let request = measure_post(json!({
        "a": { "part_id": 999_999u32, "kind": "face", "id": 0u32 },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "unknown solid must return 404; body = {body}"
    );
    assert_eq!(
        body["error"], "not_found",
        "404 must carry error=not_found; body = {body}"
    );
    assert!(
        body["reason"].as_str().is_some_and(|r| !r.is_empty()),
        "404 must carry a non-empty reason; body = {body}"
    );
}

/// An unknown subject kind (e.g. "edge" — not yet supported) must reject
/// cleanly with 422, never panic. Pins the request-validation branch no
/// other integration test drives.
#[tokio::test]
async fn measure_unknown_kind_returns_422() {
    let state = make_test_state().await;

    let request = measure_post(json!({
        "a": { "part_id": 0u32, "kind": "edge", "id": 0u32 },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown kind must 422; body = {body}"
    );
    assert_eq!(
        body["error"], "unsupported_measure",
        "422 must carry error=unsupported_measure; body = {body}"
    );
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|r| r.contains("edge") || r.contains("kind")),
        "reason names the unsupported kind; body = {body}"
    );
}

/// An unsupported measure (skew-axis cylinder pair) must return 422
/// with `error = "unsupported_measure"` and the kernel's verbatim reason.
/// Pins the 422 wire shape end-to-end through the router.
#[tokio::test]
async fn measure_skew_cylinders_returns_422_with_reason() {
    let state = make_test_state().await;

    // Two cylinders with perpendicular axes — guaranteed Unsupported from kernel.
    let solid_z;
    let cyl_fid_z;
    let solid_x;
    let cyl_fid_x;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        let mut builder = TopologyBuilder::new(model);
        let gz = builder
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 4.0, 20.0)
            .expect("cyl Z must build");
        solid_z = match gz {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        cyl_fid_z = find_cyl_face(model, solid_z).expect("cyl Z must have a cyl face");

        let mut builder_x = TopologyBuilder::new(model);
        let gx = builder_x
            .create_cylinder_3d(Point3::new(0.0, 10.0, 0.0), Vector3::X, 4.0, 20.0)
            .expect("cyl X must build");
        solid_x = match gx {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid, got {:?}", other),
        };
        cyl_fid_x = find_cyl_face(model, solid_x).expect("cyl X must have a cyl face");
    }

    let request = measure_post(json!({
        "a": { "part_id": solid_z, "kind": "face", "id": cyl_fid_z },
        "b": { "part_id": solid_x, "kind": "face", "id": cyl_fid_x },
    }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "skew-axis cylinders must return 422; body = {body}"
    );
    assert_eq!(
        body["error"], "unsupported_measure",
        "422 must carry error=unsupported_measure; body = {body}"
    );
    let reason = body["reason"].as_str().expect("reason must be a string");
    assert!(!reason.is_empty(), "422 reason must not be empty");
}

/// `map_measure_result` pure-function unit test: Distance result maps
/// to the expected wire shape without touching the router or the kernel.
#[test]
fn map_measure_result_distance_wire_shape() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Distance {
        value: 10.0,
        anchor: [0.0, 0.0, 5.0],
        direction: [0.0, 0.0, 1.0],
        kind: "plane_plane",
    };
    let wire: MeasureResponse =
        map_measure_result(result, 1u32, Some(2u32), LengthUnit::Millimetre);
    assert_eq!(wire.kind, "distance");
    assert_eq!(wire.relation.as_deref(), Some("plane_plane"));
    assert!((wire.value - 10.0).abs() < 1e-12);
    assert_eq!(wire.unit, "mm");
    assert!(
        wire.label.contains("10.00"),
        "label must contain '10.00'; got {:?}",
        wire.label
    );
    assert_eq!(wire.entities, vec![1u32, 2u32]);
    assert!(wire.pid.is_none());
}

/// `map_measure_result` pure-function unit test: Angle result maps
/// to `kind="angle"`, `unit="deg"`, `∠` prefix in label.
#[test]
fn map_measure_result_angle_wire_shape() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Angle {
        degrees: 90.0,
        anchor: [0.0, 0.0, 0.0],
    };
    let wire: MeasureResponse =
        map_measure_result(result, 3u32, Some(4u32), LengthUnit::Millimetre);
    assert_eq!(wire.kind, "angle");
    assert!(wire.relation.is_none());
    assert!((wire.value - 90.0).abs() < 1e-12);
    assert_eq!(wire.unit, "deg");
    assert!(
        wire.label.contains("90.0"),
        "angle label must contain the value; got {:?}",
        wire.label
    );
    // Prefix/suffix pinned: dropping the angle glyph or the degree sign is
    // a regression the value-substring check above cannot see.
    assert!(
        wire.label.starts_with('\u{2220}'),
        "angle label must start with the angle glyph; got {:?}",
        wire.label
    );
    assert!(
        wire.label.contains('\u{00b0}'),
        "angle label must carry the degree sign; got {:?}",
        wire.label
    );
    assert!(wire.pid.is_none());
}

/// `map_measure_result` pure-function unit test: Diameter result maps
/// to `kind="diameter"` and label starts with `Ø`.
#[test]
fn map_measure_result_diameter_wire_shape() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Diameter {
        value: 8.0,
        anchor: [0.0, 0.0, 0.0],
        axis: [0.0, 0.0, 1.0],
    };
    let wire: MeasureResponse = map_measure_result(result, 5u32, None, LengthUnit::Millimetre);
    assert_eq!(wire.kind, "diameter");
    assert_eq!(wire.unit, "mm");
    // The Ø prefix is U+00D8.
    assert!(
        wire.label.starts_with('\u{00d8}'),
        "diameter label must start with Ø; got {:?}",
        wire.label
    );
    assert!(
        wire.label.contains("8.00"),
        "diameter label must contain '8.00'; got {:?}",
        wire.label
    );
    assert_eq!(wire.entities, vec![5u32]);
    assert!(wire.pid.is_none());
}

/// `map_measure_result` pure-function unit test: FaceInfo result maps
/// to `kind="face_info"` and label uses `A ` prefix.
#[test]
fn map_measure_result_face_info_wire_shape() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::FaceInfo {
        area: 100.0,
        normal: Some([0.0, 0.0, 1.0]),
        anchor: [0.0, 0.0, 0.0],
    };
    let wire: MeasureResponse = map_measure_result(result, 7u32, None, LengthUnit::Millimetre);
    assert_eq!(wire.kind, "face_info");
    // Areas are mm² on the wire — "mm" for an area was the M-3 dishonesty
    // this assertion previously pinned.
    assert_eq!(wire.unit, "mm\u{00b2}");
    assert!(
        wire.label.starts_with("A "),
        "face_info label must start with 'A '; got {:?}",
        wire.label
    );
    assert!(
        wire.label.contains("100.0"),
        "face_info label must contain '100.0'; got {:?}",
        wire.label
    );
    assert!(wire.pid.is_none());
}

// ─── Document units endpoint ──────────────────────────────────────────────────

fn units_get() -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri("/api/document/units")
        .body(Body::empty())
        .expect("GET /api/document/units must build")
}

fn units_patch(token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::PATCH)
        .uri("/api/document/units")
        .header("content-type", "application/json")
        .body(Body::from(format!("{{\"unit\":\"{}\"}}", token)))
        .expect("PATCH /api/document/units must build")
}

/// `GET /api/document/units` must return 200 with `{"unit":"mm"}` on a
/// freshly-initialised model (the kernel default is Millimetre).
#[tokio::test]
async fn document_units_get_default_is_mm() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, units_get()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "GET /api/document/units must be 200; body = {body}"
    );
    assert_eq!(
        body["unit"].as_str(),
        Some("mm"),
        "default unit must be mm; body = {body}"
    );
}

/// Round-trip: PATCH to \"in\", then GET confirms it.
#[tokio::test]
async fn document_units_patch_round_trip() {
    let state = make_test_state().await;

    // PATCH to inches.
    let (status, body) = dispatch(&state, units_patch("in")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "PATCH /api/document/units with 'in' must succeed; body = {body}"
    );
    assert_eq!(
        body["unit"].as_str(),
        Some("in"),
        "PATCH response must echo the new unit; body = {body}"
    );

    // GET must reflect the change.
    let (status, body) = dispatch(&state, units_get()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["unit"].as_str(),
        Some("in"),
        "GET after PATCH must return the new unit; body = {body}"
    );
}

/// PATCH with an unknown token must return 400 with `error = "invalid_unit"`.
#[tokio::test]
async fn document_units_patch_unknown_token_returns_400() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, units_patch("parsecs")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unknown unit token must give 400; body = {body}"
    );
    assert_eq!(
        body["error"].as_str(),
        Some("invalid_unit"),
        "400 must carry error=invalid_unit; body = {body}"
    );
    // The `reason` must mention the valid tokens.
    let reason = body["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("mm") || reason.contains("in"),
        "reason must list valid tokens; got {:?}",
        reason
    );
}

// ─── Document registry rename (PATCH /api/documents/{id}) ────────────────────
//
// `documents::rename_document` (documents.rs) had a live route
// (`axum::routing::patch(documents::rename_document)`, main.rs) but no test
// coverage at all — every other documents.rs handler (create/list/open/
// delete) is in the same boat except for the incidental list assertion in
// the .ros-import tests. This closes the gap for rename specifically (the
// handler this task's MCP + frontend edits both newly expose to callers).

fn json_patch(uri: &str, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::PATCH)
        .uri(uri.to_string())
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// PATCH renames the catalog row and echoes the `DocumentView`; a
/// follow-up GET /api/documents proves the change actually persisted,
/// not just that the response claimed it did.
#[tokio::test]
async fn document_rename_updates_catalog_name_and_persists() {
    let state = make_test_state().await;

    let (cstatus, cbody) = dispatch(
        &state,
        json_post("/api/documents", json!({ "name": "Alpha" })),
    )
    .await;
    assert_eq!(cstatus, StatusCode::OK, "create must 200; body = {cbody}");
    let id = cbody["id"]
        .as_str()
        .expect("create response carries the new document's id")
        .to_string();
    assert_eq!(cbody["name"].as_str(), Some("Alpha"));

    let (status, body) = dispatch(
        &state,
        json_patch(&format!("/api/documents/{id}"), json!({ "name": "Beta" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rename must 200; body = {body}");
    assert_eq!(
        body["id"].as_str(),
        Some(id.as_str()),
        "rename must echo the SAME id — a rename is not a re-registration; body = {body}"
    );
    assert_eq!(
        body["name"].as_str(),
        Some("Beta"),
        "rename response must carry the new name; body = {body}"
    );

    let (lstatus, lbody) = dispatch(&state, json_get("/api/documents")).await;
    assert_eq!(lstatus, StatusCode::OK, "list must 200; body = {lbody}");
    let entry = lbody
        .as_array()
        .expect("documents list is an array")
        .iter()
        .find(|d| d["id"].as_str() == Some(id.as_str()))
        .cloned()
        .expect("the renamed document must still be listed");
    assert_eq!(
        entry["name"].as_str(),
        Some("Beta"),
        "the rename must have persisted to the registry, not just the response; list = {lbody}"
    );
}

/// PATCH on an id that was never registered must refuse with the same
/// 404 `document_not_found` every other documents.rs route uses — never a
/// silent 200 that fabricates a rename of nothing.
#[tokio::test]
async fn document_rename_unknown_id_returns_404() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_patch("/api/documents/does-not-exist", json!({ "name": "Beta" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "unknown document id must 404; body = {body}"
    );
    assert_eq!(
        body["error_code"].as_str(),
        Some("document_not_found"),
        "404 must carry error_code=document_not_found; body = {body}"
    );
}

/// An empty (or whitespace-only) name is refused with a typed 400, not
/// silently trimmed to an empty display name — `validate_name` in
/// documents.rs rejects it before the registry write happens.
#[tokio::test]
async fn document_rename_empty_name_returns_400() {
    let state = make_test_state().await;
    let (cstatus, cbody) = dispatch(
        &state,
        json_post("/api/documents", json!({ "name": "Alpha" })),
    )
    .await;
    assert_eq!(cstatus, StatusCode::OK, "create must 200; body = {cbody}");
    let id = cbody["id"]
        .as_str()
        .expect("create returns an id")
        .to_string();

    let (status, body) = dispatch(
        &state,
        json_patch(&format!("/api/documents/{id}"), json!({ "name": "   " })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "whitespace-only name must 400; body = {body}"
    );
    assert_eq!(
        body["error_code"].as_str(),
        Some("invalid_parameter"),
        "400 must carry error_code=invalid_parameter; body = {body}"
    );

    // And the name must NOT have changed.
    let (_lstatus, lbody) = dispatch(&state, json_get("/api/documents")).await;
    let entry = lbody
        .as_array()
        .expect("documents list is an array")
        .iter()
        .find(|d| d["id"].as_str() == Some(id.as_str()))
        .cloned()
        .expect("the document must still be listed");
    assert_eq!(
        entry["name"].as_str(),
        Some("Alpha"),
        "a refused rename must leave the original name untouched; list = {lbody}"
    );
}

// ─── Measure formatting in non-default unit ───────────────────────────────────

/// Setting document_unit to Inch then measuring a 10 mm gap should produce
/// a label containing "0.394" (10 / 25.4 = 0.3937… → 3 dp = "0.394in").
///
/// This pins the full round-trip:
/// PATCH /api/document/units → POST /api/agent/measure → label in inches.
#[tokio::test]
async fn measure_label_in_inches_after_unit_switch() {
    // 10 mm gap between two flat faces.
    let state = make_test_state().await;

    // Seed two parallel planar faces 10 mm apart.
    let (solid_id, top_fid, bot_fid) = seed_box_for_measure(&state, 40.0, 40.0, 10.0).await;

    // Switch to inches.
    let (status, _) = dispatch(&state, units_patch("in")).await;
    assert_eq!(status, StatusCode::OK, "PATCH to 'in' must succeed");

    // Measure the 10 mm gap.
    let request = measure_post(json!({
        "a": { "part_id": solid_id, "kind": "face", "id": top_fid },
        "b": { "part_id": solid_id, "kind": "face", "id": bot_fid },
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "measure must succeed; body = {body}"
    );

    assert_eq!(body["unit"].as_str(), Some("in"), "unit field must be 'in'");
    let label = body["label"].as_str().unwrap_or("");
    assert!(
        label.contains("0.394"),
        "10 mm in inches must contain '0.394'; label = {:?}",
        label
    );
    assert!(
        label.ends_with("in"),
        "label must end with 'in'; label = {:?}",
        label
    );
}

// ─── map_measure_result unit-format tests ────────────────────────────────────

/// Distance in inches: 25.4 mm should format as "1.000in".
#[test]
fn map_measure_result_distance_in_inches() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Distance {
        value: 25.4,
        anchor: [0.0, 0.0, 0.0],
        direction: [0.0, 0.0, 1.0],
        kind: "plane_plane",
    };
    let wire: MeasureResponse = map_measure_result(result, 1u32, None, LengthUnit::Inch);
    assert_eq!(wire.unit, "in");
    assert_eq!(wire.label, "1.000in", "25.4 mm must label as '1.000in'");
}

/// Diameter in inches: Ø prefix + formatted length.
#[test]
fn map_measure_result_diameter_in_inches() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Diameter {
        value: 25.4,
        anchor: [0.0, 0.0, 0.0],
        axis: [0.0, 0.0, 1.0],
    };
    let wire: MeasureResponse = map_measure_result(result, 2u32, None, LengthUnit::Inch);
    assert_eq!(wire.unit, "in");
    assert!(
        wire.label.starts_with('\u{00d8}'),
        "diameter label must start with Ø; got {:?}",
        wire.label
    );
    assert!(
        wire.label.contains("1.000in"),
        "diameter label must contain '1.000in'; got {:?}",
        wire.label
    );
}

/// Area in inches: "A " prefix + formatted area.
#[test]
fn map_measure_result_face_info_in_inches() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    // 1 in² = 645.16 mm².
    let area_mm2 = 25.4 * 25.4;
    let result = MeasureResult::FaceInfo {
        area: area_mm2,
        normal: Some([0.0, 0.0, 1.0]),
        anchor: [0.0, 0.0, 0.0],
    };
    let wire: MeasureResponse = map_measure_result(result, 3u32, None, LengthUnit::Inch);
    assert_eq!(wire.unit, "in²");
    assert!(
        wire.label.starts_with("A "),
        "face_info label must start with 'A '; got {:?}",
        wire.label
    );
    assert!(
        wire.label.contains("1.000in²"),
        "1 in² area must label as 'A 1.000in²'; got {:?}",
        wire.label
    );
}

/// Angle results are always "deg" regardless of document unit.
#[test]
fn map_measure_result_angle_unit_is_always_deg() {
    use crate::handlers::agent::{map_measure_result, MeasureResponse};
    use geometry_engine::queries::MeasureResult;
    use geometry_engine::units::LengthUnit;

    let result = MeasureResult::Angle {
        degrees: 45.0,
        anchor: [0.0, 0.0, 0.0],
    };
    let wire: MeasureResponse = map_measure_result(result, 4u32, None, LengthUnit::Foot);
    assert_eq!(wire.unit, "deg", "angle unit must always be 'deg'");
}

// ─── Drawing title-block note per unit ───────────────────────────────────────

/// Building a standard drawing with document_unit = Inch must produce SVG that
/// contains "ALL DIMENSIONS IN INCHES UNLESS OTHERWISE STATED."
#[test]
fn drawing_title_block_note_in_inches() {
    use geometry_engine::drawing::{render_drawing_svg, standard_drawing_auto};
    use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
    use geometry_engine::units::LengthUnit;

    let mut model = BRepModel::new();
    // Set document unit to Inch before building the drawing.
    model.set_document_unit(LengthUnit::Inch);

    let sid = {
        let mut b = TopologyBuilder::new(&mut model);
        match b.create_box_3d(40.0, 40.0, 10.0).expect("box must build") {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid; got {:?}", other),
        }
    };

    let drawing = standard_drawing_auto(&model, sid, uuid::Uuid::nil())
        .expect("standard_drawing_auto must succeed");
    let svg = render_drawing_svg(&drawing);

    // The notes as read: a long one is broken over lines beside the title block.
    let notes = svg
        .split("<text class=\"notes-strip\"")
        .skip(1)
        .filter_map(|t| t.split_once('>')?.1.split_once('<'))
        .map(|(line, _)| line)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        notes.contains("ALL DIMENSIONS IN INCHES UNLESS OTHERWISE STATED."),
        "SVG must contain the INCHES unit note: {notes}"
    );
}

// =====================================================================
// Tests — GD&T Task 3 router integration (Spec C)
// =====================================================================
//
// Seed: a plate (box 100×60×20, z ∈ [-10, +10]) whose faces carry
// PersistentIds (event key "plate_gdt" is set before build and cleared
// after). We confirm all four GDT endpoints route and behave correctly
// through the live router, not just through unit-testable helpers.

/// Seed a 100×60×20 box with event key "plate_gdt" so every face gets
/// a PersistentId. Returns `(solid_id, top_face_id)` where `top_face_id`
/// is the +Z planar face at z = 10.0.
///
/// The solid is written into `state.model` (the shared legacy model).
/// GDT handlers use `ActiveModel` without an `X-Roshera-Part-Id` header,
/// which falls back to `state.model`, so no UUID registration is needed.
async fn seed_gdt_plate(state: &AppState) -> (SolidId, u32) {
    let mut model_guard = state.model.write().await;
    let model: &mut BRepModel = &mut *model_guard;

    model.set_event_key(Some("plate_gdt".into()));
    let solid_id = match TopologyBuilder::new(model)
        .create_box_3d(100.0, 60.0, 20.0)
        .expect("GDT plate must build")
    {
        GeometryId::Solid(id) => id,
        other => panic!("expected Solid; got {other:?}"),
    };
    model.set_event_key(None);

    // Locate the Z face at z = 10.0 (box half-depth = 20/2 = 10).
    let top_face = find_plate_top_face(model, solid_id, 10.0)
        .expect("plate must expose a planar face at z = 10");

    (solid_id, top_face)
}

/// Find any planar face of `solid_id` whose surface origin is at `z_coord`
/// (irrespective of normal direction).
fn find_plate_top_face(model: &BRepModel, solid_id: SolidId, z_coord: f64) -> Option<u32> {
    use geometry_engine::primitives::surface::Plane;

    let solid = model.solids.get(solid_id)?;
    let mut shell_ids = vec![solid.outer_shell];
    shell_ids.extend(solid.inner_shells.iter().copied());
    shell_ids.extend(solid.peer_shells.iter().copied());

    let mut face_ids: Vec<u32> = Vec::new();
    for sid in shell_ids {
        if let Some(shell) = model.shells.get(sid) {
            face_ids.extend(shell.faces.iter().copied());
        }
    }

    for fid in face_ids {
        let face = model.faces.get(fid)?;
        let surf = model.surfaces.get(face.surface_id)?;
        if let Some(plane) = surf.as_any().downcast_ref::<Plane>() {
            let n = plane.normal;
            // Match faces whose normal is aligned with Z (±) and whose
            // origin sits at the requested z coordinate.
            if n.z.abs() > 0.99 && (plane.origin.z - z_coord).abs() < 1e-6 {
                return Some(fid);
            }
        }
    }
    None
}

/// Helper: build a POST request to `/api/agent/parts/{id}/datums`.
fn datums_post(solid_id: SolidId, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/datums"))
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("datums POST request must build")
}

/// Helper: build a GET request to `/api/agent/parts/{id}/datums`.
fn datums_get(solid_id: SolidId) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/datums"))
        .body(Body::empty())
        .expect("datums GET request must build")
}

/// Helper: build a POST request to `/api/agent/parts/{id}/fcf`.
fn fcf_post(solid_id: SolidId, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/fcf"))
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("fcf POST request must build")
}

/// Helper: build a GET request to `/api/agent/parts/{id}/gdt`.
fn gdt_get(solid_id: SolidId) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/gdt"))
        .body(Body::empty())
        .expect("gdt GET request must build")
}

// ── designate_datum happy path ───────────────────────────────────────

/// Designating a +Z planar face as datum "A" must return 200 with
/// `success: true`, `kind: "plane"`, and `persistence: "timeline"`.
///
/// This is the GREEN side of the RED-first pair: the kernel designator
/// accepts a planar face, assigns a PID-pinned datum, and the handler
/// serialises the result correctly.
#[tokio::test]
async fn gdt_designate_plate_face_returns_200() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    let request = datums_post(solid_id, json!({ "label": "A", "face_id": top_face }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "designate datum on a planar face must return 200; body = {body}"
    );
    assert_eq!(body["success"], true, "success must be true; body = {body}");
    assert_eq!(
        body["label"], "A",
        "label must echo the request label; body = {body}"
    );
    assert_eq!(
        body["kind"], "plane",
        "a +Z planar face must yield kind = plane; body = {body}"
    );
    // Re-baselined 2026-11-13 (was "session"): GD&T edits are recorded
    // timeline events now (founder decision 2026-11-13), replayed by undo
    // and restart — proven end to end in `gdt_history_tests`.
    assert_eq!(
        body["persistence"], "timeline",
        "persistence must be 'timeline'; body = {body}"
    );
    assert!(
        body["persistent_id"]
            .as_str()
            .map(|s| s.len() == 32)
            .unwrap_or(false),
        "persistent_id must be a 32-hex-char UUID; body = {body}"
    );
}

// ── designate_datum duplicate label → 409 ───────────────────────────

/// Designating the same label "A" a second time on a different face
/// must return 409 Conflict with `error: "duplicate_label"`.
///
/// The handler maps `GdtError::DuplicateLabel` to HTTP 409; the test
/// goes through the full router to confirm the mapping survives the
/// middleware stack.
#[tokio::test]
async fn gdt_designate_duplicate_label_returns_409() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    // Designate the bottom (-Z) face to use as the second target.
    let bottom_face = {
        let model_guard = state.model.read().await;
        find_plate_top_face(&model_guard, solid_id, -10.0)
            .expect("plate must have a -Z face at z = -10")
    };

    // First designation: must succeed.
    let req1 = datums_post(solid_id, json!({ "label": "A", "face_id": top_face }));
    let (status1, _) = dispatch(&state, req1).await;
    assert_eq!(status1, StatusCode::OK, "first designation must succeed");

    // Second designation with the same label on a different face: must be 409.
    let req2 = datums_post(solid_id, json!({ "label": "A", "face_id": bottom_face }));
    let (status2, body2) = dispatch(&state, req2).await;

    assert_eq!(
        status2,
        StatusCode::CONFLICT,
        "duplicate label must return 409; body = {body2}"
    );
    assert_eq!(
        body2["error"], "duplicate_label",
        "error field must be 'duplicate_label'; body = {body2}"
    );
}

// ── designate_datum on sphere face → 422 ────────────────────────────

/// Designating a spherical face (not planar, not cylindrical) must
/// return 422 with `error: "non_qualifying_surface"`.
///
/// This exercises the `GdtError::UnsupportedSurfaceKind` branch through
/// the full router.
#[tokio::test]
async fn gdt_designate_sphere_face_returns_422() {
    let state = make_test_state().await;

    // Build a sphere into the shared model.
    let (sphere_solid, sphere_face) = {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        model.set_event_key(Some("sphere_gdt".into()));
        let sid = match TopologyBuilder::new(model)
            .create_sphere_3d(Point3::ORIGIN, 10.0)
            .expect("sphere must build")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid; got {other:?}"),
        };
        model.set_event_key(None);

        // Any face on the sphere will be spherical.
        let fid = model
            .solids
            .get(sid)
            .and_then(|s| model.shells.get(s.outer_shell))
            .and_then(|sh| sh.faces.first().copied())
            .expect("sphere must have at least one face");
        (sid, fid)
    };

    let request = datums_post(
        sphere_solid,
        json!({ "label": "A", "face_id": sphere_face }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "spherical face must be rejected as non-qualifying; body = {body}"
    );
    assert_eq!(
        body["error"], "non_qualifying_surface",
        "error field must be 'non_qualifying_surface'; body = {body}"
    );
}

// ── FCF happy path → InSpec verdict with formatted labels ───────────

/// Authoring a flatness FCF on a perfect planar face must return 200
/// with `verdict.conforms == "in_spec"`, a formatted tolerance label,
/// and `persistence: "timeline"`.
///
/// A primitive box face is analytically flat (form error = 0), so any
/// positive tolerance → InSpec. This confirms the evaluate→wire path
/// through the live router.
#[tokio::test]
async fn gdt_fcf_flatness_happy_path_returns_in_spec() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    // Flatness needs no datum refs.
    let request = fcf_post(
        solid_id,
        json!({
            "characteristic": "flatness",
            "tolerance_mm": 0.05,
            "datum_refs": [],
            "face_id": top_face,
        }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "flatness FCF on a perfect plane must return 200; body = {body}"
    );
    assert_eq!(
        body["verdict"]["conforms"], "in_spec",
        "verdict.conforms must be 'in_spec'; body = {body}"
    );
    // Re-baselined 2026-11-13 (was "session"): GD&T edits are recorded
    // timeline events now (founder decision 2026-11-13), replayed by undo
    // and restart — proven end to end in `gdt_history_tests`.
    assert_eq!(
        body["persistence"], "timeline",
        "persistence must be 'timeline'; body = {body}"
    );
    // tolerance_label must be formatted (e.g. "0.05mm").
    let tol_label = body["verdict"]["tolerance_label"]
        .as_str()
        .expect("tolerance_label must be a string");
    assert!(
        tol_label.contains("mm") || tol_label.contains("in"),
        "tolerance_label must carry a unit suffix; got {tol_label:?}"
    );
    // annotation_pid must be a 32-char hex string.
    assert!(
        body["annotation_pid"]
            .as_str()
            .map(|s| s.len() == 32)
            .unwrap_or(false),
        "annotation_pid must be a 32-hex-char UUID; body = {body}"
    );
}

// ── FCF with document unit = inches → formatted labels in inches ─────

/// When the document unit is set to Inch the verdict's `tolerance_label`
/// and `measured_label` must use the `in` suffix.
///
/// This pins the `model.document_unit()` → `LengthUnit::format_len`
/// path through the live router.
#[tokio::test]
async fn gdt_fcf_flatness_inch_unit_formats_labels_in_inches() {
    let state = make_test_state().await;
    let (solid_id, top_face) = {
        // Set document unit to Inch before seeding (unit is on the model).
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;
        model.set_document_unit(geometry_engine::units::LengthUnit::Inch);

        model.set_event_key(Some("plate_gdt_in".into()));
        let sid = match TopologyBuilder::new(model)
            .create_box_3d(100.0, 60.0, 20.0)
            .expect("plate must build")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected Solid; got {other:?}"),
        };
        model.set_event_key(None);

        let top =
            find_plate_top_face(model, sid, 10.0).expect("plate must have a +Z face at z = 10");
        (sid, top)
    };

    // 25.4 mm = 1 in exactly.
    let request = fcf_post(
        solid_id,
        json!({
            "characteristic": "flatness",
            "tolerance_mm": 25.4,
            "datum_refs": [],
            "face_id": top_face,
        }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(status, StatusCode::OK, "must return 200; body = {body}");
    let tol_label = body["verdict"]["tolerance_label"]
        .as_str()
        .expect("tolerance_label must be a string");
    assert!(
        tol_label.contains("in"),
        "tolerance_label must use 'in' suffix when document unit is Inch; got {tol_label:?}"
    );
    assert!(
        tol_label.contains("1.000"),
        "25.4 mm must format as 1.000in; got {tol_label:?}"
    );
}

// ── FCF missing datum label → 422 ───────────────────────────────────

/// Referencing a datum label that has not been designated must return
/// 422 with `error: "datum_label_not_in_drf"`.
///
/// The handler validates datum_refs against the DRF before storing the
/// annotation; this test confirms that validation fires through the
/// live router.
#[tokio::test]
async fn gdt_fcf_missing_datum_label_returns_422() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    // Reference "Z" which was never designated.
    let request = fcf_post(
        solid_id,
        json!({
            "characteristic": "perpendicularity",
            "tolerance_mm": 0.05,
            "datum_refs": ["Z"],
            "face_id": top_face,
        }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "missing datum label must return 422; body = {body}"
    );
    assert_eq!(
        body["error"], "datum_label_not_in_drf",
        "error field must be 'datum_label_not_in_drf'; body = {body}"
    );
}

// ── FCF position without basic → 200 with NotEvaluable verdict ──────

/// Authoring a position FCF without `basic` dimensions must return
/// 200 OK (not an error). The annotation is stored; the verdict is
/// `"not_evaluable"` with an honest reason string.
///
/// This is the HONESTY path: the FCF is valid, but the evaluation
/// refuses to fabricate a measurement without reference dimensions.
#[tokio::test]
async fn gdt_fcf_position_without_basic_returns_200_not_evaluable() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    // Designate datum "A" first so the datum_ref validation passes.
    let req_datum = datums_post(solid_id, json!({ "label": "A", "face_id": top_face }));
    let (status_d, _) = dispatch(&state, req_datum).await;
    assert_eq!(status_d, StatusCode::OK, "datum designation must succeed");

    // Use the -Z face as target (different from datum face).
    let bottom_face = {
        let model_guard = state.model.read().await;
        find_plate_top_face(&model_guard, solid_id, -10.0)
            .expect("plate must have a -Z face at z = -10")
    };

    // Position FCF without `basic` key.
    let request = fcf_post(
        solid_id,
        json!({
            "characteristic": "position",
            "tolerance_mm": 0.1,
            "datum_refs": ["A"],
            "face_id": bottom_face,
        }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "position without basic must still be 200 (the annotation is valid); body = {body}"
    );
    assert_eq!(
        body["verdict"]["conforms"], "not_evaluable",
        "verdict.conforms must be 'not_evaluable'; body = {body}"
    );
    let reason = body["verdict"]["reason"]
        .as_str()
        .expect("reason must be present for not_evaluable");
    assert!(
        !reason.is_empty(),
        "reason must not be empty; body = {body}"
    );
}

// ── GET /gdt shape ───────────────────────────────────────────────────

/// `GET /api/agent/parts/{id}/gdt` must return 200 with a JSON object
/// containing `datums`, `annotations`, `part_id`, and
/// `persistence: "timeline"`.
///
/// We designate one datum and author one flatness FCF before the GET so
/// the response carries non-empty arrays — pinning both the datums and
/// annotations wire shapes.
#[tokio::test]
async fn gdt_get_gdt_shape_includes_persistence_and_arrays() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    // Designate datum A.
    let req_d = datums_post(solid_id, json!({ "label": "A", "face_id": top_face }));
    let (s_d, _) = dispatch(&state, req_d).await;
    assert_eq!(s_d, StatusCode::OK);

    // Author a flatness FCF on the same face.
    let req_f = fcf_post(
        solid_id,
        json!({
            "characteristic": "flatness",
            "tolerance_mm": 0.05,
            "datum_refs": [],
            "face_id": top_face,
        }),
    );
    let (s_f, _) = dispatch(&state, req_f).await;
    assert_eq!(s_f, StatusCode::OK);

    // GET /gdt.
    let request = gdt_get(solid_id);
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "GET /gdt must return 200; body = {body}"
    );
    // Re-baselined 2026-11-13 (was "session"): GD&T edits are recorded
    // timeline events now (founder decision 2026-11-13), replayed by undo
    // and restart — proven end to end in `gdt_history_tests`.
    assert_eq!(
        body["persistence"], "timeline",
        "persistence must be 'timeline'; body = {body}"
    );
    assert_eq!(
        body["part_id"].as_u64(),
        Some(solid_id as u64),
        "part_id must echo the solid id; body = {body}"
    );
    assert!(
        body["datums"].is_array(),
        "datums must be an array; body = {body}"
    );
    assert!(
        body["annotations"].is_array(),
        "annotations must be an array; body = {body}"
    );
    // We designated one datum.
    assert_eq!(
        body["datums"].as_array().map(|a| a.len()),
        Some(1),
        "datums array must have 1 entry; body = {body}"
    );
    // datum must carry live resolution.
    let datum = &body["datums"][0];
    assert_eq!(
        datum["label"], "A",
        "datum label must be 'A'; datum = {datum}"
    );
    assert_eq!(
        datum["resolution"]["status"], "live",
        "datum resolution must be live; datum = {datum}"
    );
    // We authored one annotation.
    assert_eq!(
        body["annotations"].as_array().map(|a| a.len()),
        Some(1),
        "annotations array must have 1 entry; body = {body}"
    );
    let ann = &body["annotations"][0];
    assert_eq!(
        ann["verdict"]["conforms"], "in_spec",
        "flatness on a perfect plane must be in_spec; ann = {ann}"
    );
}

// ── GET /gdt solid scoping (review S-1) ─────────────────────────────

/// Seed a SECOND plate (80×40×30, z ∈ [-15, +15]) with its own event key
/// so its faces carry distinct PersistentIds. Returns
/// `(solid_id, top_face_id)` for the second plate.
async fn seed_second_gdt_plate(state: &AppState) -> (SolidId, u32) {
    let mut model_guard = state.model.write().await;
    let model: &mut BRepModel = &mut *model_guard;

    model.set_event_key(Some("plate_gdt_2".into()));
    let solid_id = match TopologyBuilder::new(model)
        .create_box_3d(80.0, 40.0, 30.0)
        .expect("second GDT plate must build")
    {
        GeometryId::Solid(id) => id,
        other => panic!("expected Solid; got {other:?}"),
    };
    model.set_event_key(None);

    let top_face = find_plate_top_face(model, solid_id, 15.0)
        .expect("second plate must expose a planar face at z = 15");

    (solid_id, top_face)
}

/// In a two-solid model with one annotation authored on EACH solid,
/// `GET /api/agent/parts/{id}/gdt` for solid 1 must return EXACTLY solid
/// 1's own annotation — never solid 2's.
///
/// RED source (review S-1): the handler iterated the model-wide
/// `GdtSidecar` unfiltered, so part 1's response included part 2's
/// annotation as `not_evaluable` noise ("face N is not a member of
/// solid M"). The fix scopes the iteration to faces that belong to the
/// requested solid.
#[tokio::test]
async fn gdt_get_gdt_scopes_annotations_to_requested_solid() {
    let state = make_test_state().await;
    let (solid_1, top_1) = seed_gdt_plate(&state).await;
    let (solid_2, top_2) = seed_second_gdt_plate(&state).await;

    // Author one flatness FCF on each solid.
    for (sid, fid) in [(solid_1, top_1), (solid_2, top_2)] {
        let req = fcf_post(
            sid,
            json!({
                "characteristic": "flatness",
                "tolerance_mm": 0.05,
                "datum_refs": [],
                "face_id": fid,
            }),
        );
        let (status, body) = dispatch(&state, req).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "FCF authoring on solid {sid} must succeed; body = {body}"
        );
    }

    // GET /gdt for solid 1 must contain EXACTLY 1 annotation — its own.
    let (status_1, body_1) = dispatch(&state, gdt_get(solid_1)).await;
    assert_eq!(
        status_1,
        StatusCode::OK,
        "GET /gdt solid 1; body = {body_1}"
    );
    assert_eq!(
        body_1["annotations"].as_array().map(|a| a.len()),
        Some(1),
        "solid 1's response must contain exactly its own annotation, \
         not solid 2's; body = {body_1}"
    );
    assert_eq!(
        body_1["annotations"][0]["verdict"]["conforms"], "in_spec",
        "solid 1's own annotation must be in_spec (perfect plane); body = {body_1}"
    );

    // And symmetrically for solid 2.
    let (status_2, body_2) = dispatch(&state, gdt_get(solid_2)).await;
    assert_eq!(
        status_2,
        StatusCode::OK,
        "GET /gdt solid 2; body = {body_2}"
    );
    assert_eq!(
        body_2["annotations"].as_array().map(|a| a.len()),
        Some(1),
        "solid 2's response must contain exactly its own annotation, \
         not solid 1's; body = {body_2}"
    );
    assert_eq!(
        body_2["annotations"][0]["verdict"]["conforms"], "in_spec",
        "solid 2's own annotation must be in_spec (perfect plane); body = {body_2}"
    );
}

// ── GET /datums router integration (review S-2) ─────────────────────

/// `GET /api/agent/parts/{id}/datums` end-to-end: after designating
/// datum "A" on the top face, the response must carry `part_id`, a
/// one-element `datums` array with label/kind/live resolution, and
/// `persistence: "timeline"`.
#[tokio::test]
async fn gdt_get_datums_shape_includes_persistence_end_to_end() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    let req_d = datums_post(solid_id, json!({ "label": "A", "face_id": top_face }));
    let (s_d, _) = dispatch(&state, req_d).await;
    assert_eq!(s_d, StatusCode::OK, "datum designation must succeed");

    let (status, body) = dispatch(&state, datums_get(solid_id)).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "GET /datums must return 200; body = {body}"
    );
    // Re-baselined 2026-11-13 (was "session"): GD&T edits are recorded
    // timeline events now (founder decision 2026-11-13), replayed by undo
    // and restart — proven end to end in `gdt_history_tests`.
    assert_eq!(
        body["persistence"], "timeline",
        "persistence must be 'timeline' end-to-end; body = {body}"
    );
    assert_eq!(
        body["part_id"].as_u64(),
        Some(solid_id as u64),
        "part_id must echo the solid id; body = {body}"
    );
    assert_eq!(
        body["datums"].as_array().map(|a| a.len()),
        Some(1),
        "datums array must have exactly 1 entry; body = {body}"
    );
    let datum = &body["datums"][0];
    assert_eq!(datum["label"], "A", "label must be 'A'; datum = {datum}");
    assert_eq!(
        datum["kind"], "plane",
        "a planar face must yield kind = plane; datum = {datum}"
    );
    assert_eq!(
        datum["resolution"]["status"], "live",
        "resolution must be live; datum = {datum}"
    );
    assert!(
        datum["persistent_id"]
            .as_str()
            .map(|s| s.len() == 32)
            .unwrap_or(false),
        "persistent_id must be a 32-hex-char UUID; datum = {datum}"
    );
}

// ── FCF refusal shapes through the router (review S-3) ──────────────

/// An unsupported characteristic string must be refused with 422
/// `unknown_characteristic` through the live router.
#[tokio::test]
async fn gdt_fcf_unknown_characteristic_returns_422() {
    let state = make_test_state().await;
    let (solid_id, top_face) = seed_gdt_plate(&state).await;

    let request = fcf_post(
        solid_id,
        json!({
            "characteristic": "runout",
            "tolerance_mm": 0.05,
            "datum_refs": [],
            "face_id": top_face,
        }),
    );
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unsupported characteristic must return 422; body = {body}"
    );
    assert_eq!(
        body["error"], "unknown_characteristic",
        "error field must be 'unknown_characteristic'; body = {body}"
    );
    let msg = body["message"].as_str().expect("message must be a string");
    assert!(
        msg.contains("runout"),
        "message must name the rejected characteristic; got {msg:?}"
    );
}

/// Designating a face that exists in the model but belongs to a DIFFERENT
/// solid must be refused with 422 `face_not_in_solid` through the router.
///
/// This exercises the `GdtError::FaceNotInSolid` mapping end-to-end.
#[tokio::test]
async fn gdt_designate_face_from_other_solid_returns_422() {
    let state = make_test_state().await;
    let (solid_1, _top_1) = seed_gdt_plate(&state).await;
    let (_solid_2, top_2) = seed_second_gdt_plate(&state).await;

    // Try to designate solid 2's face on solid 1's URL.
    let request = datums_post(solid_1, json!({ "label": "A", "face_id": top_2 }));
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a face from another solid must be refused with 422; body = {body}"
    );
    assert_eq!(
        body["error"], "face_not_in_solid",
        "error field must be 'face_not_in_solid'; body = {body}"
    );
}

// =====================================================================
// D-1 (dogfood-diag-api-blend) — the mixed fillet/chamfer corner
// honesty chain through the FULL HTTP surface. The missing test class
// the diagnosis named: the kernel fixtures were green while the live
// API broke, because no test drove the two-call protocol (or the
// unsupported dogfood sequence) through the router.
// =====================================================================

/// Locate the corner vertex shared by all three seeded corner edges,
/// and split the triple into the two TOP-plane edges (both endpoints at
/// z = size/2) and the remaining vertical edge.
fn classify_corner_edges(
    model: &BRepModel,
    edges: &[EdgeId; 3],
    size: f64,
) -> (VertexId, [EdgeId; 2], EdgeId) {
    let half = size / 2.0;
    let mut corner: Option<VertexId> = None;
    for (vid, _) in model.vertices.iter() {
        let count = edges
            .iter()
            .filter(|&&eid| {
                let edge = model.edges.get(eid).expect("seeded edge id must resolve");
                edge.start_vertex == vid || edge.end_vertex == vid
            })
            .count();
        if count == 3 {
            corner = Some(vid);
            break;
        }
    }
    let corner = corner.expect("box corner shared vertex must exist for seeded 3-edge set");

    let is_top = |eid: EdgeId| -> bool {
        let edge = model.edges.get(eid).expect("edge resolves");
        let s = model
            .vertices
            .get(edge.start_vertex)
            .expect("start vertex resolves")
            .position;
        let t = model
            .vertices
            .get(edge.end_vertex)
            .expect("end vertex resolves")
            .position;
        (s[2] - half).abs() < 1e-9 && (t[2] - half).abs() < 1e-9
    };
    let top: Vec<EdgeId> = edges.iter().copied().filter(|&e| is_top(e)).collect();
    let vertical: Vec<EdgeId> = edges.iter().copied().filter(|&e| !is_top(e)).collect();
    assert_eq!(
        top.len(),
        2,
        "corner must carry exactly two top-plane edges"
    );
    assert_eq!(
        vertical.len(),
        1,
        "corner must carry exactly one vertical edge"
    );
    (corner, [top[0], top[1]], vertical[0])
}

/// The SUPPORTED two-call mixed-corner protocol over HTTP, asserting
/// per-step certificate HONESTY (the class of assertion the diagnosis
/// proved missing):
///
/// 1. `POST /api/geometry/fillet` — both top corner edges in ONE call
///    with the `partial_corner_vertices` opt-in → 200, and the embedded
///    full certificate reports the deliberately-open intermediate
///    HONESTLY: `watertight=false`, `sound=false`, and (item 4) a
///    non-empty `errors` list that NAMES the failing watertight
///    dimension.
/// 2. `POST /api/geometry/chamfer` — the third (vertical) corner edge →
///    200; the finalize synthesizes the mixed cap and the certificate
///    must report geometric closure: `watertight=true`,
///    `euler_characteristic=2`, `self_intersection_free=true`.
///
/// The final state still reports `sound=false` from the KNOWN mixed-cap
/// tessellation-quality residual (diagnosis finding 1b — separate
/// ticket); per item 4 that residual must be NAMED in `cert.errors`,
/// which this test pins (never an empty list). When 1b lands, ratchet
/// the final assertion to `sound == true`.
#[tokio::test]
async fn blend_mixed_corner_protocol_reports_honest_certs_per_step() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 30.0).await;

    let (corner, top_pair, vertical) = {
        let guard = state.model.read().await;
        classify_corner_edges(&guard, &edges, 30.0)
    };

    // Step 1 — the opt-in first call (all same-kind corner edges at once).
    let first = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [top_pair[0], top_pair[1]],
        "radius": 4.0,
        "partial_corner_vertices": [corner],
    }));
    let (status, body) = dispatch(&state, first).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "protocol call 1 (opt-in two-edge fillet) must land; body = {body}"
    );
    let cert = &body["perception"]["cert"];
    assert_eq!(
        cert["watertight"], false,
        "intermediate state must be reported honestly OPEN; cert = {cert}"
    );
    assert_eq!(
        cert["sound"], false,
        "intermediate state must be reported honestly unsound; cert = {cert}"
    );
    let errors = cert["errors"]
        .as_array()
        .expect("cert.errors must be an array");
    assert!(
        !errors.is_empty(),
        "an unsound cert must never ship empty errors (item 4); cert = {cert}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.as_str().unwrap_or("").contains("watertight")),
        "unsound intermediate cert errors must NAME the failing watertight \
         dimension; errors = {errors:?}"
    );

    // Step 2 — the opposite-kind finalize on the vertical corner edge.
    // The corner vertex survived call 1 (opt-in preserved it), so the
    // vertical edge id is still live.
    //
    // `acknowledge_unsound` is REQUIRED and CORRECT here. Step 1 above
    // deliberately leaves the corner open — this test asserts `sound=false`
    // on it — so the server-side unsound-base gate
    // (`main.rs::refuse_unsound_base`) would otherwise refuse step 2. But
    // step 2 IS the repair: it closes the corner (the assertions below
    // require `watertight=true` afterwards). This is precisely the flow the
    // escape hatch exists for — a caller who KNOWINGLY continues from a
    // deliberately-unsound intermediate state. The MCP client gate already
    // demanded the same flag for this protocol; the Rust gate brings the
    // plain-REST path into line with it.
    let second = chamfer_post(json!({
        "object": uuid.to_string(),
        "edges":  [vertical],
        "distance": 4.0,
        "acknowledge_unsound": true,
    }));
    let (status, body) = dispatch(&state, second).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "protocol call 2 (opposite-kind finalize) must land; body = {body}"
    );
    let cert = &body["perception"]["cert"];
    assert_eq!(
        cert["watertight"], true,
        "finalized corner must certify geometrically closed; cert = {cert}"
    );
    assert_eq!(
        cert["euler_characteristic"], 2,
        "finalized solid must have mesh Euler characteristic 2; cert = {cert}"
    );
    assert_eq!(
        cert["self_intersection_free"], true,
        "finalized solid must be self-intersection-free; cert = {cert}"
    );
    // Honest residual (1b): if the final state is unsound it must say WHY.
    if cert["sound"] == false {
        let errors = cert["errors"]
            .as_array()
            .expect("cert.errors must be an array");
        assert!(
            !errors.is_empty(),
            "an unsound final cert must name its failing dimensions; cert = {cert}"
        );
    }
}

/// The UNSUPPORTED dogfood sequence over HTTP: single-edge fillet, then
/// a second single-edge fillet on the ADJACENT top edge (no opt-in).
/// Pre-fix this returned 200 and silently corrupted (cert
/// watertight=false, 329 boundary chords, errors: []). Post-fix, call 2
/// must be refused with the typed `blend_failed` /
/// `AdjacentSameKindBlendScar` wire shape whose guidance names the
/// supported `partial_corner_vertices` protocol.
#[tokio::test]
async fn dogfood_sequential_adjacent_fillet_refused_typed_over_http() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 30.0).await;

    let (_corner, top_pair, _vertical) = {
        let guard = state.model.read().await;
        classify_corner_edges(&guard, &edges, 30.0)
    };

    // Remember the second edge's midpoint before call 1 shifts edge ids.
    let (mx, my) = {
        let guard = state.model.read().await;
        let e = guard
            .edges
            .get(top_pair[1])
            .expect("second top edge resolves");
        let s = guard
            .vertices
            .get(e.start_vertex)
            .expect("start vertex")
            .position;
        let t = guard
            .vertices
            .get(e.end_vertex)
            .expect("end vertex")
            .position;
        (0.5 * (s[0] + t[0]), 0.5 * (s[1] + t[1]))
    };

    // Call 1 — single-edge fillet, lands.
    let first = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [top_pair[0]],
        "radius": 4.0,
    }));
    let (status, body) = dispatch(&state, first).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "first single-edge fillet must land; body = {body}"
    );

    // Re-locate the (shortened) adjacent top edge by midpoint.
    let second_edge: EdgeId = {
        let guard = state.model.read().await;
        let mut found: Option<EdgeId> = None;
        for (eid, edge) in guard.edges.iter() {
            if edge.is_loop() {
                continue;
            }
            let (Some(v0), Some(v1)) = (
                guard.vertices.get(edge.start_vertex),
                guard.vertices.get(edge.end_vertex),
            ) else {
                continue;
            };
            let (p0, p1) = (v0.position, v1.position);
            if (p0[2] - 15.0).abs() < 1e-9 && (p1[2] - 15.0).abs() < 1e-9 {
                let emx = 0.5 * (p0[0] + p1[0]);
                let emy = 0.5 * (p0[1] + p1[1]);
                if (emx - mx).hypot(emy - my) < 4.0 {
                    found = Some(eid);
                    break;
                }
            }
        }
        found.expect("adjacent top edge must survive the first fillet")
    };

    // Call 2 — the corrupting call. Must refuse typed.
    let second = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [second_edge],
        "radius": 4.0,
    }));
    let (status, body) = dispatch(&state, second).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the unsupported sequential-adjacent second fillet must refuse as 400; \
         body = {body}"
    );
    assert_eq!(body["success"], false);
    assert_eq!(
        body["error_code"], "blend_failed",
        "refusal must carry the typed blend_failed code; body = {body}"
    );
    assert_eq!(
        body["details"]["failure"]["type"], "AdjacentSameKindBlendScar",
        "details.failure.type must carry the typed discriminator; body = {body}"
    );
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("partial_corner_vertices"),
        "refusal guidance must name the supported opt-in; got {error_str:?}"
    );
}

/// Two rounds that meet beside a sharp edge are cut against each other: the
/// block is built, sound, at its exact volume.
#[tokio::test]
async fn two_rounds_beside_a_sharp_edge_are_built_over_http() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 30.0).await;
    let (_corner, top_pair, _vertical) = {
        let guard = state.model.read().await;
        classify_corner_edges(&guard, &edges, 30.0)
    };
    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [top_pair[0], top_pair[1]],
        "radius": 4.0,
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["perception"]["cert"]["sound"], true, "{body}");
    // The level `h` under the top is inset by `i` on two sides, which takes
    // `60 i - i^2` off it, integrated over the round.
    let quarter = std::f64::consts::FRAC_PI_4;
    let cut = 60.0 * 16.0 * (1.0 - quarter) - 64.0 * (5.0 / 3.0 - 2.0 * quarter);
    let volume = body["perception"]["volume"].as_f64().expect("volume");
    assert!((volume - (27000.0 - cut)).abs() < 1e-6, "volume {volume}");
}

/// Where the caller wants no corner made, the refusal names the supported
/// path: the `partial_corner_vertices` field and the corner vertex id. It must
/// not advise the corrupting separate-call sequence.
#[tokio::test]
async fn shared_corner_refusal_over_http_names_opt_in_and_vertex() {
    let state = make_test_state().await;
    let (uuid, _solid_id, edges) = seed_box(&state, 30.0).await;

    let (corner, top_pair, _vertical) = {
        let guard = state.model.read().await;
        classify_corner_edges(&guard, &edges, 30.0)
    };

    let request = fillet_post(json!({
        "object": uuid.to_string(),
        "edges":  [top_pair[0], top_pair[1]],
        "radius": 4.0,
        "mixed_corner": "refuse",
    }));
    let (status, body) = dispatch(&state, request).await;

    assert!(
        !status.is_success(),
        "two shared-corner edges must refuse when no corner is wanted; body = {body}"
    );
    assert_eq!(body["success"], false);
    let error_str = body["error"].as_str().unwrap_or("");
    assert!(
        error_str.contains("partial_corner_vertices"),
        "refusal must name the partial_corner_vertices opt-in; got {error_str:?}"
    );
    assert!(
        error_str.contains(&format!("[{corner}]")),
        "refusal must name the corner vertex id {corner}; got {error_str:?}"
    );
    assert!(
        !error_str.contains("separate fillet/chamfer call"),
        "refusal must no longer advise the corrupting separate-call protocol; \
         got {error_str:?}"
    );
}

// =====================================================================
// Tests — export error honesty (dogfood finding F2, fix (a))
// =====================================================================

/// Build a POST `/api/export` request with the given JSON payload.
fn export_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/export")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// Dispatch through the live router and return `(status, raw body bytes)`.
/// Export errors carry a PLAIN-STRING diagnostic body (not JSON), so this
/// reads the raw bytes rather than JSON-parsing like [`dispatch`].
async fn dispatch_raw(state: &AppState, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let router = build_router(state.clone());
    let response = router
        .oneshot(request)
        .await
        .expect("router must produce a response (oneshot infallibility)");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body must serialize to finite bytes");
    (status, bytes.to_vec())
}

/// F2 fix (a): a STEP export that resolves to no exportable geometry must
/// return a NON-EMPTY diagnostic body, never a bare status code. Before the
/// fix the handler returned `Err(StatusCode)`, which Axum renders with an
/// EMPTY body — exactly the opaque, undiagnosable 500 the dogfood run hit.
#[tokio::test]
async fn export_step_empty_model_returns_nonempty_error_body() {
    let state = make_test_state().await; // fresh, empty kernel model
    let request = export_post(json!({
        "format": "STEP",
        "objects": [],
    }));
    let (status, body) = dispatch_raw(&state, request).await;
    assert!(
        status.is_client_error() || status.is_server_error(),
        "empty-model STEP export must be an error status; got {status}"
    );
    assert!(
        !body.is_empty(),
        "F2(a): an export error must carry a diagnostic body, not an empty {status}"
    );
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.to_lowercase().contains("solid"),
        "error body must explain the failure (no solids resolved); got {text:?}"
    );
}

/// F2 fix (a): an unsupported export format must ALSO carry its reason in the
/// body. IGES falls through the handler's format match to the NOT_IMPLEMENTED
/// arm; the reason string must reach the client rather than a bare 501.
#[tokio::test]
async fn export_unsupported_format_returns_nonempty_error_body() {
    let state = make_test_state().await;
    let (uuid, solid_id, _rim) = seed_cylinder(&state, 5.0, 10.0).await;
    // P1: `seed_cylinder` bypasses every mutating endpoint's ambient full
    // cert, so the solid starts unverified — the export handler's staleness
    // gate (checked before the format match) would refuse it first and mask
    // the unsupported-format assertion this test actually cares about.
    // Verify explicitly so ONLY the format-support path is under test here.
    let verify_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (verify_status, _verify_body) = dispatch(&state, verify_req).await;
    assert_eq!(
        verify_status,
        StatusCode::OK,
        "precondition: verify must succeed"
    );

    let request = export_post(json!({
        "format": "IGES",
        "objects": [uuid.to_string()],
    }));
    let (status, body) = dispatch_raw(&state, request).await;
    assert_eq!(
        status,
        StatusCode::NOT_IMPLEMENTED,
        "IGES is unsupported -> 501; body = {:?}",
        String::from_utf8_lossy(&body)
    );
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("IGES") || text.to_lowercase().contains("not supported"),
        "F2(a): unsupported-format 501 must name the format/reason; got {text:?}"
    );
}

// =====================================================================
// Tests — P1 enforcement: stale verification refuses export/DFM at the
// router layer, `GET .../truth` reads it honestly, and the explicit
// verify (what `verify_part` calls) clears the gate.
// =====================================================================

/// A solid seeded directly via `TopologyBuilder` (bypassing every mutating
/// endpoint's ambient full-cert, exactly like a kernel-side replay or a
/// `fast:true` build chain) has NEVER been verified — its certificate cache
/// is empty. `POST /api/export` must refuse it (422), naming the solid and
/// `verify_part` as the remedy, rather than silently shipping an unverified
/// STL a shop would machine from.
#[tokio::test]
async fn export_refuses_a_never_verified_solid() {
    let state = make_test_state().await;
    let (uuid, solid_id, _edges) = seed_box(&state, 10.0).await;

    let request = export_post(json!({
        "format": "STL",
        "objects": [uuid.to_string()],
    }));
    let (status, body) = dispatch_raw(&state, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "export of a never-verified solid must be refused with 422; body = {:?}",
        String::from_utf8_lossy(&body)
    );
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains(&solid_id.to_string()) && text.to_lowercase().contains("verify_part"),
        "refusal must name the stale solid and the remedy (verify_part); got {text:?}"
    );
}

/// The same solid, after an explicit full verification (`GET
/// .../perception`, default path — what `verify_part` calls), must export
/// successfully: the remedy actually clears the gate rather than being a
/// dead-end refusal.
#[tokio::test]
async fn export_succeeds_after_explicit_verification() {
    let state = make_test_state().await;
    let (uuid, solid_id, _edges) = seed_box(&state, 10.0).await;

    let verify_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (verify_status, verify_body) = dispatch(&state, verify_req).await;
    assert_eq!(
        verify_status,
        StatusCode::OK,
        "verify must succeed; body = {verify_body}"
    );
    assert_eq!(
        verify_body["sound"].as_bool(),
        Some(true),
        "a fresh box must verify sound; body = {verify_body}"
    );

    let request = export_post(json!({
        "format": "STL",
        "objects": [uuid.to_string()],
    }));
    let (status, body) = dispatch_raw(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "export after explicit verification must succeed; body = {:?}",
        String::from_utf8_lossy(&body)
    );
}

/// GATE (the polling-surface fix): a solid that has NEVER been verified
/// reads back an honest `status: "stale"` / `verified: false` from `GET
/// .../perception?fast=1` — the cheap, read-lock-only path a status/
/// perception poller (e.g. the Agent Eye panel) can call every tick
/// without ever provoking a 422. This is additive: `sound` on the fast
/// path keeps its existing (B-Rep-validity) meaning, and `status`/
/// `verified` are new fields describing whether a fresh full certificate
/// backs that reading at all. `?fast=1` never recomputes — `verify_part`
/// (default/`?full=1`) is unaffected and still the only call that clears
/// the gate (see `export_succeeds_after_explicit_verification` above).
#[tokio::test]
async fn fast_perception_reports_never_verified_as_an_honest_state_not_a_refusal() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;

    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?fast=1"))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "a status/perception poll must never itself refuse — an unverified \
         part is a readable state, not an HTTP error; body = {body}"
    );
    assert_eq!(
        body["status"].as_str(),
        Some("stale"),
        "a never-verified solid must read back status:\"stale\"; body = {body}"
    );
    assert_eq!(
        body["verified"].as_bool(),
        Some(false),
        "a never-verified solid must read back verified:false; body = {body}"
    );
    // A fresh box IS a valid B-Rep, and that is reported as `brep_valid` —
    // never as `sound`, which on a never-verified solid would be a verdict
    // no certificate reached (Task 67).
    assert!(
        body.get("sound").is_none(),
        "fast path must not state a soundness verdict; body = {body}"
    );
    assert_eq!(
        body["brep_valid"].as_bool(),
        Some(true),
        "fast path reports the B-Rep check it ran; body = {body}"
    );

    // After the explicit full verification (`?full=1` / default, what
    // `verify_part` calls), the SAME fast-path read must flip to
    // status:"sound", verified:true — proving the two fields track the
    // real kernel cache, not a fixed/mocked value.
    let verify_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (verify_status, verify_body) = dispatch(&state, verify_req).await;
    assert_eq!(
        verify_status,
        StatusCode::OK,
        "verify must succeed; body = {verify_body}"
    );
    assert_eq!(verify_body["status"].as_str(), Some("sound"));
    assert_eq!(verify_body["verified"].as_bool(), Some(true));

    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception?fast=1"))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["status"].as_str(),
        Some("sound"),
        "after an explicit verify, the fast path must reflect it; body = {body}"
    );
    assert_eq!(body["verified"].as_bool(), Some(true));
}

/// `POST .../dfm` on a never-verified solid is refused pre-flight (422) —
/// no rule ever runs against unverified geometry, so a DFM `pass` can never
/// be laundering a guess as authority.
#[tokio::test]
async fn dfm_check_refuses_a_never_verified_solid() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;

    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/dfm"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "pack": "fdm", "nozzle_diameter": 0.4, "build_direction": [0.0, 0.0, 1.0] })
                .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "DFM on a never-verified solid must be refused with 422; body = {body}"
    );
    assert_eq!(
        body["error"].as_str(),
        Some("dfm_stale_solid"),
        "body = {body}"
    );
    let reason = body["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("verify_part"),
        "refusal reason must name the remedy; body = {body}"
    );
}

/// Disconnection gate for the process packs: every new pack is reachable
/// through the PRODUCTION route with nothing but its tag (`{"pack":
/// "cnc_3_axis"}` — every threshold takes its cited default), the report
/// carries each pack's rule ids, and the response carries the additive
/// `animations` list built from the same verdicts.
#[tokio::test]
async fn dfm_check_runs_every_process_pack_on_a_verified_solid() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;
    let verify_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (verify_status, verify_body) = dispatch(&state, verify_req).await;
    assert_eq!(verify_status, StatusCode::OK, "body = {verify_body}");

    for (pack, first_rule) in [
        ("cnc_3_axis", "cnc.internal_corner_radius"),
        ("cnc_turning", "turn.axisymmetry"),
        ("sheet_metal", "sheet.uniform_thickness"),
        ("casting", "cast.draft"),
        ("injection_molding", "mold.draft"),
    ] {
        let body = if pack == "injection_molding" {
            json!({ "pack": pack, "pull_direction": [0.0, 0.0, 1.0], "min_draft_deg": 1.0 })
        } else {
            json!({ "pack": pack })
        };
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/agent/parts/{solid_id}/dfm"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("static request must build");
        let (status, body) = dispatch(&state, request).await;
        assert_eq!(status, StatusCode::OK, "{pack}: body = {body}");
        assert_eq!(body["pack"].as_str(), Some(pack), "{pack}: body = {body}");
        assert_eq!(
            body["verdicts"][0]["rule"].as_str(),
            Some(first_rule),
            "{pack}: body = {body}"
        );
        assert!(body["animations"].is_array(), "{pack}: body = {body}");
        if pack == "cnc_3_axis" {
            // A plain block has no hole and no inside corner: the rules about
            // those say so instead of passing, and the walls are listed.
            let of = |rule: &str| {
                body["verdicts"]
                    .as_array()
                    .and_then(|v| v.iter().find(|v| v["rule"] == rule))
                    .cloned()
                    .unwrap_or_default()
            };
            assert_eq!(
                of("cnc.min_hole_diameter")["verdict"]["kind"],
                "not_applicable",
                "body = {body}"
            );
            let walls = of("cnc.min_wall");
            assert_eq!(walls["verdict"]["kind"], "pass", "body = {body}");
            assert_eq!(
                walls["features"].as_array().map(Vec::len),
                Some(3),
                "one row per pair of opposite sides: {walls}"
            );
            assert_eq!(walls["features"][0]["value"], 10.0, "{walls}");
        }
    }

    // A cube's walls are vertical: casting draft is violated, and that
    // violation arrives with its explanation.
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/dfm"))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "pack": "casting" }).to_string()))
        .expect("static request must build");
    let (_, body) = dispatch(&state, request).await;
    let anims = body["animations"].as_array().cloned().unwrap_or_default();
    assert!(
        anims
            .iter()
            .any(|a| a["rule"] == "cast.draft" && a["kind"] == "mold_separation"),
        "body = {body}"
    );
}

/// A solid whose CURRENT certificate says unsound (verified, not stale) is
/// refused pre-flight with 422 `dfm_unsound_solid`: no rule measures
/// geometry the kernel itself rejects. Before this gate the stale check let
/// it through and every pack ran (a cube passes most CNC rules — a "pass"
/// on a rejected solid).
#[tokio::test]
async fn dfm_check_refuses_a_verified_unsound_solid() {
    let state = make_test_state().await;
    let (_uuid, solid_id) = seed_box_with_drifted_construction(&state, 10.0).await;
    // Verify: the full certificate is computed and cached as UNSOUND.
    let verify_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (verify_status, verify_body) = dispatch(&state, verify_req).await;
    assert_eq!(verify_status, StatusCode::OK, "body = {verify_body}");
    assert_eq!(
        verify_body["sound"].as_bool(),
        Some(false),
        "fixture must verify unsound; body = {verify_body}"
    );

    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/dfm"))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "pack": "cnc_3_axis" }).to_string()))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "DFM on a verified-unsound solid must be refused; body = {body}"
    );
    assert_eq!(
        body["error"].as_str(),
        Some("dfm_unsound_solid"),
        "body = {body}"
    );
    assert!(
        body["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("unsound"),
        "the refusal names the certificate's verdict; body = {body}"
    );
}

/// `GET .../truth` on a never-verified solid reads back `status: "stale"`
/// and `sound: false` — never a silently-recomputed passing verdict. This is
/// the core P1 change: the OLD path (`BRepModel::ground_truth`) would have
/// recomputed here and returned `sound: true` for this same fresh box.
#[tokio::test]
async fn ground_truth_reports_stale_for_a_never_verified_solid() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;

    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/truth"))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "truth GET must return 200; body = {body}"
    );
    assert_eq!(
        body["status"].as_str(),
        Some("stale"),
        "a never-verified solid must read as stale; body = {body}"
    );
    assert_eq!(
        body["sound"].as_bool(),
        Some(false),
        "a stale reading must never report sound:true; body = {body}"
    );
    assert_eq!(
        body["remedy"].as_str(),
        Some("verify_part"),
        "body = {body}"
    );
}

// =====================================================================
// Tests — import_step body-limit + server-side `path` read (#34)
// =====================================================================

/// Build a POST `/api/geometry/import_step` request with the given JSON
/// payload.
fn import_step_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/import_step")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// #34 RED-first: Axum applies an implicit 2MB `DefaultBodyLimit` to every
/// route unless it is overridden; before this fix `/api/geometry/import_step`
/// carried no override, so any inline `content` import over ~2MB was
/// rejected with a bare 413 before the handler (or the STEP parser) ever
/// saw the request — a real 16-tooth gear STEP export is already 3.3MB.
///
/// This posts a >2MB JSON body and asserts the request is NOT rejected at
/// the body-limit layer. The `content` here is deliberately NOT valid STEP
/// text — the body-size gate is what's under test, not the parser — so a
/// correct outcome is "reaches the handler and fails STEP parsing" (400
/// `invalid_parameter`), not 413. Run this test on the pre-fix router (no
/// `.route_layer(DefaultBodyLimit::max(..))` on the route) and it fails
/// with `status == 413`; the route-level override added for #34 is what
/// makes it pass.
#[tokio::test]
async fn import_step_accepts_body_over_default_2mb_limit() {
    let state = make_test_state().await;
    // > 2MB of content — well past axum's implicit 2MB default, comfortably
    // under the route's raised 256MB ceiling (see `main.rs` route table).
    let big_content = "A".repeat(3_000_000);
    let request = import_step_post(json!({ "content": big_content }));
    let (status, body) = dispatch_raw(&state, request).await;
    assert_ne!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "#34: a >2MB import_step body must not be rejected at the body-limit \
         layer (raised to 256MB for this route); got 413, body = {:?}",
        String::from_utf8_lossy(&body)
    );
}

/// #34: a `path` field is read by the SERVER, not shipped through the client
/// as inline JSON `content` — the whole point being that a caller with
/// server-local filesystem access (the MCP bridge on the same box as the
/// backend) never has to buffer a multi-hundred-MB STEP file into a JSON
/// string just to hand it to this endpoint.
///
/// Builds a real single-box STEP file on disk with the same writer the
/// export endpoint uses (`export_engine::formats::step::export_brep_to_step`),
/// imports it via `path`, and confirms it splices a solid into the live
/// model exactly like a `content` import would.
#[tokio::test]
async fn import_step_path_reads_file_serverside() {
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }

    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_step_path_test_{}.step",
        Uuid::new_v4()
    ));
    export_engine::formats::step::export_brep_to_step(&fresh_model, &tmp_path)
        .await
        .expect("STEP export of a single box must succeed");

    let state = make_test_state().await;
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(
        status,
        StatusCode::OK,
        "#34: path-based import of a real STEP file must succeed; body = {body}"
    );
    let objects = body.get("objects").and_then(Value::as_array);
    assert!(
        objects.map(|o| !o.is_empty()).unwrap_or(false),
        "#34: path-based import must splice at least one solid into the \
         model; body = {body}"
    );
}

/// Production call site for imported identity: a solid spliced into the
/// live model by `/api/geometry/import_step` must arrive with a persistent
/// id on every face and on the solid, and `imported:step` provenance —
/// otherwise `gdt_datum` / feature-control frames / mates refuse or
/// degrade on every imported face (they all key on the face PID).
#[tokio::test]
async fn import_step_route_lands_faces_with_pids_and_import_provenance() {
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!("roshera_import_pid_test_{}.step", Uuid::new_v4()));
    export_engine::formats::step::export_brep_to_step(&fresh_model, &tmp_path)
        .await
        .expect("STEP export of a single box must succeed");

    let state = make_test_state().await;
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(status, StatusCode::OK, "import must succeed; body = {body}");

    let model = state.model.read().await;
    assert_eq!(model.solids.len(), 1, "fresh session holds only the import");
    let (sid, solid) = model.solids.iter().next().expect("imported solid");
    assert!(model.solid_pid(sid).is_some(), "imported solid has a PID");
    assert_eq!(
        model.solid_provenance(sid).map(|p| p.created_by.label()),
        Some("imported:step".to_string()),
        "imported solid is tagged as imported"
    );
    let faces = &model.shells.get(solid.outer_shell).expect("shell").faces;
    assert_eq!(faces.len(), 6, "a box has six faces");
    for &f in faces {
        let pid = model
            .face_pid(f)
            .unwrap_or_else(|| panic!("imported face {f} has no PID"));
        assert_eq!(model.face_by_pid(pid), Some(f), "face PID resolves");
    }
}

/// Certified once, in the document: the import report's per-part verdicts
/// are the document's certificates -- keyed by the ids the parts have in the
/// session, agreeing with each object's perception -- not a second,
/// separately computed verdict from the importer's own scratch model.
#[tokio::test]
async fn import_step_report_carries_the_documents_certificates() {
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!("roshera_import_cert_test_{}.step", Uuid::new_v4()));
    export_engine::formats::step::export_brep_to_step(&fresh_model, &tmp_path)
        .await
        .expect("STEP export of a single box must succeed");

    let state = make_test_state().await;
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(status, StatusCode::OK, "import must succeed; body = {body}");

    let report = &body["report"];
    assert_eq!(
        report["certified"],
        json!(true),
        "the report is certified; body = {body}"
    );
    let verdicts = report["validation"].as_array().expect("validation array");
    assert_eq!(verdicts.len(), 1, "one verdict for the one part");
    let object = &body["objects"][0];
    assert_eq!(
        verdicts[0]["solid_id"], object["solid_id"],
        "the verdict names the part by its id in the document"
    );
    assert_eq!(
        verdicts[0]["sound"], object["sound"],
        "one verdict, not two"
    );
    assert_eq!(body["success"], json!(true), "a sound box imports ok");
}

/// IMP-1: an import lands whole or not at all. The route merges every solid
/// into the live model and then registers each one (UUID, name, verdict,
/// broadcast). When the client hung up partway — a 10-minute robot-arm
/// import cut at the client's timeout — axum dropped the handler future at
/// its next `.await` and the scene showed 33 of 572 parts while the model
/// held all of them.
///
/// This holds the durability-status lock (which the registration pass reads)
/// so the request stalls after its merge, drops the request the way a
/// disconnect does, releases the lock, and requires every solid the model
/// holds to end up registered.
#[tokio::test]
async fn import_step_survives_the_client_hanging_up_midway() {
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("first box must build");
        builder
            .create_box_3d(4.0, 6.0, 8.0)
            .expect("second box must build");
    }
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_hangup_test_{}.step",
        Uuid::new_v4()
    ));
    export_engine::formats::step::export_brep_to_step(&fresh_model, &tmp_path)
        .await
        .expect("STEP export of two boxes must succeed");

    let state = make_test_state().await;
    let gate = state.durability_status.write().await;
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let mut in_flight = Box::pin(build_router(state.clone()).oneshot(request));

    // Drive the request until its merge has landed (or a deadline passes),
    // then hang up.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let poll = tokio::time::timeout(std::time::Duration::from_millis(20), &mut in_flight).await;
        assert!(
            poll.is_err(),
            "the request must still be waiting on the held lock, not finished"
        );
        if state.model.read().await.solids.len() >= 2 || std::time::Instant::now() > deadline {
            break;
        }
    }
    drop(in_flight);
    drop(gate);

    // Whatever the model now holds must reach the scene.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let (held, registered) = loop {
        let ids: Vec<u32> = state
            .model
            .read()
            .await
            .solids
            .iter()
            .map(|(id, _)| id)
            .collect();
        let registered = ids
            .iter()
            .filter(|id| state.local_to_uuid.contains_key(id))
            .count();
        if (registered == ids.len() && !ids.is_empty()) || std::time::Instant::now() > deadline {
            break (ids.len(), registered);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(held, 2, "both boxes are imported");
    assert_eq!(
        registered, held,
        "every solid the model holds is registered in the scene after a hang-up"
    );
}

/// An imported ASSEMBLY reaches the browser as an assembly: every part keeps
/// its real name (not `<base> N`), and both the import response and the
/// reload snapshot carry where it sits — the assembly path, the part it is a
/// use of, which use, and the source file — plus the snapshot's soundness
/// verdict, so the model tree can draw the product structure.
#[tokio::test]
async fn import_step_route_carries_assembly_structure_to_the_browser() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../export-engine/tests/fixtures/two_cube_assembly.step");
    let state = make_test_state().await;
    let request = import_step_post(json!({
        "path": fixture.to_string_lossy().to_string(),
        "name": "fixture",
    }));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "import must succeed; body = {body}");

    let objects = body["objects"].as_array().expect("objects");
    assert_eq!(objects.len(), 2, "two uses → two parts; body = {body}");
    let mut uses: Vec<String> = Vec::new();
    for o in objects {
        let name = o["name"].as_str().unwrap_or_default();
        assert!(
            name.starts_with("cube"),
            "the part keeps its STEP name, not the import label: {name}"
        );
        let asm = &o["assembly"];
        assert_eq!(asm["path"], json!(["asm"]), "assembly path: {o}");
        assert_eq!(asm["part"], "cube");
        assert_eq!(
            asm["source"], "two_cube_assembly.step",
            "source is the file name"
        );
        uses.push(asm["occurrence"].as_str().unwrap_or_default().to_string());
    }
    uses.sort();
    assert_eq!(uses, vec!["i1".to_string(), "i2".to_string()]);

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/scene/snapshot")
        .body(Body::empty())
        .expect("static request must build");
    let (status, snap) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK);
    let snap_objects = snap["objects"].as_array().expect("snapshot objects");
    assert_eq!(snap_objects.len(), 2);
    for o in snap_objects {
        assert_eq!(
            o["assembly"]["path"],
            json!(["asm"]),
            "snapshot carries it: {o}"
        );
        assert_eq!(o["sound"], true, "the import certified each part: {o}");
    }
}

/// #34: `path` pointing at a file that does not exist must fail with a
/// typed, actionable `invalid_parameter` error — never a panic, never a
/// silent no-op.
#[tokio::test]
async fn import_step_path_missing_file_is_typed_error() {
    let state = make_test_state().await;
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_step_missing_{}.step",
        Uuid::new_v4()
    ));
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    assert!(
        status.is_client_error(),
        "#34: a missing import path must be a 4xx, not a panic/500; got {status}, body = {body}"
    );
    assert_eq!(
        body.get("error_code").and_then(Value::as_str),
        Some("invalid_parameter"),
        "#34: missing-file path import must carry the invalid_parameter code; body = {body}"
    );
}

// =====================================================================
// Tests — native .ros import route (/api/geometry/import_ros)
// =====================================================================

/// Build a POST `/api/geometry/import_ros` request with the given JSON
/// payload.
fn import_ros_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/import_ros")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// RED-first: before this route existed, the ONLY .ros surface was the
/// export arm of `/api/export` — `export_engine::formats::ros::import_ros`
/// was fully implemented but reachable from no HTTP route, so a .ros file
/// the backend itself wrote could never come back in. On the pre-fix
/// router this request 404s (no such route); the route added for the
/// import path is what makes it pass.
///
/// Builds a real single-box .ros v3.1 file on disk with the same writer
/// the export endpoint uses (`export_brep_to_ros`, GEOM snapshot on),
/// imports it via `path`, and confirms it splices a solid into the live
/// model exactly like the STEP import route does.
#[tokio::test]
async fn import_ros_path_reads_file_serverside() {
    use export_engine::formats::ros::{export_brep_to_ros, RosExportOptions, RosExportPayload};

    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }

    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_ros_path_test_{}.ros",
        Uuid::new_v4()
    ));
    export_brep_to_ros(
        RosExportPayload {
            model: &fresh_model,
            history: None,
            aipr: None,
        },
        &tmp_path,
        RosExportOptions::default(),
    )
    .await
    .expect(".ros export of a single box must succeed");

    let state = make_test_state().await;
    let request = import_ros_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(
        status,
        StatusCode::OK,
        "path-based import of a real .ros file must succeed; body = {body}"
    );
    let objects = body.get("objects").and_then(Value::as_array);
    assert!(
        objects.map(|o| !o.is_empty()).unwrap_or(false),
        "path-based .ros import must splice at least one solid into the \
         model; body = {body}"
    );
    // The route FULL-certifies every spliced solid; a freshly exported box
    // must come back sound, and `success` must report that verdict.
    assert_eq!(
        body.get("success").and_then(Value::as_bool),
        Some(true),
        ".ros import of a sound box must report success:true (the per-solid \
         certificate verdict); body = {body}"
    );
}

/// `path` pointing at a file that does not exist must fail with a typed,
/// actionable `invalid_parameter` error — never a panic, never a silent
/// no-op. (RED-first: on the pre-fix router this 404s with an EMPTY body,
/// so the `error_code` assertion fails.)
#[tokio::test]
async fn import_ros_path_missing_file_is_typed_error() {
    let state = make_test_state().await;
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!("roshera_import_ros_missing_{}.ros", Uuid::new_v4()));
    let request = import_ros_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    assert!(
        status.is_client_error(),
        "a missing .ros path must be a 4xx, not a panic/500; got {status}, body = {body}"
    );
    assert_eq!(
        body.get("error_code").and_then(Value::as_str),
        Some("invalid_parameter"),
        "missing-file .ros import must carry the invalid_parameter code; body = {body}"
    );
}

/// Neither `path` nor `filename` → the typed `missing_field` error that
/// names both accepted fields, mirroring the STEP route's contract.
#[tokio::test]
async fn import_ros_without_path_or_filename_is_missing_field() {
    let state = make_test_state().await;
    let request = import_ros_post(json!({}));
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an empty .ros import payload must be a 400; body = {body}"
    );
    assert_eq!(
        body.get("error_code").and_then(Value::as_str),
        Some("missing_field"),
        "empty .ros import payload must carry the missing_field code; body = {body}"
    );
}

/// `filename` is resolved INSIDE the export directory; a traversal
/// attempt (`..` / path separators) must be refused with a typed error
/// before any filesystem access — same guard as `/api/download/{file}`.
#[tokio::test]
async fn import_ros_filename_traversal_is_refused() {
    let state = make_test_state().await;
    for evil in ["../secrets.ros", "a/b.ros", "a\\b.ros"] {
        let request = import_ros_post(json!({ "filename": evil }));
        let (status, body) = dispatch(&state, request).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "traversal filename {evil:?} must be a 400; body = {body}"
        );
        assert_eq!(
            body.get("error_code").and_then(Value::as_str),
            Some("invalid_parameter"),
            "traversal filename {evil:?} must carry invalid_parameter; body = {body}"
        );
    }
}

/// RED-first: `.ros` v3.1 declares HIST (timeline) as a MANDATORY chunk,
/// but the `/api/export` ROS arm passed `RosExportPayload { history:
/// None, .. }` — so a part with a fully recorded live timeline exported
/// a file whose HIST chunk was EMPTY, silently implying "this model has
/// no history". This test failed before the fix (0 HIST events in the
/// file against a live timeline of recorded events) and pins:
///   1. the exported FILE carries the live branch's events (verified by
///      re-opening the raw artifact with the format's own reader, not
///      by trusting the response), and
///   2. the RESPONSE states what went into the file — including, since
///      the PROV derivation landed, one derived AI command per recorded
///      operation (prompt only where an intent facet was recorded).
#[tokio::test]
async fn export_ros_route_hist_carries_the_live_timeline() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;

    // Ground truth: the live timeline's event count for branch main,
    // read exactly the way GET /api/timeline/history reads it
    // (recorder flush barrier, then branch events).
    let _ = state.timeline_recorder.flush().await;
    let live_event_count = {
        let timeline = state.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("branch main must exist")
            .len()
    };
    assert!(
        live_event_count > 0,
        "precondition: the live-seeded part must have recorded timeline events"
    );

    // P1: clear the export staleness gate explicitly for every live
    // solid (what `verify_part` calls), so ONLY the HIST content is
    // under test here.
    let solid_ids: Vec<u32> = {
        let model = state.model.read().await;
        model.solids.iter().map(|(sid, _)| sid).collect()
    };
    for sid in solid_ids {
        let (vs, vbody) = dispatch(
            &state,
            json_get(&format!("/api/agent/parts/{sid}/perception")),
        )
        .await;
        assert_eq!(
            vs,
            StatusCode::OK,
            "precondition: verify of solid {sid} must succeed; body = {vbody}"
        );
    }

    let (status, raw) = dispatch_raw(
        &state,
        export_post(json!({ "format": "ROS", "objects": [] })),
    )
    .await;
    let text = String::from_utf8_lossy(&raw).to_string();
    assert_eq!(
        status,
        StatusCode::OK,
        "ROS export must succeed; body = {text}"
    );
    let body: Value = serde_json::from_str(&text).expect("export success body is JSON");
    let filename = body["filename"]
        .as_str()
        .expect("export response carries the filename")
        .to_string();

    // Verify from the RAW ARTIFACT: re-open the file the route just
    // wrote with the format's own reader.
    let path = std::path::PathBuf::from("./exports").join(&filename);
    let imported = export_engine::formats::ros::import_ros(&path, None)
        .await
        .expect("the exported .ros file must re-open with the format's own reader");
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        imported.timeline.len(),
        live_event_count,
        "HIST is a MANDATORY chunk carrying the timeline: the exported file must \
         contain the live branch's {live_event_count} events, not an empty manifest"
    );
    assert!(
        !imported.branches.is_empty(),
        "HIST must carry the branch manifest for the live timeline"
    );
    // PROV: commands are DERIVED from the recorded timeline — one
    // `AICommand` per recorded operation (the intent wave made intent a
    // recorded fact, so PROV can mirror the history it ships alongside).
    // A prompt appears ONLY where the operation recorded an intent
    // facet; it is never synthesised from the op kind.
    assert_eq!(
        imported.aipr.commands.len(),
        live_event_count,
        "PROV must carry one derived AI command per recorded timeline event"
    );
    for cmd in &imported.aipr.commands {
        if cmd.prompt.is_none() {
            assert_eq!(
                cmd.prompt_hash, [0u8; 32],
                "a command with no recorded intent must carry no prompt \
                 commitment either — a hash of a prompt that was never \
                 stated would be fabricated provenance"
            );
        }
    }

    // The response must state what the file carries.
    let contents = body
        .get("ros_contents")
        .cloned()
        .expect("a ROS export response must report what went into the file");
    assert_eq!(
        contents["hist_event_count"].as_u64(),
        Some(live_event_count as u64),
        "response must report the HIST event count; contents = {contents}"
    );
    assert_eq!(
        contents["prov_command_count"].as_u64(),
        Some(live_event_count as u64),
        "response must report the PROV command count; contents = {contents}"
    );
    assert!(
        contents["prov_commands_absent_reason"].is_null(),
        "PROV carries derived commands, so no absence marker may appear; \
         contents = {contents}"
    );
}

/// RED-first: the import route used `import_ros_to_brep`, which returns a
/// bare `BRepModel` — the fully-parsed HIST/PROV payload was thrown away
/// and the response said nothing about it (this test failed before the
/// fix: no `file_contents` in the body). The route must REPORT the
/// counts it read; ingesting a foreign timeline stays out of scope.
#[tokio::test]
async fn import_ros_route_reports_hist_and_prov_counts() {
    use export_engine::formats::ros::{
        export_brep_to_ros, HistData, RosExportOptions, RosExportPayload,
    };
    use export_engine::formats::timeline_chunk::BranchManifest;

    fn synth_event(branch: timeline_engine::BranchId, seq: u64) -> timeline_engine::TimelineEvent {
        timeline_engine::TimelineEvent {
            id: timeline_engine::EventId::new(),
            sequence_number: seq,
            timestamp: chrono::Utc::now(),
            author: timeline_engine::Author::System,
            operation: timeline_engine::Operation::CreatePrimitive {
                primitive_type: timeline_engine::PrimitiveType::Box,
                parameters: json!({ "size": 1.0 }),
            },
            inputs: timeline_engine::OperationInputs::default(),
            outputs: timeline_engine::OperationOutputs::default(),
            metadata: timeline_engine::EventMetadata {
                description: None,
                branch_id: branch,
                tags: vec![],
                properties: Default::default(),
            },
        }
    }

    // A real box model plus a synthetic 2-event / 1-branch HIST payload.
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }
    let main = timeline_engine::BranchId::main();
    let manifest = BranchManifest {
        id: main,
        name: "main".to_string(),
        parent: None,
        fork_point: timeline_engine::ForkPoint {
            branch_id: main,
            event_index: 0,
            timestamp: chrono::Utc::now(),
        },
        state: timeline_engine::BranchState::Active,
        metadata: timeline_engine::BranchMetadata {
            created_by: timeline_engine::Author::System,
            created_at: chrono::Utc::now(),
            purpose: timeline_engine::BranchPurpose::UserExploration {
                description: "import-count test".to_string(),
            },
            ai_context: None,
            checkpoints: vec![],
        },
        protected: true,
        hidden: false,
    };

    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!("roshera_import_ros_counts_{}.ros", Uuid::new_v4()));
    export_brep_to_ros(
        RosExportPayload {
            model: &fresh_model,
            history: Some(HistData::new(
                vec![manifest],
                vec![synth_event(main, 0), synth_event(main, 1)],
            )),
            aipr: None,
        },
        &tmp_path,
        RosExportOptions::default(),
    )
    .await
    .expect(".ros export with a HIST payload must succeed");

    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        import_ros_post(json!({ "path": tmp_path.to_string_lossy().to_string() })),
    )
    .await;
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(
        status,
        StatusCode::OK,
        ".ros import must succeed; body = {body}"
    );
    let contents = body.get("file_contents").cloned().expect(
        "import response must report what the file carried (the pre-fix route \
         threw the parsed HIST/PROV away)",
    );
    assert_eq!(
        contents["hist_event_count"].as_u64(),
        Some(2),
        "response must report the file's HIST event count; contents = {contents}"
    );
    assert_eq!(
        contents["hist_branch_count"].as_u64(),
        Some(1),
        "response must report the file's HIST branch count; contents = {contents}"
    );
    assert_eq!(
        contents["prov_command_count"].as_u64(),
        Some(0),
        "response must report the file's PROV command count; contents = {contents}"
    );
    assert!(
        contents
            .get("prov_session_id")
            .and_then(Value::as_u64)
            .is_some(),
        "response must report the file's PROV session id; contents = {contents}"
    );
}

// =====================================================================
// Tests — .ros import as a DOCUMENT (/api/documents/import_ros)
// =====================================================================

/// Build a POST `/api/documents/import_ros` request with the given JSON
/// payload.
fn import_ros_document_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/documents/import_ros")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// Round-trip scaffold shared by the document-import tests: seed a bored
/// box through the LIVE handlers (box − cylinder → 3 recorded events,
/// the boolean REFERENCING the solids the first two events minted),
/// clear the export staleness gate, export a `.ros` via `/api/export`,
/// and return the exported file's path plus the pre-export
/// `(event id, sequence_number)` pairs of branch `main` — the ground
/// truth an import must reproduce verbatim.
async fn export_live_document_to_ros(state: &AppState) -> (std::path::PathBuf, Vec<(String, u64)>) {
    let _drill = seed_bored_box_live(state).await;
    let _ = state.timeline_recorder.flush().await;
    let originals: Vec<(String, u64)> = {
        let timeline = state.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("branch main must exist")
            .iter()
            .map(|e| (e.id.to_string(), e.sequence_number))
            .collect()
    };
    assert!(
        originals.len() >= 3,
        "precondition: the live-seeded part must have recorded several operations"
    );

    // Clear the export staleness gate for every live solid (what
    // `verify_part` calls), exactly as the export HIST test does.
    let solid_ids: Vec<u32> = {
        let model = state.model.read().await;
        model.solids.iter().map(|(sid, _)| sid).collect()
    };
    for sid in solid_ids {
        let (vs, vbody) = dispatch(
            state,
            json_get(&format!("/api/agent/parts/{sid}/perception")),
        )
        .await;
        assert_eq!(
            vs,
            StatusCode::OK,
            "precondition: verify of solid {sid} must succeed; body = {vbody}"
        );
    }

    let (status, raw) = dispatch_raw(
        state,
        export_post(json!({ "format": "ROS", "objects": [] })),
    )
    .await;
    let text = String::from_utf8_lossy(&raw).to_string();
    assert_eq!(
        status,
        StatusCode::OK,
        "ROS export must succeed; body = {text}"
    );
    let body: Value = serde_json::from_str(&text).expect("export success body is JSON");
    let filename = body["filename"]
        .as_str()
        .expect("export response carries the filename")
        .to_string();
    (
        std::path::PathBuf::from("./exports").join(&filename),
        originals,
    )
}

/// RED-first (document import, test 1): `/api/geometry/import_ros`
/// reports the HIST payload and then DISCARDS it — a provenance-bearing
/// file imports as a bare geometry splice. The document-import route
/// must instead create a fresh document, persist the imported events
/// under it, and activate it, with every event's `sequence_number`
/// byte-identical — persistent ids derive from `evt:{sequence_number}`,
/// so a fresh document with verbatim sequences preserves every pid (no
/// merge, no resequencing, no id collisions). On the pre-fix router this
/// route does not exist, so the request 404s.
#[tokio::test]
async fn import_ros_document_preserves_event_ids_and_sequences() {
    let state = make_test_state().await;
    let (path, originals) = export_live_document_to_ros(&state).await;

    let (status, body) = dispatch(
        &state,
        import_ros_document_post(json!({ "path": path.to_string_lossy().to_string() })),
    )
    .await;
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        status,
        StatusCode::OK,
        ".ros document import must succeed; body = {body}"
    );
    let doc_id = body["document"]["id"]
        .as_str()
        .expect("document import must return the new document's id")
        .to_string();
    assert_ne!(
        doc_id,
        crate::durability::DURABILITY_SESSION_ID,
        "import must mint a NEW document, never merge into the default one"
    );
    assert_eq!(
        body["file_contents"]["hist_event_count"].as_u64(),
        Some(originals.len() as u64),
        "response must report the file's HIST event count; body = {body}"
    );

    // The imported document is now ACTIVE; its timeline must carry the
    // SAME events — same count, same sequence numbers, same event ids.
    assert_eq!(
        state.active_document.read().await.clone(),
        doc_id,
        "import must activate the new document through documents::activate"
    );
    let rehydrated: Vec<(String, u64)> = {
        let timeline = state.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("branch main must exist in the imported document")
            .iter()
            .map(|e| (e.id.to_string(), e.sequence_number))
            .collect()
    };
    assert_eq!(
        rehydrated, originals,
        "the imported document's timeline must carry the exported events verbatim \
         (same count, same sequence numbers, same ids) — persistent ids derive from \
         evt:{{sequence_number}}, so any resequencing breaks every recorded pid; \
         body = {body}"
    );
}

/// The identity test — the point of the whole design: the seeded boolean
/// difference REFERENCES the box and cylinder minted by earlier events
/// (persistent ids derived from their sequence numbers). Because import
/// rehydrates into a FRESH document with sequences preserved, the
/// imported document must REPLAY to the same model — the boolean's
/// operand references resolve and the 3-radius bore re-derives — rather
/// than to dangling references. The response must say the replay was
/// clean in the durability vocabulary (`active`, never a silent partial).
#[tokio::test]
async fn import_ros_document_replay_resolves_persistent_id_references() {
    let state = make_test_state().await;
    let (path, originals) = export_live_document_to_ros(&state).await;

    let (status, body) = dispatch(
        &state,
        import_ros_document_post(json!({ "path": path.to_string_lossy().to_string() })),
    )
    .await;
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        status,
        StatusCode::OK,
        ".ros document import must succeed; body = {body}"
    );
    assert_eq!(
        body["history"]["state"].as_str(),
        Some("active"),
        "the imported HIST must replay cleanly and say so in the durability \
         vocabulary (state=active, not quarantined); body = {body}"
    );
    assert_eq!(
        body["history"]["events_replayed"].as_u64(),
        Some(originals.len() as u64),
        "every imported event must replay — a partial replay is a quarantine, \
         not a success; body = {body}"
    );
    assert_eq!(
        body["success"].as_bool(),
        Some(true),
        "a clean full replay must report success:true; body = {body}"
    );

    // The live model IS the imported document now: exactly one solid
    // (the boolean consumed both operands) with the drilled bore intact.
    let solid_count = {
        let model = state.model.read().await;
        model.solids.iter().count()
    };
    assert_eq!(
        solid_count, 1,
        "the imported document must replay to the boolean RESULT (operands \
         consumed) — operand references resolved, not dangled; body = {body}"
    );
    let bore = live_bore_radius(&state)
        .await
        .expect("the imported document's model must carry the drilled bore wall");
    assert!(
        (bore - 3.0).abs() < 1e-9,
        "the bore must re-derive at its recorded radius after import; got {bore}"
    );
}

/// A file with an EMPTY HIST (bare geometry snapshot) must still import —
/// as a document with NO history — and say that plainly (`history.state`
/// = "empty", zero events). It must NOT be refused, and NO events may be
/// fabricated from the GEOM snapshot; the snapshot's presence is reported
/// so nothing is silently dropped.
#[tokio::test]
async fn import_ros_document_empty_hist_imports_as_empty_document() {
    use export_engine::formats::ros::{export_brep_to_ros, RosExportOptions, RosExportPayload};

    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_ros_doc_empty_{}.ros",
        Uuid::new_v4()
    ));
    export_brep_to_ros(
        RosExportPayload {
            model: &fresh_model,
            history: None,
            aipr: None,
        },
        &tmp_path,
        RosExportOptions::default(),
    )
    .await
    .expect(".ros export of a bare snapshot must succeed");

    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        import_ros_document_post(json!({ "path": tmp_path.to_string_lossy().to_string() })),
    )
    .await;
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(
        status,
        StatusCode::OK,
        "an empty-HIST .ros file must still import as a document; body = {body}"
    );
    assert_eq!(
        body["file_contents"]["hist_event_count"].as_u64(),
        Some(0),
        "response must report ZERO imported events, never events fabricated \
         from the GEOM snapshot; body = {body}"
    );
    assert_eq!(
        body["history"]["state"].as_str(),
        Some("empty"),
        "an empty HIST must be said plainly in the durability vocabulary; \
         body = {body}"
    );
    assert_eq!(
        body["success"].as_bool(),
        Some(true),
        "an empty-HIST import is a SUCCESSFUL import of an empty document; \
         body = {body}"
    );
    assert_eq!(
        body["geom_snapshot"]["present"].as_bool(),
        Some(true),
        "the file's GEOM snapshot must be reported, not silently dropped; \
         body = {body}"
    );

    // The document exists in the registry and is the active one.
    let doc_id = body["document"]["id"]
        .as_str()
        .expect("document import must return the new document's id")
        .to_string();
    let (ls, lbody) = dispatch(&state, json_get("/api/documents")).await;
    assert_eq!(ls, StatusCode::OK, "document list must 200; body = {lbody}");
    let entry = lbody
        .as_array()
        .expect("documents list is an array")
        .iter()
        .find(|d| d["id"].as_str() == Some(doc_id.as_str()))
        .cloned()
        .expect("the imported document must be listed in the registry");
    assert_eq!(
        entry["active"].as_bool(),
        Some(true),
        "the imported document must be the active one; list = {lbody}"
    );
}

// =====================================================================
// #29 — mould a LIVE-created part end-to-end (diagnostic + gate)
// =====================================================================

/// Helper: POST a JSON body to a URI through the live router.
fn json_post(uri: &str, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri.to_string())
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

fn json_get(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri.to_string())
        .body(Body::empty())
        .expect("static request must build")
}

/// Build a bored box **purely through the live geometry handlers** (the
/// ActiveModel path the MCP/REST agent tools flow through): box − cylinder,
/// recorded onto branch `main` by the attached `TimelineRecorder`. Returns the
/// `create_cylinder_3d` event UUID (the drill), whose `radius` a mould targets.
async fn seed_bored_box_live(state: &AppState) -> String {
    let (bs, bbody) = dispatch(
        state,
        json_post(
            "/api/geometry/box",
            json!({"width": 20.0, "depth": 20.0, "height": 20.0}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");
    let box_uuid = bbody["object"]["id"].as_str().expect("box id").to_string();

    let (cs, cbody) = dispatch(
        state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [0.0, 0.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 22.0}),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "cyl create must 200; body = {cbody}");
    let cyl_uuid = cbody["object"]["id"].as_str().expect("cyl id").to_string();

    let (os, obody) = dispatch(
        state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": box_uuid, "object_b": cyl_uuid}),
        ),
    )
    .await;
    assert_eq!(os, StatusCode::OK, "boolean must 200; body = {obody}");

    // Discover the drill event UUID exactly as an agent would — through the
    // dependency-graph projection over the live-recorded branch.
    let (ds, dbody) = dispatch(state, json_get("/api/timeline/dependency-graph/main")).await;
    assert_eq!(
        ds,
        StatusCode::OK,
        "dep-graph/main must 200; body = {dbody}"
    );
    dbody["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|n| n["operation_type"].as_str() == Some("create_cylinder_3d"))
        .and_then(|n| n["id"].as_str())
        .expect("the live-recorded drill event must be addressable")
        .to_string()
}

/// The smallest-radius cylindrical face of the live `state.model` — the drilled
/// bore's inner wall. Measured off the analytic `Cylinder` surface, not from the
/// mould response, so it proves the LIVE model (not a scratch model) re-derived.
async fn live_bore_radius(state: &AppState) -> Option<f64> {
    use geometry_engine::primitives::surface::Cylinder;
    let model = state.model.read().await;
    let mut best: Option<f64> = None;
    for (fid, _face) in model.faces.iter() {
        let Some(face) = model.faces.get(fid) else {
            continue;
        };
        let Some(surf) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        if let Some(cyl) = surf.as_any().downcast_ref::<Cylinder>() {
            if best.is_none_or(|r| cyl.radius < r) {
                best = Some(cyl.radius);
            }
        }
    }
    best
}

/// `GET /api/timeline/material-change/{branch}` (2026-11-24): where material
/// changed between two steps, from the rebuilt states. A box, then a
/// cylinder, then their difference: from the box's step to the cut's step,
/// exactly one region is REMOVED, bounded by a cylinder, and the exact volume
/// fell by the hole's pi r^2 h. Refused, never guessed: from >= to, and an
/// unknown step.
#[tokio::test]
async fn material_change_between_two_steps_finds_the_drilled_hole() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let (_, dg) = dispatch(&state, json_get("/api/timeline/dependency-graph/main")).await;
    let nodes = dg["nodes"].as_array().cloned().unwrap_or_default();
    let seq_of = |kind: &str| {
        nodes
            .iter()
            .find(|n| {
                n["operation_type"]
                    .as_str()
                    .is_some_and(|k| k.contains(kind))
            })
            .and_then(|n| n["sequence_number"].as_u64())
            .unwrap_or_else(|| panic!("no '{kind}' step in {nodes:?}"))
    };
    // "Before" is the step just before the cylinder: a live box is recorded as
    // create (centred on the origin) THEN placed, so its create step is not
    // yet the block the hole is drilled in.
    let (block, cut) = (seq_of("cylinder") - 1, seq_of("boolean"));

    let (s, body) = dispatch(
        &state,
        json_get(&format!(
            "/api/timeline/material-change/main?from={block}&to={cut}&n=20"
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let regions = body["regions"].as_array().cloned().unwrap_or_default();
    assert_eq!(regions.len(), 1, "one change: {body}");
    assert_eq!(regions[0]["kind"], "removed", "{body}");
    let surface = regions[0]["surface"].as_str().unwrap_or("").to_lowercase();
    assert!(surface.contains("cylind"), "named by its wall: {body}");
    // r = 3 through a 20 mm block: the exact volume falls by pi * 9 * 20.
    let exact = std::f64::consts::PI * 9.0 * 20.0;
    let dv = body["volume_change_mm3"].as_f64().unwrap_or(0.0);
    assert!(
        (dv + exact).abs() / exact < 0.01,
        "exact volume change {dv} vs -{exact}: {body}"
    );
    assert!(
        body["cell_mm"].as_f64().unwrap_or(0.0) > 0.0,
        "the cell size is stated"
    );

    for (q, why) in [
        (format!("from={cut}&to={block}"), "from must be earlier"),
        (format!("from={block}&to=9999"), "unknown step"),
    ] {
        let (s, body) = dispatch(
            &state,
            json_get(&format!("/api/timeline/material-change/main?{q}")),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{why}: {body}");
    }
}

/// A 20 x 20 x 10 block with a 6 mm through hole, built through the live
/// geometry routes (recorded onto `main`).
async fn seed_drilled_block_for_rebuild_check(state: &AppState) {
    let (bs, bbody) = dispatch(
        state,
        json_post(
            "/api/geometry/box",
            json!({"width": 20.0, "depth": 20.0, "height": 10.0}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");
    let block = bbody["object"]["id"].as_str().expect("box id").to_string();
    let (cs, cbody) = dispatch(
        state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [0.0, 0.0, -6.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 22.0}),
        ),
    )
    .await;
    assert_eq!(
        cs,
        StatusCode::OK,
        "cylinder create must 200; body = {cbody}"
    );
    let drill = cbody["object"]["id"].as_str().expect("cyl id").to_string();
    let (os, obody) = dispatch(
        state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": block, "object_b": drill}),
        ),
    )
    .await;
    assert_eq!(os, StatusCode::OK, "boolean must 200; body = {obody}");
}

/// RED→GREEN (P6, 2026-12-08) — the Map's "Rebuild & certify" calls
/// `POST /api/timeline/rebuild-check/{branch}`, which the server never
/// mounted (the app got a 404). The recipe of a drilled block, replayed into
/// a fresh model, measures the same as the live part: one part, no
/// difference, the same exact volume.
#[tokio::test]
async fn rebuild_check_of_a_box_and_hole_is_identical() {
    let state = make_test_state().await;
    seed_drilled_block_for_rebuild_check(&state).await;
    let _ = state.timeline_recorder.settle().await;
    {
        // The pairing this test exercises is the persistent-id one, which
        // holds after a restart too (not the recorded-id remap).
        let model = state.model.read().await;
        let solids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
        assert_eq!(solids.len(), 1, "one live solid after the cut");
        assert!(
            model.solid_pid(solids[0]).is_some(),
            "the drilled block carries a persistent id"
        );
    }

    let (s, body) = dispatch(
        &state,
        json_post("/api/timeline/rebuild-check/main", json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "rebuild-check must 200; body = {body}");
    assert_eq!(body["identical"], json!(true), "body = {body}");
    let parts = body["parts"].as_array().cloned().unwrap_or_default();
    assert_eq!(parts.len(), 1, "one part; body = {body}");
    assert_eq!(
        parts[0]["differences"].as_array().map(Vec::len),
        Some(0),
        "no difference; body = {body}"
    );
    assert!(
        body["steps_replayed"].as_u64().unwrap_or(0) >= 2,
        "the box, the drill and the cut replayed; body = {body}"
    );
    let live = parts[0]["live"]["volume"].as_f64().expect("live volume");
    let rebuilt = parts[0]["rebuilt"]["volume"]
        .as_f64()
        .expect("rebuilt volume");
    assert!(
        (live - rebuilt).abs() <= 1e-9 * live.abs(),
        "live {live} vs rebuilt {rebuilt}; body = {body}"
    );
    // The hole really is in it: the block's volume less the drill's.
    let block = 20.0 * 20.0 * 10.0;
    assert!(
        live < block - 200.0,
        "the hole must be cut ({live}); body = {body}"
    );
    assert_eq!(parts[0]["live"]["sound"], json!(true), "body = {body}");
}

/// The live part moved by 1 mm with nothing recorded is no longer what its
/// recipe rebuilds: the check says it differs and names the box.
#[tokio::test]
async fn rebuild_check_reports_a_difference() {
    use geometry_engine::operations::transform::{transform_solid, TransformOptions};
    let state = make_test_state().await;
    seed_drilled_block_for_rebuild_check(&state).await;
    let _ = state.timeline_recorder.settle().await;
    {
        let mut model = state.model.write().await;
        let solids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
        assert_eq!(solids.len(), 1, "one live solid after the cut");
        let recorder = model.attach_recorder(None);
        transform_solid(
            &mut model,
            solids[0],
            geometry_engine::math::Matrix4::from_translation(&Vector3::new(1.0, 0.0, 0.0)),
            TransformOptions::default(),
        )
        .expect("an unrecorded 1 mm move must apply");
        model.attach_recorder(recorder);
    }

    let (s, body) = dispatch(
        &state,
        json_post("/api/timeline/rebuild-check/main", json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "rebuild-check must 200; body = {body}");
    assert_eq!(body["identical"], json!(false), "body = {body}");
    let differences: Vec<String> = body["parts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .flat_map(|p| p["differences"].as_array().cloned().unwrap_or_default())
        .filter_map(|d| d.as_str().map(str::to_string))
        .collect();
    assert!(
        differences.iter().any(|d| d.contains("box")),
        "the bounding box must be named; differences = {differences:?}"
    );
    assert!(
        !differences.iter().any(|d| d.contains("volume")),
        "a move keeps the volume; differences = {differences:?}"
    );
}

/// The live model is the RECORDING branch's part: a rebuild check of another
/// branch would compare two different histories, so it is refused, typed.
#[tokio::test]
async fn rebuild_check_of_a_branch_the_live_model_is_not_on_is_refused() {
    let state = make_test_state().await;
    seed_drilled_block_for_rebuild_check(&state).await;
    let _ = state.timeline_recorder.settle().await;
    let (bs, bbody) = dispatch(
        &state,
        json_post("/api/branches", json!({"name": "rebuild-check-side"})),
    )
    .await;
    assert_eq!(
        bs,
        StatusCode::OK,
        "branch create must succeed; body = {bbody}"
    );
    let side = bbody["id"]
        .as_str()
        .expect("the new branch's id")
        .to_string();

    let (s, body) = dispatch(
        &state,
        json_post(&format!("/api/timeline/rebuild-check/{side}"), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "body = {body}");
    assert_eq!(
        body["error_code"].as_str(),
        Some("branch_replay_refused"),
        "body = {body}"
    );
}

/// RED→GREEN (2026-11-24) — the dependency graph covers the WHOLE branch. The
/// handler read only the first 100 events (`Some(100)`), silently: on a longer
/// history every later feature, and every edge into it, was missing, and a
/// rebuild plan from an early event omitted the features downstream of event
/// 100 -- "no downstream impact" for features that would be dirtied. Seeds 100
/// boxes, then a box, a cylinder and their boolean (events 101-103).
#[tokio::test]
async fn dependency_graph_covers_every_event_past_one_hundred() {
    let state = make_test_state().await;
    for i in 0..100 {
        let (s, body) = dispatch(
            &state,
            json_post(
                "/api/geometry/box",
                json!({"width": 1.0 + f64::from(i) * 0.01, "depth": 1.0, "height": 1.0}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box {i} must 200; body = {body}");
    }
    let _drill = seed_bored_box_live(&state).await;

    let (ds, dbody) = dispatch(&state, json_get("/api/timeline/dependency-graph/main")).await;
    assert_eq!(
        ds,
        StatusCode::OK,
        "dep-graph/main must 200; body = {dbody}"
    );
    let nodes = dbody["nodes"].as_array().cloned().unwrap_or_default();
    assert!(
        nodes.len() >= 103,
        "every recorded event must be a node: got {} (the first 100 only?)",
        nodes.len()
    );
    let boolean = nodes
        .iter()
        .find(|n| {
            n["operation_type"]
                .as_str()
                .is_some_and(|k| k.contains("boolean"))
        })
        .and_then(|n| n["id"].as_str())
        .map(str::to_string)
        .expect("the boolean (event ~103) must be a node");
    let into_boolean = dbody["edges"]
        .as_array()
        .map(|es| {
            es.iter()
                .filter(|e| e["to"].as_str() == Some(boolean.as_str()))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        into_boolean, 2,
        "the boolean depends on its box and its cylinder; body edges = {}",
        dbody["edges"]
    );
}

/// #29 RED→GREEN — `GET /api/timeline/sessions` must list the LIVE session that
/// backs a part built purely through the live geometry tools. Before the wiring
/// there was no such route (404) and no session for the live path ("sessions is
/// empty while parts exist"); an agent could not discover a handle to mould.
#[tokio::test]
async fn sessions_endpoint_lists_the_live_session_for_a_live_created_part() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;

    let (ss, sbody) = dispatch(&state, json_get("/api/timeline/sessions")).await;
    assert_eq!(
        ss,
        StatusCode::OK,
        "#29: GET /api/timeline/sessions must be a real route; body = {sbody}"
    );
    assert!(
        sbody["count"].as_u64().unwrap_or(0) >= 1,
        "#29: a live-created part must surface at least one addressable session; body = {sbody}"
    );
    let live = sbody["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|s| s["kind"].as_str() == Some("live") && s["branch_id"].as_str() == Some("main"))
        .expect("#29: the live session backing branch main must be listed");
    // The listed id must be the stable, deterministic live-session id for main.
    let expected =
        crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main()).to_string();
    assert_eq!(
        live["session_id"].as_str(),
        Some(expected.as_str()),
        "#29: the live session id must be the stable derived id for the branch; body = {sbody}"
    );
}

/// #29 RED→GREEN — the payoff the live smoke test could NOT do: a part created
/// via the live tools is moulded END-TO-END addressing it BY BRANCH (no session
/// UUID to discover — the same way dependency-graph/main + rebuild-certificate/
/// main address it). The bore re-derives in the LIVE model, stays sound, the
/// original event is append-only unchanged, and the certificate reports the
/// dependents.
#[tokio::test]
async fn mould_a_live_created_part_by_branch_end_to_end() {
    let state = make_test_state().await;
    let drill_id = seed_bored_box_live(&state).await;

    // Baseline: the live bore is the 3.0-radius drill.
    let r0 = live_bore_radius(&state).await.expect("a drilled bore face");
    assert!(
        (r0 - 3.0).abs() < 1e-6,
        "baseline live bore radius must be 3.0, got {r0}"
    );

    // Mould the drill radius 3 -> 8 addressing the live part BY BRANCH — no
    // `session_id`. Pre-#29 this was rejected (session_id was required).
    let (ms, mbody) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/mould",
            json!({
                "branch_id": "main",
                "target_event_id": drill_id,
                "parameter": "radius",
                "value": 8.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        ms,
        StatusCode::OK,
        "#29: a branch-addressed mould of a live part must apply; body = {mbody}"
    );
    assert_eq!(
        mbody["status"].as_str(),
        Some("MouldApplied"),
        "body = {mbody}"
    );
    assert_eq!(
        mbody["is_sound"].as_bool(),
        Some(true),
        "#29: the re-derived model must be sound; body = {mbody}"
    );
    assert_eq!(
        mbody["model_reconciled"].as_bool(),
        Some(true),
        "#29: the LIVE model must be reconciled by the mould; body = {mbody}"
    );
    assert_eq!(
        mbody["original_event_preserved"].as_bool(),
        Some(true),
        "#29: append-only — the targeted event must be unchanged; body = {mbody}"
    );

    // The certificate must report the downstream re-derivation: the drill
    // rebuilt and the boolean rebuilt.
    let verdicts = mbody["certificate"]["verdicts"]
        .as_array()
        .expect("certificate verdicts");
    let cyl_rebuilt = verdicts.iter().any(|v| {
        v["kind"].as_str() == Some("create_cylinder_3d") && v["status"].as_str() == Some("rebuilt")
    });
    let bool_rebuilt = verdicts.iter().any(|v| {
        v["kind"].as_str() == Some("boolean_difference") && v["status"].as_str() == Some("rebuilt")
    });
    assert!(
        cyl_rebuilt && bool_rebuilt,
        "#29: certificate must report the drill + boolean rebuilt; verdicts = {verdicts:?}"
    );

    // THE PAYOFF: the LIVE model's bore re-derived to the new 8.0 radius.
    let r1 = live_bore_radius(&state)
        .await
        .expect("a drilled bore face after mould");
    assert!(
        (r1 - 8.0).abs() < 1e-6,
        "#29: the live bore must re-derive to radius 8, got {r1}"
    );

    // Append-only, verified at the log: the original drill event still records
    // radius 3.0 (the mould is a separate appended correcting event). Also the
    // rebuild-certificate/main and mould now agree on the SAME live state.
    let (hs, hbody) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(hs, StatusCode::OK, "history must 200; body = {hbody}");
    let drill_still_3 = hbody.as_array().expect("history array").iter().any(|e| {
        e["id"].as_str() == Some(drill_id.as_str())
            && serde_json::to_string(e).unwrap_or_default().contains("3.0")
    });
    assert!(
        drill_still_3,
        "#29: the original drill event must be unchanged (radius 3.0) — append-only; \
         history = {hbody}"
    );
}

/// #29 back-compat — an explicit `session_id` (a real UI session, and what the
/// MCP tool sends per-call) still moulds the live part. The join adds the
/// no-session branch path without breaking the existing session-keyed path.
#[tokio::test]
async fn mould_a_live_created_part_explicit_session_still_works() {
    let state = make_test_state().await;
    let drill_id = seed_bored_box_live(&state).await;

    let (ms, mbody) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/mould",
            json!({
                "session_id": Uuid::new_v4().to_string(),
                "branch_id": "main",
                "target_event_id": drill_id,
                "parameter": "radius",
                "value": 8.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        ms,
        StatusCode::OK,
        "#29: an explicit-session mould must still apply; body = {mbody}"
    );
    assert_eq!(mbody["is_sound"].as_bool(), Some(true), "body = {mbody}");
    let r1 = live_bore_radius(&state)
        .await
        .expect("a drilled bore face after mould");
    assert!(
        (r1 - 8.0).abs() < 1e-6,
        "#29: explicit-session mould must also re-derive the live bore to 8, got {r1}"
    );
}

// =====================================================================
// Tests — piecewise-analytic revolve (typed profile_segments, spec
// 2026-07-19 Slice B) through the live router
// =====================================================================

/// The mixed nozzle-style typed profile (closed after auto-close; axis at
/// r = 0): bottom cap line, chamber wall line, off-axis throat arc,
/// converging cone line, NURBS bell, top cap line, axis closure line.
fn typed_nozzle_segments() -> Value {
    json!([
        {"type": "line", "start": [0.0, 0.0], "end": [5.0, 0.0]},
        {"type": "line", "start": [5.0, 0.0], "end": [5.0, 3.0]},
        {"type": "arc", "center": [6.0, 3.0], "radius": 1.0,
         "start_angle": std::f64::consts::PI,
         "end_angle": std::f64::consts::FRAC_PI_2, "ccw": false},
        {"type": "line", "start": [6.0, 4.0], "end": [4.0, 6.0]},
        {"type": "nurbs", "degree": 3,
         "control_points": [[4.0, 6.0], [3.5, 6.8], [2.6, 6.2], [2.0, 7.0]],
         "knots": [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]},
        {"type": "line", "start": [2.0, 7.0], "end": [0.0, 7.0]},
        // No axis-closure segment: the loop auto-closes (0,7) → (0,0).
    ])
}

/// Slice B wire gate: a typed `profile_segments` POST routes to the STRICT
/// piecewise-analytic kernel path and the resulting solid carries the exact
/// per-segment face census — one Cylinder, one Cone, one Torus, one
/// SurfaceOfRevolution, two Plane caps — never `segments`× faceted bands.
#[tokio::test]
async fn revolve_typed_segments_routes_to_exact_face_census() {
    use geometry_engine::primitives::surface::SurfaceType;

    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile_segments": typed_nozzle_segments(),
                "segments": 48,
                "name": "typed nozzle",
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "typed profile_segments revolve must succeed; body = {body}"
    );
    assert_eq!(body["success"], true, "body = {body}");
    let solid_id = body["solid_id"]
        .as_u64()
        .expect("solid_id must be a number") as u32;

    let model = state.model.read().await;
    let solid = model.solids.get(solid_id).expect("revolved solid exists");
    let shell = model.shells.get(solid.outer_shell).expect("shell");
    let mut kinds: Vec<SurfaceType> = Vec::new();
    for &fid in &shell.faces {
        let f = model.faces.get(fid).expect("face");
        let s = model.surfaces.get(f.surface_id).expect("surface");
        kinds.push(s.surface_type());
    }
    let count = |want: SurfaceType| kinds.iter().filter(|&&k| k == want).count();
    assert_eq!(
        count(SurfaceType::Torus),
        1,
        "arc segment → exactly one exact Torus band; got {kinds:?}"
    );
    assert_eq!(
        count(SurfaceType::Cylinder),
        1,
        "vertical line → one Cylinder band; got {kinds:?}"
    );
    assert_eq!(
        count(SurfaceType::Cone),
        1,
        "sloped line → one Cone band; got {kinds:?}"
    );
    assert_eq!(
        count(SurfaceType::SurfaceOfRevolution),
        1,
        "NURBS segment → one smooth revolved wall; got {kinds:?}"
    );
    assert_eq!(count(SurfaceType::Plane), 2, "two cap discs; got {kinds:?}");
    assert_eq!(
        kinds.len(),
        6,
        "one face per non-axis segment, not ×48 angular patches; got {kinds:?}"
    );
}

/// Slice B honest refusal: typed segments at a partial angle refuse loudly
/// (analytic bands are full-revolve-only) — never a silent facet fallback
/// for a profile the caller declared analytic.
#[tokio::test]
async fn revolve_typed_segments_partial_angle_refuses_400() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile_segments": typed_nozzle_segments(),
                "angle_deg": 180.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "typed + partial angle must refuse; body = {body}"
    );
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("full-360"),
        "refusal must NAME the full-revolve-only limitation; error = {err:?}"
    );
}

/// Slice B honest refusal: typed segments are mutually exclusive with the
/// smooth/bore/wall fitting modes (which consume the sampled polyline).
#[tokio::test]
async fn revolve_typed_segments_with_smooth_refuses_400() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile_segments": typed_nozzle_segments(),
                "smooth": true,
                "bore_radius": 1.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "typed + smooth must refuse; body = {body}"
    );
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("mutually exclusive"),
        "refusal must name the exclusivity; error = {err:?}"
    );
}

// =====================================================================
// Tests — revolve accepted-but-ignored parameters (the helical lie)
// =====================================================================

/// A V-thread meridian: a solid shaft of core radius 4 whose flank
/// rises to a crest radius of 5 once per 2 mm of height, six teeth
/// tall. Sent WITH `pitch`/`turns` this is what an agent means by
/// "cut me a thread"; sent without, it is a plain axisymmetric
/// sawtooth ring — which is exactly what the endpoint used to build
/// while reporting success.
fn v_thread_meridian() -> Value {
    let mut profile = vec![json!([0.0, 0.0]), json!([4.0, 0.0])];
    for tooth in 0..6 {
        let z0 = 2.0 * tooth as f64;
        profile.push(json!([5.0, z0 + 1.0]));
        profile.push(json!([4.0, z0 + 2.0]));
    }
    profile.push(json!([0.0, 12.0]));
    Value::Array(profile)
}

/// THE CERTIFIED THREAD LIE (measured 2026-08-09). `POST
/// /api/geometry/revolve` with a V-thread profile and
/// `"pitch": 2.0, "turns": 6` returned HTTP 200 with a SOUND
/// certificate and volume 177.994 — the volume of the PLAIN
/// revolution ring (oracle 178.024). Both helical parameters were
/// parsed by nobody: `pitch`/`turns` appear nowhere in `api-server`,
/// and the sampled arm reaches `revolve_meridian`, which never reads
/// `RevolveOptions::pitch`. The caller asked for a thread, got a ring,
/// and was told the ring was sound.
///
/// `pitch` and `turns` now build the thread
/// (`revolve_with_pitch_and_turns_builds_the_thread`). This request still names
/// `segments`, which says how a plain revolve is made: it is refused by name.
/// Silence is the one forbidden outcome.
#[tokio::test]
async fn revolve_pitch_refuses_instead_of_silently_plain_revolving() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": v_thread_meridian(),
                "pitch": 2.0,
                "turns": 6,
                "segments": 48,
                "name": "M10 thread",
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a pitch/turns revolve must REFUSE, never return a plain revolution \
         certified sound; body = {body}"
    );
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("helical"),
        "refusal must name the helical capability gap; error = {err:?}"
    );
    assert!(
        err.contains("pitch"),
        "refusal must name the parameter it refused; error = {err:?}"
    );
    // No partial mutation: the refusal lands before any kernel write.
    let model = state.model.read().await;
    assert_eq!(
        model.solids.len(),
        0,
        "a refused revolve must not leave a solid behind"
    );
}

/// `turns` alone is just as much a lie as `pitch`: `"turns": 6` means
/// a 2160° sweep, which silently contradicts `angle_deg`'s 360°
/// default. A thread needs both, so one without the other is refused.
#[tokio::test]
async fn revolve_turns_alone_refuses() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": v_thread_meridian(),
                "turns": 6,
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "'turns' with no 'pitch' must still refuse; body = {body}"
    );
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("turns"),
        "refusal must name 'turns'; error = {err:?}"
    );
}

/// The ridge of an M8-like thread: its section, clear of the axis.
fn thread_ridge() -> [[f64; 2]; 4] {
    [[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]]
}

/// What a point of the ridge's section sweeps is its angle times its distance
/// from the axis, whatever the pitch: here ∫ρ·w(ρ)dρ over the trapezoid, by
/// Simpson, which is exact for it.
fn thread_ridge_volume(turns: f64) -> f64 {
    let w = |r: f64| 1.05 + (0.15 - 1.05) * (r - 3.2) / 0.8;
    let f = |r: f64| r * w(r);
    0.8 / 6.0 * (f(3.2) + 4.0 * f(3.6) + f(4.0)) * turns * std::f64::consts::TAU
}

/// `pitch` and `turns` build the thread itself: whole turns and a part turn,
/// either hand, its volume the closed form's and its height the pitch's.
#[tokio::test]
async fn revolve_with_pitch_and_turns_builds_the_thread() {
    for (turns, left) in [(1.0, false), (8.5, false), (3.25, true)] {
        let state = make_test_state().await;
        let (status, body) = dispatch(
            &state,
            json_post(
                "/api/geometry/revolve",
                json!({
                    "profile": thread_ridge(), "pitch": 1.25, "turns": turns,
                    "left_handed": left, "name": "ridge",
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{turns} turns; body = {body}");
        let volume = body["perception"]["volume"].as_f64().expect("a volume");
        let oracle = thread_ridge_volume(turns);
        assert!(
            (volume - oracle).abs() <= 1e-9 * oracle,
            "{turns} turns enclose {volume}, not {oracle}"
        );
        let model = state.model.read().await;
        assert_eq!(model.solids.len(), 1);
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for (_, v) in model.vertices.iter() {
            low = low.min(v.position[2]);
            high = high.max(v.position[2]);
        }
        let rise = 1.25 * turns;
        let (l, h) = if left {
            (-rise, 1.05)
        } else {
            (0.0, rise + 1.05)
        };
        assert!(
            (low - l).abs() < 1e-9 && (high - h).abs() < 1e-9,
            "{turns} turns, left {left}: z runs {low} to {high}, not {l} to {h}"
        );
    }
}

/// The recipe of a thread asks the route for the same thread again.
#[tokio::test]
async fn a_threads_recipe_makes_it_again() {
    let state = make_test_state().await;
    let asked = json!({
        "profile": thread_ridge(), "pitch": 1.25, "turns": 2.5, "left_handed": true,
        "axis_origin": [3.0, 0.0, 1.0], "axis_direction": [0.0, 1.0, 0.0],
    });
    let (status, first) = dispatch(&state, json_post("/api/geometry/revolve", asked)).await;
    assert_eq!(status, StatusCode::OK, "body = {first}");
    let _ = state.timeline_recorder.flush().await;
    let (status, body) = dispatch(&state, json_get("/api/timeline/recipe/main")).await;
    assert_eq!(status, StatusCode::OK, "body = {body}");
    let step = body["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|s| s["op_kind"] == "helical_sweep")
        .unwrap_or_else(|| panic!("no thread in {body}"));
    assert_eq!(step["reissue"]["path"], "/api/geometry/revolve", "{step}");
    let again = make_test_state().await;
    let (status, second) = dispatch(
        &again,
        json_post("/api/geometry/revolve", step["reissue"]["body"].clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body = {second}");
    let read = |b: &Value| b["perception"]["volume"].as_f64().expect("a volume");
    let (is, was) = (read(&second), read(&first));
    assert!((is - was).abs() <= 1e-9 * was, "{is} against {was}");
}

/// A thread that cannot be made is refused by its reason, and leaves nothing.
#[tokio::test]
async fn a_thread_that_cannot_be_made_is_refused_by_its_reason() {
    let touching = [[0.0, 0.0], [4.0, 0.45], [4.0, 0.6]];
    for (body, reason) in [
        (json!({"profile": thread_ridge(), "pitch": 1.25}), "'turns'"),
        (
            json!({"profile": thread_ridge(), "pitch": 0.0, "turns": 2}),
            "'pitch'",
        ),
        (
            json!({"profile": thread_ridge(), "pitch": 0.5, "turns": 2}),
            "too small",
        ),
        (
            json!({"profile": touching, "pitch": 1.25, "turns": 2}),
            "clear of the axis",
        ),
        (
            json!({"profile": thread_ridge(), "pitch": 1.25, "turns": 2, "angle_deg": 90}),
            "'angle_deg'",
        ),
    ] {
        let state = make_test_state().await;
        let asked = body.to_string();
        let (status, body) = dispatch(&state, json_post("/api/geometry/revolve", body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{asked}; body = {body}");
        let err = body["error"].as_str().unwrap_or_default();
        assert!(err.contains(reason), "{asked} was refused with {err:?}");
        assert_eq!(state.model.read().await.solids.len(), 0, "{asked}");
    }
}

/// The generic floor beneath the helical refusal: revolve had NO
/// `refuse_unknown_keys` guard, so any plausible misspelling
/// (`pitch_mm`, `profile_points`, `axis`) was accepted and silently
/// defaulted. Same honesty class as `"position"` → every solid at the
/// origin (2026-08-08).
#[tokio::test]
async fn revolve_refuses_unknown_keys() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": v_thread_meridian(),
                "pitch_mm": 2.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an unrecognized key must refuse, not default silently; body = {body}"
    );
    let err = body["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("pitch_mm") && err.contains("unknown parameter"),
        "refusal must name the unknown key; error = {err:?}"
    );
}

/// Regression pin for the UNCHANGED path: a plain sampled revolve with
/// no helical keys still builds, still certifies, and still hits its
/// ANALYTIC volume. The oracle is closed-form, not a photograph of
/// HEAD: an annular meridian r ∈ [1, 4] over height 5 revolved 360°
/// has volume π(4² − 1²)·5 = 235.6194490192345. A 48-segment faceted
/// approximation lands strictly inside 1% of it; a regression that
/// routed this to the helical path (or dropped the bore) would miss by
/// orders of magnitude, not by a facet.
#[tokio::test]
async fn revolve_without_pitch_matches_analytic_annulus_volume() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": [[1.0, 0.0], [4.0, 0.0], [4.0, 5.0], [1.0, 5.0]],
                "axis_origin": [0.0, 0.0, 0.0],
                "axis_direction": [0.0, 0.0, 1.0],
                "segments": 48,
                "name": "plain tube",
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a revolve with no helical keys must be untouched by the guard; body = {body}"
    );
    assert_eq!(body["success"], true, "body = {body}");
    let volume = body["perception"]["volume"]
        .as_f64()
        .expect("perception must carry a volume");
    let oracle = std::f64::consts::PI * (4.0_f64.powi(2) - 1.0_f64.powi(2)) * 5.0;
    let rel = (volume - oracle).abs() / oracle;
    assert!(
        rel < 0.01,
        "plain revolve volume {volume} must match the analytic annulus \
         oracle {oracle} within 1% (relative error {rel})"
    );
}

// =====================================================================
// Tests — display-name durability (certified-timeline follow-up)
// =====================================================================

/// Collect the `name` of every object in `/api/scene/snapshot` — the
/// payload a (re)connecting client hydrates from. If a name is only in
/// the live `ObjectCreated` push and not here, it evaporates on reload.
async fn snapshot_names(state: &AppState) -> Vec<String> {
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/scene/snapshot")
        .body(Body::empty())
        .expect("static request must build");
    let (status, snap) = dispatch(state, request).await;
    assert_eq!(status, StatusCode::OK, "snapshot must serve; body = {snap}");
    snap["objects"]
        .as_array()
        .map(|objs| {
            objs.iter()
                .filter_map(|o| o["name"].as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// Every object a (re)connecting client hydrates from `/api/scene/snapshot`
/// must say it is VISIBLE (and unlocked), exactly like the live
/// `ObjectCreated` push. The snapshot used to omit both fields; the viewport
/// reads `visible` verbatim, so every part loaded on page open (e.g. the 327
/// placed parts of an imported assembly) came in hidden.
#[tokio::test]
async fn scene_snapshot_objects_are_visible_and_unlocked() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/cylinder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "center": [0.0, 0.0, 0.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 5.0,
                "height": 10.0,
                "name":   "pin",
            })
            .to_string(),
        ))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "create must succeed; body = {body}");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/scene/snapshot")
        .body(Body::empty())
        .expect("static request must build");
    let (status, snap) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "snapshot must serve; body = {snap}");
    let objects = snap["objects"].as_array().expect("objects array");
    assert!(!objects.is_empty(), "the created part is in the snapshot");
    for o in objects {
        assert_eq!(o["visible"], true, "snapshot object must be visible: {o}");
        assert_eq!(o["locked"], false, "snapshot object must be unlocked: {o}");
    }
}

/// A display name given at create must be written into the kernel solid
/// (`Solid::name`), not just carried on the WS push: `/api/scene/snapshot`
/// derives names from the kernel and previously fell back to `solid_{id}`,
/// so the given name evaporated on every reload (two name universes).
#[tokio::test]
async fn create_with_name_persists_into_kernel_snapshot() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/cylinder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "center": [0.0, 0.0, 0.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 5.0,
                "height": 10.0,
                "name":   "brake_disc",
            })
            .to_string(),
        ))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "create must succeed; body = {body}");

    let names = snapshot_names(&state).await;
    assert!(
        names.iter().any(|n| n == "brake_disc"),
        "the display name given at create must be durable in the kernel — \
         reload hydration must return it, not the solid_N fallback; got {names:?}"
    );
}

/// Renaming a part must persist into the kernel, not just the local
/// frontend store (previously rename was frontend-local only and a
/// reload reverted it).
#[tokio::test]
async fn rename_endpoint_persists_name_into_kernel_snapshot() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _edges) = seed_box(&state, 10.0).await;

    let request = Request::builder()
        .method(Method::POST)
        .uri(&format!("/api/parts/uuid/{uuid}/name"))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "name": "mount_plate" }).to_string()))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "rename endpoint must exist and succeed; body = {body}"
    );

    let names = snapshot_names(&state).await;
    assert!(
        names.iter().any(|n| n == "mount_plate"),
        "a rename must be durable in the kernel snapshot; got {names:?}"
    );
}

/// A boolean upserts the result under the base operand's UUID and the
/// frontend keeps the part's original name (a cut is a feature ON the
/// part). The KERNEL name must follow the same rule: the result solid
/// inherits the base operand's name — never the generated
/// "Difference N" label, which would rename the part on reload.
#[tokio::test]
async fn boolean_result_inherits_base_operand_kernel_name() {
    let state = make_test_state().await;

    // Base part, explicitly named.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/box")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "center": [0.0, 0.0, 0.0],
                "width": 20.0, "depth": 20.0, "height": 20.0,
                "name": "manifold_block",
            })
            .to_string(),
        ))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "box create failed; body = {body}");
    let base_uuid = body["object"]["id"].as_str().expect("box uuid").to_string();

    // Tool part.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/cylinder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "center": [0.0, 0.0, -15.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 4.0,
                "height": 30.0,
            })
            .to_string(),
        ))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "cyl create failed; body = {body}");
    let tool_uuid = body["object"]["id"].as_str().expect("cyl uuid").to_string();

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/boolean")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "operation": "difference",
                "object_a": base_uuid,
                "object_b": tool_uuid,
            })
            .to_string(),
        ))
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "boolean failed; body = {body}");

    let names = snapshot_names(&state).await;
    assert!(
        names.iter().any(|n| n == "manifold_block"),
        "the boolean result must inherit the base operand's kernel name \
         (same-UUID upsert keeps part identity); got {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.starts_with("Difference")),
        "the generated boolean label must NOT be persisted as the part \
         name; got {names:?}"
    );
}

// =====================================================================
// Tests — drill-pattern positional honesty (drill_pattern silent-miss
// bug, confirmed live 2026-07-18): the MCP `drill_pattern` tool drills
// by creating bore cylinders at explicit world `center`/`axis` via
// POST /api/geometry/cylinder and subtracting them via
// POST /api/geometry/boolean. Two invariants are pinned here:
//
//   1. The bore's `center` is honored end-to-end — drilling an
//      OFF-ORIGIN part at its own location must remove the analytic
//      hole volume (mutation guard: hardcoding the cylinder handler's
//      center to the origin must turn this RED).
//   2. A difference whose tool never touches the target must be a
//      TYPED error, never a silent success that returns the target
//      unchanged while the caller reports "holes drilled".
// =====================================================================

/// Fetch a part's volume through the agent mass-properties surface.
async fn part_volume_by_uuid(state: &AppState, uuid: &str) -> f64 {
    let (status, body) = dispatch(
        state,
        json_get(&format!("/api/agent/parts/uuid/{uuid}/mass")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "mass properties for {uuid} must 200; body = {body}"
    );
    let v = body["volume"].as_f64();
    v.unwrap_or_else(|| panic!("mass report must carry a numeric volume; body = {body}"))
}

/// Drilling an off-origin part AT ITS OWN LOCATION must remove material.
///
/// This is the REST-level pin for the live 2026-07-18 failure: gear
/// blanks positioned off-origin "drilled" with no volume change. The
/// bore blank is created exactly the way the MCP `drill_pattern` tool
/// creates it — explicit world `center` and `axis` on
/// POST /api/geometry/cylinder — and subtracted. The blank's volume
/// must drop by the analytic through-hole volume π·r²·h.
///
/// The target is deliberately a BOX (independent placement path): a
/// mutation that snaps the cylinder handler's `center` to the origin
/// moves the bore but not the target, so the cut misses and this test
/// goes RED — pinning that the bore is built at the REQUESTED center.
#[tokio::test]
async fn drill_off_origin_center_removes_hole_volume() {
    let state = make_test_state().await;

    // Gear-blank stand-in far from the world origin: 80×80×20 plate
    // spanning x ∈ [160, 240], y ∈ [-190, -110], z ∈ [0, 20].
    let (bs, bbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({
                "center": [200.0, -150.0, 0.0],
                "width": 80.0, "depth": 80.0, "height": 20.0,
                "name":   "gear_blank",
            }),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "blank create must 200; body = {bbody}");
    let blank_uuid = bbody["object"]["id"]
        .as_str()
        .expect("blank uuid")
        .to_string();
    let v0 = part_volume_by_uuid(&state, &blank_uuid).await;
    let expected_blank = 80.0 * 80.0 * 20.0;
    assert!(
        (v0 - expected_blank).abs() / expected_blank < 0.02,
        "blank volume must be ≈ 80·80·20 = {expected_blank:.1}, got {v0:.1}"
    );

    // Bore blank AT THE PART'S LOCATION (ring offset +25 in x), exactly
    // the drill_pattern construction: overshoot both faces (z −1 … 21).
    let (cs, cbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({
                "center": [225.0, -150.0, -1.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 5.0,
                "height": 22.0,
                "name":   "bore 1/1",
            }),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "bore create must 200; body = {cbody}");
    let bore_uuid = cbody["object"]["id"]
        .as_str()
        .expect("bore uuid")
        .to_string();

    let (os, obody) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({
                "operation": "difference",
                "object_a": blank_uuid,
                "object_b": bore_uuid,
            }),
        ),
    )
    .await;
    assert_eq!(
        os,
        StatusCode::OK,
        "difference at the part's true location must succeed; body = {obody}"
    );

    // The result keeps the blank's UUID (a cut is a feature ON the part).
    let v1 = part_volume_by_uuid(&state, &blank_uuid).await;
    let hole = std::f64::consts::PI * 5.0 * 5.0 * 20.0;
    let removed = v0 - v1;
    assert!(
        (removed - hole).abs() / hole < 0.02,
        "drilling at the part's off-origin location must remove the analytic \
         hole volume ≈ {hole:.1}; removed {removed:.1} (v0 = {v0:.1}, v1 = {v1:.1}) — \
         a removed ≈ 0 means the bore was NOT built at the requested center \
         (origin-drilling regression)"
    );
}

/// HONESTY: a difference whose tool misses the target entirely must be a
/// typed error — never HTTP 200 with the target returned unchanged.
///
/// This is the silent-success lie from the live 2026-07-18 session: bores
/// ringed around the world origin, part 250 mm away, and the surface
/// reported success + SOUND while cutting nothing.
#[tokio::test]
async fn boolean_difference_tool_missing_target_is_typed_error() {
    let state = make_test_state().await;

    // Part far from the origin.
    let (bs, bbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({
                "center": [200.0, -150.0, 0.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 40.0,
                "height": 20.0,
            }),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "blank create must 200; body = {bbody}");
    let blank_uuid = bbody["object"]["id"]
        .as_str()
        .expect("blank uuid")
        .to_string();
    let v0 = part_volume_by_uuid(&state, &blank_uuid).await;

    // Bore ringed around the WORLD ORIGIN — misses the part by ~220 mm.
    let (cs, cbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({
                "center": [30.0, 0.0, -1.0],
                "axis":   [0.0, 0.0, 1.0],
                "radius": 5.0,
                "height": 22.0,
            }),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "bore create must 200; body = {cbody}");
    let bore_uuid = cbody["object"]["id"]
        .as_str()
        .expect("bore uuid")
        .to_string();

    let (os, obody) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({
                "operation": "difference",
                "object_a": blank_uuid,
                "object_b": bore_uuid,
            }),
        ),
    )
    .await;
    assert_ne!(
        os,
        StatusCode::OK,
        "a difference that cuts NOTHING must not report success — silent \
         success here is the drill_pattern 'holes: N with zero effect' lie; \
         body = {obody}"
    );
    assert_eq!(
        obody["error_code"].as_str(),
        Some("boolean_disjoint"),
        "the miss must surface as the typed boolean_disjoint catalog code; \
         body = {obody}"
    );
    assert_eq!(
        obody["success"].as_bool(),
        Some(false),
        "typed errors carry success:false; body = {obody}"
    );

    // Rollback contract: the target must survive the refused cut unchanged.
    let v1 = part_volume_by_uuid(&state, &blank_uuid).await;
    assert!(
        (v0 - v1).abs() < 1e-6,
        "a refused disjoint difference must leave the target intact; \
         v0 = {v0:.3}, v1 = {v1:.3}"
    );
}

// =====================================================================
// Race regression — id-mapping flip atomicity on same-UUID upserts
// =====================================================================

/// Seed two axis-aligned 10-unit boxes that overlap along +X, register
/// a public UUID for each, and return `(uuid_a, solid_a, uuid_b,
/// solid_b)`. Box A is centred at the origin (spans `[-5, 5]³`); box B
/// is translated `+6` along X (spans `[1, 11] × [-5, 5]²`) so the pair
/// share the slab `x ∈ [1, 5]` — a non-degenerate union the kernel
/// boolean accepts, consuming both operands and minting a fresh
/// `SolidId` for the result.
async fn seed_two_overlapping_boxes(state: &AppState) -> (Uuid, SolidId, Uuid, SolidId) {
    use geometry_engine::operations::transform::{translate, TransformOptions};

    let solid_a;
    let solid_b;
    {
        let mut model_guard = state.model.write().await;
        let model: &mut BRepModel = &mut *model_guard;

        solid_a = match TopologyBuilder::new(model)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box A must build for positive size")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid for box A, got {:?}", other),
        };
        solid_b = match TopologyBuilder::new(model)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box B must build for positive size")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid for box B, got {:?}", other),
        };
        translate(
            model,
            vec![solid_b],
            Vector3::new(1.0, 0.0, 0.0),
            6.0,
            TransformOptions::default(),
        )
        .expect("in-place translate of box B must succeed");
    }

    let uuid_a = Uuid::new_v4();
    let uuid_b = Uuid::new_v4();
    state.register_id_mapping(uuid_a, solid_a);
    state.register_id_mapping(uuid_b, solid_b);
    (uuid_a, solid_a, uuid_b, solid_b)
}

/// **Race regression (id-mapping atomicity).** A same-UUID upsert
/// (`boolean_operation`) must flip the `uuid → solid_id` mapping under
/// the *same* model write lock that mutates the kernel — never in a
/// separate, later, lock-free step. Otherwise a window opens (the whole
/// tessellation pass ran inside it) during which the persisting
/// operand's UUID still resolves to the kernel solid the boolean just
/// deleted, and any concurrent UUID-addressed request (a rename, a
/// query) 404s `SolidNotFound` against a part that is live both before
/// and after the op — a silently-lost edit.
///
/// The interleaving is forced *deterministically*, not raced. The test
/// holds the model write lock and parks — in order — the real boolean
/// handler and a prober behind it (tokio's `RwLock` is fair / FIFO),
/// then releases. The boolean runs its entire write-lock scope, then
/// parks on its tessellation *read* lock, which sits behind the
/// prober's already-queued *write* request. The prober therefore
/// observes the model at exactly the instant the boolean's kernel
/// mutation is visible but before tessellation — the precise window the
/// bug lived in. Invariant checked: the persisting UUID resolves to a
/// solid that is present in `model.solids`.
#[tokio::test]
async fn boolean_id_mapping_flip_is_atomic_with_kernel_mutation() {
    use std::time::Duration;

    let state = make_test_state().await;
    let (uuid_a, solid_a, uuid_b, _solid_b) = seed_two_overlapping_boxes(&state).await;

    // Park order is established by holding the write lock while each
    // participant reaches its own `.await` on it. 100 ms is far longer
    // than the microseconds a spawned task needs to reach its first lock
    // acquisition; correctness rests on FIFO fairness, not on timing.
    let main_guard = state.model.write().await;

    // Participant 1: the real boolean handler, through the live router.
    let bool_state = state.clone();
    let bool_task = tokio::spawn(async move {
        dispatch(
            &bool_state,
            json_post(
                "/api/geometry/boolean",
                json!({
                    "operation": "union",
                    "object_a": uuid_a.to_string(),
                    "object_b": uuid_b.to_string(),
                }),
            ),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await; // boolean parks on the write lock

    // Participant 2: a prober queued behind the boolean's write scope
    // and ahead of its tessellation read. It snapshots the mapping vs
    // the model at the post-mutation / pre-tessellation instant.
    let probe_state = state.clone();
    let probe_task = tokio::spawn(async move {
        let model = probe_state.model.write().await;
        let resolved = probe_state.get_local_id(&uuid_a);
        let present = resolved.map(|sid| model.solids.get(sid).is_some());
        (resolved, present)
    });
    tokio::time::sleep(Duration::from_millis(100)).await; // prober parks behind the boolean

    drop(main_guard);

    let (resolved, present) = probe_task.await.expect("prober task must not panic");
    let (status, body) = bool_task.await.expect("boolean task must not panic");

    assert_eq!(
        status,
        StatusCode::OK,
        "the union of two overlapping boxes must succeed through the router; \
         body = {body}"
    );

    // Precondition: the kernel must have minted a fresh SolidId (it
    // removes both operands). If the result reused solid_a's id there
    // would be no stale-mapping window and the test would be vacuous.
    assert_ne!(
        body["solid_id"].as_u64(),
        Some(solid_a as u64),
        "precondition: the kernel boolean must mint a fresh SolidId distinct \
         from the consumed operand solid_a={solid_a}; body = {body}"
    );

    // The persisting operand's UUID must ALWAYS resolve to a solid that
    // is present in the model. Pre-fix, the mapping still points at the
    // deleted `solid_a` at this instant → `present == Some(false)`.
    assert_eq!(
        present,
        Some(true),
        "id-mapping race: at the instant the boolean's kernel mutation became \
         visible, uuid_a resolved to {resolved:?}, which is NOT present in \
         model.solids — a concurrent UUID-addressed request would 404 \
         SolidNotFound against a live part (consumed solid_a was {solid_a})"
    );
}

// =====================================================================
// Task #41 — bounded execution for heavy mutating kernel ops.
//
// The routed `POST /api/geometry/boolean` handler runs the kernel
// corefinement through `bounded_exec::bounded_model_op`: on a deep
// clone, off the model write lock, under a per-class wall-clock budget.
// These pin the two invariants the slice guarantees.
// =====================================================================

fn union_request(a: &str, b: &str) -> Request<Body> {
    json_post(
        "/api/geometry/boolean",
        json!({"operation": "union", "object_a": a, "object_b": b}),
    )
}

/// RED (a): a boolean that blows a TINY budget returns the typed
/// `op_timeout` refusal AND leaves the instance healthy — the model is
/// intact (both operands still present, volumes unchanged) and a
/// subsequent simple mutation (create a box) succeeds because the write
/// lock was never pinned by the abandoned computation.
///
/// Mutation proof: route the boolean inline under the write lock again
/// (drop the `bounded_model_op` wrapper) and the union completes well
/// within any budget → this returns 200 with `consumed: [B]`, so the
/// `op_timeout` assertion below fails RED. The wrapper is load-bearing.
#[tokio::test]
async fn boolean_over_budget_returns_op_timeout_and_leaves_model_healthy() {
    let mut state = make_test_state().await;
    // A 1 ns budget cannot be met by any real corefinement (a two-box
    // union is single-digit-ms), so the timeout is deterministic — no
    // dependency on the flaky live-hang fixture.
    state.op_budgets = crate::bounded_exec::OpBudgets::from_durations(
        std::time::Duration::from_nanos(1),
        std::time::Duration::from_nanos(1),
        std::time::Duration::from_nanos(1),
    );

    let (uuid_a, _sa, uuid_b, _sb) = seed_two_overlapping_boxes(&state).await;
    let (a, b) = (uuid_a.to_string(), uuid_b.to_string());
    let va0 = part_volume_by_uuid(&state, &a).await;
    let vb0 = part_volume_by_uuid(&state, &b).await;

    // The whole request must return promptly even though the abandoned
    // compute keeps running on the discarded clone — bound the await so a
    // regression that pins the lock trips CI instead of hanging it.
    let (status, body) = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        dispatch(&state, union_request(&a, &b)),
    )
    .await
    .expect(
        "bounded boolean must RETURN within 30 s (a hang here means the \
             write lock was pinned by the runaway op — the exact #41 defect)",
    );

    assert_eq!(
        status,
        StatusCode::GATEWAY_TIMEOUT,
        "an over-budget boolean must surface HTTP 504; body = {body}"
    );
    assert_eq!(
        body["error_code"], "op_timeout",
        "typed refusal must carry the stable op_timeout code; body = {body}"
    );
    assert_eq!(
        body["retryable"], false,
        "op_timeout is non-retryable (same inputs hang again); body = {body}"
    );
    assert_eq!(
        body["details"]["op_kind"], "boolean",
        "details must name the op class; body = {body}"
    );
    assert!(
        body["details"]["operands"].is_array(),
        "details must carry the operand ids; body = {body}"
    );

    // Model intact: a SUCCESSFUL union would have consumed operand B.
    // After a timeout both operands must still be present and unchanged.
    let va1 = part_volume_by_uuid(&state, &a).await;
    let vb1 = part_volume_by_uuid(&state, &b).await;
    assert!(
        (va1 - va0).abs() < 1e-6 && (vb1 - vb0).abs() < 1e-6,
        "both operands must survive an aborted boolean unchanged \
         (A {va0}->{va1}, B {vb0}->{vb1}) — the op ran on a discarded clone"
    );

    // Server healthy: the write lock is free, so a fresh mutation lands.
    let (cs, cbody) = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        dispatch(
            &state,
            json_post(
                "/api/geometry/box",
                json!({"width": 4.0, "depth": 4.0, "height": 4.0, "name": "post"}),
            ),
        ),
    )
    .await
    .expect("post-timeout create_box must RETURN (lock not held by zombie op)");
    assert_eq!(
        cs,
        StatusCode::OK,
        "a simple mutation after the timeout must succeed; body = {cbody}"
    );
}

/// GREEN (b): the SAME fixture under a generous budget succeeds exactly
/// as before — union returns 200, consumes operand B, and yields a
/// result solid. This is the regression bookend: the bounded wrapper is
/// transparent on the happy path (the swap applies the op faithfully).
#[tokio::test]
async fn boolean_within_budget_succeeds_and_consumes_operand() {
    let state = make_test_state().await; // default budgets (60 s boolean)
    let (uuid_a, _sa, uuid_b, _sb) = seed_two_overlapping_boxes(&state).await;
    let (a, b) = (uuid_a.to_string(), uuid_b.to_string());

    let (status, body) = dispatch(&state, union_request(&a, &b)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a within-budget union must succeed; body = {body}"
    );
    assert_eq!(body["success"], true, "body = {body}");
    assert!(
        body["solid_id"].as_u64().is_some(),
        "a successful union must return a result solid id; body = {body}"
    );
    assert_eq!(
        body["consumed"][0], b,
        "the union must consume operand B (a feature ON operand A); body = {body}"
    );

    // The result persists under operand A's UUID and is queryable — the
    // clone-swap applied the mutation to the live model.
    let vresult = part_volume_by_uuid(&state, &a).await;
    assert!(
        vresult > 1000.0,
        "the union of two overlapping 10³ boxes must exceed one box's \
         1000 volume; got {vresult}"
    );
}

// =====================================================================
// AUTHORSHIP-A1 — timeline authorship must come from the authenticated
// principal, never from client-supplied request-body fields.
//
// Before this slice, `record_operation`, `create_branch`, and
// `create_checkpoint` (handlers/timeline.rs) took the `Author` straight
// out of the request body: any authenticated caller could claim to be
// any user or any AI agent, and that claim landed verbatim in the
// append-only event log. The fix removes the client-supplied author
// fields from every DTO (rather than accepting-and-silently-ignoring
// them) and derives authorship from `AuthInfo` instead.
//
// These tests run under `make_test_state()`'s `AuthPosture::
// InsecureDevBypass`, so every request's `AuthInfo` is the fixed
// sentinel identity `dev_auth_info()` (`user_id = "dev-insecure"`,
// `auth_middleware.rs`). That sentinel is exactly what
// `author_from_auth_info` must produce as the recorded `Author::User`
// — proving the value came from the authenticated principal and not
// from anything in the request body.
// =====================================================================

/// GREEN: `POST /api/timeline/record` derives its recorded author from
/// the authenticated principal. The request body carries no author
/// field at all (the DTO no longer has one); the event that lands in
/// `GET /api/timeline/history/main` must nonetheless be attributed to
/// the test harness's authenticated dev-bypass identity
/// ("dev-insecure"), not to `Author::System` or anything unattributed.
#[tokio::test]
async fn record_operation_derives_author_from_authenticated_principal() {
    let state = make_test_state().await;

    // Seed a session position directly against the timeline (bypassing
    // HTTP) so `Timeline::record_operation` has a pinned branch to
    // append to — mirrors what `ensure_session_position_at_head` does
    // for the undo/redo/mould handlers, without those handlers' side
    // effects of also mutating existing history.
    let session_uuid = Uuid::new_v4();
    state
        .timeline
        .write()
        .await
        .update_session_position(
            timeline_engine::SessionId::new(session_uuid.to_string()),
            timeline_engine::BranchId::main(),
            0,
        )
        .expect("seeding a fresh session position at branch head must succeed");

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/record",
            json!({
                "session_id": session_uuid.to_string(),
                "operation": {
                    "type": "CreatePrimitive",
                    "primitive_type": "box",
                    "parameters": {"width": 1.0, "depth": 1.0, "height": 1.0},
                },
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "recording an operation with no author field must succeed; body = {body}"
    );
    let event_id = body["event_id"]
        .as_str()
        .expect("response must carry the recorded event_id")
        .to_string();

    let (hs, hbody) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(
        hs,
        StatusCode::OK,
        "history fetch must succeed; body = {hbody}"
    );
    let events = hbody.as_array().expect("history body must be an array");
    let recorded = events
        .iter()
        .find(|e| e["id"].as_str() == Some(event_id.as_str()))
        .unwrap_or_else(|| {
            panic!("recorded event {event_id} must appear in history; body = {hbody}")
        });

    assert_eq!(
        recorded["author_kind"].as_str(),
        Some("user"),
        "author must be derived as Author::User (the authenticated principal), \
         never left as System or anything else; event = {recorded}"
    );
    assert_eq!(
        recorded["author"].as_str(),
        Some("dev-insecure"),
        "author must match the AuthInfo the auth layer actually validated \
         (the dev-bypass sentinel identity), proving it was derived — not \
         taken from a request body that no longer even has an author field; \
         event = {recorded}"
    );
}

/// RED, characterised honestly: a client that still sends the OLD wire
/// shape — a nested `author` object, forging a different identity — no
/// longer reaches the handler at all. `RecordOperationRequest` now
/// derives `#[serde(deny_unknown_fields)]`, so Axum's `Json` extractor
/// rejects the request during deserialization, before
/// `record_operation` runs, with a PLAIN-TEXT (not JSON) body —
/// `dispatch_raw` is used rather than `dispatch` because the rejection
/// body is not valid JSON and `dispatch` would panic trying to parse
/// it. Pinned here exactly as it manifests: a client-error status with
/// a body naming the rejected field, never a 200 with the forged
/// author silently dropped.
#[tokio::test]
async fn record_operation_rejects_request_carrying_a_forged_author_field() {
    let state = make_test_state().await;
    let session_uuid = Uuid::new_v4();
    state
        .timeline
        .write()
        .await
        .update_session_position(
            timeline_engine::SessionId::new(session_uuid.to_string()),
            timeline_engine::BranchId::main(),
            0,
        )
        .expect("seeding a fresh session position at branch head must succeed");

    let (status, body) = dispatch_raw(
        &state,
        json_post(
            "/api/timeline/record",
            json!({
                "session_id": session_uuid.to_string(),
                "operation": {
                    "type": "CreatePrimitive",
                    "primitive_type": "box",
                    "parameters": {"width": 1.0, "depth": 1.0, "height": 1.0},
                },
                // The pre-fix wire shape: a caller declaring its own
                // authorship. `deny_unknown_fields` must reject this
                // outright rather than silently drop the field.
                "author": {"type": "User", "id": "forged-attacker", "name": "Forged Attacker"},
            }),
        ),
    )
    .await;
    let text = String::from_utf8_lossy(&body);
    assert!(
        status.is_client_error(),
        "a request carrying a client-supplied 'author' field must be rejected \
         at the wire-shape boundary (unknown field), not silently accepted; \
         got status = {status}, body = {text}"
    );
    assert!(
        text.contains("unknown field") && text.contains("author"),
        "the rejection must name 'author' as the unknown field, so the caller \
         gets a legible signal rather than an opaque failure; body = {text}"
    );
}

/// `POST /api/timeline/branch/create` derives the new branch's
/// `created_by` from `author_from_auth_info`, the same helper
/// `record_operation` and `create_checkpoint` use — verified above
/// end-to-end for `record_operation` (its GREEN test reads the
/// recorded author back out of `GET /api/timeline/history/main`).
///
/// History: when AUTHORSHIP-A1 landed, this test could only assert the
/// wire-shape half (a forged `author` field is rejected as an unknown
/// field) because the handler body 500'd unconditionally — it went
/// through `BranchManager::create_branch`, whose `branches` map never
/// seeded `BranchId::main()`, so authorship was never assigned for ANY
/// caller. The 2026-07-31 one-lane collapse retired that path (the
/// handler now goes through `Timeline::create_branch`, which seeds
/// `main`), unblocking the end-to-end GREEN half below: create a
/// branch legitimately, then read the derived author back out of
/// `GET /api/branches` and assert it is the authenticated principal
/// (the dev-bypass identity under this fixture), never `system` and
/// never the author a client tried to forge.
#[tokio::test]
async fn create_branch_rejects_request_carrying_a_forged_author_field() {
    let state = make_test_state().await;

    let (status, body) = dispatch_raw(
        &state,
        json_post(
            "/api/timeline/branch/create",
            json!({
                "name": "authorship-a1-forged-branch",
                "purpose": {"type": "Experiment", "hypothesis": "authorship test"},
                "author": {"type": "AI", "agent_id": "forged-agent", "model": "forged-model"},
            }),
        ),
    )
    .await;
    let text = String::from_utf8_lossy(&body);
    assert!(
        status.is_client_error(),
        "a branch-create request carrying a client-supplied 'author' field must \
         be rejected at the wire-shape boundary, not silently accepted; \
         got status = {status}, body = {text}"
    );
    assert!(
        text.contains("unknown field") && text.contains("author"),
        "the rejection must name 'author' as the unknown field; body = {text}"
    );

    // GREEN half (previously blocked, see doc comment): a legitimate
    // request succeeds and the recorded author is DERIVED from the
    // authenticated principal. Under `make_test_state`'s
    // `InsecureDevBypass` posture that principal is the dev identity
    // (`user_id = "dev-insecure"`, `PrincipalKind::Human`), so the
    // branch must read back as `user:dev-insecure` — not `system`, and
    // certainly not the forged agent from the request above.
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/branch/create",
            json!({
                "name": "authorship-a1-honest-branch",
                "purpose": {"type": "Experiment", "hypothesis": "authorship test"},
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a legitimate branch-create must succeed end-to-end; body = {body}"
    );
    let new_id = body["id"]
        .as_str()
        .expect("branch-create response must carry the new branch id")
        .to_string();

    let (status, body) = dispatch(&state, json_get("/api/branches")).await;
    assert_eq!(status, StatusCode::OK, "branch listing; body = {body}");
    let created = body
        .as_array()
        .expect("GET /api/branches must return an array")
        .iter()
        .find(|b| b["id"] == new_id.as_str())
        .unwrap_or_else(|| {
            panic!("created branch {new_id} must appear in the listing; body = {body}")
        })
        .clone();
    assert_eq!(
        created["author"], "user:dev-insecure",
        "the branch's author must be derived from the authenticated principal \
         (dev-bypass identity under this fixture), never asserted by the client \
         and never `system`; branch = {created}"
    );
}

/// One-lane collapse, direct regression: `POST /api/timeline/branch/create`
/// with a DEFAULT parent (`main`) returns 200, not 500. Before the
/// collapse this handler called `BranchManager::create_branch`, whose
/// `BranchManager::new()` seeds no branches at all — the parent-exists
/// check failed `BranchNotFound` for every caller and the route 500'd
/// unconditionally (live wiring: `AppState.branch_manager`).
#[tokio::test]
async fn create_branch_with_default_parent_succeeds() {
    let state = make_test_state().await;

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/branch/create",
            json!({
                "name": "default-parent-branch",
                "purpose": {"type": "UserExploration", "description": "one-lane regression"},
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "branch creation with the default parent (`main`) must succeed — this \
         was a 500 for EVERY caller while the route went through the \
         never-seeded BranchManager; body = {body}"
    );
    assert!(
        body["id"].as_str().map(|s| Uuid::parse_str(s).is_ok()) == Some(true),
        "the response must carry the new branch's UUID; body = {body}"
    );
}

/// Mutation-proof for the fork-index fix: with no explicit fork point
/// the new branch must fork from the parent's HEAD, not from event
/// zero. `Timeline::create_branch` resolves `None` to
/// `get_branch_head(parent)` while `Some(0)` means literally event 0 —
/// and the retired lane passed `0` with a comment claiming
/// "Fork from latest". Record ≥2 events on `main`, branch with no
/// explicit fork point, and assert the new branch inherited ALL of
/// main's events. Reinstating `0` (or any fixed index) fails this.
#[tokio::test]
async fn create_branch_forks_from_parent_head_not_event_zero() {
    let state = make_test_state().await;

    // Two kernel ops on `main`, each recording at least one event.
    for edge in [4.0, 6.0] {
        let (s, b) = dispatch(
            &state,
            json_post(
                "/api/geometry/box",
                json!({"width": edge, "depth": edge, "height": edge}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create must succeed; body = {b}");
    }
    // Barrier: drain the fire-and-forget recorder so the events are ON
    // the timeline before the fork point is computed.
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");

    let (s, main_history) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(s, StatusCode::OK, "main history; body = {main_history}");
    let main_events = main_history
        .as_array()
        .expect("history must be an array")
        .len();
    assert!(
        main_events >= 2,
        "the seed must land at least two events on main; got {main_events}"
    );

    let (s, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/branch/create",
            json!({
                "name": "fork-from-head-branch",
                "purpose": {"type": "Experiment", "hypothesis": "fork index"},
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "branch create must succeed; body = {body}"
    );
    let new_id = body["id"]
        .as_str()
        .expect("branch id in response")
        .to_string();

    let (s, listing) = dispatch(&state, json_get("/api/branches")).await;
    assert_eq!(s, StatusCode::OK, "branch listing; body = {listing}");
    let created = listing
        .as_array()
        .expect("array")
        .iter()
        .find(|b| b["id"] == new_id.as_str())
        .unwrap_or_else(|| panic!("branch {new_id} must be listed; body = {listing}"))
        .clone();

    let inherited = created["event_count"].as_u64().unwrap_or(0) as usize;
    assert_eq!(
        inherited, main_events,
        "a branch forked with no explicit fork point must inherit ALL {main_events} \
         of main's events (fork at HEAD); {inherited} means it forked from an \
         earlier index — the `Some(0)` \"fork from latest\" bug; branch = {created}"
    );
    let fork_idx = created["fork_point"]["event_index"].as_u64().unwrap_or(0);
    assert!(
        fork_idx >= 2,
        "the fork point must sit at main's head (sequence ≥ 2 after two ops), \
         not at event zero; branch = {created}"
    );
}

/// GREEN: `POST /api/timeline/checkpoint` with ONLY `{name}` — exactly
/// what the frontend (`Timeline.tsx`'s `handleCheckpoint`) has always
/// sent — now succeeds. Before this slice `CreateCheckpointRequest`
/// required `description`, `author_id`, and `author_name` with no
/// serde defaults, so Axum rejected every real checkpoint request
/// before `create_checkpoint` ever ran: checkpointing had never worked
/// through the UI. Removing the client-supplied author fields and
/// defaulting `description` closes that gap.
#[tokio::test]
async fn create_checkpoint_with_frontends_minimal_body_now_succeeds() {
    let state = make_test_state().await;

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({ "name": "Checkpoint from minimal body" }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a checkpoint request carrying only {{name}} — the frontend's actual \
         wire shape — must now succeed; body = {body}"
    );
}

/// RED, characterised honestly: the old wire shape's `author_id` /
/// `author_name` fields are now unknown fields on
/// `CreateCheckpointRequest` (`#[serde(deny_unknown_fields)]`) and must
/// be rejected by the deserializer, not silently accepted-and-ignored.
/// `dispatch_raw` is used because the rejection body is plain text.
#[tokio::test]
async fn create_checkpoint_rejects_request_carrying_forged_author_fields() {
    let state = make_test_state().await;

    let (status, body) = dispatch_raw(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({
                "name": "forged checkpoint",
                "description": "attempted impersonation",
                "author_id": "forged-attacker",
                "author_name": "Forged Attacker",
            }),
        ),
    )
    .await;
    let text = String::from_utf8_lossy(&body);
    assert!(
        status.is_client_error(),
        "a checkpoint request carrying client-supplied author_id/author_name \
         must be rejected at the wire-shape boundary, not silently accepted; \
         got status = {status}, body = {text}"
    );
    assert!(
        text.contains("unknown field") && text.contains("author_id"),
        "the rejection must name 'author_id' as the unknown field; body = {text}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Timeline agent surface (MCP verb backing): branch authorship, typed
// merge conflicts, read-only conflict preview, history paging, per-branch
// checkpoints. RED-first for the 2026-07-31 "make the timeline reachable
// by agents" slice.
// ═══════════════════════════════════════════════════════════════════════

/// Seed a divergence with a REAL cross-branch conflict, purely through
/// the live REST surface an agent uses: box on `main` → fork (lane A,
/// `POST /api/branches`) → transform on the branch → a DIFFERENT
/// transform back on `main`. Both post-fork events output `solid:0`, so
/// the merge taxonomy must report exactly one `ConcurrentModification`.
///
/// The two `GET /api/timeline/history` calls are load-bearing barriers,
/// not assertions of convenience: the kernel recorder is fire-and-forget
/// and applies the ACTIVE branch at drain time, so each transform must be
/// drained before the active branch is switched again or the event would
/// land on the wrong branch.
async fn seed_conflicting_divergence(state: &AppState) -> (String, String) {
    let (bs, bbody) = dispatch(
        state,
        json_post(
            "/api/geometry/box",
            json!({"width": 10.0, "depth": 10.0, "height": 10.0, "name": "Divergence seed block"}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");
    let box_uuid = bbody["object"]["id"]
        .as_str()
        .expect("box response carries object.id")
        .to_string();

    let (cs, cbody) = dispatch(
        state,
        json_post("/api/branches", json!({"name": "agent-probe"})),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "branch create must 200; body = {cbody}");
    let branch_id = cbody["id"].as_str().expect("branch id").to_string();

    // One op on the branch.
    let (s1, b1) = dispatch(
        state,
        json_post("/api/branches/active", json!({"branch_id": branch_id})),
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "activate branch must 200; body = {b1}");
    let (ts1, tb1) = dispatch(
        state,
        json_post(
            "/api/geometry/transform",
            json!({"object": box_uuid, "translation": [5.0, 0.0, 0.0]}),
        ),
    )
    .await;
    assert_eq!(
        ts1,
        StatusCode::OK,
        "branch transform must 200; body = {tb1}"
    );
    // Drain barrier: the transform's event must be applied to the branch
    // BEFORE the active branch flips back to main.
    let (hs1, hb1) = dispatch(
        state,
        json_get(&format!("/api/timeline/history/{branch_id}")),
    )
    .await;
    assert_eq!(hs1, StatusCode::OK, "branch history must 200; body = {hb1}");

    // A different op on main.
    let (s2, b2) = dispatch(
        state,
        json_post("/api/branches/active", json!({"branch_id": "main"})),
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "re-activate main must 200; body = {b2}");
    let (ts2, tb2) = dispatch(
        state,
        json_post(
            "/api/geometry/transform",
            json!({"object": box_uuid, "translation": [0.0, 7.0, 0.0]}),
        ),
    )
    .await;
    assert_eq!(ts2, StatusCode::OK, "main transform must 200; body = {tb2}");
    let (hs2, hb2) = dispatch(state, json_get("/api/timeline/history/main")).await;
    assert_eq!(hs2, StatusCode::OK, "main history must 200; body = {hb2}");

    (branch_id, box_uuid)
}

/// A branch created by an agent-tagged request (`X-Roshera-Agent`, the
/// header every MCP call carries) with NO client-asserted `agent_id`
/// must record the AGENT as its author — via the same `AUTHOR_OVERRIDE`
/// scope that already attributes every kernel op on the timeline. Before
/// this slice the fallback was `Author::System`: the agent's fork showed
/// up authorless in an append-only log that cannot be healed later.
#[tokio::test]
async fn agent_tagged_branch_create_records_agent_author_without_body_assertion() {
    let state = make_test_state().await;

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/branches")
        .header("content-type", "application/json")
        .header("x-roshera-agent", "probe-agent-7")
        .body(Body::from(json!({"name": "authored-by-scope"}).to_string()))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "branch create must 200; body = {body}"
    );
    assert_eq!(
        body["author"].as_str(),
        Some("agent:probe-agent-7"),
        "the branch author must derive from the request's agent scope, \
         not default to system; body = {body}"
    );
    assert_eq!(
        body["agent_id"].as_str(),
        Some("probe-agent-7"),
        "agent_id must surface for per-agent branch grouping; body = {body}"
    );

    // A request with NO agent header derives authorship from the
    // AUTHENTICATED principal (one-lane collapse, 2026-07-31; the
    // AUTHORSHIP-A2 end state the interim `Author::System` fallback was
    // explicitly holding a place for). Under this fixture's dev-bypass
    // posture that principal is `user:dev-insecure` — a mislabel-proof
    // improvement over `system`, which asserted an author the handler
    // could not know.
    let (s2, b2) = dispatch(
        &state,
        json_post("/api/branches", json!({"name": "human-lane"})),
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(
        b2["author"].as_str(),
        Some("user:dev-insecure"),
        "no agent scope, no agent_id → author derived from the authenticated \
         principal, never `system`; body = {b2}"
    );
}

/// A fast-forward-only merge of genuinely diverged branches must be a
/// TYPED 409 (`branch_merge_conflict`) carrying the divergence shape an
/// agent can branch on — never a bare 500. Before this slice
/// `map_timeline_err` bucketed `TimelineError::BranchConflict` under
/// `Internal`.
#[tokio::test]
async fn merge_ff_only_on_diverged_branches_is_typed_409_with_divergence_shape() {
    let state = make_test_state().await;
    let (branch_id, _) = seed_conflicting_divergence(&state).await;

    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/branches/{branch_id}/merge"),
            json!({"strategy": "fast-forward"}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "divergence under ff-only must be 409, not 500; body = {body}"
    );
    assert_eq!(
        body["error_code"].as_str(),
        Some("branch_merge_conflict"),
        "the refusal must be the typed catalog code; body = {body}"
    );
    // The divergence shape is TYPED in details, not only prose.
    let rel = &body["details"]["relationship"];
    assert_eq!(
        rel["kind"].as_str(),
        Some("divergent"),
        "details must carry the typed relationship; body = {body}"
    );
    // A box create records 3 events (create_box_3d + placement
    // transform + set_name) — all in the common prefix.
    assert_eq!(rel["common_prefix"].as_u64(), Some(3), "body = {body}");
    assert_eq!(rel["source_only"].as_u64(), Some(1), "body = {body}");
    assert_eq!(rel["target_only"].as_u64(), Some(1), "body = {body}");
    // The verbatim kernel refusal is preserved, not reinterpreted.
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|m| m.contains("diverged")),
        "the kernel's own refusal message must surface verbatim; body = {body}"
    );
    // A refused merge flips no state.
    let (gs, gb) = dispatch(&state, json_get(&format!("/api/branches/{branch_id}"))).await;
    assert_eq!(gs, StatusCode::OK);
    assert_eq!(
        gb["state"].as_str(),
        Some("active"),
        "a refused merge must leave the source branch active; body = {gb}"
    );
}

/// A three-way merge that finds conflicts must return them as TYPED
/// witnesses (subject, conflict_type, both events) plus statistics —
/// not `format!("{:?}")` debug strings. This is the certificate-shaped
/// result the MCP `timeline_merge` verb surfaces verbatim.
#[tokio::test]
async fn merge_conflicts_are_typed_witnesses_with_statistics() {
    let state = make_test_state().await;
    let (branch_id, _) = seed_conflicting_divergence(&state).await;

    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/branches/{branch_id}/merge"),
            json!({"strategy": "three-way"}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "attempted merge reports; body = {body}"
    );
    assert_eq!(body["success"].as_bool(), Some(false), "body = {body}");

    let conflicts = body["conflicts"]
        .as_array()
        .unwrap_or_else(|| panic!("conflicts must be an array; body = {body}"));
    assert_eq!(conflicts.len(), 1, "exactly one collision; body = {body}");
    let c = &conflicts[0];
    assert_eq!(
        c["subject"].as_str(),
        Some("solid:0"),
        "the conflict must name the kernel ref that collided; body = {body}"
    );
    assert_eq!(
        c["conflict_type"].as_str(),
        Some("concurrent_modification"),
        "the taxonomy verdict must be typed; body = {body}"
    );
    for side in ["source_event", "target_event"] {
        let ev = &c[side];
        assert_eq!(
            ev["operation_type"].as_str(),
            Some("transform_solid"),
            "{side} must carry the witness op kind; body = {body}"
        );
        assert!(
            ev["sequence_number"].as_u64().is_some(),
            "{side} must carry the witness sequence; body = {body}"
        );
        assert!(
            ev["id"].as_str().is_some(),
            "{side} must carry the witness event id; body = {body}"
        );
    }
    // Witness orientation: source = the branch's event, target = main's.
    // The branch transform recorded translation [5,0,0]; main's [0,7,0].
    let src_params = c["source_event"]["operation"]["parameters"]["params"].to_string();
    let tgt_params = c["target_event"]["operation"]["parameters"]["params"].to_string();
    assert!(
        src_params.contains("5.0") && !tgt_params.contains("5.0"),
        "source witness must be the branch's own transform; \
         source = {src_params}, target = {tgt_params}"
    );

    let stats = &body["statistics"];
    assert_eq!(
        stats["conflicts_count"].as_u64(),
        Some(1),
        "statistics must accompany the verdict; body = {body}"
    );
    assert_eq!(body["events_merged"].as_u64(), Some(0), "body = {body}");

    // A conflicted merge mutates nothing.
    let (gs, gb) = dispatch(&state, json_get(&format!("/api/branches/{branch_id}"))).await;
    assert_eq!(gs, StatusCode::OK);
    assert_eq!(gb["state"].as_str(), Some("active"), "body = {gb}");
}

/// `GET /api/branches/{id}/conflicts` — the read-only preview backing
/// the MCP `timeline_conflicts` verb: typed relationship + the exact
/// conflict set a three-way merge would report, with NOTHING merged and
/// no branch state flipped.
#[tokio::test]
async fn branch_conflicts_preview_is_typed_and_read_only() {
    let state = make_test_state().await;
    let (branch_id, _) = seed_conflicting_divergence(&state).await;

    let (hs, main_before) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(hs, StatusCode::OK);
    let main_len_before = main_before.as_array().map(|a| a.len()).unwrap_or(0);

    let (status, body) = dispatch(
        &state,
        json_get(&format!("/api/branches/{branch_id}/conflicts?target=main")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the conflicts preview route must exist and 200; body = {body}"
    );
    assert_eq!(
        body["relationship"]["kind"].as_str(),
        Some("divergent"),
        "body = {body}"
    );
    assert_eq!(
        body["relationship"]["common_prefix"].as_u64(),
        Some(3),
        "body = {body}"
    );
    let conflicts = body["conflicts"]
        .as_array()
        .unwrap_or_else(|| panic!("conflicts must be an array; body = {body}"));
    assert_eq!(conflicts.len(), 1, "body = {body}");
    assert_eq!(conflicts[0]["subject"].as_str(), Some("solid:0"));
    assert_eq!(
        conflicts[0]["conflict_type"].as_str(),
        Some("concurrent_modification")
    );
    assert_eq!(
        body["mergeable"].as_bool(),
        Some(false),
        "a conflicted divergence is not mergeable as-is; body = {body}"
    );

    // READ-ONLY: branch still active, main's history unchanged.
    let (gs, gb) = dispatch(&state, json_get(&format!("/api/branches/{branch_id}"))).await;
    assert_eq!(gs, StatusCode::OK);
    assert_eq!(
        gb["state"].as_str(),
        Some("active"),
        "preview must not flip branch state; body = {gb}"
    );
    let (hs2, main_after) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(hs2, StatusCode::OK);
    assert_eq!(
        main_after.as_array().map(|a| a.len()).unwrap_or(0),
        main_len_before,
        "preview must not append anything to the target"
    );
}

/// `GET /api/timeline/history/{branch}?start=&limit=` — an agent paging
/// its own memory must get exactly the requested window, in order.
/// Before this slice the handler ignored query params and always served
/// the first 100 events.
#[tokio::test]
async fn timeline_history_supports_start_and_limit_paging() {
    let state = make_test_state().await;

    for i in 0..4 {
        let (bs, bbody) = dispatch(
            &state,
            json_post(
                "/api/geometry/box",
                json!({"width": 10.0 + i as f64, "depth": 10.0, "height": 10.0, "name": format!("Paging block {i}")}),
            ),
        )
        .await;
        assert_eq!(bs, StatusCode::OK, "box {i} must 200; body = {bbody}");
    }

    let (status, body) = dispatch(
        &state,
        json_get("/api/timeline/history/main?start=2&limit=2"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "paged history must 200; body = {body}"
    );
    let events = body
        .as_array()
        .unwrap_or_else(|| panic!("history must be an array; body = {body}"));
    let seqs: Vec<u64> = events
        .iter()
        .filter_map(|e| e["sequence_number"].as_u64())
        .collect();
    assert_eq!(
        seqs,
        vec![2, 3],
        "start=2&limit=2 must return exactly sequences [2, 3]; body = {body}"
    );

    // Defaults preserved: no params still serves from sequence 0.
    let (ds, dbody) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(ds, StatusCode::OK);
    // A box create records 3 events (create_box_3d + placement
    // transform + set_name): 4 boxes = 12 events.
    let all: Vec<u64> = dbody
        .as_array()
        .unwrap_or_else(|| panic!("history must be an array; body = {dbody}"))
        .iter()
        .filter_map(|e| e["sequence_number"].as_u64())
        .collect();
    assert_eq!(
        all,
        (0u64..12).collect::<Vec<_>>(),
        "unpaged history unchanged; body = {dbody}"
    );
}

/// `POST /api/timeline/checkpoint` accepts an optional `branch` and
/// answers with the created checkpoint's identity — before this slice
/// the field was rejected (`deny_unknown_fields`), the branch was
/// hardcoded to `main`, and the 201 carried an empty body, so an agent
/// could neither checkpoint its own branch nor learn what it created.
#[tokio::test]
async fn checkpoint_accepts_branch_and_returns_identity() {
    let state = make_test_state().await;

    let (cs, cbody) = dispatch(
        &state,
        json_post("/api/branches", json!({"name": "checkpoint-lane"})),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "branch create must 200; body = {cbody}");
    let branch_id = cbody["id"].as_str().expect("branch id").to_string();

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({"name": "cp-on-branch", "branch": branch_id}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a checkpoint on a named branch must succeed; body = {body}"
    );
    assert!(
        body["id"].as_str().is_some(),
        "the response must identify the created checkpoint; body = {body}"
    );
    assert_eq!(
        body["branch"].as_str(),
        Some(branch_id.as_str()),
        "body = {body}"
    );

    // And it must be listed.
    let (ls, lbody) = dispatch(&state, json_get("/api/timeline/checkpoints")).await;
    assert_eq!(ls, StatusCode::OK);
    assert!(
        lbody
            .as_array()
            .is_some_and(|a| a.iter().any(|c| c["name"] == "cp-on-branch")),
        "the checkpoint must appear in the listing; body = {lbody}"
    );

    // An unknown branch is a typed 404, not a silent main-checkpoint.
    let missing = uuid::Uuid::new_v4();
    let (ms, mbody) = dispatch(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({"name": "cp-nowhere", "branch": missing.to_string()}),
        ),
    )
    .await;
    assert_eq!(
        ms,
        StatusCode::NOT_FOUND,
        "checkpointing a nonexistent branch must 404; body = {mbody}"
    );
}

/// 2026-08-15 item 4 (audit S3/S11): `skip_verification` used to be read by
/// the MCP dispatch gate and then discarded — true only in the MCP process's
/// RAM, never on the durable timeline the checkpoint itself lives in. This
/// pins the fix at the REST boundary, independent of the MCP client: the
/// flag is accepted on the request, echoed in the create response, and —
/// the actually load-bearing property — still readable from a SEPARATE,
/// LATER `GET /api/timeline/checkpoints` call, proving it is a durable
/// record and not merely something the create response happened to echo.
#[tokio::test]
async fn checkpoint_skip_verification_is_forwarded_and_persisted() {
    let state = make_test_state().await;

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({ "name": "relief slot 6 wide x 3 deep", "skip_verification": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body = {body}");
    assert_eq!(
        body["skip_verification"],
        json!(true),
        "the create response must echo the recorded flag; body = {body}"
    );
    let checkpoint_id = body["id"].as_str().expect("checkpoint id").to_string();

    // A SEPARATE read — not the create response — must still show it.
    let (ls, lbody) = dispatch(&state, json_get("/api/timeline/checkpoints")).await;
    assert_eq!(ls, StatusCode::OK);
    let row = lbody
        .as_array()
        .expect("checkpoints array")
        .iter()
        .find(|c| c["id"].as_str() == Some(checkpoint_id.as_str()))
        .unwrap_or_else(|| panic!("the created checkpoint must be listed; body = {lbody}"));
    assert_eq!(
        row["skip_verification"],
        json!(true),
        "a durable, later GET must still report the escape was taken; row = {row}"
    );

    // An ordinary checkpoint (the flag omitted, exactly what every existing
    // caller sends) must record `false`, never `null` or an absent key —
    // ambiguity here would be a confidently-wrong provenance record, the
    // exact failure class this repo treats as worse than absence.
    let (status2, body2) = dispatch(
        &state,
        json_post(
            "/api/timeline/checkpoint",
            json!({ "name": "counterbore ø14 x 6 deep, top face" }),
        ),
    )
    .await;
    assert_eq!(status2, StatusCode::CREATED, "body = {body2}");
    assert_eq!(
        body2["skip_verification"],
        json!(false),
        "an ordinary checkpoint must record skip_verification: false, not null/absent; body = {body2}"
    );
}

// =====================================================================
// Durability disclosure on agent-facing reads (#39 follow-up)
// =====================================================================
//
// `/api/durability/status` and `manifest.durability` (the evidence pack)
// already report a QUARANTINED document honestly — the served model is only
// the clean prefix of the persisted log, a break named loudly. Neither route
// an agent actually reads to decide what exists / what happened
// (`/api/agent/parts/{id}/perception`, `/api/timeline/history/{branch}`)
// carried that fact. These tests pin the fix, reusing the exact quarantine
// recipe `durability_boot_tests::unknown_event_quarantines_and_serves_clean_prefix`
// already proved (real file-backed SQLite across a simulated restart —
// `sqlite::memory:` cannot model this, it dies with the connection).

use crate::durability_boot_tests::{build_state as boot_durability_state, open_db, temp_db_path};

/// Boots a document with one clean box, injects an event the current kernel
/// cannot replay, then reboots against the SAME file — the document comes
/// back QUARANTINED, serving exactly the clean prefix (the box). Returns the
/// rebooted `AppState` and that box's live kernel solid id.
async fn quarantined_state_with_one_solid() -> (AppState, u32) {
    let path = temp_db_path();

    {
        let db = open_db(&path).await;
        let state = boot_durability_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            json_post(
                "/api/geometry/box",
                json!({ "width": 5.0, "depth": 5.0, "height": 5.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("flush must succeed");
    }

    {
        let db = open_db(&path).await;
        let mut events = db
            .load_all_timeline_events(crate::durability::DURABILITY_SESSION_ID)
            .await
            .expect("load persisted events");
        let template = events.pop().expect("at least one persisted box event");
        let max_seq = template.sequence_number;

        let unknown_op = timeline_engine::Operation::Generic {
            command_type: "quarantine_probe_unknown_op_agent_surface".to_string(),
            parameters: json!({}),
        };
        let new_id = Uuid::new_v4().to_string();
        let mut blob = template.data.clone();
        blob["operation"] = serde_json::to_value(&unknown_op).expect("op serializes");
        blob["sequence_number"] = json!(max_seq + 1);
        blob["id"] = json!(new_id);

        let injected = session_manager::TimelineEventData {
            id: new_id,
            session_id: template.session_id.clone(),
            event_type: "quarantine_probe_unknown_op_agent_surface".to_string(),
            user_id: template.user_id.clone(),
            timestamp: template.timestamp,
            data: blob,
            branch_id: template.branch_id.clone(),
            sequence_number: max_seq + 1,
        };
        db.save_timeline_event(crate::durability::DURABILITY_SESSION_ID, &injected)
            .await
            .expect("inject unknown event");
    }

    let db2 = open_db(&path).await;
    let state2 = boot_durability_state(db2, true).await;

    let status = state2.durability_status.read().await.clone();
    assert!(
        matches!(
            status,
            crate::durability::DurabilityStatus::Quarantined { .. }
        ),
        "fixture must actually quarantine the rebooted document; got {status:?}"
    );

    let (ps, parts_body) = dispatch(&state2, json_get("/api/agent/parts")).await;
    assert_eq!(
        ps,
        StatusCode::OK,
        "the clean prefix must still list its parts; body = {parts_body}"
    );
    let solid_id = parts_body
        .as_array()
        .and_then(|a| a.first())
        .and_then(|p| p["id"].as_u64())
        .unwrap_or_else(|| panic!("clean prefix must serve at least one part; body = {parts_body}"))
        as u32;

    (state2, solid_id)
}

/// GATE (RED-first, mutation-proven): on a QUARANTINED document,
/// `GET /api/agent/parts/{id}/perception` (default full-certificate path)
/// discloses the document-level durability state BESIDE the part's own
/// verdict — an agent must not be able to read "SOUND" here and have no
/// reachable way to learn a slice of design history was withheld.
#[tokio::test]
async fn part_perception_discloses_quarantine_on_default_path() {
    let (state, solid_id) = quarantined_state_with_one_solid().await;

    let (status, body) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{solid_id}/perception")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "perception on the clean-prefix part must 200; body = {body}"
    );
    // The part-level verdict is untouched — still a true statement about
    // THIS solid (it really is sound; the document it lives in is not whole).
    assert_eq!(
        body["sound"].as_bool(),
        Some(true),
        "the clean-prefix box is itself a sound solid; body = {body}"
    );
    assert_eq!(
        body["durability"]["state"].as_str(),
        Some("quarantined"),
        "perception on a quarantined document must disclose it via the SAME \
         DurabilityStatus vocabulary /api/durability/status reports \
         (never a bare bool); body = {body}"
    );
    assert_eq!(
        body["durability"]["first_break_kind"].as_str(),
        Some("quarantine_probe_unknown_op_agent_surface"),
        "the disclosure must name the offending event kind, mirroring \
         /api/durability/status; body = {body}"
    );
}

/// GATE: the `?fast=1` opt-out path (lightweight B-Rep-only verdict) also
/// discloses the quarantine — an agent that never runs the full certificate
/// must not be the one left uninformed.
#[tokio::test]
async fn part_perception_discloses_quarantine_on_fast_path() {
    let (state, solid_id) = quarantined_state_with_one_solid().await;

    let (status, body) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{solid_id}/perception?fast=1")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "fast perception on the clean-prefix part must 200; body = {body}"
    );
    assert_eq!(
        body["durability"]["state"].as_str(),
        Some("quarantined"),
        "the fast path must disclose the quarantine too; body = {body}"
    );
}

/// GATE (additive pin): on a NON-quarantined document, `perception`'s
/// payload carries no `durability` key at all — the field is present ONLY
/// when there is something to disclose, so an unaffected caller's parsed
/// shape is byte-for-byte what it was before this change.
#[tokio::test]
async fn part_perception_omits_durability_when_not_quarantined() {
    let state = make_test_state().await;
    let (bs, bbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 4.0, "depth": 4.0, "height": 4.0}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");
    let solid_id = bbody["solid_id"]
        .as_u64()
        .expect("box create must report solid_id");

    let (status, body) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{solid_id}/perception")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "perception must 200; body = {body}");
    assert!(
        body.as_object()
            .is_some_and(|m| !m.contains_key("durability")),
        "a non-quarantined document's perception must carry NO `durability` \
         key (additive, not merely null) — this document is Empty/Active, \
         durability off; body = {body}"
    );
}

/// GATE (RED-first): on a QUARANTINED document, `GET /api/timeline/history`
/// discloses the durability state. The payload's SHAPE changes from a bare
/// array to `{"events": [...], "durability": {...}}` — an agent (and every
/// existing frontend consumer: `Timeline.tsx`, `TimelineGraph.tsx`,
/// `tool-registry-api.ts::fetchTimelineHistory`) already tolerates both
/// shapes, so this is additive at the consumer layer even though the JSON
/// top-level type differs.
#[tokio::test]
async fn timeline_history_discloses_quarantine() {
    let (state, _solid_id) = quarantined_state_with_one_solid().await;

    let (status, body) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "history on a quarantined document must still 200; body = {body}"
    );
    assert!(
        body.is_object(),
        "a quarantined document's history must be the {{events, durability}} \
         object shape, not a bare array; body = {body}"
    );
    let events = body["events"]
        .as_array()
        .unwrap_or_else(|| panic!("body.events must be an array; body = {body}"));
    assert!(
        !events.is_empty(),
        "the clean prefix's events must still be served; body = {body}"
    );
    assert_eq!(
        body["durability"]["state"].as_str(),
        Some("quarantined"),
        "history must disclose the quarantine via the same DurabilityStatus \
         vocabulary; body = {body}"
    );
    assert_eq!(
        body["durability"]["first_break_kind"].as_str(),
        Some("quarantine_probe_unknown_op_agent_surface"),
        "body = {body}"
    );
}

/// GATE (additive pin): on a NON-quarantined document, `timeline/history`
/// stays exactly what it always was — a bare JSON array, no wrapper object,
/// no `durability` noise. Every pre-existing test in this module that reads
/// history via `.as_array().expect(...)` already exercises this; this test
/// names the contract explicitly.
#[tokio::test]
async fn timeline_history_stays_bare_array_when_not_quarantined() {
    let state = make_test_state().await;
    let (bs, bbody) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 3.0, "depth": 3.0, "height": 3.0}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "box create must 200; body = {bbody}");

    let (status, body) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    assert_eq!(status, StatusCode::OK, "history must 200; body = {body}");
    assert!(
        body.is_array(),
        "a non-quarantined document's history must stay a bare array; body = {body}"
    );
}

// =====================================================================
// Durability disclosure on the MUTATING-op path (`certified_response`,
// the ambient perception block embedded in create_box/boolean/fillet_edges/
// etc.'s own response) — the dominant path an agent actually travels. The
// two reads above (`/perception`, `/timeline/history`) are correct but an
// agent that only calls mutating endpoints never reaches them; this closes
// that gap. Reuses `quarantined_state_with_one_solid` — the SAME quarantine
// recipe as every other test in this section.
// =====================================================================

/// GATE (RED-first, mutation-proven): on a QUARANTINED document, a mutating
/// op's own response (`POST /api/geometry/box`, default full-certificate
/// path) discloses the document-level durability state under
/// `perception.durability`, in the SAME shape `GET /perception` uses — an
/// agent that only ever calls mutating endpoints must still learn its
/// document is incomplete, not just an agent that separately polls
/// `/perception`.
#[tokio::test]
async fn certified_response_discloses_quarantine_on_default_path() {
    let (state, _existing_solid_id) = quarantined_state_with_one_solid().await;

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 2.0, "depth": 2.0, "height": 2.0}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a mutating op on the clean prefix must still 200; body = {body}"
    );
    // The new solid's own verdict is untouched — still a true statement about
    // THIS solid (it really is sound; the document it lives in is not whole).
    assert_eq!(
        body["perception"]["sound"].as_bool(),
        Some(true),
        "the freshly created box is itself a sound solid; body = {body}"
    );
    assert_eq!(
        body["perception"]["durability"]["state"].as_str(),
        Some("quarantined"),
        "a mutating op's OWN response, on a quarantined document, must \
         disclose the quarantine under `perception.durability` — the SAME \
         DurabilityStatus vocabulary `/api/durability/status` and \
         `GET /perception` already report (never a bare bool); body = {body}"
    );
    assert_eq!(
        body["perception"]["durability"]["first_break_kind"].as_str(),
        Some("quarantine_probe_unknown_op_agent_surface"),
        "the disclosure must name the offending event kind, mirroring \
         /api/durability/status; body = {body}"
    );
}

/// GATE: the `"fast": true` opt-out (skips the expensive full certificate
/// block in `certified_response`) also discloses the quarantine — an agent
/// that opts out of the expensive certificate has not opted out of knowing
/// its document is incomplete.
#[tokio::test]
async fn certified_response_discloses_quarantine_on_fast_path() {
    let (state, _existing_solid_id) = quarantined_state_with_one_solid().await;

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 2.0, "depth": 2.0, "height": 2.0, "fast": true}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a fast mutating op on the clean prefix must still 200; body = {body}"
    );
    // The fast path skips the full certificate — `sound`/`cert` are absent —
    // but the disclosure is NOT part of that skipped block.
    assert_eq!(
        body["perception"]["durability"]["state"].as_str(),
        Some("quarantined"),
        "the `fast: true` opt-out must disclose the quarantine too; body = {body}"
    );
}

/// GATE (additive pin): on a NON-quarantined document, a mutating op's
/// response carries no `durability` key anywhere — the field is present ONLY
/// when there is something to disclose, so an unaffected caller's response is
/// byte-for-byte what it was before this change.
#[tokio::test]
async fn certified_response_omits_durability_when_not_quarantined() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 4.0, "depth": 4.0, "height": 4.0}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "box create must 200; body = {body}");
    assert!(
        body["perception"]
            .as_object()
            .is_some_and(|m| !m.contains_key("durability")),
        "a non-quarantined document's mutating-op response must carry NO \
         `durability` key anywhere in `perception` (additive, not merely \
         null) — this document is Empty/Active, durability off; body = {body}"
    );
    // Belt-and-braces: the raw wire bytes contain the substring nowhere, not
    // just under the key we happened to check.
    assert!(
        !body.to_string().contains("\"durability\""),
        "a non-quarantined mutating-op response must not contain the \
         `durability` key ANYWHERE in its JSON; body = {body}"
    );
}

// ─── Unknown-key refusal on the primitive endpoints ─────────────────────
//
// The primitive creators take `Json<serde_json::Value>` and probe keys by
// name, so before `refuse_unknown_keys` an unrecognized key was silently
// ignored and its parameter silently DEFAULTED. Measured 2026-08-08: a
// caller sending `"position": {x,y,z}` (a plausible spelling the schema
// never had — the real key is `center`, an [x,y,z] ARRAY) got
// `success: true` with every solid placed at the origin. A day of kernel
// capability probing was poisoned: every "bore 30mm away" was a coincident
// re-cut of the first bore, and the resulting honest-unsound results were
// initially filed as a kernel defect. These tests pin the refusal so the
// wrong call stays inexpressible.

/// The exact payload that poisoned the probes: `position` instead of
/// `center`. Must be a typed 400 that names the bogus key, lists the
/// accepted set, and carries the position→center hint — not a silent
/// origin-placed success.
#[tokio::test]
async fn cylinder_with_position_key_is_refused_not_silently_defaulted() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/cylinder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "radius": 2.0,
                "height": 30.0,
                "position": {"x": -30.0, "y": 15.0, "z": 5.0},
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an unknown key must refuse, not silently default; body = {body}"
    );
    assert_eq!(body["error_code"], "invalid_parameter");
    let msg = body["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains("position") && msg.contains("center"),
        "the refusal must name the bogus key and point at the real one; \
         error = {msg}"
    );
    assert!(
        msg.to_ascii_lowercase().contains("array"),
        "the shape difference (array vs object) is half the trap and must \
         be stated; error = {msg}"
    );
}

/// The box endpoint refuses too — same guard, its own accepted set.
#[tokio::test]
async fn box_with_unknown_key_is_refused() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/box")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "width": 10.0, "depth": 10.0, "height": 10.0,
                "postion": [1.0, 2.0, 3.0],
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body = {body}");
    assert_eq!(body["error_code"], "invalid_parameter");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("postion"),
        "the misspelled key itself must appear in the message; body = {body}"
    );
}

/// The guard must NOT break the documented contract: a fully-valid
/// cylinder request with center+axis still succeeds, and the center is
/// honored (this is the assertion the probes were missing — the part
/// must NOT be at the origin).
#[tokio::test]
async fn cylinder_with_valid_center_still_succeeds_and_is_placed_there() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/cylinder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "radius": 2.0,
                "height": 30.0,
                "center": [-30.0, 15.0, 5.0],
                "axis": [0.0, 0.0, 1.0],
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "body = {body}");
    assert_eq!(body["success"], true);
    // The kernel's own bbox proves placement: centred on (-30, 15) and
    // starting at z=5 — not the origin.
    // Placement oracle: the TESSELLATED mesh the endpoint itself returns.
    // Deliberately NOT `Solid::bounding_box` — that computes from stored
    // vertices only, and an analytic cylinder's only vertices sit on its
    // seam, so its box degenerates to a line at x = center + r (measured:
    // [-28, -28] for this very cylinder — a real latent bug wherever that
    // bbox is displayed, e.g. kernel_state; filed, not fixed here). The
    // mesh samples the whole lateral surface, so its extent reflects the
    // solid's true placement.
    let verts = body["object"]["mesh"]["vertices"]
        .as_array()
        .expect("mesh vertices present");
    assert!(verts.len() >= 9, "expected a real tessellation");
    let coord = |i: usize| verts[i].as_f64().expect("numeric coord");
    let (mut min, mut max) = ([f64::MAX; 3], [f64::MIN; 3]);
    for v in 0..verts.len() / 3 {
        for a in 0..3 {
            let c = coord(v * 3 + a);
            min[a] = min[a].min(c);
            max[a] = max[a].max(c);
        }
    }
    // Chordal tessellation inscribes the circle, so the radial extent is
    // within a chord-sag of the analytic ±2 around (-30, 15) — 0.1 is
    // generous for any default tessellation density. Z is exact: planar
    // caps at 5 and 35.
    assert!(
        (min[0] - (-32.0)).abs() < 0.1 && (max[0] - (-28.0)).abs() < 0.1,
        "x extent must straddle -30, not the origin; got [{}, {}]",
        min[0],
        max[0]
    );
    assert!(
        (min[2] - 5.0).abs() < 1e-6 && (max[2] - 35.0).abs() < 1e-6,
        "z extent must start at the requested center, not the origin; got [{}, {}]",
        min[2],
        max[2]
    );
}

// =====================================================================
// TASK #10 — RECIPES FROM LINEAGE
//
// `GET /api/timeline/recipe/{branch_or_document}` projects a recorded
// event log into a re-parameterizable PLAN: ordered op kinds, their
// recorded parameters verbatim, the per-event recorded intent, the
// checkpoint declarations that cover them, and a summary of the
// certificates AS RECORDED. Pure projection — no new storage, no
// recompute, no fabricated verdict.
// =====================================================================

/// Build a synthetic two-op plan through the LIVE geometry handlers (the
/// same path an agent's MCP calls take), then declare an intent over it
/// with a real checkpoint. Returns the checkpoint name that was declared.
async fn seed_recipe_document(state: &AppState) -> String {
    let (bs, bbody) = dispatch(
        state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [0.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "radius": 41.25, "height": 20.0, "name": "Flange body"}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "base cylinder must 200; body = {bbody}");
    let base_uuid = bbody["object"]["id"]
        .as_str()
        .expect("base cylinder uuid")
        .to_string();

    let (cs, cbody) = dispatch(
        state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [0.0, 0.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 9.0, "height": 22.0}),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "cutter must 200; body = {cbody}");
    let cutter_uuid = cbody["object"]["id"]
        .as_str()
        .expect("cutter uuid")
        .to_string();

    let (os, obody) = dispatch(
        state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": base_uuid, "object_b": cutter_uuid}),
        ),
    )
    .await;
    assert_eq!(os, StatusCode::OK, "difference must 200; body = {obody}");

    let intent = "Slip-on flange DN50 PN16 pattern: D82.5 x 20 disc, 1 x D18 bolt hole";
    let (ks, kbody) = dispatch(
        state,
        json_post(
            "/api/timeline/checkpoint",
            json!({"name": intent, "description": "one declared decision covering the whole plan"}),
        ),
    )
    .await;
    assert_eq!(
        ks,
        StatusCode::CREATED,
        "checkpoint must 201; body = {kbody}"
    );
    intent.to_string()
}

/// #10 RED→GREEN — the recipe of a known synthetic document carries its
/// ORDERED op kinds, their RECORDED parameters (symbolic — the numbers a
/// client edits to re-parameterize), and the checkpoint intent covering
/// them. A projection that dropped any of the three would leave an agent
/// with a log instead of a plan.
#[tokio::test]
async fn recipe_projects_ops_params_and_covering_intent() {
    let state = make_test_state().await;
    let intent = seed_recipe_document(&state).await;

    let (s, body) = dispatch(&state, json_get("/api/timeline/recipe/main")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "#10: GET /api/timeline/recipe/main must be a real route; body = {body}"
    );

    let steps = body["steps"].as_array().expect("recipe carries steps");
    let kinds: Vec<&str> = steps
        .iter()
        .filter_map(|st| st["op_kind"].as_str())
        .collect();
    // ORDER is the whole point of a plan. Asserted over the geometry-bearing
    // kinds: the creation routes also record their own `set_name` events, and
    // pinning those positionally would make this a test of naming policy
    // rather than of the projection's ordering.
    let geometry: Vec<&str> = kinds.iter().copied().filter(|k| *k != "set_name").collect();
    assert_eq!(
        geometry,
        vec![
            "create_cylinder_3d",
            "create_cylinder_3d",
            "boolean_difference"
        ],
        "#10: the recipe must be the ORDERED op kinds of the recorded plan; got {kinds:?}"
    );

    let by_kind = |kind: &str| -> Vec<&Value> {
        steps
            .iter()
            .filter(|st| st["op_kind"].as_str() == Some(kind))
            .collect()
    };

    // Recorded parameters, verbatim — the edit surface. The base disc's
    // radius must come out as the number that was recorded, not a label.
    let cylinders = by_kind("create_cylinder_3d");
    assert_eq!(cylinders.len(), 2, "#10: two cylinders were recorded");
    let base_radius = cylinders[0]["params"]["Create3D"]["parameters"]["radius"]
        .as_f64()
        .unwrap_or_else(|| {
            panic!(
                "#10: the base step must carry its recorded params; got {}",
                cylinders[0]
            )
        });
    assert!(
        (base_radius - 41.25).abs() < 1e-9,
        "#10: recorded radius must project verbatim (41.25); got {base_radius}"
    );
    let cutter_radius = cylinders[1]["params"]["Create3D"]["parameters"]["radius"]
        .as_f64()
        .expect("#10: the cutter step must carry its recorded params");
    assert!(
        (cutter_radius - 9.0).abs() < 1e-9,
        "#10: recorded cutter radius must project verbatim (9.0); got {cutter_radius}"
    );

    // The boolean's operands must survive as SYMBOLIC entity tokens, so a
    // re-issuing client can rebind them to the ids its own re-issue mints.
    let booleans = by_kind("boolean_difference");
    assert_eq!(booleans.len(), 1, "#10: one difference was recorded");
    let inputs = booleans[0]["inputs"]
        .as_array()
        .expect("#10: a boolean step must disclose its operands");
    assert_eq!(
        inputs.len(),
        2,
        "#10: a difference consumes exactly two operands; got {inputs:?}"
    );

    // The declared intent covering the plan.
    let checkpoints = body["checkpoints"]
        .as_array()
        .expect("#10: the recipe must carry the checkpoint declarations");
    assert!(
        checkpoints
            .iter()
            .any(|c| c["name"].as_str() == Some(intent.as_str())),
        "#10: the checkpoint intent must appear in the recipe; got {checkpoints:?}"
    );
    assert!(
        steps
            .iter()
            .any(|st| st["checkpoint"]["name"].as_str() == Some(intent.as_str())),
        "#10: at least one step must be attributed to the covering declaration; got {steps:?}"
    );

    // Completeness disclosure — a recipe that presented a gapped log as a
    // whole plan would be exactly the lie this endpoint cannot tell.
    assert!(
        body["sequence_contiguous"].is_boolean(),
        "#10: the recipe must disclose whether its sequence span is contiguous; got {body}"
    );
    assert_eq!(
        body["step_count"].as_u64(),
        Some(steps.len() as u64),
        "#10: step_count must equal the projected steps; got {body}"
    );

    // `?from=`/`?to=` scope the recipe to ONE decision's span. This is how a
    // client retrieves the bolt-circle sub-plan out of a document holding
    // several builds; an unwindowed projection would hand it every op the
    // document ever recorded and call that the plan.
    let last = steps
        .last()
        .and_then(|st| st["sequence"].as_u64())
        .expect("#10: the recipe must address its steps by sequence");
    let (ws, wbody) = dispatch(
        &state,
        json_get(&format!("/api/timeline/recipe/main?from={last}&to={last}")),
    )
    .await;
    assert_eq!(
        ws,
        StatusCode::OK,
        "windowed recipe must 200; body = {wbody}"
    );
    assert_eq!(
        wbody["step_count"].as_u64(),
        Some(1),
        "#10: a single-sequence window must project exactly that one step; got {wbody}"
    );
    assert_eq!(
        wbody["sequence_range"].as_array().map(|r| r.len()),
        Some(2),
        "#10: the window must state the span it actually covers; got {wbody}"
    );
    assert_eq!(
        wbody["sequence_range"][0].as_u64(),
        Some(last),
        "#10: the windowed span must start where the caller asked; got {wbody}"
    );
    assert_eq!(
        wbody["steps"][0]["op_kind"].as_str(),
        steps[steps.len() - 1]["op_kind"].as_str(),
        "#10: the windowed step must be the SAME step, not a re-derived one; got {wbody}"
    );
}

/// #10 RED→GREEN — a re-issuable plan, not a log. Recorded params alone
/// do NOT round-trip (the recorded cylinder is `Create3D.parameters` with
/// scalar `base_x/base_y/base_z`; the creation route takes `center: [x,y,z]`),
/// so each step must name the route + body that re-issues it.
#[tokio::test]
async fn recipe_steps_carry_a_reissue_call() {
    let state = make_test_state().await;
    let _intent = seed_recipe_document(&state).await;

    let (s, body) = dispatch(&state, json_get("/api/timeline/recipe/main")).await;
    assert_eq!(s, StatusCode::OK, "recipe must 200; body = {body}");
    let steps = body["steps"].as_array().expect("steps");
    let first = |kind: &str| -> Value {
        steps
            .iter()
            .find(|st| st["op_kind"].as_str() == Some(kind))
            .unwrap_or_else(|| panic!("#10: the recipe must contain a `{kind}` step"))
            .clone()
    };

    let base = first("create_cylinder_3d");
    assert_eq!(
        base["reissue"]["path"].as_str(),
        Some("/api/geometry/cylinder"),
        "#10: a create_cylinder_3d step must name the route that re-issues it; got {base}"
    );
    let center = base["reissue"]["body"]["center"]
        .as_array()
        .cloned()
        .expect(
            "#10: the re-issue body must translate the recorded scalars into the route's shape",
        );
    assert_eq!(
        center.len(),
        3,
        "#10: center must be [x,y,z]; got {center:?}"
    );
    assert!(
        (base["reissue"]["body"]["radius"].as_f64().unwrap_or(0.0) - 41.25).abs() < 1e-9,
        "#10: the re-issue body must carry the editable radius; got {}",
        base["reissue"]
    );

    let boolean = first("boolean_difference");
    assert_eq!(
        boolean["reissue"]["body"]["operation"].as_str(),
        Some("difference"),
        "#10: a boolean step must re-issue as the route's own operation spelling; got {}",
        boolean["reissue"]
    );
    let symbolic = boolean["reissue"]["symbolic_operands"]
        .as_array()
        .expect("#10: a boolean's operands are symbolic and must be declared as such");
    assert_eq!(
        symbolic.len(),
        2,
        "#10: both boolean operands are recipe-local tokens the caller must bind; got {symbolic:?}"
    );

    // An op with no re-issue mapping must SAY SO rather than be silently
    // absent or given a guessed call — the difference between a plan that
    // can be trusted and one that cannot.
    let named = first("set_name");
    assert!(
        named["reissue"].is_null(),
        "#10: an unmapped kind must not be handed a guessed call; got {}",
        named["reissue"]
    );
    assert!(
        named["reissue_absent_reason"]
            .as_str()
            .is_some_and(|r| r.contains("set_name")),
        "#10: the absent re-issue must state WHY, naming the kind; got {named}"
    );
}

/// #10 RED→GREEN — an unknown reference is a TYPED 404, never an empty
/// recipe. An empty plan for a document that does not exist is the silent
/// wrong answer this kernel refuses to give.
#[tokio::test]
async fn recipe_unknown_reference_returns_typed_404() {
    let state = make_test_state().await;
    let (s, body) = dispatch(
        &state,
        json_get("/api/timeline/recipe/6a1f0e2c-0000-4000-8000-000000000000"),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "#10: an unregistered reference must 404; body = {body}"
    );
    assert_eq!(
        body["error_code"].as_str(),
        Some("document_not_found"),
        "#10: the refusal must be a TYPED error naming the failure, not a bare status; got {body}"
    );
    assert!(
        body["hint"].as_str().is_some_and(|h| !h.is_empty()),
        "#10: a typed refusal carries the recovery hint; got {body}"
    );
}

/// #10 REHEARSAL (opt-in, `--ignored`) — the recipe projection read against
/// the REAL recorded corpus, not a fixture.
///
/// Why this is `#[ignore]`d rather than part of the sweep: it connects to
/// the developer Postgres the live server persists into
/// (`DATABASE_URL`, same default as `main()`), because the proven flange
/// documents only exist there. It is strictly READ-ONLY — migrations are
/// disabled, the fixture's recorder has no durability sink, and the
/// handler under test issues exactly three reads (`load_documents`,
/// `load_all_timeline_events`, `load_checkpoints`). No document is
/// opened; the live server's model is untouched.
///
/// Run: `cargo test --bin api-server -- --ignored recipe_of_the_slip_on
///       --nocapture --exact
///       router_integration_tests::recipe_of_the_slip_on_document_reads_the_real_corpus`
#[tokio::test]
#[ignore = "reads the developer Postgres corpus; run explicitly"]
async fn recipe_of_the_slip_on_document_reads_the_real_corpus() {
    let document = std::env::var("ROSHERA_RECIPE_DOC")
        .unwrap_or_else(|_| "654105eb-4185-4ff2-9ea1-651248238926".to_string());
    let db_config = DatabaseConfig {
        db_type: DatabaseType::PostgreSQL,
        url: std::env::var("DATABASE_URL")
            .unwrap_or_else(|_| "postgresql://postgres:postgres@localhost/roshera".to_string()),
        max_connections: 2,
        connect_timeout: 5,
        // READ-ONLY: never touch the schema of a database this test only reads.
        run_migrations: false,
    };
    let database: Arc<dyn DatabasePersistence + Send + Sync> = Arc::new(
        session_manager::database::PostgresDatabase::new(&db_config)
            .await
            .expect("developer Postgres must be reachable for this opt-in rehearsal"),
    );
    let state = make_test_state_with_database(database, None, None).await;

    let (s, body) = dispatch(
        &state,
        json_get(&format!("/api/timeline/recipe/{document}")),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "the proven document must project a recipe; body = {body}"
    );

    let steps = body["steps"].as_array().expect("steps").clone();
    println!("REHEARSAL source        : {}", body["source"]);
    println!("REHEARSAL step_count    : {}", body["step_count"]);
    println!("REHEARSAL sequence_range: {}", body["sequence_range"]);
    println!("REHEARSAL contiguous    : {}", body["sequence_contiguous"]);
    println!("REHEARSAL certificates  : {}", body["certificate_summary"]);
    for c in body["checkpoints"].as_array().unwrap_or(&vec![]) {
        println!(
            "REHEARSAL checkpoint    : covers={} empty={} | {}",
            c["covers"], c["covers_is_empty"], c["name"]
        );
    }
    for st in &steps {
        println!(
            "REHEARSAL step {:>4} {:<22} {}",
            st["sequence"],
            st["op_kind"].as_str().unwrap_or("?"),
            serde_json::to_string(&st["params"]).unwrap_or_default()
        );
    }

    let revolve = steps
        .iter()
        .find(|st| st["op_kind"].as_str() == Some("revolve_typed"))
        .expect("the proven build must carry its revolve");
    let meridian = revolve["params"]["profile_segments"]
        .as_array()
        .expect("the revolve's meridian must project verbatim");
    println!(
        "REHEARSAL meridian      : {} segments = {}",
        meridian.len(),
        serde_json::to_string(&revolve["params"]["profile_segments"]).unwrap_or_default()
    );
    assert!(
        meridian.len() >= 4,
        "a flange meridian is a closed section of at least 4 segments; got {}",
        meridian.len()
    );
    assert_eq!(
        revolve["reissue"]["path"].as_str(),
        Some("/api/geometry/revolve"),
        "the revolve must be re-issuable; got {}",
        revolve["reissue"]
    );
    // The recorded tag is `kind`; the route parses `type`. The re-issue body
    // must have made that translation, or the recipe is a log, not a plan.
    assert_eq!(
        revolve["reissue"]["body"]["profile_segments"][0]["type"].as_str(),
        Some("line"),
        "the re-issue body must speak the ROUTE's segment spelling; got {}",
        revolve["reissue"]["body"]["profile_segments"][0]
    );

    let cutters: Vec<&Value> = steps
        .iter()
        .filter(|st| st["op_kind"].as_str() == Some("create_cylinder_3d"))
        .collect();
    let differences = steps
        .iter()
        .filter(|st| st["op_kind"].as_str() == Some("boolean_difference"))
        .count();
    println!(
        "REHEARSAL cutters       : {} cylinders, {} differences",
        cutters.len(),
        differences
    );
    assert!(
        cutters.len() >= 4 && differences >= 4,
        "the bolt circle is built as explicitly placed cutters; got {} cyl / {} diff",
        cutters.len(),
        differences
    );

    let intents: Vec<&str> = body["checkpoints"]
        .as_array()
        .map(|cs| cs.iter().filter_map(|c| c["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        !intents.is_empty(),
        "a proven build carries its declared intent; got none"
    );

    // THE SCOPED RECIPE — the retrievable unit. This document holds several
    // builds, so the whole-log projection is a history, not a plan. The
    // bolt-circle sub-plan of the DN50 build is the window [265, 272]: four
    // explicitly-placed cutters, each followed by its difference. THIS is
    // what a client retrieves and re-parameterizes.
    let (ws, wbody) = dispatch(
        &state,
        json_get(&format!("/api/timeline/recipe/{document}?from=265&to=272")),
    )
    .await;
    assert_eq!(
        ws,
        StatusCode::OK,
        "windowed recipe must 200; body = {wbody}"
    );
    println!(
        "REHEARSAL window        : from=265 to=272 -> step_count={} range={} contiguous={}",
        wbody["step_count"], wbody["sequence_range"], wbody["sequence_contiguous"]
    );
    let wsteps = wbody["steps"].as_array().cloned().unwrap_or_default();
    for st in &wsteps {
        println!(
            "REHEARSAL window step {:>3} {:<20} reissue={} {}",
            st["sequence"],
            st["op_kind"].as_str().unwrap_or("?"),
            st["reissue"]["path"],
            serde_json::to_string(&st["reissue"]["body"]).unwrap_or_default()
        );
    }
    assert_eq!(
        wbody["step_count"].as_u64(),
        Some(8),
        "the bolt-circle sub-plan is 4 cutters + 4 differences; got {}",
        wbody["step_count"]
    );
    let wcut = wsteps
        .iter()
        .filter(|st| st["op_kind"].as_str() == Some("create_cylinder_3d"))
        .count();
    let wdiff = wsteps
        .iter()
        .filter(|st| st["op_kind"].as_str() == Some("boolean_difference"))
        .count();
    assert_eq!(
        (wcut, wdiff),
        (4, 4),
        "the scoped recipe must be exactly 4 cutter ops and their 4 differences; got {wcut}/{wdiff}"
    );
}

// =====================================================================
// Tests — FIDELITY: "is the geometry you asked for the geometry you got?"
//
// The certificate measures TOPOLOGY. The loft octagon shipped CERTIFIED
// SOUND carrying a 9.97% volume shortfall against the circular closed form
// (`geometry-engine/tests/capability_probe_loft_sweep_pattern.rs`) because
// nothing anywhere compared the RESULT to the REQUEST. These gates pin that
// comparison on the wire:
//
//   * the analytic primitives are the CALIBRATION — exactly what was asked
//     for, so the statistic must read ~0 there or it cannot be trusted
//     anywhere else;
//   * a coarse loft ring is SOUND and NOT the requested cross-section, and
//     the two verdicts say so independently;
//   * a quantity that cannot be measured is a stated gap, never a zero.
// =====================================================================

/// A ring of `n` points sampled on a circle of `radius` at height `z` —
/// the wire shape `POST /api/geometry/nurbs_loft` takes for one section.
fn loft_circle_ring(n: usize, radius: f64, z: f64) -> Value {
    Value::Array(
        (0..n)
            .map(|i| {
                let t = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                json!([radius * t.cos(), radius * t.sin(), z])
            })
            .collect(),
    )
}

/// CALIBRATION GATE. An analytic cylinder IS the geometry that was asked for,
/// so its fidelity block must read essentially exact — not merely "inside the
/// band". A non-trivial number here would mean the statistic is wrong, and
/// every other fidelity number in this file would be unreadable.
#[tokio::test]
async fn fidelity_on_a_cylinder_is_exact_the_calibration_case() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({"radius": 7.0, "height": 26.0}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cylinder must 200; body = {body}");

    let fidelity = &body["perception"]["fidelity"];
    assert!(
        fidelity.is_object(),
        "every op whose REQUEST carries measurable parameters must disclose a \
         fidelity block beside `sound`; body = {body}"
    );
    assert_eq!(fidelity["op"].as_str(), Some("cylinder"), "body = {body}");
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(true),
        "an analytic cylinder IS what was asked for; body = {body}"
    );
    let names: Vec<&str> = fidelity["quantities"]
        .as_array()
        .map(|a| a.iter().filter_map(|q| q["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        names.contains(&"radius") && names.contains(&"height"),
        "both requested dimensions must be compared, got {names:?}; body = {body}"
    );
    let worst = fidelity["worst"]["relative_deviation"]
        .as_f64()
        .unwrap_or(f64::NAN);
    assert!(
        worst < 1e-9,
        "THE CALIBRATION BITE: the analytic primitive must measure EXACT, not \
         merely inside the band — worst deviation {worst:e}; body = {body}"
    );
    // Raw numbers ride along so a caller with a tighter contract can judge for
    // itself rather than trusting the boolean.
    let radius_q = fidelity["quantities"]
        .as_array()
        .and_then(|a| a.iter().find(|q| q["name"] == "radius"))
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(radius_q["requested"].as_f64(), Some(7.0), "body = {body}");
    assert!(
        radius_q["method"].as_str().is_some_and(|m| !m.is_empty()),
        "every measured quantity states HOW it was measured; body = {body}"
    );
}

/// The box is measured in its OWN (u, v, u×v) frame, not a world bounding box,
/// so an arbitrarily-posed box is judged against the dimensions the caller
/// actually asked for. Second calibration case.
#[tokio::test]
async fn fidelity_on_a_posed_box_measures_the_requested_frame() {
    let state = make_test_state().await;
    // A frame rotated 45° about +Z: a world bbox would read (w+d)/√2 for the
    // width and fail; the box's own frame reads the requested numbers.
    let s = std::f64::consts::FRAC_1_SQRT_2;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({
                "u_axis": [s, s, 0.0],
                "v_axis": [-s, s, 0.0],
                "width": 12.0, "depth": 5.0, "height": 3.0
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "box must 200; body = {body}");

    let fidelity = &body["perception"]["fidelity"];
    assert_eq!(fidelity["op"].as_str(), Some("box"), "body = {body}");
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(true),
        "a posed analytic box IS what was asked for; body = {body}"
    );
    let worst = fidelity["worst"]["relative_deviation"]
        .as_f64()
        .unwrap_or(f64::NAN);
    assert!(
        worst < 1e-9,
        "a 45°-posed box must still measure exact in its own frame (a world-bbox \
         statistic would be far off here) — worst {worst:e}; body = {body}"
    );
}

/// Revolve discloses the requested meridian's extents against the solid of
/// revolution actually built.
#[tokio::test]
async fn fidelity_on_a_revolve_measures_the_requested_meridian_extents() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({"profile": [[2.0, 0.0], [6.0, 0.0], [6.0, 10.0], [2.0, 10.0]]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "revolve must 200; body = {body}");

    let fidelity = &body["perception"]["fidelity"];
    assert_eq!(fidelity["op"].as_str(), Some("revolve"), "body = {body}");
    let quantities = fidelity["quantities"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let radius = quantities
        .iter()
        .find(|q| q["name"] == "meridian_max_radius")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(
        radius["requested"].as_f64(),
        Some(6.0),
        "the requested max meridian radius is read off the [r,z] profile; body = {body}"
    );
    let extent = quantities
        .iter()
        .find(|q| q["name"] == "meridian_axial_extent")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(extent["requested"].as_f64(), Some(10.0), "body = {body}");
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(true),
        "a rectangular meridian revolved 360° is a plain tube — it IS what was \
         asked for; body = {body}"
    );
}

/// A gap is never a zero. A typed `profile_segments` revolve carries no
/// request-side extents that can be read without evaluating each segment (an
/// arc's extreme radius is not one of its endpoints), so the block states that
/// reason and reports NO numbers — rather than a fabricated `requested: 0`.
#[tokio::test]
async fn fidelity_on_a_typed_segment_revolve_is_a_stated_gap_never_a_zero() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({"profile_segments": typed_nozzle_segments()}),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "typed-segment revolve must 200; body = {body}"
    );

    let fidelity = &body["perception"]["fidelity"];
    assert!(
        fidelity["quantities"]
            .as_array()
            .is_some_and(|a| a.is_empty()),
        "nothing on this arm is measurable, so NOTHING may be reported as \
         measured; body = {body}"
    );
    let gaps = fidelity["gaps"].as_array().cloned().unwrap_or_default();
    assert_eq!(gaps.len(), 1, "exactly one stated gap; body = {body}");
    assert!(
        gaps.first()
            .and_then(|g| g["reason"].as_str())
            .is_some_and(|r| r.contains("profile_segments")),
        "the gap must NAME why it is absent, not merely be absent; body = {body}"
    );
    // AND NO GREEN BOOLEAN EITHER. `fidelity_ok: true` over zero measurements
    // would be "certified sound at 9.97%" in miniature: a thin client that keys
    // off the boolean and never reads `quantities` would be handed a pass over
    // something nobody looked at. The key is ABSENT; `gaps` is the statement.
    assert!(
        fidelity
            .as_object()
            .is_some_and(|m| !m.contains_key("fidelity_ok")),
        "with nothing measured there is NO verdict to give — `fidelity_ok` must \
         be absent, not `true`; body = {body}"
    );
    assert!(
        fidelity["worst"].is_null(),
        "no worst without a measurement; body = {body}"
    );
}

/// The `smooth: true` arm fits a NURBS spline THROUGH the sampled meridian, so
/// the built wall's extreme radius is not obliged to equal `max(profile r)` —
/// this instruments an arm whose deviation nobody had looked at. The assertion
/// is on DISCLOSURE first: whichever way the number falls, the block must carry
/// it WITH ITS SIGN so a caller can judge a wall that overshoots its control
/// polyline differently from one that undershoots it.
#[tokio::test]
async fn fidelity_on_a_smooth_revolve_discloses_the_fitted_wall_deviation() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": [[6.0, 0.0], [4.0, 5.0], [3.5, 10.0], [5.0, 18.0], [8.0, 26.0]],
                "smooth": true,
                "bore_radius": 2.0
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "smooth revolve must 200; body = {body}"
    );

    let fidelity = &body["perception"]["fidelity"];
    assert_eq!(fidelity["op"].as_str(), Some("revolve"), "body = {body}");
    let worst = &fidelity["worst"];
    assert!(
        worst["relative_deviation"]
            .as_f64()
            .is_some_and(f64::is_finite),
        "the smooth arm must still carry a real measured deviation — not a gap, \
         not a silence; body = {body}"
    );
    assert!(
        worst["signed_relative_deviation"]
            .as_f64()
            .is_some_and(f64::is_finite)
            && worst["direction"].as_str().is_some(),
        "and it must carry the SIGN: a fitted wall running OUTSIDE its control \
         polyline is a different fact from one falling short of it; body = {body}"
    );
    // The verdict is PINNED from a measurement, not asserted by hope. If the
    // spline fit ever moves this arm across the 2% band this line goes red —
    // which is the point: the band for a fitted wall then becomes an explicit
    // decision (widen it, or state a gap for the smooth arm) instead of an
    // unnoticed drift in what the kernel builds.
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(true),
        "MEASURED: the spline through this meridian stays inside the 2% band. A \
         red here is a real change in the smooth fit, not a flake — re-measure \
         and decide the band deliberately; body = {body}"
    );
}

/// GREEN: a well-sampled loft ring is skinned into essentially the ring that
/// was asked for.
#[tokio::test]
async fn fidelity_on_a_well_sampled_loft_stays_inside_the_band() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/nurbs_loft",
            json!({"sections": [
                loft_circle_ring(64, 7.0, 0.0),
                loft_circle_ring(64, 4.5, 26.0)
            ]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "loft must 200; body = {body}");

    let fidelity = &body["perception"]["fidelity"];
    assert_eq!(fidelity["op"].as_str(), Some("loft"), "body = {body}");
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(true),
        "a 64-point ring is honoured; body = {body}"
    );
    let worst = fidelity["worst"]["relative_deviation"]
        .as_f64()
        .unwrap_or(f64::NAN);
    assert!(
        worst < 0.02,
        "the normal loft's residual must sit inside the 2% band; got {:.4}%; \
         body = {body}",
        worst * 100.0
    );
    let names: Vec<&str> = fidelity["quantities"]
        .as_array()
        .map(|a| a.iter().filter_map(|q| q["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        names.contains(&"cap_area_bottom") && names.contains(&"cap_area_top"),
        "both end caps are measurable cross-sections, got {names:?}; body = {body}"
    );
}

/// THE MOTIVATING GATE (RED-first). A deliberately-degraded ring density —
/// EIGHT points, the exact density the historical loft defect collapsed every
/// circular profile to — produces a solid that is genuinely closed, genuinely
/// manifold, CERTIFIED SOUND, and is NOT the cross-section that was requested.
///
/// `sound` stays `true`, because the topology genuinely is sound; saying
/// otherwise would swap one false statement for another. `fidelity_ok` is
/// `false` and carries the number. That is the whole point: two independent
/// verdicts, disagreeing exactly when the geometry warrants it.
#[tokio::test]
async fn a_coarse_loft_is_certified_sound_and_fidelity_says_it_is_not_what_was_asked_for() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/nurbs_loft",
            json!({"sections": [
                loft_circle_ring(8, 7.0, 0.0),
                loft_circle_ring(8, 4.5, 26.0)
            ]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "loft must 200; body = {body}");

    assert_eq!(
        body["perception"]["sound"].as_bool(),
        Some(true),
        "THE POINT: the topology certificate is CLEAN. A fidelity deviation must \
         never flip `sound` — an octagonal frustum really is a closed, manifold, \
         self-intersection-free solid; body = {body}"
    );

    let fidelity = &body["perception"]["fidelity"];
    assert_eq!(
        fidelity["fidelity_ok"].as_bool(),
        Some(false),
        "an 8-point ring is NOT the cross-section that was requested, and the \
         only verdict that can see it must say so; body = {body}"
    );
    let worst = fidelity["worst"]["relative_deviation"]
        .as_f64()
        .unwrap_or(f64::NAN);
    assert!(
        worst > 0.02,
        "the deviation must actually EXCEED the band, not merely be reported: \
         {:.4}%; body = {body}",
        worst * 100.0
    );
    // The numbers, not just the boolean: requested and measured both present
    // and distinct, so a caller can see the size of the disagreement.
    let w = &fidelity["worst"];
    let (req, meas) = (
        w["requested"].as_f64().unwrap_or(f64::NAN),
        w["measured"].as_f64().unwrap_or(f64::NAN),
    );
    assert!(
        req.is_finite() && meas.is_finite() && (req - meas).abs() > 1e-6,
        "the block must carry requested AND measured, visibly different; body = {body}"
    );
    // AND THE DIRECTION. The mechanism is symmetric and the two directions are
    // different diagnoses: negative = the kernel built LESS than asked (the
    // octagon defect class), positive = it built MORE (nurbs_loft's documented
    // periodic-cubic interpolation rounding out a coarse request, which is this
    // case). Without the sign a caller cannot tell a kernel defect from a
    // sampling report.
    assert!(
        w["signed_relative_deviation"].as_f64().unwrap_or(f64::NAN) > 0.0
            && w["direction"].as_str() == Some("built LARGER than requested"),
        "the disagreement must be DIRECTED, and this arm is interpolation \
         overshoot, not the octagon's undershoot; body = {body}"
    );
}

/// The `"fast": true` opt-out skips the expensive TOPOLOGY certificate — but a
/// caller who opted out of that has NOT opted out of learning that what it got
/// is not what it asked for. Same argument the durability disclosure already
/// makes one level up.
#[tokio::test]
async fn fidelity_survives_the_fast_certificate_opt_out() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/nurbs_loft",
            json!({"sections": [
                loft_circle_ring(8, 7.0, 0.0),
                loft_circle_ring(8, 4.5, 26.0)
            ], "fast": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "fast loft must 200; body = {body}");
    // `fast: true` skips the FULL-certificate block — `cert` (the per-check
    // breakdown `certified_response` inlines) is what disappears, together
    // with every other certificate-owned key; `cert` is the marker checked
    // here that the expensive path really was skipped.
    assert!(
        body["perception"]
            .as_object()
            .is_some_and(|m| !m.contains_key("cert")),
        "`fast: true` really did skip the full-certificate block; body = {body}"
    );
    assert_eq!(
        body["perception"]["fidelity"]["fidelity_ok"].as_bool(),
        Some(false),
        "the fidelity disclosure is NOT part of the skipped block; body = {body}"
    );
}

/// Additive pin: an op with no measurable requested parameters carries NO
/// fidelity key at all — the block is present only when there is something to
/// say, never an empty husk of zeros.
#[tokio::test]
async fn fidelity_is_absent_on_an_op_with_no_measurable_request() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/cone",
            json!({"base_radius": 4.0, "height": 9.0}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cone must 200; body = {body}");
    assert!(
        body["perception"]
            .as_object()
            .is_some_and(|m| !m.contains_key("fidelity")),
        "the cone is outside this slice; its response must be byte-for-byte \
         what it was before fidelity existed (absent, not null, not zeros); \
         body = {body}"
    );
}

/// PROVENANCE. The harness records what the SERVER says its build is, never what
/// the operator claimed on a command line — an unverified `kernel_sha` is a field
/// asserting something nobody checked. So the server must be able to say.
///
/// The `absent` arm is deliberate: a build with no git context (a source tarball,
/// a vendored build) states the absence with a reason rather than reporting a
/// fabricated sha. Absence is a fact; "unknown" as a value is a lie.
#[tokio::test]
async fn health_reports_the_build_identity_or_states_its_absence() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "/health must return 200 through the live router; body = {body}"
    );

    let build = body
        .get("build")
        .unwrap_or_else(|| panic!("health must carry a `build` object; got {body}"));

    if let Some(absent) = build.get("absent") {
        let reason = absent.as_str().unwrap_or("");
        assert!(
            !reason.trim().is_empty(),
            "an absent build must state WHY, not merely be absent: {build}"
        );
    } else {
        let sha = build
            .get("sha")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("build must carry `sha` or `absent`: {build}"));
        assert!(
            !sha.trim().is_empty(),
            "an empty sha is not an identity — use the absent arm: {build}"
        );
        assert!(
            build.get("dirty").and_then(|v| v.as_bool()).is_some(),
            "build must say whether the tree was dirty; a sha with uncommitted \
             changes is not that sha: {build}"
        );
    }
}

// =====================================================================
// Facet loss across the boolean route's `spawn_blocking` boundary
// (.superpowers/sdd/2026-08-15-constraint-harness-hardening/facet-loss-brief.md)
// =====================================================================

/// A capturing `EventSink` that records the full `(TimelineEvent, document)`
/// pair the drain worker hands it — the same pattern
/// `timeline_engine::recorder_bridge`'s own test suite uses to observe
/// `DOCUMENT_OVERRIDE`, because the document never lands on the event
/// itself (it is the sink's persistence key, not event content — see that
/// module's `EventSink` doc comment).
#[derive(Default)]
struct FacetCapturingSink {
    persisted: std::sync::Mutex<Vec<(timeline_engine::TimelineEvent, Option<String>)>>,
}

#[async_trait::async_trait]
impl timeline_engine::EventSink for FacetCapturingSink {
    async fn persist(
        &self,
        event: &timeline_engine::TimelineEvent,
        document: Option<&str>,
    ) -> Result<(), String> {
        self.persisted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((event.clone(), document.map(str::to_owned)));
        Ok(())
    }

    async fn persist_discarding(
        &self,
        event: &timeline_engine::TimelineEvent,
        _discard: &timeline_engine::RedoTailDiscard,
        document: Option<&str>,
    ) -> Result<(), String> {
        self.persist(event, document).await
    }
}

/// THE RED for the facet-loss defect. `boolean_operation` runs its kernel
/// call inside `bounded_exec::bounded_model_op`'s `spawn_blocking` closure —
/// a DIFFERENT OS thread from the request task the four global middleware
/// layers (`agent_author_layer` / `agent_intent_layer` / `agent_origin_layer`
/// / `document_scope_layer`) scoped `AUTHOR_OVERRIDE` / `INTENT_OVERRIDE` /
/// `ORIGIN_OVERRIDE` / `DOCUMENT_OVERRIDE` on. Tokio task-locals do not cross
/// a `spawn_blocking` boundary by inheritance — `37541ab3` proved this for a
/// FIFTH override on this same route (`ACK_UNSOUND_OVERRIDE`) and fixed it
/// by re-entering the scope INSIDE the closure, on the thread that actually
/// runs the kernel call. That commit's own doc comment flagged, but did not
/// fix, whether the other four survive the same route.
///
/// Drives a real boolean union through the FULL router (every global
/// middleware layer live, exactly as production wires them in
/// `build_router`) with all four headers declared, and reads back what the
/// drain worker actually handed the durability sink — the only place
/// `document` is observable at all, and the same envelope `author` and the
/// `roshera.intent` / `roshera.origin` facets travel in.
///
/// A caller that DID declare all four must never see them silently dropped:
/// this project names that as worse than a plain, honest absence.
#[tokio::test]
async fn boolean_route_carries_declared_facets_across_the_spawn_blocking_boundary() {
    let sink = Arc::new(FacetCapturingSink::default());
    let sink_dyn: Arc<dyn timeline_engine::EventSink> = sink.clone();

    let db_config = DatabaseConfig {
        db_type: DatabaseType::SQLite,
        url: "sqlite::memory:".to_string(),
        max_connections: 4,
        connect_timeout: 5,
        run_migrations: true,
    };
    let database: Arc<dyn DatabasePersistence + Send + Sync> = Arc::new(
        SqliteDatabase::new(&db_config)
            .await
            .expect("sqlite::memory: must initialise"),
    );
    let state = make_test_state_with_database(database, Some(sink_dyn), None).await;
    let (uuid_a, _sa, uuid_b, _sb) = seed_two_overlapping_boxes(&state).await;

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/boolean")
        .header("content-type", "application/json")
        .header("x-roshera-agent", "facet-probe-agent")
        .header("x-roshera-intent", "close the facet-loss defect")
        .header("x-roshera-intent-turn", "7")
        .header("x-roshera-document", "facet-probe-doc")
        .body(Body::from(
            json!({
                "operation": "union",
                "object_a": uuid_a.to_string(),
                "object_b": uuid_b.to_string(),
            })
            .to_string(),
        ))
        .expect("static request must build");

    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "union must 200; body = {body}");

    // Drain barrier: the recorder's worker persists asynchronously off the
    // request task; wait for it to actually reach the sink before reading.
    let _ = state.timeline_recorder.flush().await;

    let captured = sink.persisted.lock().unwrap_or_else(|p| p.into_inner());
    let (event, document) = captured
        .iter()
        .find(|(e, _)| {
            matches!(
                &e.operation,
                timeline_engine::types::Operation::Generic { command_type, .. }
                    if command_type.to_lowercase().contains("boolean")
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "the boolean op must reach the durability sink; captured kinds = {:?}",
                captured
                    .iter()
                    .map(|(e, d)| (
                        crate::handlers::timeline::operation_kind(&e.operation),
                        d.clone()
                    ))
                    .collect::<Vec<_>>()
            )
        });

    assert_eq!(
        event.author,
        timeline_engine::Author::AIAgent {
            id: "facet-probe-agent".to_string(),
            model: "facet-probe-agent".to_string(),
        },
        "the request's declared agent must reach the durable event's author \
         even though the kernel call ran on a spawn_blocking thread — a \
         request that DID declare an author must never fall back to the \
         recorder's default; event = {event:?}"
    );

    let params = match &event.operation {
        timeline_engine::Operation::Generic { parameters, .. } => parameters,
        other => panic!("expected Operation::Generic, got {other:?}"),
    };
    assert_eq!(
        params["facets"]["roshera.intent"]["text"].as_str(),
        Some("close the facet-loss defect"),
        "the request's declared intent must reach the durable event — an \
         absence here means the caller DID declare intent and it was \
         silently dropped, which this project names as worse than a plain \
         absence; event params = {params}"
    );
    // M3 (2026-08-15 closeout residual): the request sends
    // `x-roshera-intent-turn: 7` above but nothing previously asserted it
    // reached the facet — dropping `IntentContext::turn_id` would have
    // stayed green.
    assert_eq!(
        params["facets"]["roshera.intent"]["turn_id"].as_str(),
        Some("7"),
        "the request's declared intent turn must reach the durable event's \
         IntentFacet — dropping IntentContext::turn_id across the \
         spawn_blocking boundary must not stay silently unnoticed; \
         event params = {params}"
    );
    assert_eq!(
        params["facets"]["roshera.origin"]["channel"].as_str(),
        Some("mcp"),
        "the MCP wire signature (agent + intent headers together) must \
         reach the durable event as origin `mcp`, not fall back to \
         `not_determined`; event params = {params}"
    );
    assert_eq!(
        document.as_deref(),
        Some("facet-probe-doc"),
        "the request's declared document must reach the durability sink's \
         persist call — never silently fall back to the ambient active \
         document; captured document = {document:?}"
    );
}

/// THE ABSENCE-DIRECTION RED for the facet-loss defect (M3, 2026-08-15
/// closeout residual). The sibling test above only proves the four
/// PRESENT headers survive the `spawn_blocking` boundary; it says nothing
/// about a request that declares NONE of them. This project's whole
/// argument for that commit is that materialising an absent override as a
/// default "swaps one silent lie for another" — an `unwrap_or_default()`
/// slipped into `bounded_exec::snapshot_request_scope` would pass the
/// sibling test unchanged while failing this one: the event would carry a
/// fabricated `roshera.intent` facet, `roshera.origin: "not_determined"`
/// instead of the honest unconditional `"rest"`, or a fabricated document
/// instead of `None`.
///
/// Drives the SAME real boolean union through the FULL router with no
/// `x-roshera-*` headers at all, and asserts the honest absence pattern:
/// `Author::System` (the recorder's own default, never overridden),
/// no `roshera.intent` facet key at all, `roshera.origin: "rest"` (origin
/// is scoped UNCONDITIONALLY by `agent_origin_layer` — see that layer's own
/// doc — so it is always present, just never `"mcp"` without the wire
/// signature), and `document: None` on the durability sink's `persist`
/// call (the sink's own ambient-document fallback happens deeper than
/// this boundary — see `TimelineRecorder::record`'s doc comment).
#[tokio::test]
async fn boolean_route_with_no_headers_records_no_facets_across_the_spawn_blocking_boundary() {
    let sink = Arc::new(FacetCapturingSink::default());
    let sink_dyn: Arc<dyn timeline_engine::EventSink> = sink.clone();

    let db_config = DatabaseConfig {
        db_type: DatabaseType::SQLite,
        url: "sqlite::memory:".to_string(),
        max_connections: 4,
        connect_timeout: 5,
        run_migrations: true,
    };
    let database: Arc<dyn DatabasePersistence + Send + Sync> = Arc::new(
        SqliteDatabase::new(&db_config)
            .await
            .expect("sqlite::memory: must initialise"),
    );
    let state = make_test_state_with_database(database, Some(sink_dyn), None).await;
    let (uuid_a, _sa, uuid_b, _sb) = seed_two_overlapping_boxes(&state).await;

    // Deliberately NO x-roshera-* headers of any kind.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/boolean")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "operation": "union",
                "object_a": uuid_a.to_string(),
                "object_b": uuid_b.to_string(),
            })
            .to_string(),
        ))
        .expect("static request must build");

    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "union must 200; body = {body}");

    let _ = state.timeline_recorder.flush().await;

    let captured = sink.persisted.lock().unwrap_or_else(|p| p.into_inner());
    let (event, document) = captured
        .iter()
        .find(|(e, _)| {
            matches!(
                &e.operation,
                timeline_engine::types::Operation::Generic { command_type, .. }
                    if command_type.to_lowercase().contains("boolean")
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "the boolean op must reach the durability sink; captured kinds = {:?}",
                captured
                    .iter()
                    .map(|(e, d)| (
                        crate::handlers::timeline::operation_kind(&e.operation),
                        d.clone()
                    ))
                    .collect::<Vec<_>>()
            )
        });

    assert_eq!(
        event.author,
        timeline_engine::Author::System,
        "no x-roshera-agent header means no declared author — the event \
         must carry the recorder's own honest default, never a fabricated \
         agent; event = {event:?}"
    );

    let params = match &event.operation {
        timeline_engine::Operation::Generic { parameters, .. } => parameters,
        other => panic!("expected Operation::Generic, got {other:?}"),
    };
    assert!(
        params["facets"].get("roshera.intent").is_none(),
        "no x-roshera-intent header means no declared intent — an \
         `unwrap_or_default()` slip in snapshot_request_scope would \
         fabricate a facet here; event params = {params}"
    );
    assert_eq!(
        params["facets"]["roshera.origin"]["channel"].as_str(),
        Some("rest"),
        "origin is scoped UNCONDITIONALLY by agent_origin_layer, so it is \
         always present — but with no agent+intent wire signature it must \
         read the honest `rest`, never `mcp` and never dropped to \
         `not_determined`; event params = {params}"
    );
    assert!(
        document.is_none(),
        "no x-roshera-document header means no bound document — the \
         durability sink's persist call must receive None, never a \
         fabricated document id and never a silent fallback to the ambient \
         active document baked in at this boundary; captured document = \
         {document:?}"
    );
}

/// IMP-2: the import response carries each part's id, name and verdict, not
/// its mesh. Neither client reads the mesh (the browser re-reads the scene
/// snapshot; the MCP tool reads ids and perception), and 572 meshes held as
/// JSON values ran the server out of memory on the robot arm.
#[tokio::test]
async fn import_step_response_carries_verdicts_not_meshes() {
    let mut fresh_model = BRepModel::new();
    {
        let mut builder = TopologyBuilder::new(&mut fresh_model);
        builder
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("box primitive must build for positive size");
    }
    let mut tmp_path = std::env::temp_dir();
    tmp_path.push(format!(
        "roshera_import_nomesh_test_{}.step",
        Uuid::new_v4()
    ));
    export_engine::formats::step::export_brep_to_step(&fresh_model, &tmp_path)
        .await
        .expect("STEP export of a single box must succeed");

    let state = make_test_state().await;
    let request = import_step_post(json!({
        "path": tmp_path.to_string_lossy().to_string(),
    }));
    let (status, body) = dispatch(&state, request).await;
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(status, StatusCode::OK, "import must succeed; body = {body}");

    let objects = body["objects"].as_array().expect("objects");
    assert_eq!(objects.len(), 1);
    let o = &objects[0];
    assert!(o["id"].is_string() && o["solid_id"].is_u64(), "ids: {o}");
    assert_eq!(o["sound"], json!(true), "a box imports sound: {o}");
    assert_eq!(o["perception"]["sound"], json!(true), "perception: {o}");
    assert!(
        o.get("mesh").is_none(),
        "the response must not carry the part's mesh"
    );
    let snap = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/scene/snapshot")
            .body(Body::empty())
            .expect("static request must build"),
    )
    .await
    .1;
    assert_eq!(
        snap["objects"][0]["sound"],
        json!(true),
        "the snapshot reads the cached verdict (names were set before certifying)"
    );
}

/// SK-C4 on the wire: a dimension edit whose solve does not converge is
/// reverted even when the plain DOF count reads under-constrained. Two
/// free points carry `Distance(5)` twice (4 parameters, 2 rows by count);
/// editing one to 7 leaves no configuration that satisfies both. The
/// solve status used to come from the count — `UnderConstrained`, which
/// this route accepts as success — so the contradictory value was kept.
/// The solve report also carries its rank-adjudicated DOF analysis.
#[tokio::test]
async fn a_dimension_edit_that_cannot_converge_is_reverted_whatever_the_count() {
    use geometry_engine::sketch2d::{
        Constraint, ConstraintPriority, DimensionalConstraint, EntityRef, Point2dId,
    };
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    assert!(status.is_success(), "create sketch: {status} {body}");
    let sketch = body["id"].as_str().expect("sketch id").to_string();

    let mut points = Vec::new();
    for x in [0.0, 5.0] {
        let (status, body) = dispatch(
            &state,
            json_post(
                &format!("/api/csketch/{sketch}/point"),
                json!({ "x": x, "y": 0.0 }),
            ),
        )
        .await;
        assert!(status.is_success(), "add point: {status} {body}");
        let id: Uuid = serde_json::from_value(body["id"].clone()).expect("point id");
        points.push(EntityRef::Point(Point2dId(id)));
    }
    let mut constraints = Vec::new();
    for _ in 0..2 {
        let c = Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            points.clone(),
            ConstraintPriority::Required,
        );
        let (status, body) = dispatch(
            &state,
            json_post(
                &format!("/api/csketch/{sketch}/constraint"),
                serde_json::to_value(&c).expect("constraint json"),
            ),
        )
        .await;
        assert!(status.is_success(), "add constraint: {status} {body}");
        constraints.push(body["id"].as_str().expect("constraint id").to_string());
    }

    let (status, body) = dispatch(
        &state,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!(
                "/api/csketch/{sketch}/constraint/{}/value",
                constraints[1]
            ))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "value": 7.0 }).to_string()))
            .expect("patch request"),
    )
    .await;
    assert!(
        !status.is_success(),
        "5 and 7 for one distance cannot both hold; the edit must be \
         reverted, not accepted as under-constrained: {status} {body}"
    );
    // The route runs the kernel's dimension edit: its conflict says why
    // and carries the `folded` list (empty: a contradiction, not a
    // mirror choice turned over).
    let details = if body["details"].is_object() {
        &body["details"]
    } else {
        &body["error"]["details"]
    };
    assert_eq!(details["reason"], "not_converged", "{body}");
    assert_eq!(details["folded"], json!([]), "{body}");

    let (status, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sketch}/solve"), json!({})),
    )
    .await;
    assert!(status.is_success(), "solve: {status} {body}");
    assert_eq!(
        body["dof"]["redundant"].as_array().map(Vec::len),
        Some(1),
        "the reverted sketch is consistent again, and the solve report \
         names the duplicate distance: {body}"
    );
}

/// The first dimension of `kind` reading `value` on the drawing, as
/// `(dimension id, pid)`.
pub(crate) fn drawing_dimension(
    drawing: &serde_json::Value,
    kind: &str,
    value: f64,
) -> Option<(String, String)> {
    drawing["views"].as_array()?.iter().find_map(|v| {
        v["dimensions"].as_array()?.iter().find_map(|d| {
            let matches = d["kind"].as_str() == Some(kind)
                && (d["value"].as_f64().unwrap_or(f64::NAN) - value).abs() < 1e-6;
            if matches {
                Some((
                    d["id"].as_str()?.to_string(),
                    d["pid"].as_str()?.to_string(),
                ))
            } else {
                None
            }
        })
    })
}

/// The value the drawing now shows for the dimension with persistent id `pid`.
fn drawing_value_by_pid(drawing: &serde_json::Value, pid: &str) -> Option<f64> {
    drawing["views"].as_array()?.iter().find_map(|v| {
        v["dimensions"]
            .as_array()?
            .iter()
            .find(|d| d["pid"].as_str() == Some(pid))
            .and_then(|d| d["value"].as_f64())
    })
}

/// Drawing-driven edit, end to end: editing the bore's Ø6 on the sheet to Ø8
/// changes the PART (its drill radius becomes 4 through a mould) and the
/// re-derived sheet reads Ø8.
#[tokio::test]
async fn editing_a_drawing_dimension_changes_the_part() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    // The boolean's result is the most recently registered part.
    let part_uuid = {
        state
            .uuid_to_local
            .iter()
            .max_by_key(|e| *e.value())
            .map(|e| *e.key())
            .expect("the bored part is registered")
    };
    let (cs, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    assert_eq!(
        cs,
        StatusCode::OK,
        "drawing create must 200; body = {created}"
    );
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();

    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (dim_id, pid) = drawing_dimension(&sheet, "diameter", 6.0)
        .expect("the Ø6 bore is dimensioned on the sheet");

    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "the edit must apply; body = {edited}");
    assert_eq!(edited["driver"]["parameter"], "radius", "{edited}");
    assert!(
        (edited["driver"]["new_value"].as_f64().unwrap_or(0.0) - 4.0).abs() < 1e-9,
        "{edited}"
    );

    let r = live_bore_radius(&state).await.expect("a bore face");
    assert!(
        (r - 4.0).abs() < 1e-6,
        "the LIVE part's bore radius is now 4, got {r}"
    );

    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let shown = drawing_value_by_pid(&after, &pid).expect("the same dimension, by pid");
    assert!(
        (shown - 8.0).abs() < 1e-6,
        "the sheet now reads Ø8, got {shown}"
    );
}

/// One bore, two cutters, edited from the sheet: the live mounting plate's Ø30
/// was cut through the plate and again through a boss, with equal coaxial
/// cutters. The edit is planned as ONE feature and committed as ONE step --
/// both radii move -- through the real route. Before, the planner answered
/// "undecided" (each cutter nudged alone breaks the part) after minutes.
#[tokio::test]
async fn editing_a_bore_cut_by_two_cutters_moves_both() {
    let state = make_test_state().await;
    let (_, b) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 20.0, "depth": 20.0, "height": 20.0}),
        ),
    )
    .await;
    let mut part = b["object"]["id"].as_str().expect("box id").to_string();
    // Two equal coaxial cutters meeting end to end at z = 10 (box z in [0, 20]).
    for (z, h) in [(-1.0, 11.0), (10.0, 11.0)] {
        let (cs, c) = dispatch(
            &state,
            json_post(
                "/api/geometry/cylinder",
                json!({"center": [0.0, 0.0, z], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": h}),
            ),
        )
        .await;
        assert_eq!(cs, StatusCode::OK, "cutter: {c}");
        let cutter = c["object"]["id"].as_str().expect("cutter id").to_string();
        let (os, o) = dispatch(
            &state,
            json_post(
                "/api/geometry/boolean",
                json!({"operation": "difference", "object_a": part, "object_b": cutter}),
            ),
        )
        .await;
        assert_eq!(os, StatusCode::OK, "cut: {o}");
        part = o["object"]["id"]
            .as_str()
            .or_else(|| o["result"]["id"].as_str())
            .map(str::to_string)
            .unwrap_or(part);
    }
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (cs, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "drawing create: {created}");
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (dim_id, _pid) = drawing_dimension(&sheet, "diameter", 6.0)
        .expect("the Ø6 bore is dimensioned on the sheet");

    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "the edit must apply; body = {edited}");
    assert_eq!(
        edited["driver"]["linked"].as_array().map(Vec::len),
        Some(1),
        "the second cutter moves with the first: {edited}"
    );

    // No radius-3 wall is left anywhere in the live part.
    let model = state.model.read().await;
    let mut radii: Vec<f64> = Vec::new();
    for (_, face) in model.faces.iter() {
        if let Some(surf) = model.surfaces.get(face.surface_id) {
            if let Some(cyl) = surf
                .as_any()
                .downcast_ref::<geometry_engine::primitives::surface::Cylinder>()
            {
                radii.push(cyl.radius);
            }
        }
    }
    assert!(!radii.is_empty(), "the bore walls exist");
    assert!(
        radii.iter().all(|r| (r - 4.0).abs() < 1e-6),
        "both cutters moved to r 4: {radii:?}"
    );
}

/// The timeline plays like a video: scrubbing reads stored frames. Before,
/// every scrub step replayed the history from event 0 (4.4 s per step on the
/// live mounting plate). The disconnection gate for `timeline_engine::frames`:
/// the scrub ROUTE goes through the frame cache.
#[tokio::test]
async fn scrubbing_back_and_forward_reads_frames() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let (_, history) = dispatch(&state, json_get("/api/timeline/history/main")).await;
    let seqs: Vec<u64> = history
        .as_array()
        .expect("history array")
        .iter()
        .filter_map(|e| e["sequence_number"].as_u64())
        .collect();
    let last = *seqs.iter().max().expect("a recorded history");
    let earlier = *seqs
        .iter()
        .filter(|s| **s < last)
        .max()
        .expect("two events");

    let scrub = |seq: u64| format!("/api/timeline/scrub/main/{seq}");
    let (s1, first) = dispatch(&state, json_get(&scrub(last))).await;
    assert_eq!(s1, StatusCode::OK, "{first}");
    assert!(
        first["frames"]["events_reexecuted"].as_u64().unwrap_or(0) > 0,
        "{first}"
    );
    for seq in [earlier, last, earlier] {
        let (s, body) = dispatch(&state, json_get(&scrub(seq))).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(
            body["frames"]["events_reexecuted"].as_u64(),
            Some(0),
            "scrubbing to {seq} must read a stored frame: {}",
            body["frames"]
        );
        assert!(
            !body["objects"].as_array().map_or(true, Vec::is_empty),
            "the frame shows the part"
        );
    }
}

/// "Add view ▸ Left" on an ordinary drawing: another view of the part
/// already on the sheet, placed by the kernel in free space. Before, a
/// drawing owned by the document refused every added view (the source had to
/// name a part-tab), and the form asked for X/Y in millimetres.
#[tokio::test]
async fn adding_a_view_like_an_existing_one_places_itself() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (cs, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "drawing create: {created}");
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let views_before = sheet["views"].as_array().map(Vec::len).unwrap_or(0);
    let front = sheet["views"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["projection"]["kind"] == "front"))
        .and_then(|v| v["id"].as_str())
        .expect("a FRONT view")
        .to_string();

    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/views"),
            json!({ "name": "LEFT", "like_view": front, "projection": {"kind": "left"} }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "add view: {body}");
    let aligned = body["aligned"]
        .as_bool()
        .expect("the response says whether it is aligned");

    // Neither a source nor a view to copy: refused by name.
    let (bad, refusal) = dispatch(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/views"),
            json!({ "name": "X", "projection": {"kind": "top"} }),
        ),
    )
    .await;
    assert!(bad.is_client_error(), "{bad} {refusal}");
    assert!(refusal.to_string().contains("like_view"), "{refusal}");

    let uuid = Uuid::parse_str(&drawing_id).expect("uuid");
    let handle = state.drawings.get(&uuid).expect("drawing registered");
    let drawing = handle.read().await.clone();
    assert_eq!(drawing.views.len(), views_before + 1, "one view added");
    let layout = geometry_engine::drawing::layout::compute_layout(&drawing);
    let geo: Vec<_> = layout
        .items
        .iter()
        .filter(|i| i.kind == geometry_engine::drawing::layout::SheetItemKind::ViewGeometry)
        .collect();
    let new_idx = drawing.views.len() - 1;
    let new_rect = geo
        .iter()
        .find(|i| i.owner_view == Some(new_idx))
        .expect("the new view is drawn")
        .bbox;
    for other in geo.iter().filter(|i| i.owner_view != Some(new_idx)) {
        assert!(
            !new_rect.intersects(&other.bbox, 0.0),
            "the new view overlaps view {:?}",
            other.owner_view
        );
    }
    if aligned {
        // Third angle (the default): LEFT on FRONT's row, to its left.
        let fi = drawing
            .views
            .iter()
            .position(|v| v.projection == geometry_engine::drawing::types::ProjectionType::Front)
            .expect("FRONT");
        let front = geo
            .iter()
            .find(|i| i.owner_view == Some(fi))
            .expect("front geometry")
            .bbox;
        assert!(new_rect.x1 < front.x0, "aligned LEFT is left of FRONT");
        assert!(
            ((new_rect.y0 + new_rect.y1) - (front.y0 + front.y1)).abs() < 1e-6,
            "aligned LEFT is on FRONT's row"
        );
    }
}

/// An edit made from the sheet reaches the 3D view. The mould changed the
/// live model (the boss read Ø42 on the server) while the viewport kept the
/// old mesh: the server never sent the `SceneSync` frame the app already
/// handles. Every replay that replaces the live model now pushes one.
#[tokio::test]
async fn an_edit_from_the_sheet_pushes_the_new_scene_to_the_viewport() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (dim_id, _) = drawing_dimension(&sheet, "diameter", 6.0).expect("the Ø6 bore");

    let mut rx = crate::geometry_broadcaster().subscribe();
    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "{edited}");

    // Frames from other tests share the broadcaster: look for OUR scene.
    let mut synced = false;
    while let Ok(text) = rx.try_recv() {
        let frame: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if frame["type"] == "SceneSync"
            && frame["payload"]["objects"]
                .as_array()
                .is_some_and(|objs| objs.iter().any(|o| o["id"] == part_uuid.to_string()))
        {
            synced = true;
        }
    }
    assert!(
        synced,
        "the edit must push a SceneSync carrying the edited part"
    );
}

/// A dimension edit rebuilds the part and its sheets -- and keeps what the
/// engineer typed into the title block. Before, the edit's reconcile
/// replaced the sheet with a fresh derivation: material and approval gone.
#[tokio::test]
async fn a_dimension_edit_keeps_the_title_block() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    // A person signed in approves (the approver is their login) and edits
    // the part's value (rules audit B4/B5).
    let (ts, tb) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        crate::durability_boot_tests::patch(
            &format!("/api/drawings/{drawing_id}/title-block"),
            json!({ "material": "S275", "approved_by": "V. Sharma" }),
        ),
    )
    .await;
    assert_eq!(ts, StatusCode::OK, "{tb}");
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (dim_id, _) = drawing_dimension(&sheet, "diameter", 6.0).expect("the Ø6 bore");
    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "{edited}");
    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(
        after["title_block"]["material"], "S275",
        "{}",
        after["title_block"]
    );
    assert_eq!(after["title_block"]["approved_by"], "test-person");
}

/// Selecting a dimension finds what drives it (once, while the value is
/// typed); the edit then reuses that answer and only solves. The answer is
/// tied to the history it was found on.
#[tokio::test]
async fn selecting_a_dimension_finds_its_driver_and_the_edit_reuses_it() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (dim_id, pid) = drawing_dimension(&sheet, "diameter", 6.0).expect("the Ø6 bore");

    let route = format!("/api/drawings/{drawing_id}/dimensions/{dim_id}/driver");
    let (s1, first) = dispatch(&state, json_get(&route)).await;
    assert_eq!(s1, StatusCode::OK, "{first}");
    assert_eq!(first["resolution"]["verdict"], "driven", "{first}");
    assert_eq!(first["resolution"]["driver"]["parameter"], "radius");
    assert_eq!(first["cached"], false);
    let (_, second) = dispatch(&state, json_get(&route)).await;
    assert_eq!(
        second["cached"], true,
        "the same history answers from the cache"
    );

    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "{edited}");
    assert_eq!(
        edited["driver_cached"], true,
        "the edit reused the driver: {edited}"
    );
    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let shown = drawing_value_by_pid(&after, &pid).expect("same dimension");
    assert!(
        (shown - 8.0).abs() < 1e-6,
        "the edit still lands exactly: {shown}"
    );

    // The history moved (the edit appended a mould): the old answer is not
    // reused.
    let (_, third) = dispatch(&state, json_get(&route)).await;
    assert_eq!(third["cached"], false, "a new history is searched afresh");
}

/// An engineer switches hidden lines off on one view (and renames it): the
/// sheet shows it, a bad edit is refused without changing anything, and the
/// edit is history -- undo puts the view back as it was.
#[tokio::test]
async fn a_view_edit_applies_refuses_bad_input_and_undoes() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let front_of = |sheet: &Value| -> Value {
        sheet["views"]
            .as_array()
            .and_then(|vs| vs.iter().find(|v| v["projection"]["kind"] == "front"))
            .cloned()
            .expect("a FRONT view")
    };
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let front = front_of(&sheet);
    let vid = front["id"].as_str().expect("view id").to_string();
    assert_eq!(front["show_hidden"], true, "hidden lines show by default");
    let patch = |body: Value| {
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/drawings/{drawing_id}/views/{vid}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    };

    let (bs, bad) = dispatch(&state, patch(json!({ "show_hidden": false, "scale": 0.0 }))).await;
    assert_eq!(bs, StatusCode::BAD_REQUEST, "{bad}");
    let (_, unchanged) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(
        front_of(&unchanged)["show_hidden"],
        true,
        "a refused edit changes nothing"
    );

    let (os, ok) = dispatch(&state, patch(json!({ "show_hidden": false }))).await;
    assert_eq!(os, StatusCode::OK, "{ok}");
    let (rs, renamed) = dispatch(&state, patch(json!({ "name": "ELEVATION" }))).await;
    assert_eq!(rs, StatusCode::OK, "{renamed}");
    let (_, edited) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let f = front_of(&edited);
    assert_eq!(f["show_hidden"], false);
    assert_eq!(f["name"], "ELEVATION");

    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    assert_ne!(undone["success"], false, "{undone}");
    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    // Undo takes back only the rename; the sheet is rebuilt from history, so
    // the earlier hidden-lines edit survives only if it replays.
    let f = front_of(&after);
    assert_eq!(f["name"], front["name"], "undo restores the name");
    assert_eq!(f["show_hidden"], false, "the earlier edit is replayed");
}

/// Rescaling a view never puts it on top of another: a scale with no room
/// anywhere is refused with the reason; one that fits moves the view only as
/// far as it must, and the placement is history (a later undo keeps it).
#[tokio::test]
async fn a_rescale_is_placed_clear_or_refused_and_replays() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let right_of = |sheet: &Value| -> Value {
        sheet["views"]
            .as_array()
            .and_then(|vs| vs.iter().find(|v| v["projection"]["kind"] == "right"))
            .cloned()
            .expect("a RIGHT view")
    };
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let vid = right_of(&sheet)["id"].as_str().expect("id").to_string();
    let patch = |body: Value| {
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/drawings/{drawing_id}/views/{vid}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    };

    let (ns, none) = dispatch(&state, patch(json!({ "scale": 50.0 }))).await;
    assert_eq!(ns, StatusCode::BAD_REQUEST, "{none}");
    assert!(
        none["error"]
            .as_str()
            .is_some_and(|e| e.contains("no room")),
        "{none}"
    );

    let (os, ok) = dispatch(&state, patch(json!({ "scale": 0.5 }))).await;
    assert_eq!(os, StatusCode::OK, "{ok}");
    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let placed = right_of(&after);
    assert_eq!(placed["scale"], 0.5);

    // A later edit, undone: the sheet is rebuilt from history and the
    // rescale's recorded placement must come back exactly.
    let (rs, renamed) = dispatch(&state, patch(json!({ "name": "SIDE" }))).await;
    assert_eq!(rs, StatusCode::OK, "{renamed}");
    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    let (_, replayed) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let r = right_of(&replayed);
    assert_eq!(r["scale"], 0.5);
    assert_eq!(
        r["position_mm"], placed["position_mm"],
        "the placement replays"
    );
}

/// Dragging a view on the sheet behaves like established CAD, end to end:
/// a drop onto another view is refused with a typed 409 and the sheet is
/// unchanged; TOP keeps FRONT's column whatever the drag's sideways part and
/// the response says where it really went; FRONT carries its projected views
/// in one recorded step, which one undo takes back; `aligned` is measured
/// (an isometric has no projection line: `null`).
#[tokio::test]
async fn dragging_a_view_is_resolved_refused_or_recorded() {
    use geometry_engine::drawing::layout::view_geometry_rect;
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let uuid = Uuid::parse_str(&drawing_id).expect("uuid");
    let sheet = |state: &AppState| {
        let handle = state.drawings.get(&uuid).expect("drawing registered");
        async move { handle.read().await.clone() }
    };
    let d0 = sheet(&state).await;
    let h = d0.sheet().height();
    let view = |d: &geometry_engine::drawing::types::Drawing, kind: &str| {
        d.views
            .iter()
            .find(|v| serde_json::to_value(v.projection).expect("kind")["kind"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("a {kind} view"))
    };
    let centre = |v: &geometry_engine::drawing::types::ProjectedView| {
        let r = view_geometry_rect(v, h).expect("geometry");
        [0.5 * (r.x0 + r.x1), 0.5 * (r.y0 + r.y1)]
    };
    let positions = |d: &geometry_engine::drawing::types::Drawing| {
        d.views
            .iter()
            .map(|v| (v.name.clone(), v.position_mm))
            .collect::<Vec<_>>()
    };
    let patch = |vid: Uuid, body: Value| {
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/drawings/{drawing_id}/views/{vid}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    };
    let (front, top, iso) = (view(&d0, "front"), view(&d0, "top"), view(&d0, "isometric"));

    // 1. The isometric dropped on FRONT: a typed refusal, nothing moves.
    let (ci, cf) = (centre(&iso), centre(&front));
    let onto_front = [
        iso.position_mm[0] + (cf[0] - ci[0]),
        iso.position_mm[1] - (cf[1] - ci[1]),
    ];
    let (s, refused) = dispatch(
        &state,
        patch(iso.id.0, json!({ "position_mm": onto_front })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error_code"], "view_placement_refused", "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|e| e.contains("overlap") && e.contains("FRONT")),
        "a human reason naming the view in the way: {refused}"
    );
    assert_eq!(refused["details"]["reason"], "overlaps", "{refused}");
    assert_eq!(
        positions(&sheet(&state).await),
        positions(&d0),
        "nothing moved"
    );

    // 2. TOP dragged up 3 and sideways 7: it stays in FRONT's column, and
    //    the response reports where it went.
    let asked = [top.position_mm[0] + 7.0, top.position_mm[1] + 3.0];
    let (s, moved) = dispatch(&state, patch(top.id.0, json!({ "position_mm": asked }))).await;
    assert_eq!(s, StatusCode::OK, "{moved}");
    let d1 = sheet(&state).await;
    let t1 = view(&d1, "top");
    assert!(
        (centre(&t1)[0] - centre(&front)[0]).abs() < 1e-9,
        "TOP keeps FRONT's column"
    );
    assert_eq!(
        moved["view"]["position_mm"],
        json!(t1.position_mm),
        "the response gives the resolved place: {moved}"
    );
    assert_eq!(moved["requested_position_mm"], json!(asked), "{moved}");
    assert_eq!(
        moved["projected"], true,
        "the sideways part was dropped: {moved}"
    );
    assert_eq!(moved["aligned"], true, "measured on its line: {moved}");

    // 3. FRONT dragged: TOP and RIGHT come with it, in one step.
    let d_before_front = d1.clone();
    let delta = [-4.0, -3.0];
    let to = [
        front.position_mm[0] + delta[0],
        front.position_mm[1] + delta[1],
    ];
    let (s, carried) = dispatch(&state, patch(front.id.0, json!({ "position_mm": to }))).await;
    assert_eq!(s, StatusCode::OK, "{carried}");
    let d2 = sheet(&state).await;
    for kind in ["top", "right"] {
        let was = view(&d_before_front, kind).position_mm;
        assert_eq!(
            view(&d2, kind).position_mm,
            [was[0] + delta[0], was[1] + delta[1]],
            "{kind} moves with FRONT"
        );
    }
    let listed = carried["moved_views"].as_array().expect("moved_views");
    assert_eq!(listed.len(), 3, "FRONT, TOP, RIGHT: {carried}");
    assert_eq!(listed[0]["id"], json!(front.id.0), "the dragged view first");
    assert_eq!(carried["aligned"], true, "FRONT's views are on their lines");

    // One undo takes the whole FRONT move back.
    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    assert_eq!(
        positions(&sheet(&state).await),
        positions(&d_before_front),
        "undo restores FRONT and the views it carried"
    );

    // 4. The isometric has no projection line: `aligned` is not claimed.
    let p = iso.position_mm;
    let (s, nudged) = dispatch(
        &state,
        patch(iso.id.0, json!({ "position_mm": [p[0] + 1.0, p[1]] })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{nudged}");
    assert!(nudged["aligned"].is_null(), "{nudged}");
}

/// A drawing made before an ordinary modelling step (here a second hole cut
/// by a boolean -- live it was fillets and chamfers on a hub) is brought up
/// to date when exported, like a drawing that regenerates when opened. The
/// export used to refuse it as stale against the live part, for good.
#[tokio::test]
async fn an_export_brings_a_sheet_up_to_date_after_a_later_feature() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();

    // A later feature: a second, smaller hole.
    let (cs, cyl) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({"center": [5.0, 5.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 22.0}),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "{cyl}");
    let (bs, cut) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": part_uuid.to_string(), "object_b": cyl["object"]["id"]}),
        ),
    )
    .await;
    assert_eq!(bs, StatusCode::OK, "{cut}");

    let (es, body) =
        dispatch_raw(&state, json_get(&format!("/api/drawings/{drawing_id}/svg"))).await;
    assert_eq!(
        es,
        StatusCode::OK,
        "the export brings the sheet up to date: {}",
        String::from_utf8_lossy(&body)
    );
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let holes = sheet["hole_sites"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(
        holes, 2,
        "both holes are on the exported sheet: {}",
        sheet["hole_sites"]
    );
}

/// A later feature that changes no printed dimension -- a fillet on a
/// vertical edge of the bored box -- still reaches the exported sheet. The
/// export's freshness check asked only whether the printed facts still match
/// the part, so a sheet without the fillet passed as current (found live: an
/// R3 hub fillet never appeared on the hub's sheet).
#[tokio::test]
async fn an_export_shows_a_feature_that_changes_no_dimension() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let (part_uuid, solid) = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| (*e.key(), *e.value()))
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, before) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    // The TOP view's visible polylines, as (x, y) points in view millimetres.
    let top_polylines = |sheet: &Value| -> Vec<Vec<(f64, f64)>> {
        sheet["views"]
            .as_array()
            .and_then(|vs| vs.iter().find(|v| v["projection"]["kind"] == "top"))
            .and_then(|v| v["polylines"].as_array())
            .map(|ps| {
                ps.iter()
                    .map(|p| {
                        p["points"]
                            .as_array()
                            .map(|pts| {
                                pts.iter()
                                    .filter_map(|q| Some((q[0].as_f64()?, q[1].as_f64()?)))
                                    .collect()
                            })
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    // The 20 mm box's corners in the TOP view, and the R2 fillet arc a corner
    // would get: centred 2 mm in from both sides, from one side to the other.
    // A count of polylines is not this measure: the far rim of the bore lies
    // under the near one and leaves a varying number of sub-0.1 mm stubs.
    let corners = [(10.0, 10.0), (-10.0, 10.0), (-10.0, -10.0), (10.0, -10.0)];
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 1e-6;
    let fillet_arc_at = |polys: &[Vec<(f64, f64)>], (x, y): (f64, f64)| -> bool {
        let (sx, sy) = (x.signum(), y.signum());
        let centre = (x - 2.0 * sx, y - 2.0 * sy);
        let ends = [(x - 2.0 * sx, y), (x, y - 2.0 * sy)];
        polys.iter().any(|p| {
            p.len() >= 3
                && p.iter()
                    .all(|q| ((q.0 - centre.0).hypot(q.1 - centre.1) - 2.0).abs() < 1e-6)
                && p.first().zip(p.last()).is_some_and(|(f, l)| {
                    (near(*f, ends[0]) && near(*l, ends[1]))
                        || (near(*f, ends[1]) && near(*l, ends[0]))
                })
        })
    };
    let outline_reaches = |polys: &[Vec<(f64, f64)>], corner: (f64, f64)| -> bool {
        polys.iter().flatten().any(|q| near(*q, corner))
    };
    let before_polys = top_polylines(&before);
    assert!(
        corners
            .iter()
            .all(|c| !fillet_arc_at(&before_polys, *c) && outline_reaches(&before_polys, *c)),
        "before the fillet the TOP view is a sharp-cornered square: {before_polys:?}"
    );

    // Fillet one vertical edge of the box: no overall size changes.
    let (_, picked) = dispatch(
        &state,
        json_post(
            &format!("/api/agent/parts/{solid}/select-edge"),
            json!({"curve_kind": "line", "convexity": "convex", "direction": [0.0, 0.0, 1.0]}),
        ),
    )
    .await;
    let edge = picked["edge_id"]
        .as_u64()
        .or_else(|| {
            picked["candidates"]
                .as_array()
                .and_then(|c| c.first())
                .and_then(Value::as_u64)
        })
        .expect("a vertical edge");
    let (fs, filleted) = dispatch(
        &state,
        json_post(
            "/api/geometry/fillet",
            json!({"object": part_uuid.to_string(), "edges": [edge], "radius": 2.0}),
        ),
    )
    .await;
    assert_eq!(fs, StatusCode::OK, "{filleted}");

    let (es, body) =
        dispatch_raw(&state, json_get(&format!("/api/drawings/{drawing_id}/svg"))).await;
    assert_eq!(es, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let after_polys = top_polylines(&after);
    let rounded: Vec<_> = corners
        .iter()
        .filter(|c| fillet_arc_at(&after_polys, **c))
        .collect();
    assert_eq!(
        rounded.len(),
        1,
        "the exported sheet's TOP view shows the R2 fillet at one corner: {after_polys:?}"
    );
    assert!(
        !outline_reaches(&after_polys, *rounded[0]),
        "the filleted corner is no longer drawn sharp: {after_polys:?}"
    );
}

/// Undo puts a removed view back: the sheet is rebuilt from the history at
/// the undone position. Before, undo/redo rewound the history but never
/// rebuilt the sheets -- the view stayed gone.
#[tokio::test]
async fn undoing_a_view_removal_brings_the_view_back() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (_, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let iso = sheet["views"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["name"] == "ISOMETRIC"))
        .and_then(|v| v["id"].as_str())
        .expect("an ISOMETRIC view")
        .to_string();
    let (rs, removed) = dispatch(
        &state,
        crate::durability_boot_tests::del(&format!("/api/drawings/{drawing_id}/views/{iso}")),
    )
    .await;
    assert!(rs.is_success(), "remove view: {removed}");
    let has_iso = |sheet: &serde_json::Value| {
        sheet["views"]
            .as_array()
            .is_some_and(|vs| vs.iter().any(|v| v["name"] == "ISOMETRIC"))
    };
    let (_, after_remove) =
        dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert!(!has_iso(&after_remove), "the view is removed");

    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    assert_ne!(undone["success"], false, "{undone}");
    let (_, after_undo) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert!(has_iso(&after_undo), "undo brings the ISOMETRIC view back");
}

/// A dimension nothing on the timeline drives is refused as reference-only,
/// never "edited" by scaling or approximation.
#[tokio::test]
async fn editing_an_unknown_drawing_dimension_is_refused() {
    let state = make_test_state().await;
    let (s, body) = dispatch(
        &state,
        json_post(
            &format!("/api/drawings/{}/dimensions/d0", Uuid::new_v4()),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
}

/// Sheet-space centre (y up) of the view named `name` in a drawing's JSON.
fn view_centre(drawing: &serde_json::Value, name: &str) -> [f64; 2] {
    let v = drawing["views"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["name"] == name))
        .unwrap_or_else(|| panic!("no {name} view"));
    let f = |p: &serde_json::Value| p.as_f64().unwrap_or(f64::NAN);
    let (pos, s, e) = (&v["position_mm"], f(&v["scale"]), &v["extent"]);
    [
        f(&pos[0]) + s * 0.5 * (f(&e["min_x"]) + f(&e["max_x"])),
        f(&pos[1]) + s * 0.5 * (f(&e["min_y"]) + f(&e["max_y"])),
    ]
}

pub(crate) async fn bored_part_with_drawing(state: &AppState, query: &str) -> String {
    let _drill = seed_bored_box_live(state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (cs, created) = dispatch(
        state,
        json_post(
            &format!("/api/parts/uuid/{part_uuid}/drawing{query}"),
            json!({}),
        ),
    )
    .await;
    assert_eq!(
        cs,
        StatusCode::OK,
        "drawing create must 200; body = {created}"
    );
    created["id"].as_str().expect("drawing id").to_string()
}

/// A drawing switched to first angle STAYS first angle when a part edit made
/// through the drawing regenerates it — the switch is recorded, and the
/// timeline's re-derivation honours it.
#[tokio::test]
async fn a_first_angle_switch_survives_editing_the_part_through_the_drawing() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "").await;

    let (ps, switched) = dispatch(
        &state,
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/drawings/{drawing_id}/projection"))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "projection": "first" }).to_string()))
            .expect("request"),
    )
    .await;
    assert_eq!(ps, StatusCode::OK, "{switched}");
    assert_eq!(switched["quality"]["passed"], true, "{switched}");

    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(sheet["projection"], "first", "{}", sheet["projection"]);
    let (f, t) = (view_centre(&sheet, "FRONT"), view_centre(&sheet, "TOP"));
    assert!(t[1] < f[1], "first angle: TOP below FRONT");

    let (dim_id, _pid) =
        drawing_dimension(&sheet, "diameter", 6.0).expect("the Ø6 bore is dimensioned");
    let (es, edited) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim_id}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(es, StatusCode::OK, "{edited}");

    let (_, after) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(
        after["projection"], "first",
        "the regenerated sheet keeps first angle"
    );
    let (f, t) = (view_centre(&after, "FRONT"), view_centre(&after, "TOP"));
    assert!(t[1] < f[1], "still TOP below FRONT after the regeneration");
    assert!(
        drawing_dimension(&after, "diameter", 8.0).is_some(),
        "and it shows Ø8"
    );
}

/// The on-screen sheet is a PREVIEW, not an export (found rehearsing the demo
/// video, 2026-11-18: every redraw took 7-8 s and wrote a `drawing.export`
/// event into the history). The preview renders the sheet as it stands: no
/// export gates (those keep defective FILES from leaving), no history event,
/// and the same bytes again until the sheet changes.
///
/// Mutation: record an export event in `preview_svg` -> the history grows
/// -> RED.
#[tokio::test]
async fn the_sheet_preview_renders_without_recording_or_gating() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "").await;
    let main = timeline_engine::BranchId::main();
    // The recorder is asynchronous: let the drawing's own creation land
    // before counting, so the count compares only what the preview adds.
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush");
    let before = crate::handlers::timeline::applied_events(&state, &main)
        .await
        .expect("history")
        .len();

    let route = format!("/api/drawings/{drawing_id}/preview.svg");
    let (s1, first) = dispatch_raw(&state, json_get(&route)).await;
    assert_eq!(s1, StatusCode::OK, "the preview renders");
    let text = String::from_utf8(first.clone()).expect("utf-8 svg");
    assert!(text.contains("<svg"), "an SVG");
    let (s2, second) = dispatch_raw(&state, json_get(&route)).await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(first, second, "the same sheet previews the same bytes");

    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush");
    let after = crate::handlers::timeline::applied_events(&state, &main)
        .await
        .expect("history")
        .len();
    assert_eq!(
        after, before,
        "previewing a sheet records nothing in the history"
    );
}

/// A preview of a drawing bound to another model is still refused: it would
/// draw a sheet about a different part.
#[tokio::test]
async fn the_sheet_preview_of_an_unknown_drawing_is_not_found() {
    let state = make_test_state().await;
    let (s, _) = dispatch_raw(
        &state,
        json_get(&format!(
            "/api/drawings/{}/preview.svg",
            uuid::Uuid::new_v4()
        )),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A drawing can be created first-angle directly.
#[tokio::test]
async fn a_drawing_can_be_created_first_angle() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "?projection=first").await;
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(sheet["projection"], "first");
}

/// The timeline's chapters are KEPT with the history's frames: the first
/// request certifies the history and stores the response under the
/// history's hash; the next request for the same history is that stored
/// response, byte for byte, never a second certification (it re-certified
/// on every request -- 41-52 s per call on a document with STEP imports,
/// 2026-11-18). A history that changes (undo) has a different key, so it is
/// never served the old rows.
///
/// Mutation: drop the store in `get_chapters` -> nothing is kept -> RED.
#[tokio::test]
async fn the_timeline_chapters_are_kept_until_the_history_changes() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let main = timeline_engine::BranchId::main();

    let (s, first) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {first}");
    let events = crate::handlers::timeline::applied_events(&state, &main)
        .await
        .expect("applied history");
    let key = crate::handlers::timeline::chapters_cache_key(&events, &main);
    let kept = state
        .frames
        .presentation(&key)
        .expect("the first request keeps its chapters with the history's frames");
    let kept: serde_json::Value = serde_json::from_slice(&kept).expect("kept as JSON");
    assert_eq!(kept, first, "what is kept is exactly what was served");
    let (_, second) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_eq!(
        second, first,
        "the same history is served the same chapters"
    );

    let (us, ubody) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": uuid::Uuid::new_v4().to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "undo; body = {ubody}");
    let after_events = crate::handlers::timeline::applied_events(&state, &main)
        .await
        .expect("applied history after undo");
    assert_ne!(
        crate::handlers::timeline::chapters_cache_key(&after_events, &main),
        key,
        "a changed history has its own key"
    );
    let (_, after) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_ne!(
        after, first,
        "an undone step is not served the old chapters"
    );
}

/// The timeline Map is one feature graph (Varun 2026-11-18: "one look at map
/// should tell everything"): the features, what each was built on, who made
/// it, its sizes, and the recipe. A drilled box: the hole is built on the box.
///
/// Mutation: drop the edges from the response -> RED.
#[tokio::test]
async fn the_feature_graph_wires_a_drilled_box_and_counts_who_made_it() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let (s, body) = dispatch(&state, json_get("/api/timeline/feature-graph/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let features = body["features"].as_array().expect("features");
    assert_eq!(features.len(), 2, "box and hole; body = {body}");
    let edges = body["edges"].as_array().expect("edges");
    assert_eq!(
        edges.len(),
        1,
        "the hole is built on the box; body = {body}"
    );
    assert_eq!(edges[0]["from"], features[0]["anchor"]);
    assert_eq!(edges[0]["to"], features[1]["anchor"]);
    assert_eq!(body["summary"]["features"], 2);
    let by = body["summary"]["by_agent"].as_u64().unwrap_or(0)
        + body["summary"]["by_user"].as_u64().unwrap_or(0);
    assert!(
        by <= 2,
        "authors are counted, never invented; body = {body}"
    );
    let recipe = body["recipe"].as_array().expect("recipe");
    assert_eq!(
        recipe.len(),
        2,
        "one recipe line per feature; body = {body}"
    );
    for f in features {
        assert!(
            f["display_name"].is_string() && f["sizes"].is_array(),
            "{f}"
        );
    }
    assert!(
        !body.to_string().contains("solid:"),
        "no kernel ids in the map's words"
    );
}

/// An empty history is an empty map, not an error.
#[tokio::test]
async fn the_feature_graph_of_an_empty_history_is_empty() {
    let state = make_test_state().await;
    let (s, body) = dispatch(&state, json_get("/api/timeline/feature-graph/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    assert_eq!(body["features"].as_array().map_or(99, Vec::len), 0);
    assert_eq!(body["edges"].as_array().map_or(99, Vec::len), 0);
}

/// The map is kept with the history's frames until the history changes, like
/// the chapters it is made from.
///
/// Mutation: drop the store in `get_feature_graph` -> nothing kept -> RED.
#[tokio::test]
async fn the_feature_graph_is_kept_until_the_history_changes() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let main = timeline_engine::BranchId::main();
    let (_, first) = dispatch(&state, json_get("/api/timeline/feature-graph/main")).await;
    let events = crate::handlers::timeline::applied_events(&state, &main)
        .await
        .expect("history");
    let key = crate::handlers::timeline::feature_graph_cache_key(&events, &main);
    let kept = state
        .frames
        .presentation(&key)
        .expect("kept with the history's frames");
    let kept: serde_json::Value = serde_json::from_slice(&kept).expect("json");
    assert_eq!(kept, first);
}

/// The timeline's rows are chapters -- engineering features, like a CAD
/// feature tree (Varun 2026-11-13). A box drilled through by a cylinder the
/// subtract consumes is two chapters, a box and a hole, each sound, each
/// naming the step that defines it. An undone step is not part of the part:
/// after undoing the drill, the cutter is a cylinder of its own.
#[tokio::test]
async fn the_timeline_lists_chapters_and_leaves_out_undone_steps() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;

    let (s, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let chapters = body["chapters"].as_array().expect("chapters array");
    let kinds: Vec<&str> = chapters.iter().filter_map(|c| c["kind"].as_str()).collect();
    assert_eq!(kinds, ["box", "hole"], "body = {body}");
    for c in chapters {
        assert_eq!(
            c["sound"], true,
            "every chapter of a sound part is sound; {c}"
        );
        assert!(
            c["anchor"].is_u64(),
            "each chapter names its defining step; {c}"
        );
        assert!(
            c["author"].is_string(),
            "each chapter says who made it; {c}"
        );
    }
    assert!(
        chapters[1]["events"].as_array().map_or(0, Vec::len) >= 2,
        "the hole holds its cutter and its subtract; {}",
        chapters[1]
    );

    let (us, ubody) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": uuid::Uuid::new_v4().to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "undo; body = {ubody}");
    assert_eq!(ubody["success"], true, "undo; body = {ubody}");
    let (s, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let kinds: Vec<&str> = body["chapters"]
        .as_array()
        .expect("chapters array")
        .iter()
        .filter_map(|c| c["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        ["box", "cylinder"],
        "the undone subtract is not a chapter; body = {body}"
    );
}

/// The film strip shows a real picture of the part after each chapter
/// (Varun 2026-11-13). The picture at a step is the model replayed to that
/// step (frame cache) and rendered isometric, served as a PNG the timeline
/// can use directly. The box before and after the drill are different
/// pictures; a step the branch does not have is refused, never drawn as
/// something else.
#[tokio::test]
async fn the_film_strip_pictures_the_part_as_it_stood_at_each_chapter() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let (_, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let anchors: Vec<u64> = body["chapters"]
        .as_array()
        .expect("chapters")
        .iter()
        .filter_map(|c| c["anchor"].as_u64())
        .collect();
    assert_eq!(anchors.len(), 2, "box and hole; body = {body}");

    let picture = |seq: u64| {
        let state = state.clone();
        async move {
            dispatch_raw(
                &state,
                json_get(&format!("/api/timeline/frame/main/{seq}/picture?size=128")),
            )
            .await
        }
    };
    let (s_box, png_box) = picture(anchors[0]).await;
    let (s_hole, png_hole) = picture(anchors[1]).await;
    assert_eq!((s_box, s_hole), (StatusCode::OK, StatusCode::OK));
    for png in [&png_box, &png_hole] {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "a PNG");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        assert_eq!(w, 128, "at the requested size");
    }
    assert_ne!(
        png_box, png_hole,
        "the part before and after the drill differ"
    );

    let (s, _) = picture(9_999).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a step the branch does not have");
}

/// Sliding through the history revisits steps over and over (Varun
/// 2026-11-13: a video-style slider). A step's meshes and picture are kept
/// with its frame: the second visit is served from the cache with exactly
/// the same content, and a step keeps showing ITS state after the part has
/// moved on -- a cache never serves another step's geometry.
#[tokio::test]
async fn a_revisited_step_is_served_from_the_frame_cache_unchanged() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let (_, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let box_step = body["chapters"][0]["anchor"].as_u64().expect("box anchor");

    let (s1, first) = dispatch(
        &state,
        json_get(&format!("/api/timeline/scrub/main/{box_step}")),
    )
    .await;
    let (s2, second) = dispatch(
        &state,
        json_get(&format!("/api/timeline/scrub/main/{box_step}")),
    )
    .await;
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(
        first["frames"]["step_cached"], false,
        "first visit renders; {}",
        first["frames"]
    );
    assert_eq!(
        second["frames"]["step_cached"], true,
        "second visit is cached; {}",
        second["frames"]
    );
    assert_eq!(
        first["objects"], second["objects"],
        "the same meshes either way"
    );
    assert!(first["objects"].as_array().is_some_and(|o| !o.is_empty()));

    let picture = |seq: u64| {
        let state = state.clone();
        async move {
            let response = build_router(state)
                .oneshot(json_get(&format!(
                    "/api/timeline/frame/main/{seq}/picture?size=96"
                )))
                .await
                .expect("router answers");
            let cached = response
                .headers()
                .get("x-roshera-frame-cache")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let bytes = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("bytes");
            (cached, bytes.to_vec())
        }
    };
    let (c1, p1) = picture(box_step).await;
    let (c2, p2) = picture(box_step).await;
    assert_eq!((c1.as_deref(), c2.as_deref()), (Some("miss"), Some("hit")));
    assert_eq!(p1, p2, "the same picture either way");

    // The part moves on: the box's step still shows the box alone.
    let (s, _) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 5.0, "depth": 5.0, "height": 5.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, again) = dispatch(
        &state,
        json_get(&format!("/api/timeline/scrub/main/{box_step}")),
    )
    .await;
    assert_eq!(
        again["objects"], first["objects"],
        "a step keeps showing its own state"
    );
}

/// Heavy parts: a step's meshes travel as binary (`?format=bin`, magic
/// `RSCB` v1) -- the same numbers as the JSON answer, read in place by the
/// app instead of parsed from text; kept with the step's frame like the rest.
#[tokio::test]
async fn a_step_travels_as_binary_with_the_same_meshes() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;
    let (_, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let seq = body["chapters"][1]["anchor"].as_u64().expect("hole anchor");
    let (_, json) = dispatch(&state, json_get(&format!("/api/timeline/scrub/main/{seq}"))).await;

    let fetch = |state: AppState| async move {
        let response = build_router(state)
            .oneshot(json_get(&format!(
                "/api/timeline/scrub/main/{seq}?format=bin"
            )))
            .await
            .expect("router answers");
        let cached = response
            .headers()
            .get("x-roshera-frame-cache")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("bytes");
        (cached, bytes.to_vec())
    };
    let (c1, bin) = fetch(state.clone()).await;
    let (c2, again) = fetch(state.clone()).await;
    assert_eq!((c1.as_deref(), c2.as_deref()), (Some("miss"), Some("hit")));
    assert_eq!(bin, again);

    assert_eq!(&bin[..4], b"RSCB");
    let u32_at = |o: usize| u32::from_le_bytes([bin[o], bin[o + 1], bin[o + 2], bin[o + 3]]);
    assert_eq!(u32_at(4), 1, "version");
    let json_len = u32_at(8) as usize;
    let header: Value = serde_json::from_slice(&bin[12..12 + json_len]).expect("header json");
    let mut at = (12 + json_len).div_ceil(4) * 4;
    let objects = header["objects"].as_array().expect("objects");
    let want = json["objects"].as_array().expect("json objects");
    assert_eq!(objects.len(), want.len());
    for (o, w) in objects.iter().zip(want) {
        assert_eq!(o["id"], w["id"]);
        let mut read_f32 = |n: usize| {
            let v: Vec<f64> = (0..n)
                .map(|k| {
                    f32::from_le_bytes(bin[at + 4 * k..at + 4 * k + 4].try_into().expect("4"))
                        as f64
                })
                .collect();
            at += 4 * n;
            v
        };
        let nv = o["nv"].as_u64().expect("nv") as usize;
        let vertices = read_f32(nv);
        // Compared at the meshes' own precision (f32): the JSON form writes
        // each f32 in its shortest decimal, which reads back as a slightly
        // different f64.
        let want_v: Vec<f64> = w["mesh"]["vertices"]
            .as_array()
            .expect("v")
            .iter()
            .filter_map(Value::as_f64)
            .map(|x| x as f32 as f64)
            .collect();
        assert_eq!(vertices, want_v, "the same vertices");
        let ni = o["ni"].as_u64().expect("ni") as usize;
        let indices: Vec<u64> = (0..ni).map(|k| u32_at(at + 4 * k) as u64).collect();
        at += 4 * ni;
        let want_i: Vec<u64> = w["mesh"]["indices"]
            .as_array()
            .expect("i")
            .iter()
            .filter_map(Value::as_u64)
            .collect();
        assert_eq!(indices, want_i, "the same indices");
        let nn = o["nn"].as_u64().expect("nn") as usize;
        at += 4 * nn;
        let nf = o["nf"].as_u64().expect("nf") as usize;
        at += 4 * nf;
    }
    assert_eq!(at, bin.len(), "nothing left over");
}

/// Editing a feature (Varun 2026-11-13: "why am I not able to edit a feature
/// as I select it?") starts from knowing its sizes. The history lists, per
/// step, every recorded number an edit can change -- the same rule the
/// kernel's mould uses -- with its value NOW: after an edit, the edited
/// value, marked edited. Ids and directions are not sizes and are not listed.
#[tokio::test]
async fn the_history_lists_each_steps_editable_sizes_with_their_current_values() {
    let state = make_test_state().await;
    let _drill = seed_bored_box_live(&state).await;

    let (s, body) = dispatch(&state, json_get("/api/timeline/parameters/main")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let params = body["parameters"]
        .as_array()
        .expect("parameters array")
        .clone();
    let find = |list: &[serde_json::Value], cmd_part: &str, key: &str| {
        list.iter()
            .find(|p| {
                p["command"].as_str().is_some_and(|c| c.contains(cmd_part)) && p["key"] == key
            })
            .cloned()
    };
    let radius = find(&params, "cylinder", "radius").expect("the drill's radius is editable");
    assert_eq!(radius["value"], 3.0, "{radius}");
    assert_eq!(radius["edited"], false, "{radius}");
    assert!(
        radius["event_id"].is_string() && radius["sequence"].is_u64(),
        "{radius}"
    );
    let width = find(&params, "box", "width").expect("the box's width is editable");
    assert_eq!(width["value"], 20.0, "{width}");
    for p in &params {
        let k = p["key"].as_str().unwrap_or_default();
        assert!(
            !["solid_id", "solid_a", "solid_b", "timestamp"].contains(&k)
                && !k.starts_with("axis_")
                && !k.starts_with("direction_"),
            "not a size: {p}"
        );
    }

    let (ms, mbody) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/mould",
            json!({
                "target_event_id": radius["event_id"],
                "parameter": "radius",
                "value": 2.5,
            }),
        ),
    )
    .await;
    assert_eq!(ms, StatusCode::OK, "mould; body = {mbody}");

    let (_, body) = dispatch(&state, json_get("/api/timeline/parameters/main")).await;
    let params = body["parameters"]
        .as_array()
        .expect("parameters array")
        .clone();
    let radius = find(&params, "cylinder", "radius").expect("still listed after the edit");
    assert_eq!(
        radius["value"], 2.5,
        "the value now, not the recorded one: {radius}"
    );
    assert_eq!(radius["edited"], true, "{radius}");
}

/// The agent SHOWS the user something in the app (Varun 2026-11-14: "agents
/// should be able to control the view as well"): `POST /api/agent/show`
/// reaches every open app as one `AgentShow` frame on the live channel --
/// the action and the agent's caption, exactly as sent.
#[tokio::test]
async fn an_agent_show_reaches_the_open_apps_as_one_frame() {
    let state = make_test_state().await;
    let mut rx = crate::geometry_broadcaster().subscribe();
    let caption = format!("the bore -- {}", uuid::Uuid::new_v4());
    let (s, body) = dispatch(
        &state,
        json_post(
            "/api/agent/show",
            serde_json::json!({ "action": "feature", "name": "Bore", "caption": caption }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    // The channel is shared by every test: find OUR frame by its caption.
    let mut found = None;
    while let Ok(text) = rx.try_recv() {
        let frame: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if frame["type"] == "AgentShow" && frame["payload"]["caption"] == caption.as_str() {
            found = Some(frame);
        }
    }
    let frame = found.expect("an AgentShow frame with our caption");
    assert_eq!(frame["payload"]["action"], "feature", "{frame}");
    assert_eq!(frame["payload"]["name"], "Bore", "{frame}");
}

/// An action the app cannot carry out is refused before anything is sent.
#[tokio::test]
async fn an_agent_show_with_an_unknown_action_is_refused() {
    let state = make_test_state().await;
    let (s, _) = dispatch(
        &state,
        json_post(
            "/api/agent/show",
            serde_json::json!({ "action": "launch_rocket" }),
        ),
    )
    .await;
    // A REFUSAL by the route, not a route that does not exist.
    assert!(
        s == StatusCode::BAD_REQUEST || s == StatusCode::UNPROCESSABLE_ENTITY,
        "status {s}"
    );
}

/// The Agent Eye's picture follows the app's theme (Varun 2026-11-14: "the
/// agent eye colours and background have to sync with the theme"): asked
/// with `bg=transparent`, a part render's background is transparent, so the
/// panel's own (themed) background shows through; without it, the opaque
/// render agents and exports rely on is unchanged.
#[tokio::test]
async fn a_part_render_asked_for_a_transparent_background_has_one() {
    use base64::Engine as _;
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let (_, parts) = dispatch(&state, json_get("/api/agent/parts")).await;
    let list = parts["parts"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| parts.as_array().cloned().unwrap_or_default());
    let id = list.first().and_then(|p| p["id"].as_u64()).expect("a part");
    let corner_alpha = |body: &serde_json::Value| -> Option<u8> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body["png_base64"].as_str()?)
            .ok()?;
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).ok()?;
        match info.color_type {
            png::ColorType::Rgba => Some(buf[3]),
            _ => Some(255),
        }
    };
    let (s, clear) = dispatch(
        &state,
        json_get(&format!(
            "/api/agent/parts/{id}/render?size=64&bg=transparent"
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{clear}");
    assert_eq!(
        corner_alpha(&clear),
        Some(0),
        "the corner is background: transparent"
    );
    let (_, opaque) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{id}/render?size=64")),
    )
    .await;
    assert_eq!(corner_alpha(&opaque), Some(255), "the default stays opaque");
}

/// Deleting a feature (Varun 2026-11-14): `POST /api/timeline/suppress` with
/// a chapter's steps. The drilled hole goes -- the part is a plain sound box
/// again, nothing failing -- and the delete is a recorded step of its own.
#[tokio::test]
async fn deleting_the_hole_feature_leaves_a_sound_plain_box() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let hole = ch["chapters"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["kind"] == "hole"))
        .cloned()
        .expect("the drilled hole is a chapter");
    let (s, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/suppress",
            json!({ "target_sequences": hole["events"].clone() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    assert_eq!(body["status"], "FeatureDeleted", "{body}");
    assert_eq!(body["events_skipped"], 0, "{body}");
    assert_eq!(body["is_sound"], true, "{body}");
    let model = state.model.read().await;
    assert_eq!(model.solids.len(), 1, "one body: the box");
    let solid = model
        .solids
        .iter()
        .next()
        .map(|(_, s)| s.clone())
        .expect("a solid");
    let faces = model
        .shells
        .get(solid.outer_shell)
        .map(|sh| sh.faces.len())
        .unwrap_or(0)
        + solid.inner_shells.len();
    assert_eq!(faces, 6, "a plain box: the bore wall is gone");
    drop(model);
    // And the feature tree no longer lists it.
    let (_, after) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let kinds: Vec<String> = after["chapters"]
        .as_array()
        .map(|cs| {
            cs.iter()
                .filter_map(|c| c["kind"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !kinds.iter().any(|k| k == "hole"),
        "the deleted hole is gone from the tree: {kinds:?}"
    );
}

/// Deleting the base a later feature is built on is REFUSED, with the
/// kernel's reason, and nothing is appended.
#[tokio::test]
async fn deleting_the_base_under_a_hole_is_refused() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let chapters = ch["chapters"].as_array().cloned().unwrap_or_default();
    let base = chapters
        .iter()
        .find(|c| c["kind"] == "box")
        .cloned()
        .expect("the box chapter");
    let before = chapters.len();
    let (s, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/suppress",
            json!({ "target_sequences": base["events"].clone() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "body = {body}");
    assert_eq!(body["kind"], "BrokenDownstream", "{body}");
    assert!(
        body["reason"]
            .as_str()
            .is_some_and(|r| r.contains("breaks")),
        "{body}"
    );
    let (_, after) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    assert_eq!(
        after["chapters"].as_array().map(Vec::len),
        Some(before),
        "nothing appended"
    );
}

/// Record a `target.declare` on the live branch, as the part-graph declare
/// route records it, and return its sequence once it has landed.
async fn record_a_target_declare(state: &AppState) -> u64 {
    use geometry_engine::operations::recorder::{OperationRecorder as _, RecordedOperation};
    state
        .timeline_recorder
        .record(
            RecordedOperation::new(timeline_engine::TARGET_DECLARE).with_parameters(json!({
                "graph": {"kind": "part", "key": "doc:test/pid:000000000000000000000000000000aa"},
                "nodes": [],
                "datums": ["A"],
            })),
        )
        .expect("the declare must record");
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .expect("main has history")
        .iter()
        .find(|e| {
            matches!(&e.operation, timeline_engine::Operation::Generic { command_type, .. }
                if command_type == timeline_engine::TARGET_DECLARE)
        })
        .map(|e| e.sequence_number)
        .expect("the declare is on main")
}

/// A part-graph target event states a requirement; it is not a step that
/// models the part, so deleting it as a feature is refused: a requirement
/// changes only by an amendment, with its reason (spec anti-goal: never move
/// the goalposts).
#[tokio::test]
async fn deleting_a_target_event_is_refused_as_not_a_feature() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let declare = record_a_target_declare(&state).await;
    let (s, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/suppress",
            json!({ "target_sequences": [declare] }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    assert_eq!(body["kind"], "NotAFeature", "{body}");
}

/// A target's sizes are requirements, not modelling parameters. A mould (or
/// a name binding) aimed at a size inside a `target.declare` would be
/// recorded and answered "applied" while replay -- which applies target
/// events as no-ops -- and the target projection -- which reads the event as
/// declared -- both ignore it: a success with no effect. It is refused, as
/// any step without that dimension is.
#[tokio::test]
async fn a_mould_or_name_aimed_at_a_target_size_is_refused() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    use geometry_engine::operations::recorder::{OperationRecorder as _, RecordedOperation};
    state
        .timeline_recorder
        .record(
            RecordedOperation::new(timeline_engine::TARGET_DECLARE).with_parameters(json!({
                "graph": {"kind": "part", "key": "doc:test/pid:000000000000000000000000000000aa"},
                "nodes": [{
                    "id": "T1", "name": "Base plate",
                    "kind": {"kind": "body", "form": "prismatic"},
                    "parameters": {"length": {
                        "tol": {"nominal": 60.0, "bound": {"PlusMinus": {"plus": 0.1, "minus": 0.1}}},
                        "unit": "millimetre"
                    }},
                    "placement": [], "relations": [], "requirements": [],
                    "intent": {"text": "stock", "source": {"kind": "design_rationale"}}
                }],
                "datums": [],
            })),
        )
        .expect("the declare must record");
    let _ = state.timeline_recorder.settle().await;
    let declare_id = {
        let timeline = state.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("main has history")
            .iter()
            .find(|e| {
                matches!(&e.operation, timeline_engine::Operation::Generic { command_type, .. }
                    if command_type == timeline_engine::TARGET_DECLARE)
            })
            .map(|e| e.id.0.to_string())
            .expect("the declare is on main")
    };

    let (s, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/mould",
            json!({
                "branch_id": "main",
                "target_event_id": declare_id,
                "parameter": "nominal",
                "value": 80.0,
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    assert_eq!(body["kind"], "UnknownParameter", "{body}");

    let (s, body) = dispatch(
        &state,
        json_post(
            "/api/timeline/parameter-name",
            json!({
                "branch_id": "main",
                "target_event_id": declare_id,
                "parameter": "nominal",
                "name": "plate_length",
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    assert_eq!(body["kind"], "UnknownParameter", "{body}");
}

/// The Map's "rebuilds ✓ N/M steps": a target event is no modelling step,
/// so it is in neither count -- a part with a target still reads N/N.
#[tokio::test]
async fn the_map_counts_no_target_event_as_a_step() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let _ = record_a_target_declare(&state).await;
    let (s, body) = dispatch(&state, json_get("/api/timeline/feature-graph/main")).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let summary = &body["summary"];
    assert!(
        summary["steps_rebuildable"].as_u64().unwrap_or(0) >= 3,
        "{summary}"
    );
    assert_eq!(
        summary["steps_rebuildable"], summary["steps_total"],
        "every modelling step rebuilds: {summary}"
    );
}

/// The sketch workbench draws what the sketch HOLDS (Varun 2026-11-14:
/// "the sketching is severely underworked"). Every entity an add route
/// can create must come back in the sketch's snapshot -- an arc the app
/// cannot see is a tool that draws nothing.
#[tokio::test]
async fn every_entity_a_sketch_route_adds_is_in_the_sketch_snapshot() {
    let state = make_test_state().await;
    let (status, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    assert!(status.is_success(), "create sketch: {status} {body}");
    let sketch = body["id"].as_str().expect("sketch id").to_string();
    for (route, req) in [
        (
            "arc",
            json!({"cx": 0.0, "cy": 0.0, "radius": 5.0, "start_angle": 0.0, "end_angle": 1.5}),
        ),
        (
            "rectangle",
            json!({"x1": 10.0, "y1": 0.0, "x2": 20.0, "y2": 8.0}),
        ),
        (
            "ellipse",
            json!({"cx": 40.0, "cy": 0.0, "semi_major": 6.0, "semi_minor": 3.0, "rotation": 0.0}),
        ),
        (
            "polyline",
            json!({"points": [[0.0, 30.0], [10.0, 30.0], [10.0, 40.0]], "closed": false}),
        ),
    ] {
        let (s, b) = dispatch(
            &state,
            json_post(&format!("/api/csketch/{sketch}/{route}"), req),
        )
        .await;
        assert!(s.is_success(), "add {route}: {s} {b}");
    }
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{sketch}"))).await;
    for key in ["arcs", "rectangles", "ellipses", "polylines"] {
        assert_eq!(
            snap[key].as_array().map(Vec::len),
            Some(1),
            "the snapshot carries the {key}: {snap}"
        );
    }
    assert_eq!(snap["arcs"][0]["radius"], 5.0, "{snap}");
    assert_eq!(snap["rectangles"][0]["width"], 10.0, "{snap}");
    assert_eq!(
        snap["polylines"][0]["vertices"].as_array().map(Vec::len),
        Some(3),
        "{snap}"
    );
}

/// Find `key` anywhere inside a JSON value (depth-first).
fn find_key<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    match v {
        serde_json::Value::Object(m) => m
            .get(key)
            .or_else(|| m.values().find_map(|x| find_key(x, key))),
        serde_json::Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// A sketch is saved WITH its feature (Varun 2026-11-14: "no way to edit
/// the sketch"): the extrude's history step carries the sketch's source,
/// which reads back as the sketch that was drawn -- so it can be reopened,
/// and survives a restart.
#[tokio::test]
async fn a_sketch_extrude_step_carries_the_sketch_it_was_made_from() {
    use geometry_engine::sketch2d::sketch::{Sketch, SketchAnchor};
    use geometry_engine::sketch2d::sketch_source::SketchSource;
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sketch = body["id"].as_str().expect("sketch id").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/rectangle"),
            json!({"x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 6.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/circle"),
            json!({"cx": 5.0, "cy": 3.0, "radius": 1.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/extrude"),
            json!({"distance": 4.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "extrude: {b}");

    let _ = state.timeline_recorder.settle().await;
    let events = state
        .timeline
        .read()
        .await
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .expect("main events");
    let step = events
        .iter()
        .find(|e| matches!(&e.operation, timeline_engine::types::Operation::Generic { command_type, .. } if command_type == "sketch_extrude"))
        .expect("the extrude is recorded");
    let params = serde_json::to_value(&step.operation).expect("operation json");
    let source = find_key(&params, "source").expect("the step carries the sketch source");
    let source: SketchSource = serde_json::from_value(source.clone()).expect("a sketch source");
    let reopened = Sketch::from_source(&source, SketchAnchor::xy()).expect("it reads back");
    assert_eq!(reopened.rectangles().len(), 1);
    assert_eq!(reopened.circles().len(), 1);
}

/// Delete in the sketch workbench (Varun 2026-11-14): deleting a line takes
/// its end points with it unless another entity still uses them; deleting a
/// point takes the lines built on it (a line cannot outlive its ends).
#[tokio::test]
async fn deleting_sketch_geometry_takes_what_depends_on_it_and_nothing_else() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sketch = body["id"].as_str().expect("sketch id").to_string();
    let mut pts = Vec::new();
    for (x, y) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)] {
        let (_, b) = dispatch(
            &state,
            json_post(
                &format!("/api/csketch/{sketch}/point"),
                json!({"x": x, "y": y}),
            ),
        )
        .await;
        pts.push(b["id"].as_str().expect("point id").to_string());
    }
    let mut lines = Vec::new();
    for (a, b) in [(0, 1), (1, 2)] {
        let (s, body) = dispatch(
            &state,
            json_post(
                &format!("/api/csketch/{sketch}/line"),
                json!({"start": pts[a], "end": pts[b]}),
            ),
        )
        .await;
        assert!(s.is_success(), "{body}");
        lines.push(body["id"].as_str().expect("line id").to_string());
    }
    // Delete the first line: its free end (point 0) goes, the shared corner stays.
    // The snapshot says which points each line is built on (corners for
    // fillet / chamfer are found from it).
    let (_, snap0) = dispatch(&state, json_get(&format!("/api/csketch/{sketch}"))).await;
    let first = snap0["lines"]
        .as_array()
        .and_then(|ls| {
            ls.iter()
                .find(|l| l["id"].as_str() == Some(lines[0].as_str()))
        })
        .cloned()
        .expect("line 0 in the snapshot");
    assert_eq!(first["endpoints"], json!([pts[0], pts[1]]), "{first}");
    let (s, snap) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/delete"),
            json!({"entities": [{"Line": lines[0]}]}),
        ),
    )
    .await;
    assert!(s.is_success(), "{snap}");
    assert_eq!(snap["lines"].as_array().map(Vec::len), Some(1), "{snap}");
    assert_eq!(snap["points"].as_array().map(Vec::len), Some(2), "{snap}");
    // Delete the corner point: the line built on it goes too.
    let (s, snap) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/delete"),
            json!({"entities": [{"Point": pts[1]}]}),
        ),
    )
    .await;
    assert!(s.is_success(), "{snap}");
    assert_eq!(snap["lines"].as_array().map(Vec::len), Some(0), "{snap}");
    assert_eq!(snap["points"].as_array().map(Vec::len), Some(0), "{snap}");
}

/// The sketch Modify tools reach the kernel (Varun 2026-11-14: "no trim
/// tool ... no way to put in fillets / chamfers"): fillet rounds a corner
/// with an arc; chamfer cuts one; trim-at removes a clicked span; a round
/// that does not fit is refused.
#[tokio::test]
async fn sketch_fillet_chamfer_and_trim_at_reach_the_kernel() {
    let state = make_test_state().await;
    let post = |path: String, body: serde_json::Value| {
        let state = state.clone();
        async move { dispatch(&state, json_post(&path, body)).await }
    };
    let (_, body) = post("/api/csketch".into(), json!({})).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let mut p = Vec::new();
    for (x, y) in [
        (10.0, 0.0),
        (0.0, 0.0),
        (0.0, 10.0),
        (20.0, 0.0),
        (20.0, 10.0),
    ] {
        let (_, b) = post(format!("/api/csketch/{sk}/point"), json!({"x": x, "y": y})).await;
        p.push(b["id"].as_str().expect("point").to_string());
    }
    for (a, b) in [(0, 1), (1, 2), (3, 4)] {
        let (s, b) = post(
            format!("/api/csketch/{sk}/line"),
            json!({"start": p[a], "end": p[b]}),
        )
        .await;
        assert!(s.is_success(), "{b}");
    }
    let (s, b) = post(
        format!("/api/csketch/{sk}/fillet"),
        json!({"corner": p[1], "size": 50.0}),
    )
    .await;
    assert!(!s.is_success(), "a 50 round on 10 lines is refused: {b}");
    let (s, b) = post(
        format!("/api/csketch/{sk}/fillet"),
        json!({"corner": p[1], "size": 2.0}),
    )
    .await;
    assert!(s.is_success(), "fillet: {b}");
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{sk}"))).await;
    assert_eq!(snap["arcs"].as_array().map(Vec::len), Some(1), "{snap}");
    // The lone line at x = 20: nothing crosses it, trim-at removes it.
    let lone = snap["lines"]
        .as_array()
        .and_then(|ls| {
            ls.iter()
                .find(|l| l["geometry"]["Segment"]["start"]["x"].as_f64() == Some(20.0))
        })
        .and_then(|l| l["id"].as_str())
        .expect("the lone line")
        .to_string();
    let (s, b) = post(
        format!("/api/csketch/{sk}/trim-at"),
        json!({"entity": {"Line": lone}, "pick": [20.0, 5.0]}),
    )
    .await;
    assert!(s.is_success(), "trim-at: {b}");
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{sk}"))).await;
    assert_eq!(snap["lines"].as_array().map(Vec::len), Some(2), "{snap}");
    let (s, b) = post(
        format!("/api/csketch/{sk}/chamfer"),
        json!({"corner": p[1], "size": 1.0}),
    )
    .await;
    assert!(
        !s.is_success(),
        "the corner is already rounded -- no corner left to chamfer: {b}"
    );
}

/// An arc can be built ON existing points (Varun 2026-11-14: a slot's ends
/// must join its sides, and mirror / pattern only maintain shared-point
/// arcs): `{start, end, radius, ccw, large_arc}` makes an arc whose ends
/// ARE those points.
#[tokio::test]
async fn an_arc_can_be_built_on_existing_points() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let mut p = Vec::new();
    for (x, y) in [(5.0, 0.0), (0.0, 5.0)] {
        let (_, b) = dispatch(
            &state,
            json_post(&format!("/api/csketch/{sk}/point"), json!({"x": x, "y": y})),
        )
        .await;
        p.push(b["id"].as_str().expect("point").to_string());
    }
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/arc"),
            json!({"start": p[0], "end": p[1], "radius": 5.0, "ccw": true, "large_arc": false}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    // Deleting a shared end point takes the arc built on it.
    let (s, snap) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/delete"),
            json!({"entities": [{"Point": p[0]}]}),
        ),
    )
    .await;
    assert!(s.is_success(), "{snap}");
    assert_eq!(snap["arcs"].as_array().map(Vec::len), Some(0), "{snap}");
}

/// Editing a sketch after it became a feature (Varun 2026-11-14: "no way
/// to edit the sketch"): reopen the feature's sketch (rebuilt from the
/// history), change it, apply -- the feature is rebuilt from the new
/// outline as an appended step, and it is still one feature in the tree.
#[tokio::test]
async fn a_feature_s_sketch_reopens_and_its_edit_rebuilds_the_feature() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/rectangle"),
            json!({"x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 6.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/extrude"),
            json!({"distance": 4.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "extrude: {b}");
    let faces = |m: &geometry_engine::primitives::topology_builder::BRepModel| -> usize {
        m.solids
            .iter()
            .map(|(_, s)| {
                m.shells
                    .get(s.outer_shell)
                    .map(|sh| sh.faces.len())
                    .unwrap_or(0)
            })
            .sum()
    };
    assert_eq!(faces(&*state.model.read().await), 6, "a plain plate");

    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let feature = ch["chapters"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["kind"] == "extrude"))
        .cloned()
        .expect("the extrude feature");
    let (s, opened) = dispatch(
        &state,
        json_post(
            "/api/timeline/sketch/reopen",
            json!({ "sequences": feature["events"].clone() }),
        ),
    )
    .await;
    assert!(s.is_success(), "reopen: {opened}");
    assert_eq!(opened["plane"], json!("xy"), "{opened}");
    let reopened = opened["csketch_id"]
        .as_str()
        .expect("a sketch to edit")
        .to_string();
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{reopened}"))).await;
    assert_eq!(
        snap["rectangles"].as_array().map(Vec::len),
        Some(1),
        "the drawn rectangle: {snap}"
    );

    // Add a hole to the sketch, then apply.
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{reopened}/circle"),
            json!({"cx": 5.0, "cy": 3.0, "radius": 1.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (s, applied) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/resketch",
            json!({ "target_sequence": opened["target_sequence"].clone(), "csketch_id": reopened }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "resketch: {applied}");
    assert_eq!(applied["status"], "SketchApplied", "{applied}");
    assert_eq!(
        faces(&*state.model.read().await),
        7,
        "the plate now has its hole"
    );
    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let extrudes = ch["chapters"]
        .as_array()
        .map(|cs| cs.iter().filter(|c| c["kind"] == "extrude").count());
    assert_eq!(extrudes, Some(1), "still one feature: {ch}");
}

/// A feature made before sketches were saved with their feature cannot be
/// reopened -- refused, never an empty sketch passed off as the original.
#[tokio::test]
async fn a_sketch_that_was_never_saved_is_refused_not_faked() {
    let state = make_test_state().await;
    let (s, b) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({"width": 5.0, "depth": 5.0, "height": 5.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let ev = ch["chapters"][0]["events"].clone();
    let (s, b) = dispatch(
        &state,
        json_post("/api/timeline/sketch/reopen", json!({ "sequences": ev })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["kind"], "NoSketch", "{b}");
}

/// A drawn shape is built in ONE request (a rectangle was 13 -- with the
/// re-read, a few shapes spent the user's whole request budget): points,
/// lines, arcs and constraints in order, later steps naming earlier ones
/// by key. A plan that fails part way leaves the sketch as it was.
#[tokio::test]
async fn a_drawn_shape_is_built_in_one_request_or_not_at_all() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let corners = [[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]];
    let mut ops: Vec<serde_json::Value> = corners
        .iter()
        .enumerate()
        .map(|(i, at)| json!({"op": "point", "key": format!("p{i}"), "at": at}))
        .collect();
    for i in 0..4 {
        ops.push(json!({"op": "line", "key": format!("l{i}"), "a": format!("p{i}"), "b": format!("p{}", (i + 1) % 4)}));
    }
    for (i, kind) in ["Horizontal", "Vertical", "Horizontal", "Vertical"]
        .iter()
        .enumerate()
    {
        ops.push(json!({"op": "constrain", "kind": kind, "refs": [{"kind": "Line", "ref": format!("l{i}")}]}));
    }
    let (s, b) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/build"), json!({ "ops": ops })),
    )
    .await;
    assert!(s.is_success(), "{b}");
    assert_eq!(
        b["summary"]["lines"].as_array().map(Vec::len),
        Some(4),
        "{b}"
    );
    assert_eq!(b["summary"]["constraint_count"], 4, "{b}");
    assert!(b["ids"]["p0"].is_string(), "keys map to the new ids: {b}");

    // A plan naming a point that does not exist builds nothing.
    let bad = json!({ "ops": [
        {"op": "point", "key": "q", "at": [20.0, 0.0]},
        {"op": "line", "key": "m", "a": "q", "b": "missing"}
    ]});
    let (s, b) = dispatch(&state, json_post(&format!("/api/csketch/{sk}/build"), bad)).await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "refused like every sketch input error: {b}"
    );
    assert!(
        b["error"].as_str().is_some_and(|e| e.contains("step 1")),
        "names the step: {b}"
    );
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{sk}"))).await;
    assert_eq!(
        snap["points"].as_array().map(Vec::len),
        Some(4),
        "the failed plan left nothing: {snap}"
    );
}

/// A build plan's constraints pass the same shape check as every other way
/// in: `Parallel` on two circles means nothing, so the plan is refused at
/// that step and builds nothing -- it is never stored for the solver to
/// trip over later.
#[tokio::test]
async fn a_build_plan_with_a_constraint_of_no_defined_shape_builds_nothing() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let plan = json!({ "ops": [
        {"op": "circle", "key": "a", "c": [0.0, 0.0], "r": 5.0},
        {"op": "circle", "key": "b", "c": [20.0, 0.0], "r": 5.0},
        {"op": "constrain", "kind": "Parallel", "refs": [
            {"kind": "Circle", "ref": "a"}, {"kind": "Circle", "ref": "b"}
        ]}
    ]});
    let (s, b) = dispatch(&state, json_post(&format!("/api/csketch/{sk}/build"), plan)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(
        b["error"].as_str().is_some_and(|e| e.contains("step 2")),
        "names the step: {b}"
    );
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{sk}"))).await;
    assert_eq!(
        snap["circles"].as_array().map(Vec::len),
        Some(0),
        "the refused plan left nothing: {snap}"
    );
    assert_eq!(snap["constraint_count"], 0, "{snap}");
}

/// One tree for parts and features (Varun 2026-11-14): each feature in the
/// chapters names the LIVE part it ended up in, so the tree nests it there.
#[tokio::test]
async fn each_feature_names_the_live_part_it_belongs_to() {
    let state = make_test_state().await;
    seed_bored_box_live(&state).await;
    let live: Vec<u64> = state
        .model
        .read()
        .await
        .solids
        .iter()
        .map(|(id, _)| u64::from(id))
        .collect();
    assert_eq!(live.len(), 1, "one drilled box");
    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let parts: Vec<serde_json::Value> = ch["chapters"]
        .as_array()
        .expect("chapters")
        .iter()
        .map(|c| c["part"].clone())
        .collect();
    assert_eq!(
        parts,
        vec![json!(live[0]), json!(live[0])],
        "box and hole both in the one part: {ch}"
    );
}

// =====================================================================
// Tests — Kernel Lens routes (`/api/lens/{part}`, `/api/lens/{part}/face/{face_id}`)
// =====================================================================

/// A 10 mm box written by the export route's own STEP writer; with
/// `flip_first_bound`, its first `FACE_OUTER_BOUND` is marked `.F.` so the
/// importer has a decision to record.
async fn box_step_text(flip_first_bound: bool) -> String {
    let mut model = BRepModel::new();
    TopologyBuilder::new(&mut model)
        .create_box_3d(10.0, 10.0, 10.0)
        .expect("box primitive must build for positive size");
    let mut path = std::env::temp_dir();
    path.push(format!("roshera_lens_route_{}.step", Uuid::new_v4()));
    export_engine::formats::step::export_brep_to_step(&model, &path)
        .await
        .expect("STEP export of a single box must succeed");
    let text = std::fs::read_to_string(&path).expect("exported STEP reads back");
    let _ = std::fs::remove_file(&path);
    if !flip_first_bound {
        return text;
    }
    let at = text
        .find("FACE_OUTER_BOUND(")
        .expect("the writer emits outer bounds");
    let rel = text[at..]
        .find(".T.)")
        .expect("an outer bound carries its flag");
    let mut out = text.clone();
    out.replace_range(at + rel..at + rel + 3, ".F.");
    out
}

/// Import STEP text through the route; the imported object's UUID.
async fn import_for_lens(state: &AppState, text: String) -> String {
    let (status, body) = dispatch(state, import_step_post(json!({ "content": text }))).await;
    assert_eq!(status, StatusCode::OK, "import: {body}");
    body["objects"][0]["id"]
        .as_str()
        .expect("the imported object has an id")
        .to_string()
}

fn lens_get(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("static request must build")
}

#[tokio::test]
async fn importing_a_step_part_then_reading_its_lens() {
    let state = make_test_state().await;
    let part = import_for_lens(&state, box_step_text(true).await).await;
    let (status, body) = dispatch(&state, lens_get(&format!("/api/lens/{part}"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let overview = body["overview"].as_array().expect("overview");
    assert!(
        overview.iter().any(|o| o["kind"] == "loop_reversed"),
        "the reversed bound is in the overview: {body}"
    );
    let faces = body["faces"].as_array().expect("faces");
    assert_eq!(faces.len(), 6, "{body}");
    let touched: Vec<&Value> = faces
        .iter()
        .filter(|f| f["status"] != "as_written")
        .collect();
    assert_eq!(touched.len(), 1, "exactly the flipped face: {body}");
    assert!(
        touched[0]["pid"]
            .as_str()
            .map(|p| p.len() == 32)
            .unwrap_or(false),
        "faces are named by persistent id: {body}"
    );
    let face_id = touched[0]["face_id"].as_u64().expect("face id");
    let (status, face) = dispatch(
        &state,
        lens_get(&format!("/api/lens/{part}/face/{face_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{face}");
    let events = face["events"].as_array().expect("events");
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "loop_reversed" && e["stage"] == "import"),
        "the face's story names the decision: {face}"
    );
    assert!(
        events
            .iter()
            .all(|e| e["why"].as_str().map(|w| !w.is_empty()).unwrap_or(false)),
        "every event says why: {face}"
    );
}

#[tokio::test]
async fn a_second_import_has_its_own_journal() {
    let state = make_test_state().await;
    let _flipped = import_for_lens(&state, box_step_text(true).await).await;
    let clean = import_for_lens(&state, box_step_text(false).await).await;
    let (status, body) = dispatch(&state, lens_get(&format!("/api/lens/{clean}"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sound"], true, "{body}");
    assert!(
        body["overview"]
            .as_array()
            .map(|o| o.is_empty())
            .unwrap_or(false),
        "the clean box carries none of the other part's events: {body}"
    );
    assert!(
        body["faces"]
            .as_array()
            .expect("faces")
            .iter()
            .all(|f| f["status"] == "as_written"),
        "{body}"
    );
}

#[tokio::test]
async fn per_face_events_are_only_on_the_face_route() {
    let state = make_test_state().await;
    let part = import_for_lens(&state, box_step_text(true).await).await;
    let (_, body) = dispatch(&state, lens_get(&format!("/api/lens/{part}"))).await;
    for f in body["faces"].as_array().expect("faces") {
        assert!(f.get("events").is_none(), "the overview stays small: {f}");
    }
}

#[tokio::test]
async fn unknown_solid_is_a_404_not_an_empty_lens() {
    let state = make_test_state().await;
    let (status, _) = dispatch(&state, lens_get("/api/lens/987654")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = dispatch(&state, lens_get(&format!("/api/lens/{}", Uuid::new_v4()))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let part = import_for_lens(&state, box_step_text(false).await).await;
    let (status, _) = dispatch(&state, lens_get(&format!("/api/lens/{part}/face/987654"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a face not on the part");
}

// =====================================================================
// Tests — what changed, by persistent id, on a mutating response
// =====================================================================

/// A mutating response tells the agent what the operation changed, by
/// persistent id. The model's first report has nothing to compare with and
/// says so; the next fillet reports its roll face as created and the part as
/// modified -- through the live router, as an agent receives it.
#[tokio::test]
async fn a_fillet_response_names_the_faces_it_created() {
    let state = make_test_state().await;
    let (uuid, _solid_id, top) = seed_cylinder(&state, 5.0, 10.0).await;
    let bottom = {
        let model = state.model.read().await;
        find_top_rim_edge(&model, 0.0).expect("bottom rim")
    };

    let (status, first) = dispatch(
        &state,
        fillet_post(json!({ "object": uuid.to_string(), "edges": [top], "radius": 0.5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first fillet; body = {first}");
    let changes = &first["perception"]["changes"];
    assert_eq!(
        changes["baseline"], false,
        "the first report has no baseline; changes = {changes}"
    );

    let object = first["object"]["id"]
        .as_str()
        .unwrap_or(&uuid.to_string())
        .to_string();
    let (status, second) = dispatch(
        &state,
        fillet_post(json!({ "object": object, "edges": [bottom], "radius": 0.5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second fillet; body = {second}");
    let changes = &second["perception"]["changes"];
    assert_eq!(changes["baseline"], true, "changes = {changes}");
    let created = changes["faces_created"].as_array().expect("faces_created");
    assert_eq!(created.len(), 1, "one roll face; changes = {changes}");
    assert_eq!(
        created[0]["pid"].as_str().map(str::len),
        Some(32),
        "a persistent id as 32 hex digits; changes = {changes}"
    );
    assert_eq!(
        changes["solids_modified"].as_array().map(Vec::len),
        Some(1),
        "the part was modified, not replaced; changes = {changes}"
    );
}

/// After a document is opened (replayed), its first operation is compared
/// with what was opened: the change set has a baseline and names the faces
/// the operation made, instead of reporting that there was nothing to
/// compare with.
#[tokio::test]
async fn the_first_operation_after_opening_a_document_has_a_baseline() {
    let state = make_test_state().await;
    let (uuid, _solid_id, top) = seed_cylinder(&state, 5.0, 10.0).await;
    // Opening a document ends in this replay (`documents::open_document`).
    crate::durability::boot_replay(&state).await;
    let (status, body) = dispatch(
        &state,
        fillet_post(json!({ "object": uuid.to_string(), "edges": [top], "radius": 0.5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "fillet; body = {body}");
    let changes = &body["perception"]["changes"];
    assert_eq!(changes["baseline"], true, "changes = {changes}");
    assert_eq!(
        changes["faces_created"].as_array().map(Vec::len),
        Some(1),
        "the roll face; changes = {changes}"
    );
}

/// The drawing tab's property panel and an agent's `drawing_dimension_properties`
/// reach the same route. Through the REAL router: a tolerance set on a sheet
/// dimension is inked on the exported SVG and stated by the certificate; text
/// before / after the value is inked; a typed value, a class outside the ISO
/// 286 tables and an unsigned suppression are refused and change nothing; a
/// signed suppression takes the dimension off the sheet and the certificate
/// lists it as waived by that person; and every one of those is history --
/// undo takes the last one back and the earlier ones replay onto the rebuilt
/// sheet.
///
/// Wiring (disconnection gate): `GET /api/drawings/{id}/dimensions`,
/// `PATCH /api/drawings/{id}/dimensions/{dim}`, the `drawing.dimension.update`
/// event and its replay arm in `timeline_engine::drawing_history`.
#[tokio::test]
async fn a_dimension_is_toleranced_annotated_suppressed_and_undone_through_the_router() {
    let state = make_test_state().await;
    let _ = seed_bored_box_live(&state).await;
    let part_uuid = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (cs, created) = dispatch(
        &state,
        json_post(&format!("/api/parts/uuid/{part_uuid}/drawing"), json!({})),
    )
    .await;
    assert_eq!(cs, StatusCode::OK, "{created}");
    let drawing_id = created["id"].as_str().expect("drawing id").to_string();
    let dims_route = format!("/api/drawings/{drawing_id}/dimensions");
    let svg_of = |state: &AppState| {
        let state = state.clone();
        let route = format!("/api/drawings/{drawing_id}/svg");
        async move {
            let (s, bytes) = dispatch_raw(&state, json_get(&route)).await;
            assert_eq!(s, StatusCode::OK, "svg export");
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };

    // The listing: every dimension as inked, addressable, and the sheet's
    // completeness.
    let (ls, listing) = dispatch(&state, json_get(&dims_route)).await;
    assert_eq!(ls, StatusCode::OK, "{listing}");
    let dims = listing["dimensions"].as_array().expect("dimensions");
    let placed_linear = |d: &&Value| {
        d["placed"] == true
            && d["editable"] == true
            && matches!(d["kind"].as_str(), Some("extent") | Some("length"))
    };
    let mut linear = dims.iter().filter(placed_linear);
    let first = linear.next().expect("a placed, editable linear dimension");
    let second = linear.next().expect("a second one");
    let (dim_id, label) = (
        first["id"].as_str().expect("id").to_string(),
        first["label"].as_str().expect("label").to_string(),
    );
    let (other_id, other_label) = (
        second["id"].as_str().expect("id").to_string(),
        second["label"].as_str().expect("label").to_string(),
    );
    assert!(
        listing["certificate"]["complete"].is_boolean(),
        "the listing carries the sheet's completeness: {listing}"
    );
    let patch = |dim: &str, body: Value| {
        json_patch(
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            body,
        )
    };

    // A LINEAR dimension takes a tolerance and text.
    let (ts, toleranced) = dispatch(
        &state,
        patch(
            &dim_id,
            json!({ "tolerance": { "type": "bilateral", "upper": 0.1, "lower": -0.05 }, "suffix": "TYP" }),
        ),
    )
    .await;
    assert_eq!(ts, StatusCode::OK, "{toleranced}");
    let inked = format!("{label} +0.10/-0.05 TYP");
    assert_eq!(
        toleranced["dimension"]["ink"],
        inked.as_str(),
        "{toleranced}"
    );
    assert_eq!(toleranced["certificate"]["sound"], true, "{toleranced}");
    let svg = svg_of(&state).await;
    assert!(
        svg.contains(">+0.10<") && svg.contains(">-0.05<") && svg.contains("TYP"),
        "the exported sheet inks the tolerance"
    );
    let (_, cert) = dispatch(
        &state,
        json_get(&format!("/api/drawings/{drawing_id}/certificate")),
    )
    .await;
    // `/certificate` flattens the certificate beside its owner.
    let stated = cert["facts"]
        .as_array()
        .expect("facts")
        .iter()
        .find(|f| f["label"] == inked.as_str())
        .unwrap_or_else(|| panic!("the certificate states the dimension as inked: {cert}"));
    assert_eq!(stated["tolerance"]["kind"], "bilateral", "{stated}");
    assert!(
        stated["live"]["detail"]
            .as_str()
            .is_some_and(|d| d.contains("authored text, not verified")),
        "{stated}"
    );

    // Refused, and nothing changes: a typed value, a class outside the ISO
    // 286 tables, an unsigned suppression, an unknown dimension.
    for (body, why) in [
        (json!({ "value": 12.0 }), "the value is measured"),
        (
            json!({ "tolerance": { "type": "fit", "designation": "za6" } }),
            "za6 is not tabulated",
        ),
        (
            json!({ "suppressed": { "signer": "varun", "reason": "" } }),
            "a suppression names no signer: the server signs it from the login",
        ),
        (json!({}), "nothing to change"),
    ] {
        // Raw: a body the route cannot even read (an unknown field) is
        // refused by the extractor, in plain text.
        let (s, refused) = dispatch_raw(&state, patch(&dim_id, body)).await;
        assert!(
            s.is_client_error(),
            "{why}: {s} {}",
            String::from_utf8_lossy(&refused)
        );
    }
    let (ns, _) = dispatch(
        &state,
        patch("no-such-dimension", json!({ "prefix": "4X" })),
    )
    .await;
    assert_eq!(ns, StatusCode::NOT_FOUND);
    let (_, after_refusals) = dispatch(&state, json_get(&dims_route)).await;
    let same = after_refusals["dimensions"]
        .as_array()
        .and_then(|a| a.iter().find(|d| d["id"] == dim_id.as_str()))
        .expect("still listed");
    assert_eq!(
        same["ink"],
        inked.as_str(),
        "a refused edit changes nothing"
    );

    // A suppression signed by a person at a login: off the sheet, waived on
    // their login's name -- never the name the body sends (rules audit B5).
    let (ss, suppressed) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        patch(
            &other_id,
            json!({ "suppressed": { "by": "varun", "reason": "see note 2" } }),
        ),
    )
    .await;
    assert_eq!(ss, StatusCode::OK, "{suppressed}");
    assert_eq!(
        suppressed["certificate"]["counts"]["waived"], 1,
        "{suppressed}"
    );
    let waived = suppressed["certificate"]["omissions"]
        .as_array()
        .expect("omissions")
        .iter()
        .find(|o| o["waiver"]["by"] == "test-person")
        .unwrap_or_else(|| panic!("the omission names who suppressed it: {suppressed}"));
    assert_eq!(waived["label"], other_label.as_str());
    assert_eq!(waived["reason"], "suppressed");

    // History: both annotations were recorded as `drawing.dimension.update`.
    let _ = state.timeline_recorder.settle().await;
    let recorded = {
        let timeline = state.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("events")
            .iter()
            .filter(|e| {
                matches!(
                    &e.operation,
                    timeline_engine::types::Operation::Generic { command_type, .. }
                        if command_type == crate::drawing_annotate::DIMENSION_UPDATE_EVENT
                )
            })
            .count()
    };
    assert_eq!(
        recorded, 2,
        "one event per applied annotation, none per refusal"
    );

    // Undo takes back the suppression; the sheet is rebuilt from history, so
    // the tolerance survives only because it replays.
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    assert_ne!(undone["success"], false, "{undone}");
    let (_, after) = dispatch(&state, json_get(&dims_route)).await;
    assert_eq!(
        after["certificate"]["counts"]["waived"], 0,
        "undo brings the suppressed dimension back: {after}"
    );
    let replayed = after["dimensions"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|d| d["label"] == label.as_str() && d["placed"] == true)
        })
        .expect("the toleranced dimension, on the rebuilt sheet");
    assert_eq!(
        replayed["ink"],
        inked.as_str(),
        "the earlier annotation is replayed onto the rebuilt sheet"
    );
}

/// `GET /api/iso286`: the kernel's ISO 286 tables behind a route (the fit
/// picker's preview and the `iso286_limits` MCP tool). Known vectors, a pair,
/// and a typed refusal outside the tables.
#[tokio::test]
async fn iso_286_limits_are_served_from_the_kernel_tables() {
    let state = make_test_state().await;
    let (s, h7) = dispatch(&state, json_get("/api/iso286?nominal=25&class=H7")).await;
    assert_eq!(s, StatusCode::OK, "{h7}");
    assert_eq!(h7["kind"], "hole");
    assert!((h7["upper_deviation_mm"].as_f64().unwrap_or(f64::NAN) - 0.021).abs() < 1e-9);
    assert!(h7["lower_deviation_mm"].as_f64().unwrap_or(f64::NAN).abs() < 1e-9);
    assert!((h7["upper_limit_mm"].as_f64().unwrap_or(f64::NAN) - 25.021).abs() < 1e-9);

    let (s, pair) = dispatch(&state, json_get("/api/iso286?nominal=25&class=H7/g6")).await;
    assert_eq!(s, StatusCode::OK, "{pair}");
    assert_eq!(pair["fit"]["kind"], "clearance");
    assert!((pair["fit"]["min_clearance_mm"].as_f64().unwrap_or(f64::NAN) - 0.007).abs() < 1e-9);
    assert!((pair["fit"]["max_clearance_mm"].as_f64().unwrap_or(f64::NAN) - 0.041).abs() < 1e-9);

    for (query, reason) in [
        ("nominal=600&class=H7", "nominal_out_of_range"),
        ("nominal=25&class=za6", "class_not_tabulated"),
        ("nominal=25&class=M12x1.75", "bad_designation"),
    ] {
        let (s, refused) = dispatch(&state, json_get(&format!("/api/iso286?{query}"))).await;
        assert!(s.is_client_error(), "{query}: {s} {refused}");
        assert_eq!(refused["details"]["reason"], reason, "{refused}");
    }
}

/// `GET /api/drawings/{id}/spaces` serves the stored sheet's space map: the
/// frame, the view cells and their bands, every space scored, the grade the
/// WORST space's score, below_bar the count under the bar, the ten rules;
/// `?space=` narrows to one space and its descendants with the sheet's grade
/// kept; an unknown space is refused typed, an unknown drawing is a 404.
#[tokio::test]
async fn the_spaces_route_serves_the_sheet_space_map() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "").await;

    let (s, map) = dispatch(
        &state,
        json_get(&format!("/api/drawings/{drawing_id}/spaces")),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{map}");
    let spaces = map["spaces"].as_array().expect("spaces");
    let ids: Vec<&str> = spaces.iter().filter_map(|s| s["id"].as_str()).collect();
    for want in [
        "frame",
        "title-block",
        "notes",
        "view:FRONT",
        "view:FRONT/geometry",
        "view:FRONT/band:top",
    ] {
        assert!(ids.contains(&want), "{want} missing from {ids:?}");
    }
    let scores: Vec<f64> = spaces.iter().filter_map(|s| s["score"].as_f64()).collect();
    assert_eq!(scores.len(), spaces.len(), "every space is scored");
    let worst = scores.iter().copied().fold(f64::INFINITY, f64::min);
    assert_eq!(
        map["grade"].as_f64(),
        Some(worst),
        "the grade is the worst space"
    );
    let bar = map["bar"].as_f64().expect("bar");
    assert_eq!(
        map["below_bar"].as_u64(),
        Some(scores.iter().filter(|s| **s < bar).count() as u64)
    );
    assert_eq!(
        map["rules"].as_array().map(Vec::len),
        // 10 -> 11 (2026-11-20, slice 3 follow-up): DATUM-ATTACH.
        Some(11),
        "{}",
        map["rules"]
    );
    assert!(map["findings"].is_array());

    let (s, front) = dispatch(
        &state,
        json_get(&format!(
            "/api/drawings/{drawing_id}/spaces?space=view:FRONT"
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{front}");
    assert_eq!(front["focus"], "view:FRONT");
    assert_eq!(front["grade"], map["grade"], "the sheet's grade is kept");
    let narrowed: Vec<&str> = front["spaces"]
        .as_array()
        .expect("spaces")
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(narrowed.contains(&"view:FRONT/band:top"), "{narrowed:?}");
    assert!(
        narrowed.iter().all(|id| id.starts_with("view:FRONT")),
        "{narrowed:?}"
    );

    let (s, refused) = dispatch(
        &state,
        json_get(&format!(
            "/api/drawings/{drawing_id}/spaces?space=view:NOPE"
        )),
    )
    .await;
    assert!(s.is_client_error(), "{s} {refused}");
    assert_eq!(refused["error_code"], "invalid_parameter", "{refused}");

    let (s, _) = dispatch(
        &state,
        json_get(&format!("/api/drawings/{}/spaces", Uuid::new_v4())),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// One GET of the sheet picture, with or without the agent's header: status,
/// the `x-roshera-crop` / `x-roshera-shown-to` headers, and the body.
async fn get_render_png(
    state: &AppState,
    uri: &str,
    agent: bool,
) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
    let mut req = Request::builder().method(Method::GET).uri(uri.to_string());
    if agent {
        req = req.header("X-Roshera-Agent", "Claude");
    }
    let response = build_router(state.clone())
        .oneshot(req.body(Body::empty()).expect("request builds"))
        .await
        .expect("router must produce a response (oneshot infallibility)");
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (crop, shown) = (header("x-roshera-crop"), header("x-roshera-shown-to"));
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("finite body");
    (status, crop, shown, bytes.to_vec())
}

/// (width, height) of a PNG body.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(
        bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "PNG magic bytes"
    );
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().expect("a decodable PNG");
    let info = reader.info();
    (info.width, info.height)
}

/// `GET /api/drawings/{id}/render.png` (agent eyes, slice 2) serves the
/// stored sheet as a PNG: the whole sheet at the sheet's aspect with the long
/// edge `px` (default 1600), one space cropped to its box plus margin (the
/// crop header names the paper shown, which contains the space's box from
/// `/spaces`); `px` outside 64..=4096 and an unknown space are refused typed,
/// an unknown drawing is a 404.
#[tokio::test]
async fn the_render_png_route_serves_the_sheet_and_one_space() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "").await;
    let (_, sheet) = dispatch(&state, json_get(&format!("/api/drawings/{drawing_id}"))).await;
    let (_, map) = dispatch(
        &state,
        json_get(&format!("/api/drawings/{drawing_id}/spaces")),
    )
    .await;
    let frame = map["spaces"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["id"] == "frame"))
        .expect("the frame space");
    let paper_w = frame["rect"]["x1"].as_f64().expect("x1") + 1.0;
    assert!(paper_w > 200.0, "{sheet}");

    let (s, crop, shown, body) = get_render_png(
        &state,
        &format!("/api/drawings/{drawing_id}/render.png"),
        false,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(shown, None, "a non-agent fetch is not shown");
    let (w, h) = png_size(&body);
    assert_eq!(w.max(h), 1600, "the default long edge");
    let c: Vec<f64> = crop
        .expect("crop header")
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    assert_eq!(c.len(), 4);
    let aspect = (c[2] - c[0]) / (c[3] - c[1]);
    assert!(
        (f64::from(w) / f64::from(h) / aspect - 1.0).abs() < 0.01,
        "{w}x{h} vs crop {c:?}"
    );

    let (s, crop, _, body) = get_render_png(
        &state,
        &format!("/api/drawings/{drawing_id}/render.png?space=view:FRONT&px=900"),
        false,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let (w, h) = png_size(&body);
    assert_eq!(w.max(h), 900);
    let c: Vec<f64> = crop
        .expect("crop header")
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let front = map["spaces"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["id"] == "view:FRONT"))
        .expect("view:FRONT");
    let r = &front["rect"];
    let (x0, y0, x1, y1) = (
        r["x0"].as_f64().expect("x0"),
        r["y0"].as_f64().expect("y0"),
        r["x1"].as_f64().expect("x1"),
        r["y1"].as_f64().expect("y1"),
    );
    assert!(
        c[0] < x0 && c[1] < y0 && c[2] > x1 && c[3] > y1,
        "the crop {c:?} holds the space {r} with a margin"
    );
    assert!((c[2] - c[0]) < paper_w - 1.0, "a crop, not the sheet");

    for (q, why) in [
        ("?px=5000", "over the cap"),
        ("?px=10", "under the floor"),
        ("?space=view:NOPE", "unknown space"),
    ] {
        let (s, _, _, body) = get_render_png(
            &state,
            &format!("/api/drawings/{drawing_id}/render.png{q}"),
            false,
        )
        .await;
        assert!(s.is_client_error(), "{why}: {s}");
        let refused: Value = serde_json::from_slice(&body).unwrap_or_default();
        assert_eq!(
            refused["error_code"], "invalid_parameter",
            "{why}: {refused}"
        );
    }
    let (s, _, _, _) = get_render_png(
        &state,
        &format!("/api/drawings/{}/render.png", Uuid::new_v4()),
        false,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// An AGENT's look is shown (design 4b, LOOK): the same GET carrying
/// `X-Roshera-Agent` publishes one `AgentShow` `sheet_space` frame through the
/// show seam -- the drawing, the space, the space's box exactly as `/spaces`
/// reports it, and a caption naming the space and its worst finding by rule
/// id -- and says how many apps it reached. The same GET without the header
/// publishes nothing for this drawing.
#[tokio::test]
async fn an_agent_look_at_a_sheet_space_is_shown_in_the_open_apps() {
    let state = make_test_state().await;
    let drawing_id = bored_part_with_drawing(&state, "").await;
    let (_, map) = dispatch(
        &state,
        json_get(&format!("/api/drawings/{drawing_id}/spaces")),
    )
    .await;
    // The worst space: the one an agent looks at first.
    let worst = map["worst"].as_str().expect("a worst space").to_string();
    let space = map["spaces"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["id"] == worst.as_str()))
        .cloned()
        .expect("the worst space");
    let uri = format!(
        "/api/drawings/{drawing_id}/render.png?space={}&px=400",
        worst.replace('/', "%2F").replace(':', "%3A")
    );
    let mut rx = crate::geometry_broadcaster().subscribe();
    let ours = |rx: &mut tokio::sync::broadcast::Receiver<String>| -> Vec<Value> {
        let mut found = Vec::new();
        while let Ok(text) = rx.try_recv() {
            let frame: Value = serde_json::from_str(&text).unwrap_or_default();
            if frame["type"] == "AgentShow" && frame["payload"]["drawing_id"] == drawing_id.as_str()
            {
                found.push(frame);
            }
        }
        found
    };

    let (s, _, shown, _) = get_render_png(&state, &uri, false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(shown, None);
    assert!(ours(&mut rx).is_empty(), "a non-agent fetch moves no app");

    let (s, _, shown, body) = get_render_png(&state, &uri, true).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let shown: usize = shown.and_then(|n| n.parse().ok()).expect("shown-to header");
    assert!(shown >= 1, "the subscribed receiver counts: {shown}");
    let frames = ours(&mut rx);
    assert_eq!(frames.len(), 1, "one frame per look: {frames:?}");
    let p = &frames[0]["payload"];
    assert_eq!(p["action"], "sheet_space", "{p}");
    assert_eq!(p["space"], worst.as_str(), "{p}");
    assert_eq!(p["rect"], space["rect"], "the box /spaces reports: {p}");
    let caption = p["caption"].as_str().expect("caption");
    // Errors before warnings, as the caption picks.
    let findings = space["findings"].as_array().cloned().unwrap_or_default();
    let rule = findings
        .iter()
        .find(|f| f["severity"] == "error")
        .or_else(|| findings.first())
        .and_then(|f| f["rule"].as_str());
    if let Some(rule) = rule {
        assert!(
            caption.contains(rule),
            "the caption names the worst finding's rule {rule}: {caption}"
        );
        assert!(caption.contains(" vs "), "measured vs tolerance: {caption}");
    }
    assert!(caption.contains("score"), "{caption}");

    // The whole sheet, looked at by an agent, is shown too (no space).
    let (s, _, _, _) = get_render_png(
        &state,
        &format!("/api/drawings/{drawing_id}/render.png?px=300"),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let frames = ours(&mut rx);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert!(frames[0]["payload"]["space"].is_null(), "{}", frames[0]);
    assert!(
        frames[0]["payload"]["caption"]
            .as_str()
            .is_some_and(|c| c.starts_with("the whole sheet")),
        "{}",
        frames[0]
    );
}

/// The agent's own `POST /api/agent/show` accepts a sheet space too (one
/// seam, one schema), and refuses an inverted box before anything is sent.
#[tokio::test]
async fn an_agent_show_of_a_sheet_space_is_checked() {
    let state = make_test_state().await;
    let id = Uuid::new_v4();
    let (s, body) = dispatch(
        &state,
        json_post(
            "/api/agent/show",
            json!({ "action": "sheet_space", "drawing_id": id, "space": "title-block",
                    "rect": {"x0": 10.0, "y0": 20.0, "x1": 50.0, "y1": 40.0} }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (s, body) = dispatch(
        &state,
        json_post(
            "/api/agent/show",
            json!({ "action": "sheet_space", "drawing_id": id, "space": "title-block",
                    "rect": {"x0": 50.0, "y0": 20.0, "x1": 10.0, "y1": 40.0} }),
        ),
    )
    .await;
    assert!(s.is_client_error(), "{s} {body}");
}

// -- Agent hands (slice 3): POST /api/drawings/{id}/layout ------------------

/// Everything a registered sheet inks, as numbers: each placed dimension's
/// line, extension lines and text anchor, each layout item's box.
async fn sheet_print(state: &AppState, id: Uuid) -> Vec<String> {
    let handle = state.drawings.get(&id).expect("drawing registered");
    let d = handle.read().await.clone();
    let l = geometry_engine::drawing::layout::compute_layout(&d);
    l.dimensions
        .iter()
        .map(|p| format!("{} {:?} {:?} {:?}", p.dim_id, p.line, p.ext, p.text_anchor))
        .chain(
            l.items
                .iter()
                .map(|i| format!("{:?} {:?} {:?}", i.kind, i.text, i.bbox)),
        )
        .collect()
}

/// A straight dimension on the sheet with a durable key: its id, and how far
/// its line sits from its view's geometry.
async fn a_straight_dimension(state: &AppState, id: Uuid) -> (String, f64) {
    let handle = state.drawings.get(&id).expect("drawing registered");
    let d = handle.read().await.clone();
    let l = geometry_engine::drawing::layout::compute_layout(&d);
    let len = |s: &[[f64; 2]; 2]| (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]);
    l.dimensions
        .iter()
        .filter(|p| {
            p.arc.is_none() && len(&p.line) > 1e-6 && len(&p.ext[0]) > 1e-6 && len(&p.ext[1]) > 1e-6
        })
        .filter(|p| d.find_dimension(&p.dim_id).is_some_and(|x| x.key.is_some()))
        .find_map(|p| {
            let geo = l.items.iter().find(|i| {
                i.kind == geometry_engine::drawing::layout::SheetItemKind::ViewGeometry
                    && i.owner_view == Some(p.owner_view)
            })?;
            let g = geo.bbox;
            let horizontal = (p.line[0][1] - p.line[1][1]).abs() < 1e-6;
            let dist = if horizontal {
                (p.line[0][1] - g.y1).max(g.y0 - p.line[0][1])
            } else {
                (g.x0 - p.line[0][0]).max(p.line[0][0] - g.x1)
            };
            Some((p.dim_id.clone(), dist))
        })
        .expect("a straight, addressable dimension on the bored box's sheet")
}

fn layout_post(drawing: &str, body: Value, agent: bool) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/drawings/{drawing}/layout"))
        .header("content-type", "application/json");
    if agent {
        req = req.header("X-Roshera-Agent", "Claude");
    }
    req.body(Body::from(body.to_string()))
        .expect("static request must build")
}

async fn layout_events(state: &AppState) -> Vec<Value> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .expect("events")
        .iter()
        .filter_map(|e| match &e.operation {
            timeline_engine::types::Operation::Generic {
                command_type,
                parameters,
            } if command_type == geometry_engine::drawing::LAYOUT_UPDATE_EVENT => {
                // The recorder keeps the operation's own parameters under
                // `params`, beside its input / output refs.
                Some(parameters.get("params").unwrap_or(parameters).clone())
            }
            _ => None,
        })
        .collect()
}

/// The agent's hands through the REAL router (disconnection gate: the
/// `/layout` route, the `drawing.layout.update` event, its replay arm in
/// `timeline_engine::drawing_history`, the AgentShow act and judge frames):
///
/// * a dimension moved to lane 3 is there; the answer carries the space-map
///   delta (spaces_changed with before/after, grade, below_bar, issues) and
///   the certificate; ONE event records the edit and the act/judge frames;
/// * the agent's call is SHOWN: a `sheet_act` frame (old box -> new box,
///   caption) then a `sheet_judge` frame (the changed spaces, the grade, the
///   verdict); a person's call is not;
/// * a rebuilt sheet (history replay) puts it in lane 3 again;
/// * a verb that would drop a value is refused (409, `layout_verb_refused`,
///   `details.reason` = `drops_value`), changes nothing, records nothing; a
///   body that is no verb is refused;
/// * one undo takes the verb back: the exact prior layout.
#[tokio::test]
async fn a_layout_verb_is_gated_recorded_reported_shown_and_undone() {
    let state = make_test_state().await;
    let drawing = bored_part_with_drawing(&state, "").await;
    let id = Uuid::parse_str(&drawing).expect("uuid");
    let before = sheet_print(&state, id).await;
    let (dim, dist) = a_straight_dimension(&state, id).await;
    let lane_of = |dist: f64| ((dist - 11.0) / 8.0).round() as i32 + 1;
    let current = lane_of(dist);

    // The nearest other lane with room. A lane without room is refused
    // (`no_room`), changes nothing and records nothing -- the small sheet's
    // frame ends some lanes.
    let mut rx = crate::geometry_broadcaster().subscribe();
    let mut found = None;
    for target in [1, 2, 3, 4, 5].into_iter().filter(|l| *l != current) {
        let (s, r) = dispatch(
            &state,
            layout_post(
                &drawing,
                json!({ "verb": "move_dimension", "dimension": dim, "lane": target }),
                true,
            ),
        )
        .await;
        if s == StatusCode::OK {
            found = Some((target, r));
            break;
        }
        assert_eq!(s, StatusCode::CONFLICT, "{r}");
        assert_eq!(r["details"]["reason"], "no_room", "{r}");
        assert_eq!(
            sheet_print(&state, id).await,
            before,
            "a refusal changes nothing"
        );
        assert!(
            layout_events(&state).await.is_empty(),
            "a refusal records nothing"
        );
    }
    let (target, r) = found.expect("some other lane of the band has room");
    assert_eq!(r["success"], true);
    assert_eq!(r["verb"], "move_dimension");
    let changed = r["spaces_changed"].as_array().expect("spaces_changed");
    assert!(!changed.is_empty(), "a lane change touches spaces: {r}");
    for c in changed {
        assert!(
            c["space"].is_string() && c.get("before").is_some() && c.get("after").is_some(),
            "{c}"
        );
    }
    let key = |c: &Value| c["after"].as_f64().or(c["before"].as_f64()).unwrap_or(1.0);
    assert!(
        changed.windows(2).all(|w| key(&w[0]) <= key(&w[1])),
        "worst first: {changed:?}"
    );
    for k in ["grade_before", "grade_after"] {
        assert!(r[k].is_number(), "{k}: {r}");
    }
    assert!(r["below_bar_before"].is_number() && r["below_bar_after"].is_number());
    assert!(r["issues_created"].is_array() && r["issues_resolved"].is_array());
    assert_eq!(r["certificate"]["sound"], true, "{r}");
    // It is in the lane asked for: the lettering's stand-off and (lane - 1)
    // pitches from its view's geometry.
    {
        let handle = state.drawings.get(&id).expect("drawing");
        let d = handle.read().await.clone();
        let l = geometry_engine::drawing::layout::compute_layout(&d);
        let p = l
            .dimensions
            .iter()
            .find(|p| p.dim_id == dim)
            .expect("still placed");
        let g = l
            .items
            .iter()
            .find(|i| {
                i.kind == geometry_engine::drawing::layout::SheetItemKind::ViewGeometry
                    && i.owner_view == Some(p.owner_view)
            })
            .expect("its view")
            .bbox;
        let horizontal = (p.line[0][1] - p.line[1][1]).abs() < 1e-6;
        let d_out = if horizontal {
            (p.line[0][1] - g.y1).max(g.y0 - p.line[0][1])
        } else {
            (g.x0 - p.line[0][0]).max(p.line[0][0] - g.x1)
        };
        let letters = d.lettering();
        let want = letters.standoff + f64::from(target - 1) * letters.lane_pitch;
        assert!(
            (d_out - want).abs() < 1e-6,
            "lane {target}: {d_out} mm out, want {want}"
        );
    }
    let after = sheet_print(&state, id).await;
    assert_ne!(after, before, "the sheet changed");

    // Shown: act then judge, for this drawing.
    let mut frames = Vec::new();
    while let Ok(text) = rx.try_recv() {
        let f: Value = serde_json::from_str(&text).unwrap_or_default();
        if f["type"] == "AgentShow" && f["payload"]["drawing_id"] == drawing.as_str() {
            frames.push(f["payload"].clone());
        }
    }
    assert_eq!(frames.len(), 2, "act and judge: {frames:?}");
    assert_eq!(frames[0]["action"], "sheet_act");
    assert_eq!(frames[0]["verb"], "move_dimension");
    let mv = &frames[0]["moves"][0];
    assert_eq!(mv["kind"], "dimension");
    assert_eq!(mv["id"], dim.as_str());
    assert!(
        mv["from"].is_object() && mv["to"].is_object() && mv["from"] != mv["to"],
        "{mv}"
    );
    assert!(
        frames[0]["caption"]
            .as_str()
            .is_some_and(|c| c.contains("lane")),
        "{}",
        frames[0]
    );
    assert_eq!(frames[1]["action"], "sheet_judge");
    assert_eq!(frames[1]["sound"], true);
    assert!(frames[1]["caption"]
        .as_str()
        .is_some_and(|c| c.contains("grade") && c.contains("SOUND")));
    assert!(r["shown_to"].as_u64().is_some_and(|n| n >= 1), "{r}");

    // One event, carrying the edit and the frames.
    let events = layout_events(&state).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let p = &events[0];
    assert_eq!(p["verb"], "move_dimension");
    assert!(
        p["edit"]["dimension_edits"][0]["edit"]["placement"]["lane"] == target,
        "{p}"
    );
    assert_eq!(p["show"]["act"]["action"], "sheet_act");
    assert_eq!(p["show"]["judge"]["action"], "sheet_judge");

    // Replay: the sheet rebuilt from the history keeps the move.
    let history = {
        let _ = state.timeline_recorder.settle().await;
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("events");
        all.sort_by_key(|e| e.sequence_number);
        all
    };
    crate::drawing_mgr::rebuild_sheets_from_history(&state, history).await;
    assert_eq!(
        sheet_print(&state, id).await,
        after,
        "the rebuilt sheet replays the verb"
    );

    // Refused: a dimension stated nowhere else is not suppressed by a layout
    // verb; nothing changes and nothing is recorded. A person's call is not
    // shown either way.
    let (s, refused) = dispatch(
        &state,
        layout_post(
            &drawing,
            json!({ "verb": "remove_dimension", "dimension": dim, "by": "agent" }),
            false,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error_code"], "layout_verb_refused", "{refused}");
    assert_eq!(refused["details"]["reason"], "drops_value", "{refused}");
    assert_eq!(refused["details"]["verb"], "remove_dimension");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|e| e.contains("no longer state")),
        "{refused}"
    );
    assert_eq!(
        sheet_print(&state, id).await,
        after,
        "a refusal changes nothing"
    );
    assert_eq!(
        layout_events(&state).await.len(),
        1,
        "a refusal records nothing"
    );
    while let Ok(text) = rx.try_recv() {
        let f: Value = serde_json::from_str(&text).unwrap_or_default();
        assert!(
            !(f["type"] == "AgentShow" && f["payload"]["drawing_id"] == drawing.as_str()),
            "nothing shown: {f}"
        );
    }
    let (s, bad) = dispatch(
        &state,
        layout_post(&drawing, json!({ "verb": "paint_it_red" }), true),
    )
    .await;
    assert!(s.is_client_error(), "{s} {bad}");
    let (s, _) = dispatch(
        &state,
        layout_post(
            &Uuid::new_v4().to_string(),
            json!({ "verb": "remove_view", "view": "RIGHT" }),
            true,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Undo: the verb is one step; the exact prior layout comes back.
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (us, undone) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{undone}");
    assert_ne!(undone["success"], false, "{undone}");
    assert_eq!(
        sheet_print(&state, id).await,
        before,
        "undo restores the exact prior layout"
    );
}

// =====================================================================
// POST /api/agent/parts/{id}/sim/static — a linear static study
// =====================================================================

/// A static study on a never-verified solid is refused before anything
/// runs, as `/dfm` is: a safety factor on unverified geometry would launder
/// a guess.
#[tokio::test]
async fn sim_static_refuses_a_never_verified_solid() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/sim/static"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "supports": [],
                "loads": [],
                "material": { "name": "steel", "youngs_modulus_mpa": 210000.0, "poisson_ratio": 0.3 },
                "goal": { "min_safety_factor": 2.0 }
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    assert_eq!(
        body["error"].as_str(),
        Some("sim_stale_solid"),
        "body = {body}"
    );
}

/// The route reaches the kernel's set-up check: a verified box resting on a
/// roller (its bottom face held along its normal only) is refused with the
/// motions left free, in words -- before any mesher or solver runs, so this
/// holds on a machine without them.
#[tokio::test]
async fn sim_static_names_the_free_motions_of_a_part_on_a_roller() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;
    let verify = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/agent/parts/{solid_id}/perception"))
        .body(Body::empty())
        .expect("static request must build");
    let (vs, vb) = dispatch(&state, verify).await;
    assert_eq!(vs, StatusCode::OK, "verify: {vb}");
    let (bottom, top) = {
        let model = state.model.read().await;
        (
            find_plane_face_near(&model, solid_id, Vector3::new(0.0, 0.0, -1.0))
                .expect("bottom face"),
            find_plane_face_near(&model, solid_id, Vector3::new(0.0, 0.0, 1.0)).expect("top face"),
        )
    };
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/agent/parts/{solid_id}/sim/static"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "supports": [{ "kind": "slider", "faces": [bottom] }],
                "loads": [{ "faces": [top], "force_n": [0.0, 0.0, -100.0] }],
                "material": { "name": "steel", "youngs_modulus_mpa": 210000.0, "poisson_ratio": 0.3 },
                "goal": { "min_safety_factor": 2.0 }
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    assert_eq!(
        body["error"].as_str(),
        Some("sim_part_can_move"),
        "body = {body}"
    );
    let free: Vec<&str> = body["free_motions"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert_eq!(free.len(), 3, "two slides and a turn: {body}");
    assert!(free.iter().any(|m| m.starts_with("can turn")), "{body}");
}

/// A study is walked through stage by stage, each building on the document's
/// current one: no study yet -> 404; a set-up naming any revision but the
/// current MESH stage's is refused (409) -- it would be for a mesh the person
/// did not see; a set-up leaving the part free is refused with its motions
/// and leaves the session as it was; a good set-up is accepted on the mesh
/// size approved; and a run naming a stale revision is refused, so a run is
/// always of the set-up last shown. (No engines are reached: the mesh stage is
/// seeded, and every refusal comes before the solver.)
#[tokio::test]
async fn a_study_is_staged_and_each_stage_builds_on_the_current_one() {
    let state = make_test_state().await;
    let (_uuid, solid_id, _edges) = seed_box(&state, 10.0).await;
    let send = |method: Method, uri: String, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .expect("request must build")
    };
    let session = || {
        send(
            Method::GET,
            "/api/agent/sim/session".to_string(),
            Value::Null,
        )
    };

    let (status, body) = dispatch(&state, session()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"].as_str(), Some("no_study"), "{body}");

    let (vs, vb) = dispatch(
        &state,
        send(
            Method::GET,
            format!("/api/agent/parts/{solid_id}/perception"),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(vs, StatusCode::OK, "verify: {vb}");
    let (bottom, top) = {
        let model = state.model.read().await;
        (
            find_plane_face_near(&model, solid_id, Vector3::new(0.0, 0.0, -1.0))
                .expect("bottom face"),
            find_plane_face_near(&model, solid_id, Vector3::new(0.0, 0.0, 1.0)).expect("top face"),
        )
    };

    // Seed the MESH stage as the mesh route leaves it (the route itself needs
    // the engines), under this request's document.
    let doc = {
        let active = state.active_document.read().await.clone();
        serde_json::to_string(&crate::part_mgr::ModelKey::Legacy {
            document_id: active,
        })
        .expect("key serializes")
    };
    let stats = sim_engine::mesh::MeshStats {
        size_mm: 2.0,
        nodes: 100,
        elements: 40,
        boundary_deviation_mm: 0.0,
        mesher_seconds: 0.1,
        quality_min: 0.4,
        quality_mean: 0.8,
        poor_elements: 0,
    };
    state.sim_sessions.insert(
        doc,
        std::sync::Arc::new(crate::handlers::agent::SimSession {
            revision: "mesh-1".to_string(),
            solid: solid_id,
            stage: crate::handlers::agent::SimStage::Mesh,
            mesh_control: sim_engine::study::MeshControl {
                size_mm: Some(2.0),
                ..Default::default()
            },
            mesh: Some(sim_engine::preview::MeshPreview {
                coarse: stats.clone(),
                fine: stats,
            }),
            wire: Some(sim_engine::preview::MeshWire::default()),
            study: None,
            report: None,
        }),
    );
    let (status, body) = dispatch(&state, session()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["stage"].as_str(), Some("mesh"), "{body}");

    let study = |kind: &str| {
        json!({
            "supports": [{ "kind": kind, "faces": [bottom] }],
            "loads": [{ "faces": [top], "force_n": [0.0, 0.0, -100.0] }],
            "material": { "name": "steel", "youngs_modulus_mpa": 210000.0, "poisson_ratio": 0.3 },
            "goal": { "min_safety_factor": 2.0 }
        })
    };
    let setup_uri = format!("/api/agent/parts/{solid_id}/sim/static/setup");

    // A set-up for a mesh the person did not see.
    let (status, body) = dispatch(
        &state,
        send(
            Method::POST,
            setup_uri.clone(),
            json!({ "revision": "some-other", "study": study("fixed") }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"].as_str(), Some("sim_stale_revision"), "{body}");
    assert_eq!(body["current_revision"].as_str(), Some("mesh-1"), "{body}");

    // A set-up that leaves the part free: refused with its motions, session kept.
    let (status, body) = dispatch(
        &state,
        send(
            Method::POST,
            setup_uri.clone(),
            json!({ "revision": "mesh-1", "study": study("slider") }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"].as_str(), Some("sim_part_can_move"), "{body}");
    let (_, body) = dispatch(&state, session()).await;
    assert_eq!(
        body["revision"].as_str(),
        Some("mesh-1"),
        "a refused set-up changes nothing: {body}"
    );

    // A good set-up: accepted, on the mesh size approved at the mesh stage.
    let (status, body) = dispatch(
        &state,
        send(
            Method::POST,
            setup_uri,
            json!({ "revision": "mesh-1", "study": study("fixed") }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["stage"].as_str(), Some("setup"), "{body}");
    let setup_revision = body["revision"]
        .as_str()
        .expect("a new revision")
        .to_string();
    assert_ne!(setup_revision, "mesh-1");
    assert_eq!(
        body["study"]["mesh"]["size_mm"].as_f64(),
        Some(2.0),
        "{body}"
    );
    assert_eq!(
        body["mesh"]["fine"]["nodes"].as_u64(),
        Some(100),
        "the approved mesh is kept: {body}"
    );

    // A run naming the mesh revision, not the set-up just shown: refused.
    let run_uri = format!("/api/agent/parts/{solid_id}/sim/static");
    let (status, body) = dispatch(
        &state,
        send(Method::POST, run_uri, json!({ "revision": "mesh-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["current_revision"].as_str(),
        Some(setup_revision.as_str()),
        "{body}"
    );
    assert_eq!(body["current_stage"].as_str(), Some("setup"), "{body}");
}

/// The material library is served to the app and the agent from the kernel:
/// every entry has its sources, and each yield says whether it is a
/// specified minimum or a typical value.
#[tokio::test]
async fn sim_materials_serves_the_cited_library() {
    let state = make_test_state().await;
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/agent/sim/materials")
        .body(Body::empty())
        .expect("request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list = body["materials"].as_array().expect("a list");
    assert!(list.len() >= 5, "{body}");
    for m in list {
        assert!(
            m["yield_source"].as_str().is_some_and(|s| !s.is_empty()),
            "{m}"
        );
        assert!(
            matches!(
                m["yield_basis"].as_str(),
                Some("specified_minimum") | Some("typical")
            ),
            "{m}"
        );
    }
}

// ── Kernel round 2 (2026-12-05): sketch joins, faceted curves ──────────

/// The CADGenBench 101 K2 D-profile, built the way the agent sent it: two
/// R100 arcs from 7-digit angles (ends ~5e-6 off the flats) and two lines
/// through 4-decimal points.
fn k2_d_profile_sketch(state: &AppState) -> geometry_engine::sketch2d::SketchId {
    use geometry_engine::sketch2d::Point2d;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    sketch
        .add_arc_center_angles(Point2d::new(0.0, 0.0), 100.0, -0.5704371, 0.5704371)
        .expect("right arc");
    let a = sketch.add_point(Point2d::new(84.1665, 54.0));
    let b = sketch.add_point(Point2d::new(-84.1665, 54.0));
    sketch.add_line(a, b).expect("top flat");
    sketch
        .add_arc_center_angles(Point2d::new(0.0, 0.0), 100.0, 2.5711556, 3.7120297)
        .expect("left arc");
    let c = sketch.add_point(Point2d::new(-84.1665, -54.0));
    let d = sketch.add_point(Point2d::new(84.1665, -54.0));
    sketch.add_line(c, d).expect("bottom flat");
    sid
}

/// K2: the closed arc+line loop used to be refused as "Open" with
/// `open_endpoints: []`. It extrudes, and the solid is sound -- true
/// cylinder walls, no facets.
#[tokio::test]
async fn k2_arc_and_line_profile_extrudes_to_a_sound_solid() {
    let state = make_test_state().await;
    let sid = k2_d_profile_sketch(&state);
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{}/extrude", sid.0),
            json!({ "distance": 30.0 }),
        ),
    )
    .await;
    assert!(
        status.is_success(),
        "K2 profile must extrude: {status} {body}"
    );
    assert_eq!(body["stats"]["analytic_loops"], 1, "{body}");
    let solid_id = body["solid_id"].as_u64().expect("solid id");
    let (status, perception) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{solid_id}/perception")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{perception}");
    assert_eq!(perception["sound"], true, "{perception}");
    assert_eq!(
        perception["cert"]["fidelity_warnings"],
        json!([]),
        "true arcs are not facets: {perception}"
    );
}

/// CADGenBench 105 #39 (2026-12-04): a housing outline (flats at y = ±42,
/// R50 lobes) with six bores. Four bores sat in the lobes' bulge, outside
/// the lobes' chords, were filed as regions of their own and filled their
/// own holes: `betti [1,2,0]`, `sound: true`. Through the route the agent
/// calls, every bore is a hole, the reply names every loop and the boundary
/// it became, and the solid is held to the profile.
#[tokio::test]
async fn every_sketched_bore_is_a_hole_and_the_reply_accounts_for_every_loop() {
    use geometry_engine::sketch2d::Point2d;
    let state = make_test_state().await;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let p = |x: f64, y: f64| sketch.add_point(Point2d::new(x, y));
    let (p1, p2) = (p(27.1293199325, 42.0), p(-27.1293199325, 42.0));
    let (p3, p4) = (p(-27.1293199325, -42.0), p(27.1293199325, -42.0));
    sketch.add_line(p1, p2).expect("top flat");
    sketch.add_line(p3, p4).expect("bottom flat");
    let lobe = |a0: f64, a1: f64| {
        sketch
            .add_arc_center_angles(Point2d::new(0.0, 0.0), 50.0, a0, a1)
            .expect("lobe");
    };
    lobe(-0.997283222749451, 0.997283222749451);
    lobe(2.14430943084034, 4.13887587633924);
    for (cx, cy, r) in [
        (25.74, 30.94, 6.0),
        (-25.74, 30.94, 6.0),
        (-25.74, -30.94, 6.0),
        (25.74, -30.94, 6.0),
        (44.5, 0.0, 3.0),
        (-44.5, 0.0, 3.0),
    ] {
        sketch.add_circle(Point2d::new(cx, cy), r).expect("bore");
    }
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{}/extrude", sid.0),
            json!({ "distance": 45.0 }),
        ),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    assert_eq!(body["stats"]["regions"], 1, "one outline: {body}");
    let loops = body["profile_loops"].as_array().expect("profile_loops");
    assert_eq!(loops.len(), 7, "{body}");
    let holes = loops.iter().filter(|l| l["role"] == "hole").count();
    assert_eq!(holes, 6, "every bore is a hole: {}", body["profile_loops"]);
    let check = &body["profile_check"];
    assert_eq!(check["predicted"]["betti"], json!([1, 6, 0]), "{check}");
    assert_eq!(check["actual_betti"], json!([1, 6, 0]), "{check}");
    assert_eq!(check["mismatches"], json!([]), "{check}");
}

/// CADGenBench 105 #175/#176 (2026-12-04): `revolve` with `segments: 36`
/// (named `top_port_poly36`) came back a smooth solid, and nothing said the
/// argument had changed nothing. `segments` never shapes a revolve -- every
/// revolved wall is an exact surface of revolution -- so a request that
/// sends it is told so in the reply the agent reads (`perception`).
#[tokio::test]
async fn a_revolve_says_its_segments_argument_does_not_shape_the_solid() {
    let state = make_test_state().await;
    let profile = json!([
        [0.0, 10.0],
        [7.5, 10.0],
        [7.5, 30.0],
        [10.0, 30.0],
        [10.0, 40.0],
        [15.0, 40.0],
        [15.0, 46.0],
        [0.0, 46.0]
    ]);
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({
                "profile": profile,
                "axis_direction": [0.0, 1.0, 0.0],
                "segments": 36,
                "name": "top_port_poly36",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let notes = &body["perception"]["argument_notes"];
    assert_eq!(notes[0]["argument"], "segments", "{body}");
    assert_eq!(notes[0]["requested"], 36, "{notes}");
    assert_eq!(notes[0]["shapes_the_solid"], false, "{notes}");

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/revolve",
            json!({ "profile": profile, "axis_direction": [0.0, 1.0, 0.0] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["perception"].get("argument_notes").is_none(),
        "no note when segments was not sent: {body}"
    );
}

/// N5/K2: a real gap is refused naming both curves, both ends and the gap --
/// and the open ends are listed (never `open_endpoints: []` beside "open").
#[tokio::test]
async fn an_open_profile_names_its_gap_and_its_open_ends() {
    use geometry_engine::sketch2d::Point2d;
    let state = make_test_state().await;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let p = |x: f64, y: f64| sketch.add_point(Point2d::new(x, y));
    let (a, b, c, d) = (p(0.0, 0.0), p(50.0, 0.0), p(50.0, 40.0), p(0.0, 40.0));
    sketch.add_line(a, b).expect("ab");
    sketch.add_line(b, c).expect("bc");
    sketch.add_line(c, d).expect("cd");
    // The last side stops 0.004 short of where it began.
    let e = p(0.0, 0.004);
    sketch.add_line(d, e).expect("de");
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{}/extrude", sid.0),
            json!({ "distance": 5.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let open = body["details"]["open_endpoints"]
        .as_array()
        .expect("open ends");
    assert_eq!(open.len(), 2, "{body}");
    let gaps = body["details"]["gaps"].as_array().expect("gaps");
    assert_eq!(gaps.len(), 1, "{body}");
    let gap = gaps[0]["gap"].as_f64().expect("gap distance");
    assert!((gap - 0.004).abs() < 1e-9, "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("misses"),
        "{body}"
    );
}

fn cg101_line3_points() -> serde_json::Value {
    json!([
        [84.1665, -54],
        [86.603, -50],
        [91.355, -40.674],
        [95.106, -30.902],
        [97.815, -20.791],
        [99.452, -10.453],
        [100, 0],
        [99.452, 10.453],
        [97.815, 20.791],
        [95.106, 30.902],
        [91.355, 40.674],
        [86.603, 50],
        [84.1665, 54],
        [-84.1665, 54],
        [-86.603, 50],
        [-91.355, 40.674],
        [-95.106, 30.902],
        [-97.815, 20.791],
        [-99.452, 10.453],
        [-100, 0],
        [-99.452, -10.453],
        [-97.815, -20.791],
        [-95.106, -30.902],
        [-91.355, -40.674],
        [-86.603, -50],
        [-84.1665, -54]
    ])
}

/// F1: the exact 26-point polyline of CADGenBench 101 (two R100 ends faceted
/// every ~6 deg) is refused with a typed `faceted_arc`, naming each run and
/// carrying the exact arcs to send. A hexagon is accepted.
#[tokio::test]
async fn a_polyline_standing_in_for_an_arc_is_refused_with_the_arc_to_send() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sketch = body["id"].as_str().expect("sketch id").to_string();
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/polyline"),
            json!({ "points": cg101_line3_points(), "closed": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error_code"], "faceted_arc", "{body}");
    let replace = body["details"]["replace_with"]
        .as_array()
        .expect("replacement entities");
    assert_eq!(replace.len(), 2, "two R100 ends: {body}");
    let first = &replace[0];
    assert_eq!(first["kind"], "arc", "{body}");
    let center = first["params"]["center"].as_array().expect("centre");
    assert!(center[0].as_f64().unwrap_or(9.0).abs() < 0.01, "{body}");
    assert!(center[1].as_f64().unwrap_or(9.0).abs() < 0.01, "{body}");
    assert_eq!(first["params"]["start"], json!([84.1665, -54.0]), "{body}");
    assert_eq!(first["params"]["end"], json!([84.1665, 54.0]), "{body}");
    assert_eq!(first["params"]["ccw"], true, "{body}");
    let radius = body["details"]["runs"][0]["radius"]
        .as_f64()
        .expect("radius");
    assert!((radius - 100.0).abs() < 0.01, "{body}");
    // Nothing was stored.
    let (_, summary) = dispatch(&state, json_get(&format!("/api/csketch/{sketch}"))).await;
    assert_eq!(summary["polylines"], json!([]), "{summary}");

    let hexagon: Vec<[f64; 2]> = (0..6)
        .map(|i| {
            let a = std::f64::consts::TAU * f64::from(i) / 6.0;
            [20.0 * a.cos(), 20.0 * a.sin()]
        })
        .collect();
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sketch}/polyline"),
            json!({ "points": hexagon, "closed": true }),
        ),
    )
    .await;
    assert!(
        status.is_success(),
        "a hexagon is a polygon: {status} {body}"
    );
}

/// F1: the same stand-in drawn as a chain of separate lines is refused at
/// extrude.
#[tokio::test]
async fn a_line_chain_standing_in_for_a_circle_is_refused_at_extrude() {
    use geometry_engine::sketch2d::Point2d;
    let state = make_test_state().await;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let pts: Vec<_> = (0..36)
        .map(|i| {
            let a = std::f64::consts::TAU * f64::from(i) / 36.0;
            sketch.add_point(Point2d::new(12.0 * a.cos(), 12.0 * a.sin()))
        })
        .collect();
    for i in 0..36 {
        sketch.add_line(pts[i], pts[(i + 1) % 36]).expect("side");
    }
    let (status, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{}/extrude", sid.0),
            json!({ "distance": 5.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error_code"], "faceted_arc", "{body}");
    assert_eq!(
        body["details"]["replace_with"][0]["kind"], "circle",
        "{body}"
    );
    let r = body["details"]["replace_with"][0]["params"]["radius"]
        .as_f64()
        .expect("radius");
    assert!((r - 12.0).abs() < 1e-9, "{body}");
}

/// F1: a solid that ALREADY carries a faceted round (an older part, a STEP
/// import) is sound but carries a fidelity warning naming the faces, axis
/// and radius; a hexagonal prism carries none.
#[tokio::test]
async fn a_faceted_solid_carries_a_fidelity_warning_and_stays_sound() {
    use geometry_engine::operations::extrude::{extrude_polygon, ExtrudeOptions};
    let state = make_test_state().await;
    let mut ids = Vec::new();
    for sides in [40usize, 6] {
        let solid_id = {
            let mut model = state.model.write().await;
            let pts: Vec<Point3> = (0..sides)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / sides as f64;
                    Point3::new(15.0 * a.cos(), 15.0 * a.sin(), 0.0)
                })
                .collect();
            extrude_polygon(
                &mut model,
                &pts,
                ExtrudeOptions {
                    direction: geometry_engine::math::Vector3::new(0.0, 0.0, 1.0),
                    distance: 10.0,
                    ..ExtrudeOptions::default()
                },
                geometry_engine::math::Tolerance::default(),
            )
            .expect("prism")
        };
        state.register_id_mapping(Uuid::new_v4(), solid_id);
        ids.push(solid_id);
    }
    let (status, faceted) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{}/perception", ids[0])),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{faceted}");
    assert_eq!(
        faceted["sound"], true,
        "a faceted solid is still sound: {faceted}"
    );
    let warnings = faceted["cert"]["fidelity_warnings"]
        .as_array()
        .expect("fidelity warnings");
    assert_eq!(warnings.len(), 1, "{faceted}");
    assert_eq!(warnings[0]["kind"], "faceted_curve");
    assert_eq!(warnings[0]["faces"].as_array().map(|f| f.len()), Some(40));
    let r = warnings[0]["radius"].as_f64().expect("radius");
    assert!((r - 15.0).abs() < 1e-6, "{faceted}");
    let (_, hex) = dispatch(
        &state,
        json_get(&format!("/api/agent/parts/{}/perception", ids[1])),
    )
    .await;
    assert_eq!(hex["cert"]["fidelity_warnings"], json!([]), "{hex}");
}

/// F1 helpers: the slot and rounded-rectangle routes build exact tangent
/// outlines that extrude to sound solids.
#[tokio::test]
async fn slot_and_rounded_rectangle_routes_build_sound_tangent_outlines() {
    let state = make_test_state().await;
    for (route, payload) in [
        (
            "slot",
            json!({ "c1": [-20.0, 0.0], "c2": [25.0, 0.0], "radius": 7.5 }),
        ),
        (
            "rounded-rectangle",
            json!({ "center": [0.0, 0.0], "width": 60.0, "height": 30.0, "radius": 6.0 }),
        ),
    ] {
        let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
        let sketch = body["id"].as_str().expect("sketch id").to_string();
        let (status, body) = dispatch(
            &state,
            json_post(&format!("/api/csketch/{sketch}/{route}"), payload),
        )
        .await;
        assert!(status.is_success(), "{route}: {status} {body}");
        let (status, body) = dispatch(
            &state,
            json_post(
                &format!("/api/csketch/{sketch}/extrude"),
                json!({ "distance": 8.0 }),
            ),
        )
        .await;
        assert!(status.is_success(), "{route} extrude: {status} {body}");
        let solid_id = body["solid_id"].as_u64().expect("solid id");
        let (_, perception) = dispatch(
            &state,
            json_get(&format!("/api/agent/parts/{solid_id}/perception")),
        )
        .await;
        assert_eq!(perception["sound"], true, "{route}: {perception}");
    }
}

/// A5 (2026-12-06): the REST AI command routes are retired. They cached
/// successes by command text, invented intent and confidence values, and
/// ran a third boolean path past every gate; no client called them. A
/// request to either must find no route — before the removal the router
/// answered it (503 `ai_not_configured` here, with no provider).
#[tokio::test]
async fn retired_ai_command_routes_are_not_served() {
    let state = make_test_state().await;
    for uri in ["/api/ai/command", "/api/ai/command/stream"] {
        let (status, body) = dispatch(
            &state,
            json_post(uri, json!({ "command": "create a box 10 10 10" })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{uri} must not be routed; body = {body}"
        );
    }
}

/// Speed round (2026-12-06): `GET /api/parts/resolve` answers an id lookup
/// from the id maps — both directions, `alive` after a boolean consumed the
/// tool, 404 for a uuid this model does not hold, 400 without exactly one id.
#[tokio::test]
async fn parts_resolve_answers_both_directions_without_the_scene() {
    let state = make_test_state().await;
    let (_, block) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({ "width": 10.0, "depth": 10.0, "height": 10.0, "name": "block" }),
        ),
    )
    .await;
    let block_uuid = block["object"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let block_id = block["solid_id"].as_u64().unwrap_or(u64::MAX);
    let (_, tool) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({ "center": [0.0, 0.0, -5.0], "radius": 2.0, "height": 20.0 }),
        ),
    )
    .await;
    let tool_uuid = tool["object"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let tool_id = tool["solid_id"].as_u64().unwrap_or(u64::MAX);

    let (status, by_id) = dispatch(
        &state,
        json_get(&format!("/api/parts/resolve?part_id={block_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{by_id}");
    assert_eq!(by_id["object_uuid"], block_uuid.as_str(), "{by_id}");
    assert_eq!(by_id["alive"], true, "{by_id}");
    assert_eq!(by_id["name"], "block", "{by_id}");
    let (status, by_uuid) = dispatch(
        &state,
        json_get(&format!("/api/parts/resolve?object_uuid={tool_uuid}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{by_uuid}");
    assert_eq!(by_uuid["part_id"].as_u64(), Some(tool_id), "{by_uuid}");

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": block_uuid, "object_b": tool_uuid }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "boolean: {body}");
    let (_, consumed) = dispatch(
        &state,
        json_get(&format!("/api/parts/resolve?part_id={tool_id}")),
    )
    .await;
    assert_eq!(consumed["alive"], false, "the consumed tool: {consumed}");
    let (status, gone) = dispatch(
        &state,
        json_get(&format!("/api/parts/resolve?object_uuid={tool_uuid}")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
    let (status, _) = dispatch(&state, json_get("/api/parts/resolve")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// A8 (2026-12-06): a non-numeric coordinate is refused by name, never read
/// as 0. Before, `"center": ["10", 0, 0]` built a cylinder at the origin and
/// `"translation": [null, 0, 5]` moved a part by (0, 0, 5), each with a 200.
#[tokio::test]
async fn non_numeric_coordinates_are_refused_by_name() {
    let state = make_test_state().await;
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/cylinder",
            json!({ "center": ["10", 0.0, 0.0], "radius": 2.0, "height": 5.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "cylinder: {body}");
    assert_eq!(body["error_code"], "invalid_parameter", "cylinder: {body}");
    assert_eq!(
        body["details"]["parameter"], "center[0]",
        "cylinder: {body}"
    );

    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/box",
            json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "box: {body}");
    let object = body["object"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let (status, body) = dispatch(
        &state,
        json_post(
            "/api/geometry/transform",
            json!({ "object": object, "translation": [null, 0.0, 5.0] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "transform: {body}");
    assert_eq!(
        body["details"]["parameter"], "translation[0]",
        "transform: {body}"
    );
}

// =====================================================================
// POST /api/geometry/preview -- what an operation would make, made on a
// snapshot and thrown away (2026-12-12, the tool panel's preview).
// =====================================================================

fn preview_post(payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/geometry/preview")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

/// The model's topology, counted: equal before and after means the
/// preview left nothing behind.
async fn topology_counts(state: &AppState) -> [usize; 4] {
    let model = state.model.read().await;
    [
        model.solids.iter().count(),
        model.faces.iter().count(),
        model.edges.iter().count(),
        model.vertices.iter().count(),
    ]
}

#[tokio::test]
async fn preview_fillet_shows_the_rounded_part_and_leaves_the_model_identical() {
    let state = make_test_state().await;
    let (uuid, _solid_id, corner) = seed_box(&state, 10.0).await;
    let before = topology_counts(&state).await;

    let (status, body) = dispatch(
        &state,
        preview_post(json!({ "op": "fillet", "object": uuid.to_string(), "edges": [corner[0]], "radius": 1.0 })),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "body = {body}");
    assert_eq!(body["success"], true);
    let triangles = body["stats"]["triangle_count"].as_u64().unwrap_or(0);
    // A plain box tessellates to 12 triangles; the rounded edge adds a
    // curved strip, so the preview is visibly the fillet, not the box.
    assert!(
        triangles > 12,
        "the preview must be the filleted part; {triangles} triangles"
    );
    assert_eq!(body["stats"]["solid_count"], 1);
    let indices = body["mesh"]["indices"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let vertices = body["mesh"]["vertices"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(indices, triangles as usize * 3);
    assert!(vertices > 0 && vertices % 3 == 0);

    assert_eq!(
        topology_counts(&state).await,
        before,
        "the model is restored"
    );
    // ...and the commit still finds the edge the preview rounded.
    let (status, body) = dispatch(
        &state,
        fillet_post(json!({ "object": uuid.to_string(), "edges": [corner[0]], "radius": 1.0 })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "commit after preview: body = {body}"
    );
}

#[tokio::test]
async fn preview_linear_pattern_shows_every_copy_and_makes_none() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _corner) = seed_box(&state, 10.0).await;
    let before = topology_counts(&state).await;

    let (status, body) = dispatch(
        &state,
        preview_post(json!({ "op": "pattern/linear", "object": uuid.to_string(), "direction": [1.0, 0.0, 0.0], "spacing": 15.0, "count": 3 })),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "body = {body}");
    assert_eq!(
        body["stats"]["solid_count"], 2,
        "count 3 = the base and two copies; the copies are previewed"
    );
    // Two boxes' triangles, indices offset into one mesh.
    let indices: Vec<u64> = body["mesh"]["indices"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let vertex_count = body["mesh"]["vertices"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0) as u64
        / 3;
    assert!(
        indices.iter().all(|&i| i < vertex_count),
        "every index points at a vertex of the joined mesh"
    );
    assert!(
        indices.iter().any(|&i| i >= vertex_count / 2),
        "the second copy's indices are offset past the first's vertices"
    );
    assert_eq!(
        topology_counts(&state).await,
        before,
        "no copy is left in the model"
    );
}

#[tokio::test]
async fn preview_refuses_an_op_it_has_no_preview_for() {
    let state = make_test_state().await;
    let (uuid, _solid_id, _corner) = seed_box(&state, 10.0).await;
    let (status, body) = dispatch(
        &state,
        preview_post(json!({ "op": "explode", "object": uuid.to_string() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body = {body}");
    let error = body["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("no preview for op 'explode'"),
        "names the op: {error}"
    );
    let (status, _) = dispatch(&state, preview_post(json!({ "object": uuid.to_string() }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an op is required");
}

#[tokio::test]
async fn preview_refuses_what_its_commit_would_and_changes_nothing() {
    let state = make_test_state().await;
    let (uuid, _solid_id, rim) = seed_cylinder(&state, 1.0, 1.0).await;
    let before = topology_counts(&state).await;
    // The same request the commit refuses (fillet_oversize_radius_routes_to_blend_failed_400).
    let (status, body) = dispatch(
        &state,
        preview_post(
            json!({ "op": "fillet", "object": uuid.to_string(), "edges": [rim], "radius": 2.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body = {body}");
    assert_eq!(
        body["error_code"], "blend_failed",
        "the commit's own typed refusal; body = {body}"
    );
    assert_eq!(
        topology_counts(&state).await,
        before,
        "a refused preview leaves the model as it was"
    );
}

// =====================================================================
// A sketch that stays a sketch (step 2 of the parity build order,
// 2026-12-12; SolidCraft 0.62 study steps 7-12): Finish records the sketch
// as its own self-contained step; a feature built from it copies it and
// says where it came from; editing it re-applies it to every feature built
// from it, as ONE step (Varun: "Copy + update on edit").
// =====================================================================

/// The branch's events, in order, once the recorder has settled.
async fn main_events(state: &AppState) -> Vec<timeline_engine::TimelineEvent> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let mut all = timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .unwrap_or_default();
    all.sort_by_key(|e| e.sequence_number);
    all
}

fn command_and_params(e: &timeline_engine::TimelineEvent) -> (String, Value) {
    match &e.operation {
        timeline_engine::Operation::Generic {
            command_type,
            parameters,
        } => (
            command_type.clone(),
            parameters.get("params").unwrap_or(parameters).clone(),
        ),
        other => (format!("{other:?}"), Value::Null),
    }
}

/// A 10 x 6 rectangle in a fresh sketch; its id.
async fn drawn_rectangle(state: &AppState) -> String {
    let (_, body) = dispatch(state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let (s, b) = dispatch(
        state,
        json_post(
            &format!("/api/csketch/{sk}/rectangle"),
            json!({"x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 6.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    sk
}

fn outer_faces(m: &geometry_engine::primitives::topology_builder::BRepModel) -> usize {
    m.solids
        .iter()
        .map(|(_, s)| {
            m.shells
                .get(s.outer_shell)
                .map(|sh| sh.faces.len())
                .unwrap_or(0)
        })
        .sum()
}

#[tokio::test]
async fn finishing_a_sketch_records_one_self_contained_step_and_builds_nothing() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    let solids_before = state.model.read().await.solids.iter().count();

    let (s, body) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/finish"),
            json!({"plane": "xz", "name": "Sketch1"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let seq = body["sequence"].as_u64().expect("the sketch's step");

    let events = main_events(&state).await;
    let step = events
        .iter()
        .find(|e| e.sequence_number == seq)
        .expect("the step is in the history");
    let (command, p) = command_and_params(step);
    assert_eq!(command, "sketch_create");
    // Self-contained: the frame itself (XZ), the sketch, its profile, a name.
    assert_eq!(p["origin"], json!([0.0, 0.0, 0.0]));
    assert_eq!(p["u_axis"], json!([1.0, 0.0, 0.0]));
    assert_eq!(p["v_axis"], json!([0.0, 0.0, 1.0]));
    assert!(p["source"].is_object(), "the sketch itself: {p}");
    assert_eq!(
        p["regions"].as_array().map(Vec::len),
        Some(1),
        "the rectangle's one profile: {p}"
    );
    assert_eq!(p["name"], "Sketch1");
    assert_eq!(p["csketch_id"], json!(sk));
    // A sketch builds no solid.
    assert_eq!(
        state.model.read().await.solids.iter().count(),
        solids_before
    );
}

#[tokio::test]
async fn a_finished_sketch_is_a_sketch_in_the_history_and_reopens() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    // A recorded drawing step (a rounded rectangle is one), to fold in.
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/rounded-rectangle"),
            json!({"center": [30.0, 3.0], "width": 8.0, "height": 4.0, "radius": 1.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let drawing = main_events(&state)
        .await
        .iter()
        .rev()
        .find(|e| command_and_params(e).0 == "csketch_rounded_rectangle")
        .map(|e| e.sequence_number)
        .expect("the drawing step is recorded");
    let (s, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({"plane": "xz"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let seq = body["sequence"].clone();

    let (_, ch) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    let chapters = ch["chapters"].as_array().cloned().unwrap_or_default();
    let sketch = chapters
        .iter()
        .find(|c| c["kind"] == "sketch")
        .expect("a sketch in the history");
    assert!(
        sketch["events"]
            .as_array()
            .is_some_and(|e| e.contains(&seq)),
        "the finish step is the sketch's: {ch}"
    );
    assert!(
        sketch["events"]
            .as_array()
            .is_some_and(|e| e.contains(&json!(drawing))),
        "its drawing is the sketch's: {ch}"
    );
    assert_eq!(
        chapters.iter().filter(|c| c["kind"] == "sketch").count(),
        1,
        "its drawing folds into it: {ch}"
    );

    let (s, opened) = dispatch(
        &state,
        json_post("/api/timeline/sketch/reopen", json!({ "sequences": [seq] })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{opened}");
    assert_eq!(opened["kind"], "sketch", "{opened}");
    assert_eq!(opened["plane"], json!("xz"), "{opened}");
    let reopened = opened["csketch_id"].as_str().expect("a sketch to edit");
    let (_, snap) = dispatch(&state, json_get(&format!("/api/csketch/{reopened}"))).await;
    assert_eq!(
        snap["rectangles"].as_array().map(Vec::len),
        Some(1),
        "the drawn rectangle: {snap}"
    );
}

#[tokio::test]
async fn a_feature_built_from_a_finished_sketch_records_where_it_came_from() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    let (_, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({})),
    )
    .await;
    let seq = body["sequence"].as_u64().expect("sketch step");
    let (_, opened) = dispatch(
        &state,
        json_post("/api/timeline/sketch/reopen", json!({ "sequences": [seq] })),
    )
    .await;
    let reopened = opened["csketch_id"].as_str().expect("reopened").to_string();

    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{reopened}/extrude"),
            json!({"distance": 4.0, "from_sketch": seq}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let events = main_events(&state).await;
    let extrude = events
        .iter()
        .rev()
        .find(|e| command_and_params(e).0 == "sketch_extrude")
        .expect("the extrude step");
    let (_, p) = command_and_params(extrude);
    assert_eq!(p["from_sketch"], json!(seq), "{p}");
    assert!(
        p["source"].is_object(),
        "the feature keeps its own copy: {p}"
    );

    // `from_sketch` must name a sketch step.
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{reopened}/extrude"),
            json!({"distance": 4.0, "from_sketch": 9999}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
}

#[tokio::test]
async fn editing_a_finished_sketch_reapplies_it_to_every_feature_built_from_it_in_one_step() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    let (_, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({})),
    )
    .await;
    let sketch_seq = body["sequence"].as_u64().expect("sketch step");
    let (_, opened) = dispatch(
        &state,
        json_post(
            "/api/timeline/sketch/reopen",
            json!({ "sequences": [sketch_seq] }),
        ),
    )
    .await;
    let for_feature = opened["csketch_id"].as_str().expect("reopened").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{for_feature}/extrude"),
            json!({"distance": 4.0, "from_sketch": sketch_seq}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    assert_eq!(outer_faces(&*state.model.read().await), 6, "a plain plate");
    let before = main_events(&state).await.len();

    // Edit the SKETCH (not the feature): add a hole, apply.
    let (_, opened) = dispatch(
        &state,
        json_post(
            "/api/timeline/sketch/reopen",
            json!({ "sequences": [sketch_seq] }),
        ),
    )
    .await;
    let edit = opened["csketch_id"].as_str().expect("reopened").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{edit}/circle"),
            json!({"cx": 5.0, "cy": 3.0, "radius": 1.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let edits_before_apply = main_events(&state).await.len();
    let (s, applied) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/resketch",
            json!({ "target_sequence": sketch_seq, "csketch_id": edit }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "resketch: {applied}");
    assert_eq!(applied["status"], "SketchApplied", "{applied}");

    // The feature built from the sketch has its hole now...
    assert_eq!(
        outer_faces(&*state.model.read().await),
        7,
        "the plate follows its sketch"
    );
    // ...and the edit is ONE step: one undo takes it all back.
    let after = main_events(&state).await;
    assert_eq!(after.len(), edits_before_apply + 1, "one appended step");
    let (command, p) = command_and_params(after.last().expect("the edit"));
    assert_eq!(command, "param.resketch");
    assert_eq!(p["target_sequence"], json!(sketch_seq));
    assert_eq!(
        p["also"].as_array().map(Vec::len),
        Some(1),
        "the one feature built from it: {p}"
    );
    assert!(before <= edits_before_apply);
}

#[tokio::test]
async fn extruding_a_finished_sketch_builds_it_records_its_source_and_follows_its_edits() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    let (_, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({"plane": "xz"})),
    )
    .await;
    let sketch_seq = body["sequence"].as_u64().expect("sketch step");

    let (s, b) = dispatch(
        &state,
        json_post(
            "/api/geometry/sketch-extrude",
            json!({"from_sketch": sketch_seq, "distance": 4.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["object"]["objectType"], "extrude");
    assert_eq!(
        outer_faces(&*state.model.read().await),
        6,
        "the 10 x 6 plate"
    );
    let events = main_events(&state).await;
    let extrude = events
        .iter()
        .rev()
        .find(|e| command_and_params(e).0 == "sketch_extrude")
        .expect("one sketch_extrude step");
    let (_, p) = command_and_params(extrude);
    assert_eq!(p["from_sketch"], json!(sketch_seq), "{p}");
    assert!(p["source"].is_object(), "its own copy of the sketch: {p}");
    assert_eq!(
        p["v_axis"],
        json!([0.0, 0.0, 1.0]),
        "built on the sketch's own plane (XZ): {p}"
    );

    // Edit the sketch: the extruded plate follows, in one step.
    let (_, opened) = dispatch(
        &state,
        json_post(
            "/api/timeline/sketch/reopen",
            json!({ "sequences": [sketch_seq] }),
        ),
    )
    .await;
    let edit = opened["csketch_id"].as_str().expect("reopened").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{edit}/circle"),
            json!({"cx": 5.0, "cy": 3.0, "radius": 1.0}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (s, applied) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        json_post(
            "/api/timeline/resketch",
            json!({ "target_sequence": sketch_seq, "csketch_id": edit }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{applied}");
    assert_eq!(
        outer_faces(&*state.model.read().await),
        7,
        "the plate has the sketch's new hole"
    );
}

#[tokio::test]
async fn a_sketch_with_nothing_closed_has_nothing_to_extrude() {
    use geometry_engine::sketch2d::Point2d;
    let state = make_test_state().await;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let a = sketch.add_point(Point2d::new(0.0, 0.0));
    let b = sketch.add_point(Point2d::new(10.0, 0.0));
    sketch.add_line(a, b).expect("a-b");
    // An open line is still a sketch: it is kept...
    let (s, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{}/finish", sid.0), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let seq = body["sequence"].as_u64().expect("sketch step");
    // ...but it has no outline to extrude, and says so.
    let (s, b) = dispatch(
        &state,
        json_post(
            "/api/geometry/sketch-extrude",
            json!({"from_sketch": seq, "distance": 4.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(
        b["error"]
            .as_str()
            .unwrap_or_default()
            .contains("nothing to extrude"),
        "{b}"
    );
    assert_eq!(
        state.model.read().await.solids.iter().count(),
        0,
        "nothing built"
    );
}

/// Varun 2026-12-14: "why is the cylinder extrude showing polygon instead
/// of a cylinder?" -- "the preview of extrusion". The preview tessellated at
/// realtime quality (at most 8 segments a curve): a Ø45 circle previewed as
/// an octagon while OK made a round cylinder. The preview shows what OK
/// makes, so it goes round a circle as finely as the part does.
/// Varun 2026-12-14: "the tree heirarchy needs work" -- every extrude of a
/// sketch was called "Extrude", so two extrudes and their parts read the
/// same. An unnamed extrude is numbered as CAD trees number features.
#[tokio::test]
async fn unnamed_sketch_extrudes_are_numbered() {
    let state = make_test_state().await;
    let mut names = Vec::new();
    for _ in 0..2 {
        let sk = drawn_rectangle(&state).await;
        let (_, fin) = dispatch(
            &state,
            json_post(&format!("/api/csketch/{sk}/finish"), json!({})),
        )
        .await;
        let (s, b) = dispatch(
            &state,
            json_post(
                "/api/geometry/sketch-extrude",
                json!({"from_sketch": fin["sequence"], "distance": 2.0}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let (_, body) = dispatch(&state, json_get("/api/timeline/chapters/main")).await;
    for c in body["chapters"].as_array().cloned().unwrap_or_default() {
        if c["kind"] == "extrude" {
            names.push(c["name"].as_str().unwrap_or_default().to_string());
        }
    }
    assert_eq!(
        names,
        vec!["Extrude 1".to_string(), "Extrude 2".to_string()],
        "{body}"
    );
}

#[tokio::test]
async fn the_preview_of_a_circle_extrude_is_as_round_as_the_part_it_makes() {
    let state = make_test_state().await;
    let (_, body) = dispatch(&state, json_post("/api/csketch", json!({}))).await;
    let sk = body["id"].as_str().expect("sketch id").to_string();
    let (s, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{sk}/circle"),
            json!({"cx": 0.0, "cy": 0.0, "radius": 22.5}),
        ),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let (_, fin) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({})),
    )
    .await;
    let seq = fin["sequence"].as_u64().expect("sketch step");
    let (s, p) = dispatch(
        &state,
        preview_post(json!({"op": "sketch_extrude", "from_sketch": seq, "distance": 30.0})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    // Distinct directions round the axis among the mesh's vertices: an
    // octagon has 8, the part's own mesh about a hundred.
    let v: Vec<f64> = p["mesh"]["vertices"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|x| x.as_f64())
        .collect();
    let mut angles: Vec<i64> = v
        .chunks(3)
        .filter(|c| c[0].hypot(c[1]) > 1.0)
        .map(|c| (c[1].atan2(c[0]) * 1000.0).round() as i64)
        .collect();
    angles.sort_unstable();
    angles.dedup();
    assert!(
        angles.len() >= 48,
        "the preview goes round in {} steps -- a polygon, not a cylinder",
        angles.len()
    );
}

#[tokio::test]
async fn preview_of_a_sketch_extrude_shows_the_body_and_makes_none() {
    let state = make_test_state().await;
    let sk = drawn_rectangle(&state).await;
    let (_, body) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{sk}/finish"), json!({})),
    )
    .await;
    let seq = body["sequence"].as_u64().expect("sketch step");
    let before = topology_counts(&state).await;
    let (s, b) = dispatch(
        &state,
        preview_post(json!({"op": "sketch_extrude", "from_sketch": seq, "distance": 4.0})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["stats"]["solid_count"], 1);
    assert!(
        b["stats"]["triangle_count"].as_u64().unwrap_or(0) >= 12,
        "a plate: {b}"
    );
    assert_eq!(
        topology_counts(&state).await,
        before,
        "the preview builds nothing"
    );
    assert_eq!(
        main_events(&state)
            .await
            .iter()
            .filter(|e| command_and_params(e).0 == "sketch_extrude")
            .count(),
        0,
        "and records nothing"
    );
}

/// Live check 2026-12-14: a finished sketch was in no tree and no view,
/// every history step read "Sketch" (the step's name was null), and the tree
/// had nothing to draw. A sketch finished without a name is numbered as CAD
/// trees number them, the list carries what it draws (the same summary the
/// sketch tool draws), and an undone sketch is not listed -- the list is the
/// part as it is, not every step ever recorded.
#[tokio::test]
async fn a_finished_sketch_is_numbered_listed_with_its_drawing_and_gone_when_undone() {
    let state = make_test_state().await;
    let first = drawn_rectangle(&state).await;
    let (s, a) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{first}/finish"), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{a}");
    assert_eq!(a["name"], "Sketch 1", "{a}");
    let second = drawn_rectangle(&state).await;
    let (_, b) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{second}/finish"), json!({})),
    )
    .await;
    assert_eq!(b["name"], "Sketch 2", "{b}");

    let (s, list) = dispatch(&state, json_get("/api/timeline/sketches")).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let sketches = list["sketches"].as_array().cloned().unwrap_or_default();
    assert_eq!(sketches.len(), 2, "{list}");
    assert_eq!(sketches[0]["name"], "Sketch 1");
    let drawing = &sketches[0]["summary"];
    // `drawn_rectangle` draws one rectangle entity, 10 x 6 at (5, 3).
    let rects = drawing["rectangles"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(rects.len(), 1, "the rectangle it draws: {drawing}");
    assert_eq!(rects[0]["width"], 10.0, "{drawing}");
    assert_eq!(rects[0]["height"], 6.0, "{drawing}");

    let (us, ubody) = dispatch(
        &state,
        json_post(
            "/api/timeline/undo",
            json!({ "session_id": uuid::Uuid::new_v4().to_string() }),
        ),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "undo; body = {ubody}");
    let (_, list) = dispatch(&state, json_get("/api/timeline/sketches")).await;
    let names: Vec<String> = list["sketches"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        names,
        vec!["Sketch 1".to_string()],
        "the undone sketch is gone: {list}"
    );

    // Finished again after the undo, the next sketch does not take the
    // undone one's number twice in a way that clashes with a live sketch.
    let third = drawn_rectangle(&state).await;
    let (_, c) = dispatch(
        &state,
        json_post(&format!("/api/csketch/{third}/finish"), json!({})),
    )
    .await;
    assert_ne!(c["name"], "Sketch 1", "{c}");
}

#[tokio::test]
async fn the_finished_sketches_are_listed_with_what_was_built_from_them() {
    let state = make_test_state().await;
    let first = drawn_rectangle(&state).await;
    let (_, a) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{first}/finish"),
            json!({"name": "Sketch1", "plane": "xz"}),
        ),
    )
    .await;
    let second = drawn_rectangle(&state).await;
    let (_, b) = dispatch(
        &state,
        json_post(
            &format!("/api/csketch/{second}/finish"),
            json!({"name": "Sketch2"}),
        ),
    )
    .await;
    let (s, built) = dispatch(
        &state,
        json_post(
            "/api/geometry/sketch-extrude",
            json!({"from_sketch": a["sequence"], "distance": 2.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{built}");

    let (s, list) = dispatch(&state, json_get("/api/timeline/sketches")).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let sketches = list["sketches"].as_array().cloned().unwrap_or_default();
    assert_eq!(sketches.len(), 2, "{list}");
    assert_eq!(sketches[0]["name"], "Sketch1");
    assert_eq!(sketches[0]["sequence"], a["sequence"]);
    assert_eq!(
        sketches[0]["v_axis"],
        json!([0.0, 0.0, 1.0]),
        "its plane (XZ)"
    );
    assert_eq!(sketches[0]["profiles"], 1);
    assert_eq!(
        sketches[0]["used_by"].as_array().map(Vec::len),
        Some(1),
        "the extrude built from it"
    );
    assert_eq!(sketches[1]["name"], "Sketch2");
    assert_eq!(
        sketches[1]["used_by"],
        json!([]),
        "nothing built from it yet"
    );
    assert_eq!(sketches[1]["sequence"], b["sequence"]);
}

/// A 40 x 40 x 20 plate bored through (r 5) along Z, its bore wall put on a
/// surface that stops 8 short of the wall's own edges (the same cylinder, a
/// two-point polyline revolved about the bore's axis), so no section through
/// it can be decided, registered under a fresh UUID.
/// Returns the UUID, the solid and the wall's face.
async fn seed_plate_with_an_uncuttable_bore(state: &AppState) -> (Uuid, SolidId, u32) {
    use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
    use geometry_engine::primitives::surface::{Cylinder, Surface, SurfaceOfRevolution};
    let mut guard = state.model.write().await;
    let model: &mut BRepModel = &mut guard;
    let solid = |g: GeometryId| match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected solid, got {other:?}"),
    };
    let plate = solid(
        TopologyBuilder::new(model)
            .create_box_3d(40.0, 40.0, 20.0)
            .expect("plate"),
    );
    let bore = solid(
        TopologyBuilder::new(model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -20.0), Vector3::Z, 5.0, 80.0)
            .expect("bore"),
    );
    let part = boolean_operation(
        model,
        plate,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference");
    let walls: Vec<(u32, Cylinder)> = model
        .faces
        .iter()
        .filter_map(|(id, f)| {
            let c = model
                .surfaces
                .get(f.surface_id)?
                .as_any()
                .downcast_ref::<Cylinder>()?;
            Some((id, c.clone()))
        })
        .collect();
    assert_eq!(walls.len(), 1, "fixture: one bore wall");
    let (wall, cyl) = walls[0].clone();
    let foot = cyl.origin + cyl.ref_dir * cyl.radius;
    let middle = foot + cyl.axis * (Point3::ORIGIN - cyl.origin).dot(&cyl.axis);
    let rev = SurfaceOfRevolution::new(
        cyl.origin,
        cyl.axis,
        Box::new(
            geometry_engine::primitives::curve::Polyline::new(vec![
                middle - cyl.axis * 2.0,
                middle + cyl.axis * 2.0,
            ])
            .expect("profile"),
        ),
        std::f64::consts::TAU,
    )
    .expect("revolution");
    let (u, v) = rev
        .closest_point(&middle, geometry_engine::math::Tolerance::default())
        .expect("middle");
    let flip = rev.normal_at(u, v).expect("normal").dot(&cyl.ref_dir) < 0.0;
    let surface = model.surfaces.add(Box::new(rev));
    if let Some(f) = model.faces.get_mut(wall) {
        f.surface_id = surface;
        if flip {
            use geometry_engine::primitives::face::FaceOrientation;
            f.orientation = match f.orientation {
                FaceOrientation::Forward => FaceOrientation::Backward,
                FaceOrientation::Backward => FaceOrientation::Forward,
            };
        }
    }
    drop(guard);
    let uuid = Uuid::new_v4();
    state.register_id_mapping(uuid, part);
    (uuid, part, wall)
}

/// R3 G1b: a section the kernel cannot decide reaches the agent as the
/// kernel's refusal (422 `unsupported`, the faces in `details.faces`). The
/// preview route logged it and returned the other solids' caps, so the
/// bored plate read as a plane that misses it.
#[tokio::test]
async fn section_preview_refuses_a_section_the_kernel_cannot_decide() {
    let state = make_test_state().await;
    let (uuid, _part, wall) = seed_plate_with_an_uncuttable_bore(&state).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/section/preview")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "plane_origin": [0.0, 0.0, 0.0],
                "plane_normal": [1.0, 0.0, 0.0],
                "solids": [uuid.to_string()],
            })
            .to_string(),
        ))
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    let faces = body["details"]["faces"]
        .as_array()
        .unwrap_or_else(|| panic!("the refusal names the faces: {body}"));
    assert!(
        faces.iter().any(|f| f.as_u64() == Some(u64::from(wall))),
        "names the bore wall {wall}: {body}"
    );
}

/// R3 G1b: the agent's section picture of the same part is the kernel's
/// refusal too, not "solid not found" (`render_section` read every refusal
/// as `None`).
#[tokio::test]
async fn part_section_refuses_a_section_the_kernel_cannot_decide() {
    let state = make_test_state().await;
    let (_uuid, part, wall) = seed_plate_with_an_uncuttable_bore(&state).await;
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/agent/parts/{part}/section?px=0&py=0&pz=0&nx=1&ny=0&nz=0"
        ))
        .body(Body::empty())
        .expect("static request must build");
    let (status, body) = dispatch(&state, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body = {body}");
    let faces = body["details"]["faces"]
        .as_array()
        .unwrap_or_else(|| panic!("the refusal names the faces: {body}"));
    assert!(
        faces.iter().any(|f| f.as_u64() == Some(u64::from(wall))),
        "names the bore wall {wall}: {body}"
    );
}

/// A plate and `at.len()` bores of radius 2 through it, over HTTP: the
/// plate's id and the bores'.
async fn plate_and_bores(state: &AppState, at: &[[f64; 2]]) -> (String, Vec<String>) {
    let (s, b) = dispatch(
        state,
        json_post(
            "/api/geometry/box",
            json!({"width": 40.0, "depth": 40.0, "height": 6.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "plate create must 200; body = {b}");
    let plate = b["object"]["id"].as_str().expect("plate id").to_string();
    let mut bores = Vec::new();
    for c in at {
        let (s, b) = dispatch(
            state,
            json_post(
                "/api/geometry/cylinder",
                json!({"center": [c[0], c[1], -20.0], "axis": [0.0, 0.0, 1.0],
                       "radius": 2.0, "height": 40.0}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "bore create must 200; body = {b}");
        bores.push(b["object"]["id"].as_str().expect("bore id").to_string());
    }
    (plate, bores)
}

/// `tools` on the boolean route: every bore cut in one operation, one
/// timeline step, one certificate; the plate keeps its id and the tools are
/// gone.
#[tokio::test]
async fn boolean_of_many_tools_is_one_certified_operation() {
    let state = make_test_state().await;
    let (plate, bores) = plate_and_bores(
        &state,
        &[[-10.0, -10.0], [10.0, -10.0], [0.0, 8.0], [3.0, 8.0]],
    )
    .await;
    let v0 = part_volume_by_uuid(&state, &plate).await;
    let before = state.timeline.read().await.get_stats().total_events;
    let (s, b) = dispatch(
        &state,
        json_post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": plate, "tools": bores}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "many cuts must 200; body = {b}");
    assert_eq!(b["object"]["id"].as_str(), Some(plate.as_str()));
    assert_eq!(b["perception"]["sound"].as_bool(), Some(true), "{b}");
    assert_eq!(b["consumed"], json!(bores));
    let after = state.timeline.read().await.get_stats().total_events;
    assert_eq!(after, before + 1, "one call is one timeline step");
    // The last two overlap: 3 mm apart, 4 mm across.
    let disc = std::f64::consts::PI * 4.0;
    let lens = 8.0 * (3.0_f64 / 4.0).acos() - 1.5 * (16.0_f64 - 9.0).sqrt();
    let want = v0 - 6.0 * (4.0 * disc - lens);
    let v1 = part_volume_by_uuid(&state, &plate).await;
    assert!((v1 - want).abs() < 1e-6, "volume {v1}, want {want}");
    for t in &bores {
        let id = Uuid::parse_str(t).expect("uuid");
        assert!(state.get_local_id(&id).is_none(), "tool {t} still resolves");
    }
}

/// One tool of many that misses is named, and nothing at all is cut; a bad
/// list of tools is refused before the kernel is asked.
#[tokio::test]
async fn boolean_of_many_tools_is_refused_whole() {
    let state = make_test_state().await;
    let (plate, bores) = plate_and_bores(&state, &[[0.0, 0.0], [90.0, 0.0], [9.0, 9.0]]).await;
    let v0 = part_volume_by_uuid(&state, &plate).await;
    let post = |body: serde_json::Value| dispatch(&state, json_post("/api/geometry/boolean", body));
    let (s, b) = post(json!({"operation": "difference", "object_a": plate, "tools": bores})).await;
    assert_ne!(s, StatusCode::OK, "{b}");
    assert_eq!(b["error_code"].as_str(), Some("boolean_disjoint"), "{b}");
    assert_eq!(
        b["details"]["object_b"].as_str(),
        Some(bores[1].as_str()),
        "{b}"
    );
    for body in [
        json!({"operation": "intersection", "object_a": plate, "tools": bores}),
        json!({"operation": "union", "object_a": plate, "tools": []}),
        json!({"operation": "union", "object_a": plate, "tools": ["bore"]}),
        json!({"operation": "union", "object_a": plate, "tools": [bores[0], bores[0]]}),
        json!({"operation": "union", "object_a": plate, "tools": [plate]}),
        json!({"operation": "union", "object_a": plate, "tools": bores, "object_b": bores[0]}),
    ] {
        let (s, b) = post(body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
        assert_eq!(b["error_code"].as_str(), Some("invalid_parameter"), "{b}");
    }
    let v1 = part_volume_by_uuid(&state, &plate).await;
    assert!((v0 - v1).abs() < 1e-9, "a refused cut changed the plate");
    for t in &bores {
        let id = Uuid::parse_str(t).expect("uuid");
        assert!(state.get_local_id(&id).is_some(), "tool {t} is gone");
    }
}
