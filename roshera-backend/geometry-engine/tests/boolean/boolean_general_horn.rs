// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A torus face that reaches the point where its tube closes on the axis (a
//! horn torus's pinch), as a round run down to a corner leaves in imported
//! parts (CADGenBench 118: a patch of three edges, two of them meeting there).
//! The point has no angle about the axis, so no chart draws the face: it is
//! taken whole where the cut is clear of it, and refused where it is not.

use std::f64::consts::PI;

use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_general, BooleanOp, BooleanOptions};
use geometry_engine::primitives::curve::{Arc, Curve, Line, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::face::{Face, FaceOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::shell::{Shell, ShellType};
use geometry_engine::primitives::solid::Solid;
use geometry_engine::primitives::surface::{Cylinder, Plane, Surface, Torus};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

/// A quarter of a rod of radius 3 from z = 3 to 10, whose wall runs down on a
/// horn torus's inside (both radii 3) to a point at the origin.
fn quarter(m: &mut BRepModel) -> u32 {
    let p = |x: f64, y: f64, z: f64| Point3::new(x, y, z);
    let at = [
        p(0., 0., 0.),
        p(3., 0., 3.),
        p(0., 3., 3.),
        p(3., 0., 10.),
        p(0., 3., 10.),
        p(0., 0., 10.),
    ];
    let v: Vec<u32> = at
        .iter()
        .map(|q| m.vertices.add_unchecked(q.x, q.y, q.z))
        .collect();
    let arc = |c: Point3, n: Vector3, from: Point3| -> Box<dyn Curve> {
        let mut a = Arc::new(c, n, 3.0, 0.0, PI / 2.0).unwrap();
        a.x_axis = (from - c) * (1.0 / 3.0);
        Box::new(a)
    };
    let line = |a: usize, b: usize| -> Box<dyn Curve> { Box::new(Line::new(at[a], at[b])) };
    let z = Vector3::Z;
    let curves: Vec<(usize, usize, Box<dyn Curve>)> = vec![
        // 0, 1: from the pinch up to the rod's wall, about (3, 0, 0), (0, 3, 0).
        (0, 1, arc(p(3., 0., 0.), Vector3::Y, at[0])),
        (0, 2, arc(p(0., 3., 0.), -Vector3::X, at[0])),
        // 2, 3: the quarter circles at z = 3 and z = 10.
        (1, 2, arc(p(0., 0., 3.), z, at[1])),
        (3, 4, arc(p(0., 0., 10.), z, at[3])),
        // 4 to 8.
        (1, 3, line(1, 3)),
        (2, 4, line(2, 4)),
        (3, 5, line(3, 5)),
        (4, 5, line(4, 5)),
        (0, 5, line(0, 5)),
    ];
    let e: Vec<u32> = curves
        .into_iter()
        .map(|(a, b, c)| {
            for (k, t) in [(a, 0.0), (b, 1.0)] {
                assert!(
                    c.point_at(t).unwrap().distance(&at[k]) < 1e-12,
                    "an edge misses its vertex"
                );
            }
            let c = m.curves.add(c);
            m.edges.add(Edge::new(
                0,
                v[a],
                v[b],
                c,
                EdgeOrientation::Forward,
                ParameterRange::unit(),
            ))
        })
        .collect();
    let plane = |n: Vector3, x: Vector3, o: Point3| -> Box<dyn Surface> {
        Box::new(Plane::new(o, n, x).unwrap())
    };
    let faces: Vec<(Box<dyn Surface>, FaceOrientation, Vec<(usize, bool)>)> = vec![
        // Outward is away from the axis: into the tube.
        (
            // The ring's radius a rounding over the tube's, as part 118 has it.
            Box::new(Torus::new(at[0], z, 3.000000000000001, 3.0).unwrap()),
            FaceOrientation::Backward,
            vec![(1, true), (2, false), (0, false)],
        ),
        (
            Box::new(Cylinder::new(at[0], z, 3.0).unwrap()),
            FaceOrientation::Forward,
            vec![(2, true), (5, true), (3, false), (4, false)],
        ),
        (
            plane(-Vector3::Y, Vector3::X, at[0]),
            FaceOrientation::Forward,
            vec![(0, true), (4, true), (6, true), (8, false)],
        ),
        (
            plane(-Vector3::X, Vector3::Y, at[0]),
            FaceOrientation::Forward,
            vec![(8, true), (7, false), (5, false), (1, false)],
        ),
        (
            plane(z, Vector3::X, at[5]),
            FaceOrientation::Forward,
            vec![(3, true), (7, true), (6, false)],
        ),
    ];
    let mut shell = Shell::new(0, ShellType::Closed);
    for (s, o, uses) in faces {
        let s = m.surfaces.add(s);
        let mut lp = Loop::new(0, LoopType::Outer);
        for (k, fwd) in uses {
            lp.add_edge(e[k], fwd);
        }
        let lp = m.loops.add(lp);
        shell.add_face(m.faces.add(Face::new(0, s, lp, o)));
    }
    let shell = m.shells.add(shell);
    m.solids.add(Solid::new(0, shell))
}

#[test]
fn a_face_at_a_tubes_closing_point_does_not_stop_a_cut_clear_of_it() {
    // ∫₀³ (π/4)(3 − √(9 − z²))² dz.
    let horn = PI / 4.0 * (45.0 - 13.5 * PI);
    let whole = horn + 7.0 * PI * 9.0 / 4.0;
    let cut = |op: BooleanOp, from: f64| {
        let mut m = BRepModel::new();
        let a = quarter(&mut m);
        let c = m.certify_solid(a);
        assert!(c.is_sound(), "the operand: {:?}", c.errors);
        let exact =
            geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
        let v = exact(a, &m, 1.0).unwrap().properties.volume;
        assert!(
            (v / whole - 1.0).abs() < 1e-12,
            "the operand, exactly: {v} for {whole}"
        );
        let v = m.calculate_solid_volume(a).unwrap();
        assert!(
            (v / whole - 1.0).abs() < 1e-9,
            "the operand: {v} for {whole}"
        );
        let GeometryId::Solid(b) = TopologyBuilder::new(&mut m)
            .create_box_3d(9.0, 9.0, 8.0)
            .unwrap()
        else {
            panic!("not a solid")
        };
        let to =
            geometry_engine::math::Matrix4::from_translation(&Vector3::new(0.3, 0.2, from + 4.0));
        transform_solid(&mut m, b, to, TransformOptions::default()).unwrap();
        let id = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())?;
        let c = m.certify_solid(id);
        assert!(c.is_sound(), "{op:?}: {:?}", c.errors);
        Ok::<f64, boolean_general::GeneralBooleanError>(m.calculate_solid_volume(id).unwrap())
    };
    let left = cut(BooleanOp::Difference, 6.0).unwrap();
    let taken = cut(BooleanOp::Intersection, 6.0).unwrap();
    assert!((taken / (PI * 9.0) - 1.0).abs() < 1e-9, "{taken}");
    assert!(
        ((left + taken) / whole - 1.0).abs() < 1e-9,
        "{left} + {taken} for {whole}"
    );
    // A cut through the face itself is refused, by the face's name.
    let through = cut(BooleanOp::Difference, 1.5).unwrap_err();
    assert!(
        matches!(
            through,
            boolean_general::GeneralBooleanError::UnsupportedSurface { .. }
        ),
        "{through}"
    );
}
