// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Many solids in one boolean (`boolean_general::union_all`,
//! `difference_all`): the same solid as the booleans one at a time, made
//! whole or not at all, and recorded as the one operation it is.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean_general::{
    boolean, difference_all, union_all, GeneralBooleanError,
};
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn id(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The box from `lo` to `hi`, drawn as the kernel draws a rod's or a box's.
fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let b = id(TopologyBuilder::new(m)
        .create_box_3d(size[0], size[1], size[2])
        .unwrap());
    let to = geometry_engine::math::Matrix4::from_translation(&Vector3::new(
        lo[0] + size[0] / 2.0,
        lo[1] + size[1] / 2.0,
        lo[2] + size[2] / 2.0,
    ));
    geometry_engine::operations::transform_solid(m, b, to, Default::default()).unwrap();
    b
}

fn rod(m: &mut BRepModel, x: f64, y: f64, r: f64) -> u32 {
    id(TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(x, y, -1.0), Vector3::Z, r, 7.0)
        .unwrap())
}

/// The volume and area of a result that certifies as a solid.
fn measured(m: &mut BRepModel, s: u32) -> (f64, f64) {
    let c = m.certify_solid(s);
    let sound = c.brep_valid
        && c.watertight
        && c.manifold
        && c.oriented
        && c.shells_outward
        && c.self_intersection_free
        && c.topology.consistent.is_sound();
    assert!(sound, "{:?}", c.errors);
    let p = m.mass_properties_for(s).unwrap();
    (p.volume, p.surface_area)
}

fn near(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() <= 1e-9 * want.abs(),
        "{what}: {got}, want {want}"
    );
}

/// A plate 40 × 20 × 5 and its drills: eight apart, and a slot of three rods
/// that run into each other, which no one group can hold.
fn plate(m: &mut BRepModel) -> (u32, Vec<u32>) {
    let p = boxed(m, [0.0, 0.0, 0.0], [40.0, 20.0, 5.0]);
    let mut tools = Vec::new();
    for i in 0..4 {
        for y in [4.0, 16.0] {
            tools.push(rod(m, 5.0 + 10.0 * f64::from(i), y, 1.5));
        }
    }
    for x in [18.0, 19.5, 21.0] {
        tools.push(rod(m, x, 10.0, 1.25));
    }
    (p, tools)
}

/// Two discs of radius `r`, their centres `d` apart: what they share.
fn lens(r: f64, d: f64) -> f64 {
    2.0 * r * r * (d / (2.0 * r)).acos() - 0.5 * d * (4.0 * r * r - d * d).sqrt()
}

#[test]
fn a_drilled_plate_is_the_plate_drilled_one_hole_at_a_time() {
    let mut m = BRepModel::new();
    let (p, tools) = plate(&mut m);
    let all = difference_all(&mut m, p, &tools, BooleanOptions::default()).unwrap();
    let got = measured(&mut m, all);
    // The end rods of the slot share nothing: 3 mm apart, 2.5 across.
    let holes = 8.0 * PI * 1.5 * 1.5 + 3.0 * PI * 1.25 * 1.25 - 2.0 * lens(1.25, 1.5);
    near(got.0, 5.0 * (800.0 - holes), "all at once");
    for t in tools {
        assert!(m.solids.get(t).is_none(), "tool {t} is still there");
    }

    let mut m = BRepModel::new();
    let (mut p, tools) = plate(&mut m);
    for t in tools {
        p = boolean(
            &mut m,
            p,
            t,
            BooleanOp::Difference,
            BooleanOptions::default(),
        )
        .unwrap();
    }
    let one = measured(&mut m, p);
    near(got.0, one.0, "volume");
    near(got.1, one.1, "area");
}

/// Boxes side by side, sharing faces, and one apart from them all: a bar and
/// a loose block, whichever order they come in.
#[test]
fn a_row_of_boxes_is_one_bar() {
    for order in [[0, 1, 2, 3], [3, 1, 0, 2], [2, 0, 3, 1]] {
        let mut m = BRepModel::new();
        let row: Vec<u32> = (0..4)
            .map(|i| {
                let x = if i == 3 { 20.0 } else { 2.0 * f64::from(i) };
                boxed(&mut m, [x, 0.0, 0.0], [x + 2.0, 3.0, 4.0])
            })
            .collect();
        let solids = order.map(|i: usize| row[i]);
        let all = union_all(&mut m, &solids, BooleanOptions::default()).unwrap();
        let (v, a) = measured(&mut m, all);
        near(v, 72.0 + 24.0, "volume");
        near(a, 2.0 * (18.0 + 24.0 + 12.0) + 52.0, "area");
        assert_eq!(m.solids.get(all).unwrap().peer_shells.len(), 1);
    }
}

/// Whole or nothing: the last tool leaves nothing of the plate, after the
/// others are already cut, and every solid is as it was.
#[test]
fn a_refusal_part_way_leaves_every_solid_as_it_was() {
    let mut m = BRepModel::new();
    let (p, mut tools) = plate(&mut m);
    tools.push(boxed(&mut m, [-1.0, -1.0, -1.0], [41.0, 21.0, 6.0]));
    let log = Arc::new(Log::default());
    m.attach_recorder(Some(log.clone()));
    let before: Vec<_> = std::iter::once(p)
        .chain(tools.iter().copied())
        .map(|s| (s, m.solids.get(s).unwrap().peer_shells.len()))
        .collect();
    let r = difference_all(&mut m, p, &tools, BooleanOptions::default());
    assert_eq!(r, Err(GeneralBooleanError::EmptyResult));
    for (s, peers) in before {
        let solid = m
            .solids
            .get(s)
            .unwrap_or_else(|| panic!("solid {s} is gone"));
        assert_eq!(solid.peer_shells.len(), peers, "solid {s} gained bodies");
    }
    near(measured(&mut m, p).0, 4000.0, "the plate");
    assert!(log.0.lock().unwrap().is_empty(), "a refused call recorded");
}

#[test]
fn a_solid_named_twice_or_none_is_refused() {
    let mut m = BRepModel::new();
    let a = boxed(&mut m, [0.0; 3], [1.0; 3]);
    let b = boxed(&mut m, [2.0; 3], [3.0; 3]);
    let refused = |r| matches!(r, Err(GeneralBooleanError::Operation(_)));
    let o = BooleanOptions::default;
    assert!(refused(union_all(&mut m, &[a, b, a], o())));
    assert!(refused(difference_all(&mut m, a, &[b, a], o())));
    assert!(refused(union_all(&mut m, &[a], o())));
    assert!(refused(difference_all(&mut m, a, &[], o())));
}

/// Every operation recorded on a model.
#[derive(Debug, Default)]
struct Log(Mutex<Vec<RecordedOperation>>);

impl OperationRecorder for Log {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(operation);
        Ok(())
    }
}

/// One call is one operation, naming the solids the caller named, though it
/// took several booleans.
#[test]
fn many_solids_are_recorded_as_one_operation() {
    let mut m = BRepModel::new();
    let (p, tools) = plate(&mut m);
    let log = Arc::new(Log::default());
    m.attach_recorder(Some(log.clone()));
    difference_all(&mut m, p, &tools, BooleanOptions::default()).unwrap();
    let recorded = log.0.lock().unwrap();
    let kinds: Vec<&str> = recorded.iter().map(|o| o.kind.as_str()).collect();
    assert_eq!(kinds, ["boolean_difference_all"]);
    assert_eq!(recorded[0].parameters["target"], p);
    assert_eq!(
        recorded[0].parameters["solids"],
        serde_json::json!(tools.clone())
    );
}

/// Asked to refuse a cut that removes nothing, one tool of many that misses
/// is named, though the others in its group cut; not asked, it is no error.
#[test]
fn a_tool_that_misses_is_named() {
    let refuse = BooleanOptions {
        refuse_disjoint_difference: true,
        ..BooleanOptions::default()
    };
    let mut m = BRepModel::new();
    let (p, mut tools) = plate(&mut m);
    let far = rod(&mut m, 90.0, 4.0, 1.5);
    tools.insert(3, far);
    let r = difference_all(&mut m, p, &tools, refuse);
    assert_eq!(r, Err(GeneralBooleanError::DisjointTool { tool: far }));
    near(measured(&mut m, p).0, 4000.0, "the plate");
    difference_all(&mut m, p, &tools, BooleanOptions::default()).unwrap();
}

/// Every face of the result carries a permanent id, no two the same, and the
/// same call on the same parts gives the same ones.
#[test]
fn the_faces_of_a_result_carry_permanent_ids() {
    let ids = || {
        let mut m = BRepModel::new();
        let (p, tools) = plate(&mut m);
        let s = difference_all(&mut m, p, &tools, BooleanOptions::default()).unwrap();
        let faces = m
            .shells
            .get(m.solids.get(s).unwrap().outer_shell)
            .unwrap()
            .faces
            .clone();
        assert!(faces.len() >= 6 + 8 + 3, "{} faces", faces.len());
        let mut out: Vec<_> = faces
            .iter()
            .map(|&f| {
                m.face_pid(f)
                    .unwrap_or_else(|| panic!("face {f} has no id"))
            })
            .collect();
        out.sort();
        out
    };
    let first = ids();
    assert!(first.windows(2).all(|w| w[0] != w[1]), "two faces, one id");
    assert_eq!(first, ids());
}
