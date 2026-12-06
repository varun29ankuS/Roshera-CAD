use super::*;

/// Closed-form cone(lateral)–cylinder(lateral) intersection for a COAXIAL pair
/// (cone apex on the cylinder axis, axes parallel) — BOOL #7. A cone's radius is
/// monotonic along its axis (`r(v) = v·tan(α)`, v = axial distance from apex), so
/// it equals the cylinder radius `rc` at exactly ONE axial position
/// `v* = rc / tan(α)` → a single circle of radius `rc`. Emit it when v* lies in
/// the cone's extent AND the circle's axial position lies in the cylinder's
/// extent; otherwise the cone never reaches the wall there → empty (so an
/// enclosed cone routes to the void path, like cyl∖sphere). Non-coaxial cones
/// cut the cylinder in a general quartic with no closed form here → step-capped
/// marcher. Cone/cylinder CAPS are planar and dispatch to plane_* separately.
pub(super) fn cone_cylinder_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::{Cone, Cylinder};

    let (cone, cyl, cone_is_a) = if let (Some(c), Some(y)) = (
        surface_a.as_any().downcast_ref::<Cone>(),
        surface_b.as_any().downcast_ref::<Cylinder>(),
    ) {
        (c, y, true)
    } else if let (Some(y), Some(c)) = (
        surface_a.as_any().downcast_ref::<Cylinder>(),
        surface_b.as_any().downcast_ref::<Cone>(),
    ) {
        (c, y, false)
    } else {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    let k = cone.half_angle.tan();
    let tol = tolerance.distance();
    if !k.is_finite() || k <= tol {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }
    let cone_axis = cone.axis;
    let cyl_axis = cyl.axis;
    let rc = cyl.radius;

    // Coaxial test: axes parallel AND the cone apex lies on the cylinder axis.
    let parallel = cone_axis.cross(&cyl_axis).magnitude() <= tolerance.parallel_threshold();
    let rel_apex = cone.apex - cyl.origin;
    let apex_radial = (rel_apex - cyl_axis * rel_apex.dot(&cyl_axis)).magnitude();
    if !parallel || apex_radial > tol {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }

    // Axial distance from the apex (along the cone axis) where the cone radius
    // equals the cylinder radius.
    let v_star = rc / k;
    let (cv_lo, cv_hi) = match cone.height_limits {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (0.0, f64::INFINITY),
    };
    // STRICTLY interior: a circle at the cone's own rim (v* ≈ cv_lo/cv_hi) is a
    // shared boundary (e.g. a cone stacked on a cylinder, base rim == top rim),
    // NOT a transverse cut — emitting it corrupts the split. Such rim
    // coincidence is handled by the coplanar-imprint / shared-edge path, so
    // return empty here.
    if v_star <= cv_lo + tol || v_star >= cv_hi - tol {
        return Ok(vec![]);
    }
    let center = cone.apex + cone_axis * v_star;

    // Circle must fall STRICTLY within the cylinder's finite axial extent for
    // the same reason (a circle at a cap rim is a shared boundary, not a cut).
    let (yh_lo, yh_hi) = match cyl.height_limits {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (f64::NEG_INFINITY, f64::INFINITY),
    };
    let cyl_axial = (center - cyl.origin).dot(&cyl_axis);
    if cyl_axial <= yh_lo + tol || cyl_axial >= yh_hi - tol {
        return Ok(vec![]);
    }

    let circle = Circle::new(center, cone_axis, rc)?;
    let params_cone = compute_circle_cone_parameters(&circle, cone)?;
    let params_cyl = compute_circle_cylinder_parameters(&circle, cyl)?;
    let (on_surface_a, on_surface_b) = if cone_is_a {
        (
            create_parametric_curve(&params_cone),
            create_parametric_curve(&params_cyl),
        )
    } else {
        (
            create_parametric_curve(&params_cyl),
            create_parametric_curve(&params_cone),
        )
    };
    Ok(vec![SurfaceIntersectionCurve {
        curve: Box::new(circle),
        on_surface_a,
        on_surface_b,
        crossings: Vec::new(),
    }])
}

/// Closed-form cone(lateral)–sphere intersection for a COAXIAL sphere (centre on
/// the cone axis) — BOOL #7. With the sphere centre at axial distance `s` from
/// the apex, a cone-lateral point at axial `v` (radius `v·tanα`) lies on the
/// sphere when `(v−s)² + (v·tanα)² = rs²`, i.e.
///   `v = s·cos²α ± cosα·√(rs² − s²·sin²α)`.
/// The discriminant `D = rs² − s²·sin²α` gives 0 / 1(tangent) / 2 crossing
/// circles. Each valid root that is STRICTLY interior to the cone's extent (and
/// v>0) emits a circle of radius `v·tanα`; a root at a rim, a tangency
/// (D≤0), or a root outside the extent → no curve (shared boundary / no cut).
/// Off-axis spheres → general quartic → step-capped marcher.
pub(super) fn cone_sphere_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::{Cone, Sphere};

    let (cone, sphere, cone_is_a) = if let (Some(c), Some(s)) = (
        surface_a.as_any().downcast_ref::<Cone>(),
        surface_b.as_any().downcast_ref::<Sphere>(),
    ) {
        (c, s, true)
    } else if let (Some(s), Some(c)) = (
        surface_a.as_any().downcast_ref::<Sphere>(),
        surface_b.as_any().downcast_ref::<Cone>(),
    ) {
        (c, s, false)
    } else {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    let tol = tolerance.distance();
    let k = cone.half_angle.tan();
    let sin_a = cone.half_angle.sin();
    let cos_a = cone.half_angle.cos();
    if !k.is_finite() || k <= tol {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }
    let axis = cone.axis;
    let rs = sphere.radius;

    // Sphere centre in the cone's axial/radial frame (from the apex).
    let rel = sphere.center - cone.apex;
    let s = rel.dot(&axis);
    let d = (rel - axis * s).magnitude();
    if d > tol {
        // Off-axis: general quartic, no closed form here.
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }

    let disc = rs * rs - s * s * sin_a * sin_a;
    if disc <= tol * tol {
        return Ok(vec![]); // no real crossing, or a tangency (non-separating)
    }
    let sqrt_d = disc.sqrt();
    let base = s * cos_a * cos_a;
    let off = cos_a * sqrt_d;

    let (cv_lo, cv_hi) = match cone.height_limits {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (0.0, f64::INFINITY),
    };

    let mut curves = Vec::new();
    for v in [base - off, base + off] {
        // STRICTLY interior to the cone extent and a non-degenerate radius; a
        // rim-coincident root is a shared boundary, not a transverse cut.
        if v <= cv_lo + tol || v >= cv_hi - tol {
            continue;
        }
        let radius = v * k;
        if radius <= tol {
            continue;
        }
        let circle = Circle::new(cone.apex + axis * v, axis, radius)?;
        let params_cone = compute_circle_cone_parameters(&circle, cone)?;
        let params_sph = compute_circle_sphere_parameters(&circle, sphere)?;
        let (on_surface_a, on_surface_b) = if cone_is_a {
            (
                create_parametric_curve(&params_cone),
                create_parametric_curve(&params_sph),
            )
        } else {
            (
                create_parametric_curve(&params_sph),
                create_parametric_curve(&params_cone),
            )
        };
        curves.push(SurfaceIntersectionCurve {
            curve: Box::new(circle),
            on_surface_a,
            on_surface_b,
            crossings: Vec::new(),
        });
    }
    Ok(curves)
}

/// Closed-form plane–cone intersection.
///
/// For a plane PERPENDICULAR to the cone axis the section is a circle of radius
/// `v·tan(α)` centred on the axis, where `v` is the signed axial distance from
/// the apex to the plane and `α` is the half-angle. This is the axis-aligned
/// Boolean case (a cone poking through a box cap) — without it the pair routes
/// to the marching solver, whose grid sampling misses the thin circular section
/// and returns zero curves, so the Boolean silently skips the cut (cone faces
/// never imprint the box; the result is box + cone as disjoint shells).
///
/// Oblique planes cut the cone in a general conic (ellipse / parabola /
/// hyperbola); those fall back to the marching solver, which is acceptable for
/// the non-perpendicular case and avoids emitting a wrong circle.
pub(super) fn plane_cone_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::surface::Cone;

    // Identify the cone by DOWNCAST, not surface_type(): the plane side may be
    // any geometrically-planar surface (e.g. a flat RuledSurface extrusion
    // wall classified Planar by the dispatcher). See the #40 note in
    // `plane_cylinder_intersection`.
    let (plane, cone_surf, plane_is_a) = if surface_b.as_any().is::<Cone>() {
        (surface_a, surface_b, true)
    } else if surface_a.as_any().is::<Cone>() {
        (surface_b, surface_a, false)
    } else {
        // Cone-KIND but not the concrete analytic Cone — marching fallback
        // (KNOWN_BUGS #40 pattern).
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    let cone = cone_surf
        .as_any()
        .downcast_ref::<Cone>()
        .ok_or_else(|| OperationError::InternalError("Failed to downcast cone".to_string()))?;

    let plane_eval = plane.evaluate_full(0.0, 0.0)?;
    let plane_normal = plane_eval.normal;
    let plane_point = plane_eval.position;

    // Perpendicular plane ⇔ its normal is parallel to the cone axis.
    let n_dot_axis = plane_normal.dot(&cone.axis);
    if (n_dot_axis.abs() - 1.0).abs() > tolerance.parallel_threshold() {
        if n_dot_axis.abs() <= tolerance.parallel_threshold() {
            // Plane PARALLEL to the cone axis → two generator lines (plane
            // through the axis) or hyperbola arcs (offset plane). The
            // marcher's 20×20 grid seeding drops these cuts — the entire
            // cone RADIAL fuzz family (∩ errored, ∖/∪ open + nonmanifold).
            return plane_cone_parallel_intersection(
                cone,
                surface_a,
                surface_b,
                plane_normal,
                plane_point,
                tolerance,
            );
        }
        // Oblique cut → general conic; let the marching solver handle it.
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }

    // Signed axial distance apex→plane. `n_dot_axis` is ±1, so projecting the
    // apex-to-plane vector onto the axis is equivalent to onto the normal up to
    // that sign.
    let v = (plane_point - cone.apex).dot(&cone.axis);

    // The plane must cross the cone's finite extent to produce a section.
    let (v_lo, v_hi) = match cone.height_limits {
        Some([lo, hi]) => (lo, hi),
        None => (0.0, f64::INFINITY),
    };
    let slack = tolerance.distance();
    if v < v_lo - slack || v > v_hi + slack || v <= slack {
        return Ok(vec![]);
    }

    let radius = v * cone.half_angle.tan();
    if radius <= slack {
        return Ok(vec![]); // section degenerates to the apex point
    }
    let center = cone.apex + cone.axis * v;

    use crate::primitives::curve::Circle;
    let circle = Circle::new(center, cone.axis, radius)?;

    let params_plane = compute_circle_plane_parameters(&circle, plane_point, plane_normal)?;
    let params_cone = compute_circle_cone_parameters(&circle, cone)?;

    // Keep the parametric curves aligned with the (a, b) operand order.
    let (on_surface_a, on_surface_b) = if plane_is_a {
        (
            create_parametric_curve(&params_plane),
            create_parametric_curve(&params_cone),
        )
    } else {
        (
            create_parametric_curve(&params_cone),
            create_parametric_curve(&params_plane),
        )
    };

    Ok(vec![SurfaceIntersectionCurve {
        curve: Box::new(circle),
        on_surface_a,
        on_surface_b,
        crossings: Vec::new(),
    }])
}

/// The hyperbola arc `base + s·m̂ + v(s)·axis`, `v(s) = √(d² + s²)/k`, for
/// `s ∈ [s0, s1]`, as an EXACT piecewise rational quadratic NURBS.
///
/// Each span `[sa, sb]` is one conic piece. Its control points are the two
/// ends and the meeting point of their tangents. Its middle weight comes from
/// the shoulder point, where the line from the chord midpoint to that tangent
/// point crosses the hyperbola, at fraction `λ`: `w = λ/(1 − λ)`, because the
/// piece passes through `M + λ(P1 − M)` at its mid-parameter.
///
/// MULTI-SPAN on purpose: one span over a long arc has a large weight and a
/// very uneven parameter speed, so evenly-spaced parameter samples crowd at
/// the shoulder and leave the ends sparse. Measured on cone minus square
/// prism: the side strips meshed with 0.38° slivers, failing mesh quality.
/// Short spans keep every weight near 1; the vertex `s = 0` is always a span
/// break. Spans join with doubled knots; parameter range [0, 1].
fn hyperbola_arc_nurbs(
    base: Point3,
    m_hat: Vector3,
    axis: Vector3,
    d: f64,
    k: f64,
    s0: f64,
    s1: f64,
) -> OperationResult<crate::primitives::curve::NurbsCurve> {
    let bad = |what: &str| OperationError::NumericalError(format!("hyperbola arc: {what}"));
    if !(k > 0.0) || !(s1 > s0) || !(d > 0.0) {
        return Err(bad("degenerate input"));
    }
    let v = |s: f64| (d * d + s * s).sqrt() / k;
    let slope = |s: f64| s / (k * k * v(s));
    let (k2, d2) = (k * k, d * d);

    // One conic piece: (tangent-meeting point (s, v), middle weight).
    let piece = |sa: f64, sb: f64| -> OperationResult<((f64, f64), f64)> {
        let (va, vb) = (v(sa), v(sb));
        let (ta, tb) = (slope(sa), slope(sb));
        // v'(s) is strictly increasing, so the end tangents always meet.
        let sp = (vb - va + ta * sa - tb * sb) / (ta - tb);
        let vp = va + ta * (sp - sa);
        let (ms, mv) = (0.5 * (sa + sb), 0.5 * (va + vb));
        let (ds, dv) = (sp - ms, vp - mv);
        let a = k2 * dv * dv - ds * ds;
        let b = 2.0 * (k2 * mv * dv - ms * ds);
        let c = k2 * mv * mv - ms * ms - d2;
        let roots: Vec<f64> = if a.abs() < 1e-15 {
            vec![-c / b]
        } else {
            let disc = b * b - 4.0 * a * c;
            if disc < 0.0 {
                return Err(bad("no shoulder point"));
            }
            let q = disc.sqrt();
            vec![(-b - q) / (2.0 * a), (-b + q) / (2.0 * a)]
        };
        let lambda = roots
            .into_iter()
            .find(|l| *l > 0.0 && *l < 1.0)
            .ok_or_else(|| bad("shoulder outside the control triangle"))?;
        Ok(((sp, vp), lambda / (1.0 - lambda)))
    };

    // Span breaks at EQUAL ARC LENGTH (the vertex s = 0 always a break), so
    // the curve parameter tracks arc length span to span: the edge cache
    // samples uniformly in t, and equal-s spans left the rim ends — where the
    // branch is steepest — under-sampled relative to their length.
    let arc = |a: f64, b: f64| -> f64 {
        // Simpson over √(1 + v'(s)²), 16 panels.
        const N: usize = 16;
        let f = |s: f64| (1.0 + slope(s).powi(2)).sqrt();
        let h = (b - a) / N as f64;
        let mut acc = f(a) + f(b);
        for i in 1..N {
            acc += f(a + h * i as f64) * if i % 2 == 1 { 4.0 } else { 2.0 };
        }
        acc * h / 3.0
    };
    let mut sides: Vec<(f64, f64)> = Vec::with_capacity(2);
    if s0 < 0.0 && s1 > 0.0 {
        sides.push((s0, 0.0));
        sides.push((0.0, s1));
    } else {
        sides.push((s0, s1));
    }
    let mut breaks: Vec<f64> = vec![s0];
    for (a, b) in sides {
        let total = arc(a, b);
        let n = ((total / (0.5 * d)).ceil() as usize).clamp(1, 32);
        // Invert the arc length by bisection for each interior break.
        for i in 1..n {
            let target = total * (i as f64 / n as f64);
            let (mut lo, mut hi) = (a, b);
            for _ in 0..60 {
                let mid = 0.5 * (lo + hi);
                if arc(a, mid) < target {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            breaks.push(0.5 * (lo + hi));
        }
        breaks.push(b);
    }

    let at = |s: f64, vv: f64| base + m_hat * s + axis * vv;
    let spans = breaks.len() - 1;
    let mut cps = Vec::with_capacity(2 * spans + 1);
    let mut weights = Vec::with_capacity(2 * spans + 1);
    let mut knots = vec![0.0, 0.0, 0.0];
    cps.push(at(s0, v(s0)));
    weights.push(1.0);
    for i in 0..spans {
        let (sa, sb) = (breaks[i], breaks[i + 1]);
        let ((sp, vp), w) = piece(sa, sb)?;
        cps.push(at(sp, vp));
        weights.push(w);
        cps.push(at(sb, v(sb)));
        weights.push(1.0);
        let t = (i + 1) as f64 / spans as f64;
        if i + 1 < spans {
            knots.push(t);
            knots.push(t);
        }
    }
    knots.extend([1.0, 1.0, 1.0]);
    crate::primitives::curve::NurbsCurve::new(2, cps, weights, knots)
        .map_err(|e| bad(&e.to_string()))
}

/// Plane–cone intersection for a plane PARALLEL to the cone axis, sampled
/// analytically. In the apex frame with x̂ = the plane normal projected ⊥
/// axis (signed toward the plane) and m̂ = axis × x̂, a cone point is
/// `apex + v·axis + v·k·(cosφ·x̂ + sinφ·m̂)` with `k = tan(half_angle)`. The
/// plane constraint `v·k·cosφ = |d|` (`d` = signed axis→plane distance at
/// the apex) makes the section, in in-plane coordinates (s = lateral along
/// m̂, v = axial), the hyperbola branch
///   `v(s) = √(d² + s²) / k`   (vertex at v = |d|/k, x̂-offset constant |d|)
/// clipped to the cone's height band [v_lo, v_hi]:
///   * |d| ≈ 0 (plane through the axis) → two generator LINES,
///   * branch vertex inside the band     → ONE arc through the vertex,
///   * branch vertex below the band      → TWO arcs (left/right).
/// Exact endpoints on the v_lo/v_hi rim circles; one curve object with both
/// parametric images, so downstream welding is consistent by construction.
fn plane_cone_parallel_intersection(
    cone: &crate::primitives::surface::Cone,
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    plane_normal: Vector3,
    plane_point: Point3,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    let k = cone.half_angle.tan();
    if !k.is_finite() || k <= tolerance.distance() {
        // Degenerate (cylinder-like or invalid) half-angle — not this arm's
        // geometry; let the marcher decide.
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }
    let (v_lo, v_hi) = match cone.height_limits {
        Some([lo, hi]) => (lo, hi),
        // Unbounded cone: no finite rim to clip the branch against — rare
        // outside synthetic input; the marcher is the safe path.
        None => return march_surface_intersection(surface_a, surface_b, tolerance),
    };
    let slack = tolerance.distance();

    // Axis→plane distance measured perpendicular to the axis, signed via the
    // projected plane normal (NOT via plane_point's radial component — the
    // uv-origin lesson from the cylinder chord fix).
    let n_perp = (plane_normal - cone.axis * plane_normal.dot(&cone.axis)).normalize()?;
    let d_signed = (plane_point - cone.apex).dot(&n_perp);
    let dd = d_signed.abs();

    // Sample positions → (u, v) images on both operand surfaces.
    let sampled_params =
        |positions: &[Point3], surface: &dyn Surface| -> OperationResult<Vec<(f64, f64)>> {
            let mut params = Vec::with_capacity(positions.len());
            for p in positions {
                let (u, v) = surface.closest_point(p, *tolerance)?;
                params.push((u, v));
            }
            Ok(params)
        };

    if dd < slack {
        // Plane through the axis — two generator lines, clipped to the
        // height band. m̂ = the in-plane direction ⊥ axis.
        use crate::primitives::curve::Line;
        let m_hat = cone.axis.cross(&plane_normal).normalize()?;
        let mut curves = Vec::with_capacity(2);
        for side in [1.0_f64, -1.0] {
            let dir = cone.axis + m_hat * (k * side);
            let start = cone.apex + dir * v_lo;
            let end = cone.apex + dir * v_hi;
            let line = Line::new(start, end);
            const LINE_SAMPLES: usize = 21;
            let positions: Vec<Point3> = (0..=LINE_SAMPLES)
                .map(|i| start + (end - start) * (i as f64 / LINE_SAMPLES as f64))
                .collect();
            let params_a = sampled_params(&positions, surface_a)?;
            let params_b = sampled_params(&positions, surface_b)?;
            curves.push(SurfaceIntersectionCurve {
                curve: Box::new(line),
                on_surface_a: create_parametric_curve(&params_a),
                on_surface_b: create_parametric_curve(&params_b),
                crossings: Vec::new(),
            });
        }
        return Ok(curves);
    }

    let v_vertex = dd / k;
    if v_vertex > v_hi - slack {
        // Branch vertex at/beyond the far rim — tangency or miss.
        return Ok(vec![]);
    }
    let x_hat = if d_signed >= 0.0 { n_perp } else { -n_perp };
    let m_hat = cone.axis.cross(&x_hat);

    let s_at = |v: f64| -> f64 {
        let inner = (v * k) * (v * k) - dd * dd;
        if inner <= 0.0 {
            0.0
        } else {
            inner.sqrt()
        }
    };
    let s_hi = s_at(v_hi);
    if s_hi <= slack {
        return Ok(vec![]);
    }

    // The branch vertex lies on the near rim: the plane is tangent to it.
    let rim_tangent = (v_vertex - v_lo).abs() <= slack.max(1e-9 * v_hi.abs());

    // Trace one hyperbola arc over signed lateral range [s_start, s_end].
    let trace_arc = |s_start: f64, s_end: f64| -> OperationResult<SurfaceIntersectionCurve> {
        const N: usize = 48;
        let mut points: Vec<IntersectionPoint> = Vec::with_capacity(N + 1);
        for i in 0..=N {
            let s = s_start + (s_end - s_start) * (i as f64) / (N as f64);
            let v = (dd * dd + s * s).sqrt() / k;
            let pos = cone.apex + x_hat * dd + m_hat * s + cone.axis * v;
            let pa = surface_a.closest_point(&pos, *tolerance)?;
            let pb = surface_b.closest_point(&pos, *tolerance)?;
            points.push(IntersectionPoint {
                position: pos,
                params_a: pa,
                params_b: pb,
            });
        }
        // EXACT, not fitted: the section is a conic, which a rational quadratic
        // NURBS represents exactly. A cubic fit through these samples sat up to
        // 5.3e-3 off the cone (measured on cone ∩ square prism), failing the
        // edge-on-face check and leaving the boolean unsound.
        //
        // ONE exception, kept on the previous fitted curve: the branch vertex
        // exactly ON the near rim (the plane tangent to that rim circle). The
        // exact curve then touches the rim tangentially mid-edge; curved-CDT
        // fails `PointOnFixedEdge` and the face falls to the untrimmed grid
        // (measured: diag_cone_radial::cone_poke_past_gate, union volume
        // −7%). Splitting the arc at the touch point broke the ∩ case instead.
        // Until the mesher handles a cut tangent to a rim, that configuration
        // keeps its prior behaviour unchanged.
        let curve: Box<dyn Curve> = if rim_tangent {
            fit_curve_to_points(&points, tolerance)?
        } else {
            Box::new(hyperbola_arc_nurbs(
                cone.apex + x_hat * dd,
                m_hat,
                cone.axis,
                dd,
                k,
                s_start,
                s_end,
            )?)
        };
        let params_a: Vec<(f64, f64)> = points.iter().map(|p| p.params_a).collect();
        let params_b: Vec<(f64, f64)> = points.iter().map(|p| p.params_b).collect();
        Ok(SurfaceIntersectionCurve {
            curve,
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: Vec::new(),
        })
    };

    if v_vertex >= v_lo - slack {
        // Vertex inside the band — one arc through it, rim-to-rim.
        Ok(vec![trace_arc(-s_hi, s_hi)?])
    } else {
        // Vertex below the band — the near-rim circle clips out the middle:
        // two arcs, one per side.
        let s_lo = s_at(v_lo);
        Ok(vec![trace_arc(s_lo, s_hi)?, trace_arc(-s_hi, -s_lo)?])
    }
}

/// UV samples of a circular section on a cone, via the cone's `closest_point`
/// (u = angle around the axis, v = axial distance from the apex).
fn compute_circle_cone_parameters(
    circle: &crate::primitives::curve::Circle,
    cone: &crate::primitives::surface::Cone,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;
    for i in 0..NUM_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (NUM_SAMPLES as f64);
        let point = circle.evaluate(angle)?;
        let (u, v) = cone.closest_point(&point.position, Tolerance::default())?;
        params.push((u, v));
    }
    Ok(params)
}

/// A planar surface PERPENDICULAR to a torus's axis, at height `h`: the
/// section is exactly two coaxial latitude circles of the tube, radii
/// `R ± √(r² − h²)`. Emitted as exact `Circle`s — the torus latitude splitter
/// keys on the `Circle` downcast, and a marched NURBS fit is what left the
/// torus face mis-split (an unsound torus-minus-slab). A tangent plane
/// (`|h| = r`) or a clear one (`|h| > r`) cuts nothing: `Some(vec![])`.
/// `None` when the pair is not (planar, torus) or the plane is not
/// perpendicular — the caller's existing path then applies unchanged.
pub(super) fn plane_torus_latitude_circles(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Torus;

    let (plane, torus, torus_is_b) = if let Some(t) = surface_b.as_any().downcast_ref::<Torus>() {
        (surface_a, t, true)
    } else if let Some(t) = surface_a.as_any().downcast_ref::<Torus>() {
        (surface_b, t, false)
    } else {
        return Ok(None);
    };
    if !plane.is_planar(*tolerance) {
        return Ok(None);
    }
    let pe = plane.evaluate_full(0.0, 0.0)?;
    let (n, p0) = (pe.normal, pe.position);
    let Ok(axis) = torus.axis.normalize() else {
        return Ok(None);
    };
    if n.cross(&axis).magnitude() > tolerance.parallel_threshold() {
        return Ok(None);
    }
    let (c, big_r, small_r) = (torus.center, torus.major_radius, torus.minor_radius);
    let h = (p0 - c).dot(&axis);
    if h.abs() >= small_r - tolerance.distance() {
        return Ok(Some(vec![]));
    }
    let half = (small_r * small_r - h * h).sqrt();
    let centre = c + axis * h;
    let mut out = Vec::with_capacity(2);
    for radius in [big_r + half, big_r - half] {
        let circle = Circle::new(centre, axis, radius)?;
        let params_plane = compute_circle_plane_parameters(&circle, p0, n)?;
        let params_torus = compute_circle_torus_parameters(&circle, torus)?;
        let (params_a, params_b) = if torus_is_b {
            (params_plane, params_torus)
        } else {
            (params_torus, params_plane)
        };
        out.push(SurfaceIntersectionCurve {
            curve: Box::new(circle),
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: Vec::new(),
        });
    }
    Ok(Some(out))
}

/// UV samples of a latitude circle on a torus, via the torus's `closest_point`.
fn compute_circle_torus_parameters(
    circle: &crate::primitives::curve::Circle,
    torus: &crate::primitives::surface::Torus,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 32;
    for i in 0..NUM_SAMPLES {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (NUM_SAMPLES as f64);
        let point = circle.evaluate(angle)?;
        params.push(torus.closest_point(&point.position, Tolerance::default())?);
    }
    Ok(params)
}

/// Find initial intersection points between surfaces
/// Plane–torus intersection, sampled analytically (the marcher hangs on the
/// torus oval — no iteration cap, never closes). For a plane PARALLEL to the
/// torus axis (box side-wall, rim-poke) the section is a quartic OVAL: in the
/// in-plane frame `m = axis × n`, a plane point is `c + d·n + s·m + t·axis` with
/// equatorial radius `√(d²+s²)` and height `t = ±√(r² − (√(d²+s²) − R)²)`.
/// Trace top then bottom branch → closed loop → NURBS-fit. `d = (p0 − c)·n`;
/// valid single-oval regime `R − r ≤ |d| ≤ R + r`. Oblique/perpendicular and
/// the two-loop `|d| < R − r` regime fall back to the marcher / empty.
pub(super) fn plane_torus_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::surface::{SurfaceType, Torus};

    let torus = match (surface_a.surface_type(), surface_b.surface_type()) {
        (SurfaceType::Plane, SurfaceType::Torus) => surface_b.as_any().downcast_ref::<Torus>(),
        (SurfaceType::Torus, SurfaceType::Plane) => surface_a.as_any().downcast_ref::<Torus>(),
        _ => None,
    };
    let (plane, torus) = match torus {
        Some(t) if surface_a.surface_type() == SurfaceType::Plane => (surface_a, t),
        Some(t) => (surface_b, t),
        None => return march_surface_intersection(surface_a, surface_b, tolerance),
    };

    let pe = plane.evaluate_full(0.0, 0.0)?;
    let (n, p0) = (pe.normal, pe.position);
    let c = torus.center;
    let axis = torus.axis;
    let (big_r, small_r) = (torus.major_radius, torus.minor_radius);

    if let Some(circles) = plane_torus_latitude_circles(surface_a, surface_b, tolerance)? {
        return Ok(circles);
    }

    if n.dot(&axis).abs() > tolerance.parallel_threshold() {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }
    let d = (p0 - c).dot(&n);
    let dd = d.abs();
    if dd < big_r - small_r || dd > big_r + small_r {
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }
    let m = match axis.cross(&n).normalize() {
        Ok(v) => v,
        Err(_) => return march_surface_intersection(surface_a, surface_b, tolerance),
    };
    let s_max_sq = (big_r + small_r) * (big_r + small_r) - d * d;
    if s_max_sq <= tolerance.distance() * tolerance.distance() {
        return Ok(vec![]);
    }
    let s_max = s_max_sq.sqrt();

    const N: usize = 48;
    let sample = |s: f64, top: bool| -> Option<IntersectionPoint> {
        let req = (d * d + s * s).sqrt();
        let inner = small_r * small_r - (req - big_r) * (req - big_r);
        let t = if inner <= 0.0 { 0.0 } else { inner.sqrt() };
        let t = if top { t } else { -t };
        let pos = c + n * d + m * s + axis * t;
        let pa = surface_a.closest_point(&pos, *tolerance).ok()?;
        let pb = surface_b.closest_point(&pos, *tolerance).ok()?;
        Some(IntersectionPoint {
            position: pos,
            params_a: pa,
            params_b: pb,
        })
    };
    let mut points: Vec<IntersectionPoint> = Vec::with_capacity(2 * N);
    for i in 0..=N {
        let s = -s_max + 2.0 * s_max * (i as f64) / (N as f64);
        if let Some(p) = sample(s, true) {
            points.push(p);
        }
    }
    for i in 1..N {
        let s = s_max - 2.0 * s_max * (i as f64) / (N as f64);
        if let Some(p) = sample(s, false) {
            points.push(p);
        }
    }
    if points.len() < 8 {
        return Ok(vec![]);
    }
    points.push(points[0].clone());

    let curve = fit_curve_to_points(&points, tolerance)?;
    let params_a: Vec<(f64, f64)> = points.iter().map(|p| p.params_a).collect();
    let params_b: Vec<(f64, f64)> = points.iter().map(|p| p.params_b).collect();
    Ok(vec![SurfaceIntersectionCurve {
        curve,
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    }])
}
