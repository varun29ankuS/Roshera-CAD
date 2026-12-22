// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean gives its result's faces and edges the ids
//! `boolean_operation` gives them.
//!
//! A recorded history refers to what a boolean made by persistent id: the
//! fillet of a bore's rim, a dimension, a datum. A result with no ids, or with
//! others than the recorded ones, loses every one of those references when the
//! history is replayed: five of the stored documents lost a fillet that way.

use std::collections::BTreeSet;

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::boolean_general::probe_write;
use geometry_engine::primitives::solid::{SolidId, SolidRole};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

use BooleanOp::{Difference, Intersection, Union};

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        o => panic!("{o:?}"),
    }
}

fn cyl(m: &mut BRepModel, x: f64, y: f64, z: f64, r: f64, h: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(x, y, z), Vector3::Z, r, h)
            .unwrap(),
    )
}

/// A box of size `size` centred at `at`.
fn block(m: &mut BRepModel, size: [f64; 3], at: [f64; 3]) -> SolidId {
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    geometry_engine::operations::transform::transform_solid(
        m,
        id,
        geometry_engine::math::Matrix4::from_translation(&Vector3::new(at[0], at[1], at[2])),
        Default::default(),
    )
    .unwrap();
    id
}

type Cut = fn(&mut BRepModel, SolidId, SolidId, BooleanOp) -> SolidId;

fn old(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> SolidId {
    boolean_operation(m, a, b, op, BooleanOptions::default()).expect("the old boolean")
}

fn new(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> SolidId {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default()).expect("the general boolean")
}

fn faces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    let s = m.solids.get(s).unwrap();
    std::iter::once(s.outer_shell)
        .chain(s.peer_shells.iter().copied())
        .chain(s.inner_shells.iter().copied())
        .flat_map(|h| m.shells.get(h).unwrap().faces.clone())
        .collect()
}

/// The ids of `s`'s faces and edges. Every one has its own, and each leads
/// back to the live face or edge.
fn names(what: &str, m: &BRepModel, s: SolidId) -> (BTreeSet<u128>, BTreeSet<u128>) {
    let (mut fs, mut es, mut edges) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for f in faces(m, s) {
        let pid = m
            .face_pid(f)
            .unwrap_or_else(|| panic!("{what}: face {f} has no id"));
        assert_eq!(m.face_by_pid(pid), Some(f), "{what}: face {f}'s id");
        assert!(fs.insert(pid.as_u128()), "{what}: two faces share an id");
        let face = m.faces.get(f).unwrap();
        for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            edges.extend(m.loops.get(l).unwrap().edges.iter().copied());
        }
    }
    for e in edges {
        let pid = m
            .edge_pid(e)
            .unwrap_or_else(|| panic!("{what}: edge {e} has no id"));
        assert_eq!(m.edge_by_pid(pid), Some(e), "{what}: edge {e}'s id");
        assert!(es.insert(pid.as_u128()), "{what}: two edges share an id");
    }
    (fs, es)
}

/// A part built with one boolean or the other.
type Part = (&'static str, fn(&mut BRepModel, Cut) -> SolidId);

fn parts() -> Vec<Part> {
    vec![
        // Cut faces that stay one piece, faces taken whole, and a second cut
        // that must find the first one's faces unmoved.
        ("a bored and drilled disc", |m, cut| {
            let disc = cyl(m, 0.0, 0.0, 0.0, 42.5, 12.0);
            let bore = cyl(m, 0.0, 0.0, -1.0, 11.0, 14.0);
            let once = cut(m, disc, bore, Difference);
            let hole = cyl(m, 30.0, 0.0, -1.0, 5.5, 14.0);
            cut(m, once, hole, Difference)
        }),
        // One face in two pieces: ordinals.
        ("a slotted plate", |m, cut| {
            let plate = block(m, [60.0, 40.0, 10.0], [0.0, 0.0, 0.0]);
            let slot = block(m, [8.0, 50.0, 4.0], [5.0, 0.0, 5.0]);
            cut(m, plate, slot, Difference)
        }),
        ("a plate sawn in two", |m, cut| {
            let plate = block(m, [60.0, 40.0, 10.0], [0.0, 0.0, 0.0]);
            let saw = block(m, [4.0, 50.0, 20.0], [5.0, 0.0, 0.0]);
            cut(m, plate, saw, Difference)
        }),
        // Faces of both operands merged into one: a new id. Its four long
        // edges, one piece here, are two in the old boolean's result.
        ("two flush blocks joined", |m, cut| {
            let a = block(m, [40.0, 20.0, 10.0], [0.0, 0.0, 0.0]);
            let b = block(m, [20.0, 20.0, 10.0], [30.0, 0.0, 0.0]);
            cut(m, a, b, Union)
        }),
        ("a boss on a plate", |m, cut| {
            let plate = block(m, [60.0, 40.0, 10.0], [0.0, 0.0, 0.0]);
            let boss = cyl(m, 0.0, 0.0, 0.0, 9.0, 20.0);
            cut(m, plate, boss, Union)
        }),
        ("a rod trimmed by a block", |m, cut| {
            let rod = cyl(m, 0.0, 0.0, -20.0, 9.0, 40.0);
            let keep = block(m, [60.0, 40.0, 10.0], [0.0, 0.0, 0.0]);
            cut(m, rod, keep, Intersection)
        }),
        ("a blind pocket", |m, cut| {
            let plate = block(m, [60.0, 40.0, 10.0], [0.0, 0.0, 0.0]);
            let pocket = block(m, [20.0, 10.0, 10.0], [3.0, 2.0, 6.0]);
            cut(m, plate, pocket, Difference)
        }),
    ]
}

#[test]
fn both_booleans_give_every_face_and_edge_the_same_id() {
    let mut wrong = Vec::new();
    for (what, build) in parts() {
        let (mut m0, mut m1) = (BRepModel::new(), BRepModel::new());
        let (s0, s1) = (build(&mut m0, old), build(&mut m1, new));
        let (f0, e0) = names(&format!("{what}, old"), &m0, s0);
        let (f1, e1) = names(&format!("{what}, new"), &m1, s1);
        // The old boolean leaves some edges in more pieces than it cut them
        // into. Every edge of the result has an id the old one gave, but the
        // four that run along two merged faces.
        let whole = if what == "two flush blocks joined" {
            4
        } else {
            0
        };
        if f0 != f1 || e1.difference(&e0).count() != whole {
            wrong.push(format!(
                "{what}: faces {} old, {} new, {} shared; edges {} old, {} new, {} shared",
                f0.len(),
                f1.len(),
                f0.intersection(&f1).count(),
                e0.len(),
                e1.len(),
                e0.intersection(&e1).count()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_result_is_a_derived_body_with_its_operands_retired() {
    for (what, build) in parts() {
        let mut m = BRepModel::new();
        let s = build(&mut m, new);
        assert_eq!(
            m.solids.get(s).unwrap().attributes.role,
            SolidRole::Derived,
            "{what}"
        );
        assert_eq!(m.solids.iter().count(), 1, "{what}: an operand is left");
    }
}

/// A solid written by hand has no operands to be named from.
#[test]
fn a_probe_write_names_nothing() {
    let mut m = BRepModel::new();
    let a = block(&mut m, [10.0, 10.0, 10.0], [0.0, 0.0, 0.0]);
    let b = cyl(&mut m, 0.0, 0.0, -10.0, 2.0, 20.0);
    let s = probe_write::unchecked(&mut m, a, b, Difference).unwrap();
    assert!(faces(&m, s).iter().all(|&f| m.face_pid(f).is_none()));
}
