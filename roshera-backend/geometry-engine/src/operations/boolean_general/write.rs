//! Writing the sewn bodies into the model as one `Solid`, laid out by the
//! peer-body contract: the first body in `outer_shell`, every other body in
//! `peer_shells`, the voids alone in `inner_shells`. Every vertex and edge
//! copy is a new entity (vertices are added unchecked, never found by
//! position, so two bodies' copies of a contact stay apart); every face is
//! a new plane whose normal is the face's outward normal, with its loops
//! keeping the material on their left.
//!
//! After the solid is built, the operation's bookkeeping follows
//! `boolean_operation` step for step, so that phase P4's switch of the
//! dispatch is one line: provenance, the persistent id and name of operand
//! A, the operands retired, their GD&T handed on, orphan topology pruned,
//! and the operation recorded.

// Reason: vertex, edge and face ids are indexed by copy positions bounded
// by the sewn plan's own lengths, built together in `sew`.
#![allow(clippy::indexing_slicing)]

use super::sew::Sewn;
use crate::math::Point3;
use crate::operations::{BooleanOp, OperationError, OperationResult};
use crate::primitives::curve::{Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::shell::{Shell, ShellType};
use crate::primitives::solid::{Solid, SolidId};
use crate::primitives::surface::Plane;
use crate::primitives::topology_builder::BRepModel;

fn bad(what: &str) -> OperationError {
    OperationError::InvalidBRep(format!("general boolean: {what}"))
}

/// The sewn bodies as one new solid.
pub(crate) fn write_solid(model: &mut BRepModel, sewn: &Sewn) -> OperationResult<SolidId> {
    let vertices: Vec<u32> = sewn
        .points
        .iter()
        .map(|p: &Point3| model.vertices.add_unchecked(p.x, p.y, p.z))
        .collect();
    let mut edges = Vec::with_capacity(sewn.edges.len());
    for &(a, b) in &sewn.edges {
        let (Some(&va), Some(&vb)) = (vertices.get(a), vertices.get(b)) else {
            return Err(bad("an edge copy has no vertex copy"));
        };
        let curve = model
            .curves
            .add(Box::new(Line::new(sewn.points[a], sewn.points[b])));
        edges.push(model.edges.add(Edge::new(
            0,
            va,
            vb,
            curve,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        )));
    }
    let mut faces = Vec::with_capacity(sewn.faces.len());
    for f in &sewn.faces {
        let plane = Plane::from_point_normal(f.origin, f.normal)
            .map_err(|_| bad("a face's plane is degenerate"))?;
        let surface = model.surfaces.add(Box::new(plane));
        let mut loop_ids = Vec::with_capacity(f.loops.len());
        for (li, l) in f.loops.iter().enumerate() {
            let kind = if li == 0 {
                LoopType::Outer
            } else {
                LoopType::Inner
            };
            let mut lp = Loop::new(0, kind);
            for &(c, forward) in l {
                let e = *edges
                    .get(c)
                    .ok_or_else(|| bad("a loop names no edge copy"))?;
                lp.add_edge(e, forward);
            }
            loop_ids.push(model.loops.add(lp));
        }
        let Some((&outer, inner)) = loop_ids.split_first() else {
            return Err(bad("a face has no loop"));
        };
        let id = model
            .faces
            .add(Face::new(0, surface, outer, FaceOrientation::Forward));
        if let Some(face) = model.faces.get_mut(id) {
            for &l in inner {
                face.add_inner_loop(l);
            }
        }
        crate::tessellation::surface::measure_and_set_face_uv_bounds(model, id);
        faces.push(id);
    }
    let shell_of = |model: &mut BRepModel, members: &[usize]| {
        let mut shell = Shell::new(0, ShellType::Closed);
        for &f in members {
            shell.add_face(faces[f]);
        }
        model.shells.add(shell)
    };
    let mut bodies = Vec::with_capacity(sewn.bodies.len());
    for b in &sewn.bodies {
        bodies.push(shell_of(model, b));
    }
    let mut voids = Vec::with_capacity(sewn.voids.len());
    for v in &sewn.voids {
        voids.push(shell_of(model, v));
    }
    let Some((&outer, peers)) = bodies.split_first() else {
        return Err(OperationError::EmptyResult);
    };
    let mut solid = Solid::new(0, outer);
    solid.peer_shells = peers.to_vec();
    solid.inner_shells = voids;
    Ok(model.solids.add(solid))
}

/// `boolean_operation`'s bookkeeping after the result is built, in its
/// order.
pub(crate) fn finish(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    result: SolidId,
) -> OperationResult<()> {
    model.set_solid_provenance(
        result,
        crate::primitives::provenance::OperationKind::Boolean,
        vec![a, b],
    );
    if let Some(pid) = model.solid_pid(a) {
        model.solid_pids.remove(&a);
        model.set_solid_pid(result, pid);
    }
    let name = model
        .solids
        .get(a)
        .and_then(|s| s.name.clone())
        .or_else(|| model.solids.get(b).and_then(|s| s.name.clone()));
    if let (Some(name), Some(r)) = (name, model.solids.get_mut(result)) {
        if r.name.is_none() {
            r.name = Some(name);
        }
    }
    let op_kind = match op {
        BooleanOp::Union => "boolean_union",
        BooleanOp::Intersection => "boolean_intersection",
        BooleanOp::Difference => "boolean_difference",
    };
    let mut deleted: Vec<u64> = Vec::with_capacity(2);
    for s in [a, b] {
        if s != result && !deleted.contains(&(s as u64)) {
            deleted.push(s as u64);
            model.solids.remove(s);
        }
    }
    model.hand_on_gdt(&[a, b], result);
    let pruned = crate::operations::delete::prune_boolean_orphan_topology(model)?;
    use crate::operations::delete::EntityType as PrunedKind;
    use crate::operations::recorder::{
        entity_ref, ENTITY_EDGE, ENTITY_FACE, ENTITY_LOOP, ENTITY_VERTEX,
    };
    let pruned_refs: Vec<String> = pruned
        .into_iter()
        .filter_map(|(kind, id)| match kind {
            PrunedKind::Face => Some(entity_ref(ENTITY_FACE, id as u64)),
            PrunedKind::Loop => Some(entity_ref(ENTITY_LOOP, id as u64)),
            PrunedKind::Edge => Some(entity_ref(ENTITY_EDGE, id as u64)),
            PrunedKind::Vertex => Some(entity_ref(ENTITY_VERTEX, id as u64)),
            PrunedKind::Shell | PrunedKind::Solid => None,
        })
        .collect();
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new(op_kind)
            .with_parameters(serde_json::json!({
                "solid_a": a,
                "solid_b": b,
                "operation": format!("{:?}", op),
            }))
            .with_input_solids([a as u64, b as u64])
            .with_output_solids([result as u64])
            .with_deleted_solids(deleted)
            .with_deleted_refs(pruned_refs),
    );
    Ok(())
}
