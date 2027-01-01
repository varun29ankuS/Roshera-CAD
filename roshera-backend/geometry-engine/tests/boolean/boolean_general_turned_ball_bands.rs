// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rings with a band of a ball on them, turned about axes of every direction. The band
//! may lie across the ball's widest circle, and so hold the poles the ball would have
//! about another axis. What is in the middle of a ring is not in the ring.

use std::f64::consts::{PI, TAU};

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{boolean, GeneralBooleanError};
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions_strict;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::surface::Sphere;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::queries::point::{classify_points, PointClass};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

const BALL: f64 = 8.0;

/// Between the heights `lo` and `hi` about `axis`: what lies from the ball to a rod of
/// radius `other`, outside the ball or inside it.
fn ring(m: &mut BRepModel, axis: Vector3, [lo, hi]: [f64; 2], other: f64) -> u32 {
    let on = |z: f64| (BALL * BALL - z * z).sqrt();
    let (from, to) = (lo.atan2(on(lo)), hi.atan2(on(hi)));
    let line = |start, end| ProfileEdge::Line { start, end };
    let edges = vec![
        ProfileEdge::Arc {
            center: [0.0, 0.0],
            radius: BALL,
            start_angle: from,
            end_angle: to,
            ccw: true,
        },
        line([on(hi), hi], [other, hi]),
        line([other, hi], [other, lo]),
        line([other, lo], [on(lo), lo]),
    ];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    let across = axis.perpendicular().normalize().unwrap();
    let (at, up) = (Point3::ORIGIN, [0.0, 1.0]);
    let tol = Tolerance::default();
    revolve_profile_regions_strict(m, at, across, axis, &[region], [0.0; 2], up, TAU, 32, tol)
        .unwrap()
}

fn boxed(m: &mut BRepModel, size: [f64; 3], middle: Vector3) -> u32 {
    let made = TopologyBuilder::new(m).create_box_3d(size[0], size[1], size[2]);
    let GeometryId::Solid(id) = made.unwrap() else {
        panic!("a solid")
    };
    let to = Matrix4::from_translation(&middle);
    transform_solid(m, id, to, TransformOptions::default()).unwrap();
    id
}

/// What the box and the ring have in common.
fn common(m: &mut BRepModel, ring: u32, cube: u32) -> f64 {
    let op = BooleanOp::Intersection;
    match boolean(m, ring, cube, op, BooleanOptions::default()) {
        Ok(s) => m.calculate_solid_volume(s).unwrap(),
        Err(GeneralBooleanError::EmptyResult) => 0.0,
        Err(e) => panic!("{e}"),
    }
}

/// Where the ball of a part has its poles by its own surface: about the axis it was
/// turned about, or, as in a file from elsewhere, not.
#[derive(Clone, Copy, Debug)]
enum Poles {
    Own,
    Elsewhere,
}

#[test]
fn the_middle_of_a_ring_is_outside_it_about_any_axis() {
    let axes = [
        Vector3::X,
        Vector3::Y,
        Vector3::Z,
        -Vector3::X,
        Vector3::new(1.0, 2.0, 3.0).normalize().unwrap(),
    ];
    let mut wrong = Vec::new();
    // Each way of lying across the widest circle, outside the ball and in it.
    let cases = [
        ([-1.0, 0.5], 9.0, Poles::Own),
        ([-0.24, 0.1], 7.0, Poles::Elsewhere),
        ([0.2, 0.6], 9.0, Poles::Elsewhere),
    ];
    for axis in axes {
        for (heights, other, poles) in cases {
            let mut m = BRepModel::new();
            let s = ring(&mut m, axis, heights, other);
            if let Poles::Elsewhere = poles {
                let balls: Vec<(u32, Sphere)> = m
                    .surfaces
                    .iter()
                    .filter_map(|(id, s)| s.as_any().downcast_ref::<Sphere>().map(|s| (id, *s)))
                    .collect();
                assert_eq!(balls.len(), 1);
                for (id, ball) in balls {
                    let way = ball.ref_dir + ball.north_dir * 0.3;
                    let turned =
                        Sphere::with_orientation(ball.center, ball.radius, ball.north_dir, way);
                    m.surfaces.replace(id, Box::new(turned.unwrap()));
                }
            }
            let what = format!("{axis:?} {heights:?} {other} {poles:?}");
            let cube = boxed(&mut m, [2.0; 3], axis * 0.1);
            let got = common(&mut m, s, cube);
            if got != 0.0 {
                wrong.push(format!("{what}: {got} of the middle"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// All of the ring is in a box round it, and half of it in half of the box.
#[test]
fn a_box_takes_what_is_in_it_of_a_ring_about_any_axis() {
    for axis in [Vector3::X, Vector3::Y, Vector3::Z] {
        let [lo, hi] = [-1.0, 0.5];
        // A rod of radius 9 less the ball between the heights.
        let ball = BALL * BALL * (hi - lo) - (hi * hi * hi - lo * lo * lo) / 3.0;
        let whole = PI * (81.0 * (hi - lo) - ball);
        let aside = axis.perpendicular().normalize().unwrap();
        for (far, want) in [(0.0, whole), (20.0, 0.5 * whole)] {
            let mut m = BRepModel::new();
            let s = ring(&mut m, axis, [lo, hi], 9.0);
            let cube = boxed(&mut m, [40.0; 3], aside * far);
            let got = common(&mut m, s, cube);
            assert!(
                (got - want).abs() < 1e-8 * want,
                "{axis:?} {far}: {got} for {want}"
            );
        }
    }
}

/// A length of what a small ball fills between a big one and a wall. Along both sides it
/// runs out to nothing, and at each end those sides come to a tip: what is nearest to
/// many a point beside it, and tells nothing of its side.
#[test]
fn every_point_beside_a_tip_has_a_side() {
    let (r, wall, half) = (0.35, 1.5, 1.5);
    let mid = wall + r;
    let off = ((BALL + r).powi(2) - mid * mid).sqrt();
    let on = (BALL * BALL - wall * wall).sqrt();
    let touch = [off * BALL / (BALL + r), mid * BALL / (BALL + r)];
    let about = |c: [f64; 2], p: [f64; 2]| (p[1] - c[1]).atan2(p[0] - c[0]);
    let foot = [off, mid];
    let edges = vec![
        ProfileEdge::Line {
            start: [on, wall],
            end: [off, wall],
        },
        ProfileEdge::Arc {
            center: foot,
            radius: r,
            start_angle: about(foot, [off, wall]),
            end_angle: about(foot, touch),
            ccw: false,
        },
        ProfileEdge::Arc {
            center: [0.0, 0.0],
            radius: BALL,
            start_angle: about([0.0, 0.0], touch),
            end_angle: about([0.0, 0.0], [on, wall]),
            ccw: false,
        },
    ];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(edges),
        holes: Vec::new(),
    };
    let mut m = BRepModel::new();
    let (at, across, axis) = (Point3::ORIGIN, Vector3::Z, -Vector3::X);
    let (up, tol) = ([0.0, 1.0], Tolerance::default());
    let ring = revolve_profile_regions_strict(
        &mut m,
        at,
        across,
        axis,
        &[region],
        [0.0; 2],
        up,
        TAU,
        32,
        tol,
    )
    .unwrap();
    let cube = boxed(
        &mut m,
        [10.0, 2.0 * half, 12.0],
        Vector3::new(0.0, 0.0, 6.0),
    );
    let op = BooleanOp::Intersection;
    let piece = boolean(&mut m, ring, cube, op, BooleanOptions::default()).unwrap();
    let inside = |p: Point3| {
        let (along, out) = (-p.x, p.y.hypot(p.z));
        let ball = (off - out).hypot(mid - along) < r;
        // On the ball's side of its centre and the wall's.
        let corner = along > wall
            && p.magnitude() > BALL
            && out < off
            && (out - off) * (touch[1] - mid) < (along - mid) * (touch[0] - off) + 1e-12;
        corner && !ball && p.y.abs() < half && p.z > 0.0
    };
    // A lattice askew to it: near its ends, and far round it.
    let mut points = Vec::new();
    for i in 0..12 {
        for j in 0..12 {
            for k in 0..12 {
                let f = |n: i32, by: f64| (f64::from(n) + 0.37 * by) / 12.0;
                points.push(Point3::new(
                    -1.95 + 0.6 * f(i, 1.0),
                    -2.05 + 0.65 * f(j, 1.3),
                    7.45 + 0.7 * f(k, 0.7),
                ));
                points.push(Point3::new(
                    -6.0 + 12.0 * f(i, 0.9),
                    -6.0 + 12.0 * f(j, 1.1),
                    -2.0 + 14.0 * f(k, 0.8),
                ));
            }
        }
    }
    let told = classify_points(&m, piece, &points, 1e-6);
    let mut held = 0;
    let wrong: Vec<_> = points
        .iter()
        .zip(told)
        .filter(|&(&p, class)| {
            held += usize::from(inside(p));
            let want = if inside(p) {
                PointClass::Inside
            } else {
                PointClass::Outside
            };
            class != want
        })
        .collect();
    assert!(held > 5, "{held}");
    let some = &wrong[..wrong.len().min(8)];
    assert!(
        wrong.is_empty(),
        "{} of {}: {some:?}",
        wrong.len(),
        points.len()
    );
}
