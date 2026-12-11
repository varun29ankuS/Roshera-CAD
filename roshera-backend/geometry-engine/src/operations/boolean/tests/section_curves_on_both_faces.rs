//! A section curve is bounded by BOTH faces of its pair.
//!
//! The blister tray's half-box cut (2026-12-10): the floor's x = 0 line was
//! trimmed only by the box face, because the floor's boundary carries NURBS
//! edges and the exact planar trim refuses such a face; and the dome's
//! x = 0 circle was "whole" on the sphere cap, because a sphere without
//! parameter limits was taken for the full sphere. Both ran past their faces
//! on the box face's side, split its section in the wrong places, and the
//! result had 16 open edges. A face that cannot trim a curve in closed form
//! trims it by membership, with ends at its exact corners.

use super::*;
use crate::primitives::curve::{Circle, Line, NurbsCurve, ParameterRange};

fn tol() -> Tolerance {
    Tolerance::default()
}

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

/// The planar face of `solid` whose plane is `x = x0`.
fn face_at_x(model: &BRepModel, solid: SolidId, x0: f64) -> FaceId {
    get_solid_faces(model, solid)
        .expect("faces")
        .into_iter()
        .find(|&f| {
            model
                .faces
                .get(f)
                .and_then(|face| model.surfaces.get(face.surface_id))
                .and_then(|s| s.as_any().downcast_ref::<Plane>())
                .is_some_and(|p| p.normal.x.abs() > 1.0 - 1e-9 && (p.origin.x - x0).abs() < 1e-9)
        })
        .expect("a face at x0")
}

/// The planar face of `solid` whose plane is `z = z0`.
fn face_at_z(model: &BRepModel, solid: SolidId, z0: f64) -> FaceId {
    get_solid_faces(model, solid)
        .expect("faces")
        .into_iter()
        .find(|&f| {
            model
                .faces
                .get(f)
                .and_then(|face| model.surfaces.get(face.surface_id))
                .and_then(|s| s.as_any().downcast_ref::<Plane>())
                .is_some_and(|p| p.normal.z.abs() > 1.0 - 1e-9 && (p.origin.z - z0).abs() < 1e-9)
        })
        .expect("a face at z0")
}

fn identity_maps(curve: Box<dyn Curve>) -> SurfaceIntersectionCurve {
    SurfaceIntersectionCurve {
        curve,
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
    }
}

/// Mutation: let an approximate planar boundary pass the line through again
/// -> the piece runs the box face's whole span, y -100..100 -> RED.
#[test]
fn a_line_ends_on_a_planar_faces_nurbs_edge() {
    let mut model = BRepModel::new();
    // The plate: x -50..50, y -30..30, z 0..20; its top is z = 20.
    let plate = placed_box(&mut model, 100.0, 60.0, 20.0, [0.0, 0.0, 0.0]);
    let top = face_at_z(&model, plate, 20.0);
    // Its y = +30 edge, re-carried as the same segment on a B-spline whose
    // parameters run 0..5 (as a STEP file writes it): the face's boundary is
    // now "approximate" to the exact planar trim.
    let lp = model
        .faces
        .get(top)
        .map(|f| f.outer_loop)
        .expect("top loop");
    let edges = model
        .loops
        .get(lp)
        .map(|l| l.edges.clone())
        .expect("loop edges");
    let mut swapped = false;
    for e in edges {
        let Some(edge) = model.edges.get(e).cloned() else {
            continue;
        };
        let (Some(a), Some(b)) = (
            model.vertices.get_position(edge.start_vertex),
            model.vertices.get_position(edge.end_vertex),
        ) else {
            continue;
        };
        if (a[1] - 30.0).abs() < 1e-9 && (b[1] - 30.0).abs() < 1e-9 {
            let nurbs = NurbsCurve::from_bspline(
                1,
                vec![Point3::new(a[0], a[1], a[2]), Point3::new(b[0], b[1], b[2])],
                vec![0.0, 0.0, 5.0, 5.0],
            )
            .expect("nurbs edge");
            let cid = model.curves.add(Box::new(nurbs));
            if let Some(m) = model.edges.get_mut(e) {
                m.curve_id = cid;
                m.param_range = ParameterRange::new(0.0, 5.0);
            }
            swapped = true;
        }
    }
    assert!(swapped, "the plate's y = 30 top edge exists");
    // The wall: x 0..40, y -100..100, z -10..40; its x = 0 face holds the cut.
    let wall_box = placed_box(&mut model, 40.0, 200.0, 50.0, [20.0, 0.0, -10.0]);
    let wall = face_at_x(&model, wall_box, 0.0);

    let line = Line::new(
        Point3::new(0.0, -1.0e6, 20.0),
        Point3::new(0.0, 1.0e6, 20.0),
    );
    let pieces = clip_surface_intersection_curve_to_faces(
        identity_maps(Box::new(line)),
        top,
        wall,
        &model,
        &tol(),
    )
    .expect("clip");
    let spans: Vec<(f64, f64)> = pieces
        .iter()
        .map(|c| {
            let a = c.curve.evaluate(0.0).expect("start").position;
            let b = c.curve.evaluate(1.0).expect("end").position;
            (a.y.min(b.y), a.y.max(b.y))
        })
        .collect();
    assert_eq!(spans.len(), 1, "one piece across the plate: {spans:?}");
    let (lo, hi) = spans[0];
    assert!(
        (lo + 30.0).abs() < 1e-9 && (hi - 30.0).abs() < 1e-9,
        "the cut spans the plate's top, y -30..30, ending on its edges: {spans:?}"
    );
}

/// A closed edge's corner just before its seam is found. The blister floor's
/// hole round a dome is ONE closed NURBS edge whose seam vertex sits 0.054
/// off the section plane; the nearest sample to the crossing was the seam
/// START, its bracket was clamped to the start's side, and the crossing just
/// before the seam END was never looked at -- the floor line stopped 6e-3
/// short of the ring's cut and the section never closed (2026-12-10).
///
/// Mutation: bracket only around the nearest sample, clamped to the edge's
/// range -> no corner -> RED.
#[test]
fn a_closed_edge_meets_a_plane_just_before_its_seam() {
    let exact = Circle::new(Point3::ORIGIN, Vector3::Z, 10.0)
        .expect("rim")
        .to_nurbs();
    // As a STEP rim is: closed within tolerance, its end a hair (5e-7) off
    // its start -- so the seam START is strictly the sample nearest p.
    let mut cps = exact.control_points.clone();
    if let Some(last) = cps.last_mut() {
        last.z += 5e-7;
    }
    let rim = NurbsCurve::new(
        exact.degree,
        cps,
        exact.weights.clone(),
        exact.knots.clone(),
    )
    .expect("rim");
    let range = rim.parameter_range();
    // The seam point and the way the rim leaves it; the plane across the
    // rim 0.05 BEHIND the seam meets it just before the rim's end.
    let seam = rim.point_at(range.start).expect("seam");
    let just_after = rim
        .point_at(range.start + 1e-6 * (range.end - range.start))
        .expect("just after the seam");
    let ahead = (just_after - seam).normalize().expect("unit");
    let p = seam - ahead * 0.05;
    let plane = Plane::from_point_normal(p, ahead).expect("plane");
    let q = edge_meets_surface_near(&rim, range.start, range.end, &plane, p, 1.0, &tol())
        .expect("the rim meets the plane next to p");
    assert!(
        (q - p).dot(&ahead).abs() < 1e-9 && ((q - Point3::ORIGIN).magnitude() - 10.0).abs() < 1e-9,
        "the corner is on the rim and on the plane: {q:?}"
    );
    assert!((q - p).magnitude() < 1e-3, "and next to p: {q:?}");
}

/// Mutation: read a planar face's outer loop alone again -> the bore's
/// centre is "on" the plate's top -> RED.
#[test]
fn a_point_in_a_planar_faces_hole_is_off_the_face() {
    let mut model = BRepModel::new();
    let plate = placed_box(&mut model, 40.0, 40.0, 4.0, [0.0, 0.0, 0.0]);
    let bore = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -1.0), Vector3::Z, 10.0, 6.0)
            .expect("bore"),
    );
    let holed = boolean_operation(
        &mut model,
        plate,
        bore,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("holed plate");
    let top = face_at_z(&model, holed, 4.0);
    let in_hole = is_point_in_face(&model, top, &Point3::new(0.0, 0.0, 4.0), &tol()).expect("test");
    let on_material =
        is_point_in_face(&model, top, &Point3::new(15.0, 0.0, 4.0), &tol()).expect("test");
    assert!(
        !in_hole,
        "the bore's centre is in the top face's hole, off the face"
    );
    assert!(
        on_material,
        "a point between the bore and the plate's edge is on the face"
    );
}

/// A planar face's membership reads its boundary as a polygon through samples
/// of its edges. At 24 samples an edge, a rim spanning most of a circle of
/// radius 3 sat 0.023 inside the true rim, so the bisected trim of a cap line
/// stopped 0.023 short of the rim -- outside the bracket the exact corner is
/// looked for in -- and the NURBS barrel's notch wall never closed
/// (2026-12-10). The polygon must follow its curves to within a sliver of the
/// smallest corner-search band (1e-3): a point 1e-3 inside the rim is on the
/// cap, wherever round the rim it sits, and one 1e-3 outside is off it.
///
/// Mutation: sample each edge a fixed 24 times again -> points between the
/// samples read off the cap -> RED.
#[test]
fn a_point_just_inside_a_round_caps_rim_is_on_the_cap() {
    let mut model = BRepModel::new();
    let rod = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 10.0, 6.0)
            .expect("rod"),
    );
    let top = face_at_z(&model, rod, 6.0);
    for k in 0..360 {
        let a = (k as f64).to_radians();
        let (c, s) = (a.cos(), a.sin());
        let inside = Point3::new(9.999 * c, 9.999 * s, 6.0);
        let outside = Point3::new(10.001 * c, 10.001 * s, 6.0);
        assert!(
            is_point_in_face(&model, top, &inside, &tol()).expect("test"),
            "1e-3 inside the rim at {k} deg is on the cap"
        );
        assert!(
            !is_point_in_face(&model, top, &outside, &tol()).expect("test"),
            "1e-3 outside the rim at {k} deg is off the cap"
        );
    }
}

/// A face is a CLOSED set: a point on its rim is on it. For a curved face the
/// membership read the rim's parameter `v` back through the surface's
/// footpoint and compared it with a boundary polygon through the same `v`,
/// so a point exactly on the rim was in or out by the last bit of rounding:
/// a countersink's top rim (the cone frustum's r = 9 circle, where the
/// plate's top meets it) read "off" the cone face, the rim was never cut and
/// the countersink vanished from the plate (2026-12-10). On the rim is on the
/// face; on the cone's surface a hair past the rim is not.
///
/// Mutation: drop the boundary-proximity reading for curved faces -> the rim
/// points read by rounding -> RED.
#[test]
fn a_point_on_a_cone_faces_rim_is_on_the_face() {
    use super::super::planar_boundary::point_on_face;
    use crate::primitives::surface::Cone;
    let mut model = BRepModel::new();
    let frustum = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cone_3d(Point3::new(-10.0, 5.0, 5.5), Vector3::Z, 4.5, 9.0, 4.5)
            .expect("frustum"),
    );
    let lateral = get_solid_faces(&model, frustum)
        .expect("faces")
        .into_iter()
        .find(|&f| {
            model
                .faces
                .get(f)
                .and_then(|face| model.surfaces.get(face.surface_id))
                .is_some_and(|s| s.as_any().downcast_ref::<Cone>().is_some())
        })
        .expect("the cone face");
    let centre = Point3::new(-10.0, 5.0, 10.0);
    for k in 0..72 {
        let a = (k as f64 * 5.0 + 0.37).to_radians();
        let radial = Vector3::new(a.cos(), a.sin(), 0.0);
        let on_rim = centre + radial * 9.0;
        assert!(
            point_on_face(&model, lateral, &on_rim, &tol()).expect("test"),
            "the top rim at {:.2} deg is on the cone face",
            a.to_degrees()
        );
        // On the cone's surface, 0.01 past the rim (the generator runs out
        // by 0.5 radially per unit up).
        let past = centre + radial * 9.005 + Vector3::new(0.0, 0.0, 0.01);
        assert!(
            !point_on_face(&model, lateral, &past, &tol()).expect("test"),
            "past the rim at {:.2} deg is off the cone face",
            a.to_degrees()
        );
    }
}

/// A face bounded only by its seams -- every edge of its loops walked once
/// down each side -- is its whole closed surface: a seam bounds nothing. The
/// full torus's loop of four seam walks was read as a polygon in (u, v), and
/// points on the z = 1 circles read off the face round a quarter of the
/// turn, so a slab's cut kept only an arc of each circle and the torus was
/// never split (2026-12-10).
///
/// Mutation: read a seams-only face's loop as a boundary again -> RED.
#[test]
fn every_point_of_a_full_torus_is_on_its_face() {
    let mut model = BRepModel::new();
    let ring = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_torus_3d(Point3::ORIGIN, Vector3::Z, 10.0, 3.0)
            .expect("torus"),
    );
    let faces = get_solid_faces(&model, ring).expect("faces");
    assert_eq!(faces.len(), 1, "a full torus is one face");
    let face = faces[0];
    for k in 0..72 {
        let u = (k as f64 * 5.0 + 0.37).to_radians();
        for j in 0..24 {
            let v = (j as f64 * 15.0 + 0.21).to_radians();
            let r = 10.0 + 3.0 * v.cos();
            let p = Point3::new(r * u.cos(), r * u.sin(), 3.0 * v.sin());
            assert!(
                is_point_in_face(&model, face, &p, &tol()).expect("test"),
                "the torus point at u {:.2} v {:.2} deg is on its face",
                u.to_degrees(),
                v.to_degrees()
            );
        }
    }
}

/// Mutation: take a sphere face without parameter limits for the full
/// sphere again -> the whole circle, half of it off the cap -> RED.
#[test]
fn a_circle_on_a_sphere_cap_stops_at_the_caps_rim() {
    let mut model = BRepModel::new();
    let ball = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_sphere_3d(Point3::ORIGIN, 10.0)
            .expect("sphere"),
    );
    // Keep z >= 0: the cap's rim is the equator.
    let upper = placed_box(&mut model, 40.0, 40.0, 20.0, [0.0, 0.0, 0.0]);
    let dome = boolean_operation(
        &mut model,
        ball,
        upper,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("hemisphere");
    let cap = get_solid_faces(&model, dome)
        .expect("faces")
        .into_iter()
        .find(|&f| {
            model
                .faces
                .get(f)
                .and_then(|face| model.surfaces.get(face.surface_id))
                .is_some_and(|s| s.surface_type() == SurfaceType::Sphere)
        })
        .expect("the spherical cap");
    // The partner: the x = 0 face of a box x 0..20, y -30..30, z -30..30.
    let wall_box = placed_box(&mut model, 20.0, 60.0, 60.0, [10.0, 0.0, -30.0]);
    let wall = face_at_x(&model, wall_box, 0.0);

    let circle = Circle::new(Point3::ORIGIN, Vector3::X, 10.0).expect("circle");
    let pieces = trim_circle_to_faces(
        identity_maps(Box::new(circle.clone())),
        &circle,
        cap,
        wall,
        &model,
        &tol(),
    )
    .expect("trim");
    assert_eq!(pieces.len(), 1, "one arc over the cap");
    let arc = &pieces[0].curve;
    for k in 0..=32 {
        let p = arc.evaluate(k as f64 / 32.0).expect("point").position;
        assert!(p.z >= -1e-9, "the arc leaves the cap at {p:?}");
    }
    for t in [0.0, 1.0] {
        let p = arc.evaluate(t).expect("end").position;
        assert!(
            p.z.abs() < 1e-9 && (p.y.abs() - 10.0).abs() < 1e-9,
            "the arc ends on the cap's rim, (0, +-10, 0): {p:?}"
        );
    }
}
