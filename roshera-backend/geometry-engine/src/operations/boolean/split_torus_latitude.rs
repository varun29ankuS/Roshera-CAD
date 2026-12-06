use super::*;

/// Torus face cut ONLY by latitude circles (from axis-perpendicular planes):
/// the circles, sorted by tube angle `v` round the tube, cut it into seamless
/// BANDS, one between each consecutive pair (cyclically). Each band is bounded
/// by its two circles alone — the torus's own seam edges (meridian + equator)
/// are interior to some band and drop out, which is why the DCEL walker (which
/// works in the doubly-periodic `(u, v)` chart, where an iso-v circle has zero
/// area) cannot assemble these faces.
///
/// Loop senses follow the face-on-the-LEFT rule seen from the face's outward
/// side: at a rim, `n × t` points into the band. The two bands meeting at a
/// circle therefore walk it in opposite directions, and the band mesher reads
/// which tube arc each band covers from exactly this rule. Interior points sit
/// at each band's mid tube angle. `None` unless every cut is a latitude circle
/// of this (untrimmed) torus and there are at least two of them.
pub(super) fn split_torus_face_by_latitude_circles(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    cut_curves: &[CurveId],
) -> Option<Vec<SplitFace>> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Torus;

    let surface = model.surfaces.get(surface_id)?;
    let torus = surface.as_any().downcast_ref::<Torus>()?;
    if torus.param_limits.is_some() {
        return None;
    }
    let axis = torus.axis.normalize().ok()?;
    let (c, big_r, small_r) = (torus.center, torus.major_radius, torus.minor_radius);
    let tol = crate::math::Tolerance::default()
        .distance()
        .max(1e-9 * (big_r + small_r));
    let osign = model.faces.get(face_id)?.orientation.sign();
    let tau = std::f64::consts::TAU;

    let decline = |why: &str| {
        if pipeline_trace_enabled() {
            eprintln!("[bool]   torus latitude split declined: face={face_id:?}: {why}");
        }
    };
    // A latitude circle of this torus: (height h, radius ρ, tube angle v).
    let latitude = |cid: CurveId| -> Option<(f64, f64, f64)> {
        let circle = model.curves.get(cid)?.as_any().downcast_ref::<Circle>()?;
        if circle.normal().cross(&axis).magnitude() > 1e-9 {
            return None;
        }
        let w = circle.center() - c;
        let h = w.dot(&axis);
        let rho = circle.radius();
        if (w - axis * h).magnitude() > tol
            || (((rho - big_r).powi(2) + h * h).sqrt() - small_r).abs() > tol
        {
            return None;
        }
        Some((h, rho, h.atan2(rho - big_r).rem_euclid(tau)))
    };

    // Only the WHOLE primitive torus face: no holes, and its boundary carries
    // the meridian seam (a circle in a plane containing the axis). A band left
    // by an earlier cut has no meridian, and banding it cyclically would
    // invent a region outside the face.
    let face = model.faces.get(face_id)?;
    let has_meridian = face.inner_loops.is_empty()
        && model.loops.get(face.outer_loop).is_some_and(|l| {
            l.edges.iter().any(|&eid| {
                model
                    .edges
                    .get(eid)
                    .and_then(|e| model.curves.get(e.curve_id))
                    .and_then(|cv| cv.as_any().downcast_ref::<Circle>().map(|ci| ci.normal()))
                    .is_some_and(|nrm| nrm.dot(&axis).abs() < 1e-9)
            })
        });
    if !has_meridian {
        decline("not the whole torus face (no meridian seam, or holes)");
        return None;
    }

    // Every CUT edge must lie on a latitude circle.
    for ge in graph.edges.values() {
        if ge.edge_type != EdgeType::Splitting {
            continue;
        }
        let edge = model.edges.get(ge.edge_id)?;
        if latitude(edge.curve_id).is_none() {
            decline("a cut that is not a latitude circle");
            return None;
        }
    }

    // One band delimiter per cut curve, made of its own cut edges. A cut that
    // left NO cut edge here was merged into a coincident boundary edge — a cut
    // exactly through the torus's equator seam. The two copies of that circle
    // (the seam on the torus, the cut on the other operand) are split at
    // different points and do not weld, so banding with the seam's edges
    // yields an open, unsound solid. Decline instead: the boolean then refuses
    // with a typed error rather than returning a wrong solid.
    let mut by_curve: std::collections::BTreeMap<CurveId, (f64, Vec<EdgeId>)> =
        std::collections::BTreeMap::new();
    for &cid in cut_curves {
        let Some((_, _, v)) = latitude(cid) else {
            decline("a cut curve that is not a latitude circle");
            return None;
        };
        let eids: Vec<EdgeId> = graph
            .edges
            .values()
            .filter(|ge| {
                ge.edge_type == EdgeType::Splitting
                    && model
                        .edges
                        .get(ge.edge_id)
                        .is_some_and(|e| e.curve_id == cid)
            })
            .map(|ge| ge.edge_id)
            .collect();
        if eids.is_empty() {
            decline("a cut circle coincides with the torus's equator seam (not supported)");
            return None;
        }
        by_curve.insert(cid, (v, eids));
    }
    if by_curve.len() < 2 {
        decline("fewer than two latitude cuts (one latitude circle cannot separate a torus)");
        return None;
    }

    // Chain one circle's arcs into a closed loop.
    let chain = |eids: &[EdgeId]| -> Option<Vec<(EdgeId, bool)>> {
        let mut remaining: Vec<EdgeId> = eids.to_vec();
        let first = remaining.remove(0);
        let e0 = model.edges.get(first)?;
        let start = e0.start_vertex;
        let mut cur = e0.end_vertex;
        let mut out = vec![(first, true)];
        while !remaining.is_empty() {
            let (i, fwd, next) = remaining.iter().enumerate().find_map(|(i, &eid)| {
                let e = model.edges.get(eid)?;
                if e.start_vertex == cur {
                    Some((i, true, e.end_vertex))
                } else if e.end_vertex == cur {
                    Some((i, false, e.start_vertex))
                } else {
                    None
                }
            })?;
            out.push((remaining.remove(i), fwd));
            cur = next;
        }
        (cur == start).then_some(out)
    };

    let radial_unit = |p: Point3| {
        let w = p - c;
        (w - axis * w.dot(&axis)).normalize().ok()
    };
    let start_point = |(eid, fwd): (EdgeId, bool)| -> Option<Point3> {
        let e = model.edges.get(eid)?;
        let vid = if fwd { e.start_vertex } else { e.end_vertex };
        let p = model.vertices.get_position(vid)?;
        Some(Point3::new(p[0], p[1], p[2]))
    };
    // Orient a circle's loop so the band lies on its LEFT, the band leaving
    // the circle toward increasing tube angle when `increasing`.
    let orient = |lp: &[(EdgeId, bool)], increasing: bool| -> Option<Vec<(EdgeId, bool)>> {
        let pts: Vec<Point3> = lp
            .iter()
            .map(|&oe| start_point(oe))
            .collect::<Option<_>>()?;
        if pts.len() < 3 {
            return None;
        }
        let sense: f64 = (0..pts.len())
            .map(|k| {
                let a = pts[k] - c;
                let b = pts[(k + 1) % pts.len()] - c;
                let ra = a - axis * a.dot(&axis);
                let rb = b - axis * b.dot(&axis);
                ra.cross(&rb).dot(&axis)
            })
            .sum();
        let p = pts[0];
        let e = radial_unit(p)?;
        let w = p - c;
        let v = w
            .dot(&axis)
            .atan2((w - axis * w.dot(&axis)).magnitude() - big_r);
        let normal = (p - (c + e * big_r)).normalize().ok()? * osign;
        let along_v = e * (-v.sin()) + axis * v.cos();
        let into = if increasing { along_v } else { along_v * -1.0 };
        let need_ccw = normal.cross(&axis.cross(&e)).dot(&into) > 0.0;
        if (sense > 0.0) == need_ccw {
            Some(lp.to_vec())
        } else {
            Some(lp.iter().rev().map(|&(eid, f)| (eid, !f)).collect())
        }
    };

    let Some(mut circles) = by_curve
        .values()
        .map(|(v, eids)| chain(eids).map(|lp| (*v, lp)))
        .collect::<Option<Vec<(f64, Vec<(EdgeId, bool)>)>>>()
    else {
        decline("a cut circle's arcs do not chain into one closed loop");
        return None;
    };
    circles.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Two cuts on one latitude would make a zero-width band: not this path.
    for k in 0..circles.len() {
        let next = circles[(k + 1) % circles.len()].0;
        if (next - circles[k].0).rem_euclid(tau) < 1e-9 {
            return None;
        }
    }

    let e_ref = {
        let r = torus.ref_dir - axis * torus.ref_dir.dot(&axis);
        r.normalize().ok()?
    };
    let n = circles.len();
    let mut faces = Vec::with_capacity(n);
    for k in 0..n {
        let (v_start, ref start_loop) = circles[k];
        let (v_end, ref end_loop) = circles[(k + 1) % n];
        let span = (v_end - v_start).rem_euclid(tau);
        let v_mid = v_start + 0.5 * span;
        let interior = c + e_ref * (big_r + small_r * v_mid.cos()) + axis * (small_r * v_mid.sin());
        faces.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: orient(start_loop, true)?,
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(interior),
            inner_loops: vec![orient(end_loop, false)?],
        });
    }
    Some(faces)
}
