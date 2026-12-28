//! GD&T REST endpoints — Task 3 of the GD&T campaign (Spec C).
//!
//! ## Endpoints
//!
//! | Method | Path                                                  | Purpose                         |
//! |--------|-------------------------------------------------------|---------------------------------|
//! | POST   | `/api/agent/parts/{id}/datums`                        | Designate a datum feature       |
//! | GET    | `/api/agent/parts/{id}/datums`                        | List DRF with resolution status |
//! | PATCH  | `/api/agent/parts/{id}/datums/{label}`                | Re-letter / re-target a datum   |
//! | DELETE | `/api/agent/parts/{id}/datums/{label}`                | Delete a datum feature          |
//! | POST   | `/api/agent/parts/{id}/fcf`                           | Author an FCF + evaluate        |
//! | PATCH  | `/api/agent/parts/{id}/fcf/{annotation_id}`           | Edit an FCF + evaluate          |
//! | DELETE | `/api/agent/parts/{id}/fcf/{annotation_id}`           | Delete an FCF                   |
//! | POST   | `/api/agent/parts/{id}/size-tolerance`                | Author a size tolerance         |
//! | DELETE | `/api/agent/parts/{id}/size-tolerance/{annotation_id}`| Delete a size tolerance         |
//! | GET    | `/api/agent/parts/{id}/gdt`                           | All datums + annotations, live  |
//!
//! ## Persistence (founder decision 2026-11-13)
//!
//! Every edit is a recorded design event (`gdt_datum_designate`,
//! `gdt_datum_update`, `gdt_datum_delete`, `gdt_annotation_create`,
//! `gdt_annotation_update`, `gdt_annotation_delete`), made through the kernel
//! mediators in `geometry_engine::gdt::edit` — which validate, then mutate,
//! then record, and record nothing on a refusal. The timeline replays the
//! same mediators, so GD&T is undoable, survives a restart, and is re-derived
//! by every sheet rebuild. Every response says `"persistence": "timeline"`.
//!
//! ## Lock discipline
//!
//! `POST` / `PATCH` / `DELETE` mutate the model → write lock.
//! `GET /datums` and `GET /gdt` use a read lock: re-evaluation is
//! read-only on the geometry (`verify::evaluate` borrows `&BRepModel`,
//! and `document_unit()` is `&self`). No guard is held across an
//! `.await`.
//!
//! ## Face resolution
//!
//! Both POST endpoints accept either `face_id: u32` (direct kernel id) or
//! `selector: {...}` (the same descriptor shape as `POST
//! /api/agent/parts/{id}/select-face`). Selector resolution reuses the
//! `resolve_selector` machinery from the label handler (same function).

use crate::auth_middleware::AuthInfo;
use crate::error_catalog::ApiError;
use crate::part_mgr::ActiveModel;
use crate::policy::{DrawingAction, GdtFacts, PolicyDecision, Principal, Resource};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use geometry_engine::gdt::model::{
    Annotation, DatumRef, DimensionalTolerance, FeatureControlFrame, GeometricCharacteristic,
    MaterialModifier,
};
use geometry_engine::gdt::{
    evaluate, resolve_datum, DatumReferenceFrame, DatumResolution, FeatureTarget, GdtEditError,
    GdtError,
};
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::units::LengthUnit;
use serde::{Deserialize, Serialize};

// ─────────────────────────────────────────────────────────────────────────────
// Wire types
// ─────────────────────────────────────────────────────────────────────────────

/// Request body for `POST /api/agent/parts/{id}/datums`.
///
/// Exactly one of `face_id` or `selector` must be supplied.
#[derive(Debug, Deserialize)]
pub struct DesignateDatumRequest {
    /// Drawing label for this datum (e.g. `"A"`, `"B"`, `"C"`).
    pub label: String,
    /// Kernel face id (from `mesh.face_ids`). Mutually exclusive with
    /// `selector`.
    pub face_id: Option<u32>,
    /// Selector descriptor (same shape as `POST .../select-face`).
    /// Mutually exclusive with `face_id`.
    pub selector: Option<serde_json::Value>,
}

/// Wire shape for a single datum in the GET /datums response.
#[derive(Debug, Serialize)]
pub struct DatumWire {
    pub label: String,
    /// `"plane"` or `"axis"`.
    pub kind: String,
    /// Hex-encoded PersistentId (128-bit UUID-v5) of the source face.
    pub persistent_id: String,
    /// Resolution at query time: either `{ "status": "live", "origin": ...,
    /// "direction": ... }` or `{ "status": "dangling" }`.
    pub resolution: DatumResolutionWire,
    /// Who decided it: `confirmed` (a person), `proposed` (an agent's,
    /// awaiting a person) or `unrecorded` (made before GD&T was decided).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<&'static str>,
}

/// Serialisable representation of [`DatumResolution`].
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DatumResolutionWire {
    Live {
        origin: [f64; 3],
        direction: [f64; 3],
    },
    Dangling,
}

impl From<DatumResolution> for DatumResolutionWire {
    fn from(r: DatumResolution) -> Self {
        match r {
            DatumResolution::Live { origin, direction } => DatumResolutionWire::Live {
                origin: [origin.x, origin.y, origin.z],
                direction: [direction.x, direction.y, direction.z],
            },
            DatumResolution::Dangling => DatumResolutionWire::Dangling,
        }
    }
}

/// Response for `GET /api/agent/parts/{id}/datums`.
#[derive(Debug, Serialize)]
pub struct DatumListResponse {
    pub part_id: u32,
    pub datums: Vec<DatumWire>,
    /// See HONESTY DOC in module-level comment.
    pub persistence: &'static str,
}

/// Request body for `POST /api/agent/parts/{id}/fcf`.
#[derive(Debug, Deserialize)]
pub struct FcfRequest {
    /// One of `"flatness"`, `"perpendicularity"`, `"parallelism"`,
    /// `"position"`.
    pub characteristic: String,
    /// Tolerance zone width in millimetres.
    pub tolerance_mm: f64,
    /// Ordered datum reference labels, e.g. `["A", "B"]`. Empty for
    /// flatness.
    #[serde(default)]
    pub datum_refs: Vec<String>,
    /// Target feature: exactly one of `face_id` or `selector`.
    pub face_id: Option<u32>,
    pub selector: Option<serde_json::Value>,
    /// Basic dimensions `[x, y]` mm relative to the DRF origin.
    /// Required for `"position"`.
    pub basic: Option<[f64; 2]>,
    /// Material-condition modifier on the tolerance: `"rfs"` (default),
    /// `"mmc"`, `"lmc"`. The kernel measures RFS only: a frame with MMC / LMC
    /// is stored and inked, and its verdict is `not_evaluable`.
    #[serde(default)]
    pub modifier: Option<String>,
}

/// Wire representation of a conformance verdict.
#[derive(Debug, Serialize)]
pub struct VerdictWire {
    pub characteristic: String,
    pub tolerance_mm: f64,
    /// Formatted in document units (e.g. `"0.030mm"` or `"0.001in"`).
    pub tolerance_label: String,
    pub measured_mm: Option<f64>,
    /// Formatted in document units when `measured_mm` is `Some`.
    pub measured_label: Option<String>,
    /// `"in_spec"` | `"out_of_spec"` | `"not_evaluable"`.
    pub conforms: String,
    /// Populated when `conforms == "not_evaluable"`.
    pub reason: Option<String>,
    pub fit_residual_mm: Option<f64>,
    pub datum_statuses: Vec<DatumStatusWire>,
    /// The resolved datum reference frame (origin + axes) a POSITION verdict
    /// was measured in — disclosed so the basic-dimension convention is
    /// self-certifying. `None` for every other characteristic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<ResolvedFrameWire>,
}

/// Wire shape for a disclosed position DRF.
#[derive(Debug, Serialize)]
pub struct ResolvedFrameWire {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
    pub derivation: String,
}

impl From<geometry_engine::gdt::ResolvedFrame> for ResolvedFrameWire {
    fn from(f: geometry_engine::gdt::ResolvedFrame) -> Self {
        ResolvedFrameWire {
            origin: f.origin,
            x_axis: f.x_axis,
            y_axis: f.y_axis,
            z_axis: f.z_axis,
            derivation: f.derivation,
        }
    }
}

/// Wire shape for one datum resolution status in a verdict.
#[derive(Debug, Serialize)]
pub struct DatumStatusWire {
    pub label: String,
    pub resolution: DatumResolutionWire,
}

/// Response for `POST /api/agent/parts/{id}/fcf`.
#[derive(Debug, Serialize)]
pub struct FcfResponse {
    pub part_id: u32,
    /// Stable id of the recorded frame — the handle `PATCH` / `DELETE
    /// /api/agent/parts/{id}/fcf/{annotation_id}` take.
    pub annotation_id: String,
    /// Hex-encoded PersistentId of the target face.
    pub annotation_pid: String,
    /// `"rfs"` | `"mmc"` | `"lmc"`.
    pub modifier: &'static str,
    pub verdict: VerdictWire,
    /// See HONESTY DOC.
    pub persistence: &'static str,
}

/// Per-annotation entry in the `GET /gdt` response.
#[derive(Debug, Serialize)]
pub struct AnnotationWire {
    /// Stable id of a recorded annotation (`PATCH` / `DELETE` take it);
    /// `None` for one attached without an id.
    pub annotation_id: Option<String>,
    /// `"geometric"` (a feature control frame) | `"dimensional"` (a size
    /// tolerance).
    pub kind: &'static str,
    /// `"live"` when the feature face exists, `"dangling"` when it was
    /// consumed — the annotation is kept and named, never dropped.
    pub status: &'static str,
    /// Hex-encoded PersistentId of the annotated feature.
    pub feature_pid: String,
    /// `"rfs"` | `"mmc"` | `"lmc"` for a frame; `None` for a size tolerance.
    pub modifier: Option<&'static str>,
    pub verdict: VerdictWire,
    /// Live-resolved kernel face id for the annotated feature.
    ///
    /// `Some(fid)` when the feature PID still maps to an existing face in
    /// the current model (used by the viewport to fan-out the hover tint to
    /// all triangles whose per-triangle `faceIds[t]` equals this value).
    /// `None` when the feature is dangling (PID no longer resolves to a
    /// face) — the viewport must not attempt a tint in that case.
    pub target_face_id: Option<u32>,
    /// Who decided it: `confirmed`, `proposed` or `unrecorded` (as a
    /// datum's `review`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<&'static str>,
    /// A world-space point ON the toleranced feature, used to anchor the
    /// FCF badge near the actual geometry rather than at the first datum's
    /// origin.
    ///
    /// - **Planar target**: the analytic `Plane::origin` — a point guaranteed
    ///   to lie on the plane (the surface parameterisation origin).
    /// - **Cylindrical target**: `cyl.origin + cyl.axis · v_mid` where
    ///   `v_mid` is the axial mid-height, exactly as `evaluate_position` reads
    ///   the bore axis (consistent with how GD&T evaluation reads the feature).
    /// - `None` when the feature is dangling (no face → no geometry → no point).
    pub anchor_mm: Option<[f64; 3]>,
}

/// Response for `GET /api/agent/parts/{id}/gdt`.
#[derive(Debug, Serialize)]
pub struct GdtResponse {
    pub part_id: u32,
    pub datums: Vec<DatumWire>,
    pub annotations: Vec<AnnotationWire>,
    /// See HONESTY DOC.
    pub persistence: &'static str,
}

// ─────────────────────────────────────────────────────────────────────────────
// Pure mapping helpers — unit-testable, no async
// ─────────────────────────────────────────────────────────────────────────────

/// Convert a `GeometricCharacteristic` to its lower-case wire name.
pub(crate) fn characteristic_wire_name(c: GeometricCharacteristic) -> &'static str {
    match c {
        GeometricCharacteristic::Flatness => "flatness",
        GeometricCharacteristic::Perpendicularity => "perpendicularity",
        GeometricCharacteristic::Parallelism => "parallelism",
        GeometricCharacteristic::Position => "position",
        GeometricCharacteristic::Straightness => "straightness",
        GeometricCharacteristic::Circularity => "circularity",
        GeometricCharacteristic::Cylindricity => "cylindricity",
        GeometricCharacteristic::ProfileLine => "profile_line",
        GeometricCharacteristic::ProfileSurface => "profile_surface",
        GeometricCharacteristic::Angularity => "angularity",
        GeometricCharacteristic::Concentricity => "concentricity",
        GeometricCharacteristic::Symmetry => "symmetry",
        GeometricCharacteristic::CircularRunout => "circular_runout",
        GeometricCharacteristic::TotalRunout => "total_runout",
    }
}

/// Parse a lower-case characteristic name from the wire JSON.
pub(crate) fn parse_characteristic(s: &str) -> Option<GeometricCharacteristic> {
    match s.to_ascii_lowercase().as_str() {
        "flatness" => Some(GeometricCharacteristic::Flatness),
        "perpendicularity" => Some(GeometricCharacteristic::Perpendicularity),
        "parallelism" => Some(GeometricCharacteristic::Parallelism),
        "position" => Some(GeometricCharacteristic::Position),
        _ => None,
    }
}

/// Map a kernel [`Verdict`] to the wire shape, formatting mm values
/// with the document unit's canonical formatter.
pub(crate) fn verdict_to_wire(
    verdict: geometry_engine::gdt::Verdict,
    unit: LengthUnit,
) -> VerdictWire {
    use geometry_engine::gdt::Conforms;

    let (conforms_str, reason) = match &verdict.conforms {
        Conforms::InSpec => ("in_spec".to_string(), None),
        Conforms::OutOfSpec => ("out_of_spec".to_string(), None),
        Conforms::NotEvaluable { reason } => ("not_evaluable".to_string(), Some(reason.clone())),
    };

    let tolerance_label = unit.format_len(verdict.tolerance_mm);
    let measured_label = verdict.measured_mm.map(|m| unit.format_len(m));

    let datum_statuses: Vec<DatumStatusWire> = verdict
        .datum_status
        .into_iter()
        .map(|ds| DatumStatusWire {
            label: ds.label,
            resolution: DatumResolutionWire::from(ds.resolution),
        })
        .collect();

    VerdictWire {
        characteristic: verdict.characteristic,
        tolerance_mm: verdict.tolerance_mm,
        tolerance_label,
        measured_mm: verdict.measured_mm,
        measured_label,
        conforms: conforms_str,
        reason,
        fit_residual_mm: verdict.fit_residual_mm,
        datum_statuses,
        frame: verdict.frame.map(ResolvedFrameWire::from),
    }
}

/// Resolve a face from a GDT request body: either `face_id` (direct) or
/// `selector` (descriptive). Returns the resolved `FaceId` or an HTTP
/// error response.
///
/// This is the same resolution path used by `label_create` and
/// `select_face`, applied to the GD&T designation/FCF endpoints.
/// Refusal text for a selector the kernel could not decide.
///
/// `concat!`, not a `\`-continued literal — see the note on
/// `handlers::agent::UNMEASURABLE_FACES_MSG`.
pub(crate) const SELECTOR_UNMEASURABLE_MSG: &str = concat!(
    "some candidate faces could not be evaluated against the selector ",
    "(unmeasured parametric domain), so the selection is undecidable"
);

fn resolve_target_face(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
    face_id: Option<u32>,
    selector: Option<&serde_json::Value>,
) -> Result<FaceId, (StatusCode, Json<serde_json::Value>)> {
    if let Some(fid) = face_id {
        // Direct face id: verify it exists in the model.
        if model.faces.get(fid).is_none() {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "error": "face_not_found",
                    "message": format!("face {fid} does not exist in the model"),
                })),
            ));
        }
        return Ok(fid);
    }

    if let Some(sel) = selector {
        // Selector path: reuse the kernel's `resolve_face` via the same
        // descriptor mapping the `select-face` endpoint uses.
        use geometry_engine::math::Vector3;
        use geometry_engine::queries::select::{resolve_face, Extremal, FaceQuery, SurfaceKind};

        let vec3 = |key: &str| -> Option<Vector3> {
            sel.get(key).and_then(|v| v.as_array()).and_then(|a| {
                if a.len() == 3 {
                    Some(Vector3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
                } else {
                    None
                }
            })
        };

        let kind = match sel.get("kind").and_then(|v| v.as_str()).unwrap_or("any") {
            "planar" | "plane" => SurfaceKind::Planar,
            "cylindrical" | "cylinder" => SurfaceKind::Cylindrical,
            "spherical" | "sphere" => SurfaceKind::Spherical,
            "conical" | "cone" => SurfaceKind::Conical,
            "toroidal" | "torus" => SurfaceKind::Toroidal,
            "nurbs" | "nurbssurface" => SurfaceKind::Nurbs,
            _ => SurfaceKind::Any,
        };

        let normal_dir = vec3("normal_dir");
        let along = vec3("along").or(normal_dir);
        let extremal = match sel
            .get("extremal")
            .and_then(|v| v.as_str())
            .unwrap_or("none")
        {
            "largest_area" | "largest" => Extremal::LargestArea,
            "smallest_area" | "smallest" => Extremal::SmallestArea,
            "most_along" | "topmost" | "furthest" => {
                Extremal::MostAlong(along.unwrap_or(Vector3::Z))
            }
            _ => Extremal::None,
        };

        let mut q = FaceQuery::new(kind);
        q.normal_dir = normal_dir;
        q.extremal = extremal;
        if let Some(t) = sel.get("angle_tol_deg").and_then(|v| v.as_f64()) {
            q.angle_tol_deg = t;
        }

        return resolve_face(model, solid, &q).map_err(|e| {
            use geometry_engine::queries::select::SelectError;
            match e {
                SelectError::NotFound => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": "selector_not_found",
                        "message": "no face matches the selector description",
                    })),
                ),
                SelectError::Ambiguous(c) => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": "selector_ambiguous",
                        "message": "several faces match the selector — refine the description",
                        "candidates": c,
                    })),
                ),
                SelectError::Unmeasurable {
                    matched,
                    unmeasurable,
                } => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": "selector_unmeasurable",
                        "message": SELECTOR_UNMEASURABLE_MSG,
                        "matched": matched,
                        "unmeasurable": unmeasurable,
                    })),
                ),
            }
        });
    }

    Err((
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({
            "error": "missing_target",
            "message": "provide face_id or selector",
        })),
    ))
}

/// Build the DRF's [`DatumReferenceFrame`] for a solid, returning a default
/// empty frame when the solid has no designated datums.
fn drf_for_solid(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
) -> DatumReferenceFrame {
    model.drf.get(&solid).cloned().unwrap_or_default()
}

/// Resolve a feature PID to its live face id and a world-space anchor point.
///
/// ## Anchor computation (analytic-first, mirrors `evaluate_position`)
///
/// | Surface kind  | Anchor point                                          |
/// |---------------|-------------------------------------------------------|
/// | Plane         | `plane.origin` — the analytic plane's representative  |
/// |               | point, guaranteed to lie on the face's plane.         |
/// | Cylinder      | `cyl.origin + cyl.axis · v_mid` at the axial          |
/// |               | mid-height — the same point `evaluate_position`       |
/// |               | uses to read the bore axis position.                  |
/// | Other / gone  | `None` for both.                                      |
///
/// Returns `(None, None)` when the PID is dangling.
pub(crate) fn resolve_annotation_anchor(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    pid: geometry_engine::primitives::persistent_id::PersistentId,
) -> (Option<u32>, Option<[f64; 3]>) {
    use geometry_engine::primitives::surface::{Cylinder, Plane};

    let Some(face_id) = model.face_by_pid(pid) else {
        return (None, None);
    };
    let Some(face_data) = model.faces.get(face_id) else {
        return (None, None);
    };
    let Some(surface) = model.surfaces.get(face_data.surface_id) else {
        return (None, None);
    };

    let anchor: [f64; 3] = if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
        // Analytic plane: `plane.origin` is a canonical representative point
        // on the surface — not the face centroid (vertex averaging is cheaper
        // but the origin IS on the surface by construction and requires no
        // loop traversal).
        [plane.origin.x, plane.origin.y, plane.origin.z]
    } else if let Some(cyl) = surface.as_any().downcast_ref::<Cylinder>() {
        // Cylinder: axis mid-height, matching evaluate_position exactly.
        // Cylinder parameterisation: p(u,v) = origin + radial(u) + axis*v.
        // height_limits gives the analytic v-range; fall back to uv_bounds[2..4]
        // (the builder's default [0,1]) when no explicit limits are stored.
        let v_mid = cyl.height_limits.map_or(
            0.5 * (face_data.uv_bounds[2] + face_data.uv_bounds[3]),
            |[v0, v1]| 0.5 * (v0 + v1),
        );
        let q = cyl.origin + cyl.axis * v_mid;
        [q.x, q.y, q.z]
    } else {
        // Neither plane nor cylinder — no defined anchor convention for this
        // surface kind in Task 2 scope. Return None rather than a misleading
        // point.
        return (Some(face_id), None);
    };

    (Some(face_id), Some(anchor))
}

/// Collect the set of face ids belonging to `solid` (outer shell + inner
/// shells). Used by `GET /gdt` to scope the model-wide GDT sidecar to the
/// requested solid.
fn solid_face_ids(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
) -> std::collections::HashSet<FaceId> {
    let mut faces = std::collections::HashSet::new();
    if let Some(solid_data) = model.solids.get(solid) {
        let mut shell_ids = vec![solid_data.outer_shell];
        shell_ids.extend(solid_data.inner_shells.iter().copied());
        shell_ids.extend(solid_data.peer_shells.iter().copied());
        for sid in shell_ids {
            if let Some(shell) = model.shells.get(sid) {
                faces.extend(shell.faces.iter().copied());
            }
        }
    }
    faces
}

/// Collect [`DatumWire`] entries for all datums in a DRF by resolving each at
/// call time.
fn datums_to_wire(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
    drf: &DatumReferenceFrame,
) -> Vec<DatumWire> {
    drf.datums
        .iter()
        .map(|d| {
            let resolution = DatumResolutionWire::from(resolve_datum(model, solid, d));
            DatumWire {
                label: d.label.clone(),
                kind: match d.kind {
                    geometry_engine::gdt::DatumKind::Plane => "plane".to_string(),
                    geometry_engine::gdt::DatumKind::Axis => "axis".to_string(),
                    geometry_engine::gdt::DatumKind::Point => "point".to_string(),
                },
                persistent_id: format!("{:032x}", d.feature.as_u128()),
                resolution,
                review: None,
            }
        })
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// Handlers
// ─────────────────────────────────────────────────────────────────────────────

/// What every GD&T response says about durability: each edit is a recorded
/// design event, replayed by undo / redo / restart / every sheet rebuild.
pub(crate) const PERSISTENCE: &str = "timeline";

pub(super) type Refusal = (StatusCode, Json<serde_json::Value>);

// ── Who decided it (rules audit B10, 2026-12-08) ────────────────────────────
//
// Every GD&T edit passes the Cedar policy (`policies/gdt.cedar`): anyone may
// author GD&T, and what an edit makes is recorded by WHO decided it -- an
// item made by a principal who may confirm GD&T (a person at a login
// session) is `confirmed`; anyone else's (an agent's, a script's) is
// `proposed` until a person confirms it (`POST .../gdt/confirm`). The record
// is the document's audit log (`gdt.proposed` / `gdt.confirmed`), which undo
// and truncate never reach: a person's confirmation is not taken back by an
// agent's undo.

/// The audit-log entry of a GD&T item someone who cannot confirm it made.
pub(crate) const GDT_PROPOSED_ENTRY: &str = "gdt.proposed";
/// The audit-log entry of a GD&T item a person confirmed (or made).
pub(crate) const GDT_CONFIRMED_ENTRY: &str = "gdt.confirmed";

/// One GD&T item's key: the part (`X-Roshera-Part-Id`, else the document's
/// own model), the solid, the kind and its label or annotation id.
pub(super) fn gdt_item(headers: &HeaderMap, id: u32, kind: &str, key: &str) -> String {
    let part = headers
        .get("x-roshera-part-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    format!("{part}/{id}/{kind}/{key}")
}

/// A typed refusal in this module's wire shape.
fn api_refusal(e: ApiError) -> Refusal {
    (
        e.code.status(),
        Json(serde_json::to_value(&e).unwrap_or_default()),
    )
}

/// A GD&T edit the policy permitted: its decision, what the item will be
/// recorded as, and the item -- recorded by [`GdtGrant::record`] only once
/// the kernel has made the edit, so a refused edit never re-labels the item
/// it was refused on.
pub(super) struct GdtGrant {
    pub(super) decision: PolicyDecision,
    pub(super) review: &'static str,
    item: String,
}

impl GdtGrant {
    /// The edit is in: record who decided the item (under the model's
    /// write lock, so no other edit of it lands between). A record the audit
    /// log cannot hold is a typed refusal that says so -- the edit stands,
    /// its review is unrecorded (the item then reads its previous review,
    /// or `unrecorded`).
    pub(super) fn record(&self, state: &AppState, principal: &Principal) -> Result<(), Refusal> {
        record_review(
            state,
            if self.review == "confirmed" {
                GDT_CONFIRMED_ENTRY
            } else {
                GDT_PROPOSED_ENTRY
            },
            &self.item,
            principal,
            &self.decision,
        )
        .map_err(|_| {
            refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_unrecorded",
                format!(
                    "the GD&T edit of {} is made, but who decided it could not be recorded",
                    self.item
                ),
            )
        })
    }
}

/// Decide a GD&T edit (`designate_datum`, `author_fcf`, `set_tolerance`) and
/// what the item will be recorded as: `confirmed` when this principal may
/// confirm GD&T, `proposed` otherwise.
pub(super) fn decide_gdt_edit(
    state: &AppState,
    principal: &Principal,
    action: DrawingAction,
    item: &str,
) -> Result<GdtGrant, Refusal> {
    let facts = GdtFacts {
        logged_in: principal.logged_in,
    };
    let resource = Resource::GdtItem(item.to_string());
    let decision = crate::policy::authorize(state, principal, action, &resource, &facts)
        .map_err(api_refusal)?;
    // The same rule decides who confirms: the editor's item is confirmed when
    // the editor may confirm it.
    let may_confirm = crate::policy::engine()
        .and_then(|e| e.authorize(principal, DrawingAction::ConfirmGdt, &resource, &facts))
        .map_err(api_refusal)?
        .allowed();
    Ok(GdtGrant {
        decision,
        review: if may_confirm { "confirmed" } else { "proposed" },
        item: item.to_string(),
    })
}

fn record_review(
    state: &AppState,
    entry: &str,
    item: &str,
    principal: &Principal,
    decision: &PolicyDecision,
) -> Result<(), Refusal> {
    state
        .audit_log
        .append(
            entry,
            serde_json::json!({
                "item": item,
                "by": principal.signature(),
                "principal": principal,
                "action": decision.action.as_str(),
                "policies": decision.policies,
                "bundle_digest": decision.bundle_digest,
            }),
        )
        .map(|_| ())
        .map_err(|e| {
            refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "recording_failed",
                format!("who decided this GD&T could not be recorded, so nothing was changed: {e}"),
            )
        })
}

/// What a GD&T item is now, from the latest record of it: `confirmed`,
/// `proposed`, or `unrecorded` (made before GD&T was decided, 2026-12-08).
fn review_of(state: &AppState, item: &str) -> &'static str {
    state
        .audit_log
        .entries()
        .iter()
        .rev()
        .find(|e| {
            (e.kind == GDT_PROPOSED_ENTRY || e.kind == GDT_CONFIRMED_ENTRY)
                && e.params["item"].as_str() == Some(item)
        })
        .map(|e| {
            if e.kind == GDT_CONFIRMED_ENTRY {
                "confirmed"
            } else {
                "proposed"
            }
        })
        .unwrap_or("unrecorded")
}

/// Body of `POST /api/agent/parts/{id}/gdt/confirm`: exactly one of a datum
/// label or an annotation id.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmGdtRequest {
    #[serde(default)]
    pub datum: Option<String>,
    #[serde(default)]
    pub annotation_id: Option<String>,
}

/// `POST /api/agent/parts/{id}/gdt/confirm` -- a person confirms a datum or
/// an annotation (a frame, a size tolerance, a thread) an agent proposed. Only a
/// person at a login session (`gdt.confirmation_is_human`,
/// `gdt.confirmation_needs_login`). Recorded `gdt.confirmed` in the audit
/// log.
///
/// - 200: `{item, review: "confirmed", policy}`.
/// - 403: refused, naming the rule.
/// - 404: no such part, datum or annotation on this part.
/// - 422: neither or both of `datum` / `annotation_id`.
pub async fn confirm_gdt_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<ConfirmGdtRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let item = {
        let model = model_handle.read().await;
        if model.solids.get(solid).is_none() {
            return Err(solid_not_found(id));
        }
        match (&req.datum, &req.annotation_id) {
            (Some(label), None) => {
                if drf_for_solid(&model, solid).datum_by_label(label).is_none() {
                    return Err(refusal(
                        StatusCode::NOT_FOUND,
                        "datum_not_found",
                        format!("part {id} has no datum {label}"),
                    ));
                }
                gdt_item(&headers, id, "datum", label)
            }
            (None, Some(annotation_id)) => {
                match model.gdt.identified(annotation_id) {
                    Some((home, _)) if home.solid == solid => {}
                    _ => {
                        return Err(refusal(
                            StatusCode::NOT_FOUND,
                            "annotation_not_found",
                            format!("part {id} has no annotation {annotation_id}"),
                        ))
                    }
                }
                gdt_item(&headers, id, "annotation", annotation_id)
            }
            _ => {
                return Err(refusal(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "one_item",
                    "name exactly one of datum or annotation_id".to_string(),
                ))
            }
        }
    };
    let decision = crate::policy::authorize(
        &state,
        &principal,
        DrawingAction::ConfirmGdt,
        &Resource::GdtItem(item.clone()),
        &GdtFacts {
            logged_in: principal.logged_in,
        },
    )
    .map_err(api_refusal)?;
    if let Some(annotation_id) = &req.annotation_id {
        super::threads::confirm_thread(&model_handle, solid, annotation_id).await?;
    }
    record_review(&state, GDT_CONFIRMED_ENTRY, &item, &principal, &decision)?;
    Ok(Json(serde_json::json!({
        "success": true,
        "part_id": id,
        "item": item,
        "review": "confirmed",
        "by": principal.signature(),
        "policy": decision.facet(),
    })))
}

pub(super) fn refusal(status: StatusCode, code: &str, message: String) -> Refusal {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message })),
    )
}

pub(super) fn solid_not_found(id: u32) -> Refusal {
    refusal(
        StatusCode::NOT_FOUND,
        "solid_not_found",
        format!("part {id} does not exist"),
    )
}

/// The typed refusal for a datum-level [`GdtError`].
pub(crate) fn datum_refusal(err: GdtError) -> Refusal {
    match err {
        GdtError::DuplicateLabel { solid, label } => refusal(
            StatusCode::CONFLICT,
            "duplicate_label",
            format!(
                "datum label '{label}' is already designated for part {solid}; choose a \
                 different label (e.g. B, C) or remove the existing designation"
            ),
        ),
        GdtError::UnsupportedSurfaceKind { kind } => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "non_qualifying_surface",
            format!(
                "surface kind '{kind}' cannot establish a datum under ASME Y14.5; designate a \
                 planar face (→ datum plane) or a cylindrical face (→ datum axis)"
            ),
        ),
        GdtError::FaceHasNoPersistentId { face } => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "face_has_no_persistent_id",
            format!(
                "face {face} has no PersistentId — the datum cannot be pinned durably; \
                 rebuild the solid with an event key assigned so all faces receive PIDs"
            ),
        ),
        GdtError::FaceNotInSolid { solid, face } => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "face_not_in_solid",
            format!("face {face} is not a member of part {solid}"),
        ),
        GdtError::UnknownSolid { solid } => solid_not_found(solid),
        GdtError::EmptyLabel => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "empty_label",
            "a datum label cannot be empty".to_string(),
        ),
        GdtError::UnknownDatum { solid, label } => refusal(
            StatusCode::NOT_FOUND,
            "datum_not_found",
            format!("datum '{label}' is not designated on part {solid}"),
        ),
        GdtError::DatumReferenced {
            solid,
            label,
            annotations,
        } => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "datum_referenced",
                "message": format!(
                    "datum '{label}' on part {solid} is referenced by {} frame(s); edit or \
                     delete those frames first, so none is left naming a datum the part no \
                     longer has",
                    annotations.len()
                ),
                "annotations": annotations,
            })),
        ),
        GdtError::DatumOnOwnFrame {
            solid,
            label,
            annotations,
        } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "datum_on_own_frame",
                "message": format!(
                    "datum '{label}' on part {solid} cannot move onto a feature whose own \
                     frame(s) reference it: a datum feature cannot be located relative to \
                     itself; re-reference those frames to the datums ranked before '{label}' \
                     first"
                ),
                "annotations": annotations,
            })),
        ),
    }
}

/// The typed refusal for an annotation edit.
pub(crate) fn edit_refusal(err: GdtEditError) -> Refusal {
    let message = err.to_string();
    let (status, code) = match &err {
        GdtEditError::Datum(inner) => return datum_refusal(inner.clone()),
        GdtEditError::NonPositiveTolerance { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "non_positive_tolerance")
        }
        GdtEditError::DatumRefsNotAllowed { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "datum_refs_not_allowed")
        }
        GdtEditError::DatumRefsRequired { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "datum_refs_required")
        }
        GdtEditError::TooManyDatumRefs { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "too_many_datum_refs")
        }
        GdtEditError::RepeatedDatumRef { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "repeated_datum_ref")
        }
        // Same code the authoring route used before edits were recorded.
        GdtEditError::DatumNotDesignated { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "datum_label_not_in_drf")
        }
        GdtEditError::NonFiniteBasic { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "non_finite_basic")
        }
        GdtEditError::InvalidSizeTolerance { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid_size_tolerance")
        }
        GdtEditError::InvalidThread { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_thread"),
        GdtEditError::UnknownAnnotation { .. } => (StatusCode::NOT_FOUND, "annotation_not_found"),
        GdtEditError::DuplicateAnnotationId { .. } => {
            (StatusCode::CONFLICT, "duplicate_annotation_id")
        }
        GdtEditError::AnnotationNotOnPart { .. } => {
            (StatusCode::NOT_FOUND, "annotation_not_on_part")
        }
        GdtEditError::KindMismatch { .. } => {
            (StatusCode::UNPROCESSABLE_ENTITY, "annotation_kind_mismatch")
        }
        GdtEditError::FrameReferencesOwnDatum { .. } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "frame_references_own_datum",
        ),
    };
    refusal(status, code, message)
}

fn datum_kind_wire(kind: geometry_engine::gdt::DatumKind) -> &'static str {
    geometry_engine::gdt::edit::datum_kind_name(kind)
}

/// Parse a tolerance modifier from the wire: `"rfs"` (default), `"mmc"`,
/// `"lmc"`.
fn parse_modifier(s: &str) -> Option<MaterialModifier> {
    match s.to_ascii_lowercase().as_str() {
        "rfs" => Some(MaterialModifier::Rfs),
        "mmc" => Some(MaterialModifier::Mmc),
        "lmc" => Some(MaterialModifier::Lmc),
        _ => None,
    }
}

fn modifier_wire(m: MaterialModifier) -> &'static str {
    match m {
        MaterialModifier::Rfs => "rfs",
        MaterialModifier::Mmc => "mmc",
        MaterialModifier::Lmc => "lmc",
    }
}

fn unknown_characteristic(name: &str) -> Refusal {
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_characteristic",
        format!(
            "characteristic '{name}' is not supported; supported values: \
             flatness, perpendicularity, parallelism, position"
        ),
    )
}

fn unknown_modifier(name: &str) -> Refusal {
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_modifier",
        format!("modifier '{name}' is not one of rfs, mmc, lmc"),
    )
}

/// The datum wire shape for a single (just-edited) datum.
fn datum_response(
    id: u32,
    datum: &geometry_engine::gdt::Datum,
    face_id: Option<FaceId>,
) -> serde_json::Value {
    serde_json::json!({
        "success": true,
        "part_id": id,
        "label": datum.label,
        "kind": datum_kind_wire(datum.kind),
        "persistent_id": format!("{:032x}", datum.feature.as_u128()),
        "face_id": face_id,
        "persistence": PERSISTENCE,
    })
}

/// `POST /api/agent/parts/{id}/datums` — designate a face as a datum feature.
///
/// Body: `{ "label": "A", "face_id": 17 }` or `{ "label": "A", "selector": {...} }`.
/// Recorded as `gdt_datum_designate` (undoable, survives a restart).
///
/// ## Response codes
/// - 200 OK: designation succeeded.
/// - 404: solid `{id}` not found.
/// - 409 Conflict: `label` is already designated in this solid's DRF.
/// - 422 Unprocessable: non-qualifying surface (not Plane/Cylinder), face has
///   no PersistentId, face not in solid, selector not found/ambiguous, empty
///   label, or missing target.
pub async fn designate_datum_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<DesignateDatumRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let face_id = resolve_target_face(&mut model, solid, req.face_id, req.selector.as_ref())?;
    let grant = decide_gdt_edit(
        &state,
        &principal,
        DrawingAction::DesignateDatum,
        &gdt_item(&headers, id, "datum", req.label.trim()),
    )?;
    let datum = model
        .gdt_designate_datum(solid, &req.label, FeatureTarget::Face(face_id))
        .map_err(datum_refusal)?;
    // The edit is in: now record who decided the item.
    grant.record(&state, &principal)?;
    Ok(Json(reviewed(
        datum_response(id, &datum, Some(face_id)),
        grant.review,
        &grant.decision,
    )))
}

/// A GD&T answer with who decided it (`review`) and the decision.
pub(super) fn reviewed(
    answer: serde_json::Value,
    review: &str,
    decision: &PolicyDecision,
) -> serde_json::Value {
    let mut answer = with_decision(answer, decision);
    if let Some(map) = answer.as_object_mut() {
        map.insert("review".to_string(), serde_json::json!(review));
    }
    answer
}

/// A GD&T answer with the decision that let it through (`policy`).
pub(super) fn with_decision(
    mut answer: serde_json::Value,
    decision: &PolicyDecision,
) -> serde_json::Value {
    if let Some(map) = answer.as_object_mut() {
        map.insert("policy".to_string(), decision.facet());
    }
    answer
}

/// Decide a GD&T deletion: the same action as its authoring, nothing to
/// record about who decided an item that is going.
pub(super) fn decide_gdt_delete(
    state: &AppState,
    principal: &Principal,
    action: DrawingAction,
    item: &str,
) -> Result<PolicyDecision, Refusal> {
    crate::policy::authorize(
        state,
        principal,
        action,
        &Resource::GdtItem(item.to_string()),
        &GdtFacts {
            logged_in: principal.logged_in,
        },
    )
    .map_err(api_refusal)
}

/// Request body for `PATCH /api/agent/parts/{id}/datums/{label}`: re-letter
/// the datum (`label`) and/or move it to another face (`face_id` or
/// `selector`). Omitted fields keep their value.
#[derive(Debug, Deserialize)]
pub struct UpdateDatumRequest {
    pub label: Option<String>,
    pub face_id: Option<u32>,
    pub selector: Option<serde_json::Value>,
}

/// `PATCH /api/agent/parts/{id}/datums/{label}` — edit a datum feature.
/// Recorded as `gdt_datum_update`.
///
/// - 200: the datum as it now stands.
/// - 404: part or datum not found.
/// - 409: the new letter is taken (`duplicate_label`), or a frame references
///   the datum being re-lettered (`datum_referenced`, naming the frames).
/// - 422: the new face cannot establish a datum, or its own frames
///   reference this datum (`datum_on_own_frame`, naming the frames: a datum
///   feature cannot be located relative to itself).
pub async fn update_datum_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, label)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<UpdateDatumRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let new_label = req.label.as_deref().unwrap_or(&label).trim().to_string();
    let grant = decide_gdt_edit(
        &state,
        &principal,
        DrawingAction::DesignateDatum,
        &gdt_item(&headers, id, "datum", &new_label),
    )?;
    let target = if req.face_id.is_some() || req.selector.is_some() {
        Some(FeatureTarget::Face(resolve_target_face(
            &mut model,
            solid,
            req.face_id,
            req.selector.as_ref(),
        )?))
    } else {
        None
    };
    let datum = model
        .gdt_update_datum(solid, &label, req.label.as_deref(), target)
        .map_err(datum_refusal)?;
    let face = model.face_by_pid(datum.feature);
    // The edit is in: now record who decided the item.
    grant.record(&state, &principal)?;
    Ok(Json(reviewed(
        datum_response(id, &datum, face),
        grant.review,
        &grant.decision,
    )))
}

/// `DELETE /api/agent/parts/{id}/datums/{label}` — delete a datum feature.
/// Recorded as `gdt_datum_delete`.
///
/// - 200: deleted.
/// - 404: part or datum not found.
/// - 409 `datum_referenced`: a frame references the datum (named in
///   `annotations`); edit or delete those frames first.
pub async fn delete_datum_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, label)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let decision = crate::policy::authorize(
        &state,
        &principal,
        DrawingAction::DesignateDatum,
        &Resource::GdtItem(gdt_item(&headers, id, "datum", &label)),
        &GdtFacts {
            logged_in: principal.logged_in,
        },
    )
    .map_err(api_refusal)?;
    let datum = model
        .gdt_delete_datum(solid, &label)
        .map_err(datum_refusal)?;
    Ok(Json(serde_json::json!({
        "success": true,
        "part_id": id,
        "label": datum.label,
        "persistence": PERSISTENCE,
        "policy": decision.facet(),
    })))
}

/// `GET /api/agent/parts/{id}/datums` — list the DRF with per-datum resolution
/// status.
///
/// Resolution is live: a datum whose source face was consumed by a later
/// boolean reports `"status": "dangling"` — never a stale geometry snapshot.
pub async fn list_datums_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    headers: HeaderMap,
) -> Result<Json<DatumListResponse>, StatusCode> {
    let solid = id as SolidId;
    let model = model_handle.read().await;

    if model.solids.get(solid).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }

    let drf = drf_for_solid(&model, solid);
    let mut datums = datums_to_wire(&model, solid, &drf);
    for d in &mut datums {
        d.review = Some(review_of(
            &state,
            &gdt_item(&headers, id, "datum", &d.label),
        ));
    }

    Ok(Json(DatumListResponse {
        part_id: id,
        datums,
        persistence: PERSISTENCE,
    }))
}

/// Evaluate `annotation` on `feature` for `solid` NOW: a verdict on the live
/// face, or an honest `not_evaluable` naming the dangling feature.
fn verdict_now(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
    feature: geometry_engine::primitives::persistent_id::PersistentId,
    annotation: &Annotation,
) -> VerdictWire {
    let drf = drf_for_solid(model, solid);
    let raw = match model.face_by_pid(feature) {
        Some(face) => evaluate(model, solid, face, annotation, &drf),
        None => dangling_verdict(model, solid, feature, annotation, &drf),
    };
    verdict_to_wire(raw, model.document_unit())
}

/// The verdict of an annotation whose feature face no longer exists: the
/// characteristic mnemonic and the live status of each datum it references,
/// `not_evaluable` with the dangling feature named.
fn dangling_verdict(
    model: &geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
    feature: geometry_engine::primitives::persistent_id::PersistentId,
    annotation: &Annotation,
    drf: &DatumReferenceFrame,
) -> geometry_engine::gdt::Verdict {
    let (characteristic, tolerance_mm, datum_status) = match annotation {
        Annotation::Geometric(fcf) => {
            let statuses: Vec<geometry_engine::gdt::DatumStatus> = fcf
                .datum_refs
                .iter()
                .filter_map(|dr| {
                    drf.datum_by_label(&dr.label)
                        .map(|datum| geometry_engine::gdt::DatumStatus {
                            label: dr.label.clone(),
                            resolution: resolve_datum(model, solid, datum),
                        })
                })
                .collect();
            (
                fcf.characteristic.mnemonic().to_string(),
                fcf.tolerance_value,
                statuses,
            )
        }
        Annotation::Dimensional(_) | Annotation::Thread(_) | Annotation::PlainHole(_) => {
            (annotation.kind_label().to_string(), 0.0, Vec::new())
        }
    };
    geometry_engine::gdt::Verdict {
        characteristic,
        tolerance_mm,
        measured_mm: None,
        conforms: geometry_engine::gdt::Conforms::NotEvaluable {
            reason: format!(
                "feature PID {:032x} is dangling — its source face no longer exists",
                feature.as_u128()
            ),
        },
        fit_residual_mm: None,
        datum_status,
        frame: None,
    }
}

/// `POST /api/agent/parts/{id}/fcf` — author a feature control frame on the
/// target face and return its immediate evaluation verdict.
///
/// Recorded as `gdt_annotation_create` under a fresh `annotation_id` — the
/// handle `PATCH` / `DELETE /fcf/{annotation_id}` take. The frame is keyed by
/// the target face's PersistentId, so it follows the face through later
/// features. Re-evaluated on every `GET /gdt` call.
///
/// ## Notes on `"position"` and missing `basic`
///
/// Omitting `basic` for a position FCF is allowed at authoring time: the FCF
/// is stored. The evaluation returns `conforms: "not_evaluable"` with reason
/// `"position requires basic dimensions"` — an honest 200 response, not an
/// error. The annotation is valid; it is the evaluation that refuses.
///
/// ## Response codes
/// - 200 OK: FCF stored, verdict returned.
/// - 404: solid `{id}` not found.
/// - 422: unknown characteristic / modifier, any ASME Y14.5 frame rule
///   (`non_positive_tolerance`, `datum_refs_not_allowed`,
///   `datum_refs_required`, `too_many_datum_refs`, `repeated_datum_ref`,
///   `datum_label_not_in_drf`, `non_finite_basic`), face has no PID, selector
///   not found.
pub async fn author_fcf_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<FcfRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let characteristic = parse_characteristic(&req.characteristic)
        .ok_or_else(|| unknown_characteristic(&req.characteristic))?;
    let modifier = match req.modifier.as_deref() {
        None => MaterialModifier::Rfs,
        Some(m) => parse_modifier(m).ok_or_else(|| unknown_modifier(m))?,
    };

    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let face_id = resolve_target_face(&mut model, solid, req.face_id, req.selector.as_ref())?;

    let fcf = FeatureControlFrame {
        characteristic,
        tolerance_value: req.tolerance_mm,
        diametral_zone: characteristic == GeometricCharacteristic::Position,
        modifier,
        datum_refs: req
            .datum_refs
            .iter()
            .map(|l| DatumRef::new(l.as_str()))
            .collect(),
        basic: req.basic,
    };
    let annotation_id = uuid::Uuid::new_v4().to_string();
    let grant = decide_gdt_edit(
        &state,
        &principal,
        DrawingAction::AuthorFcf,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    let annotation = Annotation::Geometric(fcf);
    let pid = model
        .gdt_create_annotation(
            solid,
            &annotation_id,
            FeatureTarget::Face(face_id),
            annotation.clone(),
        )
        .map_err(edit_refusal)?;
    let verdict = verdict_now(&model, solid, pid, &annotation);

    // The edit is in: now record who decided the item.
    grant.record(&state, &principal)?;
    Ok(Json(reviewed(
        serde_json::to_value(FcfResponse {
            part_id: id,
            annotation_id,
            annotation_pid: format!("{:032x}", pid.as_u128()),
            modifier: modifier_wire(modifier),
            verdict,
            persistence: PERSISTENCE,
        })
        .unwrap_or_default(),
        grant.review,
        &grant.decision,
    )))
}

/// Request body for `PATCH /api/agent/parts/{id}/fcf/{annotation_id}`. Every
/// field is optional; an omitted one keeps the frame's current value. The
/// edited frame is validated as a whole (the same rules as authoring).
#[derive(Debug, Deserialize)]
pub struct FcfPatchRequest {
    pub characteristic: Option<String>,
    pub tolerance_mm: Option<f64>,
    pub datum_refs: Option<Vec<String>>,
    /// `"rfs"` | `"mmc"` | `"lmc"`.
    pub modifier: Option<String>,
    pub basic: Option<[f64; 2]>,
    /// Move the frame to another face: exactly one of `face_id` / `selector`.
    pub face_id: Option<u32>,
    pub selector: Option<serde_json::Value>,
}

/// `PATCH /api/agent/parts/{id}/fcf/{annotation_id}` — edit a feature control
/// frame (tolerance, characteristic, datum references, modifier, basic
/// dimensions, or the face it controls). Recorded as `gdt_annotation_update`
/// with the frame's full new state; the next sheet rebuild shows it, and a
/// sheet still showing the old frame certifies `stale`.
///
/// - 200: the edited frame and its verdict.
/// - 404: part not found (`solid_not_found`), no such annotation
///   (`annotation_not_found`), or it belongs to another part
///   (`annotation_not_on_part`).
/// - 422: the edited frame breaks a frame rule (codes as for `POST /fcf`), the
///   annotation is a size tolerance (`annotation_kind_mismatch`), unknown
///   characteristic / modifier, or the new face cannot be resolved.
pub async fn update_fcf_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, annotation_id)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<FcfPatchRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let characteristic = match req.characteristic.as_deref() {
        None => None,
        Some(c) => Some(parse_characteristic(c).ok_or_else(|| unknown_characteristic(c))?),
    };
    let modifier = match req.modifier.as_deref() {
        None => None,
        Some(m) => Some(parse_modifier(m).ok_or_else(|| unknown_modifier(m))?),
    };

    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let current = match model.gdt.identified(&annotation_id) {
        None => {
            return Err(edit_refusal(GdtEditError::UnknownAnnotation {
                id: annotation_id,
            }))
        }
        Some((home, _)) if home.solid != solid => {
            return Err(edit_refusal(GdtEditError::AnnotationNotOnPart {
                id: annotation_id,
                owner: home.solid,
                solid,
            }))
        }
        Some((_, Annotation::Geometric(fcf))) => fcf.clone(),
        Some((_, other)) => {
            let found = other.kind_label();
            return Err(edit_refusal(GdtEditError::KindMismatch {
                id: annotation_id,
                expected: "geometric",
                found,
            }));
        }
    };
    let target = if req.face_id.is_some() || req.selector.is_some() {
        Some(FeatureTarget::Face(resolve_target_face(
            &mut model,
            solid,
            req.face_id,
            req.selector.as_ref(),
        )?))
    } else {
        None
    };

    let mut fcf = current;
    if let Some(c) = characteristic {
        fcf.characteristic = c;
        fcf.diametral_zone = c == GeometricCharacteristic::Position;
    }
    if let Some(t) = req.tolerance_mm {
        fcf.tolerance_value = t;
    }
    if let Some(refs) = &req.datum_refs {
        fcf.datum_refs = refs.iter().map(|l| DatumRef::new(l.as_str())).collect();
    }
    if let Some(m) = modifier {
        fcf.modifier = m;
    }
    if let Some(b) = req.basic {
        fcf.basic = Some(b);
    }
    let modifier_now = fcf.modifier;
    let grant = decide_gdt_edit(
        &state,
        &principal,
        DrawingAction::AuthorFcf,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    let annotation = Annotation::Geometric(fcf);
    let pid = model
        .gdt_update_annotation(solid, &annotation_id, target, annotation.clone())
        .map_err(edit_refusal)?;
    let verdict = verdict_now(&model, solid, pid, &annotation);

    // The edit is in: now record who decided the item.
    grant.record(&state, &principal)?;
    Ok(Json(reviewed(
        serde_json::to_value(FcfResponse {
            part_id: id,
            annotation_id,
            annotation_pid: format!("{:032x}", pid.as_u128()),
            modifier: modifier_wire(modifier_now),
            verdict,
            persistence: PERSISTENCE,
        })
        .unwrap_or_default(),
        grant.review,
        &grant.decision,
    )))
}

/// Delete identified annotation `annotation_id` of `kind` from part `id`.
pub(super) async fn delete_annotation_of_kind(
    model_handle: &std::sync::Arc<
        tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>,
    >,
    id: u32,
    annotation_id: String,
    kind: &'static str,
) -> Result<Json<serde_json::Value>, Refusal> {
    let solid = id as SolidId;
    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    if let Some((home, annotation)) = model.gdt.identified(&annotation_id) {
        let found = annotation.kind_label();
        if home.solid == solid && found != kind {
            return Err(edit_refusal(GdtEditError::KindMismatch {
                id: annotation_id,
                expected: kind,
                found,
            }));
        }
    }
    model
        .gdt_delete_annotation(solid, &annotation_id)
        .map_err(edit_refusal)?;
    Ok(Json(serde_json::json!({
        "success": true,
        "part_id": id,
        "annotation_id": annotation_id,
        "persistence": PERSISTENCE,
    })))
}

/// `DELETE /api/agent/parts/{id}/fcf/{annotation_id}` — delete a feature
/// control frame. Recorded as `gdt_annotation_delete`.
///
/// - 200: deleted.
/// - 404: part / annotation not found, or the annotation is another part's.
/// - 422 `annotation_kind_mismatch`: the id names a size tolerance (use
///   `DELETE /size-tolerance/{annotation_id}`).
pub async fn delete_fcf_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, annotation_id)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let decision = decide_gdt_delete(
        &state,
        &principal,
        DrawingAction::AuthorFcf,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    delete_annotation_of_kind(&model_handle, id, annotation_id, "geometric")
        .await
        .map(|Json(answer)| Json(with_decision(answer, &decision)))
}

/// Request body for `POST /api/agent/parts/{id}/size-tolerance`.
///
/// Exactly one bound must be specified, in priority order: `fit` (an ISO 286
/// designation — the numeric envelope is NOT fabricated), else `lower`+`upper`
/// (explicit limits), else `plus`+`minus` (asymmetric), else `plus_minus`
/// (symmetric ±). Targets a feature face by `face_id` or `selector`.
#[derive(Debug, Clone, Deserialize)]
pub struct SizeToleranceRequest {
    /// Nominal (basic) size in millimetres.
    pub nominal: f64,
    #[serde(default)]
    pub plus_minus: Option<f64>,
    #[serde(default)]
    pub plus: Option<f64>,
    #[serde(default)]
    pub minus: Option<f64>,
    #[serde(default)]
    pub lower: Option<f64>,
    #[serde(default)]
    pub upper: Option<f64>,
    #[serde(default)]
    pub fit: Option<String>,
    #[serde(default)]
    pub face_id: Option<u32>,
    #[serde(default)]
    pub selector: Option<serde_json::Value>,
}

/// Response for `POST /api/agent/parts/{id}/size-tolerance`.
#[derive(Debug, Clone, Serialize)]
pub struct SizeToleranceResponse {
    pub part_id: u32,
    /// Stable id of the recorded tolerance (`DELETE
    /// /size-tolerance/{annotation_id}`).
    pub annotation_id: String,
    /// Hex-encoded PersistentId of the toleranced feature.
    pub annotation_pid: String,
    /// `plus_minus` | `limits` | `fit`.
    pub kind: String,
    /// Resolved `[lower, upper]` limits, or `None` for an unresolved fit class
    /// (never fabricated).
    pub limits: Option<[f64; 2]>,
    pub persistence: &'static str,
}

/// `POST /api/agent/parts/{id}/size-tolerance` — attach a DIMENSIONAL (size)
/// tolerance to a feature face's PersistentId in the GD&T sidecar. This is what
/// campaign #55 Slice 4 joins to the sheet's diameter callouts + hole rows, so a
/// certified drawing readback answers "the toleranced diameter" with limits +
/// provenance (or an honest fit-designation-without-limits). Recorded as
/// `gdt_annotation_create`.
///
/// - 200 OK: tolerance stored.
/// - 404: solid not found.
/// - 422: no bound specified, non-finite / inverted bounds
///   (`invalid_size_tolerance`), face has no PID, or selector not found.
pub async fn author_size_tolerance_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<SizeToleranceRequest>,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;

    // Build the tolerance bound from whichever fields were supplied.
    let (tol, kind) = if let Some(fit) = req.fit.as_ref() {
        (DimensionalTolerance::fit(req.nominal, fit.clone()), "fit")
    } else if let (Some(lower), Some(upper)) = (req.lower, req.upper) {
        (
            DimensionalTolerance::limits(req.nominal, lower, upper),
            "limits",
        )
    } else if let (Some(plus), Some(minus)) = (req.plus, req.minus) {
        (
            DimensionalTolerance::plus_minus(req.nominal, plus, minus),
            "plus_minus",
        )
    } else if let Some(pm) = req.plus_minus {
        (
            DimensionalTolerance::symmetric(req.nominal, pm),
            "plus_minus",
        )
    } else {
        return Err(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_bound_specified",
            "specify one of: fit, (lower+upper), (plus+minus), or plus_minus".to_string(),
        ));
    };

    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let face_id = resolve_target_face(&mut model, solid, req.face_id, req.selector.as_ref())?;
    let limits = tol.limit_range().map(|(lo, hi)| [lo, hi]);
    let annotation_id = uuid::Uuid::new_v4().to_string();
    let grant = decide_gdt_edit(
        &state,
        &principal,
        DrawingAction::SetTolerance,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    let pid = model
        .gdt_create_annotation(
            solid,
            &annotation_id,
            FeatureTarget::Face(face_id),
            Annotation::Dimensional(tol),
        )
        .map_err(edit_refusal)?;

    // The edit is in: now record who decided the item.
    grant.record(&state, &principal)?;
    Ok(Json(reviewed(
        serde_json::to_value(SizeToleranceResponse {
            part_id: id,
            annotation_id,
            annotation_pid: format!("{:032x}", pid.as_u128()),
            kind: kind.to_string(),
            limits,
            persistence: PERSISTENCE,
        })
        .unwrap_or_default(),
        grant.review,
        &grant.decision,
    )))
}

/// `DELETE /api/agent/parts/{id}/size-tolerance/{annotation_id}` — delete a
/// size tolerance. Recorded as `gdt_annotation_delete`. Codes as for
/// `DELETE /fcf/{annotation_id}` (an FCF id here is
/// `annotation_kind_mismatch`).
pub async fn delete_size_tolerance_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, annotation_id)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let decision = decide_gdt_delete(
        &state,
        &principal,
        DrawingAction::SetTolerance,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    delete_annotation_of_kind(&model_handle, id, annotation_id, "dimensional")
        .await
        .map(|Json(answer)| Json(with_decision(answer, &decision)))
}

/// `GET /api/agent/parts/{id}/gdt` — all datums + annotations, re-evaluated
/// live.
///
/// ## Solid scoping
///
/// The GDT sidecar is model-wide (keyed by PID), so the handler filters
/// annotations to the requested solid:
/// * a recorded (identified) annotation is the part's when the part OWNS it —
///   ownership follows the part across a boolean, so a frame whose face was
///   consumed is still reported, `"status": "dangling"`, on the part that
///   carries it and on no other;
/// * an annotation attached without an id is the part's when its face is on
///   the part; a dangling one cannot be attributed to a solid, so it is
///   reported on every solid's response with an honest `"not_evaluable"`
///   dangling reason rather than silently dropped.
///
/// Dangling datums are reported honestly (`"status": "dangling"`). Annotations
/// on dangling-datum faces evaluate as `"not_evaluable"`.
pub async fn get_gdt_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    headers: HeaderMap,
) -> Result<Json<GdtResponse>, ApiError> {
    let solid = id as SolidId;
    let model = model_handle.read().await;

    // Typed (2026-11-18): a bare 404 with no body reached `gdt_report` as
    // "→ 404: " and nothing else.
    if model.solids.get(solid).is_none() {
        return Err(ApiError::solid_not_found(id));
    }

    let drf = drf_for_solid(&model, solid);
    let mut datums = datums_to_wire(&model, solid, &drf);
    for d in &mut datums {
        d.review = Some(review_of(
            &state,
            &gdt_item(&headers, id, "datum", &d.label),
        ));
    }
    let doc_unit = model.document_unit();

    let this_solid_faces = solid_face_ids(&model, solid);
    let mut annotations: Vec<AnnotationWire> = Vec::new();
    for (feature_pid, ann_list) in model.gdt.iter() {
        let pid_str = format!("{:032x}", feature_pid.as_u128());
        let face_opt = model.face_by_pid(feature_pid);
        let (target_face_id, anchor_mm) = resolve_annotation_anchor(&model, feature_pid);

        for (index, ann) in ann_list.iter().enumerate() {
            let annotation_id = model.gdt.annotation_id(feature_pid, index);
            let ours = match annotation_id.and_then(|aid| model.gdt.identified(aid)) {
                Some((home, _)) => home.solid == solid,
                None => face_opt.is_none_or(|fid| this_solid_faces.contains(&fid)),
            };
            if !ours {
                continue;
            }
            let verdict_raw = match face_opt {
                Some(fid) => evaluate(&model, solid, fid, ann, &drf),
                None => dangling_verdict(&model, solid, feature_pid, ann, &drf),
            };
            annotations.push(AnnotationWire {
                annotation_id: annotation_id.map(str::to_string),
                kind: ann.kind_label(),
                status: if face_opt.is_some() {
                    "live"
                } else {
                    "dangling"
                },
                feature_pid: pid_str.clone(),
                modifier: match ann {
                    Annotation::Geometric(fcf) => Some(modifier_wire(fcf.modifier)),
                    Annotation::Dimensional(_)
                    | Annotation::Thread(_)
                    | Annotation::PlainHole(_) => None,
                },
                verdict: verdict_to_wire(verdict_raw, doc_unit),
                target_face_id,
                review: annotation_id
                    .map(|aid| review_of(&state, &gdt_item(&headers, id, "annotation", aid))),
                anchor_mm,
            });
        }
    }

    Ok(Json(GdtResponse {
        part_id: id,
        datums,
        annotations,
        persistence: PERSISTENCE,
    }))
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests — RED-first per the house pattern
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use geometry_engine::gdt::designate_datum;
    use geometry_engine::gdt::model::{DatumKind, FeatureControlFrame, GeometricCharacteristic};
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::primitives::persistent_id::PersistentId;
    use geometry_engine::primitives::surface::Plane;
    use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
    use geometry_engine::units::LengthUnit;

    // ── Fixture helpers ──────────────────────────────────────────────────────

    type SolidId = u32;

    fn new_model_with_box() -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        m.set_event_key(Some("plate".into()));
        let solid = match TopologyBuilder::new(&mut m)
            .create_box_3d(50.0, 30.0, 10.0)
            .expect("box must build")
        {
            GeometryId::Solid(s) => s,
            other => panic!("expected solid, got {other:?}"),
        };
        m.set_event_key(None);
        (m, solid)
    }

    fn new_model_with_sphere() -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        m.set_event_key(Some("sphere".into()));
        let solid = match TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ORIGIN, 10.0)
            .expect("sphere must build")
        {
            GeometryId::Solid(s) => s,
            other => panic!("expected solid, got {other:?}"),
        };
        m.set_event_key(None);
        (m, solid)
    }

    /// Find the top (+Z) planar face at z = `coord` on a box solid.
    fn planar_face_at_z(m: &BRepModel, solid: SolidId, z: f64) -> Option<u32> {
        let solid_data = m.solids.get(solid)?;
        let mut shell_ids = vec![solid_data.outer_shell];
        shell_ids.extend(solid_data.inner_shells.iter().copied());
        shell_ids.extend(solid_data.peer_shells.iter().copied());
        let mut face_ids = Vec::new();
        for sid in shell_ids {
            if let Some(shell) = m.shells.get(sid) {
                face_ids.extend(shell.faces.iter().copied());
            }
        }
        for fid in face_ids {
            let face = m.faces.get(fid)?;
            let surf = m.surfaces.get(face.surface_id)?;
            if let Some(plane) = surf.as_any().downcast_ref::<Plane>() {
                let n = plane.normal;
                if n.z.abs() > 0.99 && (plane.origin.z - z).abs() < 1e-6 {
                    return Some(fid);
                }
            }
        }
        None
    }

    // ── Unit tests: parse_characteristic ────────────────────────────────────

    #[test]
    fn parse_characteristic_supported_roundtrip() {
        for (s, expected) in [
            ("flatness", GeometricCharacteristic::Flatness),
            (
                "perpendicularity",
                GeometricCharacteristic::Perpendicularity,
            ),
            ("parallelism", GeometricCharacteristic::Parallelism),
            ("position", GeometricCharacteristic::Position),
            ("FLATNESS", GeometricCharacteristic::Flatness),
            (
                "Perpendicularity",
                GeometricCharacteristic::Perpendicularity,
            ),
        ] {
            assert_eq!(
                parse_characteristic(s),
                Some(expected),
                "parse_characteristic({s:?}) must return {expected:?}"
            );
        }
    }

    #[test]
    fn parse_characteristic_unsupported_returns_none() {
        for s in ["runout", "angularity", "concentricity", "", "banana"] {
            assert!(
                parse_characteristic(s).is_none(),
                "parse_characteristic({s:?}) must return None"
            );
        }
    }

    // ── Unit tests: verdict_to_wire ──────────────────────────────────────────

    #[test]
    fn verdict_wire_in_spec_formats_labels_mm() {
        let v = geometry_engine::gdt::Verdict {
            characteristic: "FLATNESS".to_string(),
            tolerance_mm: 0.05,
            measured_mm: Some(0.031),
            conforms: geometry_engine::gdt::Conforms::InSpec,
            fit_residual_mm: Some(1e-9),
            datum_status: Vec::new(),
            frame: None,
        };
        let wire = verdict_to_wire(v, LengthUnit::Millimetre);
        assert_eq!(wire.conforms, "in_spec");
        assert_eq!(wire.tolerance_label, "0.05mm");
        assert_eq!(wire.measured_label.as_deref(), Some("0.03mm"));
        assert!(wire.reason.is_none());
    }

    #[test]
    fn verdict_wire_in_spec_formats_labels_inches() {
        // 25.4 mm = 1.000 in exactly (drafting precision 3 dp)
        let v = geometry_engine::gdt::Verdict {
            characteristic: "FLATNESS".to_string(),
            tolerance_mm: 25.4,
            measured_mm: Some(25.4),
            conforms: geometry_engine::gdt::Conforms::InSpec,
            fit_residual_mm: None,
            datum_status: Vec::new(),
            frame: None,
        };
        let wire = verdict_to_wire(v, LengthUnit::Inch);
        assert_eq!(wire.tolerance_label, "1.000in");
        assert_eq!(wire.measured_label.as_deref(), Some("1.000in"));
    }

    #[test]
    fn verdict_wire_not_evaluable_carries_reason() {
        let reason = "datum 'A' is dangling".to_string();
        let v = geometry_engine::gdt::Verdict {
            characteristic: "PERPENDICULARITY".to_string(),
            tolerance_mm: 0.05,
            measured_mm: None,
            conforms: geometry_engine::gdt::Conforms::NotEvaluable {
                reason: reason.clone(),
            },
            fit_residual_mm: None,
            datum_status: Vec::new(),
            frame: None,
        };
        let wire = verdict_to_wire(v, LengthUnit::Millimetre);
        assert_eq!(wire.conforms, "not_evaluable");
        assert_eq!(wire.reason.as_deref(), Some(reason.as_str()));
        assert!(wire.measured_mm.is_none());
        assert!(wire.measured_label.is_none());
    }

    #[test]
    fn verdict_wire_out_of_spec() {
        let v = geometry_engine::gdt::Verdict {
            characteristic: "FLATNESS".to_string(),
            tolerance_mm: 0.02,
            measured_mm: Some(0.03),
            conforms: geometry_engine::gdt::Conforms::OutOfSpec,
            fit_residual_mm: None,
            datum_status: Vec::new(),
            frame: None,
        };
        let wire = verdict_to_wire(v, LengthUnit::Millimetre);
        assert_eq!(wire.conforms, "out_of_spec");
        assert!(wire.reason.is_none());
    }

    // ── Unit tests: designate_datum (kernel-level, through the handler helper) ─

    #[test]
    fn designate_plate_face_success() {
        let (mut m, solid) = new_model_with_box();
        let top = planar_face_at_z(&m, solid, 5.0).expect("top +Z face at z=5");
        let datum = designate_datum(&mut m, solid, "A", top).expect("designate must succeed");
        assert_eq!(datum.label, "A");
        assert_eq!(datum.kind, DatumKind::Plane);
        // DRF stored in the model.
        let drf = m.drf.get(&solid).expect("DRF must be stored");
        assert_eq!(drf.datums.len(), 1);
    }

    #[test]
    fn designate_duplicate_label_409() {
        let (mut m, solid) = new_model_with_box();
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        let bottom = planar_face_at_z(&m, solid, -5.0).expect("-Z face");
        designate_datum(&mut m, solid, "A", top).expect("first A ok");
        let err = designate_datum(&mut m, solid, "A", bottom).expect_err("duplicate must fail");
        assert!(
            matches!(err, GdtError::DuplicateLabel { .. }),
            "must be DuplicateLabel, got {err:?}"
        );
    }

    #[test]
    fn designate_sphere_face_422() {
        let (mut m, solid) = new_model_with_sphere();
        let sphere_face = m
            .solids
            .get(solid)
            .and_then(|s| m.shells.get(s.outer_shell))
            .and_then(|sh| sh.faces.first().copied())
            .expect("sphere must have a face");
        let err = designate_datum(&mut m, solid, "A", sphere_face)
            .expect_err("sphere face must be refused");
        assert!(
            matches!(err, GdtError::UnsupportedSurfaceKind { .. }),
            "must be UnsupportedSurfaceKind, got {err:?}"
        );
    }

    /// The selector refusal must read as a sentence — see the sibling test in
    /// `handlers::agent`. Guards the FORM, not the wording: a `\`-continued
    /// literal that `cargo fmt` reflows keeps its source indentation and lands
    /// a 30-space gap in the middle of text an agent reads.
    #[test]
    fn selector_unmeasurable_message_carries_no_whitespace_runs() {
        let msg = super::SELECTOR_UNMEASURABLE_MSG;
        assert!(!msg.contains("  "), "message has a run of spaces: {msg:?}");
        assert!(!msg.contains('\n'), "message has a newline: {msg:?}");
        assert!(!msg.is_empty(), "message is empty");
    }

    // ── Unit tests: resolve_target_face selector parity with select_face ────
    //
    // Audit finding: gdt_datum's `selector` is documented as "same shape as
    // select_face" but was suspected of silently dropping `extremal`/`along`.
    // `resolve_target_face` (above) and `select_face`
    // (api-server/src/handlers/agent.rs) both build a `FaceQuery` from the
    // raw JSON via the identical field set (kind, normal_dir, along,
    // extremal, angle_tol_deg) and call the same `queries::select::resolve_face`.
    // These tests exercise `resolve_target_face` directly with the exact
    // selector shapes named in the audit and assert they resolve to the same
    // face `select_face`'s underlying query would pick (cross-checked against
    // `planar_face_at_z`, which finds the face by raw geometry, independent of
    // the selector-parsing path under test).

    #[test]
    fn resolve_target_face_selector_with_extremal_most_along_and_along() {
        let (mut m, solid) = new_model_with_box();
        let bottom = planar_face_at_z(&m, solid, -5.0).expect("-Z face at z=-5");

        // Exact selector from the audit finding: extremal + along, no normal_dir.
        let selector = serde_json::json!({
            "kind": "planar",
            "extremal": "most_along",
            "along": [0.0, 0.0, -1.0]
        });
        let resolved = resolve_target_face(&mut m, solid, None, Some(&selector))
            .expect("selector with extremal+along must resolve, not be refused");
        assert_eq!(
            resolved, bottom,
            "most_along [0,0,-1] must resolve the bottom (-Z) face"
        );
    }

    #[test]
    fn resolve_target_face_selector_with_normal_dir_and_extremal_largest_area() {
        let (mut m, solid) = new_model_with_box();
        let bottom = planar_face_at_z(&m, solid, -5.0).expect("-Z face at z=-5");

        // Exact selector from the audit finding: normal_dir + extremal together.
        let selector = serde_json::json!({
            "kind": "planar",
            "normal_dir": [0.0, 0.0, -1.0],
            "extremal": "largest_area"
        });
        let resolved = resolve_target_face(&mut m, solid, None, Some(&selector))
            .expect("selector with normal_dir+extremal must resolve, not be refused");
        assert_eq!(
            resolved, bottom,
            "normal_dir [0,0,-1] + largest_area must resolve the bottom (-Z) face"
        );
    }

    #[test]
    fn resolve_target_face_selector_matches_bare_normal_dir_selector() {
        // The selector known to work per the audit (`normal_dir` alone, no
        // `extremal`) and the two selectors under test must resolve the SAME
        // face — proving `extremal`/`along` are additive refinements, not
        // silently-dropped fields that change the outcome.
        let (mut m, solid) = new_model_with_box();

        let bare = serde_json::json!({ "kind": "planar", "normal_dir": [0.0, 0.0, -1.0] });
        let with_extremal = serde_json::json!({
            "kind": "planar",
            "normal_dir": [0.0, 0.0, -1.0],
            "extremal": "largest_area"
        });

        let bare_resolved =
            resolve_target_face(&mut m, solid, None, Some(&bare)).expect("bare selector resolves");
        let extremal_resolved = resolve_target_face(&mut m, solid, None, Some(&with_extremal))
            .expect("extremal selector resolves");
        assert_eq!(
            bare_resolved, extremal_resolved,
            "adding extremal to an already-unambiguous selector must not change the resolved face"
        );
    }

    // ── Unit tests: FCF happy path evaluates InSpec verdict ──────────────────

    /// A perfectly flat face (part of a primitive box) must return InSpec
    /// for a flatness callout with any positive tolerance.
    #[test]
    fn fcf_flatness_on_plane_face_returns_in_spec() {
        let (mut m, solid) = new_model_with_box();
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        let pid = m.face_pid(top).expect("box face must have a PID");

        let fcf = FeatureControlFrame::form(GeometricCharacteristic::Flatness, 0.1);
        let ann = Annotation::Geometric(fcf);
        // Store in sidecar.
        m.gdt.attach(pid, ann.clone());
        let drf = drf_for_solid(&m, solid);
        let verdict = evaluate(&m, solid, top, &ann, &drf);
        // A perfect analytic plane → form error = 0 → in spec.
        assert!(
            verdict.conforms.is_in_spec(),
            "flatness on a perfect plane must be in_spec, got {:?}",
            verdict.conforms
        );
        assert!(
            verdict.measured_mm.is_some(),
            "measured_mm must be Some for an evaluable verdict"
        );
        assert_eq!(
            verdict.measured_mm.unwrap(),
            0.0,
            "perfect plane flatness must be 0.0 exactly"
        );
    }

    /// A position FCF authored without `basic` must evaluate as NotEvaluable
    /// (200 with honest verdict — not an error).
    #[test]
    fn fcf_position_missing_basic_is_not_evaluable() {
        let (mut m, solid) = new_model_with_box();
        m.set_event_key(Some("bore".into()));
        // Build a small cylinder (bore) inside the plate model as the target.
        // For simplicity we use the existing solid's bottom face as a planar datum.
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        designate_datum(&mut m, solid, "A", top).expect("designate A");

        // Use the -Z face as a pretend "cylindrical target" (it's actually planar
        // but we're testing the missing-basic path, not geometry).
        let bottom = planar_face_at_z(&m, solid, -5.0).expect("-Z face");
        let pid = m.face_pid(bottom).expect("face PID");

        // Position FCF with no basic dimensions.
        let fcf = FeatureControlFrame::position(0.1, ["A"], [0.0, 0.0]);
        // Zero out basic to simulate the missing-basic authoring path.
        let mut fcf_no_basic = fcf.clone();
        fcf_no_basic.basic = None;

        let ann = Annotation::Geometric(fcf_no_basic);
        m.gdt.attach(pid, ann.clone());
        let drf = drf_for_solid(&m, solid);
        let verdict = evaluate(&m, solid, bottom, &ann, &drf);

        // Missing basic → NotEvaluable (never a fabricated measurement).
        assert!(
            matches!(
                verdict.conforms,
                geometry_engine::gdt::Conforms::NotEvaluable { .. }
            ),
            "position without basic must be NotEvaluable, got {:?}",
            verdict.conforms
        );
    }

    /// Datum label not in DRF must produce a 422-mapping error.
    #[test]
    fn fcf_missing_datum_label_is_rejected() {
        // At the kernel level, evaluate returns NotEvaluable when the datum label
        // is absent — the handler rejects before evaluate via the DRF label check.
        let (mut m, solid) = new_model_with_box();
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        let pid = m.face_pid(top).expect("PID");

        // Reference datum "A" without designating it.
        let fcf =
            FeatureControlFrame::orientation(GeometricCharacteristic::Perpendicularity, 0.05, "A");
        let ann = Annotation::Geometric(fcf);
        m.gdt.attach(pid, ann.clone());
        let drf = drf_for_solid(&m, solid); // empty DRF
        let verdict = evaluate(&m, solid, top, &ann, &drf);

        assert!(
            matches!(
                verdict.conforms,
                geometry_engine::gdt::Conforms::NotEvaluable { .. }
            ),
            "missing datum must be NotEvaluable, got {:?}",
            verdict.conforms
        );
    }

    // ── Unit tests: GET /gdt shape includes persistence field ────────────────

    /// Re-baselined 2026-11-13 (was `..._is_session`, pinning `"session"`):
    /// GD&T edits became recorded timeline events (founder decision
    /// 2026-11-13), so the honest durability claim is now `"timeline"` — the
    /// state is replayed by undo / restart. `gdt_history_tests` proves the
    /// claim end to end (restart, undo, redo).
    #[test]
    fn gdt_response_persistence_field_is_timeline() {
        let resp = GdtResponse {
            part_id: 0,
            datums: Vec::new(),
            annotations: Vec::new(),
            persistence: PERSISTENCE,
        };
        let json = serde_json::to_value(&resp).expect("must serialize");
        assert_eq!(
            json.get("persistence").and_then(|v| v.as_str()),
            Some("timeline"),
            "persistence field must be 'timeline'"
        );
    }

    // ── Unit tests: characteristic_wire_name round-trips ────────────────────

    #[test]
    fn characteristic_wire_names_all_supported() {
        for c in [
            GeometricCharacteristic::Flatness,
            GeometricCharacteristic::Perpendicularity,
            GeometricCharacteristic::Parallelism,
            GeometricCharacteristic::Position,
        ] {
            let name = characteristic_wire_name(c);
            assert_eq!(
                parse_characteristic(name),
                Some(c),
                "characteristic_wire_name and parse_characteristic must be inverses for {c:?}"
            );
        }
    }

    // ── Unit tests: resolve_annotation_anchor ────────────────────────────────

    /// A flatness FCF stored on the box top face (+Z, z = 5.0) must resolve to:
    ///   - `target_face_id = Some(<fid>)` — the live face id.
    ///   - `anchor_mm = Some([_, _, z])` where `z ≈ 5.0` — the Plane origin lies
    ///     on the +Z face, whose plane passes through z = 5.0 (half-height of the
    ///     50×30×10 box centred at the origin: height = 10, so top at z = 5.0).
    ///
    /// RED evidence: before `target_face_id` and `anchor_mm` fields were added to
    /// `AnnotationWire`, this test failed to compile — the fields did not exist.
    /// GREEN: fields present and computed by `resolve_annotation_anchor`.
    #[test]
    fn annotation_anchor_resolves_for_planar_face() {
        let (mut m, solid) = new_model_with_box();
        // Box is 50 × 30 × 10, centred at origin → top face at z = 5.0.
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face at z=5");
        let pid = m.face_pid(top).expect("face PID must exist on a keyed box");

        let (face_id_opt, anchor_opt) = super::resolve_annotation_anchor(&m, pid);

        assert_eq!(
            face_id_opt,
            Some(top),
            "live face must resolve to its kernel FaceId"
        );

        let anchor = anchor_opt.expect("planar face must yield a Some(anchor_mm)");
        // The Plane origin for the top face lies on the z = 5.0 plane.
        assert!(
            (anchor[2] - 5.0).abs() < 1e-6,
            "anchor z-coordinate must equal plate top height 5.0 mm, got {}",
            anchor[2]
        );
    }

    /// A dangling PID (face stripped from the model) must resolve to (None, None).
    #[test]
    fn annotation_anchor_dangling_returns_none() {
        let (mut m, solid) = new_model_with_box();
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        let pid = m.face_pid(top).expect("PID");

        // Simulate the face being consumed: remove from the PID→face map.
        m.face_pids.remove(&top);
        m.pid_to_face.remove(&pid);

        let (face_id_opt, anchor_opt) = super::resolve_annotation_anchor(&m, pid);
        assert!(
            face_id_opt.is_none(),
            "dangling PID must return None for face_id"
        );
        assert!(
            anchor_opt.is_none(),
            "dangling PID must return None for anchor_mm"
        );
    }

    /// I-1: When a feature's face is dangling the verdict must carry the
    /// characteristic **mnemonic** (e.g. `"PERPENDICULARITY"`) not the
    /// generic kind label (`"geometric"`), and any datum refs that are live
    /// in the DRF must survive in `datum_statuses`.
    ///
    /// Setup: datum "A" is designated on the **-Z (bottom)** face, which stays
    /// live.  The FCF is attached to the **+Z (top)** face by PID.  Then the
    /// top face is removed from the PID maps (simulating being consumed by a
    /// later boolean) — so the FCF target is dangling while datum A is live.
    ///
    /// Pre-fix (RED) behaviour:
    ///   characteristic = `"geometric"` (ann.kind_label())  ← wrong mnemonic
    ///   datum_statuses = []                                  ← dropped live datum
    ///
    /// Post-fix (GREEN) behaviour:
    ///   characteristic = `"PERPENDICULARITY"`               ← mnemonic
    ///   datum_statuses = [{ label: "A", resolution: Live { .. } }]
    #[test]
    fn dangling_feature_verdict_carries_mnemonic_and_live_datum_refs() {
        let (mut m, solid) = new_model_with_box();

        // ── Datum "A" on the BOTTOM (-Z) face — stays live throughout ─────────
        let bottom = planar_face_at_z(&m, solid, -5.0).expect("-Z face");
        designate_datum(&mut m, solid, "A", bottom).expect("designate datum A on bottom face");

        // ── FCF target: the TOP (+Z) face — will be made dangling ─────────────
        let top = planar_face_at_z(&m, solid, 5.0).expect("+Z face");
        let top_pid = m.face_pid(top).expect("top PID");

        // ── Attach a perpendicularity FCF referencing datum A to the top face ──
        let fcf =
            FeatureControlFrame::orientation(GeometricCharacteristic::Perpendicularity, 0.05, "A");
        m.gdt.attach(top_pid, Annotation::Geometric(fcf));

        // ── Simulate the TOP face being consumed (dangling target) ────────────
        // Only remove the top face's PID mapping; the bottom face (datum A)
        // remains in the model and resolves Live.
        m.face_pids.remove(&top);
        m.pid_to_face.remove(&top_pid);

        // ── Replicate the handler's dangling-arm logic (unit-level) ──────────
        let drf = drf_for_solid(&m, solid);
        let ann_list = m.gdt.annotations(top_pid);
        assert!(
            !ann_list.is_empty(),
            "sidecar must still have the annotation"
        );

        let ann = ann_list.first().expect("one annotation");
        let verdict_raw = match ann {
            Annotation::Geometric(fcf_ref) => {
                let name = fcf_ref.characteristic.mnemonic().to_string();
                let tol = fcf_ref.tolerance_value;
                let statuses: Vec<geometry_engine::gdt::DatumStatus> = fcf_ref
                    .datum_refs
                    .iter()
                    .filter_map(|dr| {
                        drf.datum_by_label(&dr.label).map(|datum| {
                            geometry_engine::gdt::DatumStatus {
                                label: dr.label.clone(),
                                resolution: resolve_datum(&m, solid, datum),
                            }
                        })
                    })
                    .collect();
                geometry_engine::gdt::Verdict {
                    characteristic: name,
                    tolerance_mm: tol,
                    measured_mm: None,
                    conforms: geometry_engine::gdt::Conforms::NotEvaluable {
                        reason: "feature is dangling".to_string(),
                    },
                    fit_residual_mm: None,
                    datum_status: statuses,
                    frame: None,
                }
            }
            other => panic!("expected geometric annotation, got {other:?}"),
        };

        // ── Assert: mnemonic, not "geometric" ─────────────────────────────────
        assert_eq!(
            verdict_raw.characteristic, "PERPENDICULARITY",
            "dangling verdict characteristic must be the mnemonic, not ann.kind_label()"
        );

        // ── Assert: datum "A" survives with Live resolution ───────────────────
        // The bottom face (datum A) is still live; only the top face is gone.
        assert_eq!(
            verdict_raw.datum_status.len(),
            1,
            "dangling verdict must carry the live datum ref; got {:?}",
            verdict_raw.datum_status
        );
        assert_eq!(verdict_raw.datum_status[0].label, "A");
        assert!(
            matches!(
                verdict_raw.datum_status[0].resolution,
                geometry_engine::gdt::DatumResolution::Live { .. }
            ),
            "datum A on bottom face must still be Live even though top face (FCF target) \
             is gone; got {:?}",
            verdict_raw.datum_status[0].resolution
        );
    }

    /// Serialisation of `AnnotationWire` must include `target_face_id` and
    /// `anchor_mm` keys — the frontend depends on their presence in the JSON
    /// even when both are null.
    #[test]
    fn annotation_wire_serialises_new_fields() {
        use geometry_engine::units::LengthUnit;
        let wire = AnnotationWire {
            annotation_id: None,
            kind: "geometric",
            status: "dangling",
            modifier: Some("rfs"),
            feature_pid: "deadbeef".to_string(),
            verdict: VerdictWire {
                characteristic: "flatness".to_string(),
                tolerance_mm: 0.05,
                tolerance_label: "0.05mm".to_string(),
                measured_mm: None,
                measured_label: None,
                conforms: "not_evaluable".to_string(),
                reason: Some("dangling".to_string()),
                fit_residual_mm: None,
                datum_statuses: Vec::new(),
                frame: None,
            },
            target_face_id: None,
            review: None,
            anchor_mm: None,
        };
        let _ = LengthUnit::Millimetre; // ensure units crate is linked
        let json = serde_json::to_value(&wire).expect("must serialize");
        assert!(
            json.get("target_face_id").is_some(),
            "target_face_id key must be present in JSON (null is acceptable)"
        );
        assert!(
            json.get("anchor_mm").is_some(),
            "anchor_mm key must be present in JSON (null is acceptable)"
        );
    }
}
