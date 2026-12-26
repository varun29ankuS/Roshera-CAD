//! The native file gives back the model that was saved: every field of every
//! entity and every side table, and nothing in its place where it cannot.
//! Read `support/model_facts.rs` for what is compared: the kernel's own state,
//! told without the file's help.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/everything.rs"]
mod everything;
#[path = "support/model_facts.rs"]
mod model_facts;

use everything::solid_of;
use export_engine::formats::ros::{
    export_brep_to_ros, import_ros, import_ros_bytes, RosExportOptions, RosExportPayload,
};
use export_engine::formats::ros_geometry::RosGeometry;
use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean::{BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general::{self, SolvedBranch, SweptBranch};
use geometry_engine::primitives::curve::{Curve, Line};
use geometry_engine::primitives::edge::Edge;
use geometry_engine::primitives::topology_builder::{BRepModel, TopologyBuilder};
use model_facts::{differences, facts};
use std::path::{Path, PathBuf};

fn wait<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(f)
}

fn save(m: &BRepModel, at: &Path) -> Result<(), String> {
    let payload = RosExportPayload {
        model: m,
        history: None,
        aipr: None,
    };
    wait(export_brep_to_ros(payload, at, RosExportOptions::default()))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn open(at: &Path) -> Result<BRepModel, String> {
    wait(import_ros(at, None))
        .and_then(|i| i.into_model())
        .map_err(|e| e.to_string())
}

/// `m` saved and opened, and the geometry saved again: the same bytes.
fn trip(what: &str, m: &BRepModel) -> BRepModel {
    let dir = tempfile::tempdir().expect("dir");
    let at = dir.path().join("m.ros");
    save(m, &at).unwrap_or_else(|e| panic!("{what}: not saved: {e}"));
    let back = open(&at).unwrap_or_else(|e| panic!("{what}: not opened: {e}"));
    let first = RosGeometry::encode(m).expect("bytes");
    let second = RosGeometry::encode(&back).expect("bytes again");
    assert!(first == second, "{what}: saved again, other bytes");
    back
}

fn assert_same(what: &str, m: &BRepModel, back: &BRepModel) {
    let d = differences(&facts(m), &facts(back));
    assert!(
        d.is_empty(),
        "{what}: {} facts differ, the first {:#?}",
        d.len(),
        d.iter().take(4).collect::<Vec<_>>()
    );
}

#[test]
fn every_curve_and_every_surface_comes_back_number_for_number() {
    for (name, curve) in everything::curves() {
        let mut m = BRepModel::new();
        let id = m.curves.add(curve);
        // An edge on it: a curve nothing uses is held to less.
        let v = m.vertices.add_unchecked(0.0, 0.0, 0.0);
        m.edges.add(geometry_engine::primitives::edge::Edge::new(
            0,
            v,
            v,
            id,
            geometry_engine::primitives::edge::EdgeOrientation::Forward,
            geometry_engine::primitives::curve::ParameterRange::unit(),
        ));
        assert_same(name, &m, &trip(name, &m));
    }
    for (name, surface) in everything::surfaces() {
        let mut m = BRepModel::new();
        m.surfaces.add(surface);
        assert_same(name, &m, &trip(name, &m));
    }
}

#[test]
fn a_model_with_one_of_everything_comes_back_whole() {
    let m = everything::model();
    assert_same("everything", &m, &trip("everything", &m));
}

/// Two bodies in one solid: the second used to be left out.
#[test]
fn both_bodies_of_a_solid_come_back() {
    let mut m = BRepModel::new();
    let a = solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(10.0, 20.0, 30.0)
            .expect("box"),
    );
    let b = solid_of(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(50.0, 0.0, 0.0), Vector3::Z, 3.0, 9.0)
            .expect("pin"),
    );
    let both = boolean_general::boolean(&mut m, a, b, BooleanOp::Union, BooleanOptions::default())
        .expect("union");
    assert_eq!(m.solids.get(both).expect("solid").peer_shells.len(), 1);
    let mut back = trip("two bodies", &m);
    assert_same("two bodies", &m, &back);
    assert_eq!(
        m.calculate_solid_volume(both),
        back.calculate_solid_volume(both)
    );
}

/// The next thing built on the opened model gets the ids, and lands on the
/// vertices, it would have in the one that was saved.
#[test]
fn the_next_operation_does_the_same_on_the_opened_model() {
    let mut m = everything::model();
    let mut back = trip("everything", &m);
    for m in [&mut m, &mut back] {
        // Whoever records a step names it, on either model.
        m.set_event_key(Some("the next step".to_string()));
        let mut b = TopologyBuilder::new(m);
        solid_of(b.create_box_3d(10.0, 20.0, 30.0).expect("box"));
    }
    assert_same("one box more", &m, &back);
}

/// A ring drilled along `axis`, off its tube's middle.
fn drilled(axis: Vector3) -> BRepModel {
    let mut m = BRepModel::new();
    let mut b = TopologyBuilder::new(&mut m);
    let ring = solid_of(
        b.create_torus_3d(Point3::ORIGIN, Vector3::Z, 10.0, 3.0)
            .expect("ring"),
    );
    let drill = solid_of(
        b.create_cylinder_3d(Point3::new(10.0, 0.5, 0.0) - axis * 10.0, axis, 1.7, 20.0)
            .expect("drill"),
    );
    let op = BooleanOp::Difference;
    boolean_general::boolean(&mut m, ring, drill, op, BooleanOptions::default()).expect("cut");
    m
}

/// The curves a cut leaves, in closed form and solved for, are the kernel's
/// own when the solid is opened, and it measures the same to the last bit.
#[test]
fn a_cut_solid_comes_back_with_its_own_curves() {
    let on = |m: &BRepModel, is: fn(&dyn Curve) -> bool| {
        let curve = |e: &Edge| m.curves.get(e.curve_id);
        m.edges.iter().any(|(_, e)| curve(e).is_some_and(is))
    };
    let slant = Vector3::new(0.48, 0.0, 0.877_268_487_978_452);
    let cuts: [(&str, Vector3, fn(&dyn Curve) -> bool); 2] = [
        ("swept", Vector3::Z, |c| c.as_any().is::<SweptBranch>()),
        ("solved", slant, |c| c.as_any().is::<SolvedBranch>()),
    ];
    for (name, axis, is) in cuts {
        let mut m = drilled(axis);
        assert!(on(&m, is), "{name}: the cut leaves an edge on one");
        let mut back = trip(name, &m);
        assert!(on(&back, is), "{name}: and so has what is opened");
        assert_same(name, &m, &back);
        let solids: Vec<_> = m.solids.iter().map(|(id, _)| id).collect();
        for s in solids {
            assert_eq!(
                m.calculate_solid_volume(s),
                back.calculate_solid_volume(s),
                "{name}"
            );
        }
    }
}

/// A line that ends nowhere.
fn broken() -> Line {
    Line::new(Point3::ORIGIN, Point3::new(f64::NAN, 0.0, 0.0))
}

/// A curve the file cannot hold is refused, and the file that was there
/// stays: it used to be emptied before anything was looked at.
#[test]
fn a_curve_the_file_cannot_hold_is_refused_and_the_old_file_stays() {
    let mut m = drilled(Vector3::Z);
    let curve = m.curves.add(Box::new(broken()));
    let edge = m.edges.iter().next().expect("edge").0;
    m.edges.get_mut(edge).expect("edge").curve_id = curve;
    let dir = tempfile::tempdir().expect("dir");
    let at = dir.path().join("m.ros");
    std::fs::write(&at, b"what was there").expect("write");
    let why = save(&m, &at).expect_err("refused");
    assert!(
        why.contains(&format!("curve {curve}")) && why.contains("not finite"),
        "says which and why: {why}"
    );
    assert_eq!(std::fs::read(&at).expect("read"), b"what was there");
    let files = std::fs::read_dir(dir.path()).expect("dir").count();
    assert_eq!(files, 1, "nothing half written is left beside it");
}

/// The same curve when nothing uses it: its place is kept and the rest is
/// saved.
#[test]
fn a_curve_nothing_uses_keeps_its_place_only() {
    let mut m = BRepModel::new();
    let left = m.curves.add(Box::new(broken()));
    solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(1.0, 2.0, 3.0)
            .expect("box"),
    );
    let back = trip("left over", &m);
    let d = differences(&facts(&m), &facts(&back));
    let own = format!("curve {left}");
    assert!(
        !d.is_empty()
            && d.iter()
                .all(|(k, ..)| k.split_whitespace().take(2).eq(own.split(' '))),
        "only that curve differs: {d:?}"
    );
}

/// A solid made of something that is not there is refused, not saved short.
#[test]
fn a_solid_with_a_part_missing_is_refused_on_the_way_out() {
    let mut m = BRepModel::new();
    solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(1.0, 2.0, 3.0)
            .expect("box"),
    );
    let gone = m.edges.iter().next().expect("edge").0;
    m.edges.remove(gone);
    let dir = tempfile::tempdir().expect("dir");
    let why = save(&m, &dir.path().join("m.ros")).expect_err("refused");
    assert!(why.contains(&format!("edge {gone}")), "{why}");
}

fn legacy(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/ros_v1")
        .join(name)
}

/// Files written before the geometry chunk had a version 2 open as they did,
/// fact for fact (`.facts` holds what the reader of their time gave), and
/// with the second body it left out.
#[test]
fn files_written_before_open_as_they_did() {
    for name in [
        "box",
        "everything",
        "history",
        "signed",
        "encrypted",
        "torus_cut",
        "two_bodies",
    ] {
        let bytes = std::fs::read(legacy(&format!("{name}.ros"))).expect("fixture");
        let password = (name == "encrypted").then_some("fixture-password");
        let file = import_ros_bytes(bytes, password).unwrap_or_else(|e| panic!("{name}: {e}"));
        let m = file.into_model().unwrap_or_else(|e| panic!("{name}: {e}"));
        let was: model_facts::Facts = std::fs::read_to_string(legacy(&format!("{name}.facts")))
            .expect("facts")
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let d = differences(&was, &facts(&m));
        let more = |k: &str| k.ends_with(".peer_shells");
        assert!(
            d.iter().all(|(k, ..)| more(k)),
            "{name}: opens as another model: {:?}",
            d.iter().find(|(k, ..)| !more(k))
        );
        let bodies = matches!(name, "everything" | "two_bodies");
        assert_eq!(!d.is_empty(), bodies, "{name}: the bodies beside the first");
        // And saved now, it is a file of the new kind that gives the same.
        assert_same(name, &m, &trip(name, &m));
    }
}

/// What the reader would refuse is refused by the writer, while the model is
/// still there, and the file that was there stays.
#[test]
fn a_file_that_would_not_open_is_not_written() {
    let mut m = BRepModel::new();
    solid_of(
        TopologyBuilder::new(&mut m)
            .create_box_3d(1.0, 2.0, 3.0)
            .expect("box"),
    );
    let dir = tempfile::tempdir().expect("dir");
    let at = dir.path().join("m.ros");
    save(&m, &at).expect("saved");
    let was = std::fs::read(&at).expect("bytes");
    let edge = m.edges.iter().next().expect("edge").0;
    m.edges.get_mut(edge).expect("edge").param_range =
        geometry_engine::primitives::curve::ParameterRange {
            start: 1.0,
            end: 0.0,
        };
    let why = save(&m, &at).expect_err("refused");
    assert!(why.contains("would not open again"), "{why}");
    assert_eq!(std::fs::read(&at).expect("bytes"), was);
}

/// Files a document imported before are read again as they were then: the
/// steps after the import name what it made.
#[test]
fn a_file_imported_before_is_read_by_the_rules_of_its_time() {
    use export_engine::formats::Reading;
    for name in ["everything", "two_bodies"] {
        let bytes = std::fs::read(legacy(&format!("{name}.ros"))).expect("fixture");
        let was: model_facts::Facts = std::fs::read_to_string(legacy(&format!("{name}.facts")))
            .expect("facts")
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let m = import_ros_bytes(bytes, None)
            .and_then(|f| f.into_model_by(Reading::First))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let d = differences(&was, &facts(&m));
        assert!(d.is_empty(), "{name}: {:?}", d.first());
    }
}

/// Where a ring and a rod cross, down to where they all but touch, and moved
/// far from the origin.
#[test]
fn a_solved_edge_moved_far_or_nearly_touching_comes_back() {
    let axis = Vector3::new(0.2, 1.0, 0.3).normalize().expect("axis");
    let cut = |x: f64| -> Vec<SolvedBranch> {
        let mut m = BRepModel::new();
        let ring = solid_of(
            TopologyBuilder::new(&mut m)
                .create_torus_3d(Point3::ORIGIN, Vector3::Z, 6.0, 2.0)
                .expect("ring"),
        );
        let rod = solid_of(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(x, 0.3, 0.2) - axis * 9.0, axis, 1.5, 18.0)
                .expect("rod"),
        );
        let options = BooleanOptions::default();
        let done = boolean_general::boolean(&mut m, ring, rod, BooleanOp::Difference, options);
        if done.is_err() {
            return Vec::new();
        }
        m.curves
            .iter()
            .filter_map(|(_, c)| c.as_any().downcast_ref::<SolvedBranch>().cloned())
            .collect()
    };
    // From a deep cut towards the last that is one.
    let (mut crossing, mut apart) = (9.0, 11.0);
    let mut solved = vec![(crossing, cut(crossing))];
    for _ in 0..16 {
        let x = 0.5 * (crossing + apart);
        let found = cut(x);
        if found.is_empty() {
            apart = x;
        } else {
            crossing = x;
            solved.push((x, found));
        }
    }
    let (mut refused, mut tried) = (Vec::new(), 0);
    let turn =
        Matrix4::from_axis_angle(&Vector3::new(1.0, 2.0, 2.0).normalize().expect("axis"), 0.7)
            .expect("a turn");
    for (x, branches) in &solved {
        for far in [0.0, 1e2, 1e4, 1e5, 1e6] {
            let to = Matrix4::from_translation(&Vector3::new(far, -0.7 * far, 0.3 * far)) * turn;
            for b in branches {
                let moved = b.transform(&to);
                // Too far to be proved, a move gives another curve.
                let Some(b) = moved.as_any().downcast_ref::<SolvedBranch>() else {
                    println!("depth {x}, {far} away: moved as a {}", moved.type_name());
                    continue;
                };
                tried += 1;
                let kept = b.kept().expect("on analytic surfaces");
                if SolvedBranch::from_kept(&kept).is_none() {
                    refused.push(format!("rod at {x}, {far} away"));
                }
            }
        }
    }
    println!(
        "depth: {} cuts, apart from {apart}, {tried} tried",
        solved.len()
    );
    assert!(tried >= 10, "{tried} tried");
    assert!(refused.is_empty(), "{tried} tried, refused: {refused:#?}");
}
