//! The part graph over the wire (plan Tasks 6, 7, 9; spec D7, §11): a
//! target is declared, certified and approved by a logged-in person only;
//! every geometry call on a targeted part is made for a node of it; each
//! result carries the bounded delta of what the kernel measured.
//!
//! Every gate is a Cedar rule (`policy/policies/part_graph.cedar`); each
//! refusal test asserts the rule that refused it by id.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::auth_middleware::AuthPosture;
use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

const AGENT: &str = "part-graph-test-agent";

/// How a request identifies itself.
#[derive(Clone)]
enum Who {
    /// No credential header (the dev bypass, under InsecureDevBypass).
    Nobody,
    /// An agent: `X-Roshera-Agent`, plus the credential when one is held.
    Agent(Option<String>),
    /// A person with this `Authorization` value.
    Person(String),
}

struct Call<'a> {
    method: Method,
    uri: &'a str,
    who: Who,
    part: Option<&'a str>,
    node: Option<&'a str>,
    body: Option<Value>,
}

async fn send(state: &AppState, c: Call<'_>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(c.method).uri(c.uri);
    match &c.who {
        Who::Nobody => {}
        Who::Agent(cred) => {
            b = b.header("X-Roshera-Agent", AGENT);
            if let Some(cred) = cred {
                b = b.header("Authorization", cred);
            }
        }
        Who::Person(cred) => b = b.header("Authorization", cred),
    }
    if let Some(p) = c.part {
        b = b.header("X-Roshera-Part-Id", p);
    }
    if let Some(n) = c.node {
        b = b.header("X-Roshera-Node", n);
    }
    let req = match c.body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request builds");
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

/// A state that requires a credential, so a login session, an API key and
/// an agent are told apart.
async fn login_state() -> AppState {
    let mut state = make_test_state().await;
    state.auth_posture = AuthPosture::Required;
    state
}

fn bearer(state: &AppState, user: &str) -> String {
    let token = state
        .session_manager
        .auth_manager()
        .create_token(
            user,
            None,
            vec!["user".to_string()],
            session_manager::PrincipalKind::Human,
        )
        .expect("token mints");
    format!("Bearer {}", token.token)
}

/// A new part document; its id (the `X-Roshera-Part-Id` value).
async fn new_part(state: &AppState, who: &Who) -> String {
    let (s, b) = send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/parts",
            who: who.clone(),
            part: None,
            node: None,
            body: Some(json!({ "name": "plate" })),
        },
    )
    .await;
    assert!(s.is_success(), "{s} {b}");
    b["id"].as_str().expect("part id").to_string()
}

fn mm(nominal: f64, tol: f64) -> Value {
    serde_json::to_value(geometry_engine::part_graph::Size {
        tol: geometry_engine::gdt::model::DimensionalTolerance::symmetric(nominal, tol),
        unit: geometry_engine::part_graph::LengthOrAngle::Millimetre,
    })
    .expect("a size serializes")
}

/// Body T1 60 x 40 x 10; hole T2 Ø`d` through, 15 along X and 0 along Y from
/// the part frame (`create_box` centres the box on the frame's Z axis).
fn plate_and_hole(d: f64) -> Vec<Value> {
    vec![
        json!({
            "id": "T1", "name": "Base plate",
            "kind": { "kind": "body", "form": "prismatic" },
            "parameters": { "length": mm(60.0, 0.1), "width": mm(40.0, 0.1), "height": mm(10.0, 0.1) },
            "placement": [], "relations": [], "requirements": [],
            "intent": { "text": "the stock", "source": { "kind": "design_rationale" } }
        }),
        json!({
            "id": "T2", "name": "Bolt hole",
            "kind": { "kind": "hole", "form": "simple", "through": true },
            "parameters": { "diameter": mm(d, 0.05) },
            "placement": [
                { "reference": { "kind": "frame" }, "axis": { "kind": "x" }, "value": mm(15.0, 0.1) },
                { "reference": { "kind": "frame" }, "axis": { "kind": "y" }, "value": mm(0.0, 0.1) }
            ],
            "relations": [ { "kind": "on_face", "value": { "node": "T1", "role": { "kind": "top" } } } ],
            "requirements": [],
            "intent": { "text": "clearance for an M8 bolt", "source": { "kind": "human_instruction" } }
        }),
    ]
}

async fn declare(
    state: &AppState,
    who: &Who,
    part: &str,
    nodes: Vec<Value>,
) -> (StatusCode, Value) {
    send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/declare",
            who: who.clone(),
            part: Some(part),
            node: None,
            body: Some(json!({ "nodes": nodes, "datums": [] })),
        },
    )
    .await
}

async fn approve(state: &AppState, who: &Who, part: &str, hash: &str) -> (StatusCode, Value) {
    send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/approve",
            who: who.clone(),
            part: Some(part),
            node: None,
            body: Some(json!({ "target_hash": hash })),
        },
    )
    .await
}

async fn graph(state: &AppState, who: &Who, part: &str) -> Value {
    let (s, b) = send(
        state,
        Call {
            method: Method::GET,
            uri: "/api/part-graph",
            who: who.clone(),
            part: Some(part),
            node: None,
            body: None,
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// The policy ids a refusal names.
fn refused_by(body: &Value) -> Vec<String> {
    body["details"]["decision"]["policies"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A declared and approved plate-and-hole target on a new part: (person,
/// agent, part id).
async fn approved_part(state: &AppState) -> (Who, Who, String) {
    let person = Who::Person(bearer(state, "user_varun"));
    let agent = Who::Agent(Some(bearer(state, "user_varun")));
    let part = new_part(state, &person).await;
    let (s, d) = declare(state, &agent, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let hash = d["target_hash"].as_str().unwrap().to_string();
    let (s, a) = approve(state, &person, &part, &hash).await;
    assert_eq!(s, StatusCode::OK, "{a}");
    (person, agent, part)
}

async fn create_box(
    state: &AppState,
    who: &Who,
    part: &str,
    node: Option<&str>,
) -> (StatusCode, Value) {
    send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/box",
            who: who.clone(),
            part: Some(part),
            node,
            body: Some(json!({ "width": 60.0, "depth": 40.0, "height": 10.0 })),
        },
    )
    .await
}

async fn complete(state: &AppState, who: &Who, part: &str, node: &str) -> (StatusCode, Value) {
    send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/node/complete",
            who: who.clone(),
            part: Some(part),
            node: None,
            body: Some(json!({ "node": node })),
        },
    )
    .await
}

/// Drill a through hole of `d` at (x, y) into the box `base`, tagged `node`:
/// a cylinder and a difference.
async fn drill(
    state: &AppState,
    who: &Who,
    part: &str,
    node: &str,
    base: &str,
    x: f64,
    y: f64,
    d: f64,
) -> Value {
    let (s, c) = send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/cylinder",
            who: who.clone(),
            part: Some(part),
            node: Some(node),
            body: Some(json!({ "center": [x, y, -5.0], "radius": d / 2.0, "height": 20.0 })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let tool = c["object"]["id"].as_str().unwrap().to_string();
    let (s, b) = send(
        state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/boolean",
            who: who.clone(),
            part: Some(part),
            node: Some(node),
            body: Some(json!({ "object_a": base, "object_b": tool, "operation": "difference" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

// ── Task 6: the target, its certificate, approval by a person ──────────

#[tokio::test]
async fn declare_returns_a_certificate_and_hash() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    let (s, d) = declare(&state, &agent, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["certificate"]["fully_defined"], json!(true), "{d}");
    assert_eq!(d["certificate"]["dof"], json!(0), "{d}");
    assert_eq!(
        d["graph"],
        json!({ "kind": "part", "key": format!("part:{part}") })
    );
    assert_eq!(d["target_hash"].as_str().unwrap().len(), 64);
    // The declare is an event of the history, and the graph is its projection.
    let g = graph(&state, &agent, &part).await;
    assert_eq!(g["target_hash"], d["target_hash"]);
    assert_eq!(g["approved"], json!(false));
    assert!(
        g["graph_hash"].as_str().is_some_and(|h| h.len() == 64),
        "{g}"
    );
}

#[tokio::test]
async fn a_declare_that_repeats_an_id_is_refused() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    let mut twice = plate_and_hole(8.0);
    twice.push(twice[1].clone());
    let (s, b) = declare(&state, &agent, &part, twice).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["error_code"], json!("target_declare_refused"), "{b}");
    let (s, _) = declare(&state, &agent, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK);
    // T2 is the target's already: a change to it is an amendment.
    let (s, b) = declare(&state, &agent, &part, vec![plate_and_hole(9.0)[1].clone()]).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(b["error"].as_str().unwrap().contains("T2"), "{b}");
}

#[tokio::test]
async fn an_api_key_cannot_approve() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let part = new_part(&state, &person).await;
    let (_, d) = declare(&state, &person, &part, plate_and_hole(8.0)).await;
    let (raw, _) = state
        .session_manager
        .auth_manager()
        .create_api_key(
            "script-runner",
            "part-graph-fixture",
            vec!["ModifyGeometry".to_string(), "ViewGeometry".to_string()],
            None,
            session_manager::PrincipalKind::Human,
        )
        .expect("api key");
    let key = Who::Person(format!("ApiKey {raw}"));
    let (s, b) = approve(&state, &key, &part, d["target_hash"].as_str().unwrap()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.approval_needs_interactive_session"]
    );
}

#[tokio::test]
async fn an_agent_principal_cannot_approve() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    let (_, d) = declare(&state, &agent, &part, plate_and_hole(8.0)).await;
    let (s, b) = approve(&state, &agent, &part, d["target_hash"].as_str().unwrap()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["part_graph.approval_is_human"]);
}

/// Audit B9: under ROSHERA_DEV_INSECURE every header-less caller is a person
/// with a non-API-key credential; that is not a login.
#[tokio::test]
async fn under_dev_insecure_a_headerless_caller_cannot_approve_a_target() {
    let state = make_test_state().await;
    let part = new_part(&state, &Who::Nobody).await;
    let (s, d) = declare(&state, &Who::Nobody, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let (s, b) = approve(
        &state,
        &Who::Nobody,
        &part,
        d["target_hash"].as_str().unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.approval_needs_interactive_session"]
    );
}

/// Decision (a), Varun 2026-12-08: under ROSHERA_DEV_INSECURE a login the
/// server rejects (a token from before a restart) makes the caller the
/// anonymous dev user, and the refusal of its approval says the credential
/// was rejected -- never a silent "not logged in". A valid login against the
/// same dev-mode server approves.
#[tokio::test]
async fn under_dev_insecure_a_rejected_login_is_told_and_a_valid_one_approves() {
    let state = make_test_state().await;
    let part = new_part(&state, &Who::Nobody).await;
    let (s, d) = declare(&state, &Who::Nobody, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let hash = d["target_hash"].as_str().unwrap().to_string();
    let stale = Who::Person("Bearer not-a-token-anyone-minted".to_string());
    let (s, b) = approve(&state, &stale, &part, &hash).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.approval_needs_interactive_session"]
    );
    let message = b["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("Bearer")
            && message.contains("rejected")
            && message.contains("anonymous dev user"),
        "the refusal names the rejected login: {b}"
    );
    let person = Who::Person(bearer(&state, "user_varun"));
    let (s, b) = approve(&state, &person, &part, &hash).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_logged_in_person_approves() {
    let state = login_state().await;
    let (person, _, part) = approved_part(&state).await;
    let g = graph(&state, &person, &part).await;
    assert_eq!(g["approved"], json!(true), "{g}");
    let entry = state
        .audit_log
        .entries()
        .into_iter()
        .rev()
        .find(|e| e.kind == "target.approve")
        .expect("the approval is in the audit log");
    assert_eq!(entry.params["target_hash"], g["target_hash"]);
    assert_eq!(entry.params["by"], json!("user_varun"));
}

#[tokio::test]
async fn an_amend_after_approval_voids_it() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/amend",
            who: agent.clone(),
            part: Some(&part),
            node: None,
            body: Some(json!({ "node": plate_and_hole(10.0)[1], "reason": "an M10 bolt now" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let g = graph(&state, &person, &part).await;
    assert_eq!(
        g["approved"],
        json!(false),
        "the approval was of the old target: {g}"
    );
    // Building for a node of the amended target waits for a new approval.
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.build_needs_approved_target"]
    );
}

#[tokio::test]
async fn approving_a_stale_hash_is_refused() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let part = new_part(&state, &person).await;
    declare(&state, &person, &part, plate_and_hole(8.0)).await;
    let (s, b) = approve(&state, &person, &part, &"0".repeat(64)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["error_code"], json!("target_changed"));
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.approve_needs_current_hash"]
    );
}

/// A Freeform node with no checks can never be verified, and the target
/// certificate says so. That reason could not be written (a tuple variant
/// under an internal tag): the declare answer, the graph and the approve
/// refusal all failed, so the person was never told (2026-12-14).
#[tokio::test]
async fn a_freeform_node_with_no_checks_is_reported_not_a_server_error() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let part = new_part(&state, &person).await;
    let mut nodes = plate_and_hole(8.0);
    nodes.push(json!({
        "id": "T3", "name": "Lightening pocket",
        "kind": { "kind": "freeform", "description": "a pocket to save weight", "checks": [] },
        "parameters": {}, "placement": [], "relations": [], "requirements": [],
        "intent": { "text": "lighter part", "source": { "kind": "design_rationale" } }
    }));
    let (s, d) = declare(&state, &person, &part, nodes).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let said = json!({ "kind": "freeform_without_checks", "node": "T3" });
    let issues = d["certificate"]["issues"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(issues.contains(&said), "{d}");

    let g = graph(&state, &person, &part).await;
    let issues = g["certificate"]["issues"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(issues.contains(&said), "{g}");

    let (s, b) = approve(&state, &person, &part, d["target_hash"].as_str().unwrap()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let issues = b["details"]["issues"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(issues.contains(&said), "the refusal says why: {b}");
}

#[tokio::test]
async fn an_undefined_target_cannot_be_approved() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let part = new_part(&state, &person).await;
    let mut nodes = plate_and_hole(8.0);
    nodes[1]["placement"].as_array_mut().unwrap().truncate(1);
    let (_, d) = declare(&state, &person, &part, nodes).await;
    assert_eq!(d["certificate"]["dof"], json!(1), "{d}");
    let (s, b) = approve(&state, &person, &part, d["target_hash"].as_str().unwrap()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.approve_needs_fully_defined"]
    );
    let words = b["details"]["freedoms"].to_string();
    assert!(
        words.contains("T2 Bolt hole: its distance along Y is not given"),
        "{b}"
    );
}

#[tokio::test]
async fn a_waiver_needs_a_reason() {
    let state = login_state().await;
    let (person, _, part) = approved_part(&state).await;
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/waive",
            who: person.clone(),
            part: Some(&part),
            node: None,
            body: Some(json!({ "node": "T2", "reason": "  " })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["part_graph.waiver_needs_reason"]);
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/waive",
            who: person.clone(),
            part: Some(&part),
            node: None,
            body: Some(json!({ "node": "T2", "reason": "drilled at assembly" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let g = graph(&state, &person, &part).await;
    assert_eq!(g["nodes"]["T2"]["status"]["kind"], json!("waived"), "{g}");
}

// ── Task 7: node tagging ────────────────────────────────────────────────

#[tokio::test]
async fn a_tagged_box_records_the_node_facet() {
    let state = login_state().await;
    let (_, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let _ = state.timeline_recorder.settle().await;
    let events =
        crate::handlers::timeline::applied_events(&state, &state.timeline_recorder.branch_id())
            .await
            .unwrap();
    let tagged: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.operation {
            timeline_engine::Operation::Generic { parameters, .. } => parameters
                .get("facets")
                .and_then(|f| f.get("roshera.node"))
                .cloned(),
            _ => None,
        })
        .collect();
    // Every event the box call recorded (it may record more than one step)
    // carries the node, and none other does.
    let want = json!({ "graph": { "kind": "part", "key": format!("part:{part}") }, "node": "T1" });
    assert!(!tagged.is_empty(), "the box is tagged");
    assert!(tagged.iter().all(|t| t == &want), "{tagged:?}");
}

#[tokio::test]
async fn a_tag_before_approval_is_refused() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    declare(&state, &agent, &part, plate_and_hole(8.0)).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["error_code"], json!("target_not_approved"));
    assert_eq!(
        refused_by(&b),
        vec!["part_graph.build_needs_approved_target"]
    );
}

#[tokio::test]
async fn a_tag_for_an_unknown_node_is_refused() {
    let state = login_state().await;
    let (_, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T9")).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["error_code"], json!("unknown_target_node"));
    assert_eq!(b["details"]["node"], json!("T9"));
    assert_eq!(refused_by(&b), vec!["part_graph.build_needs_known_node"]);
}

/// Audit C3: on an approved target, geometry made for no node is refused.
/// The tagging rule is the agent's: it builds node by node so its graph
/// stays exact. A person at the keyboard has no node to name and must never
/// be locked out of their own part (Varun 2026-12-14, seeing "Finish &
/// extrude" refused with the rule's id): their build goes through, and the
/// graph says what it added -- geometry no node accounts for, listed as
/// unplanned for the agent to explain.
#[tokio::test]
async fn a_persons_untagged_build_on_a_targeted_part_goes_through_and_is_listed_unplanned() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    let (s, c) = complete(&state, &agent, &part, "T1").await;
    assert_eq!(s, StatusCode::OK, "{c}");

    // The person drills a hole the target does not have, untagged.
    let (s, c) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/cylinder",
            who: person.clone(),
            part: Some(&part),
            node: None,
            body: Some(json!({ "center": [-20.0, 10.0, -5.0], "radius": 3.0, "height": 20.0 })),
        },
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "a person's build is never refused for a tag: {c}"
    );
    let tool = c["object"]["id"].as_str().unwrap().to_string();
    let (s, d) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/boolean",
            who: person.clone(),
            part: Some(&part),
            node: None,
            body: Some(json!({ "object_a": plate, "object_b": tool, "operation": "difference" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");

    let g = graph(&state, &person, &part).await;
    let unplanned = g["unplanned"].to_string();
    assert!(
        unplanned.contains("Ø6 hole"),
        "the person's hole is listed: {g}"
    );
}

#[tokio::test]
async fn an_untagged_call_on_a_targeted_part_is_refused() {
    let state = login_state().await;
    let (_, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["part_graph.targeted_part_needs_tag"]);
    // It is a core rule (a `forbid`: an untagged build breaks the graph's
    // progress), and both its refusal and its rule text say so -- neither
    // promises a relaxation no installation can make (Cedar's forbid beats
    // every permit). RED before: the rule's text said "An installation may
    // relax this rule" and the refusal did not say it is fixed.
    let message = b["error"].as_str().unwrap_or_default();
    assert!(
        message.contains("no installation rule lifts it"),
        "the refusal says the rule is fixed: {message}"
    );
    let cedar = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/policy/policies/part_graph.cedar"),
    )
    .unwrap_or_default()
    .replace("\r\n", "\n");
    let rule_text = cedar
        .split("@id(\"part_graph.targeted_part_needs_tag\")")
        .next()
        .and_then(|before| before.rsplit("\n\n").next())
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(!rule_text.is_empty(), "the rule has its comment");
    for promise in ["relax", "may permit", "may lift"] {
        assert!(
            !message.to_ascii_lowercase().contains(promise) && !rule_text.contains(promise),
            "nothing promises '{promise}': refusal {message}; rule text {rule_text}"
        );
    }
}

#[tokio::test]
async fn an_untagged_call_on_an_untargeted_part_builds() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    let (s, b) = create_box(&state, &agent, &part, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // Task 9: and a part with no target carries no part-graph block.
    assert!(
        b["perception"].get("part_graph").is_none(),
        "{}",
        b["perception"]
    );
}

// ── Task 9: the graph and its delta ─────────────────────────────────────

/// The JSON an agent reads from the graph, as literals: sizes with their
/// tolerances, a check with its band, where a requirement came from. The
/// agent writes the target and its progress to the Blackboard in its own
/// words (Varun 2026-12-14: no separate Target card), so these shapes are
/// the contract it reads them from.
#[test]
fn the_wire_shapes_an_agent_reads_are_pinned() {
    use geometry_engine::part_graph::{CheckResult, IntentSource, NodeIntent};
    assert_eq!(
        mm(8.0, 0.05),
        json!({ "tol": { "nominal": 8.0, "bound": { "PlusMinus": { "plus": 0.05, "minus": 0.05 } } }, "unit": "millimetre" })
    );
    let fit = geometry_engine::part_graph::Size {
        tol: geometry_engine::gdt::model::DimensionalTolerance::fit(8.0, "H7"),
        unit: geometry_engine::part_graph::LengthOrAngle::Millimetre,
    };
    assert_eq!(
        serde_json::to_value(&fit).unwrap(),
        json!({ "tol": { "nominal": 8.0, "bound": { "Fit": { "designation": "H7" } } }, "unit": "millimetre" })
    );
    let check = CheckResult {
        check: "diameter".into(),
        nominal: 8.0,
        measured: Some(8.2),
        within: false,
        how: "the wall cylinder radius, doubled".into(),
        lower: Some(7.95),
        upper: Some(8.05),
    };
    assert_eq!(
        serde_json::to_value(&check).unwrap(),
        json!({ "check": "diameter", "nominal": 8.0, "measured": 8.2, "within": false,
                "how": "the wall cylinder radius, doubled", "lower": 7.95, "upper": 8.05 })
    );
    let intent = NodeIntent {
        text: "clearance for an M8 bolt".into(),
        source: IntentSource::DrawingCallout {
            sheet: "1".into(),
            callout: "Ø8 THRU".into(),
        },
    };
    assert_eq!(
        serde_json::to_value(&intent).unwrap(),
        json!({ "text": "clearance for an M8 bolt",
                "source": { "kind": "drawing_callout", "value": { "sheet": "1", "callout": "Ø8 THRU" } } })
    );
    assert_eq!(
        serde_json::to_value(IntentSource::PolicyRule("std.edges.break".into())).unwrap(),
        json!({ "kind": "policy_rule", "value": "std.edges.break" })
    );
    assert_eq!(
        serde_json::to_value(IntentSource::DesignRationale).unwrap(),
        json!({ "kind": "design_rationale" })
    );
}

/// The Target panel shows each node as a drawing would (plan Task 11): its
/// sizes with their tolerances, where it is placed, why it is there -- and a
/// check out of tolerance says the band it missed, not only measured vs
/// nominal (Ø8.20 against 7.95..8.05).
#[tokio::test]
async fn the_graph_shows_each_nodes_sizes_placement_intent_and_the_band_a_check_missed() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    let (s, c) = complete(&state, &agent, &part, "T1").await;
    assert_eq!(s, StatusCode::OK, "{c}");
    drill(&state, &agent, &part, "T2", &plate, 15.0, 0.0, 8.2).await;
    let (s, c) = complete(&state, &agent, &part, "T2").await;
    assert_eq!(s, StatusCode::OK, "{c}");
    // The agent's one line says the band too, rounded as a drawing writes it.
    let alert = c["part_graph"]["alert"].as_str().unwrap_or_default();
    assert!(
        alert.contains("T2 Bolt hole deviates: diameter 8.2 vs 8 (allowed 7.95 to 8.05)"),
        "{c}"
    );

    let g = graph(&state, &person, &part).await;
    let declared = plate_and_hole(8.0);
    let t2 = &g["nodes"]["T2"];
    assert_eq!(t2["parameters"], declared[1]["parameters"], "{t2}");
    assert_eq!(t2["placement"], declared[1]["placement"], "{t2}");
    assert_eq!(t2["intent"], declared[1]["intent"], "{t2}");
    assert_eq!(g["nodes"]["T1"]["parameters"], declared[0]["parameters"]);

    assert_eq!(t2["status"]["kind"], json!("deviates"), "{t2}");
    let dia = t2["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == "diameter")
        .cloned()
        .unwrap();
    assert!(
        (dia["measured"].as_f64().unwrap() - 8.2).abs() < 1e-6,
        "{dia}"
    );
    assert!(
        (dia["lower"].as_f64().unwrap() - 7.95).abs() < 1e-9,
        "{dia}"
    );
    assert!(
        (dia["upper"].as_f64().unwrap() - 8.05).abs() < 1e-9,
        "{dia}"
    );
    assert_eq!(dia["within"], json!(false));
}

#[tokio::test]
async fn a_tagged_hole_build_returns_a_delta_with_the_node_verified() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let delta = &b["perception"]["part_graph"];
    assert_eq!(
        delta["changed"][0]["status"]["kind"],
        json!("building"),
        "{delta}"
    );
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    let (s, c) = complete(&state, &agent, &part, "T1").await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["part_graph"]["progress"]["verified"], json!(1), "{c}");
    assert_eq!(c["part_graph"]["ready"], json!(["T2"]), "{c}");
    let b = drill(&state, &agent, &part, "T2", &plate, 15.0, 0.0, 8.0).await;
    assert_eq!(
        b["perception"]["part_graph"]["progress"]["building"],
        json!(1),
        "{}",
        b["perception"]["part_graph"]
    );
    let (s, c) = complete(&state, &agent, &part, "T2").await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let delta = &c["part_graph"];
    assert_eq!(delta["progress"]["verified"], json!(2), "{delta}");
    assert_eq!(delta["progress"]["total"], json!(2), "{delta}");
    assert_eq!(delta["complete"], json!(true), "{delta}");
    let g = graph(&state, &person, &part).await;
    assert_eq!(g["nodes"]["T2"]["status"]["kind"], json!("verified"), "{g}");
    let dia = g["nodes"]["T2"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == "diameter")
        .cloned()
        .unwrap();
    assert!(
        (dia["measured"].as_f64().unwrap() - 8.0).abs() < 1e-9,
        "{dia}"
    );
    assert!(g["as_built"]["part_key"]
        .as_str()
        .unwrap()
        .starts_with(&format!("part:{part}/pid:")));
}

/// The plan's "extra untagged hole" is refused on an approved target (C3);
/// unplanned geometry still arrives inside a tagged call: a second hole drilled
/// while building T2 is in no node, and the part is not complete.
#[tokio::test]
async fn unplanned_hole_is_reported_and_blocks_completion() {
    let state = login_state().await;
    let (_, agent, part) = approved_part(&state).await;
    let (_, b) = create_box(&state, &agent, &part, Some("T1")).await;
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    complete(&state, &agent, &part, "T1").await;
    drill(&state, &agent, &part, "T2", &plate, 15.0, 0.0, 8.0).await;
    let extra = drill(&state, &agent, &part, "T2", &plate, -10.0, 0.0, 6.0).await;
    // The call that made it says so first.
    let alert = extra["perception"]["part_graph"]["alert"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        alert.contains("Ø6 hole"),
        "{}",
        extra["perception"]["part_graph"]
    );
    let (_, c) = complete(&state, &agent, &part, "T2").await;
    let delta = &c["part_graph"];
    let unplanned = delta["unplanned"].to_string();
    assert!(unplanned.contains("Ø6 hole"), "{delta}");
    assert_eq!(delta["progress"]["verified"], json!(2), "{delta}");
    assert_eq!(
        delta["complete"],
        json!(false),
        "unplanned geometry blocks completion: {delta}"
    );
}

#[tokio::test]
async fn two_parts_keep_separate_graphs() {
    let state = login_state().await;
    let (person, agent, first) = approved_part(&state).await;
    let second = new_part(&state, &agent).await;
    let (s, _) = declare(&state, &agent, &second, plate_and_hole(6.0)).await;
    assert_eq!(s, StatusCode::OK);
    // The first part's approval does not reach the second part.
    let (s, b) = create_box(&state, &agent, &second, Some("T1")).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    let (s, _) = create_box(&state, &agent, &first, Some("T1")).await;
    assert_eq!(s, StatusCode::OK);
    let a = graph(&state, &person, &first).await;
    let b = graph(&state, &person, &second).await;
    assert_ne!(a["target_hash"], b["target_hash"]);
    assert_eq!(a["nodes"]["T1"]["status"]["kind"], json!("building"), "{a}");
    assert_ne!(b["nodes"]["T1"]["status"]["kind"], json!("building"), "{b}");
}

#[tokio::test]
async fn the_graph_hash_is_stable() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    create_box(&state, &agent, &part, Some("T1")).await;
    complete(&state, &agent, &part, "T1").await;
    let one = graph(&state, &person, &part).await;
    let two = graph(&state, &person, &part).await;
    assert_eq!(one["graph_hash"], two["graph_hash"]);
    // The same graph with one check changed hashes differently.
    let mut g: crate::part_graph::PartGraph =
        serde_json::from_value(one.clone()).expect("the wire form reads back");
    assert_eq!(
        crate::part_graph::graph_hash(&g),
        one["graph_hash"].as_str().unwrap()
    );
    if let Some(n) = g.nodes.values_mut().next() {
        if let Some(c) = n.checks.first_mut() {
            c.measured = c.measured.map(|v| v + 0.001);
        }
    }
    assert_ne!(
        crate::part_graph::graph_hash(&g),
        one["graph_hash"].as_str().unwrap()
    );
}

#[tokio::test]
async fn the_delta_is_bounded() {
    use geometry_engine::part_graph::NodeStatus;
    let state = login_state().await;
    let (person, _, part) = approved_part(&state).await;
    let g: crate::part_graph::PartGraph =
        serde_json::from_value(graph(&state, &person, &part).await).unwrap();
    let mut now = g.clone();
    let template = now.nodes.values().next().cloned().unwrap();
    for i in 0..20 {
        let mut n = template.clone();
        n.status = NodeStatus::Failed("not found where the target places it".to_string());
        now.nodes.insert(
            geometry_engine::part_graph::NodeId(format!("T{}", 100 + i)),
            n,
        );
    }
    let d = crate::part_graph::delta(Some(&g), &now, crate::part_graph::DELTA_MAX_LINES);
    assert_eq!(d["changed"].as_array().unwrap().len(), 12, "{d}");
    assert_eq!(d["omitted"], json!(8), "{d}");
    assert!(d["alert"].as_str().unwrap().contains("fail"), "{d}");
}

// ── Audit B3: history that holds a target is not cut ──────────────────

#[tokio::test]
async fn an_agents_truncate_is_refused_and_a_target_is_never_cut() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &person).await;
    declare(&state, &person, &part, plate_and_hole(8.0)).await;
    let _ = state.timeline_recorder.settle().await;
    let events =
        crate::handlers::timeline::applied_events(&state, &state.timeline_recorder.branch_id())
            .await
            .unwrap();
    let declared = events
        .iter()
        .find(|e| matches!(&e.operation, timeline_engine::Operation::Generic { command_type, .. } if command_type == "target.declare"))
        .expect("the declare is recorded");
    let session = uuid::Uuid::new_v4().to_string();
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/timeline/truncate",
            who: agent,
            part: None,
            node: None,
            body: Some(json!({ "session_id": session, "event_id": declared.id.0.to_string(), "mode": "after_here" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        refused_by(&b).contains(&"part_graph.history_rewrite_needs_person".to_string()),
        "{b}"
    );
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/timeline/clear",
            who: person,
            part: None,
            node: None,
            body: Some(json!({ "session_id": session })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["part_graph.history_keeps_target"]);
}

// ── Audit G5: the WebSocket lanes ──────────────────────────────────────

/// The WebSocket geometry lanes carry no node, so on a document whose part
/// has an approved target they are refused; before approval they build.
#[tokio::test]
async fn a_ws_mutation_on_a_targeted_part_is_refused() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    // A legacy-document part: its target names its solid.
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/box",
            who: person.clone(),
            part: None,
            node: None,
            body: Some(json!({ "width": 60.0, "depth": 40.0, "height": 10.0 })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let solid = b["solid_id"].as_u64().unwrap();
    let (s, d) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/declare",
            who: person.clone(),
            part: None,
            node: None,
            body: Some(json!({ "nodes": plate_and_hole(8.0), "solid_id": solid })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert!(crate::part_graph::ws_geometry_refusal(&state)
        .await
        .is_none());
    let (s, a) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/part-graph/target/approve",
            who: person,
            part: None,
            node: None,
            body: Some(json!({ "target_hash": d["target_hash"], "solid_id": solid })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{a}");
    let (code, message) = crate::part_graph::ws_geometry_refusal(&state)
        .await
        .expect("refused on an approved target");
    assert_eq!(code, "PART_GRAPH_NODE_REQUIRED");
    assert!(message.contains("X-Roshera-Node"), "{message}");
}

// ── The three gaps closed (orchestrator, 2026-12-08) ───────────────────

/// An undone declare is never deleted by the next step: a new operation on a
/// history whose undone tail holds a target is refused, the same refusal a
/// truncate gets, and the declare is still there to redo.
#[tokio::test]
async fn an_undo_then_build_cannot_delete_a_target() {
    let state = login_state().await;
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &agent).await;
    let (s, _) = declare(&state, &agent, &part, plate_and_hole(8.0)).await;
    assert_eq!(s, StatusCode::OK);
    let session = uuid::Uuid::new_v4().to_string();
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/timeline/undo",
            who: agent.clone(),
            part: None,
            node: None,
            body: Some(json!({ "session_id": session })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let branch = state.timeline_recorder.branch_id();
    assert_eq!(
        state
            .timeline
            .read()
            .await
            .redo_tail_holds_target(&branch)
            .ok(),
        Some(true),
        "the undone declare is in the redo tail"
    );
    let (s, b) = create_box(&state, &agent, &part, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        refused_by(&b).contains(&"part_graph.history_keeps_target".to_string()),
        "{b}"
    );
    let _ = state.timeline_recorder.settle().await;
    assert_eq!(
        state
            .timeline
            .read()
            .await
            .redo_tail_holds_target(&branch)
            .ok(),
        Some(true),
        "the declare was not deleted"
    );
}

/// A completed node is measured again only when the part changed under it
/// (its fingerprint) or it was completed again; a call that leaves the part
/// as it was re-measures nothing.
#[tokio::test]
async fn an_unrelated_call_does_not_re_measure() {
    let state = login_state().await;
    let (_, agent, part) = approved_part(&state).await;
    let (_, b) = create_box(&state, &agent, &part, Some("T1")).await;
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    let (_, c) = complete(&state, &agent, &part, "T1").await;
    assert_eq!(c["part_graph"]["measured"], json!(["T1"]), "{c}");
    // A tool for T2: the plate is untouched.
    let (s, t) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/cylinder",
            who: agent.clone(),
            part: Some(&part),
            node: Some("T2"),
            body: Some(json!({ "center": [-15.0, 0.0, -5.0], "radius": 4.0, "height": 20.0 })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(
        t["perception"]["part_graph"]["measured"],
        json!([]),
        "{}",
        t["perception"]["part_graph"]
    );
    // The cut changes the plate: T1 is measured again.
    let tool = t["object"]["id"].as_str().unwrap().to_string();
    let (s, b) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/boolean",
            who: agent.clone(),
            part: Some(&part),
            node: Some("T2"),
            body: Some(json!({ "object_a": plate, "object_b": tool, "operation": "difference" })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["perception"]["part_graph"]["measured"],
        json!(["T1"]),
        "{}",
        b["perception"]["part_graph"]
    );
}

/// After a restart the model is a replay of the history, and its solids may
/// be numbered differently: the graph finds the part by its persistent id,
/// with the same statuses and the same graph hash.
#[tokio::test]
async fn a_restart_finds_the_same_as_built_part() {
    let state = login_state().await;
    let (person, agent, part) = approved_part(&state).await;
    let (_, b) = create_box(&state, &agent, &part, Some("T1")).await;
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    complete(&state, &agent, &part, "T1").await;
    drill(&state, &agent, &part, "T2", &plate, 15.0, 0.0, 8.0).await;
    complete(&state, &agent, &part, "T2").await;
    let before = graph(&state, &person, &part).await;
    assert_eq!(before["progress"]["verified"], json!(2), "{before}");

    // Restart: the part's model is rebuilt from the history into a fresh
    // model in which another solid already took the first ids.
    let _ = state.timeline_recorder.settle().await;
    let events =
        crate::handlers::timeline::applied_events(&state, &state.timeline_recorder.branch_id())
            .await
            .unwrap();
    let mut fresh = geometry_engine::primitives::topology_builder::BRepModel::new();
    geometry_engine::primitives::topology_builder::TopologyBuilder::new(&mut fresh)
        .create_box_3d(5.0, 5.0, 5.0)
        .unwrap();
    // The document records (`part.create`) are skipped by design; every
    // geometry step replays.
    let outcome = timeline_engine::replay::rebuild_model_from_events(&mut fresh, &events);
    assert!(outcome.events_applied > 0, "{:?}", outcome.first_failure);
    let id = uuid::Uuid::parse_str(&part).unwrap();
    let handle = state.parts.get(&id).expect("the part document");
    *handle.write().await = fresh;

    let after = graph(&state, &person, &part).await;
    assert_eq!(
        after["as_built"]["part_key"],
        before["as_built"]["part_key"]
    );
    assert_eq!(
        after["nodes"], before["nodes"],
        "the same statuses and checks"
    );
    assert_eq!(after["graph_hash"], before["graph_hash"]);
}

// ── Task 12: end to end ─────────────────────────────────────────────────

/// One edge picked the way an agent picks it (`select_edge`): a straight
/// edge along Z, the one furthest along `toward`.
async fn vertical_edge(
    state: &AppState,
    who: &Who,
    part: &str,
    solid: u64,
    toward: [f64; 2],
) -> u64 {
    let uri = format!("/api/agent/parts/{solid}/select-edge");
    let (s, b) = send(
        state,
        Call {
            method: Method::POST,
            uri: &uri,
            who: who.clone(),
            part: Some(part),
            node: None,
            body: Some(json!({
                "curve_kind": "line",
                "direction": [0.0, 0.0, 1.0],
                "extremal": "most_along",
                "along": [toward[0], toward[1], 0.0],
            })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "select-edge toward {toward:?}: {b}");
    b["edge_id"].as_u64().expect("an edge id")
}

/// The plan's acceptance part (Task 12): a 60 x 40 x 10 plate, an Ø8
/// through hole, a pattern of it (two holes at pitch 30 along X) and R2
/// rounds on the plate's four vertical edges. Declared by the agent,
/// approved by a signed-in person, built node by node through the routes
/// the MCP uses (tagged calls, `select_edge` to pick the edges, completion
/// per node), then rebuilt from the history alone.
///
/// Departures from the plan's wording, on purpose: the hole is placed
/// from the part frame, not datums A/B (S2 measures from the frame; a
/// datum frame needs GD&T designation, its own route family); the replay
/// is the part document's own (`rebuild_model_from_events`, as a restart
/// does), because the rebuild-check route compares the legacy document,
/// not a pinned part.
#[tokio::test]
async fn a_plate_is_built_to_its_target_and_completes() {
    let state = login_state().await;
    let person = Who::Person(bearer(&state, "user_varun"));
    let agent = Who::Agent(Some(bearer(&state, "user_varun")));
    let part = new_part(&state, &person).await;

    // T2 at X -15, so its pattern's second hole (pitch 30 along X) is at
    // +15, on the plate.
    let mut nodes = plate_and_hole(8.0);
    nodes[1]["placement"][0]["value"] = mm(-15.0, 0.1);
    nodes.push(json!({
        "id": "T3", "name": "Second bolt hole",
        "kind": { "kind": "pattern", "of": "T2", "layout": { "kind": "linear", "along": { "kind": "x" } } },
        "parameters": { "count": mm(2.0, 0.0), "pitch": mm(30.0, 0.1) },
        "placement": [], "relations": [], "requirements": [],
        "intent": { "text": "a second bolt, the same as the first", "source": { "kind": "design_rationale" } }
    }));
    nodes.push(json!({
        "id": "T4", "name": "Corner rounds",
        "kind": { "kind": "fillet" },
        "parameters": { "radius": mm(2.0, 0.1) },
        "placement": [],
        "relations": [ { "kind": "edges", "value": { "of": "T1", "selector": { "kind": "parallel_to", "value": { "kind": "z" } } } } ],
        "requirements": [],
        "intent": { "text": "no sharp corners to handle", "source": { "kind": "human_instruction" } }
    }));
    let (s, d) = declare(&state, &agent, &part, nodes).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["certificate"]["fully_defined"], json!(true), "{d}");
    let (s, a) = approve(&state, &person, &part, d["target_hash"].as_str().unwrap()).await;
    assert_eq!(s, StatusCode::OK, "{a}");

    // T1: the plate.
    let (s, b) = create_box(&state, &agent, &part, Some("T1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let plate = b["object"]["id"].as_str().unwrap().to_string();
    let (s, c) = complete(&state, &agent, &part, "T1").await;
    assert_eq!(s, StatusCode::OK, "{c}");

    // T2: the hole; T3: its pattern, the second hole 30 along X.
    drill(&state, &agent, &part, "T2", &plate, -15.0, 0.0, 8.0).await;
    let (s, c) = complete(&state, &agent, &part, "T2").await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let drilled = drill(&state, &agent, &part, "T3", &plate, 15.0, 0.0, 8.0).await;
    let (s, c) = complete(&state, &agent, &part, "T3").await;
    assert_eq!(s, StatusCode::OK, "{c}");

    // T4: the four vertical edges, picked as an agent picks them, rounded R2.
    let solid = drilled["solid_id"]
        .as_u64()
        .expect("the drilled plate's solid id");
    let mut edges = Vec::new();
    for toward in [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]] {
        edges.push(vertical_edge(&state, &agent, &part, solid, toward).await);
    }
    edges.sort_unstable();
    edges.dedup();
    assert_eq!(edges.len(), 4, "four distinct corner edges: {edges:?}");
    let (s, f) = send(
        &state,
        Call {
            method: Method::POST,
            uri: "/api/geometry/fillet",
            who: agent.clone(),
            part: Some(&part),
            node: Some("T4"),
            body: Some(json!({ "object": plate, "edges": edges, "radius": 2.0 })),
        },
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    let (s, last) = complete(&state, &agent, &part, "T4").await;
    assert_eq!(s, StatusCode::OK, "{last}");

    let g = graph(&state, &person, &part).await;
    for (id, kind) in [
        ("T1", "verified"),
        ("T2", "verified"),
        ("T3", "not_measured"),
        ("T4", "verified"),
    ] {
        assert_eq!(
            g["nodes"][id]["status"]["kind"],
            json!(kind),
            "{id}: {}",
            g["nodes"][id]
        );
    }
    assert_eq!(g["progress"]["verified"], json!(3), "{g}");
    assert_eq!(g["progress"]["total"], json!(4), "{g}");
    assert_eq!(
        g["unplanned"],
        json!([]),
        "no geometry outside the target: {g}"
    );
    assert_eq!(
        g["complete"],
        json!(false),
        "T3 is not measured, so the part is not complete"
    );

    // The last delta tells the same story the graph does.
    let delta = &last["part_graph"];
    assert_eq!(delta["progress"], g["progress"], "{delta}");
    assert_eq!(delta["unplanned"], g["unplanned"], "{delta}");
    for line in delta["changed"].as_array().cloned().unwrap_or_default() {
        let id = line["node"].as_str().unwrap();
        assert_eq!(line["status"], g["nodes"][id]["status"], "{id}");
    }

    // The history alone rebuilds the same part, and the same graph.
    let _ = state.timeline_recorder.settle().await;
    let events =
        crate::handlers::timeline::applied_events(&state, &state.timeline_recorder.branch_id())
            .await
            .unwrap();
    let mut fresh = geometry_engine::primitives::topology_builder::BRepModel::new();
    let outcome = timeline_engine::replay::rebuild_model_from_events(&mut fresh, &events);
    // Document and target records have no geometry and are skipped by
    // design; the geometry steps all replay, and the identical graph below
    // (its hash covers every measured value) is the proof.
    assert!(outcome.events_applied > 0, "{:?}", outcome.first_failure);
    if let Some(f) = &outcome.first_failure {
        assert!(f.error.starts_with("non-geometry event skipped"), "{f:?}");
    }
    let id = uuid::Uuid::parse_str(&part).unwrap();
    let handle = state.parts.get(&id).expect("the part document");
    *handle.write().await = fresh;
    let again = graph(&state, &person, &part).await;
    assert_eq!(
        again["nodes"], g["nodes"],
        "the same statuses and checks after a rebuild"
    );
    assert_eq!(again["graph_hash"], g["graph_hash"]);
}
