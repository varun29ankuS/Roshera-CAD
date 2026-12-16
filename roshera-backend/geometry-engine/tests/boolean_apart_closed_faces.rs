//! A union of solids that never meet, where a solid is one closed face with no
//! edges (a sphere), is two bodies: each its own shell, the second a peer.
//!
//! Before the fix, shell grouping put every face into ONE shell whenever no two
//! faces shared an edge, so two apart spheres came back as a single shell of
//! two faces. That shell's Euler count is 4, not 2 − 2g of any closed surface,
//! and the topology certificate could not rule (brep-conformance
//! `booleans/overlap/solids-apart`: sphere ∪ sphere and torus ∪ sphere).

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::{
    boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn placed(m: &mut BRepModel, g: GeometryId, at: [f64; 3]) -> SolidId {
    let GeometryId::Solid(id) = g else {
        panic!("primitive is not a solid: {g:?}")
    };
    let t = Matrix4::from_translation(&Vector3::new(at[0], at[1], at[2]));
    transform_solid(m, id, t, TransformOptions::default()).expect("placing a primitive");
    id
}

fn ball(m: &mut BRepModel, r: f64, at: [f64; 3]) -> SolidId {
    let g = TopologyBuilder::new(m)
        .create_sphere_3d(Point3::ORIGIN, r)
        .expect("sphere");
    placed(m, g, at)
}

/// The result is two bodies: one outer shell and one peer, no voids, and the
/// certificate's topology counts agree on two components and `tunnels`
/// handles (a solid torus has one).
fn assert_two_bodies(m: &mut BRepModel, id: SolidId, tunnels: usize, what: &str) {
    let (outer, inner, peers) = {
        let s = m.solids.get(id).expect("result solid");
        (s.outer_shell, s.inner_shells.clone(), s.peer_shells.clone())
    };
    assert!(inner.is_empty(), "{what}: no voids, got {inner:?}");
    assert_eq!(peers.len(), 1, "{what}: one peer body, got {peers:?}");
    for shell in [outer, peers[0]] {
        let faces = m.shells.get(shell).expect("shell").faces.len();
        assert!(faces >= 1, "{what}: shell {shell} has no faces");
    }
    let c = m.certify_solid(id);
    assert!(
        c.topology.consistent.is_sound(),
        "{what}: topology {:?}, notes {:?}",
        c.topology.consistent,
        c.topology.notes
    );
    let b = c.topology.brep.expect("B-rep Betti numbers");
    assert_eq!((b.b0, b.b1, b.b2), (2, tunnels, 0), "{what}: Betti numbers");
}

#[test]
fn two_apart_spheres_union_to_two_bodies() {
    // The operands of a failing suite case (solids-apart, sphere ∪ sphere).
    let mut m = BRepModel::new();
    let a = ball(&mut m, 3.770_754_018_163_562_4, [0.0, 0.0, 0.0]);
    let b = ball(
        &mut m,
        6.758_707_595_108_333,
        [
            0.052_321_252_804_153_17,
            3.727_935_080_401_372_7,
            9.887_609_743_538_507,
        ],
    );
    let u = boolean_operation(&mut m, a, b, BooleanOp::Union, BooleanOptions::default())
        .expect("union of apart spheres");
    assert_two_bodies(&mut m, u, 0, "sphere ∪ sphere");
}

#[test]
fn a_sphere_apart_from_a_torus_unions_to_two_bodies() {
    let mut m = BRepModel::new();
    let a = ball(&mut m, 2.0, [20.0, 0.0, 0.0]);
    let g = TopologyBuilder::new(&mut m)
        .create_torus_3d(Point3::ORIGIN, Vector3::Z, 6.0, 1.5)
        .expect("torus");
    let t = placed(&mut m, g, [0.0, 0.0, 0.0]);
    let u = boolean_operation(&mut m, t, a, BooleanOp::Union, BooleanOptions::default())
        .expect("union of an apart torus and sphere");
    assert_two_bodies(&mut m, u, 1, "torus ∪ sphere");
}
