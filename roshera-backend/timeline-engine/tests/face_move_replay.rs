// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A face pushed into its part replays to the same part, and one recorded
//! before such a move was a cut still builds what it built then.

mod support;

use geometry_engine::math::Vector3;
use geometry_engine::operations::{extrude_face, ExtrudeOptions};
use geometry_engine::primitives::topology_builder::BRepModel;
use support::{boxed, params_of, record, replayed, volume_of};
use timeline_engine::rebuild_model_from_events;

fn face_count(m: &BRepModel) -> usize {
    let (_, s) = m.solids.iter().next().unwrap();
    m.shells.get(s.outer_shell).unwrap().faces.len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_replays_as_a_cut_and_an_older_one_as_it_was_built() {
    let (mut events, live) = record("extrude_face", |m| {
        let s = boxed(m, [0.0; 3], [40.0, 30.0, 10.0]);
        let shell = m.solids.get(s).unwrap().outer_shell;
        let faces = m.shells.get(shell).unwrap().faces.clone();
        let top = faces
            .into_iter()
            .find(|&f| {
                let face = m.faces.get(f).unwrap();
                face.normal_at(0.5, 0.5, &m.surfaces).unwrap().z > 0.999
            })
            .unwrap();
        let options = ExtrudeOptions {
            direction: Vector3::Z,
            distance: -3.0,
            ..ExtrudeOptions::default()
        };
        let out = extrude_face(m, top, options).unwrap();
        assert_eq!(out, s);
        out
    })
    .await;
    assert!((live - 8400.0).abs() < 1e-6, "{live}");
    assert!((replayed(&events).unwrap() - live).abs() < 1e-9);
    let mut m = BRepModel::new();
    rebuild_model_from_events(&mut m, &events);
    assert_eq!((m.solids.iter().count(), face_count(&m)), (1, 6));

    let p = params_of(&mut events, "extrude_face").unwrap();
    let how = p.as_object_mut().unwrap().remove("construction");
    assert_eq!(how, Some(serde_json::json!("cut")));
    let mut m = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut m, &events);
    assert_eq!(outcome.events_skipped, 0);
    assert_eq!(face_count(&m), 10, "five old faces, four walls and an end");
    assert!(volume_of(&mut m).is_finite());
}
