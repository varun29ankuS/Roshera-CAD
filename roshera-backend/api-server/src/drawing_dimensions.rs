//! The agent's dimensioning tools on a sheet (drawing tools slice 2, section
//! C of vault `specs/2026-12-03-drawing-tools-complete.md`): it chooses WHAT
//! to dimension and WHERE; the kernel measures every number
//! (`geometry_engine::drawing::added_dimension`). No route here takes a value
//! for a measured dimension.
//!
//! | route | Cedar action | MCP tool |
//! |---|---|---|
//! | `POST   /api/drawings/{id}/added-dimensions` (`dimension`, a callout too) | `add_dimension` | `drawing_add_dimension` |
//! | `POST   /api/drawings/{id}/added-dimensions` (`group`) | `add_dimension` | `drawing_add_dimension_group` |
//! | `PATCH  /api/drawings/{id}/added-dimensions/{dim}` | `reattach_dimension` | `drawing_reattach_dimension` |
//! | `DELETE /api/drawings/{id}/added-dimensions/{dim}` | `delete_dimension` | `drawing_delete_added_dimension` |
//! | `POST   /api/drawings/{id}/dimensions/{dim}/restore` | `restore_dimension` | `drawing_restore_dimension` |
//! | `GET    /api/drawings/{id}/suppressed-dimensions` | (a read) | `drawing_suppressed_dimensions` |
//! | `POST   /api/drawings/{id}/restyle` | `restyle_dimensions` | `drawing_restyle_dimensions` |
//! | `POST   /api/drawings/{id}/count` | `count_dimensions` | `drawing_count_dimensions` |
//!
//! Every change follows the policy's five steps (`crate::policy`): the
//! kernel plans the candidate sheet on a copy, against the drawing's own
//! model; the facts of both sheets come from their certificates; the Cedar
//! policy decides; the certificate gate refuses a sheet that would go
//! unsound or stop stating a value it stated
//! (`geometry_engine::drawing::certificate_gate`); then the candidate
//! replaces the sheet and ONE `drawing.layout.update` event records the
//! change's `LayoutEdit` -- so one undo takes it back and a rebuilt sheet
//! replays it (`timeline_engine::drawing_history`, which measures the added
//! dimensions again on the part as it stands). The answer carries the
//! slice-1 `delta` and `warning` (`drawing_composition`).

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::HeaderMap,
    response::Json,
    Extension,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use geometry_engine::drawing::added_dimension::{
    plan_add, plan_add_group, plan_count, plan_delete, plan_reattach, plan_restore, plan_restyle,
    suppressed_dimensions, Along, CountMode, DimensionPlan, DimensionRefusal, DimensionRequest,
    FeaturePick, GroupStyle, ReattachRequest, RestyleRequest,
};
use geometry_engine::drawing::{
    certificate_gate, certify_drawing, dimension_ink, Drawing, SheetReadbackCertificate,
    LAYOUT_UPDATE_EVENT,
};
use geometry_engine::operations::recorder::RecordedOperation;
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::topology_builder::BRepModel;

use crate::auth_middleware::AuthInfo;
use crate::drawing_mgr::{resolve_owner_model, RecordedOperationDrawingExt};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::policy::sheet::{change_facts, feedback, SheetReading};
use crate::policy::{DrawingAction, Principal, Resource, WaiverQuery};
use crate::AppState;

fn drawing_not_found(id: Uuid) -> ApiError {
    ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
}

/// A kernel refusal on the wire: its stable reason, under one gate.
fn refused(drawing: Uuid, verb: &str, r: DimensionRefusal) -> ApiError {
    let code = match r.reason {
        "no_such_dimension" | "no_such_view" => ErrorCode::SolidNotFound,
        _ => ErrorCode::InvalidParameter,
    };
    ApiError::new(code, r.message.clone()).with_details(json!({
        "gate": "dimension_tool",
        "reason": r.reason,
        "verb": verb,
        "drawing_id": drawing,
    }))
}

/// The certificate fields a client shows after a change.
fn certificate_summary(c: &SheetReadbackCertificate) -> Value {
    json!({
        "sound": c.sound,
        "complete": c.complete,
        "counts": c.counts,
        "omission_summary": c.omission_summary,
        "station_completeness": c.station_completeness.as_ref().map(|s| &s.summary),
    })
}

/// One dimension as the sheet now inks it, for the answer.
fn dimension_line(d: &Drawing, id: &str) -> Value {
    let Some((view, dim)) = d.views.iter().find_map(|v| {
        v.dimensions
            .iter()
            .find(|x| x.id == id)
            .map(|x| (v.name.as_str(), x))
    }) else {
        return json!({ "id": id, "on_sheet": false });
    };
    let edit = dim.key.as_ref().and_then(|k| d.dimension_edits.get(k));
    let ink = dimension_ink(dim, edit, d.document_unit);
    json!({
        "id": dim.id,
        "key": dim.key,
        "view": view,
        "kind": dim.kind,
        "value": dim.value,
        "unit": dim.unit,
        "label": dim.label,
        "ink": ink.label,
        "faces": dim.entities,
        "added": dim.key.as_ref().is_some_and(|k| d.added_dimensions.contains_key(k)),
        "edit": edit,
    })
}

/// What a change is told about its subject, for the policy.
struct Subject {
    action: DrawingAction,
    resource: Resource,
    verb: &'static str,
}

/// Plan a change with the kernel on a copy of the sheet, against the
/// drawing's own model; decide it (Cedar policy, then the certificate gate);
/// commit and record it as one `drawing.layout.update` event; answer with
/// what it did and the slice-1 delta.
async fn apply<F>(
    state: AppState,
    id: Uuid,
    principal: Principal,
    waiver: WaiverQuery,
    subject: Subject,
    request: Value,
    plan: F,
) -> Result<Json<Value>, ApiError>
where
    F: FnOnce(&BRepModel, &Drawing) -> Result<DimensionPlan, DimensionRefusal> + Send + 'static,
{
    let (owner, handle) = state
        .drawings
        .get_with_owner(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    // The kernel measures on the drawing's own model; without it nothing can
    // be measured, so nothing is changed.
    let model = resolve_owner_model(&state, &owner)
        .await
        .ok_or_else(|| ApiError::drawing_owner_unresolvable(id, &owner))?;

    // Plan, certify, decide and commit under the sheet's one write lock, as
    // the annotate route does: two changes of one sheet apply one after the
    // other, each to the sheet the other left.
    let mut sheet = handle.write().await;
    let before = sheet.clone();
    let snap = {
        let m = model.read().await;
        ModelSnapshot::take(&m)
    };
    let verb = subject.verb;
    let planned = {
        let before = before.clone();
        tokio::task::spawn_blocking(move || {
            let mut owned = BRepModel::new();
            snap.restore(&mut owned);
            let plan = plan(&owned, &before)?;
            let cert_before = certify_drawing(&owned, &before);
            let cert_after = certify_drawing(&owned, &plan.drawing);
            Ok::<_, DimensionRefusal>((plan, cert_before, cert_after))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::KernelError, "the dimension tool stopped"))?
    };
    let (plan, cert_before, cert_after) = planned.map_err(|r| refused(id, verb, r))?;

    let reading_before = SheetReading::of(&cert_before);
    let reading_after = SheetReading::of(&cert_after);
    let decision = crate::policy::authorize_sheet(
        &state,
        &principal,
        subject.action,
        &subject.resource,
        change_facts(&reading_before, &reading_after, false, false),
        waiver.reason(),
    )?;
    certificate_gate(&cert_before, &cert_after).map_err(|r| {
        ApiError::new(ErrorCode::LayoutVerbRefused, r.message).with_details(json!({
            "gate": "dimension_tool",
            "reason": r.reason,
            "verb": verb,
            "drawing_id": id,
        }))
    })?;

    let after = plan.drawing.clone();
    *sheet = plan.drawing;
    // Recorded before the lock is released: the history holds the changes in
    // the order they were applied.
    state.drawings.record_event(
        decision.stamp(
            RecordedOperation::new(LAYOUT_UPDATE_EVENT)
                .with_parameters(json!({
                    "verb": verb,
                    "request": request,
                    "edit": plan.edit,
                    "done": plan.done,
                }))
                .with_input_drawing(id)
                .with_output_drawing(id),
        ),
    );
    drop(sheet);

    let mut answer = json!({
        "success": true,
        "drawing_id": id,
        "verb": verb,
        "done": plan.done,
        "dimensions": plan.dimensions.iter().map(|d| dimension_line(&after, d)).collect::<Vec<_>>(),
        "certificate": certificate_summary(&cert_after),
        "feedback": feedback(&reading_before, &reading_after),
        "policy": decision.facet(),
    });
    crate::drawing_composition::report_change(
        &state,
        id,
        before,
        after,
        crate::drawing_composition::Certificates::read(cert_before, cert_after),
    )
    .await
    .attach(&mut answer);
    Ok(Json(answer))
}

fn body<T: for<'de> Deserialize<'de>>(
    raw: Result<Json<Value>, JsonRejection>,
    what: &str,
) -> Result<(T, Value), ApiError> {
    let Json(raw) = raw.map_err(|e| ApiError::new(ErrorCode::InvalidParameter, e.body_text()))?;
    let parsed = serde_json::from_value::<T>(raw.clone())
        .map_err(|e| ApiError::new(ErrorCode::InvalidParameter, format!("not {what}: {e}")))?;
    Ok((parsed, raw))
}

/// A group of linear dimensions from one datum feature.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupBody {
    pub datum: FeaturePick,
    pub features: Vec<FeaturePick>,
    pub along: Along,
    pub style: GroupStyle,
}

/// Body of `POST /api/drawings/{id}/added-dimensions`: the view, and either
/// one dimension or a group.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddBody {
    pub view: String,
    #[serde(default)]
    pub dimension: Option<DimensionRequest>,
    #[serde(default)]
    pub group: Option<GroupBody>,
}

fn who(principal: &Principal) -> String {
    principal
        .agent
        .clone()
        .unwrap_or_else(|| principal.user_id.clone())
}

/// `POST /api/drawings/{id}/added-dimensions` -- add a dimension (linear,
/// diameter, radius, angle, cone angle, arc length, a recognised callout) or
/// a group (baseline, chain, ordinate) to a view. Measured by the kernel.
pub async fn add_dimension(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<AddBody>(raw, "a dimension to add")?;
    let by = who(&principal);
    let subject = Subject {
        action: DrawingAction::AddDimension,
        resource: Resource::Sheet(id),
        verb: if req.group.is_some() {
            "add_dimension_group"
        } else {
            "add_dimension"
        },
    };
    match (req.dimension, req.group) {
        (Some(dimension), None) => {
            let view = req.view;
            apply(state, id, principal, waiver.0, subject, raw, move |m, d| {
                plan_add(m, d, &view, &dimension, &by)
            })
            .await
        }
        (None, Some(g)) => {
            let view = req.view;
            apply(state, id, principal, waiver.0, subject, raw, move |m, d| {
                plan_add_group(m, d, &view, &g.datum, &g.features, g.along, g.style, &by)
            })
            .await
        }
        _ => Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "give one dimension (`dimension`) or one group (`group`)",
        )),
    }
}

/// `PATCH /api/drawings/{id}/added-dimensions/{dim}` -- point an added
/// dimension at other features of the same kind; re-measured.
pub async fn reattach_dimension(
    State(state): State<AppState>,
    Path((id, dim)): Path<(Uuid, String)>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<ReattachRequest>(raw, "the features to reattach to")?;
    let subject = Subject {
        action: DrawingAction::ReattachDimension,
        resource: Resource::Dimension(id, dim.clone()),
        verb: "reattach_dimension",
    };
    apply(state, id, principal, waiver.0, subject, raw, move |m, d| {
        plan_reattach(m, d, &dim, &req)
    })
    .await
}

/// `DELETE /api/drawings/{id}/added-dimensions/{dim}` -- take an ADDED
/// dimension off the sheet for good (an automatic one is refused: it is the
/// model's, taken off by a signed suppression).
pub async fn delete_dimension(
    State(state): State<AppState>,
    Path((id, dim)): Path<(Uuid, String)>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let subject = Subject {
        action: DrawingAction::DeleteDimension,
        resource: Resource::Dimension(id, dim.clone()),
        verb: "delete_dimension",
    };
    let raw = json!({ "dimension": dim });
    apply(state, id, principal, waiver.0, subject, raw, move |_, d| {
        plan_delete(d, &dim)
    })
    .await
}

/// `POST /api/drawings/{id}/dimensions/{dim}/restore` -- bring back a
/// suppressed dimension.
pub async fn restore_dimension(
    State(state): State<AppState>,
    Path((id, dim)): Path<(Uuid, String)>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let subject = Subject {
        action: DrawingAction::RestoreDimension,
        resource: Resource::Dimension(id, dim.clone()),
        verb: "restore_dimension",
    };
    let raw = json!({ "dimension": dim });
    apply(state, id, principal, waiver.0, subject, raw, move |_, d| {
        plan_restore(d, &dim)
    })
    .await
}

/// `GET /api/drawings/{id}/suppressed-dimensions` -- every dimension taken
/// off the sheet by a signed suppression: who, why, and the id to restore.
pub async fn list_suppressed(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let handle = state
        .drawings
        .get(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let drawing = handle.read().await.clone();
    let listed = suppressed_dimensions(&drawing);
    Ok(Json(json!({
        "drawing_id": id,
        "count": listed.len(),
        "suppressed": listed,
    })))
}

/// `POST /api/drawings/{id}/restyle` -- state a group of locations as
/// baseline, chain or ordinate.
pub async fn restyle_dimensions(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<RestyleRequest>(raw, "a restyle")?;
    let subject = Subject {
        action: DrawingAction::RestyleDimensions,
        resource: Resource::Sheet(id),
        verb: "restyle_dimensions",
    };
    apply(state, id, principal, waiver.0, subject, raw, move |m, d| {
        plan_restyle(m, d, &req)
    })
    .await
}

/// Body of `POST /api/drawings/{id}/count`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountBody {
    pub dimensions: Vec<String>,
    pub mode: CountMode,
}

/// `POST /api/drawings/{id}/count` -- state equal features once with their
/// count ("4× R5"), or one by one again.
pub async fn count_dimensions(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<CountBody>(raw, "a count")?;
    let subject = Subject {
        action: DrawingAction::CountDimensions,
        resource: Resource::Sheet(id),
        verb: match req.mode {
            CountMode::Count => "count_dimensions",
            CountMode::Uncount => "uncount_dimensions",
        },
    };
    apply(state, id, principal, waiver.0, subject, raw, move |m, d| {
        plan_count(m, d, &req.dimensions, req.mode)
    })
    .await
}
