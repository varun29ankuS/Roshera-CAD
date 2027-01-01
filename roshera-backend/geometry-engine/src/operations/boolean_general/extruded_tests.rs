//! A swept wall's closed forms, held to the wall and to what cuts it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::sheet::Sheet;
use super::super::surface::Frame;
use super::*;
use crate::primitives::surface::Surface;

fn rail(weights: [f64; 5]) -> NurbsCurve {
    let at = |x: f64, y: f64| Point3::new(x, y, 1.0);
    NurbsCurve::new(
        3,
        vec![
            at(0.0, 0.0),
            at(3.0, 5.0),
            at(8.0, -4.0),
            at(12.0, 6.0),
            at(15.0, 0.0),
        ],
        weights.to_vec(),
        vec![0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
    )
    .unwrap()
}

const EVEN: [f64; 5] = [1.0; 5];
const UNEVEN: [f64; 5] = [1.0, 2.0, 0.5, 1.5, 1.0];

fn wall(weights: [f64; 5], along: Vector3) -> RuledSurface {
    let a = rail(weights);
    let b = a.transform(&Matrix4::from_translation(&along));
    RuledSurface::new(Box::new(a), b)
}

/// The spline written for a strip has its points, its parameters and its
/// normal's side.
#[test]
fn a_strip_is_the_spline_written_for_it() {
    for weights in [EVEN, UNEVEN] {
        let s = wall(weights, Vector3::new(1.0, 2.0, 7.0));
        let sheet = Sheet::new(&strip(&s).unwrap()).unwrap();
        for (i, j) in (0..=20).flat_map(|i| (0..=5).map(move |j| (i, j))) {
            let uv = crate::math::Vector2::new(i as f64 / 20.0, j as f64 / 5.0);
            let own = s.evaluate_full(uv.x, uv.y).unwrap();
            let (at, du, dv) = super::super::carrier::Patch::jet(&sheet, uv);
            assert!(at.distance(&own.position) < 1e-12);
            assert!(du.cross(&dv).normalize().unwrap().dot(&own.normal) > 1.0 - 1e-12);
        }
    }
}

/// The section of a plane lies on the plane, and on the wall straight along
/// the sweep from the rail's point of the same parameter.
#[test]
fn a_plane_across_the_sweep_leaves_the_rail_carried_onto_it() {
    for weights in [EVEN, UNEVEN] {
        let along = Vector3::new(1.0, 2.0, 7.0);
        let w = Extruded::read(&wall(weights, along)).unwrap();
        for n in [
            Vector3::Z,
            Vector3::new(0.3, -0.2, 1.0),
            Vector3::new(1.0, 0.0, 0.1),
        ] {
            let o = Point3::new(7.0, 1.0, 4.0);
            let plane = AnalyticSurface::plane(o, n).unwrap();
            let got = w.meets(&plane).unwrap().unwrap().curves;
            assert_eq!(got.len(), 1);
            let (curve, range) = &got[0];
            assert_eq!(*range, (0.0, 1.0));
            for k in 0..=50 {
                let t = k as f64 / 50.0;
                let p = curve.as_curve().point_at(t).unwrap();
                assert!((p - o).dot(&n).abs() < 1e-11, "off the plane");
                let up = p - w.rail.point_at(t).unwrap();
                assert!(up.cross(&along).magnitude() < 1e-11, "off the wall");
            }
        }
        // Past either end of the wall, nothing.
        for z in [-3.0, 8.5] {
            let plane = AnalyticSurface::plane(Point3::new(0.0, 0.0, z), Vector3::Z).unwrap();
            assert!(w.meets(&plane).unwrap().unwrap().curves.is_empty());
        }
    }
}

#[test]
fn what_holds_the_sweep_leaves_rulings() {
    let along = Vector3::new(1.0, 2.0, 7.0);
    let w = Extruded::read(&wall(UNEVEN, along)).unwrap();
    let dir = along.normalize().unwrap();
    let across = Vector3::X.cross(&dir).normalize().unwrap();
    let frame = |origin: Point3, z: Vector3| {
        let x = z.cross(&Vector3::new(0.3, 0.9, 0.1)).normalize().unwrap();
        Frame {
            origin,
            x,
            y: z.cross(&x),
            z,
        }
    };
    let on = w.rail.point_at(0.4).unwrap();
    for s in [
        AnalyticSurface::Plane {
            frame: frame(on, across),
        },
        AnalyticSurface::Cylinder {
            frame: frame(on, dir),
            radius: 2.0,
        },
    ] {
        let got = w.meets(&s).unwrap().unwrap().curves;
        assert!(!got.is_empty(), "{}", s.kind());
        for (c, _) in &got {
            let c = c.as_curve();
            let (a, b) = (c.point_at(0.0).unwrap(), c.point_at(1.0).unwrap());
            assert!((b - a - along).magnitude() < 1e-12);
            assert!(s.distance(a) < 1e-9 && s.distance(b) < 1e-9);
        }
    }
}

/// An edge passes where it is, on the wall and between its ends; one that
/// passes over or under does not.
#[test]
fn an_edge_passes_a_wall_where_its_shadow_crosses() {
    let along = Vector3::new(0.0, 0.0, 6.0);
    let w = Extruded::read(&wall(UNEVEN, along)).unwrap();
    let on = w.rail.point_at(0.3).unwrap();
    for (height, passes) in [(-0.5, 0), (3.0, 1), (6.5, 0)] {
        let mid = on + Vector3::Z * height;
        let bow = |k: f64| mid + Vector3::new(0.3 * k, 4.0 * k, 0.1 * k * k);
        let bent = NurbsCurve::bspline(
            2,
            vec![bow(-0.5), mid + (mid - bow(0.0)) * 1.0, bow(0.5)],
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        )
        .unwrap();
        let line = Line::new(mid - Vector3::Y * 0.2, mid + Vector3::Y * 0.2);
        for (c, what) in [(&bent as &dyn Curve, "bent"), (&line, "straight")] {
            let got = w.passed(c, (0.0, 1.0)).unwrap();
            assert_eq!(got.len(), passes, "{what} at {height}");
            for p in got {
                let foot = p - Vector3::Z * (p.z - on.z);
                let (_, near) = w
                    .rail
                    .closest_point(&foot, crate::math::Tolerance::default())
                    .unwrap();
                assert!(near.distance(&foot) < 1e-9, "{what} at {height}");
            }
        }
    }
}

/// An edge that only touches the wall is not said to pass it, nor to stay off.
#[test]
fn an_edge_that_touches_a_wall_is_not_told() {
    let w = Extruded::read(&wall(UNEVEN, Vector3::new(0.0, 0.0, 6.0))).unwrap();
    let at = w.rail.evaluate(0.2).unwrap();
    let mid = at.position + Vector3::Z * 3.0;
    let way = at.derivative1.normalize().unwrap() * 0.05;
    assert!(w
        .passed(&Line::new(mid - way, mid + way), (0.0, 1.0))
        .is_none());
}

/// Nor is one that runs along the wall, which crosses it nowhere.
#[test]
fn an_edge_that_runs_along_a_wall_is_not_told() {
    let w = Extruded::read(&wall(UNEVEN, Vector3::new(0.0, 0.0, 6.0))).unwrap();
    let mut along = w.rail.clone();
    for p in &mut along.control_points {
        *p += Vector3::Z * 3.0;
    }
    assert!(w.passed(&along, (0.0, 1.0)).is_none());
}

/// A strip whose rails are not one curve moved is no sweep.
#[test]
fn a_twisted_strip_is_not_swept() {
    let a = rail(EVEN);
    let mut b = a.clone();
    for (k, p) in b.control_points.iter_mut().enumerate() {
        *p += Vector3::new(0.0, 1e-6 * k as f64, 5.0);
    }
    let s = RuledSurface::new(Box::new(a), Box::new(b));
    assert!(Extruded::read(&s).is_none());
    assert!(strip(&s).is_some());
}
