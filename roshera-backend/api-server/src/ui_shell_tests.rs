//! The built UI served from the server's own origin (`ui_shell`), driven
//! through the real router.
//!
//! The contract: with `ROSHERA_UI_DIST` set, `/` and the UI's files are served
//! without a credential, and every API request is answered exactly as the plain
//! API router answers it (same status), so turning the UI on changes nothing an
//! agent or the MCP sees.

#![cfg(test)]

use crate::build_router;
use crate::router_integration_tests::make_test_state;
use crate::ui_shell::{serve_with_ui, UiDist};

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use std::path::PathBuf;
use tower::ServiceExt;

/// A built-UI folder in the temp dir: `index.html` + one asset. Removed on drop.
struct UiFolder(PathBuf);

impl UiFolder {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("roshera-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("assets")).expect("ui folder");
        std::fs::write(
            root.join("index.html"),
            "<!doctype html><title>roshera-ui-index</title>",
        )
        .expect("index.html");
        std::fs::write(
            root.join("assets").join("app.js"),
            "console.log('roshera-ui-asset');",
        )
        .expect("app.js");
        Self(root)
    }
}

impl Drop for UiFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn send(router: &Router, method: Method, path: &str) -> (StatusCode, String) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router is infallible");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The window opens at `/`: the UI's index page and its assets come back with
/// no credential.
///
/// Mutation: never consult the folder (always hand the request to the API)
/// -> `/` is the API dashboard and the asset is a 401/404 -> RED.
#[tokio::test]
async fn the_ui_and_its_assets_are_served_without_signing_in() {
    let folder = UiFolder::new();
    let ui = UiDist::at(&folder.0).expect("folder has index.html");
    let router = serve_with_ui(build_router(make_test_state().await), &ui);

    let (status, body) = send(&router, Method::GET, "/").await;
    assert_eq!(status, StatusCode::OK, "GET / -> {status}: {body}");
    assert!(body.contains("roshera-ui-index"), "GET / served: {body}");

    let (status, body) = send(&router, Method::GET, "/assets/app.js").await;
    assert_eq!(status, StatusCode::OK, "GET /assets/app.js -> {status}");
    assert!(body.contains("roshera-ui-asset"), "asset served: {body}");
}

/// Turning the UI on changes no API answer: the same statuses as the plain
/// API router for an authenticated route, an unknown API path, health, a
/// POST, and a path that is no UI file.
///
/// Mutation: answer every non-file GET with `index.html` (the usual
/// single-page-app fallback) -> `/no-such-file.js` becomes 200 where the API
/// says 404 -> RED (measured 2026-12-11).
#[tokio::test]
async fn api_answers_are_unchanged_when_the_ui_is_served() {
    let folder = UiFolder::new();
    let ui = UiDist::at(&folder.0).expect("folder has index.html");
    let plain = build_router(make_test_state().await);
    let with_ui = serve_with_ui(build_router(make_test_state().await), &ui);

    for (method, path) in [
        (Method::GET, "/api/ai/status"),
        (Method::GET, "/api/nope"),
        (Method::GET, "/health"),
        (Method::POST, "/api/auth/login"),
        (Method::GET, "/no-such-file.js"),
    ] {
        let (expected, _) = send(&plain, method.clone(), path).await;
        let (got, body) = send(&with_ui, method.clone(), path).await;
        assert_eq!(
            got, expected,
            "{method} {path}: {got} with the UI on, {expected} without ({body})"
        );
    }
}

/// A setting that names a folder with no `index.html` refuses, so a typo stops
/// the boot instead of opening a blank window.
#[test]
fn a_folder_without_an_index_page_is_refused() {
    let empty = std::env::temp_dir().join(format!("roshera-ui-empty-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&empty).expect("empty folder");
    let refused = UiDist::at(&empty);
    let _ = std::fs::remove_dir_all(&empty);
    assert!(refused.is_err(), "a folder with no index.html was accepted");
}
