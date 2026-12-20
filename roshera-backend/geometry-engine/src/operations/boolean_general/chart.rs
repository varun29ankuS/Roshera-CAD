//! A face's chart: a one-to-one map of its surface into a plane, where the
//! face's arrangement is traced, its regions' interior points are found and
//! its loops keep the material on their left seen from outside.
//!
//! - **Plane:** the frame's coordinates, `e1 × e2` the outward normal (as
//!   phase P3c traced planar faces).
//! - **Cylinder:** `(u, v) ↦ ρ (cos u, sin u)` with `ρ = ρ₀ + v − v₀`: the
//!   cylinder becomes an annulus, with no seam. The kernel's seam edge is a
//!   slit whose two sides the face's loop runs, and a circle round the axis
//!   is a circle about the origin.
//! - **Sphere:** stereographic projection from a pole the caller chooses
//!   clear of everything on the face: no seam and no pole. The region that
//!   holds the projection's pole is the chart's unbounded one.
//! - **Cone:** the projection along the axis onto the plane through the
//!   apex square to it, `p ↦ ((p − apex)·x, (p − apex)·y)`: one-to-one on
//!   the kernel's one nappe, with no seam. The apex is the origin and the
//!   rulings are the rays from it, in their order about the axis, so curves
//!   through the apex leave it in the chart as they leave it on the surface.
//!   A frustum's seam edge is a radial slit, as a cylinder's is.
//!
//! A curved chart is mirrored where it is needed to keep the material on
//! the left of loops traced counter-clockwise seen from outside
//! ([`Chart::oriented`]). Each map is smooth and one-to-one on the face, so
//! the cyclic order of curves leaving a point, which the arrangement's turn
//! rule reads, is the order on the surface.

use super::surface::{unit, Frame};
use crate::math::{Point3, Vector2, Vector3};

/// A face's chart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Chart {
    /// `((p − origin)·e1, (p − origin)·e2)`.
    Plane {
        origin: Point3,
        e1: Vector3,
        e2: Vector3,
    },
    /// The annulus chart of a cylinder of radius `r` about `frame`.
    Cylinder {
        frame: Frame,
        r: f64,
        v0: f64,
        rho0: f64,
        mirror: bool,
    },
    /// Stereographic projection of the sphere of radius `r` about `c` from
    /// its point in direction `d`, onto the plane through `c` square to `d`
    /// with axes `e1`, `e2`.
    Sphere {
        c: Point3,
        r: f64,
        d: Vector3,
        e1: Vector3,
        e2: Vector3,
        mirror: bool,
    },
    /// The projection along the axis of the cone whose apex and axis are
    /// `frame`'s origin and `z`, opening at the half angle whose tangent is
    /// `tan`.
    Cone {
        frame: Frame,
        tan: f64,
        mirror: bool,
    },
}

impl Chart {
    /// The annulus chart of the cylinder about `frame` of radius `r`, for a
    /// face whose heights run from `v_lo` to `v_hi`: every height down to
    /// a full extent and a circumference below `v_lo` keeps `ρ > 0`.
    pub(crate) fn cylinder(frame: Frame, r: f64, v_lo: f64, v_hi: f64) -> Chart {
        Chart::Cylinder {
            frame,
            r,
            v0: v_lo,
            rho0: (v_hi - v_lo).abs() + std::f64::consts::TAU * r,
            mirror: false,
        }
    }

    /// The stereographic chart of the sphere about `c` of radius `r` from
    /// its point in direction `d` (a unit vector).
    pub(crate) fn sphere(c: Point3, r: f64, d: Vector3) -> Chart {
        let e1 = unit(d.perpendicular()).unwrap_or(Vector3::X);
        let e2 = d.cross(&e1);
        Chart::Sphere {
            c,
            r,
            d,
            e1,
            e2,
            mirror: false,
        }
    }

    /// The axial chart of the cone with apex and axis `frame` and half angle
    /// `half_angle` in `(0, π/2)`.
    pub(crate) fn cone(frame: Frame, half_angle: f64) -> Chart {
        Chart::Cone {
            frame,
            tan: half_angle.tan(),
            mirror: false,
        }
    }

    /// `p`'s image.
    pub(crate) fn map(&self, p: Point3) -> Vector2 {
        match *self {
            Chart::Plane { origin, e1, e2 } => {
                let d = p - origin;
                Vector2::new(d.dot(&e1), d.dot(&e2))
            }
            Chart::Cylinder {
                frame,
                v0,
                rho0,
                mirror,
                ..
            } => {
                let w = p - frame.origin;
                let (lx, ly, v) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
                let len = lx.hypot(ly);
                let rho = rho0 + v - v0;
                let (cx, cy) = if len > 0.0 {
                    (lx / len, ly / len)
                } else {
                    (1.0, 0.0)
                };
                let y = rho * cy;
                Vector2::new(rho * cx, if mirror { -y } else { y })
            }
            Chart::Sphere {
                c,
                d,
                e1,
                e2,
                mirror,
                ..
            } => {
                let w = unit(p - c).unwrap_or(-d);
                let den = 1.0 - w.dot(&d);
                let y = w.dot(&e2) / den;
                Vector2::new(w.dot(&e1) / den, if mirror { -y } else { y })
            }
            Chart::Cone { frame, mirror, .. } => {
                let w = p - frame.origin;
                let y = w.dot(&frame.y);
                Vector2::new(w.dot(&frame.x), if mirror { -y } else { y })
            }
        }
    }

    /// The surface's point whose image is `q`.
    pub(crate) fn inverse(&self, q: Vector2) -> Point3 {
        match *self {
            Chart::Plane { origin, e1, e2 } => origin + e1 * q.x + e2 * q.y,
            Chart::Cylinder {
                frame,
                r,
                v0,
                rho0,
                mirror,
            } => {
                let y = if mirror { -q.y } else { q.y };
                let rho = q.x.hypot(y);
                let (cx, cy) = if rho > 0.0 {
                    (q.x / rho, y / rho)
                } else {
                    (1.0, 0.0)
                };
                let v = rho - rho0 + v0;
                frame.origin + frame.z * v + (frame.x * cx + frame.y * cy) * r
            }
            Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                mirror,
            } => {
                let y = if mirror { -q.y } else { q.y };
                let s = q.x * q.x + y * y;
                let w = (e1 * (2.0 * q.x) + e2 * (2.0 * y) + d * (s - 1.0)) * (1.0 / (s + 1.0));
                c + w * r
            }
            Chart::Cone { frame, tan, mirror } => {
                let y = if mirror { -q.y } else { q.y };
                let h = q.x.hypot(y) / tan;
                frame.origin + frame.x * q.x + frame.y * y + frame.z * h
            }
        }
    }

    /// The chart seen from the other side: loops traced counter-clockwise
    /// in it run the other way round on the surface.
    pub(crate) fn mirrored(self) -> Chart {
        match self {
            Chart::Plane { origin, e1, e2 } => Chart::Plane {
                origin,
                e1,
                e2: -e2,
            },
            Chart::Cylinder {
                frame,
                r,
                v0,
                rho0,
                mirror,
            } => Chart::Cylinder {
                frame,
                r,
                v0,
                rho0,
                mirror: !mirror,
            },
            Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                mirror,
            } => Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                mirror: !mirror,
            },
            Chart::Cone { frame, tan, mirror } => Chart::Cone {
                frame,
                tan,
                mirror: !mirror,
            },
        }
    }

    /// The chart, mirrored where needed so that a small loop traced
    /// counter-clockwise in it runs counter-clockwise about `outward` at
    /// the surface point `p`; `step` is a length small beside the surface's
    /// curvature and large beside rounding.
    pub(crate) fn oriented(self, p: Point3, outward: Vector3, step: f64) -> Chart {
        let Some(n) = unit(outward) else {
            return self;
        };
        let Some(t1) = unit(n.perpendicular()) else {
            return self;
        };
        let t2 = n.cross(&t1);
        let q0 = self.map(p);
        let a = self.map(p + t1 * step) - q0;
        let b = self.map(p + t2 * step) - q0;
        if a.perp_dot(&b) < 0.0 {
            self.mirrored()
        } else {
            self
        }
    }
}
