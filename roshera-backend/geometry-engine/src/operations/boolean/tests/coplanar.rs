use super::*;

#[test]
fn test_plane_plane_intersection_coincident_returns_coplanar_error() {
    // Two coincident planes (same point, same normal) should surface a
    // CoplanarFaces error, not silently return an empty curve list.
    let plane_a = Plane::new(Point3::ORIGIN, Vector3::Z, Vector3::X).expect("plane_a construction");
    let plane_b = Plane::new(Point3::new(0.0, 0.0, 1e-14), Vector3::Z, Vector3::X)
        .expect("plane_b construction");
    let tol = Tolerance::default();

    let result = plane_plane_intersection(&plane_a, &plane_b, &tol);
    match result {
        Err(OperationError::CoplanarFaces(_)) => {}
        Err(e) => panic!("expected CoplanarFaces, got {e:?}"),
        Ok(curves) => panic!(
            "expected error on coincident planes, got Ok with {} curves",
            curves.len()
        ),
    }
}

#[test]
fn test_plane_plane_intersection_parallel_distinct_returns_empty() {
    // Two parallel but distinct planes should return no intersection curves
    // (this is the correct answer, not an error).
    let plane_a = Plane::new(Point3::ORIGIN, Vector3::Z, Vector3::X).expect("plane_a construction");
    let plane_b = Plane::new(Point3::new(0.0, 0.0, 5.0), Vector3::Z, Vector3::X)
        .expect("plane_b construction");
    let tol = Tolerance::default();

    let result = plane_plane_intersection(&plane_a, &plane_b, &tol);
    match result {
        Ok(curves) => assert!(
            curves.is_empty(),
            "parallel distinct planes must produce no curves"
        ),
        Err(e) => panic!("parallel distinct planes should not error, got {e:?}"),
    }
}

// ---------------------------------------------------------------
// Slice C — face-overlap check on coincident planes
// ---------------------------------------------------------------

fn square_polygon_2d(cx: f64, cy: f64, half: f64) -> Vec<(f64, f64)> {
    vec![
        (cx - half, cy - half),
        (cx + half, cy - half),
        (cx + half, cy + half),
        (cx - half, cy + half),
    ]
}

/// Build a square planar face in the XY plane with corners
/// (x0,y0)-(x1,y1), CCW. Returns the face id.
fn add_xy_square_face(model: &mut BRepModel, x0: f64, y0: f64, x1: f64, y1: f64) -> FaceId {
    use crate::primitives::curve::{Line, ParameterRange};
    use crate::primitives::edge::EdgeOrientation;
    use crate::primitives::face::FaceOrientation;
    use crate::primitives::r#loop::{Loop as TopoLoop, LoopType};

    let plane = Plane::from_point_normal(Point3::ORIGIN, Vector3::Z).expect("xy plane");
    let surface_id = model.surfaces.add(Box::new(plane));

    let v0 = model.vertices.add(x0, y0, 0.0);
    let v1 = model.vertices.add(x1, y0, 0.0);
    let v2 = model.vertices.add(x1, y1, 0.0);
    let v3 = model.vertices.add(x0, y1, 0.0);
    let mk_edge = |model: &mut BRepModel, va, vb, p_start: Point3, p_end: Point3| -> EdgeId {
        let line = Line::new(p_start, p_end);
        let curve_id = model.curves.add(Box::new(line));
        let edge = Edge::new(
            0,
            va,
            vb,
            curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        model.edges.add(edge)
    };
    let e0 = mk_edge(
        model,
        v0,
        v1,
        Point3::new(x0, y0, 0.0),
        Point3::new(x1, y0, 0.0),
    );
    let e1 = mk_edge(
        model,
        v1,
        v2,
        Point3::new(x1, y0, 0.0),
        Point3::new(x1, y1, 0.0),
    );
    let e2 = mk_edge(
        model,
        v2,
        v3,
        Point3::new(x1, y1, 0.0),
        Point3::new(x0, y1, 0.0),
    );
    let e3 = mk_edge(
        model,
        v3,
        v0,
        Point3::new(x0, y1, 0.0),
        Point3::new(x0, y0, 0.0),
    );

    let mut l = TopoLoop::new(0, LoopType::Outer);
    l.add_edge(e0, true);
    l.add_edge(e1, true);
    l.add_edge(e2, true);
    l.add_edge(e3, true);
    let loop_id = model.loops.add(l);

    let face = crate::primitives::face::Face::new(0, surface_id, loop_id, FaceOrientation::Forward);
    model.faces.add(face)
}

#[test]
fn polygons_overlap_2d_rejects_aabb_disjoint_squares() {
    let tol = Tolerance::default();
    let a = square_polygon_2d(0.0, 0.0, 1.0); // [-1,1]²
    let b = square_polygon_2d(10.0, 0.0, 1.0); // [9,11]×[-1,1]
    assert!(
        !polygons_overlap_2d(&a, &b, &tol),
        "AABB-disjoint squares must report no overlap"
    );
}

#[test]
fn polygons_overlap_2d_detects_partial_overlap() {
    let tol = Tolerance::default();
    let a = square_polygon_2d(0.0, 0.0, 1.0); // [-1,1]²
    let b = square_polygon_2d(0.5, 0.5, 1.0); // [-0.5,1.5]²
    assert!(
        polygons_overlap_2d(&a, &b, &tol),
        "partially overlapping squares must report overlap"
    );
}

#[test]
fn polygons_overlap_2d_detects_containment() {
    let tol = Tolerance::default();
    let outer = square_polygon_2d(0.0, 0.0, 10.0);
    let inner = square_polygon_2d(0.0, 0.0, 1.0);
    assert!(
        polygons_overlap_2d(&outer, &inner, &tol),
        "fully-contained polygon must report overlap"
    );
    // Symmetric.
    assert!(
        polygons_overlap_2d(&inner, &outer, &tol),
        "containment-overlap test must be symmetric"
    );
}

#[test]
fn polygons_overlap_2d_edge_sharing_counts_as_disjoint() {
    // Two squares that share exactly one edge along x=1. Strict-interior
    // overlap test treats this as disjoint — the right call for
    // glue-along-edge boolean Union.
    let tol = Tolerance::default();
    let a = square_polygon_2d(0.0, 0.0, 1.0); // [-1,1]²
    let b = square_polygon_2d(2.0, 0.0, 1.0); // [1,3]²
    assert!(
        !polygons_overlap_2d(&a, &b, &tol),
        "edge-sharing squares must NOT report overlap (boundary, not interior)"
    );
}

#[test]
fn coplanar_faces_overlap_rejects_aabb_disjoint_faces() {
    let mut model = BRepModel::new();
    let face_a = add_xy_square_face(&mut model, 0.0, 0.0, 2.0, 2.0);
    let face_b = add_xy_square_face(&mut model, 10.0, 10.0, 12.0, 12.0);
    let tol = Tolerance::default();
    let overlap =
        coplanar_faces_overlap(&model, face_a, face_b, &tol).expect("coplanar overlap test ok");
    assert!(!overlap, "disjoint coplanar faces must report no overlap");
}

#[test]
fn coplanar_faces_overlap_detects_overlapping_faces() {
    let mut model = BRepModel::new();
    let face_a = add_xy_square_face(&mut model, 0.0, 0.0, 5.0, 5.0);
    let face_b = add_xy_square_face(&mut model, 3.0, 3.0, 8.0, 8.0);
    let tol = Tolerance::default();
    let overlap =
        coplanar_faces_overlap(&model, face_a, face_b, &tol).expect("coplanar overlap test ok");
    assert!(overlap, "overlapping coplanar faces must report overlap");
}

#[test]
fn intersect_faces_coplanar_disjoint_returns_none_not_error() {
    // End-to-end: `intersect_faces` on two disjoint coplanar faces
    // must return `Ok(None)` (no shared boundary curve), not a
    // CoplanarFaces error. This is the contract Slice B's Union
    // fold relies on for multi-region sketches.
    let mut model = BRepModel::new();
    let face_a = add_xy_square_face(&mut model, 0.0, 0.0, 2.0, 2.0);
    let face_b = add_xy_square_face(&mut model, 10.0, 10.0, 12.0, 12.0);
    let options = BooleanOptions::default();
    let result = intersect_faces(&mut model, face_a, face_b, &options);
    match result {
        Ok(None) => {}
        Ok(Some(fi)) => panic!(
            "expected Ok(None) on coplanar disjoint; got Ok(Some(_)) with {} curves",
            fi.curves.len()
        ),
        Err(e) => panic!("expected Ok(None) on coplanar disjoint; got error {e:?}"),
    }
}

#[test]
fn intersect_faces_coplanar_overlapping_returns_imprint_cuts() {
    // Slice E: two coplanar faces whose outer loops properly cross
    // now produce per-face imprint cuts instead of an error. The
    // cuts populate `coplanar_curves_a` / `coplanar_curves_b` (the
    // shared `curves` list stays empty), and the existing
    // classify+select pipeline resolves Union/Intersect/Difference
    // on the resulting `OnBoundary` sub-faces.
    //
    // Geometry: A = [0,5]², B = [3,8]², overlap = [3,5]². Each
    // polygon contributes exactly two boundary sub-segments inside
    // the other (the two L-shaped halves around the overlap
    // corner), so we expect 2 cuts per side.
    let mut model = BRepModel::new();
    let face_a = add_xy_square_face(&mut model, 0.0, 0.0, 5.0, 5.0);
    let face_b = add_xy_square_face(&mut model, 3.0, 3.0, 8.0, 8.0);
    let options = BooleanOptions::default();
    let result = intersect_faces(&mut model, face_a, face_b, &options);
    let intersection = match result {
        Ok(Some(fi)) => fi,
        Ok(None) => panic!("imprint-merge produced no cuts for overlapping squares"),
        Err(e) => panic!("imprint-merge surfaced error: {e:?}"),
    };
    assert!(
        intersection.curves.is_empty(),
        "coplanar imprint-merge keeps the shared `curves` list empty; got {} entries",
        intersection.curves.len()
    );
    assert_eq!(
        intersection.coplanar_curves_a.len(),
        2,
        "expected 2 cuts on face_a (B's L-shaped boundary inside A); got {}",
        intersection.coplanar_curves_a.len()
    );
    assert_eq!(
        intersection.coplanar_curves_b.len(),
        2,
        "expected 2 cuts on face_b (A's L-shaped boundary inside B); got {}",
        intersection.coplanar_curves_b.len()
    );
}
