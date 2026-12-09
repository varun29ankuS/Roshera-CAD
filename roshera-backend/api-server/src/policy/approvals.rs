//! A person's approval of one value change, as entries in the document's
//! audit log.
//!
//! Changing a part's value is a person's decision
//! (`authority.agent_value_needs_human`): an agent's `set_dimension` or
//! `mould` that moves a value is refused unless it presents an approval of
//! exactly that change. The approval is a record a person makes, and every
//! step of its life is an entry in the document's audit log
//! ([`crate::audit_log`]: append-only, hash-chained, kept apart from the
//! design history), so the record says who asked, who decided and which
//! change it let through, a restart keeps it, and undo, truncate and clear
//! of the design history cannot rewrite it:
//!
//! | event               | when                                                        |
//! |---------------------|-------------------------------------------------------------|
//! | `approval.requested`| an agent's value change was refused for want of a person    |
//! | `approval.granted`  | a person approved a request, or approved a change directly  |
//! | `approval.declined` | a person declined a request                                 |
//! | `approval.used`     | the change it approves committed (single use)               |
//! | `policy.denied`     | any drawing-policy refusal, with the policy ids             |
//! | `policy.waived`     | a person proceeded despite a drafting standard, with reason |
//!
//! Each names the principal (who asked, who decided, who used it), the
//! policy ids of the decision behind it, and the digest of the rule bundle
//! that made it (`bundle_digest`).
//!
//! An approval is bound to the state of the part it was asked on: the
//! request records the part's history head (`model_state`, the last event of
//! the branch that is not an audit, drawing, GD&T, label or export record),
//! and using it after the part has changed is refused ("the approval was for
//! an earlier state of the part; ask again"). Approving and deciding are a
//! person's signature, made signed in (an API key cannot approve, nor the dev
//! bypass credential: `authority.approval_needs_interactive_session` reads
//! `logged_in`); with four-eyes on
//! (`ROSHERA_FOUR_EYES=1`) the person deciding is not the user the request
//! was made under (`authority.four_eyes`).
//!
//! The state of a request is FOLDED from those entries every time it is read
//! (`GET /api/approvals/requests`): the audit log is the store, so what a
//! restart loads is what is served. Until 2026-12-02 the entries were events
//! on the design timeline, and an undo followed by any new action discarded
//! the undone `approval.used` with the change, so a spent approval could be
//! spent again; documents that still carry such events have them carried
//! into their audit log once, in order, when the document opens
//! (`durability::boot_replay`). Lapse is computed from
//! the recorded times: a pending request lapses [`PENDING_TTL`] after it was
//! made, an approved one [`APPROVED_TTL`] after it was approved.
//!
//! Routes:
//!
//! - `GET  /api/approvals/requests?state=pending` -> `{"requests": [...]}`;
//! - `GET  /api/approvals/requests/{id}` -> one request;
//! - `POST /api/approvals/requests/{id}/decision` `{"decision": "approve" |
//!   "decline", "note"?}` -> `{"state", "approval_id"?}`, a person's act only
//!   (`authority.approval_is_human`);
//! - `POST /api/approvals` `{action, drawing_id, dimension_id, value?}` -- a
//!   person approves a `set_dimension` change directly, without a request.
//!
//! The change an approval lets through presents it as `approval_request_id`
//! (or, for a direct approval, `approval_id`). It counts as a person's
//! confirmation only when it is approved, unused, not lapsed, and for the
//! SAME action, resource and value. Using it is atomic: it is reserved in
//! this process before the change commits (a second use of the same approval
//! at the same moment is refused), released when the change fails, and
//! recorded `approval.used` when it commits.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{rejection::JsonRejection, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{authorize, engine, logged_in, ApprovalActFacts, DrawingAction, PolicyDecision};
use super::{Principal, PrincipalType, Resource, ValueFacts};
use crate::auth_middleware::AuthInfo;
use crate::error_catalog::{ApiError, ErrorCode};
use crate::AppState;

/// How long a request waits for a person before it lapses.
pub const PENDING_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long an approved, unused approval stands before it lapses.
pub const APPROVED_TTL: Duration = Duration::from_secs(60 * 60);

/// The timeline event an agent's refused value change opens a request with.
pub const REQUESTED_EVENT: &str = "approval.requested";
/// A person approved (a request, or a change directly).
pub const GRANTED_EVENT: &str = "approval.granted";
/// A person declined a request.
pub const DECLINED_EVENT: &str = "approval.declined";
/// The approved change committed; the approval is spent.
pub const USED_EVENT: &str = "approval.used";
/// The drawing policy refused a change.
pub const DENIED_EVENT: &str = "policy.denied";
/// A person proceeded despite a drafting standard, with a stated reason.
pub const WAIVED_EVENT: &str = "policy.waived";

// ── What an approval confirms ──────────────────────────────────────────

/// The thing a value change changes, as an approval binds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Binding {
    /// A sheet dimension: its drawing, its id on the sheet and, when it has
    /// one, its persistent id (which survives the sheet's regeneration).
    Dimension {
        drawing_id: Uuid,
        dimension_id: String,
        #[serde(default)]
        pid: Option<String>,
    },
    /// A recorded parameter of the part's history.
    Parameter {
        branch: String,
        target_event_id: Uuid,
        parameter: String,
    },
}

impl Binding {
    /// Does an approval bound to `self` confirm a change of `other`? The same
    /// drawing and the same dimension (by id, or by persistent id when both
    /// have one); the same recorded parameter.
    fn confirms(&self, other: &Binding) -> bool {
        match (self, other) {
            (
                Binding::Dimension {
                    drawing_id: a,
                    dimension_id: ad,
                    pid: ap,
                },
                Binding::Dimension {
                    drawing_id: b,
                    dimension_id: bd,
                    pid: bp,
                },
            ) => {
                a == b
                    && (ad == bd
                        || matches!((ap, bp), (Some(x), Some(y)) if x == y)
                        || ap.as_deref() == Some(bd.as_str())
                        || bp.as_deref() == Some(ad.as_str()))
            }
            (
                Binding::Parameter {
                    branch: a,
                    target_event_id: ae,
                    parameter: ap,
                },
                Binding::Parameter {
                    branch: b,
                    target_event_id: be,
                    parameter: bp,
                },
            ) => a == b && ae == be && ap == bp,
            _ => false,
        }
    }

    /// The policy resource this binding names.
    pub fn resource(&self) -> Resource {
        match self {
            Binding::Dimension {
                drawing_id,
                dimension_id,
                ..
            } => Resource::Dimension(*drawing_id, dimension_id.clone()),
            Binding::Parameter {
                branch,
                target_event_id,
                parameter,
            } => Resource::Parameter {
                branch: branch.clone(),
                event: *target_event_id,
                parameter: parameter.clone(),
            },
        }
    }
}

/// A change as a person reads it: from -> to, as the sheet labels it (`Ø6.00`
/// -> `Ø8.00`), and the bare unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub from: String,
    pub to: String,
    pub unit: Option<String>,
}

/// Two values are the same change when they agree to 1e-9 (relative above 1).
fn same_value(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(1.0)
}

/// A number as a person reads it: at most four decimals, no trailing zeros.
pub fn compact_number(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// A sheet dimension's change in the sheet's own words: `from` is the label
/// the sheet shows, `to` the same label with the new size written the same
/// way (the same symbol, the same decimals, in the unit the label is inked
/// in -- millimetres or inches). A label whose number cannot be found is
/// written from the kind's symbol and the bare number.
pub fn dimension_change(kind: &str, label: &str, unit: &str, from: f64, to: f64) -> Change {
    // Each numeric run of the label: (start, end, value, decimals).
    let bytes = label.as_bytes();
    let mut runs: Vec<(usize, usize, f64, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut decimals = 0;
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                    decimals += 1;
                }
            }
            if let Ok(v) = label[start..i].parse::<f64>() {
                runs.push((start, i, v, decimals));
            }
        } else {
            i += 1;
        }
    }
    // The run that states `from`, in millimetres (or degrees) or in inches.
    for (scale, scaled_unit) in [(1.0, None), (1.0 / 25.4, Some("in"))] {
        for &(start, end, v, decimals) in &runs {
            let tolerance = 0.5 * 10f64.powi(-(decimals as i32)) + 1e-9;
            if (v - from * scale).abs() <= tolerance {
                let written = format!("{:.*}", decimals, to * scale);
                let to_label = format!("{}{}{}", &label[..start], written, &label[end..]);
                let unit = scaled_unit
                    .map(str::to_string)
                    .or_else(|| Some(unit.trim().to_string()).filter(|u| !u.is_empty()));
                return Change {
                    from: label.to_string(),
                    to: to_label,
                    unit,
                };
            }
        }
    }
    let symbol = |v: f64| match kind {
        "diameter" => format!("Ø{}", compact_number(v)),
        "radius" => format!("R{}", compact_number(v)),
        "angle" => format!("{}°", compact_number(v)),
        _ => compact_number(v),
    };
    Change {
        from: symbol(from),
        to: symbol(to),
        unit: Some(unit.trim().to_string()).filter(|u| !u.is_empty()),
    }
}

// ── The folded record ──────────────────────────────────────────────────

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Pending,
    Approved,
    Declined,
    Used,
    Expired,
}

impl RequestState {
    /// The state as the wire spells it.
    pub fn word(self) -> &'static str {
        match self {
            RequestState::Pending => "pending",
            RequestState::Approved => "approved",
            RequestState::Declined => "declined",
            RequestState::Used => "used",
            RequestState::Expired => "expired",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(RequestState::Pending),
            "approved" => Some(RequestState::Approved),
            "declined" => Some(RequestState::Declined),
            "used" => Some(RequestState::Used),
            "expired" => Some(RequestState::Expired),
            _ => None,
        }
    }
}

/// Who asked for a change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Requester {
    /// The agent's name (an agent without one is named by its credential).
    pub agent: String,
    pub user_id: String,
}

/// A person's decision on a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    pub approved: bool,
    /// The approval's own id, when approved: what `approval_id` names.
    pub approval_id: Option<Uuid>,
    pub by: String,
    pub at: DateTime<Utc>,
    pub note: Option<String>,
}

/// One approval request (or direct approval), as its events fold.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRecord {
    pub id: Uuid,
    pub action: String,
    pub binding: Binding,
    /// The value approved; `None` (a direct approval only) approves any.
    pub value: Option<f64>,
    pub change: Option<Change>,
    pub summary: String,
    pub requested_by: Requester,
    pub requested_at: DateTime<Utc>,
    /// `false` for an approval a person made without a request.
    pub requested: bool,
    pub decided: Option<Decided>,
    pub used_at: Option<DateTime<Utc>>,
    /// The part's history head when it was asked (see the module doc);
    /// `None` for a record made before approvals were bound to it.
    pub model_state: Option<String>,
}

fn elapsed_beyond(since: DateTime<Utc>, now: DateTime<Utc>, ttl: Duration) -> bool {
    let ttl = chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::MAX);
    now.signed_duration_since(since) > ttl
}

impl ApprovalRecord {
    /// Where it stands at `now`.
    pub fn state(&self, now: DateTime<Utc>) -> RequestState {
        if self.used_at.is_some() {
            return RequestState::Used;
        }
        match &self.decided {
            Some(d) if !d.approved => RequestState::Declined,
            Some(d) if elapsed_beyond(d.at, now, APPROVED_TTL) => RequestState::Expired,
            Some(_) => RequestState::Approved,
            None if elapsed_beyond(self.requested_at, now, PENDING_TTL) => RequestState::Expired,
            None => RequestState::Pending,
        }
    }

    fn approval_id(&self) -> Option<Uuid> {
        self.decided.as_ref().and_then(|d| d.approval_id)
    }

    /// When it lapses, if it still can.
    fn expires_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let plus =
            |t: DateTime<Utc>, ttl: Duration| chrono::Duration::from_std(ttl).ok().map(|d| t + d);
        match self.state(now) {
            RequestState::Pending => plus(self.requested_at, PENDING_TTL),
            RequestState::Approved => self.decided.as_ref().and_then(|d| plus(d.at, APPROVED_TTL)),
            _ => None,
        }
    }

    /// The request on the wire (the app's contract):
    /// `{id, action, drawing_id, dimension_id, summary, change, requested_by:
    /// {agent, user_id}, requested_at, state}`, plus `approval_id`,
    /// `decided_by`, `decided_at`, `note`, `used_at`, `expires_at`,
    /// `resource` and `target` (what it binds).
    pub fn to_wire(&self, now: DateTime<Utc>) -> Value {
        let (drawing_id, dimension_id) = match &self.binding {
            Binding::Dimension {
                drawing_id,
                dimension_id,
                ..
            } => (json!(drawing_id), json!(dimension_id)),
            Binding::Parameter { .. } => (Value::Null, Value::Null),
        };
        let rfc = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        json!({
            "id": self.id,
            "action": self.action,
            "drawing_id": drawing_id,
            "dimension_id": dimension_id,
            "summary": self.summary,
            "change": self.change,
            "requested_by": { "agent": self.requested_by.agent, "user_id": self.requested_by.user_id },
            "requested_at": rfc(self.requested_at),
            "state": self.state(now),
            "approval_id": self.approval_id(),
            "decided_by": self.decided.as_ref().map(|d| d.by.clone()),
            "decided_at": self.decided.as_ref().map(|d| rfc(d.at)),
            "note": self.decided.as_ref().and_then(|d| d.note.clone()),
            "used_at": self.used_at.map(rfc),
            "expires_at": self.expires_at(now).map(rfc),
            "resource": self.binding.resource().label(),
            "target": self.binding,
            "model_state": self.model_state,
            // An agent's request a person decided, or a person's approval
            // made directly, without one (audit S6).
            "origin": if self.requested { "request" } else { "direct" },
        })
    }
}

fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc))
}

fn as_string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// The record an `approval.requested` (or a direct `approval.granted`)
/// opens. `None` for a malformed event (logged, never guessed).
fn opened(p: &Value, requested: bool, at: DateTime<Utc>) -> Option<ApprovalRecord> {
    let id = p["request_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())?;
    let binding: Binding = serde_json::from_value(p["binding"].clone()).ok()?;
    Some(ApprovalRecord {
        id,
        action: as_string(&p["action"])?,
        binding,
        value: p["value"].as_f64(),
        change: serde_json::from_value(p["change"].clone()).ok(),
        summary: as_string(&p["summary"]).unwrap_or_default(),
        requested_by: Requester {
            agent: as_string(&p["requested_by"]["agent"]).unwrap_or_default(),
            user_id: as_string(&p["requested_by"]["user_id"]).unwrap_or_default(),
        },
        requested_at: parse_time(&p["requested_at"]).unwrap_or(at),
        requested,
        decided: None,
        used_at: None,
        model_state: as_string(&p["model_state"]["head_event_id"]),
    })
}

/// Fold the approval entries of the audit log (in log order) into their
/// records.
pub fn fold(entries: &[crate::audit_log::AuditEntry]) -> BTreeMap<Uuid, ApprovalRecord> {
    let mut out: BTreeMap<Uuid, ApprovalRecord> = BTreeMap::new();
    for e in entries {
        let command_type = &e.kind;
        if !command_type.starts_with("approval.") {
            continue;
        }
        let p = &e.params;
        let Some(id) = p["request_id"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            tracing::warn!(target: "policy", kind = %command_type, "approval event without a request id");
            continue;
        };
        let decided = |approved: bool| Decided {
            approved,
            approval_id: p["approval_id"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok()),
            by: as_string(&p["decided_by"]["user_id"]).unwrap_or_default(),
            at: parse_time(&p["decided_at"]).unwrap_or(e.at),
            note: as_string(&p["note"]),
        };
        match command_type.as_str() {
            REQUESTED_EVENT => {
                if let Some(r) = opened(p, true, e.at) {
                    out.entry(id).or_insert(r);
                }
            }
            GRANTED_EVENT => match out.get_mut(&id) {
                // The first decision stands.
                Some(r) if r.decided.is_none() => r.decided = Some(decided(true)),
                Some(_) => {}
                None if p["origin"] == "direct" => {
                    if let Some(mut r) = opened(p, false, e.at) {
                        r.decided = Some(decided(true));
                        out.insert(id, r);
                    }
                }
                None => {
                    tracing::warn!(target: "policy", %id, "an approval granted for no recorded request")
                }
            },
            DECLINED_EVENT => {
                if let Some(r) = out.get_mut(&id) {
                    if r.decided.is_none() {
                        r.decided = Some(decided(false));
                    }
                }
            }
            USED_EVENT => {
                if let Some(r) = out.get_mut(&id) {
                    if r.used_at.is_none() {
                        r.used_at = Some(parse_time(&p["used_at"]).unwrap_or(e.at));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Every approval entry of the document's audit log, in log order. The
/// design history is not consulted: an approval does not come undone with
/// the geometry, and undo, truncate and clear never reach the audit log.
fn approval_events(state: &AppState) -> Vec<crate::audit_log::AuditEntry> {
    state
        .audit_log
        .entries()
        .into_iter()
        .filter(|e| e.kind.starts_with("approval."))
        .collect()
}

/// Is this kind a change of the part (its geometry or a parameter of its
/// history)? Audit records, sheets, GD&T, labels and exports are not.
fn changes_the_part(kind: &str) -> bool {
    !(timeline_engine::dimension_drive::is_audit_kind(kind)
        || kind.starts_with("drawing.")
        || kind.starts_with("gdt.")
        || kind.starts_with("gdt_")
        || kind.starts_with("label.")
        || kind.starts_with("export."))
}

/// The branch a binding's part history lives on.
fn binding_branch(b: &Binding) -> Option<timeline_engine::BranchId> {
    match b {
        Binding::Dimension { .. } => Some(timeline_engine::BranchId::main()),
        Binding::Parameter { branch, .. } if branch.eq_ignore_ascii_case("main") => {
            Some(timeline_engine::BranchId::main())
        }
        Binding::Parameter { branch, .. } => {
            Uuid::parse_str(branch).ok().map(timeline_engine::BranchId)
        }
    }
}

/// The part's state on the binding's branch now: the id of the last APPLIED
/// event that changes the part (`None` for a branch with none). An undone
/// tail is not the part: after an undo the state is the event the part was
/// rolled back to.
pub async fn model_state(state: &AppState, binding: &Binding) -> Option<String> {
    let branch = binding_branch(binding)?;
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let mut events = timeline
        .get_branch_events(&branch, None, None)
        .unwrap_or_default();
    events.sort_by_key(|e| e.sequence_number);
    events.truncate(timeline.applied_count(&branch).unwrap_or(0) as usize);
    events
        .iter()
        .rev()
        .find(|e| match &e.operation {
            timeline_engine::Operation::Generic { command_type, .. } => {
                changes_the_part(command_type)
            }
            _ => true,
        })
        .map(|e| e.id.0.to_string())
}

/// The records, folded from the document's audit log now.
pub async fn records(state: &AppState) -> BTreeMap<Uuid, ApprovalRecord> {
    fold(&approval_events(state))
}

// ── Recording ──────────────────────────────────────────────────────────

fn principal_json(p: &Principal) -> Value {
    json!({
        "kind": p.kind,
        "agent": p.agent,
        "user_id": p.user_id,
        "basis": p.basis,
    })
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Record one approval or policy event in the document's audit log.
fn record(state: &AppState, kind: &str, params: Value) -> Result<(), ApiError> {
    state
        .audit_log
        .append(kind, params)
        .map(|_| ())
        .map_err(|e| {
            ApiError::new(
                ErrorCode::RecordingFailed,
                format!("the {kind} event could not be recorded, so nothing was decided: {e}"),
            )
        })
}

/// Record a refusal: `policy.denied`, naming the principal, the action, the
/// resource, the facts and the policy ids (and the approval request it
/// opened, if it opened one). A refusal stands even when it cannot be
/// recorded; that failure is logged.
pub fn record_denial(state: &AppState, decision: &PolicyDecision) {
    let params = json!({
        "principal": principal_json(&decision.principal),
        "action": decision.action.as_str(),
        "resource": decision.resource,
        "policies": decision.policies,
        "clauses": decision.clauses,
        "facts": decision.facts,
        "approval": decision.approval,
        "approval_request_id": decision.approval_request.as_ref().map(|r| r["id"].clone()),
        "bundle_digest": decision.bundle_digest,
        "at": now_rfc3339(),
    });
    if let Err(e) = record(state, DENIED_EVENT, params) {
        tracing::warn!(target: "policy", error = %e.error, "policy.denied not recorded");
    }
}

/// Record a person's waiver of drafting standards: `policy.waived`, naming
/// the person, the action, the resource, the waived policy ids and their
/// clauses, the stated reason, the facts and the bundle digest. The change
/// it let through records the same decision on its own event.
///
/// Fails closed (audit S5): a waiver that cannot be written to the audit log
/// is `Err`, and the change it would have let through is refused -- like an
/// approval that cannot be recorded ([`record`]).
pub fn record_waiver(state: &AppState, decision: &PolicyDecision) -> Result<(), ApiError> {
    let waiver = decision.waiver.clone().unwrap_or(Value::Null);
    let params = json!({
        "principal": principal_json(&decision.principal),
        "action": decision.action.as_str(),
        "resource": decision.resource,
        "policies": waiver["policies"],
        "clauses": waiver["clauses"],
        "reason": waiver["reason"],
        "decided_by_policies": decision.policies,
        "facts": decision.facts,
        "bundle_digest": decision.bundle_digest,
        "at": now_rfc3339(),
    });
    record(state, WAIVED_EVENT, params)
}

// ── Using an approval: reserve, then record ────────────────────────────

/// The approvals being used by a change in flight in this process.
static IN_FLIGHT: LazyLock<DashMap<Uuid, ()>> = LazyLock::new(DashMap::new);

/// An approval held for one change while it commits. Dropped without
/// [`ValueGrant::used`], it is released for another try.
#[derive(Debug)]
struct Reservation(Uuid);

impl Reservation {
    fn take(id: Uuid) -> Option<Self> {
        match IN_FLIGHT.entry(id) {
            dashmap::Entry::Occupied(_) => None,
            dashmap::Entry::Vacant(v) => {
                v.insert(());
                Some(Reservation(id))
            }
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        IN_FLIGHT.remove(&self.0);
    }
}

/// A value change the policy authorized: its decision and, when a person's
/// approval confirmed it, that approval, held until the change commits.
#[derive(Debug)]
pub struct ValueGrant {
    pub decision: PolicyDecision,
    approval: Option<(ApprovalRecord, Reservation)>,
}

impl ValueGrant {
    /// The change committed: spend the approval (`approval.used`). A grant
    /// without one records nothing.
    pub fn used(self, state: &AppState, committed: Value) {
        let Some((rec, reservation)) = self.approval else {
            return;
        };
        let params = json!({
            "request_id": rec.id,
            "approval_id": rec.approval_id(),
            "used_by": principal_json(&self.decision.principal),
            "used_at": now_rfc3339(),
            "action": self.decision.action.as_str(),
            "resource": self.decision.resource,
            "policies": self.decision.policies,
            "bundle_digest": self.decision.bundle_digest,
            "committed": committed,
        });
        if let Err(e) = record(state, USED_EVENT, params) {
            // The change is in; the approval could not be marked spent. It
            // stays reserved for this process's life rather than be used
            // twice.
            tracing::error!(target: "policy", error = %e.error, request = %rec.id, "approval.used not recorded");
            std::mem::forget(reservation);
            return;
        }
        drop(reservation);
    }
}

/// One value change, as the policy and an approval read it.
#[derive(Debug, Clone)]
pub struct ValueChange {
    pub action: DrawingAction,
    pub binding: Binding,
    /// The value after the change (what an approval must name).
    pub value: f64,
    /// The kernel's fact: the value moves.
    pub changes_value: bool,
    pub change: Option<Change>,
    pub summary: String,
    /// A direct approval's id, presented.
    pub approval_id: Option<Uuid>,
    /// An approved request's id, presented.
    pub approval_request_id: Option<Uuid>,
}

/// The presented approval, reserved, when it confirms exactly this change;
/// else why not.
async fn reserve_matching(
    state: &AppState,
    presented: Uuid,
    by_request: bool,
    change: &ValueChange,
) -> Result<(ApprovalRecord, Reservation), String> {
    let what = if by_request {
        "approval request"
    } else {
        "approval"
    };
    let find = |all: &BTreeMap<Uuid, ApprovalRecord>| -> Option<ApprovalRecord> {
        if by_request {
            all.get(&presented).cloned()
        } else {
            all.values()
                .find(|r| r.approval_id() == Some(presented) || (!r.requested && r.id == presented))
                .cloned()
        }
    };
    let id = find(&records(state).await)
        .map(|r| r.id)
        .ok_or_else(|| format!("{what} {presented} does not exist"))?;
    let reservation = Reservation::take(id)
        .ok_or_else(|| format!("{what} {presented} is being used by another change right now"))?;
    // Read again under the reservation: a use that committed a moment ago is
    // in the history now.
    let rec =
        find(&records(state).await).ok_or_else(|| format!("{what} {presented} does not exist"))?;
    match rec.state(Utc::now()) {
        RequestState::Approved => {}
        RequestState::Pending => {
            return Err(format!(
                "{what} {presented} is still waiting for a person to approve it"
            ))
        }
        RequestState::Declined => return Err(format!("{what} {presented} was declined")),
        RequestState::Used => return Err(format!("{what} {presented} was already used")),
        RequestState::Expired => return Err(format!("{what} {presented} has lapsed")),
    }
    if rec.action != change.action.as_str() {
        return Err(format!(
            "{what} {presented} approves {}, not {}",
            rec.action,
            change.action.as_str()
        ));
    }
    if !rec.binding.confirms(&change.binding) {
        return Err(format!(
            "{what} {presented} is for {}, not {}",
            rec.binding.resource().label(),
            change.binding.resource().label()
        ));
    }
    if let Some(asked_on) = &rec.model_state {
        if model_state(state, &rec.binding).await.as_deref() != Some(asked_on.as_str()) {
            return Err(format!(
                "{what} {presented} was for an earlier state of the part; the part has \
                 changed since, so ask again"
            ));
        }
    }
    if let Some(v) = rec.value {
        if !same_value(v, change.value) {
            return Err(format!(
                "{what} {presented} approves the value {}, not {}",
                compact_number(v),
                compact_number(change.value)
            ));
        }
    }
    Ok((rec, reservation))
}

fn requester(p: &Principal) -> Requester {
    Requester {
        agent: p.agent.clone().unwrap_or_else(|| p.user_id.clone()),
        user_id: p.user_id.clone(),
    }
}

/// The pending request for exactly this change by this agent, or a new one
/// (recorded `approval.requested`).
async fn open_request(
    state: &AppState,
    principal: &Principal,
    change: &ValueChange,
    decision: &PolicyDecision,
) -> Result<ApprovalRecord, ApiError> {
    let now = Utc::now();
    let who = requester(principal);
    let asked_on = model_state(state, &change.binding).await;
    if let Some(open) = records(state).await.into_values().find(|r| {
        r.requested
            && r.state(now) == RequestState::Pending
            && r.action == change.action.as_str()
            && r.binding == change.binding
            && r.value.is_some_and(|v| same_value(v, change.value))
            && r.requested_by == who
            && r.model_state == asked_on
    }) {
        return Ok(open);
    }
    let rec = ApprovalRecord {
        id: Uuid::new_v4(),
        action: change.action.as_str().to_string(),
        binding: change.binding.clone(),
        value: Some(change.value),
        change: change.change.clone(),
        summary: change.summary.clone(),
        requested_by: who,
        requested_at: now,
        requested: true,
        decided: None,
        used_at: None,
        model_state: asked_on,
    };
    record(
        state,
        REQUESTED_EVENT,
        json!({
            "request_id": rec.id,
            "action": rec.action,
            "binding": rec.binding,
            "value": change.value,
            "change": rec.change,
            "summary": rec.summary,
            "requested_by": {
                "agent": rec.requested_by.agent,
                "user_id": rec.requested_by.user_id,
                "kind": principal.kind,
                "basis": principal.basis,
            },
            "requested_at": rec.requested_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "resource": decision.resource,
            "policies": decision.policies,
            "bundle_digest": decision.bundle_digest,
            "model_state": { "head_event_id": rec.model_state },
        }),
    )?;
    Ok(rec)
}

/// Decide a value change (`set_dimension`, `mould`): the presented approval
/// is checked and reserved, the policy decides on the kernel's fact and on
/// it, and
///
/// - a permit returns the grant (commit, then [`ValueGrant::used`]);
/// - a refusal because a person must confirm opens (or finds) the approval
///   request for exactly this change and answers its id in the 403
///   (`details.approval_request`, and the hint);
/// - every refusal is recorded `policy.denied`.
pub async fn decide_value_change(
    state: &AppState,
    principal: &Principal,
    change: ValueChange,
) -> Result<ValueGrant, ApiError> {
    let presented = change
        .approval_request_id
        .map(|id| (id, true, "approval_request_id"))
        .or(change.approval_id.map(|id| (id, false, "approval_id")));
    let (approval, note) = match presented {
        None => (None, None),
        Some((id, by_request, field)) => {
            match reserve_matching(state, id, by_request, &change).await {
                Ok(held) => (Some(held), None),
                Err(why) => (
                    None,
                    Some(json!({ field: id, "accepted": false, "reason": why })),
                ),
            }
        }
    };
    // Four-eyes at use (audit B7): who decided the approval presented, read
    // from its record, against the user making the change.
    let approver_is_user = approval.as_ref().is_some_and(|(rec, _)| {
        rec.decided
            .as_ref()
            .is_some_and(|d| d.by == principal.user_id)
    });
    let mut decision = engine()?.authorize(
        principal,
        change.action,
        &change.binding.resource(),
        &ValueFacts {
            changes_value: change.changes_value,
            human_confirmed: approval.is_some(),
            logged_in: principal.logged_in,
            four_eyes: state.four_eyes,
            approver_is_user,
        },
    )?;
    decision.approval = match &approval {
        Some((rec, _)) => Some(json!({
            "approval_request_id": rec.id,
            "approval_id": rec.approval_id(),
            "accepted": true,
            "by": rec.decided.as_ref().map(|d| d.by.clone()),
        })),
        None => note,
    };
    if decision.allowed() {
        return decision
            .into_result()
            .map(|decision| ValueGrant { decision, approval });
    }
    drop(approval);
    let waits_on_person = decision.principal.kind == PrincipalType::Agent
        && decision
            .policies
            .iter()
            .all(|p| p == "authority.agent_value_needs_human");
    if waits_on_person {
        let request = open_request(state, principal, &change, &decision).await?;
        decision.approval_request = Some(request.to_wire(Utc::now()));
    }
    record_denial(state, &decision);
    decision.into_result().map(|decision| ValueGrant {
        decision,
        approval: None,
    })
}

// ── Routes ─────────────────────────────────────────────────────────────

/// Body of `POST /api/approvals`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateApprovalRequest {
    /// The action approved. Only `set_dimension` is approved directly today
    /// (a mould is approved through its request).
    pub action: String,
    pub drawing_id: Uuid,
    pub dimension_id: String,
    /// The value approved; omitted approves any value.
    #[serde(default)]
    pub value: Option<f64>,
}

/// `POST /api/approvals` -- a person approves one `set_dimension` change
/// directly, without an agent's request. Recorded `approval.granted`
/// (origin `direct`); single use; lapses after [`APPROVED_TTL`].
pub async fn create_approval(
    State(state): State<AppState>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    body: Result<Json<CreateApprovalRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Json(req) = body.map_err(|e| ApiError::new(ErrorCode::InvalidParameter, e.body_text()))?;
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let action = match req.action.as_str() {
        "set_dimension" => DrawingAction::SetDimension,
        other => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("'{other}' is not approved directly"),
            )
            .with_details(json!({ "parameter": "action", "confirmable": ["set_dimension"] })))
        }
    };
    if let Some(v) = req.value {
        if !v.is_finite() {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                "value must be a finite number",
            ));
        }
    }
    let resource = Resource::Dimension(req.drawing_id, req.dimension_id.clone());
    let decision = authorize(
        &state,
        &principal,
        DrawingAction::CreateApproval,
        &resource,
        // A direct approval has no requester to compare; four-eyes holds it
        // at USE instead (`approver_is_user`, `decide_value_change`).
        &ApprovalActFacts {
            logged_in: logged_in(auth.as_deref()),
            four_eyes: state.four_eyes,
            decider_is_requester: false,
        },
    )?;

    // The dimension must exist on that sheet: an approval of nothing is a typo.
    let handle = state.drawings.get(&req.drawing_id).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("drawing {} not found", req.drawing_id),
        )
    })?;
    let (pid, kind, label, unit, current) = {
        let drawing = handle.read().await;
        let dim = drawing.find_dimension(&req.dimension_id).ok_or_else(|| {
            ApiError::new(
                ErrorCode::SolidNotFound,
                format!(
                    "drawing {} has no dimension {}",
                    req.drawing_id, req.dimension_id
                ),
            )
        })?;
        (
            dim.pid.clone(),
            dim.kind.clone(),
            dim.label.clone(),
            dim.unit.clone(),
            dim.value,
        )
    };
    let change = req
        .value
        .map(|v| dimension_change(&kind, &label, &unit, current, v));
    let id = Uuid::new_v4();
    let approval_id = Uuid::new_v4();
    let binding = Binding::Dimension {
        drawing_id: req.drawing_id,
        dimension_id: req.dimension_id.clone(),
        pid,
    };
    let summary = match &change {
        Some(c) => format!("{kind} {} to {}, approved directly", c.from, c.to),
        None => format!("{kind} {label} to any value, approved directly"),
    };
    let at = now_rfc3339();
    let asked_on = model_state(&state, &binding).await;
    record(
        &state,
        GRANTED_EVENT,
        json!({
            "origin": "direct",
            "request_id": id,
            "approval_id": approval_id,
            "action": action.as_str(),
            "binding": binding,
            "value": req.value,
            "change": change,
            "summary": summary,
            "requested_by": { "agent": principal.user_id, "user_id": principal.user_id },
            "requested_at": at,
            "decided_by": principal_json(&principal),
            "decided_at": at,
            "note": Value::Null,
            "resource": decision.resource,
            "policies": decision.policies,
            "bundle_digest": decision.bundle_digest,
            "model_state": { "head_event_id": asked_on },
        }),
    )?;
    let _ = state.timeline_recorder.settle().await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "success": true,
            "approval_id": approval_id,
            "request_id": id,
            "action": action,
            "drawing_id": req.drawing_id,
            "dimension_id": req.dimension_id,
            "value": req.value,
            "by": principal.user_id,
            "expires_in_s": APPROVED_TTL.as_secs(),
            "single_use": true,
            "policy": decision.facet(),
        })),
    ))
}

/// Query of `GET /api/approvals/requests`.
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    /// One of pending, approved, declined, used, expired; omitted lists all.
    #[serde(default)]
    pub state: Option<String>,
}

fn unknown_request(id: Uuid) -> ApiError {
    ApiError::new(
        ErrorCode::ApprovalRequestNotFound,
        format!("approval request {id} does not exist"),
    )
    .with_details(json!({ "request_id": id }))
}

/// `GET /api/approvals/requests?state=` -- the agents' approval requests and
/// the approvals people made directly, newest first (`{"requests": [...]}`,
/// each with its `origin`: `request` or `direct`). A direct approval is a
/// standing grant a person made; it is listed so the person sees it (audit
/// S6) -- it is never pending, so the app's pending view is unchanged.
pub async fn list_requests(
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let wanted = match q.state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(s) => Some(RequestState::parse(s).ok_or_else(|| {
            ApiError::new(
                ErrorCode::InvalidParameter,
                format!("state '{s}' is not one of pending, approved, declined, used, expired"),
            )
            .with_details(json!({ "parameter": "state" }))
        })?),
    };
    let now = Utc::now();
    let mut requests: Vec<ApprovalRecord> = records(&state)
        .await
        .into_values()
        .filter(|r| wanted.is_none_or(|w| r.state(now) == w))
        .collect();
    requests.sort_by(|a, b| b.requested_at.cmp(&a.requested_at));
    Ok(Json(json!({
        "requests": requests.iter().map(|r| r.to_wire(now)).collect::<Vec<_>>(),
    })))
}

/// `GET /api/approvals/requests/{id}` -- one request.
pub async fn get_request(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    records(&state)
        .await
        .remove(&id)
        .map(|r| Json(r.to_wire(Utc::now())))
        .ok_or_else(|| unknown_request(id))
}

/// Body of `POST /api/approvals/requests/{id}/decision`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequest {
    /// `approve` or `decline`.
    pub decision: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// One decision at a time, so two people deciding one request cannot both
/// be told theirs stood.
static DECIDING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// `POST /api/approvals/requests/{id}/decision` -- a person approves or
/// declines a pending request: `{"state": "approved", "approval_id"}` or
/// `{"state": "declined"}`. An agent is refused
/// (`authority.approval_is_human`), so is anyone not signed in -- an API
/// key, the dev bypass credential (`authority.approval_needs_interactive_session`)
/// -- and, with four-eyes on
/// for this installation, the user the request was made under
/// (`authority.four_eyes`); a request no longer pending is refused with its
/// state.
pub async fn decide_request(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    body: Result<Json<DecisionRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(req) = body.map_err(|e| ApiError::new(ErrorCode::InvalidParameter, e.body_text()))?;
    let approve = match req.decision.as_str() {
        "approve" => true,
        "decline" => false,
        other => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("decision '{other}' is not approve or decline"),
            )
            .with_details(json!({ "parameter": "decision" })))
        }
    };
    let note = req
        .note
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let _one_at_a_time = DECIDING.lock().await;
    let rec = records(&state)
        .await
        .remove(&id)
        .filter(|r| r.requested)
        .ok_or_else(|| unknown_request(id))?;
    let decision = authorize(
        &state,
        &principal,
        DrawingAction::DecideApproval,
        &rec.binding.resource(),
        &ApprovalActFacts {
            logged_in: logged_in(auth.as_deref()),
            four_eyes: state.four_eyes,
            decider_is_requester: principal.user_id == rec.requested_by.user_id,
        },
    )?;
    let now = Utc::now();
    let standing = rec.state(now);
    if standing != RequestState::Pending {
        return Err(ApiError::new(
            ErrorCode::ApprovalRequestNotPending,
            format!(
                "approval request {id} is {}, not pending; nothing was decided",
                standing.word()
            ),
        )
        .with_details(json!({ "request_id": id, "state": standing })));
    }
    let approval_id = approve.then(Uuid::new_v4);
    record(
        &state,
        if approve {
            GRANTED_EVENT
        } else {
            DECLINED_EVENT
        },
        json!({
            "origin": "request",
            "request_id": id,
            "approval_id": approval_id,
            "decided_by": principal_json(&principal),
            "decided_at": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "note": note,
            "action": rec.action,
            "resource": decision.resource,
            "policies": decision.policies,
            "bundle_digest": decision.bundle_digest,
        }),
    )?;
    let _ = state.timeline_recorder.settle().await;
    Ok(Json(match approval_id {
        Some(a) => json!({
            "state": RequestState::Approved,
            "approval_id": a,
            "policy": decision.facet(),
        }),
        None => json!({ "state": RequestState::Declined, "policy": decision.facet() }),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// The app parses a request strictly: `change.from`/`to` are strings
    /// that carry the sheet's symbol, `requested_at` is RFC 3339,
    /// `requested_by.agent`/`user_id` are strings, `unit` and
    /// `dimension_id` may be null, and `state` is one of the five. A field
    /// of another type shows "could not read" for every request.
    #[test]
    fn a_request_serializes_with_the_types_the_app_reads() {
        let rec = ApprovalRecord {
            id: Uuid::new_v4(),
            action: "set_dimension".to_string(),
            binding: Binding::Dimension {
                drawing_id: Uuid::new_v4(),
                dimension_id: "d3".to_string(),
                pid: Some("pid:face:7".to_string()),
            },
            value: Some(8.0),
            change: Some(dimension_change("diameter", "Ø6.00", "mm", 6.0, 8.0)),
            summary: "diameter Ø6.00 to Ø8.00".to_string(),
            requested_by: Requester {
                agent: "Claude".to_string(),
                user_id: "dev-insecure".to_string(),
            },
            requested_at: Utc::now(),
            requested: true,
            decided: None,
            used_at: None,
            model_state: None,
        };
        let w = rec.to_wire(Utc::now());
        assert!(w["id"].is_string());
        assert_eq!(w["action"], "set_dimension");
        assert!(w["drawing_id"].is_string());
        assert_eq!(w["dimension_id"], "d3");
        assert!(w["summary"].is_string());
        assert_eq!(w["change"]["from"], "Ø6.00");
        assert_eq!(w["change"]["to"], "Ø8.00");
        assert_eq!(w["change"]["unit"], "mm");
        assert!(w["requested_by"]["agent"].is_string());
        assert!(w["requested_by"]["user_id"].is_string());
        let at = w["requested_at"]
            .as_str()
            .expect("requested_at is a string");
        assert!(DateTime::parse_from_rfc3339(at).is_ok(), "{at} is RFC 3339");
        assert_eq!(w["state"], "pending");

        // A mould: no drawing, no dimension, no unit -- nulls, never another type.
        let mould = ApprovalRecord {
            binding: Binding::Parameter {
                branch: "main".to_string(),
                target_event_id: Uuid::new_v4(),
                parameter: "radius".to_string(),
            },
            change: Some(Change {
                from: compact_number(3.0),
                to: compact_number(4.25),
                unit: None,
            }),
            action: "mould".to_string(),
            ..rec.clone()
        };
        let w = mould.to_wire(Utc::now());
        assert!(w["drawing_id"].is_null() && w["dimension_id"].is_null());
        assert_eq!(w["change"]["from"], "3");
        assert_eq!(w["change"]["to"], "4.25");
        assert!(w["change"]["unit"].is_null());

        // Every state serializes as one of the five words.
        for (s, word) in [
            (RequestState::Pending, "pending"),
            (RequestState::Approved, "approved"),
            (RequestState::Declined, "declined"),
            (RequestState::Used, "used"),
            (RequestState::Expired, "expired"),
        ] {
            assert_eq!(serde_json::to_value(s).unwrap(), word);
        }
    }

    /// The sheet's own label, re-written: same symbol, same decimals; an
    /// inch label in inches; an unfound number from the kind's symbol.
    #[test]
    fn a_dimension_change_is_written_the_way_the_sheet_labels_it() {
        let c = dimension_change("radius", "R5", "mm", 5.0, 3.5);
        assert_eq!((c.from.as_str(), c.to.as_str()), ("R5", "R4"));
        let c = dimension_change("radius", "R5.0", "mm", 5.0, 3.5);
        assert_eq!(c.to, "R3.5");
        let c = dimension_change("diameter", "2× Ø6.00", "mm", 6.0, 8.0);
        assert_eq!(c.to, "2× Ø8.00", "the count is not the size");
        let c = dimension_change("length", "1.000", "mm", 25.4, 50.8);
        assert_eq!((c.to.as_str(), c.unit.as_deref()), ("2.000", Some("in")));
        let c = dimension_change("diameter", "", "mm", 6.0, 8.0);
        assert_eq!((c.from.as_str(), c.to.as_str()), ("Ø6", "Ø8"));
    }

    /// A pending request lapses after a day; an approved one an hour after it
    /// was approved; the first decision stands.
    #[test]
    fn lapse_is_computed_from_the_recorded_times() {
        let t0 = Utc::now();
        let mut rec = ApprovalRecord {
            id: Uuid::new_v4(),
            action: "mould".to_string(),
            binding: Binding::Parameter {
                branch: "main".to_string(),
                target_event_id: Uuid::new_v4(),
                parameter: "radius".to_string(),
            },
            value: Some(4.0),
            change: None,
            summary: String::new(),
            requested_by: Requester {
                agent: "Claude".to_string(),
                user_id: "u".to_string(),
            },
            requested_at: t0,
            requested: true,
            decided: None,
            used_at: None,
            model_state: None,
        };
        assert_eq!(rec.state(t0), RequestState::Pending);
        assert_eq!(
            rec.state(t0 + chrono::Duration::hours(25)),
            RequestState::Expired
        );
        rec.decided = Some(Decided {
            approved: true,
            approval_id: Some(Uuid::new_v4()),
            by: "varun".to_string(),
            at: t0,
            note: None,
        });
        assert_eq!(rec.state(t0), RequestState::Approved);
        assert_eq!(
            rec.state(t0 + chrono::Duration::minutes(61)),
            RequestState::Expired
        );
        rec.used_at = Some(t0);
        assert_eq!(rec.state(t0), RequestState::Used);
    }
}
