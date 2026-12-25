// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on a part whose flats and rounded corner are written as
//! splines, as many systems write them: cut right through those faces, and
//! the results written as the planes and the cylinder they are.

use std::f64::consts::PI;

use geometry_engine::math::bspline::KnotVector;
use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general;
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::NurbsCurve;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::{Cylinder, GeneralNurbsSurface, Plane, RuledSurface};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

/// 20 × 10 × 10 with one corner rounded to a radius of 5.
const BLOCK: f64 = 10.0 * (200.0 - 25.0 + 25.0 * PI / 4.0);

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

fn surfaces(m: &BRepModel, s: SolidId) -> Vec<u32> {
    let shell = m.solids.get(s).unwrap().outer_shell;
    let faces = &m.shells.get(shell).unwrap().faces;
    faces
        .iter()
        .map(|&f| m.faces.get(f).unwrap().surface_id)
        .collect()
}

fn count<T: 'static>(m: &BRepModel, s: SolidId) -> usize {
    let of = |id: &u32| m.surfaces.get(*id).unwrap().as_any().is::<T>();
    surfaces(m, s).iter().filter(|id| of(id)).count()
}

/// A sheet of straight lines from each point of one row to its fellow.
fn sheet(rows: Vec<Vec<Point3>>, weights: Vec<f64>, knots: Vec<f64>) -> GeneralNurbsSurface {
    let degree = knots.len() - rows.len() - 1;
    GeneralNurbsSurface {
        nurbs: NurbsSurface {
            weights: weights.iter().map(|&w| vec![w, w]).collect(),
            control_points: rows,
            knots_u: KnotVector::new(knots).unwrap(),
            knots_v: KnotVector::new(vec![0.0, 0.0, 1.0, 1.0]).unwrap(),
            degree_u: degree,
            degree_v: 1,
        },
    }
}

/// The block, every face of it a spline.
fn block(m: &mut BRepModel) -> SolidId {
    let line = |start: [f64; 2], end: [f64; 2]| ProfileEdge::Line { start, end };
    let corner = ProfileEdge::Nurbs {
        degree: 2,
        control_points: vec![[20.0, 5.0], [20.0, 10.0], [15.0, 10.0]],
        weights: Some(vec![1.0, 0.5_f64.sqrt(), 1.0]),
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    };
    let outer = vec![
        line([0.0, 0.0], [20.0, 0.0]),
        line([20.0, 0.0], [20.0, 5.0]),
        corner,
        line([15.0, 10.0], [0.0, 10.0]),
        line([0.0, 10.0], [0.0, 0.0]),
    ];
    let s = extrude_profile_regions(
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
    .unwrap();
    for id in surfaces(m, s) {
        let any = m.surfaces.get(id).unwrap().as_any();
        let new = if let Some(p) = any.downcast_ref::<Plane>() {
            let (u, v) = (p.u_dir * 40.0, p.normal.cross(&p.u_dir) * 40.0);
            let o = p.origin;
            sheet(
                vec![vec![o - u - v, o - u + v], vec![o + u - v, o + u + v]],
                vec![1.0; 2],
                vec![0.0, 0.0, 1.0, 1.0],
            )
        } else {
            let r = any.downcast_ref::<RuledSurface>().unwrap();
            let a = r.curve1.as_any().downcast_ref::<NurbsCurve>().unwrap();
            let b = r.curve2.as_any().downcast_ref::<NurbsCurve>().unwrap();
            let rows = (a.control_points.iter().zip(&b.control_points)).map(|(p, q)| vec![*p, *q]);
            sheet(rows.collect(), a.weights.clone(), a.knots.clone())
        };
        m.surfaces.replace(id, Box::new(new)).unwrap();
    }
    assert_eq!(count::<GeneralNurbsSurface>(m, s), 7);
    s
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// Both halves of the cut: sound, together the block, the inner one `inside`
/// where that is known, and no spline left in either.
fn halves(what: &str, tool: impl Fn(&mut BRepModel) -> SolidId, inside: Option<f64>) {
    let mut sum = 0.0;
    for op in [BooleanOp::Difference, BooleanOp::Intersection] {
        let mut m = BRepModel::new();
        let a = block(&mut m);
        let b = tool(&mut m);
        let got = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())
            .unwrap_or_else(|e| panic!("{what} {op:?}: {e}"));
        assert!(m.certify_solid(got).is_sound(), "{what} {op:?}");
        assert_eq!(count::<GeneralNurbsSurface>(&m, got), 0, "{what} {op:?}");
        assert!(count::<Cylinder>(&m, got) > 0, "{what} {op:?}");
        let v = volume(&m, got);
        if let (BooleanOp::Intersection, Some(want)) = (op, inside) {
            assert!((v - want).abs() < 1e-7, "{what}: {v} for {want}");
        }
        sum += v;
    }
    assert!((sum - BLOCK).abs() < 1e-6, "{what}: {sum} for {BLOCK}");
}

/// A block over x from `x` on, turned about y by `angle`.
fn saw(m: &mut BRepModel, x: f64, angle: f64) -> SolidId {
    let s = solid(
        TopologyBuilder::new(m)
            .create_box_3d(40.0, 60.0, 60.0)
            .unwrap(),
    );
    let to = Matrix4::from_translation(&Vector3::new(x, 5.0, 5.0))
        * Matrix4::from_axis_angle(&Vector3::Y, angle).unwrap()
        * Matrix4::from_translation(&Vector3::new(20.0, 0.0, 0.0));
    transform_solid(m, s, to, TransformOptions::default()).unwrap();
    s
}

#[test]
fn a_saw_through_splines_that_are_flats_and_a_cylinder() {
    // Under the round from x = 17 on: 5 + √(25 − (x − 15)²) high.
    let under = |s: f64| 0.5 * (s * (25.0 - s * s).sqrt() + 25.0 * (s / 5.0).asin());
    let area = 15.0 + under(5.0) - under(2.0);
    halves("square", |m| saw(m, 17.0, 0.0), Some(10.0 * area));
    halves("slanted", |m| saw(m, 17.0, 0.2), None);
}

#[test]
fn a_drill_through_splines_that_are_flats_and_a_cylinder() {
    let along = |at: Point3, d: Vector3| {
        move |m: &mut BRepModel| {
            solid(
                TopologyBuilder::new(m)
                    .create_cylinder_3d(at, d, 1.5, 40.0)
                    .unwrap(),
            )
        }
    };
    // Straight through the two ends beside the round, then in at the round.
    let down = along(Point3::new(17.0, 6.0, -10.0), Vector3::Z);
    halves("hole down", down, Some(22.5 * PI));
    let across = along(Point3::new(17.5, -10.0, 5.0), Vector3::Y);
    halves("hole across", across, None);
}
