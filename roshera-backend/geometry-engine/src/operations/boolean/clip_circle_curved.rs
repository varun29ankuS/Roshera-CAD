use super::*;

/// Outcome of clipping a closed cutting circle to a planar face.
///
/// Unlike a straight line (one interval), a circle can yield no overlap,
/// the full circle, or an angular sub-arc. Multi-arc results (a circle
/// crossing the polygon boundary 4+ times) are not represented here —
/// they fall through `NotApplicable` and the caller passes the original
/// curve unchanged for downstream DCEL face splitting.
#[derive(Debug)]
pub(super) enum CircleClipOutcome {
    /// Cutting circle does not enter the face's trim region.
    Misses,
    /// Full circle lies inside the face — no trimming required.
    Full,
    /// Trimmed to an arc of `sweep_angle` radians starting at `start_angle`.
    /// Angles measured in the circle's intrinsic frame
    /// (`x_axis_3d = (P(0) - C)/r`, `y_axis_3d = (P(0.25) - C)/r`).
    Arc { start_angle: f64, sweep_angle: f64 },
    /// Face is non-planar, has non-line boundaries, the circle is not
    /// coplanar, or the intersection is too complex (4+ boundary crossings).
    /// Caller should pass the cutting curve through unchanged.
    NotApplicable,
}

/// Clip a Circle cutting curve against a Cylinder face's parametric extent.
///
/// The cutting circles produced by perpendicular plane-cylinder
/// intersections wrap the cylinder once. Their geometric configuration
/// (center on axis, normal aligned with axis, radius = cylinder.radius)
/// makes the clip reduce to two scalar tests:
///
///   1. Axial position of the circle's center must lie within the
///      cylinder's `height_limits` (else `Misses` — the cutting plane
///      missed the finite cylinder vertically).
///   2. For full-revolution cylinder faces (`angle_limits = None`),
///      the entire circle is preserved (`Full`). For partial-revolution
///      faces we return `NotApplicable` — angular interval intersection
///      between the circle's intrinsic frame and the cylinder's
///      `angle_limits` requires aligning the two frames, which the
///      DCEL splitter handles correctly downstream.
///
/// Tier-3 booleans (box minus tall cylinder where the box plane sits
/// above the cylinder cap) previously fell through here and produced a
/// dangling cutting curve; this clipper drops it as `Misses`.
pub(super) fn clip_circle_to_cylindrical_face(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<CircleClipOutcome> {
    use crate::primitives::surface::Cylinder;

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

    if surface.surface_type() != SurfaceType::Cylinder {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    let cyl = match surface.as_any().downcast_ref::<Cylinder>() {
        Some(c) => c,
        None => return Ok(CircleClipOutcome::NotApplicable),
    };

    // Geometric coherence checks — the cutting circle must be the
    // canonical perpendicular plane-cylinder intersection, else the
    // analytical test is not valid.
    let normal_alignment = circle.normal().dot(&cyl.axis).abs();
    if (1.0 - normal_alignment) > 1e-9 {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    let center_offset = circle.center() - cyl.origin;
    let axial_pos = center_offset.dot(&cyl.axis);
    let radial = center_offset - cyl.axis * axial_pos;
    if radial.magnitude() > tolerance.distance() {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    if (circle.radius() - cyl.radius).abs() > tolerance.distance() {
        return Ok(CircleClipOutcome::NotApplicable);
    }

    // Axial-extent test — the dominant Tier-3 win.
    if let Some([h_lo, h_hi]) = cyl.height_limits {
        let tol = tolerance.distance();
        if axial_pos < h_lo - tol || axial_pos > h_hi + tol {
            return Ok(CircleClipOutcome::Misses);
        }
    }

    // Angular extent. A full-revolution lateral surface preserves the
    // circle entirely. A PARTIAL one — the wall an extruded arc makes,
    // `angle_limits = [a0, a1]` — carries only the arc of the circle that
    // lies on it. Answering anything wider here is the NIST CTC 01 phantom:
    // `NotApplicable` paired with a planar `Full` kept the whole 360° circle,
    // and its half off the wall was imprinted on the planar cap.
    //
    // The face's extent is read off its TRIMMING LOOP, not only the
    // surface's `angle_limits`: a boolean that trims a full cylinder (a
    // cylinder ∩ box "D-plate", K1 of the CADGenBench 101 run) leaves
    // partial faces on a surface whose `angle_limits` is still `None`.
    match cylinder_face_angular_extent(model, face_id, cyl, tolerance) {
        FaceAngularExtent::Full => Ok(CircleClipOutcome::Full),
        FaceAngularExtent::Arc { start, span } => Ok(partial_cylinder_circle_arc(
            circle,
            cyl,
            start,
            start + span,
            tolerance,
        )),
        // The loop could not be read: fall back on the surface's own trim.
        FaceAngularExtent::Unknown => match cyl.angle_limits {
            None => Ok(CircleClipOutcome::Full),
            Some([a0, a1]) => Ok(partial_cylinder_circle_arc(circle, cyl, a0, a1, tolerance)),
        },
    }
}

/// COMPATIBILITY RULE `cut_ends_on_cylinder_seam` (boolean rebuild slice 1;
/// to be removed by the cylinder slice of the rebuild).
///
/// True when `face_id` is a FULL-revolution cylinder lateral and some end of
/// one of `arcs` (pieces of `circle`, `(start, sweep)` in its intrinsic
/// frame) lies on that lateral's seam generator, within the distance
/// tolerance.
///
/// Why it exists: the lateral's chart walk cannot node a cut that ends ON
/// its seam. An arc imprinted from a planar face that ends on the seam
/// (f2 of `boolean_bracket_robustness`: a boss whose axis lies in the base's
/// top plane, so that plane meets the lateral along the seam) leaves a
/// region that walks the seam edge twice, and the union comes out open. The
/// retired planar circle clipper passed such circles through WHOLE (by a
/// miscount of its crossings), and a whole ring bands the lateral cleanly.
/// Until the cylinder splitters node seam-ending cuts, the caller passes
/// the whole circle in exactly this case; every other cylinder partner keeps
/// the exact arcs.
pub(super) fn cut_ends_on_cylinder_seam(
    circle: &crate::primitives::curve::Circle,
    arcs: &[(f64, f64)],
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> bool {
    use crate::primitives::surface::Cylinder;
    let Some(cyl) = model
        .faces
        .get(face_id)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .and_then(|s| s.as_any().downcast_ref::<Cylinder>())
    else {
        return false;
    };
    if cylinder_face_angular_extent(model, face_id, cyl, tolerance) != FaceAngularExtent::Full {
        return false;
    }
    let tau = std::f64::consts::TAU;
    let y_dir = cyl.axis.cross(&cyl.ref_dir);
    let on_seam = |p: Point3| -> bool {
        let d = p - cyl.origin;
        let angle = d.dot(&y_dir).atan2(d.dot(&cyl.ref_dir)).rem_euclid(tau);
        angle.min(tau - angle) * cyl.radius <= tolerance.distance()
    };
    arcs.iter().any(|&(start, sweep)| {
        [start, start + sweep].into_iter().any(|angle| {
            circle
                .evaluate((angle / tau).rem_euclid(1.0))
                .is_ok_and(|cp| on_seam(cp.position))
        })
    })
}

/// The angular extent of a cylindrical face about its surface's axis.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FaceAngularExtent {
    /// The face goes all the way round.
    Full,
    /// The face covers one arc of angles, `[start, start + span]` in the
    /// cylinder's `u` (measured from `ref_dir` about `axis`).
    Arc { start: f64, span: f64 },
    /// The loop could not be read, or it covers several separate arcs.
    Unknown,
}

/// Read a cylindrical face's angular extent off its trimming loop(s).
///
/// Every boundary edge is sampled (64 steps, each well under π of turn) and
/// each step's short angular arc about the axis is unioned: an arc edge
/// covers the angles it sweeps, a line parallel to the axis covers one
/// angle. The union is exact for the strips booleans and extrusions make,
/// whatever the surface's own `angle_limits` say — a face going all the way
/// round (rim circles) covers 2π, a D-plate's curved end covers its arc.
fn cylinder_face_angular_extent(
    model: &BRepModel,
    face_id: FaceId,
    cyl: &crate::primitives::surface::Cylinder,
    tolerance: &Tolerance,
) -> FaceAngularExtent {
    const STEPS: usize = 64;
    let tau = std::f64::consts::TAU;
    let Ok(boundary) = get_face_boundary_edges(model, face_id) else {
        return FaceAngularExtent::Unknown;
    };
    if boundary.is_empty() {
        return FaceAngularExtent::Unknown;
    }
    let y_dir = cyl.axis.cross(&cyl.ref_dir);
    let angle_of = |p: Point3| -> Option<f64> {
        let d = p - cyl.origin;
        let (x, y) = (d.dot(&cyl.ref_dir), d.dot(&y_dir));
        // A point on the axis has no angle (never on a cylinder face).
        (x.hypot(y) > 1e-9 * cyl.radius.max(1.0)).then(|| y.atan2(x).rem_euclid(tau))
    };
    // Covered arcs, each (start in [0, 2π), length).
    let mut covered: Vec<(f64, f64)> = Vec::new();
    for &(edge_id, _) in &boundary {
        let Some(edge) = model.edges.get(edge_id) else {
            return FaceAngularExtent::Unknown;
        };
        let mut prev: Option<f64> = None;
        for k in 0..=STEPS {
            let Ok(p) = edge.evaluate(k as f64 / STEPS as f64, &model.curves) else {
                return FaceAngularExtent::Unknown;
            };
            let Some(a) = angle_of(p) else {
                return FaceAngularExtent::Unknown;
            };
            match prev {
                None => covered.push((a, 0.0)),
                Some(b) => {
                    // The short way from b to a (each step turns < π).
                    let delta =
                        (a - b + std::f64::consts::PI).rem_euclid(tau) - std::f64::consts::PI;
                    if delta >= 0.0 {
                        covered.push((b, delta));
                    } else {
                        covered.push((a, -delta));
                    }
                }
            }
            prev = Some(a);
        }
    }
    // Union on the circle: sort by start, merge overlaps, then join the
    // last arc to the first across 2π.
    covered.sort_by(|p, q| p.0.partial_cmp(&q.0).unwrap_or(std::cmp::Ordering::Equal));
    // Two covered arcs whose ends lie within the distance tolerance on this
    // radius are one arc. A boolean's vertices sit up to the weld distance
    // off the exact geometry, so an arc edge's end and the generator line
    // that meets it can read a few 1e-9 rad apart. Joining only at 1e-9 rad
    // split such a face into three arcs, the extent fell back to `Full`, and
    // the whole rim circle was imprinted on the planar partner (K5-C: a
    // D-plate minus a cavity notched by an r18 cylinder, 192 open edges).
    let join = tolerance.distance() / cyl.radius.max(tolerance.distance());
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (s, len) in covered {
        if let Some(last) = merged.last_mut() {
            let end = last.0 + last.1;
            if s <= end + join {
                last.1 = last.1.max(s + len - last.0);
                continue;
            }
        }
        merged.push((s, len));
    }
    if merged.len() > 1 {
        let (first_s, first_len) = merged[0];
        if let Some(last) = merged.last_mut() {
            if last.0 + last.1 >= first_s + tau - join {
                // The last arc runs over 2π into the first: one arc.
                last.1 = (first_s + tau + first_len - last.0).max(last.1);
                merged.remove(0);
            }
        }
    }
    match merged.as_slice() {
        [(_, span)] if *span >= tau - join => FaceAngularExtent::Full,
        [(start, span)] => FaceAngularExtent::Arc {
            start: *start,
            span: *span,
        },
        _ => FaceAngularExtent::Unknown,
    }
}

/// The arc of `circle` (the canonical perpendicular plane-cylinder circle,
/// already checked coherent with `cyl`) lying on the cylinder's angular trim
/// `[a0, a1]`, in the circle's INTRINSIC frame — the frame
/// [`CircleClipOutcome::Arc`] is measured in.
///
/// The two frames differ. The cylinder measures `u` from its seam-aligned
/// `ref_dir` about `axis` (`d(u) = cos u·ref_dir + sin u·(axis × ref_dir)`);
/// the circle measures from its own `x_axis` about its own normal, which can
/// point either way along the axis. Each trim end is mapped to a circle angle
/// through its 3D direction, and the trim's midpoint decides which of the two
/// arcs between those ends is the trim — so a reversed normal and an arc that
/// crosses the circle's 0/2π cut are both exact. The sweep is the trim's own
/// `a1 − a0`.
fn partial_cylinder_circle_arc(
    circle: &crate::primitives::curve::Circle,
    cyl: &crate::primitives::surface::Cylinder,
    a0: f64,
    a1: f64,
    tolerance: &Tolerance,
) -> CircleClipOutcome {
    let tau = std::f64::consts::TAU;
    let span = a1 - a0;
    let radius = circle.radius();
    let eps = (tolerance.distance() / radius.max(tolerance.distance())).max(1e-12);
    if !span.is_finite() || span <= eps {
        // A degenerate trim: nothing here to keep or to measure against.
        return CircleClipOutcome::NotApplicable;
    }
    if span >= tau - eps {
        return CircleClipOutcome::Full;
    }
    let center = circle.center();
    let (Ok(p_zero), Ok(p_quarter)) = (circle.evaluate(0.0), circle.evaluate(0.25)) else {
        return CircleClipOutcome::NotApplicable;
    };
    let inv_r = 1.0 / radius;
    let x_axis = (p_zero.position - center) * inv_r;
    let y_axis = (p_quarter.position - center) * inv_r;
    let y_dir = cyl.axis.cross(&cyl.ref_dir);
    let circle_angle = |u: f64| -> f64 {
        let d = cyl.ref_dir * u.cos() + y_dir * u.sin();
        d.dot(&y_axis).atan2(d.dot(&x_axis)).rem_euclid(tau)
    };
    let (phi0, phi1, phi_mid) = (
        circle_angle(a0),
        circle_angle(a1),
        circle_angle(0.5 * (a0 + a1)),
    );
    // Counter-clockwise (in the circle's frame) from phi0: does the trim's
    // midpoint come before phi1? Then the circle runs with the cylinder and
    // the arc starts at phi0; otherwise it runs against it and starts at phi1.
    let ccw_to_end = (phi1 - phi0).rem_euclid(tau);
    let ccw_to_mid = (phi_mid - phi0).rem_euclid(tau);
    let start_angle = if ccw_to_mid < ccw_to_end { phi0 } else { phi1 };
    CircleClipOutcome::Arc {
        start_angle,
        sweep_angle: span,
    }
}

/// Every overlap of two arcs of one circle, each `(start, sweep)` in the
/// circle's intrinsic frame with `0 < sweep ≤ 2π`, as arcs
/// `(start, sweep)`. Overlaps no longer than `eps` radians are dropped.
/// Two arcs can overlap in two separate pieces (each reaching round into
/// the other's far end); both are returned.
pub(super) fn circle_arc_overlaps(a: (f64, f64), b: (f64, f64), eps: f64) -> Vec<(f64, f64)> {
    let tau = std::f64::consts::TAU;
    let (sa, wa) = (a.0.rem_euclid(tau), a.1.min(tau));
    // B in A-local angles: A = [0, wa]; B starts at d and may wrap, so
    // intersect both copies [d, d + wb] and [d − 2π, d + wb − 2π].
    let d = (b.0 - sa).rem_euclid(tau);
    let wb = b.1.min(tau);
    let mut pieces = Vec::new();
    for shift in [0.0, -tau] {
        let lo = (d + shift).max(0.0);
        let hi = (d + shift + wb).min(wa);
        if hi - lo > eps {
            pieces.push(((sa + lo).rem_euclid(tau), hi - lo));
        }
    }
    pieces
}

/// Clip a Circle cutting curve against a Sphere face's parametric extent.
///
/// Cutting circles from plane-sphere intersections lie in a plane
/// perpendicular to `(plane_origin - sphere.center)` and have radius
/// `sqrt(R² - d²)` where `d` is the plane-to-center distance. For a
/// full sphere face (`u_range = [0, 2π]`, `v_range = [-π/2, π/2]`),
/// the entire circle lies on the surface — `Full`. Partial spherical
/// patches defer to the DCEL.
///
/// Validity test: the circle's center must lie *inside* the sphere
/// (it does, by construction — the center is the perpendicular foot
/// of the cutting plane onto the sphere center) and the circle's
/// radius must satisfy `r² + d² = R²` to within tolerance.
pub(super) fn clip_circle_to_spherical_face(
    circle: &crate::primitives::curve::Circle,
    face_id: FaceId,
    model: &BRepModel,
    tolerance: &Tolerance,
) -> OperationResult<CircleClipOutcome> {
    use crate::primitives::surface::Sphere;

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

    if surface.surface_type() != SurfaceType::Sphere {
        return Ok(CircleClipOutcome::NotApplicable);
    }
    let sphere = match surface.as_any().downcast_ref::<Sphere>() {
        Some(s) => s,
        None => return Ok(CircleClipOutcome::NotApplicable),
    };

    // Coherence: r² + d² = R²  where d = |center - sphere.center|.
    let d_vec = circle.center() - sphere.center;
    let d_sq = d_vec.magnitude_squared();
    let r = circle.radius();
    let r_sq = r * r;
    let big_r_sq = sphere.radius * sphere.radius;
    let tol = tolerance.distance().max(1e-9) * sphere.radius.max(1.0);
    if (r_sq + d_sq - big_r_sq).abs() > tol {
        return Ok(CircleClipOutcome::NotApplicable);
    }

    // Full sphere — preserve circle. Partial spherical patches defer.
    if sphere.param_limits.is_none() {
        Ok(CircleClipOutcome::Full)
    } else {
        Ok(CircleClipOutcome::NotApplicable)
    }
}
