use super::*;

pub(super) fn drop_pair_curves_in_preexisting_holes(model: &BRepModel, fi: &mut FaceIntersection) {
    if fi.curves.is_empty() {
        return;
    }
    for face_id in [fi.face_a_id, fi.face_b_id] {
        let Some((origin, e1, e2, hole_polys)) = planar_face_hole_polygons(model, face_id) else {
            continue;
        };
        fi.curves.retain(|ic| {
            let Some(curve) = model.curves.get(ic.curve_id) else {
                return true;
            };
            const SAMPLES: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
            let in_hole = hole_polys.iter().any(|poly| {
                SAMPLES.iter().all(|&t| match curve.evaluate(t) {
                    Ok(cp) => {
                        let p = cp.position;
                        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
                        point_in_polygon_2d(d.dot(&e1), d.dot(&e2), poly)
                    }
                    Err(_) => false,
                })
            });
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

/// Identify arrangement fragments that bound a pre-existing hole's VOID rather
/// than material — the void slivers produced when a coplanar imprint outline
/// crosses a pre-existing inner loop (#35 overlapping-loop superset).
///
/// Returns a `Vec<bool>` aligned with `loops`; `true` marks a fragment to drop.
/// A fragment is a void sliver when it lies ENTIRELY within one of `face_id`'s
/// pre-existing inner loops on this planar surface (every boundary-edge midpoint
/// projects inside the hole — its rim arcs sit on the hole boundary, its imprint
/// chords cut across the hole's interior).
///
/// Scoped to PLANAR source faces carrying pre-existing inner loops. For any
/// other face (no holes, or a curved analytic surface — which never reaches
/// this code path anyway) the result is all-`false`: a no-op. The hole polygons
/// are densified (arc-following) so a few-arc circular bore rim is matched
/// faithfully (same #35/#85b lineage as the merge/partition containment tests).
pub(super) fn void_fragments_in_preexisting_holes(
    loops: &[Vec<(EdgeId, bool)>],
    model: &BRepModel,
    face_id: FaceId,
) -> Vec<bool> {
    let n = loops.len();
    let none = vec![false; n];
    if n == 0 {
        return none;
    }

    // Planar gate + tangent frame + densified (arc-following) hole polygons —
    // shared helper with the #27 cut-level filter and the pair-level curve
    // filter. `None` ⇒ not planar / no pre-existing holes / lookup failure ⇒
    // nothing to drop.
    let Some((origin, e1, e2, hole_polys)) = planar_face_hole_polygons(model, face_id) else {
        return none;
    };
    let project = |p: &Point3| -> (f64, f64) {
        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
        (d.dot(&e1), d.dot(&e2))
    };

    // A fragment is a void sliver when it lies ENTIRELY within a pre-existing
    // hole — its outer boundary is composed only of the hole's rim arcs and of
    // imprint chords that cut across the hole's interior. Test that EVERY
    // boundary-edge midpoint of the fragment projects inside-or-on a single
    // hole. (Just the centroid is unreliable for a thin non-convex sliver: its
    // area-centroid can fall outside the sliver, and the classifier's
    // boundary-midpoint centroid can drift onto an imprint chord that grazes the
    // rim.) The rim arcs sit ON the hole boundary and the cross chords sit
    // strictly inside, so an all-midpoints-inside test cleanly separates a void
    // sliver from a genuine material fragment (which has at least one midpoint
    // well outside every hole).
    //
    // The hole polygon is densified to follow the rim arc; an arc midpoint then
    // lies marginally inside its own (inscribed) sampled polygon — but a coarse
    // few-arc rim could place it marginally OUTSIDE. Test each midpoint against
    // a hole polygon expanded outward by a hair about its centroid so rim-arc
    // midpoints reliably count as inside; a genuine material midpoint is far
    // outside and unaffected by the tiny expansion.
    let mut drop = vec![false; n];
    for (idx, cycle) in loops.iter().enumerate() {
        if cycle.is_empty() {
            continue;
        }
        // Per-fragment boundary-edge midpoints (projected).
        let mut mids: Vec<(f64, f64)> = Vec::with_capacity(cycle.len());
        for &(eid, _) in cycle {
            let Some(edge) = model.edges.get(eid) else {
                continue;
            };
            let Some(curve) = model.curves.get(edge.curve_id) else {
                continue;
            };
            let t_mid = 0.5 * (edge.param_range.start + edge.param_range.end);
            if let Ok(p) = curve.point_at(t_mid) {
                mids.push(project(&p));
            }
        }
        if mids.is_empty() {
            continue;
        }
        for poly in &hole_polys {
            // Expand the hole polygon outward by a hair about its centroid so a
            // rim-arc midpoint (on the inscribed sampled boundary) counts inside.
            let (mut cx, mut cy) = (0.0f64, 0.0f64);
            for &(x, y) in poly {
                cx += x;
                cy += y;
            }
            let m = poly.len() as f64;
            let (cx, cy) = (cx / m, cy / m);
            const EXPAND: f64 = 1.0 + 1.0e-6;
            let grown: Vec<(f64, f64)> = poly
                .iter()
                .map(|&(x, y)| (cx + (x - cx) * EXPAND, cy + (y - cy) * EXPAND))
                .collect();
            if mids.iter().all(|&(u, v)| point_in_polygon_2d(u, v, &grown)) {
                drop[idx] = true;
                break;
            }
        }
    }

    // Safety: never drop EVERY fragment. If the whole-face arrangement collapsed
    // to void slivers something upstream is wrong; the unsplit face is safer
    // than emitting nothing (which would open the solid).
    if drop.iter().all(|&d| d) {
        return none;
    }
    drop
}

/// #46 selection-level origin-hole void test (see the call site ahead of
/// `select_faces_for_operation` for the full mechanism narrative).
///
/// `true` ⇔ the fragment's representative interior point lies inside one of
/// its ORIGIN face's pre-existing hole polygons (`hole_filter`, the shared
/// `planar_face_hole_polygons` output) AND the two-sided material probe at
/// that point is NOT a clean boundary signature. A face of the result must
/// have union-material on exactly one side; a fragment in its origin's hole
/// with material on BOTH sides is buried interior surface, with material on
/// NEITHER side it is pure void — both are phantoms no boolean result may
/// keep. The one-sided case is preserved because it is exactly the
/// coincident-coplanar cap-merge survivor: the origin face's hole was TILED
/// by the other operand's coincident cap, the seam vanished, and the merged
/// fragment legitimately covers the (former) hole. The probe mirrors
/// `coincident_coplanar_cap_merge`'s `signature` (same ε, same
/// classify-both-operands disjunction). Every lookup failure returns `false`
/// — conservative keep, the pre-#46 behaviour.
pub(super) fn fragment_is_origin_hole_void(
    model: &BRepModel,
    frag: &SplitFace,
    hole_filter: &Option<(Point3, Vector3, Vector3, Vec<Vec<(f64, f64)>>)>,
    solid_a: SolidId,
    solid_b: SolidId,
    tolerance: &Tolerance,
) -> bool {
    let Some((origin, e1, e2, hole_polys)) = hole_filter else {
        return false;
    };
    let Ok(ip) = get_face_interior_point(model, frag) else {
        return false;
    };
    let d = Vector3::new(ip.x - origin.x, ip.y - origin.y, ip.z - origin.z);
    let (u, v) = (d.dot(e1), d.dot(e2));
    if !hole_polys
        .iter()
        .any(|poly| point_in_polygon_2d(u, v, poly))
    {
        return false;
    }
    // Two-sided material probe (mirrors `coincident_coplanar_cap_merge`).
    let Some(s) = model.surfaces.get(frag.surface) else {
        return false;
    };
    let Ok((su, sv)) = s.closest_point(&ip, *tolerance) else {
        return false;
    };
    let Ok(sp) = s.evaluate_full(su, sv) else {
        return false;
    };
    let Ok(n) = sp.normal.normalize() else {
        return false;
    };
    // Slice 5 (tolerance authority): ε derives from the authority.
    const EPS: f64 = crate::math::tolerance::authority::EPS_PROBE;
    let material = |signed: f64| -> bool {
        let q = Point3::new(
            ip.x + n.x * signed,
            ip.y + n.y * signed,
            ip.z + n.z * signed,
        );
        matches!(
            classify_point_relative_to_solid(model, q, solid_a, tolerance),
            Ok(FaceClassification::Inside)
        ) || matches!(
            classify_point_relative_to_solid(model, q, solid_b, tolerance),
            Ok(FaceClassification::Inside)
        )
    };
    // Equal signatures = buried (both) or pure void (neither) → phantom.
    material(EPS) == material(-EPS)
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

/// PLANAR island-in-island nesting: attach an island cycle (all edges are
/// cuts, wholly inside the face) that lies inside ANOTHER island to that
/// island as an inner loop — the smallest island strictly larger than it that
/// contains a point ON its boundary. A plane through a torus imprints two
/// concentric circles; the arrangement walks the large and small disks as
/// overlapping hole-free cycles, and without this the ANNULUS between them
/// (large disk minus small disk) never exists. Islands directly in the face
/// body are left to the established runtime hole-attachment. Containment is
/// tested with a boundary point, never the centroid — the large circle's
/// centre lies inside the small circle.
///
/// Returns, per loop, whether it gained a hole here. Gated to planar host
/// faces that the freeform pass does not already handle.
pub(super) fn attach_nested_planar_island_loops(
    loops: &[Vec<(EdgeId, bool)>],
    attached_holes: &mut [Vec<Vec<(EdgeId, bool)>>],
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    graph: &IntersectionGraph,
) -> Vec<bool> {
    let n = loops.len();
    let mut gained = vec![false; n];
    if n < 2 || face_is_nonanalytic(model, face_id) {
        return gained;
    }
    let Some(surface) = model.surfaces.get(surface_id) else {
        return gained;
    };
    let tol = Tolerance::default();
    if !surface.is_planar(tol) {
        return gained;
    }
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
        return gained;
    }
    let Ok(frame) = surface.evaluate_full(0.0, 0.0) else {
        return gained;
    };
    let origin = frame.position;
    let normal = frame.normal;
    let seed = if normal.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    let Ok(e1) = normal.cross(&seed).normalize() else {
        return gained;
    };
    let e2 = normal.cross(&e1);
    let project = |p: Point3| {
        let d = p - origin;
        (d.dot(&e1), d.dot(&e2))
    };
    let densify = |cycle: &[(EdgeId, bool)]| -> Vec<(f64, f64)> {
        const SAMPLES: usize = 8;
        let mut poly = Vec::with_capacity(cycle.len() * SAMPLES);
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
                    poly.push(project(p));
                }
            }
        }
        poly
    };
    let polys: Vec<Vec<(f64, f64)>> = loops.iter().map(|c| densify(c)).collect();
    let area = |poly: &[(f64, f64)]| -> f64 {
        let mut a2 = 0.0;
        for i in 0..poly.len() {
            let (ax, ay) = poly[i];
            let (bx, by) = poly[(i + 1) % poly.len()];
            a2 += ax * by - bx * ay;
        }
        0.5 * a2.abs()
    };
    let areas: Vec<f64> = polys.iter().map(|p| area(p)).collect();

    for h in 0..n {
        if !is_island[h] || polys[h].len() < 3 {
            continue;
        }
        let probe = polys[h][0];
        let mut chosen: Option<usize> = None;
        for o in 0..n {
            // Only an island INSIDE ANOTHER ISLAND: an island directly in the
            // face body is attached later by the established runtime
            // hole-attachment (`merge_same_origin_fragments`); attaching it
            // here too double-attaches it (measured: coaxial boss/bore unions
            // in boolean_straddling_rim / boolean_bracket_robustness went
            // unsound).
            if o == h || !is_island[o] || polys[o].len() < 3 || areas[o] <= areas[h] {
                continue;
            }
            if !point_in_polygon_2d(probe.0, probe.1, &polys[o]) {
                continue;
            }
            if chosen.is_none_or(|c| areas[o] < areas[c]) {
                chosen = Some(o);
            }
        }
        let Some(o) = chosen else {
            continue;
        };
        let reversed: Vec<(EdgeId, bool)> =
            loops[h].iter().rev().map(|(e, fwd)| (*e, !*fwd)).collect();
        let ids: HashSet<EdgeId> = reversed.iter().map(|&(e, _)| e).collect();
        let dup = attached_holes.get(o).is_some_and(|hs| {
            hs.iter().any(|existing| {
                existing.len() == reversed.len() && existing.iter().all(|&(e, _)| ids.contains(&e))
            })
        });
        if !dup {
            if let Some(slot) = attached_holes.get_mut(o) {
                slot.push(reversed);
                gained[o] = true;
            }
        }
    }
    gained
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
