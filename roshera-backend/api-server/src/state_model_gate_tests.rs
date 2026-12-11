//! PART-SCOPE GATE (A4, 2026-12-06): request handlers resolve the model
//! through `ActiveModel` / `ActiveModelKeyed` (`X-Roshera-Part-Id`), not by
//! reading the legacy singleton `state.model` directly.
//!
//! A handler that reads `state.model` ignores the pinned part: before this
//! round `POST /api/export` (`export_mesh`), `GET /api/frame`,
//! `GET /api/kernel/state` and `GET /api/kernel/solids/{id}/properties`
//! all did, so an agent pinned to part B exported, rendered and measured
//! the legacy document instead. Those four now take `ActiveModel`. Every
//! remaining direct read is listed below with the reason it is the legacy
//! document's model ON PURPOSE; a new one fails this test until it is
//! migrated or justified here.

#![cfg(test)]

use std::collections::BTreeMap;
use std::path::Path;

/// (file under `api-server/src`, number of direct `state.model` reads in
/// its production code, why each is the legacy document model by design).
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "part_mgr.rs",
        2,
        "the ActiveModel / ActiveModelKeyed extractors themselves: the legacy model is the \
         fallback when no X-Roshera-Part-Id header is sent",
    ),
    (
        "documents.rs",
        1,
        "document activation rebuilds the legacy model, which IS the open document",
    ),
    (
        "drawing_mgr.rs",
        1,
        "re-resolving a drawing owned by ModelKey::Legacy to the legacy model",
    ),
    (
        "durability.rs",
        4,
        "boot replay, durability snapshots and the change-ledger rebase of the persisted \
         document — the durable document is the legacy model",
    ),
    (
        "metrics.rs",
        1,
        "process health counters over the document model, not a part request",
    ),
    (
        "main.rs",
        3,
        "broadcast_scene_sync (the viewport's scene IS the legacy document after a replay), \
         the /health probe, and boot wiring of the recorder onto the legacy model",
    ),
    (
        "handlers/timeline.rs",
        5,
        "undo/redo replay, the branch switch's rebuild (`rebuild_live_model_for_branch`: a \
         branch's history is the document's history, so a switch rebuilds the document's \
         model), the evidence pack and the rebuild check (`post_rebuild_check` compares the \
         replay of the recorded history with the live model it describes): the recorded \
         timeline is the legacy document's history, and replay rebuilds that model (per-part \
         timelines are not built — see the N3 report)",
    ),
    (
        "guidance/mod.rs",
        2,
        "#[cfg(test)] hooks (legacy_part_key, cached_legacy_facts), not request handlers",
    ),
    (
        "protocol/message_handlers.rs",
        7,
        "the WebSocket protocol carries no part address: WS geometry, timeline and session \
         commands act on the legacy document the viewport shows",
    ),
];

fn count_reads(src_root: &Path) -> BTreeMap<String, Vec<usize>> {
    let mut found: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut stack = vec![src_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "tests.rs" {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let rel = match path.strip_prefix(src_root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            let lines: Vec<&str> = text.lines().collect();
            let in_test = crate::egress_gate_tests::test_module_lines(&lines);
            for (i, line) in lines.iter().enumerate() {
                if in_test[i] || line.trim_start().starts_with("//") {
                    continue;
                }
                let mut rest = *line;
                while let Some(at) = rest.find("state.model") {
                    let before_ok = at == 0
                        || !rest[..at]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    let after = &rest[at + "state.model".len()..];
                    let after_ok = !after
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if before_ok && after_ok {
                        found.entry(rel.clone()).or_default().push(i + 1);
                    }
                    rest = after;
                }
            }
        }
    }
    found
}

#[test]
fn handlers_resolve_the_pinned_part_not_the_legacy_model() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let found = count_reads(&src);
    let allowed: BTreeMap<&str, usize> = ALLOWED.iter().map(|(f, n, _)| (*f, *n)).collect();

    let mut problems = Vec::new();
    for (file, lines) in &found {
        match allowed.get(file.as_str()) {
            None => problems.push(format!(
                "{file} reads state.model directly at lines {lines:?} — resolve the model with \
                 ActiveModel (part_mgr.rs) so X-Roshera-Part-Id is honoured, or add the file to \
                 ALLOWED with the reason it must be the legacy document"
            )),
            Some(&n) if n != lines.len() => problems.push(format!(
                "{file}: {} direct state.model reads (lines {lines:?}), {n} allowed — a new read \
                 must be migrated or justified; a removed one must lower the count",
                lines.len()
            )),
            Some(_) => {}
        }
    }
    for (file, n, _) in ALLOWED {
        if !found.contains_key(*file) {
            problems.push(format!(
                "{file} is allowed {n} direct reads but has none — delete its ALLOWED entry"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Behaviour, not just source: an agent pinned to its own part sees ITS
/// solid through `GET /api/kernel/state`, and the legacy document stays
/// empty. Before the migration the pinned request read the legacy model
/// and reported zero solids.
#[tokio::test]
async fn kernel_state_reports_the_pinned_part() {
    use crate::durability_boot_tests::{dispatch, post};
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use serde_json::json;

    let state = crate::router_integration_tests::make_test_state().await;
    let (status, body) = dispatch(&state, post("/api/parts", json!({ "name": "pinned" }))).await;
    assert_eq!(status, StatusCode::OK, "create part: {body}");
    let part = body["id"].as_str().unwrap_or_default().to_string();
    let in_part = |method: Method, uri: &str, payload: Option<serde_json::Value>| {
        let b = Request::builder()
            .method(method)
            .uri(uri)
            .header(crate::part_mgr::PART_ID_HEADER, part.as_str());
        match payload {
            Some(p) => b
                .header("content-type", "application/json")
                .body(Body::from(p.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap_or_default()
    };
    let (status, body) = dispatch(
        &state,
        in_part(
            Method::POST,
            "/api/geometry/box",
            Some(json!({ "width": 4.0, "depth": 4.0, "height": 4.0 })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "box in part: {body}");

    let (status, pinned) = dispatch(&state, in_part(Method::GET, "/api/kernel/state", None)).await;
    assert_eq!(status, StatusCode::OK, "pinned kernel state: {pinned}");
    assert_eq!(
        pinned["solids"].as_array().map(Vec::len),
        Some(1),
        "the pinned part's kernel state must show its one box: {pinned}"
    );
    let (status, legacy) = dispatch(
        &state,
        Request::builder()
            .method(Method::GET)
            .uri("/api/kernel/state")
            .body(Body::empty())
            .unwrap_or_default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy kernel state: {legacy}");
    assert_eq!(
        legacy["solids"].as_array().map(Vec::len),
        Some(0),
        "the legacy document holds no solid: {legacy}"
    );
}

/// The four handlers this round migrated stay migrated.
#[test]
fn the_migrated_handlers_take_active_model() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (file, handler) in [
        ("handlers/export.rs", "pub async fn export_mesh("),
        ("frame.rs", "pub async fn get_frame("),
        ("kernel_state.rs", "pub async fn kernel_state("),
        ("kernel_state.rs", "pub async fn solid_properties("),
    ] {
        let text = std::fs::read_to_string(src.join(file)).unwrap_or_default();
        let sig = text
            .split(handler)
            .nth(1)
            .and_then(|rest| rest.split(") ->").next())
            .unwrap_or_default();
        assert!(
            sig.contains("ActiveModel"),
            "{file}::{handler} must resolve its model with ActiveModel (X-Roshera-Part-Id)"
        );
    }
}
