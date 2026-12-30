// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! One ball over a whole face: between the faces either side of a chamfer, and
//! full rounds of ribs and slots.
//!
//! In a plan, a ball that touches two sides turning by `t` leaves
//! `r^2 (tan(t/2) - t/2)` of their corner. Every figure here is that, by hand.

use super::changing_round::{edge_between, volume};
use super::coaxial_rims::largest_named;
use super::fillet_chamfer_dihedral_matrix::extrude_polygon;
use super::mixed_corner::{boxed, edges_of, less, position};
use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{
    fillet_edges_reported, FilletOptions, FilletReport, FilletType,
};
use geometry_engine::operations::strip_round::{rails_between, Bridge};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::face::FaceId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::f64::consts::PI;

const TALL: f64 = 3.0;

fn over(
    m: &mut BRepModel,
    s: SolidId,
    rails: [EdgeId; 2],
    radius: Option<f64>,
) -> OperationResult<FilletReport> {
    let options = FilletOptions {
        fillet_type: FilletType::Constant(radius.unwrap_or(1.0)),
        radius: radius.unwrap_or(1.0),
        bridge: radius.map_or(Bridge::Full, |_| Bridge::Ball),
        ..Default::default()
    };
    fillet_edges_reported(m, s, rails.to_vec(), options)
}

/// The face with a point near the middle of the segment from `a` to `b` of the
/// plan, half-way up.
fn side(m: &BRepModel, s: SolidId, a: (f64, f64), b: (f64, f64)) -> FaceId {
    let up =
        |(x, y): (f64, f64)| edge_between(m, s, Vector3::new(x, y, 0.0), Vector3::new(x, y, TALL));
    let on = edges_of(m, s);
    let (p, q) = (&on[&up(a)], &on[&up(b)]);
    *p.iter().find(|f| q.contains(f)).expect("a side")
}

fn plan_area(plan: &[(f64, f64)]) -> f64 {
    let n = plan.len();
    let cross = |i: usize| plan[i].0 * plan[(i + 1) % n].1 - plan[i].1 * plan[(i + 1) % n].0;
    0.5 * (0..n).map(cross).sum::<f64>()
}

fn spandrel(r: f64, turn: f64) -> f64 {
    r * r * ((0.5 * turn).tan() - 0.5 * turn)
}

/// A plan whose corner at (8, 6), turning by `TURN`, is cut off by a chamfer.
const SHARP: [(f64, f64); 4] = [(0.0, 0.0), (8.0, 0.0), (8.0, 6.0), (2.0, 8.0)];

fn cut_corner(back: f64) -> Vec<(f64, f64)> {
    let l = 6f64.hypot(2.0);
    vec![
        SHARP[0],
        SHARP[1],
        (8.0, 6.0 - back),
        (8.0 - back * 6.0 / l, 6.0 + back * 2.0 / l),
        SHARP[3],
    ]
}

fn turn_at_corner() -> f64 {
    // From straight up to up and left.
    2f64.atan2(-6.0) - 0.5 * PI
}

/// The chamfer goes, and what is left is the sharp corner rounded.
#[test]
fn a_ball_over_a_chamfer_leaves_the_sharp_corners_round() {
    let plan = cut_corner(0.8);
    for r in [2.1, 3.0, 4.0] {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &plan, TALL);
        let faces = [side(&m, s, plan[1], plan[2]), side(&m, s, plan[3], plan[4])];
        let rails = rails_between(&m, s, &faces).unwrap();
        let report = over(&mut m, s, rails, Some(r)).unwrap();
        assert_eq!(report.built_edges, rails.to_vec());
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{c:?}");
        let want = (plan_area(&SHARP) - spandrel(r, turn_at_corner())) * TALL;
        assert!((volume(&m, s) - want).abs() < 1e-10, "{r}");
        let on = m.faces.get(report.faces[0]).unwrap().surface_id;
        let kind = m.surfaces.get(on).unwrap().surface_type();
        assert_eq!(kind, SurfaceType::Cylinder);
        // The sides it rests on are the same faces, and the edges given are gone.
        assert!(faces.iter().all(|&f| m.faces.get(f).is_some()));
        assert!(rails.iter().all(|&e| m.edges.get(e).is_none()));
        assert_eq!(edges_of(&m, s).len(), 15);
    }
}

/// Too small a ball cuts into the chamfer, too large a one runs off a side: each
/// refusal names the size at which that stops, and that is where it does.
#[test]
fn the_sizes_a_refusal_names_are_the_limits() {
    let plan = cut_corner(0.8);
    let attempt = |r: f64| {
        let mut m = BRepModel::new();
        let s = extrude_polygon(&mut m, &plan, TALL);
        let before = volume(&m, s);
        let faces = [side(&m, s, plan[1], plan[2]), side(&m, s, plan[3], plan[4])];
        let rails = rails_between(&m, s, &faces).unwrap();
        match over(&mut m, s, rails, Some(r)) {
            Ok(_) => Ok(m.certify_solid(s).is_sound()),
            Err(e) => {
                assert_eq!(volume(&m, s), before);
                assert!(m.certify_solid(s).is_sound());
                Err(e.to_string())
            }
        }
    };
    let half = 0.5 * turn_at_corner();
    // The chamfer passes the corner `0.8 sin(half)` away, the ball
    // `r (1/cos(half) - 1)`.
    let least = 0.8 * half.sin() / (1.0 / half.cos() - 1.0);
    let why = attempt(0.9 * least).unwrap_err();
    let (_, named) = why.split_once("clears it is ").expect("a size");
    let named: f64 = named.trim().parse().unwrap();
    assert!(
        (named / least - 1.0).abs() < 1e-4 && named >= least,
        "{why}"
    );
    assert_eq!(attempt(named * 1.0001), Ok(true));
    assert!(attempt(least * 0.999).is_err());

    // The shorter side is 6 long.
    let most = 6.0 / half.tan();
    let why = attempt(1.2 * most).unwrap_err();
    let named = largest_named(&why);
    assert!((named / most - 1.0).abs() < 1e-4, "{why}: {most}");
    assert_eq!(attempt(named * 0.9999), Ok(true));
    assert!(attempt(most * 1.0001).is_err());
}

/// Ribs with upright, leaning and overhanging sides, their ends square or both
/// leaning the same way.
#[test]
fn a_full_round_touches_all_three_faces() {
    let plans: [[(f64, f64); 4]; 3] = [
        [(-1.5, 0.0), (1.5, 0.0), (1.5, 6.0), (-1.5, 6.0)],
        [(-2.0, 0.0), (2.5, 0.0), (1.0, 6.0), (-1.2, 6.0)],
        [(-1.0, 0.0), (1.0, 0.0), (1.4, 5.0), (-1.7, 5.0)],
    ];
    for plan in plans {
        for lean in [0.0, 0.7] {
            let mut m = BRepModel::new();
            let s = leaning_prism(&mut m, &plan, lean);
            let at = |i: usize, z: f64| Vector3::new(plan[i].0, plan[i].1, z + lean * plan[i].1);
            let whole = volume(&m, s);
            assert!((whole - plan_area(&plan) * TALL).abs() < 1e-10);
            let rails = [2, 3].map(|i| edge_between(&m, s, at(i, 0.0), at(i, TALL)));
            over(&mut m, s, rails, None).unwrap();
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "{plan:?} {lean}: {c:?}");
            // The turns at the two top corners, and the circle whose tangents from
            // them fill the top between.
            let t = [
                plan[2].1.atan2(plan[1].0 - plan[2].0),
                plan[3].1.atan2(plan[3].0 - plan[0].0),
            ];
            let r = (plan[2].0 - plan[3].0) / ((0.5 * t[0]).tan() + (0.5 * t[1]).tan());
            let off = (spandrel(r, t[0]) + spandrel(r, t[1])) * TALL;
            assert!(
                (whole - volume(&m, s) - off).abs() < 1e-10,
                "{plan:?} {lean}: {} against {off}",
                whole - volume(&m, s)
            );
        }
    }
}

/// The prism on `plan` with its ends leaning by `lean` along y.
fn leaning_prism(m: &mut BRepModel, plan: &[(f64, f64)], lean: f64) -> SolidId {
    let n = plan.len() as u32;
    for z in [0.0, TALL] {
        for p in plan {
            m.vertices.add(p.0, p.1, z + lean * p.1);
        }
    }
    let mut polygons: Vec<Vec<u32>> = vec![(0..n).rev().collect(), (n..2 * n).collect()];
    for i in 0..n {
        let j = (i + 1) % n;
        polygons.push(vec![i, j, j + n, i + n]);
    }
    super::mixed_corner::solid_of(m, &polygons)
}

/// The bottom of a slot is filled round.
#[test]
fn a_full_round_goes_into_a_slot() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, [0.0; 3], [8.0, 5.0, 6.0]);
    let s = less(&mut m, block, [3.0, -1.0, 2.0], [5.0, 6.0, 7.0]);
    let whole = volume(&m, s);
    let rails = [3.0, 5.0]
        .map(|x| edge_between(&m, s, Vector3::new(x, 0.0, 2.0), Vector3::new(x, 5.0, 2.0)));
    over(&mut m, s, rails, None).unwrap();
    assert!(m.certify_solid(s).is_sound());
    let added = volume(&m, s) - whole;
    assert!((added - (2.0 - 0.5 * PI) * 5.0).abs() < 1e-10, "{added}");
}

/// What it does not go over is refused, and the part stays as it was.
#[test]
fn what_is_in_the_way_is_refused() {
    let rib = |m: &mut BRepModel| boxed(m, [0.0; 3], [2.0, 6.0, 8.0]);
    let rails = |m: &BRepModel, s: SolidId| {
        [0.0, 2.0].map(|x| edge_between(m, s, Vector3::new(x, 0.0, 8.0), Vector3::new(x, 6.0, 8.0)))
    };
    // A hole through the rib, where near the top the round would cut it, and one
    // drilled into its end by the corner that goes.
    let through = |z: f64| (Vector3::new(-1.0, 3.0, z), Vector3::X, 0.5, 4.0);
    let blind = (Vector3::new(0.12, -1.0, 7.88), Vector3::Y, 0.08, 2.0);
    for ((from, along, radius, deep), fits) in
        [(through(7.3), false), (through(5.0), true), (blind, false)]
    {
        let mut m = BRepModel::new();
        let s = rib(&mut m);
        let GeometryId::Solid(drill) = TopologyBuilder::new(&mut m)
            .create_cylinder_3d(from, along, radius, deep)
            .unwrap()
        else {
            panic!("a drill")
        };
        let cut = BooleanOptions::default();
        let s = boolean_operation(&mut m, s, drill, BooleanOp::Difference, cut).unwrap();
        let before = volume(&m, s);
        let named = rails(&m, s);
        match over(&mut m, s, named, None) {
            Ok(_) => assert!(fits && m.certify_solid(s).is_sound()),
            Err(e) => {
                assert!(!fits && e.to_string().contains("another boundary"), "{e}");
                assert_eq!(volume(&m, s), before);
            }
        }
    }
    // A void under the top: whole below the round, or in what it takes away.
    for (lo, hi, fits) in [
        ([0.8, 2.0, 6.0], [1.2, 4.0, 7.5], true),
        ([0.2, 2.0, 7.0], [1.8, 4.0, 7.6], false),
    ] {
        let mut m = BRepModel::new();
        let s = rib(&mut m);
        let s = less(&mut m, s, lo, hi);
        let named = rails(&m, s);
        let made = over(&mut m, s, named, None);
        assert_eq!(made.is_ok(), fits, "{made:?}");
    }
    let mut m = BRepModel::new();
    let s = rib(&mut m);
    let [a, _] = rails(&m, s);
    // Two edges that meet, faces that meet, and a face too short for the round.
    let end = edge_between(
        &m,
        s,
        Vector3::new(0.0, 0.0, 8.0),
        Vector3::new(2.0, 0.0, 8.0),
    );
    assert!(over(&mut m, s, [a, end], Some(1.0)).is_err());
    let on = edges_of(&m, s);
    assert!(rails_between(&m, s, &on[&a]).is_err());
    let mut m = BRepModel::new();
    let flat = boxed(&mut m, [0.0; 3], [2.0, 6.0, 0.9]);
    let named = [0.0, 2.0].map(|x| {
        edge_between(
            &m,
            flat,
            Vector3::new(x, 0.0, 0.9),
            Vector3::new(x, 6.0, 0.9),
        )
    });
    let why = over(&mut m, flat, named, None).unwrap_err().to_string();
    assert!(why.contains("takes 1.0000 of edge"), "{why}");
    assert_eq!(edges_of(&m, flat).len(), 12);
    let corner = m.edges.get(named[0]).unwrap().start_vertex;
    assert!((position(&m, corner).z - 0.9).abs() < 1e-12);
}
