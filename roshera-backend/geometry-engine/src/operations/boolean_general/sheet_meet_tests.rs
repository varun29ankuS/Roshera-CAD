//! Freeform patches cut by planes, each branch checked against a scan of the
//! patch's four edges: what runs in runs out, and nothing is missing. The
//! cases are ones where a search by samples, or by shares of the model's size,
//! answers "nothing here" or in pieces.

// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use super::*;
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::ssi::solve::{intersect_carriers, Found};
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::operations::boolean_general::Frame;
use crate::primitives::curve::Curve;

/// The biquadratic patch `z = a x² + b x y + c y² + d` over `|x|, |y| <= half`,
/// written by its Bezier points.
fn quadric(half: f64, [a, b, c, d]: [f64; 4]) -> Sheet {
    let h = [-half, 0.0, half];
    // The blossom of x² on [-h, h]: h², -h², h².
    let q = [half * half, -half * half, half * half];
    let at = (0..3)
        .map(|i| {
            (0..3)
                .map(|j| Point3::new(h[i], h[j], a * q[i] + b * h[i] * h[j] + c * q[j] + d))
                .collect()
        })
        .collect();
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let one = vec![vec![1.0; 3]; 3];
    Sheet::new(&NurbsSurface::new(at, one, knots.clone(), knots, 2, 2).unwrap()).unwrap()
}

/// A waved cubic patch 100 wide in x and y whose x is 100 u, with one knot at
/// `joint`: the plane `x = 100 joint` runs along the joint of its two pieces.
fn jointed(joint: f64) -> Sheet {
    let ku = vec![0.0, 0.0, 0.0, 0.0, joint, 1.0, 1.0, 1.0, 1.0];
    let kv = vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let at = (0..5)
        .map(|i| {
            let x = 100.0 * (ku[i + 1] + ku[i + 2] + ku[i + 3]) / 3.0;
            (0..4)
                .map(|j| {
                    let y = 100.0 * j as f64 / 3.0;
                    Point3::new(x, y, 3.0 * (0.03 * x + 1.3 * j as f64).sin())
                })
                .collect()
        })
        .collect();
    let one = vec![vec![1.0; 4]; 5];
    Sheet::new(&NurbsSurface::new(at, one, ku, kv, 3, 3).unwrap()).unwrap()
}

fn plane(o: [f64; 3], n: [f64; 3]) -> AnalyticSurface {
    AnalyticSurface::plane(
        Point3::new(o[0], o[1], o[2]),
        Vector3::new(n[0], n[1], n[2]).normalize().unwrap(),
    )
    .unwrap()
}

fn meet(s: &Sheet, p: &AnalyticSurface) -> Result<Found, GeneralSsiError> {
    let d = s.domain();
    let (mut lo, mut hi) = (s.point(Vector2::new(d.u.0, d.v.0)), Point3::ORIGIN);
    hi = hi.max(&lo);
    for uv in scan(&d, 40).into_iter().flatten() {
        let q = s.point(uv);
        lo = lo.min(&q);
        hi = hi.max(&q);
    }
    let pad = Vector3::new(1.0, 1.0, 1.0);
    let (a, b): (Arc<dyn Carrier>, Arc<dyn Carrier>) = (Arc::new(s.clone()), Arc::new(*p));
    intersect_carriers(s, &a, &b, lo - pad, hi + pad)
}

/// The domain's four edges, `n` steps each.
fn scan(d: &Cell, n: usize) -> [Vec<Vector2>; 4] {
    let run = |a: Vector2, b: Vector2| {
        (0..=n)
            .map(|k| a + (b - a) * (k as f64 / n as f64))
            .collect::<Vec<_>>()
    };
    let c = |u, v| Vector2::new(u, v);
    [
        run(c(d.u.0, d.v.0), c(d.u.1, d.v.0)),
        run(c(d.u.1, d.v.0), c(d.u.1, d.v.1)),
        run(c(d.u.1, d.v.1), c(d.u.0, d.v.1)),
        run(c(d.u.0, d.v.1), c(d.u.0, d.v.0)),
    ]
}

/// Every branch lies on both surfaces, and the branches cross the patch's
/// edges as often as the edges cross the plane.
fn whole(s: &Sheet, p: &AnalyticSurface, found: &Found) {
    let d = s.domain();
    let mut crossed = 0;
    for b in &found.branches {
        let r = b.parameter_range();
        let mut before = None;
        for k in 0..=4000 {
            let t = r.start + (r.end - r.start) * k as f64 / 4000.0;
            let x = b.point_at(t).unwrap();
            let uv = b.images(t).unwrap()[0];
            assert!(
                p.distance(x).abs() < 1e-9,
                "off the plane by {}",
                p.distance(x)
            );
            let off = s.point(uv).distance(&x);
            assert!(off < 1e-9, "off the patch by {off}");
            let within = uv.x >= d.u.0 && uv.x <= d.u.1 && uv.y >= d.v.0 && uv.y <= d.v.1;
            if before.is_some_and(|w| w != within) {
                crossed += 1;
            }
            before = Some(within);
        }
        if !b.is_closed() {
            assert_eq!(before, Some(false), "an end inside the patch");
        }
    }
    let f = |uv: &Vector2| {
        let l = p.local(s.point(*uv), *uv).unwrap();
        l.value > 0.0
    };
    let edges: usize = scan(&d, 20_000)
        .iter()
        .map(|e| e.windows(2).filter(|w| f(&w[0]) != f(&w[1])).count())
        .sum();
    assert_eq!(crossed, edges, "crossings of the patch's edges");
}

/// 6 mm off the corner of a patch 200 across, 3% of its width.
#[test]
fn a_short_cut_across_a_corner_is_found() {
    let s = quadric(100.0, [1e-3, 5e-4, -8e-4, 0.0]);
    for cut in [6.0, 0.5, 0.01] {
        let r = 100.0 - cut * 0.5_f64.sqrt();
        let p = plane([r, 100.0, 0.0], [1.0, 1.0, 0.0]);
        let found = meet(&s, &p).unwrap();
        assert_eq!(found.branches.len(), 1, "{cut}");
        whole(&s, &p, &found);
    }
}

/// Along the joint of two pieces, as wide as each other and a thousand to one.
#[test]
fn a_cut_along_a_joint_is_found_once() {
    for joint in [0.5, 0.1, 1e-3] {
        let s = jointed(joint);
        let p = plane([100.0 * joint, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let found = meet(&s, &p).unwrap();
        assert_eq!(found.branches.len(), 1, "{joint}");
        whole(&s, &p, &found);
    }
}

/// A loop that meets no edge of the patch, down to a hundredth of a
/// millimetre across on one 200 wide.
#[test]
fn a_small_loop_inside_the_patch_is_found() {
    let s = quadric(100.0, [-1e-2, 3e-3, -2e-2, 0.0]);
    for deep in [1.0, 1e-3, 1e-6] {
        let p = plane([0.0, 0.0, -deep], [0.0, 0.0, 1.0]);
        let found = meet(&s, &p).unwrap();
        assert_eq!(found.branches.len(), 1, "{deep}");
        assert!(found.branches[0].is_closed(), "{deep}");
        whole(&s, &p, &found);
    }
}

/// Two branches 0.6 mm apart all along a patch 200 wide, where the plane is
/// 0.1 micrometre past touching it, stay two.
#[test]
fn two_branches_a_hair_apart_stay_two() {
    let s = quadric(100.0, [1e-3, 0.0, 0.0, 0.0]);
    let p = plane([0.0, 0.0, 1e-3 * 0.3 * 0.3], [0.0, 0.0, 1.0]);
    let found = meet(&s, &p).unwrap();
    assert_eq!(found.branches.len(), 2);
    whole(&s, &p, &found);
}

/// Touched at its top the patch gives one point and no branch, a micrometre
/// past it nothing; at a saddle four arms come to one node, and a micrometre past
/// it two branches go by.
#[test]
fn a_touch_is_a_point_and_a_saddle_a_node() {
    let dome = quadric(100.0, [-1e-2, 3e-3, -2e-2, 0.0]);
    let level = |z: f64| plane([0.0, 0.0, z], [0.0, 0.0, 1.0]);
    let found = meet(&dome, &level(0.0)).unwrap();
    assert!(found.branches.is_empty());
    assert_eq!(found.touching.len(), 1);
    assert!(found.touching[0].distance(&Point3::ORIGIN) < 1e-6);
    let found = meet(&dome, &level(1e-6)).unwrap();
    assert!(found.branches.is_empty() && found.touching.is_empty());
    let saddle = quadric(100.0, [1e-2, 0.0, -2e-2, 0.0]);
    let crossed = meet(&saddle, &level(0.0)).unwrap();
    assert_eq!((crossed.nodes.len(), crossed.touching.len()), (1, 0));
    assert!(crossed.nodes[0].distance(&Point3::ORIGIN) < 1e-6);
    assert_eq!(crossed.branches.len(), 4);
    for b in &crossed.branches {
        // On x = ±√2 y all along, from the node to the patch's side.
        let (lo, hi) = b.domain();
        let ends = [b.position(lo), b.position(hi)].map(|p| p.distance(&Point3::ORIGIN));
        assert!(ends[0].min(ends[1]) < 1e-6 && ends[0].max(ends[1]) > 100.0);
        for i in 0..=20 {
            let p = b.position(lo + (hi - lo) * f64::from(i) / 20.0);
            assert!(
                (p.x.abs() - 2.0_f64.sqrt() * p.y.abs()).abs() < 1e-7,
                "{p:?}"
            );
        }
    }
    let past = meet(&saddle, &level(1e-6)).unwrap();
    assert_eq!((past.branches.len(), past.nodes.len()), (2, 0));
}

/// A round along a straight edge, over one that turns away round a corner where the
/// two come to one another: their surfaces touch there at a saddle, from the side as
/// near the end of what is looked at as they lie.
#[test]
fn a_rod_that_touches_a_ring_beside_it_crosses_it_from_there() {
    let v = Vector3::new;
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let frame = |origin, z, x| Frame::new(origin, z, x).unwrap();
    let rings = [v(-half, -half, 0.0), Vector3::X].map(|x| AnalyticSurface::Torus {
        frame: frame(Point3::new(4.8, 3.3, -0.8), Vector3::Z, x),
        major: 2.0,
        minor: 0.8,
    });
    for r in [0.4_f64, 0.36, 0.2] {
        // As far from the ring's own circle as the two are wide, 0.2 aside of it.
        let (wide, aside) = (0.8 + r, 0.6 - r);
        let height = (wide * wide - aside * aside).sqrt() - 0.8;
        let rod = AnalyticSurface::Cylinder {
            frame: frame(
                Point3::new(6.8 - aside, -3.3, height),
                Vector3::Y,
                Vector3::X,
            ),
            radius: r,
        };
        let node = Point3::new(
            6.8 - aside * 0.8 / wide,
            3.3,
            -0.8 + (height + 0.8) * 0.8 / wide,
        );
        for ring in &rings {
            for past in [0.0418, 0.3] {
                let lo = Point3::new(node.x - 0.0418, 0.4933, node.z - 0.0418);
                let hi = Point3::new(7.0418, 3.3 + past, height + 0.0418);
                let what = format!("{r} {past}");
                let found =
                    crate::operations::boolean_general::ssi::solve::intersect(ring, &rod, lo, hi);
                let found = found.unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(found.nodes.len(), 1, "{what}");
                assert!(found.nodes[0].distance(&node) < 1e-6, "{what}");
                for b in &found.branches {
                    let (from, to) = b.domain();
                    for i in 0..=20 {
                        let p = b.position(from + (to - from) * f64::from(i) / 20.0);
                        assert!(ring.distance(p) < 1e-7 && rod.distance(p) < 1e-7, "{what}");
                    }
                }
                assert!(found.branches.len() >= 2, "{what}");
            }
        }
    }
}
