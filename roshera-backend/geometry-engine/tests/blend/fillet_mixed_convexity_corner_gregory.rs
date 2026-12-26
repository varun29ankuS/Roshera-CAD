// Reason: integration-test crate -- panicking (unwrap/expect/assert) is the
// test framework's failure mechanism; the workspace production deny stands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Roadmap #5 — mixed-CONVEXITY (Gregory) corner characterization.
//!
//! Where three degree-3 corners of a single convexity are handled today
//! (`apply_apex_sphere_corner`: convex apex sphere + concave re-entrant apex,
//! Task #82), and mixed-KIND (fillet+chamfer, same convexity) corners have a
//! single-patch cap with a typed `G1NotAchievable` refusal
//! (`mixed_kind_corner_cap`), the remaining open case is the mixed-CONVEXITY
//! corner: a vertex where a CONVEX blend edge and a CONCAVE blend edge meet.
//! No single sphere/plane is tangent to both a convex and a concave edge, so
//! neither apex synthesizer applies; this is the N-sided Gregory / GB-patch
//! case (Charrot-Gregory 1984; Vaitkus-Várady-Salvi GB-patches, CAGD 2018).
//!
//! CONTRACT (what "cannot lie" requires here): never a panic and never a
//! silently-wrong (non-watertight / self-intersecting) solid. Until December
//! 2026 the kernel refused this corner; it is now made by `mixed_corner` -- the
//! concave edge filled first, the two convex rounds run over it in a torus --
//! and this suite pins that the result is right end-to-end through
//! `fillet_edges` on real machined topology.

use geometry_engine::math::Vector3;
use geometry_engine::operations::boolean::{boolean_operation, BooleanOp, BooleanOptions};
use geometry_engine::operations::fillet::{fillet_edges, FilletOptions, FilletType};
use geometry_engine::operations::transform::{translate, TransformOptions};
use geometry_engine::primitives::edge::EdgeId;
use geometry_engine::primitives::solid::SolidId;
use geometry_engine::primitives::surface::SurfaceType;
use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};
use geometry_engine::primitives::vertex::VertexId;

/// A 40³ box with a 20³ notch removed from the (+,+,+) octant. The notch's
/// three outer corners at (20,0,0)/(0,20,0)/(0,0,20) are MIXED-convexity
/// vertices: the concave notch-wall edge meets the convex outer-box edges.
fn notched_box(m: &mut BRepModel) -> SolidId {
    let base = match TopologyBuilder::new(m)
        .create_box_3d(40.0, 40.0, 40.0)
        .expect("base")
    {
        GeometryId::Solid(s) => s,
        o => panic!("expected Solid geometry for base box, got {o:?}"),
    };
    let tool = match TopologyBuilder::new(m)
        .create_box_3d(20.0, 20.0, 20.0)
        .expect("tool")
    {
        GeometryId::Solid(s) => s,
        o => panic!("expected Solid geometry for tool box, got {o:?}"),
    };
    translate(m, vec![tool], Vector3::X, 10.0, TransformOptions::default()).expect("tx");
    translate(m, vec![tool], Vector3::Y, 10.0, TransformOptions::default()).expect("ty");
    translate(m, vec![tool], Vector3::Z, 10.0, TransformOptions::default()).expect("tz");
    boolean_operation(
        m,
        base,
        tool,
        BooleanOp::Difference,
        BooleanOptions::default(),
    )
    .expect("notch")
}

fn all_edges(model: &BRepModel, solid: SolidId) -> Vec<EdgeId> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let Some(s) = model.solids.get(solid) else {
        return out;
    };
    let mut shells = vec![s.outer_shell];
    shells.extend_from_slice(&s.inner_shells);
    for sh in shells {
        let Some(shell) = model.shells.get(sh) else {
            continue;
        };
        for &fid in &shell.faces {
            let Some(face) = model.faces.get(fid) else {
                continue;
            };
            for lid in face.all_loops() {
                if let Some(lp) = model.loops.get(lid) {
                    for &e in &lp.edges {
                        if seen.insert(e) {
                            out.push(e);
                        }
                    }
                }
            }
        }
    }
    out
}

fn vertex_at(model: &BRepModel, x: f64, y: f64, z: f64) -> VertexId {
    model
        .vertices
        .iter()
        .find(|(_, v)| {
            (v.position[0] - x).abs() < 1e-6
                && (v.position[1] - y).abs() < 1e-6
                && (v.position[2] - z).abs() < 1e-6
        })
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("vertex at ({x},{y},{z}) not found"))
}

fn edges_at_vertex(model: &BRepModel, solid: SolidId, vid: VertexId) -> Vec<EdgeId> {
    let mut out: Vec<EdgeId> = all_edges(model, solid)
        .into_iter()
        .filter(|&e| {
            model
                .edges
                .get(e)
                .map(|ed| ed.start_vertex == vid || ed.end_vertex == vid)
                .unwrap_or(false)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn fillet_opts(r: f64) -> FilletOptions {
    FilletOptions {
        fillet_type: FilletType::Constant(r),
        radius: r,
        ..Default::default()
    }
}

/// Filleting every edge at a mixed-convexity corner makes a sound solid with one
/// torus at the corner, and the volume Pappus gives.
#[test]
fn mixed_convexity_corner_is_built_and_right() {
    use std::f64::consts::PI;
    let mut model = BRepModel::new();
    let solid = notched_box(&mut model);
    let before = model.calculate_solid_volume(solid).expect("volume");

    // The (20,0,0) notch corner: a concave notch-wall edge meets the convex
    // outer-box edges — a mixed-convexity vertex.
    let corner = vertex_at(&model, 20.0, 0.0, 0.0);
    let corner_edges = edges_at_vertex(&model, solid, corner);
    assert_eq!(corner_edges.len(), 3);

    let faces =
        fillet_edges(&mut model, solid, corner_edges, fillet_opts(3.0)).expect("the corner");
    let tori = faces
        .iter()
        .filter(|&&f| {
            let id = model.faces.get(f).expect("face").surface_id;
            model.surfaces.get(id).expect("surface").surface_type() == SurfaceType::Torus
        })
        .count();
    assert_eq!(tori, 1, "one torus at the corner");
    let cert = model.certify_solid(solid);
    assert!(cert.is_sound(), "{:?}", cert.errors);

    // The sliver a radius-3 round takes off, and how far its centroid lies from
    // the wall: off both convex edges, 20 long, round a quarter turn of radius
    // 3 between them; the same sliver is added along the 20 mm concave edge.
    let sliver = (1.0 - PI / 4.0) * 9.0;
    let deep = 3.0 - 3.0 / (6.0 * (1.0 - PI / 4.0));
    let want = sliver * 20.0 - sliver * (2.0 * (20.0 - 3.0) + PI / 2.0 * (3.0 + deep));
    let got = model.calculate_solid_volume(solid).expect("volume") - before;
    assert!(
        (got - want).abs() < 1e-6,
        "volume change {got}, by hand {want}"
    );
}
