use super::*;

/// Torus analogue of the sphere/cone/cylinder curved-Boolean fast paths, for a
/// RIM-POKE: the tube pokes box side-walls, each wall imprinting a closed quartic
/// oval on the torus near the outer equator (v≈0). The DCEL arrangement on the
/// doubly-periodic torus drops the seam-wrapping main body, so we build the
/// fragments explicitly: one **bump** per oval (the tube cap poking OUTSIDE the
/// box, bounded by that oval) plus one **main body** = the torus's original
/// commutator boundary carrying every oval as a hole.
pub(super) fn split_torus_face_by_ovals(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    boundary_edges: &[(EdgeId, bool)],
) -> Option<Vec<SplitFace>> {
    use crate::primitives::surface::Torus;

    let surface = model.surfaces.get(surface_id)?;
    let torus = surface.as_any().downcast_ref::<Torus>()?;

    let mut by_curve: std::collections::BTreeMap<CurveId, Vec<EdgeId>> =
        std::collections::BTreeMap::new();
    for ge in graph.edges.values() {
        if ge.edge_type != EdgeType::Splitting {
            continue;
        }
        if let Some(edge) = model.edges.get(ge.edge_id) {
            by_curve.entry(edge.curve_id).or_default().push(ge.edge_id);
        }
    }
    if by_curve.is_empty() {
        return None;
    }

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

    let tol = crate::math::Tolerance::default();
    let mut faces: Vec<SplitFace> = Vec::new();
    let mut ovals: Vec<Vec<(EdgeId, bool)>> = Vec::new();
    for (_cid, eids) in &by_curve {
        let oval = order_loop(eids);
        if oval.len() < 2 {
            continue;
        }
        let (mut su, mut cu) = (0.0_f64, 0.0_f64);
        let mut cnt = 0u32;
        for &(eid, _) in &oval {
            let Some(e) = model.edges.get(eid) else {
                continue;
            };
            for vid in [e.start_vertex, e.end_vertex] {
                if let Some(p) = model.vertices.get_position(vid) {
                    if let Ok((u, _v)) = torus.closest_point(&Point3::new(p[0], p[1], p[2]), tol) {
                        su += u.sin();
                        cu += u.cos();
                        cnt += 1;
                    }
                }
            }
        }
        if cnt == 0 {
            return None;
        }
        let u_center = su.atan2(cu);
        let bump_pt = torus.point_at(u_center, 0.0).ok()?;
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: oval.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(bump_pt),
            inner_loops: Vec::new(),
        });
        ovals.push(oval);
    }
    if ovals.is_empty() {
        return None;
    }

    let main_pt = torus.point_at(0.0, std::f64::consts::PI).ok()?;
    faces.push(SplitFace {
        was_split: true,
        original_face: face_id,
        surface: surface_id,
        boundary_edges: boundary_edges.to_vec(),
        classification: FaceClassification::OnBoundary,
        from_solid: origin_solid,
        interior_point: Some(main_pt),
        inner_loops: ovals,
    });

    Some(faces)
}
