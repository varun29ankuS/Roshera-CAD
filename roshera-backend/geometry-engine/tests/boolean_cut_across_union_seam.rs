// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A cut across the seam of a union meshes with its hole (NIST CTC 01,
//! defect b).
//!
//! Two 100 × 100 × 50 boxes side by side, united, then a 100 × 40 cut through
//! them centred on the old seam (x 50..150). The B-Rep was valid, but each cap
//! face meshed as if it had no hole: the merged cap keeps a 2-valent vertex in
//! the middle of each long side (the seam), the hole is centred on exactly the
//! line through them, and the planar triangulator (`cdt`) misreads that
//! symmetric contour in every frame it tries. The mesher then kept the
//! triangulation that did not tile the face: 8 non-manifold edges, volume
//! 866,667 for 800,000. A cut a little off the seam (x 50..140) was fine.

use geometry_engine::harness::watertight::manifold_report;
use geometry_engine::math::{Matrix4, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

fn boxed(m: &mut BRepModel, w: f64, d: f64, h: f64, at: [f64; 3]) -> SolidId {
    let s = match TopologyBuilder::new(m).create_box_3d(w, d, h).expect("box") {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let solid = m.solids.get(s).expect("solid");
    for &f in &m.shells.get(solid.outer_shell).expect("shell").faces {
        for &e in &m
            .loops
            .get(m.faces.get(f).expect("face").outer_loop)
            .expect("loop")
            .edges
        {
            let ed = m.edges.get(e).expect("edge");
            for v in [ed.start_vertex, ed.end_vertex] {
                let p = m.vertices.get(v).expect("vertex").position;
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
        }
    }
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

fn cut_across_seam(x0: f64, x1: f64) -> (BRepModel, SolidId) {
    let mut m = BRepModel::new();
    let a = boxed(&mut m, 100.0, 100.0, 50.0, [50.0, 50.0, 25.0]);
    let b = boxed(&mut m, 100.0, 100.0, 50.0, [150.0, 50.0, 25.0]);
    let joined = boolean_operation(&mut m, a, b, BooleanOp::Union, BooleanOptions::default())
        .expect("union");
    let cutter = boxed(&mut m, x1 - x0, 40.0, 52.0, [(x0 + x1) / 2.0, 50.0, 25.0]);
    let out = boolean_operation(
        &mut m,
        joined,
        cutter,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("difference");
    (m, out)
}

fn assert_closed_and_exact(m: &mut BRepModel, s: SolidId, expected: f64, what: &str) {
    let rep = manifold_report(m, s, 0.1, 1e-6).expect("mesh");
    let nonmanifold: usize = rep
        .component_tallies
        .iter()
        .map(|c| c.nonmanifold_edges)
        .sum();
    let open: usize = rep.component_tallies.iter().map(|c| c.boundary_edges).sum();
    assert_eq!(
        (open, nonmanifold),
        (0, 0),
        "{what}: the mesh is closed and manifold"
    );
    let cert = m.certify_solid(s);
    assert!(cert.is_sound(), "{what}: sound: {:?}", cert.errors);
    let v = m.calculate_solid_volume(s).expect("volume");
    assert!(
        (v - expected).abs() < 1e-6 * expected,
        "{what}: volume {v} vs {expected}"
    );
}

#[test]
fn a_cut_centred_on_the_union_seam_meshes_with_its_hole() {
    let (mut m, s) = cut_across_seam(50.0, 150.0);
    assert_closed_and_exact(&mut m, s, 1_000_000.0 - 100.0 * 40.0 * 50.0, "cut 50..150");
}

#[test]
fn a_cut_off_the_seam_still_meshes_with_its_hole() {
    let (mut m, s) = cut_across_seam(50.0, 140.0);
    assert_closed_and_exact(&mut m, s, 1_000_000.0 - 90.0 * 40.0 * 50.0, "cut 50..140");
}
