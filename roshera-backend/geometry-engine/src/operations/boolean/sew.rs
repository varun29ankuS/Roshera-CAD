use super::*;

/// Number of polyline samples used per (possibly curved) edge when measuring a
/// minted walk's rotational sense in [`orient_minted_walk_material_left`].
/// Enough to resolve the sense of a full circle stored as a single closed
/// edge; the measure is a whole-loop aggregate, not a per-sample verdict, so
/// modest sampling is sufficient.
const WALK_SENSE_SAMPLES_PER_EDGE: usize = 12;

/// Deterministically orient a freshly-minted boundary walk so the face's
/// material lies on the LEFT of the walk in the frame of the face's SURFACE
/// normal.
///
/// This is the loop convention every primitive/extrude builder emits: the
/// stored walk is CCW about the surface's intrinsic normal, and
/// `FaceOrientation` maps the surface normal to the outward normal. Together
/// they are exactly what makes two manifold-adjacent faces traverse a shared
/// edge in opposite EFFECTIVE senses (stored sense XOR `FaceOrientation::
/// Backward`) — the co-edge opposition a closed 2-manifold requires. Note the
/// rule reads only the SURFACE normal, never `FaceOrientation`: a Difference
/// flips B-origin face orientations at the minting seam, and that flip alone
/// must carry the walk reversal, exactly as it does for passthrough faces.
///
/// Why this exists: the split pipeline's cycle walks (`order_loop`, the DCEL
/// `extract_regions`, the cap builders) produce a CONNECTED walk whose
/// rotational sense is an artifact of which edge happened to come first. Two
/// faces sharing a cut circle each run their own endpoint-chaining walk over
/// the SAME edge list, so both sides can mint IDENTICAL senses — observed on
/// the off-centre sphere ∩ box cap, where the spherical cap and the planar
/// disc both walked `v8 → v9 → v10 → v8` with flags `[true, true, true]`, a
/// pairing a closed 2-manifold forbids. The walk's sense is a per-loop binary
/// degree of freedom; this function is the generator's single,
/// surface-agnostic rule for choosing it.
///
/// Decision: sample the walk into a 3D polyline (respecting each pair's
/// vertex-level direction) and accumulate `(N_s × T) · (ref − mid)` over its
/// segments — `N_s` the surface normal at the segment midpoint's projection,
/// `T` the walk tangent, `ref` a reference point whose choice depends on the
/// loop kind:
///
/// * **Outer loop** — `ref` is a point of face MATERIAL (the split face's
///   interior sample); the sum is positive iff material sits on the left.
///   For a PLANAR face the sum is exactly twice the loop's signed area about
///   `N_s` (the shoelace identity `(N × T) · (ref − mid) = N · ((p₁−ref) ×
///   (p₂−ref))`, ref-independent and convexity-independent — so a planar
///   outer loop may fall back to the sample centroid even when that centroid
///   lands inside a hole). On a sphere cap the per-segment term keeps the
///   sign `sin θ > 0` for the correct sense regardless of cap size — in
///   particular it is NON-degenerate for a great-circle cut, where both a UV
///   shoelace and a Newell-normal test vanish identically. A CURVED outer
///   loop without an interior sample is declined: on a sphere the centroid
///   reference mis-signs a larger-than-hemisphere cap, and a guess is worse
///   than the upstream order.
///
/// * **Hole loop** — the reference must be a LOCAL anti-reference, not a
///   global material point: on a plane the shoelace identity makes any fixed
///   material `ref` reduce to the enclosed signed area, which for a hole has
///   the OPPOSITE sign the local material-side argument suggests. Using the
///   hole's own sample centroid `c_h` and accumulating `(N_s × T) ·
///   (mid − c_h)` (away-from-hole = material side) is sign-correct on both
///   the plane (`= −2 ×` enclosed area: a correct CW hole scores positive)
///   and the sphere (a correct far-cap hole rim scores `|h| · r > 0` from
///   either pole). A great-circle hole (`h = 0`) is indecisive and declines.
///
/// Honesty: when the measure is not decisive (aggregate below the angular
/// tolerance, degenerate geometry, or an unresolved projection) the walk is
/// left exactly as produced — this function only applies a whole-loop
/// reversal it can justify geometrically; it never fabricates an
/// orientation. It is applied ONLY to walks the boolean itself minted
/// (`SplitFace::was_split`): passthrough faces keep their producer's stored
/// senses verbatim, because the blend/loft builders deliberately decouple
/// loop sense from orientation (see `check_face_orientations` in
/// `primitives/validation.rs`) and re-winding them would tear their welded
/// tessellation seams.
fn orient_minted_walk_material_left(
    model: &BRepModel,
    surface_id: SurfaceId,
    walk: &mut [(EdgeId, bool)],
    material_ref: Option<Point3>,
    tolerance: &Tolerance,
    is_hole: bool,
) {
    if walk.is_empty() {
        return;
    }

    // --- Sample the walk into an ordered 3D polyline. ---
    let mut pts: Vec<Point3> = Vec::new();
    for &(eid, fwd) in walk.iter() {
        let Some(edge) = model.edges.get(eid) else {
            return; // dangling reference: decline, leave the walk untouched
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            return;
        };
        let Ok(sub) = curve.subcurve(edge.param_range.start, edge.param_range.end) else {
            return;
        };
        let mut seg: Vec<Point3> = Vec::with_capacity(WALK_SENSE_SAMPLES_PER_EDGE + 1);
        for k in 0..=WALK_SENSE_SAMPLES_PER_EDGE {
            let t = k as f64 / WALK_SENSE_SAMPLES_PER_EDGE as f64;
            match sub.point_at(t) {
                Ok(p) => seg.push(p),
                Err(_) => return,
            }
        }
        if seg.len() < 2 {
            return;
        }
        // Orient the samples along the WALK direction. The walk sense is
        // vertex-level (`true` = start_vertex first), so anchor on the tail
        // vertex when the two subcurve ends are geometrically distinct; a
        // closed edge (full circle: both ends coincide) falls back to the
        // sense flag on the parameter direction — the same convention
        // `face_outer_polyline_2d` uses.
        let tail_vid = if fwd {
            edge.start_vertex
        } else {
            edge.end_vertex
        };
        let anchored = model.vertices.get(tail_vid).and_then(|tv| {
            let tp = Point3::new(tv.position[0], tv.position[1], tv.position[2]);
            let d_first = (seg[0] - tp).magnitude();
            let d_last = (seg[seg.len() - 1] - tp).magnitude();
            ((d_first - d_last).abs() > tolerance.distance()).then_some(d_last < d_first)
        });
        let reverse_samples = match anchored {
            Some(last_is_tail) => last_is_tail,
            None => !fwd,
        };
        if reverse_samples {
            seg.reverse();
        }
        pts.extend(seg);
    }
    if pts.len() < 3 {
        return;
    }

    let Some(surface) = model.surfaces.get(surface_id) else {
        return;
    };

    // --- Reference point, per the loop-kind rules in the doc above. ---
    let sample_centroid = || -> Point3 {
        let inv = 1.0 / pts.len() as f64;
        let mut c = Vector3::new(0.0, 0.0, 0.0);
        for p in &pts {
            c = c + Vector3::new(p.x, p.y, p.z);
        }
        Point3::new(c.x * inv, c.y * inv, c.z * inv)
    };
    let refp = if is_hole {
        // Anti-reference: the hole's own centroid; the accumulation below
        // negates the term so "away from the hole" counts as material.
        sample_centroid()
    } else {
        match material_ref {
            Some(p) => p,
            None => {
                // Ref-independent for a plane (shoelace identity); a guess
                // for a curved outer loop — decline those.
                if surface.surface_type() != SurfaceType::Plane {
                    return;
                }
                sample_centroid()
            }
        }
    };

    // --- Aggregate the material-side measure over the polyline. ---
    let mut score = 0.0_f64;
    let mut weight = 0.0_f64;
    for w in pts.windows(2) {
        let t_vec = w[1] - w[0];
        let len = t_vec.magnitude();
        if len <= tolerance.distance() {
            continue;
        }
        let mid = w[0] + t_vec * 0.5;
        let Ok((u, v)) = surface.closest_point(&mid, *tolerance) else {
            continue;
        };
        let Ok(ns) = surface.normal_at(u, v) else {
            continue;
        };
        let Ok(ns) = ns.normalize() else {
            continue;
        };
        let toward_ref = refp - mid;
        let ref_len = toward_ref.magnitude();
        if ref_len <= tolerance.distance() {
            continue;
        }
        // Material direction: toward the interior sample for an outer loop,
        // AWAY from the hole centroid for a hole loop.
        let material_dir = if is_hole {
            toward_ref * -1.0
        } else {
            toward_ref
        };
        score += ns.cross(&t_vec).dot(&material_dir);
        weight += len * ref_len;
    }
    if weight <= 0.0 {
        return;
    }

    // Reverse only on a DECISIVE clockwise verdict; an aggregate within the
    // angular tolerance of zero is not evidence.
    if score < -(tolerance.angle() * weight) {
        walk.reverse();
        for pair in walk.iter_mut() {
            pair.1 = !pair.1;
        }
    }
}

/// Groups faces into connected shells by shared edges.
pub(super) fn build_shells_from_faces(
    model: &mut BRepModel,
    mut faces: Vec<SplitFace>,
    options: &BooleanOptions,
    operation: BooleanOp,
    solid_b: SolidId,
) -> OperationResult<Vec<ShellId>> {
    if faces.is_empty() {
        // An empty face selection is a geometrically valid empty result — the
        // whole of A was removed (A ∖ B with A ⊆ B) or A and B are disjoint
        // (A ∩ B). Report it as the typed `EmptyResult` so callers can tell
        // "the answer is nothing" apart from a malformed-B-Rep failure. (The
        // kernel cannot itself decide whether the emptiness is the *intended*
        // answer — a face-dropping bug also lands here — but the contract is
        // honest: the selection produced no faces.)
        return Err(OperationError::EmptyResult);
    }

    // Canonicalise geometrically coincident edges across operand solids.
    //
    // Why: when two operand solids are constructed independently (each
    // calling `model.vertices.add` for its own corners — the production
    // case for any non-trivial Boolean Union), every shared geometric
    // edge between them is represented twice in the `EdgeStore`: once
    // with operand-A's VertexIds, once with operand-B's. The per-face
    // split pipeline never touches these — each face keeps the edges
    // its own loop walk produced — so the resulting shell carries
    // duplicate edges along every seam. `group_faces_by_adjacency`'s
    // geometric vertex-pair pass groups the FACES into one component,
    // but downstream tessellation still emits one mesh edge per
    // `EdgeId`, producing non-manifold counts proportional to the
    // seam length (12 for the overlapping-hexagon union: 4 vertical
    // seams + 4 cap-cut seams × 2 caps).
    //
    // Fix: before grouping, rewrite each face's `boundary_edges` and
    // `inner_loops` to point to a single canonical `EdgeId` per
    // geometric edge. Two edges are "geometrically the same" when both
    // endpoints map to the same canonical vertex (position-equivalent
    // within tolerance). Orientation is preserved: when the canonical
    // edge runs against the face's traversal direction, flip the
    // `forward` bit.
    weld_imprint_residual_vertices(model, &mut faces, &options.common.tolerance);
    heal_t_junctions_across_faces(model, &mut faces, &options.common.tolerance);
    let vertex_canon = canonicalise_face_edges_by_position(model, &mut faces);
    // F1b throat-weld shim: complete the edge-reference canonicalisation by
    // applying its position→canonical vertex map to the model's own operand
    // edges, so a coincident closed-circle throat (frustum∪frustum) whose seam
    // line still points at the operand's distinct throat vertex is welded to
    // one vertex. Operation-scoped — see the function doc.
    weld_canonical_vertices_into_model(model, &faces, &vertex_canon);

    // Post-canonicalization degenerate-face purge: `canonicalise_face_edges_by_position`
    // can collapse two geometrically-coincident cut edges in a coplanar-wall split to the
    // same canonical EdgeId, producing a boundary loop like [(E_k, fwd), (E_k, rev)].
    // This is a zero-area "lune" — the two half-edges traverse the same geometric arc in
    // opposite directions and immediately cancel. Such a face is a topological impossibility
    // in a valid B-Rep shell: a loop with two entries that share a single EdgeId in opposing
    // orientations bounds exactly zero area.
    //
    // This artefact arises from an operand-order asymmetry in the coplanar-imprint pipeline:
    // A∪B and B∪A suppress different intersection curves, so one ordering's wall fragment
    // receives two redundant cut edges that collapse to the same canonical EdgeId after
    // position-welding, yielding the cancelled 2-entry lune.
    //
    // Criterion: the loop has EXACTLY 2 entries AND both entries share the same EdgeId.
    // This is the minimal discriminant that targets only the degenerate case:
    //   - Closed-seam cylinder/sphere caps: boundary_edges.len() == 1 (single seam), not 2.
    //   - Valid curved digons (two arcs, two vertices): boundary_edges.len() == 2 but the two
    //     EdgeIds are DIFFERENT (e.g. [(E_arc1, fwd), (E_arc2, fwd)]).
    //   - Lune artefact: boundary_edges.len() == 2 and edge_ids[0] == edge_ids[1].
    faces.retain(|face| {
        let be = &face.boundary_edges;
        // Only the 2-entry same-EdgeId loop is guaranteed degenerate.
        let is_lune = be.len() == 2 && be[0].0 == be[1].0;
        !is_lune
    });

    // Group faces into connected components by shared edges
    let components = group_faces_by_adjacency(&faces, model);

    if pipeline_trace_enabled() {
        pipeline_trace(format_args!(
            "stage=build_shells components={}",
            components.len()
        ));
        for (i, component) in components.iter().enumerate() {
            pipeline_trace(format_args!(
                "  component={} face_count={}",
                i,
                component.len()
            ));
            for &idx in component {
                let f = &faces[idx];
                let edge_ids: Vec<EdgeId> = f.boundary_edges.iter().map(|&(eid, _)| eid).collect();
                let inner_edge_ids: Vec<Vec<EdgeId>> = f
                    .inner_loops
                    .iter()
                    .map(|h| h.iter().map(|&(eid, _)| eid).collect())
                    .collect();
                pipeline_trace(format_args!(
                    "    face_idx={} orig={} solid={} class={:?} inner_loops={} \
                     edges={:?} inner_edges={:?}",
                    idx,
                    f.original_face,
                    f.from_solid,
                    f.classification,
                    f.inner_loops.len(),
                    edge_ids,
                    inner_edge_ids,
                ));
            }
        }
    }

    // Closed-manifold sanity: an all-planar closed orientable surface
    // needs ≥4 faces (tetrahedron). Components that contain at least
    // one analytical curved face (cylinder/sphere/cone/...) can close
    // with fewer faces — a sphere primitive is 1 face, a cone 2, a
    // closed-seam cylinder 3 — because closed-seam edges are
    // self-loops that don't require a partner face to be manifold.
    // Reject under-sized polyhedral components up front rather than
    // emit a degenerate shell; for components with at least one
    // curved face, only reject empty.
    if !options.allow_non_manifold {
        for (i, component) in components.iter().enumerate() {
            if component.is_empty() {
                return Err(OperationError::InvalidBRep(format!(
                    "build_shells_from_faces: component {} has no faces",
                    i,
                )));
            }
            if component.len() < 4 {
                let tol = options.common.tolerance;
                let all_planar = component.iter().all(|&idx| {
                    let face = &faces[idx];
                    model
                        .surfaces
                        .get(face.surface)
                        .map(|s| {
                            matches!(
                                analytical_surface_kind(s, &tol),
                                AnalyticalSurfaceKind::Planar
                            )
                        })
                        .unwrap_or(true)
                });
                if all_planar {
                    return Err(OperationError::InvalidBRep(format!(
                        "build_shells_from_faces: component {} has only {} planar face(s); \
                         closed polyhedral manifold requires ≥4 (set allow_non_manifold=true to bypass)",
                        i,
                        component.len(),
                    )));
                }
            }
        }
    }

    let mut shell_ids = Vec::new();
    // Persistent-id lineage (#11 slice 40-D): collect, per minted result face,
    // the TRUE parent input face (`SplitFace.original_face`) + which operand it
    // came from, so each result face's PID derives from its real source. Filled
    // at the face-creation seam below; consumed by `assign_boolean_face_pids`.
    let mut face_lineage: Vec<(FaceId, FaceId, SolidId, bool)> = Vec::new();

    for component in components {
        // Pick shell type per options: when non-manifold is permitted, we may
        // legitimately produce an open shell (e.g., difference produces a
        // bounded surface patch without full closure).
        let shell_type = if options.allow_non_manifold && component.len() < 4 {
            crate::primitives::shell::ShellType::Open
        } else {
            crate::primitives::shell::ShellType::Closed
        };
        let mut shell = Shell::new(0, shell_type);

        for face_idx in component {
            let split_face = &faces[face_idx];

            // Create a loop from the boundary edges, preserving each
            // edge's orientation as recorded by the DCEL cycle walk in
            // `extract_regions` (or the original loop's orientations
            // for unsplit faces in `add_non_intersecting_faces`).
            //
            // The previous implementation hard-coded `forward=true` for
            // every edge, which silently corrupted topology any time the
            // cycle traversed an edge end→start: downstream loop
            // walkers (`Loop::vertices`, classification, sweep, offset)
            // then read vertices in the wrong order.
            let mut outer_walk: Vec<(EdgeId, bool)> = split_face.boundary_edges.clone();

            // If the split face has no boundary edges, copy from original face
            if outer_walk.is_empty() {
                if let Some(orig_face) = model.faces.get(split_face.original_face) {
                    if let Some(orig_loop) = model.loops.get(orig_face.outer_loop) {
                        for (i, &eid) in orig_loop.edges.iter().enumerate() {
                            let fwd = orig_loop.orientations.get(i).copied().unwrap_or(true);
                            outer_walk.push((eid, fwd));
                        }
                    }
                }
            }

            // Co-edge opposition (the closed-2-manifold invariant): a walk the
            // boolean itself minted has an ARBITRARY rotational sense (an
            // artifact of the cycle walk's starting edge), so calibrate it to
            // the kernel's loop convention — material on the left about the
            // SURFACE normal. Passthrough faces (`was_split == false`) keep
            // their producer's stored senses verbatim; see
            // `orient_minted_walk_material_left` for why.
            if split_face.was_split {
                orient_minted_walk_material_left(
                    model,
                    split_face.surface,
                    &mut outer_walk,
                    split_face.interior_point,
                    &options.common.tolerance,
                    false,
                );
            }

            let mut face_loop =
                crate::primitives::r#loop::Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
            for &(edge_id, fwd) in &outer_walk {
                face_loop.add_edge(edge_id, fwd);
            }

            let loop_id = model.loops.add(face_loop);

            // Task #36 Slice 3: materialise inner-loop hints from the
            // merge pass as `LoopType::Inner` loops attached to the
            // face. Each entry in `split_face.inner_loops` was
            // produced by `merge_same_origin_fragments` as the
            // reversed boundary of a sibling fragment that got
            // absorbed under the active boolean operation's keep/drop
            // rule. The reversal already happened upstream — the
            // walk direction stored here is exactly what
            // `LoopType::Inner` semantics expect (opposite winding
            // to the outer loop, so the hole is traversed
            // clockwise relative to the face's outward normal).
            let mut inner_loop_ids: Vec<crate::primitives::r#loop::LoopId> =
                Vec::with_capacity(split_face.inner_loops.len());
            for hole in &split_face.inner_loops {
                if hole.is_empty() {
                    continue;
                }
                // Same calibration as the outer walk, hole flavour: the
                // material side of a hole edge is AWAY from the hole, so the
                // measure runs against the hole's own centroid as an
                // anti-reference (see `orient_minted_walk_material_left` for
                // why a global material point mis-signs a planar hole).
                let mut hole_walk: Vec<(EdgeId, bool)> = hole.clone();
                if split_face.was_split {
                    orient_minted_walk_material_left(
                        model,
                        split_face.surface,
                        &mut hole_walk,
                        None,
                        &options.common.tolerance,
                        true,
                    );
                }
                let mut hole_loop = crate::primitives::r#loop::Loop::new(
                    0,
                    crate::primitives::r#loop::LoopType::Inner,
                );
                for &(edge_id, fwd) in &hole_walk {
                    hole_loop.add_edge(edge_id, fwd);
                }
                inner_loop_ids.push(model.loops.add(hole_loop));
            }

            // Inherit the parent face's orientation: the split is on the
            // same surface, in the same parametric region, so the outward
            // direction of the parent is the outward direction of every
            // split piece. Falls back to Forward if the parent was already
            // removed from the store. Slice 2 of the comprehensive
            // face-orientation fix.
            let inherited_orientation = model
                .faces
                .get(split_face.original_face)
                .map(|f| f.orientation)
                .unwrap_or(crate::primitives::face::FaceOrientation::Forward);

            // Difference flips B-origin face orientations: the cutter's
            // side walls inherit normals pointing radially outward from
            // the cutter (away from the cutter's interior). In the
            // result (A − B), those same walls now bound the hole;
            // "outward from result material" points INTO the hole, i.e.
            // the OPPOSITE of cutter-outward. Without this flip, mass
            // properties integrates +V_hole instead of −V_hole and a
            // box with a pentagon-shaped through-hole reports volume
            // V_box + V_hole rather than V_box − V_hole. Union and
            // Intersection keep B-origin normals as-is because in
            // those results the cutter's outward direction is the
            // outward direction.
            let inherited_orientation =
                if matches!(operation, BooleanOp::Difference) && split_face.from_solid == solid_b {
                    inherited_orientation.flipped()
                } else {
                    inherited_orientation
                };

            // Re-trim a surviving cylinder wall to THIS fragment's own
            // axial extent (Fix A). The split pipeline aliases every
            // fragment's `surface` to the parent face's `surface_id`
            // verbatim, so a bore wall clipped by the boolean still points
            // at the cutter cylinder's UN-clipped `height_limits`. Mint a
            // fresh surface carrying this fragment's live extent; non-
            // cylinder surfaces (and cylinders with no boundary geometry to
            // measure) are returned unchanged.
            let surface_id = retrimmed_cylinder_surface(model, split_face);

            // Create face with surface and outer loop, then attach
            // any inner hole loops via `Face::add_inner_loop`. Mutate
            // through the store after `add` so cache invalidation in
            // `add_inner_loop` fires on the live face.
            let face = Face::new(0, surface_id, loop_id, inherited_orientation);
            let face_id = model.faces.add(face);
            // Record the kept cap's apex (its interior point) so
            // `tessellate_spherical_cap` picks the correct hemisphere — the
            // geometric c_center test is degenerate for a great-circle cut.
            // A face copied WHOLE (never split) is the same face as its
            // parent, so it keeps the parent's recorded point: dropped, the
            // copy of a sphere cap had no record of which side of its rim it
            // lies on, and its exact measure fell back to the mesh (a cap
            // intersected with its own full sphere measured 6e-5 short,
            // 2026-12-16).
            let hint = split_face.interior_point.or_else(|| {
                (!split_face.was_split)
                    .then(|| model.cap_apex_hint.get(&split_face.original_face))
                    .flatten()
                    .map(|h| *h.value())
            });
            if let Some(ip) = hint {
                model.cap_apex_hint.insert(face_id, ip);
            }
            if !inner_loop_ids.is_empty() {
                if let Some(face_mut) = model.faces.get_mut(face_id) {
                    for inner_id in inner_loop_ids {
                        face_mut.add_inner_loop(inner_id);
                    }
                }
            }

            // Measure the minted face's parametric domain from its own boundary
            // loop - see `measure_and_set_face_uv_bounds`.
            crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

            face_lineage.push((
                face_id,
                split_face.original_face,
                split_face.from_solid,
                split_face.was_split,
            ));
            shell.add_face(face_id);
        }

        let shell_id = model.shells.add(shell);
        shell_ids.push(shell_id);
    }

    assign_boolean_face_pids(model, &face_lineage, operation, solid_b);

    // EDGE PIDs (#11, slice 40-F): boolean outputs previously minted FACE PIDs
    // only; every result edge — surviving-from-operand and NEW intersection edges
    // alike — now takes a canonical identity derived from its two neighbour
    // (boolean-output) face PIDs. A surviving edge whose neighbours are both
    // passthrough faces keeps a stable identity (its inherited neighbour PIDs do
    // not move); an intersection edge is named by the two result faces it
    // separates. This is what lets a fillet reference a bore rim by PID. Runs
    // after the face PIDs are assigned (the derivation reads them).
    let result_faces: Vec<FaceId> = face_lineage.iter().map(|&(f, _, _, _)| f).collect();
    model.assign_canonical_edge_pids(&result_faces);

    Ok(shell_ids)
}

/// For a boolean result wall face whose surface is a [`Cylinder`], mint a
/// FRESH surface whose `height_limits` describe THIS fragment's own axial
/// extent — its loop vertices projected onto the cylinder axis — and return
/// its id. Non-cylinder surfaces, and cylinder fragments with no boundary
/// geometry to measure, are returned unchanged (the original surface id).
///
/// WHY a fresh surface (append `add` of a copy), not an in-place `replace`:
/// `SurfaceStore` ids are shared. The retired operand's original cutter face
/// still aliases this same `SurfaceId` (until the orphan GC drops it), and a
/// stepped bore can leave a sibling wall fragment on the same id with a
/// DIFFERENT extent. Mutating in place would corrupt those. A per-face copy
/// isolates this fragment's live extent; `SurfaceStore` is append-only, so
/// the copy re-uses no id.
///
/// WHY re-trim at all: the split pipeline aliases every fragment's `surface`
/// to the parent face's `surface_id` verbatim (`SplitFace.surface =
/// face.surface_id`); nothing re-trims the surviving wall after it is clipped.
/// The stale `height_limits` (the un-clipped cutter extent) then feed
/// mass-properties Gauss quadrature, the analytic AABB broad-phase, and
/// ray/section queries with a too-tall cylinder.
fn retrimmed_cylinder_surface(model: &mut BRepModel, split_face: &SplitFace) -> SurfaceId {
    use crate::primitives::surface::Cylinder;

    let surface_id = split_face.surface;

    // Downcast: only concrete cylinders are re-trimmed. `Cylinder` is `Copy`,
    // so we take an owned copy while the immutable borrow is live, then drop
    // the borrow before measuring / mutating the store.
    let mut new_cyl = match model
        .surfaces
        .get(surface_id)
        .and_then(|s| s.as_any().downcast_ref::<Cylinder>())
    {
        Some(cyl) => *cyl,
        None => return surface_id,
    };
    let origin = new_cyl.origin;
    let axis = new_cyl.axis;

    // Measure this fragment's axial span from every EDGE CURVE on its own
    // loops (outer boundary + any inner holes), projected onto the cylinder
    // axis. Vertices alone are not enough: a bounding curve that is not an
    // iso-v line -- an oblique-plane ellipse, a QSIC oval, a marched NURBS --
    // reaches axially past every vertex, and a too-SHORT range makes the broad
    // phase prune real face pairs (module review finding #6).
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &(edge_id, _) in split_face
        .boundary_edges
        .iter()
        .chain(split_face.inner_loops.iter().flatten())
    {
        if let Some((lo, hi)) = edge_axial_extent(model, edge_id, origin, axis) {
            v_min = v_min.min(lo);
            v_max = v_max.max(hi);
        }
    }

    // No measurable extent (unsplit face copied from its original, or no
    // boundary geometry) → leave the original surface untouched. A zero/
    // inverted span is degenerate and likewise left alone.
    if !(v_min.is_finite() && v_max.is_finite()) || v_max - v_min <= 0.0 {
        return surface_id;
    }

    new_cyl.height_limits = Some([v_min, v_max]);
    model.surfaces.add(Box::new(new_cyl))
}

/// The exact axial extent `(min, max)` of an edge's curve over the edge's own
/// parameter range, measured along `axis` from `origin`.
///
/// The curve is sampled at [`AXIAL_EXTENT_SAMPLES`] points (ends included),
/// then the lowest and highest samples are each refined by a golden-section
/// search over their neighbouring sample intervals, so a smooth curve's
/// interior extremum (an ellipse's lowest point between two vertices) is
/// found to round-off. Falls back to the edge's vertices when its curve is
/// missing. `None` when nothing can be measured.
fn edge_axial_extent(
    model: &BRepModel,
    edge_id: EdgeId,
    origin: Point3,
    axis: Vector3,
) -> Option<(f64, f64)> {
    let edge = model.edges.get(edge_id)?;
    let along = |p: Point3| (p - origin).dot(&axis);
    let Some(curve) = model.curves.get(edge.curve_id) else {
        let mut ends = [edge.start_vertex, edge.end_vertex]
            .into_iter()
            .filter_map(|vid| model.vertices.get_position(vid))
            .map(|p| along(Point3::new(p[0], p[1], p[2])));
        let first = ends.next()?;
        return Some(ends.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v))));
    };
    let (t0, t1) = (edge.param_range.start, edge.param_range.end);
    let at = |t: f64| curve.point_at(t).ok().map(along);
    let n = AXIAL_EXTENT_SAMPLES;
    let ts: Vec<f64> = (0..=n)
        .map(|k| t0 + (t1 - t0) * k as f64 / n as f64)
        .collect();
    let vs: Vec<Option<f64>> = ts.iter().map(|&t| at(t)).collect();

    // Refine an extremum around sample k: golden-section search on
    // [t(k-1), t(k+1)] for the minimum of `sign * v(t)`.
    let refine = |k: usize, sign: f64| -> Option<f64> {
        let (mut a, mut b) = (ts[k.saturating_sub(1)], ts[(k + 1).min(n)]);
        let g = (5f64.sqrt() - 1.0) / 2.0;
        let mut c = b - g * (b - a);
        let mut d = a + g * (b - a);
        for _ in 0..AXIAL_EXTENT_REFINE_STEPS {
            if sign * at(c)? < sign * at(d)? {
                b = d;
            } else {
                a = c;
            }
            c = b - g * (b - a);
            d = a + g * (b - a);
        }
        at(0.5 * (a + b))
    };

    let mut lo: Option<(usize, f64)> = None;
    let mut hi: Option<(usize, f64)> = None;
    for (k, v) in vs.iter().enumerate() {
        let Some(v) = *v else { continue };
        if lo.map_or(true, |(_, m)| v < m) {
            lo = Some((k, v));
        }
        if hi.map_or(true, |(_, m)| v > m) {
            hi = Some((k, v));
        }
    }
    let (k_lo, v_lo) = lo?;
    let (k_hi, v_hi) = hi?;
    // The refined value can only improve on the sample; keep the better.
    let v_lo = refine(k_lo, 1.0).map_or(v_lo, |r| r.min(v_lo));
    let v_hi = refine(k_hi, -1.0).map_or(v_hi, |r| r.max(v_hi));
    Some((v_lo, v_hi))
}

/// Samples per edge for [`edge_axial_extent`]: dense enough that a smooth
/// bounding curve's extremum is bracketed by its neighbouring samples.
const AXIAL_EXTENT_SAMPLES: usize = 32;

/// Golden-section iterations per refined extremum: 0.618^60 of a sample
/// interval is far below round-off.
const AXIAL_EXTENT_REFINE_STEPS: usize = 60;

/// Centroid of a face's outer-loop vertices (a stable-ordering anchor).
fn boolean_face_centroid(model: &BRepModel, face_id: FaceId) -> [f64; 3] {
    let mut sum = [0.0_f64; 3];
    let mut n = 0.0_f64;
    if let Some(face) = model.faces.get(face_id) {
        if let Some(lp) = model.loops.get(face.outer_loop) {
            for &eid in &lp.edges {
                if let Some(e) = model.edges.get(eid) {
                    for vid in [e.start_vertex, e.end_vertex] {
                        if let Some(p) = model.vertices.get_position(vid) {
                            sum[0] += p[0];
                            sum[1] += p[1];
                            sum[2] += p[2];
                            n += 1.0;
                        }
                    }
                }
            }
        }
    }
    if n > 0.0 {
        [sum[0] / n, sum[1] / n, sum[2] / n]
    } else {
        sum
    }
}

/// Assign persistent-id lineage to a boolean's result faces (#11 slice 40-D).
///
/// Every result face derives from its TRUE parent input face (`original_face`,
/// tracked soundly through split/merge/select) via [`Role::BooleanFromA`] /
/// [`Role::BooleanFromB`], plus the operand solid PIDs as derivation parents —
/// so a face that survives the boolean (and a later mould of an operand) keeps a
/// stable PID traceable to where it came from. When one input face SPLITS into
/// several result fragments (sharing one `original_face`), the fragments are
/// ordered by centroid and the ordinal is folded into the op tag so each gets a
/// distinct PID. The ordering is geometric — stable under a structure-preserving
/// mould, best-effort under a split-reordering edit (a fully topological
/// fragment key — bounding cut-face set — is the documented deepening, needing
/// per-result-edge source-face lineage).
///
/// Inheritance vs derivation: a TRUE passthrough — `was_split == false`
/// (copied whole by `add_non_intersecting_faces`), exactly one result face,
/// and a parent that already carries a PID — INHERITS that PID, so identity
/// follows the entity across unrelated successive booleans (dimension pids
/// must not drift). Anything that went through the split pipeline gets a
/// freshly DERIVED pid even when it produced a single fragment: a plate top
/// face that gained a bore's inner loop is a geometrically different entity,
/// and inheriting there would silently re-bind labels/GD&T anchored to the
/// pre-cut face.
fn assign_boolean_face_pids(
    model: &mut BRepModel,
    lineage: &[(FaceId, FaceId, SolidId, bool)],
    operation: BooleanOp,
    solid_b: SolidId,
) {
    use crate::primitives::persistent_id::{PersistentId, Role};
    use std::collections::HashMap;

    let op_tag = format!("boolean_{operation:?}");

    // Group result faces by their (parent input face, operand); a parent's
    // fragments all come from ONE origin path, so `was_split` is OR-folded
    // (conservative: any split evidence forces derivation).
    let mut groups: HashMap<(FaceId, SolidId), (Vec<FaceId>, bool)> = HashMap::new();
    for &(result, parent, from, was_split) in lineage {
        let entry = groups.entry((parent, from)).or_default();
        entry.0.push(result);
        entry.1 |= was_split;
    }

    // Uniqueness guard (test builds only): the same PersistentId must never
    // be assigned to two DIFFERENT result faces within one boolean's pass —
    // a collision here means `pid_to_face` silently lost an entry.
    let mut assigned_this_pass: HashMap<PersistentId, FaceId> = HashMap::new();
    let mut guard_and_set = |model: &mut BRepModel, face: FaceId, pid: PersistentId| {
        if let Some(prev) = assigned_this_pass.insert(pid, face) {
            debug_assert_eq!(
                prev, face,
                "assign_boolean_face_pids: PID {pid:?} assigned to two different \
                 result faces ({prev} and {face}) in one boolean pass"
            );
        }
        model.set_face_pid(face, pid);
    };

    for ((parent, from), (mut result_faces, was_split)) in groups {
        // Parent face PID — the real source identity. Fall back to a mint keyed
        // on the operand PID when the input carried no lineage (e.g. a solid
        // built without an event key); still traceable, just not mould-stable.
        let parent_pid = model.face_pid(parent).unwrap_or_else(|| {
            let seed = match model.solid_pid(from) {
                Some(sp) => format!("{}|origface|{}", sp.as_u128(), parent),
                None => format!("origface|{}|{}", from, parent),
            };
            PersistentId::root(seed.as_bytes())
        });
        let role = if from == solid_b {
            Role::BooleanFromB {
                source_face_pid: parent_pid,
            }
        } else {
            Role::BooleanFromA {
                source_face_pid: parent_pid,
            }
        };
        // Derivation parents: the operand solid PID (binds the face to THIS
        // boolean of THIS operand) + the parent face PID.
        let mut parents: Vec<PersistentId> = Vec::with_capacity(2);
        if let Some(sp) = model.solid_pid(from) {
            parents.push(sp);
        }
        parents.push(parent_pid);

        if result_faces.len() == 1 {
            // Inherit ONLY for a true passthrough: the face was copied whole
            // (never entered the split pipeline) AND its parent carries a
            // real PID. A single-fragment SPLIT survivor is a different
            // entity (e.g. an annular top face after a bore) and must be
            // derived, or labels/GD&T bound to the pre-cut face silently
            // re-bind to the trimmed one.
            let pid = if !was_split && model.face_pids.contains_key(&parent) {
                parent_pid
            } else {
                PersistentId::derive(&parents, &op_tag, &role)
            };
            guard_and_set(model, result_faces[0], pid);
        } else {
            // Several fragments of one parent: order by centroid for a stable
            // discriminator, fold the ordinal into the op tag.
            result_faces.sort_by(|&a, &b| {
                let ca = boolean_face_centroid(model, a);
                let cb = boolean_face_centroid(model, b);
                ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
            });
            for (i, &face) in result_faces.iter().enumerate() {
                let tag = format!("{op_tag}#{i}");
                let pid = PersistentId::derive(&parents, &tag, &role);
                guard_and_set(model, face, pid);
            }
        }
    }
}

/// Group faces into connected components based on shared boundary edges.
///
/// Two faces share an edge if either (a) they reference the same `EdgeId`,
/// or (b) they reference different edges that connect the same (sorted)
/// endpoint vertex pair. Case (b) is essential after a boolean split:
/// each face's `split_face_by_curves` independently stamps a new
/// `EdgeId` for what is geometrically a shared intersection curve, so
/// pure ID-based unioning leaves the cylinder side and its caps in
/// disjoint components and a closed manifold can never be assembled.
/// Vertices are already deduplicated by `VertexStore::add_or_find` with
/// tolerance, so endpoint identity is the correct invariant.
pub(super) fn group_faces_by_adjacency(faces: &[SplitFace], model: &BRepModel) -> Vec<Vec<usize>> {
    let n = faces.len();
    if n == 0 {
        return vec![];
    }

    // Helper: enumerate every edge a SplitFace touches — both the
    // outer boundary and every inner-loop hole produced by the
    // merge pass (Task #36 Slice 3). Walking inner-loop edges in
    // the adjacency unification is load-bearing: without it, a
    // face-with-hole and the cutter walls bounding that hole land
    // in disjoint components (the seam between them only appears
    // on the inner loop), and `build_shells_from_faces` rejects
    // the resulting solid with "component has <4 faces".
    let all_edges = |face: &SplitFace| -> Vec<EdgeId> {
        let total =
            face.boundary_edges.len() + face.inner_loops.iter().map(|l| l.len()).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend(face.boundary_edges.iter().map(|(e, _)| *e));
        for hole in &face.inner_loops {
            out.extend(hole.iter().map(|(e, _)| *e));
        }
        out
    };

    // Adjacency by raw EdgeId — catches faces that genuinely share an
    // edge instance (the common pre-split case for the donor solid's
    // own faces).
    let mut edge_to_faces: HashMap<EdgeId, Vec<usize>> = HashMap::new();
    for (idx, face) in faces.iter().enumerate() {
        for eid in all_edges(face) {
            edge_to_faces.entry(eid).or_default().push(idx);
        }
    }

    // Adjacency by endpoint vertex pair — catches faces that share an
    // intersection curve but were independently re-stamped with new
    // EdgeIds during per-face arrangement. The pair is normalized to
    // (min, max) so direction does not split the equivalence class.
    let mut vpair_to_faces: HashMap<(VertexId, VertexId), Vec<usize>> = HashMap::new();
    for (idx, face) in faces.iter().enumerate() {
        for eid in all_edges(face) {
            if let Some(edge) = model.edges.get(eid) {
                let a = edge.start_vertex;
                let b = edge.end_vertex;
                if a == crate::primitives::vertex::INVALID_VERTEX_ID
                    || b == crate::primitives::vertex::INVALID_VERTEX_ID
                    || a == b
                {
                    continue;
                }
                let key = if a < b { (a, b) } else { (b, a) };
                vpair_to_faces.entry(key).or_default().push(idx);
            }
        }
    }

    // Geometric (position-canonicalised) vertex-pair adjacency.
    //
    // Why: two operand solids built independently (the common case for
    // boolean Union of separately constructed parts) can have
    // geometrically coincident corner vertices that nevertheless carry
    // distinct `VertexId`s — vertex deduplication via
    // `VertexStore::add_or_find` is opt-in and not all construction
    // paths use it (e.g. polyline-loop builders that use the raw
    // `vertices.add` API). After per-face splitting, fragments from
    // solid_a hold one VertexId at a shared seam while geometrically
    // coincident fragments from solid_b hold another, and the pure
    // ID-based vpair pass above leaves them in disjoint components.
    // `build_shells_from_faces` then reports a "component has < 4
    // face(s)" failure or, when the operand fragment counts happen to
    // match, fuses them as nested shells with non-manifold edges along
    // the geometric seam.
    //
    // Fix: collect every VertexId touched by any face's boundary,
    // canonicalise pairwise by 3D position within tolerance (the first
    // VertexId at each position wins), and re-key the vertex-pair
    // adjacency on canonical ids. O(N²) in the number of distinct
    // touched vertices, which is bounded by a few dozen for typical
    // boolean-result face counts — negligible vs. the asymptotic cost
    // of arrangement extraction upstream.
    // Slice 5 (tolerance authority): τ_weld² — same identity scale as the
    // vertex weld and `canonicalise_face_edges_by_position`.
    let position_tol_sq: f64 = crate::math::tolerance::authority::TAU_WELD_SQ;
    let mut touched_vids: Vec<(VertexId, [f64; 3])> = Vec::new();
    {
        let mut seen: HashSet<VertexId> = HashSet::new();
        for face in faces {
            for eid in all_edges(face) {
                if let Some(edge) = model.edges.get(eid) {
                    for vid in [edge.start_vertex, edge.end_vertex] {
                        if vid == crate::primitives::vertex::INVALID_VERTEX_ID {
                            continue;
                        }
                        if !seen.insert(vid) {
                            continue;
                        }
                        if let Some(pos) = model.vertices.get_position(vid) {
                            touched_vids.push((vid, pos));
                        }
                    }
                }
            }
        }
    }
    let mut canonical_for_vid: HashMap<VertexId, VertexId> = HashMap::new();
    for i in 0..touched_vids.len() {
        let (vid, pos) = touched_vids[i];
        let mut canon = vid;
        for j in 0..i {
            let (other_vid, other_pos) = touched_vids[j];
            let dx = pos[0] - other_pos[0];
            let dy = pos[1] - other_pos[1];
            let dz = pos[2] - other_pos[2];
            if dx * dx + dy * dy + dz * dz <= position_tol_sq {
                canon = *canonical_for_vid.get(&other_vid).unwrap_or(&other_vid);
                break;
            }
        }
        canonical_for_vid.insert(vid, canon);
    }

    let mut pos_pair_to_faces: HashMap<(VertexId, VertexId), Vec<usize>> = HashMap::new();
    for (idx, face) in faces.iter().enumerate() {
        for eid in all_edges(face) {
            if let Some(edge) = model.edges.get(eid) {
                let a = edge.start_vertex;
                let b = edge.end_vertex;
                if a == crate::primitives::vertex::INVALID_VERTEX_ID
                    || b == crate::primitives::vertex::INVALID_VERTEX_ID
                    || a == b
                {
                    continue;
                }
                let ca = *canonical_for_vid.get(&a).unwrap_or(&a);
                let cb = *canonical_for_vid.get(&b).unwrap_or(&b);
                if ca == cb {
                    continue;
                }
                let key = if ca < cb { (ca, cb) } else { (cb, ca) };
                pos_pair_to_faces.entry(key).or_default().push(idx);
            }
        }
    }

    // Circular-edge adjacency (shared intersection circles / cap rims / seams).
    //
    // When a curved surface (cylinder/cone/sphere) meets a planar face, the
    // shared boundary is a circle. The two operands frequently decompose that
    // SAME circle DIFFERENTLY: a box cap keeps it as one full-circle self-loop
    // (`start_vertex == end_vertex`), while the curved wall carries it as one or
    // more arcs split at the periodic seam. The endpoint vertex-pair passes
    // above skip self-loops (a==b) and cannot bridge a full circle to its arcs,
    // so the cap face and the wall it bounds land in disjoint components and
    // `build_shells_from_faces` rejects the result ("component has only N
    // face(s)"). Bucket every CIRCULAR edge — full-circle `Circle` or partial
    // `Arc` — by its underlying circle (centre + radius, rotation-invariant and
    // independent of where the seam/split sits), so all faces touching the same
    // circle are unioned regardless of how each side decomposed it.
    use crate::primitives::curve::{Arc, Circle};
    let q1 = |x: f64| -> i64 { (x * 1e6).round() as i64 };
    let quant = |p: Point3| -> (i64, i64, i64) { (q1(p.x), q1(p.y), q1(p.z)) };
    let mut circle_to_faces: HashMap<((i64, i64, i64), i64), Vec<usize>> = HashMap::new();
    for (idx, face) in faces.iter().enumerate() {
        for eid in all_edges(face) {
            let Some(edge) = model.edges.get(eid) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let cr = if let Some(c) = curve.as_any().downcast_ref::<Circle>() {
                Some((c.center(), c.radius()))
            } else {
                curve
                    .as_any()
                    .downcast_ref::<Arc>()
                    .map(|a| (a.center, a.radius))
            };
            if let Some((center, radius)) = cr {
                circle_to_faces
                    .entry((quant(center), q1(radius)))
                    .or_default()
                    .push(idx);
            }
        }
    }

    // Also group by original face (faces from the same original face are related)
    let mut orig_to_faces: HashMap<FaceId, Vec<usize>> = HashMap::new();
    for (idx, face) in faces.iter().enumerate() {
        orig_to_faces
            .entry(face.original_face)
            .or_default()
            .push(idx);
    }

    // Union-Find for grouping
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut [usize], x: usize) -> usize {
        if parent[x] != x {
            parent[x] = find(parent, parent[x]);
        }
        parent[x]
    }

    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
    }

    // Union faces that share edges by raw EdgeId.
    for face_indices in edge_to_faces.values() {
        for i in 1..face_indices.len() {
            union(&mut parent, face_indices[0], face_indices[i]);
        }
    }

    // Union faces that share an endpoint vertex pair — the geometric
    // edge identity that survives per-face EdgeId re-stamping.
    for face_indices in vpair_to_faces.values() {
        for i in 1..face_indices.len() {
            union(&mut parent, face_indices[0], face_indices[i]);
        }
    }

    // Union faces that share an endpoint POSITION pair — the seam
    // identity that survives independent vertex registration across
    // operand solids (see comment block above the `touched_vids`
    // collection for the motivating failure mode).
    for face_indices in pos_pair_to_faces.values() {
        for i in 1..face_indices.len() {
            union(&mut parent, face_indices[0], face_indices[i]);
        }
    }

    // Union faces that touch the same circle (cap rim / seam / curved∩planar
    // intersection), regardless of full-circle vs arc decomposition.
    for face_indices in circle_to_faces.values() {
        for i in 1..face_indices.len() {
            union(&mut parent, face_indices[0], face_indices[i]);
        }
    }

    // A face that shares no edge with any other is a component of its own.
    // Either it closes by itself (a sphere, or a torus whose edges are its own
    // seams), so it bounds a body alone, or it is open and the shells built
    // from it are rejected downstream. Lumping isolated faces into one shell
    // turned two apart spheres into a single shell whose Euler count matched
    // no closed surface.

    // Collect components. The union-find *partition* is independent of union
    // order, but `HashMap::into_values()` would emit the groups in a per-process
    // random order, and downstream shell assembly treats the first group as the
    // outer shell — so the boolean became non-deterministic across runs (#82).
    // Order each group's members and the groups themselves by smallest member so
    // the output is a pure function of the topology, never the hash seed.
    let mut components: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        components.entry(root).or_default().push(i);
    }
    let mut out: Vec<Vec<usize>> = components.into_values().collect();
    for group in &mut out {
        group.sort_unstable();
    }
    out.sort_unstable_by_key(|group| group[0]);
    out
}
