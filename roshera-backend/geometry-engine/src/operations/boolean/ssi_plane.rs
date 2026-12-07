use super::*;

/// Analytical plane-plane intersection
/// Returns a straight line if planes intersect, empty if parallel
pub(super) fn plane_plane_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Get plane equations: n·(p - p0) = 0
    // For simplicity, evaluate at origin to get normals
    let eval_a = surface_a.evaluate_full(0.0, 0.0)?;
    let eval_b = surface_b.evaluate_full(0.0, 0.0)?;

    let normal_a = eval_a.normal;
    let normal_b = eval_b.normal;
    let point_a = eval_a.position;
    let point_b = eval_b.position;

    // Check if planes are parallel
    // For unit normals, |n_a × n_b| = sin(θ); compare against sin(angle_tol).
    let cross_product = normal_a.cross(&normal_b);
    if cross_product.magnitude() < tolerance.parallel_threshold() {
        // Planes are parallel - check if coincident
        let distance = (point_b - point_a).dot(&normal_a);
        if distance.abs() < tolerance.distance() {
            // Coincident planes: the "intersection" is a 2D region, not a curve.
            // Returning an empty curve list here silently hides a boolean-op
            // failure mode. Surface this to the caller as an explicit error so
            // downstream code can route to an imprint/merge path.
            return Err(OperationError::CoplanarFaces(
                "plane-plane intersection: surfaces are coincident \
                 (boolean requires imprint-then-merge, not curve intersection)"
                    .to_string(),
            ));
        } else {
            // Parallel but distinct - no intersection
            return Ok(vec![]);
        }
    }

    // Find intersection line direction (perpendicular to both normals)
    let line_direction = cross_product.normalize()?;

    // Find a point on the intersection line using the method of least squares
    // We need to solve the system:
    // normal_a · (point - point_a) = 0
    // normal_b · (point - point_b) = 0
    // This gives us two equations in three unknowns, so we choose the point
    // closest to the origin (or minimize one coordinate)

    let n1 = normal_a;
    let n2 = normal_b;
    let d1 = n1.dot(&point_a);
    let d2 = n2.dot(&point_b);

    // Find point on line by solving 2x3 system
    let line_point = find_line_plane_intersection_point(n1, d1, n2, d2)?;

    // Create intersection curve with parametric representation
    let curve = create_line_intersection_curve(line_point, line_direction, surface_a, surface_b)?;

    Ok(vec![curve])
}

/// Find a point on the intersection line of two planes
fn find_line_plane_intersection_point(
    n1: Vector3,
    d1: f64,
    n2: Vector3,
    d2: f64,
) -> OperationResult<Point3> {
    // We have:
    // n1 · p = d1
    // n2 · p = d2
    // We want to find p minimizing |p|²

    // This is equivalent to solving:
    // [n1; n2] * p = [d1; d2]
    // Using pseudoinverse: p = (A^T A)^(-1) A^T b

    // A^T A matrix (row-major input to Matrix3::new)
    let a_transpose_a = Matrix3::new(
        n1.x * n1.x + n2.x * n2.x,
        n1.x * n1.y + n2.x * n2.y,
        n1.x * n1.z + n2.x * n2.z,
        n1.y * n1.x + n2.y * n2.x,
        n1.y * n1.y + n2.y * n2.y,
        n1.y * n1.z + n2.y * n2.z,
        n1.z * n1.x + n2.z * n2.x,
        n1.z * n1.y + n2.z * n2.y,
        n1.z * n1.z + n2.z * n2.z,
    );

    let a_transpose_b = Vector3::new(
        n1.x * d1 + n2.x * d2,
        n1.y * d1 + n2.y * d2,
        n1.z * d1 + n2.z * d2,
    );

    // Solve system using direct inversion
    match a_transpose_a.inverse() {
        Ok(inv) => Ok(inv.transform_vector(&a_transpose_b)),
        Err(_) => {
            // Fallback: choose point by setting one coordinate to zero
            // Choose coordinate with smallest normal component
            let abs_n1 = Vector3::new(n1.x.abs(), n1.y.abs(), n1.z.abs());
            let abs_n2 = Vector3::new(n2.x.abs(), n2.y.abs(), n2.z.abs());
            let min_sum = Vector3::new(
                abs_n1.x + abs_n2.x,
                abs_n1.y + abs_n2.y,
                abs_n1.z + abs_n2.z,
            );

            if min_sum.x <= min_sum.y && min_sum.x <= min_sum.z {
                // Set x = 0, solve for y, z
                let det = n1.y * n2.z - n1.z * n2.y;
                if det.abs() < 1e-10 {
                    return Err(OperationError::NumericalError(
                        "Degenerate plane intersection".to_string(),
                    ));
                }
                let y = (d1 * n2.z - d2 * n1.z) / det;
                let z = (n1.y * d2 - n2.y * d1) / det;
                Ok(Point3::new(0.0, y, z))
            } else if min_sum.y <= min_sum.z {
                // Set y = 0, solve for x, z
                let det = n1.x * n2.z - n1.z * n2.x;
                if det.abs() < 1e-10 {
                    return Err(OperationError::NumericalError(
                        "Degenerate plane intersection".to_string(),
                    ));
                }
                let x = (d1 * n2.z - d2 * n1.z) / det;
                let z = (n1.x * d2 - n2.x * d1) / det;
                Ok(Point3::new(x, 0.0, z))
            } else {
                // Set z = 0, solve for x, y
                let det = n1.x * n2.y - n1.y * n2.x;
                if det.abs() < 1e-10 {
                    return Err(OperationError::NumericalError(
                        "Degenerate plane intersection".to_string(),
                    ));
                }
                let x = (d1 * n2.y - d2 * n1.y) / det;
                let y = (n1.x * d2 - n2.x * d1) / det;
                Ok(Point3::new(x, y, 0.0))
            }
        }
    }
}

/// Create intersection curve from line point and direction
fn create_line_intersection_curve(
    line_point: Point3,
    line_direction: Vector3,
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
) -> OperationResult<SurfaceIntersectionCurve> {
    use crate::primitives::curve::Line;

    // Derive extent from surfaces' parameter bounds rather than hardcoding.
    // For bounded surfaces (finite faces), this gives a tight extent.
    // For unbounded surfaces (infinite planes), `parameter_bounds()` returns
    // `(-∞, +∞)` — a literal infinity. Capping at MAX_LINE_EXTENT keeps the
    // resulting `Line` finite so downstream samplers (e.g.
    // `find_curve_curve_closest_point`) get useful sample density. The
    // authoritative fix for planar faces is `trim_line_to_planar_face` in
    // `intersect_faces`; this cap is the fallback for non-planar faces or
    // non-Line cutting curves that that clipper does not yet handle.
    const MAX_LINE_EXTENT: f64 = 1.0e6;
    // Span the cutting line over each surface's WORLD-SPACE extent, not its
    // parameter-range delta. A planar extrusion wall is a RuledSurface whose
    // parameter_bounds are NORMALISED (0,1)×(0,1) — delta 1, floored to 10 —
    // even though the wall is tens of units tall in world space. Using that
    // tiny delta drew the plane-plane line far too short, so a wall∩wall
    // transverse crossing's true exit fell beyond the line's [0,1] domain and
    // the face clip CLAMPED it, truncating the intersection to part-height →
    // an open seam (the offset-prism chained-union bug #33). Evaluating the
    // (clamped) domain corners recovers the true 3D size; infinite planes
    // clamp to MAX_LINE_EXTENT exactly as before.
    let world_extent = |s: &dyn Surface| -> f64 {
        let ((u0, u1), (v0, v1)) = s.parameter_bounds();
        let c = MAX_LINE_EXTENT;
        let (u0, u1) = (u0.clamp(-c, c), u1.clamp(-c, c));
        let (v0, v1) = (v0.clamp(-c, c), v1.clamp(-c, c));
        let pts: Vec<Point3> = [(u0, v0), (u1, v0), (u1, v1), (u0, v1)]
            .iter()
            .filter_map(|&(u, v)| s.evaluate_full(u, v).ok().map(|e| e.position))
            .collect();
        let mut max_d = 0.0_f64;
        for i in 0..pts.len() {
            for j in (i + 1)..pts.len() {
                max_d = max_d.max((pts[i] - pts[j]).magnitude());
            }
        }
        max_d
    };
    let bounds_a = surface_a.parameter_bounds();
    let bounds_b = surface_b.parameter_bounds();
    let extent_a = world_extent(surface_a);
    let extent_b = world_extent(surface_b);
    // Floor at 10.0 for degenerate bounds; cap unbounded (infinite plane) surfaces.
    let line_extent = extent_a.max(extent_b).clamp(10.0, MAX_LINE_EXTENT);

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]     create_line_intersection_curve: bounds_a={bounds_a:?} bounds_b={bounds_b:?} extent_a={extent_a:.3} extent_b={extent_b:.3} line_extent={line_extent:.3} type_a={} type_b={}",
            surface_a.type_name(),
            surface_b.type_name()
        );
    }

    let start_point = line_point - line_direction * line_extent;
    let end_point = line_point + line_direction * line_extent;

    let line_curve = Line::new(start_point, end_point);

    // Create parametric representations on both surfaces
    let params_a =
        compute_line_surface_parameters(surface_a, line_point, line_direction, line_extent)?;
    let params_b =
        compute_line_surface_parameters(surface_b, line_point, line_direction, line_extent)?;

    Ok(SurfaceIntersectionCurve {
        curve: Box::new(line_curve),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    })
}

/// Compute surface parameters for points along a line
fn compute_line_surface_parameters(
    surface: &dyn Surface,
    line_point: Point3,
    line_direction: Vector3,
    extent: f64,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 20;

    for i in 0..=NUM_SAMPLES {
        let t = -extent + (2.0 * extent * i as f64) / NUM_SAMPLES as f64;
        let point = line_point + line_direction * t;

        // Find closest point on surface (should be exact for planes)
        match surface.closest_point(&point, Tolerance::default()) {
            Ok((u, v)) => params.push((u, v)),
            Err(_) => {
                // Use parameter bounds as fallback
                let bounds = surface.parameter_bounds();
                let u = bounds.0 .0 + (bounds.0 .1 - bounds.0 .0) * 0.5;
                let v = bounds.1 .0 + (bounds.1 .1 - bounds.1 .0) * 0.5;
                params.push((u, v));
            }
        }
    }

    Ok(params)
}

/// Analytical plane-cylinder intersection.
///
/// Returns a Vec of intersection curves classified by the relative angle
/// between the plane normal and the cylinder axis:
/// - parallel (|n · a| ≈ 0): two parallel lines (or zero if plane misses)
/// - perpendicular (|n · a| ≈ 1): a circle
/// - oblique: an ellipse bounded to the cylinder's extents
pub(super) fn plane_cylinder_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Identify the cylinder by DOWNCAST, not by surface_type(): the plane
    // side may be any geometrically-planar surface — in particular a flat
    // RuledSurface extrusion wall (a faceted cutter facet), which the
    // dispatcher's `analytical_surface_kind` correctly classifies as Planar
    // but whose surface_type() is RuledSurface, not Plane. The strict
    // surface_type()==Plane guard used to reject those with a spurious
    // "Invalid surface types" error (KNOWN_BUGS #40). The plane is consumed
    // only via `evaluate_full` (point + normal), which is valid for any flat
    // surface; only the cylinder needs its concrete type (axis/radius).
    let (plane, cylinder) = if surface_b
        .as_any()
        .is::<crate::primitives::surface::Cylinder>()
    {
        (surface_a, surface_b)
    } else if surface_a
        .as_any()
        .is::<crate::primitives::surface::Cylinder>()
    {
        (surface_b, surface_a)
    } else {
        // The dispatcher classified one surface as cylinder-KIND geometrically
        // (e.g. a cylinder-shaped NURBS / blend fillet face) but it is not the
        // concrete analytic `Cylinder`, so we can't extract axis/radius. Fall
        // back to the general marching solver — which works on any surface
        // pair — rather than failing the whole boolean (KNOWN_BUGS #40).
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    // Get plane properties
    let plane_eval = plane.evaluate_full(0.0, 0.0)?;
    let plane_normal = plane_eval.normal;
    let plane_point = plane_eval.position;

    // Accept a real Cylinder OR an equivalent-cylinder fillet face (see
    // `as_cylinder`) — so a plane can be intersected against a filleted body's
    // cylindrical fillet faces without the concrete-type downcast crashing.
    // Bind owned, reborrow so downstream `&Cylinder` consumers are unchanged.
    let cylinder_owned = as_cylinder(cylinder)
        .ok_or_else(|| OperationError::InternalError("Failed to downcast cylinder".to_string()))?;
    let cylinder_impl = &cylinder_owned;

    let cyl_axis = cylinder_impl.axis;
    let cyl_origin = cylinder_impl.origin;
    let cyl_radius = cylinder_impl.radius;

    // Plane orientation relative to cylinder axis:
    //   axis_dot_normal = cyl_axis · plane_normal
    //   angle_cos       = |cos θ|, θ between axis and plane normal.
    // Mapping to plane orientation:
    //   axis ⊥ normal  (angle_cos ≈ 0) ⇔ plane PARALLEL to axis      → 2 lines / chord
    //   axis ∥ normal  (angle_cos ≈ 1) ⇔ plane PERPENDICULAR to axis → circle
    //   otherwise                                                      → ellipse
    let axis_dot_normal = cyl_axis.dot(&plane_normal);
    let angle_cos = axis_dot_normal.abs();

    // Signed offset from the cylinder origin (= base center) to the plane
    // along the plane's normal. Used two different ways below:
    //   * In the parallel branch, |plane_offset_signed| is the perpendicular
    //     distance from the (line-shaped) axis to the plane — this is the
    //     "radius vs distance" chord criterion.
    //   * In the perpendicular/oblique branch, divided by axis_dot_normal it
    //     gives the axis parameter where the plane meets the cylinder axis,
    //     which is what the finite-cylinder height check needs.
    let plane_offset_signed = (plane_point - cyl_origin).dot(&plane_normal);

    if angle_cos < tolerance.parallel_threshold() {
        // PARALLEL — chord criterion: |distance(axis, plane)| ≤ radius.
        // Previously this guard sat OUTSIDE the branch dispatch and rejected
        // every plane whose origin-projection exceeded the radius, including
        // box top/bottom faces that legitimately cut the cylinder side as a
        // circle. That is the bug behind "Cylinder-Plane(6p,0c)" in stage-1
        // diagnostics: 6 box×cyl-side pairs producing zero curves silently.
        let axis_to_plane_dist = plane_offset_signed.abs();
        if axis_to_plane_dist > cyl_radius + tolerance.distance() {
            return Ok(vec![]);
        }
        if axis_to_plane_dist < tolerance.distance() {
            // Plane passes through cylinder axis — two diametral lines.
            create_cylinder_axis_intersection_lines(cylinder_impl, &plane_normal, plane_point)
        } else {
            // Plane parallel to axis but offset — two parallel chord lines.
            create_cylinder_parallel_intersection_lines(cylinder_impl, plane_normal, plane_point)
        }
    } else {
        // PERPENDICULAR or OBLIQUE — the infinite plane always meets the
        // infinite cylinder. For finite cylinders (height_limits set), reject
        // only when the plane misses the cylinder's height extent entirely.
        //
        //   axis_param = (plane_offset_signed) / (axis_dot_normal)
        // is the axis parameter (relative to cyl_origin) where the plane
        // crosses the cylinder axis.
        //
        // Perpendicular plane intersects the cylinder side as a flat circle
        // at axis_param, so the axial extent of the intersection curve is 0.
        //
        // Oblique plane intersects the (infinite) cylinder side as an
        // ellipse whose axial half-extent is r·|cos(plane-vs-axis-angle)|·
        // /|sin(plane-vs-axis-angle)| = r·√(1−cos²θ)/cos θ where θ is the
        // axis–normal angle (so cos θ = angle_cos). Substituting:
        //   half_extent = r · √(1 − angle_cos²) / angle_cos
        // For angle_cos → 1 this collapses to the circle (extent → 0); for
        // angle_cos → 0 this diverges (which is fine — the parallel branch
        // takes over before that point per `parallel_threshold`).
        if let Some([h_min, h_max]) = cylinder_impl.height_limits {
            let axis_param = plane_offset_signed / axis_dot_normal;
            let half_extent = if angle_cos >= 1.0 - 1e-15 {
                0.0
            } else {
                cyl_radius * (1.0 - angle_cos * angle_cos).sqrt() / angle_cos
            };
            if axis_param + half_extent < h_min - tolerance.distance()
                || axis_param - half_extent > h_max + tolerance.distance()
            {
                return Ok(vec![]);
            }
        }

        if (1.0 - angle_cos).abs() < tolerance.aligned_threshold() {
            // Plane perpendicular to cylinder axis — circular intersection.
            create_cylinder_perpendicular_intersection_circle(
                cylinder_impl,
                plane_normal,
                plane_point,
            )
        } else {
            // Oblique — elliptical intersection.
            create_cylinder_oblique_intersection_ellipse(
                cylinder_impl,
                plane_normal,
                plane_point,
                angle_cos,
            )
        }
    }
}

/// Create intersection lines when plane passes through cylinder axis
fn create_cylinder_axis_intersection_lines(
    cylinder: &crate::primitives::surface::Cylinder,
    plane_normal: &Vector3,
    plane_point: Point3,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // When plane passes through cylinder axis, intersection is two parallel lines
    // Find direction perpendicular to both axis and plane normal
    let line_dir = cylinder.axis.cross(plane_normal).normalize()?;

    // Find points on cylinder surface where the lines intersect
    let offset = line_dir * cylinder.radius;
    let line1_point = cylinder.origin + offset;
    let line2_point = cylinder.origin - offset;

    // Project these points onto the plane to ensure exact intersection
    let line1_proj = line1_point - *plane_normal * (line1_point - plane_point).dot(plane_normal);
    let line2_proj = line2_point - *plane_normal * (line2_point - plane_point).dot(plane_normal);

    let mut curves = Vec::new();

    // Create first line
    curves.push(create_line_intersection_curve_bounded(
        line1_proj,
        cylinder.axis,
        cylinder,
        plane_normal,
        plane_point,
    )?);

    // Create second line
    curves.push(create_line_intersection_curve_bounded(
        line2_proj,
        cylinder.axis,
        cylinder,
        plane_normal,
        plane_point,
    )?);

    Ok(curves)
}

/// Create intersection lines when plane is parallel to cylinder axis
pub(super) fn create_cylinder_parallel_intersection_lines(
    cylinder: &crate::primitives::surface::Cylinder,
    plane_normal: Vector3,
    plane_point: Point3,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Direction from the axis toward the plane. This MUST be the plane's
    // NORMAL direction (projected perpendicular to the axis and signed
    // toward the plane) — NOT the radial component of
    // (plane_point − origin): `plane_point` is the plane surface's
    // uv-origin, an arbitrary point ON the plane, so its radial component
    // carries an arbitrary tangential offset that rotates BOTH chord
    // generators off the plane. Box x=1 face vs offset cylinder produced
    // generator lines at θ≈2.6°/−64.5° instead of ±33.6°; clip-to-face
    // then dropped them as out-of-face and the box face never split
    // (offset-through ∖ lost the whole x=1 face, −36.8% volume).
    let n_perp = (plane_normal - cylinder.axis * plane_normal.dot(&cylinder.axis)).normalize()?;
    let d_signed = (plane_point - cylinder.origin).dot(&n_perp);
    let radial_dir = if d_signed >= 0.0 { n_perp } else { -n_perp };
    let tangent_dir = cylinder.axis.cross(&radial_dir);

    // Chord half-angle from the perpendicular axis→plane distance measured
    // along n_perp (the geometrically exact value; the caller's chord
    // criterion distance matches it up to the near-parallel tolerance band).
    // The caller admits planes within the tangency tolerance of the radius,
    // where the ratio can be a hair past 1: that is TANGENT (one generator,
    // two coincident chord lines -- what the tangency witness relies on),
    // not NaN. Beyond the tolerance the caller has already returned no
    // intersection.
    let chord_half_angle = (d_signed.abs() / cylinder.radius).min(1.0).acos();

    // Calculate intersection points
    let cos_angle = chord_half_angle.cos();
    let sin_angle = chord_half_angle.sin();

    let offset1 = radial_dir * cos_angle + tangent_dir * sin_angle;
    let offset2 = radial_dir * cos_angle - tangent_dir * sin_angle;

    let line1_point = cylinder.origin + offset1 * cylinder.radius;
    let line2_point = cylinder.origin + offset2 * cylinder.radius;

    let mut curves = Vec::new();

    // Create first line
    curves.push(create_line_intersection_curve_bounded(
        line1_point,
        cylinder.axis,
        cylinder,
        &plane_normal,
        plane_point,
    )?);

    // Create second line
    curves.push(create_line_intersection_curve_bounded(
        line2_point,
        cylinder.axis,
        cylinder,
        &plane_normal,
        plane_point,
    )?);

    Ok(curves)
}

/// Create intersection circle when plane is perpendicular to cylinder axis
fn create_cylinder_perpendicular_intersection_circle(
    cylinder: &crate::primitives::surface::Cylinder,
    plane_normal: Vector3,
    plane_point: Point3,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Find intersection point of plane with cylinder axis
    let axis_param = (plane_point - cylinder.origin).dot(&cylinder.axis);
    let circle_center = cylinder.origin + cylinder.axis * axis_param;

    // Create circle curve
    use crate::primitives::curve::Circle;
    let circle = Circle::new(circle_center, plane_normal, cylinder.radius)?;

    // Create parametric representations
    let params_a = compute_circle_plane_parameters(&circle, plane_point, plane_normal)?;
    let params_b = compute_circle_cylinder_parameters(&circle, cylinder)?;

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(circle),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    };

    Ok(vec![curve])
}

/// Create intersection ellipse for oblique plane-cylinder intersection
fn create_cylinder_oblique_intersection_ellipse(
    cylinder: &crate::primitives::surface::Cylinder,
    plane_normal: Vector3,
    plane_point: Point3,
    angle_cos: f64,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // For oblique intersection, we get an ellipse
    // The ellipse lies in the intersection plane

    // Find ellipse center (intersection of plane with cylinder axis)
    let t = (plane_point - cylinder.origin).dot(&plane_normal) / cylinder.axis.dot(&plane_normal);
    let ellipse_center = cylinder.origin + cylinder.axis * t;

    // Calculate ellipse parameters
    let major_axis = cylinder.radius / angle_cos; // Semi-major axis length
    let minor_axis = cylinder.radius; // Semi-minor axis length

    // Find ellipse axes directions
    let axis_proj_on_plane = cylinder.axis - plane_normal * cylinder.axis.dot(&plane_normal);
    let major_axis_dir = axis_proj_on_plane.normalize()?;
    let minor_axis_dir = plane_normal.cross(&major_axis_dir).normalize()?;

    // Create ellipse curve
    use crate::primitives::curve::Ellipse;
    let ellipse = Ellipse::new(
        ellipse_center,
        major_axis_dir,
        minor_axis_dir,
        major_axis,
        minor_axis,
    )?;

    // Create parametric representations
    let params_a = compute_ellipse_plane_parameters(&ellipse, plane_point, plane_normal)?;
    let params_b = compute_ellipse_cylinder_parameters(&ellipse, cylinder)?;

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(ellipse),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    };

    Ok(vec![curve])
}

/// Create bounded line intersection curve
fn create_line_intersection_curve_bounded(
    point: Point3,
    direction: Vector3,
    cylinder: &crate::primitives::surface::Cylinder,
    plane_normal: &Vector3,
    plane_point: Point3,
) -> OperationResult<SurfaceIntersectionCurve> {
    use crate::primitives::curve::Line;

    // Span the line over the cylinder's ACTUAL axial extent, not a symmetric
    // range centered on `point`. `point` lies at the cylinder's axis-origin
    // level (the radial/tangential offset that produced it is ⊥ axis), and a
    // finite cylinder occupies axis-param [h_min, h_max] FROM the origin —
    // which for the production base-origin cylinder is [0, height], i.e. the
    // body lies entirely on one side of `point`. The previous symmetric
    // `point ± (h_max − h_min)/2` placed the line over [origin − h/2,
    // origin + h/2], truncating it at the cylinder midpoint whenever the
    // origin sits at one end — the off-axis wall-poke case, where the axis-
    // parallel +X wall cut a vertical line that stopped at z = 0 (the axial
    // midpoint) and left the imprint rectangle open, collapsing the split.
    let line = if let Some(height_limits) = cylinder.height_limits {
        let start_point = point + direction * height_limits[0];
        let end_point = point + direction * height_limits[1];
        Line::new(start_point, end_point)
    } else {
        let extent = cylinder.radius * 10.0; // Scale extent proportional to cylinder size
        Line::new(point - direction * extent, point + direction * extent)
    };

    // Create parametric representations
    let params_a = compute_line_surface_parameters_bounded(&line, plane_normal, plane_point)?;
    let params_b = compute_line_cylinder_parameters(&line, cylinder)?;

    Ok(SurfaceIntersectionCurve {
        curve: Box::new(line),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    })
}

// Helper functions for parametric computations.

/// Project a 3D point onto a plane's local UV coordinate system.
/// Uses the plane normal to build an orthonormal basis (U, V, N) and returns
/// the dot products of (point - origin) with U and V.
fn project_to_plane_uv(
    point: &Point3,
    plane_point: &Point3,
    plane_normal: &Vector3,
) -> OperationResult<(f64, f64)> {
    let basis = Matrix3::basis_from_z(plane_normal).map_err(|e| {
        OperationError::NumericalError(format!("Cannot build plane basis: {:?}", e))
    })?;
    let u_dir = basis.column(0);
    let v_dir = basis.column(1);
    let relative = *point - *plane_point;
    Ok((relative.dot(&u_dir), relative.dot(&v_dir)))
}

pub(super) fn compute_circle_plane_parameters(
    circle: &crate::primitives::curve::Circle,
    plane_point: Point3,
    plane_normal: Vector3,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;

    for i in 0..NUM_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (NUM_SAMPLES as f64);
        let point = circle.evaluate(angle)?;
        params.push(project_to_plane_uv(
            &point.position,
            &plane_point,
            &plane_normal,
        )?);
    }

    Ok(params)
}

pub(super) fn compute_circle_cylinder_parameters(
    circle: &crate::primitives::curve::Circle,
    cylinder: &crate::primitives::surface::Cylinder,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;

    for i in 0..NUM_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (NUM_SAMPLES as f64);
        let point = circle.evaluate(angle)?;

        // Convert to cylinder UV parameters
        let (u, v) = cylinder.closest_point(&point.position, Tolerance::default())?;
        params.push((u, v));
    }

    Ok(params)
}

pub(super) fn compute_circle_sphere_parameters(
    circle: &crate::primitives::curve::Circle,
    sphere: &crate::primitives::surface::Sphere,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;

    for i in 0..NUM_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (NUM_SAMPLES as f64);
        let point = circle.evaluate(angle)?;

        // Convert 3D point to sphere UV parameters
        // Sphere parametrization: u = azimuth (longitude), v = elevation (latitude)
        let relative = point.position - sphere.center;
        let r_xy = (relative.x * relative.x + relative.y * relative.y).sqrt();

        // Calculate azimuth angle (longitude)
        let u = relative.y.atan2(relative.x);

        // Calculate elevation angle (latitude)
        let v = relative.z.atan2(r_xy);

        params.push((u, v));
    }

    Ok(params)
}

fn compute_ellipse_plane_parameters(
    ellipse: &crate::primitives::curve::Ellipse,
    plane_point: Point3,
    plane_normal: Vector3,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;

    for i in 0..NUM_SAMPLES {
        let t = (i as f64) / (NUM_SAMPLES as f64);
        let point = ellipse.evaluate(t)?;
        params.push(project_to_plane_uv(
            &point.position,
            &plane_point,
            &plane_normal,
        )?);
    }

    Ok(params)
}

pub(super) fn compute_ellipse_cylinder_parameters(
    ellipse: &crate::primitives::curve::Ellipse,
    cylinder: &crate::primitives::surface::Cylinder,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;

    for i in 0..NUM_SAMPLES {
        let t = (i as f64) / (NUM_SAMPLES as f64);
        let point = ellipse.evaluate(t)?;

        let (u, v) = cylinder.closest_point(&point.position, Tolerance::default())?;
        params.push((u, v));
    }

    Ok(params)
}

fn compute_line_surface_parameters_bounded(
    line: &crate::primitives::curve::Line,
    plane_normal: &Vector3,
    plane_point: Point3,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 20;

    for i in 0..=NUM_SAMPLES {
        let t = i as f64 / NUM_SAMPLES as f64;
        let point = line.evaluate(t)?;
        params.push(project_to_plane_uv(
            &point.position,
            &plane_point,
            plane_normal,
        )?);
    }

    Ok(params)
}

pub(super) fn compute_line_cylinder_parameters(
    line: &crate::primitives::curve::Line,
    cylinder: &crate::primitives::surface::Cylinder,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 20;

    for i in 0..=NUM_SAMPLES {
        let t = i as f64 / NUM_SAMPLES as f64;
        let point = line.evaluate(t)?;

        let (u, v) = cylinder.closest_point(&point.position, Tolerance::default())?;
        params.push((u, v));
    }

    Ok(params)
}
