use super::*;

// -----------------------------------------------------------------
// `PlanarBoundary` (every loop of a planar face, exactly) and the
// planar cut trimmers built on it -- boolean rebuild slice 1.
// -----------------------------------------------------------------

fn tol() -> Tolerance {
    Tolerance::default()
}

/// A `w × d × h` box with its base centre at `base` (the API's
/// `create_box` placement).
fn placed_box(model: &mut BRepModel, w: f64, d: f64, h: f64, base: [f64; 3]) -> SolidId {
    let s = make_box(model, (w, d, h));
    crate::operations::transform::transform_solid(
        model,
        s,
        crate::math::Matrix4::from_translation(&Vector3::new(base[0], base[1], base[2] + h / 2.0)),
        crate::operations::transform::TransformOptions::default(),
    )
    .expect("place box");
    s
}

/// A cylinder standing on `base` along +Z.
fn standing_cylinder(model: &mut BRepModel, r: f64, h: f64, base: [f64; 3]) -> SolidId {
    expect_solid(
        TopologyBuilder::new(model)
            .create_cylinder_3d(Point3::new(base[0], base[1], base[2]), Vector3::Z, r, h)
            .expect("cylinder"),
    )
}

fn difference(model: &mut BRepModel, a: SolidId, b: SolidId) -> SolidId {
    boolean_operation(
        model,
        a,
        b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference")
}

/// The planar face of `solid` facing +Z with the highest plane.
fn top_face(model: &BRepModel, solid: SolidId) -> FaceId {
    get_solid_faces(model, solid)
        .expect("faces")
        .into_iter()
        .filter_map(|f| {
            let face = model.faces.get(f)?;
            let plane = model
                .surfaces
                .get(face.surface_id)?
                .as_any()
                .downcast_ref::<Plane>()?;
            (plane.normal.z > 1.0 - 1e-9).then_some((f, plane.origin.z))
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(f, _)| f)
        .expect("a +Z face")
}

fn side_at(boundary: &PlanarBoundary, x: f64, y: f64, z: f64) -> PlanarSide {
    boundary.side(boundary.frame.project(Point3::new(x, y, z)), &tol())
}

/// On a line-bounded face the exact side agrees with the exact
/// point-in-polygon predicate everywhere off the boundary.
#[test]
fn planar_boundary_agrees_with_point_in_polygon_on_a_box_cap() {
    let mut model = BRepModel::new();
    let solid = make_box(&mut model, (10.0, 6.0, 4.0));
    let face = top_face(&model, solid);
    let boundary = PlanarBoundary::of_face(&model, face, &tol()).expect("planar");
    assert!(!boundary.is_approximate());
    let square = [(-5.0, -3.0), (5.0, -3.0), (5.0, 3.0), (-5.0, 3.0)];
    for i in 0..=24 {
        for j in 0..=24 {
            // Off the boundary: a grid offset by a quarter step.
            let x = -7.125 + 0.6 * i as f64;
            let y = -4.125 + 0.36 * j as f64;
            let inside = crate::math::point_in_polygon_2d(x, y, &square);
            let side = side_at(&boundary, x, y, 2.0);
            assert_eq!(
                side == PlanarSide::Inside,
                inside,
                "({x}, {y}): side {side:?}, polygon says inside={inside}"
            );
            assert_ne!(side, PlanarSide::On, "({x}, {y}) is off the boundary");
        }
    }
    assert_eq!(side_at(&boundary, 5.0, 0.0, 2.0), PlanarSide::On);
    assert_eq!(side_at(&boundary, -5.0, -3.0, 2.0), PlanarSide::On);
}

/// A disc cap (one closed circle edge) is read as the circle, not as a
/// chord polygon: just inside the rim between chord samples is Inside.
#[test]
fn planar_boundary_reads_a_disc_cap_exactly() {
    let mut model = BRepModel::new();
    let cyl = standing_cylinder(&mut model, 5.0, 10.0, [0.0, 0.0, 0.0]);
    let face = top_face(&model, cyl);
    let boundary = PlanarBoundary::of_face(&model, face, &tol()).expect("planar");
    assert!(!boundary.is_approximate());
    for k in 0..16 {
        let a = (k as f64 + 0.5) * std::f64::consts::TAU / 16.0;
        let (c, s) = (a.cos(), a.sin());
        assert_eq!(
            side_at(&boundary, 4.999 * c, 4.999 * s, 10.0),
            PlanarSide::Inside
        );
        assert_eq!(
            side_at(&boundary, 5.001 * c, 5.001 * s, 10.0),
            PlanarSide::Outside
        );
        assert_eq!(side_at(&boundary, 5.0 * c, 5.0 * s, 10.0), PlanarSide::On);
    }
    assert_eq!(side_at(&boundary, 0.0, 0.0, 10.0), PlanarSide::Inside);
}

/// A plate with a round bore: the bore is a hole, its rim is On.
#[test]
fn planar_boundary_reads_a_round_hole() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 40.0, 40.0, 4.0, [0.0, 0.0, 0.0]);
    let bore = standing_cylinder(&mut model, 10.0, 6.0, [0.0, 0.0, -1.0]);
    let holed = difference(&mut model, plate, bore);
    let face = top_face(&model, holed);
    let boundary = PlanarBoundary::of_face(&model, face, &tol()).expect("planar");
    assert!(!boundary.is_approximate());
    assert_eq!(side_at(&boundary, 0.0, 0.0, 4.0), PlanarSide::Outside);
    assert_eq!(side_at(&boundary, 9.99, 0.0, 4.0), PlanarSide::Outside);
    assert_eq!(side_at(&boundary, 10.0, 0.0, 4.0), PlanarSide::On);
    assert_eq!(side_at(&boundary, 10.01, 0.0, 4.0), PlanarSide::Inside);
    assert_eq!(side_at(&boundary, 0.0, -15.0, 4.0), PlanarSide::Inside);
    assert_eq!(side_at(&boundary, 25.0, 0.0, 4.0), PlanarSide::Outside);
}

/// A plate with a straight slot AND a round hole: each hole is its own
/// loop, read separately (the defect was chaining them as one polygon).
#[test]
fn planar_boundary_reads_two_holes_as_two_loops() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let slot = placed_box(&mut model, 40.0, 10.0, 22.0, [-20.0, 0.0, -1.0]);
    let slotted = difference(&mut model, plate, slot);
    let bore = standing_cylinder(&mut model, 5.0, 22.0, [25.0, 0.0, -1.0]);
    let holed = difference(&mut model, slotted, bore);
    let face = top_face(&model, holed);
    let boundary = PlanarBoundary::of_face(&model, face, &tol()).expect("planar");
    let loops: std::collections::BTreeSet<usize> =
        boundary.edges.iter().map(|e| e.loop_index).collect();
    assert_eq!(loops.len(), 3, "outer + slot + bore");
    assert_eq!(
        side_at(&boundary, -20.0, 0.0, 20.0),
        PlanarSide::Outside,
        "in the slot"
    );
    assert_eq!(
        side_at(&boundary, 25.0, 0.0, 20.0),
        PlanarSide::Outside,
        "in the bore"
    );
    assert_eq!(
        side_at(&boundary, 10.0, 0.0, 20.0),
        PlanarSide::Inside,
        "between"
    );
    assert_eq!(
        side_at(&boundary, -20.0, 20.0, 20.0),
        PlanarSide::Inside,
        "beside the slot"
    );
    assert_eq!(
        side_at(&boundary, 0.0, 5.0, 20.0),
        PlanarSide::On,
        "slot end corner"
    );
}

// -----------------------------------------------------------------
// The circle trimmer: these replace the three planar
// `tests::circle_clip::*` tests of the retired clipper.
// -----------------------------------------------------------------

#[test]
fn trim_circle_inside_planar_face_is_whole() {
    // was `circle_clip::clip_circle_inside_planar_face_returns_full`
    let mut model = BRepModel::new();
    let solid = make_box(&mut model, (10.0, 10.0, 10.0));
    let face = top_face(&model, solid);
    let circle = crate::primitives::curve::Circle::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, 2.0)
        .expect("circle");
    assert_eq!(
        trim_circle_to_planar_face(&circle, face, &model, &tol()),
        PlanarTrim::Whole
    );
}

#[test]
fn trim_circle_outside_planar_face_misses() {
    // was `circle_clip::clip_circle_outside_planar_face_misses`
    let mut model = BRepModel::new();
    let solid = make_box(&mut model, (10.0, 10.0, 10.0));
    let face = top_face(&model, solid);
    let circle =
        crate::primitives::curve::Circle::new(Point3::new(50.0, 50.0, 5.0), Vector3::Z, 1.0)
            .expect("circle");
    assert_eq!(
        trim_circle_to_planar_face(&circle, face, &model, &tol()),
        PlanarTrim::Pieces(Vec::new())
    );
}

#[test]
fn trim_circle_crossing_two_edges_keeps_the_inside_half() {
    // was `circle_clip::clip_circle_crossing_two_edges_returns_arc`
    let mut model = BRepModel::new();
    let solid = make_box(&mut model, (10.0, 10.0, 10.0));
    let face = top_face(&model, solid);
    let circle = crate::primitives::curve::Circle::new(Point3::new(5.0, 0.0, 5.0), Vector3::Z, 3.0)
        .expect("circle");
    let PlanarTrim::Pieces(arcs) = trim_circle_to_planar_face(&circle, face, &model, &tol()) else {
        panic!("a crossing circle trims to pieces");
    };
    assert_eq!(arcs.len(), 1, "{arcs:?}");
    let (start, sweep) = arcs[0];
    assert!((sweep - std::f64::consts::PI).abs() < 1e-9, "sweep {sweep}");
    // Its midpoint is on the face's side of x = 5.
    let mid = circle
        .evaluate((start + 0.5 * sweep) / std::f64::consts::TAU)
        .expect("eval")
        .position;
    assert!(mid.x < 5.0 - 1.0, "midpoint {mid:?}");
}

/// The class-5 case itself: a rim circle crossing a straight slot is
/// trimmed by the SLOT's loop, keeping the arc outside the slot.
#[test]
fn trim_circle_at_a_slot_end_keeps_the_arc_outside_the_slot() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let slot = placed_box(&mut model, 40.0, 10.0, 22.0, [0.0, 0.0, -1.0]);
    let slotted = difference(&mut model, plate, slot);
    let face = top_face(&model, slotted);
    let circle =
        crate::primitives::curve::Circle::new(Point3::new(20.0, 0.0, 20.0), Vector3::Z, 8.0)
            .expect("circle");
    let PlanarTrim::Pieces(arcs) = trim_circle_to_planar_face(&circle, face, &model, &tol()) else {
        panic!("the slot trims the circle");
    };
    assert_eq!(arcs.len(), 1, "{arcs:?}");
    // The dropped arc is the one inside the slot, between (20 − √39, ±5)
    // through (12, 0): it subtends 2·asin(5/8) at the centre.
    let dropped = std::f64::consts::TAU - arcs[0].1;
    let expected = 2.0 * (5.0_f64 / 8.0).asin();
    assert!(
        (dropped - expected).abs() < 1e-9,
        "dropped {dropped} vs {expected}"
    );
}

/// A circle centred in a slot is cut into TWO arcs by the slot walls.
#[test]
fn trim_circle_across_a_slot_gives_two_pieces() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let slot = placed_box(&mut model, 60.0, 6.0, 22.0, [0.0, 0.0, -1.0]);
    let slotted = difference(&mut model, plate, slot);
    let face = top_face(&model, slotted);
    let circle =
        crate::primitives::curve::Circle::new(Point3::new(0.0, 0.0, 20.0), Vector3::Z, 10.0)
            .expect("circle");
    let PlanarTrim::Pieces(arcs) = trim_circle_to_planar_face(&circle, face, &model, &tol()) else {
        panic!("the slot trims the circle");
    };
    assert_eq!(arcs.len(), 2, "{arcs:?}");
    let each = std::f64::consts::PI - 2.0 * (3.0_f64 / 10.0).asin();
    for (_, sweep) in arcs {
        assert!((sweep - each).abs() < 1e-9, "sweep {sweep} vs {each}");
    }
}

/// A line crossing a slotted face is kept on both sides of the slot and
/// dropped across it (the retired line clipper kept the outermost span).
#[test]
fn trim_line_across_a_slot_gives_two_pieces() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let slot = placed_box(&mut model, 40.0, 10.0, 22.0, [0.0, 0.0, -1.0]);
    let slotted = difference(&mut model, plate, slot);
    let face = top_face(&model, slotted);
    let line = crate::primitives::curve::Line::new(
        Point3::new(0.0, -100.0, 20.0),
        Point3::new(0.0, 100.0, 20.0),
    );
    let PlanarTrim::Pieces(pieces) = trim_line_to_planar_face(&line, face, &model, &tol()) else {
        panic!("a planar face trims a line in its plane");
    };
    let ys: Vec<(f64, f64)> = pieces
        .iter()
        .map(|&(t0, t1)| (-100.0 + 200.0 * t0, -100.0 + 200.0 * t1))
        .collect();
    assert_eq!(ys.len(), 2, "{ys:?}");
    for ((a, b), (ea, eb)) in ys.iter().zip([(-30.0, -5.0), (5.0, 30.0)]) {
        assert!((a - ea).abs() < 1e-9 && (b - eb).abs() < 1e-9, "{ys:?}");
    }
}

/// Module review #4: a point in a holed plate's bore is not on the plate's
/// cap, so the coincidence pre-check must not call it OnBoundary.
#[test]
fn a_point_in_a_bore_is_not_on_the_holed_face() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 40.0, 40.0, 4.0, [0.0, 0.0, 0.0]);
    let bore = standing_cylinder(&mut model, 10.0, 6.0, [0.0, 0.0, -1.0]);
    let holed = difference(&mut model, plate, bore);
    let cls = classify_point_relative_to_solid(&model, Point3::new(0.0, 0.0, 4.0), holed, &tol())
        .expect("classify");
    assert_eq!(cls, FaceClassification::Outside);
    let on_material =
        classify_point_relative_to_solid(&model, Point3::new(15.0, 0.0, 4.0), holed, &tol())
            .expect("classify");
    assert_eq!(on_material, FaceClassification::OnBoundary);
}
