use super::*;

/// Compute intersections between edges in the intersection graph.
///
/// For each pair of edges (boundary vs splitting, or splitting vs splitting),
/// find intersection points using 3D closest-point computation on curves.
/// Real vertices are created in the model at intersection points, and edges
/// are split into sub-edges so that loop tracing has proper vertex connectivity.
pub(in crate::operations) fn compute_edge_intersections(
    graph: &mut IntersectionGraph,
    model: &mut BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<()> {
    // Resolve vertex references from model for existing edges
    graph.resolve_vertices(model);

    // Collect edge IDs to iterate (avoid borrow issues). SORTED so the
    // intersection vertices and split sub-edges are created in a deterministic
    // order: `graph.edges` is a HashMap whose iteration order is seeded per
    // process, and downstream edge ids flow into heal/canonicalise/weld, where
    // an order difference can flip a fragile weld (the sphere corner-poke ∪
    // occasionally detaching the box corners across runs).
    let mut edge_ids: Vec<EdgeId> = graph.edges.keys().copied().collect();
    edge_ids.sort_unstable();

    // Find intersections between all edge pairs that share no vertex.
    // The trailing `f64` is the geometric residual from
    // `find_curve_curve_closest_point` — used to stamp the new
    // intersection vertex with a representative tolerance (Parasolid
    // tolerant-modeling: vertex tolerance ≥ true geometric uncertainty).
    let mut new_intersections: Vec<(EdgeId, EdgeId, Point3, f64, f64, f64)> = Vec::new();

    for i in 0..edge_ids.len() {
        for j in (i + 1)..edge_ids.len() {
            let eid_a = edge_ids[i];
            let eid_b = edge_ids[j];

            let ge_a = &graph.edges[&eid_a];
            let ge_b = &graph.edges[&eid_b];

            // Skip pairs that already share a vertex (topologically connected)
            if ge_a.start_vertex == ge_b.start_vertex
                || ge_a.start_vertex == ge_b.end_vertex
                || ge_a.end_vertex == ge_b.start_vertex
                || ge_a.end_vertex == ge_b.end_vertex
            {
                continue;
            }

            // Only compute boundary-splitting or splitting-splitting intersections
            if ge_a.edge_type == EdgeType::Boundary && ge_b.edge_type == EdgeType::Boundary {
                continue;
            }

            // Get curves from model
            let edge_a = match model.edges.get(eid_a) {
                Some(e) => e,
                None => continue,
            };
            let edge_b = match model.edges.get(eid_b) {
                Some(e) => e,
                None => continue,
            };

            let curve_a = match model.curves.get(edge_a.curve_id) {
                Some(c) => c,
                None => continue,
            };
            let curve_b = match model.curves.get(edge_b.curve_id) {
                Some(c) => c,
                None => continue,
            };

            // Multi-crossing curve-curve intersection. The closest-point
            // search returns only the global minimum, which silently drops
            // the second hit of a line bisecting a circle, the second
            // crossing of two arcs, etc. — leaving the boolean with a
            // half-imprinted face arrangement. `find_curve_curve_intersections`
            // returns every local minimum below tolerance, so the split-op
            // loop below produces one T-junction per crossing per edge.
            let hits = find_curve_curve_intersections(curve_a, curve_b, tolerance)?;
            for (t_a, t_b, dist) in hits {
                // Skip TANGENTIAL contacts. Where two curves touch but do not
                // cross, their tangents are parallel; such a point does not
                // separate the face into distinct cells, so splitting there only
                // manufactures a degenerate arrangement vertex (two edges sharing
                // one tangent line) that fractures the cell walk. The canonical
                // case is a cut circle whose radius exactly equals a host edge's
                // half-extent — tangent to all four box edges (#86): splitting at
                // the four touch points shatters the clean interior-loop
                // arrangement that a radius a hair smaller handles correctly,
                // leaving a non-watertight cap. Only TRANSVERSAL crossings, whose
                // unit tangents are non-parallel, genuinely subdivide a face.
                if let (Ok(ta), Ok(tb)) = (curve_a.tangent_at(t_a), curve_b.tangent_at(t_b)) {
                    let (na, nb) = (ta.magnitude(), tb.magnitude());
                    if na > 1e-12 && nb > 1e-12 {
                        // |sin θ| between the unit tangents. Below ~0.57° the
                        // contact is a tangency, not a crossing. The threshold is
                        // tight enough that even a shallow genuine crossing (a
                        // circle just past tangent, radius ≳ 1.0001× the edge
                        // half-extent) clears it and still splits.
                        let sin_theta = ta.cross(&tb).magnitude() / (na * nb);
                        if sin_theta < 1e-2 {
                            continue;
                        }
                    }
                }
                let point = curve_a.point_at(t_a)?;
                new_intersections.push((eid_a, eid_b, point, t_a, t_b, dist));
            }
        }
    }

    // Create real vertices and record intersections
    // Collect split operations to apply after annotation
    struct SplitOp {
        edge_id: EdgeId,
        parameter: f64,
        vertex_id: VertexId,
    }
    let mut split_ops: Vec<SplitOp> = Vec::new();

    // Parametric terminal epsilon: an intersection whose parameter on an edge
    // sits within this of 0 or 1 falls ON that edge's own start/end vertex.
    // This is a PARAMETRIC terminal test (literally "is this the curve's
    // endpoint"), distinct from the length-scaled proximity threshold the
    // split-application loop deliberately avoids.
    const TERMINAL_EPS: f64 = 1e-9;

    for (eid_a, eid_b, point, t_a, t_b, dist) in &new_intersections {
        // ONE-SIDED T-JUNCTION endpoint reuse (narrow, conservative).
        //
        // The general case mints ONE fresh vertex at the intersection point and
        // splits BOTH edges there. That is correct for an interior crossing, but
        // when EXACTLY ONE edge is hit at its own parametric terminal while the
        // OTHER is hit in its interior, the hit is a T-junction: the terminal
        // edge already OWNS a vertex at that point. Reuse that existing endpoint
        // vertex as the T-junction vertex (so the interior edge splits ONTO it)
        // and don't split the terminal edge (splitting at a terminal only
        // manufactures a zero-length sub-edge).
        //
        // Why this matters: `build_shared_corner_endpoints` may have retargeted
        // that terminal endpoint to a clustered shared corner sitting a fit-
        // residual (~1e-3) from the raw curve-evaluated point. Minting a fresh
        // vertex at the raw point strands the welded corner — the terminal edge
        // gets a degenerate [0,0]/[1,1] stub between corner and raw point, the
        // stub is later dropped, and the cut arc detaches from the operand
        // boundary (the w05 full-height-slot leak). Reusing the welded corner
        // makes the T-junction exact.
        //
        // Scope guard — applied ONLY for a ONE-SIDED T-junction (exactly one
        // edge terminal, the other interior) whose TERMINAL edge rides a
        // FREEFORM (NURBS/B-spline/ruled/...) carrier curve. This is the
        // surface–surface-intersection corefinement case: an SSI cut whose
        // terminal endpoint `build_shared_corner_endpoints` retargeted to a
        // clustered shared corner (a few ×1e-3 from the raw curve-evaluated
        // point). Reusing that welded corner as the T-junction vertex closes the
        // cut against the operand boundary; minting a fresh raw-point vertex
        // strands it (the w05 leak).
        //
        // The freeform gate is load-bearing: an ANALYTIC cut arc (a box-poke
        // circle/line) carries NO fit residual, its terminal IS its exact corner,
        // and reusing-vs-minting is a no-op geometrically — BUT suppressing the
        // analytic arc's terminal split corrupts the analytic arrangement (the
        // cylinder axial/horizontal-poke cells). So analytic terminals keep the
        // verbatim mint-and-split, leaving the analytic core (poke_matrix)
        // untouched, while only a freeform SSI terminal takes the reuse path.
        let edge_curve_is_freeform = |eid: EdgeId| -> bool {
            model
                .edges
                .get(eid)
                .and_then(|e| model.curves.get(e.curve_id))
                .map(|c| c.type_name() == "NURBS")
                .unwrap_or(false)
        };
        let terminal_vertex = |eid: EdgeId, t: f64| -> Option<VertexId> {
            if !edge_curve_is_freeform(eid) {
                return None;
            }
            let edge = model.edges.get(eid)?;
            let v = if t <= TERMINAL_EPS {
                edge.start_vertex
            } else if t >= 1.0 - TERMINAL_EPS {
                edge.end_vertex
            } else {
                return None;
            };
            if v == u32::MAX || v == crate::primitives::vertex::INVALID_VERTEX_ID {
                return None;
            }
            Some(v)
        };
        let a_terminal = terminal_vertex(*eid_a, *t_a);
        let b_terminal = terminal_vertex(*eid_b, *t_b);

        // Reuse the terminal endpoint vertex only for a one-sided T-junction;
        // otherwise mint a fresh vertex exactly as before. `dist` stamps the
        // minted vertex with the intersection's geometric residual.
        let (vid, skip_split_a, skip_split_b) = match (a_terminal, b_terminal) {
            (Some(va), None) => (va, true, false),
            (None, Some(vb)) => (vb, false, true),
            _ => (
                find_or_create_intersection_vertex(model, graph, *point, tolerance, *dist),
                false,
                false,
            ),
        };

        // Record split ops. A terminal edge in a one-sided T-junction is not
        // split (it already ends at `vid`); every other edge splits at its
        // parameter against `vid`.
        if !skip_split_a && graph.edges.contains_key(eid_a) {
            split_ops.push(SplitOp {
                edge_id: *eid_a,
                parameter: *t_a,
                vertex_id: vid,
            });
        }
        if !skip_split_b && graph.edges.contains_key(eid_b) {
            split_ops.push(SplitOp {
                edge_id: *eid_b,
                parameter: *t_b,
                vertex_id: vid,
            });
        }

        // Register vertex in node map
        let node = graph.nodes.entry(vid).or_insert_with(|| GraphNode {
            incident_edges: BTreeSet::new(),
        });
        node.incident_edges.insert(*eid_a);
        node.incident_edges.insert(*eid_b);
    }

    // Split edges at intersection points to create proper sub-edges.
    // Group split ops by edge, sort by parameter, and split each edge.
    let mut edge_splits: HashMap<EdgeId, Vec<(f64, VertexId)>> = HashMap::new();
    for op in &split_ops {
        edge_splits
            .entry(op.edge_id)
            .or_default()
            .push((op.parameter, op.vertex_id));
    }

    // Apply the edge splits in SORTED edge-id order. The loop body mints new
    // sub-edges via `model.edges.add`, so the iteration order is the order in
    // which fresh EdgeIds are assigned in the global store. A HashMap iteration
    // (seeded per process) therefore stamped the cut sub-edges with different
    // EdgeIds run-to-run; those ids are the BTreeMap keys the DCEL arrangement
    // walk and every downstream weld/canonicalise pass iterate in id order, so
    // the same input produced a different region partition each run (the
    // torus/rim-poke cell returned three different volumes). Sorting the split
    // application makes EdgeId assignment a pure function of topology. (#37)
    let mut ordered_splits: Vec<(EdgeId, Vec<(f64, VertexId)>)> = edge_splits.into_iter().collect();
    ordered_splits.sort_by_key(|(eid, _)| *eid);
    for (edge_id, mut splits) in ordered_splits {
        // Sort by parameter so we split from start to end
        splits.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        let edge_type = graph
            .edges
            .get(&edge_id)
            .map(|ge| ge.edge_type)
            .unwrap_or(EdgeType::Splitting);

        let original_edge = match model.edges.get(edge_id) {
            Some(e) => e.clone(),
            None => continue,
        };

        // Remove original edge from graph
        graph.edges.remove(&edge_id);
        // Remove from incident lists
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&edge_id);
        }

        // Create sub-edges by splitting at each parameter
        let mut remaining_edge = original_edge;

        for (param, split_vid) in &splits {
            // Adjust parameter relative to remaining edge's range
            let range_len = remaining_edge.param_range.end - remaining_edge.param_range.start;
            if range_len.abs() < 1e-15 {
                continue;
            }
            let local_t = (*param - remaining_edge.param_range.start) / range_len;
            // Parametric sanity: sampling-based search may drift fractionally
            // outside [0, 1] for endpoint-adjacent hits. Reject only true
            // out-of-range parameters here — DO NOT use a parametric proximity
            // threshold to decide endpoint coincidence; that scales with edge
            // length and silently swallows real T-junctions on long edges.
            if !(0.0..=1.0).contains(&local_t) {
                continue;
            }
            // Tolerant-modeling rule (Parasolid/ACIS imprint semantics):
            // merge the new split vertex with an existing endpoint iff its
            // 3D position lies inside the endpoint's tolerance sphere.
            // The radius is max(global_tol, split_vertex.tolerance,
            // endpoint_vertex.tolerance) — Parasolid PK_VERTEX semantics —
            // so a sliver sub-edge whose length is well above tolerance
            // still produces a real T-junction, while a vertex previously
            // stamped with a wider tolerance from an upstream sliver hit
            // continues to absorb it.
            let split_pos = match model.vertices.get_position(*split_vid) {
                Some(p) => p,
                None => continue,
            };
            let global_tol = tolerance.distance();
            let split_tol = model
                .vertices
                .get_tolerance(*split_vid)
                .unwrap_or(global_tol);
            let coincident = |vid: VertexId| -> bool {
                if vid == 0 || vid == u32::MAX {
                    return false;
                }
                let pos = match model.vertices.get_position(vid) {
                    Some(p) => p,
                    None => return false,
                };
                let v_tol = model.vertices.get_tolerance(vid).unwrap_or(global_tol);
                let merge_radius = global_tol.max(v_tol).max(split_tol);
                let dx = pos[0] - split_pos[0];
                let dy = pos[1] - split_pos[1];
                let dz = pos[2] - split_pos[2];
                dx * dx + dy * dy + dz * dz < merge_radius * merge_radius
            };
            if coincident(remaining_edge.start_vertex) || coincident(remaining_edge.end_vertex) {
                continue;
            }

            let (mut first_half, second_half) = remaining_edge.split_at(local_t);
            first_half.end_vertex = *split_vid;

            let first_id = model.edges.add(first_half);

            // Add first sub-edge to graph
            let first_ge = GraphEdge {
                edge_id: first_id,
                edge_type,
                start_vertex: model
                    .edges
                    .get(first_id)
                    .map(|e| e.start_vertex)
                    .unwrap_or(u32::MAX),
                end_vertex: *split_vid,
            };
            graph.edges.insert(first_id, first_ge);

            // Update node incidence
            if let Some(sv) = model.edges.get(first_id).map(|e| e.start_vertex) {
                graph
                    .nodes
                    .entry(sv)
                    .or_insert_with(|| GraphNode {
                        incident_edges: BTreeSet::new(),
                    })
                    .incident_edges
                    .insert(first_id);
            }
            graph
                .nodes
                .entry(*split_vid)
                .or_insert_with(|| GraphNode {
                    incident_edges: BTreeSet::new(),
                })
                .incident_edges
                .insert(first_id);

            // Continue with the second half
            let mut next = second_half;
            next.start_vertex = *split_vid;
            remaining_edge = next;
        }

        // Add the final remaining segment
        let final_id = model.edges.add(remaining_edge.clone());
        let final_ge = GraphEdge {
            edge_id: final_id,
            edge_type,
            start_vertex: remaining_edge.start_vertex,
            end_vertex: remaining_edge.end_vertex,
        };
        graph.edges.insert(final_id, final_ge);

        // Update node incidence for final segment
        for &vid in &[remaining_edge.start_vertex, remaining_edge.end_vertex] {
            if vid != 0 && vid != u32::MAX {
                graph
                    .nodes
                    .entry(vid)
                    .or_insert_with(|| GraphNode {
                        incident_edges: BTreeSet::new(),
                    })
                    .incident_edges
                    .insert(final_id);
            }
        }
    }

    Ok(())
}

/// Find ALL crossings between two curves.
///
/// Tolerant-modeling boolean imprint requires every face-pair intersection
/// hit, not just the global minimum. A line bisecting a circle produces
/// two crossings; two arcs whose half-circles cross produce two; a NURBS
/// curve sweeping through a planar boundary may produce three or more.
/// A closest-point search returns only the deepest minimum, so upstream
/// the split-op loop would emit a single T-junction per edge and the
/// boolean produces a half-imprinted face arrangement that fails DCEL
/// loop closure.
///
/// Algorithm (Patrikalakis & Maekawa §4.6.1, "all-pairs sampling +
/// independent refinement"):
///   1. Coarse sample distance grid `d[i][j] = |C_a(i/N) - C_b(j/N)|`
///      over (N+1)×(N+1) parameter pairs, N = 24.
///   2. Mark every (i, j) as a seed iff its distance is strictly less
///      than every existing 8-neighbour (interior cells: 8 neighbours;
///      edge cells: 5; corner cells: 3). Boundary seeds matter:
///      endpoint-coincident crossings sit on the edge of the parameter
///      square and Newton cannot exit it.
///   3. Refine each seed independently with a step-halving Newton loop.
///      Each seed converges to its own local minimum, never to a
///      neighbour's.
///   4. Filter by `dist < tolerance.distance()` — only true crossings
///      survive. Coarse seeds whose refined distance still exceeds
///      tolerance are not crossings, just local minima of distance.
///   5. Cluster surviving hits in `(t_a, t_b)` space within `1e-6` to
///      collapse duplicates that converged to the same minimum from
///      adjacent seeds.
///   6. Sort by `t_a` so the consumer sees crossings in parameter
///      order along curve A — this is what the split-op loop needs to
///      walk an edge front-to-back without re-sorting.
///
/// The grid resolution N = 24 separates two distinct minima whose
/// parameter footprints are at least ~4% of curve length apart in both
/// dimensions. Closer minima require subdividing curves upstream
/// (boolean's curve-clipping passes already do this for line/circle
/// boundary clipping). Production CAD inputs rarely place two
/// boolean-relevant crossings closer than that on a single edge pair.
pub(super) fn find_curve_curve_intersections(
    curve_a: &dyn Curve,
    curve_b: &dyn Curve,
    tolerance: &Tolerance,
) -> OperationResult<Vec<(f64, f64, f64)>> {
    const N: usize = 24;

    // The search runs in NORMALISED parameters s in [0, 1] on each curve and
    // returns each curve's OWN parameters. A Line, Arc or NURBS is natively
    // [0, 1], but an Ellipse runs over [0, 2pi] in radians (review finding
    // #1); the split loop maps a hit through the edge's native param_range.
    let na = NormalisedCurve::new(curve_a);
    let nb = NormalisedCurve::new(curve_b);

    // Pre-evaluate curve points at every parameter on the grid axes so
    // the (N+1)² distance grid is a single subtract+magnitude per cell.
    let mut pts_a: Vec<Point3> = Vec::with_capacity(N + 1);
    for i in 0..=N {
        pts_a.push(na.point_at(i as f64 / N as f64)?);
    }
    let mut pts_b: Vec<Point3> = Vec::with_capacity(N + 1);
    for j in 0..=N {
        pts_b.push(nb.point_at(j as f64 / N as f64)?);
    }

    let mut grid = vec![vec![0.0_f64; N + 1]; N + 1];
    for i in 0..=N {
        for j in 0..=N {
            grid[i][j] = (pts_a[i] - pts_b[j]).magnitude();
        }
    }

    // All local minima vs 8-neighbour stencil. Strict inequality on the
    // neighbour comparison so flat plateaus (two coincident curves) seed
    // exactly one cell per plateau and the dedup pass collapses the rest.
    let mut seeds: Vec<(usize, usize)> = Vec::new();
    for i in 0..=N {
        for j in 0..=N {
            let center = grid[i][j];
            let mut is_min = true;
            'neighbour_scan: for di in -1i32..=1 {
                for dj in -1i32..=1 {
                    if di == 0 && dj == 0 {
                        continue;
                    }
                    let ni = i as i32 + di;
                    let nj = j as i32 + dj;
                    if ni < 0 || nj < 0 || ni > N as i32 || nj > N as i32 {
                        continue;
                    }
                    if grid[ni as usize][nj as usize] < center {
                        is_min = false;
                        break 'neighbour_scan;
                    }
                }
            }
            if is_min {
                seeds.push((i, j));
            }
        }
    }

    // Refine each seed independently. The step-halving stencil mirrors
    // `find_curve_curve_closest_point` but with full diagonal coverage
    // (8 directions instead of 6) — diagonals matter when a seed sits
    // adjacent to a curve-endpoint wall and the axial steps are clamped.
    let mut refined: Vec<(f64, f64, f64)> = Vec::with_capacity(seeds.len());
    for (i, j) in seeds {
        let mut best_t_a = i as f64 / N as f64;
        let mut best_t_b = j as f64 / N as f64;
        let mut best_dist = grid[i][j];

        // Pattern search: halve the step ONLY when no neighbour improves;
        // keep walking at the current step while it does. Halving every
        // iteration (the previous behaviour) shrinks the reach geometrically,
        // so a transversal crossing more than ~2× the initial step away in
        // (s, t) — common when one curve is much "faster" than the other, e.g.
        // a circle crossing a straight box edge — never converges below
        // tolerance and is silently dropped, leaving the cut un-imprinted.
        let mut step = 0.5 / N as f64;
        let min_step = 1e-14_f64;
        for _ in 0..400 {
            let mut improved = false;
            for &(dt_a, dt_b) in &[
                (step, 0.0),
                (-step, 0.0),
                (0.0, step),
                (0.0, -step),
                (step, step),
                (-step, -step),
                (step, -step),
                (-step, step),
            ] {
                let t_a = (best_t_a + dt_a).clamp(0.0, 1.0);
                let t_b = (best_t_b + dt_b).clamp(0.0, 1.0);
                let pt_a = na.point_at(t_a)?;
                let pt_b = nb.point_at(t_b)?;
                let dist = (pt_a - pt_b).magnitude();
                if dist < best_dist {
                    best_dist = dist;
                    best_t_a = t_a;
                    best_t_b = t_b;
                    improved = true;
                }
            }
            if best_dist < tolerance.distance() * 0.1 {
                break;
            }
            if !improved {
                if step < min_step {
                    break;
                }
                step *= 0.5;
            }
        }

        refined.push((best_t_a, best_t_b, best_dist));
    }

    // Boundary-minimum polish (corefinement endpoint T-junctions). The
    // coupled pattern search converges cleanly for an INTERIOR transversal
    // crossing, but stalls at a BOUNDARY minimum — where one curve's ENDPOINT
    // lies on the interior of the other (an SSI cut arc TERMINATING on a
    // coplanar cut line). There the search cannot resolve the final fraction
    // of a grid cell in the terminal parameter against a long opposite edge,
    // so a genuine endpoint incidence refines to a residual (~1e-6…1e-5) that
    // the crossing tolerance gate below then rejects: the arc's base end never
    // splits the line, the arc dangles, and the planar-face arrangement drops
    // it. This is the #17 base-cap-straddle open shell — the box side-wall ×
    // NURBS-lateral cut arcs whose base endpoint sits on the base-cap cut line
    // (t_a≈6e-5 stall at dist 3.2e-6 > 1e-6, while the arc's short-edge top
    // endpoint resolves to 6e-8 and survives).
    //
    // Fix: when a refined parameter lands within ~2 grid cells of a curve
    // terminal, snap it to the EXACT endpoint and re-project that endpoint
    // onto the opposite curve with the proper closest-point solve
    // (`Curve::project_point`). The endpoint incidence then resolves to its
    // true (sub-tolerance) distance. This only SHARPENS minima the grid
    // already seeded near a terminal (a real near-approach); `project_point`
    // reports the genuine closest distance, so two curves that truly MISS near
    // an endpoint keep their real gap and are still gated out — no crossing is
    // manufactured, and analytic arrangements that carry no endpoint incidence
    // are untouched.
    let cell = 1.0 / N as f64;
    for entry in refined.iter_mut() {
        let snap_a = if entry.0 <= 2.0 * cell {
            Some(0.0)
        } else if entry.0 >= 1.0 - 2.0 * cell {
            Some(1.0)
        } else {
            None
        };
        if let Some(t_snap) = snap_a {
            if let Ok(p) = na.point_at(t_snap) {
                if let Some((t_o, dist)) = nb
                    .project_point(&p, *tolerance)
                    .into_iter()
                    .map(|(t, q)| (t, (q - p).magnitude()))
                    .min_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal))
                {
                    if dist < entry.2 {
                        entry.0 = t_snap;
                        entry.1 = t_o;
                        entry.2 = dist;
                    }
                }
            }
        }
        let snap_b = if entry.1 <= 2.0 * cell {
            Some(0.0)
        } else if entry.1 >= 1.0 - 2.0 * cell {
            Some(1.0)
        } else {
            None
        };
        if let Some(t_snap) = snap_b {
            if let Ok(p) = nb.point_at(t_snap) {
                if let Some((t_o, dist)) = na
                    .project_point(&p, *tolerance)
                    .into_iter()
                    .map(|(t, q)| (t, (q - p).magnitude()))
                    .min_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal))
                {
                    if dist < entry.2 {
                        entry.1 = t_snap;
                        entry.0 = t_o;
                        entry.2 = dist;
                    }
                }
            }
        }
    }

    // Tolerance gate: only true crossings survive. Sub-tolerance local
    // minima that aren't actually crossings (e.g. nearest-approach pairs
    // of skew lines that miss by 1 µm with a 1 nm tolerance) drop out.
    let global_tol = tolerance.distance();
    refined.retain(|&(_, _, d)| d < global_tol);

    // Dedup in parameter space. Two adjacent seeds frequently converge
    // to the same minimum; without dedup the split-op loop would emit
    // duplicate vertices that the per-vertex tolerance merge then has
    // to fold back together. Cheaper to collapse here.
    //
    // Periodic curves (Circle, full NURBS loops) treat t=0 and t=1 as
    // physically identical, so the parameter-distance metric wraps mod
    // period. Without this, a line crossing near a circle's seam
    // produces two minima — one at t_b ≈ 0 and one at t_b ≈ 1 —
    // that name the same point and survive a naive abs() dedup.
    let curve_a_period = na.period();
    let curve_b_period = nb.period();
    let param_dist = |t1: f64, t2: f64, period: Option<f64>| -> f64 {
        let raw = (t1 - t2).abs();
        match period {
            Some(p) if p > 0.0 => raw.min(p - raw),
            _ => raw,
        }
    };
    let cluster_tol = 1e-6_f64;
    let mut deduped: Vec<(f64, f64, f64)> = Vec::with_capacity(refined.len());
    for hit in refined {
        let dup = deduped.iter().any(|&(ta, tb, _)| {
            param_dist(ta, hit.0, curve_a_period) < cluster_tol
                && param_dist(tb, hit.1, curve_b_period) < cluster_tol
        });
        if !dup {
            deduped.push(hit);
        }
    }

    // Parameter-order along curve A — the split-op loop walks edges in
    // ascending parameter and would otherwise re-sort downstream.
    deduped.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    Ok(deduped
        .into_iter()
        .map(|(sa, sb, d)| (na.native(sa), nb.native(sb), d))
        .collect())
}

/// A curve read through NORMALISED parameters `s` in `[0, 1]` over its own
/// `parameter_range()`. The crossing search's grid, step and terminal snapping
/// are written in `[0, 1]`, which is a Line's, Arc's or NURBS's own domain but
/// only the first radian of an Ellipse's `[0, 2pi]`.
struct NormalisedCurve<'c> {
    curve: &'c dyn Curve,
    start: f64,
    span: f64,
}

impl<'c> NormalisedCurve<'c> {
    fn new(curve: &'c dyn Curve) -> Self {
        let range = curve.parameter_range();
        Self {
            curve,
            start: range.start,
            span: range.end - range.start,
        }
    }

    /// The curve's own parameter at normalised `s`.
    fn native(&self, s: f64) -> f64 {
        self.start + s * self.span
    }

    /// Normalised `s` of the curve's own parameter `t`.
    fn normalised(&self, t: f64) -> f64 {
        if self.span.abs() > 0.0 {
            (t - self.start) / self.span
        } else {
            0.0
        }
    }

    fn point_at(&self, s: f64) -> crate::math::MathResult<Point3> {
        self.curve.point_at(self.native(s))
    }

    /// `Curve::project_point`, its parameters normalised.
    fn project_point(&self, p: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        self.curve
            .project_point(p, tolerance)
            .into_iter()
            .map(|(t, q)| (self.normalised(t), q))
            .collect()
    }

    /// The period in normalised units, for a periodic curve.
    fn period(&self) -> Option<f64> {
        if !self.curve.is_periodic() || self.span.abs() <= 0.0 {
            return None;
        }
        self.curve.period().map(|p| p / self.span.abs())
    }
}

/// Find existing vertex near a point or create a real vertex in the model
pub(super) fn find_or_create_intersection_vertex(
    model: &mut BRepModel,
    graph: &IntersectionGraph,
    point: Point3,
    tolerance: &Tolerance,
    geometric_residual: f64,
) -> VertexId {
    // Per-vertex tolerance merge predicate (Parasolid PK_VERTEX_ask_tolerance
    // semantics): the merge radius for any candidate is the max of (global
    // modelling tolerance, candidate's stored vertex tolerance, this
    // intersection's geometric residual). A vertex previously stamped with
    // a wider tolerance because of an upstream sliver intersection still
    // absorbs nearby new hits without re-introducing duplicates; a tight
    // global tolerance never narrows an already-loose vertex.
    let global_tol = tolerance.distance();
    let residual = geometric_residual.max(0.0);
    // Iterate vertices in a stable (sorted) order: `HashMap::keys()` is randomized
    // per process, so returning the *first* within-tolerance match made the chosen
    // canonical vertex — and therefore the whole clip — non-deterministic (#82).
    let mut candidate_vids: Vec<VertexId> = graph.nodes.keys().copied().collect();
    candidate_vids.sort_unstable();
    for vid in candidate_vids {
        if vid == 0 || vid == u32::MAX {
            continue;
        }
        if let Some(pos) = model.vertices.get_position(vid) {
            let v_tol = model.vertices.get_tolerance(vid).unwrap_or(global_tol);
            let merge_radius = global_tol.max(v_tol).max(residual);
            let dx = pos[0] - point.x;
            let dy = pos[1] - point.y;
            let dz = pos[2] - point.z;
            if dx * dx + dy * dy + dz * dz < merge_radius * merge_radius {
                return vid;
            }
        }
    }
    // Create a real vertex in the model and stamp its tolerance with the
    // larger of (global, geometric_residual). The stamp persists so
    // downstream tolerant-modelling predicates can see the true geometric
    // uncertainty of this intersection, not just the global default.
    let vid = model
        .vertices
        .add_or_find(point.x, point.y, point.z, global_tol);
    let stamp = global_tol.max(residual);
    if stamp > model.vertices.get_tolerance(vid).unwrap_or(global_tol) {
        model.vertices.set_tolerance(vid, stamp);
    }
    vid
}
