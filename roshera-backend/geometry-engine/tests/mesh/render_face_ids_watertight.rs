// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A `FaceIds` raster never shows a face that is hidden from the eye.
//!
//! The rasterizer decided coverage with normalized barycentric weights, the
//! third by subtraction (`w2 = 1 − w0 − w1`). A pixel centre on an edge two
//! triangles share could round negative for BOTH, and the pixel kept whatever
//! lay behind: on a part with an internal void, void faces "showed" through
//! the cracks of the outer faces, and every consumer of the FaceIds raster
//! (visibility, view choice, dimension placement) read a hidden face as seen.

use std::collections::HashSet;

use geometry_engine::math::{Matrix4, Vector3};
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::transform::{transform_solid, TransformOptions};
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::render::{render_solid_dir, CanonicalView, RenderMode, RenderOptions};
use geometry_engine::tessellation::TessellationParams;

fn cube(m: &mut BRepModel, size: f64) -> SolidId {
    let s = match TopologyBuilder::new(m)
        .create_box_3d(size, size, size)
        .expect("box")
    {
        GeometryId::Solid(s) => s,
        other => panic!("box built {other:?}"),
    };
    // Centre it on the origin, whatever the primitive's anchor.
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
    let c = [0, 1, 2].map(|i| -(lo[i] + hi[i]) / 2.0);
    transform_solid(
        m,
        s,
        Matrix4::from_translation(&Vector3::new(c[0], c[1], c[2])),
        TransformOptions::default(),
    )
    .expect("centre");
    s
}

#[test]
fn no_void_face_is_visible_from_outside_a_cube() {
    let mut m = BRepModel::new();
    let outer = cube(&mut m, 40.0);
    let inner = cube(&mut m, 20.0);
    let part = boolean_operation(
        &mut m,
        outer,
        inner,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("a cube with an internal void");
    let solid = m.solids.get(part).expect("solid");
    assert!(!solid.inner_shells.is_empty(), "the void is an inner shell");
    let void_faces: HashSet<u32> = solid
        .inner_shells
        .iter()
        .flat_map(|&sh| m.shells.get(sh).expect("shell").faces.clone())
        .collect();

    let mut leaked: Vec<(String, u32, usize)> = Vec::new();
    // Views that put shared triangle edges (the cube faces' diagonals and
    // their boundaries) across many pixel centres.
    let dirs = [
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0],
        [1.0, 1.0, 0.0],
        [1.0, 0.5, 0.25],
    ];
    for (k, d) in dirs.iter().enumerate() {
        for res in (40usize..=300).step_by(5) {
            let dir = Vector3::new(d[0], d[1], d[2]).normalize().expect("dir");
            let up = if d[2].abs() > 0.9 {
                Vector3::new(0.0, 1.0, 0.0)
            } else {
                Vector3::new(0.0, 0.0, 1.0)
            };
            let frame = render_solid_dir(
                &m,
                part,
                dir,
                up,
                &RenderOptions {
                    width: res,
                    height: res,
                    view: CanonicalView::Isometric,
                    mode: RenderMode::FaceIds,
                    tessellation: TessellationParams::default(),
                },
            )
            .expect("render");
            for &(fid, color) in &frame.face_legend {
                if !void_faces.contains(&fid) {
                    continue;
                }
                let shown = frame
                    .pixels
                    .chunks_exact(3)
                    .filter(|p| p[0] == color[0] && p[1] == color[1] && p[2] == color[2])
                    .count();
                if shown > 0 {
                    leaked.push((format!("dir {k} at {res}px"), fid, shown));
                }
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "void faces leak through the outer faces: {leaked:?}"
    );
}
