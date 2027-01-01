// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A blend is cut by the freeform face it ends on; one recorded before that was
//! done ended square to its edge, off that face, and is still built as it was.

mod support;

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use support::{params_of, record, replayed};

/// A block under a slightly bent top.
fn bent(m: &mut BRepModel) -> SolidId {
    let field = HeightField {
        origin: Point3::ORIGIN,
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        size: [20.0, 16.0],
        knots_u: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        knots_v: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        heights: vec![
            vec![8.0, 8.2, 8.0],
            vec![8.2, 8.5, 8.2],
            vec![8.0, 8.2, 8.0],
        ],
    };
    height_field_solid(m, &field, &Default::default()).unwrap()
}

/// The upright edge over the origin.
fn upright(m: &BRepModel) -> EdgeId {
    let mid = Point3::new(0.0, 0.0, 4.0);
    let at = |id: &EdgeId| {
        let e = m.edges.get(*id).unwrap();
        e.evaluate(0.5, &m.curves).unwrap().distance(&mid) < 1e-6
    };
    let all: Vec<EdgeId> = m.edges.iter().map(|(id, _)| id).collect();
    all.into_iter().find(at).unwrap()
}

fn blend(m: &mut BRepModel, s: SolidId, kind: &str, holds_freeform: bool) -> Result<(), String> {
    let edges = vec![upright(m)];
    if kind == "fillet_edges" {
        let options = FilletOptions {
            fillet_type: FilletType::Constant(1.0),
            radius: 1.0,
            holds_freeform,
            ..FilletOptions::default()
        };
        fillet_edges(m, s, edges, options).map(drop)
    } else {
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(1.0),
            holds_freeform,
            ..ChamferOptions::default()
        };
        chamfer_edges(m, s, edges, options).map(drop)
    }
    .map_err(|e| e.to_string())
}

async fn replays_as_made(kind: &'static str) {
    let (mut events, live) = record(kind, |m| {
        let s = bent(m);
        blend(m, s, kind, false).unwrap();
        s
    })
    .await;
    // As it was recorded before there was a word for it.
    let p = params_of(&mut events, kind).unwrap();
    let said = p.as_object_mut().unwrap().remove("holds_freeform");
    assert_eq!(said, Some(serde_json::json!(false)));
    let again = replayed(&events).unwrap();
    assert!((again - live).abs() < 1e-9, "{again}, made {live}");

    // One that says it was held to that face is cut by it.
    let p = params_of(&mut events, kind).unwrap();
    p["holds_freeform"] = serde_json::json!(true);
    let held = replayed(&events).unwrap();
    let (_, now) = record(kind, |m| {
        let s = bent(m);
        blend(m, s, kind, true).unwrap();
        s
    })
    .await;
    assert!((held - now).abs() < 1e-9, "{held}, made {now}");
    assert!((held - live).abs() > 1e-6, "{held}, as {live} before");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fillet_that_ends_on_a_freeform_face_replays_as_it_was_made() {
    replays_as_made("fillet_edges").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chamfer_that_ends_on_a_freeform_face_replays_as_it_was_made() {
    replays_as_made("chamfer_edges").await;
}
