//! A sheet's composition for the agent, and what every change did to it.
//!
//! Drawing tools slice 1 (vault spec `2026-12-03-drawing-tools-complete.md`,
//! H2-H6 and "honest feedback on every mutating call"):
//!
//! | route | answers |
//! |---|---|
//! | `GET /api/drawings/{id}/layout-summary` | the paper, scales, fill, each view's box / centre / bands, the free regions, placed and unplaced dimensions |
//! | `GET /api/drawings/{id}/issues` | every finding of the space map and every issue of the quality check, each with a stable id, where it is, what it names, and the tools that fix its kind |
//! | `GET /api/drawings/{id}/score` | the composition numbers the kernel measures, each with its definition |
//!
//! Three routes, one kernel reading: each calls
//! [`geometry_engine::drawing::composition`], which lays the sheet out once,
//! maps its spaces once and runs the quality check once, then serializes the
//! part asked for -- so an agent reading the summary pays for the summary's
//! bytes, not the issues', and the three can never disagree. None of them
//! needs the part: they are pure readings of the stored sheet.
//!
//! [`change_report`] is the delta every mutating drawing route answers with:
//! the certificate before -> after (sound, complete, counts), the dimensions
//! newly left off, the issues added and removed by id, and every score number
//! before -> after; and a top-level `warning` when the change made a complete
//! sheet incomplete or a sound one unsound.
//!
//! The tools that fix an issue's kind are read from the drawing ontology
//! (`ontology/drawing_ontology.jsonl`) -- the same rows the Omnigraph seed is
//! generated from (`ontology/gen_seed.mjs`) -- so `drawing_issues` and
//! `ontology_issue_fix` cannot name different tools for one kind.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use axum::{
    extract::{Path, State},
    response::Json,
};
use serde_json::{json, Value};
use uuid::Uuid;

use geometry_engine::drawing::{
    composition, composition_delta, Composition, Drawing, Issue, SheetReadbackCertificate,
    SCORE_DEFINITIONS,
};

use crate::error_catalog::{ApiError, ErrorCode};
use crate::policy::sheet::{feedback, newly_unplaced, SheetReading};
use crate::AppState;

/// The drawing ontology, compiled in: the one statement of which tools fix
/// which issue kind.
const DRAWING_ONTOLOGY: &str = include_str!("../ontology/drawing_ontology.jsonl");

/// How many added issues a delta details (every one is counted).
const DELTA_ISSUES_DETAILED: usize = 10;

/// Issue kind -> the tools that fix it, from the ontology's `issue` rows.
fn parse_fixers(text: &str) -> BTreeMap<String, Vec<String>> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|row| {
            let kind = row.get("issue")?.as_str()?.to_string();
            let tools = row
                .get("fixed_by")?
                .as_array()?
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            Some((kind, tools))
        })
        .collect()
}

fn fixers() -> &'static BTreeMap<String, Vec<String>> {
    static FIXERS: OnceLock<BTreeMap<String, Vec<String>>> = OnceLock::new();
    FIXERS.get_or_init(|| parse_fixers(DRAWING_ONTOLOGY))
}

/// The tools that fix issues of `kind` (none when the ontology names none or
/// does not know the kind): what the guidance rulebook's next calls read.
pub(crate) fn fix_tools_of(kind: &str) -> Vec<String> {
    fixers().get(kind).cloned().unwrap_or_default()
}

/// The tools that fix issues of `kind`: `[]` when the ontology says no tool
/// does, `null` when it does not know the kind (never a guess).
fn fix_of(kind: &str) -> Value {
    match fixers().get(kind) {
        Some(tools) => json!(tools),
        None => Value::Null,
    }
}

/// An issue as the agent reads it: the kernel's issue and its `fix`.
fn issue_json(i: &Issue) -> Value {
    let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("fix".to_string(), fix_of(&i.kind));
    }
    v
}

fn drawing_not_found(id: Uuid) -> ApiError {
    ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
        .with_hint("List the sheets with GET /api/drawings.")
}

/// The composition of `drawings` (each read once), off the async workers.
async fn compositions(drawings: Vec<Drawing>) -> Result<Vec<Composition>, ApiError> {
    tokio::task::spawn_blocking(move || drawings.iter().map(composition).collect())
        .await
        .map_err(|_| ApiError::new(ErrorCode::KernelError, "the sheet composition task failed"))
}

/// The registered sheet's composition.
async fn composition_of_sheet(state: &AppState, id: Uuid) -> Result<Composition, ApiError> {
    let handle = state
        .drawings
        .get(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let drawing = handle.read().await.clone();
    compositions(vec![drawing])
        .await?
        .pop()
        .ok_or_else(|| ApiError::new(ErrorCode::KernelError, "no composition was computed"))
}

/// `GET /api/drawings/{id}/layout-summary` -- where everything is on the
/// sheet, in under 2,000 tokens: the paper, scales, fill (the quality check's
/// `sheet_utilization`), each view's cell, geometry box, centre and
/// dimension bands, the five largest free regions, and how many dimensions
/// the layout draws and does not.
pub async fn layout_summary(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let c = composition_of_sheet(&state, id).await?;
    let mut v = serde_json::to_value(&c.summary)
        .map_err(|e| ApiError::new(ErrorCode::KernelError, e.to_string()))?;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("drawing_id".to_string(), json!(id));
        obj.insert(
            "units".to_string(),
            json!("paper mm, origin top-left, y down; boxes [x0, y0, x1, y1]"),
        );
    }
    Ok(Json(v))
}

/// `GET /api/drawings/{id}/issues` -- every finding of the space map (worst
/// first) and every issue of the quality check (errors first), each with its
/// id, kind, where it is, the elements it names and the tools that fix its
/// kind.
pub async fn issues(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let c = composition_of_sheet(&state, id).await?;
    let errors = c
        .issues
        .iter()
        .filter(|i| i.severity == geometry_engine::drawing::Severity::Error)
        .count();
    Ok(Json(json!({
        "drawing_id": id,
        "count": c.issues.len(),
        "errors": errors,
        "warnings": c.issues.len() - errors,
        "issues": c.issues.iter().map(issue_json).collect::<Vec<_>>(),
    })))
}

/// `GET /api/drawings/{id}/score` -- the composition numbers the kernel
/// measures, each with its definition. There is no overall score: nothing
/// measures one.
pub async fn score(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let c = composition_of_sheet(&state, id).await?;
    let definitions: serde_json::Map<String, Value> = SCORE_DEFINITIONS
        .iter()
        .map(|(name, def)| (name.to_string(), json!(def)))
        .collect();
    Ok(Json(json!({
        "drawing_id": id,
        "score": c.score,
        "definitions": definitions,
    })))
}

// ── What a change did ───────────────────────────────────────────────────────

/// The sheet's certificate on either side of a change, against its owner's
/// model -- or why it could not be read.
pub(crate) enum Certificates {
    Read {
        before: Box<SheetReadbackCertificate>,
        after: Box<SheetReadbackCertificate>,
    },
    Unavailable(String),
}

impl Certificates {
    pub(crate) fn read(before: SheetReadbackCertificate, after: SheetReadbackCertificate) -> Self {
        Certificates::Read {
            before: Box::new(before),
            after: Box::new(after),
        }
    }
}

/// What a change did to a sheet: the `delta` a mutating route answers with,
/// its top-level `warning`, and the `next` calls the rulebook ranks.
pub(crate) struct ChangeReport {
    pub delta: Value,
    pub warning: Option<String>,
    pub next: Value,
}

impl ChangeReport {
    /// A delta that could not be measured, saying why: never a guessed
    /// "nothing changed".
    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        ChangeReport {
            delta: json!({ "unavailable": true, "reason": reason.into() }),
            warning: None,
            next: json!([]),
        }
    }

    /// Put `delta`, `warning` and `next` on a route's JSON answer.
    pub(crate) fn attach(self, answer: &mut Value) {
        if let Some(obj) = answer.as_object_mut() {
            obj.insert("delta".to_string(), self.delta);
            obj.insert(
                "warning".to_string(),
                self.warning.map(Value::String).unwrap_or(Value::Null),
            );
            obj.insert("next".to_string(), self.next);
        }
    }
}

fn pair<T: serde::Serialize>(before: T, after: T) -> Value {
    json!([before, after])
}

/// `{name: [before, after]}` over two serialized objects' fields.
fn paired_fields(before: &Value, after: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let (Some(b), Some(a)) = (before.as_object(), after.as_object()) {
        for (k, bv) in b {
            out.insert(
                k.clone(),
                json!([bv, a.get(k).cloned().unwrap_or(Value::Null)]),
            );
        }
    }
    Value::Object(out)
}

/// What the change from `before` to `after` did to the sheet: the
/// certificate before -> after (when it could be read), the dimensions newly
/// left off by id, the issues added (detailed, then counted) and removed (by
/// id), and every composition number before -> after. `warning` says, in
/// capitals, when a complete sheet became incomplete or a sound one unsound.
///
/// Infallible by design: it runs after a change is committed, so a reading
/// that fails is reported in the delta (`composition_unavailable`), never as
/// an error that would make the committed change look refused.
///
/// `rules` is what the edit did to the rule verdicts
/// ([`crate::guidance::routes::rule_readings_of`]): the delta's `rules`
/// (opened, closed, regraded), the answer's `next` calls, and a warning when
/// a rule escalated to ask or stop. Its compositions are reused, so the
/// sheet is read once.
pub(crate) async fn change_report(
    rules: crate::guidance::routes::RuleReadings,
    before: Drawing,
    after: Drawing,
    certificates: Certificates,
) -> ChangeReport {
    let (rules_block, next, rules_warning) = crate::guidance::routes::rules_delta(&rules);
    let read_once = match rules {
        crate::guidance::routes::RuleReadings::Read {
            compositions: Some(c),
            ..
        } => {
            let (cb, ca) = *c;
            Ok(vec![cb, ca])
        }
        _ => compositions(vec![before, after]).await,
    };
    let mut delta = serde_json::Map::new();
    delta.insert("rules".to_string(), rules_block);
    match read_once {
        Ok(mut read) => match (read.pop(), read.pop()) {
            (Some(after_c), Some(before_c)) => {
                let d = composition_delta(&before_c, &after_c);
                delta.insert(
                    "issues_added".to_string(),
                    json!(d
                        .issues_added
                        .iter()
                        .take(DELTA_ISSUES_DETAILED)
                        .map(|i| json!({
                            "id": i.id,
                            "kind": i.kind,
                            "severity": i.severity,
                            "space": i.space,
                            "message": i.message,
                            "fix": fix_of(&i.kind),
                        }))
                        .collect::<Vec<_>>()),
                );
                delta.insert(
                    "issues_added_count".to_string(),
                    json!(d.issues_added.len()),
                );
                delta.insert("issues_removed".to_string(), json!(d.issues_removed));
                delta.insert("score".to_string(), json!(d.score));
            }
            _ => {
                delta.insert(
                    "composition_unavailable".to_string(),
                    json!("no composition was computed"),
                );
            }
        },
        Err(e) => {
            delta.insert("composition_unavailable".to_string(), json!(e.error));
        }
    }
    let mut delta = Value::Object(delta);
    let mut warning = None;
    match certificates {
        Certificates::Read { before, after } => {
            let rb = SheetReading::of(&before);
            let ra = SheetReading::of(&after);
            let unplaced: Vec<Value> = newly_unplaced(&rb, &ra)
                .into_iter()
                .map(|mut u| {
                    let id = u["key"].as_str().map(str::to_string).unwrap_or_else(|| {
                        format!(
                            "{}|{}|{}",
                            u["view"].as_str().unwrap_or(""),
                            u["kind"].as_str().unwrap_or(""),
                            u["label"].as_str().unwrap_or("")
                        )
                    });
                    if let Some(obj) = u.as_object_mut() {
                        obj.remove("key");
                        obj.insert("id".to_string(), json!(id));
                    }
                    u
                })
                .collect();
            let completeness_lost = before.complete && !after.complete;
            let soundness_lost = before.sound && !after.sound;
            if completeness_lost || soundness_lost {
                warning = feedback(&rb, &ra)["note"].as_str().map(str::to_string);
            }
            let counts = paired_fields(
                &serde_json::to_value(before.counts).unwrap_or(Value::Null),
                &serde_json::to_value(after.counts).unwrap_or(Value::Null),
            );
            if let Some(obj) = delta.as_object_mut() {
                obj.insert(
                    "certificate".to_string(),
                    json!({
                        "sound": pair(before.sound, after.sound),
                        "complete": pair(before.complete, after.complete),
                        "counts": counts,
                    }),
                );
                obj.insert("completeness_lost".to_string(), json!(completeness_lost));
                obj.insert("soundness_lost".to_string(), json!(soundness_lost));
                obj.insert("newly_unplaced".to_string(), json!(unplaced));
            }
        }
        Certificates::Unavailable(reason) => {
            if let Some(obj) = delta.as_object_mut() {
                obj.insert("certificate".to_string(), Value::Null);
                obj.insert("certificate_unavailable".to_string(), json!(reason));
                obj.insert("completeness_lost".to_string(), Value::Null);
                obj.insert("soundness_lost".to_string(), Value::Null);
                obj.insert("newly_unplaced".to_string(), Value::Null);
            }
        }
    }
    let warning = match (warning, rules_warning) {
        (Some(w), Some(r)) => Some(format!("{w} {r}")),
        (w, r) => w.or(r),
    };
    ChangeReport {
        delta,
        warning,
        next,
    }
}

/// What a change to sheet `id` did, with the rule readings of both sides:
/// the one way a mutating route reports its change, so none can answer
/// without the rulebook's verdicts and next calls.
pub(crate) async fn report_change(
    state: &AppState,
    id: Uuid,
    before: Drawing,
    after: Drawing,
    certificates: Certificates,
) -> ChangeReport {
    change_report(
        crate::guidance::routes::rule_readings_of(state, id, &before, &after, &certificates).await,
        before,
        after,
        certificates,
    )
    .await
}

/// The certificates of `before` and `after` against the drawing's owner
/// model, for a route that does not certify its change itself (rename, the
/// title block): unavailable, with the reason, when the owner does not
/// resolve or a certification fails -- the change itself is not refused for
/// it.
pub(crate) async fn certificates_of(
    state: &AppState,
    id: Uuid,
    before: &Drawing,
    after: &Drawing,
) -> Certificates {
    let Some((owner, _)) = state.drawings.get_with_owner(&id) else {
        return Certificates::Unavailable(format!("drawing {id} is no longer registered"));
    };
    let Some(model) = crate::drawing_mgr::resolve_owner_model(state, &owner).await else {
        return Certificates::Unavailable(format!(
            "the model that owns drawing {id} is not loaded, so its certificate cannot be re-measured"
        ));
    };
    let cb = crate::drawing_mgr::certify_off_lock(model.clone(), before.clone()).await;
    let ca = crate::drawing_mgr::certify_off_lock(model, after.clone()).await;
    match (cb, ca) {
        (Ok(cb), Ok(ca)) => Certificates::read(cb, ca),
        (Err(e), _) | (_, Err(e)) => Certificates::Unavailable(e.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every issue kind the kernel can report has a row in the drawing
    /// ontology (its `fix` is never an unknown `null`), and every tool a row
    /// names is in the backend's tool table. The ontology is the one place
    /// the issue -> tool map lives; this pins that it covers the kernel.
    ///
    /// Mutation: delete the `lane_pitch` row from drawing_ontology.jsonl ->
    /// RED (kind without a row).
    #[tokio::test]
    async fn every_kernel_issue_kind_has_its_fixing_tools_in_the_ontology() {
        let fixers = parse_fixers(DRAWING_ONTOLOGY);
        let missing: Vec<String> = geometry_engine::drawing::issue_kinds()
            .into_iter()
            .filter(|k| !fixers.contains_key(k))
            .collect();
        assert!(
            missing.is_empty(),
            "kinds with no ontology row: {missing:?}"
        );
        let registry = crate::agent_registry::tool_registry().await.0;
        let table: std::collections::BTreeSet<&str> = registry["tools"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["name"].as_str()).collect())
            .unwrap_or_default();
        assert!(table.len() > 100, "the served registry: {}", table.len());
        for (kind, tools) in &fixers {
            for t in tools {
                assert!(
                    table.contains(t.as_str()),
                    "{kind} is fixed by {t}, which is not a registered tool"
                );
            }
        }
    }
}
