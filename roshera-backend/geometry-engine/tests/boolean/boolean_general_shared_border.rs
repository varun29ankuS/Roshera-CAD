// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A block under a spline of heights beside another block, the two meeting in
//! a wall whose top is the spline's own straight border: the border is split
//! and joined as any edge is, and the spline is cut by nothing.

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::boolean_general::{self, GeneralBooleanError};
use geometry_engine::operations::height_field::{height_field_solid, HeightField};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions, CommonOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const CUBIC: [f64; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];

/// How far the top rises over the wall, by row away from it and by place
/// along it: down at one end, up at the other, level in between.
fn heights() -> Vec<Vec<f64>> {
    (0..4)
        .map(|i| (0..4).map(|j| 9.0 + i as f64 * (j as f64 - 1.2)).collect())
        .collect()
}

/// The turned block's volume: a cubic over one span is worth the mean of its
/// control heights, over 11 × 17.
fn under() -> f64 {
    11.0 * 17.0 * heights().iter().flatten().sum::<f64>() / 16.0
}

/// The poses both blocks are built in: as they stand, and turned off every
/// axis.
fn poses() -> [Matrix4; 2] {
    let turned = Matrix4::from_translation(&Vector3::new(3.0, -5.0, 2.0))
        * Matrix4::rotation_z(0.7)
        * Matrix4::rotation_x(0.4);
    [Matrix4::IDENTITY, turned]
}

/// The block under the spline: x 0..11, y −6..11, the wall at x = 0.
fn slab(m: &mut BRepModel, pose: &Matrix4) -> SolidId {
    let field = HeightField {
        origin: pose.transform_point(&Point3::new(0.0, -6.0, 0.0)),
        x_axis: pose.transform_vector(&Vector3::X),
        y_axis: pose.transform_vector(&Vector3::Y),
        size: [11.0, 17.0],
        knots_u: CUBIC.to_vec(),
        knots_v: CUBIC.to_vec(),
        heights: heights(),
    };
    height_field_solid(m, &field, &CommonOptions::default()).unwrap()
}

fn block(m: &mut BRepModel, pose: &Matrix4, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let made = TopologyBuilder::new(m)
        .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
        .unwrap();
    let GeometryId::Solid(id) = made else {
        panic!("not a solid: {made:?}")
    };
    let mid = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let place = Matrix4::from_translation(&Vector3::new(mid[0], mid[1], mid[2]));
    transform_solid(m, id, *pose * place, TransformOptions::default()).unwrap();
    id
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    let whole = integrate_solid_exact_boundary(s, m, 1.0).unwrap();
    whole.properties.volume
}

fn splines(m: &BRepModel, s: SolidId) -> usize {
    let shell = m.shells.get(m.solids.get(s).unwrap().outer_shell).unwrap();
    let kind = |f: &u32| {
        let on = m.faces.get(*f).unwrap().surface_id;
        m.surfaces.get(on).unwrap().surface_type()
    };
    let is_spline = |f: &&u32| !matches!(kind(f), SurfaceType::Plane);
    shell.faces.iter().filter(is_spline).count()
}

/// The two joined, given either way round, and each cut from the other: every
/// result sound and of the volume the two have.
fn beside(what: &str, lo: [f64; 3], hi: [f64; 3]) {
    let of_block: f64 = (0..3).map(|k| hi[k] - lo[k]).product();
    for (k, pose) in poses().iter().enumerate() {
        for (op, slab_first, want) in [
            (BooleanOp::Union, false, of_block + under()),
            (BooleanOp::Union, true, of_block + under()),
            (BooleanOp::Difference, false, of_block),
            (BooleanOp::Difference, true, under()),
        ] {
            let what = format!("{what}, pose {k}, {op:?}, slab first {slab_first}");
            let mut m = BRepModel::new();
            let (a, b) = (slab(&mut m, pose), block(&mut m, pose, lo, hi));
            let (a, b) = if slab_first { (a, b) } else { (b, a) };
            let got = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!(m.certify_solid(got).is_sound(), "{what}");
            let v = volume(&m, got);
            assert!((v - want).abs() < 1e-6 * want, "{what}: {v} for {want}");
            let tops = usize::from(slab_first || op == BooleanOp::Union);
            assert_eq!(splines(&m, got), tops, "{what}");
        }
    }
}

/// Wall to wall, edge on edge.
#[test]
fn a_spline_top_ends_on_the_other_top_edge() {
    beside("the same wall", [-8.0, -6.0, 0.0], [0.0, 11.0, 9.0]);
}

/// The border ends inside the other wall, or the other wall's corners stand
/// on the border.
#[test]
fn a_spline_top_ends_on_part_of_a_wall() {
    beside("a higher wall", [-8.0, -6.0, 0.0], [0.0, 11.0, 14.0]);
    beside("a wider wall", [-8.0, -9.0, 0.0], [0.0, 13.0, 9.0]);
    beside("a narrower wall", [-8.0, -2.0, 0.0], [0.0, 5.0, 9.0]);
    beside("a larger wall", [-8.0, -9.0, -3.0], [0.0, 13.0, 12.0]);
    beside("a wall in it", [-8.0, -2.0, 2.0], [0.0, 5.0, 7.0]);
}

/// Past the wall by any amount it is another matter: the tops cross or lie on
/// each other, and nothing is told of an edge they share.
#[test]
fn a_block_that_reaches_under_the_spline_is_no_neighbour() {
    let mut m = BRepModel::new();
    let pose = Matrix4::IDENTITY;
    let slab = slab(&mut m, &pose);
    let block = block(&mut m, &pose, [-8.0, -6.0, 0.0], [2.0, 11.0, 9.0]);
    let of = BooleanOptions::default();
    match boolean_general::boolean(&mut m, block, slab, BooleanOp::Union, of) {
        // The spline crosses the flat top in its border and across it.
        Err(GeneralBooleanError::UnsupportedSurface { .. }) => {}
        other => panic!("{other:?}"),
    }
}
