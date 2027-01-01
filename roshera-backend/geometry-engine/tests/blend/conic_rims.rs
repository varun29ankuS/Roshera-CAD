// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Conic rounds, and those that bend as their faces do, on rims that no straight edge or
//! turned section makes.
//!
//! A square hole in a ball: the plane of one of its walls cuts the ball in a circle, so the
//! round of that wall's rim is turned about the line through the ball's middle square to the
//! wall, and the walls beside it cut it off at either end. What it takes away is then an
//! integral over the section, each place of it `r` from that line as long as the arc of `r`
//! between the walls.

use super::bent_rims::simpson;
use super::changing_round::volume;
use super::mixed_corner::{boxed, edges_of, options, HOLLOW};
use super::rim_rides::combined;
use geometry_engine::math::Point3;
use geometry_engine::operations::boolean::BooleanOp;
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::section_round::Section;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const BALL: f64 = 10.0;
const HALF: f64 = 2.0;
const BACK: f64 = 0.6;

/// The ball with the hole, and the edge the ball and the wall at `x = HALF` meet in.
fn holed(m: &mut BRepModel) -> (SolidId, EdgeId) {
    let made = TopologyBuilder::new(m).create_sphere_3d(Point3::ORIGIN, BALL);
    let GeometryId::Solid(ball) = made.unwrap() else {
        panic!("a solid")
    };
    let hole = boxed(m, [-HALF, -HALF, 3.0], [HALF, HALF, 12.0]);
    let s = combined(m, ball, hole, BooleanOp::Difference);
    let on_rim = |e: &EdgeId| {
        let e = m.edges.get(*e).unwrap();
        (0..8).all(|i| {
            let p = e.evaluate(f64::from(i) / 8.0, &m.curves).unwrap();
            (p.x - HALF).abs() < 1e-9 && (p.distance(&Point3::ORIGIN) - BALL).abs() < 1e-6
        })
    };
    let found: Vec<EdgeId> = edges_of(m, s).into_keys().filter(on_rim).collect();
    assert_eq!(found.len(), 1);
    (s, found[0])
}

fn conic(rho: f64) -> FilletOptions {
    FilletOptions {
        section: Section::Conic { rho },
        reach: Some(BACK),
        ..options(FilletType::Constant(BACK), HOLLOW)
    }
}

/// What a conic of `rho` takes away, its section in the wall's normal `x` and the way `r` from
/// the line it is turned about.
fn gone(rho: f64) -> f64 {
    let rim = [HALF, (BALL * BALL - HALF * HALF).sqrt()];
    // As far back along the ball, and along the wall.
    let turn = 2.0 * (0.5 * BACK / BALL).asin();
    let on_ball = [
        rim[0] * turn.cos() + rim[1] * turn.sin(),
        rim[1] * turn.cos() - rim[0] * turn.sin(),
    ];
    let on_wall = [HALF, rim[1] - BACK];
    // The ball's tangent there comes to the wall here.
    let apex = [HALF, (BALL * BALL - on_ball[0] * HALF) / on_ball[1]];
    let w = rho / (1.0 - rho);
    let at = |t: f64| {
        let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * w * t * (1.0 - t), t * t);
        [0, 1].map(|k| (a * on_wall[k] + b * apex[k] + c * on_ball[k]) / (a + b + c))
    };
    let arc = |r: f64| 2.0 * r * (HALF / r).asin();
    simpson(400, 0.0, 1.0, |t| {
        let [x, low] = at(t);
        let step = 1e-5;
        let (a, b) = ((t - step).max(0.0), (t + step).min(1.0));
        let along = (at(b)[0] - at(a)[0]) / (b - a);
        simpson(20, low, (BALL * BALL - x * x).sqrt(), arc) * along
    })
}

#[test]
fn the_rim_of_a_square_hole_in_a_ball_takes_a_conic() {
    for rho in [0.35, 0.6, 0.7] {
        let mut m = BRepModel::new();
        let (s, rim) = holed(&mut m);
        let before = volume(&m, s);
        let made = fillet_edges(&mut m, s, vec![rim], conic(rho)).unwrap();
        assert_eq!(made.len(), 1);
        let told = m.certify_solid(s);
        assert!(told.is_sound(), "{rho}: {told:?}");
        let (got, want) = (before - volume(&m, s), gone(rho));
        assert!((got - want).abs() < 1e-4 * want, "{rho}: {got} for {want}");
    }
}

/// How much the lines across the face bend at the side `v` of it, at `u`.
fn bend_across(m: &BRepModel, face: u32, u: f64, v: f64) -> f64 {
    let surface = m.faces.get(face).unwrap().surface_id;
    let surface = m.surfaces.get(surface).unwrap();
    let ([from, to], _) = {
        let (u, v) = surface.parameter_bounds();
        ([u.0, u.1], v)
    };
    let at = surface.evaluate_full(from + (to - from) * u, v).unwrap();
    at.dv.cross(&at.dvv).magnitude() / at.dv.magnitude().powi(3)
}

/// The same rim with the section that bends as its faces do: not at all at the wall, as the
/// ball does at the ball, and about as much taken off as by the ball rolled along it.
#[test]
fn the_same_rim_takes_one_that_bends_as_its_faces_do() {
    let round = {
        let mut m = BRepModel::new();
        let (s, rim) = holed(&mut m);
        let before = volume(&m, s);
        let asked = options(FilletType::Constant(BACK), HOLLOW);
        fillet_edges(&mut m, s, vec![rim], asked).unwrap();
        before - volume(&m, s)
    };
    for center_radius in [None, Some(0.7)] {
        let mut m = BRepModel::new();
        let (s, rim) = holed(&mut m);
        let before = volume(&m, s);
        let asked = FilletOptions {
            section: Section::CurvatureContinuous { center_radius },
            ..options(FilletType::Constant(BACK), HOLLOW)
        };
        let made = fillet_edges(&mut m, s, vec![rim], asked).unwrap();
        assert_eq!(made.len(), 1);
        let told = m.certify_solid(s);
        assert!(told.is_sound(), "{center_radius:?}: {told:?}");
        for u in [0.2, 0.5, 0.8] {
            let mut ends = [0.0, 1.0].map(|v| bend_across(&m, made[0], u, v));
            ends.sort_by(f64::total_cmp);
            assert!(ends[0] < 1e-4, "{center_radius:?} {u}: {ends:?}");
            assert!((ends[1] - 1.0 / BALL).abs() < 1e-4, "{u}: {ends:?}");
            if let Some(radius) = center_radius {
                let middle = bend_across(&m, made[0], u, 0.5);
                assert!((middle * radius - 1.0).abs() < 1e-3, "{u}: {middle}");
            }
        }
        let gone = before - volume(&m, s);
        if center_radius.is_none() {
            assert!((gone - round).abs() < 2e-3 * round, "{gone} for {round}");
        }
    }
}

/// One that reaches past the wall's own foot is refused, and the part is as it was.
#[test]
fn one_that_reaches_too_far_is_refused() {
    let mut m = BRepModel::new();
    let (s, rim) = holed(&mut m);
    let before = volume(&m, s);
    let far = FilletOptions {
        reach: Some(7.5),
        ..conic(0.5)
    };
    fillet_edges(&mut m, s, vec![rim], far).unwrap_err();
    assert_eq!(volume(&m, s), before);
    assert!(m.certify_solid(s).is_sound());
}
