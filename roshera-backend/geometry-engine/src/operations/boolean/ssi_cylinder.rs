use super::*;

/// Extract an equivalent analytic [`Cylinder`] from a surface that
/// [`analytical_surface_kind`] classified as `Cylinder`.
///
/// Handles the real [`Cylinder`] AND a straight-spine
/// [`CylindricalFillet`]: a fillet on a straight edge is geometrically a
/// cylindrical patch of `radius` about the spine (the rolling-ball centre
/// line). `analytical_surface_kind` reports both as `Cylinder` (a
/// `CylindricalFillet::surface_type()` returns `SurfaceType::Cylinder`), but the
/// analytic intersection handlers previously downcast to the concrete
/// `Cylinder` struct and errored on the fillet type — so booleans against any
/// filleted body crashed with "Failed to downcast cylinder"
/// (dogfood-findings, boolean-on-filleted-body). Returns `None` for a
/// curved-spine fillet (not a cylinder → the caller falls back to marching).
pub(super) fn as_cylinder(surface: &dyn Surface) -> Option<crate::primitives::surface::Cylinder> {
    use crate::primitives::surface::Cylinder;
    if let Some(c) = surface.as_any().downcast_ref::<Cylinder>() {
        return Some(c.clone());
    }
    let f = surface
        .as_any()
        .downcast_ref::<crate::primitives::fillet_surfaces::CylindricalFillet>()?;
    let axis = f.axis_field.first()?.normalize().ok()?;
    // A `CylindricalFillet` is a true cylinder only when its spine is straight
    // (every spine tangent parallel to the first). A curved spine is not a
    // cylinder — bail so the caller routes to the marching solver.
    if !f
        .axis_field
        .iter()
        .all(|a| a.cross(&axis).magnitude() < 1e-6)
    {
        return None;
    }
    let origin = f.spine.evaluate(0.0).ok()?.position;
    Cylinder::new(origin, axis, f.radius).ok()
}

pub(super) fn cylinder_cylinder_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Accept a real Cylinder OR an equivalent-cylinder fillet face (see
    // `as_cylinder`); binding owned values then reborrowing keeps the rest of
    // the function (which expects `&Cylinder`) unchanged.
    let cyl_a_owned = as_cylinder(surface_a).ok_or_else(|| {
        OperationError::InternalError("Failed to downcast first cylinder".to_string())
    })?;
    let cyl_b_owned = as_cylinder(surface_b).ok_or_else(|| {
        OperationError::InternalError("Failed to downcast second cylinder".to_string())
    })?;
    let cyl_a = &cyl_a_owned;
    let cyl_b = &cyl_b_owned;

    // Check for special cases first
    if cylinders_are_coaxial(cyl_a, cyl_b, tolerance) {
        return handle_coaxial_cylinders(cyl_a, cyl_b, tolerance);
    }

    if cylinders_are_parallel(cyl_a, cyl_b, tolerance) {
        return handle_parallel_cylinders(cyl_a, cyl_b, tolerance);
    }

    // Perpendicular + equal-radius + intersecting axes — the Steinmetz/bicylinder
    // case (engine-block bore ∩ crank tunnel). Exact closed-form TWO-ellipse
    // intersection; replaces the seed-marcher, which fails on the tangent
    // crossings of equal-radius cylinders (#35: intersecting analytic bores).
    if let Some(curves) = cylinder_cylinder_perpendicular_equal_radius(cyl_a, cyl_b, tolerance)? {
        return Ok(curves);
    }

    // #35 Slices 2-3: the TRANSVERSAL quartic regime — unequal radii, any
    // axis configuration (perpendicular/tilted, intersecting/skew) where the
    // smaller cylinder fully pierces the larger. Exact Levin-pencil quartic
    // (two closed ovals); replaces the seed-marcher, whose 16×10 grid
    // returns ZERO curves for these configurations (measured RED signatures
    // 2026-07-17). Grazing/tangent configurations (Δ ≤ 0 somewhere) return
    // None here and keep the marching fallback (spec §5 fence).
    if let Some(curves) = cylinder_cylinder_transversal_quartic(cyl_a, cyl_b, tolerance)? {
        return Ok(curves);
    }

    // General case: intersecting cylinders with different axes — a quartic.
    // (Marching fallback; the equal-radius perpendicular special case above is
    // handled analytically.)
    solve_general_cylinder_intersection(cyl_a, cyl_b, tolerance)
}

/// #35 Slices 2-3: analytic intersection of two cylinders in the
/// TRANSVERSAL regime — UNEQUAL radii, any non-parallel axis configuration
/// (perpendicular or tilted, intersecting or skew) in which the smaller
/// cylinder FULLY PIERCES the larger. The intersection is a genuine spatial
/// QUARTIC whose real locus is TWO closed ovals (entry + exit of the smaller
/// cylinder through the larger one's wall) — the algebraically-irreducible
/// siblings of the equal-radius two-ellipse degeneracy (Shene & Johnstone
/// 1994 taxonomy).
///
/// Parameterization: Levin's pencil method with the SMALLER cylinder as the
/// ruled carrier (`primitives::qsic_curve::QsicCurve` module docs cite
/// Levin 1976/1979 and Wang–Goldman–Tu 2003). `QsicCurve::full_oval`
/// validates strict transversality (Δ(θ) > 0 for every carrier generator);
/// on refusal — grazing, tangency (#86 class), or non-piercing — this
/// producer returns `Ok(None)` and the marching fallback keeps ownership
/// (spec §5: never delete the marcher; analytic paths gate AHEAD of it).
/// The perpendicular intersecting-axes subcase (Slice 2) has
/// `Δ(θ)/4 = r_max² − r_min²·sin²θ ≥ r_max² − r_min² > 0` in closed form,
/// so it can never be refused here.
///
/// Each emitted curve carries FOUR pre-split points (quarter parameters) in
/// `crossings`, driving the same Defect-C/D shared-arc machinery the Slice-1
/// saddle established: `presplit_cyl_cyl_quartic_loops` splits each oval
/// there into four arcs whose `EdgeId`s BOTH operand walls reuse (manifold by
/// construction), and the analytic-pair sharing gate widens for exactly these
/// crossing-carrying curves (spec §5 fence).
///
/// Near-tangency honesty (Slice-2 subcase): the two ovals approach each
/// other to a gap of `2·√(r_max²−r_min²)`. With the equal-radius path gated
/// at `|Δr| ≤ τ` (τ = `tolerance.distance()` = τ_weld), the smallest gap
/// this producer can see there is `2·√(τ·(r_max+r_min))` — e.g. ~9e-3 at
/// r≈10, three orders of magnitude above `authority::TAU_COINCIDE`. In
/// general position the analogous near-tangency margin is enforced by
/// `full_oval`'s strict-positivity check.
///
/// Returns `Ok(None)` (→ marching fallback) when the pair is not this
/// regime (equal radius, or any generator of the carrier missing/grazing
/// the resolved cylinder).
fn cylinder_cylinder_transversal_quartic(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    use crate::primitives::qsic_curve::QsicCurve;

    let trace = std::env::var("ROSHERA_BOOL_TRACE").is_ok();
    // UNEQUAL radius? Equal-radius pairs are owned by the two-ellipse path
    // (perpendicular intersecting) or the marcher; they also make the
    // carrier choice ambiguous, and an equal-radius pair can never be
    // strictly transversal (the extreme generator is tangent at best), so
    // `full_oval` would refuse anyway.
    if (cyl_a.radius - cyl_b.radius).abs() <= tolerance.distance() {
        return Ok(None);
    }

    // Carrier = the SMALLER cylinder (only its generators can all pierce
    // the larger wall → Δ > 0 everywhere → full ovals). Resolved = larger.
    let (carrier, resolved, carrier_is_a) = if cyl_a.radius < cyl_b.radius {
        (cyl_a, cyl_b, true)
    } else {
        (cyl_b, cyl_a, false)
    };

    let mut curves = Vec::with_capacity(2);
    for branch in [1.0f64, -1.0f64] {
        let quartic = match QsicCurve::full_oval(
            resolved.origin,
            resolved.axis,
            resolved.radius,
            carrier.origin,
            carrier.axis,
            carrier.radius,
            branch,
        ) {
            Ok(q) => q,
            Err(e) => {
                // Not the transversal regime (grazing / tangent / parallel /
                // non-piercing) — the marching fallback keeps ownership.
                if trace {
                    eprintln!(
                        "[bool]     cyl_cyl_transversal: full_oval declined (branch {branch}): {e:?} → marcher"
                    );
                }
                return Ok(None);
            }
        };
        if trace && branch > 0.0 {
            eprintln!(
                "[bool]     cyl_cyl_transversal: MATCH — carrier r={} axis={:?}, resolved r={} axis={:?}",
                carrier.radius, carrier.axis, resolved.radius, resolved.axis
            );
        }

        // Pre-split points at the quarter parameters: exact curve
        // evaluations, so both operand walls resolve the SAME VertexId per
        // point and every arc's param endpoint evaluates exactly to its
        // shared vertex (no sampling residual past the weld).
        let mut crossings = Vec::with_capacity(4);
        for k in 0..4 {
            let t = k as f64 * 0.25;
            let p = quartic.point_at(t).map_err(|e| {
                OperationError::InvalidGeometry(format!(
                    "cyl-cyl quartic pre-split point eval (t={t}): {e:?}"
                ))
            })?;
            crossings.push(p);
        }

        // The oval lies on BOTH cylinders (exact evaluation), so the
        // existing curve→cylinder UV sampling yields each operand's
        // parametric curve directly (dropped downstream; 3D drives).
        let params_carrier = compute_quartic_cylinder_parameters(&quartic, carrier)?;
        let params_resolved = compute_quartic_cylinder_parameters(&quartic, resolved)?;
        let (params_a, params_b) = if carrier_is_a {
            (params_carrier, params_resolved)
        } else {
            (params_resolved, params_carrier)
        };
        curves.push(SurfaceIntersectionCurve {
            curve: Box::new(quartic),
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings,
        });
    }
    Ok(Some(curves))
}

/// UV samples of a [`QsicCurve`] on a cylinder it lies on (mirror of
/// `compute_ellipse_cylinder_parameters`; 64 samples for the wavier quartic).
pub(super) fn compute_quartic_cylinder_parameters(
    quartic: &crate::primitives::qsic_curve::QsicCurve,
    cylinder: &crate::primitives::surface::Cylinder,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 64;
    for i in 0..NUM_SAMPLES {
        let t = (i as f64) / (NUM_SAMPLES as f64);
        let point = quartic.point_at(t)?;
        let (u, v) = cylinder.closest_point(&point, Tolerance::default())?;
        params.push((u, v));
    }
    Ok(params)
}

/// Analytic intersection of two PERPENDICULAR, EQUAL-radius cylinders whose axes
/// intersect — the Steinmetz/bicylinder configuration. Subtracting the two
/// cylinder equations gives the two diagonal bisector planes, each cutting an
/// exact ellipse: center = the axis-intersection point `I`, minor axis along the
/// common perpendicular `n̂ = â × b̂` (length `r`), major axis along `(â ± b̂)`
/// (length `r√2`). Returns `None` (→ marching fallback) when the pair is not this
/// special case (non-perpendicular, unequal radius, or skew axes).
fn cylinder_cylinder_perpendicular_equal_radius(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    use crate::primitives::curve::Ellipse;

    let a_axis = cyl_a.axis;
    let b_axis = cyl_b.axis;
    let trace = std::env::var("ROSHERA_BOOL_TRACE").is_ok();
    if trace {
        eprintln!(
            "[bool]     cyl_cyl_perp_eq: a_axis={a_axis:?} b_axis={b_axis:?} dot={:.4} ra={} rb={}",
            a_axis.dot(&b_axis),
            cyl_a.radius,
            cyl_b.radius
        );
    }
    // Perpendicular axes? (|cos θ| ≈ 0)
    if a_axis.dot(&b_axis).abs() > tolerance.parallel_threshold() {
        if trace {
            eprintln!("[bool]     cyl_cyl_perp_eq: NOT perpendicular → None");
        }
        return Ok(None);
    }
    // Equal radius?
    let r = cyl_a.radius;
    if (cyl_a.radius - cyl_b.radius).abs() > tolerance.distance() {
        if trace {
            eprintln!("[bool]     cyl_cyl_perp_eq: radii differ → None");
        }
        return Ok(None);
    }
    // Do the axes intersect? Closest approach of the two axis lines (â ⊥ b̂ makes
    // the normal equations decouple): s = d·â, t = −d·b̂, d = origin_b − origin_a.
    let d = cyl_b.origin - cyl_a.origin;
    let p_a = cyl_a.origin + a_axis * d.dot(&a_axis);
    let p_b = cyl_b.origin + b_axis * (-d.dot(&b_axis));
    if (p_a - p_b).magnitude() > tolerance.distance() {
        if trace {
            eprintln!(
                "[bool]     cyl_cyl_perp_eq: axes skew (dist={:.4}) → None",
                (p_a - p_b).magnitude()
            );
        }
        return Ok(None); // skew axes — not the bicylinder case
    }
    if trace {
        eprintln!("[bool]     cyl_cyl_perp_eq: MATCH → emitting 2 ellipses");
    }
    let center = (p_a + p_b) * 0.5;

    let n = a_axis.cross(&b_axis).normalize()?; // common perpendicular = minor dir
    let major_len = r * std::f64::consts::SQRT_2;
    let minor_len = r;

    // The two ellipses CROSS each other at their common minor-axis endpoints
    // `center ± r·n̂` (spec §0/§2 Defect C). Both ellipses share minor axis `n`
    // and centre, so both pass through these SAME two points — the shared
    // crossing vertices that Defect C registers on both operand walls. Carried
    // on every emitted saddle curve so `presplit_saddle_ellipse_crossings` can
    // split each ellipse there into shared-vertex arcs.
    let crossings = vec![center + n * minor_len, center - n * minor_len];

    let mut curves = Vec::with_capacity(2);
    for sign in [1.0f64, -1.0f64] {
        let major_dir = (a_axis + b_axis * sign).normalize()?;
        let ellipse = Ellipse::new(center, major_dir, n, major_len, minor_len)?;
        // The ellipse lies on BOTH cylinders (it is their intersection), so the
        // existing ellipse→cylinder UV mapping yields each operand's parametric
        // curve directly.
        let params_a = compute_ellipse_cylinder_parameters(&ellipse, cyl_a)?;
        let params_b = compute_ellipse_cylinder_parameters(&ellipse, cyl_b)?;
        curves.push(SurfaceIntersectionCurve {
            curve: Box::new(ellipse),
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: crossings.clone(),
        });
    }
    Ok(Some(curves))
}

/// Check if two cylinders are coaxial (same axis)
fn cylinders_are_coaxial(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> bool {
    // Check if axes are parallel: |axis_a × axis_b| = sin(θ) for unit axes.
    let axis_cross = cyl_a.axis.cross(&cyl_b.axis);
    if axis_cross.magnitude() > tolerance.parallel_threshold() {
        return false;
    }

    // Check if origins lie on the same line
    let origin_diff = cyl_b.origin - cyl_a.origin;
    let cross_with_axis = origin_diff.cross(&cyl_a.axis);
    cross_with_axis.magnitude() < tolerance.distance()
}

/// Check if two cylinders have parallel axes but different lines
fn cylinders_are_parallel(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> bool {
    // |axis_a × axis_b| = sin(θ) for unit axes; parallel ⇔ sin(θ) ≈ 0.
    let axis_cross = cyl_a.axis.cross(&cyl_b.axis);
    axis_cross.magnitude() < tolerance.parallel_threshold()
}

/// Handle coaxial cylinders
fn handle_coaxial_cylinders(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Coaxial cylinders can intersect in circles or not at all
    let radius_diff = (cyl_a.radius - cyl_b.radius).abs();

    if radius_diff < tolerance.distance() {
        // Same radius - coincident cylinders (infinite intersection)
        // Return empty as this case is handled differently in boolean ops
        return Ok(vec![]);
    }

    // Different radii - no intersection for coaxial cylinders
    Ok(vec![])
}

/// Handle parallel cylinders
fn handle_parallel_cylinders(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Calculate distance between cylinder axes
    let origin_diff = cyl_b.origin - cyl_a.origin;
    let axis_distance = origin_diff.cross(&cyl_a.axis).magnitude();
    let sum_radii = cyl_a.radius + cyl_b.radius;

    if axis_distance > sum_radii + tolerance.distance() {
        // No intersection - cylinders are too far apart
        return Ok(vec![]);
    }

    if axis_distance + tolerance.distance() < (cyl_a.radius - cyl_b.radius).abs() {
        // No intersection - one cylinder is inside the other
        return Ok(vec![]);
    }

    if (axis_distance - sum_radii).abs() < tolerance.distance() {
        // External tangency - single line of contact
        return create_cylinder_tangent_line(cyl_a, cyl_b, axis_distance, true);
    }

    if (axis_distance - (cyl_a.radius - cyl_b.radius).abs()).abs() < tolerance.distance() {
        // Internal tangency - single line of contact
        return create_cylinder_tangent_line(cyl_a, cyl_b, axis_distance, false);
    }

    // Two lines of intersection
    create_parallel_cylinder_intersection_lines(cyl_a, cyl_b, axis_distance)
}

/// Create tangent line for cylinder intersection.
///
/// Validates that `axis_distance` is consistent with the requested
/// tangency mode: external tangency (`r_a + r_b`) or internal tangency
/// (`|r_a - r_b|`). A mismatch means the caller dispatched to the wrong
/// case and the resulting tangent line would be geometrically wrong.
fn create_cylinder_tangent_line(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    axis_distance: f64,
    external: bool,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Tangency consistency: external touches at r_a + r_b, internal at
    // |r_a - r_b|. Allow a generous 1% slack so callers passing slightly
    // perturbed numerics aren't rejected, but reject hard mismatches.
    let expected = if external {
        cyl_a.radius + cyl_b.radius
    } else {
        (cyl_a.radius - cyl_b.radius).abs()
    };
    let slack = expected.abs().max(1.0) * 1e-2;
    if (axis_distance - expected).abs() > slack {
        return Err(OperationError::InvalidGeometry(format!(
            "create_cylinder_tangent_line: axis_distance {:.6} does not match \
             {} tangency target {:.6} (slack {:.3e})",
            axis_distance,
            if external { "external" } else { "internal" },
            expected,
            slack,
        )));
    }

    // Find the point of tangency
    let origin_diff = cyl_b.origin - cyl_a.origin;
    let radial_dir = origin_diff.cross(&cyl_a.axis).normalize()?;

    let contact_offset = if external {
        radial_dir * cyl_a.radius
    } else {
        radial_dir
            * (if cyl_a.radius > cyl_b.radius {
                cyl_a.radius
            } else {
                -cyl_a.radius
            })
    };

    let contact_point = cyl_a.origin + contact_offset;

    // Create line along cylinder axis
    use crate::primitives::curve::Line;
    let extent = 1000.0; // Large extent
    let start_point = contact_point - cyl_a.axis * extent;
    let end_point = contact_point + cyl_a.axis * extent;

    let line = Line::new(start_point, end_point);

    // Create parametric representations
    let params_a = compute_line_cylinder_parameters(&line, cyl_a)?;
    let params_b = compute_line_cylinder_parameters(&line, cyl_b)?;

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(line),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    };

    Ok(vec![curve])
}

/// Create intersection lines for parallel cylinders
fn create_parallel_cylinder_intersection_lines(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    axis_distance: f64,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Calculate intersection geometry using circle-circle intersection in the cross-section
    let origin_diff = cyl_b.origin - cyl_a.origin;
    let radial_dir = origin_diff.cross(&cyl_a.axis).normalize()?;
    let connecting_dir = origin_diff - cyl_a.axis * origin_diff.dot(&cyl_a.axis);
    let connecting_unit = connecting_dir.normalize()?;

    // Solve for intersection points using law of cosines
    let r1 = cyl_a.radius;
    let r2 = cyl_b.radius;
    let d = axis_distance;

    // Distance from cylinder A center to intersection points
    let x = (d * d + r1 * r1 - r2 * r2) / (2.0 * d);
    let y = ((r1 + r2 + d) * (-r1 + r2 + d) * (r1 - r2 + d) * (r1 + r2 - d)).sqrt() / (2.0 * d);

    if y.is_nan() || y < 0.0 {
        return Ok(vec![]); // No real intersection
    }

    // Calculate intersection points
    let center_to_intersect = connecting_unit * x;
    let perpendicular = radial_dir * y;

    let intersect1 = cyl_a.origin + center_to_intersect + perpendicular;
    let intersect2 = cyl_a.origin + center_to_intersect - perpendicular;

    let mut curves = Vec::new();

    // Create two intersection lines
    for &point in &[intersect1, intersect2] {
        use crate::primitives::curve::Line;
        let extent = 1000.0;
        let start = point - cyl_a.axis * extent;
        let end = point + cyl_a.axis * extent;
        let line = Line::new(start, end);

        let params_a = compute_line_cylinder_parameters(&line, cyl_a)?;
        let params_b = compute_line_cylinder_parameters(&line, cyl_b)?;

        curves.push(SurfaceIntersectionCurve {
            curve: Box::new(line),
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: Vec::new(),
        });
    }

    Ok(curves)
}

/// Solve general cylinder intersection (non-parallel axes).
///
/// The marching solver operates in world coordinates directly, so no
/// pre-alignment transform is required.
fn solve_general_cylinder_intersection(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    march_cylinder_intersection_curves(cyl_a, cyl_b, tolerance)
}

/// March along intersection curves for general cylinder case
fn march_cylinder_intersection_curves(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Use the general marching algorithm with cylinder-specific optimizations
    let mut curves = Vec::new();

    // Find initial points by sampling along characteristic curves
    let initial_points = find_cylinder_intersection_seeds(cyl_a, cyl_b, tolerance)?;

    // March from each seed point
    for seed in initial_points {
        if let Some(curve) = march_from_point_cylinders(cyl_a, cyl_b, seed, tolerance)? {
            curves.push(curve);
        }
    }

    // Merge connected curves
    let merged = merge_connected_curves(curves, tolerance)?;

    Ok(merged)
}

/// Find seed points for cylinder intersection marching
fn find_cylinder_intersection_seeds(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> OperationResult<Vec<IntersectionPoint>> {
    let mut seeds = Vec::new();

    // Sample along parameter curves of both cylinders
    const ANGULAR_SAMPLES: usize = 16;
    const HEIGHT_SAMPLES: usize = 10;

    // Derive height extent from cylinder bounds instead of hardcoding
    let extent_a = cyl_a
        .height_limits
        .map(|h| (h[1] - h[0]).abs())
        .unwrap_or(cyl_a.radius * 10.0);
    let extent_b = cyl_b
        .height_limits
        .map(|h| (h[1] - h[0]).abs())
        .unwrap_or(cyl_b.radius * 10.0);
    let height_extent = extent_a.max(extent_b).max(1.0);

    for i in 0..ANGULAR_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (ANGULAR_SAMPLES as f64);

        for j in 0..HEIGHT_SAMPLES {
            let height =
                -height_extent + (2.0 * height_extent * j as f64) / (HEIGHT_SAMPLES - 1) as f64;

            // Point on cylinder A
            let point_a = cyl_a.origin
                + cyl_a.axis * height
                + (cyl_a.ref_dir * angle.cos() + cyl_a.axis.cross(&cyl_a.ref_dir) * angle.sin())
                    * cyl_a.radius;

            // Find closest point on cylinder B
            if let Ok((u_b, v_b)) = cyl_b.closest_point(&point_a, *tolerance) {
                if let Ok(point_b) = cyl_b.point_at(u_b, v_b) {
                    let distance = (point_a - point_b).magnitude();
                    if distance < tolerance.distance() {
                        // Found intersection point
                        let midpoint = (point_a + point_b) * 0.5;

                        // Convert back to parameter space
                        let (u_a, v_a) = cyl_a.closest_point(&midpoint, *tolerance)?;

                        seeds.push(IntersectionPoint {
                            position: midpoint,
                            params_a: (u_a, v_a),
                            params_b: (u_b, v_b),
                        });
                    }
                }
            }
        }
    }

    Ok(seeds)
}

/// March from point specifically for cylinder intersections
fn march_from_point_cylinders(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    start: IntersectionPoint,
    tolerance: &Tolerance,
) -> OperationResult<Option<SurfaceIntersectionCurve>> {
    // Use the general marching but with cylinder-specific tangent computation
    let mut points = vec![start.clone()];
    let mut params_a = vec![start.params_a];
    let mut params_b = vec![start.params_b];

    let step_size = tolerance.distance() * 10.0; // Adaptive step size

    // March in both directions
    for &direction in &[1.0, -1.0] {
        let mut current = start.clone();

        for _step in 0..1000 {
            // Maximum steps to prevent infinite loops
            // Compute tangent direction for cylinders
            let tangent = compute_cylinder_intersection_tangent(cyl_a, cyl_b, &current)?;

            if tangent.magnitude() < tolerance.distance() {
                break; // Degenerate case
            }

            // Take step
            let next_pos = current.position + tangent.normalize()? * step_size * direction;

            // Project back onto both cylinders and find intersection
            let (u_a, v_a) = cyl_a.closest_point(&next_pos, *tolerance)?;
            let (u_b, v_b) = cyl_b.closest_point(&next_pos, *tolerance)?;

            let point_a = cyl_a.point_at(u_a, v_a)?;
            let point_b = cyl_b.point_at(u_b, v_b)?;

            let distance = (point_a - point_b).magnitude();
            if distance > tolerance.distance() * 2.0 {
                break; // Lost the intersection
            }

            let next_point = (point_a + point_b) * 0.5;

            let next = IntersectionPoint {
                position: next_point,
                params_a: (u_a, v_a),
                params_b: (u_b, v_b),
            };

            if direction > 0.0 {
                points.push(next.clone());
                params_a.push((u_a, v_a));
                params_b.push((u_b, v_b));
            } else {
                points.insert(0, next.clone());
                params_a.insert(0, (u_a, v_a));
                params_b.insert(0, (u_b, v_b));
            }

            current = next;
        }
    }

    if points.len() < 2 {
        return Ok(None);
    }

    // Create curve from points
    let curve = fit_curve_to_points(&points, tolerance)?;

    Ok(Some(SurfaceIntersectionCurve {
        curve,
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    }))
}

/// Compute tangent for cylinder intersection
fn compute_cylinder_intersection_tangent(
    cyl_a: &crate::primitives::surface::Cylinder,
    cyl_b: &crate::primitives::surface::Cylinder,
    point: &IntersectionPoint,
) -> OperationResult<Vector3> {
    // Get surface normals at intersection point
    let eval_a = cyl_a.evaluate_full(point.params_a.0, point.params_a.1)?;
    let eval_b = cyl_b.evaluate_full(point.params_b.0, point.params_b.1)?;

    // Tangent is perpendicular to both normals
    let tangent = eval_a.normal.cross(&eval_b.normal);

    Ok(tangent)
}
