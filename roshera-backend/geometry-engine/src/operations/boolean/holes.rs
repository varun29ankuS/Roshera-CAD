use super::*;

/// Drop from a face pair's intersection every cut that lies entirely inside
/// a pre-existing hole of either PLANAR face: it bounds void on that face,
/// so it is a cut of neither (the pair-level member of the void-cut
/// filters; the hole test is `PlanarBoundary`'s exact one).
pub(super) fn drop_pair_curves_in_preexisting_holes(
    model: &BRepModel,
    fi: &mut FaceIntersection,
    tolerance: &Tolerance,
) {
    if fi.curves.is_empty() {
        return;
    }
    for face_id in [fi.face_a_id, fi.face_b_id] {
        let Some(boundary) = PlanarBoundary::of_holed_plane_face(model, face_id, tolerance) else {
            continue;
        };
        fi.curves.retain(|ic| {
            let Some(curve) = model.curves.get(ic.curve_id) else {
                return true;
            };
            let range = curve.parameter_range();
            let in_hole = cut_lies_in_a_hole(&boundary, curve, range.start, range.end, tolerance);
            if in_hole && pipeline_trace_enabled() {
                eprintln!(
                    "[bool]   pair-void filter: curve={:?} lies inside a pre-existing hole of face={:?} — dropped for BOTH operands",
                    ic.curve_id, face_id
                );
            }
            !in_hole
        });
        if fi.curves.is_empty() {
            return;
        }
    }
}
/// Remove any inner loop (hole) strictly contained within ANOTHER inner
/// loop of the same face. A face's holes must be pairwise disjoint — a hole
/// nested inside another hole is never valid B-Rep. This arises in a
/// DIFFERENCE when the cut is concentric-and-larger than a pre-existing
/// hole (e.g. a Ø54 counterbore over a Ø40 bore): the cut becomes the
/// face's inner boundary, the pre-existing smaller hole now lies inside the
/// removed material, and its loop is left dangling — open edges on the cap
/// (#34). Dropping the contained loop keeps only the outer-most hole, which
/// is the correct boundary. Same invariant as #27 part-1's nest-guard,
/// applied to a single face's finalized inner loops.
pub(super) fn drop_nested_inner_loops(model: &BRepModel, face: &mut SplitFace) {
    if face.inner_loops.len() < 2 {
        return;
    }
    // Drop EXACT-DUPLICATE inner loops first. The corefinement can emit the SAME
    // hole twice when two same-origin fragments (each carrying the hole) merge —
    // e.g. a through-bore's rim circle on a block end face after a 2nd Boolean —
    // leaving two identical inner loops. Every hole edge is then referenced twice
    // by this one face → a non-manifold rim (3 faces share the edge) → invalid
    // B-Rep → open mesh (#35). Dedup by the loop's edge-id set (orientation- and
    // order-independent); a valid face never lists the same hole twice.
    {
        let mut seen: HashSet<Vec<EdgeId>> = HashSet::new();
        face.inner_loops.retain(|lp| {
            let mut ids: Vec<EdgeId> = lp.iter().map(|&(e, _)| e).collect();
            ids.sort_unstable();
            seen.insert(ids)
        });
        if face.inner_loops.len() < 2 {
            return;
        }
    }
    let Some(surface) = model.surfaces.get(face.surface) else {
        return;
    };
    let loops_3d: Vec<Vec<Point3>> = face
        .inner_loops
        .iter()
        .map(|lp| extract_cycle_vertices_3d(&lp.iter().map(|&(e, _)| e).collect::<Vec<_>>(), model))
        .collect();
    // Tangent frame at the centroid of all inner-loop vertices (planar →
    // constant over the face; same construction as the other hole helpers).
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut sz = 0.0;
    let mut cnt = 0usize;
    for v in loops_3d.iter().flatten() {
        sx += v.x;
        sy += v.y;
        sz += v.z;
        cnt += 1;
    }
    if cnt == 0 {
        return;
    }
    let anchor = Point3::new(sx / cnt as f64, sy / cnt as f64, sz / cnt as f64);
    let tol = Tolerance::default();
    let Ok((u0, v0)) = surface.closest_point(&anchor, tol) else {
        return;
    };
    let Ok(sp) = surface.evaluate_full(u0, v0) else {
        return;
    };
    let Ok(e1) = sp.du.normalize() else {
        return;
    };
    let dv_perp = sp.dv - e1 * sp.dv.dot(&e1);
    let Ok(e2) = dv_perp.normalize() else {
        return;
    };
    let origin = sp.position;
    let project = |p: &Point3| -> (f64, f64) {
        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
        (d.dot(&e1), d.dot(&e2))
    };
    // Densified (arc-following) polygons. A few-arc circular hole (the B-Rep
    // stores bolt/bore rims as ~3 arcs) projected by its ENDPOINTS is an
    // inscribed chord triangle whose incircle is ~r/2 — so the nesting
    // containment below can mis-decide for CONCENTRIC curved holes (a Ø54
    // counterbore over a Ø40 bore), wrongly keeping or dropping a loop. Sample
    // each edge's curve so the projected polygon follows the arc (same fix as
    // the merge/partition containment, #85b / #35 lineage).
    let densify = |lp: &[(EdgeId, bool)]| -> Vec<(f64, f64)> {
        const SAMPLES: usize = 8;
        let mut poly: Vec<(f64, f64)> = Vec::with_capacity(lp.len() * SAMPLES);
        for &(eid, fwd) in lp {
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
                    poly.push(project(&p));
                }
            }
        }
        poly
    };
    let polys: Vec<Vec<(f64, f64)>> = face.inner_loops.iter().map(|lp| densify(lp)).collect();
    let n = polys.len();
    let mut drop = vec![false; n];
    for i in 0..n {
        if polys[i].len() < 3 {
            continue;
        }
        for j in 0..n {
            if i == j || drop[j] || polys[j].len() < 3 {
                continue;
            }
            // inner loop i lies strictly inside inner loop j → i is nested → drop it.
            if uv_polygon_strictly_contains(&polys[j], &polys[i]) {
                drop[i] = true;
                break;
            }
        }
    }
    if drop.iter().any(|&d| d) {
        let kept: Vec<_> = face
            .inner_loops
            .drain(..)
            .enumerate()
            .filter_map(|(i, lp)| if drop[i] { None } else { Some(lp) })
            .collect();
        face.inner_loops = kept;
    }
}

/// Partition cycles emitted by `extract_regions` into "outer fragment"
/// cycles and "pre-existing hole" cycles, and route each hole to the
/// outer fragment whose interior contains it.
///
/// **Why**: when the input face already has `inner_loops` (e.g. a hole
/// imprinted by a previous boolean), the DCEL arrangement walks every
/// CCW cycle and emits each as a separate region — including the
/// hole's own boundary, traversed CCW from inside the hole. That
/// "phantom" cycle has positive signed area and survives the
/// `extract_regions` filter, but its interior is empty space (no
/// material). Downstream stages cannot tell it apart from a real
/// outer fragment, so it becomes a separate SplitFace, leaks into
/// `select_faces_for_operation`, and breaks topology reconstruction
/// (phantom-keyed connected components become spurious inner shells).
///
/// **Detection**: build an orthonormal tangent frame at the face's
/// anchor; project each cycle and each of the input face's existing
/// `inner_loops` to 2D; a cycle whose centroid lies inside any
/// original `inner_loop` polygon is a pre-existing hole.
///
/// **Routing**: for every hole, find the outer cycle whose 2D polygon
/// contains the hole's centroid and attach the **reversed** hole edge
/// list (winding flipped to match the `LoopType::Inner` convention)
/// to that outer cycle's slot in `attached_holes`. Holes whose outer
/// cannot be identified are dropped — leaving the kernel in the
/// pre-fix behaviour for that fragment, which is safe (the fragment
/// returns as an outer cycle and downstream stages handle the
/// resulting topology as before).
pub(super) fn partition_outer_and_pre_existing_hole_cycles(
    loops: Vec<Vec<(EdgeId, bool)>>,
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
) -> (Vec<Vec<(EdgeId, bool)>>, Vec<Vec<Vec<(EdgeId, bool)>>>) {
    let n = loops.len();
    let no_holes = || -> Vec<Vec<Vec<(EdgeId, bool)>>> { vec![Vec::new(); n] };

    if n == 0 {
        return (loops, Vec::new());
    }

    // Gather the input face's existing inner_loops as edge sequences.
    let original_inner_loop_edges: Vec<Vec<EdgeId>> = match model.faces.get(face_id) {
        Some(face) => face
            .inner_loops
            .iter()
            .filter_map(|&lid| model.loops.get(lid).map(|l| l.edges.clone()))
            .collect(),
        None => return (loops, no_holes()),
    };
    if original_inner_loop_edges.is_empty() {
        return (loops, no_holes());
    }
    // The face's original OUTER-loop edges — used to identify the GENUINE outer
    // cycle among the split cycles (the one that re-traces part of the original
    // boundary), distinct from a wholly-interior NEW island cut (a fresh pocket
    // opening, which `extract_regions` also emits as a CCW cycle but which the
    // island pass — not this one — attaches). Without this distinction a
    // chained second pocket's island is mis-counted as an "outer", defeating the
    // single-outer attachment and leaving the genuine pre-existing hole's
    // centroid test to run against a periodic-wrapped outer (which folds in the
    // tangent-plane projection and wrongly rejects it).
    let original_outer_edge_set: std::collections::HashSet<EdgeId> = match model
        .faces
        .get(face_id)
        .and_then(|f| model.loops.get(f.outer_loop))
    {
        Some(l) => l.edges.iter().copied().collect(),
        None => std::collections::HashSet::new(),
    };

    let surface = match model.surfaces.get(surface_id) {
        Some(s) => s,
        None => return (loops, no_holes()),
    };

    // 3D vertex polygons for the surviving cycles. Used downstream
    // to attach each phantom hole to the outer cycle whose 2D
    // polygon contains its centroid. The pre-existing-hole edges
    // themselves don't need 2D projection — phantom-hole detection
    // is by edge-set identity below, not by centroid containment.
    let cycle_verts_3d: Vec<Vec<Point3>> = loops
        .iter()
        .map(|cycle| {
            let eids: Vec<EdgeId> = cycle.iter().map(|(e, _)| *e).collect();
            extract_cycle_vertices_3d(&eids, model)
        })
        .collect();

    // Anchor for the tangent frame: centroid of cycle vertices.
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut sz = 0.0f64;
    let mut count = 0usize;
    for v in cycle_verts_3d.iter().flatten() {
        sx += v.x;
        sy += v.y;
        sz += v.z;
        count += 1;
    }
    if count == 0 {
        return (loops, no_holes());
    }
    let anchor = Point3::new(sx / count as f64, sy / count as f64, sz / count as f64);

    let tol = Tolerance::default();
    let (u0, v0) = match surface.closest_point(&anchor, tol) {
        Ok(uv) => uv,
        Err(_) => return (loops, no_holes()),
    };
    let sp = match surface.evaluate_full(u0, v0) {
        Ok(s) => s,
        Err(_) => return (loops, no_holes()),
    };
    let origin = sp.position;
    let e1 = match sp.du.normalize() {
        Ok(v) => v,
        Err(_) => return (loops, no_holes()),
    };
    let dv_perp = sp.dv - e1 * sp.dv.dot(&e1);
    let e2 = match dv_perp.normalize() {
        Ok(v) => v,
        Err(_) => return (loops, no_holes()),
    };

    let project = |p: &Point3| -> (f64, f64) {
        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
        (d.dot(&e1), d.dot(&e2))
    };

    // Densified (arc-following) 2D polygons. CRITICAL for #35: the
    // hole-to-outer ATTACHMENT below tests each hole's centroid against the
    // outer polygon. Built from cycle ENDPOINTS only, a curved outer rim (an
    // r40 cap split into ~3 arcs) becomes an inscribed chord triangle whose
    // incircle is ~r/2, so a pre-existing hole near the rim (a bolt hole at
    // radius 30) tests OUTSIDE the outer and is NOT attached — the hole is
    // dropped and its wall strands as its own shell (#35 chained-difference
    // residual: 3rd+ hole into a multi-hole cap). Sample each boundary edge's
    // curve so the polygon follows the arc (mirrors the merge-stage fix and
    // `is_point_in_face`).
    let densify_2d = |cycle: &[(EdgeId, bool)]| -> Vec<(f64, f64)> {
        const SAMPLES: usize = 8;
        let mut poly: Vec<(f64, f64)> = Vec::with_capacity(cycle.len() * SAMPLES);
        for &(eid, fwd) in cycle {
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
                    poly.push(project(&p));
                }
            }
        }
        poly
    };
    let cycle_polys_2d: Vec<Vec<(f64, f64)>> = loops.iter().map(|c| densify_2d(c)).collect();

    let centroid_2d = |poly: &[(f64, f64)]| -> Option<(f64, f64)> {
        if poly.len() < 3 {
            return None;
        }
        let (cx, cy) = poly
            .iter()
            .fold((0.0f64, 0.0f64), |(ax, ay), &(x, y)| (ax + x, ay + y));
        let m = poly.len() as f64;
        Some((cx / m, cy / m))
    };

    // Classify each cycle as a phantom of a pre-existing hole.
    //
    // **Identity test**: a DCEL phantom hole cycle re-traces the SAME
    // edges as the original `inner_loop` (it just walks them in the
    // opposite direction, since `LoopType::Inner` is stored CW
    // relative to the face normal). Match by edge-set equality
    // (direction-ignoring).
    //
    // This replaces an earlier centroid-in-polygon heuristic that
    // misfired when an outer cycle's centroid happened to coincide
    // with one of the inner_loops' centroids — e.g. when the outer
    // perimeter of a 12×6 box cap has centroid (6, 3) and a prior
    // cut created a hole at cx=6 with centroid (6, 3). Both
    // centroids project to the same UV point and the outer cap got
    // misclassified as a hole, collapsing the entire cap fragment.
    // See `sequential_chain_4_cuts` (task #43).
    use std::collections::HashSet;
    let original_edge_sets: Vec<HashSet<EdgeId>> = original_inner_loop_edges
        .iter()
        .map(|edges| edges.iter().copied().collect())
        .collect();
    let mut is_hole = vec![false; n];
    for i in 0..n {
        let cycle_edges: HashSet<EdgeId> = loops[i].iter().map(|(e, _)| *e).collect();
        for original in &original_edge_sets {
            if !original.is_empty() && cycle_edges == *original {
                is_hole[i] = true;
                break;
            }
        }
    }

    let outer_indices: Vec<usize> = (0..n).filter(|&i| !is_hole[i]).collect();
    let hole_indices: Vec<usize> = (0..n).filter(|&i| is_hole[i]).collect();

    if hole_indices.is_empty() {
        return (loops, no_holes());
    }

    // Attach each hole to the outer whose 2D polygon contains its
    // centroid. Reverse the edge list and flip each forward bit so the
    // hole winding is opposite the outer's, per LoopType::Inner.
    let mut attachments: Vec<Vec<Vec<(EdgeId, bool)>>> = vec![Vec::new(); outer_indices.len()];
    // The GENUINE outer cycle re-traces part of the face's ORIGINAL outer loop
    // (its seam / cap-rim boundary); a chained NEW pocket opening is also emitted
    // as a CCW cycle but consists wholly of fresh cut edges (a wholly-interior
    // island). Distinguish them by edge-set overlap with the original outer loop
    // so the pre-existing hole attaches to the real outer, not the island.
    let outer_overlap = |pos: usize| -> usize {
        let o = outer_indices[pos];
        loops[o]
            .iter()
            .filter(|(e, _)| original_outer_edge_set.contains(e))
            .count()
    };
    // The genuine outer = the outer cycle with the most original-outer edges; if
    // none overlaps (every original outer edge was re-split), fall back to the
    // largest-area projected polygon (the wrap-around boundary dominates any
    // interior island in tangent-plane extent). Area ties are decided EXACTLY
    // (EXACT PREDICATES Slice 3, census row #8: `math::polygon_area_cmp_2d` —
    // the sign of |A₁|−|A₂| by expansion difference, no subtraction rounding;
    // an f64 area compare could flip for near-equal fragments and hand the
    // hole to the wrong owner).
    let genuine_outer_pos: Option<usize> = if outer_indices.is_empty() {
        None
    } else {
        let mut best = 0usize;
        let mut best_overlap = outer_overlap(0);
        for pos in 1..outer_indices.len() {
            let ov = outer_overlap(pos);
            let better = ov > best_overlap
                || (ov == best_overlap
                    && crate::math::polygon_area_cmp_2d(
                        &cycle_polys_2d[outer_indices[pos]],
                        &cycle_polys_2d[outer_indices[best]],
                    ) == std::cmp::Ordering::Greater);
            if better {
                best = pos;
                best_overlap = ov;
            }
        }
        Some(best)
    };

    for &h in &hole_indices {
        // Try the centroid-in-polygon test first (handles a planar cap with
        // several genuine outer fragments). For a periodic freeform outer the
        // projection folds and the test fails, so fall back to the genuine outer.
        let hc = centroid_2d(&cycle_polys_2d[h]);
        let mut chosen: Option<usize> = None;
        if let Some(hc) = hc {
            // REGION-CONTAINMENT rule (fixes coaxial-bore Euler-odd regression,
            // 118c6c0): a candidate outer cycle `o` may own pre-existing hole
            // `h` ONLY IF:
            //   (1) `o`'s polygon contains the hole's centroid, AND
            //   (2) `o`'s area is strictly larger than `h`'s area — a
            //       polygon smaller than the hole cannot wrap around it; it
            //       must itself lie inside the hole.
            //
            // Without (2), a coaxial bore-cut disc (area ≈ π·r20²) that lies
            // geometrically INSIDE a pre-existing boss-root hole (area ≈ π·r35²)
            // wins the "tightest-area" competition: the origin is inside both
            // the outer rect and the r20 disc, and the r20 is smaller. The
            // area guard filters it out (area(r20) < area(r35 hole)), leaving
            // only the genuine outer rect — which is correct. The 118c6c0
            // repro (holed plate ∩ r15 cyl) is unaffected: the r15 disc
            // (area ≈ π·r15²) is strictly larger than the r3 hole
            // (area ≈ π·r3²), so it passes condition (2) and remains the
            // owner. The guard is purely an area comparison — no centroid-
            // vs-hole test — so it handles non-concentric cases correctly too:
            // a small-but-non-concentric cut disc would similarly be rejected
            // if it falls inside the hole boundary.
            //
            // Both the ≤-hole guard and the tightest-outer selection compare
            // areas EXACTLY (EXACT PREDICATES Slice 3, census row #8:
            // `math::polygon_area_cmp_2d`, sign of |A₁|−|A₂| via expansion
            // difference) so near-equal fragments cannot swap owners on
            // f64 shoelace rounding.
            use std::cmp::Ordering as AreaOrd;
            let hole_poly: &[(f64, f64)] = &cycle_polys_2d[h];
            let mut best_poly: Option<&[(f64, f64)]> = None;
            for (pos, &o) in outer_indices.iter().enumerate() {
                let o_poly: &[(f64, f64)] = &cycle_polys_2d[o];
                if o_poly.len() < 3 || !point_in_polygon_2d(hc.0, hc.1, o_poly) {
                    // Condition (1): outer must contain the hole's centroid.
                    continue;
                }
                // Condition (2): outer must be STRICTLY larger than the hole.
                // A polygon whose area is ≤ the hole's area cannot contain
                // the hole — it is a void fragment nested inside it.
                if crate::math::polygon_area_cmp_2d(o_poly, hole_poly) != AreaOrd::Greater {
                    continue;
                }
                // Tightest containing outer wins; the first candidate wins
                // exact-area ties (matching the former strict `<` compare).
                let tighter = best_poly
                    .is_none_or(|bp| crate::math::polygon_area_cmp_2d(o_poly, bp) == AreaOrd::Less);
                if tighter {
                    best_poly = Some(o_poly);
                    chosen = Some(pos);
                }
            }
        }
        let chosen = chosen.or(genuine_outer_pos);
        if let Some(pos) = chosen {
            let reversed: Vec<(EdgeId, bool)> =
                loops[h].iter().rev().map(|(e, fwd)| (*e, !*fwd)).collect();
            attachments[pos].push(reversed);
        }
    }

    let outer_loops: Vec<Vec<(EdgeId, bool)>> =
        outer_indices.iter().map(|&i| loops[i].clone()).collect();
    (outer_loops, attachments)
}

/// Recover the TIP CAP of an apex cone face from a planar arrangement that
/// could not walk it.
///
/// A cone face holding its apex (the primitive apex cone: one closed base-rim
/// edge, no holes) cut by curves that close round the axis — e.g. the four
/// hyperbolas of a square prism's walls, a drill point inside a socket — has a
/// cap region around the apex. In the cone's `(θ, v)` chart that region's
/// boundary is not a closed polygon (the apex is a singular line), so
/// `extract_regions` walks every OTHER region and drops the cap. Every
/// interior cut edge borders two regions; the cut edges only ONE walked region
/// uses are exactly the cap's boundary. Chained in the opposite direction to
/// that one use (each shared edge is walked oppositely by its two faces), they
/// give the cap loop.
///
/// Accepted only when they chain into ONE closed loop that winds once round
/// the axis (so the apex is inside it). The interior point is on the cone,
/// half-way from the apex to the loop's nearest point along one ruling.
/// Returns the loop and that point, or `None` (nothing recovered).
pub(super) fn recover_cone_apex_cap(
    loops: &[Vec<(EdgeId, bool)>],
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    graph: &IntersectionGraph,
) -> Option<(Vec<(EdgeId, bool)>, Point3)> {
    use crate::primitives::surface::Cone;

    let cone = model
        .surfaces
        .get(surface_id)?
        .as_any()
        .downcast_ref::<Cone>()?;
    // The face must hold its apex: one closed base-rim edge, no holes.
    let face = model.faces.get(face_id)?;
    if !face.inner_loops.is_empty() {
        return None;
    }
    let outer = model.loops.get(face.outer_loop)?;
    if outer.edges.len() != 1 {
        return None;
    }
    let rim = model.edges.get(outer.edges[0])?;
    if rim.start_vertex != rim.end_vertex {
        return None;
    }
    let axis = cone.axis.normalize().ok()?;
    let apex = cone.apex;

    // Cut edges used by exactly one walked region, reversed.
    let mut uses: HashMap<EdgeId, Vec<bool>> = HashMap::new();
    for lp in loops {
        for &(eid, fwd) in lp {
            uses.entry(eid).or_default().push(fwd);
        }
    }
    let mut once: Vec<(EdgeId, bool)> = Vec::new();
    for ge in graph.edges.values() {
        if ge.edge_type != EdgeType::Splitting {
            continue;
        }
        match uses.get(&ge.edge_id).map(|v| v.as_slice()) {
            Some([fwd]) => once.push((ge.edge_id, !*fwd)),
            _ => {}
        }
    }
    if once.len() < 2 {
        return None;
    }

    // Chain them by oriented endpoints into one closed loop.
    let ends = |(eid, fwd): (EdgeId, bool)| -> Option<(VertexId, VertexId)> {
        let e = model.edges.get(eid)?;
        Some(if fwd {
            (e.start_vertex, e.end_vertex)
        } else {
            (e.end_vertex, e.start_vertex)
        })
    };
    let mut remaining = once;
    let first = remaining.remove(0);
    let (start, mut cur) = ends(first)?;
    let mut cap = vec![first];
    while cur != start {
        let i = remaining
            .iter()
            .position(|&oe| ends(oe).is_some_and(|(s, _)| s == cur))?;
        let oe = remaining.remove(i);
        cur = ends(oe)?.1;
        cap.push(oe);
    }
    if !remaining.is_empty() {
        return None;
    }

    // Sample the loop (edge starts + mid-points), check it winds once round
    // the axis, and find its nearest approach to the apex along the axis.
    let mut pts: Vec<Point3> = Vec::with_capacity(cap.len() * 2);
    for &(eid, fwd) in &cap {
        let e = model.edges.get(eid)?;
        let curve = model.curves.get(e.curve_id)?;
        let (a, b) = (e.param_range.start, e.param_range.end);
        let (t0, tm) = if fwd {
            (a, 0.5 * (a + b))
        } else {
            (b, 0.5 * (a + b))
        };
        pts.push(curve.point_at(t0).ok()?);
        pts.push(curve.point_at(tm).ok()?);
    }
    let radial = |p: Point3| {
        let w = p - apex;
        w - axis * w.dot(&axis)
    };
    let e1 = radial(pts[0]).normalize().ok()?;
    let e2 = axis.cross(&e1);
    let ang = |p: Point3| {
        let r = radial(p);
        r.dot(&e2).atan2(r.dot(&e1))
    };
    let tau = std::f64::consts::TAU;
    let winding: f64 = (0..pts.len())
        .map(|i| {
            let d = ang(pts[(i + 1) % pts.len()]) - ang(pts[i]);
            (d + std::f64::consts::PI).rem_euclid(tau) - std::f64::consts::PI
        })
        .sum();
    if (winding.abs() - tau).abs() > 1e-3 {
        return None;
    }
    let v_min = pts
        .iter()
        .map(|p| (*p - apex).dot(&axis))
        .fold(f64::INFINITY, f64::min);
    if !(v_min > 0.0) {
        return None;
    }
    let v = 0.5 * v_min;
    let interior = apex + axis * v + e1 * (v * cone.half_angle.tan());
    Some((cap, interior))
}
/// An apex cone face cut by ONE closed loop round its axis that touches
/// nothing else: the tip cap inside the loop and the band between the loop
/// and the rim.
///
/// The arrangement walks neither: in the cone's `(θ, v)` chart the loop and
/// the rim are each a line across the chart, and nothing joins them. This is
/// the case [`recover_cone_apex_cap`] cannot reach -- no walked region uses
/// a cut edge -- and it is what cuts bounded to their faces give: a square
/// prism's four sections of a cone, each ending on the next at a corner of
/// the prism (2026-12-10). In 3D the band is an annulus, the rim its outer
/// loop and the cut loop its hole.
///
/// The cap's loop runs with the apex on its LEFT under the surface normal,
/// the arrangement's own convention (a walked band runs its cut edges with
/// the band on its left, and [`recover_cone_apex_cap`] reverses that use);
/// the band takes the loop reversed as its inner loop. Returns `(cap loop,
/// cap interior point, band interior point)`, or `None` unless the face's
/// one loop and the cut edges' one closed loop each wind once round the
/// axis, the cut loop between the apex and the rim.
pub(super) fn split_cone_by_floating_apex_loop(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    graph: &IntersectionGraph,
) -> Option<(Vec<(EdgeId, bool)>, Point3, Point3)> {
    use crate::primitives::surface::Cone;

    let surface = model.surfaces.get(surface_id)?;
    let cone = surface.as_any().downcast_ref::<Cone>()?;
    let face = model.faces.get(face_id)?;
    if !face.inner_loops.is_empty() {
        return None;
    }
    let outer = model.loops.get(face.outer_loop)?;
    // The rim, read by geometry: its edges' starts and middles (a rim the
    // boolean pre-split at its T-junctions is several edges).
    let mut rim_pts: Vec<Point3> = Vec::with_capacity(outer.edges.len() * 2);
    for &eid in &outer.edges {
        let e = model.edges.get(eid)?;
        let curve = model.curves.get(e.curve_id)?;
        let (a, b) = (e.param_range.start, e.param_range.end);
        rim_pts.push(curve.point_at(a).ok()?);
        rim_pts.push(curve.point_at(0.5 * (a + b)).ok()?);
    }
    if rim_pts.is_empty() {
        return None;
    }
    let axis = cone.axis.normalize().ok()?;
    let apex = cone.apex;

    // Every cut edge, chained into one closed loop through shared vertices.
    let mut remaining: Vec<EdgeId> = graph
        .edges
        .values()
        .filter(|ge| ge.edge_type == EdgeType::Splitting)
        .map(|ge| ge.edge_id)
        .collect();
    remaining.sort_unstable();
    if remaining.len() < 2 {
        return None;
    }
    let ends = |eid: EdgeId| -> Option<(VertexId, VertexId)> {
        let e = model.edges.get(eid)?;
        Some((e.start_vertex, e.end_vertex))
    };
    let first = remaining.remove(0);
    let (start, mut cur) = ends(first)?;
    let mut chain = vec![(first, true)];
    while cur != start {
        let i = remaining
            .iter()
            .position(|&e| ends(e).is_some_and(|(s, t)| s == cur || t == cur))?;
        let e = remaining.remove(i);
        let (s, t) = ends(e)?;
        let fwd = s == cur;
        cur = if fwd { t } else { s };
        chain.push((e, fwd));
    }
    if !remaining.is_empty() {
        return None;
    }

    // Samples in chain order: each edge's start and middle.
    let mut pts: Vec<Point3> = Vec::with_capacity(chain.len() * 2);
    for &(eid, fwd) in &chain {
        let e = model.edges.get(eid)?;
        let curve = model.curves.get(e.curve_id)?;
        let (a, b) = (e.param_range.start, e.param_range.end);
        let t0 = if fwd { a } else { b };
        pts.push(curve.point_at(t0).ok()?);
        pts.push(curve.point_at(0.5 * (a + b)).ok()?);
    }
    let radial = |p: Point3| {
        let w = p - apex;
        w - axis * w.dot(&axis)
    };
    let e1 = radial(pts[0]).normalize().ok()?;
    let e2 = axis.cross(&e1);
    let ang = |p: Point3| {
        let r = radial(p);
        r.dot(&e2).atan2(r.dot(&e1))
    };
    let tau = std::f64::consts::TAU;
    let winding_of = |samples: &[Point3]| -> f64 {
        (0..samples.len())
            .map(|i| {
                let d = ang(samples[(i + 1) % samples.len()]) - ang(samples[i]);
                (d + std::f64::consts::PI).rem_euclid(tau) - std::f64::consts::PI
            })
            .sum()
    };
    if (winding_of(&pts).abs() - tau).abs() > 1e-3
        || (winding_of(&rim_pts).abs() - tau).abs() > 1e-3
    {
        return None;
    }
    // Axial distance from the apex TOWARD THE RIM (a cone may hold its face
    // at negative `v`: apex on top, axis up).
    let toward_rim = if (rim_pts[0] - apex).dot(&axis) < 0.0 {
        -axis
    } else {
        axis
    };
    let along = |p: Point3| (p - apex).dot(&toward_rim);
    let v_lo = pts.iter().map(|&p| along(p)).fold(f64::INFINITY, f64::min);
    let v_hi = pts
        .iter()
        .map(|&p| along(p))
        .fold(f64::NEG_INFINITY, f64::max);
    let v_rim = rim_pts
        .iter()
        .map(|&p| along(p))
        .fold(f64::INFINITY, f64::min);
    if !(v_lo > 0.0 && v_rim > v_hi) {
        return None;
    }

    // Apex on the left of the walk under the surface normal.
    let (u0, v0) = surface.closest_point(&pts[0], Tolerance::default()).ok()?;
    let normal = surface.evaluate_full(u0, v0).ok()?.normal;
    let walk = pts[1] - pts[0];
    if normal.cross(&walk).dot(&(apex - pts[0])) < 0.0 {
        chain = chain.into_iter().rev().map(|(e, f)| (e, !f)).collect();
    }

    let tan = cone.half_angle.tan();
    let at = |v: f64| apex + toward_rim * v + e1 * (v * tan);
    Some((chain, at(0.5 * v_lo), at(0.5 * (v_hi + v_rim))))
}

/// Attach NEW interior island cut-loops to their containing fragment as inner
/// loops (task #17 blind pocket on a freeform face).
///
/// An "island" is a cycle whose every edge is a `Splitting` (cut) edge — i.e.
/// a closed pocket-opening loop imprinted wholly inside a freeform face, not
/// touching the face's outer boundary. `extract_regions` emits it as a
/// separate CCW cycle, disconnected from the body cycle. For the body to be a
/// valid face-with-hole (so the pocket walls stay welded to it as one shell),
/// the island must be added to the body fragment's `inner_loops`, wound
/// opposite the body (LoopType::Inner convention). The island also remains as
/// its own fragment in `loops`; classification keeps/drops it independently.
///
/// Gated to non-analytic host faces — analytic curved laterals route through
/// their dedicated window/sector splitters and never reach this generic path,
/// and planar analytic faces never produce a wholly-interior cut island that
/// the existing pre-existing-hole pass doesn't already cover.
pub(super) fn attach_interior_island_loops(
    loops: &[Vec<(EdgeId, bool)>],
    attached_holes: &mut [Vec<Vec<(EdgeId, bool)>>],
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    graph: &IntersectionGraph,
) {
    let n = loops.len();
    if n < 2 {
        return;
    }
    // Gate: only freeform host faces. Analytic faces are handled by their
    // dedicated splitters / the pre-existing-hole pass.
    if !face_is_nonanalytic(model, face_id) {
        return;
    }
    let Some(surface) = model.surfaces.get(surface_id) else {
        return;
    };

    // An island loop's every edge is a cut (Splitting) edge in the graph. A
    // body loop carries at least one original boundary edge (seam / cap rim).
    let is_island: Vec<bool> = loops
        .iter()
        .map(|cycle| {
            !cycle.is_empty()
                && cycle.iter().all(|&(eid, _)| {
                    graph
                        .edges
                        .get(&eid)
                        .map(|ge| ge.edge_type == EdgeType::Splitting)
                        .unwrap_or(false)
                })
        })
        .collect();
    if !is_island.iter().any(|&b| b) {
        return;
    }

    // Project each loop into the surface's PARAMETRIC (u, v) space rather than
    // a flat tangent plane. A freeform body loop is the whole lateral minus the
    // pocket: its tangent-plane projection at the centroid is degenerate (the
    // far side of the barrel folds back over the near side), but in (u, v) it
    // is a simple domain rectangle that cleanly contains the small pocket
    // island. `closest_point` maps each sampled boundary point back to (u, v).
    let tol = Tolerance::default();
    let densify_2d = |cycle: &[(EdgeId, bool)]| -> Vec<(f64, f64)> {
        const SAMPLES: usize = 8;
        let mut poly: Vec<(f64, f64)> = Vec::with_capacity(cycle.len() * SAMPLES);
        for &(eid, fwd) in cycle {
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
                    if let Ok((u, v)) = surface.closest_point(&p, tol) {
                        poly.push((u, v));
                    }
                }
            }
        }
        poly
    };
    let polys: Vec<Vec<(f64, f64)>> = loops.iter().map(|c| densify_2d(c)).collect();
    let centroid_2d = |poly: &[(f64, f64)]| -> Option<(f64, f64)> {
        if poly.len() < 3 {
            return None;
        }
        let (cx, cy) = poly
            .iter()
            .fold((0.0f64, 0.0f64), |(ax, ay), &(x, y)| (ax + x, ay + y));
        let m = poly.len() as f64;
        Some((cx / m, cy / m))
    };

    for h in 0..n {
        if !is_island[h] {
            continue;
        }
        let Some(hc) = centroid_2d(&polys[h]) else {
            continue;
        };
        // Smallest-area containing NON-island loop wins (the immediate parent).
        let mut chosen: Option<usize> = None;
        let mut chosen_area = f64::INFINITY;
        for o in 0..n {
            if o == h || is_island[o] || polys[o].len() < 3 {
                continue;
            }
            if !point_in_polygon_2d(hc.0, hc.1, &polys[o]) {
                continue;
            }
            let mut area2 = 0.0;
            for i in 0..polys[o].len() {
                let (ax, ay) = polys[o][i];
                let (bx, by) = polys[o][(i + 1) % polys[o].len()];
                area2 += ax * by - bx * ay;
            }
            let area = area2.abs();
            if area < chosen_area {
                chosen_area = area;
                chosen = Some(o);
            }
        }
        // Fallback: a wholly-interior cut island must belong to SOME body. When
        // the (u, v) containment is ambiguous (a periodic freeform body loop
        // traces the seam twice, so its parametric polygon is not a clean
        // simple rectangle), but there is exactly one non-island loop, that
        // loop is unambiguously the container. This is sound because an island
        // is by construction interior to the face and cannot belong elsewhere.
        if chosen.is_none() {
            let non_island: Vec<usize> = (0..n).filter(|&o| o != h && !is_island[o]).collect();
            if non_island.len() == 1 {
                chosen = Some(non_island[0]);
            }
        }
        if let Some(o) = chosen {
            // Reverse winding for the inner-loop convention. Skip if the same
            // edge set is already attached (idempotent / no double-attach).
            let reversed: Vec<(EdgeId, bool)> =
                loops[h].iter().rev().map(|(e, fwd)| (*e, !*fwd)).collect();
            let already: HashSet<EdgeId> = reversed.iter().map(|&(e, _)| e).collect();
            let dup = attached_holes
                .get(o)
                .map(|hs| {
                    hs.iter().any(|existing| {
                        existing.len() == reversed.len()
                            && existing.iter().all(|&(e, _)| already.contains(&e))
                    })
                })
                .unwrap_or(false);
            if !dup {
                if let Some(slot) = attached_holes.get_mut(o) {
                    slot.push(reversed);
                }
            }
        }
    }
}
