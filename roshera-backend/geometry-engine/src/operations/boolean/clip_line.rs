use super::*;

/// Outcome of attempting to clip a cutting line to a face's trim boundary.
#[derive(Debug, Clone, Copy)]
pub(super) enum ClipOutcome {
    /// Line lies (partly) inside the face; keep the `[t_min, t_max]` segment
    /// on the original line (with `t_min < t_max`, both clamped to `[0, 1]`).
    Trimmed(f64, f64),
    /// Line does not enter the face's trim region. Caller should drop the
    /// face pair from the intersection list.
    Misses,
    /// Face is not planar, or its outer loop has non-line edges. Caller
    /// should pass the original cutting curve through unchanged (the 1e6
    /// extent cap in `create_line_intersection_curve` keeps it finite).
    NotApplicable,
}

/// Clip a straight cutting line to a planar face's outer trim loop.
///
/// The cutting line (produced by `plane_plane_intersection`) already lies
/// in the face's plane by construction, so we can project the line and the
/// face's boundary edges into the plane's `(u_dir, v_dir)` frame and run
/// 2D segment-segment intersections.
///
/// Returns the parameter interval `[t_min, t_max]` on the original 3D line
/// (via `line.point_at(t)`) that lies inside the face's outer loop.
pub(super) fn clip_line_to_planar_face(
    line: &crate::primitives::curve::Line,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<ClipOutcome> {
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

    // Accept any planar surface, not just `Plane` — extrusion side walls
    // are RuledSurface but geometrically planar, and the boolean
    // dispatch already routes their intersection through the analytical
    // plane-plane handler (see `surface_surface_intersection`). Without
    // this generalisation the trim would silently fall through to the
    // unbounded [0, 1] interval and break downstream face-splitting.
    let (origin, u_dir, v_dir) = if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
        (plane.origin, plane.u_dir, plane.v_dir)
    } else if surface.is_planar(*tolerance) {
        let eval = match surface.evaluate_full(0.0, 0.0) {
            Ok(e) => e,
            Err(_) => return Ok(ClipOutcome::NotApplicable),
        };
        let normal = eval.normal;
        // Build an orthonormal basis (u_dir, v_dir, normal) for the plane.
        let helper = if normal.x.abs() < 0.9 {
            Vector3::X
        } else {
            Vector3::Y
        };
        let u_dir = match normal.cross(&helper).normalize() {
            Ok(v) => v,
            Err(_) => return Ok(ClipOutcome::NotApplicable),
        };
        let v_dir = match normal.cross(&u_dir).normalize() {
            Ok(v) => v,
            Err(_) => return Ok(ClipOutcome::NotApplicable),
        };
        (eval.position, u_dir, v_dir)
    } else {
        return Ok(ClipOutcome::NotApplicable);
    };

    let boundary_edges = get_face_boundary_edges(model, face_id)?;
    if boundary_edges.is_empty() {
        return Ok(ClipOutcome::NotApplicable);
    }

    // 2D projection helper: a point P in 3D maps to
    // (u, v) = ((P - origin)·u_dir, (P - origin)·v_dir) under the plane's
    // orthonormal frame. Because u_dir ⟂ v_dir ⟂ normal, the in-plane
    // distance equals the 3D distance — parameter `t` on the cutting line
    // coincides with the 2D parameter after projection.
    let project = |p: Point3| -> (f64, f64) {
        let d = p - origin;
        (d.dot(&u_dir), d.dot(&v_dir))
    };

    // Project cutting line endpoints. `line.start` corresponds to t=0,
    // `line.end` to t=1 (see `Line::evaluate` at curve.rs:543).
    let (lu0, lv0) = project(line.start);
    let (lu1, lv1) = project(line.end);
    let ldu = lu1 - lu0;
    let ldv = lv1 - lv0;

    // Guard against degenerate cutting lines (should not happen — the
    // surface-intersection line direction is unit-length * line_extent).
    let line_len_sq = ldu * ldu + ldv * ldv;
    if line_len_sq <= tolerance.distance() * tolerance.distance() {
        return Ok(ClipOutcome::NotApplicable);
    }

    // Collect 2D polygon vertices for the outer loop (for point-in-polygon)
    // and accumulate crossing parameters along the cutting line.
    let mut poly_uv: Vec<(f64, f64)> = Vec::with_capacity(boundary_edges.len());
    let mut crossings: Vec<f64> = Vec::new();

    // Param-slack on the boundary edge — relative to the edge's own [0, 1]
    // parameterization. Using `tolerance.distance() / edge_length` keeps
    // the test independent of world scale.
    let edge_param_slack = 1e-9_f64;

    // Per-segment crossing computation. Each invocation tests one
    // straight 3D edge segment against the cutting line; we factor it
    // out so the body can iterate Polyline edges (one call per
    // polyline segment) without duplicating the algebra.
    let mut test_segment = |start_3d: Point3, end_3d: Point3| {
        let (eu0, ev0) = project(start_3d);
        let (eu1, ev1) = project(end_3d);
        poly_uv.push((eu0, ev0));

        // Cutting line L(s) = L0 + s * dL, edge E(t) = E0 + t * dE,
        // s ∈ ℝ (filter to [0,1] later) and t ∈ [0, 1]. Solve via
        // Cramer's rule.
        let edu = eu1 - eu0;
        let edv = ev1 - ev0;
        let det = ldu * (-edv) - ldv * (-edu);
        if det.abs() < 1e-18 {
            // Parallel in 2D — crossings come from the adjacent
            // non-parallel segments.
            return;
        }
        let rhs_u = eu0 - lu0;
        let rhs_v = ev0 - lv0;
        let s = (rhs_u * (-edv) - rhs_v * (-edu)) / det;
        let t = (ldu * rhs_v - ldv * rhs_u) / det;
        if t >= -edge_param_slack && t <= 1.0 + edge_param_slack {
            crossings.push(s);
        }
    };

    for &(edge_id, _) in &boundary_edges {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "edge_id".to_string(),
                expected: "valid edge ID".to_string(),
                received: format!("{:?}", edge_id),
            })?;
        let curve =
            model
                .curves
                .get(edge.curve_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "curve_id".to_string(),
                    expected: "valid curve ID".to_string(),
                    received: format!("{:?}", edge.curve_id),
                })?;

        // Straight-line edge: trivial.
        if let Some(edge_line) = curve.as_any().downcast_ref::<Line>() {
            test_segment(edge_line.start, edge_line.end);
            continue;
        }

        // Polyline edge: slice to the edge's actual carrier sub-range
        // (handles the shared-Polyline pattern where N edges reference
        // one curve with disjoint param ranges) and iterate its
        // straight segments. Without this path the function returned
        // NotApplicable for any face whose outer loop used Polyline
        // edges (e.g. polyline-extrusion cutter caps), letting the
        // unclipped 1e6-long plane-plane line through and producing
        // spurious cuts on every adjacent face. See Task #36.
        use crate::primitives::curve::Polyline;
        let edge_range = edge.param_range;
        let sub = curve
            .subcurve(edge_range.start, edge_range.end)
            .map_err(|e| {
                OperationError::NumericalError(format!(
                    "clip_line_to_planar_face: subcurve {:?} on {} failed: {:?}",
                    edge_range,
                    curve.type_name(),
                    e
                ))
            })?;
        if let Some(pl) = sub.as_any().downcast_ref::<Polyline>() {
            let verts = &pl.vertices;
            for i in 0..(verts.len().saturating_sub(1)) {
                test_segment(verts[i], verts[i + 1]);
            }
            continue;
        }

        // Other curve types (Arc / Circle / NURBS / …) on a planar
        // face's outer loop: not handled by this analytic clipper.
        // Let the caller pass the cutting curve through.
        return Ok(ClipOutcome::NotApplicable);
    }

    // Mark poly_uv as intentionally used (for future non-convex support);
    // the current extremes-based path below does not consult it.
    let _ = &poly_uv;

    if crossings.len() < 2 {
        return Ok(ClipOutcome::Misses);
    }

    // Sort + merge crossings within 2D-tolerance relative to line length.
    // Crossings that coincide (line passes through a boundary vertex)
    // would otherwise produce spurious zero-length pairs.
    let line_len = line_len_sq.sqrt();
    let merge_eps_s = tolerance.distance() / line_len.max(1.0);
    crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    crossings.dedup_by(|a, b| (*a - *b).abs() < merge_eps_s);

    if crossings.len() < 2 {
        return Ok(ClipOutcome::Misses);
    }

    // Take the outermost crossings. For convex planar faces (all box faces
    // qualify, which is the full task #55 scope), this is exactly the
    // interior interval. For non-convex outer loops the result is an
    // over-approximation of the interior range, which is acceptable: the
    // downstream DCEL arrangement does the exact face-splitting from the
    // extended cutting line and the true outer-loop edges.
    let s_lo = crossings.first().copied().unwrap_or(0.0);
    let s_hi = crossings.last().copied().unwrap_or(1.0);
    let clamped_lo = s_lo.max(0.0);
    let clamped_hi = s_hi.min(1.0);
    let best = if clamped_hi - clamped_lo > merge_eps_s {
        Some((clamped_lo, clamped_hi))
    } else {
        None
    };

    if pipeline_trace_enabled() {
        let d = line.end - line.start;
        let plo = line.start + d * clamped_lo;
        let phi = line.start + d * clamped_hi;
        eprintln!(
            "[bool]     clip_line_to_planar_face: face={face_id:?} crossings={crossings:?} s=[{clamped_lo:.4},{clamped_hi:.4}] seg3d=[{plo:?} -> {phi:?}]"
        );
    }

    let outcome = match best {
        Some((t_min, t_max)) => ClipOutcome::Trimmed(t_min, t_max),
        None => ClipOutcome::Misses,
    };
    Ok(outcome)
}
