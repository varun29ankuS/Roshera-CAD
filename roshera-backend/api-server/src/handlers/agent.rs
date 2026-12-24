//! Agent-readable REST surface — datum 6.
//!
//! Thin Axum wrappers around the kernel's `readable/` query module
//! (geometry-engine `src/readable/`). Each handler maps directly onto
//! one method of [`BRepModel`]; the kernel is the single source of
//! truth, and this layer adds only the HTTP framing, error mapping,
//! and read-vs-write lock discipline.
//!
//! ## Why a dedicated handler module
//! These endpoints serve agents (LLM tools, external scripts) reading
//! a model. They differ from the existing `geometry` / `datums`
//! handlers in two ways:
//!  1. **Verb-rich URLs.** Agents address geometry by *part identity +
//!     anchor datum* (per the readable-module thesis), so the routes
//!     read like queries — `GET /api/agent/parts`,
//!     `GET /api/agent/parts/{id}/mass` — rather than CRUD.
//!  2. **Wire shapes are the kernel report types.** No DTO translation
//!     layer: the agent gets `PartReport`, `PartSummary`,
//!     `DatumSummary`, etc. exactly as the kernel produces them. Drift
//!     between kernel and wire is impossible because there is no
//!     middle representation.
//!
//! ## Lock discipline
//! Read-only queries (`list_parts`, `query_part`, `parts_near_datum`,
//! `part_distance`, `list_datums`) hold a single `model.read().await`.
//! Cache-warming queries (`mass_properties_for`, `oriented_bbox_for`,
//! `query_face`, `query_edge`) and the mutating `reanchor_part`
//! upgrade to `model.write().await` — the underlying kernel methods
//! take `&mut self` because computing volume / area / length the first
//! time populates a per-entity cache. Subsequent calls are O(1) and
//! still need `&mut`, so the lock cost is paid once per entity per
//! process lifetime.

use crate::error_catalog::{ApiError, ErrorCode};
use crate::part_mgr::ActiveModel;
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use geometry_engine::math::Matrix4;
use geometry_engine::primitives::datum::DatumId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::readable::claim::{
    verify_claim, CheckableClaim, ClaimBinding, ClaimVerdict, Measurement,
};
use geometry_engine::readable::{
    DatumDescriptor, DatumSummary, DistanceReport, EdgeReport, FaceReport, HoverReport,
    ListPartsFilter, MassPropertiesReport, OrientedBBox, PartProximity, PartReport, PartSummary,
};
use serde::{Deserialize, Serialize};

// ───────────────────── parts ────────────────────────────────────────

/// Query parameters for `GET /api/agent/parts`. Both filters are
/// optional and AND-ed by the kernel (matches `ListPartsFilter`'s
/// semantics). An empty query returns every solid in the model.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListPartsQuery {
    /// Restrict to parts whose anchor datum equals this id.
    pub anchor_datum_id: Option<DatumId>,
    /// Case-insensitive substring match against the part's name.
    pub name_contains: Option<String>,
}

/// `GET /api/agent/parts` — list every part as a [`PartSummary`].
///
/// Optional filters: `?anchor_datum_id=N`, `?name_contains=foo`.
/// Filters are AND-ed; an empty query returns the entire model.
pub async fn list_parts(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Query(q): Query<ListPartsQuery>,
) -> Json<Vec<PartSummary>> {
    let model = model_handle.read().await;
    let filter = ListPartsFilter {
        anchor_datum_id: q.anchor_datum_id,
        name_contains: q.name_contains,
    };
    Json(model.list_parts_filtered(&filter))
}

/// `GET /api/agent/parts/{id}` — full agent-facing report for a single
/// part. `404` when the id is unknown or the solid is degenerate.
///
/// Cache-warming on first call — takes a write lock because the kernel
/// drives `Solid::compute_mass_properties` to populate the cached
/// volume / surface-area / centre-of-mass figures stamped into the
/// returned [`PartReport`]. Subsequent calls hit the per-solid cache.
/// Same pattern as `part_mass_properties`.
pub async fn query_part(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<SolidId>,
) -> Result<Json<PartReport>, ApiError> {
    let mut model = model_handle.write().await;
    model
        .query_part(id)
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(id))
}

/// `GET /api/agent/parts/{id}/mass` — mass properties (volume, mass,
/// COG, inertia tensor, principal axes, radius of gyration).
///
/// Cache-warming on first call — takes a write lock because the kernel
/// populates per-entity caches during the divergence-theorem integral.
pub async fn part_mass_properties(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<SolidId>,
) -> Result<Json<MassPropertiesReport>, ApiError> {
    let mut model = model_handle.write().await;
    model
        .mass_properties_for(id)
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(id))
}

/// `GET /api/agent/parts/uuid/{uuid}/mass` — UUID-keyed wrapper around
/// [`part_mass_properties`]. The frontend addresses objects by UUID
/// (the wire `id` of every CAD object); this resolves the UUID to its
/// kernel `SolidId` via [`AppState::get_local_id`] and dispatches to
/// the same mass-properties path.
pub async fn part_mass_properties_by_uuid(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(uuid): Path<uuid::Uuid>,
) -> Result<Json<MassPropertiesReport>, ApiError> {
    let solid_id = state
        .get_local_id(&uuid)
        .ok_or_else(|| ApiError::part_not_found(uuid))?;
    let mut model = model_handle.write().await;
    model
        .mass_properties_for(solid_id)
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(solid_id))
}

/// One variable→measurement binding in a verify-claim request. Parts are
/// addressed by public UUID (the wire id); resolved to a kernel `SolidId`
/// before measuring. A `constant` carries a supplied non-geometric value.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerifyMeasure {
    Volume {
        part: uuid::Uuid,
    },
    SurfaceArea {
        part: uuid::Uuid,
    },
    /// A single face's area (faces are addressed by kernel face id, not UUID —
    /// the agent gets them from render_part `ids` / get_face / select_face).
    FaceArea {
        face: u32,
    },
    /// A single edge's length (kernel edge id).
    EdgeLength {
        edge: u32,
    },
    Constant {
        value: f64,
    },
}

/// A `(var, measure)` pair: binds a variable name in the claim expression to a
/// measurement.
#[derive(Debug, Clone, Deserialize)]
pub struct VerifyBinding {
    pub var: String,
    pub measure: VerifyMeasure,
}

/// Request body for `POST /api/agent/verify-claim`.
#[derive(Debug, Clone, Deserialize)]
pub struct VerifyClaimRequest {
    /// Math expression over the binding variable names, e.g. `"a / v"`.
    pub expr: String,
    pub bindings: Vec<VerifyBinding>,
    pub expected: f64,
    #[serde(default)]
    pub tolerance: Option<f64>,
}

/// `POST /api/agent/verify-claim` — "the notebook that can't lie". Checks an
/// equation/numeric claim against the kernel's GROUND-TRUTH geometry: resolves
/// each part UUID to its `SolidId`, then runs the kernel verifier, returning the
/// three-state verdict (verified / false / refused). A part UUID that doesn't
/// resolve yields `refused` (a structured "couldn't measure that"), not a 404 —
/// the verifier never silently passes.
pub async fn verify_claim_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(req): Json<VerifyClaimRequest>,
) -> Json<ClaimVerdict> {
    let mut bindings = Vec::with_capacity(req.bindings.len());
    let mut unresolved: Vec<String> = Vec::new();
    for b in req.bindings {
        let measure = match b.measure {
            VerifyMeasure::Constant { value } => Some(Measurement::Constant { value }),
            VerifyMeasure::Volume { part } => state
                .get_local_id(&part)
                .map(|solid| Measurement::Volume { solid }),
            VerifyMeasure::SurfaceArea { part } => state
                .get_local_id(&part)
                .map(|solid| Measurement::SurfaceArea { solid }),
            VerifyMeasure::FaceArea { face } => Some(Measurement::FaceArea { face }),
            VerifyMeasure::EdgeLength { edge } => Some(Measurement::EdgeLength { edge }),
        };
        match measure {
            Some(m) => bindings.push(ClaimBinding {
                var: b.var,
                measure: m,
            }),
            None => unresolved.push(b.var),
        }
    }

    // A binding whose part UUID didn't resolve cannot be measured — refuse
    // honestly rather than dropping it and evaluating an incomplete expression.
    if !unresolved.is_empty() {
        return Json(ClaimVerdict {
            verified: false,
            refused: true,
            computed: None,
            expected: req.expected,
            abs_error: None,
            tolerance_used: req
                .tolerance
                .unwrap_or_else(|| req.expected.abs().max(1.0) * 1e-6),
            resolved: Vec::new(),
            unresolved,
        });
    }

    let claim = CheckableClaim {
        expr: req.expr,
        bindings,
        expected: req.expected,
        tolerance: req.tolerance,
    };
    let mut model = model_handle.write().await;
    Json(verify_claim(&claim, &mut model))
}

/// `GET /api/agent/parts/{id}/profile` — the editable MERIDIAN a revolved part
/// was built from: the `(r, z)` half-plane points (returned as `[[r,z],...]`),
/// recovered from the part's retained construction geometry. This is the
/// scientist's editable profile — open it, change a radius, and re-revolve (the
/// #25 edit→regenerate loop). 404 when the part carries no retained profile (it
/// was not built by a parametric revolve).
pub async fn part_revolve_profile(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<SolidId>,
) -> Result<Json<Vec<[f64; 2]>>, ApiError> {
    // The persistent profile store is replay-proof; prefer it, then fall back to
    // the kernel construction geometry.
    if let Some(p) = state.solid_profiles.get(&id) {
        return Ok(Json(p.clone()));
    }
    let model = model_handle.read().await;
    geometry_engine::operations::revolve::get_revolve_meridian(&model, id)
        .map(|rz| Json(rz.into_iter().map(|(r, z)| [r, z]).collect()))
        .ok_or_else(|| {
            if model.solids.get(id).is_none() {
                ApiError::solid_not_found(id)
            } else {
                // Same 404 as before, now with a body that says why.
                ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("part {id} has no revolve profile: it was not made by a revolve"),
                )
                .with_details(serde_json::json!({ "solid_id": id, "has_profile": false }))
            }
        })
}

/// `GET /api/agent/parts/{id}/obb` — oriented bounding box (axes
/// aligned to the part's principal moments of inertia).
pub async fn part_oriented_bbox(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<SolidId>,
) -> Result<Json<OrientedBBox>, ApiError> {
    let mut model = model_handle.write().await;
    model
        .oriented_bbox_for(id)
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(id))
}

/// `GET /api/agent/parts/distance/{a}/{b}` — the true minimum distance
/// between two parts (`surface_to_surface`: proven lower bound, equal to the
/// distance when `distance_exactness` is `exact`; `upper_bound` with its two
/// witness points), their relation (separated / touching / interfering), the
/// bbox-centre distance and direction, and the old tessellated-box hints
/// (`bbox_overlap`, `bbox_gap`).
pub async fn part_distance(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((a, b)): Path<(SolidId, SolidId)>,
) -> Result<Json<DistanceReport>, ApiError> {
    let model = model_handle.read().await;
    model.part_distance(a, b).map(Json).ok_or_else(|| {
        // Either `a` or `b` (or both) is unknown — `part_distance` doesn't
        // report which, so both candidate ids are surfaced rather than
        // guessing one.
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("solid {a} and/or {b} not found"),
        )
        .with_details(serde_json::json!({ "solid_a": a, "solid_b": b }))
    })
}

/// `GET /api/agent/parts/distance/uuid/{a}/{b}` — UUID-keyed wrapper
/// around [`part_distance`]. Resolves both UUIDs through
/// [`AppState::get_local_id`] before dispatching to the kernel, so
/// frontends that address objects by public UUID don't need their
/// own UUID-to-SolidId resolver.
pub async fn part_distance_by_uuid(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((a_uuid, b_uuid)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> Result<Json<DistanceReport>, ApiError> {
    let a = state
        .get_local_id(&a_uuid)
        .ok_or_else(|| ApiError::part_not_found(a_uuid))?;
    let b = state
        .get_local_id(&b_uuid)
        .ok_or_else(|| ApiError::part_not_found(b_uuid))?;
    let model = model_handle.read().await;
    model.part_distance(a, b).map(Json).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("solid {a} and/or {b} not found"),
        )
        .with_details(serde_json::json!({ "solid_a": a, "solid_b": b }))
    })
}

/// Request body for `POST /api/agent/parts/{id}/reanchor`.
///
/// `new_datum_id` is required; `local_transform`, when omitted, leaves
/// the part's existing local transform untouched (equivalent to
/// re-parenting under a new datum without disturbing placement). When
/// supplied, the row-major 4×4 replaces the existing transform.
#[derive(Debug, Clone, Deserialize)]
pub struct ReanchorPartRequest {
    pub new_datum_id: DatumId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_transform: Option<[[f64; 4]; 4]>,
}

/// Response body for `POST /api/agent/parts/{id}/reanchor`. Echoes the
/// applied anchor so the agent can confirm without a follow-up query.
#[derive(Debug, Clone, Serialize)]
pub struct ReanchorPartResponse {
    pub solid_id: SolidId,
    pub datum_id: DatumId,
}

/// `POST /api/agent/parts/{id}/reanchor` — re-anchor a part to a
/// different datum, optionally with a new local-frame offset.
///
/// `404` when the solid id or datum id is unknown; `422` when the
/// kernel mediator fails (e.g. transform composition rejected).
pub async fn reanchor_part(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<SolidId>,
    Json(req): Json<ReanchorPartRequest>,
) -> Result<Json<ReanchorPartResponse>, (StatusCode, Json<serde_json::Value>)> {
    use geometry_engine::readable::query::ReanchorError;

    let mut model = model_handle.write().await;
    let offset = req.local_transform.map(Matrix4::from_rows_array);
    match model.reanchor_part(id, req.new_datum_id, offset) {
        Ok(()) => Ok(Json(ReanchorPartResponse {
            solid_id: id,
            datum_id: req.new_datum_id,
        })),
        Err(ReanchorError::UnknownSolid(_)) => Err(ApiError::solid_not_found(id).into()),
        // No catalog code names an unknown DATUM (only `SolidNotFound` /
        // `PartNotFound` / `TransactionNotFound` / `BranchNotFound` /
        // `DocumentNotFound` exist for 404s) — reusing `SolidNotFound` would
        // misreport which id was wrong, so this stays a manually-built 404
        // body rather than a mislabeled typed error.
        Err(ReanchorError::UnknownDatum(datum_id)) => Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "success": false,
                "error": format!("datum {datum_id} not found"),
                "details": { "datum_id": datum_id },
            })),
        )),
        // The kernel's own diagnosis, previously logged and dropped —
        // carried to the agent now. No catalog code covers a generic
        // kernel-mediator refusal at 422 (the catalog's only 422 is
        // `CheckpointNameRejected`), so this is a manually-built body
        // rather than a mislabeled typed error; see the module-level
        // report on this gap.
        Err(ReanchorError::Internal(msg)) => {
            tracing::warn!("reanchor_part failed: {}", msg);
            Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "success": false,
                    "error": format!("reanchor failed: {msg}"),
                    "details": { "solid_id": id, "kernel_message": msg },
                })),
            ))
        }
    }
}

// ───────────────────── datums ───────────────────────────────────────

/// `GET /api/agent/datums` — agent-rich datum list (carries
/// kind/subkind/origin/frame_z/source_kind on every entry).
///
/// Distinct from `GET /api/datums` (the frontend's `DatumDto` list):
/// the agent surface adds `subkind`, `frame_z`, and `source_kind` so
/// an LLM can plan around what each datum actually represents without
/// follow-up queries.
pub async fn list_datums(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
) -> Json<Vec<DatumSummary>> {
    let model = model_handle.read().await;
    Json(model.list_datums())
}

/// Query parameters for `GET /api/agent/datums/{id}/parts`. `radius`
/// is required and must be non-negative; non-finite or negative values
/// produce an empty result set (matches the kernel contract).
#[derive(Debug, Clone, Deserialize)]
pub struct PartsNearDatumQuery {
    pub radius: f64,
}

/// `GET /api/agent/datums/{id}/parts?radius=R` — every part whose bbox
/// center is within `R` of the supplied datum, ordered ascending by
/// distance.
///
/// Distance metric depends on the datum kind: Euclidean for `Origin`,
/// perpendicular for `Plane(_)`, line-distance for `Axis(_)`. See
/// `BRepModel::parts_near_datum`.
pub async fn parts_near_datum(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<DatumId>,
    Query(q): Query<PartsNearDatumQuery>,
) -> Json<Vec<PartProximity>> {
    let model = model_handle.read().await;
    Json(model.parts_near_datum(id, q.radius))
}

// ───────────────────── faces & edges ────────────────────────────────

/// `GET /api/agent/faces/{id}` — per-face report (surface type, area,
/// boundary edges, neighbouring faces, host solid).
pub async fn query_face(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<FaceReport>, ApiError> {
    let mut model = model_handle.write().await;
    model.query_face(id).map(Json).ok_or_else(|| {
        ApiError::new(
            ErrorCode::SolidNotFound,
            format!("face {id} does not exist"),
        )
        .with_hint("face ids come from render_part 'ids', select_face or get_part")
        .with_details(serde_json::json!({ "face_id": id }))
    })
}

/// `GET /api/agent/edges/{id}` — per-edge report (curve kind, length,
/// start/end vertex world coordinates).
pub async fn query_edge(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<EdgeReport>, StatusCode> {
    let mut model = model_handle.write().await;
    model.query_edge(id).map(Json).ok_or(StatusCode::NOT_FOUND)
}

/// `GET /api/agent/hover/{id}` — resolve a hovered face id into a
/// [`HoverReport`]: the face's report joined with its host part's name and
/// datum-anchored one-liner. The kernel side of the HOVER-α signal pipe —
/// the viewport resolves a raycast to a `FaceId` via the mesh's
/// per-triangle `face_map`, then this turns it into agent-addressable
/// context (which part, anchored where) in one round-trip. Pure query: no
/// model mutation, no timeline event. Cache-warming, so `&mut` like
/// `query_face`. `404` on unknown id.
pub async fn query_hover(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<HoverReport>, StatusCode> {
    let mut model = model_handle.write().await;
    model.query_hover(id).map(Json).ok_or(StatusCode::NOT_FOUND)
}

// ───────────────────── render (agent eyes) ──────────────────────────

/// A render as PNG: with a transparent background when the caller asked
/// for one (`bg=transparent`), else opaque.
pub(crate) fn encode_render(
    frame: &geometry_engine::render::RenderFrame,
    bg: Option<&str>,
) -> Result<Vec<u8>, String> {
    if bg == Some("transparent") {
        frame.to_png_transparent()
    } else {
        frame.to_png()
    }
}

/// Query parameters for `GET /api/agent/parts/{id}/render`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RenderQuery {
    /// `iso` (default) | `front` | `top` | `right`.
    pub view: Option<String>,
    /// `shaded` (default) | `ids` | `depth` | `normals`.
    pub mode: Option<String>,
    /// Square output size in pixels, clamped to 64..=2048. Default 512.
    pub size: Option<usize>,
    /// When `true`, overlay this part's labels as named callouts (the LABELLER
    /// eye) — a leader from each labelled entity's projected anchor to its name.
    /// Default `false`. Honoured in the `shaded` mode (the readable backdrop).
    pub labels: Option<bool>,
    /// `transparent`: the background is see-through, so a themed panel
    /// shows through it (the app's Agent Eye). Default: opaque white.
    #[serde(default)]
    pub bg: Option<String>,
    /// Look from azimuth `az` (degrees about world Z) -- with `el`, and
    /// instead of `view`: the camera stands at that azimuth and elevation and
    /// looks at the part, as `scene_orbit` takes them.
    #[serde(default)]
    pub az: Option<f64>,
    /// Elevation above the horizon, degrees: with `az`.
    #[serde(default)]
    pub el: Option<f64>,
}

/// The camera-to-scene direction of a camera standing at azimuth `az_deg`
/// and elevation `el_deg` (world Z up), and the up hint that is never
/// parallel to it: `scene_orbit`'s convention.
pub(crate) fn orbit_dir(az_deg: f64, el_deg: f64) -> (Vector3Wire3, Vector3Wire3) {
    let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
    let pos = [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()];
    let up = if pos[2].abs() > 0.999 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    ([-pos[0], -pos[1], -pos[2]], up)
}

/// A world direction as three numbers.
pub(crate) type Vector3Wire3 = [f64; 3];

/// One legend row: which RGB in an `ids`-mode image is which face.
#[derive(Debug, Clone, Serialize)]
pub struct FaceLegendEntry {
    pub face_id: u32,
    pub rgb: [u8; 3],
}

/// Wire shape for a rendered view.
#[derive(Debug, Clone, Serialize)]
pub struct RenderResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub view: String,
    pub mode: String,
    /// Populated in `ids` mode: exact color → face mapping (flat colors,
    /// so the mapping survives image resampling).
    pub face_legend: Vec<FaceLegendEntry>,
    /// `diagnostic` mode: count of OPEN (boundary) mesh edges — missing-face
    /// hole rims, drawn red in the image. 0 in other modes.
    pub open_edges: usize,
    /// `diagnostic` mode: count of NON-MANIFOLD mesh edges (3+ triangles —
    /// overlapping/duplicate faces), drawn magenta. 0 in other modes.
    pub nonmanifold_edges: usize,
    /// The look as evidence of the part's reading: `{recorded, newly_seen,
    /// still_unseen}` (`guidance`), or why it was not recorded. Never fails
    /// the look.
    pub guidance: serde_json::Value,
}

/// `GET /api/agent/parts/{id}/render` — the agent's eye.
///
/// Renders the solid through the kernel's deterministic software
/// rasterizer (no GPU, no display). `mode=ids` is set-of-marks for
/// topology: every face a distinct flat color plus a legend, so a
/// vision model can ADDRESS what it sees ("the red face is face 12").
/// `depth`/`normals` are the G-buffer channels — exact depth and
/// orientation, no stereo inference needed.
///
/// Read lock only: rendering tessellates into a scratch mesh and never
/// mutates the model. `404` unknown id / empty tessellation, `400`
/// unknown view or mode.
pub async fn render_part(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, model_key): crate::part_mgr::ActiveModelKeyed,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<crate::auth_middleware::AuthInfo>>,
    headers: axum::http::HeaderMap,
    Query(q): Query<RenderQuery>,
) -> Result<Json<RenderResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::render::{
        render_solid, render_solid_dir, render_solid_with_label_marks, CanonicalView, LabelMark,
        RenderMode, RenderOptions,
    };

    // An orbit look takes both angles or neither.
    let orbit = match (q.az, q.el) {
        (Some(az), Some(el)) => Some((az, el)),
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            let missing = if q.az.is_none() { "az" } else { "el" };
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("az and el are given together: {missing} is missing"),
            )
            .with_details(serde_json::json!({ "parameter": missing })));
        }
    };

    let view_name = q.view.as_deref().unwrap_or("iso");
    let view = match view_name {
        "iso" => CanonicalView::Isometric,
        "front" => CanonicalView::Front,
        "top" => CanonicalView::Top,
        "right" => CanonicalView::Right,
        _ => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("unknown view '{view_name}': expected iso|front|top|right"),
            )
            .with_details(serde_json::json!({ "parameter": "view", "received": view_name })))
        }
    };
    let mode_name = q.mode.as_deref().unwrap_or("shaded");
    let mode = match mode_name {
        "shaded" => RenderMode::Shaded,
        "ids" => RenderMode::FaceIds,
        "depth" => RenderMode::Depth,
        "normals" => RenderMode::Normals,
        "diagnostic" => RenderMode::Diagnostic,
        _ => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("unknown mode '{mode_name}': expected shaded|ids|depth|normals|diagnostic"),
            )
            .with_details(serde_json::json!({ "parameter": "mode", "received": mode_name })))
        }
    };
    let size = q.size.unwrap_or(512).clamp(64, 2048);
    let opts = RenderOptions {
        width: size,
        height: size,
        view,
        mode,
        ..Default::default()
    };

    // The camera-to-scene direction of this look: the orbit's, else the
    // canonical view's.
    let look_dir: [f64; 3] = match orbit {
        Some((az, el)) => orbit_dir(az, el).0,
        None => {
            let d = view.direction();
            [d.x, d.y, d.z]
        }
    };
    let frame = if let Some((az, el)) = orbit {
        let (dir, up) = orbit_dir(az, el);
        let model = model_handle.read().await;
        render_solid_dir(
            &model,
            id as SolidId,
            geometry_engine::math::Vector3::new(dir[0], dir[1], dir[2]),
            geometry_engine::math::Vector3::new(up[0], up[1], up[2]),
            &opts,
        )
        .ok_or_else(|| ApiError::solid_not_found(id))?
    } else if q.labels.unwrap_or(false) {
        // Overlay path: needs a write lock (centroid anchors warm a cache) and
        // the label-aware renderer. Build a callout per label that has a world
        // anchor (name uppercased so the engineering 5×7 font renders it).
        let mut model = model_handle.write().await;
        // COLOR-CODED set-of-marks: each callout = "name — measurement.display",
        // drawn in the label's deterministic colour, with the target face tinted
        // the same colour so the picture itself maps mark → feature.
        let names: Vec<String> = model.list_labels().into_iter().map(|(n, ..)| n).collect();
        let mut marks: Vec<LabelMark> = Vec::new();
        for name in names {
            let Some(anchor) = model.label_anchor(&name) else {
                continue;
            };
            let color = geometry_engine::labels::label_color(&name);
            let measurement = model.label_measurement(&name);
            // The labelled face id (if it is a face label) so the render can tint
            // it; non-face labels still get a coloured callout.
            let target_face = model.resolve_label_face(&name).ok();
            let text = match &measurement {
                Some(m) => format!("{} - {}", name.to_uppercase(), m.display),
                None => name.to_uppercase(),
            };
            marks.push(LabelMark {
                anchor,
                text,
                color,
                target_face,
            });
        }
        render_solid_with_label_marks(&model, id as SolidId, &marks, &opts)
            .ok_or_else(|| ApiError::solid_not_found(id))?
    } else {
        let model = model_handle.read().await;
        render_solid(&model, id as SolidId, &opts).ok_or_else(|| ApiError::solid_not_found(id))?
    };
    let png = encode_render(&frame, q.bg.as_deref())
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;

    // The look is evidence of the part's reading: what it showed, recorded
    // after the image is made (its face-id render on a blocking thread), and
    // never a reason to fail the look.
    let recorded = crate::guidance::record_looks(
        &state,
        &model_handle,
        &model_key,
        vec![id],
        look_dir,
        crate::guidance::actor_of(auth.as_deref(), &headers),
        crate::guidance::session_of(&headers),
    )
    .await
    .pop()
    .map(|(_, r)| r)
    .unwrap_or_else(|| crate::guidance::Recorded::failed("the look was not read"));

    Ok(Json(RenderResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        view: match orbit {
            Some((az, el)) => format!("az {az} el {el}"),
            None => view_name.to_string(),
        },
        mode: mode_name.to_string(),
        face_legend: frame
            .face_legend
            .iter()
            .map(|&(face_id, rgb)| FaceLegendEntry { face_id, rgb })
            .collect(),
        open_edges: frame.open_edges,
        nonmanifold_edges: frame.nonmanifold_edges,
        guidance: recorded.look_json(),
    }))
}

// ───────────────────── section / clip (EYE-2) ───────────────────────

/// Query for `GET /api/agent/parts/{id}/section` — a cutting plane (point +
/// normal). Defaults to the world XY plane through the origin.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SectionQuery {
    pub px: Option<f64>,
    pub py: Option<f64>,
    pub pz: Option<f64>,
    pub nx: Option<f64>,
    pub ny: Option<f64>,
    pub nz: Option<f64>,
}

/// The section's in-plane camera transform (true-shape, looking along normal).
#[derive(Debug, Clone, Serialize)]
pub struct SectionCameraWire {
    pub right: Vec3Wire,
    pub up: Vec3Wire,
    pub scale: f64,
    pub ox: f64,
    pub oy: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SectionResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub units: String,
    pub plane_origin: Vec3Wire,
    pub plane_normal: Vec3Wire,
    /// Measured cross-section area (mm²).
    pub section_area: f64,
    pub extent_u: f64,
    pub extent_v: f64,
    pub camera: SectionCameraWire,
    /// The section as evidence of the part's reading: `{recorded,
    /// newly_cut}`, or why it was not recorded. Never fails the section.
    pub guidance: serde_json::Value,
}

/// `GET /api/agent/parts/{id}/section?px&py&pz&nx&ny&nz` — EYE-2.
///
/// Cuts the solid by the plane and returns a true-shape, dimensioned
/// cross-section render plus the measured area/extents and the in-plane camera
/// (so section points are recoverable from frame + query). Read lock only;
/// `404` if the plane misses the solid or the id is unknown.
pub async fn part_section(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, model_key): crate::part_mgr::ActiveModelKeyed,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<crate::auth_middleware::AuthInfo>>,
    headers: axum::http::HeaderMap,
    Query(q): Query<SectionQuery>,
) -> Result<Json<SectionResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::math::{Point3, Tolerance, Vector3};
    use geometry_engine::render::dimensioned::render_section;

    let origin = Point3::new(
        q.px.unwrap_or(0.0),
        q.py.unwrap_or(0.0),
        q.pz.unwrap_or(0.0),
    );
    let normal = Vector3::new(
        q.nx.unwrap_or(0.0),
        q.ny.unwrap_or(0.0),
        q.nz.unwrap_or(1.0),
    );

    let f = {
        let model = model_handle.read().await;
        // A section the kernel cannot decide reaches the agent as the
        // kernel's refusal (422, naming the faces), not as "no solid".
        render_section(&model, id as SolidId, origin, normal, Tolerance::default()).map_err(
            |e| match e {
                geometry_engine::operations::OperationError::InvalidInput {
                    ref parameter, ..
                } if parameter == "solid_id" => ApiError::solid_not_found(id),
                other => ApiError::from(other),
            },
        )?
    };
    let png = f
        .to_png()
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;
    // The section is evidence of the part's reading: the faces it cut, read
    // on a blocking thread once the render's lock is released.
    let recorded = crate::guidance::record_section_of(
        &state,
        &model_handle,
        &model_key,
        id,
        [origin.x, origin.y, origin.z],
        [normal.x, normal.y, normal.z],
        crate::guidance::actor_of(auth.as_deref(), &headers),
        crate::guidance::session_of(&headers),
    )
    .await;

    Ok(Json(SectionResponse {
        guidance: recorded.section_json(),
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: f.width,
        height: f.height,
        units: f.units.to_string(),
        plane_origin: f.plane_origin.into(),
        plane_normal: f.plane_normal.into(),
        section_area: f.section_area,
        extent_u: f.extent_u,
        extent_v: f.extent_v,
        camera: SectionCameraWire {
            right: f.right.into(),
            up: f.up.into(),
            scale: f.scale,
            ox: f.ox,
            oy: f.oy,
        },
    }))
}

// ───────────────────── axial profile (EYE-PROFILE) ──────────────────

/// Query for `GET /api/agent/parts/{id}/profile`. With no parameters the axis
/// of symmetry is auto-detected from the geometry. To override it, supply an
/// axis point (`ox,oy,oz`) AND direction (`ax,ay,az`); a partial override falls
/// back to auto-detection.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileQuery {
    pub ox: Option<f64>,
    pub oy: Option<f64>,
    pub oz: Option<f64>,
    pub ax: Option<f64>,
    pub ay: Option<f64>,
    pub az: Option<f64>,
}

/// One measured feature dimension on the meridian.
#[derive(Debug, Clone, Serialize)]
pub struct ProfileDimensionWire {
    pub kind: String,
    pub value: f64,
    pub unit: String,
    pub label: String,
    /// Axial station the dimension is taken at (diameters); `null` for spans.
    pub station: Option<f64>,
}

/// Wire shape for the dimensioned axial-profile drawing.
#[derive(Debug, Clone, Serialize)]
pub struct ProfileResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub units: String,
    /// Detected (or supplied) axis of symmetry.
    pub axis_origin: Vec3Wire,
    pub axis_dir: Vec3Wire,
    /// `true` when the section showed an inner wall (a hollow part).
    pub hollow: bool,
    /// Measured feature dimensions (overall length, Ø max/min/exit/base, wall
    /// thickness if hollow, dominant half-angle). The image is the placed
    /// table; this is authoritative.
    pub dimensions: Vec<ProfileDimensionWire>,
}

/// `GET /api/agent/parts/{id}/profile` — EYE-PROFILE, the engineering meridian.
///
/// Sections the solid by a plane CONTAINING its axis of symmetry and returns a
/// dimensioned axial-profile drawing: the meridian outline + chain-dash
/// centerline + feature dimensions (diameters, station heights, wall thickness,
/// half-angle), all MEASURED off the cut — never assumed. The axis is
/// auto-detected (Z fall-back) or supplied via query. Read lock only; `404` on
/// unknown id or when the part has no usable axial section.
pub async fn part_profile(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Query(q): Query<ProfileQuery>,
) -> Result<Json<ProfileResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::math::{Point3, Tolerance, Vector3};
    use geometry_engine::render::profile::render_axial_profile;

    // A full axis override requires both an origin AND a direction; anything
    // less defers to auto-detection.
    let axis_override = match (q.ox, q.oy, q.oz, q.ax, q.ay, q.az) {
        (Some(ox), Some(oy), Some(oz), Some(ax), Some(ay), Some(az)) => {
            Some((Point3::new(ox, oy, oz), Vector3::new(ax, ay, az)))
        }
        _ => None,
    };

    let model = model_handle.read().await;
    let frame = render_axial_profile(&model, id as SolidId, axis_override, Tolerance::default())
        .ok_or_else(|| ApiError::solid_not_found(id))?;
    let png = frame
        .to_png()
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;

    Ok(Json(ProfileResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        units: frame.units.to_string(),
        axis_origin: frame.axis_origin.into(),
        axis_dir: frame.axis_dir.into(),
        hollow: frame.hollow,
        dimensions: frame
            .dimensions
            .into_iter()
            .map(|d| ProfileDimensionWire {
                kind: d.kind,
                value: d.value,
                unit: d.unit,
                label: d.label,
                station: d.station,
            })
            .collect(),
    }))
}

// ───────────────────── viewpoint selection (EYE-6) ──────────────────

/// `GET /api/agent/parts/{id}/best-view` — EYE-6 active perception.
///
/// Returns the most-informative single view (max viewpoint entropy) plus a
/// greedy next-best-view sequence that covers every face — the answer to
/// EYE-5's "request another angle". `?candidates=N` (default 64) sets the
/// Fibonacci view-sphere density. Read lock only; `404` on unknown id.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BestViewQuery {
    pub candidates: Option<usize>,
}

pub async fn part_best_view(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Query(q): Query<BestViewQuery>,
) -> Result<Json<geometry_engine::render::viewpoint::ViewpointReport>, ApiError> {
    use geometry_engine::render::viewpoint::analyze_viewpoints;
    use geometry_engine::tessellation::TessellationParams;

    let n = q.candidates.unwrap_or(64).clamp(8, 256);
    let model = model_handle.read().await;
    analyze_viewpoints(&model, id as SolidId, n, &TessellationParams::default())
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(id))
}

/// Query for `GET /api/agent/parts/{id}/orbit` — render from an arbitrary
/// azimuth/elevation (world Z up). The companion to best-view: once the agent
/// knows where to look, this shows it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OrbitQuery {
    /// `transparent`: the background is see-through, so a themed panel
    /// shows through it (the app's Agent Eye). Default: opaque white.
    #[serde(default)]
    pub bg: Option<String>,
    pub az: Option<f64>,
    pub el: Option<f64>,
    pub mode: Option<String>,
    pub size: Option<usize>,
    /// Tessellation quality of the rendered mesh: `coarse` | `medium` (default)
    /// | `fine`. Coarse is fast for quick orbits; fine resolves curved-surface
    /// silhouettes for inspection.
    pub quality: Option<String>,
}

/// One arbitrary-direction render + its camera basis (so coordinates stay
/// recoverable from frame + query).
#[derive(Debug, Clone, Serialize)]
pub struct OrbitResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub az_deg: f64,
    pub el_deg: f64,
    pub dir: [f64; 3],
    pub mode: String,
    pub open_edges: usize,
    pub nonmanifold_edges: usize,
    /// `scene_orbit`: the look recorded as evidence of each part's reading,
    /// by part id (`{recorded, newly_seen, still_unseen}`, or why not).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guidance: Option<serde_json::Value>,
}

pub async fn part_orbit(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Query(q): Query<OrbitQuery>,
) -> Result<Json<OrbitResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::math::Vector3;
    use geometry_engine::render::{render_solids_dir, CanonicalView, RenderMode, RenderOptions};

    let az = q.az.unwrap_or(45.0).to_radians();
    let el = q.el.unwrap_or(30.0).to_radians();
    // Camera position on the unit sphere (world Z up) → view dir = −position.
    let pos = [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()];
    let dir = Vector3::new(-pos[0], -pos[1], -pos[2]);
    let up_hint = if pos[2].abs() > 0.999 {
        Vector3::new(0.0, 1.0, 0.0)
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };
    let mode_name = q.mode.as_deref().unwrap_or("shaded");
    let mode = match mode_name {
        "shaded" => RenderMode::Shaded,
        "ids" => RenderMode::FaceIds,
        "depth" => RenderMode::Depth,
        "normals" => RenderMode::Normals,
        "diagnostic" => RenderMode::Diagnostic,
        _ => {
            return Err(ApiError::new(
                ErrorCode::InvalidParameter,
                format!("unknown mode '{mode_name}': expected shaded|ids|depth|normals|diagnostic"),
            )
            .with_details(serde_json::json!({ "parameter": "mode", "received": mode_name })))
        }
    };
    let size = q.size.unwrap_or(512).clamp(64, 2048);

    let model = model_handle.read().await;
    // F4c — honour the set_part_color registry so the Agent-Eye "Part" view
    // shows the colour the user set (scene_orbit already does this for the
    // "Assembly" view). render_solids_dir on a single id frames identically to
    // render_solid_dir but takes a per-solid colour; default light grey.
    let color = state
        .solid_colors
        .get(&(id as SolidId))
        .map(|c| *c)
        .unwrap_or([200, 200, 200]);
    let frame = render_solids_dir(
        &model,
        &[id as SolidId],
        &[color],
        dir,
        up_hint,
        &RenderOptions {
            width: size,
            height: size,
            view: CanonicalView::Isometric, // ignored by the direction render
            mode,
            ..Default::default()
        },
    )
    .ok_or_else(|| ApiError::solid_not_found(id))?;
    let png = encode_render(&frame, q.bg.as_deref())
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;

    Ok(Json(OrbitResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        az_deg: q.az.unwrap_or(45.0),
        el_deg: q.el.unwrap_or(30.0),
        dir: [dir.x, dir.y, dir.z],
        mode: mode_name.to_string(),
        open_edges: frame.open_edges,
        nonmanifold_edges: frame.nonmanifold_edges,
        guidance: None,
    }))
}

/// `GET /api/agent/scene/orbit?az&el&mode&size` — the agent's eye on the WHOLE
/// SCENE. Composites every solid in the model into one frame from an arbitrary
/// azimuth/elevation (world Z up), auto-framed to the combined bounds. This is
/// what lets the agent drive the camera and SEE the full assembly (a car, a
/// mechanism) rather than one part at a time. Read lock only; `404` if the scene
/// is empty / tessellates to nothing, `400` on an unknown mode.
pub async fn scene_orbit(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, model_key): crate::part_mgr::ActiveModelKeyed,
    auth: Option<axum::Extension<crate::auth_middleware::AuthInfo>>,
    headers: axum::http::HeaderMap,
    Query(q): Query<OrbitQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use base64::Engine as _;
    use geometry_engine::math::Vector3;
    use geometry_engine::render::{render_solids_dir, CanonicalView, RenderMode, RenderOptions};
    use geometry_engine::tessellation::TessellationParams;

    let az = q.az.unwrap_or(45.0).to_radians();
    let el = q.el.unwrap_or(30.0).to_radians();
    let pos = [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()];
    let dir = Vector3::new(-pos[0], -pos[1], -pos[2]);
    let up_hint = if pos[2].abs() > 0.999 {
        Vector3::new(0.0, 1.0, 0.0)
    } else {
        Vector3::new(0.0, 0.0, 1.0)
    };
    let mode_name = q.mode.as_deref().unwrap_or("shaded");
    let mode = match mode_name {
        "shaded" => RenderMode::Shaded,
        "ids" => RenderMode::FaceIds,
        "depth" => RenderMode::Depth,
        "normals" => RenderMode::Normals,
        "diagnostic" => RenderMode::Diagnostic,
        _ => {
            return ApiError::new(
                ErrorCode::InvalidParameter,
                format!("unknown mode '{mode_name}': expected shaded|ids|depth|normals|diagnostic"),
            )
            .with_details(serde_json::json!({ "parameter": "mode", "received": mode_name }))
            .into_response()
        }
    };
    let size = q.size.unwrap_or(640).clamp(64, 2048);

    let model = model_handle.read().await;
    let ids: Vec<SolidId> = model.solids.iter().map(|(id, _)| id).collect();
    if ids.is_empty() {
        // No catalog code names "the scene has no solids at all" — there is no
        // single id to attach to `SolidNotFound`, and reusing it here would
        // invent a reference that does not exist. An honest bare 404 (no
        // body) beats a fabricated one; see the module-level report.
        return StatusCode::NOT_FOUND.into_response();
    }
    // Per-solid colours from the registry (set via .../color); default light grey.
    let colors: Vec<[u8; 3]> = ids
        .iter()
        .map(|id| {
            state
                .solid_colors
                .get(id)
                .map(|c| *c)
                .unwrap_or([200, 200, 200])
        })
        .collect();
    let frame = render_solids_dir(
        &model,
        &ids,
        &colors,
        dir,
        up_hint,
        &RenderOptions {
            width: size,
            height: size,
            view: CanonicalView::Isometric, // ignored by the direction render
            mode,
            tessellation: match q.quality.as_deref() {
                Some("coarse") => TessellationParams::coarse(),
                Some("fine") => TessellationParams::fine(),
                _ => TessellationParams::default(),
            },
            ..Default::default()
        },
    );
    let frame = match frame {
        Some(f) => f,
        None => {
            // "tessellates to nothing" — every id was found, so `SolidNotFound`
            // would misreport a known-good id as missing; no catalog code
            // covers "the composite render came back empty". Honest bare 404.
            return StatusCode::NOT_FOUND.into_response();
        }
    };
    let png = match encode_render(&frame, q.bg.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            return ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}"))
                .into_response()
        }
    };

    // The look is evidence of each part's reading. Each part's faces are
    // read on their own (one 256 px face-id render per part, on a blocking
    // thread once the render's lock is released): a face hidden only by
    // ANOTHER part still counts as seen of its own part.
    drop(model);
    let mut recorded = serde_json::Map::new();
    for (id, r) in crate::guidance::record_looks(
        &state,
        &model_handle,
        &model_key,
        ids.clone(),
        [dir.x, dir.y, dir.z],
        crate::guidance::actor_of(auth.as_deref(), &headers),
        crate::guidance::session_of(&headers),
    )
    .await
    {
        recorded.insert(id.to_string(), r.look_json());
    }

    Json(OrbitResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        az_deg: q.az.unwrap_or(45.0),
        el_deg: q.el.unwrap_or(30.0),
        dir: [dir.x, dir.y, dir.z],
        mode: mode_name.to_string(),
        open_edges: frame.open_edges,
        nonmanifold_edges: frame.nonmanifold_edges,
        guidance: Some(serde_json::Value::Object(recorded)),
    })
    .into_response()
}

// ───────────────────── ground truth (PILLAR 1) ──────────────────────

/// `GET /api/agent/parts/{id}/truth` — "what did you actually make, and is it
/// real RIGHT NOW?" answered by the KERNEL (provenance + a freshness-gated
/// certificate reading), never by the agent.
///
/// **P1 enforcement.** This handler reads through
/// [`BRepModel::soundness_reading`](geometry_engine::primitives::topology_builder::BRepModel::soundness_reading),
/// which NEVER recomputes — unlike the old path through
/// [`BRepModel::ground_truth`](geometry_engine::primitives::topology_builder::BRepModel::ground_truth)
/// (still used internally, e.g. by export-engine's STEP writer), which
/// silently self-heals a dirty certificate cache by recomputing on the spot.
/// That self-heal is correct for a kernel-internal caller that needs a true
/// answer right now, but wrong for the surface an agent reads "is this
/// sound" from: a silent recompute would let a caller who never explicitly
/// verified get a passing answer anyway, which is exactly the "steering, not
/// constraint" failure this endpoint exists to close. A solid mutated (or
/// never certified) since its last full verification reads back
/// `"status": "stale"` / `"sound": false` — never the previous `Sound`
/// verdict, never a fabricated fresh one — naming `verify_part` as the
/// remedy. Read lock only; `404` on unknown id.
pub async fn part_truth(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use geometry_engine::primitives::provenance::SoundnessReading;

    let model = model_handle.read().await;
    let solid_id = id as SolidId;

    let reading = model
        .soundness_reading(solid_id)
        .ok_or_else(|| ApiError::solid_not_found(id))?;

    let (origin, designed, primitive, inputs) = match model.solid_provenance(solid_id) {
        Some(p) => (
            p.created_by.label(),
            p.created_by.is_designed(),
            p.created_by.is_primitive(),
            p.inputs.clone(),
        ),
        None => ("unrecorded".to_string(), false, false, Vec::new()),
    };

    let body = match reading {
        SoundnessReading::Stale { .. } => serde_json::json!({
            "solid_id": id,
            "origin": origin,
            "designed": designed,
            "primitive": primitive,
            "inputs": inputs,
            "status": "stale",
            "verified": false,
            // Explicit, never omitted: a `Stale` reading reports `sound` as
            // `false`, never `true` and never absent-as-if-true.
            "sound": false,
            "summary": format!(
                "solid {id} — origin={origin} designed={designed} — STALE: \
                 mutated (or never certified) since its last full \
                 verification; the kernel has no current certificate to \
                 report, so none is fabricated"
            ),
            "remedy": "verify_part",
            "reason": SoundnessReading::STALE_REMEDY,
        }),
        SoundnessReading::Sound(cert) | SoundnessReading::Unsound(cert) => {
            let status = if cert.is_sound() { "sound" } else { "unsound" };
            let summary = format!(
                "solid {id} — origin={origin} designed={designed} sound={} \
                 (brep_valid={} watertight={} manifold={} oriented={} euler={} \
                 construction={} labels={} tess_clean={} mesh_clean={})",
                cert.is_sound(),
                cert.brep_valid,
                cert.watertight,
                cert.manifold,
                cert.oriented,
                cert.euler_characteristic,
                cert.construction_consistent.label(),
                cert.labels_consistent.label(),
                cert.tessellation.clean,
                cert.mesh_quality.clean,
            );
            let mut base = crate::certificate_json(&cert);
            if let serde_json::Value::Object(map) = &mut base {
                map.insert("solid_id".into(), serde_json::json!(id));
                map.insert("origin".into(), serde_json::json!(origin));
                map.insert("designed".into(), serde_json::json!(designed));
                map.insert("primitive".into(), serde_json::json!(primitive));
                map.insert("inputs".into(), serde_json::json!(inputs));
                map.insert("status".into(), serde_json::json!(status));
                map.insert("verified".into(), serde_json::json!(true));
                map.insert("summary".into(), serde_json::json!(summary));
            }
            base
        }
    };
    Ok(Json(body))
}

// ───────────────────── occupancy X-ray ──────────────────────────────

/// Query for `GET /api/agent/parts/{id}/occupancy?n=20` — the grid resolution.
/// Clamped to `[4, 48]`; larger grids are rejected because the ASCII slice-stack
/// and the full-grid SDF cost both blow up cubically. Defaults to 20.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OccupancyQuery {
    pub n: Option<usize>,
}

/// Response for the occupancy X-ray. `dims` is `[x, y, z]` (all `n` for the
/// cubic grid). `slices` is the fixed ASCII slice-stack (`'#'`=inside,
/// `'.'`=outside; per-z header `z=k`, then `n` rows of `n` chars, rows by y,
/// cols by x).
#[derive(Debug, Clone, Serialize)]
pub struct OccupancyResponse {
    pub n: usize,
    pub bbox: OccupancyBBoxWire,
    pub dims: [usize; 3],
    pub fill_fraction: f64,
    pub slices: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OccupancyBBoxWire {
    pub min: Vec3Wire,
    pub max: Vec3Wire,
}

/// `GET /api/agent/parts/{id}/occupancy?n=20` — the SDF X-ray.
///
/// Samples the part's EXACT signed-distance field into a coarse `n×n×n`
/// occupancy grid over its (margin-expanded) world bbox and returns it as an
/// ASCII slice-stack — the non-deceivable structural complement to the shaded
/// render and the certificate. Reveals internal cavities, wall thickness, gaps
/// and through-holes a render can occlude. Read lock only (`signed_distance` is
/// a read-only query); `n` clamped to `[4, 48]`; `404` on unknown id.
pub async fn part_occupancy(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Query(q): Query<OccupancyQuery>,
) -> Result<Json<OccupancyResponse>, ApiError> {
    use geometry_engine::queries::occupancy::{occupancy_grid, to_slice_stack};

    // Clamp to the supported range: below 4 the X-ray is too coarse to read,
    // above 48 the ASCII and full-grid SDF cost blow up cubically.
    let n = q.n.unwrap_or(20).clamp(4, 48);

    let model = model_handle.read().await;
    // Unknown id (or a solid with no boundary face) → 404 rather than an
    // all-empty grid, so the agent fails loudly on a bad reference.
    if model.solids.get(id as SolidId).is_none() {
        return Err(ApiError::solid_not_found(id));
    }
    let grid = occupancy_grid(&model, id as SolidId, n, 0.1);
    let slices = to_slice_stack(&grid);

    Ok(Json(OccupancyResponse {
        n: grid.n,
        bbox: OccupancyBBoxWire {
            min: grid.bbox_min.into(),
            max: grid.bbox_max.into(),
        },
        dims: [grid.n, grid.n, grid.n],
        fill_fraction: grid.fill_fraction,
        slices,
    }))
}

/// Body for `POST /api/agent/parts/{id}/color` — RGB 0..255.
#[derive(Debug, Clone, Deserialize)]
pub struct ColorBody {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// `POST /api/agent/parts/{id}/color` — set a part's display colour, consumed by
/// the scene-eye (`/api/agent/scene/orbit`) so the agent sees a coloured
/// assembly. Registry-only (no geometry mutation); returns the stored colour.
///
/// An id that names no live solid is REFUSED (typed `solid_not_found`).
/// Before 2026-11-18 any integer was accepted: the colour was stored, recorded
/// as a durable history event, and reported `success: true` for a part that
/// does not exist (MCP_AUDIT.md §2).
pub async fn set_part_color(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(c): Json<ColorBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if model_handle
        .read()
        .await
        .solids
        .get(id as SolidId)
        .is_none()
    {
        return Err(ApiError::solid_not_found(id)
            .with_hint("set_part_color takes the integer part_id list_parts reports"));
    }
    state.solid_colors.insert(id, [c.r, c.g, c.b]);
    // DURABILITY Slice 3 (#39): record the colour as a durable event so it
    // survives a replay-only boot. Before this, `solid_colors` was RAM-only and
    // a restart lost every colour.
    crate::record_set_color(
        &state,
        state.parts.part_of_model(&model_handle),
        id,
        [c.r, c.g, c.b],
    );
    // Push the colour to the live viewport: resolve the kernel solid id to its
    // public object UUID and broadcast an `ObjectColor` frame. Registry-only
    // when there's no UUID mapping (e.g. a solid never surfaced to the scene) —
    // the colour is still stored for the scene-eye, we just skip the broadcast.
    if let Some(uuid) = state.get_uuid(id) {
        crate::broadcast_object_color(&uuid.to_string(), [c.r, c.g, c.b]);
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "part_id": id,
        "color": [c.r, c.g, c.b],
    })))
}

/// `GET /api/agent/parts/{id}/color` — read a part's display colour. The read
/// half of the colour registry: `color` is `[r,g,b]` if one was set, else `null`
/// (the viewport/scene-eye then uses its default grey). Lets the frontend (#12)
/// apply per-object colour without re-deriving it.
pub async fn get_part_color(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Json<serde_json::Value> {
    let color = state.solid_colors.get(&id).map(|c| *c);
    Json(serde_json::json!({ "part_id": id, "color": color }))
}

// ───────────────────── descriptive selection (PILLAR 3) ─────────────

/// `POST /api/agent/parts/{id}/select-face` — resolve a face by DESCRIPTION, or
/// REFUSE. Body: `{ "kind": "planar|cylindrical|spherical|conical|toroidal|nurbs|any",
/// "normal_dir": [x,y,z]?, "angle_tol_deg": 12?, "extremal":
/// "none|largest_area|smallest_area|most_along", "along": [x,y,z]? }`.
/// 200 → `{face_id, persistent_id}`; 404 → not found; 409 → ambiguous (with the
/// candidate face ids). The kernel never guesses — see queries::select.
pub async fn select_face(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::math::Vector3;
    use geometry_engine::queries::select::{
        resolve_face, Extremal, FaceQuery, SelectError, SurfaceKind,
    };

    let kind = match body.get("kind").and_then(|v| v.as_str()).unwrap_or("any") {
        "planar" | "plane" => SurfaceKind::Planar,
        "cylindrical" | "cylinder" => SurfaceKind::Cylindrical,
        "spherical" | "sphere" => SurfaceKind::Spherical,
        "conical" | "cone" => SurfaceKind::Conical,
        "toroidal" | "torus" => SurfaceKind::Toroidal,
        "nurbs" | "nurbssurface" => SurfaceKind::Nurbs,
        _ => SurfaceKind::Any,
    };
    let vec3 = |key: &str| -> Option<Vector3> {
        body.get(key).and_then(|v| v.as_array()).and_then(|a| {
            if a.len() == 3 {
                Some(Vector3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
            } else {
                None
            }
        })
    };
    let normal_dir = vec3("normal_dir");
    let along = vec3("along").or(normal_dir);
    let extremal = match body
        .get("extremal")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
    {
        "largest_area" | "largest" => Extremal::LargestArea,
        "smallest_area" | "smallest" => Extremal::SmallestArea,
        "most_along" | "topmost" | "furthest" => Extremal::MostAlong(along.unwrap_or(Vector3::Z)),
        _ => Extremal::None,
    };
    let mut q = FaceQuery::new(kind);
    q.normal_dir = normal_dir;
    q.extremal = extremal;
    if let Some(t) = body.get("angle_tol_deg").and_then(|v| v.as_f64()) {
        q.angle_tol_deg = t;
    }

    let mut model = model_handle.write().await;
    match resolve_face(&mut model, id as SolidId, &q) {
        Ok(fid) => {
            // The canonical persistent-id wire form (32 lowercase hex digits),
            // the one the connector route and the Kernel Lens speak.
            let pid = model
                .face_pid(fid)
                .map(|p| crate::assembly_mates::pid_wire::render(p.0));
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "resolved": true,
                    "part_id": id,
                    "face_id": fid,
                    // Stable id that survives edits (if assigned), so the agent
                    // can re-reference this face after a parametric change.
                    "persistent_id": pid,
                })),
            )
        }
        Err(SelectError::NotFound) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "resolved": false, "error": "not_found",
                "message": "no face matches that description",
            })),
        ),
        Err(SelectError::Ambiguous(candidates)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "resolved": false, "error": "ambiguous",
                "message": "several faces match equally well — refine the description",
                "candidates": candidates,
            })),
        ),
        // Undecidable, not contested: one or more candidate faces could not be
        // tested against the query at all (their parametric domain was never
        // measured, so they have no representative normal, area or centroid).
        // The kernel reports both sets rather than answering from the subset it
        // could evaluate — the untestable face is the one that might have won.
        Err(SelectError::Unmeasurable {
            matched,
            unmeasurable,
        }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "resolved": false, "error": "unmeasurable",
                "message": UNMEASURABLE_FACES_MSG,
                "matched": matched,
                "unmeasurable": unmeasurable,
            })),
        ),
    }
}

/// Refusal text for a face selection the kernel could not decide.
///
/// A `const` built with `concat!` rather than a `\`-continued literal: a
/// continued literal is a single token rustfmt is free to reflow onto one line
/// WITHOUT removing the indentation it absorbed, which is how these messages
/// acquired 29-to-37-space runs mid-sentence. `concat!` arms are separate
/// tokens and survive formatting. `handlers::gdt` carries the same pattern.
const UNMEASURABLE_FACES_MSG: &str = concat!(
    "some candidate faces could not be evaluated against this description ",
    "(their parametric domain is unmeasured), so the selection is undecidable"
);

/// As [`UNMEASURABLE_FACES_MSG`], for the entity-agnostic selector paths.
const UNMEASURABLE_ENTITIES_MSG: &str = concat!(
    "some candidate entities could not be evaluated against this description, ",
    "so the selection is undecidable"
);

/// As [`UNMEASURABLE_FACES_MSG`], for the label selector.
const UNMEASURABLE_SELECTOR_MSG: &str = concat!(
    "some candidate entities could not be evaluated against this description ",
    "(unmeasured parametric domain), so the selection is undecidable"
);

/// `POST /api/agent/parts/{id}/select-edge` — resolve an edge by DESCRIPTION, or
/// REFUSE. Body: `{ "curve_kind": "line|arc|circle|nurbs|any", "blend":
/// "any|filleted|chamfered|unblended", "convexity": "any|convex|concave",
/// "direction": [x,y,z]?, "angle_tol_deg": 12?, "extremal":
/// "none|longest|shortest|most_along", "along": [x,y,z]? }`.
/// 200 → `{edge_id, persistent_id}`; 404 → not found; 409 → ambiguous (candidate
/// edge ids). Mirrors `select_face`; the kernel never guesses.
pub async fn select_edge(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::math::Vector3;
    use geometry_engine::queries::select::{
        resolve_edge, BlendFilter, Convexity, CurveKind, EdgeExtremal, EdgeQuery, SelectError,
    };

    let curve_kind = match body
        .get("curve_kind")
        .and_then(|v| v.as_str())
        .unwrap_or("any")
    {
        "line" => CurveKind::Line,
        "arc" => CurveKind::Arc,
        "circle" => CurveKind::Circle,
        "nurbs" => CurveKind::Nurbs,
        _ => CurveKind::Any,
    };
    let blend = match body.get("blend").and_then(|v| v.as_str()).unwrap_or("any") {
        "filleted" | "fillet" => BlendFilter::Filleted,
        "chamfered" | "chamfer" => BlendFilter::Chamfered,
        "unblended" | "none" => BlendFilter::Unblended,
        _ => BlendFilter::Any,
    };
    let convexity = match body
        .get("convexity")
        .and_then(|v| v.as_str())
        .unwrap_or("any")
    {
        "convex" => Convexity::Convex,
        "concave" => Convexity::Concave,
        _ => Convexity::Any,
    };
    let vec3 = |key: &str| -> Option<Vector3> {
        body.get(key).and_then(|v| v.as_array()).and_then(|a| {
            if a.len() == 3 {
                Some(Vector3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
            } else {
                None
            }
        })
    };
    let direction = vec3("direction");
    let along = vec3("along").or(direction);
    let extremal = match body
        .get("extremal")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
    {
        "longest" => EdgeExtremal::Longest,
        "shortest" => EdgeExtremal::Shortest,
        "most_along" | "furthest" => EdgeExtremal::MostAlong(along.unwrap_or(Vector3::Z)),
        _ => EdgeExtremal::None,
    };
    let mut q = EdgeQuery::new(curve_kind);
    q.blend = blend;
    q.convexity = convexity;
    q.direction = direction;
    q.extremal = extremal;
    if let Some(t) = body.get("angle_tol_deg").and_then(|v| v.as_f64()) {
        q.angle_tol_deg = t;
    }

    let mut model = model_handle.write().await;
    match resolve_edge(&mut model, id as SolidId, &q) {
        Ok(eid) => {
            // Canonical persistent-id wire form; see select_face.
            let pid = model
                .edge_pid(eid)
                .map(|p| crate::assembly_mates::pid_wire::render(p.0));
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "resolved": true, "part_id": id, "edge_id": eid, "persistent_id": pid,
                })),
            )
        }
        Err(SelectError::NotFound) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "resolved": false, "error": "not_found",
                "message": "no edge matches that description",
            })),
        ),
        Err(SelectError::Ambiguous(candidates)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "resolved": false, "error": "ambiguous",
                "message": "several edges match equally well — refine the description",
                "candidates": candidates,
            })),
        ),
        // Shared with `select_face` — see the note there. `resolve_edge` does
        // not produce this today; the arm exists so it cannot be introduced
        // there and silently fall through to a wrong status.
        Err(SelectError::Unmeasurable {
            matched,
            unmeasurable,
        }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "resolved": false, "error": "unmeasurable",
                "message": UNMEASURABLE_ENTITIES_MSG,
                "matched": matched,
                "unmeasurable": unmeasurable,
            })),
        ),
    }
}

// ───────────────────── labels (the LABELLER) ────────────────────────

/// Map a kernel [`geometry_engine::labels::LabelError`] onto an HTTP verdict +
/// machine-readable body. `NotFound`/`Dangling` → 404, `EmptyName` → 400. The
/// kernel never guesses; the wire surface mirrors that refusal.
fn label_error_response(
    e: geometry_engine::labels::LabelError,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::labels::LabelError;
    match e {
        LabelError::EmptyName => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "resolved": false, "error": "empty_name",
                "message": "a label name must be non-empty",
            })),
        ),
        LabelError::NotFound => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "resolved": false, "error": "not_found",
                "message": "no label of that kind with that name on this part",
            })),
        ),
        LabelError::Dangling => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "resolved": false, "error": "dangling",
                "message": "the entity this label named no longer exists",
            })),
        ),
        LabelError::MissingAssertion => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "resolved": false, "error": "missing_assertion",
                "message": "an entity label must carry an assertion (a selector or fingerprint) — no bare labels",
            })),
        ),
        LabelError::NameInUse => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "resolved": false, "error": "name_in_use",
                "message": "another label already has that name",
            })),
        ),
    }
}

/// `POST /api/agent/parts/{id}/labels` — pin a human-readable NAME to a
/// topological entity or a cross-section. The shared vocabulary between agent
/// and user. Body (JSON):
/// * `{ "name": "throat", "kind": "vertex|edge|face", "entity_id": 12,
///     "description"?: "..." }` — attach BY ID, or
/// * `{ "name": "throat", "kind": "face", "selector": { ...select-face body... },
///     "description"?: "..." }` — attach BY DESCRIPTION (Pillar 3): the kernel
///     resolves the selector (or REFUSES on ambiguity/not-found) and labels the
///     result, or
/// * `{ "name": "midspan", "kind": "section", "origin": [x,y,z],
///     "normal": [x,y,z], "description"?: "..." }` — name a cutting plane.
///
/// 200 → `{ created|replaced, name, kind, entity_id?|plane? }`; 400 invalid
/// name/kind/body; 404 selector not-found; 409 selector ambiguous.
pub async fn create_label(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::labels::{AttachOutcome, LabelKind};
    use geometry_engine::math::Vector3;

    let name = match body.get("name").and_then(|v| v.as_str()) {
        Some(n) => n.to_string(),
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "missing_name"})),
            )
        }
    };
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let kind_str = body.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let vec3 = |key: &str| -> Option<Vector3> {
        body.get(key).and_then(|v| v.as_array()).and_then(|a| {
            if a.len() == 3 {
                Some(Vector3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
            } else {
                None
            }
        })
    };

    let mut model = model_handle.write().await;

    // Section label: a named plane (not a topological entity).
    if kind_str.eq_ignore_ascii_case("section") {
        let (origin, normal) = match (vec3("origin"), vec3("normal")) {
            (Some(o), Some(n)) => (o, n),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "section_requires_origin_and_normal",
                    })),
                )
            }
        };
        let origin_pt = geometry_engine::math::Point3::new(origin.x, origin.y, origin.z);
        return match model.label_section(&name, origin_pt, normal, description) {
            Ok(outcome) => (
                StatusCode::OK,
                Json(serde_json::json!({
                    "success": true,
                    "created": outcome == AttachOutcome::Created,
                    "replaced": outcome == AttachOutcome::Replaced,
                    "part_id": id, "name": name, "kind": "section",
                    "plane": { "origin": [origin.x, origin.y, origin.z],
                               "normal": [normal.x, normal.y, normal.z] },
                })),
            ),
            Err(e) => label_error_response(e),
        };
    }

    // Entity label: vertex / edge / face, by id or by selector.
    let kind = match LabelKind::from_tag(kind_str) {
        Some(k) => k,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "unknown_kind",
                    "message": "kind must be vertex|edge|face|section",
                })),
            )
        }
    };

    // Resolve the target entity id: explicit `entity_id`, or by `selector`.
    // D4: when attached BY SELECTOR, the selector IS the assertion (re-run on
    // every resolve); BY ID, the kernel captures the entity's fingerprint.
    let selector_spec: Option<geometry_engine::labels::SelectorSpec>;
    let entity_id: u32 = if let Some(eid) = body.get("entity_id").and_then(|v| v.as_u64()) {
        selector_spec = None;
        eid as u32
    } else if let Some(sel) = body.get("selector").filter(|v| !v.is_null()) {
        match resolve_selector(&mut model, id as SolidId, kind, sel) {
            Ok((eid, spec)) => {
                selector_spec = Some(spec);
                eid
            }
            Err(resp) => return resp,
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "missing_target",
                "message": "provide entity_id or selector",
            })),
        );
    };

    let attach = match (kind, selector_spec) {
        (LabelKind::Face, Some(spec)) => model.label_face_with_assertion(
            entity_id,
            &name,
            geometry_engine::labels::LabelAssertion::Selector(spec),
            description,
        ),
        (LabelKind::Edge, Some(spec)) => model.label_edge_with_assertion(
            entity_id,
            &name,
            geometry_engine::labels::LabelAssertion::Selector(spec),
            description,
        ),
        (LabelKind::Face, None) => model.label_face(entity_id, &name, description),
        (LabelKind::Edge, None) => model.label_edge(entity_id, &name, description),
        (LabelKind::Vertex, _) => model.label_vertex(entity_id, &name, description),
    };
    match attach {
        Ok(outcome) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "success": true,
                "created": outcome == AttachOutcome::Created,
                "replaced": outcome == AttachOutcome::Replaced,
                "part_id": id, "name": name, "kind": kind.tag(),
                "entity_id": entity_id,
            })),
        ),
        Err(e) => label_error_response(e),
    }
}

/// Resolve a `selector` JSON body (the same shape as `select-face` /
/// `select-edge`) to a single entity id of the requested `kind`, or return the
/// refusal response. Only `face`/`edge` selectors are supported (a vertex has
/// no descriptive selector yet); a `vertex` kind with a selector is rejected.
fn resolve_selector(
    model: &mut geometry_engine::primitives::topology_builder::BRepModel,
    solid: SolidId,
    kind: geometry_engine::labels::LabelKind,
    sel: &serde_json::Value,
) -> Result<(u32, geometry_engine::labels::SelectorSpec), (StatusCode, Json<serde_json::Value>)> {
    use geometry_engine::labels::{EdgeSelectorSpec, FaceSelectorSpec, LabelKind, SelectorSpec};
    use geometry_engine::math::Vector3;
    use geometry_engine::queries::select::{
        resolve_edge, resolve_face, BlendFilter, CurveKind, EdgeExtremal, EdgeQuery, Extremal,
        FaceQuery, SelectError, SurfaceKind,
    };

    let vec3 = |key: &str| -> Option<Vector3> {
        sel.get(key).and_then(|v| v.as_array()).and_then(|a| {
            if a.len() == 3 {
                Some(Vector3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
            } else {
                None
            }
        })
    };
    let refuse = |e: SelectError| -> (StatusCode, Json<serde_json::Value>) {
        match e {
            SelectError::NotFound => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "resolved": false, "error": "selector_not_found",
                    "message": "no entity matches that description",
                })),
            ),
            SelectError::Ambiguous(c) => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "resolved": false, "error": "selector_ambiguous",
                    "message": "several entities match — refine the description",
                    "candidates": c,
                })),
            ),
            SelectError::Unmeasurable {
                matched,
                unmeasurable,
            } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "resolved": false, "error": "selector_unmeasurable",
                    "message": UNMEASURABLE_SELECTOR_MSG,
                    "matched": matched,
                    "unmeasurable": unmeasurable,
                })),
            ),
        }
    };

    let v3arr = |v: Option<Vector3>| v.map(|d| [d.x, d.y, d.z]);

    match kind {
        LabelKind::Face => {
            let surf_tag = sel
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("any")
                .to_string();
            let surf = match surf_tag.as_str() {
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
            let extremal_tag = sel
                .get("extremal")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .to_string();
            // Geometry-aware extremals (the throat / exit recognizers) carry the
            // symmetry axis in the selector body so a proposal confirms verbatim.
            let axis_origin = vec3("axis_origin");
            let axis_dir = vec3("axis_dir");
            let spec_axis = match (axis_origin, axis_dir) {
                (Some(o), Some(d)) => Some(geometry_engine::queries::select::Axis {
                    origin: o,
                    direction: d,
                }),
                _ => None,
            };
            let extremal = match extremal_tag.as_str() {
                "largest_area" | "largest" => Extremal::LargestArea,
                "smallest_area" | "smallest" => Extremal::SmallestArea,
                "most_along" | "topmost" | "furthest" => {
                    Extremal::MostAlong(along.unwrap_or(Vector3::Z))
                }
                "min_radius_station" | "min_radius" => match spec_axis {
                    Some(a) => Extremal::MinRadiusStation(a),
                    None => Extremal::None,
                },
                "axial_extremal_cap" | "axial_cap" => match spec_axis {
                    Some(a) => Extremal::AxialExtremalCap(a),
                    None => Extremal::None,
                },
                _ => Extremal::None,
            };
            let mut q = FaceQuery::new(surf);
            q.normal_dir = normal_dir;
            q.extremal = extremal;
            if let Some(t) = sel.get("angle_tol_deg").and_then(|v| v.as_f64()) {
                q.angle_tol_deg = t;
            }
            let spec = SelectorSpec::Face(FaceSelectorSpec {
                surface: surf_tag,
                normal_dir: v3arr(normal_dir),
                angle_tol_deg: q.angle_tol_deg,
                extremal: extremal_tag,
                along: v3arr(along),
                axis_origin: v3arr(axis_origin),
                axis_dir: v3arr(axis_dir),
            });
            resolve_face(model, solid, &q)
                .map(|fid| (fid, spec))
                .map_err(refuse)
        }
        LabelKind::Edge => {
            let curve_tag = sel
                .get("curve_kind")
                .and_then(|v| v.as_str())
                .unwrap_or("any")
                .to_string();
            let curve_kind = match curve_tag.as_str() {
                "line" => CurveKind::Line,
                "arc" => CurveKind::Arc,
                "circle" => CurveKind::Circle,
                "nurbs" => CurveKind::Nurbs,
                _ => CurveKind::Any,
            };
            let blend_tag = sel
                .get("blend")
                .and_then(|v| v.as_str())
                .unwrap_or("any")
                .to_string();
            let blend = match blend_tag.as_str() {
                "filleted" | "fillet" => BlendFilter::Filleted,
                "chamfered" | "chamfer" => BlendFilter::Chamfered,
                "unblended" | "none" => BlendFilter::Unblended,
                _ => BlendFilter::Any,
            };
            let direction = vec3("direction");
            let along = vec3("along").or(direction);
            let extremal_tag = sel
                .get("extremal")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .to_string();
            let extremal = match extremal_tag.as_str() {
                "longest" => EdgeExtremal::Longest,
                "shortest" => EdgeExtremal::Shortest,
                "most_along" | "furthest" => EdgeExtremal::MostAlong(along.unwrap_or(Vector3::Z)),
                _ => EdgeExtremal::None,
            };
            let mut q = EdgeQuery::new(curve_kind);
            q.blend = blend;
            q.direction = direction;
            q.extremal = extremal;
            if let Some(t) = sel.get("angle_tol_deg").and_then(|v| v.as_f64()) {
                q.angle_tol_deg = t;
            }
            let spec = SelectorSpec::Edge(EdgeSelectorSpec {
                curve: curve_tag,
                blend: blend_tag,
                direction: v3arr(direction),
                angle_tol_deg: q.angle_tol_deg,
                extremal: extremal_tag,
                along: v3arr(along),
            });
            resolve_edge(model, solid, &q)
                .map(|eid| (eid, spec))
                .map_err(refuse)
        }
        LabelKind::Vertex => Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "no_vertex_selector",
                "message": "a vertex label must be attached by entity_id (no descriptive selector)",
            })),
        )),
    }
}

/// `GET /api/agent/parts/{id}/labels` — list every label on this part: its
/// name, kind, optional world anchor (the callout point), and description. In
/// name order. Read path warms the centroid cache, so it takes a write lock.
pub async fn list_labels(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Json<serde_json::Value> {
    use geometry_engine::labels::AssertionStatus;
    let mut model = model_handle.write().await;
    // Snapshot (name, kind, anchor, description) first — list_labels warms the
    // centroid cache — then enrich each with measurement / colour / conformance /
    // stale. The per-label fields are ADDITIVE: existing consumers that read only
    // name / kind / anchor / description keep working unchanged.
    let base: Vec<(
        String,
        &'static str,
        Option<geometry_engine::math::Point3>,
        Option<String>,
    )> = model.list_labels();
    let labels: Vec<serde_json::Value> = base
        .into_iter()
        .map(|(name, kind, anchor, description)| {
            let color = geometry_engine::labels::label_color_hex(&name);
            let measurement = model.label_measurement(&name).map(|m| {
                serde_json::json!({
                    "value": m.value,
                    "unit": m.unit,
                    "kind": m.kind.tag(),
                    "display": m.display,
                })
            });
            let conformance = model.label_conformance(&name);
            // A section label is its own claim and always holds; an entity label
            // is stale when its assertion no longer re-verifies.
            let stale = model.verify_label_assertion_mut(&name) == AssertionStatus::Stale;
            serde_json::json!({
                "name": name,
                "kind": kind,
                "anchor": anchor.map(|p| [p.x, p.y, p.z]),
                "color": color,
                "measurement": measurement,
                "conformance": conformance,
                "stale": stale,
                "description": description,
            })
        })
        .collect();
    Json(serde_json::json!({ "part_id": id, "labels": labels }))
}

/// `GET /api/agent/parts/{id}/labels/{name}/resolve` — resolve a NAME back to
/// the live entity (or section plane) it pins. 200 → the resolved target; 404
/// → not-found / dangling; the kernel never guesses.
pub async fn resolve_label(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, name)): Path<(u32, String)>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::labels::{AssertionStatus, LabelError, LabelKind, LabelTarget};
    // Write lock: the `_checked` resolve RE-RUNS the label's assertion (D4),
    // which warms the selector centroid cache. No geometry is mutated.
    let mut model = model_handle.write().await;
    let (target, description) = match model.label(&name) {
        Some(l) => (l.target.clone(), l.description.clone()),
        None => return label_error_response(LabelError::NotFound),
    };
    match target {
        LabelTarget::Section(p) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "resolved": true, "part_id": id, "name": name, "kind": "section",
                "plane": { "origin": [p.origin.x, p.origin.y, p.origin.z],
                           "normal": [p.normal.x, p.normal.y, p.normal.z] },
                "stale": false,
                "description": description,
            })),
        ),
        LabelTarget::Entity { kind, .. } => {
            // Resolve to a live id AND re-verify the assertion. A `Stale` verdict
            // is surfaced HONESTLY (`stale:true`) — the id is the named entity's
            // last-known live id, but the claim that justified the name no longer
            // holds, so the caller must not blindly trust it.
            let resolved = match kind {
                LabelKind::Face => model
                    .resolve_label_face_checked(&name)
                    .map(|(fid, st)| ("face", fid, st)),
                LabelKind::Edge => model
                    .resolve_label_edge_checked(&name)
                    .map(|(eid, st)| ("edge", eid, st)),
                LabelKind::Vertex => model
                    .resolve_label_vertex(&name)
                    .map(|vid| ("vertex", vid, model.verify_label_assertion(&name))),
            };
            match resolved {
                Ok((tag, eid, status)) => {
                    let stale = status == AssertionStatus::Stale;
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "resolved": true, "part_id": id, "name": name,
                            "kind": tag, "entity_id": eid,
                            "stale": stale,
                            "description": description,
                        })),
                    )
                }
                Err(e) => label_error_response(e),
            }
        }
    }
}

/// `DELETE /api/agent/parts/{id}/labels/{name}` — REMOVE a label by name. 200
/// when it existed and was removed; 404 when there was no such name (the kernel
/// reports honestly rather than pretending). Fixes the "a mislabel can't be
/// removed" gap.
pub async fn delete_label(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, name)): Path<(u32, String)>,
) -> (StatusCode, Json<serde_json::Value>) {
    let mut model = model_handle.write().await;
    if model.delete_label(&name) {
        (
            StatusCode::OK,
            Json(serde_json::json!({ "deleted": true, "part_id": id, "name": name })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "deleted": false, "part_id": id, "name": name,
                "error": "not_found", "message": "no label of that name on this part",
            })),
        )
    }
}

/// Body for `PATCH /api/agent/parts/{id}/labels/{name}` — the new name.
#[derive(serde::Deserialize)]
pub struct RenameLabelRequest {
    pub new_name: String,
}

/// `PATCH /api/agent/parts/{id}/labels/{name}` — RENAME a label, preserving its
/// binding (target + assertion + description). 200 on success; 404 when `name`
/// is unknown; 409 when `new_name` is already taken by a different label (refuse,
/// never clobber); 400 when `new_name` is empty.
pub async fn rename_label(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, name)): Path<(u32, String)>,
    Json(body): Json<RenameLabelRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::labels::LabelError;
    let mut model = model_handle.write().await;
    match model.rename_label(&name, &body.new_name) {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "renamed": true, "part_id": id,
                "old_name": name, "new_name": body.new_name.trim(),
            })),
        ),
        Err(LabelError::NotFound) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "renamed": false, "part_id": id, "old_name": name,
                "error": "not_found", "message": "no label of that name on this part",
            })),
        ),
        Err(LabelError::NameInUse) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "renamed": false, "part_id": id, "old_name": name, "new_name": body.new_name,
                "error": "name_in_use", "message": "another label already has that name; remove it first",
            })),
        ),
        Err(LabelError::EmptyName) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "renamed": false, "part_id": id, "old_name": name,
                "error": "empty_name", "message": "the new label name must be non-empty",
            })),
        ),
        Err(e) => label_error_response(e),
    }
}

/// `GET /api/agent/parts/{id}/propose-labels` — D3 AUTO-PROPOSE. The kernel
/// recognizes features (throat / exit / chamber / fillet …) and SUGGESTS a name
/// plus the ASSERTION that pins it — it does NOT apply them. Confirming a
/// proposal = `POST .../labels` with `name` + a `selector` equal to the
/// proposal's assertion (the user owns the name, the kernel owns the claim).
/// Write lock (the recognizers run Pillar-3 selectors that warm the centroid
/// cache); `404` on unknown id.
pub async fn propose_labels(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::labels::{LabelAssertion, SelectorSpec};
    let mut model = model_handle.write().await;
    if model.solids.get(id as SolidId).is_none() {
        return ApiError::solid_not_found(id).into();
    }
    let proposals = model.propose_labels(id as SolidId);
    // Render each proposal's assertion as the exact `selector` body the agent
    // would POST to confirm it — so confirming is a copy-paste, not a re-derive.
    let selector_json = |spec: &SelectorSpec| -> serde_json::Value {
        match spec {
            SelectorSpec::Face(s) => {
                let mut o = serde_json::Map::new();
                o.insert("kind".into(), serde_json::json!(s.surface));
                if let Some(n) = s.normal_dir {
                    o.insert("normal_dir".into(), serde_json::json!(n));
                }
                o.insert("extremal".into(), serde_json::json!(s.extremal));
                if let Some(a) = s.along {
                    o.insert("along".into(), serde_json::json!(a));
                }
                if let Some(ao) = s.axis_origin {
                    o.insert("axis_origin".into(), serde_json::json!(ao));
                }
                if let Some(ad) = s.axis_dir {
                    o.insert("axis_dir".into(), serde_json::json!(ad));
                }
                o.insert("angle_tol_deg".into(), serde_json::json!(s.angle_tol_deg));
                serde_json::Value::Object(o)
            }
            SelectorSpec::Edge(s) => {
                let mut o = serde_json::Map::new();
                o.insert("curve_kind".into(), serde_json::json!(s.curve));
                o.insert("blend".into(), serde_json::json!(s.blend));
                if let Some(d) = s.direction {
                    o.insert("direction".into(), serde_json::json!(d));
                }
                o.insert("extremal".into(), serde_json::json!(s.extremal));
                if let Some(a) = s.along {
                    o.insert("along".into(), serde_json::json!(a));
                }
                o.insert("angle_tol_deg".into(), serde_json::json!(s.angle_tol_deg));
                serde_json::Value::Object(o)
            }
        }
    };
    let body: Vec<serde_json::Value> = proposals
        .into_iter()
        .map(|p| {
            let selector = match &p.assertion {
                LabelAssertion::Selector(spec) => Some(selector_json(spec)),
                LabelAssertion::Fingerprint(_) => None,
            };
            serde_json::json!({
                "suggested_name": p.suggested_name,
                "kind": p.kind,
                "confidence": p.confidence,
                "rationale": p.rationale,
                "selector": selector,
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "part_id": id, "proposals": body })),
    )
}

// ───────────────────── coverage / ambiguity (EYE-5) ─────────────────

/// `GET /api/agent/parts/{id}/coverage` — EYE-5 honesty protocol.
///
/// Reports which faces the 4 standard views actually show vs leave unseen, so
/// an agent knows when it must request another angle instead of assuming full
/// coverage. Read lock only; `404` on unknown id / empty tessellation.
pub async fn part_coverage(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<geometry_engine::render::dimensioned::CoverageReport>, ApiError> {
    use geometry_engine::render::dimensioned::coverage_report;
    use geometry_engine::tessellation::TessellationParams;

    let model = model_handle.read().await;
    coverage_report(&model, id as SolidId, &TessellationParams::default())
        .map(Json)
        .ok_or_else(|| ApiError::solid_not_found(id))
}

// ───────────────────── perception (feedback-as-default) ─────────────

/// The `?fast=1` (certificate-NOT-run) perception of a part — B-Rep validity,
/// export-mesh counts and dims — queryable for ANY existing solid without the
/// full certificate.
///
/// It carries NO `sound` field: B-Rep validity is one conjunct of soundness,
/// not soundness, and this path never runs the certificate that decides it
/// (`certificate: "not_run"`). The verdict lives on the default path.
#[derive(Debug, Clone, Serialize)]
pub struct PartPerception {
    pub solid_id: u32,
    /// Always [`crate::CERTIFICATE_NOT_RUN`]: the marker that no soundness
    /// verdict was computed for this response.
    pub certificate: &'static str,
    /// The exact B-Rep validity (`validate_solid_scoped`, Standard) — the one
    /// check this path ran. Not the soundness verdict.
    pub brep_valid: bool,
    /// Human/agent-readable one-liner: says the certificate did not run, and
    /// what the B-Rep check found.
    pub verdict: String,
    /// Export-mesh watertightness (display/STL quality), measured on the
    /// export tessellation — a valid solid can show `false` here from
    /// tessellation T-junctions without being broken. Named for the mesh it
    /// was measured on, never the certificate's own `watertight`.
    pub export_mesh_watertight: bool,
    /// Export-mesh boundary / non-manifold edge counts, measured — likewise
    /// never under the certificate's `open_edges` / `nonmanifold_edges`.
    pub export_mesh_open_edges: usize,
    pub export_mesh_nonmanifold_edges: usize,
    /// [L, W, H] world extents, or null if degenerate.
    pub dims: Option<[f64; 3]>,
}

/// Query for `GET /api/agent/parts/{id}/perception`.
///
/// DEFAULT: the FULL kernel certificate (`certify_solid` — coarse internal
/// tessellation, memoized, O(n) spatial hash for self-intersection).
/// Callers opt OUT via `?fast=1` to get only the lightweight B-Rep + mesh-count
/// block (~5 ms, read lock only). `?full=1` is accepted as a no-op confirmation
/// (full cert is the default) for backward compatibility.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PerceptionQuery {
    #[serde(default)]
    pub fast: Option<String>,
    // NOTE: `?full=1` is a backward-compat no-op alias — full cert is now the
    // default. Axum's Query extractor ignores unknown params, so `?full=1`
    // requests still deserialize and route to the default full-cert path; no
    // field is needed for it.
}

impl PerceptionQuery {
    /// True iff the caller explicitly opted OUT of the full certificate via
    /// `?fast=1` / `?fast=true`.
    fn wants_fast(&self) -> bool {
        self.fast
            .as_deref()
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }
}

/// `GET /api/agent/parts/{id}/perception` — the part's validity verdict.
///
/// DEFAULT: the FULL kernel certificate (`sound` = `certify_solid().is_sound()`,
/// every dimension: self-intersection, construction-consistency, labels,
/// tessellation- and mesh-quality). `certify_solid` uses a COARSE internal
/// tessellation (manifold @ chord 0.1, self-intersection @ chord 0.5) and is
/// MEMOIZED per solid (repeat calls are cache hits). Write lock — `certify_solid`
/// warms a per-face centroid cache; geometry is never mutated.
///
/// `?fast=1` OPTS OUT to the lightweight block (B-Rep validity + coarse mesh
/// counts + L×W×H, ~5 ms, read lock only). `?full=1` is a no-op alias that
/// continues to return the full cert (for backward compatibility). `404` on
/// unknown id / empty tessellation.
pub async fn part_perception(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Query(q): Query<PerceptionQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use geometry_engine::harness::watertight::manifold_report;
    use geometry_engine::math::Tolerance;
    use geometry_engine::primitives::provenance::SoundnessReading;
    use geometry_engine::primitives::validation::{validate_solid_scoped, ValidationLevel};

    let sid = id as SolidId;
    // Document-level durability disclosure (read once, guard dropped before
    // any further `.await`): `None` for the common case (off/empty/active),
    // `Some` only when the SERVED document is a clean prefix of the
    // persisted log, not the whole thing — see `quarantine_disclosure`.
    let durability_status = state.durability_status.read().await.clone();
    let durability_disclosure = crate::durability::quarantine_disclosure(&durability_status)
        .map(|s| serde_json::to_value(s))
        .transpose()
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("durability status serialization failed: {e}"),
            )
        })?;

    if q.wants_fast() {
        // OPT-OUT (`?fast=1`): lightweight (cheap, read lock): B-Rep validity + coarse mesh counts + dims.
        let model = model_handle.read().await;
        if model.solids.get(sid).is_none() {
            return Err(ApiError::solid_not_found(id));
        }
        // `manifold_report` returning `None` here means the solid exists but
        // produced no mesh (degenerate), not that the id is unknown — the
        // catalog has no code for that distinction, so this reuses
        // `solid_not_found` as the closest honest fit (imprecise but still
        // names the right solid); see the module-level report.
        let report =
            manifold_report(&model, sid, 0.5, 1e-6).ok_or_else(|| ApiError::solid_not_found(id))?;
        let valid =
            validate_solid_scoped(&model, sid, Tolerance::default(), ValidationLevel::Standard)
                .is_valid;
        let dims = model.solid_world_bbox(sid).map(|b| {
            let s = b.size();
            [s.x, s.y, s.z]
        });
        // `report.closed`, not a zero test on the raw boundary-edge count
        // (spelling it here would trip this file's own source gate): the
        // kernel's closure verdict also declines when the weld could not
        // ADDRESS some vertices (`ManifoldReport::refused_weld_vertices`),
        // which this report's own re-weld by position would otherwise hide.
        // `report.manifold` is `nonmanifold_edges == 0` by definition, so the
        // manifold half is unchanged. The raw counts still ship below as
        // `export_mesh_open_edges`/`export_mesh_nonmanifold_edges` — facts,
        // not verdicts.
        let mesh_watertight = report.closed && report.manifold;
        // No soundness verdict is reached on this path — the string says so
        // rather than reading "OK" off B-Rep validity (the shared constants
        // are the ones a `"fast": true` mutating response carries).
        let verdict = if valid {
            crate::VERDICT_CERT_NOT_RUN.to_string()
        } else {
            crate::VERDICT_BREP_INVALID_CERT_NOT_RUN.to_string()
        };
        // P1 (never-recomputing) staleness read — the read lock held here
        // is enough; `soundness_reading` takes `&self`. `brep_valid` and the
        // export-mesh facts above are live B-Rep/mesh facts, not the P1-gated certificate, so
        // they are reported regardless of `verified`.
        let reading = model
            .soundness_reading(sid)
            .unwrap_or(SoundnessReading::Stale { solid_id: sid });
        // Reconcile: always pending on the fast path — no write lock means no
        // `calculate_solid_volume`, so the write-path fingerprint cannot be
        // reproduced without upgrading the lock. Use the default (full) path to
        // get the reconcile report.
        let mut perception_val = serde_json::to_value(PartPerception {
            solid_id: id,
            certificate: crate::CERTIFICATE_NOT_RUN,
            brep_valid: valid,
            verdict,
            export_mesh_watertight: mesh_watertight,
            export_mesh_open_edges: report.boundary_edges,
            export_mesh_nonmanifold_edges: report.nonmanifold_edges,
            dims,
        })
        .unwrap_or_else(|_| serde_json::json!({}));
        if let serde_json::Value::Object(ref mut map) = perception_val {
            map.insert(
                "reconcile".to_string(),
                serde_json::json!({ "status": "pending" }),
            );
            // `verified`/`status` name whether a fresh full certificate for
            // this solid exists in the kernel's memo at all (this path never
            // computes one, and states no `sound` of its own).
            map.insert(
                "verified".to_string(),
                serde_json::json!(!reading.is_stale()),
            );
            map.insert(
                "status".to_string(),
                serde_json::json!(reading.status_label()),
            );
            // Document-level context BESIDE the part-level verdict above —
            // `sound`/`verdict` stay a true statement about THIS solid;
            // `durability` (present only on a quarantined document) is the
            // separate, document-wide fact that a slice of history was
            // withheld. Never rewrites the part verdict's meaning.
            if let Some(d) = durability_disclosure.clone() {
                map.insert("durability".to_string(), d);
            }
        }
        return Ok(Json(perception_val));
    }

    // DEFAULT (and `?full=1` no-op alias): the FULL certificate. Write lock —
    // `certify_solid` warms a per-face centroid cache; geometry is never
    // mutated. This IS the explicit-verification mechanism `verify_part`
    // (roshera-mcp's `tools/perception.ts`) relies on — it calls this exact
    // path via `?full=1` — and MCP's ambient `perceive()` calls it after
    // every tool by design ("feedback-as-default"; see
    // `part_perception_endpoint_full_by_default_lightweight_with_fast` and
    // `export_succeeds_after_explicit_verification` in
    // `router_integration_tests.rs`). That contract is deliberately left
    // untouched here — this only ADDS the same honest `status`/`verified`
    // fields the `?fast=1` path above now reports, read via
    // `soundness_reading` AFTER the recompute so they describe the
    // just-established state rather than asserting one.
    let mut model = model_handle.write().await;
    if model.solids.get(sid).is_none() {
        return Err(ApiError::solid_not_found(id));
    }
    let report =
        manifold_report(&model, sid, 0.5, 1e-6).ok_or_else(|| ApiError::solid_not_found(id))?;
    let valid = validate_solid_scoped(&model, sid, Tolerance::default(), ValidationLevel::Standard)
        .is_valid;
    let dims = model.solid_world_bbox(sid).map(|b| {
        let s = b.size();
        [s.x, s.y, s.z]
    });
    let cert = model.certify_solid(sid);
    let sound = cert.is_sound();
    // Shared with the write path's ambient perception AND with the
    // unsound-base gate's refusal (`main.rs::VERDICT_SOUND`/`VERDICT_UNSOUND`).
    // The MCP client gate reads THIS field and interpolates it into its own
    // refusal, so the constant is what keeps the client-side and server-side
    // refusals quoting the kernel identically.
    let verdict = if sound {
        crate::VERDICT_SOUND.to_string()
    } else {
        crate::VERDICT_UNSOUND.to_string()
    };
    // Reconcile cache lookup — mirrors the write path (certified_response in
    // main.rs): same four inputs, same `perception_fingerprint` function.
    // The write lock is already held so `calculate_solid_volume` (which warms
    // the mass-props cache) is safe here.
    let face_count = model.solid_outer_face_count(sid).unwrap_or(0) as u64;
    let volume = model.calculate_solid_volume(sid).unwrap_or(0.0);
    let fp = crate::perception_fingerprint(id, valid, face_count, volume);
    let reconcile_json = match state.reconcile_cache.get(&(id, fp)) {
        Some(rep) => serde_json::to_value(rep.value().as_ref())
            .unwrap_or_else(|_| serde_json::json!({ "status": "pending" })),
        None => serde_json::json!({ "status": "pending" }),
    };
    // Post-recompute freshness read (never itself recomputes): reports the
    // state `certify_solid` just established. Additive, uniform with the
    // `?fast=1` path's own `status`/`verified` fields.
    let status = model
        .soundness_reading(sid)
        .map(|r| r.status_label())
        .unwrap_or("stale");
    let mut body = serde_json::json!({
        "solid_id":          id,
        "sound":             sound,
        "status":            status,
        "verified":          status != "stale",
        "verdict":           verdict,
        // B-Rep + export-mesh facts (kept for backward compatibility).
        "valid":             valid,
        "watertight":        cert.watertight,
        "open_edges":        report.boundary_edges,
        "nonmanifold_edges": report.nonmanifold_edges,
        "dims":              dims,
        // The full kernel certificate — every soundness dimension.
        "cert":              crate::certificate_json(&cert),
        // Advisory dual-eye reconcile report, or {"status":"pending"} when the
        // async worker has not yet completed a report for the current solid state.
        "reconcile":         reconcile_json,
    });
    // Document-level context BESIDE the part-level verdict above (never
    // rewrites it) — present only when `state.durability_status` reads
    // `Quarantined`, so a non-quarantined document's payload is unchanged.
    if let Some(d) = durability_disclosure {
        if let serde_json::Value::Object(ref mut map) = body {
            map.insert("durability".to_string(), d);
        }
    }
    Ok(Json(body))
}

// ───────────────────── features + measure (EYE-4) ───────────────────

/// Wire shape for `GET /api/agent/parts/{id}/features`: every face's analytic
/// feature dimensions plus a distinct-diameter summary.
#[derive(Debug, Clone, Serialize)]
pub struct FeaturesResponse {
    pub features: Vec<geometry_engine::readable::FeatureDim>,
    /// Distinct cylindrical (bore/boss) diameters present, each with a count.
    pub diameters: Vec<DiameterCount>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiameterCount {
    pub diameter: f64,
    pub count: usize,
}

/// `GET /api/agent/parts/{id}/features` — EYE-4 feature extraction.
///
/// Reads analytic feature sizes straight off each face (cylinder diameters +
/// axes, plane normals) so an agent can ask "what holes/bosses and how big"
/// without measuring pixels. Read lock only; `404` on unknown id.
pub async fn part_features(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<FeaturesResponse>, ApiError> {
    use geometry_engine::readable::{cylindrical_diameters, extract_features};

    let model = model_handle.read().await;
    if model.solids.get(id as SolidId).is_none() {
        return Err(ApiError::solid_not_found(id));
    }
    let features = extract_features(&model, id as SolidId);
    let diameters = cylindrical_diameters(&model, id as SolidId)
        .into_iter()
        .map(|(diameter, count)| DiameterCount { diameter, count })
        .collect();
    Ok(Json(FeaturesResponse {
        features,
        diameters,
    }))
}

// ───────────────────── DFM (design-for-manufacturability) ───────────

/// `POST /api/agent/parts/{id}/dfm` — run a DFM rule pack against a solid
/// (kernel `dfm/` subsystem: `geometry_engine::dfm::packs::evaluate`).
///
/// Body is a [`geometry_engine::dfm::PackParams`] verbatim — tagged by
/// `pack` (`"fdm"`, `"injection_molding"`, `"cnc_3_axis"`, `"cnc_turning"`,
/// `"sheet_metal"`, `"casting"`; the process packs default every omitted
/// threshold), evaluated by [`geometry_engine::dfm::analyze`]; the response
/// adds `animations` ([`geometry_engine::dfm::animation::animate_report`]),
/// one explanation per violation. The SAME type
/// [`geometry_engine::dfm::DfmReport::params`] echoes back. No DTO
/// translation layer, matching this module's own stated convention (see
/// module docs): the agent supplies and receives the kernel's own report
/// type, so backend/agent drift is impossible.
///
/// Every face of the solid (outer shell + every inner shell) is the
/// candidate set handed to the pack — enumerating "every face of a solid"
/// is the caller's one-line job per `dfm::packs` module docs ("why
/// `faces: &[FaceId]`, not `model`/`solid`"). Read lock only: DFM analysis
/// warms no per-entity cache, unlike `/mass` or `/obb`.
///
/// 404 — solid not found in the active model.
/// 422 — the kernel refuses the analysis outright (a dangling face/solid
///       reference, a solid that fails an analyzer's soundness
///       precondition, or — P1 enforcement — a solid that has not been
///       fully verified since its last mutation) —
///       [`geometry_engine::dfm::DfmError`]'s reason is surfaced verbatim.
///       This is distinct from a rule reading `Unverifiable` inside a 200
///       response: that is an honest per-rule refusal, a VALUE in the
///       report, never an HTTP error (spec §4). So are a rule's `refused`
///       places and `not_applicable`.
pub async fn part_dfm_check(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(params): Json<geometry_engine::dfm::PackParams>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::dfm::analyze as dfm_analyze;

    let model = model_handle.read().await;
    let solid_id = id as SolidId;
    if model.solids.get(solid_id).is_none() {
        return ApiError::solid_not_found(id).into();
    }

    // P1 ENFORCEMENT — refuse pre-flight, before any rule runs, when the
    // solid has been mutated (or never certified) since its last full
    // verification. A DFM `pass` computed against unverified geometry is
    // exactly the "laundering a guess as authority" failure this gate
    // closes. Read-only: `soundness_reading` never recomputes, so this
    // check cannot silently "fix" the staleness it is here to catch.
    if model
        .soundness_reading(solid_id)
        .map(|r| r.is_stale())
        .unwrap_or(false)
    {
        let err = geometry_engine::dfm::DfmError::UnverifiedSolid { solid: solid_id };
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "dfm_stale_solid",
                "reason": err.to_string(),
                "remedy": "verify_part",
            })),
        );
    }

    // A verified-UNSOUND solid is refused too (DFM audit 2026-11-22): the
    // stale gate above let a solid whose CURRENT certificate says unsound
    // through, so every rule measured geometry the kernel itself rejects.
    if let Some(reading) = model.soundness_reading(solid_id) {
        if !reading.is_sound() && !reading.is_stale() {
            let err = geometry_engine::dfm::DfmError::UnsoundSolid {
                detail: format!(
                    "solid {solid_id} is certified {} — DFM measures sound geometry only",
                    reading.status_label()
                ),
            };
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "error": "dfm_unsound_solid",
                    "reason": err.to_string(),
                    "remedy": "repair the solid, then verify_part",
                })),
            );
        }
    }

    match dfm_analyze(&model, solid_id, params) {
        Ok(report) => {
            // `DfmReport` is Serde-derived over f64/String/enum fields only —
            // serialization to `serde_json::Value` cannot fail here; the
            // `unwrap_or_else` fallback mirrors `measure`'s own convention
            // above rather than an `.expect()` on a branch that cannot miss.
            let mut body = serde_json::to_value(&report).unwrap_or_else(
                |e| serde_json::json!({ "error": "serialization_failed", "reason": e.to_string() }),
            );
            // One explanation per violation, built from the SAME verdicts
            // (`geometry_engine::dfm::animation`): the viewport plays them,
            // an agent can read them. Additive field — the report's own
            // fields are untouched.
            let animations =
                geometry_engine::dfm::animation::animate_report(&model, solid_id, &report);
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "animations".to_string(),
                    serde_json::to_value(&animations).unwrap_or(serde_json::Value::Null),
                );
            }
            (StatusCode::OK, Json(body))
        }
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "dfm_unverifiable_input",
                "reason": e.to_string(),
            })),
        ),
    }
}

// ───────────────────── dimensioned multi-view (EYE-1) ───────────────

/// A world-space 3-vector on the wire.
#[derive(Debug, Clone, Serialize)]
pub struct Vec3Wire {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

// Point3 is a type alias for Vector3 in the kernel, so one impl covers both.
impl From<geometry_engine::math::Vector3> for Vec3Wire {
    fn from(v: geometry_engine::math::Vector3) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    }
}

/// One quadrant's orthographic camera matrix — the structured payload that
/// makes coordinates RECOVERABLE: world `p` → pixel
/// `(ox + (p·right)·scale, oy − (p·up)·scale)` within `cell`. The agent reads
/// geometry from this transform + the frame, never by guessing from pixels.
#[derive(Debug, Clone, Serialize)]
pub struct ViewProjectionWire {
    pub view: String,
    pub label: String,
    pub right: Vec3Wire,
    pub up: Vec3Wire,
    pub dir: Vec3Wire,
    pub scale: f64,
    pub ox: f64,
    pub oy: f64,
    /// (x, y, w, h) of this view's cell within the composite image.
    pub cell: [usize; 4],
}

/// L×W×H extents (mm), X/Y/Z.
#[derive(Debug, Clone, Serialize)]
pub struct DimsWire {
    pub l: f64,
    pub w: f64,
    pub h: f64,
}

/// Wire shape for the dimensioned multi-view render.
#[derive(Debug, Clone, Serialize)]
pub struct DimensionedResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub units: String,
    pub bbox_min: Vec3Wire,
    pub bbox_max: Vec3Wire,
    pub dims: DimsWire,
    pub scale_bar_world: f64,
    pub views: Vec<ViewProjectionWire>,
    /// EYE-3 analytics, measured off the same mesh the views are drawn from:
    /// volume, surface area, and the volume centroid. Match the kernel's
    /// mass-properties query within faceting tolerance (visual⇄numeric check).
    pub volume: f64,
    pub surface_area: f64,
    pub centroid: Vec3Wire,
}

/// `GET /api/agent/parts/{id}/dimensioned` — EYE-1, the measuring eye.
///
/// A 2×2 (Front/Right/Top/Iso) dimensioned composite plus the per-view camera
/// matrices, bbox, and L×W×H — measured off the tessellated mesh, never
/// assumed. The image is the aligned aid; the JSON is authoritative. Read lock
/// only (pure query). `404` unknown id / empty tessellation.
pub async fn render_dimensioned(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<DimensionedResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::render::dimensioned::render_dimensioned_multiview;
    use geometry_engine::render::CanonicalView;
    use geometry_engine::tessellation::TessellationParams;

    let model = model_handle.read().await;
    let frame = render_dimensioned_multiview(&model, id as SolidId, &TessellationParams::default())
        .ok_or_else(|| ApiError::solid_not_found(id))?;
    let png = frame
        .to_png()
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;

    let view_name = |v: CanonicalView| -> String {
        match v {
            CanonicalView::Isometric => "iso",
            CanonicalView::Front => "front",
            CanonicalView::Top => "top",
            CanonicalView::Right => "right",
        }
        .to_string()
    };

    Ok(Json(DimensionedResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        units: frame.units.to_string(),
        bbox_min: frame.bbox_min.into(),
        bbox_max: frame.bbox_max.into(),
        dims: DimsWire {
            l: frame.dims.0,
            w: frame.dims.1,
            h: frame.dims.2,
        },
        scale_bar_world: frame.scale_bar_world,
        views: frame
            .views
            .iter()
            .map(|vp| ViewProjectionWire {
                view: view_name(vp.view),
                label: vp.label.to_string(),
                right: vp.right.into(),
                up: vp.up.into(),
                dir: vp.dir.into(),
                scale: vp.scale,
                ox: vp.ox,
                oy: vp.oy,
                cell: [vp.cell.0, vp.cell.1, vp.cell.2, vp.cell.3],
            })
            .collect(),
        volume: frame.volume,
        surface_area: frame.surface_area,
        centroid: frame.centroid.into(),
    }))
}

/// One row of the analytic dimension table — recoverable (3D anchor + the face
/// ids it spans), read off analytic surfaces / exact curves, never the mesh.
#[derive(Debug, Clone, Serialize)]
pub struct DimensionWire {
    pub id: String,
    pub kind: String,
    pub value: f64,
    pub unit: String,
    pub label: String,
    pub entities: Vec<u32>,
    pub anchor: [f64; 3],
    pub direction: [f64; 3],
    /// Durable cross-session identity derived via UUIDv5 from entity
    /// PersistentIds. `null` for pre-PID solids (honest absence).
    pub pid: Option<String>,
    /// Reference datum for `"position"` kind records. `null` for all
    /// other kinds (additive — existing consumers see no change).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datum: Option<DatumDescriptor>,
}

/// Wire shape for the single-call dimensioning answer: the callout-annotated
/// multi-view image AND the complete structured dimension table + cameras.
#[derive(Debug, Clone, Serialize)]
pub struct PartDimensionsResponse {
    pub png_base64: String,
    pub width: usize,
    pub height: usize,
    pub units: String,
    pub dims: DimsWire,
    pub dimensions: Vec<DimensionWire>,
    pub views: Vec<ViewProjectionWire>,
}

/// `GET /api/agent/parts/{id}/dimensions` — the dimensioning eye in one call.
///
/// Returns the EYE-1 multi-view with every analytic dimension drawn as a
/// leader+label callout, AND the complete structured table: each dimension's
/// id (the handle a future mould edits), kind, value, the face entities it
/// spans, and a 3D anchor. The image is the placed table; the JSON is
/// authoritative. Values are read off analytic surfaces / exact curves, never
/// the tessellation. Read lock only. `404` unknown id / empty tessellation.
pub async fn part_dimensions(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<PartDimensionsResponse>, ApiError> {
    use base64::Engine as _;
    use geometry_engine::readable::extract_dimensions;
    use geometry_engine::render::dimensioned::{
        draw_dimension_callouts, render_dimensioned_multiview, Callout,
    };
    use geometry_engine::render::CanonicalView;
    use geometry_engine::tessellation::TessellationParams;

    let model = model_handle.read().await;
    let mut frame =
        render_dimensioned_multiview(&model, id as SolidId, &TessellationParams::default())
            .ok_or_else(|| ApiError::solid_not_found(id))?;

    let dims = extract_dimensions(&model, id as SolidId);
    // The 5×7 overlay font has no Ø/∠/° glyphs — render ASCII, keep the pretty
    // label in the structured table.
    let callouts: Vec<Callout> = dims
        .iter()
        .map(|d| {
            let ascii: String = d
                .label
                .chars()
                .map(|c| match c {
                    'Ø' => 'D',
                    '∠' => 'A',
                    '°' => ' ',
                    o => o,
                })
                .collect();
            (d.anchor, ascii)
        })
        .collect();
    draw_dimension_callouts(&mut frame, &callouts);

    let png = frame
        .to_png()
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("PNG encoding failed: {e}")))?;

    let view_name = |v: CanonicalView| -> String {
        match v {
            CanonicalView::Isometric => "iso",
            CanonicalView::Front => "front",
            CanonicalView::Top => "top",
            CanonicalView::Right => "right",
        }
        .to_string()
    };

    Ok(Json(PartDimensionsResponse {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        width: frame.width,
        height: frame.height,
        units: frame.units.to_string(),
        dims: DimsWire {
            l: frame.dims.0,
            w: frame.dims.1,
            h: frame.dims.2,
        },
        dimensions: dims
            .into_iter()
            .map(|d| DimensionWire {
                id: d.id,
                kind: d.kind,
                value: d.value,
                unit: d.unit,
                label: d.label,
                entities: d.entities,
                anchor: d.anchor,
                direction: d.direction,
                pid: d.pid,
                datum: d.datum,
            })
            .collect(),
        views: frame
            .views
            .iter()
            .map(|vp| ViewProjectionWire {
                view: view_name(vp.view),
                label: vp.label.to_string(),
                right: vp.right.into(),
                up: vp.up.into(),
                dir: vp.dir.into(),
                scale: vp.scale,
                ox: vp.ox,
                oy: vp.oy,
                cell: [vp.cell.0, vp.cell.1, vp.cell.2, vp.cell.3],
            })
            .collect(),
    }))
}

// ───────────────────── pointer (the user's attention) ───────────────

/// Wire shape for `GET /api/agent/pointer`: the user's latest viewport
/// interaction joined with the kernel's hover report for the touched
/// face. `hover` is `None` when the pointer event carried no face id
/// or the face has since been consumed by an operation.
#[derive(Debug, Serialize)]
pub struct PointerReport {
    pub event: crate::viewport_bridge::PointerEvent,
    pub hover: Option<HoverReport>,
}

/// `POST /api/agent/pointer` — the viewport reports what the user is
/// pointing at (click or hover-dwell). Fire-and-forget from the
/// frontend; latest-wins storage (attention has no backlog).
pub async fn set_pointer(
    State(state): State<AppState>,
    Json(event): Json<crate::viewport_bridge::PointerEvent>,
) -> StatusCode {
    *state.viewport_bridge.pointer.lock() = Some(event);
    StatusCode::NO_CONTENT
}

/// `GET /api/agent/pointer` — what is the user pointing at right now?
///
/// The HUMAN→AGENT half of shared perception: an agent in conversation
/// reads this to ground deixis ("this hole", "that face") against real
/// topology. Joins the stored pointer event with `query_hover` so the
/// agent gets surface type, area, and host part in one call. `404`
/// when no pointer event has been reported yet.
pub async fn get_pointer(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
) -> Result<Json<PointerReport>, StatusCode> {
    let event = state
        .viewport_bridge
        .pointer
        .lock()
        .clone()
        .ok_or(StatusCode::NOT_FOUND)?;
    let hover = match event.face_id {
        Some(fid) => {
            let mut model = model_handle.write().await;
            model.query_hover(fid)
        }
        None => None,
    };
    Ok(Json(PointerReport { event, hover }))
}

// ───────────────────── GD&T (kernel-verified conformance) ───────────

/// Body for attaching a GD&T tolerance to a feature: the kernel's own
/// [`geometry_engine::gdt::model::Annotation`] (a dimensional tolerance or a
/// feature control frame). Wire shape IS the kernel type — no DTO drift, exactly
/// like the rest of this handler module.
#[derive(Debug, Clone, Deserialize)]
pub struct AttachToleranceBody {
    pub annotation: geometry_engine::gdt::model::Annotation,
}

/// Response from attaching a tolerance: the durable persistent-id key the
/// annotation was filed under (hex), so the caller can re-reference the feature.
#[derive(Debug, Clone, Serialize)]
pub struct AttachToleranceResponse {
    pub success: bool,
    pub part_id: u32,
    pub feature_id: u32,
    /// The persistent-id key (as a 128-bit hex string) the annotation is bound to.
    pub annotation_key: String,
    pub kind: String,
}

/// `POST /api/agent/parts/{id}/faces/{face_id}/tolerance` — attach a dimensional
/// tolerance or feature control frame to a FACE. The annotation is bound to the
/// face's persistent id (minted if absent) so it survives regeneration. Write
/// lock (sidecar mutation). `404` on unknown face.
pub async fn attach_face_tolerance(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, face_id)): Path<(u32, u32)>,
    Json(body): Json<AttachToleranceBody>,
) -> Result<Json<AttachToleranceResponse>, StatusCode> {
    let mut model = model_handle.write().await;
    if model.faces.get(face_id).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let kind = body.annotation.kind_label().to_string();
    let key = model.attach_face_annotation(face_id, body.annotation);
    Ok(Json(AttachToleranceResponse {
        success: true,
        part_id: id,
        feature_id: face_id,
        annotation_key: format!("{:032x}", key.as_u128()),
        kind,
    }))
}

/// `POST /api/agent/parts/{id}/edges/{edge_id}/tolerance` — attach a tolerance to
/// an EDGE (for circularity / straightness form callouts). Write lock.
pub async fn attach_edge_tolerance(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, edge_id)): Path<(u32, u32)>,
    Json(body): Json<AttachToleranceBody>,
) -> Result<Json<AttachToleranceResponse>, StatusCode> {
    let mut model = model_handle.write().await;
    if model.edges.get(edge_id).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let kind = body.annotation.kind_label().to_string();
    let key = model.attach_edge_annotation(edge_id, body.annotation);
    Ok(Json(AttachToleranceResponse {
        success: true,
        part_id: id,
        feature_id: edge_id,
        annotation_key: format!("{:032x}", key.as_u128()),
        kind,
    }))
}

/// `GET /api/agent/parts/{id}/faces/{face_id}/verify` — the differentiator:
/// the KERNEL measures the actual geometry against every tolerance attached to
/// the face and returns one conformance result each. The verdict is computed
/// from the B-Rep, never asserted; an unimplemented characteristic reports
/// `not_yet_verified`, never a false pass. Read lock. Empty list when the face
/// carries no annotations.
pub async fn verify_face_tolerances(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((_id, face_id)): Path<(u32, u32)>,
) -> Result<Json<Vec<geometry_engine::gdt::verify::ConformanceResult>>, StatusCode> {
    let model = model_handle.read().await;
    if model.faces.get(face_id).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(model.verify_face_conformance(face_id)))
}

/// Query for edge verification: `?samples=N` controls the edge sampling density
/// (default 64, the resolution at which form deviation is measured along the
/// curve).
#[derive(Debug, Clone, Deserialize)]
pub struct VerifyEdgeQuery {
    pub samples: Option<usize>,
}

/// `GET /api/agent/parts/{id}/edges/{edge_id}/verify` — measure every edge form
/// tolerance (circularity / straightness) against the actual curve. Read lock.
pub async fn verify_edge_tolerances(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((_id, edge_id)): Path<(u32, u32)>,
    Query(q): Query<VerifyEdgeQuery>,
) -> Result<Json<Vec<geometry_engine::gdt::verify::ConformanceResult>>, StatusCode> {
    let model = model_handle.read().await;
    if model.edges.get(edge_id).is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let samples = q.samples.unwrap_or(64).clamp(2, 4096);
    Ok(Json(model.verify_edge_conformance(edge_id, samples)))
}

// ───────────────────── spatial primitives (point / ray / region) ────
//
// Thin Axum wrappers over the kernel's SDF-verified spatial-query core
// (`geometry-engine::queries::{field, raycast, region}`). The kernel is the
// single source of truth — these handlers add only HTTP framing, UUID/id
// resolution, and read-lock discipline. They never recompute geometry.

/// Request body for `POST /api/agent/parts/{id}/point-query`.
#[derive(Debug, Clone, Deserialize)]
pub struct PointQueryRequest {
    /// World-space query point `[x, y, z]`.
    pub point: [f64; 3],
}

/// Response for `point_query`: signed distance to the solid (negative inside,
/// positive outside, ~0 on the boundary), the inside/outside classification,
/// and the nearest boundary face + the exact point on it.
#[derive(Debug, Clone, Serialize)]
pub struct PointQueryResponse {
    pub solid_id: u32,
    pub point: Vec3Wire,
    /// Signed distance: negative inside the material, positive outside;
    /// `null` when the side of the point could not be decided.
    pub signed_distance: Option<f64>,
    /// `true` when the query point lies inside the material; `null` when
    /// undetermined.
    pub inside: Option<bool>,
    /// `inside` / `outside` / `on` / `undetermined` -- the pseudonormal side
    /// test at the nearest boundary point; never a guessed side.
    pub classification: String,
    /// Nearest boundary face id (recoverable to the B-Rep).
    pub nearest_face_id: u32,
    /// Exact closest point on that face.
    pub nearest_point: Vec3Wire,
    /// Distance to the nearest boundary point (unsigned).
    pub distance: f64,
}

/// `POST /api/agent/parts/{id}/point-query` — exact SDF probe of a single point.
///
/// Returns signed distance (negative inside / positive outside), the
/// inside/outside/on classification, and the nearest boundary face + point. All
/// values come from one analytic `SignedDistanceField::probe` (nearest boundary
/// point, side by the pseudonormal there) — never a tessellation lookup.
/// Read lock only; `404` on unknown id or a degenerate solid with no reachable
/// boundary face.
pub async fn point_query(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(req): Json<PointQueryRequest>,
) -> Result<Json<PointQueryResponse>, ApiError> {
    use geometry_engine::math::{Point3, Tolerance};
    use geometry_engine::queries::{PointClass, SignedDistanceField};

    let sid = id as SolidId;
    let p = Point3::new(req.point[0], req.point[1], req.point[2]);

    let model = model_handle.read().await;
    if model.solids.get(sid).is_none() {
        return Err(ApiError::solid_not_found(id));
    }
    // Nearest boundary point + face (the recoverable handle), the signed
    // distance and the side all come from one search of the boundary. A
    // `None` here means the (confirmed-existing) solid has no reachable
    // boundary face — degenerate, not an unknown id — but the catalog has no
    // separate code for that; `solid_not_found` is reused as the closest
    // honest fit (see the module-level report).
    let probe = SignedDistanceField::new(&model, sid)
        .and_then(|field| field.probe(p))
        .ok_or_else(|| ApiError::solid_not_found(id))?;
    let (near_pt, dist) = (probe.nearest.point, probe.nearest.distance);
    // `None` here (the solid exists and has a nearest boundary point) means
    // the SIGN is undetermined -- reported as such, never guessed (A7).
    let sd = probe.signed_distance();
    let classification = match probe.class(Tolerance::default().distance()) {
        PointClass::Inside => "inside",
        PointClass::Outside => "outside",
        PointClass::On => "on",
        PointClass::Undetermined => "undetermined",
    };

    Ok(Json(PointQueryResponse {
        solid_id: id,
        point: Vec3Wire {
            x: p.x,
            y: p.y,
            z: p.z,
        },
        signed_distance: sd,
        inside: sd.map(|d| d < 0.0),
        classification: classification.to_string(),
        nearest_face_id: probe.nearest.face,
        nearest_point: Vec3Wire {
            x: near_pt.x,
            y: near_pt.y,
            z: near_pt.z,
        },
        distance: dist,
    }))
}

/// Request body for `POST /api/agent/parts/{id}/ray-query`.
#[derive(Debug, Clone, Deserialize)]
pub struct RayQueryRequest {
    /// Ray origin `[x, y, z]`.
    pub origin: [f64; 3],
    /// Ray direction `[x, y, z]` (need not be unit length).
    pub direction: [f64; 3],
}

/// One ordered hit along the ray.
#[derive(Debug, Clone, Serialize)]
pub struct RayHitWire {
    pub face_id: u32,
    pub point: Vec3Wire,
    /// Outward-oriented surface normal at the hit.
    pub normal: Vec3Wire,
    /// Distance from the origin (ray parameter along the unit direction).
    pub distance: f64,
}

/// Response for `ray_query`: every face crossing along the ray, sorted near→far.
#[derive(Debug, Clone, Serialize)]
pub struct RayQueryResponse {
    pub solid_id: u32,
    pub origin: Vec3Wire,
    pub direction: Vec3Wire,
    pub hit_count: usize,
    pub hits: Vec<RayHitWire>,
}

/// `POST /api/agent/parts/{id}/ray-query` — analytic ray-cast against the solid.
///
/// Returns the ordered list of face crossings (face id, exact world point,
/// oriented normal, distance) from the kernel's `raycast_all` — exact analytic
/// surface intersections clipped to each face's real trim loops, never a mesh
/// approximation. A missing face renders as see-through (no phantom hit). Read
/// lock only; `404` on unknown id. An empty `hits` list means the ray missed.
pub async fn ray_query(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    Json(req): Json<RayQueryRequest>,
) -> Result<Json<RayQueryResponse>, ApiError> {
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::queries::raycast_all;

    let sid = id as SolidId;
    let origin = Point3::new(req.origin[0], req.origin[1], req.origin[2]);
    let direction = Vector3::new(req.direction[0], req.direction[1], req.direction[2]);

    let model = model_handle.read().await;
    if model.solids.get(sid).is_none() {
        return Err(ApiError::solid_not_found(id));
    }
    // A face whose surface the ray solver cannot intersect exactly makes the
    // answer undecided: refused (422), never served as "no hit there".
    let hits = raycast_all(&model, sid, origin, direction).map_err(|e| {
        ApiError::new(ErrorCode::Unsupported, e.to_string()).with_details(serde_json::json!({
            "unsupported": "ray_undecided",
            "face_id": e.face,
            "surface": e.surface,
            "reason": e.reason,
        }))
    })?;
    let hits: Vec<RayHitWire> = hits
        .into_iter()
        .map(|h| RayHitWire {
            face_id: h.face_id,
            point: Vec3Wire {
                x: h.point.x,
                y: h.point.y,
                z: h.point.z,
            },
            normal: Vec3Wire {
                x: h.normal.x,
                y: h.normal.y,
                z: h.normal.z,
            },
            distance: h.distance,
        })
        .collect();

    Ok(Json(RayQueryResponse {
        solid_id: id,
        origin: Vec3Wire {
            x: origin.x,
            y: origin.y,
            z: origin.z,
        },
        direction: Vec3Wire {
            x: direction.x,
            y: direction.y,
            z: direction.z,
        },
        hit_count: hits.len(),
        hits,
    }))
}

/// Region shape for `POST /api/agent/region-query`. Exactly one of `box`/
/// `sphere` describes the query volume.
#[derive(Debug, Clone, Deserialize)]
pub struct RegionQueryRequest {
    /// Box region: centre `[x,y,z]` + half-extents `[hx,hy,hz]`.
    #[serde(default)]
    pub center: Option<[f64; 3]>,
    #[serde(default)]
    pub half_extents: Option<[f64; 3]>,
    /// Sphere region: centre `[x,y,z]` (reuses `center`) + `radius`.
    #[serde(default)]
    pub radius: Option<f64>,
    /// Restrict to one solid; omit to scan every part in the scene.
    #[serde(default)]
    pub part_id: Option<u32>,
}

/// Per-part intersection result.
#[derive(Debug, Clone, Serialize)]
pub struct RegionPartHit {
    pub solid_id: u32,
    /// Face ids of this part whose world extent meets the query volume.
    pub face_ids: Vec<u32>,
}

/// Response for `region_query`: which parts/faces intersect the region and
/// whether the region is empty.
#[derive(Debug, Clone, Serialize)]
pub struct RegionQueryResponse {
    /// `box` or `sphere`.
    pub region: String,
    /// `true` when no part/face meets the query volume.
    pub empty: bool,
    pub parts: Vec<RegionPartHit>,
}

/// `POST /api/agent/region-query` — "what is in here?". Given an axis-aligned
/// box (`center` + `half_extents`) OR a sphere (`center` + `radius`), returns
/// the part/face ids whose sound world extent meets the volume, and whether the
/// region is empty. Operates over one part (`part_id`) or the whole scene.
///
/// Face extents come from the kernel's `faces_in_box` / `faces_in_sphere`
/// (exact trim-curve envelopes, never the mesh). Read lock only; `400` when the
/// region is under-specified (neither a complete box nor a sphere).
pub async fn region_query(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(req): Json<RegionQueryRequest>,
) -> Result<Json<RegionQueryResponse>, ApiError> {
    use geometry_engine::math::Point3;
    use geometry_engine::queries::{faces_in_box, faces_in_sphere, WorldBox};

    let model = model_handle.read().await;

    // Which solids to scan: one part, or every part in the scene.
    let ids: Vec<SolidId> = match req.part_id {
        Some(pid) => {
            let sid = pid as SolidId;
            if model.solids.get(sid).is_none() {
                return Err(ApiError::solid_not_found(sid));
            }
            vec![sid]
        }
        None => model.solids.iter().map(|(id, _)| id).collect(),
    };

    // Resolve the query volume. A box needs both centre + half-extents; a sphere
    // needs centre + radius. Box wins when both are fully specified.
    let center = req.center;
    let (region_kind, eval): (&str, Box<dyn Fn(SolidId) -> Vec<u32>>) = match (
        center,
        req.half_extents,
        req.radius,
    ) {
        (Some(c), Some(h), _) => {
            let bx = WorldBox::from_center_half(
                Point3::new(c[0], c[1], c[2]),
                Point3::new(h[0].abs(), h[1].abs(), h[2].abs()),
            );
            let model_ref = &model;
            ("box", Box::new(move |sid| faces_in_box(model_ref, sid, bx)))
        }
        (Some(c), None, Some(r)) => {
            let centre = Point3::new(c[0], c[1], c[2]);
            let radius = r.abs();
            let model_ref = &model;
            (
                "sphere",
                Box::new(move |sid| faces_in_sphere(model_ref, sid, centre, radius)),
            )
        }
        _ => return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "region under-specified: supply center+half_extents (box) or center+radius (sphere)",
        )
        .with_details(serde_json::json!({ "parameter": "region" }))),
    };

    let mut parts = Vec::new();
    for sid in ids {
        let face_ids = eval(sid);
        if !face_ids.is_empty() {
            parts.push(RegionPartHit {
                solid_id: sid,
                face_ids,
            });
        }
    }

    Ok(Json(RegionQueryResponse {
        region: region_kind.to_string(),
        empty: parts.is_empty(),
        parts,
    }))
}

// ─── Interactive measurement ──────────────────────────────────────────────────

/// One face reference in the `POST /api/agent/measure` body.
#[derive(Debug, Clone, Deserialize)]
pub struct MeasureSubjectWire {
    /// Kernel solid id (the `u32` from `list_parts` / `render_part`).
    pub part_id: u32,
    /// Always `"face"` for now; extensible to `"edge"` later.
    pub kind: String,
    /// Kernel face id.
    pub id: u32,
}

/// Request body for `POST /api/agent/measure`.
#[derive(Debug, Clone, Deserialize)]
pub struct MeasureRequest {
    pub a: MeasureSubjectWire,
    pub b: Option<MeasureSubjectWire>,
}

/// DimensionRecord-shaped response from `POST /api/agent/measure`.
///
/// Fields mirror [`DimensionWire`] so the frontend renders interactive
/// measurements with the same component as ambient dimensions.
/// `pid` is always `null` — interactive measurements are session-local
/// and have no durable identity to derive.
#[derive(Debug, Clone, Serialize)]
pub struct MeasureResponse {
    /// "distance" | "angle" | "diameter" | "face_info"
    pub kind: String,
    /// "plane_plane" | "axis_axis" | "axis_plane" | "nearest" | null
    pub relation: Option<String>,
    pub value: f64,
    /// "mm" | "deg"
    pub unit: String,
    /// Human label formatted like `readable/dimensions.rs`:
    /// `"Ø8.00"`, `"∠ 120.0°"`, `"10.00"`, `"A 123.4mm²"`.
    pub label: String,
    /// World-space anchor for the callout leader.
    pub anchor: [f64; 3],
    /// Unit direction the measurement is along (`null` for angles and
    /// face-info).
    pub direction: Option<[f64; 3]>,
    /// Face ids that participated in the measurement.
    pub entities: Vec<u32>,
    /// Always `null` — interactive measurements have no durable pid.
    pub pid: Option<String>,
}

/// Map a kernel [`MeasureResult`] to the wire shape, given the input face ids
/// and the document display unit.
///
/// Pure function — factored out so it can be unit-tested independently of the
/// async handler and the live router. `unit` must be the model's
/// `document_unit()` at call time; it drives label and `unit` field formatting.
/// Angles are always "deg" (no unit conversion).
pub fn map_measure_result(
    result: geometry_engine::queries::measure::MeasureResult,
    fa: u32,
    fb: Option<u32>,
    unit: geometry_engine::units::LengthUnit,
) -> MeasureResponse {
    use geometry_engine::queries::measure::MeasureResult;

    let mut entities: Vec<u32> = vec![fa];
    if let Some(b) = fb {
        entities.push(b);
    }

    match result {
        MeasureResult::Distance {
            value,
            anchor,
            direction,
            kind,
        } => {
            let label = unit.format_len(value);
            let unit_str = unit.suffix().to_string();
            MeasureResponse {
                kind: "distance".to_string(),
                relation: Some(kind.to_string()),
                value,
                unit: unit_str,
                label,
                anchor,
                direction: Some(direction),
                entities,
                pid: None,
            }
        }
        MeasureResult::Angle { degrees, anchor } => {
            let label = format!("\u{2220} {:.1}\u{00b0}", degrees);
            MeasureResponse {
                kind: "angle".to_string(),
                relation: None,
                value: degrees,
                unit: "deg".to_string(),
                label,
                anchor,
                direction: None,
                entities,
                pid: None,
            }
        }
        MeasureResult::Diameter {
            value,
            anchor,
            axis,
        } => {
            // Ø prefix (U+00D8) then the formatted length.
            let label = format!("\u{00d8}{}", unit.format_len(value));
            let unit_str = unit.suffix().to_string();
            MeasureResponse {
                kind: "diameter".to_string(),
                relation: None,
                value,
                unit: unit_str,
                label,
                anchor,
                direction: Some(axis),
                entities,
                pid: None,
            }
        }
        MeasureResult::FaceInfo {
            area,
            normal,
            anchor,
        } => {
            // "A " prefix then formatted area (e.g. "A 2.48in²").
            let formatted_area = unit.format_area(area);
            let label = format!("A {}", formatted_area);
            // Unit for area = suffix + "²".
            let unit_str = format!("{}²", unit.suffix());
            MeasureResponse {
                kind: "face_info".to_string(),
                relation: None,
                value: area,
                unit: unit_str,
                label,
                anchor,
                direction: normal,
                entities,
                pid: None,
            }
        }
    }
}

/// `POST /api/agent/measure` — kernel-exact face-pair (or single-face)
/// measurement.
///
/// Body: `{ "a": {"part_id": u32, "kind": "face", "id": u32},
///          "b": {"part_id": u32, "kind": "face", "id": u32} | null }`.
///
/// A single cylindrical face returns `Diameter`; a single planar face
/// returns `FaceInfo` with area + normal. A face pair resolves to the
/// best analytic relation (plane‖plane → distance, plane∠plane → dihedral
/// angle, cyl↔cyl → axis-axis distance, cyl↔plane → axis-plane distance,
/// fallback → nearest-point).
///
/// The response is DimensionRecord-shaped so the frontend renders
/// interactive measurements with the same component as ambient dimensions.
///
/// 404 — solid or face not found in the active model.
/// 422 — face pair does not admit the requested measurement; the kernel's
///        actionable reason is surfaced verbatim (never a guessed number).
pub async fn measure(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(req): Json<MeasureRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    use geometry_engine::primitives::face::FaceId;
    use geometry_engine::primitives::solid::SolidId;
    use geometry_engine::queries::measure::measure as kernel_measure;
    use geometry_engine::queries::{MeasureError, MeasureSubject};

    if req.a.kind != "face" {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "unsupported_measure",
                "reason": format!(
                    "Subject kind {:?} is not supported; only \"face\" is accepted.",
                    req.a.kind
                ),
            })),
        );
    }
    if let Some(ref b) = req.b {
        if b.kind != "face" {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "error": "unsupported_measure",
                    "reason": format!(
                        "Subject kind {:?} is not supported; only \"face\" is accepted.",
                        b.kind
                    ),
                })),
            );
        }
    }

    let subj_a = MeasureSubject::Face {
        solid: req.a.part_id as SolidId,
        face: req.a.id as FaceId,
    };
    let subj_b = req.b.as_ref().map(|b| MeasureSubject::Face {
        solid: b.part_id as SolidId,
        face: b.id as FaceId,
    });

    let fa_id = req.a.id;
    let fb_id = req.b.as_ref().map(|b| b.id);

    // Write lock: `measure` takes `&mut BRepModel` to warm the area cache on
    // first call (matches the pattern established by `query_face`).
    let mut model = model_handle.write().await;
    let doc_unit = model.document_unit();
    match kernel_measure(&mut model, subj_a, subj_b) {
        Ok(result) => {
            let wire = map_measure_result(result, fa_id, fb_id, doc_unit);
            // `MeasureResponse` contains only f64/String/Option — serialization
            // to `serde_json::Value` cannot fail for these primitive types.
            // `unwrap_or_else` (not `unwrap`) is the safe fallback pattern.
            let body = serde_json::to_value(&wire).unwrap_or_else(
                |e| serde_json::json!({ "error": "serialization_failed", "reason": e.to_string() }),
            );
            (StatusCode::OK, Json(body))
        }
        Err(MeasureError::NotFound { solid, face }) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "not_found",
                "reason": format!(
                    "Face {face} is not part of solid {solid} — \
                     it may have been consumed by a later operation, \
                     or the solid/face id is unknown.",
                ),
            })),
        ),
        Err(MeasureError::Unsupported { reason }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "unsupported_measure",
                "reason": reason,
            })),
        ),
    }
}

// ── Simulation: a static study, one stage at a time ─────────────────────
//
// A study is walked through in the person's sight, each stage shown in the
// Simulate tab and approved before the next (Varun 2026-11-23: "it should
// show meshing... ask if any changes are needed... then show load, ask...
// every step has to be executed properly"):
//
//   1. MESH   `POST .../sim/static/mesh`  -- both meshes made, the proving
//             mesh drawn on the part; nothing solved.
//   2. SETUP  `POST .../sim/static/setup` -- supports, loads, material and
//             goal, checked (can the part move?) and drawn on the part.
//   3. RUN    `POST .../sim/static` with the set-up's `revision` -- solves
//             EXACTLY what was shown: the set-up stored at that revision, on
//             the mesh approved at stage 1.
//
// Each stage names the revision it builds on, and a stage that does not
// build on the CURRENT one is refused (409 `sim_stale_revision`): a run can
// never be of a set-up the person did not see. The session is kept per
// document (keyed by the same resolution that picks the request's model),
// so a part id from another document can never answer for this one.

/// The stages of a study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SimStage {
    Mesh,
    Setup,
    Result,
}

/// A document's current study.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SimSession {
    /// Changes at every stage; the next stage must name it.
    pub revision: String,
    pub solid: u32,
    pub stage: SimStage,
    /// The mesh settings the person approved (size, curvature, local sizes,
    /// refinement at the peak): the run meshes with exactly these.
    pub mesh_control: sim_engine::study::MeshControl,
    pub mesh: Option<sim_engine::preview::MeshPreview>,
    pub wire: Option<sim_engine::preview::MeshWire>,
    pub study: Option<sim_engine::study::Study>,
    pub report: Option<sim_engine::run::StaticReport>,
}

/// The document a request is about, as a session key.
fn sim_document_key(key: &crate::part_mgr::ModelKey) -> String {
    serde_json::to_string(key).unwrap_or_else(|_| format!("{key:?}"))
}

fn new_revision() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn sim_json(status: StatusCode, body: serde_json::Value) -> (StatusCode, Json<serde_json::Value>) {
    (status, Json(body))
}

/// Refuse a study on a missing, stale or unsound solid (as `/dfm` does): a
/// number measured on geometry the kernel rejects would launder a guess.
async fn sim_gate(
    model_handle: &std::sync::Arc<
        tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>,
    >,
    id: u32,
) -> Option<(StatusCode, Json<serde_json::Value>)> {
    let solid_id = id as SolidId;
    let model = model_handle.read().await;
    if model.solids.get(solid_id).is_none() {
        return Some(ApiError::solid_not_found(id).into());
    }
    match model.soundness_reading(solid_id) {
        Some(reading) if reading.is_stale() => Some(sim_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({
                "error": "sim_stale_solid",
                "reason": format!("solid {solid_id} has changed since it was last verified; verify it first"),
                "remedy": "verify_part",
            }),
        )),
        Some(reading) if !reading.is_sound() => Some(sim_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({
                "error": "sim_unsound_solid",
                "reason": format!(
                    "solid {solid_id} is certified {} — a study measures sound geometry only",
                    reading.status_label()
                ),
                "remedy": "repair the solid, then verify_part",
            }),
        )),
        Some(_) => None,
        None => Some(sim_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({
                "error": "sim_stale_solid",
                "reason": format!("solid {solid_id} has never been verified; verify it first"),
                "remedy": "verify_part",
            }),
        )),
    }
}

/// The 409 for a stage that does not build on the document's current one.
fn sim_stale_revision(
    current: Option<&SimSession>,
    asked: &str,
    needs: &str,
) -> (StatusCode, Json<serde_json::Value>) {
    sim_json(
        StatusCode::CONFLICT,
        serde_json::json!({
            "error": "sim_stale_revision",
            "reason": format!(
                "this step must build on the study's current {needs} stage; revision {asked} is not it — read the session (sim_session) and show the person what changed"
            ),
            "current_revision": current.map(|s| s.revision.clone()),
            "current_stage": current.map(|s| s.stage),
            "current_solid": current.map(|s| s.solid),
        }),
    )
}

/// A study failure as a response.
fn sim_failure(f: SimFailure) -> (StatusCode, Json<serde_json::Value>) {
    match f {
        SimFailure::Engine(e) => sim_json(
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({ "error": "sim_engine_missing", "reason": e.to_string() }),
        ),
        SimFailure::Study(sim_engine::run::StudyError::CanMove(free)) => sim_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({
                "error": "sim_part_can_move",
                "reason": sim_engine::run::StudyError::CanMove(free.clone()).to_string(),
                "free_motions": free.iter().map(|m| m.describe()).collect::<Vec<_>>(),
            }),
        ),
        SimFailure::Study(e) => sim_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            serde_json::json!({ "error": "sim_refused", "reason": e.to_string() }),
        ),
        SimFailure::Crashed(why) => sim_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({ "error": "sim_crashed", "reason": why }),
        ),
    }
}

/// Run `work` on a blocking thread under a READ lock on the model, with a
/// per-run engine directory removed afterwards. The part cannot change under
/// the engines, and the async runtime is not held.
async fn sim_blocking<T: Send + 'static>(
    model_handle: std::sync::Arc<
        tokio::sync::RwLock<geometry_engine::primitives::topology_builder::BRepModel>,
    >,
    work: impl FnOnce(
            &geometry_engine::primitives::topology_builder::BRepModel,
            &sim_engine::engines::Engines,
            &std::path::Path,
        ) -> Result<T, sim_engine::run::StudyError>
        + Send
        + 'static,
) -> Result<T, SimFailure> {
    let outcome = tokio::task::spawn_blocking(move || {
        let engines = sim_engine::engines::Engines::discover().map_err(SimFailure::Engine)?;
        let workdir = std::env::temp_dir()
            .join("roshera-sim")
            .join(uuid::Uuid::new_v4().to_string());
        let model = model_handle.blocking_read();
        let result = work(&model, &engines, &workdir).map_err(SimFailure::Study);
        let _ = std::fs::remove_dir_all(&workdir);
        result
    })
    .await;
    match outcome {
        Ok(r) => r,
        Err(join) => Err(SimFailure::Crashed(join.to_string())),
    }
}

/// `POST /api/agent/parts/{id}/sim/static/mesh` — STAGE 1: make the study's
/// two meshes (coarse, and the fine one the stress is read from) without
/// solving, and show the fine one on the part. Starts a new study session
/// for the document. Body: the mesh settings (`sim_engine::study::MeshControl`:
/// size, curvature, local sizes, refinement at the peak). 200: `{revision,
/// stage, solid, mesh_control, mesh,
/// wire}`. Refused as `/sim/static` is (404, 422 stale/unsound, 503 engines).
pub async fn part_sim_mesh(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, key): crate::part_mgr::ActiveModelKeyed,
    Path(id): Path<u32>,
    Json(control): Json<sim_engine::study::MeshControl>,
) -> (StatusCode, Json<serde_json::Value>) {
    if let Some(refused) = sim_gate(&model_handle, id).await {
        return refused;
    }
    let asked = control.clone();
    let made = sim_blocking(model_handle.clone(), move |model, engines, dir| {
        sim_engine::preview::mesh_preview(model, id as SolidId, &asked, engines, dir)
    })
    .await;
    match made {
        Ok((mesh, wire)) => {
            let session = SimSession {
                revision: new_revision(),
                solid: id,
                stage: SimStage::Mesh,
                mesh_control: control,
                mesh: Some(mesh),
                wire: Some(wire),
                study: None,
                report: None,
            };
            let body = serde_json::to_value(&session).unwrap_or_default();
            state
                .sim_sessions
                .insert(sim_document_key(&key), std::sync::Arc::new(session));
            sim_json(StatusCode::OK, body)
        }
        Err(f) => sim_failure(f),
    }
}

/// Body of `POST .../sim/static/setup`.
#[derive(Debug, Clone, Deserialize)]
pub struct SimSetupRequest {
    /// The mesh stage's revision: the set-up is for the mesh the person saw.
    pub revision: String,
    pub study: sim_engine::study::Study,
}

/// `POST /api/agent/parts/{id}/sim/static/setup` — STAGE 2: the supports,
/// loads, material and goal, checked by the same `check_setup` the run uses
/// (so a set-up accepted here is never refused by the run for a reason not
/// shown) and drawn on the part. Must name the current MESH stage's revision
/// on this solid (409 `sim_stale_revision` otherwise); the mesh size is the
/// one approved there. 200: the session at stage `setup`, with `checks`.
/// 422 `sim_part_can_move` (free motions in words) / `sim_refused`.
pub async fn part_sim_setup(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, key): crate::part_mgr::ActiveModelKeyed,
    Path(id): Path<u32>,
    Json(req): Json<SimSetupRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let doc = sim_document_key(&key);
    let current = state.sim_sessions.get(&doc).map(|s| s.value().clone());
    let Some(meshed) = current
        .as_ref()
        .filter(|s| s.revision == req.revision && s.solid == id && s.stage == SimStage::Mesh)
        .cloned()
    else {
        return sim_stale_revision(current.as_deref(), &req.revision, "mesh");
    };
    if let Some(refused) = sim_gate(&model_handle, id).await {
        return refused;
    }
    let mut study = req.study;
    // The mesh is the one approved at the mesh stage, in every setting.
    study.mesh = meshed.mesh_control.clone();
    let checked = {
        let model = model_handle.read().await;
        sim_engine::run::check_setup(&model, id as SolidId, &study)
    };
    if let Err(e) = checked {
        return sim_failure(SimFailure::Study(e));
    }
    let session = SimSession {
        revision: new_revision(),
        stage: SimStage::Setup,
        study: Some(study),
        report: None,
        ..(*meshed).clone()
    };
    let mut body = serde_json::to_value(&session).unwrap_or_default();
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "checks".to_string(),
            serde_json::json!([
                { "name": "faces", "passed": true, "detail": "every named face is on this part" },
                { "name": "material", "passed": true, "detail": "the material is physical" },
                { "name": "held", "passed": true, "detail": "the supports hold all six motions" },
            ]),
        );
    }
    state.sim_sessions.insert(doc, std::sync::Arc::new(session));
    sim_json(StatusCode::OK, body)
}

/// Body of `POST .../sim/static`: the approved set-up (by revision), or a
/// study entered whole by the person in the app's own panel.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SimRunRequest {
    Approved { revision: String },
    Direct(sim_engine::study::Study),
}

/// `POST /api/agent/parts/{id}/sim/static` — STAGE 3: run the study and
/// answer with a verdict only the evidence supports (the kernel's
/// `StaticReport`, no DTO layer). With `{revision}`: runs EXACTLY the set-up
/// stored at that revision (409 `sim_stale_revision` unless it is the
/// document's current SETUP stage on this solid), and adds the check "solved
/// on the mesh you approved". With a whole `Study` (the person's own panel):
/// runs it as given. Either way the result becomes the document's session.
///
/// 404 — solid not found. 422 — `sim_stale_solid`, `sim_unsound_solid`,
/// `sim_part_can_move` (free motions in words), `sim_refused`. 503 —
/// `sim_engine_missing`.
pub async fn part_sim_static(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, key): crate::part_mgr::ActiveModelKeyed,
    Path(id): Path<u32>,
    Json(req): Json<SimRunRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let doc = sim_document_key(&key);
    let (study, approved) = match req {
        SimRunRequest::Approved { revision } => {
            let current = state.sim_sessions.get(&doc).map(|s| s.value().clone());
            match current
                .as_ref()
                .filter(|s| s.revision == revision && s.solid == id && s.stage == SimStage::Setup)
                .and_then(|s| s.study.clone().map(|st| (st, s.clone())))
            {
                Some((study, session)) => (study, Some(session)),
                None => return sim_stale_revision(current.as_deref(), &revision, "setup"),
            }
        }
        SimRunRequest::Direct(study) => (study, None),
    };
    if let Some(refused) = sim_gate(&model_handle, id).await {
        return refused;
    }
    // The set-up checks need no engine: a part that can move is refused as
    // such even on a machine without the mesher or solver.
    let checked = {
        let model = model_handle.read().await;
        sim_engine::run::check_setup(&model, id as SolidId, &study)
    };
    if let Err(e) = checked {
        return sim_failure(SimFailure::Study(e));
    }
    let asked = study.clone();
    let ran = sim_blocking(model_handle.clone(), move |model, engines, dir| {
        sim_engine::run::run_static(model, id as SolidId, &study, engines, dir)
    })
    .await;
    match ran {
        Ok(mut report) => {
            if let Some(mesh) = approved.as_ref().and_then(|s| s.mesh.as_ref()) {
                let same = mesh.coarse.nodes == report.coarse.mesh.nodes
                    && mesh.fine.nodes == report.fine.mesh.nodes
                    && mesh.fine.elements == report.fine.mesh.elements;
                report.checks.push(sim_engine::run::Check {
                    name: "solved on the mesh you approved".to_string(),
                    passed: same,
                    detail: format!(
                        "approved {} + {} nodes, solved {} + {} nodes",
                        mesh.coarse.nodes,
                        mesh.fine.nodes,
                        report.coarse.mesh.nodes,
                        report.fine.mesh.nodes
                    ),
                });
            }
            let body = serde_json::to_value(&report).unwrap_or_else(
                |e| serde_json::json!({ "error": "serialization_failed", "reason": e.to_string() }),
            );
            let session = match approved {
                Some(s) => SimSession {
                    revision: new_revision(),
                    stage: SimStage::Result,
                    report: Some(report),
                    ..(*s).clone()
                },
                None => SimSession {
                    revision: new_revision(),
                    solid: id,
                    stage: SimStage::Result,
                    mesh_control: asked.mesh.clone(),
                    mesh: None,
                    wire: None,
                    study: Some(asked),
                    report: Some(report),
                },
            };
            state.sim_sessions.insert(doc, std::sync::Arc::new(session));
            sim_json(StatusCode::OK, body)
        }
        Err(f) => sim_failure(f),
    }
}

/// `GET /api/agent/sim/session` — the document's current study: its stage,
/// its part, and what that stage shows (the mesh, the set-up, the result),
/// whoever is driving it. The Simulate tab follows it; an agent reads it to
/// pick up a study where it was left. `stale: true` when the part has
/// changed since: the session then describes geometry that no longer exists.
/// 404 `no_study`.
pub async fn sim_session(
    State(state): State<AppState>,
    crate::part_mgr::ActiveModelKeyed(model_handle, key): crate::part_mgr::ActiveModelKeyed,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(session) = state
        .sim_sessions
        .get(&sim_document_key(&key))
        .map(|s| s.value().clone())
    else {
        return sim_json(
            StatusCode::NOT_FOUND,
            serde_json::json!({
                "error": "no_study",
                "reason": "no study has been started in this document",
            }),
        );
    };
    let stale = {
        let model = model_handle.read().await;
        model
            .soundness_reading(session.solid as SolidId)
            .map_or(true, |r| r.is_stale())
    };
    let mut body = serde_json::to_value(&*session).unwrap_or_default();
    if let Some(obj) = body.as_object_mut() {
        obj.insert("stale".to_string(), serde_json::Value::Bool(stale));
    }
    sim_json(StatusCode::OK, body)
}

/// `GET /api/agent/sim/materials` -- the built-in material library: each
/// material's stiffness and yield, where they come from, and whether the
/// yield is a specified minimum or a typical value (not a design minimum).
pub async fn sim_materials() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "materials": sim_engine::materials::library() }))
}

/// Why a study stage did not produce its result.
enum SimFailure {
    Engine(sim_engine::engines::EngineError),
    Study(sim_engine::run::StudyError),
    Crashed(String),
}

#[cfg(test)]
mod watertight_verdict_source_gate {
    //! A closure verdict in this file must come from the kernel's `closed`
    //! field, never from the raw `boundary_edges` count.
    //!
    //! Why a source scan and not a behavioural test: the difference between
    //! the two only shows on a mesh whose weld REFUSED vertices it could not
    //! address, and no B-Rep solid reachable from an HTTP handler tessellates
    //! to one (it takes a NaN coordinate or a part wider than 7.2e10 mm). The
    //! divergence is therefore unobservable at this layer, and the only thing
    //! that can hold the line is the shape of the code.
    //!
    //! FALSE-NEGATIVE SURFACE, stated plainly. This is a literal substring
    //! scan over ONE file's production half, so it does NOT catch:
    //!   * the same defect in any other api-server file;
    //!   * a verdict routed through a local (`let be = report.boundary_edges;`
    //!     then `if be == 0`), which no pattern below matches;
    //!   * a comparison split across a line break, or spelled some way not in
    //!     the list (`> 0` negated, `.eq(&0)`, `matches!`);
    //!   * a verdict built from `open_edges` after the count is serialised.
    //! It catches the one spelling that was actually there and the obvious
    //! rewrites of it, and it is one grep to widen. The positive assertion
    //! below is what stops the whole verdict simply being deleted instead.
    //!
    //! In the other direction it over-fires: a substring scan cannot tell code
    //! from a comment, so writing a forbidden spelling in prose trips it. That
    //! happened immediately - the comment at the verdict site had to be worded
    //! around it - and it is the harmless direction for a gate to err in.
    //!
    //! The production half is everything before this file's first
    //! `#[cfg(test)]`, so the patterns quoted in this module do not match
    //! themselves.

    /// Spellings of "closure from the raw boundary-edge count" that must not
    /// appear in production code in this file.
    const FORBIDDEN: &[&str] = &[
        "boundary_edges == 0",
        "boundary_edges==0",
        "0 == report.boundary_edges",
        "boundary_edges < 1",
        "boundary_edges.eq(&0)",
    ];

    /// The honest expression the `?fast=1` verdict must be built from.
    const REQUIRED: &str = "report.closed && report.manifold";

    fn production_half() -> &'static str {
        let src = include_str!("agent.rs");
        // `next()` on a `Split` always yields the leading segment; the fallback
        // is the WHOLE file, so a surprise here over-scans (this module's own
        // pattern list would then trip the test) rather than passing vacuously.
        src.split("\n#[cfg(test)]").next().unwrap_or(src)
    }

    #[test]
    fn no_verdict_derives_closure_from_the_raw_boundary_edge_count() {
        let prod = production_half();
        for pattern in FORBIDDEN {
            assert!(
                !prod.contains(pattern),
                concat!(
                    "handlers/agent.rs derives a closure verdict from the raw ",
                    "boundary-edge count ({:?}). Use ManifoldReport::closed, which ",
                    "also declines when the tessellator's weld refused vertices it ",
                    "could not address."
                ),
                pattern
            );
        }
    }

    #[test]
    fn the_fast_path_verdict_is_still_present_and_reads_closed() {
        let prod = production_half();
        assert!(
            prod.contains(REQUIRED),
            concat!(
                "the ?fast=1 mesh-watertight verdict must read ",
                "`report.closed && report.manifold`; deleting it is not a way to ",
                "pass the scan above"
            )
        );
    }
}

#[cfg(test)]
mod refusal_message_tests {
    use super::{UNMEASURABLE_ENTITIES_MSG, UNMEASURABLE_FACES_MSG, UNMEASURABLE_SELECTOR_MSG};

    /// Agent-facing refusal text must read as a sentence.
    ///
    /// These are the words an agent is handed when the kernel declines, and a
    /// 30-space gap mid-sentence is the message telling on its own construction.
    /// The trigger was a `\`-continued literal that `cargo fmt` reflowed onto
    /// one line while keeping the source indentation, so this guards the FORM
    /// (no run of two spaces) rather than the exact wording.
    #[test]
    fn refusal_messages_carry_no_whitespace_runs() {
        for (name, msg) in [
            ("UNMEASURABLE_FACES_MSG", UNMEASURABLE_FACES_MSG),
            ("UNMEASURABLE_ENTITIES_MSG", UNMEASURABLE_ENTITIES_MSG),
            ("UNMEASURABLE_SELECTOR_MSG", UNMEASURABLE_SELECTOR_MSG),
        ] {
            assert!(
                !msg.contains("  "),
                "{name} contains a run of spaces: {msg:?}"
            );
            assert!(!msg.is_empty(), "{name} is empty");
            assert!(!msg.contains('\n'), "{name} contains a newline: {msg:?}");
        }
    }
}
