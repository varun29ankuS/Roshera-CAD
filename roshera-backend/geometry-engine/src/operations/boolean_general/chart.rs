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
//! - **Spheroid, lemon, apple:** the sphere's chart, the surface first taken
//!   onto the unit sphere along its meridians ([`onto_ball`]). A tip goes to a
//!   pole, and the curves leaving it keep their order about it.
//! - **Paraboloid, a hyperboloid's cup:** the projection along the axis, as a
//!   cone's; the vertex is the origin.
//! - **A hyperboloid's waist:** the annulus of a cylinder, by the height.
//! - **Torus:** `(u, v) ↦ ρ(u′)·(cos v, sin v)`, `u′ = (u − u_cut) mod 2π` and
//!   `ρ = ρ₀ + u′`: the torus less its meridian at `u_cut` becomes an
//!   annulus, seamless round the tube, so a seam along a parallel is a radial
//!   slit run both ways, as a cylinder's seam is. A meridian is a circle about
//!   the origin and a parallel a radial segment. The meridian at `u_cut` is
//!   the face's own seam where it has one (else it lies off the face): it has
//!   two images, the inner circle `ρ₀` and the outer `ρ₀ + 2π`, and a vertex
//!   on it is two nodes of the arrangement ([`super::planar`]). A torus is of
//!   genus one: no chart of a whole torus face is one-to-one onto a plane
//!   region without such a cut.
//! - **Helicoid:** `(u, v) ↦ (k·u, v)`, `k` a radius of the face, so that a
//!   step round it is as long as on the surface. The angle runs on from turn
//!   to turn, so the whole face has one image with no seam and no cut.
//!
//! A curved chart is mirrored where it is needed to keep the material on
//! the left of loops traced counter-clockwise seen from outside
//! ([`Chart::oriented`]). Each map is smooth and one-to-one on the face, so
//! the cyclic order of curves leaving a point, which the arrangement's turn
//! rule reads, is the order on the surface.

use super::meridian::Meridian;
use super::param::to_local;
use super::revolved;
use super::surface::{unit, Frame, ALL_TURNS};
use crate::math::{Point3, Vector2, Vector3};
use crate::primitives::helicoid::HelicoidForm;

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
        /// The closed surface that stands for the sphere, taken onto it
        /// along its meridians; `None` for the sphere itself.
        of: Option<(Frame, Meridian)>,
        mirror: bool,
    },
    /// An open turned meridian by its angle about the axis and, from the
    /// origin, its distance from the axis where it closes over a pole, or
    /// `rho0` and its height over `z0` where it does not.
    Open {
        frame: Frame,
        meridian: Meridian,
        z0: f64,
        rho0: f64,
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
    /// The annulus chart of the torus about `frame` (major radius `major`,
    /// minor `minor`), cut along its meridian at `u_cut`.
    Torus {
        frame: Frame,
        major: f64,
        minor: f64,
        u_cut: f64,
        mirror: bool,
    },
    /// The helicoid unrolled: `(k·u, v)`.
    Helicoid {
        form: HelicoidForm,
        k: f64,
        mirror: bool,
    },
}

/// `1 − cos θ` at or below which a direction is a sphere chart's own pole: `θ`
/// about 1.4e-7, a hundred times what rounding turns a direction by.
const AT_POLE: f64 = 1e-14;

/// The inner radius of a torus's annulus chart: its outer is a period more.
pub(crate) const TORUS_RHO0: f64 = std::f64::consts::TAU;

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
            of: None,
            mirror: false,
        }
    }

    /// The chart of the closed `meridian` turned about `frame`: the unit
    /// sphere's from direction `d`, the surface first taken onto it.
    pub(crate) fn closed(frame: Frame, meridian: Meridian, d: Vector3) -> Chart {
        Chart::sphere(frame.origin, 1.0, d).standing_for(frame, meridian)
    }

    /// The unit sphere's chart as that of the closed `meridian` turned about
    /// `frame`: [`onto_ball`] keeps the way round, so that it is still
    /// mirrored where it was.
    pub(crate) fn standing_for(self, frame: Frame, meridian: Meridian) -> Chart {
        match self {
            Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                mirror,
                ..
            } => Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                of: Some((frame, meridian)),
                mirror,
            },
            other => other,
        }
    }

    /// The chart of the open `meridian` turned about `frame`, for a face
    /// whose heights run from `z_lo` to `z_hi`.
    pub(crate) fn open(frame: Frame, meridian: Meridian, z_lo: f64, z_hi: f64) -> Chart {
        let rho0 = if meridian.poles().0.is_some() {
            0.0
        } else {
            (z_hi - z_lo).abs() + std::f64::consts::TAU * meridian.widest(z_lo, z_hi)
        };
        Chart::Open {
            frame,
            meridian,
            z0: z_lo,
            rho0,
            mirror: false,
        }
    }

    /// The point a sphere's chart is projected from, which has no image.
    pub(crate) fn pole(&self) -> Option<Point3> {
        match *self {
            Chart::Sphere { c, r, d, of, .. } => Some(match of {
                Some((frame, meridian)) => off_ball(&frame, &meridian, d),
                None => c + d * r,
            }),
            _ => None,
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

    /// The annulus chart of the torus about `frame`, cut along its meridian
    /// at `u_cut`.
    pub(crate) fn torus(frame: Frame, major: f64, minor: f64, u_cut: f64) -> Chart {
        Chart::Torus {
            frame,
            major,
            minor,
            u_cut,
            mirror: false,
        }
    }

    /// The chart of the helicoid `form` for a face about `k` from the axis.
    pub(crate) fn helicoid(form: HelicoidForm, k: f64) -> Chart {
        Chart::Helicoid {
            form,
            k,
            mirror: false,
        }
    }

    /// On a torus chart, `p`'s angles: `u′` from the cut in `[0, 2π)` and
    /// `v` round the tube; `None` on any other chart.
    pub(crate) fn torus_angles(&self, p: Point3) -> Option<(f64, f64)> {
        let Chart::Torus {
            frame,
            major,
            u_cut,
            ..
        } = *self
        else {
            return None;
        };
        let w = p - frame.origin;
        let (lx, ly, lz) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
        let u = ly.atan2(lx);
        let up = (u - u_cut).rem_euclid(std::f64::consts::TAU);
        let up = if up >= std::f64::consts::TAU { 0.0 } else { up };
        Some((up, lz.atan2(lx.hypot(ly) - major)))
    }

    /// On a torus chart, the image of the angles `(u′, v)` (`u′` not wrapped:
    /// a period past the cut is the outer image).
    pub(crate) fn torus_image(&self, up: f64, v: f64) -> Vector2 {
        let mirror = matches!(self, Chart::Torus { mirror: true, .. });
        let rho = TORUS_RHO0 + up;
        let (s, c) = v.sin_cos();
        let y = rho * s;
        Vector2::new(rho * c, if mirror { -y } else { y })
    }

    /// `p`'s image.
    pub(crate) fn map(&self, p: Point3) -> Vector2 {
        if let Some((up, v)) = self.torus_angles(p) {
            return self.torus_image(up, v);
        }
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
                of,
                mirror,
                ..
            } => {
                let w = match of {
                    Some((frame, meridian)) => onto_ball(&frame, &meridian, p),
                    None => unit(p - c).unwrap_or(-d),
                };
                let den = 1.0 - w.dot(&d);
                // The chart's own pole has no image: past every one there is.
                // Divided by a rounded nought its image came out at the
                // chart's middle wherever the pole lies square to `e1` and
                // `e2` to the last bit (operands placed on the axes), and the
                // pole read inside a cap about the opposite point.
                if den <= AT_POLE {
                    return Vector2::new(1.0 / AT_POLE, 0.0);
                }
                let y = w.dot(&e2) / den;
                Vector2::new(w.dot(&e1) / den, if mirror { -y } else { y })
            }
            Chart::Cone { frame, mirror, .. } => {
                let w = p - frame.origin;
                let y = w.dot(&frame.y);
                Vector2::new(w.dot(&frame.x), if mirror { -y } else { y })
            }
            Chart::Open {
                frame,
                meridian,
                z0,
                rho0,
                mirror,
            } => {
                let l = to_local(&frame, p);
                let len = l.x.hypot(l.y);
                let grow = if meridian.poles().0.is_some() {
                    1.0
                } else {
                    (rho0 + l.z - z0) / len
                };
                let y = l.y * grow;
                Vector2::new(l.x * grow, if mirror { -y } else { y })
            }
            Chart::Helicoid { form, k, mirror } => {
                let (u, v) = form.nearest(p, ALL_TURNS.0, ALL_TURNS.1);
                Vector2::new(k * u, if mirror { -v } else { v })
            }
            // Read by `torus_angles` above.
            Chart::Torus { .. } => Vector2::new(0.0, 0.0),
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
                of,
                mirror,
            } => {
                let y = if mirror { -q.y } else { q.y };
                let s = q.x * q.x + y * y;
                let w = (e1 * (2.0 * q.x) + e2 * (2.0 * y) + d * (s - 1.0)) * (1.0 / (s + 1.0));
                match of {
                    Some((frame, meridian)) => off_ball(&frame, &meridian, w),
                    None => c + w * r,
                }
            }
            Chart::Open {
                frame,
                meridian,
                z0,
                rho0,
                mirror,
            } => {
                let y = if mirror { -q.y } else { q.y };
                let rho = q.x.hypot(y);
                let e = if rho > 0.0 {
                    frame.x * (q.x / rho) + frame.y * (y / rho)
                } else {
                    frame.x
                };
                let v = if meridian.poles().0.is_some() {
                    meridian.at_radius(rho)
                } else {
                    meridian.at_height(rho - rho0 + z0)
                };
                revolved::point(&frame, &meridian, e, v)
            }
            Chart::Cone { frame, tan, mirror } => {
                let y = if mirror { -q.y } else { q.y };
                let h = q.x.hypot(y) / tan;
                frame.origin + frame.x * q.x + frame.y * y + frame.z * h
            }
            Chart::Torus {
                frame,
                major,
                minor,
                u_cut,
                mirror,
            } => {
                let y = if mirror { -q.y } else { q.y };
                let u = u_cut + q.x.hypot(y) - TORUS_RHO0;
                let v = y.atan2(q.x);
                let (su, cu) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let e = frame.x * cu + frame.y * su;
                frame.origin + e * (major + minor * cv) + frame.z * (minor * sv)
            }
            Chart::Helicoid { form, k, mirror } => {
                form.point(q.x / k, if mirror { -q.y } else { q.y })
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
                of,
                mirror,
            } => Chart::Sphere {
                c,
                r,
                d,
                e1,
                e2,
                of,
                mirror: !mirror,
            },
            Chart::Open {
                frame,
                meridian,
                z0,
                rho0,
                mirror,
            } => Chart::Open {
                frame,
                meridian,
                z0,
                rho0,
                mirror: !mirror,
            },
            Chart::Cone { frame, tan, mirror } => Chart::Cone {
                frame,
                tan,
                mirror: !mirror,
            },
            Chart::Torus {
                frame,
                major,
                minor,
                u_cut,
                mirror,
            } => Chart::Torus {
                frame,
                major,
                minor,
                u_cut,
                mirror: !mirror,
            },
            Chart::Helicoid { form, k, mirror } => Chart::Helicoid {
                form,
                k,
                mirror: !mirror,
            },
        }
    }

    /// The chart, mirrored where needed so that a small loop traced
    /// counter-clockwise in it runs counter-clockwise about `outward` at
    /// the surface point `p`; `step` is a length small beside the surface's
    /// radius and large beside rounding. The chart's rates are taken across
    /// `p`, not from it: ahead of `p` the image of a circle bends by the
    /// chart's radius times the angle squared, and on a needle thousands of
    /// times as long as it is thick that was more than the step along it, so
    /// the needle's wall was read inside out.
    pub(crate) fn oriented(self, p: Point3, outward: Vector3, step: f64) -> Chart {
        let Some(n) = unit(outward) else {
            return self;
        };
        let Some(t1) = unit(n.perpendicular()) else {
            return self;
        };
        let t2 = n.cross(&t1);
        let rate = |t: Vector3| self.map(p + t * step) - self.map(p - t * step);
        let (a, b) = (rate(t1), rate(t2));
        if a.perp_dot(&b) < 0.0 {
            self.mirrored()
        } else {
            self
        }
    }
}

/// How far the latitude on the sphere runs for each step along the closed
/// `meridian`: its ends go to the poles.
pub(crate) fn latitude(meridian: &Meridian) -> f64 {
    meridian
        .poles()
        .1
        .map_or(1.0, |top| std::f64::consts::FRAC_PI_2 / top)
}

/// The unit vector a point of the closed `meridian` turned about `frame` is
/// taken to: its own angle about the axis, and the latitude as far from the
/// equator as it is along its meridian. A spheroid is stretched onto it.
pub(crate) fn onto_ball(frame: &Frame, meridian: &Meridian, p: Point3) -> Vector3 {
    let l = to_local(frame, p);
    let (x, y, z) = match *meridian {
        Meridian::Ellipse { a, b } => (l.x / a, l.y / a, l.z / b),
        _ => {
            let rho = l.x.hypot(l.y);
            let (s, c) = (meridian.nearest(rho, l.z) * latitude(meridian)).sin_cos();
            let c = if rho > 0.0 { c / rho } else { 0.0 };
            (l.x * c, l.y * c, s)
        }
    };
    unit(frame.x * x + frame.y * y + frame.z * z).unwrap_or(frame.z)
}

/// The point [`onto_ball`] takes to the unit vector `w`.
pub(crate) fn off_ball(frame: &Frame, meridian: &Meridian, w: Vector3) -> Point3 {
    let (x, y, z) = (w.dot(&frame.x), w.dot(&frame.y), w.dot(&frame.z));
    let c = x.hypot(y);
    let e = if c > 0.0 {
        frame.x * (x / c) + frame.y * (y / c)
    } else {
        frame.x
    };
    revolved::point(frame, meridian, e, z.atan2(c) / latitude(meridian))
}
