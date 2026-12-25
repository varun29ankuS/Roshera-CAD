// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A recorded revolve of a spheroid, a paraboloid, a hyperboloid, a lemon or
//! an apple replays to the solid the live model has, and is cut alike: the
//! same faces, volume and area to the last bit.

use std::sync::Arc;
use std::time::Duration;

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation};
use geometry_engine::operations::revolve::{axis_frame, revolve_profile_regions_strict};
use geometry_engine::operations::{transform_solid, BooleanOp, BooleanOptions, TransformOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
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

fn conic(a: [f64; 2], apex: [f64; 2], b: [f64; 2], w: f64) -> ProfileEdge {
    ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![a, apex, b],
        weights: Some(vec![1.0, w, 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    }
}

fn profiles() -> Vec<(&'static str, Vec<ProfileEdge>)> {
    let line = |start, end| ProfileEdge::Line { start, end };
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let r = 2.0 * (1.0_f64 + 16.0 / 9.0).sqrt();
    let spindle = |side: f64| {
        let tip = 4.0_f64.atan2(-3.0 * side);
        vec![
            ProfileEdge::Arc {
                center: [3.0 * side, 0.0],
                radius: 5.0,
                start_angle: -tip,
                end_angle: tip,
                ccw: true,
            },
            line([0.0, 4.0], [0.0, -4.0]),
        ]
    };
    vec![
        (
            "spheroid",
            vec![
                conic([0.0, -3.0], [6.0, -3.0], [6.0, 0.0], w),
                conic([6.0, 0.0], [6.0, 3.0], [0.0, 3.0], w),
                line([0.0, 3.0], [0.0, -3.0]),
            ],
        ),
        (
            "paraboloid",
            vec![
                conic([0.0, 0.0], [4.0, 0.0], [8.0, 8.0], 1.0),
                line([8.0, 8.0], [0.0, 8.0]),
                line([0.0, 8.0], [0.0, 0.0]),
            ],
        ),
        (
            "hyperboloid",
            vec![
                line([0.0, -4.0], [r, -4.0]),
                conic([r, -4.0], [4.0 / r, 0.0], [r, 4.0], r / 2.0),
                line([r, 4.0], [0.0, 4.0]),
                line([0.0, 4.0], [0.0, -4.0]),
            ],
        ),
        ("lemon", spindle(-1.0)),
        ("apple", spindle(1.0)),
    ]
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

#[tokio::test(flavor = "multi_thread")]
async fn a_turned_conic_replays_to_itself() {
    for (name, edges) in profiles() {
        let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
        let mut live = BRepModel::new();
        // As the revolve endpoint does: the solid is built unrecorded, then
        // recorded once, by its own profile.
        let axis = [0.3, -0.7, 0.5];
        let (up, out, _) = axis_frame(Vector3::new(axis[0], axis[1], axis[2])).unwrap();
        let region = ProfileRegion {
            outer: ProfileLoop::Edges(edges.clone()),
            holes: Vec::new(),
        };
        let turned = revolve_profile_regions_strict(
            &mut live,
            Point3::new(1.0, 2.0, 3.0),
            out,
            up,
            &[region],
            [0.0, 0.0],
            [0.0, 1.0],
            std::f64::consts::TAU,
            48,
            Tolerance::default(),
        )
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        live.attach_recorder(Some(Arc::new(TimelineRecorder::new(
            timeline.clone(),
            Author::System,
            BranchId::main(),
        )) as Arc<dyn OperationRecorder>));
        live.record_operation(
            RecordedOperation::new("revolve_typed")
                .with_parameters(serde_json::json!({
                    "profile_segments": edges,
                    "axis_origin": [1.0, 2.0, 3.0],
                    "axis_direction": axis,
                    "angle_deg": 360.0,
                    "segments": 48,
                }))
                .with_output_solids([u64::from(turned)]),
        );

        let events = events(&timeline, 1).await;
        let mut again = BRepModel::new();
        let outcome = rebuild_model_from_events(&mut again, &events);
        assert_eq!(
            outcome.events_skipped, 0,
            "{name}: {:?}",
            outcome.first_failure
        );
        assert_eq!(read(&mut again), read(&mut live), "{name}");
        // And both are cut alike. (The cut itself is not replayed here: a
        // recorded boolean is replayed by the kernel's default one.)
        live.attach_recorder(None);
        for m in [&mut live, &mut again] {
            let GeometryId::Solid(block) = TopologyBuilder::new(m)
                .create_box_3d(40.0, 40.0, 40.0)
                .unwrap()
            else {
                panic!("a block");
            };
            // Square to the axis, from a little past the middle up.
            let tilt = Matrix4::from_axis_angle(
                &Vector3::Z.cross(&up).normalize().unwrap(),
                up.dot(&Vector3::Z).acos(),
            )
            .unwrap();
            let shift = Vector3::new(1.0, 2.0, 3.0) + up * 21.0;
            let pose = Matrix4::from_translation(&shift) * tilt;
            transform_solid(m, block, pose, TransformOptions::default()).unwrap();
            let turned = m.solids.iter().map(|(id, _)| id).find(|&id| id != block);
            let turned = turned.expect("the turned solid");
            boolean_general::boolean(
                m,
                turned,
                block,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        assert_eq!(read(&mut again), read(&mut live), "{name}, cut");
    }
}
