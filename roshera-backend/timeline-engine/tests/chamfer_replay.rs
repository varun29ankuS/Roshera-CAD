// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A chamfer replays as it was made: its sort, its sizes, and which face each
//! distance is measured on.

mod support;

use std::f64::consts::PI;

use geometry_engine::operations::chamfer::{
    chamfer_edges, ChamferOptions, ChamferType, PropagationMode,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use support::{along_x, edited, params_of, record, replayed, replayed_into, volume_of};
use timeline_engine::TimelineEvent;

const CHAMFER: &str = "chamfer_edges";

/// The box of side 10 about the origin, its edge at +y +z chamfered.
async fn on_a_box(sort: ChamferType) -> (Vec<TimelineEvent>, f64) {
    record(CHAMFER, |m| {
        let GeometryId::Solid(s) = TopologyBuilder::new(m)
            .create_box_3d(10.0, 10.0, 10.0)
            .unwrap()
        else {
            panic!("a box is a solid")
        };
        let options = ChamferOptions {
            chamfer_type: sort,
            ..ChamferOptions::default()
        };
        chamfer_edges(m, s, vec![top_edge(m)], options).unwrap();
        s
    })
    .await
}

fn top_edge(m: &BRepModel) -> EdgeId {
    *along_x(m)
        .iter()
        .find(|&&e| {
            let v = m.edges.get(e).unwrap().start_vertex;
            let p = m.vertices.get(v).unwrap().position;
            p[1] > 0.0 && p[2] > 0.0
        })
        .unwrap()
}

/// How far the chamfer at +y +z cuts back along the top (y) and along the side
/// (z), read off its corners, in a box `y` by `z`.
fn cut_back(m: &BRepModel, y: f64, z: f64) -> (f64, f64) {
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let inside = |a: f64, h: f64| a.abs() < 0.5 * h - 1e-9;
    let (mut on_top, mut on_side) = (Vec::new(), Vec::new());
    for p in m.vertices.iter().map(|(_, v)| v.position) {
        if near(p[2], 0.5 * z) && inside(p[1], y) {
            on_top.push(0.5 * y - p[1]);
        }
        if near(p[1], 0.5 * y) && inside(p[2], z) {
            on_side.push(0.5 * z - p[2]);
        }
    }
    assert!(on_top.len() == 2 && on_side.len() == 2);
    assert!(near(on_top[0], on_top[1]) && near(on_side[0], on_side[1]));
    (on_top[0], on_side[0])
}

/// The live model a recorded call left, by making the call again.
fn made(sort: ChamferType) -> (f64, (f64, f64)) {
    let mut m = BRepModel::new();
    let GeometryId::Solid(s) = TopologyBuilder::new(&mut m)
        .create_box_3d(10.0, 10.0, 10.0)
        .unwrap()
    else {
        panic!("a box is a solid")
    };
    let e = top_edge(&m);
    let options = ChamferOptions {
        chamfer_type: sort,
        ..ChamferOptions::default()
    };
    chamfer_edges(&mut m, s, vec![e], options).unwrap();
    assert!(m.certify_solid(s).is_sound());
    let v = m.calculate_solid_volume(s).unwrap();
    (v, cut_back(&m, 10.0, 10.0))
}

/// Every sort there is, with what it cuts off along each face of a box edge
/// ten long: an angle alone takes a tenth of the edge as its first distance.
fn every_sort() -> Vec<(ChamferType, f64, f64)> {
    let steep = 2.0_f64.atan();
    vec![
        (ChamferType::EqualDistance(2.0), 2.0, 2.0),
        (ChamferType::TwoDistances(1.0, 2.0), 1.0, 2.0),
        (ChamferType::TwoDistances(2.0, 1.0), 2.0, 1.0),
        (ChamferType::DistanceAngle(1.5, steep), 1.5, 3.0),
        (ChamferType::Angle(steep), 1.0, 2.0),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_sort_replays_as_it_was_made() {
    for (sort, a, b) in every_sort() {
        let (v, live) = made(sort.clone());
        println!("{sort:?}: volume {v}, top and side {live:?}");
        assert!((v - (1000.0 - 5.0 * a * b)).abs() < 1e-9, "{sort:?}: {v}");
        assert!((live.0 * live.1 - a * b).abs() < 1e-9);
        let (events, recorded) = on_a_box(sort.clone()).await;
        assert!((recorded - v).abs() < 1e-9);
        let mut m = BRepModel::new();
        let got = replayed_into(&mut m, &events).unwrap_or_else(|e| panic!("{sort:?}: {e}"));
        assert!((got - v).abs() < 1e-9, "{sort:?}: replayed {got}, made {v}");
        let back = cut_back(&m, 10.0, 10.0);
        assert!(
            (back.0 - live.0).abs() < 1e-9 && (back.1 - live.1).abs() < 1e-9,
            "{sort:?}: replayed {back:?}, made {live:?}"
        );
    }
}

/// An earlier size of the box changes; each distance stays on its own face.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_distances_keep_their_faces_when_the_box_changes() {
    for sort in [
        ChamferType::TwoDistances(1.0, 2.0),
        ChamferType::TwoDistances(2.0, 1.0),
    ] {
        let (_, live) = made(sort.clone());
        let (events, _) = on_a_box(sort.clone()).await;
        for (key, x, y, z) in [
            ("width", 16.0, 10.0, 10.0),
            ("height", 10.0, 16.0, 10.0),
            ("depth", 10.0, 10.0, 16.0),
        ] {
            let mut m = BRepModel::new();
            let got = replayed_into(&mut m, &edited(&events, "create_box_3d", key, 16.0)).unwrap();
            let want = x * y * z - x;
            assert!(
                (got - want).abs() < 1e-9,
                "{sort:?} {key}: {got} for {want}"
            );
            let back = cut_back(&m, y, z);
            assert!(
                (back.0 - live.0).abs() < 1e-9 && (back.1 - live.1).abs() < 1e-9,
                "{sort:?} {key}: {back:?}, made {live:?}"
            );
        }
    }
}

/// The event says which face: the other one gives the other chamfer, a face
/// without a persistent id is found by its id, and one that is gone is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_face_is_the_recorded_one() {
    let sort = ChamferType::TwoDistances(1.0, 2.0);
    let (_, live) = made(sort.clone());
    let (events, _) = on_a_box(sort).await;
    let with = |face: serde_json::Value, pid: serde_json::Value| {
        let mut events = events.clone();
        let p = params_of(&mut events, CHAMFER).unwrap();
        p["first_faces"] = serde_json::json!([face]);
        p["first_face_pids"] = serde_json::json!([pid]);
        let mut m = BRepModel::new();
        replayed_into(&mut m, &events).map(|_| cut_back(&m, 10.0, 10.0))
    };
    let mut m = BRepModel::new();
    replayed_into(&mut m, &events[..1]).unwrap();
    let e = top_edge(&m);
    let sides: Vec<u32> = m
        .faces
        .iter()
        .filter(|(_, f)| m.loops.get(f.outer_loop).unwrap().edges.contains(&e))
        .map(|(id, _)| id)
        .collect();
    let null = serde_json::Value::Null;
    let mut cuts = Vec::new();
    for &f in &sides {
        let by_id = with(f.into(), null.clone()).unwrap();
        let pid = m.face_pid(f).unwrap().as_u128().to_string();
        assert_eq!(with(null.clone(), pid.into()).unwrap(), by_id);
        cuts.push(by_id);
    }
    assert_eq!(cuts[0], (cuts[1].1, cuts[1].0));
    let near = |a: (f64, f64)| (a.0 - live.0).abs() < 1e-9 && (a.1 - live.1).abs() < 1e-9;
    assert_eq!(cuts.iter().filter(|&&c| near(c)).count(), 1);
    let elsewhere = m
        .faces
        .iter()
        .map(|(id, _)| id)
        .find(|f| !sides.contains(f));
    for (face, pid) in [
        (serde_json::json!(elsewhere), null.clone()),
        (serde_json::json!(9999), null.clone()),
        (serde_json::json!(sides[0]), serde_json::json!("12345")),
    ] {
        let why = with(face, pid).unwrap_err();
        assert!(why.contains("face"), "{why}");
    }
}

/// Editing a size sets it where the chamfer has it, and is refused where the
/// chamfer has no such size of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editing_a_distance() {
    let two = on_a_box(ChamferType::TwoDistances(1.0, 2.0)).await.0;
    let equal = on_a_box(ChamferType::EqualDistance(2.0)).await.0;
    let angled = on_a_box(ChamferType::DistanceAngle(1.0, 2.0_f64.atan()))
        .await
        .0;
    for (events, key, value, cut) in [
        (&two, "distance1", 3.0, 3.0 * 2.0),
        (&two, "distance2", 3.0, 1.0 * 3.0),
        (&equal, "distance1", 3.0, 3.0 * 3.0),
        (&angled, "distance1", 3.0, 3.0 * 6.0),
        (&angled, "angle", 0.25 * PI, 1.0),
    ] {
        let got = replayed(&edited(events, CHAMFER, key, value)).unwrap();
        assert!((got - (1000.0 - 5.0 * cut)).abs() < 1e-9, "{key}: {got}");
    }
    let both = edited(
        &edited(&two, CHAMFER, "distance1", 3.0),
        CHAMFER,
        "distance2",
        4.0,
    );
    assert!((replayed(&both).unwrap() - 940.0).abs() < 1e-9);
    let why = replayed(&edited(&equal, CHAMFER, "distance2", 3.0)).unwrap_err();
    assert!(why.contains("distance1"), "{why}");
}

/// An event from before the faces were recorded. Where both distances are the
/// same it does not matter which is whose; else it is refused, never made
/// equal. The number beside the text could be the untouched default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_event_is_made_right_or_refused() {
    let old = |mut events: Vec<TimelineEvent>, one: f64| {
        let p = params_of(&mut events, CHAMFER).unwrap();
        let o = p.as_object_mut().unwrap();
        for key in ["first_faces", "first_face_pids", "angle"] {
            o.remove(key);
        }
        for key in ["distance1", "distance2"] {
            o.insert(key.to_string(), one.into());
        }
        events
    };
    for (sort, both) in [
        (ChamferType::EqualDistance(2.0), Some(2.0)),
        (ChamferType::TwoDistances(1.5, 1.5), Some(1.5)),
        (ChamferType::TwoDistances(1.0, 2.0), None),
        (ChamferType::DistanceAngle(1.5, 1.0), None),
        (ChamferType::Angle(1.0), None),
    ] {
        let events = old(on_a_box(sort.clone()).await.0, 1.0);
        let got = replayed(&events);
        match both {
            Some(d) => {
                let v = got.unwrap_or_else(|e| panic!("{sort:?}: {e}"));
                assert!((v - (1000.0 - 5.0 * d * d)).abs() < 1e-9, "{sort:?}: {v}");
            }
            None => match got {
                Ok(v) => panic!("{sort:?}: built, volume {v}"),
                Err(why) => assert!(why.contains(&format!("{sort:?}")), "{sort:?}: {why}"),
            },
        }
    }
    let mut events = on_a_box(ChamferType::EqualDistance(2.0)).await.0;
    params_of(&mut events, CHAMFER).unwrap()["chamfer_type"] = "EqualDistance(2.0".into();
    let why = replayed(&events).expect_err("a cut text");
    assert!(why.contains("EqualDistance(2.0"), "{why}");
}

/// The rim of a cylinder, radius 5: the cone cut off it, before and after the
/// radius is edited.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rim_keeps_its_distances() {
    // Taken off: the ring outside a cone from r - `cap` on the end to r, `side` deep.
    let left = |r: f64, cap: f64, side: f64| {
        let q = r - cap;
        PI * r * r * 10.0 - PI * side * (r * r - (r * r + r * q + q * q) / 3.0)
    };
    for (d1, d2) in [(1.0, 2.0), (2.0, 1.0)] {
        let (events, made) = record(CHAMFER, |m| {
            let GeometryId::Solid(s) = TopologyBuilder::new(m)
                .create_cylinder_3d(
                    geometry_engine::math::Point3::new(0.0, 0.0, 0.0),
                    geometry_engine::math::Vector3::Z,
                    5.0,
                    10.0,
                )
                .unwrap()
            else {
                panic!("a cylinder is a solid")
            };
            let rim = m
                .edges
                .iter()
                .find(|(_, e)| {
                    e.is_loop() && m.vertices.get(e.start_vertex).unwrap().position[2] > 1.0
                })
                .map(|(id, _)| id)
                .unwrap();
            let options = ChamferOptions {
                chamfer_type: ChamferType::TwoDistances(d1, d2),
                ..ChamferOptions::default()
            };
            chamfer_edges(m, s, vec![rim], options).unwrap();
            s
        })
        .await;
        let (cap, side) = if (left(5.0, d1, d2) - made).abs() < 1e-6 {
            (d1, d2)
        } else {
            (d2, d1)
        };
        assert!((left(5.0, cap, side) - made).abs() < 1e-6, "{made}");
        let got = replayed(&events).unwrap();
        assert!((got - made).abs() < 1e-9, "{d1} x {d2}: {got}, made {made}");
        let got = replayed(&edited(&events, "create_cylinder_3d", "radius", 7.0)).unwrap();
        let want = left(7.0, cap, side);
        assert!((got - want).abs() < 1e-6, "{d1} x {d2}: {got} for {want}");
    }
}

/// All four edges along x at once: the kernel picks each one's first face, and
/// each keeps its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_edges_each_keep_their_faces() {
    let corners = |m: &BRepModel| {
        let mut p: Vec<[i64; 3]> = m
            .vertices
            .iter()
            .map(|(_, v)| v.position.map(|c| (c * 1e6).round() as i64))
            .collect();
        p.sort_unstable();
        p.dedup();
        p
    };
    let mut live = Vec::new();
    let (events, made) = record(CHAMFER, |m| {
        let GeometryId::Solid(s) = TopologyBuilder::new(m)
            .create_box_3d(10.0, 10.0, 10.0)
            .unwrap()
        else {
            panic!("a box is a solid")
        };
        let options = ChamferOptions {
            chamfer_type: ChamferType::TwoDistances(1.0, 2.0),
            propagation: PropagationMode::Tangent,
            ..ChamferOptions::default()
        };
        let edges = along_x(m);
        chamfer_edges(m, s, edges, options).unwrap();
        live = corners(m);
        s
    })
    .await;
    assert!((made - 960.0).abs() < 1e-9);
    let mut m = BRepModel::new();
    replayed_into(&mut m, &events).unwrap();
    assert!((volume_of(&mut m) - made).abs() < 1e-9);
    assert_eq!(corners(&m), live);
}
