// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blends on edges that are not on a part's outer shell: a closed void's, and those
//! of the second of two bodies that touch. The new face goes into that shell.
//!
//! A round of r along an edge of length l takes (1 - pi/4) r^2 l, and three that
//! meet at a square corner (1 - pi/6) r^3 there; a bevel of d takes d^2/2.

use super::changing_round::volume;
use super::mixed_corner::{boxed, edges_at, edges_of, less};
use super::touching_bodies::{cubes, cut, round, SIDE};
use geometry_engine::math::Vector3;
use geometry_engine::operations::chamfer::chamfer_edges;
use geometry_engine::operations::fillet::fillet_edges;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::shell::ShellId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;

fn holding(m: &BRepModel, s: SolidId, face: FaceId) -> Vec<ShellId> {
    let mut shells = m.solids.get(s).unwrap().all_shells();
    shells.retain(|&s| m.shells.get(s).unwrap().faces.contains(&face));
    shells
}

/// Blends the edges `at` a corner the ways in `along`, and says by how much the part
/// changed. Every new face is in the shell the edges were in, and only there.
fn blended(m: &mut BRepModel, s: SolidId, at: Vector3, along: &[usize], bevel: bool) -> f64 {
    let ways = [Vector3::X, Vector3::Y, Vector3::Z];
    let mut edges: Vec<EdgeId> = edges_at(m, s, at)
        .into_iter()
        .filter(|(_, way)| along.iter().any(|&i| way.dot(&ways[i]).abs() > 0.5))
        .map(|(e, _)| e)
        .collect();
    edges.sort_unstable();
    assert_eq!(edges.len(), along.len());
    let home = holding(m, s, edges_of(m, s)[&edges[0]][0]);
    let before = volume(m, s);
    let made = if bevel {
        chamfer_edges(m, s, edges, cut(1.0)).unwrap()
    } else {
        fillet_edges(m, s, edges, round(1.0)).unwrap()
    };
    assert!(made.len() >= along.len());
    for face in made {
        assert_eq!(holding(m, s, face), home);
    }
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{at:?} {along:?} {bevel}: {c:?}");
    volume(m, s) - before
}

/// What a blend of 1 takes along the edges, and at the corner of three of them.
fn takes(lengths: &[f64], bevel: bool) -> f64 {
    match (lengths, bevel) {
        ([_, _, _], false) => {
            let along: f64 = lengths.iter().map(|l| l - 1.0).sum();
            (1.0 - PI / 4.0) * along + 1.0 - PI / 6.0
        }
        _ => {
            let section = if bevel { 0.5 } else { 1.0 - PI / 4.0 };
            section * lengths.iter().sum::<f64>()
        }
    }
}

#[test]
fn the_edges_of_a_void_are_blended() {
    let size = [6.0, 5.0, 4.0];
    for bevel in [false, true] {
        for along in [&[0][..], &[1], &[2], &[0, 1, 2]] {
            if bevel && along.len() == 3 {
                continue;
            }
            let mut m = BRepModel::new();
            let part = boxed(&mut m, [-10.0; 3], [10.0; 3]);
            let s = less(&mut m, part, [0.0; 3], size);
            assert_eq!(m.solids.get(s).unwrap().inner_shells.len(), 1);
            let got = blended(&mut m, s, Vector3::ZERO, along, bevel);
            let lengths: Vec<f64> = along.iter().map(|&i| size[i]).collect();
            let want = takes(&lengths, bevel);
            assert!(
                (got - want).abs() < 1e-8,
                "{along:?} {bevel}: {got} for {want}"
            );
        }
    }
}

#[test]
fn both_of_two_bodies_that_touch_are_blended() {
    let far = 2.0 * SIDE;
    let corners = [[0.0, 0.0], [SIDE, 0.0], [far, far], [SIDE, far]];
    for [x, y] in corners {
        for bevel in [false, true] {
            for along in [&[2][..], &[0], &[0, 1, 2]] {
                // Two of the edges at a corner end where the bodies touch.
                let to_shared = along.len() == 3 && x == SIDE;
                if (bevel && along.len() == 3) || to_shared {
                    continue;
                }
                let (mut m, s) = cubes();
                let got = -blended(&mut m, s, Vector3::new(x, y, SIDE), along, bevel);
                let want = takes(&vec![SIDE; along.len()], bevel);
                let what = format!("{x} {y} {along:?} {bevel}");
                assert!((got - want).abs() < 1e-8, "{what}: {got} for {want}");
            }
        }
    }
}
