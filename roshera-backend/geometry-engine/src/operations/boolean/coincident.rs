//! Coincident ("same-domain") surface detection, ahead of any surface-surface
//! intersection.
//!
//! Two surfaces that are the SAME point set have no intersection curve: every
//! point of one is on the other. Faces lying on them share area, and the
//! boolean answers shared area by classification (a fragment lying on the
//! other operand's boundary is `OnBoundary`, and selection keeps one copy for
//! ∪ / ∩ and none for ∖) -- never by tracing a curve. Asked to trace one, the
//! general marcher finds a seed at every grid sample and walks without end
//! (2026-12-16: `A ∪ A` ran for over a minute on a cone and on a torus, which
//! had no closed-form arm and fell to the marcher).
//!
//! The test is GEOMETRIC, independent of parametrization: the seam position,
//! the `u`/`v` origin and the reference direction never enter it, and an axis
//! may be reversed wherever the point set is symmetric under that. Every
//! comparison is in DISTANCE units at the surfaces' own extent -- an angular
//! difference `δ` between two axes moves a point at distance `L` from the
//! common centre by `L·δ`, so it is judged as `L·δ ≤ tolerance.distance()`,
//! never against the (far looser) angular tolerance.
//!
//! Planes are not answered here: `plane_plane_intersection` already reports
//! coincident planes (either orientation) as `CoplanarFaces`, which routes the
//! face pair to the coplanar imprint path.

use super::*;
use crate::primitives::surface::{Cone, Cylinder, Sphere, Torus};

/// Reach used for an unbounded parameter direction: the same window the
/// general marcher samples an unbounded surface over
/// (`math::surface_intersection`'s `INF_CLAMP`).
const UNBOUNDED_REACH: f64 = 1.0e3;

/// Which analytic surface two coincident surfaces both are.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum CoincidentSurface {
    Cylinder,
    Cone,
    Sphere,
    Torus,
}

impl CoincidentSurface {
    pub(super) fn name(self) -> &'static str {
        match self {
            CoincidentSurface::Cylinder => "cylinder",
            CoincidentSurface::Cone => "cone",
            CoincidentSurface::Sphere => "sphere",
            CoincidentSurface::Torus => "torus",
        }
    }
}

/// `Some(kind)` when `a` and `b` are the same curved analytic surface (as
/// point sets) within `tolerance.distance()`; `None` otherwise, including for
/// planes (see the module docs) and for any non-analytic surface.
pub(super) fn coincident_surfaces(
    a: &dyn Surface,
    b: &dyn Surface,
    tolerance: &Tolerance,
) -> Option<CoincidentSurface> {
    let (a, b) = (a.as_any(), b.as_any());
    let tol = tolerance.distance();
    if let (Some(a), Some(b)) = (a.downcast_ref::<Cylinder>(), b.downcast_ref::<Cylinder>()) {
        return cylinders_coincide(a, b, tol).then_some(CoincidentSurface::Cylinder);
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<Cone>(), b.downcast_ref::<Cone>()) {
        return cones_coincide(a, b, tol).then_some(CoincidentSurface::Cone);
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<Sphere>(), b.downcast_ref::<Sphere>()) {
        return spheres_coincide(a, b, tol).then_some(CoincidentSurface::Sphere);
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<Torus>(), b.downcast_ref::<Torus>()) {
        return tori_coincide(a, b, tol).then_some(CoincidentSurface::Torus);
    }
    None
}

/// `|x × y|` for unit vectors: the sine of the angle between the two LINES
/// they span, so a reversed axis reads as parallel.
fn line_sine(x: &Vector3, y: &Vector3) -> f64 {
    x.cross(y).magnitude()
}

/// The farthest a surface point lies along an axis from its reference point,
/// read from optional `[lo, hi]` axial limits; unbounded without limits.
fn axial_reach(limits: Option<[f64; 2]>) -> f64 {
    match limits {
        Some([lo, hi]) if lo.is_finite() && hi.is_finite() => lo.abs().max(hi.abs()),
        _ => UNBOUNDED_REACH,
    }
}

/// Same radius, and the same axis LINE (either direction): B's origin on A's
/// axis line, and the axes parallel to within `tol` over the cylinders' axial
/// reach from A's origin.
fn cylinders_coincide(a: &Cylinder, b: &Cylinder, tol: f64) -> bool {
    if (a.radius - b.radius).abs() > tol {
        return false;
    }
    let offset = b.origin - a.origin;
    if offset.cross(&a.axis).magnitude() > tol {
        return false;
    }
    let reach = axial_reach(a.height_limits).max(axial_reach(b.height_limits) + offset.magnitude());
    line_sine(&a.axis, &b.axis) * reach <= tol
}

/// Same apex, same half-angle, the same axis line. A cone with the axis
/// REVERSED and the same apex and half-angle is the other nappe of the same
/// double cone: as point sets the two single-nappe surfaces meet only at the
/// apex, so "no intersection curve" is still the true answer, and it is
/// reported as coincident -- the face pair is then left to classification,
/// which sees two faces sharing no area.
fn cones_coincide(a: &Cone, b: &Cone, tol: f64) -> bool {
    if (a.apex - b.apex).magnitude() > tol {
        return false;
    }
    // Axial reach (v is the axial distance from the apex) and the slant reach
    // it spans: a point at axial distance v lies v / cos(half-angle) from the
    // apex.
    let v = axial_reach(a.height_limits).max(axial_reach(b.height_limits));
    let cos = a.half_angle.cos().min(b.half_angle.cos());
    if cos <= 0.0 {
        return false;
    }
    let slant = v / cos;
    // Radius at axial distance v differs by v·|tan α_a − tan α_b|.
    let radius_gap = v * (a.half_angle.tan() - b.half_angle.tan()).abs();
    radius_gap <= tol && line_sine(&a.axis, &b.axis) * slant <= tol
}

/// Same centre and radius. A sphere's point set has no axis, so the poles,
/// seam and reference direction never matter.
fn spheres_coincide(a: &Sphere, b: &Sphere, tol: f64) -> bool {
    (a.center - b.center).magnitude() <= tol && (a.radius - b.radius).abs() <= tol
}

/// Same centre, both radii, and the same axis line (a torus is symmetric
/// under reversing its axis). The axes must agree to `tol` over the torus's
/// reach `R + r` from its centre.
fn tori_coincide(a: &Torus, b: &Torus, tol: f64) -> bool {
    if (a.center - b.center).magnitude() > tol
        || (a.major_radius - b.major_radius).abs() > tol
        || (a.minor_radius - b.minor_radius).abs() > tol
    {
        return false;
    }
    let reach = (a.major_radius + a.minor_radius).max(b.major_radius + b.minor_radius);
    line_sine(&a.axis, &b.axis) * reach <= tol
}

/// Whether the faces `fa` and `fb` lie on coincident curved surfaces.
pub(super) fn faces_on_coincident_surfaces(
    model: &BRepModel,
    fa: FaceId,
    fb: FaceId,
    tolerance: &Tolerance,
) -> bool {
    let surface = |f: FaceId| {
        model
            .faces
            .get(f)
            .and_then(|face| model.surfaces.get(face.surface_id))
    };
    match (surface(fa), surface(fb)) {
        (Some(a), Some(b)) => coincident_surfaces(a, b, tolerance).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Matrix4;

    fn tol() -> Tolerance {
        Tolerance::default()
    }

    #[test]
    fn cones_are_judged_by_apex_angle_and_axis_line_not_by_seam() {
        let a =
            Cone::truncated(Point3::new(1.0, 2.0, 3.0), Vector3::Z, 0.5, 0.0, 5.0).expect("cone");
        let mut b = a;
        // A different seam (reference direction) and v-range: the same cone.
        b.ref_dir = Vector3::new(0.6, 0.8, 0.0);
        b.height_limits = Some([1.0, 9.0]);
        assert_eq!(
            coincident_surfaces(&a, &b, &tol()),
            Some(CoincidentSurface::Cone)
        );
        // Reversed axis: the other nappe -- still no intersection curve.
        let mut c = a;
        c.axis = -a.axis;
        assert!(coincident_surfaces(&a, &c, &tol()).is_some());
        // A half-angle 1e-5 rad off moves the rim by ~5e-5 at v = 5: not the
        // same cone, although far inside the 1.7e-3 rad angular tolerance.
        let mut d = a;
        d.half_angle += 1e-5;
        assert_eq!(coincident_surfaces(&a, &d, &tol()), None);
        // Apex moved along the axis: a different cone.
        let mut e = a;
        e.apex = a.apex + Vector3::Z * 1e-3;
        assert_eq!(coincident_surfaces(&a, &e, &tol()), None);
    }

    #[test]
    fn cylinders_share_an_axis_line_in_either_direction() {
        let a = Cylinder::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("cylinder");
        let mut a = a;
        a.height_limits = Some([0.0, 5.0]);
        let mut b = a;
        b.origin = Point3::new(0.0, 0.0, 2.0);
        b.axis = -Vector3::Z;
        b.ref_dir = Vector3::Y;
        assert_eq!(
            coincident_surfaces(&a, &b, &tol()),
            Some(CoincidentSurface::Cylinder)
        );
        let mut c = a;
        c.origin = Point3::new(1e-4, 0.0, 0.0);
        assert_eq!(coincident_surfaces(&a, &c, &tol()), None);
        let mut d = a;
        d.radius = 2.0 + 1e-4;
        assert_eq!(coincident_surfaces(&a, &d, &tol()), None);
    }

    #[test]
    fn tori_and_spheres_survive_a_rigid_move_applied_to_both() {
        let t = Torus::new(Point3::ORIGIN, Vector3::Z, 5.0, 1.0).expect("torus");
        let s = Sphere::new(Point3::ORIGIN, 3.0).expect("sphere");
        let m = Matrix4::from_axis_angle(&Vector3::new(0.3, 0.4, 0.866), 1.1).expect("rotation");
        let t2 = t.transform(&m);
        let s2 = s.transform(&m);
        let mut t3 = t;
        t3.axis = -t.axis;
        assert_eq!(
            coincident_surfaces(&t, &t3, &tol()),
            Some(CoincidentSurface::Torus)
        );
        // A rotation about the origin keeps the sphere (centre at the origin)
        // but tilts the torus's axis.
        assert_eq!(
            coincident_surfaces(&s, s2.as_ref(), &tol()),
            Some(CoincidentSurface::Sphere)
        );
        assert_eq!(coincident_surfaces(&t, t2.as_ref(), &tol()), None);
        // Different minor radius: not the same torus.
        let mut t4 = t;
        t4.minor_radius = 1.0 + 1e-4;
        assert_eq!(coincident_surfaces(&t, &t4, &tol()), None);
    }
}
