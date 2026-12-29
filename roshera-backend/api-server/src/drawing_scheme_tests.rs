//! What a sheet is measured from, set, read and cleared through the REAL
//! router: one recorded event each, stamped with the policy's decision, undone
//! and redone; refused by name before anything is recorded.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

use crate::drawing_dimensions_tests::{
    assert_delta, bore, bore_at, bored_box, call, planes, request, sheet, twice_bored_box, AGENT,
    PERSON,
};
use crate::router_integration_tests::make_test_state;
use crate::AppState;

async fn set(state: &AppState, id: &str, scheme: Value) -> (StatusCode, Value) {
    let body = json!({ "scheme": scheme });
    let uri = format!("/api/drawings/{id}/scheme");
    call(state, request(Method::PATCH, &uri, AGENT, Some(body))).await
}

async fn read(state: &AppState, id: &str) -> Value {
    let uri = format!("/api/drawings/{id}/scheme");
    let (s, b) = call(state, request(Method::GET, &uri, AGENT, None)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

async fn history(state: &AppState, verb: &str) {
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    let uri = format!("/api/timeline/{verb}");
    let body = json!({ "session_id": session.to_string() });
    let (s, b) = call(state, request(Method::POST, &uri, PERSON, Some(body))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

async fn scheme_events(state: &AppState) -> Vec<Value> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let events = timeline
        .get_branch_events(&timeline_engine::BranchId::main(), None, None)
        .unwrap_or_default();
    let mut found: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.operation {
            timeline_engine::Operation::Generic {
                command_type,
                parameters,
            } if command_type == timeline_engine::replay::DRAWING_SET_SCHEME_KIND => {
                Some((e.sequence_number, parameters.clone()))
            }
            _ => None,
        })
        .collect();
    found.sort_by_key(|(n, _)| *n);
    found.into_iter().map(|(_, p)| p).collect()
}

fn row(sheet: &Value) -> [f64; 2] {
    let site = &sheet["hole_sites"][0];
    [
        site["x_mm"].as_f64().expect("x"),
        site["y_mm"].as_f64().expect("y"),
    ]
}

/// From the far sides of a bored block, set by an agent: the hole table is
/// measured from there, the answer says nothing is free or said twice, one
/// event carries the decision and persistent ids only, and undo, redo and clear
/// move the sheet between the two.
///
/// Mutation: record the numbers the agent sent -> the faces are lost at the
/// replay -> RED.
#[tokio::test]
async fn a_scheme_is_set_undone_and_cleared_through_the_route() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x) = planes(&state, solid, 0).await;
    let (_, y) = planes(&state, solid, 1).await;
    let plain = row(&sheet(&state, &id).await);
    assert_eq!(plain, [30.0, 20.0], "fixture: from the corner");
    assert_eq!(read(&state, &id).await["scheme"], Value::Null);

    let datums = json!([{ "face": x }, { "face": y }, "part_end"]);
    let (s, body) = set(&state, &id, json!({ "datums": datums })).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_delta("set scheme", &body);
    assert_eq!(body["locations"]["exactly_once"], true, "{body}");
    assert_eq!(body["locations"]["by_scheme"], true, "{body}");
    assert_eq!(body["replayed_from_history"], true, "{body}");
    assert_eq!(row(&sheet(&state, &id).await), [-30.0, -20.0]);

    let events = scheme_events(&state).await;
    assert_eq!(events.len(), 1);
    let facet = &events[0]["facets"][crate::policy::POLICY_FACET];
    assert_eq!(facet["decision"], "allow", "{facet}");
    assert_eq!(facet["action"], "set_scheme", "{facet}");
    let kept = &events[0]["params"]["scheme"]["datums"][0]["face"];
    assert_eq!(kept.as_str().map(str::len), Some(32), "{kept}");
    // Read back by the numbers the part has now.
    let now = read(&state, &id).await;
    assert_eq!(now["scheme"]["datums"], datums, "{now}");
    assert_eq!(now["locations"]["exactly_once"], true, "{now}");

    history(&state, "undo").await;
    assert_eq!(row(&sheet(&state, &id).await), plain);
    history(&state, "redo").await;
    assert_eq!(row(&sheet(&state, &id).await), [-30.0, -20.0]);

    let uri = format!("/api/drawings/{id}/scheme");
    let clear = || request(Method::DELETE, &uri, AGENT, None);
    let (s, body) = call(&state, clear()).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(row(&sheet(&state, &id).await), plain);
    assert_eq!(scheme_events(&state).await.len(), 2);
    let (s, body) = call(&state, clear()).await;
    assert!(!s.is_success(), "nothing left to clear: {body}");
    assert_eq!(scheme_events(&state).await.len(), 2);
}

/// A scheme that is not so, or that no sheet can show yet, or that names a face
/// the part does not have, is refused with the reason; the sheet and the
/// history stay as they were.
///
/// Mutation: record before judging -> an event for a refused scheme -> RED.
#[tokio::test]
async fn a_scheme_the_sheet_cannot_show_is_refused_and_not_recorded() {
    let state = make_test_state().await;
    let (id, solid) = twice_bored_box(&state).await;
    let (lo, hi) = planes(&state, solid, 0).await;
    let holes = [
        bore_at(&state, solid, -15.0).await,
        bore_at(&state, solid, 15.0).await,
    ];
    let before = sheet(&state, &id).await;
    let corner = json!(["part_end", "part_end", "part_end"]);
    let with = |measured: Value, features: Value| {
        json!({
            "datums": corner,
            "groups": [{
                "name": "the two bores",
                "features": features,
                "direction": "x",
                "measured": measured,
            }],
        })
    };
    let centre = json!({ "between": [lo, hi] });
    let cases = [
        (
            with(
                json!({
                    "how": "polar",
                    "centre": "of_members",
                    "angle_from": { "direction": "x" },
                    "equally_spaced": false,
                }),
                json!(holes),
            ),
            "the two bores",
        ),
        (
            with(json!({ "how": "chain" }), json!([999_999])),
            "face 999999",
        ),
        (
            with(
                json!({ "how": "symmetric_about", "place": centre }),
                json!([holes[0], lo]),
            ),
            "",
        ),
        (json!({ "datums": ["part_end"] }), "not a location scheme"),
    ];
    for (scheme, says) in cases {
        let (s, body) = set(&state, &id, scheme.clone()).await;
        assert!(s.is_client_error(), "{scheme}: {s} {body}");
        assert!(body.to_string().contains(says), "{says}: {body}");
    }
    assert!(scheme_events(&state).await.is_empty());
    assert_eq!(sheet(&state, &id).await, before);

    // The same two bores, said the way they are.
    let good = with(
        json!({ "how": "symmetric_about", "place": centre }),
        json!(holes),
    );
    let (s, body) = set(&state, &id, good).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["locations"]["exactly_once"], true, "{body}");
}

/// What was authored on a size stays when the locations are measured another
/// way, and a sheet moved to other paper keeps its scheme.
#[tokio::test]
async fn a_size_keeps_its_tolerance_and_new_paper_keeps_the_scheme() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let b = bore(&state, solid).await;
    let first = sheet(&state, &id).await;
    let size = first["views"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|v| v["dimensions"].as_array().cloned().unwrap_or_default())
        .find(|d| d["kind"] == "extent")
        .expect("an overall size");
    let dim = size["id"].as_str().unwrap();
    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{dim}"),
            PERSON,
            Some(json!({ "tolerance": { "type": "symmetric", "pm": 0.1 } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let authored = sheet(&state, &id).await["dimension_edits"].clone();

    let datums = json!([{ "face": b }, { "face": b }, "part_end"]);
    let (s, body) = set(&state, &id, json!({ "datums": datums })).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let after = sheet(&state, &id).await;
    assert_eq!(after["dimension_edits"], authored);
    assert_eq!(body["certificate"]["sound"], true, "{body}");

    let (s, body) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/sheet"),
            AGENT,
            Some(json!({ "sheet_size": "A2" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let moved = sheet(&state, &id).await;
    assert_eq!(moved["location_scheme"], after["location_scheme"]);
}

async fn write_note(state: &AppState, id: &str) {
    let uri = format!("/api/drawings/{id}/notes");
    let body = json!({ "notes": ["NO PAINT."] });
    let (s, b) = call(state, request(Method::POST, &uri, AGENT, Some(body))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// A written note and a section somebody chose stay on the sheet when its
/// locations are measured from other faces, and when that is undone.
#[tokio::test]
async fn a_scheme_keeps_the_notes_and_the_chosen_section() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let b = bore(&state, solid).await;
    let chosen = json!({
        "view": { "shows": "section", "on": "TOP", "cuts": [{ "through": [b] }] },
        "scale": 0.5,
    });
    let uri = format!("/api/drawings/{id}/views/chosen");
    let (s, body) = call(&state, request(Method::POST, &uri, AGENT, Some(chosen))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    write_note(&state, &id).await;
    let before = sheet(&state, &id).await;
    let view = before["authored_views"]
        .as_object()
        .and_then(|m| m.keys().next().cloned())
        .expect("the chosen section is on the sheet");
    let carried = |now: &Value| {
        assert_eq!(now["sheet_notes"], before["sheet_notes"]);
        assert_eq!(now["authored_views"], before["authored_views"]);
        let views = now["views"].as_array().expect("views");
        assert!(views.iter().any(|v| v["id"] == view.as_str()), "{view}");
    };

    let (_, x) = planes(&state, solid, 0).await;
    let datums = json!([{ "face": x }, "part_end", "part_end"]);
    let (s, body) = set(&state, &id, json!({ "datums": datums })).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["not_applied"], json!([]), "{body}");
    carried(&sheet(&state, &id).await);
    history(&state, "undo").await;
    carried(&sheet(&state, &id).await);
}

/// The refusal names what the scheme did to the sheet, and nothing the sheet
/// already had.
///
/// Mutation: keep the errors of `before` -> RED; drop the messages -> RED.
#[tokio::test]
async fn only_a_layout_fault_the_scheme_brings_is_named() {
    use crate::drawing_scheme::new_layout_errors;
    let state = make_test_state().await;
    let (id, _) = bored_box(&state, 60.0).await;
    let id = uuid::Uuid::parse_str(&id).expect("id");
    let (_, handle) = state.drawings.get_with_owner(&id).expect("sheet");
    let clean = handle.read().await.clone();
    assert_eq!(new_layout_errors(&clean, &clean), Vec::<String>::new());
    let mut outside = clean.clone();
    outside.views[0].position_mm[0] = -500.0;
    let named = new_layout_errors(&clean, &outside);
    let name = &clean.views[0].name;
    assert!(
        named
            .iter()
            .any(|m| m.contains(name.as_str()) && m.contains("past the drawing frame")),
        "{named:?}"
    );
    assert_eq!(new_layout_errors(&outside, &outside), Vec::<String>::new());
}

/// A sheet its history cannot rebuild is drawn from the live part; what was
/// written on it comes along.
///
/// Mutation: leave `sheet_notes` out of `rebuilt_with` -> RED.
#[tokio::test]
async fn a_sheet_drawn_from_the_live_part_keeps_its_notes() {
    use crate::drawing_mgr::rebuilt_with;
    let state = make_test_state().await;
    let (id, _) = bored_box(&state, 60.0).await;
    write_note(&state, &id).await;
    let id = uuid::Uuid::parse_str(&id).expect("id");
    let (_, handle) = state.drawings.get_with_owner(&id).expect("sheet");
    let before = handle.read().await.clone();
    assert_eq!(before.sheet_notes.len(), 1, "fixture");
    let mut live = before.clone();
    live.sheet_notes.clear();
    let op = geometry_engine::operations::recorder::RecordedOperation::new("drawing.set_scheme");
    let got = rebuilt_with(&state, id, &op, &before, live, |_| false).await;
    assert!(!got.from_history);
    assert_eq!(got.sheet.sheet_notes, before.sheet_notes);
}
