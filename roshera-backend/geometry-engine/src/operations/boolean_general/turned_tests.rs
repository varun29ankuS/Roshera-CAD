//! Revolved faces a tool passes by, and ones it does not: every "clear" is
//! held to the distance of the face's own points.

use super::*;
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::primitives::curve::{Circle, Curve, Line};
use crate::primitives::surface::Surface;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::cell::Cell;

const M: f64 = 10.0 * tol::BAND;

/// A rod about `at` along `along`, and its box.
fn rod(at: Point3, along: Vector3, radius: f64) -> Against {
    let far = Vector3::new(1e3, 1e3, 1e3);
    Against {
        on: AnalyticSurface::cylinder(at, along, radius).unwrap(),
        bbox: (Point3::ZERO - far, Point3::ZERO + far),
        margin: M,
        left: Cell::new(standoff::WORK),
    }
}

/// A round tube's surface: the circle of radius `tube` at `ring` from the
/// `z` axis, in the plane of angle `at` about it, from `u` to `u + part` of
/// its turn.
fn tube(ring: f64, tube: f64, at: f64, u: f64, part: f64) -> SurfaceOfRevolution {
    let out = Vector3::new(at.cos(), at.sin(), 0.0);
    let across = Vector3::new(at.sin(), -at.cos(), 0.0);
    let circle = Arc {
        center: Point3::ZERO + out * ring,
        normal: across,
        x_axis: out,
        radius: tube,
        start_angle: u,
        sweep_angle: part,
        ..Arc::new(Point3::ZERO, Vector3::Z, 1.0, 0.0, 1.0).unwrap()
    };
    let profile: Box<dyn Curve> = if part >= TAU {
        Box::new(Circle::from_arc(circle))
    } else {
        Box::new(circle)
    };
    SurfaceOfRevolution::new(Point3::ZERO, Vector3::Z, profile, TAU).unwrap()
}

/// The four edges of the face between parameters `u` of the profile and
/// angles `v`.
fn rim(s: &SurfaceOfRevolution, u: (f64, f64), v: (f64, f64)) -> Vec<Box<dyn Curve>> {
    let profile = s.profile_curve.as_any();
    let own = profile
        .downcast_ref::<Circle>()
        .map_or_else(|| profile.downcast_ref::<Arc>().unwrap(), Circle::arc);
    let spun = |w: Vector3, a: f64| {
        Vector3::new(
            w.x * a.cos() - w.y * a.sin(),
            w.x * a.sin() + w.y * a.cos(),
            w.z,
        )
    };
    let mut out: Vec<Box<dyn Curve>> = Vec::new();
    for a in [v.0, v.1] {
        out.push(Box::new(Arc {
            center: Point3::ZERO + spun(own.center - Point3::ZERO, a),
            normal: spun(own.normal, a),
            x_axis: spun(own.x_axis, a),
            start_angle: own.start_angle + own.sweep_angle * u.0,
            sweep_angle: own.sweep_angle * (u.1 - u.0),
            ..own.clone()
        }));
    }
    for t in [u.0, u.1] {
        let p = s.point_at(t, 0.0).unwrap();
        let r = p.x.hypot(p.y);
        if r > 1e-9 {
            let from = p.y.atan2(p.x) + v.0;
            let c = Point3::new(0.0, 0.0, p.z);
            out.push(Box::new(
                Arc::new(c, Vector3::Z, r, from, v.1 - v.0).unwrap(),
            ));
        }
    }
    out
}

fn area(s: &SurfaceOfRevolution, u: (f64, f64), v: (f64, f64)) -> f64 {
    let n = 400;
    let h = (u.1 - u.0) / f64::from(n);
    (0..n)
        .map(|k| {
            let e = s
                .evaluate_full(u.0 + h * (f64::from(k) + 0.5), 0.0)
                .unwrap();
            e.du.cross(&e.dv).magnitude() * h * (v.1 - v.0)
        })
        .sum()
}

fn clear(
    s: &SurfaceOfRevolution,
    u: (f64, f64),
    v: (f64, f64),
    measured: Option<f64>,
    face: &Against,
) -> bool {
    let edges = rim(s, u, v);
    let runs: Vec<Run<'_>> = edges.iter().map(|c| (c.as_ref(), (0.0, 1.0))).collect();
    turned_clear(s, &runs, 0.0, || measured, face)
}

/// The least distance of the face's own points from the rod.
fn gap(s: &SurfaceOfRevolution, u: (f64, f64), v: (f64, f64), face: &Against) -> f64 {
    let n = 60;
    let at = |r: (f64, f64), k: i32| r.0 + (r.1 - r.0) * f64::from(k) / f64::from(n);
    (0..=n)
        .flat_map(|i| (0..=n).map(move |j| (i, j)))
        .map(|(i, j)| face.on.distance(s.point_at(at(u, i), at(v, j)).unwrap()))
        .fold(f64::INFINITY, f64::min)
}

const ALL: (f64, f64) = (0.0, 1.0);

/// A corner blend, a quarter of a turn: a drill through the other side of the
/// turn is clear of it, one through it is not.
#[test]
fn a_drill_through_the_rest_of_the_turn_is_clear() {
    let s = tube(10.0, 3.0, 0.4, 0.0, 0.5 * PI);
    let v = (0.0, 0.5 * PI);
    let drill = |a: f64| {
        rod(
            Point3::new(12.0 * a.cos(), 12.0 * a.sin(), 0.0),
            Vector3::Z,
            1.0,
        )
    };
    for a in [2.4, 3.5, 5.0, 6.2] {
        assert!(clear(&s, ALL, v, None, &drill(a)), "drill at {a}");
    }
    for a in [0.4, 1.0, 1.9] {
        assert!(!clear(&s, ALL, v, None, &drill(a)), "drill at {a}");
    }
}

/// On a whole ring only the face's area tells the patch from the rest.
#[test]
fn a_patch_of_a_whole_ring_is_told_from_the_rest_by_its_area() {
    let s = tube(10.0, 3.0, 0.0, 0.0, TAU);
    let (u, v) = ((0.1, 0.3), (0.2, 1.3));
    let through = rod(Point3::new(-10.0, 0.0, 0.0), Vector3::Z, 1.0);
    let patch = area(&s, u, v);
    let ring = area(&s, ALL, (0.0, TAU));
    assert!(clear(&s, u, v, Some(patch), &through));
    assert!(!clear(&s, u, v, Some(ring - patch), &through));
    assert!(!clear(&s, u, v, None, &through));
}

/// A narrow belt goes all the way round a ring: a rod down the ring's middle
/// line stands inside the tube, clear of the belt and not of the ring.
#[test]
fn a_belt_round_a_ring_is_told_from_the_rest_of_its_profile() {
    let s = tube(10.0, 3.0, 0.0, 0.0, TAU);
    let (u, v) = ((0.02, 0.1), (0.0, TAU));
    let axle = rod(Point3::ZERO, Vector3::Z, 7.5);
    let belt = area(&s, u, v);
    assert!(clear(&s, u, v, Some(belt), &axle));
    assert!(!clear(&s, u, v, Some(area(&s, ALL, v) - belt), &axle));
    assert!(!clear(&s, (0.4, 0.6), v, Some(belt), &axle));
}

/// Past the edges of a belt round half a ring, the surface runs out at a rim
/// of its own on either side: neither side is the face's, with no area asked.
#[test]
fn a_belt_between_a_surfaces_own_rims_is_not_what_lies_past_it() {
    let s = tube(10.0, 3.0, 0.0, 0.0, PI);
    for radius in [12.5, 7.3] {
        let face = rod(Point3::ZERO, Vector3::Z, radius);
        assert!(clear(&s, (0.4, 0.6), (0.0, TAU), None, &face), "{radius}");
    }
}

/// A belt 10 wide of a profile 960 in radius: the window is found to a share
/// of the belt, not of the profile (CADGenBench part 147).
#[test]
fn a_belt_is_found_on_a_profile_far_larger_than_it() {
    let s = tube(1000.0, 960.0, 0.0, 0.0, TAU);
    let at = |z: f64| 0.5 - z / (TAU * 960.0);
    let (u, v) = ((at(20.0), at(10.0)), (0.0, TAU));
    let belt = area(&s, u, v);
    let across = |z: f64| rod(Point3::new(0.0, 0.0, z), Vector3::X, 5.0);
    assert!(clear(&s, u, v, Some(belt), &across(0.0)));
    assert!(clear(&s, u, v, Some(belt), &across(30.0)));
    assert!(!clear(&s, u, v, Some(belt), &across(7.0)));
}

/// The margin is a distance, and holds up to the face's own edge.
#[test]
fn a_belt_is_clear_from_just_past_the_margin() {
    // The outermost quarter of the tube each way: 13 at its middle.
    let s = tube(10.0, 3.0, 0.7, -0.25 * PI, 0.5 * PI);
    for (gap, want) in [(0.999 * M, false), (1.001 * M, true)] {
        let bore = rod(Point3::ZERO, Vector3::Z, 13.0 + gap);
        assert_eq!(clear(&s, ALL, (0.0, 1.2), None, &bore), want, "{gap}");
    }
}

/// A hyperboloid spun from a line that leans round the axis, and a face of it
/// whose one side leans the other way: the face's first corner is reached by
/// turning the profile's top further back than the wedge the face fills.
#[test]
fn a_corner_the_profile_leans_away_from_is_not_missed() {
    let (low, high) = (Point3::new(5.0, -2.0, -2.0), Point3::new(5.0, 2.0, 2.0));
    let s = SurfaceOfRevolution::new(
        Point3::ZERO,
        Vector3::Z,
        Box::new(Line::new(low, high)),
        TAU,
    )
    .unwrap();
    let (r, lean) = (29.0_f64.sqrt(), 2.0 * 0.4_f64.atan());
    let on = |a: f64, z: f64| Point3::new(r * a.cos(), r * a.sin(), z);
    let arc = |z: f64, from: f64, to: f64| {
        Arc::new(Point3::new(0.0, 0.0, z), Vector3::Z, r, from, to - from).unwrap()
    };
    // Round the foot from 1 to 1.2, and out to both sides at the top.
    let (first, last) = (1.0 - lean, 1.2 + lean);
    let edges: Vec<Box<dyn Curve>> = vec![
        Box::new(arc(-2.0, 1.0, 1.2)),
        Box::new(Line::new(on(1.2, -2.0), on(last, 2.0))),
        Box::new(arc(2.0, first, last)),
        Box::new(Line::new(on(1.0, -2.0), on(first, 2.0))),
    ];
    let runs: Vec<Run<'_>> = edges.iter().map(|c| (c.as_ref(), (0.0, 1.0))).collect();
    let pin = |a: f64| {
        let along = Vector3::new(a.cos(), a.sin(), 0.0);
        let mut pin = rod(Point3::new(0.0, 0.0, 1.9995), along, 1e-4);
        // Its outer half: the inner one runs through the far side too.
        pin.bbox.0 = Point3::new(-1e3, 0.0, -1e3);
        pin
    };
    let beside = |a: f64| turned_clear(&s, &runs, 0.0, || None, &pin(a));
    assert!(!beside(first + 2e-4));
    assert!(!beside(last - 2e-4));
    assert!(beside(first - 0.1));
}

/// Whatever is said to be clear is, by the face's own points; and most that
/// are clear by a tenth of a millimetre are said to be.
#[test]
fn what_is_said_to_be_clear_is() {
    let mut rng = StdRng::seed_from_u64(28);
    let (mut told, mut wide, mut near) = (0, 0, 0);
    for k in 0..400 {
        let (big, small) = (rng.gen_range(4.0..12.0), rng.gen_range(0.5..3.5));
        let whole = rng.gen_bool(0.5);
        let part = if whole { TAU } else { rng.gen_range(0.4..3.0) };
        let s = tube(
            big,
            small,
            rng.gen_range(0.0..TAU),
            rng.gen_range(0.0..TAU),
            part,
        );
        let u = if whole {
            let a = rng.gen_range(0.0..0.6);
            (a, a + rng.gen_range(0.05..0.4))
        } else {
            ALL
        };
        let v = (0.0, rng.gen_range(0.1..5.0));
        let d = |rng: &mut StdRng| rng.gen_range(-1.0..1.0);
        let along = Vector3::new(d(&mut rng), d(&mut rng), d(&mut rng));
        let at = Point3::new(d(&mut rng), d(&mut rng), 0.3 * d(&mut rng)) * 14.0;
        let face = rod(at, along, rng.gen_range(0.2..3.0));
        let said = clear(&s, u, v, Some(area(&s, u, v)), &face);
        let by = gap(&s, u, v, &face);
        // A cell of the grid is no farther across than this.
        assert!(!said || by > M, "case {k}: said clear, stands {by}");
        near += usize::from(by < 0.05);
        if by > 0.4 {
            wide += 1;
            told += usize::from(said);
        }
    }
    assert!(near > 50 && wide > 100, "{near} near, {wide} wide");
    assert!(told * 10 >= wide * 9, "{told} of {wide} told");
}
