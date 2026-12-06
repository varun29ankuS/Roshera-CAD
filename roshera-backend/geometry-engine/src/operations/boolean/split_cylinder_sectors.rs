use super::*;

/// Cylinder lateral cut by axis-PARALLEL generator lines — the RADIAL poke: a
/// wall pokes the cylinder side where radius exceeds the wall offset, so each box
/// side face imprints a full-height vertical generator. The lateral then splits
/// into angular θ-sectors between consecutive generators.
///
/// `split_cylinder_lateral_by_window` handles only a single off-axis window
/// (returns None on multiple generators), and the DCEL can't partition the
/// PERIODIC lateral (seam-wrapping) — the same degeneracy sphere/cone/torus each
/// dodge with a dedicated handler. This is the cylinder's.
///
/// By this point the arrangement is already complete: the rims have been split at
/// every generator endpoint (`presplit_boundary_t_junctions`), and the seam is a
/// full-height boundary edge. So the verticals (generators + seam) and the rim
/// arcs between them are ALL present — we walk them into sector loops, creating no
/// edges. Each sector loop is [left-vertical ↑, top-arc →, right-vertical ↓,
/// bottom-arc ←]; its interior point sits on the lateral at the sector's mid
/// angle so downstream classification keeps the in-box sectors and drops the
/// poking-out bulges (or vice-versa per op).
///
/// Returns None (→ DCEL) unless the lateral presents ≥3 full-height verticals
/// with a single rim arc closing each side of every sector — anything else is a
/// shape this handler doesn't own.
pub(super) fn split_cylinder_lateral_by_sectors(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
) -> Option<Vec<SplitFace>> {
    use crate::primitives::surface::Cylinder;
    let surface = model.surfaces.get(surface_id)?;
    let cyl = surface.as_any().downcast_ref::<Cylinder>()?;
    let axis = cyl.axis;
    let origin = cyl.origin;
    let radius = cyl.radius;
    let [h0, h1] = cyl.height_limits?;
    let span = (h1 - h0).abs();
    if span <= 0.0 {
        return None;
    }
    let span_tol = (span * 1.0e-3).max(1.0e-6);

    // Orthonormal frame perpendicular to the axis for angular ordering.
    let seed = if axis.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    let u1 = axis.cross(&seed).normalize().ok()?;
    let u2 = axis.cross(&u1);
    let two_pi = 2.0 * std::f64::consts::PI;
    let theta_of = |vid: VertexId| -> Option<f64> {
        let p = model.vertices.get_position(vid)?;
        let d = Point3::new(p[0], p[1], p[2]) - origin;
        Some(d.dot(&u2).atan2(d.dot(&u1)).rem_euclid(two_pi))
    };
    let axial_of = |vid: VertexId| -> Option<f64> {
        let p = model.vertices.get_position(vid)?;
        Some((Point3::new(p[0], p[1], p[2]) - origin).dot(&axis))
    };

    // Full-height verticals (generators + seam): (theta@bottom, bottom_vid, top_vid, edge_id).
    let mut verticals: Vec<(f64, VertexId, VertexId, EdgeId)> = Vec::new();
    for (&eid, _) in graph.edges.iter() {
        let e = model.edges.get(eid)?;
        let (sa, ea) = (axial_of(e.start_vertex)?, axial_of(e.end_vertex)?);
        if (sa - ea).abs() < span - span_tol {
            continue; // rim arc or partial — not a full-height vertical
        }
        let (bv, tv) = if sa <= ea {
            (e.start_vertex, e.end_vertex)
        } else {
            (e.end_vertex, e.start_vertex)
        };
        verticals.push((theta_of(bv)?, bv, tv, eid));
    }
    if verticals.len() < 3 {
        return None;
    }
    verticals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    // Rim arcs = every NON-vertical, non-degenerate edge lying on a rim (both
    // endpoints at the same axial height, ≈ h0 or ≈ h1), regardless of
    // edge_type. The rim is frequently subdivided into MANY small arcs: when an
    // adjacent cap face's boundary circle is imprinted onto the lateral (the
    // cap-circle self-coincidence), the rim is densified with `Splitting` arcs
    // well beyond the vertical crossings. So a sector side is a CHAIN of arcs,
    // not a single edge — build per-rim adjacency and walk it.
    let mut bottom_adj: HashMap<VertexId, Vec<(VertexId, EdgeId)>> = HashMap::new();
    let mut top_adj: HashMap<VertexId, Vec<(VertexId, EdgeId)>> = HashMap::new();
    let mut seen_arc: HashSet<EdgeId> = HashSet::new();
    for (&eid, _) in graph.edges.iter() {
        let e = model.edges.get(eid)?;
        if e.start_vertex == e.end_vertex {
            continue; // closed circle / degenerate — not a chain arc
        }
        let (sa, ea) = (axial_of(e.start_vertex)?, axial_of(e.end_vertex)?);
        if (sa - ea).abs() > span_tol {
            continue; // a vertical (generator/seam) or a slanted edge — not a flat rim arc
        }
        if !seen_arc.insert(eid) {
            continue;
        }
        let mid = 0.5 * (sa + ea);
        let adj = if (mid - h0).abs() <= (mid - h1).abs() {
            &mut bottom_adj
        } else {
            &mut top_adj
        };
        adj.entry(e.start_vertex)
            .or_default()
            .push((e.end_vertex, eid));
        adj.entry(e.end_vertex)
            .or_default()
            .push((e.start_vertex, eid));
    }

    let oriented = |eid: EdgeId, from: VertexId| -> Option<(EdgeId, bool)> {
        let e = model.edges.get(eid)?;
        if e.start_vertex == from {
            Some((eid, true))
        } else if e.end_vertex == from {
            Some((eid, false))
        } else {
            None
        }
    };

    // Walk a rim CCW (increasing θ) from `start` to `end`, returning the arc
    // chain oriented start→…→end. At each vertex pick the unvisited neighbour
    // with the smallest positive CCW angular gap, so densification vertices
    // between two verticals are traversed in order.
    let walk_ccw = |start: VertexId,
                    end: VertexId,
                    adj: &HashMap<VertexId, Vec<(VertexId, EdgeId)>>|
     -> Option<Vec<(EdgeId, bool)>> {
        let mut out: Vec<(EdgeId, bool)> = Vec::new();
        let mut cur = start;
        let mut prev: Option<VertexId> = None;
        let mut guard = 0usize;
        let limit = adj.len() + 4;
        while cur != end {
            guard += 1;
            if guard > limit {
                return None;
            }
            let cur_th = theta_of(cur)?;
            let neighbours = adj.get(&cur)?;
            let mut best: Option<(f64, VertexId, EdgeId)> = None;
            for &(nb, eid) in neighbours.iter() {
                if Some(nb) == prev {
                    continue;
                }
                let gap = (theta_of(nb)? - cur_th).rem_euclid(two_pi);
                if gap <= 1.0e-9 {
                    continue;
                }
                if best.map_or(true, |(g, _, _)| gap < g) {
                    best = Some((gap, nb, eid));
                }
            }
            let (_, nb, eid) = best?;
            out.push(oriented(eid, cur)?);
            prev = Some(cur);
            cur = nb;
        }
        Some(out)
    };

    let n = verticals.len();
    let mut faces = Vec::with_capacity(n);
    for i in 0..n {
        let (th_i, bi, ti, ei) = verticals[i];
        let (th_j, bj, tj, ej) = verticals[(i + 1) % n];
        // Top side: ti → tj CCW. Bottom side: bi → bj CCW, then reversed into
        // the loop as bj → bi.
        let top_chain = walk_ccw(ti, tj, &top_adj)?;
        let bot_chain = walk_ccw(bi, bj, &bottom_adj)?;
        let mut loop_edges: Vec<(EdgeId, bool)> =
            Vec::with_capacity(top_chain.len() + bot_chain.len() + 2);
        loop_edges.push(oriented(ei, bi)?); // left vertical bi → ti
        loop_edges.extend(top_chain); // top arc chain ti → tj
        loop_edges.push(oriented(ej, tj)?); // right vertical tj → bj
        for &(eid, fwd) in bot_chain.iter().rev() {
            loop_edges.push((eid, !fwd)); // bottom arc chain bj → bi
        }
        // Interior point on the lateral at the sector mid-angle (handle wrap) and
        // mid-height.
        let th_mid = if th_j >= th_i {
            0.5 * (th_i + th_j)
        } else {
            (0.5 * (th_i + th_j + two_pi)).rem_euclid(two_pi)
        };
        let mid_axial = 0.5 * (h0 + h1);
        let radial = u1 * th_mid.cos() + u2 * th_mid.sin();
        let interior = origin + axis * mid_axial + radial * radius;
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
    Some(faces)
}
