// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! How large a round fits an edge: it is what the round takes of each face
//! beside it that has to fit there, not its radius.
//!
//! Upright edges of prisms. Where the plan turns by `t` a round of `r` starts
//! `r tan(t/2)` from the corner on both sides and takes `r^2 (tan(t/2) - t/2)`
//! of the plan.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::{largest_named, least_named};
use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::joined_blends::outline;
use super::mixed_corner::{edges_of, options, HOLLOW};
use super::swallowed_corners::taken;
use geometry_engine::math::Vector3;
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{fillet_edges, FilletType};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

pub(super) const TALL: f64 = 3.0;

type Plan = Vec<(f64, f64)>;

pub(super) fn upright(m: &BRepModel, s: SolidId, (x, y): (f64, f64)) -> EdgeId {
    edge_between(m, s, Vector3::new(x, y, 0.0), Vector3::new(x, y, TALL))
}

/// How much the plan turns at corner `i`.
fn turn(plan: &Plan, i: usize) -> f64 {
    let n = plan.len();
    let (a, b, c) = (plan[(i + n - 1) % n], plan[i], plan[(i + 1) % n]);
    let (u, v) = ((b.0 - a.0, b.1 - a.1), (c.0 - b.0, c.1 - b.1));
    (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1)
}

fn area(plan: &Plan) -> f64 {
    let n = plan.len();
    let cross = |i: usize| {
        let ((a, b), (c, d)) = (plan[i], plan[(i + 1) % n]);
        a * d - b * c
    };
    0.5 * (0..n).map(cross).sum::<f64>()
}

/// Rounds corners of the plan, all in one call or one by one, and gives the
/// volume with what it should be.
fn rounded(plan: &Plan, corners: &[(usize, f64)], at_once: bool) -> Result<(f64, f64), String> {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, plan, TALL);
    let whole = volume(&m, s);
    let calls: Vec<Vec<(usize, f64)>> = if at_once {
        vec![corners.to_vec()]
    } else {
        corners.iter().map(|&c| vec![c]).collect()
    };
    for call in calls {
        let radii: HashMap<EdgeId, f64> = call
            .iter()
            .map(|&(i, r)| (upright(&m, s, plan[i]), r))
            .collect();
        let edges = radii.keys().copied().collect();
        let before = volume(&m, s);
        let kind = FilletType::PerEdgeConstant(radii);
        if let Err(e) = fillet_edges(&mut m, s, edges, options(kind, HOLLOW)) {
            assert_eq!(volume(&m, s), before, "a refusal changes nothing");
            return Err(e.to_string());
        }
    }
    assert!(m.certify_solid(s).is_sound());
    let took: f64 = corners
        .iter()
        .map(|&(i, r)| {
            let half = 0.5 * turn(plan, i);
            r * r * (half.tan() - half)
        })
        .sum();
    assert!((whole - area(plan) * TALL).abs() < 1e-9);
    Ok((volume(&m, s), (area(plan) - took) * TALL))
}

/// Radii longer than the sides beside them that fit all the same.
#[test]
fn a_radius_longer_than_the_side_can_fit() {
    // A top with a corner that is all but flat: 300 starts 1.33 from it.
    let flat = vec![(0.0, 0.0), (9.0, 0.0), (9.0, 6.0), (4.5, 6.02), (0.0, 6.0)];
    // A square with its corner cut: the cut is 1.41 long, and rounds of 1.6 at
    // both its ends start 0.66 along it.
    let cut = vec![(0.0, 0.0), (8.0, 0.0), (8.0, 7.0), (7.0, 8.0), (0.0, 8.0)];
    let mut wrong = Vec::new();
    for (what, plan, corners) in [
        ("all but flat", &flat, vec![(3, 300.0)]),
        ("one end of the cut", &cut, vec![(2, 3.2)]),
        ("both ends of the cut", &cut, vec![(2, 1.6), (3, 1.6)]),
        ("two radii on the cut", &cut, vec![(2, 0.9), (3, 2.4)]),
    ] {
        for at_once in [true, false] {
            match rounded(plan, &corners, at_once) {
                Ok((got, want)) if (got - want).abs() < 1e-7 => {}
                other => wrong.push(format!("{what}, at once {at_once}: {other:?}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A sharp corner needs more of its sides than its radius: refused, naming the
/// largest that fits, and a little under that is made.
#[test]
fn too_large_names_the_largest_that_fits() {
    // Corner 0 is 36.9 degrees sharp: a round starts three radii from it.
    let sharp = vec![(0.0, 0.0), (8.0, 0.0), (8.0, 6.0)];
    let cut = vec![(0.0, 0.0), (8.0, 0.0), (8.0, 7.0), (7.0, 8.0), (0.0, 8.0)];
    let rib = vec![(0.0, 0.0), (6.0, 0.0), (6.0, 2.0), (0.0, 2.0)];
    let side = |plan: &Plan, i: usize| {
        let ((a, b), (c, d)) = (plan[i], plan[(i + 1) % plan.len()]);
        (c - a).hypot(d - b)
    };
    let lone = |plan: &Plan, i: usize, room: f64| room / (0.5 * turn(plan, i)).tan();
    let mut wrong = Vec::new();
    for (what, plan, corners, want) in [
        ("sharp", &sharp, vec![0], lone(&sharp, 0, 8.0)),
        (
            "one end of the cut",
            &cut,
            vec![2],
            lone(&cut, 2, side(&cut, 2)),
        ),
        ("both sides of a rib", &rib, vec![1, 2], 1.0),
    ] {
        let at = |r: f64| -> Vec<(usize, f64)> { corners.iter().map(|&i| (i, r)).collect() };
        let why = match rounded(plan, &at(1.05 * want), true) {
            Ok(made) => {
                wrong.push(format!("{what}: made at {}: {made:?}", 1.05 * want));
                continue;
            }
            Err(why) => why,
        };
        println!("{what}: {why}");
        if !why.contains("just under ") || (largest_named(&why) - want).abs() > 1e-3 * want {
            wrong.push(format!("{what}: {why}, for {want}"));
        }
        match rounded(plan, &at(0.99 * want), true) {
            Ok((got, volume)) if (got - volume).abs() < 1e-7 => {}
            other => wrong.push(format!("{what} at {}: {other:?}", 0.99 * want)),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Rounds of a quarter micron beside rounds of a millimetre, ten millimetres out:
/// the part is measured from its faces, to rounding, not from a mesh of them.
#[test]
fn a_part_with_a_tiny_round_is_measured_exactly() {
    let (w, l, cut) = (4.467, 9.748, 2.5e-4);
    let plan = vec![(0.0, 0.0), (w, 0.0), (w, l), (cut, l), (0.0, l - cut)];
    let corners = [(0, 0.93), (1, 0.57), (2, 1.12), (3, 2.4e-4), (4, 3.2e-4)];
    let (got, want) = rounded(&plan, &corners, true).unwrap();
    assert!((got - want).abs() < 1e-10, "{got} not {want}");
}

/// What counts is the largest ball along the edge, not the ones at its ends, and
/// whatever bounds the face, not only the edges beside.
#[test]
fn a_round_that_would_cross_its_face_is_refused() {
    let square = vec![(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (0.0, 5.0)];
    let bulge = |m: f64| FilletType::VariableStations(vec![(0.0, 1.0), (0.5, m), (1.0, 1.0)]);
    let mut wrong = Vec::new();
    let mut look = |what: &str,
                    plan: &Plan,
                    at: &dyn Fn(&BRepModel, SolidId) -> EdgeId,
                    kind: FilletType,
                    largest: Option<f64>| {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, plan, TALL);
        let e = at(&m, s);
        let before = volume(&m, s);
        let done =
            fillet_edges(&mut m, s, vec![e], options(kind, HOLLOW)).map_err(|e| e.to_string());
        let right = match (&done, largest) {
            (Ok(_), None) => true,
            (Err(why), Some(most)) => {
                volume(&m, s) == before
                    && why.contains("just under ")
                    && (largest_named(why) - most).abs() < 1e-3 * most
            }
            _ => false,
        };
        if !right || !m.certify_solid(s).is_sound() {
            wrong.push(format!("{what}: {done:?} for {largest:?}"));
        }
    };
    let corner = |m: &BRepModel, s: SolidId| upright(m, s, (5.0, 5.0));
    look("bulge that fits", &square, &corner, bulge(4.0), None);
    look(
        "bulge past the far side",
        &square,
        &corner,
        bulge(6.0),
        Some(5.0),
    );
    // Its top edge along x = 0..8 has a notch 1.5 in, out of sight of its ends.
    let notched = vec![
        (0.0, 0.0),
        (8.0, 0.0),
        (8.0, 6.0),
        (4.5, 6.0),
        (4.5, 1.5),
        (3.5, 1.5),
        (3.5, 6.0),
        (0.0, 6.0),
    ];
    let top = |m: &BRepModel, s: SolidId| {
        edge_between(
            m,
            s,
            Vector3::new(0.0, 0.0, TALL),
            Vector3::new(8.0, 0.0, TALL),
        )
    };
    look(
        "beside a notch",
        &notched,
        &top,
        FilletType::Constant(1.4),
        None,
    );
    look(
        "into a notch",
        &notched,
        &top,
        FilletType::Constant(1.6),
        Some(1.5),
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Every edge round the top of a prism, corners of all sorts: where two rounds
/// meet they meet inside the face, so a blunt corner takes less of its sides than
/// each round would alone, and a corner turned the other way nothing. A round is
/// not across from what lies beyond its own end either: they fit until a side of
/// the plan has nothing left between its two corners.
#[test]
fn rounds_that_meet_share_the_room_between_them() {
    // A long top with a corner that is all but flat, and an L with one side of
    // the foot 2.2 long, of which its two rounds of 1.16 take 2.32 but for the
    // corner that turns back.
    let kinked = vec![
        (0.0, 0.0),
        (14.4, 0.0),
        (14.4, 8.5),
        (7.2, 8.74),
        (0.0, 8.5),
    ];
    let six: Plan = (0..6)
        .map(|i| (i as f64 * TAU / 6.0).sin_cos())
        .map(|(y, x)| (4.0 * x, 4.0 * y))
        .collect();
    // Measured square across from its sides at the far corners, where the rounds
    // of those sides have ended, it would have room for 1.29 only.
    let gable = vec![(0.0, 0.0), (4.0, 0.0), (4.5, 2.5), (2.0, 4.0), (-0.5, 2.5)];
    let foot = vec![
        (0.0, 0.0),
        (9.5, 0.0),
        (9.5, 2.8),
        (2.8, 2.8),
        (2.8, 5.0),
        (0.0, 5.0),
    ];
    let mut wrong = Vec::new();
    for (what, plan, r, fits) in [
        ("all but flat", &kinked, 0.95, true),
        ("a hexagon", &six, 2.6, true),
        ("an L", &foot, 1.16, true),
        ("a gable", &gable, 1.65, true),
        // One side of the top is gone, and the rounds beside it meet.
        ("a gable", &gable, 1.7, true),
        ("a gable", &gable, 1.75, false),
        ("a hexagon", &six, 3.6, false),
    ] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, plan, TALL);
        let at = |i: usize| {
            let (x, y) = plan[i % plan.len()];
            Vector3::new(x, y, TALL)
        };
        let edges = (0..plan.len())
            .map(|i| edge_between(&m, s, at(i), at(i + 1)))
            .collect();
        let whole = volume(&m, s);
        let done = fillet_edges(&mut m, s, edges, options(FilletType::Constant(r), HOLLOW));
        match (done, fits) {
            (Ok(_), true) => {
                let took = if r < top_limit(plan) {
                    round_the_top(plan, r)
                } else {
                    whole - under_rounds(plan, r)
                };
                let (got, want) = (volume(&m, s), whole - took);
                if (got - want).abs() > 1e-6 || !m.certify_solid(s).is_sound() {
                    wrong.push(format!("{what}: {got} not {want}"));
                }
            }
            (Err(e), false) => {
                let (named, want) = (least_named(&e.to_string()), top_limit(plan).min(TALL));
                if (named - want).abs() > 1e-3 {
                    wrong.push(format!("{what} at {r}: names {named}, not {want}: {e}"));
                }
            }
            (done, _) => wrong.push(format!("{what} at {r}: {:?}", done.map(drop))),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A round too large for the edges beside it and, more so, for a dent across the
/// face: the size named is the one the dent leaves room for.
#[test]
fn the_tightest_place_is_the_one_named() {
    let plan = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 2.5),
        (6.0, 2.5),
        (5.0, 2.0),
        (4.0, 2.5),
        (0.0, 2.5),
    ];
    for (r, fits) in [(2.8, false), (2.2, false), (1.99, true)] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &plan, TALL);
        let front = edge_between(
            &m,
            s,
            Vector3::new(0.0, 0.0, TALL),
            Vector3::new(10.0, 0.0, TALL),
        );
        let whole = volume(&m, s);
        let kind = options(FilletType::Constant(r), HOLLOW);
        match fillet_edges(&mut m, s, vec![front], kind) {
            Ok(_) => {
                let took = r * r * (1.0 - FRAC_PI_4) * 10.0;
                assert!(fits, "made at {r}");
                assert!((whole - took - volume(&m, s)).abs() < 1e-9);
            }
            Err(e) => {
                let named = largest_named(&e.to_string());
                assert!(!fits && (named - 2.0).abs() < 1e-3, "{r}: {e}");
            }
        }
    }
}

/// Two rounds across one face, one of them too large by itself: that one is named
/// and not the other, which has the room without it.
#[test]
fn only_the_round_too_large_by_itself_is_blamed() {
    let plan = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 4.0), (0.0, 4.0)];
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, &plan, TALL);
    let top = |y: f64| {
        edge_between(
            &m,
            s,
            Vector3::new(0.0, y, TALL),
            Vector3::new(10.0, y, TALL),
        )
    };
    let (large, small) = (top(0.0), top(4.0));
    let before = volume(&m, s);
    let radii = HashMap::from([(large, 4.5), (small, 1.0)]);
    let kind = options(FilletType::PerEdgeConstant(radii), HOLLOW);
    let why = fillet_edges(&mut m, s, vec![large, small], kind)
        .unwrap_err()
        .to_string();
    assert_eq!(why.matches("just under").count(), 1, "{why}");
    assert!(why.contains("radius 4.5 "), "{why}");
    assert_eq!(volume(&m, s), before);
}

/// What rounds of `r` take of a prism all round its top, the corners mitred: at a
/// depth where they are `d` in from the walls the plan has lost its length times
/// `d` less `d^2 tan(t/2)` for every corner.
fn round_the_top(plan: &Plan, r: f64) -> f64 {
    let n = plan.len();
    let side = |i: usize| (plan[(i + 1) % n].0 - plan[i].0).hypot(plan[(i + 1) % n].1 - plan[i].1);
    let round: f64 = (0..n).map(side).sum();
    let corners: f64 = (0..n).map(|i| (0.5 * turn(plan, i)).tan()).sum();
    round * r * r * (1.0 - FRAC_PI_4) - corners * r.powi(3) * (5.0 / 3.0 - FRAC_PI_2)
}

/// What is left of a block over a plan without corners that turn back under rounds of
/// its whole top: at each height the plan, every side moved in as far as its round is
/// there.
fn under_rounds(plan: &Plan, r: f64) -> f64 {
    let n = plan.len();
    let moved_in = |by: f64| {
        let mut left = plan.clone();
        for i in 0..n {
            let (a, b) = (plan[i], plan[(i + 1) % n]);
            let long = (b.0 - a.0).hypot(b.1 - a.1);
            let (x, y) = (-(b.1 - a.1) / long, (b.0 - a.0) / long);
            let off = |p: (f64, f64)| (p.0 - a.0) * x + (p.1 - a.1) * y - by;
            let mut kept = Vec::new();
            for j in 0..left.len() {
                let (p, q) = (left[j], left[(j + 1) % left.len()]);
                let (u, v) = (off(p), off(q));
                if u >= 0.0 {
                    kept.push(p);
                }
                if (u >= 0.0) != (v >= 0.0) {
                    let t = u / (u - v);
                    kept.push((p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1)));
                }
            }
            left = kept;
        }
        area(&left)
    };
    let steps = 20_000;
    let step = FRAC_PI_2 / f64::from(steps);
    let round: f64 = (0..steps)
        .map(|i| {
            let cos = ((f64::from(i) + 0.5) * step).cos();
            moved_in(r * (1.0 - cos)) * r * cos * step
        })
        .sum();
    area(plan) * (TALL - r) + round
}

/// The radius at which the rounds of the whole top leave nothing of one side of a
/// plan without corners that turn back.
fn top_limit(plan: &Plan) -> f64 {
    let n = plan.len();
    let lost = |i: usize| (0.5 * turn(plan, i % n)).tan();
    (0..n)
        .map(|i| {
            let (a, b) = (plan[i], plan[(i + 1) % n]);
            (b.0 - a.0).hypot(b.1 - a.1) / (lost(i) + lost(i + 1))
        })
        .fold(f64::INFINITY, f64::min)
}

/// Round the top of a block with one upright edge rounded already: a ball no smaller
/// than that round comes down past it to the walls beside it, and the three corners
/// left sharp are mitred.
#[test]
fn a_ball_too_big_for_an_earlier_round_goes_past_it() {
    let plan = [[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]];
    for r in [1.0, 1.3] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &plan.map(|[x, y]| (x, y)), TALL);
        let corner = upright(&m, s, (10.0, 0.0));
        let small = options(FilletType::Constant(1.0), HOLLOW);
        fillet_edges(&mut m, s, vec![corner], small).unwrap();
        let before = volume(&m, s);
        let top: Vec<EdgeId> = edges_of(&m, s)
            .into_keys()
            .filter(|&e| {
                let p = m.edges.get(e).unwrap().evaluate(0.5, &m.curves).unwrap();
                (p.z - TALL).abs() < 1e-9
            })
            .collect();
        assert_eq!(top.len(), 5);
        fillet_edges(&mut m, s, top, options(FilletType::Constant(r), HOLLOW)).unwrap();
        // The straights, the one tight corner, and the mitres, which both strips
        // of a corner count: the square of how far in the ball leaves the wall.
        let tight = outline(&plan, &[1.0; 4]);
        let section = r * r * (1.0 - FRAC_PI_4);
        let along: f64 = tight.straights.iter().sum();
        let one = (taken(&tight, &plan, &[1.0; 4], r) - section * along) / 4.0;
        let mitre = r * r * r * (5.0 / 3.0 - FRAC_PI_2);
        let want = before - section * 34.0 - one + 3.0 * mitre;
        let got = volume(&m, s);
        assert!((got - want).abs() < 1e-8 * want, "{r}: {got}, not {want}");
        assert!(m.certify_solid(s).is_sound());
    }
}

/// Two rounds, or two bevels, down the sides of a rib that take more than its width
/// between them, by however little: what both of them would take is then less than any
/// measure of the part shows, and still no such ball fits.
#[test]
fn a_hair_more_than_half_a_rib_does_not_fit() {
    let rib = vec![(0.0, 0.0), (2.0, 0.0), (2.0, 6.0), (0.0, 6.0)];
    for over in [5e-5, 1e-3, 0.05] {
        for round in [true, false] {
            let mut m = BRepModel::new();
            let s = extrude_polygon(&mut m, &rib, TALL);
            let edges = vec![upright(&m, s, (2.0, 6.0)), upright(&m, s, (0.0, 6.0))];
            let before = volume(&m, s);
            let made = if round {
                let kind = FilletType::Constant(1.0 + over);
                fillet_edges(&mut m, s, edges, options(kind, HOLLOW))
            } else {
                let bevels = ChamferOptions {
                    chamfer_type: ChamferType::EqualDistance(1.0 + over),
                    distance1: 1.0 + over,
                    distance2: 1.0 + over,
                    ..Default::default()
                };
                chamfer_edges(&mut m, s, edges, bevels)
            };
            assert!(made.is_err(), "{over} {round}");
            assert_eq!(volume(&m, s), before);
        }
    }
}
