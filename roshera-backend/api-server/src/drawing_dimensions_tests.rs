//! The agent's dimensioning tools through the REAL router (drawing tools
//! slice 2; disconnection gate: every route is hit; policy gate: every
//! mutating drawing route asks the Cedar policy).
//!
//! * each tool's route measures what the agent names, answers the slice-1
//!   `delta` and `warning`, and records one `drawing.layout.update` event
//!   carrying the policy's decision;
//! * per action, the case the policy forbids is refused naming the policy id
//!   and the tool to use instead, and changes nothing; the permitted case
//!   commits;
//! * an added dimension survives the sheet being rebuilt from its history;
//! * every mutating drawing route in the router asks the policy.
//!
//! The part is a box with a bore through its middle: its automatic sheet
//! states the box's extents and the bore's size and place (from the corner
//! datum, in the hole table), so a length from the box's FAR face to the
//! bore's axis is a statement the sheet does not make yet -- and the same
//! length made a second time is a repetition the drafting standard refuses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use geometry_engine::readable::adjacency::{attributed_adjacency_graph, FaceGeometry};

use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

pub(crate) const AGENT: Option<&str> = Some("Claude");
pub(crate) const PERSON: Option<&str> = None;

pub(crate) fn request(
    method: Method,
    uri: &str,
    agent: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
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

pub(crate) async fn call(state: &AppState, req: Request<Body>) -> (StatusCode, Value) {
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

/// A box `w` x 40 x 30 with a Ø6 bore through its middle along Z, built
/// through the live routes, and its automatic sheet: (drawing id, solid).
pub(crate) async fn bored_box(state: &AppState, w: f64) -> (String, u32) {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({ "width": w, "depth": 40.0, "height": 30.0 })),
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
            Some(json!({"center": [0.0, 0.0, -50.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 100.0})),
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
    let (part, solid) = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| (*e.key(), *e.value()))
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
    (
        d["id"].as_str().expect("drawing id").to_string(),
        solid as u32,
    )
}

/// The part's two planes square to `axis` (the lower, the upper) and the
/// distance between them.
async fn planes_apart(state: &AppState, solid: u32, axis: usize) -> (u32, u32, f64) {
    let model = state.model.read().await;
    let mut found: Vec<(f64, u32)> = attributed_adjacency_graph(&model, solid)
        .nodes
        .iter()
        .filter_map(|n| match &n.geometry {
            FaceGeometry::Plane { origin, normal } if normal[axis].abs() > 1.0 - 1e-9 => {
                Some((origin[axis], n.face))
            }
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let (lo, hi) = (found[0], found[found.len() - 1]);
    (lo.1, hi.1, hi.0 - lo.0)
}

pub(crate) async fn planes(state: &AppState, solid: u32, axis: usize) -> (u32, u32) {
    let (lo, hi, _) = planes_apart(state, solid, axis).await;
    (lo, hi)
}

/// A face of the bore.
pub(crate) async fn bore(state: &AppState, solid: u32) -> u32 {
    let model = state.model.read().await;
    attributed_adjacency_graph(&model, solid)
        .nodes
        .iter()
        .find(|n| matches!(&n.geometry, FaceGeometry::Cylinder { radius, .. } if (radius - 3.0).abs() < 1e-6))
        .map(|n| n.face)
        .expect("the bore")
}

pub(crate) async fn sheet(state: &AppState, id: &str) -> Value {
    let (s, d) = call(
        state,
        request(Method::GET, &format!("/api/drawings/{id}"), PERSON, None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    d
}

fn dims_of(sheet: &Value) -> Vec<Value> {
    sheet["views"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| v["dimensions"].as_array().cloned().unwrap_or_default())
        .collect()
}

/// `drawing.layout.update` events on main, oldest first.
async fn layout_events(state: &AppState) -> Vec<Value> {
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
            } if command_type == geometry_engine::drawing::LAYOUT_UPDATE_EVENT => {
                Some(parameters.clone())
            }
            _ => None,
        })
        .collect()
}

/// The decision stamped on the newest `drawing.layout.update` event (its
/// `roshera.policy` facet), asserted to be `action`'s permit.
async fn assert_stamped(state: &AppState, action: &str) {
    let events = layout_events(state).await;
    let facet = &events.last().expect("an event")["facets"][crate::policy::POLICY_FACET];
    assert_eq!(facet["decision"], "allow", "{facet}");
    assert_eq!(facet["action"], action, "{facet}");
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

/// A length from plane `from` to the bore's axis (face `bore`), along `along`.
fn to_axis(from: u32, bore: u32, along: &str) -> Value {
    json!({
        "kind": "linear",
        "from": { "type": "plane", "face": from },
        "to": { "type": "axis", "face": bore },
        "along": along,
    })
}

fn linear(from: u32, to: u32, along: &str) -> Value {
    json!({
        "kind": "linear",
        "from": { "type": "plane", "face": from },
        "to": { "type": "plane", "face": to },
        "along": along,
    })
}

async fn add(
    state: &AppState,
    id: &str,
    view: &str,
    dimension: Value,
    who: Option<&str>,
) -> (StatusCode, Value) {
    call(
        state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/added-dimensions"),
            who,
            Some(json!({ "view": view, "dimension": dimension })),
        ),
    )
    .await
}

fn first_id(body: &Value) -> String {
    body["dimensions"][0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("an added dimension's id: {body}"))
        .to_string()
}

pub(crate) fn assert_delta(what: &str, body: &Value) {
    let d = &body["delta"];
    assert!(d.is_object(), "{what}: no delta: {body}");
    assert!(
        body.get("warning").is_some(),
        "{what}: no warning key: {body}"
    );
    assert!(
        d["certificate"]["sound"]
            .as_array()
            .is_some_and(|a| a.len() == 2),
        "{what}: certificate before -> after: {d}"
    );
}

/// C1 through the route: the agent names a plane and the bore's axis, the
/// kernel measures the distance; the answer carries the delta and the
/// decision; ONE `drawing.layout.update` event records WHAT is measured,
/// stamped with the decision. A direction the view looks along is refused
/// typed and changes nothing.
///
/// RED before the route existed (404). Mutation: skip the `record_event`
/// in `drawing_dimensions::apply` -> no event -> RED.
#[tokio::test]
async fn an_agent_adds_a_measured_dimension_through_the_route() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x_hi, width) = planes_apart(&state, solid, 0).await;
    let b = bore(&state, solid).await;
    let before = layout_events(&state).await.len();

    let (s, body) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_delta("add_dimension", &body);
    let dim = &body["dimensions"][0];
    assert_eq!(dim["kind"], "length");
    assert_eq!(dim["added"], true);
    let value = dim["value"].as_f64().unwrap();
    assert!(
        (value - 0.5 * width).abs() < 1e-9,
        "measured by the kernel: {dim} (the bore is in the middle of {width})"
    );
    assert_eq!(body["policy"]["decision"], "allow");
    assert_eq!(body["policy"]["action"], "add_dimension");
    println!("SAMPLE drawing_add_dimension: {body}");

    let events = layout_events(&state).await;
    assert_eq!(events.len(), before + 1, "one event per change");
    let last = events.last().unwrap();
    let params = last.get("params").unwrap_or(last);
    assert_eq!(params["verb"], "add_dimension");
    assert_eq!(
        params["edit"]["added_dimensions"][0]["dimension"]["spec"]["kind"], "linear",
        "the event records WHAT is measured, not a value: {params}"
    );
    assert_stamped(&state, "add_dimension").await;

    let on_sheet = dims_of(&sheet(&state, &id).await);
    assert!(on_sheet.iter().any(|d| d["id"] == dim["id"]));

    // FRONT looks along Y: refused typed, nothing recorded.
    let (y_lo, y_hi) = planes(&state, solid, 1).await;
    let (s, refused) = add(&state, &id, "FRONT", linear(y_lo, y_hi, "y"), AGENT).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["details"]["reason"], "foreshortened", "{refused}");
    assert_eq!(layout_events(&state).await.len(), before + 1);
}

/// add_dimension, forbidden: the same length stated again in another view
/// is refused by `std.iso129_1.dimension_once` for an agent, naming the
/// tools to use instead, and nothing changes; a PERSON may proceed with a
/// stated reason (the rule is a drafting standard a person may waive).
///
/// Mutation: drop "add_dimension" from dimension_once.cedar's action list
/// -> the repetition commits -> RED.
#[tokio::test]
async fn a_dimension_stated_twice_is_refused_by_the_standard() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let b = bore(&state, solid).await;
    let (s, body) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let events = layout_events(&state).await.len();
    let count = dims_of(&sheet(&state, &id).await).len();

    let (s, refused) = add(&state, &id, "FRONT", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["error_code"], "policy_denied", "{refused}");
    assert_eq!(refused_by(&refused), vec!["std.iso129_1.dimension_once"]);
    assert!(
        refused["hint"]
            .as_str()
            .unwrap_or("")
            .contains("drawing_move_dimension"),
        "the refusal names the tool to use instead: {refused}"
    );
    assert_eq!(
        layout_events(&state).await.len(),
        events,
        "nothing recorded"
    );
    assert_eq!(
        dims_of(&sheet(&state, &id).await).len(),
        count,
        "nothing changed"
    );

    // A person signed in, with a reason, may (a waiver is a person's
    // signature: the dev bypass is nobody's login, rules audit B4).
    let (s, waived) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/added-dimensions?waiver_reason=shown%20twice%20for%20the%20fitter"),
            PERSON,
            Some(json!({ "view": "FRONT", "dimension": to_axis(x_hi, b, "x") })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{waived}");
    assert!(waived["policy"]["waiver"].is_object(), "{waived}");
}

/// add_dimension (a group), reattach_dimension, the suppressed list,
/// restore_dimension, restyle_dimensions, count_dimensions and
/// delete_dimension: each route is wired, answers the delta and records a
/// stamped event; typed refusals for what defines no change.
///
/// Mutation: route the DELETE through `plan_restore` instead of
/// `plan_delete` -> the delete is refused -> RED.
#[tokio::test]
async fn every_dimension_tool_route_is_wired() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (x_lo, x_hi) = planes(&state, solid, 0).await;
    let (y_lo, y_hi) = planes(&state, solid, 1).await;
    let b = bore(&state, solid).await;

    // A group from the far face through the bore's axis, in TOP.
    let (s, group) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/added-dimensions"),
            AGENT,
            Some(json!({
                "view": "TOP",
                "group": {
                    "datum": { "type": "plane", "face": x_hi },
                    "features": [{ "type": "axis", "face": b }],
                    "along": "x",
                    "style": "baseline",
                },
            })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{group}");
    assert_delta("add group", &group);
    assert_eq!(group["verb"], "add_dimension_group");
    println!("SAMPLE drawing_add_dimension_group: {group}");
    let gid = first_id(&group);

    // An added length from the back face to the bore, then reattached to
    // the front face: re-measured.
    let (s, depth) = add(&state, &id, "TOP", to_axis(y_lo, b, "y"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{depth}");
    let did = first_id(&depth);
    let (s, re) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/added-dimensions/{did}"),
            AGENT,
            Some(json!({ "from": { "type": "plane", "face": y_hi } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{re}");
    assert_delta("reattach", &re);
    assert_eq!(re["policy"]["action"], "reattach_dimension");
    assert_stamped(&state, "reattach_dimension").await;
    assert_eq!(re["dimensions"][0]["id"], did.as_str(), "its id stays");
    println!("SAMPLE drawing_reattach_dimension: {re}");

    // Suppressed (the layout verb), listed, restored.
    let (s, removed) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/layout"),
            AGENT,
            Some(json!({ "verb": "remove_dimension", "dimension": did, "by": "Claude", "reason": "testing restore" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{removed}");
    let (s, listed) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/drawings/{id}/suppressed-dimensions"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{listed}");
    assert_eq!(listed["count"], 1, "{listed}");
    assert_eq!(listed["suppressed"][0]["id"], did.as_str());
    println!("SAMPLE drawing_suppressed_dimensions: {listed}");
    let (s, restored) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/dimensions/{did}/restore"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{restored}");
    assert_delta("restore", &restored);
    assert_eq!(restored["policy"]["action"], "restore_dimension");
    assert_stamped(&state, "restore_dimension").await;
    println!("SAMPLE drawing_restore_dimension: {restored}");

    // Restyle a group of one: too few, refused typed.
    let (s, restyle) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/restyle"),
            AGENT,
            Some(json!({ "dimensions": [gid], "style": "chain" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{restyle}");
    assert_eq!(restyle["details"]["reason"], "too_few");

    // Count: lengths are not counted, refused typed.
    let (s, count) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/count"),
            AGENT,
            Some(json!({ "dimensions": [did.clone(), gid.clone()], "mode": "count" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{count}");
    assert_eq!(count["details"]["reason"], "not_countable", "{count}");

    // Delete it for good.
    let (s, deleted) = call(
        &state,
        request(
            Method::DELETE,
            &format!("/api/drawings/{id}/added-dimensions/{did}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{deleted}");
    assert_delta("delete", &deleted);
    assert_eq!(deleted["policy"]["action"], "delete_dimension");
    assert_stamped(&state, "delete_dimension").await;
    println!("SAMPLE drawing_delete_added_dimension: {deleted}");
    let after = sheet(&state, &id).await;
    assert!(dims_of(&after).iter().all(|d| d["id"] != did.as_str()));

    // An automatic dimension cannot be deleted: the refusal names the tool.
    let auto = dims_of(&after)
        .into_iter()
        .find(|d| d["key"].is_string() && d["id"].as_str().is_some_and(|i| !i.starts_with('a')))
        .and_then(|d| d["id"].as_str().map(str::to_string))
        .expect("an automatic dimension");
    let (s, refused) = call(
        &state,
        request(
            Method::DELETE,
            &format!("/api/drawings/{id}/added-dimensions/{auto}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["details"]["reason"], "not_added");
    assert!(refused["error"]
        .as_str()
        .or(refused["message"].as_str())
        .unwrap_or_default()
        .contains("drawing_remove_dimension"));

    // A hole callout on the bore: the hole table states its size already,
    // so the kernel refuses it typed (`already_stated`) -- a refusal sample.
    let (s, callout) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/added-dimensions"),
            AGENT,
            Some(json!({
                "view": "TOP",
                "dimension": { "kind": "callout", "callout": "hole", "face": b },
            })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{callout}");
    assert_eq!(callout["details"]["reason"], "already_stated", "{callout}");
    println!("SAMPLE drawing_add_dimension (callout, refused): {callout}");
    let _ = x_lo;
}

/// restore_dimension, forbidden: a dimension restored while the sheet
/// states it elsewhere would be stated twice -- refused by the standard,
/// naming what to remove first; nothing changes. reattach_dimension,
/// forbidden: pointing a dimension at what another states, likewise.
///
/// Mutation: drop "restore_dimension" from dimension_once.cedar -> the
/// restore commits -> RED.
#[tokio::test]
async fn restoring_or_reattaching_into_a_repetition_is_refused() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let (y_lo, _) = planes(&state, solid, 1).await;
    let (_, top) = planes(&state, solid, 2).await;
    let b = bore(&state, solid).await;
    // The far face to the bore in TOP, taken off with a reason; the same
    // length in FRONT.
    let (s, first) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    let first = first_id(&first);
    let (s, off) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{first}"),
            AGENT,
            Some(json!({ "suppressed": { "by": "Claude", "reason": "stated in FRONT instead" } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{off}");
    let (s, second) = add(&state, &id, "FRONT", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{second}");
    let events = layout_events(&state).await.len();

    let (s, refused) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/dimensions/{first}/restore"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused_by(&refused), vec!["std.iso129_1.dimension_once"]);
    assert!(
        refused["hint"]
            .as_str()
            .unwrap_or("")
            .contains("drawing_remove_dimension"),
        "{refused}"
    );
    assert_eq!(
        layout_events(&state).await.len(),
        events,
        "nothing recorded"
    );

    // A zero distance is no measurement.
    let (s, none) = add(&state, &id, "FRONT", linear(top, top, "z"), AGENT).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{none}");
    assert_eq!(none["details"]["reason"], "coincident");

    // The back face to the bore in FRONT? FRONT looks along Y. In TOP:
    // then reattached onto FRONT's length (the far face, along TOP's
    // horizontal: X) -- a repetition in another view. (Along "x" it would be
    // the very spec of the suppressed TOP length: the kernel refuses that
    // first, naming it and how to restore it.)
    let (s, depth) = add(&state, &id, "TOP", to_axis(y_lo, b, "y"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{depth}");
    let did = first_id(&depth);
    let events = layout_events(&state).await.len();
    let (s, refused) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/added-dimensions/{did}"),
            AGENT,
            Some(json!({
                "from": { "type": "plane", "face": x_hi },
                "along": "horizontal",
            })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused_by(&refused), vec!["std.iso129_1.dimension_once"]);
    // Onto the suppressed TOP length's own spec: refused by the kernel,
    // naming it and how to bring it back.
    let (s, again) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/added-dimensions/{did}"),
            AGENT,
            Some(json!({
                "from": { "type": "plane", "face": x_hi },
                "along": "x",
            })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{again}");
    assert_eq!(again["details"]["reason"], "already_added", "{again}");
    assert!(
        again["error"]
            .as_str()
            .is_some_and(|m| m.contains(&first) && m.contains("drawing_restore_dimension")),
        "{again}"
    );
    assert_eq!(
        layout_events(&state).await.len(),
        events,
        "nothing recorded"
    );
}

/// annotate_dimension's new flags, forbidden: a precision that rounds the
/// value past the certificate's oracle prints a size the part does not have
/// -- the certificate reads it stale, the policy refuses it
/// (`authority.no_unsound_commit`), the hint names the fix; one that does
/// not is permitted. Not-to-scale is refused typed: every view is to scale.
///
/// Mutation: drop the precision check in the certificate -> the "30" for a
/// 30.185 commits -> RED.
#[tokio::test]
async fn a_precision_that_prints_an_untrue_size_is_refused() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.37).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let b = bore(&state, solid).await;
    let (s, width) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{width}");
    let wid = first_id(&width);
    let patch = |body: Value| {
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{wid}"),
            AGENT,
            Some(body),
        )
    };
    let (s, refused) = call(&state, patch(json!({ "decimals": 0 }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused_by(&refused), vec!["authority.no_unsound_commit"]);
    assert!(
        refused["hint"]
            .as_str()
            .unwrap_or("")
            .contains("decimal places"),
        "{refused}"
    );
    let (s, ok) = call(&state, patch(json!({ "decimals": 1, "inspection": true }))).await;
    assert_eq!(s, StatusCode::OK, "{ok}");
    assert_eq!(ok["dimension"]["ink"], "30.2", "{ok}");
    println!("SAMPLE drawing_dimension_properties (flags): {ok}");
    let (s, nts) = call(&state, patch(json!({ "not_to_scale": true }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{nts}");
    assert_eq!(nts["details"]["reason"], "drawn_to_scale");
}

/// An added dimension survives the sheet being rebuilt from its history:
/// an undo of a later edit replays the sheet from the timeline, and the
/// dimension is on it again, re-measured, with its id. Undoing the add
/// itself takes it off; redoing it puts it back with the same id.
///
/// Mutation: drop the materialize pass at the end of
/// `timeline_engine::drawing_history::rebuild_drawings` -> the rebuilt sheet
/// has no added dimension -> RED.
#[tokio::test]
async fn an_added_dimension_survives_a_rebuild_from_history() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let b = bore(&state, solid).await;
    let (s, body) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let hid = first_id(&body);
    let value = body["dimensions"][0]["value"].as_f64().unwrap();
    // A later edit (a tolerance on it), then its undo: the sheet is rebuilt.
    let (s, tol) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{hid}"),
            PERSON,
            Some(json!({ "tolerance": { "type": "symmetric", "pm": 0.1 } })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{tol}");
    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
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
    let rebuilt = sheet(&state, &id).await;
    let again = dims_of(&rebuilt)
        .into_iter()
        .find(|d| d["id"] == hid.as_str())
        .unwrap_or_else(|| panic!("the added dimension is on the rebuilt sheet: {rebuilt}"));
    assert!((again["value"].as_f64().unwrap() - value).abs() < 1e-9);
    assert!(
        rebuilt["dimension_edits"]
            .as_object()
            .is_none_or(|e| e.values().all(|x| x.get("tolerance").is_none())),
        "the undone tolerance is gone: {}",
        rebuilt["dimension_edits"]
    );
    assert_eq!(undone["success"], true, "{undone}");
    assert_eq!(
        rebuilt["added_dimensions"].as_object().map(|a| a.len()),
        Some(1),
        "the sheet carries the record: {}",
        rebuilt["added_dimensions"]
    );

    // Undo the add itself: the dimension is off the rebuilt sheet.
    let timeline = |verb: &str| {
        request(
            Method::POST,
            &format!("/api/timeline/{verb}"),
            PERSON,
            Some(json!({ "session_id": session.to_string() })),
        )
    };
    let (s, undone) = call(&state, timeline("undo")).await;
    assert_eq!(s, StatusCode::OK, "{undone}");
    assert_eq!(undone["success"], true, "{undone}");
    let without = sheet(&state, &id).await;
    assert!(
        dims_of(&without).iter().all(|d| d["id"] != hid.as_str()),
        "the undone add is off the sheet: {without}"
    );
    assert!(
        without["added_dimensions"]
            .as_object()
            .is_none_or(|a| a.is_empty()),
        "and out of its records: {}",
        without["added_dimensions"]
    );

    // Redo it: back, with the same id, re-measured.
    let (s, redone) = call(&state, timeline("redo")).await;
    assert_eq!(s, StatusCode::OK, "{redone}");
    assert_eq!(redone["success"], true, "{redone}");
    let back = sheet(&state, &id).await;
    let again = dims_of(&back)
        .into_iter()
        .find(|d| d["id"] == hid.as_str())
        .unwrap_or_else(|| panic!("the redone add is on the sheet: {back}"));
    assert!((again["value"].as_f64().unwrap() - value).abs() < 1e-9);
}

/// A section the agent asks for through the bore is drawn, lettered and marked,
/// recorded as one layout edit carrying the policy's decision, and comes back
/// after an undo and a redo with the id it had. One that names nothing to cut
/// through is refused and records nothing.
///
/// Mutation: drop `authored_views` from the recorded edit -> the redone sheet
/// has no section -> RED.
#[tokio::test]
async fn an_agent_draws_a_section_through_the_route() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let b = bore(&state, solid).await;
    let (x_lo, _) = planes(&state, solid, 0).await;
    let choose = |view: Value| {
        request(
            Method::POST,
            &format!("/api/drawings/{id}/views/chosen"),
            AGENT,
            Some(json!({ "view": view, "scale": 0.5 })),
        )
    };
    let cut =
        |face: u32| json!({ "shows": "section", "on": "TOP", "cuts": [{ "through": [face] }] });

    let before = layout_events(&state).await.len();
    let (s, refused) = call(&state, choose(cut(x_lo))).await;
    assert!(!s.is_success(), "{refused}");
    assert!(refused.to_string().contains("offset_mm"), "{refused}");
    assert_eq!(layout_events(&state).await.len(), before);

    let (s, body) = call(&state, choose(cut(b))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_delta("choose view", &body);
    assert_stamped(&state, "add_view").await;
    let view = body["views"][0].clone();
    let on = |sheet: &Value| -> bool {
        sheet["views"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == view["view_id"] && v["name"] == view["name"])
    };
    let drawn = sheet(&state, &id).await;
    assert!(on(&drawn), "{view}");
    let letter = view["name"].as_str().unwrap().rsplit('-').next().unwrap();
    assert!(drawn["sections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["letter"] == letter && x["line"].is_object()));

    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    for (verb, there) in [("undo", false), ("redo", true)] {
        let (s, done) = call(
            &state,
            request(
                Method::POST,
                &format!("/api/timeline/{verb}"),
                PERSON,
                Some(json!({ "session_id": session.to_string() })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{done}");
        assert_eq!(on(&sheet(&state, &id).await), there, "after {verb}");
    }
}

/// Notes the agent writes are on the sheet in their order, answered back with
/// their writer, kept when the sheet goes on other paper, and taken back and
/// brought again by an undo and a redo. One that states a tolerance the title
/// block does not is refused and records nothing.
///
/// Mutation: leave `sheet_notes` out of `apply_layout_edit` -> RED.
#[tokio::test]
async fn an_agent_writes_the_sheets_notes_through_the_route() {
    let state = make_test_state().await;
    let (id, _) = bored_box(&state, 60.0).await;
    let write = |notes: Value| {
        request(
            Method::POST,
            &format!("/api/drawings/{id}/notes"),
            AGENT,
            Some(json!({ "notes": notes })),
        )
    };
    let before = layout_events(&state).await.len();
    let (s, refused) = call(&state, write(json!(["GENERAL TOLERANCES ISO 2768-fH"]))).await;
    assert!(!s.is_success(), "{refused}");
    assert!(
        refused.to_string().contains("tolerance_in_note"),
        "{refused}"
    );
    assert_eq!(layout_events(&state).await.len(), before);

    let wanted = json!(["BREAK SHARP EDGES 0.2 MAX.", "NO PAINT."]);
    let (s, body) = call(&state, write(wanted.clone())).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_delta("notes", &body);
    assert_stamped(&state, "set_notes").await;
    assert_eq!(body["notes"][0]["by"], "Claude", "{body}");
    let on = |sheet: &Value| -> Value {
        sheet["sheet_notes"]
            .as_array()
            .map(|a| a.iter().map(|n| n["text"].clone()).collect())
            .unwrap_or_else(|| json!([]))
    };
    assert_eq!(on(&sheet(&state, &id).await), wanted);

    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    for (verb, there) in [("undo", json!([])), ("redo", wanted.clone())] {
        let (s, done) = call(
            &state,
            request(
                Method::POST,
                &format!("/api/timeline/{verb}"),
                PERSON,
                Some(json!({ "session_id": session.to_string() })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{done}");
        assert_eq!(on(&sheet(&state, &id).await), there, "after {verb}");
    }
    let (s, paper) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/sheet"),
            AGENT,
            Some(json!({ "sheet_size": "A2" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{paper}");
    assert_eq!(on(&sheet(&state, &id).await), wanted, "on other paper");
}

/// Several edits in one call: a preview answers the sheet they come to as a
/// picture and changes nothing; made, they are one event, each judged under
/// its own action, and one undo takes them all back and one redo brings them
/// all. A batch with an edit that is refused changes nothing.
///
/// Mutations: commit in spite of `preview` -> RED; read only `edit` in
/// `drawing_history::layout_edits` -> the redone sheet is bare -> RED.
#[tokio::test]
async fn a_batch_of_edits_is_shown_made_and_undone_as_one() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let b = bore(&state, solid).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let section = json!({
        "method": "POST",
        "path": "views/chosen",
        "body": { "view": { "shows": "section", "on": "TOP", "cuts": [{ "through": [b] }] }, "scale": 0.5 },
    });
    let notes = json!({ "method": "POST", "path": "notes", "body": { "notes": ["NO PAINT."] } });
    let length = json!({
        "method": "POST",
        "path": "added-dimensions",
        "body": { "view": "TOP", "dimension": to_axis(x_hi, b, "x") },
    });
    let send = |edits: Vec<&Value>, preview: bool| {
        request(
            Method::POST,
            &format!("/api/drawings/{id}/edits"),
            AGENT,
            Some(json!({ "edits": edits, "preview": preview })),
        )
    };
    let reading = |sheet: &Value| {
        (
            sheet["views"].as_array().map_or(0, Vec::len),
            sheet["sheet_notes"].as_array().map_or(0, Vec::len),
            sheet["added_dimensions"].as_object().map_or(0, |m| m.len()),
        )
    };
    let plain = reading(&sheet(&state, &id).await);
    let before = layout_events(&state).await.len();

    // One bad edit: none of it.
    let bad = json!({ "method": "POST", "path": "notes", "body": { "notes": ["ISO 2768-mK"] } });
    let (s, refused) = call(&state, send(vec![&section, &bad], false)).await;
    assert!(!s.is_success(), "{refused}");
    assert!(
        refused["error"].as_str().unwrap().contains("edit 2"),
        "{refused}"
    );
    // One no batch makes.
    let rename = json!({ "method": "PATCH", "path": "rename", "body": { "name": "X" } });
    let (s, refused) = call(&state, send(vec![&rename], false)).await;
    assert!(!s.is_success(), "{refused}");

    let (s, seen) = call(&state, send(vec![&section, &notes, &length], true)).await;
    assert_eq!(s, StatusCode::OK, "{seen}");
    assert_eq!(seen["preview"], true);
    assert!(seen["png_base64"].as_str().is_some_and(|p| p.len() > 1000));
    assert_delta("preview", &seen);
    assert_eq!(reading(&sheet(&state, &id).await), plain);
    assert_eq!(layout_events(&state).await.len(), before);

    let (s, made) = call(&state, send(vec![&section, &notes, &length], false)).await;
    assert_eq!(s, StatusCode::OK, "{made}");
    assert_delta("batch", &made);
    let all = (plain.0 + 1, plain.1 + 1, plain.2 + 1);
    assert_eq!(reading(&sheet(&state, &id).await), all);
    let events = layout_events(&state).await;
    assert_eq!(events.len(), before + 1, "one event");
    assert!(events.last().unwrap()["facets"][crate::policy::POLICY_FACET].is_object());

    let session = crate::handlers::timeline::live_session_id(&timeline_engine::BranchId::main());
    for (verb, there) in [("undo", plain), ("redo", all)] {
        let (s, done) = call(
            &state,
            request(
                Method::POST,
                &format!("/api/timeline/{verb}"),
                PERSON,
                Some(json!({ "session_id": session.to_string() })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{done}");
        assert_eq!(reading(&sheet(&state, &id).await), there, "after {verb}");
    }
}

/// A box 60 x 40 x 30 with two Ø6 bores through it along Z, at x = -15 and
/// x = +15, and its automatic sheet: (drawing id, solid).
pub(crate) async fn twice_bored_box(state: &AppState) -> (String, u32) {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({ "width": 60.0, "depth": 40.0, "height": 30.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let block = b["object"]["id"].as_str().expect("box id").to_string();
    for x in [-15.0, 15.0] {
        let (s, c) = call(
            state,
            request(
                Method::POST,
                "/api/geometry/cylinder",
                PERSON,
                Some(json!({"center": [x, 0.0, -50.0], "axis": [0.0, 0.0, 1.0], "radius": 3.0, "height": 100.0})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{c}");
        let tool = c["object"]["id"].as_str().expect("cyl id").to_string();
        let (s, o) = call(
            state,
            request(
                Method::POST,
                "/api/geometry/boolean",
                PERSON,
                Some(json!({"operation": "difference", "object_a": block, "object_b": tool})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{o}");
    }
    let (part, solid) = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| (*e.key(), *e.value()))
        .expect("the bored part");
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
    (
        d["id"].as_str().expect("drawing id").to_string(),
        solid as u32,
    )
}

/// A face of the bore whose axis stands at `x`.
pub(crate) async fn bore_at(state: &AppState, solid: u32, x: f64) -> u32 {
    let model = state.model.read().await;
    attributed_adjacency_graph(&model, solid)
        .nodes
        .iter()
        .find(|n| {
            matches!(&n.geometry, FaceGeometry::Cylinder { origin, radius, .. }
                if (radius - 3.0).abs() < 1e-6 && (origin[0] - x).abs() < 1e-6)
        })
        .map(|n| n.face)
        .unwrap_or_else(|| panic!("no bore at x = {x}"))
}

/// restyle_dimensions, permitted and forbidden: a group from the right face
/// through the near bore's axis and the far bore's near tangent is stated as a
/// baseline (15, 48) and restyled as a chain (15, 33), each re-measured, the
/// decision stamped. (Through both axes the chain's 30 would repeat the hole
/// pattern's pitch -- the standard refuses that too.) Restyled back to a
/// baseline it would state the 48 a second time (FRONT states it already) -- refused by the standard, naming the tools to use, nothing
/// changed.
///
/// Mutation: drop "restyle_dimensions" from dimension_once.cedar -> the
/// repetition commits -> RED.
#[tokio::test]
async fn a_group_is_restyled_and_a_restyle_into_a_repetition_is_refused() {
    let state = make_test_state().await;
    let (id, solid) = twice_bored_box(&state).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let (near, far) = (
        bore_at(&state, solid, 15.0).await,
        bore_at(&state, solid, -15.0).await,
    );
    let (s, group) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/added-dimensions"),
            AGENT,
            Some(json!({
                "view": "TOP",
                "group": {
                    "datum": { "type": "plane", "face": x_hi },
                    "features": [{ "type": "axis", "face": near }, { "type": "tangent", "face": far, "side": "min" }],
                    "along": "x",
                    "style": "baseline",
                },
            })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{group}");
    let values = |body: &Value| -> Vec<f64> {
        body["dimensions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["value"].as_f64().unwrap() * 1e6).round() / 1e6)
            .collect()
    };
    assert_eq!(values(&group), vec![15.0, 48.0], "{group}");
    let ids: Vec<String> = group["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    let (s, chain) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/restyle"),
            AGENT,
            Some(json!({ "dimensions": ids, "style": "chain" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{chain}");
    assert_delta("restyle", &chain);
    assert_eq!(
        values(&chain),
        vec![15.0, 33.0],
        "each from the one before: {chain}"
    );
    assert_stamped(&state, "restyle_dimensions").await;
    println!("SAMPLE drawing_restyle_dimensions: {chain}");

    // FRONT states the right face to the far bore; back to a baseline, TOP
    // would state it again.
    let to_tangent = json!({
        "kind": "linear",
        "from": { "type": "plane", "face": x_hi },
        "to": { "type": "tangent", "face": far, "side": "min" },
        "along": "x",
    });
    let (s, front) = add(&state, &id, "FRONT", to_tangent, AGENT).await;
    assert_eq!(s, StatusCode::OK, "{front}");
    let events = layout_events(&state).await.len();
    let (s, refused) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/restyle"),
            AGENT,
            Some(json!({ "dimensions": ids, "style": "baseline" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused_by(&refused), vec!["std.iso129_1.dimension_once"]);
    assert!(
        refused["hint"]
            .as_str()
            .unwrap_or("")
            .contains("drawing_delete_added_dimension"),
        "{refused}"
    );
    assert_eq!(
        layout_events(&state).await.len(),
        events,
        "nothing recorded"
    );
}
/// count_dimensions, permitted: a plate with two equal notches has its
/// automatic "2× R8"; uncounted, each notch is stated on its own; counted
/// again, one callout -- each decision stamped. (No case of counting is one
/// the policy forbids: a count states nothing new and an uncount re-states
/// the very features the count stated; the kernel refuses what is not a
/// count -- unequal or uncountable features -- typed.)
///
/// Mutation: make the route pass `CountMode::Count` whatever the request
/// says -> the uncount is refused -> RED.
#[tokio::test]
async fn equal_features_are_counted_and_uncounted_through_the_route() {
    let state = make_test_state().await;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({ "width": 60.0, "depth": 40.0, "height": 10.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let plate = b["object"]["id"].as_str().expect("box id").to_string();
    for (x, y) in [(-10.0, -20.0), (10.0, 20.0)] {
        let (s, c) = call(
            &state,
            request(
                Method::POST,
                "/api/geometry/cylinder",
                PERSON,
                Some(json!({"center": [x, y, -20.0], "axis": [0.0, 0.0, 1.0], "radius": 8.0, "height": 40.0})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{c}");
        let tool = c["object"]["id"].as_str().expect("cyl id").to_string();
        let (s, o) = call(
            &state,
            request(
                Method::POST,
                "/api/geometry/boolean",
                PERSON,
                Some(json!({"operation": "difference", "object_a": plate, "object_b": tool})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{o}");
    }
    let part = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the notched plate");
    let (s, d) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/parts/uuid/{part}/drawing"),
            PERSON,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let id = d["id"].as_str().expect("drawing id").to_string();
    let head = dims_of(&sheet(&state, &id).await)
        .into_iter()
        .find(|d| d["kind"] == "radius" && d["members"].as_array().is_some_and(|m| m.len() == 2))
        .and_then(|d| d["id"].as_str().map(str::to_string))
        .expect("the automatic 2x R8");
    let (s, un) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/count"),
            AGENT,
            Some(json!({ "dimensions": [head.clone()], "mode": "uncount" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{un}");
    assert_delta("uncount", &un);
    assert_stamped(&state, "count_dimensions").await;
    let radii: Vec<String> = dims_of(&sheet(&state, &id).await)
        .into_iter()
        .filter(|d| d["kind"] == "radius")
        .filter_map(|d| d["id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(radii.len(), 2, "each notch stated: {radii:?}");
    let (s, counted) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/count"),
            AGENT,
            Some(json!({ "dimensions": radii, "mode": "count" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{counted}");
    assert_stamped(&state, "count_dimensions").await;
    println!("SAMPLE drawing_count_dimensions: {counted}");
}
/// A 60 x 40 x 10 plate with an R8 notch at each of `notches` (x, y on its
/// edges), made through the live routes, and its automatic sheet's id.
async fn notched_plate_sheet(state: &AppState, notches: &[(f64, f64)]) -> String {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            PERSON,
            Some(json!({ "width": 60.0, "depth": 40.0, "height": 10.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let plate = b["object"]["id"].as_str().expect("box id").to_string();
    for (x, y) in notches {
        let (s, c) = call(
            state,
            request(
                Method::POST,
                "/api/geometry/cylinder",
                PERSON,
                Some(json!({"center": [x, y, -20.0], "axis": [0.0, 0.0, 1.0], "radius": 8.0, "height": 40.0})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{c}");
        let tool = c["object"]["id"].as_str().expect("cyl id").to_string();
        let (s, o) = call(
            state,
            request(
                Method::POST,
                "/api/geometry/boolean",
                PERSON,
                Some(json!({"operation": "difference", "object_a": plate, "object_b": tool})),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{o}");
    }
    let part = state
        .uuid_to_local
        .iter()
        .max_by_key(|e| *e.value())
        .map(|e| *e.key())
        .expect("the notched plate");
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
    d["id"].as_str().expect("drawing id").to_string()
}

/// Round 3, H3 through the annotate route: a head that counts a feature is
/// suppressed; that feature is counted onto another head; bringing the first
/// back (`suppressed: null`) would print the feature in two counts --
/// refused typed (`double_count`), nothing recorded. The restore route
/// refuses it alike.
///
/// Mutation: drop the `restore_conflict` check from the annotate route ->
/// the head comes back -> RED.
#[tokio::test]
async fn bringing_back_a_head_whose_member_is_counted_elsewhere_is_refused() {
    let state = make_test_state().await;
    let id = notched_plate_sheet(&state, &[(-15.0, -20.0), (15.0, -20.0), (0.0, 20.0)]).await;
    let head = dims_of(&sheet(&state, &id).await)
        .into_iter()
        .find(|d| d["kind"] == "radius" && d["members"].as_array().is_some_and(|m| m.len() == 3))
        .and_then(|d| d["id"].as_str().map(str::to_string))
        .expect("the automatic 3x R8");
    let count = |dims: Vec<String>, mode: &str| {
        request(
            Method::POST,
            &format!("/api/drawings/{id}/count"),
            AGENT,
            Some(json!({ "dimensions": dims, "mode": mode })),
        )
    };
    let (s, un) = call(&state, count(vec![head], "uncount")).await;
    assert_eq!(s, StatusCode::OK, "{un}");
    let r: Vec<String> = dims_of(&sheet(&state, &id).await)
        .into_iter()
        .filter(|d| d["kind"] == "radius")
        .filter_map(|d| d["id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(r.len(), 3, "{r:?}");
    let (h1, h2, member) = (r[0].clone(), r[1].clone(), r[2].clone());
    let (s, b) = call(&state, count(vec![h2.clone(), member.clone()], "count")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let patch = |body: Value| {
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{h2}"),
            PERSON,
            Some(body),
        )
    };
    let (s, off) = call(
        &state,
        patch(
            json!({ "suppressed": { "by": "V. Sharma", "reason": "stated by the other count" } }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{off}");
    let (s, c) = call(&state, count(vec![h1.clone(), member.clone()], "count")).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let events = layout_events(&state).await.len();
    let (s, back) = call(&state, patch(json!({ "suppressed": null }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{back}");
    assert_eq!(back["details"]["reason"], "double_count", "{back}");
    let (s, restore) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/drawings/{id}/dimensions/{h2}/restore"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{restore}");
    assert_eq!(restore["details"]["reason"], "double_count", "{restore}");
    assert_eq!(
        layout_events(&state).await.len(),
        events,
        "nothing recorded"
    );
}

/// Round 3: a text moved past the drawing frame (`text_shift_mm`) is refused
/// by the layout gate, as a flip of the text or the arrows is.
///
/// Mutation: drop `text_shift_mm` from the annotate route's layout-gate
/// condition -> the text goes off the paper -> RED.
#[tokio::test]
async fn a_text_moved_off_the_paper_is_refused() {
    let state = make_test_state().await;
    let (id, solid) = bored_box(&state, 60.0).await;
    let (_, x_hi) = planes(&state, solid, 0).await;
    let b = bore(&state, solid).await;
    let (s, added) = add(&state, &id, "TOP", to_axis(x_hi, b, "x"), AGENT).await;
    assert_eq!(s, StatusCode::OK, "{added}");
    let dim = first_id(&added);
    let (s, off) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/dimensions/{dim}"),
            PERSON,
            Some(json!({ "text_shift_mm": [900.0, 0.0] })),
        ),
    )
    .await;
    assert_ne!(s, StatusCode::OK, "{off}");
    assert_eq!(off["details"]["reason"], "off_sheet", "{off}");
}

/// Every mutating drawing route in the router asks the drawing policy:
/// each POST / PATCH / PUT / DELETE route under /api/drawings (and the
/// routes that make a drawing) maps to a handler whose source calls
/// `authorize` or `authorize_sheet`. A route that changes no sheet (a query
/// that is a POST, an export) is listed by name with why.
///
/// Mutation: register a POST route under /api/drawings whose handler asks
/// no policy (`drawing_composition::score` at `/api/drawings/{id}/probe`)
/// -> RED, naming the route.
#[test]
fn every_mutating_drawing_route_asks_the_policy() {
    const MAIN: &str = include_str!("main.rs");
    let sources: &[(&str, &str)] = &[
        ("drawing_mgr", include_str!("drawing_mgr.rs")),
        ("drawing_annotate", include_str!("drawing_annotate.rs")),
        ("drawing_edit", include_str!("drawing_edit.rs")),
        ("drawing_hands", include_str!("drawing_hands.rs")),
        ("drawing_dimensions", include_str!("drawing_dimensions.rs")),
        ("drawing_scheme", include_str!("drawing_scheme.rs")),
        (
            "drawing_composition",
            include_str!("drawing_composition.rs"),
        ),
    ];
    // Not a change of a sheet, each with why.
    let reads: &[(&str, &str)] = &[
        (
            "drawing_mgr::drawing_query_handler",
            "POST /query is a typed question about the sheet; it changes nothing",
        ),
        (
            "guidance::routes::decide",
            "POST /api/guidance/decisions records what the caller decided and why as \
             evidence of the part's reading; it changes no sheet and no design, so it \
             is not a policy action in phase 1 (agent guidance plan, Task 6)",
        ),
    ];
    // Every `.route("<path>", <methods>)` whose path is a drawing route.
    let mut checked = 0usize;
    let mut ungated: Vec<String> = Vec::new();
    let mut rest = MAIN;
    while let Some(at) = rest.find(".route(") {
        rest = &rest[at + ".route(".len()..];
        let Some(close) = route_end(rest) else { break };
        let call = &rest[..close];
        let path = call.split('"').nth(1).unwrap_or_default();
        if !(path.starts_with("/api/drawings") || path.ends_with("/drawing")) {
            continue;
        }
        for (method, handler) in handlers(call) {
            if method == "get" {
                continue;
            }
            if reads.iter().any(|(h, _)| *h == handler) {
                continue;
            }
            checked += 1;
            let (module, func) = handler.split_once("::").unwrap_or(("", handler.as_str()));
            let Some((_, src)) = sources.iter().find(|(m, _)| *m == module) else {
                ungated.push(format!("{method} {path} -> {handler} (module not scanned)"));
                continue;
            };
            if !calls_policy(src, func) {
                ungated.push(format!("{method} {path} -> {handler}"));
            }
        }
    }
    assert!(
        checked >= 15,
        "the scan found the drawing routes ({checked})"
    );
    assert!(
        ungated.is_empty(),
        "mutating drawing routes that never ask the policy: {ungated:#?}"
    );
}

/// Every mutating drawing route that judges a sheet's facts with the
/// drawing policy (`authorize_sheet`) then passes the kernel's certificate
/// gate (`certificate_gate`): the policy decides who may, the gate that the
/// sheet still states every value it stated. The two routes that change no
/// stated value (adding a view, the projection angle) are listed by name
/// with why.
///
/// A route whose request turns arrows or text over passes the layout gate
/// too.
///
/// RED before the annotate route passed the gate, and before remove_view,
/// update_view and set_sheet did. Mutations: drop the certificate gate, or
/// the layout gate, from `drawing_annotate::annotate_dimension`, or the gate
/// from a view route -> RED, naming the route.
#[test]
fn every_route_that_judges_a_sheet_passes_the_certificate_gate() {
    const MAIN: &str = include_str!("main.rs");
    let sources: &[(&str, &str)] = &[
        ("drawing_mgr", include_str!("drawing_mgr.rs")),
        ("drawing_annotate", include_str!("drawing_annotate.rs")),
        ("drawing_edit", include_str!("drawing_edit.rs")),
        ("drawing_hands", include_str!("drawing_hands.rs")),
        ("drawing_dimensions", include_str!("drawing_dimensions.rs")),
        ("drawing_scheme", include_str!("drawing_scheme.rs")),
    ];
    // The two routes that change no stated value, each named with why, so a
    // new route cannot hide here. Removing, moving, renaming or rescaling a
    // view, and re-laying the sheet, can drop or orphan a stated value: they
    // pass the gate.
    let views: &[(&str, &str)] = &[
        (
            "drawing_mgr::add_view",
            "a view adds no stated fact (Cedar exempts it from no_unsound_commit too)",
        ),
        (
            "drawing_edit::set_projection",
            "first / third angle re-places the views; every view and every value it \
             states stays, judged by authority.no_unsound_commit",
        ),
    ];
    let mut judged = 0usize;
    let mut ungated: Vec<String> = Vec::new();
    let mut rest = MAIN;
    while let Some(at) = rest.find(".route(") {
        rest = &rest[at + ".route(".len()..];
        let Some(close) = route_end(rest) else { break };
        let call = &rest[..close];
        let path = call.split('"').nth(1).unwrap_or_default();
        if !path.starts_with("/api/drawings") {
            continue;
        }
        for (method, handler) in handlers(call) {
            if method == "get" || views.iter().any(|(h, _)| *h == handler) {
                continue;
            }
            let (module, func) = handler.split_once("::").unwrap_or(("", handler.as_str()));
            let Some((_, src)) = sources.iter().find(|(m, _)| *m == module) else {
                continue;
            };
            match gate_order(src, func) {
                None => {}
                Some(true) => judged += 1,
                Some(false) => ungated.push(format!("{method} {path} -> {handler}")),
            }
            // A route whose request turns a dimension's arrows or text over
            // moves ink: it passes the layout gate too.
            let flips = src.contains("pub arrows_flipped") || src.contains("pub text_flipped");
            if flips && !calls_one_level(src, func, "layout_gate(") {
                ungated.push(format!("{method} {path} -> {handler} (no layout gate)"));
            }
        }
    }
    assert!(
        ungated.is_empty(),
        "routes that judge a sheet with the policy but never pass the certificate gate \
         after it: {ungated:#?}"
    );
    assert!(
        judged >= 8,
        "the scan found the routes that judge a sheet ({judged})"
    );
}

/// Does `func` in `src` call `needle` -- directly, or through a function of
/// the same file it calls (one level)?
fn calls_one_level(src: &str, func: &str, needle: &str) -> bool {
    let body = fn_body(src, func);
    body.contains(needle)
        || called_names(body)
            .iter()
            .filter(|n| n.as_str() != func)
            .any(|n| fn_body(src, n).contains(needle))
}

/// For a handler (or a function of its file it calls, one level) that calls
/// `authorize_sheet`: whether a certificate gate is called after it in the
/// same body. `None` when it never judges a sheet.
fn gate_order(src: &str, func: &str) -> Option<bool> {
    let check = |b: &str| -> Option<bool> {
        // `drawing_mgr::judge` judges for its callers: its own body answers.
        let b = if calls_judge(b) { judge_body() } else { b };
        let judged = b.find("authorize_sheet(")?;
        Some(
            ["certificate_gate(", "certificate_gate_allowing("]
                .iter()
                .any(|g| b[judged..].contains(g)),
        )
    };
    let body = fn_body(src, func);
    if let Some(found) = check(body) {
        return Some(found);
    }
    called_names(body)
        .iter()
        .filter(|n| n.as_str() != func)
        .find_map(|n| check(fn_body(src, n)))
}

/// The body of `drawing_mgr::judge`, the one judgement several routes share.
fn judge_body() -> &'static str {
    fn_body(include_str!("drawing_mgr.rs"), "judge")
}

/// Does `body` hand the judgement to `drawing_mgr::judge`?
fn calls_judge(body: &str) -> bool {
    called_names(body).iter().any(|n| n == "judge")
}

/// The end of a `.route(...)` call's arguments (balanced parentheses).
fn route_end(s: &str) -> Option<usize> {
    let mut depth = 1i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Each `method(module::handler)` in a route's method router.
fn handlers(call: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for method in ["get", "post", "patch", "put", "delete"] {
        let mut rest = call;
        while let Some(at) = rest.find(&format!("{method}(")) {
            let before = rest[..at].chars().last();
            rest = &rest[at + method.len() + 1..];
            // `routing::patch(` and `.patch(` and a bare `post(`; not
            // `xpost(`.
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let handler: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                .collect();
            if handler.contains("::") {
                out.push((method.to_string(), handler));
            }
        }
    }
    out
}

/// Does `func`'s body in `src` call the policy -- directly, or through a
/// function of the same file it calls (one level: `commit`,
/// `create_part_drawing_inner`)? The value-change path decides through
/// `approvals::decide_value_change`, and several routes through
/// `drawing_mgr::judge`; both are checked to call the engine.
fn calls_policy(src: &str, func: &str) -> bool {
    const APPROVALS: &str = include_str!("policy/approvals.rs");
    let value_change_asks = fn_body(APPROVALS, "decide_value_change").contains(".authorize(");
    let direct = |b: &str| {
        b.contains("policy::authorize(")
            || b.contains("authorize_sheet(")
            || (value_change_asks && b.contains("approvals::decide_value_change("))
            || (calls_judge(b) && judge_body().contains("authorize_sheet("))
    };
    let body = fn_body(src, func);
    if direct(body) {
        return true;
    }
    // One level of the file's own functions called in the body.
    called_names(body)
        .iter()
        .filter(|n| n.as_str() != func)
        .any(|n| direct(fn_body(src, n)))
}

/// The plain identifiers called in `body` (`name(`).
fn called_names(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '(' {
            let mut j = i;
            while j > 0 && (bytes[j - 1].is_alphanumeric() || bytes[j - 1] == '_') {
                j -= 1;
            }
            if j < i {
                let name: String = bytes[j..i].iter().collect();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        i += 1;
    }
    out
}

/// The text of `fn name` in `src`, up to the next top-level `fn`.
fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
    let needles = [
        format!("async fn {name}("),
        format!("fn {name}<"),
        format!("fn {name}("),
    ];
    let Some(start) = needles.iter().filter_map(|n| src.find(n.as_str())).min() else {
        return "";
    };
    let tail = &src[start + 3..];
    let end = [
        "\npub async fn ",
        "\nasync fn ",
        "\npub fn ",
        "\nfn ",
        "\npub(crate) async fn ",
        "\npub(crate) fn ",
    ]
    .iter()
    .filter_map(|n| tail.find(n))
    .min()
    .unwrap_or(tail.len());
    &src[start..start + 3 + end]
}
