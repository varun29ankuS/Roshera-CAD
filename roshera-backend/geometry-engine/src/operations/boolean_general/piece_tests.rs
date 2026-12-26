// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::arrange::interior_points;
use super::super::surface::Frame;
use super::*;
use crate::primitives::curve::Circle;
use std::f64::consts::PI;

const MAJOR: f64 = 10.0;
const MINOR: f64 = 3.0;

fn on_ring(u: f64, v: f64) -> Point3 {
    let r = MAJOR + MINOR * v.cos();
    Point3::new(r * u.cos(), r * u.sin(), MINOR * v.sin())
}

/// The circle round the tube at `u`, from `v0` to `v1`.
fn round_tube(u: f64, v0: f64, v1: f64) -> PieceShape {
    let way = Vector3::new(u.sin(), -u.cos(), 0.0);
    let c = Circle::new(
        Point3::new(MAJOR * u.cos(), MAJOR * u.sin(), 0.0),
        way,
        MINOR,
    )
    .unwrap();
    // Where the circle's own parameter starts, and which way it runs.
    let v_at = |t: f64| {
        let p = c.point_at(t).unwrap();
        p.z.atan2(p.x.hypot(p.y) - MAJOR)
    };
    let (start, next) = (v_at(0.0), v_at(0.01));
    let step = (next - start + PI).rem_euclid(2.0 * PI) - PI;
    let turns = |v: f64| (v - start) * 0.01 / step;
    let (a, b) = (turns(v0), turns(v1));
    let whole = a.min(b).floor();
    let (a, b) = (a - whole, b - whole);
    let shape = PieceShape::from_curve(&c, (a.min(b), a.max(b)), 100.0).unwrap();
    let from = if a < b { v0 } else { v1 };
    assert!(shape.samples[0].distance(&on_ring(u, from)) < 1e-9);
    shape
}

/// A strip of a ring between two circles round its tube nearer each other
/// than their chords stand off them, one of them in two pieces: drawn along
/// its arcs, every point found inside it is. By the chords, not every one.
#[test]
fn a_thin_strip_of_a_ring_has_points_inside_it() {
    // The one in two pieces is the inner one.
    let (u, w) = (1.0, -1e-4);
    let (v0, vm, v1) = (0.2, 0.5, 1.6);
    let frame = Frame {
        origin: Point3::ORIGIN,
        x: Vector3::X,
        y: Vector3::Y,
        z: Vector3::Z,
    };
    let points = [
        on_ring(u, v0),
        on_ring(u, v1),
        on_ring(u + w, v1),
        on_ring(u + w, vm),
        on_ring(u + w, v0),
    ];
    let shapes = [
        round_tube(u, v0, v1),
        PieceShape::line(points[1], points[2]),
        round_tube(u + w, vm, v1),
        round_tube(u + w, v0, vm),
        PieceShape::line(points[4], points[0]),
    ];
    let geo = ChartGeo {
        chart: Chart::torus(frame, MAJOR, MINOR, 0.0),
        shapes: &shapes,
        points: &points,
    };
    let half = |piece: usize| {
        let (from, to) = (piece, (piece + 1) % 5);
        let begins = shapes[piece].samples[0].distance(&points[from]) < 1e-9;
        Half {
            piece,
            from,
            to,
            fwd: begins,
        }
    };
    let lp: Vec<Half> = (0..5).map(half).collect();
    let (least, most) = (
        geo.chart.torus_image(u + w, 0.0).magnitude(),
        geo.chart.torus_image(u, 0.0).magnitude(),
    );
    let inside = |poly: Vec<Vector2>| {
        let found = interior_points(&[poly]);
        let held = |q: &Vector2| q.magnitude() > least && q.magnitude() < most;
        (found.iter().filter(|(q, _)| held(q)).count(), found.len())
    };
    let (held, all) = inside(followed_polygon(&geo, &lp));
    assert!(held > 0 && held == all, "{held} of {all}");
    let (held, all) = inside(loop_polygon(&geo, &lp));
    assert!(held < all, "by its chords {held} of {all}");
}
