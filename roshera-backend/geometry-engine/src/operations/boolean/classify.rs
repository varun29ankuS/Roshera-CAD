use super::*;

/// Classify split faces relative to the other solid.
///
/// `face.from_solid` is trusted: it was set at split time from the
/// `FaceIntersection::{face_a_id, face_b_id}` mapping (see
/// `split_faces_along_curves`). The test solid is simply "the other one".
/// We do NOT re-derive origin by searching each solid's current face list —
/// after splitting, new face IDs may be absent from either shell, which
/// caused mis-attribution and bbox violations in the result (task #48).
pub(super) fn classify_split_faces(
    model: &BRepModel,
    split_faces: &[SplitFace],
    solid_a: SolidId,
    solid_b: SolidId,
    options: &BooleanOptions,
) -> OperationResult<Vec<SplitFace>> {
    let mut classified = Vec::new();

    for face in split_faces {
        let mut classified_face = face.clone();

        let test_solid = if face.from_solid == solid_a {
            solid_b
        } else if face.from_solid == solid_b {
            solid_a
        } else {
            // Should never happen: split faces are always produced from one
            // of the two operands. Surface a loud error rather than silently
            // classifying against the wrong reference.
            return Err(OperationError::InvalidInput {
                parameter: "SplitFace::from_solid".to_string(),
                expected: format!("solid_a ({solid_a}) or solid_b ({solid_b})"),
                received: format!("{}", face.from_solid),
            });
        };

        classified_face.classification =
            classify_face_relative_to_solid(model, face, test_solid, &options.common.tolerance)?;

        let surf_kind = model
            .surfaces
            .get(face.surface)
            .map(|s| format!("{:?}", s.surface_type()))
            .unwrap_or_else(|| "?".into());
        tracing::debug!(
            target: "geometry_engine::boolean",
            "classify: orig={} surf={} type={} from_solid={} → {:?}",
            face.original_face,
            face.surface,
            surf_kind,
            face.from_solid,
            classified_face.classification,
        );

        classified.push(classified_face);
    }

    Ok(classified)
}

/// Classify a face relative to a solid using multi-ray majority vote.
///
/// A single ray can give wrong results if it passes through an edge or vertex.
/// Using 3 non-aligned directions and taking the majority vote is robust.
/// Analytic point-in-solid membership for a solid that is a SINGLE torus face.
/// The ray-cast classifier is unreliable against a torus (ray↔torus is a quartic
/// whose roots are numerically delicate), which mis-classifies the box-wall
/// disk fragments of a rim poke (a disk-centre point is the tube centre, deep
/// inside, yet ray-casts as Outside). The implicit test
/// `(√(x²+y²)−R)² + z² ⪋ r²` in the torus frame is exact. `None` ⇒ the solid is
/// not a lone torus, so the caller falls through to the ray-cast.
fn point_inside_torus_solid(
    model: &BRepModel,
    solid: SolidId,
    p: &Point3,
    tolerance: &Tolerance,
) -> Option<FaceClassification> {
    let faces = get_solid_faces(model, solid).ok()?;
    if faces.len() != 1 {
        return None;
    }
    let face = model.faces.get(faces[0])?;
    let surface = model.surfaces.get(face.surface_id)?;
    let torus = surface
        .as_any()
        .downcast_ref::<crate::primitives::surface::Torus>()?;
    let rel = *p - torus.center;
    let z = rel.dot(&torus.axis);
    let rho = (rel - torus.axis * z).magnitude();
    let q = rho - torus.major_radius;
    let f = q * q + z * z - torus.minor_radius * torus.minor_radius;
    let band = tolerance.distance() * torus.minor_radius.max(1.0);
    Some(if f.abs() <= band {
        FaceClassification::OnBoundary
    } else if f < 0.0 {
        FaceClassification::Inside
    } else {
        FaceClassification::Outside
    })
}

/// Exact analytic point-membership for a solid that is a SINGLE sphere face.
/// The ray-cast classifier is numerically borderline for a point lying just
/// outside the sphere (a corner-poke box-corner sliver sits only ~0.02 beyond
/// the surface), so its majority vote flickers Inside/Outside run-to-run,
/// leaving the Boolean non-deterministic. `|p − centre|² ⪋ r²` is exact and
/// stable. `None` ⇒ not a lone sphere, so the caller falls through.
fn point_inside_sphere_solid(
    model: &BRepModel,
    solid: SolidId,
    p: &Point3,
    tolerance: &Tolerance,
) -> Option<FaceClassification> {
    use crate::primitives::surface::Sphere;
    let faces = get_solid_faces(model, solid).ok()?;
    if faces.is_empty() {
        return None;
    }
    // A sphere solid may be ONE face (seam loop) or several (UV patches / pole
    // caps); all share the same underlying sphere. Accept the solid only when
    // every face is a sphere with a common centre + radius.
    let mut centre = None;
    let mut radius = 0.0_f64;
    for &fid in &faces {
        let surf = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id))?;
        let sphere = surf.as_any().downcast_ref::<Sphere>()?;
        match centre {
            None => {
                centre = Some(sphere.center);
                radius = sphere.radius;
            }
            Some(c) => {
                if (sphere.center - c).magnitude() > tolerance.distance()
                    || (sphere.radius - radius).abs() > tolerance.distance()
                {
                    return None;
                }
            }
        }
    }
    let centre = centre?;
    let d = (*p - centre).magnitude();
    let band = tolerance.distance() * radius.max(1.0);
    Some(if (d - radius).abs() <= band {
        FaceClassification::OnBoundary
    } else if d < radius {
        FaceClassification::Inside
    } else {
        FaceClassification::Outside
    })
}

/// Exact analytic point-membership for a solid that is a SINGLE finite cylinder
/// (one lateral `Cylinder` face plus two perpendicular planar caps). The
/// ray-cast classifier counts crossings against the solid's ORIGINAL cap faces,
/// but a Boolean that imprints cut-chords on those caps (e.g. a fat cylinder
/// poking the box, whose cap disk is clipped by the box side planes) leaves the
/// cap loops carrying extra edges; the ray↔cap-face test then misses cap
/// crossings asymmetrically and a point just BEYOND a cap (radially inside but
/// axially past `h0`/`h1`) is wrongly called Inside — treating the finite
/// cylinder as if it were infinite (#81: cylinder∩box over-includes the strips
/// below/above the caps; ∪ under-stitches by the same volume). The implicit
/// test `radial ⪋ r ∧ axial ∈ [h0,h1]` is exact, deterministic, and immune to
/// the imprinted cap topology. `None` ⇒ not a lone finite cylinder, so the
/// caller falls through to the ray cast.
fn point_inside_cylinder_solid(
    model: &BRepModel,
    solid: SolidId,
    p: &Point3,
    tolerance: &Tolerance,
) -> Option<FaceClassification> {
    use crate::primitives::surface::{Cylinder, Plane};
    let faces = get_solid_faces(model, solid).ok()?;
    if faces.is_empty() {
        return None;
    }
    // Identify the (single) finite cylinder shared by every lateral face and
    // confirm every other face is a planar cap perpendicular to its axis.
    //
    // Every lateral must also span the SAME axial range. A boolean re-trims
    // each lateral fragment to its own `height_limits`, so a cylinder cut into
    // coaxial lumps (perpendicular caps only) has laterals with different
    // ranges; taking the first one's range classified every point of the other
    // lumps Outside (module review finding #5). Such a solid is not one finite
    // cylinder, and falls through to the general classifier.
    let mut params: Option<(Point3, Vector3, f64, f64, f64)> = None;
    for &fid in &faces {
        let surf = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id))?;
        if let Some(cyl) = surf.as_any().downcast_ref::<Cylinder>() {
            let [a0, a1] = cyl.height_limits?;
            let (h0, h1) = (a0.min(a1), a0.max(a1));
            match params {
                None => params = Some((cyl.origin, cyl.axis, cyl.radius, h0, h1)),
                Some((o, a, r, p0, p1)) => {
                    if (cyl.origin - o).magnitude() > tolerance.distance()
                        || cyl.axis.dot(&a).abs() < 1.0 - 1.0e-6
                        || (cyl.radius - r).abs() > tolerance.distance()
                        || (h0 - p0).abs() > tolerance.distance()
                        || (h1 - p1).abs() > tolerance.distance()
                    {
                        return None;
                    }
                }
            }
        }
    }
    let (origin, axis, radius, h0, h1) = params?;
    // Every planar face must be a cap perpendicular to the axis; any oblique
    // plane means this is not a simple finite cylinder.
    for &fid in &faces {
        let surf = model
            .faces
            .get(fid)
            .and_then(|f| model.surfaces.get(f.surface_id))?;
        if let Some(plane) = surf.as_any().downcast_ref::<Plane>() {
            if plane.normal.dot(&axis).abs() < 1.0 - 1.0e-6 {
                return None;
            }
        } else if surf.as_any().downcast_ref::<Cylinder>().is_none() {
            return None; // some other surface type → not a lone cylinder
        }
    }

    let d = *p - origin;
    let axial = d.dot(&axis);
    let radial = (d - axis * axial).magnitude();
    let r_band = tolerance.distance() * radius.max(1.0);
    let a_band = tolerance.distance();
    let on_lateral =
        (radial - radius).abs() <= r_band && axial >= h0 - a_band && axial <= h1 + a_band;
    let on_cap =
        ((axial - h0).abs() <= a_band || (axial - h1).abs() <= a_band) && radial <= radius + r_band;
    if on_lateral || on_cap {
        return Some(FaceClassification::OnBoundary);
    }
    Some(
        if radial < radius - r_band && axial > h0 + a_band && axial < h1 - a_band {
            FaceClassification::Inside
        } else {
            FaceClassification::Outside
        },
    )
}

/// Classify a single point relative to a solid (Inside / Outside / OnBoundary).
/// The face-level [`classify_face_relative_to_solid`] wraps this with multi-point
/// sampling to tell a true coincident-area contact from a measure-zero tangency.
pub(super) fn classify_point_relative_to_solid(
    model: &BRepModel,
    test_point: Point3,
    solid: SolidId,
    tolerance: &Tolerance,
) -> OperationResult<FaceClassification> {
    // Exact analytic membership when the reference solid is a lone torus — the
    // ray-cast below is unreliable against a torus and drops the box-wall disk
    // caps of a rim poke.
    if let Some(cls) = point_inside_torus_solid(model, solid, &test_point, tolerance) {
        return Ok(cls);
    }
    // Likewise a lone sphere: the ray-cast flickers for near-tangent corner
    // slivers; the implicit test is exact and deterministic.
    if let Some(cls) = point_inside_sphere_solid(model, solid, &test_point, tolerance) {
        return Ok(cls);
    }
    // Likewise a lone finite cylinder: once its caps carry imprinted cut-chords
    // the ray-cast misses cap crossings and treats it as infinite, so points
    // just past a cap classify Inside. The implicit radial∧axial test is exact.
    if let Some(cls) = point_inside_cylinder_solid(model, solid, &test_point, tolerance) {
        return Ok(cls);
    }

    // Coincident-boundary detection: if the face's interior point lies on any
    // face of the test solid, the split face is coincident with a face of the
    // other solid (e.g., two axis-aligned boxes sharing a plane). Ray-casting
    // can't detect this because the coincident face is filtered out by the
    // `t > tolerance.distance()` guard, and the resulting parity flips into
    // either Inside or Outside depending on surrounding faces — producing
    // mis-selection in `select_faces_for_operation` and a bbox violation in
    // the final result. Must run before the ray-cast loop. A planar face is
    // read by all its loops: a point in a holed face's hole is not on it
    // (module review #4: a box standing clear inside a plate's bore read its
    // caps as coincident with the plate's and dropped them).
    for face_id in get_solid_faces(model, solid)? {
        if point_on_face(model, face_id, &test_point, tolerance)? {
            return Ok(FaceClassification::OnBoundary);
        }
    }

    // Generalized winding number classification (BOOL-ARCH-2): a global,
    // robust replacement for the 3-ray even-odd vote below. The point is
    // not on the boundary (handled above), so GWN gives a definitive
    // Inside/Outside without the ray-cast's sensitivity to grazing hits,
    // coincident faces, or small surface gaps. Gated behind ROSHERA_BOOL_GWN
    // until parity with the ray-cast is proven on the full floor; falls
    // back to the ray-cast when the operand yields no triangles.
    if gwn_classification_enabled() {
        if let Some(cls) = classify_point_gwn(model, solid, &test_point) {
            return Ok(cls);
        }
    }

    // Three GENERIC ray directions for even-odd point-in-solid classification.
    //
    // The directions must be *incommensurate with axis-aligned geometry*: every
    // component is nonzero (so no ray lies in a coordinate plane and grazes an
    // axis-aligned face) and the three |components| within each ray are pairwise
    // distinct (so from an on-axis test point the ray never reaches two
    // coordinate planes at the same parameter t — i.e. never strikes a box
    // edge/vertex, where the hit point is on the shared boundary of two faces and
    // `is_point_in_face` double-counts it, flipping the parity). The earlier
    // triple — (1,1,1), (-1,1,0), (0,-1,√5) — violated both rules: equal
    // components and zero components made a ray from a pole on the symmetry axis
    // (e.g. a hemisphere cap centre at (0,0,±h)) hit a box edge exactly, so the
    // genuinely-inside cap classified Outside (the −z sphere-poke #85 failure).
    // The three are mutually linearly independent (a non-degenerate basis), so a
    // feature that grazes one ray cannot graze all three. Values are arbitrary
    // generic constants, not derived from the operands.
    let rays = [
        Vector3::new(0.183, 0.437, 0.881)
            .normalize()
            .unwrap_or(Vector3::Z),
        Vector3::new(-0.733, 0.211, 0.646)
            .normalize()
            .unwrap_or(Vector3::Z),
        Vector3::new(0.519, -0.829, 0.210)
            .normalize()
            .unwrap_or(Vector3::Z),
    ];

    let mut inside_votes = 0u32;
    let mut outside_votes = 0u32;
    let mut last_err: Option<OperationError> = None;

    for ray in &rays {
        match ray_cast_classification(model, solid, test_point, *ray, tolerance) {
            Ok(FaceClassification::Inside) => inside_votes += 1,
            Ok(FaceClassification::Outside) => outside_votes += 1,
            Ok(FaceClassification::OnBoundary) => {
                // On-boundary from any ray is definitive
                return Ok(FaceClassification::OnBoundary);
            }
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        }
    }

    let total_votes = inside_votes + outside_votes;
    if total_votes == 0 {
        // Every ray failed — we have no information to classify the face.
        // Surface the underlying failure instead of silently returning Outside.
        return Err(OperationError::NumericalError(format!(
            "face classification failed: all 3 ray casts errored (last: {})",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        )));
    }

    if inside_votes > outside_votes {
        Ok(FaceClassification::Inside)
    } else if outside_votes > inside_votes {
        Ok(FaceClassification::Outside)
    } else {
        // Split vote is ambiguous — escalate rather than pick a side arbitrarily.
        Err(OperationError::NumericalError(format!(
            "face classification ambiguous: {} inside vs {} outside across {} successful rays",
            inside_votes, outside_votes, total_votes
        )))
    }
}

/// Classify a split face relative to a solid.
///
/// Classifies the face's representative interior point. A definitive
/// Inside/Outside is returned directly — multi-sampling activates ONLY on an
/// OnBoundary verdict, so non-coincident faces keep identical behaviour.
///
/// An OnBoundary verdict from a single point is correct when the face is
/// genuinely COINCIDENT with a face of the other solid (area contact — two boxes
/// sharing a plane). But it is WRONG when the face merely TOUCHES the other solid
/// at an isolated point: a sphere inscribed in a box is tangent to each face at
/// that face's centre, and the representative interior point IS that centre, so
/// every face read OnBoundary and `select_faces_for_operation` returned the wrong
/// operand (box∩sphere → box, box∖sphere → empty). Distinguish the two by sampling
/// additional points along the face boundary: an area contact leaves (nearly)
/// every sample on the boundary, a tangency leaves the rest of the face strictly
/// Inside or Outside.
///
/// Reclassification is gated to ISOLATED contacts — it fires only when NO boundary
/// sample (beyond the representative point) is itself OnBoundary. A face that is
/// PARTIALLY coincident (coincident over part of its area, free over the rest —
/// common in box∩box overlaps) has some boundary samples OnBoundary, so its
/// OnBoundary verdict stands; only a measure-zero point/edge tangency, where every
/// other sample is strictly Inside/Outside, is reclassified.
fn classify_face_relative_to_solid(
    model: &BRepModel,
    face: &SplitFace,
    solid: SolidId,
    tolerance: &Tolerance,
) -> OperationResult<FaceClassification> {
    let primary = get_face_interior_point(model, face)?;
    let cls = classify_point_relative_to_solid(model, primary, solid, tolerance)?;
    if !matches!(cls, FaceClassification::OnBoundary) {
        return Ok(cls);
    }

    // Representative point is on the boundary — verify it is an AREA contact and
    // not a point/edge tangency by sampling more points along the face boundary.
    let extras = face_boundary_samples(model, face);
    if extras.is_empty() {
        return Ok(FaceClassification::OnBoundary);
    }
    let (mut inside, mut outside, mut boundary) = (0u32, 0u32, 0u32);
    for p in extras {
        match classify_point_relative_to_solid(model, p, solid, tolerance) {
            Ok(FaceClassification::Inside) => inside += 1,
            Ok(FaceClassification::Outside) => outside += 1,
            Ok(FaceClassification::OnBoundary) => boundary += 1,
            Err(_) => {}
        }
    }
    // Reclassify ONLY when the boundary contact is ISOLATED — i.e. NO sample other
    // than the representative point lands on the boundary. That is the signature of
    // a measure-zero point/edge tangency (a sphere inscribed in a box touches each
    // face only at its centre; every other face point is strictly Inside/Outside).
    //
    // If ANY extra sample is also OnBoundary, the contact spans an AREA — a full OR
    // PARTIAL face coincidence (two boxes overlapping part of a shared plane) — and
    // the OnBoundary verdict must stand. Sampling outside a partial overlap would
    // otherwise out-vote the genuine coincidence and corrupt box∩box selection.
    if boundary > 0 {
        return Ok(FaceClassification::OnBoundary);
    }
    // Isolated contact: the off-boundary samples decide the side. They should be
    // unanimous for a non-intersecting face; a mixed Inside/Outside vote is
    // ambiguous (should not happen) and stays conservatively OnBoundary.
    match (inside > 0, outside > 0) {
        (true, false) => Ok(FaceClassification::Inside),
        (false, true) => Ok(FaceClassification::Outside),
        _ => Ok(FaceClassification::OnBoundary),
    }
}

/// Ray casting classification
fn ray_cast_classification(
    model: &BRepModel,
    solid: SolidId,
    point: Point3,
    direction: Vector3,
    tolerance: &Tolerance,
) -> OperationResult<FaceClassification> {
    let faces = get_solid_faces(model, solid)?;
    let mut intersection_count = 0;

    for face_id in faces {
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

        // Check all ray-surface intersections (crucial for curved surfaces
        // like cylinders and spheres where a ray can enter and exit)
        let t_values = ray_surface_all_intersections(&point, &direction, surface, tolerance)?;
        for t in t_values {
            if t > tolerance.distance() {
                let intersection_point = point + direction * t;
                let in_face = is_point_in_face(model, face_id, &intersection_point, tolerance)?;
                if in_face {
                    intersection_count += 1;
                }
            }
        }
    }

    // Odd number of intersections means inside
    if intersection_count % 2 == 1 {
        Ok(FaceClassification::Inside)
    } else {
        Ok(FaceClassification::Outside)
    }
}
