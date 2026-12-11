//! The broad phase: a face of A is intersected with a face of B only when
//! their boxes overlap.

use super::*;

/// A torus PATCH is boxed by the patch, not by its whole torus. The blister
/// tray's fillets are small pieces of tori whose spine circles reach well
/// past the part -- some centred on its outer wall -- so the whole-torus box
/// paired every fillet near a wall with the touching copy's faces across it:
/// 44 of the 71 face pairs of one fused pair of trays, intersecting nothing,
/// 137 s of the union's 140 (4.4 s with patch boxes, 2026-12-10). The patch
/// here is a fillet-like quarter: u and v each over a quarter turn.
///
/// Mutation: box a torus face by its whole surface again -> the box reaches
/// x = -12 -> RED.
#[test]
fn a_torus_patch_is_boxed_by_the_patch_not_its_whole_torus() {
    use crate::primitives::curve::{ParameterRange, Polyline};
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::face::{Face, FaceOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::{Surface as _, Torus};

    let mut model = BRepModel::new();
    let torus = Torus::new(Point3::ORIGIN, Vector3::Z, 10.0, 2.0).expect("torus");
    let sid = model.surfaces.add(Box::new(torus.clone()));
    let q = std::f64::consts::FRAC_PI_2;
    // The patch's corners and its four sides, each sampled ON the torus.
    let corners = [(0.0, 0.0), (q, 0.0), (q, q), (0.0, q)];
    let at = |u: f64, v: f64| torus.point_at(u, v).expect("point");
    let vids: Vec<u32> = corners
        .iter()
        .map(|&(u, v)| {
            let p = at(u, v);
            model.vertices.add_or_find(p.x, p.y, p.z, 1e-9)
        })
        .collect();
    let mut lp = Loop::new(0, LoopType::Outer);
    for k in 0..4 {
        let ((u0, v0), (u1, v1)) = (corners[k], corners[(k + 1) % 4]);
        let pts: Vec<Point3> = (0..=16)
            .map(|i| {
                let s = i as f64 / 16.0;
                at(u0 + (u1 - u0) * s, v0 + (v1 - v0) * s)
            })
            .collect();
        let cid = model
            .curves
            .add(Box::new(Polyline::new(pts).expect("side")));
        let e = model.edges.add(Edge::new(
            0,
            vids[k],
            vids[(k + 1) % 4],
            cid,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        lp.add_edge(e, true);
    }
    let lid = model.loops.add(lp);
    let fid = model
        .faces
        .add(Face::new(0, sid, lid, FaceOrientation::Forward));
    let face = model.faces.get(fid).expect("face").clone();

    let bb = super::super::pairs::torus_face_box(&model, &face, &torus);
    // The box holds every point of the patch, and exceeds the patch's own
    // extent by a sliver at most (the whole torus's box exceeds it by 12).
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for i in 0..=32 {
        for j in 0..=32 {
            let p = at(q * i as f64 / 32.0, q * j as f64 / 32.0);
            assert!(
                p.x >= bb.min.x
                    && p.x <= bb.max.x
                    && p.y >= bb.min.y
                    && p.y <= bb.max.y
                    && p.z >= bb.min.z
                    && p.z <= bb.max.z,
                "the box holds the patch point {p:?}: {bb:?}"
            );
            for (k, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                lo[k] = lo[k].min(c);
                hi[k] = hi[k].max(c);
            }
        }
    }
    let excess = [
        lo[0] - bb.min.x,
        lo[1] - bb.min.y,
        lo[2] - bb.min.z,
        bb.max.x - hi[0],
        bb.max.y - hi[1],
        bb.max.z - hi[2],
    ];
    assert!(
        excess.iter().all(|e| *e < 0.1),
        "the box is the patch's, not the whole torus's: excess {excess:?}, {bb:?}"
    );
}

/// A torus face was given an INFINITE box, so every torus face was
/// intersected with every face of the other operand however far apart they
/// were. Fusing two copies of a blister tray with seven toroidal fillets
/// spent 121 s on 49 torus x torus pairs and another ~46 s on torus x
/// everything else -- where the copies only touched at their flat sides
/// (2026-12-09). A torus's whole-surface box is finite and conservative:
/// a box nowhere near it pairs with none of its faces.
#[test]
fn a_torus_far_from_the_other_solid_is_paired_with_nothing() {
    let mut model = BRepModel::new();
    let torus = expect_solid(
        TopologyBuilder::new(&mut model)
            .create_torus_3d(Point3::new(0.0, 0.0, 0.0), Vector3::Z, 10.0, 2.0)
            .expect("torus"),
    );
    let block = make_box(&mut model, (4.0, 4.0, 4.0));
    crate::operations::transform_solid(
        &mut model,
        block,
        crate::math::Matrix4::from_translation(&Vector3::new(100.0, 0.0, 0.0)),
        crate::operations::TransformOptions::default(),
    )
    .expect("place the block far from the torus");

    super::super::pairs::TESTED_PAIRS.with(|n| n.set(0));
    let result = boolean_operation(
        &mut model,
        torus,
        block,
        BooleanOp::Union,
        BooleanOptions::default(),
    );
    let tested = super::super::pairs::TESTED_PAIRS.with(|n| n.get());
    assert!(result.is_ok(), "disjoint union: {result:?}");
    assert_eq!(
        tested, 0,
        "a block 100 mm from the torus must not be intersected with any torus face"
    );
}
