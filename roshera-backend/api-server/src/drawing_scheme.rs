//! What a sheet's locations are measured from, chosen by an engineer or an
//! agent (`geometry_engine::drawing::location_scheme`).
//!
//! | route | Cedar action | MCP tool |
//! |---|---|---|
//! | `GET    /api/drawings/{id}/scheme` | (a read) | `drawing_scheme` |
//! | `PATCH  /api/drawings/{id}/scheme` | `set_scheme` | `drawing_scheme` |
//! | `DELETE /api/drawings/{id}/scheme` | `set_scheme` | `drawing_scheme` |
//!
//! A request names the faces the part has now, by number. What is recorded --
//! one `drawing.set_scheme` event -- names them by persistent id, so the sheet
//! follows the part and one undo takes the scheme back. The kernel measures and
//! draws; a scheme that is not so on the part, or that no sheet can show yet,
//! is refused by name before anything is recorded.

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::HeaderMap,
    response::Json,
    Extension,
};
use serde::Deserialize;
use serde_json::{json, Value};
use timeline_engine::replay::{ChosenScheme, DRAWING_SET_SCHEME_KIND};
use uuid::Uuid;

use geometry_engine::drawing::added_dimension::DimensionRefusal;
use geometry_engine::drawing::location_scheme::{plan_scheme, scheme_now, LocationScheme};
use geometry_engine::drawing::{
    certify_drawing, frame_for_drawing, standard_drawing_auto_with_scheme,
    standard_drawing_on_sheet_with_scheme, verify_drawing, Drawing, DrawingIssue,
};
use geometry_engine::operations::recorder::RecordedOperation;
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::topology_builder::BRepModel;

use crate::auth_middleware::AuthInfo;
use crate::drawing_dimensions::{body, certificate_summary, drawing_not_found};
use crate::drawing_mgr::{
    judge, rebuilt_with, resolve_owner_model, sheet_part_and_scale, Judged, Rebuilt,
    RecordedOperationDrawingExt,
};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::policy::{DrawingAction, Principal, WaiverQuery};
use crate::AppState;

/// Body of `PATCH /api/drawings/{id}/scheme`: the scheme by live face numbers.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemeBody {
    pub scheme: LocationScheme<u32>,
}

fn refused(drawing: Uuid, reason: &str, message: String) -> ApiError {
    ApiError::new(ErrorCode::InvalidParameter, message).with_details(json!({
        "gate": "location_scheme",
        "reason": reason,
        "drawing_id": drawing,
    }))
}

fn stopped<E>(_: E) -> ApiError {
    ApiError::new(ErrorCode::KernelError, "the location scheme stopped")
}

/// `GET /api/drawings/{id}/scheme` -- the scheme with its faces as the part
/// numbers them now, and what the finished sheet leaves free or says twice.
pub async fn read_scheme(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (owner, handle) = state
        .drawings
        .get_with_owner(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let model = resolve_owner_model(&state, &owner)
        .await
        .ok_or_else(|| ApiError::drawing_owner_unresolvable(id, &owner))?;
    let sheet = handle.read().await.clone();
    let snap = ModelSnapshot::take(&*model.read().await);
    let answer = tokio::task::spawn_blocking(move || {
        let mut owned = BRepModel::new();
        snap.restore(&mut owned);
        json!({
            "drawing_id": id,
            "scheme": scheme_now(&owned, &sheet),
            "not_applied": sheet.location_scheme.as_ref().and_then(|s| s.not_applied.as_ref()),
            "locations": certify_drawing(&owned, &sheet).locations,
        })
    })
    .await
    .map_err(stopped)?;
    Ok(Json(answer))
}

/// `PATCH /api/drawings/{id}/scheme` -- measure the sheet's locations this way.
pub async fn set_scheme(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, _) = body::<SchemeBody>(raw, "a location scheme")?;
    change(state, id, principal, waiver.0, Some(req.scheme)).await
}

/// `DELETE /api/drawings/{id}/scheme` -- measure from the corner of the part
/// again.
pub async fn clear_scheme(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    change(state, id, principal, waiver.0, None).await
}

/// `before` drawn again from the live part with `scheme`: on its own paper at
/// its own scale when that still fits, else on the paper the search finds.
fn drawn_live(
    owned: &mut BRepModel,
    before: &Drawing,
    scheme: Option<&LocationScheme>,
) -> Result<Drawing, String> {
    let (part, solid, scale) =
        sheet_part_and_scale(before).ok_or("the sheet has no view of a part")?;
    let (_, drawn_frame) = frame_for_drawing(owned, solid);
    let angle = before.projection;
    let same_paper = standard_drawing_on_sheet_with_scheme(
        owned,
        solid,
        part,
        angle,
        before.sheet(),
        scale,
        scheme,
    );
    let mut drawing = same_paper
        .or_else(|_| standard_drawing_auto_with_scheme(owned, solid, part, angle, None, scheme))
        .map_err(|e| e.to_string())?;
    drawing.drawn_frame = drawn_frame;
    drawing.dimension_edits = before.dimension_edits.clone();
    drawing.added_dimensions = before.added_dimensions.clone();
    geometry_engine::drawing::added_dimension::materialize_added_dimensions_in_frame(
        owned,
        &mut drawing,
        None,
    );
    Ok(drawing)
}

/// The layout errors `after` has and `before` did not, one message each: a
/// fault the sheet already had is not the scheme's.
pub(crate) fn new_layout_errors(before: &Drawing, after: &Drawing) -> Vec<String> {
    use geometry_engine::drawing::Severity;
    let errors = |sheet: &Drawing| {
        let mut issues = verify_drawing(sheet).issues;
        issues.retain(|i| i.severity == Severity::Error);
        issues
    };
    let mut had = errors(before);
    let mut now = errors(after);
    now.retain(|issue| {
        let same = |h: &DrawingIssue| h.kind == issue.kind && h.view == issue.view;
        match had.iter().position(same) {
            Some(at) => {
                had.swap_remove(at);
                false
            }
            None => true,
        }
    });
    now.into_iter().map(|i| i.message).collect()
}

async fn change(
    state: AppState,
    id: Uuid,
    principal: Principal,
    waiver: WaiverQuery,
    asked: Option<LocationScheme<u32>>,
) -> Result<Json<Value>, ApiError> {
    let (owner, handle) = state
        .drawings
        .get_with_owner(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let model = resolve_owner_model(&state, &owner)
        .await
        .ok_or_else(|| ApiError::drawing_owner_unresolvable(id, &owner))?;
    // Held to the end: two changes of one sheet apply one after the other.
    let mut held = handle.write().await;
    let before = held.clone();
    if asked.is_none() && before.location_scheme.is_none() {
        return Err(refused(
            id,
            "no_scheme",
            "the sheet has no location scheme: it is measured from the corner of the part"
                .to_string(),
        ));
    }

    let snap = ModelSnapshot::take(&*model.read().await);
    let sheet = before.clone();
    let planned = tokio::task::spawn_blocking(move || {
        let mut owned = BRepModel::new();
        snap.restore(&mut owned);
        let scheme = asked.map(|s| plan_scheme(&owned, &sheet, &s)).transpose()?;
        Ok::<_, DimensionRefusal>((drawn_live(&mut owned, &sheet, scheme.as_ref()), scheme))
    })
    .await
    .map_err(stopped)?;
    let (live, scheme) = planned.map_err(|r| refused(id, r.reason, r.message))?;
    let live = live.map_err(|why| refused(id, "sheet_not_drawn", why))?;

    let parameters = serde_json::to_value(ChosenScheme {
        scheme: scheme.clone(),
    })
    .map_err(stopped)?;
    let op = RecordedOperation::new(DRAWING_SET_SCHEME_KIND)
        .with_parameters(parameters)
        .with_input_drawing(id)
        .with_output_drawing(id);
    // A part made outside the recorded history replays to nothing: the sheet
    // drawn from the live part stands. A history that rebuilds the sheet and
    // cannot apply the scheme would lose it at the next restart: refused below.
    let applied = |d: &Drawing| d.location_scheme.as_ref().map(|on| &on.scheme) == scheme.as_ref();
    let Rebuilt {
        sheet: after,
        from_history,
        not_applied,
    } = rebuilt_with(&state, id, &op, &before, live, applied).await;
    let why = after
        .location_scheme
        .as_ref()
        .and_then(|s| s.not_applied.clone());
    if let Some(why) = why {
        return Err(refused(id, "scheme_not_drawable", why));
    }
    let faults = new_layout_errors(&before, &after);
    if !faults.is_empty() {
        return Err(refused(
            id,
            "layout_not_clean",
            format!(
                "the sheet this scheme gives does not pass its layout checks: {}",
                faults.join("; ")
            ),
        ));
    }

    let Judged {
        decision,
        before: (reading_before, cert_before),
        after: (reading_after, cert_after),
    } = judge(
        &state,
        id,
        &principal,
        DrawingAction::SetScheme,
        waiver.reason(),
        &model,
        &before,
        &after,
    )
    .await?;
    *held = after.clone();
    // Recorded before the lock is released, in the order it was applied.
    state.drawings.record_event(decision.stamp(op));
    drop(held);

    let mut answer = json!({
        "success": true,
        "drawing_id": id,
        "scheme": scheme.is_some(),
        "locations": cert_after.locations,
        "not_applied": not_applied,
        "replayed_from_history": from_history,
        "certificate": certificate_summary(&cert_after),
        "feedback": crate::policy::sheet::feedback(&reading_before, &reading_after),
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
