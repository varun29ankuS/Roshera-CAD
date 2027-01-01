// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A ball cut by stacks of boxes: its faces are bounded by several arcs at
//! once, some of them all of the ball but a corner. Each result must be a
//! sound solid with an exact volume, and the parts must add up.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::boolean;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::raycast::raycast_all_many;

type Stack = Vec<([f64; 3], [f64; 3])>;

fn solid(g: GeometryId) -> u32 {
    match g {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

fn boxed(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> u32 {
    let g = TopologyBuilder::new(m).create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
    let id = solid(g.unwrap());
    let mid = |i: usize| 0.5 * (lo[i] + hi[i]);
    let to = Matrix4::from_translation(&Vector3::new(mid(0), mid(1), mid(2)));
    transform_solid(m, id, to, TransformOptions::default()).unwrap();
    id
}

/// What `op` makes of the stack and the ball, the ball first where `turned`.
fn made(stack: &Stack, centre: Point3, r: f64, op: BooleanOp, turned: bool) -> (BRepModel, u32) {
    let mut m = BRepModel::new();
    let mut parts = stack.iter().map(|&(lo, hi)| (lo, hi));
    let (lo, hi) = parts.next().unwrap();
    let mut a = boxed(&mut m, lo, hi);
    for (lo, hi) in parts {
        let b = boxed(&mut m, lo, hi);
        a = boolean(&mut m, a, b, BooleanOp::Union, BooleanOptions::default()).unwrap();
    }
    let ball = solid(
        TopologyBuilder::new(&mut m)
            .create_sphere_3d(centre, r)
            .unwrap(),
    );
    let (x, y) = if turned { (ball, a) } else { (a, ball) };
    let id = boolean(&mut m, x, y, op, BooleanOptions::default())
        .unwrap_or_else(|e| panic!("{op:?}, turned {turned}: {e}"));
    let c = m.certify_solid(id);
    assert!(
        c.brep_valid && c.watertight && c.manifold && c.oriented && c.self_intersection_free,
        "{op:?}: {:?}",
        c.errors
    );
    (m, id)
}

fn cases() -> Vec<(Stack, Point3, f64)> {
    vec![
        (
            vec![
                ([0.0, 3.0, 0.0], [3.0, 7.0, 3.0]),
                ([1.0, 2.0, 3.0], [6.0, 5.0, 4.0]),
                ([3.0, 3.0, 4.0], [7.0, 8.0, 5.0]),
                ([4.0, 3.0, 5.0], [7.0, 7.0, 8.0]),
                ([1.0, 3.0, 8.0], [6.0, 6.0, 11.0]),
            ],
            Point3::new(2.460009353918383, 4.818208825822005, 1.921172194931804),
            1.5769641355835138,
        ),
        (
            vec![
                ([2.0, 0.0, 0.0], [6.0, 4.0, 2.0]),
                ([3.0, 1.0, 2.0], [8.0, 5.0, 3.0]),
                ([4.0, 2.0, 3.0], [10.0, 5.0, 6.0]),
                ([0.0, 4.0, 6.0], [4.0, 7.0, 7.0]),
            ],
            Point3::new(4.850907405614921, 2.019424306582119, 2.164108616384008),
            3.0361032188889303,
        ),
        (
            vec![
                ([2.0, 4.0, 0.0], [8.0, 7.0, 1.0]),
                ([4.0, 0.0, 1.0], [8.0, 5.0, 3.0]),
                ([1.0, 3.0, 3.0], [3.0, 9.0, 5.0]),
                ([1.0, 3.0, 5.0], [4.0, 7.0, 7.0]),
                ([1.0, 3.0, 7.0], [5.0, 9.0, 10.0]),
            ],
            Point3::new(5.272349554008992, 5.356457690103958, 4.377928922424841),
            3.6705754093857195,
        ),
    ]
}

#[test]
fn a_ball_cut_by_a_stack_of_boxes_adds_up() {
    for (k, (stack, centre, r)) in cases().iter().enumerate() {
        let get = |op, turned| {
            let (mut m, id) = made(stack, *centre, *r, op, turned);
            m.mass_properties_for(id).unwrap().volume
        };
        let common = get(BooleanOp::Intersection, false);
        let united = get(BooleanOp::Union, false);
        let cut = get(BooleanOp::Difference, false);
        let rest = get(BooleanOp::Difference, true);
        let ball = 4.0 / 3.0 * PI * r * r * r;
        let gaps = [common + rest - ball, united - cut - ball];
        assert!(
            gaps.iter().all(|g| g.abs() < 1e-9 * united),
            "{k}: {gaps:?}"
        );
    }
}

/// Straight at the ball from all round: its surface is met where the result
/// still has it, and nowhere else. The faces have corners near the ball's
/// poles, and one read 1.5 mm into a box as still there.
#[test]
fn a_ray_meets_the_ball_only_where_it_is_left() {
    const RAYS: usize = 1500;
    const FROM: f64 = 50.0;
    let turn = PI * (3.0 - 5.0_f64.sqrt());
    for (k, (stack, centre, r)) in cases().iter().enumerate() {
        for (op, turned) in [
            (BooleanOp::Union, false),
            (BooleanOp::Intersection, false),
            (BooleanOp::Difference, false),
            (BooleanOp::Difference, true),
        ] {
            let (m, id) = made(stack, *centre, *r, op, turned);
            let left_inside =
                op == BooleanOp::Intersection || (op == BooleanOp::Difference && !turned);
            let (mut rays, mut wanted) = (Vec::new(), Vec::new());
            for i in 0..RAYS {
                let z = 1.0 - (2.0 * i as f64 + 1.0) / RAYS as f64;
                let (sin, cos) = (turn * i as f64).sin_cos();
                let flat = (1.0 - z * z).sqrt();
                let out = Vector3::new(flat * cos, flat * sin, z);
                let at = *centre + out * *r;
                let at = [at.x, at.y, at.z];
                // How far inside the box that holds it best; below zero, outside all.
                let depth = stack
                    .iter()
                    .map(|(lo, hi)| {
                        (0..3)
                            .map(|j| (at[j] - lo[j]).min(hi[j] - at[j]))
                            .fold(f64::INFINITY, f64::min)
                    })
                    .fold(f64::NEG_INFINITY, f64::max);
                if depth.abs() < 1e-6 {
                    continue;
                }
                rays.push((*centre + out * FROM, -out));
                wanted.push((at, depth));
            }
            let all = raycast_all_many(&m, id, &rays).expect("rays decided");
            for (hits, (at, depth)) in all.iter().zip(wanted) {
                let met = hits.iter().any(|h| (h.distance - (FROM - r)).abs() < 1e-7);
                assert_eq!(
                    met,
                    (depth > 0.0) == left_inside,
                    "stack {k}, {op:?}, turned {turned}: {at:?}, {depth} inside"
                );
                assert_eq!(hits.len() % 2, 0, "stack {k}, {op:?}: {at:?}");
            }
        }
    }
}
