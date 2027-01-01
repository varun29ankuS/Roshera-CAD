// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! What is hidden under a blend: a small void, a tunnel or a blind hole goes with
//! the piece taken away, one only partly in it is in the way, and one below it
//! stays.
//!
//! Volumes are closed forms: a round of radius r along an edge takes
//! (1 - pi/4) r^2 of its section, a bevel of d takes d^2/2.

use super::mixed_corner::{boxed, edges_of, less, options, position, HOLLOW};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;

const SIZE: [f64; 3] = [20.0, 16.0, 10.0];

/// The edge along x at y = 0 and the top.
fn long_edge(m: &BRepModel, s: SolidId) -> EdgeId {
    let mut found: Vec<EdgeId> = edges_of(m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            [e.start_vertex, e.end_vertex].iter().all(|&v| {
                let p = position(m, v);
                p[1].abs() < 1e-9 && (p[2] - SIZE[2]).abs() < 1e-9
            })
        })
        .collect();
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn blended(hole: [[f64; 3]; 2], round: bool) -> Result<(f64, bool), String> {
    let mut m = BRepModel::new();
    let s = boxed(&mut m, [0.0; 3], SIZE);
    let s = less(&mut m, s, hole[0], hole[1]);
    let e = long_edge(&m, s);
    let made = if round {
        fillet_edges(
            &mut m,
            s,
            vec![e],
            options(FilletType::Constant(4.0), HOLLOW),
        )
    } else {
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(4.0),
            ..Default::default()
        };
        chamfer_edges(&mut m, s, vec![e], options)
    };
    made.map_err(|e| e.to_string())?;
    let sound = m.certify_solid(s).is_sound();
    Ok((m.calculate_solid_volume(s).unwrap(), sound))
}

#[test]
fn voids_and_tunnels_under_a_blend() {
    // Boxes given from the edge: in from the wall, down from the top.
    let at = |x: [f64; 2], y: [f64; 2], z: [f64; 2]| {
        [[x[0], y[0], SIZE[2] - z[1]], [x[1], y[1], SIZE[2] - z[0]]]
    };
    let whole: f64 = SIZE.iter().product();
    let mut wrong = Vec::new();
    for round in [true, false] {
        let taken = SIZE[0] * 16.0 * if round { 1.0 - PI / 4.0 } else { 0.5 };
        for (name, hole, left) in [
            (
                "a void taken whole",
                at([5.0, 6.0], [0.3, 0.7], [0.3, 0.7]),
                Some(0.0),
            ),
            ("a void cut", at([5.0, 6.0], [0.5, 6.0], [0.5, 6.0]), None),
            (
                "a tunnel along the edge",
                at([-1.0, 21.0], [0.3, 0.7], [0.3, 0.7]),
                Some(0.0),
            ),
            (
                "a blind hole at the end",
                at([-1.0, 3.0], [0.3, 0.7], [0.3, 0.7]),
                Some(0.0),
            ),
            (
                "a tunnel cut",
                at([-1.0, 21.0], [0.5, 3.0], [0.5, 3.0]),
                None,
            ),
            (
                "a void below",
                at([5.0, 6.0], [6.0, 8.0], [6.0, 8.0]),
                Some(4.0),
            ),
            (
                "a tunnel below",
                at([-1.0, 21.0], [6.0, 8.0], [6.0, 8.0]),
                Some(80.0),
            ),
        ] {
            let got = blended(hole, round);
            let good = match (&got, left) {
                (Ok((v, sound)), Some(hole)) => {
                    *sound && (v - (whole - taken - hole)).abs() < 1e-7 * whole
                }
                (Err(why), None) => why.contains("void") || why.contains("hole"),
                _ => false,
            };
            if !good {
                let want = left.map(|hole| whole - taken - hole);
                wrong.push(format!("{name}, round {round}: {got:?}, not {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A peg on the end face over the piece a blend takes: it stands in the way, and is
/// not taken for a hole.
#[test]
fn a_peg_at_the_end_is_in_the_way() {
    use super::rim_rides::{block, combined};
    use geometry_engine::operations::boolean::BooleanOp;
    let mut m = BRepModel::new();
    let part = block(&mut m, [0.0; 3], SIZE);
    let peg = block(&mut m, [20.0, 0.3, 9.3], [2.0, 0.4, 0.4]);
    let s = combined(&mut m, part, peg, BooleanOp::Union);
    let before = m.calculate_solid_volume(s).unwrap();
    let e = long_edge(&m, s);
    let round = options(FilletType::Constant(4.0), HOLLOW);
    let why = fillet_edges(&mut m, s, vec![e], round).unwrap_err();
    assert!(why.to_string().contains("hole"), "{why}");
    assert_eq!(m.calculate_solid_volume(s).unwrap(), before);
}
