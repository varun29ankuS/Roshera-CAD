// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A scaled loft and a sweep along a path are rebuilt from their records, and
//! a record that is not whole is refused.

mod support;

use geometry_engine::operations::path_sweep::{path_sweep, PathSpline, PathSweep};
use geometry_engine::operations::scaled_loft::{scaled_loft, Outline, ScaledLoft};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use support::{params_of, record, replayed};
use timeline_engine::rebuild_model_from_events;

fn outline() -> Outline {
    Outline {
        origin: [1.0, 2.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        outer: vec![ProfileEdge::Circle {
            center: [0.0, 0.0],
            radius: 2.0,
        }],
        holes: Vec::new(),
    }
}

fn lofted(m: &mut BRepModel) -> SolidId {
    let loft = ScaledLoft {
        outline: outline(),
        height: 9.0,
        scale: 0.6,
        about: [3.0, 1.0],
    };
    scaled_loft(m, &loft, &Default::default()).unwrap()
}

fn swept(m: &mut BRepModel) -> SolidId {
    let sweep = PathSweep {
        outline: outline(),
        path: PathSpline {
            degree: 3,
            control_points: vec![
                [1.0, 2.0, 0.0],
                [1.0, 2.0, 5.0],
                [3.0, 3.0, 10.0],
                [7.0, 4.0, 12.0],
            ],
            weights: None,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        },
        twist: 0.3,
    };
    path_sweep(m, &sweep, &Default::default()).unwrap().solid
}

async fn replays(kind: &'static str, make: fn(&mut BRepModel) -> SolidId, part: &str) {
    let (mut events, live) = record(kind, make).await;
    assert_eq!(events.len(), 1, "one step");
    let again = replayed(&events).unwrap();
    assert!((again - live).abs() < 1e-12 * live, "{again}, made {live}");

    let p = params_of(&mut events, kind).unwrap();
    assert!(p.as_object_mut().unwrap().remove(part).is_some());
    let mut m = BRepModel::new();
    assert_eq!(rebuild_model_from_events(&mut m, &events).events_skipped, 1);
    assert_eq!(m.solids.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scaled_loft_replays() {
    replays("scaled_loft", lofted, "scale").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_sweep_a_path_replays() {
    replays("path_sweep", swept, "path").await;
}
