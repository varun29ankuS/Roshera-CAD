//! A turned wall's patch and circles, held to the surface it was read from.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::carrier::{Carrier, Patch};
use super::super::sheet_draw::SheetGeo;
use super::*;
use crate::math::Vector2;
use crate::primitives::surface::Surface;

fn wall(angle: f64) -> SurfaceOfRevolution {
    let at = |x: f64, z: f64| Point3::new(1.0 + x, 2.0, z);
    let profile = NurbsCurve::new(
        3,
        vec![
            at(9.0, 0.0),
            at(13.0, 2.0),
            at(6.0, 5.0),
            at(11.0, 8.0),
            at(8.0, 11.0),
        ],
        vec![1.0, 1.5, 0.75, 1.0, 1.0],
        vec![0.0, 0.0, 0.0, 0.0, 0.4, 1.0, 1.0, 1.0, 1.0],
    )
    .unwrap();
    let origin = Point3::new(1.0, 2.0, -3.0);
    SurfaceOfRevolution::new(origin, Vector3::Z, Box::new(profile), angle).unwrap()
}

#[test]
fn the_patch_of_a_turned_wall_is_the_wall() {
    for angle in [TAU, 2.0, 0.5 * TAU] {
        let s = wall(angle);
        let sheet = TurnedWall::read(&s).unwrap().sheet().unwrap();
        for (i, j) in (0..=12).flat_map(|i| (0..=24).map(move |j| (i, j))) {
            let uv = Vector2::new(i as f64 / 12.0, j as f64 / 24.0);
            let (at, du, dv) = sheet.jet(uv);
            // The same profile point, turned by what the patch's own point is.
            let arm = at - Point3::new(1.0, 2.0, at.z);
            let turn = arm.y.atan2(arm.x).rem_euclid(TAU);
            let turn = if angle == TAU || turn <= angle + 1e-9 {
                turn
            } else {
                0.0
            };
            let own = s.evaluate_full(uv.x, turn).unwrap();
            assert!(at.distance(&own.position) < 1e-11, "{uv:?}: {at:?}");
            assert!(du.cross(&dv).normalize().unwrap().dot(&own.normal) > 1.0 - 1e-9);
        }
    }
}

#[test]
fn what_shares_the_axis_leaves_circles() {
    let s = wall(TAU);
    let w = TurnedWall::read(&s).unwrap();
    let centre = Point3::new(1.0, 2.0, 5.0);
    for (on, least) in [
        (AnalyticSurface::plane(centre, Vector3::Z).unwrap(), 1),
        (
            AnalyticSurface::cylinder(centre, -Vector3::Z, 9.3).unwrap(),
            2,
        ),
    ] {
        let got = w.meets(&on).unwrap().unwrap().curves;
        assert!(got.len() >= least, "{}: {}", on.kind(), got.len());
        for (c, (lo, hi)) in &got {
            for k in 0..=16 {
                let p = c
                    .as_curve()
                    .point_at(lo + (hi - lo) * k as f64 / 16.0)
                    .unwrap();
                assert!(
                    on.distance(p) < 1e-9,
                    "{} off by {}",
                    on.kind(),
                    on.distance(p)
                );
                let near = s
                    .closest_point(&p, crate::math::Tolerance::default())
                    .unwrap();
                assert!(s.point_at(near.0, near.1).unwrap().distance(&p) < 1e-6);
            }
        }
    }
    // Aslant, or beside the axis: no closed form, and it says so.
    let aslant = AnalyticSurface::plane(centre, Vector3::new(0.0, 0.1, 1.0)).unwrap();
    let beside = AnalyticSurface::cylinder(centre + Vector3::X, Vector3::Z, 9.3).unwrap();
    assert!(w.meets(&aslant).unwrap().is_none());
    assert!(w.meets(&beside).unwrap().is_none());
}

/// A ray through a wall that closes on itself meets it once at each side, the
/// line it closes along as well.
#[test]
fn a_ray_meets_a_closed_wall_once_where_it_closes() {
    let sheet = TurnedWall::read(&wall(TAU)).unwrap().sheet().unwrap();
    for y in [0.0, 1e-3, -1e-3, 0.7, -0.7] {
        let from = Point3::new(1.0, 2.0 + y, 4.0);
        let met = sheet.met_by(from, Vector3::X, 1e-5).unwrap();
        let ahead = met.iter().filter(|m| m.t > 0.0).count();
        assert_eq!(ahead, 1, "at {y} from the seam: {met:?}");
    }
}

/// The same just where it closes, wherever rounding puts the ray.
#[test]
fn a_ray_through_the_seam_meets_it_once() {
    let sheet = TurnedWall::read(&wall(TAU)).unwrap().sheet().unwrap();
    for k in 0..200 {
        let from = Point3::new(1.0, 2.0, 0.5 + 0.05 * f64::from(k));
        for y in [0.0, 1e-16, -1e-16, 1e-15, -1e-15] {
            let way = Vector3::new(1.0, y, 0.0);
            let met = sheet.met_by(from, way, 1e-5).unwrap();
            let ahead = met.iter().filter(|m| m.t > 0.0).count();
            assert_eq!(ahead, 1, "from {from:?} along {way:?}: {met:?}");
        }
    }
}

/// Once round is the same place again, and a foot is followed over the seam.
#[test]
fn a_closed_wall_goes_on_where_it_closes() {
    let sheet = TurnedWall::read(&wall(TAU)).unwrap().sheet().unwrap();
    for (u, v) in [(0.2, 0.03), (0.5, 0.3), (0.9, 0.97)] {
        let at = sheet.point(Vector2::new(u, v));
        for turns in [-1.0, 1.0] {
            let again = Vector2::new(u, v + turns);
            assert!(sheet.point(again).distance(&at) < 1e-12);
            assert!(Carrier::holds(&sheet, again));
        }
        for near in [v - 0.05, v + 0.05] {
            let foot = Carrier::image(&sheet, at, Vector2::new(u, near)).unwrap();
            assert!(sheet.point(foot).distance(&at) < 1e-9, "{v} from {near}");
        }
    }
}

/// Drawn round, a place and its parameters are each other's, on either side.
#[test]
fn a_closed_wall_is_drawn_in_a_ring() {
    let sheet = TurnedWall::read(&wall(TAU)).unwrap().sheet().unwrap();
    for mirrored in [false, true] {
        let geo = SheetGeo::new(&sheet, mirrored, std::iter::empty()).unwrap();
        for (u, v) in [(0.0, 0.1), (0.5, 0.6), (1.0, 0.99)] {
            let q = geo.place(Vector2::new(u, v));
            let back = geo.params(q);
            assert!((back.x - u).abs() < 1e-12 && (back.y - v).abs() < 1e-12);
        }
        let (a, b) = (
            geo.place(Vector2::new(0.3, 0.0)),
            geo.place(Vector2::new(0.3, 1.0)),
        );
        assert!((a - b).magnitude() < 1e-12);
        // Its material's side: `u` then `v` turns left, or right where the
        // face looks against the wall.
        let o = geo.place(Vector2::new(0.5, 0.25));
        let (du, dv) = (
            geo.place(Vector2::new(0.51, 0.25)) - o,
            geo.place(Vector2::new(0.5, 0.26)) - o,
        );
        assert_eq!(du.x * dv.y - du.y * dv.x > 0.0, !mirrored);
    }
}
