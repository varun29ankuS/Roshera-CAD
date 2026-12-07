use super::*;

/// Slice E imprint-merge: build a `FaceIntersection` for two coplanar
/// faces whose outer loops overlap in a proper-crossing configuration.
///
/// The standard `surface_surface_intersection` path returns
/// `CoplanarFaces` for any two faces on the same plane; that is the
/// correct answer at the SURFACE level (the two planes meet everywhere,
/// not along a curve) but useless at the FACE level — the boolean op
/// still needs to split each face along the OTHER face's interior
/// boundary segments.
///
/// This routine produces those cuts:
///   * sub-segments of `face_b`'s outer loop lying inside `face_a` go
///     into `coplanar_curves_a` (cuts for `face_a` only);
///   * sub-segments of `face_a`'s outer loop lying inside `face_b` go
///     into `coplanar_curves_b` (cuts for `face_b` only).
///
/// Downstream the existing pipeline handles the rest:
///   * `split_faces_along_curves` routes each side's per-face cuts to
///     the matching face's cut list (see lines 2257–2277);
///   * `classify_split_faces` tags the resulting overlap sub-face as
///     `OnBoundary` via the existing coincident-boundary detector;
///   * `select_faces_for_operation` resolves Union (keep one copy),
///     Intersect (keep one copy), Difference (drop both) for
///     `OnBoundary` faces.
///
/// The plane frame is taken from `face_a`. The
/// `surface_surface_intersection` short-circuit already proved both
/// planes coincident, so either face's frame is a valid 2D projection
/// for the partition.
///
/// Returns `Ok(Some(_))` on a proper-crossing partition with at least
/// one cut per side, `Ok(None)` when the polygon-clip partition is
/// empty (touching boundary, no proper crossings — nothing to imprint).
/// Surfaces `OperationError::InvalidGeometry` from the polygon-clip
/// degeneracy detector (shared vertex, vertex-on-edge, collinear
/// overlap); the caller in `intersect_faces` wraps these as
/// `CoplanarFaces` to signal a future-extension limit rather than a
/// kernel bug.
pub(super) fn imprint_merge_coplanar_overlap(
    model: &mut BRepModel,
    face_a: FaceId,
    face_b: FaceId,
    tolerance: &Tolerance,
) -> OperationResult<Option<FaceIntersection>> {
    use super::polygon_clip::{self, Point2d};
    use crate::primitives::curve::Line;
    use crate::primitives::surface::Plane;

    // 1. Resolve `face_a`'s plane frame (origin + u_dir + v_dir). Accept
    //    any geometrically planar surface, not just `Plane` — after a
    //    boolean cut the reconstructed cap face may be a RuledSurface
    //    that is planar by construction (matches `PlaneFrame::of_surface`
    //    at lines 3277-3302). The immutable borrow is dropped before any
    //    `model.curves.add` call.
    let (origin, u_dir, v_dir) = {
        let face_data = model
            .faces
            .get(face_a)
            .ok_or_else(|| OperationError::InvalidInput {
                parameter: "face_a".to_string(),
                expected: "valid face ID".to_string(),
                received: format!("{:?}", face_a),
            })?;
        let surface = model.surfaces.get(face_data.surface_id).ok_or_else(|| {
            OperationError::InvalidInput {
                parameter: "surface_a_id".to_string(),
                expected: "valid surface ID".to_string(),
                received: format!("{:?}", face_data.surface_id),
            }
        })?;
        if let Some(plane) = surface.as_any().downcast_ref::<Plane>() {
            (plane.origin, plane.u_dir, plane.v_dir)
        } else if surface.is_planar(*tolerance) {
            let eval = surface.evaluate_full(0.0, 0.0).map_err(|e| {
                OperationError::InternalError(format!(
                    "imprint_merge_coplanar_overlap: face {face_a:?} surface evaluate_full failed: {e:?}",
                ))
            })?;
            let normal = eval.normal;
            let helper = if normal.x.abs() < 0.9 {
                Vector3::X
            } else {
                Vector3::Y
            };
            let u_dir = normal.cross(&helper).normalize().map_err(|e| {
                OperationError::InternalError(format!(
                    "imprint_merge_coplanar_overlap: face {face_a:?} u_dir basis build failed: {e:?}",
                ))
            })?;
            let v_dir = normal.cross(&u_dir).normalize().map_err(|e| {
                OperationError::InternalError(format!(
                    "imprint_merge_coplanar_overlap: face {face_a:?} v_dir basis build failed: {e:?}",
                ))
            })?;
            (eval.position, u_dir, v_dir)
        } else {
            // The coplanar branch only fires once `surface_surface_intersection`
            // has classified the pair as coincident planes. Arriving here
            // with a non-planar surface means broken kernel state.
            return Err(OperationError::InternalError(format!(
                "imprint_merge_coplanar_overlap: face {face_a:?} is not planar (type {:?})",
                surface.surface_type()
            )));
        }
    };

    // 2. Project both faces' outer loops into the (u, v) frame.
    let project = |p: Point3| -> (f64, f64) {
        let d = p - origin;
        (d.dot(&u_dir), d.dot(&v_dir))
    };

    // 2a. EXACT partition when either outline carries a circular edge
    //     (kernel round 2, 2026-12-05: CADGenBench 101 K1-stacked / K4).
    //
    //     The sampled partition below clips 16-chord polygons. A cut that
    //     follows a sampled arc lifts as a chain of chords (a D-ledge's arc
    //     outline imprinted as straight segments into the base cap, which
    //     then never meets the ledge's circular wall edges), and a cut that
    //     ENDS where two arcs cross ends on a chord, off both circles by the
    //     sagitta (two coplanar cylinder caps: the figure-8's rims never
    //     reached the walls' intersection lines). Here every boundary edge
    //     is the exact line or arc, crossings are solved in closed form, and
    //     each piece inside the other face lifts as the exact line or sub-arc
    //     of its own edge. Outlines with any other edge kind keep the sampled
    //     path; all-line outlines are already exact there.
    if let (Some(exact_a), Some(exact_b)) = (
        exact_face_boundary_2d(model, face_a, &project),
        exact_face_boundary_2d(model, face_b, &project),
    ) {
        let curved = |b: &[ExactEdge2d]| b.iter().any(|e| matches!(e, ExactEdge2d::Arc { .. }));
        let tol = tolerance.distance();
        // No piece of either outline strictly inside the other: coincident
        // outlines (a cylinder's cap on an equal cone base) or a touch. The
        // sampled path below keeps its established handling of those --
        // the exact path only takes the cases where an outline CROSSES or
        // NESTS in the other, which is where the sampled cuts were wrong.
        // A face's HOLES bound it too: the rim of a bore in one face that lies
        // on the other face is a cut of that other face. (A boss standing flush
        // under a bored plate: the bore's rim splits the boss's top disc into
        // the part facing the bore, which stays, and the ring against the
        // plate, which goes. Read from the outer loops only, the disc stayed
        // whole and the bore's rim had no face across from its wall.) A hole
        // with an edge that is neither a line nor an arc leaves holes out, as
        // before.
        let holes_a = exact_hole_boundaries_2d(model, face_a, &project).unwrap_or_default();
        let holes_b = exact_hole_boundaries_2d(model, face_b, &project).unwrap_or_default();
        let pieces_inside =
            |of: &[ExactEdge2d], holes: &[Vec<ExactEdge2d>], region: &[ExactEdge2d]| {
                let mut out = exact_pieces_inside(of, region, tol);
                for hole in holes {
                    out.extend(exact_pieces_inside(hole, region, tol));
                }
                out
            };
        let exact_pieces = (curved(&exact_a) || curved(&exact_b))
            .then(|| {
                (
                    pieces_inside(&exact_b, &holes_b, &exact_a),
                    pieces_inside(&exact_a, &holes_a, &exact_b),
                )
            })
            .filter(|(b_in_a, a_in_b)| !b_in_a.is_empty() || !a_in_b.is_empty());
        if let Some((b_inside_a, a_inside_b)) = exact_pieces {
            let lift = |p: (f64, f64)| -> Point3 { origin + u_dir * p.0 + v_dir * p.1 };
            let plane_n = {
                let n = u_dir.cross(&v_dir);
                n.normalize().unwrap_or(n)
            };
            let lift_piece = |piece: &ExactEdge2d| -> Box<dyn crate::primitives::curve::Curve> {
                match *piece {
                    ExactEdge2d::Seg { a, b } => Box::new(Line::new(lift(a), lift(b))),
                    ExactEdge2d::Arc {
                        center,
                        radius,
                        start,
                        sweep,
                    } => {
                        // A positive sweep from whichever end makes it CCW
                        // (`Arc::contains_angle` assumes one), in the frame
                        // whose x axis is `u_dir`, so the 2D angles are the
                        // arc's own.
                        let (start_angle, sweep_angle) = if sweep >= 0.0 {
                            (start, sweep)
                        } else {
                            (start + sweep, -sweep)
                        };
                        Box::new(crate::primitives::curve::Arc {
                            center: lift(center),
                            normal: plane_n,
                            x_axis: u_dir,
                            radius,
                            start_angle,
                            sweep_angle,
                            range: crate::primitives::curve::ParameterRange::unit(),
                        })
                    }
                }
            };
            let mut coplanar_curves_a: Vec<IntersectionCurve> = Vec::new();
            for piece in &b_inside_a {
                let curve_id = model.curves.add(lift_piece(piece));
                coplanar_curves_a.push(IntersectionCurve {
                    curve_id,
                    crossings: Vec::new(),
                });
            }
            let mut coplanar_curves_b: Vec<IntersectionCurve> = Vec::new();
            for piece in &a_inside_b {
                let curve_id = model.curves.add(lift_piece(piece));
                coplanar_curves_b.push(IntersectionCurve {
                    curve_id,
                    crossings: Vec::new(),
                });
            }
            return Ok(Some(FaceIntersection {
                face_a_id: face_a,
                face_b_id: face_b,
                curves: Vec::new(),
                coplanar_curves_a,
                coplanar_curves_b,
            }));
        }
    }

    let poly_a_raw = face_outer_polyline_2d(model, face_a, &project)?;
    let poly_b_raw = face_outer_polyline_2d(model, face_b, &project)?;
    if poly_a_raw.len() < 3 || poly_b_raw.len() < 3 {
        // Degenerate face — partition cannot proceed. Surface as
        // InvalidGeometry; the caller rewraps as CoplanarFaces.
        return Err(OperationError::InvalidGeometry(format!(
            "coplanar imprint-merge requires ≥3-vertex polylines (face_a={}, face_b={})",
            poly_a_raw.len(),
            poly_b_raw.len(),
        )));
    }

    // 3. Convert to polygon_clip's Point2d and partition each polygon's
    //    boundary by the other's interior.
    let poly_a: Vec<Point2d> = poly_a_raw
        .iter()
        .map(|&(x, y)| Point2d::new(x, y))
        .collect();
    let poly_b: Vec<Point2d> = poly_b_raw
        .iter()
        .map(|&(x, y)| Point2d::new(x, y))
        .collect();
    let partition = polygon_clip::partition_boundaries(&poly_a, &poly_b, tolerance)?;

    // 3b. Analytic circle override for a CAP DISK coplanar partner.
    //
    // `partition_boundaries` clips against the TESSELLATED inscribed polygon of
    // each face (`face_outer_polyline_2d` samples a circle into 16 chords). When
    // one coplanar face is a cap disk (circular boundary), the other face's edges
    // are therefore clipped to a polygon strictly INSIDE the true circle, so the
    // cut segments end at r·cos(π/16) < r — they float free of the disk's
    // analytic boundary and never T-split it, leaving the cap unpartitioned (the
    // #81 coincident-cap Union loses its petals). Re-clip the OTHER face's edges
    // against the analytic circle so the cut ends land exactly on the disk's
    // boundary. Untouched when neither face is a disk (the all-polygon case the
    // tessellated clip already handles exactly).
    let circle_a = face_boundary_circle_2d(model, face_a, &project);
    let circle_b = face_boundary_circle_2d(model, face_b, &project);
    let b_inside_a = match &circle_a {
        Some((ca, ra)) => clip_polygon_edges_to_circle(&poly_b, *ca, *ra),
        None => partition.b_inside_a.clone(),
    };
    let a_inside_b = match &circle_b {
        Some((cb, rb)) => clip_polygon_edges_to_circle(&poly_a, *cb, *rb),
        None => partition.a_inside_b.clone(),
    };

    // 4. Lift each 2D segment back to a 3D curve on the shared plane,
    //    register it as a model curve, and tag it for the face it cuts.
    //    Per-face routing: B's boundary inside A cuts FACE A (= cuts_a);
    //    A's boundary inside B cuts FACE B (= cuts_b).
    //
    //    A segment that is a sampled chord of the SOURCE face's analytic
    //    boundary circle (both endpoints on the circle) lifts as the TRUE
    //    ARC of that circle, not the chord. The downstream position-weld
    //    discriminates same-endpoint edges by geometric midpoint, so a
    //    chord-lifted hole rim can never reconcile with the partner body's
    //    analytic arc rim — a coplanar cap (cylinder cap on a box face)
    //    left 2×16 coincident-endpoint Line/Circle chains all single-use
    //    (open), plus the chord-vs-arc sagitta volume error. Clip-created
    //    endpoints (off the source circle) keep the chord lift.
    let lift = |p: Point2d| -> Point3 { origin + u_dir * p.x + v_dir * p.y };
    let plane_n = {
        let n = u_dir.cross(&v_dir);
        n.normalize().unwrap_or(n)
    };
    let lift_curve = |s: Point2d,
                      e: Point2d,
                      source_circle: &Option<(Point2d, f64)>|
     -> Box<dyn crate::primitives::curve::Curve> {
        if let Some((c2, r)) = source_circle {
            let tol_d = tolerance.distance();
            let on_circle = |p: &Point2d| {
                let d = ((p.x - c2.x).powi(2) + (p.y - c2.y).powi(2)).sqrt();
                (d - r).abs() <= tol_d
            };
            if on_circle(&s) && on_circle(&e) {
                let a_s = (s.y - c2.y).atan2(s.x - c2.x);
                let a_e = (e.y - c2.y).atan2(e.x - c2.x);
                let mut sweep = a_e - a_s;
                while sweep > std::f64::consts::PI {
                    sweep -= 2.0 * std::f64::consts::PI;
                }
                while sweep <= -std::f64::consts::PI {
                    sweep += 2.0 * std::f64::consts::PI;
                }
                // Shortest-way arc; sampled chords are well under π. Keep a
                // positive sweep (Arc::contains_angle assumes one) by
                // starting at whichever endpoint makes the sweep CCW.
                let (start_angle, sweep_angle) = if sweep >= 0.0 {
                    (a_s, sweep)
                } else {
                    (a_e, -sweep)
                };
                if sweep_angle > 1e-12 {
                    let arc = crate::primitives::curve::Arc {
                        center: lift(*c2),
                        normal: plane_n,
                        // x_axis = the projection frame's u axis, so the 2D
                        // atan2 angles above are exactly the arc's angles.
                        x_axis: u_dir,
                        radius: *r,
                        start_angle,
                        sweep_angle,
                        range: crate::primitives::curve::ParameterRange::unit(),
                    };
                    return Box::new(arc);
                }
            }
        }
        Box::new(Line::new(lift(s), lift(e)))
    };

    let mut coplanar_curves_a: Vec<IntersectionCurve> = Vec::new();
    for (s, e) in &b_inside_a {
        let curve_id = model.curves.add(lift_curve(*s, *e, &circle_b));
        coplanar_curves_a.push(IntersectionCurve {
            curve_id,
            crossings: Vec::new(),
        });
    }
    let mut coplanar_curves_b: Vec<IntersectionCurve> = Vec::new();
    for (s, e) in &a_inside_b {
        let curve_id = model.curves.add(lift_curve(*s, *e, &circle_a));
        coplanar_curves_b.push(IntersectionCurve {
            curve_id,
            crossings: Vec::new(),
        });
    }

    if coplanar_curves_a.is_empty() && coplanar_curves_b.is_empty() {
        // Polygons touched but did not properly cross (e.g. corner
        // contact). Nothing to imprint — report "no intersection"
        // rather than a phantom `FaceIntersection` with empty cuts.
        return Ok(None);
    }

    Ok(Some(FaceIntersection {
        face_a_id: face_a,
        face_b_id: face_b,
        curves: Vec::new(),
        coplanar_curves_a,
        coplanar_curves_b,
    }))
}

/// If `face`'s outer boundary is a single circle (a cap disk) — or arcs of one
/// and the same circle — return its centre and radius in the 2D `project`ed
/// frame. The projection is orthonormal in the face's plane, so the circle's
/// radius is preserved. `None` when any boundary edge is not a circular arc, or
/// the arcs belong to different circles (→ not a simple disk; caller keeps the
/// tessellated clip).
fn face_boundary_circle_2d(
    model: &BRepModel,
    face_id: FaceId,
    project: &impl Fn(Point3) -> (f64, f64),
) -> Option<(super::polygon_clip::Point2d, f64)> {
    use crate::primitives::curve::Circle;
    let face = model.faces.get(face_id)?;
    let lp = model.loops.get(face.outer_loop)?;
    if lp.edges.is_empty() {
        return None;
    }
    let mut center3: Option<Point3> = None;
    let mut radius = 0.0_f64;
    for &eid in &lp.edges {
        let edge = model.edges.get(eid)?;
        let curve = model.curves.get(edge.curve_id)?;
        let circ = curve.as_any().downcast_ref::<Circle>()?;
        match center3 {
            None => {
                center3 = Some(circ.center());
                radius = circ.radius();
            }
            Some(c) => {
                if (circ.center() - c).magnitude() > 1.0e-9
                    || (circ.radius() - radius).abs() > 1.0e-9
                {
                    return None;
                }
            }
        }
    }
    let (cx, cy) = project(center3?);
    Some((super::polygon_clip::Point2d::new(cx, cy), radius))
}

/// Clip each edge of the closed polygon `poly` to the INTERIOR of the analytic
/// circle (`center`, `radius`), returning the inside sub-segments with endpoints
/// landing exactly on the circle wherever an edge crosses it. Used to imprint a
/// coplanar partner's boundary onto a cap disk against the disk's TRUE boundary
/// (not its tessellated inscribed polygon), so the cut chords reach the disk
/// edge and can partition it.
fn clip_polygon_edges_to_circle(
    poly: &[super::polygon_clip::Point2d],
    center: super::polygon_clip::Point2d,
    radius: f64,
) -> Vec<(super::polygon_clip::Point2d, super::polygon_clip::Point2d)> {
    use super::polygon_clip::Point2d;
    let n = poly.len();
    let r2 = radius * radius;
    let mut out: Vec<(Point2d, Point2d)> = Vec::new();
    for i in 0..n {
        let p0 = poly[i];
        let p1 = poly[(i + 1) % n];
        let dx = p1.x - p0.x;
        let dy = p1.y - p0.y;
        // Solve |p0 + t·d − center|² = r² for t; the segment is INSIDE the
        // circle on the interval between the two roots (the quadratic opens
        // upward and is negative inside).
        let a = dx * dx + dy * dy;
        if a < 1.0e-18 {
            continue;
        }
        let fx = p0.x - center.x;
        let fy = p0.y - center.y;
        let b = 2.0 * (fx * dx + fy * dy);
        let c = fx * fx + fy * fy - r2;
        let disc = b * b - 4.0 * a * c;
        if disc <= 0.0 {
            continue; // edge misses (or grazes) the circle → no interior chord
        }
        let sq = disc.sqrt();
        let t_lo = ((-b - sq) / (2.0 * a)).max(0.0);
        let t_hi = ((-b + sq) / (2.0 * a)).min(1.0);
        if t_hi - t_lo <= 1.0e-9 {
            continue; // no meaningful portion of this edge lies inside
        }
        let s = Point2d::new(p0.x + t_lo * dx, p0.y + t_lo * dy);
        let e = Point2d::new(p0.x + t_hi * dx, p0.y + t_hi * dy);
        out.push((s, e));
    }
    out
}
