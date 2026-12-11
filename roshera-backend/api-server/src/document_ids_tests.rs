//! Document-stable kernel ids (audit Task 79) and the branch switch that
//! rebuilds the live model (Task 100b). Spec:
//! `Roshera-vault/specs/2026-12-11-document-stable-ids.md`.
//!
//! A kernel id names one entity for the life of the document, on every
//! branch, and a replay in sequence order reproduces it. Without that, a
//! switch that rebuilds the model lets two branches hand the same id to
//! different parts and faces: a three-way merge reports a false conflict on
//! the shared id, and the merged history replays onto the wrong face.
//!
//! These tests drive the real router, switch with `POST /api/branches/active`,
//! merge three-way, and then restart on the same database. They assert on the
//! live model's volumes, never on an acknowledgement alone.

#![cfg(test)]

use crate::durability_boot_tests::{
    build_state, create_cube, create_part, create_side_cylinder, dispatch, fork_from_main, get,
    live_volumes, open_db, post, settle, temp_db_path, top_face_of,
};
use crate::AppState;

use axum::http::StatusCode;
use serde_json::{json, Value};
use timeline_engine::BranchId;
use uuid::Uuid;

/// The 10-cube.
const CUBE: f64 = 1000.0;
/// The side cylinder: radius 2, height 8.
const SIDE_CYLINDER: f64 = 32.0 * std::f64::consts::PI;
/// A 4-cube whose top face is pulled 3 up: 4 x 4 x 7.
const PULLED_SMALL_CUBE: f64 = 112.0;

fn same_volumes(got: &[f64], want: &[f64]) -> bool {
    let mut want = want.to_vec();
    want.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    got.len() == want.len() && got.iter().zip(&want).all(|(g, w)| (g - w).abs() < 0.05)
}

async fn switch_to(state: &AppState, branch: BranchId) -> Value {
    settle(state).await;
    let (s, body) = dispatch(
        state,
        post(
            "/api/branches/active",
            json!({ "branch_id": branch.to_string() }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "switch to {branch} must apply; body = {body}"
    );
    body
}

async fn merge_three_way(state: &AppState, source: BranchId) -> Value {
    settle(state).await;
    let (s, body) = dispatch(
        state,
        post(
            &format!("/api/branches/{source}/merge"),
            json!({ "strategy": "three-way" }),
        ),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::OK,
        "three-way merge must answer; body = {body}"
    );
    body
}

/// A 4-cube with its +Z face pulled 3 up (112), on whatever branch records.
async fn pulled_small_cube(state: &AppState) {
    let uuid = create_part(
        state,
        "/api/geometry/box",
        json!({ "width": 4.0, "depth": 4.0, "height": 4.0 }),
    )
    .await;
    let solid = state
        .get_local_id(&Uuid::parse_str(&uuid).unwrap_or_default())
        .unwrap_or_else(|| panic!("the 4-cube {uuid} must be registered"));
    let top = top_face_of(state, solid).await;
    let (s, body) = dispatch(
        state,
        post(
            "/api/geometry/face/extrude",
            json!({ "object_uuid": uuid, "face_id": top, "distance": 3.0 }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "face/extrude must apply; body = {body}");
}

async fn assert_active_after_restart(path: &str, want: &[f64], what: &str) {
    let state = build_state(open_db(path).await, true).await;
    let (s, body) = dispatch(&state, get("/api/durability/status")).await;
    assert_eq!(s, StatusCode::OK, "status; body = {body}");
    assert_eq!(
        body["status"]["state"], "active",
        "{what}: the merged document must replay whole after a restart, not be quarantined; body = {body}"
    );
    let volumes = live_volumes(&state).await;
    assert!(
        same_volumes(&volumes, want),
        "{what}: after a restart main replays to {want:?}; got {volumes:?}"
    );
}

/// main: 10-cube -> fork B -> on B a side cylinder -> back on main a pulled
/// 4-cube -> merge B into main three-way.
///
/// - After each switch the live model is the branch's own model.
/// - The two branches' parts never share an id, so the merge has no conflict.
/// - Main then holds all three parts with their exact volumes, live and after
///   a restart.
///
/// The pull on main runs AFTER B allocated its cylinder. With per-branch
/// counters the 4-cube's faces take the cylinder's numbers, and the merged
/// replay would pull a cylinder face.
#[tokio::test]
async fn parts_made_on_two_branches_merge_with_no_conflict_and_replay_exactly() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    let main = BranchId::main();

    create_cube(&state, 10.0).await;
    let b = fork_from_main(&state, "side").await;

    let ack = switch_to(&state, b).await;
    assert_eq!(
        ack["live_model"], "rebuilt",
        "the switch rebuilds; ack = {ack}"
    );
    let (s, active) = dispatch(&state, get("/api/branches/active")).await;
    assert_eq!(s, StatusCode::OK, "body = {active}");
    assert_eq!(
        active["branch_id"],
        b.to_string(),
        "a client reads which branch the model is on; body = {active}"
    );
    create_side_cylinder(&state).await;
    assert!(
        same_volumes(&live_volumes(&state).await, &[CUBE, SIDE_CYLINDER]),
        "on B: the cube and B's cylinder"
    );

    switch_to(&state, main).await;
    let on_main = live_volumes(&state).await;
    assert!(
        same_volumes(&on_main, &[CUBE]),
        "back on main the live model is main's: the cube alone; got {on_main:?}"
    );
    pulled_small_cube(&state).await;
    assert!(
        same_volumes(&live_volumes(&state).await, &[CUBE, PULLED_SMALL_CUBE]),
        "on main: the cube and the pulled 4-cube"
    );

    let merged = merge_three_way(&state, b).await;
    assert_eq!(
        merged["success"], true,
        "two different parts made on two branches are not a conflict; body = {merged}"
    );
    assert_eq!(merged["conflicts"], json!([]), "body = {merged}");
    let live = live_volumes(&state).await;
    assert!(
        same_volumes(&live, &[CUBE, SIDE_CYLINDER, PULLED_SMALL_CUBE]),
        "after the merge the live model is main's merged history; got {live:?}"
    );
    drop(state);

    assert_active_after_restart(
        &path,
        &[CUBE, SIDE_CYLINDER, PULLED_SMALL_CUBE],
        "cylinder on B, pull on main",
    )
    .await;
}

/// The mirror case: the face op is on the BRANCH. Main allocates a part after
/// the fork, then the merge brings B's pull into main.
///
/// B's pulled 4-cube must replay onto its own top face in main's merged
/// history. Main's cylinder took ids after the fork, so with per-branch
/// counters the merged replay would hand the 4-cube different face numbers
/// from the ones the pull recorded.
#[tokio::test]
async fn a_face_op_made_on_a_branch_replays_onto_the_same_face_after_the_merge() {
    let path = temp_db_path();
    let state = build_state(open_db(&path).await, true).await;
    let main = BranchId::main();

    create_cube(&state, 10.0).await;
    let b = fork_from_main(&state, "pull").await;
    // Main moves on first, so main's cylinder event precedes B's pull in
    // sequence order.
    create_side_cylinder(&state).await;

    switch_to(&state, b).await;
    let on_b = live_volumes(&state).await;
    assert!(
        same_volumes(&on_b, &[CUBE]),
        "B forked before main's cylinder: B's model is the cube alone; got {on_b:?}"
    );
    pulled_small_cube(&state).await;

    switch_to(&state, main).await;
    let merged = merge_three_way(&state, b).await;
    assert_eq!(merged["success"], true, "body = {merged}");
    assert_eq!(merged["conflicts"], json!([]), "body = {merged}");
    let live = live_volumes(&state).await;
    assert!(
        same_volumes(&live, &[CUBE, SIDE_CYLINDER, PULLED_SMALL_CUBE]),
        "main holds its cylinder and B's pulled 4-cube (112, not another face pulled); got {live:?}"
    );
    drop(state);

    assert_active_after_restart(
        &path,
        &[CUBE, SIDE_CYLINDER, PULLED_SMALL_CUBE],
        "pull on B, cylinder on main",
    )
    .await;
}

/// Undo then new work, then switch away and back: the counters never go
/// back. After the undo the live model drops to a shorter prefix; the next
/// part must still take ids no other event of the document has used.
/// Otherwise the undone step, which stays in history (redo), would share
/// its ids with the new part, and a branch made from before the undo would
/// replay onto the new part.
#[tokio::test]
async fn ids_are_never_reused_after_an_undo() {
    let state = build_state(open_db(&temp_db_path()).await, true).await;
    create_cube(&state, 10.0).await;
    create_side_cylinder(&state).await;
    settle(&state).await;
    let before_undo: Vec<u32> = {
        let model = state.model.read().await;
        model.solids.iter().map(|(id, _)| id).collect()
    };

    let session = crate::handlers::timeline::live_session_id(&BranchId::main());
    let (s, body) = dispatch(
        &state,
        post(
            "/api/timeline/undo",
            json!({ "session_id": session.to_string() }),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "undo must answer; body = {body}");
    assert_ne!(body["success"], false, "undo must apply; body = {body}");
    assert!(
        same_volumes(&live_volumes(&state).await, &[CUBE]),
        "undo drops the cylinder"
    );

    create_cube(&state, 4.0).await;
    settle(&state).await;
    let model = state.model.read().await;
    let newest = model
        .solids
        .iter()
        .map(|(id, _)| id)
        .max()
        .unwrap_or_default();
    assert!(
        !before_undo.contains(&newest),
        "the part made after the undo takes a fresh id, not the undone cylinder's ({newest} in {before_undo:?})"
    );
}
