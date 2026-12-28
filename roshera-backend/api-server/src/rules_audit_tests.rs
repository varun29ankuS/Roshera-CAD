//! The rule bypasses and silent checks of the 2026-12-08 rules audit
//! (vault `Research/2026-12-08-rules-and-workflows-audit.md`), each driven
//! through the live routes: B4 (who mints a person's key; a person's key is
//! a script), B5 (the signer comes from the login), B7 (four-eyes at use),
//! B8 (the export escapes are a person's), B1/B2 (the mould's linked set and
//! its one resolver), B10 (GD&T an agent proposes, a person confirms), S5/S6
//! (decisions returned, approvals listed), C6 (one export gate), C7 (one
//! definition of an agent).
//!
//! Every refusal test asserts the rule that refused it by id; every bypass
//! closed has a test that the legitimate use beside it still works.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::auth_middleware::AuthPosture;
use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

const AGENT_NAME: &str = "Claude";

/// One request: method, path, headers, body.
async fn call(
    state: &AppState,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = match body {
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

/// A login session's bearer token for `user` (a person at the app).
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

/// `POST /api/auth/keys` declaring `principal`, with `credential`.
async fn mint(
    state: &AppState,
    credential: &str,
    agent_header: bool,
    principal: Value,
) -> (StatusCode, Value) {
    let mut headers = vec![("Authorization", credential)];
    if agent_header {
        headers.push(("X-Roshera-Agent", AGENT_NAME));
    }
    call(
        state,
        Method::POST,
        "/api/auth/keys",
        &headers,
        Some(json!({ "name": "a key", "principal": principal })),
    )
    .await
}

/// A minted key's `Authorization` value.
async fn api_key(state: &AppState, credential: &str, principal: Value) -> String {
    let (s, b) = mint(state, credential, false, principal).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    format!("ApiKey {}", b["key"].as_str().expect("the raw key"))
}

/// The policy ids a refusal names.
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

/// A box through the live route; its object uuid.
async fn make_box(state: &AppState, headers: &[(&str, &str)], w: f64, d: f64, h: f64) -> String {
    let (s, b) = call(
        state,
        Method::POST,
        "/api/geometry/box",
        headers,
        Some(json!({ "width": w, "depth": d, "height": h })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["object"]["id"].as_str().expect("box id").to_string()
}

/// `(event id, value)` of the editable parameter `key` of the latest step
/// whose command contains `command`.
async fn parameter(
    state: &AppState,
    headers: &[(&str, &str)],
    command: &str,
    key: &str,
) -> (String, f64) {
    let (s, b) = call(
        state,
        Method::GET,
        "/api/timeline/parameters/main",
        headers,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["parameters"]
        .as_array()
        .expect("parameters")
        .iter()
        .rev()
        .find(|p| p["key"] == key && p["command"].as_str().is_some_and(|c| c.contains(command)))
        .map(|p| {
            (
                p["event_id"].as_str().expect("event id").to_string(),
                p["value"].as_f64().expect("value"),
            )
        })
        .unwrap_or_else(|| panic!("no editable {command}.{key}: {b}"))
}

/// A 20 mm box with a 6 mm bore through it and its registered drawing:
/// (drawing id, bore dimension id).
async fn bored_box_sheet(state: &AppState, headers: &[(&str, &str)]) -> (String, String) {
    let box_uuid = make_box(state, headers, 20.0, 20.0, 20.0).await;
    let (s, c) = call(
        state,
        Method::POST,
        "/api/geometry/cylinder",
        headers,
        Some(json!({"center": [0.0, 0.0, -1.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 22.0})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let cyl_uuid = c["object"]["id"].as_str().expect("cyl id").to_string();
    let (s, o) = call(
        state,
        Method::POST,
        "/api/geometry/boolean",
        headers,
        Some(json!({"operation": "difference", "object_a": box_uuid, "object_b": cyl_uuid})),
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
        Method::POST,
        &format!("/api/parts/uuid/{part}/drawing"),
        headers,
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let drawing_id = d["id"].as_str().expect("drawing id").to_string();
    let (s, sheet) = call(
        state,
        Method::GET,
        &format!("/api/drawings/{drawing_id}"),
        headers,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{sheet}");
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

// ── B4: who mints a person's key; a person's key is a script ──────────────

/// An agent's credential, or any API key, mints only an agent's key (or one
/// of unknown kind) -- never a person's. RED before the mint compared the
/// requested kind with the caller's: every one of these answered 200 and the
/// new key was a PERSON to the policy.
#[tokio::test]
async fn an_agent_or_a_key_cannot_mint_a_persons_key() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let agent_key = api_key(
        &state,
        &person,
        json!({ "kind": "agent", "model": "goose" }),
    )
    .await;
    let persons_key = api_key(&state, &person, json!({ "kind": "human" })).await;

    for (credential, header, who) in [
        (agent_key.as_str(), false, "an agent's key"),
        (persons_key.as_str(), false, "a person's API key"),
        (person.as_str(), true, "a login sending the agent header"),
    ] {
        let (s, b) = mint(&state, credential, header, json!({ "kind": "human" })).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{who}: {b}");
        assert_eq!(b["error"], json!("KEY_KIND_ABOVE_CREDENTIAL"), "{who}: {b}");
    }
    // ...but each may mint an agent's key.
    let (s, b) = mint(
        &state,
        &agent_key,
        false,
        json!({ "kind": "agent", "model": "goose" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// Legitimate use: a person logged in makes a key for their agent, and may
/// make a key of any kind.
#[tokio::test]
async fn a_logged_in_person_mints_a_key_of_any_kind() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    for principal in [
        json!({ "kind": "agent", "model": "goose" }),
        json!({ "kind": "human" }),
        json!({ "kind": "unspecified" }),
    ] {
        let (s, b) = mint(&state, &person, false, principal.clone()).await;
        assert_eq!(s, StatusCode::OK, "{principal}: {b}");
    }
}

/// A person's API key is a script: it does not change a part's value, nor
/// resketch or delete a feature (`authority.person_value_needs_login`,
/// `authority.person_part_edit_needs_login`). The same person logged in
/// does. RED before: the key's mould answered 200.
#[tokio::test]
async fn a_persons_api_key_changes_no_value_and_no_feature() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let key = api_key(&state, &person, json!({ "kind": "human" })).await;
    make_box(&state, &[("Authorization", &person)], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &[("Authorization", &person)], "box", "width").await;

    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[("Authorization", &key)],
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["authority.person_value_needs_login"]);

    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/suppress",
        &[("Authorization", &key)],
        Some(json!({ "target_sequences": [0] })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["authority.person_part_edit_needs_login"]
    );

    // The person, logged in.
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[("Authorization", &person)],
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["policy"]["decision"], json!("allow"), "S5: {b}");
}

// ── B5: the signer comes from the login ────────────────────────────────────

/// An agent's suppression is signed by the server with the agent's name,
/// whatever the body says, and is not a waiver: the certificate lists it as
/// awaiting a person and the sheet is not complete. RED before: the stored
/// signer was the body's "V. Sharma" and the sheet stayed complete.
#[tokio::test]
async fn an_agents_suppression_is_signed_by_the_server_and_awaits_a_person() {
    let state = make_test_state().await;
    // A plate whose 20 mm thickness is stated once: taking it off leaves a
    // gap the sheet owes.
    let plate = make_box(&state, &[], 120.0, 60.0, 20.0).await;
    let (s, d) = call(
        &state,
        Method::POST,
        &format!("/api/parts/uuid/{plate}/drawing"),
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let drawing_id = d["id"].as_str().expect("drawing id").to_string();
    let (_, sheet) = call(
        &state,
        Method::GET,
        &format!("/api/drawings/{drawing_id}"),
        &[],
        None,
    )
    .await;
    let dim = sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| v["dimensions"].as_array().into_iter().flatten())
        .find(|d| (d["value"].as_f64().unwrap_or(f64::NAN) - 20.0).abs() < 1e-6)
        .and_then(|d| d["id"].as_str())
        .expect("the 20 mm thickness is on the sheet")
        .to_string();
    let (s, b) = call(
        &state,
        Method::PATCH,
        &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "suppressed": { "by": "V. Sharma", "reason": "stated in the note" } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let waiver = &b["dimension"]["edit"]["suppressed"];
    assert_ne!(
        waiver["by"],
        json!("V. Sharma"),
        "the body names no signer: {b}"
    );
    assert_eq!(waiver["by"], json!("Claude (agent)"), "{b}");
    assert_eq!(waiver["awaiting_person"], json!(true), "{b}");
    assert_eq!(b["certificate"]["complete"], json!(false), "{b}");
    assert!(
        b["certificate"]["omissions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|o| o["waiver"]["awaiting_person"] == json!(true)),
        "{b}"
    );
}

/// Legitimate use: a person logged in suppresses a dimension; the waiver is
/// theirs (their login), the sheet stays complete, and the waiver is in the
/// audit log.
#[tokio::test]
async fn a_logged_in_persons_suppression_is_their_waiver() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let auth = [("Authorization", person.as_str())];
    let (drawing_id, dim) = bored_box_sheet(&state, &auth).await;
    let (s, b) = call(
        &state,
        Method::PATCH,
        &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
        &auth,
        Some(json!({ "suppressed": { "reason": "stated in the note" } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let waiver = &b["dimension"]["edit"]["suppressed"];
    assert_eq!(waiver["by"], json!("user_varun"), "{b}");
    assert!(waiver.get("awaiting_person").is_none() || waiver["awaiting_person"] == json!(false));
    assert!(
        state
            .audit_log
            .entries()
            .iter()
            .any(|e| e.kind == "dimension.waived" && e.params["by"] == json!("user_varun")),
        "S5: the waiver is in the audit log"
    );
}

/// B5 across a restart: an agent's suppression is still awaiting a person
/// after the server restarts, and the sheet is still not complete -- the
/// flag travels in the recorded edit (`drawing.dimension.update`), which
/// boot replays; it is not only in the live kernel `Waiver`, where the
/// "legacy waiver reads as signed" default would make it a person's
/// signature after a restart. Beside it, a person's signed waiver is still
/// their waiver after the restart (legitimate use).
#[tokio::test]
async fn an_agents_suppression_still_awaits_a_person_after_a_restart() {
    use crate::durability_boot_tests::{
        build_state, dispatch, dispatch_signed_in, get, open_db, patch, post, settle, temp_db_path,
    };
    /// The id of the dimension of `value` mm on the sheet.
    fn dimension_of(sheet: &Value, value: f64) -> String {
        sheet["views"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|v| v["dimensions"].as_array().into_iter().flatten())
            .find(|d| (d["value"].as_f64().unwrap_or(f64::NAN) - value).abs() < 1e-6)
            .and_then(|d| d["id"].as_str())
            .unwrap_or_else(|| panic!("a {value} mm dimension is on the sheet: {sheet}"))
            .to_string()
    }
    let path = temp_db_path();
    let drawing_id = {
        let state = build_state(open_db(&path).await, true).await;
        let (s, b) = dispatch(
            &state,
            post(
                "/api/geometry/box",
                json!({ "width": 120.0, "depth": 60.0, "height": 20.0 }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let plate = b["object"]["id"].as_str().expect("plate").to_string();
        let (s, d) = dispatch(
            &state,
            post(&format!("/api/parts/uuid/{plate}/drawing"), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        let drawing_id = d["id"].as_str().expect("drawing id").to_string();
        let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{drawing_id}"))).await;
        // The agent takes the 20 mm thickness off; a person signed in takes
        // the 120 mm length off.
        let mut agents = patch(
            &format!(
                "/api/drawings/{drawing_id}/dimensions/{}",
                dimension_of(&sheet, 20.0)
            ),
            json!({ "suppressed": { "reason": "stated in the note" } }),
        );
        agents
            .headers_mut()
            .insert("x-roshera-agent", AGENT_NAME.parse().expect("agent header"));
        let (s, b) = dispatch(&state, agents).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["dimension"]["edit"]["suppressed"]["awaiting_person"],
            json!(true),
            "{b}"
        );
        let (s, b) = dispatch_signed_in(
            &state,
            patch(
                &format!(
                    "/api/drawings/{drawing_id}/dimensions/{}",
                    dimension_of(&sheet, 120.0)
                ),
                json!({ "suppressed": { "reason": "on the stock list" } }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        settle(&state).await;
        drawing_id
    };

    // Restart: a fresh server on the same store; boot replays the history.
    let state = build_state(open_db(&path).await, true).await;
    let (s, cert) = dispatch(
        &state,
        get(&format!("/api/drawings/{drawing_id}/certificate")),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{cert}");
    let waivers: Vec<&Value> = cert["omissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o.get("waiver").filter(|w| !w.is_null()))
        .collect();
    assert!(
        waivers
            .iter()
            .any(|w| w["by"] == json!("Claude (agent)") && w["awaiting_person"] == json!(true)),
        "the agent's suppression still awaits a person after the restart: {cert}"
    );
    assert!(
        waivers.iter().any(|w| w["by"] == json!("test-person")
            && w.get("awaiting_person").is_none_or(|a| a == &json!(false))),
        "the person's waiver is still theirs after the restart: {cert}"
    );
    assert_eq!(
        cert["complete"],
        json!(false),
        "the agent's gap is still owed after the restart: {cert}"
    );
}

/// The title block's approver is the person logged in, never the text sent;
/// an agent and a person's API key cannot approve
/// (`authority.sheet_approval_is_human`,
/// `authority.sheet_approval_needs_login`). RED before: the text was stored
/// as sent, and the API key's approval stood.
#[tokio::test]
async fn the_sheet_approver_is_the_login_not_the_text() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let auth = [("Authorization", person.as_str())];
    let key = api_key(&state, &person, json!({ "kind": "human" })).await;
    let (drawing_id, _) = bored_box_sheet(&state, &auth).await;
    let uri = format!("/api/drawings/{drawing_id}/title-block");

    let (s, b) = call(
        &state,
        Method::PATCH,
        &uri,
        &[("Authorization", &key)],
        Some(json!({ "approved_by": "J. Smith" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["authority.sheet_approval_needs_login"]);

    let (s, b) = call(
        &state,
        Method::PATCH,
        &uri,
        &[("Authorization", &person), ("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "approved_by": "J. Smith" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        refused_by(&b).contains(&"authority.sheet_approval_is_human".to_string()),
        "{b}"
    );

    let (s, b) = call(
        &state,
        Method::PATCH,
        &uri,
        &auth,
        Some(json!({ "approved_by": "J. Smith" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["approved_by"], json!("user_varun"), "{b}");
    assert_eq!(b["policy"]["decision"], json!("allow"), "S5: {b}");
    assert!(
        state
            .audit_log
            .entries()
            .iter()
            .any(|e| e.kind == "sheet.approved" && e.params["by"] == json!("user_varun")),
        "S5: the approval is in the audit log"
    );
}

// ── B7: four-eyes at use ───────────────────────────────────────────────────

/// With four-eyes on, a person's direct approval cannot be used by their own
/// agent (`authority.four_eyes`). RED before: the direct approval was made
/// with `four_eyes: false` hard-coded and its use never checked the user,
/// so one person approved and used their own change.
#[tokio::test]
async fn four_eyes_holds_when_a_direct_approval_is_used() {
    let mut state = make_test_state().await;
    state.four_eyes = true;
    // One person, signed in, approves directly; their own agent (working
    // under their login) presents it.
    let person = bearer(&state, "user_varun");
    let (drawing_id, dim) = bored_box_sheet(&state, &[]).await;
    let (s, approval) = call(
        &state,
        Method::POST,
        "/api/approvals",
        &[("Authorization", &person)],
        Some(json!({ "action": "set_dimension", "drawing_id": drawing_id, "dimension_id": dim, "value": 8.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{approval}");
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
        &[("Authorization", &person), ("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "value": 8.0, "approval_id": approval["approval_id"] })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["authority.four_eyes"]);
    assert!(
        b["details"]["approval_request"].is_null(),
        "a four-eyes refusal opens no request: {b}"
    );
}

/// Legitimate use: with four-eyes on, another person's approval lets the
/// agent make exactly that change.
#[tokio::test]
async fn four_eyes_lets_another_persons_approval_through() {
    let mut state = login_state().await;
    state.four_eyes = true;
    let approver = bearer(&state, "user_checker");
    let user = bearer(&state, "user_varun");
    let (drawing_id, dim) = bored_box_sheet(&state, &[("Authorization", &user)]).await;
    let (s, approval) = call(
        &state,
        Method::POST,
        "/api/approvals",
        &[("Authorization", &approver)],
        Some(json!({ "action": "set_dimension", "drawing_id": drawing_id, "dimension_id": dim, "value": 8.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{approval}");
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
        &[("Authorization", &user), ("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "value": 8.0, "approval_id": approval["approval_id"] })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

// ── S5 / S6: approval visibility ───────────────────────────────────────────

/// A person's direct approval is in their approvals list, marked direct.
/// RED before: the list showed agents' requests only.
#[tokio::test]
async fn a_direct_approval_is_listed() {
    let state = make_test_state().await;
    let person = bearer(&state, "user_varun");
    let (drawing_id, dim) = bored_box_sheet(&state, &[]).await;
    let (s, approval) = call(
        &state,
        Method::POST,
        "/api/approvals",
        &[("Authorization", &person)],
        Some(json!({ "action": "set_dimension", "drawing_id": drawing_id, "dimension_id": dim, "value": 8.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{approval}");
    let (s, list) = call(&state, Method::GET, "/api/approvals/requests", &[], None).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let listed = list["requests"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["approval_id"] == approval["approval_id"])
        .unwrap_or_else(|| panic!("the direct approval is listed: {list}"));
    assert_eq!(listed["origin"], json!("direct"), "{listed}");
    assert_eq!(listed["state"], json!("approved"), "{listed}");
}

/// Every mutating drawing and history route answers the decision that let
/// it through (`policy`). RED before: rename, title block, add view, make
/// drawing, delete drawing and a mould answered without it.
#[tokio::test]
async fn the_decision_is_returned_to_the_caller() {
    let state = make_test_state().await;
    let (drawing_id, _) = bored_box_sheet(&state, &[]).await;
    let (s, b) = call(
        &state,
        Method::PATCH,
        &format!("/api/drawings/{drawing_id}/rename"),
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "name": "bracket" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["policy"]["action"], json!("rename"), "rename: {b}");
    let (s, b) = call(
        &state,
        Method::PATCH,
        &format!("/api/drawings/{drawing_id}/title-block"),
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "material": "6061-T6" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["policy"]["action"],
        json!("set_title_block"),
        "title block: {b}"
    );
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/drawings",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "name": "empty" })),
    )
    .await;
    assert!(s.is_success(), "{b}");
    assert_eq!(b["policy"]["action"], json!("make_drawing"), "make: {b}");
    let empty = b["id"].as_str().expect("id").to_string();
    let (s, b) = call(
        &state,
        Method::DELETE,
        &format!("/api/drawings/{empty}"),
        &[("X-Roshera-Agent", AGENT_NAME)],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["policy"]["action"],
        json!("delete_drawing"),
        "delete: {b}"
    );
}

// ── B1 / B2: the mould's linked set and its one resolver ───────────────────

/// One approval of one parameter moves that parameter only: a `linked` list
/// the server did not derive is refused. RED before: an agent holding a
/// person's approval of `width` moved `height` with it.
#[tokio::test]
async fn an_agent_mould_cannot_move_an_unapproved_linked_parameter() {
    let state = make_test_state().await;
    make_box(&state, &[], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &[], "box", "width").await;
    let agent = [("X-Roshera-Agent", AGENT_NAME)];
    let mould = |approval: Option<&str>, linked: Value| {
        let mut body = json!({ "target_event_id": event, "parameter": "width", "value": 30.0, "linked": linked });
        if let Some(a) = approval {
            body["approval_request_id"] = json!(a);
        }
        body
    };
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &agent,
        Some(mould(None, json!([]))),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let request = b["details"]["approval_request"]["id"]
        .as_str()
        .expect("a request opens")
        .to_string();
    let person = bearer(&state, "user_varun");
    let (s, d) = call(
        &state,
        Method::POST,
        &format!("/api/approvals/requests/{request}/decision"),
        &[("Authorization", &person)],
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &agent,
        Some(mould(
            Some(&request),
            json!([{ "target_event_id": event, "parameter": "height" }]),
        )),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["kind"], json!("LinkedSetMismatch"), "{b}");
    let (_, height) = parameter(&state, &[], "box", "height").await;
    assert_eq!(height, 20.0, "height never moved");
    // The approval was not spent: the change it names still goes through.
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &agent,
        Some(mould(Some(&request), json!([]))),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// Audit attack 2: a primary that does not move, with another parameter in
/// `linked`, is not a free pass. RED before: `changes_value` was false, the
/// agent was permitted with no approval, and `height` moved.
#[tokio::test]
async fn a_no_op_primary_cannot_carry_a_linked_change() {
    let state = make_test_state().await;
    make_box(&state, &[], 20.0, 30.0, 30.0).await;
    let (event, width) = parameter(&state, &[], "box", "width").await;
    let (_, height_before) = parameter(&state, &[], "box", "height").await;
    assert!(
        (height_before - width).abs() > 1.0,
        "fixture: the linked parameter is at another value"
    );
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({
            "target_event_id": event, "parameter": "width", "value": width,
            "linked": [{ "target_event_id": event, "parameter": "height" }],
        })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["kind"], json!("LinkedSetMismatch"), "{b}");
    let (_, height) = parameter(&state, &[], "box", "height").await;
    assert_eq!(height, height_before, "height never moved");
}

/// A mould target the policy cannot resolve is refused, never committed
/// undecided: a direction component is not a size. RED before: the agent's
/// mould of `axis_z` reached the mould with no decision and committed.
#[tokio::test]
async fn an_agent_mould_of_a_direction_component_is_refused() {
    let state = make_test_state().await;
    let (s, c) = call(
        &state,
        Method::POST,
        "/api/geometry/cylinder",
        &[],
        Some(json!({"center": [0.0, 0.0, 0.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 10.0})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let _ = state.timeline_recorder.settle().await;
    fn direction_key(v: &Value) -> Option<String> {
        match v {
            Value::Object(map) => map.iter().find_map(|(k, v)| {
                if k.starts_with("axis_") && v.is_number() {
                    Some(k.clone())
                } else {
                    direction_key(v)
                }
            }),
            Value::Array(a) => a.iter().find_map(direction_key),
            _ => None,
        }
    }
    let (event, key) = {
        let timeline = state.timeline.read().await;
        let events = timeline
            .get_branch_events(&timeline_engine::BranchId::main(), None, None)
            .unwrap_or_default();
        events
            .iter()
            .rev()
            .find_map(|e| match &e.operation {
                timeline_engine::Operation::Generic { parameters, .. } => {
                    direction_key(parameters).map(|k| (e.id.0.to_string(), k))
                }
                _ => None,
            })
            .expect("the cylinder records its axis components")
    };
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "target_event_id": event, "parameter": key, "value": 2.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["kind"], json!("UnknownParameter"), "{b}");
}

// ── B8 / C6: one export gate; the escapes are a person's ───────────────────

/// An agent may not ship a solid the kernel verified unsound
/// (`ship_known_defect`: only `release.person_may_ship_known_defect` permits
/// it); a person may, with the escape. RED
/// before: the agent's `acknowledge_unsound: true` exported it.
#[tokio::test]
async fn an_agent_cannot_use_acknowledge_unsound_on_export() {
    let state = make_test_state().await;
    let (uuid, _) = crate::export_unsound_gate_tests::unsound_verified_box(&state).await;
    let body =
        json!({ "format": "STL", "objects": [uuid.to_string()], "acknowledge_unsound": true });
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/export",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(body.clone()),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    // No shipped rule permits it (an installation may add one), so Cedar's
    // default deny refuses it, the hint naming the rule file.
    assert_eq!(refused_by(&b), vec!["default_deny"]);
    assert_eq!(
        b["details"]["decision"]["action"],
        json!("ship_known_defect"),
        "{b}"
    );
    assert!(
        b["hint"]
            .as_str()
            .is_some_and(|h| h.contains("policies/release.cedar")),
        "{b}"
    );
    // A person signed in (legitimate use: a known-unsound draft for review).
    let person = bearer(&state, "user_varun");
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/export",
        &[("Authorization", &person)],
        Some(body),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // A stray flag on a sound part is no escape and is not refused.
    let (sound, _) = crate::export_unsound_gate_tests::sound_verified_box(&state).await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/export",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(
            json!({ "format": "STL", "objects": [sound.to_string()], "acknowledge_unsound": true }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// The drawing exports answer an unverified solid as the mesh export does:
/// refused, typed. RED before: the sheet of a never-verified solid exported.
#[tokio::test]
async fn a_drawing_export_of_an_unverified_solid_is_refused_like_a_mesh_export() {
    let state = make_test_state().await;
    let (uuid, _) = crate::export_unsound_gate_tests::never_verified_box(&state).await;
    let (s, d) = call(
        &state,
        Method::POST,
        &format!("/api/parts/uuid/{uuid}/drawing"),
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let id = d["id"].as_str().expect("drawing id");
    let (mesh, mb) = call(
        &state,
        Method::POST,
        "/api/export",
        &[],
        Some(json!({ "format": "STL", "objects": [uuid.to_string()] })),
    )
    .await;
    assert_eq!(mesh, StatusCode::UNPROCESSABLE_ENTITY, "{mb}");
    for format in ["svg", "pdf", "dxf"] {
        let (s, b) = call(
            &state,
            Method::GET,
            &format!("/api/drawings/{id}/{format}"),
            &[],
            None,
        )
        .await;
        assert_eq!(s, mesh, "{format}: the same answer as the mesh export: {b}");
    }
}

/// The sheet's layout escape is the same release decision: an agent's
/// `acknowledge_layout_issues` on a sheet whose layout check fails is
/// refused (`ship_known_defect`, no shipped permit); a person's draft for
/// review goes through. RED before: the flag was honoured for anyone.
#[tokio::test]
async fn an_agent_cannot_use_acknowledge_layout_issues_on_export() {
    let state = make_test_state().await;
    let id = crate::sheet_export_gate_tests::quality_failing_drawing(&state).await;
    let uri = format!("/api/drawings/{id}/pdf?acknowledge_layout_issues=true");
    let (s, b) = call(
        &state,
        Method::GET,
        &uri,
        &[("X-Roshera-Agent", AGENT_NAME)],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["default_deny"]);
    assert_eq!(
        b["details"]["decision"]["action"],
        json!("ship_known_defect"),
        "{b}"
    );
    assert_eq!(
        b["details"]["decision"]["facts"]["layout_failed"],
        json!(true),
        "{b}"
    );
    let person = bearer(&state, "user_varun");
    let (s, _) = call(
        &state,
        Method::GET,
        &uri,
        &[("Authorization", &person)],
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "a signed-in person's draft-for-review export"
    );
}

/// Shipping a known defect is a person's SIGNATURE (tier 1: only a person
/// signed in signs): the anonymous dev user and a person's API key are
/// refused by `release.known_defect_needs_login`, on the mesh export's
/// `acknowledge_unsound` and the sheet's `acknowledge_layout_issues` alike;
/// the same person signed in ships the draft. RED before: both were 200
/// (`authority.human_may_edit` and `release.person_may_ship_known_defect`
/// permitted any Human, signed in or not).
#[tokio::test]
async fn only_a_signed_in_person_ships_a_known_defect() {
    let state = make_test_state().await;
    let (uuid, _) = crate::export_unsound_gate_tests::unsound_verified_box(&state).await;
    let body =
        json!({ "format": "STL", "objects": [uuid.to_string()], "acknowledge_unsound": true });
    let person = bearer(&state, "user_varun");
    let key = api_key(&state, &person, json!({ "kind": "human" })).await;
    let id = crate::sheet_export_gate_tests::quality_failing_drawing(&state).await;
    let sheet = format!("/api/drawings/{id}/pdf?acknowledge_layout_issues=true");
    for (who, headers) in [
        ("the anonymous dev user", vec![]),
        ("a person's API key", vec![("Authorization", key.as_str())]),
    ] {
        let (s, b) = call(
            &state,
            Method::POST,
            "/api/export",
            &headers,
            Some(body.clone()),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{who}, mesh: {b}");
        assert_eq!(
            refused_by(&b),
            vec!["release.known_defect_needs_login"],
            "{who}, mesh: {b}"
        );
        let (s, b) = call(&state, Method::GET, &sheet, &headers, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{who}, sheet: {b}");
        assert_eq!(
            refused_by(&b),
            vec!["release.known_defect_needs_login"],
            "{who}, sheet: {b}"
        );
    }
    // Legitimate use: the person signed in ships the known-defective drafts.
    let signed_in = [("Authorization", person.as_str())];
    let (s, b) = call(&state, Method::POST, "/api/export", &signed_in, Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = call(&state, Method::GET, &sheet, &signed_in, None).await;
    assert_eq!(s, StatusCode::OK, "the signed-in person's draft sheet");
}

/// Legitimate use beside C6: the ordinary person's flow -- build, edit a
/// value from the sheet (the part rebuilds from its history), export the
/// PDF -- is not refused as unverified. The one export gate refuses a solid
/// with no current soundness answer; the rebuild a mould reconciles must
/// leave one.
#[tokio::test]
async fn a_person_exports_the_sheet_after_editing_the_part_from_it() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let auth = [("Authorization", person.as_str())];
    let (drawing_id, dim) = bored_box_sheet(&state, &auth).await;
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/drawings/{drawing_id}/dimensions/{dim}"),
        &auth,
        Some(json!({ "value": 8.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let readings: Vec<String> = {
        let model = state.model.read().await;
        model
            .solids
            .iter()
            .map(|(id, _)| {
                format!(
                    "{id}: {:?}",
                    model.soundness_reading(id).map(|r| r.is_stale())
                )
            })
            .collect()
    };
    let (s, b) = call(
        &state,
        Method::GET,
        &format!("/api/drawings/{drawing_id}/pdf"),
        &auth,
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "the person's PDF after an edit; stale readings {readings:?}: {b}"
    );
}

// ── B10: GD&T an agent proposes, a person confirms ─────────────────────────

/// An agent's datum is recorded `proposed`; an agent cannot confirm it
/// (`gdt.confirmation_is_human`); a person logged in does, and it reads
/// `confirmed`. A person's own datum is confirmed as made. RED before: no
/// GD&T route passed a policy and nothing said who decided a datum.
#[tokio::test]
async fn an_agents_datum_is_proposed_until_a_person_confirms() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let agent = [
        ("Authorization", person.as_str()),
        ("X-Roshera-Agent", AGENT_NAME),
    ];
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/geometry/box",
        &[("Authorization", &person)],
        Some(json!({ "width": 10.0, "depth": 10.0, "height": 10.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let part = b["solid_id"].as_u64().expect("solid id");
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/agent/parts/{part}/datums"),
        &agent,
        Some(json!({ "label": "A", "selector": { "kind": "planar", "normal_dir": [0.0, 0.0, -1.0] } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("proposed"), "{b}");
    assert_eq!(b["policy"]["action"], json!("designate_datum"), "{b}");

    let datum_status = |g: &Value, label: &str| {
        g["datums"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["label"] == label)
            .map(|d| d["review"].clone())
            .unwrap_or(Value::Null)
    };
    let (_, g) = call(
        &state,
        Method::GET,
        &format!("/api/agent/parts/{part}/gdt"),
        &agent,
        None,
    )
    .await;
    assert_eq!(datum_status(&g, "A"), json!("proposed"), "{g}");

    let confirm = format!("/api/agent/parts/{part}/gdt/confirm");
    let (s, b) = call(
        &state,
        Method::POST,
        &confirm,
        &agent,
        Some(json!({ "datum": "A" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["gdt.confirmation_is_human"]);

    let (s, b) = call(
        &state,
        Method::POST,
        &confirm,
        &[("Authorization", &person)],
        Some(json!({ "datum": "A" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, g) = call(
        &state,
        Method::GET,
        &format!("/api/agent/parts/{part}/gdt"),
        &[("Authorization", &person)],
        None,
    )
    .await;
    assert_eq!(datum_status(&g, "A"), json!("confirmed"), "{g}");

    // A person's own datum is decided as made.
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/agent/parts/{part}/datums"),
        &[("Authorization", &person)],
        Some(json!({ "label": "B", "selector": { "kind": "planar", "normal_dir": [1.0, 0.0, 0.0] } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("confirmed"), "{b}");
}

/// A 40 x 40 x 20 block with a Ø6.8 through hole, as `person`: its solid id.
async fn drilled_block(state: &AppState, person: &str) -> u64 {
    let make = |uri: &'static str, body: Value| async move {
        let auth = [("Authorization", person)];
        let (s, b) = call(state, Method::POST, uri, &auth, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{uri}: {b}");
        b
    };
    let block = make(
        "/api/geometry/box",
        json!({ "width": 40.0, "depth": 40.0, "height": 20.0 }),
    )
    .await;
    let drill = make(
        "/api/geometry/cylinder",
        json!({ "center": [5.0, 5.0, -50.0], "axis": [0.0, 0.0, 1.0], "radius": 3.4, "height": 100.0 }),
    )
    .await;
    let cut = make(
        "/api/geometry/boolean",
        json!({ "operation": "difference", "object_a": block["object"]["id"], "object_b": drill["object"]["id"] }),
    )
    .await;
    cut["solid_id"].as_u64().expect("solid id")
}

/// An agent reads which threads a hole could carry and proposes one; the hole
/// is not tapped until a person confirms, an agent cannot, and undo takes the
/// confirmation back. RED before: there was no way to state a thread at all.
#[tokio::test]
async fn an_agents_thread_is_a_proposal_until_a_person_confirms() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let by_person = [("Authorization", person.as_str())];
    let by_agent = [
        ("Authorization", person.as_str()),
        ("X-Roshera-Agent", AGENT_NAME),
    ];
    let part = drilled_block(&state, &person).await;
    let threads = format!("/api/agent/parts/{part}/threads");
    let confirm = format!("/api/agent/parts/{part}/gdt/confirm");
    let hole = |b: &Value| b["holes"][0].clone();

    let (s, asked) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(s, StatusCode::OK, "{asked}");
    assert_eq!(asked["open_questions"], json!(1), "{asked}");
    assert_eq!(
        hole(&asked)["could_be"][0]["thread"],
        json!("M8"),
        "{asked}"
    );
    let wall = hole(&asked)["face_id"].clone();

    let state_it = |designation: &str| json!({ "face_ids": [wall], "designation": designation });
    let (s, b) = call(
        &state,
        Method::POST,
        &threads,
        &by_agent,
        Some(state_it("M10")),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error"], json!("invalid_thread"), "{b}");

    let (s, b) = call(
        &state,
        Method::POST,
        &threads,
        &by_agent,
        Some(state_it("M8")),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("proposed"), "{b}");
    let annotation = b["holes"][0]["annotation_id"].clone();
    let (_, proposed) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(
        hole(&proposed)["thread"]["review"],
        json!("proposed"),
        "{proposed}"
    );
    assert_eq!(
        hole(&proposed)["hole"],
        hole(&asked)["hole"],
        "not the hole's thread yet"
    );
    assert_eq!(proposed["open_questions"], json!(1), "{proposed}");

    let this = json!({ "annotation_id": annotation });
    let (s, b) = call(
        &state,
        Method::POST,
        &confirm,
        &by_agent,
        Some(this.clone()),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (_, still) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(still, proposed, "a refused confirmation changes nothing");

    let (s, b) = call(&state, Method::POST, &confirm, &by_person, Some(this)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, now) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(hole(&now)["thread"]["review"], json!("confirmed"), "{now}");
    assert!(
        hole(&now)["hole"]
            .as_str()
            .is_some_and(|h| h.ends_with("M8 - 6H")),
        "{now}"
    );
    assert_eq!(now["open_questions"], json!(0), "{now}");

    let _ = state.timeline_recorder.settle().await;
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let back = json!({ "session_id": session.to_string() });
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/undo",
        &by_person,
        Some(back),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, undone) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(
        hole(&undone)["thread"]["review"],
        json!("proposed"),
        "{undone}"
    );
}

/// A person's own thread needs no second step, reaches every hole named or
/// none, and is taken back by its id.
#[tokio::test]
async fn a_persons_thread_is_stated_as_made() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let by_person = [("Authorization", person.as_str())];
    let part = drilled_block(&state, &person).await;
    let threads = format!("/api/agent/parts/{part}/threads");
    let (_, asked) = call(&state, Method::GET, &threads, &by_person, None).await;
    let wall = asked["holes"][0]["face_id"].clone();

    let with_a_wrong_face = json!({ "face_ids": [wall, 999_999], "designation": "M8" });
    let (s, b) = call(
        &state,
        Method::POST,
        &threads,
        &by_person,
        Some(with_a_wrong_face),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    let (_, after) = call(&state, Method::GET, &threads, &by_person, None).await;
    assert_eq!(after, asked, "all of the holes or none");

    let good = json!({ "face_ids": [wall, wall], "designation": "m8", "class": "6G" });
    let (s, b) = call(&state, Method::POST, &threads, &by_person, Some(good)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("confirmed"), "{b}");
    assert_eq!(b["thread"], json!("M8 - 6G"), "{b}");
    assert_eq!(
        b["holes"].as_array().map(Vec::len),
        Some(1),
        "one hole, named twice"
    );

    let id = b["holes"][0]["annotation_id"]
        .as_str()
        .expect("id")
        .to_string();
    let one = format!("{threads}/{id}");
    let (s, b) = call(&state, Method::DELETE, &one, &by_person, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, gone) = call(&state, Method::GET, &threads, &by_person, None).await;
    assert_eq!(gone, asked);
}

/// 'This hole is plain' closes the question a hole of a tapping size asks:
/// from an agent it is a proposal, a person confirms it, and it can be taken
/// back. RED before: the question could be answered with a thread only.
#[tokio::test]
async fn a_hole_can_be_answered_as_plain() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let by_person = [("Authorization", person.as_str())];
    let by_agent = [
        ("Authorization", person.as_str()),
        ("X-Roshera-Agent", AGENT_NAME),
    ];
    let part = drilled_block(&state, &person).await;
    let threads = format!("/api/agent/parts/{part}/threads");
    let (_, asked) = call(&state, Method::GET, &threads, &by_agent, None).await;
    let wall = asked["holes"][0]["face_id"].clone();

    let odd = json!({ "face_ids": [wall], "designation": "none", "depth": 5.0 });
    let (s, b) = call(&state, Method::POST, &threads, &by_agent, Some(odd)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");

    let plain = json!({ "face_ids": [wall], "designation": "none" });
    let (s, b) = call(
        &state,
        Method::POST,
        &threads,
        &by_agent,
        Some(plain.clone()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("proposed"), "{b}");
    let id = b["holes"][0]["annotation_id"].clone();
    let (_, still) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(still["open_questions"], json!(1), "{still}");

    let confirm = format!("/api/agent/parts/{part}/gdt/confirm");
    let this = json!({ "annotation_id": id });
    let (s, b) = call(&state, Method::POST, &confirm, &by_person, Some(this)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, now) = call(&state, Method::GET, &threads, &by_agent, None).await;
    assert_eq!(now["open_questions"], json!(0), "{now}");
    assert_eq!(now["holes"][0]["thread"]["label"], json!("none"), "{now}");
    assert_eq!(
        now["holes"][0]["thread"]["review"],
        json!("confirmed"),
        "{now}"
    );
    assert_eq!(now["holes"][0]["hole"], asked["holes"][0]["hole"], "{now}");

    let (s, b) = call(&state, Method::POST, &threads, &by_person, Some(plain)).await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "one answer a hole: {b}"
    );
    let one = format!("{threads}/{}", id.as_str().expect("id"));
    let (s, b) = call(&state, Method::DELETE, &one, &by_person, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, gone) = call(&state, Method::GET, &threads, &by_person, None).await;
    assert_eq!(gone, asked);
}

/// A refused GD&T edit does not re-label the item it was refused on: a
/// person's confirmed datum stays confirmed when an agent's attempt to
/// designate the same letter is refused. RED when the review was recorded
/// before the kernel edit (the refused attempt left a `gdt.proposed` that
/// read as the datum's review).
#[tokio::test]
async fn a_refused_agent_gdt_edit_leaves_a_confirmed_datum_confirmed() {
    let state = login_state().await;
    let person = bearer(&state, "user_varun");
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/geometry/box",
        &[("Authorization", &person)],
        Some(json!({ "width": 10.0, "depth": 10.0, "height": 10.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let part = b["solid_id"].as_u64().expect("solid id");
    let datums = format!("/api/agent/parts/{part}/datums");
    let (s, b) = call(
        &state,
        Method::POST,
        &datums,
        &[("Authorization", &person)],
        Some(json!({ "label": "A", "selector": { "kind": "planar", "normal_dir": [0.0, 0.0, -1.0] } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["review"], json!("confirmed"), "{b}");
    let (s, b) = call(
        &state,
        Method::POST,
        &datums,
        &[("Authorization", &person), ("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "label": "A", "selector": { "kind": "planar", "normal_dir": [0.0, 0.0, 1.0] } })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "the letter is taken: {b}");
    let (_, g) = call(
        &state,
        Method::GET,
        &format!("/api/agent/parts/{part}/gdt"),
        &[("Authorization", &person)],
        None,
    )
    .await;
    let review = g["datums"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["label"] == "A")
        .map(|d| d["review"].clone());
    assert_eq!(review, Some(json!("confirmed")), "{g}");
}

/// Sending the sheet's current approver back is no act: another person
/// saving the title block's other fields does not re-sign the approval as
/// themselves (and is not asked to be signed in to approve).
#[tokio::test]
async fn resending_the_current_approver_does_not_re_sign_the_sheet() {
    let state = login_state().await;
    let approver = bearer(&state, "user_varun");
    let other = bearer(&state, "user_checker");
    let (drawing_id, _) = bored_box_sheet(&state, &[("Authorization", &approver)]).await;
    let uri = format!("/api/drawings/{drawing_id}/title-block");
    let (s, b) = call(
        &state,
        Method::PATCH,
        &uri,
        &[("Authorization", &approver)],
        Some(json!({ "approved_by": "approve" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["approved_by"], json!("user_varun"), "{b}");
    let (s, b) = call(
        &state,
        Method::PATCH,
        &uri,
        &[("Authorization", &other)],
        Some(json!({ "material": "S275", "approved_by": "user_varun" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["approved_by"], json!("user_varun"), "not re-signed: {b}");
    assert!(b.get("approval_policy").is_none(), "no approval act: {b}");
}

// ── C7: one definition of an agent ─────────────────────────────────────────

/// An agent's credential is an agent whether or not it sends the header:
/// the intent gate asks it for its intent, and gate 6 counts its work. RED
/// before: both read the header only, so the agent key without it built
/// with no intent and no verification owed.
#[tokio::test]
async fn an_agent_credential_without_the_header_is_an_agent_to_every_gate() {
    let mut state = login_state().await;
    state.intent_posture = crate::IntentPosture::AgentRequests;
    let person = bearer(&state, "user_varun");
    let key = api_key(
        &state,
        &person,
        json!({ "kind": "agent", "model": "goose" }),
    )
    .await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/geometry/box",
        &[("Authorization", &key)],
        Some(json!({ "width": 10.0, "depth": 10.0, "height": 10.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error_code"], json!("intent_required"), "{b}");

    let with_intent = [
        ("Authorization", key.as_str()),
        ("X-Roshera-Intent", "mounting%20bracket%2040%20x%2030"),
    ];
    make_box(&state, &with_intent, 10.0, 10.0, 10.0).await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/checkpoint",
        &with_intent,
        Some(json!({ "name": "cover plate 40 x 30 x 3", "skip_verification": false })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["error_code"], json!("verification_required"), "{b}");
}

// ── Decision (a), Varun 2026-12-08: dev mode honours a real login ─────────
//
// Under ROSHERA_DEV_INSECURE (`make_test_state`), a request carrying a VALID
// credential is that principal, and a valid login is signed in; a request
// with none, or with one the server rejects, is the anonymous dev user, who
// is not signed in. Every response says dev mode is on.

/// One request, with the response's headers.
async fn call_with_headers(
    state: &AppState,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap) {
    let mut b = Request::builder().method(Method::GET).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let response = build_router(state.clone())
        .oneshot(b.body(Body::empty()).expect("request builds"))
        .await
        .expect("the router answers");
    (response.status(), response.headers().clone())
}

/// An agent's mould of the box's width that waits on a person: the id of the
/// approval request it opened.
async fn agents_pending_request(state: &AppState) -> String {
    make_box(state, &[], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(state, &[], "box", "width").await;
    let (s, b) = call(
        state,
        Method::POST,
        "/api/timeline/mould",
        &[("X-Roshera-Agent", AGENT_NAME)],
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    b["details"]["approval_request"]["id"]
        .as_str()
        .expect("a request opens")
        .to_string()
}

/// A person signed in at the app, against a dev-mode server, is signed in:
/// their value change goes through as theirs. RED before: the bearer was
/// ignored, the request was the dev user, and the change was refused
/// (`authority.person_value_needs_login`).
#[tokio::test]
async fn in_dev_mode_a_valid_login_is_signed_in_and_changes_a_value() {
    let state = make_test_state().await;
    let person = bearer(&state, "user_varun");
    let auth = [("Authorization", person.as_str())];
    make_box(&state, &auth, 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &auth, "box", "width").await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &auth,
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["policy"]["principal"]["user_id"],
        json!("user_varun"),
        "{b}"
    );
    assert_eq!(b["policy"]["principal"]["logged_in"], json!(true), "{b}");
}

/// A valid API key against a dev-mode server is the principal it was minted
/// for: an agent's key is an agent (its value change waits on a person),
/// under the user who minted it. RED before: the key was ignored and the
/// request was the dev user, a person to the policy.
#[tokio::test]
async fn in_dev_mode_a_valid_api_key_is_that_principal() {
    let state = make_test_state().await;
    let person = bearer(&state, "user_varun");
    let key = api_key(
        &state,
        &person,
        json!({ "kind": "agent", "model": "goose" }),
    )
    .await;
    make_box(&state, &[], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &[], "box", "width").await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[("Authorization", &key)],
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["authority.agent_value_needs_human"]);
    let principal = &b["details"]["decision"]["principal"];
    assert_eq!(principal["kind"], json!("agent"), "{b}");
    assert_eq!(principal["user_id"], json!("user_varun"), "{b}");
}

/// No credential against a dev-mode server is the anonymous dev user: it
/// reads and builds, and it is refused a person's signature -- a value
/// change, a sheet's approval -- because it is nobody signed in.
#[tokio::test]
async fn in_dev_mode_no_credential_is_the_dev_user_and_is_refused_a_signature() {
    let state = make_test_state().await;
    make_box(&state, &[], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &[], "box", "width").await;
    let (s, b) = call(
        &state,
        Method::POST,
        "/api/timeline/mould",
        &[],
        Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(refused_by(&b), vec!["authority.person_value_needs_login"]);
    let principal = &b["details"]["decision"]["principal"];
    assert_eq!(principal["user_id"], json!("dev-insecure"), "{b}");
    assert_eq!(principal["logged_in"], json!(false), "{b}");
    assert!(
        principal.get("rejected_credential").is_none(),
        "no credential was sent, none was rejected: {b}"
    );
}

/// An INVALID credential against a dev-mode server is not a 401 -- the
/// MCP's stale key and the app's old token keep working -- it is the
/// anonymous dev user, and when that is refused a signature the refusal says
/// the credential it sent was rejected. RED before: the refusal said nothing
/// of the credential (it was ignored unread).
#[tokio::test]
async fn in_dev_mode_an_invalid_credential_is_the_dev_user_and_its_refusal_names_it() {
    let state = make_test_state().await;
    make_box(&state, &[], 20.0, 20.0, 20.0).await;
    let (event, _) = parameter(&state, &[], "box", "width").await;
    for (credential, scheme) in [
        ("Bearer not-a-token-anyone-minted", "Bearer"),
        ("ApiKey not-a-key-anyone-minted", "ApiKey"),
    ] {
        let auth = [("Authorization", credential)];
        let (s, b) = call(&state, Method::GET, "/api/kernel/state", &auth, None).await;
        assert_eq!(s, StatusCode::OK, "{scheme}: not refused at the door: {b}");
        let (s, b) = call(
            &state,
            Method::POST,
            "/api/timeline/mould",
            &auth,
            Some(json!({ "target_event_id": event, "parameter": "width", "value": 30.0 })),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{scheme}: {b}");
        assert_eq!(refused_by(&b), vec!["authority.person_value_needs_login"]);
        let message = b["error"].as_str().unwrap_or_default();
        assert!(
            message.contains(scheme)
                && message.contains("rejected")
                && message.contains("anonymous dev user"),
            "{scheme}: the refusal names the rejected credential: {b}"
        );
        assert!(
            !message.contains("not-a-"),
            "the refusal never repeats the secret: {message}"
        );
        assert_eq!(
            b["details"]["decision"]["principal"]["user_id"],
            json!("dev-insecure"),
            "{b}"
        );
    }
}

/// Dev mode says so on every response (`X-Roshera-Dev-Insecure: 1`), the
/// public probe and a refusal included, and CORS lets the app (:5173) read
/// it; a server requiring a credential sends no such header.
#[tokio::test]
async fn dev_mode_says_so_on_every_response_and_the_app_can_read_it() {
    let app = [("Origin", "http://localhost:5173")];
    let dev = make_test_state().await;
    for uri in ["/health", "/api/kernel/state", "/api/drawings/not-a-uuid"] {
        let (_, h) = call_with_headers(&dev, uri, &app).await;
        assert_eq!(
            h.get("x-roshera-dev-insecure")
                .and_then(|v| v.to_str().ok()),
            Some("1"),
            "{uri}: {h:?}"
        );
        let exposed = h
            .get("access-control-expose-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            exposed.contains("x-roshera-dev-insecure"),
            "{uri}: a cross-origin app can read it only if CORS exposes it: {h:?}"
        );
    }
    let required = login_state().await;
    for uri in ["/health", "/api/kernel/state"] {
        let (_, h) = call_with_headers(&required, uri, &app).await;
        assert!(
            h.get("x-roshera-dev-insecure").is_none(),
            "{uri}: not in dev mode: {h:?}"
        );
    }
}

/// Approving an agent's approval request is a person's signature: the
/// anonymous dev user cannot give it (`authority.approval_needs_interactive_session`,
/// now read as signed in). RED before: the dev user approved it.
#[tokio::test]
async fn in_dev_mode_the_anonymous_dev_user_cannot_approve_an_agents_request() {
    let state = make_test_state().await;
    let request = agents_pending_request(&state).await;
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/approvals/requests/{request}/decision"),
        &[],
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(
        refused_by(&b),
        vec!["authority.approval_needs_interactive_session"]
    );
}

/// Legitimate use: a person signed in, against a dev-mode server, approves
/// the agent's request, and the approval is theirs.
#[tokio::test]
async fn in_dev_mode_a_logged_in_person_approves_an_agents_request() {
    let state = make_test_state().await;
    let request = agents_pending_request(&state).await;
    let person = bearer(&state, "user_varun");
    let (s, b) = call(
        &state,
        Method::POST,
        &format!("/api/approvals/requests/{request}/decision"),
        &[("Authorization", &person)],
        Some(json!({ "decision": "approve" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["state"], json!("approved"), "{b}");
}
