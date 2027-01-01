// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Two blends that meet beside a sharp edge replay to the same solid, and an
//! event from before they could is still refused there.
//!
//! Volumes are closed forms: a level of a block `A` by `B` inset by `i` all
//! round loses `2(A + B)i - 4i^2`, integrated over the depth of the blend.

mod support;

use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;
use support::{boxed, params_of, record, replayed, volume_of};
use timeline_engine::{rebuild_model_from_events, TimelineEvent};

const A: f64 = 20.0;
const B: f64 = 16.0;
const C: f64 = 10.0;

fn top(m: &BRepModel) -> Vec<EdgeId> {
    let high = |v: u32| (m.vertices.get(v).unwrap().position[2] - C).abs() < 1e-9;
    let mut out: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| high(e.start_vertex) && high(e.end_vertex))
        .map(|(id, _)| id)
        .collect();
    out.sort_unstable();
    out
}

async fn made(kind: &'static str) -> (Vec<TimelineEvent>, f64) {
    record(kind, |m| {
        let s = boxed(m, [0.0; 3], [A, B, C]);
        let edges = top(m);
        assert_eq!(edges.len(), 4);
        if kind == "fillet_edges" {
            let options = FilletOptions {
                fillet_type: FilletType::Constant(2.0),
                propagation: PropagationMode::None,
                ..FilletOptions::default()
            };
            fillet_edges(m, s, edges, options).unwrap();
        } else {
            let options = ChamferOptions {
                chamfer_type: ChamferType::EqualDistance(2.0),
                ..ChamferOptions::default()
            };
            chamfer_edges(m, s, edges, options).unwrap();
        }
        s
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_top_edges_replay_and_an_older_event_is_refused() {
    let round = 2.0 * (A + B) * 4.0 * (1.0 - PI / 4.0) - 4.0 * 8.0 * (5.0 / 3.0 - PI / 2.0);
    let bevel = (A + B) * 4.0 - 4.0 * 8.0 / 3.0;
    for (kind, key, cut) in [
        ("fillet_edges", "mixed_corner", round),
        ("chamfer_edges", "join_corners", bevel),
    ] {
        let (mut events, live) = made(kind).await;
        let want = A * B * C - cut;
        assert!((live - want).abs() < 1e-6, "{kind}: {live}, not {want}");
        let again = replayed(&events).unwrap();
        assert!((again - live).abs() < 1e-9, "{kind}: {again}, made {live}");

        let p = params_of(&mut events, kind).unwrap();
        let p = p.as_object_mut().unwrap();
        assert!(p.remove(key).is_some(), "{kind}");
        // Nor was there yet another way to make such a round.
        assert_eq!(p.remove("ride_rims").is_some(), kind == "fillet_edges");
        let mut m = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut m, &events);
        assert_eq!(outcome.events_skipped, 1, "only the {kind} is refused");
        assert!((volume_of(&mut m) - A * B * C).abs() < 1e-9);
    }
}
