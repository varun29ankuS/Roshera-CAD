use super::*;

/// Build shells from selected faces.
///
/// Creates proper B-Rep topology: for each face, create a Loop from its boundary edges,
/// create a Face referencing the surface and loop, add faces to a Shell.
/// Rewrite each face's edge references so that geometrically coincident
/// edges (different `EdgeId`s at the same 3D positions, the artefact of
/// independent vertex registration across operand solids) collapse onto
/// a single canonical `EdgeId`. See the call site in
/// `build_shells_from_faces` for the motivating failure mode.
///
/// Orientation contract: each `(EdgeId, forward)` pair in
/// `boundary_edges` / `inner_loops` records whether the loop traverses
/// the edge `start_vertex → end_vertex` (`forward=true`) or
/// `end_vertex → start_vertex` (`forward=false`). When we substitute
/// the canonical edge for a duplicate that ran in the opposite
/// direction, we flip `forward` so the loop's geometric walk is
/// unchanged.
/// Weld imprint-RESIDUAL duplicate vertices left after the per-face splits.
///
/// `build_shared_corner_endpoints` clusters the cut-arc ENDPOINTS into one
/// welded corner per pocket corner *before* the arrangements run, so the
/// freeform operand's opening closes into a clean loop on identical corner
/// vertices. But a planar cutter face (a box cap / wall) can re-introduce a
/// near-duplicate of a welded corner DURING its own arrangement: where the same
/// imprinted arc is split against that face's boundary, the split lands at the
/// arc's RAW (pre-weld) endpoint position rather than the welded corner. The
/// two vertices then sit a tiny imprint RESIDUAL apart — above the global weld
/// tolerance (so `canonicalise_face_edges_by_position`'s 1e-12 position match
/// never unifies them) yet far below any real feature dimension.
///
/// Concretely, the w03 through-slot: the +Y opening corner is welded at
/// y = 3.8667, but the z = const box-cap face splits the shared arc at the raw
/// y = 3.8612 — a 0.0055 residual. The box-cap arc therefore becomes
/// `corner → raw → raw → corner` (two ~0.0055 slivers around the real middle
/// piece), shares no edge with the barrel opening's single full arc, and the
/// tunnel wall strands into its own shell (euler -5, 72 boundary edges).
///
/// This pass closes that gap WITHOUT touching the global weld tolerance or the
/// mesh: it detects the residual band the same way `build_shared_corner_
/// endpoints` does — the widest multiplicative jump in the sorted cross-vertex
/// distance list, required to be ≥4× and capped below the feature band so two
/// distinct features can never merge — then, for vertices within that band,
/// retargets each face-loop edge's model endpoints to a single canonical vertex
/// and DROPS any edge that collapses to zero extent (a sliver). The middle
/// piece's endpoints become the welded corners, so it now keys identically to
/// the freeform arc and `canonicalise` unifies them into one shared edge ⇒ one
/// shell. Purely topological: vertex POSITIONS are never moved, so geometry and
/// every analytic-boolean verdict (poke_matrix) are unchanged when no residual
/// band exists (the common case — the pass is then a no-op).
pub(super) fn weld_imprint_residual_vertices(
    model: &mut BRepModel,
    faces: &mut [SplitFace],
    tolerance: &Tolerance,
) {
    // GATE: this residual only exists for FREEFORM corefinement. A
    // surface–surface intersection curve between two freeform (or freeform ×
    // analytic) faces is FITTED independently per cutter face, so a shared
    // pocket corner is reproduced at slightly different positions on each face
    // (the SSI fit residual) — exactly what `build_shared_corner_endpoints`
    // partly welds and this pass finishes. A boolean among ANALYTIC faces only
    // (plane/cylinder/sphere/cone) has its corners minted EXACTLY by the
    // analytic splitters; there is no fit residual, and the gap-jump heuristic
    // must never run there (it would mistake a small-but-REAL analytic feature
    // — e.g. a sphere corner-poke cap, a cone axial-poke band — for a residual
    // and merge distinct vertices, corrupting the analytic core / poke_matrix).
    // Require at least one non-analytic surface among the faces before acting.
    let any_freeform = faces.iter().any(|f| {
        model
            .surfaces
            .get(f.surface)
            .map(|s| {
                matches!(
                    s.surface_type(),
                    SurfaceType::NURBS
                        | SurfaceType::BSpline
                        | SurfaceType::Ruled
                        | SurfaceType::SurfaceOfRevolution
                        | SurfaceType::Offset
                )
            })
            .unwrap_or(false)
    });
    if !any_freeform {
        return;
    }

    // #35 Slice-2 immunization: vertices on a `QsicCurve` cut arc are
    // minted EXACTLY (shared analytic quarter-point evaluations on both
    // operand walls) — they carry no fit residual by construction, and the
    // near-tangent unequal-bore configuration puts the two quartic ovals a
    // REAL feature gap of `2·√(r_max²−r_min²)` apart (0.894 at r10/r9.99).
    // Left in the spectrum, that isthmus reads as the "residual band" of the
    // gap-jump heuristic (the block's extruded RuledSurface walls satisfy
    // the freeform gate above) and the two ovals' side vertices get merged
    // — cross-wiring the window loops and double-covering the wall
    // (measured: euler −6, oriented=false, 1068 self-conflicts). Exclude
    // them from both the weld set and the distance spectrum.
    let quartic_vids: HashSet<VertexId> = {
        let mut set = HashSet::new();
        for face in faces.iter() {
            for &(eid, _) in face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten())
            {
                if let Some(edge) = model.edges.get(eid) {
                    let is_quartic = model
                        .curves
                        .get(edge.curve_id)
                        .map(|c| {
                            c.as_any()
                                .downcast_ref::<crate::primitives::qsic_curve::QsicCurve>()
                                .is_some()
                        })
                        .unwrap_or(false);
                    if is_quartic {
                        set.insert(edge.start_vertex);
                        set.insert(edge.end_vertex);
                    }
                }
            }
        }
        set
    };

    // Collect every vertex any face loop touches, with its position, deduped.
    let mut verts: Vec<(VertexId, Point3)> = Vec::new();
    {
        let mut seen: HashSet<VertexId> = HashSet::new();
        for face in faces.iter() {
            for &(eid, _) in face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten())
            {
                if let Some(edge) = model.edges.get(eid) {
                    for vid in [edge.start_vertex, edge.end_vertex] {
                        if vid == crate::primitives::vertex::INVALID_VERTEX_ID {
                            continue;
                        }
                        if quartic_vids.contains(&vid) {
                            continue;
                        }
                        if !seen.insert(vid) {
                            continue;
                        }
                        if let Some(p) = model.vertices.get_position(vid) {
                            verts.push((vid, Point3::new(p[0], p[1], p[2])));
                        }
                    }
                }
            }
        }
    }
    let n = verts.len();
    if n < 2 {
        return;
    }

    let global_tol = tolerance.distance();

    // Cross-vertex distances, ascending. Pairs already within the global weld
    // tolerance are excluded — those are exact duplicates `canonicalise` handles.
    let mut pair_dists: Vec<f64> = Vec::new();
    for i in 0..n {
        for j in (i + 1)..n {
            let d = (verts[i].1 - verts[j].1).magnitude();
            if d > global_tol {
                pair_dists.push(d);
            }
        }
    }
    if pair_dists.is_empty() {
        return;
    }
    pair_dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // Residual band = the LOW tail below the widest ≥4× multiplicative jump in
    // the sorted distance list. A fit residual (~1e-2) sits orders below any
    // real feature dimension, so the two are separated by a wide multiplicative
    // gap. We anchor the band radius at the GEOMETRIC MEAN of that gap
    // (`√(lo·hi)`) — the natural separator of two multiplicative bands — rather
    // than the arithmetic midpoint, so the radius hugs the residual side and
    // can NEVER reach toward a real feature even when the upper band is large
    // (e.g. a 2 mm slot above 5 µm residuals: arithmetic midpoint ≈ 1 mm would
    // be perilously permissive; geometric mean ≈ 0.1 mm stays an order below the
    // feature). The ≥4× jump requirement guarantees two distinct features are
    // never linked. No qualifying jump ⇒ no residual duplicates ⇒ nothing to do.
    let radius = {
        let mut radius = global_tol;
        let mut best_ratio = 4.0;
        for w in pair_dists.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            if lo <= global_tol {
                continue;
            }
            let ratio = hi / lo;
            if ratio > best_ratio {
                best_ratio = ratio;
                radius = (lo * hi).sqrt();
            }
        }
        radius
    };
    if radius <= global_tol {
        return;
    }
    let radius_sq = radius * radius;

    // The residual this pass absorbs lies between the ends of CUT curves this
    // boolean fitted. A piece of an operand's OWN edge -- an edge on the same
    // carrier curve as an edge of its fragment's original face -- is real
    // material boundary however short: its two ends are never welded, so it
    // is never dropped. (The blister tray's dome rims were cut 0.054 and
    // 0.039 from their seam vertices; the gap-jump band took those real
    // pieces for residue and welded the section's corners onto the seams.)
    let operand_pieces: HashSet<(VertexId, VertexId)> = {
        let mut original_curves: HashSet<CurveId> = HashSet::new();
        for face in faces.iter() {
            let Some(original) = model.faces.get(face.original_face) else {
                continue;
            };
            for loop_id in original.all_loops() {
                if let Some(lp) = model.loops.get(loop_id) {
                    for &eid in &lp.edges {
                        if let Some(e) = model.edges.get(eid) {
                            original_curves.insert(e.curve_id);
                        }
                    }
                }
            }
        }
        let mut pairs = HashSet::new();
        for face in faces.iter() {
            for &(eid, _) in face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten())
            {
                if let Some(e) = model.edges.get(eid) {
                    if e.start_vertex != e.end_vertex && original_curves.contains(&e.curve_id) {
                        let (a, b) = (e.start_vertex, e.end_vertex);
                        pairs.insert((a.min(b), a.max(b)));
                    }
                }
            }
        }
        pairs
    };

    // Single-linkage union-find over the residual band.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut Vec<usize>, mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut linked = false;
    for i in 0..n {
        for j in (i + 1)..n {
            let (a, b) = (verts[i].0, verts[j].0);
            if operand_pieces.contains(&(a.min(b), a.max(b))) {
                continue;
            }
            if (verts[i].1 - verts[j].1).magnitude_squared() <= radius_sq {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                    linked = true;
                }
            }
        }
    }
    if !linked {
        return;
    }
    // A cluster that reached both ends of an operand piece through a third
    // vertex would still weld it away: such a cluster is not welded at all.
    let index_of: HashMap<VertexId, usize> = verts
        .iter()
        .enumerate()
        .map(|(i, &(v, _))| (v, i))
        .collect();
    let mut spoiled: HashSet<usize> = HashSet::new();
    for &(a, b) in &operand_pieces {
        if let (Some(&ia), Some(&ib)) = (index_of.get(&a), index_of.get(&b)) {
            let (ra, rb) = (find(&mut parent, ia), find(&mut parent, ib));
            if ra == rb {
                spoiled.insert(ra);
            }
        }
    }

    // Canonical VertexId per cluster: the smallest id in the cluster (stable and
    // deterministic). Map every member vertex to it.
    let mut cluster_min: HashMap<usize, VertexId> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        let entry = cluster_min.entry(r).or_insert(verts[i].0);
        if verts[i].0 < *entry {
            *entry = verts[i].0;
        }
    }
    let mut canon: HashMap<VertexId, VertexId> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        if spoiled.contains(&r) {
            continue;
        }
        if let Some(&cv) = cluster_min.get(&r) {
            canon.insert(verts[i].0, cv);
        }
    }

    // Retarget each loop edge's model endpoints to canonical vertices; drop any
    // edge whose endpoints collapse to one (a residual sliver). A genuine
    // closed-curve edge (start == end by construction) is left intact.
    let rewrite = |entries: &mut Vec<(EdgeId, bool)>, model: &mut BRepModel| {
        let mut out: Vec<(EdgeId, bool)> = Vec::with_capacity(entries.len());
        for &(eid, fwd) in entries.iter() {
            let Some(edge) = model.edges.get(eid) else {
                out.push((eid, fwd));
                continue;
            };
            let closed = edge.start_vertex == edge.end_vertex;
            let cs = *canon.get(&edge.start_vertex).unwrap_or(&edge.start_vertex);
            let ce = *canon.get(&edge.end_vertex).unwrap_or(&edge.end_vertex);
            if cs == ce && !closed {
                // Residual sliver — collapses to a point. Drop from the loop.
                continue;
            }
            if let Some(e) = model.edges.get_mut(eid) {
                e.start_vertex = cs;
                e.end_vertex = ce;
            }
            out.push((eid, fwd));
        }
        *entries = out;
    };

    let mut bedges: Vec<Vec<(EdgeId, bool)>> = Vec::with_capacity(faces.len());
    let mut iloops: Vec<Vec<Vec<(EdgeId, bool)>>> = Vec::with_capacity(faces.len());
    for face in faces.iter() {
        bedges.push(face.boundary_edges.clone());
        iloops.push(face.inner_loops.clone());
    }
    for be in bedges.iter_mut() {
        rewrite(be, model);
    }
    for il in iloops.iter_mut() {
        for hole in il.iter_mut() {
            rewrite(hole, model);
        }
    }
    for (idx, face) in faces.iter_mut().enumerate() {
        face.boundary_edges = std::mem::take(&mut bedges[idx]);
        face.inner_loops = std::mem::take(&mut iloops[idx]);
    }

    if pipeline_trace_enabled() {
        let merged = canon.iter().filter(|(v, c)| v != c).count();
        eprintln!(
            "[bool] stage=weld_imprint_residual_vertices radius={radius:.5} merged_vertices={merged}"
        );
    }
}

/// Resolve T-junctions left by *asymmetric* per-face splitting before
/// canonicalisation.
///
/// When a cut curve crosses a periodic surface's parametric seam, the periodic
/// face (e.g. a torus) is forced to split that curve at the seam — minting an
/// interior vertex `vB` and two short arcs — while a non-periodic neighbour
/// (e.g. a planar box wall) imprints the same geometric curve as a single long
/// arc with no `vB`. The two faces then disagree on segmentation: the torus
/// references `[…(vA,vB),(vB,vC)…]` and the box references `[…(vA,vC)…]`,
/// sharing no edge across that span. `canonicalise_face_edges_by_position`
/// keys on the canonical vertex pair, so it cannot reconcile a long arc against
/// two short ones — the rim then samples at different points per face and the
/// tessellation fails to weld (open boundary at that oval).
///
/// This pass heals the asymmetry: for every edge referenced by any face, it
/// finds *foreign* vertices (endpoints contributed by other faces) lying on the
/// edge's curve **interior**, and splits the edge at each — reusing the foreign
/// `VertexId` as the split vertex so both sides now share it. After healing,
/// every face along a shared curve carries the identical fine segmentation and
/// `canonicalise` unifies the arcs by vertex pair. The seam vertex does not
/// exist until the periodic face is split, so this must run post-split (it
/// cannot be hoisted to the graph-level `presplit_boundary_t_junctions`).
pub(super) fn heal_t_junctions_across_faces(
    model: &mut BRepModel,
    faces: &mut [SplitFace],
    tolerance: &Tolerance,
) {
    // Candidate split vertices: every vertex any face's loops touch, deduped by
    // VertexId, with its 3D position read once.
    let mut candidates: Vec<(VertexId, Point3)> = Vec::new();
    {
        let mut seen: HashSet<VertexId> = HashSet::new();
        for face in faces.iter() {
            for &(eid, _) in face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten())
            {
                if let Some(edge) = model.edges.get(eid) {
                    for vid in [edge.start_vertex, edge.end_vertex] {
                        if vid == crate::primitives::vertex::INVALID_VERTEX_ID {
                            continue;
                        }
                        if !seen.insert(vid) {
                            continue;
                        }
                        if let Some(p) = model.vertices.get_position(vid) {
                            candidates.push((vid, Point3::new(p[0], p[1], p[2])));
                        }
                    }
                }
            }
        }
    }

    // Unique edges referenced by any loop.
    let mut edge_ids: Vec<EdgeId> = Vec::new();
    {
        let mut seen: HashSet<EdgeId> = HashSet::new();
        for face in faces.iter() {
            for &(eid, _) in face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten())
            {
                if seen.insert(eid) {
                    edge_ids.push(eid);
                }
            }
        }
    }

    let tol = tolerance.distance();
    let tol_sq = tol * tol;
    const ENDPOINT_EPS: f64 = 1e-9;

    // For each edge, the ordered (forward curve-param) sub-edge sequence it was
    // split into. Edges with no interior foreign vertex are absent.
    let mut split_map: HashMap<EdgeId, Vec<EdgeId>> = HashMap::new();

    for &eid in &edge_ids {
        let original = match model.edges.get(eid) {
            Some(e) => e.clone(),
            None => continue,
        };
        let curve = match model.curves.get(original.curve_id) {
            Some(c) => c,
            None => continue,
        };
        let range_len = original.param_range.end - original.param_range.start;
        if range_len.abs() < 1e-15 {
            continue;
        }

        // Collect interior split points: foreign vertices on this curve.
        let mut splits: Vec<(f64, VertexId)> = Vec::new();
        for &(vid, pos) in &candidates {
            if vid == original.start_vertex || vid == original.end_vertex {
                continue;
            }
            let (t_curve, projected) = match curve.closest_point(&pos, *tolerance) {
                Ok(hit) => hit,
                Err(_) => continue,
            };
            let d = projected - pos;
            if d.x * d.x + d.y * d.y + d.z * d.z > tol_sq {
                continue;
            }
            // PERIODIC WRAP: `closest_point` returns a param in the curve's base
            // domain (e.g. [0, 2π) for a circle), which can fall OUTSIDE this
            // edge's `param_range` even when the foreign vertex genuinely lies on
            // the edge interior. The canonical case is a full-circle rim edge
            // (start_vertex == end_vertex) whose seam sits at a non-zero angle:
            // its `param_range` is [θ_seam, θ_seam + period], so a foreign vertex
            // at a SMALLER angle reports a param below `range.start` → negative
            // local_t → the split was silently dropped, leaving a coincident rim
            // welded on only one operand (the "rocket" cone-base-on-cylinder-cap
            // bug: cyl top split into arcs, cone base left a closed circle → 279
            // open edges). For a periodic curve, shift the param by whole periods
            // into the edge's range before the endpoint test.
            let mut t_use = t_curve;
            let mut local_t = (t_use - original.param_range.start) / range_len;
            if !(ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&local_t) {
                if let Some(period) = curve.period() {
                    if period > 1e-12 {
                        let k = ((original.param_range.start - t_use) / period).ceil();
                        let cand = t_use + k * period;
                        let lt = (cand - original.param_range.start) / range_len;
                        if (ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&lt) {
                            t_use = cand;
                            local_t = lt;
                        }
                    }
                }
            }
            if !(ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&local_t) {
                continue;
            }
            splits.push((t_use, vid));
        }
        if splits.is_empty() {
            continue;
        }
        splits.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        splits.dedup_by(|a, b| a.1 == b.1 || (a.0 - b.0).abs() < ENDPOINT_EPS);

        // Materialise the sub-edges, reusing each foreign VertexId as the split
        // vertex so both sides share it. Mirror `presplit_boundary_t_junctions`.
        let mut sub_ids: Vec<EdgeId> = Vec::new();
        let mut remaining = original.clone();
        for (curve_t, split_vid) in &splits {
            let rlen = remaining.param_range.end - remaining.param_range.start;
            if rlen.abs() < 1e-15 {
                continue;
            }
            let lt = (*curve_t - remaining.param_range.start) / rlen;
            if !(ENDPOINT_EPS..(1.0 - ENDPOINT_EPS)).contains(&lt) {
                continue;
            }
            if *split_vid == remaining.start_vertex || *split_vid == remaining.end_vertex {
                continue;
            }
            let (mut first_half, mut second_half) = remaining.split_at(lt);
            first_half.end_vertex = *split_vid;
            second_half.start_vertex = *split_vid;
            sub_ids.push(model.edges.add(first_half));
            remaining = second_half;
        }
        if sub_ids.is_empty() {
            continue;
        }
        sub_ids.push(model.edges.add(remaining));
        split_map.insert(eid, sub_ids);
    }

    if split_map.is_empty() {
        return;
    }

    // Rewrite every loop entry referencing a split edge into its ordered
    // sub-edge sequence. Forward traversal walks the sub-edges in curve-param
    // order (all forward); reverse traversal walks them last-to-first (all
    // reversed).
    let rewrite = |entries: &mut Vec<(EdgeId, bool)>| {
        let mut out: Vec<(EdgeId, bool)> = Vec::with_capacity(entries.len());
        for &(eid, fwd) in entries.iter() {
            match split_map.get(&eid) {
                Some(subs) => {
                    if fwd {
                        for &s in subs {
                            out.push((s, true));
                        }
                    } else {
                        for &s in subs.iter().rev() {
                            out.push((s, false));
                        }
                    }
                }
                None => out.push((eid, fwd)),
            }
        }
        *entries = out;
    };

    for face in faces.iter_mut() {
        rewrite(&mut face.boundary_edges);
        for inner in face.inner_loops.iter_mut() {
            rewrite(inner);
        }
    }

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool] stage=heal_t_junctions split_edges={}",
            split_map.len()
        );
    }
}

pub(super) fn canonicalise_face_edges_by_position(
    model: &BRepModel,
    faces: &mut [SplitFace],
) -> HashMap<VertexId, VertexId> {
    // Step 1: collect every vertex touched by any face's edges, with
    // its 3D position. De-duplicate by VertexId so positions are read
    // exactly once.
    let mut touched_vids: Vec<(VertexId, [f64; 3])> = Vec::new();
    {
        let mut seen: HashSet<VertexId> = HashSet::new();
        for face in faces.iter() {
            let walk = face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten());
            for &(eid, _) in walk {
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

    // Step 2: pairwise canonicalise vertices by 3D position. The first
    // VertexId at each geometric position wins. O(N²) where N = unique
    // touched vertices — bounded by a few dozen for typical Boolean
    // outputs, negligible vs. upstream arrangement cost.
    // Slice 5 (tolerance authority): the canonicalisation ball is τ_weld²
    // (formerly a bare 1e-12) — the same identity scale as the vertex weld.
    let position_tol_sq: f64 = crate::math::tolerance::authority::TAU_WELD_SQ;
    let mut canon_v: HashMap<VertexId, VertexId> = HashMap::new();
    for i in 0..touched_vids.len() {
        let (vid, pos) = touched_vids[i];
        let mut canon = vid;
        for j in 0..i {
            let (other_vid, other_pos) = touched_vids[j];
            let dx = pos[0] - other_pos[0];
            let dy = pos[1] - other_pos[1];
            let dz = pos[2] - other_pos[2];
            if dx * dx + dy * dy + dz * dz <= position_tol_sq {
                canon = *canon_v.get(&other_vid).unwrap_or(&other_vid);
                break;
            }
        }
        canon_v.insert(vid, canon);
    }

    // Edge geometric midpoint (curve evaluated at its parametric centre).
    // Two edges sharing both endpoints are the SAME edge only if they also
    // share this midpoint — an arc and its chord (a "lune" from imprinting an
    // arc cut whose ends land on one straight boundary edge) have identical
    // endpoints but different midpoints and MUST NOT be merged, or the lune
    // collapses to a degenerate two-copies-of-one-edge face.
    let edge_mid = |eid: EdgeId| -> Option<Point3> {
        let edge = model.edges.get(eid)?;
        let curve = model.curves.get(edge.curve_id)?;
        let t = 0.5 * (edge.param_range.start + edge.param_range.end);
        curve.evaluate(t).ok().map(|p| p.position)
    };
    // Slice 5: same τ_weld² identity scale as the vertex canonicalisation.
    let mid_tol_sq = crate::math::tolerance::authority::TAU_WELD_SQ;

    // Step 3: build the canonical-edge map. Key is the unordered
    // (canonical_vid, canonical_vid) pair; because DISTINCT curves can share a
    // vertex pair, each key maps to a LIST of (EdgeId, midpoint, canonical
    // start) discriminated by geometry. The first edge at a given (pair,
    // midpoint) wins; later geometric duplicates remap to it.
    let mut canon_e: HashMap<(VertexId, VertexId), Vec<(EdgeId, Point3, VertexId)>> =
        HashMap::new();
    {
        let mut seen_e: HashSet<EdgeId> = HashSet::new();
        for face in faces.iter() {
            let walk = face
                .boundary_edges
                .iter()
                .chain(face.inner_loops.iter().flatten());
            for &(eid, _) in walk {
                if !seen_e.insert(eid) {
                    continue;
                }
                if let Some(edge) = model.edges.get(eid) {
                    let cs = *canon_v
                        .get(&edge.start_vertex)
                        .unwrap_or(&edge.start_vertex);
                    let ce = *canon_v.get(&edge.end_vertex).unwrap_or(&edge.end_vertex);
                    // cs == ce happens two ways: a GENUINE closed-curve edge
                    // (a full-circle rim, start_vertex == end_vertex by
                    // construction) or a DEGENERATE edge whose distinct
                    // endpoints collapsed onto one canonical vertex. Weld the
                    // former — two coincident rim circles sharing a seam vertex
                    // (a frustum∪frustum throat, a cone-on-cylinder cap) are
                    // otherwise left as TWO unmerged closed edges → odd Euler
                    // characteristic / non-manifold rim. Skip the latter (a
                    // zero-extent edge must not absorb anything). The midpoint
                    // (the circle's antipode) discriminates distinct circles
                    // that happen to share a seam vertex.
                    if cs == ce && edge.start_vertex != edge.end_vertex {
                        continue;
                    }
                    let key = if cs <= ce { (cs, ce) } else { (ce, cs) };
                    let Some(mid) = edge_mid(eid) else {
                        continue;
                    };
                    let bucket = canon_e.entry(key).or_default();
                    let dup = bucket.iter().any(|(_, m, _)| {
                        let d = *m - mid;
                        d.x * d.x + d.y * d.y + d.z * d.z <= mid_tol_sq
                    });
                    if !dup {
                        bucket.push((eid, mid, cs));
                    }
                }
            }
        }
    }

    // Step 4: rewrite each face's boundary_edges and inner_loops to
    // point to the canonical edge. Orientation flip handled per the
    // contract above. The canonical edge is the bucket entry whose midpoint
    // matches this edge's — so an arc and its chord remap independently.
    let remap = |entry: (EdgeId, bool), model: &BRepModel| -> (EdgeId, bool) {
        let (eid, forward) = entry;
        let edge = match model.edges.get(eid) {
            Some(e) => e,
            None => return entry,
        };
        let cs = *canon_v
            .get(&edge.start_vertex)
            .unwrap_or(&edge.start_vertex);
        let ce = *canon_v.get(&edge.end_vertex).unwrap_or(&edge.end_vertex);
        // Mirror the bucket-build guard: genuine closed-curve edges (full
        // circles) participate; degenerate collapsed edges do not.
        if cs == ce && edge.start_vertex != edge.end_vertex {
            return entry;
        }
        let key = if cs <= ce { (cs, ce) } else { (ce, cs) };
        let (Some(bucket), Some(mid)) = (canon_e.get(&key), edge_mid(eid)) else {
            return entry;
        };
        let matched = bucket.iter().find(|(_, m, _)| {
            let d = *m - mid;
            d.x * d.x + d.y * d.y + d.z * d.z <= mid_tol_sq
        });
        if let Some(&(canon_eid, _, canon_cs)) = matched {
            if canon_eid == eid {
                return entry;
            }
            let same_direction = cs == canon_cs;
            let new_forward = if same_direction { forward } else { !forward };
            return (canon_eid, new_forward);
        }
        entry
    };

    let mut remapped = 0usize;
    let mut total = 0usize;
    for face in faces.iter_mut() {
        for entry in face.boundary_edges.iter_mut() {
            total += 1;
            let old = *entry;
            *entry = remap(*entry, model);
            if entry.0 != old.0 {
                remapped += 1;
            }
        }
        for hole in face.inner_loops.iter_mut() {
            for entry in hole.iter_mut() {
                total += 1;
                let old = *entry;
                *entry = remap(*entry, model);
                if entry.0 != old.0 {
                    remapped += 1;
                }
            }
        }
    }

    if pipeline_trace_enabled() {
        let mut canonical_count = 0usize;
        for (vid, canon) in &canon_v {
            if vid != canon {
                canonical_count += 1;
            }
        }
        pipeline_trace(format_args!(
            "stage=canonicalise_face_edges_by_position touched_vids={} canonical_collapses={} unique_canonical_edges={} edge_remaps={}/{}",
            touched_vids.len(),
            canonical_count,
            canon_e.len(),
            remapped,
            total,
        ));
    }

    canon_v
}

/// F1b throat-weld shim — complete `canonicalise_face_edges_by_position` by
/// applying its position→canonical vertex map to the MODEL's edges, not just
/// the per-face edge references.
///
/// Why this is needed: `canonicalise_face_edges_by_position` rewrites which
/// `EdgeId` each face loop uses so geometrically-coincident edges collapse to
/// one, but it never touches the underlying edges' stored endpoints. For most
/// seams that is enough. It is NOT enough for two coincident CLOSED-CIRCLE
/// rims meeting at a shared throat (a frustum∪frustum de-Laval nozzle, a
/// cone-on-cylinder cap): each operand's throat rim is a full circle whose
/// seam vertex is also the endpoint of that operand's LATERAL SEAM line. The
/// two throat circle edges weld to one, but each operand's seam line still
/// points at its OWN throat vertex — and after F1b those two throat vertices
/// are DISTINCT (independent primitives no longer pre-share topology at
/// creation). The survivor `Vt_d` is then a duplicate vertex coincident with
/// the canonical `Vt_c`, referenced only through the seam line, giving an odd
/// Euler characteristic (`V(4)-E(5)+F(4)`) — a B-Rep-invalid nozzle.
///
/// The fix is for the Boolean to weld its OWN operands' coincident vertices
/// here (booleans imprint/weld their own operands — the same contract as the
/// edge canonicalisation above), rather than depending on creation-time
/// cross-solid vertex merge (which F1b deliberately removed).
///
/// STRICT SCOPE: the map is built ONLY from this operation's own split faces
/// (`canon_v`), and only edges referenced by those faces are rewritten. It
/// performs NO model-wide or cross-solid vertex search. Because F1b guarantees
/// independent solids own disjoint vertices, the only edges that can carry a
/// coincident-and-merged endpoint here are this operation's own operand edges —
/// so the weld cannot reach any unrelated solid. Merged-away vertices are left
/// in the store (harmless: the Euler/topology walk counts only vertices
/// reachable through referenced edges, and deleting them would require a
/// model-wide reference scan that this scope guard forbids).
pub(super) fn weld_canonical_vertices_into_model(
    model: &mut BRepModel,
    faces: &[SplitFace],
    canon_v: &HashMap<VertexId, VertexId>,
) {
    // Only edges reachable through this operation's faces (post-remap) may be
    // touched — the result shell's own boundary + hole loops.
    let mut edge_ids: HashSet<EdgeId> = HashSet::new();
    for face in faces.iter() {
        for &(eid, _) in face
            .boundary_edges
            .iter()
            .chain(face.inner_loops.iter().flatten())
        {
            edge_ids.insert(eid);
        }
    }

    for eid in edge_ids {
        if let Some(edge) = model.edges.get_mut(eid) {
            if let Some(&cs) = canon_v.get(&edge.start_vertex) {
                if cs != edge.start_vertex {
                    edge.start_vertex = cs;
                }
            }
            if let Some(&ce) = canon_v.get(&edge.end_vertex) {
                if ce != edge.end_vertex {
                    edge.end_vertex = ce;
                }
            }
        }
    }
}
