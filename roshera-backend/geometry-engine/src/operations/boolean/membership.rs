use super::*;

/// Robust membership for a **spherical** face trimmed only by coplanar circles
/// (a sphere cut by box-face planes — the curved-Boolean poke-through case).
///
/// Returns `Some(inside)` when the test applies, or `None` when the surface is
/// not a sphere, any trim loop is not a single coplanar circle, or a loop's
/// kept side is not decisive — in which case the caller falls back to the
/// legacy `(u, v)` polygon test.
///
/// Why this is needed: a cut circle on a sphere sits at constant surface
/// parameter, so its `(u, v)` footprint is a zero-area line and the winding /
/// shoelace tests degenerate (a cap renders as the whole sphere; a multi-hole
/// central region can't be expressed at all). We test each circle's PLANE
/// half-space instead: each cutting plane splits the sphere into two caps, and
/// the face keeps a definite one of them per loop. Which one is derived from
/// the loop's traversal — see below.
///
/// This is exact for planar circular trims and handles caps (one outer loop)
/// and central regions (N inner-loop holes) uniformly, by ONE rule rather than
/// a rule per loop kind.
///
/// ## Which side each loop keeps is DERIVED, not assumed
///
/// The "outer keeps far / inner keeps near" phrasing above describes what the
/// poke-through case happens to look like; it is not the rule. The rule is the
/// loop's own traversal. At a point `q` on a trim loop, with `N_s` the SURFACE
/// normal and `T` the walk-directed tangent, `D = N_s x T` points into the
/// face's own patch — the material-left convention every boolean-minted walk is
/// put into by `orient_minted_walk_material_left`. The kept half-space is
/// therefore the one `D` points into: `sign((p - c).n) == sign(D.n)`.
///
/// For a trim circle of radius `rho` on a sphere of radius `r` this evaluates
/// to `D.n = tau * rho / r`, where `tau = +-1` is the walk's rotational sense
/// about the circle's axis. Note what is absent: `h`, the plane's offset from
/// the sphere centre. The measure is **independent of how the plane sits
/// relative to the centre**, which is exactly the degeneracy that broke the
/// previous rule.
///
/// ★ What this replaced, and why. The reference used to be the SPHERE CENTRE:
/// an outer loop kept the cap on the opposite side of the plane from the
/// centre. For a GREAT circle the centre lies exactly ON the trim plane, so its
/// sidedness is `Equal`, no side is "opposite" to it, and an outer loop
/// rejected EVERY point in space — the whole hemisphere face vanished from
/// `nearest_on_solid`, `raycast_all` parity and the agent-facing
/// `signed_distance`. That behaviour was DOCUMENTED in the code as intended,
/// which is why it survived review: for an ordinary small cap the centre
/// reference gives the right answer, and a documented behaviour reads as a
/// decided one. It was still wrong for a face that genuinely IS a hemisphere.
/// The centre rule also silently encoded "the kept cap is the smaller one",
/// which is not true in general; the traversal rule encodes nothing.
///
/// ⚠ This makes the predicate depend on loop orientation, which it previously
/// did not. That dependency is the point — orientation is the B-Rep's own
/// record of which side is material — but it means a producer that mints a
/// spherical circular trim with an arbitrary walk sense would now get a
/// confidently flipped face rather than a lucky-right one. `None` is returned
/// (falling back to the legacy `(u, v)` path) when the measure is not
/// decisive; it is NOT returned for a walk that is decisively wrong, because
/// nothing here can tell that from a decisively right one.
pub(crate) fn spherical_circular_membership(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    point: &Point3,
    tolerance: &Tolerance,
) -> Option<bool> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Sphere;

    let sphere = surface.as_any().downcast_ref::<Sphere>()?;
    let center = sphere.center;
    let tol = tolerance.distance();

    // Pull a single coplanar circle (centre C, axis n) out of a loop's edges,
    // or `None` if the loop is not such a circle.
    let loop_circle = |lid: crate::primitives::r#loop::LoopId| -> Option<(Point3, Vector3)> {
        let lp = model.loops.get(lid)?;
        if lp.edges.is_empty() {
            return None;
        }
        let mut plane: Option<(Point3, Vector3)> = None;
        for &eid in &lp.edges {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let circle = curve.as_any().downcast_ref::<Circle>()?;
            let c = circle.center();
            let n = circle.normal().normalize().ok()?;
            match plane {
                None => plane = Some((c, n)),
                Some((pc, pn)) => {
                    if (c - pc).dot(&pn).abs() > tol * 10.0 || pn.cross(&n).magnitude() > 1e-4 {
                        return None;
                    }
                }
            }
        }
        plane
    };

    // Which half-space of a trim loop's plane the face occupies, as the sign of
    // `D.n = (N_s x T).n` accumulated along the loop's own walk (see the
    // "DERIVED, not assumed" section of this function's doc). Returns the sign
    // NORMALISED by the sampled walk length, so the magnitude is the scale-free
    // `rho / r` in [0, 1] and the decisiveness threshold is an angle rather
    // than a length.
    //
    // `N_s` is read at an on-curve sample and is analytic for a sphere
    // (`(q - centre) / r`) — no `closest_point` inversion is needed or wanted
    // here, since this runs per query point. `T` is the CHORD direction, which
    // costs a `cos(delta/2)` factor in the magnitude and nothing at all in the
    // sign; the sign is the entire answer.
    //
    // The walk sense is vertex-level (`true` = start_vertex first), so the
    // samples are anchored on the tail vertex when the subcurve's two ends are
    // geometrically distinct, and fall back to the sense flag on the parameter
    // direction for a closed edge (a full circle, where both ends coincide).
    // This is the same convention `orient_minted_walk_material_left` and
    // `face_outer_polyline_2d` use — the three must agree or the material-left
    // guarantee the minting seam establishes does not reach this predicate.
    const KEPT_SIGN_SAMPLES_PER_EDGE: usize = 8;
    let loop_kept_sign = |lid: crate::primitives::r#loop::LoopId, n: Vector3| -> Option<f64> {
        let lp = model.loops.get(lid)?;
        let mut score = 0.0_f64;
        let mut length = 0.0_f64;
        for (i, &eid) in lp.edges.iter().enumerate() {
            let fwd = lp.orientations.get(i).copied().unwrap_or(true);
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let sub = curve
                .subcurve(edge.param_range.start, edge.param_range.end)
                .ok()?;
            let mut pts: Vec<Point3> = Vec::with_capacity(KEPT_SIGN_SAMPLES_PER_EDGE + 1);
            for k in 0..=KEPT_SIGN_SAMPLES_PER_EDGE {
                pts.push(
                    sub.point_at(k as f64 / KEPT_SIGN_SAMPLES_PER_EDGE as f64)
                        .ok()?,
                );
            }
            let tail_vid = if fwd {
                edge.start_vertex
            } else {
                edge.end_vertex
            };
            let anchored = model.vertices.get(tail_vid).and_then(|tv| {
                let tp = Point3::new(tv.position[0], tv.position[1], tv.position[2]);
                let d_first = (pts[0] - tp).magnitude();
                let d_last = (pts[pts.len() - 1] - tp).magnitude();
                ((d_first - d_last).abs() > tol).then_some(d_last < d_first)
            });
            if anchored.unwrap_or(!fwd) {
                pts.reverse();
            }
            for w in pts.windows(2) {
                let t_vec = w[1] - w[0];
                let len = t_vec.magnitude();
                if len <= tol {
                    continue;
                }
                let Ok(t_hat) = t_vec.normalize() else {
                    continue;
                };
                let Ok(ns) = (w[0] - center).normalize() else {
                    continue;
                };
                score += ns.cross(&t_hat).dot(&n) * len;
                length += len;
            }
        }
        if length <= tol {
            return None;
        }
        let normalised = score / length;
        // Indecisive: a trim circle whose angular radius is below the angular
        // tolerance is not a resolvable boundary (`rho / r` IS the sine of
        // that angle). Decline rather than commit to a sign that is noise.
        (normalised.abs() > tolerance.angle()).then_some(normalised)
    };

    // The point must lie on the kept side of the circle's plane (on-plane
    // counts as inside / boundary).
    //
    // DECOMPOSED per the EXACT PREDICATES boundary contract (Slice 4): the
    // on-plane band is a Regime-T gate (applied first, unchanged); OUTSIDE
    // it, which side of the trim circle's stored plane the query point
    // occupies is a Regime-E SIGN question, decided exactly
    // (`math::point_plane_sidedness`, expansion-exact in the stored
    // (centre, axis) carrier — the circle's own plane is authoritative, spec
    // §3.2). Only the QUERY point's side needs that exactness: `kept` is a
    // property of the face, computed once per loop from geometry that is not
    // near-cancelling (see `loop_kept_sign`), so it carries no tolerance band.
    let on_kept_side = |c: Point3, n: Vector3, kept: f64| -> bool {
        let p = (*point - c).dot(&n);
        if p.abs() <= tol {
            return true; // Regime-T band: on the cutting plane → boundary
        }
        match crate::math::point_plane_sidedness(&n, &c, point) {
            std::cmp::Ordering::Greater => kept > 0.0,
            std::cmp::Ordering::Less => kept < 0.0,
            // Unreachable in practice: the Regime-T band above already
            // returned for everything the exact predicate can call `Equal`.
            std::cmp::Ordering::Equal => true,
        }
    };

    // Outer loop, then inner loops (holes) — ONE rule for both, because
    // `D = N_s x T` points into the face's patch from either loop kind. A
    // non-circular or empty outer loop is allowed only when the surface is
    // otherwise circle-trimmed (the central region has an empty outer loop) —
    // but if the outer loop has edges that are NOT a circle, bail to the
    // legacy path.
    let mut lids: Vec<crate::primitives::r#loop::LoopId> = Vec::new();
    if let Some(l) = model.loops.get(face.outer_loop) {
        if !l.edges.is_empty() {
            lids.push(face.outer_loop);
        }
    }
    lids.extend(face.inner_loops.iter().copied());

    for lid in lids {
        let (c, n) = loop_circle(lid)?;
        let kept = loop_kept_sign(lid, n)?;
        if !on_kept_side(c, n, kept) {
            return Some(false);
        }
    }

    Some(true)
}

/// Robust membership for a CONE lateral band, trimmed by coplanar circles
/// perpendicular to the axis (a cone poking through box caps). A cut circle on
/// a cone is iso-parametric (constant axial distance), so the `(u, v)` polygon
/// test degenerates exactly as on the sphere. Instead we test the AXIAL range:
/// the band is the cone region whose axial distance from the apex lies between
/// its bounding circles. Two boundary circles → a frustum band (between them);
/// one boundary circle → the apex tip band (apex .. circle). An untrimmed cone
/// lateral has its single base-rim circle, giving the whole `[0, base]` range.
///
/// Returns `None` when the surface is not a cone or any boundary loop is not a
/// single coplanar circle, so the caller falls back to the legacy test.
fn conical_band_membership(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    surface: &dyn Surface,
    point: &Point3,
    tolerance: &Tolerance,
) -> Option<bool> {
    use crate::primitives::curve::Circle;
    use crate::primitives::surface::Cone;

    let cone = surface.as_any().downcast_ref::<Cone>()?;
    let apex = cone.apex;
    let axis = cone.axis;
    let tol = tolerance.distance();

    let loop_circle_v = |lid: crate::primitives::r#loop::LoopId| -> Option<f64> {
        let lp = model.loops.get(lid)?;
        if lp.edges.is_empty() {
            return None;
        }
        let mut center: Option<Point3> = None;
        for &eid in &lp.edges {
            let edge = model.edges.get(eid)?;
            let curve = model.curves.get(edge.curve_id)?;
            let circle = curve.as_any().downcast_ref::<Circle>()?;
            match center {
                None => center = Some(circle.center()),
                Some(c) => {
                    if (circle.center() - c).magnitude() > tol * 10.0 {
                        return None;
                    }
                }
            }
        }
        center.map(|c| (c - apex).dot(&axis))
    };

    let mut vs: Vec<f64> = Vec::new();
    if let Some(l) = model.loops.get(face.outer_loop) {
        if !l.edges.is_empty() {
            vs.push(loop_circle_v(face.outer_loop)?);
        }
    }
    for &il in &face.inner_loops {
        vs.push(loop_circle_v(il)?);
    }
    if vs.is_empty() {
        return Some(true);
    }

    let v_p = (*point - apex).dot(&axis);
    let (v_lo, v_hi) = if vs.len() >= 2 {
        (
            vs.iter().cloned().fold(f64::INFINITY, f64::min),
            vs.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        )
    } else {
        // Single circle ⇒ the apex tip band (apex at v=0 up to the circle).
        (0.0_f64.min(vs[0]), 0.0_f64.max(vs[0]))
    };
    Some(v_p >= v_lo - tol && v_p <= v_hi + tol)
}

/// Check if a 3D point lies inside a face's boundary.
///
/// Projects the point to UV parameter space, then uses a 2D ray-casting
/// winding test against the face's edge loops projected into the same UV space.
/// Falls back to parameter-bounds check if edges can't be projected.
pub(super) fn is_point_in_face(
    model: &BRepModel,
    face_id: FaceId,
    point: &Point3,
    tolerance: &Tolerance,
) -> OperationResult<bool> {
    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidInput {
            parameter: "face_id".to_string(),
            expected: "valid face ID".to_string(),
            received: format!("{:?}", face_id),
        })?;

    let surface =
        model
            .surfaces
            .get(face.surface_id)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "surface_id".to_string(),
                expected: "valid surface ID".to_string(),
                received: format!("{:?}", face.surface_id),
            })?;

    // For surfaces dispatched as `AnalyticalSurfaceKind::Planar` (including
    // RuledSurface side walls from polyline extrusions that are
    // geometrically flat rectangles), do the entire point-in-face test
    // in 3D plane-projected 2D coordinates, bypassing the unreliable
    // `closest_point` UV map.
    //
    // Rationale: `RuledSurface::closest_point` uses 31×11 coarse grid
    // sampling that (a) returns UV coordinates with 0.03–0.1 unit
    // residual error and (b) CLAMPS to UV bounds for points outside the
    // surface's parameter rectangle. The clamp is the load-bearing bug:
    // a ray-plane hit at (4.260, 4.260, 2.260) lies ON the pentagon
    // wall V1-V2's plane (signed_dist ≈ 0) but is BEYOND vertex V1 in
    // the wall direction (u ≈ -0.85). closest_point clamps to UV
    // (0.0, 0.8) — a point on the polygon's LEFT edge — and the
    // subsequent UV polygon test counts a crossing of the polygon's
    // RIGHT edge (u_cross=1.0, test_u=0.0 < 1.0), yielding "inside"
    // even though the hit is outside the wall. This double-counts ray
    // crossings during interior-point classification, flipping the
    // pentagon fragment from Inside to Outside in Difference selection.
    //
    // Plane-projected 2D bypasses both the residual error and the
    // clamp: the test point is verified on the plane via signed
    // distance, then projected into an orthonormal in-plane basis
    // together with the boundary cycle vertices (which are exact 3D
    // points on the plane). The 2D point-in-polygon test runs against
    // the polygon's true plane footprint with no UV remapping.
    if matches!(
        analytical_surface_kind(surface, tolerance),
        AnalyticalSurfaceKind::Planar,
    ) {
        let eval = surface.evaluate_full(0.0, 0.0)?;
        let signed_dist = (*point - eval.position).dot(&eval.normal);
        if signed_dist.abs() > tolerance.distance() * 10.0 {
            return Ok(false);
        }
        // Build an orthonormal plane basis (e1, e2) perpendicular to
        // the surface normal. Pick the world axis least aligned with
        // the normal as the seed, project out the normal component,
        // and renormalize; e2 = n × e1.
        let n = eval.normal;
        let helper = if n.x.abs() <= n.y.abs() && n.x.abs() <= n.z.abs() {
            Vector3::new(1.0, 0.0, 0.0)
        } else if n.y.abs() <= n.z.abs() {
            Vector3::new(0.0, 1.0, 0.0)
        } else {
            Vector3::new(0.0, 0.0, 1.0)
        };
        let e1 = match (helper - n * helper.dot(&n)).normalize() {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        let e2 = n.cross(&e1);

        let project = |p: &Point3| -> (f64, f64) {
            let d = *p - eval.position;
            (d.dot(&e1), d.dot(&e2))
        };

        let outer_loop = match model.loops.get(face.outer_loop) {
            Some(l) => l,
            None => return Ok(true),
        };
        if outer_loop.edges.is_empty() {
            return Ok(true);
        }
        // Build the polygon footprint by densely sampling each boundary edge's
        // CURVE in loop-traversal order (respecting each edge's orientation),
        // NOT just its corner vertices. Sampling is load-bearing for CURVED
        // boundaries:
        //   * A cap bounded by a single closed seam edge (a circle with
        //     start_vertex == end_vertex) has <3 corner vertices; using corners
        //     reported every coplanar point "inside", so disjoint-cylinder
        //     Union fired a spurious OnBoundary and dropped the cap.
        //   * A cap whose circle has been PRESPLIT into arcs (the coincident-
        //     cap case: a fat cylinder's cap clipped by the box side planes)
        //     has ≥3 corner vertices, so the corner-only polygon is the
        //     INSCRIBED chord polygon — and a cut-chord midpoint lying on a
        //     square edge falls exactly on an inscribed-polygon edge, making
        //     the even-odd crossing test flicker. The clip-to-face pass then
        //     wrongly drops 3 of the 4 legitimate petal chords and the cap
        //     never splits into petals (#81 coincident-cap Union deficit).
        // Sampling the arc captures its outward bulge so such midpoints test
        // strictly inside. Straight edges sample to collinear points, so
        // polygonal faces are unchanged.
        let mut polygon: Vec<(f64, f64)> = Vec::new();
        const SAMPLES_PER_EDGE: u32 = 24;
        for (idx, &edge_id) in outer_loop.edges.iter().enumerate() {
            let edge = match model.edges.get(edge_id) {
                Some(e) => e,
                None => return Ok(false),
            };
            let curve = match model.curves.get(edge.curve_id) {
                Some(c) => c,
                None => return Ok(false),
            };
            // Traverse this edge in the loop's direction so consecutive samples
            // form a connected closed path. `orientations[idx] == false` means
            // the loop walks the edge end→start, so sweep the curve param
            // backward.
            let forward = outer_loop.orientations.get(idx).copied().unwrap_or(true);
            let (p_from, p_to) = if forward {
                (edge.param_range.start, edge.param_range.end)
            } else {
                (edge.param_range.end, edge.param_range.start)
            };
            // Sample [p_from, p_to) — drop the endpoint; the next edge supplies
            // it as its own start, avoiding a duplicate at each shared vertex.
            for i in 0..SAMPLES_PER_EDGE {
                let t = p_from + (p_to - p_from) * (i as f64) / (SAMPLES_PER_EDGE as f64);
                if let Ok(pt) = curve.point_at(t) {
                    polygon.push(project(&pt));
                }
            }
        }
        if polygon.len() < 3 {
            // Boundary genuinely unrecoverable — fall back to "not in face" so
            // the caller doesn't get a spurious OnBoundary.
            return Ok(false);
        }
        let (test_x, test_y) = project(point);

        // EXACT (Slice 2 of the exact-predicates campaign): crossing parity
        // via the shared exact ray cast — this counter is the inside/outside
        // verdict for ray-cast classification, where a single miscounted
        // graze flips a fragment's selection (the #81 petal-drop class).
        return Ok(crate::math::point_in_polygon_2d(test_x, test_y, &polygon));
    }

    // Non-planar path: original closest_point + UV polygon test.
    let (u, v) = surface.closest_point(point, *tolerance)?;
    let surf_point = surface.point_at(u, v)?;
    let dist = (*point - surf_point).magnitude();
    if dist > tolerance.distance() * 10.0 {
        return Ok(false);
    }

    // Check parameter bounds first as quick rejection
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    if u < u_min - tolerance.distance()
        || u > u_max + tolerance.distance()
        || v < v_min - tolerance.distance()
        || v > v_max + tolerance.distance()
    {
        return Ok(false);
    }

    // Robust path for a sphere trimmed by coplanar cut circles: the `(u, v)`
    // polygon test degenerates (an iso-parametric cut circle has zero area), so
    // test the circle-plane half-spaces instead. Untrimmed sphere operand faces
    // have no circular loops and resolve to `Some(true)` here, matching the
    // legacy behaviour; non-sphere surfaces return `None` and fall through.
    if let Some(inside) = spherical_circular_membership(model, face, surface, point, tolerance) {
        return Ok(inside);
    }
    // Same degeneracy for a cone lateral cut by axis-perpendicular circles: test
    // the axial band range instead of the `(u, v)` polygon.
    if let Some(inside) = conical_band_membership(model, face, surface, point, tolerance) {
        return Ok(inside);
    }

    // Project face boundary edges to UV space and use 2D point-in-polygon test.
    // Sample the outer loop edges in UV, then count ray crossings.
    let outer_loop = match model.loops.get(face.outer_loop) {
        Some(l) => l,
        None => return Ok(true), // No loop info → assume inside if on surface
    };

    if outer_loop.edges.is_empty() {
        // No edges → untrimmed face, parameter bounds suffice
        return Ok(true);
    }

    // Build UV polygon from loop's ordered corner vertices.
    //
    // We cannot rely on `outer_loop.orientations[i]` alone because some
    // callers (e.g., `create_box_faces` in topology_builder) populate it
    // inconsistently with the actual edge ordering — producing zig-zag
    // polygons when curves are sampled in their intrinsic direction.
    //
    // Instead, walk consecutive edges and use the *shared endpoint* as the
    // next polygon vertex. This matches `extract_cycle_vertices_3d` and is
    // robust to arbitrary `orientations` storage. For boxes with straight
    // line edges, this yields exactly the rectangle's four corners — all
    // that's needed for the planar point-in-polygon test below.
    let mut uv_polygon: Vec<(f64, f64)> = Vec::new();
    let cycle_vertices = extract_cycle_vertices_3d(&outer_loop.edges, model);
    for pt3d in &cycle_vertices {
        if let Ok((eu, ev)) = surface.closest_point(pt3d, *tolerance) {
            uv_polygon.push((eu, ev));
        }
    }

    if uv_polygon.len() < 3 {
        // Not enough boundary points, fall back to parameter bounds
        return Ok(true);
    }

    // Degenerate UV polygon (near-zero area) ⇒ the loop collapsed to a line in
    // parameter space. The canonical case is a **full untrimmed periodic face**
    // (e.g. a closed cylinder/cone/sphere lateral) whose only boundary loop is
    // the seam: every boundary vertex maps to the same `u` (the seam angle), so
    // the polygon is a zero-width sliver and the point-in-polygon test below
    // would reject every point off the seam line — making ray-cast
    // classification miss every crossing of the lateral and misclassify
    // interior points as Outside. Such a face has no real trim in the collapsed
    // direction, so an on-surface point already inside the parameter bounds
    // (verified above) is inside the face.
    let poly_area2 = {
        let mut a = 0.0;
        let n = uv_polygon.len();
        for i in 0..n {
            let (x1, y1) = uv_polygon[i];
            let (x2, y2) = uv_polygon[(i + 1) % n];
            a += x1 * y2 - x2 * y1;
        }
        a.abs() * 0.5
    };
    if poly_area2 < tolerance.distance() * tolerance.distance() {
        return Ok(true);
    }

    // 2D even-odd point-in-polygon test in UV space. EXACT (Slice 2 of the
    // exact-predicates campaign): crossing parity via the shared exact ray
    // cast (`math::exact_predicates::point_in_polygon_2d`).
    Ok(crate::math::point_in_polygon_2d(u, v, &uv_polygon))
}
