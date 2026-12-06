use super::*;

// -----------------------------------------------------------------
// Circle / planar-face clipping unit tests.
// -----------------------------------------------------------------

/// Pick the face of `solid` whose surface plane normal matches
/// `target_normal` exactly (signed). Used to grab the +Z (top) face
/// of an axis-aligned box, which is rectangular and line-bounded.
fn pick_face_with_normal(model: &BRepModel, solid_id: SolidId, target_normal: Vector3) -> FaceId {
    let faces = get_solid_faces(model, solid_id).expect("box has faces");
    for fid in faces {
        let face = model.faces.get(fid).expect("valid face");
        let surf = model.surfaces.get(face.surface_id).expect("valid surface");
        if surf.surface_type() == SurfaceType::Plane {
            if let Some(plane) = surf.as_any().downcast_ref::<Plane>() {
                let dot = plane.normal.dot(&target_normal);
                if (dot - 1.0).abs() < 1e-9 {
                    return fid;
                }
            }
        }
    }
    panic!("no face with normal {target_normal:?} found on solid");
}

#[test]
fn clip_circle_inside_planar_face_returns_full() {
    // Box of side 10, centered at origin → top face is the
    // 10×10 square at z = 5.
    let mut model = BRepModel::new();
    let solid = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("valid dimensions"),
    );
    let top_face = pick_face_with_normal(&model, solid, Vector3::Z);

    // Circle of radius 2 at the centroid of the top face — entirely
    // inside the 10×10 polygon.
    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 2.0).unwrap();

    let outcome =
        clip_circle_to_planar_face(&circle, top_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Full),
        "circle inside face should be Full, got {outcome:?}"
    );
}

#[test]
fn clip_circle_outside_planar_face_misses() {
    let mut model = BRepModel::new();
    let solid = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("valid dimensions"),
    );
    let top_face = pick_face_with_normal(&model, solid, Vector3::Z);

    // Circle far outside the 10×10 polygon, still in the same plane.
    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(50.0, 50.0, 5.0), Vector3::Z, 1.0).unwrap();

    let outcome =
        clip_circle_to_planar_face(&circle, top_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Misses),
        "circle outside face should be Misses, got {outcome:?}"
    );
}

#[test]
fn clip_circle_crossing_two_edges_returns_arc() {
    let mut model = BRepModel::new();
    let solid = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(10.0, 10.0, 10.0)
            .expect("valid dimensions"),
    );
    let top_face = pick_face_with_normal(&model, solid, Vector3::Z);

    // Circle centered on the +X face mid-edge, radius reaching back
    // into the polygon. Box face spans (-5..5, -5..5) at z=5.
    // Center at (5, 0, 5), radius 3 → the circle protrudes outside
    // the polygon and enters across the +X edge twice.
    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(5.0, 0.0, 5.0), Vector3::Z, 3.0).unwrap();

    let outcome =
        clip_circle_to_planar_face(&circle, top_face, &model, &Tolerance::default()).unwrap();
    match outcome {
        CircleClipOutcome::Arc { sweep_angle, .. } => {
            // The interior arc is the half-circle on the inside
            // (negative-x) hemisphere of the cutting circle. Sweep
            // should be near π.
            let pi = std::f64::consts::PI;
            assert!(
                (sweep_angle - pi).abs() < 1e-3,
                "expected sweep ≈ π, got {sweep_angle}"
            );
        }
        other => panic!("expected Arc, got {other:?}"),
    }
}

// -----------------------------------------------------------------
// Circle / cylindrical-face and Circle / spherical-face clipping.
// These cover the Tier-3 paths added in Task #76 — the cutting
// circles produced by plane-cylinder and plane-sphere intersection
// must be clipped against the actual face extents instead of the
// 1e6-fallback envelope used previously.
// -----------------------------------------------------------------

/// Pick the spherical face of a sphere solid.
fn pick_spherical_face(model: &BRepModel, solid_id: SolidId) -> FaceId {
    let faces = get_solid_faces(model, solid_id).expect("sphere has faces");
    for fid in faces {
        let face = model.faces.get(fid).expect("valid face");
        let surf = model.surfaces.get(face.surface_id).expect("valid surface");
        if surf.surface_type() == SurfaceType::Sphere {
            return fid;
        }
    }
    panic!("no spherical face found on solid");
}

/// Pick the lateral cylindrical face of a cylinder solid (the one
/// whose surface is of type `Cylinder`, not the planar end caps).
fn pick_cylindrical_face(model: &BRepModel, solid_id: SolidId) -> FaceId {
    let faces = get_solid_faces(model, solid_id).expect("cylinder has faces");
    for fid in faces {
        let face = model.faces.get(fid).expect("valid face");
        let surf = model.surfaces.get(face.surface_id).expect("valid surface");
        if surf.surface_type() == SurfaceType::Cylinder {
            return fid;
        }
    }
    panic!("no cylindrical face found on solid");
}

/// Build a finite cylinder via the real `TopologyBuilder` API and
/// return the lateral face.
fn cylinder_lateral_face(
    model: &mut BRepModel,
    origin: Point3,
    axis: Vector3,
    radius: f64,
    height: f64,
) -> FaceId {
    let geom = {
        let mut b = TopologyBuilder::new(model);
        b.create_cylinder_3d(origin, axis, radius, height)
            .expect("valid finite cylinder parameters")
    };
    let solid = expect_solid(geom);
    pick_cylindrical_face(model, solid)
}

#[test]
fn clip_circle_inside_finite_cylinder_returns_full() {
    // Cylinder of radius 5, height 10, axis +Z, base at origin →
    // height_limits = [0, 10].
    let mut model = BRepModel::new();
    let cyl_face = cylinder_lateral_face(&mut model, Point3::ORIGIN, Vector3::Z, 5.0, 10.0);

    // Cutting circle at z = 5 (mid-cylinder), perpendicular to axis,
    // radius matching the cylinder. This is the canonical
    // plane-cylinder intersection.
    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 5.0).unwrap();

    let outcome =
        clip_circle_to_cylindrical_face(&circle, cyl_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Full),
        "circle inside finite cylinder should be Full, got {outcome:?}"
    );
}

#[test]
fn clip_circle_above_finite_cylinder_misses() {
    // Same cylinder, cutting circle at z = 50 — well above
    // height_limits = [0, 10].
    let mut model = BRepModel::new();
    let cyl_face = cylinder_lateral_face(&mut model, Point3::ORIGIN, Vector3::Z, 5.0, 10.0);

    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(0.0, 0.0, 50.0), Vector3::Z, 5.0).unwrap();

    let outcome =
        clip_circle_to_cylindrical_face(&circle, cyl_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Misses),
        "circle above finite cylinder should be Misses, got {outcome:?}"
    );
}

#[test]
fn clip_circle_below_finite_cylinder_misses() {
    let mut model = BRepModel::new();
    let cyl_face = cylinder_lateral_face(&mut model, Point3::ORIGIN, Vector3::Z, 5.0, 10.0);

    // z = -50 — below height_limits = [0, 10].
    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(0.0, 0.0, -50.0), Vector3::Z, 5.0).unwrap();

    let outcome =
        clip_circle_to_cylindrical_face(&circle, cyl_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Misses),
        "circle below finite cylinder should be Misses, got {outcome:?}"
    );
}

/// A box (its +Z cap is the planar face) and, through that cap, the
/// right half of an R20 disc extruded 20 each side of it: the half-
/// cylinder wall is a PARTIAL cylinder face. Returns the model, the cap,
/// the wall and the cap's height.
fn half_disc_through_box_cap() -> (BRepModel, FaceId, FaceId, f64) {
    use crate::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
    use crate::primitives::surface::Plane;
    use crate::sketch2d::sketch_topology::{AnalyticLoop, ProfileExtractor, SketchTopology};
    use crate::sketch2d::{Point2d, Sketch, SketchAnchor, Tolerance2d};
    let mut model = BRepModel::new();
    let bx = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_box_3d(200.0, 200.0, 10.0)
            .expect("box"),
    );
    let (cap, cap_z) = get_solid_faces(&model, bx)
        .expect("faces")
        .into_iter()
        .filter_map(|f| {
            let face = model.faces.get(f)?;
            let p = model
                .surfaces
                .get(face.surface_id)?
                .as_any()
                .downcast_ref::<Plane>()?;
            (p.normal.z.abs() > 0.999).then_some((f, p.origin.z))
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .expect("a Z cap");
    let sketch = Sketch::new("half-disc".to_string(), SketchAnchor::xy());
    let lo = sketch.add_point(Point2d::new(0.0, -20.0));
    let hi = sketch.add_point(Point2d::new(0.0, 20.0));
    sketch.add_line(hi, lo).expect("line");
    sketch
        .add_arc_center_angles(
            Point2d::new(0.0, 0.0),
            20.0,
            -std::f64::consts::FRAC_PI_2,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
    let topo = SketchTopology::analyze(&sketch, &Tolerance2d::default()).expect("topology");
    let profiles = ProfileExtractor::extract_for_extrusion(&topo).expect("profiles");
    let AnalyticLoop::Edges(outer) =
        ProfileExtractor::analytic_loop_edges(&sketch, &topo, &profiles[0].outer_boundary)
            .expect("extraction")
    else {
        panic!("the half-disc extracts analytically");
    };
    let solid = extrude_profile_regions(
        &mut model,
        Point3::new(0.0, 0.0, cap_z - 20.0),
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: Vec::new(),
        }],
        40.0,
        None,
        Tolerance::default(),
    )
    .expect("extrude");
    let wall = pick_cylindrical_face(&model, solid);
    (model, cap, wall, cap_z)
}

/// The NIST CTC 01 phantom, at its source: the plane–cylinder circle
/// through a box cap and a HALF-cylinder wall is `Full` on the cap and
/// must come back as the wall's half — the +X half, sweep π — never
/// the full circle.
#[test]
fn apply_circle_clip_keeps_only_the_partial_cylinders_arc() {
    use crate::primitives::curve::Circle;
    let (model, cap, wall, cap_z) = half_disc_through_box_cap();
    let tol = Tolerance::default();
    let circle = Circle::new(Point3::new(0.0, 0.0, cap_z), Vector3::Z, 20.0).unwrap();

    // The wall alone: an arc of sweep π.
    match clip_circle_to_cylindrical_face(&circle, wall, &model, &tol).unwrap() {
        CircleClipOutcome::Arc { sweep_angle, .. } => {
            assert!((sweep_angle - std::f64::consts::PI).abs() < 1e-9)
        }
        other => panic!("a half-cylinder wall clips to an arc, got {other:?}"),
    }

    let curve = SurfaceIntersectionCurve {
        curve: Box::new(circle.clone()),
        on_surface_a: ParametricCurve {
            u_of_t: Box::new(|t| t),
            v_of_t: Box::new(|_| 0.0),
            t_range: (0.0, 1.0),
        },
        on_surface_b: ParametricCurve {
            u_of_t: Box::new(|t| t),
            v_of_t: Box::new(|_| 0.0),
            t_range: (0.0, 1.0),
        },
        crossings: Vec::new(),
    };
    let trimmed = apply_circle_clip_to_faces(curve, &circle, cap, wall, &model, &tol)
        .unwrap()
        .expect("the cut is on both faces");
    // Every point of the trimmed curve is on the +X half (the wall), and
    // its ends are the line's ends (0, ±20).
    for k in 0..=16 {
        let p = trimmed.curve.evaluate(k as f64 / 16.0).unwrap().position;
        assert!(
            p.x >= -1e-6,
            "the trimmed curve leaves the wall at t = {}: {p:?}",
            k as f64 / 16.0
        );
    }
    let a = trimmed.curve.evaluate(0.0).unwrap().position;
    let b = trimmed.curve.evaluate(1.0).unwrap().position;
    for p in [a, b] {
        assert!(
            p.x.abs() < 1e-6 && (p.y.abs() - 20.0).abs() < 1e-6,
            "end {p:?}"
        );
    }
}

#[test]
fn intersect_circle_arcs_handles_the_two_pi_cut() {
    let tau = std::f64::consts::TAU;
    let pi = std::f64::consts::PI;
    // [3π/2, 5π/2] (crossing 0) ∩ [0, π] = [0, π/2].
    match intersect_circle_arcs((1.5 * pi, pi), (0.0, pi), 1e-12) {
        ArcOverlap::One(s, w) => {
            assert!((s.rem_euclid(tau)).abs() < 1e-9 && (w - 0.5 * pi).abs() < 1e-9)
        }
        other => panic!("one overlap expected, got {other:?}"),
    }
    assert_eq!(
        intersect_circle_arcs((0.0, 0.5 * pi), (pi, 0.5 * pi), 1e-12),
        ArcOverlap::Disjoint
    );
    // [0, 3π/2] and [π, 5π/2] overlap twice: [π, 3π/2] and [0, π/2].
    assert_eq!(
        intersect_circle_arcs((0.0, 1.5 * pi), (pi, 1.5 * pi), 1e-12),
        ArcOverlap::Two
    );
}

#[test]
fn clip_circle_offset_axis_not_applicable() {
    // Center off the cylinder axis — the geometric coherence
    // check should reject and return NotApplicable, deferring
    // to the DCEL splitter.
    let mut model = BRepModel::new();
    let cyl_face = cylinder_lateral_face(&mut model, Point3::ORIGIN, Vector3::Z, 5.0, 10.0);

    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(2.0, 0.0, 5.0), Vector3::Z, 5.0).unwrap();

    let outcome =
        clip_circle_to_cylindrical_face(&circle, cyl_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::NotApplicable),
        "offset-axis circle should be NotApplicable, got {outcome:?}"
    );
}

#[test]
fn create_cylinder_3d_produces_real_topology() {
    // Regression test for Task #81 — proves create_cylinder_3d
    // builds the documented 2v / 3e / 3f / 1s structure rather
    // than the empty-shell stub it used to be.
    let mut model = BRepModel::new();
    let geom = {
        let mut b = TopologyBuilder::new(&mut model);
        b.create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 5.0, 10.0)
            .unwrap()
    };
    let solid = expect_solid(geom);
    let faces = get_solid_faces(&model, solid).expect("solid has faces");
    assert_eq!(
        faces.len(),
        3,
        "cylinder must have 3 faces (2 caps + lateral)"
    );

    // Exactly one cylindrical face, exactly two planar caps.
    let mut planar = 0usize;
    let mut cylindrical = 0usize;
    for fid in &faces {
        let face = model.faces.get(*fid).expect("valid face");
        let surf = model.surfaces.get(face.surface_id).expect("valid surface");
        match surf.surface_type() {
            SurfaceType::Plane => planar += 1,
            SurfaceType::Cylinder => cylindrical += 1,
            other => panic!("unexpected surface type {other:?}"),
        }
    }
    assert_eq!(planar, 2, "expected 2 planar caps");
    assert_eq!(cylindrical, 1, "expected 1 cylindrical lateral face");
}

#[test]
fn clip_circle_on_full_sphere_returns_full() {
    // Full sphere of radius 10. A cutting circle at z = 6 with
    // radius sqrt(10² - 6²) = 8 satisfies r² + d² = R².
    let mut model = BRepModel::new();
    let geom = {
        let mut b = TopologyBuilder::new(&mut model);
        b.create_sphere_3d(Point3::ORIGIN, 10.0).unwrap()
    };
    let solid = expect_solid(geom);
    let sphere_face = pick_spherical_face(&model, solid);

    use crate::primitives::curve::Circle;
    let circle = Circle::new(Point3::new(0.0, 0.0, 6.0), Vector3::Z, 8.0).unwrap();

    let outcome =
        clip_circle_to_spherical_face(&circle, sphere_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::Full),
        "coherent circle on full sphere should be Full, got {outcome:?}"
    );
}

#[test]
fn clip_circle_incoherent_with_sphere_not_applicable() {
    // Same sphere, but the circle radius/center violates
    // r² + d² = R² — defer to DCEL.
    let mut model = BRepModel::new();
    let geom = {
        let mut b = TopologyBuilder::new(&mut model);
        b.create_sphere_3d(Point3::ORIGIN, 10.0).unwrap()
    };
    let solid = expect_solid(geom);
    let sphere_face = pick_spherical_face(&model, solid);

    use crate::primitives::curve::Circle;
    // r² + d² = 4 + 9 = 13, but R² = 100.
    let circle = Circle::new(Point3::new(0.0, 0.0, 3.0), Vector3::Z, 2.0).unwrap();

    let outcome =
        clip_circle_to_spherical_face(&circle, sphere_face, &model, &Tolerance::default()).unwrap();
    assert!(
        matches!(outcome, CircleClipOutcome::NotApplicable),
        "incoherent circle on sphere should be NotApplicable, got {outcome:?}"
    );
}
