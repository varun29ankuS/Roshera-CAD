//! Analytic ray-cast (#12 slice 1 / #14 ray primitive) — the sound visual
//! channel's foundation.
//!
//! A ray is intersected with each face's surface EXACTLY -- closed forms for
//! plane / sphere / cylinder / cone (quadratics) and torus (quartic), the
//! stretches a helicoid (a thread's flank) crosses the ray once each on, the same
//! closed forms for blend surfaces that lie on one of those (a spherical
//! fillet on its sphere, a toroidal fillet round a circle on its torus, a
//! fillet along a straight edge on its cylinder), and subdivision of the
//! Bézier patches of a NURBS surface for freeform faces -- and every candidate
//! hit is clipped to the face's real trim loops
//! ([`FaceMembership::contains_exact`]). The nearest surviving hit is returned
//! with the exact world point, the oriented surface normal, the distance, and
//! the FACE ID — so a pixel/probe resolves to `(entity, world-xyz, normal)`,
//! never an approximation off a mesh.
//!
//! A face whose surface none of these solve (a ruled surface between curved
//! rails, a surface of revolution of a freeform profile, a G2 blend, a
//! fillet along a curved spine) makes the query REFUSE with
//! [`RayUndecided`]: the ray used to pass straight through such a face, a
//! wrong hit or a wrong hidden line with no warning.
//!
//! Defect-revealing by construction: if a face is missing, no surface is there
//! to hit, so the ray passes through to whatever is behind (or nothing). A hole
//! in the B-Rep renders as see-through — the eye cannot report a surface that
//! is not in the model.

use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::face::{Face, FaceId, FaceOrientation};
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};
use crate::primitives::topology_builder::BRepModel;
use crate::tessellation::surface::FaceMembership;

/// One ray–solid intersection, fully recoverable to the B-Rep.
#[derive(Debug, Clone)]
pub struct RayHit {
    pub face_id: FaceId,
    /// Exact world-space hit point (on the analytic surface).
    pub point: Point3,
    /// Outward-oriented surface normal at the hit (face orientation applied).
    pub normal: Vector3,
    /// Ray parameter `t` (distance along a unit `direction`).
    pub distance: f64,
}

/// A ray query that cannot be answered honestly: a face of the solid lies on
/// a surface the ray solver cannot intersect exactly, so whether (and where)
/// the ray crosses it is unknown. Never read as "no hit".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "ray query undecided: face {face} lies on a {surface} surface, which the ray \
     solver cannot intersect exactly ({reason})"
)]
pub struct RayUndecided {
    /// The face the ray could not be intersected with.
    pub face: FaceId,
    /// Its surface's type name.
    pub surface: &'static str,
    /// Why: no exact solver for the surface, or the solver could not settle.
    pub reason: &'static str,
}

const EPS: f64 = 1e-7;

/// A NURBS net with its Bézier patches, ready for ray solves.
type PreparedNurbs = (
    crate::math::nurbs::NurbsSurface,
    Vec<crate::math::bezier_patch::BezierPatch>,
);

/// A crossing of a ray with a face's surface (before the trim clip): the ray
/// parameter, and the surface parameters when the solver produced them (a
/// NURBS patch solve); otherwise they are read back from the point.
#[derive(Debug, Clone, Copy)]
struct RayRoot {
    t: f64,
    uv: Option<(f64, f64)>,
    /// The point was solved on a carrier the face's surface lies on (a
    /// fillet's sphere, torus or cylinder), not on the surface itself: its
    /// parameters must reproduce it, or it is off the surface's own patch.
    on_carrier: bool,
}

/// Whether `p`, on the torus, is on the part of it round its tube's circle there and
/// not on the part from across the axis. A tube wider than its circle comes over the
/// axis; what is there is no foot of any point and on no face, and taken for one it
/// put a second crossing on a round's face, the angle of the first.
fn on_outer_sheet(ring: &Torus, p: Point3) -> bool {
    if ring.major_radius >= ring.minor_radius {
        return true;
    }
    let to = p - ring.center;
    let axis = ring.axis.normalize().unwrap_or(ring.axis);
    let high = to.dot(&axis);
    let out = (to - axis * high).magnitude();
    let off = |out: f64| (out.hypot(high) - ring.minor_radius).abs();
    off(out - ring.major_radius) <= off(out + ring.major_radius)
}

/// Every crossing of the ray `o + t·d` (`d` unit) with `surface`, `t` any
/// sign, or why there is no exact answer.
fn surface_ray_roots(
    surface: &dyn Surface,
    o: Point3,
    d: Vector3,
    prepared: Option<&PreparedNurbs>,
    profile: Option<&[RevolutionSegment]>,
) -> Result<Vec<RayRoot>, &'static str> {
    if let Some(ts) = analytic_ray_ts(surface, o, d) {
        let ring = surface.as_any().downcast_ref::<Torus>();
        return Ok(ts
            .into_iter()
            .filter(|&t| ring.is_none_or(|ring| on_outer_sheet(ring, o + d * t)))
            .map(|t| RayRoot {
                t,
                uv: None,
                on_carrier: false,
            })
            .collect());
    }
    if let Some(h) = surface
        .as_any()
        .downcast_ref::<crate::primitives::helicoid::Helicoid>()
    {
        return helicoid_ray_roots(h, o, d);
    }
    if ruled_between_closed_rails(surface) {
        return Err(
            "a ruled surface between closed rails: its trim is not yet read \
                    correctly (the surface is not periodic in u)",
        );
    }
    if let Some(r) = surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::SurfaceOfRevolution>()
    {
        let built;
        let segments = match profile {
            Some(p) => Some(p),
            None => {
                built = revolution_segments(r);
                built.as_deref()
            }
        };
        if let Some(segments) = segments {
            return revolution_ray_roots(r, segments, o, d);
        }
    }
    if let Some(carrier) = exact_carrier(surface) {
        if let Some(ts) = analytic_ray_ts(carrier.as_ref(), o, d) {
            return Ok(ts
                .into_iter()
                .map(|t| RayRoot {
                    t,
                    uv: None,
                    on_carrier: true,
                })
                .collect());
        }
    }
    let solved = match prepared {
        Some((net, patches)) => Some(nurbs_ray_roots(net, Some(patches), o, d)),
        None => nurbs_of(surface).map(|net| nurbs_ray_roots(&net, None, o, d)),
    };
    if let Some(solved) = solved {
        let revolution = surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::SurfaceOfRevolution>();
        return solved.and_then(|roots| {
            roots
                .into_iter()
                .map(|(t, uv)| {
                    // A surface of revolution's net is swept by a rational
                    // arc whose parameter is not the angle: read the angle
                    // back from the point.
                    let uv = match revolution {
                        Some(r) => (uv.0, revolution_angle(r, uv.0, o + d * t)?),
                        None => uv,
                    };
                    Ok(RayRoot {
                        t,
                        uv: Some(uv),
                        on_carrier: false,
                    })
                })
                .collect()
        });
    }
    Err("no exact ray solver for this surface type")
}

/// One rational Bézier segment of a surface of revolution's profile, over
/// the profile parameters `[k0, k1]`: its control points relative to the
/// axis origin, homogenised (`w·(P − A)`, `w`).
#[derive(Debug, Clone)]
pub(crate) struct RevolutionSegment {
    k0: f64,
    k1: f64,
    points: Vec<(Vector3, f64)>,
}

/// A surface of revolution's profile as rational Bézier segments, when the
/// profile is a NURBS curve with positive weights or a line (Piegl & Tiller
/// A5.6: every interior knot raised to the degree). `None` for any other
/// profile.
fn revolution_segments(
    r: &crate::primitives::surface::SurfaceOfRevolution,
) -> Option<Vec<RevolutionSegment>> {
    use crate::primitives::curve::{Curve, Line, NurbsCurve};
    let c = r.profile_curve.as_ref();
    let any = c.as_any();
    let (degree, points, weights, knots) = if let Some(n) = any.downcast_ref::<NurbsCurve>() {
        (
            n.degree,
            n.control_points.clone(),
            n.weights.clone(),
            n.knots.clone(),
        )
    } else if any.is::<Line>() {
        let pr = c.parameter_range();
        let (p0, p1) = (c.point_at(pr.start).ok()?, c.point_at(pr.end).ok()?);
        (
            1,
            vec![p0, p1],
            vec![1.0, 1.0],
            vec![pr.start, pr.start, pr.end, pr.end],
        )
    } else {
        return None;
    };
    if degree == 0 || !weights.iter().all(|&w| w > 0.0 && w.is_finite()) {
        return None;
    }
    let mut curve = crate::math::nurbs::NurbsCurve::new(points, weights, knots, degree).ok()?;
    let values = curve.knots.values().to_vec();
    let (lo, hi) = (
        *values.get(degree)?,
        *values.get(values.len().checked_sub(degree + 1)?)?,
    );
    let mut interior: Vec<f64> = Vec::new();
    for &k in &values {
        if k > lo && k < hi && interior.last().is_none_or(|l| (k - l).abs() > 0.0) {
            interior.push(k);
        }
    }
    for k in interior {
        let m = curve.knots.multiplicity(k);
        if m < degree {
            curve.insert_knot(k, degree - m).ok()?;
        }
    }
    let values = curve.knots.values().to_vec();
    let mut breaks: Vec<f64> = Vec::new();
    for &k in &values {
        if k >= lo && k <= hi && breaks.last().is_none_or(|l| k > *l) {
            breaks.push(k);
        }
    }
    let n = curve.control_points.len();
    let segs = breaks.len().checked_sub(1)?;
    if segs == 0 || n != segs * degree + 1 {
        return None;
    }
    let mut out = Vec::with_capacity(segs);
    for i in 0..segs {
        let points = (0..=degree)
            .map(|j| {
                let k = i * degree + j;
                let w = curve.weights[k];
                ((curve.control_points[k] - r.axis_origin) * w, w)
            })
            .collect();
        out.push(RevolutionSegment {
            k0: breaks[i],
            k1: breaks[i + 1],
            points,
        });
    }
    Some(out)
}

/// The product of two polynomials in Bernstein form (degrees `p`, `q`) in
/// Bernstein form of degree `p + q`.
fn bernstein_mul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let (p, q) = (a.len() - 1, b.len() - 1);
    let binom = |n: usize, k: usize| -> f64 {
        (0..k).fold(1.0, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
    };
    let mut c = vec![0.0; p + q + 1];
    for (i, &ai) in a.iter().enumerate() {
        for (j, &bj) in b.iter().enumerate() {
            c[i + j] += binom(p, i) * binom(q, j) * ai * bj;
        }
    }
    for (k, ck) in c.iter_mut().enumerate() {
        *ck /= binom(p + q, k);
    }
    c
}

/// De Casteljau split of a Bernstein polynomial at `t`.
fn bernstein_split(c: &[f64], t: f64) -> (Vec<f64>, Vec<f64>) {
    let n = c.len();
    let mut work = c.to_vec();
    let mut left = Vec::with_capacity(n);
    let mut right = vec![0.0; n];
    for r in 0..n {
        left.push(work[0]);
        right[n - 1 - r] = work[n - 1 - r];
        for k in 0..n - 1 - r {
            work[k] = (1.0 - t) * work[k] + t * work[k + 1];
        }
    }
    (left, right)
}

fn bernstein_eval(c: &[f64], t: f64) -> f64 {
    let mut work = c.to_vec();
    let n = work.len();
    for r in 1..n {
        for k in 0..n - r {
            work[k] = (1.0 - t) * work[k] + t * work[k + 1];
        }
    }
    work[0]
}

/// Every root in `[0, 1]` of a polynomial in Bernstein form, as local
/// parameters. Isolated by the Bernstein sign rule (no sign change among the
/// coefficients: no root; exactly one: exactly one root, then bisected to
/// the rounding floor), halving where it cannot decide. A stretch the
/// polynomial vanishes on (every coefficient at the rounding floor `tiny`)
/// is returned in `flat`. A tangent root (coefficients touching zero without
/// changing sign) is reported once its interval has shrunk to the rounding
/// floor with the polynomial there at most `tiny`.
fn bernstein_roots(c: &[f64], tiny: f64) -> Result<(Vec<f64>, bool), &'static str> {
    const MAX_DEPTH: usize = 52;
    let mut roots = Vec::new();
    let mut flat = false;
    let mut stack: Vec<(Vec<f64>, f64, f64, usize)> = vec![(c.to_vec(), 0.0, 1.0, 0)];
    let mut examined = 0usize;
    while let Some((cs, a, b, depth)) = stack.pop() {
        examined += 1;
        if examined > 200_000 {
            return Err("the profile ray solve did not settle");
        }
        if cs.iter().all(|v| v.abs() <= tiny) {
            flat = true;
            continue;
        }
        let (min, max) = cs
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            });
        if min > tiny || max < -tiny {
            continue;
        }
        let signs: Vec<f64> = cs.iter().copied().filter(|v| v.abs() > tiny).collect();
        let changes = signs
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        let ends_opposite = cs[0].abs() > tiny
            && cs[cs.len() - 1].abs() > tiny
            && (cs[0] < 0.0) != (cs[cs.len() - 1] < 0.0);
        if changes == 1 && ends_opposite {
            // Exactly one root: bisect on the sign of the ends.
            let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
            let f_lo = cs[0];
            for _ in 0..200 {
                let mid = 0.5 * (lo + hi);
                if mid <= lo || mid >= hi {
                    break;
                }
                let fm = bernstein_eval(&cs, mid);
                if (fm < 0.0) == (f_lo < 0.0) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            roots.push(a + (b - a) * 0.5 * (lo + hi));
            continue;
        }
        if depth >= MAX_DEPTH || (b - a) <= 1e-15 * (1.0 + a.abs()) {
            // Shrunk to the rounding floor and the hull still reaches zero: a
            // tangent root where the polynomial is at the floor, else refuse.
            let mid = bernstein_eval(&cs, 0.5);
            if mid.abs() <= tiny * 1e3 {
                roots.push(0.5 * (a + b));
                continue;
            }
            return Err("the profile ray solve did not settle (a ray grazing the surface)");
        }
        let (l, r) = bernstein_split(&cs, 0.5);
        let m = 0.5 * (a + b);
        stack.push((l, a, m, depth + 1));
        stack.push((r, m, b, depth + 1));
    }
    roots.sort_by(|x, y| x.total_cmp(y));
    roots.dedup_by(|x, y| (*x - *y).abs() <= 1e-12);
    Ok((roots, flat))
}

/// Every crossing of the ray `o + t·d` (`d` unit) with a surface of
/// revolution, from its profile alone. In the axis frame the ray's height is
/// linear in `t` and its squared distance from the axis `Q(t)` quadratic;
/// the profile gives height `h(s)` and squared radius `ρ²(s)`. Off square to
/// the axis, `t(s) = (h(s) − h0)/d_a` and the crossings are the roots of
/// `W²·(ρ²(s) − Q(t(s)))`, a polynomial of twice the profile's degree on each
/// rational Bézier segment (in Bernstein form: products of the segment's
/// homogenised coordinates). Square to the axis, the roots of
/// `h(s) = h0` (one degree), each giving the `t`s of `Q(t) = ρ²(s)`. Roots
/// are isolated by [`bernstein_roots`]; `u` is the profile parameter, `v`
/// the turn read from the point ([`revolution_angle`]). A ray lying in the
/// surface over a stretch (along a straight band of the profile, or in the
/// plane of a flat one) crosses nothing there, as a ray along a cylinder or
/// in a plane crosses neither.
fn revolution_ray_roots(
    r: &crate::primitives::surface::SurfaceOfRevolution,
    segments: &[RevolutionSegment],
    o: Point3,
    d: Vector3,
) -> Result<Vec<RayRoot>, &'static str> {
    let a = r.axis_direction;
    let w0 = o - r.axis_origin;
    let (h0, da) = (w0.dot(&a), d.dot(&a));
    let (wp, dp) = (w0 - a * h0, d - a * da);
    let (q0, q1, q2) = (wp.dot(&wp), 2.0 * wp.dot(&dp), dp.dot(&dp));
    let scale = segments
        .iter()
        .flat_map(|s| s.points.iter().map(|(p, w)| p.magnitude() / w))
        .fold(1.0_f64 + w0.magnitude(), f64::max);
    let mut out: Vec<RayRoot> = Vec::new();
    let mut push = |t: f64, u: f64, out: &mut Vec<RayRoot>| -> Result<(), &'static str> {
        let p = o + d * t;
        let v = revolution_angle(r, u, p)?;
        if !out.iter().any(|x| (x.t - t).abs() <= 1e-9 * scale) {
            out.push(RayRoot {
                t,
                uv: Some((u, v)),
                on_carrier: false,
            });
        }
        Ok(())
    };
    for seg in segments {
        let hn: Vec<f64> = seg.points.iter().map(|(p, _)| p.dot(&a)).collect();
        let wv: Vec<f64> = seg.points.iter().map(|&(_, w)| w).collect();
        let xs: Vec<f64> = seg.points.iter().map(|(p, _)| p.x).collect();
        let ys: Vec<f64> = seg.points.iter().map(|(p, _)| p.y).collect();
        let zs: Vec<f64> = seg.points.iter().map(|(p, _)| p.z).collect();
        let to_u = |s: f64| seg.k0 + s * (seg.k1 - seg.k0);
        // Height numerator less h0·W: zero where the profile is level with
        // the ray's height h0.
        let level: Vec<f64> = hn.iter().zip(&wv).map(|(h, w)| h - h0 * w).collect();
        // ρ²·W² = |X|² − (X·a)².
        let r2: Vec<f64> = {
            let xx = bernstein_mul(&xs, &xs);
            let yy = bernstein_mul(&ys, &ys);
            let zz = bernstein_mul(&zs, &zs);
            let hh = bernstein_mul(&hn, &hn);
            (0..xx.len())
                .map(|k| xx[k] + yy[k] + zz[k] - hh[k])
                .collect()
        };
        let ww = bernstein_mul(&wv, &wv);
        if da.abs() > 1e-9 {
            // W²Q(t(s)) = q0 W² + q1 W·level/da + q2 level²/da².
            let wl = bernstein_mul(&wv, &level);
            let ll = bernstein_mul(&level, &level);
            let g: Vec<f64> = (0..r2.len())
                .map(|k| r2[k] - (q0 * ww[k] + q1 * wl[k] / da + q2 * ll[k] / (da * da)))
                .collect();
            // The rounding floor is set by the size of the TERMS, not of
            // their difference: where the ray lies in the surface the
            // difference is rounding noise on terms of size ρ²W².
            let terms = (0..r2.len())
                .map(|k| {
                    r2[k].abs()
                        + (q0 * ww[k]).abs()
                        + (q1 * wl[k] / da).abs()
                        + (q2 * ll[k] / (da * da)).abs()
                })
                .fold(0.0_f64, f64::max);
            let tiny = 1e-11 * terms;
            let (roots, _flat) = bernstein_roots(&g, tiny)?;
            for s in roots {
                let w = bernstein_eval(&wv, s);
                let h = bernstein_eval(&hn, s) / w;
                push((h - h0) / da, to_u(s), &mut out)?;
            }
        } else {
            let terms = hn
                .iter()
                .zip(&wv)
                .map(|(h, w)| h.abs() + (h0 * w).abs())
                .fold(0.0_f64, f64::max);
            let tiny = 1e-12 * terms;
            let (roots, _flat) = bernstein_roots(&level, tiny)?;
            for s in roots {
                let w = bernstein_eval(&wv, s);
                let rho2 = bernstein_eval(&r2, s) / (w * w);
                for t in solve_quadratic(q2, q1, q0 - rho2) {
                    push(t, to_u(s), &mut out)?;
                }
            }
        }
    }
    out.sort_by(|x, y| x.t.total_cmp(&y.t));
    Ok(out)
}

/// The rotation angle `v` of point `p` (on surface `r` at profile parameter
/// `u`) about the axis, from the profile point `C(u)`: the kernel's `v`
/// (`S(u, v)` is `C(u)` turned by `v`), taken in `[0, angle]` (or the turn
/// nearest it). A profile point on the axis turns nowhere: `v = 0`.
fn revolution_angle(
    r: &crate::primitives::surface::SurfaceOfRevolution,
    u: f64,
    p: Point3,
) -> Result<f64, &'static str> {
    let a = r.axis_direction;
    let c = r
        .profile_curve
        .point_at(u)
        .map_err(|_| "the profile could not be evaluated at a crossing")?;
    let radial = |q: Point3| {
        let w = q - r.axis_origin;
        w - a * w.dot(&a)
    };
    let (m, q) = (radial(c), radial(p));
    if m.magnitude() <= 1e-12 * (1.0 + c.magnitude()) {
        return Ok(0.0);
    }
    let v = m.cross(&q).dot(&a).atan2(m.dot(&q));
    let v = if v < 0.0 {
        v + std::f64::consts::TAU
    } else {
        v
    };
    // The turn of `v` in (or nearest) [0, angle].
    let span = r.angle.abs();
    let gap = |x: f64| (x - span).max(-x).max(0.0);
    let alt = v - std::f64::consts::TAU;
    Ok(if gap(alt) < gap(v) { alt } else { v })
}

/// The analytic surface a blend surface lies on, when it lies wholly on one:
/// a spherical fillet on its sphere; a toroidal fillet whose centre curve is
/// a circle on the torus round that circle (its points are the centre curve
/// plus the minor radius across the curve's tangent); a cylindrical fillet
/// along a STRAIGHT spine on the cylinder round the spine (its points are
/// the spine plus the radius across the spine's direction). A ray crossing
/// the carrier crosses the blend there or nowhere -- the parameters of the
/// point decide ([`RayRoot::on_carrier`]).
pub(crate) fn exact_carrier(surface: &dyn Surface) -> Option<Box<dyn Surface>> {
    use crate::primitives::curve::{Arc, Circle, Line};
    use crate::primitives::fillet_surfaces::{CylindricalFillet, SphericalFillet, ToroidalFillet};
    let any = surface.as_any();
    if let Some(f) = any.downcast_ref::<SphericalFillet>() {
        return Sphere::new(f.center, f.radius)
            .ok()
            .map(|s| Box::new(s) as Box<dyn Surface>);
    }
    if let Some(f) = any.downcast_ref::<ToroidalFillet>() {
        let curve = f.center_curve.as_any();
        let (center, normal, major) = if let Some(c) = curve.downcast_ref::<Circle>() {
            (c.center(), c.normal(), c.radius())
        } else if let Some(a) = curve.downcast_ref::<Arc>() {
            (a.center, a.normal, a.radius)
        } else {
            return None;
        };
        let axis = normal.normalize().ok()?;
        if !(major > 0.0 && f.minor_radius > 0.0) {
            return None;
        }
        return Some(Box::new(Torus {
            center,
            axis,
            major_radius: major,
            minor_radius: f.minor_radius,
            ref_dir: axis.perpendicular().normalize().ok()?,
            param_limits: None,
        }));
    }
    if let Some(f) = any.downcast_ref::<CylindricalFillet>() {
        let line = f.spine.as_any().downcast_ref::<Line>()?;
        let axis = line.direction().normalize().ok()?;
        return Cylinder::new(line.start, axis, f.radius)
            .ok()
            .map(|c| Box::new(c) as Box<dyn Surface>);
    }
    if let Some(r) = any.downcast_ref::<crate::primitives::surface::RuledSurface>() {
        return ruled_carrier(r);
    }
    if let Some(r) = any.downcast_ref::<crate::primitives::surface::SurfaceOfRevolution>() {
        return revolution_carrier(r);
    }
    None
}

/// The quadric a surface of revolution of a circle (or arc) lies on, when
/// the circle's plane holds the axis: a sphere when the circle's centre is on
/// the axis, else the torus round the axis through the centre with the
/// circle's radius as its tube. `None` otherwise.
fn revolution_carrier(
    r: &crate::primitives::surface::SurfaceOfRevolution,
) -> Option<Box<dyn Surface>> {
    use crate::primitives::curve::{Arc, Circle};
    let any = r.profile_curve.as_any();
    let (center, normal, radius) = if let Some(c) = any.downcast_ref::<Circle>() {
        (c.center(), c.normal(), c.radius())
    } else if let Some(c) = any.downcast_ref::<Arc>() {
        (c.center, c.normal, c.radius)
    } else {
        return None;
    };
    let axis = r.axis_direction.normalize().ok()?;
    let n = normal.normalize().ok()?;
    let scale = 1.0 + center.magnitude() + radius;
    let rel = center - r.axis_origin;
    // The circle's plane holds the axis: its normal is square to the axis and
    // the axis origin lies in it.
    if n.dot(&axis).abs() > 1e-9 || rel.dot(&n).abs() > 1e-9 * scale {
        return None;
    }
    let foot = r.axis_origin + axis * rel.dot(&axis);
    let major = (center - foot).magnitude();
    if major <= 1e-9 * scale {
        return Sphere::new(foot, radius)
            .ok()
            .map(|s| Box::new(s) as Box<dyn Surface>);
    }
    Some(Box::new(Torus {
        center: foot,
        axis,
        major_radius: major,
        minor_radius: radius,
        ref_dir: (center - foot).normalize().ok()?,
        param_limits: None,
    }))
}

/// Whether `surface` is a ruled surface whose rails both close on
/// themselves (a wall all round: each rail's two ends coincide). Its trim
/// membership misreads such a face -- `RuledSurface` reports itself open in
/// `u`, so the seam is not unwrapped and a parity grid round a cylinder wall
/// built so placed 351 (unrotated) and 482 (turned) of 1000 points wrong --
/// so rays refuse it rather than answer through a wrong trim.
fn ruled_between_closed_rails(surface: &dyn Surface) -> bool {
    let Some(r) = surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::RuledSurface>()
    else {
        return false;
    };
    let closed = |c: &dyn crate::primitives::curve::Curve| {
        let pr = c.parameter_range();
        match (c.point_at(pr.start), c.point_at(pr.end)) {
            (Ok(a), Ok(b)) => (a - b).magnitude() <= 1e-9 * (1.0 + a.magnitude()),
            _ => false,
        }
    };
    closed(r.curve1.as_ref()) && closed(r.curve2.as_ref())
}

/// The plane of a ruled surface between two straight rails whose four ends
/// lie in one plane (a chamfer along a straight edge): the surface is that
/// planar quadrilateral. `None` otherwise.
fn flat_ruled(r: &crate::primitives::surface::RuledSurface) -> Option<Plane> {
    use crate::primitives::curve::{Curve, Line};
    let ends = |c: &dyn Curve| -> Option<(Point3, Point3)> {
        if !c.as_any().is::<Line>() {
            return None;
        }
        let pr = c.parameter_range();
        Some((c.point_at(pr.start).ok()?, c.point_at(pr.end).ok()?))
    };
    let (a0, a1) = ends(r.curve1.as_ref())?;
    let (b0, b1) = ends(r.curve2.as_ref())?;
    let normal = (a1 - a0).cross(&(b0 - a0)).normalize().ok()?;
    let scale = 1.0
        + a0.magnitude()
            .max(a1.magnitude())
            .max(b0.magnitude())
            .max(b1.magnitude());
    if (b1 - a0).dot(&normal).abs() > 1e-9 * scale {
        return None;
    }
    Plane::from_point_normal(a0, normal).ok()
}

/// The quadric a ruled surface lies on, when it lies on one: between two
/// straight rails in one plane, that plane ([`flat_ruled`]); between two
/// circles (or arcs) round one axis in parallel planes, joined at every
/// parameter by a ruling through one apex (a cone: a chamfer on a round
/// edge), along the axis (a cylinder), or within their common plane (an
/// annulus). Checked on the rulings at nine parameters across the rails --
/// both rails turn at the same rate, so rulings that meet the apex there
/// meet it everywhere. `None` for any other pair of rails.
fn ruled_carrier(r: &crate::primitives::surface::RuledSurface) -> Option<Box<dyn Surface>> {
    use crate::primitives::curve::{Arc, Circle, Curve};
    let ring = |c: &dyn Curve| -> Option<(Point3, Vector3, f64)> {
        let any = c.as_any();
        if let Some(k) = any.downcast_ref::<Circle>() {
            return Some((k.center(), k.normal(), k.radius()));
        }
        any.downcast_ref::<Arc>()
            .map(|k| (k.center, k.normal, k.radius))
    };
    if let Some(plane) = flat_ruled(r) {
        return Some(Box::new(plane));
    }
    let (c1, n1, r1) = ring(r.curve1.as_ref())?;
    let (c2, n2, r2) = ring(r.curve2.as_ref())?;
    let axis = n1.normalize().ok()?;
    let n2 = n2.normalize().ok()?;
    let scale = 1.0 + c1.magnitude().max(c2.magnitude()) + r1.max(r2);
    let tol = 1e-9 * scale;
    if axis.cross(&n2).magnitude() > 1e-9 {
        return None;
    }
    let w = c2 - c1;
    let along = w.dot(&axis);
    if (w - axis * along).magnitude() > tol {
        return None;
    }
    let range = |c: &dyn Curve| {
        let pr = c.parameter_range();
        (pr.start, pr.end)
    };
    let (a0, a1) = range(r.curve1.as_ref());
    let (b0, b1) = range(r.curve2.as_ref());
    let rulings: Vec<(Point3, Point3)> = (0..9)
        .filter_map(|k| {
            let f = k as f64 / 8.0;
            Some((
                r.curve1.point_at(a0 + f * (a1 - a0)).ok()?,
                r.curve2.point_at(b0 + f * (b1 - b0)).ok()?,
            ))
        })
        .collect();
    if rulings.len() < 9 {
        return None;
    }
    if along.abs() <= tol {
        // Both rails in one plane: the rulings lie in it, an annulus.
        return Plane::from_point_normal(c1, axis)
            .ok()
            .map(|p| Box::new(p) as Box<dyn Surface>);
    }
    if (r1 - r2).abs() <= tol {
        // Equal radii: every ruling must run along the axis.
        let ok = rulings.iter().all(|(p, q)| {
            let d = *q - *p;
            (d - axis * d.dot(&axis)).magnitude() <= tol
        });
        return ok
            .then(|| Cylinder::new(c1, axis, r1).ok())
            .flatten()
            .map(|c| Box::new(c) as Box<dyn Surface>);
    }
    // A cone: its apex on the axis where the radius would reach zero, every
    // ruling through it.
    let apex = c1 + w * (r1 / (r1 - r2));
    let ok = rulings.iter().all(|(p, q)| {
        let (dp, dq) = (*p - apex, *q - apex);
        dp.cross(&dq).magnitude() <= tol * (dp.magnitude() + dq.magnitude())
    });
    if !ok {
        return None;
    }
    let (wide, narrow_r, wide_r) = if r2 > r1 { (c2, r1, r2) } else { (c1, r2, r1) };
    let _ = narrow_r;
    let toward_wide = (wide - apex).normalize().ok()?;
    let height = (wide - apex).magnitude();
    Cone::new(apex, toward_wide, (wide_r / height).atan())
        .ok()
        .map(|c| Box::new(c) as Box<dyn Surface>)
}

/// The NURBS a surface IS (its evaluation is this net's, in its own
/// parameters), if any: a NURBS surface's own net, a variable-radius
/// fillet's, or the exact net of a ruled surface between two compatible
/// polynomial rails ([`ruled_nurbs`]).
pub(crate) fn nurbs_of(
    surface: &dyn Surface,
) -> Option<std::borrow::Cow<'_, crate::math::nurbs::NurbsSurface>> {
    use std::borrow::Cow;
    let any = surface.as_any();
    if let Some(g) = any.downcast_ref::<crate::primitives::surface::GeneralNurbsSurface>() {
        return Some(Cow::Borrowed(&g.nurbs));
    }
    if let Some(f) = any.downcast_ref::<crate::primitives::fillet_surfaces::VariableRadiusFillet>()
    {
        return Some(Cow::Borrowed(&f.nurbs));
    }
    if let Some(r) = any.downcast_ref::<crate::primitives::surface::RuledSurface>() {
        return ruled_nurbs(r).map(Cow::Owned);
    }
    if let Some(r) = any.downcast_ref::<crate::primitives::surface::SurfaceOfRevolution>() {
        return revolution_nurbs(r).map(Cow::Owned);
    }
    None
}

/// A surface of revolution as a NURBS, exactly, when its profile is a NURBS
/// curve or a line (a straight profile is the degree-1 B-spline through its
/// ends over its own range): every control point `P_i` (weight `w_i`) swept
/// by the same rational quadratic arc of the surface's angle (Piegl & Tiller
/// A7.1: segments of at most a quarter turn, middle weights `cos(Δθ/2)`)
/// about the axis. Rotation is linear and the weights separate, so the
/// rational tensor product is `Rot(θ(w))·C(u)` -- the surface itself, in the
/// profile's own parameter `u` and the arc's `w` (not the angle; see
/// [`revolution_angle`]). Any profile, planar with the axis or not. `None`
/// for other profile curves (a circle profile is solved on its torus or
/// sphere, [`exact_carrier`]).
fn revolution_nurbs(
    r: &crate::primitives::surface::SurfaceOfRevolution,
) -> Option<crate::math::nurbs::NurbsSurface> {
    use crate::primitives::curve::{Curve, Line, NurbsCurve};
    let c = r.profile_curve.as_ref();
    let any = c.as_any();
    let (degree, points, weights, knots) = if let Some(n) = any.downcast_ref::<NurbsCurve>() {
        (
            n.degree,
            n.control_points.clone(),
            n.weights.clone(),
            n.knots.clone(),
        )
    } else if any.is::<Line>() {
        let pr = c.parameter_range();
        let (p0, p1) = (c.point_at(pr.start).ok()?, c.point_at(pr.end).ok()?);
        (
            1,
            vec![p0, p1],
            vec![1.0, 1.0],
            vec![pr.start, pr.start, pr.end, pr.end],
        )
    } else {
        return None;
    };
    if !weights.iter().all(|&w| w > 0.0 && w.is_finite()) {
        return None;
    }
    let sweep = r.angle;
    if !(sweep.is_finite() && sweep.abs() > 0.0) {
        return None;
    }
    // The arc of the sweep: control (cos, sin) pairs, weights, knots.
    let segments = (sweep.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let dtheta = sweep / segments as f64;
    let w_mid = (0.5 * dtheta).cos();
    let mut arc: Vec<(f64, f64, f64)> = vec![(1.0, 0.0, 1.0)];
    let mut arc_knots = vec![0.0, 0.0, 0.0];
    for k in 0..segments {
        let (a0, a1) = (k as f64 * dtheta, (k + 1) as f64 * dtheta);
        let am = 0.5 * (a0 + a1);
        arc.push((am.cos() / w_mid, am.sin() / w_mid, w_mid));
        arc.push((a1.cos(), a1.sin(), 1.0));
        let kv = (k + 1) as f64 / segments as f64;
        if k + 1 < segments {
            arc_knots.push(kv);
            arc_knots.push(kv);
        }
    }
    arc_knots.extend_from_slice(&[1.0, 1.0, 1.0]);
    let axis = r.axis_direction.normalize().ok()?;
    let mut control_points = Vec::with_capacity(points.len());
    let mut net_weights = Vec::with_capacity(points.len());
    for (p, &w) in points.iter().zip(&weights) {
        let rel = *p - r.axis_origin;
        let center = r.axis_origin + axis * rel.dot(&axis);
        let x = *p - center;
        let y = axis.cross(&x);
        control_points.push(
            arc.iter()
                .map(|&(cx, cy, _)| center + x * cx + y * cy)
                .collect::<Vec<_>>(),
        );
        net_weights.push(arc.iter().map(|&(_, _, aw)| w * aw).collect::<Vec<_>>());
    }
    crate::math::nurbs::NurbsSurface::new(control_points, net_weights, knots, arc_knots, degree, 2)
        .ok()
}

/// A ruled surface `(1 − v)·C1(u) + v·C2(u)` as a NURBS, exactly, when its two
/// rails are B-splines of one degree over one knot vector with equal weights
/// at each control point (a chamfer along a curved edge: both rails
/// interpolate the same number of samples, uniformly): the tensor product of
/// the rails' net with the linear `v` direction. With equal weights `w_i` the
/// rational tensor form is `Σ N_i w_i ((1 − v)P1_i + v P2_i) / Σ N_i w_i`, the
/// ruled surface itself. A straight rail is the degree-1 B-spline through its
/// ends over its own range. `None` for any other pair (rails of different
/// degree or knots, unequal weights, other curve types).
fn ruled_nurbs(
    r: &crate::primitives::surface::RuledSurface,
) -> Option<crate::math::nurbs::NurbsSurface> {
    use crate::primitives::curve::{Curve, Line, NurbsCurve};
    type Rail = (usize, Vec<Point3>, Vec<f64>, Vec<f64>);
    let rail = |c: &dyn Curve| -> Option<Rail> {
        let any = c.as_any();
        if let Some(n) = any.downcast_ref::<NurbsCurve>() {
            return Some((
                n.degree,
                n.control_points.clone(),
                n.weights.clone(),
                n.knots.clone(),
            ));
        }
        if any.is::<Line>() {
            let pr = c.parameter_range();
            let (a, b) = (c.point_at(pr.start).ok()?, c.point_at(pr.end).ok()?);
            return Some((
                1,
                vec![a, b],
                vec![1.0, 1.0],
                vec![pr.start, pr.start, pr.end, pr.end],
            ));
        }
        None
    };
    let (p1, c1, w1, k1) = rail(r.curve1.as_ref())?;
    let (p2, c2, w2, k2) = rail(r.curve2.as_ref())?;
    if p1 != p2 || c1.len() != c2.len() || k1.len() != k2.len() || w1 != w2 {
        return None;
    }
    if k1
        .iter()
        .zip(&k2)
        .any(|(a, b)| (a - b).abs() > 1e-14 * (1.0 + a.abs()))
    {
        return None;
    }
    let control_points: Vec<Vec<Point3>> = c1.iter().zip(&c2).map(|(a, b)| vec![*a, *b]).collect();
    let weights: Vec<Vec<f64>> = w1.iter().map(|&w| vec![w, w]).collect();
    crate::math::nurbs::NurbsSurface::new(
        control_points,
        weights,
        k1,
        vec![0.0, 0.0, 1.0, 1.0],
        p1,
        1,
    )
    .ok()
}

/// The crossings of the ray with a thread's flank. The flank stands within a
/// piece of a cylinder about its axis; over the stretch of the ray in that piece
/// every meeting is found
/// ([`line`](crate::operations::boolean_general::screw::line)). A ray that runs
/// in the surface crosses it nowhere, as one in a plane.
fn helicoid_ray_roots(
    h: &crate::primitives::helicoid::Helicoid,
    o: Point3,
    d: Vector3,
) -> Result<Vec<RayRoot>, &'static str> {
    use crate::operations::boolean_general::{screw, surface::AnalyticSurface};
    let f = &h.form;
    let (low, high) = screw::heights(f.slope, f.rise, h.u, h.v);
    // A little over, so that no meeting is at an end of the stretch.
    let over = 1e-3 * (h.v.1 + high - low);
    let w = o - f.origin;
    let (up, along) = (w.dot(&f.z), d.dot(&f.z));
    let (out, away) = (w - f.z * up, d - f.z * along);
    let (mut from, mut to) = (f64::NEG_INFINITY, f64::INFINITY);
    if along != 0.0 {
        let (a, b) = ((low - over - up) / along, (high + over - up) / along);
        (from, to) = (a.min(b), a.max(b));
    } else if up < low - over || up > high + over {
        return Ok(Vec::new());
    }
    let (a, b) = (away.dot(&away), out.dot(&away));
    let reach = h.v.1 + over;
    let c = out.dot(&out) - reach * reach;
    if a > 0.0 && b * b - a * c > 0.0 {
        let half = (b * b - a * c).sqrt();
        (from, to) = (from.max((-b - half) / a), to.min((-b + half) / a));
    } else if c > 0.0 {
        return Ok(Vec::new());
    }
    if !(to > from) {
        return Ok(Vec::new());
    }
    let s = AnalyticSurface::from_surface(h).map_err(|_| "not a sound helicoid")?;
    let found = screw::line(o, d, (from, to), &s)
        .map_err(|_| "the ray crosses more turns than are searched")?;
    if found.whole {
        return Ok(Vec::new());
    }
    Ok(found
        .ts
        .into_iter()
        .map(|(t, _)| RayRoot {
            t,
            uv: Some(f.invert(o + d * t)),
            on_carrier: false,
        })
        .collect())
}

/// The parameters of a point found ON `surface` (or on its carrier), and
/// whether they place it there: `None` when the surface cannot invert the
/// point or, for a carrier point, when its parameters do not give the point
/// back (the carrier crossing lies off the blend's own patch).
fn root_uv(surface: &dyn Surface, p: Point3, root: &RayRoot) -> Option<(f64, f64)> {
    if let Some(uv) = root.uv {
        return Some(uv);
    }
    // `p` is already exactly ON the analytic surface, so use `exact_uv`
    // (unclamped) rather than `closest_point` — the latter clamps
    // height/angle for surfaces like Cylinder/Cone, which would silently
    // relocate a point genuinely past the finite rim onto the boundary and
    // let it falsely pass the trim test (see `Surface::exact_uv`).
    let any = surface.as_any();
    let uv = match any.downcast_ref::<crate::primitives::fillet_surfaces::CylindricalFillet>() {
        // The straight-spine fillet's closed-form chart, not the iterative
        // projection: the carrier point needs its exact parameters.
        Some(f) => f.closest_point_analytic(&p)?,
        None => surface.exact_uv(&p).ok()?,
    };
    if root.on_carrier {
        // Twice the inversion's own stopping distance (an iterative chart
        // stops within `Tolerance::default()` of the point), plus rounding.
        let back = surface.point_at(uv.0, uv.1).ok()?;
        let slack = 2.0 * Tolerance::default().distance() + 1e-9 * p.magnitude();
        if (back - p).magnitude() > slack {
            return None;
        }
    }
    Some(uv)
}

/// The crossings of the ray with one face's surface, before the trim clip,
/// as `(t, u, v)` with `t > EPS`, in solver order.
fn surface_crossings(
    surface: &dyn Surface,
    face_id: FaceId,
    origin: Point3,
    dir: Vector3,
    prepared: Option<&PreparedNurbs>,
    profile: Option<&[RevolutionSegment]>,
) -> Result<Vec<(f64, f64, f64)>, RayUndecided> {
    let roots = surface_ray_roots(surface, origin, dir, prepared, profile).map_err(|reason| {
        RayUndecided {
            face: face_id,
            surface: surface.type_name(),
            reason,
        }
    })?;
    let mut out = Vec::new();
    for root in roots {
        if root.t <= EPS {
            continue;
        }
        let p = origin + dir * root.t;
        if let Some((u, v)) = root_uv(surface, p, &root) {
            out.push((root.t, u, v));
        }
    }
    Ok(out)
}

/// The crossings of the ray with one face: those of its surface
/// ([`surface_crossings`]) inside the face's real trim loops (caps, height
/// limits, holes), not just on the infinite surface. The membership (and a
/// NURBS face's patches) come from `cache`, built only when the surface is
/// crossed at all.
fn face_crossings(
    cache: &FaceTrimCache<'_>,
    face_id: FaceId,
    surface: &dyn Surface,
    origin: Point3,
    dir: Vector3,
    max_t: f64,
) -> Result<Vec<(f64, f64, f64)>, RayUndecided> {
    let prepared = cache.prepared_nurbs(face_id, surface);
    let profile = cache.revolution_profile(face_id, surface);
    let mut crossings = surface_crossings(
        surface,
        face_id,
        origin,
        dir,
        prepared.as_deref(),
        profile.as_deref().map(|p| p.as_slice()),
    )?;
    crossings.retain(|&(t, _, _)| t < max_t);
    if crossings.is_empty() {
        return Ok(crossings);
    }
    let Some(membership) = cache.membership(face_id) else {
        return Ok(Vec::new());
    };
    crossings.retain(|&(_, u, v)| membership.contains_exact(u, v));
    Ok(crossings)
}

/// Every face of the solid (outer, inner and peer shells).
fn solid_faces(model: &BRepModel, solid_id: SolidId) -> Option<Vec<FaceId>> {
    let solid = model.solids.get(solid_id)?;
    let mut out = Vec::new();
    for shell_id in solid.all_shells() {
        if let Some(shell) = model.shells.get(shell_id) {
            out.extend_from_slice(&shell.faces);
        }
    }
    Some(out)
}

/// Cast a ray from `origin` along `direction` (need not be unit; distances are
/// in `direction` units) and return the NEAREST hit on `solid_id`, `Ok(None)`
/// when it misses, or [`RayUndecided`] when a face's surface cannot be
/// intersected exactly.
pub fn raycast_solid(
    model: &BRepModel,
    solid_id: SolidId,
    origin: Point3,
    direction: Vector3,
) -> Result<Option<RayHit>, RayUndecided> {
    raycast_solid_in(&FaceTrimCache::new(model), solid_id, origin, direction)
}

/// [`raycast_solid`] through a [`FaceTrimCache`] kept across many rays of one
/// model state (a raytraced frame): each face's trim membership is built
/// once, not once per ray.
pub(crate) fn raycast_solid_in(
    cache: &FaceTrimCache<'_>,
    solid_id: SolidId,
    origin: Point3,
    direction: Vector3,
) -> Result<Option<RayHit>, RayUndecided> {
    let model = cache.model;
    let Ok(dir) = direction.normalize() else {
        return Ok(None);
    };
    let Some(faces) = solid_faces(model, solid_id) else {
        return Ok(None);
    };
    let mut best: Option<RayHit> = None;
    for face_id in faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        for (t, u, v) in face_crossings(cache, face_id, surface, origin, dir, f64::INFINITY)? {
            if best.as_ref().map(|b| t < b.distance).unwrap_or(true) {
                best = Some(RayHit {
                    face_id,
                    point: origin + dir * t,
                    normal: oriented_normal(surface, face, u, v),
                    distance: t,
                });
            }
        }
    }
    Ok(best)
}

/// Each face's trim membership ([`FaceMembership`]), built the first time a
/// ray reaches the face and kept for every later ray of one model state.
///
/// [`ray_hit_face_t`] is called thousands of times per drawing view against
/// the same handful of faces (HLR's broad-phase occlusion probes each
/// candidate face once per sampled edge midpoint); building a face's loop
/// polygons per probe was the `drawing_perf` 11x regression. The cache holds
/// the WHOLE face membership -- the same reading `raycast_solid` makes,
/// loops that wrap round a cone or a cylinder included -- not a polygon per
/// loop read by the winding test alone: that reading put a cone's apex on
/// the wrong side of its own rim and dropped 700 of 1728 parity crossings
/// round an apex-down cone in drawings and sections while `raycast_solid`
/// read it right.
///
/// Valid only for the `&BRepModel` it was made with; make a new one after
/// any change to the model.
pub(crate) struct FaceTrimCache<'m> {
    model: &'m BRepModel,
    faces: dashmap::DashMap<FaceId, std::sync::Arc<FaceMembership<'m>>>,
    /// A NURBS face's net (a ruled face's built from its rails) and Bézier
    /// patches, made once per face, not once per ray.
    nurbs: dashmap::DashMap<FaceId, std::sync::Arc<PreparedNurbs>>,
    /// A surface of revolution's profile as rational Bézier segments, made
    /// once per face.
    revolutions: dashmap::DashMap<FaceId, std::sync::Arc<Vec<RevolutionSegment>>>,
}

impl<'m> FaceTrimCache<'m> {
    pub(crate) fn new(model: &'m BRepModel) -> Self {
        Self {
            model,
            faces: dashmap::DashMap::new(),
            nurbs: dashmap::DashMap::new(),
            revolutions: dashmap::DashMap::new(),
        }
    }

    /// The profile segments of `surface` (face `face_id`'s) when it is a
    /// surface of revolution the 1D solver reads ([`revolution_segments`]).
    fn revolution_profile(
        &self,
        face_id: FaceId,
        surface: &dyn Surface,
    ) -> Option<std::sync::Arc<Vec<RevolutionSegment>>> {
        let r = surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::SurfaceOfRevolution>()?;
        if let Some(p) = self.revolutions.get(&face_id) {
            return Some(std::sync::Arc::clone(p.value()));
        }
        let built = std::sync::Arc::new(revolution_segments(r)?);
        self.revolutions
            .insert(face_id, std::sync::Arc::clone(&built));
        Some(built)
    }

    /// The NURBS net and Bézier patches of `surface` (face `face_id`'s)
    /// when it is a NURBS ([`nurbs_of`]).
    fn prepared_nurbs(
        &self,
        face_id: FaceId,
        surface: &dyn Surface,
    ) -> Option<std::sync::Arc<PreparedNurbs>> {
        if let Some(p) = self.nurbs.get(&face_id) {
            return Some(std::sync::Arc::clone(p.value()));
        }
        if surface
            .as_any()
            .is::<crate::primitives::surface::SurfaceOfRevolution>()
        {
            return None;
        }
        let net = nurbs_of(surface)?.into_owned();
        let patches = net.to_bezier_patches();
        let built = std::sync::Arc::new((net, patches));
        self.nurbs.insert(face_id, std::sync::Arc::clone(&built));
        Some(built)
    }

    /// The model the cache reads.
    pub(crate) fn model(&self) -> &'m BRepModel {
        self.model
    }

    fn membership(&self, face_id: FaceId) -> Option<std::sync::Arc<FaceMembership<'m>>> {
        if let Some(m) = self.faces.get(&face_id) {
            return Some(std::sync::Arc::clone(m.value()));
        }
        let face = self.model.faces.get(face_id)?;
        let built = std::sync::Arc::new(FaceMembership::new(face, self.model));
        self.faces.insert(face_id, std::sync::Arc::clone(&built));
        Some(built)
    }
}

/// Nearest positive ray parameter `t` (`EPS < t < max_t`) at which the ray
/// from `origin` along the unit `dir` crosses face `face_id` of the cache's
/// model, clipped to the face's real trim exactly as [`raycast_solid`] clips
/// it (through the cache's [`FaceMembership`]); `Ok(None)` if the ray misses
/// the trimmed face before `max_t`, [`RayUndecided`] if the face's surface
/// cannot be intersected exactly.
///
/// `max_t` is the caller's own cut-off (an occlusion test only asks what lies
/// before the probed point). Crossings at or past it are dropped before the
/// trim test: the probed point sits ON the faces at its edge, at `t` just
/// short of the cut-off, and deciding those rim crossings exactly is the
/// costly case of [`FaceMembership::contains_exact`] -- for an answer the
/// caller then throws away.
///
/// This is the single-face core of [`raycast_solid`] factored out so callers
/// that already hold a spatially-culled candidate face set (e.g. drawing HLR's
/// projected-AABB occlusion grid, `OcclusionGrid::occluded`) can test faces one
/// at a time without the whole-solid face loop. The trim clip and `EPS` gate
/// match `raycast_solid`, so an occlusion test built on this yields the
/// visibility of the brute-force nearest-hit path.
pub(crate) fn ray_hit_face_t(
    cache: &FaceTrimCache<'_>,
    face_id: FaceId,
    origin: Point3,
    dir: Vector3,
    max_t: f64,
) -> Result<Option<f64>, RayUndecided> {
    let model = cache.model;
    let Some(face) = model.faces.get(face_id) else {
        return Ok(None);
    };
    let Some(surface) = model.surfaces.get(face.surface_id) else {
        return Ok(None);
    };
    Ok(face_crossings(cache, face_id, surface, origin, dir, max_t)?
        .into_iter()
        .map(|(t, _, _)| t)
        .fold(None, |best: Option<f64>, t| {
            Some(best.map_or(t, |b| b.min(t)))
        }))
}

/// ALL ray–solid hits along the ray (every face crossing), sorted near→far;
/// [`RayUndecided`] when a face's surface cannot be intersected exactly.
/// Used for point-in-solid parity and multi-hit field queries.
pub fn raycast_all(
    model: &BRepModel,
    solid_id: SolidId,
    origin: Point3,
    direction: Vector3,
) -> Result<Vec<RayHit>, RayUndecided> {
    raycast_all_in(&FaceTrimCache::new(model), solid_id, origin, direction)
}

/// [`raycast_all`] for each of `rays`, in order, the solid's faces prepared once
/// for all of them.
pub fn raycast_all_many(
    model: &BRepModel,
    solid_id: SolidId,
    rays: &[(Point3, Vector3)],
) -> Result<Vec<Vec<RayHit>>, RayUndecided> {
    let cache = FaceTrimCache::new(model);
    rays.iter()
        .map(|&(o, d)| raycast_all_in(&cache, solid_id, o, d))
        .collect()
}

/// [`raycast_all`] through a [`FaceTrimCache`] kept across many rays of one
/// model state.
pub(crate) fn raycast_all_in(
    cache: &FaceTrimCache<'_>,
    solid_id: SolidId,
    origin: Point3,
    direction: Vector3,
) -> Result<Vec<RayHit>, RayUndecided> {
    let Some(faces) = solid_faces(cache.model, solid_id) else {
        return Ok(vec![]);
    };
    raycast_faces_in(cache, faces, origin, direction)
}

/// [`raycast_all_in`] for the faces given.
pub(crate) fn raycast_faces_in(
    cache: &FaceTrimCache<'_>,
    faces: impl IntoIterator<Item = FaceId>,
    origin: Point3,
    direction: Vector3,
) -> Result<Vec<RayHit>, RayUndecided> {
    let model = cache.model;
    let Ok(dir) = direction.normalize() else {
        return Ok(vec![]);
    };
    let mut hits = Vec::new();
    for face_id in faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        for (t, u, v) in face_crossings(cache, face_id, surface, origin, dir, f64::INFINITY)? {
            hits.push(RayHit {
                face_id,
                point: origin + dir * t,
                normal: oriented_normal(surface, face, u, v),
                distance: t,
            });
        }
    }
    hits.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(hits)
}

fn oriented_normal(surface: &dyn Surface, face: &Face, u: f64, v: f64) -> Vector3 {
    let n = surface.normal_at(u, v).unwrap_or(Vector3::Z);
    let s = match face.orientation {
        FaceOrientation::Forward => 1.0,
        FaceOrientation::Backward => -1.0,
    };
    (n * s).normalize().unwrap_or(n)
}

/// Ray-parameter candidates for the ray ∩ a face's analytic surface. Returns
/// the `t` values on the INFINITE surface (up to two for a quadric, four for
/// a torus); the caller clips to the face trim. `None` for a surface with no
/// closed form here (see [`surface_ray_roots`] for the rest). The torus case
/// (every round-edge fillet) was once missing: rays passed through fillets,
/// so a filleted face hid nothing in a hidden-line drawing.
fn analytic_ray_ts(surface: &dyn Surface, o: Point3, d: Vector3) -> Option<Vec<f64>> {
    let any = surface.as_any();
    if let Some(pl) = any.downcast_ref::<Plane>() {
        let denom = d.dot(&pl.normal);
        if denom.abs() < EPS {
            return Some(vec![]);
        }
        let t = (pl.origin - o).dot(&pl.normal) / denom;
        return Some(vec![t]);
    }
    if let Some(sp) = any.downcast_ref::<Sphere>() {
        let oc = o - sp.center;
        return Some(solve_quadratic(
            d.dot(&d),
            2.0 * oc.dot(&d),
            oc.dot(&oc) - sp.radius * sp.radius,
        ));
    }
    if let Some(cy) = any.downcast_ref::<Cylinder>() {
        let a = cy.axis.normalize().unwrap_or(cy.axis);
        let w = o - cy.origin;
        let dp = d - a * d.dot(&a);
        let wp = w - a * w.dot(&a);
        return Some(solve_quadratic(
            dp.dot(&dp),
            2.0 * dp.dot(&wp),
            wp.dot(&wp) - cy.radius * cy.radius,
        ));
    }
    if let Some(to) = any.downcast_ref::<Torus>() {
        // (|q|² + R² − r²)² = 4R²(|q|² − (q·a)²), q = (o − c) + t·d, |d| = 1:
        // a quartic in t.
        let a = to.axis.normalize().unwrap_or(to.axis);
        let d = d.normalize().unwrap_or(d);
        let w = o - to.center;
        let (big, small) = (to.major_radius, to.minor_radius);
        let n = w.dot(&d);
        let o2 = w.dot(&w);
        let k = o2 + big * big - small * small;
        let (wa, da) = (w.dot(&a), d.dot(&a));
        let r4 = 4.0 * big * big;
        return Some(crate::math::utils::solve_quartic(
            1.0,
            4.0 * n,
            4.0 * n * n + 2.0 * k - r4 * (1.0 - da * da),
            4.0 * n * k - 2.0 * r4 * (n - wa * da),
            k * k - r4 * (o2 - wa * wa),
            Tolerance::default(),
        ));
    }
    if let Some(co) = any.downcast_ref::<Cone>() {
        let a = co.axis.normalize().unwrap_or(co.axis);
        let cos2 = co.half_angle.cos() * co.half_angle.cos();
        let co_v = o - co.apex;
        let da = d.dot(&a);
        let ca = co_v.dot(&a);
        let qa = da * da - cos2 * d.dot(&d);
        let qb = 2.0 * (da * ca - cos2 * d.dot(&co_v));
        let qc = ca * ca - cos2 * co_v.dot(&co_v);
        // Keep only the nappe opening along +axis (radius increases with `a`):
        // the kernel's cone is that nappe alone (`Cone::foot_uv` floors its
        // height at the apex).
        return Some(
            solve_quadratic(qa, qb, qc)
                .into_iter()
                .filter(|&t| {
                    let p = o + d * t;
                    (p - co.apex).dot(&a) >= 0.0
                })
                .collect(),
        );
    }
    None
}

/// Most halvings of one Bézier patch in the ray solve: 2^-30 of the patch's
/// parameter span in each direction.
const NURBS_RAY_MAX_DEPTH: usize = 60;

/// Most patches one NURBS ray solve examines. A ray lying IN the surface (a
/// flat patch seen edge-on, a ray along a ruling) straddles every sub-patch
/// along it, and halving alone would never end; past this budget the solve
/// refuses.
const NURBS_RAY_PATCH_BUDGET: usize = 20_000;

/// Is the surface a curve extruded along the ray? `across` gives a point's two
/// coordinates across it: every control point of one row (or of one column)
/// has the same pair, and the weights are a product of a row's and a column's,
/// so a whole iso-curve of the surface is one line along the ray. The ray then
/// misses the surface or lies in it, and like a ray along a plane or down a
/// cylinder's wall it crosses it nowhere: the faces the wall ends on are what
/// it meets.
fn extruded_along_ray(
    nurbs: &crate::math::nurbs::NurbsSurface,
    slack: f64,
    across: impl Fn(&Point3) -> (f64, f64),
) -> bool {
    let (net, w) = (&nurbs.control_points, &nurbs.weights);
    let (Some(p0), Some(w0)) = (net.first(), w.first()) else {
        return false;
    };
    let (Some(_), Some(&w00)) = (p0.first(), w0.first()) else {
        return false;
    };
    let same = |a: &Point3, b: &Point3| {
        let ((ax, ay), (bx, by)) = (across(a), across(b));
        (ax - bx).abs() <= slack && (ay - by).abs() <= slack
    };
    let separable = w.iter().all(|row| {
        row.iter().zip(w0).all(|(&wij, &w0j)| {
            let (a, b) = (wij * w00, row[0] * w0j);
            (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
        })
    });
    separable
        && (net.iter().all(|row| row.iter().all(|p| same(p, &row[0])))
            || net
                .iter()
                .all(|row| row.iter().zip(p0).all(|(p, q)| same(p, q))))
}

/// Every crossing `(t, (u, v))` of the ray `o + t·d` (`d` unit) with a NURBS
/// surface, `t` any sign. None for a surface extruded along the ray
/// ([`extruded_along_ray`]).
///
/// Isolation is by the convex hull of each Bézier patch's control net
/// (positive weights: every patch point is a convex combination of its
/// control points): the ray is the intersection of two planes through it,
/// and a patch whose control points all lie strictly on one side of either
/// plane, or of one laid along the patch, holds no crossing and is dropped;
/// nothing else is. The rest are
/// halved (de Casteljau, in homogeneous coordinates) until a patch is
/// nearly flat (the normal cone of its control net -- the cone of the
/// control net's tangent crosses, which bounds the normals exactly for a
/// polynomial patch and is read the same way for a rational one -- under 30
/// degrees) and the ray is nowhere tangent to it (clear of the cone by as
/// much again as the cone is wide). There the ray crosses the patch at most once, and Newton's method on
/// the two plane equations, from the patch's centre and corners, finds that
/// crossing to full precision; where Newton finds none the patch is halved
/// on (only the hull test ever declares a miss). A patch that halving cannot
/// settle (a ray
/// grazing the surface) is reported as a single tangent crossing once it is
/// 1e-9 of the scene long and its control net is as near the ray, else the solve refuses: never a
/// guess.
fn nurbs_ray_roots(
    nurbs: &crate::math::nurbs::NurbsSurface,
    patches: Option<&[crate::math::bezier_patch::BezierPatch]>,
    o: Point3,
    d: Vector3,
) -> Result<Vec<(f64, (f64, f64))>, &'static str> {
    use crate::math::bezier_patch::BezierPatch;
    if nurbs
        .weights
        .iter()
        .flatten()
        .any(|&w| !(w > 0.0 && w.is_finite()))
    {
        return Err("a NURBS weight is not positive, so its control net does not enclose it");
    }
    let n1 = d
        .perpendicular()
        .normalize()
        .map_err(|_| "degenerate ray direction")?;
    let n2 = d.cross(&n1);
    let scale = nurbs
        .control_points
        .iter()
        .flatten()
        .fold(1.0_f64, |m, p| m.max((*p - o).magnitude()));
    let slack = 1e-12 * scale;
    // The control net's side of each plane through the ray: `None` when it
    // lies wholly on one side (no crossing in the patch).
    let straddles = |patch: &BezierPatch| -> Option<(f64, f64, f64)> {
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in patch.control_points.iter().flatten() {
            let w = *p - o;
            let (x, y) = (w.dot(&n1), w.dot(&n2));
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
        if x0 > slack || x1 < -slack || y0 > slack || y1 < -slack {
            return None;
        }
        // Any plane through the ray with the whole net on one side proves the
        // miss, not only those two. Seen along a ray that skims it, a flat
        // patch is a sliver lying across both: the planes along the sliver
        // part it from the ray where the two fixed ones never do.
        let seen = |p: &Point3| {
            let w = *p - o;
            (w.dot(&n1), w.dot(&n2))
        };
        let net = &patch.control_points;
        let (first, last) = (net.first()?, net.last()?);
        let (p00, p01) = (seen(first.first()?), seen(first.last()?));
        for q in [seen(last.first()?), p01] {
            let (ex, ey) = (q.0 - p00.0, q.1 - p00.1);
            let long = ex.hypot(ey);
            if long <= slack {
                continue;
            }
            let (mx, my) = (-ey / long, ex / long);
            let (lo, hi) = net
                .iter()
                .flatten()
                .map(|p| {
                    let (x, y) = seen(p);
                    x * mx + y * my
                })
                .fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(s), hi.max(s)));
            if lo > slack || hi < -slack {
                return None;
            }
        }
        Some((x1 - x0, y1 - y0, (x1 - x0).max(y1 - y0)))
    };
    // The whole net encloses the whole surface: a ray it does not straddle
    // misses, with no decomposition.
    {
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in nurbs.control_points.iter().flatten() {
            let w = *p - o;
            let (x, y) = (w.dot(&n1), w.dot(&n2));
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
        if x0 > slack || x1 < -slack || y0 > slack || y1 < -slack {
            return Ok(Vec::new());
        }
    }
    if extruded_along_ray(nurbs, slack, |p| {
        let w = *p - o;
        (w.dot(&n1), w.dot(&n2))
    }) {
        return Ok(Vec::new());
    }
    let mut roots: Vec<(f64, (f64, f64))> = Vec::new();
    let mut stack: Vec<(BezierPatch, usize)> = match patches {
        Some(patches) => patches.iter().map(|p| (p.clone(), 0)).collect(),
        None => nurbs
            .to_bezier_patches()
            .into_iter()
            .map(|p| (p, 0))
            .collect(),
    };
    let mut examined = 0usize;
    while let Some((patch, depth)) = stack.pop() {
        examined += 1;
        if examined > NURBS_RAY_PATCH_BUDGET {
            return Err("the NURBS ray solve did not settle (the ray runs along the surface)");
        }
        let Some((_, _, extent)) = straddles(&patch) else {
            continue;
        };
        // No normal of the patch's control-net cone is perpendicular to the
        // ray, with as much again as the cone to spare (3 degrees at most, a
        // millionth of a radian at least, for the rounding in a tiny patch's
        // normals): the ray is nowhere tangent to it.
        let settled = patch.normal_cone_half_angle().is_some_and(|half| {
            half < 30f64.to_radians() && {
                let axis = patch_normal_axis(&patch);
                let spare = half.clamp(1e-6, 3f64.to_radians());
                axis.is_some_and(|a| d.dot(&a).abs() > (half + spare).sin())
            }
        });
        if settled {
            if let Some(root) = newton_on_patch(nurbs, &patch, o, d, n1, n2, scale) {
                roots.push(root);
                continue;
            }
            // No crossing found, but the hull still straddles the ray: a miss
            // is only ever declared by the hull test, so halve on.
        }
        // A patch the ray is tangent to, all of it within the solve's own
        // tolerance: that is the contact. Cut on, the stretch of a wall a ray
        // touches where it turns stays in reach for thousands of pieces.
        let (long_u, long_v) = net_lengths(&patch);
        let contact = !settled && long_u.max(long_v) <= 1e-9 * scale;
        if contact || depth >= NURBS_RAY_MAX_DEPTH {
            if extent <= 1e-9 * scale {
                let (u, v) = (
                    0.5 * (patch.domain_u.0 + patch.domain_u.1),
                    0.5 * (patch.domain_v.0 + patch.domain_v.1),
                );
                let p = nurbs.evaluate(u, v).point;
                roots.push(((p - o).dot(&d), (u, v)));
                continue;
            }
            return Err("the NURBS ray solve did not settle (a ray grazing the surface)");
        }
        // Halve the side that is longer in space. A parameter's length says
        // nothing of it: a 0.1 mm strip ran 0 to 1 across and 0 to 0.00085
        // along its metre of rail, and halving the longer parameter cut it
        // across until the budget was gone.
        let (a, b) = if long_u >= long_v {
            patch.split_u(0.5)
        } else {
            patch.split_v(0.5)
        };
        stack.push((a, depth + 1));
        stack.push((b, depth + 1));
    }
    // Neighbouring patches share their edges: a crossing on one is found by
    // both. A tangent contact is a run of such patches, each within reach of
    // the last: one contact, at the first. And a crossing is only placed to
    // the solve's slack ACROSS the ray, which along a ray meeting the wall at
    // a shallow angle is that much longer: two crossings closer than that
    // either side of a turn go no deeper than the slack, and are its contact.
    let reach = |&(_, (u, v)): &(f64, (f64, f64))| {
        let e = nurbs.evaluate_derivatives(u, v, 1, 1);
        let steep = e.normal.map_or(1.0, |n| n.dot(&d).abs());
        (slack / steep.max(1e-6)).max(1e-9 * scale)
    };
    roots.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, (f64, f64))> = Vec::with_capacity(roots.len());
    let mut before: Option<(f64, f64)> = None;
    for r in roots {
        let far = reach(&r);
        let dup = before.is_some_and(|(t, f)| r.0 - t <= f.max(far));
        before = Some((r.0, far));
        if !dup {
            out.push(r);
        }
    }
    Ok(out)
}

/// How long a patch is along `u` and along `v`: its control net's longest
/// polygon each way, which no iso-curve is longer than when its weights are
/// equal.
fn net_lengths(patch: &crate::math::bezier_patch::BezierPatch) -> (f64, f64) {
    let net = &patch.control_points;
    let along_v = net
        .iter()
        .map(|row| {
            row.iter()
                .zip(row.iter().skip(1))
                .map(|(p, q)| (*q - *p).magnitude())
                .sum::<f64>()
        })
        .fold(0.0, f64::max);
    let columns = net.first().map_or(0, Vec::len);
    let along_u = (0..columns)
        .map(|j| {
            net.iter()
                .zip(net.iter().skip(1))
                .filter_map(|(p, q)| Some((*q.get(j)? - *p.get(j)?).magnitude()))
                .sum::<f64>()
        })
        .fold(0.0, f64::max);
    (along_u, along_v)
}

/// The mean direction of a patch's control-net normal cone (as
/// [`crate::math::bezier_patch::BezierPatch::normal_cone_half_angle`] reads it).
fn patch_normal_axis(patch: &crate::math::bezier_patch::BezierPatch) -> Option<Vector3> {
    let hu = patch.hodograph_u();
    let hv = patch.hodograph_v();
    let mut sum = Vector3::ZERO;
    for tu in hu.iter().flatten() {
        for tv in hv.iter().flatten() {
            if let Ok(n) = tu.cross(tv).normalize() {
                sum = sum + n;
            }
        }
    }
    sum.normalize().ok()
}

/// Newton's method on the two plane equations `n1·(S − o) = n2·(S − o) = 0`
/// over a settled patch, from its centre then its corners: the crossing
/// `(t, (u, v))` when one converges inside the patch, `None` when none does
/// (the ray misses this patch).
fn newton_on_patch(
    nurbs: &crate::math::nurbs::NurbsSurface,
    patch: &crate::math::bezier_patch::BezierPatch,
    o: Point3,
    d: Vector3,
    n1: Vector3,
    n2: Vector3,
    scale: f64,
) -> Option<(f64, (f64, f64))> {
    let (u0, u1) = patch.domain_u;
    let (v0, v1) = patch.domain_v;
    let (su, sv) = ((u1 - u0).abs(), (v1 - v0).abs());
    let inside = |u: f64, v: f64| {
        u >= u0 - 1e-9 * su && u <= u1 + 1e-9 * su && v >= v0 - 1e-9 * sv && v <= v1 + 1e-9 * sv
    };
    let starts = [(0.5, 0.5), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
    for (a, b) in starts {
        let (mut u, mut v) = (u0 + a * (u1 - u0), v0 + b * (v1 - v0));
        for _ in 0..50 {
            let e = nurbs.evaluate_derivatives(u, v, 1, 1);
            let (Some(du), Some(dv)) = (e.du, e.dv) else {
                break;
            };
            let w = e.point - o;
            let (f1, f2) = (w.dot(&n1), w.dot(&n2));
            if f1.abs().max(f2.abs()) <= 1e-13 * scale {
                if inside(u, v) {
                    return Some(((e.point - o).dot(&d), (u, v)));
                }
                break;
            }
            let (a11, a12, a21, a22) = (du.dot(&n1), dv.dot(&n1), du.dot(&n2), dv.dot(&n2));
            let det = a11 * a22 - a12 * a21;
            if det.abs() < 1e-300 || !det.is_finite() {
                break;
            }
            let step_u = (f1 * a22 - f2 * a12) / det;
            let step_v = (a11 * f2 - a21 * f1) / det;
            // Steps at the rounding floor: converged as far as f64 goes.
            if step_u.abs() <= 1e-15 * (1.0 + u.abs())
                && step_v.abs() <= 1e-15 * (1.0 + v.abs())
                && f1.abs().max(f2.abs()) <= 1e-9 * scale
            {
                if inside(u, v) {
                    return Some(((e.point - o).dot(&d), (u, v)));
                }
                break;
            }
            u -= step_u;
            v -= step_v;
            if !(u.is_finite() && v.is_finite())
                || !inside(u, v) && {
                    // Allow a little overshoot while converging, not a walk away.
                    let far_u = (u - 0.5 * (u0 + u1)).abs() > su;
                    let far_v = (v - 0.5 * (v0 + v1)).abs() > sv;
                    far_u || far_v
                }
            {
                break;
            }
        }
    }
    None
}

/// Real roots of `a t² + b t + c = 0`.
///
/// Delegates to the crate's shared, numerically-robust quadratic solver
/// (`crate::math::utils::solve_quadratic`, citardauq/stable-companion
/// form over an FMA + Dekker-splitting discriminant) rather than the
/// bare `b*b - 4*a*c` this file used to compute locally. The bare form
/// catastrophically cancels for near-tangent rays against large-radius
/// surfaces (see `solve_quadratic_bare_disc_collapses_near_tangent_root_pair`
/// in the tests below), silently collapsing a genuine two-hit pair into a
/// single repeated root.
///
/// No query-scoped `Tolerance` is threaded through this call chain
/// (`surface_ray_ts` only receives the surface and ray, not the model),
/// so `Tolerance::default()` is used here — it governs only the
/// discriminant's real-vs-no-real-roots sign test and root
/// deduplication, not the root values themselves.
fn solve_quadratic(a: f64, b: f64, c: f64) -> Vec<f64> {
    crate::math::utils::solve_quadratic(a, b, c, Tolerance::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::{GeometryId, TopologyBuilder};

    fn sid(g: GeometryId) -> SolidId {
        match g {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        }
    }

    /// The four cone primitives `(base radius, top radius, height)` of
    /// `tests/cone_point_classification.rs`, each in an unrotated and a
    /// turned pose.
    fn cone_cases() -> Vec<(String, BRepModel, SolidId, crate::math::Matrix4, [f64; 3])> {
        let turned = crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn");
        let shapes: [(&str, f64, f64, f64); 4] = [
            ("apex up", 2.0, 0.0, 3.0),
            ("apex down", 0.0, 2.0, 3.0),
            ("frustum widening", 1.0, 3.0, 2.0),
            ("frustum narrowing", 3.0, 1.5, 4.0),
        ];
        let mut out = Vec::new();
        for (name, b, t, h) in shapes {
            for (pose_name, pose) in [
                ("unrotated", crate::math::Matrix4::IDENTITY),
                ("turned", turned),
            ] {
                let mut m = BRepModel::new();
                let id = sid(TopologyBuilder::new(&mut m)
                    .create_cone_3d(Point3::ORIGIN, Vector3::Z, b, t, h)
                    .expect("cone"));
                crate::operations::transform::transform_solid(
                    &mut m,
                    id,
                    pose,
                    crate::operations::transform::TransformOptions::default(),
                )
                .expect("pose");
                out.push((format!("{name}, {pose_name}"), m, id, pose, [b, t, h]));
            }
        }
        out
    }

    /// Grid points round a cone `[bottom, top, h]` (local frame) with the
    /// closed-form truth, skipping points within 1e-3 of the boundary.
    fn cone_grid(dims: [f64; 3]) -> Vec<(Point3, bool)> {
        let [b, t, h] = dims;
        let rmax = b.max(t);
        let (lo, hi) = (
            [-rmax - 0.5, -rmax - 0.5, -0.5],
            [rmax + 0.5, rmax + 0.5, h + 0.5],
        );
        let n = 12;
        let f = |k: usize, l: f64, hi: f64| l + (hi - l) * (k as f64 + 0.37) / n as f64;
        let mut out = Vec::new();
        for i in 0..n {
            for j in 0..n {
                for k in 0..n {
                    let q = Point3::new(f(i, lo[0], hi[0]), f(j, lo[1], hi[1]), f(k, lo[2], hi[2]));
                    let r = b + (t - b) * q.z / h;
                    let margin = (q.x.hypot(q.y) - r).max(-q.z).max(q.z - h);
                    if margin.abs() >= 1e-3 {
                        out.push((q, margin < 0.0));
                    }
                }
            }
        }
        out
    }

    /// Ray parity over every crossing of the solid, by each ray path:
    /// `raycast_all` (count), `raycast_solid` (stepping hit to hit) and
    /// `ray_hit_face_t` (nearest face crossing, stepping, through one shared
    /// trim cache as drawing HLR uses it). Each must place every grid point
    /// round all four cone primitives, unrotated and turned, as the closed
    /// form does; the outward normal at every crossing must point out of the
    /// cone (away from its axis on the lateral face, along the axis on a cap).
    #[test]
    fn every_ray_path_places_points_round_cones_by_parity() {
        let dir = Vector3::new(0.3141, 0.5926, 0.7413);
        let mut report = Vec::new();
        let mut bad = false;
        for (name, m, id, pose, dims) in cone_cases() {
            let inv = pose.inverse().expect("inverse");
            let faces: Vec<FaceId> = m
                .solids
                .get(id)
                .map(|s| s.all_shells())
                .unwrap_or_default()
                .iter()
                .filter_map(|&sh| m.shells.get(sh))
                .flat_map(|sh| sh.faces.iter().copied())
                .collect();
            let cache = FaceTrimCache::new(&m);
            let (mut w_all, mut w_solid, mut w_face, mut w_normal, mut total) = (0, 0, 0, 0, 0);
            for (q, truth) in cone_grid(dims) {
                let p = pose.transform_point(&q);
                total += 1;
                let all = raycast_all(&m, id, p, dir).expect("cones are solved");
                if (all.len() % 2 == 1) != truth {
                    w_all += 1;
                }
                for hit in &all {
                    let lp = inv.transform_point(&hit.point);
                    let ln = inv.transform_vector(&hit.normal);
                    let [b, t, h] = dims;
                    let expect = if lp.z.abs() < 1e-7 {
                        Vector3::new(0.0, 0.0, -1.0)
                    } else if (lp.z - h).abs() < 1e-7 {
                        Vector3::new(0.0, 0.0, 1.0)
                    } else {
                        let rho = lp.x.hypot(lp.y).max(1e-300);
                        let slope = (b - t) / h;
                        Vector3::new(lp.x / rho, lp.y / rho, slope)
                    };
                    if ln.dot(&expect) <= 0.0 {
                        w_normal += 1;
                    }
                }
                let parity = |next: &dyn Fn(Point3) -> Option<Point3>| {
                    let mut o = p;
                    let mut hits = 0;
                    for _ in 0..64 {
                        match next(o) {
                            Some(h) => {
                                hits += 1;
                                o = h;
                            }
                            None => return Some(hits % 2 == 1),
                        }
                    }
                    None
                };
                if parity(&|o| {
                    raycast_solid(&m, id, o, dir)
                        .expect("cones are solved")
                        .map(|h| h.point)
                }) != Some(truth)
                {
                    w_solid += 1;
                }
                let face_next = |o: Point3| {
                    let d = dir.normalize().expect("dir");
                    faces
                        .iter()
                        .filter_map(|&f| {
                            ray_hit_face_t(&cache, f, o, d, f64::INFINITY)
                                .expect("cones are solved")
                        })
                        .fold(None, |b: Option<f64>, t| Some(b.map_or(t, |b| b.min(t))))
                        .map(|t| o + d * t)
                };
                if parity(&face_next) != Some(truth) {
                    w_face += 1;
                }
            }
            report.push(format!(
                "{name}: of {total} wrong by raycast_all {w_all}, raycast_solid {w_solid}, \
                 ray_hit_face_t {w_face}; inward normals {w_normal}"
            ));
            bad |= w_all + w_solid + w_face + w_normal > 0;
        }
        println!("{}", report.join("\n"));
        assert!(!bad, "{}", report.join("\n"));
    }

    /// The turned pose every geometric test here is also run in.
    fn turned() -> crate::math::Matrix4 {
        crate::math::Matrix4::rotation_axis(
            Point3::new(5.0, 5.0, 5.0),
            Vector3::new(0.3, -0.7, 0.5),
            0.83,
        )
        .expect("turn")
    }

    fn place(m: &mut BRepModel, id: SolidId, pose: crate::math::Matrix4) {
        crate::operations::transform::transform_solid(
            m,
            id,
            pose,
            crate::operations::transform::TransformOptions::default(),
        )
        .expect("pose");
    }

    /// A 20 box with one vertical edge rounded R4 (a rolling-ball fillet on
    /// a straight edge).
    fn filleted_box(pose: crate::math::Matrix4) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box"));
        let edge = m
            .edges
            .iter()
            .find(|(_, e)| {
                let (Some(a), Some(z)) = (
                    m.vertices.get_position(e.start_vertex),
                    m.vertices.get_position(e.end_vertex),
                ) else {
                    return false;
                };
                (a[0] - 10.0).abs() < 1e-9
                    && (z[0] - 10.0).abs() < 1e-9
                    && (a[1] - 10.0).abs() < 1e-9
                    && (z[1] - 10.0).abs() < 1e-9
            })
            .map(|(id, _)| id)
            .expect("the edge at x = y = 10");
        crate::operations::fillet::fillet_edges(
            &mut m,
            b,
            vec![edge],
            crate::operations::fillet::FilletOptions {
                fillet_type: crate::operations::fillet::FilletType::Constant(4.0),
                radius: 4.0,
                ..Default::default()
            },
        )
        .expect("fillet");
        place(&mut m, b, pose);
        (m, b)
    }

    /// Cylinder r 6, h 10 along z, with its lateral face's `Cylinder`
    /// replaced by the same cylinder as an exact rational NURBS
    /// (`NurbsSurface::cylinder_patch`, a full turn): the same solid,
    /// described freeform.
    fn nurbs_walled_cylinder(pose: crate::math::Matrix4) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
            .expect("cylinder"));
        let lateral = m
            .faces
            .iter()
            .find(|(_, f)| {
                m.surfaces
                    .get(f.surface_id)
                    .is_some_and(|s| s.as_any().is::<Cylinder>())
            })
            .map(|(id, f)| (id, f.surface_id))
            .expect("lateral face");
        let nurbs = crate::math::nurbs::NurbsSurface::cylinder_patch(
            Point3::ORIGIN,
            Vector3::Z,
            6.0,
            10.0,
            0.0,
            std::f64::consts::TAU,
        )
        .expect("nurbs cylinder");
        let sid_new = m
            .surfaces
            .add(Box::new(crate::primitives::surface::GeneralNurbsSurface {
                nurbs,
            }));
        if let Some(f) = m.faces.get_mut(lateral.0) {
            f.surface_id = sid_new;
        }
        place(&mut m, c, pose);
        (m, c)
    }

    /// Cylinder r 6, h 10 along z with its top rim rounded R2 (a fillet
    /// between a plane and a cylinder: a torus round the rim circle).
    fn rim_rounded_cylinder(pose: crate::math::Matrix4) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
            .expect("cylinder"));
        let rim = m
            .edges
            .iter()
            .find(|(_, e)| {
                m.curves.get(e.curve_id).is_some_and(|c| {
                    c.as_any()
                        .downcast_ref::<crate::primitives::curve::Circle>()
                        .is_some_and(|c| (c.center().z - 10.0).abs() < 1e-9)
                })
            })
            .map(|(id, _)| id)
            .expect("the top rim");
        crate::operations::fillet::fillet_edges(
            &mut m,
            c,
            vec![rim],
            crate::operations::fillet::FilletOptions {
                fillet_type: crate::operations::fillet::FilletType::Constant(2.0),
                radius: 2.0,
                ..Default::default()
            },
        )
        .expect("fillet");
        place(&mut m, c, pose);
        (m, c)
    }

    /// Cylinder r 6, h 10 along z with its top rim chamfered 1.5 (a ruled
    /// surface between two interpolated rails round the rim).
    fn rim_chamfered_cylinder(pose: crate::math::Matrix4) -> (BRepModel, SolidId) {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
            .expect("cylinder"));
        let rim = m
            .edges
            .iter()
            .find(|(_, e)| {
                m.curves.get(e.curve_id).is_some_and(|c| {
                    c.as_any()
                        .downcast_ref::<crate::primitives::curve::Circle>()
                        .is_some_and(|c| (c.center().z - 10.0).abs() < 1e-9)
                })
            })
            .map(|(id, _)| id)
            .expect("the top rim");
        crate::operations::chamfer::chamfer_edges(
            &mut m,
            c,
            vec![rim],
            crate::operations::chamfer::ChamferOptions {
                chamfer_type: crate::operations::chamfer::ChamferType::EqualDistance(1.5),
                distance1: 1.5,
                distance2: 1.5,
                ..Default::default()
            },
        )
        .expect("chamfer");
        place(&mut m, c, pose);
        (m, c)
    }

    /// Ray parity over the box rounded along one edge, over the cylinder
    /// with its top rim rounded and over the one with its top rim chamfered,
    /// against closed-form inside tests (box less the corner outside the R4
    /// quarter-circle; cylinder less the ring outside the R2 torus; cylinder
    /// less the ring above the 45-degree chamfer cone) -- unrotated and
    /// turned. An extra crossing on a
    /// fillet's carrier off the fillet itself, or a crossing on it dropped,
    /// flips the parity.
    #[test]
    fn rays_place_points_round_rounded_parts_by_parity() {
        let dir = Vector3::new(0.3141, 0.5926, 0.7413);
        let mut report = Vec::new();
        type Truth = fn(Point3) -> f64;
        let box_margin: Truth = |q| {
            let slab = (q.x.abs() - 10.0)
                .max(q.y.abs() - 10.0)
                .max(q.z.abs() - 10.0);
            if q.x > 6.0 && q.y > 6.0 {
                slab.max((q.x - 6.0).hypot(q.y - 6.0) - 4.0)
            } else {
                slab
            }
        };
        // The chamfer's rails interpolate the rim's offset circles through
        // eleven samples, so the face departs from the true cone by the
        // interpolation's error: points within 0.01 of the boundary are not
        // judged on that part.
        let chamfer_margin: Truth = |q| {
            let rho = q.x.hypot(q.y);
            let m = (rho - 6.0)
                .max(-q.z)
                .max(q.z - 10.0)
                .max((rho + q.z - 14.5) / 2f64.sqrt());
            if m.abs() < 0.01 {
                0.0
            } else {
                m
            }
        };
        let cyl_margin: Truth = |q| {
            let rho = q.x.hypot(q.y);
            let slab = (rho - 6.0).max(-q.z).max(q.z - 10.0);
            if rho > 4.0 && q.z > 8.0 {
                slab.max((rho - 4.0).hypot(q.z - 8.0) - 2.0)
            } else {
                slab
            }
        };
        for (part, build, truth, lo, hi) in [
            (
                "filleted box",
                filleted_box as fn(_) -> _,
                box_margin,
                [-11.0, -11.0, -11.0],
                [11.0, 11.0, 11.0],
            ),
            (
                "rim-rounded cylinder",
                rim_rounded_cylinder,
                cyl_margin,
                [-7.0, -7.0, -1.0],
                [7.0, 7.0, 11.0],
            ),
            (
                "rim-chamfered cylinder",
                rim_chamfered_cylinder,
                chamfer_margin,
                [-7.0, -7.0, -1.0],
                [7.0, 7.0, 11.0],
            ),
        ] {
            for (pose_name, pose) in [
                ("unrotated", crate::math::Matrix4::IDENTITY),
                ("turned", turned()),
            ] {
                let (m, id) = build(pose);
                let (mut wrong, mut total) = (0, 0);
                let mut samples = Vec::new();
                let n = 12;
                for i in 0..n {
                    for j in 0..n {
                        for k in 0..n {
                            let f = |t: usize, a: f64, b: f64| {
                                a + (b - a) * (t as f64 + 0.37) / n as f64
                            };
                            let q = Point3::new(
                                f(i, lo[0], hi[0]),
                                f(j, lo[1], hi[1]),
                                f(k, lo[2], hi[2]),
                            );
                            let margin = truth(q);
                            if margin.abs() < 1e-3 {
                                continue;
                            }
                            total += 1;
                            let hits = match raycast_all(&m, id, pose.transform_point(&q), dir) {
                                Ok(h) => h,
                                Err(e) => {
                                    wrong += 1;
                                    if samples.len() < 4 {
                                        samples.push(format!("q {q:?}: {e}"));
                                    }
                                    continue;
                                }
                            };
                            if (hits.len() % 2 == 1) != (margin < 0.0) {
                                wrong += 1;
                                if samples.len() < 4 {
                                    samples.push(format!(
                                        "q {q:?} inside {} crossings {}",
                                        margin < 0.0,
                                        hits.len()
                                    ));
                                }
                            }
                        }
                    }
                }
                if wrong > 0 {
                    report.push(format!(
                        "{part}, {pose_name}: wrong {wrong} of {total} {samples:?}"
                    ));
                }
            }
        }
        println!("{}", report.join("\n"));
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// One point inside each face (the centroid of its largest mesh
    /// triangle, pulled onto the surface) and the face's outward normal
    /// there.
    fn face_probes(m: &BRepModel, id: SolidId) -> Vec<(FaceId, &'static str, Point3, Vector3)> {
        let solid = m.solids.get(id).expect("solid");
        let mesh = crate::tessellation::tessellate_solid(
            solid,
            m,
            &crate::tessellation::TessellationParams::default(),
        );
        let mut best: std::collections::HashMap<u32, (f64, Point3)> = Default::default();
        for (k, tri) in mesh.triangles.iter().enumerate() {
            let p = |i: u32| mesh.vertices[i as usize].position;
            let (a, b, c) = (p(tri[0]), p(tri[1]), p(tri[2]));
            let area = (b - a).cross(&(c - a)).magnitude();
            let centroid = Point3::new(
                (a.x + b.x + c.x) / 3.0,
                (a.y + b.y + c.y) / 3.0,
                (a.z + b.z + c.z) / 3.0,
            );
            let f = mesh.face_map[k];
            if best.get(&f).is_none_or(|(ar, _)| area > *ar) {
                best.insert(f, (area, centroid));
            }
        }
        let mut out = Vec::new();
        for (f, (_, c)) in best {
            let face = m.faces.get(f).expect("face");
            let surface = m.surfaces.get(face.surface_id).expect("surface");
            let (u, v) = surface.closest_point(&c, m.tolerance()).expect("foot");
            let p = surface.point_at(u, v).expect("point");
            out.push((
                f,
                surface.type_name(),
                p,
                oriented_normal(surface, face, u, v),
            ));
        }
        out.sort_by_key(|x| x.0);
        out
    }

    /// A ray aimed straight at a point inside a face of a convex part, from
    /// outside along the face's normal, must hit that face at that point:
    /// every face of a box rounded along one edge and of a cylinder whose
    /// wall is a rational NURBS, unrotated and turned. A face whose surface
    /// the ray solver has no form for let the ray through (it then hit the
    /// face behind or nothing) -- or now says it cannot answer.
    /// A ring whose tube is wider than its circle: a ray meets what is round the
    /// circle, and not what comes over the axis from the other side.
    #[test]
    fn a_ray_meets_the_outside_of_a_tube_wider_than_its_circle() {
        let ring = Torus::new(Point3::ORIGIN, Vector3::Z, 0.3, 2.0).expect("ring");
        let d = Vector3::new(0.6, 0.5, -0.62).normalize().expect("way");
        for aim in [[0.0, 0.0, 0.0], [0.1, -0.2, 0.7], [0.0, 0.05, 1.9]] {
            let o = Point3::new(aim[0], aim[1], aim[2]) - d * 7.0;
            let roots = surface_ray_roots(&ring, o, d, None, None).expect("closed form");
            assert_eq!(roots.len(), 2, "{aim:?}");
            for root in roots {
                let p = o + d * root.t;
                let (u, v) = ring.closest_point(&p, Tolerance::default()).expect("foot");
                let foot = ring.point_at(u, v).expect("point");
                assert!(foot.distance(&p) < 1e-9, "{aim:?}: {p:?} is not on it");
            }
        }
    }

    #[test]
    fn a_ray_aimed_at_each_face_hits_it() {
        let mut report = Vec::new();
        let mut bad = false;
        for (part, build) in [
            ("filleted box", filleted_box as fn(_) -> _),
            ("NURBS-walled cylinder", nurbs_walled_cylinder),
            ("rim-rounded cylinder", rim_rounded_cylinder),
            ("rim-chamfered cylinder", rim_chamfered_cylinder),
        ] {
            for (pose_name, pose) in [
                ("unrotated", crate::math::Matrix4::IDENTITY),
                ("turned", turned()),
            ] {
                let (m, id) = build(pose);
                for (f, kind, p, n) in face_probes(&m, id) {
                    let origin = p + n * 50.0;
                    let got = match raycast_solid(&m, id, origin, -n) {
                        Ok(got) => got,
                        Err(e) => {
                            bad = true;
                            report.push(format!("{part}, {pose_name}: face {f} ({kind}): {e}"));
                            continue;
                        }
                    };
                    let ok = got
                        .as_ref()
                        .is_some_and(|h| h.face_id == f && (h.point - p).magnitude() < 1e-6);
                    if !ok {
                        bad = true;
                        report.push(format!(
                            "{part}, {pose_name}: face {f} ({kind}) aimed at {p:?}: got {:?}",
                            got.map(|h| (h.face_id, h.point))
                        ));
                    }
                }
            }
        }
        println!("{}", report.join("\n"));
        assert!(!bad, "{}", report.join("\n"));
    }

    /// A cylinder r 6, h 10 along z, its lateral face put on `surface`
    /// (built in the unrotated frame), then the solid placed by `pose`.
    fn cylinder_with_wall(
        surface: Box<dyn Surface>,
        pose: crate::math::Matrix4,
    ) -> (BRepModel, SolidId, FaceId) {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
            .expect("cylinder"));
        let lateral = m
            .faces
            .iter()
            .find(|(_, f)| {
                m.surfaces
                    .get(f.surface_id)
                    .is_some_and(|s| s.as_any().is::<Cylinder>())
            })
            .map(|(id, _)| id)
            .expect("lateral face");
        let sid_new = m.surfaces.add(surface);
        if let Some(f) = m.faces.get_mut(lateral) {
            f.surface_id = sid_new;
        }
        place(&mut m, c, pose);
        (m, c, lateral)
    }

    /// Two witnesses for the NURBS ray solve: the same cylinder described
    /// analytically and as an exact rational NURBS must give the same
    /// crossings (point for point, to 1e-9) for a fan of rays through it, and
    /// ray parity over the NURBS solid must place a grid of points as the
    /// closed-form inside test does -- unrotated and turned.
    #[test]
    fn a_nurbs_cylinder_answers_rays_as_the_analytic_one_does() {
        let mut report = Vec::new();
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let inv = pose.inverse().expect("inverse");
            let (ma, a) = {
                let mut m = BRepModel::new();
                let c = sid(TopologyBuilder::new(&mut m)
                    .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 6.0, 10.0)
                    .expect("cylinder"));
                place(&mut m, c, pose);
                (m, c)
            };
            let (mn, n) = nurbs_walled_cylinder(pose);
            let (ca, cn) = (FaceTrimCache::new(&ma), FaceTrimCache::new(&mn));
            // A fan of rays from outside, through the solid at many heights
            // and angles (some grazing close to the wall).
            let (mut rays, mut worst) = (0, 0.0_f64);
            for i in 0..24 {
                for j in 0..9 {
                    let ang = i as f64 * 0.2617;
                    let z = 0.5 + j as f64 * 1.1;
                    let off = -5.9 + 0.49 * j as f64;
                    let lo = Point3::new(
                        30.0 * ang.cos() - off * ang.sin(),
                        30.0 * ang.sin() + off * ang.cos(),
                        z,
                    );
                    let ld = Vector3::new(-ang.cos(), -ang.sin(), 0.03 * (j as f64 - 4.0));
                    let o = pose.transform_point(&lo);
                    let d = pose.transform_vector(&ld);
                    let ha = raycast_all_in(&ca, a, o, d).expect("analytic");
                    let hn = raycast_all_in(&cn, n, o, d).expect("nurbs");
                    rays += 1;
                    if ha.len() != hn.len() {
                        report.push(format!(
                            "{pose_name}: ray {i},{j}: {} analytic crossings, {} NURBS",
                            ha.len(),
                            hn.len()
                        ));
                        continue;
                    }
                    for (x, y) in ha.iter().zip(&hn) {
                        worst = worst.max((x.point - y.point).magnitude());
                    }
                }
            }
            if worst > 1e-9 {
                report.push(format!(
                    "{pose_name}: worst point gap {worst:e} over {rays} rays"
                ));
            }
            // Parity over the NURBS solid against the closed form.
            let dir = Vector3::new(0.3141, 0.5926, 0.7413);
            let mut wrong = 0;
            for i in 0..10 {
                for j in 0..10 {
                    for k in 0..10 {
                        let q = Point3::new(
                            -7.0 + 14.0 * (i as f64 + 0.37) / 10.0,
                            -7.0 + 14.0 * (j as f64 + 0.37) / 10.0,
                            -1.0 + 12.0 * (k as f64 + 0.37) / 10.0,
                        );
                        let margin = (q.x.hypot(q.y) - 6.0).max(-q.z).max(q.z - 10.0);
                        if margin.abs() < 1e-3 {
                            continue;
                        }
                        let p = pose.transform_point(&q);
                        let hits = raycast_all_in(&cn, n, p, dir).expect("nurbs");
                        if (hits.len() % 2 == 1) != (margin < 0.0) {
                            wrong += 1;
                        }
                    }
                }
            }
            if wrong > 0 {
                report.push(format!(
                    "{pose_name}: NURBS parity wrong at {wrong} of 1000"
                ));
            }
            let _ = inv;
        }
        println!("{}", report.join("\n"));
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// A ruled surface between two NURBS rails -- here two exact rational
    /// circles of radius 6 at z 0 and z 10, so the ruled surface IS that
    /// stretch of the cylinder of radius 6 -- is solved through the NURBS net
    /// built from its rails ([`ruled_nurbs`]): for a fan of rays every
    /// crossing must be the analytic cylinder's crossing at a height in
    /// `[0, 10]`, and no other, unrotated and turned. (Solver against closed
    /// form on the surfaces themselves; the trim is not involved.) Put on a
    /// solid's face, such a wall -- its rails closed -- makes every ray query
    /// refuse ([`ruled_between_closed_rails`]): its trim is misread.
    #[test]
    fn a_ruled_wall_between_nurbs_rails_is_solved_as_the_cylinder() {
        let rail = |z: f64| {
            let m = crate::math::nurbs::NurbsCurve::circular_arc(
                Point3::new(0.0, 0.0, z),
                6.0,
                0.0,
                std::f64::consts::TAU,
                Vector3::Z,
            )
            .expect("circle");
            Box::new(
                crate::primitives::curve::NurbsCurve::new(
                    m.degree,
                    m.control_points.clone(),
                    m.weights.clone(),
                    m.knots.values().to_vec(),
                )
                .expect("rail"),
            ) as Box<dyn crate::primitives::curve::Curve>
        };
        let mut report = Vec::new();
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let on_face = crate::primitives::surface::RuledSurface::new(rail(0.0), rail(10.0));
            let (m, c, _) = cylinder_with_wall(Box::new(on_face), pose);
            let o = pose.transform_point(&Point3::new(30.0, 0.5, 5.0));
            let d = pose.transform_vector(&Vector3::new(-1.0, 0.0, 0.0));
            if raycast_all(&m, c, o, d).is_ok() {
                report.push(format!(
                    "{pose_name}: a closed-rail ruled wall answered a ray"
                ));
            }
            let wall = crate::primitives::surface::RuledSurface::new(rail(0.0), rail(10.0))
                .transform(&pose);
            let cyl = Cylinder::new(Point3::ORIGIN, Vector3::Z, 6.0)
                .expect("cylinder")
                .transform(&pose);
            let inv = pose.inverse().expect("inverse");
            for i in 0..24 {
                for j in 0..9 {
                    let ang = i as f64 * 0.2617;
                    let off = -5.9 + 1.4 * j as f64;
                    let lo = Point3::new(
                        30.0 * ang.cos() - off * ang.sin(),
                        30.0 * ang.sin() + off * ang.cos(),
                        -2.0 + 1.6 * j as f64,
                    );
                    let ld = Vector3::new(-ang.cos(), -ang.sin(), 0.05 * (j as f64 - 4.0))
                        .normalize()
                        .expect("unit");
                    let (o, d) = (pose.transform_point(&lo), pose.transform_vector(&ld));
                    let mut want: Vec<f64> = analytic_ray_ts(cyl.as_ref(), o, d)
                        .expect("closed form")
                        .into_iter()
                        .filter(|&t| {
                            let z = inv.transform_point(&(o + d * t)).z;
                            (0.0..=10.0).contains(&z)
                        })
                        .collect();
                    let ruled = wall
                        .as_any()
                        .downcast_ref::<crate::primitives::surface::RuledSurface>()
                        .and_then(ruled_nurbs);
                    let Some(net) = ruled else {
                        report.push(format!("{pose_name}: rails not compatible"));
                        continue;
                    };
                    let mut got: Vec<f64> = match nurbs_ray_roots(&net, None, o, d) {
                        Ok(r) => r.into_iter().map(|(t, _)| t).collect(),
                        Err(e) => {
                            report.push(format!("{pose_name} ray {i},{j}: {e}"));
                            continue;
                        }
                    };
                    want.sort_by(|x, y| x.total_cmp(y));
                    got.sort_by(|x, y| x.total_cmp(y));
                    let ok = want.len() == got.len()
                        && want.iter().zip(&got).all(|(w, g)| (w - g).abs() <= 1e-9);
                    if !ok {
                        report.push(format!(
                            "{pose_name} ray {i},{j}: cylinder {want:?} ruled {got:?}"
                        ));
                    }
                }
            }
        }
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// A fan of rays through the region round the z axis (radius up to
    /// about 8, height -2 to 12), in the frame `pose` places.
    fn ray_fan(pose: crate::math::Matrix4) -> Vec<(Point3, Vector3)> {
        let mut out = Vec::new();
        for i in 0..24 {
            for j in 0..9 {
                let ang = i as f64 * 0.2617;
                let off = -7.9 + 1.9 * j as f64;
                let lo = Point3::new(
                    30.0 * ang.cos() - off * ang.sin(),
                    30.0 * ang.sin() + off * ang.cos(),
                    -2.0 + 1.6 * j as f64,
                );
                let ld = Vector3::new(-ang.cos(), -ang.sin(), 0.07 * (j as f64 - 4.0))
                    .normalize()
                    .expect("unit");
                out.push((pose.transform_point(&lo), pose.transform_vector(&ld)));
            }
            // Rays square to the axis, and along it (off-centre).
            let z = -1.0 + 0.55 * i as f64;
            out.push((
                pose.transform_point(&Point3::new(-30.0, 0.3 * i as f64 - 3.0, z)),
                pose.transform_vector(&Vector3::X),
            ));
            out.push((
                pose.transform_point(&Point3::new(0.3 * i as f64 - 3.5, 1.1, -30.0)),
                pose.transform_vector(&Vector3::Z),
            ));
        }
        out
    }

    /// `t`s of `roots` within `[0, 10]` in height (local z).
    fn heights_within(
        ts: Vec<f64>,
        o: Point3,
        d: Vector3,
        inv: &crate::math::Matrix4,
        lo: f64,
        hi: f64,
    ) -> Vec<f64> {
        let mut v: Vec<f64> = ts
            .into_iter()
            .filter(|&t| {
                let z = inv.transform_point(&(o + d * t)).z;
                z >= lo - 1e-9 && z <= hi + 1e-9
            })
            .collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v
    }

    /// Exact witnesses for rays against a surface of revolution: a revolved
    /// straight line IS a cylinder (parallel to the axis) or a cone
    /// (slanted), a revolved circular arc IS a torus (off the axis) or a
    /// sphere (centred on it). Each is built both ways; for a fan of rays --
    /// slanted, square to the axis, along it -- the surface-of-revolution
    /// crossings must be the analytic surface's within the profile's height
    /// range, to 1e-9, unrotated and turned. Line profiles go through the
    /// revolution's NURBS net ([`revolution_nurbs`]); arc profiles both
    /// through their torus or sphere ([`revolution_carrier`]) and through
    /// the net of the arc's exact rational NURBS.
    #[test]
    fn a_surface_of_revolution_crosses_rays_as_its_analytic_twin() {
        use crate::primitives::curve::{Arc, Curve, Line, NurbsCurve};
        use crate::primitives::surface::SurfaceOfRevolution;
        let rational_arc = |center: Point3, r: f64, from: f64, sweep: f64| -> Box<dyn Curve> {
            // An arc in the xz plane (normal -y) as an exact rational NURBS.
            let m =
                crate::math::nurbs::NurbsCurve::circular_arc(center, r, from, sweep, -Vector3::Y)
                    .expect("arc");
            Box::new(
                NurbsCurve::new(
                    m.degree,
                    m.control_points.clone(),
                    m.weights.clone(),
                    m.knots.values().to_vec(),
                )
                .expect("rational arc"),
            )
        };
        type Case = (&'static str, Box<dyn Curve>, Box<dyn Surface>, f64, f64);
        let cases = || -> Vec<Case> {
            let tau = std::f64::consts::TAU;
            vec![
                (
                    "line parallel to the axis = cylinder r 6",
                    Box::new(Line::new(
                        Point3::new(6.0, 0.0, 0.0),
                        Point3::new(6.0, 0.0, 10.0),
                    )),
                    Box::new(Cylinder::new(Point3::ORIGIN, Vector3::Z, 6.0).expect("cyl")),
                    0.0,
                    10.0,
                ),
                (
                    "slanted line = cone, apex (0,0,-4)",
                    Box::new(Line::new(
                        Point3::new(2.0, 0.0, 0.0),
                        Point3::new(7.0, 0.0, 10.0),
                    )),
                    Box::new(
                        Cone::new(Point3::new(0.0, 0.0, -4.0), Vector3::Z, (0.5f64).atan())
                            .expect("cone"),
                    ),
                    0.0,
                    10.0,
                ),
                (
                    "arc off the axis = torus R 6 r 2 (carrier)",
                    Box::new(
                        Arc::new(Point3::new(6.0, 0.0, 5.0), -Vector3::Y, 2.0, 0.0, tau)
                            .expect("arc"),
                    ),
                    Box::new(Torus {
                        center: Point3::new(0.0, 0.0, 5.0),
                        axis: Vector3::Z,
                        major_radius: 6.0,
                        minor_radius: 2.0,
                        ref_dir: Vector3::X,
                        param_limits: None,
                    }),
                    3.0,
                    7.0,
                ),
                (
                    "arc off the axis = torus R 6 r 2 (rational NURBS net)",
                    rational_arc(Point3::new(6.0, 0.0, 5.0), 2.0, 0.0, tau),
                    Box::new(Torus {
                        center: Point3::new(0.0, 0.0, 5.0),
                        axis: Vector3::Z,
                        major_radius: 6.0,
                        minor_radius: 2.0,
                        ref_dir: Vector3::X,
                        param_limits: None,
                    }),
                    3.0,
                    7.0,
                ),
                (
                    "half circle on the axis = sphere r 5 (carrier)",
                    Box::new(
                        Arc::new(
                            Point3::new(0.0, 0.0, 5.0),
                            -Vector3::Y,
                            5.0,
                            -std::f64::consts::FRAC_PI_2,
                            std::f64::consts::PI,
                        )
                        .expect("arc"),
                    ),
                    Box::new(Sphere::new(Point3::new(0.0, 0.0, 5.0), 5.0).expect("sphere")),
                    0.0,
                    10.0,
                ),
                (
                    "half circle on the axis = sphere r 5 (rational NURBS net)",
                    rational_arc(
                        Point3::new(0.0, 0.0, 5.0),
                        5.0,
                        -std::f64::consts::FRAC_PI_2,
                        std::f64::consts::PI,
                    ),
                    Box::new(Sphere::new(Point3::new(0.0, 0.0, 5.0), 5.0).expect("sphere")),
                    0.0,
                    10.0,
                ),
            ]
        };
        let mut report = Vec::new();
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let inv = pose.inverse().expect("inverse");
            for (name, profile, twin, lo, hi) in cases() {
                let rev = SurfaceOfRevolution::new(
                    Point3::ORIGIN,
                    Vector3::Z,
                    profile,
                    std::f64::consts::TAU,
                )
                .expect("revolution")
                .transform(&pose);
                let twin = twin.transform(&pose);
                let (mut rays, mut bad) = (0, 0);
                for (o, d) in ray_fan(pose) {
                    rays += 1;
                    let want = heights_within(
                        analytic_ray_ts(twin.as_ref(), o, d).expect("closed form"),
                        o,
                        d,
                        &inv,
                        lo,
                        hi,
                    );
                    let got = match surface_ray_roots(rev.as_ref(), o, d, None, None) {
                        Ok(r) => {
                            heights_within(r.into_iter().map(|r| r.t).collect(), o, d, &inv, lo, hi)
                        }
                        Err(e) => {
                            bad += 1;
                            if bad <= 2 {
                                report.push(format!("{name}, {pose_name}: refused: {e}"));
                            }
                            continue;
                        }
                    };
                    let ok = want.len() == got.len()
                        && want.iter().zip(&got).all(|(w, g)| (w - g).abs() <= 1e-9);
                    if !ok {
                        bad += 1;
                        if bad <= 2 {
                            report.push(format!(
                                "{name}, {pose_name}: analytic {want:?} revolution {got:?}"
                            ));
                        }
                    }
                }
                if bad > 0 {
                    report.push(format!(
                        "{name}, {pose_name}: {bad} of {rays} rays disagree"
                    ));
                }
            }
        }
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// A revolved freeform profile -- a cubic B-spline climbing z from 0 to
    /// 10 while its radius waves between about 3 and 7 -- against dense
    /// sampling: along each ray of a fan, the sign of `ρ(x) − f(h(x))` (the
    /// point's distance from the axis less the profile's radius at the
    /// point's height, the profile inverted by bisection on its monotone
    /// height, tabulated at 200001 points) is read at 20000 steps; its sign
    /// changes inside the height
    /// range must be exactly the solver's crossings, each within a step, and
    /// every crossing must lie on the surface (its parameters give it back
    /// to 1e-9), unrotated and turned.
    #[test]
    fn a_revolved_freeform_profile_crosses_rays_where_dense_sampling_says() {
        use crate::primitives::curve::{Curve, NurbsCurve};
        use crate::primitives::surface::SurfaceOfRevolution;
        let ctrl: Vec<Point3> = [
            (5.0, 0.0),
            (7.5, 2.0),
            (2.5, 4.0),
            (7.5, 6.0),
            (2.5, 8.0),
            (5.0, 10.0),
        ]
        .iter()
        .map(|&(r, z)| Point3::new(r, 0.0, z))
        .collect();
        let knots = vec![0.0, 0.0, 0.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 1.0, 1.0];
        let profile = NurbsCurve::new(3, ctrl, vec![1.0; 6], knots).expect("profile");
        // The profile's radius at height h (its height rises with s), from a
        // table of 200001 profile points, linear between neighbours.
        let table: Vec<(f64, f64)> = (0..=200_000)
            .filter_map(|k| {
                let p = profile.point_at(k as f64 / 200_000.0).ok()?;
                Some((p.z, p.x.hypot(p.y)))
            })
            .collect();
        let radius_at = |h: f64| -> Option<f64> {
            let i = table.partition_point(|&(z, _)| z < h);
            if i == 0 || i >= table.len() {
                return None;
            }
            let ((z0, r0), (z1, r1)) = (table[i - 1], table[i]);
            Some(if z1 > z0 {
                r0 + (r1 - r0) * (h - z0) / (z1 - z0)
            } else {
                r0
            })
        };
        let mut report = Vec::new();
        let mut crossings = 0usize;
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let inv = pose.inverse().expect("inverse");
            let rev = SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(profile.clone()),
                std::f64::consts::TAU,
            )
            .expect("revolution")
            .transform(&pose);
            for (o, d) in ray_fan(pose).into_iter().step_by(3) {
                let g = |t: f64| -> Option<f64> {
                    let q = inv.transform_point(&(o + d * t));
                    if !(0.0..=10.0).contains(&q.z) {
                        return None;
                    }
                    Some(q.x.hypot(q.y) - radius_at(q.z)?)
                };
                let steps = 20000;
                let span = 60.0;
                let mut sampled = Vec::new();
                let mut prev: Option<(f64, f64)> = None;
                for k in 0..=steps {
                    let t = span * k as f64 / steps as f64;
                    let cur = g(t).map(|v| (t, v));
                    if let (Some((t0, v0)), Some((t1, v1))) = (prev, cur) {
                        if (v0 < 0.0) != (v1 < 0.0) {
                            sampled.push(0.5 * (t0 + t1));
                        }
                    }
                    prev = cur;
                }
                let roots = match surface_ray_roots(rev.as_ref(), o, d, None, None) {
                    Ok(r) => r,
                    Err(e) => {
                        report.push(format!("{pose_name}: refused: {e}"));
                        continue;
                    }
                };
                let got = heights_within(
                    roots
                        .iter()
                        .map(|r| r.t)
                        .filter(|&t| t > 0.0 && t < span)
                        .collect(),
                    o,
                    d,
                    &inv,
                    0.0,
                    10.0,
                );
                let step = span / steps as f64;
                crossings += sampled.len();
                let ok = got.len() == sampled.len()
                    && got.iter().zip(&sampled).all(|(a, b)| (a - b).abs() <= step);
                if !ok {
                    report.push(format!("{pose_name}: sampled {sampled:?} solver {got:?}"));
                }
                for r in &roots {
                    if let Some((u, v)) = r.uv {
                        let back = rev.point_at(u, v).expect("point");
                        if (back - (o + d * r.t)).magnitude() > 1e-9 * 30.0 {
                            report.push(format!(
                                "{pose_name}: root t {} uv ({u},{v}) off by {}",
                                r.t,
                                (back - (o + d * r.t)).magnitude()
                            ));
                        }
                    }
                }
            }
        }
        println!("dense-sampled crossings checked: {crossings}");
        assert!(
            crossings > 100,
            "fixture: the fan crosses the surface ({crossings})"
        );
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// One Bézier segment of a revolved profile can be crossed several times
    /// by one ray: a single cubic whose control points sit at radius 2, 12,
    /// -1 (across the axis), 8 passes radius 5 three times, so a ray along the axis at
    /// radius 5 crosses the surface three times inside that one segment.
    /// All three must be found, each where the profile's radius is 5 (the
    /// crossing's height read back on the profile), unrotated and turned.
    #[test]
    fn a_ray_crossing_one_profile_segment_three_times_finds_all_three() {
        use crate::primitives::curve::{Curve, NurbsCurve};
        use crate::primitives::surface::SurfaceOfRevolution;
        let ctrl: Vec<Point3> = [
            (2.0, 0.0),
            (12.0, 10.0 / 3.0),
            (-1.0, 20.0 / 3.0),
            (8.0, 10.0),
        ]
        .iter()
        .map(|&(r, z)| Point3::new(r, 0.0, z))
        .collect();
        let profile = NurbsCurve::new(
            3,
            ctrl,
            vec![1.0; 4],
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        )
        .expect("profile");
        // The profile is crossed by radius 5 where x(s) = 5 (its z rises with s).
        let mut want_heights = Vec::new();
        let n = 100_000;
        let mut prev = profile.point_at(0.0).expect("p");
        for k in 1..=n {
            let p = profile.point_at(k as f64 / n as f64).expect("p");
            if (prev.x - 5.0) * (p.x - 5.0) < 0.0 {
                want_heights.push(0.5 * (prev.z + p.z));
            }
            prev = p;
        }
        assert_eq!(
            want_heights.len(),
            3,
            "fixture: radius 5 is crossed three times"
        );
        let mut report = Vec::new();
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let inv = pose.inverse().expect("inverse");
            let rev = SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(profile.clone()),
                std::f64::consts::TAU,
            )
            .expect("revolution")
            .transform(&pose);
            let o = pose.transform_point(&Point3::new(3.0, 4.0, -5.0));
            let d = pose.transform_vector(&Vector3::Z);
            match surface_ray_roots(rev.as_ref(), o, d, None, None) {
                Ok(roots) => {
                    let mut got: Vec<f64> = roots
                        .iter()
                        .map(|r| inv.transform_point(&(o + d * r.t)).z)
                        .collect();
                    got.sort_by(|a, b| a.total_cmp(b));
                    let ok = got.len() == 3
                        && got
                            .iter()
                            .zip(&want_heights)
                            .all(|(g, w)| (g - w).abs() < 1e-3);
                    if !ok {
                        report.push(format!(
                            "{pose_name}: heights {got:?} want {want_heights:?}"
                        ));
                    }
                }
                Err(e) => report.push(format!("{pose_name}: {e}")),
            }
        }
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// The same cylinder r 6, h 10 with its wall a revolved line (solved
    /// through the revolution's NURBS net, clipped by the trim read on the
    /// surface of revolution): ray parity over a grid against the closed-form
    /// inside test, unrotated and turned.
    #[test]
    fn rays_place_points_round_a_revolved_wall_by_parity() {
        let mut report = Vec::new();
        let dir = Vector3::new(0.3141, 0.5926, 0.7413);
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let wall = crate::primitives::surface::SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(crate::primitives::curve::Line::new(
                    Point3::new(6.0, 0.0, 0.0),
                    Point3::new(6.0, 0.0, 10.0),
                )),
                std::f64::consts::TAU,
            )
            .expect("revolution");
            let (m, c, _) = cylinder_with_wall(Box::new(wall), pose);
            let cache = FaceTrimCache::new(&m);
            let (mut wrong, mut total) = (0, 0);
            let mut samples = Vec::new();
            for i in 0..10 {
                for j in 0..10 {
                    for k in 0..10 {
                        let q = Point3::new(
                            -7.0 + 14.0 * (i as f64 + 0.37) / 10.0,
                            -7.0 + 14.0 * (j as f64 + 0.37) / 10.0,
                            -1.0 + 12.0 * (k as f64 + 0.37) / 10.0,
                        );
                        let margin = (q.x.hypot(q.y) - 6.0).max(-q.z).max(q.z - 10.0);
                        if margin.abs() < 1e-3 {
                            continue;
                        }
                        total += 1;
                        let got = raycast_all_in(&cache, c, pose.transform_point(&q), dir)
                            .map(|h| h.len() % 2 == 1);
                        if got != Ok(margin < 0.0) {
                            wrong += 1;
                            if samples.len() < 3 {
                                samples
                                    .push(format!("q {q:?} inside {} got {got:?}", margin < 0.0));
                            }
                        }
                    }
                }
            }
            if wrong > 0 {
                report.push(format!("{pose_name}: wrong {wrong} of {total} {samples:?}"));
            }
        }
        assert!(report.is_empty(), "{}", report.join("\n"));
    }

    /// A face on a surface the ray solver has no exact form for (here a
    /// surface of revolution of a POLYLINE profile -- the same cylinder wall,
    /// a two-point polyline revolved about the axis; polyline profiles are
    /// not solved) must make every ray query REFUSE, naming the face --
    /// not let the ray through as if the face were not there: `raycast_solid`,
    /// `raycast_all`, `ray_hit_face_t`, the raytrace (pixels marked undecided,
    /// not misses) and hidden lines (the view refused).
    #[test]
    fn a_face_the_solver_cannot_intersect_makes_rays_refuse() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let wall = crate::primitives::surface::SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(
                    crate::primitives::curve::Polyline::new(vec![
                        Point3::new(6.0, 0.0, 0.0),
                        Point3::new(6.0, 0.0, 10.0),
                    ])
                    .expect("profile"),
                ),
                std::f64::consts::TAU,
            )
            .expect("revolution");
            let (m, c, lateral) = cylinder_with_wall(Box::new(wall), pose);
            let o = pose.transform_point(&Point3::new(30.0, 0.5, 5.0));
            let d = pose.transform_vector(&Vector3::new(-1.0, 0.0, 0.0));
            let e = raycast_solid(&m, c, o, d).expect_err(pose_name);
            assert_eq!(e.face, lateral, "{pose_name}: names the face");
            assert_eq!(e.surface, "SurfaceOfRevolution", "{pose_name}");
            assert!(raycast_all(&m, c, o, d).is_err(), "{pose_name}");
            let cache = FaceTrimCache::new(&m);
            assert!(
                ray_hit_face_t(
                    &cache,
                    lateral,
                    o,
                    d.normalize().expect("unit"),
                    f64::INFINITY
                )
                .is_err(),
                "{pose_name}"
            );
            let frame = crate::queries::raytrace::raytrace_ortho(
                &m,
                c,
                pose.transform_point(&Point3::new(0.0, 0.0, 5.0)),
                pose.transform_vector(&Vector3::Y),
                pose.transform_vector(&Vector3::Z),
                pose.transform_vector(&Vector3::new(-1.0, 0.0, 0.0)),
                8.0,
                40.0,
                8,
                8,
            );
            assert!(
                frame.undecided.iter().any(|&u| u) && frame.undecided_faces == vec![lateral],
                "{pose_name}: raytrace marks the pixels it cannot answer"
            );
            assert!(
                frame
                    .undecided
                    .iter()
                    .zip(&frame.hit)
                    .all(|(&u, &h)| !(u && h)),
                "{pose_name}: an undecided pixel is never a hit"
            );
            let view = crate::drawing::project_solid_edges_visibility(
                &m,
                c,
                crate::drawing::ProjectionType::Front,
                crate::drawing::projection::DEFAULT_CURVE_SAMPLES,
            );
            assert!(
                matches!(
                    view,
                    Err(crate::drawing::projection::ProjectionError::OcclusionUndecided(_))
                ),
                "{pose_name}: hidden lines refused, got {:?}",
                view.map(|v| v.hidden.len())
            );
        }
    }

    #[test]
    fn solve_quadratic_naive_formula_loses_small_root_to_cancellation() {
        // A ray origin far from a sphere relative to its radius (the
        // Sphere/Cylinder arm's coefficient shape whenever b^2 >> 4ac):
        // a = 1, b = 1e8, c = 1.0. All three are EXACTLY representable
        // f64 values, and the discriminant b^2 - 4ac = 1e16 - 4 =
        // 9999999999999996 is ALSO exactly representable — so this input
        // isolates the ROOT FORMULA (citardauq vs. naive ±) with zero
        // caller-side precision loss contaminating the comparison. (A
        // near-tangent large-sphere setup was tried first; it does not
        // discriminate here because the ray-origin arithmetic that
        // produces `c` already rounds away the tangency gap before either
        // solver runs — see the delta sweep in the executor report.)
        //
        // True small root (Newton/citardauq-exact to ~16 digits):
        // x2 = c / q where q = -0.5*(b + sqrt(disc)) ≈ -1e-8.
        //
        // The OLD local formula (naive ±): sq = sqrt(disc) rounds to
        // 1e8 - 1.4901161193847656e-8 (ULP(1e8) = 2^-26), so
        // (-b + sq) / 2 loses ~1 significant digit relative to the true
        // -1e-8 root — the small root computed this way is wrong by
        // roughly the ULP of the LARGE root, i.e. an O(1) relative error
        // on the small root itself.
        let a = 1.0;
        let b = 1.0e8;
        let c = 1.0;

        let expected_small = -1e-8;

        let roots = solve_quadratic(a, b, c);
        assert_eq!(roots.len(), 2, "expected two roots, got {:?}", roots);
        let small = roots
            .iter()
            .find(|r| r.abs() < 1.0)
            .copied()
            .expect("no small-magnitude root found");
        let rel_err = ((small - expected_small) / expected_small).abs();
        assert!(
            rel_err < 1e-6,
            "small root {} not within rel tol 1e-6 of {} (rel_err={}, roots={:?})",
            small,
            expected_small,
            rel_err,
            roots
        );
    }

    #[test]
    fn solve_quadratic_unit_sphere_center_hit_stays_exact() {
        // Trivially-known case, kept as a regression guard: a ray through
        // the center of a sphere of radius r from distance o_dist along
        // the axis must hit at t = o_dist - r (near side) and
        // t = o_dist + r (far side), unaffected by the robust-discriminant
        // delegation since there is no near-cancellation here.
        let r = 5.0;
        let o_dist = 20.0;
        let a = 1.0;
        let b = -2.0 * o_dist;
        let c = o_dist * o_dist - r * r;

        let roots = solve_quadratic(a, b, c);
        assert_eq!(roots.len(), 2, "expected two roots, got {:?}", roots);
        assert!((roots[0] - (o_dist - r)).abs() < 1e-9);
        assert!((roots[1] - (o_dist + r)).abs() < 1e-9);
    }

    #[test]
    fn ray_hits_box_top_face_exactly() {
        // Box 20×20×20 centred at origin (z in [-10, 10]). A ray straight down
        // from above must hit the +Z top face at z=10, normal +Z, t=10.
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box"));
        let hit = raycast_solid(
            &m,
            b,
            Point3::new(0.0, 0.0, 20.0),
            Vector3::new(0.0, 0.0, -1.0),
        )
        .expect("solved")
        .expect("ray must hit the box");
        assert!((hit.point.z - 10.0).abs() < 1e-6, "hit z = {}", hit.point.z);
        assert!((hit.distance - 10.0).abs() < 1e-6, "t = {}", hit.distance);
        assert!(
            hit.normal.z > 0.999,
            "top face normal points +Z: {:?}",
            hit.normal
        );
    }

    #[test]
    fn ray_hits_sphere_at_exact_radius_with_radial_normal() {
        let mut m = BRepModel::new();
        let s = sid(TopologyBuilder::new(&mut m)
            .create_sphere_3d(Point3::ZERO, 15.0)
            .expect("sphere"));
        let hit = raycast_solid(
            &m,
            s,
            Point3::new(40.0, 0.0, 0.0),
            Vector3::new(-1.0, 0.0, 0.0),
        )
        .expect("solved")
        .expect("ray must hit sphere");
        assert!(
            (hit.point.x - 15.0).abs() < 1e-6,
            "hit at +X radius: {}",
            hit.point.x
        );
        assert!(
            hit.normal.x > 0.999,
            "sphere normal radial-out (+X): {:?}",
            hit.normal
        );
        assert!((hit.distance - 25.0).abs() < 1e-6, "t = 40-15 = 25");
    }

    #[test]
    fn ray_hits_cylinder_wall_exactly() {
        let mut m = BRepModel::new();
        let c = sid(TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::Z, 10.0, 40.0)
            .expect("cyl"));
        // Inbound along -Y at mid-height → near wall at y=10 (angle 90°, away
        // from the +X seam). NOTE: a ray that hits exactly at the seam (u=0)
        // is currently rejected by the winding trim test and reports the far
        // wall — a seam-grazing caveat pinned for the #13 soundness harness.
        let hit = raycast_solid(
            &m,
            c,
            Point3::new(0.0, 30.0, 20.0),
            Vector3::new(0.0, -1.0, 0.0),
        )
        .expect("solved")
        .expect("ray hits cylinder wall");
        assert!(
            (hit.point.y - 10.0).abs() < 1e-6,
            "wall at y=10: {}",
            hit.point.y
        );
        assert!(
            hit.normal.y > 0.999,
            "wall normal radial-out (+Y): {:?}",
            hit.normal
        );
        assert!((hit.distance - 20.0).abs() < 1e-6, "t = 30-10 = 20");
    }

    #[test]
    fn missing_face_renders_see_through() {
        // THE soundness property: drop the top face → a downward ray no longer
        // hits at z=10. It either passes through to the bottom cap (z=-10) or
        // misses — but it must NEVER report a surface that isn't in the model.
        let mut m = BRepModel::new();
        let b = sid(TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .expect("box"));
        // remove the face the downward ray would hit first (the +Z top).
        let top = raycast_solid(
            &m,
            b,
            Point3::new(0.0, 0.0, 20.0),
            Vector3::new(0.0, 0.0, -1.0),
        )
        .expect("solved")
        .expect("hit before removal")
        .face_id;
        let shell_id = m.solids.get(b).expect("solid").outer_shell;
        if let Some(shell) = m.shells.get_mut(shell_id) {
            shell.faces.retain(|&f| f != top);
        }
        let hit = raycast_solid(
            &m,
            b,
            Point3::new(0.0, 0.0, 20.0),
            Vector3::new(0.0, 0.0, -1.0),
        )
        .expect("solved");
        match hit {
            None => {}
            Some(h) => {
                assert_ne!(h.face_id, top, "must not hit the removed face");
                assert!(
                    h.point.z < 0.0,
                    "see-through: next hit is the bottom cap (z≈-10), got z={}",
                    h.point.z
                );
            }
        }
    }

    /// Owed regression pin (commit 0aba6949): an ordinary ray through a
    /// cone's lateral surface must keep BOTH roots. Exercises
    /// `surface_ray_ts` directly against the analytic `Cone`, matching
    /// the `solve_quadratic_*` tests' low-level style (rather than
    /// `raycast_solid`, which would additionally clip to a solid's
    /// finite trim loop and complicate the hand-computed values below).
    ///
    /// Cone: apex at the origin, axis = +Z, half_angle = 45° (so the
    /// radius at height `v` along the axis is `r(v) = v·tan(45°) = v`).
    /// Ray: origin (-10, 0, 5), direction (+1, 0, 0) — a horizontal ray
    /// at height z = 5, where the cone's cross-section is the circle
    /// x² + y² = 5² = 25. At y = 0 that circle crosses x = ±5, so the
    /// ray (moving in +X from x = -10) hits x = -5 first (t = 5) and
    /// x = +5 second (t = 15). Cross-checked against the quadratic
    /// coefficients directly: with `a = o - apex = (-10, 0, 5)`,
    /// `d = (1, 0, 0)`, `cos²(45°) = 0.5`: `qa = -0.5`, `qb = 10`,
    /// `qc = -37.5`, giving `t² - 20t + 75 = 0` ⇒ `t = 5, 15`. Both
    /// hits are on the +axis nappe (z = 5 ≥ 0 throughout), so neither
    /// is filtered.
    #[test]
    fn cone_lateral_ray_ordinary_two_hit_matches_hand_computed_roots() {
        let cone = Cone::new(Point3::ZERO, Vector3::Z, std::f64::consts::FRAC_PI_4)
            .expect("45\u{b0} half-angle cone");
        let o = Point3::new(-10.0, 0.0, 5.0);
        let d = Vector3::new(1.0, 0.0, 0.0);
        let ts = analytic_ray_ts(&cone, o, d).expect("a cone has a closed form");
        assert_eq!(ts.len(), 2, "expected two roots, got {:?}", ts);
        let mut sorted = ts.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        assert!(
            (sorted[0] - 5.0).abs() < 1e-9,
            "near root should be t=5 (x=-5), got {:?}",
            sorted
        );
        assert!(
            (sorted[1] - 15.0).abs() < 1e-9,
            "far root should be t=15 (x=+5), got {:?}",
            sorted
        );
    }

    /// Owed regression pin (commit 0aba6949): a ray near-parallel to a
    /// cone's nappe (its direction close to a generator line) must keep
    /// its far root. The old local quadratic solver in this file
    /// discarded it via an `a.abs() < tolerance` fiat that compared a
    /// dimensionless coefficient against a length; `solve_quadratic`
    /// (math/utils.rs) now uses the stable citardauq form, valid for
    /// any nonzero leading coefficient however small.
    ///
    /// Cone: same 45° half-angle cone as above. A generator line from
    /// the apex has direction `(sin45°, 0, cos45°)`. `direction` here
    /// is that generator rotated by a small `eps` — close enough to
    /// parallel that the ray ∩ cone quadratic's leading coefficient
    /// `qa = cos²(θ) - cos²(45°)` is small (`θ = 45° + eps`), but not
    /// exactly zero (exactly parallel would degenerate to a single
    /// root or none, not the near/far pair this test pins). The ray
    /// origin (-1, 0, 0) is off that generator line (not through the
    /// apex) and outside the cone at z=0, so the near-tangent geometry
    /// produces one small positive root (entering the nappe near the
    /// apex region, t ≈ 0.55) and one very large positive root (the
    /// ray stays close to the cone surface for a long distance before
    /// diverging enough to exit, t ≈ 7070 — hand-derived from the
    /// quadratic `qa·t² + qb·t + qc = 0` with `qa ≈ -eps`,
    /// `qb = sin45° ≈ 0.7071`, `qc = -0.5`) — exactly the near-
    /// cancellation shape the old fiat threshold misclassified as "no
    /// quadratic term, keep only the linear root", discarding the far
    /// one.
    #[test]
    fn cone_lateral_ray_near_parallel_to_nappe_keeps_far_root() {
        let cone = Cone::new(Point3::ZERO, Vector3::Z, std::f64::consts::FRAC_PI_4)
            .expect("45\u{b0} half-angle cone");
        let eps = 1e-4_f64;
        let theta = std::f64::consts::FRAC_PI_4 + eps;
        let d = Vector3::new(theta.sin(), 0.0, theta.cos());
        let o = Point3::new(-1.0, 0.0, 0.0);
        let ts = analytic_ray_ts(&cone, o, d).expect("a cone has a closed form");
        assert_eq!(
            ts.len(),
            2,
            "near-parallel ray must keep both roots (near + far), got {:?}",
            ts
        );
        let mut sorted = ts.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let (near, far) = (sorted[0], sorted[1]);
        assert!(
            far.abs() > 100.0 * near.abs().max(1.0),
            "far root should be orders of magnitude past the near root \
             (near={near}, far={far}) — a discarded far root is exactly the \
             pre-0aba6949 regression",
        );
    }
    /// R3 G4 (survivor M7): a crossing solved on a blend's CARRIER keeps its
    /// parameters only where they give the point back. A surface of
    /// revolution of a quarter-circle arc lies on a torus; the torus point
    /// diametrically across the profile circle from the arc's middle is off
    /// the surface's own patch, and its inverted parameters (clamped onto the
    /// patch) must be dropped, not handed to the trim test, which would read
    /// them as a point on the face. The arc's own middle keeps them.
    /// Unrotated and turned.
    #[test]
    fn a_carrier_crossing_off_the_patch_keeps_no_parameters() {
        use crate::primitives::surface::SurfaceOfRevolution;
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let arc = crate::primitives::curve::Arc::new(
                Point3::new(5.0, 0.0, 0.0),
                Vector3::Y,
                1.0,
                0.0,
                std::f64::consts::FRAC_PI_2,
            )
            .expect("arc");
            let rev = SurfaceOfRevolution::new(
                Point3::ORIGIN,
                Vector3::Z,
                Box::new(arc),
                std::f64::consts::TAU,
            )
            .expect("revolution");
            let surface = rev.transform(&pose);
            let carrier = RayRoot {
                t: 1.0,
                uv: None,
                on_carrier: true,
            };
            let v = 0.7;
            let mid = surface.point_at(0.5, v).expect("arc middle");
            let centre = pose.transform_point(&Point3::new(5.0 * v.cos(), 5.0 * v.sin(), 0.0));
            let across = centre + (centre - mid);
            let uv = root_uv(surface.as_ref(), mid, &carrier)
                .unwrap_or_else(|| panic!("{pose_name}: the arc's middle is on the patch"));
            let back = surface.point_at(uv.0, uv.1).expect("back");
            assert!(
                (back - mid).magnitude() < 1e-6,
                "{pose_name}: {back:?} vs {mid:?}"
            );
            assert!(
                root_uv(surface.as_ref(), across, &carrier).is_none(),
                "{pose_name}: the torus point across the profile circle is off the patch"
            );
        }
    }

    /// A ray along a spline wall (a curve extruded straight, seen end-on)
    /// crosses it nowhere, as along a plane or down a cylinder: on it, beside
    /// it, unrotated and turned. A ray leaning across the wall still crosses
    /// it once. STRESS_D3_C3_000034 was refused its whole drawing for one
    /// 0.4 mm lip: halving a patch the ray lies in never ends.
    ///
    /// Mutation: `extruded_along_ray` returns false -> "did not settle" -> RED.
    #[test]
    fn a_ray_along_an_extruded_spline_wall_crosses_nothing() {
        let rail = [(0.0, 0.0), (1.0, 2.0), (3.0, -1.0), (4.0, 1.0)];
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let points: Vec<Vec<Point3>> = rail
                .iter()
                .map(|&(x, z)| {
                    [0.0, 0.4]
                        .map(|y| pose.transform_point(&Point3::new(x, y, z)))
                        .to_vec()
                })
                .collect();
            let wall = crate::math::nurbs::NurbsSurface::new(
                points,
                vec![vec![1.0, 1.0]; 4],
                vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 1.0, 1.0],
                3,
                1,
            )
            .expect("wall");
            let along = pose.transform_vector(&Vector3::new(0.0, 1.0, 0.0));
            let on = wall.evaluate(0.37, 0.5).point;
            let beside = on + pose.transform_vector(&Vector3::new(0.0, 0.0, 0.05));
            for (what, p) in [("on the wall", on), ("beside it", beside)] {
                let roots = nurbs_ray_roots(&wall, None, p - along * 7.0, along);
                assert_eq!(roots, Ok(Vec::new()), "{pose_name}, {what}");
            }
            let across = pose
                .transform_vector(&Vector3::new(0.0, 0.3, 1.0))
                .normalize()
                .expect("unit");
            let roots = nurbs_ray_roots(&wall, None, on - across * 7.0, across).expect("decided");
            assert_eq!(roots.len(), 1, "{pose_name}, across it: {roots:?}");
        }
    }

    /// A ray just off the edge of a narrow strip misses it, and one just
    /// inside crosses it once, however unlike the strip's two parameters are:
    /// 0 to 1 over its 0.1 mm width, 0 to 0.00085 along a 40 mm rail
    /// (STRESS_D3_C3_000034's chamfer strips, whose rays pass 5e-8 mm off).
    ///
    /// Mutation: halve the longer PARAMETER -> the budget runs out -> RED.
    #[test]
    fn a_ray_just_off_a_narrow_strip_is_decided_whatever_its_parameters() {
        let rail = [(0.0, 0.0), (9.0, 14.0), (21.0, 17.0), (31.0, 29.0)];
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let row = |dx: f64, y: f64, dz: f64| -> Vec<Point3> {
                rail.iter()
                    .map(|&(x, z)| pose.transform_point(&Point3::new(x + dx, y, z + dz)))
                    .collect()
            };
            let end = 0.00085;
            let strip = crate::math::nurbs::NurbsSurface::new(
                vec![row(0.0, 0.0, 0.0), row(-0.07, 0.1, 0.07)],
                vec![vec![1.0; 4]; 2],
                vec![0.0, 0.0, 1.0, 1.0],
                vec![0.0, 0.0, 0.0, 0.0, end, end, end, end],
                1,
                3,
            )
            .expect("strip");
            let d = pose.transform_vector(&Vector3::new(0.0, 1.0, 0.0));
            for v in [0.21, 0.5, 0.83] {
                let (a, b) = (
                    strip.evaluate(0.0, v * end).point,
                    strip.evaluate(1.0, v * end).point,
                );
                for (what, off, crossings) in [("off", 5e-8, 0), ("inside", -5e-8, 1)] {
                    let o = b + (b - a) * (off / 0.1) - d * 78.0;
                    let roots = nurbs_ray_roots(&strip, None, o, d).expect("decided");
                    assert_eq!(roots.len(), crossings, "{pose_name}, {what} at {v}");
                }
            }
        }
    }

    /// A ray that skims a nearly flat strip at a few hundredths of a degree
    /// is decided: it crosses where it crosses, and misses 1e-6 mm past the
    /// edge. In the ray's view the strip is a sliver lying diagonally.
    ///
    /// Mutation: test only the two fixed planes and ask 3 degrees of the
    /// cone -> the budget runs out -> RED.
    #[test]
    fn a_ray_skimming_a_nearly_flat_strip_is_decided() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            // The rail leaves the Z axis by about 0.03 degrees, bending a little.
            let row = |dx: f64, y: f64| -> Vec<Point3> {
                [(0.0, 0.0), (0.0005, 1.0), (0.0011, 2.0), (0.0018, 3.0)]
                    .iter()
                    .map(|&(x, z)| pose.transform_point(&Point3::new(x + dx, y, z)))
                    .collect()
            };
            let strip = crate::math::nurbs::NurbsSurface::new(
                vec![row(0.0, 0.0), row(0.1, 0.1)],
                vec![vec![1.0; 4]; 2],
                vec![0.0, 0.0, 1.0, 1.0],
                vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                1,
                3,
            )
            .expect("strip");
            let d = pose.transform_vector(&Vector3::new(0.0, 0.0, -1.0));
            for (u, v) in [(0.5, 0.31), (0.13, 0.5), (0.97, 0.77)] {
                let on = strip.evaluate(u, v).point;
                let roots = nurbs_ray_roots(&strip, None, on - d * 78.0, d).expect("decided");
                assert_eq!(roots.len(), 1, "{pose_name} at ({u}, {v}): {roots:?}");
                assert!((roots[0].0 - 78.0).abs() < 1e-6, "{pose_name}: {roots:?}");
            }
            let past = strip.evaluate(1.0, 0.4).point
                + pose.transform_vector(&Vector3::new(1e-6, 1e-6, 0.0));
            assert_eq!(
                nurbs_ray_roots(&strip, None, past - d * 78.0, d),
                Ok(Vec::new()),
                "{pose_name}: past the edge"
            );
        }
    }

    /// A ray that touches a wall where the wall turns has one contact there:
    /// the wall is a curve bent across the ray, extruded square to it.
    ///
    /// Mutation: halve a tangent patch down to the depth limit -> thousands
    /// of pieces stay in reach -> the budget runs out -> RED.
    #[test]
    fn a_ray_touching_a_wall_where_it_turns_has_one_contact() {
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let points: Vec<Vec<Point3>> = [(1.0, 0.0), (0.0, 1.0), (0.0, 2.0), (1.0, 3.0)]
                .iter()
                .map(|&(x, z)| {
                    [0.0, 0.4]
                        .map(|y| pose.transform_point(&Point3::new(x, y, z)))
                        .to_vec()
                })
                .collect();
            let wall = crate::math::nurbs::NurbsSurface::new(
                points,
                vec![vec![1.0, 1.0]; 4],
                vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 1.0, 1.0],
                3,
                1,
            )
            .expect("wall");
            let d = pose.transform_vector(&Vector3::new(0.0, 0.0, -1.0));
            let turn = wall.evaluate(0.5, 0.37).point;
            let roots = nurbs_ray_roots(&wall, None, turn - d * 78.0, d).expect("decided");
            assert_eq!(roots.len(), 1, "{pose_name}: {} contacts", roots.len());
            assert!((roots[0].0 - 78.0).abs() < 1e-3, "{pose_name}: {roots:?}");
        }
    }

    /// Rays close to tangent, against the closed form: a line lifted `off`
    /// above a tangent of the bowl `z = x² + y²` meets it `√off` either side
    /// of the tangent point, and lowered by as much meets it nowhere. Both the
    /// bowl and its picture under a projection, a rational patch whose weights
    /// are no product of a row's and a column's (lines stay lines, so the
    /// crossings are the pictures of the bowl's); down to 1e-8 of tangent.
    ///
    /// Mutation: `spare` 0 with the cone read as half as wide, or `reach` a
    /// thousand times as far -> a crossing of a pair is lost -> RED.
    #[test]
    fn rays_near_tangent_to_a_bowl_and_its_projection_keep_both_crossings() {
        let (x, q) = ([-1.0, 0.0, 1.0], [1.0, -1.0, 1.0]);
        for (tilt_x, tilt_y) in [(0.0, 0.0), (0.45, 0.3)] {
            let w = |x: f64, y: f64| 1.0 + tilt_x * x + tilt_y * y;
            let seen = |p: Point3| {
                let k = 1.0 / w(p.x, p.y);
                Point3::new(p.x * k, p.y * k, p.z * k)
            };
            let row = |f: &dyn Fn(usize, usize) -> Point3, i: usize| -> Vec<Point3> {
                (0..3).map(|j| f(i, j)).collect()
            };
            let at = |i: usize, j: usize| {
                let k = 1.0 / w(x[i], x[j]);
                Point3::new(x[i] * k, x[j] * k, (q[i] + q[j]) * k)
            };
            let bowl = crate::math::nurbs::NurbsSurface::new(
                (0..3).map(|i| row(&at, i)).collect(),
                (0..3)
                    .map(|i| (0..3).map(|j| w(x[i], x[j])).collect())
                    .collect(),
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                2,
                2,
            )
            .expect("bowl");
            for (x0, y0) in [(0.0, 0.0), (0.31, -0.42), (-0.57, 0.23)] {
                for turn in [0.0, 0.7, 1.9, 2.8] {
                    let (c, s) = (f64::cos(turn), f64::sin(turn));
                    let along = Vector3::new(c, s, 2.0 * (x0 * c + y0 * s));
                    for off in [1e-2, 1e-4, 1e-6, 1e-8] {
                        for side in [1.0, -1.0] {
                            let on = Point3::new(x0, y0, x0 * x0 + y0 * y0 + side * off);
                            let half = off.sqrt();
                            let (a, b) = (seen(on - along * half), seen(on + along * half));
                            let d = (b - a).normalize().expect("unit");
                            let roots =
                                nurbs_ray_roots(&bowl, None, a - d * 5.0, d).expect("decided");
                            let case = format!("tilt {tilt_x}, ({x0}, {y0}), {turn}, {off:e}");
                            if side < 0.0 {
                                assert!(roots.is_empty(), "{case}: below, {roots:?}");
                                continue;
                            }
                            assert_eq!(roots.len(), 2, "{case}: {roots:?}");
                            let far = 5.0 + (b - a).magnitude();
                            assert!((roots[0].0 - 5.0).abs() < 1e-6, "{case}: {roots:?}");
                            assert!((roots[1].0 - far).abs() < 1e-6, "{case}: {roots:?}");
                        }
                    }
                }
            }
        }
    }

    /// R3 G4 (survivor M9): where Newton's method finds no crossing on a
    /// settled patch (flat, the ray well clear of tangent) the patch is
    /// halved on -- only the hull test declares a miss. A flat rational
    /// biquadratic patch with weights from 0.020 to 89.4 bends its
    /// parametrisation so hard that Newton from the centre and all four
    /// corners walks away from a crossing the patch holds; the halves find
    /// it. Unrotated and turned.
    #[test]
    fn a_crossing_newton_misses_on_a_settled_patch_is_found_by_halving() {
        let net: [[(f64, f64); 3]; 3] = [
            [
                (-0.07513801118766694, 0.0936236116505737),
                (-0.0971293595270813, 0.8304670372032388),
                (-0.09925404751238043, 2.08517137345936),
            ],
            [
                (1.0345727113343377, 0.12488458285298804),
                (0.8093422855988719, 1.1551113032016842),
                (0.9096572996959589, 2.0221917958214144),
            ],
            [
                (1.8190684408486615, -0.16799431318033473),
                (2.061672556257678, 0.8818480495502725),
                (1.99929472679855, 2.1369490887604723),
            ],
        ];
        let weights = vec![
            vec![40.879991820565, 0.2148950719807015, 0.6109098232227412],
            vec![89.37198565498144, 0.020489579102676778, 0.10702508648819316],
            vec![0.31538722762641713, 0.5143317462429569, 0.5799240398194973],
        ];
        let (ut, vt) = (0.528904658403236, 0.7143607642839186);
        for (pose_name, pose) in [
            ("unrotated", crate::math::Matrix4::IDENTITY),
            ("turned", turned()),
        ] {
            let points: Vec<Vec<Point3>> = net
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|&(x, y)| pose.transform_point(&Point3::new(x, y, 0.0)))
                        .collect()
                })
                .collect();
            let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            let nurbs = crate::math::nurbs::NurbsSurface::new(
                points,
                weights.clone(),
                knots.clone(),
                knots,
                2,
                2,
            )
            .expect("patch");
            let target = nurbs.evaluate(ut, vt).point;
            let d = pose.transform_vector(&Vector3::new(0.0, 0.0, -1.0));
            let o = target - d * 10.0;
            let n1 = d.perpendicular().normalize().expect("n1");
            let n2 = d.cross(&n1);
            let patches = nurbs.to_bezier_patches();
            assert_eq!(patches.len(), 1, "{pose_name}: fixture: one patch");
            let scale = nurbs
                .control_points
                .iter()
                .flatten()
                .fold(1.0_f64, |m, p| m.max((*p - o).magnitude()));
            assert!(
                newton_on_patch(&nurbs, &patches[0], o, d, n1, n2, scale).is_none(),
                "{pose_name}: fixture: Newton on the whole patch misses the crossing"
            );
            let roots = nurbs_ray_roots(&nurbs, None, o, d).expect("decided");
            assert_eq!(roots.len(), 1, "{pose_name}: one crossing: {roots:?}");
            let (t, (u, v)) = roots[0];
            assert!((t - 10.0).abs() < 1e-9, "{pose_name}: t {t}");
            assert!(
                (u - ut).abs() < 1e-7 && (v - vt).abs() < 1e-7,
                "{pose_name}: ({u}, {v}) vs ({ut}, {vt})"
            );
        }
    }
}
