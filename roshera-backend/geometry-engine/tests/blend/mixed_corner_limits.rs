// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Where a corner of convex and concave edges meets the rest of the part: other
//! corners on its edges, holes near it, edges that drop out, corners that are
//! nearly square, and blends made after it.

use super::coaxial_rims::least_named;
use super::mixed_corner::*;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::blend_graph::{BlendRadius, EdgeFilletProfile};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::chamfer::{chamfer_edges, ChamferOptions, ChamferType};
use geometry_engine::operations::fillet::{
    fillet_edges_reported, FilletOptions, FilletReport, FilletType, PropagationMode,
};
use geometry_engine::operations::mixed_corner::MixedCornerShape;
use geometry_engine::operations::recorder::{OperationRecorder, RecordedOperation, RecorderError};
use geometry_engine::operations::OperationResult;
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use std::collections::HashMap;
use std::f64::consts::PI;

/// The area a round of radius 1 takes from, or adds to, a square corner.
const SLIVER: f64 = 1.0 - PI / 4.0;

fn drill(m: &mut BRepModel, s: SolidId, at: Vector3, axis: Vector3, r: f64, h: f64) -> SolidId {
    let at = Point3::new(at.x, at.y, at.z);
    let GeometryId::Solid(c) = TopologyBuilder::new(m)
        .create_cylinder_3d(at, axis, r, h)
        .unwrap()
    else {
        panic!("a cylinder is a solid")
    };
    boolean_operation(m, s, c, BooleanOp::Difference, BooleanOptions::default()).unwrap()
}

/// Rounds what can be rounded.
fn what_it_can(
    m: &mut BRepModel,
    s: SolidId,
    e: Vec<EdgeId>,
    kind: FilletType,
    shape: MixedCornerShape,
) -> OperationResult<FilletReport> {
    let o = FilletOptions {
        graceful_corner_skip: true,
        ..options(kind, shape)
    };
    fillet_edges_reported(m, s, e, o)
}

fn every_edge(m: &BRepModel, s: SolidId) -> Vec<EdgeId> {
    let mut e: Vec<EdgeId> = edges_of(m, s).into_keys().collect();
    e.sort_unstable();
    e
}

fn between(m: &BRepModel, s: SolidId, a: Vector3, b: Vector3) -> EdgeId {
    let d = (b - a).normalize().unwrap();
    edges_at(m, s, a)
        .into_iter()
        .find(|(_, at)| (*at - d).magnitude() < 1e-9)
        .unwrap()
        .0
}

fn sizes(m: &BRepModel) -> (usize, usize, usize) {
    (m.vertices.len(), m.edges.len(), m.faces.len())
}

/// A block with a step `up` high across it, and a hole drilled down through it.
fn step(m: &mut BRepModel, up: f64, hole: bool) -> SolidId {
    let s = boxed(m, [-15.0, -10.0, 0.0], [15.0, 10.0, 10.0 + up]);
    let s = less(m, s, [0.0, -10.0, 10.0], [15.0, 10.0, 10.0 + up]);
    if !hole {
        return s;
    }
    drill(m, s, Vector3::new(8.0, 0.0, -1.0), Vector3::Z, 3.0, 20.0)
}

/// Every edge of a stepped block at a radius that leaves nothing of the step's
/// own two edges between the corner at its foot and the ordinary one at its top:
/// the rest is rounded, the edges at those corners are named.
#[test]
fn a_corner_beside_an_ordinary_one_is_skipped_not_fatal() {
    for hole in [false, true] {
        let mut m = BRepModel::new();
        let s = step(&mut m, 3.0, hole);
        let before = m.calculate_solid_volume(s).unwrap();
        let e = every_edge(&m, s);
        let n = e.len();
        let r = what_it_can(&mut m, s, e, FilletType::Constant(2.0), HOLLOW)
            .unwrap_or_else(|e| panic!("hole {hole}: {e}"));
        println!(
            "hole {hole}: built {:?}, skipped {:?}",
            r.built_edges, r.skipped_edges
        );
        // All but the five edges at the two corners at the step's foot.
        assert_eq!(r.built_edges.len(), 13, "hole {hole}: {r:?}");
        assert_eq!(r.built_edges.len() + r.skipped_edges.len(), n);
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "hole {hole}: {c:?}");
        assert!(m.calculate_solid_volume(s).unwrap() < before);
    }
}

/// The same edges asked for by name: refused naming the size the step's wall
/// has room for, before anything is touched. With a step higher than two radii
/// all are made.
#[test]
fn a_corner_beside_an_ordinary_one_is_refused_by_name() {
    let mut m = BRepModel::new();
    let s = step(&mut m, 3.0, false);
    let (e, before) = (every_edge(&m, s), sizes(&m));
    let err = fillet(&mut m, s, e, FilletType::Constant(2.0), HOLLOW).unwrap_err();
    // Two rounds in a wall 3 high: half of it each.
    assert!((least_named(&err.to_string()) - 1.5).abs() < 1e-9, "{err}");
    assert_eq!(sizes(&m), before);

    // Just under the size named, and with room to spare.
    for (high, r) in [(3.0, 1.499), (4.5, 2.0)] {
        let mut m = BRepModel::new();
        let s = step(&mut m, high, false);
        let e = every_edge(&m, s);
        let n = e.len();
        let made = fillet(&mut m, s, e, FilletType::Constant(r), HOLLOW).unwrap();
        assert_eq!(made.built_edges.len(), n);
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{high} high, {r}: {c:?}");
    }
}

/// Four edges, the second of them the only concave one.
const LONE_CONCAVE: &[(f64, f64)] = &[(0.0, -20.0), (86.5, -48.3), (123.7, 3.6), (254.6, -18.8)];

/// A hole keeps the one concave edge of a four-edge corner from being rounded.
/// The three convex ones left there are not a corner of three edges: they go
/// too, and an edge elsewhere is still rounded.
#[test]
fn a_corner_that_loses_an_edge_loses_them_all() {
    let d = directions(LONE_CONCAVE);
    for hole in [false, true] {
        let mut m = BRepModel::new();
        let mut s = pointed(&mut m, LONE_CONCAVE, 6.0);
        if hole {
            // On the face before the concave edge, its rim 0.05 from the edge.
            let out = d[0].cross(&d[1]).normalize().unwrap();
            let into = d[1].cross(&out).normalize().unwrap();
            let into = if into.dot(&d[0]) > 0.0 { into } else { -into };
            let at = d[1] * 4.0 + into * 0.45;
            s = drill(&mut m, s, at - out * 0.5, out, 0.4, 0.8);
        }
        // A foot under the floor: an edge at its bottom is the edge elsewhere.
        let low = m.vertices.iter().map(|(_, v)| v.position[2]);
        let floor = low.fold(0.0, f64::min);
        let (lo, hi) = ([-1.0, -1.0, floor - 1.0], [1.0, 1.0, floor + 1.0]);
        let foot = boxed(&mut m, lo, hi);
        s = boolean_operation(&mut m, s, foot, BooleanOp::Union, BooleanOptions::default())
            .unwrap();
        let sharp = m.certify_solid(s);
        assert!(sharp.is_sound(), "{sharp:?}");
        let foot = Vector3::new(1.0, 1.0, floor - 1.0);
        let away = between(&m, s, foot, foot - Vector3::X * 2.0);
        let mut e = ids(&edges_at(&m, s, Vector3::ZERO));
        assert_eq!(e.len(), 4);
        e.push(away);
        let r = what_it_can(&mut m, s, e, FilletType::Constant(0.4), HOLLOW)
            .unwrap_or_else(|e| panic!("hole {hole}: {e}"));
        println!("hole {hole}: {:?}, {:?}", r.built_edges, r.skipped_edges);
        if hole {
            assert_eq!(r.built_edges, vec![away]);
            assert_eq!(r.skipped_edges.len(), 4);
        } else {
            assert_eq!(r.built_edges.len(), 5);
        }
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "hole {hole}: {c:?}");
    }
}

/// The body of the six-edge corner in a cube, with its edges anywhere near the
/// six axes: each is closed square across it, `reach` out, and the ends meet as
/// the sides of the cube do.
fn cubic(m: &mut BRepModel, rays: &[(f64, f64)], reach: f64) -> SolidId {
    let d = directions(rays);
    let (next, last) = (|i: usize| (i + 1) % 6, |i: usize| (i + 5) % 6);
    let meet = |p: [(Vector3, f64); 3]| {
        let det = p[0].0.dot(&p[1].0.cross(&p[2].0));
        (p[1].0.cross(&p[2].0) * p[0].1
            + p[2].0.cross(&p[0].0) * p[1].1
            + p[0].0.cross(&p[1].0) * p[2].1)
            * (1.0 / det)
    };
    let end = |i: usize| (d[i], reach);
    let mut at = |p: Vector3| m.vertices.add(p.x, p.y, p.z);
    let tip = at(Vector3::ZERO);
    let ends: Vec<u32> = d.iter().map(|&d| at(d * reach)).collect();
    let above: Vec<u32> = (0..6)
        .map(|i| at(meet([(d[i].cross(&d[next(i)]), 0.0), end(i), end(next(i))])))
        .collect();
    let mut corner = |i: usize| at(meet([end(last(i)), end(i), end(next(i))]));
    let (k0, k2, k4) = (corner(0), corner(2), corner(4));
    let k = [k0, k2, k4];
    let far = at(meet([end(1), end(3), end(5)]));
    let mut polygons = Vec::new();
    for i in 0..6 {
        polygons.push(vec![tip, ends[i], above[i], ends[next(i)]]);
        polygons.push(if i % 2 == 0 {
            vec![ends[i], above[last(i)], k[i / 2], above[i]]
        } else {
            let (a, b) = (k[i / 2], k[next(i) / 2]);
            vec![ends[i], above[last(i)], a, far, b, above[i]]
        });
    }
    solid_of(m, &polygons)
}

/// The square corner with one edge turned a little: made with the volume of the
/// square one (the difference is of the order of the turn), or refused by name.
#[test]
fn nearly_square_corners() {
    let e = (1.0f64 / 3.0f64.sqrt()).asin().to_degrees();
    let mut wrong = Vec::new();
    for tilt in [0.0, 1e-9, 1e-8, 1e-7, 1e-6, 1e-5f64] {
        for (turned, (across, up)) in [(0, (0.7, 0.4)), (1, (1.0, 0.0)), (2, (0.3, -0.8))] {
            if tilt == 0.0 && turned > 0 {
                continue;
            }
            for (shape, square) in [(HOLLOW, -0.3410162983451), (RAISED, 0.3410162983451)] {
                let mut rays: Vec<(f64, f64)> = (0..6)
                    .map(|i| (60.0 * i as f64, if i % 2 == 0 { e } else { -e }))
                    .collect();
                rays[turned].0 += (across * tilt).to_degrees();
                rays[turned].1 += (up * tilt).to_degrees();
                let what = format!("tilt {tilt:e} of edge {turned}, {shape:?}");
                let mut m = BRepModel::new();
                let s = cubic(&mut m, &rays, 4.0);
                let sharp = m.certify_solid(s);
                assert!(sharp.is_sound(), "{what}: the sharp body: {sharp:?}");
                let before = m.calculate_solid_volume(s).unwrap();
                let (tip, counts) = (origin_vertex(&m), sizes(&m));
                let edges = ids(&edges_at(&m, s, Vector3::ZERO));
                match fillet(&mut m, s, edges, FilletType::Constant(1.0), shape) {
                    Ok(_) => {
                        let got = m.calculate_solid_volume(s).unwrap() - before;
                        let c = m.certify_solid(s);
                        println!("{what}: {got}, sound {}", c.is_sound());
                        if !c.is_sound() || (got - square).abs() > 1e-6 + 20.0 * tilt {
                            wrong.push(format!("{what}: {got} for {square}: {c:?}"));
                        }
                    }
                    Err(e) => {
                        println!("{what}: {e}");
                        let named = e.to_string().contains(&format!("vertex {tip}"));
                        if !named || sizes(&m) != counts {
                            wrong.push(format!("{what}: {e}"));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A body with the given edges at the origin, inside an upright prism with one
/// side square to each edge's direction in plan, `out` from the origin.
fn prism(m: &mut BRepModel, rays: &[(f64, f64)], out: f64) -> SolidId {
    let n = rays.len();
    let next = |i: usize| (i + 1) % n;
    let d = directions(rays);
    let plan: Vec<Vector3> = rays
        .iter()
        .map(|r| Vector3::new(r.0.to_radians().cos(), r.0.to_radians().sin(), 0.0))
        .collect();
    let ends: Vec<Vector3> = (0..n).map(|i| d[i] * (out / d[i].dot(&plan[i]))).collect();
    // Two sides meet in an upright line; the face between them crosses it here.
    let above: Vec<Vector3> = (0..n)
        .map(|i| {
            let (a, b, f) = (plan[i], plan[next(i)], d[i].cross(&d[next(i)]));
            let det = a.x * b.y - a.y * b.x;
            let (x, y) = (out * (b.y - a.y) / det, out * (a.x - b.x) / det);
            Vector3::new(x, y, -(f.x * x + f.y * y) / f.z)
        })
        .collect();
    let low = ends.iter().chain(&above).map(|p| p.z).fold(0.0, f64::min) - out;
    let mut at = |p: Vector3| m.vertices.add(p.x, p.y, p.z);
    let tip = at(Vector3::ZERO);
    let below: Vec<u32> = above
        .iter()
        .map(|p| at(Vector3::new(p.x, p.y, low)))
        .collect();
    let above: Vec<u32> = above.into_iter().map(&mut at).collect();
    let ends: Vec<u32> = ends.into_iter().map(&mut at).collect();
    let mut polygons = vec![below.iter().rev().copied().collect::<Vec<u32>>()];
    for i in 0..n {
        let j = next(i);
        polygons.push(vec![tip, ends[i], above[i], ends[j]]);
        polygons.push(vec![ends[j], above[i], below[i], below[j], above[j]]);
    }
    solid_of(m, &polygons)
}

fn radii_by_ray(e: &[(EdgeId, Vector3)], rays: &[(f64, f64)], radii: &[f64]) -> FilletType {
    let d = directions(rays);
    let of = |at: Vector3| d.iter().position(|d| (*d - at).magnitude() < 1e-9).unwrap();
    FilletType::PerEdgeConstant(e.iter().map(|&(e, at)| (e, radii[of(at)])).collect())
}

/// The ball can take this corner, but a patch it sweeps has no surface the
/// kernel can write: the corner's own refusal, not a failure half way.
#[test]
fn a_patch_that_cannot_be_written_is_the_corners_refusal() {
    let rays = &[
        (-5.5, 30.3),
        (60.3, -29.6),
        (125.1, 40.7),
        (183.2, -40.8),
        (243.3, 33.8),
        (300.5, -40.4),
    ];
    let mut m = BRepModel::new();
    let s = cubic(&mut m, rays, 8.0);
    let sharp = m.certify_solid(s);
    assert!(sharp.is_sound(), "{sharp:?}");
    let (tip, counts) = (origin_vertex(&m), sizes(&m));
    let e = edges_at(&m, s, Vector3::ZERO);
    let kind = radii_by_ray(&e, rays, &[1.03, 1.0, 0.78, 1.0, 2.37, 1.0]);
    let err = fillet(&mut m, s, ids(&e), kind, HOLLOW).unwrap_err();
    println!("{err}");
    let (v, _) = refused(err);
    assert_eq!(v, tip);
    assert_eq!(sizes(&m), counts);
}

/// Two faces beside one of the six edges 2 degrees from flush: no edge that near
/// flush is rounded, and the corner says so before anything is touched.
#[test]
fn a_corner_with_an_edge_almost_flush_is_refused_by_name() {
    let rays = &[
        (35.173, -59.995),
        (129.071, -66.295),
        (135.293, 9.18),
        (172.831, 4.888),
        (195.794, 68.749),
        (267.711, -29.321),
    ];
    let radii = [1.0, 2.134, 1.0, 2.144, 1.0, 1.3515];
    let mut m = BRepModel::new();
    let s = prism(&mut m, rays, 8.0);
    let sharp = m.certify_solid(s);
    assert!(sharp.is_sound(), "{sharp:?}");
    let (tip, counts) = (origin_vertex(&m), sizes(&m));
    let e = edges_at(&m, s, Vector3::ZERO);
    let kind = radii_by_ray(&e, rays, &radii);
    let (v, why) = refused(fillet(&mut m, s, ids(&e), kind, RAISED).unwrap_err());
    assert_eq!(v, tip);
    assert!(why.contains("near flush"), "{why}");
    assert_eq!(sizes(&m), counts);
}

/// The ball touches a face 0.074 past the line of one of its edges, where the
/// fillet of another edge has taken the face beside it away: the face goes on
/// there. The figure is from the grid program, as in `mixed_corner.rs`.
#[test]
fn a_contact_past_an_edges_line_is_on_the_face() {
    let rays = &[
        (12.54, 24.08),
        (79.85, -18.51),
        (124.6, 33.53),
        (181.04, -26.76),
        (264.14, 37.82),
        (276.15, -19.19),
    ];
    let radii = [1.613, 1.0, 3.0, 1.0, 0.838, 1.0];
    let mut m = BRepModel::new();
    let s = cubic(&mut m, rays, 8.0);
    let sharp = m.certify_solid(s);
    assert!(sharp.is_sound(), "{sharp:?}");
    let before = m.calculate_solid_volume(s).unwrap();
    let e = edges_at(&m, s, Vector3::ZERO);
    let kind = radii_by_ray(&e, rays, &radii);
    fillet(&mut m, s, ids(&e), kind, HOLLOW).unwrap();
    let d = directions(rays);
    let on_side = |p: Vector3| d.iter().any(|d| p.dot(d) > 8.0 - 1e-6);
    assert_smooth(&mut m, s, &on_side, "past the line");
    let got = m.calculate_solid_volume(s).unwrap() - before;
    println!("past the line: volume change {got}");
    assert!((got - PAST_THE_LINE).abs() < 5e-3, "{got}");
}
const PAST_THE_LINE: f64 = -9.8167;

/// A block with a pocket 40 by 20 and 10 deep, its mouth in the top face.
fn pocketed(m: &mut BRepModel) -> SolidId {
    let s = boxed(m, [-30.0, -20.0, -15.0], [30.0, 20.0, 15.0]);
    less(m, s, [-20.0, -10.0, 5.0], [20.0, 10.0, 25.0])
}

fn mouth(m: &BRepModel, s: SolidId) -> Vec<EdgeId> {
    let mut e = Vec::new();
    for (x, y) in [(-20.0, -10.0), (20.0, -10.0), (20.0, 10.0), (-20.0, 10.0)] {
        e.extend(ids(&edges_at(m, s, Vector3::new(x, y, 15.0))));
    }
    e.sort_unstable();
    e.dedup();
    e
}

/// A hole past the end of the mouth's edges, off the corner along its diagonal.
/// The rim's round reaches 1.17 out there: a hole beyond that is in nobody's
/// way, one nearer is.
#[test]
fn a_hole_past_the_end_of_an_edge_is_not_in_its_way() {
    for (clear, all) in [(1.6, true), (1.3, true), (1.0, false)] {
        let mut m = BRepModel::new();
        let s = pocketed(&mut m);
        let k = (clear + 1.5) / 2.0f64.sqrt();
        let at = Vector3::new(20.0 + k, 10.0 + k, -16.0);
        let s = drill(&mut m, s, at, Vector3::Z, 1.5, 32.0);
        let before = m.calculate_solid_volume(s).unwrap();
        let e = mouth(&m, s);
        assert_eq!(e.len(), 8);
        let r = what_it_can(&mut m, s, e, FilletType::Constant(2.0), HOLLOW);
        if !all {
            // One corner lost takes its edges, those take the next corner, and
            // so on round the mouth: what is left are uprights, each alone.
            let r = r.unwrap_or_else(|e| panic!("clear by {clear}: {e}"));
            assert!(!r.built_edges.is_empty() && r.built_edges.len() <= 4);
            assert_eq!(r.built_edges.len() + r.skipped_edges.len(), 8);
            let c = m.certify_solid(s);
            assert!(c.is_sound(), "clear by {clear}: {c:?}");
            let want = r.built_edges.len() as f64 * 4.0 * SLIVER * 10.0;
            let got = m.calculate_solid_volume(s).unwrap() - before;
            assert!((got - want).abs() < 1e-6, "{got} for {want}");
            continue;
        }
        let r = r.unwrap_or_else(|e| panic!("clear by {clear}: {e}"));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "clear by {clear}: {c:?}");
        assert_eq!(r.built_edges.len(), 8, "clear by {clear}");
        // As in `a_pocket_and_its_rim`, at radius 2.
        let deep = 2.0 - 2.0 / (6.0 * SLIVER);
        let rim = 2.0 * (36.0 + 16.0) + 2.0 * PI * (2.0 + deep);
        let want = 4.0 * SLIVER * (4.0 * 10.0 - rim);
        let got = m.calculate_solid_volume(s).unwrap() - before;
        assert!((got - want).abs() < 1e-6, "{got} for {want}");
    }
}

/// A bore of radius 10 whose nearest point to a slanted edge lies between the
/// points it was looked at: 1.9 from the edge where a round of 2 would lie.
#[test]
fn a_bore_is_measured_as_a_circle() {
    let (sin, cos) = 15.0f64.to_radians().sin_cos();
    for (clear, made) in [(1.9, false), (2.1, true)] {
        let mut m = BRepModel::new();
        // A block 60 by 40 by 20 turned by 15 degrees, its long side along `u`.
        let (u, v) = (Vector3::new(cos, sin, 0.0), Vector3::new(-sin, cos, 0.0));
        let at = |x: f64, y: f64, z: f64| u * x + v * y + Vector3::Z * z;
        let plan = [(0.0, 0.0), (60.0, 0.0), (60.0, 40.0), (0.0, 40.0)];
        let mut add = |p: Vector3| m.vertices.add(p.x, p.y, p.z);
        let low: Vec<u32> = plan.iter().map(|p| add(at(p.0, p.1, 0.0))).collect();
        let top: Vec<u32> = plan.iter().map(|p| add(at(p.0, p.1, 20.0))).collect();
        let mut polygons = vec![low.iter().rev().copied().collect(), top.clone()];
        for i in 0..4 {
            let j = (i + 1) % 4;
            polygons.push(vec![low[i], low[j], top[j], top[i]]);
        }
        let s = solid_of(&mut m, &polygons);
        let s = drill(
            &mut m,
            s,
            at(30.0, 30.0 - clear, -1.0),
            Vector3::Z,
            10.0,
            22.0,
        );
        let edge = between(&m, s, at(0.0, 40.0, 20.0), at(60.0, 40.0, 20.0));
        let other = between(&m, s, at(0.0, 0.0, 0.0), at(60.0, 0.0, 0.0));
        let r = what_it_can(
            &mut m,
            s,
            vec![edge, other],
            FilletType::Constant(2.0),
            HOLLOW,
        )
        .unwrap_or_else(|e| panic!("clear by {clear}: {e}"));
        println!("clear by {clear}: {r:?}");
        assert_eq!(r.built_edges.contains(&edge), made, "clear by {clear}");
        assert!(r.built_edges.contains(&other));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "clear by {clear}: {c:?}");
    }
}

/// Only convex or only concave edges of the six: each choice is refused naming
/// the corner, with the model as it was, or it is right.
#[test]
fn edges_of_one_kind_at_a_corner_of_both() {
    let mut wrong = Vec::new();
    let mut tried = 0;
    for mask in 1u32..63 {
        for graceful in [false, true] {
            let mut m = BRepModel::new();
            let s = stepped(&mut m);
            let e = edges_at(&m, s, Vector3::ZERO);
            let some: Vec<_> = (0..6)
                .filter(|i| mask >> i & 1 == 1)
                .map(|i| e[i])
                .collect();
            let up = some.iter().filter(|(_, d)| d.x + d.y + d.z > 0.0).count();
            if up != 0 && up != some.len() {
                continue;
            }
            tried += 1;
            let (corner, counts) = (origin_vertex(&m), sizes(&m));
            let what = format!(
                "{} {} edge(s), {}",
                some.len(),
                if up == 0 { "concave" } else { "convex" },
                if graceful { "what it can" } else { "by name" }
            );
            let made = if graceful {
                what_it_can(&mut m, s, ids(&some), FilletType::Constant(1.0), HOLLOW)
            } else {
                fillet(&mut m, s, ids(&some), FilletType::Constant(1.0), HOLLOW)
            };
            match made {
                Err(e) => {
                    println!("{what}: {e}");
                    let named = e
                        .to_string()
                        .to_lowercase()
                        .contains(&format!("vertex {corner} "));
                    if !named || sizes(&m) != counts {
                        wrong.push(format!("{what}: {e}"));
                    }
                }
                Ok(r) => {
                    let c = m.certify_solid(s);
                    let v = m.calculate_solid_volume(s).unwrap();
                    println!("{what}: made {r:?}, volume {v}, sound {}", c.is_sound());
                    // Each runs on flush to where its walls end, clear of the others.
                    let by = if up == 0 { 1.0 } else { -1.0 };
                    let one = (1.0 - std::f64::consts::FRAC_PI_4) * 4.0;
                    let want = 256.0 + by * one * some.len() as f64;
                    if !c.is_sound() || (v - want).abs() > 1e-9 * want {
                        wrong.push(format!("{what}: made, volume {v}, sound {}", c.is_sound()));
                    }
                }
            }
        }
    }
    assert_eq!(tried, 28);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn chamfer(d: f64) -> ChamferOptions {
    ChamferOptions {
        chamfer_type: ChamferType::EqualDistance(d),
        distance1: d,
        distance2: d,
        symmetric: true,
        ..Default::default()
    }
}

/// A chamfer along an edge that ends on a corner's own fillet strip is cut
/// against the cylinder exactly, as against any other fillet.
#[test]
fn a_chamfer_crosses_a_corners_strip() {
    // The wedge over the three straight millimetres, then over the round, where
    // the face falls away by h(y) = 1 - sqrt(1 - y^2).
    let far = (3.0f64).sqrt() / 2.0;
    // (d - h)^2 with d = 1/2: 1/4 - h + h^2 = 5/4 - y^2 - sqrt(1 - y^2)
    let round =
        1.25 * far - far.powi(3) / 3.0 - 0.5 * (far * (1.0 - far * far).sqrt() + far.asin());
    let want = -0.5 * (0.25 * 3.0 + round);
    // How far the volume of the finished body is from that.
    let cut = |m: &mut BRepModel, s: SolidId, what: &str| -> f64 {
        let before = m.calculate_solid_volume(s).unwrap();
        // The fillet along +x ends in the side x = 4; an edge of that side
        // starts where the round does, one from the corner.
        let start = m
            .vertices
            .iter()
            .map(|(id, _)| position(m, id))
            .find(|p| (p.x - 4.0).abs() < 1e-9 && (p.y.abs() + p.z.abs() - 1.0).abs() < 1e-9)
            .unwrap();
        let away = Vector3::new(0.0, start.y, start.z);
        let edge = between(m, s, start, start + away);
        chamfer_edges(m, s, vec![edge], chamfer(0.5)).unwrap_or_else(|e| panic!("{what}: {e}"));
        let c = m.certify_solid(s);
        assert!(c.is_sound(), "{what}: {c:?}");
        // One edge runs down the round, on the cylinder and on the chamfer.
        let across = Vector3::X.cross(&away);
        let crossing = every_edge(m, s).into_iter().filter(|&e| {
            (0..=16).all(|k| {
                let p = m.edges.get(e).unwrap();
                let p = p.evaluate(k as f64 / 16.0, &m.curves).unwrap() - Point3::ORIGIN;
                let (y, z) = (p.dot(&away), p.dot(&across).abs());
                let deep = 1.0 - (1.0 - (1.0 - y) * (1.0 - y)).max(0.0).sqrt();
                y < 1.0 + 1e-9 && (z - deep).abs() < 1e-9 && (4.0 - p.x - (0.5 - z)).abs() < 1e-9
            })
        });
        assert_eq!(crossing.count(), 1, "{what}");
        (m.calculate_solid_volume(s).unwrap() - before - want).abs()
    };
    // The kernel measures such a trimmed round to a few 1e-4 only, on a plain
    // box as here; the corner's strip may not be worse.
    let mut m = BRepModel::new();
    let s = boxed(&mut m, [0.0, -4.0, -4.0], [4.0, 0.0, 0.0]);
    let e = vec![between(&m, s, Vector3::ZERO, Vector3::new(4.0, 0.0, 0.0))];
    fillet(&mut m, s, e, FilletType::Constant(1.0), HOLLOW).unwrap();
    let plain = cut(&mut m, s, "plain box");
    for shape in [HOLLOW, RAISED] {
        let mut m = BRepModel::new();
        let s = stepped(&mut m);
        let e = ids(&edges_at(&m, s, Vector3::ZERO));
        fillet(&mut m, s, e, FilletType::Constant(1.0), shape).unwrap();
        let off = cut(&mut m, s, &format!("{shape:?}"));
        println!("{shape:?}: {off:e} from the exact volume, a plain box {plain:e}");
        assert!(off <= plain, "{shape:?}: {off:e}, a plain box {plain:e}");
    }
}

/// A corner's strip whose far end is left for two chamfers: closed by them as
/// at the corner of a plain box.
#[test]
fn two_chamfers_finish_the_far_end_of_a_corners_strip() {
    let far = Vector3::new(4.0, 0.0, 0.0);
    let finish = |m: &mut BRepModel, s: SolidId, e: Vec<EdgeId>| -> f64 {
        let v = (0..200u32)
            .find(|&v| m.vertices.get(v).is_some_and(|_| position(m, v) == far))
            .unwrap();
        let others: Vec<EdgeId> = edges_at(m, s, far)
            .into_iter()
            .filter(|(e, d)| d.x.abs() < 0.5 && m.edges.get(*e).is_some())
            .map(|e| e.0)
            .collect();
        assert_eq!(others.len(), 2);
        let o = FilletOptions {
            partial_corner_vertices: vec![v],
            ..options(FilletType::Constant(1.0), HOLLOW)
        };
        fillet_edges_reported(m, s, e, o).unwrap();
        let after = |m: &mut BRepModel| {
            m.calculate_solid_volume(s)
                .unwrap_or_else(|| panic!("no volume"))
        };
        let c = ChamferOptions {
            partial_corner_vertices: vec![],
            ..chamfer(1.0)
        };
        chamfer_edges(m, s, others, c).unwrap();
        let cert = m.certify_solid(s);
        assert!(cert.is_sound(), "{cert:?}");
        after(m)
    };
    let mut m = BRepModel::new();
    let s = boxed(&mut m, [0.0, -4.0, -4.0], [4.0, 0.0, 0.0]);
    let e = vec![between(&m, s, Vector3::ZERO, far)];
    // Less the round's own four millimetres.
    let plain = finish(&mut m, s, e) - 64.0 + 4.0 * SLIVER;

    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let e = ids(&edges_at(&m, s, Vector3::ZERO));
    let got = finish(&mut m, s, e) - 255.6589837016549;
    assert!(
        (got - plain).abs() < 1e-6,
        "{got}, at a plain corner {plain}"
    );
}

/// One edge at the corner whose radius changes: refused there by name; away
/// from any corner it does not trouble the corner.
#[test]
fn a_changing_radius_away_from_the_corner() {
    let mut m = BRepModel::new();
    let s = stepped(&mut m);
    let mut kinds: HashMap<EdgeId, EdgeFilletProfile> = edges_at(&m, s, Vector3::ZERO)
        .into_iter()
        .map(|(e, _)| (e, EdgeFilletProfile::Radius(BlendRadius::Constant(1.0))))
        .collect();
    let lone = between(
        &m,
        s,
        Vector3::new(-4.0, -4.0, -4.0),
        Vector3::new(4.0, -4.0, -4.0),
    );
    let ramp = EdgeFilletProfile::Radius(BlendRadius::Linear {
        start: 0.5,
        end: 1.0,
    });
    kinds.insert(lone, ramp);
    let e: Vec<EdgeId> = kinds.keys().copied().collect();
    fillet(&mut m, s, e, FilletType::PerEdgeProfile(kinds), HOLLOW).unwrap();
    let c = m.certify_solid(s);
    assert!(c.is_sound(), "{c:?}");
}

/// What the kernel records.
#[derive(Debug, Default)]
struct Notes(std::sync::Mutex<Vec<RecordedOperation>>);

impl OperationRecorder for Notes {
    fn record(&self, operation: RecordedOperation) -> Result<(), RecorderError> {
        self.0.lock().unwrap().push(operation);
        Ok(())
    }
}

/// Three convex edges, two of them 5.5 degrees from one line, so that asking for
/// one takes the other along. A radius that is not one number is recorded for
/// every edge filleted, or nothing is filleted.
#[test]
fn an_edge_taken_along_is_recorded_or_refused() {
    let at = [
        [10.0, 6.237670936892951, 0.0],
        [-9.922613496470793, 1.2840240126461961, -11.78945004715492],
        [-9.953961983671787, 0.9584575252022397, 0.0],
        [-9.356107718751751, 7.167411462450923, 0.0],
        [-1.6875682766494007, 0.512007634844212, -12.540345573874816],
        [10.0, 3.2961864608843596, -5.867169505029354],
        [4.999999999999998, -0.24016722242590005, -8.656923223944647],
        [10.0, -0.16011148161726674, -5.771282149296432],
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
    ];
    let polygons: [&[usize]; 7] = [
        &[8, 9, 0, 3, 2],
        &[8, 2, 1, 4, 6],
        &[8, 6, 7, 9],
        &[7, 5, 0, 9],
        &[3, 1, 2],
        &[7, 6, 4, 5],
        &[1, 3, 0, 5, 4],
    ];
    for kind in [
        FilletType::Chord(0.05),
        FilletType::Chord(0.1),
        FilletType::Chord(0.2),
        FilletType::Variable(0.5, 0.5),
        FilletType::VariableStations(vec![(0.0, 0.5), (1.0, 0.5)]),
    ] {
        let mut m = BRepModel::new();
        let v = at.map(|p| m.vertices.add(p[0], p[1], p[2]));
        let polygons = polygons.map(|p| p.iter().map(|&i| v[i]).collect::<Vec<u32>>());
        let s = solid_of(&mut m, &polygons);
        let sharp = m.certify_solid(s);
        assert!(sharp.is_sound(), "{sharp:?}");
        let e: Vec<EdgeId> = edges_at(&m, s, Vector3::ZERO)
            .into_iter()
            .filter(|(_, d)| d.x > -0.5)
            .map(|e| e.0)
            .collect();
        assert_eq!(e.len(), 2);
        let notes = std::sync::Arc::new(Notes::default());
        let _ = m.attach_recorder(Some(notes.clone()));
        let o = FilletOptions {
            propagation: PropagationMode::Tangent,
            common: geometry_engine::operations::CommonOptions {
                validate_before: false,
                ..Default::default()
            },
            ..options(kind.clone(), HOLLOW)
        };
        let counts = sizes(&m);
        let made = fillet_edges_reported(&mut m, s, e, o);
        let notes = notes.0.lock().unwrap();
        let Ok(r) = made else {
            println!("{kind:?}: {}", made.unwrap_err());
            assert!(notes.is_empty() && sizes(&m) == counts, "{kind:?}");
            continue;
        };
        println!("{kind:?}: made {:?}", r.built_edges);
        let radii = &notes[0].parameters["edge_radii"];
        let recorded = radii.as_array().map(Vec::len);
        assert_eq!(recorded, Some(r.built_edges.len()), "{kind:?}: {radii}");
    }
}

/// One radius of several is too large for its edge: rounding what can be
/// rounded leaves that edge sharp and makes the others. A radius for an edge
/// that was not asked for is refused.
#[test]
fn a_radius_too_large_for_its_edge_leaves_that_edge() {
    type Radii = fn(HashMap<EdgeId, f64>) -> FilletType;
    let kinds: [Radii; 2] = [FilletType::PerEdgeConstant, |m| {
        let profile = |r| EdgeFilletProfile::Radius(BlendRadius::Constant(r));
        FilletType::PerEdgeProfile(m.into_iter().map(|(e, r)| (e, profile(r))).collect())
    }];
    for kind in kinds {
        let mut m = BRepModel::new();
        let s = boxed(&mut m, [0.0; 3], [20.0; 3]);
        let mut along: Vec<EdgeId> = m
            .edges
            .iter()
            .filter(|(_, e)| {
                let x = |v: u32| m.vertices.get(v).unwrap().position[0];
                (x(e.start_vertex) - x(e.end_vertex)).abs() > 1.0
            })
            .map(|(id, _)| id)
            .collect();
        along.sort_unstable();
        let radii = |of: &[EdgeId]| kind(of.iter().copied().zip([1.0, 2.0, 25.0, 0.5]).collect());
        let three = along[..3].to_vec();
        let all = radii(&along);
        assert!(what_it_can(&mut m, s, three, all.clone(), HOLLOW).is_err());
        let r = what_it_can(&mut m, s, along.clone(), all, HOLLOW).unwrap();
        assert_eq!(r.built_edges, [along[0], along[1], along[3]]);
        assert_eq!(r.skipped_edges.len(), 1);
        assert_eq!(r.skipped_edges[0].edge, along[2]);
        assert!(m.certify_solid(s).is_sound());
        let want = 8000.0 - SLIVER * 20.0 * (1.0 + 4.0 + 0.25);
        let v = m.calculate_solid_volume(s).unwrap();
        assert!((v - want).abs() < 1e-6, "{v} for {want}");
    }
}
