//! Which holes of a part are tapped (`/api/agent/parts/{id}/threads`).
//!
//! The solid holds a plain cylinder where a thread will be cut, so nothing in
//! it says a hole is tapped. This is where that is asked and answered:
//!
//! * `GET` lists the holes: the thread each is stated to carry, and for the
//!   rest every standard thread its size suits, with what the part shows in
//!   its favour. Reading decides nothing.
//! * `POST` states a thread on one or more holes, or that they are plain
//!   (`designation: "none"`). From somebody who may confirm GD&T it is the
//!   answer; from an agent it is a proposal, which no sheet prints until a
//!   person confirms it (`POST /gdt/confirm` with its `annotation_id`).
//! * `DELETE` takes it back.
//!
//! Each is a recorded GD&T event (`gdt_annotation_*`), so undo, restart, the
//! `.ros` file and every sheet rebuild carry it like any other annotation.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use geometry_engine::drawing::hole_features::{recognize_hole_stacks, HoleStack};
use geometry_engine::drawing::tapped_holes::tapped_hole_questions;
use geometry_engine::gdt::edit::{validate_plain_hole, validate_thread};
use geometry_engine::gdt::{Annotation, FeatureTarget, PlainHole, ThreadClaim};
use geometry_engine::primitives::persistent_id::PersistentId;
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
    /// `M8`, `M8x1`, `1/4-20 UNC`; `none` when the holes are plain.
    pub designation: String,
    /// Tolerance class; the series' usual one (6H, 2B) when left out.
    #[serde(default)]
    pub class: Option<String>,
    /// Depth of full thread from the entry face, mm. A blind hole needs it.
    #[serde(default)]
    pub depth: Option<f64>,
}

/// The words that state a hole as plain.
const PLAIN: &str = "none";

/// Whether a hole is tapped, as somebody states it.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Thread(ThreadClaim),
    Plain(PlainHole),
}

impl Answer {
    /// What the request says, checked for sense but against no hole yet.
    fn asked(req: &StateThreadRequest) -> Result<Self, String> {
        if !req.designation.trim().eq_ignore_ascii_case(PLAIN) {
            return ThreadClaim::new(&req.designation, req.class.as_deref(), req.depth)
                .map(Self::Thread);
        }
        if req.class.is_some() || req.depth.is_some() {
            return Err("a plain hole has no class and no depth of thread".to_string());
        }
        Ok(Self::Plain(PlainHole::default()))
    }

    fn of(annotation: &Annotation) -> Option<Self> {
        match annotation {
            Annotation::Thread(claim) => Some(Self::Thread(claim.clone())),
            Annotation::PlainHole(plain) => Some(Self::Plain(*plain)),
            Annotation::Dimensional(_) | Annotation::Geometric(_) => None,
        }
    }

    fn confirmed(&self) -> bool {
        match self {
            Self::Thread(claim) => claim.confirmed,
            Self::Plain(plain) => plain.confirmed,
        }
    }

    fn label(&self, model: &BRepModel) -> String {
        match self {
            Self::Thread(claim) => claim.label(model.document_unit()),
            Self::Plain(_) => PLAIN.to_string(),
        }
    }

    /// The annotation that records it, decided by a person or proposed.
    fn annotation(self, confirmed: bool) -> Annotation {
        match self {
            Self::Thread(claim) => Annotation::Thread(claim.with_confirmed(confirmed)),
            Self::Plain(_) => Annotation::PlainHole(PlainHole { confirmed }),
        }
    }
}

/// What is stated or proposed about `hole`: the annotation's id and the answer.
fn answer_on(model: &BRepModel, hole: &HoleStack) -> Option<(Option<String>, Answer)> {
    let on_face = |pid: PersistentId| {
        let list = model.gdt.annotations(pid).iter().enumerate();
        list.filter_map(|(i, a)| Some((i, Answer::of(a)?)))
            .next()
            .map(|(i, a)| (model.gdt.annotation_id(pid, i).map(str::to_string), a))
    };
    hole.drill_faces
        .iter()
        .find_map(|&f| on_face(model.face_pid(f)?))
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
    let holes = recognize_hole_stacks(&model, solid);
    let questions = tapped_hole_questions(&holes, model.tolerance().distance());
    let rows: Vec<Value> = holes
        .iter()
        .enumerate()
        .map(|(i, hole)| {
            let stated = answer_on(&model, hole);
            let suits = questions.iter().find(|q| q.stack == i);
            json!({
                "face_id": hole.drill_faces.first(),
                "hole": hole.label(),
                "diameter_mm": hole.diameter,
                "through": hole.through,
                "depth_mm": hole.depth,
                "thread": stated.as_ref().map(|(annotation_id, answer)| json!({
                    "annotation_id": annotation_id,
                    "label": answer.label(&model),
                    "review": if answer.confirmed() { "confirmed" } else { "proposed" },
                    "problem": match answer {
                        Answer::Thread(claim) => claim.misfit(hole.diameter),
                        Answer::Plain(_) => None,
                    },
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
    // A question is open until a person has confirmed the hole's thread, or
    // that it has none.
    let open = holes
        .iter()
        .enumerate()
        .filter(|(i, h)| {
            questions.iter().any(|q| q.stack == *i)
                && !answer_on(&model, h).is_some_and(|(_, a)| a.confirmed())
        })
        .count();
    Ok(Json(json!({
        "part_id": id,
        "holes": rows,
        "open_questions": open,
    })))
}

/// `POST /api/agent/parts/{id}/threads`: state (or, from an agent, propose) one
/// thread on one or more holes, or that they are plain. All of them, or none:
/// every hole is checked before the first is changed.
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
    let answer = Answer::asked(&req).map_err(|why| unprocessable("invalid_thread", why))?;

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
            match &answer {
                Answer::Thread(claim) => validate_thread(&model, solid, wall, claim),
                Answer::Plain(_) => validate_plain_hole(&model, solid, wall),
            }
            .map_err(edit_refusal)?;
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
        model
            .gdt_create_annotation(
                solid,
                annotation_id,
                FeatureTarget::Face(*wall),
                answer.clone().annotation(grant.review == "confirmed"),
            )
            .map_err(edit_refusal)?;
        grant.record(&state, &principal)?;
        made.push(json!({ "annotation_id": annotation_id, "face_id": wall }));
    }
    let Some(grant) = grants.first() else {
        return Err(unprocessable("no_holes", "no hole was named".to_string()));
    };
    let body = json!({
        "part_id": id,
        "thread": answer.label(&model),
        "holes": made,
        "persistence": PERSISTENCE,
    });
    Ok(Json(reviewed(body, grant.review, &grant.decision)))
}

/// `DELETE /api/agent/parts/{id}/threads/{annotation_id}`: the hole is no
/// longer stated as tapped, or as plain.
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
    // The answer names its own kind; any other annotation is refused as no thread.
    let kind = match model_handle.read().await.gdt.identified(&annotation_id) {
        Some((_, plain @ Annotation::PlainHole(_))) => plain.kind_label(),
        _ => "thread",
    };
    delete_annotation_of_kind(&model_handle, id, annotation_id, kind)
        .await
        .map(|Json(answer)| Json(with_decision(answer, &decision)))
}

/// A person confirmed annotation `annotation_id`: when it is a proposed
/// thread, or a proposal that the hole is plain, it becomes the hole's answer,
/// as a recorded edit. Any other annotation is left as it is.
pub(super) async fn confirm_thread(
    model_handle: &std::sync::Arc<tokio::sync::RwLock<BRepModel>>,
    solid: SolidId,
    annotation_id: &str,
) -> Result<(), Refusal> {
    let mut model = model_handle.write().await;
    let proposed = match model.gdt.identified(annotation_id) {
        Some((home, a)) if home.solid == solid => Answer::of(a).filter(|a| !a.confirmed()),
        _ => None,
    };
    let Some(proposed) = proposed else {
        return Ok(());
    };
    model
        .gdt_update_annotation(solid, annotation_id, None, proposed.annotation(true))
        .map(|_| ())
        .map_err(edit_refusal)
}
