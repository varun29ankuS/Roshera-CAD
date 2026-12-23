// Reason: integration-test crate -- panicking is the test framework's failure
// mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Solids whose edges stand a little off the faces they part, as every STEP
//! file's do: the faces with the strips between them and their edges close a
//! body, and that body's measure is known in closed form.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Vector3};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::{
    integrate_solid_exact_boundary, BoundaryRefusal,
};
use geometry_engine::primitives::curve::{Circle, Curve, Line, NurbsCurve, ParameterRange};
use geometry_engine::primitives::edge::{Edge, EdgeOrientation};
use geometry_engine::primitives::r#loop::{Loop, LoopType};
use geometry_engine::primitives::solid::{Exactness, SolidId};
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

const R: f64 = 5.0;
const H: f64 = 12.0;

fn rod(m: &mut BRepModel) -> SolidId {
    match TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::ZERO, Vector3::Z, R, H)
        .unwrap()
    {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The rod's top rim drawn `gap` inside its wall and `gap` below its top. The
/// vertex on it stays where it was, `moved`, or goes with it.
pub fn rod_with_a_loose_rim(gap: f64, vertex_goes: bool) -> (BRepModel, SolidId) {
    placed_with_a_loose_rim(gap, vertex_goes, None)
}

/// The same, the rod put in its place first: a body with a loose edge is
/// refused by the move itself.
fn placed_with_a_loose_rim(
    gap: f64,
    vertex_goes: bool,
    place: Option<Matrix4>,
) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let id = rod(&mut m);
    let rim = m
        .edges
        .iter()
        .find(|(_, e)| {
            e.start_vertex == e.end_vertex
                && (0..4).all(|k| {
                    let p = e.evaluate(k as f64 / 4.0, &m.curves).unwrap();
                    (p.z - H).abs() < 1e-9
                })
        })
        .map(|(id, _)| id)
        .expect("a closed top rim");
    let old = m.edges.get(rim).unwrap().curve_id;
    let axis = m.curves.get(old).unwrap().as_any().downcast_ref::<Circle>();
    let normal = axis.map_or(Vector3::Z, |c| c.normal());
    let loose = Circle::new(Point3::new(0.0, 0.0, H - gap), normal, R - gap).unwrap();
    let mut loose: Box<dyn Curve> = Box::new(loose);
    if let Some(place) = place {
        transform_solid(&mut m, id, place, TransformOptions::default()).unwrap();
        loose = loose.transform(&place);
    }
    let curve = m.curves.add(loose);
    let vertex = m.edges.get(rim).unwrap().start_vertex;
    m.edges.get_mut(rim).unwrap().curve_id = curve;
    if vertex_goes {
        let p = m.edges.get(rim).unwrap().evaluate(0.0, &m.curves).unwrap();
        assert!(m.vertices.set_position(vertex, p.x, p.y, p.z));
    }
    (m, id)
}

/// The faces reach the loose rim along strips square to them: the body is the
/// rod less the ring `gap` by `gap` cut from its corner.
fn less_the_ring(gap: f64) -> f64 {
    PI * R * R * H - PI * (R * R - (R - gap).powi(2)) * gap
}

#[test]
fn a_loose_rim_closes_with_its_strips() {
    for vertex_goes in [true, false] {
        for gap in [1e-6, 1e-5, 1e-4, 1e-3] {
            let (m, id) = rod_with_a_loose_rim(gap, vertex_goes);
            let got = integrate_solid_exact_boundary(id, &m, 1.0)
                .unwrap_or_else(|e| panic!("gap {gap}, vertex goes {vertex_goes}: {e:?}"));
            let (v, want) = (got.properties.volume, less_the_ring(gap));
            assert!(
                (v - want).abs() < 1e-11 * want,
                "gap {gap}, vertex goes {vertex_goes}: {v} not {want}, off {:e}",
                v - want
            );
            // The rod itself is within the bound given, and the bound falls
            // with the square of the gap.
            let Exactness::Approximate {
                rel_error_bound, ..
            } = got.properties.provenance.volume
            else {
                panic!("the volume is labelled {:?}", got.properties.provenance);
            };
            let rod = PI * R * R * H;
            assert!(
                (v - rod).abs() <= rel_error_bound * v,
                "{rel_error_bound:e}"
            );
            assert!(
                rel_error_bound < 1e-11 + 2.0 * gap * gap,
                "gap {gap}: {rel_error_bound:e}"
            );
        }
    }
}

#[test]
fn where_the_part_stands_changes_nothing() {
    let (m, id) = rod_with_a_loose_rim(1e-3, false);
    let here = integrate_solid_exact_boundary(id, &m, 1.0)
        .unwrap()
        .properties;
    let turn = Matrix4::from_translation(&Vector3::new(130.0, -70.0, 40.0))
        * Matrix4::from_axis_angle(&Vector3::new(0.3, -0.5, 0.8).normalize().unwrap(), 1.1)
            .unwrap();
    let (m, id) = placed_with_a_loose_rim(1e-3, false, Some(turn));
    let there = integrate_solid_exact_boundary(id, &m, 1.0)
        .unwrap()
        .properties;
    assert!((here.volume - there.volume).abs() < 1e-10 * here.volume);
    let com = turn.transform_point(&here.center_of_mass);
    assert!(com.distance(&there.center_of_mass) < 1e-9);
    for k in 0..3 {
        let (a, b) = (here.principal_moments[k], there.principal_moments[k]);
        assert!((a - b).abs() < 1e-9 * a, "{a} {b}");
    }
}

/// The area is known only to a strip along each edge, and says so.
#[test]
fn the_area_carries_its_own_bound() {
    let (m, id) = rod_with_a_loose_rim(1e-3, true);
    let p = integrate_solid_exact_boundary(id, &m, 1.0)
        .unwrap()
        .properties;
    let rod = 2.0 * PI * R * (R + H);
    let Exactness::Approximate {
        rel_error_bound, ..
    } = p.provenance.surface_area
    else {
        panic!("the area is labelled {:?}", p.provenance);
    };
    let off = (p.surface_area - rod).abs() / rod;
    assert!(
        off > 1e-6 && off <= rel_error_bound,
        "{off:e} {rel_error_bound:e}"
    );
}

#[test]
fn a_rim_nowhere_near_its_faces_is_refused() {
    let (m, id) = rod_with_a_loose_rim(0.5, true);
    let got = integrate_solid_exact_boundary(id, &m, 1.0);
    assert!(
        matches!(got, Err(BoundaryRefusal::CurveOffSurface { .. })),
        "{got:?}"
    );
}

/// A rod without its top is no body, whatever its faces add up to.
#[test]
fn an_open_shell_is_refused() {
    let mut m = BRepModel::new();
    let id = rod(&mut m);
    let shell = m.solids.get(id).unwrap().outer_shell;
    let top = m
        .shells
        .get(shell)
        .unwrap()
        .faces
        .iter()
        .copied()
        .find(|&f| {
            let s = m.surfaces.get(m.faces.get(f).unwrap().surface_id).unwrap();
            s.type_name() == "Plane" && s.point_at(0.0, 0.0).unwrap().z > 0.5 * H
        })
        .unwrap();
    m.shells.get_mut(shell).unwrap().faces.retain(|&f| f != top);
    let got = integrate_solid_exact_boundary(id, &m, 1.0);
    assert!(
        matches!(got, Err(BoundaryRefusal::OpenBoundary { .. })),
        "{got:?}"
    );
}

fn solid(id: GeometryId) -> SolidId {
    match id {
        GeometryId::Solid(id) => id,
        other => panic!("expected a solid, got {other:?}"),
    }
}

/// The rod far from the origin, its rim a spline of the seventh degree, as
/// files write them, with one very short span:
/// there the rim's derivative is known to fewer figures than the rule asks.
#[test]
fn a_spline_rim_with_a_short_span_is_measured() {
    let (mut m, id) = placed_with_a_loose_rim(
        0.0,
        false,
        Some(Matrix4::from_translation(&Vector3::new(
            2.6e4, -9.9e3, 40.0,
        ))),
    );
    let rims: Vec<u32> = m
        .edges
        .iter()
        .filter(|(_, e)| e.start_vertex == e.end_vertex)
        .map(|(id, _)| id)
        .collect();
    for rim in rims {
        let old = m.edges.get(rim).unwrap().curve_id;
        let c = m.curves.get(old).unwrap().to_nurbs();
        let mut c = geometry_engine::math::nurbs::NurbsCurve::new(
            c.control_points,
            c.weights,
            c.knots,
            c.degree,
        )
        .unwrap();
        c.elevate_degree(5).unwrap();
        for u in [0.3, 0.300_001] {
            c.insert_knot(u, 6).unwrap();
        }
        let c = NurbsCurve::new(
            c.degree,
            c.control_points,
            c.weights,
            c.knots.values().to_vec(),
        )
        .unwrap();
        let c = m.curves.add(Box::new(c));
        m.edges.get_mut(rim).unwrap().curve_id = c;
    }
    let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    let want = PI * R * R * H;
    let off = (got.properties.volume - want).abs() / want;
    assert!(off < 1e-9, "{} not {want}", got.properties.volume);
}

/// A plate with a hole whose top and bottom list the hole's loop first, as
/// some files do.
#[test]
fn a_hole_listed_before_the_outline_is_still_a_hole() {
    let mut m = BRepModel::new();
    let plate = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 4.0)
            .unwrap(),
    );
    let pin = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::new(0.0, 0.0, -10.0), Vector3::Z, 3.0, 20.0)
            .unwrap(),
    );
    let id = boolean_operation(
        &mut m,
        plate,
        pin,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let faces: Vec<u32> = m
        .faces
        .iter()
        .filter(|(_, f)| f.inner_loops.len() == 1)
        .map(|(id, _)| id)
        .collect();
    assert!(faces.len() >= 2);
    for f in faces {
        let f = m.faces.get_mut(f).unwrap();
        std::mem::swap(&mut f.outer_loop, &mut f.inner_loops[0]);
    }
    let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    let want = 4.0 * (400.0 - 9.0 * PI);
    let off = (got.properties.volume - want).abs() / want;
    assert!(off < 1e-11, "{} not {want}", got.properties.volume);
}

/// A loop a ten-millionth across on a box's face: too small to tell which way
/// round it runs, and too small to matter.
#[test]
fn a_loop_too_small_to_read_costs_its_own_size() {
    let mut m = BRepModel::new();
    let id = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(20.0, 20.0, 20.0)
            .unwrap(),
    );
    let (face, normal, at) = m
        .faces
        .iter()
        .map(|(id, f)| {
            let s = m.surfaces.get(f.surface_id).unwrap();
            (
                id,
                s.normal_at(0.0, 0.0).unwrap(),
                s.point_at(0.0, 0.0).unwrap(),
            )
        })
        .next()
        .unwrap();
    let x = normal.perpendicular().normalize().unwrap();
    let y = normal.cross(&x);
    let at = at - at.to_vec() + normal * at.to_vec().dot(&normal);
    let corners = [at, at + x * 1e-7, at + y * 1e-7];
    let v: Vec<u32> = corners
        .iter()
        .map(|p| m.vertices.add(p.x, p.y, p.z))
        .collect();
    let mut hole = Loop::new(0, LoopType::Inner);
    for k in 0..3 {
        let n = (k + 1) % 3;
        let c = m.curves.add(Box::new(Line::new(corners[k], corners[n])));
        let e = m.edges.add(Edge::new(
            0,
            v[k],
            v[n],
            c,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        hole.add_edge(e, true);
    }
    let hole = m.loops.add(hole);
    m.faces.get_mut(face).unwrap().add_inner_loop(hole);
    let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    assert!((got.properties.volume - 8000.0).abs() < 1e-8);
}

/// Half a cone, the arcs round it stopping a hair short of their corners. The
/// join across the gap is straight and lies on the cone as near as can be
/// told, but does not run to the apex.
#[test]
fn a_short_join_on_a_cone_is_not_taken_for_a_ruling() {
    let mut m = BRepModel::new();
    let cone = solid(
        TopologyBuilder::new(&mut m)
            .create_cone_3d(Point3::ZERO, Vector3::Z, 6.0, 3.0, 5.0)
            .unwrap(),
    );
    let block = solid(
        TopologyBuilder::new(&mut m)
            .create_box_3d(40.0, 40.0, 40.0)
            .unwrap(),
    );
    transform_solid(
        &mut m,
        block,
        Matrix4::from_translation(&Vector3::new(20.0, 0.0, 0.0)),
        TransformOptions::default(),
    )
    .unwrap();
    let id = boolean_operation(
        &mut m,
        cone,
        block,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .unwrap();
    let want = 0.5 * PI * 5.0 * (36.0 + 18.0 + 9.0) / 3.0;
    let whole = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    assert!((whole.properties.volume - want).abs() < 1e-9 * want);
    let mut short = 0;
    let edges: Vec<u32> = m.edges.iter().map(|(id, _)| id).collect();
    for e in edges {
        let edge = m.edges.get(e).unwrap();
        let (a, b, mid) = (
            edge.evaluate(0.0, &m.curves).unwrap(),
            edge.evaluate(1.0, &m.curves).unwrap(),
            edge.evaluate(0.5, &m.curves).unwrap(),
        );
        if (mid - (a + (b - a) * 0.5)).magnitude() > 0.1 {
            let r = edge.param_range;
            m.edges.get_mut(e).unwrap().param_range =
                ParameterRange::new(r.start, r.end - 1e-6 * (r.end - r.start));
            short += 1;
        }
    }
    assert!(short >= 2, "no arcs were shortened");
    let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    assert!(
        (got.properties.volume - want).abs() < 1e-9 * want,
        "{} not {want}",
        got.properties.volume
    );
}

/// A ball of radius 6 with all but a corner of itself cut away: three walls
/// meet `BITE` inside it, so its own face is a triangle well under a
/// millimetre wide.
const BALL: f64 = 6.0;
const BITE: f64 = 0.1;

fn corner_of_a_ball(m: &mut BRepModel) -> SolidId {
    let ball = solid(
        TopologyBuilder::new(m)
            .create_sphere_3d(Point3::ZERO, BALL)
            .unwrap(),
    );
    let block = solid(
        TopologyBuilder::new(m)
            .create_box_3d(10.0, 10.0, 10.0)
            .unwrap(),
    );
    let at = BALL / 3.0_f64.sqrt() - BITE + 5.0;
    transform_solid(
        m,
        block,
        Matrix4::from_translation(&Vector3::new(at, at, at)),
        TransformOptions::default(),
    )
    .unwrap();
    geometry_engine::operations::boolean_general::boolean(
        m,
        ball,
        block,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .unwrap()
}

/// Its volume, `∫∫ (√(R² − x² − y²) − a) dy dx`: the inner integral in closed
/// form, the outer by Simpson's rule in `t`, `x = end − t²`, smooth to the end.
fn corner_volume() -> f64 {
    let a = BALL / 3.0_f64.sqrt() - BITE;
    let end = (BALL * BALL - 2.0 * a * a).sqrt();
    let across = |x: f64| {
        let r2 = BALL * BALL - x * x;
        let y = (r2 - a * a).max(0.0).sqrt();
        let area = |y: f64| 0.5 * (y * (r2 - y * y).sqrt() + r2 * (y / r2.sqrt()).asin());
        area(y) - area(a) - a * (y - a)
    };
    let n = 2000;
    let h = (end - a).sqrt() / n as f64;
    (0..=n)
        .map(|i| {
            let t = i as f64 * h;
            let w = if i == 0 || i == n {
                1.0
            } else if i % 2 == 1 {
                4.0
            } else {
                2.0
            };
            w * across(end - t * t) * 2.0 * t
        })
        .sum::<f64>()
        * h
        / 3.0
}

/// With no point recorded inside it, a ball's face is told from the rest of
/// the ball by the faces beside it, however small it is.
#[test]
fn a_very_small_piece_of_a_ball_is_not_the_rest_of_it() {
    let mut m = BRepModel::new();
    let id = corner_of_a_ball(&mut m);
    m.cap_apex_hint.clear();
    let got = integrate_solid_exact_boundary(id, &m, 1.0).unwrap();
    let want = corner_volume();
    assert!(
        (got.properties.volume - want).abs() < 1e-9 * want,
        "{} for {want}",
        got.properties.volume
    );
}

/// Taking the rest of a ball for a piece of it leaves the boundary open by
/// twice the piece's own area only, next to nothing on a large part. The edges
/// tell whatever the size: the faces they part lie on the same side of them.
#[test]
fn a_face_on_the_wrong_side_of_its_edges_is_refused() {
    let mut m = BRepModel::new();
    let id = corner_of_a_ball(&mut m);
    let faces: Vec<u32> = m.cap_apex_hint.iter().map(|h| *h.key()).collect();
    assert!(!faces.is_empty(), "the ball's face has no recorded point");
    for face in faces {
        m.cap_apex_hint.insert(face, Point3::new(-BALL, 0.0, 0.0));
    }
    let got = integrate_solid_exact_boundary(id, &m, 1.0);
    assert!(
        matches!(got, Err(BoundaryRefusal::InconsistentDomain(why)) if why.contains("same side")),
        "{:?}",
        got.map(|r| r.properties.volume)
    );
}
