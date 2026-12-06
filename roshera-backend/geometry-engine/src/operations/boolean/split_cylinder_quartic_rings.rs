use super::*;

/// #35 Slice-2 Defect-A analogue, CARRIER/tool wall: a cylinder lateral
/// carrying the closed [`QsicCurve`] ovals of an unequal-radius
/// cross-bore, each ENCIRCLING this cylinder's axis (the smaller bore's
/// wall — every generator pierces the larger bore, so both quartic branches
/// wrap the wall as wavy rings), plus optional constant-axial entry/exit
/// ring cuts from the block faces.
///
/// Neither existing splitter accepts this topology (no full-height vertical
/// → window/sector decline; not two Ellipses → saddle declines) and the
/// generic DCEL cannot partition the seam-wrapping periodic lateral. The
/// wall partitions into axial BANDS between consecutive rings/loops —
/// well-defined because the loops' axial extents are pairwise DISJOINT
/// (min gap `2√(r_max²−r_min²)` for the perpendicular intersecting-axes
/// regime; verified structurally below, not assumed). Each band is a
/// 2-ring tube (outer = lower ring, inner hole = upper ring) with a
/// CONSTRUCTIVELY verified interior point at an axial level strictly
/// between its two rings (Defect-B analogue: no ill-conditioned
/// `closest_point` projection).
///
/// The overhang beyond the outermost flat rings is omitted — it lies
/// outside the block and would be dropped by classification; its cap rims
/// leave with the tool's end caps (Slice-1 saddle-splitter precedent, same
/// Difference-scope reasoning).
///
/// Returns `None` (→ next handler / DCEL) unless ALL Splitting edges are
/// quartic arcs forming closed encircling loops or constant-axial rings.
pub(super) fn split_cylinder_lateral_by_quartic_rings(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    boundary_edges: &[(EdgeId, bool)],
) -> Option<Vec<SplitFace>> {
    use crate::primitives::qsic_curve::QsicCurve;
    use crate::primitives::surface::Cylinder;

    let surface = model.surfaces.get(surface_id)?;
    let cyl = surface.as_any().downcast_ref::<Cylinder>()?;
    let axis = cyl.axis;
    let origin = cyl.origin;
    let radius = cyl.radius;
    let height = cyl
        .height_limits
        .map(|h| (h[1] - h[0]).abs())
        .unwrap_or(0.0);
    if height <= 0.0 {
        return None;
    }
    let v_tol = (height * 1.0e-3).max(1.0e-6);

    let axial_of = |vid: VertexId| -> Option<f64> {
        let p = model.vertices.get_position(vid)?;
        Some((Point3::new(p[0], p[1], p[2]) - origin).dot(&axis))
    };
    // θ frame ⟂ axis (identical seed rule to the sibling splitters).
    let seed = if axis.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    let u1 = axis.cross(&seed).normalize().ok()?;
    let u2 = axis.cross(&u1);

    // Partition the Splitting edges: quartic arcs by curve_id; constant-
    // axial ring arcs; anything else is foreign → not this splitter.
    let mut quartic_groups: std::collections::BTreeMap<CurveId, Vec<(EdgeId, VertexId, VertexId)>> =
        std::collections::BTreeMap::new();
    let mut ring_arcs: Vec<(EdgeId, VertexId, VertexId)> = Vec::new();
    for (&eid, ge) in graph.edges.iter() {
        if ge.edge_type != EdgeType::Splitting {
            continue;
        }
        let e = model.edges.get(eid)?;
        let is_quartic = model
            .curves
            .get(e.curve_id)
            .map(|c| c.as_any().downcast_ref::<QsicCurve>().is_some())
            .unwrap_or(false);
        if is_quartic {
            quartic_groups
                .entry(e.curve_id)
                .or_default()
                .push((eid, e.start_vertex, e.end_vertex));
        } else {
            let (sv, ev) = (axial_of(e.start_vertex)?, axial_of(e.end_vertex)?);
            if (sv - ev).abs() > v_tol {
                return None; // foreign slanted cut — not this topology
            }
            ring_arcs.push((eid, e.start_vertex, e.end_vertex));
        }
    }
    if quartic_groups.is_empty() {
        return None;
    }

    // Generic single-closed-loop orderer (deterministic: sorts by EdgeId).
    let order_loop = |mut group: Vec<(EdgeId, VertexId, VertexId)>| -> Option<Vec<(EdgeId, bool)>> {
        if group.is_empty() {
            return None;
        }
        group.sort_by_key(|&(e, _, _)| e);
        let (e0, s0, ev0) = group.remove(0);
        let start_v = s0;
        let mut cur = ev0;
        let mut out: Vec<(EdgeId, bool)> = vec![(e0, true)];
        while !group.is_empty() {
            let mut sel: Option<(usize, EdgeId, bool, VertexId)> = None;
            for (i, &(e, s, ev)) in group.iter().enumerate() {
                if s == cur {
                    sel = Some((i, e, true, ev));
                    break;
                }
                if ev == cur {
                    sel = Some((i, e, false, s));
                    break;
                }
            }
            let (i, e, fwd, next) = sel?;
            group.remove(i);
            out.push((e, fwd));
            cur = next;
        }
        if cur != start_v {
            return None;
        }
        Some(out)
    };

    // Each quartic group must close into a loop that ENCIRCLES the axis.
    // (winding, v_min, v_max, loop)
    let mut levels: Vec<(f64, f64, Vec<(EdgeId, bool)>)> = Vec::new();
    for (_cid, group) in quartic_groups {
        let lp = order_loop(group)?;
        let (winding, v_lo, v_hi) = quartic_loop_profile(model, origin, axis, u1, u2, &lp)?;
        if (winding.abs() - 2.0 * std::f64::consts::PI).abs() > 0.5 {
            return None; // a window loop, not an encircling ring — bore-wall case
        }
        levels.push((v_lo, v_hi, lp));
    }

    // Flat ring cuts: cluster by axial level, order each cluster into a
    // closed ring loop.
    if !ring_arcs.is_empty() {
        let mut with_level: Vec<(f64, EdgeId, VertexId, VertexId)> = Vec::new();
        for &(eid, sv, ev) in &ring_arcs {
            with_level.push((0.5 * (axial_of(sv)? + axial_of(ev)?), eid, sv, ev));
        }
        with_level.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut cluster: Vec<(EdgeId, VertexId, VertexId)> = Vec::new();
        let mut cluster_level = f64::NAN;
        let mut flush = |cluster: &mut Vec<(EdgeId, VertexId, VertexId)>,
                         level: f64,
                         levels: &mut Vec<(f64, f64, Vec<(EdgeId, bool)>)>|
         -> Option<()> {
            if cluster.is_empty() {
                return Some(());
            }
            let lp = order_loop(std::mem::take(cluster))?;
            levels.push((level, level, lp));
            Some(())
        };
        for (lvl, eid, sv, ev) in with_level {
            if cluster.is_empty() || (lvl - cluster_level).abs() <= v_tol.max(1.0e-3) {
                cluster.push((eid, sv, ev));
                cluster_level = lvl;
            } else {
                flush(&mut cluster, cluster_level, &mut levels)?;
                cluster.push((eid, sv, ev));
                cluster_level = lvl;
            }
        }
        flush(&mut cluster, cluster_level, &mut levels)?;
    } else {
        // No ring cuts: the band ends are the face's own constant-axial
        // rims (drop the axial seam edges, split by level) — Slice-1
        // boundary_src precedent.
        let mut lo_src: Vec<(EdgeId, VertexId, VertexId)> = Vec::new();
        let mut hi_src: Vec<(EdgeId, VertexId, VertexId)> = Vec::new();
        let mut lo_lvl = f64::INFINITY;
        let mut hi_lvl = f64::NEG_INFINITY;
        for &(eid, _) in boundary_edges {
            let e = model.edges.get(eid)?;
            let (a0, a1) = (axial_of(e.start_vertex)?, axial_of(e.end_vertex)?);
            if (a0 - a1).abs() > v_tol {
                continue; // seam
            }
            let lvl = 0.5 * (a0 + a1);
            lo_lvl = lo_lvl.min(lvl);
            hi_lvl = hi_lvl.max(lvl);
            if (lvl - lo_lvl).abs() <= v_tol {
                lo_src.push((eid, e.start_vertex, e.end_vertex));
            } else {
                hi_src.push((eid, e.start_vertex, e.end_vertex));
            }
        }
        if lo_src.is_empty() || hi_src.is_empty() {
            return None;
        }
        let lo_loop = order_loop(lo_src)?;
        let hi_loop = order_loop(hi_src)?;
        levels.push((lo_lvl, lo_lvl, lo_loop));
        levels.push((hi_lvl, hi_lvl, hi_loop));
    }

    // Bands need at least two levels; sort by axial midpoint and verify the
    // extents are pairwise DISJOINT (the regime's structural guarantee —
    // checked, not assumed).
    if levels.len() < 2 {
        return None;
    }
    levels.sort_by(|a, b| {
        (a.0 + a.1)
            .partial_cmp(&(b.0 + b.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for w in levels.windows(2) {
        if w[0].1 >= w[1].0 - 1.0e-9 {
            return None; // interleaved levels — not the disjoint-band regime
        }
    }

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]   quartic-ring SPLIT face={face_id:?}: {} levels → {} bands; extents={:?}",
            levels.len(),
            levels.len() - 1,
            levels
                .iter()
                .map(|(a, b, _)| (*a, *b))
                .collect::<Vec<(f64, f64)>>()
        );
    }

    // One band per consecutive level pair. Interior point at the axial
    // midpoint of the INTER-level gap (strictly between the two rings at
    // every θ, by the disjointness just verified).
    let mut faces = Vec::with_capacity(levels.len() - 1);
    for w in levels.windows(2) {
        let (_, lo_max, ref lo_loop) = w[0];
        let (hi_min, _, ref hi_loop) = w[1];
        let v_mid = 0.5 * (lo_max + hi_min);
        let interior = origin + axis * v_mid + u1 * radius;
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: lo_loop.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(interior),
            inner_loops: vec![hi_loop.clone()],
        });
    }
    Some(faces)
}
