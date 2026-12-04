//! Evidence of the part's reading, recorded and rebuilt (plan Task 5): a
//! look and a section through the real routes, kept by the part key (its
//! model's scope and its persistent id) across a boolean, an undo and a
//! restart, never shared between two models, and bounded.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::durability_boot_tests::{build_state, open_db, temp_db_path};
use crate::guidance::{legacy_part_key, FACTS_CAP, MAX_LOOKS};
use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

fn request(method: Method, uri: &str, agent: Option<&str>, body: Option<Value>) -> Request<Body> {
    request_in(method, uri, agent, None, body)
}

/// A request, in the part document `part_doc` when given
/// (`X-Roshera-Part-Id`).
fn request_in(
    method: Method,
    uri: &str,
    agent: Option<&str>,
    part_doc: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(a) = agent {
        b = b.header("X-Roshera-Agent", a);
    }
    if let Some(p) = part_doc {
        b = b.header(crate::part_mgr::PART_ID_HEADER, p);
    }
    match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request builds")
}

async fn call(state: &AppState, req: Request<Body>) -> (StatusCode, Value) {
    let response = build_router(state.clone())
        .oneshot(req)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const AGENT: Option<&str> = Some("guide-test-agent");

/// A box in the legacy model: (part id, object uuid).
async fn a_box(state: &AppState) -> (u32, String) {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            AGENT,
            Some(json!({ "width": 60.0, "depth": 40.0, "height": 20.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    (
        b["solid_id"].as_u64().expect("solid_id") as u32,
        b["object"]["id"].as_str().expect("uuid").to_string(),
    )
}

async fn look_in(
    state: &AppState,
    part: u32,
    view: &str,
    agent: Option<&str>,
    part_doc: Option<&str>,
) -> Value {
    let (s, b) = call(
        state,
        request_in(
            Method::GET,
            &format!("/api/agent/parts/{part}/render?mode=ids&size=128&{view}"),
            agent,
            part_doc,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

async fn look(state: &AppState, part: u32, view: &str, agent: Option<&str>) -> Value {
    look_in(state, part, view, agent, None).await
}

/// The one solid of the legacy model.
async fn only_solid(state: &AppState) -> u32 {
    let model = state.model.read().await;
    let ids: Vec<u32> = model.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "one solid: {ids:?}");
    ids[0]
}

/// A look is recorded, and the faces it showed count as seen.
#[tokio::test]
async fn a_look_is_recorded_and_its_faces_count_as_seen() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let b = look(&state, part, "view=top", AGENT).await;
    assert_eq!(b["guidance"]["recorded"], true, "{}", b["guidance"]);
    let newly = b["guidance"]["newly_seen"].as_u64().expect("newly_seen");
    assert!(newly >= 1, "{}", b["guidance"]);
    let key = legacy_part_key(&state, part).await;
    assert!(key.contains("/pid:"), "keyed by the persistent id: {key}");
    let e = state.guidance.evidence(&key);
    assert_eq!(e.seen.len() as u64, newly);
    assert_eq!(e.looks.len(), 1);
    let entries = state.audit_log.entries();
    assert!(entries.iter().any(|x| x.kind == "guidance.look"
        && x.params["part"] == key.as_str()
        && x.params["by"]["agent"] == "guide-test-agent"));
}

/// A section records the faces it cut.
#[tokio::test]
async fn a_section_records_the_faces_it_cuts() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let (s, b) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/agent/parts/{part}/section?px=0&py=0&pz=0&nx=1&ny=0&nz=0"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["guidance"]["recorded"], true, "{}", b["guidance"]);
    let cut = state
        .guidance
        .evidence(&legacy_part_key(&state, part).await)
        .cut;
    assert_eq!(
        cut.len(),
        4,
        "the X plane cuts the four faces along X: {cut:?}"
    );
}

/// The evidence comes back from the audit log when the document opens
/// again, under the key the REBOOTED state gives the part: a restart
/// replays the part with a fresh object uuid, and its evidence is found.
/// (Review fix 1: the earlier test looked the evidence up by the old uuid,
/// which no caller on the rebooted state holds.)
///
/// Mutations: skip the rebuild at boot -> the rebooted index is empty ->
/// RED; key the evidence by an identity the replay mints afresh (the
/// solid's address in its model, standing for the object uuid) -> the
/// rebooted key finds nothing -> RED.
#[tokio::test]
async fn evidence_is_rebuilt_from_the_audit_log() {
    let path = temp_db_path();
    let (key_before, before) = {
        let state = build_state(open_db(&path).await, true).await;
        let (part, _) = a_box(&state).await;
        look(&state, part, "view=top", AGENT).await;
        look(&state, part, "az=200&el=-30", AGENT).await;
        state.audit_log.flush().await.expect("audit entries stored");
        let key = legacy_part_key(&state, part).await;
        (key.clone(), state.guidance.evidence(&key))
    };
    assert!(!before.seen.is_empty());
    let state = build_state(open_db(&path).await, true).await;
    let part = only_solid(&state).await;
    let key = legacy_part_key(&state, part).await;
    assert_eq!(key, key_before, "the part key survives the replay");
    assert_eq!(
        state.guidance.evidence(&key),
        before,
        "the same evidence after a restart"
    );
}

/// An undo replays the document: the part that stays keeps its key and its
/// evidence.
///
/// Mutation: key by an identity the replay mints afresh -> RED.
#[tokio::test]
async fn evidence_survives_an_undo() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    look(&state, part, "view=top", AGENT).await;
    let key = legacy_part_key(&state, part).await;
    let before = state.guidance.evidence(&key);
    assert!(!before.seen.is_empty());
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/cylinder",
            AGENT,
            Some(json!({ "center": [200.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "radius": 5.0, "height": 30.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/timeline/undo",
            AGENT,
            Some(json!({ "session_id": session.to_string() })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let part = only_solid(&state).await;
    assert_eq!(legacy_part_key(&state, part).await, key);
    assert_eq!(state.guidance.evidence(&key), before);
}

/// Two part documents each holding a box made by its own first event (each
/// model numbers its own events, so the two boxes have the same solid id
/// AND the same persistent id) never share evidence: the part key carries
/// the model's scope.
///
/// Mutation: drop the scope from the key -> the second document's look
/// lands on the first's evidence -> RED.
#[tokio::test]
async fn two_models_never_share_a_part_key() {
    use geometry_engine::primitives::topology_builder::{GeometryId, TopologyBuilder};
    let state = make_test_state().await;
    let mut docs = Vec::new();
    for name in ["left", "right"] {
        let (s, b) = call(
            &state,
            request(
                Method::POST,
                "/api/parts",
                AGENT,
                Some(json!({ "name": name })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let id = uuid::Uuid::parse_str(b["id"].as_str().expect("part document id")).expect("uuid");
        let handle = state.parts.get(&id).expect("the part document");
        let (solid, pid) = {
            let mut model = handle.write().await;
            model.set_event_key(Some("evt:1".into()));
            let g = TopologyBuilder::new(&mut model)
                .create_box_3d(60.0, 40.0, 20.0)
                .expect("box");
            model.set_event_key(None);
            let GeometryId::Solid(s) = g else {
                panic!("a solid: {g:?}")
            };
            (s, model.solid_pid(s))
        };
        docs.push((id, handle, solid, pid));
    }
    assert_eq!(
        (docs[0].2, docs[0].3),
        (docs[1].2, docs[1].3),
        "fixture: the same solid and persistent id in both models"
    );
    let mut keys = Vec::new();
    for (i, (id, handle, solid, _)) in docs.iter().enumerate() {
        let view = if i == 0 { "view=top" } else { "view=front" };
        look_in(&state, *solid, view, AGENT, Some(&id.to_string())).await;
        keys.push(
            crate::guidance::part_key_of(
                &crate::part_mgr::ModelKey::Part { id: *id },
                handle,
                *solid,
            )
            .await,
        );
    }
    assert_ne!(keys[0], keys[1], "two models, two keys");
    assert_eq!(state.guidance.evidence(&keys[0]).looks.len(), 1);
    assert_eq!(state.guidance.evidence(&keys[1]).looks.len(), 1);
}

/// A boolean mints a new part id and keeps the base's persistent id: the
/// evidence stays with the part, the bore's faces are unseen and the kept
/// faces seen.
///
/// Mutation: key the evidence by part id -> the new part has none -> RED.
#[tokio::test]
async fn evidence_survives_a_boolean_and_new_faces_are_unseen() {
    let state = make_test_state().await;
    let (part, uuid) = a_box(&state).await;
    for view in [
        "view=top",
        "view=front",
        "view=right",
        "az=225&el=-35",
        "az=135&el=35",
    ] {
        look(&state, part, view, AGENT).await;
    }
    let key = legacy_part_key(&state, part).await;
    let seen_before = state.guidance.evidence(&key).seen;
    let (s, cyl) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/cylinder",
            AGENT,
            Some(json!({ "center": [0.0, 0.0, -15.0], "axis": [0.0, 0.0, 1.0], "radius": 5.0, "height": 30.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{cyl}");
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/boolean",
            AGENT,
            Some(json!({ "operation": "difference", "object_a": uuid,
                         "object_b": cyl["object"]["id"] })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let new_part = b["solid_id"].as_u64().expect("solid_id") as u32;
    assert_ne!(new_part, part, "a boolean mints a new part id");
    assert_eq!(
        legacy_part_key(&state, new_part).await,
        key,
        "and keeps the part key"
    );

    let document_id = state.active_document.read().await.clone();
    let facts = crate::guidance::facts_for_part(
        &state,
        &state.model,
        &crate::part_mgr::ModelKey::Legacy { document_id },
        new_part,
    )
    .await
    .expect("facts");
    let pf = facts.part.clone().expect("part facts");
    let bore: Vec<String> = pf
        .faces
        .iter()
        .filter(|f| f.kind == "cylinder")
        .map(|f| f.key())
        .collect();
    assert!(!bore.is_empty(), "fixture: the bore");
    for k in &bore {
        assert!(
            !facts.evidence.seen.contains(k),
            "the new bore face {k} is unseen"
        );
    }
    let kept: BTreeSet<String> = pf
        .faces
        .iter()
        .map(|f| f.key())
        .filter(|k| seen_before.contains(k))
        .collect();
    assert!(kept.len() >= 4, "the box's kept faces stay seen: {kept:?}");
    let unseen = geometry_engine::guidance::check("unseen_faces").expect("check")(
        &facts,
        &json!({ "ignore_area_fraction": 0.002, "ignore_blends": true }),
    );
    assert_eq!(unseen.len(), 1);
    for k in &bore {
        if pf.outside_visible.contains(k) {
            assert!(unseen[0].elements.contains(k));
        }
    }
}

/// A person's look is kept, but counts for no rule addressed to the agent.
#[tokio::test]
async fn a_person_looking_does_not_satisfy_an_agent_rule() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let b = look(&state, part, "view=top", None).await;
    assert_eq!(b["guidance"]["recorded"], true, "{}", b["guidance"]);
    let e = state
        .guidance
        .evidence(&legacy_part_key(&state, part).await);
    assert_eq!(e.looks.len(), 1, "the person's look is kept");
    assert!(e.seen.is_empty(), "and satisfies nothing: {:?}", e.seen);
}

/// Recording a look costs ONE face-id render, at 256 px, whatever the size
/// of the image asked for.
#[tokio::test]
async fn recording_a_look_renders_once_at_256px() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let before = state.guidance.look_renders.load(Ordering::SeqCst);
    look(&state, part, "view=iso", AGENT).await;
    assert_eq!(
        state.guidance.look_renders.load(Ordering::SeqCst),
        before + 1
    );
    assert_eq!(state.guidance.last_look_px.load(Ordering::SeqCst), 256);
    assert_eq!(
        state.guidance.facts_computed.load(Ordering::SeqCst),
        0,
        "a look never computes the part's facts"
    );
}

/// `az` and `el` go together: one without the other is refused, naming the
/// missing one; both look from there.
#[tokio::test]
async fn render_part_accepts_az_el_and_rejects_a_missing_partner() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let (s, b) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/agent/parts/{part}/render?az=30"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["parameter"], "el", "{b}");
    let b = look(&state, part, "az=30&el=-60", AGENT).await;
    assert_eq!(b["guidance"]["recorded"], true);
}

/// A look's audit entry holds only the faces it NEWLY showed (the seen set
/// is a union, so the deltas replay exactly): the same look twice stores
/// none the second time, and the rebuilt index is the same.
///
/// Mutation: store every face the look showed -> the second entry is not
/// empty -> RED.
#[tokio::test]
async fn a_look_stores_only_the_faces_it_newly_showed() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    look(&state, part, "view=top", AGENT).await;
    let b = look(&state, part, "view=top", AGENT).await;
    assert_eq!(b["guidance"]["newly_seen"], 0, "{}", b["guidance"]);
    let looks: Vec<_> = state
        .audit_log
        .entries()
        .into_iter()
        .filter(|e| e.kind == "guidance.look")
        .collect();
    assert_eq!(looks.len(), 2);
    assert!(
        !looks[0].params["pids"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "{}",
        looks[0].params
    );
    assert_eq!(looks[1].params["pids"], json!([]), "{}", looks[1].params);
    let key = legacy_part_key(&state, part).await;
    let live = state.guidance.evidence(&key);
    state.guidance.rebuild(&state.audit_log.entries());
    assert_eq!(
        state.guidance.evidence(&key),
        live,
        "the deltas replay exactly"
    );
}

/// The index keeps the last [`MAX_LOOKS`] looks; the seen set keeps every
/// face.
///
/// Mutation: drop the cap -> more looks kept -> RED.
#[tokio::test]
async fn the_looks_kept_are_capped_and_the_seen_set_is_not() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    look(&state, part, "view=top", AGENT).await;
    let key = legacy_part_key(&state, part).await;
    let first = state.guidance.evidence(&key).seen;
    for i in 0..MAX_LOOKS + 3 {
        look(&state, part, &format!("az={}&el=20", 10 * i), AGENT).await;
    }
    let e = state.guidance.evidence(&key);
    assert_eq!(e.looks.len(), MAX_LOOKS);
    assert!(first.is_subset(&e.seen), "every face seen stays seen");
}

/// The part-facts cache holds at most [`FACTS_CAP`] entries, the least
/// recently used out first.
///
/// Mutation: drop the eviction -> the cache grows past the cap -> RED.
#[tokio::test]
async fn the_part_facts_cache_is_bounded() {
    let state = make_test_state().await;
    let (part, _) = a_box(&state).await;
    let pf = {
        let model = state.model.read().await;
        Arc::new(geometry_engine::guidance::part_facts(&model, part).expect("the box's facts"))
    };
    let key = |i: usize| (format!("doc:t/pid:{i}"), "digest".to_string(), None);
    for i in 0..FACTS_CAP + 5 {
        state.guidance.remember(key(i), Arc::clone(&pf));
    }
    assert_eq!(state.guidance.facts_len(), FACTS_CAP);
    assert!(
        state
            .guidance
            .cached("doc:t/pid:0", "digest", None)
            .is_none(),
        "the least recently used went first"
    );
    assert!(state
        .guidance
        .cached(&format!("doc:t/pid:{}", FACTS_CAP + 4), "digest", None)
        .is_some());
}
