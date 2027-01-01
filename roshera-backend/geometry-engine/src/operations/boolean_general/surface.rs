//! The analytic surfaces the general boolean intersects: the plane, the
//! cylinder, the cone, the sphere, the torus, and the quadrics and spindle
//! tori a [`Meridian`] turns into ([`super::revolved`]). Each is read once
//! out of the kernel's own surface types into a frame and its sizes, with
//! closed-form distance, foot point and normal.
//!
//! The frame convention follows springrep's `geom/surface.rs` (MIT OR
//! Apache-2.0, Copyright (c) 2026 Springcraft, Inc.), so the ported
//! intersection code reads as the original does; the distances are written
//! for the kernel's point sets. A cone here is the kernel's: one nappe, the
//! rays from the apex along `+axis` at the half angle.

use super::error::GeneralSsiError;
use super::meridian::Meridian;
use super::revolved;
use crate::math::{Point3, Vector3};
use crate::primitives::helicoid::{Helicoid, HelicoidForm};
use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Surface, Torus};

/// A right-handed orthonormal frame.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    /// The frame's origin.
    pub origin: Point3,
    /// First axis.
    pub x: Vector3,
    /// Second axis, `z × x`.
    pub y: Vector3,
    /// Third axis: a plane's normal, or a surface of revolution's axis.
    pub z: Vector3,
}

/// `v` scaled to unit length; `None` for a zero or non-finite vector.
pub(crate) fn unit(v: Vector3) -> Option<Vector3> {
    let n = v.magnitude();
    (n.is_finite() && n > 1e-300).then(|| v * (1.0 / n))
}

/// A unit vector square to the unit `z`.
pub(crate) fn any_perpendicular(z: Vector3) -> Vector3 {
    z.perpendicular()
}

impl Frame {
    /// The frame at `origin` whose `z` is the unit of `z` and whose `x` is
    /// the part of `x_hint` square to it, or any square direction where
    /// `x_hint` has none.
    pub fn new(origin: Point3, z: Vector3, x_hint: Vector3) -> Option<Frame> {
        // Of the hint's length: less than this square to `z` is only rounding.
        const NOTHING: f64 = 1e-12;
        let z = unit(z)?;
        let square = |v: Vector3| unit(v - z * v.dot(&z));
        let hint = unit(x_hint).unwrap_or(z);
        let left = (hint - z * hint.dot(&z)).magnitude();
        let x = if left <= NOTHING {
            unit(any_perpendicular(z))?
        } else if left < 0.5 {
            // Most of it is taken away, and what rounding leaves along `z` counts.
            square(square(x_hint)?)?
        } else {
            square(x_hint)?
        };
        Some(Frame {
            origin,
            x,
            y: z.cross(&x),
            z,
        })
    }

    /// The frame at `origin` about `z`, its `x` any square direction.
    pub fn from_axis(origin: Point3, z: Vector3) -> Option<Frame> {
        let zu = unit(z)?;
        Frame::new(origin, zu, any_perpendicular(zu))
    }
}

/// A plane, cylinder, cone, sphere or torus, or a turned conic or spindle,
/// unbounded.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum AnalyticSurface {
    /// The plane through `frame.origin` square to `frame.z`.
    Plane {
        /// Origin and normal.
        frame: Frame,
    },
    /// The cylinder of `radius` about the line through `frame.origin` along
    /// `frame.z`.
    Cylinder {
        /// Axis frame.
        frame: Frame,
        /// Radius, positive.
        radius: f64,
    },
    /// The cone whose apex is `frame.origin`, opening along `+frame.z` at
    /// `half_angle` in `(0, π/2)`: one nappe, as the kernel's cone is.
    Cone {
        /// Apex and axis.
        frame: Frame,
        /// Half angle in radians.
        half_angle: f64,
    },
    /// The sphere of `radius` about `frame.origin`.
    Sphere {
        /// Centre (the axes only orient parameters).
        frame: Frame,
        /// Radius, positive.
        radius: f64,
    },
    /// The torus about the axis through `frame.origin` along `frame.z`, its
    /// tube of radius `minor` about the circle of radius `major`.
    Torus {
        /// Centre and axis.
        frame: Frame,
        /// Radius of the tube's centre circle, positive.
        major: f64,
        /// Radius of the tube, positive.
        minor: f64,
    },
    /// The meridian turned about the axis through `frame.origin` along
    /// `frame.z`: a spheroid, a paraboloid or a hyperboloid, or a lemon or an
    /// apple.
    Revolved {
        /// Centre (a paraboloid's vertex) and axis.
        frame: Frame,
        /// What is turned.
        meridian: Meridian,
    },
    /// The flank of a thread: `o + v·e(u) + (slope·v + rise·u)·z`, a line
    /// turned about the axis through `frame.origin` along `frame.z` and raised
    /// along it, `u` the angle from `frame.x` over any number of turns.
    Helicoid {
        /// Axis, and where `u` is measured from.
        frame: Frame,
        /// Height gained for each unit away from the axis.
        slope: f64,
        /// Height gained for each radian about it, not zero.
        rise: f64,
    },
}

/// The helicoid as the kernel's own surface has it.
#[inline]
pub(crate) fn helicoid_form(frame: &Frame, slope: f64, rise: f64) -> HelicoidForm {
    HelicoidForm {
        origin: frame.origin,
        x: frame.x,
        z: frame.z,
        slope,
        rise,
    }
}

/// Everywhere: a helicoid's nearest point is sought over all its turns, on
/// its own side of the axis.
pub(crate) const ALL_TURNS: ((f64, f64), (f64, f64)) =
    ((f64::NEG_INFINITY, f64::INFINITY), (0.0, f64::INFINITY));

fn positive(x: f64, what: &'static str) -> Result<f64, GeneralSsiError> {
    if x.is_finite() && x > 0.0 {
        Ok(x)
    } else {
        Err(GeneralSsiError::DegenerateSurface(what))
    }
}

fn finite(p: Point3, what: &'static str) -> Result<Point3, GeneralSsiError> {
    if p.is_finite() {
        Ok(p)
    } else {
        Err(GeneralSsiError::DegenerateSurface(what))
    }
}

impl AnalyticSurface {
    /// The plane through `origin` square to `normal`.
    pub fn plane(origin: Point3, normal: Vector3) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(origin, "plane origin")?, normal)
            .ok_or(GeneralSsiError::DegenerateSurface("plane normal"))?;
        Ok(AnalyticSurface::Plane { frame })
    }

    /// The cylinder of `radius` about the line through `origin` along `axis`.
    pub fn cylinder(origin: Point3, axis: Vector3, radius: f64) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(origin, "cylinder origin")?, axis)
            .ok_or(GeneralSsiError::DegenerateSurface("cylinder axis"))?;
        Ok(AnalyticSurface::Cylinder {
            frame,
            radius: positive(radius, "cylinder radius")?,
        })
    }

    /// The cone with its apex at `apex`, opening along `axis` at `half_angle`.
    pub fn cone(apex: Point3, axis: Vector3, half_angle: f64) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(apex, "cone apex")?, axis)
            .ok_or(GeneralSsiError::DegenerateSurface("cone axis"))?;
        if !(half_angle.is_finite() && half_angle > 0.0 && half_angle < std::f64::consts::FRAC_PI_2)
        {
            return Err(GeneralSsiError::DegenerateSurface("cone half angle"));
        }
        Ok(AnalyticSurface::Cone { frame, half_angle })
    }

    /// The sphere of `radius` about `centre`.
    pub fn sphere(centre: Point3, radius: f64) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(centre, "sphere centre")?, Vector3::Z)
            .ok_or(GeneralSsiError::DegenerateSurface("sphere frame"))?;
        Ok(AnalyticSurface::Sphere {
            frame,
            radius: positive(radius, "sphere radius")?,
        })
    }

    /// The torus about the line through `centre` along `axis`.
    pub fn torus(
        centre: Point3,
        axis: Vector3,
        major: f64,
        minor: f64,
    ) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(centre, "torus centre")?, axis)
            .ok_or(GeneralSsiError::DegenerateSurface("torus axis"))?;
        Ok(AnalyticSurface::Torus {
            frame,
            major: positive(major, "torus major radius")?,
            minor: positive(minor, "torus minor radius")?,
        })
    }

    /// The meridian turned about the line through `origin` along `axis`.
    pub fn revolved(
        origin: Point3,
        axis: Vector3,
        meridian: Meridian,
    ) -> Result<Self, GeneralSsiError> {
        let frame = Frame::from_axis(finite(origin, "centre")?, axis)
            .ok_or(GeneralSsiError::DegenerateSurface("axis of revolution"))?;
        let sound = match meridian {
            Meridian::Ellipse { a, b } | Meridian::Cup { a, b } | Meridian::Waist { a, b } => {
                positive(a, "half axis")?;
                positive(b, "half axis")?;
                true
            }
            Meridian::Parabola { k } => positive(k, "paraboloid's rise").is_ok(),
            Meridian::Spindle { major, minor } => minor.is_finite() && major.abs() < minor,
        };
        if !sound {
            return Err(GeneralSsiError::DegenerateSurface("meridian"));
        }
        Ok(AnalyticSurface::Revolved { frame, meridian })
    }

    /// Whether the surface closes on itself: its whole bounds a solid.
    pub(crate) fn is_closed(&self) -> bool {
        match self {
            AnalyticSurface::Sphere { .. } | AnalyticSurface::Torus { .. } => true,
            AnalyticSurface::Revolved { meridian, .. } => meridian.closed(),
            _ => false,
        }
    }

    /// The analytic surface a kernel surface is, read through its concrete
    /// type. Any other surface is refused.
    pub fn from_surface(s: &dyn Surface) -> Result<Self, GeneralSsiError> {
        let any = s.as_any();
        if let Some(p) = any.downcast_ref::<Plane>() {
            let frame = Frame::new(p.origin, p.normal, p.u_dir)
                .ok_or(GeneralSsiError::DegenerateSurface("plane normal"))?;
            return Ok(AnalyticSurface::Plane { frame });
        }
        if let Some(c) = any.downcast_ref::<Cylinder>() {
            let frame = Frame::new(c.origin, c.axis, c.ref_dir)
                .ok_or(GeneralSsiError::DegenerateSurface("cylinder axis"))?;
            return Ok(AnalyticSurface::Cylinder {
                frame,
                radius: positive(c.radius, "cylinder radius")?,
            });
        }
        if let Some(c) = any.downcast_ref::<Cone>() {
            let frame = Frame::new(c.apex, c.axis, c.ref_dir)
                .ok_or(GeneralSsiError::DegenerateSurface("cone axis"))?;
            let s = AnalyticSurface::cone(c.apex, c.axis, c.half_angle)?;
            return Ok(match s {
                AnalyticSurface::Cone { half_angle, .. } => {
                    AnalyticSurface::Cone { frame, half_angle }
                }
                other => other,
            });
        }
        if let Some(sp) = any.downcast_ref::<Sphere>() {
            // Its own axis: the seam of a zone turned about it is a meridian of it.
            let frame = Frame::new(sp.center, sp.north_dir, sp.ref_dir)
                .ok_or(GeneralSsiError::DegenerateSurface("sphere frame"))?;
            return Ok(AnalyticSurface::Sphere {
                frame,
                radius: positive(sp.radius, "sphere radius")?,
            });
        }
        if let Some(t) = any.downcast_ref::<Torus>() {
            let frame = Frame::new(t.center, t.axis, t.ref_dir)
                .ok_or(GeneralSsiError::DegenerateSurface("torus axis"))?;
            return Ok(AnalyticSurface::Torus {
                frame,
                major: positive(t.major_radius, "torus major radius")?,
                minor: positive(t.minor_radius, "torus minor radius")?,
            });
        }
        if let Some(h) = any.downcast_ref::<Helicoid>() {
            let frame = Frame::new(h.form.origin, h.form.z, h.form.x)
                .ok_or(GeneralSsiError::DegenerateSurface("helicoid axis"))?;
            return Ok(AnalyticSurface::Helicoid {
                frame,
                slope: h.form.slope,
                rise: h.form.rise,
            });
        }
        Err(GeneralSsiError::UnsupportedSurface(s.type_name()))
    }

    /// The surface's frame.
    pub fn frame(&self) -> &Frame {
        match self {
            AnalyticSurface::Plane { frame }
            | AnalyticSurface::Cylinder { frame, .. }
            | AnalyticSurface::Cone { frame, .. }
            | AnalyticSurface::Sphere { frame, .. }
            | AnalyticSurface::Torus { frame, .. }
            | AnalyticSurface::Revolved { frame, .. }
            | AnalyticSurface::Helicoid { frame, .. } => frame,
        }
    }

    /// A short name of the surface's kind.
    pub fn kind(&self) -> &'static str {
        match self {
            AnalyticSurface::Plane { .. } => "plane",
            AnalyticSurface::Cylinder { .. } => "cylinder",
            AnalyticSurface::Cone { .. } => "cone",
            AnalyticSurface::Sphere { .. } => "sphere",
            AnalyticSurface::Torus { .. } => "torus",
            AnalyticSurface::Revolved { meridian, .. } => revolved::kind(meridian),
            AnalyticSurface::Helicoid { .. } => "helicoid",
        }
    }

    /// The distance from `p` to the nearest point of the surface, in closed
    /// form.
    pub fn distance(&self, p: Point3) -> f64 {
        match *self {
            AnalyticSurface::Plane { frame } => (p - frame.origin).dot(&frame.z).abs(),
            AnalyticSurface::Cylinder { frame, radius } => {
                let w = p - frame.origin;
                ((w - frame.z * w.dot(&frame.z)).magnitude() - radius).abs()
            }
            AnalyticSurface::Sphere { frame, radius } => {
                ((p - frame.origin).magnitude() - radius).abs()
            }
            AnalyticSurface::Cone { frame, half_angle } => {
                let w = p - frame.origin;
                let h = w.dot(&frame.z);
                let rho = (w - frame.z * h).magnitude();
                let (sa, ca) = half_angle.sin_cos();
                if rho * sa + h * ca < 0.0 {
                    w.magnitude()
                } else {
                    (rho * ca - h * sa).abs()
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
                ((rho - major).hypot(z) - minor).abs()
            }
            AnalyticSurface::Revolved { frame, meridian } => {
                revolved::signed_distance(&frame, &meridian, p).abs()
            }
            AnalyticSurface::Helicoid { .. } => self.foot(p).distance(&p),
        }
    }

    /// The point of the surface nearest `p` (one of them, where several are).
    pub fn foot(&self, p: Point3) -> Point3 {
        match *self {
            AnalyticSurface::Plane { frame } => p - frame.z * (p - frame.origin).dot(&frame.z),
            AnalyticSurface::Cylinder { frame, radius } => {
                let w = p - frame.origin;
                let h = w.dot(&frame.z);
                let e = unit(w - frame.z * h).unwrap_or(frame.x);
                frame.origin + frame.z * h + e * radius
            }
            AnalyticSurface::Sphere { frame, radius } => {
                frame.origin + unit(p - frame.origin).unwrap_or(frame.z) * radius
            }
            AnalyticSurface::Cone { frame, half_angle } => {
                let w = p - frame.origin;
                let h = w.dot(&frame.z);
                let radial = w - frame.z * h;
                let rho = radial.magnitude();
                let (sa, ca) = half_angle.sin_cos();
                let t = rho * sa + h * ca;
                if t <= 0.0 {
                    return frame.origin;
                }
                let e = unit(radial).unwrap_or(frame.x);
                frame.origin + (e * sa + frame.z * ca) * t
            }
            AnalyticSurface::Torus {
                frame,
                major,
                minor,
            } => {
                let w = p - frame.origin;
                let z = w.dot(&frame.z);
                let e = unit(w - frame.z * z).unwrap_or(frame.x);
                let spine = frame.origin + e * major;
                spine + unit(p - spine).unwrap_or(frame.z) * minor
            }
            AnalyticSurface::Revolved { frame, meridian } => revolved::foot(&frame, &meridian, p),
            AnalyticSurface::Helicoid { frame, slope, rise } => {
                let form = helicoid_form(&frame, slope, rise);
                let (u, v) = form.nearest(p, ALL_TURNS.0, ALL_TURNS.1);
                form.point(u, v)
            }
        }
    }

    /// The unit normal at the surface's point nearest `p`; `None` at a cone's
    /// apex, a spindle's tip or a torus's pinch, where the surface has no one normal.
    pub fn normal_near(&self, p: Point3) -> Option<Vector3> {
        match *self {
            AnalyticSurface::Plane { frame } => Some(frame.z),
            AnalyticSurface::Cylinder { frame, .. } => {
                let w = p - frame.origin;
                unit(w - frame.z * w.dot(&frame.z))
            }
            AnalyticSurface::Sphere { frame, .. } => unit(p - frame.origin),
            AnalyticSurface::Cone { frame, half_angle } => {
                let w = p - frame.origin;
                let h = w.dot(&frame.z);
                let e = unit(w - frame.z * h)?;
                let (sa, ca) = half_angle.sin_cos();
                if (w - frame.z * h).magnitude() * sa + h * ca <= 0.0 {
                    return None;
                }
                Some(e * ca - frame.z * sa)
            }
            AnalyticSurface::Torus { frame, major, .. } => {
                let w = p - frame.origin;
                let z = w.dot(&frame.z);
                let e = unit(w - frame.z * z).unwrap_or(frame.x);
                unit(p - (frame.origin + e * major))
            }
            AnalyticSurface::Revolved { frame, meridian } => {
                revolved::normal_near(&frame, &meridian, p)
            }
            AnalyticSurface::Helicoid { frame, slope, rise } => {
                let form = helicoid_form(&frame, slope, rise);
                let (u, v) = form.nearest(p, ALL_TURNS.0, ALL_TURNS.1);
                Some(form.normal(u, v))
            }
        }
    }
}
