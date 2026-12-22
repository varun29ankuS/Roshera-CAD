use super::*;

/// Faces in `solid_id` (other than `target`) that share at least one
/// outer- or inner-loop edge with `target`.
///
/// In a closed-manifold B-Rep every edge is shared between exactly two
/// faces, so this returns the topological neighbours of `target` across
/// each of its loop edges.
fn faces_sharing_edges_with(
    model: &BRepModel,
    target: FaceId,
    solid_id: SolidId,
) -> std::collections::HashSet<FaceId> {
    use std::collections::HashSet;
    let mut neighbours: HashSet<FaceId> = HashSet::new();

    let target_face = match model.faces.get(target) {
        Some(f) => f,
        None => return neighbours,
    };
    let mut target_edges: HashSet<EdgeId> = HashSet::new();
    if let Some(outer) = model.loops.get(target_face.outer_loop) {
        target_edges.extend(outer.edges.iter().copied());
    }
    for &lid in &target_face.inner_loops {
        if let Some(inner) = model.loops.get(lid) {
            target_edges.extend(inner.edges.iter().copied());
        }
    }
    if target_edges.is_empty() {
        return neighbours;
    }

    let all_faces = match get_solid_faces(model, solid_id) {
        Ok(f) => f,
        Err(_) => return neighbours,
    };
    for fid in all_faces {
        if fid == target {
            continue;
        }
        let face_data = match model.faces.get(fid) {
            Some(f) => f,
            None => continue,
        };
        let mut shares = false;
        if let Some(l) = model.loops.get(face_data.outer_loop) {
            if l.edges.iter().any(|e| target_edges.contains(e)) {
                shares = true;
            }
        }
        if !shares {
            for &lid in &face_data.inner_loops {
                if let Some(l) = model.loops.get(lid) {
                    if l.edges.iter().any(|e| target_edges.contains(e)) {
                        shares = true;
                        break;
                    }
                }
            }
        }
        if shares {
            neighbours.insert(fid);
        }
    }
    neighbours
}

/// Drop surface-surface intersection curves on `(face_a, face_z)` pairs
/// where `face_z` on `solid_b` is adjacent to a `face_b` that produced
/// coplanar imprint cuts on `face_a` in another pair, and the symmetric
/// case where coplanar cuts land on `face_b`.
///
/// See call site in `compute_face_intersections` for the geometric
/// argument. Coplanar imprint cuts already cover the shared-edge
/// segments; this pass removes the duplicate surface-surface curves
/// that traced the same segments via Plane-Ruled intersection.
pub(super) fn dedup_coplanar_imprint_duplicates(
    model: &BRepModel,
    intersections: &mut Vec<FaceIntersection>,
    solid_a: SolidId,
    solid_b: SolidId,
) {
    use std::collections::HashSet;
    // Canonical (min, max) face-id pairs whose surface-surface curves are
    // redundant with coplanar imprint cuts and must be suppressed.
    //
    // Using canonical ordering (min, max) rather than (face_a, face_b)
    // ensures A∪B and B∪A suppress the SAME set of pairs. Without this,
    // the pair (hexB_wall11, hexA_top) is inserted in B∪A (where hexB is
    // solid_a) but the lookup key is (face_a_id=hexB_wall, face_b_id=hexA_top),
    // which matches; in A∪B the same physical pair has face_a=hexA_top and
    // face_b=hexB_wall (different key) — so the wall×top surface curves are
    // suppressed in B∪A but not in A∪B, leaving hexB_wall11 with different
    // splits and an extra degenerate OnBoundary face in B∪A (14 vs 15 result).
    let canon_pair = |a: FaceId, b: FaceId| -> (FaceId, FaceId) {
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    let mut skip_pairs: HashSet<(FaceId, FaceId)> = HashSet::new();

    for fi in intersections.iter() {
        let coplanar = !fi.coplanar_curves_a.is_empty() || !fi.coplanar_curves_b.is_empty();
        if !coplanar {
            continue;
        }
        // When (face_a, face_b) is a coplanar imprint pair, any pair
        // that intersects ONE of these coplanar faces with a face that
        // shares an edge with the OTHER coplanar face produces a curve
        // along that shared edge in the coplanar plane. That curve is
        // either (a) part of the imprint already, or (b) outside the
        // coplanar face's outline, where the kernel may still emit a
        // spurious sliver due to surface-intersection clipping
        // inaccuracies on polyline outlines. Both are non-additive cuts
        // and should be dropped before split_face_by_curves.
        for fz in faces_sharing_edges_with(model, fi.face_b_id, solid_b) {
            skip_pairs.insert(canon_pair(fi.face_a_id, fz));
        }
        for fz in faces_sharing_edges_with(model, fi.face_a_id, solid_a) {
            skip_pairs.insert(canon_pair(fz, fi.face_b_id));
        }
    }

    if skip_pairs.is_empty() {
        return;
    }

    intersections.retain_mut(|fi| {
        let key = canon_pair(fi.face_a_id, fi.face_b_id);
        if skip_pairs.contains(&key) {
            // Drop surface-surface curves only; the coplanar arrays on
            // a different pair already account for the shared geometry.
            // If this pair itself contributed coplanar cuts (rare —
            // would mean two coplanar partners), keep the entry so its
            // imprint survives.
            fi.curves.clear();
            !fi.coplanar_curves_a.is_empty() || !fi.coplanar_curves_b.is_empty()
        } else {
            true
        }
    });
}

/// Slice 5 (tolerance authority, spec §3.4): unify near-coincident
/// cross-operand PLANES to exact coincidence BEFORE any intersection or
/// classification runs — "identity first, exactness second"
/// (boundary-contract rule 1: Regime-T decisions rewrite geometry to
/// canonical form; everything downstream consumes canonical coordinates).
///
/// # The defect class this closes (the ε=1e-6 danger zone)
///
/// A face pair whose planes are separated by ~τ_weld sits exactly where the
/// pipeline's independent identity subsystems DISAGREE: the 2D coplanar clip
/// (i_overlay + a τ_weld shared-edge band, measured on projected/quantised
/// coordinates) absorbs the offset as "the same boundary", while the 3D
/// vertex weld and result-topology canonicalisation (τ_weld ball on raw
/// coordinates, exclusive float boundary — `6 + 1e-6 − 6` lands one ulp
/// OVER 1e-6) keep the geometry distinct. The result: the interface is
/// culled as coincident but the offset wall's edges never mate with the
/// base's — a cracked shell with stub edges (`coincident-face-tolerance-gap`,
/// census flush-upstand ε=1e-6: 4 boundary edges, odd Euler).
///
/// No threshold juggling can fix this — as long as the offset geometry
/// EXISTS, some subsystem measures it on a different quantity. The fix is
/// the spec's τ_coincide unification: any cross-operand planar face pair
/// whose separation (measured as the max deviation of one face's loop
/// VERTICES from the other's stored plane — a vertex-set quantity, so
/// directly comparable with the weld ball) is ≤ τ_coincide (= 10·τ_weld,
/// strictly above every absorption reach) gets REWRITTEN: operand B's face
/// vertices are projected onto operand A's stored plane (operand A's
/// carrier is canonical — deterministic), its incident straight edges are
/// rebuilt, and its plane carrier is replaced by A's. Downstream, every
/// subsystem then sees EXACT coincidence — one consistent answer by
/// construction. Separations > τ_coincide are real geometry, strictly above
/// every weld/absorb/mesh-weld reach in the authority's ordering, so no
/// subsystem can half-collapse them either. The danger band is closed from
/// both sides.
///
/// # Honest limits (each guard falls back to "leave the pair as-is", the
/// pre-Slice-5 behaviour)
///
/// * Only exact `Plane`-surface faces participate (planar-by-evaluation
///   RuledSurfaces are skipped — their carriers cannot be replaced by a
///   plane without changing their type).
/// * A vertex shared with operand A is never moved (moving it would drag
///   A's geometry off A's own stored carriers).
/// * Every operand-B edge incident to a moved vertex must be a straight
///   `Line` (arcs/circles cannot be translated endpoint-wise); otherwise
///   the pair is skipped.
/// * A vertex already snapped toward a near-parallel plane in this pass is
///   not snapped again (conflicting targets = a feature thinner than
///   τ_coincide, e.g. a sub-1e-5 lamina — collapsing it silently would be
///   wrong; refusing keeps it intact and the mesh-weld cap ordering keeps
///   it visible). Perpendicular targets (a corner snapping to two walls)
///   compose fine and are allowed.
///
/// Moved vertices get their tolerance stamps WIDENED to the applied
/// deviation (Parasolid union-of-spheres semantics): the snap is recorded
/// in the toleranced model, not hidden.
pub(super) fn unify_near_coincident_planes(
    model: &mut BRepModel,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> OperationResult<usize> {
    use crate::math::tolerance::authority::TAU_COINCIDE;
    use crate::primitives::curve::Line;
    use crate::primitives::surface::Plane;

    // Collect operand A's plane carriers (canonical side).
    let faces_a = get_solid_faces(model, solid_a)?;
    let mut planes_a: Vec<(FaceId, Point3, Vector3)> = Vec::new();
    for &fa in &faces_a {
        let Some(face) = model.faces.get(fa) else {
            continue;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            continue;
        };
        if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
            planes_a.push((fa, plane.origin, plane.normal));
        }
    }
    if planes_a.is_empty() {
        return Ok(0);
    }

    // Vertices referenced by operand A — never moved. Collected LAZILY on
    // the first candidate pair: the overwhelmingly common boolean has no
    // near-coincident cross-operand planes, and this pre-pass must cost
    // nothing there (perf budget §3.7).
    let mut verts_a: Option<HashSet<VertexId>> = None;

    let faces_b = get_solid_faces(model, solid_b)?;

    // Per-vertex applied snap normals (conflict detection).
    let mut snapped_normals: HashMap<VertexId, Vec<Vector3>> = HashMap::new();
    let mut snapped_faces = 0usize;

    for &fb in &faces_b {
        // Read fb's plane + loop vertices.
        let (fb_surface_id, fb_origin, fb_normal, fb_bounds) = {
            let Some(face) = model.faces.get(fb) else {
                continue;
            };
            let Some(surface) = model.surfaces.get(face.surface_id) else {
                continue;
            };
            let Some(plane) = surface.as_any().downcast_ref::<Plane>() else {
                continue;
            };
            (face.surface_id, plane.origin, plane.normal, plane.bounds)
        };
        // Cheap pre-filter: any A-plane parallel to fb at all? (Normals only —
        // no vertex walk on the common no-candidate path.)
        let parallel_planes: Vec<&(FaceId, Point3, Vector3)> = planes_a
            .iter()
            .filter(|(_, _, n_a)| fb_normal.cross(n_a).magnitude() < tolerance.parallel_threshold())
            .collect();
        if parallel_planes.is_empty() {
            continue;
        }
        let Some(fb_verts) = face_loop_vertex_ids(model, fb) else {
            continue;
        };
        if fb_verts.is_empty() {
            continue;
        }

        // Best (smallest-deviation) coincident A-plane for fb.
        let mut best: Option<(FaceId, Point3, Vector3, f64)> = None;
        for &&(fa, o_a, n_a) in &parallel_planes {
            // Max vertex deviation from A's stored plane (vertex-set metric).
            let mut dev_max = 0.0_f64;
            let mut ok = true;
            for &vid in &fb_verts {
                let Some(pos) = model.vertices.get_position(vid) else {
                    ok = false;
                    break;
                };
                let d =
                    n_a.x * (pos[0] - o_a.x) + n_a.y * (pos[1] - o_a.y) + n_a.z * (pos[2] - o_a.z);
                dev_max = dev_max.max(d.abs());
            }
            if !ok || dev_max == 0.0 || dev_max > TAU_COINCIDE {
                continue;
            }
            if best.map(|(_, _, _, bd)| dev_max < bd).unwrap_or(true) {
                best = Some((fa, o_a, n_a, dev_max));
            }
        }
        let Some((fa, o_a, n_a, dev_max)) = best else {
            continue;
        };

        // Guard: no fb vertex may be shared with operand A, and none may
        // already be snapped toward a near-parallel target this pass.
        let verts_a = verts_a.get_or_insert_with(|| {
            let mut set: HashSet<VertexId> = HashSet::new();
            for &fa in &faces_a {
                if let Some(vids) = face_loop_vertex_ids(model, fa) {
                    set.extend(vids);
                }
            }
            set
        });
        let conflict = fb_verts.iter().any(|vid| {
            verts_a.contains(vid)
                || snapped_normals
                    .get(vid)
                    .map(|ns| ns.iter().any(|n| n.dot(&n_a).abs() > 0.9))
                    .unwrap_or(false)
        });
        if conflict {
            continue;
        }

        // Guard: every operand-B edge incident to a to-be-moved vertex must
        // be a straight Line. Collect (edge, needs_rebuild) across all of B.
        let moving: HashSet<VertexId> = fb_verts
            .iter()
            .copied()
            .filter(|&vid| {
                model
                    .vertices
                    .get_position(vid)
                    .map(|p| {
                        let d = n_a.x * (p[0] - o_a.x)
                            + n_a.y * (p[1] - o_a.y)
                            + n_a.z * (p[2] - o_a.z);
                        d != 0.0
                    })
                    .unwrap_or(false)
            })
            .collect();
        if moving.is_empty() {
            continue;
        }
        let mut affected_edges: Vec<EdgeId> = Vec::new();
        let mut lines_only = true;
        {
            let mut seen_edges: HashSet<EdgeId> = HashSet::new();
            'faces: for &fb2 in &faces_b {
                let Some(face2) = model.faces.get(fb2) else {
                    continue;
                };
                let mut loop_ids = vec![face2.outer_loop];
                loop_ids.extend(face2.inner_loops.iter().copied());
                for lid in loop_ids {
                    let Some(l) = model.loops.get(lid) else {
                        continue;
                    };
                    for &eid in &l.edges {
                        if !seen_edges.insert(eid) {
                            continue;
                        }
                        let Some(edge) = model.edges.get(eid) else {
                            continue;
                        };
                        if !moving.contains(&edge.start_vertex)
                            && !moving.contains(&edge.end_vertex)
                        {
                            continue;
                        }
                        let is_line = model
                            .curves
                            .get(edge.curve_id)
                            .map(|c| c.as_any().downcast_ref::<Line>().is_some())
                            .unwrap_or(false);
                        if !is_line {
                            lines_only = false;
                            break 'faces;
                        }
                        affected_edges.push(eid);
                    }
                }
            }
        }
        if !lines_only {
            continue;
        }

        // APPLY. 1) project fb's moving vertices onto A's plane, widening
        // their tolerance stamps by the applied deviation.
        for &vid in &moving {
            let Some(p) = model.vertices.get_position(vid) else {
                continue;
            };
            let d = n_a.x * (p[0] - o_a.x) + n_a.y * (p[1] - o_a.y) + n_a.z * (p[2] - o_a.z);
            model
                .vertices
                .set_position(vid, p[0] - n_a.x * d, p[1] - n_a.y * d, p[2] - n_a.z * d);
            let widened = model
                .vertices
                .get_tolerance(vid)
                .unwrap_or(crate::math::tolerance::authority::TAU_WELD)
                .max(d.abs());
            model.vertices.set_tolerance(vid, widened);
            snapped_normals.entry(vid).or_default().push(n_a);
        }

        // 2) rebuild affected straight edges between their (moved) vertices.
        // A FRESH curve id is minted per edge (never mutate the old curve —
        // it may be aliased by an edge outside the moved set).
        for eid in affected_edges {
            let Some((sv, ev)) = model.edges.get(eid).map(|e| (e.start_vertex, e.end_vertex))
            else {
                continue;
            };
            let (Some(sp), Some(ep)) = (
                model.vertices.get_position(sv),
                model.vertices.get_position(ev),
            ) else {
                continue;
            };
            let new_curve = model.curves.add(Box::new(Line::new(
                Point3::new(sp[0], sp[1], sp[2]),
                Point3::new(ep[0], ep[1], ep[2]),
            )));
            if let Some(edge) = model.edges.get_mut(eid) {
                edge.curve_id = new_curve;
                edge.param_range = crate::primitives::curve::ParameterRange::unit();
                edge.invalidate_length_cache();
            }
        }

        // 3) replace fb's plane carrier with A's plane (facing preserved).
        let n_target = if fb_normal.dot(&n_a) >= 0.0 {
            n_a
        } else {
            -n_a
        };
        let projected_origin = {
            let d = n_a.x * (fb_origin.x - o_a.x)
                + n_a.y * (fb_origin.y - o_a.y)
                + n_a.z * (fb_origin.z - o_a.z);
            Point3::new(
                fb_origin.x - n_a.x * d,
                fb_origin.y - n_a.y * d,
                fb_origin.z - n_a.z * d,
            )
        };
        // Keep fb's own u_dir; Plane::new re-orthonormalises it against the
        // (essentially identical) new normal.
        let fb_u_dir = model
            .surfaces
            .get(fb_surface_id)
            .and_then(|s| s.as_any().downcast_ref::<Plane>().map(|p| p.u_dir));
        if let Some(u_dir) = fb_u_dir {
            if let Ok(mut new_plane) = Plane::new(projected_origin, n_target, u_dir) {
                new_plane.bounds = fb_bounds;
                let new_surface_id = model.surfaces.add(Box::new(new_plane));
                if let Some(face) = model.faces.get_mut(fb) {
                    face.surface_id = new_surface_id;
                }
            }
        }

        snapped_faces += 1;
        pipeline_trace(format_args!(
            "stage=unify_near_coincident_planes face_b={fb} -> plane(face_a={fa}) dev_max={dev_max:.3e}",
        ));
    }

    Ok(snapped_faces)
}

/// All vertex ids referenced by `face_id`'s outer + inner loops (deduped).
fn face_loop_vertex_ids(model: &BRepModel, face_id: FaceId) -> Option<Vec<VertexId>> {
    let face = model.faces.get(face_id)?;
    let mut loop_ids = vec![face.outer_loop];
    loop_ids.extend(face.inner_loops.iter().copied());
    let mut out: Vec<VertexId> = Vec::new();
    for lid in loop_ids {
        let l = model.loops.get(lid)?;
        for &eid in &l.edges {
            let e = model.edges.get(eid)?;
            if e.start_vertex != crate::primitives::vertex::INVALID_VERTEX_ID {
                out.push(e.start_vertex);
            }
            if e.end_vertex != crate::primitives::vertex::INVALID_VERTEX_ID {
                out.push(e.end_vertex);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// Test whether two faces lying on coincident planes have overlapping
/// outer-loop polygons. Called by `intersect_faces` on the
/// `CoplanarFaces` branch to distinguish "disjoint same-plane faces"
/// (no shared boundary ⇒ no intersection curve ⇒ boolean proceeds
/// cleanly) from "genuinely overlapping coplanar faces" (truly
/// degenerate ⇒ pre-Slice-E this is still `CoplanarFaces`).
///
/// Both face surfaces are assumed to be `SurfaceType::Plane` and to lie
/// on coincident planes — that is the caller's contract from
/// `plane_plane_intersection`'s `tolerance.parallel_threshold()` +
/// `tolerance.distance()` short-circuit. Non-planar coincident surfaces
/// or downcast failures conservatively report `Ok(true)` so the caller
/// preserves the `CoplanarFaces` error (no silent incorrect results).
///
/// The overlap test runs in `face_a`'s plane frame:
///   1. **AABB rejection** — disjoint bounding boxes ⇒ no overlap.
///   2. **Edge-edge intersection** — any segment of polygon A crosses
///      any segment of polygon B ⇒ overlap.
///   3. **Containment** — vertex 0 of A in B, or vertex 0 of B in A
///      ⇒ one polygon fully contains the other ⇒ overlap.
pub(super) fn coplanar_faces_overlap(
    model: &BRepModel,
    face_a: FaceId,
    face_b: FaceId,
    tolerance: &Tolerance,
) -> OperationResult<bool> {
    use crate::primitives::surface::Plane;

    let face_a_data = model
        .faces
        .get(face_a)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_a".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_a),
        })?;

    let surface_a =
        model
            .surfaces
            .get(face_a_data.surface_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "surface_a_id".to_string(),
                expected: "valid surface ID".to_string(),
                received: format!("{:?}", face_a_data.surface_id),
            })?;

    if surface_a.surface_type() != SurfaceType::Plane {
        // The plane-plane short-circuit only fires on Plane×Plane, so
        // we should never land here. Be defensive: preserve the
        // CoplanarFaces error rather than silently returning Ok(None).
        return Ok(true);
    }
    let plane = match surface_a.as_any().downcast_ref::<Plane>() {
        Some(p) => p,
        // Surface marked Plane but downcast failed — broken kernel
        // state. Preserve the error rather than corrupt the result.
        None => return Ok(true),
    };

    let origin = plane.origin;
    let u_dir = plane.u_dir;
    let v_dir = plane.v_dir;
    let project = |p: Point3| -> (f64, f64) {
        let d = p - origin;
        (d.dot(&u_dir), d.dot(&v_dir))
    };

    let poly_a = face_outer_polyline_2d(model, face_a, &project)?;
    let poly_b = face_outer_polyline_2d(model, face_b, &project)?;
    if poly_a.len() < 3 || poly_b.len() < 3 {
        // Degenerate polygons — cannot prove disjoint. Preserve the
        // CoplanarFaces error to avoid silently corrupting the boolean.
        return Ok(true);
    }

    Ok(polygons_overlap_2d(&poly_a, &poly_b, tolerance))
}

/// Sample the outer loop of a planar face into a 2D polygon under the
/// supplied projection. Line edges contribute one polygon vertex (the
/// start point, in loop-walk order); non-line edges (arcs, circles, …)
/// contribute 16 evenly-spaced samples on `[0, 1]` excluding the
/// terminal point — that terminal is picked up as the next edge's
/// start, so adjacent edges chain without duplicating vertices.
///
/// Edge orientation in the loop (`orientations[i]`) is respected: when
/// `false`, samples walk t = 1 → 0 instead of 0 → 1, so the resulting
/// 2D polygon traces the loop topology, not the underlying curve
/// parametrization.
pub(super) fn face_outer_polyline_2d(
    model: &BRepModel,
    face_id: FaceId,
    project: &impl Fn(Point3) -> (f64, f64),
) -> OperationResult<Vec<(f64, f64)>> {
    use crate::primitives::curve::{Line, Polyline};

    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_id".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_id),
        })?;
    let outer_loop =
        model
            .loops
            .get(face.outer_loop)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "outer_loop_id".to_string(),
                expected: "valid loop ID".to_string(),
                received: format!("{:?}", face.outer_loop),
            })?;

    const SAMPLES_PER_CURVED_EDGE: usize = 16;

    let mut poly: Vec<(f64, f64)> = Vec::new();
    for (i, &eid) in outer_loop.edges.iter().enumerate() {
        let fwd = outer_loop.orientations.get(i).copied().unwrap_or(true);
        let edge = model
            .edges
            .get(eid)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "edge_id".to_string(),
                expected: "valid edge ID".to_string(),
                received: format!("{:?}", eid),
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

        // Slice to the edge's actual carrier sub-range so the cutting
        // polygon is built from this edge's geometric extent, not the
        // entire shared curve. Critical for the polyline-cutter pattern
        // where one shared `Polyline` is registered N times with
        // disjoint `param_range`s — sampling the whole curve at
        // t ∈ [0, 1) would collapse every edge onto the same N polygon
        // vertices, producing N×SAMPLES_PER_CURVED_EDGE duplicate
        // points that confuse `partition_boundaries`.
        let edge_range = edge.param_range;
        let sub = curve
            .subcurve(edge_range.start, edge_range.end)
            .map_err(|e| {
                OperationError::NumericalError(format!(
                    "face_outer_polyline_2d: subcurve {:?} on {} failed: {:?}",
                    edge_range,
                    curve.type_name(),
                    e
                ))
            })?;

        // Single-segment shortcut: any straight line, or a polyline
        // sub-slice that ended up with exactly one segment (= 2
        // vertices). Such an edge contributes one point (its start);
        // the next edge picks up the shared end vertex.
        let is_single_segment = sub.as_any().downcast_ref::<Line>().is_some()
            || sub
                .as_any()
                .downcast_ref::<Polyline>()
                .map(|pl| pl.segment_count() == 1)
                .unwrap_or(false);
        let n_samples: usize = if is_single_segment {
            1
        } else {
            SAMPLES_PER_CURVED_EDGE
        };

        for k in 0..n_samples {
            let t_raw = k as f64 / n_samples as f64;
            let t = if fwd { t_raw } else { 1.0 - t_raw };
            let p = sub.point_at_share(t)?;
            poly.push(project(p));
        }
    }

    Ok(poly)
}
