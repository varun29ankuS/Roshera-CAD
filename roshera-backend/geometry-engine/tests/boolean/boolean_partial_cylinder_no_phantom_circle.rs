// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]

//! A boolean against a PARTIAL cylinder face imprints only the arc that is on
//! the face — never the full circle (NIST CTC 01 defects a/c; CADGenBench 101
//! in-app run K1).
//!
//! The plane–cylinder cutting curve is a full circle. Its clip against the
//! planar face came back `Full`; its clip against the cylinder face came back
//! `NotApplicable` whenever that face was partial (an extruded arc's wall, or
//! a cylinder a boolean had already trimmed), and the pair was read as "keep
//! the whole circle". The half of it off the wall was imprinted on the planar
//! cap: a phantom half-circle, an open or non-manifold solid, a wrong volume.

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

/// A cylinder standing on `base` (the centre of its bottom cap), axis +Z.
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

/// Extrude one sketch region (lines and centre/angle arcs on the XY plane at
/// height `z0`) by `height` along +Z — the `psketch_extrude` path.
fn sketch_extrude(
    m: &mut BRepModel,
    points: &[(f64, f64)],
    lines: &[(usize, usize)],
    arcs: &[((f64, f64), f64, f64, f64)],
    z0: f64,
    height: f64,
) -> SolidId {
    let sketch = Sketch::new("cutter".to_string(), SketchAnchor::xy());
    let ids: Vec<_> = points
        .iter()
        .map(|&(x, y)| sketch.add_point(Point2d::new(x, y)))
        .collect();
    for &(a, b) in lines {
        sketch.add_line(ids[a], ids[b]).expect("line");
    }
    for &((cx, cy), r, a0, a1) in arcs {
        sketch
            .add_arc_center_angles(Point2d::new(cx, cy), r, a0, a1)
            .expect("arc");
    }
    let topo = SketchTopology::analyze(&sketch, &Tolerance2d::default()).expect("topology");
    let profiles = ProfileExtractor::extract_for_extrusion(&topo).expect("profiles");
    assert_eq!(profiles.len(), 1, "one closed region");
    let outer =
        match ProfileExtractor::analytic_loop_edges(&sketch, &topo, &profiles[0].outer_boundary)
            .expect("extraction")
        {
            AnalyticLoop::Edges(edges) => edges,
            other => panic!("the loop must extract analytically, got {other:?}"),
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
    .expect("sketch extrude")
}

fn face_count(m: &BRepModel, s: SolidId) -> usize {
    let solid = m.solids.get(s).expect("solid");
    m.shells.get(solid.outer_shell).expect("shell").faces.len()
}

fn assert_sound_with_volume(m: &mut BRepModel, s: SolidId, expected: f64, what: &str) {
    let cert = m.certify_solid(s);
    assert!(cert.is_sound(), "{what}: must be sound: {:?}", cert.errors);
    let v = m.calculate_solid_volume(s).expect("volume");
    assert!(
        (v - expected).abs() <= 1e-4 * expected,
        "{what}: volume {v} must be {expected}"
    );
}

/// Area of a disc of radius `r` cut to the band `|y| ≤ h` (a "D-plate").
fn d_area(r: f64, h: f64) -> f64 {
    2.0 * (h * (r * r - h * h).sqrt() + r * r * (h / r).asin())
}

#[test]
fn a_box_minus_a_half_disc_is_sound_with_eight_faces() {
    // 100 × 100 × 20 block; the cutter is one line and one R20 arc (the
    // right half of a disc centred at (50, 50)), through the block.
    let mut m = BRepModel::new();
    let block = boxed(&mut m, 100.0, 100.0, 20.0, [50.0, 50.0, 10.0]);
    let cutter = sketch_extrude(
        &mut m,
        &[(50.0, 30.0), (50.0, 70.0)],
        &[(1, 0)],
        &[((50.0, 50.0), 20.0, -PI / 2.0, PI / 2.0)],
        -1.0,
        22.0,
    );
    let out = boolean_operation(
        &mut m,
        block,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference");
    assert_eq!(
        face_count(&m, out),
        8,
        "six block faces, the flat wall and the half-cylinder wall"
    );
    let expected = 100.0 * 100.0 * 20.0 - 0.5 * PI * 20.0 * 20.0 * 20.0;
    assert_sound_with_volume(&mut m, out, expected, "box minus half-disc");
}

#[test]
fn the_vault_obround_cut_through_a_block_is_sound_and_exact() {
    // NIST CTC 01 recipe (a): block 200 × 100 × 50 standing on z = -50,
    // centred at (6100, 50); an obround of two lines and two R20 arcs,
    // centres 80 apart, extruded 52 from z = -51 — through the block.
    let mut m = BRepModel::new();
    let block = boxed(&mut m, 200.0, 100.0, 50.0, [6100.0, 50.0, -25.0]);
    let cutter = sketch_extrude(
        &mut m,
        &[
            (6060.0, 30.0),
            (6140.0, 30.0),
            (6140.0, 70.0),
            (6060.0, 70.0),
        ],
        &[(0, 1), (2, 3)],
        &[
            ((6140.0, 50.0), 20.0, -PI / 2.0, PI / 2.0),
            ((6060.0, 50.0), 20.0, PI / 2.0, 3.0 * PI / 2.0),
        ],
        -51.0,
        52.0,
    );
    let cutter_volume = m.calculate_solid_volume(cutter).expect("cutter volume");
    assert!(
        (cutter_volume - (80.0 * 40.0 + PI * 400.0) * 52.0).abs() < 1e-3 * cutter_volume,
        "the cutter alone is right: {cutter_volume}"
    );
    let out = boolean_operation(
        &mut m,
        block,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference");
    let expected = 1_000_000.0 - (80.0 * 40.0 + PI * 20.0 * 20.0) * 50.0;
    assert_sound_with_volume(&mut m, out, expected, "block minus obround");
}

/// A D-plate: cylinder `r` × `h` standing on `z0`, intersected with the
/// `2r × 2·half_flat × h` box over it.
fn d_plate(m: &mut BRepModel, r: f64, half_flat: f64, h: f64, z0: f64) -> SolidId {
    let cyl = cylinder(m, r, h, [0.0, 0.0, z0]);
    let bx = boxed(m, 2.0 * r, 2.0 * half_flat, h, [0.0, 0.0, z0 + h / 2.0]);
    let plate = boolean_operation(
        m,
        cyl,
        bx,
        BooleanOp::Intersection,
        BooleanOptions::default(),
    )
    .expect("cylinder ∩ box");
    assert_sound_with_volume(m, plate, d_area(r, half_flat) * h, "a D-plate on its own");
    plate
}

#[test]
fn two_overlapping_d_plates_unite_sound_without_doubling() {
    // CADGenBench 101 K1, overlapped: base r100 × 30 with flats at y = ±54;
    // ledge r94 × 7 with flats at y = ±42 starting at z = 28, 2 mm inside the
    // base. The ledge's curved walls are partial faces of a FULL cylinder
    // surface (`angle_limits == None`) — the boolean trimmed them — so the
    // extent must come from the face's loop. The overlap must count once.
    //
    // (The STACKED variant — ledge standing exactly on z = 30 — has another
    // cause: the coplanar-contact imprint polygonizes the ledge's arc outline
    // into the base's top face, so the hole's chord edges never meet the
    // ledge walls' circle edges. Reported separately; not this defect.)
    let mut m = BRepModel::new();
    let base = d_plate(&mut m, 100.0, 54.0, 30.0, 0.0);
    let ledge = d_plate(&mut m, 94.0, 42.0, 7.0, 28.0);
    let out = boolean_operation(
        &mut m,
        base,
        ledge,
        BooleanOp::Union,
        BooleanOptions::default(),
    )
    .expect("union");
    let expected = d_area(100.0, 54.0) * 30.0 + d_area(94.0, 42.0) * 5.0;
    assert_sound_with_volume(&mut m, out, expected, "overlapped D-plates");
}
