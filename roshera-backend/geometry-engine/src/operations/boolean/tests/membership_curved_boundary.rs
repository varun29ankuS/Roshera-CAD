//! Point-in-face on a CURVED face reads the face's boundary in its surface's
//! parameter space. It used to read it as the chords between the loop's
//! corner vertices: a curved edge between two corners became a straight
//! line, a loop of fewer than three corners (an ellipse closing on a seam)
//! gave no polygon at all and every point on the surface was "inside", and
//! inner loops (holes) were never tested. On a blister tray's drafted wall
//! the cone strip's curved edge to its NURBS neighbour sat 1.5e-3 off its
//! chord, so every cut trimmed on the cone stopped that far short of its
//! neighbour's (2026-12-09).

use super::*;

/// The cylinder's lateral face of `solid`.
fn lateral_face(model: &BRepModel, solid: SolidId) -> FaceId {
    let s = model.solids.get(solid).expect("result solid");
    s.all_shells()
        .iter()
        .filter_map(|sh| model.shells.get(*sh))
        .flat_map(|sh| sh.faces.iter().copied())
        .find(|&f| {
            model
                .faces
                .get(f)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .is_some_and(|s| s.as_any().downcast_ref::<Cylinder>().is_some())
        })
        .expect("a cylindrical lateral face")
}

/// One rim bounds two faces of a sphere: the cap on one side and everything
/// else. The loop's walk under the FACE normal says which (material on its
/// left), as the tessellator meshes it. The blister tray's dome cap is bounded
/// by a closed NURBS rim; read as "always the +v side", its membership was
/// inverted and the x = 0 section circle was kept on the sphere everywhere
/// BUT over the cap (2026-12-10).
///
/// Mutation: close every winding loop toward +v again -> the lower cap holds
/// the north pole and not the south -> RED.
#[test]
fn a_sphere_rim_bounds_the_cap_its_walk_keeps_on_its_left() {
    use crate::primitives::curve::{Circle, Curve as _};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::Sphere;

    let mut model = BRepModel::new();
    let sphere = Sphere::new(Point3::ORIGIN, 10.0).expect("sphere");
    let sid = model.surfaces.add(Box::new(sphere));
    // The rim at z = -6 (radius 8), as a NURBS (a STEP rim), turning
    // clockwise seen from +Z: under the outward normal of the LOWER cap that
    // walk keeps the lower cap on its left.
    let rim = Circle::new(Point3::new(0.0, 0.0, -6.0), -Vector3::Z, 8.0)
        .expect("rim")
        .to_nurbs();
    let range = rim.parameter_range();
    let start = rim.point_at(range.start).expect("rim start");
    let cid = model.curves.add(Box::new(rim));
    let v = model
        .vertices
        .add_unchecked_with_tolerance(start.x, start.y, start.z, 1e-6);
    let e = model.edges.add(Edge::new(
        0,
        v,
        v,
        cid,
        EdgeOrientation::Forward,
        crate::primitives::curve::ParameterRange::new(range.start, range.end),
    ));
    let mut lp = Loop::new(0, LoopType::Outer);
    lp.add_edge(e, true);
    let lid = model.loops.add(lp);
    let lower = model
        .faces
        .add(Face::new(0, sid, lid, FaceOrientation::Forward));
    let upper = model
        .faces
        .add(Face::new(0, sid, lid, FaceOrientation::Backward));

    let tol = Tolerance::default();
    let south = Point3::new(0.0, 0.0, -10.0);
    let north = Point3::new(0.0, 0.0, 10.0);
    let on = |f: FaceId, p: &Point3| is_point_in_face(&model, f, p, &tol).expect("membership");
    assert!(on(lower, &south), "the lower cap holds the south pole");
    assert!(
        !on(lower, &north),
        "the lower cap does not hold the north pole"
    );
    assert!(
        on(upper, &north),
        "its complement (Backward) holds the north pole"
    );
    assert!(
        !on(upper, &south),
        "its complement does not hold the south pole"
    );
}

/// A whole cylinder wall: its loop runs round the bottom rim, up the seam,
/// round the top rim BACKWARDS and down the seam. The rims are closed edges --
/// one start and end point -- so only the loop's stored orientation says
/// which way each runs; read both forwards, the parameter polygon spanned two
/// periods and points on the wall read as off it.
#[test]
fn every_point_round_a_whole_cylinder_wall_is_on_it() {
    let mut model = BRepModel::new();
    let cylinder = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 5.0, 20.0)
            .expect("cylinder"),
    );
    let wall = lateral_face(&model, cylinder);
    let tol = Tolerance::default();
    for k in 0..12 {
        let a = std::f64::consts::TAU * (k as f64 + 0.5) / 12.0;
        for z in [1.0, 10.0, 19.0] {
            let p = Point3::new(5.0 * a.cos(), 5.0 * a.sin(), z);
            assert!(
                is_point_in_face(&model, wall, &p, &tol).expect("membership"),
                "({:.2}, {:.2}, {z}) is on the wall",
                p.x,
                p.y
            );
        }
    }
}

/// A cylinder (r = 5, z in [0, 20]) whose top is cut away by a plane tilted
/// 20 degrees about X through (0, 0, 10): the wall's top edge is an ellipse,
/// at z = 10 + y tan 20 -- 11.82 over y = 5, 8.18 over y = -5. A point on the
/// cylinder above that edge is OFF the face; one below it is ON.
#[test]
fn a_point_above_an_oblique_cut_is_off_the_cylinder_wall() {
    let mut model = BRepModel::new();
    let cylinder = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_cylinder_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 5.0, 20.0)
            .expect("cylinder"),
    );
    let cutter = make_box(&mut model, (40.0, 40.0, 40.0));
    crate::operations::transform_solid(
        &mut model,
        cutter,
        crate::math::Matrix4::from_translation(&Vector3::new(0.0, 0.0, 30.0)),
        crate::operations::TransformOptions::default(),
    )
    .expect("lift the cutter to z = 10");
    crate::operations::transform_solid(
        &mut model,
        cutter,
        crate::math::Matrix4::rotation_axis(
            Point3::new(0.0, 0.0, 10.0),
            Vector3::X,
            20.0_f64.to_radians(),
        )
        .expect("rotation"),
        crate::operations::TransformOptions::default(),
    )
    .expect("tilt the cutter");
    let cut = boolean_operation(
        &mut model,
        cylinder,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("oblique cut");
    let wall = lateral_face(&model, cut);
    let tol = Tolerance::default();

    // Over y = -5 the wall stops at z = 8.18: z = 10.5 there is cut away.
    let above = Point3::new(0.0, -5.0, 10.5);
    assert!(
        !is_point_in_face(&model, wall, &above, &tol).expect("membership"),
        "a point above the oblique top edge is off the wall"
    );
    // Below the edge, on the same ruling: on the wall.
    let below = Point3::new(0.0, -5.0, 5.0);
    assert!(
        is_point_in_face(&model, wall, &below, &tol).expect("membership"),
        "a point below the oblique top edge is on the wall"
    );
    // Over y = +5 the wall reaches z = 11.82: z = 10.5 there is on it.
    let high_side = Point3::new(0.0, 5.0, 10.5);
    assert!(
        is_point_in_face(&model, wall, &high_side, &tol).expect("membership"),
        "a point below the edge on the high side is on the wall"
    );
}
