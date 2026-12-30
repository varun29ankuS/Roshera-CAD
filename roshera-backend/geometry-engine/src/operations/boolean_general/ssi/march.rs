//! The marcher: every pair of the five analytic surfaces that no closed form,
//! swept family or ruling covers is traced here, so no pair is left without
//! an answer. It works in three stages, each with a hard bound on its work
//! that ends in a typed refusal ([`GeneralSsiError::MarchBudget`]), never in
//! an approximation.
//!
//! 1. **Seeds.** Each surface is parametrized over the region (an angle at
//!    every quarter turn starts a new cell) and pairs of cells, one of each,
//!    are cut in two while their boxes overlap. A pair stops once its two
//!    normal cones hold no pair of parallel normals: a closed loop of the
//!    intersection inside it would need one (Sederberg and Meyers' loop
//!    test), so every branch through the pair crosses an edge of one of its
//!    cells, and the edges' crossings of the other surface, bisected on its
//!    signed distance, are the seeds. A pair that never separates (a
//!    tangency) is cut down to [`TINY`] of the region and a point of both is
//!    sought from its middle, a seed or a touching point.
//! 2. **Walks.** From every seed no traced branch passes, the branch is
//!    walked both ways along `n_a × n_b`. Each step is corrected onto both
//!    surfaces by Newton's method in the plane square to the step, and is
//!    taken again at half its length until it lands as long as asked, ahead,
//!    and turning by at most [`MAX_TURN`]. A walk ends leaving the region,
//!    back at its start (a loop), or where the surfaces turn tangent.
//! 3. **Fits.** Each walk is fitted under the fit contract against exact
//!    points: the walk's polyline at a chord length, corrected onto both
//!    surfaces square to the polyline there.
//!
//! The marcher does not step through a cone's apex or a spindle torus's
//! pinch, where a surface has no one normal: a pair meeting there is
//! [`GeneralSsiError::Singular`].
//!
//! The walk and its correction are ported from springrep
//! `src/boolean/march.rs` (`walk`) and `src/geom/intersection.rs` (`refine`)
//! (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft, Inc.). The cells, the
//! normal-cone loop test and the edge seeds are ported from cadrs
//! `crates/cadrs_kernel/src/native/ssi_numeric.rs` (`cell_from`, `separated`,
//! `CONE_MARGIN`, `TINY`) (MIT OR Apache-2.0, Copyright (c) 2026 Rouan van der
//! Ende). See `geometry-engine/NOTICE`. The adaptations: both work over
//! B-spline and swept surfaces with parameter hints; here every surface is
//! analytic, so the correction takes each surface's exact foot point and
//! normal, and the cells' normals are the closed-form normals of the
//! parametrization, defined at a sphere's poles and along a cone's rulings.

// Reason: cell samples are 3 × 3 arrays and polylines are indexed below
// their lengths, checked where they are read.
#![allow(clippy::indexing_slicing)]

use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use super::{Curves, RawCurve, Ssi, SsiCurve};
use crate::math::{BBox, Point3, Vector2, Vector3};
use crate::operations::boolean_general::curve::IntersectionCurve;
use crate::operations::boolean_general::error::GeneralSsiError;
use crate::operations::boolean_general::surface::{unit, AnalyticSurface};
use crate::operations::boolean_general::tol;

type Result<T> = std::result::Result<T, GeneralSsiError>;

/// The most cell pairs examined.
pub const MAX_PAIRS: usize = 400_000;
/// The most smallest pairs searched from their middles.
pub const MAX_SMALL: usize = 4096;
/// The most steps of one walk (springrep's bound).
pub const MAX_STEPS: usize = 20_000;
/// The most branches traced.
pub const MAX_BRANCHES: usize = 256;
/// The angle by which two normal cones must clear each other to count as
/// separated, in radians (cadrs).
const CONE_MARGIN: f64 = 1e-3;
/// The size of a cell, a fraction of the region's diagonal, below which a
/// pair is not cut further (cadrs).
const TINY: f64 = 2e-4;
/// The most a step's tangent turns, in radians.
const MAX_TURN: f64 = 0.1;
/// The sine of the angle between the normals above which a walk that cannot
/// step is a failure, not a tangency.
const STALL_SIN: f64 = 1e-3;
/// How many points an edge is read at for its crossings.
const EDGE_READINGS: usize = 16;

/// A surface's parametrization over a box.
#[derive(Clone, Copy, Debug)]
struct Param {
    s: AnalyticSurface,
    o: Point3,
    x: Vector3,
    y: Vector3,
    z: Vector3,
    u: (f64, f64),
    v: (f64, f64),
    angular_u: bool,
    angular_v: bool,
    /// Bounds on |S_uu| and |S_vv| over the box.
    suu: f64,
    svv: f64,
}

impl Param {
    fn new(s: &AnalyticSurface, lo: Point3, hi: Point3) -> Param {
        let f = *s.frame();
        let corners = corners(lo, hi);
        let range = |d: Vector3| {
            corners.iter().fold((f64::MAX, f64::MIN), |(a, b), c| {
                let t = (*c - f.origin).dot(&d);
                (a.min(t), b.max(t))
            })
        };
        let base = Param {
            s: *s,
            o: f.origin,
            x: f.x,
            y: f.y,
            z: f.z,
            u: (0.0, TAU),
            v: (0.0, 0.0),
            angular_u: true,
            angular_v: false,
            suu: 0.0,
            svv: 0.0,
        };
        match *s {
            AnalyticSurface::Plane { .. } => Param {
                u: range(f.x),
                v: range(f.y),
                angular_u: false,
                ..base
            },
            AnalyticSurface::Cylinder { radius, .. } => Param {
                v: range(f.z),
                suu: radius,
                ..base
            },
            AnalyticSurface::Cone { half_angle, .. } => {
                let far = corners
                    .iter()
                    .map(|c| c.distance(&f.origin))
                    .fold(0.0, f64::max);
                Param {
                    v: (0.0, far),
                    suu: far * half_angle.sin(),
                    ..base
                }
            }
            AnalyticSurface::Sphere { radius, .. } => Param {
                v: (-FRAC_PI_2, FRAC_PI_2),
                angular_v: true,
                suu: radius,
                svv: radius,
                ..base
            },
            AnalyticSurface::Torus { major, minor, .. } => {
                // A spindle torus is its outer surface alone, the apple:
                // where major + minor·cos v ≥ 0, as its distance reads it.
                let v = if major < minor {
                    let m = (-major / minor).acos();
                    (-m, m)
                } else {
                    (0.0, TAU)
                };
                Param {
                    v,
                    angular_v: true,
                    suu: major + minor,
                    svv: minor,
                    ..base
                }
            }
            // Not marched: `quadric::intersect` and `threads::intersect` answer
            // or refuse them.
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => base,
        }
    }

    fn radial(&self, u: f64) -> Vector3 {
        self.x * u.cos() + self.y * u.sin()
    }

    fn eval(&self, u: f64, v: f64) -> Point3 {
        match self.s {
            AnalyticSurface::Plane { .. } => self.o + self.x * u + self.y * v,
            AnalyticSurface::Cylinder { radius, .. } => {
                self.o + self.radial(u) * radius + self.z * v
            }
            AnalyticSurface::Cone { half_angle, .. } => {
                let (sa, ca) = half_angle.sin_cos();
                self.o + (self.radial(u) * sa + self.z * ca) * v
            }
            AnalyticSurface::Sphere { radius, .. } => {
                self.o + (self.radial(u) * v.cos() + self.z * v.sin()) * radius
            }
            AnalyticSurface::Torus { major, minor, .. } => {
                self.o + self.radial(u) * (major + minor * v.cos()) + self.z * (minor * v.sin())
            }
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
                self.s.eval(Vector2::new(u, v))
            }
        }
    }

    fn normal(&self, u: f64, v: f64) -> Vector3 {
        match self.s {
            AnalyticSurface::Plane { .. } => self.z,
            AnalyticSurface::Cylinder { .. } => self.radial(u),
            AnalyticSurface::Cone { half_angle, .. } => {
                let (sa, ca) = half_angle.sin_cos();
                self.radial(u) * ca - self.z * sa
            }
            AnalyticSurface::Sphere { .. } | AnalyticSurface::Torus { .. } => {
                self.radial(u) * v.cos() + self.z * v.sin()
            }
            AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
                self.s.normal_at(Vector2::new(u, v))
            }
        }
    }

    /// The starting cells: an angle cut at every quarter turn.
    fn cells(&self) -> Vec<Cell> {
        let cuts = |(lo, hi): (f64, f64), angular: bool| {
            let mut xs = vec![lo];
            if angular {
                let mut k = (lo / FRAC_PI_2).floor() + 1.0;
                while k * FRAC_PI_2 < hi - 1e-12 {
                    xs.push(k * FRAC_PI_2);
                    k += 1.0;
                }
            }
            xs.push(hi);
            xs
        };
        let (us, vs) = (cuts(self.u, self.angular_u), cuts(self.v, self.angular_v));
        let mut out = Vec::new();
        for wu in us.windows(2) {
            for wv in vs.windows(2) {
                if wu[1] > wu[0] && wv[1] > wv[0] {
                    out.push(Cell::new(self, (wu[0], wu[1]), (wv[0], wv[1])));
                }
            }
        }
        out
    }
}

fn corners(lo: Point3, hi: Point3) -> [Point3; 8] {
    let pick = |k: usize, bit: usize, a: f64, b: f64| if k & bit == 0 { a } else { b };
    let c = |k: usize| {
        Point3::new(
            pick(k, 1, lo.x, hi.x),
            pick(k, 2, lo.y, hi.y),
            pick(k, 4, lo.z, hi.z),
        )
    };
    [c(0), c(1), c(2), c(3), c(4), c(5), c(6), c(7)]
}

fn angle(a: Vector3, b: Vector3) -> f64 {
    a.cross(&b).magnitude().atan2(a.dot(&b))
}

/// A rectangle of one surface's parameters: its box, grown by how far the
/// surface strays from the bilinear map of its 3 × 3 samples, and the cone of
/// its normals (cadrs `cell_from`).
#[derive(Clone, Copy, Debug)]
struct Cell {
    u: (f64, f64),
    v: (f64, f64),
    lo: Point3,
    hi: Point3,
    axis: Vector3,
    half: f64,
    long_u: bool,
    size: f64,
}

impl Cell {
    fn new(p: &Param, u: (f64, f64), v: (f64, f64)) -> Cell {
        let us = [u.0, 0.5 * (u.0 + u.1), u.1];
        let vs = [v.0, 0.5 * (v.0 + v.1), v.1];
        let mut pts = [[Point3::ZERO; 3]; 3];
        let mut ns = [[Vector3::ZERO; 3]; 3];
        let (mut lo, mut hi) = (
            Point3::new(f64::MAX, f64::MAX, f64::MAX),
            Point3::new(f64::MIN, f64::MIN, f64::MIN),
        );
        for i in 0..3 {
            for j in 0..3 {
                let q = p.eval(us[i], vs[j]);
                pts[i][j] = q;
                ns[i][j] = p.normal(us[i], vs[j]);
                lo = Point3::new(lo.x.min(q.x), lo.y.min(q.y), lo.z.min(q.z));
                hi = Point3::new(hi.x.max(q.x), hi.y.max(q.y), hi.z.max(q.z));
            }
        }
        let (hu, hv) = (0.5 * (u.1 - u.0), 0.5 * (v.1 - v.0));
        let sag = 2.0 * (hu * hu * p.suu + hv * hv * p.svv) / 8.0;
        let scale = (hi - lo).magnitude() + lo.magnitude().max(hi.magnitude());
        let pad = Vector3::new(1.0, 1.0, 1.0) * (sag + 1e-12 * (1.0 + scale) + tol::LINEAR);
        let sum = ns.iter().flatten().fold(Vector3::ZERO, |a, n| a + *n);
        let (axis, half) = match unit(sum) {
            Some(axis) => {
                let spread = ns
                    .iter()
                    .flatten()
                    .map(|n| angle(axis, *n))
                    .fold(0.0, f64::max);
                let mut step: f64 = 0.0;
                for i in 0..3 {
                    for j in 0..3 {
                        if i + 1 < 3 {
                            step = step.max(angle(ns[i][j], ns[i + 1][j]));
                        }
                        if j + 1 < 3 {
                            step = step.max(angle(ns[i][j], ns[i][j + 1]));
                        }
                    }
                }
                (axis, (spread + 0.75 * step).min(PI))
            }
            None => (Vector3::Z, PI),
        };
        let ext_u = (0..3)
            .map(|j| pts[2][j].distance(&pts[0][j]))
            .fold(0.0, f64::max);
        let ext_v = (0..3)
            .map(|i| pts[i][2].distance(&pts[i][0]))
            .fold(0.0, f64::max);
        Cell {
            u,
            v,
            lo: lo - pad,
            hi: hi + pad,
            axis,
            half,
            long_u: ext_u >= ext_v,
            size: (hi - lo).magnitude() + 2.0 * sag,
        }
    }

    fn split(&self, p: &Param) -> [Cell; 2] {
        if self.long_u {
            let m = 0.5 * (self.u.0 + self.u.1);
            [
                Cell::new(p, (self.u.0, m), self.v),
                Cell::new(p, (m, self.u.1), self.v),
            ]
        } else {
            let m = 0.5 * (self.v.0 + self.v.1);
            [
                Cell::new(p, self.u, (self.v.0, m)),
                Cell::new(p, self.u, (m, self.v.1)),
            ]
        }
    }

    fn overlaps(&self, lo: Point3, hi: Point3) -> bool {
        self.lo.x <= hi.x
            && self.hi.x >= lo.x
            && self.lo.y <= hi.y
            && self.hi.y >= lo.y
            && self.lo.z <= hi.z
            && self.hi.z >= lo.z
    }

    /// The cell's four edges, each as a fixed parameter and a range of the
    /// other.
    fn edges(&self) -> [(bool, f64, (f64, f64)); 4] {
        [
            (true, self.u.0, self.v),
            (true, self.u.1, self.v),
            (false, self.v.0, self.u),
            (false, self.v.1, self.u),
        ]
    }
}

/// Whether no normal of one cell can be parallel to a normal of the other,
/// either way round: then the pair holds no closed loop of the intersection
/// (cadrs `separated`).
fn separated(a: &Cell, b: &Cell) -> bool {
    if a.half >= PI || b.half >= PI {
        return false;
    }
    let between = a
        .axis
        .cross(&b.axis)
        .magnitude()
        .atan2(a.axis.dot(&b.axis).abs());
    between > a.half + b.half + CONE_MARGIN
}

/// The signed distance to a surface, negative inside (a cone's: its one
/// nappe, the distance to the apex past it).
fn signed(s: &AnalyticSurface, p: Point3) -> f64 {
    match *s {
        AnalyticSurface::Plane { frame } => (p - frame.origin).dot(&frame.z),
        AnalyticSurface::Cylinder { frame, radius } => {
            let w = p - frame.origin;
            (w - frame.z * w.dot(&frame.z)).magnitude() - radius
        }
        AnalyticSurface::Sphere { frame, radius } => (p - frame.origin).magnitude() - radius,
        AnalyticSurface::Cone { frame, half_angle } => {
            let w = p - frame.origin;
            let h = w.dot(&frame.z);
            let rho = (w - frame.z * h).magnitude();
            let (sa, ca) = half_angle.sin_cos();
            if rho * sa + h * ca < 0.0 {
                w.magnitude()
            } else {
                rho * ca - h * sa
            }
        }
        AnalyticSurface::Torus {
            frame,
            major,
            minor,
        } => {
            let w = p - frame.origin;
            let z = w.dot(&frame.z);
            let rho = (w - frame.z * z).magnitude();
            (rho - major).hypot(z) - minor
        }
        AnalyticSurface::Revolved { .. } | AnalyticSurface::Helicoid { .. } => {
            crate::operations::boolean_general::csi::signed_distance(s, p)
        }
    }
}

/// The unit tangent of the intersection at `p`, `n_a × n_b`; `None` where
/// the surfaces are tangent or a normal is undefined.
fn tangent(a: &AnalyticSurface, b: &AnalyticSurface, p: Point3) -> Option<Vector3> {
    let t = a.normal_near(p)?.cross(&b.normal_near(p)?);
    (t.magnitude() > tol::TANGENT).then(|| t * (1.0 / t.magnitude()))
}

/// `p` moved onto both surfaces by Newton's method on their foot points and
/// normals; with `across`, kept in the plane through `p` square to it
/// (springrep `refine`).
fn refine(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    p: Point3,
    across: Option<Vector3>,
) -> Option<Point3> {
    let mut x = p;
    for _ in 0..100 {
        let (qa, qb) = (a.foot(x), b.foot(x));
        let (na, nb) = (a.normal_near(x)?, b.normal_near(x)?);
        if qa.distance(&x) <= 1e-3 * tol::LINEAR && qb.distance(&x) <= 1e-3 * tol::LINEAR {
            return Some(x);
        }
        let (ra, rb) = (na.dot(&(qa - x)), nb.dot(&(qb - x)));
        let step = match across {
            None => {
                let (aa, ab, bb) = (na.dot(&na), na.dot(&nb), nb.dot(&nb));
                let det = aa * bb - ab * ab;
                if det.abs() <= 1e-14 {
                    return None;
                }
                let l1 = (ra * bb - ab * rb) / det;
                let l2 = (aa * rb - ab * ra) / det;
                na * l1 + nb * l2
            }
            Some(t) => {
                let det = na.dot(&nb.cross(&t));
                if det.abs() <= 1e-14 {
                    return None;
                }
                let rt = t.dot(&(p - x));
                (nb.cross(&t) * ra + t.cross(&na) * rb + na.cross(&nb) * rt) * (1.0 / det)
            }
        };
        x += step;
        if !x.is_finite() {
            return None;
        }
        if step.magnitude() <= 1e-15 * (1.0 + x.magnitude()) {
            let near = 1e-2 * tol::LINEAR;
            return (a.distance(x) <= near && b.distance(x) <= near).then_some(x);
        }
    }
    None
}

/// Where the surfaces come nearest each other from `start`, by alternating
/// projections, `x ← (foot_a(x) + foot_b(x)) / 2`: they settle on the middle
/// of a common normal, which Newton's two-normal step cannot reach where the
/// normals turn parallel. A point of both surfaces only if they meet there.
fn closest_meeting(a: &AnalyticSurface, b: &AnalyticSurface, start: Point3) -> Option<Point3> {
    let mut x = start;
    for _ in 0..400 {
        let next = (a.foot(x) + b.foot(x)) * 0.5;
        let moved = next.distance(&x);
        x = next;
        if !x.is_finite() {
            return None;
        }
        if moved <= 1e-15 * (1.0 + x.magnitude()) {
            break;
        }
    }
    (a.distance(x) <= tol::LINEAR && b.distance(x) <= tol::LINEAR).then_some(x)
}

/// The sine of the angle between the normals at `p`.
fn sine(a: &AnalyticSurface, b: &AnalyticSurface, p: Point3) -> Option<f64> {
    Some(a.normal_near(p)?.cross(&b.normal_near(p)?).magnitude())
}

/// The point where two surfaces that touch near `start` touch: on `a`, where
/// the normals are parallel (`n_a × n_b = 0`, a critical point of `b`'s
/// distance over `a`), by Newton's method with a difference Jacobian;
/// reported midway to `b`. `None` where they stay more than the tolerance
/// apart there.
fn touch_point(a: &AnalyticSurface, b: &AnalyticSurface, start: Point3) -> Option<Point3> {
    let mut x = a.foot(start);
    for _ in 0..40 {
        let na = a.normal_near(x)?;
        let e1 = na.perpendicular();
        let e2 = na.cross(&e1);
        // n_a × n_b at p, in the frame at x: zero where the normals are
        // parallel, each surface's turning counted.
        let g = |p: Point3| -> Option<[f64; 2]> {
            let c = a.normal_near(p)?.cross(&b.normal_near(p)?);
            Some([c.dot(&e1), c.dot(&e2)])
        };
        let eps = 1e-6;
        let g0 = g(x)?;
        let g1 = g(a.foot(x + e1 * eps))?;
        let g2 = g(a.foot(x + e2 * eps))?;
        let j = [
            [(g1[0] - g0[0]) / eps, (g2[0] - g0[0]) / eps],
            [(g1[1] - g0[1]) / eps, (g2[1] - g0[1]) / eps],
        ];
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        if det.abs() <= 1e-300 || !det.is_finite() {
            break;
        }
        let d1 = (-g0[0] * j[1][1] + g0[1] * j[0][1]) / det;
        let d2 = (-g0[1] * j[0][0] + g0[0] * j[1][0]) / det;
        let next = a.foot(x + e1 * d1 + e2 * d2);
        let moved = next.distance(&x);
        x = next;
        if !x.is_finite() || moved > 1.0 {
            return None;
        }
        if moved <= 1e-14 * (1.0 + x.magnitude()) {
            break;
        }
    }
    let q = b.foot(x);
    (q.distance(&x) <= tol::LINEAR).then(|| (x + q) * 0.5)
}

/// How deep the lens a small traced branch bounds is, at most: a branch of
/// diameter `D` whose normals part by at most `θ` bounds a lens of depth about
/// `θ·D/4` (the surfaces' relative curvature about `2θ/D`, the lens's depth
/// that times `D²/8`).
fn lens_depth(a: &AnalyticSurface, b: &AnalyticSurface, pts: &[Point3]) -> f64 {
    let Some(&first) = pts.first() else {
        return 0.0;
    };
    let (mut lo, mut hi) = (first, first);
    let mut theta: f64 = 0.0;
    for p in pts {
        lo = Point3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = Point3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        theta = theta.max(sine(a, b, *p).unwrap_or(1.0));
    }
    theta * (hi - lo).magnitude() / 4.0
}

/// The box to march in: the region, cut to the bounded surfaces' boxes.
fn march_box(a: &AnalyticSurface, b: &AnalyticSurface, region: &BBox) -> Result<(Point3, Point3)> {
    let bounded = |s: &AnalyticSurface| -> Option<(Point3, Point3)> {
        let reach = match *s {
            AnalyticSurface::Sphere { radius, .. } => radius,
            AnalyticSurface::Torus { major, minor, .. } => major + minor,
            _ => return None,
        };
        let c = s.frame().origin;
        let r = Vector3::new(1.0, 1.0, 1.0) * (reach + tol::LINEAR);
        Some((c - r, c + r))
    };
    let empty = !(region.min.x <= region.max.x
        && region.min.y <= region.max.y
        && region.min.z <= region.max.z);
    let mut boxes: Vec<(Point3, Point3)> = [a, b].into_iter().filter_map(bounded).collect();
    if !empty {
        boxes.push((region.min, region.max));
    }
    let mut it = boxes.into_iter();
    let (mut lo, mut hi) = it.next().ok_or(GeneralSsiError::Unbounded)?;
    for (l, h) in it {
        lo = Point3::new(lo.x.max(l.x), lo.y.max(l.y), lo.z.max(l.z));
        hi = Point3::new(hi.x.min(h.x), hi.y.min(h.y), hi.z.min(h.z));
    }
    Ok((lo, hi))
}

/// A point where one surface has no single normal, lying on the other.
fn singular_meeting(a: &AnalyticSurface, b: &AnalyticSurface) -> Option<&'static str> {
    for (s, other) in [(a, b), (b, a)] {
        match *s {
            AnalyticSurface::Cone { frame, .. }
                if other.distance(frame.origin) <= 1e3 * tol::LINEAR =>
            {
                return Some("a cone's apex lies on the other surface");
            }
            AnalyticSurface::Torus {
                frame,
                major,
                minor,
            } if major <= minor => {
                let h = ((minor - major) * (minor + major)).max(0.0).sqrt();
                for p in [frame.origin + frame.z * h, frame.origin - frame.z * h] {
                    if other.distance(p) <= 1e3 * tol::LINEAR {
                        return Some("a spindle torus's pinch lies on the other surface");
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// The seeds of the intersection, and the touching points found in pairs
/// that never separate.
struct Seeds {
    points: Vec<Point3>,
    touching: Vec<Point3>,
    /// Seeds where the surfaces all but touch: touching points if no branch
    /// deeper than the tolerance grows from them.
    near_touch: Vec<Point3>,
}

fn seeds(
    (a, pa): (&AnalyticSurface, &Param),
    (b, pb): (&AnalyticSurface, &Param),
    (lo, hi): (Point3, Point3),
) -> Result<Seeds> {
    let tiny = TINY * (hi - lo).magnitude().max(tol::LINEAR);
    let mut stack: Vec<(Cell, Cell)> = Vec::new();
    for ca in pa.cells().into_iter().filter(|c| c.overlaps(lo, hi)) {
        for cb in pb.cells().into_iter().filter(|c| c.overlaps(lo, hi)) {
            stack.push((ca, cb));
        }
    }
    let mut out = Seeds {
        points: Vec::new(),
        touching: Vec::new(),
        near_touch: Vec::new(),
    };
    let (mut pairs, mut small) = (0usize, 0usize);
    while let Some((ca, cb)) = stack.pop() {
        pairs += 1;
        if pairs > MAX_PAIRS {
            return Err(GeneralSsiError::MarchBudget {
                what: "cell pairs",
                limit: MAX_PAIRS,
            });
        }
        if !ca.overlaps(cb.lo, cb.hi) || !ca.overlaps(lo, hi) || !cb.overlaps(lo, hi) {
            continue;
        }
        if separated(&ca, &cb) {
            edge_seeds(pa, &ca, b, &mut out.points);
            edge_seeds(pb, &cb, a, &mut out.points);
            continue;
        }
        if ca.size <= tiny && cb.size <= tiny {
            small += 1;
            if small > MAX_SMALL {
                return Err(GeneralSsiError::MarchBudget {
                    what: "smallest cell pairs",
                    limit: MAX_SMALL,
                });
            }
            let mid = |c: &Cell, p: &Param| p.eval(0.5 * (c.u.0 + c.u.1), 0.5 * (c.v.0 + c.v.1));
            let start = (mid(&ca, pa) + mid(&cb, pb)) * 0.5;
            // A touching point found already answers the pairs about it.
            let mut known = out.touching.iter().chain(&out.near_touch);
            if known.any(|t| t.distance(&start) <= 4.0 * tiny) {
                continue;
            }
            if let Some(q) = refine(a, b, start, None).or_else(|| closest_meeting(a, b, start)) {
                if tangent(a, b, q).is_some() {
                    out.points.push(q);
                    if sine(a, b, q).is_some_and(|x| x < STALL_SIN) {
                        out.near_touch.push(q);
                    }
                } else {
                    out.touching.push(q);
                }
            }
            continue;
        }
        if ca.size >= cb.size {
            for half in ca.split(pa) {
                stack.push((half, cb));
            }
        } else {
            for half in cb.split(pb) {
                stack.push((ca, half));
            }
        }
    }
    Ok(out)
}

/// The crossings of the cell's edges with the surface `other`, bisected on
/// its signed distance: points of the cell's surface exactly, and of
/// `other` to the bisection's last bit.
fn edge_seeds(p: &Param, c: &Cell, other: &AnalyticSurface, out: &mut Vec<Point3>) {
    for (fixed_u, at, (r0, r1)) in c.edges() {
        let point = |t: f64| {
            if fixed_u {
                p.eval(at, t)
            } else {
                p.eval(t, at)
            }
        };
        let f = |t: f64| signed(other, point(t));
        let ts: Vec<f64> = (0..=EDGE_READINGS)
            .map(|k| r0 + (r1 - r0) * k as f64 / EDGE_READINGS as f64)
            .collect();
        let fs: Vec<f64> = ts.iter().map(|&t| f(t)).collect();
        for k in 0..EDGE_READINGS {
            let (mut x0, mut x1, mut f0) = (ts[k], ts[k + 1], fs[k]);
            if f0 == 0.0 {
                out.push(point(x0));
                continue;
            }
            if (f0 > 0.0) == (fs[k + 1] > 0.0) {
                continue;
            }
            for _ in 0..80 {
                let m = 0.5 * (x0 + x1);
                if m <= x0 || m >= x1 {
                    break;
                }
                let fm = f(m);
                if (fm > 0.0) == (f0 > 0.0) {
                    (x0, f0) = (m, fm);
                } else {
                    x1 = m;
                }
            }
            out.push(point(0.5 * (x0 + x1)));
        }
    }
}

/// The step a walk starts at near `p`: a tenth of the smaller radius of
/// curvature of either surface there, and of the box.
fn step_at(s: &AnalyticSurface, p: Point3) -> f64 {
    match *s {
        AnalyticSurface::Plane { .. } => f64::INFINITY,
        AnalyticSurface::Cylinder { radius, .. } | AnalyticSurface::Sphere { radius, .. } => radius,
        AnalyticSurface::Torus { minor, .. } => minor,
        AnalyticSurface::Cone { frame, half_angle } => p.distance(&frame.origin) * half_angle.sin(),
        AnalyticSurface::Revolved { meridian, .. } => meridian.finest(),
        AnalyticSurface::Helicoid { rise, .. } => rise.abs(),
    }
}

fn inside(p: Point3, lo: Point3, hi: Point3) -> bool {
    p.x >= lo.x && p.x <= hi.x && p.y >= lo.y && p.y <= hi.y && p.z >= lo.z && p.z <= hi.z
}

/// One direction of a branch from `p0` (springrep `walk`): its points, and
/// whether it closed back on `p0`.
fn walk(
    a: &AnalyticSurface,
    b: &AnalyticSurface,
    p0: Point3,
    sign: f64,
    h_max: f64,
    (lo, hi): (Point3, Point3),
) -> Result<(Vec<Point3>, bool)> {
    let h_min = h_max * 1e-7;
    let mut pts = vec![p0];
    let Some(t0) = tangent(a, b, p0) else {
        return Ok((pts, false));
    };
    let t0 = t0 * sign;
    let (mut p, mut h, mut travelled) = (p0, h_max, 0.0);
    for _ in 0..MAX_STEPS {
        let Some(t) = tangent(a, b, p) else {
            return Ok((pts, false));
        };
        let t = t * sign;
        let mut accepted = None;
        while h >= h_min {
            if let Some(q) = refine(a, b, p + t * h, Some(t)) {
                let step = q.distance(&p);
                let turn_ok =
                    tangent(a, b, q).is_some_and(|tq| (tq * sign).dot(&t) > MAX_TURN.cos());
                let ahead = (q - p).dot(&t) > 0.5 * step;
                if step > 0.3 * h && step < 1.7 * h && turn_ok && ahead {
                    accepted = Some(q);
                    break;
                }
            }
            h *= 0.5;
        }
        // A walk the steps cannot advance has come to where the surfaces
        // turn tangent: the branch ends there. Where they still cross at an
        // angle the stall is the correction failing, which no branch may
        // hide: a typed refusal.
        let Some(q) = accepted else {
            let crossing = match (a.normal_near(p), b.normal_near(p)) {
                (Some(na), Some(nb)) => na.cross(&nb).magnitude() > STALL_SIN,
                _ => false,
            };
            if crossing {
                return Err(GeneralSsiError::Numerical(
                    "a marched step could not advance where the surfaces cross",
                ));
            }
            return Ok((pts, false));
        };
        travelled += q.distance(&p);
        let gap = q.distance(&p0);
        let arriving = tangent(a, b, q).is_some_and(|tq| (tq * sign).dot(&t0) > 0.0);
        if travelled > 3.0 * h && gap < 1.5 * h && (p0 - p).dot(&t) > 0.0 && arriving {
            if gap > tol::LINEAR {
                pts.push(q);
            }
            return Ok((pts, true));
        }
        pts.push(q);
        p = q;
        if !inside(q, lo, hi) {
            return Ok((pts, false));
        }
        h = (h * 1.5).min(h_max);
    }
    Err(GeneralSsiError::MarchBudget {
        what: "steps of one walk",
        limit: MAX_STEPS,
    })
}

/// Whether `q` lies on the traced polyline `pts`: within a tenth of a span of
/// one of its spans (a step turns at most [`MAX_TURN`], so the branch strays
/// from its chord by about an eightieth of it).
fn on_polyline(q: Point3, pts: &[Point3], closed: bool) -> bool {
    let n = pts.len();
    let spans = if closed { n } else { n.saturating_sub(1) };
    (0..spans).any(|i| {
        let (p, r) = (pts[i], pts[(i + 1) % n]);
        let d = r - p;
        let len2 = d.magnitude_squared();
        let t = if len2 > 0.0 {
            ((q - p).dot(&d) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p + d * t).distance(&q) <= 0.1 * len2.sqrt() + 10.0 * tol::LINEAR
    })
}

/// The walked branch as a curve under the fit contract: its exact points are
/// the polyline's at a chord length, corrected onto both surfaces square to
/// the polyline there.
fn fit(a: &AnalyticSurface, b: &AnalyticSurface, pts: &[Point3], closed: bool) -> Result<SsiCurve> {
    let n = pts.len();
    let spans = if closed { n } else { n - 1 };
    let mut at = Vec::with_capacity(spans + 1);
    at.push(0.0);
    for i in 0..spans {
        let l = at[i] + pts[i].distance(&pts[(i + 1) % n]);
        at.push(l);
    }
    let total = at[spans];
    let sample = |s: f64, _: Option<Point3>| -> Point3 {
        let i = match at.binary_search_by(|x| x.total_cmp(&s)) {
            Ok(i) => i.min(spans - 1),
            Err(i) => i.saturating_sub(1).min(spans - 1),
        };
        let (p, r) = (pts[i], pts[(i + 1) % n]);
        let len = at[i + 1] - at[i];
        let f = if len > 0.0 { (s - at[i]) / len } else { 0.0 };
        let x = p + (r - p) * f;
        let across = unit(r - p);
        refine(a, b, x, across)
            .or_else(|| refine(a, b, x, None))
            .unwrap_or(Point3::new(f64::NAN, f64::NAN, f64::NAN))
    };
    let c = IntersectionCurve::fit_sampled_seeded(
        &sample,
        (0.0, total),
        *a,
        *b,
        closed,
        spans.clamp(8, 1024),
    )?;
    let range = c.domain();
    Ok(SsiCurve {
        curve: RawCurve::Fitted(c),
        range,
        closed,
        tangent: false,
    })
}

/// The intersection of `a` and `b` within `region`, marched.
pub(super) fn intersect(a: &AnalyticSurface, b: &AnalyticSurface, region: &BBox) -> Result<Ssi> {
    if let Some(why) = singular_meeting(a, b) {
        return Err(GeneralSsiError::Singular(why));
    }
    let (lo, hi) = march_box(a, b, region)?;
    if !(lo.x <= hi.x && lo.y <= hi.y && lo.z <= hi.z) {
        return Ok(Ssi::Curves(Curves::default()));
    }
    let (pa, pb) = (Param::new(a, lo, hi), Param::new(b, lo, hi));
    let found = seeds((a, &pa), (b, &pb), (lo, hi))?;
    // The seeds, one of each that lie within the tolerance of each other.
    let mut seen: HashMap<[i64; 3], ()> = HashMap::new();
    let key = |p: Point3| {
        let q = 1e6;
        [
            (p.x * q).round() as i64,
            (p.y * q).round() as i64,
            (p.z * q).round() as i64,
        ]
    };
    let seeds: Vec<Point3> = found
        .points
        .into_iter()
        .filter(|&p| seen.insert(key(p), ()).is_none())
        .collect();
    let diag = (hi - lo).magnitude();
    let grown = Vector3::new(1.0, 1.0, 1.0) * (0.02 * diag);
    let bounds = (lo - grown, hi + grown);
    let mut traced: Vec<(Vec<Point3>, bool)> = Vec::new();
    let mut stalled: Vec<Point3> = Vec::new();
    for s in seeds {
        if traced
            .iter()
            .any(|(pts, closed)| on_polyline(s, pts, *closed))
        {
            continue;
        }
        if traced.len() >= MAX_BRANCHES {
            return Err(GeneralSsiError::MarchBudget {
                what: "branches",
                limit: MAX_BRANCHES,
            });
        }
        let h_max = (0.1 * step_at(a, s).min(step_at(b, s)))
            .min(0.02 * diag)
            .max(1e3 * tol::LINEAR);
        let (fore, closed) = walk(a, b, s, 1.0, h_max, bounds)?;
        let branch = if closed {
            (fore, true)
        } else {
            let (mut back, _) = walk(a, b, s, -1.0, h_max, bounds)?;
            back.reverse();
            back.pop();
            back.extend(fore);
            (back, false)
        };
        if branch.0.len() >= if branch.1 { 3 } else { 2 } {
            traced.push(branch);
        } else if sine(a, b, s).is_some_and(|x| x < STALL_SIN) {
            // A seed no step leaves: the surfaces touch about it.
            stalled.push(s);
        }
    }
    // A branch bounding a lens no deeper than the tolerance is the surfaces
    // touching, traced through the band where they lie within it of each
    // other: its touching point, not a curve.
    let mut touch: Vec<Point3> = found.touching;
    let mut kept_branches: Vec<(Vec<Point3>, bool)> = Vec::new();
    for (pts, closed) in traced {
        if lens_depth(a, b, &pts) <= tol::LINEAR {
            touch.extend(pts.first().copied());
        } else {
            kept_branches.push((pts, closed));
        }
    }
    for q in found.near_touch.into_iter().chain(stalled) {
        if !kept_branches.iter().any(|(pts, c)| on_polyline(q, pts, *c)) {
            touch.push(q);
        }
    }
    let mut out = Curves::default();
    for (pts, closed) in &kept_branches {
        out.curves.push(fit(a, b, pts, *closed)?);
    }
    let mut kept: Vec<Point3> = Vec::new();
    for q in touch {
        let Some(q) = touch_point(a, b, q) else {
            continue;
        };
        let near_branch = kept_branches
            .iter()
            .any(|(pts, closed)| on_polyline(q, pts, *closed));
        if !near_branch && kept.iter().all(|k| k.distance(&q) > 1e3 * tol::LINEAR) {
            kept.push(q);
        }
    }
    out.touching = kept;
    Ok(Ssi::Curves(out))
}
