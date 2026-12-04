// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Undo rebuilds every fillet the history holds (NIST CTC 01, defect e).
//!
//! The agent extruded a plate, filleted it in four calls, cut it with a box
//! and undid the cut. Undo is a replay of the history minus its last event;
//! the replay skipped events (18 applied, 12 skipped), the skipped work was
//! committed anyway and the part came back as the bare prism. One cause: the
//! replay fillet arm ran every fillet with the default `Tangent` propagation,
//! whatever the event recorded — an api-server fillet records `None`, and a
//! `Tangent` replay of an edge that meets an earlier blend tangentially
//! rounds a different, longer chain or is refused outright.
//!
//! The recipe: record a prism, four constant fillets with propagation `None`
//! (its four vertical corners, one call each) and one box difference.
//! Replaying every event but the last must apply all of them and give back
//! the post-fillet volume.

use std::sync::Arc;
use std::time::Duration;

use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Timeline, TimelineConfig, TimelineEvent,
    TimelineRecorder,
};
use tokio::sync::RwLock;

async fn drain_to_at_least(
    timeline: &Arc<RwLock<Timeline>>,
    branch: BranchId,
    expected: usize,
) -> Vec<TimelineEvent> {
    for _ in 0..400 {
        let count = timeline
            .read()
            .await
            .get_branch_events(&branch, None, None)
            .map(|v| v.len())
            .unwrap_or(0);
        if count >= expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut events = timeline
        .read()
        .await
        .get_branch_events(&branch, None, None)
        .expect("branch events readable");
    events.sort_by_key(|e| e.sequence_number);
    events
}

/// The edge whose two endpoints satisfy `pick`.
fn edge_where(m: &BRepModel, pick: impl Fn([f64; 3], [f64; 3]) -> bool) -> EdgeId {
    let found: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| {
            let a = m.vertices.get(e.start_vertex).map(|v| v.position);
            let b = m.vertices.get(e.end_vertex).map(|v| v.position);
            matches!((a, b), (Some(a), Some(b)) if pick(a, b) || pick(b, a))
        })
        .map(|(id, _)| id)
        .collect();
    assert_eq!(found.len(), 1, "exactly one edge matches, got {found:?}");
    found[0]
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn fillet_none(m: &mut BRepModel, solid: u32, edge: EdgeId, r: f64) {
    let options = FilletOptions {
        fillet_type: FilletType::Constant(r),
        radius: r,
        propagation: PropagationMode::None,
        ..FilletOptions::default()
    };
    fillet_edges(m, solid, vec![edge], options).expect("fillet");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replaying_all_but_the_cut_rebuilds_all_four_fillets() {
    let timeline: Arc<RwLock<Timeline>> =
        Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let recorder = TimelineRecorder::new(Arc::clone(&timeline), Author::System, BranchId::main());
    let recorder_arc: Arc<dyn OperationRecorder> = Arc::new(recorder);
    let mut m = BRepModel::new();
    let _ = m.attach_recorder(Some(Arc::clone(&recorder_arc)));

    // A 100 × 60 × 20 prism (a box: its creation replays from the event).
    let prism = match TopologyBuilder::new(&mut m)
        .create_box_3d(100.0, 60.0, 20.0)
        .expect("prism")
    {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    // Its four vertical corners (the edges along Z), as (x, y).
    let mut corners: Vec<(f64, f64)> = m
        .edges
        .iter()
        .filter_map(|(_, e)| {
            let a = m.vertices.get(e.start_vertex)?.position;
            let b = m.vertices.get(e.end_vertex)?.position;
            (near(a[0], b[0]) && near(a[1], b[1]) && (a[2] - b[2]).abs() > 1.0)
                .then_some((a[0], a[1]))
        })
        .collect();
    corners.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
    assert_eq!(corners.len(), 4, "four vertical corners: {corners:?}");

    // The four vertical corners, one call each, as the agent did.
    for (i, &(x, y)) in corners.iter().enumerate() {
        let e = edge_where(&m, |a, b| {
            near(a[0], x) && near(a[1], y) && near(b[0], x) && near(b[1], y)
        });
        fillet_none(&mut m, prism, e, [5.0, 8.0, 5.0, 10.0][i]);
    }
    let post_fillet = m.calculate_solid_volume(prism).expect("post-fillet volume");

    // The cut that will be undone.
    let cutter = match TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 40.0)
        .expect("cutter")
    {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    let _ = boolean_operation(
        &mut m,
        prism,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    );

    let _ = m.attach_recorder(None);
    drop(recorder_arc);

    // prism + 4 fillets + cutter box + (the difference, if it succeeded).
    let events = drain_to_at_least(&timeline, BranchId::main(), 6).await;
    let kinds: Vec<String> = events
        .iter()
        .map(|e| match &e.operation {
            timeline_engine::Operation::Generic { command_type, .. } => command_type.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    let fillets = kinds.iter().filter(|k| *k == "fillet_edges").count();
    assert_eq!(fillets, 4, "four fillets recorded: {kinds:?}");
    let last_fillet = kinds
        .iter()
        .rposition(|k| k == "fillet_edges")
        .expect("a fillet");

    // "Undo" everything after the fourth fillet: replay the prefix.
    let mut rebuilt = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut rebuilt, &events[..=last_fillet]);
    assert_eq!(
        outcome.events_skipped, 0,
        "every event of the prefix replays: {:?}",
        outcome.first_failure
    );
    let solid = rebuilt
        .solids
        .iter()
        .map(|(id, _)| id)
        .max()
        .expect("a solid");
    let v = rebuilt.calculate_solid_volume(solid).expect("volume");
    assert!(
        (v - post_fillet).abs() < 1e-6 * post_fillet,
        "the rebuilt part carries all four fillets: {v} vs {post_fillet}"
    );
}
