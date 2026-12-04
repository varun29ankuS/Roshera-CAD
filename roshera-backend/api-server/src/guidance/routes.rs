//! The guidance routes (plan Task 6) and the rule readings every sheet edit
//! answers with.
//!
//! | route | answers |
//! |---|---|
//! | `GET /api/guidance/status?part_id=N` or `?drawing_id=UUID` | where the work stands, compactly (at most 4,000 characters): open verdicts by grade, those waiting on the engineer, the top three, the next calls, the sheet's soundness, completeness and fill |
//! | `GET /api/guidance/review?part_id=N` or `?drawing_id=UUID` | every verdict in full, and the next calls |
//! | `POST /api/guidance/decisions` | a stated decision recorded as evidence: what it did to the verdicts, and the next calls |
//!
//! A decision is evidence of the reading, not a design change: it records
//! what the caller said and why (never a fact about the part), so it is not
//! a policy action in phase 1.

use axum::{
    extract::{Query, State},
    response::Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use geometry_engine::drawing::{composition, Composition, Drawing};
use geometry_engine::guidance::{
    escalations, evaluate, next_actions, next_actions_superseding, verdict_delta, Decision,
    DecisionTopic, Grade, IssueRef, NextAction, Verdict, MAX_NEXT,
};

use super::{
    facts_for_part, facts_for_sheet, part_key_of, solid_of_sheet, PROCESS_TAGS, VERDICTS_KIND,
};
use crate::drawing_composition::{fix_tools_of, Certificates};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::part_mgr::{ActiveModelKeyed, ModelKey};
use crate::AppState;

/// The most characters `guidance_status` answers with.
pub(crate) const STATUS_MAX_CHARS: usize = 4_000;
/// How many opened verdicts a sheet edit's delta details (all are counted).
const DELTA_VERDICTS_DETAILED: usize = 10;

/// The rule readings of a sheet on either side of an edit, or why there are
/// none.
pub(crate) enum RuleReadings {
    Read {
        before: Vec<Verdict>,
        after: Vec<Verdict>,
        version: String,
        /// The next calls on the sheet after the edit.
        next: Vec<NextAction>,
        /// Why the verdict change could not be appended to the audit log.
        not_recorded: Option<String>,
        /// The part's own reading was copied (it has been read).
        part_read: bool,
        /// The compositions the readings were made from, before and after:
        /// the change report reuses them rather than reading the sheet twice.
        compositions: Option<Box<(Composition, Composition)>>,
    },
    Unavailable(String),
}

/// A composition's issues as the rulebook reads them, with the tools that
/// fix each kind.
fn issue_refs(c: &Composition) -> Vec<IssueRef> {
    c.issues
        .iter()
        .map(|i| IssueRef::of(i, fix_tools_of(&i.kind)))
        .collect()
}

/// The rule readings of `before` and `after` (sheet `drawing_id`): the
/// drafting and existing packs evaluated on each side's sheet facts, the
/// part's latest reading-pack verdicts copied UNCHANGED into both (a sheet
/// edit cannot change them, and recomputing them is a cost the edit must
/// not pay), and the change appended to the audit log when there is one.
/// A rulebook that does not validate makes every reading unavailable, with
/// the reason; the edit still stands.
pub(crate) async fn rule_readings_of(
    state: &AppState,
    drawing_id: Uuid,
    before: &Drawing,
    after: &Drawing,
    certificates: &Certificates,
) -> RuleReadings {
    let book = match state.guidance.book() {
        Ok(b) => b,
        Err(e) => return RuleReadings::Unavailable(e),
    };
    let pair = vec![before.clone(), after.clone()];
    let comps =
        tokio::task::spawn_blocking(move || pair.iter().map(composition).collect::<Vec<_>>()).await;
    let (cb, ca) = match comps {
        Ok(mut v) if v.len() == 2 => {
            let ca = v.pop();
            let cb = v.pop();
            match (cb, ca) {
                (Some(cb), Some(ca)) => (cb, ca),
                _ => return RuleReadings::Unavailable("the sheet composition was not read".into()),
            }
        }
        _ => return RuleReadings::Unavailable("the sheet composition task failed".into()),
    };
    let (cert_b, cert_a) = match certificates {
        Certificates::Read { before, after } => (Some(&**before), Some(&**after)),
        Certificates::Unavailable(_) => (None, None),
    };
    let (fb, key) = facts_for_sheet(state, drawing_id, before, cert_b, issue_refs(&cb)).await;
    let (fa, _) = facts_for_sheet(state, drawing_id, after, cert_a, issue_refs(&ca)).await;
    let reading = key.as_deref().and_then(|k| state.guidance.reading_of(k));
    let part_read = reading.is_some();
    let mut vb = evaluate(book, &fb, Some(super::SHEET_PACKS));
    let mut va = evaluate(book, &fa, Some(super::SHEET_PACKS));
    if let Some(r) = reading {
        vb.extend(r.iter().cloned());
        va.extend(r);
    }
    let d = verdict_delta(&vb, &va);
    let not_recorded = if d.is_empty() {
        None
    } else {
        state
            .audit_log
            .append(
                VERDICTS_KIND,
                json!({
                    "drawing_id": drawing_id,
                    "rulebook_version": book.version,
                    "opened": d.opened.iter().map(|v| json!({"id": v.id, "grade": v.grade})).collect::<Vec<_>>(),
                    "closed": d.closed,
                    "regraded": d.regraded,
                }),
            )
            .err()
    };
    let next = next_actions(&va, &fa.sheet.issues);
    RuleReadings::Read {
        before: vb,
        after: va,
        version: book.version.clone(),
        next,
        not_recorded,
        part_read,
        compositions: Some(Box::new((cb, ca))),
    }
}

/// One verdict as an answer details it.
pub(crate) fn verdict_json(v: &Verdict) -> Value {
    json!({
        "id": v.id, "rule": v.rule, "grade": v.grade, "text": v.text, "why": v.why,
        "sources": v.sources, "draft_rule": v.draft_rule, "resolve_with": v.resolve_with,
    })
}

/// The `rules` block of a sheet edit's delta, its top-level `next`, and the
/// warning its escalations add: `(rules, next, warning)`.
pub(crate) fn rules_delta(r: &RuleReadings) -> (Value, Value, Option<String>) {
    match r {
        RuleReadings::Unavailable(reason) => (
            json!({ "unavailable": true, "reason": reason }),
            json!([]),
            None,
        ),
        RuleReadings::Read {
            before,
            after,
            version,
            next,
            not_recorded,
            part_read,
            ..
        } => {
            let d = verdict_delta(before, after);
            let esc = escalations(&d);
            let grade_of = |id: &str| {
                after
                    .iter()
                    .find(|v| v.id == id)
                    .map(|v| v.grade)
                    .unwrap_or(Grade::Inform)
            };
            let asks: Vec<&String> = esc.iter().filter(|id| grade_of(id) == Grade::Ask).collect();
            let stops: Vec<&String> = esc
                .iter()
                .filter(|id| grade_of(id) == Grade::Stop)
                .collect();
            let mut warning: Vec<String> = Vec::new();
            if !asks.is_empty() {
                warning.push(format!(
                    "RULE NOW WAITS ON THE ENGINEER: {}",
                    asks.iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !stops.is_empty() {
                warning.push(format!(
                    "RULE STOPS THIS: {}",
                    stops
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let mut rules = json!({
                "version": version,
                "opened": d.opened.iter().take(DELTA_VERDICTS_DETAILED).map(verdict_json).collect::<Vec<_>>(),
                "opened_count": d.opened.len(),
                "closed": d.closed,
                "regraded": d.regraded,
                "recorded": not_recorded.is_none(),
                "part_read": part_read,
            });
            if let Some(obj) = rules.as_object_mut() {
                if let Some(why) = not_recorded {
                    obj.insert("reason".to_string(), json!(why));
                }
                if !part_read {
                    obj.insert(
                        "note".to_string(),
                        json!("the part has not been read yet, so its reading and datum rules are not in these verdicts: guidance_status reads it"),
                    );
                }
            }
            (
                rules,
                json!(next),
                (!warning.is_empty()).then(|| warning.join("; ")),
            )
        }
    }
}

/// `?part_id=N` or `?drawing_id=UUID`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GuidanceQuery {
    pub part_id: Option<u32>,
    pub drawing_id: Option<Uuid>,
}

/// Everything a status or review reads: the verdicts (or why the rulebook
/// gave none), the next calls, and the sheet's soundness, completeness, fill
/// and grade when a sheet is read.
struct Reading {
    part_id: Option<u32>,
    drawing_id: Option<Uuid>,
    verdicts: Result<Vec<Verdict>, String>,
    next: Vec<NextAction>,
    sheet: Option<Value>,
}

/// The next calls of `verdicts` and a sheet's `issues`; with no rulebook,
/// the issues' own fix tools, none superseded by a rule.
fn next_of(verdicts: &Result<Vec<Verdict>, String>, issues: &[IssueRef]) -> Vec<NextAction> {
    match verdicts {
        Ok(v) => next_actions(v, issues),
        Err(_) => next_actions_superseding(&[], issues, &Default::default()),
    }
}

async fn read(
    state: &AppState,
    model: &std::sync::Arc<
        tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>,
    >,
    model_key: &ModelKey,
    q: &GuidanceQuery,
) -> Result<Reading, ApiError> {
    let book = state.guidance.book();
    match (q.part_id, q.drawing_id) {
        (Some(part_id), None) => {
            let facts = facts_for_part(state, model, model_key, part_id).await?;
            let verdicts = book.map(|b| evaluate(b, &facts, None));
            let next = next_of(&verdicts, &[]);
            Ok(Reading {
                part_id: Some(part_id),
                drawing_id: None,
                verdicts,
                next,
                sheet: None,
            })
        }
        (None, Some(id)) => {
            let (owner, handle) = state.drawings.get_with_owner(&id).ok_or_else(|| {
                ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
                    .with_hint("List the sheets with GET /api/drawings.")
            })?;
            let drawing = handle.read().await.clone();
            let owner_model = crate::drawing_mgr::resolve_owner_model(state, &owner).await;
            let part_id = solid_of_sheet(&drawing);
            // The part is read first (its facts computed or found cached), so
            // the sheet's facts find them in the cache. A sheet whose part is
            // gone is still read: its certificate says the part is missing.
            let present = match (part_id, &owner_model) {
                (Some(p), Some(m)) => m.read().await.solids.get(p).is_some(),
                _ => false,
            };
            if let (true, Some(p), Some(m)) = (present, part_id, &owner_model) {
                facts_for_part(state, m, &owner, p).await?;
            }
            let cert = match &owner_model {
                Some(m) => crate::drawing_mgr::certify_off_lock(m.clone(), drawing.clone())
                    .await
                    .ok(),
                None => None,
            };
            let d2 = drawing.clone();
            let comp = tokio::task::spawn_blocking(move || composition(&d2))
                .await
                .map_err(|_| {
                    ApiError::new(ErrorCode::KernelError, "the sheet composition task failed")
                })?;
            let (facts, key) =
                facts_for_sheet(state, id, &drawing, cert.as_ref(), issue_refs(&comp)).await;
            let verdicts = book.map(|b| {
                let mut v = evaluate(b, &facts, Some(super::SHEET_PACKS));
                if let Some(r) = key.as_deref().and_then(|k| state.guidance.reading_of(k)) {
                    v.extend(r);
                }
                v
            });
            let next = next_of(&verdicts, &facts.sheet.issues);
            Ok(Reading {
                part_id,
                drawing_id: Some(id),
                verdicts,
                next,
                sheet: Some(json!({
                    "sound": cert.as_ref().map(|c| c.sound),
                    "complete": cert.as_ref().map(|c| c.complete),
                    "fill": comp.score.fill,
                    "grade": comp.score.grade,
                    "part_missing": !present,
                })),
            })
        }
        _ => Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "give part_id or drawing_id, not both and not neither",
        )
        .with_details(json!({ "parameter": "part_id" }))),
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// The compact status of a reading (at most [`STATUS_MAX_CHARS`]). With no
/// rulebook, `guidance_unavailable` (the reason) stands where the open
/// counts, the waiting and the top verdicts would; the sheet's soundness,
/// completeness, fill and the next calls stay.
fn status_json(r: &Reading, version: &str) -> Value {
    let mut v = json!({
        "part_id": r.part_id,
        "drawing_id": r.drawing_id,
        "next": r.next.iter().take(MAX_NEXT).map(|a| json!({"tool": a.tool, "args": a.args, "why": clip(&a.why, 140)})).collect::<Vec<_>>(),
    });
    if let Some(obj) = v.as_object_mut() {
        match &r.verdicts {
            Ok(verdicts) => {
                let count = |g: Grade| verdicts.iter().filter(|v| v.grade == g).count();
                let mut ranked: Vec<&Verdict> = verdicts.iter().collect();
                ranked.sort_by(|a, b| b.grade.cmp(&a.grade).then(a.id.cmp(&b.id)));
                obj.insert("rulebook_version".into(), json!(version));
                obj.insert(
                    "open".into(),
                    json!({
                        "stop": count(Grade::Stop), "ask": count(Grade::Ask),
                        "reason": count(Grade::Reason), "nudge": count(Grade::Nudge),
                        "inform": count(Grade::Inform),
                    }),
                );
                obj.insert(
                    "waiting_on_engineer".into(),
                    json!(verdicts
                        .iter()
                        .filter(|v| v.grade == Grade::Ask)
                        .map(|v| v.id.clone())
                        .collect::<Vec<_>>()),
                );
                obj.insert(
                    "top".into(),
                    json!(ranked
                        .iter()
                        .take(3)
                        .map(|v| json!({"id": v.id, "grade": v.grade, "text": clip(&v.text, 220)}))
                        .collect::<Vec<_>>()),
                );
            }
            Err(reason) => {
                obj.insert("guidance_unavailable".into(), json!(reason));
            }
        }
        if let Some(sheet) = &r.sheet {
            for k in ["sound", "complete", "fill", "grade", "part_missing"] {
                obj.insert(k.to_string(), sheet[k].clone());
            }
        }
    }
    v
}

/// `GET /api/guidance/status` -- where the work stands, compactly.
pub async fn status(
    State(state): State<AppState>,
    ActiveModelKeyed(model, key): ActiveModelKeyed,
    Query(q): Query<GuidanceQuery>,
) -> Result<Json<Value>, ApiError> {
    let r = read(&state, &model, &key, &q).await?;
    let version = state
        .guidance
        .book()
        .map(|b| b.version.clone())
        .unwrap_or_default();
    let mut v = status_json(&r, &version);
    // Never past the limit: drop the detail before the counts.
    for k in ["top", "next", "waiting_on_engineer"] {
        if v.to_string().len() <= STATUS_MAX_CHARS {
            break;
        }
        if let Some(obj) = v.as_object_mut() {
            obj.insert(k.to_string(), json!([]));
            obj.insert("truncated".to_string(), json!(true));
        }
    }
    Ok(Json(v))
}

/// `GET /api/guidance/review` -- every verdict in full (or why the rulebook
/// gave none), the next calls and the sheet.
pub async fn review(
    State(state): State<AppState>,
    ActiveModelKeyed(model, key): ActiveModelKeyed,
    Query(q): Query<GuidanceQuery>,
) -> Result<Json<Value>, ApiError> {
    let r = read(&state, &model, &key, &q).await?;
    let mut v = json!({
        "part_id": r.part_id, "drawing_id": r.drawing_id,
        "next": r.next,
        "sheet": r.sheet,
    });
    if let Some(obj) = v.as_object_mut() {
        match (&r.verdicts, state.guidance.book().as_ref()) {
            (Ok(verdicts), Ok(book)) => {
                obj.insert("rulebook_version".into(), json!(book.version));
                obj.insert(
                    "verdicts".into(),
                    json!(verdicts.iter().map(verdict_json).collect::<Vec<_>>()),
                );
            }
            (Err(reason), _) | (_, Err(reason)) => {
                obj.insert("guidance_unavailable".into(), json!(reason));
            }
        }
    }
    Ok(Json(v))
}

/// `POST /api/guidance/decisions` body.
#[derive(Debug, Clone, Deserialize)]
pub struct DecisionRequest {
    pub part_id: u32,
    pub topic: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub reason: String,
}

/// `POST /api/guidance/decisions` -- record what the caller decided and why
/// (function, process, mating faces or a datum): evidence, not a design
/// change. `400` without a value or a reason, and for a process that is not
/// one of [`PROCESS_TAGS`] (an unknown process would silence every DFM
/// rule). The decision is recorded before the rulebook is read, so a
/// rulebook that does not validate loses no decision: the answer then says
/// why there are no verdicts. Answers what it did to the part's verdicts and
/// the next calls.
pub async fn decide(
    State(state): State<AppState>,
    ActiveModelKeyed(model, model_key): ActiveModelKeyed,
    auth: Option<axum::Extension<crate::auth_middleware::AuthInfo>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<Value>, ApiError> {
    let topic: DecisionTopic = serde_json::from_value(json!(req.topic)).map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "unknown topic '{}': expected function, process, mating_faces or datum",
                req.topic
            ),
        )
        .with_details(json!({ "parameter": "topic", "received": req.topic }))
    })?;
    if req.value.is_null() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "a decision states what was decided: give its value",
        )
        .with_details(json!({ "parameter": "value" })));
    }
    if topic == DecisionTopic::Process
        && !req
            .value
            .as_str()
            .is_some_and(|p| PROCESS_TAGS.contains(&p))
    {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!(
                "unknown process {}: expected one of {}",
                req.value,
                PROCESS_TAGS.join(", ")
            ),
        )
        .with_details(
            json!({ "parameter": "value", "received": req.value, "valid": PROCESS_TAGS }),
        ));
    }
    if req.reason.trim().is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "a decision is recorded with its reason: say why",
        )
        .with_details(json!({ "parameter": "reason" })));
    }
    // The part is read first: 404 when it is not in the model.
    let before_facts = facts_for_part(&state, &model, &model_key, req.part_id).await?;
    let book = state.guidance.book();
    let before: Option<Vec<Verdict>> = book.as_ref().ok().map(|b| evaluate(b, &before_facts, None));
    let part = part_key_of(&model_key, &model, req.part_id).await;
    let decision = Decision {
        topic,
        value: req.value.clone(),
        reason: req.reason.trim().to_string(),
        by: super::actor_of(auth.as_deref(), &headers),
        at: chrono::Utc::now().to_rfc3339(),
    };
    let recorded = state
        .guidance
        .record_decision(&state.audit_log, &part, decision);
    let mut answer = match (book, before) {
        (Ok(book), Some(before)) => {
            let after_facts = facts_for_part(&state, &model, &model_key, req.part_id).await?;
            let after = evaluate(book, &after_facts, None);
            let d = verdict_delta(&before, &after);
            json!({
                "recorded": recorded.is_ok(),
                "verdicts_delta": {
                    "opened": d.opened.iter().map(verdict_json).collect::<Vec<_>>(),
                    "closed": d.closed,
                    "regraded": d.regraded,
                },
                "next": next_actions(&after, &[]),
            })
        }
        (Err(reason), _) => json!({
            "recorded": recorded.is_ok(),
            "guidance_unavailable": reason,
            "next": [],
        }),
        (Ok(_), None) => json!({
            "recorded": recorded.is_ok(),
            "guidance_unavailable": "the rulebook gave no verdicts",
            "next": [],
        }),
    };
    if let (Some(obj), Err(why)) = (answer.as_object_mut(), recorded) {
        obj.insert("reason".to_string(), json!(why));
    }
    Ok(Json(answer))
}
