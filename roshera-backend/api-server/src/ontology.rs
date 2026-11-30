//! The ontology, read from the Omnigraph sidecar over its HTTP contract.
//!
//! Spec 2026-11-30 drawing-agent-toolkit, sections 3 and 4b. The ontology
//! graph (`api-server/ontology/`: schema `roshera.pg`, stored queries
//! `queries/ontology.gq`, seed `seed.jsonl`) is served by `omnigraph-server`
//! on 127.0.0.1, started by `roshera-backend/scripts/ontology.ps1`. It is a
//! sidecar, not a crate: Lance/Arrow would slow every workspace build.
//!
//! Routes:
//!
//! - `GET /api/ontology/resolve?word=&domain=` -- what a word means in a
//!   domain: the one tool a bare verb is there, the concepts the word names
//!   and the tools acting on them; no domain lists every sense.
//! - `GET /api/ontology/issue-fix?kind=` -- what a layout issue kind means and
//!   the tools that fix it.
//! - `GET /api/ontology/explain?concept=` -- a concept: its summary, what it
//!   has, measures and affects, what has or measures it, the tools acting on
//!   it and the standards rules constraining it.
//!
//! Every answer comes from the graph's STORED queries (parameters only, never
//! query source), under the sidecar's own policy (`ontology/graph.policy.yaml`,
//! actor `act-roshera-api`). When the sidecar does not answer, the route
//! refuses typed ([`ErrorCode::OntologyUnavailable`], naming the URL it
//! asked) -- there is no fallback answer.
//!
//! Configuration (read per call, so a sidecar started after the server is
//! found): `ROSHERA_OMNIGRAPH_URL` (default [`DEFAULT_URL`]),
//! `ROSHERA_OMNIGRAPH_TOKEN`, else the token file the start script writes
//! (`ROSHERA_OMNIGRAPH_TOKEN_FILE`, default
//! `%LOCALAPPDATA%\Roshera\ontology\api-server.token`).

use std::sync::OnceLock;
use std::time::Duration;

use axum::extract::Query;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::error_catalog::{ApiError, ErrorCode};

/// Where the sidecar listens unless `ROSHERA_OMNIGRAPH_URL` says otherwise
/// (the start script's default port).
pub const DEFAULT_URL: &str = "http://127.0.0.1:8790";
/// The graph id in `ontology/cluster.yaml`.
pub const GRAPH: &str = "roshera";
/// The Omnigraph HTTP contract every graph request names.
pub const HTTP_API: &str = "0.14";
/// The domains a word can be read in: the benches.
pub const DOMAINS: &[&str] = &[
    "core", "sketch", "assembly", "drawing", "analysis", "simulate", "labels", "timeline", "meta",
];

/// Where to ask and with what credential.
#[derive(Debug, Clone)]
pub struct SidecarConfig {
    pub url: String,
    pub token: Option<String>,
}

impl SidecarConfig {
    /// From the environment (see the module doc).
    pub fn from_env() -> Self {
        Self::from_env_with(|k| std::env::var(k).ok())
    }

    /// Environment-getter seam: tests resolve a configuration without
    /// touching the process environment.
    pub fn from_env_with<F: Fn(&str) -> Option<String>>(get: F) -> Self {
        let url = get("ROSHERA_OMNIGRAPH_URL")
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| DEFAULT_URL.to_string());
        let token = get("ROSHERA_OMNIGRAPH_TOKEN")
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                let file = get("ROSHERA_OMNIGRAPH_TOKEN_FILE").or_else(|| {
                    get("LOCALAPPDATA").map(|d| format!("{d}\\Roshera\\ontology\\api-server.token"))
                })?;
                std::fs::read_to_string(file)
                    .ok()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
            });
        SidecarConfig { url, token }
    }
}

fn client() -> Result<&'static reqwest::Client, ApiError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| {
            ApiError::new(
                ErrorCode::OntologyUnavailable,
                format!("the ontology client could not be built: {e}"),
            )
        })
}

fn unavailable(cfg: &SidecarConfig, what: String) -> ApiError {
    ApiError::new(
        ErrorCode::OntologyUnavailable,
        format!("ontology server not answering at {}: {what}", cfg.url),
    )
    .with_hint(
        "Start it: powershell -File roshera-backend/scripts/ontology.ps1 \
         (or point ROSHERA_OMNIGRAPH_URL at where it runs).",
    )
    .with_details(json!({ "gate": "ontology_sidecar", "url": cfg.url, "graph": GRAPH }))
}

/// Run one stored query and return its rows. Any failure -- unreachable,
/// a refusal, an answer without rows -- is a typed refusal.
pub async fn stored_query(
    cfg: &SidecarConfig,
    name: &str,
    params: Value,
) -> Result<Vec<Map<String, Value>>, ApiError> {
    let url = format!("{}/graphs/{GRAPH}/queries/{name}", cfg.url);
    let mut req = client()?
        .post(&url)
        .header("Omnigraph-Http-Api", HTTP_API)
        .json(&json!({ "params": params }));
    if let Some(t) = &cfg.token {
        req = req.bearer_auth(t);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| unavailable(cfg, format!("query {name}: {e}")))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| unavailable(cfg, format!("query {name}: the answer is not JSON ({e})")))?;
    if !status.is_success() {
        let code = body
            .get("code")
            .or_else(|| body.get("error"))
            .cloned()
            .unwrap_or(Value::Null);
        return Err(unavailable(
            cfg,
            format!("query {name} was refused with HTTP {status}: {code}"),
        )
        .with_details(json!({
            "gate": "ontology_sidecar",
            "url": cfg.url,
            "query": name,
            "status": status.as_u16(),
            "answer": body,
        })));
    }
    let rows = body.get("rows").and_then(Value::as_array).ok_or_else(|| {
        unavailable(
            cfg,
            format!("query {name}: the answer carries no rows (HTTP contract {HTTP_API} expected)"),
        )
    })?;
    Ok(rows.iter().filter_map(|r| r.as_object().cloned()).collect())
}

fn text(row: &Map<String, Value>, key: &str) -> Value {
    row.get(key).cloned().unwrap_or(Value::Null)
}

fn invalid(message: String, parameter: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidParameter, message)
        .with_details(json!({ "parameter": parameter }))
}

/// A single word: letters, digits, `-` and `_`, at most 64 characters.
fn checked_word(raw: &str, parameter: &str) -> Result<String, ApiError> {
    let w = raw.trim();
    if w.is_empty()
        || w.chars().count() > 64
        || !w
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return Err(invalid(
            format!("{parameter} must be one word (letters, digits, '-', '_'; at most 64)"),
            parameter,
        ));
    }
    Ok(w.to_string())
}

/// Query of `GET /api/ontology/resolve`.
#[derive(Debug, Deserialize)]
pub struct ResolveQuery {
    pub word: String,
    #[serde(default)]
    pub domain: Option<String>,
}

/// `GET /api/ontology/resolve?word=&domain=`. See the module doc.
pub async fn resolve(Query(q): Query<ResolveQuery>) -> Result<Json<Value>, ApiError> {
    let cfg = SidecarConfig::from_env();
    let word = checked_word(&q.word, "word")?.to_lowercase();
    let Some(domain) = q.domain.as_deref().map(str::trim).filter(|d| !d.is_empty()) else {
        let senses = stored_query(&cfg, "senses", json!({ "word": word })).await?;
        return Ok(Json(json!({
            "word": word,
            "domain": null,
            "senses": senses.iter().map(|r| json!({
                "domain": text(r, "domain"),
                "key": text(r, "key"),
                "source": text(r, "source"),
            })).collect::<Vec<_>>(),
            "known": !senses.is_empty(),
            "source": { "ontology": cfg.url, "graph": GRAPH },
        })));
    };
    if !DOMAINS.contains(&domain) {
        return Err(invalid(
            format!("domain '{domain}' is not one of {}", DOMAINS.join(", ")),
            "domain",
        ));
    }
    let params = json!({ "word": word, "domain": domain });
    let verb = stored_query(&cfg, "resolve_verb", params.clone()).await?;
    let concepts = stored_query(&cfg, "word_concepts", params.clone()).await?;
    let tools = stored_query(&cfg, "word_tools", params).await?;
    let concepts: Vec<Value> = concepts
        .iter()
        .map(|c| {
            let name = text(c, "concept");
            json!({
                "concept": name,
                "summary": text(c, "summary"),
                "tools": tools
                    .iter()
                    .filter(|t| t.get("concept") == Some(&name))
                    .map(|t| json!({
                        "tool": text(t, "tool"),
                        "bench": text(t, "bench"),
                        "effects": text(t, "effects"),
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let verb = verb.first().map(|v| {
        json!({ "tool": text(v, "tool"), "bench": text(v, "bench"), "effects": text(v, "effects") })
    });
    let known = verb.is_some() || !concepts.is_empty();
    Ok(Json(json!({
        "word": word,
        "domain": domain,
        "verb": verb,
        "concepts": concepts,
        "known": known,
        "note": if known {
            Value::Null
        } else {
            json!(format!("'{word}' has no meaning in {domain} in the ontology"))
        },
        "source": { "ontology": cfg.url, "graph": GRAPH },
    })))
}

/// Query of `GET /api/ontology/issue-fix`.
#[derive(Debug, Deserialize)]
pub struct IssueFixQuery {
    pub kind: String,
}

/// `GET /api/ontology/issue-fix?kind=`. An unknown kind is refused (the
/// layout check never reports it); a known kind no tool fixes says so.
pub async fn issue_fix(Query(q): Query<IssueFixQuery>) -> Result<Json<Value>, ApiError> {
    let cfg = SidecarConfig::from_env();
    let kind = checked_word(&q.kind, "kind")?;
    let params = json!({ "kind": kind });
    let known = stored_query(&cfg, "issue_kind", params.clone()).await?;
    let Some(issue) = known.first() else {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'{kind}' is not an issue kind the layout check reports"),
        )
        .with_details(json!({ "parameter": "kind", "gate": "ontology_unknown_issue_kind" }))
        .with_hint(
            "The kinds are drawing/verify.rs DrawingIssueKind, snake_case (view_overlap, ...).",
        ));
    };
    let fixers = stored_query(&cfg, "issue_fixers", params).await?;
    Ok(Json(json!({
        "kind": kind,
        "summary": text(issue, "summary"),
        "fixed_by": fixers.iter().map(|t| json!({
            "tool": text(t, "tool"),
            "bench": text(t, "bench"),
            "effects": text(t, "effects"),
        })).collect::<Vec<_>>(),
        "verdict": if fixers.is_empty() { "no_tool_fixes_this" } else { "fixable" },
        "source": { "ontology": cfg.url, "graph": GRAPH },
    })))
}

/// Query of `GET /api/ontology/explain`.
#[derive(Debug, Deserialize)]
pub struct ExplainQuery {
    pub concept: String,
}

/// `GET /api/ontology/explain?concept=`. An unknown concept is refused.
pub async fn explain(Query(q): Query<ExplainQuery>) -> Result<Json<Value>, ApiError> {
    let cfg = SidecarConfig::from_env();
    let name = checked_word(&q.concept, "concept")?;
    let params = json!({ "name": name });
    let found = stored_query(&cfg, "concept", params.clone()).await?;
    let Some(concept) = found.first() else {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'{name}' is not a concept in the ontology"),
        )
        .with_details(json!({ "parameter": "concept", "gate": "ontology_unknown_concept" })));
    };
    let out = stored_query(&cfg, "concept_out", params.clone()).await?;
    let inward = stored_query(&cfg, "concept_in", params.clone()).await?;
    let tools = stored_query(&cfg, "concept_tools", params.clone()).await?;
    let rules = stored_query(&cfg, "concept_rules", params).await?;
    let relation = |r: &Map<String, Value>| json!({ "relation": text(r, "relation"), "concept": text(r, "concept") });
    Ok(Json(json!({
        "concept": text(concept, "concept"),
        "summary": text(concept, "summary"),
        "relates_to": out.iter().map(relation).collect::<Vec<_>>(),
        "related_from": inward.iter().map(relation).collect::<Vec<_>>(),
        "tools": tools.iter().map(|t| json!({
            "tool": text(t, "tool"),
            "bench": text(t, "bench"),
            "effects": text(t, "effects"),
        })).collect::<Vec<_>>(),
        "standards": rules.iter().map(|r| json!({
            "rule": text(r, "rule"),
            "clause": text(r, "clause"),
            "summary": text(r, "summary"),
        })).collect::<Vec<_>>(),
        "source": { "ontology": cfg.url, "graph": GRAPH },
    })))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// The configuration reads the URL and token from the environment seam,
    /// defaulting the URL; a blank token is no token.
    #[test]
    fn sidecar_config_reads_url_and_token() {
        let cfg = SidecarConfig::from_env_with(|k| match k {
            "ROSHERA_OMNIGRAPH_URL" => Some("http://127.0.0.1:9999/".to_string()),
            "ROSHERA_OMNIGRAPH_TOKEN" => Some("  ".to_string()),
            "ROSHERA_OMNIGRAPH_TOKEN_FILE" => Some("Z:\\no\\such\\file".to_string()),
            _ => None,
        });
        assert_eq!(cfg.url, "http://127.0.0.1:9999");
        assert_eq!(cfg.token, None);
        let cfg = SidecarConfig::from_env_with(|k| match k {
            "ROSHERA_OMNIGRAPH_TOKEN" => Some("secret".to_string()),
            _ => None,
        });
        assert_eq!(cfg.url, DEFAULT_URL);
        assert_eq!(cfg.token.as_deref(), Some("secret"));
    }

    /// Nothing listens: the call is a typed `ontology_unavailable` refusal
    /// naming the URL, never an empty answer. Mutation: map the transport
    /// error to `Ok(vec![])` -> RED.
    #[tokio::test]
    async fn a_sidecar_that_does_not_answer_is_a_typed_refusal_naming_the_url() {
        // Port 9 (discard) on loopback: nothing serves HTTP there.
        let cfg = SidecarConfig {
            url: "http://127.0.0.1:9".to_string(),
            token: None,
        };
        let err = stored_query(&cfg, "senses", json!({ "word": "datum" }))
            .await
            .expect_err("no sidecar, no rows");
        assert_eq!(err.code, ErrorCode::OntologyUnavailable);
        assert!(err.error.contains("http://127.0.0.1:9"), "{}", err.error);
        assert_eq!(
            err.details.as_ref().and_then(|d| d["url"].as_str()),
            Some("http://127.0.0.1:9")
        );
    }

    /// A one-shot HTTP server on loopback answering every request with
    /// `status` and `body` exactly as omnigraph-server sent them; returns
    /// its URL and the request it received.
    async fn replay_server(
        status: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let served = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            // Read the head and the (small) JSON body the client sends.
            loop {
                let n = sock.read(&mut buf).await.expect("read");
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let length = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if got.len() >= head_end + 4 + length || n == 0 {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nomnigraph-http-api: 0.14\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).await.expect("write");
            String::from_utf8_lossy(&got).to_string()
        });
        (url, served)
    }

    /// The parser against omnigraph-server 0.16.0's REAL answers, captured
    /// 2026-11-30 from the sidecar on the local S3 store (`curl` of
    /// `POST /graphs/roshera/queries/{concept_rules,resolve_verb}`, HTTP
    /// contract 0.14): `rows` is an array of objects keyed by the stored
    /// query's `return` aliases, and a clause keeps its section sign.
    /// The client sends the contract header, the bearer token and only the
    /// parameters. Mutation: read `row_count` / `columns` positions instead
    /// of the keyed `rows` -> RED.
    #[tokio::test]
    async fn the_client_reads_a_real_omnigraph_answer() {
        const CONCEPT_RULES: &str = r#"{"query_name":"concept_rules","target":{"branch":"main","snapshot":null},"row_count":1,"columns":["rule","clause","summary"],"rows":[{"rule":"std.iso129_1.dimension_once","clause":"ISO 129-1 §5.1","summary":"A change may not state again a dimension the sheet already states."}],"graph_commit_id":"hb1.01M8NXN97J361B9R8BWX4748Q2.1.01M8NXN97J361B9R8BWX4748Q2"}"#;
        let (url, served) = replay_server("200 OK", CONCEPT_RULES).await;
        let cfg = SidecarConfig {
            url,
            token: Some("t0ken".to_string()),
        };
        let rows = stored_query(&cfg, "concept_rules", json!({ "name": "Dimension" }))
            .await
            .expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["rule"], "std.iso129_1.dimension_once");
        assert_eq!(rows[0]["clause"], "ISO 129-1 §5.1");
        let sent = served.await.expect("served");
        assert!(
            sent.starts_with("POST /graphs/roshera/queries/concept_rules "),
            "{sent}"
        );
        let lower = sent.to_ascii_lowercase();
        assert!(lower.contains("omnigraph-http-api: 0.14"), "{sent}");
        assert!(lower.contains("authorization: bearer t0ken"), "{sent}");
        assert!(
            sent.ends_with(r#"{"params":{"name":"Dimension"}}"#),
            "{sent}"
        );

        // No row: an empty answer, not a refusal.
        const NONE: &str = r#"{"query_name":"resolve_verb","target":{"branch":"main","snapshot":null},"row_count":0,"columns":["tool","bench","effects"],"rows":[],"graph_commit_id":"hb1.01M8NXN97J361B9R8BWX4748Q2.1.01M8NXN97J361B9R8BWX4748Q2"}"#;
        let (url, _) = replay_server("200 OK", NONE).await;
        let cfg = SidecarConfig { url, token: None };
        let rows = stored_query(
            &cfg,
            "resolve_verb",
            json!({ "word": "zzz", "domain": "drawing" }),
        )
        .await
        .expect("no rows is an answer");
        assert!(rows.is_empty());

        // Its refusal, as it words it: typed, naming the query and the code.
        const MISSING: &str = r#"{"error":"stored query not found","code":"not_found","disposition":{"effects":"none","action":"fix"}}"#;
        let (url, _) = replay_server("404 Not Found", MISSING).await;
        let cfg = SidecarConfig { url, token: None };
        let err = stored_query(&cfg, "no_such_query", json!({}))
            .await
            .expect_err("refused");
        assert_eq!(err.code, ErrorCode::OntologyUnavailable);
        assert!(err.error.contains("not_found"), "{}", err.error);
    }

    #[test]
    fn a_word_is_one_word() {
        assert!(checked_word("datum", "word").is_ok());
        assert!(checked_word("near-miss", "word").is_ok());
        assert!(checked_word("", "word").is_err());
        assert!(checked_word("two words", "word").is_err());
        assert!(checked_word("x\"}", "word").is_err());
    }
}
