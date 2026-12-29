// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rounds that leave nothing of the face between them: a face too narrow for
//! the ball is bridged, as if the faces beside it met in one edge, and rounds
//! that take exactly all of it meet along one line.
//!
//! Upright edges of prisms, so the volume is the plan's: a round of `r` in a
//! square corner takes `(1 - pi/4) r^2` of it, or fills as much of a hollow one.

use super::changing_round::volume;
use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::mixed_corner::{options, HOLLOW};
use super::room_beside_an_edge::{upright, TALL};
use geometry_engine::operations::fillet::{
    fillet_edges, fillet_edges_reported, FilletReport, FilletType,
};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::topology_builder::BRepModel;
use std::f64::consts::FRAC_PI_4;

type Plan = [(f64, f64)];

const TAKEN: f64 = 1.0 - FRAC_PI_4;

/// Rounds two corners of a plan in one call, and gives the report, the volume
/// and the number of faces.
fn both(
    plan: &Plan,
    corners: [usize; 2],
    kind: impl Fn([EdgeId; 2]) -> FilletType,
) -> Result<(FilletReport, f64, usize), String> {
    let mut m = BRepModel::new();
    let s = extrude_polygon(&mut m, plan, TALL);
    let edges = corners.map(|i| upright(&m, s, plan[i]));
    let made = fillet_edges_reported(&mut m, s, edges.to_vec(), options(kind(edges), HOLLOW))
        .map_err(|e| e.to_string())?;
    let mut built = made.built_edges.clone();
    built.sort_unstable();
    let mut named = edges;
    named.sort_unstable();
    assert_eq!(built, named, "both named edges were rounded");
    assert!(m.certify_solid(s).is_sound());
    let shell = m.solids.get(s).unwrap().outer_shell;
    let faces = m.shells.get(shell).unwrap().faces.len();
    Ok((made, volume(&m, s), faces))
}

/// A corner cut off by a hair, both edges of the cut rounded: the same as the
/// sharp corner rounded, raised or hollow.
#[test]
fn a_face_too_narrow_for_the_ball_is_bridged() {
    let raised = [
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 7.95),
        (9.9, 8.0),
        (0.0, 8.0),
    ];
    let hollow = [
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 4.0),
        (4.03, 4.0),
        (4.0, 4.05),
        (4.0, 8.0),
        (0.0, 8.0),
    ];
    let mut wrong = Vec::new();
    for (what, plan, corners, r, area, faces) in [
        ("raised", &raised[..], [2, 3], 2.0, 80.0 - 4.0 * TAKEN, 7),
        ("hollow", &hollow[..], [3, 4], 1.5, 56.0 + 2.25 * TAKEN, 9),
    ] {
        let one = both(plan, corners, |_| FilletType::Constant(r));
        let each = both(plan, corners, |e| {
            FilletType::PerEdgeConstant(e.iter().map(|&e| (e, r)).collect())
        });
        for made in [one, each] {
            match made {
                Ok((_, got, n)) if (got - area * TALL).abs() < 1e-9 * area && n == faces => {}
                Ok((_, got, n)) => {
                    wrong.push(format!("{what}: {got}, {n} faces, for {}", area * TALL))
                }
                Err(why) => wrong.push(format!("{what}: {why}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The faces beside a rib's end never meet: a ball too big for the end is
/// refused, and one of just half its width goes all the way round it.
#[test]
fn a_rib_takes_a_ball_of_half_its_width_and_no_more() {
    let rib = [(0.0, 0.0), (6.0, 0.0), (6.0, 2.0), (0.0, 2.0)];
    let why = both(&rib, [1, 2], |_| FilletType::Constant(1.05)).unwrap_err();
    assert!(why.contains("just under "), "{why}");
    let (_, got, faces) = both(&rib, [1, 2], |_| FilletType::Constant(1.0)).unwrap();
    assert!((got - (12.0 - 2.0 * TAKEN) * TALL).abs() < 1e-9, "{got}");
    assert_eq!(faces, 7, "the end of the rib is gone");
}

/// A round that comes to exactly where an earlier one starts, of the same kind
/// and of the other.
#[test]
fn a_round_up_to_an_earlier_one_meets_it_along_a_line() {
    let step = [
        (0.0, 0.0),
        (6.0, 0.0),
        (6.0, 4.0),
        (4.0, 4.0),
        (4.0, 8.0),
        (0.0, 8.0),
    ];
    let rib = [(0.0, 0.0), (6.0, 0.0), (6.0, 2.0), (0.0, 2.0)];
    let mut wrong = Vec::new();
    for (what, plan, corners, area) in [
        ("step", &step[..], [(2, 1.2), (3, 0.8)], 40.0 - 0.8 * TAKEN),
        (
            "step, hollow first",
            &step[..],
            [(3, 0.8), (2, 1.2)],
            40.0 - 0.8 * TAKEN,
        ),
        ("rib", &rib[..], [(1, 0.7), (2, 1.3)], 12.0 - 2.18 * TAKEN),
    ] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, plan, TALL);
        for (i, r) in corners {
            let e = upright(&m, s, plan[i]);
            if let Err(why) =
                fillet_edges(&mut m, s, vec![e], options(FilletType::Constant(r), HOLLOW))
            {
                wrong.push(format!("{what}, corner {i}: {why}"));
            }
        }
        let shell = m.solids.get(s).unwrap().outer_shell;
        let faces = m.shells.get(shell).unwrap().faces.len();
        let got = volume(&m, s);
        if (got - area * TALL).abs() > 1e-9 * area
            || faces != plan.len() + 3
            || !m.certify_solid(s).is_sound()
        {
            wrong.push(format!("{what}: {got}, {faces} faces, for {}", area * TALL));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
