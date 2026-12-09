//! Annotating a sheet's dimensions: tolerance, text, move, suppress.
//!
//! The value of a dimension is measured; `POST .../dimensions/{dim_id}`
//! (`drawing_edit.rs`) changes the PART. These routes change what stands
//! beside the value on the SHEET, for a person in the drawing tab and for an
//! agent alike:
//!
//! * `GET   /api/drawings/{id}/dimensions` -- every dimension as inked, what
//!   is authored on it, and the dimensions the sheet leaves out;
//! * `PATCH /api/drawings/{id}/dimensions/{dim}` -- set or clear the
//!   tolerance, the text before / after the value, the move, the
//!   suppression. `{dim}` is a dimension id (`data-dim-id` in the SVG) or a
//!   dimension key;
//! * `GET   /api/iso286?nominal=&class=` -- the limit deviations of an ISO
//!   286 class (or a hole/shaft pair) at a size, from the kernel's tables.
//!
//! Every change is one recorded `drawing.dimension.update` event carrying the
//! dimension's durable key and the whole edit, so it is undone by the
//! timeline and replayed onto the rebuilt sheet
//! (`timeline_engine::drawing_history`). Refused, never approximated: a
//! dimension without a persistent identity, a tolerance that is not one, an
//! ISO 286 class outside the tables, an unsigned suppression.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Json,
    Extension,
};
use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer};
use uuid::Uuid;

use geometry_engine::drawing::dimension_edit::{
    dimension_ink, DimTolerance, DimensionEdit, DimensionEditError, Waiver,
};
use geometry_engine::drawing::hands;
use geometry_engine::drawing::types::Drawing;
use geometry_engine::drawing::{HandsRefusal, SheetReadbackCertificate};
use geometry_engine::gdt::iso286::{self, FitRefusal};
use geometry_engine::operations::recorder::RecordedOperation;

use crate::auth_middleware::AuthInfo;
use crate::drawing_mgr::{certify_off_lock, resolve_owner_model, RecordedOperationDrawingExt};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::policy::sheet::{change_facts, feedback, SheetReading};
use crate::policy::{DrawingAction, Principal, Resource};
use crate::AppState;

/// The history event one dimension annotation is recorded as.
pub const DIMENSION_UPDATE_EVENT: &str = "drawing.dimension.update";

/// The audit-log entry of a person's signed waiver of a dimension (a
/// suppression signed at a login session).
pub const DIMENSION_WAIVED_ENTRY: &str = "dimension.waived";

fn drawing_not_found(id: Uuid) -> ApiError {
    ApiError::new(ErrorCode::SolidNotFound, format!("drawing {id} not found"))
}

/// An annotation the kernel's gates refuse (a value no longer stated, a
/// sheet made unsound, a layout error or ink past the frame): nothing was
/// changed.
fn gate_refusal(drawing: Uuid, dimension: &str, r: HandsRefusal) -> ApiError {
    ApiError::new(ErrorCode::LayoutVerbRefused, r.message).with_details(serde_json::json!({
        "gate": "dimension_annotation",
        "reason": r.reason,
        "drawing_id": drawing,
        "dimension": dimension,
    }))
}

/// A refused annotation on the wire: the kernel's reason, under one gate.
fn edit_refusal(drawing: Uuid, dimension: &str, e: DimensionEditError) -> ApiError {
    let (code, reason) = match &e {
        DimensionEditError::NoSuchDimension(_) => (ErrorCode::SolidNotFound, "no_such_dimension"),
        DimensionEditError::NotAddressable(_) => (ErrorCode::InvalidParameter, "not_addressable"),
        DimensionEditError::ToleranceNotSupported { .. } => {
            (ErrorCode::InvalidParameter, "tolerance_not_supported")
        }
        DimensionEditError::BadTolerance(_) => (ErrorCode::InvalidParameter, "bad_tolerance"),
        DimensionEditError::Fit(_) => (ErrorCode::InvalidParameter, "fit_out_of_scope"),
        DimensionEditError::BadText(_) => (ErrorCode::InvalidParameter, "bad_text"),
        DimensionEditError::BadShift => (ErrorCode::InvalidParameter, "bad_move"),
        DimensionEditError::UnsignedWaiver => (ErrorCode::InvalidParameter, "unsigned_suppression"),
        DimensionEditError::BadLane { .. } => (ErrorCode::InvalidParameter, "bad_lane"),
        DimensionEditError::BadPrecision(_) => (ErrorCode::InvalidParameter, "bad_precision"),
    };
    ApiError::new(code, e.to_string()).with_details(serde_json::json!({
        "gate": "dimension_annotation",
        "reason": reason,
        "drawing_id": drawing,
        "dimension": dimension,
    }))
}

/// A field that can be absent (leave as it is), `null` (clear) or a value.
fn present<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(de).map(Some)
}

/// Body of `PATCH /api/drawings/{id}/dimensions/{dim}`. Every field is
/// optional: an absent field is left as it is, `null` clears it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotateDimensionRequest {
    /// `{"type":"symmetric","pm":0.1}`, `{"type":"bilateral","upper":0.05,
    /// "lower":-0.1}`, `{"type":"limits","upper":25.15,"lower":24.85}`,
    /// `{"type":"fit","designation":"H7"}`, `{"type":"basic"}`,
    /// `{"type":"reference"}`; `null` removes the tolerance.
    #[serde(default, deserialize_with = "present")]
    pub tolerance: Option<Option<DimTolerance>>,
    /// Text before the value (`"4X"`).
    #[serde(default)]
    pub prefix: Option<String>,
    /// Text after the value (`"TYP"`, `"M12x1.75-6H"`).
    #[serde(default)]
    pub suffix: Option<String>,
    /// Where the text / dimension line was dragged to, relative to where the
    /// layout puts it: sheet millimetres `[right, down]`. `null` puts it back.
    #[serde(default, deserialize_with = "present")]
    pub text_shift_mm: Option<Option<[f64; 2]>>,
    /// `{"reason":"..."}` takes the dimension off the sheet; `null` puts it
    /// back. The signer is the request's principal, written by the server
    /// (rules audit B5): a person signed in signs a waiver (the certificate
    /// lists a waived omission naming them); anyone else's suppression is
    /// recorded as awaiting a person, and the sheet stays incomplete.
    #[serde(default, deserialize_with = "present")]
    pub suppressed: Option<Option<SuppressionRequest>>,
    /// The value printed to this many decimal places (the measured value,
    /// rounded); `null` back to the sheet's own style.
    #[serde(default, deserialize_with = "present")]
    pub decimals: Option<Option<u8>>,
    /// `true` makes it a REFERENCE dimension (inked in parentheses: given for
    /// information, located by nothing); `false` takes that back.
    #[serde(default)]
    pub reference: Option<bool>,
    /// `true` makes it a BASIC (theoretically exact) dimension, boxed.
    #[serde(default)]
    pub basic: Option<bool>,
    /// `true` makes it an INSPECTION dimension, its text in an oval.
    #[serde(default)]
    pub inspection: Option<bool>,
    /// `true` asks for it to be marked not to scale. Refused: every view on
    /// a sheet is projected from the part at its scale, so the mark would be
    /// untrue.
    #[serde(default)]
    pub not_to_scale: Option<bool>,
    /// Turn its arrowheads to the other side of the extension lines.
    #[serde(default)]
    pub arrows_flipped: Option<bool>,
    /// Put its text on the other side of the dimension line.
    #[serde(default)]
    pub text_flipped: Option<bool>,
}

/// A suppression as a request asks for it: its reason. The signer is never
/// read from a request (rules audit B5, 2026-12-08: the signer was the
/// body's free text, so an agent could sign as a person).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuppressionRequest {
    /// Accepted for the clients that still send it, and ignored: the
    /// server writes the signer from the request's principal.
    #[serde(default)]
    pub by: Option<String>,
    /// Why it is taken off the sheet.
    #[serde(default)]
    pub reason: String,
}

impl SuppressionRequest {
    /// The waiver this suppression records, signed by `principal`: a
    /// person's signed waiver at a login session, otherwise a suppression
    /// awaiting a person.
    pub fn waiver(&self, principal: &Principal) -> Waiver {
        if principal.is_signing_person() {
            Waiver::signed(principal.signature(), self.reason.trim())
        } else {
            Waiver::proposed(principal.signature(), self.reason.trim())
        }
    }
}

impl AnnotateDimensionRequest {
    /// `current` with this request's fields applied, any suppression signed
    /// by `signer`.
    fn applied_to(&self, current: Option<&DimensionEdit>, signer: &Principal) -> DimensionEdit {
        let mut edit = current.cloned().unwrap_or_default();
        if let Some(t) = &self.tolerance {
            edit.tolerance = t.clone();
        }
        // A reference or a basic dimension is a form of its tolerance
        // (`DimTolerance::Reference` / `Basic`, inked by `dimension_ink`).
        for (flag, form) in [
            (self.reference, DimTolerance::Reference),
            (self.basic, DimTolerance::Basic),
        ] {
            match flag {
                Some(true) => edit.tolerance = Some(form),
                Some(false) if edit.tolerance.as_ref() == Some(&form) => edit.tolerance = None,
                _ => {}
            }
        }
        if let Some(d) = self.decimals {
            edit.decimals = d;
        }
        if let Some(b) = self.inspection {
            edit.inspection = b;
        }
        if let Some(b) = self.arrows_flipped {
            edit.arrows_flipped = b;
        }
        if let Some(b) = self.text_flipped {
            edit.text_flipped = b;
        }
        if let Some(p) = &self.prefix {
            edit.prefix = p.trim().to_string();
        }
        if let Some(s) = &self.suffix {
            edit.suffix = s.trim().to_string();
        }
        if let Some(shift) = self.text_shift_mm {
            // A zero move is no move.
            edit.text_shift_mm = shift.filter(|s| s[0].abs() > 1e-9 || s[1].abs() > 1e-9);
        }
        if let Some(w) = &self.suppressed {
            edit.suppressed = w.as_ref().map(|s| s.waiver(signer));
        }
        edit
    }

    fn is_empty(&self) -> bool {
        self.tolerance.is_none()
            && self.prefix.is_none()
            && self.suffix.is_none()
            && self.text_shift_mm.is_none()
            && self.suppressed.is_none()
            && self.decimals.is_none()
            && self.reference.is_none()
            && self.basic.is_none()
            && self.inspection.is_none()
            && self.not_to_scale.is_none()
            && self.arrows_flipped.is_none()
            && self.text_flipped.is_none()
    }

    /// A request that asks for something untrue or contradictory, refused
    /// before anything is planned.
    fn refusal(&self) -> Option<(&'static str, String)> {
        if self.not_to_scale == Some(true) {
            return Some((
                "drawn_to_scale",
                "every view on this sheet is projected from the part at its scale, so this \
                 dimension IS drawn to scale: marking it not to scale would be untrue"
                    .to_string(),
            ));
        }
        if self.reference == Some(true) && self.basic == Some(true) {
            return Some((
                "conflicting_flags",
                "a dimension is a reference or a basic dimension, not both".to_string(),
            ));
        }
        let names_a_tolerance = matches!(&self.tolerance, Some(Some(_)));
        if names_a_tolerance && (self.reference == Some(true) || self.basic == Some(true)) {
            return Some((
                "conflicting_flags",
                "a reference or basic dimension carries no other tolerance: give one or the \
                 other"
                    .to_string(),
            ));
        }
        None
    }
}

/// One dimension as the property panel / an agent reads it.
fn dimension_json(drawing: &Drawing, view_name: &str, placed: bool, id: &str) -> serde_json::Value {
    let Some(dim) = drawing.find_dimension(id) else {
        return serde_json::Value::Null;
    };
    let edit = dim
        .key
        .as_ref()
        .and_then(|k| drawing.dimension_edits.get(k));
    let ink = dimension_ink(dim, edit, drawing.document_unit);
    serde_json::json!({
        "id": dim.id,
        "key": dim.key,
        "view": view_name,
        "kind": dim.kind,
        "value": dim.value,
        "unit": dim.unit,
        // The measured label, and the label as inked with what is authored.
        "label": dim.label,
        "ink": ink.label,
        "editable": dim.key.is_some(),
        "placed": placed,
        "suppressed": edit.is_some_and(|e| e.suppressed.is_some()),
        "edit": edit,
        "tolerance": ink.tolerance,
        "authored_text": ink.authored,
        "unresolved": ink.unresolved,
    })
}

/// The certificate fields a client shows after an edit: one chip.
fn certificate_summary(cert: &SheetReadbackCertificate) -> serde_json::Value {
    serde_json::json!({
        "sound": cert.sound,
        "complete": cert.complete,
        "counts": cert.counts,
        "omission_summary": cert.omission_summary,
        "omissions": cert.omissions,
        "missing_part": cert.missing_part,
        "station_completeness": cert.station_completeness,
    })
}

/// The sheet's certificate against its owner's live model, when the owner
/// resolves. `None` (never a guess) when it does not.
async fn certificate_of(
    state: &AppState,
    id: Uuid,
    drawing: Drawing,
) -> Result<Option<SheetReadbackCertificate>, ApiError> {
    let Some((owner, _)) = state.drawings.get_with_owner(&id) else {
        return Err(drawing_not_found(id));
    };
    match resolve_owner_model(state, &owner).await {
        Some(model) => Ok(Some(certify_off_lock(model, drawing).await?)),
        None => Ok(None),
    }
}

/// `GET /api/drawings/{id}/dimensions` -- every dimension the sheet carries
/// (as inked, with what is authored on it) and every dimension it leaves out.
pub async fn list_dimensions(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let handle = state
        .drawings
        .get(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let drawing = handle.read().await.clone();
    let layout = geometry_engine::drawing::layout::compute_layout(&drawing);
    let mut dimensions = Vec::new();
    for (vi, view) in drawing.views.iter().enumerate() {
        for dim in &view.dimensions {
            let placed = layout
                .dimensions
                .iter()
                .any(|p| p.owner_view == vi && p.dim_id == dim.id);
            dimensions.push(dimension_json(&drawing, &view.name, placed, &dim.id));
        }
    }
    let certificate = certificate_of(&state, id, drawing).await?;
    Ok(Json(serde_json::json!({
        "drawing_id": id,
        "dimensions": dimensions,
        "certificate": certificate.as_ref().map(certificate_summary),
    })))
}

/// `PATCH /api/drawings/{id}/dimensions/{dim}` -- annotate one dimension.
///
/// `{dim}` is a dimension id on the sheet, or a dimension key. A key that is
/// on no view is accepted only for a dimension the certificate reports as
/// omitted, and only to suppress it (sign for the gap) or lift that
/// suppression.
///
/// The response gives the dimension as now inked and the sheet's certificate
/// summary (`sound`, `complete`, the omissions), so a client shows the effect
/// of the edit without a second call, and `feedback`: the certificate before
/// -> after and the dimensions the edit newly leaves off the sheet.
///
/// The edit is made on a copy (the candidate), both sheets are certified
/// against the drawing's own model, and the drawing policy decides on those
/// facts (an agent's suppression must carry its reason; nobody may make a
/// sound sheet unsound) before the copy replaces the sheet.
///
/// Atomic: the sheet's write lock is held from the copy to the commit and
/// the recording, so two annotations of one sheet are applied one after the
/// other, each to the sheet the other left -- never two copies of the same
/// sheet, the second overwriting the first. (The lock is the drawing's
/// `tokio` lock; certification takes the model's read lock inside it, and no
/// path takes a drawing's lock while holding its model's write lock.)
pub async fn annotate_dimension(
    State(state): State<AppState>,
    Path((id, dim)): Path<(Uuid, String)>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    waiver: axum::extract::Query<crate::policy::WaiverQuery>,
    Json(req): Json<AnnotateDimensionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if req.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "nothing to change: give tolerance, prefix, suffix, text_shift_mm, suppressed, \
             decimals, reference, basic, inspection, arrows_flipped or text_flipped",
        ));
    }
    if let Some((reason, message)) = req.refusal() {
        return Err(
            ApiError::new(ErrorCode::InvalidParameter, message).with_details(serde_json::json!({
                "gate": "dimension_annotation",
                "reason": reason,
                "drawing_id": id,
                "dimension": dim,
            })),
        );
    }
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let (owner, handle) = state
        .drawings
        .get_with_owner(&id)
        .ok_or_else(|| drawing_not_found(id))?;
    let model = resolve_owner_model(&state, &owner)
        .await
        .ok_or_else(|| ApiError::drawing_owner_unresolvable(id, &owner))?;

    // Check, authorize and commit under the one write lock.
    let mut sheet = handle.write().await;
    let snapshot = sheet.clone();
    #[cfg(test)]
    annotate_race_hook::pause(id).await;

    // A reference that is on no view may be the key of an omitted dimension:
    // the certificate of the sheet as it stands says.
    let (before, before_cert) = SheetReading::certify(model.clone(), &snapshot).await?;
    let on_sheet = snapshot.find_dimension(&dim).is_some();
    let known_omitted_key = !on_sheet
        && before_cert
            .omissions
            .iter()
            .any(|o| o.key.as_deref() == Some(dim.as_str()));

    // The candidate: the edit made on a copy.
    let before_drawing = snapshot.clone();
    let mut candidate = snapshot;
    let edit = req.applied_to(candidate.dimension_edit(&dim), &principal);
    let key = candidate
        .set_dimension_edit(&dim, edit.clone(), known_omitted_key)
        .map_err(|e| edit_refusal(id, &dim, e))?;
    let (after, after_cert) = SheetReading::certify(model, &candidate).await?;
    let (suppresses, reason_given) = match &req.suppressed {
        Some(Some(w)) => (true, !w.reason.trim().is_empty()),
        _ => (false, false),
    };
    let decision = crate::policy::authorize_sheet(
        &state,
        &principal,
        DrawingAction::AnnotateDimension,
        &Resource::Dimension(id, dim.clone()),
        change_facts(&before, &after, suppresses, reason_given),
        waiver.reason(),
    )?;
    // Then the kernel's own gates, as every change of a sheet's dimensions
    // passes them: the sheet stays sound and states every value it stated
    // -- but the one this request's signed suppression takes off, which is
    // the act the policy just judged; and arrows or text turned over add no
    // layout error and no ink past the frame. A dimension brought back
    // (`suppressed: null`) must not count a feature a second time.
    if matches!(req.suppressed, Some(None))
        && before_drawing
            .dimension_edits
            .get(&key)
            .is_some_and(|e| e.suppressed.is_some())
    {
        if let Some(r) =
            geometry_engine::drawing::added_dimension::restore_conflict(&before_drawing, &key)
        {
            return Err(
                ApiError::new(ErrorCode::InvalidParameter, r.message).with_details(
                    serde_json::json!({
                        "gate": "dimension_annotation",
                        "reason": r.reason,
                        "drawing_id": id,
                        "dimension": dim,
                    }),
                ),
            );
        }
    }
    let suppressing: BTreeSet<String> = if suppresses {
        [key.clone()].into()
    } else {
        BTreeSet::new()
    };
    hands::certificate_gate_allowing(&before_cert, &after_cert, &suppressing)
        .map_err(|r| gate_refusal(id, &dim, r))?;
    if req.arrows_flipped.is_some() || req.text_flipped.is_some() || req.text_shift_mm.is_some() {
        hands::layout_gate(&before_drawing, &candidate).map_err(|r| gate_refusal(id, &dim, r))?;
    }

    let view_name = candidate
        .views
        .iter()
        .find(|v| {
            v.dimensions
                .iter()
                .any(|d| d.key.as_deref() == Some(key.as_str()))
        })
        .map(|v| v.name.clone())
        .unwrap_or_default();
    let shown = if on_sheet {
        let layout = geometry_engine::drawing::layout::compute_layout(&candidate);
        let placed = candidate
            .find_dimension(&key)
            .is_some_and(|d| layout.dimensions.iter().any(|p| p.dim_id == d.id));
        dimension_json(&candidate, &view_name, placed, &key)
    } else {
        serde_json::json!({ "key": key, "placed": false, "edit": edit })
    };
    // A person's signed waiver is a person's act: it goes in the audit log
    // before the sheet changes, and a waiver the log cannot hold is no
    // waiver -- refused, nothing changed (audit S5).
    if let Some(w) = edit.suppressed.as_ref().filter(|w| w.is_signed()) {
        if suppresses {
            state
                .audit_log
                .append(
                    DIMENSION_WAIVED_ENTRY,
                    serde_json::json!({
                        "drawing_id": id,
                        "dimension": dim,
                        "key": key,
                        "by": w.by,
                        "reason": w.reason,
                        "principal": decision.principal,
                        "policies": decision.policies,
                        "bundle_digest": decision.bundle_digest,
                    }),
                )
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::RecordingFailed,
                        format!("the waiver could not be recorded, so nothing was changed: {e}"),
                    )
                })?;
        }
    }
    let after_drawing = candidate.clone();
    *sheet = candidate;

    // Recorded before the lock is released: the history holds the edits in
    // the order they were applied.
    state.drawings.record_event(
        decision.stamp(
            RecordedOperation::new(DIMENSION_UPDATE_EVENT)
                .with_parameters(serde_json::json!({
                    "key": key,
                    "dimension_id": dim,
                    "edit": edit,
                }))
                .with_input_drawing(id),
        ),
    );
    drop(sheet);

    let mut answer = serde_json::json!({
        "success": true,
        "drawing_id": id,
        "dimension": shown,
        "certificate": certificate_summary(&after_cert),
        "feedback": feedback(&before, &after),
        "policy": decision.facet(),
    });
    crate::drawing_composition::report_change(
        &state,
        id,
        before_drawing,
        after_drawing,
        crate::drawing_composition::Certificates::read(before_cert, after_cert),
    )
    .await
    .attach(&mut answer);
    Ok(Json(answer))
}

/// Test seam: hold an annotation of one drawing after it has read the sheet
/// and before it certifies, so a test can drive a second edit into that
/// window (the lost-update interleaving).
#[cfg(test)]
pub(crate) mod annotate_race_hook {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use tokio::sync::Notify;
    use uuid::Uuid;

    /// `(read, proceed)`: the annotation signals `read` once it has its copy
    /// of the sheet, then waits for `proceed`.
    pub(crate) type Gate = (Arc<Notify>, Arc<Notify>);

    fn gates() -> &'static Mutex<HashMap<Uuid, Gate>> {
        static GATES: OnceLock<Mutex<HashMap<Uuid, Gate>>> = OnceLock::new();
        GATES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Arm the gate for the next annotation of `drawing`.
    pub(crate) fn install(drawing: Uuid) -> Gate {
        let gate: Gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        if let Ok(mut map) = gates().lock() {
            map.insert(drawing, gate.clone());
        }
        gate
    }

    pub(super) async fn pause(drawing: Uuid) {
        let gate = gates().lock().ok().and_then(|mut m| m.remove(&drawing));
        if let Some((read, proceed)) = gate {
            read.notify_one();
            proceed.notified().await;
        }
    }
}

/// Query of `GET /api/iso286`.
#[derive(Debug, Deserialize)]
pub struct Iso286Query {
    /// Nominal size, millimetres.
    pub nominal: f64,
    /// One class (`H7`, `g6`) or a hole/shaft pair (`H7/g6`).
    pub class: String,
}

fn fit_refusal(e: FitRefusal) -> ApiError {
    let reason = match &e {
        FitRefusal::BadDesignation(_) => "bad_designation",
        FitRefusal::NominalOutOfRange { .. } => "nominal_out_of_range",
        FitRefusal::UnsupportedClass { .. } => "class_not_tabulated",
        FitRefusal::WrongArity(_) => "bad_designation",
    };
    ApiError::new(ErrorCode::InvalidParameter, e.to_string()).with_details(serde_json::json!({
        "gate": "iso286",
        "reason": reason,
    }))
}

fn class_json(nominal: f64, c: &iso286::ResolvedClass) -> serde_json::Value {
    let (lower, upper) = c.limits(nominal);
    serde_json::json!({
        "class": c.class,
        "kind": if c.hole { "hole" } else { "shaft" },
        "grade": c.grade,
        "upper_deviation_mm": c.upper_mm,
        "lower_deviation_mm": c.lower_mm,
        "upper_limit_mm": upper,
        "lower_limit_mm": lower,
    })
}

/// `GET /api/iso286?nominal=25&class=H7` -- the limit deviations and limits
/// of size of an ISO 286 class, or for a pair (`H7/g6`) both classes, the
/// extreme clearances and whether the fit is a clearance, transition or
/// interference fit. Outside the kernel's tables: a typed refusal, never an
/// interpolated number.
pub async fn iso286_limits(
    Query(q): Query<Iso286Query>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if q.class.contains('/') {
        let fit = iso286::resolve_fit(q.nominal, &q.class).map_err(fit_refusal)?;
        return Ok(Json(serde_json::json!({
            "nominal_mm": q.nominal,
            "hole": class_json(q.nominal, &fit.hole),
            "shaft": class_json(q.nominal, &fit.shaft),
            "fit": {
                "kind": fit.kind.label(),
                "min_clearance_mm": fit.min_clearance_mm,
                "max_clearance_mm": fit.max_clearance_mm,
            },
        })));
    }
    let class = iso286::resolve_class(q.nominal, &q.class).map_err(fit_refusal)?;
    let mut body = class_json(q.nominal, &class);
    body["nominal_mm"] = serde_json::json!(q.nominal);
    Ok(Json(body))
}
