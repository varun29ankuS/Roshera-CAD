use super::*;

/// Trim a plane-plane `SurfaceIntersectionCurve` to the overlap of both
/// faces' trim regions. Returns `Ok(Some(trimmed))` when the line lies in
/// both faces, `Ok(None)` when it misses either face (drop the pair), or
/// the original unchanged when clipping is not applicable (non-planar
/// face or non-line boundary).
pub(super) fn clip_surface_intersection_curve_to_faces(
    curve: SurfaceIntersectionCurve,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    use crate::primitives::curve::{Circle, Line};

    // Circle cutting curves arise from perpendicular plane-cylinder and
    // plane-sphere intersections. They lie in one of the two faces'
    // planes by construction, so we trim them analytically before
    // handing them to the DCEL face-splitting code.
    if let Some(circle_ref) = curve.curve.as_any().downcast_ref::<Circle>() {
        let circle = circle_ref.clone();
        return Ok(
            apply_circle_clip_to_faces(curve, &circle, face_a, face_b, model, tolerance)?
                .into_iter()
                .collect(),
        );
    }

    // Clipping only applies to straight cutting lines (the plane-plane
    // pathway produces these). Ellipse / NURBS / marching cutting curves
    // pass through unchanged; downstream DCEL-based splitting handles
    // them via the existing arrangement code.
    let line = match curve.curve.as_any().downcast_ref::<Line>() {
        Some(l) => l.clone(),
        None => {
            // GENERAL-CURVE membership clip (task #17): a marching-squares
            // intersection curve between a BOUNDED planar face (e.g. a box
            // side wall) and a NON-ANALYTIC surface (a NURBS lateral) is
            // computed from the planar face's UNBOUNDED carrier plane, so the
            // raw curve runs the full extent of the freeform surface — far
            // beyond the small finite box face. The Line/Circle arms clip
            // analytically; the general arm previously passed the whole curve
            // through, which imprinted a cut spanning the entire barrel
            // (the W01 cut ran z=0..6 instead of the pocket's z=2..4) and
            // shredded the freeform face into self-touching fragments.
            //
            // Trim the general curve to the maximal contiguous parameter
            // sub-interval whose 3D points lie inside BOTH faces. Gated to a
            // (planar × non-analytic) pair so analytic booleans — whose cut
            // curves are exact Lines/Circles handled above — never reach
            // this path.
            return clip_general_curve_by_face_membership(curve, face_a, face_b, model, tolerance);
        }
    };

    let clip_a = clip_line_to_planar_face(&line, face_a, model, tolerance)?;
    let clip_b = clip_line_to_planar_face(&line, face_b, model, tolerance)?;

    // Combine clip outcomes.
    let (t_a_lo, t_a_hi) = match clip_a {
        ClipOutcome::Trimmed(lo, hi) => (lo, hi),
        ClipOutcome::Misses => return Ok(Vec::new()),
        ClipOutcome::NotApplicable => (0.0, 1.0),
    };
    let (t_b_lo, t_b_hi) = match clip_b {
        ClipOutcome::Trimmed(lo, hi) => (lo, hi),
        ClipOutcome::Misses => return Ok(Vec::new()),
        ClipOutcome::NotApplicable => (0.0, 1.0),
    };

    // If both faces are NotApplicable, return the curve unchanged.
    if matches!(clip_a, ClipOutcome::NotApplicable) && matches!(clip_b, ClipOutcome::NotApplicable)
    {
        return Ok(vec![curve]);
    }

    let t_min_core = t_a_lo.max(t_b_lo);
    let t_max_core = t_a_hi.min(t_b_hi);
    // Use a tiny relative epsilon to reject zero-width intervals produced
    // by lines that only graze one face.
    if t_max_core - t_min_core <= tolerance.distance() / line.length().max(1.0) {
        return Ok(Vec::new());
    }

    // Use the tight interior interval. Endpoints falling on shared
    // face-boundary vertices are handled downstream by
    // `model.vertices.add_or_find(..., tolerance)` which merges them into
    // shared vertices; `compute_edge_intersections` then skips same-vertex
    // pairs correctly.
    let t_min = t_min_core.max(0.0);
    let t_max = t_max_core.min(1.0);

    // Build the trimmed line. Since `Line::evaluate(t)` maps t ∈ [0,1]
    // linearly from `start` to `end`, `point_at(t) = start + t * (end - start)`.
    let new_start = line.start + (line.end - line.start) * t_min;
    let new_end = line.start + (line.end - line.start) * t_max;
    let trimmed_line = Line::new(new_start, new_end);

    // Rewrap parametric curves. For plane-plane the on-surface uv maps
    // linearly along the 3D line, so the endpoint uv samples fully
    // characterize the trimmed segment.
    let (ua0, va0) = (
        (curve.on_surface_a.u_of_t)(t_min),
        (curve.on_surface_a.v_of_t)(t_min),
    );
    let (ua1, va1) = (
        (curve.on_surface_a.u_of_t)(t_max),
        (curve.on_surface_a.v_of_t)(t_max),
    );
    let (ub0, vb0) = (
        (curve.on_surface_b.u_of_t)(t_min),
        (curve.on_surface_b.v_of_t)(t_min),
    );
    let (ub1, vb1) = (
        (curve.on_surface_b.u_of_t)(t_max),
        (curve.on_surface_b.v_of_t)(t_max),
    );

    let on_surface_a = create_parametric_curve(&[(ua0, va0), (ua1, va1)]);
    let on_surface_b = create_parametric_curve(&[(ub0, vb0), (ub1, vb1)]);

    Ok(vec![SurfaceIntersectionCurve {
        curve: Box::new(trimmed_line),
        on_surface_a,
        on_surface_b,
        crossings: Vec::new(),
    }])
}

/// Trim a GENERAL (non-Line, non-Circle) surface-surface intersection curve to
/// the maximal contiguous parameter sub-interval whose 3D points lie inside
/// BOTH operand faces.
///
/// The marching-squares SSI used for plane × NURBS computes the intersection
/// against the planar face's UNBOUNDED carrier plane, so the raw curve extends
/// across the whole freeform surface rather than the small finite planar face.
/// Without this trim the cut imprints far beyond the actual feature and shreds
/// the freeform face into self-touching fragments that the tessellator rejects
/// (task #17: the W01 +Y pocket's side cuts ran the full barrel height).
///
/// Gated to a (planar × non-analytic) pair: for two analytic surfaces the cut
/// is an exact Line/Circle handled by the analytic clip arms above, and for
/// two non-analytic surfaces neither face gives a reliable planar membership
/// test — both cases pass through unchanged, leaving the analytic boolean core
/// untouched. Returns `Ok(None)` when no sub-interval lies inside both faces
/// (the curve misses the bounded feature entirely).
fn clip_general_curve_by_face_membership(
    curve: SurfaceIntersectionCurve,
    face_a: FaceId,
    face_b: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Vec<SurfaceIntersectionCurve>> {
    // Gate: exactly the planar × non-analytic configuration. The PLANAR face
    // is the bounded one we trim to; the freeform face is the (large)
    // unbounded surface whose carrier produced the over-long curve.
    let a_planar = face_is_planar(model, face_a);
    let b_planar = face_is_planar(model, face_b);
    let a_freeform = face_is_nonanalytic(model, face_a);
    let b_freeform = face_is_nonanalytic(model, face_b);
    let bounded_face = if a_planar && b_freeform {
        face_a
    } else if b_planar && a_freeform {
        face_b
    } else {
        return Ok(vec![curve]);
    };

    // Sample the curve over t ∈ [0, 1] and test membership against the BOUNDED
    // planar face only. The curve already lies on BOTH surfaces by
    // construction (it is their intersection), so the only finite trimming
    // constraint is the planar face's loop — the freeform face's own UV
    // membership test (`closest_point` on a NURBS) is too unreliable to gate
    // on and is the surface we are trimming the curve TO the planar feature
    // ACROSS. 96 samples resolve the feature comfortably; the cost is
    // negligible against the marching SSI that produced the curve.
    const SAMPLES: usize = 96;
    let mut inside: Vec<bool> = Vec::with_capacity(SAMPLES + 1);
    let mut ts: Vec<f64> = Vec::with_capacity(SAMPLES + 1);
    for i in 0..=SAMPLES {
        let t = i as f64 / SAMPLES as f64;
        ts.push(t);
        let p = match curve.curve.evaluate(t) {
            Ok(cp) => cp.position,
            Err(_) => {
                inside.push(false);
                continue;
            }
        };
        inside.push(is_point_in_face(model, bounded_face, &p, tolerance).unwrap_or(false));
    }

    // Collect EVERY maximal contiguous run of `inside == true` as a (lo, hi)
    // sample-index pair. A single plane × periodic-NURBS cut can land inside the
    // bounded planar feature on MORE THAN ONE disjoint arc — the canonical case
    // is a THROUGH-SLOT (a box crossing both barrel walls): the z=const cap ring
    // dips into the slot box at BOTH the +Y and −Y openings, so the ring's
    // membership trace has two interior runs on opposite sides. The previous
    // "longest run only" logic kept one and dropped the other, so the freeform
    // barrel received only ONE opening's cap rim and the second opening never
    // closed (w03's non-manifold leak). Emit one trimmed cut per run.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    {
        let mut run_lo = 0usize;
        let mut in_run = false;
        for i in 0..inside.len() {
            if inside[i] {
                if !in_run {
                    in_run = true;
                    run_lo = i;
                }
            } else if in_run {
                runs.push((run_lo, i - 1));
                in_run = false;
            }
        }
        if in_run {
            runs.push((run_lo, inside.len() - 1));
        }
    }

    // No interior samples → the curve misses the bounded feature.
    if runs.is_empty() {
        return Ok(Vec::new());
    }

    let last = inside.len() - 1;

    // SEAM-WRAP merge (task #17 watertight). A plane × periodic-NURBS cut (a cap
    // ring meeting a lofted barrel) is traced by the marching-squares SSI as a
    // single chain running the u-domain from one seam edge (u_min) to the other
    // (u_max). Both seam endpoints are the SAME 3D point, so the chain is
    // GEOMETRICALLY CLOSED though parametrised open. When the bounded feature
    // straddles that seam (a pocket ON the +X seam), the interior span is split
    // by the chain's t=0/t=1 break into a HEAD run and a TAIL run that are really
    // one arc across the seam. Merge them into a single wrapped cut so the pocket
    // rim closes on both sides of the seam.
    let curve_is_closed = {
        let s = curve.curve.evaluate(0.0).ok().map(|cp| cp.position);
        let e = curve.curve.evaluate(1.0).ok().map(|cp| cp.position);
        match (s, e) {
            (Some(s), Some(e)) => {
                let d = e - s;
                d.dot(&d) <= tolerance.distance() * tolerance.distance()
            }
            _ => false,
        }
    };
    let mut wrapped: Option<(usize, usize)> = None; // (tail_lo, head_hi)
    if curve_is_closed && runs.len() >= 2 {
        let head_is_prefix = runs.first().map(|&(lo, _)| lo == 0).unwrap_or(false);
        let tail_is_suffix = runs.last().map(|&(_, hi)| hi == last).unwrap_or(false);
        if head_is_prefix && tail_is_suffix {
            let (_, head_hi) = runs.remove(0);
            let (tail_lo, _) = runs.pop().unwrap_or((last, last));
            wrapped = Some((tail_lo, head_hi));
        }
    }

    let step = 1.0 / SAMPLES as f64;
    // Bisection on the membership predicate of the bounded face: find the
    // boundary crossing between an interior `t` and an adjacent exterior `t`, so
    // the trimmed cut TERMINATES exactly on the planar feature's boundary edge.
    let bisect = |t_inside: f64, t_outside: f64| -> f64 {
        let mut lo = t_inside;
        let mut hi = t_outside;
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let on = match curve.curve.evaluate(mid) {
                Ok(cp) => {
                    is_point_in_face(model, bounded_face, &cp.position, tolerance).unwrap_or(false)
                }
                Err(_) => false,
            };
            if on {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };

    let mut out: Vec<SurfaceIntersectionCurve> = Vec::new();

    // The seam-wrapped span (if any) is emitted as one curve via the wrap helper.
    if let Some((tail_lo, head_hi)) = wrapped {
        if let Some(c) = clip_wrapped_general_curve(
            &curve,
            bounded_face,
            tail_lo,
            head_hi,
            &ts,
            model,
            tolerance,
        )? {
            out.push(c);
        }
    }

    // Each remaining (non-wrapped) run becomes one trimmed cut.
    for (lo, hi) in runs {
        // Whole curve inside on this run AND the run is the entire curve → keep
        // it verbatim (no clip needed). Only valid when there is a single run.
        let t_lo = if lo == 0 {
            0.0
        } else {
            bisect(ts[lo], ts[lo - 1]).clamp(0.0, 1.0)
        };
        let t_hi = if hi == last {
            1.0
        } else {
            bisect(ts[hi], ts[hi + 1]).clamp(0.0, 1.0)
        };
        if t_hi - t_lo <= step * 0.5 {
            // Degenerate sliver — skip rather than imprint a near-zero cut.
            continue;
        }
        let trimmed = if t_lo <= 0.0 && t_hi >= 1.0 {
            // Verbatim: cannot meaningfully sub-divide the full span.
            match curve.curve.subcurve(0.0, 1.0) {
                Ok(c) => c,
                Err(_) => continue,
            }
        } else {
            match curve.curve.subcurve(t_lo, t_hi) {
                Ok(c) => c,
                Err(_) => continue,
            }
        };
        let (ua0, va0) = (
            (curve.on_surface_a.u_of_t)(t_lo),
            (curve.on_surface_a.v_of_t)(t_lo),
        );
        let (ua1, va1) = (
            (curve.on_surface_a.u_of_t)(t_hi),
            (curve.on_surface_a.v_of_t)(t_hi),
        );
        let (ub0, vb0) = (
            (curve.on_surface_b.u_of_t)(t_lo),
            (curve.on_surface_b.v_of_t)(t_lo),
        );
        let (ub1, vb1) = (
            (curve.on_surface_b.u_of_t)(t_hi),
            (curve.on_surface_b.v_of_t)(t_hi),
        );
        out.push(SurfaceIntersectionCurve {
            curve: trimmed,
            on_surface_a: create_parametric_curve(&[(ua0, va0), (ua1, va1)]),
            on_surface_b: create_parametric_curve(&[(ub0, vb0), (ub1, vb1)]),
            crossings: Vec::new(),
        });
    }

    Ok(out)
}

/// Build the seam-crossing cut curve for a geometrically-closed SSI chain whose
/// interior span wraps the parametric seam (task #17 watertight).
///
/// `tail_lo` is the first sample index of the tail run (…→t=1), `head_hi` the
/// last sample index of the head run (t=0→…). The interior span is
/// `t ∈ [t_lo, 1] ∪ [0, t_hi]` where the exact entry/exit are bisected against
/// the bounded face's membership predicate (the same refinement the non-wrapped
/// path uses, so the cut terminates ON the planar feature's boundary). The
/// wrapped span is then re-sampled into a single ordered point list and refitted
/// — concatenating across the seam yields a continuous arc whose two endpoints
/// land on the box wall edges, closing the freeform pocket loop on both sides of
/// the seam.
#[allow(clippy::too_many_arguments)]
fn clip_wrapped_general_curve(
    curve: &SurfaceIntersectionCurve,
    bounded_face: FaceId,
    tail_lo: usize,
    head_hi: usize,
    ts: &[f64],
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<Option<SurfaceIntersectionCurve>> {
    // Bisection on the bounded face's membership predicate, identical to the
    // non-wrapped path: find the boundary crossing between an interior `t` and
    // an adjacent exterior `t`.
    let bisect = |t_inside: f64, t_outside: f64| -> f64 {
        let mut lo = t_inside;
        let mut hi = t_outside;
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let on = match curve.curve.evaluate(mid) {
                Ok(cp) => {
                    is_point_in_face(model, bounded_face, &cp.position, tolerance).unwrap_or(false)
                }
                Err(_) => false,
            };
            if on {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };

    // Tail run enters the feature between sample tail_lo-1 (exterior) and tail_lo
    // (interior); the wrapped span starts there. Head run exits between head_hi
    // (interior) and head_hi+1 (exterior); the wrapped span ends there.
    let t_lo = bisect(ts[tail_lo], ts[tail_lo - 1]).clamp(0.0, 1.0);
    let t_hi = bisect(ts[head_hi], ts[head_hi + 1]).clamp(0.0, 1.0);

    // Re-sample the wrapped interior span [t_lo, 1] ∪ [0, t_hi] into an ordered
    // 3D point list. The seam point (t=1 ≡ t=0) appears once, so the head and
    // tail join continuously. Resolution matches the source sampling density.
    const WRAP_SAMPLES: usize = 48;
    let mut pts: Vec<IntersectionPoint> = Vec::new();
    let mut push_t = |t: f64, pts: &mut Vec<IntersectionPoint>| {
        if let Ok(cp) = curve.curve.evaluate(t) {
            let pa = (
                (curve.on_surface_a.u_of_t)(t),
                (curve.on_surface_a.v_of_t)(t),
            );
            let pb = (
                (curve.on_surface_b.u_of_t)(t),
                (curve.on_surface_b.v_of_t)(t),
            );
            pts.push(IntersectionPoint {
                position: cp.position,
                params_a: pa,
                params_b: pb,
            });
        }
    };
    // Tail span [t_lo, 1).
    let tail_span = 1.0 - t_lo;
    if tail_span > 0.0 {
        let steps = (WRAP_SAMPLES as f64 * tail_span).ceil().max(1.0) as usize;
        for k in 0..steps {
            let t = t_lo + tail_span * (k as f64 / steps as f64);
            push_t(t, &mut pts);
        }
    }
    // Head span [0, t_hi], starting at the seam (t=0 ≡ t=1) so it joins the tail.
    let head_steps = (WRAP_SAMPLES as f64 * t_hi).ceil().max(1.0) as usize;
    for k in 0..=head_steps {
        let t = t_hi * (k as f64 / head_steps as f64);
        push_t(t, &mut pts);
    }

    // De-duplicate consecutive coincident points (the seam join) so the fit
    // never sees a zero-length segment.
    let dedup_tol_sq = (tolerance.distance() * tolerance.distance()).max(1e-18);
    pts.dedup_by(|a, b| {
        let d = a.position - b.position;
        d.dot(&d) <= dedup_tol_sq
    });

    if pts.len() < 2 {
        return Ok(None);
    }

    // Endpoint params for the rebuilt parametric maps.
    let (ua0, va0) = (pts[0].params_a.0, pts[0].params_a.1);
    let (ua1, va1) = (pts[pts.len() - 1].params_a.0, pts[pts.len() - 1].params_a.1);
    let (ub0, vb0) = (pts[0].params_b.0, pts[0].params_b.1);
    let (ub1, vb1) = (pts[pts.len() - 1].params_b.0, pts[pts.len() - 1].params_b.1);

    let fitted = fit_curve_to_points(&pts, tolerance)?;

    Ok(Some(SurfaceIntersectionCurve {
        curve: fitted,
        on_surface_a: create_parametric_curve(&[(ua0, va0), (ua1, va1)]),
        on_surface_b: create_parametric_curve(&[(ub0, vb0), (ub1, vb1)]),
        crossings: Vec::new(),
    }))
}

/// True when the face's surface is a NON-ANALYTIC primitive (NURBS / B-spline /
/// ruled / surface-of-revolution / offset) — the freeform side of a general
/// intersection.
pub(super) fn face_is_nonanalytic(model: &BRepModel, face_id: FaceId) -> bool {
    model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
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
}

/// True when the face's surface reports `SurfaceType::Plane`.
fn face_is_planar(model: &BRepModel, face_id: FaceId) -> bool {
    model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .map(|s| matches!(s.surface_type(), SurfaceType::Plane))
        .unwrap_or(false)
}
