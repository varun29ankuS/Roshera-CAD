// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Every shape a fillet or a chamfer can be asked for is in its event, and the
//! event builds it again: the same volume, and every face under the same id.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::operations::section_round::Section;
use geometry_engine::operations::strip_round::{rails_between, Bridge};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Timeline, TimelineConfig, TimelineRecorder,
};
use tokio::sync::RwLock;

const SIZE: [f64; 3] = [40.0, 30.0, 20.0];

/// Builds a box with `blend` on it, replays its `steps` events, and compares the two.
async fn replayed(name: &str, steps: usize, blend: impl Fn(&mut BRepModel, SolidId)) {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
        Arc::clone(&timeline),
        Author::System,
        BranchId::main(),
    ));
    let mut m = BRepModel::new();
    let _ = m.attach_recorder(Some(recorder));
    let solid = match TopologyBuilder::new(&mut m)
        .create_box_3d(SIZE[0], SIZE[1], SIZE[2])
        .expect("box")
    {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    let plain = m.calculate_solid_volume(solid).expect("volume");
    blend(&mut m, solid);
    let built = m.calculate_solid_volume(solid).expect("volume");
    assert!(built < plain - 1e-3, "{name} took nothing away");
    let mut events = Vec::new();
    for _ in 0..400 {
        events = timeline
            .read()
            .await
            .get_branch_events(&BranchId::main(), None, None)
            .unwrap_or_default();
        if events.len() >= steps {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    events.sort_by_key(|e| e.sequence_number);
    let mut again = BRepModel::new();
    let outcome = rebuild_model_from_events(&mut again, &events);
    assert_eq!(
        (outcome.events_applied, outcome.events_skipped),
        (steps, 0),
        "{name}: {:?}",
        outcome.first_failure
    );
    let twin = again.solids.iter().map(|(id, _)| id).next().expect("solid");
    let volume = again.calculate_solid_volume(twin).expect("volume");
    assert!(
        (volume - built).abs() < 1e-9 * built,
        "{name}: {volume} vs {built}"
    );
    let ids = |m: &BRepModel, solid: SolidId| -> BTreeSet<String> {
        let shell = m.solids.get(solid).expect("solid").outer_shell;
        let faces = &m.shells.get(shell).expect("shell").faces;
        let ids: BTreeSet<String> = faces
            .iter()
            .map(|&f| format!("{:?}", m.face_pid(f).expect("a face without an id")))
            .collect();
        assert_eq!(ids.len(), faces.len(), "{name}: two faces share an id");
        ids
    };
    let (was, is) = (ids(&m, solid), ids(&again, twin));
    assert_eq!(was, is, "{name}: the faces came back under other ids");
}

fn ends(m: &BRepModel, e: EdgeId) -> Option<[[f64; 3]; 2]> {
    let e = m.edges.get(e)?;
    Some([
        m.vertices.get(e.start_vertex)?.position,
        m.vertices.get(e.end_vertex)?.position,
    ])
}

/// The three edges at the corner where every coordinate is largest, along x, y, z.
fn corner(m: &BRepModel) -> [EdgeId; 3] {
    let far = m
        .vertices
        .iter()
        .map(|(_, v)| v.position)
        .max_by(|a, b| (a[0] + a[1] + a[2]).total_cmp(&(b[0] + b[1] + b[2])))
        .expect("corner");
    std::array::from_fn(|axis| {
        m.edges
            .iter()
            .map(|(id, _)| id)
            .find(|&e| {
                ends(m, e).is_some_and(|ends| {
                    ends.contains(&far) && (ends[0][axis] - ends[1][axis]).abs() > 1.0
                })
            })
            .expect("edge")
    })
}

fn around(radius: f64) -> FilletOptions {
    FilletOptions {
        fillet_type: FilletType::Constant(radius),
        radius,
        propagation: PropagationMode::None,
        ..FilletOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_section_and_a_reach_replay() {
    let g2 = |center_radius| Section::CurvatureContinuous { center_radius };
    for (name, section, reach) in [
        ("conic", Section::Conic { rho: 0.6 }, None),
        (
            "conic by its reach",
            Section::Conic { rho: 0.35 },
            Some(3.0),
        ),
        ("g2", g2(None), None),
        ("g2 by its middle", g2(Some(2.5)), Some(4.0)),
        ("circle by its reach", Section::Circular, Some(3.0)),
    ] {
        replayed(name, 2, |m, solid| {
            let edge = corner(m)[2];
            let options = FilletOptions {
                section,
                reach,
                ..around(4.0)
            };
            fillet_edges(m, solid, vec![edge], options).expect(name);
        })
        .await;
    }
}

/// The faces at the largest x, at the largest y between, and at the smallest x.
fn rib(m: &BRepModel) -> [FaceId; 3] {
    let mid = |f: FaceId| -> [f64; 3] {
        let face = m.faces.get(f).expect("face");
        let ring = m.loops.get(face.outer_loop).expect("loop");
        let mut sum = [0.0; 3];
        for &e in &ring.edges {
            let [a, b] = ends(m, e).expect("ends");
            for i in 0..3 {
                sum[i] += (a[i] + b[i]) / (2.0 * ring.edges.len() as f64);
            }
        }
        sum
    };
    let most = |of: &dyn Fn([f64; 3]) -> f64| {
        m.faces
            .iter()
            .map(|(f, _)| f)
            .max_by(|&a, &b| of(mid(a)).total_cmp(&of(mid(b))))
            .expect("face")
    };
    [most(&|p| p[0]), most(&|p| p[1]), most(&|p| -p[0])]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_over_a_face_replays() {
    replayed("full round", 2, |m, solid| {
        let edges = rails_between(m, solid, &rib(m)).expect("rails");
        let options = FilletOptions {
            bridge: Bridge::Full,
            ..around(1.0)
        };
        fillet_edges(m, solid, edges.to_vec(), options).expect("full round");
    })
    .await;
    replayed("between faces across a chamfer", 3, |m, solid| {
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(3.0),
            distance1: 3.0,
            distance2: 3.0,
            ..ChamferOptions::default()
        };
        chamfer_edges(m, solid, vec![corner(m)[2]], options).expect("chamfer");
        let [right, back, _] = rib(m);
        let edges = rails_between(m, solid, &[right, back]).expect("rails");
        let options = FilletOptions {
            bridge: Bridge::Ball,
            ..around(6.0)
        };
        fillet_edges(m, solid, edges.to_vec(), options).expect("ball");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_set_back_corner_replays() {
    for section in [
        Section::Circular,
        Section::CurvatureContinuous {
            center_radius: None,
        },
    ] {
        replayed("set-back corner", 2, |m, solid| {
            let options = FilletOptions {
                section,
                setback: Some(4.5),
                ..around(1.5)
            };
            fillet_edges(m, solid, corner(m).to_vec(), options).expect("corner");
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_distance_for_each_edge_replays() {
    replayed("three distances", 2, |m, solid| {
        let own = corner(m).into_iter().zip([2.0, 2.5, 3.0]).collect();
        let options = ChamferOptions {
            chamfer_type: ChamferType::PerEdge(own),
            distance1: 3.0,
            distance2: 3.0,
            ..ChamferOptions::default()
        };
        chamfer_edges(m, solid, corner(m).to_vec(), options).expect("corner");
    })
    .await;
}
