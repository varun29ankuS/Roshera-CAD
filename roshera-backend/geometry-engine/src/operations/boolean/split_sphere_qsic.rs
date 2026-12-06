use super::*;

/// QSIC analogue of [`split_sphere_face_by_circles`] — bool7 residual: an
/// untrimmed sphere cut by the closed cylinder×sphere QSIC loop(s) of a
/// GENERAL-POSITION bore. The circle splitter cannot see these (its
/// `by_curve` filter is Circle/Arc-only), and the generic DCEL cannot
/// partition a closed sphere (no outer boundary, seam-wrapping UV cycles) —
/// same degeneracy the circle splitter documents.
///
/// The partition is CLOSED FORM from the QSIC's own carrier geometry (the
/// curve carries the bore cylinder in its `b_*` fields):
///
///   * ONE loop (partial bite): the lens toward the bore — interior point at
///     the sphere point RADIALLY DEEPEST into the bore,
///     `C − (radial/d)·r_s`, whose axis distance `|d − r_s| < r_c` is
///     guaranteed by the bite regime — plus the complement as the SAME loop
///     REVERSED with the antipodal interior `C + (radial/d)·r_s` (axis
///     distance `d + r_s > r_c`). The #82 great-circle lesson applies
///     verbatim: a two-region sphere split must be two proper caps, never an
///     empty-outer + hole complement.
///   * TWO loops (full pierce): one cap per oval — interior points are the
///     two AXIS∩SPHERE points `O_b + (s_ax ± √(r_s²−d²))·b̂` (inside the
///     bore by construction), paired to the ovals by axial coordinate — plus
///     the two-hole BARREL (empty outer loop + both ovals as holes,
///     interior at the radially-farthest sphere point, axis distance
///     `d + r_s > r_c`).
///
/// Every Splitting edge must be a QSIC arc resolved on THIS sphere with ONE
/// consistent carrier; anything else → `None` (→ next handler / DCEL).
/// Mixed circle+QSIC cuts on one sphere face (a sphere biting a composite's
/// bore AND its planar walls at once) are not owned here — refused to the
/// generic path, documented residual.
pub(super) fn split_sphere_face_by_qsic_ovals(
    model: &BRepModel,
    surface_id: SurfaceId,
    face_id: FaceId,
    origin_solid: SolidId,
    graph: &IntersectionGraph,
    boundary_empty: bool,
) -> Option<Vec<SplitFace>> {
    use crate::primitives::qsic_curve::{QsicCurve, ResolvedQuadric};
    use crate::primitives::surface::Sphere;

    if !boundary_empty {
        return None;
    }
    let surface = model.surfaces.get(surface_id)?;
    let sphere = surface.as_any().downcast_ref::<Sphere>()?;
    let center = sphere.center;
    let radius = sphere.radius;
    let match_tol = crate::math::authority::TAU_COINCIDE;

    // EVERY Splitting edge must be a QSIC arc on THIS sphere, all sharing one
    // carrier bore. BTreeMap for determinism.
    let mut by_curve: std::collections::BTreeMap<CurveId, Vec<(EdgeId, VertexId, VertexId)>> =
        std::collections::BTreeMap::new();
    let mut carrier: Option<(Point3, Vector3, f64)> = None;
    for (&eid, ge) in graph.edges.iter() {
        if ge.edge_type != EdgeType::Splitting {
            continue;
        }
        let e = model.edges.get(eid)?;
        let curve = model.curves.get(e.curve_id)?;
        let Some(q) = curve.as_any().downcast_ref::<QsicCurve>() else {
            return None; // foreign cut — not this splitter's topology
        };
        let ResolvedQuadric::Sphere {
            center: qc,
            radius: qr,
        } = q.resolved
        else {
            return None; // a cyl-cyl quartic landing on a sphere face is foreign
        };
        if (qc - center).magnitude() > match_tol || (qr - radius).abs() > match_tol {
            return None;
        }
        match carrier {
            None => carrier = Some((q.b_origin, q.b_axis, q.b_radius)),
            Some((bo, ba, br)) => {
                // One bore per boolean pair: axes must be the same line and
                // the radii equal (both ovals come from the same producer).
                let same_dir = ba.cross(&q.b_axis).magnitude() <= 1.0e-9;
                let off = q.b_origin - bo;
                let on_line = (off - ba * off.dot(&ba)).magnitude() <= match_tol;
                if !same_dir || !on_line || (br - q.b_radius).abs() > match_tol {
                    return None;
                }
            }
        }
        by_curve
            .entry(e.curve_id)
            .or_default()
            .push((eid, e.start_vertex, e.end_vertex));
    }
    if by_curve.is_empty() || by_curve.len() > 2 {
        return None;
    }
    let (b_origin, b_axis, b_radius) = carrier?;

    // Deterministic single-closed-loop orderer (identical rule to the
    // cylinder quartic splitters: sort by EdgeId, walk shared endpoints).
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

    // Sphere centre in the bore's axial/radial frame.
    let rel = center - b_origin;
    let s_ax = rel.dot(&b_axis);
    let radial = rel - b_axis * s_ax;
    let d = radial.magnitude();

    let mut loops: Vec<(f64, Vec<(EdgeId, bool)>)> = Vec::new(); // (mean axial, loop)
    for (_cid, group) in by_curve {
        let lp = order_loop(group)?;
        // Mean axial coordinate of the loop's edge endpoints (for cap pairing).
        let mut acc = 0.0_f64;
        let mut cnt = 0.0_f64;
        for &(eid, _) in &lp {
            let e = model.edges.get(eid)?;
            for vid in [e.start_vertex, e.end_vertex] {
                let p = model.vertices.get_position(vid)?;
                acc += (Point3::new(p[0], p[1], p[2]) - b_origin).dot(&b_axis);
                cnt += 1.0;
            }
        }
        loops.push((acc / cnt.max(1.0), lp));
    }

    if pipeline_trace_enabled() {
        eprintln!(
            "[bool]   sphere qsic split: face={face_id:?} loops={} d={d:.4} rc={b_radius}",
            loops.len()
        );
    }

    if loops.len() == 1 {
        // PARTIAL BITE: lens + reversed-complement (#82 two-proper-caps rule).
        if d <= 1.0e-12 {
            return None; // bite loops are never coaxial — foreign geometry
        }
        let dir = radial * (1.0 / d);
        let lens_interior = center - dir * radius; // axis distance |d − r_s| < r_c
        let complement_interior = center + dir * radius; // axis distance d + r_s > r_c
        let (_, lp) = loops.remove(0);
        let reversed: Vec<(EdgeId, bool)> = lp.iter().rev().map(|&(e, f)| (e, !f)).collect();
        return Some(vec![
            SplitFace {
                was_split: true,
                original_face: face_id,
                surface: surface_id,
                boundary_edges: lp,
                classification: FaceClassification::OnBoundary,
                from_solid: origin_solid,
                interior_point: Some(lens_interior),
                inner_loops: Vec::new(),
            },
            SplitFace {
                was_split: true,
                original_face: face_id,
                surface: surface_id,
                boundary_edges: reversed,
                classification: FaceClassification::OnBoundary,
                from_solid: origin_solid,
                interior_point: Some(complement_interior),
                inner_loops: Vec::new(),
            },
        ]);
    }

    // FULL PIERCE: two caps + the barrel. The axis pierces the sphere
    // (d < r_s strictly — the pierce regime has r_s > r_c + d).
    let root_sq = radius * radius - d * d;
    if root_sq <= 0.0 {
        return None;
    }
    let root = root_sq.sqrt();
    // Pair each loop (by mean axial) with its axis∩sphere cap point.
    loops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let cap_pts = [
        b_origin + b_axis * (s_ax - root),
        b_origin + b_axis * (s_ax + root),
    ];
    let mut out = Vec::with_capacity(3);
    let mut oval_loops = Vec::with_capacity(2);
    for (i, (_, lp)) in loops.into_iter().enumerate() {
        out.push(SplitFace {
            was_split: true,
            original_face: face_id,
            surface: surface_id,
            boundary_edges: lp.clone(),
            classification: FaceClassification::OnBoundary,
            from_solid: origin_solid,
            interior_point: Some(cap_pts[i]),
            inner_loops: Vec::new(),
        });
        oval_loops.push(lp);
    }
    // Barrel interior: radially farthest from the bore (axis distance d+r_s);
    // for a near-coaxial pierce (d → 0) any direction ⟂ the axis works.
    let barrel_dir = if d > 1.0e-9 {
        radial * (1.0 / d)
    } else {
        let seed = if b_axis.x.abs() < 0.9 {
            Vector3::new(1.0, 0.0, 0.0)
        } else {
            Vector3::new(0.0, 1.0, 0.0)
        };
        b_axis.cross(&seed).normalize().ok()?
    };
    // The barrel is genuinely an ANNULUS (sphere minus two disks): give it
    // the lower oval as a REAL outer boundary and the upper as its one ring
    // — never an empty outer + two holes. Structural reasons, both measured:
    // the Euler–Poincaré validator counts an outer-less face as a
    // disk-with-rings (χ = 1−R = −1, odd → "invalid characteristic" on the
    // genus-1 drilled ball), and the #82 hemisphere lesson forbids
    // empty-outer sphere complements outright. Reversed so the annulus
    // material lies on the loop's LEFT (mirror of the lens/complement pair).
    let upper = oval_loops.pop()?;
    let lower = oval_loops.pop()?;
    let lower_rev: Vec<(EdgeId, bool)> = lower.iter().rev().map(|&(e, f)| (e, !f)).collect();
    out.push(SplitFace {
        was_split: true,
        original_face: face_id,
        surface: surface_id,
        boundary_edges: lower_rev,
        classification: FaceClassification::OnBoundary,
        from_solid: origin_solid,
        interior_point: Some(center + barrel_dir * radius),
        inner_loops: vec![upper],
    });
    Some(out)
}
