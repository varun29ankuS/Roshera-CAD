//! The residual weld never welds away an operand's own geometry.
//!
//! `weld_imprint_residual_vertices` merges vertices below the widest jump in
//! the cross-vertex distance list, to absorb the fit residual between the
//! ends of independently fitted cut curves. On the blister tray's half-box
//! intersection (2026-12-10) the only short distances were two REAL pieces of
//! the part's own dome rims -- 0.054 and 0.039 long, cut where the section
//! plane crossed each rim next to its seam vertex -- and the pass welded their
//! ends together: the section's cut curves then ended on the rims' seam
//! vertices, 0.054 off the section plane, and the result was refused.

use super::*;
use crate::primitives::curve::{Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopType};

/// Mutation: let the pass weld the two ends of an operand edge's piece again
/// -> the 0.05 piece of the bottom edge is dropped and its ends merged -> RED.
#[test]
fn a_short_piece_of_an_operand_edge_is_never_welded_away() {
    let mut model = BRepModel::new();
    // A freeform surface (the pass acts only where one is present): the flat
    // bilinear patch over [0, 10]².
    let nurbs = crate::math::nurbs::NurbsSurface::new(
        vec![
            vec![Point3::new(0.0, 0.0, 0.0), Point3::new(0.0, 10.0, 0.0)],
            vec![Point3::new(10.0, 0.0, 0.0), Point3::new(10.0, 10.0, 0.0)],
        ],
        vec![vec![1.0, 1.0], vec![1.0, 1.0]],
        vec![0.0, 0.0, 1.0, 1.0],
        vec![0.0, 0.0, 1.0, 1.0],
        1,
        1,
    )
    .expect("flat patch");
    let sid = model
        .surfaces
        .add(Box::new(crate::primitives::surface::GeneralNurbsSurface {
            nurbs,
        }));
    let p = |x: f64, y: f64| Point3::new(x, y, 0.0);
    let v = |m: &mut BRepModel, q: Point3| m.vertices.add_or_find(q.x, q.y, q.z, 1e-9);
    let corners = [p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0), p(0.0, 10.0)];
    let ids: Vec<u32> = corners.iter().map(|&q| v(&mut model, q)).collect();
    // The original face: a square of four line edges.
    let mut originals = Vec::new();
    for k in 0..4 {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        let cid = model.curves.add(Box::new(Line::new(a, b)));
        originals.push((
            cid,
            model.edges.add(Edge::new(
                0,
                ids[k],
                ids[(k + 1) % 4],
                cid,
                EdgeOrientation::Forward,
                ParameterRange::new(0.0, 1.0),
            )),
        ));
    }
    let mut lp = Loop::new(0, LoopType::Outer);
    for &(_, e) in &originals {
        lp.add_edge(e, true);
    }
    let lid = model.loops.add(lp);
    let face = model
        .faces
        .add(Face::new(0, sid, lid, FaceOrientation::Forward));
    // The split fragment: the bottom edge cut 0.05 from its start (a section
    // crossing the operand's edge there) -- two pieces of the SAME carrier.
    let cut = v(&mut model, p(0.05, 0.0));
    let (bottom_curve, _) = originals[0];
    let short = model.edges.add(Edge::new(
        0,
        ids[0],
        cut,
        bottom_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 0.005),
    ));
    let long = model.edges.add(Edge::new(
        0,
        cut,
        ids[1],
        bottom_curve,
        EdgeOrientation::Forward,
        ParameterRange::new(0.005, 1.0),
    ));
    let boundary = vec![
        (short, true),
        (long, true),
        (originals[1].1, true),
        (originals[2].1, true),
        (originals[3].1, true),
    ];
    let mut faces = vec![SplitFace {
        was_split: true,
        original_face: face,
        surface: sid,
        boundary_edges: boundary.clone(),
        classification: FaceClassification::Inside,
        from_solid: 0,
        interior_point: None,
        inner_loops: Vec::new(),
    }];

    weld_imprint_residual_vertices(&mut model, &mut faces, &Tolerance::default());

    assert_eq!(
        faces[0].boundary_edges, boundary,
        "the operand's 0.05 piece is real boundary: kept, its ends not welded"
    );
    let short_edge = model.edges.get(short).expect("short piece");
    assert_eq!(
        (short_edge.start_vertex, short_edge.end_vertex),
        (ids[0], cut),
        "its two ends are still two vertices"
    );
}
