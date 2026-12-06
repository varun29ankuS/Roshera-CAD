use super::*;

/// Clip a closed cutting circle to a planar face's outer trim loop.
///
/// The cutting circles produced by perpendicular plane-cylinder and
/// plane-sphere intersections lie *in* the planar face's plane by
/// construction — the circle's normal equals the plane's normal and
/// the circle's center lies on the plane. Under that hypothesis we can
/// project the circle and the face's polygon edges into the plane's
/// `(u_dir, v_dir)` frame and solve circle-segment quadratics in 2D.
///
/// Returns the angular sub-arc of `[0, 2π)` (in the circle's intrinsic
/// frame) that lies inside the face's outer loop. See
/// `CircleClipOutcome` for the variants.
///
/// References:
/// - Patrikalakis & Maekawa (2002), §11 "Boolean operations on B-Rep solids"
/// - Hoffmann (1989), Geometric and Solid Modeling, Ch. 8
pub(super) fn clip_circle_to_planar_face(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<CircleClipOutcome> {
    use crate::primitives::curve::Line;
    use crate::primitives::surface::Plane;

    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_id".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_id),
        })?;

    let surface =
        model
            .surfaces
            .get(face.surface_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "surface_id".to_string(),
                expected: "valid surface ID".to_string(),
                received: format!("{:?}", face.surface_id),
            })?;

    if surface.surface_type() != SurfaceType::Plane {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    let plane = match surface.as_any().downcast_ref::<Plane>() {
        Some(p) => p,
        None => return Ok(CircleClipOutcome::NotApplicable),
    };

    // Coplanarity check: the circle's center must lie on the plane and
    // the circle's normal must align (parallel/antiparallel) with the
    // plane's normal. If not, the 2D-projection trick is not exact and
    // we fall through to the unclipped pass-through path.
    let center3 = circle.center();
    let center_distance_to_plane = (center3 - plane.origin).dot(&plane.normal);
    if center_distance_to_plane.abs() > tolerance.distance() {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    let normal_alignment = circle.normal().dot(&plane.normal).abs();
    if (1.0 - normal_alignment) > 1e-9 {
        return Ok(CircleClipOutcome::NotApplicable);
    }

    let radius = circle.radius();
    if radius <= tolerance.distance() {
        return Ok(CircleClipOutcome::NotApplicable);
    }

    let boundary_edges = get_face_boundary_edges(model, face_id)?;
    if boundary_edges.is_empty() {
        return Ok(CircleClipOutcome::NotApplicable);
    }

    // Recover circle's intrinsic frame `(x_axis_3d, y_axis_3d)` via curve
    // sampling. Circle::evaluate(t) maps t ∈ [0, 1] to angle = 2π·t in
    // the (x_axis, y_axis) frame, so:
    //   x_axis_3d = (P(0)    - C) / r   (angle = 0)
    //   y_axis_3d = (P(0.25) - C) / r   (angle = π/2)
    // Sampling avoids exposing the wrapped Arc's private x_axis field.
    let p_at_zero = circle
        .evaluate(0.0)
        .map_err(|e| OperationError::NumericalError(format!("{:?}", e)))?
        .position;
    let p_at_quarter = circle
        .evaluate(0.25)
        .map_err(|e| OperationError::NumericalError(format!("{:?}", e)))?
        .position;
    let inv_r = 1.0 / radius;
    let x_axis_3d = (p_at_zero - center3) * inv_r;
    let y_axis_3d = (p_at_quarter - center3) * inv_r;

    // DISC fast-path (BOOL #7): a planar face bounded by a SINGLE closed circular
    // edge (a cone/cylinder cap disc) has no straight-line edges, so the polygon
    // clipper below bails (NotApplicable on the first non-Line edge) and a
    // coplanar cutting circle is never trimmed to the disc. A cutting circle
    // LARGER than the disc (the sphere equator r6 vs a cone base disc r5) is then
    // never dropped → it spuriously over-splits the other operand (cone∪sphere
    // over-inclusion). Clip the cutting circle against the disc circle-vs-circle.
    {
        use crate::primitives::curve::Circle as CircleCurve;
        let disc = (boundary_edges.len() == 1)
            .then(|| boundary_edges[0].0)
            .and_then(|eid| model.edges.get(eid))
            .and_then(|e| model.curves.get(e.curve_id))
            .and_then(|c| {
                c.as_any()
                    .downcast_ref::<CircleCurve>()
                    .map(|circ| (circ.center(), circ.radius()))
            });
        if let Some((dc, dr)) = disc {
            let tol = tolerance.distance();
            let delta = dc - center3;
            let d = (delta - plane.normal * delta.dot(&plane.normal)).magnitude();
            if d <= tol {
                // Concentric: classify by radius.
                if radius < dr - tol {
                    return Ok(CircleClipOutcome::Full);
                } else if radius > dr + tol {
                    return Ok(CircleClipOutcome::Misses);
                }
                return Ok(CircleClipOutcome::NotApplicable); // coincident boundary
            }
            if d + radius <= dr + tol {
                return Ok(CircleClipOutcome::Full); // cutting circle inside the disc
            }
            if d >= dr + radius - tol || radius >= d + dr - tol {
                return Ok(CircleClipOutcome::Misses); // separate, or encircles the disc
            }
            // Two coplanar circles intersect → keep the arc inside the disc.
            let e_hat = (delta - plane.normal * delta.dot(&plane.normal)) * (1.0 / d);
            let a = (d * d + radius * radius - dr * dr) / (2.0 * d);
            let h = (radius * radius - a * a).max(0.0).sqrt();
            let perp = plane.normal.cross(&e_hat);
            let ang = |p: Point3| -> f64 {
                let local = p - center3;
                let mut t = local.dot(&y_axis_3d).atan2(local.dot(&x_axis_3d));
                if t < 0.0 {
                    t += std::f64::consts::TAU;
                }
                t
            };
            let (mut t1, mut t2) = (
                ang(center3 + e_hat * a + perp * h),
                ang(center3 + e_hat * a - perp * h),
            );
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            let mid = 0.5 * (t1 + t2);
            let mid_pt =
                center3 + x_axis_3d * (radius * mid.cos()) + y_axis_3d * (radius * mid.sin());
            let md = mid_pt - dc;
            let mid_inside = (md - plane.normal * md.dot(&plane.normal)).magnitude() < dr;
            let (start, sweep) = if mid_inside {
                (t1, t2 - t1)
            } else {
                (t2, std::f64::consts::TAU - (t2 - t1))
            };
            return Ok(CircleClipOutcome::Arc {
                start_angle: start,
                sweep_angle: sweep,
            });
        }
    }

    let origin = plane.origin;
    let u_dir = plane.u_dir;
    let v_dir = plane.v_dir;
    let project = |p: Point3| -> (f64, f64) {
        let d = p - origin;
        (d.dot(&u_dir), d.dot(&v_dir))
    };

    let (cu, cv) = project(center3);

    // Build the boundary polygon from the loop's ORDERED vertices (walked by
    // shared endpoints), NOT from each edge's intrinsic `start` — the boundary
    // edges are not stored in a head-to-tail chain and an edge's intrinsic
    // direction need not match the loop traversal, so projecting `edge.start`
    // per edge yields a SCRAMBLED, self-intersecting polygon. The 2D
    // point-in-polygon test then gives orientation-dependent garbage (e.g. a
    // box +X cap rejecting its own concentric cutting circle while the −X cap
    // accepts it), dropping the cutting curve and corrupting the boolean.
    let edge_ids: Vec<EdgeId> = boundary_edges.iter().map(|&(e, _)| e).collect();
    let poly_uv: Vec<(f64, f64)> = extract_cycle_vertices_3d(&edge_ids, model)
        .iter()
        .map(|p| project(*p))
        .collect();
    let mut hits_theta: Vec<f64> = Vec::new();

    let r2 = radius * radius;
    let edge_param_slack = 1e-9_f64;

    for &(edge_id, _) in &boundary_edges {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "edge_id".to_string(),
                expected: "valid edge ID".to_string(),
                received: format!("{:?}", edge_id),
            })?;
        let curve_obj =
            model
                .curves
                .get(edge.curve_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "curve_id".to_string(),
                    expected: "valid curve ID".to_string(),
                    received: format!("{:?}", edge.curve_id),
                })?;

        // Require straight-line boundary edges. CAD planar faces in the
        // Tier-1 box-cylinder/box-sphere scenario are line-bounded by
        // construction; non-line edges would invalidate the analytical
        // quadratic and we fall through.
        let edge_line = match curve_obj.as_any().downcast_ref::<Line>() {
            Some(l) => l,
            None => return Ok(CircleClipOutcome::NotApplicable),
        };

        let (eu0, ev0) = project(edge_line.start);
        let (eu1, ev1) = project(edge_line.end);

        // Solve `|(E0 + s·dE) - C|² = r²` for `s ∈ [0, 1]` in the plane's
        // 2D frame. With `dE = (edu, edv)`, `q = (eu0-cu, ev0-cv)`:
        //   |dE|² s² + 2·(q · dE) s + (|q|² - r²) = 0
        let edu = eu1 - eu0;
        let edv = ev1 - ev0;
        let qu = eu0 - cu;
        let qv = ev0 - cv;
        let aa = edu * edu + edv * edv;
        if aa < 1e-24 {
            // Degenerate edge: skip; adjacent edges will pick up the
            // shared vertex if relevant.
            continue;
        }
        let bb = 2.0 * (qu * edu + qv * edv);
        let cc = qu * qu + qv * qv - r2;
        let disc = bb * bb - 4.0 * aa * cc;
        if disc < 0.0 {
            continue;
        }
        let sqrt_disc = disc.sqrt();
        let two_aa = 2.0 * aa;
        // Tangent-root detection: when disc is below tolerance, emit a
        // single hit `s = -b / (2a)` to avoid duplicate angular
        // crossings that would corrupt the parity of the inside test.
        let tangent = sqrt_disc < tolerance.distance();
        let roots: &[f64] = if tangent { &[0.0] } else { &[1.0, -1.0] };
        for &sign in roots {
            let s = if tangent {
                -bb / two_aa
            } else {
                (-bb + sign * sqrt_disc) / two_aa
            };
            if !(s >= -edge_param_slack && s <= 1.0 + edge_param_slack) {
                continue;
            }
            let s_clamped = s.clamp(0.0, 1.0);
            // Recover the 3D hit point and compute its angle in the
            // circle's intrinsic frame.
            let hu = eu0 + s_clamped * edu;
            let hv = ev0 + s_clamped * edv;
            let hit_3d = origin + u_dir * hu + v_dir * hv;
            let local = hit_3d - center3;
            let cos_theta = local.dot(&x_axis_3d);
            let sin_theta = local.dot(&y_axis_3d);
            let mut theta = sin_theta.atan2(cos_theta);
            if theta < 0.0 {
                theta += std::f64::consts::TAU;
            }
            hits_theta.push(theta);
        }
    }

    // Merge hits within an arc-length tolerance ε = tol / r (radians).
    // Without this, a circle crossing exactly through a polygon vertex
    // produces two hits within numerical noise, which would corrupt the
    // inside/outside parity test.
    let merge_eps = (tolerance.distance() / radius).max(1e-12);
    hits_theta.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    hits_theta.dedup_by(|a, b| (*a - *b).abs() < merge_eps);

    let center_inside = point_in_polygon_2d(cu, cv, &poly_uv);

    match hits_theta.len() {
        0 => {
            // Circle lies entirely on one side of every boundary edge.
            // Use the center to disambiguate (entirely inside vs. outside).
            Ok(if center_inside {
                CircleClipOutcome::Full
            } else {
                CircleClipOutcome::Misses
            })
        }
        1 => {
            // Tangent grazing: keep the full circle when the center is
            // interior; otherwise the circle externally touches the
            // boundary at a single point and contributes nothing.
            Ok(if center_inside {
                CircleClipOutcome::Full
            } else {
                CircleClipOutcome::Misses
            })
        }
        2 => {
            let t1 = hits_theta[0];
            let t2 = hits_theta[1];
            // Test the midpoint of the (t1 → t2) sub-arc. If it lies
            // inside the polygon, that arc is the keep interval;
            // otherwise the wrap-around (t2 → 2π → t1) arc is.
            let mid = 0.5 * (t1 + t2);
            let mid_local = x_axis_3d * (radius * mid.cos()) + y_axis_3d * (radius * mid.sin());
            let mid_3d = center3 + mid_local;
            let (mu, mv) = project(mid_3d);
            let mid_inside = point_in_polygon_2d(mu, mv, &poly_uv);
            let (start, sweep) = if mid_inside {
                (t1, t2 - t1)
            } else {
                (t2, std::f64::consts::TAU - (t2 - t1))
            };
            Ok(CircleClipOutcome::Arc {
                start_angle: start,
                sweep_angle: sweep,
            })
        }
        _ => {
            // 4+ crossings — circle weaves through a non-convex face or
            // grazes multiple shared vertices. The single-arc result
            // shape can't represent multi-arc retention; downstream
            // DCEL-based splitting handles this exactly.
            Ok(CircleClipOutcome::NotApplicable)
        }
    }
}
