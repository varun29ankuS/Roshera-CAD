// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A round that rides a rim is one step of the history, and comes back from it
//! the same, every face and edge by the same name. One recorded before there
//! were such rounds has no `ride_rims`, and is refused as it was then.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{
    fillet_edges, FilletOptions, FilletType, PropagationMode,
};
use geometry_engine::operations::recorder::OperationRecorder;
use geometry_engine::operations::section_round::Section;
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use timeline_engine::{
    rebuild_model_from_events, Author, BranchId, Operation, Timeline, TimelineConfig,
    TimelineEvent, TimelineRecorder,
};
use tokio::sync::RwLock;

async fn recorded(timeline: &Arc<RwLock<Timeline>>, expected: usize) -> Vec<TimelineEvent> {
    let read = || async {
        let t = timeline.read().await;
        t.get_branch_events(&BranchId::main(), None, None)
            .unwrap_or_default()
    };
    for _ in 0..400 {
        if read().await.len() >= expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Anything more than was asked for would be a step of a step.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut events = read().await;
    events.sort_by_key(|e| e.sequence_number);
    events
}

fn block(m: &mut BRepModel, size: [f64; 3], to: Vector3) -> u32 {
    let made = TopologyBuilder::new(m).create_box_3d(size[0], size[1], size[2]);
    let GeometryId::Solid(s) = made.unwrap() else {
        panic!("a solid")
    };
    let way = to.normalize().unwrap();
    translate(m, vec![s], way, to.magnitude(), TransformOptions::default()).unwrap();
    s
}

/// The names of the faces, and of the edges: one along a round has none.
fn names(m: &BRepModel) -> (BTreeSet<u128>, BTreeSet<Option<u128>>) {
    let (id, _) = m.solids.iter().next().expect("a part");
    let mut out = (BTreeSet::new(), BTreeSet::new());
    for sh in m.solids.get(id).unwrap().all_shells() {
        for &f in &m.shells.get(sh).unwrap().faces {
            out.0.insert(m.face_pid(f).expect("a name").as_u128());
            for l in m.faces.get(f).unwrap().all_loops() {
                for &e in &m.loops.get(l).unwrap().edges {
                    out.1.insert(m.edge_pid(e).map(|p| p.as_u128()));
                }
            }
        }
    }
    out
}

/// The edge at the foot of the wall, `x` in from the ledge's front.
fn foot(m: &BRepModel, x: f64) -> EdgeId {
    let found: Vec<EdgeId> = m
        .edges
        .iter()
        .filter(|(_, e)| {
            [0.0, 1.0].iter().all(|&t| {
                let p = e.evaluate(t, &m.curves).unwrap();
                (p.x - x).abs() < 1e-6 && (p.z - 4.0).abs() < 1e-9
            })
        })
        .map(|(id, _)| id)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_that_rides_a_rim_is_one_step_and_replays_the_same() {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
        Arc::clone(&timeline),
        Author::System,
        BranchId::main(),
    ));
    let mut m = BRepModel::new();
    m.attach_recorder(Some(recorder));
    let a = block(&mut m, [10.0, 30.0, 4.0], Vector3::new(5.0, 15.0, 2.0));
    let b = block(&mut m, [4.0, 20.0, 6.0], Vector3::new(3.2, 15.0, 7.0));
    let s = boolean_operation(&mut m, a, b, BooleanOp::Union, BooleanOptions::default()).unwrap();
    let steps = recorded(&timeline, 5).await.len();

    let ask = |r: f64| FilletOptions {
        fillet_type: FilletType::Constant(r),
        ..FilletOptions::default()
    };
    // Too big for the ledge's rim to hold: refused, and the next is recorded.
    let e = foot(&m, 1.2);
    fillet_edges(&mut m, s, vec![e], ask(40.0)).unwrap_err();
    fillet_edges(&mut m, s, vec![e], ask(2.0)).unwrap();
    // And so is what comes after.
    let far = m
        .edges
        .iter()
        .find(|(_, e)| {
            [0.0, 1.0].iter().all(|&t| {
                let p = e.evaluate(t, &m.curves).unwrap();
                (p.x - 10.0).abs() < 1e-9 && p.y.abs() < 1e-9
            })
        })
        .map(|(id, _)| id)
        .unwrap();
    fillet_edges(&mut m, s, vec![far], ask(1.0)).unwrap();

    let events = recorded(&timeline, steps + 2).await;
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match &e.operation {
            Operation::Generic { command_type, .. } => command_type.as_str(),
            _ => "other",
        })
        .collect();
    assert_eq!(kinds.len(), steps + 2, "{kinds:?}");
    assert!(kinds[steps..].iter().all(|k| k.ends_with("fillet_edges")));

    let mut again = BRepModel::new();
    let told = rebuild_model_from_events(&mut again, &events);
    assert_eq!(told.events_skipped, 0, "{told:?}");
    assert_eq!(names(&m), names(&again));
    let (live, back) = (
        m.calculate_solid_volume(s).unwrap(),
        again.calculate_solid_volume(s).unwrap(),
    );
    assert!((live - back).abs() < 1e-9, "{live} {back}");

    let mut old = events.clone();
    let Operation::Generic { parameters, .. } = &mut old[steps].operation else {
        panic!("a recorded fillet")
    };
    let inner = parameters
        .get_mut("params")
        .unwrap()
        .as_object_mut()
        .unwrap();
    assert_eq!(inner.remove("ride_rims"), Some(serde_json::json!(true)));
    let told = rebuild_model_from_events(&mut BRepModel::new(), &old[..=steps]);
    assert_eq!(told.events_skipped, 1, "{told:?}");
}

/// The edges of `s` every point of which is `on`.
fn edges_on(m: &BRepModel, s: u32, on: impl Fn(Vector3) -> bool) -> Vec<EdgeId> {
    let mut found = BTreeSet::new();
    for sh in m.solids.get(s).unwrap().all_shells() {
        for &f in &m.shells.get(sh).unwrap().faces {
            for l in m.faces.get(f).unwrap().all_loops() {
                found.extend(m.loops.get(l).unwrap().edges.iter().copied());
            }
        }
    }
    let whole = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..5).all(|i| {
            let p = e.evaluate(f64::from(i) / 4.0, &m.curves).unwrap();
            on(Vector3::new(p.x, p.y, p.z))
        })
    };
    found.into_iter().filter(whole).collect()
}

/// An eave round a house with rounded corners, over the round its rim has already:
/// eight edges in one call from one of them, and one step of the history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_all_along_a_chain_is_one_step_and_replays_the_same() {
    let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
    let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
        Arc::clone(&timeline),
        Author::System,
        BranchId::main(),
    ));
    let mut m = BRepModel::new();
    m.attach_recorder(Some(recorder));
    let ask = |r: f64, propagation| FilletOptions {
        fillet_type: FilletType::Constant(r),
        propagation,
        ..FilletOptions::default()
    };
    // Half the house, its corners' radius, and how far the slab stands out.
    let (half, corner, gap) = ([9.0, 7.0], 1.2, 1.0);
    let house = block(&mut m, [18.0, 14.0, 5.0], Vector3::new(0.0, 0.0, 2.5));
    let slab = block(&mut m, [20.0, 16.0, 2.0], Vector3::new(0.0, 0.0, 5.0));
    let options = BooleanOptions::default();
    let s = boolean_operation(&mut m, house, slab, BooleanOp::Union, options).unwrap();
    for grow in [0.0, gap] {
        let upright = |p: Vector3| {
            (p.x.abs() - half[0] - grow).abs() < 1e-9 && (p.y.abs() - half[1] - grow).abs() < 1e-9
        };
        let edges = edges_on(&m, s, upright);
        assert_eq!(edges.len(), 4);
        let round = ask(corner + grow, PropagationMode::None);
        fillet_edges(&mut m, s, edges, round).unwrap();
    }
    let steps = 7;
    assert_eq!(recorded(&timeline, steps).await.len(), steps);

    for (grow, r) in [(gap, 0.6), (0.0, 1.0)] {
        let round = |p: Vector3| {
            let aside = |v: f64, half: f64| (v.abs() - half + corner).max(0.0);
            let off = aside(p.x, half[0]).hypot(aside(p.y, half[1])) - corner;
            (p.z - 4.0).abs() < 1e-7 && (off - grow).abs() < 1e-7
        };
        let edges = edges_on(&m, s, round);
        assert_eq!(edges.len(), 8);
        let one = ask(r, PropagationMode::Tangent);
        let made = fillet_edges(&mut m, s, vec![edges[0]], one).unwrap();
        assert_eq!(made.len(), 8);
    }

    let events = recorded(&timeline, steps + 2).await;
    assert_eq!(events.len(), steps + 2);
    let mut again = BRepModel::new();
    let told = rebuild_model_from_events(&mut again, &events);
    assert_eq!(told.events_skipped, 0, "{told:?}");
    assert_eq!(names(&m), names(&again));
    let live = m.calculate_solid_volume(s).unwrap();
    let back = again.calculate_solid_volume(s).unwrap();
    assert!((live - back).abs() < 1e-9 * live, "{live} {back}");
}

/// The rim of a square pocket with sharp corners: two rounds of two sizes that run on
/// past them, a chamfer all round that is mitred at each, or one of a single edge that
/// is cut back unevenly on its two faces.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blends_that_run_on_past_a_corner_are_one_step_and_replay_the_same() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Sort {
        Rounds,
        Bevels,
        Uneven,
    }
    for sort in [Sort::Rounds, Sort::Bevels, Sort::Uneven] {
        let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
        let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
            Arc::clone(&timeline),
            Author::System,
            BranchId::main(),
        ));
        let mut m = BRepModel::new();
        m.attach_recorder(Some(recorder));
        let part = block(&mut m, [20.0, 20.0, 10.0], Vector3::new(0.0, 0.0, 5.0));
        let hole = block(&mut m, [10.0, 10.0, 6.0], Vector3::new(0.0, 0.0, 9.0));
        let op = BooleanOp::Difference;
        let s = boolean_operation(&mut m, part, hole, op, BooleanOptions::default()).unwrap();
        let steps = recorded(&timeline, 5).await.len();

        let side = |m: &BRepModel, x: f64, y: f64| {
            let on = |p: Vector3| {
                let off = if x == 0.0 { p.y - y } else { p.x - x };
                (p.z - 10.0).abs() < 1e-9 && off.abs() < 1e-9
            };
            let found = edges_on(m, s, on);
            assert_eq!(found.len(), 1);
            found[0]
        };
        let (left, right) = (side(&m, -5.0, 0.0), side(&m, 5.0, 0.0));
        if sort != Sort::Rounds {
            let (all, chamfer_type) = if sort == Sort::Bevels {
                let all = vec![left, side(&m, 0.0, -5.0), right, side(&m, 0.0, 5.0)];
                (all, ChamferType::EqualDistance(0.8))
            } else {
                (vec![left], ChamferType::TwoDistances(0.8, 0.5))
            };
            let asked = ChamferOptions {
                chamfer_type,
                ..Default::default()
            };
            chamfer_edges(&mut m, s, all, asked).unwrap();
        } else {
            let edges = vec![left, right];
            let radii = edges.iter().copied().zip([0.7, 1.1]).collect();
            let asked = FilletOptions {
                fillet_type: FilletType::PerEdgeConstant(radii),
                propagation: PropagationMode::None,
                ..FilletOptions::default()
            };
            fillet_edges(&mut m, s, edges, asked).unwrap();
        }

        let events = recorded(&timeline, steps + 1).await;
        assert_eq!(events.len(), steps + 1, "{sort:?}");
        let mut again = BRepModel::new();
        let told = rebuild_model_from_events(&mut again, &events);
        assert_eq!(told.events_skipped, 0, "{sort:?}: {told:?}");
        assert_eq!(names(&m), names(&again));
        let live = m.calculate_solid_volume(s).unwrap();
        let back = again.calculate_solid_volume(s).unwrap();
        assert!((live - back).abs() < 1e-9 * live, "{live} {back}");
    }
}

/// The mouths of a hole square through a round bar, where neither face is turned about
/// the other's axis: both rounded in one step, or one bevelled, evenly or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blends_rolled_round_any_two_faces_are_one_step_and_replay_the_same() {
    const BAR: f64 = 6.0;
    const HOLE: f64 = 2.0;
    let conic = Section::Conic { rho: 0.6 };
    for (distances, section) in [
        (None, Section::Circular),
        (None, conic),
        (Some((0.5, 0.5)), Section::Circular),
        (Some((0.6, 0.4)), Section::Circular),
    ] {
        let timeline = Arc::new(RwLock::new(Timeline::new(TimelineConfig::default())));
        let recorder: Arc<dyn OperationRecorder> = Arc::new(TimelineRecorder::new(
            Arc::clone(&timeline),
            Author::System,
            BranchId::main(),
        ));
        let mut m = BRepModel::new();
        m.attach_recorder(Some(recorder));
        let rod = |m: &mut BRepModel, way: Vector3, radius: f64, long: f64| {
            let from = Vector3::ZERO - way * (0.5 * long);
            let made = TopologyBuilder::new(m).create_cylinder_3d(from, way, radius, long);
            let GeometryId::Solid(s) = made.unwrap() else {
                panic!("a solid")
            };
            s
        };
        let bar = rod(&mut m, Vector3::X, BAR, 30.0);
        let hole = rod(&mut m, Vector3::Z, HOLE, 20.0);
        let op = BooleanOp::Difference;
        let s = boolean_operation(&mut m, bar, hole, op, BooleanOptions::default()).unwrap();
        let steps = recorded(&timeline, 3).await.len();

        let on_both = |p: Vector3| {
            (p.x.hypot(p.y) - HOLE).abs() < 1e-6 && (p.y.hypot(p.z) - BAR).abs() < 1e-6
        };
        // Each mouth is of as many edges as the cut leaves it in.
        let mouths = edges_on(&m, s, on_both);
        let upper = edges_on(&m, s, |p| p.z > 0.0 && on_both(p));
        assert!(!upper.is_empty() && 2 * upper.len() == mouths.len());
        if let Some((d1, d2)) = distances {
            let asked = ChamferOptions {
                chamfer_type: ChamferType::TwoDistances(d1, d2),
                ..Default::default()
            };
            chamfer_edges(&mut m, s, upper, asked).unwrap();
        } else {
            let asked = FilletOptions {
                fillet_type: FilletType::Constant(0.5),
                section,
                reach: (section != Section::Circular).then_some(0.5),
                ..FilletOptions::default()
            };
            fillet_edges(&mut m, s, mouths, asked).unwrap();
        }

        let events = recorded(&timeline, steps + 1).await;
        assert_eq!(events.len(), steps + 1, "{distances:?}");
        let mut again = BRepModel::new();
        let told = rebuild_model_from_events(&mut again, &events);
        assert_eq!(told.events_skipped, 0, "{distances:?}: {told:?}");
        assert_eq!(names(&m), names(&again));
        let live = m.calculate_solid_volume(s).unwrap();
        let back = again.calculate_solid_volume(s).unwrap();
        assert!((live - back).abs() < 1e-9 * live, "{live} {back}");
    }
}
