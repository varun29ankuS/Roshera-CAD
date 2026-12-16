use super::*;

/// Compute a corrected interior point for each extracted DCEL cycle in the
/// rare case where one cycle lies fully inside another on the same face.
///
/// # Why this exists
///
/// `extract_regions` walks each CCW boundary cycle independently. When a
/// face has an outer boundary AND a disjoint inner cutting polygon (the
/// "face-with-hole" situation that arises when box B's face passes
/// through box A such that all four of A's intersecting planes cut B's
/// face without touching B's outer edges), two separate cycles are
/// emitted. `SplitFace` carries a flat `boundary_edges`, so the outer
/// cycle becomes a SplitFace whose naive centroid lands inside the inner
/// hole. Ray-cast classification of that point then picks the wrong
/// Inside/Outside verdict, and the outer face leaks into the result with
/// the wrong selection — inflating the boolean bbox.
///
/// The corrected point is picked in the surface's tangent plane:
///
///   * Build an orthonormal `(e1, e2)` basis at the face's anchor (the
///     surface point closest to the centroid of all loop vertices).
///   * Project each loop to 2D.
///   * For each loop with siblings whose centroid lies inside it, walk
///     the outer cycle's edges; for each, take the midpoint and nudge
///     progressively toward the outer centroid. The first candidate that
///     is inside the outer cycle AND outside every sibling cycle wins.
///   * Back-project to 3D via `origin + u·e1 + v·e2`.
///
/// When no correction is needed (simply-connected cycle) or the surface
/// evaluation fails, the slot is left `None` so callers fall back to the
/// default boundary-midpoint centroid.
pub(super) fn compute_split_face_interior_points(
    loops: &[Vec<(EdgeId, bool)>],
    model: &BRepModel,
    surface_id: SurfaceId,
) -> Vec<Option<Point3>> {
    let mut result: Vec<Option<Point3>> = vec![None; loops.len()];
    if loops.len() < 2 {
        return result;
    }

    let surface = match model.surfaces.get(surface_id) {
        Some(s) => s,
        None => return result,
    };

    // Build a densified 3D containment polygon per cycle, then project to a
    // tangent plane. If any cycle is malformed we abandon the whole correction
    // pass — falling back to the boundary-midpoint centroid is always safe.
    let mut loop_vertices_3d: Vec<Vec<Point3>> = Vec::with_capacity(loops.len());
    for cycle in loops {
        // Densify: sample every edge's CURVE in walk order, not just its shared
        // endpoints. A cut circle bounding a near-tangent disk is split into only
        // a few arcs, so its endpoint polygon is a coarse inscribed triangle —
        // point-in-polygon containment then mis-reports the circle-minus-triangle
        // gap as "outside the hole", so the annular face's interior point is
        // placed inside its own hole and the face mis-classifies (the near-tangent
        // box∩sphere #86 failure). Sampling each arc approximates the true curve,
        // making containment geometrically faithful. Straight edges sample to
        // collinear points (harmless).
        let verts = densified_cycle_polygon_3d(cycle, model);
        if verts.len() < 3 {
            return result;
        }
        loop_vertices_3d.push(verts);
    }

    // Anchor for the tangent-frame projection.
    let (mut ax, mut ay, mut az) = (0.0f64, 0.0f64, 0.0f64);
    let mut n_total = 0usize;
    for verts in &loop_vertices_3d {
        for v in verts {
            ax += v.x;
            ay += v.y;
            az += v.z;
            n_total += 1;
        }
    }
    if n_total == 0 {
        return result;
    }
    let anchor = Point3::new(
        ax / n_total as f64,
        ay / n_total as f64,
        az / n_total as f64,
    );

    let tol = Tolerance::default();
    let (u0, v0) = match surface.closest_point(&anchor, tol) {
        Ok(uv) => uv,
        Err(_) => return result,
    };
    let sp = match surface.evaluate_full(u0, v0) {
        Ok(s) => s,
        Err(_) => return result,
    };
    let origin = sp.position;
    let e1 = match sp.du.normalize() {
        Ok(v) => v,
        Err(_) => return result,
    };
    let dv_perp = sp.dv - e1 * sp.dv.dot(&e1);
    let e2 = match dv_perp.normalize() {
        Ok(v) => v,
        Err(_) => return result,
    };

    // Project 3D → 2D into the tangent frame.
    let project = |p: &Point3| -> (f64, f64) {
        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
        (d.dot(&e1), d.dot(&e2))
    };

    let loop_vertices_2d: Vec<Vec<(f64, f64)>> = loop_vertices_3d
        .iter()
        .map(|verts| verts.iter().map(project).collect())
        .collect();

    // 2D centroid per loop.
    let loop_centroids_2d: Vec<(f64, f64)> = loop_vertices_2d
        .iter()
        .map(|poly| {
            let (sx, sy) = poly
                .iter()
                .fold((0.0, 0.0), |(cx, cy), &(x, y)| (cx + x, cy + y));
            let n = poly.len() as f64;
            (sx / n, sy / n)
        })
        .collect();

    // Per-loop EdgeId set, for the adjacency test below.
    let loop_edge_sets: Vec<HashSet<EdgeId>> = loops
        .iter()
        .map(|cycle| cycle.iter().map(|&(eid, _)| eid).collect())
        .collect();

    // Sibling-containment graph: children[i] = indices of loops whose 2D
    // centroid lies inside loop i's 2D polygon.
    //
    // ADJACENCY GUARD: a true hole (inner loop) shares NO edge with its
    // container — the two boundaries are disjoint. Two ADJACENT arrangement
    // cells, by contrast, share the edge they straddle. So a sibling that
    // shares an edge with loop i can only be a NEIGHBOUR, never a hole, and
    // must be excluded from `children` even if its centroid projects inside
    // loop i's polygon. Without this, a cell bounded by a curved cut that bulges
    // across the nominal split line (the lofted-barrel slot floor: the
    // slot-mouth SSI dips ~0.2 mm past the adjacent cap-band cut) reports its
    // edge-sharing neighbour as a phantom hole, the override then routes the
    // interior sample around that phantom hole to a cell-edge point on the
    // barrel surface, and the floor mis-classifies and drops (the w05
    // full-height-slot leak). The guard cannot mask a real hole: a real hole
    // never shares an edge with its face.
    let n = loops.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        for j in 0..n {
            if i == j {
                continue;
            }
            if loop_edge_sets[i]
                .iter()
                .any(|e| loop_edge_sets[j].contains(e))
            {
                continue;
            }
            let (cx, cy) = loop_centroids_2d[j];
            if point_in_polygon_2d(cx, cy, &loop_vertices_2d[i]) {
                children[i].push(j);
            }
        }
    }

    // For each loop with children, find a point inside the loop but
    // outside every child polygon. Small-first so the chosen point sits as close
    // to the OUTER boundary as a valid annulus point can — i.e. as far from the
    // hole as possible, giving the downstream classify maximal clearance from the
    // cut curve. The leading sub-0.01 steps reach a THIN near-tangent annulus
    // (e.g. a cut circle 0.03 inside the host edge) that 0.05 would overshoot
    // straight into the hole.
    let nudge_fractions = [0.002f64, 0.008, 0.02, 0.05, 0.1, 0.2, 0.35, 0.5];
    for i in 0..n {
        let poly_i = &loop_vertices_2d[i];
        let (cx, cy) = loop_centroids_2d[i];

        // Correct the interior point when the naive boundary centroid is a bad
        // classify sample. Two cases:
        //   * the loop encloses a sibling hole (children) — annular face; the
        //     centroid can land inside the hole;
        //   * the loop is NON-CONVEX and its own centroid falls OUTSIDE it (a
        //     concave "notch"). This is the rotated-box intersection bug (#34):
        //     cutting a wedge out of a cap leaves a notched remainder whose
        //     boundary centroid lands in the notch — which sits inside the
        //     OTHER solid — so the straddling fragment classified OnBoundary and
        //     was wrongly kept, over-including the part outside the other solid.
        // A convex loop with an interior centroid needs no correction.
        let centroid_inside = point_in_polygon_2d(cx, cy, poly_i);
        if children[i].is_empty() && centroid_inside {
            continue;
        }
        let n_edges = poly_i.len();
        let mut found: Option<(f64, f64)> = None;
        'outer: for &f_nudge in &nudge_fractions {
            for k in 0..n_edges {
                let (x1, y1) = poly_i[k];
                let (x2, y2) = poly_i[(k + 1) % n_edges];
                let mx = (x1 + x2) * 0.5;
                let my = (y1 + y2) * 0.5;
                let tx = mx + (cx - mx) * f_nudge;
                let ty = my + (cy - my) * f_nudge;
                if !point_in_polygon_2d(tx, ty, poly_i) {
                    continue;
                }
                let mut in_child = false;
                for &cj in &children[i] {
                    if point_in_polygon_2d(tx, ty, &loop_vertices_2d[cj]) {
                        in_child = true;
                        break;
                    }
                }
                if !in_child {
                    found = Some((tx, ty));
                    break 'outer;
                }
            }
        }
        if let Some((u, v)) = found {
            let p = Vector3::new(origin.x, origin.y, origin.z) + e1 * u + e2 * v;
            let candidate = Point3::new(p.x, p.y, p.z);
            // ON-SURFACE GUARD — CONE-EXEMPT. The round-trip check
            // (closest_point → point_at → distance) protects against the
            // FOLDED-FLATTENING failure: a loop wrapping a lateral surface
            // folds its flattened polygon back over itself, the nudged point
            // can land on the far fold, and the back-projected candidate sits
            // OFF the surface → wrong-material classification. This fold
            // happens on ANY wrapping lateral — freeform barrels (the w03
            // through-slot case) AND analytic cylinders (the box∪cyl
            // conquered-band regression: r=0.5 lateral loop folds exactly
            // like the freeform barrel, the unchecked candidate classified
            // wrong, and the union produced NO result solid). So the guard
            // must stay ON for every wrapping surface, analytic or freeform;
            // their `closest_point` is closed-form and reliable, so the
            // round-trip never false-rejects there.
            //
            // The ONLY exemption is the CONE: its `closest_point` is an
            // AXIAL projection whose error is amplified by ~1/cos(half-angle)
            // and is ill-conditioned at the apex, so the round-trip FALSE-
            // REJECTS genuinely on-surface points (the cone_corner_gate
            // regression, 6c51a1a — intersection retained ~8× extra cone-
            // wall fragments). The cone's tangent-plane candidates are
            // accepted unconditionally — NOTE this means a hypothetical
            // folded cone-lateral loop would have its candidate USED, not
            // fall back to the boundary centroid (accept=true bypasses the
            // fallback); that exposure equals the pre-6c51a1a baseline and
            // has no known repro. Planar faces never reach this block (the
            // is_planar short-circuit above returns earlier).
            let guard_unreliable = matches!(surface.surface_type(), SurfaceType::Cone);
            let accept = if guard_unreliable {
                true
            } else {
                match surface.closest_point(&candidate, tol) {
                    Ok((cu, cv)) => match surface.point_at(cu, cv) {
                        Ok(foot) => (foot - candidate).magnitude() <= tol.distance().max(1.0e-6),
                        Err(_) => false,
                    },
                    Err(_) => false,
                }
            };
            if accept {
                result[i] = Some(candidate);
            }
        }
    }

    result
}

/// A densified containment polygon for a DCEL cycle: each edge's carrier curve
/// is sampled at several interior parameters in walk order (not just the shared
/// endpoints), so a curved boundary — a cut circle split into a handful of arcs —
/// is approximated closely enough that point-in-polygon containment is
/// geometrically faithful rather than reducing the curve to its inscribed
/// chord polygon. Straight edges sample to collinear points (harmless). Returns
/// empty if any edge or curve is missing, so the caller falls back safely.
fn densified_cycle_polygon_3d(cycle: &[(EdgeId, bool)], model: &BRepModel) -> Vec<Point3> {
    const SAMPLES_PER_EDGE: usize = 8;
    let mut pts = Vec::with_capacity(cycle.len() * SAMPLES_PER_EDGE);
    for &(eid, fwd) in cycle {
        let Some(edge) = model.edges.get(eid) else {
            return Vec::new();
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            return Vec::new();
        };
        let (s, e) = (edge.param_range.start, edge.param_range.end);
        // Sample [0, SAMPLES) in walk direction; the trailing endpoint is the
        // next edge's leading sample, so omit it to avoid duplicate vertices.
        for k in 0..SAMPLES_PER_EDGE {
            let frac = k as f64 / SAMPLES_PER_EDGE as f64;
            let t = if fwd {
                s + (e - s) * frac
            } else {
                e + (s - e) * frac
            };
            match curve.point_at(t) {
                Ok(p) => pts.push(p),
                Err(_) => return Vec::new(),
            }
        }
    }
    pts
}

/// Walk a cycle of EdgeIds in walk order and return the shared vertex
/// position between each consecutive edge pair. Returns an empty Vec if
/// the cycle is malformed (missing edge, no shared endpoint).
pub(super) fn extract_cycle_vertices_3d(cycle: &[EdgeId], model: &BRepModel) -> Vec<Point3> {
    let n = cycle.len();
    if n < 3 {
        return Vec::new();
    }
    let mut out: Vec<Point3> = Vec::with_capacity(n);
    for i in 0..n {
        let e_a = match model.edges.get(cycle[i]) {
            Some(e) => e,
            None => return Vec::new(),
        };
        let e_b = match model.edges.get(cycle[(i + 1) % n]) {
            Some(e) => e,
            None => return Vec::new(),
        };
        let shared = if e_a.end_vertex == e_b.start_vertex || e_a.end_vertex == e_b.end_vertex {
            e_a.end_vertex
        } else if e_a.start_vertex == e_b.start_vertex || e_a.start_vertex == e_b.end_vertex {
            e_a.start_vertex
        } else {
            return Vec::new();
        };
        match model.vertices.get_position(shared) {
            Some(pos) => out.push(Point3::new(pos[0], pos[1], pos[2])),
            None => return Vec::new(),
        }
    }
    out
}

/// Additional sample points along a split face's boundary edges (parameters
/// 0.25 / 0.5 / 0.75 per edge), used to tell an area contact from a tangency in
/// [`classify_face_relative_to_solid`]. Boundary-edge samples are always on the
/// face's closure, so they are valid for trimmed fragments and curved faces alike
/// without needing a UV point-in-face test.
pub(super) fn face_boundary_samples(model: &BRepModel, face: &SplitFace) -> Vec<Point3> {
    let mut pts = Vec::new();
    for &(edge_id, _) in &face.boundary_edges {
        let Some(edge) = model.edges.get(edge_id) else {
            continue;
        };
        let Some(curve) = model.curves.get(edge.curve_id) else {
            continue;
        };
        let (a, b) = (edge.param_range.start, edge.param_range.end);
        for frac in [0.25, 0.5, 0.75] {
            if let Ok(p) = curve.point_at(a + (b - a) * frac) {
                pts.push(p);
            }
        }
    }
    // A closed full-surface face (e.g. an untrimmed sphere inscribed in the box)
    // has NO boundary edges, so it yields no edge samples — and its single
    // representative point is exactly the tangent point. Sample the surface
    // directly on a small interior UV grid. Safe precisely because there are no
    // boundary edges: the whole parameter domain lies in the face (no trim). The
    // fractions avoid 0 / 0.5 / 1 so the grid dodges seams, poles, and the axis
    // tangent points.
    if pts.is_empty() {
        if let Some(surface) = model.surfaces.get(face.surface) {
            let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
            for fu in [0.2, 0.45, 0.7, 0.9] {
                for fv in [0.3, 0.55, 0.8] {
                    let u = u0 + (u1 - u0) * fu;
                    let v = v0 + (v1 - v0) * fv;
                    if let Ok(p) = surface.point_at(u, v) {
                        pts.push(p);
                    }
                }
            }
        }
    }
    pts
}

/// Get a point in the interior of a face.
///
/// Uses the centroid of boundary edge midpoints rather than the surface
/// parameter center, which can lie outside the actual face boundary for
/// trimmed or partial faces (e.g., a small sector of a cylinder).
/// Find a point in the MATERIAL of a face-with-hole: inside the outer
/// loop and outside every inner loop (hole). Returns `None` when the
/// surface frame can't be built or no material candidate is found, so the
/// caller falls back to the boundary centroid.
///
/// Why this exists: the outer-boundary centroid of an annular face lands
/// in the HOLE (an annulus's centroid is its centre, which is void). The
/// boolean classifier then tests a point that is not on the face's
/// material and drops the face — the root of the chained-union bug #27,
/// where a composite operand's annular cap (e.g. the disc-top ring carried
/// in unsplit) classified Inside via its hole-centre and vanished, leaving
/// open seams where its rims met the walls.
///
/// Method: build a tangent frame at the outer centroid, project the outer
/// loop and every hole to 2D, then test candidate points — the outer
/// centroid first, then each outer-edge midpoint nudged inward toward the
/// centroid — returning the first that is inside the outer polygon and
/// outside all holes. Mirrors `compute_split_face_interior_points`.
fn face_with_hole_interior_point(model: &BRepModel, face: &SplitFace) -> Option<Point3> {
    // Arc-following, orientation-aware densification (8 samples/edge, same
    // scheme as `get_face_interior_point`'s planar candidate block). The former
    // VERTEX-ONLY polygons (`extract_cycle_vertices_3d`) reduced an arc-bounded
    // hole to its inscribed chord polygon — a 3-arc r25 hole becomes a triangle
    // whose edges pass at HALF the hole radius — so a candidate point up to
    // r/2 inside the true hole tested "outside the hole" and an annular face's
    // interior point could land in its own void (the flanged-housing case: the
    // flange-top annulus reported ip at r=24.5 inside its r25 hole, which the
    // #46 origin-hole void filter then — correctly, per its contract — read as
    // a void fragment and dropped the whole face). Densifying makes the hole
    // clearance test geometrically faithful; straight edges sample to collinear
    // points (unchanged behaviour for polygonal faces).
    let densify_3d = |loop_edges: &[(EdgeId, bool)]| -> Vec<Point3> {
        const SAMPLES: usize = 8;
        let mut pts: Vec<Point3> = Vec::with_capacity(loop_edges.len() * SAMPLES);
        for &(eid, fwd) in loop_edges {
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
                    pts.push(p);
                }
            }
        }
        pts
    };
    let outer_3d = densify_3d(&face.boundary_edges);
    if outer_3d.len() < 3 {
        return None;
    }
    let hole_3d: Vec<Vec<Point3>> = face
        .inner_loops
        .iter()
        .map(|lp| densify_3d(lp))
        .filter(|v| v.len() >= 3)
        .collect();
    if hole_3d.is_empty() {
        return None;
    }

    polygon_interior_point_3d(model, face.surface, &outer_3d, &hole_3d)
}

/// Find a point in the genuine MATERIAL interior of a planar (or planar-tangent)
/// face given its outer boundary cycle and any hole cycles, all as 3-D points.
///
/// The boundary-edge-midpoint centroid that `get_face_interior_point` uses by
/// default is correct only for a CONVEX outer loop with no hole containing it.
/// It fails on two common boolean fragments:
///   * a face-with-hole (annulus): the centroid lands in the void;
///   * a NON-CONVEX simple fragment (an L-shaped sub-face, the standard product
///     of a corner-octant box∖box / box∩box overlap): the centroid can land in
///     the reflex notch, OFF the material — and when that notch corner sits on
///     the OTHER operand's edge the face spuriously classifies `OnBoundary` and
///     is dropped (the #34/#80 corner-octant leak).
///
/// This routine projects the cycles into the surface tangent plane, then returns
/// the first candidate that is strictly inside the outer loop and outside every
/// hole: the outer centroid if material, else an outer-edge midpoint nudged
/// inward toward the centroid by an increasing fraction.
fn polygon_interior_point_3d(
    model: &BRepModel,
    surface_id: SurfaceId,
    outer_3d: &[Point3],
    hole_3d: &[Vec<Point3>],
) -> Option<Point3> {
    if outer_3d.len() < 3 {
        return None;
    }
    // Tangent frame at the outer-vertex centroid (same construction as
    // partition_outer_and_pre_existing_hole_cycles).
    let n = outer_3d.len() as f64;
    let anchor = {
        let s = outer_3d.iter().fold(Vector3::new(0.0, 0.0, 0.0), |a, p| {
            a + Vector3::new(p.x, p.y, p.z)
        });
        Point3::new(s.x / n, s.y / n, s.z / n)
    };
    let surface = model.surfaces.get(surface_id)?;
    let tol = Tolerance::default();
    let (u0, v0) = surface.closest_point(&anchor, tol).ok()?;
    let sp = surface.evaluate_full(u0, v0).ok()?;
    let origin = sp.position;
    let e1 = sp.du.normalize().ok()?;
    let dv_perp = sp.dv - e1 * sp.dv.dot(&e1);
    let e2 = dv_perp.normalize().ok()?;
    let project = |p: &Point3| -> (f64, f64) {
        let d = Vector3::new(p.x - origin.x, p.y - origin.y, p.z - origin.z);
        (d.dot(&e1), d.dot(&e2))
    };
    let unproject = |u: f64, v: f64| -> Point3 {
        Point3::new(
            origin.x + e1.x * u + e2.x * v,
            origin.y + e1.y * u + e2.y * v,
            origin.z + e1.z * u + e2.z * v,
        )
    };

    let outer_2d: Vec<(f64, f64)> = outer_3d.iter().map(&project).collect();
    let holes_2d: Vec<Vec<(f64, f64)>> = hole_3d
        .iter()
        .map(|h| h.iter().map(&project).collect())
        .collect();

    let is_material = |u: f64, v: f64| -> bool {
        point_in_polygon_2d(u, v, &outer_2d)
            && holes_2d.iter().all(|h| !point_in_polygon_2d(u, v, h))
    };

    // Minimum perpendicular distance from (u,v) to any segment of `poly`.
    // Used to reject a candidate that is technically "inside" by ray-cast but
    // sits ON a boundary edge or vertex — the signature of the reflex-notch
    // centroid that motivated this routine. A genuine interior sample clears
    // every edge by a positive margin.
    let dist_to_polygon = |u: f64, v: f64, poly: &[(f64, f64)]| -> f64 {
        let mut best = f64::INFINITY;
        let m = poly.len();
        for k in 0..m {
            let (x1, y1) = poly[k];
            let (x2, y2) = poly[(k + 1) % m];
            let (dx, dy) = (x2 - x1, y2 - y1);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 {
                (((u - x1) * dx + (v - y1) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (px, py) = (x1 + t * dx, y1 + t * dy);
            let d = ((u - px).powi(2) + (v - py).powi(2)).sqrt();
            if d < best {
                best = d;
            }
        }
        best
    };
    // Clearance an interior sample must keep from every boundary: scale-relative
    // to the polygon's extent so it is unit-independent, with a small absolute
    // floor. A convex face's centroid clears its edges by ~half the inradius, far
    // above this; only the degenerate reflex-vertex centroid is rejected.
    let extent = {
        let (mut lo, mut hi) = (
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NEG_INFINITY),
        );
        for &(x, y) in &outer_2d {
            lo.0 = lo.0.min(x);
            lo.1 = lo.1.min(y);
            hi.0 = hi.0.max(x);
            hi.1 = hi.1.max(y);
        }
        ((hi.0 - lo.0).max(hi.1 - lo.1)).max(0.0)
    };
    let clearance = (extent * 1.0e-3).max(1.0e-9);
    let strictly_interior = |u: f64, v: f64| -> bool {
        is_material(u, v)
            && dist_to_polygon(u, v, &outer_2d) > clearance
            && holes_2d
                .iter()
                .all(|h| dist_to_polygon(u, v, h) > clearance)
    };

    // Candidate 1: the outer centroid. For a CONVEX outer loop with no
    // containing hole this is a well-clear interior point (preserving the
    // historical fast path exactly). For a NON-CONVEX loop the centroid can land
    // ON the reflex notch vertex — strictly_interior rejects it, so the routine
    // falls through to the guaranteed-interior edge-midpoint nudges below.
    let (cx, cy) = outer_2d
        .iter()
        .fold((0.0, 0.0), |(ax, ay), &(x, y)| (ax + x, ay + y));
    let centroid_2d = (cx / outer_2d.len() as f64, cy / outer_2d.len() as f64);
    if strictly_interior(centroid_2d.0, centroid_2d.1) {
        return Some(unproject(centroid_2d.0, centroid_2d.1));
    }

    // Candidate 2: each outer-edge midpoint nudged inward toward the
    // centroid by an increasing fraction. The first small nudge lands in
    // the material band of an annulus or the body of an L-shaped fragment.
    // We require `strictly_interior` so the returned point clears every edge —
    // never a boundary/vertex point that would re-introduce a spurious
    // OnBoundary classification.
    const FRACTIONS: [f64; 7] = [0.02, 0.05, 0.1, 0.2, 0.35, 0.5, 0.75];
    for i in 0..outer_2d.len() {
        let (ax, ay) = outer_2d[i];
        let (bx, by) = outer_2d[(i + 1) % outer_2d.len()];
        let mx = 0.5 * (ax + bx);
        let my = 0.5 * (ay + by);
        for f in FRACTIONS {
            let u = mx + f * (centroid_2d.0 - mx);
            let v = my + f * (centroid_2d.1 - my);
            if strictly_interior(u, v) {
                return Some(unproject(u, v));
            }
        }
    }
    // Candidate 3: ear/diagonal midpoints. For a non-convex polygon where no
    // edge-midpoint→centroid nudge clears (a deep notch), sample the midpoint of
    // each vertex-to-next-next chord pulled slightly inward. Guarantees a hit on
    // any simple polygon with positive area.
    let m = outer_2d.len();
    for i in 0..m {
        let (ax, ay) = outer_2d[i];
        let (bx, by) = outer_2d[(i + 2) % m];
        let mx = 0.5 * (ax + bx);
        let my = 0.5 * (ay + by);
        for f in [0.0f64, 0.05, 0.1, 0.2, 0.35] {
            let u = mx + f * (centroid_2d.0 - mx);
            let v = my + f * (centroid_2d.1 - my);
            if strictly_interior(u, v) {
                return Some(unproject(u, v));
            }
        }
    }
    None
}

/// #35 Slice-1 Defect B: a genuine in-fragment interior point for a CURVED
/// (cylinder) lateral fragment bounded by one or more loops, computed on the
/// unrolled `(θ, z)` chart of the cylinder rather than by projecting a boundary
/// centroid onto the surface.
///
/// The boundary-centroid-then-`closest_point` path (`get_face_interior_point`'s
/// curved branch) is ANGULARLY ILL-CONDITIONED for a saddle-bounded lateral
/// fragment: the two ellipse arcs bounding a bicylinder lobe are near-symmetric
/// about the axis, so their midpoint centroid sits near the axis where every
/// generator is nearly equidistant — `closest_point` can resolve to a generator
/// that is NOT in the fragment (spec §2 Defect B). Unrolling to `(θ, z)` and
/// running a hole-aware interior search there gives a point provably on the
/// fragment's own generator.
///
/// The frame (`u1`, `u2` ⟂ `axis`) matches `split_cylinder_lateral_by_sectors`.
/// Each loop is densified (8 samples/edge, arc-following) and its `θ` unwrapped
/// continuously so a seam-crossing arc does not jump ±2π. A BOUNDED fragment
/// (a lens lobe, `θ`-span < 2π) uses the `polygon_interior_point_3d` candidate
/// ladder (centroid → edge-midpoint nudges) in the `(θ, z)` plane with
/// boundary-clearance rejection. A FULL-RING fragment (outer boundary wraps the
/// whole lateral — rims of a complement-with-holes) has no closed `(θ, z)`
/// polygon, so a `z`-band away from every hole is chosen instead.
///
/// Returns `None` for a non-cylinder surface (sphere/cone keep the projection
/// path) or when no clear point is found.
pub(super) fn curved_fragment_interior_point(
    model: &BRepModel,
    surface_id: SurfaceId,
    boundary_loop: &[(EdgeId, bool)],
    inner_loops: &[Vec<(EdgeId, bool)>],
) -> Option<Point3> {
    use crate::primitives::surface::Cylinder;
    let surface = model.surfaces.get(surface_id)?;
    let cyl = surface.as_any().downcast_ref::<Cylinder>()?;
    let axis = cyl.axis;
    let origin = cyl.origin;
    let radius = cyl.radius;

    // Orthonormal frame ⟂ axis (identical to split_cylinder_lateral_by_sectors).
    let seed = if axis.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    let u1 = axis.cross(&seed).normalize().ok()?;
    let u2 = axis.cross(&u1);

    let unroll = |loop_edges: &[(EdgeId, bool)]| -> Vec<(f64, f64)> {
        unroll_cylinder_loop_chart(model, origin, axis, u1, u2, loop_edges)
    };

    let outer = unroll(boundary_loop);
    if outer.len() < 3 {
        return None;
    }
    let holes: Vec<Vec<(f64, f64)>> = inner_loops
        .iter()
        .map(|l| unroll(l))
        .filter(|v| v.len() >= 3)
        .collect();

    let wrap = |th: f64, z: f64| -> Point3 {
        origin + axis * z + (u1 * th.cos() + u2 * th.sin()) * radius
    };

    let (th_min, th_max) = outer
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &(t, _)| {
            (a.min(t), b.max(t))
        });

    // A full-ring outer boundary (the two rims of a complement) wraps ~2π and
    // is NOT a closed (θ, z) polygon; a bounded lens lobe spans < 2π.
    if (th_max - th_min) >= 1.5 * std::f64::consts::PI {
        let (z_lo, z_hi) = outer
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &(_, z)| {
                (a.min(z), b.max(z))
            });
        // Hole z-extents (each lens lobe occupies a z-band at some θ). Choose a
        // z-band the holes do not reach, then sample θ where no hole sits.
        let mut occ: Vec<(f64, f64)> = holes
            .iter()
            .map(|h| {
                h.iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &(_, z)| {
                        (a.min(z), b.max(z))
                    })
            })
            .collect();
        occ.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // Candidate z values: rim-adjacent bands and gaps between hole bands.
        let mut cand_z: Vec<f64> = Vec::new();
        if let Some(&(f0, _)) = occ.first() {
            cand_z.push(0.5 * (z_lo + f0));
        }
        for w in occ.windows(2) {
            cand_z.push(0.5 * (w[0].1 + w[1].0));
        }
        if let Some(&(_, l1)) = occ.last() {
            cand_z.push(0.5 * (l1 + z_hi));
        }
        if cand_z.is_empty() {
            cand_z.push(0.5 * (z_lo + z_hi));
        }
        // Sample θ around the ring; accept the first (θ, z) outside every hole.
        for &z in &cand_z {
            for i in 0..24 {
                let th = th_min + (th_max - th_min) * (i as f64 + 0.5) / 24.0;
                let inside_hole = holes.iter().any(|h| point_in_polygon_2d(th, z, h));
                if !inside_hole {
                    return Some(wrap(th, z));
                }
            }
        }
        return None;
    }

    // Bounded lens lobe: mirror polygon_interior_point_3d's candidate ladder in
    // the (θ, z) plane with hole-aware, clearance-tested membership.
    let is_material = |th: f64, z: f64| -> bool {
        point_in_polygon_2d(th, z, &outer) && holes.iter().all(|h| !point_in_polygon_2d(th, z, h))
    };
    let dist_to_polygon = |th: f64, z: f64, poly: &[(f64, f64)]| -> f64 {
        let mut best = f64::INFINITY;
        let m = poly.len();
        for k in 0..m {
            let (x1, y1) = poly[k];
            let (x2, y2) = poly[(k + 1) % m];
            let (dx, dy) = (x2 - x1, y2 - y1);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 {
                (((th - x1) * dx + (z - y1) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (px, py) = (x1 + t * dx, y1 + t * dy);
            let dd = ((th - px).powi(2) + (z - py).powi(2)).sqrt();
            if dd < best {
                best = dd;
            }
        }
        best
    };
    let extent = {
        let (mut lo, mut hi) = (
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NEG_INFINITY),
        );
        for &(x, y) in &outer {
            lo.0 = lo.0.min(x);
            lo.1 = lo.1.min(y);
            hi.0 = hi.0.max(x);
            hi.1 = hi.1.max(y);
        }
        ((hi.0 - lo.0).max(hi.1 - lo.1)).max(0.0)
    };
    let clearance = (extent * 1.0e-3).max(1.0e-9);
    let strictly_interior = |th: f64, z: f64| -> bool {
        is_material(th, z)
            && dist_to_polygon(th, z, &outer) > clearance
            && holes.iter().all(|h| dist_to_polygon(th, z, h) > clearance)
    };

    let n = outer.len() as f64;
    let (cx, cy) = outer
        .iter()
        .fold((0.0, 0.0), |(ax, ay), &(x, y)| (ax + x, ay + y));
    let centroid = (cx / n, cy / n);
    if strictly_interior(centroid.0, centroid.1) {
        return Some(wrap(centroid.0, centroid.1));
    }
    const FRACTIONS: [f64; 7] = [0.02, 0.05, 0.1, 0.2, 0.35, 0.5, 0.75];
    for i in 0..outer.len() {
        let (ax, ay) = outer[i];
        let (bx, by) = outer[(i + 1) % outer.len()];
        let mx = 0.5 * (ax + bx);
        let my = 0.5 * (ay + by);
        for f in FRACTIONS {
            let th = mx + f * (centroid.0 - mx);
            let z = my + f * (centroid.1 - my);
            if strictly_interior(th, z) {
                return Some(wrap(th, z));
            }
        }
    }
    let m = outer.len();
    for i in 0..m {
        let (ax, ay) = outer[i];
        let (bx, by) = outer[(i + 2) % m];
        let mx = 0.5 * (ax + bx);
        let my = 0.5 * (ay + by);
        for f in [0.0f64, 0.05, 0.1, 0.2, 0.35] {
            let th = mx + f * (centroid.0 - mx);
            let z = my + f * (centroid.1 - my);
            if strictly_interior(th, z) {
                return Some(wrap(th, z));
            }
        }
    }
    None
}

/// Unroll a cylinder-face loop into the surface's `(θ, z)` chart, `θ`
/// unwrapped continuously WITHIN the loop so a seam-crossing walk traces a
/// connected polyline (no ±2π jump). 8 arc-following samples per edge, each
/// edge swept in loop-traversal order. Shared by
/// `curved_fragment_interior_point` (the #35 Slice-1 chart search) and
/// `cylinder_fragment_contains_point` (the #46 candidate-verification test).
fn unroll_cylinder_loop_chart(
    model: &BRepModel,
    origin: Point3,
    axis: Vector3,
    u1: Vector3,
    u2: Vector3,
    loop_edges: &[(EdgeId, bool)],
) -> Vec<(f64, f64)> {
    const SAMPLES: usize = 8;
    let two_pi = 2.0 * std::f64::consts::PI;
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(loop_edges.len() * SAMPLES);
    let mut prev: Option<f64> = None;
    for &(eid, fwd) in loop_edges {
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
            let Ok(p) = curve.point_at(t) else {
                continue;
            };
            let d = p - origin;
            let mut th = d.dot(&u2).atan2(d.dot(&u1));
            if let Some(pv) = prev {
                while th - pv > std::f64::consts::PI {
                    th -= two_pi;
                }
                while th - pv < -std::f64::consts::PI {
                    th += two_pi;
                }
            }
            prev = Some(th);
            pts.push((th, d.dot(&axis)));
        }
    }
    pts
}

/// #46 straddling-rim: does `p` lie ON this cylinder fragment — inside its own
/// `(θ, z)`-chart region?
///
/// `get_face_interior_point`'s curved branch projects the boundary-edge-midpoint
/// centroid onto the cylinder via `closest_point`. For a fragment whose loop
/// spans most of the circumference (the ~301° complement left when a bore
/// swallows a sector of a boss wall), that centroid is ANGULARLY UNFAITHFUL:
/// the sector-cut verticals' midpoints dominate the average, so the projection
/// resolves to a generator INSIDE the excluded sector — the fragment then
/// classifies by a point it does not contain and the whole wall is mis-culled
/// (f7 straddling: 300 unpaired boundary segs at the boss-top rim).
///
/// This test unrolls the fragment's loops to the chart (shared helper with the
/// #35 Slice-1 interior search) and answers membership there, so the caller can
/// keep the legacy candidate whenever it is genuinely on the fragment (zero
/// behaviour change for every case the projection already got right) and
/// repair only the off-fragment case.
///
/// Returns `None` (undecidable — caller keeps the legacy candidate) for a
/// non-cylinder surface, a degenerate loop, or a WINDING outer loop (a
/// full-ring band's chart walk does not close into a polygon: it ends ~2π from
/// its start).
fn cylinder_fragment_contains_point(
    model: &BRepModel,
    surface_id: SurfaceId,
    boundary_loop: &[(EdgeId, bool)],
    inner_loops: &[Vec<(EdgeId, bool)>],
    p: &Point3,
) -> Option<bool> {
    use crate::primitives::surface::Cylinder;
    let surface = model.surfaces.get(surface_id)?;
    let cyl = surface.as_any().downcast_ref::<Cylinder>()?;
    let axis = cyl.axis;
    let origin = cyl.origin;
    let two_pi = 2.0 * std::f64::consts::PI;

    // Orthonormal frame ⟂ axis — identical to curved_fragment_interior_point /
    // split_cylinder_lateral_by_sectors, so chart coordinates agree.
    let seed = if axis.x.abs() < 0.9 {
        Vector3::new(1.0, 0.0, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    };
    let u1 = axis.cross(&seed).normalize().ok()?;
    let u2 = axis.cross(&u1);

    let outer = unroll_cylinder_loop_chart(model, origin, axis, u1, u2, boundary_loop);
    if outer.len() < 3 {
        return None;
    }
    // A closed non-winding loop's chart walk returns near its start (the last
    // sample is one sample-step short of the first). A full-ring loop winds:
    // the walk ends ~2π away. Membership on an open polyline is undecidable.
    #[allow(clippy::indexing_slicing)] // Reason: len >= 3 checked above.
    let winding = (outer[outer.len() - 1].0 - outer[0].0).abs() > std::f64::consts::PI;
    if winding {
        return None;
    }
    let holes: Vec<Vec<(f64, f64)>> = inner_loops
        .iter()
        .map(|l| unroll_cylinder_loop_chart(model, origin, axis, u1, u2, l))
        .filter(|v| v.len() >= 3)
        .collect();

    // Each loop unwraps from its own first sample, so its chart window may sit
    // a full period away from the test point's principal angle: test all three
    // 2π-shifted candidates (a loop spans < 2π, so at most one shift can hit).
    let contains = |poly: &[(f64, f64)], th: f64, z: f64| -> bool {
        [-two_pi, 0.0, two_pi]
            .iter()
            .any(|&s| point_in_polygon_2d(th + s, z, poly))
    };

    let d = *p - origin;
    let th_p = d.dot(&u2).atan2(d.dot(&u1));
    let z_p = d.dot(&axis);
    if !contains(&outer, th_p, z_p) {
        return Some(false);
    }
    if holes.iter().any(|h| contains(h, th_p, z_p)) {
        return Some(false);
    }
    Some(true)
}

/// A point ON an unsplit torus face: the torus at the middle of the face's
/// own `(u, v)` domain.
///
/// The boundary-edge centroid below is no point of a torus face: a whole
/// torus is bounded only by its two seam circles (each walked twice), whose
/// midpoints average to a point INSIDE the tube -- off the surface, so the
/// face classified Inside even against an identical torus, and a torus
/// unioned with itself came back empty (2026-12-16). Unlike the cylinder,
/// sphere and cone, no projection of that centroid is attempted: the torus's
/// nearest point to it can land on either seam.
///
/// The domain is the one the tessellator measures from the face's boundary
/// loop (`measure_face_uv_domain`); a face it refuses to measure is answered
/// only when it is the WHOLE torus -- no parameter limits, and a boundary made
/// of seam edges alone (every edge walked twice) -- whose domain is the
/// surface's own. `None` for anything else, which keeps the legacy centroid.
fn unsplit_torus_face_point(model: &BRepModel, face: &SplitFace) -> Option<Point3> {
    use crate::primitives::surface::Torus;
    if face.was_split || !face.inner_loops.is_empty() {
        return None;
    }
    let torus = model
        .surfaces
        .get(face.surface)?
        .as_any()
        .downcast_ref::<Torus>()?;
    let original = model.faces.get(face.original_face)?;
    let [u0, u1, v0, v1] =
        match crate::tessellation::surface::measure_face_uv_domain(original, model) {
            Some(dom) => dom,
            None => {
                let mut uses: HashMap<EdgeId, usize> = HashMap::new();
                for &(eid, _) in &face.boundary_edges {
                    *uses.entry(eid).or_insert(0) += 1;
                }
                let seam_only = !uses.is_empty() && uses.values().all(|&n| n == 2);
                if torus.param_limits.is_some() || !seam_only {
                    return None;
                }
                let ((u0, u1), (v0, v1)) = torus.parameter_bounds();
                [u0, u1, v0, v1]
            }
        };
    if !(u0.is_finite() && u1.is_finite() && v0.is_finite() && v1.is_finite()) {
        return None;
    }
    torus.point_at(0.5 * (u0 + u1), 0.5 * (v0 + v1)).ok()
}

pub(super) fn get_face_interior_point(
    model: &BRepModel,
    face: &SplitFace,
) -> OperationResult<Point3> {
    // Prefer the pre-computed interior point when available. It is set by
    // `split_face_by_curves` in situations where naive boundary-centroid
    // would land inside an enclosed sibling cycle (face-with-hole case),
    // causing ray-cast classification to misattribute Inside/Outside.
    if let Some(p) = face.interior_point {
        return Ok(p);
    }

    // Face-with-hole: the outer-boundary centroid lands in the hole (an
    // annulus's centre is void), so classification would test a non-material
    // point and drop the face. Find a point in the actual material instead.
    if !face.inner_loops.is_empty() {
        if let Some(p) = face_with_hole_interior_point(model, face) {
            return Ok(p);
        }
    }

    if let Some(p) = unsplit_torus_face_point(model, face) {
        return Ok(p);
    }

    // Collect midpoints of boundary edges (orientation does not affect
    // edge midpoint position, so the forward bit is ignored here).
    let mut sum = Point3::new(0.0, 0.0, 0.0);
    let mut count = 0u32;

    for &(edge_id, _) in &face.boundary_edges {
        if let Some(edge) = model.edges.get(edge_id) {
            if let Some(curve) = model.curves.get(edge.curve_id) {
                let t_mid = (edge.param_range.start + edge.param_range.end) * 0.5;
                if let Ok(pt) = curve.point_at(t_mid) {
                    sum += Vector3::new(pt.x, pt.y, pt.z);
                    count += 1;
                }
            }
        }
    }

    if count > 0 {
        let centroid = Point3::new(
            sum.x / count as f64,
            sum.y / count as f64,
            sum.z / count as f64,
        );
        // For a CURVED analytic face the boundary-edge centroid lies OFF the
        // surface: a cylinder wall's boundary (top + bottom circles + seam)
        // averages toward the AXIS, so the centroid sits well inside the
        // solid rather than on the wall. Classifying that off-surface point
        // mis-attributes the face — in a coaxial tube (outer r30 − inner r15)
        // the outer wall's centroid lands at ~r/4 (inside the bore) and the
        // wall is wrongly dropped (KNOWN_BUGS #41). Project the centroid back
        // ONTO the analytic surface so the interior point really lies on the
        // face. (Planar faces already have an on-surface centroid; skip them.)
        if let Some(surface) = model.surfaces.get(face.surface) {
            use crate::primitives::surface::SurfaceType;
            if matches!(
                surface.surface_type(),
                SurfaceType::Cylinder | SurfaceType::Sphere | SurfaceType::Cone
            ) {
                // The centroid read back AT ITS OWN HEIGHT on the axis, round
                // its own angle. For a cylinder or a sphere that is its
                // closest point; for a cone it is not: from a point on the
                // axis the nearest point of the cone lies lower down the
                // generator (v·cos² of the half-angle), clamped to the face's
                // lower rim -- a countersink's interior point landed on its
                // bottom rim, read OnBoundary, and the countersink was
                // dropped (2026-12-10).
                let read_back = match surface
                    .as_any()
                    .downcast_ref::<crate::primitives::surface::Cone>()
                {
                    Some(cone) => {
                        let v = (centroid - cone.apex).dot(&cone.axis);
                        let v = match cone.height_limits {
                            Some([lo, hi]) => v.clamp(lo.min(hi), lo.max(hi)),
                            None => v.max(0.0),
                        };
                        surface
                            .closest_point(&centroid, Tolerance::default())
                            .map(|(u, _)| (u, v))
                    }
                    None => surface.closest_point(&centroid, Tolerance::default()),
                };
                if let Ok((u, v)) = read_back {
                    // A face whose ONLY boundary is a single closed loop (e.g. a
                    // cone lateral whose sole boundary edge is its base rim
                    // circle) has its centroid = that one edge's midpoint, which
                    // lies ON the boundary. Projected to the surface it stays on
                    // the rim — and when that rim is coincident with the other
                    // operand's cutting plane it classifies OnBoundary, dropping
                    // a face that is really Inside (the conical wall of cyl∖cone
                    // with a coincident base, #32). Nudge toward the surface's
                    // interior in v so it is a GENUINE interior point. (Fragments
                    // produced by a dedicated curved splitter carry an explicit
                    // interior_point and return early above, so this only affects
                    // single-closed-loop full-surface fragments.)
                    let v_used = if count == 1 {
                        let ((_, _), (v_min, v_max)) = surface.parameter_bounds();
                        let v_mid = 0.5 * (v_min + v_max);
                        v + (v_mid - v) * 0.25
                    } else {
                        v
                    };
                    if let Ok(p) = surface.point_at(u, v_used) {
                        // #46 straddling-rim: VERIFY the projected candidate
                        // actually lies ON this fragment before trusting it.
                        // For a wide (seam-adjacent) cylinder sector-complement
                        // the boundary-midpoint centroid is angularly unfaithful
                        // — the sector verticals' midpoints dominate it, so the
                        // projection resolves to a generator inside the EXCLUDED
                        // sector and the fragment classifies by a point it does
                        // not contain (f7: the whole boss wall mis-culled).
                        // When (and only when) the candidate is provably
                        // off-fragment, repair via the (θ, z)-chart interior
                        // search; every already-correct case keeps the legacy
                        // candidate verbatim.
                        if let Some(false) = cylinder_fragment_contains_point(
                            model,
                            face.surface,
                            &face.boundary_edges,
                            &face.inner_loops,
                            &p,
                        ) {
                            if let Some(q) = curved_fragment_interior_point(
                                model,
                                face.surface,
                                &face.boundary_edges,
                                &face.inner_loops,
                            ) {
                                return Ok(q);
                            }
                        }
                        return Ok(p);
                    }
                }
            }
        }
        // PLANAR fragment: the boundary-edge-midpoint centroid is a genuine
        // interior point only for a CONVEX outer loop with no holes. A boolean
        // overlap commonly produces:
        //   (a) a NON-CONVEX simple fragment (L-shaped sub-face from corner-octant
        //       box∖box / box∩box): centroid lands in the reflex notch → off-material;
        //   (b) an ARC-BOUNDED fragment (crescent from a bore slicing a wall): the
        //       chord polygon built from vertices only is smaller than the real arc
        //       boundary — a point inside the chord polygon can lie on the void side
        //       of the arc (between chord and arc); broken by ce2a28f.
        //   (c) an ANNULAR fragment with pre-existing inner loops (bore on an already-
        //       holed face): the inner loops were passed as &[] → interior-point test
        //       ignored holes, finding a point inside a hole region; broken by ce2a28f.
        // Fix: (i) densify arc/circle boundary edges (sample SAMPLES points per edge,
        // following the arc, not just the chord), (ii) pass the fragment's actual inner
        // loops as hole polygons, (iii) only enter this path for planar faces where the
        // centroid may be unreliable — polygon_interior_point_3d handles convex faces
        // efficiently via its centroid candidate-1 fast path.
        if let Some(surface) = model.surfaces.get(face.surface) {
            use crate::primitives::surface::SurfaceType;
            if matches!(surface.surface_type(), SurfaceType::Plane) {
                // Arc-densified 3-D polygon for one loop (boundary_edges or inner_loop).
                // Using raw vertex positions (extract_cycle_vertices_3d) builds the
                // inscribed CHORD polygon for arc edges — for a crescent bounded by a
                // bore's r7 arc, the chord polygon is meaningfully smaller than the arc
                // region, and a "strictly interior" candidate from the chord polygon can
                // sit on the void side of the arc. Sample each edge at SAMPLES points in
                // traversal order so the polygon follows the arc.
                let densify_3d = |loop_edges: &[(EdgeId, bool)]| -> Vec<Point3> {
                    const SAMPLES: usize = 8;
                    let mut pts: Vec<Point3> = Vec::with_capacity(loop_edges.len() * SAMPLES);
                    for &(eid, fwd) in loop_edges {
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
                                pts.push(p);
                            }
                        }
                    }
                    pts
                };

                let outer_3d = densify_3d(&face.boundary_edges);
                if outer_3d.len() >= 3 {
                    // Densify inner loops (holes). Without this, a planar fragment that
                    // already carries a pre-existing hole (e.g. the wall face of a
                    // previously drilled bore, now being sliced again) has its hole
                    // ignored by the interior-point search → the returned point can land
                    // inside the hole → the face is filed as material in a void region.
                    let hole_3d: Vec<Vec<Point3>> = face
                        .inner_loops
                        .iter()
                        .map(|lp| densify_3d(lp))
                        .filter(|v| v.len() >= 3)
                        .collect();

                    if let Some(p) =
                        polygon_interior_point_3d(model, face.surface, &outer_3d, &hole_3d)
                    {
                        return Ok(p);
                    }
                }
            }
        }
        Ok(centroid)
    } else {
        // Fallback to surface parameter center if no edges available
        let surface =
            model
                .surfaces
                .get(face.surface)
                .ok_or_else(|| OperationError::InvalidInput {
                    parameter: "surface_id".to_string(),
                    expected: "valid surface ID".to_string(),
                    received: format!("{:?}", face.surface),
                })?;

        let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
        let u_mid = (u_min + u_max) * 0.5;
        let v_mid = (v_min + v_max) * 0.5;
        surface
            .point_at(u_mid, v_mid)
            .map_err(|e| OperationError::InternalError(e.to_string()))
    }
}
