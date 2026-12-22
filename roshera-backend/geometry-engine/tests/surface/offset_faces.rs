//! Offsetting a face of a real solid: the new face's surface is the distance
//! off the old one, and its edges lie on it.

// Reason: test crate -- a panic is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use geometry_engine::math::{Point3, Tolerance, Vector3};
use geometry_engine::operations::extrude::{extrude_profile, ExtrudeOptions};
use geometry_engine::operations::offset::{offset_face, OffsetOptions, OffsetType};
use geometry_engine::operations::revolve::{revolve_profile, RevolveOptions};
use geometry_engine::primitives::curve::{Curve, Ellipse, Line, NurbsCurve, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::BRepModel;

fn p(x: f64, y: f64) -> Point3 {
    Point3::new(x, y, 0.0)
}

/// Edges round `corners`, straight but for the one from corner `at`, which
/// follows `curve`.
fn outline(m: &mut BRepModel, corners: &[Point3], at: usize, curve: &dyn Curve) -> Vec<u32> {
    let n = corners.len();
    let ids: Vec<_> = corners
        .iter()
        .map(|c| m.vertices.add(c.x, c.y, c.z))
        .collect();
    (0..n)
        .map(|i| {
            let j = (i + 1) % n;
            let c: Box<dyn Curve> = if i == at {
                curve.clone_box()
            } else {
                Box::new(Line::new(corners[i], corners[j]))
            };
            let r = c.parameter_range();
            let c = m.curves.add(c);
            m.edges.add(Edge::new(
                0,
                ids[i],
                ids[j],
                c,
                EdgeOrientation::Forward,
                ParameterRange::new(r.start, r.end),
            ))
        })
        .collect()
}

fn check(m: &mut BRepModel, solid: SolidId, wants: &str) {
    let shell = m.solids.get(solid).unwrap().outer_shell;
    let faces = m.shells.get(shell).unwrap().faces.clone();
    let tol = Tolerance::default();
    let mut seen = false;
    for f in faces {
        let old = m.faces.get(f).unwrap().surface_id;
        let old = m.surfaces.get(old).unwrap().clone_box();
        seen |= old.type_name() == wants;
        for d in [0.4, -0.4] {
            let options = OffsetOptions {
                offset_type: OffsetType::Distance(d),
                ..OffsetOptions::default()
            };
            let made = offset_face(m, f, options).unwrap();
            let face = m.faces.get(made).unwrap();
            let new = m.surfaces.get(face.surface_id).unwrap();
            let edges = m.loops.get(face.outer_loop).unwrap().edges.clone();
            for e in edges {
                let edge = m.edges.get(e).unwrap();
                for k in 0..=12 {
                    let q = edge.evaluate(k as f64 / 12.0, &m.curves).unwrap();
                    let (u, v) = new.closest_point(&q, tol).unwrap();
                    let off = new.point_at(u, v).unwrap().distance(&q);
                    assert!(
                        off < 1e-5,
                        "{}: {} at {k} is {off} off its face, at {q:?} not {:?}, offset {d}",
                        old.type_name(),
                        m.curves.get(edge.curve_id).unwrap().type_name(),
                        new.point_at(u, v).unwrap()
                    );
                    let (u, v) = old.closest_point(&q, tol).unwrap();
                    let away = old.point_at(u, v).unwrap().distance(&q);
                    assert!(
                        (away - d.abs()).abs() < 1e-5,
                        "{}: {away} off the face, not {d}",
                        old.type_name()
                    );
                }
            }
        }
    }
    assert!(seen, "no {wants} face to offset");
}

#[test]
fn a_wall_drawn_out_from_an_ellipse() {
    let mut m = BRepModel::new();
    let quarter = Ellipse::new(p(0.0, 0.0), Vector3::X, Vector3::Y, 8.0, 5.0)
        .unwrap()
        .subcurve(0.0, std::f64::consts::FRAC_PI_2)
        .unwrap();
    let corners = [p(0.0, 0.0), p(8.0, 0.0), p(0.0, 5.0)];
    let edges = outline(&mut m, &corners, 1, quarter.as_ref());
    let options = ExtrudeOptions {
        direction: Vector3::Z,
        distance: 6.0,
        ..ExtrudeOptions::default()
    };
    let solid = extrude_profile(&mut m, edges, options).unwrap();
    check(&mut m, solid, "RuledSurface");
}

#[test]
fn a_wall_turned_from_a_spline() {
    let mut m = BRepModel::new();
    let through = [p(6.0, 0.0), p(8.0, 3.0), p(7.0, 6.0), p(9.0, 10.0)];
    let spline = NurbsCurve::fit_to_points(&through, 3, 1e-9).unwrap();
    let corners = [p(3.0, 0.0), p(6.0, 0.0), p(9.0, 10.0), p(3.0, 10.0)];
    let edges = outline(&mut m, &corners, 1, &spline);
    let options = RevolveOptions {
        axis_origin: Point3::ORIGIN,
        axis_direction: Vector3::Y,
        angle: 1.5,
        ..RevolveOptions::default()
    };
    let solid = revolve_profile(&mut m, edges, options).unwrap();
    check(&mut m, solid, "SurfaceOfRevolution");
}
