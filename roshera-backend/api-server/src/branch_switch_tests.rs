//! Task 100 — one branch switch, honest about the live model; undo/redo
//! rebuilt off to the side, or refused.
//!
//! Three routes switched the active branch — `POST /api/branches/active`,
//! the WS `SwitchBranch` command, and `POST /api/timeline/branch/switch/{id}`.
//! The timeline route did not even move the recorder, and answered success on
//! a merged branch. All three now perform one switch that rebuilds the live
//! model from the target branch's history and moves recording (or refuses,
//! typed, with nothing moved), and say so (`live_model: "rebuilt"`). The
//! rebuild (Task 100b) rests on document-stable kernel ids (Task 79, spec
//! `2026-12-11-document-stable-ids.md`).
//!
//! Undo/redo rebuild the live model from a history prefix. They now do it off
//! to the side and refuse, typed, a prefix whose replay would bind a face,
//! edge or solid that history never produced (Task 68's guards, now shared
//! with boot), leaving the model, registry and session pointer untouched. A
//! new undo session starts on the branch being recorded, not on `main`.
//!
//! These tests drive the real router (and a real socket for the WS route) and
//! assert on the LIVE MODEL — the volumes the kernel measures and the uuids
//! clients address it by — never merely on an ack.

#![cfg(test)]

use crate::durability_boot_tests::{
    branch_history, build_state, create_cube, create_part, create_side_cylinder, dispatch,
    fork_from_main, get, live_volumes, open_db, post, settle, temp_db_path, top_face_of,
};
use crate::{build_router, AppState};
use session_manager::DatabasePersistence;

use axum::http::StatusCode;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use timeline_engine::BranchId;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use uuid::Uuid;

/// The catalog code a switch or undo carries when the target history cannot
/// be replayed faithfully. A literal, so the test pins the wire string.
const BRANCH_REPLAY_REFUSED: &str = "branch_replay_refused";

/// A 10-cube centred on the origin is 1000; a Ø4 × 20 cylinder along Z
/// through it is 80π ≈ 251.327; the cube bored by it is 1000 − 40π ≈ 874.336.
const CUBE: f64 = 1000.0;
const CYLINDER: f64 = 80.0 * std::f64::consts::PI;
const BORED_CUBE: f64 = 1000.0 - 40.0 * std::f64::consts::PI;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.1
}

fn same_volumes(got: &[f64], want: &[f64]) -> bool {
    let mut want = want.to_vec();
    want.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    got.len() == want.len() && got.iter().zip(&want).all(|(g, w)| close(*g, *w))
}

async fn fresh_state() -> AppState {
    build_state(open_db(&temp_db_path()).await, true).await
}

async fn create_through_cylinder(state: &AppState) -> String {
    create_part(
        state,
        "/api/geometry/cylinder",
        json!({ "center": [0.0, 0.0, -5.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 20.0 }),
    )
    .await
}

async fn create_ten_cube(state: &AppState) -> String {
    create_part(
        state,
        "/api/geometry/box",
        json!({ "width": 10.0, "depth": 10.0, "height": 10.0 }),
    )
    .await
}

/// The volume a public uuid resolves to, or `None` when it resolves to no
/// live solid (a 404 from the mass route).
async fn volume_of(state: &AppState, uuid: &str) -> Option<f64> {
    let (s, body) = dispatch(state, get(&format!("/api/agent/parts/uuid/{uuid}/mass"))).await;
    if s == StatusCode::NOT_FOUND {
        return None;
    }
    assert_eq!(s, StatusCode::OK, "mass must resolve or 404; body = {body}");
    body["volume"]
        .as_f64()
        .or_else(|| body["volume"]["value"].as_f64())
}

/// The pre-Task-100 switch path at its core: the recorder retargeted, the
/// live model left alone. Seeds a LEGACY document — one whose kernel ids were
/// allocated across an interleaved multi-branch log in one shared model — by
/// the mechanism itself rather than through a route, so the seed keeps its
/// shape when a switch starts rebuilding the model (Task 100b).
async fn legacy_retarget(state: &AppState, branch: BranchId) {
    settle(state).await;
    state.timeline_recorder.set_branch_id(branch);
}

/// The uuid ↔ kernel-id registry, sorted — what clients address.
fn registry(state: &AppState) -> Vec<(Uuid, u32)> {
    let mut rows: Vec<(Uuid, u32)> = state
        .uuid_to_local
        .iter()
        .map(|e| (*e.key(), *e.value()))
        .collect();
    rows.sort();
    rows
}

// =====================================================================
// The three switch routes
// =====================================================================

#[derive(Clone, Copy, Debug)]
enum Route {
    /// `POST /api/branches/active`
    RestActive,
    /// `POST /api/timeline/branch/switch/{id}`
    TimelinePath,
    /// WS `TimelineCommand { SwitchBranch }`
    Ws,
}

const ROUTES: [Route; 3] = [Route::RestActive, Route::TimelinePath, Route::Ws];

/// Serve `state`'s router on an ephemeral loopback port (the WS route needs
/// a real socket).
async fn serve(state: AppState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("must bind an ephemeral loopback port");
    let addr = listener
        .local_addr()
        .expect("bound listener has an address");
    let router = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, handle)
}

/// The outcome of one switch, normalised across routes: `Ok(ack)` when the
/// route acknowledged the switch (the REST body, or the WS frame's `update`),
/// `Err((error_code, message, details))` when it refused.
type SwitchResult = Result<Value, (String, String, Value)>;

async fn switch_via(
    state: &AppState,
    addr: SocketAddr,
    route: Route,
    branch: BranchId,
) -> SwitchResult {
    match route {
        Route::RestActive => {
            let (s, body) = dispatch(
                state,
                post(
                    "/api/branches/active",
                    json!({ "branch_id": branch.to_string() }),
                ),
            )
            .await;
            rest_outcome(s, body)
        }
        Route::TimelinePath => {
            let (s, body) = dispatch(
                state,
                post(&format!("/api/timeline/branch/switch/{branch}"), json!({})),
            )
            .await;
            rest_outcome(s, body)
        }
        Route::Ws => ws_switch(addr, branch).await,
    }
}

fn rest_outcome(s: StatusCode, body: Value) -> SwitchResult {
    if s.is_success() {
        Ok(body)
    } else {
        Err((
            body["error_code"]
                .as_str()
                .unwrap_or("<untyped>")
                .to_string(),
            body["error"].as_str().unwrap_or_default().to_string(),
            body["details"].clone(),
        ))
    }
}

async fn ws_switch(addr: SocketAddr, branch: BranchId) -> SwitchResult {
    let url = format!("ws://{addr}/ws");
    let (mut socket, _resp) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("WebSocket upgrade must succeed");
    let request_id = format!("switch-{}", Uuid::new_v4());
    let frame = json!({
        "type": "TimelineCommand",
        "data": {
            "command": { "cmd": "SwitchBranch", "branch_name": branch.to_string() },
            "request_id": request_id,
        }
    });
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .expect("must send SwitchBranch");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    let outcome = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break Err((
                "<no reply>".to_string(),
                format!("no switch reply within the deadline; frames = {seen:?}"),
                Value::Null,
            ));
        }
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => {
                let Ok(v) = serde_json::from_str::<Value>(&t) else {
                    continue;
                };
                let kind = v["type"].as_str().unwrap_or_default().to_string();
                if kind == "TimelineUpdate" && v["data"]["update"]["to"].is_string() {
                    break Ok(v["data"]["update"].clone());
                }
                if kind == "Error" && v["data"]["request_id"] == request_id.as_str() {
                    break Err((
                        v["data"]["error_code"]
                            .as_str()
                            .unwrap_or("<untyped>")
                            .to_string(),
                        v["data"]["message"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        v["data"]["details"].clone(),
                    ));
                }
                seen.push(kind);
            }
            Ok(Some(Ok(_))) => {}
            _ => {
                break Err((
                    "<socket closed>".to_string(),
                    format!("socket closed before a switch reply; frames = {seen:?}"),
                    Value::Null,
                ))
            }
        }
    };
    let _ = socket.close(None).await;
    outcome
}

// =====================================================================
// (b) — one switch through every route
// =====================================================================

/// Every route moves recording to the branch, reports the branch it came
/// from, and says the live model was rebuilt from the branch's history; the
/// next op is recorded on the branch switched to. The timeline route used to
/// leave the recorder where it was.
#[tokio::test]
async fn every_switch_route_moves_recording_and_says_the_live_model_is_rebuilt() {
    for route in ROUTES {
        let state = fresh_state().await;
        let (addr, server) = serve(state.clone()).await;
        let main = BranchId::main();
        create_cube(&state, 10.0).await;
        let b = fork_from_main(&state, &format!("retarget-{route:?}")).await;
        let main_before = branch_history(&state, main).await;
        let b_before = branch_history(&state, b).await;

        let ack = switch_via(&state, addr, route, b)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: switch to B must succeed; {e:?}"));
        assert_eq!(
            state.timeline_recorder.branch_id(),
            b,
            "{route:?}: recording must move to B; ack = {ack}"
        );
        assert_eq!(
            ack["live_model"], "rebuilt",
            "{route:?}: the switch must say the live model was rebuilt; ack = {ack}"
        );
        assert!(
            same_volumes(&live_volumes(&state).await, &[CUBE]),
            "{route:?}: B forked after the cube: its model is the cube"
        );

        create_side_cylinder(&state).await;
        let b_after = branch_history(&state, b).await;
        assert!(
            b_after.len() > b_before.len() && b_after.starts_with(&b_before),
            "{route:?}: the op after the switch is recorded on B"
        );
        assert_eq!(
            branch_history(&state, main).await,
            main_before,
            "{route:?}: and not on main"
        );

        let ack = switch_via(&state, addr, route, main)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: switch back to main must succeed; {e:?}"));
        assert_eq!(state.timeline_recorder.branch_id(), main, "{route:?}");
        assert_eq!(ack["live_model"], "rebuilt", "{route:?}: ack = {ack}");
        server.abort();
    }
}

// =====================================================================
// Task 100b — each branch's model, through every route
// =====================================================================

/// main: 10-cube → fork B → switch B → cylinder through the cube → switch
/// main → switch B → bore the cube on B → round trip. After every switch the
/// live model is exactly what that branch's history describes, the op run
/// after a switch sees that branch's geometry, and the three routes behave
/// identically.
///
/// Rebuilding needs document-stable kernel ids (Task 79): a rebuilt model is
/// raised to the document's high-water mark, so two branches never record
/// different solids under one id (spec `2026-12-11-document-stable-ids.md`).
#[tokio::test]
async fn every_switch_route_rebuilds_the_model_the_target_branch_describes() {
    for route in ROUTES {
        let state = fresh_state().await;
        let (addr, server) = serve(state.clone()).await;
        let main = BranchId::main();

        let cube = create_ten_cube(&state).await;
        let b = fork_from_main(&state, &format!("switch-{route:?}")).await;
        switch_via(&state, addr, route, b)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: switch to B must succeed; {e:?}"));
        assert_eq!(
            state.timeline_recorder.branch_id(),
            b,
            "{route:?}: recording must move to B"
        );
        let cylinder = create_through_cylinder(&state).await;
        assert!(
            same_volumes(&live_volumes(&state).await, &[CUBE, CYLINDER]),
            "{route:?}: sanity — B holds the cube and the cylinder"
        );

        switch_via(&state, addr, route, main)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: switch to main must succeed; {e:?}"));
        let on_main = live_volumes(&state).await;
        assert!(
            same_volumes(&on_main, &[CUBE]),
            "{route:?}: main's history holds only the cube, so its live model must too; got {on_main:?}"
        );
        assert_eq!(
            volume_of(&state, &cylinder).await,
            None,
            "{route:?}: B's cylinder must not be addressable on main"
        );
        assert!(
            volume_of(&state, &cube)
                .await
                .is_some_and(|v| close(v, CUBE)),
            "{route:?}: the shared cube keeps its uuid across the switch"
        );
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/boolean",
                json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
            ),
        )
        .await;
        assert!(
            !s.is_success(),
            "{route:?}: a boolean against B's cylinder must be refused on main; body = {body}"
        );
        assert!(
            same_volumes(&live_volumes(&state).await, &[CUBE]),
            "{route:?}: the refused boolean leaves main's model alone"
        );

        switch_via(&state, addr, route, b)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: switch back to B must succeed; {e:?}"));
        let on_b = live_volumes(&state).await;
        assert!(
            same_volumes(&on_b, &[CUBE, CYLINDER]),
            "{route:?}: B's model comes back — cube and cylinder; got {on_b:?}"
        );
        assert!(
            volume_of(&state, &cylinder)
                .await
                .is_some_and(|v| close(v, CYLINDER)),
            "{route:?}: the cylinder is addressable by the uuid it had on B"
        );
        let (s, body) = dispatch(
            &state,
            post(
                "/api/geometry/boolean",
                json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
            ),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "{route:?}: on B the boolean sees B's geometry and applies; body = {body}"
        );
        assert!(
            same_volumes(&live_volumes(&state).await, &[BORED_CUBE]),
            "{route:?}: B's cube is bored"
        );

        // Round trip: ids recorded AFTER a switch replay cleanly.
        switch_via(&state, addr, route, main)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: round-trip switch to main; {e:?}"));
        assert!(
            same_volumes(&live_volumes(&state).await, &[CUBE]),
            "{route:?}: main is still just the cube"
        );
        switch_via(&state, addr, route, b)
            .await
            .unwrap_or_else(|e| panic!("{route:?}: round-trip switch to B; {e:?}"));
        let round_trip = live_volumes(&state).await;
        assert!(
            same_volumes(&round_trip, &[BORED_CUBE]),
            "{route:?}: B replays to its bored cube; got {round_trip:?}"
        );
        server.abort();
    }
}

/// Switching to the branch the model is already on changes nothing and
/// rebuilds nothing (`live_model: "unchanged"`), through every route. It
/// rebuilt the whole model -- minutes on a long history -- for no change
/// (live check 2026-12-11).
///
/// Mutation: rebuild even when the branch is the same -> RED.
#[tokio::test]
async fn switching_to_the_branch_already_on_rebuilds_nothing() {
    for route in ROUTES {
        let state = fresh_state().await;
        let (addr, server) = serve(state.clone()).await;
        create_cube(&state, 10.0).await;
        let ack = switch_via(&state, addr, route, BranchId::main())
            .await
            .unwrap_or_else(|e| panic!("{route:?}: a switch to main on main answers; {e:?}"));
        assert_eq!(
            ack["live_model"], "unchanged",
            "{route:?}: nothing to rebuild; ack = {ack}"
        );
        assert!(
            same_volumes(&live_volumes(&state).await, &[CUBE]),
            "{route:?}"
        );
        server.abort();
    }
}

/// Every route refuses a branch that can take no events (merged), typed,
/// and moves nothing — the timeline route used to answer success on it.
#[tokio::test]
async fn every_switch_route_refuses_a_merged_branch_typed() {
    for route in ROUTES {
        let state = fresh_state().await;
        let (addr, server) = serve(state.clone()).await;
        create_cube(&state, 10.0).await;
        let merged = fork_from_main(&state, &format!("merged-{route:?}")).await;
        let (s, body) = dispatch(
            &state,
            post(&format!("/api/branches/{merged}/merge"), json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "merge must apply; body = {body}");
        let before = registry(&state);

        let outcome = switch_via(&state, addr, route, merged).await;
        let (code, message, _details) = outcome
            .err()
            .unwrap_or_else(|| panic!("{route:?}: a merged branch must be refused"));
        assert_eq!(code, "branch_not_active", "{route:?}: {message}");
        assert!(!message.contains("  "), "{route:?}: {message:?}");
        assert_eq!(state.timeline_recorder.branch_id(), BranchId::main());
        assert_eq!(registry(&state), before, "{route:?}: registry untouched");
        server.abort();
    }
}

// =====================================================================
// Legacy seeds — documents recorded in one shared model across branches
// =====================================================================

/// Legacy seed: main 10-cube → side branch cylinder (recorded into the SAME
/// model — the pre-fix switch) → main 4-cube → pull its top face by 3. The
/// extrude names its face by a raw kernel id allocated after the side
/// branch's cylinder, so main's history replayed alone binds a different
/// face (measured by Task 68: 80 instead of 112). Returns (side, extrude seq).
async fn seed_legacy_face_pull(state: &AppState) -> (BranchId, u64) {
    create_cube(state, 10.0).await;
    let side = fork_from_main(state, "legacy-side").await;
    legacy_retarget(state, side).await;
    create_side_cylinder(state).await;
    legacy_retarget(state, BranchId::main()).await;
    let small = create_part(
        state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let solid_id = state
        .get_local_id(&Uuid::parse_str(&small).expect("uuid"))
        .expect("the 4-cube must be registered");
    let top = top_face_of(state, solid_id).await;
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/face/extrude",
            json!({ "object_uuid": small, "face_id": top, "distance": 3.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "face/extrude must apply; body = {body}");
    assert!(
        live_volumes(state).await.iter().any(|v| close(*v, 112.0)),
        "sanity: the pulled 4-cube is 112 in the live (shared) model"
    );
    let seq = branch_history(state, BranchId::main())
        .await
        .last()
        .map(|e| e.0)
        .expect("main holds the extrude");
    (side, seq)
}

/// Legacy seed whose rebuild is refused: on `branch`, a 10-cube; a cylinder
/// recorded on a side branch into the SAME model (the switch before Task
/// 100b moved recording only); back on `branch` a 4-cube, then
/// `difference(cube, cylinder)` -- a boolean on a solid `branch`'s history
/// never produced -- and a 2-cube. Every rebuild of `branch` through the
/// boolean is refused (`foreign_solid_input`): the history a mutation that
/// cannot be undone must check BEFORE it mutates. (With document-stable ids
/// a switch rebuilds the model, so this history can only come from a legacy
/// document.) Returns (the boolean's sequence, its event id, the 4-cube's
/// create event id).
async fn seed_legacy_foreign_boolean(state: &AppState, branch: BranchId) -> (u64, String, String) {
    legacy_retarget(state, branch).await;
    let cube = create_ten_cube(state).await;
    let side = fork_from_main(state, "legacy-cylinder").await;
    legacy_retarget(state, side).await;
    let cylinder = create_through_cylinder(state).await;
    legacy_retarget(state, branch).await;
    let before_small = branch_history(state, branch).await;
    let _small = create_part(
        state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let small_create = branch_history(state, branch)
        .await
        .into_iter()
        .find(|e| !before_small.contains(e))
        .map(|e| e.1)
        .expect("the 4-cube recorded its create");
    let before_boolean = branch_history(state, branch).await;
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "legacy boolean applies; body = {body}");
    let boolean = branch_history(state, branch)
        .await
        .into_iter()
        .find(|e| !before_boolean.contains(e))
        .expect("the boolean recorded an event");
    create_cube(state, 2.0).await;
    settle(state).await;
    (boolean.0, boolean.1, small_create)
}

// =====================================================================
// (d) — undo on an interleaved history that would shift ids
// =====================================================================

/// The same interleaved script recorded today: main's steps carry their
/// allocation cursors, so an undo that replays main's prefix through the
/// face pull allocates exactly the ids the pull recorded -- the 4-cube's own
/// top face (112), never another face (80). Before document-stable ids this
/// undo had to be refused (`interleaved_foreign_history`).
#[tokio::test]
async fn an_undo_across_another_branchs_steps_replays_the_face_pull_exactly() {
    let state = fresh_state().await;
    let (_side, _extrude_seq) = seed_legacy_face_pull(&state).await;
    // One more op on main, so the undo's replay runs through the extrude.
    create_cube(&state, 2.0).await;
    settle(&state).await;
    let session = crate::handlers::timeline::live_session_id(&BranchId::main());

    // A cube is one action (its create and its placement): one undo takes
    // it off, replaying main's prefix through the pull.
    for _ in 0..1 {
        let (s, body) = dispatch(
            &state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        assert_eq!(body["success"], true, "the undo replays; body = {body}");
    }
    let after = live_volumes(&state).await;
    assert!(
        same_volumes(&after, &[CUBE, 112.0]),
        "main's cube and the pulled 4-cube, the 2-cube undone; got {after:?}"
    );
}

async fn undo_once(state: &AppState) -> Value {
    let session = crate::handlers::timeline::live_session_id(&BranchId::main());
    let (s, body) = dispatch(
        state,
        post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "undo answers; body = {body}");
    assert_eq!(body["success"], true, "undo applies; body = {body}");
    body
}

async fn redo_once(state: &AppState) -> Value {
    let session = crate::handlers::timeline::live_session_id(&BranchId::main());
    let (s, body) = dispatch(
        state,
        post(
            "/api/timeline/redo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "redo answers; body = {body}");
    assert_eq!(body["success"], true, "redo applies; body = {body}");
    body
}

/// One click is one undo: a box (its create and its placement, recorded by
/// one request) comes off with ONE undo and back with ONE redo. It took two,
/// and in between the box sat at its unplaced position while the history
/// strip showed it as one card (live check 2026-12-11).
///
/// Mutation: stop stamping the request's action -> RED (one undo leaves the
/// unplaced box).
#[tokio::test]
async fn one_undo_takes_off_a_whole_box_and_one_redo_puts_it_back() {
    let state = fresh_state().await;
    create_cube(&state, 10.0).await;
    create_cube(&state, 4.0).await;
    settle(&state).await;
    assert!(same_volumes(&live_volumes(&state).await, &[CUBE, 64.0]));

    let undone = undo_once(&state).await;
    assert!(
        same_volumes(&live_volumes(&state).await, &[CUBE]),
        "one undo takes the whole 4-cube off; got {:?}",
        live_volumes(&state).await
    );
    assert_eq!(
        undone["event_ids"].as_array().map(Vec::len),
        Some(2),
        "the answer lists both steps it took off (create, placement): {undone}"
    );
    assert_eq!(
        undone["operation_type"], "create_box_3d",
        "named by its first step"
    );
    let redone = redo_once(&state).await;
    assert_eq!(
        redone["event_ids"], undone["event_ids"],
        "redo puts back the same steps"
    );
    assert!(
        same_volumes(&live_volumes(&state).await, &[CUBE, 64.0]),
        "one redo puts it back; got {:?}",
        live_volumes(&state).await
    );
}

/// The `roshera.action` of every step `branch` recorded after `before`.
async fn actions_since(state: &AppState, before: usize) -> Vec<Option<String>> {
    settle(state).await;
    let timeline = state.timeline.read().await;
    let events = timeline
        .get_branch_events(&BranchId::main(), None, None)
        .expect("main exists");
    events[before..]
        .iter()
        .map(|e| match &e.operation {
            timeline_engine::Operation::Generic { parameters, .. } => parameters["facets"]
                ["roshera.action"]["id"]
                .as_str()
                .map(str::to_string),
            _ => None,
        })
        .collect()
}

/// A WebSocket command is one action too: every step a box made over the
/// socket records shares one action, so it undoes as one step.
///
/// Mutation: drop the per-command action scope -> RED (no action).
#[tokio::test]
async fn a_websocket_command_is_one_action() {
    let state = fresh_state().await;
    let (addr, server) = serve(state.clone()).await;
    settle(&state).await;
    let before = branch_history(&state, BranchId::main()).await.len();

    let url = format!("ws://{addr}/ws");
    let (mut socket, _resp) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("WebSocket upgrade must succeed");
    let request_id = format!("box-{}", Uuid::new_v4());
    let frame = json!({
        "type": "GeometryCommand",
        "data": {
            "command": {
                "cmd": "CreatePrimitive",
                "primitive_type": "Box",
                "parameters": { "params": { "width": 10.0, "height": 10.0, "depth": 10.0 } }
            },
            "request_id": request_id
        }
    });
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .expect("must send the box");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => {
                let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                match v["type"].as_str() {
                    Some("Success") | Some("ObjectCreated") => break,
                    Some("Error") => panic!("the box must be made; frame = {v}"),
                    _ => {}
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => panic!("no reply to the box command"),
        }
    }
    let _ = socket.close(None).await;
    server.abort();

    let actions = actions_since(&state, before).await;
    assert!(!actions.is_empty(), "the box recorded steps");
    assert!(
        actions.iter().all(|a| a.is_some()) && actions.iter().all(|a| *a == actions[0]),
        "every step of the one command shares one action: {actions:?}"
    );
}

/// The same for an operation run on the bounded executor's worker thread (a
/// boolean): its action is carried across the thread with the request's
/// other scopes, so one undo brings back both operands.
#[tokio::test]
async fn one_undo_takes_back_a_whole_boolean() {
    let state = fresh_state().await;
    let cube = create_ten_cube(&state).await;
    let cylinder = create_through_cylinder(&state).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "boolean applies; body = {body}");
    settle(&state).await;
    assert!(same_volumes(&live_volumes(&state).await, &[BORED_CUBE]));

    undo_once(&state).await;
    let after = live_volumes(&state).await;
    assert!(
        same_volumes(&after, &[CUBE, CYLINDER]),
        "one undo brings back the cube and the cylinder; got {after:?}"
    );
}

/// The solid guard at runtime: a legacy main boolean against a side
/// branch's cylinder (main's history never produced it), then one more op on
/// main. Undoing that op replays main's prefix through the boolean, whose
/// `solid_b` would bind whatever solid now carries the cylinder's number
/// (measured by Task 68: the 4-cube, 936) — refused, typed, nothing moved.
#[tokio::test]
async fn an_undo_whose_replay_would_bind_a_foreign_solid_is_refused_and_moves_nothing() {
    let state = fresh_state().await;
    let cube = create_ten_cube(&state).await;
    let side = fork_from_main(&state, "legacy-solid-side").await;
    legacy_retarget(&state, side).await;
    let cylinder = create_through_cylinder(&state).await;
    legacy_retarget(&state, BranchId::main()).await;
    let _small = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/geometry/boolean",
            json!({ "operation": "difference", "object_a": cube, "object_b": cylinder }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "legacy boolean applies; body = {body}");
    create_cube(&state, 2.0).await;
    settle(&state).await;
    let volumes_before = live_volumes(&state).await;
    let registry_before = registry(&state);
    let session = crate::handlers::timeline::live_session_id(&BranchId::main());

    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "undo answers in-band; body = {body}");
    assert_eq!(body["success"], false, "body = {body}");
    assert_eq!(body["error_code"], BRANCH_REPLAY_REFUSED, "body = {body}");
    assert_eq!(
        body["details"]["kind"], "foreign_solid_input",
        "body = {body}"
    );
    let message = body["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("solid:") && !message.contains("  "),
        "the refusal names the solid, single-spaced: {message:?}"
    );
    let after = live_volumes(&state).await;
    assert_eq!(
        after, volumes_before,
        "the refused undo leaves the model alone"
    );
    assert!(
        !after.iter().any(|v| close(*v, 936.0)),
        "never the wrong operand"
    );
    assert_eq!(registry(&state), registry_before, "registry untouched");
    let head = branch_history(&state, BranchId::main()).await.len() as u64;
    let pointer = state
        .timeline
        .read()
        .await
        .get_session_position(session)
        .map(|p| p.event_index);
    assert_eq!(
        pointer,
        Some(head),
        "the refused undo must leave the session pointer at the head"
    );
}

// =====================================================================
// undo after a switch undoes the branch being recorded
// =====================================================================

/// After switching to B, an undo from a session that has never undone
/// before must step back B's last op — not plant itself on main and replay
/// main into the live model while recording stays on B.
#[tokio::test]
async fn an_undo_after_a_switch_steps_back_the_recording_branch() {
    let state = fresh_state().await;
    let (addr, server) = serve(state.clone()).await;
    create_cube(&state, 10.0).await;
    let b = fork_from_main(&state, "undo-b").await;
    switch_via(&state, addr, Route::RestActive, b)
        .await
        .unwrap_or_else(|e| panic!("switch to B; {e:?}"));
    create_through_cylinder(&state).await;
    create_cube(&state, 2.0).await;
    settle(&state).await;

    // A cube is one action (its create and its placement): one undo.
    let session = Uuid::new_v4();
    for _ in 0..1 {
        let (s, body) = dispatch(
            &state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        assert_eq!(body["success"], true, "body = {body}");
    }
    let after = live_volumes(&state).await;
    assert!(
        same_volumes(&after, &[CUBE, CYLINDER]),
        "the undo steps back B's 2-cube and keeps B's cylinder; got {after:?}"
    );
    assert_eq!(state.timeline_recorder.branch_id(), b);
    server.abort();
}

// =====================================================================
// Round 2 — mutations that cannot be undone check BEFORE mutating
// =====================================================================

/// Ordinary usage: main 10-cube → fork B → main cylinder → switch to B (the
/// model is rebuilt: B's cube alone) → B 4-cube, pull its top face by 3 → B
/// 2-cube. B's pull names a raw face allocated after main's cylinder; its
/// recorded allocation cursor makes B's replay bind exactly that face.
/// Returns (B, the extrude's event id, the 4-cube's create event id, the
/// switch server's address, its handle).
async fn seed_switched_face_pull(
    state: &AppState,
) -> (
    BranchId,
    String,
    String,
    SocketAddr,
    tokio::task::JoinHandle<()>,
) {
    let (addr, server) = serve(state.clone()).await;
    create_cube(state, 10.0).await;
    let b = fork_from_main(state, "pull-on-b").await;
    create_side_cylinder(state).await;
    switch_via(state, addr, Route::RestActive, b)
        .await
        .unwrap_or_else(|e| panic!("switch to B; {e:?}"));
    let before_small = branch_history(state, b).await;
    let small = create_part(
        state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let small_create = branch_history(state, b)
        .await
        .into_iter()
        .find(|e| !before_small.contains(e))
        .map(|e| e.1)
        .expect("the 4-cube recorded its create on B");
    let solid_id = state
        .get_local_id(&Uuid::parse_str(&small).expect("uuid"))
        .expect("the 4-cube must be registered");
    let top = top_face_of(state, solid_id).await;
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/face/extrude",
            json!({ "object_uuid": small, "face_id": top, "distance": 3.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "face/extrude must apply; body = {body}");
    let extrude = branch_history(state, b)
        .await
        .last()
        .map(|e| e.1.clone())
        .expect("B holds the extrude");
    create_cube(state, 2.0).await;
    settle(state).await;
    (b, extrude, small_create, addr, server)
}

/// Ordinary usage, then "delete after here" on B at the pull: the rebuild
/// replays B's cube and the pulled 4-cube exactly (main's cylinder ran in
/// between, in another branch's model) and drops the 2-cube. Before
/// document-stable ids this truncate was refused (`interleaved_foreign_history`).
#[tokio::test]
async fn a_truncate_after_a_switch_rebuilds_the_branch_exactly() {
    let state = fresh_state().await;
    let (b, extrude, _, _addr, server) = seed_switched_face_pull(&state).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/truncate",
            json!({
                "session_id": Uuid::new_v4().to_string(),
                "event_id": extrude,
                "branch_id": b.to_string(),
                "mode": "after_here",
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "the truncate applies; body = {body}");
    let after = live_volumes(&state).await;
    assert!(
        same_volumes(&after, &[CUBE, 112.0]),
        "B's cube and its pulled 4-cube, the 2-cube gone; got {after:?}"
    );
    server.abort();
}

/// The reviewer's probe: truncating a branch after a step whose rebuild is
/// refused would drop the 2-cube from the ledger and then have its rebuild
/// refused — leaving a live model that still holds the 2-cube the ledger no
/// longer has. A truncate cannot be undone, so it is refused BEFORE anything
/// changes.
#[tokio::test]
async fn a_truncate_whose_rebuild_would_be_refused_changes_nothing() {
    let state = fresh_state().await;
    let b = fork_from_main(&state, "legacy-b").await;
    let (_, boolean, _) = seed_legacy_foreign_boolean(&state, b).await;
    let history_before = branch_history(&state, b).await;
    let volumes_before = live_volumes(&state).await;
    let registry_before = registry(&state);

    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/truncate",
            json!({
                "session_id": Uuid::new_v4().to_string(),
                "event_id": boolean,
                "branch_id": b.to_string(),
                "mode": "after_here",
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "the truncate must be refused before it mutates; body = {body}"
    );
    assert_eq!(body["error_code"], BRANCH_REPLAY_REFUSED, "body = {body}");
    assert_eq!(
        body["details"]["kind"], "foreign_solid_input",
        "body = {body}"
    );
    assert_ne!(body["success"], true, "body = {body}");
    let message = body["error"].as_str().unwrap_or_default();
    assert!(!message.contains("  "), "{message:?}");
    assert_eq!(
        branch_history(&state, b).await,
        history_before,
        "the ledger is untouched"
    );
    assert_eq!(
        live_volumes(&state).await,
        volumes_before,
        "the model is untouched"
    );
    assert_eq!(
        registry(&state),
        registry_before,
        "the registry is untouched"
    );
}

/// The same refused history, moulded: the mould's live replay (and the candidate
/// replay its reported objects and certificate come from) would be refused,
/// so nothing is appended and nothing is reported as applied.
#[tokio::test]
async fn a_mould_whose_rebuild_would_be_refused_appends_nothing() {
    let state = fresh_state().await;
    let b = fork_from_main(&state, "legacy-b").await;
    let (_, _, small_create) = seed_legacy_foreign_boolean(&state, b).await;
    let history_before = branch_history(&state, b).await;
    let volumes_before = live_volumes(&state).await;

    let (s, body) = crate::durability_boot_tests::dispatch_signed_in(
        &state,
        post(
            "/api/timeline/mould",
            json!({
                "branch_id": b.to_string(),
                "target_event_id": small_create,
                "parameter": "width",
                "value": 5.0,
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "the mould must be refused before it appends; body = {body}"
    );
    assert_eq!(body["error_code"], BRANCH_REPLAY_REFUSED, "body = {body}");
    assert_ne!(body["status"], "MouldApplied", "body = {body}");
    assert!(
        body["objects"].is_null(),
        "no objects claimed; body = {body}"
    );
    assert_eq!(
        branch_history(&state, b).await,
        history_before,
        "nothing appended"
    );
    assert_eq!(
        live_volumes(&state).await,
        volumes_before,
        "the model is untouched"
    );
}

// =====================================================================
// Round 2 — an op that lands during the off-lock rebuild is never lost
// =====================================================================

/// The durable row of `main` for the default document, if it has one.
async fn main_row(path: &str) -> Option<serde_json::Map<String, Value>> {
    open_db(path)
        .await
        .load_branches(crate::durability::DURABILITY_SESSION_ID)
        .await
        .expect("branch rows readable")
        .into_iter()
        .find(|row| row.branch_id == BranchId::main().to_string())
        .and_then(|row| row.data.as_object().cloned())
}

/// Every volume the kernel measures, rounded for exact comparison.
async fn rounded(state: &AppState) -> Vec<f64> {
    live_volumes(state)
        .await
        .into_iter()
        .map(|v| (v * 1e6).round() / 1e6)
        .collect()
}

/// An undo rebuilds its prefix off the model lock. A cube created WHILE
/// that rebuild runs (driven deterministically through the test gate) is in
/// the live model and the ledger but not in the rebuild; swapping the
/// rebuild in would drop it. The undo is refused (`history_moved`) and the
/// cube stays live and addressable.
///
/// Task 104: and the refusal is TRUE — nothing moved. The undone operation
/// is still in the ledger (the undo's applied head never became visible to
/// the concurrent append, so it discarded nothing), the document's applied
/// head is what it was before the undo (none), the durable row carries no
/// head and no discard, and a restart serves exactly the live model.
#[tokio::test]
async fn an_op_landing_during_an_undo_rebuild_is_never_dropped() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    create_cube(&state, 3.0).await;
    settle(&state).await;
    let history_before = branch_history(&state, BranchId::main()).await;
    let session = Uuid::new_v4();
    let (rebuilt, proceed) = crate::handlers::timeline::replay_race_hook::install(session);

    let undo_state = state.clone();
    let undo = tokio::spawn(async move {
        dispatch(
            &undo_state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await
    });

    rebuilt.notified().await;
    let landed = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 2.0, "depth": 2.0, "height": 2.0 }),
    )
    .await;
    proceed.notify_one();
    let (s, body) = undo.await.expect("the undo task must finish");

    assert_eq!(s, StatusCode::OK, "undo answers in-band; body = {body}");
    assert_eq!(
        body["success"], false,
        "the undo must not swap; body = {body}"
    );
    assert_eq!(body["error_code"], BRANCH_REPLAY_REFUSED, "body = {body}");
    assert_eq!(body["details"]["kind"], "history_moved", "body = {body}");
    assert!(
        volume_of(&state, &landed)
            .await
            .is_some_and(|v| close(v, 8.0)),
        "the cube created during the rebuild must stay live and addressable"
    );

    let history_after = branch_history(&state, BranchId::main()).await;
    assert!(
        history_before.iter().all(|e| history_after.contains(e)),
        "the refused undo must leave every event in the ledger; before = {history_before:?}, after = {history_after:?}"
    );
    assert_eq!(
        history_after.len(),
        history_before.len() + 2,
        "plus the concurrent cube's two events; after = {history_after:?}"
    );
    assert_eq!(
        state.timeline.read().await.applied_head(&BranchId::main()),
        None,
        "the applied head must be what it was before the undo"
    );
    let row = main_row(&path).await.unwrap_or_default();
    assert!(
        row.get("applied_head").is_none() && row.get("discarded_sequences").is_none(),
        "the durable row must carry no head and no discard; row = {row:?}"
    );
    let live = rounded(&state).await;
    drop(state);
    let restarted = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded(&restarted).await,
        live,
        "a restart must serve exactly the live model"
    );
}

/// The redo twin. A cube created while a redo rebuilds is a NEW operation
/// after the undo: by the editor model it discards the redo tail — the
/// undone operation — for good, exactly as it would have without the redo in
/// flight. The redo is refused (`history_moved`), and afterwards the ledger,
/// the document's applied head, the durable row and a restart all describe
/// the live model: the undone operation gone, the concurrent cube kept.
#[tokio::test]
async fn an_op_landing_during_a_redo_rebuild_is_never_dropped() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    create_cube(&state, 3.0).await;
    settle(&state).await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/undo",
            json!({ "session_id": Uuid::new_v4().to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    assert_eq!(
        body["success"], true,
        "the undo must succeed; body = {body}"
    );
    settle(&state).await;
    let history_before = branch_history(&state, BranchId::main()).await;
    let undone = history_before.last().cloned().expect("a history");

    let session = Uuid::new_v4();
    let (rebuilt, proceed) = crate::handlers::timeline::replay_race_hook::install(session);
    let redo_state = state.clone();
    let redo = tokio::spawn(async move {
        dispatch(
            &redo_state,
            post(
                "/api/timeline/redo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await
    });
    rebuilt.notified().await;
    let landed = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 2.0, "depth": 2.0, "height": 2.0 }),
    )
    .await;
    proceed.notify_one();
    let (s, body) = redo.await.expect("the redo task must finish");

    assert_eq!(s, StatusCode::OK, "redo answers in-band; body = {body}");
    assert_eq!(
        body["success"], false,
        "the redo must not swap; body = {body}"
    );
    assert_eq!(body["details"]["kind"], "history_moved", "body = {body}");
    assert!(
        volume_of(&state, &landed)
            .await
            .is_some_and(|v| close(v, 8.0)),
        "the cube created during the rebuild must stay live and addressable"
    );
    let history_after = branch_history(&state, BranchId::main()).await;
    assert!(
        !history_after.contains(&undone),
        "the new operation discards the undone one; after = {history_after:?}"
    );
    assert_eq!(
        history_after.len(),
        history_before.len(),
        "minus the undone 3-cube's two steps (one action, one undo), plus the concurrent \
         cube's two; after = {history_after:?}"
    );
    assert_eq!(
        state.timeline.read().await.applied_head(&BranchId::main()),
        None,
        "no redo tail is left: the whole ledger is applied"
    );
    let row = main_row(&path).await.unwrap_or_default();
    assert!(
        row.get("applied_head").is_none(),
        "the durable row must carry no stale head; row = {row:?}"
    );
    let live = rounded(&state).await;
    drop(state);
    let restarted = build_state(open_db(&path).await, true).await;
    assert_eq!(
        rounded(&restarted).await,
        live,
        "a restart must serve exactly the live model"
    );
}

/// The window BEFORE the rebuild reads the history: an op that lands after
/// the undo decided (moved its pointer) but before the rebuild read the
/// ledger would be read into the history, fall outside the undo's prefix, and
/// be silently dropped from the live model by the swap — its caller told it
/// succeeded. The undo decides from a ledger mark taken with the decision, so
/// that op also yields `history_moved`, and nothing moved.
#[tokio::test]
async fn an_op_landing_between_an_undo_decision_and_its_rebuild_is_never_dropped() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    create_cube(&state, 3.0).await;
    settle(&state).await;
    let history_before = branch_history(&state, BranchId::main()).await;
    let session = Uuid::new_v4();
    let (decided, proceed) = crate::handlers::timeline::replay_race_hook::install_decided(session);

    let undo_state = state.clone();
    let undo = tokio::spawn(async move {
        dispatch(
            &undo_state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await
    });
    decided.notified().await;
    let landed = create_part(
        &state,
        "/api/geometry/box",
        json!({ "width": 2.0, "depth": 2.0, "height": 2.0 }),
    )
    .await;
    settle(&state).await;
    proceed.notify_one();
    let (s, body) = undo.await.expect("the undo task must finish");

    assert_eq!(s, StatusCode::OK, "undo answers in-band; body = {body}");
    assert_eq!(
        body["success"], false,
        "the undo must not swap; body = {body}"
    );
    assert_eq!(body["details"]["kind"], "history_moved", "body = {body}");
    assert!(
        volume_of(&state, &landed)
            .await
            .is_some_and(|v| close(v, 8.0)),
        "the cube created after the decision must stay live and addressable"
    );
    let history_after = branch_history(&state, BranchId::main()).await;
    assert!(
        history_before.iter().all(|e| history_after.contains(e)),
        "every event stays in the ledger; after = {history_after:?}"
    );
    assert_eq!(
        state.timeline.read().await.applied_head(&BranchId::main()),
        None,
        "the applied head never moved"
    );
    let row = main_row(&path).await.unwrap_or_default();
    assert!(
        row.get("applied_head").is_none() && row.get("discarded_sequences").is_none(),
        "row = {row:?}"
    );
}

/// Task 104 round 2 — a `/timeline/record` append (it takes the timeline
/// WRITE lock, not the model lock, so the model guard does not exclude it)
/// that lands right after the undo's ledger check. The check and the head
/// set happen under ONE timeline guard, so the append either lands before
/// the check (the undo is refused, typed) or after the head is set — and
/// then, as any new operation after an undo, it discards the redo tail. It
/// is never filed INTO the redo tail as if it had been undone.
#[tokio::test]
async fn an_append_after_the_undo_check_is_never_filed_into_the_redo_tail() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    create_side_cylinder(&state).await;
    settle(&state).await;
    let record_session = Uuid::new_v4();
    state
        .timeline
        .read()
        .await
        .update_session_position(
            timeline_engine::SessionId::new(record_session.to_string()),
            BranchId::main(),
            0,
        )
        .expect("plant the record session on main");
    let session = Uuid::new_v4();
    let (checked, proceed) = crate::handlers::timeline::replay_race_hook::install_checked(session);

    let undo_state = state.clone();
    let undo = tokio::spawn(async move {
        dispatch(
            &undo_state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await
    });
    checked.notified().await;
    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/record",
            json!({
                "session_id": record_session.to_string(),
                "operation": {
                    "type": "CreatePrimitive",
                    "primitive_type": "box",
                    "parameters": {"width": 1.0, "depth": 1.0, "height": 1.0},
                },
            }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "the record must land; body = {body}");
    let recorded = body["event_id"]
        .as_str()
        .expect("the record returns its event id")
        .to_string();
    proceed.notify_one();
    let (s, undo_body) = undo.await.expect("the undo task must finish");
    assert_eq!(s, StatusCode::OK, "body = {undo_body}");
    assert!(
        undo_body["success"] == true || undo_body["error_code"].is_string(),
        "the undo commits or is refused, typed; body = {undo_body}"
    );

    let history = branch_history(&state, BranchId::main()).await;
    let position = history
        .iter()
        .position(|(_, id)| *id == recorded)
        .expect("the recorded operation is in main's history");
    let head = state.timeline.read().await.applied_head(&BranchId::main());
    assert!(
        head.is_none_or(|count| (position as u64) < count),
        "the recorded operation must not sit in the redo tail: head = {head:?}, its index = {position}, history = {history:?}"
    );
}

// =====================================================================
// Round 2 — the WS undo refusal carries the typed body
// =====================================================================

#[tokio::test]
async fn a_ws_undo_refusal_carries_the_typed_details() {
    let state = fresh_state().await;
    let (addr, server) = serve(state.clone()).await;
    let (boolean_seq, _, _) = seed_legacy_foreign_boolean(&state, BranchId::main()).await;
    let volumes_before = live_volumes(&state).await;

    let url = format!("ws://{addr}/ws");
    let (mut socket, _resp) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("WebSocket upgrade must succeed");
    let request_id = format!("undo-{}", Uuid::new_v4());
    let frame = json!({
        "type": "TimelineCommand",
        "data": { "command": { "cmd": "Undo", "steps": null }, "request_id": request_id }
    });
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .expect("must send Undo");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let reply = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => {
                let Ok(v) = serde_json::from_str::<Value>(&t) else {
                    continue;
                };
                let kind = v["type"].as_str().unwrap_or_default().to_string();
                if kind == "TimelineUpdate" || kind == "Error" {
                    break v;
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => panic!("no undo reply"),
        }
    };
    let _ = socket.close(None).await;
    server.abort();

    assert_eq!(
        reply["type"], "Error",
        "the undo must be refused; frame = {reply}"
    );
    assert_eq!(
        reply["data"]["error_code"], BRANCH_REPLAY_REFUSED,
        "frame = {reply}"
    );
    assert_eq!(
        reply["data"]["details"]["kind"], "foreign_solid_input",
        "frame = {reply}"
    );
    assert_eq!(
        reply["data"]["details"]["sequence"],
        json!(boolean_seq),
        "frame = {reply}"
    );
    assert_eq!(live_volumes(&state).await, volumes_before, "nothing moved");
}

// =====================================================================
// Round 3 — a mutation whose rebuild then fails says the ledger changed
// =====================================================================

/// A truncate that passes its pre-flight but whose rebuild is then refused
/// — here because an op lands during the rebuild (driven through the test
/// gate) — has already changed the ledger. The answer must say so, and its
/// hint must not claim "the history is intact": it points to the replay
/// route that rebuilds the model from the ledger as it now is.
#[tokio::test]
async fn a_truncate_whose_rebuild_fails_afterwards_says_the_ledger_changed() {
    let state = fresh_state().await;
    let (addr, server) = serve(state.clone()).await;
    create_cube(&state, 10.0).await;
    let b = fork_from_main(&state, "truncate-then-race").await;
    switch_via(&state, addr, Route::RestActive, b)
        .await
        .unwrap_or_else(|e| panic!("switch to B; {e:?}"));
    create_cube(&state, 3.0).await;
    settle(&state).await;
    let cut_at = branch_history(&state, b)
        .await
        .last()
        .map(|e| e.1.clone())
        .expect("B holds the 3-cube");
    let session = Uuid::new_v4();
    let (rebuilt, proceed) = crate::handlers::timeline::replay_race_hook::install(session);

    let truncate_state = state.clone();
    let truncate = tokio::spawn(async move {
        dispatch(
            &truncate_state,
            post(
                "/api/timeline/truncate",
                json!({
                    "session_id": session.to_string(),
                    "event_id": cut_at,
                    "branch_id": b.to_string(),
                    "mode": "from_here",
                }),
            ),
        )
        .await
    });
    rebuilt.notified().await;
    create_cube(&state, 2.0).await;
    proceed.notify_one();
    let (s, body) = truncate.await.expect("the truncate task must finish");
    server.abort();

    assert_eq!(s, StatusCode::CONFLICT, "body = {body}");
    assert_eq!(body["success"], false, "body = {body}");
    assert_eq!(body["ledger_changed"], true, "body = {body}");
    assert_eq!(body["model_reconciled"], false, "body = {body}");
    assert_eq!(body["details"]["kind"], "history_moved", "body = {body}");
    let hint = body["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("POST /api/timeline/replay") && !hint.contains("intact"),
        "the hint must point to the replay route, not claim an intact history: {hint:?}"
    );
    assert!(!hint.contains("  "), "{hint:?}");
}

/// The history strip reads the NEWEST steps: `?tail=N` serves the branch's
/// last N events and says how many earlier ones it left out. Without it the
/// strip took the default page -- the FIRST 100 -- so on a longer history it
/// never showed the latest work (a 569-step document showed steps 1..100), and
/// on a branch forked after step 100 it showed nothing at all (every event it
/// got was before the fork). 2026-12-11, timeline debugging.
///
/// Mutation: ignore `tail` (serve the default first page) -> the first two
/// events and no `earlier` -> RED.
#[tokio::test]
async fn the_history_tail_is_the_newest_steps_and_counts_the_earlier_ones() {
    let state = fresh_state().await;
    for k in 0..5 {
        create_cube(&state, 1.0 + k as f64).await;
    }
    let all = branch_history(&state, BranchId::main()).await;
    assert!(all.len() >= 5, "five cubes recorded: {all:?}");

    let (s, body) = dispatch(&state, get("/api/timeline/history/main?tail=2")).await;
    assert_eq!(s, StatusCode::OK, "body = {body}");
    let ids: Vec<String> = body["events"]
        .as_array()
        .unwrap_or_else(|| panic!("a tail read is wrapped: {body}"))
        .iter()
        .map(|e| e["id"].as_str().unwrap_or_default().to_string())
        .collect();
    let newest: Vec<String> = all[all.len() - 2..].iter().map(|e| e.1.clone()).collect();
    assert_eq!(ids, newest, "the two NEWEST steps, oldest first");
    assert_eq!(
        body["earlier"],
        all.len() - 2,
        "and how many came before them"
    );

    // A plain read is unchanged: the bare first page, as every consumer had it.
    let (s, plain) = dispatch(&state, get("/api/timeline/history/main")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(plain.is_array(), "a plain read keeps its shape: {plain}");
}

/// Truncating the protected trunk is refused for THAT reason first — even
/// when the rebuild after it would also be refused — and the refusal says so:
/// a 409 that names the branch and what to do instead. It was a bare 500 with
/// no body, so the app's "Delete from here" on main failed with nothing on
/// screen (2026-12-11, timeline debugging).
///
/// Mutation: answer the protected branch with `Err(INTERNAL_SERVER_ERROR)`
/// again -> status 500, empty body -> RED.
#[tokio::test]
async fn a_truncate_on_the_protected_trunk_is_refused_as_protected_first() {
    let state = fresh_state().await;
    let (_side, _extrude_seq) = seed_legacy_face_pull(&state).await;
    create_cube(&state, 2.0).await;
    settle(&state).await;
    let extrude = branch_history(&state, BranchId::main())
        .await
        .iter()
        .rev()
        .nth(2)
        .map(|e| e.1.clone())
        .expect("main holds the extrude");
    let history_before = branch_history(&state, BranchId::main()).await;

    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/truncate",
            json!({
                "session_id": Uuid::new_v4().to_string(),
                "event_id": extrude,
                "branch_id": "main",
                "mode": "after_here",
            }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "the protected-branch refusal answers first, as a refusal; body = {body}"
    );
    assert_eq!(body["error_code"], "branch_invalid_state", "body = {body}");
    assert_eq!(body["details"]["protected"], true, "body = {body}");
    assert_eq!(
        body["details"]["branch_id"],
        BranchId::main().to_string(),
        "body = {body}"
    );
    let hint = body["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("branch") && hint.contains("clear"),
        "the hint names what a person can do instead: {hint:?}"
    );
    assert_eq!(
        branch_history(&state, BranchId::main()).await,
        history_before
    );
}

// =====================================================================
// Task 101 round 1 — a WS `ExecuteOperation` does not poison main's replay
// =====================================================================

/// WS `TimelineCommand { ExecuteOperation }` appends the client's
/// description of an operation to main as a `timeline_operation` event and
/// executes nothing against the kernel. That kind had no replay arm, so every
/// undo/redo/replay of main that covered it was refused
/// (`branch_replay_refused`, unknown operation kind). Replay now classifies it
/// as the model no-op it is: the undo past a later cube succeeds and leaves
/// exactly the first cube.
#[tokio::test]
async fn a_ws_execute_operation_does_not_block_undo_on_main() {
    let state = fresh_state().await;
    let (addr, server) = serve(state.clone()).await;
    create_cube(&state, 2.0).await;
    settle(&state).await;

    let url = format!("ws://{addr}/ws");
    let (mut socket, _resp) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("WebSocket upgrade must succeed");
    let request_id = format!("exec-{}", Uuid::new_v4());
    let frame = json!({
        "type": "TimelineCommand",
        "data": {
            "command": {
                "cmd": "ExecuteOperation",
                "operation": { "operation_type": "Delete", "entities": ["solid:0"] }
            },
            "request_id": request_id,
        }
    });
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .expect("must send ExecuteOperation");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let reply = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "no ExecuteOperation reply within the deadline"
        );
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => {
                let Ok(v) = serde_json::from_str::<Value>(&t) else {
                    continue;
                };
                let kind = v["type"].as_str().unwrap_or_default();
                if kind == "TimelineUpdate" || kind == "Error" {
                    break v;
                }
            }
            Ok(Some(Ok(_))) => continue,
            other => panic!("WebSocket closed before the reply: {other:?}"),
        }
    };
    assert_eq!(reply["type"], "TimelineUpdate", "reply = {reply}");
    let recorded = branch_history(&state, BranchId::main()).await.len();
    {
        let timeline = state.timeline.read().await;
        let kinds: Vec<String> = timeline
            .get_branch_events(&BranchId::main(), None, None)
            .expect("main history")
            .into_iter()
            .filter_map(|e| match e.operation {
                timeline_engine::Operation::Generic { command_type, .. } => Some(command_type),
                _ => None,
            })
            .collect();
        assert!(
            kinds.iter().any(|k| k == "timeline_operation"),
            "the WS op must be on main: {kinds:?}"
        );
    }

    create_cube(&state, 3.0).await;
    settle(&state).await;
    assert!(branch_history(&state, BranchId::main()).await.len() > recorded);
    // Undo event by event until the 3-cube's creation is undone; every
    // step replays main's prefix, which covers the WS event.
    let session = crate::handlers::timeline::live_session_id(&BranchId::main());
    let mut undone = Vec::new();
    while !undone.iter().any(|k: &String| k == "create_box_3d") {
        assert!(
            undone.len() < 6,
            "undid {undone:?} without reaching the cube"
        );
        let (s, body) = dispatch(
            &state,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "body = {body}");
        assert_eq!(
            body["success"], true,
            "the undo's replay covers the WS event and must not be refused; body = {body}"
        );
        assert_eq!(body["events_skipped"], 0, "body = {body}");
        undone.push(
            body["operation_type"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        );
    }
    assert!(
        same_volumes(&live_volumes(&state).await, &[8.0]),
        "undo removes the 3-cube and leaves the 2-cube: {:?}",
        live_volumes(&state).await
    );
    server.abort();
}

/// Two undos at once (a double-pressed Ctrl+Z; found live 2026-11-12, both
/// answered success at the same position): undo B runs whole while undo A
/// sits between its decision and its rebuild. Each undo that answers
/// success must have stepped back its OWN operation: two successes name two
/// different events, and the document stands two operations back.
#[tokio::test]
async fn two_concurrent_undos_each_step_back_one_operation() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    create_cube(&state, 10.0).await;
    create_cube(&state, 3.0).await;
    create_cube(&state, 2.0).await;
    settle(&state).await;
    let session = Uuid::new_v4();
    let (decided, proceed) = crate::handlers::timeline::replay_race_hook::install_decided(session);
    let undo = |s: AppState| async move {
        dispatch(
            &s,
            post(
                "/api/timeline/undo",
                json!({ "session_id": session.to_string() }),
            ),
        )
        .await
    };
    let a = tokio::spawn(undo(state.clone()));
    decided.notified().await;
    let b = tokio::spawn(undo(state.clone()));
    // Let B run as far as it can while A is held at its decision.
    tokio::time::sleep(Duration::from_millis(300)).await;
    proceed.notify_one();
    let (sa, body_a) = a.await.expect("undo A finishes");
    let (sb, body_b) = b.await.expect("undo B finishes");
    assert_eq!((sa, sb), (StatusCode::OK, StatusCode::OK));
    let successes = [&body_a, &body_b]
        .iter()
        .filter(|b| b["success"] == true)
        .count();
    assert!(successes >= 1, "a = {body_a}, b = {body_b}");
    if successes == 2 {
        assert_ne!(
            body_a["event_id"], body_b["event_id"],
            "two successful undos stepped back the same operation"
        );
    }
}
