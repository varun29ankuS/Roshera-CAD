// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The general boolean on a part with an edge that stops short of its corner,
//! as a STEP file's edges do: cut anywhere but at that corner.

use std::f64::consts::PI;

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean_general::{self, DomainError, GeneralBooleanError};
use geometry_engine::operations::deep_clone::deep_clone_solid;
use geometry_engine::operations::extrude::{ProfileLoop, ProfileRegion};
use geometry_engine::operations::revolve::revolve_profile_regions;
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::operations::{BooleanOp, BooleanOptions};
use geometry_engine::primitives::boundary_mass_properties::integrate_solid_exact_boundary;
use geometry_engine::primitives::curve::{Arc, Line};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::ProfileEdge;

fn solid(g: GeometryId) -> SolidId {
    match g {
        GeometryId::Solid(s) => s,
        other => panic!("not a solid: {other:?}"),
    }
}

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

/// The block 0..40 × 0..30 × 0..10, its top edge along y = 30 ending `off`
/// from its corner at (40, 30, 10).
fn gapped(m: &mut BRepModel, off: Vector3) -> SolidId {
    let s = block(m, [0.0; 3], [40.0, 30.0, 10.0]);
    let (a, b) = (Point3::new(0.0, 30.0, 10.0), Point3::new(40.0, 30.0, 10.0));
    let near = |p: Point3, q: Point3| p.distance(&q) < 1e-9;
    let at = |m: &BRepModel, v: u32| m.vertices.get(v).unwrap().point();
    let ids: Vec<u32> = m.edges.iter().map(|(id, _)| id).collect();
    let id = ids
        .into_iter()
        .find(|&e| {
            let e = m.edges.get(e).unwrap();
            let (p, q) = (at(m, e.start_vertex), at(m, e.end_vertex));
            near(p, a) && near(q, b) || near(p, b) && near(q, a)
        })
        .expect("the edge");
    let edge = m.edges.get(id).unwrap();
    let from_a = near(at(m, edge.start_vertex), a) == edge.orientation.is_forward();
    let line = if from_a {
        Line::new(a, b + off)
    } else {
        Line::new(b + off, a)
    };
    let curve = m.curves.add(Box::new(line));
    let edge = m.edges.get_mut(id).unwrap();
    edge.curve_id = curve;
    edge.param_range.start = 0.0;
    edge.param_range.end = 1.0;
    // As the STEP reader does, the edge declares how far it strays.
    edge.set_tolerance(off.magnitude().max(1e-6) * 1.01);
    s
}

/// The same block with exact edges, whose corner's vertex stands `off`
/// them.
fn stray_corner(m: &mut BRepModel, off: Vector3) -> SolidId {
    let s = block(m, [0.0; 3], [40.0, 30.0, 10.0]);
    let corner = Point3::new(40.0, 30.0, 10.0);
    let v = m
        .vertices
        .iter()
        .find(|(_, v)| v.point().distance(&corner) < 1e-9)
        .map(|(id, _)| id)
        .expect("the corner");
    let to = corner + off;
    assert!(m.vertices.set_position(v, to.x, to.y, to.z));
    let ids: Vec<u32> = m.edges.iter().map(|(id, _)| id).collect();
    for id in ids {
        let e = m.edges.get_mut(id).unwrap();
        if e.start_vertex == v || e.end_vertex == v {
            e.set_tolerance(off.magnitude() * 1.01);
        }
    }
    s
}

fn rod(m: &mut BRepModel, x: f64, y: f64, r: f64) -> SolidId {
    solid(
        TopologyBuilder::new(m)
            .create_cylinder_3d(Point3::new(x, y, -10.0), Vector3::Z, r, 30.0)
            .unwrap(),
    )
}

fn volume(m: &BRepModel, s: SolidId) -> f64 {
    integrate_solid_exact_boundary(s, m, 1.0)
        .unwrap()
        .properties
        .volume
}

/// How far the edges of `s` end from their vertices, the widest.
fn widest_gap(m: &BRepModel, s: SolidId) -> f64 {
    let mut widest = 0.0_f64;
    for shell in m.solids.get(s).unwrap().all_shells() {
        for &f in &m.shells.get(shell).unwrap().faces {
            for l in m.faces.get(f).unwrap().all_loops() {
                for &e in &m.loops.get(l).unwrap().edges {
                    let e = m.edges.get(e).unwrap();
                    let v = |v: u32| m.vertices.get(v).unwrap().point();
                    let (p, q) = if e.orientation.is_forward() {
                        (v(e.start_vertex), v(e.end_vertex))
                    } else {
                        (v(e.end_vertex), v(e.start_vertex))
                    };
                    let c = m.curves.get(e.curve_id).unwrap();
                    let at = |t: f64| c.point_at(t).unwrap();
                    widest = widest
                        .max(at(e.param_range.start).distance(&p))
                        .max(at(e.param_range.end).distance(&q));
                }
            }
        }
    }
    widest
}

const BLOCK: f64 = 12_000.0;

fn cut(
    off: Vector3,
    op: BooleanOp,
    tool: impl Fn(&mut BRepModel) -> SolidId,
) -> Result<(BRepModel, SolidId), GeneralBooleanError> {
    let mut m = BRepModel::new();
    let a = gapped(&mut m, off);
    let b = tool(&mut m);
    let got = boolean_general::boolean(&mut m, a, b, op, BooleanOptions::default())?;
    Ok((m, got))
}

#[test]
fn a_hole_clear_of_a_gapped_corner() {
    // Short of the corner along the edge, and off it sideways.
    for g in [5e-6, 1e-4, 1e-2] {
        for dir in [-Vector3::X, -Vector3::Y] {
            let (m, got) = cut(dir * g, BooleanOp::Difference, |m| rod(m, 15.0, 15.0, 5.0))
                .unwrap_or_else(|e| panic!("{g} along {dir:?}: {e}"));
            let v = volume(&m, got);
            let want = BLOCK - 250.0 * PI;
            // Short along itself the edge leaves nothing out.
            let allowed = if dir.x != 0.0 {
                1e-9 * want
            } else {
                0.5 * 40.0 * 10.0 * g
            };
            assert!(
                (v - want).abs() <= allowed,
                "{g} along {dir:?}: {v}, want {want}"
            );
            // The edge is as it was, not drawn again to its corner.
            assert!((widest_gap(&m, got) - g).abs() <= 1e-9, "{g} along {dir:?}");
        }
    }
}

#[test]
fn a_saw_through_an_edge_with_a_gap_at_its_far_end() {
    for g in [5e-6, 1e-4, 1e-2] {
        for (op, want) in [
            (BooleanOp::Difference, 9000.0),
            (BooleanOp::Intersection, 3000.0),
        ] {
            let (m, got) = cut(Vector3::X * -g, op, |m| {
                block(m, [-5.0, -5.0, -5.0], [10.0, 35.0, 15.0])
            })
            .unwrap_or_else(|e| panic!("{g} {op:?}: {e}"));
            let v = volume(&m, got);
            assert!(
                (v - want).abs() <= 1e-9 * want,
                "{g} {op:?}: {v}, want {want}"
            );
        }
    }
}

/// The rod's skin through the corner itself, and short of it by 2e-6 mm in
/// x and in y, 2.8e-6 mm in all.
#[test]
fn a_cut_at_the_gapped_corner_is_refused() {
    for off in [0.0, 2e-6] {
        let by = 5.0 / 2.0_f64.sqrt() + off;
        let got = cut(Vector3::X * -1e-4, BooleanOp::Difference, |m| {
            rod(m, 40.0 - by, 30.0 - by, 5.0)
        });
        assert!(
            matches!(
                got,
                Err(GeneralBooleanError::Domain(DomainError::Gap { .. }))
            ),
            "{off}: {:?}",
            got.err()
        );
    }
}

/// A rod that takes both sides next to the gapped corner and leaves the corner
/// itself standing, 0.66 mm off the rod and within its box.
#[test]
fn a_hole_whose_box_holds_the_gapped_corner() {
    // Out of the rod each side leaves a segment 4 off its axis.
    let round = 25.0 * PI - 2.0 * (25.0 * 0.8_f64.acos() - 12.0);
    for (op, want) in [
        (BooleanOp::Difference, BLOCK - 10.0 * round),
        (BooleanOp::Intersection, 10.0 * round),
    ] {
        let (m, got) = cut(Vector3::X * -1e-4, op, |m| rod(m, 36.0, 26.0, 5.0))
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        let v = volume(&m, got);
        assert!((v - want).abs() <= 1e-9 * want, "{op:?}: {v}, want {want}");
    }
    // Swallowing it, the corner goes with what the rod takes: a quarter of the
    // circle whole, two cut off 3.5 from its middle, and the square between it
    // and the corner; or, about the corner, one quarter.
    let strip = 0.5 * (3.5 * 12.75_f64.sqrt() + 25.0 * 0.7_f64.asin());
    for (x, y, taken) in [
        (36.5, 26.5, 6.25 * PI + 2.0 * strip + 3.5 * 3.5),
        (40.0, 30.0, 6.25 * PI),
    ] {
        for (op, want) in [
            (BooleanOp::Difference, BLOCK - 10.0 * taken),
            (BooleanOp::Intersection, 10.0 * taken),
        ] {
            let (m, got) = cut(Vector3::X * -1e-4, op, |m| rod(m, x, y, 5.0))
                .unwrap_or_else(|e| panic!("{op:?} at {x}: {e}"));
            let v = volume(&m, got);
            assert!(
                (v - want).abs() <= 1e-9 * want,
                "{op:?} at {x}: {v}, want {want}"
            );
        }
    }
}

/// An edge the saw cuts whose far end stands off its corner sideways: it is
/// cut on its own curve, not on the line to its corner.
#[test]
fn a_saw_through_an_edge_that_ends_beside_its_corner() {
    for g in [1e-4, 1e-2] {
        for dir in [Vector3::Y, -Vector3::Y, Vector3::Z, -Vector3::Z] {
            for (op, want) in [
                (BooleanOp::Difference, 9000.0),
                (BooleanOp::Intersection, 3000.0),
            ] {
                let (m, got) = cut(dir * g, op, |m| {
                    block(m, [-5.0, -5.0, -5.0], [10.0, 35.0, 15.0])
                })
                .unwrap_or_else(|e| panic!("{g} along {dir:?} {op:?}: {e}"));
                let v = volume(&m, got);
                assert!(
                    (v - want).abs() <= 0.5 * 40.0 * 30.0 * g,
                    "{g} along {dir:?} {op:?}: {v}, want {want}"
                );
            }
        }
    }
}

/// A corner whose vertex stands off its exact edges, and off the faces.
#[test]
fn a_corner_that_stands_off_its_edges() {
    let tools: [(&str, f64, fn(&mut BRepModel) -> SolidId); 3] = [
        ("hole", BLOCK - 250.0 * PI, |m| rod(m, 15.0, 15.0, 5.0)),
        ("saw", 9000.0, |m| {
            block(m, [-5.0, -5.0, -5.0], [10.0, 35.0, 15.0])
        }),
        // Its top is flush with the block's.
        ("pocket", BLOCK - 600.0, |m| {
            block(m, [5.0, 5.0, 4.0], [15.0, 15.0, 10.0])
        }),
    ];
    for off in [
        Vector3::new(0.0, 0.0, 1e-4),
        Vector3::new(1e-4, -1e-4, 1e-4),
        Vector3::new(0.0, 0.0, -1e-2),
    ] {
        for (name, want, tool) in &tools {
            let mut m = BRepModel::new();
            let a = stray_corner(&mut m, off);
            let b = tool(&mut m);
            let got = boolean_general::boolean(
                &mut m,
                a,
                b,
                BooleanOp::Difference,
                BooleanOptions::default(),
            )
            .unwrap_or_else(|e| panic!("{name}, corner off {off:?}: {e}"));
            let v = volume(&m, got);
            assert!(
                (v - want).abs() <= 1500.0 * off.magnitude(),
                "{name}, corner off {off:?}: {v}, want {want}"
            );
        }
    }
}

/// A copy of a sound part strays as far as the part does, and says so.
#[test]
fn a_copy_of_a_part_with_a_stray_corner_is_as_sound() {
    let mut m = BRepModel::new();
    let s = stray_corner(&mut m, Vector3::new(0.0, 0.0, 1e-4));
    assert!(m.certify_solid(s).is_sound(), "the part");
    let moved = Vector3::new(100.0, 0.0, 0.0);
    for by in [None, Some(moved)] {
        let copy = deep_clone_solid(&mut m, s, by).unwrap();
        assert!(m.certify_solid(copy).is_sound(), "its copy, moved {by:?}");
    }
}

/// The rim of a rod drawn as an arc that stops short of closing.
#[test]
fn a_flat_on_a_rod_whose_far_rim_does_not_close() {
    let (r, g) = (10.0, 1e-4);
    let mut m = BRepModel::new();
    let a = solid(
        TopologyBuilder::new(&mut m)
            .create_cylinder_3d(Point3::ZERO, Vector3::Z, r, 40.0)
            .unwrap(),
    );
    let ids: Vec<u32> = m.edges.iter().map(|(id, _)| id).collect();
    let rim = ids
        .into_iter()
        .find(|&e| {
            let e = m.edges.get(e).unwrap();
            e.start_vertex == e.end_vertex
                && m.vertices.get(e.start_vertex).unwrap().point().z < 1.0
        })
        .expect("the lower rim");
    let edge = m.edges.get(rim).unwrap();
    let old = m.curves.get(edge.curve_id).unwrap();
    let at = |t: f64| old.point_at(t).unwrap();
    let (s0, s1) = (edge.param_range.start, edge.param_range.end);
    let x = at(s0);
    let normal = x.cross(&(at(s0 + 0.25 * (s1 - s0)))).normalize().unwrap();
    let arc = Arc::with_x_axis(Point3::ZERO, normal, x, r, 0.0, 2.0 * PI - g / r).unwrap();
    let curve = m.curves.add(Box::new(arc));
    let edge = m.edges.get_mut(rim).unwrap();
    edge.curve_id = curve;
    edge.param_range.start = 0.0;
    edge.param_range.end = 1.0;
    edge.set_tolerance(1.01 * g);
    // A flat over z 20..40, x > 6.
    let b = block(&mut m, [6.0, -20.0, 20.0], [20.0, 20.0, 50.0]);
    let got = boolean_general::boolean(
        &mut m,
        a,
        b,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap();
    let slice = r * r * 0.6_f64.acos() - 6.0 * 8.0;
    let want = PI * r * r * 40.0 - 20.0 * slice;
    let v = volume(&m, got);
    assert!((v - want).abs() <= 1e-6 * want, "{v}, want {want}");
}

/// A turned body: flat at z = 0 and at `top`, `wall` from (10, 0) to
/// (`rim`, `top`) in the (radius, height) half plane.
fn turned(m: &mut BRepModel, wall: ProfileEdge, rim: f64, top: f64) -> SolidId {
    let line = |start, end| ProfileEdge::Line { start, end };
    let outer = vec![
        line([0.0, 0.0], [10.0, 0.0]),
        wall,
        line([rim, top], [0.0, top]),
        line([0.0, top], [0.0, 0.0]),
    ];
    let region = ProfileRegion {
        outer: ProfileLoop::Edges(outer),
        holes: Vec::new(),
    };
    revolve_profile_regions(
        m,
        Point3::ZERO,
        Vector3::X,
        Vector3::Z,
        &[region],
        [0.0, 0.0],
        [0.0, 1.0],
        2.0 * PI,
        32,
        Tolerance::default(),
    )
    .unwrap()
}

/// The rim of a turned body drawn wider than its wall, as far as a real file
/// lets it be, and by a hair: sawn through, both halves measure as half the body, and the
/// two measures of each agree, whatever the wall is.
fn halve(name: &str, wall: &ProfileEdge, rim: f64, top: f64) {
    let mut failed = Vec::new();
    for wider in [0.02, -0.02, 8e-7] {
        for op in [BooleanOp::Difference, BooleanOp::Intersection] {
            let mut m = BRepModel::new();
            let s = turned(&mut m, wall.clone(), rim, top);
            let rims: Vec<u32> = m
                .edges
                .iter()
                .filter(|(_, e)| {
                    let c = m.curves.get(e.curve_id).unwrap();
                    let (a, b) = (e.param_range.start, e.param_range.end);
                    [0.0, 0.3, 0.7].iter().all(|f| {
                        let p = c.point_at(a + f * (b - a)).unwrap();
                        (p.z - top).abs() < 1e-9 && (p.x.hypot(p.y) - rim).abs() < 1e-9
                    })
                })
                .map(|(id, _)| id)
                .collect();
            assert!(!rims.is_empty(), "{name}: no rim");
            for id in rims {
                let e = m.edges.get(id).unwrap();
                let c = m.curves.get(e.curve_id).unwrap();
                let (a, b) = (e.param_range.start, e.param_range.end);
                let o = Point3::new(0.0, 0.0, top);
                let from = c.point_at(a).unwrap() - o;
                let up = from.cross(&(c.point_at(a + 0.01 * (b - a)).unwrap() - o));
                let up = if up.z > 0.0 { Vector3::Z } else { -Vector3::Z };
                let closed = c.point_at(b).unwrap().distance(&(o + from)) < 1e-9;
                assert!(closed, "{name}: a rim in parts");
                let wide = Arc::with_x_axis(o, up, from, rim + wider, 0.0, 2.0 * PI).unwrap();
                let curve = m.curves.add(Box::new(wide));
                let e = m.edges.get_mut(id).unwrap();
                e.curve_id = curve;
                e.param_range.start = 0.0;
                e.param_range.end = 1.0;
                e.set_tolerance(1.005 * f64::abs(wider));
            }
            let want = 0.5 * volume(&m, s);
            let half = block(&mut m, [0.0, -30.0, -30.0], [30.0, 30.0, 30.0]);
            match boolean_general::boolean(&mut m, s, half, op, BooleanOptions::default()) {
                Ok(got) => {
                    let v = volume(&m, got);
                    // The body turns about the saw's plane, but for the
                    // seam, whose end stands off the rim by its width.
                    if (v - want).abs() > 1e-9 * want {
                        failed.push(format!("{name} {wider} {op:?}: {v}, want {want}"));
                    }
                }
                Err(e) => failed.push(format!("{name} {wider} {op:?}: {e}")),
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

fn wall(end: [f64; 2]) -> ProfileEdge {
    ProfileEdge::Line {
        start: [10.0, 0.0],
        end,
    }
}

fn round_wall(x: f64, radius: f64, end_angle: f64) -> ProfileEdge {
    ProfileEdge::Arc {
        center: [x, 0.0],
        radius,
        start_angle: 0.0,
        end_angle,
        ccw: true,
    }
}

#[test]
fn a_cylinder_whose_rim_stands_off_it_is_halved() {
    halve("cylinder", &wall([10.0, 8.0]), 10.0, 8.0);
}

#[test]
fn a_cone_whose_rim_stands_off_it_is_halved() {
    halve("cone", &wall([6.0, 8.0]), 6.0, 8.0);
}

#[test]
fn a_ball_whose_rim_stands_off_it_is_halved() {
    halve("ball", &round_wall(0.0, 10.0, 0.6_f64.asin()), 8.0, 6.0);
}

#[test]
fn a_ring_whose_rim_stands_off_it_is_halved() {
    let sixty = PI / 3.0;
    halve("ring", &round_wall(6.0, 4.0, sixty), 8.0, 4.0 * sixty.sin());
}
