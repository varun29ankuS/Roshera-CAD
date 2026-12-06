use super::*;

/// #35 Slice-2 Defect-A analogue, PIERCED/bore wall: a cylinder lateral
/// carrying closed [`QsicCurve`] WINDOW loops (winding ≈ 0 — the
/// smaller cross-bore punches through this larger wall, leaving one oval
/// hole where it enters and one where it exits). The torus rim-poke
/// splitter (`split_torus_face_by_ovals`) is the direct precedent: emit one
/// fragment per oval window (classified by an interior point INSIDE the
/// piercing tool → dropped by Difference) plus the main body carrying every
/// oval as a hole.
///
/// Interior points are verified on the unrolled chart via
/// `curved_fragment_interior_point` (Defect-B machinery), with a
/// constructive fallback: the window centre (circular-mean θ, mean axial)
/// for windows, and a θ chosen in the angular gap AWAY from every window
/// for the main body.
///
/// Returns `None` (→ DCEL) unless EVERY Splitting edge is a quartic arc and
/// every loop closes, avoids the rims, and does NOT encircle the axis.
pub(super) fn split_cylinder_lateral_by_interior_ovals(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    boundary_edges: &[(EdgeId, bool)],
) -> Option<Vec<SplitFace>> {
    use crate::primitives::qsic_curve::QsicCurve;

    // One shared chart: same seed rule, same v_tol, same seam guard band as
    // `split_cylinder_lateral_by_window`, so the two handlers cannot disagree
    // about where θ = 0 is when they call the same detour builder.
    let chart = CylLateralChart::of_surface(model, surface_id)?;
    let CylLateralChart {
        origin,
        axis,
        u1,
        u2,
        radius,
        v_lo: face_v_lo,
        v_hi: face_v_hi,
        v_tol,
        band_ang,
    } = chart;
    let two_pi = 2.0 * std::f64::consts::PI;

    // EVERY Splitting edge must be a quartic arc (windows only — any other
    // cut on this wall means a topology this handler does not own).
    let mut quartic_groups: std::collections::BTreeMap<CurveId, Vec<(EdgeId, VertexId, VertexId)>> =
        std::collections::BTreeMap::new();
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
        if !is_quartic {
            return None;
        }
        quartic_groups
            .entry(e.curve_id)
            .or_default()
            .push((eid, e.start_vertex, e.end_vertex));
    }
    if quartic_groups.is_empty() {
        return None;
    }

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

    // Per-window bookkeeping: ordered loop + sampled θ centre/extent.
    struct Window {
        lp: Vec<(EdgeId, bool)>,
        theta_center: f64,
        theta_halfwidth: f64,
        v_center: f64,
    }
    let mut windows: Vec<Window> = Vec::new();
    for (_cid, group) in quartic_groups {
        let lp = order_loop(group)?;
        let (winding, v_lo, v_hi) = quartic_loop_profile(model, origin, axis, u1, u2, &lp)?;
        if winding.abs() > 0.5 {
            return None; // encircling ring — carrier-wall case, not a window
        }
        // Rim avoidance: the window must sit strictly inside the lateral.
        if v_lo <= face_v_lo + v_tol || v_hi >= face_v_hi - v_tol {
            return None;
        }
        // Sampled θ centre (circular mean) and angular half-width.
        let mut sum_sin = 0.0_f64;
        let mut sum_cos = 0.0_f64;
        let mut thetas: Vec<f64> = Vec::new();
        for &(eid, fwd) in &lp {
            let e = model.edges.get(eid)?;
            let curve = model.curves.get(e.curve_id)?;
            let (t0, t1) = if fwd {
                (e.param_range.start, e.param_range.end)
            } else {
                (e.param_range.end, e.param_range.start)
            };
            for k in 0..=8usize {
                let t = t0 + (t1 - t0) * (k as f64) / 8.0;
                let p = curve.point_at(t).ok()?;
                let d = p - origin;
                let th = d.dot(&u2).atan2(d.dot(&u1));
                sum_sin += th.sin();
                sum_cos += th.cos();
                thetas.push(th);
            }
        }
        let theta_center = sum_sin.atan2(sum_cos);
        let mut halfwidth = 0.0_f64;
        for &th in &thetas {
            let mut d = th - theta_center;
            while d > std::f64::consts::PI {
                d -= two_pi;
            }
            while d < -std::f64::consts::PI {
                d += two_pi;
            }
            halfwidth = halfwidth.max(d.abs());
        }
        windows.push(Window {
            lp,
            theta_center: theta_center.rem_euclid(two_pi),
            theta_halfwidth: halfwidth,
            v_center: 0.5 * (v_lo + v_hi),
        });
    }

    let wrap = |th: f64, v: f64| -> Point3 {
        origin + axis * v + (u1 * th.cos() + u2 * th.sin()) * radius
    };

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]   interior-oval SPLIT face={face_id:?}: {} window(s); centres={:?}",
            windows.len(),
            windows
                .iter()
                .map(|w| (w.theta_center, w.theta_halfwidth, w.v_center))
                .collect::<Vec<_>>()
        );
    }

    let mut faces: Vec<SplitFace> = Vec::new();
    for w in &windows {
        // Verified chart interior point; constructive centre fallback.
        let ip = curved_fragment_interior_point(model, surface_id, &w.lp, &[])
            .unwrap_or_else(|| wrap(w.theta_center, w.v_center));
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: w.lp.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(ip),
            inner_loops: Vec::new(),
        });
    }

    // ---- Main body --------------------------------------------------------
    //
    // SEAM-STRADDLING windows (kernel-observed face-21 state): a window whose
    // angular interval contains the face's parameterisation seam CANNOT be a
    // plain inner hole — the outer loop's axial seam edges would cross the
    // void (the seam sub-edge between the two seam×oval T-junction vertices
    // runs through the hole), the unrolled chart polygon is invalid, and
    // curved-CDT falls back to an untrimmed grid that covers the bore
    // (measured: PolygonInvalid + 1152 open mesh edges). The correct B-Rep
    // resolution: the outer loop DETOURS around each straddling window —
    //
    //   bottom rim (full circle, +θ from the seam corner)
    //   → seam ASCENT, splicing each straddling window's seam-NEGATIVE
    //     half-chain (θ just below the seam ⇔ chart-inside of the 2π border)
    //   → top rim (full circle, −θ)
    //   → seam DESCENT, splicing the seam-POSITIVE half-chains
    //
    // — the in-window seam segments drop out naturally (the walk routes
    // around them), and only NON-straddling windows remain inner holes. The
    // chart polygon is then simple and curved-CDT meshes it natively.

    // Classify the graph's (post-T-junction-split) Boundary edges.
    let bnd = classify_cyl_lateral_boundary(model, &chart, graph)?;

    // Which windows straddle the seam? Guard band: a window EDGE passing
    // within τ_coincide of the seam is a grazing configuration this handler
    // refuses (→ DCEL) rather than guessing.
    let mut straddlers: Vec<usize> = Vec::new();
    if let Some(&(_, seam_lo_vid, _, _, _)) = bnd.seam_segments.first() {
        let theta_seam = chart.theta_of_vertex(model, seam_lo_vid)?;
        for (i, w) in windows.iter().enumerate() {
            let dist = wrap_to_pm_pi(theta_seam - w.theta_center).abs();
            if dist < w.theta_halfwidth - band_ang {
                straddlers.push(i);
            } else if dist <= w.theta_halfwidth + band_ang {
                return None; // seam grazes the window edge — refuse to guess
            }
        }
    }

    // Fallback interior θ = the largest angular gap between window intervals.
    let gap_theta_ip = || -> Option<Point3> {
        let mut centers: Vec<(f64, f64)> = windows
            .iter()
            .map(|w| (w.theta_center, w.theta_halfwidth))
            .collect();
        centers.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let n = centers.len();
        let mut best: Option<(f64, f64)> = None; // (gap, mid_theta)
        for i in 0..n {
            let (c0, h0) = centers[i];
            let (c1, h1) = centers[(i + 1) % n];
            let start = c0 + h0;
            let end = if i + 1 == n {
                c1 + two_pi - h1
            } else {
                c1 - h1
            };
            let gap = end - start;
            if gap > best.map_or(0.0, |(g, _)| g) {
                best = Some((gap, (0.5 * (start + end)).rem_euclid(two_pi)));
            }
        }
        best.filter(|&(gap, _)| gap > 1.0e-3)
            .map(|(_, th)| wrap(th, 0.5 * (face_v_lo + face_v_hi)))
    };
    let all_window_loops: Vec<Vec<(EdgeId, bool)>> = windows.iter().map(|w| w.lp.clone()).collect();

    if straddlers.is_empty() {
        // Plain case: every window is a proper inner hole; the original
        // boundary is reused verbatim.
        let main_ip =
            curved_fragment_interior_point(model, surface_id, boundary_edges, &all_window_loops)
                .or_else(gap_theta_ip)?;
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: boundary_edges.to_vec(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(main_ip),
            inner_loops: windows.into_iter().map(|w| w.lp).collect(),
        });
        return Some(faces);
    }

    // Every straddling window is absorbed into the outer boundary by the
    // shared detour builder; the in-window seam segments drop out of the walk.
    let straddling_loops: Vec<Vec<(EdgeId, bool)>> = straddlers
        .iter()
        .filter_map(|&i| windows.get(i).map(|w| w.lp.clone()))
        .collect();
    let outer = detour_outer_around_seam_straddlers(model, &chart, &bnd, &straddling_loops)?;

    let inner_hole_loops: Vec<Vec<(EdgeId, bool)>> = windows
        .iter()
        .enumerate()
        .filter(|(i, _)| !straddlers.contains(i))
        .map(|(_, w)| w.lp.clone())
        .collect();

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]   interior-oval main body: seam-straddling windows={straddlers:?}; \
             detoured outer={} edges, {} inner hole(s)",
            outer.len(),
            inner_hole_loops.len()
        );
    }

    // Interior point: exclusion against ALL windows (the straddler's region
    // is outside the detoured outer, but the hole-band logic only reads the
    // loops' axial extents, which are wrap-independent).
    let main_ip = curved_fragment_interior_point(model, surface_id, &outer, &all_window_loops)
        .or_else(gap_theta_ip)?;
    faces.push(SplitFace {
        was_split: true,
        original_face: face_id,
        surface: surface_id,
        boundary_edges: outer,
        classification: FaceClassification::OnBoundary,
        from_solid: origin_solid,
        interior_point: Some(main_ip),
        inner_loops: inner_hole_loops,
    });
    Some(faces)
}
