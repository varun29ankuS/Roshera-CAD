//! The lone-cylinder membership shortcut covers ONE finite cylinder only
//! (module review finding #5, `Research/2026-12-06-boolean-module-review.md`).
//!
//! `point_inside_cylinder_solid` answers `radial < r && axial in [h0, h1]` for a
//! solid whose faces are coaxial cylinder laterals plus perpendicular caps. It
//! took `[h0, h1]` from the FIRST lateral it met, so a cylinder cut into two
//! lumps -- each lateral with its own height range -- classified every point of
//! the other lump as Outside, before the general classifier was ever asked.

use super::*;
use crate::math::Matrix4;
use crate::operations::transform::{transform_solid, TransformOptions};

/// A `w x d x h` box centred at `(cx, cy)` spanning `z0 .. z0 + h`.
fn placed_box(m: &mut BRepModel, w: f64, d: f64, h: f64, cx: f64, cy: f64, z0: f64) -> SolidId {
    let s = expect_solid(TopologyBuilder::new(m).create_box_3d(w, d, h).expect("box"));
    transform_solid(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(cx, cy, z0 + h / 2.0)),
        TransformOptions::default(),
    )
    .expect("place box");
    s
}

/// Cylinder r = 5, z 0..20, minus the slab z 4..6: two coaxial lumps, z 0..4
/// and z 6..20.
fn two_lump_cylinder(m: &mut BRepModel) -> SolidId {
    let cyl = expect_solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::ORIGIN, Vector3::Z, 5.0, 20.0)
            .expect("cylinder"),
    );
    let slab = placed_box(m, 20.0, 20.0, 2.0, 0.0, 0.0, 4.0);
    boolean_operation(
        m,
        cyl,
        slab,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("cylinder minus slab")
}

/// Mutation: take `[h0, h1]` from the first lateral again -> one lump's centre
/// reads Outside -> RED.
#[test]
fn both_lumps_of_a_cut_cylinder_classify_inside() {
    let mut m = BRepModel::new();
    let s = two_lump_cylinder(&mut m);
    let tol = Tolerance::default();
    let at = |m: &BRepModel, z: f64| {
        classify_point_relative_to_solid(m, Point3::new(0.0, 0.0, z), s, &tol).expect("classify")
    };
    assert_eq!(at(&m, 2.0), FaceClassification::Inside, "lower lump");
    assert_eq!(at(&m, 10.0), FaceClassification::Inside, "upper lump");
    assert_eq!(at(&m, 5.0), FaceClassification::Outside, "the cut gap");
}

/// The pipeline consequence: a box wholly inside the LOWER lump, intersected
/// with the two-lump solid, is the box (4 x 4 x 2 = 32), not `EmptyResult`.
#[test]
fn a_box_inside_the_lower_lump_survives_intersection() {
    let mut m = BRepModel::new();
    let s = two_lump_cylinder(&mut m);
    let inner = placed_box(&mut m, 4.0, 4.0, 2.0, 0.0, 0.0, 1.0);
    let out = boolean_operation(
        &mut m,
        s,
        inner,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("the box inside the lower lump is the intersection");
    let v = m.calculate_solid_volume(out).expect("volume");
    assert!(
        (v - 32.0).abs() < 1e-6,
        "intersection volume {v}, expected 32"
    );
}
