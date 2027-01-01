// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on a part with a freeform face, cut clear of that face:
//! the face goes into the result as it was, and only a cut that reaches it
//! changes it.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

/// The plate's volume: 40 × 30, and 37.5 more under the spline, 10 thick.
const PLATE: f64 = 12_375.0;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

/// A plate over z 0..10 whose side near x = 40 is a cubic, `y = 30 t`.
fn plate(m: &mut BRepModel) -> SolidId {
    let line = |start, end| ProfileEdge::Line { start, end };
    let outer = vec![
        line([0.0, 0.0], [40.0, 0.0]),
        ProfileEdge::Nurbs {
            degree: 3,
            control_points: vec![[40.0, 0.0], [55.0, 10.0], [30.0, 20.0], [40.0, 30.0]],
            weights: None,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        },
        line([40.0, 30.0], [0.0, 30.0]),
        line([0.0, 30.0], [0.0, 0.0]),
    ];
    extrude_profile_regions(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: Vec::new(),
        }],
        10.0,
        None,
        Tolerance::default(),
    )
    .unwrap()
}

/// A Ø10 rod standing at `(x, y)` over z -10..20.
fn rod(m: &mut BRepModel, x: f64, y: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(x, y, -10.0), Vector3::Z, 5.0, 30.0)
            .unwrap(),
    )
}

/// A block over `lo..hi`.
fn block(m: &mut BRepModel, lo: [f64; 3], hi: [f64; 3]) -> SolidId {
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
            .unwrap(),
    );
    let mid = |k: usize| 0.5 * (lo[k] + hi[k]);
    let pose = Matrix4::from_translation(&Vector3::new(mid(0), mid(1), mid(2)));
    transform_solid(m, id, pose, TransformOptions::default()).unwrap();
    id
}

/// The faces of `s` that are not planes, cylinders, cones, balls or rings:
/// what each is, written out, with its permanent id.
fn free_faces(m: &BRepModel, s: SolidId) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for shell in m.solids.get(s).unwrap().all_shells() {
        for &f in &m.shells.get(shell).unwrap().faces {
            let face = m.faces.get(f).unwrap();
            let surface = m.surfaces.get(face.surface_id).unwrap();
            if ["Plane", "Cylinder", "Cone", "Sphere", "Torus"].contains(&surface.type_name()) {
                continue;
            }
            out.push((format!("{surface:?}"), format!("{:?}", m.face_pid(f))));
        }
    }
    out.sort();
    out
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// `op` of the plate and what `tool` makes has volume `want`, is sound, and
/// keeps the spline side as it was where `kept`.
fn cut(op: BooleanOp, tool: impl Fn(&mut BRepModel) -> SolidId, want: f64, kept: bool) {
    for swapped in [false, true] {
        if swapped && op == BooleanOp::Difference {
            continue;
        }
        let mut m = BRepModel::new();
        let a = plate(&mut m);
        let b = tool(&mut m);
        let side = free_faces(&m, a);
        assert_eq!(side.len(), 1, "one spline side");
        let (x, y) = if swapped { (b, a) } else { (a, b) };
        let got = boolean_general::boolean(&mut m, x, y, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?} swapped {swapped}: {e}"));
        let v = volume(&m, got);
        assert!(
            (v - want).abs() <= 1e-9 * want,
            "{op:?} swapped {swapped}: volume {v}, want {want}"
        );
        let truth = m.ground_truth(got).unwrap();
        assert!(truth.certificate.is_sound(), "{:?}", truth.certificate);
        let after = free_faces(&m, got);
        if kept {
            assert_eq!(
                after, side,
                "{op:?} swapped {swapped}: the spline side moved"
            );
        } else {
            assert!(after.is_empty(), "{op:?}: {after:?}");
        }
    }
}

#[test]
fn a_hole_clear_of_a_spline_side() {
    let bore = 25.0 * PI;
    let at = |m: &mut BRepModel| rod(m, 15.0, 15.0);
    cut(BooleanOp::Difference, at, PLATE - 10.0 * bore, true);
    cut(BooleanOp::Union, at, PLATE + 20.0 * bore, true);
    cut(BooleanOp::Intersection, at, 10.0 * bore, false);
}

#[test]
fn a_saw_clear_of_a_spline_side_leaves_it_on_one_half() {
    // x < 20 taken off, and the other way about.
    let near = |m: &mut BRepModel| block(m, [-5.0, -5.0, -5.0], [20.0, 35.0, 15.0]);
    cut(BooleanOp::Difference, near, PLATE - 6000.0, true);
    cut(BooleanOp::Intersection, near, 6000.0, false);
    let far = |m: &mut BRepModel| block(m, [20.0, -5.0, -5.0], [80.0, 35.0, 15.0]);
    cut(BooleanOp::Intersection, far, PLATE - 6000.0, true);
    cut(BooleanOp::Difference, far, 6000.0, false);
}

/// A plate standing inside a block: every face of the plate is clear of every
/// face of the block, so no cut tells which side the plate is on.
#[test]
fn a_spline_sided_plate_taken_out_of_the_middle_of_a_block() {
    let mut m = BRepModel::new();
    let hole = plate(&mut m);
    let b = block(&mut m, [-20.0, -20.0, -20.0], [80.0, 60.0, 40.0]);
    let got = boolean_general::boolean(
        &mut m,
        b,
        hole,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let want = 100.0 * 80.0 * 60.0 - PLATE;
    let v = volume(&m, got);
    assert!((v - want).abs() <= 1e-9 * want, "volume {v}, want {want}");
}

/// The spline side of the hollow the plate left looks into it, and runs its
/// loop the other way round: a second cut, clear of it, still sews it.
#[test]
fn a_block_with_a_spline_sided_hollow_is_cut_again() {
    let mut m = BRepModel::new();
    let hole = plate(&mut m);
    let b = block(&mut m, [-20.0, -20.0, -20.0], [80.0, 60.0, 40.0]);
    let hollow = boolean_general::boolean(
        &mut m,
        b,
        hole,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let saw = block(&mut m, [60.0, -30.0, -30.0], [90.0, 70.0, 50.0]);
    let got = boolean_general::boolean(
        &mut m,
        hollow,
        saw,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let want = 80.0 * 80.0 * 60.0 - PLATE;
    let v = volume(&m, got);
    assert!((v - want).abs() <= 1e-9 * want, "volume {v}, want {want}");
}

/// A tall post with four spline sides, bored deep from its top through a
/// wider mouth. From down the bore every ray meets a spline side first, which
/// tells nothing; from the mouth one leaves by the top, and the bore is on
/// the side its mouth is.
#[test]
fn a_deep_bore_between_spline_sides_is_placed_by_its_mouth() {
    let corners = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
    // Each side bulges out as far as it does in, so the section keeps 20 × 20.
    let side = |k: usize| {
        let (a, b): ([f64; 2], [f64; 2]) = (corners[k], corners[(k + 1) % 4]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let at = |f: f64, out: f64| {
            [
                a[0] + f * dx + out * dy / 20.0,
                a[1] + f * dy - out * dx / 20.0,
            ]
        };
        ProfileEdge::Nurbs {
            degree: 3,
            control_points: vec![a, at(1.0 / 3.0, 4.0), at(2.0 / 3.0, -4.0), b],
            weights: None,
            knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        }
    };
    let mut m = BRepModel::new();
    let post = extrude_profile_regions(
        &mut m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges((0..4).map(side).collect()),
            holes: Vec::new(),
        }],
        400.0,
        None,
        Tolerance::default(),
    )
    .unwrap();
    let mut round = |z: f64, r: f64, h: f64| {
        solid(
            TopologyBuilder::new(&mut m)
                .create_cylinder_3d(Point3::new(10.0, 10.0, z), Vector3::Z, r, h)
                .unwrap(),
        )
    };
    let (deep, mouth) = (round(200.0, 2.0, 197.0), round(396.0, 4.0, 14.0));
    let mut op = |a, b, op| {
        boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{op:?}: {e}"))
    };
    let tool = op(deep, mouth, BooleanOp::Union);
    let got = op(post, tool, BooleanOp::Difference);
    let want = 160_000.0 - PI * (4.0 * 196.0 + 16.0 * 4.0);
    let v = volume(&m, got);
    assert!((v - want).abs() <= 1e-9 * want, "volume {v}, want {want}");
}

/// The rod's disc as far as the side, by strips along `x` and the midpoint
/// rule.
#[test]
fn a_hole_through_the_spline_side_is_cut() {
    const STEPS: usize = 400_000;
    let side = |t: f64| {
        let u = 1.0 - t;
        40.0 * u * u * u + 165.0 * t * u * u + 90.0 * t * t * u + 40.0 * t * t * t
    };
    let step = PI / STEPS as f64;
    let area: f64 = (0..STEPS)
        .map(|k| {
            let (sin, cos) = (-0.5 * PI + step * (k as f64 + 0.5)).sin_cos();
            let (x, half) = (41.0, 5.0 * cos);
            let end = side((15.0 + 5.0 * sin) / 30.0);
            ((x + half).min(end) - (x - half)).max(0.0) * half * step
        })
        .sum();
    let mut m = BRepModel::new();
    let a = plate(&mut m);
    let b = rod(&mut m, 41.0, 15.0);
    let options = BooleanOptions::default();
    let got = boolean_general::boolean(&mut m, a, b, BooleanOp::Difference, options).unwrap();
    let (v, want) = (volume(&m, got), PLATE - 10.0 * area);
    assert!((v - want).abs() <= 1e-7 * want, "volume {v}, want {want}");
    assert!(m.ground_truth(got).unwrap().certificate.is_sound());
}
