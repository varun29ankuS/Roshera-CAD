//! The analytic surface a blend, a ruled strip or a revolved profile exactly
//! is. The kernel's fillets, chamfers, extrusions and part turns write their
//! faces as surfaces of their own kinds: a rolled edge is a cylinder or a
//! torus, a strip between two straight rails a plane, one between two coaxial
//! circles a cylinder, a cone or a flat ring, a conic turned about its axis a
//! quadric ([`turned_conic`]). Other systems write flats and extruded arcs as
//! splines ([`spline_form`]).
//!
//! The surface is guessed from the curves it was built on and then measured
//! against the face's own surface over its whole window: nothing is taken for
//! an analytic surface unless it lies on it.

use super::edge_curve::{EdgeCurve, Form};
use super::error::GeneralSsiError;
use super::spline_form::spline_form;
use super::surface::{unit, AnalyticSurface};
use super::turned_conic;
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::curve::Curve;
use crate::primitives::fillet_surfaces::{CylindricalFillet, ToroidalFillet};
use crate::primitives::surface::{
    Cone, Cylinder, GeneralNurbsSurface, Plane, RuledSurface, Sphere, Surface, SurfaceOfRevolution,
    Torus,
};

/// How far a surface may lie off the one it is read as, mm: far inside the
/// boolean's own tolerance, above the rounding of a part a metre across.
const EXACT: f64 = 1e-9;

/// Steps each way over a surface's window at which it is measured.
const STEPS: usize = 8;

/// The analytic surface the kernel surface `s` is: read from its own type, or
/// recognised.
pub(crate) fn recognise(s: &dyn Surface) -> Result<AnalyticSurface, GeneralSsiError> {
    AnalyticSurface::from_surface(s)
        .or_else(|refusal| guess(s).filter(|g| lies_on(s, g)).ok_or(refusal))
}

/// Whether `s` lies on `on` all over its window.
fn lies_on(s: &dyn Surface, on: &AnalyticSurface) -> bool {
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    if ![u0, u1, v0, v1].iter().all(|x| x.is_finite()) {
        return false;
    }
    let at = |lo: f64, hi: f64, k: usize| lo + (hi - lo) * k as f64 / STEPS as f64;
    (0..=STEPS).all(|i| {
        (0..=STEPS).all(|j| {
            s.point_at(at(u0, u1, i), at(v0, v1, j))
                .is_ok_and(|p| on.distance(p) <= EXACT * (1.0 + p.magnitude() * 1e-3))
        })
    })
}

fn guess(s: &dyn Surface) -> Option<AnalyticSurface> {
    let any = s.as_any();
    if let Some(f) = any.downcast_ref::<CylindricalFillet>() {
        let (at, along) = line(f.spine.as_ref())?;
        return AnalyticSurface::cylinder(at, along, f.radius).ok();
    }
    if let Some(f) = any.downcast_ref::<ToroidalFillet>() {
        let c = circle(f.center_curve.as_ref())?;
        return AnalyticSurface::torus(c.centre, c.axis, c.radius, f.minor_radius).ok();
    }
    if let Some(r) = any.downcast_ref::<RuledSurface>() {
        return ruled(r.curve1.as_ref(), r.curve2.as_ref());
    }
    if let Some(r) = any.downcast_ref::<SurfaceOfRevolution>() {
        return revolved(
            r.axis_origin,
            unit(r.axis_direction)?,
            r.profile_curve.as_ref(),
        );
    }
    if let Some(n) = any.downcast_ref::<GeneralNurbsSurface>() {
        return spline_form(&n.nurbs, EXACT);
    }
    None
}

struct Round {
    centre: Point3,
    axis: Vector3,
    radius: f64,
}

fn line(c: &dyn Curve) -> Option<(Point3, Vector3)> {
    match EdgeCurve::read(c).ok()?.form {
        Form::Line { o, d } => Some((o, unit(d)?)),
        _ => None,
    }
}

fn circle(c: &dyn Curve) -> Option<Round> {
    match EdgeCurve::read(c).ok()?.form {
        Form::Trig(t) => Some(Round {
            centre: t.c,
            axis: unit(t.u.cross(&t.v))?,
            radius: t.u.magnitude(),
        }),
        _ => None,
    }
}

/// The strip between two rails.
fn ruled(a: &dyn Curve, b: &dyn Curve) -> Option<AnalyticSurface> {
    if let (Some((p, d)), Some((q, _))) = (line(a), line(b)) {
        // Of the ways from one rail to the other's ends, the longer one off it.
        let off = |x: Point3| (x - p) - d * (x - p).dot(&d);
        let far = b.point_at(b.parameter_range().end).ok()?;
        let across = if off(q).magnitude() >= off(far).magnitude() {
            off(q)
        } else {
            off(far)
        };
        return AnalyticSurface::plane(p, d.cross(&unit(across)?)).ok();
    }
    let (a, b) = (circle(a)?, circle(b)?);
    let between = b.centre - a.centre;
    let Some(axis) = unit(between).filter(|_| between.magnitude() > EXACT) else {
        return AnalyticSurface::plane(a.centre, a.axis).ok();
    };
    side(
        a.centre,
        axis,
        (a.radius, 0.0),
        (b.radius, between.magnitude()),
    )
}

/// The surface of the profile turned about the axis.
fn revolved(origin: Point3, axis: Vector3, profile: &dyn Curve) -> Option<AnalyticSurface> {
    let split = |p: Point3| {
        let w = p - origin;
        let h = w.dot(&axis);
        ((w - axis * h).magnitude(), h)
    };
    if line(profile).is_some() {
        let r = profile.parameter_range();
        let ends = (
            profile.point_at(r.start).ok()?,
            profile.point_at(r.end).ok()?,
        );
        return side(origin, axis, split(ends.0), split(ends.1));
    }
    turned_conic::turned(origin, axis, profile, EXACT)
}

/// The surface through two circles about `axis`, each a radius and a height
/// over `origin`: a flat ring, a cylinder, or the nappe of a cone.
fn side(origin: Point3, axis: Vector3, a: (f64, f64), b: (f64, f64)) -> Option<AnalyticSurface> {
    let ((r0, h0), (r1, h1)) = (a, b);
    if (h1 - h0).abs() <= EXACT {
        return AnalyticSurface::plane(origin + axis * h0, axis).ok();
    }
    if (r1 - r0).abs() <= EXACT {
        return AnalyticSurface::cylinder(origin, axis, r0).ok();
    }
    let slope = (r1 - r0) / (h1 - h0);
    let apex = origin + axis * (h0 - r0 / slope);
    AnalyticSurface::cone(apex, axis * slope.signum(), slope.abs().atan()).ok()
}

/// Whether `on`'s natural normal is against the normal of `s`, a surface
/// recognised as it, at the middle of the window of `s`; `None` where either
/// has no normal there.
pub(crate) fn opposed(on: &AnalyticSurface, s: &dyn Surface) -> Option<bool> {
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    let (u, v) = (0.5 * (u0 + u1), 0.5 * (v0 + v1));
    let p = s.point_at(u, v).ok()?;
    let d = s.normal_at(u, v).ok()?.dot(&on.normal_near(p)?);
    (d.is_finite() && d.abs() > 0.5).then_some(d < 0.0)
}

/// The kernel's own surface that `on` is, in its own chart.
pub(crate) fn kernel_surface(on: &AnalyticSurface) -> Option<Box<dyn Surface>> {
    let f = *on.frame();
    Some(match *on {
        AnalyticSurface::Plane { .. } => Box::new(Plane::new(f.origin, f.z, f.x).ok()?),
        AnalyticSurface::Cylinder { radius, .. } => {
            Box::new(Cylinder::new(f.origin, f.z, radius).ok()?)
        }
        AnalyticSurface::Cone { half_angle, .. } => {
            Box::new(Cone::new(f.origin, f.z, half_angle).ok()?)
        }
        AnalyticSurface::Sphere { radius, .. } => {
            Box::new(Sphere::with_orientation(f.origin, radius, f.x, f.z).ok()?)
        }
        AnalyticSurface::Torus { major, minor, .. } => {
            Box::new(Torus::new(f.origin, f.z, major, minor).ok()?)
        }
        // The kernel's own kind for these is the turned profile `s` is.
        AnalyticSurface::Revolved { .. } => return None,
        // A thread's flank is a part of a helicoid, of its own turns: only the
        // surface it came from knows which.
        AnalyticSurface::Helicoid { .. } => return None,
    })
}

/// The kernel surface to write for a face on `s`, and whether it looks the
/// other way: the one `s` is recognised as, so that the result is
/// measured, exported and cut again as what it is. `None` where `s` is
/// already of its own type, as a turned conic or spindle is.
pub(crate) fn written(s: &dyn Surface) -> Option<(Box<dyn Surface>, bool)> {
    if AnalyticSurface::from_surface(s).is_ok() {
        return None;
    }
    let kernel = kernel_surface(&recognise(s).ok()?)?;
    let ((u0, u1), (v0, v1)) = s.parameter_bounds();
    let (u, v) = (0.5 * (u0 + u1), 0.5 * (v0 + v1));
    let p = s.point_at(u, v).ok()?;
    let (ku, kv) = kernel.closest_point(&p, Tolerance::default()).ok()?;
    let d = kernel.normal_at(ku, kv).ok()?.dot(&s.normal_at(u, v).ok()?);
    (d.is_finite() && d.abs() > 0.5).then_some((kernel, d < 0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::Circle;

    /// Strips between two circles about z, each circle run either way: the
    /// strip's normal turns over with them, the cylinder's or cone's does not.
    #[test]
    fn a_strip_is_known_whichever_way_its_circles_run() {
        for (r1, kind) in [(5.0, "cylinder"), (3.0, "cone"), (8.0, "cone")] {
            let mut answers = Vec::new();
            for axis in [Vector3::Z, -Vector3::Z] {
                let rim = |z: f64, r: f64| {
                    Circle::new_starting_at(
                        Point3::new(0.0, 0.0, z),
                        axis,
                        r,
                        Point3::new(r, 0.0, z),
                    )
                    .expect("rim")
                };
                let strip = RuledSurface::new(Box::new(rim(0.0, 5.0)), Box::new(rim(4.0, r1)));
                let on = recognise(&strip).expect("recognised");
                let (known, turned) = written(&strip).expect("written");
                let p = strip.point_at(0.5, 0.5).expect("point");
                let n = strip.normal_at(0.5, 0.5).expect("normal");
                let (u, v) = known.closest_point(&p, Tolerance::default()).expect("foot");
                assert!(known.point_at(u, v).expect("point").distance(&p) < 1e-9);
                // The surface written, turned as it says, looks as the strip did.
                let k = known.normal_at(u, v).expect("normal").dot(&n);
                assert_eq!(k < 0.0, turned, "{kind} about {axis:?}");
                let natural = on.normal_near(p).expect("normal").dot(&n);
                assert_eq!(Some(natural < 0.0), opposed(&on, &strip), "{kind}");
                answers.push((turned, opposed(&on, &strip)));
            }
            assert_ne!(
                answers[0].0, answers[1].0,
                "{kind}: one way round is turned"
            );
            assert_ne!(
                answers[0].1, answers[1].1,
                "{kind}: one way round is opposed"
            );
        }
    }
}
