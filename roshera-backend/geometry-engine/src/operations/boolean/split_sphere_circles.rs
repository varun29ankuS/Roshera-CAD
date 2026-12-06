use super::*;

/// Walk the arrangement of MUTUALLY-INTERSECTING cut circles on a sphere into
/// its face loops (a spherical DCEL traversal).
///
/// When the cut circles intersect (e.g. a sphere poking a box CORNER: the three
/// face planes meeting at each corner cut three circles that cross), the circles
/// are pre-split into arcs at their mutual intersection vertices. Those arcs tile
/// the sphere into spherical polygons; the simple "cap + central" builder cannot
/// represent them (its caps would be whole circles that overlap). This walks the
/// arcs into oriented face loops the same way a planar DCEL does, but measuring
/// turn angles in the SPHERE'S TANGENT PLANE at each shared vertex (the only
/// place the planar `(u, v)` arrangement fails — circles cross the seam/poles).
///
/// At each vertex the next arc in a face is the one immediately clockwise from
/// the reverse of the arriving arc, in the tangent frame oriented by the outward
/// radial normal — so every loop is wound CCW seen from outside the sphere.
/// Returns one `(EdgeId, forward)` loop per arrangement face.
fn sphere_arrangement_faces(
    model: &BRepModel,
    center: Point3,
    arc_edges: &[EdgeId],
) -> Vec<Vec<(EdgeId, bool)>> {
    use crate::primitives::curve::{Arc, Circle};

    let pos = |vid: VertexId| -> Option<Point3> {
        model
            .vertices
            .get_position(vid)
            .map(|p| Point3::new(p[0], p[1], p[2]))
    };
    // Circular tangent at point `p` (unit, +parameter direction): axis × (p − cc).
    // A cut may be a full `Circle` or an `Arc` sub-edge (a great circle from a
    // plane through the sphere centre splits into arcs); both carry (centre,
    // normal).
    let tangent_at = |cid: CurveId, p: Point3| -> Option<Vector3> {
        let curve = model.curves.get(cid)?;
        let (cc, normal) = if let Some(circle) = curve.as_any().downcast_ref::<Circle>() {
            (circle.center(), circle.normal())
        } else if let Some(arc) = curve.as_any().downcast_ref::<Arc>() {
            (arc.center, arc.normal)
        } else {
            return None;
        };
        normal.cross(&(p - cc)).normalize().ok()
    };

    // Each arc contributes two directed half-edges. For a half-edge we record
    // its start vertex and its OUTGOING tangent's direction components in the
    // start vertex's tangent frame (frame ⟂ to the outward radial normal
    // there) — the ring is ordered by the EXACT circular order of these
    // directions (EXACT PREDICATES Slice 3, census row #6:
    // `math::circular_order`, quadrant split + exact orient2d cross sign; no
    // atan2 key, no `partial_cmp` NaN→Equal arm, which was not a strict weak
    // order). The face walk below consumes only the CYCLIC order, which is
    // invariant to where the total order starts.
    #[derive(Clone, Copy)]
    struct HEdge {
        eid: EdgeId,
        fwd: bool,
        start: VertexId,
        end: VertexId,
        dir: crate::math::vector2::Vector2,
    }
    let frame = |v: Point3| -> (Vector3, Vector3) {
        let n = (v - center).normalize().unwrap_or(Vector3::Z);
        let helper = if n.x.abs() <= n.y.abs() && n.x.abs() <= n.z.abs() {
            Vector3::X
        } else if n.y.abs() <= n.z.abs() {
            Vector3::Y
        } else {
            Vector3::Z
        };
        let t1 = (helper - n * helper.dot(&n))
            .normalize()
            .unwrap_or(Vector3::X);
        (t1, n.cross(&t1))
    };

    let mut hedges: Vec<HEdge> = Vec::new();
    for &eid in arc_edges {
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        let (a, b) = (edge.start_vertex, edge.end_vertex);
        let (Some(pa), Some(pb)) = (pos(a), pos(b)) else {
            continue;
        };
        // Forward half-edge a→b: outgoing tangent at a is +circle_tangent(a).
        if let Some(t) = tangent_at(edge.curve_id, pa) {
            let (t1, t2) = frame(pa);
            hedges.push(HEdge {
                eid,
                fwd: true,
                start: a,
                end: b,
                dir: crate::math::vector2::Vector2::new(t.dot(&t1), t.dot(&t2)),
            });
        }
        // Backward half-edge b→a: outgoing tangent at b is −circle_tangent(b).
        if let Some(t) = tangent_at(edge.curve_id, pb) {
            let (t1, t2) = frame(pb);
            let td = t * -1.0;
            hedges.push(HEdge {
                eid,
                fwd: false,
                start: b,
                end: a,
                dir: crate::math::vector2::Vector2::new(td.dot(&t1), td.dot(&t2)),
            });
        }
    }
    if hedges.is_empty() {
        return Vec::new();
    }

    // Outgoing half-edges per vertex, sorted CCW by the EXACT circular order
    // of their tangent-frame directions. Ties (bit-identical directions —
    // geometrically overlapping arcs) keep the deterministic insertion order
    // (stable sort over the caller-ordered `arc_edges`), matching the former
    // behavior for true ties.
    let mut out_by_v: HashMap<VertexId, Vec<usize>> = HashMap::new();
    for (i, h) in hedges.iter().enumerate() {
        out_by_v.entry(h.start).or_default().push(i);
    }
    for v in out_by_v.values_mut() {
        v.sort_by(|&i, &j| crate::math::circular_order(&hedges[i].dir, &hedges[j].dir));
    }
    let half_index = |eid: EdgeId, fwd: bool| -> Option<usize> {
        hedges.iter().position(|h| h.eid == eid && h.fwd == fwd)
    };

    // Face walk: from half-edge H (u→v), the next is the outgoing edge at v that
    // is immediately CLOCKWISE from H's reverse twin (v→u) — the predecessor in
    // the CCW-sorted ring.
    let mut visited = vec![false; hedges.len()];
    let mut faces: Vec<Vec<(EdgeId, bool)>> = Vec::new();
    for start_h in 0..hedges.len() {
        if visited[start_h] {
            continue;
        }
        let mut loop_edges: Vec<(EdgeId, bool)> = Vec::new();
        let mut cur = start_h;
        let mut guard = 0usize;
        loop {
            if visited[cur] {
                break;
            }
            visited[cur] = true;
            loop_edges.push((hedges[cur].eid, hedges[cur].fwd));
            // Reverse twin starts at cur.end.
            let v = hedges[cur].end;
            let Some(twin) = half_index(hedges[cur].eid, !hedges[cur].fwd) else {
                break;
            };
            let ring = match out_by_v.get(&v) {
                Some(r) if !r.is_empty() => r,
                _ => break,
            };
            let twin_pos = match ring.iter().position(|&i| i == twin) {
                Some(p) => p,
                None => break,
            };
            let next = ring[(twin_pos + ring.len() - 1) % ring.len()];
            cur = next;
            guard += 1;
            if cur == start_h || guard > hedges.len() * 2 + 4 {
                break;
            }
        }
        if loop_edges.len() >= 2 {
            faces.push(loop_edges);
        }
    }
    faces
}

/// Assemble the TRUE regions of a MULTI-COMPONENT spherical cut arrangement
/// (#88 poke-through).
///
/// [`sphere_arrangement_faces`] walks each connected component of the arc
/// graph independently, so a sphere cut by DISJOINT loop systems — e.g. the
/// interior-offset poke: two small full circles (z-face pokes) plus a 2-arc
/// lens straddling a box edge — yields one region PAIR per component, where
/// each "rest of the sphere" member silently ignores every other component's
/// cuts. Those fragments overlap (the two anti-caps and the lens complement
/// each cover almost the whole sphere), the kept region never carries the
/// other components' cut loops as holes (→ disconnected shells / open edges),
/// and the complement-pair antipode interior point lands OUTSIDE through the
/// opposite box face (→ misclassification).
///
/// This pass nests the components into each other:
///
///   1. Group the walked cycles into connected components (shared vertices).
///      Returns `None` for <2 components so the single-component path (the
///      conquered corner/near-vertex/poke-edge cells) is untouched.
///   2. Per directed cycle ℓ, define R(ℓ) = the spherical region to its left.
///      Membership: exact plane half-space test when every arc of ℓ lies on
///      one cut plane; otherwise geodesic crossing-parity against a seed
///      point nudged just inside ℓ.
///   3. Face(ℓ) = R(ℓ) minus every other component nested inside it; each
///      nested component contributes its ℓ-facing cycle as an inner-loop
///      hole (that cycle already winds with the face on its left).
///   4. A region with k boundary cycles is produced k times (once per
///      cycle); dedupe by the sorted multiset of directed edges.
///   5. Interior point = the max-clearance nudged sample verified inside the
///      outer cycle and inside every hole cycle's region.
///
/// Any geometric failure (non-circular arc, degenerate normalize, no
/// verifiable membership) aborts with `None`, falling back to the previous
/// behaviour.
fn assemble_multi_component_sphere_regions(
    model: &BRepModel,
    center: Point3,
    radius: f64,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    face_loops: &[Vec<(EdgeId, bool)>],
) -> Option<Vec<SplitFace>> {
    use crate::primitives::curve::{Arc, Circle};
    use std::f64::consts::TAU;

    // ---- 1. component labeling over cycles via shared vertices ----
    let nl = face_loops.len();
    if nl < 2 {
        return None;
    }
    let mut loop_verts: Vec<std::collections::BTreeSet<VertexId>> = Vec::with_capacity(nl);
    for lp in face_loops {
        let mut s = std::collections::BTreeSet::new();
        for &(eid, _) in lp {
            let edge = model.edges.get(eid)?;
            s.insert(edge.start_vertex);
            s.insert(edge.end_vertex);
        }
        loop_verts.push(s);
    }
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..nl).collect();
    for i in 0..nl {
        for j in (i + 1)..nl {
            if loop_verts[i].iter().any(|v| loop_verts[j].contains(v)) {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }
    let comp_of: Vec<usize> = (0..nl).map(|i| find(&mut parent, i)).collect();
    let mut comp_ids: Vec<usize> = comp_of.clone();
    comp_ids.sort_unstable();
    comp_ids.dedup();
    if comp_ids.len() < 2 {
        return None;
    }

    // ---- 2. per-cycle region geometry ----
    struct ArcSeg {
        cc: Point3,
        n: Vector3,
        u: Vector3,
        v: Vector3,
        theta_end: f64,
        mid_low: bool,
        p_mid: Point3,
        into_face: Vector3,
    }
    let build_arc = |eid: EdgeId, fwd: bool| -> Option<ArcSeg> {
        let edge = model.edges.get(eid)?;
        let curve = model.curves.get(edge.curve_id)?;
        let (cc, n_raw) = if let Some(ci) = curve.as_any().downcast_ref::<Circle>() {
            (ci.center(), ci.normal())
        } else if let Some(ar) = curve.as_any().downcast_ref::<Arc>() {
            (ar.center, ar.normal)
        } else {
            return None;
        };
        let n = n_raw.normalize().ok()?;
        let sp = model.vertices.get_position(edge.start_vertex)?;
        let ep = model.vertices.get_position(edge.end_vertex)?;
        let p_start = Point3::new(sp[0], sp[1], sp[2]);
        let p_end = Point3::new(ep[0], ep[1], ep[2]);
        let tmid = 0.5 * (edge.param_range.start + edge.param_range.end);
        let p_mid = curve.evaluate(tmid).ok()?.position;
        let u = (p_start - cc).normalize().ok()?;
        let v = n.cross(&u);
        let theta = |x: Point3| -> f64 {
            let d = x - cc;
            let t = d.dot(&v).atan2(d.dot(&u));
            if t < 0.0 {
                t + TAU
            } else {
                t
            }
        };
        let dse = p_end - p_start;
        let closed = dse.dot(&dse) < 1e-18;
        let theta_end = if closed { TAU } else { theta(p_end) };
        let mid_low = closed || theta(p_mid) <= theta_end;
        let mut tang = n.cross(&(p_mid - cc)).normalize().ok()?;
        if !fwd {
            tang = tang * -1.0;
        }
        let nout = (p_mid - center).normalize().ok()?;
        let into_face = nout.cross(&tang).normalize().ok()?;
        Some(ArcSeg {
            cc,
            n,
            u,
            v,
            theta_end,
            mid_low,
            p_mid,
            into_face,
        })
    };
    struct LoopRegion {
        arcs: Vec<ArcSeg>,
        /// `Some((cc, n_signed))` when every arc lies on one plane:
        /// inside ⟺ (x − cc)·n_signed > 0. Exact and global.
        single_plane: Option<(Point3, Vector3)>,
    }
    let mut regions: Vec<LoopRegion> = Vec::with_capacity(nl);
    for lp in face_loops {
        let mut arcs = Vec::with_capacity(lp.len());
        for &(eid, fwd) in lp {
            arcs.push(build_arc(eid, fwd)?);
        }
        let first = arcs.first()?;
        let coplanar = arcs.iter().all(|a| {
            a.n.dot(&first.n).abs() > 1.0 - 1e-9 && (a.cc - first.cc).dot(&first.n).abs() < 1e-9
        });
        let single_plane = if coplanar {
            let side = first.into_face.dot(&first.n);
            if side.abs() < 1e-9 {
                None
            } else {
                Some((first.cc, first.n * side.signum()))
            }
        } else {
            None
        };
        regions.push(LoopRegion { arcs, single_plane });
    }

    // Seed points nudged into a loop's region, ordered near-rim → far.
    const NUDGE: [f64; 5] = [0.02, 0.08, 0.25, 0.7, 1.6];
    let seed = |lr: &LoopRegion, arc_idx: usize, e: f64| -> Option<Point3> {
        let a = lr.arcs.get(arc_idx)?;
        let dir = ((a.p_mid - center) * (1.0 / radius) + a.into_face * e)
            .normalize()
            .ok()?;
        Some(center + dir * radius)
    };

    // Crossing-parity membership for a multi-plane cycle. Counts transversal
    // crossings of the geodesic p→q (q nudged inside) with the cycle's arcs;
    // even parity ⟺ p on q's (inside) side. `None` = this q gave a
    // degenerate/near-endpoint configuration — caller tries the next seed.
    let parity_with_seed = |lr: &LoopRegion, p: Point3, q: Point3| -> Option<bool> {
        let p_hat = (p - center).normalize().ok()?;
        let q_hat = (q - center).normalize().ok()?;
        let ngv = p_hat.cross(&q_hat);
        if ngv.dot(&ngv) < 1e-16 {
            return None;
        }
        let ng = ngv.normalize().ok()?;
        let mut crossings = 0usize;
        for a in &lr.arcs {
            let m = a.n.dot(&ng);
            let denom = 1.0 - m * m;
            let h = (center - a.cc).dot(&a.n);
            if denom < 1e-12 {
                if h.abs() < 1e-9 {
                    return None; // geodesic lies in the arc's plane
                }
                continue; // parallel planes, no sphere intersection
            }
            let y0 = a.n * (-h / denom) + ng * (h * m / denom);
            let d = a.n.cross(&ng);
            let t2 = (radius * radius - y0.dot(&y0)) / denom;
            if t2 < 1e-14 {
                if t2 > -1e-14 {
                    return None; // tangential touch
                }
                continue;
            }
            let t = t2.sqrt();
            for s in [center + y0 + d * t, center + y0 - d * t] {
                // on the arc's angular span?
                let ds = s - a.cc;
                let th = {
                    let t0 = ds.dot(&a.v).atan2(ds.dot(&a.u));
                    if t0 < 0.0 {
                        t0 + TAU
                    } else {
                        t0
                    }
                };
                const END_BAND: f64 = 1e-6;
                let span_low = th <= a.theta_end;
                let on = if a.mid_low { span_low } else { !span_low };
                let near_end =
                    th < END_BAND || th > TAU - END_BAND || (th - a.theta_end).abs() < END_BAND;
                if near_end {
                    return None; // crossing at a cycle vertex — ambiguous
                }
                if !on {
                    continue;
                }
                // within the geodesic segment p→q?
                let s_hat = (s - center).normalize().ok()?;
                let c1 = p_hat.cross(&s_hat).dot(&ng);
                let c2 = s_hat.cross(&q_hat).dot(&ng);
                if c1.abs() < 1e-9 || c2.abs() < 1e-9 {
                    return None; // crossing at p or q — ambiguous
                }
                if c1 > 0.0 && c2 > 0.0 {
                    crossings += 1;
                }
            }
        }
        Some(crossings % 2 == 0)
    };
    let point_in_region = |lr: &LoopRegion, p: Point3| -> Option<bool> {
        if let Some((cc, ns)) = lr.single_plane {
            // EXACT half-space sign against the stored cut plane (EXACT
            // PREDICATES Slice 4: `math::point_plane_sidedness`; the former
            // raw f64 dot could mis-sign a probe that lands within rounding
            // of the plane). Exactly-on-plane classifies "not inside",
            // matching the former strict `> 0.0`.
            return Some(
                crate::math::point_plane_sidedness(&ns, &cc, &p) == std::cmp::Ordering::Greater,
            );
        }
        for arc_idx in 0..lr.arcs.len() {
            for &e in &NUDGE {
                let Some(q) = seed(lr, arc_idx, e) else {
                    continue;
                };
                if let Some(inside) = parity_with_seed(lr, p, q) {
                    return Some(inside);
                }
            }
        }
        None
    };

    // ---- 3.+4. nest components, dedupe multi-cycle regions ----
    // One on-boundary sample point per component (a point ON its arcs is
    // strictly inside or outside every OTHER component's regions).
    let mut comp_sample: HashMap<usize, Point3> = HashMap::new();
    for (li, lr) in regions.iter().enumerate() {
        comp_sample
            .entry(comp_of[li])
            .or_insert(lr.arcs.first()?.p_mid);
    }
    let mut out: Vec<SplitFace> = Vec::new();
    let mut seen: std::collections::BTreeSet<Vec<(EdgeId, bool)>> =
        std::collections::BTreeSet::new();
    for (li, lp) in face_loops.iter().enumerate() {
        // A verified point just inside this cycle (smallest workable nudge).
        let q_self = (0..regions[li].arcs.len())
            .flat_map(|ai| NUDGE.iter().map(move |&e| (ai, e)))
            .find_map(|(ai, e)| {
                let q = seed(&regions[li], ai, e)?;
                point_in_region(&regions[li], q)?.then_some(q)
            })?;
        let mut holes: Vec<Vec<(EdgeId, bool)>> = Vec::new();
        let mut hole_idx: Vec<usize> = Vec::new();
        let mut ok = true;
        for &cj in &comp_ids {
            if cj == comp_of[li] {
                continue;
            }
            let Some(&sample) = comp_sample.get(&cj) else {
                ok = false;
                break;
            };
            match point_in_region(&regions[li], sample) {
                Some(true) => {
                    // The cycle of component cj whose region contains q_self
                    // faces this region — it is the correctly-wound hole loop.
                    let host = (0..nl)
                        .filter(|&k| comp_of[k] == cj)
                        .find(|&k| point_in_region(&regions[k], q_self) == Some(true));
                    match host {
                        Some(k) => {
                            holes.push(face_loops[k].clone());
                            hole_idx.push(k);
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                Some(false) => {}
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            return None;
        }
        let mut key: Vec<(EdgeId, bool)> = lp
            .iter()
            .copied()
            .chain(holes.iter().flatten().copied())
            .collect();
        key.sort_unstable();
        if !seen.insert(key) {
            continue;
        }
        // ---- 5. interior point: max clearance, inside outer + every hole ----
        let interior = NUDGE
            .iter()
            .rev()
            .flat_map(|&e| (0..regions[li].arcs.len()).map(move |ai| (ai, e)))
            .find_map(|(ai, e)| {
                let c = seed(&regions[li], ai, e)?;
                let in_outer = point_in_region(&regions[li], c)?;
                if !in_outer {
                    return None;
                }
                for &hk in &hole_idx {
                    if !point_in_region(&regions[hk], c)? {
                        return None;
                    }
                }
                Some(c)
            })?;
        out.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: lp.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(interior),
            inner_loops: holes,
        });
    }
    if pipeline_trace_enabled() {
        pipeline_trace(format_args!(
            "  sphere multi-component arrangement: cycles={} comps={} regions={}",
            nl,
            comp_ids.len(),
            out.len(),
        ));
    }
    (!out.is_empty()).then_some(out)
}

/// Sphere-specific region builder for the closed-surface curved-Boolean case.
///
/// A sphere (untrimmed — `boundary_edges` empty) cut by N coplanar circles
/// divides into N "caps" (one per circle, the side FAR from the sphere centre)
/// plus one "central" region (everything on the NEAR side of every circle,
/// carrying the N circles as inner-loop holes). The general DCEL walker cannot
/// produce these: an iso-parametric cut circle projects to a zero-area line in
/// `(u, v)`, so every cycle is discarded by the signed-area filter, and a
/// closed surface has no outer boundary for the multi-hole central face.
///
/// We build the regions directly from the pre-split cut circles and rely on
/// [`spherical_circular_membership`] (geometric plane half-spaces) for coverage
/// during classification and tessellation. Returns `None` when the face is not
/// an untrimmed sphere cut by circles, so the caller uses the normal path.
pub(super) fn split_sphere_face_by_circles(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    boundary_empty: bool,
) -> Option<Vec<SplitFace>> {
    use crate::primitives::curve::{Arc, Circle};
    use crate::primitives::surface::Sphere;

    if !boundary_empty {
        return None;
    }
    let surface = model.surfaces.get(surface_id)?;
    let sphere = surface.as_any().downcast_ref::<Sphere>()?;
    let center = sphere.center;
    let radius = sphere.radius;

    // Group the graph's circle edges by curve id — a cut circle's pre-split
    // sub-edges all reference the same `Circle` curve. BTreeMap for determinism.
    // Sorted edge iteration so the per-curve arc lists (and the arrangement walk
    // seeded from them) are deterministic regardless of the HashMap seed.
    let mut sorted_eids: Vec<EdgeId> = graph.edges.keys().copied().collect();
    sorted_eids.sort_unstable();
    let mut by_curve: std::collections::BTreeMap<CurveId, Vec<EdgeId>> =
        std::collections::BTreeMap::new();
    for eid in sorted_eids {
        let Some(edge) = model.edges.get(eid) else {
            continue;
        };
        if let Some(curve) = model.curves.get(edge.curve_id) {
            // Accept both full `Circle` cuts and `Arc` sub-edges. A plane through
            // the sphere CENTRE (sphere centred exactly on a box corner) cuts a
            // great circle that, pre-split at its crossings, is materialised as
            // `Arc`s, not sub-ranges of a shared `Circle` — a Circle-only filter
            // left `by_curve` empty and the whole sphere went unsplit.
            let circular = curve.as_any().downcast_ref::<Circle>().is_some()
                || curve.as_any().downcast_ref::<Arc>().is_some();
            if circular {
                by_curve.entry(edge.curve_id).or_default().push(eid);
            }
        }
    }
    if by_curve.is_empty() {
        return None;
    }

    // Detect MUTUALLY-INTERSECTING circles: a vertex touched by arcs of two or
    // more distinct cut circles is a circle–circle crossing. The disjoint-cap
    // builder below is only valid for non-crossing circles; when circles cross
    // (corner poke), walk the full spherical arrangement instead.
    {
        let mut vid_curves: HashMap<VertexId, std::collections::BTreeSet<CurveId>> = HashMap::new();
        for (&cid, eids) in &by_curve {
            for &eid in eids {
                if let Some(edge) = model.edges.get(eid) {
                    for vid in [edge.start_vertex, edge.end_vertex] {
                        vid_curves.entry(vid).or_default().insert(cid);
                    }
                }
            }
        }
        let intersecting = vid_curves.values().any(|s| s.len() >= 2);
        if intersecting {
            let arc_edges: Vec<EdgeId> = by_curve.values().flatten().copied().collect();
            let face_loops = sphere_arrangement_faces(model, center, &arc_edges);
            if face_loops.len() < 2 {
                return None;
            }
            // MULTI-COMPONENT cut graph (#88 poke-through): disjoint loop
            // systems (e.g. two lone poke circles + an edge-straddling lens)
            // are walked per-component above, so their "rest of the sphere"
            // sides overlap and ignore each other's cuts. Assemble the true
            // nested regions instead. Single-component arrangements (corner
            // poke #60, near-vertex, poke-edge #92) return `None` here and
            // use the unchanged path below.
            if let Some(faces) = assemble_multi_component_sphere_regions(
                model,
                center,
                radius,
                surface_id,
                face_id,
                origin_solid,
                &face_loops,
            ) {
                return Some(faces);
            }
            // Interior point per region. DEFAULT = mean of the loop's arc
            // midpoints (robust for the normal case where every region has its
            // OWN distinct arcs — e.g. the off-centre corner poke's many cells).
            // EXCEPTION = a region and its COMPLEMENT that share ALL their arcs
            // (a spherical triangle and "the rest of the sphere", e.g. the
            // sphere-on-corner-vertex 2-region split): the mean lands on the SAME
            // side for both and mis-classifies one, so place those by loop
            // ORIENTATION (left of the directed boundary). Detect them as loops
            // whose unordered edge-set is shared by ≥2 loops.
            let edge_set = |lp: &[(EdgeId, bool)]| -> Vec<EdgeId> {
                let mut k: Vec<EdgeId> = lp.iter().map(|&(e, _)| e).collect();
                k.sort_unstable();
                k.dedup();
                k
            };
            let mut set_count: std::collections::BTreeMap<Vec<EdgeId>, usize> =
                std::collections::BTreeMap::new();
            for lp in &face_loops {
                *set_count.entry(edge_set(lp)).or_default() += 1;
            }
            let circ_geom = |cid: CurveId| -> Option<(Point3, Vector3)> {
                let c = model.curves.get(cid)?;
                if let Some(ci) = c.as_any().downcast_ref::<Circle>() {
                    Some((ci.center(), ci.normal()))
                } else {
                    c.as_any()
                        .downcast_ref::<Arc>()
                        .map(|ar| (ar.center, ar.normal))
                }
            };
            let mean_interior = |lp: &[(EdgeId, bool)]| -> Option<Point3> {
                let mut acc = Vector3::ZERO;
                let mut cnt = 0.0;
                for &(eid, _) in lp {
                    if let Some(edge) = model.edges.get(eid) {
                        if let Some(curve) = model.curves.get(edge.curve_id) {
                            let t = 0.5 * (edge.param_range.start + edge.param_range.end);
                            if let Ok(p) = curve.evaluate(t) {
                                acc = acc + (p.position - Point3::ORIGIN);
                                cnt += 1.0;
                            }
                        }
                    }
                }
                if cnt == 0.0 {
                    return None;
                }
                let dir = ((Point3::ORIGIN + acc * (1.0 / cnt)) - center)
                    .normalize()
                    .unwrap_or(Vector3::Z);
                Some(center + dir * radius)
            };
            let oriented_interior = |lp: &[(EdgeId, bool)]| -> Option<Point3> {
                // Rim-centroid direction (always on the SMALL side of the shared
                // boundary).
                let mut acc = Vector3::ZERO;
                let mut cnt = 0.0;
                for &(eid, _) in lp {
                    let edge = model.edges.get(eid)?;
                    let curve = model.curves.get(edge.curve_id)?;
                    let t = 0.5 * (edge.param_range.start + edge.param_range.end);
                    if let Ok(p) = curve.evaluate(t) {
                        acc = acc + (p.position - center);
                        cnt += 1.0;
                    }
                }
                if cnt == 0.0 {
                    return None;
                }
                let cdir0 = (acc * (1.0 / cnt)).normalize().ok()?;
                // Which side is THIS loop's interior? The LEFT of the first
                // directed edge (tangent to the sphere). If it points toward
                // cdir0 the face is the small (cdir0) side; otherwise it is the
                // COMPLEMENT, whose interior is the antipode −cdir0 (deep in the
                // 7/8 petal). Place the interior point DECISIVELY at ±cdir0·r so
                // it drives BOTH the in/out classification AND the tessellation
                // fan apex (a 0.1r nudge sits too near the rim to do either).
                let &(eid, fwd) = lp.first()?;
                let edge = model.edges.get(eid)?;
                let tmid = 0.5 * (edge.param_range.start + edge.param_range.end);
                let mp = model
                    .curves
                    .get(edge.curve_id)?
                    .evaluate(tmid)
                    .ok()?
                    .position;
                let (cc, normal) = circ_geom(edge.curve_id)?;
                let mut tang = normal.cross(&(mp - cc)).normalize().ok()?;
                if !fwd {
                    tang = tang * -1.0;
                }
                let nout = (mp - center).normalize().ok()?;
                let into_face = nout.cross(&tang);
                let cdir0_tan = cdir0 - nout * cdir0.dot(&nout);
                let side = if into_face.dot(&cdir0_tan) >= 0.0 {
                    cdir0
                } else {
                    cdir0 * -1.0
                };
                Some(center + side * radius)
            };
            // Verified-interior fallback for the MEAN path (#88): a region
            // bounded by arcs of several planes can have its mean-of-
            // midpoints land OUTSIDE the region (hub-and-satellites: the hub
            // midpoints tip the mean across the hub plane) or exactly ON its
            // own boundary (a great-circle hemisphere: every boundary
            // midpoint lies in the cut plane). Verification must be SHAPE-
            // AGNOSTIC — a half-space conjunction is wrong for union-type
            // regions like the bite between a chord-chain and the great
            // circle ((y>1 ∨ z<−1) ∧ x<1) — so membership is geodesic
            // CROSSING-PARITY against the region's own directed loop, with a
            // small `into_face` nudge as the locally-inside reference. When
            // the mean verifies inside (every conquered cell) nothing
            // changes; otherwise the largest parity-verified nudge replaces
            // it, falling back to the smallest nudge (locally inside by the
            // loop's orientation).
            struct ASeg {
                cc: Point3,
                n: Vector3,
                u: Vector3,
                v: Vector3,
                theta_end: f64,
                mid_low: bool,
                p_mid: Point3,
                into_face: Vector3,
            }
            let build_segs = |lp: &[(EdgeId, bool)]| -> Option<Vec<ASeg>> {
                let tau = std::f64::consts::TAU;
                let mut segs = Vec::with_capacity(lp.len());
                for &(eid, fwd) in lp {
                    let edge = model.edges.get(eid)?;
                    let (cc, n_raw) = circ_geom(edge.curve_id)?;
                    let n = n_raw.normalize().ok()?;
                    let sp = model.vertices.get_position(edge.start_vertex)?;
                    let ep = model.vertices.get_position(edge.end_vertex)?;
                    let p_start = Point3::new(sp[0], sp[1], sp[2]);
                    let p_end = Point3::new(ep[0], ep[1], ep[2]);
                    let tmid = 0.5 * (edge.param_range.start + edge.param_range.end);
                    let p_mid = model
                        .curves
                        .get(edge.curve_id)?
                        .evaluate(tmid)
                        .ok()?
                        .position;
                    let u = (p_start - cc).normalize().ok()?;
                    let v = n.cross(&u);
                    let theta = |x: Point3| -> f64 {
                        let d = x - cc;
                        let t = d.dot(&v).atan2(d.dot(&u));
                        if t < 0.0 {
                            t + tau
                        } else {
                            t
                        }
                    };
                    let dse = p_end - p_start;
                    let closed = dse.dot(&dse) < 1e-18;
                    let theta_end = if closed { tau } else { theta(p_end) };
                    let mid_low = closed || theta(p_mid) <= theta_end;
                    let mut tang = n.cross(&(p_mid - cc)).normalize().ok()?;
                    if !fwd {
                        tang = tang * -1.0;
                    }
                    let nout = (p_mid - center).normalize().ok()?;
                    let into_face = nout.cross(&tang).normalize().ok()?;
                    segs.push(ASeg {
                        cc,
                        n,
                        u,
                        v,
                        theta_end,
                        mid_low,
                        p_mid,
                        into_face,
                    });
                }
                (!segs.is_empty()).then_some(segs)
            };
            let seg_seed = |s: &ASeg, e: f64| -> Option<Point3> {
                let dir = ((s.p_mid - center) * (1.0 / radius) + s.into_face * e)
                    .normalize()
                    .ok()?;
                Some(center + dir * radius)
            };
            // Parity of geodesic p→q crossings with the loop's arcs; `None`
            // on a degenerate configuration (crossing at an arc endpoint or
            // at p/q, geodesic in an arc's plane, p≈±q).
            let parity_inside = |segs: &[ASeg], p: Point3, q: Point3| -> Option<bool> {
                let tau = std::f64::consts::TAU;
                let p_hat = (p - center).normalize().ok()?;
                let q_hat = (q - center).normalize().ok()?;
                let ngv = p_hat.cross(&q_hat);
                if ngv.dot(&ngv) < 1e-16 {
                    return None;
                }
                let ng = ngv.normalize().ok()?;
                let mut crossings = 0usize;
                for a in segs {
                    let m = a.n.dot(&ng);
                    let denom = 1.0 - m * m;
                    let h = (center - a.cc).dot(&a.n);
                    if denom < 1e-12 {
                        if h.abs() < 1e-9 {
                            return None;
                        }
                        continue;
                    }
                    let y0 = a.n * (-h / denom) + ng * (h * m / denom);
                    let d = a.n.cross(&ng);
                    let t2 = (radius * radius - y0.dot(&y0)) / denom;
                    if t2 < 1e-14 {
                        if t2 > -1e-14 {
                            return None;
                        }
                        continue;
                    }
                    let t = t2.sqrt();
                    for s in [center + y0 + d * t, center + y0 - d * t] {
                        let ds = s - a.cc;
                        let th = {
                            let t0 = ds.dot(&a.v).atan2(ds.dot(&a.u));
                            if t0 < 0.0 {
                                t0 + tau
                            } else {
                                t0
                            }
                        };
                        const END_BAND: f64 = 1e-6;
                        let span_low = th <= a.theta_end;
                        let on = if a.mid_low { span_low } else { !span_low };
                        let near_end = th < END_BAND
                            || th > tau - END_BAND
                            || (th - a.theta_end).abs() < END_BAND;
                        if near_end {
                            return None;
                        }
                        if !on {
                            continue;
                        }
                        let s_hat = (s - center).normalize().ok()?;
                        let c1 = p_hat.cross(&s_hat).dot(&ng);
                        let c2 = s_hat.cross(&q_hat).dot(&ng);
                        if c1.abs() < 1e-9 || c2.abs() < 1e-9 {
                            return None;
                        }
                        if c1 > 0.0 && c2 > 0.0 {
                            crossings += 1;
                        }
                    }
                }
                Some(crossings % 2 == 0)
            };
            let region_contains = |segs: &[ASeg], p: Point3| -> Option<bool> {
                for &e in &[0.02_f64, 0.08, 0.25] {
                    for s in segs {
                        let Some(q) = seg_seed(s, e) else {
                            continue;
                        };
                        if let Some(inside) = parity_inside(segs, p, q) {
                            return Some(inside);
                        }
                    }
                }
                None
            };
            let mut faces: Vec<SplitFace> = Vec::new();
            for loop_edges in face_loops {
                let is_complement_pair =
                    set_count.get(&edge_set(&loop_edges)).copied().unwrap_or(0) >= 2;
                let interior = if is_complement_pair {
                    oriented_interior(&loop_edges).or_else(|| mean_interior(&loop_edges))
                } else {
                    let mean = mean_interior(&loop_edges);
                    match (mean, build_segs(&loop_edges)) {
                        (Some(mp), Some(segs)) => {
                            if region_contains(&segs, mp) == Some(true) {
                                Some(mp)
                            } else {
                                // Largest parity-verified nudge wins; the
                                // smallest nudge is locally inside by loop
                                // orientation and is the final fallback.
                                let mut found: Option<Point3> = None;
                                'cand: for &e in &[1.6_f64, 0.7, 0.25, 0.08] {
                                    for s in &segs {
                                        if let Some(c) = seg_seed(s, e) {
                                            if region_contains(&segs, c) == Some(true) {
                                                found = Some(c);
                                                break 'cand;
                                            }
                                        }
                                    }
                                }
                                found
                                    .or_else(|| segs.iter().find_map(|s| seg_seed(s, 0.02)))
                                    .or(Some(mp))
                            }
                        }
                        (m, _) => m,
                    }
                };
                let Some(interior) = interior else {
                    continue;
                };
                faces.push(SplitFace {
                    was_split: true,
                    original_face: face_id,
                    surface: surface_id,
                    boundary_edges: loop_edges,
                    classification: FaceClassification::OnBoundary,
                    from_solid: origin_solid,
                    interior_point: Some(interior),
                    inner_loops: Vec::new(),
                });
            }
            return (!faces.is_empty()).then_some(faces);
        }
    }

    // The disjoint-cap builder below assumes each cut is a full `Circle` (one cap
    // per circle, on the side far from the centre). A non-intersecting `Arc` cut
    // has no closed circle to cap, so defer to the generic splitter rather than
    // mis-build a cap from an arc.
    let all_full_circles = by_curve.keys().all(|&cid| {
        model
            .curves
            .get(cid)
            .map(|c| c.as_any().downcast_ref::<Circle>().is_some())
            .unwrap_or(false)
    });
    if !all_full_circles {
        return None;
    }

    // Order one circle's sub-edges into a connected (edge, forward) loop by
    // walking shared endpoints.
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

    let mut cap_faces: Vec<SplitFace> = Vec::new();
    let mut circle_loops: Vec<Vec<(EdgeId, bool)>> = Vec::new();
    let mut planes: Vec<(Point3, Vector3)> = Vec::new();

    for (&cid, eids) in &by_curve {
        let Some(circle) = model
            .curves
            .get(cid)
            .and_then(|c| c.as_any().downcast_ref::<Circle>())
        else {
            continue;
        };
        let c_center = circle.center();
        let c_axis = circle.normal().normalize().unwrap_or(Vector3::Z);
        let ordered = order_loop(eids);
        circle_loops.push(ordered.clone());
        planes.push((c_center, c_axis));

        // Cap interior = the far pole: sphere centre + radius along the
        // direction from the sphere centre to the circle's centre.
        let dir = (c_center - center).normalize().unwrap_or(c_axis);
        let cap_interior = center + dir * radius;
        cap_faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: ordered,
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(cap_interior),
            inner_loops: Vec::new(),
        });
    }

    // Central region interior: a sphere point on the near side of every cut
    // plane. Probe the ±axis and corner-diagonal directions.
    let near_side = |p: Point3| -> bool {
        planes.iter().all(|&(c, n)| {
            let pp = (p - c).dot(&n);
            let oo = (center - c).dot(&n);
            pp * oo >= 0.0
        })
    };
    let mut dirs: Vec<Vector3> = Vec::new();
    for &s in &[-1.0_f64, 1.0] {
        dirs.push(Vector3::new(s, 0.0, 0.0));
        dirs.push(Vector3::new(0.0, s, 0.0));
        dirs.push(Vector3::new(0.0, 0.0, s));
    }
    for &sx in &[-1.0_f64, 1.0] {
        for &sy in &[-1.0_f64, 1.0] {
            for &sz in &[-1.0_f64, 1.0] {
                dirs.push(Vector3::new(sx, sy, sz));
            }
        }
    }
    let central_interior = dirs.into_iter().find_map(|d| {
        let dn = d.normalize().ok()?;
        let p = center + dn * radius;
        near_side(p).then_some(p)
    });

    // A SINGLE cut circle splits the sphere into exactly TWO caps (two spherical
    // regions, each bounded by that circle). The generic "central region carries
    // every circle as an inner-loop hole" representation is DEGENERATE for a GREAT
    // circle (sphere centre on the cut plane): the central region is then a full
    // hemisphere, and a hemisphere represented as an empty outer loop + a circle
    // hole tessellates ambiguously — the mesh resolves to a different hemisphere
    // (or the whole sphere) run-to-run, so the volume flickers (#82). Build the
    // second region as a proper cap instead: the same circle reversed (CCW from
    // the opposite side), interior at the opposite pole. For ≥2 disjoint circles
    // the central region is a genuine multiply-connected band, so keep the holes
    // representation there.
    if by_curve.len() == 1 {
        let (c_center, c_axis) = planes[0];
        let dir0 = (c_center - center).normalize().unwrap_or(c_axis);
        let reversed: Vec<(EdgeId, bool)> = circle_loops[0]
            .iter()
            .rev()
            .map(|&(e, f)| (e, !f))
            .collect();
        let mut result = cap_faces;
        result.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: reversed,
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(center - dir0 * radius),
            inner_loops: Vec::new(),
        });
        return Some(result);
    }

    let mut result = cap_faces;
    if let Some(ci) = central_interior {
        result.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: Vec::new(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(ci),
            inner_loops: circle_loops,
        });
    }
    Some(result)
}
