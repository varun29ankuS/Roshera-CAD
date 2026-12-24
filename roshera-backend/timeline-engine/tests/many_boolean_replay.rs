// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A boolean of many solids is one recorded operation, and it replays: the
//! rebuilt part has the volume the live one has, and the later operations that
//! name its result find it.

use std::sync::Arc;
use std::time::Duration;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{difference_all, union_all};
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::BooleanOptions;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Operation, Timeline, TimelineConfig,
    TimelineEvent, TimelineRecorder,
};
use tokio::sync::RwLock;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid; got {other:?}"),
    }
}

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

#[tokio::test(flavor = "multi_thread")]
async fn many_solids_in_one_boolean_replay() {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let mut live = BRepModel::new();
    live.attach_recorder(Some(Arc::new(TimelineRecorder::new(
        timeline.clone(),
        Author::System,
        BranchId::main(),
    )) as Arc<dyn OperationRecorder>));

    // Two blocks joined into a bar by one call, three holes cut by another,
    // the drilled bar then moved: nine events.
    let a = solid(
        TopologyBuilder::new(&mut live)
            .create_box_3d(10.0, 10.0, 4.0)
            .unwrap(),
    );
    let b = solid(
        TopologyBuilder::new(&mut live)
            .create_box_3d(10.0, 10.0, 4.0)
            .unwrap(),
    );
    let along = Matrix4::from_translation(&Vector3::new(10.0, 0.0, 0.0));
    transform_solid(&mut live, b, along, TransformOptions::default()).unwrap();
    let bar = union_all(&mut live, &[a, b], BooleanOptions::default()).unwrap();
    let drills: Vec<SolidId> = [0.0, 5.0, 10.0]
        .iter()
        .map(|&x| {
            solid(
                TopologyBuilder::new(&mut live)
                    .create_cylinder_3d(Point3::new(x, 0.0, -3.0), Vector3::Z, 1.0, 6.0)
                    .unwrap(),
            )
        })
        .collect();
    let part = difference_all(&mut live, bar, &drills, BooleanOptions::default()).unwrap();
    transform_solid(&mut live, part, along, TransformOptions::default()).unwrap();
    let want = 800.0 - 12.0 * std::f64::consts::PI;
    let got = live.mass_properties_for(part).unwrap().volume;
    assert!((got - want).abs() < 1e-9 * want, "live {got}, want {want}");

    let events = events(&timeline, 9).await;
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.operation {
            Operation::Generic { command_type, .. } => Some(command_type.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds.iter().filter(|k| k.starts_with("boolean")).count(),
        2,
        "{kinds:?}"
    );

    let mut rebuilt = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut rebuilt, &events);
    assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
    let ids: Vec<SolidId> = rebuilt.solids.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 1, "one part: {ids:?}");
    let p = rebuilt.mass_properties_for(ids[0]).unwrap();
    assert!(
        (p.volume - want).abs() < 1e-9 * want,
        "rebuilt {}",
        p.volume
    );
    let x = p.center_of_mass[0];
    let live_x = live.mass_properties_for(part).unwrap().center_of_mass[0];
    assert!(
        (x - live_x).abs() < 1e-9,
        "rebuilt at {x}, live at {live_x}"
    );
}
