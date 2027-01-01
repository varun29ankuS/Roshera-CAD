// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Three edges at a square corner in one call, each with a radius of its own.
//!
//! The one with the largest goes first; round it the ball changes from the one of
//! the other two sizes to the other, and its section stands square to the walls
//! all the way. What it takes there is measured by hand: at each turn the sliver
//! between a wall, the level face and a quarter circle, times how far it is from
//! the upright's axis.

use super::changing_round::{edge_between, volume};
use super::joined_blends::round_section;
use super::mixed_corner::{assert_smooth_within, boxed, fillet, HOLLOW, RAISED};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::FilletType;
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::FRAC_PI_2;

/// What a ball takes on its way round an upright of radius `big`, from radius `a`
/// to `b`, by Simpson's rule.
fn way_round(big: f64, a: f64, b: f64) -> f64 {
    const N: usize = 2000;
    let taken = |t: f64| {
        let r = a + (b - a) * (3.0 * t * t - 2.0 * t.powi(3));
        (big - r) * round_section(r).0 + r.powi(3) / 6.0
    };
    let each = (0..=N).map(|i| {
        let w = match i {
            0 | N => 1.0,
            i if i % 2 == 1 => 4.0,
            _ => 2.0,
        };
        w * taken(i as f64 / N as f64)
    });
    each.sum::<f64>() / (3 * N) as f64 * FRAC_PI_2
}

fn area(r: f64) -> f64 {
    round_section(r).0
}

const SIZE: [f64; 3] = [14.0, 11.0, 9.0];

fn block(m: &mut BRepModel) -> SolidId {
    boxed(m, [0.0; 3], SIZE)
}

/// The edge of [`block`] along axis `k` through the corner `at`.
fn along(m: &BRepModel, s: SolidId, at: [f64; 3], k: usize) -> EdgeId {
    let [mut a, mut b] = [at, at];
    a[k] = 0.0;
    b[k] = SIZE[k];
    let v = |p: [f64; 3]| Vector3::new(p[0], p[1], p[2]);
    edge_between(m, s, v(a), v(b))
}

fn round(
    m: &mut BRepModel,
    s: SolidId,
    radii: &[(EdgeId, f64)],
    shape: MixedCornerShape,
) -> Result<(), String> {
    let edges = radii.iter().map(|e| e.0).collect();
    let kind = FilletType::PerEdgeConstant(radii.iter().copied().collect());
    let made = fillet(m, s, edges, kind, shape).map_err(|e| e.to_string())?;
    let want: Vec<EdgeId> = radii.iter().map(|e| e.0).collect();
    assert_eq!(made.built_edges, want, "the caller's edges and no others");
    Ok(())
}

fn check(m: &mut BRepModel, s: SolidId, want: f64, flat: &dyn Fn(Vector3) -> bool, what: &str) {
    let got = volume(m, s);
    assert!(
        (got - want).abs() < 1e-6 * want,
        "{what}: {got}, not {want}"
    );
    assert_smooth_within(m, s, flat, 2e-6, what);
}

/// Whichever edge has the largest radius, and whichever way round the others are.
#[test]
fn the_largest_along_each_axis() {
    let whole: f64 = SIZE.iter().product();
    for (order, radii) in [
        ([0, 1, 2], [2.4, 1.5, 0.8]),
        ([1, 0, 2], [2.0, 1.9, 1.7]),
        ([2, 1, 0], [2.4, 1.5, 0.8]),
    ] {
        let what = format!("{radii:?} along {order:?}");
        let mut m = BRepModel::new();
        let s = block(&mut m);
        let all: Vec<_> = (0..3)
            .map(|i| (along(&m, s, SIZE, order[i]), radii[i]))
            .collect();
        round(&mut m, s, &all, HOLLOW).unwrap_or_else(|e| panic!("{what}: {e}"));
        let [big, a, b] = radii;
        let taken = area(big) * SIZE[order[0]]
            + area(a) * (SIZE[order[1]] - big)
            + area(b) * (SIZE[order[2]] - big)
            + way_round(big, a, b);
        // The faces at the far ends stay sharp.
        let far = |p: Vector3| p.x < 1e-9 || p.y < 1e-9 || p.z < 1e-9;
        check(&mut m, s, whole - taken, &far, &what);
    }
}

/// The corner of a pocket: the same, the other way out.
#[test]
fn in_a_hollow_corner() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, [-5.0; 3], [14.0, 11.0, 9.0]);
    let tool = boxed(&mut m, [0.0; 3], [20.0; 3]);
    let options = BooleanOptions::default();
    let s = boolean_operation(&mut m, block, tool, BooleanOp::Difference, options).unwrap();
    let before = volume(&m, s);
    let [big, a, b] = [2.4, 1.5, 0.8];
    let from = |m: &BRepModel, to: Vector3| edge_between(m, s, Vector3::ZERO, to);
    let all = [
        (from(&m, Vector3::Z * 9.0), big),
        (from(&m, Vector3::X * 14.0), a),
        (from(&m, Vector3::Y * 11.0), b),
    ];
    round(&mut m, s, &all, HOLLOW).unwrap();
    let added = area(big) * 9.0 + area(a) * (14.0 - big) + area(b) * (11.0 - big);
    let want = before + added + way_round(big, a, b);
    // The pocket is open at the far ends, and the block's own edges are sharp.
    let sharp = |p: Vector3| {
        p.x < -4.9 || p.y < -4.9 || p.z < -4.9 || { p.x > 13.999 || p.y > 10.999 || p.z > 8.999 }
    };
    check(&mut m, s, want, &sharp, "a hollow corner");
}

/// Two such corners share an edge: an upright between them, and a rim between two
/// uprights.
#[test]
fn two_corners_with_an_edge_between() {
    let whole: f64 = SIZE.iter().product();
    let [x, y, z] = SIZE;
    let foot = [x, y, 0.0];
    let mut m = BRepModel::new();
    let s = block(&mut m);
    let all = [
        (along(&m, s, SIZE, 2), 2.4),
        (along(&m, s, SIZE, 0), 1.5),
        (along(&m, s, SIZE, 1), 0.8),
        (along(&m, s, foot, 0), 0.7),
        (along(&m, s, foot, 1), 1.9),
    ];
    round(&mut m, s, &all, HOLLOW).unwrap();
    let rims = (area(1.5) + area(0.7)) * (x - 2.4) + (area(0.8) + area(1.9)) * (y - 2.4);
    let ways = way_round(2.4, 1.5, 0.8) + way_round(2.4, 0.7, 1.9);
    let far = |p: Vector3| p.x < 1e-9 || p.y < 1e-9;
    let want = whole - area(2.4) * z - rims - ways;
    check(&mut m, s, want, &far, "an upright between two corners");

    let side = [x, 0.0, z];
    let mut m = BRepModel::new();
    let s = block(&mut m);
    let all = [
        (along(&m, s, SIZE, 2), 2.4),
        (along(&m, s, side, 2), 1.8),
        (along(&m, s, SIZE, 1), 1.1),
        (along(&m, s, SIZE, 0), 1.6),
        (along(&m, s, side, 0), 0.6),
    ];
    round(&mut m, s, &all, HOLLOW).unwrap();
    let rims = area(1.1) * (y - 2.4 - 1.8) + area(1.6) * (x - 2.4) + area(0.6) * (x - 1.8);
    let ways = way_round(2.4, 1.1, 1.6) + way_round(1.8, 1.1, 0.6);
    let far = |p: Vector3| p.x < 1e-9 || p.z < 1e-9;
    let want = whole - (area(2.4) + area(1.8)) * z - rims - ways;
    check(&mut m, s, want, &far, "a rim between two uprights");
}

/// An edge that would have to go first at one end and wait at the other, and a
/// fillet from before such corners were made: refused, the part left as it was.
#[test]
fn what_is_still_refused() {
    let [x, _, z] = SIZE;
    let side = [x, 0.0, z];
    let mut m = BRepModel::new();
    let s = block(&mut m);
    let before = volume(&m, s);
    let edges = [
        (along(&m, s, SIZE, 2), 2.4),
        (along(&m, s, SIZE, 1), 1.6),
        (along(&m, s, SIZE, 0), 0.9),
        (along(&m, s, side, 2), 1.2),
        (along(&m, s, side, 0), 0.7),
    ];
    assert!(round(&mut m, s, &edges, RAISED).is_err());
    assert_eq!(volume(&m, s), before);
    assert!(round(&mut m, s, &edges[..3], MixedCornerShape::Refuse).is_err());
    assert_eq!(volume(&m, s), before);
}
