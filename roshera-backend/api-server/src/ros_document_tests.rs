//! A design saved as a native file and opened as a document stands where it
//! stood: what was undone stays undone and can be redone, a merged branch is
//! merged, and the named states are there.

#![cfg(test)]

use crate::durability_boot_tests::{
    branch_history, build_state, create_cube, create_side_cylinder, dispatch, fork_from_main,
    live_volumes, open_db, post, settle, temp_db_path,
};
use crate::AppState;

use axum::http::StatusCode;
use export_engine::formats::ros::{
    export_brep_to_ros, HistData, RosExportOptions, RosExportPayload,
};
use serde_json::json;
use timeline_engine::{Author, BranchId, BranchState};

/// The design in `state` as the export route writes it.
async fn saved(state: &AppState, name: &str) -> std::path::PathBuf {
    let history = HistData::of(&*state.timeline.read().await).expect("history");
    let at = std::env::temp_dir().join(format!("{name}_{}.ros", uuid::Uuid::new_v4()));
    let model = state.model.read().await;
    let payload = RosExportPayload {
        model: &model,
        history: Some(history),
        aipr: None,
    };
    export_brep_to_ros(payload, &at, RosExportOptions::default())
        .await
        .expect("saved");
    at
}

#[tokio::test]
async fn an_opened_file_stands_where_the_design_stood() {
    let main = BranchId::main();
    let was = build_state(open_db(&temp_db_path()).await, true).await;
    create_cube(&was, 10.0).await;
    settle(&was).await;
    let side = fork_from_main(&was, "side").await;
    let ask = |uri: String, what: serde_json::Value| {
        let request = post(&uri, what);
        async {
            let (status, body) = dispatch(&was, request).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    };
    let active = "/api/branches/active".to_string();
    ask(active.clone(), json!({ "branch_id": side.to_string() })).await;
    create_side_cylinder(&was).await;
    settle(&was).await;
    ask(active, json!({ "branch_id": "main" })).await;
    ask(format!("/api/branches/{side}/merge"), json!({})).await;
    create_cube(&was, 20.0).await;
    settle(&was).await;
    let session = crate::handlers::timeline::live_session_id(&main).to_string();
    ask(
        "/api/timeline/undo".to_string(),
        json!({ "session_id": session }),
    )
    .await;
    let (named, head) = {
        let t = was.timeline.read().await;
        t.create_checkpoint(
            "one cube".to_string(),
            "before the big one".to_string(),
            main,
            Author::System,
            vec![],
            true,
        )
        .await
        .expect("named");
        (t.list_checkpoints(), t.applied_head(&main))
    };
    assert!(head.is_some(), "a step is undone");
    let volumes = live_volumes(&was).await;
    assert_eq!(volumes.len(), 2, "a cube and the merged pin: {volumes:?}");

    let file = saved(&was, "stands").await;
    let is = build_state(open_db(&temp_db_path()).await, true).await;
    let (status, body) = dispatch(
        &is,
        post(
            "/api/documents/import_ros",
            json!({ "path": file.to_string_lossy() }),
        ),
    )
    .await;
    let _ = std::fs::remove_file(&file);
    assert_eq!(status, StatusCode::OK, "opened: {body}");
    assert_eq!(body["success"], json!(true), "opened clean: {body}");
    assert_eq!(live_volumes(&is).await, volumes, "the undone cube is back");
    assert_eq!(
        branch_history(&is, main).await,
        branch_history(&was, main).await
    );
    let t = is.timeline.read().await;
    assert_eq!(t.applied_head(&main), head, "where undo left it");
    assert_eq!(
        json!(t.list_checkpoints()),
        json!(named),
        "the named states"
    );
    let state = t.get_branch(&side).expect("side").state;
    assert!(
        matches!(state, BranchState::Merged { into, .. } if into == main),
        "{state:?}"
    );
}
