//! A block whose top is a smooth field of heights
//! (`POST /api/geometry/height_field`).
//!
//! `{ "size": [x, y], "heights": [[…], …], "knots_u"?, "knots_v"?, "origin"?,
//! "x_axis"?, "y_axis"?, "name"? }`: `heights[i][j]` are the control heights of
//! a spline, in mm, `i` along x. Knots left out are the clamped, evenly spaced
//! ones of a cubic, or of the highest degree fewer heights allow.

use axum::extract::State;
use axum::response::Json;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use serde_json::{json, Value};

use crate::error_catalog::{ApiError, ErrorCode};
use crate::request_values::{finite_f64, optional_vec3};
use crate::{ActiveModel, AppState};

/// A list of finite numbers under `field`.
fn numbers(value: &Value, field: &str) -> Result<Vec<f64>, ApiError> {
    let list = value.as_array().ok_or_else(|| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            format!("'{field}' must be an array of numbers, got {value}"),
        )
    })?;
    (list.iter().enumerate())
        .map(|(i, v)| finite_f64(v, &format!("{field}[{i}]")))
        .collect()
}

/// The clamped knots, evenly spaced, of a cubic over `count` heights, or of
/// the highest degree fewer allow.
pub(super) fn even_knots(count: usize) -> Vec<f64> {
    let degree = count.saturating_sub(1).min(3);
    let spans = count.saturating_sub(degree).max(1);
    let ends = |at: f64| std::iter::repeat_n(at, degree + 1);
    ends(0.0)
        .chain((1..spans).map(|k| k as f64 / spans as f64))
        .chain(ends(1.0))
        .collect()
}

/// The field a request asks for.
fn field_of(payload: &Value) -> Result<HeightField, ApiError> {
    let rows = payload
        .get("heights")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::missing_field("heights"))?;
    let heights = (rows.iter().enumerate())
        .map(|(i, row)| numbers(row, &format!("heights[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let size = payload
        .get("size")
        .ok_or_else(|| ApiError::missing_field("size"))?;
    let size: [f64; 2] = numbers(size, "size")?.try_into().map_err(|_| {
        ApiError::new(
            ErrorCode::InvalidParameter,
            "'size' must be two numbers: how long the block is along x and along y".to_string(),
        )
    })?;
    let knots = |key: &str, count: usize| match payload.get(key) {
        None | Some(Value::Null) => Ok(even_knots(count)),
        Some(v) => numbers(v, key),
    };
    let knots_u = knots("knots_u", heights.len())?;
    let knots_v = knots("knots_v", heights.first().map_or(0, Vec::len))?;
    let triple = |key: &str, default: [f64; 3]| optional_vec3(payload, key, key, default);
    let [ox, oy, oz] = triple("origin", [0.0, 0.0, 0.0])?;
    let [xx, xy, xz] = triple("x_axis", [1.0, 0.0, 0.0])?;
    let [yx, yy, yz] = triple("y_axis", [0.0, 1.0, 0.0])?;
    Ok(HeightField {
        origin: Point3::new(ox, oy, oz),
        x_axis: Vector3::new(xx, xy, xz),
        y_axis: Vector3::new(yx, yy, yz),
        size,
        knots_u,
        knots_v,
        heights,
    })
}

/// Builds the block and records it as one step.
pub async fn create_height_field(
    State(state): State<AppState>,
    ActiveModel(model_handle): ActiveModel,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let field = field_of(&payload)?;
    let name = (payload.get("name").and_then(Value::as_str))
        .filter(|n| !n.trim().is_empty())
        .map(str::to_string);
    let built = crate::atomic_op::create_solid(
        &state,
        &model_handle,
        |id| Some(name.unwrap_or_else(|| format!("Height field {id}"))),
        |model| {
            height_field_solid(model, &field, &Default::default())
                .map(crate::atomic_op::Build::recorded)
                .map_err(ApiError::from)
        },
    )
    .await?;
    let facts = json!({
        "size": field.size,
        "rows": field.heights.len(),
        "columns": field.heights.first().map_or(0, Vec::len),
    });
    let made = (built, "height_field", facts);
    Ok(Json(answered(&state, &model_handle, made, &payload).await))
}

/// The answer to a request that made one new part, `kind`, told to every
/// window with `facts`: its mesh, its certificate and the step it recorded.
pub(super) async fn answered<X>(
    state: &AppState,
    model_handle: &crate::reconcile_task::ModelHandle,
    (built, kind, facts): (crate::atomic_op::NewSolid<X>, &str, Value),
    payload: &Value,
) -> Value {
    let name = built.name.unwrap_or_default();
    let uuid = built.uuid.to_string();
    let (vertices, indices, normals, face_ids) = crate::flatten_tri_mesh(&built.mesh);
    crate::broadcast_object_created(
        &uuid,
        &name,
        built.id,
        kind,
        &facts,
        &vertices,
        &indices,
        &normals,
        &face_ids,
        [0.0, 0.0, 0.0],
    );
    let durability = crate::durability::disclosure(state).await;
    let perception = {
        let mut model = model_handle.write().await;
        crate::certified_response(
            &mut model,
            model_handle,
            state,
            built.id,
            &built.mesh,
            crate::body_verify_flag(payload),
            durability,
        )
    };
    let mut reply = json!({
        "success": true,
        "solid_id": built.id,
        "perception": perception,
        "object": {
            "id": uuid,
            "name": name,
            "objectType": kind,
            "mesh": {
                "vertices": vertices,
                "indices": indices,
                "normals": normals,
                "face_ids": face_ids,
            },
            "analyticalGeometry": Value::Null,
            "position": [0.0_f32, 0.0, 0.0],
            "rotation": [0.0_f32, 0.0, 0.0],
            "scale": [1.0_f32, 1.0, 1.0],
        },
        "stats": {
            "vertex_count": built.mesh.vertices.len(),
            "triangle_count": built.mesh.triangles.len(),
            "tessellation_ms": built.tessellation_ms,
        }
    });
    crate::recorded_step::attach_recorded_step(state, &mut reply).await;
    reply
}
