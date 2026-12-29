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
//! | `POST   /api/drawings/{id}/views/chosen` | `add_view` | `drawing_add_view` |
//! | `POST   /api/drawings/{id}/notes` | `set_notes` | `drawing_notes` |
//! | `POST   /api/drawings/{id}/edits` | each edit's own | `drawing_edits` |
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
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use geometry_engine::drawing::added_dimension::{
    plan_add, plan_add_group, plan_count, plan_delete, plan_reattach, plan_restore, plan_restyle,
    suppressed_dimensions, Along, CountMode, DimensionPlan, DimensionRefusal, DimensionRequest,
    FeaturePick, GroupStyle, ReattachRequest, RestyleRequest,
};
use geometry_engine::drawing::authored_view::{plan_view, ViewSpec};
use geometry_engine::drawing::sheet_notes::plan_notes;
use geometry_engine::drawing::{
    certificate_gate, certify_drawing, dimension_ink, Drawing, LayoutEdit,
    SheetReadbackCertificate, LAYOUT_UPDATE_EVENT,
};
use geometry_engine::drawing::{hands, render_drawing_png, SheetCrop, SHEET_PNG_DEFAULT_PX};
use geometry_engine::operations::recorder::RecordedOperation;
use geometry_engine::primitives::snapshot::ModelSnapshot;
use geometry_engine::primitives::topology_builder::BRepModel;

use crate::auth_middleware::AuthInfo;
use crate::drawing_hands::LayoutVerb;
use crate::drawing_mgr::{resolve_owner_model, RecordedOperationDrawingExt};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::policy::sheet::{change_facts, feedback, SheetReading};
use crate::policy::{DrawingAction, Principal, Resource, WaiverQuery};
use crate::AppState;

pub(crate) fn drawing_not_found(id: Uuid) -> ApiError {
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
pub(crate) fn certificate_summary(c: &SheetReadbackCertificate) -> Value {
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

/// The kernel's plan of one change on a copy of the sheet.
type Planner =
    Box<dyn FnOnce(&BRepModel, &Drawing) -> Result<DimensionPlan, DimensionRefusal> + Send>;

/// One change asked for: its subject, whether it takes a stated value off the
/// sheet and says why, and its plan.
struct Asked {
    subject: Subject,
    suppresses: bool,
    reason_given: bool,
    plan: Planner,
}

impl Asked {
    fn new<F>(subject: Subject, plan: F) -> Self
    where
        F: FnOnce(&BRepModel, &Drawing) -> Result<DimensionPlan, DimensionRefusal> + Send + 'static,
    {
        Self {
            subject,
            suppresses: false,
            reason_given: false,
            plan: Box::new(plan),
        }
    }
}

/// Changes of one sheet asked for together: planned one after the other,
/// judged by what they come to, recorded as one event.
struct Batch {
    verb: &'static str,
    asked: Vec<Asked>,
    /// Judge and show it; change nothing and record nothing.
    preview: bool,
}

impl Batch {
    /// One change, made.
    fn one<F>(subject: Subject, plan: F) -> Self
    where
        F: FnOnce(&BRepModel, &Drawing) -> Result<DimensionPlan, DimensionRefusal> + Send + 'static,
    {
        Self {
            verb: subject.verb,
            asked: vec![Asked::new(subject, plan)],
            preview: false,
        }
    }
}

/// What a planned batch comes to.
struct Planned {
    drawing: Drawing,
    edits: Vec<LayoutEdit>,
    done: Vec<String>,
    dimensions: Vec<String>,
}

/// Plan a batch on a copy, decide it, and (unless it is a preview) commit and
/// record it as ONE `drawing.layout.update` event. All of it or none.
async fn commit(
    state: AppState,
    id: Uuid,
    principal: Principal,
    waiver: WaiverQuery,
    request: Value,
    batch: Batch,
) -> Result<Json<Value>, ApiError> {
    let Batch {
        verb,
        asked,
        preview,
    } = batch;
    let many = asked.len() > 1;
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
    let (subjects, plans): (Vec<_>, Vec<_>) = asked
        .into_iter()
        .map(|a| ((a.subject, a.suppresses, a.reason_given), a.plan))
        .unzip();
    let planned = {
        let before = before.clone();
        tokio::task::spawn_blocking(move || {
            let mut owned = BRepModel::new();
            snap.restore(&mut owned);
            let mut planned = Planned {
                drawing: before.clone(),
                edits: Vec::new(),
                done: Vec::new(),
                dimensions: Vec::new(),
            };
            for (nth, plan) in plans.into_iter().enumerate() {
                let step = plan(&owned, &planned.drawing).map_err(|r| (nth, r))?;
                planned.drawing = step.drawing;
                planned.edits.push(step.edit);
                planned.done.push(step.done);
                planned.dimensions.extend(step.dimensions);
            }
            let cert_before = certify_drawing(&owned, &before);
            let cert_after = certify_drawing(&owned, &planned.drawing);
            Ok::<_, (usize, DimensionRefusal)>((planned, cert_before, cert_after))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::KernelError, "the dimension tool stopped"))?
    };
    let (plan, cert_before, cert_after) = planned.map_err(|(nth, mut r)| {
        let verb = subjects.get(nth).map_or(verb, |(s, _, _)| s.verb);
        if many {
            r.message = format!(
                "edit {} ({verb}): {}; nothing was changed",
                nth + 1,
                r.message
            );
        }
        refused(id, verb, r)
    })?;

    let reading_before = SheetReading::of(&cert_before);
    let reading_after = SheetReading::of(&cert_after);
    // Each change's own rule, on what the batch comes to.
    let mut decisions = Vec::with_capacity(subjects.len());
    for (subject, suppresses, reason_given) in &subjects {
        let facts = change_facts(&reading_before, &reading_after, *suppresses, *reason_given);
        decisions.push(if preview {
            crate::policy::judge_sheet(&principal, subject.action, &subject.resource, facts)?
        } else {
            crate::policy::authorize_sheet(
                &state,
                &principal,
                subject.action,
                &subject.resource,
                facts,
                waiver.reason(),
            )?
        });
    }
    let decision = decisions
        .iter()
        .find(|d| d.waiver.is_some())
        .or(decisions.first())
        .ok_or_else(|| ApiError::new(ErrorCode::InvalidParameter, "no edit was given"))?;
    certificate_gate(&cert_before, &cert_after).map_err(|r| {
        ApiError::new(ErrorCode::LayoutVerbRefused, r.message).with_details(json!({
            "gate": "dimension_tool",
            "reason": r.reason,
            "verb": verb,
            "drawing_id": id,
        }))
    })?;

    let after = plan.drawing.clone();
    let views: Vec<Value> = plan
        .edits
        .iter()
        .flat_map(|e| &e.authored_views)
        .map(|v| {
            json!({
                "view_id": v.id,
                "name": v.view.name(),
                "scale": v.scale,
                "position_mm": v.position_mm,
            })
        })
        .collect();
    let done = plan.done.join("; ");
    let mut params = json!({ "verb": verb, "request": request, "done": done });
    if many {
        params["edits"] = json!(plan.edits);
        params["policies"] = decisions.iter().map(|d| d.facet()).collect();
    } else {
        params["edit"] = json!(plan.edits.first());
    }
    if preview {
        drop(sheet);
        return shown(&state, id, before, after, cert_before, cert_after, done).await;
    }
    *sheet = plan.drawing;
    // Recorded before the lock is released: the history holds the changes in
    // the order they were applied.
    state.drawings.record_event(
        decision.stamp(
            RecordedOperation::new(LAYOUT_UPDATE_EVENT)
                .with_parameters(params)
                .with_input_drawing(id)
                .with_output_drawing(id),
        ),
    );
    drop(sheet);

    let mut answer = json!({
        "success": true,
        "drawing_id": id,
        "verb": verb,
        "done": done,
        "dimensions": plan.dimensions.iter().map(|d| dimension_line(&after, d)).collect::<Vec<_>>(),
        "certificate": certificate_summary(&cert_after),
        "feedback": feedback(&reading_before, &reading_after),
        "policy": decision.facet(),
    });
    if !views.is_empty() {
        answer["views"] = json!(views);
    }
    if plan.edits.iter().any(|e| e.sheet_notes.is_some()) {
        answer["notes"] = json!(after.sheet_notes);
    }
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

/// A preview's answer: the sheet as it would be, with what would change.
/// Nothing was changed and nothing recorded.
async fn shown(
    state: &AppState,
    id: Uuid,
    before: Drawing,
    after: Drawing,
    cert_before: SheetReadbackCertificate,
    cert_after: SheetReadbackCertificate,
    done: String,
) -> Result<Json<Value>, ApiError> {
    let picture = {
        let after = after.clone();
        tokio::task::spawn_blocking(move || {
            render_drawing_png(&after, &SheetCrop::whole(&after), SHEET_PNG_DEFAULT_PX)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::KernelError, "the preview stopped"))?
        .map_err(|e| ApiError::new(ErrorCode::KernelError, format!("no picture: {e}")))?
    };
    let mut answer = json!({
        "success": true,
        "preview": true,
        "drawing_id": id,
        "would": done,
        "certificate": certificate_summary(&cert_after),
        "feedback": feedback(&SheetReading::of(&cert_before), &SheetReading::of(&cert_after)),
        "png_base64": base64::engine::general_purpose::STANDARD.encode(&picture.png),
    });
    crate::drawing_composition::report_change(
        state,
        id,
        before,
        after,
        crate::drawing_composition::Certificates::read(cert_before, cert_after),
    )
    .await
    .attach(&mut answer);
    Ok(Json(answer))
}

pub(crate) fn body<T: for<'de> Deserialize<'de>>(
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
            commit(
                state,
                id,
                principal,
                waiver.0,
                raw,
                Batch::one(subject, move |m, d| plan_add(m, d, &view, &dimension, &by)),
            )
            .await
        }
        (None, Some(g)) => {
            let view = req.view;
            commit(
                state,
                id,
                principal,
                waiver.0,
                raw,
                Batch::one(subject, move |m, d| {
                    plan_add_group(m, d, &view, &g.datum, &g.features, g.along, g.style, &by)
                }),
            )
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
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |m, d| plan_reattach(m, d, &dim, &req)),
    )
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
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |_, d| plan_delete(d, &dim)),
    )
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
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |_, d| plan_restore(d, &dim)),
    )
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
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |m, d| plan_restyle(m, d, &req)),
    )
    .await
}

/// Body of `POST /api/drawings/{id}/count`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountBody {
    pub dimensions: Vec<String>,
    pub mode: CountMode,
}

impl CountBody {
    fn verb(&self) -> &'static str {
        match self.mode {
            CountMode::Count => "count_dimensions",
            CountMode::Uncount => "uncount_dimensions",
        }
    }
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
        verb: req.verb(),
    };
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |m, d| {
            plan_count(m, d, &req.dimensions, req.mode)
        }),
    )
    .await
}

/// Body of `POST /api/drawings/{id}/notes`: every written note, in order.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotesBody {
    pub notes: Vec<String>,
}

/// `POST /api/drawings/{id}/notes` -- the sheet's written notes, whole: one
/// added, changed, moved or left out is one change of the list.
pub async fn set_notes(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<NotesBody>(raw, "a list of notes")?;
    let by = who(&principal);
    let subject = Subject {
        action: DrawingAction::SetNotes,
        resource: Resource::Sheet(id),
        verb: "set_notes",
    };
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |_, d| plan_notes(d, &req.notes, &by)),
    )
    .await
}

/// Body of `POST /api/drawings/{id}/views/chosen`: what the view shows, by
/// live face ids (`geometry_engine::drawing::authored_view`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenView {
    pub view: ViewSpec<u32>,
    /// A section, detail or arrow view (name or id) to draw again as this.
    #[serde(default)]
    pub redraws: Option<String>,
    /// The view's origin on the paper, y up; omitted, the kernel places it.
    #[serde(default)]
    pub position_mm: Option<[f64; 2]>,
    #[serde(default)]
    pub scale: Option<f64>,
}

impl ChosenView {
    fn verb(&self) -> &'static str {
        if self.redraws.is_some() {
            "redraw_view"
        } else {
            "choose_view"
        }
    }

    fn plan(&self, m: &BRepModel, d: &Drawing) -> Result<DimensionPlan, DimensionRefusal> {
        let redraws = self.redraws.as_deref();
        plan_view(m, d, &self.view, redraws, self.position_mm, self.scale)
    }
}

/// `POST /api/drawings/{id}/views/chosen` -- a section through named faces, a
/// detail round them, or a view square to a slanted one; a new view, or one on
/// the sheet drawn again. What is recorded names the faces by persistent id,
/// so the view follows the part and says so when its face is gone.
pub async fn choose_view(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<ChosenView>(raw, "a view to draw")?;
    let subject = Subject {
        action: DrawingAction::AddView,
        resource: Resource::Sheet(id),
        verb: req.verb(),
    };
    commit(
        state,
        id,
        principal,
        waiver.0,
        raw,
        Batch::one(subject, move |m, d| req.plan(m, d)),
    )
    .await
}

/// Most edits in one batch.
const MOST_EDITS: usize = 40;

/// One edit of a batch: the call its own route takes, the path after
/// `/api/drawings/{id}/`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditCall {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub body: Value,
}

/// Body of `POST /api/drawings/{id}/edits`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditsBody {
    pub edits: Vec<EditCall>,
    /// Show what they come to, change nothing.
    #[serde(default)]
    pub preview: bool,
}

/// The change one call asks for, as its own route reads it.
fn asked(id: Uuid, principal: &Principal, call: EditCall) -> Result<Asked, String> {
    fn read<T: for<'de> Deserialize<'de>>(body: Value) -> Result<T, String> {
        serde_json::from_value(body).map_err(|e| e.to_string())
    }
    let by = who(principal);
    let sheet = |action, verb| Subject {
        action,
        resource: Resource::Sheet(id),
        verb,
    };
    let on = |action, verb, dim: &str| Subject {
        action,
        resource: Resource::Dimension(id, dim.to_string()),
        verb,
    };
    let path: Vec<&str> = call.path.trim_matches('/').split('/').collect();
    Ok(match (call.method.as_str(), path.as_slice()) {
        ("POST", ["added-dimensions"]) => {
            let req: AddBody = read(call.body)?;
            let view = req.view;
            match (req.dimension, req.group) {
                (Some(dim), None) => Asked::new(
                    sheet(DrawingAction::AddDimension, "add_dimension"),
                    move |m, d| plan_add(m, d, &view, &dim, &by),
                ),
                (None, Some(g)) => Asked::new(
                    sheet(DrawingAction::AddDimension, "add_dimension_group"),
                    move |m, d| {
                        plan_add_group(m, d, &view, &g.datum, &g.features, g.along, g.style, &by)
                    },
                ),
                _ => return Err("give one `dimension` or one `group`".to_string()),
            }
        }
        ("PATCH", ["added-dimensions", dim]) => {
            let req: ReattachRequest = read(call.body)?;
            let dim = dim.to_string();
            Asked::new(
                on(DrawingAction::ReattachDimension, "reattach_dimension", &dim),
                move |m, d| plan_reattach(m, d, &dim, &req),
            )
        }
        ("DELETE", ["added-dimensions", dim]) => {
            let dim = dim.to_string();
            Asked::new(
                on(DrawingAction::DeleteDimension, "delete_dimension", &dim),
                move |_, d| plan_delete(d, &dim),
            )
        }
        ("POST", ["dimensions", dim, "restore"]) => {
            let dim = dim.to_string();
            Asked::new(
                on(DrawingAction::RestoreDimension, "restore_dimension", &dim),
                move |_, d| plan_restore(d, &dim),
            )
        }
        ("POST", ["restyle"]) => {
            let req: RestyleRequest = read(call.body)?;
            Asked::new(
                sheet(DrawingAction::RestyleDimensions, "restyle_dimensions"),
                move |m, d| plan_restyle(m, d, &req),
            )
        }
        ("POST", ["count"]) => {
            let req: CountBody = read(call.body)?;
            Asked::new(
                sheet(DrawingAction::CountDimensions, req.verb()),
                move |m, d| plan_count(m, d, &req.dimensions, req.mode),
            )
        }
        ("POST", ["views", "chosen"]) => {
            let req: ChosenView = read(call.body)?;
            Asked::new(sheet(DrawingAction::AddView, req.verb()), move |m, d| {
                req.plan(m, d)
            })
        }
        ("POST", ["notes"]) => {
            let req: NotesBody = read(call.body)?;
            Asked::new(sheet(DrawingAction::SetNotes, "set_notes"), move |_, d| {
                plan_notes(d, &req.notes, &by)
            })
        }
        ("POST", ["layout"]) => {
            let verb: LayoutVerb = read(call.body)?;
            let (suppresses, reason_given) = verb.suppression();
            let signer = principal.clone();
            let subject = sheet(DrawingAction::Layout, verb.name());
            Asked {
                suppresses,
                reason_given,
                ..Asked::new(subject, move |_, d| {
                    let plan = verb
                        .plan(d, &signer)
                        .and_then(|p| hands::assess(d, p))
                        .map_err(|r| DimensionRefusal {
                            reason: r.reason,
                            message: r.message,
                        })?
                        .plan;
                    Ok(DimensionPlan {
                        drawing: plan.drawing,
                        edit: plan.edit,
                        done: plan.done,
                        dimensions: Vec::new(),
                    })
                })
            }
        }
        (method, _) => {
            return Err(format!(
                "{method} {} is not made in a batch: make it on its own",
                call.path
            ))
        }
    })
}

/// `POST /api/drawings/{id}/edits` -- several changes of one sheet, planned
/// in order (each on the sheet the ones before it leave), judged by what they
/// come to, and recorded as one event: one undo takes them all back. With
/// `preview` the sheet they come to is answered as a picture and nothing is
/// changed.
pub async fn make_edits(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<WaiverQuery>,
    raw: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (req, raw) = body::<EditsBody>(raw, "a list of edits")?;
    if req.edits.is_empty() || req.edits.len() > MOST_EDITS {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            format!("give 1 to {MOST_EDITS} edits, not {}", req.edits.len()),
        ));
    }
    let asked = req
        .edits
        .into_iter()
        .enumerate()
        .map(|(nth, call)| {
            asked(id, &principal, call).map_err(|e| {
                ApiError::new(
                    ErrorCode::InvalidParameter,
                    format!("edit {}: {e}; nothing was changed", nth + 1),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let batch = Batch {
        verb: "edits",
        asked,
        preview: req.preview,
    };
    commit(state, id, principal, waiver.0, raw, batch).await
}
