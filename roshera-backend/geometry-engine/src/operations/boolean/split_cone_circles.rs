use super::*;

/// Cone analogue of [`split_sphere_face_by_circles`]: a cone lateral cut by
/// axis-perpendicular circles is partitioned into AXIAL BANDS. The DCEL walker
/// drops them (iso-parametric circles have zero `(u, v)` area, and an apex cone
/// has no seam to connect them). The cut circles plus the cone's base-rim circle
/// are sorted by axial distance from the apex; each consecutive pair bounds a
/// frustum band, and the apex-most circle bounds the tip cap. `None` unless the
/// face is a cone lateral actually cut by ≥1 circle beyond its base rim.
pub(super) fn split_cone_face_by_circles(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
) -> Option<Vec<SplitFace>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Cone;

    let surface = model.surfaces.get(surface_id)?;
    let cone = surface.as_any().downcast_ref::<Cone>()?;
    let apex = cone.apex;
    let axis = cone.axis;
    let ref_dir = cone.ref_dir;
    let tan = cone.half_angle.tan();

    // This banding path is only valid when EVERY cut on the lateral face is
    // an axis-perpendicular circle (the axial family). A mixed cut — e.g.
    // the plane-parallel hyperbola from `plane_cone_parallel_intersection`
    // — must fall to the generic splitter: banding by the rim circles alone
    // ignores the real cut and emits fragments with garbage interior points
    // (cone radial-poke-past ∩ dropped the inside-box lateral sliver; both
    // band fragments classified Outside). Boundary edges of the face itself
    // (rims + seam) are exempt from the check.
    let face_boundary: std::collections::HashSet<EdgeId> = model
        .faces
        .get(face_id)
        .map(|face| {
            std::iter::once(face.outer_loop)
                .chain(face.inner_loops.iter().copied())
                .filter_map(|lid| model.loops.get(lid))
                .flat_map(|l| l.edges.iter().copied())
                .collect()
        })
        .unwrap_or_default();

    let mut by_curve: std::collections::BTreeMap<CurveId, Vec<EdgeId>> =
        std::collections::BTreeMap::new();
    for &eid in graph.edges.keys() {
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        let is_axis_perp_circle = model
            .curves
            .get(edge.curve_id)
            .and_then(|c| c.as_any().downcast_ref::<Circle>())
            .map(|c| c.normal().cross(&axis).magnitude() <= 1e-9)
            .unwrap_or(false);
        if is_axis_perp_circle {
            by_curve.entry(edge.curve_id).or_default().push(eid);
        } else if !face_boundary.contains(&eid) {
            // Non-banding CUT curve present — not this path's geometry.
            return None;
        }
    }
    // Need the base rim plus at least one cut circle (≥2 circles) to band.
    if by_curve.len() < 2 {
        return None;
    }

    let order_loop = |eids: &[EdgeId]| -> Vec<(EdgeId, bool)> {
        let mut remaining: Vec<EdgeId> = eids.to_vec();
        let mut out: Vec<(EdgeId, bool)> = Vec::new();
        if remaining.is_empty() {
            return out;
        }
        let first = remaining.remove(0);
        let mut cur_end = match model.edges.get(first) {
            Some(e) => e.end_vertex,
            None => return out,
        };
        out.push((first, true));
        while !remaining.is_empty() {
            let mut found = None;
            for (i, &eid) in remaining.iter().enumerate() {
                if let Some(e) = model.edges.get(eid) {
                    if e.start_vertex == cur_end {
                        found = Some((i, eid, e.end_vertex, true));
                        break;
                    } else if e.end_vertex == cur_end {
                        found = Some((i, eid, e.start_vertex, false));
                        break;
                    }
                }
            }
            match found {
                Some((i, eid, next_end, fwd)) => {
                    remaining.remove(i);
                    out.push((eid, fwd));
                    cur_end = next_end;
                }
                None => {
                    for eid in remaining.drain(..) {
                        out.push((eid, true));
                    }
                }
            }
        }
        out
    };

    // (axial v, ordered loop) per circle, sorted apex→base.
    let mut circles: Vec<(f64, Vec<(EdgeId, bool)>)> = Vec::new();
    for (&cid, eids) in &by_curve {
        let Some(circle) = model
            .curves
            .get(cid)
            .and_then(|c| c.as_any().downcast_ref::<Circle>())
        else {
            continue;
        };
        let v = (circle.center() - apex).dot(&axis);
        circles.push((v, order_loop(eids)));
    }
    circles.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if circles.len() < 2 {
        return None;
    }

    // Point on the cone at axial distance v (u=0 generator).
    let cone_point = |v: f64| apex + axis * v + ref_dir * (v * tan);

    // Does the face reach the apex? Only a POINTED cone lateral does. A
    // frustum lateral has its own rim on the apex side (its small end): the
    // apex-most circle is then that rim, and the cone between it and the apex
    // is not part of the face at all. Emitting a "tip band" there invented a
    // face beyond the frustum's small end -- classified Outside the other
    // operand and kept by a union (a frustum unioned with itself came back
    // with a phantom cone cap over its top, 2026-12-16).
    let rim_tol = Tolerance::default().distance();
    let has_apex_side_rim = face_boundary.iter().any(|&eid| {
        model
            .edges
            .get(eid)
            .and_then(|e| model.curves.get(e.curve_id))
            .and_then(|c| c.as_any().downcast_ref::<Circle>())
            .is_some_and(|c| {
                c.normal().cross(&axis).magnitude() <= 1e-9
                    && (c.center() - apex).dot(&axis) <= circles[0].0 + rim_tol
            })
    });

    let mut faces = Vec::new();
    // Apex tip band: apex .. circles[0]. One boundary loop.
    if !has_apex_side_rim {
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: circles[0].1.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(cone_point(circles[0].0 * 0.5)),
            inner_loops: Vec::new(),
        });
    }
    // Frustum bands between consecutive circles (the last pair is the base band).
    //
    // OUTER = the LARGER-radius rim (`hi_loop`, larger axial distance from the
    // apex), INNER = the smaller (`lo_loop`). A conical band develops into a
    // planar annular sector whose apex maps to the origin and whose radial
    // coordinate is the axial distance `v`; the OUTER boundary of that annulus
    // is therefore always the larger-`v` (larger-radius) circle, and the smaller
    // circle is the hole. Emitting the reverse (small rim as outer) inverts the
    // band's winding relative to its inherited outward orientation whenever the
    // cone widens AWAY from the apex — i.e. any ordinary frustum whose base is
    // its wide end. That surfaced as the #27 nozzle: unioning a convergent and a
    // divergent frustum at a shared throat, the divergent lateral's band came out
    // inverted, so its large exit rim was shared with the exit cap at the SAME
    // orientation and validation rejected the solid. (The apex-tip band above is
    // unaffected — its single boundary is the smallest circle, the tip's only
    // rim.)
    for i in 0..circles.len() - 1 {
        let (v_lo, lo_loop) = (&circles[i].0, &circles[i].1);
        let (v_hi, hi_loop) = (&circles[i + 1].0, &circles[i + 1].1);
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: hi_loop.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(cone_point((v_lo + v_hi) * 0.5)),
            inner_loops: vec![lo_loop.clone()],
        });
    }
    Some(faces)
}
