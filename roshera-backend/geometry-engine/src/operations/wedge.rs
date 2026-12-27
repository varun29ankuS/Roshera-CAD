//! What a blend of a straight raised edge takes away, against what is hidden
//! there: a void inside the solid, or a tunnel that comes out at an end.
//!
//! The piece taken away is a prism on the triangle between the edge and the two
//! lines where the blend starts, less the ball's segment for a round. Its ends
//! are looked at exactly ([`hole_under`]); a void is looked at through its mesh,
//! with the mesh's chord as the margin.

use super::fillet_clearance::{hole_under, into_face};
use crate::math::Vector3;
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::shell::ShellId;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use crate::tessellation::{edge_cache::EdgeSampleCache, tessellate_shell};
use crate::tessellation::{TessellationParams, TriangleMesh};

/// The blend of one edge: how far in it starts on each of its two faces.
pub(super) struct Wedge {
    pub edge: EdgeId,
    pub sides: [(FaceId, f64); 2],
    /// The radius of a round.
    pub radius: Option<f64>,
}

fn outward(model: &BRepModel, face: FaceId) -> Option<Vector3> {
    let f = model.faces.get(face)?;
    let plane = model.surfaces.get(f.surface_id)?;
    Some(plane.as_any().downcast_ref::<Plane>()?.normal * f.orientation.sign())
}

/// The voids of `solid` that lie wholly in what the blend takes away, which go
/// with it; or why it cannot be made. `ends_at` says whether the blend stops at a
/// vertex, and does not go on into another.
///
/// Edges that are not straight between flat faces are not looked at.
pub(super) fn hidden_under(
    model: &BRepModel,
    solid: SolidId,
    wedge: &Wedge,
    ends_at: &dyn Fn(VertexId) -> bool,
) -> Result<Vec<ShellId>, String> {
    look(model, solid, wedge, ends_at).unwrap_or_else(|| Ok(Vec::new()))
}

fn look(
    model: &BRepModel,
    solid: SolidId,
    wedge: &Wedge,
    ends_at: &dyn Fn(VertexId) -> bool,
) -> Option<Result<Vec<ShellId>, String>> {
    let edge = model.edges.get(wedge.edge)?;
    let curve = model.curves.get(edge.curve_id)?;
    if edge.is_loop() || !curve.is_linear(model.tolerance) {
        return None;
    }
    let a = edge.evaluate(0.0, &model.curves).ok()?;
    let b = edge.evaluate(1.0, &model.curves).ok()?;
    let along = (b - a).normalize().ok()?;
    let [(f1, c1), (f2, c2)] = wedge.sides;
    let across = [
        into_face(model, f1, wedge.edge, along)?,
        into_face(model, f2, wedge.edge, along)?,
    ];
    let normals = [outward(model, f1)?, outward(model, f2)?];
    if across[1].dot(&normals[0]) >= 0.0 {
        // A hollow edge gains material, in space that is already open.
        return None;
    }
    let starts = [across[0] * c1, across[1] * c2];

    for (vertex, end) in [(edge.start_vertex, a), (edge.end_vertex, b)] {
        if !ends_at(vertex) {
            continue;
        }
        for face in faces_at(model, solid, vertex) {
            if face == f1 || face == f2 {
                continue;
            }
            let Some(n) = outward(model, face) else {
                continue;
            };
            let slope = n.dot(&along);
            if slope.abs() <= model.tolerance.angle() {
                continue;
            }
            let onto = |v: Vector3| end + v - along * (v.dot(&n) / slope);
            let outline = [end, onto(starts[0]), onto(starts[1])];
            if hole_under(model, face, &edges_at(model, face, vertex), &outline) {
                return Some(Err(format!(
                    "the blend of edge {} would cut into a hole in face {face}, at its end",
                    wedge.edge
                )));
            }
        }
    }

    // From the line between the two starts, up to the edge.
    let chord = (starts[1] - starts[0]).cross(&along).normalize().ok()?;
    let up = if chord.dot(&starts[0]) > 0.0 {
        -chord
    } else {
        chord
    };
    let axis = wedge.radius.map(|r| (starts[0] - normals[0] * r, r));
    let s = model.solids.get(solid)?;
    let mut swallowed = Vec::new();
    for &id in &s.inner_shells {
        let shell = model.shells.get(id)?;
        if shell.faces.contains(&f1) {
            continue;
        }
        let params = TessellationParams::coarse();
        let slack = params.chord_tolerance;
        let mut mesh = TriangleMesh::new();
        let cache = EdgeSampleCache::new(&params);
        tessellate_shell(shell, model, &params, &cache, &mut mesh);
        let points: Vec<Vector3> = mesh.vertices.iter().map(|v| v.position - a).collect();
        // The least and the most of a distance over the void.
        let span = |f: &dyn Fn(&Vector3) -> f64| {
            points
                .iter()
                .map(f)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), d| {
                    (lo.min(d), hi.max(d))
                })
        };
        let run = span(&|p| p.dot(&along));
        let under = normals.map(|n| span(&|p| -p.dot(&n)));
        let over = span(&|p| (*p - starts[0]).dot(&up));
        let length = (b - a).magnitude();
        let in_ball = axis.is_some_and(|(centre, r)| {
            let off = span(&|p| (*p - centre).cross(&along).magnitude());
            off.1 <= r - slack
        });
        if points.is_empty()
            || run.1 <= -slack
            || run.0 >= length + slack
            || under.iter().any(|u| u.1 <= -slack)
            || over.1 <= -slack
            || in_ball
        {
            continue;
        }
        let beyond = match axis {
            Some((centre, r)) => {
                let out = (starts[0] + starts[1]).normalize().ok()? * -1.0;
                span(&|p| (*p - centre).dot(&out)).0 >= r + slack
            }
            None => over.0 >= slack,
        };
        let within = run.0 >= slack
            && run.1 <= length - slack
            && under.iter().all(|u| u.0 >= slack)
            && beyond;
        if !within {
            return Some(Err(format!(
                "the blend of edge {} would cut into a void inside the solid",
                wedge.edge
            )));
        }
        swallowed.push(id);
    }
    Some(Ok(swallowed))
}

/// Takes the voids a blend swallowed out of `solid`.
pub(super) fn drop_voids(model: &mut BRepModel, solid: SolidId, voids: &[ShellId]) {
    if let Some(s) = model.solids.get_mut(solid) {
        s.inner_shells.retain(|v| !voids.contains(v));
    }
    for &v in voids {
        let faces = model.shells.remove(v).map(|s| s.faces).unwrap_or_default();
        for f in faces {
            model.faces.remove(f);
        }
    }
}

fn faces_at(model: &BRepModel, solid: SolidId, vertex: VertexId) -> Vec<FaceId> {
    let Some(s) = model.solids.get(solid) else {
        return Vec::new();
    };
    std::iter::once(&s.outer_shell)
        .chain(&s.inner_shells)
        .chain(&s.peer_shells)
        .filter_map(|&id| model.shells.get(id))
        .flat_map(|s| s.faces.iter().copied())
        .filter(|&f| !edges_at(model, f, vertex).is_empty())
        .collect()
}

/// The edges of `face` that end at `vertex`.
fn edges_at(model: &BRepModel, face: FaceId, vertex: VertexId) -> Vec<EdgeId> {
    let Some(f) = model.faces.get(face) else {
        return Vec::new();
    };
    f.all_loops()
        .into_iter()
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .filter(|&e| {
            model
                .edges
                .get(e)
                .is_some_and(|e| e.start_vertex == vertex || e.end_vertex == vertex)
        })
        .collect()
}
