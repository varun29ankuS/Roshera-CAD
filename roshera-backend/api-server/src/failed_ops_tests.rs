//! A refused, failed or halted operation leaves the model as it was: no new
//! solid, no uuid mapping, no timeline step, no broadcast.
//!
//! CADGenBench run 101 ended with 28 stray bodies. Its agent was pinned to a
//! part (`X-Roshera-Part-Id`), undid six steps, was told
//! `model_reconciled: true`, and still found the bodies in `list_parts`: an
//! undo rebuilt the document's model only, never the pinned part's -- and
//! `cad_program`'s rollback is made of undos. The other leaks are routes that
//! changed the live model step by step and answered an error later.
//!
//! Every test compares the whole state before and after ([`World`]).

#![cfg(test)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

/// Everything a failed operation must leave alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct World {
    /// The addressed model's solids and names.
    solids: Vec<(u32, Option<String>)>,
    /// Vertices, edges, loops, faces, shells (an orphan shows here).
    topology: [usize; 5],
    uuids: Vec<(Uuid, u32)>,
    /// The timeline's steps on the live branch: sequence and kind.
    steps: Vec<(u64, String)>,
}

async fn world(state: &AppState, part: Option<Uuid>) -> World {
    let steps = crate::csketch::live_events(state)
        .await
        .iter()
        .map(|e| {
            (
                e.sequence_number,
                crate::handlers::timeline::operation_kind(&e.operation),
            )
        })
        .collect();
    let handle = match part {
        Some(p) => state.parts.get(&p).expect("the part is registered"),
        None => state.model.clone(),
    };
    let model = handle.read().await;
    let mut solids: Vec<_> = model
        .solids
        .iter()
        .map(|(id, s)| (id, s.name.clone()))
        .collect();
    solids.sort();
    let mut uuids: Vec<_> = state
        .uuid_to_local
        .iter()
        .map(|e| (*e.key(), *e.value()))
        .collect();
    uuids.sort();
    World {
        solids,
        topology: [
            model.vertices.len(),
            model.edges.len(),
            model.loops.len(),
            model.faces.len(),
            model.shells.len(),
        ],
        uuids,
        steps,
    }
}

async fn send(
    state: &AppState,
    part: Option<Uuid>,
    method: Method,
    uri: &str,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(p) = part {
        b = b.header(crate::part_mgr::PART_ID_HEADER, p.to_string());
    }
    let request = match payload {
        Some(p) => b
            .header("content-type", "application/json")
            .body(Body::from(p.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request builds");
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body reads");
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, body)
}

async fn post(state: &AppState, part: Option<Uuid>, uri: &str, p: Value) -> (StatusCode, Value) {
    send(state, part, Method::POST, uri, Some(p)).await
}

/// A box; its object uuid and kernel id.
async fn a_box(state: &AppState, part: Option<Uuid>, edge: f64, at: [f64; 3]) -> (Uuid, u32) {
    let (status, body) = post(
        state,
        part,
        "/api/geometry/box",
        json!({ "width": edge, "depth": edge, "height": edge, "center": at }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "setup box; {body}");
    let uuid = Uuid::parse_str(body["object"]["id"].as_str().expect("object id")).expect("uuid");
    (uuid, body["solid_id"].as_u64().expect("solid id") as u32)
}

async fn a_part(state: &AppState) -> Uuid {
    let (status, body) = post(state, None, "/api/parts", json!({ "name": "run 101" })).await;
    assert_eq!(status, StatusCode::OK, "setup part; {body}");
    Uuid::parse_str(body["id"].as_str().expect("part id")).expect("uuid")
}

/// Every frame broadcast so far that mentions `needle` (the broadcaster is
/// shared by parallel tests, so a frame is matched by a name only this test
/// uses).
fn frames_naming(rx: &mut tokio::sync::broadcast::Receiver<String>, needle: &str) -> Vec<String> {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(frame) if frame.contains(needle) => {
                out.push(frame.chars().take(160).collect());
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return out,
        }
    }
}

/// One undo of the document.
async fn undo(state: &AppState, part: Option<Uuid>, session: Uuid) -> Value {
    let (status, body) = post(
        state,
        part,
        "/api/timeline/undo",
        json!({ "session_id": session.to_string() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "undo answers; {body}");
    body
}

async fn solids_of(state: &AppState, part: Uuid) -> Vec<u32> {
    let handle = state.parts.get(&part).expect("part");
    let model = handle.read().await;
    let mut ids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    ids.sort_unstable();
    ids
}

// ── Run 101: undo and clear on a pinned part ───────────────────────────

/// Run 101 #33 and #56: a cylinder and a box intersected in a pinned part,
/// then undone. Every body goes, from the part and from the document's model
/// (which the undo used to fill with the part's bodies), and a redo brings
/// the result back under the uuid the agent holds.
#[tokio::test]
async fn undo_in_a_pinned_part_takes_its_bodies_back() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    let before = world(&state, Some(part)).await;
    let (status, cyl) = post(
        &state,
        Some(part),
        "/api/geometry/cylinder",
        json!({ "center": [0, 0, 0], "radius": 100, "height": 30, "name": "outer_cyl_200" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cyl}");
    let (status, bx) = post(
        &state,
        Some(part),
        "/api/geometry/box",
        json!({ "center": [0, 0, 0], "width": 220, "depth": 120, "height": 30, "name": "outer_box_120" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bx}");
    let (a, b) = (cyl["object"]["id"].clone(), bx["object"]["id"].clone());
    let (status, cut) = post(
        &state,
        Some(part),
        "/api/geometry/boolean",
        json!({ "operation": "intersection", "object_a": a, "object_b": b }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cut}");
    let built = world(&state, Some(part)).await;
    assert_eq!(built.solids.len(), 1, "one body: the intersection");

    let session = Uuid::new_v4();
    // The union undone: both operands are back, under their own uuids.
    let answer = undo(&state, Some(part), session).await;
    assert_eq!(answer["success"], true, "{answer}");
    let one_back = world(&state, Some(part)).await;
    assert_eq!(
        one_back.solids.len(),
        2,
        "the operands are back: {one_back:?}"
    );
    let ids: Vec<String> = one_back.uuids.iter().map(|(u, _)| u.to_string()).collect();
    for u in [&a, &b] {
        assert!(
            ids.contains(&u.as_str().unwrap().to_string()),
            "operand {u} is addressable again; have {ids:?}"
        );
    }

    for _ in 0..2 {
        let answer = undo(&state, Some(part), session).await;
        assert_eq!(answer["success"], true, "{answer}");
    }
    let after = world(&state, Some(part)).await;
    assert_eq!(after.solids, before.solids, "the part holds no body");
    assert_eq!(after.uuids, before.uuids, "no uuid is left mapped");
    assert_eq!(
        state.model.read().await.solids.len(),
        0,
        "the undo put none of the part's bodies in the document's model"
    );

    for _ in 0..3 {
        let (status, body) = post(
            &state,
            Some(part),
            "/api/timeline/redo",
            json!({ "session_id": session.to_string() }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["success"], true, "{body}");
    }
    let redone = world(&state, Some(part)).await;
    assert_eq!(redone.solids, built.solids, "redo restores the same body");
    assert_eq!(redone.uuids, built.uuids, "under the same uuid");
}

/// Undoing one part's step touches neither another part nor the document.
#[tokio::test]
async fn undo_in_one_part_leaves_the_others_alone() {
    let state = make_test_state().await;
    let (doc_box, _) = a_box(&state, None, 5.0, [0.0; 3]).await;
    let other = a_part(&state).await;
    a_box(&state, Some(other), 7.0, [0.0; 3]).await;
    let mine = a_part(&state).await;
    a_box(&state, Some(mine), 9.0, [0.0; 3]).await;
    let (doc_before, other_before) = (
        world(&state, None).await.solids,
        world(&state, Some(other)).await.solids,
    );
    let answer = undo(&state, Some(mine), Uuid::new_v4()).await;
    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(solids_of(&state, mine).await, Vec::<u32>::new());
    assert_eq!(world(&state, Some(other)).await.solids, other_before);
    assert_eq!(world(&state, None).await.solids, doc_before);
    assert!(state.get_local_id(&doc_box).is_some(), "its uuid stays");
}

/// Run 101 #76: the history is cleared and answers `model_reconciled: true`,
/// so the part it built is empty too.
#[tokio::test]
async fn clearing_the_history_empties_the_pinned_part() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    a_box(&state, Some(part), 10.0, [0.0; 3]).await;
    let (status, body) = post(
        &state,
        Some(part),
        "/api/timeline/clear",
        json!({ "session_id": Uuid::new_v4().to_string() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["model_reconciled"], true, "{body}");
    let after = world(&state, Some(part)).await;
    assert_eq!(after.solids, vec![], "nothing in the part");
    assert_eq!(after.uuids, vec![], "nothing mapped");
}

// ── Routes that changed the live model before they failed ─────────────

/// A box is made at the origin, then placed: a frame that cannot be placed
/// (parallel axes) fails after the solid was made.
#[tokio::test]
async fn a_box_that_cannot_be_placed_leaves_nothing() {
    let state = make_test_state().await;
    let before = world(&state, None).await;
    let mut rx = crate::geometry_broadcaster().subscribe();
    let name = format!("unplaceable-{}", Uuid::new_v4());
    let (status, body) = post(
        &state,
        None,
        "/api/geometry/box",
        json!({ "width": 4, "depth": 4, "height": 4, "name": name,
                "u_axis": [1, 0, 0], "v_axis": [1, 0, 0] }),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "it must refuse; {body}");
    assert_eq!(world(&state, None).await, before);
    assert_eq!(frames_naming(&mut rx, &name), Vec::<String>::new());
}

/// Per-edge radius profiles run one kernel fillet per edge: when the second
/// is refused, the first is taken back.
#[tokio::test]
async fn a_fillet_refused_on_its_second_edge_leaves_the_first_sharp() {
    let state = make_test_state().await;
    let (uuid, _) = a_box(&state, None, 20.0, [0.0; 3]).await;
    // Two edges with no shared vertex.
    let (first, second) = {
        let model = state.model.read().await;
        let mut edges: Vec<_> = model
            .edges
            .iter()
            .map(|(id, e)| (id, e.start_vertex, e.end_vertex))
            .collect();
        edges.sort();
        let (e0, a, b) = edges[0];
        let far = edges
            .iter()
            .find(|(_, c, d)| ![a, b].contains(c) && ![a, b].contains(d))
            .expect("a disjoint edge");
        (e0, far.0)
    };
    let before = world(&state, None).await;
    let (status, body) = post(
        &state,
        None,
        "/api/geometry/fillet",
        json!({ "object": uuid.to_string(), "edges": [first, second], "radii": [
            { "kind": "linear", "start": 1.0, "end": 2.0 },
            { "kind": "linear", "start": 60.0, "end": 70.0 },
        ] }),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "the second radius cannot fit; {body}"
    );
    assert!(
        body.to_string().contains(&second.to_string()),
        "it is the SECOND edge that is refused, after the first was rounded: {body}"
    );
    assert_eq!(world(&state, None).await, before, "refusal: {body}");
}

/// A sketch cut builds its cutter first: when the cut is refused (it would
/// remove the whole body), the cutter goes too.
#[tokio::test]
async fn a_refused_sketch_cut_leaves_no_cutter() {
    let state = make_test_state().await;
    let (target, _) = a_box(&state, None, 4.0, [0.0; 3]).await;
    let (status, sketch) = post(
        &state,
        None,
        "/api/sketch",
        json!({ "plane": "xy", "tool": "rectangle" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sketch}");
    let id = sketch["id"].as_str().expect("sketch id").to_string();
    for p in [[-20.0, -20.0], [20.0, 20.0]] {
        let (status, body) = post(
            &state,
            None,
            &format!("/api/sketch/{id}/point"),
            json!({ "point": p }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let before = world(&state, None).await;
    let (status, body) = post(
        &state,
        None,
        &format!("/api/sketch/{id}/extrude_cut"),
        json!({ "distance": 50.0, "target_id": target.to_string() }),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "nothing would be left; {body}");
    assert_eq!(world(&state, None).await, before, "refusal: {body}");
}

/// A delete the kernel cannot do is an error: nothing is unmapped and no
/// `delete_solid` step claims it happened.
#[tokio::test]
async fn a_delete_that_fails_is_not_recorded_as_done() {
    let state = make_test_state().await;
    let ghost = Uuid::new_v4();
    state.register_id_mapping(ghost, 4242);
    let before = world(&state, None).await;
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/geometry/{ghost}"),
        None,
    )
    .await;
    assert_ne!(status, StatusCode::OK, "there is no such solid; {body}");
    assert_eq!(world(&state, None).await, before);
}

/// Two models number their solids alike. A delete by number in the document
/// takes the document's body and its uuid, never the part's.
#[tokio::test]
async fn a_delete_by_number_never_takes_another_models_uuid() {
    let state = make_test_state().await;
    let (doc_uuid, doc_id) = a_box(&state, None, 3.0, [0.0; 3]).await;
    let part = a_part(&state).await;
    let (part_uuid, part_id) = a_box(&state, Some(part), 6.0, [0.0; 3]).await;
    assert_eq!(doc_id, part_id, "setup: both models number from the start");
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/agent/parts/{doc_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        state.get_local_id(&doc_uuid),
        None,
        "the deleted body's uuid"
    );
    assert_eq!(
        state.get_local_id(&part_uuid),
        Some(part_id),
        "the part's body keeps its uuid"
    );
    assert_eq!(solids_of(&state, part).await, vec![part_id]);
}

/// A delete by uuid takes the body the uuid names, in the model that owns
/// it, whatever part the request is pinned to.
#[tokio::test]
async fn a_delete_by_uuid_takes_the_body_the_uuid_names() {
    let state = make_test_state().await;
    let (_, doc_id) = a_box(&state, None, 3.0, [0.0; 3]).await;
    let part = a_part(&state).await;
    let (part_uuid, part_id) = a_box(&state, Some(part), 6.0, [0.0; 3]).await;
    assert_eq!(doc_id, part_id);
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/geometry/{part_uuid}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(solids_of(&state, part).await, Vec::<u32>::new());
    assert!(
        state.model.read().await.solids.get(doc_id).is_some(),
        "the document's body with the same number stays"
    );
}

/// The steps of a deleted part stay in the history; an undo in the document
/// does not bring its bodies back there.
#[tokio::test]
async fn an_undo_never_puts_a_deleted_parts_bodies_in_the_document() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    a_box(&state, Some(part), 6.0, [0.0; 3]).await;
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/parts/{part}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    a_box(&state, None, 3.0, [0.0; 3]).await;
    let answer = undo(&state, None, Uuid::new_v4()).await;
    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(world(&state, None).await.solids, vec![]);
}

/// A deleted part takes its bodies' uuids with it: left mapped, one of them
/// would name the document's body of the same number.
#[tokio::test]
async fn a_deleted_part_leaves_no_uuid_behind() {
    let state = make_test_state().await;
    let (_, doc_id) = a_box(&state, None, 3.0, [0.0; 3]).await;
    let before = world(&state, None).await;
    let part = a_part(&state).await;
    let (part_uuid, part_id) = a_box(&state, Some(part), 6.0, [0.0; 3]).await;
    assert_eq!(doc_id, part_id);
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/parts/{part}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(world(&state, None).await.uuids, before.uuids);
    let (status, body) = send(
        &state,
        None,
        Method::DELETE,
        &format!("/api/geometry/{part_uuid}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(world(&state, None).await.solids, before.solids);
}

/// A rolled-back transaction takes its bodies out of the scene and the
/// history, not only out of the kernel store.
#[tokio::test]
async fn a_rolled_back_transaction_leaves_no_body_uuid_or_history() {
    let state = make_test_state().await;
    let before = world(&state, None).await;
    let (_, tx) = post(&state, None, "/api/tx/begin", json!({})).await;
    let tx = tx["tx_id"].as_str().expect("tx id").to_string();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry")
        .header("content-type", "application/json")
        .header(crate::transactions::TX_ID_HEADER, &tx)
        .body(Body::from(
            json!({ "shape_type": "sphere", "parameters": { "radius": 5.0 } }).to_string(),
        ))
        .unwrap();
    let made = build_router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(made.status(), StatusCode::OK);
    let (status, body) = post(&state, None, &format!("/api/tx/{tx}/rollback"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = world(&state, None).await;
    assert_eq!(after.solids, before.solids);
    assert_eq!(after.topology, before.topology, "no orphan topology");
    assert_eq!(after.uuids, before.uuids, "no uuid of a removed body");
    let events = crate::csketch::live_events(&state).await;
    let mut replayed = geometry_engine::primitives::topology_builder::BRepModel::new();
    timeline_engine::replay::rebuild_model_from_events(&mut replayed, &events);
    assert_eq!(
        replayed.solids.len(),
        0,
        "a restart does not bring the rolled-back body back"
    );
}

// ── Every modelling route, failed at its last moment ───────────────────

/// Two overlapping boxes, a sketch with a rectangle (both sketch systems),
/// and a finished sketch step: enough for every route below to succeed.
struct Bench {
    a: Uuid,
    b: Uuid,
    edges: Vec<u32>,
    top: u32,
    csketch: Uuid,
    click: String,
    step: u64,
}

async fn bench(state: &AppState, part: Option<Uuid>) -> Bench {
    let (a, a_id) = a_box(state, part, 20.0, [0.0; 3]).await;
    let (b, _) = a_box(state, part, 20.0, [10.0, 3.0, 5.0]).await;
    let handle = match part {
        Some(p) => state.parts.get(&p).unwrap(),
        None => state.model.clone(),
    };
    let (edges, top) = {
        let model = handle.read().await;
        let solid = model.solids.get(a_id).unwrap();
        let shell = model.shells.get(solid.outer_shell).unwrap();
        let mut faces = shell.faces.clone();
        faces.sort_unstable();
        let top = *faces
            .iter()
            .find(|f| {
                let face = model.faces.get(**f).unwrap();
                face.normal_at(0.5, 0.5, &model.surfaces).unwrap().z > 0.9
            })
            .expect("a top face");
        // The first box's twelve edges are the lowest-numbered.
        let mut edges: Vec<u32> = model.edges.iter().map(|(id, _)| id).collect();
        edges.sort_unstable();
        (edges, top)
    };
    let csketch = rectangle_csketch(state);
    let (s, sk) = post(
        state,
        part,
        "/api/sketch",
        json!({ "plane": "xy", "tool": "rectangle" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{sk}");
    let click = sk["id"].as_str().unwrap().to_string();
    for p in [[2.0, 2.0], [6.0, 6.0]] {
        let (s, body) = post(
            state,
            part,
            &format!("/api/sketch/{click}/point"),
            json!({ "point": p }),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
    }
    let (s, fin) = post(
        state,
        part,
        &format!("/api/csketch/{csketch}/finish"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{fin}");
    Bench {
        a,
        b,
        edges,
        top,
        csketch,
        click,
        step: fin["sequence"].as_u64().unwrap(),
    }
}

/// An unconstrained rectangle sketch from (2, 0) to (6, 4).
fn rectangle_csketch(state: &AppState) -> Uuid {
    use geometry_engine::sketch2d::Point2d;
    let id = state.csketches.create(crate::part_mgr::ModelKey::Legacy {
        document_id: crate::durability::DURABILITY_SESSION_ID.to_string(),
    });
    let sketch = state.csketches.get(&id).expect("sketch exists");
    let p: Vec<_> = [(2.0, 0.0), (6.0, 0.0), (6.0, 4.0), (2.0, 4.0)]
        .iter()
        .map(|&(x, y)| sketch.add_point(Point2d::new(x, y)))
        .collect();
    for i in 0..4 {
        sketch.add_line(p[i], p[(i + 1) % 4]).expect("a side");
    }
    id.0
}

/// Each route that makes or changes a body, with a request that succeeds.
fn modelling_routes(b: &Bench) -> Vec<(String, Value)> {
    let ring = |z: f64| -> Vec<[f64; 3]> {
        (0..12)
            .map(|i| {
                let t = f64::from(i) * std::f64::consts::TAU / 12.0;
                [4.0 * t.cos(), 4.0 * t.sin(), z]
            })
            .collect()
    };
    let a = b.a.to_string();
    let r = |uri: &str, p: Value| (uri.to_string(), p);
    vec![
        r(
            "/api/geometry",
            json!({ "shape_type": "sphere", "parameters": { "radius": 3 } }),
        ),
        r(
            "/api/geometry/box",
            json!({ "width": 3, "depth": 3, "height": 3, "name": "b" }),
        ),
        r(
            "/api/geometry/cylinder",
            json!({ "radius": 3, "height": 3, "name": "c" }),
        ),
        r(
            "/api/geometry/cone",
            json!({ "base_radius": 3, "top_radius": 1, "height": 3 }),
        ),
        r(
            "/api/geometry/revolve",
            json!({ "profile": [[2, 0], [5, 0], [5, 8], [2, 8]] }),
        ),
        r(
            "/api/geometry/nurbs_loft",
            json!({ "sections": [ring(0.0), ring(10.0)] }),
        ),
        r(
            "/api/geometry/height_field",
            json!({ "size": [8, 6], "heights": [[2, 3], [4, 3]] }),
        ),
        r(
            "/api/geometry/scaled_loft",
            json!({ "outer": [[0, 0], [4, 0], [0, 4]], "height": 3, "scale": 0.5 }),
        ),
        r(
            "/api/geometry/path_sweep",
            json!({
                "outer": [{ "kind": "circle", "center": [0, 0], "radius": 1 }],
                "path": { "control_points": [[0, 0, 0], [0, 0, 5], [3, 0, 9], [8, 0, 9]] },
            }),
        ),
        r(
            "/api/geometry/extrude",
            json!({ "profile": [[0, 0, 0], [4, 0, 0], [0, 4, 0]], "distance": 3 }),
        ),
        r(
            "/api/geometry/face/extrude",
            json!({ "object_uuid": a, "face_id": b.top, "distance": 2 }),
        ),
        r(
            "/api/geometry/shell",
            json!({ "object": a, "thickness": 2, "faces_to_remove": [b.top] }),
        ),
        r(
            "/api/geometry/mirror",
            json!({ "object": a, "plane_normal": [1, 0, 0] }),
        ),
        r(
            "/api/geometry/fillet",
            json!({ "object": a, "edges": [b.edges[0]], "radius": 1 }),
        ),
        r(
            "/api/geometry/chamfer",
            json!({ "object": a, "edges": [b.edges[0]], "distance": 1 }),
        ),
        r(
            "/api/geometry/transform",
            json!({ "object": a, "translation": [1, 2, 3],
            "rotation": { "axis": [0, 0, 1], "angle": 0.5 } }),
        ),
        r(
            "/api/geometry/pattern/linear",
            json!({ "object": a, "direction": [1, 0, 0], "spacing": 50, "count": 3 }),
        ),
        r(
            "/api/geometry/pattern/circular",
            json!({ "object": a, "axis_origin": [200, 0, 0], "axis": [0, 0, 1], "count": 3 }),
        ),
        r(
            "/api/geometry/boolean",
            json!({ "operation": "union", "object_a": a, "object_b": b.b.to_string() }),
        ),
        r(
            "/api/geometry/sketch-extrude",
            json!({ "from_sketch": b.step, "distance": 4 }),
        ),
        r(
            &format!("/api/csketch/{}/extrude", b.csketch),
            json!({ "distance": 5 }),
        ),
        r(
            &format!("/api/csketch/{}/revolve", b.csketch),
            json!({ "axis_origin": [0, 0], "axis_direction": [0, 1] }),
        ),
        r(
            &format!("/api/sketch/{}/extrude", b.click),
            json!({ "distance": 5, "consume": false }),
        ),
        r(
            &format!("/api/sketch/{}/revolve", b.click),
            json!({ "axis_origin": [0, 0, 0], "axis_direction": [0, 1, 0], "consume": false }),
        ),
        r(
            &format!("/api/sketch/{}/extrude_cut", b.click),
            json!({ "distance": 5, "target_id": a, "consume": false }),
        ),
    ]
}

/// Each modelling route, in the document and in a pinned part: an operation
/// that fails after everything it does has been done -- the solid built,
/// placed, meshed, its steps recorded -- leaves the model, the uuids and the
/// history exactly as before; the same request then succeeds, so the failure
/// was the injected one and nothing it left behind is in the way.
#[tokio::test]
async fn no_modelling_route_leaves_anything_when_it_fails() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let routes = {
        let state = make_test_state().await;
        modelling_routes(&bench(&state, None).await).len()
    };
    for pinned in [false, true] {
        for i in 0..routes {
            let state = make_test_state().await;
            let part = if pinned {
                Some(a_part(&state).await)
            } else {
                None
            };
            let (uri, payload) = modelling_routes(&bench(&state, part).await).swap_remove(i);
            let before = world(&state, part).await;
            let reached = std::sync::Arc::new(AtomicUsize::new(0));
            let (status, body) = crate::atomic_op::fault::FAIL_AT_COMMIT
                .scope(
                    std::sync::Arc::clone(&reached),
                    post(&state, part, &uri, payload.clone()),
                )
                .await;
            assert!(
                reached.load(Ordering::SeqCst) > 0,
                "{uri} (pinned: {pinned}) does not commit through atomic_op/bounded_exec; {body}"
            );
            assert_ne!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(
                world(&state, part).await,
                before,
                "{uri} (pinned: {pinned})"
            );

            let (status, body) = post(&state, part, &uri, payload).await;
            assert_eq!(status, StatusCode::OK, "{uri} (pinned: {pinned}): {body}");
            let after = world(&state, part).await;
            assert_ne!(after.steps, before.steps, "{uri} recorded its step");
            // Undoing it brings the bodies and uuids back: what the route
            // recorded is the whole of what it did.
            let answer = undo(&state, part, Uuid::new_v4()).await;
            assert_eq!(
                answer["success"], true,
                "{uri} (pinned: {pinned}): {answer}"
            );
            let undone = world(&state, part).await;
            assert_eq!(
                undone.solids, before.solids,
                "{uri} (pinned: {pinned}) undone"
            );
            assert_eq!(
                undone.uuids, before.uuids,
                "{uri} (pinned: {pinned}) undone"
            );
        }
    }
}

/// The kernel operations `source` runs on a model it holds the write guard
/// of, outside `atomic_op` / `bounded_exec`: `file:line function: code`.
fn direct_mutations(file: &str, source: &str) -> Vec<String> {
    const MUTATORS: &[&str] = &[
        "TopologyBuilder::new(",
        "transform_solid(",
        "deep_clone_solid(",
        "extrude_",
        "revolve_",
        "nurbs_loft(",
        "height_field_solid(",
        "scaled_loft(",
        "path_sweep(",
        "kernel_boolean(",
        "kernel_fillet(",
        "kernel_chamfer(",
        "kernel_mirror(",
        "kernel_offset_solid(",
        "_apply(",
        "_copy(",
        "boolean_operation(",
        "build_loop_edges(",
        "merge_solids_into(",
        "merge_solids_by(",
        "solids.remove(",
        "delete_solid(",
    ];
    // The canonical deletion, which the kernel rolls back itself, and the
    // previews, which put back the snapshot they took.
    const ALLOWED: &[(&str, &str)] = &[
        ("delete_solid_core", "delete_solid("),
        ("preview_face_extrude", "extrude_"),
        ("preview_operation", "_apply("),
        ("preview_operation", "_copy("),
    ];
    let mut found = Vec::new();
    let mut function = "";
    let lines: Vec<&str> = source.lines().collect();
    for (n, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        if let Some((_, rest)) = line.split_once("fn ") {
            if !code.starts_with("//") && line.len() - code.len() == 0 {
                function = rest.split(['(', '<']).next().unwrap_or("");
            }
        }
        if code.starts_with("//") || !code.contains(".write().await") {
            continue;
        }
        let indent = line.len() - code.len();
        for held in lines[n + 1..].iter().take(120) {
            let inner = held.trim_start();
            if !inner.is_empty() && held.len() - inner.len() < indent {
                break; // the guard's block closed
            }
            if inner.starts_with("//") {
                continue;
            }
            for m in MUTATORS {
                if inner.contains(m) && !ALLOWED.contains(&(function, m)) {
                    found.push(format!("{file}:{} {function}: {inner}", n + 1));
                }
            }
        }
    }
    found
}

/// No handler changes the live model with a kernel operation outside the
/// wrapper.
#[test]
fn modelling_handlers_change_the_model_only_through_the_wrapper() {
    // The scan sees the shape it is for.
    let old_shape = "async fn mirror_solid(\n    {\n        let mut model = model_handle.write().await;\n        \
                     mirror_apply(&mut model, &plan)?;\n    }\n";
    assert_eq!(direct_mutations("x.rs", old_shape).len(), 1);

    let found: Vec<String> = [
        ("main.rs", include_str!("main.rs")),
        ("sketch.rs", include_str!("sketch.rs")),
        ("csketch.rs", include_str!("csketch.rs")),
        (
            "message_handlers.rs",
            include_str!("protocol/message_handlers.rs"),
        ),
    ]
    .into_iter()
    .flat_map(|(file, source)| direct_mutations(file, source))
    .collect();
    assert!(
        found.is_empty(),
        "kernel operations on the live model outside atomic_op / bounded_exec:\n{}",
        found.join("\n")
    );
}

/// The background sweep of an expired transaction is the same rollback.
#[tokio::test]
async fn an_expired_transaction_is_taken_back_whole() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    // The document's body carries the same number as the transaction's.
    let (doc, _) = a_box(&state, None, 3.0, [0.0; 3]).await;
    let before = world(&state, Some(part)).await;
    let (_, tx) = post(&state, None, "/api/tx/begin", json!({})).await;
    let tx = Uuid::parse_str(tx["tx_id"].as_str().unwrap()).unwrap();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/geometry")
        .header("content-type", "application/json")
        .header(crate::transactions::TX_ID_HEADER, tx.to_string())
        .header(crate::part_mgr::PART_ID_HEADER, part.to_string())
        .body(Body::from(
            json!({ "shape_type": "sphere", "parameters": { "radius": 5.0 } }).to_string(),
        ))
        .unwrap();
    let made = build_router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(made.status(), StatusCode::OK);
    assert_eq!(solids_of(&state, part).await.len(), 1);
    state.transactions.age_past_ttl(tx);
    crate::sweep_expired_transactions(&state).await;
    let after = world(&state, Some(part)).await;
    assert_eq!((after.solids, after.uuids), (before.solids, before.uuids));
    assert!(
        state.get_local_id(&doc).is_some() && state.model.read().await.solids.len() == 1,
        "the document's body of the same number stays"
    );
}

/// An import whose parts landed but could not be certified answers an error
/// and leaves none of them: they had no uuid, so nothing could name them.
#[tokio::test]
async fn an_import_that_cannot_be_certified_leaves_no_bodies() {
    use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
    let state = make_test_state().await;
    let before = world(&state, None).await;
    let mut file = BRepModel::new();
    TopologyBuilder::new(&mut file)
        .create_box_3d(6.0, 6.0, 6.0)
        .expect("box builds");
    let path = std::env::temp_dir().join(format!("failed-import-{}.step", Uuid::new_v4()));
    export_engine::formats::step::export_brep_to_step(&file, &path)
        .await
        .expect("STEP export");
    let (status, body) = post(
        &state,
        None,
        "/api/geometry/import_step",
        json!({ "path": path.to_string_lossy(), "name": crate::atomic_op::fault::FAILING_IMPORT }),
    )
    .await;
    let _ = std::fs::remove_file(&path);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let after = world(&state, None).await;
    assert_eq!(
        (after.solids, after.topology, after.uuids),
        (before.solids, before.topology, before.uuids)
    );
}

/// A pinned part whose first bodies were made in another document's history
/// is not rebuilt from the rest: the undo is refused and nothing moves.
#[tokio::test]
async fn a_part_begun_in_another_document_is_not_half_rebuilt() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    a_box(&state, Some(part), 4.0, [0.0; 3]).await;
    crate::documents::activate(&state, "another-document").await;
    a_box(&state, Some(part), 6.0, [0.0; 3]).await;
    let before = world(&state, Some(part)).await;
    assert_eq!(before.solids.len(), 2, "setup");
    let answer = undo(&state, Some(part), Uuid::new_v4()).await;
    assert_eq!(answer["success"], false, "{answer}");
    assert_eq!(
        answer["details"]["kind"], "part_history_incomplete",
        "{answer}"
    );
    assert_eq!(world(&state, Some(part)).await, before);
}

/// An edit of a pinned part's recorded size changes the part, and puts
/// nothing in the document (the edit's rebuild is the undo's).
#[tokio::test]
async fn an_edit_of_a_parts_step_changes_the_part_and_not_the_document() {
    let state = make_test_state().await;
    let part = a_part(&state).await;
    let (status, made) = post(
        &state,
        Some(part),
        "/api/geometry/cylinder",
        json!({ "radius": 10, "height": 30 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let before = world(&state, Some(part)).await;
    let step = crate::csketch::live_events(&state)
        .await
        .iter()
        .find(|e| crate::handlers::timeline::operation_kind(&e.operation) == "create_cylinder_3d")
        .map(|e| e.id.to_string())
        .expect("the cylinder's step");
    let (status, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        crate::durability_boot_tests::post(
            "/api/timeline/mould",
            json!({ "target_event_id": step, "parameter": "radius", "value": 20.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = world(&state, Some(part)).await;
    assert_eq!(
        (after.solids.clone(), after.uuids),
        (before.solids, before.uuids)
    );
    let handle = state.parts.get(&part).unwrap();
    let volume = handle
        .write()
        .await
        .calculate_solid_volume(after.solids[0].0)
        .expect("volume");
    let expected = std::f64::consts::PI * 400.0 * 30.0;
    assert!(
        (volume - expected).abs() < 0.01 * expected,
        "radius 20 now: {volume} against {expected}"
    );
    assert_eq!(state.model.read().await.solids.len(), 0);
}

/// Two edges of a box rounded edge by edge, then the radius edited in the
/// history: one radius is set on both edges; two different ones are refused
/// naming them, with nothing changed.
#[tokio::test]
async fn an_edit_of_a_fillets_radius_reaches_every_edge_or_is_refused() {
    for radii in [[1.0, 1.0], [1.0, 2.0]] {
        let state = make_test_state().await;
        let (uuid, solid) = a_box(&state, None, 20.0, [0.0; 3]).await;
        // The four edges along x share no vertex; any two will do.
        let edges: Vec<u32> = {
            let model = state.model.read().await;
            let x = |v: u32| model.vertices.get(v).expect("vertex").position[0];
            let mut e: Vec<u32> = model
                .edges
                .iter()
                .filter(|(_, e)| (x(e.start_vertex) - x(e.end_vertex)).abs() > 1.0)
                .map(|(id, _)| id)
                .collect();
            e.sort_unstable();
            e.truncate(2);
            e
        };
        let (status, body) = post(
            &state,
            None,
            "/api/geometry/fillet",
            json!({ "object": uuid.to_string(), "edges": edges, "radii": radii }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let step = crate::csketch::live_events(&state)
            .await
            .iter()
            .find(|e| crate::handlers::timeline::operation_kind(&e.operation) == "fillet_edges")
            .map(|e| e.id.to_string())
            .expect("the fillet's step");
        let before = world(&state, None).await;
        let (status, body) = crate::durability_boot_tests::dispatch_signed_in(
            &state,
            crate::durability_boot_tests::post(
                "/api/timeline/mould",
                json!({ "target_event_id": step, "parameter": "radius", "value": 3.0 }),
            ),
        )
        .await;
        if radii[0] != radii[1] {
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(body["kind"], "NotOneSize", "{body}");
            let why = body["reason"].as_str().unwrap_or_default();
            assert!(why.contains("1.0") && why.contains("2.0"), "{body}");
            assert_eq!(world(&state, None).await, before);
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        let volume = state
            .model
            .write()
            .await
            .calculate_solid_volume(solid)
            .expect("volume");
        let sliver = 1.0 - std::f64::consts::FRAC_PI_4;
        let expected = 8000.0 - 2.0 * sliver * 9.0 * 20.0;
        assert!((volume - expected).abs() < 1e-6, "{volume} for {expected}");
    }
}

/// A chamfer of one distance: editing it changes both sides, and the second
/// distance is refused naming the first, with nothing changed.
#[tokio::test]
async fn an_edit_of_a_chamfer_sets_both_sides_or_is_refused() {
    let state = make_test_state().await;
    let (uuid, solid) = a_box(&state, None, 20.0, [0.0; 3]).await;
    let edge = {
        let model = state.model.read().await;
        let edge = model.edges.iter().map(|(id, _)| id).min();
        edge.expect("an edge")
    };
    let (status, body) = post(
        &state,
        None,
        "/api/geometry/chamfer",
        json!({ "object": uuid.to_string(), "edges": [edge], "distance": 2.0 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let step = crate::csketch::live_events(&state)
        .await
        .iter()
        .find(|e| crate::handlers::timeline::operation_kind(&e.operation) == "chamfer_edges")
        .map(|e| e.id.to_string())
        .expect("the chamfer's step");
    for (key, refused, taken_off) in [("distance2", true, 2.0), ("distance1", false, 3.0)] {
        let (status, body) = crate::durability_boot_tests::dispatch_signed_in(
            &state,
            crate::durability_boot_tests::post(
                "/api/timeline/mould",
                json!({ "target_event_id": step, "parameter": key, "value": 3.0 }),
            ),
        )
        .await;
        if refused {
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            let why = body["reason"].as_str().unwrap_or_default();
            assert!(why.contains("distance1"), "{body}");
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let volume = state
            .model
            .write()
            .await
            .calculate_solid_volume(solid)
            .expect("volume");
        let expected = 8000.0 - 0.5 * taken_off * taken_off * 20.0;
        assert!((volume - expected).abs() < 1e-6, "{volume} for {expected}");
    }
}
