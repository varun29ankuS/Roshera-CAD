//! Durability Slice 1 — boot-replay integration tests (task #39).
//!
//! These are RED-first: each drives the live router to build geometry, tears
//! down the `AppState`, then boots a NEW state against the SAME file-backed
//! SQLite database — a simulated container restart. Before the durability wire
//! (event-log persistence + `boot_replay`) landed, the rebooted model was
//! empty; these prove the document comes back.
//!
//! Why file-backed SQLite: `sqlite::memory:` is per-connection, so it cannot
//! model a restart (the DB dies with the process). A temp FILE persists across
//! the two `AppState`s exactly as Postgres persists across a real restart.
//!
//! The mutation proof [`mutation_disabling_boot_replay_yields_empty_model`]
//! reboots WITHOUT calling `boot_replay` and asserts the model is empty —
//! pinning that boot-replay is the one thing bringing the geometry back.

#![cfg(test)]

use crate::router_integration_tests::make_test_state_with_database;
use crate::{build_router, durability, AppState};

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use geometry_engine::tessellation::{tessellate_solid, TessellationParams};
use serde_json::{json, Value};
use session_manager::{
    DatabaseConfig, DatabasePersistence, DatabaseType, SqliteDatabase, TimelineEventData,
};
use std::sync::Arc;
use timeline_engine::EventSink;
use tower::ServiceExt;
use uuid::Uuid;

// =====================================================================
// Fixtures
// =====================================================================

pub(crate) type Db = Arc<dyn DatabasePersistence + Send + Sync>;

/// A unique temp path for a file-backed SQLite database (survives across the
/// two `AppState`s that model "before" and "after" a restart). `pub(crate)`
/// (with the sibling helpers below) so `documents_tests.rs` can drive the
/// same "simulated restart" fixture instead of duplicating it.
pub(crate) fn temp_db_path() -> String {
    let mut p = std::env::temp_dir();
    p.push(format!("roshera_durability_{}.db", Uuid::new_v4()));
    // sqlx's SQLite connection string takes the filename verbatim after the
    // scheme; forward slashes work on every platform.
    p.to_string_lossy().replace('\\', "/")
}

/// Copy the document a test seeded at `path` into a fresh database with every
/// step's allocation cursor (the `alloc` facet) removed: the document exactly
/// as a server from before document-stable ids recorded it (spec
/// `2026-12-11-document-stable-ids.md`). Documents, branch records and every
/// event are copied; the copy's path is returned. A seed run today records
/// stamped steps, which replay onto their recorded ids; this is how the
/// legacy guards (a raw reference after another branch ran in the same
/// model) keep a real document to refuse.
pub(crate) async fn as_legacy_document(path: &str) -> String {
    let src = open_db(path).await;
    let legacy_path = temp_db_path();
    let dst = open_db(&legacy_path).await;
    let mut documents: Vec<String> = vec![durability::DURABILITY_SESSION_ID.to_string()];
    for document in src.load_documents().await.expect("documents load") {
        documents.push(document.id.clone());
        dst.save_document(&document).await.expect("document copies");
    }
    documents.sort();
    documents.dedup();
    for document in &documents {
        for branch in src.load_branches(document).await.expect("branches load") {
            dst.save_branch(&branch).await.expect("branch copies");
        }
        for mut row in src
            .load_all_timeline_events(document)
            .await
            .expect("events load")
        {
            if let Some(facets) = row.data["operation"]["parameters"]["facets"].as_object_mut() {
                facets.remove("alloc");
            }
            dst.save_timeline_event(document, &row)
                .await
                .expect("event copies");
        }
    }
    legacy_path
}

/// Open (creating if absent) a file-backed SQLite database and run migrations.
pub(crate) async fn open_db(path: &str) -> Db {
    let cfg = DatabaseConfig {
        db_type: DatabaseType::SQLite,
        url: format!("sqlite://{path}?mode=rwc"),
        max_connections: 4,
        connect_timeout: 5,
        run_migrations: true,
    };
    Arc::new(
        SqliteDatabase::new(&cfg)
            .await
            .expect("file-backed sqlite must initialise"),
    )
}

/// Build an `AppState` whose recorder writes through to `db`. When
/// `run_replay` is true, `boot_replay` restores any persisted document — the
/// production boot path. When false, the state boots blank (the mutation).
pub(crate) async fn build_state(db: Db, run_replay: bool) -> AppState {
    let active_document = Arc::new(tokio::sync::RwLock::new(
        durability::DURABILITY_SESSION_ID.to_string(),
    ));
    let sink: Arc<dyn EventSink> = Arc::new(durability::DatabaseEventSink::new(
        db.clone(),
        active_document.clone(),
    ));
    let state = make_test_state_with_database(db, Some(sink), Some(active_document)).await;
    if run_replay {
        durability::boot_replay(&state).await;
    }
    state
}

pub(crate) async fn dispatch(state: &AppState, request: Request<Body>) -> (StatusCode, Value) {
    let router = build_router(state.clone());
    let response = router
        .oneshot(request)
        .await
        .expect("router must produce a response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body must serialize");
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, body)
}

/// [`dispatch`] as a PERSON SIGNED IN: the request carries a login session's
/// bearer token, and the server requires a credential for it -- so the
/// policy sees a login, not the dev bypass credential (which is nobody's
/// session: a person's value change, part edit and waiver need a login,
/// rules audit B4). The state's shared parts (models, timeline, audit log)
/// are the same; only this request's auth posture differs.
pub(crate) async fn dispatch_signed_in(
    state: &AppState,
    mut request: Request<Body>,
) -> (StatusCode, Value) {
    let mut signed = state.clone();
    signed.auth_posture = crate::auth_middleware::AuthPosture::Required;
    let token = signed
        .session_manager
        .auth_manager()
        .create_token(
            "test-person",
            None,
            vec!["user".to_string()],
            session_manager::PrincipalKind::Human,
        )
        .expect("a test login token mints");
    request.headers_mut().insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {}", token.token)
            .parse()
            .expect("a bearer header parses"),
    );
    dispatch(&signed, request).await
}

pub(crate) fn post(uri: &str, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("request must build")
}

pub(crate) fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("request must build")
}

pub(crate) fn del(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::DELETE)
        .uri(uri)
        .body(Body::empty())
        .expect("request must build")
}

/// `documents_tests.rs` also needs a PATCH builder (rename) — sibling of
/// `post`/`get`/`del` above.
pub(crate) fn patch(uri: &str, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::PATCH)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("request must build")
}

/// Build ONE bored box (box − cylinder) through the router WITHOUT flushing.
/// Returns the boolean result's public uuid. Callers that need the durability
/// barrier flush the recorder themselves after composing the full session.
async fn build_bored_box(state: &AppState, box_edge: f64) {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/box",
            json!({ "width": box_edge, "depth": box_edge, "height": box_edge }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
    let uuid_box = body["object"]["id"]
        .as_str()
        .expect("box response must carry object.id")
        .to_string();

    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/cylinder",
            json!({ "center": [0.0, 0.0, -box_edge], "axis": [0.0, 0.0, 1.0], "radius": 1.5, "height": box_edge * 3.0 }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "cylinder create must succeed; body = {body}"
    );
    let uuid_cyl = body["object"]["id"]
        .as_str()
        .expect("cylinder response must carry object.id")
        .to_string();

    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": uuid_box, "object_b": uuid_cyl }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "boolean difference must succeed; body = {body}"
    );
}

/// A geometry fingerprint that reflects the actual surviving solids without
/// depending on internal store compaction: `(solid_count, total_triangles,
/// total_mesh_vertices)` over every solid's default tessellation. Deterministic
/// (tessellation is), so a faithful replay reproduces it exactly.
async fn geom_fingerprint(state: &AppState) -> (usize, usize, usize) {
    let model = state.model.read().await;
    let params = TessellationParams::default();
    let mut solids = 0usize;
    let mut tris = 0usize;
    let mut verts = 0usize;
    for (_id, solid) in model.solids.iter() {
        solids += 1;
        let mesh = tessellate_solid(solid, &model, &params);
        tris += mesh.triangles.len();
        verts += mesh.vertices.len();
    }
    (solids, tris, verts)
}

/// Drive box + cylinder + boolean-difference through the router, then flush the
/// recorder so every event is durably persisted. Returns the geometry
/// fingerprint of the resulting bored solid.
async fn seed_bored_box(state: &AppState) -> (usize, usize, usize) {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/box",
            json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
    let uuid_box = body["object"]["id"]
        .as_str()
        .expect("box response must carry object.id")
        .to_string();

    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/cylinder",
            json!({ "center": [0.0, 0.0, -5.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 20.0 }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "cylinder create must succeed; body = {body}"
    );
    let uuid_cyl = body["object"]["id"]
        .as_str()
        .expect("cylinder response must carry object.id")
        .to_string();

    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": uuid_box, "object_b": uuid_cyl }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "boolean difference must succeed; body = {body}"
    );

    // Durability barrier: flush guarantees every enqueued event has been
    // applied to the timeline AND persisted (persistence runs inside the drain
    // worker, before it dequeues the Flush sentinel).
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");

    geom_fingerprint(state).await
}

// =====================================================================
// (a) Parts survive a reboot
// =====================================================================

#[tokio::test]
async fn parts_survive_reboot() {
    let path = temp_db_path();

    // ---- Boot 1: build a bored box, capture its fingerprint. ----
    let fp_before = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await; // empty db → boots blank
        let fp = seed_bored_box(&state).await;
        assert_eq!(
            fp.0, 1,
            "the difference must leave exactly one solid; fp = {fp:?}"
        );

        // The event log is on disk.
        let n = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        assert!(n > 0, "events must be persisted before reboot; got {n}");
        fp
    };

    // ---- Boot 2: fresh AppState over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the geometry (solid count + tessellation) must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );

    // uuid addressing works: the restored solid is reachable by its (freshly
    // minted) uuid through the live router. `/api/agent/parts/uuid/{uuid}/mass`
    // resolves the uuid via the rebuilt id-mapping and measures the solid —
    // proving both that the uuid binds and that real geometry came back.
    let uuid = state2
        .uuid_to_local
        .iter()
        .next()
        .map(|e| *e.key())
        .expect("a uuid must be registered for the restored solid");
    let (s, body) = dispatch(&state2, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "GET by uuid must resolve the restored solid after reboot; body = {body}"
    );
    let volume = body["volume"]
        .as_f64()
        .or_else(|| body["volume"]["value"].as_f64());
    assert!(
        volume.map(|v| v > 0.0).unwrap_or(false),
        "the restored bored box must report a positive volume; body = {body}"
    );
}

// =====================================================================
// (b) Timeline history survives a reboot (ids, sequences, kinds)
// =====================================================================

#[tokio::test]
async fn timeline_history_survives_reboot() {
    let path = temp_db_path();

    // Extract (id, sequence_number, operation_type) triples from the history
    // endpoint's JSON array.
    fn triples(body: &Value) -> Vec<(String, u64, String)> {
        body.as_array()
            .expect("history must be a JSON array")
            .iter()
            .map(|e| {
                (
                    e["id"].as_str().unwrap_or_default().to_string(),
                    e["sequence_number"].as_u64().unwrap_or_default(),
                    e["operation_type"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    let history_before = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let _ = seed_bored_box(&state).await;
        let (s, body) = dispatch(&state, get("/api/timeline/history/main")).await;
        assert_eq!(s, StatusCode::OK, "history must return 200; body = {body}");
        let t = triples(&body);
        assert!(
            !t.is_empty(),
            "history must be non-empty after building geometry"
        );
        t
    };

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;
    let (s, body) = dispatch(&state2, get("/api/timeline/history/main")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "history must return 200 after reboot; body = {body}"
    );
    let history_after = triples(&body);

    assert_eq!(
        history_after, history_before,
        "the timeline history (event ids, sequence numbers, kinds) must be byte-identical \
         after a restart; before = {history_before:?}, after = {history_after:?}"
    );
}

// =====================================================================
// (c) Quarantine: an unknown event kind serves the clean prefix, honestly
// =====================================================================

#[tokio::test]
async fn unknown_event_quarantines_and_serves_clean_prefix() {
    let path = temp_db_path();

    // Boot 1: one valid box. The box create yields several clean events
    // (create_box_3d, transform_solid, and a Slice-3 set_name); the exact count
    // is asserted RELATIVE to the total below so it stays robust as the create
    // path evolves.
    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 6.0, "depth": 6.0, "height": 6.0 }),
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

    // Inject an event the kernel cannot replay: a non-dotted, unknown
    // command_type. Built from a real persisted event so the row is
    // structurally valid; only its operation kind is unknown.
    {
        let db = open_db(&path).await;
        let mut events = db
            .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
            .await
            .expect("load persisted events");
        let template = events.pop().expect("at least one persisted box event");
        let max_seq = template.sequence_number;

        let unknown_op = timeline_engine::Operation::Generic {
            command_type: "quarantine_probe_unknown_op".to_string(),
            parameters: json!({}),
        };
        let new_id = Uuid::new_v4().to_string();
        let mut blob = template.data.clone();
        blob["operation"] = serde_json::to_value(&unknown_op).expect("op serializes");
        blob["sequence_number"] = json!(max_seq + 1);
        blob["id"] = json!(new_id);

        let injected = TimelineEventData {
            id: new_id,
            session_id: template.session_id.clone(),
            event_type: "quarantine_probe_unknown_op".to_string(),
            user_id: template.user_id.clone(),
            timestamp: template.timestamp,
            data: blob,
            branch_id: template.branch_id.clone(),
            sequence_number: max_seq + 1,
        };
        db.save_timeline_event(durability::DURABILITY_SESSION_ID, &injected)
            .await
            .expect("inject unknown event");
    }

    // Boot 2: the log now contains an unreplayable tail → quarantine.
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    // The clean prefix (the box) is served.
    {
        let model = state2.model.read().await;
        assert_eq!(
            model.solids.len(),
            1,
            "the clean prefix (the box) must be served; got {} solids",
            model.solids.len()
        );
    }

    // The quarantine state is exposed honestly on the status endpoint.
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );
    assert_eq!(
        body["quarantined"], true,
        "durability status must report the quarantine; body = {body}"
    );
    assert_eq!(
        body["status"]["state"], "quarantined",
        "typed status must be `quarantined`; body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_kind"], "quarantine_probe_unknown_op",
        "the quarantine must NAME the offending event kind; body = {body}"
    );
    // The clean prefix is exactly everything BEFORE the single injected unknown
    // event (asserted relative to the total, not a hardcoded count).
    let served = body["status"]["events_served"]
        .as_u64()
        .expect("events_served");
    let total = body["status"]["events_total"]
        .as_u64()
        .expect("events_total");
    assert_eq!(
        served,
        total - 1,
        "exactly the clean prefix (all but the one injected unknown) must be served; body = {body}"
    );
}

// =====================================================================
// (d) A fresh/empty database boots clean — exactly like today
// =====================================================================

#[tokio::test]
async fn fresh_db_boots_clean() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db, true).await;

    let status = state.durability_status.read().await.clone();
    assert!(
        matches!(status, durability::DurabilityStatus::Empty),
        "a fresh database must boot to the Empty status; got {status:?}"
    );

    {
        let model = state.model.read().await;
        assert_eq!(model.solids.len(), 0, "a fresh boot must have no solids");
    }
    let n = state
        .database
        .get_event_count(durability::DURABILITY_SESSION_ID)
        .await
        .expect("event count must query");
    assert_eq!(n, 0, "a fresh database must have zero events");

    // And it works exactly like today: a fresh create succeeds.
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "a fresh instance must still build geometry; body = {body}"
    );
}

// =====================================================================
// Mutation proof for (a): disabling the boot-replay call empties the model
// =====================================================================

#[tokio::test]
async fn mutation_disabling_boot_replay_yields_empty_model() {
    let path = temp_db_path();

    // Seed the same bored box as (a) and persist it.
    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let fp = seed_bored_box(&state).await;
        assert_eq!(fp.0, 1, "sanity: the seed must build one solid");
    }

    // Reboot WITHOUT boot_replay (the mutation). The event log is on disk, but
    // nothing replays it — so the model must be empty. This is what makes (a) a
    // real test of boot-replay rather than of some incidental state.
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, false).await;

    let model = state2.model.read().await;
    assert_eq!(
        model.solids.len(),
        0,
        "with boot_replay DISABLED the rebooted model MUST be empty (the persisted log is not \
         replayed); got {} solids — if this is non-zero, (a) is not actually exercising replay",
        model.solids.len()
    );
}

// =====================================================================
// Durability Slice 1.1 — the recorded-but-unreplayable `delete_solid` gap
// (task #39.1). Found live one hour after Slice 1 shipped: a mid-session
// `clear_parts` records a `delete_solid` per removed solid; on reboot the
// replay dispatch had no arm for it, so boot QUARANTINED at the first delete
// and served only the clean prefix — every post-delete solid was safe in the
// log but unservable.
// =====================================================================

/// (a) THE LIVE SEQUENCE: build geometry → `clear_parts` (records
/// `delete_solid`) → build MORE geometry → reboot. Before the `delete_solid`
/// replay arm, boot quarantined at the delete and the post-delete geometry
/// never came back. After the fix, the WHOLE log replays: status `active`,
/// `events_replayed == events_total`, and the post-clear solid is restored and
/// addressable.
///
/// Mutation proof: remove the `delete_solid` arm from `dispatch_generic` and
/// this regresses to `quarantined` (first_break_kind = `delete_solid`), the
/// post-clear geometry vanishes, and the two asserts below fail.
#[tokio::test]
async fn clear_parts_midsession_then_rebuild_survives_reboot() {
    let path = temp_db_path();

    let (fp_before, total_events) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;

        // Two parts + a boolean, exactly like the live session's opening.
        build_bored_box(&state, 10.0).await;
        {
            let model = state.model.read().await;
            assert_eq!(
                model.solids.len(),
                1,
                "the first difference must leave exactly one solid"
            );
        }

        // `clear_parts`: DELETE /api/agent/parts — records a `delete_solid` per
        // remaining solid. This is the event that quarantined the tail live.
        let (s, body) = dispatch(&state, del("/api/agent/parts")).await;
        assert_eq!(s, StatusCode::OK, "clear_parts must succeed; body = {body}");
        {
            let model = state.model.read().await;
            assert_eq!(model.solids.len(), 0, "clear_parts must empty the model");
        }

        // Build MORE geometry AFTER the delete — the geometry that was safe in
        // the log but unservable before the fix.
        build_bored_box(&state, 6.0).await;

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let fp = geom_fingerprint(&state).await;
        assert_eq!(
            fp.0, 1,
            "after clear + rebuild exactly one (post-clear) solid must be live; fp = {fp:?}"
        );
        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        assert!(
            total >= 7,
            "the session must have persisted the create/boolean/delete/create/boolean chain; \
             got {total} events"
        );
        (fp, total)
    };

    // ---- Reboot over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    // The WHOLE log replayed — NOT quarantined at the delete.
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );
    assert_eq!(
        body["quarantined"], false,
        "the log must replay cleanly, NOT quarantine at the mid-session delete; body = {body}"
    );
    assert_eq!(
        body["status"]["state"], "active",
        "durability status must be `active` after a clean full replay; body = {body}"
    );
    assert_eq!(
        body["status"]["events_replayed"],
        json!(total_events),
        "every persisted event must be replayed (delete included), not just the clean prefix; \
         body = {body}"
    );

    // The post-clear geometry is back and byte-identical.
    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the post-clear geometry (solid count + tessellation) must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );

    // And it is addressable by a freshly-minted uuid with a positive volume.
    let uuid = state2
        .uuid_to_local
        .iter()
        .next()
        .map(|e| *e.key())
        .expect("a uuid must be registered for the restored post-clear solid");
    let (s, body) = dispatch(&state2, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "GET by uuid must resolve the restored post-clear solid; body = {body}"
    );
    let volume = body["volume"]
        .as_f64()
        .or_else(|| body["volume"]["value"].as_f64());
    assert!(
        volume.map(|v| v > 0.0).unwrap_or(false),
        "the restored post-clear bored box must report a positive volume; body = {body}"
    );
}

/// One-lane collapse §3a — the lane-A durability gap: a branch created
/// through `POST /api/branches` (the only branch-create route that ever
/// worked) must survive a restart. Before the collapse, `branches.rs`
/// never called `durability::persist_branch` — that call lived only in
/// the unreachable lane (`POST /api/timeline/branch/create`, which
/// 500'd for every caller) — so every branch created through the
/// working route existed only in memory and was silently lost on
/// reboot, even though its EVENTS were persisted (orphaned, with no
/// branch record to be rehydrated into).
///
/// Modeled on the boot-restore tests above: boot 1 creates the branch
/// over the live router, boot 2 opens a fresh `AppState` over the SAME
/// db file and must list it, with its identity (id, name), parentage,
/// and fork point intact.
#[tokio::test]
async fn branch_created_via_api_branches_survives_restart() {
    let path = temp_db_path();

    let (branch_id, fork_idx_before) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;

        // Put real events on `main` first so the branch has a non-zero
        // fork point worth checking after the reboot.
        build_bored_box(&state, 8.0).await;
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let (s, body) = dispatch(
            &state,
            post("/api/branches", json!({ "name": "restart-sandbox" })),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "branch create must succeed; body = {body}"
        );
        let id = body["id"]
            .as_str()
            .expect("branch create must return the new id")
            .to_string();
        let fork_idx = body["fork_point"]["event_index"]
            .as_u64()
            .expect("branch create must return the fork point");
        assert!(
            fork_idx > 0,
            "sanity: with events on main the fork point must be non-zero; body = {body}"
        );
        (id, fork_idx)
    };

    // ---- Reboot: fresh AppState over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/branches")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "branch listing after reboot; body = {body}"
    );
    let restored = body
        .as_array()
        .expect("GET /api/branches must return an array")
        .iter()
        .find(|b| b["id"] == branch_id.as_str())
        .cloned();
    let restored = restored.unwrap_or_else(|| {
        panic!(
            "branch {branch_id} (\"restart-sandbox\") must survive the restart — \
             created through the ONLY working create route, it must not be \
             memory-only; listing = {body}"
        )
    });
    assert_eq!(
        restored["name"], "restart-sandbox",
        "the restored branch must keep its name; branch = {restored}"
    );
    assert_eq!(
        restored["fork_point"]["event_index"].as_u64(),
        Some(fork_idx_before),
        "the restored branch must keep its fork point; branch = {restored}"
    );
    // Authorship fidelity: the branch's `created_by` must survive the
    // restart too. The events table preserves each EVENT's author
    // verbatim across reboots; a branch record that comes back as
    // `system` after a reboot heals-away exactly the authorship the
    // one-lane collapse derives from the authenticated principal
    // (`user:dev-insecure` under this fixture's dev-bypass posture).
    assert_eq!(
        restored["author"], "user:dev-insecure",
        "the restored branch must keep its recorded author, not decay to \
         `system` on reboot; branch = {restored}"
    );
}

/// (b) DELETE SEMANTICS: create A (big) and B (small) → delete A → reboot →
/// exactly one solid survives, it is B (its volume, not A's), and exactly one
/// uuid is registered (the deleted A leaves no dangling resolution).
#[tokio::test]
async fn delete_one_of_two_leaves_only_the_survivor_after_reboot() {
    let path = temp_db_path();

    // B is a 4-cube (volume 64); A is a 10-cube (volume 1000) — distinct
    // volumes so the survivor is identifiable after uuids are re-minted.
    let b_volume = 4.0_f64.powi(3);

    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;

        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "box A create must succeed; body = {body}"
        );
        let uuid_a = body["object"]["id"]
            .as_str()
            .expect("box A response must carry object.id")
            .to_string();

        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "box B create must succeed; body = {body}"
        );

        // Delete A specifically.
        let (s, body) = dispatch(&state, del(&format!("/api/geometry/{uuid_a}"))).await;
        assert_eq!(s, StatusCode::OK, "delete of A must succeed; body = {body}");
        {
            let model = state.model.read().await;
            assert_eq!(model.solids.len(), 1, "only B must remain live pre-reboot");
        }

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
    }

    // ---- Reboot. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    // Not quarantined — the delete replays.
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );
    assert_eq!(
        body["quarantined"], false,
        "a `delete_solid` in the log must NOT quarantine the reboot; body = {body}"
    );

    // Exactly one solid, exactly one uuid — the deleted A leaves no residue.
    {
        let model = state2.model.read().await;
        assert_eq!(
            model.solids.len(),
            1,
            "exactly the survivor B must be present after reboot; got {} solids",
            model.solids.len()
        );
    }
    assert_eq!(
        state2.uuid_to_local.len(),
        1,
        "exactly one uuid must resolve after reboot — the deleted A must not resurrect"
    );

    // The survivor is B (volume 64), never A (volume 1000).
    let uuid = state2
        .uuid_to_local
        .iter()
        .next()
        .map(|e| *e.key())
        .expect("a uuid must be registered for the survivor");
    let (s, body) = dispatch(&state2, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "GET by uuid must resolve the survivor; body = {body}"
    );
    let volume = body["volume"]
        .as_f64()
        .or_else(|| body["volume"]["value"].as_f64())
        .expect("survivor must report a volume");
    assert!(
        (volume - b_volume).abs() < 1e-6,
        "the survivor must be B (volume {b_volume}), not the deleted A (volume 1000); got {volume}"
    );
}

// =====================================================================
// Durability Slice 1.2 — replay fidelity for the typed/sampled revolve
// endpoint (task #39.2). Found live on a 45-event boot: the typed
// `profile_segments` revolve recorded only its INTERNAL `revolve_face`
// steps (whose `face_id` names a never-recorded profile face), so boot
// QUARANTINED at `revolve_face` (barrel: "face_id=166 not found") while an
// earlier typed revolve served with NO solid produced — a silent no-op.
// The self-contained `revolve_typed` / `revolve_meridian` events + their
// replay arms rebuild from the recorded profile with zero session-local
// references; the legacy `revolve_face` event now fails loud (dangling)
// instead of serving a phantom.
// =====================================================================

/// The mixed nozzle-style typed profile (line + arc + nurbs, closed after
/// auto-close; axis at r = 0). Mirrors the live `/api/geometry/revolve`
/// `profile_segments` payload that quarantined boot.
fn typed_barrel_segments() -> Value {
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
        {"type": "line", "start": [2.0, 7.0], "end": [0.0, 7.0]}
    ])
}

/// POST a typed `profile_segments` revolve (full 360°) at `axis_origin`;
/// returns the created part's public uuid string.
async fn seed_typed_revolve(state: &AppState, axis_origin: [f64; 3], name: &str) -> String {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/revolve",
            json!({
                "profile_segments": typed_barrel_segments(),
                "axis_origin": axis_origin,
                "segments": 48,
                "name": name,
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "typed profile_segments revolve must succeed; body = {body}"
    );
    body["object"]["id"]
        .as_str()
        .expect("revolve response must carry object.id")
        .to_string()
}

/// (a) A typed `profile_segments` revolve (line + arc + nurbs, axis off-origin)
/// round-trips a reboot: the solid comes back byte-identical, status is
/// `active`, NOT quarantined at `revolve_face`.
///
/// Mutation proof: delete the `revolve_typed` replay arm in
/// `timeline-engine/src/replay.rs` (so the event falls through to `UnknownKind`)
/// and boot regresses to `quarantined` — the `quarantined == false` and
/// `state == "active"` asserts fail and the solid does not come back.
#[tokio::test]
async fn typed_profile_segments_revolve_survives_reboot() {
    let path = temp_db_path();

    let fp_before = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        // Axis off-origin, exactly like the live wheel-barrel revolve.
        let _uuid = seed_typed_revolve(&state, [520.0, 0.0, 0.0], "wheel barrel").await;
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
        let fp = geom_fingerprint(&state).await;
        assert_eq!(
            fp.0, 1,
            "the typed revolve must build exactly one solid; fp = {fp:?}"
        );
        fp
    };

    // ---- Reboot over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );
    assert_eq!(
        body["quarantined"], false,
        "the typed revolve must REPLAY, not quarantine at revolve_face; body = {body}"
    );
    assert_eq!(
        body["status"]["state"], "active",
        "durability status must be `active` after a clean typed-revolve replay; body = {body}"
    );

    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the typed revolved solid (count + tessellation) must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );

    // Addressable by a freshly-minted uuid with a positive volume.
    let uuid = state2
        .uuid_to_local
        .iter()
        .next()
        .map(|e| *e.key())
        .expect("a uuid must be registered for the restored typed revolve");
    let (s, body) = dispatch(&state2, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "GET by uuid must resolve the restored typed revolve; body = {body}"
    );
    let volume = body["volume"]
        .as_f64()
        .or_else(|| body["volume"]["value"].as_f64());
    assert!(
        volume.map(|v| v > 0.0).unwrap_or(false),
        "the restored typed revolve must report a positive volume; body = {body}"
    );
}

/// A thread comes back from a reboot as it was, from the one `helical_sweep`
/// event it records: the kernel's own event inside the route must not be
/// written beside the route's.
#[tokio::test]
async fn a_thread_survives_reboot_from_its_one_sweep() {
    let path = temp_db_path();
    let fp_before = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/revolve",
                json!({
                    "profile": [[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]],
                    "pitch": 1.25, "turns": 2.5, "left_handed": true,
                    "axis_origin": [20.0, 0.0, 5.0],
                    "axis_direction": [0.0, 1.0, 0.0],
                    "name": "ridge",
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
        geom_fingerprint(&state).await
    };
    assert_eq!(fp_before.0, 1);

    let db = open_db(&path).await;
    let state = build_state(db, true).await;
    let (s, body) = dispatch(&state, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    assert_eq!(body["quarantined"], false, "body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    // The sweep and its name, and no step of the sweep's own making.
    assert_eq!(body["status"]["events_replayed"], 2, "body = {body}");
    assert_eq!(geom_fingerprint(&state).await, fp_before);
}

/// (b) THE GALLERY SEQUENCE: create + boolean (plate) → `clear_parts` → typed
/// revolve (nozzle) → drill (cylinder + boolean-difference on the nozzle) →
/// second typed revolve (barrel) → reboot. Every part must come back, the log
/// must replay in FULL (`events_replayed == events_total`, not quarantined), and
/// the post-reboot part count must match pre-reboot. The drill's boolean
/// consuming the revolve output exercises the `revolve_typed` arm's
/// `stamp_outputs` (a downstream op resolving the revolve's recorded solid id).
#[tokio::test]
async fn gallery_typed_revolves_and_drill_survive_reboot() {
    let path = temp_db_path();

    let (fp_before, total_events) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;

        // create + boolean → one injector-plate solid.
        build_bored_box(&state, 10.0).await;
        // clear_parts → records a delete_solid per solid.
        let (s, body) = dispatch(&state, del("/api/agent/parts")).await;
        assert_eq!(s, StatusCode::OK, "clear_parts must succeed; body = {body}");
        {
            let model = state.model.read().await;
            assert_eq!(model.solids.len(), 0, "clear_parts must empty the model");
        }

        // Typed revolve #1 (nozzle) at the origin axis.
        let nozzle = seed_typed_revolve(&state, [0.0, 0.0, 0.0], "nozzle").await;

        // Drill: a cylinder bored through the nozzle centre via boolean
        // difference — the downstream op that must resolve the revolve output.
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/cylinder",
                json!({ "center": [0.0, 0.0, -2.0], "axis": [0.0, 0.0, 1.0], "radius": 1.0, "height": 20.0 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "drill cylinder must succeed; body = {body}"
        );
        let drill = body["object"]["id"]
            .as_str()
            .expect("cylinder object.id")
            .to_string();
        // The drilled nozzle is UNSOUND (kernel certificate: brep_valid,
        // watertight and topology_consistent fail). Since A2 (2026-12-06)
        // the boolean refuses such a result unless the caller acknowledges
        // it — it used to answer 200 and commit the unsound solid. This test
        // is about replaying the gallery history, so it keeps the drill:
        // first pin the refusal, then take the documented escape.
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/boolean",
                json!({ "operation": "difference", "object_a": nozzle, "object_b": drill }),
            ),
        )
        .await;
        assert_eq!(
            (s, body["error_code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("result_invalid")),
            "an unsound drill result must be refused without acknowledge_unsound; body = {body}"
        );
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/boolean",
                json!({
                    "operation": "difference",
                    "object_a": nozzle,
                    "object_b": drill,
                    "acknowledge_unsound": true,
                }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "the acknowledged drill boolean must succeed; body = {body}"
        );

        // Typed revolve #2 (barrel) at an off-origin axis.
        let _barrel = seed_typed_revolve(&state, [520.0, 0.0, 0.0], "wheel barrel").await;

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let fp = geom_fingerprint(&state).await;
        assert_eq!(
            fp.0, 2,
            "pre-reboot: the drilled nozzle + the barrel = two solids; fp = {fp:?}"
        );
        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        (fp, total)
    };

    // ---- Reboot. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "the whole gallery must replay, not quarantine; body = {body}"
    );
    assert_eq!(
        body["status"]["events_replayed"],
        json!(total_events),
        "every persisted event must be replayed (no quarantined tail); body = {body}"
    );

    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "all gallery parts must be back and byte-identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );
    {
        let model = state2.model.read().await;
        assert_eq!(
            model.solids.len(),
            2,
            "post-reboot part count must match pre-reboot (2); got {}",
            model.solids.len()
        );
    }
}

/// (c) ANTI-SILENT-NO-OP PIN: four INDEPENDENT create-class events (box, typed
/// revolve, cylinder, typed revolve) with no booleans/deletes → after reboot
/// there must be exactly four solids. A served create-class event that produced
/// no geometry (the silent no-op the nozzle exhibited) would drop the count.
#[tokio::test]
async fn every_served_create_event_produces_its_solid_after_reboot() {
    let path = temp_db_path();

    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;

        let (s, b) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box; body = {b}");
        let _ = seed_typed_revolve(&state, [0.0, 0.0, 0.0], "nozzle").await;
        let (s, b) = dispatch(
            &state,
            post(
                "/api/geometry/cylinder",
                json!({ "center": [100.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 8.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "cylinder; body = {b}");
        let _ = seed_typed_revolve(&state, [520.0, 0.0, 0.0], "barrel").await;

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let fp = geom_fingerprint(&state).await;
        assert_eq!(
            fp.0, 4,
            "four independent creates must leave four live solids; fp = {fp:?}"
        );
    }

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "no create-class event may quarantine; body = {body}"
    );
    let model = state2.model.read().await;
    assert_eq!(
        model.solids.len(),
        4,
        "ANTI-SILENT-NO-OP: every served create-class event must produce its solid — \
         4 creates in, {} solids out after reboot",
        model.solids.len()
    );
}

/// (e) The sampled `(r,z)`-polyline revolve path (`revolve_meridian`) also
/// round-trips a reboot — the same recording gap, fixed the same way.
#[tokio::test]
async fn sampled_meridian_revolve_survives_reboot() {
    let path = temp_db_path();

    let fp_before = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        // A closed annular meridian (r from 1 to 4) → a revolved tube.
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/revolve",
                json!({
                    "profile": [[1.0, 0.0], [4.0, 0.0], [4.0, 5.0], [1.0, 5.0]],
                    "axis_origin": [0.0, 0.0, 0.0],
                    "axis_direction": [0.0, 0.0, 1.0],
                    "segments": 48,
                    "name": "sampled tube",
                }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "sampled revolve must succeed; body = {body}"
        );
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
        let fp = geom_fingerprint(&state).await;
        assert_eq!(fp.0, 1, "sampled revolve builds one solid; fp = {fp:?}");
        fp
    };

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "the sampled revolve must replay, not quarantine at revolve_face; body = {body}"
    );
    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the sampled revolved solid must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );
}

// =====================================================================
// (f) DURABILITY Slice 3 — unrecorded-mutation closure (#39, spec §2.3)
//
// Rename, colour, and the editable revolve meridian are written to in-memory
// state AFTER (or entirely outside) any recorded event, so a pure-replay boot
// loses them even when the geometry rebuilds perfectly. These are RED-first
// against a boot that only replays geometry: each drives the live endpoint,
// reboots over the same DB file, and asserts the mutation came back.
// =====================================================================

/// Rename a part, reboot, the name persists. Before Slice 3 the rename endpoint
/// (`POST /api/parts/uuid/{uuid}/name`) recorded NO event — it only wrote
/// `Solid::name` in RAM and rebroadcast — so a replay-only boot restored the
/// geometry under the default name. Asserts the durable `set_name` event carries
/// the rename across a restart. The name RIDES the model (`Solid::name`), so it
/// is set during geometry replay, not a boot-side side-channel.
#[tokio::test]
async fn renamed_part_name_survives_reboot() {
    let path = temp_db_path();

    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 6.0, "depth": 6.0, "height": 6.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create; body = {body}");
        let uuid = body["object"]["id"]
            .as_str()
            .expect("box response must carry object.id")
            .to_string();

        let (s, body) = dispatch(
            &state,
            post(
                &format!("/api/parts/uuid/{uuid}/name"),
                json!({ "name": "Crankshaft" }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "rename must succeed; body = {body}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        // Sanity: the live model carries the new name pre-reboot.
        let live = {
            let m = state.model.read().await;
            let names: Vec<Option<String>> = m.solids.iter().map(|(_, s)| s.name.clone()).collect();
            names.into_iter().next().flatten()
        };
        assert_eq!(
            live.as_deref(),
            Some("Crankshaft"),
            "pre-reboot name must be set"
        );
    }

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "a set_name event must NOT quarantine the log; body = {body}"
    );

    let restored = {
        let m = state2.model.read().await;
        let names: Vec<Option<String>> = m.solids.iter().map(|(_, s)| s.name.clone()).collect();
        names.into_iter().next().flatten()
    };
    assert_eq!(
        restored.as_deref(),
        Some("Crankshaft"),
        "the renamed part's name must survive a replay-only boot; got {restored:?}"
    );
}

/// Set a part's colour, reboot, the colour persists. Before Slice 3
/// `set_part_color` only wrote `AppState.solid_colors` (RAM), so a reboot lost
/// it. Colour is a display-registry property (not a B-Rep property), so the
/// durable `set_color` event is a geometry no-op on replay and the colour is
/// re-keyed onto the rebuilt solid by `boot_replay` through the replay id-remap.
#[tokio::test]
async fn part_colour_survives_reboot() {
    let path = temp_db_path();

    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 5.0, "depth": 5.0, "height": 5.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create; body = {body}");

        let sid: u32 = {
            let m = state.model.read().await;
            let ids: Vec<u32> = m.solids.iter().map(|(id, _)| id as u32).collect();
            ids.into_iter().next().expect("one solid")
        };
        let (s, body) = dispatch(
            &state,
            post(
                &format!("/api/agent/parts/{sid}/color"),
                json!({ "r": 200, "g": 30, "b": 40 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "set colour; body = {body}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
    }

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        body["quarantined"], false,
        "a set_color event must NOT quarantine the log; body = {body}"
    );
    assert_eq!(s, StatusCode::OK, "status 200");

    let sid: u32 = {
        let m = state2.model.read().await;
        let ids: Vec<u32> = m.solids.iter().map(|(id, _)| id as u32).collect();
        ids.into_iter().next().expect("one restored solid")
    };
    let (s, body) = dispatch(&state2, get(&format!("/api/agent/parts/{sid}/color"))).await;
    assert_eq!(s, StatusCode::OK, "colour GET; body = {body}");
    assert_eq!(
        body["color"],
        json!([200, 30, 40]),
        "the part colour must survive a replay-only boot; body = {body}"
    );
}

/// A sampled-meridian revolve's editable profile (`AppState.solid_profiles`,
/// the #25 edit→regenerate loop) survives a reboot. The `revolve_meridian` event
/// already carries the profile polyline (Slice 1.2); Slice 3 restores
/// `solid_profiles` from it on boot so `GET /parts/{id}/profile` works after a
/// restart. RED-first: before the boot restore, `solid_profiles` is empty after
/// a reboot even though the geometry rebuilds.
#[tokio::test]
async fn revolve_meridian_profile_survives_reboot() {
    let path = temp_db_path();

    {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/revolve",
                json!({
                    "profile": [[1.0, 0.0], [4.0, 0.0], [4.0, 5.0], [1.0, 5.0]],
                    "axis_origin": [0.0, 0.0, 0.0],
                    "axis_direction": [0.0, 0.0, 1.0],
                    "segments": 48,
                    "name": "tube",
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "revolve; body = {body}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
        assert!(
            !state.solid_profiles.is_empty(),
            "the profile must be stored pre-reboot"
        );
    }

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    assert!(
        !state2.solid_profiles.is_empty(),
        "the editable revolve meridian must be restored on a replay-only boot"
    );
    let restored: Vec<[f64; 2]> = state2
        .solid_profiles
        .iter()
        .next()
        .map(|e| e.value().clone())
        .expect("a restored profile");
    assert_eq!(
        restored.len(),
        4,
        "the 4-point meridian must round-trip; got {restored:?}"
    );
    // The restored profile is keyed to a LIVE solid id (resolved via the replay
    // id-remap), so the edit→regenerate endpoint can find it.
    let live_ids: Vec<u32> = {
        let m = state2.model.read().await;
        m.solids.iter().map(|(id, _)| id as u32).collect()
    };
    let keyed: Vec<u32> = state2.solid_profiles.iter().map(|e| *e.key()).collect();
    assert!(
        keyed.iter().all(|k| live_ids.contains(k)),
        "restored profiles must be keyed to live solids; keyed = {keyed:?}, live = {live_ids:?}"
    );
}

// =====================================================================
// The unrecorded-clone gap: `pattern/circular` and `pattern/linear`.
//
// Measured live 2026-08-09: five documents quarantined in one evening.
// Both pattern endpoints mint each instance with `deep_clone_solid`
// (`main.rs` — linear at the `pattern/linear` handler, circular at
// `pattern/circular`) and then call `transform_solid` on the CLONE.
// `transform_solid` records itself faithfully (`transform.rs`), naming the
// clone as its `solid_id` — but `deep_clone_solid` recorded NOTHING, so the
// solid that event references is not producible by replaying the prior
// recorded events. On boot the `transform_solid` replay arm
// (`timeline-engine/src/replay.rs`) finds no remap entry, falls back to the
// raw recorded id, and the kernel refuses with "Solid not found" → the whole
// post-pattern tail is QUARANTINED (live: 7 of 14 events served).
//
// The fix follows the existing seam rather than inventing a parallel one:
// `deep_clone_solid` now records itself like every other mutating kernel
// entry point, and `dispatch_generic` gained a `deep_clone_solid` arm that
// re-executes the clone and stamps the new id into the replay remap — so the
// subsequent `transform_solid` resolves. No api-server-level composite
// "pattern" event exists; the pattern is just the ops it is made of.
// =====================================================================

/// Seed ONE box through the router and return its public uuid.
async fn seed_pattern_base(state: &AppState) -> String {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/box",
            json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
    body["object"]["id"]
        .as_str()
        .expect("box response must carry object.id")
        .to_string()
}

/// Assert a rebooted state replayed its WHOLE log and rebuilt `expected_solids`
/// solids with geometry identical to `fp_before`. Names the offending kind on
/// failure so a regression reads as a diagnosis rather than a bare count
/// mismatch.
///
/// The fingerprint comparison is what makes this a test of FAITHFUL replay
/// rather than merely NON-QUARANTINED replay: a clone arm that produced the
/// right number of solids but replayed the following transform against the
/// wrong one would still report `active` with the right count.
async fn assert_full_replay(
    state2: &AppState,
    total_events: i64,
    expected_solids: usize,
    fp_before: (usize, usize, usize),
) {
    let (s, body) = dispatch(state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );
    assert_eq!(
        body["quarantined"], false,
        "the pattern log must replay cleanly, NOT quarantine; first_break_kind = {}; body = {body}",
        body["status"]["first_break_kind"]
    );
    assert_eq!(
        body["status"]["state"], "active",
        "durability status must be `active` after a clean full replay; body = {body}"
    );
    assert_eq!(
        body["status"]["events_replayed"],
        json!(total_events),
        "every persisted event must be replayed (the clone included), not just the clean prefix; \
         body = {body}"
    );

    let live = {
        let model = state2.model.read().await;
        model.solids.len()
    };
    assert_eq!(
        live, expected_solids,
        "the rebuilt document must carry the base plus every patterned instance; \
         expected {expected_solids}, got {live}"
    );

    let fp_after = geom_fingerprint(state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the patterned geometry (solid count + tessellation) must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );
}

/// THE LIVE SEQUENCE (circular): create a box → `POST
/// /api/geometry/pattern/circular` with `count: 4` → reboot. The document must
/// replay in FULL and come back with 4 solids (the base plus 3 rotated clones).
///
/// RED against HEAD before the fix: boot reports `quarantined = true` with
/// `first_break_kind = "transform_solid"` — the transform of the first
/// unrecorded clone — and only the pre-pattern prefix is served.
///
/// Mutation proof (RUN 2026-08-10, both tests): renaming the `deep_clone_solid`
/// arm in `dispatch_generic` (`timeline-engine/src/replay.rs`) so the clone
/// falls through to the unknown-kind fallback regressed BOTH tests to
/// `quarantined = true`, `first_break_kind = "deep_clone_solid"`, reason
/// `unknown operation kind: deep_clone_solid`, 2 of 12 events served.
///
/// Not separately run: dropping the `record_operation` call from
/// `deep_clone.rs::deep_clone_solid` — that is the HEAD state these tests were
/// written RED against, and it produced `first_break_kind = "transform_solid"`
/// / `Solid not found`, 2 of 9 events served.
#[tokio::test]
async fn circular_pattern_document_replays_without_quarantine() {
    let path = temp_db_path();

    let (total_events, fp_before) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let base = seed_pattern_base(&state).await;

        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/pattern/circular",
                json!({
                    "object": base,
                    "axis_origin": [0.0, 0.0, 0.0],
                    "axis": [0.0, 0.0, 1.0],
                    "count": 4,
                }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "circular pattern must succeed; body = {body}"
        );
        assert_eq!(
            body["count"], 3,
            "count = 4 must emit 3 clones (the original is instance 0); body = {body}"
        );

        {
            let model = state.model.read().await;
            assert_eq!(
                model.solids.len(),
                4,
                "live: the base plus 3 rotated clones must exist before the reboot"
            );
        }

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        (total, geom_fingerprint(&state).await)
    };

    // ---- Reboot over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;
    assert_full_replay(&state2, total_events, 4, fp_before).await;
}

/// The linear pattern shares the defect by construction — the same
/// `deep_clone_solid` + `transform_solid` pair — so it gets its own test
/// rather than being covered by symmetry with the circular case.
///
/// RED against HEAD before the fix: identical `quarantined = true` /
/// `first_break_kind = "transform_solid"`.
#[tokio::test]
async fn linear_pattern_document_replays_without_quarantine() {
    let path = temp_db_path();

    let (total_events, fp_before) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let base = seed_pattern_base(&state).await;

        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/pattern/linear",
                json!({
                    "object": base,
                    "direction": [1.0, 0.0, 0.0],
                    "spacing": 10.0,
                    "count": 3,
                }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "linear pattern must succeed; body = {body}"
        );
        assert_eq!(
            body["count"], 2,
            "count = 3 must emit 2 clones (the original is instance 0); body = {body}"
        );

        {
            let model = state.model.read().await;
            assert_eq!(
                model.solids.len(),
                3,
                "live: the base plus 2 translated clones must exist before the reboot"
            );
        }

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        (total, geom_fingerprint(&state).await)
    };

    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;
    assert_full_replay(&state2, total_events, 3, fp_before).await;
}

/// A sketch that stays a sketch (2026-12-12): a document holding a finished
/// sketch and a feature built from it boots with no quarantine -- the
/// sketch step changes nothing in the model and the feature carries its own
/// copy -- and the sketch can still be reopened after the reboot.
#[tokio::test]
async fn a_finished_sketch_and_its_feature_replay_without_quarantine() {
    let path = temp_db_path();
    let (total_events, fp_before, sketch_seq) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let (_, body) = dispatch(&state, post("/api/csketch", json!({}))).await;
        let sk = body["id"].as_str().expect("sketch id").to_string();
        let (s, b) = dispatch(
            &state,
            post(
                &format!("/api/csketch/{sk}/rectangle"),
                json!({"x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 6.0}),
            ),
        )
        .await;
        assert!(s.is_success(), "{b}");
        let (s, b) = dispatch(
            &state,
            post(&format!("/api/csketch/{sk}/finish"), json!({"plane": "xz"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let seq = b["sequence"].as_u64().expect("sketch step");
        let (_, opened) = dispatch(
            &state,
            post("/api/timeline/sketch/reopen", json!({ "sequences": [seq] })),
        )
        .await;
        let reopened = opened["csketch_id"].as_str().expect("reopened").to_string();
        let (s, b) = dispatch(
            &state,
            post(
                &format!("/api/csketch/{reopened}/extrude"),
                json!({"distance": 4.0, "plane": "xz", "from_sketch": seq}),
            ),
        )
        .await;
        assert!(s.is_success(), "{b}");
        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");
        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        (total, geom_fingerprint(&state).await, seq)
    };
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;
    assert_full_replay(&state2, total_events, 1, fp_before).await;
    let (s, opened) = dispatch(
        &state2,
        post(
            "/api/timeline/sketch/reopen",
            json!({ "sequences": [sketch_seq] }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "the sketch reopens after the reboot: {opened}"
    );
}

// =====================================================================
// (i) SUPPRESSED-BUILD ROOT-PID PARITY (task #4, measured live 2026-08-09)
//
// THE LIVE SEQUENCE: a lap-joint flange — typed `profile_segments` revolve
// (a disc) → four bolt-hole boolean differences → a single-edge fillet on the
// rim, named by the numeric `EdgeId` the kernel resolved. On reopen the
// document QUARANTINED with `dangling reference in fillet_edges: edge-pid:…
// no longer resolves`, 14 of 15 events served.
//
// Why the revolve is load-bearing (a box/cylinder chain replays clean): the
// `/api/geometry/revolve` handler builds inside a `RecorderSuppressGuard` and
// emits ONE self-contained `revolve_typed` event afterwards. Inside that
// window `records_are_discarded()` is true, so `BRepModel::next_root_seed`
// skipped the event-key reservation and minted the revolve's ROOT solid PID
// from the process-local `__local:{root_counter}` counter — a name replay
// cannot reproduce (replay always seeds `evt:{sequence}`). Every boolean
// result FACE pid derives from that solid pid, and every canonical EDGE pid
// derives from its two neighbour face pids, so the fillet's recorded
// `edge_pids` entry names an identity the replayed model never mints.
//
// Why the booleans are load-bearing: a revolve alone leaves its rim edges
// without PIDs, so the fillet would record `null` and replay would fall back
// to the transient remap. `assign_canonical_edge_pids` (the boolean's
// edge-pid close-out) is what puts a PID on the rim — and therefore what
// makes the divergence reachable.
// =====================================================================

/// The flange meridian: a solid disc, r 0→20, z 0→4, revolved about world Z.
/// Typed analytic segments, so the outer wall is one exact cylinder band.
fn flange_disc_segments() -> Value {
    json!([
        {"type": "line", "start": [0.0, 0.0], "end": [20.0, 0.0]},
        {"type": "line", "start": [20.0, 0.0], "end": [20.0, 4.0]},
        {"type": "line", "start": [20.0, 4.0], "end": [0.0, 4.0]}
    ])
}

/// Typed revolve (the disc) + four through bolt holes cut by boolean
/// difference. Returns the flange's public uuid (operand A's uuid re-points at
/// each boolean result, so it stays valid across all four cuts).
async fn seed_flange_with_bolt_holes(state: &AppState) -> String {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/revolve",
            json!({
                "profile_segments": flange_disc_segments(),
                "axis_origin": [0.0, 0.0, 0.0],
                "segments": 48,
                "name": "lap joint flange",
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "flange revolve must succeed; body = {body}"
    );
    let flange = body["object"]["id"]
        .as_str()
        .expect("revolve response must carry object.id")
        .to_string();

    for (i, [cx, cy]) in [[12.0, 0.0], [-12.0, 0.0], [0.0, 12.0], [0.0, -12.0]]
        .iter()
        .enumerate()
    {
        let (s, body) = dispatch(
            state,
            post(
                "/api/geometry/cylinder",
                json!({
                    "center": [cx, cy, -1.0],
                    "axis": [0.0, 0.0, 1.0],
                    "radius": 2.0,
                    "height": 6.0,
                }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "bolt-hole tool {i} must create; body = {body}"
        );
        let tool = body["object"]["id"]
            .as_str()
            .expect("cylinder response must carry object.id")
            .to_string();

        let (s, body) = dispatch(
            state,
            post(
                "/api/geometry/boolean",
                json!({ "operation": "difference", "object_a": flange, "object_b": tool }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "bolt hole {i} must cut; body = {body}");
    }

    flange
}

/// Every live edge whose BOTH endpoints sit on the flange's top rim
/// (z ≈ 4, r ≈ 20), paired with its persistent id. Returned sorted by edge id
/// so the pick is deterministic.
async fn top_rim_edges(state: &AppState) -> Vec<(u32, Option<String>)> {
    let model = state.model.read().await;
    let mut rim: Vec<(u32, Option<String>)> = Vec::new();
    for (eid, edge) in model.edges.iter() {
        let on_rim = |v| match model.vertices.get_position(v) {
            Some(p) => {
                let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
                (r - 20.0).abs() < 1e-6 && (p[2] - 4.0).abs() < 1e-6
            }
            None => false,
        };
        if on_rim(edge.start_vertex) && on_rim(edge.end_vertex) {
            rim.push((eid, model.edge_pid(eid).map(|p| p.as_u128().to_string())));
        }
    }
    rim.sort_by_key(|&(eid, _)| eid);
    rim
}

/// THE DEFECT: a fillet that names a boolean-minted edge PID, on a document
/// whose base solid was built inside a recorder-suppression window, must still
/// resolve after a reboot.
///
/// RED against HEAD (measured 2026-08-10): `quarantined = true`,
/// `first_break_sequence = 14`, `first_break_kind = "fillet_edges"`, reason
/// `Dangling { entity: "edge-pid:257431992866368497960801706702953204912" }`,
/// `events_served = 14` of `events_total = 15` — the live 2026-08-09 signature,
/// count for count.
///
/// Not vacuous: it asserts the rim actually carries a persistent id before the
/// fillet (without one the fillet records `null` and replay falls back to the
/// transient remap, which cannot dangle), it asserts the PID resolves in the
/// replayed model independently of the quarantine verdict, and it asserts the
/// rebuilt document is geometrically identical, not merely un-quarantined.
///
/// # Mutation proofs (RUN 2026-08-10, separately, one line each)
///
/// * Restore the `!rec.records_are_discarded()` condition in
///   `BRepModel::next_root_seed` (`geometry-engine`, leaving the recorder-bridge
///   sticky reservation in place) → regresses to `Dangling { entity:
///   "edge-pid:257431992866368497960801706702953204912" }`, 14 of 15 served,
///   and the `pid_resolves` assert is the one that fires.
/// * Revert `fillet_edges`' recorded `radius` to `options.radius`
///   (`geometry-engine/src/operations/fillet.rs`) → `pid_resolves` stays TRUE
///   and the break moves to `Failed { reason: "kernel rejected operation
///   fillet_edges: Invalid radius: 5" }` — the recorded radius (the untouched
///   `FilletOptions` default) instead of the 0.5 the call applied.
///
/// Control arm used to isolate the seam (run, then deleted — it duplicated
/// existing bored-box coverage once green): the identical chain with a
/// NON-suppressed base (`/api/geometry/cylinder` instead of the typed revolve)
/// did NOT dangle against HEAD — it bound its edge PID fine and broke only on
/// the radius. Same four bounded-executor boolean clone-swaps in both arms, so
/// the divergence is the suppression window, not transient-id drift.
#[tokio::test]
async fn suppressed_build_fillet_edge_pid_survives_reboot() {
    let path = temp_db_path();

    let (total_events, fp_before, filleted_pid) = {
        let db = open_db(&path).await;
        let state = build_state(db, true).await;
        let flange = seed_flange_with_bolt_holes(&state).await;

        // The rim after four bolt-hole booleans — measured, not assumed.
        let rim = top_rim_edges(&state).await;
        println!("[task#4] top-rim edges after 4 bolt-hole booleans: {rim:?}");
        assert!(
            !rim.is_empty(),
            "the flange must expose at least one top-rim edge to fillet"
        );
        let (rim_edge, rim_pid) = rim[0].clone();
        let rim_pid = rim_pid.expect(
            "the boolean must have minted a canonical PID on the rim edge — without one \
             the fillet records `edge_pids: [null]` and this test cannot exercise \
             PID-binding at all",
        );

        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/fillet",
                json!({ "object": flange, "edges": [rim_edge], "radius": 0.5 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "the rim fillet must succeed live; edge = {rim_edge}, body = {body}"
        );

        state
            .timeline_recorder
            .flush()
            .await
            .expect("recorder flush must succeed");

        let total = state
            .database
            .get_event_count(durability::DURABILITY_SESSION_ID)
            .await
            .expect("event count must query");
        (total, geom_fingerprint(&state).await, rim_pid)
    };

    // ---- Reboot over the SAME db file. ----
    let db2 = open_db(&path).await;
    let state2 = build_state(db2, true).await;

    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "status endpoint must return 200; body = {body}"
    );

    // Diagnosis on failure: does the replayed model know the identity the live
    // fillet recorded? `false` IS the defect — replay minted a different PID
    // for the same edge.
    let pid_resolves = {
        let model = state2.model.read().await;
        filleted_pid
            .parse::<u128>()
            .ok()
            .map(|raw| {
                model
                    .edge_by_pid(geometry_engine::primitives::persistent_id::PersistentId(
                        raw,
                    ))
                    .is_some()
            })
            .unwrap_or(false)
    };

    // The defect's direct oracle, independent of the quarantine verdict: the
    // identity the live fillet recorded must be an identity the replayed model
    // actually minted. Asserted separately so a future regression names WHICH
    // half broke — the PID binding or the rest of the fillet event.
    assert!(
        pid_resolves,
        "the edge PID the live fillet recorded ({filleted_pid}) must resolve in the \
         replayed model — a `false` here is the live/replay root-pid divergence; \
         body = {body}"
    );

    assert_eq!(
        body["quarantined"], false,
        "the flange log must replay cleanly, NOT quarantine at the fillet; \
         recorded edge-pid = {filleted_pid}, resolves after replay = {pid_resolves}; \
         body = {body}"
    );
    assert_eq!(
        body["status"]["state"], "active",
        "durability status must be `active` after a clean replay; body = {body}"
    );
    assert_eq!(
        body["status"]["events_replayed"],
        json!(total_events),
        "every persisted event must be replayed, the fillet included; body = {body}"
    );

    let fp_after = geom_fingerprint(&state2).await;
    assert_eq!(
        fp_after, fp_before,
        "the rebuilt flange (solid count + tessellation) must be identical after reboot; \
         before = {fp_before:?}, after = {fp_after:?}"
    );
}

// =====================================================================
// (j) THE WRITE KEY IS THE REQUEST'S DOCUMENT, NOT THE PROCESS-GLOBAL ONE
//
// RED-first for the durability document-scope defect (diagnosed in
// `.superpowers/sdd/2026-08-13-rl-episode-loop-slice1/durability-seam-diagnosis.md`).
//
// The read side of a recipe is scoped to the caller's document id
// (`handlers::timeline::get_recipe` -> `load_all_timeline_events(&reference)`).
// The write side was scoped to `AppState.active_document` — a process-global
// cell whose ONE writer is `POST /api/documents/{id}/open`. An agent that
// registers a document (`POST /api/documents`, which deliberately does NOT
// activate) and then states it per request via `X-Roshera-Document` had every
// event, checkpoint and branch persisted under whatever document happened to
// be globally active. The read then honestly found zero rows in its OWN
// document — the RL episode loop's `step_count: 0`.
//
// Each test below asserts BOTH directions: the rows land under the bound
// document AND the globally-active document is untouched. The second half is
// what makes these mutation-proof — a fix that wrote to both documents would
// pass the first assertion alone.
// =====================================================================

/// The binding header spelled out on the WIRE, deliberately not
/// `documents::DOCUMENT_HEADER`: these pin the contract a client actually
/// sends, so renaming the constant cannot quietly rename the header out from
/// under the MCP client.
const DOCUMENT_HEADER_WIRE: &str = "x-roshera-document";

/// `post`, bound to one document for the life of the request.
fn post_bound(uri: &str, payload: Value, document: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header(DOCUMENT_HEADER_WIRE, document)
        .body(Body::from(payload.to_string()))
        .expect("request must build")
}

/// Register a document through the live route WITHOUT opening it — exactly
/// what an RL episode does, and the reason the two keys never coincide.
async fn register_unopened_document(state: &AppState, name: &str) -> String {
    let (status, body) = dispatch(state, post("/api/documents", json!({ "name": name }))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "document registration must succeed; body = {body}"
    );
    let id = body["id"]
        .as_str()
        .expect("a registered document must carry an id")
        .to_string();
    assert_eq!(
        *state.active_document.read().await,
        durability::DURABILITY_SESSION_ID,
        "registration must NOT activate — the whole defect depends on this \
         staying the default document"
    );
    id
}

/// THE RED: a kernel op recorded under a request bound to document A must be
/// persisted under document A, retrievable by the read path that scopes to A.
#[tokio::test]
async fn recorded_events_persist_under_the_request_bound_document() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db.clone(), true).await;
    let doc_a = register_unopened_document(&state, "Episode A").await;

    let (s, body) = dispatch(
        &state,
        post_bound(
            "/api/geometry/box",
            json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
            &doc_a,
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "bound box create must succeed; body = {body}"
    );

    // Durability barrier: the drain worker persists before it dequeues the
    // Flush sentinel, so every event is on disk once this returns.
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");

    let in_a = db
        .load_all_timeline_events(&doc_a)
        .await
        .expect("the bound document's log must be readable");
    assert!(
        !in_a.is_empty(),
        "an op recorded under a request bound to {doc_a} must be persisted \
         under {doc_a} — that is the read key `get_recipe` uses, and an empty \
         log here IS the `step_count: 0` defect"
    );

    let in_global = db
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the default document's log must be readable");
    assert!(
        in_global.is_empty(),
        "the globally-active document must be UNTOUCHED by a write bound \
         elsewhere; it received {} event(s), which is the mis-keyed write this \
         test exists to catch",
        in_global.len()
    );
}

/// The same defect, one layer up: a checkpoint created under a bound request
/// must be persisted under the bound document. Without this, `checkpoints: []`
/// persists as a subtler version of the same bug — an episode's very first
/// action is a checkpoint.
#[tokio::test]
async fn checkpoints_persist_under_the_request_bound_document() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db.clone(), true).await;
    let doc_a = register_unopened_document(&state, "Episode A").await;

    let (s, body) = dispatch(
        &state,
        post_bound(
            "/api/timeline/checkpoint",
            json!({
                "name": "bore D20 through the 40 mm plate, centred",
                "skip_verification": true,
            }),
            &doc_a,
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "bound checkpoint create must succeed; body = {body}"
    );

    let in_a = db
        .load_checkpoints(&doc_a)
        .await
        .expect("the bound document's checkpoints must be readable");
    assert_eq!(
        in_a.len(),
        1,
        "a checkpoint declared under a request bound to {doc_a} must be \
         persisted under {doc_a}"
    );
    // 2026-08-15 item 4 (audit S3/S11): read the LITERAL persisted blob, not
    // an in-memory struct — `skip_verification` must be inside the opaque
    // `data` JSON `CheckpointRecord` actually wrote to the durable store, or
    // the "survives a restart" claim in the doc comments is unproven.
    assert_eq!(
        in_a[0].data["skip_verification"],
        json!(true),
        "the escape must be inside the durable blob itself, not merely the \
         in-memory Checkpoint the create request returned; record = {:?}",
        in_a[0].data
    );

    let in_global = db
        .load_checkpoints(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the default document's checkpoints must be readable");
    assert!(
        in_global.is_empty(),
        "the globally-active document must receive NO checkpoint from a \
         request bound elsewhere; it received {}",
        in_global.len()
    );
}

/// And the third write site: a branch record created under a bound request.
/// Keyed identically or a bound document's non-`main` branches cannot be
/// re-established on boot.
#[tokio::test]
async fn branch_records_persist_under_the_request_bound_document() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db.clone(), true).await;
    let doc_a = register_unopened_document(&state, "Episode A").await;

    let (s, body) = dispatch(
        &state,
        post_bound(
            "/api/branches",
            json!({ "name": "thinner web trial" }),
            &doc_a,
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "bound branch create must succeed; body = {body}"
    );

    let in_a = db
        .load_branches(&doc_a)
        .await
        .expect("the bound document's branches must be readable");
    assert_eq!(
        in_a.len(),
        1,
        "a branch forked under a request bound to {doc_a} must be persisted \
         under {doc_a}"
    );

    let in_global = db
        .load_branches(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the default document's branches must be readable");
    assert!(
        in_global.is_empty(),
        "the globally-active document must receive NO branch record from a \
         request bound elsewhere; it received {}",
        in_global.len()
    );
}

/// BACKWARD COMPATIBILITY, pinned: no header -> the process-global document,
/// byte-for-byte the previous behaviour. The viewport, the WebSocket surface,
/// the eval harness and every existing REST client send no such header, so
/// this is the path almost all live traffic still takes. This test PASSES
/// before the fix — it is the additive guarantee, not the RED.
#[tokio::test]
async fn unbound_writes_still_land_in_the_globally_active_document() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db.clone(), true).await;
    let doc_a = register_unopened_document(&state, "Episode A").await;

    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "unbound box create must succeed; body = {body}"
    );
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");

    let in_global = db
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the default document's log must be readable");
    assert!(
        !in_global.is_empty(),
        "with NO binding header the event must land in the globally-active \
         document exactly as it always has"
    );

    let in_a = db
        .load_all_timeline_events(&doc_a)
        .await
        .expect("the registered document's log must be readable");
    assert!(
        in_a.is_empty(),
        "an unbound write must not leak into a merely-registered document; \
         {doc_a} received {} event(s)",
        in_a.len()
    );
}

// =====================================================================
// `acknowledge_unsound` — the escape must survive INSIDE the durable
// event blob (2026-08-15 closeout), the same standard
// `checkpoints_persist_under_the_request_bound_document` holds
// `skip_verification` to: read the LITERAL persisted JSON `data` column a
// `TimelineEventData` row actually wrote, not the in-memory `TimelineEvent`
// the create response echoed. This is the strongest available proof short
// of an actual process restart (same caveat as that test: this harness
// works against the same `db` handle rather than a real boot cycle).
// =====================================================================

/// A mutating call that used `acknowledge_unsound: true` over a verified-
/// unsound base must leave the `roshera.acknowledge_unsound` facet inside
/// the raw persisted event blob — readable back by anyone who later loads
/// this document's event log, including after a restart, not merely by the
/// one process that answered the original request.
///
/// RED before the api-server call sites were wired: `data["operation"]
/// ["parameters"]["facets"]` carried no `roshera.acknowledge_unsound` key
/// at all for the transform event, on any of the persisted rows.
#[tokio::test]
async fn acknowledge_unsound_survives_in_the_raw_persisted_event_blob() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let state = build_state(db.clone(), true).await;

    let (uuid, _solid_id) =
        crate::router_integration_tests::seed_box_with_drifted_construction(&state, 10.0).await;

    let (status, body) = dispatch(
        &state,
        post(
            "/api/geometry/transform",
            json!({
                "object": uuid.to_string(),
                "translation": [0.0, 0.0, 1.0],
                "acknowledge_unsound": true,
            }),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the acknowledged transform must proceed; body = {body}"
    );
    state.timeline_recorder.flush().await.expect(
        "recorder flush must succeed — durability write-through runs \
             on the drain worker, after flush returns every prior op has \
             been both applied AND persisted",
    );

    let events = db
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the default document's log must be readable");
    let stamped: Vec<&TimelineEventData> = events
        .iter()
        .filter(|e| {
            !e.data["operation"]["parameters"]["facets"]["roshera.acknowledge_unsound"].is_null()
        })
        .collect();
    assert_eq!(
        stamped.len(),
        1,
        "exactly one persisted row (the transform_solid event) must carry \
         the facet; persisted rows = {:?}",
        events.iter().map(|e| &e.data).collect::<Vec<_>>()
    );
    assert_eq!(
        stamped[0].data["operation"]["parameters"]["facets"]["roshera.acknowledge_unsound"]
            ["acknowledged"],
        json!(true),
        "the facet inside the RAW persisted blob must read `acknowledged: \
         true` — not merely the in-memory event the create response echoed; \
         record = {:?}",
        stamped[0].data
    );
}

// =====================================================================
// Task 6 — a swallowed persistence failure is a 201 that lies.
//
// `durability::persist_checkpoint` / `persist_branch` returned `()`: a
// `save_checkpoint` / `save_branch` error was `tracing::error!`d and
// dropped, and the handler then answered 201 CREATED with the record's
// id. The record existed in RAM only; the next restart lost it silently,
// and the caller was told the opposite. In a kernel whose thesis is
// "honest refusal over silent wrong answers", that is the defect this
// section pins.
//
// The double below is a REAL `DatabasePersistence` implementation, not a
// mock of production behaviour: it delegates every method to a live
// file-backed SQLite database (so the event log, documents, and the
// recorder's write-through all keep working exactly as in production)
// and fails EXACTLY the two writes under test. That isolation is the
// point — the checkpoint's own events persist fine; only the checkpoint
// record's write fails, which is precisely the production failure mode
// (a store-level error on one insert, not a dead database).
// =====================================================================

/// The store-level failure the double injects. Verbatim in the wire
/// `details.reason`, so a test can prove the handler reported the REAL
/// cause rather than a generic "something went wrong".
const INJECTED_STORE_FAILURE: &str = "injected store failure: disk quota exceeded";

/// A `DatabasePersistence` that delegates everything to a real database
/// except `save_checkpoint` and `save_branch` ([`FailingSaves::wrap`]), or
/// except `discard_redo_tail` ([`FailingSaves::failing_discard`]), which
/// always fail.
struct FailingSaves {
    inner: Db,
    /// `save_checkpoint` / `save_branch` fail.
    fail_saves: bool,
    /// `discard_redo_tail` fails.
    fail_discard: bool,
}

impl FailingSaves {
    fn wrap(inner: Db) -> Arc<Self> {
        Arc::new(Self {
            inner,
            fail_saves: true,
            fail_discard: false,
        })
    }

    fn failing_discard(inner: Db) -> Arc<Self> {
        Arc::new(Self {
            inner,
            fail_saves: false,
            fail_discard: true,
        })
    }

    fn refuse() -> session_manager::SessionError {
        session_manager::SessionError::PersistenceError {
            reason: INJECTED_STORE_FAILURE.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl DatabasePersistence for FailingSaves {
    // ---- The writes under test: fail when configured to ----
    async fn save_checkpoint(
        &self,
        checkpoint: &session_manager::CheckpointRecord,
    ) -> Result<(), session_manager::SessionError> {
        if self.fail_saves {
            return Err(Self::refuse());
        }
        self.inner.save_checkpoint(checkpoint).await
    }
    async fn save_branch(
        &self,
        branch: &session_manager::BranchRecord,
    ) -> Result<(), session_manager::SessionError> {
        if self.fail_saves {
            return Err(Self::refuse());
        }
        self.inner.save_branch(branch).await
    }

    // ---- Everything else: verbatim delegation ----
    async fn save_open_document(&self, id: &str) -> Result<(), session_manager::SessionError> {
        self.inner.save_open_document(id).await
    }
    async fn load_open_document(&self) -> Result<Option<String>, session_manager::SessionError> {
        self.inner.load_open_document().await
    }
    async fn save_session(
        &self,
        session: &session_manager::SessionState,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_session(session).await
    }
    async fn load_session(
        &self,
        session_id: &str,
    ) -> Result<session_manager::SessionState, session_manager::SessionError> {
        self.inner.load_session(session_id).await
    }
    async fn delete_session(&self, session_id: &str) -> Result<(), session_manager::SessionError> {
        self.inner.delete_session(session_id).await
    }
    async fn list_sessions(
        &self,
        user_id: Option<&str>,
    ) -> Result<Vec<session_manager::SessionMetadata>, session_manager::SessionError> {
        self.inner.list_sessions(user_id).await
    }
    async fn save_object(
        &self,
        session_id: &str,
        object: &shared_types::CADObject,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_object(session_id, object).await
    }
    async fn load_object(
        &self,
        session_id: &str,
        object_id: &shared_types::GeometryId,
    ) -> Result<shared_types::CADObject, session_manager::SessionError> {
        self.inner.load_object(session_id, object_id).await
    }
    async fn delete_object(
        &self,
        session_id: &str,
        object_id: &shared_types::GeometryId,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.delete_object(session_id, object_id).await
    }
    async fn list_objects(
        &self,
        session_id: &str,
    ) -> Result<Vec<session_manager::ObjectMetadata>, session_manager::SessionError> {
        self.inner.list_objects(session_id).await
    }
    async fn save_user(
        &self,
        user: &session_manager::UserData,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_user(user).await
    }
    async fn load_user(
        &self,
        user_id: &str,
    ) -> Result<session_manager::UserData, session_manager::SessionError> {
        self.inner.load_user(user_id).await
    }
    async fn load_user_by_email(
        &self,
        email: &str,
    ) -> Result<session_manager::UserData, session_manager::SessionError> {
        self.inner.load_user_by_email(email).await
    }
    async fn has_users(&self) -> Result<bool, session_manager::SessionError> {
        self.inner.has_users().await
    }
    async fn update_user(
        &self,
        user: &session_manager::UserData,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.update_user(user).await
    }
    async fn save_permissions(
        &self,
        session_id: &str,
        permissions: &session_manager::UserPermissions,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_permissions(session_id, permissions).await
    }
    async fn load_permissions(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<session_manager::UserPermissions, session_manager::SessionError> {
        self.inner.load_permissions(session_id, user_id).await
    }
    async fn list_permissions(
        &self,
        session_id: &str,
    ) -> Result<Vec<session_manager::UserPermissions>, session_manager::SessionError> {
        self.inner.list_permissions(session_id).await
    }
    async fn save_token(
        &self,
        token: &session_manager::SessionToken,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_token(token).await
    }
    async fn load_token(
        &self,
        token_id: &str,
    ) -> Result<session_manager::SessionToken, session_manager::SessionError> {
        self.inner.load_token(token_id).await
    }
    async fn delete_token(&self, token_id: &str) -> Result<(), session_manager::SessionError> {
        self.inner.delete_token(token_id).await
    }
    async fn save_api_key(
        &self,
        api_key: &session_manager::ApiKey,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_api_key(api_key).await
    }
    async fn load_api_key(
        &self,
        key_id: &str,
    ) -> Result<session_manager::ApiKey, session_manager::SessionError> {
        self.inner.load_api_key(key_id).await
    }
    async fn delete_api_key(&self, key_id: &str) -> Result<(), session_manager::SessionError> {
        self.inner.delete_api_key(key_id).await
    }
    async fn load_all_api_keys(
        &self,
    ) -> Result<Vec<session_manager::ApiKey>, session_manager::SessionError> {
        self.inner.load_all_api_keys().await
    }
    async fn record_token_revocations(
        &self,
        revocations: &[session_manager::RevokedTokenRecord],
    ) -> Result<Vec<bool>, session_manager::SessionError> {
        self.inner.record_token_revocations(revocations).await
    }
    async fn load_token_revocations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<session_manager::RevokedTokenRecord>, session_manager::SessionError> {
        self.inner.load_token_revocations(now_ms).await
    }
    async fn prune_token_revocations(
        &self,
        now_ms: i64,
    ) -> Result<u64, session_manager::SessionError> {
        self.inner.prune_token_revocations(now_ms).await
    }
    async fn append_audit_entry(
        &self,
        entry: &session_manager::AuditEntryRecord,
    ) -> Result<bool, session_manager::SessionError> {
        self.inner.append_audit_entry(entry).await
    }
    async fn load_audit_entries(
        &self,
        document_id: &str,
    ) -> Result<Vec<session_manager::AuditEntryRecord>, session_manager::SessionError> {
        self.inner.load_audit_entries(document_id).await
    }
    async fn save_timeline_event(
        &self,
        session_id: &str,
        event: &TimelineEventData,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_timeline_event(session_id, event).await
    }
    async fn load_timeline_events(
        &self,
        session_id: &str,
        start: i64,
        end: i64,
    ) -> Result<Vec<TimelineEventData>, session_manager::SessionError> {
        self.inner
            .load_timeline_events(session_id, start, end)
            .await
    }
    async fn get_event_count(
        &self,
        session_id: &str,
    ) -> Result<i64, session_manager::SessionError> {
        self.inner.get_event_count(session_id).await
    }
    async fn load_all_timeline_events(
        &self,
        session_id: &str,
    ) -> Result<Vec<TimelineEventData>, session_manager::SessionError> {
        self.inner.load_all_timeline_events(session_id).await
    }
    async fn load_branches(
        &self,
        session_id: &str,
    ) -> Result<Vec<session_manager::BranchRecord>, session_manager::SessionError> {
        self.inner.load_branches(session_id).await
    }
    // A redo-tail discard is its own transaction, not a `save_branch`: it
    // fails only on a `failing_discard` double.
    async fn discard_redo_tail(
        &self,
        session_id: &str,
        purged_sequences: &[i64],
        branches: &[session_manager::BranchRecord],
        event: &TimelineEventData,
    ) -> Result<(), session_manager::SessionError> {
        if self.fail_discard {
            return Err(Self::refuse());
        }
        self.inner
            .discard_redo_tail(session_id, purged_sequences, branches, event)
            .await
    }
    async fn load_checkpoints(
        &self,
        session_id: &str,
    ) -> Result<Vec<session_manager::CheckpointRecord>, session_manager::SessionError> {
        self.inner.load_checkpoints(session_id).await
    }
    async fn save_blackboard_notebook(
        &self,
        notebook: &session_manager::NotebookRecord,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_blackboard_notebook(notebook).await
    }
    async fn load_blackboard_notebooks(
        &self,
        session_id: &str,
    ) -> Result<Vec<session_manager::NotebookRecord>, session_manager::SessionError> {
        self.inner.load_blackboard_notebooks(session_id).await
    }
    async fn save_document(
        &self,
        document: &session_manager::DocumentRecord,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_document(document).await
    }
    async fn load_documents(
        &self,
    ) -> Result<Vec<session_manager::DocumentRecord>, session_manager::SessionError> {
        self.inner.load_documents().await
    }
    async fn delete_document(&self, id: &str) -> Result<(), session_manager::SessionError> {
        self.inner.delete_document(id).await
    }
    async fn save_import_blob(
        &self,
        blob: &session_manager::ImportBlobRecord,
    ) -> Result<(), session_manager::SessionError> {
        self.inner.save_import_blob(blob).await
    }
    async fn load_import_blob(
        &self,
        session_id: &str,
        sha256: &str,
    ) -> Result<Option<session_manager::ImportBlobRecord>, session_manager::SessionError> {
        self.inner.load_import_blob(session_id, sha256).await
    }
}

/// The stable wire code a swallowed persistence failure must now carry.
/// A literal, not `ErrorCode::…as_str()`: the point of a stable catalog
/// code is that the WIRE string is pinned, and a test that reads the
/// enum back cannot catch a rename of the wire value.
const DURABILITY_PERSIST_FAILED: &str = "durability_persist_failed";

/// Build an `AppState` whose durability writes go through
/// [`FailingSaves`]: the event log persists normally (so the recorder's
/// write-through and any seeded geometry behave exactly as in
/// production), and only `save_checkpoint` / `save_branch` fail.
async fn build_state_with_failing_saves(path: &str) -> AppState {
    let real = open_db(path).await;
    let failing: Db = FailingSaves::wrap(real);
    build_state(failing, true).await
}

/// A `TimelineRecorder` whose drain worker is already dead, so
/// `flush()` cannot complete. Built on a throwaway current-thread
/// runtime that is dropped immediately — the `tokio::spawn`ed worker
/// goes with it, closing the command channel's receiving half. This is a
/// real recorder in a real failure state (the exact state
/// `RecorderError::Unavailable` names), not a stub.
fn dead_recorder(timeline: timeline_engine::SharedTimeline) -> timeline_engine::TimelineRecorder {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("throwaway runtime must build");
        let recorder = rt.block_on(async {
            timeline_engine::TimelineRecorder::new(
                timeline,
                timeline_engine::Author::System,
                timeline_engine::BranchId::main(),
            )
        });
        // Dropping the runtime drops the spawned worker task (it never
        // ran), closing the receiver. Every later `flush()` fails.
        drop(rt);
        recorder
    })
    .join()
    .expect("recorder-construction thread must not panic")
}

/// A checkpoint name that clears `checkpoint_name_refusal` — the 422
/// name-quality floor is a DIFFERENT refusal, and a generic name here
/// would let these tests pass for the wrong reason.
const REAL_INTENT_NAME: &str = "bore pattern 4 x D8 on D60 B.C., through";

/// (i) + (ii) THE DEFECT: `POST /api/timeline/checkpoint` answered 201
/// CREATED after `save_checkpoint` failed, and
/// `GET /api/timeline/checkpoints` then listed a checkpoint that exists
/// nowhere durable. It must be a typed 5xx, and the in-memory insert
/// must be rolled back — both halves of it.
#[tokio::test]
async fn checkpoint_persistence_failure_is_a_typed_5xx_and_leaves_no_record() {
    let path = temp_db_path();
    let state = build_state_with_failing_saves(&path).await;

    // Real events under the checkpoint, persisted through the (working)
    // event-log path — proving the failure under test is the CHECKPOINT
    // write, not a dead database.
    build_bored_box(&state, 10.0).await;
    state
        .timeline_recorder
        .flush()
        .await
        .expect("the event log write-through must still work");

    let (status, body) = dispatch(
        &state,
        post(
            "/api/timeline/checkpoint",
            json!({ "name": REAL_INTENT_NAME }),
        ),
    )
    .await;

    assert!(
        status.is_server_error(),
        "a checkpoint whose durable write FAILED must not be reported as created — \
         expected a 5xx, got {status}; body = {body}"
    );
    assert_eq!(
        body["error_code"], DURABILITY_PERSIST_FAILED,
        "the refusal must carry the stable persistence-failure code; body = {body}"
    );
    assert_eq!(
        body["success"],
        json!(false),
        "every catalog error carries success=false; body = {body}"
    );
    assert!(
        body["error"]
            .as_str()
            .map(|e| e.contains(INJECTED_STORE_FAILURE))
            .unwrap_or(false)
            || body["details"]["reason"]
                .as_str()
                .map(|r| r.contains(INJECTED_STORE_FAILURE))
                .unwrap_or(false),
        "the refusal must name the REAL store failure, not a generic fault; body = {body}"
    );

    // (ii) Rollback, half one: the read surface must not list it.
    let (status, listing) = dispatch(&state, get("/api/timeline/checkpoints")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "listing must serve; body = {listing}"
    );
    let named: Vec<&Value> = listing
        .as_array()
        .expect("checkpoints must be an array")
        .iter()
        .filter(|c| c["name"] == REAL_INTENT_NAME)
        .collect();
    assert!(
        named.is_empty(),
        "a checkpoint whose durable write failed MUST NOT be listed — a phantom \
         record is the 201 lie wearing a different hat; listing = {listing}"
    );

    // (ii) Rollback, half two: the branch's own checkpoint index. The
    // listing above reads only the checkpoint map; a rollback that
    // forgets `branch.metadata.checkpoints` would pass it and still
    // leave the id dangling on the branch.
    let on_branch = {
        let timeline = state.timeline.read().await;
        timeline.get_branch_checkpoints(&timeline_engine::BranchId::main())
    };
    assert!(
        on_branch.is_empty(),
        "the rolled-back checkpoint must leave no id on the branch's checkpoint \
         index either; got {on_branch:?}"
    );
}

/// (iii) The same defect on the branch lane that actually works,
/// `POST /api/branches`: a failed `save_branch` was logged and the
/// handler returned the created branch anyway.
#[tokio::test]
async fn branch_persistence_failure_is_a_typed_5xx_and_leaves_no_branch() {
    let path = temp_db_path();
    let state = build_state_with_failing_saves(&path).await;

    build_bored_box(&state, 8.0).await;
    state
        .timeline_recorder
        .flush()
        .await
        .expect("the event log write-through must still work");

    let before: Vec<String> = {
        let (_, listing) = dispatch(&state, get("/api/branches")).await;
        listing
            .as_array()
            .expect("branches must be an array")
            .iter()
            .map(|b| b["id"].as_str().unwrap_or_default().to_string())
            .collect()
    };

    let (status, body) = dispatch(
        &state,
        post("/api/branches", json!({ "name": "persist-fail-sandbox" })),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a branch whose durable write FAILED must not be reported as created — \
         expected a 5xx, got {status}; body = {body}"
    );
    assert_eq!(
        body["error_code"], DURABILITY_PERSIST_FAILED,
        "the refusal must carry the stable persistence-failure code; body = {body}"
    );

    // Rollback: neither the listing nor the timeline's own branch store
    // may retain it. Matched by NAME — a refusal carries no id.
    let (status, listing) = dispatch(&state, get("/api/branches")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "listing must serve; body = {listing}"
    );
    let rows = listing.as_array().expect("branches must be an array");
    assert!(
        rows.iter().all(|b| b["name"] != "persist-fail-sandbox"),
        "a branch whose durable write failed MUST NOT be listed; listing = {listing}"
    );
    let after: Vec<String> = rows
        .iter()
        .map(|b| b["id"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        after, before,
        "the branch set must be identical to before the failed create"
    );

    // And the per-branch event map must go with it: a `branch_events`
    // entry left behind is a branch `get_branch_events` still answers
    // for while `GET /api/branches` denies it exists.
    let leftover = {
        let timeline = state.timeline.read().await;
        timeline
            .list_branches()
            .into_iter()
            .filter_map(|id| timeline.get_branch(&id))
            .filter(|b| b.name == "persist-fail-sandbox")
            .count()
    };
    assert_eq!(
        leftover, 0,
        "the rolled-back branch must be gone from the timeline's own store too"
    );
}

/// (iv) The flush that makes the checkpoint's event range complete is
/// itself a precondition: `create_checkpoint` discarded its result
/// (`let _ = …flush().await`) while its own comment said the drain is
/// what makes the range complete. A failed drain must be a typed error
/// BEFORE any checkpoint is created — not a checkpoint over a range
/// that silently omits in-flight work.
#[tokio::test]
async fn checkpoint_refuses_when_the_recorder_drain_fails() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let mut state = build_state(db, true).await;

    // Swap in a recorder whose worker is dead. Precondition asserted, so
    // this fixture cannot pass by simply not being in the state it claims.
    state.timeline_recorder = Arc::new(dead_recorder(state.timeline.clone()));
    assert!(
        state.timeline_recorder.flush().await.is_err(),
        "fixture precondition: the swapped recorder's flush must actually fail"
    );

    let (status, body) = dispatch(
        &state,
        post(
            "/api/timeline/checkpoint",
            json!({ "name": REAL_INTENT_NAME }),
        ),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a checkpoint whose drain could not complete must be refused, not created \
         over an incomplete event range — expected a 5xx, got {status}; body = {body}"
    );
    assert_eq!(
        body["error_code"], DURABILITY_PERSIST_FAILED,
        "the drain refusal must carry the same typed code; body = {body}"
    );

    let (status, listing) = dispatch(&state, get("/api/timeline/checkpoints")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "listing must serve; body = {listing}"
    );
    assert!(
        listing
            .as_array()
            .expect("checkpoints must be an array")
            .is_empty(),
        "no checkpoint may exist after a refused drain; listing = {listing}"
    );
}

/// (iii-b) The OTHER branch-create lane, `POST /api/timeline/branch/create`
/// — the one the audit finding actually cited. It carried the same
/// swallowed persist AND could not have reported it: its error type was a
/// bare `StatusCode`, which can hold neither a machine-readable code nor
/// the store's own reason. It now returns `ApiError`, so this asserts the
/// typed refusal on that lane specifically, not just its sibling.
#[tokio::test]
async fn timeline_lane_branch_persistence_failure_is_a_typed_5xx_and_leaves_no_branch() {
    let path = temp_db_path();
    let state = build_state_with_failing_saves(&path).await;

    build_bored_box(&state, 8.0).await;
    state
        .timeline_recorder
        .flush()
        .await
        .expect("the event log write-through must still work");

    let (status, body) = dispatch(
        &state,
        post(
            "/api/timeline/branch/create",
            json!({
                "name": "timeline-lane-persist-fail",
                "purpose": { "type": "Experiment", "hypothesis": "durable branch record" },
            }),
        ),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a branch whose durable write FAILED must not be reported as created on this \
         lane either — expected a 5xx, got {status}; body = {body}"
    );
    assert_eq!(
        body["error_code"], DURABILITY_PERSIST_FAILED,
        "this lane must carry the same stable code as POST /api/branches, not a \
         bodiless 500; body = {body}"
    );

    let (status, listing) = dispatch(&state, get("/api/branches")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "listing must serve; body = {listing}"
    );
    assert!(
        listing
            .as_array()
            .expect("branches must be an array")
            .iter()
            .all(|b| b["name"] != "timeline-lane-persist-fail"),
        "the rolled-back branch must not be listed; listing = {listing}"
    );
    let leftover = {
        let timeline = state.timeline.read().await;
        timeline
            .list_branches()
            .into_iter()
            .filter_map(|id| timeline.get_branch(&id))
            .filter(|b| b.name == "timeline-lane-persist-fail")
            .count()
    };
    assert_eq!(
        leftover, 0,
        "the rolled-back branch must be gone from the timeline's own store too"
    );
}

/// (iv-b) The drain precondition on the branch lane. A branch's FORK POINT
/// is computed against the parent's head, so an undrained recorder forks
/// it off a stale event — and that wrong fork point is then written to
/// durable storage, where no later read can tell it from the truth. A
/// failed drain must therefore refuse before anything is created.
#[tokio::test]
async fn branch_create_refuses_when_the_recorder_drain_fails() {
    let path = temp_db_path();
    let db = open_db(&path).await;
    let mut state = build_state(db, true).await;

    let before = {
        let (_, listing) = dispatch(&state, get("/api/branches")).await;
        listing.as_array().expect("branches must be an array").len()
    };

    state.timeline_recorder = Arc::new(dead_recorder(state.timeline.clone()));
    assert!(
        state.timeline_recorder.flush().await.is_err(),
        "fixture precondition: the swapped recorder's flush must actually fail"
    );

    let (status, body) = dispatch(
        &state,
        post("/api/branches", json!({ "name": "drain-fail-sandbox" })),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a branch whose fork point could not be drained must be refused, not forked \
         off a stale head — expected a 5xx, got {status}; body = {body}"
    );
    assert_eq!(
        body["error_code"], DURABILITY_PERSIST_FAILED,
        "the drain refusal must carry the same typed code; body = {body}"
    );

    let (status, listing) = dispatch(&state, get("/api/branches")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "listing must serve; body = {listing}"
    );
    let rows = listing.as_array().expect("branches must be an array");
    assert!(
        rows.iter().all(|b| b["name"] != "drain-fail-sandbox"),
        "no branch may exist after a refused drain; listing = {listing}"
    );
    assert_eq!(
        rows.len(),
        before,
        "the branch set must be unchanged by a refused create; listing = {listing}"
    );
}

// =====================================================================
// Task 68 — a restart replayed every branch into one model.
//
// Boot loaded `timeline_events` with no branch filter, certified the whole
// log as ONE history and replayed it into the single live model — so a
// cylinder built on a side branch came back on `main`. A branch's history
// (its `branch_events` index) is derived in memory from three rules — the
// fork copies the parent's prefix, a merge inserts the source's events into
// the target, a merge/abandon flips the branch state — and none of them was
// durable: a restored child lost its inherited prefix, merged events went
// back to their source only, and merged/abandoned branches came back
// `Active`. These tests restart over the same SQLite file and check which
// events EACH branch holds and what the live model contains.
// =====================================================================

pub(crate) async fn create_cube(state: &AppState, edge: f64) {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/box",
            json!({ "width": edge, "depth": edge, "height": edge }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
}

/// A cylinder well clear of the cubes, so it never interacts with them.
pub(crate) async fn create_side_cylinder(state: &AppState) {
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/cylinder",
            json!({ "center": [100.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 8.0 }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "cylinder create must succeed; body = {body}"
    );
}

pub(crate) async fn settle(state: &AppState) {
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");
}

pub(crate) async fn fork_from_main(state: &AppState, name: &str) -> timeline_engine::BranchId {
    settle(state).await;
    let (s, body) = dispatch(state, post("/api/branches", json!({ "name": name }))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "branch create must succeed; body = {body}"
    );
    let id = body["id"]
        .as_str()
        .expect("branch create must return the new id");
    timeline_engine::BranchId(Uuid::parse_str(id).expect("branch id must be a uuid"))
}

async fn activate_branch(state: &AppState, branch: &str) {
    settle(state).await;
    let (s, body) = dispatch(
        state,
        post("/api/branches/active", json!({ "branch_id": branch })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "activate must succeed; body = {body}");
}

/// `(sequence_number, event id)` of every event in a branch's history, in
/// sequence order — the branch's `branch_events` index, read directly.
pub(crate) async fn branch_history(
    state: &AppState,
    branch: timeline_engine::BranchId,
) -> Vec<(u64, String)> {
    settle(state).await;
    let timeline = state.timeline.read().await;
    timeline
        .get_branch_events(&branch, None, None)
        .expect("branch must exist")
        .into_iter()
        .map(|e| (e.sequence_number, e.id.to_string()))
        .collect()
}

async fn branch_state(
    state: &AppState,
    branch: timeline_engine::BranchId,
) -> timeline_engine::BranchState {
    let timeline = state.timeline.read().await;
    timeline
        .get_branch(&branch)
        .expect("branch must exist after restart")
        .state
}

async fn assert_timeline_valid(state: &AppState) {
    let timeline = state.timeline.read().await;
    if let Err(e) = timeline.validate() {
        panic!("the restored timeline must satisfy its own invariants: {e}");
    }
}

pub(crate) async fn live_volumes(state: &AppState) -> Vec<f64> {
    let uuids: Vec<Uuid> = state.uuid_to_local.iter().map(|e| *e.key()).collect();
    let mut volumes = Vec::new();
    for uuid in uuids {
        let (s, body) = dispatch(state, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
        assert_eq!(s, StatusCode::OK, "mass must resolve; body = {body}");
        let v = body["volume"]
            .as_f64()
            .or_else(|| body["volume"]["value"].as_f64())
            .expect("mass must carry a volume");
        volumes.push(v);
    }
    volumes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    volumes
}

/// (a) main: cube → fork B → B: cylinder → back on main → restart. The live
/// model is main's: ONE solid, the cube. Main's history is exactly its own;
/// B's history is the inherited cube prefix plus its cylinder.
#[tokio::test]
async fn restart_restores_each_branch_history_and_replays_only_main() {
    let path = temp_db_path();

    let (main_before, side_before, side) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let side = fork_from_main(&state, "side-cylinder").await;
        activate_branch(&state, &side.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        let main_h = branch_history(&state, timeline_engine::BranchId::main()).await;
        let side_h = branch_history(&state, side).await;
        assert!(!main_h.is_empty(), "sanity: main holds the cube's events");
        assert!(
            side_h.len() > main_h.len() && side_h.starts_with(&main_h),
            "sanity: the side branch holds main's cube prefix plus its own cylinder; \
             main = {main_h:?}, side = {side_h:?}"
        );
        (main_h, side_h, side)
    };

    let state2 = build_state(open_db(&path).await, true).await;

    assert_eq!(
        state2.model.read().await.solids.len(),
        1,
        "the live model must be main's history only — the side branch's cylinder \
         must not be replayed into it"
    );
    let volumes = live_volumes(&state2).await;
    assert_eq!(volumes.len(), 1, "one addressable part; got {volumes:?}");
    assert!(
        (volumes[0] - 1000.0).abs() < 1e-6,
        "the one live solid must be main's 10-cube, not the side cylinder; got {volumes:?}"
    );
    assert_eq!(
        branch_history(&state2, timeline_engine::BranchId::main()).await,
        main_before,
        "main's history must be exactly what it held before the restart"
    );
    assert_eq!(
        branch_history(&state2, side).await,
        side_before,
        "the side branch must come back with its inherited prefix AND its own events"
    );
    assert_eq!(
        state2.timeline_recorder.branch_id(),
        timeline_engine::BranchId::main(),
        "the recorder must target the branch the live model was replayed from"
    );
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    assert_eq!(
        body["status"]["events_replayed"],
        json!(main_before.len()),
        "events_replayed counts the live branch's history, not every row; body = {body}"
    );
    assert_eq!(
        body["status"]["events_restored"],
        json!(side_before.len()),
        "every persisted event (main's + the side branch's own) is restored into the \
         timeline; body = {body}"
    );
    assert_timeline_valid(&state2).await;
}

/// (a2) The fork rule is not a boot-time formula: a three-way merge inserts
/// the source's events under their ORIGINAL (older) sequence numbers, so a
/// branch forked from main BEFORE that merge must not "inherit" them after a
/// restart just because their sequence numbers sit below its fork point.
#[tokio::test]
async fn a_branch_forked_before_a_merge_does_not_inherit_the_merged_events_after_restart() {
    let path = temp_db_path();

    let (main_before, late_before, explore) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let explore = fork_from_main(&state, "explore-c").await;
        activate_branch(&state, &explore.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        create_cube(&state, 4.0).await;
        let late = fork_from_main(&state, "late-b").await;
        let late_h = branch_history(&state, late).await;

        let (s, body) = dispatch(
            &state,
            post(
                &format!("/api/branches/{explore}/merge"),
                json!({ "strategy": "three-way" }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "three-way merge must apply; body = {body}"
        );
        assert_eq!(body["success"], true, "clean merge expected; body = {body}");

        let main_h = branch_history(&state, timeline_engine::BranchId::main()).await;
        let explore_h = branch_history(&state, explore).await;
        let explore_only: Vec<&(u64, String)> =
            explore_h.iter().filter(|e| !late_h.contains(e)).collect();
        assert!(
            !explore_only.is_empty() && explore_only.iter().all(|e| main_h.contains(e)),
            "sanity: main now holds the explore branch's cylinder events"
        );
        let fork_seq = late_h.last().map(|e| e.0).unwrap_or(0);
        assert!(
            explore_only.iter().all(|e| e.0 < fork_seq),
            "sanity: the merged events sit BELOW the late branch's fork point — the case \
             a boot-time `parent entries <= fork` rule gets wrong"
        );
        (main_h, late_h, explore)
    };

    let state2 = build_state(open_db(&path).await, true).await;
    let late = {
        let timeline = state2.timeline.read().await;
        timeline
            .get_all_branches()
            .into_iter()
            .find(|b| b.name == "late-b")
            .map(|b| b.id)
            .expect("the late branch must be restored")
    };
    assert_eq!(
        branch_history(&state2, late).await,
        late_before,
        "a branch forked before the merge must come back WITHOUT the merged events"
    );
    assert_eq!(
        branch_history(&state2, timeline_engine::BranchId::main()).await,
        main_before,
        "main must come back WITH the merged events"
    );
    assert!(
        matches!(
            branch_state(&state2, explore).await,
            timeline_engine::BranchState::Merged { into, .. } if into == timeline_engine::BranchId::main()
        ),
        "the merged branch must come back Merged into main"
    );
    assert_eq!(
        state2.model.read().await.solids.len(),
        3,
        "main's live model: the 10-cube, the merged cylinder, the 4-cube"
    );
    assert_timeline_valid(&state2).await;
}

/// (b) B fast-forward merged into main → restart → main's history holds the
/// merged events, the live model has both solids, and B is `Merged`.
#[tokio::test]
async fn merged_branch_and_its_merged_events_survive_restart() {
    let path = temp_db_path();

    let (main_before, side) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let side = fork_from_main(&state, "ff-side").await;
        activate_branch(&state, &side.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        let (s, body) = dispatch(
            &state,
            post(&format!("/api/branches/{side}/merge"), json!({})),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "fast-forward merge must apply; body = {body}"
        );
        assert_eq!(body["success"], true, "body = {body}");
        let main_h = branch_history(&state, timeline_engine::BranchId::main()).await;
        assert_eq!(
            main_h,
            branch_history(&state, side).await,
            "sanity: after a fast-forward main holds exactly the side branch's history"
        );
        (main_h, side)
    };

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        branch_history(&state2, timeline_engine::BranchId::main()).await,
        main_before,
        "main's history must keep the merged-in events across a restart"
    );
    assert!(
        matches!(
            branch_state(&state2, side).await,
            timeline_engine::BranchState::Merged { into, .. } if into == timeline_engine::BranchId::main()
        ),
        "the merged branch must come back Merged into main, not Active"
    );
    assert_eq!(
        state2.model.read().await.solids.len(),
        2,
        "main's live model holds the cube and the merged cylinder"
    );
    assert_timeline_valid(&state2).await;
}

/// (c) An abandoned branch restores `Abandoned`, with its reason.
#[tokio::test]
async fn abandoned_branch_survives_restart_abandoned() {
    let path = temp_db_path();

    let side = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let side = fork_from_main(&state, "doomed").await;
        let (s, body) = dispatch(&state, del(&format!("/api/branches/{side}"))).await;
        assert_eq!(
            s,
            StatusCode::OK,
            "abandon must succeed (200 with where recording now goes); body = {body}"
        );
        side
    };

    let state2 = build_state(open_db(&path).await, true).await;
    match branch_state(&state2, side).await {
        timeline_engine::BranchState::Abandoned { reason } => assert_eq!(
            reason, "abandoned via DELETE /api/branches",
            "the abandon reason must round-trip"
        ),
        other => panic!("the abandoned branch must come back Abandoned; got {other:?}"),
    }
    assert_timeline_valid(&state2).await;
}

/// Seed: cube on main, fork B, cylinder on B, back to main. Returns B and
/// main's pre-restart history.
async fn seed_main_and_side(path: &str) -> (timeline_engine::BranchId, Vec<(u64, String)>) {
    let state = build_state(open_db(path).await, true).await;
    create_cube(&state, 10.0).await;
    let side = fork_from_main(&state, "side").await;
    activate_branch(&state, &side.to_string()).await;
    create_side_cylinder(&state).await;
    activate_branch(&state, "main").await;
    let main_h = branch_history(&state, timeline_engine::BranchId::main()).await;
    (side, main_h)
}

/// The highest-sequence persisted row — the side branch's last cylinder event.
async fn last_row_of(path: &str, branch: timeline_engine::BranchId) -> TimelineEventData {
    let db = open_db(path).await;
    let mut rows = db
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("load persisted events");
    let last = rows.pop().expect("persisted rows");
    assert_eq!(
        last.branch_id.as_deref(),
        Some(branch.to_string().as_str()),
        "fixture precondition: the last persisted row is the side branch's"
    );
    last
}

/// (d) A side-branch event the kernel cannot replay does NOT quarantine
/// main: main's history was never going to replay it.
#[tokio::test]
async fn side_branch_unreplayable_event_does_not_quarantine_main() {
    let path = temp_db_path();
    let (side, main_before) = seed_main_and_side(&path).await;

    let injected_id = {
        let template = last_row_of(&path, side).await;
        let seq = template.sequence_number + 1;
        let new_id = Uuid::new_v4().to_string();
        let mut blob = template.data.clone();
        blob["operation"] = serde_json::to_value(timeline_engine::Operation::Generic {
            command_type: "quarantine_probe_unknown_op".to_string(),
            parameters: json!({}),
        })
        .expect("op serializes");
        blob["sequence_number"] = json!(seq);
        blob["id"] = json!(new_id);
        let injected = TimelineEventData {
            id: new_id.clone(),
            session_id: template.session_id.clone(),
            event_type: "quarantine_probe_unknown_op".to_string(),
            user_id: template.user_id.clone(),
            timestamp: template.timestamp,
            data: blob,
            branch_id: template.branch_id.clone(),
            sequence_number: seq,
        };
        open_db(&path)
            .await
            .save_timeline_event(durability::DURABILITY_SESSION_ID, &injected)
            .await
            .expect("inject unknown side-branch event");
        new_id
    };

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "an event on a side branch must not quarantine main; body = {body}"
    );
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    assert_eq!(
        state2.model.read().await.solids.len(),
        1,
        "main's cube only"
    );
    assert_eq!(
        branch_history(&state2, timeline_engine::BranchId::main()).await,
        main_before,
        "main's history is untouched by the side branch's unreplayable event"
    );
    assert!(
        branch_history(&state2, side)
            .await
            .iter()
            .any(|(_, id)| *id == injected_id),
        "the side branch keeps its own (unreplayed) event in its history"
    );
}

/// (d2) A CORRUPT row on a side branch is not a main quarantine either — but
/// it is not a silent drop: it is reported as a typed fault naming the branch
/// and the sequence.
#[tokio::test]
async fn side_branch_corrupt_row_is_a_typed_fault_not_a_main_quarantine() {
    let path = temp_db_path();
    let (side, main_before) = seed_main_and_side(&path).await;

    let seq = {
        let template = last_row_of(&path, side).await;
        let seq = template.sequence_number + 1;
        let corrupt = TimelineEventData {
            id: Uuid::new_v4().to_string(),
            session_id: template.session_id.clone(),
            event_type: "corrupt".to_string(),
            user_id: template.user_id.clone(),
            timestamp: template.timestamp,
            data: json!({ "not": "a timeline event" }),
            branch_id: template.branch_id.clone(),
            sequence_number: seq,
        };
        open_db(&path)
            .await
            .save_timeline_event(durability::DURABILITY_SESSION_ID, &corrupt)
            .await
            .expect("inject corrupt side-branch row");
        seq
    };

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], false,
        "a corrupt side-branch row must not quarantine main; body = {body}"
    );
    let faults = body["status"]["branch_faults"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        faults
            .iter()
            .any(|f| f["branch_id"] == side.to_string().as_str()
                && f["sequence"] == json!(seq)
                && f["kind"] == "corrupt_event_row"),
        "the corrupt row must be reported as a typed fault on its branch; body = {body}"
    );
    for f in &faults {
        let reason = f["reason"].as_str().unwrap_or_default();
        assert!(
            !reason.is_empty(),
            "every fault names its reason; fault = {f}"
        );
        assert!(
            !reason.contains("  "),
            "no run of spaces in a reason; fault = {f}"
        );
    }
    assert_eq!(
        branch_history(&state2, timeline_engine::BranchId::main()).await,
        main_before
    );
}

/// Rewrite a branch's durable row into the pre-Task-68 shape: `created_by`
/// only — no state, no inherited index, no merge membership.
async fn rewrite_as_legacy_row(path: &str, branch: timeline_engine::BranchId) {
    let db = open_db(path).await;
    let mut rows = db
        .load_branches(durability::DURABILITY_SESSION_ID)
        .await
        .expect("load branch rows");
    let mut row = rows
        .drain(..)
        .find(|r| r.branch_id == branch.to_string())
        .expect("the branch row");
    row.data = json!({ "created_by": row.data["created_by"].clone() });
    db.save_branch(&row).await.expect("rewrite as a legacy row");
}

/// Old rows (written before branch state/membership were persisted) carry
/// only `created_by`: they restore `Active` and rebuild the inherited prefix
/// with the fork rule over the parent's history.
#[tokio::test]
async fn legacy_branch_row_restores_active_with_the_fork_rule_prefix() {
    let path = temp_db_path();

    let (side, side_before) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let side = fork_from_main(&state, "legacy").await;
        activate_branch(&state, &side.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        (side, branch_history(&state, side).await)
    };

    rewrite_as_legacy_row(&path, side).await;

    let state2 = build_state(open_db(&path).await, true).await;
    assert!(
        matches!(
            branch_state(&state2, side).await,
            timeline_engine::BranchState::Active
        ),
        "a legacy row carries no state: it restores Active, as before"
    );
    assert_eq!(
        branch_history(&state2, side).await,
        side_before,
        "a legacy row's history is the parent prefix (fork rule) plus its own events"
    );
    assert_timeline_valid(&state2).await;
}

/// The fork rule for a legacy row must not count merges persisted AFTER the
/// upgrade. A legacy branch B forked from main; a still-active branch C
/// holds an event whose sequence sits below B's fork point; after the
/// upgrade C is merged into main. That merge inserts C's event into main
/// under its original sequence — so a fork rule over main's FULL history
/// would hand it to B on the next boot, although B never had it.
#[tokio::test]
async fn legacy_branch_does_not_inherit_a_merge_persisted_after_the_upgrade() {
    let path = temp_db_path();

    // Boot 1: C (with a cylinder) and main (with a second cube) diverge; B
    // forks from main after both. B's row is then made a legacy row.
    let (explore, late, late_before) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let explore = fork_from_main(&state, "explore-c").await;
        activate_branch(&state, &explore.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        create_cube(&state, 4.0).await;
        let late = fork_from_main(&state, "legacy-late").await;
        let late_h = branch_history(&state, late).await;
        (explore, late, late_h)
    };
    rewrite_as_legacy_row(&path, late).await;

    // Boot 2 (after the "upgrade"): merge C into main. This persists the
    // merge's membership on C's row.
    {
        let state = build_state(open_db(&path).await, true).await;
        assert_eq!(
            branch_history(&state, late).await,
            late_before,
            "sanity: before any persisted merge the fork rule restores B exactly"
        );
        let (s, body) = dispatch(
            &state,
            post(
                &format!("/api/branches/{explore}/merge"),
                json!({ "strategy": "three-way" }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "three-way merge must apply; body = {body}"
        );
        assert_eq!(body["success"], true, "clean merge expected; body = {body}");
        let explore_only: Vec<(u64, String)> = branch_history(&state, explore)
            .await
            .into_iter()
            .filter(|e| !late_before.contains(e))
            .collect();
        let fork_seq = late_before.last().map(|e| e.0).unwrap_or(0);
        assert!(
            !explore_only.is_empty() && explore_only.iter().all(|e| e.0 < fork_seq),
            "sanity: the merged events sit below B's fork point"
        );
    }

    // Boot 3: B's history is still exactly what it held.
    let state3 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        branch_history(&state3, late).await,
        late_before,
        "a legacy branch must not inherit events merged into its parent after it forked"
    );
    assert_timeline_valid(&state3).await;
}

/// Task 6 discipline on the merge lane: a merge whose durable write fails is
/// a typed 5xx and the in-memory merge is ROLLED BACK — main's history is
/// untouched and the source is Active again — and nothing reaches the store.
#[tokio::test]
async fn merge_persistence_failure_is_a_typed_5xx_and_rolls_the_merge_back() {
    let path = temp_db_path();
    let (side, main_before) = seed_main_and_side(&path).await;

    {
        let state = build_state_with_failing_saves(&path).await;
        let (status, body) = dispatch(
            &state,
            post(&format!("/api/branches/{side}/merge"), json!({})),
        )
        .await;
        assert!(
            status.is_server_error(),
            "a merge whose durable write FAILED must not be reported as applied — \
             expected a 5xx, got {status}; body = {body}"
        );
        assert_eq!(
            body["error_code"], DURABILITY_PERSIST_FAILED,
            "body = {body}"
        );
        assert!(
            body["details"]["reason"]
                .as_str()
                .map(|r| r.contains(INJECTED_STORE_FAILURE))
                .unwrap_or(false),
            "the refusal must name the real store failure; body = {body}"
        );
        assert_eq!(
            branch_history(&state, timeline_engine::BranchId::main()).await,
            main_before,
            "the rolled-back merge must leave main's history exactly as it was"
        );
        assert!(
            matches!(
                branch_state(&state, side).await,
                timeline_engine::BranchState::Active
            ),
            "the rolled-back merge must leave the source Active"
        );
        assert_timeline_valid(&state).await;
    }

    let state3 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        branch_history(&state3, timeline_engine::BranchId::main()).await,
        main_before
    );
    assert!(matches!(
        branch_state(&state3, side).await,
        timeline_engine::BranchState::Active
    ));
}

/// Task 6 discipline on the abandon lane.
#[tokio::test]
async fn abandon_persistence_failure_is_a_typed_5xx_and_leaves_the_branch_active() {
    let path = temp_db_path();
    let (side, _) = seed_main_and_side(&path).await;

    {
        let state = build_state_with_failing_saves(&path).await;
        let (status, body) = dispatch(&state, del(&format!("/api/branches/{side}"))).await;
        assert!(
            status.is_server_error(),
            "an abandon whose durable write FAILED must not answer 204 — got {status}; \
             body = {body}"
        );
        assert_eq!(
            body["error_code"], DURABILITY_PERSIST_FAILED,
            "body = {body}"
        );
        assert!(
            matches!(
                branch_state(&state, side).await,
                timeline_engine::BranchState::Active
            ),
            "the rolled-back abandon must leave the branch Active"
        );
    }

    let state3 = build_state(open_db(&path).await, true).await;
    assert!(matches!(
        branch_state(&state3, side).await,
        timeline_engine::BranchState::Active
    ));
}

// =====================================================================
// Task 68 round 1 — the id-space guard, the inherited index, and the
// per-branch history disclosure.
// =====================================================================

/// The id of a live solid's +Z planar face, read off the exact B-Rep.
pub(crate) async fn top_face_of(state: &AppState, solid_id: u32) -> u32 {
    let model = state.model.read().await;
    let solid = model.solids.get(solid_id).expect("solid must exist");
    let shell = model.shells.get(solid.outer_shell).expect("outer shell");
    for &face_id in &shell.faces {
        let face = model.faces.get(face_id).expect("face");
        let surface = model.surfaces.get(face.surface_id).expect("surface");
        if let Ok(n) = surface.normal_at(0.5, 0.5) {
            if (n.z - 1.0).abs() < 1e-9 && n.x.abs() < 1e-9 && n.y.abs() < 1e-9 {
                return face_id;
            }
        }
    }
    panic!("solid {solid_id} has no +Z face");
}

/// main: 10-cube → (optionally: fork B, a cylinder on B, back to main) →
/// 4-cube → pull the 4-cube's +Z face by 3 (4x4x7 = 112). Returns the
/// sequence number of the face-extrude event.
async fn seed_face_pull(path: &str, with_side_branch: bool) -> u64 {
    let state = build_state(open_db(path).await, true).await;
    create_cube(&state, 10.0).await;
    if with_side_branch {
        let side = fork_from_main(&state, "side-cylinder").await;
        activate_branch(&state, &side.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
    }
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "4-cube create; body = {body}");
    let uuid = body["object"]["id"]
        .as_str()
        .expect("box response must carry object.id")
        .to_string();
    let solid_id = state
        .get_local_id(&Uuid::parse_str(&uuid).expect("uuid"))
        .expect("the 4-cube must be registered");
    let top = top_face_of(&state, solid_id).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/face/extrude",
            json!({ "object_uuid": uuid, "face_id": top, "distance": 3.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "face/extrude must apply; body = {body}");
    let volumes = live_volumes(&state).await;
    assert!(
        volumes.iter().any(|v| (v - 112.0).abs() < 1e-6),
        "sanity: the pulled 4-cube is 4x4x7 = 112 before the restart; got {volumes:?}"
    );
    branch_history(&state, timeline_engine::BranchId::main())
        .await
        .last()
        .map(|e| e.0)
        .expect("main holds the extrude")
}

/// C1 — the reviewer's probe, permanent, on a LEGACY document (recorded
/// before document-stable ids: no allocation cursor on its steps). Its kernel
/// ids were allocated across the WHOLE interleaved log (every branch ran in
/// one live model), so replaying main alone shifts them, and an extrude that
/// names its face by the raw recorded id would pull a DIFFERENT face of the
/// 4-cube (measured: a volume of 80.0 served as `active`). After a restart the
/// document must NOT serve that: the extrude is a typed quarantine boundary
/// naming the id-space shift, and the clean prefix (the two cubes) is served.
#[tokio::test]
async fn interleaved_side_branch_makes_a_raw_face_reference_a_typed_quarantine() {
    let seeded = temp_db_path();
    let extrude_seq = seed_face_pull(&seeded, true).await;
    let path = as_legacy_document(&seeded).await;

    let state2 = build_state(open_db(&path).await, true).await;
    let volumes = live_volumes(&state2).await;
    assert!(
        !volumes.iter().any(|v| (v - 80.0).abs() < 1e-6),
        "the extrude must never bind the wrong face (volume 80) after a restart; got {volumes:?}"
    );
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(
        body["quarantined"], true,
        "a raw face reference after an interleaved side-branch event cannot be reproduced from main alone; body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_kind"], "interleaved_foreign_history",
        "body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_sequence"],
        json!(extrude_seq),
        "the boundary is the extrude itself; body = {body}"
    );
    let reason = body["status"]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("face:") && !reason.contains("  "),
        "the reason names the raw face reference, single-spaced; reason = {reason:?}"
    );
    assert!(
        volumes.len() == 2
            && (volumes[0] - 64.0).abs() < 1e-6
            && (volumes[1] - 1000.0).abs() < 1e-6,
        "the clean prefix — both cubes, unpulled — is what is served; got {volumes:?}"
    );
}

/// C1 today: the same interleaved script recorded NOW carries each step's
/// allocation cursor, so main's history replayed alone allocates exactly the
/// ids it recorded -- the extrude pulls the 4-cube's own top face (112) and
/// the document boots whole (spec `2026-12-11-document-stable-ids.md`).
#[tokio::test]
async fn an_interleaved_face_pull_recorded_today_replays_exactly_after_a_restart() {
    let path = temp_db_path();
    let _ = seed_face_pull(&path, true).await;

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    let volumes = live_volumes(&state2).await;
    assert!(
        volumes.len() == 2
            && (volumes[0] - 112.0).abs() < 1e-6
            && (volumes[1] - 1000.0).abs() < 1e-6,
        "the pulled 4-cube (112) and the 10-cube (1000), main's own history; got {volumes:?}"
    );
}

/// C1 control: the identical script with no side branch replays in the order
/// the ids were allocated, so the extrude reproduces exactly (112) and the
/// document is active.
#[tokio::test]
async fn face_pull_without_a_side_branch_replays_exactly_and_stays_active() {
    let path = temp_db_path();
    let _ = seed_face_pull(&path, false).await;

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    let volumes = live_volumes(&state2).await;
    assert_eq!(volumes.len(), 2, "two parts; got {volumes:?}");
    assert!(
        (volumes[0] - 112.0).abs() < 1e-6 && (volumes[1] - 1000.0).abs() < 1e-6,
        "the pulled 4-cube (112) and the 10-cube (1000) replay exactly; got {volumes:?}"
    );
}

/// POST a create route and return the created part's public uuid.
pub(crate) async fn create_part(state: &AppState, uri: &str, payload: Value) -> String {
    let (s, body) = dispatch(state, post(uri, payload)).await;
    assert_eq!(s, StatusCode::OK, "{uri} must succeed; body = {body}");
    body["object"]["id"]
        .as_str()
        .expect("create response must carry object.id")
        .to_string()
}

/// The 10-cube with the r = 2 cylinder bored right through it: 1000 - pi * 2^2 * 10.
/// Exact, since mass properties are measured from the B-rep, not a mesh (the
/// earlier ~874.35 +/- 0.01 was the mesh estimate, 0.014 off).
const BORED_CUBE_VOLUME: f64 = 1000.0 - 40.0 * std::f64::consts::PI;

/// main: 10-cube A → (optionally on a side branch B) a cylinder through A →
/// back on main a 4-cube → on main `difference(A, cylinder)`. Returns the
/// sequence number of the boolean's first event.
async fn seed_cross_branch_boolean(path: &str, cylinder_on_side_branch: bool) -> u64 {
    let state = build_state(open_db(path).await, true).await;
    let cube = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
    )
    .await;
    let cylinder_payload = json!({ "center": [0.0, 0.0, -5.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 20.0 });
    let cylinder = if cylinder_on_side_branch {
        // A LEGACY history: recording moves without rebuilding the model (the
        // switch before Task 100b), so main's boolean can name the side
        // branch's cylinder. A switch today rebuilds main's model, where the
        // cylinder does not exist, and the boolean is refused live.
        let side = fork_from_main(&state, "side-cylinder").await;
        settle(&state).await;
        state.timeline_recorder.set_branch_id(side);
        let c = create_part(&state, "/api/geometry/cylinder", cylinder_payload).await;
        settle(&state).await;
        state
            .timeline_recorder
            .set_branch_id(timeline_engine::BranchId::main());
        c
    } else {
        create_part(&state, "/api/geometry/cylinder", cylinder_payload).await
    };
    let _small = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let before = branch_history(&state, timeline_engine::BranchId::main()).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "difference must apply; body = {body}");
    let volumes = live_volumes(&state).await;
    assert!(
        volumes.iter().any(|v| (v - BORED_CUBE_VOLUME).abs() < 1e-6),
        "sanity: the bored cube is 1000 - 40*pi before the restart; got {volumes:?}"
    );
    branch_history(&state, timeline_engine::BranchId::main())
        .await
        .into_iter()
        .find(|e| !before.contains(e))
        .map(|e| e.0)
        .expect("the boolean recorded an event on main")
}

/// C1 via SOLIDS — the reviewer's round-1 probe, permanent. The cylinder is
/// built on a side branch, so main's history never produces it; replaying
/// main alone, the boolean's `solid_b` falls back to the raw id — the 4-cube's
/// number in a main-only replay — and subtracted the 4-cube (measured: one
/// solid of 936.0, served `active`). The boolean must instead be a typed
/// `foreign_solid_input` boundary, never a silent 936.
#[tokio::test]
async fn a_main_boolean_on_a_side_branch_solid_is_a_typed_quarantine() {
    let path = temp_db_path();
    let boolean_seq = seed_cross_branch_boolean(&path, true).await;

    let state2 = build_state(open_db(&path).await, true).await;
    let volumes = live_volumes(&state2).await;
    assert!(
        !volumes.iter().any(|v| (v - 936.0).abs() < 0.01),
        "the boolean must never subtract the wrong solid (936) after a restart; got {volumes:?}"
    );
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(body["quarantined"], true, "body = {body}");
    assert_eq!(
        body["status"]["first_break_kind"], "foreign_solid_input",
        "body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_sequence"],
        json!(boolean_seq),
        "the boundary is the boolean itself; body = {body}"
    );
    let reason = body["status"]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("solid:")
            && reason.contains("outside this history")
            && !reason.contains("  "),
        "the reason names the solid and its producer, single-spaced; reason = {reason:?}"
    );
    assert!(
        volumes.len() == 2
            && (volumes[0] - 64.0).abs() < 1e-6
            && (volumes[1] - 1000.0).abs() < 1e-6,
        "the clean prefix — both cubes, unbored — is what is served; got {volumes:?}"
    );
}

/// Control: the same boolean with the cylinder built on main replays exactly
/// (`BORED_CUBE_VOLUME` and the 4-cube) and stays active.
#[tokio::test]
async fn a_main_boolean_on_a_main_solid_replays_exactly_and_stays_active() {
    let path = temp_db_path();
    let _ = seed_cross_branch_boolean(&path, false).await;

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    let volumes = live_volumes(&state2).await;
    assert!(
        volumes.len() == 2
            && (volumes[0] - 64.0).abs() < 1e-6
            && (volumes[1] - BORED_CUBE_VOLUME).abs() < 1e-6,
        "the 4-cube and the bored cube replay exactly; got {volumes:?}"
    );
}

/// I1 — the case `inherited_sequences` exists for: a branch forked AFTER a
/// merge into its parent holds the merged-in events under their original
/// (older) sequence numbers. The merge-free fork rule cannot rebuild that, so
/// only the persisted index can. Abandoning the branch rewrites its whole row,
/// so this also pins that a transition keeps the row's other keys.
#[tokio::test]
async fn a_branch_forked_after_a_merge_keeps_the_merged_events_across_abandon_and_restart() {
    let path = temp_db_path();

    let (child, child_before) = {
        let state = build_state(open_db(&path).await, true).await;
        create_cube(&state, 10.0).await;
        let side = fork_from_main(&state, "merged-side").await;
        activate_branch(&state, &side.to_string()).await;
        create_side_cylinder(&state).await;
        activate_branch(&state, "main").await;
        let (s, body) = dispatch(
            &state,
            post(&format!("/api/branches/{side}/merge"), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "merge must apply; body = {body}");
        let merged: Vec<(u64, String)> = branch_history(&state, side).await;
        let child = fork_from_main(&state, "after-merge").await;
        let child_h = branch_history(&state, child).await;
        assert!(
            merged.iter().all(|e| child_h.contains(e)),
            "sanity: the child inherits the merged-in events"
        );
        let (s, body) = dispatch(&state, del(&format!("/api/branches/{child}"))).await;
        assert_eq!(
            s,
            StatusCode::OK,
            "abandon must succeed (200 with where recording now goes); body = {body}"
        );
        (child, child_h)
    };

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        branch_history(&state2, child).await,
        child_before,
        "the child must come back holding the merged-in events it inherited"
    );
    assert!(
        matches!(
            branch_state(&state2, child).await,
            timeline_engine::BranchState::Abandoned { .. }
        ),
        "the child must come back Abandoned"
    );
    assert_timeline_valid(&state2).await;
}

/// I2 — a side branch whose restored history lost an event (a corrupt row)
/// must say so on ITS OWN history read, not only on the status endpoint: the
/// read is wrapped `{events, durability}` naming the fault. Main's read, whose
/// history is whole, stays the bare array.
#[tokio::test]
async fn a_faulted_side_branch_history_read_discloses_its_fault() {
    let path = temp_db_path();
    let (side, _) = seed_main_and_side(&path).await;
    let seq = {
        let template = last_row_of(&path, side).await;
        let seq = template.sequence_number + 1;
        let corrupt = TimelineEventData {
            id: Uuid::new_v4().to_string(),
            session_id: template.session_id.clone(),
            event_type: "corrupt".to_string(),
            user_id: template.user_id.clone(),
            timestamp: template.timestamp,
            data: json!({ "not": "a timeline event" }),
            branch_id: template.branch_id.clone(),
            sequence_number: seq,
        };
        open_db(&path)
            .await
            .save_timeline_event(durability::DURABILITY_SESSION_ID, &corrupt)
            .await
            .expect("inject corrupt side-branch row");
        seq
    };

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get(&format!("/api/timeline/history/{side}"))).await;
    assert_eq!(s, StatusCode::OK, "history 200; body = {body}");
    assert!(
        body["events"].is_array(),
        "a faulted branch's history must be wrapped with its disclosure; body = {body}"
    );
    let faults = body["durability"]["branch_faults"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        faults
            .iter()
            .any(|f| f["branch_id"] == side.to_string().as_str() && f["sequence"] == json!(seq)),
        "the disclosure names this branch's lost event; body = {body}"
    );

    let (s, body) = dispatch(&state2, get("/api/timeline/history/main")).await;
    assert_eq!(s, StatusCode::OK, "history 200; body = {body}");
    assert!(
        body.is_array(),
        "main's history is whole, so its read stays the bare array; body = {body}"
    );
}

// =====================================================================
// Task 69 — an operation is recorded on a live branch, or the caller hears
// that it was not.
//
// The recorder appends every kernel op to ONE target branch. Nothing kept
// that target alive: `POST /api/branches/active` accepted a merged or
// abandoned branch, and neither a merge nor an abandon moved the recorder
// off the branch it retired. The next op's append was then refused by the
// timeline, logged as "event dropped", and never reported — `create_box`
// had already answered 200.
// =====================================================================

/// The catalog code a switch onto a retired branch must carry. A literal,
/// for the reason `DURABILITY_PERSIST_FAILED` is one.
const BRANCH_NOT_ACTIVE: &str = "branch_not_active";

/// (a) The recorder must never be pointed at a branch that can take no
/// events: a merged branch (and an abandoned one) is refused with a typed
/// 409, and the recorder stays where it was.
#[tokio::test]
async fn activating_a_retired_branch_is_a_typed_409_and_moves_nothing() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    let merged = fork_from_main(&state, "merged-away").await;
    activate_branch(&state, &merged.to_string()).await;
    create_side_cylinder(&state).await;
    activate_branch(&state, "main").await;
    let (s, body) = dispatch(
        &state,
        post(&format!("/api/branches/{merged}/merge"), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "merge must apply; body = {body}");

    let abandoned = fork_from_main(&state, "given-up").await;
    let (s, body) = dispatch(&state, del(&format!("/api/branches/{abandoned}"))).await;
    assert!(s.is_success(), "abandon must succeed; body = {body}");

    for (retired, label) in [(merged, "merged"), (abandoned, "abandoned")] {
        let (s, body) = dispatch(
            &state,
            post(
                "/api/branches/active",
                json!({ "branch_id": retired.to_string() }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::CONFLICT,
            "a {label} branch can take no events, so recording cannot move there; body = {body}"
        );
        assert_eq!(body["error_code"], BRANCH_NOT_ACTIVE, "body = {body}");
        assert_eq!(body["details"]["branch_id"], retired.to_string().as_str());
        assert_eq!(body["details"]["state"], label, "body = {body}");
        let msg = body["error"].as_str().unwrap_or_default();
        assert!(!msg.contains("  "), "no absorbed indentation: {msg:?}");
        assert_eq!(
            state.timeline_recorder.branch_id(),
            timeline_engine::BranchId::main(),
            "a refused switch leaves recording where it was"
        );
    }
}

/// (b) Merging the branch that is being recorded onto: the next op must be
/// recorded on the merge target — never answered 200 with no event anywhere.
#[tokio::test]
async fn merging_the_recording_branch_moves_recording_to_the_target() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    let side = fork_from_main(&state, "merge-while-recording").await;
    activate_branch(&state, &side.to_string()).await;
    create_side_cylinder(&state).await;

    settle(&state).await;
    let (s, merge_body) = dispatch(
        &state,
        post(&format!("/api/branches/{side}/merge"), json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "merge must apply; body = {merge_body}");

    let main = timeline_engine::BranchId::main();
    let before = branch_history(&state, main).await;
    create_cube(&state, 20.0).await;
    let after = branch_history(&state, main).await;
    assert!(
        after.len() > before.len(),
        concat!(
            "the op after the merge must be recorded on the merge target; main held ",
            "{} events before it and {} after"
        ),
        before.len(),
        after.len()
    );
    assert_eq!(
        merge_body["recording_branch"],
        main.to_string().as_str(),
        "the merge response must say where recording now goes; body = {merge_body}"
    );
    assert_eq!(state.timeline_recorder.branch_id(), main);
}

/// (b) Abandoning the branch that is being recorded onto moves recording
/// to main, and the response says so.
#[tokio::test]
async fn abandoning_the_recording_branch_moves_recording_to_main() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    let side = fork_from_main(&state, "abandon-while-recording").await;
    activate_branch(&state, &side.to_string()).await;
    create_side_cylinder(&state).await;

    settle(&state).await;
    let (s, abandon_body) = dispatch(&state, del(&format!("/api/branches/{side}"))).await;
    assert!(
        s.is_success(),
        "abandon must succeed; body = {abandon_body}"
    );

    let main = timeline_engine::BranchId::main();
    let before = branch_history(&state, main).await;
    create_cube(&state, 20.0).await;
    let after = branch_history(&state, main).await;
    assert!(
        after.len() > before.len(),
        concat!(
            "the op after the abandon must be recorded on main; main held {} events ",
            "before it and {} after"
        ),
        before.len(),
        after.len()
    );
    assert_eq!(s, StatusCode::OK, "the abandon answers with a body now");
    assert_eq!(
        abandon_body["recording_branch"],
        main.to_string().as_str(),
        "the abandon response must say where recording now goes; body = {abandon_body}"
    );
    assert_eq!(abandon_body["state"], "abandoned", "body = {abandon_body}");
}

/// (b) + Task 68: a merge whose durable write fails is rolled back — and the
/// recorder retarget rolls back with it, so recording stays on the source
/// that is Active again.
#[tokio::test]
async fn a_merge_whose_persist_fails_leaves_recording_on_the_source() {
    let path = temp_db_path();
    let (side, _) = seed_main_and_side(&path).await;

    let state = build_state_with_failing_saves(&path).await;
    activate_branch(&state, &side.to_string()).await;
    let (status, body) = dispatch(
        &state,
        post(&format!("/api/branches/{side}/merge"), json!({})),
    )
    .await;
    assert!(status.is_server_error(), "body = {body}");
    assert_eq!(
        state.timeline_recorder.branch_id(),
        side,
        "the merge was rolled back, so recording must stay on the (Active) source"
    );
}

/// Same for the abandon lane.
#[tokio::test]
async fn an_abandon_whose_persist_fails_leaves_recording_on_the_branch() {
    let path = temp_db_path();
    let (side, _) = seed_main_and_side(&path).await;

    let state = build_state_with_failing_saves(&path).await;
    activate_branch(&state, &side.to_string()).await;
    let (status, body) = dispatch(&state, del(&format!("/api/branches/{side}"))).await;
    assert!(status.is_server_error(), "body = {body}");
    assert_eq!(
        state.timeline_recorder.branch_id(),
        side,
        "the abandon was rolled back, so recording must stay on the (Active) branch"
    );
}

/// Retire the recorder's branch BEHIND its back (straight on the timeline,
/// not through a route that would move the recorder) and record one op into
/// it: the one production path left to a dropped append.
async fn drop_one_op(state: &AppState) -> timeline_engine::BranchId {
    create_cube(state, 10.0).await;
    let side = fork_from_main(state, "retired-behind-the-recorder").await;
    activate_branch(state, &side.to_string()).await;
    state
        .timeline
        .read()
        .await
        .abandon_branch(side, "retired behind the recorder".to_string(), false)
        .expect("abandon on the timeline directly");
    create_cube(state, 20.0).await;
    side
}

/// (d) A mutating REST op does not flush, so an op dropped by the drain
/// worker must ride on the NEXT mutating op's response — the way the
/// durability disclosure already rides there — never only in a log.
#[tokio::test]
async fn a_dropped_op_is_disclosed_on_the_next_mutating_response() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    let side = drop_one_op(&state).await;
    // Let the worker reach the dropped op without consuming its failure.
    state
        .timeline_recorder
        .settle()
        .await
        .expect("the barrier itself completes");

    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({ "width": 5.0, "depth": 5.0, "height": 5.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let failures = body["perception"]["recording_failures"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !failures.is_empty(),
        "the op dropped before this one must be disclosed here; body = {body}"
    );
    assert_eq!(failures[0]["stage"], "append", "body = {body}");
    assert_eq!(failures[0]["branch"], side.to_string().as_str());
    assert!(failures[0]["error"].is_string(), "body = {body}");
    // The list is recorder-wide, so the recipient may not be the client that
    // lost the op: each failure says WHO recorded it and OVER WHICH channel,
    // so a caller can tell its own losses from another client's.
    assert!(
        !failures[0]["author"].is_null(),
        "a failure must name the author that recorded the op; body = {body}"
    );
    assert_eq!(
        failures[0]["channel"], "rest",
        "the dropped op was recorded over REST; body = {body}"
    );
}

/// (d) A route that flushes must not proceed as if a dropped op had landed:
/// the checkpoint's event range would omit work its caller issued. It
/// refuses, naming the dropped op.
#[tokio::test]
async fn a_checkpoint_after_a_dropped_op_refuses_and_names_it() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    let side = drop_one_op(&state).await;

    let (status, body) = dispatch(
        &state,
        post(
            "/api/timeline/checkpoint",
            json!({ "name": REAL_INTENT_NAME }),
        ),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a checkpoint over a range that silently lost an op must refuse; got {status}; body = {body}"
    );
    let failures = body["details"]["recording_failures"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!failures.is_empty(), "body = {body}");
    assert!(
        failures
            .iter()
            .all(|f| f["branch"] == side.to_string().as_str() && f["stage"] == "append"),
        "every named failure is the op dropped onto the retired branch; body = {body}"
    );
    assert_eq!(body["error_code"], "recording_failed", "body = {body}");
    assert_eq!(body["details"]["performed"], false, "body = {body}");
    let msg = body["error"].as_str().unwrap_or_default();
    assert!(msg.contains("not performed"), "{msg}");
    assert!(!msg.contains("  "), "no absorbed indentation: {msg:?}");
    // The failure list is recorder-wide: the text must not presume the lost
    // ops were this caller's own (an agent told to "re-issue the ones you
    // still need" would re-create another client's geometry).
    let hint = body["hint"].as_str().unwrap_or_default();
    for text in [msg, hint] {
        assert!(
            text.contains("possibly by another client"),
            "the text must say whose ops these may be: {text:?}"
        );
        assert!(!text.contains("ones you still need"), "{text:?}");
        assert!(!text.contains("  "), "no absorbed indentation: {text:?}");
    }

    // Reported once, by that refusal: the retry proceeds.
    let (status, body) = dispatch(
        &state,
        post(
            "/api/timeline/checkpoint",
            json!({ "name": REAL_INTENT_NAME }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body = {body}");
}

// =====================================================================
// (k) EVERY LIVE OPERATION REPLAYS AFTER A RESTART (Task 101)
//
// Each test builds a document through the live routes, flushes, reboots over
// the SAME database, and demands a FULL replay (`active`, every event
// replayed) that rebuilds the SAME model: solid count, tessellation, exact
// kernel volumes, and — where the op is a placement or a datum — the frames
// themselves, because volume and face count are blind to where a solid sits.
// RED at BASE (352c8bc0): each kind had no replay arm, or (the polygon
// extrude) recorded an `extrude_face` on a transient profile face, so the
// document quarantined at the creating op.
// =====================================================================

/// Exact kernel volume of every live solid, in solid-id order.
async fn kernel_volumes(state: &AppState) -> Vec<f64> {
    let mut model = state.model.write().await;
    let ids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    ids.into_iter()
        .map(|id| model.calculate_solid_volume(id).unwrap_or(f64::NAN))
        .collect()
}

/// Flush the recorder and return the persisted event count.
async fn flush_and_count(state: &AppState) -> i64 {
    state
        .timeline_recorder
        .flush()
        .await
        .expect("recorder flush must succeed");
    state
        .database
        .get_event_count(durability::DURABILITY_SESSION_ID)
        .await
        .expect("event count must query")
}

/// A datum as `(id, name, visible, row-major frame)`.
type DatumFrame = (u32, String, bool, [[f64; 4]; 4]);

/// Every datum in the store, in id order.
async fn datum_frames(state: &AppState) -> Vec<DatumFrame> {
    let model = state.model.read().await;
    let mut datums: Vec<DatumFrame> = model
        .datums
        .snapshot()
        .into_iter()
        .map(|d| {
            let rows = geometry_engine::primitives::datum::DatumSource::pack_matrix(d.transform);
            (d.id, d.name, d.visible, rows)
        })
        .collect();
    datums.sort_by_key(|d| d.0);
    datums
}

/// Assert two volume lists are equal to 1e-9 relative (float round-trip of the
/// recorded parameters is the only admissible difference).
fn assert_volumes_match(before: &[f64], after: &[f64]) {
    assert_eq!(
        before.len(),
        after.len(),
        "solid count differs: before = {before:?}, after = {after:?}"
    );
    for (b, a) in before.iter().zip(after) {
        assert!(
            b.is_finite() && ((a - b) / b).abs() <= 1e-9,
            "kernel volume must be reproduced: before = {before:?}, after = {after:?}"
        );
    }
}

/// `POST /api/geometry` with `shape_type: "torus"` records `create_torus_3d`,
/// which had no replay arm: RED at BASE quarantined at the torus with
/// `unknown operation kind: create_torus_3d`.
#[tokio::test]
async fn torus_document_survives_restart() {
    let path = temp_db_path();
    let (total, fp_before, volumes_before) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry",
                json!({
                    "shape_type": "torus",
                    "parameters": { "major_radius": 6.0, "minor_radius": 1.5 }
                }),
            ),
        )
        .await;
        assert!(s.is_success(), "torus create must succeed; body = {body}");
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 1, fp_before).await;
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
}

/// `POST /api/geometry/shell` records `offset_solid` (no replay arm at BASE:
/// `unknown operation kind: offset_solid`). The opened face is resolved by its
/// raw recorded id, exact on a full replay.
#[tokio::test]
async fn shell_document_survives_restart() {
    let path = temp_db_path();
    let (total, fp_before, volumes_before, solids) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create must succeed; body = {body}");
        let uuid = body["object"]["id"].as_str().expect("box uuid").to_string();
        let solid = body["solid_id"].as_u64().expect("box solid_id") as u32;
        let top = {
            let model = state.model.read().await;
            let shell = model
                .shells
                .get(model.solids.get(solid).expect("box solid").outer_shell)
                .expect("box shell");
            shell
                .faces
                .iter()
                .copied()
                .find(|&f| {
                    let face = model.faces.get(f).expect("face");
                    model
                        .surfaces
                        .get(face.surface_id)
                        .and_then(|s| s.normal_at(0.5, 0.5).ok())
                        .is_some_and(|n| n.z > 0.999)
                })
                .expect("the box has a +Z face")
        };
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/shell",
                json!({ "object": uuid, "thickness": 1.0, "faces_to_remove": [top] }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "shell must succeed; body = {body}");
        let solids = state.model.read().await.solids.len();
        assert_eq!(
            (solids, state.uuid_to_local.len()),
            (1, 1),
            "the hollow REPLACES the box: one solid in the model, one registered part"
        );
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
            solids,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, solids, fp_before).await;
    assert_eq!(
        state2.uuid_to_local.len(),
        1,
        "the source box must not come back as a second registered part inside the hollow"
    );
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
}

/// `POST /api/geometry/nurbs_loft` records `nurbs_loft`. At BASE it had no arm
/// (`unknown operation kind: nurbs_loft`) and its record carried only the
/// section COUNT; it now carries the rings (`section_points`).
#[tokio::test]
async fn nurbs_loft_document_survives_restart() {
    let path = temp_db_path();
    let ring = |z: f64, r: f64| -> Vec<[f64; 3]> {
        (0..12)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / 12.0;
                [r * a.cos(), r * a.sin(), z]
            })
            .collect()
    };
    let (total, fp_before, volumes_before) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/nurbs_loft",
                json!({
                    "sections": [ring(0.0, 3.0), ring(2.5, 2.0), ring(5.0, 3.0)],
                    "degree_u": 3,
                    "degree_v": 3,
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "nurbs_loft must succeed; body = {body}");
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 1, fp_before).await;
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
}

/// A height field is rebuilt from its own record after a restart, and a later
/// step on it still finds it.
#[tokio::test]
async fn height_field_document_survives_restart() {
    let path = temp_db_path();
    let (total, fp_before, volumes_before) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/height_field",
                json!({
                    "origin": [3.0, -2.0, 1.0],
                    "x_axis": [0.0, 1.0, 0.0],
                    "y_axis": [0.0, 0.0, 1.0],
                    "size": [20.0, 12.0],
                    "heights": [[5.0, 6.0, 5.0], [6.0, 8.0, 6.5], [5.0, 6.5, 5.0]],
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        let part = body["object"]["id"].as_str().expect("uuid").to_string();
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/transform",
                json!({ "object": part, "translation": [1.0, 2.0, 3.0] }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 1, fp_before).await;
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
}

/// A scaled loft and a sweep along a path are rebuilt from their own records
/// after a restart.
#[tokio::test]
async fn scaled_loft_and_path_sweep_survive_restart() {
    let path = temp_db_path();
    let (total, fp_before, volumes_before) = {
        let state = build_state(open_db(&path).await, true).await;
        for (route, body) in [
            (
                "/api/geometry/scaled_loft",
                json!({
                    "outer": [{ "kind": "circle", "center": [1.0, 0.5], "radius": 4.0 }],
                    "height": 7.0, "scale": 0.6, "origin": [3.0, -2.0, 1.0],
                }),
            ),
            (
                "/api/geometry/path_sweep",
                json!({
                    "outer": [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]],
                    "path": { "control_points": [[30, 0, 0], [30, 0, 5], [33, 0, 9], [38, 0, 9]] },
                    "twist_deg": 30.0,
                }),
            ),
        ] {
            let (s, body) = dispatch(&state, post(route, body)).await;
            assert_eq!(s, StatusCode::OK, "body = {body}");
        }
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 2, fp_before).await;
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
}

/// `POST /api/geometry/extrude` (the one-shot polygon extrude). At BASE it
/// recorded only the kernel's `extrude_face` on the TRANSIENT profile face it
/// built, so the reboot quarantined at it. It now records the polygon
/// (`extrude_polygon`). A fillet on one of the prism's base-loop edges follows,
/// named by the persistent id the suppressed build minted, so the solid id and
/// that edge identity must both bind after the restart.
#[tokio::test]
async fn polygon_extrude_document_survives_restart_and_later_ops_bind() {
    let path = temp_db_path();
    let (total, fp_before, volumes_before, edge_pid) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/extrude",
                json!({
                    "profile": [[0.0, 0.0, 0.0], [6.0, 0.0, 0.0], [6.0, 4.0, 0.0], [0.0, 4.0, 0.0]],
                    "distance": 5.0,
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "extrude must succeed; body = {body}");
        let uuid = body["object"]["id"]
            .as_str()
            .expect("prism uuid")
            .to_string();
        // A BASE-loop (z = 0) edge: the fresh extrusion mints persistent ids
        // for its base-loop edges (`extrude_edge_pid`), so the fillet records
        // this edge by PID and replay must re-derive the same PID through the
        // suppressed build's root-seed reservation.
        let base_edge = {
            let model = state.model.read().await;
            let at_top = |v| {
                model
                    .vertices
                    .get_position(v)
                    .is_some_and(|p| p[2].abs() < 1e-9)
            };
            let edge = model
                .edges
                .iter()
                .find(|(_, e)| at_top(e.start_vertex) && at_top(e.end_vertex))
                .map(|(id, _)| id)
                .expect("the prism has a base edge");
            edge
        };
        let edge_pid = state
            .model
            .read()
            .await
            .edge_pid(base_edge)
            .expect("the extrusion mints a persistent id for its base-loop edges");
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/fillet",
                json!({ "object": uuid, "edges": [base_edge], "radius": 0.5 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "base-edge fillet must succeed; body = {body}"
        );
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            kernel_volumes(&state).await,
            edge_pid,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 1, fp_before).await;
    assert_volumes_match(&volumes_before, &kernel_volumes(&state2).await);
    // The persisted fillet names the edge by that persistent id, and replay
    // binds a PID-carrying edge by PID or refuses it as a dangling reference
    // (`bind_blend_edges`). The clean full replay above therefore proves the
    // replayed `extrude_polygon` re-derived the PID the live, suppressed build
    // minted — not merely that a raw edge id lined up.
    let recorded_pids: Vec<Value> = {
        let timeline = state2.timeline.read().await;
        timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .expect("main history must exist")
            .into_iter()
            .filter_map(|e| match e.operation {
                timeline_engine::Operation::Generic {
                    command_type,
                    parameters,
                } if command_type == "fillet_edges" => {
                    parameters["params"]["edge_pids"].as_array().cloned()
                }
                _ => None,
            })
            .flatten()
            .collect()
    };
    assert_eq!(
        recorded_pids,
        vec![json!(edge_pid.as_u128().to_string())],
        "the fillet must have recorded the base edge's persistent id"
    );
}

/// The polygon extrude's refusal of a profile whose consecutive corners
/// collapse keeps its wire contract: 400 `invalid_parameter`, the same message.
#[tokio::test]
async fn polygon_extrude_collapsed_corner_is_still_a_400() {
    let state = build_state(open_db(&temp_db_path()).await, true).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/extrude",
            json!({
                "profile": [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [6.0, 4.0, 0.0], [0.0, 4.0, 0.0]],
                "distance": 5.0,
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "body = {body}");
    assert_eq!(body["error_code"], "invalid_parameter", "body = {body}");
    let msg = body["error"].as_str().unwrap_or_default();
    assert!(
        msg.starts_with("profile[0] and profile[1] collapse to the same vertex under tolerance"),
        "{msg:?}"
    );
    assert!(!msg.contains("  "), "no absorbed indentation: {msg:?}");
    assert_eq!(
        state.model.read().await.vertices.len(),
        0,
        "the refused polygon's vertices are rolled back, not left as orphans"
    );
}

/// `/api/datums` create (plane, axis, point), rename, transform, a default's
/// visibility, and delete record `datum_*` kinds that had no replay arm (RED at
/// BASE: `unknown operation kind: datum_create`). The rebuilt store must hold
/// the same datums — ids, names, visibility and FRAMES.
#[tokio::test]
async fn datum_history_survives_restart() {
    let path = temp_db_path();
    let (total, datums_before) = {
        let state = build_state(open_db(&path).await, true).await;
        let translate = |x: f64, y: f64, z: f64| {
            json!([
                [1.0, 0.0, 0.0, x],
                [0.0, 1.0, 0.0, y],
                [0.0, 0.0, 1.0, z],
                [0.0, 0.0, 0.0, 1.0]
            ])
        };
        let mut ids = Vec::new();
        for payload in [
            json!({ "kind": "plane", "name": "Deck", "transform": translate(0.0, 0.0, 12.0) }),
            json!({ "kind": "axis", "name": "Spindle", "origin": [3.0, 1.0, 0.0], "direction": "y" }),
            json!({ "kind": "point", "name": "Probe", "position": [1.0, 2.0, 3.0] }),
        ] {
            let (s, body) = dispatch(&state, post("/api/datums", payload)).await;
            assert_eq!(s, StatusCode::CREATED, "datum create; body = {body}");
            ids.push(body["datum"]["id"].as_u64().expect("datum id"));
        }
        let (s, body) = dispatch(
            &state,
            patch(
                &format!("/api/datums/{}", ids[0]),
                json!({ "name": "Upper deck", "transform": translate(1.0, -2.0, 15.0) }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "datum update; body = {body}");
        let (s, body) = dispatch(
            &state,
            patch("/api/datums/0/visibility", json!({ "visible": false })),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "default datum visibility; body = {body}");
        let (s, body) = dispatch(&state, del(&format!("/api/datums/{}", ids[2]))).await;
        assert_eq!(s, StatusCode::OK, "datum delete; body = {body}");
        (flush_and_count(&state).await, datum_frames(&state).await)
    };
    let state2 = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    assert_eq!(body["quarantined"], false, "body = {body}");
    assert_eq!(body["status"]["state"], "active", "body = {body}");
    assert_eq!(
        body["status"]["events_replayed"],
        json!(total),
        "body = {body}"
    );
    // Show/hide is a view preference, not design history (bcdfb2d6,
    // 2026-11-11: a few clicks on the datums eye filed 42 unnamed
    // operations). So a restart keeps every datum's id, name and frame, and
    // the Origin hidden live comes back at its default, visible.
    let without_visibility = |frames: Vec<DatumFrame>| {
        frames
            .into_iter()
            .map(|(id, name, _, frame)| (id, name, frame))
            .collect::<Vec<_>>()
    };
    let rebuilt = datum_frames(&state2).await;
    assert_eq!(
        without_visibility(rebuilt.clone()),
        without_visibility(datums_before.clone()),
        "the rebuilt datum store must hold the live one's datums and frames"
    );
    assert!(
        datums_before.iter().any(|d| d.0 == 0 && !d.2),
        "fixture: the Origin was hidden live"
    );
    assert!(
        rebuilt.iter().any(|d| d.0 == 0 && d.2),
        "visibility is not history: the Origin is visible again after a restart"
    );
}

/// `POST /api/agent/parts/{id}/reanchor` records the `transform_solid` that
/// moves the part, then `solid_reanchor` (no replay arm at BASE: `unknown
/// operation kind: solid_reanchor`). The rebuilt part must sit where the live
/// one sat (a replay that moved it twice would not) and carry the same anchor.
#[tokio::test]
async fn reanchored_part_survives_restart_in_place() {
    type Anchor = (u32, [[f64; 4]; 4]);
    let path = temp_db_path();
    let (total, fp_before, where_before, anchor_before, solid): (_, _, [f64; 3], Anchor, u32) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, body) = dispatch(
            &state,
            post(
                "/api/datums",
                json!({
                    "kind": "plane",
                    "name": "Mount",
                    "transform": [[1.0, 0.0, 0.0, 20.0], [0.0, 1.0, 0.0, 0.0],
                                  [0.0, 0.0, 1.0, 5.0], [0.0, 0.0, 0.0, 1.0]]
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "datum create; body = {body}");
        let datum = body["datum"]["id"].as_u64().expect("datum id");
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box create; body = {body}");
        let solid = body["solid_id"].as_u64().expect("box solid_id") as u32;
        let (s, body) = dispatch(
            &state,
            post(
                &format!("/api/agent/parts/{solid}/reanchor"),
                json!({
                    "new_datum_id": datum,
                    "local_transform": [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 3.0],
                                        [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "reanchor; body = {body}");
        let (centre, anchor) = {
            let model = state.model.read().await;
            let centre = model.solid_world_bbox(solid).expect("bbox").center();
            let anchor = model.solids.get(solid).expect("solid").anchor.clone();
            (centre, anchor)
        };
        (
            flush_and_count(&state).await,
            geom_fingerprint(&state).await,
            [centre.x, centre.y, centre.z],
            (
                anchor.datum_id,
                geometry_engine::primitives::datum::DatumSource::pack_matrix(
                    anchor.local_transform,
                ),
            ),
            solid,
        )
    };
    let state2 = build_state(open_db(&path).await, true).await;
    assert_full_replay(&state2, total, 1, fp_before).await;
    let model = state2.model.read().await;
    let centre = model.solid_world_bbox(solid).expect("bbox").center();
    for (a, b) in [centre.x, centre.y, centre.z].iter().zip(where_before) {
        assert!(
            (a - b).abs() < 1e-9,
            "the part must sit where it sat live: before = {where_before:?}, after = {centre:?}"
        );
    }
    let anchor = model.solids.get(solid).expect("solid").anchor.clone();
    let anchor_after: Anchor = (
        anchor.datum_id,
        geometry_engine::primitives::datum::DatumSource::pack_matrix(anchor.local_transform),
    );
    assert_eq!(
        anchor_after, anchor_before,
        "the rebuilt part must carry the live anchor"
    );
}

// =====================================================================
// Task 104 — undo survives a restart; a new operation discards the redo tail
// for good.
//
// Undo/redo moved a session pointer and nothing wrote it down, so the next
// full replay — boot — replayed the whole branch and brought the undone
// operations back. The document's applied head (per document + branch) is now
// durable state: boot replays up to it and keeps the rest as the redo tail,
// and a new operation after an undo removes that tail from memory AND from the
// store, so it cannot come back either.
// =====================================================================

/// Undo or redo through the REST route with `session`.
async fn undo_redo(state: &AppState, verb: &str, session: Uuid) -> Value {
    settle(state).await;
    let (s, body) = dispatch(
        state,
        post(
            &format!("/api/timeline/{verb}"),
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{verb} must answer; body = {body}");
    body
}

/// The live volumes, rounded to 1e-6 so a comparison is exact.
async fn rounded_volumes(state: &AppState) -> Vec<f64> {
    live_volumes(state)
        .await
        .into_iter()
        .map(|v| (v * 1e6).round() / 1e6)
        .collect()
}

/// The event kinds persisted for the default document, in sequence order —
/// read straight out of the SQLite file (the raw artifact), not the timeline.
async fn persisted_kinds(path: &str) -> Vec<String> {
    open_db(path)
        .await
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("the event log must be readable")
        .into_iter()
        .map(|row| row.event_type)
        .collect()
}

/// A 10-cube, then a side cylinder; returns the volumes with both applied.
async fn seed_cube_then_cylinder(state: &AppState) -> Vec<f64> {
    create_cube(state, 10.0).await;
    create_side_cylinder(state).await;
    settle(state).await;
    let volumes = rounded_volumes(state).await;
    assert_eq!(volumes.len(), 2, "sanity: cube + cylinder; got {volumes:?}");
    volumes
}

/// The recorded kinds of main's history, in sequence order.
async fn main_history_kinds(state: &AppState) -> Vec<String> {
    settle(state).await;
    let timeline = state.timeline.read().await;
    timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .expect("main exists")
        .into_iter()
        .map(|e| match e.operation {
            timeline_engine::Operation::Generic { command_type, .. } => command_type,
            other => format!("{other:?}"),
        })
        .collect()
}

/// (a) cube, cylinder, undo, restart → ONE solid, the cube; redo after the
/// restart → both. The undone cylinder is neither replayed nor lost.
#[tokio::test]
async fn an_undo_survives_a_restart_and_the_undone_operation_is_still_redoable() {
    let path = temp_db_path();
    let (both, history) = {
        let state = build_state(open_db(&path).await, true).await;
        let both = seed_cube_then_cylinder(&state).await;
        let history = main_history_kinds(&state).await;
        assert_eq!(
            history.last().map(String::as_str),
            Some("create_cylinder_3d"),
            "sanity: the cylinder is the last operation; history = {history:?}"
        );
        let body = undo_redo(&state, "undo", Uuid::new_v4()).await;
        assert_eq!(body["success"], true, "undo must succeed; body = {body}");
        assert_eq!(
            rounded_volumes(&state).await,
            vec![1000.0],
            "sanity: the undo leaves the cube alone in the live model"
        );
        (both, history)
    };

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded_volumes(&state2).await,
        vec![1000.0],
        "after the restart the undone cylinder must stay undone"
    );
    let (s, status) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {status}");
    assert_eq!(status["status"]["state"], "active", "body = {status}");
    assert_eq!(
        status["status"]["events_replayed"],
        json!(history.len() - 1),
        "only the applied prefix is replayed; body = {status}"
    );
    assert_eq!(
        main_history_kinds(&state2).await,
        history,
        "the undone cylinder stays in main's history as the redo tail"
    );

    let body = undo_redo(&state2, "redo", Uuid::new_v4()).await;
    assert_eq!(
        body["success"], true,
        "the undone operation must still be redoable after the restart; body = {body}"
    );
    assert_eq!(
        rounded_volumes(&state2).await,
        both,
        "redo after the restart brings the cylinder back"
    );
    assert_timeline_valid(&state2).await;

    // The redo is durable too: a second restart serves both.
    drop(state2);
    let state3 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded_volumes(&state3).await,
        both,
        "a redo back to the end must not be undone again by the next restart"
    );
}

/// (b) cube, cylinder, undo, NEW cube, restart → cube + new cube; the
/// cylinder is gone for good: not replayed, not redoable, not in the store.
#[tokio::test]
async fn a_new_operation_after_an_undo_discards_the_redo_tail_for_good() {
    let path = temp_db_path();
    let expected = {
        let state = build_state(open_db(&path).await, true).await;
        seed_cube_then_cylinder(&state).await;
        let body = undo_redo(&state, "undo", Uuid::new_v4()).await;
        assert_eq!(body["success"], true, "undo must succeed; body = {body}");
        create_cube(&state, 3.0).await;
        settle(&state).await;
        let live = rounded_volumes(&state).await;
        assert_eq!(live, vec![27.0, 1000.0], "sanity: cube + new cube live");
        let history = main_history_kinds(&state).await;
        assert!(
            !history.iter().any(|k| k.contains("cylinder")),
            "the new operation must drop the cylinder from main's history: {history:?}"
        );
        let body = undo_redo(&state, "redo", Uuid::new_v4()).await;
        assert_eq!(
            body["success"], false,
            "nothing to redo once a new operation followed the undo; body = {body}"
        );
        live
    };

    let kinds = persisted_kinds(&path).await;
    assert!(
        !kinds.iter().any(|k| k.contains("cylinder")),
        "the discarded cylinder's row must be gone from the store; rows = {kinds:?}"
    );

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded_volumes(&state2).await,
        expected,
        "after the restart: the cube and the new cube, and no cylinder"
    );
    let body = undo_redo(&state2, "redo", Uuid::new_v4()).await;
    assert_eq!(
        body["success"], false,
        "the discarded cylinder must not be redoable after the restart; body = {body}"
    );
    assert_eq!(
        rounded_volumes(&state2).await,
        expected,
        "a refused redo changes nothing"
    );
    let (s, status) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {status}");
    assert_eq!(status["status"]["state"], "active", "body = {status}");
    assert_timeline_valid(&state2).await;
}

/// (c) An undo whose new position cannot be written durably is a typed
/// refusal, and nothing moved: the live model, the session's position, the
/// document's applied head — and, after a restart, the served document.
#[tokio::test]
async fn an_undo_whose_position_cannot_be_persisted_is_typed_and_moves_nothing() {
    let path = temp_db_path();
    let session = Uuid::new_v4();
    let both = {
        let state = build_state_with_failing_saves(&path).await;
        let both = seed_cube_then_cylinder(&state).await;
        let len = branch_history(&state, timeline_engine::BranchId::main())
            .await
            .len() as u64;
        let body = undo_redo(&state, "undo", session).await;
        assert_eq!(
            body["success"], false,
            "the undo must refuse; body = {body}"
        );
        assert_eq!(
            body["error_code"], DURABILITY_PERSIST_FAILED,
            "typed; body = {body}"
        );
        assert_eq!(body["details"]["rolled_back"], true, "body = {body}");
        assert!(
            body["details"]["reason"]
                .as_str()
                .is_some_and(|r| r.contains(INJECTED_STORE_FAILURE)),
            "the store's own cause, verbatim; body = {body}"
        );
        let message = body["message"].as_str().expect("a message");
        assert!(!message.contains("  "), "no double spaces: {message}");
        assert_eq!(
            rounded_volumes(&state).await,
            both,
            "the live model must be untouched"
        );
        let timeline = state.timeline.read().await;
        assert_eq!(
            timeline
                .get_session_position(session)
                .expect("the session is positioned")
                .event_index,
            len,
            "the session's position must be where it was"
        );
        assert_eq!(
            timeline.applied_head(&timeline_engine::BranchId::main()),
            None,
            "the document's applied head must be where it was (the whole branch)"
        );
        both
    };

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded_volumes(&state2).await,
        both,
        "the refused undo must not reach the next boot either"
    );
}

/// (d) The redo-tail discard failed to reach the store (reported), and the
/// store still says "applied through the cube". Operations recorded after it
/// persist normally — and a restart must SERVE them, not treat them as part of
/// a redo tail. The stale tail is dropped, the correction is named, and it is
/// written down so a later undo's head write cannot bring the tail back.
#[tokio::test]
async fn a_discard_that_never_reached_the_store_cannot_hide_later_operations() {
    let path = temp_db_path();
    {
        let state = build_state(FailingSaves::failing_discard(open_db(&path).await), true).await;
        seed_cube_then_cylinder(&state).await;
        let body = undo_redo(&state, "undo", Uuid::new_v4()).await;
        assert_eq!(body["success"], true, "undo must succeed; body = {body}");
        // A one-event operation, so its lost row leaves no half-recorded
        // operation behind for the replay guards to (rightly) refuse.
        create_side_cylinder(&state).await;
        match state.timeline_recorder.flush().await {
            Err(timeline_engine::FlushError::RecordingFailed(lost)) => {
                assert!(
                    lost.failures
                        .iter()
                        .any(|f| f.stage == timeline_engine::RecordFailureStage::Persist),
                    "the failed discard is reported as a persist failure: {lost:?}"
                );
                assert!(
                    lost.failures.iter().any(|f| f
                        .error
                        .contains("redo-tail discard this operation made in memory")
                        && f.error.contains("did NOT reach disk")
                        && !f.error.contains("  ")),
                    "the failure must say the discard did not reach disk either: {lost:?}"
                );
            }
            other => panic!("the failed discard must reach the flush; got {other:?}"),
        }
        create_cube(&state, 4.0).await;
        settle(&state).await;
        assert_eq!(
            rounded_volumes(&state).await.len(),
            3,
            "sanity: live, every operation after the undo holds"
        );
    }

    let state2 = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded_volumes(&state2).await,
        vec![64.0, 1000.0],
        "the operation persisted after the failed discard must be served (the one whose row was refused is lost, and was reported)"
    );
    assert!(
        !main_history_kinds(&state2)
            .await
            .iter()
            .any(|k| k.contains("cylinder")),
        "the discarded cylinder must not come back into main's history"
    );
    let body = undo_redo(&state2, "redo", Uuid::new_v4()).await;
    assert_eq!(
        body["success"], false,
        "the discarded cylinder must not be redoable; body = {body}"
    );
    let (s, status) = dispatch(&state2, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status 200; body = {status}");
    assert!(
        status["status"]["branch_faults"]
            .as_array()
            .is_some_and(|faults| faults
                .iter()
                .any(|f| f["kind"] == "redo_tail_discard_recovered")),
        "the correction must be named; body = {status}"
    );
    let row = open_db(&path)
        .await
        .load_branches(durability::DURABILITY_SESSION_ID)
        .await
        .expect("branch rows readable")
        .into_iter()
        .find(|row| row.branch_id == timeline_engine::BranchId::main().to_string())
        .expect("main has a row (the undo wrote its head)");
    assert!(
        row.data.get("applied_head").is_none(),
        "the recovered correction clears the stale head in the store; row = {:?}",
        row.data
    );
    assert!(
        row.data
            .get("discarded_sequences")
            .and_then(Value::as_array)
            .is_some_and(|d| !d.is_empty()),
        "the recovered correction records the discarded tail in the store; row = {:?}",
        row.data
    );

    // A later undo writes a new head; the old tail must not come back with it.
    let body = undo_redo(&state2, "undo", Uuid::new_v4()).await;
    assert_eq!(body["success"], true, "undo must succeed; body = {body}");
    drop(state2);
    let state3 = build_state(open_db(&path).await, true).await;
    assert!(
        !main_history_kinds(&state3)
            .await
            .iter()
            .any(|k| k.contains("cylinder")),
        "a later head write must not bring the discarded cylinder back"
    );
    // That undo took off the whole 4-cube (its create and its placement are
    // one action, and the action survives a restart): the cube alone, and
    // no cylinder either.
    assert_eq!(
        rounded_volumes(&state3).await,
        vec![1000.0],
        "no cylinder after the next restart either, and the 4-cube undone whole"
    );
}

// =====================================================================
// Sequence-number integrity across a quarantined boot (2026-11-04)
// =====================================================================
//
// Live defect: a quarantined boot rehydrates only the served prefix, so the
// timeline counter resumed at the first quarantined sequence and the next
// operation was persisted UNDER A SEQUENCE THE STORE ALREADY HOLDS. The boot
// loader then folded duplicate rows into a map keyed by sequence (last row
// wins, arbitrary order), assembling a history from several sessions and
// quarantining at the collision — which re-armed the counter at the same
// number. Measured on the dev database: 154 sequences duplicated, up to 10x.

/// Persist a copy of `template` under `seq` with a fresh id and `command_type`.
async fn inject_event_row(db: &Db, template: &TimelineEventData, seq: i64, command_type: &str) {
    let op = timeline_engine::Operation::Generic {
        command_type: command_type.to_string(),
        parameters: json!({}),
    };
    let new_id = Uuid::new_v4().to_string();
    let mut blob = template.data.clone();
    blob["operation"] = serde_json::to_value(&op).expect("op serializes");
    blob["sequence_number"] = json!(seq);
    blob["id"] = json!(new_id);
    let row = TimelineEventData {
        id: new_id,
        session_id: template.session_id.clone(),
        event_type: command_type.to_string(),
        user_id: template.user_id.clone(),
        timestamp: template.timestamp,
        data: blob,
        branch_id: template.branch_id.clone(),
        sequence_number: seq,
    };
    db.save_timeline_event(durability::DURABILITY_SESSION_ID, &row)
        .await
        .expect("inject event row");
}

async fn seed_one_box(path: &str) {
    let state = build_state(open_db(path).await, true).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({ "width": 6.0, "depth": 6.0, "height": 6.0 }),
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

#[tokio::test]
async fn an_operation_after_a_quarantined_boot_never_reuses_a_stored_sequence() {
    let path = temp_db_path();
    seed_one_box(&path).await;

    // An unreplayable event, then a clean-looking one behind it: the whole
    // tail from the first is quarantined on the next boot.
    let stored_max = {
        let db = open_db(&path).await;
        let events = db
            .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
            .await
            .expect("load persisted events");
        let template = events.last().expect("box events").clone();
        let max = template.sequence_number;
        inject_event_row(&db, &template, max + 1, "quarantine_probe_unknown_op").await;
        inject_event_row(&db, &template, max + 2, "quarantine_probe_unknown_op").await;
        max + 2
    };

    // Boot 2 (quarantined), then a new operation.
    {
        let state = build_state(open_db(&path).await, true).await;
        assert!(
            matches!(
                *state.durability_status.read().await,
                durability::DurabilityStatus::Quarantined { .. }
            ),
            "precondition: the injected tail quarantines"
        );
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 2.0, "depth": 2.0, "height": 2.0 }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "post-quarantine box must succeed; body = {body}"
        );
        state
            .timeline_recorder
            .flush()
            .await
            .expect("flush must succeed");
    }

    let db = open_db(&path).await;
    let events = db
        .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
        .await
        .expect("reload events");
    let mut seen = std::collections::HashMap::new();
    for e in &events {
        if let Some(prev) = seen.insert(e.sequence_number, e.event_type.clone()) {
            panic!(
                "sequence {} persisted twice ({prev} and {}) — a new operation reused a \
                 sequence the store already held",
                e.sequence_number, e.event_type
            );
        }
    }
    let new_min = events
        .iter()
        .filter(|e| e.event_type != "quarantine_probe_unknown_op")
        .map(|e| e.sequence_number)
        .filter(|s| *s > stored_max - 2)
        .min()
        .expect("the post-quarantine box was persisted");
    assert!(
        new_min > stored_max,
        "the new operation must be numbered after every stored sequence \
         (stored max {stored_max}, new op at {new_min})"
    );
}

#[tokio::test]
async fn duplicate_sequence_rows_are_a_typed_quarantine_never_a_silent_pick() {
    let path = temp_db_path();
    seed_one_box(&path).await;

    let dup_seq = {
        let db = open_db(&path).await;
        let events = db
            .load_all_timeline_events(durability::DURABILITY_SESSION_ID)
            .await
            .expect("load persisted events");
        let template = events.last().expect("box events").clone();
        let seq = template.sequence_number;
        // A second, different row claiming the SAME sequence as a real event.
        inject_event_row(&db, &template, seq, "duplicate_probe_op").await;
        seq
    };

    let state = build_state(open_db(&path).await, true).await;
    let (s, body) = dispatch(&state, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status must return 200; body = {body}");
    assert_eq!(
        body["status"]["state"], "quarantined",
        "two rows at one sequence must quarantine, not be resolved by read order; body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_kind"], "duplicate_sequence",
        "the quarantine must name the duplicate; body = {body}"
    );
    assert_eq!(
        body["status"]["first_break_sequence"].as_i64(),
        Some(dup_seq),
        "the break is at the duplicated sequence; body = {body}"
    );
}

/// A drawing survives a restart, with its edits. Before, the history recorded
/// the sheet's creation, its title block and its added views, but boot rebuilt
/// only the geometry: after a restart the part was back and every sheet was
/// gone.
#[tokio::test]
async fn a_drawing_and_its_edits_survive_restart() {
    let path = temp_db_path();
    let (drawing_id, total) = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, b) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({"width": 40.0, "depth": 30.0, "height": 10.0}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "box: {b}");
        let solid = b["solid_id"].as_u64().expect("solid id");
        let (s, created) = dispatch(
            &state,
            post(&format!("/api/parts/{solid}/drawing"), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "drawing: {created}");
        let drawing_id = created["id"].as_str().expect("drawing id").to_string();
        // A person signed in approves: the approver is their login.
        let (s, b) = dispatch_signed_in(
            &state,
            patch(
                &format!("/api/drawings/{drawing_id}/title-block"),
                json!({
                    "material": "S275",
                    "approved_by": "V. Sharma",
                    "general_tolerance": "iso 2768 m",
                }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "title block: {b}");
        // Text that is no general tolerance is refused and changes nothing.
        let (s, b) = dispatch(
            &state,
            patch(
                &format!("/api/drawings/{drawing_id}/title-block"),
                json!({ "general_tolerance": "0.1", "material": "wood" }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "a size with no unit: {b}");
        let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{drawing_id}"))).await;
        let front = sheet["views"]
            .as_array()
            .and_then(|vs| vs.iter().find(|v| v["projection"]["kind"] == "front"))
            .and_then(|v| v["id"].as_str())
            .expect("FRONT")
            .to_string();
        let (s, b) = dispatch(
            &state,
            post(
                &format!("/api/drawings/{drawing_id}/views"),
                json!({ "name": "LEFT", "like_view": front, "projection": {"kind": "left"} }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "add view: {b}");
        (drawing_id, flush_and_count(&state).await)
    };
    assert!(total > 0);

    let state2 = build_state(open_db(&path).await, true).await;
    let (s, sheet) = dispatch(&state2, get(&format!("/api/drawings/{drawing_id}"))).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "the sheet is back after the restart: {sheet}"
    );
    assert_eq!(
        sheet["title_block"]["material"], "S275",
        "{}",
        sheet["title_block"]
    );
    assert_eq!(sheet["title_block"]["approved_by"], "test-person");
    assert_eq!(sheet["title_block"]["general_tolerance"], "ISO 2768-m");
    assert!(
        sheet["views"]
            .as_array()
            .is_some_and(|vs| vs.iter().any(|v| v["name"] == "LEFT")),
        "the added view is back"
    );
}

/// A dimension edit survives a restart. The edit (a `param.mould` event) was
/// appended straight into the in-memory timeline, bypassing the recorder's
/// write-through: after a restart the part was back at its old size, the
/// edit gone from the stored history (live: Ø42 -> Ø40 on the mounting plate).
#[tokio::test]
async fn a_dimension_edit_survives_restart() {
    let path = temp_db_path();
    {
        let state = build_state(open_db(&path).await, true).await;
        let (_, b) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({"width": 20.0, "depth": 20.0, "height": 20.0}),
            ),
        )
        .await;
        let box_uuid = b["object"]["id"].as_str().expect("box").to_string();
        let (_, c) = dispatch(
            &state,
            post(
                "/api/geometry/cylinder",
                json!({"center": [0.0, 0.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 22.0}),
            ),
        )
        .await;
        let cyl_uuid = c["object"]["id"].as_str().expect("cyl").to_string();
        let (s, o) = dispatch(
            &state,
            post(
                "/api/geometry/boolean",
                json!({"operation": "difference", "object_a": box_uuid, "object_b": cyl_uuid}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{o}");
        let solid = o["solid_id"]
            .as_u64()
            .or_else(|| o["object"]["solid_id"].as_u64())
            .expect("result solid id");
        let (_, created) = dispatch(
            &state,
            post(&format!("/api/parts/{solid}/drawing"), json!({})),
        )
        .await;
        let drawing_id = created["id"].as_str().expect("drawing").to_string();
        let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{drawing_id}"))).await;
        let dim = sheet["views"]
            .as_array()
            .and_then(|vs| {
                vs.iter()
                    .flat_map(|v| v["dimensions"].as_array().cloned().unwrap_or_default())
                    .find(|d| {
                        d["kind"] == "diameter"
                            && (d["value"].as_f64().unwrap_or(0.0) - 6.0).abs() < 1e-6
                    })
            })
            .expect("the Ø6 bore");
        // A person signed in changes the part's value (rules audit B4).
        let (es, edited) = dispatch_signed_in(
            &state,
            post(
                &format!(
                    "/api/drawings/{drawing_id}/dimensions/{}",
                    dim["id"].as_str().unwrap()
                ),
                json!({ "value": 8.0 }),
            ),
        )
        .await;
        assert_eq!(es, StatusCode::OK, "{edited}");
        let _ = flush_and_count(&state).await;
    }

    let state2 = build_state(open_db(&path).await, true).await;
    let model = state2.model.read().await;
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
    assert!(!radii.is_empty(), "the bore exists after the restart");
    assert!(
        radii.iter().all(|r| (r - 4.0).abs() < 1e-6),
        "the edited bore (r 4) survives the restart: {radii:?}"
    );
}
