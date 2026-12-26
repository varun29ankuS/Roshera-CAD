//! A blend made on a recorded model, its events, and what replaying them makes.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use geometry_engine::math::Vector3;
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::mould::mould_operation;
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Operation, Timeline, TimelineConfig,
    TimelineEvent, TimelineRecorder,
};
use tokio::sync::RwLock;

pub fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let GeometryId::Solid(s) = TopologyBuilder::new(m)
        .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    for (i, d) in [Vector3::X, Vector3::Y, Vector3::Z].into_iter().enumerate() {
        let c = 0.5 * (hi[i] + lo[i]);
        if c != 0.0 {
            translate(m, vec![s], d, c, TransformOptions::default()).unwrap();
        }
    }
    s
}

/// The straight edges of a box running along x.
pub fn along_x(m: &BRepModel) -> Vec<EdgeId> {
    let at = |v: u32| m.vertices.get(v).unwrap().position;
    let mut out: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| (at(e.start_vertex)[0] - at(e.end_vertex)[0]).abs() > 1.0)
        .map(|(id, _)| id)
        .collect();
    out.sort_unstable();
    out
}

/// Runs `make` on a recorded model; the events, and the volume of what it made.
pub async fn record(
    command: &str,
    make: impl FnOnce(&mut BRepModel) -> SolidId,
) -> (Vec<TimelineEvent>, f64) {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
        Arc::clone(&timeline),
        Author::System,
        BranchId::main(),
    ));
    let mut m = BRepModel::new();
    let _ = m.attach_recorder(Some(Arc::clone(&recorder)));
    let s = make(&mut m);
    let volume = m.calculate_solid_volume(s).unwrap();
    let _ = m.attach_recorder(None);
    drop(recorder);

    // Recording runs behind the calls: wait until nothing more arrives.
    let mut events: Vec<TimelineEvent> = Vec::new();
    let mut still = 0;
    for _ in 0..400 {
        let now = timeline
            .read()
            .await
            .get_branch_events(&BranchId::main(), None, None)
            .unwrap_or_default();
        still = if now.len() == events.len() {
            still + 1
        } else {
            0
        };
        events = now;
        if still > 20 && params_of(&mut events, command).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    events.sort_by_key(|e| e.sequence_number);
    (events, volume)
}

/// The parameters of the step made by `command`.
pub fn params_of<'a>(
    events: &'a mut [TimelineEvent],
    command: &str,
) -> Option<&'a mut serde_json::Value> {
    events.iter_mut().find_map(|e| match &mut e.operation {
        Operation::Generic {
            command_type,
            parameters,
        } if command_type == command => {
            if parameters.get("params").is_some() {
                parameters.get_mut("params")
            } else {
                Some(parameters)
            }
        }
        _ => None,
    })
}

pub fn volume_of(m: &mut BRepModel) -> f64 {
    let s = m.solids.iter().map(|(id, _)| id).max().unwrap();
    m.calculate_solid_volume(s).unwrap()
}

/// `events` with the size `key` of the step made by `command` set to `value`.
pub fn edited(
    events: &[TimelineEvent],
    command: &str,
    key: &str,
    value: f64,
) -> Vec<TimelineEvent> {
    let mut out = events.to_vec();
    let at = out
        .iter()
        .find(|e| {
            matches!(&e.operation, Operation::Generic { command_type, .. }
                if command_type == command)
        })
        .unwrap()
        .clone();
    let last = out.iter().map(|e| e.sequence_number).max().unwrap();
    out.push(TimelineEvent {
        id: timeline_engine::EventId::new(),
        sequence_number: last + 1,
        operation: mould_operation(at.sequence_number, Some(at.id.0), key, value),
        inputs: Default::default(),
        outputs: Default::default(),
        ..at
    });
    out
}

/// What replaying `events` leaves: the volume, or the first refusal.
pub fn replayed(events: &[TimelineEvent]) -> Result<f64, String> {
    replayed_into(&mut BRepModel::new(), events)
}

/// The same, on a model that may already hold something.
pub fn replayed_into(m: &mut BRepModel, events: &[TimelineEvent]) -> Result<f64, String> {
    let outcome = rebuild_model_from_events(m, events);
    match outcome.first_failure {
        Some(f) => Err(f.error),
        None => Ok(volume_of(m)),
    }
}
