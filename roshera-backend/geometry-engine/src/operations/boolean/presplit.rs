use super::*;

/// #35 Slice-1 Defect C/D: pre-split the equal-radius bicylinder saddle
/// ellipses at their two mutual crossings `center ± r·n̂` into four
/// shared-vertex arcs, minting ONE canonical arc `EdgeId` per
/// `(curve_id, arc_index)` reused by both operand walls.
///
/// Runs BEFORE `presplit_closed_loop_edges` and claims the saddle ellipse cut
/// edges (identified by `curve_crossings`, threaded from the SSI producer).
/// Two facts about the incoming edge force a REBUILD rather than an in-place
/// split:
///
///   1. The ellipse is a *periodic* curve whose native parameter range is
///      `[0, 2π]` (radians), but `create_edge_from_curve` stamps every cut
///      edge with a `[0,1]` range. For a `Circle` (period 1, normalised) that
///      is the whole loop; for an `Ellipse` (parametrised in radians) it is a
///      ~1-radian sliver with distinct endpoints — NOT a closed self-loop. So
///      `presplit_closed_loop_edges` never sees it, and the sliver would only
///      cut a tiny arc of the wall. We DISCARD that edge and emit the four
///      full-ellipse arcs directly, referencing the same whole-`Ellipse`
///      `curve_id` over `param_range` sub-intervals (spec §3.3: keep the exact
///      analytic curve; never down-convert).
///   2. The four cut points are the two crossings `center ± r·n̂` (registered
///      via `VertexStore::add_or_find` on the EXACT threaded positions, so
///      both ellipses AND both operand walls resolve the SAME `VertexId` per
///      crossing) plus the two major-axis points (`t = 0`, `t = π`, distinct
///      per ellipse) present only to clear the ≥3-arc digon rule the
///      arrangement enforces (`presplit_closed_loop_edges` rationale).
///
/// The crossing curve-parameters are recovered analytically from the ellipse
/// frame (`t = atan2((p−c)·minor / minor_len, (p−c)·major / major_len)`), so
/// each arc's `param_range` endpoint evaluates EXACTLY to its shared crossing
/// vertex — no sampling residual to leak past the weld.
///
/// Inert (early `Ok`) for every non-saddle boolean: `curve_crossings` is empty
/// there, and no non-saddle cut carries crossings.
pub(super) fn presplit_saddle_ellipse_crossings(
    graph: &mut IntersectionGraph,
    model: &mut BRepModel,
    curve_crossings: &HashMap<CurveId, Vec<Point3>>,
    saddle_arc_edges: &mut HashMap<(CurveId, u8), EdgeId>,
    tolerance: &Tolerance,
) -> OperationResult<()> {
    use crate::primitives::curve::Ellipse;

    // Inert for every non-saddle boolean.
    if curve_crossings.is_empty() {
        return Ok(());
    }
    graph.resolve_vertices(model);
    let global_tol = tolerance.distance();
    let edge_tol = crate::math::Tolerance::default().distance();

    // Snapshot the Splitting graph edges whose curve carries exactly two
    // crossings (the saddle ellipses). BTreeMap iteration → deterministic.
    let saddle_edges: Vec<(EdgeId, EdgeType, CurveId)> = graph
        .edges
        .iter()
        .filter_map(|(&eid, ge)| {
            if ge.edge_type != EdgeType::Splitting {
                return None;
            }
            let edge = model.edges.get(eid)?;
            match curve_crossings.get(&edge.curve_id) {
                Some(cross) if cross.len() == 2 => Some((eid, ge.edge_type, edge.curve_id)),
                _ => None,
            }
        })
        .collect();

    if saddle_edges.is_empty() {
        return Ok(());
    }

    for (edge_id, edge_type, curve_id) in saddle_edges {
        let crossings = match curve_crossings.get(&curve_id) {
            Some(c) if c.len() == 2 => c,
            _ => continue,
        };

        // Pull the ellipse frame out into copyable locals, then drop the
        // curve borrow so the model can be mutated below.
        let (center, major_axis, minor_axis, major_len, minor_len, range_start, range_end) = {
            let curve = match model.curves.get(curve_id) {
                Some(c) => c,
                None => continue,
            };
            let ell = match curve.as_any().downcast_ref::<Ellipse>() {
                Some(e) => e,
                // A crossing-carrying curve that is not an Ellipse is not a
                // Slice-1 saddle — leave it for the generic passes.
                None => continue,
            };
            let pr = ell.parameter_range();
            (
                ell.center,
                ell.major_axis,
                ell.minor_axis,
                ell.major_length,
                ell.minor_length,
                pr.start,
                pr.end,
            )
        };
        let full = range_end - range_start;
        if full <= 0.0 {
            continue;
        }

        // Exact crossing curve-parameters from the ellipse frame.
        let param_of = |p: Point3| -> f64 {
            let d = p - center;
            let a = d.dot(&major_axis) / major_len; // cos t
            let b = d.dot(&minor_axis) / minor_len; // sin t
            let mut t = b.atan2(a); // (−π, π]
            t = (t - range_start).rem_euclid(full) + range_start;
            t
        };
        let cross_t0 = param_of(crossings[0]);
        let cross_t1 = param_of(crossings[1]);

        // Two major-axis points (t = range_start, range_start + π) — distinct
        // per ellipse, present only to clear the digon rule.
        let major_t0 = range_start;
        let major_t1 = range_start + full * 0.5;
        let major_p0 = center
            + major_axis * (major_len * (major_t0).cos())
            + minor_axis * (minor_len * (major_t0).sin());
        let major_p1 = center
            + major_axis * (major_len * (major_t1).cos())
            + minor_axis * (minor_len * (major_t1).sin());

        // (param, 3D vertex position). Crossing points use the EXACT threaded
        // position (shared across ellipses/walls); major points use the curve
        // evaluation at their param.
        let mut cuts: Vec<(f64, Point3)> = vec![
            (cross_t0, crossings[0]),
            (cross_t1, crossings[1]),
            (major_t0, major_p0),
            (major_t1, major_p1),
        ];
        cuts.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));

        // Degenerate: any two cut params collapse → cannot form four arcs.
        // Leave the original edge for the generic pass rather than mint
        // zero-length arcs.
        let degenerate = cuts.windows(2).any(|w| (w[1].0 - w[0].0).abs() < 1e-9)
            || (range_end - cuts[cuts.len() - 1].0).abs() < 1e-9;
        if degenerate {
            continue;
        }

        // Register cut vertices (dedup on position → shared crossings).
        let vids: Vec<VertexId> = cuts
            .iter()
            .map(|(_, p)| model.vertices.add_or_find(p.x, p.y, p.z, global_tol))
            .collect();

        // Remove the mis-parameterised original edge from the graph (its model
        // entry is left in place — nothing reads it after this point).
        graph.edges.remove(&edge_id);
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&edge_id);
        }

        // Emit four arcs partitioning the full ellipse, wrapping the last back
        // to the first. Arc index = position in the crossing-sorted order,
        // identical on both walls → the `(curve_id, arc_index)` registry lets
        // the SECOND wall reuse the FIRST wall's canonical arc EdgeId (its
        // endpoints are the same shared vertices), making the two walls share
        // one edge per arc — manifold by construction.
        let n_cuts = cuts.len();
        let mut arc_trace: Vec<(u8, EdgeId, bool)> = Vec::with_capacity(n_cuts);
        for i in 0..n_cuts {
            let j = (i + 1) % n_cuts;
            let p_start = cuts[i].0;
            let p_end = if j == 0 { range_end } else { cuts[j].0 };
            let sv = vids[i];
            let ev = vids[j];
            let arc_index = i as u8;

            let mut reused = false;
            let arc_id = if let Some(&existing) = saddle_arc_edges.get(&(curve_id, arc_index)) {
                reused = true;
                existing
            } else {
                let arc = Edge::new_with_tolerance(
                    0,
                    sv,
                    ev,
                    curve_id,
                    crate::primitives::edge::EdgeOrientation::Forward,
                    crate::primitives::curve::ParameterRange::new(p_start, p_end),
                    edge_tol,
                );
                let fresh = model.edges.add(arc);
                saddle_arc_edges.insert((curve_id, arc_index), fresh);
                fresh
            };
            arc_trace.push((arc_index, arc_id, reused));

            graph.edges.insert(
                arc_id,
                GraphEdge {
                    edge_id: arc_id,
                    edge_type,
                    start_vertex: sv,
                    end_vertex: ev,
                },
            );
            for (vid, eid) in [(sv, arc_id), (ev, arc_id)] {
                graph
                    .nodes
                    .entry(vid)
                    .or_insert_with(|| GraphNode {
                        incident_edges: BTreeSet::new(),
                    })
                    .incident_edges
                    .insert(eid);
            }
        }

        if pipeline_trace_enabled() {
            let c0 = model.vertices.add_or_find(
                crossings[0].x,
                crossings[0].y,
                crossings[0].z,
                global_tol,
            );
            let c1 = model.vertices.add_or_find(
                crossings[1].x,
                crossings[1].y,
                crossings[1].z,
                global_tol,
            );
            eprintln!(
                "[bool]     presplit_saddle: curve={curve_id:?} replaced edge={edge_id:?} → 4 arcs; shared crossing vids=[{c0},{c1}] arc_vids={vids:?} arcs(idx,edge,reused)={arc_trace:?}"
            );
        }
    }

    Ok(())
}

/// #35 Slice-2 Defect C/D analogue for the UNEQUAL-radius quartic ovals:
/// pre-split each closed [`QsicCurve`] cut loop at its four producer-
/// supplied quarter points into four shared-vertex arcs, minting ONE
/// canonical arc `EdgeId` per `(curve_id, arc_index)` reused by both
/// operand walls (the same registry the saddle pre-split uses — curve_ids
/// are disjoint, so the keys never collide).
///
/// Unlike the saddle ellipses there are no MUTUAL crossings (the two ovals
/// are disjoint), but the arcs must still be shared across the walls for
/// the result to be manifold by construction, and a closed loop needs ≥3
/// arcs to clear the arrangement's digon rule. The producer evaluates the
/// four cut points EXACTLY at t = 0, ¼, ½, ¾ (`crossings[k]` ⇔ `t = k/4`),
/// so each arc's `param_range` endpoint evaluates exactly to its shared
/// vertex — no sampling residual past the weld.
///
/// The incoming cut edge is a `[0,1]`-stamped SELF-LOOP (the quartic's
/// parameter range is the normalized `[0,1]`, unlike the radian-range
/// ellipse), which the DCEL would drop; we discard it and emit the four
/// arcs directly, referencing the same analytic `curve_id` over param
/// sub-intervals (spec §3.3: keep the exact curve, never down-convert).
///
/// Inert (early `Ok`) for every non-quartic boolean: only curves that
/// carry exactly FOUR crossings AND downcast to `QsicCurve` are
/// claimed (saddle ellipses carry two → skipped here, handled above).
pub(super) fn presplit_cyl_cyl_quartic_loops(
    graph: &mut IntersectionGraph,
    model: &mut BRepModel,
    curve_crossings: &HashMap<CurveId, Vec<Point3>>,
    shared_arc_edges: &mut HashMap<(CurveId, u8), EdgeId>,
    tolerance: &Tolerance,
) -> OperationResult<()> {
    use crate::primitives::qsic_curve::QsicCurve;

    if curve_crossings.is_empty() {
        return Ok(());
    }
    graph.resolve_vertices(model);
    let global_tol = tolerance.distance();
    let edge_tol = crate::math::Tolerance::default().distance();

    // Snapshot the Splitting edges whose curve is a quartic oval carrying
    // four pre-split points. BTreeMap iteration → deterministic.
    let quartic_edges: Vec<(EdgeId, EdgeType, CurveId)> = graph
        .edges
        .iter()
        .filter_map(|(&eid, ge)| {
            if ge.edge_type != EdgeType::Splitting {
                return None;
            }
            let edge = model.edges.get(eid)?;
            let is_quartic = model
                .curves
                .get(edge.curve_id)
                .map(|c| c.as_any().downcast_ref::<QsicCurve>().is_some())
                .unwrap_or(false);
            match curve_crossings.get(&edge.curve_id) {
                Some(cross) if cross.len() == 4 && is_quartic => {
                    Some((eid, ge.edge_type, edge.curve_id))
                }
                _ => None,
            }
        })
        .collect();
    if quartic_edges.is_empty() {
        return Ok(());
    }

    for (edge_id, edge_type, curve_id) in quartic_edges {
        let crossings = match curve_crossings.get(&curve_id) {
            Some(c) if c.len() == 4 => c,
            _ => continue,
        };

        // Register the four cut vertices on the EXACT threaded positions
        // (dedup on position → both walls resolve the same VertexId).
        let vids: Vec<VertexId> = crossings
            .iter()
            .map(|p| model.vertices.add_or_find(p.x, p.y, p.z, global_tol))
            .collect();

        // Remove the mis-parameterised self-loop edge from the graph (its
        // model entry is left in place — nothing reads it after this point).
        graph.edges.remove(&edge_id);
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&edge_id);
        }

        // Emit four arcs over the exact quarter param sub-intervals,
        // wrapping the last back to the first vertex. Arc index identical
        // on both walls → the `(curve_id, arc_index)` registry lets the
        // SECOND wall reuse the FIRST wall's canonical arc EdgeId.
        let mut arc_trace: Vec<(u8, EdgeId, bool)> = Vec::with_capacity(4);
        for i in 0..4usize {
            let j = (i + 1) % 4;
            let p_start = i as f64 * 0.25;
            let p_end = if j == 0 { 1.0 } else { j as f64 * 0.25 };
            let sv = vids[i];
            let ev = vids[j];
            let arc_index = i as u8;

            let mut reused = false;
            let arc_id = if let Some(&existing) = shared_arc_edges.get(&(curve_id, arc_index)) {
                reused = true;
                existing
            } else {
                let arc = Edge::new_with_tolerance(
                    0,
                    sv,
                    ev,
                    curve_id,
                    crate::primitives::edge::EdgeOrientation::Forward,
                    crate::primitives::curve::ParameterRange::new(p_start, p_end),
                    edge_tol,
                );
                let fresh = model.edges.add(arc);
                shared_arc_edges.insert((curve_id, arc_index), fresh);
                fresh
            };
            arc_trace.push((arc_index, arc_id, reused));

            graph.edges.insert(
                arc_id,
                GraphEdge {
                    edge_id: arc_id,
                    edge_type,
                    start_vertex: sv,
                    end_vertex: ev,
                },
            );
            for (vid, eid) in [(sv, arc_id), (ev, arc_id)] {
                graph
                    .nodes
                    .entry(vid)
                    .or_insert_with(|| GraphNode {
                        incident_edges: BTreeSet::new(),
                    })
                    .incident_edges
                    .insert(eid);
            }
        }

        if pipeline_trace_enabled() {
            eprintln!(
                "[bool]     presplit_quartic: curve={curve_id:?} replaced edge={edge_id:?} → 4 \
                 arcs; quarter vids={vids:?} arcs(idx,edge,reused)={arc_trace:?}"
            );
        }
    }

    Ok(())
}

/// Pre-split closed self-loop edges in the intersection graph.
///
/// A closed curve (full circle from a cylinder cap, periodic NURBS, the
/// circle that arises from a plane–cylinder intersection, etc.) is stored
/// as a single edge whose `start_vertex == end_vertex` — both endpoints
/// resolve to the same seam vertex because `curve.point_at(0)` and
/// `curve.point_at(1)` evaluate to the same 3D location.
///
/// Two downstream rules silently drop these edges from the face
/// arrangement:
///   1. `face_arrangement::build_arrangement` filters self-loops because
///      a half-edge whose origin equals its target cannot participate in
///      cycle traversal under the angular-next rule.
///   2. `compute_edge_intersections` skips edge pairs that share a vertex,
///      which means a closed splitting circle stamped at the same seam
///      as a cylinder cap circle never has its crossings detected.
///
/// Both rules are correct in general — a true zero-length edge IS
/// degenerate. The fix is to break the topological self-loop without
/// changing the geometric curve: evaluate at the parametric midpoint,
/// register the resulting 3D point as a fresh vertex via
/// `VertexStore::add_or_find`, then use `Edge::split_at(0.5)` to
/// substitute two open arcs for the original closed edge. Both halves
/// inherit the same `EdgeType` so boundary/splitting roles are preserved.
///
/// The new edges are added to `BRepModel::edges` and registered in the
/// graph with explicit `start_vertex`/`end_vertex` resolved from the
/// split. The original entry is removed from the graph (its model entry
/// is left in place — `EdgeStore::remove` would tear down indices used
/// elsewhere, and nothing in the boolean pipeline reads the original id
/// after this point).
pub(super) fn presplit_closed_loop_edges(
    graph: &mut IntersectionGraph,
    model: &mut BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<()> {
    // Populate start/end vertices from the model so we can identify
    // self-loops. (`compute_edge_intersections` will re-resolve after
    // we return — that's harmless because our new edges already have
    // correct vertices stored on the model.)
    graph.resolve_vertices(model);

    // Snapshot the self-loop set before mutating `graph.edges`.
    // u32::MAX is the unresolved sentinel; treat unresolved edges as
    // "not yet known to be self-loops" and leave them alone.
    let self_loops: Vec<(EdgeId, EdgeType)> = graph
        .edges
        .iter()
        .filter_map(|(&eid, ge)| {
            if ge.start_vertex != u32::MAX && ge.start_vertex == ge.end_vertex {
                Some((eid, ge.edge_type))
            } else {
                None
            }
        })
        .collect();

    if self_loops.is_empty() {
        return Ok(());
    }

    let global_tol = tolerance.distance();

    for (edge_id, edge_type) in self_loops {
        // Clone the original edge so the split is independent of the
        // store. `EdgeStore::add` reassigns ids, so the clone's id is
        // not consumed.
        let original = match model.edges.get(edge_id) {
            Some(e) => e.clone(),
            None => continue,
        };

        // A closed self-loop must be split into AT LEAST three sub-edges.
        // Splitting at a single midpoint produces a digon (two arcs
        // sharing two vertices) — `extract_regions` then walks each
        // half-edge and reaches `next == start` after just two steps,
        // so the resulting cycle has length 2 and is unconditionally
        // discarded by the `trimmed.len() < 3` rule. The closed loop
        // (e.g. a circular intersection of cylinder side ∩ box top)
        // vanishes from the arrangement, the host face emits only its
        // outer rectangle, and the boolean classifies the whole face by
        // a single centroid that lands inside the cylinder — silently
        // dropping the box top from `box ∖ cylinder`.
        //
        // Split at 1/3 and 2/3 of the edge's parametric range, giving
        // three sub-edges connecting four vertex slots; for a self-loop
        // start_vertex == end_vertex, so we get three vertices total
        // (start/end, third1, third2) and a 3-cycle that survives.
        let curve = match model.curves.get(original.curve_id) {
            Some(c) => c,
            None => continue,
        };
        let third1_curve_t = original.edge_to_curve_parameter(1.0 / 3.0);
        let third2_curve_t = original.edge_to_curve_parameter(2.0 / 3.0);
        let third1_pt = match curve.point_at(third1_curve_t) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let third2_pt = match curve.point_at(third2_curve_t) {
            Ok(p) => p,
            Err(_) => continue,
        };

        // Register cut vertices. `add_or_find` dedups on tolerance, so
        // two closed curves crossing at the same point share a vertex.
        let third1_vid =
            model
                .vertices
                .add_or_find(third1_pt.x, third1_pt.y, third1_pt.z, global_tol);
        let third2_vid =
            model
                .vertices
                .add_or_find(third2_pt.x, third2_pt.y, third2_pt.z, global_tol);

        // Degenerate cases: any pair of cut points collapses to the same
        // vertex (zero-length / micro self-loop). Splitting would
        // produce sub-edges that the arrangement re-filters — leave the
        // original alone.
        if third1_vid == original.start_vertex
            || third2_vid == original.start_vertex
            || third1_vid == third2_vid
        {
            continue;
        }

        // Two-stage parametric split: first cut at 1/3, then cut the
        // tail at its own midpoint, which lies at 2/3 of the original
        // parametric range. `Edge::split_at` returns two halves with
        // INVALID_VERTEX_ID sentinels at the cut; the caller fills them
        // in.
        let (mut first, tail) = original.split_at(1.0 / 3.0);
        first.end_vertex = third1_vid;

        // Splitting the tail at its parametric 0.5 corresponds to
        // original t = 1/3 + (1 - 1/3)/2 = 2/3 — the second cut.
        let (mut second, mut third) = tail.split_at(0.5);
        second.start_vertex = third1_vid;
        second.end_vertex = third2_vid;
        third.start_vertex = third2_vid;
        // `third.end_vertex` is already `original.end_vertex` from
        // split_at's second half.

        let first_id = model.edges.add(first);
        let second_id = model.edges.add(second);
        let third_id = model.edges.add(third);

        // Replace the original in the graph with the three thirds.
        graph.edges.remove(&edge_id);
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&edge_id);
        }

        graph.edges.insert(
            first_id,
            GraphEdge {
                edge_id: first_id,
                edge_type,
                start_vertex: original.start_vertex,
                end_vertex: third1_vid,
            },
        );
        graph.edges.insert(
            second_id,
            GraphEdge {
                edge_id: second_id,
                edge_type,
                start_vertex: third1_vid,
                end_vertex: third2_vid,
            },
        );
        graph.edges.insert(
            third_id,
            GraphEdge {
                edge_id: third_id,
                edge_type,
                start_vertex: third2_vid,
                end_vertex: original.end_vertex,
            },
        );

        // Update node incidence for the new endpoints.
        for (vid, eid) in [
            (original.start_vertex, first_id),
            (third1_vid, first_id),
            (third1_vid, second_id),
            (third2_vid, second_id),
            (third2_vid, third_id),
            (original.end_vertex, third_id),
        ] {
            graph
                .nodes
                .entry(vid)
                .or_insert_with(|| GraphNode {
                    incident_edges: BTreeSet::new(),
                })
                .incident_edges
                .insert(eid);
        }

        // Propagate the split into any OTHER face loop that references this
        // same boundary edge. A closed boundary self-loop is almost always a
        // shared rim — a cylinder/cone cap rim circle bounds both the cap face
        // and the lateral face. We are splitting it here so the LATERAL's DCEL
        // arrangement can close its region cycles; the sibling cap face still
        // holds the undivided edge and would tessellate the shared rim with a
        // DIFFERENT discretisation (the cap samples the whole circle; the
        // lateral samples three sub-arcs), leaving an open seam where the two
        // meet. That is invisible to the signed-volume check (the volume is
        // still right) but the manifold oracle flags it: a cylinder poking
        // through a box gave the correct Union volume with ~190 boundary edges
        // around each protruding cap rim. Rewriting every referencing loop to
        // the same three sub-edges makes both faces share one discretisation,
        // so the seam welds. Orientation is preserved: a loop traversing the
        // rim backwards gets the sub-edges in reverse order, each reversed.
        let subs = [first_id, second_id, third_id];
        let affected: Vec<crate::primitives::r#loop::LoopId> = model
            .loops
            .iter()
            .filter(|(_, lp)| lp.edges.contains(&edge_id))
            .map(|(id, _)| id)
            .collect();
        for lid in affected {
            if let Some(lp) = model.loops.get_mut(lid) {
                let old_edges = std::mem::take(&mut lp.edges);
                let old_or = std::mem::take(&mut lp.orientations);
                // `add_edge` re-pushes and invalidates the cached stats.
                for (e, o) in old_edges.iter().zip(old_or.iter()) {
                    if *e == edge_id {
                        if *o {
                            for &s in &subs {
                                lp.add_edge(s, true);
                            }
                        } else {
                            for &s in subs.iter().rev() {
                                lp.add_edge(s, false);
                            }
                        }
                    } else {
                        lp.add_edge(*e, *o);
                    }
                }
            }
        }
    }

    Ok(())
}

/// Split boundary edges at T-junctions before crossing detection.
///
/// Every cut-edge endpoint vertex that lies on the INTERIOR of a
/// boundary edge (not on either of its existing endpoints) causes the
/// boundary edge to be split at that point. The split inserts the
/// cut-endpoint vertex into the boundary cycle so the DCEL arrangement
/// in `super::face_arrangement` can walk through it.
///
/// # Why this exists
///
/// `compute_edge_intersections` pair-iterates the graph and skips
/// pairs that share any vertex (boolean.rs:5469-5474) — the standard
/// "topologically connected, no need to intersect" guard. But when a
/// Greiner-Hormann coplanar imprint produces a cut whose start
/// snapped to a boundary corner and whose end lies on the interior
/// of a different boundary edge, the cut and that boundary edge
/// share one vertex (the corner). The shared-vertex skip then
/// silently drops the T-junction: no projection is computed, no
/// split is queued, and the boundary cycle never learns about the
/// cut-end. The arrangement then walks the original boundary loop
/// as a single region and the cut contributes no split — the face
/// is returned unsplit.
///
/// Symptom in production: two unit boxes offset by 0.5 along x.
/// Bottom and top caps each have a single interior cut (along
/// x=0) plus three cuts that partially or fully overlap A's
/// boundary edges. The full-overlap cuts are filtered by the
/// `coincides_with_boundary` rule; the partial-overlap cuts'
/// interior endpoints sit on boundary-edge interiors at
/// (0, ±0.5, ±0.5). Without T-junction splitting, each cap
/// extracts only the outer boundary loop, the boolean classifies
/// the whole cap by a single centroid, and the Union volume
/// collapses from the expected 3/2 to ≈ 4/3 — exactly the wrong
/// fragments end up selected.
///
/// # Algorithm
///
/// 1. Snapshot the set of cut-endpoint vertex ids NOT already in
///    the boundary vertex set.
/// 2. For each such vid, project its 3D position onto every
///    boundary edge's curve via `Curve::closest_point`.
/// 3. Accept the projection iff the 3D residual is within tolerance
///    AND the curve parameter falls strictly inside the boundary
///    edge's parametric range (an endpoint-coincident hit is not a
///    T-junction).
/// 4. Apply splits per boundary edge in curve-parameter order using
///    the same `Edge::split_at` + graph-rewrite pattern as
///    `compute_edge_intersections`.
pub(super) fn presplit_boundary_t_junctions(
    graph: &mut IntersectionGraph,
    model: &mut BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<()> {
    graph.resolve_vertices(model);

    let boundary_edges: Vec<EdgeId> = graph
        .edges
        .iter()
        .filter(|(_, ge)| ge.edge_type == EdgeType::Boundary)
        .map(|(&eid, _)| eid)
        .collect();

    if boundary_edges.is_empty() {
        return Ok(());
    }

    let boundary_vid_set: HashSet<VertexId> = graph
        .edges
        .iter()
        .filter(|(_, ge)| ge.edge_type == EdgeType::Boundary)
        .flat_map(|(_, ge)| [ge.start_vertex, ge.end_vertex])
        .filter(|&v| v != u32::MAX)
        .collect();

    let cut_endpoint_vids: HashSet<VertexId> = graph
        .edges
        .iter()
        .filter(|(_, ge)| ge.edge_type == EdgeType::Splitting)
        .flat_map(|(_, ge)| [ge.start_vertex, ge.end_vertex])
        .filter(|&v| v != u32::MAX && !boundary_vid_set.contains(&v))
        .collect();

    if cut_endpoint_vids.is_empty() {
        return Ok(());
    }

    let tol = tolerance.distance();
    let tol_sq = tol * tol;

    // Keyed on boundary EdgeId; values are (curve_parameter, vertex_id).
    // We store the CURVE parameter (not edge-local) so the application
    // loop below can re-project onto each remaining sub-edge's
    // parametric range — same idiom as `compute_edge_intersections`.
    let mut edge_splits: HashMap<EdgeId, Vec<(f64, VertexId)>> = HashMap::new();

    const ENDPOINT_EPS: f64 = 1e-9;

    for &cut_vid in &cut_endpoint_vids {
        let cut_pos = match model.vertices.get_position(cut_vid) {
            Some(p) => Point3::new(p[0], p[1], p[2]),
            None => continue,
        };

        for &bnd_eid in &boundary_edges {
            let edge = match model.edges.get(bnd_eid) {
                Some(e) => e.clone(),
                None => continue,
            };
            let curve = match model.curves.get(edge.curve_id) {
                Some(c) => c,
                None => continue,
            };

            let (t_curve, projected) = match curve.closest_point(&cut_pos, *tolerance) {
                Ok(hit) => hit,
                Err(_) => continue,
            };

            let dx = projected.x - cut_pos.x;
            let dy = projected.y - cut_pos.y;
            let dz = projected.z - cut_pos.z;
            if dx * dx + dy * dy + dz * dz > tol_sq {
                continue;
            }

            let range_len = edge.param_range.end - edge.param_range.start;
            if range_len.abs() < 1e-15 {
                continue;
            }
            let local_t = (t_curve - edge.param_range.start) / range_len;
            if !(ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&local_t) {
                continue;
            }

            edge_splits
                .entry(bnd_eid)
                .or_default()
                .push((t_curve, cut_vid));
        }
    }

    if edge_splits.is_empty() {
        return Ok(());
    }

    // SORTED edge-id order: the body mints sub-edges via `model.edges.add`, so
    // a HashMap iteration would assign fresh EdgeIds in a per-process-seeded
    // order and make the boolean non-deterministic (same root cause as
    // `compute_edge_intersections`, #37). Sort so EdgeId assignment is a pure
    // function of topology.
    let mut ordered_splits: Vec<(EdgeId, Vec<(f64, VertexId)>)> = edge_splits.into_iter().collect();
    ordered_splits.sort_by_key(|(eid, _)| *eid);
    for (edge_id, mut splits) in ordered_splits {
        splits.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // Dedup adjacent entries with the same vertex id (two cuts
        // ending at one T-junction on the same boundary edge).
        splits.dedup_by(|a, b| a.1 == b.1);

        let edge_type = graph
            .edges
            .get(&edge_id)
            .map(|ge| ge.edge_type)
            .unwrap_or(EdgeType::Boundary);

        let original_edge = match model.edges.get(edge_id) {
            Some(e) => e.clone(),
            None => continue,
        };

        graph.edges.remove(&edge_id);
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&edge_id);
        }

        let mut remaining_edge = original_edge;

        for (curve_t, split_vid) in &splits {
            let range_len = remaining_edge.param_range.end - remaining_edge.param_range.start;
            if range_len.abs() < 1e-15 {
                continue;
            }
            let local_t = (*curve_t - remaining_edge.param_range.start) / range_len;
            if !(ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&local_t) {
                continue;
            }
            // A second T-junction whose split vertex already sits on
            // one end of the remaining sub-edge is a no-op (an earlier
            // split in this loop already resolved it).
            if *split_vid == remaining_edge.start_vertex || *split_vid == remaining_edge.end_vertex
            {
                continue;
            }

            let (mut first_half, second_half) = remaining_edge.split_at(local_t);
            first_half.end_vertex = *split_vid;

            let first_id = model.edges.add(first_half);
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

            let mut next = second_half;
            next.start_vertex = *split_vid;
            remaining_edge = next;
        }

        let final_id = model.edges.add(remaining_edge.clone());
        let final_ge = GraphEdge {
            edge_id: final_id,
            edge_type,
            start_vertex: remaining_edge.start_vertex,
            end_vertex: remaining_edge.end_vertex,
        };
        graph.edges.insert(final_id, final_ge);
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

    if pipeline_trace_enabled() {
        eprintln!("[bool]     presplit_boundary_t_junctions: applied");
    }

    Ok(())
}

/// Drop splitting edges whose vertex pair coincides with the vertex
/// pair of an existing boundary edge.
///
/// After `presplit_boundary_t_junctions`, a cut that shared a corner
/// vertex with a boundary edge and whose other endpoint sat on that
/// boundary edge's interior now retraces a freshly created
/// boundary sub-edge. Leaving the cut in the graph creates a
/// duplicate directed edge between the same vertex pair, which the
/// DCEL arrangement walks as a digon — `extract_regions` then
/// returns an empty cycle list and the face is silently dropped.
///
/// The `coincides_with_boundary` filter that already runs inside the
/// cut-creation loop catches the same situation for cuts that fully
/// overlap a single boundary edge that existed PRIOR to T-junction
/// splitting; this function is its post-split counterpart.
///
/// Coincidence is GEOMETRIC, not endpoint-sharing. A cut that shares BOTH
/// endpoints with a boundary sub-edge yet bulges into the face interior — the
/// canonical case being an arc whose two ends land on the same straight
/// boundary edge (a "bite", e.g. a cylinder cross-section imprinted on a box
/// cap) — is a genuine splitting curve that must be kept: dropping it by vertex
/// pair alone leaves the face unsplit (no hole where the tool passes through).
/// We therefore compare interior sample points and drop the cut only when it
/// actually retraces a boundary edge within tolerance.
///
/// # Coincidence is geometric, not endpoint identity (task #54)
///
/// This test used to CONSIDER only cuts whose endpoint vertex pair equalled a
/// boundary edge's vertex pair, which silently limited it to cuts spanning a
/// boundary edge end to end. It now projects every splitting edge's interior
/// samples geometrically, so a cut that lies on a rim regardless of where its
/// endpoints fall is examined.
///
/// The reference is the nozzle throat (`frustum_union_frustum_throat_27`): two
/// coaxial frustums meet along a shared r=6 circle that is at once a rim of
/// both cone faces and their true surface-surface intersection. Once the
/// marcher was unified (#55) it traces that throat as a full closed circle and
/// the boolean imprints it as a cut — which then doubles the rim, the DCEL walk
/// produces a malformed cycle (edge 2 traversed twice in
/// `loop[0] edges=[2, 44, 43, 42, 2, ...]`), and the solid goes from watertight
/// to 198 boundary edges. (An earlier account of this case claimed the marcher
/// returned only a twelfth of the rim and that the defect was a partial arc not
/// matching an endpoint pair. Measurement disproved both: the marcher returns
/// the whole circle, and the two real reasons the cut survived are below.)
///
/// A cut is coincident when EVERY interior sample lies on a boundary edge's
/// curve within the coincidence band AND inside that edge's parametric extent.
/// Two properties matter, both measured on the throat:
///
/// * **Different samples may match different boundary edges.** By the time this
///   runs, `presplit_boundary_t_junctions` has split the rim at the cut's
///   endpoints, so the rim is a chain of arcs over one circle curve. A
///   full-rim cut lies across all of them; requiring a SINGLE edge to hold
///   every sample failed, and the cut survived. Each sample need only land on
///   SOME rim arc.
/// * **The band budgets for the marched residual.** The throat is a
///   near-tangent intersection; the marcher's positional error there is a few ×
///   the distance tolerance (measured 1.16e-6 at tol=1e-6). The band is
///   τ_coincide = 10·τ_weld, not 1·tol, so the marched curve reads as on the
///   rim. The extent check still keeps a cut on the *continuation* of a
///   boundary edge (same curve, different stretch), which genuinely splits.
///
/// This is deliberately NOT a length test. Retracing the boundary is what
/// drops a cut, at any length; a short cut in the face interior is kept, and a
/// long one that departs the boundary anywhere is kept. Discarding cuts for
/// being short would trade a visible defect for an invisible one — silently
/// dropping legitimate open branches.
pub(super) fn drop_cuts_coincident_with_boundary(
    graph: &mut IntersectionGraph,
    model: &BRepModel,
    tolerance: &Tolerance,
) {
    let tol = tolerance.distance();
    // Coincidence band. A cut handed to this filter is frequently a MARCHED
    // approximation of a surface-surface intersection, not an exact curve. Where
    // the two surfaces meet at a shallow angle — the nozzle throat, two coaxial
    // cones sharing an r=6 rim — the marcher's corrector drives its constraint
    // residual to `tol`, but the near-tangency amplifies that into a positional
    // error of a few × `tol` (measured 1.16e-6 at tol=1e-6 on
    // `frustum_union_frustum_throat_27`). Judging "does this cut retrace an
    // existing boundary edge" at exactly 1·tol therefore rejects the throat
    // curve and lets it double the rim. This is a COINCIDENCE decision, so it
    // uses the kernel's coincidence band τ_coincide = 10·τ_weld (see
    // math::tolerance) — wide enough for the marched residual, still far tighter
    // than any real feature offset.
    const COINCIDENCE_BAND_FACTOR: f64 = 10.0;
    let band = tol * COINCIDENCE_BAND_FACTOR;
    let band_sq = band * band;

    // Interior samples of an edge, as fractions of its parametric range. Five
    // rather than three: a cut that merely CROSSES a boundary edge touches it at
    // isolated points, and the more interior samples must all lie on the
    // boundary, the harder it is for a crossing to masquerade as a retrace.
    // Endpoints are excluded — a cut legitimately shares those with the
    // boundary.
    const SAMPLE_FRACTIONS: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];

    let sample_edge = |eid: EdgeId| -> Option<Vec<Point3>> {
        let e = model.edges.get(eid)?;
        let c = model.curves.get(e.curve_id)?;
        let (t0, t1) = (e.param_range.start, e.param_range.end);
        SAMPLE_FRACTIONS
            .iter()
            .map(|f| {
                c.evaluate(t0 + (t1 - t0) * f)
                    .ok()
                    .map(|p: crate::primitives::curve::CurvePoint| p.position)
            })
            .collect()
    };

    let boundary_ids: Vec<EdgeId> = graph
        .edges
        .iter()
        .filter(|(_, ge)| ge.edge_type == EdgeType::Boundary)
        .map(|(&eid, _)| eid)
        .collect();

    // True when a single interior sample lies on SOME boundary edge's curve
    // within the coincidence band AND within that edge's own parametric extent.
    //
    // Different samples of one cut may be covered by DIFFERENT boundary edges.
    // A rim that `presplit_boundary_t_junctions` fragmented into arcs is still
    // ONE boundary, and a cut that retraces the whole rim projects each of its
    // samples onto whichever arc that stretch became. The earlier formulation
    // asked a single boundary edge to contain EVERY sample; the full-circle
    // throat cut lies across three rim arcs, no one of which holds all five
    // samples, so it was wrongly kept and doubled the rim.
    let covered = |p: &Point3| -> bool {
        boundary_ids.iter().any(|&beid| {
            let Some(be) = model.edges.get(beid) else {
                return false;
            };
            let Some(bc) = model.curves.get(be.curve_id) else {
                return false;
            };
            let (bt0, bt1) = (be.param_range.start, be.param_range.end);
            let (lo, hi) = if bt0 <= bt1 { (bt0, bt1) } else { (bt1, bt0) };
            // Parametric slack proportional to the extent: absorbs the
            // projection's own convergence residual without admitting a
            // neighbouring stretch of the same curve.
            let slack = ((hi - lo).abs() * 1.0e-6).max(1.0e-9);
            match bc.closest_point(p, *tolerance) {
                Ok((t, foot)) => {
                    let d = *p - foot;
                    let on_curve = d.x * d.x + d.y * d.y + d.z * d.z <= band_sq;
                    let in_extent = t >= lo - slack && t <= hi + slack;
                    on_curve && in_extent
                }
                Err(_) => false,
            }
        })
    };

    let redundant: Vec<EdgeId> = graph
        .edges
        .iter()
        .filter(|(_, ge)| ge.edge_type == EdgeType::Splitting)
        .filter_map(|(&eid, _)| {
            let cut = sample_edge(eid)?;
            // EVERY interior sample must lie on the boundary. A cut that merely
            // crosses the boundary, or bulges into the face interior (a "bite"),
            // has at least one sample off it and is kept. Dropping is driven by
            // retracing the boundary, never by length — a short interior cut
            // survives.
            if cut.iter().all(&covered) {
                Some(eid)
            } else {
                None
            }
        })
        .collect();

    for eid in redundant {
        graph.edges.remove(&eid);
        for node in graph.nodes.values_mut() {
            node.incident_edges.remove(&eid);
        }
    }
}
