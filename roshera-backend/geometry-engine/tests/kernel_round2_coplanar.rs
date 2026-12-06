// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! Kernel round 2 (2026-12-05): booleans whose operands touch or lie flat
//! on each other -- ordinary design, not an edge case (CADGenBench 101
//! in-app run K1-stacked / K3 / K4 / K6, Neon pilot N1).

use geometry_engine::math::{Matrix4, Point3, Tolerance, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::extrude::{extrude_profile_regions, ProfileLoop, ProfileRegion};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::sketch2d::sketch_topology::{AnalyticLoop, ProfileExtractor, SketchTopology};
use geometry_engine::sketch2d::{Point2d, Sketch, SketchAnchor, Tolerance2d};
use std::f64::consts::PI;

/// A `w × d × h` box whose centre is `at`.
fn boxed(m: &mut BRepModel, w: f64, d: f64, h: f64, at: [f64; 3]) -> SolidId {
    let s = match TopologyBuilder::new(m).create_box_3d(w, d, h).expect("box") {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    let (lo, hi) = bounds(m, s);
    let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
    transform_solid(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(at[0] - c[0], at[1] - c[1], at[2] - c[2])),
        TransformOptions::default(),
    )
    .expect("place");
    s
}

/// A cylinder standing on `base` (the centre of its bottom cap), axis +Z --
/// `create_cylinder`'s `center` convention.
fn cylinder(m: &mut BRepModel, r: f64, h: f64, base: [f64; 3]) -> SolidId {
    match TopologyBuilder::new(m)
        .create_cylinder_3d(Point3::new(base[0], base[1], base[2]), Vector3::Z, r, h)
        .expect("cylinder")
    {
        GeometryId::Solid(s) => s,
        other => panic!("cylinder built {other:?}"),
    }
}

fn bounds(m: &BRepModel, s: SolidId) -> ([f64; 3], [f64; 3]) {
    let solid = m.solids.get(s).expect("solid");
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for &f in &m.shells.get(solid.outer_shell).expect("shell").faces {
        let face = m.faces.get(f).expect("face");
        for &e in &m.loops.get(face.outer_loop).expect("loop").edges {
            let edge = m.edges.get(e).expect("edge");
            for v in [edge.start_vertex, edge.end_vertex] {
                let p = m.vertices.get(v).expect("vertex").position;
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
        }
    }
    (lo, hi)
}

/// The analytic D-profile (R`r` arcs, flats at y = ±`half_flat`) built as
/// the agent's sketch sends it, extruded `height` from `z0`.
fn d_extrude(m: &mut BRepModel, r: f64, half_flat: f64, z0: f64, height: f64) -> SolidId {
    let sketch = Sketch::new("d".to_string(), SketchAnchor::xy());
    let x = (r * r - half_flat * half_flat).sqrt();
    let a = (half_flat / r).asin();
    sketch
        .add_arc_center_angles(Point2d::new(0.0, 0.0), r, -a, a)
        .expect("right arc");
    sketch
        .add_arc_center_angles(Point2d::new(0.0, 0.0), r, PI - a, PI + a)
        .expect("left arc");
    let p = |px: f64, py: f64| sketch.add_point(Point2d::new(px, py));
    let (tr, tl, bl, br) = (
        p(x, half_flat),
        p(-x, half_flat),
        p(-x, -half_flat),
        p(x, -half_flat),
    );
    sketch.add_line(tr, tl).expect("top");
    sketch.add_line(bl, br).expect("bottom");
    let topo = SketchTopology::analyze(&sketch, &Tolerance2d::default()).expect("topology");
    let profiles = ProfileExtractor::extract_for_extrusion(&topo).expect("profiles");
    let outer =
        match ProfileExtractor::analytic_loop_edges(&sketch, &topo, &profiles[0].outer_boundary)
            .expect("extraction")
        {
            AnalyticLoop::Edges(edges) => edges,
            other => panic!("analytic loop expected, got {other:?}"),
        };
    extrude_profile_regions(
        m,
        Point3::new(0.0, 0.0, z0),
        Vector3::X,
        Vector3::Y,
        &[ProfileRegion {
            outer: ProfileLoop::Edges(outer),
            holes: Vec::new(),
        }],
        height,
        None,
        Tolerance::default(),
    )
    .expect("D extrude")
}

/// Area of a disc of radius `r` cut to the band `|y| ≤ h`.
fn d_area(r: f64, h: f64) -> f64 {
    2.0 * (h * (r * r - h * h).sqrt() + r * r * (h / r).asin())
}

/// Area of the lens two discs (radii `r1`, `r2`, centres `d` apart) share.
fn lens_area(r1: f64, r2: f64, d: f64) -> f64 {
    let a1 = ((d * d + r1 * r1 - r2 * r2) / (2.0 * d * r1)).acos();
    let a2 = ((d * d + r2 * r2 - r1 * r1) / (2.0 * d * r2)).acos();
    r1 * r1 * (a1 - a1.sin() * a1.cos()) + r2 * r2 * (a2 - a2.sin() * a2.cos())
}

fn assert_sound_with_volume(m: &mut BRepModel, s: SolidId, expected: f64, what: &str) {
    let cert = m.certify_solid(s);
    assert!(
        cert.is_sound(),
        "{what}: must be sound: errors {:?} blocking {:?}",
        cert.errors,
        cert.blocking
    );
    let v = m.calculate_solid_volume(s).expect("volume");
    assert!(
        (v - expected).abs() <= 1e-4 * expected,
        "{what}: volume {v} must be {expected}"
    );
}

fn unite(m: &mut BRepModel, a: SolidId, b: SolidId, what: &str) -> SolidId {
    boolean_operation(m, a, b, BooleanOp::Union, BooleanOptions::default())
        .unwrap_or_else(|e| panic!("{what}: union refused: {e}"))
}

/// K4: two overlapping parallel cylinders with coplanar caps (r30 at
/// (−20, 0) and r41 at (40, 0), both z 33..45). Was UNSOUND, 976 open
/// edges, volume 62,634 instead of ~85,000.
#[test]
fn k4_overlapping_cylinders_with_coplanar_caps_unite_sound_and_exact() {
    let mut m = BRepModel::new();
    let a = cylinder(&mut m, 30.0, 12.0, [-20.0, 0.0, 33.0]);
    let b = cylinder(&mut m, 41.0, 12.0, [40.0, 0.0, 33.0]);
    let out = unite(&mut m, a, b, "K4");
    let area = PI * 30.0 * 30.0 + PI * 41.0 * 41.0 - lens_area(30.0, 41.0, 60.0);
    assert_sound_with_volume(&mut m, out, area * 12.0, "K4 figure-8");
}

/// K4 moved far from the origin (y = 240): the two caps' closed circle
/// edges must each wind a whole turn, so the figure-8 is partitioned
/// exactly wherever it sits, not only where rounding happens to help.
#[test]
fn k4_far_from_the_origin_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let a = cylinder(&mut m, 30.0, 12.0, [-20.0, 240.0, 33.0]);
    let b = cylinder(&mut m, 41.0, 12.0, [40.0, 240.0, 33.0]);
    let out = unite(&mut m, a, b, "K4 far");
    let area = PI * 30.0 * 30.0 + PI * 41.0 * 41.0 - lens_area(30.0, 41.0, 60.0);
    assert_sound_with_volume(&mut m, out, area * 12.0, "K4 figure-8 far");
}

/// K1-stacked: a D-ledge standing exactly on a D-base (coplanar contact at
/// z = 30). The imprint used to segment the ledge's arc outline.
#[test]
fn k1_stacked_d_ledge_on_a_d_base_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let base = d_extrude(&mut m, 100.0, 54.0, 0.0, 30.0);
    let ledge = d_extrude(&mut m, 94.0, 42.0, 30.0, 5.0);
    let out = unite(&mut m, base, ledge, "K1-stacked");
    let expected = d_area(100.0, 54.0) * 30.0 + d_area(94.0, 42.0) * 5.0;
    assert_sound_with_volume(&mut m, out, expected, "stacked D-plates");
}

/// K3: a boss flush with the base's bottom (both on z = 0) whose axis lies
/// on the base's y = 54 flat. Was refused "meet TANGENTIALLY ... double
/// root".
#[test]
fn k3_flush_boss_on_a_flat_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let base = d_extrude(&mut m, 100.0, 54.0, 0.0, 30.0);
    let boss = cylinder(&mut m, 12.0, 35.0, [57.0, 54.0, 0.0]);
    let out = unite(&mut m, base, boss, "K3");
    let disc = PI * 144.0;
    let expected = d_area(100.0, 54.0) * 30.0 + 0.5 * disc * 30.0 + disc * 5.0;
    assert_sound_with_volume(&mut m, out, expected, "flush boss");
    // The flush bottom is ONE face: the base's and the boss's bottoms
    // merge (they were left as three faces on z = 0, with seams through the
    // boss footprint that the K6 drill then could not cut).
    assert_eq!(faces_on_plane(&m, out, 0.0), 1, "one bottom face");
}

/// Planar faces of `s` lying on the plane z = `z`.
fn faces_on_plane(m: &BRepModel, s: SolidId, z: f64) -> usize {
    use geometry_engine::primitives::surface::Plane;
    let solid = m.solids.get(s).expect("solid");
    m.shells
        .get(solid.outer_shell)
        .expect("shell")
        .faces
        .iter()
        .filter(|&&f| {
            let face = m.faces.get(f).expect("face");
            m.surfaces
                .get(face.surface_id)
                .and_then(|srf| srf.as_any().downcast_ref::<Plane>())
                .is_some_and(|p| p.normal.z.abs() > 1.0 - 1e-9 && (p.origin.z - z).abs() < 1e-9)
        })
        .count()
}

/// K6: a through-hole coaxial with that flush boss. Was refused with three
/// tangential pairs.
#[test]
fn k6_through_hole_coaxial_with_a_flush_boss_is_sound_and_exact() {
    let mut m = BRepModel::new();
    let base = d_extrude(&mut m, 100.0, 54.0, 0.0, 30.0);
    let boss = cylinder(&mut m, 12.0, 35.0, [57.0, 54.0, 0.0]);
    let body = unite(&mut m, base, boss, "K6 body");
    let drill = cylinder(&mut m, 6.0, 40.0, [57.0, 54.0, -2.0]);
    let out = boolean_operation(
        &mut m,
        body,
        drill,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .unwrap_or_else(|e| panic!("K6: difference refused: {e}"));
    let disc = PI * 144.0;
    let expected = d_area(100.0, 54.0) * 30.0 + 0.5 * disc * 30.0 + disc * 5.0 - PI * 36.0 * 35.0;
    assert_sound_with_volume(&mut m, out, expected, "drilled flush boss");
}

/// A cylinder whose TOP cap is flush with a box's top face and OVERHANGS
/// the box's x = 150 edge, centred far (y = 107) from the face frame's
/// origin. The cap is bounded by one closed circle edge: the exact
/// partition must still see the box edge's piece inside that disc and
/// split the cap (review of kernel round 2: a full circle's start and end
/// coincide, so it added no winding -- at y = 107 the end rounds back onto
/// the start exactly, the disc read empty and its cap was never cut; near
/// the origin the rounding residue happened to point along the tangent and
/// hid the defect).
#[test]
fn a_flush_cylinder_cap_overhanging_a_box_edge_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, 300.0, 300.0, 20.0, [0.0, 0.0, 10.0]);
    let (r, cx) = (10.0, 148.0);
    let post = cylinder(&mut m, r, 15.0, [cx, 107.0, 5.0]);
    let out = unite(&mut m, block, post, "overhanging flush cap");
    // Only the part of the disc beyond x = 150 adds material (z 5..20 is
    // inside the box's z 0..20 everywhere else).
    let d: f64 = 150.0 - cx;
    let beyond = r * r * (d / r).acos() - d * (r * r - d * d).sqrt();
    let expected = 300.0 * 300.0 * 20.0 + beyond * 15.0;
    assert_sound_with_volume(&mut m, out, expected, "overhanging flush cap");
}

/// A boss flush with the base's TOP face on a box (the simplest coplanar
/// contact: cylinder base sitting exactly on the box's top cap).
#[test]
fn a_cylinder_standing_on_a_box_unites_sound_and_exact() {
    let mut m = BRepModel::new();
    let block = boxed(&mut m, 80.0, 60.0, 20.0, [0.0, 0.0, 10.0]);
    let boss = cylinder(&mut m, 10.0, 15.0, [5.0, -4.0, 20.0]);
    let out = unite(&mut m, block, boss, "boss on box");
    let expected = 80.0 * 60.0 * 20.0 + PI * 100.0 * 15.0;
    assert_sound_with_volume(&mut m, out, expected, "boss on box");
}
