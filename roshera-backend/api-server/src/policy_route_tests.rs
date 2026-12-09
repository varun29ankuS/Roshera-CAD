//! The drawing policy is called by the production routes (disconnection
//! gate): an agent's value edit is refused naming the rule and changes
//! nothing; a person's approval lets exactly that change through, once; an
//! agent's silent suppression and an agent's approval are refused; set_sheet
//! answers its certificate before -> after; every authorized change records
//! its decision on its timeline event; the ontology routes are mounted and
//! never answer without the sidecar.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

const AGENT: Option<&str> = Some("Claude");
const PERSON: Option<&str> = None;

/// `req` sent SIGNED IN, as the person `test-person` at the app: approving a
/// change or an agent's request is a person's signature, which the dev
/// bypass credential (no credential, `ROSHERA_DEV_INSECURE`) cannot give
/// (decision (a), Varun 2026-12-08). Dev mode honours the login.
fn signed_in(state: &AppState, mut req: Request<Body>) -> Request<Body> {
    let token = state
        .session_manager
        .auth_manager()
        .create_token(
            "test-person",
            None,
            vec!["user".to_string()],
            session_manager::PrincipalKind::Human,
        )
        .expect("a test login token mints");
    req.headers_mut().insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {}", token.token)
            .parse()
            .expect("a bearer header parses"),
    );
    req
}

fn request(method: Method, uri: &str, agent: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(a) = agent {
        b = b.header("X-Roshera-Agent", a);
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

/// A 20 mm box with a 6 mm bore through it, built through the live routes,
/// and its registered drawing. Returns (drawing id, bore dimension id).
async fn bored_box_sheet(state: &AppState) -> (String, String) {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({"width": 20.0, "depth": 20.0, "height": 20.0})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let box_uuid = b["object"]["id"].as_str().expect("box id").to_string();
    let (s, c) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/cylinder",
            PERSON,
            Some(json!({"center": [0.0, 0.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 22.0})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let cyl_uuid = c["object"]["id"].as_str().expect("cyl id").to_string();
    let (s, o) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/boolean",
            PERSON,
            Some(json!({"operation": "difference", "object_a": box_uuid, "object_b": cyl_uuid})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{o}");
    let part = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the bored part is registered");
    let (s, d) = call(
        state,
        request(
            Method::POST,
            &format!("/api/parts/uuid/{part}/drawing"),
            PERSON,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let drawing_id = d["id"].as_str().expect("drawing id").to_string();
    let sheet = drawing(state, &drawing_id).await;
    let dim = sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| v["dimensions"].as_array().into_iter().flatten())
        .find(|d| {
            d["kind"] == "diameter" && (d["value"].as_f64().unwrap_or(f64::NAN) - 6.0).abs() < 1e-6
        })
        .and_then(|d| d["id"].as_str())
        .expect("the bore's diameter is on the sheet")
        .to_string();
    (drawing_id, dim)
}

async fn drawing(state: &AppState, id: &str) -> Value {
    let (s, d) = call(
        state,
        request(Method::GET, &format!("/api/drawings/{id}"), PERSON, None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    d
}

fn dimension_value(sheet: &Value, id: &str) -> Option<f64> {
    sheet["views"]
        .as_array()?
        .iter()
        .flat_map(|v| v["dimensions"].as_array().into_iter().flatten())
        .find(|d| d["id"] == id)
        .and_then(|d| d["value"].as_f64())
}

/// The recorded events of one kind on main, newest last, as their
/// `Operation::Generic` parameter envelopes.
async fn events_of(state: &AppState, kind: &str) -> Vec<Value> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let mut events = timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .unwrap_or_default();
    events.sort_by_key(|e| e.sequence_number);
    events
        .iter()
        .filter_map(|e| match &e.operation {
            timeline_engine::Operation::Generic {
                command_type,
                parameters,
            } if command_type == kind => Some(parameters.clone()),
            _ => None,
        })
        .collect()
}

fn refused_by(body: &Value) -> Vec<String> {
    body["details"]["decision"]["policies"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// An agent's edit of a part's value is refused by the policy, naming the
/// rule, and changes nothing. RED evidence: with the `authorize` call taken
/// out of `drawing_edit::edit_dimension`, the edit answers 200 and the bore
/// reads 8. Mutation: delete `unless { context.human_confirmed }`... see the
/// approval test; delete the forbid itself -> this test is RED.
#[tokio::test]
async fn an_agents_value_edit_is_refused_naming_the_policy_and_changes_nothing() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let moulds_before = events_of(&state, timeline_engine::mould::MOULD_COMMAND)
        .await
        .len();
    let (s, body) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            AGENT,
            Some(json!({ "value": 8.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error_code"], "policy_denied", "{body}");
    assert_eq!(refused_by(&body), vec!["authority.agent_value_needs_human"]);
    assert_eq!(body["details"]["decision"]["principal"]["kind"], "agent");
    assert_eq!(body["details"]["decision"]["facts"]["changes_value"], true);
    assert_eq!(
        body["details"]["decision"]["facts"]["human_confirmed"],
        false
    );
    let sheet = drawing(&state, &drawing_id).await;
    assert_eq!(
        dimension_value(&sheet, &dim),
        Some(6.0),
        "the bore is unchanged"
    );
    assert_eq!(
        events_of(&state, timeline_engine::mould::MOULD_COMMAND)
            .await
            .len(),
        moulds_before,
        "nothing was recorded"
    );
}

/// A person confirms the change; the agent presenting that approval makes
/// exactly it, once, and the mould event records the decision and the
/// approval. An agent cannot confirm. Mutation: delete
/// `unless { context.human_confirmed };` from authority.cedar -> the
/// approved edit is refused -> RED.
#[tokio::test]
async fn a_persons_approval_lets_the_agent_make_exactly_that_change_once() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;

    // The agent cannot confirm its own change, even working under a login.
    let (s, body) = call(
        &state,
        signed_in(
            &state,
            request(
                Method::POST,
                "/api/approvals",
                AGENT,
                Some(json!({ "action": "set_dimension", "drawing_id": drawing_id, "dimension_id": dim, "value": 8.0 })),
            ),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(refused_by(&body), vec!["authority.approval_is_human"]);

    // The person does, signed in.
    let (s, approval) = call(
        &state,
        signed_in(
            &state,
            request(
                Method::POST,
                "/api/approvals",
                PERSON,
                Some(json!({ "action": "set_dimension", "drawing_id": drawing_id, "dimension_id": dim, "value": 8.0 })),
            ),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{approval}");
    let approval_id = approval["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();

    // The approval confirms 8, not 9.
    let (s, body) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            AGENT,
            Some(json!({ "value": 9.0, "approval_id": approval_id })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["details"]["decision"]["approval"]["accepted"], false,
        "{body}"
    );

    let (s, body) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            AGENT,
            Some(json!({ "value": 8.0, "approval_id": approval_id })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["decision"], "allow", "{body}");
    assert_eq!(
        body["policy"]["approval"]["approval_id"],
        approval_id.as_str()
    );
    // The answer reads the REGENERATED sheet: the mould re-registers it, so a
    // handle taken before the edit reads the old Ø6. Mutation: read the old
    // handle in edit_dimension -> 6.0 -> RED.
    let shown = body["dimension"]["sheet_value"]
        .as_f64()
        .expect("sheet_value");
    assert!(
        (shown - 8.0).abs() < 1e-6,
        "the sheet now reads {shown}: {body}"
    );
    let moulds = events_of(&state, timeline_engine::mould::MOULD_COMMAND).await;
    let recorded =
        &moulds.last().expect("the mould is recorded")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(recorded["decision"], "allow", "{recorded}");
    assert_eq!(recorded["principal"]["kind"], "agent");
    assert_eq!(recorded["approval"]["approval_id"], approval_id.as_str());

    // Single use.
    let (s, body) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            AGENT,
            Some(json!({ "value": 10.0, "approval_id": approval_id })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
}

/// An agent's suppression without a reason is refused and leaves the sheet
/// as it was; with a reason it lands, answers its feedback, and records its
/// decision. Mutation: delete the agent_suppression_needs_reason forbid ->
/// the silent suppression lands -> RED.
#[tokio::test]
async fn an_agents_silent_suppression_is_refused_and_a_reasoned_one_recorded() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &uri,
            AGENT,
            Some(json!({ "suppressed": { "by": "Claude", "reason": "" } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.agent_suppression_needs_reason"]
    );
    let uuid = Uuid::parse_str(&drawing_id).expect("uuid");
    let handle = state.drawings.get(&uuid).expect("drawing");
    assert!(
        handle.read().await.dimension_edit(&dim).is_none(),
        "nothing was authored on the dimension"
    );

    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &uri,
            AGENT,
            Some(json!({ "suppressed": { "by": "Claude", "reason": "stated in the hole table" } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["decision"], "allow");
    assert!(
        body["feedback"]["certificate_before"]["sound"].is_boolean(),
        "{body}"
    );
    let updates = events_of(&state, crate::drawing_annotate::DIMENSION_UPDATE_EVENT).await;
    let recorded = &updates.last().expect("recorded")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(recorded["decision"], "allow", "{recorded}");
    assert_eq!(recorded["facts"]["suppresses"], true);
    assert_eq!(recorded["facts"]["reason_given"], true);
}

/// set_sheet answers its certificate before -> after and records the
/// decision on its drawing.set_sheet event; an agent cannot approve the
/// sheet. Mutation: drop `decision.stamp(..)` around set_sheet's event ->
/// no facet -> RED.
#[tokio::test]
async fn set_sheet_answers_its_certificate_change_and_records_its_decision() {
    let state = make_test_state().await;
    let (drawing_id, _) = bored_box_sheet(&state).await;
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{drawing_id}/sheet"),
            AGENT,
            Some(json!({ "sheet_size": "A2" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let fb = &body["feedback"];
    for k in ["certificate_before", "certificate_after"] {
        assert!(
            fb[k]["sound"].is_boolean() && fb[k]["complete"].is_boolean(),
            "{fb}"
        );
    }
    assert!(
        fb["newly_unplaced"].is_array() && fb["note"].is_string(),
        "{fb}"
    );
    assert_eq!(
        fb["certificate_after"]["complete"],
        body["certificate"]["complete"]
    );
    let sets = events_of(&state, timeline_engine::replay::DRAWING_SET_SHEET_KIND).await;
    let recorded = &sets.last().expect("recorded")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(recorded["decision"], "allow", "{recorded}");
    assert_eq!(recorded["action"], "set_sheet");

    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{drawing_id}/title-block"),
            AGENT,
            Some(json!({ "approved_by": "Claude" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert!(
        refused_by(&body).contains(&"authority.sheet_approval_is_human".to_string()),
        "{body}"
    );
    // The dev bypass is nobody's login: a sheet is approved by a person
    // signed in (rules audit B5; the logged-in approval is
    // `rules_audit_tests::the_sheet_approver_is_the_login_not_the_text`).
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{drawing_id}/title-block"),
            PERSON,
            Some(json!({ "approved_by": "V. Sharma" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.sheet_approval_needs_login"]
    );
}

/// The ontology routes are mounted and answer from the sidecar or refuse
/// typed naming where they asked -- never an answer of their own.
#[tokio::test]
async fn the_ontology_routes_are_mounted_and_never_answer_without_the_sidecar() {
    let state = make_test_state().await;
    for uri in [
        "/api/ontology/resolve?word=datum&domain=drawing",
        "/api/ontology/issue-fix?kind=view_overlap",
        "/api/ontology/explain?concept=Dimension",
    ] {
        let (s, body) = call(&state, request(Method::GET, uri, AGENT, None)).await;
        match s {
            StatusCode::SERVICE_UNAVAILABLE => {
                assert_eq!(body["error_code"], "ontology_unavailable", "{uri}: {body}");
                assert!(body["details"]["url"].is_string(), "{uri}: {body}");
            }
            StatusCode::OK => assert_eq!(body["source"]["graph"], "roshera", "{uri}: {body}"),
            other => panic!("{uri}: {other} {body}"),
        }
    }
    let (s, body) = call(
        &state,
        request(
            Method::GET,
            "/api/ontology/resolve?word=datum&domain=kitchen",
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
}

// ── Approval requests, as timeline events (gap 3) ──────────────────────

/// The approval / policy events recorded on main, newest last, as their
/// recorded `params`, with the event kind under `kind`.
/// The document's audit log (`GET /api/audit`), oldest first, each entry's
/// parameters with its `kind`; the chain must check out.
async fn audit_events(state: &AppState) -> Vec<Value> {
    let (s, log) = call(state, request(Method::GET, "/api/audit", PERSON, None)).await;
    assert_eq!(s, StatusCode::OK, "{log}");
    assert_eq!(log["chain"]["intact"], true, "{log}");
    log["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let mut p = e["params"].clone();
            p["kind"] = e["kind"].clone();
            p
        })
        .collect()
}

fn kinds(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| e["kind"].as_str().map(str::to_string))
        .collect()
}

async fn decide(
    state: &AppState,
    request_id: &str,
    who: Option<&str>,
    decision: &str,
) -> (StatusCode, Value) {
    let req = request(
        Method::POST,
        &format!("/api/approvals/requests/{request_id}/decision"),
        who,
        Some(json!({ "decision": decision })),
    );
    // A person's decision is a signature: made signed in (decision (a)). An
    // agent decides under the same login, so the one rule refusing it is
    // that it is an agent (`authority.approval_is_human`), not that nobody
    // is signed in.
    call(state, signed_in(state, req)).await
}

async fn get_request(state: &AppState, request_id: &str) -> Value {
    let (s, one) = call(
        state,
        request(
            Method::GET,
            &format!("/api/approvals/requests/{request_id}"),
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{one}");
    one
}

/// The whole loop on a sheet dimension: an agent's value change is refused
/// with an approval request id; the request is listed pending with the
/// contract's fields; the agent cannot decide it; the person approves it;
/// the agent's retry with `approval_request_id` makes exactly that change;
/// a second use is refused; every step is a timeline event naming the
/// principal and the policy ids.
///
/// RED before the request routes and the request-opening refusal existed
/// (404 on the listing). Mutations: the fold ignores `approval.used` -> the
/// reuse goes through -> RED; drop `decide_approval` from
/// `authority.approval_is_human` -> the agent approves itself -> RED.
#[tokio::test]
async fn an_agents_refused_value_change_opens_a_request_a_person_approves_once() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let set = |value: f64, request_id: Option<&str>| {
        let mut b = json!({ "value": value });
        if let Some(r) = request_id {
            b["approval_request_id"] = json!(r);
        }
        request(Method::POST, &uri, AGENT, Some(b))
    };

    // 1. Refused, with the id of the request it opened.
    let (s, body) = call(&state, set(8.0, None)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(refused_by(&body), vec!["authority.agent_value_needs_human"]);
    let request_id = body["details"]["approval_request"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("the refusal answers its approval request: {body}"))
        .to_string();
    let hint = body["hint"].as_str().unwrap_or("");
    assert!(
        hint.contains(&request_id) && hint.contains("approval_request_id"),
        "the hint names the request and how to retry: {body}"
    );
    // The same refusal again finds the same request; it opens no other.
    let (_, again) = call(&state, set(8.0, None)).await;
    assert_eq!(
        again["details"]["approval_request"]["id"],
        request_id.as_str()
    );

    // 2. Listed pending, in the contract's shape.
    let (s, list) = call(
        &state,
        request(
            Method::GET,
            "/api/approvals/requests?state=pending",
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let pending = list["requests"].as_array().expect("requests");
    assert_eq!(pending.len(), 1, "{list}");
    let r = &pending[0];
    assert_eq!(r["id"], request_id.as_str());
    assert_eq!(r["action"], "set_dimension");
    assert_eq!(r["drawing_id"], drawing_id.as_str());
    assert_eq!(r["dimension_id"], dim.as_str());
    assert_eq!(r["state"], "pending");
    assert_eq!(r["requested_by"]["agent"], "Claude");
    assert!(r["requested_by"]["user_id"].is_string());
    assert!(r["summary"].is_string());
    let at = r["requested_at"].as_str().expect("requested_at");
    assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
    let from = r["change"]["from"].as_str().expect("from is a string");
    let to = r["change"]["to"].as_str().expect("to is a string");
    assert!(from.starts_with('Ø') && from.contains('6'), "{r}");
    assert!(to.starts_with('Ø') && to.contains('8'), "{r}");
    assert_eq!(r["change"]["unit"], "mm");
    assert_eq!(
        get_request(&state, &request_id).await["id"],
        request_id.as_str()
    );

    // 3. The agent cannot decide it.
    let (s, body) = decide(&state, &request_id, AGENT, "approve").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(refused_by(&body), vec!["authority.approval_is_human"]);

    // A retry before the person decides is refused, naming why.
    let (s, body) = call(&state, set(8.0, Some(&request_id))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["details"]["decision"]["approval"]["accepted"], false,
        "{body}"
    );

    // 4. The person approves; a second decision is refused.
    let (s, decided) = decide(&state, &request_id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::OK, "{decided}");
    assert_eq!(decided["state"], "approved");
    assert!(decided["approval_id"].is_string(), "{decided}");
    let (s, body) = decide(&state, &request_id, PERSON, "decline").await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error_code"], "approval_request_not_pending");

    // The approval is for 8, not 9.
    let (s, body) = call(&state, set(9.0, Some(&request_id))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");

    // 5. The retry makes exactly that change.
    let (s, body) = call(&state, set(8.0, Some(&request_id))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["decision"], "allow");
    assert_eq!(
        body["policy"]["approval"]["approval_request_id"],
        request_id.as_str()
    );
    let shown = body["dimension"]["sheet_value"]
        .as_f64()
        .expect("sheet_value");
    assert!((shown - 8.0).abs() < 1e-6, "{body}");
    assert_eq!(get_request(&state, &request_id).await["state"], "used");

    // 6. Single use: another value with the spent approval is refused.
    let (s, body) = call(&state, set(10.0, Some(&request_id))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    let reason = body["details"]["decision"]["approval"]["reason"]
        .as_str()
        .unwrap_or("");
    assert!(reason.contains("already used"), "{body}");

    // 7. The history.
    let events = audit_events(&state).await;
    let k = kinds(&events);
    for expected in [
        "approval.requested",
        "approval.granted",
        "approval.used",
        "policy.denied",
    ] {
        assert!(
            k.iter().any(|x| x == expected),
            "{expected} recorded: {k:?}"
        );
    }
    let requested = events
        .iter()
        .find(|e| e["kind"] == "approval.requested")
        .expect("requested");
    assert_eq!(requested["requested_by"]["agent"], "Claude");
    assert_eq!(
        requested["policies"],
        json!(["authority.agent_value_needs_human"])
    );
    let granted = events
        .iter()
        .find(|e| e["kind"] == "approval.granted")
        .expect("granted");
    assert_eq!(granted["decided_by"]["kind"], "human");
    assert_eq!(granted["policies"], json!(["authority.human_may_edit"]));
    let used = events
        .iter()
        .find(|e| e["kind"] == "approval.used")
        .expect("used");
    assert_eq!(used["used_by"]["kind"], "agent");
    assert_eq!(used["request_id"], request_id.as_str());
    assert_eq!(used["policies"], json!(["authority.agent_may_arrange"]));
    let denied = events
        .iter()
        .find(|e| e["kind"] == "policy.denied")
        .expect("denied");
    assert_eq!(denied["principal"]["kind"], "agent");
    assert_eq!(
        denied["policies"],
        json!(["authority.agent_value_needs_human"])
    );
    assert_eq!(denied["approval_request_id"], request_id.as_str());
    assert!(
        events.iter().any(|e| e["kind"] == "policy.denied"
            && e["policies"] == json!(["authority.approval_is_human"])),
        "the agent's attempt to decide is recorded too: {k:?}"
    );
}

/// The request routes refuse typed: an unknown state, an unknown id.
#[tokio::test]
async fn the_request_routes_refuse_typed() {
    let state = make_test_state().await;
    let (s, body) = call(
        &state,
        request(
            Method::GET,
            "/api/approvals/requests?state=maybe",
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    let id = Uuid::new_v4().to_string();
    let (s, body) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/approvals/requests/{id}"),
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error_code"], "approval_request_not_found");
    let (s, body) = decide(&state, &id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    let (s, list) = call(
        &state,
        request(Method::GET, "/api/approvals/requests", PERSON, None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert_eq!(list["requests"], json!([]));
}

/// The bored box's cutter radius, as the history lists it: (event id, value).
async fn cutter_radius(state: &AppState) -> (String, f64) {
    let (s, body) = call(
        state,
        request(Method::GET, "/api/timeline/parameters/main", PERSON, None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    body["parameters"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["key"] == "radius" && p["command"].as_str().unwrap_or("").contains("cylinder"))
        .map(|p| {
            (
                p["event_id"].as_str().expect("event_id").to_string(),
                p["value"].as_f64().expect("value"),
            )
        })
        .unwrap_or_else(|| panic!("the cutter's radius is editable: {body}"))
}

/// The mould path is the same value change: an agent's mould that moves a
/// value is refused (nothing appended) with an approval request; the person
/// approves; the retry with `approval_request_id` moulds once, and the
/// `param.mould` event carries the decision. A person's mould needs none.
///
/// RED before `mould_route` existed (the agent's mould was appended).
/// Mutation: route `/api/timeline/mould` to `mould_parameter` again -> RED.
#[tokio::test]
async fn an_agents_mould_waits_for_a_persons_approval() {
    let state = make_test_state().await;
    let _ = bored_box_sheet(&state).await;
    let (event_id, radius) = cutter_radius(&state).await;
    let before = events_of(&state, timeline_engine::mould::MOULD_COMMAND)
        .await
        .len();
    let mould = |v: f64, request_id: Option<&str>, who: Option<&str>| {
        let mut b = json!({ "target_event_id": event_id, "parameter": "radius", "value": v });
        if let Some(r) = request_id {
            b["approval_request_id"] = json!(r);
        }
        request(Method::POST, "/api/timeline/mould", who, Some(b))
    };

    let (s, refused) = call(&state, mould(radius + 0.5, None, AGENT)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        refused_by(&refused),
        vec!["authority.agent_value_needs_human"]
    );
    assert_eq!(refused["details"]["decision"]["action"], "mould");
    assert_eq!(
        events_of(&state, timeline_engine::mould::MOULD_COMMAND)
            .await
            .len(),
        before,
        "nothing appended"
    );
    let request_id = refused["details"]["approval_request"]["id"]
        .as_str()
        .expect("request id")
        .to_string();
    let r = get_request(&state, &request_id).await;
    assert_eq!(r["action"], "mould");
    assert!(
        r["drawing_id"].is_null() && r["dimension_id"].is_null(),
        "{r}"
    );
    assert_eq!(r["target"]["parameter"], "radius");
    assert!(
        r["change"]["from"].is_string() && r["change"]["to"].is_string(),
        "{r}"
    );

    let (s, d) = decide(&state, &request_id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["state"], "approved");

    let (s, done) = call(&state, mould(radius + 0.5, Some(&request_id), AGENT)).await;
    assert_eq!(s, StatusCode::OK, "{done}");
    let recorded = events_of(&state, timeline_engine::mould::MOULD_COMMAND).await;
    assert_eq!(recorded.len(), before + 1);
    let facet = &recorded.last().expect("mould")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(facet["decision"], "allow", "{facet}");
    assert_eq!(facet["action"], "mould");
    assert_eq!(
        facet["approval"]["approval_request_id"],
        request_id.as_str()
    );

    // Spent.
    let (s, again) = call(&state, mould(radius + 1.0, Some(&request_id), AGENT)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{again}");

    // A person's mould needs no approval -- but a person's login (rules
    // audit B4): the dev bypass is nobody's session, so its header-less
    // caller is refused. A person signed in moulds with none
    // (`rules_audit_tests::a_persons_api_key_changes_no_value_and_no_feature`).
    let (s, own) = call(&state, mould(radius + 1.0, None, PERSON)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{own}");
    assert_eq!(refused_by(&own), vec!["authority.person_value_needs_login"]);
}

/// Two retries with one approval at the same moment: it is spent once.
/// Mutation: make `Reservation::take` always succeed -> both commit -> RED.
#[tokio::test]
async fn two_retries_with_one_approval_commit_once() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let (_, refused) = call(
        &state,
        request(Method::POST, &uri, AGENT, Some(json!({ "value": 8.0 }))),
    )
    .await;
    let request_id = refused["details"]["approval_request"]["id"]
        .as_str()
        .expect("request")
        .to_string();
    let (s, _) = decide(&state, &request_id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::OK);
    let retry = || {
        call(
            &state,
            request(
                Method::POST,
                &uri,
                AGENT,
                Some(json!({ "value": 8.0, "approval_request_id": request_id })),
            ),
        )
    };
    let ((s1, b1), (s2, b2)) = tokio::join!(retry(), retry());
    let used = audit_events(&state)
        .await
        .iter()
        .filter(|e| e["kind"] == "approval.used")
        .count();
    assert_eq!(
        used, 1,
        "the approval was spent once: {s1} {b1} / {s2} {b2}"
    );
    assert!(
        s1 == StatusCode::OK || s2 == StatusCode::OK,
        "{s1} {b1} / {s2} {b2}"
    );
}

/// make_drawing, add view and remove view ask the policy, answer the
/// decision, and record it on their events -- for an agent too.
/// RED before the three routes were wired (no `policy` in the answers, no
/// facet). Mutation: drop `decision.stamp` on drawing.remove_view -> RED.
#[tokio::test]
async fn make_drawing_add_view_and_remove_view_are_decided_and_recorded() {
    let state = make_test_state().await;
    let (first, _) = bored_box_sheet(&state).await;
    let part = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the part");

    // make_drawing, as an agent sends it.
    let (s, made) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/parts/uuid/{part}/drawing"),
            AGENT,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{made}");
    assert_eq!(made["policy"]["decision"], "allow", "{made}");
    assert_eq!(made["policy"]["action"], "make_drawing");
    assert!(
        made["policy"]["facts"]["sound_after"].is_boolean(),
        "{made}"
    );
    let created = events_of(&state, "drawing.create_from_part").await;
    assert_eq!(
        created.last().expect("created")["facets"][crate::policy::POLICY_FACET]["action"],
        "make_drawing"
    );

    // add view: another view like FRONT.
    let sheet = drawing(&state, &first).await;
    let front = sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["name"] == "FRONT")
        .and_then(|v| v["id"].as_str())
        .expect("FRONT")
        .to_string();
    let (s, added) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{first}/views"),
            AGENT,
            Some(json!({ "name": "LEFT", "like_view": front, "projection": {"kind": "left"} })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{added}");
    assert_eq!(added["policy"]["action"], "add_view", "{added}");
    assert!(
        added["feedback"]["certificate_after"]["sound"].is_boolean(),
        "{added}"
    );
    let view = added["view_id"].as_str().expect("view id").to_string();
    let adds = events_of(&state, "drawing.add_view").await;
    assert_eq!(
        adds.last().expect("add")["facets"][crate::policy::POLICY_FACET]["decision"],
        "allow"
    );

    // remove view.
    let (s, removed) = call(
        &state,
        request(
            Method::DELETE,
            &format!("/api/drawings/{first}/views/{view}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{removed}");
    assert_eq!(removed["policy"]["action"], "remove_view", "{removed}");
    let removes = events_of(&state, "drawing.remove_view").await;
    assert_eq!(
        removes.last().expect("remove")["facets"][crate::policy::POLICY_FACET]["principal"]["kind"],
        "agent"
    );
}

// ── Annotation edits are atomic (gap 4) ────────────────────────────────

/// Two annotations of one sheet at the same moment both land: the first is
/// held after it has read the sheet while the second runs, then released.
/// Before (copy, certify, replace -- without the lock between) the second
/// edit was committed and then overwritten by the first one's stale copy: a
/// lost update. Mutation: read the copy under a READ lock and commit under
/// a fresh write lock -> RED.
#[tokio::test]
async fn two_annotations_of_one_sheet_at_once_both_land() {
    let state = make_test_state().await;
    let (drawing_id, _) = bored_box_sheet(&state).await;
    let id = Uuid::parse_str(&drawing_id).expect("uuid");
    let sheet = drawing(&state, &drawing_id).await;
    let keyed: Vec<String> = sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| v["dimensions"].as_array().into_iter().flatten())
        .filter(|d| d["key"].is_string())
        .filter_map(|d| d["id"].as_str().map(str::to_string))
        .collect();
    assert!(keyed.len() >= 2, "two editable dimensions: {keyed:?}");
    let (a, b) = (keyed[0].clone(), keyed[1].clone());

    let (read, proceed) = crate::drawing_annotate::annotate_race_hook::install(id);
    let first = {
        let state = state.clone();
        let uri = format!("/api/drawings/{drawing_id}/dimensions/{a}");
        tokio::spawn(async move {
            call(
                &state,
                request(Method::PATCH, &uri, PERSON, Some(json!({ "prefix": "4X" }))),
            )
            .await
        })
    };
    read.notified().await;
    let second = {
        let state = state.clone();
        let uri = format!("/api/drawings/{drawing_id}/dimensions/{b}");
        tokio::spawn(async move {
            call(
                &state,
                request(
                    Method::PATCH,
                    &uri,
                    PERSON,
                    Some(json!({ "suffix": "TYP" })),
                ),
            )
            .await
        })
    };
    // Give the second edit every chance to run while the first is held: it
    // either completes (no lock: the race is set up) or waits on the lock.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !second.is_finished() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    proceed.notify_one();
    let (s1, b1) = first.await.expect("first");
    let (s2, b2) = second.await.expect("second");
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK), "{b1} / {b2}");
    let handle = state.drawings.get(&id).expect("drawing");
    let now = handle.read().await;
    assert_eq!(
        now.dimension_edit(&a).map(|e| e.prefix.clone()).as_deref(),
        Some("4X"),
        "the first edit stands"
    );
    assert_eq!(
        now.dimension_edit(&b).map(|e| e.suffix.clone()).as_deref(),
        Some("TYP"),
        "the second edit was not lost"
    );
}

// ── The "dimension once" rule exempts reference dimensions (gap 5) ─────

/// The bore's diameter stated a second time on another view, suppressed:
/// putting it back plain states it twice (refused, citing ISO 129-1, for a
/// person too); putting it back as a reference dimension (in parentheses)
/// does not. RED before the kernel counted only what the sheet states (the
/// suppressed duplicate already counted, so putting it back changed nothing
/// and was permitted). Mutation: drop the reference arm -> the reference
/// case is refused -> RED.
#[tokio::test]
async fn a_reference_duplicate_is_permitted_and_a_plain_one_refused() {
    use geometry_engine::drawing::dimension_edit::{DimensionEdit, Waiver};
    let state = make_test_state().await;
    let (drawing_id, bore) = bored_box_sheet(&state).await;
    let id = Uuid::parse_str(&drawing_id).expect("uuid");
    let handle = state.drawings.get(&id).expect("drawing");
    {
        let mut sheet = handle.write().await;
        let (home, mut copy) = sheet
            .views
            .iter()
            .enumerate()
            .find_map(|(vi, v)| {
                v.dimensions
                    .iter()
                    .find(|d| d.id == bore)
                    .map(|d| (vi, d.clone()))
            })
            .expect("the bore dimension");
        let other = (0..sheet.views.len())
            .find(|vi| *vi != home)
            .expect("another view");
        copy.id = "dup-bore".to_string();
        copy.key = Some("dup-bore".to_string());
        sheet.views[other].dimensions.push(copy);
        sheet.apply_dimension_edit(
            "dup-bore",
            DimensionEdit {
                suppressed: Some(Waiver {
                    by: "V. Sharma".to_string(),
                    reason: "stated on the other view".to_string(),
                    awaiting_person: false,
                }),
                ..DimensionEdit::default()
            },
        );
    }
    let uri = format!("/api/drawings/{drawing_id}/dimensions/dup-bore");
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &uri,
            PERSON,
            Some(json!({ "suppressed": null })),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "a plain duplicate is stated twice: {body}"
    );
    assert_eq!(refused_by(&body), vec!["std.iso129_1.dimension_once"]);
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &uri,
            PERSON,
            Some(json!({ "suppressed": null, "tolerance": { "type": "reference" } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "a reference duplicate is not: {body}");
}

// ── A restart keeps the approval history (gap 3) ───────────────────────

/// Refused, requested, approved; the server restarts (a new state over the
/// same database, booted by the production boot replay); the request is
/// still approved, its events are in the history, the document is served
/// whole (not quarantined), and the approval is still good -- once.
/// RED before approvals were events (they lived in memory). Mutation: skip
/// `approval.granted` in the fold -> RED.
#[tokio::test]
async fn the_approval_history_survives_a_restart() {
    use crate::durability_boot_tests::{build_state, open_db, temp_db_path};
    let path = temp_db_path();
    let (drawing_id, dim, request_id) = {
        let state = build_state(open_db(&path).await, true).await;
        let (drawing_id, dim) = bored_box_sheet(&state).await;
        let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
        let (_, refused) = call(
            &state,
            request(Method::POST, &uri, AGENT, Some(json!({ "value": 8.0 }))),
        )
        .await;
        let request_id = refused["details"]["approval_request"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("a request: {refused}"))
            .to_string();
        let (s, _) = decide(&state, &request_id, PERSON, "approve").await;
        assert_eq!(s, StatusCode::OK);
        state.timeline_recorder.flush().await.expect("persisted");
        state.audit_log.flush().await.expect("audit log persisted");
        (drawing_id, dim, request_id)
    };

    let state = build_state(open_db(&path).await, true).await;
    let status = serde_json::to_value(&*state.durability_status.read().await).expect("status");
    assert_eq!(
        status["state"], "active",
        "served whole after the restart: {status}"
    );
    assert_eq!(get_request(&state, &request_id).await["state"], "approved");
    let k = kinds(&audit_events(&state).await);
    for expected in ["approval.requested", "approval.granted", "policy.denied"] {
        assert!(
            k.iter().any(|x| x == expected),
            "{expected} after the restart: {k:?}"
        );
    }
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let (s, done) = call(
        &state,
        request(
            Method::POST,
            &uri,
            AGENT,
            Some(json!({ "value": 8.0, "approval_request_id": request_id })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{done}");
    assert_eq!(get_request(&state, &request_id).await["state"], "used");
}

/// The other sheet-changing routes ask the policy too: an empty sheet
/// (`POST /api/drawings`, make_drawing), a view edit (`PATCH
/// .../views/{view}`, update_view) and a deleted sheet (`DELETE
/// /api/drawings/{id}`, delete_drawing) each answer or record their
/// decision. Mutation: drop `decision.stamp` on drawing.delete -> RED.
#[tokio::test]
async fn an_empty_sheet_a_view_edit_and_a_delete_are_decided_and_recorded() {
    let state = make_test_state().await;
    let (drawing_id, _) = bored_box_sheet(&state).await;

    let (s, empty) = call(
        &state,
        request(
            Method::POST,
            "/api/drawings",
            AGENT,
            Some(json!({ "name": "blank", "sheet_size": "A4" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{empty}");
    let created = events_of(&state, "drawing.create").await;
    let facet = &created.last().expect("drawing.create")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(facet["action"], "make_drawing", "{facet}");
    assert_eq!(facet["principal"]["kind"], "agent");

    let sheet = drawing(&state, &drawing_id).await;
    let top = sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["name"] == "TOP")
        .and_then(|v| v["id"].as_str())
        .expect("TOP")
        .to_string();
    let (s, edited) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{drawing_id}/views/{top}"),
            AGENT,
            Some(json!({ "show_hidden": false })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{edited}");
    assert_eq!(edited["policy"]["action"], "update_view", "{edited}");
    assert!(
        edited["feedback"]["certificate_after"]["sound"].is_boolean(),
        "{edited}"
    );
    let updates = events_of(&state, "drawing.view.update").await;
    assert_eq!(
        updates.last().expect("view update")["facets"][crate::policy::POLICY_FACET]["action"],
        "update_view"
    );

    let blank = empty["id"].as_str().expect("id").to_string();
    let (s, gone) = call(
        &state,
        request(
            Method::DELETE,
            &format!("/api/drawings/{blank}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{gone}");
    let deletes = events_of(&state, "drawing.delete").await;
    assert_eq!(
        deletes.last().expect("drawing.delete")["facets"][crate::policy::POLICY_FACET]["action"],
        "delete_drawing"
    );
}

// ── Follow-up gaps (A)-(E) ─────────────────────────────────────────────

/// The bored box's sheet with its bore stated a second time on another
/// view, suppressed (the scene of the ISO 129-1 tests). Returns the sheet id.
async fn sheet_with_a_suppressed_duplicate(state: &AppState) -> String {
    use geometry_engine::drawing::dimension_edit::{DimensionEdit, Waiver};
    let (drawing_id, bore) = bored_box_sheet(state).await;
    let id = Uuid::parse_str(&drawing_id).expect("uuid");
    let handle = state.drawings.get(&id).expect("drawing");
    let mut sheet = handle.write().await;
    let (home, mut copy) = sheet
        .views
        .iter()
        .enumerate()
        .find_map(|(vi, v)| {
            v.dimensions
                .iter()
                .find(|d| d.id == bore)
                .map(|d| (vi, d.clone()))
        })
        .expect("the bore dimension");
    let other = (0..sheet.views.len())
        .find(|vi| *vi != home)
        .expect("another view");
    copy.id = "dup-bore".to_string();
    copy.key = Some("dup-bore".to_string());
    sheet.views[other].dimensions.push(copy);
    sheet.apply_dimension_edit(
        "dup-bore",
        DimensionEdit {
            suppressed: Some(Waiver {
                by: "V. Sharma".to_string(),
                reason: "stated on the other view".to_string(),
                awaiting_person: false,
            }),
            ..DimensionEdit::default()
        },
    );
    drawing_id
}

/// (A) A PERSON may proceed despite a drafting standard with a stated
/// reason; the waiver is recorded (`policy.waived`, the reason, the policy
/// id) and rides the change's decision. An agent's waiver is refused. RED
/// before `authorize_sheet` honoured `waiver_reason` (403 either way).
/// Mutation: drop the `unless` from dimension_once.cedar -> RED.
#[tokio::test]
async fn a_persons_stated_reason_waives_a_standard_and_an_agents_does_not() {
    let mut state = make_test_state().await;
    let drawing_id = sheet_with_a_suppressed_duplicate(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/dup-bore");
    let waive = format!("{uri}?waiver_reason=customer%20asked%20for%20it%20on%20both%20views");

    // Under the dev bypass nobody is signed in: the header-less caller's
    // waiver is refused (rules audit B4 -- a waiver is a person's signature).
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &waive,
            PERSON,
            Some(json!({ "suppressed": null })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "no login, no waiver: {body}");
    assert_eq!(refused_by(&body), vec!["std.iso129_1.dimension_once"]);

    // From here a credential is required, so a login is told apart.
    let dev = state.auth_posture;
    state.auth_posture = crate::auth_middleware::AuthPosture::Required;
    let login = format!(
        "Bearer {}",
        state
            .session_manager
            .auth_manager()
            .create_token(
                "user_varun",
                None,
                vec!["user".to_string()],
                session_manager::PrincipalKind::Human,
            )
            .expect("token")
            .token
    );
    let signed = |agent: Option<&str>| {
        let mut r = request(
            Method::PATCH,
            &waive,
            agent,
            Some(json!({ "suppressed": null })),
        );
        r.headers_mut()
            .insert("authorization", login.parse().expect("header"));
        r
    };

    let (s, body) = call(&state, signed(AGENT)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "an agent's waiver: {body}");
    assert_eq!(refused_by(&body), vec!["std.iso129_1.dimension_once"]);

    let (s, body) = call(&state, signed(PERSON)).await;
    assert_eq!(s, StatusCode::OK, "a person's waiver: {body}");
    state.auth_posture = dev;
    assert_eq!(
        body["policy"]["waiver"]["policies"],
        json!(["std.iso129_1.dimension_once"]),
        "{body}"
    );
    assert_eq!(
        body["policy"]["waiver"]["reason"],
        "customer asked for it on both views"
    );
    let waived: Vec<Value> = audit_events(&state)
        .await
        .into_iter()
        .filter(|e| e["kind"] == "policy.waived")
        .collect();
    assert_eq!(waived.len(), 1, "{waived:?}");
    assert_eq!(
        waived[0]["policies"],
        json!(["std.iso129_1.dimension_once"])
    );
    assert_eq!(waived[0]["reason"], "customer asked for it on both views");
    assert_eq!(waived[0]["principal"]["kind"], "human");
    let updates = events_of(&state, crate::drawing_annotate::DIMENSION_UPDATE_EVENT).await;
    let facet = &updates.last().expect("recorded")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(
        facet["waiver"]["reason"],
        "customer asked for it on both views"
    );
}

/// (B) An API key cannot decide an approval request, even one minted for a
/// person: approvals come only from an interactive session. RED before the
/// `interactive` fact (the key's decision was taken). Mutation: compute
/// `interactive` as true for any credential -> RED.
#[tokio::test]
async fn an_api_key_cannot_decide_an_approval_request() {
    let mut state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let (_, refused) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
            AGENT,
            Some(json!({ "value": 8.0 })),
        ),
    )
    .await;
    let request_id = refused["details"]["approval_request"]["id"]
        .as_str()
        .expect("request")
        .to_string();

    // From here a credential is required; a key minted for a person.
    state.auth_posture = crate::auth_middleware::AuthPosture::Required;
    let (raw, _) = state
        .session_manager
        .auth_manager()
        .create_api_key(
            "script-runner",
            "approval-fixture",
            vec!["ModifyGeometry".to_string(), "ViewGeometry".to_string()],
            None,
            session_manager::PrincipalKind::Human,
        )
        .expect("api key");
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/approvals/requests/{request_id}/decision"))
        .header("authorization", format!("ApiKey {raw}"))
        .header("content-type", "application/json")
        .body(Body::from(json!({ "decision": "approve" }).to_string()))
        .expect("request");
    let (s, body) = call(&state, req).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.approval_needs_interactive_session"]
    );
    assert_eq!(body["details"]["decision"]["principal"]["kind"], "human");
}

/// (C) Four-eyes, an installation's option: on, the user the request was
/// made under may not decide it; off (the default), they may. RED before
/// `authority.four_eyes`. Mutation: always pass `four_eyes: false` -> RED.
#[tokio::test]
async fn four_eyes_on_refuses_the_requesters_own_decision_and_off_allows_it() {
    for on in [true, false] {
        let mut state = make_test_state().await;
        state.four_eyes = on;
        let (drawing_id, dim) = bored_box_sheet(&state).await;
        // The agent works under the person's own login: the agent and the
        // person deciding are one user.
        let (_, refused) = call(
            &state,
            signed_in(
                &state,
                request(
                    Method::POST,
                    &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
                    AGENT,
                    Some(json!({ "value": 8.0 })),
                ),
            ),
        )
        .await;
        let request_id = refused["details"]["approval_request"]["id"]
            .as_str()
            .expect("request")
            .to_string();
        let (s, body) = decide(&state, &request_id, PERSON, "approve").await;
        if on {
            assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(refused_by(&body), vec!["authority.four_eyes"]);
            assert_eq!(get_request(&state, &request_id).await["state"], "pending");
        } else {
            assert_eq!(s, StatusCode::OK, "{body}");
        }
    }
}

/// (E) An approval is for the part as it was: approve, change the part,
/// and the retry is refused ("an earlier state of the part"). (D) Every
/// approval event carries the rule bundle's digest. RED before approvals
/// were bound to the model state (the retry went through). Mutation: skip
/// the model-state check in `reserve_matching` -> RED.
#[tokio::test]
async fn an_approval_is_refused_once_the_part_has_changed() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let (_, refused) = call(
        &state,
        request(Method::POST, &uri, AGENT, Some(json!({ "value": 8.0 }))),
    )
    .await;
    let request_id = refused["details"]["approval_request"]["id"]
        .as_str()
        .expect("request")
        .to_string();
    assert!(get_request(&state, &request_id).await["model_state"].is_string());
    let (s, _) = decide(&state, &request_id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::OK);

    // The person changes the part.
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({"width": 5.0, "depth": 5.0, "height": 5.0})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let (s, body) = call(
        &state,
        request(
            Method::POST,
            &uri,
            AGENT,
            Some(json!({ "value": 8.0, "approval_request_id": request_id })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    let reason = body["details"]["decision"]["approval"]["reason"]
        .as_str()
        .unwrap_or("");
    assert!(reason.contains("earlier state of the part"), "{body}");
    assert_eq!(get_request(&state, &request_id).await["state"], "approved");

    // (D) the digest, on the decisions and on every approval event.
    let digest = crate::policy::engine()
        .expect("policy")
        .digest()
        .to_string();
    assert_eq!(
        body["details"]["decision"]["bundle_digest"],
        digest.as_str()
    );
    for e in audit_events(&state).await {
        assert_eq!(e["bundle_digest"], digest.as_str(), "{e}");
    }
}

/// Resketching or deleting a feature changes the part: an agent is refused
/// (`authority.agent_part_edit_needs_human`, recorded `policy.denied`) and
/// nothing is appended; a person is not refused by the policy. RED before
/// the two routes asked the policy (the agent's delete went to the kernel).
/// Mutation: route `/api/timeline/suppress` to `suppress_feature` -> RED.
#[tokio::test]
async fn an_agent_cannot_resketch_or_delete_a_feature() {
    let state = make_test_state().await;
    let _ = bored_box_sheet(&state).await;
    let (s, body) = call(
        &state,
        request(Method::GET, "/api/timeline/parameters/main", PERSON, None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let cutter = body["parameters"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["command"].as_str().unwrap_or("").contains("cylinder"))
        .and_then(|p| p["sequence"].as_u64())
        .expect("the cutter's step");
    let suppresses = || async {
        events_of(&state, timeline_engine::mould::SUPPRESS_COMMAND)
            .await
            .len()
    };
    let before = suppresses().await;

    let (s, body) = call(
        &state,
        request(
            Method::POST,
            "/api/timeline/suppress",
            AGENT,
            Some(json!({ "target_sequences": [cutter] })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.agent_part_edit_needs_human"]
    );
    assert_eq!(suppresses().await, before, "nothing appended");
    let (s, body) = call(
        &state,
        request(
            Method::POST,
            "/api/timeline/resketch",
            AGENT,
            Some(json!({ "target_sequence": cutter, "csketch_id": Uuid::new_v4() })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.agent_part_edit_needs_human"]
    );
    let denied = audit_events(&state)
        .await
        .into_iter()
        .filter(|e| {
            e["kind"] == "policy.denied"
                && e["policies"] == json!(["authority.agent_part_edit_needs_human"])
        })
        .count();
    assert_eq!(denied, 2, "both refusals are recorded");

    // A person signed in is not refused by the policy (the kernel may still
    // refuse). The dev bypass is nobody's login (rules audit B4), so its
    // header-less caller is: `authority.person_part_edit_needs_login`.
    let (s, body) = call(
        &state,
        request(
            Method::POST,
            "/api/timeline/suppress",
            PERSON,
            Some(json!({ "target_sequences": [cutter] })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        refused_by(&body),
        vec!["authority.person_part_edit_needs_login"]
    );
    let mut state = state;
    state.auth_posture = crate::auth_middleware::AuthPosture::Required;
    let login = format!(
        "Bearer {}",
        state
            .session_manager
            .auth_manager()
            .create_token(
                "user_varun",
                None,
                vec!["user".to_string()],
                session_manager::PrincipalKind::Human,
            )
            .expect("token")
            .token
    );
    let mut signed = request(
        Method::POST,
        "/api/timeline/suppress",
        PERSON,
        Some(json!({ "target_sequences": [cutter] })),
    );
    signed
        .headers_mut()
        .insert("authorization", login.parse().expect("header"));
    let (s, body) = call(&state, signed).await;
    assert_ne!(s, StatusCode::FORBIDDEN, "{body}");
}

/// Approve and spend an approval on the bore (6 -> 8); returns the request id.
async fn spend_an_approval(state: &AppState, uri: &str) -> String {
    let set = |request_id: Option<&str>| {
        let mut b = json!({ "value": 8.0 });
        if let Some(r) = request_id {
            b["approval_request_id"] = json!(r);
        }
        request(Method::POST, uri, AGENT, Some(b))
    };
    let (_, refused) = call(state, set(None)).await;
    let request_id = refused["details"]["approval_request"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("the refusal opens a request: {refused}"))
        .to_string();
    let (s, decided) = decide(state, &request_id, PERSON, "approve").await;
    assert_eq!(s, StatusCode::OK, "{decided}");
    let (s, used) = call(state, set(Some(&request_id))).await;
    assert_eq!(s, StatusCode::OK, "{used}");
    assert_eq!(get_request(state, &request_id).await["state"], "used");
    request_id
}

async fn bore_reads(state: &AppState, drawing_id: &str, dim: &str) -> Option<f64> {
    dimension_value(&drawing(state, drawing_id).await, dim)
}

/// A spent approval stays spent when the change it let through is undone.
///
/// Two defects, one retry each (2026-12-02):
/// - retry 1: the edit planner and the approval's state read the WHOLE
///   history, undone tail included, so after the undo "8" read as the value
///   the bore already had: the edit was allowed as a no-op, with no person,
///   while the bore stayed 6 (RED on the old code: 200);
/// - retry 2: with the approval events on the undoable timeline, the first
///   retry's `policy.denied` appended to it, an append after an undo
///   discards the undone tail -- `approval.used` with it -- and the same
///   approval was good again.
#[tokio::test]
async fn a_spent_approval_stays_spent_after_its_change_is_undone() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let request_id = spend_an_approval(&state, &uri).await;

    // Undo until the bore reads 6 again.
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    for _ in 0..8 {
        if bore_reads(&state, &drawing_id, &dim)
            .await
            .is_some_and(|v| (v - 6.0).abs() < 1e-6)
        {
            break;
        }
        let _ = state.timeline_recorder.settle().await;
        let (s, undone) = call(
            &state,
            request(
                Method::POST,
                "/api/timeline/undo",
                PERSON,
                Some(json!({ "session_id": session.to_string() })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{undone}");
    }
    let bore = bore_reads(&state, &drawing_id, &dim).await;
    assert!(
        bore.is_some_and(|v| (v - 6.0).abs() < 1e-6),
        "undo takes the bore back to 6 (reads {bore:?})"
    );

    for attempt in 1..=2 {
        let (s, body) = call(
            &state,
            request(
                Method::POST,
                &uri,
                AGENT,
                Some(json!({ "value": 8.0, "approval_request_id": request_id })),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "retry {attempt} must not spend the approval again: {body}"
        );
    }
    assert_eq!(get_request(&state, &request_id).await["state"], "used");
    let bore = bore_reads(&state, &drawing_id, &dim).await;
    assert!(
        bore.is_some_and(|v| (v - 6.0).abs() < 1e-6),
        "the bore stays at 6 (reads {bore:?})"
    );
}

/// Clearing the design history does not erase who asked, who approved and
/// what was spent. RED with the approval events on the timeline: the clear
/// deletes them and the request answers 404.
#[tokio::test]
async fn clearing_the_history_keeps_the_approval_record() {
    let state = make_test_state().await;
    let (drawing_id, dim) = bored_box_sheet(&state).await;
    let uri = format!("/api/drawings/{drawing_id}/dimensions/{dim}");
    let request_id = spend_an_approval(&state, &uri).await;

    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let (s, cleared) = call(
        &state,
        request(
            Method::POST,
            "/api/timeline/clear",
            PERSON,
            Some(json!({ "session_id": session.to_string() })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{cleared}");

    let (s, kept) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/approvals/requests/{request_id}"),
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "the request outlives the clear: {kept}");
    assert_eq!(kept["state"], "used", "{kept}");
}

/// The sheet's dimensions route -- what the agent's `drawing_dimensions`
/// reads -- answers the certificate's station graph, one line per axis, so
/// the agent and the sheet card say the same thing. Mutation: drop
/// `station_completeness` from `drawing_annotate::certificate_summary` ->
/// RED.
#[tokio::test]
async fn the_dimensions_route_answers_the_station_graph() {
    let state = make_test_state().await;
    let (drawing_id, _) = bored_box_sheet(&state).await;
    let (s, body) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/drawings/{drawing_id}/dimensions"),
            PERSON,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let lines = body["certificate"]["station_completeness"]["summary"]
        .as_array()
        .unwrap_or_else(|| panic!("the certificate carries the station graph: {body}"));
    let axes: Vec<&str> = lines
        .iter()
        .take(3)
        .filter_map(|l| l.as_str())
        .filter_map(|l| l.split(' ').next())
        .collect();
    assert_eq!(axes, vec!["X", "Y", "Z"], "one line per axis: {lines:?}");
}
