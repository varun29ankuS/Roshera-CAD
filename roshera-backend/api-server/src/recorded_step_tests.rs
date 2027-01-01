//! Blackboard round R (2026-12-22): every modelling route answers the
//! timeline step it recorded (`recorded_step`), and every certificate carries
//! a content-hash id (`certificate_json`).
//!
//! The disconnection gate (backend CLAUDE.md): the new `sequence` and
//! `certificate_id` fields are asserted on the PRODUCTION routes, through the
//! live router -- not on the helper alone.

use crate::recorded_step::{action_of, recorded_step};
use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use geometry_engine::operations::recorder::{OperationRecorder as _, RecordedOperation};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
use serde_json::{json, Value};
use timeline_engine::recorder_bridge::ACTION_OVERRIDE;
use tower::ServiceExt;
use uuid::Uuid;

async fn dispatch(state: &AppState, request: Request<Body>) -> (StatusCode, Value) {
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router must produce a response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body must be finite");
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("response body must be JSON")
    };
    (status, body)
}

fn post(uri: &str, payload: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri.to_string())
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .expect("static request must build")
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri.to_string())
        .body(Body::empty())
        .expect("static request must build")
}

/// Every event on the recorder's branch, settled, oldest first.
async fn branch_events(state: &AppState) -> Vec<timeline_engine::TimelineEvent> {
    state
        .timeline_recorder
        .settle()
        .await
        .expect("recorder settles");
    let branch = state.timeline_recorder.branch_id();
    let mut events = state
        .timeline
        .read()
        .await
        .get_branch_events(&branch, None, None)
        .expect("branch exists");
    events.sort_by_key(|e| e.sequence_number);
    events
}

/// The step a reply names must be THIS request's last event:
/// - it is on the branch and carries an action;
/// - no event of that action comes after it (the finished state, not the
///   first of several);
/// - every event after `previous` up to it is of that action (sequential
///   requests: everything this request recorded, and nothing else).
///
/// Returns `(step, events of the action)`.
async fn assert_step_of_this_request(
    state: &AppState,
    what: &str,
    status: StatusCode,
    body: &Value,
    previous: u64,
) -> (u64, usize) {
    assert_eq!(status, StatusCode::OK, "{what} must succeed; body = {body}");
    let step = body["sequence"].as_u64().unwrap_or_else(|| {
        panic!(
            "{what}: the reply must carry its timeline step `sequence`; body keys = {:?}",
            body.as_object().map(|m| m.keys().collect::<Vec<_>>())
        )
    });
    assert!(
        step > previous,
        "{what}: step {step} must come after the previous request's {previous}"
    );
    let events = branch_events(state).await;
    let at = events
        .iter()
        .find(|e| e.sequence_number == step)
        .unwrap_or_else(|| panic!("{what}: step {step} names no event on the branch"));
    let action = action_of(at)
        .unwrap_or_else(|| panic!("{what}: the event at step {step} carries no action"));
    let mine: Vec<u64> = events
        .iter()
        .filter(|e| action_of(e) == Some(action))
        .map(|e| e.sequence_number)
        .collect();
    assert_eq!(
        mine.iter().max(),
        Some(&step),
        "{what}: the step must be the action's LAST event; action events = {mine:?}"
    );
    for e in events
        .iter()
        .filter(|e| e.sequence_number > previous && e.sequence_number <= step)
    {
        assert_eq!(
            action_of(e),
            Some(action),
            "{what}: event {} between the previous request and this step belongs to another action",
            e.sequence_number
        );
    }
    (step, mine.len())
}

/// The three edges meeting at the box corner `(x, y, z)` in the legacy model.
async fn corner_edges(state: &AppState, x: f64, y: f64, z: f64) -> Vec<EdgeId> {
    let model = state.model.read().await;
    let vertex = model
        .vertices
        .iter()
        .find_map(|(id, v)| {
            let p = v.position;
            ((p[0] - x).abs() < 1e-7 && (p[1] - y).abs() < 1e-7 && (p[2] - z).abs() < 1e-7)
                .then_some(id)
        })
        .expect("the box corner vertex exists");
    model
        .edges
        .iter()
        .filter(|(_, e)| e.start_vertex == vertex || e.end_vertex == vertex)
        .map(|(id, _)| id)
        .collect()
}

fn rectangle_csketch(state: &AppState, x0: f64) -> geometry_engine::sketch2d::SketchId {
    use geometry_engine::sketch2d::Point2d;
    let sid = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&sid).expect("sketch exists");
    let a = sketch.add_point(Point2d::new(x0, 0.0));
    let b = sketch.add_point(Point2d::new(x0 + 4.0, 0.0));
    let c = sketch.add_point(Point2d::new(x0 + 4.0, 10.0));
    let d = sketch.add_point(Point2d::new(x0, 10.0));
    sketch.add_line(a, b).expect("a-b");
    sketch.add_line(b, c).expect("b-c");
    sketch.add_line(c, d).expect("c-d");
    sketch.add_line(d, a).expect("d-a");
    sid
}

fn ring(n: usize, radius: f64, z: f64) -> Value {
    Value::Array(
        (0..n)
            .map(|i| {
                let t = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                json!([radius * t.cos(), radius * t.sin(), z])
            })
            .collect(),
    )
}

/// THE ROUTE GATE: each modelling route the Blackboard writes a row for
/// answers `sequence`, and it is that request's own last event.
#[tokio::test]
async fn every_modelling_route_answers_the_step_it_recorded() {
    let state = make_test_state().await;
    let mut last = 0u64;

    // Box: built, then placed -- two events, one action; the step is the
    // placement (the finished box), never the first.
    let (s, box_a) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({"width": 10.0, "depth": 10.0, "height": 10.0}),
        ),
    )
    .await;
    let (step, n) = assert_step_of_this_request(&state, "box", s, &box_a, last).await;
    assert!(
        n >= 2,
        "a box records its build and its placement; got {n} event(s), so max = min proves nothing"
    );
    last = step;
    let box_a_uuid = box_a["object"]["id"]
        .as_str()
        .expect("box uuid")
        .to_string();

    let (s, cyl) = dispatch(
        &state,
        post(
            "/api/geometry/cylinder",
            json!({"radius": 2.0, "height": 20.0, "center": [0.0, 0.0, -5.0]}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "cylinder", s, &cyl, last)
        .await
        .0;
    let cyl_uuid = cyl["object"]["id"]
        .as_str()
        .expect("cylinder uuid")
        .to_string();

    let (s, b) = dispatch(&state, post("/api/geometry", json!({"shape_type": "sphere", "parameters": {"radius": 3.0}, "position": [30.0, 0.0, 0.0]}))).await;
    last = assert_step_of_this_request(&state, "sphere", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(&state, post("/api/geometry/cone", json!({"center": [60.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "base_radius": 4.0, "top_radius": 1.0, "height": 6.0}))).await;
    last = assert_step_of_this_request(&state, "cone", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(&state, post("/api/geometry/revolve", json!({"profile": [[2.0, 0.0], [5.0, 0.0], [5.0, 8.0], [2.0, 8.0]], "axis_origin": [90.0, 0.0, 0.0], "axis_direction": [0.0, 0.0, 1.0]}))).await;
    last = assert_step_of_this_request(&state, "revolve", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/nurbs_loft",
            json!({"sections": [ring(12, 4.0, 0.0), ring(12, 4.0, 10.0)]}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "nurbs_loft", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/height_field",
            json!({"origin": [120.0, 0.0, 0.0], "size": [8.0, 6.0], "heights": [[2.0, 3.0], [4.0, 3.0]]}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "height_field", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/scaled_loft",
            json!({"origin": [140.0, 0.0, 0.0], "outer": [[0.0, 0.0], [4.0, 0.0], [0.0, 4.0]], "height": 3.0, "scale": 0.5}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "scaled_loft", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/path_sweep",
            json!({
                "outer": [{"kind": "circle", "center": [0.0, 0.0], "radius": 1.0}],
                "path": {"control_points": [[160.0, 0.0, 0.0], [160.0, 0.0, 5.0], [163.0, 0.0, 9.0], [168.0, 0.0, 9.0]]},
            }),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "path_sweep", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": box_a_uuid, "object_b": cyl_uuid}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "boolean", s, &b, last)
        .await
        .0;

    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/transform",
            json!({"object": box_a_uuid, "translation": [0.0, 0.0, 1.0]}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "transform", s, &b, last)
        .await
        .0;

    // Fillet, chamfer and shell, each on a fresh box of its own.
    for (i, (route, extra)) in [
        ("/api/geometry/fillet", json!({"radius": 1.0})),
        ("/api/geometry/chamfer", json!({"distance": 1.0})),
        ("/api/geometry/shell", json!({"thickness": 1.0})),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 200.0 + 50.0 * i as f64;
        let (s, bx) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({"width": 10.0, "depth": 10.0, "height": 10.0, "center": [x, 0.0, 0.0]}),
            ),
        )
        .await;
        last = assert_step_of_this_request(&state, "box (operand)", s, &bx, last)
            .await
            .0;
        let uuid = bx["object"]["id"].as_str().expect("box uuid").to_string();
        let mut payload = extra;
        payload["object"] = json!(uuid);
        if route != "/api/geometry/shell" {
            let edges = corner_edges(&state, x + 5.0, 5.0, 10.0).await;
            payload["edges"] = json!([edges[0]]);
        }
        let (s, b) = dispatch(&state, post(route, payload)).await;
        last = assert_step_of_this_request(&state, route, s, &b, last)
            .await
            .0;
    }

    // Import: a one-box STEP file on disk.
    let mut fresh = BRepModel::new();
    TopologyBuilder::new(&mut fresh)
        .create_box_3d(6.0, 6.0, 6.0)
        .expect("box builds");
    let path = std::env::temp_dir().join(format!("roshera_recorded_step_{}.step", Uuid::new_v4()));
    export_engine::formats::step::export_brep_to_step(&fresh, &path)
        .await
        .expect("STEP export");
    let (s, b) = dispatch(
        &state,
        post(
            "/api/geometry/import_step",
            json!({"path": path.to_string_lossy()}),
        ),
    )
    .await;
    let _ = std::fs::remove_file(&path);
    last = assert_step_of_this_request(&state, "import_step", s, &b, last)
        .await
        .0;

    // Sketch extrude and revolve (psketch_extrude / psketch_revolve).
    let sid = rectangle_csketch(&state, 400.0);
    let (s, b) = dispatch(
        &state,
        post(
            &format!("/api/csketch/{}/extrude", sid.0),
            json!({"distance": 5.0}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "csketch extrude", s, &b, last)
        .await
        .0;
    let sid = rectangle_csketch(&state, 2.0);
    let (s, b) = dispatch(
        &state,
        post(
            &format!("/api/csketch/{}/revolve", sid.0),
            json!({"axis_origin": [0.0, 0.0], "axis_direction": [0.0, 1.0]}),
        ),
    )
    .await;
    last = assert_step_of_this_request(&state, "csketch revolve", s, &b, last)
        .await
        .0;

    // The click-draft sketch extrude (MCP sketch_extrude).
    let (s, sk) = dispatch(
        &state,
        post("/api/sketch", json!({"plane": "xy", "tool": "rectangle"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "sketch session; body = {sk}");
    let id = sk["id"].as_str().expect("sketch id").to_string();
    for p in [[500.0, 0.0], [510.0, 10.0]] {
        let (s, b) = dispatch(
            &state,
            post(&format!("/api/sketch/{id}/point"), json!({"point": p})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "sketch point; body = {b}");
    }
    let (s, b) = dispatch(
        &state,
        post(
            &format!("/api/sketch/{id}/extrude"),
            json!({"distance": 5.0}),
        ),
    )
    .await;
    assert_step_of_this_request(&state, "sketch extrude", s, &b, last).await;
}

/// The lookup answers the ACTION's last event, never merely the newest on the
/// branch: another action recorded after it does not move it. No action in
/// scope answers nothing.
#[tokio::test]
async fn recorded_step_follows_the_action_not_the_newest_event() {
    let state = make_test_state().await;
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    ACTION_OVERRIDE.sync_scope(a, || {
        for kind in ["test.a1", "test.a2"] {
            state
                .timeline_recorder
                .record(RecordedOperation::new(kind))
                .expect("recorded");
        }
    });
    ACTION_OVERRIDE.sync_scope(b, || {
        state
            .timeline_recorder
            .record(RecordedOperation::new("test.b1"))
            .expect("recorded");
    });
    let events = branch_events(&state).await;
    let seq_of = |kind: &str| {
        events
            .iter()
            .find(|e| matches!(&e.operation, timeline_engine::Operation::Generic { command_type, .. } if command_type == kind))
            .map(|e| e.sequence_number)
            .unwrap_or_else(|| panic!("{kind} is on the branch"))
    };
    let (a1, a2, b1) = (seq_of("test.a1"), seq_of("test.a2"), seq_of("test.b1"));
    assert!(a1 < a2 && a2 < b1, "recorded in order: {a1} {a2} {b1}");

    assert_eq!(
        ACTION_OVERRIDE.scope(a, recorded_step(&state)).await,
        Some(a2),
        "a's LAST event, not b's newer one, not a's first"
    );
    assert_eq!(
        ACTION_OVERRIDE.scope(b, recorded_step(&state)).await,
        Some(b1)
    );
    assert_eq!(
        ACTION_OVERRIDE
            .scope(Uuid::new_v4(), recorded_step(&state))
            .await,
        None,
        "an action that recorded nothing has no step"
    );
    assert_eq!(
        recorded_step(&state).await,
        None,
        "no action in scope: nothing is guessed"
    );
}

// ── Certificate id ──────────────────────────────────────────────────────────

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The id is the SHA-256 of the certificate's own content (every field but
/// the id), so anyone holding the certificate can recompute it.
fn assert_content_hash(what: &str, cert: &Value) -> String {
    let id = cert["certificate_id"]
        .as_str()
        .unwrap_or_else(|| {
            panic!("{what}: the certificate must carry `certificate_id`; cert = {cert}")
        })
        .to_string();
    let mut content = cert.clone();
    if let Some(map) = content.as_object_mut() {
        map.remove("certificate_id");
    }
    let bytes = serde_json::to_vec(&content).expect("certificate serializes");
    assert_eq!(
        id,
        format!("sha256:{}", sha256_hex(&bytes)),
        "{what}: the id is the hash of the content"
    );
    id
}

/// The ambient certificate on a create reply and the explicit one
/// (`verify_part` reads `/perception?full=1`) carry the same id for the same
/// unchanged solid; a change to the solid changes it.
#[tokio::test]
async fn certificates_carry_a_content_hash_id() {
    let state = make_test_state().await;
    let (s, bx) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({"width": 10.0, "depth": 10.0, "height": 10.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box; body = {bx}");
    let ambient = assert_content_hash("box reply", &bx["perception"]["cert"]);
    let solid = bx["solid_id"].as_u64().expect("solid id");

    let (s, p1) = dispatch(
        &state,
        get(&format!("/api/agent/parts/{solid}/perception?full=1")),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "perception; body = {p1}");
    let first = assert_content_hash("perception", &p1["cert"]);
    let (_, p2) = dispatch(
        &state,
        get(&format!("/api/agent/parts/{solid}/perception?full=1")),
    )
    .await;
    assert_eq!(
        first,
        assert_content_hash("perception again", &p2["cert"]),
        "same solid, same id"
    );
    assert_eq!(
        first, ambient,
        "the ambient and explicit certificates of one solid are one certificate"
    );

    let uuid = bx["object"]["id"].as_str().expect("box uuid").to_string();
    let edges = corner_edges(&state, 5.0, 5.0, 10.0).await;
    let (s, f) = dispatch(
        &state,
        post(
            "/api/geometry/fillet",
            json!({"object": uuid, "edges": [edges[0]], "radius": 1.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "fillet; body = {f}");
    let after = assert_content_hash("fillet reply", &f["perception"]["cert"]);
    assert_ne!(
        after, first,
        "a filleted box certifies to other content, so another id"
    );
}

/// The chapter (feature row) whose recorded steps include `step`, searched
/// with instances, as the app's `featureAt` does.
fn chapter_with<'a>(chapters: &'a [Value], step: u64) -> Option<&'a Value> {
    chapters.iter().find_map(|c| {
        let own = c["events"]
            .as_array()
            .is_some_and(|e| e.iter().any(|s| s.as_u64() == Some(step)));
        if own {
            Some(c)
        } else {
            c["instances"]
                .as_array()
                .and_then(|i| chapter_with(i, step))
        }
    })
}

/// "Edit this step" opens the feature whose chapter holds the row's step. The
/// step is the request's LAST event -- a box's placement, a name -- so it
/// must still fall in that operation's OWN chapter (placement and names fold
/// into what they place and name), never in a "transform" or "set_name" row.
#[tokio::test]
async fn the_step_falls_in_the_operations_own_feature() {
    let state = make_test_state().await;
    let (s, plate) = dispatch(
        &state,
        post(
            "/api/geometry/box",
            json!({"width": 20.0, "depth": 20.0, "height": 10.0, "name": "plate"}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "box; body = {plate}");
    let plate_uuid = plate["object"]["id"].as_str().expect("uuid").to_string();
    let (s, bore) = dispatch(
        &state,
        post(
            "/api/geometry/cylinder",
            json!({"radius": 2.0, "height": 30.0, "center": [0.0, 0.0, -5.0]}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "cylinder; body = {bore}");
    let bore_uuid = bore["object"]["id"].as_str().expect("uuid").to_string();
    let (s, cut) = dispatch(
        &state,
        post(
            "/api/geometry/boolean",
            json!({"operation": "difference", "object_a": plate_uuid, "object_b": bore_uuid}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "boolean; body = {cut}");
    let edges = corner_edges(&state, 10.0, 10.0, 10.0).await;
    let (s, round) = dispatch(
        &state,
        post(
            "/api/geometry/fillet",
            json!({"object": plate_uuid, "edges": [edges[0]], "radius": 1.0}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "fillet; body = {round}");

    let (s, served) = dispatch(&state, get("/api/timeline/chapters/main")).await;
    assert_eq!(s, StatusCode::OK, "chapters; body = {served}");
    let chapters = served["chapters"].as_array().expect("chapters");
    for (what, reply, kind) in [
        ("named box", &plate, "box"),
        ("boolean", &cut, "hole"),
        ("fillet", &round, "fillet"),
    ] {
        let step = reply["sequence"].as_u64().expect("the reply's step");
        let chapter = chapter_with(chapters, step)
            .unwrap_or_else(|| panic!("{what}: step {step} is in no chapter; chapters = {served}"));
        assert_eq!(
            chapter["kind"], kind,
            "{what}: step {step} must open its own feature; chapter = {chapter}"
        );
    }
}
