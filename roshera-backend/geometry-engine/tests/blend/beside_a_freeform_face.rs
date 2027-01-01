// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Blends beside a freeform face or ending on one: what comes out is on that
//! face, and takes away just what it should.

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::extrude::extrude_profile_regions;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::operations::{CommonOptions, OperationError};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

use super::bent_rims::simpson;
use super::rim_rides::{block, combined};
use geometry_engine::operations::boolean::BooleanOp;
use std::f64::consts::FRAC_PI_2;

fn prism(edges: Vec<ProfileEdge>) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    let s = extrude_profile_regions(
        &mut m,
        Point3::ORIGIN,
        Vector3::X,
        Vector3::Y,
        &[region],
        6.0,
        None,
        Tolerance::default(),
    )
    .expect("prism");
    (m, s)
}

fn line(start: [f64; 2], end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line { start, end }
}

/// A cubic with its two ends at the first and the last of `points`.
fn cubic(points: [[f64; 2]; 4]) -> ProfileEdge {
    ProfileEdge::Nurbs {
        degree: 3,
        control_points: points.to_vec(),
        weights: None,
        knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
    }
}

/// The edge whose middle is nearest to `at`.
fn edge_at(m: &BRepModel, at: Point3) -> EdgeId {
    m.edges
        .iter()
        .map(|(id, e)| {
            (
                e.evaluate(0.5, &m.curves).expect("middle").distance(&at),
                id,
            )
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("an edge")
        .1
}

fn chamfer(m: &mut BRepModel, s: SolidId, e: EdgeId, d: f64) -> Result<(), OperationError> {
    let options = ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(d),
        ..Default::default()
    };
    chamfer_edges(m, s, vec![e], options).map(|_| ())
}

fn fillet(m: &mut BRepModel, s: SolidId, e: EdgeId, r: f64) -> Result<(), OperationError> {
    let options = FilletOptions {
        fillet_type: FilletType::Constant(r),
        radius: r,
        ..Default::default()
    };
    fillet_edges(m, s, vec![e], options).map(|_| ())
}

fn volume(m: &mut BRepModel, s: SolidId) -> f64 {
    m.calculate_solid_volume(s).expect("volume")
}

/// Checks that `s` is sound and has `gone` less than the `before` it had.
fn check((m, s): (&mut BRepModel, SolidId), before: f64, gone: f64, what: &str) {
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{what}: {c:?}");
    let got = before - volume(m, s);
    assert!((got - gone).abs() < 1e-5 * gone, "{what}: {got} for {gone}");
}

/// Two walls that curve away from the edge they share: the set-back is measured
/// from the edge to each, and a straight step from it comes off them.
#[test]
fn a_chamfer_along_curved_walls_does_not_come_off_them() {
    let (mut m, s) = prism(vec![
        line([0.0, 4.0], [0.0, -4.0]),
        cubic([[0.0, -4.0], [6.0, -6.0], [14.0, -5.0], [20.0, 0.0]]),
        cubic([[20.0, 0.0], [14.0, 5.0], [6.0, 6.0], [0.0, 4.0]]),
    ]);
    let before = volume(&mut m, s);
    let e = edge_at(&m, Point3::new(20.0, 0.0, 3.0));
    chamfer(&mut m, s, e, 1.0).expect("chamfer");
    // One wall from its tip, `t` along it; the other is its mirror.
    let wall = |t: f64| {
        let u = 1.0 - t;
        let (a, b, c) = (3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        [
            u * u * u * 20.0 + a * 14.0 + b * 6.0,
            a * 5.0 + b * 6.0 + c * 4.0,
        ]
    };
    let far = |t: f64| (wall(t)[0] - 20.0).hypot(wall(t)[1]);
    let (mut low, mut high) = (0.0, 0.5);
    for _ in 0..60 {
        let middle = 0.5 * (low + high);
        if far(middle) < 1.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
    // The tip as far back as the flat, which is square to its middle.
    let slope = |t: f64| (wall(t + 1e-6)[0] - wall(t - 1e-6)[0]) / 2e-6;
    let half = simpson(400, 0.0, low, |t| -wall(t)[1] * slope(t));
    check((&mut m, s), before, 2.0 * half * 6.0, "a tip");
}

/// The other corners of a prism with one curved wall are between flat walls.
#[test]
fn a_blend_between_flat_walls_does_not_mind_a_curved_one() {
    let outline = || {
        vec![
            line([0.0, 0.0], [20.0, 0.0]),
            line([20.0, 0.0], [20.0, 10.0]),
            cubic([[20.0, 10.0], [14.0, 14.0], [6.0, 8.0], [0.0, 10.0]]),
            line([0.0, 10.0], [0.0, 0.0]),
        ]
    };
    let corner = Point3::new(20.0, 0.0, 3.0);
    let (mut m, s) = prism(outline());
    let before = volume(&mut m, s);
    let e = edge_at(&m, corner);
    chamfer(&mut m, s, e, 1.0).expect("chamfer");
    assert!((volume(&mut m, s) - (before - 0.5 * 6.0)).abs() < 1e-6);
    let (mut m, s) = prism(outline());
    let e = edge_at(&m, corner);
    fillet(&mut m, s, e, 1.0).expect("fillet");
    let off = (1.0 - std::f64::consts::PI / 4.0) * 6.0;
    assert!((volume(&mut m, s) - (before - off)).abs() < 1e-6);
}

/// A slab 20 by 16 whose top bends both ways.
fn slab_field() -> HeightField {
    HeightField {
        origin: Point3::ORIGIN,
        x_axis: Vector3::X,
        y_axis: Vector3::Y,
        size: [20.0, 16.0],
        knots_u: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        knots_v: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        heights: vec![
            vec![5.0, 9.0, 6.0],
            vec![8.0, 12.0, 7.0],
            vec![6.0, 9.0, 5.0],
        ],
    }
}

/// How high its top is.
fn slab_top(x: f64, y: f64) -> f64 {
    let of = |t: f64| [(1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t];
    let (u, v) = (of(x / 20.0), of(y / 16.0));
    let heights = slab_field().heights;
    let row = |i: usize| (0..3).map(|j| v[j] * heights[i][j]).sum::<f64>();
    (0..3).map(|i| u[i] * row(i)).sum()
}

/// What `deep` holds of the corner that a blend of `size` cuts off, by how far in it is
/// from the edge along either side. Across the corner, to where the blend is; by the angle
/// round it.
fn over_corner(round: bool, size: f64, deep: impl Fn(f64, f64) -> f64) -> f64 {
    simpson(200, 0.0, FRAC_PI_2, |t| {
        let x = size * (1.0 - t.cos());
        let to = if round {
            size * (1.0 - t.sin())
        } else {
            size - x
        };
        simpson(20, 0.0, to, |y| deep(x, y)) * size * t.sin()
    })
}

/// An upright edge that ends on a top bent both ways: neither a straight cut
/// nor a quarter circle lies on it, and the blend is cut off by the top.
#[test]
fn a_blend_does_not_end_off_a_curved_top() {
    for round in [false, true] {
        let mut m = BRepModel::new();
        let s =
            height_field_solid(&mut m, &slab_field(), &CommonOptions::default()).expect("solid");
        let before = volume(&mut m, s);
        let e = edge_at(&m, Point3::new(0.0, 0.0, 2.5));
        if round {
            fillet(&mut m, s, e, 2.0).expect("fillet");
        } else {
            chamfer(&mut m, s, e, 2.0).expect("chamfer");
        }
        let gone = over_corner(round, 2.0, slab_top);
        check(
            (&mut m, s),
            before,
            gone,
            if round { "round" } else { "flat" },
        );
    }
}

/// A post on that slab, flush with its front: past the post's upright edge the slab's own
/// edge goes on to where the blend of it ends.
#[test]
fn a_blend_of_a_flush_post_ends_on_the_curved_top() {
    const TALL: f64 = 16.0;
    for round in [false, true] {
        for (x, inward) in [(8.0, 1.0), (12.0, -1.0)] {
            let mut m = BRepModel::new();
            let slab = height_field_solid(&mut m, &slab_field(), &CommonOptions::default());
            let post = block(&mut m, [8.0, 0.0, 1.0], [4.0, 4.0, TALL - 1.0]);
            let s = combined(&mut m, slab.expect("slab"), post, BooleanOp::Union);
            let before = volume(&mut m, s);
            let foot = slab_top(x, 0.0);
            let e = edge_at(&m, Point3::new(x, 0.0, 0.5 * (foot + TALL)));
            let what = format!("round {round} at {x}");
            if round {
                fillet(&mut m, s, e, 1.2).unwrap_or_else(|e| panic!("{what}: {e}"));
            } else {
                chamfer(&mut m, s, e, 1.2).unwrap_or_else(|e| panic!("{what}: {e}"));
            }
            let above = |a: f64, b: f64| TALL - slab_top(x + inward * a, b);
            let gone = over_corner(round, 1.2, above);
            check((&mut m, s), before, gone, &what);
        }
    }
}

/// The rim of a prism on one smooth closed spline goes on past where that begins and ends:
/// rounded, and bevelled further down the wall than across the top, on whichever of its two
/// faces the first distance is given.
#[test]
fn the_rim_of_a_closed_spline_wall_has_no_end() {
    use std::f64::consts::{FRAC_PI_4, TAU};
    const HIGH: f64 = 6.0;
    let mut poles: Vec<[f64; 2]> = (0..10)
        .map(|k| {
            let t = TAU * f64::from(k) / 10.0;
            [14.0 * t.cos(), 8.0 * t.sin() + 5.0 * (2.0 * t).cos()]
        })
        .collect();
    poles.extend_from_within(..3);
    let outline = || {
        vec![ProfileEdge::Nurbs {
            degree: 3,
            control_points: poles.clone(),
            weights: None,
            knots: (0..17).map(f64::from).collect(),
        }]
    };
    // A point of it and the way there, `t` from 0 to 10.
    let at = |t: f64| {
        let k = (t.floor() as usize).min(9);
        let (u, p) = (t - k as f64, &poles[k..k + 4]);
        let v = 1.0 - u;
        let b = [
            v * v * v / 6.0,
            (3.0 * u * u * u - 6.0 * u * u + 4.0) / 6.0,
            (-3.0 * u * u * u + 3.0 * u * u + 3.0 * u + 1.0) / 6.0,
            u * u * u / 6.0,
        ];
        let d = [
            -v * v / 2.0,
            (3.0 * u * u - 4.0 * u) / 2.0,
            (-3.0 * u * u + 2.0 * u + 1.0) / 2.0,
            u * u / 2.0,
        ];
        let sum = |w: [f64; 4], i: usize| (0..4).map(|j| w[j] * p[j][i]).sum::<f64>();
        ([sum(b, 0), sum(b, 1)], [sum(d, 0), sum(d, 1)])
    };
    let all = |f: &dyn Fn(f64) -> f64| -> f64 {
        (0..10)
            .map(|k| simpson(400, f64::from(k), f64::from(k) + 1.0 - 1e-12, f))
            .sum()
    };
    let long = all(&|t| at(t).1[0].hypot(at(t).1[1]));
    let area = all(&|t| 0.5 * (at(t).0[0] * at(t).1[1] - at(t).0[1] * at(t).1[0]));
    // What it takes, by the area of its section and that section's moment about the wall.
    let taken = |section: f64, moment: f64| section * long - TAU * moment;
    let top_edge = |m: &BRepModel| {
        let high = |e: &geometry_engine::primitives::edge::Edge, f: f64| {
            e.evaluate(f, &m.curves).expect("a point").z > HIGH - 1e-6
        };
        let rims = m.edges.iter().filter(|(_, e)| high(e, 0.0) && high(e, 0.3));
        rims.map(|(id, _)| id).collect::<Vec<EdgeId>>()
    };
    let (mut m, s) = prism(outline());
    let before = volume(&mut m, s);
    assert!((before - area * HIGH).abs() < 1e-6 * before, "{before}");
    let options = FilletOptions {
        fillet_type: FilletType::Constant(1.0),
        radius: 1.0,
        ..Default::default()
    };
    let rim = top_edge(&m);
    fillet_edges(&mut m, s, rim, options).expect("round");
    let gone = taken(1.0 - FRAC_PI_4, 5.0 / 6.0 - FRAC_PI_4);
    check((&mut m, s), before, gone, "rounded");
    let down = 3f64.sqrt();
    for on_top in [true, false] {
        let (mut m, s) = prism(outline());
        let rim = top_edge(&m);
        let e = rim[0];
        let first = m.faces.iter().find(|(_, f)| {
            let surface = m.surfaces.get(f.surface_id).expect("a surface");
            let around = m.loops.get(f.outer_loop).expect("a loop");
            around.edges.contains(&e) && (surface.type_name() == "Plane") == on_top
        });
        let first = first.map(|(id, _)| id);
        let (one, other) = if on_top { (1.0, down) } else { (down, 1.0) };
        let options = ChamferOptions {
            chamfer_type: ChamferType::TwoDistances(one, other),
            distance1: one,
            distance2: other,
            symmetric: false,
            first_faces: [(e, first.expect("its first face"))].into(),
            ..Default::default()
        };
        chamfer_edges(&mut m, s, rim, options).expect("bevel");
        let gone = taken(down / 2.0, down / 6.0);
        check((&mut m, s), before, gone, "bevelled");
    }
}

/// A bevel's line across the top stands still where it is as far in as the outline bends, and
/// past that it would fold over: one just under is made, and one a hair over is refused.
#[test]
fn a_bevel_wider_than_the_outline_bends_is_refused() {
    use std::f64::consts::TAU;
    const HIGH: f64 = 6.0;
    let mut poles: Vec<[f64; 2]> = (0..12)
        .map(|k| {
            let t = TAU * f64::from(k) / 12.0;
            [6.0 * t.cos(), 3.0 * t.sin()]
        })
        .collect();
    // How it bends at the end of its long axis: a cubic's first and second derivative there.
    let [before, tip, after] = [poles[11], poles[0], poles[1]];
    let across = 0.5 * (after[1] - before[1]);
    let bends = across * across / (2.0 * tip[0] - before[0] - after[0]);
    poles.extend_from_within(..3);
    for (d, made) in [(bends - 0.05, true), (bends + 0.0005, false)] {
        let (mut m, s) = prism(vec![ProfileEdge::Nurbs {
            degree: 3,
            control_points: poles.clone(),
            weights: None,
            knots: (0..19).map(f64::from).collect(),
        }]);
        let high = |e: &geometry_engine::primitives::edge::Edge, f: f64| {
            e.evaluate(f, &m.curves).expect("a point").z > HIGH - 1e-6
        };
        let rims = m.edges.iter().filter(|(_, e)| high(e, 0.0) && high(e, 0.3));
        let rim: Vec<EdgeId> = rims.map(|(id, _)| id).collect();
        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(d),
            distance1: d,
            distance2: d,
            ..Default::default()
        };
        let got = chamfer_edges(&mut m, s, rim, options);
        assert_eq!(got.is_ok(), made, "{d} of {bends}: {got:?}");
    }
}
