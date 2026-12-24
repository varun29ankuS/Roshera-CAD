//! A cone whose apex lies on a sphere, or on another cone's apex, meeting it
//! there alone: the intersection is that one point, which is no branch. And
//! two cones on one apex that cross: they meet in lines through it.
//!
//! The kernel's cone is one nappe: the rays from the apex `P` along the unit
//! directions at the angle `α` to its axis `u`.
//!
//! A sphere, centre `C`, radius `R`, with `w = P − C`, `L = |w|`: a ray
//! `P + t·d` meets it where `t² + 2L·(d·n)·t + L² − R² = 0`. With `ψ + α <
//! π/2` (`ψ` the angle between `u` and `w`) every ray has `d·n ≥ cos(ψ + α)
//! > 0`, so a root there has `t ≤ |L² − R²| / (2L·cos(ψ + α))`.
//!
//! Two cones with apexes `δ` apart, whose directions are at least `γ > 0`
//! apart: a common point lies within `δ / sin(min(γ, π/2))` of the first
//! apex.
//!
//! Where that reach is within [`REACH`] the surfaces meet in a set less than
//! the tolerance across: no branch, and no crossing of branches.
//!
//! Two cones on one apex, half angles `α₁`, `α₂` about unit axes `u₁`, `u₂`
//! at the angle `φ`: a ray along the unit `d` lies on both where `d·u₁ = cos
//! α₁` and `d·u₂ = cos α₂`. With `d = x·u₁ + y·u₂ + z·n`, `n` the unit
//! normal of the axes' plane, the two conditions give `x` and `y`, and `|d|
//! = 1` gives `±z`: two rays, one where the cones touch, or none.
//! ([`on_one_apex`], not in springrep.)
//!
//! Ported from springrep `src/boolean/ssi/apex.rs` (`intersect`, `apex_of`,
//! `on_sphere`, `on_apex`) (MIT OR Apache-2.0, Copyright (c) 2026
//! Springcraft, Inc.). See `geometry-engine/NOTICE`.

use std::f64::consts::FRAC_PI_2;

use super::{line_curve, region_corners, Curves, Ssi};
use crate::math::{BBox, Point3, Vector3};
use crate::operations::boolean_general::surface::{AnalyticSurface, Frame};
use crate::operations::boolean_general::swept::EXACT;
use crate::operations::boolean_general::tol;

/// The farthest from the apex the surfaces may meet for the meeting to be a
/// point: any two points within it are less than the tolerance apart.
const REACH: f64 = 0.4 * tol::LINEAR;

/// The largest coordinate or radius taken on, so that rounding stays far
/// inside the margins.
const SIZE: f64 = 1e4;

/// An allowance for the rounding of the angles compared, in radians.
const ANGLE_SLACK: f64 = 1e-9;

/// The intersection of `a` and `b` where it is a cone's apex alone (nothing)
/// or lines through two cones' one apex.
pub(super) fn intersect(a: &AnalyticSurface, b: &AnalyticSurface, region: &BBox) -> Option<Ssi> {
    use AnalyticSurface as A;
    let alone = match (*a, *b) {
        (A::Cone { frame, half_angle }, A::Sphere { frame: s, radius })
        | (A::Sphere { frame: s, radius }, A::Cone { frame, half_angle }) => {
            on_sphere((frame, half_angle), (s, radius))
        }
        (
            A::Cone {
                frame: f1,
                half_angle: h1,
            },
            A::Cone {
                frame: f2,
                half_angle: h2,
            },
        ) => {
            if let Some(rays) = on_one_apex((f1, h1), (f2, h2), region) {
                return Some(rays);
            }
            on_apex((f1, h1), (f2, h2))
        }
        _ => false,
    };
    alone.then(super::none)
}

/// A cone's apex, its unit axis and its half angle, where the angle is well
/// inside `(0, π/2)` and the apex within [`SIZE`].
fn apex_of((frame, half): (Frame, f64)) -> Option<(Point3, Vector3, f64)> {
    let al = half.sin().abs().atan2(half.cos().abs());
    if !(al > 1e-3 && al < FRAC_PI_2 - 1e-3) || !orthonormal(&frame) {
        return None;
    }
    (frame.origin.magnitude() <= SIZE).then_some((frame.origin, frame.z, al))
}

fn orthonormal(f: &Frame) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= 1e-12;
    near(f.x.magnitude(), 1.0)
        && near(f.y.magnitude(), 1.0)
        && near(f.z.magnitude(), 1.0)
        && near(f.x.dot(&f.y), 0.0)
        && near(f.y.dot(&f.z), 0.0)
        && near(f.z.dot(&f.x), 0.0)
}

/// The angle between the unit vectors `u` and `v`, in `[0, π]`.
fn angle(u: Vector3, v: Vector3) -> f64 {
    u.cross(&v).magnitude().atan2(u.dot(&v))
}

/// Whether the cone meets the sphere within [`REACH`] of its apex alone.
fn on_sphere(c: (Frame, f64), (s, r): (Frame, f64)) -> bool {
    let Some((p, u, al)) = apex_of(c) else {
        return false;
    };
    let w = p - s.origin;
    let l = w.magnitude();
    if !orthonormal(&s) || !(r > 0.0 && r <= SIZE && l > 0.0 && l <= SIZE) {
        return false;
    }
    let out = FRAC_PI_2 - al - angle(u, w * (1.0 / l)) - ANGLE_SLACK;
    out > 0.0 && (l * l - r * r).abs() / (2.0 * l * out.sin()) <= REACH
}

/// The rays two cones share whose apexes are one point, to [`EXACT`], and
/// whose axes are not one line; `None` where the apexes stand apart.
fn on_one_apex(c1: (Frame, f64), c2: (Frame, f64), region: &BBox) -> Option<Ssi> {
    let ((p1, u1, a1), (p2, u2, a2)) = (apex_of(c1)?, apex_of(c2)?);
    let phi = angle(u1, u2);
    if p1.distance(&p2) > EXACT || phi.sin() <= ANGLE_SLACK {
        return None;
    }
    let apex = (p1 + p2) * 0.5;
    let far = region_corners(region)
        .into_iter()
        .map(|c| c.distance(&apex))
        .fold(0.0, f64::max);
    // How far the angle between the axes is from the nearest at which the
    // cones touch: negative where they miss each other.
    let room = [
        a1 + a2 - phi,
        phi - (a1 - a2).abs(),
        std::f64::consts::TAU - phi - a1 - a2,
    ]
    .into_iter()
    .fold(f64::MAX, f64::min);
    // Apart by no more than this anywhere in reach, they touch along a ray.
    let touching = room.abs() * far <= EXACT;
    if room < 0.0 && !touching {
        return Some(super::none());
    }
    let (cos, sin) = (u1.dot(&u2), phi.sin());
    let (k1, k2) = (a1.cos(), a2.cos());
    let (x, y) = ((k1 - k2 * cos) / (sin * sin), (k2 - k1 * cos) / (sin * sin));
    let flat = u1 * x + u2 * y;
    let n = u1.cross(&u2) * (1.0 / sin);
    let z = if touching {
        0.0
    } else {
        (1.0 - flat.dot(&flat)).max(0.0).sqrt()
    };
    let sides: &[f64] = if touching { &[0.0] } else { &[1.0, -1.0] };
    let curves = sides
        .iter()
        .filter_map(|side| {
            let d = super::super::surface::unit(flat + n * (side * z))?;
            let mut c = line_curve(apex, d, region, touching)?;
            c.range.0 = c.range.0.max(0.0);
            (c.range.1 > c.range.0).then_some(c)
        })
        .collect();
    Some(Ssi::Curves(Curves {
        curves,
        nodes: if touching { Vec::new() } else { vec![apex] },
        ..Curves::default()
    }))
}

/// Whether two cones meet within [`REACH`] of the first's apex alone.
fn on_apex(c1: (Frame, f64), c2: (Frame, f64)) -> bool {
    let (Some((p1, u1, a1)), Some((p2, u2, a2))) = (apex_of(c1), apex_of(c2)) else {
        return false;
    };
    let phi = angle(u1, u2);
    let gamma = (phi - a1 - a2).max((a1 - a2).abs() - phi) - ANGLE_SLACK;
    gamma > 0.0 && p1.distance(&p2) <= REACH * gamma.min(FRAC_PI_2).sin()
}
