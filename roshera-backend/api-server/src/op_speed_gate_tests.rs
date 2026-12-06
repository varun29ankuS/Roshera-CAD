//! SPEED GATE (Part 3, 2026-12-06): a small op's cost must not grow with
//! what else is in the model.
//!
//! The pilot logs (CADGenBench `pilot-neon-2`, part 101) showed it did: with
//! nothing large in the model a cylinder took 2.4 s; with two lofts of
//! ~637k display triangles each in the model a cylinder took 11–16 s and a
//! boolean 20–31 s. The loft here is that run's own `nurbs_loft` call,
//! rebuilt verbatim from its `acp.jsonl` (`testdata/pilot_neon2_101_outer_
//! housing_loft.json`: 8 sections × 22 points, degree 3×3); the bench
//! reports what the kernel does with it today, and the gate itself times
//! [`large_loft_payload`], a tube of the same envelope and density.
//!
//! Two tests:
//! - `small_ops_do_not_scale_with_a_large_loft` runs in the normal suite
//!   with a generous ceiling: the cylinder and the boolean on a small part
//!   with the loft present may cost at most `CEILING_FACTOR`× (+ a fixed
//!   slack) what they cost on an empty model.
//! - `op_speed_bench` (`#[ignore]`) prints every timing for the report:
//!   `cargo test -j 2 --bin api-server -- op_speed_bench --ignored --nocapture`.

#![cfg(test)]

use crate::durability_boot_tests::{dispatch, post};
use crate::router_integration_tests::make_test_state;
use crate::AppState;

use axum::http::StatusCode;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const LOFT_ARGS: &str = include_str!("testdata/pilot_neon2_101_outer_housing_loft.json");

/// A small op with the big loft present may cost at most this many times
/// its empty-model cost, plus [`CEILING_SLACK`].
const CEILING_FACTOR: u32 = 3;
const CEILING_SLACK: Duration = Duration::from_millis(1500);

async fn timed(state: &AppState, uri: &str, payload: Value) -> (Duration, Value) {
    let started = Instant::now();
    let (status, body) = dispatch(state, post(uri, payload)).await;
    let took = started.elapsed();
    assert_eq!(status, StatusCode::OK, "{uri} must 200; body = {body}");
    (took, body)
}

fn object_id(body: &Value) -> String {
    body["object"]["id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| panic!("response must carry object.id; body = {body}"))
}

#[derive(Debug, Clone, Copy)]
struct SmallOps {
    cylinder: Duration,
    boolean: Duration,
}

/// A 10 mm block, a cylinder through it (timed), and the bore (timed).
async fn small_ops(state: &AppState, x: f64) -> SmallOps {
    let (_, block) = timed(
        state,
        "/api/geometry/box",
        json!({ "width": 10.0, "depth": 10.0, "height": 10.0, "center": [x, 0.0, 0.0] }),
    )
    .await;
    let block_id = object_id(&block);
    let (cylinder, cyl) = timed(
        state,
        "/api/geometry/cylinder",
        json!({ "center": [x, 0.0, -5.0], "axis": [0.0, 0.0, 1.0], "radius": 2.0, "height": 20.0 }),
    )
    .await;
    let cyl_id = object_id(&cyl);
    let (boolean, _) = timed(
        state,
        "/api/geometry/boolean",
        json!({ "operation": "difference", "object_a": block_id, "object_b": cyl_id }),
    )
    .await;
    SmallOps { cylinder, boolean }
}

fn pilot_loft_payload() -> Value {
    serde_json::from_str(LOFT_ARGS).unwrap_or_else(|e| panic!("loft fixture must parse: {e}"))
}

/// The pilot loft's envelope and density without its cap profile: an
/// elliptical tube with the same 200 × 120 mm footprint, the same 8 section
/// heights and taper, 22 points per ring, degree 3 × 3. The pilot's own
/// sections are refused by the kernel at `1816817f` (its planar end cap is
/// reported as self-overlapping), so the timing gate uses this shape, which
/// the kernel builds, to exercise the same display-tessellation load.
fn large_loft_payload() -> Value {
    let heights = [0.0, 10.0, 19.0, 20.0, 23.8268, 27.0711, 29.2388, 30.0];
    let scale = [1.0, 1.0, 1.0, 1.0, 0.9924, 0.9707, 0.9383, 0.9];
    let n = 22usize;
    let sections: Vec<Vec<[f64; 3]>> = heights
        .iter()
        .zip(scale.iter())
        .map(|(z, s)| {
            (0..n)
                .map(|i| {
                    let a = i as f64 * std::f64::consts::TAU / n as f64;
                    [100.0 * s * a.cos(), 60.0 * s * a.sin(), *z]
                })
                .collect()
        })
        .collect();
    json!({ "sections": sections, "degree_u": 3, "degree_v": 3, "name": "speed_gate_loft" })
}

struct Measured {
    empty: SmallOps,
    loft: Duration,
    loft_triangles: Value,
    with_loft: SmallOps,
}

async fn measure() -> Measured {
    let empty_state = make_test_state().await;
    let empty = small_ops(&empty_state, 0.0).await;

    let state = make_test_state().await;
    let (loft, body) = timed(&state, "/api/geometry/nurbs_loft", large_loft_payload()).await;
    let loft_triangles = body["stats"]["triangle_count"].clone();
    // Away from the loft (whose footprint is ±100 × ±60 mm).
    let with_loft = small_ops(&state, 500.0).await;
    Measured {
        empty,
        loft,
        loft_triangles,
        with_loft,
    }
}

fn ceiling(base: Duration) -> Duration {
    base * CEILING_FACTOR + CEILING_SLACK
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_ops_do_not_scale_with_a_large_loft() {
    let m = measure().await;
    assert!(
        m.with_loft.cylinder <= ceiling(m.empty.cylinder),
        "a cylinder costs {:?} with the large loft in the model vs {:?} without — small ops \
         must not scale with what else the model holds",
        m.with_loft.cylinder,
        m.empty.cylinder
    );
    assert!(
        m.with_loft.boolean <= ceiling(m.empty.boolean),
        "a boolean on a small part costs {:?} with the large loft in the model vs {:?} without",
        m.with_loft.boolean,
        m.empty.boolean
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "timing bench for the speed report; run with --ignored --nocapture"]
async fn op_speed_bench() {
    let probe = make_test_state().await;
    let started = Instant::now();
    let (status, body) = dispatch(
        &probe,
        post("/api/geometry/nurbs_loft", pilot_loft_payload()),
    )
    .await;
    println!(
        "OP_SPEED_BENCH pilot-neon-2/101 loft as recorded: {status} in {:?}; triangles {} ; error {}",
        started.elapsed(),
        body["stats"]["triangle_count"],
        body["error"]
    );
    let m = measure().await;
    println!(
        "OP_SPEED_BENCH empty: cylinder={:?} boolean={:?} | loft={:?} (display triangles {}) | \
         with loft: cylinder={:?} boolean={:?}",
        m.empty.cylinder,
        m.empty.boolean,
        m.loft,
        m.loft_triangles,
        m.with_loft.cylinder,
        m.with_loft.boolean
    );
}
