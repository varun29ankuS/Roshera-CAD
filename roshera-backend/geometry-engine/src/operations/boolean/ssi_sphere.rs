use super::*;

pub(super) fn plane_sphere_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::surface::Sphere;

    // Identify the sphere by DOWNCAST, not surface_type(): the plane side may
    // be any geometrically-planar surface (e.g. a flat RuledSurface extrusion
    // wall classified Planar by the dispatcher). See the #40 note in
    // `plane_cylinder_intersection`.
    let (plane, sphere) = if surface_b.as_any().is::<Sphere>() {
        (surface_a, surface_b)
    } else if surface_a.as_any().is::<Sphere>() {
        (surface_b, surface_a)
    } else {
        // Sphere-KIND but not the concrete analytic Sphere — marching
        // fallback (KNOWN_BUGS #40 pattern).
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    // Get plane properties
    let plane_eval = plane.evaluate_full(0.0, 0.0)?;
    let plane_normal = plane_eval.normal;
    let plane_point = plane_eval.position;

    // Get sphere properties by downcasting
    let sphere_any = sphere.as_any();
    let sphere_impl = sphere_any
        .downcast_ref::<Sphere>()
        .ok_or_else(|| OperationError::InternalError("Failed to downcast sphere".to_string()))?;

    let sphere_center = sphere_impl.center;
    let sphere_radius = sphere_impl.radius;

    // Calculate distance from sphere center to plane
    let center_to_plane_vec = sphere_center - plane_point;
    let distance_to_plane = center_to_plane_vec.dot(&plane_normal);
    let abs_distance = distance_to_plane.abs();

    // Check intersection cases
    if abs_distance > sphere_radius + tolerance.distance() {
        // No intersection - plane is too far from sphere
        return Ok(vec![]);
    }

    if abs_distance > sphere_radius - tolerance.distance() {
        // Tangent case - intersection is a single point (degenerate circle with radius = 0)
        // For practical purposes, we return empty as this doesn't create a meaningful curve
        return Ok(vec![]);
    }

    // Regular intersection - result is a circle
    let circle_radius =
        (sphere_radius * sphere_radius - distance_to_plane * distance_to_plane).sqrt();
    let circle_center = sphere_center - plane_normal * distance_to_plane;

    // Create circle curve
    use crate::primitives::curve::Circle;
    let circle = Circle::new(circle_center, plane_normal, circle_radius)?;

    // Create parametric representations
    let params_a = compute_circle_plane_parameters(&circle, plane_point, plane_normal)?;
    let params_b = compute_circle_sphere_parameters(&circle, sphere_impl)?;

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(circle),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    };

    Ok(vec![curve])
}

/// Closed-form sphere–sphere intersection.
///
/// Two spheres that properly overlap meet in a circle lying on their radical
/// plane (perpendicular to the line of centres). Emitting that intersection as
/// an exact `Circle` primitive — rather than letting the marching solver fit it
/// as a `NurbsCurve` — is what lets `split_sphere_face_by_circles` recognise and
/// imprint the cut (its region builder keys on `Circle`); without this, the
/// marched NURBS fails the `Circle` downcast, the cut is dropped, and the
/// boolean silently returns a whole operand (the #89 root cause).
///
/// Degenerate configurations (concentric, externally separate or tangent,
/// one-inside-the-other or internally tangent) carry no proper cutting circle
/// and return empty, mirroring `plane_sphere_intersection`'s tangent handling.
pub(super) fn sphere_sphere_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Sphere;

    let sphere_a = surface_a
        .as_any()
        .downcast_ref::<Sphere>()
        .ok_or_else(|| OperationError::InternalError("Failed to downcast sphere A".to_string()))?;
    let sphere_b = surface_b
        .as_any()
        .downcast_ref::<Sphere>()
        .ok_or_else(|| OperationError::InternalError("Failed to downcast sphere B".to_string()))?;

    let c0 = sphere_a.center;
    let r0 = sphere_a.radius;
    let c1 = sphere_b.center;
    let r1 = sphere_b.radius;

    let axis_vec = c1 - c0;
    let d = axis_vec.magnitude();
    let tol = tolerance.distance();

    // Concentric: no unique radical plane.
    if d < tol {
        return Ok(vec![]);
    }
    // Externally separate or externally tangent: no proper lens.
    if d > r0 + r1 - tol {
        return Ok(vec![]);
    }
    // One sphere inside the other, or internally tangent: no proper lens.
    if d < (r0 - r1).abs() + tol {
        return Ok(vec![]);
    }

    let axis = axis_vec * (1.0 / d);
    // Signed distance from c0, along the centre line, to the radical plane:
    //   a = (d² + r0² − r1²) / (2d)
    let a = (d * d + r0 * r0 - r1 * r1) / (2.0 * d);
    let r_sq = r0 * r0 - a * a;
    if r_sq <= tol * tol {
        // Numerically degenerate lens (circle radius → 0): treat as tangent.
        return Ok(vec![]);
    }
    let circle_radius = r_sq.sqrt();
    let circle_center = c0 + axis * a;

    let circle = Circle::new(circle_center, axis, circle_radius)?;

    // Parametric image of the cut circle on each sphere's UV domain.
    let params_a = compute_circle_sphere_parameters(&circle, sphere_a)?;
    let params_b = compute_circle_sphere_parameters(&circle, sphere_b)?;

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(circle),
        on_surface_a: create_parametric_curve(&params_a),
        on_surface_b: create_parametric_curve(&params_b),
        crossings: Vec::new(),
    };

    Ok(vec![curve])
}

/// Closed-form cylinder(lateral)–sphere intersection for a COAXIAL sphere
/// (centre on the cylinder axis) — BOOL #7. A cylinder lateral `radial = rc`
/// meets a sphere of radius `rs` centred at axial position `s` on the axis where
/// `rc² + (t − s)² = rs²` (t = axial coord), i.e. two circles at
/// `t = s ± √(rs² − rc²)` of radius `rc`. Cases:
///   * rs > rc (sphere pokes THROUGH the wall): two transverse circles (clipped
///     to the cylinder's finite axial extent).
///   * rs ≤ rc (sphere tangent to, or inside, the wall): NO transverse section —
///     return empty. The sphere does not separate the lateral, so the difference
///     takes the enclosed-void path. (The marching solver wrongly traced the
///     tangent equator circle for rs=rc → ~200 open edges; this is the fix.)
/// An OFF-axis sphere cuts the cylinder in a general quartic with no closed form
/// here — fall back to the (now step-capped) marching solver. Cap faces are
/// PLANAR and dispatch to `plane_sphere_intersection` separately.
pub(super) fn cylinder_sphere_intersection(
    surface_a: &dyn Surface,
    surface_b: &dyn Surface,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::{Cylinder, Sphere};

    // Identify which operand is the cylinder; keep (a, b) ordering for the
    // parametric images.
    let (cyl, sphere, cyl_is_a) = if let (Some(c), Some(s)) = (
        surface_a.as_any().downcast_ref::<Cylinder>(),
        surface_b.as_any().downcast_ref::<Sphere>(),
    ) {
        (c, s, true)
    } else if let (Some(s), Some(c)) = (
        surface_a.as_any().downcast_ref::<Sphere>(),
        surface_b.as_any().downcast_ref::<Cylinder>(),
    ) {
        (c, s, false)
    } else {
        // Cylinder/Sphere KIND but not the concrete analytic types — marching
        // fallback (KNOWN_BUGS #40 pattern).
        return march_surface_intersection(surface_a, surface_b, tolerance);
    };

    let axis = cyl.axis;
    let origin = cyl.origin;
    let rc = cyl.radius;
    let rs = sphere.radius;
    let tol = tolerance.distance();

    // Sphere centre in the cylinder's axial/radial frame.
    let rel = sphere.center - origin;
    let s_axial = rel.dot(&axis);
    let d = (rel - axis * s_axial).magnitude(); // radial offset from the axis

    // Off-axis → general-position QSIC (bool7 residual): one bite loop or
    // two pierce ovals, exact on both surfaces (`qsic_curve` module docs).
    // Refusals — near-tangency (#86 class), rim-straddling loops — return
    // `None` and the step-capped marching fallback keeps ownership.
    if d > tol {
        if let Some(curves) = cylinder_sphere_general_quartic(cyl, sphere, cyl_is_a, tolerance)? {
            return Ok(curves);
        }
        return march_surface_intersection(surface_a, surface_b, tolerance);
    }

    let disc = rs * rs - rc * rc;
    if disc <= tol * tol {
        // rs ≤ rc: tangent to or inside the wall — no separating section.
        return Ok(vec![]);
    }
    let off = disc.sqrt();

    let (h_lo, h_hi) = match cyl.height_limits {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (f64::NEG_INFINITY, f64::INFINITY),
    };

    let mut curves = Vec::new();
    for t in [s_axial - off, s_axial + off] {
        if t < h_lo - tol || t > h_hi + tol {
            continue; // circle lies beyond the cylinder's finite extent
        }
        let circle = Circle::new(origin + axis * t, axis, rc)?;
        let params_cyl = compute_circle_cylinder_parameters(&circle, cyl)?;
        let params_sph = compute_circle_sphere_parameters(&circle, sphere)?;
        let (on_surface_a, on_surface_b) = if cyl_is_a {
            (
                create_parametric_curve(&params_cyl),
                create_parametric_curve(&params_sph),
            )
        } else {
            (
                create_parametric_curve(&params_sph),
                create_parametric_curve(&params_cyl),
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

/// GENERAL-POSITION cylinder×sphere intersection (the bool7 residual): the
/// sphere centre is OFF the cylinder axis (`d > τ`), so the intersection is a
/// genuine spatial quartic — no circle special case applies. The regime is
/// CLOSED FORM in the sphere case (`qsic_curve` module docs: the resolvent
/// discriminant is the pure cosine `Δ/4 = α + β·cos(θ−θ_m)`, `α = r_s²−r_c²−d²`,
/// `β = 2 r_c d`):
///
///   * `r_s > r_c + d`   — FULL PIERCE: the cylinder passes completely through
///     the sphere → two closed ovals ([`QsicCurve::full_oval_on_sphere`]),
///     encircling rings on the cylinder wall, two caps + a two-hole barrel on
///     the sphere;
///   * `|r_c − d| < r_s < r_c + d` — PARTIAL BITE: one closed loop on the
///     exact branch-point-regularized φ-chart
///     ([`QsicCurve::sphere_bite_loop`]) — a window on the cylinder wall, a
///     lens cap on the sphere;
///   * `r_s < |r_c − d|` or `d > r_c + r_s` — NON-REACHING: the sphere never
///     touches the (infinite) lateral → analytically EMPTY (`Some(vec![])`),
///     the same typed no-curve outcome the coaxial path returns for enclosed
///     spheres.
///
/// HONESTY FENCES (→ `Ok(None)`, marching fallback keeps ownership — the #86
/// near-tangency class stays typed-refused, never approximated):
///
///   * tangency clearance: both `|r_s − (r_c + d)|` and `|r_s − |r_c − d||`
///     must exceed `authority::TAU_COINCIDE` (1e-5). The tangency-adjacent
///     features scale as `√(clearance·R)` ≥ ~3e-3 for unit-scale radii —
///     REAL geometry above every weld/absorb reach per the two-regime model
///     (the derivation the authority requires for a new gate; this is a
///     derived reach, not a fresh constant);
///   * axial containment: a loop/oval that crosses the cylinder's finite rim
///     is refused (the band/window splitters own only rim-clear loops; a
///     straddler would need cap-edge co-splitting that does not exist yet).
///     Ovals falling ENTIRELY beyond the extent are skipped (no cut on this
///     face — mirrors the coaxial circle path's extent check).
///
/// Each emitted loop carries FOUR exact quarter-point pre-split crossings —
/// the same `presplit_cyl_cyl_quartic_loops` shared-arc mechanism the cyl-cyl
/// ovals use (manifold by construction across both operand walls).
fn cylinder_sphere_general_quartic(
    cyl: &crate::primitives::surface::Cylinder,
    sphere: &crate::primitives::surface::Sphere,
    cyl_is_a: bool,
    tolerance: &Tolerance,
) -> OperationResult<Option<Vec<SurfaceIntersectionCurve>>> {
    use crate::primitives::qsic_curve::QsicCurve;

    let trace = std::env::var("ROSHERA_BOOL_TRACE").is_ok();
    let axis = cyl.axis;
    let origin = cyl.origin;
    let rc = cyl.radius;
    let rs = sphere.radius;
    let tol = tolerance.distance();

    let rel = sphere.center - origin;
    let s_axial = rel.dot(&axis);
    let d = (rel - axis * s_axial).magnitude();

    // Tangency clearances (module doc): positive outer = bite side of the
    // outer tangency; positive inner = the sphere genuinely reaches the wall.
    let margin = crate::math::authority::TAU_COINCIDE;
    let outer_clearance = (rc + d) - rs; // < 0 → full pierce
    let inner_clearance = rs - (rc - d).abs();

    if inner_clearance < -margin {
        // Non-reaching: analytically no lateral curve.
        if trace {
            eprintln!(
                "[bool]     cyl_sphere_general: NON-REACHING (inner clearance {inner_clearance:.3e}) → empty"
            );
        }
        return Ok(Some(vec![]));
    }
    if inner_clearance.abs() <= margin || outer_clearance.abs() <= margin {
        // #86 near-tangency band — typed refusal, marcher keeps ownership.
        if trace {
            eprintln!(
                "[bool]     cyl_sphere_general: NEAR-TANGENT (outer {outer_clearance:.3e}, \
                 inner {inner_clearance:.3e}, margin {margin:.1e}) → marcher"
            );
        }
        return Ok(None);
    }

    let (h_lo, h_hi) = match cyl.height_limits {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (f64::NEG_INFINITY, f64::INFINITY),
    };
    // Extent classification for a loop spanning [lo, hi] axially.
    #[derive(PartialEq)]
    enum Extent {
        Inside,
        Outside,
        Straddles,
    }
    let classify_extent = |lo: f64, hi: f64| -> Extent {
        if hi < h_lo - tol || lo > h_hi + tol {
            Extent::Outside
        } else if lo > h_lo + tol && hi < h_hi - tol {
            Extent::Inside
        } else {
            Extent::Straddles
        }
    };

    let emit = |quartic: QsicCurve| -> OperationResult<SurfaceIntersectionCurve> {
        // Four exact quarter-point pre-split crossings (Defect-C/D shared-arc
        // machinery; both operand walls resolve the SAME VertexId per point).
        let mut crossings = Vec::with_capacity(4);
        for k in 0..4 {
            let t = k as f64 * 0.25;
            let p = quartic.point_at(t).map_err(|e| {
                OperationError::InvalidGeometry(format!(
                    "cyl-sphere quartic pre-split point eval (t={t}): {e:?}"
                ))
            })?;
            crossings.push(p);
        }
        let params_cyl = compute_quartic_cylinder_parameters(&quartic, cyl)?;
        let params_sph = compute_quartic_sphere_parameters(&quartic, sphere)?;
        let (on_surface_a, on_surface_b) = if cyl_is_a {
            (
                create_parametric_curve(&params_cyl),
                create_parametric_curve(&params_sph),
            )
        } else {
            (
                create_parametric_curve(&params_sph),
                create_parametric_curve(&params_cyl),
            )
        };
        Ok(SurfaceIntersectionCurve {
            curve: Box::new(quartic),
            on_surface_a,
            on_surface_b,
            crossings,
        })
    };

    if outer_clearance < 0.0 {
        // FULL PIERCE — two ovals, closed-form axial extents
        // s±(θ) = s_axial ± √(α + β·cosψ) ∈ s_axial ± [√(α−β), √(α+β)].
        let alpha = rs * rs - rc * rc - d * d;
        let beta = 2.0 * rc * d;
        // outer_clearance < −margin ⟹ α − β = (r_s−(r_c+d))(r_s+r_c+d) > 0.
        let lo_off = (alpha - beta).max(0.0).sqrt();
        let hi_off = (alpha + beta).sqrt();
        let mut curves = Vec::with_capacity(2);
        for branch in [1.0f64, -1.0f64] {
            let (ext_lo, ext_hi) = if branch > 0.0 {
                (s_axial + lo_off, s_axial + hi_off)
            } else {
                (s_axial - hi_off, s_axial - lo_off)
            };
            match classify_extent(ext_lo, ext_hi) {
                Extent::Outside => continue, // beyond the finite wall — no cut
                Extent::Straddles => {
                    if trace {
                        eprintln!(
                            "[bool]     cyl_sphere_general: pierce oval (branch {branch}) \
                             straddles a rim [{ext_lo:.4},{ext_hi:.4}] vs [{h_lo:.4},{h_hi:.4}] → marcher"
                        );
                    }
                    return Ok(None);
                }
                Extent::Inside => {}
            }
            let quartic =
                match QsicCurve::full_oval_on_sphere(sphere.center, rs, origin, axis, rc, branch) {
                    Ok(q) => q,
                    Err(e) => {
                        if trace {
                            eprintln!(
                                "[bool]     cyl_sphere_general: full_oval_on_sphere declined \
                             (branch {branch}): {e:?} → marcher"
                            );
                        }
                        return Ok(None);
                    }
                };
            curves.push(emit(quartic)?);
        }
        if trace {
            eprintln!(
                "[bool]     cyl_sphere_general: FULL PIERCE — {} oval(s) (rc={rc} rs={rs} d={d:.4})",
                curves.len()
            );
        }
        return Ok(Some(curves));
    }

    // PARTIAL BITE — one closed loop, axial extent s_axial ± w.
    let w = (rs * rs - (rc - d) * (rc - d)).max(0.0).sqrt();
    if classify_extent(s_axial - w, s_axial + w) != Extent::Inside {
        if trace {
            eprintln!(
                "[bool]     cyl_sphere_general: bite loop not strictly inside the wall extent \
                 [{:.4},{:.4}] vs [{h_lo:.4},{h_hi:.4}] → marcher",
                s_axial - w,
                s_axial + w
            );
        }
        return Ok(None);
    }
    let quartic = match QsicCurve::sphere_bite_loop(sphere.center, rs, origin, axis, rc, margin) {
        Ok(q) => q,
        Err(e) => {
            if trace {
                eprintln!(
                    "[bool]     cyl_sphere_general: sphere_bite_loop declined: {e:?} → marcher"
                );
            }
            return Ok(None);
        }
    };
    if trace {
        eprintln!(
            "[bool]     cyl_sphere_general: PARTIAL BITE — one loop (rc={rc} rs={rs} d={d:.4} w={w:.4})"
        );
    }
    Ok(Some(vec![emit(quartic)?]))
}

/// UV samples of a [`QsicCurve`] on a sphere it lies on (mirror of
/// [`compute_quartic_cylinder_parameters`]; 64 samples).
fn compute_quartic_sphere_parameters(
    quartic: &crate::primitives::qsic_curve::QsicCurve,
    sphere: &crate::primitives::surface::Sphere,
) -> OperationResult<Vec<(f64, f64)>> {
    let mut params = Vec::new();
    const NUM_SAMPLES: usize = 64;
    for i in 0..NUM_SAMPLES {
        let t = (i as f64) / (NUM_SAMPLES as f64);
        let point = quartic.point_at(t)?;
        let (u, v) = sphere.closest_point(&point, Tolerance::default())?;
        params.push((u, v));
    }
    Ok(params)
}
