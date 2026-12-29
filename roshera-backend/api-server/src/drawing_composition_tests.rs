//! A sheet's composition and the honest delta, through the REAL router
//! (drawing tools slice 1; disconnection gate: each route is hit, each
//! mutating route's answer carries its delta, and the agent's tools name
//! the routes they call).
//!
//! * `GET /api/drawings/{id}/layout-summary`, `/issues`, `/score` read the
//!   same sheet `/quality` and `/spaces` read: fill is `sheet_utilization`,
//!   the issues are every finding and every check issue, the grade is the
//!   map's;
//! * every mutating drawing route the MCP tools call answers `delta`
//!   (certificate, issues and score before -> after) and `warning`;
//! * a change that makes a complete sheet incomplete says so in `warning`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::durability_boot_tests::{del, dispatch, get, patch, post};
use crate::router_integration_tests::{
    bored_part_with_drawing, drawing_dimension, make_test_state,
};
use crate::AppState;
use axum::http::StatusCode;
use serde_json::{json, Value};

/// A 120 x 80 x 20 box and its automatic sheet.
async fn sheet_of_a_box(state: &AppState) -> String {
    let (status, body) = dispatch(
        state,
        post(
            "/api/geometry/box",
            json!({ "width": 120.0, "depth": 80.0, "height": 20.0 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "box create must 200; body = {body}");
    let solid = body["solid_id"].as_u64().expect("solid_id");
    let (status, body) = dispatch(
        state,
        post(&format!("/api/parts/{solid}/drawing"), json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "make drawing; body = {body}");
    body["id"].as_str().expect("drawing id").to_string()
}

fn pair(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.len() == 2)
}

/// The delta every mutating route answers with: the certificate before ->
/// after (sound, complete, counts), the dimensions newly left off, the issues
/// added and removed, every score number before -> after; and the
/// `warning` key beside it.
fn assert_delta(what: &str, body: &Value) {
    let d = &body["delta"];
    assert!(d.is_object(), "{what}: no delta: {body}");
    assert!(
        body.get("warning").is_some(),
        "{what}: no warning key: {body}"
    );
    let c = &d["certificate"];
    assert!(
        pair(&c["sound"]) && pair(&c["complete"]),
        "{what}: certificate before -> after: {d}"
    );
    assert!(pair(&c["counts"]["consistent"]), "{what}: counts: {d}");
    assert!(
        pair(&d["score"]["grade"]) && pair(&d["score"]["fill"]),
        "{what}: score before -> after: {d}"
    );
    assert!(
        d["issues_added"].is_array()
            && d["issues_removed"].is_array()
            && d["issues_added_count"].is_u64(),
        "{what}: issues: {d}"
    );
    assert!(d["newly_unplaced"].is_array(), "{what}: {d}");
}

/// The three composition routes read the sheet the other routes read, and
/// an unknown sheet is a 404 on each.
///
/// RED before the routes existed (404). Mutation: answer the issues without
/// their `fix` -> RED.
#[tokio::test]
async fn the_composition_routes_read_the_sheet_the_other_routes_read() {
    let state = make_test_state().await;
    let id = bored_part_with_drawing(&state, "").await;
    let (_, quality) = dispatch(&state, get(&format!("/api/drawings/{id}/quality"))).await;
    let (_, map) = dispatch(&state, get(&format!("/api/drawings/{id}/spaces"))).await;
    let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{id}"))).await;

    let (s, summary) = dispatch(&state, get(&format!("/api/drawings/{id}/layout-summary"))).await;
    assert_eq!(s, StatusCode::OK, "{summary}");
    assert_eq!(summary["drawing_id"], id.as_str());
    assert_eq!(
        summary["fill"], quality["sheet_utilization"],
        "fill is the quality check's sheet_utilization"
    );
    let view_ids: Vec<&str> = sheet["views"]
        .as_array()
        .expect("views")
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    let views = summary["views"].as_array().expect("views");
    assert_eq!(views.len(), view_ids.len());
    for v in views {
        assert!(
            view_ids.contains(&v["id"].as_str().unwrap_or("")),
            "{v} is a view of the sheet"
        );
        assert!(pair(&v["centre"]), "{v}");
    }
    assert!(summary["free"].as_array().is_some_and(|f| f.len() <= 5));
    let chars = summary.to_string().len();
    assert!(chars < 8000, "~{} tokens: {summary}", chars / 4);
    println!("SAMPLE layout-summary ({chars} chars): {summary}");

    let (s, issues) = dispatch(&state, get(&format!("/api/drawings/{id}/issues"))).await;
    assert_eq!(s, StatusCode::OK, "{issues}");
    let list = issues["issues"].as_array().expect("issues");
    assert_eq!(
        list.len(),
        map["findings"].as_array().map_or(0, Vec::len)
            + quality["issues"].as_array().map_or(0, Vec::len),
        "every finding and every check issue"
    );
    assert_eq!(issues["count"].as_u64(), Some(list.len() as u64));
    let ids: std::collections::BTreeSet<&str> =
        list.iter().filter_map(|i| i["id"].as_str()).collect();
    assert_eq!(ids.len(), list.len(), "ids are unique");
    for i in list {
        assert!(i["fix"].is_array(), "the ontology knows every kind: {i}");
        assert!(i["kind"].is_string() && i["message"].is_string(), "{i}");
    }
    println!(
        "SAMPLE issues ({} chars): {issues}",
        issues.to_string().len()
    );

    let (s, score) = dispatch(&state, get(&format!("/api/drawings/{id}/score"))).await;
    assert_eq!(s, StatusCode::OK, "{score}");
    assert_eq!(score["score"]["fill"], quality["sheet_utilization"]);
    assert_eq!(score["score"]["grade"], map["grade"]);
    let defs = score["definitions"].as_object().expect("definitions");
    assert_eq!(defs.len(), 15, "{score}");
    for name in defs.keys() {
        assert!(
            score["score"].get(name).is_some(),
            "{name} is defined and reported"
        );
    }
    println!("SAMPLE score ({} chars): {score}", score.to_string().len());
    let (_, cert) = dispatch(&state, get(&format!("/api/drawings/{id}/certificate"))).await;
    println!(
        "SAMPLE certificate (route, {} chars): sound={} complete={} counts={} omission_summary={} stations={}",
        cert.to_string().len(),
        cert["sound"],
        cert["complete"],
        cert["counts"],
        cert["omission_summary"],
        cert["station_completeness"]["summary"]
    );

    let nobody = uuid::Uuid::new_v4();
    for route in ["layout-summary", "issues", "score"] {
        let (s, body) = dispatch(&state, get(&format!("/api/drawings/{nobody}/{route}"))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{route}: {body}");
        assert!(body["error_code"].is_string(), "{route}: typed: {body}");
    }
}

/// Every mutating drawing route the agent's tools call answers its delta:
/// a layout verb, a dimension's annotation, the title block, the name, the
/// projection, a view added, edited and removed, the paper, and a value
/// changed from the sheet.
///
/// RED before the delta was wired. Mutation: leave the delta off the title
/// block's answer -> RED.
#[tokio::test]
async fn every_mutating_drawing_route_answers_its_delta() {
    let state = make_test_state().await;
    let id = bored_part_with_drawing(&state, "").await;

    // A layout verb: a placed dimension into another lane of its band.
    let (_, dims) = dispatch(&state, get(&format!("/api/drawings/{id}/dimensions"))).await;
    let placed: Vec<String> = dims["dimensions"]
        .as_array()
        .expect("dimensions")
        .iter()
        .filter(|d| d["placed"] == true && d["editable"] == true)
        .filter_map(|d| d["id"].as_str().map(str::to_string))
        .collect();
    let mut moved = None;
    'search: for dim in placed.iter().take(8) {
        for lane in 1..=5 {
            let (s, b) = dispatch(
                &state,
                post(
                    &format!("/api/drawings/{id}/layout"),
                    json!({ "verb": "move_dimension", "dimension": dim, "lane": lane }),
                ),
            )
            .await;
            if s == StatusCode::OK {
                moved = Some(b);
                break 'search;
            }
        }
    }
    let moved = moved.expect("some placed dimension has room in another lane");
    assert_delta("layout", &moved);
    println!(
        "SAMPLE layout-verb delta: delta={} warning={}",
        moved["delta"], moved["warning"]
    );

    // A dimension's annotation.
    let dim = placed.first().expect("an editable dimension");
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/dimensions/{dim}"),
            json!({ "prefix": "2X" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("annotate", &b);

    // The title block and the name.
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/title-block"),
            json!({ "material": "S275" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["material"], "S275", "the title block as set: {b}");
    assert_delta("title block", &b);
    assert!(b["warning"].is_null(), "nothing was lost: {b}");
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/rename"),
            json!({ "name": "BORED BLOCK" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("rename", &b);

    // A view added like FRONT, edited, then removed.
    let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{id}"))).await;
    let front = sheet["views"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["name"] == "FRONT"))
        .and_then(|v| v["id"].as_str())
        .expect("FRONT")
        .to_string();
    let (s, b) = dispatch(
        &state,
        post(
            &format!("/api/drawings/{id}/views"),
            json!({ "name": "LEFT", "like_view": front, "projection": { "kind": "left" } }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("add view", &b);
    let left = b["view_id"].as_str().expect("view_id").to_string();
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/views/{left}"),
            json!({ "show_hidden": false }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("update view", &b);
    let (s, b) = dispatch(&state, del(&format!("/api/drawings/{id}/views/{left}"))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("remove view", &b);

    // The projection and the paper.
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/projection"),
            json!({ "projection": "first" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("projection", &b);
    let (s, b) = dispatch(
        &state,
        patch(
            &format!("/api/drawings/{id}/sheet"),
            json!({ "sheet_size": "A2" }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("set sheet", &b);

    // A value changed from the sheet (a person's edit: the part rebuilds).
    let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{id}"))).await;
    let (bore, _) = drawing_dimension(&sheet, "diameter", 6.0).expect("the Ø6 bore");
    let (s, b) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        post(
            &format!("/api/drawings/{id}/dimensions/{bore}"),
            json!({ "value": 8.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_delta("change value", &b);
}

/// A change that makes a complete sheet incomplete says so, loudly, at the
/// top of its answer: `warning`, and in the delta the certificate's complete
/// true -> false and the dimensions it no longer states, by id. (A view
/// whose dimensions no other view states is taken off the box's sheet.)
///
/// Through the route that change is now refused by the certificate gate
/// (`remove_view` passes it, review round 3): nothing changes. The warning
/// such a change carries is the report's, made here for that same removal.
///
/// RED before the delta was wired (no `warning`). Mutation: drop the warning
/// in `change_report` -> RED.
#[tokio::test]
async fn a_change_that_makes_the_sheet_incomplete_says_so_in_its_warning() {
    let state = make_test_state().await;
    let id = sheet_of_a_box(&state).await;
    let (_, cert) = dispatch(&state, get(&format!("/api/drawings/{id}/certificate"))).await;
    assert_eq!(
        cert["complete"], true,
        "fixture: the box's sheet is complete"
    );
    let (_, sheet) = dispatch(&state, get(&format!("/api/drawings/{id}"))).await;
    let views: Vec<String> = sheet["views"]
        .as_array()
        .expect("views")
        .iter()
        .filter(|v| v["name"] != "FRONT")
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    for view in views {
        let (s, b) = dispatch(&state, del(&format!("/api/drawings/{id}/views/{view}"))).await;
        if s == StatusCode::OK {
            assert_delta("remove view", &b);
            assert_ne!(
                b["delta"]["completeness_lost"], true,
                "the gate passed it: {b}"
            );
            assert!(b["warning"].is_null(), "nothing was lost: {b}");
            continue;
        }
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["details"]["gate"], "sheet_certificate", "{b}");
        assert_eq!(b["details"]["reason"], "drops_value", "{b}");
        let (_, still) = dispatch(&state, get(&format!("/api/drawings/{id}/certificate"))).await;
        assert_eq!(still["complete"], true, "nothing changed: {still}");
        // The same removal, outside the gate: its report.
        let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
        let (owner, handle) = state.drawings.get_with_owner(&uuid).expect("the drawing");
        let before = handle.read().await.clone();
        let mut after = before.clone();
        assert!(after.remove_view(geometry_engine::drawing::ProjectedViewId(
            uuid::Uuid::parse_str(&view).expect("view uuid")
        )));
        let model = crate::drawing_mgr::resolve_owner_model(&state, &owner)
            .await
            .expect("the owner model");
        let (cb, ca) = {
            let m = model.read().await;
            (
                geometry_engine::drawing::certify_drawing(&m, &before),
                geometry_engine::drawing::certify_drawing(&m, &after),
            )
        };
        let mut b = json!({});
        crate::drawing_composition::report_change(
            &state,
            uuid,
            before,
            after,
            crate::drawing_composition::Certificates::read(cb, ca),
        )
        .await
        .attach(&mut b);
        let warning = b["warning"].as_str().expect("a warning string");
        assert!(
            warning.contains("NO LONGER COMPLETE"),
            "the warning says so: {warning}"
        );
        assert_eq!(b["delta"]["certificate"]["complete"], json!([true, false]));
        let unplaced = b["delta"]["newly_unplaced"].as_array().expect("list");
        assert!(!unplaced.is_empty(), "{b}");
        for u in unplaced {
            assert!(u["id"].is_string() && u["label"].is_string(), "{u}");
        }

        println!(
            "SAMPLE remove-view answer: warning={} delta={}",
            b["warning"], b["delta"]
        );
        return;
    }
    panic!("no view of the box's sheet states a dimension alone");
}

/// The agent's tools name the routes they call (disconnection gate): each
/// new drawing tool is registered in roshera-mcp and its handler reaches the
/// route the backend serves; the delta is rendered by one helper the layout
/// verbs and the sheet edits both use.
#[test]
fn the_agent_tools_call_the_composition_and_sheet_routes() {
    let tools = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("roshera-mcp")
        .join("src")
        .join("tools");
    let read = |file: &str| {
        std::fs::read_to_string(tools.join(file)).unwrap_or_else(|e| {
            panic!(
                "cannot read {file}: {e}. A gate that checked nothing must not \
                 be mistaken for a gate that passed."
            )
        })
    };
    let sheet = read("drawing_sheet.ts");
    for (tool, route) in [
        (
            "drawing_layout_summary",
            "`/api/drawings/${drawing_id}/layout-summary`",
        ),
        ("drawing_issues", "`/api/drawings/${drawing_id}/issues`"),
        ("drawing_score", "`/api/drawings/${drawing_id}/score`"),
        (
            "drawing_certificate",
            "`/api/drawings/${drawing_id}/certificate`",
        ),
        ("drawing_add_view", "`/api/drawings/${drawing_id}/views`"),
        (
            "drawing_add_view",
            "`/api/drawings/${drawing_id}/views/chosen`",
        ),
        ("drawing_scheme", "`/api/drawings/${drawing_id}/scheme`"),
        ("drawing_list", "\"/api/drawings\""),
        ("drawing_get", "`/api/drawings/${drawing_id}`"),
        (
            "drawing_delete",
            "\"DELETE\", `/api/drawings/${drawing_id}`",
        ),
        ("drawing_rename", "`/api/drawings/${drawing_id}/rename`"),
    ] {
        assert!(
            sheet.contains(&format!("\"{tool}\"")),
            "roshera-mcp registers {tool}"
        );
        assert!(sheet.contains(route), "{tool} calls {route}");
    }
    for file in ["drawing.ts", "drawing_hands.ts", "drawing_sheet.ts"] {
        assert!(
            read(file).contains("deltaReport("),
            "{file} renders the routes' delta and warning"
        );
    }
}
