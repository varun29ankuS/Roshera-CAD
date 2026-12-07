use super::*;

/// Below this face-pair count, brute-force iteration beats the cost of
/// building a throwaway `RstarIndex`. Empirically the break-even on
/// modern x86 sits around 6×6 = 36 to 10×10 = 100 face pairs; 64 is the
/// conservative midpoint that never regresses small-N booleans (two
/// boxes = 36 pairs stays on the brute path) while still pruning every
/// cylinder-vs-cylinder, sphere-vs-sphere, or filleted-assembly case
/// where N × M ≫ 100.
const BROAD_PHASE_PAIR_THRESHOLD: usize = 64;

/// Compute all face-face intersections between two solids.
///
/// # Broad-phase pruning
///
/// For sufficiently large face counts (above
/// [`BROAD_PHASE_PAIR_THRESHOLD`]), face-pair candidates are first
/// filtered through an [`RstarIndex`] keyed on each face's
/// AABB ([`Face::bbox`]). Only pairs whose conservative bboxes
/// intersect are passed to the narrow-phase [`intersect_faces`].
///
/// The bbox is grown by a small relative margin in [`Face::bbox`] so
/// the filter is conservative: a touching boolean (faces sharing only
/// a coincident plane) survives the broad phase and proceeds to the
/// coplanar-imprint path. Below the threshold the legacy O(|A| × |B|)
/// brute-force loop is used unchanged — index construction cost
/// dominates savings at small N.
///
/// The `pair_curves_by_type` diagnostic histogram counts only pairs
/// that survive the broad phase, i.e. pairs the narrow phase actually
/// evaluated. The pruned count is logged separately so a regression in
/// bbox tightness (false negatives) or topology (drifted face extents)
/// shows up as a sudden swing in survivor ratio.
pub(super) fn compute_face_intersections(
    model: &mut BRepModel,
    solid_a: SolidId,
    solid_b: SolidId,
    options: &BooleanOptions,
) -> OperationResult<Vec<FaceIntersection>> {
    let mut intersections = Vec::new();

    // Get all faces from both solids
    let faces_a = get_solid_faces(model, solid_a)?;
    let faces_b = get_solid_faces(model, solid_b)?;

    // Broad-phase: build an `RstarIndex` over `faces_b`, then for each
    // `face_a` query the index for `face_b` candidates whose bboxes
    // intersect. Below threshold we keep the brute-force loop —
    // building the index would cost more than it saves.
    //
    // `Face::bbox` returns `Option<BBox>`. When it returns `None`
    // (degenerate surface, every UV sample failed), we cannot prune
    // safely — fall back to brute-force inclusion for that face by
    // marking its bbox as `BBox::INFINITE`, which intersects every
    // candidate envelope so the broad phase becomes a passthrough.
    let total_pairs = faces_a.len() * faces_b.len();
    let use_broad_phase = total_pairs > BROAD_PHASE_PAIR_THRESHOLD;

    let bbox_for = |model: &BRepModel, face_id: FaceId| -> BBox {
        let Some(f) = model.faces.get(face_id) else {
            return BBox::INFINITE;
        };
        // A full torus's only boundary is a seam commutator that does NOT bound
        // its 3D extent, and `Face::bbox`'s surface-sampling under-covers the
        // doubly-periodic domain — so the loop-derived bbox is a partial sliver
        // that wrongly prunes torus×wall pairs (only 2 of 4 walls survive a rim
        // poke). Treat a torus face as INFINITE (broad-phase passthrough) so all
        // candidate pairs reach `intersect_faces`; the per-pair test is cheap.
        if model
            .surfaces
            .get(f.surface_id)
            .map(|s| {
                matches!(
                    s.surface_type(),
                    crate::primitives::surface::SurfaceType::Torus
                )
            })
            .unwrap_or(false)
        {
            return BBox::INFINITE;
        }
        // Cylinder lateral: its boundary loop (two rim circles + seam) under-
        // samples the periodic surface, so `f.bbox()` returns a partial sliver
        // covering only a wedge near the seam — which wrongly prunes the box side
        // faces on the far half of the cylinder (#81: only +x/+y survive, -x/-y
        // dropped → half the cuts missing → ∩ over-includes, ∪ can't stitch).
        // Same partial-sliver class the torus dodges with INFINITE above, but the
        // cylinder gets its EXACT analytic AABB so far-apart cylinders are still
        // pruned (no phantom-circle regression — see the brute-force note below).
        if let Some(cyl) = model.surfaces.get(f.surface_id).and_then(|s| {
            s.as_any()
                .downcast_ref::<crate::primitives::surface::Cylinder>()
        }) {
            if let Some([h0, h1]) = cyl.height_limits {
                let a = cyl.axis;
                let p0 = cyl.origin + a * h0;
                let p1 = cyl.origin + a * h1;
                let r = cyl.radius;
                // Radial spread of the lateral along each world axis: r·√(1−aᵢ²).
                let kx = (1.0 - a.x * a.x).max(0.0).sqrt();
                let ky = (1.0 - a.y * a.y).max(0.0).sqrt();
                let kz = (1.0 - a.z * a.z).max(0.0).sqrt();
                let lo = Point3::new(
                    p0.x.min(p1.x) - r * kx,
                    p0.y.min(p1.y) - r * ky,
                    p0.z.min(p1.z) - r * kz,
                );
                let hi = Point3::new(
                    p0.x.max(p1.x) + r * kx,
                    p0.y.max(p1.y) + r * ky,
                    p0.z.max(p1.z) + r * kz,
                );
                return BBox::new_validated(lo, hi);
            }
            return BBox::INFINITE;
        }
        // A planar cap bounded by a CLOSED circular edge (cylinder/cone cap)
        // has only the seam vertex on that edge, so the vertex/surface-sampled
        // `f.bbox()` collapses to that single point and the broad phase wrongly
        // prunes every cap×wall pair (#81: the cap×box-side window edges are
        // never imprinted, so a fat short cylinder poking the box leaves the box
        // side faces unsplit, and a full-height cylinder's caps are never clipped
        // to the box). Union `f.bbox()` with the analytic bounding box of every
        // boundary edge's CURVE: for a circle that yields the full disk extent;
        // for a straight polygon edge it equals the endpoints, so polygonal
        // faces are unchanged.
        let mut bb = f.bbox(&model.loops, &model.edges, &model.vertices, &model.surfaces);
        for loop_id in f.all_loops() {
            let Some(lp) = model.loops.get(loop_id) else {
                continue;
            };
            for &eid in &lp.edges {
                let Some(edge) = model.edges.get(eid) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (lo, hi) = curve.bounding_box();
                let cbb = BBox::new_validated(lo, hi);
                bb = Some(match bb {
                    Some(existing) => existing.union(&cbb),
                    None => cbb,
                });
            }
        }
        bb.unwrap_or(BBox::INFINITE)
    };

    let candidate_pairs: Vec<(FaceId, FaceId)> = if use_broad_phase {
        let index: RstarIndex<FaceId> =
            RstarIndex::bulk_load(faces_b.iter().map(|&fb| (fb, bbox_for(model, fb))));
        let mut pairs = Vec::new();
        for &face_a in &faces_a {
            let query = bbox_for(model, face_a);
            for face_b in index.query_aabb(query) {
                pairs.push((face_a, face_b));
            }
        }
        pairs
    } else {
        // Below the R*-tree threshold the brute-force loop still has
        // to prune face pairs whose bboxes don't overlap. Without this
        // check, every Plane-Cylinder pair on two far-apart cylinders
        // (e.g. caps of A vs. lateral of B at 50 units distance)
        // proceeds to `intersect_faces`, which evaluates
        // `intersect_surface_plane` on the UNBOUNDED Plane and
        // Cylinder surfaces and returns a phantom circle at
        // `x = 50 ± r` — entirely outside both faces. The cuts then
        // shred the caps along non-existent imprint loops and the
        // boolean drops solid B entirely (Union volume collapses to
        // ≈ 2π/3 instead of 2π). The bbox check is a cheap O(1) AABB
        // overlap that closes this gap and matches the broad-phase
        // path's semantics.
        let bboxes_b: Vec<(FaceId, BBox)> = faces_b
            .iter()
            .map(|&fb| (fb, bbox_for(model, fb)))
            .collect();
        if pipeline_trace_enabled() {
            for &fa in &faces_a {
                let bb = bbox_for(model, fa);
                eprintln!(
                    "[bool]   bbox A face={fa}: min=({:.2},{:.2},{:.2}) max=({:.2},{:.2},{:.2})",
                    bb.min.x, bb.min.y, bb.min.z, bb.max.x, bb.max.y, bb.max.z
                );
            }
            for (fb, bb) in &bboxes_b {
                eprintln!(
                    "[bool]   bbox B face={fb}: min=({:.2},{:.2},{:.2}) max=({:.2},{:.2},{:.2})",
                    bb.min.x, bb.min.y, bb.min.z, bb.max.x, bb.max.y, bb.max.z
                );
            }
        }
        let tol = options.common.tolerance;
        let mut pairs = Vec::with_capacity(total_pairs);
        for &face_a in &faces_a {
            let bbox_a = bbox_for(model, face_a);
            for &(face_b, ref bbox_b) in &bboxes_b {
                if bbox_a.intersects_tolerance(bbox_b, tol) {
                    pairs.push((face_a, face_b));
                }
            }
        }
        pairs
    };

    let tested_pairs = candidate_pairs.len();
    let pruned_pairs = total_pairs.saturating_sub(tested_pairs);

    // Test surviving face pairs for intersection
    let mut pair_curves_by_type: HashMap<String, (usize, usize)> = HashMap::new();
    for (face_a, face_b) in candidate_pairs {
        // Capture surface-type pair for the diagnostic histogram, BEFORE
        // calling `intersect_faces` (which takes &mut model).
        let pair_key = {
            let ta = model
                .faces
                .get(face_a)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .map(|s| format!("{:?}", s.surface_type()))
                .unwrap_or_else(|| "?".into());
            let tb = model
                .faces
                .get(face_b)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .map(|s| format!("{:?}", s.surface_type()))
                .unwrap_or_else(|| "?".into());
            if ta <= tb {
                format!("{}-{}", ta, tb)
            } else {
                format!("{}-{}", tb, ta)
            }
        };
        let entry = pair_curves_by_type
            .entry(pair_key.clone())
            .or_insert((0, 0));
        entry.0 += 1; // pairs tested
        let result = intersect_faces(model, face_a, face_b, options)?;
        if pipeline_trace_enabled() {
            match &result {
                Some(fi) => eprintln!(
                    "  tested face_a={} face_b={} types={} → curves={} cop_a={} cop_b={}",
                    face_a,
                    face_b,
                    pair_key,
                    fi.curves.len(),
                    fi.coplanar_curves_a.len(),
                    fi.coplanar_curves_b.len(),
                ),
                None => eprintln!(
                    "  tested face_a={} face_b={} types={} → None",
                    face_a, face_b, pair_key,
                ),
            }
        }
        if let Some(mut intersection) = result {
            // Pair-level void filter (D-2): a meet curve lying wholly inside
            // a pre-existing hole of EITHER trimmed face bounds void, not
            // material — it must not split either operand's face. Filtering
            // here (rather than one-sided in `split_face_by_curves`) keeps
            // the cutter from being partitioned along phantom plane events.
            drop_pair_curves_in_preexisting_holes(
                model,
                &mut intersection,
                &options.common.tolerance,
            );
            if intersection.curves.is_empty()
                && intersection.coplanar_curves_a.is_empty()
                && intersection.coplanar_curves_b.is_empty()
            {
                continue;
            }
            entry.1 += intersection.curves.len(); // curves produced
            intersections.push(intersection);
        }
    }

    // Diagnostic: how many curves did each surface-type pair produce?
    // The "0 curves" rows reveal which pair (e.g. Plane-Sphere) silently
    // failed to generate cutting curves. Broad-phase stats (total /
    // tested / pruned) reveal pruning effectiveness.
    let mut summary: Vec<(String, (usize, usize))> = pair_curves_by_type.into_iter().collect();
    summary.sort_by(|a, b| a.0.cmp(&b.0));
    debug!(
        target: "geometry_engine::boolean",
        "compute_face_intersections: faces_a={} faces_b={} pairs={}/{}/pruned={} → {} intersections; pair-stats: {}",
        faces_a.len(),
        faces_b.len(),
        tested_pairs,
        total_pairs,
        pruned_pairs,
        intersections.len(),
        summary
            .iter()
            .map(|(k, (pairs, curves))| format!("{}({}p,{}c)", k, pairs, curves))
            .collect::<Vec<_>>()
            .join(" "),
    );

    // Task #36 Slice 4.5 — suppress surface-surface curves that are
    // geometrically redundant with coplanar imprint cuts.
    //
    // When a Plane-Plane pair (face_a, face_b) is coplanar and
    // `imprint_merge_coplanar_overlap` emits cuts on face_a (cop_a > 0),
    // every adjacent face on solid_b — i.e. every face_z that shares an
    // edge with face_b — produces a surface-surface curve along that
    // shared edge in face_a's plane. That curve traces the same segment
    // as one of the imprint cuts. Splitting face_a by both copies
    // (8 cuts where 4 suffice, for a 4-sided cutter) makes
    // `split_face_by_curves` emit degenerate fragments and the
    // downstream shell reconstruction fails with
    // `component has only 1 face(s)`.
    dedup_coplanar_imprint_duplicates(model, &mut intersections, solid_a, solid_b);
    pipeline_trace(format_args!(
        "stage=dedup_coplanar_imprint_duplicates intersections={} curves_total={}",
        intersections.len(),
        intersections.iter().map(|i| i.curves.len()).sum::<usize>(),
    ));

    Ok(intersections)
}

/// Get all faces from a solid
pub(super) fn get_solid_faces(
    model: &BRepModel,
    solid_id: SolidId,
) -> OperationResult<Vec<FaceId>> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "solid_id".to_string(),
            expected: "valid solid ID".to_string(),
            received: format!("{:?}", solid_id),
        })?;

    let mut faces = Vec::new();
    for shell_id in solid.shell_ids() {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "shell_id".to_string(),
                expected: "valid shell ID".to_string(),
                received: format!("{:?}", shell_id),
            })?;
        faces.extend(shell.face_ids());
    }

    Ok(faces)
}

/// Intersect two faces
pub(super) fn intersect_faces(
    model: &mut BRepModel,
    face_a: FaceId,
    face_b: FaceId,
    options: &BooleanOptions,
) -> OperationResult<Option<FaceIntersection>> {
    let face_a_data = model
        .faces
        .get(face_a)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_a".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_a),
        })?;
    let face_b_data = model
        .faces
        .get(face_b)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_b".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_b),
        })?;

    let surface_a_id = face_a_data.surface_id;
    let surface_b_id = face_b_data.surface_id;

    // Scope the surface borrows so they release before the coplanar
    // overlap path takes a fresh `&BRepModel` borrow.
    let intersection_attempt = {
        let surface_a =
            model
                .surfaces
                .get(surface_a_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "surface_a_id".to_string(),
                    expected: "valid surface ID".to_string(),
                    received: format!("{:?}", surface_a_id),
                })?;
        let surface_b =
            model
                .surfaces
                .get(surface_b_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "surface_b_id".to_string(),
                    expected: "valid surface ID".to_string(),
                    received: format!("{:?}", surface_b_id),
                })?;
        if pipeline_trace_enabled() {
            use crate::primitives::surface::SurfaceType;
            if matches!(
                (surface_a.surface_type(), surface_b.surface_type()),
                (SurfaceType::Plane, SurfaceType::Torus) | (SurfaceType::Torus, SurfaceType::Plane)
            ) {
                let pn = surface_a
                    .evaluate_full(0.0, 0.0)
                    .map(|e| e.normal)
                    .unwrap_or(Vector3::ZERO);
                eprintln!(
                    "[bool]   intersect_faces Plane×Torus: plane_n=({:.1},{:.1},{:.1})",
                    pn.x, pn.y, pn.z
                );
            }
        }
        surface_surface_intersection(surface_a, surface_b, &options.common.tolerance)
    };

    let curves = match intersection_attempt {
        Ok(curves) => curves,
        Err(OperationError::CoplanarFaces(msg)) => {
            // Slice C: the surface-level test reports coincident planes
            // without knowing whether the bounded FACES on those planes
            // overlap. Two faces on the same plane with disjoint outer
            // loops have no shared boundary curve — the correct answer
            // is "no intersection", not an error.
            //
            // Slice E imprint-merge: when the bounded faces DO overlap,
            // route to `imprint_merge_coplanar_overlap` to produce the
            // per-face cuts that split each face into "inside the other"
            // and "outside" sub-faces. `classify_split_faces` already
            // tags the resulting coplanar overlap sub-faces as
            // `OnBoundary`, and `select_faces_for_operation` already
            // resolves the per-op semantics (Union → keep one, Intersect
            // → keep one, Difference → drop both).
            if !coplanar_faces_overlap(model, face_a, face_b, &options.common.tolerance)? {
                return Ok(None);
            }
            return imprint_merge_coplanar_overlap(
                model,
                face_a,
                face_b,
                &options.common.tolerance,
            )
            .map_err(|e| match e {
                // Surface a clear "still unimplemented" error when
                // the polygon-clip subroutine hits a degeneracy
                // (shared vertex, vertex on edge, collinear overlap)
                // — these need the Hormann-Agathos perturbation
                // extension, deferred to a follow-up sub-slice.
                OperationError::InvalidGeometry(detail) => OperationError::CoplanarFaces(format!(
                    "{msg}; imprint-merge degeneracy: {detail}"
                )),
                other => other,
            });
        }
        Err(e) => return Err(e),
    };

    if curves.is_empty() {
        return Ok(None);
    }

    // Clip each cutting curve to the overlap of both faces' trim regions.
    // For plane-plane pairs, `surface_surface_intersection` produces a
    // `Line` whose endpoints reflect `Surface::parameter_bounds`, which is
    // unbounded for surfaces constructed via `Plane::from_point_normal`
    // (face-scope is carried by the outer loop, not the surface). Without
    // this trim, the line spans `MAX_LINE_EXTENT` in 3D and downstream
    // coarse samplers (e.g. `find_curve_curve_closest_point` at 20
    // samples) miss every finite boundary-edge crossing, which caused
    // Task #55's perpendicular-box regression.
    let mut clipped_curves = Vec::new();
    for curve in curves {
        // One source curve may clip to ZERO (misses), ONE (typical), or MORE
        // THAN ONE (a through-slot cap ring inside the box at two openings)
        // trimmed cuts. Extend with all of them.
        let trimmed = clip_surface_intersection_curve_to_faces(
            curve,
            face_a,
            face_b,
            model,
            &options.common.tolerance,
        )?;
        clipped_curves.extend(trimmed);
        // Empty → the cutting curve misses one or both faces entirely; an empty
        // `clipped_curves` yields `Ok(None)` below.
    }

    if clipped_curves.is_empty() {
        return Ok(None);
    }

    // Convert to intersection curves with parametric representations
    let mut intersection_curves = Vec::new();
    for curve in clipped_curves {
        let crossings = curve.crossings.clone();
        let curve_id = model.curves.add(curve.curve);
        // curve.on_surface_a / curve.on_surface_b are intentionally dropped:
        // downstream classification reads only the 3D curve via curve_id.
        // `crossings` (saddle split-points) DO survive — they carry the
        // shared crossing vertices Defect C needs.
        intersection_curves.push(IntersectionCurve {
            curve_id,
            crossings,
        });
    }

    Ok(Some(FaceIntersection {
        face_a_id: face_a,
        face_b_id: face_b,
        curves: intersection_curves,
        coplanar_curves_a: Vec::new(),
        coplanar_curves_b: Vec::new(),
    }))
}
