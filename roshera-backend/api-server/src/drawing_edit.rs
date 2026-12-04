//! Editing a drawing dimension edits the part.
//!
//! `POST /api/drawings/{id}/dimensions/{dim_id}` with `{ "value": <new> }`:
//! the dimension's persistent id is resolved to the ONE recorded parameter
//! that drives it (measured by probing replays —
//! [`timeline_engine::dimension_drive`]), the parameter value that makes the
//! dimension read `value` is solved and verified on a scratch replay, and the
//! change is committed through the same `param.mould` path as
//! `POST /api/timeline/mould` — so the part rebuilds, downstream features
//! re-derive, the registered drawing regenerates in place, and an edit that
//! breaks the part is refused there with its certificate.
//!
//! Refused, never approximated: a dimension with no persistent id, one no
//! recorded parameter drives (an imported part's), one several drive, and a
//! size the part cannot take.
//!
//! Both routes ask the drawing policy (`crate::policy`) before they commit.
//! Changing a part's value is a person's decision: an AGENT's edit that moves
//! the value is refused (`authority.agent_value_needs_human`) unless it
//! presents a person's approval of exactly that change. The refusal opens an
//! approval request (`approval.requested`) and answers its id; the person
//! approves it in the app; the agent retries with `approval_request_id`
//! (single use, recorded `approval.used`). A person's direct approval
//! (`POST /api/approvals`) is presented as `approval_id`.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Json,
    Extension,
};
use serde::Deserialize;
use uuid::Uuid;

use timeline_engine::dimension_drive::{
    plan_dimension_edit, DimensionEditRefusal, DriveResolution,
};
use timeline_engine::BranchId;

use crate::auth_middleware::AuthInfo;
use crate::drawing_mgr::{resolve_owner_model, RecordedOperationDrawingExt};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::handlers::timeline::{mould_parameter, MouldRequest};
use crate::policy::approvals::{self, Binding, ValueChange};
use crate::policy::sheet::{change_facts, feedback, SheetReading};
use crate::policy::{DrawingAction, Principal, Resource};
use crate::AppState;
use geometry_engine::drawing::SheetReadbackCertificate;

/// Body of `POST /api/drawings/{id}/dimensions/{dim_id}`.
#[derive(Debug, Deserialize)]
pub struct EditDimensionRequest {
    /// The size the dimension should read (mm, or degrees for an angle).
    pub value: f64,
    /// A person's direct approval of exactly this change (`POST
    /// /api/approvals`), presented by an agent. A person's own edit needs
    /// none.
    #[serde(default)]
    pub approval_id: Option<Uuid>,
    /// An approval request a person approved (the id a refusal of this
    /// change answered), presented by the agent retrying it.
    #[serde(default)]
    pub approval_request_id: Option<Uuid>,
}

/// The registered sheet and its certificate against its owner model, or why
/// there are none. The feedback of a value edit is best effort: the edit
/// itself is gated by the mould's own soundness check, not by this reading.
async fn sheet_and_certificate(
    state: &AppState,
    id: Uuid,
) -> Result<(geometry_engine::drawing::Drawing, SheetReadbackCertificate), String> {
    let (owner, handle) = state
        .drawings
        .get_with_owner(&id)
        .ok_or_else(|| format!("drawing {id} is no longer registered"))?;
    let model = resolve_owner_model(state, &owner)
        .await
        .ok_or_else(|| format!("drawing {id}'s owner does not resolve"))?;
    let drawing = handle.read().await.clone();
    crate::drawing_mgr::certify_off_lock(model, drawing.clone())
        .await
        .map(|cert| (drawing, cert))
        .map_err(|e| e.error)
}

fn refusal(code: ErrorCode, message: String, gate: &str, details: serde_json::Value) -> ApiError {
    let mut d = details;
    if let Some(obj) = d.as_object_mut() {
        obj.insert("gate".to_string(), serde_json::json!(gate));
    }
    ApiError::new(code, message).with_details(d)
}

/// Drivers already found, keyed by the history they were found on (event
/// count + last event id) and the dimension's persistent id. A resolution is
/// only ever reused on the SAME history: any new event changes the key.
static DRIVER_CACHE: std::sync::LazyLock<
    dashmap::DashMap<(String, String), timeline_engine::dimension_drive::DriveResolution>,
> = std::sync::LazyLock::new(dashmap::DashMap::new);

fn history_key(events: &[timeline_engine::TimelineEvent]) -> String {
    let last = events
        .last()
        .map(|e| e.id.0.to_string())
        .unwrap_or_default();
    format!("{}:{last}", events.len())
}

/// The main branch's APPLIED events, drained and in order: what the live
/// part is built from (an undone tail is not the part), the same history the
/// edit plans against, so a driver found here is the one the edit reuses.
async fn main_events(state: &AppState) -> Result<Vec<timeline_engine::TimelineEvent>, ApiError> {
    let _ = state.timeline_recorder.settle().await;
    let timeline = state.timeline.read().await;
    let history_error = |e: timeline_engine::TimelineError| {
        ApiError::new(
            ErrorCode::KernelError,
            format!("the history could not be read: {e}"),
        )
    };
    let mut all = timeline
        .get_branch_events(&BranchId::main(), None, None)
        .map_err(history_error)?;
    all.sort_by_key(|e| e.sequence_number);
    let applied = timeline
        .applied_count(&BranchId::main())
        .map_err(history_error)? as usize;
    all.truncate(applied);
    Ok(all)
}

/// `GET /api/drawings/{id}/dimensions/{dim_id}/driver` -- what changes when
/// this dimension changes: the recorded parameter (and any linked members of
/// the same feature), or why none can. The app asks when a dimension is
/// selected, so the search runs while the new value is typed and the edit
/// itself only solves.
pub async fn dimension_driver(
    State(state): State<AppState>,
    Path((id, dim_id)): Path<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let handle = state.drawings.get(&id).ok_or_else(|| {
        ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
    })?;
    let pid = {
        let drawing = handle.read().await;
        drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .find(|d| d.id == dim_id)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("drawing {id} has no dimension {dim_id}"),
                )
            })?
            .pid
            .clone()
    };
    let Some(pid) = pid else {
        return Ok(Json(serde_json::json!({
            "dimension": dim_id,
            "cached": false,
            "resolution": {
                "verdict": "reference_only",
                "current": null,
                "reason": "this dimension has no persistent identity; it is reference-only",
            },
        })));
    };
    let events = main_events(&state).await?;
    let key = (history_key(&events), pid.clone());
    if let Some(hit) = DRIVER_CACHE.get(&key) {
        return Ok(Json(serde_json::json!({
            "dimension": dim_id, "cached": true, "resolution": hit.value().clone(),
        })));
    }
    let pid_for_search = pid.clone();
    // From the frame cache: the current history is usually already shot, so
    // only the probes cost anything.
    let frames = std::sync::Arc::clone(&state.frames);
    let started = std::time::Instant::now();
    let resolution = tokio::task::spawn_blocking(move || {
        timeline_engine::dimension_drive::resolve_dimension_driver_in(
            &events,
            &pid_for_search,
            &frames,
        )
    })
    .await
    .map_err(|e| {
        ApiError::new(
            ErrorCode::KernelError,
            format!("the driver search stopped: {e}"),
        )
    })?;
    let (resolution, stats) = resolution;
    tracing::info!(
        target: "drawings.dimension_edit",
        search_ms = started.elapsed().as_millis() as u64,
        parameters_probed = stats.parameters_probed,
        events_reexecuted = stats.events_reexecuted,
        geometry_events_reused = stats.geometry_events_reused,
        "driver search timings"
    );
    DRIVER_CACHE.insert(key, resolution.clone());
    Ok(Json(serde_json::json!({
        "dimension": dim_id, "cached": false, "resolution": resolution,
    })))
}

/// `POST /api/drawings/{id}/dimensions/{dim_id}` — set a dimension's size by
/// editing the parameter that drives it.
///
/// The plan is made first (the kernel's candidate: which parameter moves, to
/// what); then the policy decides on its facts (`changes_value` from the
/// plan, `human_confirmed` from a valid approval); only then is the mould
/// committed, with the decision recorded on its `param.mould` event.
pub async fn edit_dimension(
    State(state): State<AppState>,
    Path((id, dim_id)): Path<(Uuid, String)>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<EditDimensionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    if !req.value.is_finite() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "value must be a finite number",
        ));
    }
    let handle = state.drawings.get(&id).ok_or_else(|| {
        ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
    })?;
    let (pid, from, kind, label, unit, sheet_name) = {
        let drawing = handle.read().await;
        let dim = drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .find(|d| d.id == dim_id)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("drawing {id} has no dimension {dim_id}"),
                )
            })?;
        let pid = dim.pid.clone().ok_or_else(|| {
            refusal(
                ErrorCode::InvalidParameter,
                format!(
                    "dimension {dim_id} has no persistent identity, so no recorded parameter can be \
                     traced to it; it is reference-only"
                ),
                "dimension_unprovenanced",
                serde_json::json!({ "dimension": dim_id }),
            )
        })?;
        (
            pid,
            dim.value,
            dim.kind.clone(),
            dim.label.clone(),
            dim.unit.clone(),
            drawing.name.clone(),
        )
    };

    let branch_id = BranchId::main();
    let _ = state.timeline_recorder.settle().await;
    // The APPLIED history: what the live part is built from. An undone tail
    // is not the part -- planned against it, an edit after an undo read the
    // undone value as the current one ("8 is no change" with the bore back
    // at 6), and was allowed as a no-op without a person's approval.
    let events = {
        let timeline = state.timeline.read().await;
        let history_error = |e: timeline_engine::TimelineError| {
            ApiError::new(
                ErrorCode::KernelError,
                format!("the history could not be read: {e}"),
            )
        };
        let mut all = timeline
            .get_branch_events(&branch_id, None, None)
            .map_err(history_error)?;
        all.sort_by_key(|e| e.sequence_number);
        let applied = timeline.applied_count(&branch_id).map_err(history_error)? as usize;
        all.truncate(applied);
        all
    };

    let target = req.value;
    let started = std::time::Instant::now();
    let pid_for_plan = pid.clone();
    // A driver found when the dimension was selected, on THIS history, is
    // reused: the edit then only solves.
    let cached = DRIVER_CACHE
        .get(&(history_key(&events), pid.clone()))
        .map(|r| r.value().clone());
    let driver_cached = cached.is_some();
    let frames = std::sync::Arc::clone(&state.frames);
    let plan = tokio::task::spawn_blocking(move || match cached {
        Some(resolution) => timeline_engine::dimension_drive::plan_dimension_edit_with_frames(
            &events,
            &pid_for_plan,
            target,
            resolution,
            &frames,
        ),
        None => plan_dimension_edit(&events, &pid_for_plan, target),
    })
    .await
    .map_err(|e| {
        ApiError::new(
            ErrorCode::KernelError,
            format!("the edit planner stopped: {e}"),
        )
    })?;

    let plan = match plan {
        Ok(plan) => plan,
        Err(DimensionEditRefusal::NotDriven { resolution }) => {
            let (gate, message) = match &resolution {
                DriveResolution::ReferenceOnly { .. } => (
                    "dimension_reference_only",
                    format!("no recorded parameter drives dimension {dim_id}; it is reference-only"),
                ),
                DriveResolution::Ambiguous { drivers, .. } => (
                    "dimension_ambiguous",
                    format!(
                        "{} recorded parameters drive dimension {dim_id}; edit one of them directly \
                         (POST /api/timeline/mould)",
                        drivers.len()
                    ),
                ),
                DriveResolution::Undecided { reason, .. } => (
                    "dimension_undecided",
                    format!("what drives dimension {dim_id} could not be decided: {reason}"),
                ),
                DriveResolution::Driven { .. } => ("dimension_undecided", "unexpected verdict".to_string()),
            };
            return Err(refusal(
                ErrorCode::InvalidParameter,
                message,
                gate,
                serde_json::json!({ "dimension": dim_id, "resolution": resolution }),
            ));
        }
        Err(DimensionEditRefusal::Unreachable { reason, closest }) => {
            return Err(refusal(
                ErrorCode::InvalidParameter,
                format!("dimension {dim_id} cannot be set to {target}: {reason}"),
                "dimension_unreachable",
                serde_json::json!({ "dimension": dim_id, "requested": target, "closest": closest }),
            ));
        }
    };

    let planned_at = started.elapsed();

    // The policy, on the plan's facts. A value the plan leaves where it is
    // changes nothing; anything else is the part's value moving. A refusal
    // for want of a person opens the approval request and answers its id.
    let changes_value = (plan.new_parameter_value - plan.driver.value).abs()
        > 1e-9 * plan.driver.value.abs().max(1.0);
    let change = approvals::dimension_change(&kind, &label, &unit, from, target);
    let grant = approvals::decide_value_change(
        &state,
        &principal,
        ValueChange {
            action: DrawingAction::SetDimension,
            binding: Binding::Dimension {
                drawing_id: id,
                dimension_id: dim_id.clone(),
                pid: Some(pid.clone()),
            },
            value: target,
            changes_value,
            summary: format!(
                "{kind} {} to {} on sheet '{sheet_name}' (changes the part: {}.{})",
                change.from, change.to, plan.driver.command, plan.driver.parameter
            ),
            change: Some(change),
            approval_id: req.approval_id,
            approval_request_id: req.approval_request_id,
        },
    )
    .await?;
    let decision = grant.decision.clone();
    let before = sheet_and_certificate(&state, id).await;

    let (status, Json(mould)) = mould_parameter(
        State(state.clone()),
        Json(MouldRequest {
            session_id: None,
            branch_id: Some("main".to_string()),
            target_event_id: Some(plan.driver.target_event_id.to_string()),
            parameter: Some(plan.driver.parameter.clone()),
            name: None,
            value: plan.new_parameter_value,
            // Every member of the feature moves with the driver.
            linked: plan
                .driver
                .linked
                .iter()
                .map(|l| crate::handlers::timeline::LinkedMould {
                    target_event_id: l.target_event_id.to_string(),
                    parameter: l.parameter.clone(),
                })
                .collect(),
            policy: Some(decision.facet()),
            // Decided above (on this sheet dimension): the approval, if any,
            // was already checked and is spent below.
            approval_request_id: None,
        }),
    )
    .await
    .map_err(|s| {
        ApiError::new(
            ErrorCode::KernelError,
            format!("the mould failed with status {s}"),
        )
    })?;
    if status != StatusCode::OK {
        return Err(refusal(
            ErrorCode::InvalidParameter,
            format!(
                "the part refused the edit: {}",
                mould["reason"].as_str().unwrap_or("see details")
            ),
            "dimension_edit_refused_by_part",
            serde_json::json!({ "dimension": dim_id, "mould": mould }),
        ));
    }

    // Where a sheet dimension edit spends its time (engineers wait on it).
    tracing::info!(
        target: "drawings.dimension_edit",
        driver_cached,
        plan_ms = planned_at.as_millis() as u64,
        mould_ms = (started.elapsed() - planned_at).as_millis() as u64,
        total_ms = started.elapsed().as_millis() as u64,
        "dimension edit timings"
    );
    // The approval did its work; it is not good for another change.
    grant.used(
        &state,
        serde_json::json!({ "dimension": dim_id, "pid": pid, "to": target }),
    );
    // Read the regenerated sheet back: the dimension, by its persistent id.
    // The mould re-registers the sheet, so it is looked up again.
    let handle = state.drawings.get(&id).unwrap_or(handle);
    let shown = {
        let drawing = handle.read().await;
        drawing
            .views
            .iter()
            .flat_map(|v| v.dimensions.iter())
            .find(|d| d.pid.as_deref() == Some(pid.as_str()))
            .map(|d| d.value)
    };
    // What the edit did to the sheet, when both readings exist: its
    // certificate (`feedback`), and its certificate, issues and score
    // (`delta`).
    let (sheet_feedback, report) = match (before, sheet_and_certificate(&state, id).await) {
        (Ok((db, cb)), Ok((da, ca))) => (
            feedback(&SheetReading::of(&cb), &SheetReading::of(&ca)),
            crate::drawing_composition::report_change(
                &state,
                id,
                db,
                da,
                crate::drawing_composition::Certificates::read(cb, ca),
            )
            .await,
        ),
        (Err(why), _) | (_, Err(why)) => (
            serde_json::json!({ "unavailable": true, "reason": why }),
            crate::drawing_composition::ChangeReport::unavailable(why),
        ),
    };

    let mut answer = serde_json::json!({
        "policy": decision.facet(),
        "feedback": sheet_feedback,
        "success": true,
        "dimension": { "id": dim_id, "pid": pid, "from": from, "to": target, "sheet_value": shown },
        "driver": {
            "event_id": plan.driver.target_event_id,
            "sequence": plan.driver.target_sequence,
            "command": plan.driver.command,
            "parameter": plan.driver.parameter,
            "from_value": plan.driver.value,
            "new_value": plan.new_parameter_value,
            "gain": plan.driver.gain,
            "linked": plan.driver.linked,
        },
        "mould": mould,
        "driver_cached": driver_cached,
    });
    report.attach(&mut answer);
    Ok(Json(answer))
}

/// Body of `PATCH /api/drawings/{id}/projection`.
#[derive(Debug, Deserialize)]
pub struct SetProjectionRequest {
    /// `"first"` or `"third"`.
    pub projection: geometry_engine::drawing::ProjectionAngle,
}

/// `PATCH /api/drawings/{id}/projection` — lay the sheet out first- or
/// third-angle. The sheet is re-placed in place (name, title block, scale and
/// dimensions are kept; the symbol and note follow) and the switch is recorded,
/// so a sheet regenerated by a later part edit keeps it.
pub async fn set_projection(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<crate::policy::WaiverQuery>,
    Json(req): Json<SetProjectionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (owner, handle) = state.drawings.get_with_owner(&id).ok_or_else(|| {
        ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
    })?;
    // The facts are the certificate of the sheet before and of the
    // candidate, against the drawing's own model: without it none can be
    // read, and no change is authorized on facts nobody measured.
    let model = resolve_owner_model(&state, &owner)
        .await
        .ok_or_else(|| ApiError::drawing_owner_unresolvable(id, &owner))?;
    let current = handle.read().await.clone();
    let mut candidate = current.clone();
    geometry_engine::drawing::set_projection(&mut candidate, req.projection).map_err(|reason| {
        refusal(
            ErrorCode::InvalidParameter,
            format!("drawing {id} cannot be re-arranged: {reason}"),
            "projection_not_switchable",
            serde_json::json!({ "drawing": id }),
        )
    })?;
    let (before, cert_before) = SheetReading::certify(model.clone(), &current).await?;
    let (after, cert_after) = SheetReading::certify(model, &candidate).await?;
    let decision = crate::policy::authorize_sheet(
        &state,
        &principal,
        DrawingAction::SetProjection,
        &Resource::Sheet(id),
        change_facts(&before, &after, false, false),
        waiver.reason(),
    )?;
    let quality = geometry_engine::drawing::verify_drawing(&candidate);
    let switched = candidate.clone();
    *handle.write().await = candidate;
    state.drawings.record_event(
        decision.stamp(
            geometry_engine::operations::recorder::RecordedOperation::new("drawing.set_projection")
                .with_parameters(serde_json::json!({ "projection": req.projection }))
                .with_input_drawing(id)
                .with_output_drawing(id),
        ),
    );
    let mut answer = serde_json::json!({
        "success": true,
        "id": id,
        "projection": req.projection,
        "quality": quality,
        "feedback": feedback(&before, &after),
        "policy": decision.facet(),
    });
    crate::drawing_composition::report_change(
        &state,
        id,
        current,
        switched,
        crate::drawing_composition::Certificates::read(cert_before, cert_after),
    )
    .await
    .attach(&mut answer);
    Ok(Json(answer))
}
