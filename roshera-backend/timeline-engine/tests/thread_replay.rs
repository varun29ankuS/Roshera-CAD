// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A recorded thread replays to the solid the live model has, to the last bit,
//! and so does a threaded rod: the ridge cut to length and joined to its shank.

use std::sync::Arc;
use std::time::Duration;

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::boolean_operation;
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::operations::thread::{helical_sweep, ThreadSpec};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Timeline, TimelineConfig, TimelineEvent,
    TimelineRecorder,
};
use tokio::sync::RwLock;

async fn events(timeline: &Arc<RwLock<Timeline>>, expected: usize) -> Vec<TimelineEvent> {
    for _ in 0..400 {
        let found = timeline
            .read()
            .await
            .get_branch_events(&BranchId::main(), None, None)
            .unwrap_or_default();
        if found.len() >= expected {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{expected} events never came");
}

fn recorded(timeline: &Arc<RwLock<Timeline>>) -> BRepModel {
    let mut m = BRepModel::new();
    m.attach_recorder(Some(Arc::new(TimelineRecorder::new(
        timeline.clone(),
        Author::System,
        BranchId::main(),
    )) as Arc<dyn OperationRecorder>));
    m
}

fn ridge(turns: f64) -> ThreadSpec {
    ThreadSpec {
        origin: Point3::new(1.0, 2.0, 3.0),
        axis: Vector3::Z,
        out: Vector3::Y,
        profile: vec![[3.2, 0.0], [4.0, 0.45], [4.0, 0.6], [3.2, 1.05]],
        rise: -1.25 / std::f64::consts::TAU,
        from: 0.5,
        to: 0.5 + turns * std::f64::consts::TAU,
    }
}

fn rod(m: &mut BRepModel, r: f64, z: f64, h: f64) -> u32 {
    let made = TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(1.0, 2.0, z), Vector3::Z, r, h)
        .unwrap();
    let GeometryId::Solid(id) = made else {
        panic!("a rod");
    };
    id
}

/// The one solid's faces by surface, its volume and its area.
fn read(m: &mut BRepModel) -> (Vec<String>, u64, u64) {
    let ids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
    let [id] = ids[..] else {
        panic!("one solid, not {ids:?}");
    };
    let shell = m.solids.get(id).unwrap().outer_shell;
    let faces = m.shells.get(shell).unwrap().faces.clone();
    let kinds = faces
        .iter()
        .map(|&f| {
            let on = m.faces.get(f).unwrap().surface_id;
            m.surfaces.get(on).unwrap().type_name().to_string()
        })
        .collect();
    let p = m.mass_properties_for(id).expect("mass");
    (kinds, p.volume.to_bits(), p.surface_area.to_bits())
}

async fn replays(timeline: &Arc<RwLock<Timeline>>, live: &mut BRepModel, count: usize) {
    let events = events(timeline, count).await;
    assert_eq!(events.len(), count, "{events:?}");
    let mut again = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut again, &events);
    assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
    assert_eq!(read(&mut again), read(live));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_replays_to_itself() {
    for turns in [0.4, 3.0, 8.5] {
        let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
        let mut live = recorded(&timeline);
        helical_sweep(&mut live, &ridge(turns)).unwrap();
        replays(&timeline, &mut live, 1).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_threaded_rod_replays_to_itself() {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let mut live = recorded(&timeline);
    let thread = helical_sweep(&mut live, &ridge(8.0)).unwrap();
    let clip = rod(&mut live, 6.0, -4.0, 5.0);
    let options = BooleanOptions::default;
    let cut =
        boolean_operation(&mut live, thread, clip, BooleanOp::Intersection, options()).unwrap();
    let shank = rod(&mut live, 3.4, -10.0, 15.0);
    boolean_operation(&mut live, shank, cut, BooleanOp::Union, options()).unwrap();
    replays(&timeline, &mut live, 5).await;
}
