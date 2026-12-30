//! The analytic surfaces as maps of a parameter plane: the point and
//! first derivatives at `(u, v)`, the periods, the poles, and the parameters
//! of the nearest point, continued toward a hint across a period.
//!
//! These are the general boolean's own parameters, never the kernel
//! `Surface`'s:
//! - plane: `origin + u·x + v·y`;
//! - cylinder: `origin + radius·radial(u) + v·z`;
//! - cone: `apex + v·(sin a·radial(u) + cos a·z)`, `v ≥ 0` the length along a
//!   generator from the apex, which is the pole `v = 0`;
//! - sphere: `origin + radius·(cos v·radial(u) + sin v·z)`, `v` the latitude,
//!   the poles at `v = ±π/2`;
//! - torus: `origin + (major + minor·cos v)·radial(u) + minor·sin v·z`;
//! - a turned meridian: `origin + ρ(v)·radial(u) + z(v)·z`
//!   ([`super::meridian`]);
//!
//! with `radial(u) = x·cos u + y·sin u`. Every `∂S/∂u × ∂S/∂v` points along
//! the natural normal: away from the axis or centre, along a plane's `z`.
//!
//! Ported from springrep `src/geom/surface.rs` (`d1`, `normal`,
//! `line_is_point`, `u_period`, `v_period`, `project`,
//! `project_in_half_plane`, `project_near`, `project_near_with_d1`, `toward`,
//! `d_radial`, `angle_of`) (MIT OR Apache-2.0, Copyright (c) 2026 Springcraft,
//! Inc.). See `geometry-engine/NOTICE`. The cone is the kernel's one nappe:
//! springrep's cone carries a radius at `v = 0` and both nappes, ours has its
//! apex at the frame's origin, so a point past the apex projects to the apex.

use std::f64::consts::{FRAC_PI_2, TAU};

use super::surface::{helicoid_form, AnalyticSurface, Frame, ALL_TURNS};
use super::tol;
use crate::math::{Point3, Vector2, Vector3};

/// The unit radial direction at angle `u` in the frame's `xy` plane.
fn radial(f: &Frame, u: f64) -> Vector3 {
    let (s, c) = u.sin_cos();
    f.x * c + f.y * s
}

/// `d radial / du`.
fn d_radial(f: &Frame, u: f64) -> Vector3 {
    let (s, c) = u.sin_cos();
    f.y * c - f.x * s
}

/// `p` in the frame's axes.
pub(crate) fn to_local(f: &Frame, p: Point3) -> Vector3 {
    let w = p - f.origin;
    Vector3::new(w.dot(&f.x), w.dot(&f.y), w.dot(&f.z))
}

/// The angle of a local point about the frame's `z`, in `[0, 2π)`; 0 on the
/// axis.
fn angle_of(local: Vector3) -> f64 {
    if local.x.abs() < 1e-300 && local.y.abs() < 1e-300 {
        0.0
    } else {
        local.y.atan2(local.x).rem_euclid(TAU)
    }
}

impl AnalyticSurface {
    /// The point at `uv`.
    pub(crate) fn eval(&self, uv: Vector2) -> Point3 {
        self.d1(uv).0
    }

    /// The point at `uv` and its two first partial derivatives.
    pub(crate) fn d1(&self, uv: Vector2) -> (Point3, Vector3, Vector3) {
        let (u, v) = (uv.x, uv.y);
        match *self {
            AnalyticSurface::Plane { frame } => {
                (frame.origin + frame.x * u + frame.y * v, frame.x, frame.y)
            }
            AnalyticSurface::Cylinder { frame, radius } => (
                frame.origin + radial(&frame, u) * radius + frame.z * v,
                d_radial(&frame, u) * radius,
                frame.z,
            ),
            AnalyticSurface::Cone { frame, half_angle } => {
                let (sa, ca) = half_angle.sin_cos();
                let e = radial(&frame, u);
                let rho = v * sa;
                (
                    frame.origin + e * rho + frame.z * (v * ca),
                    d_radial(&frame, u) * rho,
                    e * sa + frame.z * ca,
                )
            }
            AnalyticSurface::Sphere { frame, radius } => {
                let (sv, cv) = v.sin_cos();
                let e = radial(&frame, u);
                (
                    frame.origin + (e * cv + frame.z * sv) * radius,
                    d_radial(&frame, u) * (radius * cv),
                    (frame.z * cv - e * sv) * radius,
                )
            }
            AnalyticSurface::Torus {
                frame,
                major,
                minor,
            } => {
                let (sv, cv) = v.sin_cos();
                let e = radial(&frame, u);
                let rho = major + minor * cv;
                (
                    frame.origin + e * rho + frame.z * (minor * sv),
                    d_radial(&frame, u) * rho,
                    (frame.z * cv - e * sv) * minor,
                )
            }
            AnalyticSurface::Revolved { frame, meridian } => {
                let e = radial(&frame, u);
                let ((rho, z), (dr, dz)) = (meridian.at(v), meridian.rate(v));
                (
                    frame.origin + e * rho + frame.z * z,
                    d_radial(&frame, u) * rho,
                    e * dr + frame.z * dz,
                )
            }
            AnalyticSurface::Helicoid { frame, slope, rise } => {
                helicoid_form(&frame, slope, rise).partials(u, v)
            }
        }
    }

    /// The unit natural normal at `uv`; at a pole, the limit from inside.
    pub(crate) fn normal_at(&self, uv: Vector2) -> Vector3 {
        let (u, v) = (uv.x, uv.y);
        match *self {
            AnalyticSurface::Plane { frame } => frame.z,
            AnalyticSurface::Cylinder { frame, .. } => radial(&frame, u),
            AnalyticSurface::Cone { frame, half_angle } => {
                let (sa, ca) = half_angle.sin_cos();
                radial(&frame, u) * ca - frame.z * sa
            }
            AnalyticSurface::Sphere { frame, .. } => {
                let (sv, cv) = v.sin_cos();
                radial(&frame, u) * cv + frame.z * sv
            }
            AnalyticSurface::Torus { frame, .. } => {
                let (sv, cv) = v.sin_cos();
                radial(&frame, u) * cv + frame.z * sv
            }
            AnalyticSurface::Revolved { frame, meridian } => {
                let (nr, nz) = meridian.normal(v);
                radial(&frame, u) * nr + frame.z * nz
            }
            AnalyticSurface::Helicoid { frame, slope, rise } => {
                helicoid_form(&frame, slope, rise).normal(u, v)
            }
        }
    }

    /// The period of `u`, where it is an angle that comes back to where it
    /// was: a helicoid's does not.
    pub(crate) fn u_period(&self) -> Option<f64> {
        match self {
            AnalyticSurface::Plane { .. } | AnalyticSurface::Helicoid { .. } => None,
            _ => Some(TAU),
        }
    }

    /// The period of `v`: a torus's tube angle.
    pub(crate) fn v_period(&self) -> Option<f64> {
        match self {
            AnalyticSurface::Torus { .. } => Some(TAU),
            _ => None,
        }
    }

    /// Whether the line of `uv` along which `u` (or, `along_v`, `v`) runs is
    /// one point: a cone's apex, a sphere's pole. No line of a plane, a
    /// cylinder or a torus whose tube clears its axis is a point, and no
    /// line along `v` of any of them.
    pub(crate) fn line_is_point(&self, uv: Vector2, along_v: bool) -> bool {
        if along_v {
            return false;
        }
        let radius = match *self {
            AnalyticSurface::Cone { half_angle, .. } => (uv.y * half_angle.sin()).abs(),
            AnalyticSurface::Sphere { radius, .. } => radius * uv.y.cos().abs(),
            AnalyticSurface::Torus { major, minor, .. } => (major + minor * uv.y.cos()).abs(),
            AnalyticSurface::Revolved { meridian, .. } => meridian.at(uv.y).0.abs(),
            AnalyticSurface::Plane { .. }
            | AnalyticSurface::Cylinder { .. }
            | AnalyticSurface::Helicoid { .. } => return false,
        };
        radius <= tol::LINEAR
    }

    /// The `v` of each pole, where the whole `u`-line is one point: a cone's
    /// apex at 0, a sphere's at `±π/2`, a turned meridian's where it meets
    /// the axis. The one the surface starts from, and the one it ends at.
    pub(crate) fn pole_vs(&self) -> (Option<f64>, Option<f64>) {
        match self {
            AnalyticSurface::Cone { .. } => (Some(0.0), None),
            AnalyticSurface::Sphere { .. } => (Some(-FRAC_PI_2), Some(FRAC_PI_2)),
            AnalyticSurface::Revolved { meridian, .. } => meridian.poles(),
            _ => (None, None),
        }
    }

    /// The range `v` may take: from pole to pole, where there are any.
    pub(crate) fn v_range(&self) -> (f64, f64) {
        let (lo, hi) = self.pole_vs();
        (lo.unwrap_or(f64::NEG_INFINITY), hi.unwrap_or(f64::INFINITY))
    }

    /// Whether the pole at `v` is a point where the surface has no single
    /// normal (a cone's apex, a spindle's tip), as opposed to a smooth point that the `u`
    /// parametrisation alone collapses (a sphere's pole).
    pub(crate) fn pole_is_singular(&self) -> bool {
        match self {
            AnalyticSurface::Cone { .. } => true,
            AnalyticSurface::Revolved { meridian, .. } => meridian.pointed(),
            _ => false,
        }
    }

    /// The parameters of the surface point nearest `p`, periodic ones in
    /// their first period; on the cone the foot in `p`'s own half plane (the
    /// apex for a point past it), on the torus the foot on the tube circle
    /// in `p`'s half plane.
    pub(crate) fn project(&self, p: Point3) -> Vector2 {
        let l = to_local(self.frame(), p);
        match *self {
            AnalyticSurface::Plane { .. } => Vector2::new(l.x, l.y),
            AnalyticSurface::Cylinder { .. } => Vector2::new(angle_of(l), l.z),
            AnalyticSurface::Cone { half_angle, .. } => {
                let (sa, ca) = half_angle.sin_cos();
                let v = l.x.hypot(l.y) * sa + l.z * ca;
                Vector2::new(angle_of(l), v.max(0.0))
            }
            AnalyticSurface::Sphere { .. } => Vector2::new(angle_of(l), l.z.atan2(l.x.hypot(l.y))),
            AnalyticSurface::Torus { major, .. } => {
                let rho = l.x.hypot(l.y);
                Vector2::new(angle_of(l), l.z.atan2(rho - major).rem_euclid(TAU))
            }
            AnalyticSurface::Revolved { meridian, .. } => {
                Vector2::new(angle_of(l), meridian.nearest(l.x.hypot(l.y), l.z))
            }
            AnalyticSurface::Helicoid { frame, slope, rise } => {
                let (u, v) =
                    helicoid_form(&frame, slope, rise).nearest(p, ALL_TURNS.0, ALL_TURNS.1);
                Vector2::new(u, v)
            }
        }
    }

    /// [`AnalyticSurface::project`] with each periodic parameter moved by
    /// whole periods to lie nearest `hint`; at a pole `u` stays at the
    /// hint's, so a curve through the pole keeps the `u` it arrived with.
    pub(crate) fn project_near(&self, p: Point3, hint: Vector2) -> Vector2 {
        self.project_near_with_d1(p, hint).0
    }

    /// [`AnalyticSurface::project_near`] with the partial derivatives there.
    pub(crate) fn project_near_with_d1(
        &self,
        p: Point3,
        hint: Vector2,
    ) -> (Vector2, Vector3, Vector3) {
        let raw = self.project(p);
        let (_, su, sv) = self.d1(raw);
        let uv = self.toward(raw, hint, su);
        if uv.x.to_bits() == raw.x.to_bits() && uv.y.to_bits() == raw.y.to_bits() {
            return (uv, su, sv);
        }
        let (_, su, sv) = self.d1(uv);
        (uv, su, sv)
    }

    /// `uv` with each periodic parameter moved by whole periods to lie
    /// nearest `hint`, and `u` the hint's where the point is a pole.
    pub(crate) fn toward(&self, uv: Vector2, hint: Vector2, su: Vector3) -> Vector2 {
        let shift = |x: f64, h: f64, period: Option<f64>| match period {
            Some(t) => x + ((h - x) / t).round() * t,
            None => x,
        };
        // A small `su` alone is not a pole: just beside one, the hint's `u`
        // can be a whole tolerance away.
        let pole = || {
            self.eval(Vector2::new(hint.x, uv.y))
                .distance(&self.eval(uv))
                <= 1e-3 * tol::LINEAR
        };
        let u = if su.magnitude() <= tol::LINEAR && pole() {
            hint.x
        } else {
            shift(uv.x, hint.x, self.u_period())
        };
        Vector2::new(u, shift(uv.y, hint.y, self.v_period()))
    }

    /// The axis `u` is the angle about, as a point on it and its unit
    /// direction; none for a plane.
    pub(crate) fn angle_axis(&self) -> Option<(Point3, Vector3)> {
        match self {
            AnalyticSurface::Plane { .. } => None,
            _ => {
                let f = self.frame();
                Some((f.origin, f.z))
            }
        }
    }
}
