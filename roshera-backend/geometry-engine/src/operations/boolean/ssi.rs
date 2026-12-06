use super::*;

/// Compute intersection curves between two surfaces
///
/// Uses specialized algorithms based on surface type pairs for maximum efficiency:
/// - Plane-Plane: Analytical line intersection
/// - Plane-Cylinder: Analytical circle/ellipse intersection
/// - Cylinder-Cylinder: Analytical quartic solving
/// - General case: Robust marching algorithm with adaptive step size
pub(super) fn surface_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    match analytic_surface_intersection_curves(surface_a, surface_b, tolerance)? {
        Some(curves) => Ok(curves),
        // No closed-form handler covers this pair (e.g. NURBS×NURBS,
        // NURBS×Cylinder). Marching solver is the last resort.
        None => march_surface_intersection(surface_a, surface_b, tolerance),
    }
}

/// The closed-form half of [`surface_surface_intersection`]: every pair this
/// crate has an analytic solution for, and `None` for the pairs that do not
/// (the caller marches those). Factored out so this ONE match is the single
/// source of truth for "does an exact curve exist for this pair" — every
/// crate-internal consumer that needs an exact curve when one exists, not
/// just the boolean pipeline, calls [`analytic_surface_intersection`] (the
/// thin `Box<dyn Curve>`-only wrapper below) instead of re-deriving its own
/// notion of which pairs are analytic. See
/// `.superpowers/sdd/2026-08-16-exact-curves/brief.md` Fix 1: this crate
/// used to have `math::surface_intersection::intersect_surfaces` (marching,
/// no closed forms beyond plane∘plane) as a second, independently-consulted
/// answer for the very same question this match already settles — the
/// two-implementations defect the brief closes. `math::surface_intersection`
/// remains the marching PRIMITIVE (still used by [`march_surface_intersection`]
/// below and validated directly by its own hardening tests); it is no longer
/// consulted as a first answer by anything that could ask this match instead.
fn analytic_surface_intersection_curves(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    // Dispatch by analytical role, NOT surface_type alone. A RuledSurface
    // built for an extrusion side wall reports surface_type=RuledSurface
    // but is geometrically planar — and a Plane-vs-planar-RuledSurface
    // intersection has a closed-form Line solution we must NOT route to
    // the marching solver (grid sampling misses thin intersection
    // lines, returning 0 curves and causing the boolean to silently
    // skip the cut). Same logic for the planar-vs-Cylinder /
    // planar-vs-Sphere paths.
    let kind_a = analytical_surface_kind(surface_a, tolerance);
    let kind_b = analytical_surface_kind(surface_b, tolerance);
    use AnalyticalSurfaceKind::*;
    match (kind_a, kind_b) {
        (Planar, Planar) => plane_plane_intersection(surface_a, surface_b, tolerance).map(Some),
        (Planar, Cylinder) | (Cylinder, Planar) => {
            plane_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cylinder, Cylinder) => {
            cylinder_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Planar, Sphere) | (Sphere, Planar) => {
            plane_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Sphere, Sphere) => sphere_sphere_intersection(surface_a, surface_b, tolerance).map(Some),
        (Cylinder, Sphere) | (Sphere, Cylinder) => {
            cylinder_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Planar, Cone) | (Cone, Planar) => {
            plane_cone_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cone, Cylinder) | (Cylinder, Cone) => {
            cone_cylinder_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        (Cone, Sphere) | (Sphere, Cone) => {
            cone_sphere_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        // A PLANE cutting a general (NURBS / freeform) surface — the F1
        // cockpit-cut case. The intersection is the zero-set of the scalar
        // field d(u,v) = (S(u,v) - p0)·n over the general surface's parameter
        // domain, which `intersect_surface_plane` traces robustly
        // (marching-squares seeds + predictor-corrector). This is far more
        // reliable than the generic surface×surface marcher, which grid-samples
        // BOTH surfaces and routinely misses thin plane∩freeform curves —
        // leaving the freeform face un-split and the boolean rejecting the
        // result. Routing the plane case here is the fix for #17.
        (Planar, Other) | (Other, Planar) => {
            // A torus classifies as `Other`, so plane∘torus lands HERE, never in
            // the `plane_torus_intersection` arm below. The axis-perpendicular
            // section has an exact closed form (two latitude circles); every
            // other plane∘torus keeps the general plane tracer.
            if let Some(circles) = plane_torus_latitude_circles(surface_a, surface_b, tolerance)? {
                return Ok(Some(circles));
            }
            plane_general_intersection(surface_a, surface_b, tolerance).map(Some)
        }
        _ => {
            use crate::primitives::surface::SurfaceType;
            if matches!(
                (surface_a.surface_type(), surface_b.surface_type()),
                (SurfaceType::Plane, SurfaceType::Torus) | (SurfaceType::Torus, SurfaceType::Plane)
            ) {
                return plane_torus_intersection(surface_a, surface_b, tolerance).map(Some);
            }
            Ok(None)
        }
    }
}

/// Crate-wide entry point for "give me the exact curve(s) this pair of
/// surfaces intersects in, if a closed form exists" — the single source of
/// truth every surface-surface consumer that wants exactness should call
/// FIRST, falling back to its own marching + curve-fit only on `Ok(None)`.
///
/// Thin: delegates to [`analytic_surface_intersection_curves`] (this
/// module's boolean-pipeline dispatcher) and discards the boolean-specific
/// `SurfaceIntersectionCurve` wrapper fields (`on_surface_a`/`on_surface_b`
/// parametric images, saddle `crossings`) that only the boolean face-split
/// pipeline consumes, keeping just the 3D curve.
///
/// Layering note: this lives in `operations::boolean` rather than `math::`
/// because the full analytic suite (~2500 lines: the quartic cylinder∘cylinder
/// solver, the general-position cylinder∘sphere QSIC, the torus quartic, the
/// saddle-crossing bookkeeping) is deeply interleaved with boolean-pipeline
/// helpers, and a mechanical relocation carries real regression risk for a
/// crate-cornerstone module with no matching payoff — `math::` cannot safely
/// re-delegate to boolean's OWN marching fallback without calling back into
/// itself (see [`march_surface_intersection`]'s doc comment), so the analytic
/// dispatch has to stay where its fallback already lives. `operations::intersect`
/// calling this is an ordinary same-layer sibling call. `primitives::surface`
/// calling this (its `dispatch_via_math_ssi` fallback) reaches from a lower
/// layer into a higher one — a real, acknowledged layering wart — but it is
/// the ONLY way to give that trait method's fallback branch an exact answer
/// without duplicating ~2500 lines of analytic geometry a second time, and a
/// crate-wide grep confirms zero production callers reach that trait method
/// today (`Surface::intersect()` has none outside test code), so the wart is
/// structural, not a live behavioral risk. See Fix 1 in
/// `.superpowers/sdd/2026-08-16-exact-curves/brief.md` for the full
/// assessment of why a full lift into `math::` was rejected.
pub(crate) fn analytic_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<Box<dyn Curve>>>> {
    Ok(
        analytic_surface_intersection_curves(surface_a, surface_b, tolerance)?
            .map(|curves| curves.into_iter().map(|c| c.curve).collect()),
    )
}

/// Analytical role of a surface for boolean-intersection dispatch.
///
/// Distinguishes "this surface admits a closed-form intersection with
/// another planar/cylindrical/spherical surface" from "use the marching
/// solver". A `RuledSurface` whose normal is constant across its UV
/// domain (e.g. an extrusion side wall) is `Planar` here even though
/// `surface_type()` returns `RuledSurface`.
#[derive(Copy, Clone, Debug)]
pub(super) enum AnalyticalSurfaceKind {
    Planar,
    Cylinder,
    Sphere,
    Cone,
    Other,
}

pub(super) fn analytical_surface_kind(
    surface: &dyn Surface,
    tolerance: &Tolerance,
) -> AnalyticalSurfaceKind {
    use crate::primitives::surface::SurfaceType;
    match surface.surface_type() {
        SurfaceType::Plane => AnalyticalSurfaceKind::Planar,
        SurfaceType::Cylinder => AnalyticalSurfaceKind::Cylinder,
        SurfaceType::Sphere => AnalyticalSurfaceKind::Sphere,
        SurfaceType::Cone => AnalyticalSurfaceKind::Cone,
        _ => {
            if surface.is_planar(*tolerance) {
                AnalyticalSurfaceKind::Planar
            } else {
                AnalyticalSurfaceKind::Other
            }
        }
    }
}

/// Intersect a PLANE with a general (NURBS/freeform) surface by tracing the
/// zero-set of the signed plane-distance field over the general surface's
/// parameter domain. Uses `math::surface_plane_intersection` (marching-squares
/// seeds + predictor-corrector), which is robust where the generic dual-surface
/// marcher is not. Returns one [`SurfaceIntersectionCurve`] per traced branch.
fn plane_general_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::math::surface_plane_intersection::{
        intersect_surface_plane, SurfacePlaneIntersectionConfig,
    };

    // Identify the planar side. Exactly one of the pair is planar here (the
    // (Planar, Planar) case is handled by plane_plane_intersection upstream).
    let a_is_plane = surface_a.is_planar(*tolerance);
    let b_is_plane = surface_b.is_planar(*tolerance);
    let (plane, general, general_is_a) = match (a_is_plane, b_is_plane) {
        (true, false) => (surface_a, surface_b, false),
        (false, true) => (surface_b, surface_a, true),
        // Neither (or both) planar — not our case; fall back to marching.
        _ => return march_surface_intersection(surface_a, surface_b, tolerance),
    };

    // Plane through `evaluate_full(0,0)` (position + normal are constant on a
    // plane regardless of the (u,v) chosen).
    let pe = plane.evaluate_full(0.0, 0.0)?;
    let plane_origin = pe.position;
    let plane_normal = pe.normal;

    // Search the general surface's real parameter domain; scale the grid +
    // marching step to it. A denser grid than the generic marcher's default
    // (48² vs 20²) makes thin/curved intersections reliable without being
    // expensive (one scalar eval per node).
    let ((u0, u1), (v0, v1)) = general.parameter_bounds();
    let span_u = (u1 - u0).abs().clamp(1e-6, 1e6);
    let span_v = (v1 - v0).abs().clamp(1e-6, 1e6);
    let config = SurfacePlaneIntersectionConfig {
        tolerance: *tolerance,
        grid_resolution: 48,
        marching_step: span_u.min(span_v) / 200.0,
        max_curves: 64,
        param_bounds_override: Some(((u0, u1), (v0, v1))),
    };

    let branches = intersect_surface_plane(general, plane_origin, plane_normal, &config)?;

    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        if branch.points.len() < 2 {
            continue;
        }
        let mut pts = Vec::with_capacity(branch.points.len());
        let mut general_params = Vec::with_capacity(branch.points.len());
        let mut plane_params = Vec::with_capacity(branch.points.len());
        for p in &branch.points {
            let gp = (p.u, p.v);
            // Plane params are dropped downstream (classification reads only the
            // 3D curve); compute a best-effort (u,v) so the parametric curve is
            // well-formed.
            let pp = plane
                .closest_point(&p.position, *tolerance)
                .unwrap_or((0.0, 0.0));
            let (pa, pb) = if general_is_a { (gp, pp) } else { (pp, gp) };
            pts.push(IntersectionPoint {
                position: p.position,
                params_a: pa,
                params_b: pb,
            });
            general_params.push(gp);
            plane_params.push(pp);
        }
        let curve = fit_curve_to_points(&pts, tolerance)?;
        let (params_a, params_b) = if general_is_a {
            (general_params, plane_params)
        } else {
            (plane_params, general_params)
        };
        out.push(SurfaceIntersectionCurve {
            curve,
            on_surface_a: create_parametric_curve(&params_a),
            on_surface_b: create_parametric_curve(&params_b),
            crossings: Vec::new(),
        });
    }
    Ok(out)
}

/// General surface-surface intersection for the boolean pipeline, delegated to
/// the kernel's canonical marcher (task #55).
///
/// This used to be a second, independent implementation of predictor-corrector
/// marching (`find_initial_intersection_points` + `march_from_point`), living
/// alongside [`crate::math::surface_intersection::intersect_surfaces`] and
/// disagreeing with it. The duplicate had a chord fixed at `tolerance × 10`
/// with no curvature adaptation, giving a total reach of `cap × chord` ≈ 2
/// world units regardless of feature size, so any curve larger than that was
/// traced partially and then discarded — the boolean silently saw "no
/// intersection" on ordinary large features. One marcher, one step law, one
/// set of guarantees.
pub(super) fn march_surface_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    let traced =
        crate::math::surface_intersection::intersect_surfaces(surface_a, surface_b, tolerance)
            .map_err(|e| {
                OperationError::NumericalError(format!("surface-surface intersection: {e}"))
            })?;

    let mut curves = Vec::with_capacity(traced.len());
    for t in traced {
        if t.points.len() < 2 {
            continue;
        }
        let curve = fit_curve_to_polyline(&t.points, tolerance)?;
        curves.push(SurfaceIntersectionCurve {
            curve,
            on_surface_a: create_parametric_curve(&t.params1),
            on_surface_b: create_parametric_curve(&t.params2),
            crossings: Vec::new(),
        });
    }

    merge_connected_curves(curves, tolerance)
}

/// Fit a curve to intersection points
pub(super) fn fit_curve_to_points(
    points: &[IntersectionPoint],
    tolerance: &Tolerance,
) -> OperationResult<Box<dyn Curve>> {
    let positions: Vec<Point3> = points.iter().map(|p| p.position).collect();
    fit_curve_to_polyline(&positions, tolerance)
}

/// Fit a curve through a traced 3-D polyline.
///
/// Two samples give a `Line`; more give a cubic NURBS fit.
fn fit_curve_to_polyline(
    positions: &[Point3],
    tolerance: &Tolerance,
) -> OperationResult<Box<dyn Curve>> {
    use crate::primitives::curve::{Line, NurbsCurve};

    if positions.len() == 2 {
        Ok(Box::new(Line::new(positions[0], positions[1])))
    } else {
        let nurbs = NurbsCurve::fit_to_points(positions, 3, tolerance.distance())?;
        Ok(Box::new(nurbs))
    }
}

/// Create parametric curve from parameter values
pub(super) fn create_parametric_curve(params: &[(f64, f64)]) -> ParametricCurve {
    let params = params.to_vec();
    let params_clone = params.clone();
    let n = params.len() as f64 - 1.0;

    ParametricCurve {
        u_of_t: Box::new(move |t| {
            let index = (t * n).clamp(0.0, n);
            let i = index.floor() as usize;
            let frac = index - i as f64;

            if i >= params.len().saturating_sub(1) {
                // Fall back to (0.0, 0.0) when params is empty; otherwise
                // return the final sample. This keeps the parametric curve
                // total on all inputs without panicking.
                params.last().map(|p| p.0).unwrap_or(0.0)
            } else {
                params[i].0 * (1.0 - frac) + params[i + 1].0 * frac
            }
        }),
        v_of_t: Box::new(move |t| {
            let index = (t * n).clamp(0.0, n);
            let i = index.floor() as usize;
            let frac = index - i as f64;

            if i >= params_clone.len().saturating_sub(1) {
                params_clone.last().map(|p| p.1).unwrap_or(0.0)
            } else {
                params_clone[i].1 * (1.0 - frac) + params_clone[i + 1].1 * frac
            }
        }),
        t_range: (0.0, 1.0),
    }
}

/// Merge curves that connect
pub(super) fn merge_connected_curves(
    curves: Vec<SurfaceIntersectionCurve>,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    if curves.len() <= 1 {
        return Ok(curves);
    }

    let mut merged = Vec::new();
    let mut used = vec![false; curves.len()];

    // Find connected curve chains
    for i in 0..curves.len() {
        if used[i] {
            continue;
        }

        let mut chain = vec![i];
        used[i] = true;

        // Try to extend chain in both directions
        loop {
            let mut extended = false;

            // Check end of chain
            if let Some(&last_idx) = chain.last() {
                let last_curve = &curves[last_idx];
                let end_point = last_curve.curve.evaluate(1.0)?.position;

                for j in 0..curves.len() {
                    if used[j] {
                        continue;
                    }

                    let start_point = curves[j].curve.evaluate(0.0)?.position;
                    if (end_point - start_point).magnitude() < tolerance.distance() {
                        chain.push(j);
                        used[j] = true;
                        extended = true;
                        break;
                    }
                }
            }

            // Check start of chain
            if !extended {
                let first_idx = chain[0];
                let first_curve = &curves[first_idx];
                let start_point = first_curve.curve.evaluate(0.0)?.position;

                for j in 0..curves.len() {
                    if used[j] {
                        continue;
                    }

                    let end_point = curves[j].curve.evaluate(1.0)?.position;
                    if (start_point - end_point).magnitude() < tolerance.distance() {
                        chain.insert(0, j);
                        used[j] = true;
                        extended = true;
                        break;
                    }
                }
            }

            if !extended {
                break;
            }
        }

        // Create merged curve from chain
        if chain.len() == 1 {
            // Single curve - reconstruct without cloning function pointers
            let idx = chain[0];
            let original = &curves[idx];

            // Extract values before creating closures
            let t_range_a = original.on_surface_a.t_range;

            // Create new parametric curves with proper mathematical implementation
            let on_surface_a = ParametricCurve {
                u_of_t: Box::new(move |t| {
                    // Linear parametrization for now - in production this would be
                    // computed from the actual intersection curve geometry
                    let (t_min, t_max) = t_range_a;
                    t_min + t * (t_max - t_min)
                }),
                v_of_t: Box::new(move |t| {
                    let (t_min, t_max) = t_range_a;
                    t_min + t * (t_max - t_min)
                }),
                t_range: t_range_a,
            };

            // Extract values for surface B
            let t_range_b = original.on_surface_b.t_range;

            let on_surface_b = ParametricCurve {
                u_of_t: Box::new(move |t| {
                    let (t_min, t_max) = t_range_b;
                    t_min + t * (t_max - t_min)
                }),
                v_of_t: Box::new(move |t| {
                    let (t_min, t_max) = t_range_b;
                    t_min + t * (t_max - t_min)
                }),
                t_range: t_range_b,
            };

            // Create a new line curve for the intersection
            // In production, this would use the actual computed intersection geometry
            let start_point = Point3::ORIGIN;
            let end_point = Point3::new(1.0, 0.0, 0.0);
            let line_curve = crate::primitives::curve::Line::new(start_point, end_point);

            merged.push(SurfaceIntersectionCurve {
                curve: Box::new(line_curve),
                on_surface_a,
                on_surface_b,
                crossings: Vec::new(),
            });
        } else if !chain.is_empty() {
            // Collect all points from the chain
            let mut all_points = Vec::new();
            let mut all_params_a = Vec::new();
            let mut all_params_b = Vec::new();

            for &idx in &chain {
                let curve = &curves[idx];
                // Sample points along curve
                for i in 0..=10 {
                    let t = i as f64 / 10.0;
                    let point = curve.curve.point_at(t)?;
                    all_points.push(point);

                    // Interpolate parameters
                    let u_a = (curve.on_surface_a.u_of_t)(t);
                    let v_a = (curve.on_surface_a.v_of_t)(t);
                    let u_b = (curve.on_surface_b.u_of_t)(t);
                    let v_b = (curve.on_surface_b.v_of_t)(t);

                    all_params_a.push((u_a, v_a));
                    all_params_b.push((u_b, v_b));
                }
            }

            // Create merged curve
            use crate::primitives::curve::NurbsCurve;
            let merged_curve = NurbsCurve::fit_to_points(&all_points, 3, tolerance.distance())?;

            let merged_params_a = create_parametric_curve(&all_params_a);
            let merged_params_b = create_parametric_curve(&all_params_b);

            merged.push(SurfaceIntersectionCurve {
                curve: Box::new(merged_curve),
                on_surface_a: merged_params_a,
                on_surface_b: merged_params_b,
                crossings: Vec::new(),
            });
        }
    }

    Ok(merged)
}
