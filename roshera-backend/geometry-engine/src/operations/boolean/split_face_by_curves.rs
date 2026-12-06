use super::*;

/// Split a single face by multiple curves.
///
/// `origin_solid` identifies which of the two boolean operands this face
/// belongs to; it is propagated verbatim into every produced `SplitFace`.
///
/// `shareable_curves` / `shared_edges` implement the shared-imprint
/// corefinement (task #17): for a curve_id in `shareable_curves`, the cut
/// edge is minted ONCE (registered in `shared_edges`) and reused verbatim by
/// the opposite operand's face split, so both faces reference one `EdgeId`.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
pub(super) fn split_face_by_curves(
    model: &mut BRepModel,
    face_id: FaceId,
    origin_solid: SolidId,
    curves: &[CurveId],
    options: &BooleanOptions,
    shareable_curves: &HashSet<CurveId>,
    shared_edges: &mut HashMap<CurveId, EdgeId>,
    shared_corner_endpoints: &HashMap<CurveId, (VertexId, VertexId)>,
    // #35 Slice-1 Defect C/D: saddle ellipse crossings + cross-wall arc registry.
    curve_crossings: &HashMap<CurveId, Vec<Point3>>,
    saddle_arc_edges: &mut HashMap<(CurveId, u8), EdgeId>,
) -> OperationResult<Vec<SplitFace>> {
    // Extract surface_id from face before we start mutating
    let surface_id = {
        let face = model
            .faces
            .get(face_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "face_id".to_string(),
                expected: "valid face ID".to_string(),
                received: format!("{:?}", face_id),
            })?;
        face.surface_id
    };

    // Get face boundary edges
    let boundary_edges = get_face_boundary_edges(model, face_id)?;

    // Create intersection graph
    let mut graph = IntersectionGraph::new();

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]   split_face_by_curves: face={:?} boundary_edges={} curves={}",
            face_id,
            boundary_edges.len(),
            curves.len()
        );
        for &(eid, _) in &boundary_edges {
            if let Some(e) = model.edges.get(eid) {
                let sp = model.vertices.get_position(e.start_vertex);
                let ep = model.vertices.get_position(e.end_vertex);
                eprintln!(
                    "[bool]     boundary edge={:?} sv={:?}@{:?} ev={:?}@{:?}",
                    eid, e.start_vertex, sp, e.end_vertex, ep
                );
            }
        }
        for &cid in curves {
            if let Some(c) = model.curves.get(cid) {
                let s = c.evaluate(0.0).ok().map(|p| p.position);
                let e = c.evaluate(1.0).ok().map(|p| p.position);
                eprintln!("[bool]     cut curve={:?} start={:?} end={:?}", cid, s, e);
            }
        }
    }

    // Add existing boundary edges to graph (orientation is irrelevant
    // here — the graph is undirected and only needs edge identity).
    for &(edge_id, _) in &boundary_edges {
        graph.add_edge(edge_id, EdgeType::Boundary);
    }

    // Cache face boundary vertex positions for cut-endpoint snapping.
    //
    // Why: `create_edge_from_curve` resolves cut endpoints via
    // `VertexStore::add_or_find` against the GLOBAL vertex store. For two
    // operand solids that share coincident 3D corners (overlapping coplanar
    // faces meeting at the same vertex), each solid was built with its own
    // VertexId for the corner, so `add_or_find` returns whichever id was
    // registered first. If face_a's corners were registered first, then a
    // cut for face_b inherits face_a's vertex ids — leaving the cut edges
    // disconnected from face_b's boundary cycle in the DCEL arrangement,
    // and face_b yields zero split regions (silent fragment loss).
    //
    // Fix: after creating each cut edge, snap its endpoints to face_id's
    // own boundary vertices when geometrically coincident within tolerance.
    let snap_tol = options.common.tolerance.distance();
    let boundary_vertices: Vec<(VertexId, Point3)> = boundary_edges
        .iter()
        .flat_map(|&(eid, _)| {
            let e = model.edges.get(eid);
            e.into_iter().flat_map(|edge| {
                [edge.start_vertex, edge.end_vertex]
                    .into_iter()
                    .filter_map(|vid| {
                        model
                            .vertices
                            .get_position(vid)
                            .map(|p| (vid, Point3::new(p[0], p[1], p[2])))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();

    let snap_vertex_to_boundary = |vid: VertexId, model: &BRepModel| -> VertexId {
        let pos = match model.vertices.get_position(vid) {
            Some(p) => Point3::new(p[0], p[1], p[2]),
            None => return vid,
        };
        for &(bvid, bpos) in &boundary_vertices {
            if bvid == vid {
                return vid;
            }
            let dx = pos.x - bpos.x;
            let dy = pos.y - bpos.y;
            let dz = pos.z - bpos.z;
            if dx * dx + dy * dy + dz * dz <= snap_tol * snap_tol {
                return bvid;
            }
        }
        vid
    };

    // Boundary edge vertex-pair set (undirected) — used to filter cuts
    // that, after endpoint snapping, coincide with an existing boundary
    // edge. Such cuts contribute no new topology to the planar
    // arrangement (they retrace an edge of the outer loop) but their
    // presence as a second directed edge between the same vertex pair
    // confuses the DCEL cycle walk, which then extracts zero loops and
    // silently drops the face. The motivating case: the polyline-Union
    // path generates a vertical "cut" along the shared seam of two
    // touching prisms; the cut snaps to the existing vertical edge of
    // the side face, leaving the side as the unsplit face it always
    // was.
    let boundary_pairs: HashSet<(VertexId, VertexId)> = boundary_edges
        .iter()
        .filter_map(|&(eid, _)| {
            model.edges.get(eid).and_then(|e| {
                if e.start_vertex == crate::primitives::vertex::INVALID_VERTEX_ID
                    || e.end_vertex == crate::primitives::vertex::INVALID_VERTEX_ID
                    || e.start_vertex == e.end_vertex
                {
                    None
                } else {
                    let a = e.start_vertex;
                    let b = e.end_vertex;
                    Some(if a < b { (a, b) } else { (b, a) })
                }
            })
        })
        .collect();

    // Void-cut filter (#27 chained-union): a face carrying PRE-EXISTING
    // inner loops (holes from a prior boolean) can receive a coplanar
    // imprint from the other operand that lands ENTIRELY INSIDE one of
    // those holes — e.g. chaining coaxial unions, the incoming solid's
    // section circle projects onto a composite cap's hole region. Such a
    // cut bounds empty space (a hole is not material), yet the DCEL still
    // walks it into a phantom fragment that classifies Outside and is kept
    // → extra faces, a non-manifold solid, and over-reported volume.
    // Dropping the phantom AFTER region extraction orphans its shared rim
    // edges (open seams), so the correct layer is to never add the void
    // cut at all.
    //
    // Restricted to PLANAR faces: the hole polygon projects exactly there,
    // and the annular caps that trigger the bug are planar. Curved faces
    // route through the sphere/cone/cylinder/torus splitters below, which
    // must see every cut.
    //
    // The hole polygons are DENSIFIED (arc-following, shared helper with the
    // #35 fragment-level filter and the pair-level curve filter): a hole
    // bounded by a few circular arcs must be followed along the arcs, not
    // reduced to its inscribed chord polygon — the chord polygon's incircle
    // can be half the hole radius, so an in-hole cut wrongly classified as
    // crossing material (the D-2 overlapping-boss phantom split plane).
    let preexisting_hole_filter: Option<(Point3, Vector3, Vector3, Vec<Vec<(f64, f64)>>)> =
        planar_face_hole_polygons(model, face_id);

    // Add splitting curves to graph
    let mut active_cut_count = 0usize;
    for &curve_id in curves {
        // SHARED-IMPRINT (task #17): a curve shared by a non-analytic
        // intersection is imprinted as ONE edge across both operand faces.
        // The first face to reach it mints the canonical edge and registers
        // it; the opposite face REUSES the same `EdgeId` (and its vertices)
        // verbatim. Both operands evaluate the identical 3D intersection
        // curve, so the canonical edge's endpoints are correct for both —
        // and a single shared `EdgeId` is manifold by construction and feeds
        // the tessellator's per-edge sample cache identically on both faces.
        //
        // Shared cut edges deliberately SKIP the per-face boundary snap: that
        // snap pulls each operand's copy onto its OWN boundary vertices,
        // which is exactly the divergence (the box-wall rim vs. the freeform
        // rim are distinct points). Leaving the raw curve endpoints keeps
        // both faces' copies geometrically identical; the global
        // `heal_t_junctions_across_faces` + `canonicalise_face_edges_by_position`
        // passes then reconcile the cut endpoints against the boundary once,
        // symmetrically, across both faces.
        let is_shared = shareable_curves.contains(&curve_id);
        // `reusing` is true on the SECOND operand face to touch a shared
        // curve: the edge already carries the first face's snapped endpoints,
        // so it must NOT be re-snapped (re-snapping to the second face's own
        // boundary would diverge it right back). The global heal pass splits
        // the second face's boundary at the shared endpoint instead.
        let mut reusing = false;
        let edge_id = if is_shared {
            if let Some(&existing) = shared_edges.get(&curve_id) {
                reusing = true;
                existing
            } else {
                let fresh = create_edge_from_curve(model, curve_id)?;
                // GLOBAL SHARED-CORNER (task #17): retarget this shared edge's
                // endpoints to the clustered corner vertices so the cut arcs
                // meet at IDENTICAL pocket corners on both operands and close
                // into a loop on the freeform face. Only overrides an endpoint
                // that was assigned a corner cluster; singleton endpoints keep
                // the verbatim curve endpoint the prior path produced.
                if let Some(&(corner_sv, corner_ev)) = shared_corner_endpoints.get(&curve_id) {
                    if let Some(e) = model.edges.get_mut(fresh) {
                        if corner_sv != crate::primitives::vertex::INVALID_VERTEX_ID {
                            e.start_vertex = corner_sv;
                        }
                        if corner_ev != crate::primitives::vertex::INVALID_VERTEX_ID {
                            e.end_vertex = corner_ev;
                        }
                    }
                }
                shared_edges.insert(curve_id, fresh);
                fresh
            }
        } else {
            create_edge_from_curve(model, curve_id)?
        };

        // Snap cut-edge endpoints to face boundary vertices when coincident.
        // Skipped for shared edges (see above): the snap is the source of the
        // per-operand divergence the shared-imprint path is built to avoid.
        let (orig_sv, orig_ev) = {
            let e = model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "cut edge_id".to_string(),
                    expected: "edge inserted in this function".to_string(),
                    received: format!("{:?}", edge_id),
                })?;
            (e.start_vertex, e.end_vertex)
        };
        let (snapped_sv, snapped_ev) = if reusing {
            // Reused shared edge: keep the first face's snapped endpoints.
            (orig_sv, orig_ev)
        } else {
            let sv = snap_vertex_to_boundary(orig_sv, model);
            let ev = snap_vertex_to_boundary(orig_ev, model);
            if sv != orig_sv || ev != orig_ev {
                if let Some(e) = model.edges.get_mut(edge_id) {
                    e.start_vertex = sv;
                    e.end_vertex = ev;
                }
            }
            (sv, ev)
        };

        // Skip cuts coincident with an existing boundary edge.
        //
        // Such a cut retraces an edge of the outer loop (typical for a
        // vertical seam where two prisms touch at a coincident corner)
        // and contributes no new topology. Leaving it in the graph as
        // a second directed edge between the same vertex pair confuses
        // the DCEL cycle walk: it then extracts zero loops, silently
        // dropping the face from the split-face stream.
        //
        // Guard: only filter when the face has BOTH endpoints of the
        // cut on its own boundary. Cuts whose endpoints sit elsewhere
        // (e.g. a coplanar-imprint cut from the OTHER operand whose
        // endpoints snapped onto coincident foreign vertices) are
        // unrelated geometry and must remain in the graph — filtering
        // them silently drops valid imprint cuts. For the disjoint
        // Union case (parallel-coplanar face planes far apart) the
        // cuts reference the foreign solid's boundary; neither
        // endpoint sits on `face_id`'s boundary, the filter is
        // bypassed, and the face survives `extract_regions` intact.
        let cut_pair = if snapped_sv == crate::primitives::vertex::INVALID_VERTEX_ID
            || snapped_ev == crate::primitives::vertex::INVALID_VERTEX_ID
            || snapped_sv == snapped_ev
        {
            None
        } else if snapped_sv < snapped_ev {
            Some((snapped_sv, snapped_ev))
        } else {
            Some((snapped_ev, snapped_sv))
        };
        let boundary_vid_set: HashSet<VertexId> =
            boundary_vertices.iter().map(|&(vid, _)| vid).collect();
        let both_endpoints_on_boundary = cut_pair
            .as_ref()
            .map(|&(a, b)| boundary_vid_set.contains(&a) && boundary_vid_set.contains(&b))
            .unwrap_or(false);
        let coincides_with_boundary = both_endpoints_on_boundary
            && cut_pair
                .as_ref()
                .map(|p| boundary_pairs.contains(p))
                .unwrap_or(false);

        // Void-cut detection (#27): if every interior sample of this cut
        // projects strictly inside one pre-existing hole polygon, the cut
        // bounds void rather than material — skip it (see the filter set up
        // before the loop). A cut that crosses the hole boundary has samples
        // outside the hole and is retained; a cut retracing the hole
        // boundary is already caught by the boundary-coincidence guard.
        let lies_in_preexisting_hole = match (&preexisting_hole_filter, model.curves.get(curve_id))
        {
            (Some((h_origin, h_e1, h_e2, hole_polys)), Some(curve)) => {
                const SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
                hole_polys.iter().any(|poly| {
                    SAMPLES.iter().all(|&t| match curve.evaluate(t) {
                        Ok(cp) => {
                            let p = cp.position;
                            let d =
                                Vector3::new(p.x - h_origin.x, p.y - h_origin.y, p.z - h_origin.z);
                            point_in_polygon_2d(d.dot(h_e1), d.dot(h_e2), poly)
                        }
                        Err(_) => false,
                    })
                })
            }
            _ => false,
        };

        if pipeline_trace_enabled() {
            if let Some(e) = model.edges.get(edge_id) {
                eprintln!(
                    "[bool]     cut edge={:?} sv={:?} ev={:?} (orig sv={:?} ev={:?}) coincides_with_boundary={} in_hole={}",
                    edge_id, e.start_vertex, e.end_vertex, orig_sv, orig_ev, coincides_with_boundary, lies_in_preexisting_hole
                );
            }
        }
        if coincides_with_boundary {
            continue;
        }
        if lies_in_preexisting_hole {
            if pipeline_trace_enabled() {
                eprintln!(
                    "[bool]     cut edge={:?} curve={:?} lies entirely inside a pre-existing hole — skipping void-cut (#27)",
                    edge_id, curve_id
                );
            }
            continue;
        }
        graph.add_edge(edge_id, EdgeType::Splitting);
        active_cut_count += 1;
    }

    // Short-circuit: every cut was filtered as boundary-coincident.
    // The face has no interior splits — return it as-is with the
    // unsplit boundary loop.
    if active_cut_count == 0 {
        let original_face = face_id;
        let surface = {
            let face = model
                .faces
                .get(face_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "face_id".to_string(),
                    expected: "valid face ID".to_string(),
                    received: format!("{:?}", face_id),
                })?;
            face.surface_id
        };
        // Return the face unsplit, but keep OUTER and INNER loops SEPARATE.
        // `boundary_edges` (from get_face_boundary_edges above) flattens
        // outer + inner into a single bag; reusing it here would place a
        // face-with-hole's inner-loop edges into BOTH `boundary_edges` and
        // `inner_loops`, yielding a self-contradictory face — the hole ring
        // counted as outer boundary AND as a hole, which reconstructs to a
        // non-manifold solid (the hole ring is shared by 3 faces). This
        // path fires for a composite operand's annular cap that receives
        // only void-cuts (every cut skipped → active_cut_count == 0; see
        // the void-cut filter and the boundary-coincidence guard above).
        // Identical flatten bug to the one already fixed in
        // `add_non_intersecting_faces`.
        let (outer_only, inner_loops_original) = get_face_outer_and_inner_loops(model, face_id)?;
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]     split_face_by_curves: face={:?} all cuts coincident-or-void — returning unsplit face (outer={} edges, holes={})",
                face_id,
                outer_only.len(),
                inner_loops_original.len()
            );
        }
        return Ok(vec![SplitFace {
            was_split: true,
            original_face,
            surface,
            boundary_edges: outer_only,
            classification: FaceClassification::Outside,
            from_solid: origin_solid,
            inner_loops: inner_loops_original,
            interior_point: None,
        }]);
    }

    // T-junction pre-split: when a cut endpoint snapped to a boundary
    // corner (so cut and boundary edge share one vertex) and the cut's
    // OTHER endpoint sits on the interior of a different boundary
    // edge, `compute_edge_intersections` cannot detect the T-junction
    // — its pair iterator skips edge pairs that share any vertex
    // (boolean.rs:5469-5474). The DCEL then leaves the cut endpoint
    // dangling on the unsplit boundary edge, `extract_regions` walks
    // the original boundary loop as a single region, and the cut
    // contributes no split. Symptom: overlapping-box Union returns
    // V ≈ 4/3 instead of 3/2 because the bottom and top caps each
    // drop two of three expected fragments.
    //
    // Fix: explicitly project every cut endpoint not on the boundary
    // vertex set onto every boundary edge's curve and split the
    // boundary at the projection when it falls strictly inside the
    // edge's parametric range.
    presplit_boundary_t_junctions(&mut graph, model, &options.common.tolerance)?;

    // After T-junction splits, a cut that was partially collinear
    // with a boundary edge (one endpoint at a corner, the other on
    // the edge's interior) now retraces one of the new sub-edges
    // and forms a duplicate directed edge between the same vertex
    // pair. The DCEL cycle walk extracts zero loops in that case
    // and silently drops the face. The original
    // `coincides_with_boundary` filter at the top of this function
    // ran before the pre-split and couldn't see the new sub-edge.
    drop_cuts_coincident_with_boundary(&mut graph, model, &options.common.tolerance);

    // #35 Slice-1 Defect C/D: pre-split the two saddle ellipses at their
    // mutual crossings `center ± r·n̂` into four shared-vertex arcs BEFORE
    // the generic closed-loop pass. This claims the ellipse cut edges (which
    // otherwise arrive as a mis-parameterised single arc — the whole ellipse
    // is a periodic curve `create_edge_from_curve` cannot represent with its
    // `[0,1]` range) and rebuilds them as full-ellipse arcs sharing one
    // `VertexId` per crossing across both operand walls, reusing one canonical
    // arc `EdgeId` per `(curve_id, arc_index)`. Inert (early Ok) for every
    // non-saddle boolean — `curve_crossings` is empty there.
    presplit_saddle_ellipse_crossings(
        &mut graph,
        model,
        curve_crossings,
        saddle_arc_edges,
        &options.common.tolerance,
    )?;

    // #35 Slice-2: pre-split the unequal-radius quartic ovals at their four
    // producer-supplied quarter points into shared-vertex arcs, reusing the
    // same `(curve_id, arc_index)` → EdgeId registry (disjoint curve_ids).
    // Inert for every non-quartic boolean.
    presplit_cyl_cyl_quartic_loops(
        &mut graph,
        model,
        curve_crossings,
        saddle_arc_edges,
        &options.common.tolerance,
    )?;

    // Pre-split closed self-loop edges (full circles, periodic curves)
    // before crossing detection. The DCEL planar arrangement filters
    // edges where start_vertex == end_vertex, and `compute_edge_intersections`
    // skips edge pairs that share a vertex — both rules silently drop
    // closed-curve imprints unless we first introduce a synthetic
    // midpoint vertex on every self-loop. See `presplit_closed_loop_edges`
    // for the full rationale.
    presplit_closed_loop_edges(&mut graph, model, &options.common.tolerance)?;

    // Find intersections between all edges and split edges at intersection points
    compute_edge_intersections(&mut graph, model, &options.common.tolerance)?;

    // Re-resolve vertices after edge splitting to ensure consistency
    graph.resolve_vertices(model);

    // Closed-surface pre-pass (#88 r=1.2): materialise CUT×CUT circle
    // crossings as shared vertices before the sphere region builders run.
    // A cut circle that weaves through its host face's boundary (4+
    // crossings) arrives UNCLIPPED (split only at `presplit_closed_loop_
    // edges`' arbitrary thirds), so its crossings with the OTHER cut
    // circles are never edge endpoints — the sphere splitter then sees no
    // mutually-intersecting circles and mis-routes to the disjoint-cap
    // builder. Conquered configurations already carry their crossings as
    // arc ENDPOINTS (face-clipped cuts), where this pass is a no-op (it
    // only splits at STRICTLY INTERIOR crossings).
    if boundary_edges.is_empty()
        && model
            .surfaces
            .get(surface_id)
            .map(|s| {
                s.as_any()
                    .downcast_ref::<crate::primitives::surface::Sphere>()
                    .is_some()
            })
            .unwrap_or(false)
    {
        presplit_sphere_cut_crossings(&mut graph, model, &options.common.tolerance)?;
    }

    // Closed-surface (sphere) curved-Boolean fast path: a sphere cut by
    // coplanar circles is partitioned into caps + a central multi-hole region
    // directly (the DCEL walker drops iso-parametric cut circles — zero (u, v)
    // area — and cannot assemble the no-outer-boundary central face).
    if let Some(sphere_faces) = split_sphere_face_by_circles(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        boundary_edges.is_empty(),
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   sphere closed-surface split: face={face_id:?} → {} fragments",
                sphere_faces.len()
            );
        }
        return Ok(sphere_faces);
    }

    // Sphere cut by general-position cylinder×sphere QSIC loop(s) — bool7
    // residual: lens+complement (bite) or caps+barrel (pierce). Inert (None)
    // for every non-QSIC sphere cut.
    if let Some(sphere_faces) = split_sphere_face_by_qsic_ovals(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        boundary_edges.is_empty(),
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   sphere qsic split: face={face_id:?} → {} fragments",
                sphere_faces.len()
            );
        }
        return Ok(sphere_faces);
    }

    // Cone lateral cut by axis-perpendicular circles → axial bands (same DCEL
    // degeneracy as the sphere; bands are 1-D ordered, no multi-hole).
    if let Some(cone_faces) =
        split_cone_face_by_circles(model, surface_id, face_id, origin_solid, &graph)
    {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cone band split: face={face_id:?} → {} fragments",
                cone_faces.len()
            );
        }
        return Ok(cone_faces);
    }

    // Cone lateral RADIAL cut: ≥3 full-height generators (the two plane
    // generators of a radial cut + the cone's u-seam) split the lateral into
    // angular θ-sectors. The generic DCEL can't partition the periodic cone
    // u-domain → it dropped the inside angular strip (BOOL #1). Same handling
    // as the cylinder sector split; returns None for circle-cut cones.
    if let Some(cone_faces) =
        split_cone_face_by_sectors(model, surface_id, face_id, origin_solid, &graph)
    {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cone sector split: face={face_id:?} → {} fragments",
                cone_faces.len()
            );
        }
        return Ok(cone_faces);
    }

    // Cylinder lateral cut by an off-axis "window" loop (cap arcs + vertical
    // wall lines that don't span the full sweep) → explicit window + complement
    // fragments. The DCEL drops the seam-wrapping complement, orphaning the
    // caps; this keeps the end bands welded to them. Inert for the axial poke
    // (full-ring cuts have no vertical wall line → returns None → DCEL).
    if let Some(cyl_faces) = split_cylinder_lateral_by_window(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        &boundary_edges,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cylinder window split: face={face_id:?} → {} fragments",
                cyl_faces.len()
            );
        }
        return Ok(cyl_faces);
    }

    // Cylinder lateral RADIAL poke: ≥3 full-height generators (box side walls
    // poking the cylinder side) split the lateral into angular θ-sectors. The
    // window handler above only covers a single off-axis window; the DCEL can't
    // partition the periodic lateral. Walk the (already complete) arrangement
    // into sectors. Returns None for any other shape → DCEL.
    if let Some(cyl_faces) =
        split_cylinder_lateral_by_sectors(model, surface_id, face_id, origin_solid, &graph)
    {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cylinder sector split: face={face_id:?} → {} fragments",
                cyl_faces.len()
            );
        }
        return Ok(cyl_faces);
    }

    // #35 Slice-1 Defect A — cylinder lateral carrying the two closed saddle
    // ELLIPSE loops of an equal-radius perpendicular bicylinder. The window and
    // sector handlers both returned None (no vertical wall line / no full-height
    // generators) and the DCEL cannot partition the seam-wrapping periodic
    // lateral. Emit the two lens lobes + the complement (lobes as holes), each
    // with a verified (θ,z)-chart interior point. Returns None for any
    // non-saddle cylinder cut → DCEL.
    if let Some(cyl_faces) = split_cylinder_lateral_by_saddle(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        &boundary_edges,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cylinder saddle split: face={face_id:?} → {} fragments",
                cyl_faces.len()
            );
        }
        return Ok(cyl_faces);
    }

    // #35 Slice-2 — cylinder lateral carrying the closed quartic ovals of an
    // UNEQUAL-radius cross-bore. Carrier/tool wall first (ovals ENCIRCLE the
    // axis → axial bands), then the pierced bore wall (ovals are local
    // WINDOWS → holes + main body). Both are inert (None) for every
    // non-quartic cut → DCEL.
    if let Some(cyl_faces) = split_cylinder_lateral_by_quartic_rings(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        &boundary_edges,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cylinder quartic-ring split: face={face_id:?} → {} fragments",
                cyl_faces.len()
            );
        }
        return Ok(cyl_faces);
    }
    if let Some(cyl_faces) = split_cylinder_lateral_by_interior_ovals(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        &boundary_edges,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   cylinder interior-oval split: face={face_id:?} → {} fragments",
                cyl_faces.len()
            );
        }
        return Ok(cyl_faces);
    }

    // Torus cut by axis-PERPENDICULAR planes: every cut is a latitude circle
    // of the tube → seamless bands between consecutive circles round the
    // tube. Must run before the oval splitter, which takes any cut curve.
    if let Some(torus_faces) = split_torus_face_by_latitude_circles(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        curves,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   torus latitude split: face={face_id:?} → {} fragments",
                torus_faces.len()
            );
        }
        return Ok(torus_faces);
    }

    // Torus rim-poke: torus cut by closed ovals near its outer equator →
    // explicit bumps + main body (commutator boundary, ovals as holes).
    if let Some(torus_faces) = split_torus_face_by_ovals(
        model,
        surface_id,
        face_id,
        origin_solid,
        &graph,
        &boundary_edges,
    ) {
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]   torus oval split: face={face_id:?} → {} fragments",
                torus_faces.len()
            );
        }
        return Ok(torus_faces);
    }

    // Clip cut arcs to the face boundary (planar faces only).
    //
    // A CLOSED cut curve (e.g. a sphere–plane section circle) that crosses this
    // face's boundary is split at the crossings by `compute_edge_intersections`,
    // leaving arcs that run OUTSIDE the face. Those spurious arcs spawn extra
    // DCEL regions whose centroid interior point lands outside the face, so the
    // downstream classification flickers Inside/Outside and the Boolean
    // over-includes (the sphere corner-poke ∩ + non-determinism). Drop every
    // Splitting edge whose midpoint lies outside the face's (unmodified-until-
    // reconstruction) outer boundary. A legitimately-imprinted cut always lies
    // inside the face, so only the out-of-face arcs are removed.
    if model
        .surfaces
        .get(surface_id)
        .map(|s| {
            matches!(
                s.surface_type(),
                crate::primitives::surface::SurfaceType::Plane
            )
        })
        .unwrap_or(false)
    {
        let mut to_drop: Vec<EdgeId> = Vec::new();
        for (&eid, ge) in graph.edges.iter() {
            if ge.edge_type != EdgeType::Splitting {
                continue;
            }
            let Some(edge) = model.edges.get(eid) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let t_mid = 0.5 * (edge.param_range.start + edge.param_range.end);
            let Ok(mp) = curve.evaluate(t_mid) else {
                continue;
            };
            if let Ok(false) =
                is_point_in_face(model, face_id, &mp.position, &options.common.tolerance)
            {
                if pipeline_trace_enabled() {
                    eprintln!(
                        "[bool]       clip-to-face: cut edge {eid} (v{}→v{}, range {:?}) \
                         midpoint ({:.4},{:.4},{:.4}) is off face {face_id:?}",
                        edge.start_vertex,
                        edge.end_vertex,
                        edge.param_range,
                        mp.position.x,
                        mp.position.y,
                        mp.position.z
                    );
                }
                to_drop.push(eid);
                continue;
            }
            // #46 hole-side clip: `is_point_in_face` tests only the OUTER
            // loop, so a cut sub-arc lying inside a PRE-EXISTING hole of this
            // face survives the outer clip even though the hole is not face
            // material. The straddling bore rim is the canonical case: the
            // z=10 rim circle crosses the plate-top annulus's r15 hole, and
            // (post `compute_edge_intersections`) its in-hole sub-arcs bound
            // NOTHING on this face — left in the graph they walk overlapping
            // cells: a phantom fragment wholly inside the hole plus inner
            // loops triple-sharing the in-hole edges (the f7 nm=248 class).
            // Drop a sub-arc when EVERY interior sample projects strictly
            // inside one hole polygon — the same 5-sample all-inside criterion
            // as the #27 whole-curve void-cut filter, applied at ARC level now
            // that the crossings have been materialised as edge endpoints. A
            // sub-arc that still straddles the rim keeps samples outside and
            // is retained. The hole polygons are the face's ORIGINAL
            // (pre-split) inner loops, densified arc-following
            // (`planar_face_hole_polygons`), so the criterion is geometrically
            // faithful for arc-bounded holes.
            if let Some((h_origin, h_e1, h_e2, hole_polys)) = &preexisting_hole_filter {
                const SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                let in_hole = hole_polys.iter().any(|poly| {
                    SAMPLES
                        .iter()
                        .all(|&s| match curve.evaluate(a + (b - a) * s) {
                            Ok(cp) => {
                                let p = cp.position;
                                let d = Vector3::new(
                                    p.x - h_origin.x,
                                    p.y - h_origin.y,
                                    p.z - h_origin.z,
                                );
                                point_in_polygon_2d(d.dot(h_e1), d.dot(h_e2), poly)
                            }
                            Err(_) => false,
                        })
                });
                if in_hole {
                    to_drop.push(eid);
                }
            }
        }
        if pipeline_trace_enabled() && !to_drop.is_empty() {
            eprintln!(
                "[bool]     clip-to-face: dropped {} out-of-face cut arcs on face={face_id:?}",
                to_drop.len()
            );
        }
        for eid in to_drop {
            graph.edges.remove(&eid);
            for node in graph.nodes.values_mut() {
                node.incident_edges.remove(&eid);
            }
        }
    }

    // Build face loops via DCEL planar arrangement.
    //
    // Scoped borrow: `build_arrangement` needs `&BRepModel` and
    // `extract_regions` needs `&dyn Surface`. We borrow the surface for
    // exactly as long as `extract_regions` runs, so that `model` is free
    // for the split-face creation loop below.
    let arrangement = super::face_arrangement::build_arrangement(&graph, model, surface_id)?;
    let mut loops = {
        let surface =
            model
                .surfaces
                .get(surface_id)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "surface_id".to_string(),
                    expected: "valid surface ID".to_string(),
                    received: format!("{surface_id:?}"),
                })?;
        super::face_arrangement::extract_regions(&arrangement, model, surface)
    };
    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]     post-arrangement face={:?} loops_extracted={}",
            face_id,
            loops.len()
        );
        for (i, lp) in loops.iter().enumerate() {
            let eids: Vec<EdgeId> = lp.iter().map(|(e, _)| *e).collect();
            eprintln!("[bool]       loop[{}] edges={:?}", i, eids);
        }
    }
    // An apex cone's tip CAP — the region inside a cut loop that winds round
    // the apex — is not a closed polygon in the cone's (θ, v) chart, so the
    // arrangement never walks it. Recover it from the cut edges only one
    // walked region uses, and give it an interior point on the cone.
    let apex_cap = recover_cone_apex_cap(&loops, model, surface_id, face_id, &graph);
    if let Some((cap, _)) = &apex_cap {
        if pipeline_trace_enabled() {
            let eids: Vec<EdgeId> = cap.iter().map(|(e, _)| *e).collect();
            eprintln!("[bool]       recovered cone apex cap loop edges={eids:?}");
        }
        loops.push(cap.clone());
    }

    // Post-arrangement 0-loop fallback (#44 coincident-weld floor).
    //
    // The pre-arrangement `active_cut_count == 0` short-circuit (above) preserves
    // a face whose EVERY cut was filtered as boundary-coincident or void. But a
    // cut can SURVIVE that filter (so `active_cut_count > 0`) and the planar
    // arrangement still walk NO region: when a coincident cap was already split by
    // a prior union and is re-imprinted by a coincident-contained operand, the
    // re-imprint cuts retrace the cap's own boundary / hole ring as duplicate
    // directed edges whose endpoints did not unify with the boundary vertex ids
    // (so `coincides_with_boundary` never fired), and `extract_regions` walks 0
    // cycles. Left unhandled, the split-face creation loop below iterates an EMPTY
    // `loops` and emits ZERO fragments, so the face is SILENTLY DROPPED — the +X
    // cap of a repeated coincident-contained union vanishes and the shell opens
    // (#44, `harness::brep_integrity::union_repeated_contained_box_*`).
    //
    // The face carried a real boundary and real (non-void) cuts, but the cuts
    // added no genuine new topology — they retraced the existing boundary — so the
    // correct result is the face UNCHANGED. Preserve it UNSPLIT so it participates
    // in classification as-is, exactly like the pre-arrangement short-circuit. This
    // is purely topological: no loop orientation is touched, outer and inner loops
    // are kept SEPARATE via `get_face_outer_and_inner_loops` (never flattened into
    // one self-contradictory bag), and it fires ONLY on the genuine
    // 0-loops-with-active-cuts case — a face the arrangement splits into >= 1
    // region never reaches here, so a legitimately consumed / fully-covered face is
    // never resurrected. Analytic curved faces return via their dedicated splitters
    // earlier and never reach this planar path (the closed-surface floor is
    // untouched).
    if loops.is_empty() {
        let (outer_only, inner_loops_original) = get_face_outer_and_inner_loops(model, face_id)?;
        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]     split_face_by_curves: face={:?} arrangement walked 0 loops with {} active cut(s) — preserving face unsplit (#44)",
                face_id, active_cut_count
            );
        }
        return Ok(vec![SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: outer_only,
            classification: FaceClassification::Outside,
            from_solid: origin_solid,
            inner_loops: inner_loops_original,
            interior_point: None,
        }]);
    }

    // Pre-existing-hole absorption. When the input face already has
    // inner_loops (e.g. holes from a previous boolean cut), the DCEL
    // arrangement re-emits each hole's boundary as a separate CCW
    // cycle whose interior point lies inside the hole. Left as-is,
    // each such cycle becomes a phantom `Outside` SplitFace that:
    //
    //   * is selected by `select_faces_for_operation` (Outside is the
    //     "keep" verdict for Difference on the A solid),
    //   * shares edges only with the cut-1 walls (via the hole
    //     boundary), so `group_faces_by_adjacency` groups it with
    //     the cut-1 walls into a SECOND connected component,
    //   * forces `reconstruct_topology` to emit a second shell that
    //     `Solid::add_inner_shell` files as an inner shell — the
    //     outer-shell face count drops by exactly that many phantoms
    //     plus the corresponding cut-1 walls.
    //
    // The fix routes hole cycles back to the outer cycle that
    // contains them as `inner_loops` on the resulting SplitFace,
    // mirroring the runtime hole-attachment that
    // `merge_same_origin_fragments` already does for newly-created
    // Inside fragments under Difference.
    let (loops, mut attached_holes) =
        partition_outer_and_pre_existing_hole_cycles(loops, model, surface_id, face_id);

    // NEW-island-loop attachment (task #17 blind pocket). A closed cut loop
    // imprinted ENTIRELY in the interior of a freeform face — a blind pocket
    // whose opening does not reach the face's outer boundary — splits the face
    // into an outer cycle (the body, walked WITHOUT the island because nothing
    // bridges them) and the island patch cycle. The body fragment must carry
    // the island as an INNER loop (a hole); otherwise the body returns
    // simply-connected and the pocket walls detach into their own shell (the
    // w01 two-component failure). Unlike the pre-existing-hole pass above, the
    // island also stays in `loops` as its own fragment: classification keeps
    // it for Intersection / drops it for Difference, and because it is dropped
    // its rim edges end up shared by exactly the body's inner loop and the
    // cutter wall (manifold). Gated to non-analytic faces so the analytic
    // splitters (cylinder/sphere/cone window+sector paths) are untouched.
    attach_interior_island_loops(
        &loops,
        &mut attached_holes,
        model,
        surface_id,
        face_id,
        &graph,
    );
    // The PLANAR counterpart, which also nests islands inside islands (a
    // plane through a torus cuts two concentric circles: the annulus between
    // them is the large disk with the small one as its hole). A fragment that
    // gains a hole here drops its precomputed interior point so the hole-aware
    // `face_with_hole_interior_point` picks one in its material.
    let gained_planar_holes = attach_nested_planar_island_loops(
        &loops,
        &mut attached_holes,
        model,
        surface_id,
        face_id,
        &graph,
    );

    // Detect cycle nesting and compute corrected interior points for any
    // "annular" faces whose naive centroid would land inside an enclosed
    // sibling cycle. For simply-connected faces (no nested siblings) the
    // pre-computed point is left as None and the caller falls back to the
    // boundary-midpoint centroid.
    let mut interior_points = compute_split_face_interior_points(&loops, model, surface_id);
    if let Some((cap, point)) = &apex_cap {
        if let Some(i) = loops.iter().position(|l| l == cap) {
            if let Some(slot) = interior_points.get_mut(i) {
                *slot = Some(*point);
            }
        }
    }

    // Void-fragment drop (#35 overlapping-loop superset). When a coplanar
    // imprint outline from the OTHER operand CROSSES a pre-existing inner loop
    // (a bore hole from a prior boolean) on this planar face, the DCEL
    // arrangement walks the slice of the hole's VOID that the imprint bounds
    // into its own region. Example (plate-with-bore ∪ corner-pad): the pad
    // footprint edges enter the Ø8 bore at two points, so the bit of the bore
    // disc between those crossings is extracted as a fragment whose interior
    // point lies INSIDE the hole. That fragment bounds void, not material — yet
    // it classifies `Outside` (it is genuinely outside the pad solid) and is
    // kept, re-using the bore-rim arcs a THIRD time (the kept main cap loop and
    // the bore wall already use them) → 8 edges shared by 3 faces → euler=-4,
    // non-manifold.
    //
    // The existing `lies_in_preexisting_hole` cut-level filter (#27) only drops
    // a cut whose every sample lies in a hole; a cut that CROSSES the hole rim
    // has samples on both sides and is correctly retained — so the void slice it
    // bounds must be removed here at the FRAGMENT level instead. This is the
    // planar-arrangement analogue of that filter: drop any surviving fragment
    // whose representative interior point lies strictly inside one of the source
    // face's pre-existing holes. A pristine hole cycle was already routed into
    // `attached_holes` by `partition_outer_and_pre_existing_hole_cycles`, so it
    // never reaches here; only the crossed-hole void slivers do.
    //
    // Scoped to planar faces with pre-existing inner loops. Curved analytic
    // faces (sphere/cone/cylinder/torus) return early via their dedicated
    // splitters above and never reach this code, so the closed-surface guard is
    // preserved — no periodic face is ever coalesced or dropped by this pass.
    let void_fragment = void_fragments_in_preexisting_holes(&loops, model, face_id);

    // Create split faces from loops
    let mut split_faces = Vec::new();
    for (idx, loop_edges) in loops.into_iter().enumerate() {
        if void_fragment.get(idx).copied().unwrap_or(false) {
            if pipeline_trace_enabled() {
                eprintln!(
                    "[bool]     dropping void fragment idx={idx} on face={face_id:?} (lies inside a pre-existing hole)"
                );
            }
            continue;
        }
        let mut split_face = create_split_face(surface_id, loop_edges, face_id, origin_solid)?;
        split_face.interior_point = if gained_planar_holes.get(idx).copied().unwrap_or(false) {
            None
        } else {
            interior_points.get(idx).copied().flatten()
        };
        if let Some(holes) = attached_holes.get(idx) {
            split_face.inner_loops.extend(holes.iter().cloned());
        }
        drop_nested_inner_loops(model, &mut split_face);
        split_faces.push(split_face);
    }

    Ok(split_faces)
}

/// Densified (arc-following) PRE-EXISTING-HOLE polygons of a PLANAR face,
/// projected into the face plane's tangent frame.
///
/// Shared foundation of the three void filters (pair-level curve filter,
/// #27 cut-level filter, #35 fragment-level filter): each edge of every
/// pre-existing inner loop is sampled at several interior parameters in walk
/// order — not just the shared endpoints — so an arc-bounded hole (e.g. a
/// circular bore rim split into 3 arcs) is followed faithfully instead of
/// being reduced to its inscribed chord polygon. The chord polygon of a
/// 3-arc circle is the inscribed triangle whose incircle is HALF the hole
/// radius, so containment against it wrongly reports an in-hole curve as
/// crossing material (the D-2 overlapping-boss phantom split plane).
///
/// Returns `(origin, e1, e2, polygons)` — the projection frame plus one 2D
/// polygon per hole — or `None` when the face is not planar, carries no
/// pre-existing inner loops, or any topology/geometry lookup fails, so every
/// caller falls back safely to "no filter".
// NOTE (review D-2 finding 1): the per-edge sampling loop (k in 0..SAMPLES)
// intentionally skips each edge's terminal parameter — consecutive edges
// share it — but the hole's LAST edge therefore contributes no terminal
// vertex (24 pts for a 3-arc rim, not 25). Functionally safe at SAMPLES=8;
// fold into the banked adaptive-densifier ticket if tightened.
pub(super) fn planar_face_hole_polygons(
    model: &BRepModel,
    face_id: FaceId,
) -> Option<(Point3, Vector3, Vector3, Vec<Vec<(f64, f64)>>)> {
    let face = model.faces.get(face_id)?;
    let surface = model.surfaces.get(face.surface_id)?;
    if !matches!(
        surface.surface_type(),
        crate::primitives::surface::SurfaceType::Plane
    ) {
        return None;
    }
    // Edge lists WITH walk orientations. Sampling every edge forward-param
    // regardless of its loop orientation scrambles a multi-arc hole rim into a
    // self-crossing polygon (the walk jumps across the hole between arcs), and
    // even-odd containment then misreports interior sub-regions as OUTSIDE —
    // e.g. the r15 rim stored as three all-reversed arcs [34, 33, 32] tests
    // (0, −4.55) with TWO crossings (one genuine arc + one jump chord), so the
    // origin-hole void filter never fires and the straddling-rim phantom face
    // survives (f7 offset 14). This is the exact orientation pitfall
    // `clip_circle_to_planar_face` documents. Walk each edge in loop order.
    let inner_edge_lists: Vec<Vec<(EdgeId, bool)>> = face
        .inner_loops
        .iter()
        .filter_map(|&lid| {
            model.loops.get(lid).map(|l| {
                l.edges
                    .iter()
                    .enumerate()
                    .map(|(i, &eid)| (eid, l.orientations.get(i).copied().unwrap_or(true)))
                    .collect()
            })
        })
        .collect();
    if inner_edge_lists.is_empty() {
        return None;
    }

    // Tangent frame at the hole-vertex centroid (planar → the frame is
    // constant over the face, so the anchor is immaterial; same construction
    // as `partition_outer_and_pre_existing_hole_cycles`).
    let inner_verts_3d: Vec<Vec<Point3>> = inner_edge_lists
        .iter()
        .map(|edges| {
            let eids: Vec<EdgeId> = edges.iter().map(|&(e, _)| e).collect();
            extract_cycle_vertices_3d(&eids, model)
        })
        .collect();
    let (mut sx, mut sy, mut sz, mut cnt) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    for v in inner_verts_3d.iter().flatten() {
        sx += v.x;
        sy += v.y;
        sz += v.z;
        cnt += 1;
    }
    if cnt == 0 {
        return None;
    }
    let anchor = Point3::new(sx / cnt as f64, sy / cnt as f64, sz / cnt as f64);
    let (u0, v0) = surface.closest_point(&anchor, Tolerance::default()).ok()?;
    let sp = surface.evaluate_full(u0, v0).ok()?;
    let e1 = sp.du.normalize().ok()?;
    let dv_perp = sp.dv - e1 * sp.dv.dot(&e1);
    let e2 = dv_perp.normalize().ok()?;
    let origin = sp.position;

    // Densified (arc-following) hole polygons, each edge swept in its LOOP
    // orientation so consecutive samples trace the rim continuously.
    const SAMPLES: usize = 8;
    let hole_polys: Vec<Vec<(f64, f64)>> = inner_edge_lists
        .iter()
        .map(|edges| {
            let mut poly: Vec<(f64, f64)> = Vec::with_capacity(edges.len() * SAMPLES);
            for &(eid, fwd) in edges {
                let Some(edge) = model.edges.get(eid) else {
                    continue;
                };
                let Some(curve) = model.curves.get(edge.curve_id) else {
                    continue;
                };
                let (a, b) = (edge.param_range.start, edge.param_range.end);
                for k in 0..SAMPLES {
                    let f = k as f64 / SAMPLES as f64;
                    let t = if fwd {
                        a + (b - a) * f
                    } else {
                        b - (b - a) * f
                    };
                    if let Ok(p) = curve.point_at(t) {
                        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
                        poly.push((d.dot(&e1), d.dot(&e2)));
                    }
                }
            }
            poly
        })
        .filter(|poly| poly.len() >= 3)
        .collect();
    if hole_polys.is_empty() {
        return None;
    }
    Some((origin, e1, e2, hole_polys))
}

/// Create split face from edges. `origin_solid` is stamped directly on the
/// result; classification fills in `classification` later. Each
/// `(edge_id, forward)` pair carries the per-edge orientation derived
/// from the DCEL cycle walk that produced this face.
fn create_split_face(
    surface_id: SurfaceId,
    edges: Vec<(EdgeId, bool)>,
    original_face: FaceId,
    origin_solid: SolidId,
) -> OperationResult<SplitFace> {
    Ok(SplitFace {
        was_split: true,
        original_face,
        surface: surface_id,
        boundary_edges: edges,
        classification: FaceClassification::OnBoundary,
        from_solid: origin_solid,
        interior_point: None,
        inner_loops: Vec::new(),
    })
}
