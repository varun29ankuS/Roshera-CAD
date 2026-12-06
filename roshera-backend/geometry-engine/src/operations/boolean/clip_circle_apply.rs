use super::*;

/// Combine clip outcomes from both faces and rebuild a trimmed
/// `SurfaceIntersectionCurve` for a circular cutting curve.
///
/// In Tier-1 box-cylinder and box-sphere booleans exactly one of the
/// two faces is planar (the other is the cylinder/sphere) so one side
/// always returns `NotApplicable` and we use the other side's clip.
/// The both-applicable case (which would require true angular interval
/// intersection on the unit circle) is rare enough — and conservative
/// pass-through is safe — that we punt to `NotApplicable` there.
pub(super) fn apply_circle_clip_to_faces(
    curve: SurfaceIntersectionCurve,
    circle: &crate::primitives::curve::Circle,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Option<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Arc;

    // Planar clip first — analytic for box/prismatic faces.
    let mut clip_a = clip_circle_to_planar_face(circle, face_a, model, tolerance)?;
    let mut clip_b = clip_circle_to_planar_face(circle, face_b, model, tolerance)?;

    // For non-planar faces (Cylinder / Sphere), the planar clipper
    // returns NotApplicable. Try the analytical clippers for those
    // surface types — Tier-3 booleans rely on these to drop cutting
    // curves that fall outside finite cylindrical/spherical face
    // extents (the prior 1e6-fallback code path).
    if matches!(clip_a, CircleClipOutcome::NotApplicable) {
        let cyl = clip_circle_to_cylindrical_face(circle, face_a, model, tolerance)?;
        if !matches!(cyl, CircleClipOutcome::NotApplicable) {
            clip_a = cyl;
        } else {
            let sph = clip_circle_to_spherical_face(circle, face_a, model, tolerance)?;
            if !matches!(sph, CircleClipOutcome::NotApplicable) {
                clip_a = sph;
            }
        }
    }
    if matches!(clip_b, CircleClipOutcome::NotApplicable) {
        let cyl = clip_circle_to_cylindrical_face(circle, face_b, model, tolerance)?;
        if !matches!(cyl, CircleClipOutcome::NotApplicable) {
            clip_b = cyl;
        } else {
            let sph = clip_circle_to_spherical_face(circle, face_b, model, tolerance)?;
            if !matches!(sph, CircleClipOutcome::NotApplicable) {
                clip_b = sph;
            }
        }
    }

    // Two arcs — a planar face's trim and a partial cylinder's angular
    // extent, say — keep only their overlap: the cutting curve must lie on
    // BOTH faces. Passing the whole circle through here would imprint the
    // part of it that is on neither.
    if let (
        CircleClipOutcome::Arc {
            start_angle: s_a,
            sweep_angle: w_a,
        },
        CircleClipOutcome::Arc {
            start_angle: s_b,
            sweep_angle: w_b,
        },
    ) = (&clip_a, &clip_b)
    {
        let eps = (tolerance.distance() / circle.radius()).max(1e-12);
        match intersect_circle_arcs((*s_a, *w_a), (*s_b, *w_b), eps) {
            ArcOverlap::Disjoint => return Ok(None),
            ArcOverlap::One(start_angle, sweep_angle) => {
                clip_a = CircleClipOutcome::Arc {
                    start_angle,
                    sweep_angle,
                };
                clip_b = CircleClipOutcome::NotApplicable;
            }
            // Two separate pieces cannot be one trimmed curve; the
            // downstream DCEL splitter receives the circle as before.
            ArcOverlap::Two => return Ok(Some(curve)),
        }
    }

    // Reduce the (clip_a, clip_b) pair to a single resulting outcome
    // for the cutting curve.
    let combined = match (&clip_a, &clip_b) {
        (CircleClipOutcome::Misses, _) | (_, CircleClipOutcome::Misses) => {
            return Ok(None);
        }
        (CircleClipOutcome::NotApplicable, CircleClipOutcome::NotApplicable) => {
            // Neither face is a planar trimmer — pass through unchanged.
            return Ok(Some(curve));
        }
        (CircleClipOutcome::Full, CircleClipOutcome::Full)
        | (CircleClipOutcome::Full, CircleClipOutcome::NotApplicable)
        | (CircleClipOutcome::NotApplicable, CircleClipOutcome::Full) => {
            // Full circle is preserved.
            return Ok(Some(curve));
        }
        (CircleClipOutcome::Arc { .. }, CircleClipOutcome::NotApplicable)
        | (CircleClipOutcome::Arc { .. }, CircleClipOutcome::Full) => &clip_a,
        (CircleClipOutcome::NotApplicable, CircleClipOutcome::Arc { .. })
        | (CircleClipOutcome::Full, CircleClipOutcome::Arc { .. }) => &clip_b,
        (CircleClipOutcome::Arc { .. }, CircleClipOutcome::Arc { .. }) => {
            // Both faces planar and both produce arcs — exact angular
            // interval intersection on the unit circle is the only
            // correct answer. Pass through and let downstream face
            // splitting handle it.
            return Ok(Some(curve));
        }
    };

    let (start_angle, sweep_angle) = match combined {
        CircleClipOutcome::Arc {
            start_angle,
            sweep_angle,
        } => (*start_angle, *sweep_angle),
        _ => unreachable!("reduction above narrows to Arc"),
    };

    if sweep_angle.abs() <= (tolerance.distance() / circle.radius()).max(1e-12) {
        return Ok(None);
    }

    // Construct the trimmed cutting curve as an `Arc`. Arc's
    // `evaluate(t')` for t' ∈ [0,1] yields position at angle
    // `start_angle + sweep_angle·t'` in the same intrinsic frame as
    // the original Circle (since Arc::new derives the canonical
    // x_axis from the normal direction the same way Circle::new does).
    let trimmed_arc = Arc::new(
        circle.center(),
        circle.normal(),
        circle.radius(),
        start_angle,
        sweep_angle,
    )
    .map_err(|e| OperationError::NumericalError(format!("{:?}", e)))?;

    // Remap parametric curves: the original on_surface_{a,b} accept the
    // full-circle parameter `t ∈ [0,1]` mapping to angle `2π·t`. The
    // trimmed arc's parameter `t' ∈ [0,1]` maps to angle
    // `start_angle + sweep_angle·t'`, so the corresponding original t
    // is `((start + sweep·t') mod 2π) / 2π`.
    let two_pi = std::f64::consts::TAU;
    let SurfaceIntersectionCurve {
        curve: _orig_curve,
        on_surface_a,
        on_surface_b,
        crossings: _,
    } = curve;
    let ParametricCurve {
        u_of_t: u_a,
        v_of_t: v_a,
        t_range: _,
    } = on_surface_a;
    let ParametricCurve {
        u_of_t: u_b,
        v_of_t: v_b,
        t_range: _,
    } = on_surface_b;

    let new_on_a = ParametricCurve {
        u_of_t: Box::new(move |t_prime: f64| {
            let t_orig = (start_angle + sweep_angle * t_prime).rem_euclid(two_pi) / two_pi;
            u_a(t_orig)
        }),
        v_of_t: Box::new(move |t_prime: f64| {
            let t_orig = (start_angle + sweep_angle * t_prime).rem_euclid(two_pi) / two_pi;
            v_a(t_orig)
        }),
        t_range: (0.0, 1.0),
    };
    let new_on_b = ParametricCurve {
        u_of_t: Box::new(move |t_prime: f64| {
            let t_orig = (start_angle + sweep_angle * t_prime).rem_euclid(two_pi) / two_pi;
            u_b(t_orig)
        }),
        v_of_t: Box::new(move |t_prime: f64| {
            let t_orig = (start_angle + sweep_angle * t_prime).rem_euclid(two_pi) / two_pi;
            v_b(t_orig)
        }),
        t_range: (0.0, 1.0),
    };

    Ok(Some(SurfaceIntersectionCurve {
        curve: Box::new(trimmed_arc),
        on_surface_a: new_on_a,
        on_surface_b: new_on_b,
        crossings: Vec::new(),
    }))
}
