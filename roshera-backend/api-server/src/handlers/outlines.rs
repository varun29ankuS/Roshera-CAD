//! Solids drawn from one outline
//! (`POST /api/geometry/scaled_loft`, `POST /api/geometry/path_sweep`).
//!
//! Both take `"outer"`, a loop given as its corners `[[x, y], …]` or as typed
//! edges `[{"kind": "line" | "arc" | "circle" | "nurbs", …}, …]` in the order
//! they are walked, and `"holes"?`, a list of the same.
//!
//! * `scaled_loft`: `{ "outer", "holes"?, "height", "scale", "about"?,
//!   "origin"?, "x_axis"?, "y_axis"?, "name"? }`, the outline joined by
//!   straight lines to its copy `scale` times the size, `height` up.
//! * `path_sweep`: `{ "outer", "holes"?, "path": { "control_points",
//!   "degree"?, "knots"?, "weights"? }, "x_axis"?, "twist_deg"?, "name"? }`,
//!   the outline carried square along a spline from its start. The answer says
//!   how far the walls are off, `"walls_off_by_mm"`.

use axum::extract::State;
use axum::response::Json;
use geometry_engine::math::Vector3;
use geometry_engine::operations::path_sweep::{path_sweep, PathSpline, PathSweep};
use geometry_engine::operations::scaled_loft::{scaled_loft, Outline, ScaledLoft};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use serde_json::{json, Value};

use super::height_field::{answered, even_knots};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::request_values::{finite_f64, optional_vec3, vec3_value};
use crate::{ActiveModel, AppState};

fn wrong(what: String) -> ApiError {
    ApiError::new(ErrorCode::InvalidParameter, what)
}

/// The value under `key`, where there is one.
fn given<'v>(payload: &'v Value, key: &str) -> Option<&'v Value> {
    payload.get(key).filter(|v| !v.is_null())
}

fn needed<'v>(payload: &'v Value, key: &str) -> Result<&'v Value, ApiError> {
    given(payload, key).ok_or_else(|| ApiError::missing_field(key))
}

/// A loop: its corners, joined by straight edges, or its edges.
fn loop_of(value: &Value, field: &str) -> Result<Vec<ProfileEdge>, ApiError> {
    let list = (value.as_array().filter(|l| !l.is_empty())).ok_or_else(|| {
        wrong(format!(
            "'{field}' must be a loop: a list of corners [x, y], or of edges"
        ))
    })?;
    if !list.iter().all(Value::is_array) {
        return serde_json::from_value(value.clone())
            .map_err(|e| wrong(format!("'{field}' is no list of edges: {e}")));
    }
    let corners: Vec<[f64; 2]> = serde_json::from_value(value.clone())
        .map_err(|e| wrong(format!("'{field}' is no list of corners [x, y]: {e}")))?;
    let next = corners.iter().cycle().skip(1);
    Ok((corners.iter().zip(next))
        .map(|(a, b)| ProfileEdge::Line { start: *a, end: *b })
        .collect())
}

fn loops_of(payload: &Value) -> Result<(Vec<ProfileEdge>, Vec<Vec<ProfileEdge>>), ApiError> {
    let outer = loop_of(needed(payload, "outer")?, "outer")?;
    let holes = match given(payload, "holes") {
        None => Vec::new(),
        Some(v) => (v.as_array())
            .ok_or_else(|| wrong("'holes' must be a list of loops".to_string()))?
            .iter()
            .enumerate()
            .map(|(i, l)| loop_of(l, &format!("holes[{i}]")))
            .collect::<Result<_, _>>()?,
    };
    Ok((outer, holes))
}

fn loft_of(payload: &Value) -> Result<ScaledLoft, ApiError> {
    let (outer, holes) = loops_of(payload)?;
    let about = match given(payload, "about") {
        None => [0.0; 2],
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| wrong(format!("'about' must be a point [x, y]: {e}")))?,
    };
    Ok(ScaledLoft {
        outline: Outline {
            origin: optional_vec3(payload, "origin", "origin", [0.0; 3])?,
            x_axis: optional_vec3(payload, "x_axis", "x_axis", [1.0, 0.0, 0.0])?,
            y_axis: optional_vec3(payload, "y_axis", "y_axis", [0.0, 1.0, 0.0])?,
            outer,
            holes,
        },
        height: finite_f64(needed(payload, "height")?, "height")?,
        scale: finite_f64(needed(payload, "scale")?, "scale")?,
        about,
    })
}

fn sweep_of(payload: &Value) -> Result<PathSweep, ApiError> {
    let (outer, holes) = loops_of(payload)?;
    let path = needed(payload, "path")?;
    let points = (needed(path, "control_points")?.as_array())
        .ok_or_else(|| wrong("'path.control_points' must be a list of points".to_string()))?;
    let control_points = (points.iter().enumerate())
        .map(|(i, p)| vec3_value(p, &format!("path.control_points[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let numbers = |key: &str| -> Result<Option<Vec<f64>>, ApiError> {
        given(path, key)
            .map(|v| {
                serde_json::from_value(v.clone())
                    .map_err(|e| wrong(format!("'path.{key}' must be a list of numbers: {e}")))
            })
            .transpose()
    };
    // Knots and a degree say each other; with neither it is an even cubic.
    let knots = numbers("knots")?.unwrap_or_else(|| even_knots(control_points.len()));
    let degree = match given(path, "degree") {
        None => knots.len().saturating_sub(control_points.len() + 1),
        Some(v) => (v.as_u64())
            .and_then(|d| usize::try_from(d).ok())
            .ok_or_else(|| wrong(format!("'path.degree' must be a whole number, got {v}")))?,
    };
    // The way it sets out: to the first control point that is not its start.
    let start = control_points.first().copied().unwrap_or_default();
    let away = |p: &[f64; 3]| (Vector3::from(*p) - Vector3::from(start)).normalize().ok();
    let along = (control_points.iter())
        .find_map(away)
        .ok_or_else(|| wrong("'path.control_points' must be of two points or more".to_string()))?;
    let x = match given(payload, "x_axis") {
        None => along.perpendicular(),
        Some(v) => {
            let x = Vector3::from(vec3_value(v, "x_axis")?);
            x - along * x.dot(&along)
        }
    };
    let x = (x.normalize())
        .map_err(|_| wrong("'x_axis' must not run along the path's start".to_string()))?;
    let twist = match given(payload, "twist_deg") {
        None => 0.0,
        Some(v) => finite_f64(v, "twist_deg")?.to_radians(),
    };
    Ok(PathSweep {
        outline: Outline {
            origin: start,
            x_axis: x.into(),
            y_axis: along.cross(&x).into(),
            outer,
            holes,
        },
        path: PathSpline {
            degree,
            control_points,
            weights: numbers("weights")?,
            knots,
        },
        twist,
    })
}

/// The name asked for, or `kind` and the part's number.
fn named(payload: &Value, kind: &'static str) -> impl FnOnce(u32) -> Option<String> {
    let name = (payload.get("name").and_then(Value::as_str))
        .filter(|n| !n.trim().is_empty())
        .map(str::to_string);
    move |id| Some(name.unwrap_or_else(|| format!("{kind} {id}")))
}

/// Builds the loft and records it as one step.
pub async fn create_scaled_loft(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let loft = loft_of(&payload)?;
    let name = named(&payload, "Scaled loft");
    let built = crate::atomic_op::create_solid(&state, &model_handle, name, |model| {
        scaled_loft(model, &loft, &Default::default())
            .map(crate::atomic_op::Build::recorded)
            .map_err(ApiError::from)
    })
    .await?;
    let facts = json!({ "height": loft.height, "scale": loft.scale });
    let made = (built, "scaled_loft", facts);
    Ok(Json(answered(&state, &model_handle, made, &payload).await))
}

/// Builds the sweep and records it as one step.
pub async fn create_path_sweep(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let sweep = sweep_of(&payload)?;
    let name = named(&payload, "Sweep");
    let built = crate::atomic_op::create_solid(&state, &model_handle, name, |model| {
        let made = path_sweep(model, &sweep, &Default::default()).map_err(ApiError::from)?;
        Ok(crate::atomic_op::Build {
            id: made.solid,
            record: None,
            extra: made.off,
        })
    })
    .await?;
    let off = built.extra;
    let facts = json!({
        "twist_deg": sweep.twist.to_degrees(),
        "walls_off_by_mm": off,
    });
    let made = (built, "path_sweep", facts);
    let mut reply = answered(&state, &model_handle, made, &payload).await;
    if let Some(reply) = reply.as_object_mut() {
        reply.insert("walls_off_by_mm".to_string(), json!(off));
    }
    Ok(Json(reply))
}
