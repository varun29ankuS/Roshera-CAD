//! Feedback on every step (plan Task 6): every sheet edit answers with the
//! rule changes and the next calls, `guidance_status` answers compactly,
//! a stated decision closes what it answers, and the rulebook never goes
//! silent -- a broken one says so.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::router_integration_tests::make_test_state;
use crate::{build_router, AppState};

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

const AGENT: Option<&str> = Some("guide-test-agent");

/// A 120 x 80 x 20 box and its automatic sheet: (part id, drawing id).
async fn box_and_sheet(state: &AppState) -> (u32, String) {
    let (s, b) = call(
        state,
        request(
            Method::POST,
            "/api/geometry/box",
            AGENT,
            Some(json!({ "width": 120.0, "depth": 80.0, "height": 20.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let part = b["solid_id"].as_u64().expect("solid_id") as u32;
    let (s, d) = call(
        state,
        request(
            Method::POST,
            &format!("/api/parts/{part}/drawing"),
            AGENT,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    (part, d["id"].as_str().expect("drawing id").to_string())
}

async fn retitle(state: &AppState, id: &str, material: &str) -> Value {
    let (s, b) = call(
        state,
        request(
            Method::PATCH,
            &format!("/api/drawings/{id}/title-block"),
            AGENT,
            Some(json!({ "material": material })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// A sheet edit through its route answers with the rule changes (under the
/// rulebook's version) and at most five next calls. The part is read first
/// (`guidance_status`), so its reading and datum rules ride the readings.
#[tokio::test]
async fn every_sheet_edit_answers_with_rules_and_next() {
    let state = make_test_state().await;
    let (part, id) = box_and_sheet(&state).await;
    let (s, st) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/guidance/status?part_id={part}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{st}");
    let b = retitle(&state, &id, "S275").await;
    assert_eq!(
        b["delta"]["rules"]["part_read"], true,
        "{}",
        b["delta"]["rules"]
    );
    let rules = &b["delta"]["rules"];
    assert!(rules["version"].is_string(), "{rules}");
    assert!(
        rules["opened"].is_array() && rules["closed"].is_array(),
        "{rules}"
    );
    let next = b["next"].as_array().expect("next");
    assert!(next.len() <= 5, "{next:?}");
    println!("SAMPLE sheet edit: rules={rules} next={}", b["next"]);
}

/// A sheet edit never computes the part's facts: three edits of a sheet
/// whose part was never read leave the part-facts counter where it was.
///
/// Mutation: read the part's facts in `rule_readings_of` (to evaluate the
/// reading pack there) -> the counter moves -> RED.
#[tokio::test]
async fn a_sheet_edit_does_not_recompute_part_facts() {
    let state = make_test_state().await;
    let (_, id) = box_and_sheet(&state).await;
    let before = state.guidance.facts_computed.load(Ordering::SeqCst);
    for m in ["S275", "S355", "AlMgSi1"] {
        retitle(&state, &id, m).await;
    }
    assert_eq!(state.guidance.facts_computed.load(Ordering::SeqCst), before);
}

/// Saying which face datum A is on, and why, closes the rule that asked.
#[tokio::test]
async fn deciding_the_datum_with_a_reason_closes_the_datum_nudge() {
    let state = make_test_state().await;
    let (part, _) = box_and_sheet(&state).await;
    let (s, st) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/guidance/status?part_id={part}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{st}");
    let pf = crate::guidance::cached_legacy_facts(&state, part)
        .await
        .expect("status read the part");
    let top = pf
        .faces
        .iter()
        .filter(|f| f.kind == "plane")
        .max_by(|a, b| a.centroid[2].partial_cmp(&b.centroid[2]).unwrap())
        .expect("the top face")
        .id;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/guidance/decisions",
            AGENT,
            Some(json!({ "part_id": part, "topic": "datum",
                         "value": { "label": "A", "face_id": top },
                         "reason": "it sits on the machine table on this face in op 1" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["recorded"], true, "{b}");
    let closed: Vec<&str> = b["verdicts_delta"]["closed"]
        .as_array()
        .expect("closed")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        closed
            .iter()
            .any(|c| c.starts_with("draft.primary_datum_is_the_seat:")),
        "{b}"
    );
}

/// Every `solid_id` a JSON answer names, in order.
fn solid_ids(v: &Value, out: &mut Vec<u32>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "solid_id" {
                    if let Some(n) = x.as_u64() {
                        out.push(n as u32);
                    }
                }
                solid_ids(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| solid_ids(x, out)),
        _ => {}
    }
}

/// Review Focus 3: `guidance_status` on a large imported part (bench part
/// 120, thousands of faces) answers in under 2 s on a warm cache. Ignored:
/// it needs the part's STEP file. Run (debug build, as the bench is):
///
/// ```text
/// $env:ROSHERA_PART120_STEP = "<path to part 120's .step>"
/// $env:CARGO_PROFILE_DEV_DEBUG = "false"; $env:CARGO_PROFILE_TEST_DEBUG = "false"
/// cargo test -p api-server -j 2 --bin api-server -- --ignored \
///     status_on_a_large_part_is_fast_on_a_warm_cache --nocapture
/// ```
#[tokio::test]
#[ignore = "needs bench part 120's STEP file in ROSHERA_PART120_STEP"]
async fn status_on_a_large_part_is_fast_on_a_warm_cache() {
    let path = std::env::var("ROSHERA_PART120_STEP").expect("ROSHERA_PART120_STEP");
    let state = make_test_state().await;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/import_step",
            AGENT,
            Some(json!({ "path": path, "content": null, "name": "part 120" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut ids = Vec::new();
    solid_ids(&b, &mut ids);
    let part = *ids.first().expect("the import names a solid");
    let status = || async {
        let t = std::time::Instant::now();
        let (s, st) = call(
            &state,
            request(
                Method::GET,
                &format!("/api/guidance/status?part_id={part}"),
                AGENT,
                None,
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{st}");
        (t.elapsed(), st)
    };
    let (cold, _) = status().await;
    let (warm, st) = status().await;
    println!("part 120 status: cold {cold:?}, warm {warm:?}: {st}");
    assert!(
        warm < std::time::Duration::from_secs(2),
        "warm status took {warm:?}"
    );
}

/// A decision is recorded with its reason, or refused.
#[tokio::test]
async fn a_decision_without_a_reason_is_refused() {
    let state = make_test_state().await;
    let (part, _) = box_and_sheet(&state).await;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/guidance/decisions",
            AGENT,
            Some(json!({ "part_id": part, "topic": "process", "value": "cnc_3_axis", "reason": "  " })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["parameter"], "reason", "{b}");
}

/// Status answers in at most 4,000 characters, counts verdicts by grade,
/// and lists at most five next calls -- on the part and on its sheet.
///
/// Mutation: drop the cap of the next calls -> more than five -> RED.
#[tokio::test]
async fn status_is_compact_and_counts_by_grade() {
    let state = make_test_state().await;
    let id = crate::router_integration_tests::bored_part_with_drawing(&state, "").await;
    let (s, st) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/guidance/status?drawing_id={id}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{st}");
    let text = st.to_string();
    assert!(text.len() <= 4_000, "{} chars: {text}", text.len());
    for g in ["stop", "ask", "reason", "nudge", "inform"] {
        assert!(st["open"][g].is_u64(), "{st}");
    }
    assert!(st["next"].as_array().is_some_and(|n| n.len() <= 5), "{st}");
    assert!(st["sound"].is_boolean() && st["fill"].is_number(), "{st}");
    let (_, review) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/guidance/review?drawing_id={id}"),
            AGENT,
            None,
        ),
    )
    .await;
    let total: u64 = ["stop", "ask", "reason", "nudge", "inform"]
        .iter()
        .map(|g| st["open"][g].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(
        review["verdicts"].as_array().map(Vec::len),
        Some(total as usize),
        "the counts are the review's verdicts"
    );
    println!("SAMPLE guidance_status ({} chars): {text}", text.len());
}

/// The removal of a view that states a dimension alone, reported through
/// the change report, with `rulebook`'s rules in force: (answer, state).
async fn remove_a_lone_view(state: &AppState) -> Value {
    let (_, id) = box_and_sheet(state).await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
    let (owner, handle) = state.drawings.get_with_owner(&uuid).expect("the drawing");
    let before = handle.read().await.clone();
    let model = crate::drawing_mgr::resolve_owner_model(state, &owner)
        .await
        .expect("the owner model");
    for v in &before.views {
        let mut after = before.clone();
        if v.dimensions.is_empty() || !after.remove_view(v.id) {
            continue;
        }
        let (cb, ca) = {
            let m = model.read().await;
            (
                geometry_engine::drawing::certify_drawing(&m, &before),
                geometry_engine::drawing::certify_drawing(&m, &after),
            )
        };
        if !(cb.complete && !ca.complete) {
            continue;
        }
        let mut b = json!({});
        crate::drawing_composition::report_change(
            state,
            uuid,
            before.clone(),
            after,
            crate::drawing_composition::Certificates::read(cb, ca),
        )
        .await
        .attach(&mut b);
        return b;
    }
    panic!("no view of the box's sheet states a dimension alone");
}

/// A rule escalated to ask by a change is named in the answer's warning.
#[tokio::test]
async fn an_escalation_to_ask_is_a_warning() {
    let mut state = make_test_state().await;
    let pack = json!([{
        "id": "t.complete", "discipline": "drafting", "pack": "drafting",
        "title": "complete", "check": "certificate_flag", "params": { "flag": "complete" },
        "grades": [ { "grade": "ask" } ],
        "guidance": { "default": "{n} not stated: {detail}." }, "why": "w",
        "resolve_with": ["drawing_certificate"], "evidence_required": [], "waivable": "no",
        "sources": [ { "provenance": { "kind": "shop_practice", "note": "fixture" } } ],
        "status": "draft"
    }])
    .to_string();
    state.guidance = Arc::new(crate::guidance::GuidanceState::with_rulebook(&[(
        "drafting", &pack,
    )]));
    let b = remove_a_lone_view(&state).await;
    let warning = b["warning"].as_str().expect("a warning");
    assert!(
        warning.contains("RULE NOW WAITS ON THE ENGINEER: t.complete:"),
        "{warning}"
    );
}

/// A rulebook that does not validate is reported, with the reason, in every
/// delta and in the status -- never an empty list of rules -- and the edit
/// still stands.
#[tokio::test]
async fn a_broken_rulebook_reports_unavailable_never_empty() {
    let mut state = make_test_state().await;
    let pack = json!([{
        "id": "t.broken", "discipline": "drafting", "pack": "drafting", "title": "b",
        "check": "no_such_check", "params": {}, "grades": [ { "grade": "nudge" } ],
        "guidance": { "default": "x" }, "why": "w", "resolve_with": [],
        "evidence_required": [], "waivable": "no",
        "sources": [ { "provenance": { "kind": "shop_practice", "note": "fixture" } } ],
        "status": "draft"
    }])
    .to_string();
    state.guidance = Arc::new(crate::guidance::GuidanceState::with_rulebook(&[(
        "drafting", &pack,
    )]));
    let (part, id) = box_and_sheet(&state).await;
    let b = retitle(&state, &id, "S275").await;
    assert_eq!(b["delta"]["rules"]["unavailable"], true, "{b}");
    assert!(
        b["delta"]["rules"]["reason"]
            .as_str()
            .is_some_and(|r| r.contains("no_such_check")),
        "{b}"
    );
    assert_eq!(b["material"], "S275", "the edit stands");
    let (s, st) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/guidance/status?part_id={part}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{st}");
    assert!(st["guidance_unavailable"].is_string(), "{st}");
    assert!(st.get("open").is_none(), "{st}");
}

/// A change of verdicts is one `guidance.verdicts` audit entry; an edit that
/// changes no verdict appends none.
#[tokio::test]
async fn verdict_changes_are_appended_to_the_audit_log_and_no_change_appends_nothing() {
    let state = make_test_state().await;
    let count = |s: &AppState| {
        s.audit_log
            .entries()
            .iter()
            .filter(|e| e.kind == "guidance.verdicts")
            .count()
    };
    let (_, id) = box_and_sheet(&state).await;
    let n0 = count(&state);
    let b = retitle(&state, &id, "S275").await;
    let rules = &b["delta"]["rules"];
    let changed = !rules["opened"].as_array().is_some_and(Vec::is_empty)
        || !rules["closed"].as_array().is_some_and(Vec::is_empty);
    assert!(!changed, "a new material changes no verdict: {rules}");
    assert_eq!(count(&state), n0, "nothing changed, nothing appended");
    let b = remove_a_lone_view(&state).await;
    assert!(
        b["delta"]["rules"]["opened"]
            .as_array()
            .is_some_and(|o| !o.is_empty()),
        "{}",
        b["delta"]["rules"]
    );
    assert_eq!(count(&state), n0 + 1, "one entry for the change");
    let last = state
        .audit_log
        .entries()
        .into_iter()
        .rev()
        .find(|e| e.kind == "guidance.verdicts")
        .expect("the entry");
    assert!(last.params["rulebook_version"].is_string() && last.params["opened"].is_array());
}

/// Every tool a rule resolves with, or a check proposes, is a registered
/// tool: guidance never sends the agent to a tool that does not exist.
#[tokio::test]
async fn every_rule_resolve_with_names_a_registered_tool() {
    let registry = crate::agent_registry::tool_registry().await.0;
    let table: std::collections::BTreeSet<String> = registry["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let book = geometry_engine::guidance::builtin().expect("rulebook");
    let mut named: Vec<String> = book
        .rules
        .iter()
        .flat_map(|r| r.resolve_with.iter().cloned())
        .collect();
    // The calls the checks themselves propose.
    named.extend(
        [
            "render_part",
            "section_view",
            "guidance_decide",
            "gdt_datum",
            "gdt_datum_update",
            "blackboard_add_entry",
        ]
        .map(str::to_string),
    );
    for t in named {
        assert!(table.contains(&t), "{t} is not a registered tool");
    }
}

/// Every call of `change_report` passes the rule readings of the change, so
/// no route answers a sheet edit without the rulebook.
///
/// Mutation: a caller passing `RuleReadings::Unavailable(..)` built by hand
/// -> RED, naming the file.
#[test]
fn every_change_report_caller_passes_rule_readings() {
    let sources: &[(&str, &str)] = &[
        (
            "drawing_composition.rs",
            include_str!("../drawing_composition.rs"),
        ),
        (
            "drawing_annotate.rs",
            include_str!("../drawing_annotate.rs"),
        ),
        ("drawing_edit.rs", include_str!("../drawing_edit.rs")),
        ("drawing_hands.rs", include_str!("../drawing_hands.rs")),
        ("drawing_mgr.rs", include_str!("../drawing_mgr.rs")),
        (
            "drawing_dimensions.rs",
            include_str!("../drawing_dimensions.rs"),
        ),
        (
            "drawing_composition_tests.rs",
            include_str!("../drawing_composition_tests.rs"),
        ),
    ];
    let mut calls = 0;
    for (file, src) in sources {
        let mut rest: &str = src;
        while let Some(at) = rest.find("change_report(") {
            let before = &rest[..at];
            let after = &rest[at + "change_report(".len()..];
            rest = after;
            if before.ends_with("fn ") {
                continue;
            }
            calls += 1;
            let args: String = after.chars().take(200).collect();
            assert!(
                args.trim_start()
                    .starts_with("crate::guidance::routes::rule_readings_of("),
                "{file}: a change_report call does not pass rule_readings_of: {args}"
            );
        }
    }
    assert!(calls >= 1, "the scan found the call");
}

// ── Review fix round ──────────────────────────────────────────────────

/// `GET /api/guidance/{what}?{query}`, asserting 200.
async fn guidance(state: &AppState, what: &str, query: &str) -> Value {
    let (s, b) = call(
        state,
        request(
            Method::GET,
            &format!("/api/guidance/{what}?{query}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// A datum designated AFTER the part was read is read: the facts cache
/// holds faces, not datums (designating a datum changes no face). Datum A
/// on an end face is not the seat -- the finding whose call MOVES A
/// (`gdt_datum_update`, since A exists); making that call closes it.
/// Review fix 2.
///
/// Mutation: let the cached facts' datums stand -> the end-face datum is
/// never seen -> RED.
#[tokio::test]
async fn a_datum_set_after_the_part_was_read_is_read() {
    let state = make_test_state().await;
    let (part, _) = box_and_sheet(&state).await;
    let q = format!("part_id={part}");
    // The seat verdicts whose call moves datum A: `not_the_seat`.
    let moves = |review: &Value| -> Vec<Value> {
        review["verdicts"]
            .as_array()
            .map(|vs| {
                vs.iter()
                    .filter(|v| v["rule"] == "draft.primary_datum_is_the_seat")
                    .filter_map(|v| {
                        v["resolve_with"].as_array().and_then(|c| {
                            c.iter().find(|c| c["tool"] == "gdt_datum_update").cloned()
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let review = guidance(&state, "review", &q).await;
    assert!(
        moves(&review).is_empty(),
        "fixture: no datum to move: {review}"
    );
    let pf = crate::guidance::cached_legacy_facts(&state, part)
        .await
        .expect("the review read the part");
    let end = pf
        .faces
        .iter()
        .filter(|f| f.kind == "plane")
        .min_by(|a, b| a.area.partial_cmp(&b.area).unwrap())
        .expect("an end face")
        .id;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/agent/parts/{part}/datums"),
            AGENT,
            Some(json!({ "label": "A", "face_id": end })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let review = guidance(&state, "review", &q).await;
    let mv = moves(&review)
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("datum A on an end face is not the seat: {review}"));
    assert_eq!(mv["args"]["label"], "A", "{mv}");
    let (s, b) = call(
        &state,
        request(
            Method::PATCH,
            &format!("/api/agent/parts/{part}/datums/A"),
            AGENT,
            Some(json!({ "face_id": mv["args"]["face_id"] })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let review = guidance(&state, "review", &q).await;
    assert!(
        moves(&review).is_empty(),
        "moved to the seat, the finding closes: {review}"
    );
}

/// A process decision names one of the DFM packs, or is refused with the
/// valid tags: an unknown process would silence every DFM rule. Review
/// fix 3.
///
/// Mutation: drop the check -> "milling" is recorded -> RED.
#[tokio::test]
async fn an_unknown_process_is_refused_with_the_valid_tags() {
    let state = make_test_state().await;
    let (part, _) = box_and_sheet(&state).await;
    for value in [json!("milling"), json!({ "pack": "cnc" })] {
        let (s, b) = call(
            &state,
            request(
                Method::POST,
                "/api/guidance/decisions",
                AGENT,
                Some(json!({ "part_id": part, "topic": "process", "value": value,
                             "reason": "the shop mills it" })),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{value}: {b}");
        assert_eq!(b["details"]["parameter"], "value", "{b}");
        assert!(
            b["details"]["valid"]
                .as_array()
                .is_some_and(|v| v.contains(&json!("cnc_3_axis"))),
            "{b}"
        );
    }
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/guidance/decisions",
            AGENT,
            Some(
                json!({ "part_id": part, "topic": "process", "value": "cnc_3_axis",
                         "reason": "a 3-axis mill takes the whole part in two set-ups" }),
            ),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["recorded"], true, "{b}");
}

/// A sheet whose part is gone is still read: status and review answer 200
/// with the sheet's soundness and `part_missing`, never a 404 for the
/// part. Review fix 5.
///
/// Mutation: read the part's facts whether or not it is there -> 404 ->
/// RED.
#[tokio::test]
async fn a_sheet_whose_part_is_gone_is_read() {
    let state = make_test_state().await;
    let (part, id) = box_and_sheet(&state).await;
    let (s, b) = call(
        &state,
        request(
            Method::DELETE,
            &format!("/api/agent/parts/{part}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert!(s.is_success(), "{s}: {b}");
    let q = format!("drawing_id={id}");
    let st = guidance(&state, "status", &q).await;
    assert_eq!(st["part_missing"], true, "{st}");
    assert!(st["open"].is_object(), "{st}");
    let review = guidance(&state, "review", &q).await;
    assert_eq!(review["sheet"]["part_missing"], true, "{review}");
}

/// A broken rulebook: the status of a sheet keeps its soundness,
/// completeness, fill and next calls, the reason standing only where the
/// open counts and top verdicts would; a decision is still recorded and
/// answers why it has no verdicts. Review fix 9.
///
/// Mutations: answer only the reason -> no `sound` -> RED; read the
/// rulebook before recording -> 500, no decision -> RED.
#[tokio::test]
async fn a_broken_rulebook_keeps_the_sheet_and_records_the_decision() {
    let mut state = make_test_state().await;
    let pack = json!([{
        "id": "t.broken", "discipline": "drafting", "pack": "drafting", "title": "b",
        "check": "no_such_check", "params": {}, "grades": [ { "grade": "nudge" } ],
        "guidance": { "default": "x" }, "why": "w", "resolve_with": [],
        "evidence_required": [], "waivable": "no",
        "sources": [ { "provenance": { "kind": "shop_practice", "note": "fixture" } } ],
        "status": "draft"
    }])
    .to_string();
    state.guidance = Arc::new(crate::guidance::GuidanceState::with_rulebook(&[(
        "drafting", &pack,
    )]));
    let id = crate::router_integration_tests::bored_part_with_drawing(&state, "").await;
    let st = guidance(&state, "status", &format!("drawing_id={id}")).await;
    assert!(st["guidance_unavailable"].is_string(), "{st}");
    assert!(st.get("open").is_none() && st.get("top").is_none(), "{st}");
    assert!(st["sound"].is_boolean(), "{st}");
    assert!(st["complete"].is_boolean(), "{st}");
    assert!(st["fill"].is_number(), "{st}");
    assert!(st["next"].is_array(), "{st}");

    let part = {
        let model = state.model.read().await;
        model
            .solids
            .iter()
            .map(|(id, _)| id)
            .max()
            .expect("the bored part")
    };
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/guidance/decisions",
            AGENT,
            Some(json!({ "part_id": part, "topic": "function",
                         "value": "a mounting plate", "reason": "it carries the motor" })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["recorded"], true, "{b}");
    assert!(b["guidance_unavailable"].is_string(), "{b}");
    let key = crate::guidance::legacy_part_key(&state, part).await;
    assert_eq!(state.guidance.evidence(&key).decisions.len(), 1);
}

/// A look's `still_unseen` is what the look rule counts: its blend and
/// sliver filter applied. A filleted box seen from the top leaves the
/// fillet unseen, which the rule ignores (a blend). Review fix 8.
///
/// Mutation: count every outside-visible face not seen -> one more -> RED.
#[tokio::test]
async fn still_unseen_is_what_the_look_rule_counts() {
    let state = make_test_state().await;
    let (s, b) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/box",
            AGENT,
            Some(json!({ "width": 60.0, "depth": 40.0, "height": 20.0 })),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (solid, uuid) = (
        b["solid_id"].as_u64().expect("solid_id"),
        b["object"]["id"].as_str().expect("uuid").to_string(),
    );
    let (_, picked) = call(
        &state,
        request(
            Method::POST,
            &format!("/api/agent/parts/{solid}/select-edge"),
            AGENT,
            Some(
                json!({"curve_kind": "line", "convexity": "convex", "direction": [0.0, 0.0, 1.0]}),
            ),
        ),
    )
    .await;
    let edge = picked["edge_id"]
        .as_u64()
        .or_else(|| {
            picked["candidates"]
                .as_array()
                .and_then(|c| c.first())
                .and_then(Value::as_u64)
        })
        .expect("a vertical edge");
    let (s, f) = call(
        &state,
        request(
            Method::POST,
            "/api/geometry/fillet",
            AGENT,
            Some(json!({"object": uuid, "edges": [edge], "radius": 2.0})),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    let part = {
        let model = state.model.read().await;
        model
            .solids
            .iter()
            .map(|(id, _)| id)
            .max()
            .expect("the part")
    };
    guidance(&state, "status", &format!("part_id={part}")).await;
    let (s, b) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/agent/parts/{part}/render?mode=ids&size=128&view=top"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let still = b["guidance"]["still_unseen"]
        .as_u64()
        .unwrap_or_else(|| panic!("{}", b["guidance"]));
    let key = crate::guidance::legacy_part_key(&state, part).await;
    let pf = crate::guidance::cached_legacy_facts(&state, part)
        .await
        .expect("read");
    let facts = geometry_engine::guidance::Facts {
        part: Some((*pf).clone()),
        sheet: Default::default(),
        evidence: state.guidance.evidence(&key),
        plan_confirmed: false,
        lifecycle: None,
        profile: None,
    };
    let book = geometry_engine::guidance::builtin().expect("rulebook");
    let params = &book
        .rules
        .iter()
        .find(|r| r.id == "read.look_every_side")
        .expect("the look rule")
        .params;
    let counted: u64 =
        geometry_engine::guidance::check("unseen_faces").expect("check")(&facts, params)
            .first()
            .and_then(|f| f.values.get("n").and_then(|n| n.parse().ok()))
            .unwrap_or(0);
    let naive = pf
        .outside_visible
        .iter()
        .filter(|k| !facts.evidence.seen.contains(*k))
        .count() as u64;
    assert!(naive > counted, "fixture: the fillet is unseen and ignored");
    assert_eq!(still, counted);
}

/// A look made from a direction the reading proposed refreshes the part's
/// reading, so the next sheet edit's readings (what its `next` is ranked
/// from) do not propose it again. Review fix 12.
///
/// Mutation: leave the cached reading as it was -> the edit's readings
/// still propose the same look -> RED.
#[tokio::test]
async fn a_look_made_is_not_proposed_again_by_the_next_edit() {
    let state = make_test_state().await;
    let (part, id) = box_and_sheet(&state).await;
    // The looks a set of verdicts proposes.
    let looks = |verdicts: &[geometry_engine::guidance::Verdict]| -> Vec<Value> {
        verdicts
            .iter()
            .flat_map(|v| v.resolve_with.iter())
            .filter(|c| c.tool == "render_part")
            .map(|c| c.args.clone())
            .collect()
    };
    // The readings a sheet edit answers with (all of them, before `next`
    // keeps the first five).
    let edit_readings = || async {
        let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
        let sheet = state
            .drawings
            .get(&uuid)
            .expect("the drawing")
            .read()
            .await
            .clone();
        match crate::guidance::routes::rule_readings_of(
            &state,
            uuid,
            &sheet,
            &sheet,
            &crate::drawing_composition::Certificates::Unavailable("not read".into()),
        )
        .await
        {
            crate::guidance::routes::RuleReadings::Read { after, .. } => after,
            crate::guidance::routes::RuleReadings::Unavailable(r) => panic!("{r}"),
        }
    };
    guidance(&state, "status", &format!("part_id={part}")).await;
    let proposed = looks(&edit_readings().await);
    let args = proposed
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("fixture: the reading proposes a look"));
    let view = format!(
        "az={}&el={}",
        args["az"].as_f64().expect("az"),
        args["el"].as_f64().expect("el")
    );
    let (s, l) = call(
        &state,
        request(
            Method::GET,
            &format!("/api/agent/parts/{part}/render?mode=ids&size=128&{view}"),
            AGENT,
            None,
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{l}");
    let after = looks(&edit_readings().await);
    assert!(
        !after.contains(&args),
        "the look made is not proposed again: {args} in {after:?}"
    );
    // And a real edit answers from the refreshed reading.
    let b = retitle(&state, &id, "S355").await;
    assert!(
        !b["next"].as_array().is_some_and(|n| n
            .iter()
            .any(|a| a["tool"] == "render_part" && a["args"] == args)),
        "{}",
        b["next"]
    );
}
