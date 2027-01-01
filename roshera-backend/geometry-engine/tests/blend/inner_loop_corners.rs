// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Edges that end on an inner loop of a flat face: the uprights of a pocket at its
//! mouth, and those of a boss at its foot.

use super::changing_round::{edge_between, volume};
use super::mixed_corner::{options, HOLLOW};
use super::rim_rides::{block, combined};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::PI;

const SIZE: f64 = 2.0;
/// The corners of what is cut out or set on, and its size across.
const FROM: [f64; 2] = [5.0, 6.0];
const WIDE: [f64; 2] = [10.0, 8.0];

struct Part {
    model: BRepModel,
    solid: SolidId,
    uprights: Vec<EdgeId>,
    /// How tall they are, and 1 where a blend fills there, -1 where it takes.
    tall: f64,
    adds: f64,
}

/// A plate 20 square and 6 thick with a tool `low` to `low + tall` high cut from it
/// or set on it.
fn part(op: BooleanOp, low: f64, tall: f64, [from, to]: [f64; 2]) -> Part {
    let mut model = BRepModel::new();
    let plate = block(&mut model, [0.0; 3], [20.0, 20.0, 6.0]);
    let tool = block(
        &mut model,
        [FROM[0], FROM[1], low],
        [WIDE[0], WIDE[1], tall],
    );
    let solid = combined(&mut model, plate, tool, op);
    let xs = [FROM[0], FROM[0] + WIDE[0]];
    let ys = [FROM[1], FROM[1] + WIDE[1]];
    let mut uprights = Vec::new();
    for x in xs {
        for y in ys {
            uprights.push(edge_between(
                &model,
                solid,
                Vector3::new(x, y, from),
                Vector3::new(x, y, to),
            ));
        }
    }
    let adds = if op == BooleanOp::Difference {
        1.0
    } else {
        -1.0
    };
    Part {
        model,
        solid,
        uprights,
        tall: to - from,
        adds,
    }
}

fn parts() -> [(&'static str, Part); 3] {
    [
        (
            "through",
            part(BooleanOp::Difference, -1.0, 8.0, [0.0, 6.0]),
        ),
        ("blind", part(BooleanOp::Difference, 2.0, 5.0, [2.0, 6.0])),
        ("boss", part(BooleanOp::Union, 6.0, 3.0, [6.0, 9.0])),
    ]
}

#[test]
fn uprights_that_end_on_an_inner_loop_are_blended() {
    for round in [true, false] {
        for together in [true, false] {
            for (name, mut p) in parts() {
                let m = &mut p.model;
                let before = volume(m, p.solid);
                let calls: Vec<Vec<EdgeId>> = if together {
                    vec![p.uprights.clone()]
                } else {
                    p.uprights.iter().map(|&e| vec![e]).collect()
                };
                for edges in calls {
                    let made = if round {
                        fillet_edges(
                            m,
                            p.solid,
                            edges,
                            options(FilletType::Constant(SIZE), HOLLOW),
                        )
                    } else {
                        let o = ChamferOptions {
                            chamfer_type: ChamferType::EqualDistance(SIZE),
                            distance1: SIZE,
                            distance2: SIZE,
                            ..Default::default()
                        };
                        chamfer_edges(m, p.solid, edges, o)
                    };
                    made.unwrap_or_else(|e| panic!("{name}, round {round}, {together}: {e}"));
                }
                let corner = if round { 1.0 - PI / 4.0 } else { 0.5 };
                let want = before + p.adds * 4.0 * corner * SIZE * SIZE * p.tall;
                let got = volume(m, p.solid);
                assert!(
                    (got - want).abs() < 1e-8,
                    "{name}, round {round}, {together}: {got} for {want}"
                );
                let c = m.certify_solid(p.solid);
                assert!(c.is_sound(), "{name}, round {round}, {together}: {c:?}");
            }
        }
    }
}
