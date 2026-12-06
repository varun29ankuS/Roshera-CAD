use super::*;

/// Compute ray-surface intersection.
///
/// Returns the parameter t along the ray where it intersects the surface,
/// or None if no intersection exists. Dispatches to analytical solutions
/// for known surface types (Plane, Cylinder, Sphere), falls back to
/// numerical iteration for general surfaces.
pub(super) fn ray_surface_intersection(
    origin: &Point3,
    direction: &Vector3,
    surface: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<f64>> {
    // Dispatch by analytical role, NOT surface_type alone. Extrusion side
    // walls report surface_type=RuledSurface but are geometrically planar —
    // the closed-form ray-plane intersection must apply. Routing them to
    // `ray_surface_numerical` (10×10 grid sampling + Newton) silently
    // returns no intersection for thin ray-quad hits, which breaks
    // `ray_cast_classification`'s parity count and misclassifies every
    // split face as Outside.
    if matches!(
        analytical_surface_kind(surface, tolerance),
        AnalyticalSurfaceKind::Planar,
    ) {
        // Ray-plane: t = (d - n·origin) / (n·direction)
        let eval = surface.evaluate_full(0.0, 0.0)?;
        let normal = eval.normal;
        let plane_point = eval.position;

        let denom = direction.dot(&normal);
        if denom.abs() < tolerance.parallel_threshold() {
            return Ok(None);
        }

        let t = (plane_point - *origin).dot(&normal) / denom;
        if t > -tolerance.distance() {
            return Ok(Some(t.max(0.0)));
        } else {
            return Ok(None);
        }
    }

    match surface.surface_type() {
        SurfaceType::Plane => {
            // Unreachable under the planar short-circuit above, but kept
            // for compile-time match completeness.
            let eval = surface.evaluate_full(0.0, 0.0)?;
            let normal = eval.normal;
            let plane_point = eval.position;
            let denom = direction.dot(&normal);
            if denom.abs() < tolerance.parallel_threshold() {
                return Ok(None);
            }
            let t = (plane_point - *origin).dot(&normal) / denom;
            if t > -tolerance.distance() {
                Ok(Some(t.max(0.0)))
            } else {
                Ok(None)
            }
        }
        SurfaceType::Cylinder => {
            // Ray-cylinder: quadratic in t
            // Cylinder axis through origin O_c with direction A, radius R
            // Point on ray: P(t) = origin + t * direction
            // Distance from P(t) to axis = R
            use crate::primitives::surface::Cylinder;
            let cyl = surface.as_any().downcast_ref::<Cylinder>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast cylinder".to_string())
            })?;

            let delta = *origin - cyl.origin;
            let d_cross_a = direction.cross(&cyl.axis);
            let delta_cross_a = delta.cross(&cyl.axis);

            let a = d_cross_a.dot(&d_cross_a);
            let b = 2.0 * d_cross_a.dot(&delta_cross_a);
            let c = delta_cross_a.dot(&delta_cross_a) - cyl.radius * cyl.radius;

            let discriminant = b * b - 4.0 * a * c;
            if discriminant < 0.0 || a.abs() < 1e-15 {
                return Ok(None);
            }

            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b - sqrt_disc) / (2.0 * a);
            let t2 = (-b + sqrt_disc) / (2.0 * a);

            // Return closest positive intersection
            if t1 > tolerance.distance() {
                Ok(Some(t1))
            } else if t2 > tolerance.distance() {
                Ok(Some(t2))
            } else {
                Ok(None)
            }
        }
        SurfaceType::Sphere => {
            // Ray-sphere: quadratic in t
            // |P(t) - center|² = R²
            use crate::primitives::surface::Sphere;
            let sph = surface.as_any().downcast_ref::<Sphere>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast sphere".to_string())
            })?;

            let delta = *origin - sph.center;
            let a = direction.dot(direction);
            let b = 2.0 * delta.dot(direction);
            let c = delta.dot(&delta) - sph.radius * sph.radius;

            let discriminant = b * b - 4.0 * a * c;
            if discriminant < 0.0 {
                return Ok(None);
            }

            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b - sqrt_disc) / (2.0 * a);
            let t2 = (-b + sqrt_disc) / (2.0 * a);

            if t1 > tolerance.distance() {
                Ok(Some(t1))
            } else if t2 > tolerance.distance() {
                Ok(Some(t2))
            } else {
                Ok(None)
            }
        }
        SurfaceType::Cone => {
            // Ray-cone: quadratic in t
            use crate::primitives::surface::Cone;
            let cone = surface.as_any().downcast_ref::<Cone>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast cone".to_string())
            })?;

            let delta = *origin - cone.apex;
            let cos_sq = cone.half_angle.cos().powi(2);
            let sin_sq = cone.half_angle.sin().powi(2);

            let d_dot_a = direction.dot(&cone.axis);
            let delta_dot_a = delta.dot(&cone.axis);

            // Standard cone quadratic |X(t) - apex|² · sin² = ((X(t)-apex)·axis)²
            // expanded into at² + bt + c = 0. A previous expansion produced
            // mathematically equivalent coefficients (a,b,c) that were then
            // replaced with this simpler closed form (a2,b2,c2); the simpler
            // form is the one we keep.
            let a2 = direction.dot(direction) - (1.0 + cos_sq / sin_sq) * d_dot_a * d_dot_a;
            let b2 =
                2.0 * (direction.dot(&delta) - (1.0 + cos_sq / sin_sq) * d_dot_a * delta_dot_a);
            let c2 = delta.dot(&delta) - (1.0 + cos_sq / sin_sq) * delta_dot_a * delta_dot_a;

            let discriminant = b2 * b2 - 4.0 * a2 * c2;
            if discriminant < 0.0 || a2.abs() < 1e-15 {
                return Ok(None);
            }

            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b2 - sqrt_disc) / (2.0 * a2);
            let t2 = (-b2 + sqrt_disc) / (2.0 * a2);

            if t1 > tolerance.distance() {
                Ok(Some(t1))
            } else if t2 > tolerance.distance() {
                Ok(Some(t2))
            } else {
                Ok(None)
            }
        }
        _ => {
            // Numerical fallback: sample surface to find approximate intersection
            // Use Newton iteration on distance-to-ray function
            ray_surface_numerical(origin, direction, surface, tolerance)
        }
    }
}

/// Return ALL positive ray-surface intersections for curved surfaces.
/// For a cylinder, the ray can intersect at 0 or 2 points; for sphere likewise.
/// This is needed for correct inside/outside parity counting.
pub(super) fn ray_surface_all_intersections(
    origin: &Point3,
    direction: &Vector3,
    surface: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<f64>> {
    // Mirror the analytical dispatch in `ray_surface_intersection`: any
    // geometrically planar surface (including RuledSurface side walls
    // from extrusions) admits a single closed-form ray-plane hit.
    if matches!(
        analytical_surface_kind(surface, tolerance),
        AnalyticalSurfaceKind::Planar,
    ) {
        return match ray_surface_intersection(origin, direction, surface, tolerance)? {
            Some(t) => Ok(vec![t]),
            None => Ok(vec![]),
        };
    }

    match surface.surface_type() {
        SurfaceType::Plane => {
            // Unreachable under the planar short-circuit above.
            match ray_surface_intersection(origin, direction, surface, tolerance)? {
                Some(t) => Ok(vec![t]),
                None => Ok(vec![]),
            }
        }
        SurfaceType::Cylinder => {
            use crate::primitives::surface::Cylinder;
            let cyl = surface.as_any().downcast_ref::<Cylinder>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast cylinder".to_string())
            })?;

            let delta = *origin - cyl.origin;
            let d_cross_a = direction.cross(&cyl.axis);
            let delta_cross_a = delta.cross(&cyl.axis);

            let a = d_cross_a.dot(&d_cross_a);
            let b = 2.0 * d_cross_a.dot(&delta_cross_a);
            let c = delta_cross_a.dot(&delta_cross_a) - cyl.radius * cyl.radius;

            let discriminant = b * b - 4.0 * a * c;
            if discriminant < 0.0 || a.abs() < 1e-15 {
                return Ok(vec![]);
            }

            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b - sqrt_disc) / (2.0 * a);
            let t2 = (-b + sqrt_disc) / (2.0 * a);

            let mut results = Vec::new();
            if t1 > tolerance.distance() {
                results.push(t1);
            }
            if t2 > tolerance.distance() && (t2 - t1).abs() > tolerance.distance() {
                results.push(t2);
            }
            Ok(results)
        }
        SurfaceType::Sphere => {
            use crate::primitives::surface::Sphere;
            let sph = surface.as_any().downcast_ref::<Sphere>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast sphere".to_string())
            })?;

            let delta = *origin - sph.center;
            let a = direction.dot(direction);
            let b = 2.0 * delta.dot(direction);
            let c = delta.dot(&delta) - sph.radius * sph.radius;

            let discriminant = b * b - 4.0 * a * c;
            if discriminant < 0.0 {
                return Ok(vec![]);
            }

            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b - sqrt_disc) / (2.0 * a);
            let t2 = (-b + sqrt_disc) / (2.0 * a);

            let mut results = Vec::new();
            if t1 > tolerance.distance() {
                results.push(t1);
            }
            if t2 > tolerance.distance() && (t2 - t1).abs() > tolerance.distance() {
                results.push(t2);
            }
            Ok(results)
        }
        SurfaceType::Cone => {
            // Ray-cone: quadratic in t against the infinite double cone, then
            // keep only the nappe that opens along the cone's axis (v ≥ 0).
            // A general surface fallback (`ray_surface_numerical`) returns at
            // most ONE hit, so a ray that pierces the lateral twice (enter +
            // exit) was undercounted — flipping the parity in
            // `ray_cast_classification` and misclassifying box faces below a
            // contained cone as Inside. `is_point_in_face` bounds the hit to
            // the face's actual height afterwards.
            use crate::primitives::surface::Cone;
            let cone = surface.as_any().downcast_ref::<Cone>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast cone".to_string())
            })?;

            let cos_a = cone.half_angle.cos();
            let cos2 = cos_a * cos_a;
            let co = *origin - cone.apex; // O − apex
            let d_a = direction.dot(&cone.axis);
            let co_a = co.dot(&cone.axis);

            // (A·w)² − cos²α (w·w) = 0 with w = co + t·direction.
            let a = d_a * d_a - cos2 * direction.dot(direction);
            let b = 2.0 * (d_a * co_a - cos2 * direction.dot(&co));
            let c = co_a * co_a - cos2 * co.dot(&co);

            let mut results: Vec<f64> = Vec::new();
            let push_if_valid = |t: f64, results: &mut Vec<f64>| {
                // Forward along the ray, on the axis-facing nappe (v ≥ 0), and
                // not a duplicate of an existing (tangent) root.
                let v = co_a + t * d_a;
                if t > tolerance.distance()
                    && v >= -tolerance.distance()
                    && !results
                        .iter()
                        .any(|&r| (r - t).abs() <= tolerance.distance())
                {
                    results.push(t);
                }
            };

            if a.abs() < 1e-15 {
                // Degenerate quadratic (ray parallel to a generator): linear.
                if b.abs() > 1e-15 {
                    push_if_valid(-c / b, &mut results);
                }
            } else {
                let disc = b * b - 4.0 * a * c;
                if disc >= 0.0 {
                    let sqrt_disc = disc.sqrt();
                    push_if_valid((-b - sqrt_disc) / (2.0 * a), &mut results);
                    push_if_valid((-b + sqrt_disc) / (2.0 * a), &mut results);
                }
            }
            Ok(results)
        }
        SurfaceType::Torus => {
            // Ray-torus is QUARTIC: a ray can pierce the tube up to FOUR
            // times. The general fallback (`ray_surface_numerical`) scans a
            // fixed 10×10 (u,v) grid and returns at most ONE hit — for a
            // torus it returns NONE in practice, so every crossing was
            // dropped and `ray_cast_classification` counted the surface as
            // absent entirely, not merely undercounted. Torus is the surface
            // fillets are built from, so a boolean against any filleted
            // solid inherited the misclassification. Same defect class the
            // `SurfaceType::Cone` arm above documents.
            //
            // Implicit form, with d = p − center, z = d·axis:
            //   (|d|² + R² − r²)² − 4R²(|d|² − z²) = 0
            // Substituting p = origin + t·D̂ yields the quartic below.
            // `is_point_in_face` bounds each hit to the face's real extent
            // afterwards, so partial tori (`param_limits`) need no handling
            // here — same division of labour as the cone arm.
            use crate::primitives::surface::Torus;
            let torus = surface.as_any().downcast_ref::<Torus>().ok_or_else(|| {
                OperationError::InternalError("Failed to downcast torus".to_string())
            })?;

            // Solve in unit-distance units. The quartic's leading
            // coefficient is |D|⁴, so a short direction vector would fall
            // under `solve_quartic`'s degenerate-`a` cutoff and silently
            // demote the solve to a cubic, losing a root. Normalising keeps
            // the leading coefficient exactly 1; `t` is converted back to
            // the caller's parameter units before returning, so this arm
            // stays consistent with the others for non-unit directions.
            let dir_len = direction.magnitude();
            let unit_dir = match direction.normalize() {
                Ok(u) => u,
                Err(_) => return Ok(vec![]),
            };
            let axis = match torus.axis.normalize() {
                Ok(a) => a,
                Err(_) => return Ok(vec![]),
            };

            let e = *origin - torus.center;
            let big_r = torus.major_radius;
            let small_r = torus.minor_radius;

            let e_dot_d = e.dot(&unit_dir);
            let e_dot_e = e.dot(&e);
            let d_a = unit_dir.dot(&axis);
            let e_a = e.dot(&axis);

            // |d|²      = t² + 2(e·D̂)t + |e|²
            // |d|² − z² = (1 − (D̂·a)²)t² + 2[(e·D̂) − (e·a)(D̂·a)]t
            //             + (|e|² − (e·a)²)
            let g0 = e_dot_e + big_r * big_r - small_r * small_r;
            let g1 = 2.0 * e_dot_d;

            let p2 = 1.0 - d_a * d_a;
            let p1 = 2.0 * (e_dot_d - e_a * d_a);
            let p0 = e_dot_e - e_a * e_a;

            let four_r2 = 4.0 * big_r * big_r;

            // (t² + g1·t + g0)² − 4R²(p2·t² + p1·t + p0)
            let c4 = 1.0;
            let c3 = 2.0 * g1;
            let c2 = g1 * g1 + 2.0 * g0 - four_r2 * p2;
            let c1 = 2.0 * g1 * g0 - four_r2 * p1;
            let c0 = g0 * g0 - four_r2 * p0;

            let roots = crate::math::utils::solve_quartic(c4, c3, c2, c1, c0, *tolerance);

            // Forward along the ray, deduplicating tangent roots — mirrors
            // the cone arm's `push_if_valid` policy.
            let mut results: Vec<f64> = Vec::new();
            for t_dist in roots {
                let t = t_dist / dir_len;
                if t > tolerance.distance()
                    && !results
                        .iter()
                        .any(|&r| (r - t).abs() <= tolerance.distance())
                {
                    results.push(t);
                }
            }
            results.sort_by(|a, b| a.total_cmp(b));
            Ok(results)
        }
        _ => {
            // Fall back to single intersection for other types
            match ray_surface_intersection(origin, direction, surface, tolerance)? {
                Some(t) => Ok(vec![t]),
                None => Ok(vec![]),
            }
        }
    }
}

/// Numerical ray-surface intersection for general surfaces.
/// Samples the surface and uses Newton refinement to find ray hits.
fn ray_surface_numerical(
    origin: &Point3,
    direction: &Vector3,
    surface: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<f64>> {
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let mut best_t = None;
    let mut best_dist = f64::MAX;

    const SAMPLES: usize = 10;
    for i in 0..=SAMPLES {
        for j in 0..=SAMPLES {
            let u = u_min + (u_max - u_min) * (i as f64) / (SAMPLES as f64);
            let v = v_min + (v_max - v_min) * (j as f64) / (SAMPLES as f64);

            let pt = surface.point_at(u, v)?;
            let to_pt = pt - *origin;

            // Project point onto ray
            let t = to_pt.dot(direction) / direction.dot(direction);
            if t < -tolerance.distance() {
                continue;
            }

            let ray_pt = *origin + *direction * t;
            let dist = (pt - ray_pt).magnitude();

            if dist < tolerance.distance() && dist < best_dist {
                best_dist = dist;
                best_t = Some(t.max(0.0));
            }
        }
    }

    Ok(best_t)
}
