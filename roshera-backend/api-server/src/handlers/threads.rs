//! Which holes of a part are tapped (`/api/agent/parts/{id}/threads`).
//!
//! The solid holds a plain cylinder where a thread will be cut, so nothing in
//! it says a hole is tapped. This is where that is asked and answered:
//!
//! * `GET` lists the holes: the thread each is stated to carry, and for the
//!   rest every standard thread its size suits, with what the part shows in
//!   its favour. Reading decides nothing.
//! * `POST` states a thread on one or more holes. From somebody who may
//!   confirm GD&T it is the hole's thread; from an agent it is a proposal,
//!   which no sheet prints until a person confirms it
//!   (`POST /gdt/confirm` with its `annotation_id`).
//! * `DELETE` takes it back.
//!
//! Each is a recorded GD&T event (`gdt_annotation_*`), so undo, restart, the
//! `.ros` file and every sheet rebuild carry it like any other annotation.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use geometry_engine::drawing::hole_features::{recognize_hole_stacks, HoleStack};
use geometry_engine::drawing::tapped_holes::tapped_hole_questions;
use geometry_engine::gdt::edit::validate_thread;
use geometry_engine::gdt::{Annotation, FeatureTarget, ThreadClaim};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use serde::Deserialize;
use serde_json::{json, Value};

use super::gdt::{
    decide_gdt_delete, decide_gdt_edit, delete_annotation_of_kind, edit_refusal, gdt_item, refusal,
    reviewed, solid_not_found, with_decision, Refusal, PERSISTENCE,
};
use crate::auth_middleware::AuthInfo;
use crate::part_mgr::ActiveModel;
use crate::policy::{DrawingAction, Principal};
use crate::AppState;

/// Body of `POST /api/agent/parts/{id}/threads`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateThreadRequest {
    /// The wall of each hole that carries this thread.
    pub face_ids: Vec<u32>,
    /// `M8`, `M8x1`, `1/4-20 UNC`.
    pub designation: String,
    /// Tolerance class; the series' usual one (6H, 2B) when left out.
    #[serde(default)]
    pub class: Option<String>,
    /// Depth of full thread from the entry face, mm. A blind hole needs it.
    #[serde(default)]
    pub depth: Option<f64>,
}

/// The thread annotation on `hole`, stated or proposed: its id and claim.
fn thread_on(model: &BRepModel, hole: &HoleStack) -> Option<(Option<String>, ThreadClaim)> {
    hole.drill_faces.iter().find_map(|&f| {
        let pid = model.face_pid(f)?;
        let on_face = model.gdt.annotations(pid);
        on_face.iter().enumerate().find_map(|(i, a)| match a {
            Annotation::Thread(claim) => Some((
                model.gdt.annotation_id(pid, i).map(str::to_string),
                claim.clone(),
            )),
            _ => None,
        })
    })
}

fn unprocessable(code: &str, message: String) -> Refusal {
    refusal(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

/// `GET /api/agent/parts/{id}/threads`: every recognised hole, its thread or
/// what it could be tapped with.
pub async fn list_threads_handler(
    State(_state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
) -> Result<Json<Value>, Refusal> {
    let solid = id as SolidId;
    let model = model_handle.read().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    let unit = model.document_unit();
    let holes = recognize_hole_stacks(&model, solid);
    let questions = tapped_hole_questions(&holes, model.tolerance().distance());
    let rows: Vec<Value> = holes
        .iter()
        .enumerate()
        .map(|(i, hole)| {
            let stated = thread_on(&model, hole);
            let suits = questions.iter().find(|q| q.stack == i);
            json!({
                "face_id": hole.drill_faces.first(),
                "hole": hole.label(),
                "diameter_mm": hole.diameter,
                "through": hole.through,
                "depth_mm": hole.depth,
                "thread": stated.as_ref().map(|(annotation_id, claim)| json!({
                    "annotation_id": annotation_id,
                    "label": claim.label(unit),
                    "review": if claim.confirmed { "confirmed" } else { "proposed" },
                    "problem": claim.misfit(hole.diameter),
                })),
                "clearance_for": suits.map(|q| q.clears.clone()).unwrap_or_default(),
                "could_be": suits.map(|q| q.readings.iter().map(|r| json!({
                    "thread": r.thread.designation,
                    "class": r.thread.usual_class(),
                    "evidence": r.evidence,
                })).collect::<Vec<_>>()).unwrap_or_default(),
            })
        })
        .collect();
    // A question is open until a person has confirmed a thread for the hole.
    let open = holes
        .iter()
        .enumerate()
        .filter(|(i, h)| h.thread.is_none() && questions.iter().any(|q| q.stack == *i))
        .count();
    Ok(Json(json!({
        "part_id": id,
        "holes": rows,
        "open_questions": open,
    })))
}

/// `POST /api/agent/parts/{id}/threads`: state (or, from an agent, propose) one
/// thread on one or more holes. All of them, or none: every hole is checked
/// before the first is changed.
///
/// - 404: no such part. 422 `invalid_thread`: not a standard thread or class,
///   or a hole it cannot be cut in (the message gives the limits). 403: the
///   policy refuses.
pub async fn state_thread_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path(id): Path<u32>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
    Json(req): Json<StateThreadRequest>,
) -> Result<Json<Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let solid = id as SolidId;
    let claim = ThreadClaim::new(&req.designation, req.class.as_deref(), req.depth)
        .map_err(|why| unprocessable("invalid_thread", why))?;

    let mut model = model_handle.write().await;
    if model.solids.get(solid).is_none() {
        return Err(solid_not_found(id));
    }
    // One wall per hole: two faces of one hole are one thread.
    let holes = recognize_hole_stacks(&model, solid);
    let mut walls: Vec<u32> = Vec::new();
    for &face in &req.face_ids {
        let wall = holes
            .iter()
            .find(|h| h.drill_faces.contains(&face))
            .and_then(|h| h.drill_faces.first().copied())
            .unwrap_or(face);
        if !walls.contains(&wall) {
            validate_thread(&model, solid, wall, &claim).map_err(edit_refusal)?;
            walls.push(wall);
        }
    }
    if walls.is_empty() {
        return Err(unprocessable(
            "no_holes",
            "name at least one hole by a face of its wall (face_ids)".to_string(),
        ));
    }
    let ids: Vec<String> = walls
        .iter()
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    // The rule decides on who asks, not on which hole; each item keeps its own
    // record of the decision.
    let grants = ids
        .iter()
        .map(|a| {
            let item = gdt_item(&headers, id, "annotation", a);
            decide_gdt_edit(&state, &principal, DrawingAction::SetTolerance, &item)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut made: Vec<Value> = Vec::with_capacity(walls.len());
    for ((wall, annotation_id), grant) in walls.iter().zip(&ids).zip(&grants) {
        let claim = claim.clone().with_confirmed(grant.review == "confirmed");
        model
            .gdt_create_annotation(
                solid,
                annotation_id,
                FeatureTarget::Face(*wall),
                Annotation::Thread(claim),
            )
            .map_err(edit_refusal)?;
        grant.record(&state, &principal)?;
        made.push(json!({ "annotation_id": annotation_id, "face_id": wall }));
    }
    let Some(grant) = grants.first() else {
        return Err(unprocessable("no_holes", "no hole was named".to_string()));
    };
    let answer = json!({
        "part_id": id,
        "thread": claim.label(model.document_unit()),
        "holes": made,
        "persistence": PERSISTENCE,
    });
    Ok(Json(reviewed(answer, grant.review, &grant.decision)))
}

/// `DELETE /api/agent/parts/{id}/threads/{annotation_id}`: the hole is no
/// longer stated as tapped.
pub async fn delete_thread_handler(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Path((id, annotation_id)): Path<(u32, String)>,
    auth: Option<axum::Extension<AuthInfo>>,
    headers: HeaderMap,
) -> Result<Json<Value>, Refusal> {
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let decision = decide_gdt_delete(
        &state,
        &principal,
        DrawingAction::SetTolerance,
        &gdt_item(&headers, id, "annotation", &annotation_id),
    )?;
    delete_annotation_of_kind(&model_handle, id, annotation_id, "thread")
        .await
        .map(|Json(answer)| Json(with_decision(answer, &decision)))
}

/// A person confirmed annotation `annotation_id`: when it is a proposed
/// thread, it becomes the hole's thread, as a recorded edit. Any other
/// annotation is left as it is.
pub(super) async fn confirm_thread(
    model_handle: &std::sync::Arc<tokio::sync::RwLock<BRepModel>>,
    solid: SolidId,
    annotation_id: &str,
) -> Result<(), Refusal> {
    let mut model = model_handle.write().await;
    let proposed = match model.gdt.identified(annotation_id) {
        Some((home, Annotation::Thread(c))) if home.solid == solid && !c.confirmed => c.clone(),
        _ => return Ok(()),
    };
    model
        .gdt_update_annotation(
            solid,
            annotation_id,
            None,
            Annotation::Thread(proposed.with_confirmed(true)),
        )
        .map(|_| ())
        .map_err(edit_refusal)
}
