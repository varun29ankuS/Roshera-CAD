//! Freeform patches split along the curves planes cut them in: every region
//! found once, each with its loop the right way round.

// Reason: test code -- panicking (unwrap/expect/assert) is the failure signal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use super::*;
use crate::math::nurbs::NurbsSurface;
use crate::operations::boolean_general::arrange::{loop_area, split_on, Region};
use crate::operations::boolean_general::piece::PieceCurve;
use crate::operations::boolean_general::solved::SolvedBranch;
use crate::operations::boolean_general::ssi::solve::intersect_carriers;
use crate::operations::boolean_general::surface::AnalyticSurface;
use crate::primitives::curve::{Curve, NurbsCurve};

const HALF: f64 = 10.0;

/// `z = a x² + c y²` over `|x|, |y| <= HALF`: `x = HALF (2u − 1)`, `y` as `v`.
pub(crate) fn spline(a: f64, c: f64) -> NurbsSurface {
    let h = [-HALF, 0.0, HALF];
    let q = [HALF * HALF, -HALF * HALF, HALF * HALF];
    let row = |i: usize| (0..3).map(move |j| Point3::new(h[i], h[j], a * q[i] + c * q[j]));
    let at = (0..3).map(|i| row(i).collect()).collect();
    let k = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let one = vec![vec![1.0; 3]; 3];
    NurbsSurface::new(at, one, k.clone(), k, 2, 2).unwrap()
}

pub(crate) fn patch(a: f64, c: f64) -> Sheet {
    Sheet::new(&spline(a, c)).unwrap()
}

/// A piece through points of the patch, each moved by `off`, declaring `tol`.
fn piece(at: impl Fn(f64) -> Point3, off: Vector3, tol: f64) -> PieceShape {
    let p = |t: f64| at(t) + off;
    let samples: Vec<Point3> = (0..=SAMPLES)
        .map(|k| p(k as f64 / SAMPLES as f64))
        .collect();
    PieceShape {
        samples,
        near: [[p(0.01), p(0.03)], [p(0.99), p(0.97)]],
        tol,
        straight: false,
        ..PieceShape::line(p(0.0), p(1.0))
    }
}

/// Where a branch, which runs a little past the patch, crosses its edge near
/// each end.
fn trimmed(b: &SolvedBranch) -> (f64, f64) {
    let (lo, hi) = b.domain();
    let inside = |t: f64| {
        let uv = b.images(t).unwrap()[0];
        uv.x.min(1.0 - uv.x).min(uv.y).min(1.0 - uv.y) >= 0.0
    };
    let mid = 0.5 * (lo + hi);
    let cross = |end: f64| {
        let (mut out, mut on) = (end, mid);
        for _ in 0..60 {
            let t = 0.5 * (out + on);
            if inside(t) {
                on = t;
            } else {
                out = t;
            }
        }
        on
    };
    (cross(lo), cross(hi))
}

/// A patch split by a plane.
pub(crate) struct Halves {
    pub shapes: Vec<PieceShape>,
    pub points: Vec<Point3>,
    pub regions: Vec<Region>,
    geo: SheetGeo,
}

/// The patch split by the plane `n·x = d`, its edges moved by `off`.
pub(crate) fn split(
    s: &Sheet,
    n: Vector3,
    d: f64,
    mirrored: bool,
    off: Vector3,
    tol: f64,
) -> Halves {
    let big = Point3::new(1e3, 1e3, 1e3);
    let plane = AnalyticSurface::plane(n * d, n).unwrap();
    let found = intersect_carriers(
        s,
        &(Arc::new(s.clone()) as _),
        &(Arc::new(plane) as _),
        -big,
        big,
    )
    .unwrap();
    // Each side of the square, walked round it, with the branch ends on it.
    let corner = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let along = |k: usize, t: f64| {
        let (a, b) = (corner[k], corner[(k + 1) % 4]);
        Vector2::new(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)
    };
    let mut points: Vec<Point3> = corner.map(|c| s.point(Vector2::new(c[0], c[1]))).to_vec();
    let mut on: Vec<Vec<(f64, usize)>> =
        (0..4).map(|k| vec![(0.0, k), (1.0, (k + 1) % 4)]).collect();
    let (mut shapes, mut cuts) = (Vec::new(), Vec::new());
    for b in &found.branches {
        let (lo, hi) = trimmed(b);
        let ends = [lo, hi].map(|t| {
            let uv = b.images(t).unwrap()[0];
            let gap = [uv.y, 1.0 - uv.x, 1.0 - uv.y, uv.x];
            let k = (0..4)
                .min_by(|&i, &j| gap[i].abs().total_cmp(&gap[j].abs()))
                .unwrap();
            points.push(b.point_at(t).unwrap());
            on[k].push(([uv.x, uv.y, 1.0 - uv.x, 1.0 - uv.y][k], points.len() - 1));
            points.len() - 1
        });
        cuts.push(Half {
            piece: shapes.len(),
            from: ends[0],
            to: ends[1],
            fwd: true,
        });
        let at = |t: f64| b.point_at(lo + (hi - lo) * t).unwrap();
        shapes.push(PieceShape {
            curve: PieceCurve::Solved {
                branch: Box::new(b.clone()),
                t0: lo,
                t1: hi,
            },
            ..piece(at, Vector3::ZERO, 0.0)
        });
    }
    let mut boundary = Vec::new();
    for (k, hits) in on.iter_mut().enumerate() {
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        for w in hits.windows(2) {
            boundary.push(Half {
                piece: shapes.len(),
                from: w[0].1,
                to: w[1].1,
                fwd: true,
            });
            let at = |t: f64| s.point(along(k, w[0].0 + (w[1].0 - w[0].0) * t));
            shapes.push(PieceShape {
                curve: parabola(at, off),
                ..piece(at, off, tol)
            });
        }
    }
    if mirrored {
        boundary.reverse();
        boundary.iter_mut().for_each(|h| *h = h.reversed());
    }
    let ends: HashMap<usize, [usize; 2]> = cuts
        .iter()
        .chain(&boundary)
        .map(|h| {
            (
                h.piece,
                if h.fwd {
                    [h.from, h.to]
                } else {
                    [h.to, h.from]
                },
            )
        })
        .collect();
    let all = shapes.iter().enumerate();
    let draw = all.map(|(i, shape)| (i, shape, ends[&i].map(|v| points[v])));
    let geo = SheetGeo::new(s, mirrored, draw).expect("every piece drawn");
    let (found, open) = split_on(&geo, vec![boundary], cuts, false).unwrap();
    assert_eq!(open, None);
    Halves {
        shapes,
        points,
        regions: found,
        geo,
    }
}

/// The parabola through `at(0)`, `at(1/2)` and `at(1)`, moved by `off`.
fn parabola(at: impl Fn(f64) -> Point3, off: Vector3) -> PieceCurve {
    let [a, m, b] = [0.0, 0.5, 1.0].map(|t| at(t) + off);
    let points = vec![a, m * 2.0 - (a + b) * 0.5, b];
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let curve = NurbsCurve::new(2, points, vec![1.0; 3], knots).unwrap();
    PieceCurve::Kept {
        curve: Arc::new(curve),
        t0: 0.0,
        t1: 1.0,
    }
}

/// What each region covers of the unit square, smallest first.
fn regions(s: &Sheet, n: Vector3, d: f64, mirrored: bool, off: Vector3, tol: f64) -> Vec<f64> {
    let h = split(s, n, d, mirrored, off, tol);
    let mut areas: Vec<f64> = h
        .regions
        .iter()
        .map(|r| r.iter().map(|l| loop_area(&h.geo, l)).sum())
        .collect();
    areas.sort_by(f64::total_cmp);
    areas
}

fn near(got: &[f64], want: &[f64], within: f64) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    let far = got.iter().zip(want).any(|(g, w)| (g - w).abs() > within);
    assert!(!far, "{got:?}, not {want:?}");
}

#[test]
fn a_plane_splits_a_patch_in_two_from_either_side() {
    for mirrored in [false, true] {
        let got = regions(
            &patch(0.02, 0.01),
            Vector3::X,
            -4.0,
            mirrored,
            Vector3::ZERO,
            0.0,
        );
        near(&got, &[0.3, 0.7], 1e-9);
    }
}

/// The plane `z = 0.5` cuts the trough `z = 0.02 x²` along `x = ±5`.
#[test]
fn two_cuts_leave_three_regions() {
    let got = regions(
        &patch(0.02, 0.0),
        Vector3::Z,
        0.5,
        false,
        Vector3::ZERO,
        0.0,
    );
    near(&got, &[0.25, 0.25, 0.5], 1e-9);
}

/// Edges a hundredth of a millimetre off the face, as an imported part's are:
/// drawn where they declare it, refused where they do not.
#[test]
fn an_edge_off_its_face_is_drawn_only_as_far_as_it_declares() {
    let off = Vector3::new(0.006, 0.0, 0.008);
    let s = patch(0.02, 0.01);
    near(
        &regions(&s, Vector3::X, -4.0, false, off, 0.011),
        &[0.3, 0.7],
        2e-3,
    );
    let far = piece(|t| s.point(Vector2::new(t, 0.0)), off, 0.0);
    let ends = [far.samples[0], far.samples[SAMPLES]];
    assert_eq!(SheetGeo::new(&s, false, [(7, &far, ends)]).err(), Some(7));
}

/// The points that tell which way a kept edge leaves its ends are on its
/// curve, not on the chords it is drawn in: a chord stands off the edge's
/// faces by more than the edge does.
#[test]
fn a_kept_edge_leaves_along_its_curve() {
    let r = 5.0;
    let c = crate::primitives::curve::Circle::new(Point3::ORIGIN, Vector3::Z, r).unwrap();
    let (t0, t1) = (0.0, 0.25);
    let ends = (c.point_at(t0).unwrap(), c.point_at(t1).unwrap());
    let shape = PieceShape::kept(&c, (t0, t1), ends, 100.0).unwrap();
    for p in shape.near.iter().flatten() {
        let off = (p.distance(&Point3::ORIGIN) - r).abs();
        assert!(off < 1e-12, "{off:e} off");
    }
    for (k, end) in [ends.0, ends.1].iter().enumerate() {
        let [short, long] = shape.near[k].map(|p| p.distance(end));
        assert!(short < long && long < 0.2, "{short} {long}");
    }
}

/// A file's curve may end short of its vertices: the edge still leaves each
/// the way its curve runs, and not aslant by the gap.
#[test]
fn a_kept_edge_whose_curve_ends_off_its_vertices_leaves_along_it() {
    let c = crate::primitives::curve::Circle::new(Point3::ORIGIN, Vector3::Z, 5.0).unwrap();
    let (t0, t1) = (0.0, 0.25);
    let aside = Vector3::new(3e-5, 0.0, 4e-5);
    let on = [t0, t1].map(|t| c.point_at(t).unwrap());
    let ends = (on[0] + aside, on[1] + aside);
    let shape = PieceShape::kept(&c, (t0, t1), ends, 100.0).unwrap();
    for (k, end) in [ends.0, ends.1].into_iter().enumerate() {
        let t = if k == 0 { t0 } else { t1 };
        let along = c.tangent_at(t).unwrap().normalize().unwrap();
        for p in shape.near[k] {
            let way = (p - end).normalize().unwrap();
            assert!(
                way.cross(&along).magnitude() < 0.02,
                "{way:?} not {along:?}"
            );
        }
    }
}

/// A point beside an edge whose drawn points stand unevenly along it is told
/// from the edge: uneven is not bowed. Beside one that is bowed, it is not.
#[test]
fn an_edge_drawn_unevenly_is_not_taken_for_a_bowed_one() {
    let s = patch(0.02, 0.01);
    let at = |u: f64, v: f64| s.point(Vector2::new(u, v));
    let told = |bend: f64, q: Vector2| {
        // Drawn finely over its first tenth, and the rest in one step.
        let along = |t: f64| if t < 1.0 { 0.1 * t } else { t };
        let sides = [
            piece(
                |t| at(along(t), bend * along(t) * (1.0 - along(t))),
                Vector3::ZERO,
                0.0,
            ),
            piece(|t| at(1.0, t), Vector3::ZERO, 0.0),
            piece(|t| at(1.0 - t, 1.0), Vector3::ZERO, 0.0),
            piece(|t| at(0.0, 1.0 - t), Vector3::ZERO, 0.0),
        ];
        let ends = |p: &PieceShape| [p.samples[0], p.samples[SAMPLES]];
        let all = sides.iter().enumerate().map(|(k, p)| (k, p, ends(p)));
        let geo = SheetGeo::new(&s, false, all).unwrap();
        let half = |k: usize| Half {
            piece: k,
            from: k,
            to: (k + 1) % 4,
            fwd: true,
        };
        geo.holds(&[(0..4).map(half).collect()], q, (20.0, 20.0), 0.0)
    };
    assert_eq!(told(0.0, Vector2::new(0.55, 0.05)), Some(true));
    assert_eq!(told(0.0, Vector2::new(0.55, -0.05)), Some(false));
    assert_eq!(told(0.0, Vector2::new(0.55, 0.0)), None);
    // Where the bowed edge itself runs, far from the chord drawn for it.
    assert_eq!(told(0.4, Vector2::new(0.55, 0.4 * 0.55 * 0.45)), None);
}

/// Between two walls of a patch a point has a foot on each: the one taken is
/// the nearer, wherever the search began and however far off is let pass.
#[test]
fn the_nearest_foot_is_taken_not_the_first() {
    let s = patch(2.0, 0.0);
    let (right, left) = (Vector2::new(0.55, 0.5), Vector2::new(0.45, 0.5));
    let p = s.point(right);
    for near in [Some(left), Some(right), None] {
        let uv = foot(&s, p, near, 3.0).expect("a foot");
        let off = s.point(uv).distance(&p);
        assert!(off < 1e-9, "from {near:?}: {uv:?}, {off} off");
    }
}

/// Where the parameters run aslant, a way over the surface is drawn longer
/// than it is, never by more than is allowed for.
#[test]
fn a_way_on_a_skewed_patch_is_drawn_no_longer_than_allowed() {
    let du = Vector3::new(3.0, 0.0, 0.0);
    for turn in [90.0_f64, 60.0, 20.0, 170.0, 3.0] {
        let (sin, cos) = turn.to_radians().sin_cos();
        let dv = Vector3::new(cos, sin, 0.0) * 0.5;
        let most = drawn_length(1.0, du, dv).unwrap();
        let mut longest = 0.0_f64;
        for k in 0..720 {
            let (y, x) = (k as f64 * 0.25_f64.to_radians()).sin_cos();
            // `x` along `du` and `y` along `dv`, each as long as drawn.
            let way = du * (x / 3.0) + dv * (y / 0.5);
            longest = longest.max(1.0 / way.magnitude());
        }
        assert!(
            longest <= most * (1.0 + 1e-9),
            "{turn}: {longest} past {most}"
        );
        assert!(longest > 0.99 * most, "{turn}: {longest} far under {most}");
    }
    assert!(drawn_length(1.0, du, du * 2.0).is_none());
}
