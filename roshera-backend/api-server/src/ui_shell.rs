//! The installed app's UI, served by this server from the same origin.
//!
//! A desktop install (the Tauri shell) opens its window at this server's own
//! address, so the UI's relative `/api`, `/acp` and `/ws` calls, its CORS
//! origin and its auth headers all work unchanged. Serving is OPT-IN:
//! `ROSHERA_UI_DIST=<folder with index.html>` turns it on. Unset, the router is
//! exactly the API router -- the Vite dev server, the nginx deployment and
//! Docker keep working as before.
//!
//! The API's behaviour does not change when the UI is on. A GET or HEAD that
//! names a file of the built UI (or `/`, its `index.html`) is answered from the
//! folder; every other request -- every `/api`, `/acp` and `/ws` request, any
//! other method, any path with no such file -- goes to the API router
//! untouched, through its own auth, rate limits and 404s. UI files are public
//! (a browser loads them before anyone signs in); they hold no data.

use std::convert::Infallible;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use axum::Router;
use tower::ServiceExt;
use tower_http::services::ServeDir;

/// Environment variable naming the built UI folder (`roshera-app/dist`).
pub(crate) const UI_DIST_ENV: &str = "ROSHERA_UI_DIST";

/// Why a configured UI folder cannot be served.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UiDistError {
    #[error("{env}='{path}' has no index.html -- build roshera-app (dist/) or unset {env}")]
    NoIndex { env: &'static str, path: String },
}

/// A built UI folder that holds an `index.html`.
#[derive(Debug, Clone)]
pub(crate) struct UiDist {
    root: PathBuf,
}

impl UiDist {
    /// The folder at `root`, refused when it has no `index.html` (a typo in
    /// the setting must stop the boot, not serve a blank window).
    pub(crate) fn at(root: impl Into<PathBuf>) -> Result<Self, UiDistError> {
        let root = root.into();
        if !root.join("index.html").is_file() {
            return Err(UiDistError::NoIndex {
                env: UI_DIST_ENV,
                path: root.display().to_string(),
            });
        }
        Ok(Self { root })
    }

    /// The folder named by `ROSHERA_UI_DIST`, or `None` when it is unset or
    /// empty (UI serving off).
    pub(crate) fn from_env() -> Result<Option<Self>, UiDistError> {
        match std::env::var(UI_DIST_ENV) {
            Ok(raw) if !raw.trim().is_empty() => Self::at(raw.trim()).map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

/// Paths that are the server's own surfaces. They never look for a UI file
/// (a fast path; the file lookup would miss them anyway).
fn is_server_path(path: &str) -> bool {
    let under = |prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    under("/api") || under("/acp") || under("/ws") || path == "/health"
}

/// The API router with the built UI served beside it. `api` is the router
/// `build_router` returns, layers and all; it is consulted unchanged for every
/// request the UI folder does not answer.
pub(crate) fn serve_with_ui(api: Router, ui: &UiDist) -> Router {
    let files = ServeDir::new(ui.root());
    Router::new().fallback(move |req: Request| {
        let api = api.clone();
        let files = files.clone();
        async move { ui_or_api(api, files, req).await }
    })
}

async fn ui_or_api(api: Router, files: ServeDir, req: Request) -> Response {
    let reads = req.method() == Method::GET || req.method() == Method::HEAD;
    if reads && !is_server_path(req.uri().path()) {
        // Ask the folder with a bodiless copy (method, URI, headers -- range
        // and caching headers included); the original request, extensions
        // and all, is kept for the API in case the folder has no such file.
        let mut probe = Request::new(Body::empty());
        *probe.method_mut() = req.method().clone();
        *probe.uri_mut() = req.uri().clone();
        *probe.headers_mut() = req.headers().clone();
        let found = files
            .oneshot(probe)
            .await
            .unwrap_or_else(|never: Infallible| match never {});
        if found.status() != StatusCode::NOT_FOUND {
            return found.map(Body::new);
        }
    }
    api.oneshot(req)
        .await
        .unwrap_or_else(|never: Infallible| match never {})
}
