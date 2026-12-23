// Reason: integration-test crate -- panicking is the test framework's failure
// mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Turned, ruled and spline faces measured along their boundaries. Every solid
//! here is one the closed forms measure already; its curved faces are written
//! again as the same shapes turned, ruled or as rational splines, their seams
//! wherever one likes, and must measure the same.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

use geometry_engine::math::nurbs::NurbsSurface;
use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_general, BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::{Arc, Curve, Line, NurbsCurve};
use geometry_engine::primitives::face::FaceOrientation;
use geometry_engine::primitives::solid::{Exactness, MassPropertiesMethod, SolidId};
use geometry_engine::primitives::surface::{
    Cone, Cylinder, GeneralNurbsSurface, RuledSurface, Sphere, Surface, SurfaceOfRevolution, Torus,
};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

#[derive(Debug, Clone, Copy, PartialEq)]
enum As {
    Turned,
    Ruled,
    Spline,
}

fn solid(id: GeometryId) -> SolidId {
    match id {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// `profile` turned round the axis through `o` along `a`, as a rational
/// spline: a circle of nine points for each of its own.
fn turned_spline(profile: &NurbsCurve, o: Point3, a: Vector3) -> GeneralNurbsSurface {
    let ring: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, FRAC_1_SQRT_2),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, FRAC_1_SQRT_2),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, FRAC_1_SQRT_2),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, FRAC_1_SQRT_2),
        (1.0, 0.0, 1.0),
    ];
    let mut points = Vec::new();
    let mut weights = Vec::new();
    for (p, w) in profile.control_points.iter().zip(&profile.weights) {
        let h = (*p - o).dot(&a);
        let arm = *p - o - a * h;
        let side = a.cross(&arm);
        points.push(
            ring.iter()
                .map(|(x, y, _)| o + a * h + arm * *x + side * *y)
                .collect::<Vec<_>>(),
        );
        weights.push(ring.iter().map(|r| r.2 * w).collect::<Vec<_>>());
    }
    let round = vec![
        0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
    ];
    GeneralNurbsSurface {
        nurbs: NurbsSurface::new(
            points,
            weights,
            profile.knots.clone(),
            round,
            profile.degree,
            2,
        )
        .unwrap(),
    }
}

/// `s` written again as `kind`, its seam `turn` round from its own, reaching
/// a little past `at`, the points of its face's border. `None` where the shape
/// cannot be written so.
fn again(s: &dyn Surface, kind: As, turn: f64, at: &[Point3]) -> Option<Box<dyn Surface>> {
    let any = s.as_any();
    let heights = |o: Point3, a: Vector3| {
        at.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |m, p| {
            let h = (*p - o).dot(&a);
            (m.0.min(h), m.1.max(h))
        })
    };
    let away = |x: Vector3, a: Vector3| x * turn.cos() + a.cross(&x) * turn.sin();
    let (o, a, profile): (Point3, Vector3, Box<dyn Curve>) =
        if let Some(c) = any.downcast_ref::<Cylinder>() {
            let (lo, hi) = heights(c.origin, c.axis);
            let x = c.origin + away(c.ref_dir, c.axis) * c.radius;
            let line = Line::new(x + c.axis * (lo - 0.7), x + c.axis * (hi + 0.4));
            (c.origin, c.axis, Box::new(line))
        } else if let Some(c) = any.downcast_ref::<Cone>() {
            let (_, hi) = heights(c.apex, c.axis);
            let way = c.axis + away(c.ref_dir, c.axis) * c.half_angle.tan();
            // From the tip, which the face may hold or not.
            let line = Line::new(c.apex, c.apex + way * (hi + 0.4));
            (c.apex, c.axis, Box::new(line))
        } else if let Some(b) = any.downcast_ref::<Sphere>() {
            let x = away(b.ref_dir, b.north_dir);
            // Half a circle from the bottom to the top.
            let arc = Arc::with_x_axis(
                b.center,
                x.cross(&b.north_dir),
                -b.north_dir,
                b.radius,
                0.0,
                PI,
            )
            .unwrap();
            (b.center, b.north_dir, Box::new(arc))
        } else if let Some(t) = any.downcast_ref::<Torus>() {
            let x = away(t.ref_dir, t.axis);
            let arc = Arc::with_x_axis(
                t.center + x * t.major_radius,
                x.cross(&t.axis),
                x,
                t.minor_radius,
                0.0,
                TAU,
            )
            .unwrap();
            (t.center, t.axis, Box::new(arc))
        } else {
            return None;
        };
    Some(match kind {
        As::Turned => Box::new(SurfaceOfRevolution::new(o, a, profile, TAU).unwrap()),
        As::Spline => Box::new(turned_spline(&profile.to_nurbs(), o, a)),
        As::Ruled => {
            any.downcast_ref::<Cylinder>()?;
            let ring = |p: Point3| {
                let h = (p - o).dot(&a);
                let c = o + a * h;
                let r = (p - c).magnitude();
                Arc::with_x_axis(c, a, p - c, r, 0.0, TAU).unwrap()
            };
            let (p, q) = (
                profile.point_at(0.0).unwrap(),
                profile.point_at(1.0).unwrap(),
            );
            Box::new(RuledSurface::new(Box::new(ring(p)), Box::new(ring(q))))
        }
    })
}

/// Writes every curved face of the solid again; how many were.
fn rewrite(m: &mut BRepModel, kind: As, turn: f64) -> usize {
    let faces: Vec<u32> = m.faces.iter().map(|(id, _)| id).collect();
    let mut done = 0;
    for f in faces {
        let face = m.faces.get(f).unwrap();
        let mut at = Vec::new();
        for l in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied()) {
            for &e in &m.loops.get(l).unwrap().edges {
                let e = m.edges.get(e).unwrap();
                at.extend((0..=8).map(|i| e.evaluate(i as f64 / 8.0, &m.curves).unwrap()));
            }
        }
        let old = m.surfaces.get(face.surface_id).unwrap();
        let Some(new) = again(old, kind, turn, &at) else {
            continue;
        };
        // The same side out.
        let normal = |s: &dyn Surface| {
            let (u, v) = s.closest_point(&at[4], Tolerance::default()).unwrap();
            assert!(s.point_at(u, v).unwrap().distance(&at[4]) < 1e-4);
            s.normal_at(u, v).unwrap()
        };
        let same = normal(old).dot(&normal(new.as_ref())) > 0.0;
        let orientation = match (face.orientation, same) {
            (o, true) => o,
            (FaceOrientation::Forward, false) => FaceOrientation::Backward,
            (_, false) => FaceOrientation::Forward,
        };
        let new = m.surfaces.add(new);
        let face = m.faces.get_mut(f).unwrap();
        face.surface_id = new;
        face.orientation = orientation;
        done += 1;
    }
    done
}

/// The solid `build` makes measures the same however its faces are written.
fn measures_the_same(name: &str, kinds: &[As], build: impl Fn(&mut BRepModel) -> SolidId) {
    let mut m = BRepModel::new();
    let id = build(&mut m);
    let want = integrate_solid_exact_boundary(id, &m, 1.0)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"))
        .properties;
    for &kind in kinds {
        for turn in [0.0, 0.9, 4.0] {
            let mut m = BRepModel::new();
            let id = build(&mut m);
            assert!(
                rewrite(&mut m, kind, turn) > 0,
                "{name}: nothing to rewrite"
            );
            let start = std::time::Instant::now();
            let got = integrate_solid_exact_boundary(id, &m, 1.0)
                .unwrap_or_else(|e| panic!("{name} {kind:?} turned {turn}: {e:?}"));
            let took = start.elapsed().as_secs_f64();
            let got = got.properties;
            let off = |a: f64, b: f64| (a - b).abs() / want.volume.abs();
            let bound = match got.provenance.volume {
                Exactness::Approximate {
                    rel_error_bound, ..
                } => rel_error_bound,
                ref other => panic!("{name}: {other:?}"),
            };
            eprintln!(
                "{name} {kind:?} turned {turn}: volume off {:.1e} (said {bound:.1e}), area {:.1e}, {took:.3} s",
                off(got.volume, want.volume),
                (got.surface_area - want.surface_area).abs() / want.surface_area,
            );
            assert!(
                off(got.volume, want.volume) < 1e-9,
                "{name} {kind:?} turned {turn}: {} not {}",
                got.volume,
                want.volume
            );
            assert!(
                off(got.volume, want.volume) <= bound + 1e-11,
                "{name} {kind:?} turned {turn}: off {:e}, said {bound:e}",
                off(got.volume, want.volume)
            );
            assert!((got.surface_area - want.surface_area).abs() < 1e-8 * want.surface_area);
            for k in 0..3 {
                assert!((got.center_of_mass[k] - want.center_of_mass[k]).abs() < 1e-8);
            }
        }
    }
}

const ANY: [As; 2] = [As::Turned, As::Spline];
const ALL: [As; 3] = [As::Turned, As::Spline, As::Ruled];

fn cylinder(m: &mut BRepModel, at: Point3, along: Vector3, r: f64, h: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(at, along, r, h)
            .unwrap(),
    )
}

fn block(m: &mut BRepModel, size: [f64; 3], at: [f64; 3]) -> SolidId {
    let id = solid(
        TopologyBuilder::new(m)
            .create_box_3d(size[0], size[1], size[2])
            .unwrap(),
    );
    transform_solid(
        m,
        id,
        Matrix4::from_translation(&Vector3::new(at[0], at[1], at[2])),
        TransformOptions::default(),
    )
    .unwrap();
    id
}

fn cut(m: &mut BRepModel, a: SolidId, b: SolidId, op: BooleanOp) -> SolidId {
    boolean_general::boolean(m, a, b, op, BooleanOptions::default()).unwrap()
}

/// A rim that stands off the wall and the top both, as a STEP file's edges do:
/// the strip from the face to the edge is part of the boundary.
#[test]
fn a_rod_with_a_loose_rim() {
    for vertex_goes in [true, false] {
        measures_the_same("loose rim", &ALL, |m| {
            let (loose, id) =
                super::mass_properties_gapped_edges::rod_with_a_loose_rim(5e-5, vertex_goes);
            *m = loose;
            id
        });
    }
}

/// Two rims and a seam, the seam not where the surface has its own.
#[test]
fn a_rod() {
    measures_the_same("rod", &ALL, |m| {
        cylinder(m, Point3::new(3.0, -2.0, 1.0), Vector3::Z, 5.0, 12.0)
    });
}

/// Holes in the wall, over the seam and away from it.
#[test]
fn a_rod_bored_across() {
    measures_the_same("bored rod", &ALL, |m| {
        let rod = cylinder(m, Point3::ZERO, Vector3::Z, 5.0, 12.0);
        let bore = cylinder(m, Point3::new(-10.0, 0.0, 6.0), Vector3::X, 2.0, 20.0);
        cut(m, rod, bore, BooleanOp::Difference)
    });
}

/// A part of the wall only: no loop winds.
#[test]
fn half_a_rod() {
    measures_the_same("half rod", &ALL, |m| {
        let rod = cylinder(m, Point3::ZERO, Vector3::Z, 5.0, 12.0);
        let half = block(m, [20.0, 20.0, 40.0], [11.0, 0.0, 0.0]);
        cut(m, rod, half, BooleanOp::Intersection)
    });
}

#[test]
fn cones_with_and_without_their_tip() {
    for top in [3.0, 0.0] {
        measures_the_same("cone", &ANY, |m| {
            solid(
                TopologyBuilder::new(m)
                    .create_cone_3d(Point3::new(1.0, 2.0, 0.0), Vector3::Z, 6.0, top, 8.0)
                    .unwrap(),
            )
        });
    }
}

/// Half a cone to its tip: the outline passes the point the surface ends in.
#[test]
fn half_a_cone_to_its_tip() {
    measures_the_same("half cone", &ANY, |m| {
        let cone = solid(
            TopologyBuilder::new(m)
                .create_cone_3d(Point3::ZERO, Vector3::Z, 6.0, 0.0, 8.0)
                .unwrap(),
        );
        let half = block(m, [20.0, 20.0, 40.0], [10.0, 0.0, 0.0]);
        cut(m, cone, half, BooleanOp::Intersection)
    });
}

/// A slice of a ball holding neither pole, cut square to the poles' axis, and
/// one cut along it, whose border comes near both.
#[test]
fn slices_of_a_ball() {
    for (size, at) in [
        ([40.0, 40.0, 4.0], [0.0, 0.0, 1.0]),
        ([4.0, 40.0, 40.0], [3.5, 0.0, 0.0]),
    ] {
        measures_the_same("ball slice", &ANY, |m| {
            let ball = solid(
                TopologyBuilder::new(m)
                    .create_sphere_3d(Point3::ZERO, 6.0)
                    .unwrap(),
            );
            let slab = block(m, size, at);
            cut(m, ball, slab, BooleanOp::Intersection)
        });
    }
}

/// A ring, closed both ways, and one cut across its axis.
#[test]
fn rings() {
    measures_the_same("ring", &ANY, |m| {
        solid(
            TopologyBuilder::new(m)
                .create_torus_3d(Point3::ZERO, Vector3::Z, 6.0, 2.0)
                .unwrap(),
        )
    });
    measures_the_same("half ring", &ANY, |m| {
        let ring = solid(
            TopologyBuilder::new(m)
                .create_torus_3d(Point3::ZERO, Vector3::Z, 6.0, 2.0)
                .unwrap(),
        );
        let half = block(m, [30.0, 30.0, 20.0], [15.0, 0.0, 0.0]);
        cut(m, ring, half, BooleanOp::Intersection)
    });
}

/// The kernel serves the exact value, not the mesh's.
#[test]
fn a_spline_wall_is_served_exactly() {
    let mut m = BRepModel::new();
    let id = cylinder(&mut m, Point3::ZERO, Vector3::Z, 5.0, 12.0);
    assert_eq!(rewrite(&mut m, As::Spline, 0.9), 1);
    let served = m.mass_properties_for(id).unwrap();
    assert!(
        matches!(served.method, MassPropertiesMethod::Analytical),
        "{:?}",
        served.method
    );
    assert!((served.volume - PI * 300.0).abs() < 1e-9 * served.volume);
}

/// Every edge of a ring runs from its own first vertex to its last, whichever
/// way the axis points: its two seams once started where the circle's own zero
/// happened to be.
#[test]
fn a_ring_s_seams_start_at_their_vertex() {
    for axis in [
        Vector3::Z,
        Vector3::X,
        Vector3::Y,
        Vector3::new(0.3, -0.5, 0.8).normalize().unwrap(),
    ] {
        let mut m = BRepModel::new();
        TopologyBuilder::new(&mut m)
            .create_torus_3d(Point3::new(1.0, 2.0, 3.0), axis, 6.0, 2.0)
            .unwrap();
        assert!(m.edges.iter().count() > 0);
        for (id, e) in m.edges.iter() {
            for (t, v) in [(0.0, e.start_vertex), (1.0, e.end_vertex)] {
                let p = e.evaluate(t, &m.curves).unwrap();
                let v = Point3::from(m.vertices.get_position(v).unwrap());
                assert!(
                    p.distance(&v) < 1e-9,
                    "{axis:?}: edge {id} at {t}: {p:?}, its vertex {v:?}"
                );
            }
        }
    }
}
