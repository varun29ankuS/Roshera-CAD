// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Uprights whose ends lie on the mouth of a hole, not on a face's outer boundary: the
//! two edges where a key's sides stand in a bore.

use super::changing_round::volume;
use super::joined_blends::{blend, prism, Outline, HEIGHT};
use super::mixed_corner::edges_of;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;
use std::f64::consts::PI;

const BORE: f64 = 6.0;
const HALF: f64 = 1.5;
const TIP: f64 = 3.0;
const SIDE: f64 = 20.0;

fn outline(edges: Vec<ProfileEdge>) -> Outline {
    Outline {
        edges,
        straights: Vec::new(),
        arcs: Vec::new(),
        area: 0.0,
    }
}

fn lines(points: &[[f64; 2]]) -> Vec<ProfileEdge> {
    let next = points.iter().cycle().skip(1);
    points
        .iter()
        .zip(next)
        .map(|(&start, &end)| ProfileEdge::Line { start, end })
        .collect()
}

/// What one corner between the key and the bore takes: up to the round's two feet, the
/// one on the bore's circle at `turn` from the key's middle, less its own sector.
fn filled(r: f64) -> f64 {
    let reach = (BORE * BORE - HALF * HALF).sqrt();
    let c = [((BORE - r).powi(2) - (HALF + r).powi(2)).sqrt(), HALF + r];
    let on_bore = c.map(|x| x * BORE / (BORE - r));
    let loop_ = [c, [c[0], HALF], [reach, HALF], on_bore];
    let next = loop_.iter().cycle().skip(1);
    let twice: f64 = loop_
        .iter()
        .zip(next)
        .map(|(p, q)| p[0] * q[1] - p[1] * q[0])
        .sum();
    let turn = c[1].atan2(c[0]) - HALF.atan2(reach);
    let segment = 0.5 * BORE * BORE * (turn - turn.sin());
    let sector = 0.5 * r * r * (0.5 * PI + c[1].atan2(c[0]));
    0.5 * twice + segment - sector
}

/// Both of them rounded at once.
#[test]
fn the_uprights_of_a_key_in_a_bore() {
    let turn = (HALF / BORE).asin();
    let reach = BORE * turn.cos();
    let block = outline(lines(&[
        [-SIDE, -SIDE],
        [SIDE, -SIDE],
        [SIDE, SIDE],
        [-SIDE, SIDE],
    ]));
    let mut hole = vec![ProfileEdge::Arc {
        center: [0.0; 2],
        radius: BORE,
        start_angle: turn,
        end_angle: 2.0 * PI - turn,
        ccw: true,
    }];
    let line = |start, end| ProfileEdge::Line { start, end };
    hole.push(line([reach, -HALF], [TIP, -HALF]));
    hole.push(line([TIP, -HALF], [TIP, HALF]));
    hole.push(line([TIP, HALF], [reach, HALF]));
    let hole = outline(hole);
    let r = 0.8;
    let mut m = BRepModel::new();
    let s = prism(&mut m, &block, Some(&hole));
    let before = volume(&mut m, s);
    let mut corners: Vec<EdgeId> = edges_of(&m, s)
        .into_keys()
        .filter(|&e| {
            let e = m.edges.get(e).unwrap();
            [0.0, 0.5, 1.0].iter().all(|&t| {
                let p = e.evaluate(t, &m.curves).unwrap();
                (p.x - reach).abs() < 1e-6 && (p.y.abs() - HALF).abs() < 1e-6
            })
        })
        .collect();
    corners.sort_unstable();
    assert_eq!(corners.len(), 2);
    blend(&mut m, s, corners, r, true).unwrap();
    let want = before + 2.0 * filled(r) * HEIGHT;
    let got = volume(&mut m, s);
    assert!((got - want).abs() < 1e-9 * want, "{got}, not {want}");
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
}
