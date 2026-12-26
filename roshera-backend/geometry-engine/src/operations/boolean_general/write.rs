//! Writing the sewn bodies into the model as one `Solid`, laid out by the
//! peer-body contract: the first body in `outer_shell`, every other body in
//! `peer_shells`, the voids alone in `inner_shells`. Every vertex and edge
//! copy is a new entity (vertices are added unchecked, never found by
//! position, so two bodies' copies of a contact stay apart).
//!
//! - An edge is written in the closed form of its curve: a `Line` between
//!   its vertices, a `Circle` starting at its first vertex over the part of
//!   its period the edge runs (the whole of it where both ends are one
//!   vertex), or an `Ellipse` over the angles the edge runs.
//! - A planar face is a new plane whose normal is the face's outward
//!   normal. A curved face takes a copy of its operand face's surface (a
//!   rolled, ruled or turned one the cylinder, cone, sphere or torus it is), its
//!   orientation the operand face's, reversed where the face was turned
//!   inside out; its recorded interior point says which side of its loops
//!   it is (`cap_apex_hint`), which a sphere's loops alone cannot. A face
//!   with no loop is a whole closed surface, written as the kernel writes a
//!   whole sphere: one empty outer loop over the surface's own domain.
//! - Every loop keeps the material on its left about its SURFACE's normal, as
//!   every operation of the kernel stores it: seen from outside, a face that
//!   looks against its surface has it on the right.
//!
//! After the solid is built, the operation's bookkeeping follows
//! `boolean_operation` step for step, so that phase P4's switch of the
//! dispatch is one line: provenance, the persistent id and name of operand
//! A, the operands retired, their GD&T handed on, orphan topology pruned,
//! and the operation recorded.

// Reason: vertex, edge and face ids are indexed by copy positions bounded
// by the sewn plan's own lengths, built together in `sew`.
#![allow(clippy::indexing_slicing)]

use std::f64::consts::TAU;

use super::piece::PieceCurve;
use super::planar::Part;
use super::sew::{FaceSurface, Sewn};
use crate::math::Point3;
use crate::operations::result_names::{boolean_face_ids, Offspring};
use crate::operations::revolve::pole_to_pole;
use crate::operations::{BooleanOp, OperationError, OperationResult};
use crate::primitives::curve::{Circle, Curve, Ellipse, Line, ParameterRange};
use crate::primitives::edge::{Edge, EdgeOrientation};
use crate::primitives::face::{Face, FaceId, FaceOrientation};
use crate::primitives::r#loop::{Loop, LoopType};
use crate::primitives::shell::{Shell, ShellType};
use crate::primitives::solid::{Solid, SolidId};
use crate::primitives::surface::{Plane, Sphere, Surface};
use crate::primitives::topology_builder::BRepModel;

fn bad(what: &str) -> OperationError {
    OperationError::InvalidBRep(format!("general boolean: {what}"))
}

/// The curve of an edge from `pa` to `pb` (one vertex where `closed`), and the
/// parameter range it runs over from the one to the other.
pub(crate) fn edge_curve(
    curve: &PieceCurve,
    [pa, pb]: [Point3; 2],
    closed: bool,
) -> OperationResult<(Box<dyn Curve>, f64, f64)> {
    match *curve {
        PieceCurve::Line => Ok((Box::new(Line::new(pa, pb)), 0.0, 1.0)),
        PieceCurve::Circle {
            centre,
            normal,
            radius,
        } => {
            let circle = Circle::new_starting_at(centre, normal, radius, pa)
                .map_err(|_| bad("an edge's circle is degenerate"))?;
            // The part of the turn from the first vertex to the last,
            // counter-clockwise about the normal; a whole turn where they
            // are one vertex.
            let frac = if closed {
                1.0
            } else {
                let x = pa - centre;
                let y = normal.cross(&x);
                let d = pb - centre;
                let turn = d.dot(&y).atan2(d.dot(&x)).rem_euclid(TAU);
                if !(turn > 0.0) {
                    return Err(bad("an arc's ends are one point"));
                }
                turn / TAU
            };
            Ok((Box::new(circle), 0.0, frac))
        }
        PieceCurve::Ellipse {
            centre,
            major_axis,
            minor_axis,
            major,
            minor,
            t0,
            t1,
        } => {
            let mut ellipse = Ellipse::new(centre, major_axis, minor_axis, major, minor)
                .map_err(|_| bad("an edge's ellipse is degenerate"))?;
            ellipse.range = ParameterRange::new(t0, t1);
            Ok((Box::new(ellipse), t0, t1))
        }
        PieceCurve::Conic { ref curve, t0, t1 } => {
            // The conic over the edge's own range.
            let mut part = (**curve).clone();
            part.range = ParameterRange::new(t0, t1);
            Ok((Box::new(part), t0, t1))
        }
        PieceCurve::Kept { ref curve, t0, t1 } => Ok((curve.clone_box(), t0, t1)),
        PieceCurve::Solved { ref branch, t0, t1 } => {
            let part = branch
                .edge_part((t0, t1))
                .ok_or_else(|| bad("a solved edge is read backwards"))?;
            Ok((Box::new(part), t0, t1))
        }
        PieceCurve::Swept { ref branch, t0, t1 } => {
            // The branch over the edge's own range, so the curve's range is
            // the edge's (read through its period past a loop's end).
            let part = branch
                .edge_part((t0, t1))
                .ok_or_else(|| bad("a swept edge is read backwards"))?;
            Ok((Box::new(part), t0, t1))
        }
    }
}

/// The sewn bodies as one new solid, and its faces in `sewn`'s order.
pub(crate) fn write_solid(
    model: &mut BRepModel,
    sewn: &Sewn,
) -> OperationResult<(SolidId, Vec<FaceId>)> {
    let vertices: Vec<u32> = sewn
        .points
        .iter()
        .map(|p: &Point3| model.vertices.add_unchecked(p.x, p.y, p.z))
        .collect();
    let mut edges = Vec::with_capacity(sewn.edges.len());
    for e in &sewn.edges {
        let (Some(&va), Some(&vb)) = (vertices.get(e.a), vertices.get(e.b)) else {
            return Err(bad("an edge copy has no vertex copy"));
        };
        let ends = [sewn.points[e.a], sewn.points[e.b]];
        let (curve, t0, t1) = edge_curve(&e.curve, ends, e.a == e.b)?;
        let curve = model.curves.add(curve);
        let mut edge = Edge::new(
            0,
            va,
            vb,
            curve,
            EdgeOrientation::Forward,
            ParameterRange::new(t0, t1),
        );
        if e.tol > edge.tolerance {
            edge.set_tolerance(e.tol);
        }
        edges.push(model.edges.add(edge));
    }
    let mut faces = Vec::with_capacity(sewn.faces.len());
    for f in &sewn.faces {
        let (surface, orientation, whole) = match f.surface {
            FaceSurface::Plane { origin, normal } => {
                let plane = Plane::from_point_normal(origin, normal)
                    .map_err(|_| bad("a face's plane is degenerate"))?;
                (
                    model.surfaces.add(Box::new(plane)),
                    FaceOrientation::Forward,
                    None,
                )
            }
            FaceSurface::Copy { from, flipped } => {
                let face = model
                    .faces
                    .get(from)
                    .ok_or_else(|| bad("an operand face is gone"))?;
                let kernel = model
                    .surfaces
                    .get(face.surface_id)
                    .ok_or_else(|| bad("an operand face's surface is gone"))?;
                let whole = kernel
                    .as_any()
                    .downcast_ref::<Sphere>()
                    .map(|s| s.parameter_bounds());
                let (copy, turned) = super::recognise::written(kernel)
                    .unwrap_or_else(|| (kernel.clone_box(), false));
                let orientation = if face.orientation.is_forward() == (flipped == turned) {
                    FaceOrientation::Forward
                } else {
                    FaceOrientation::Backward
                };
                (model.surfaces.add(copy), orientation, whole)
            }
            FaceSurface::Whole { from, flipped, .. } => {
                let face = model
                    .faces
                    .get(from)
                    .ok_or_else(|| bad("an operand face is gone"))?;
                let copy = model
                    .surfaces
                    .get(face.surface_id)
                    .ok_or_else(|| bad("an operand face's surface is gone"))?
                    .clone_box();
                let orientation = if face.orientation.is_forward() != flipped {
                    FaceOrientation::Forward
                } else {
                    FaceOrientation::Backward
                };
                (model.surfaces.add(copy), orientation, None)
            }
        };
        let mut loop_ids = Vec::with_capacity(f.loops.len().max(1));
        for (li, l) in f.loops.iter().enumerate() {
            let kind = if li == 0 {
                LoopType::Outer
            } else {
                LoopType::Inner
            };
            let mut lp = Loop::new(0, kind);
            let mut walk = Vec::with_capacity(l.len());
            for &(c, forward) in l {
                let e = *edges
                    .get(c)
                    .ok_or_else(|| bad("a loop names no edge copy"))?;
                walk.push((e, forward));
            }
            if !orientation.is_forward() {
                walk.reverse();
                for (_, forward) in &mut walk {
                    *forward = !*forward;
                }
            }
            for (e, forward) in walk {
                lp.add_edge(e, forward);
            }
            loop_ids.push(model.loops.add(lp));
        }
        if loop_ids.is_empty() {
            // A whole closed surface: one empty outer loop, as the kernel
            // writes a whole sphere, or the profile up and back, as revolve
            // writes a whole wall from the axis to the axis.
            let around = match whole {
                Some(_) => Some(model.loops.add(Loop::new(0, LoopType::Outer))),
                None => pole_to_pole::cut_open(model, surface),
            };
            loop_ids
                .push(around.ok_or_else(|| bad("a face has no loop and is not a whole surface"))?);
        }
        let Some((&outer, inner)) = loop_ids.split_first() else {
            return Err(bad("a face has no loop"));
        };
        let id = model.faces.add(Face::new(0, surface, outer, orientation));
        if let Some(face) = model.faces.get_mut(id) {
            for &l in inner {
                face.add_inner_loop(l);
            }
            if f.loops.is_empty() {
                if let Some(((u0, u1), (v0, v1))) = whole {
                    face.set_uv_bounds(u0, u1, v0, v1);
                }
            }
        }
        if let Some(p) = f.inside {
            model.cap_apex_hint.insert(id, p);
        }
        // A face taken whole, and not cut, keeps its own recorded point, and the domain it
        // was measured to have.
        if let FaceSurface::Whole {
            from, cut: false, ..
        } = f.surface
        {
            let hint = model.cap_apex_hint.get(&from).map(|h| *h.value());
            if let Some(p) = hint {
                model.cap_apex_hint.insert(id, p);
            }
        }
        let kept = match f.surface {
            FaceSurface::Whole {
                from, cut: false, ..
            } => model.faces.get(from).and_then(|g| g.measured_uv_bounds()),
            _ => None,
        };
        match (kept, model.faces.get_mut(id)) {
            (Some([u0, u1, v0, v1]), Some(face)) => face.set_uv_bounds(u0, u1, v0, v1),
            _ => {
                crate::tessellation::surface::measure_and_set_face_uv_bounds(model, id);
            }
        }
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
    Ok((model.solids.add(solid), faces))
}

/// Gives the result's faces and edges their persistent ids, before the
/// operands retire. A face merged from several operand faces takes the id its
/// largest part would have had, as `merge_coplanar` keeps its largest face's.
pub(crate) fn name(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    faces: &[FaceId],
    parts: &[Vec<Part>],
) {
    let offspring: Vec<Offspring> = parts
        .iter()
        .flatten()
        .map(|p| Offspring {
            parent: p.from.1,
            from: if p.from.0 == 0 { a } else { b },
            cut: p.cut,
            centre: [p.centre.x, p.centre.y, p.centre.z],
        })
        .collect();
    let mut ids = boolean_face_ids(model, &offspring, op, b).into_iter();
    for (&face, parts) in faces.iter().zip(parts) {
        let kept = parts
            .iter()
            .zip(ids.by_ref())
            .max_by(|(p, _), (q, _)| p.area.total_cmp(&q.area));
        if let Some((_, id)) = kept {
            model.set_face_pid(face, id);
        }
    }
    model.assign_canonical_edge_pids(faces);
}

/// Says in an operation's `parameters` which overlaps were taken as contacts:
/// how deep, where.
pub(crate) fn say_taken(parameters: &mut serde_json::Value, taken: &[(f64, Point3)]) {
    if !taken.is_empty() {
        parameters["taken_as_contact"] = taken
            .iter()
            .map(|(overlap, at)| {
                serde_json::json!({ "overlap_mm": overlap, "at": [at.x, at.y, at.z] })
            })
            .collect();
    }
}

/// `boolean_operation`'s bookkeeping after the result is built, in its
/// order. `taken` lists the overlaps the pipeline took as contacts (how deep,
/// where): the recorded operation says so. A step of a call that records itself
/// whole is not `recorded`.
pub(crate) fn finish(
    model: &mut BRepModel,
    a: SolidId,
    b: SolidId,
    op: BooleanOp,
    result: SolidId,
    taken: &[(f64, Point3)],
    recorded: bool,
) -> OperationResult<()> {
    model.set_solid_provenance(
        result,
        crate::primitives::provenance::OperationKind::Boolean,
        vec![a, b],
    );
    if let Some(solid) = model.solids.get_mut(result) {
        solid.attributes.role = crate::primitives::solid::SolidRole::Derived;
    }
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
    if !recorded {
        return Ok(());
    }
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
    let mut parameters = serde_json::json!({
        "solid_a": a,
        "solid_b": b,
        "operation": format!("{:?}", op),
    });
    say_taken(&mut parameters, taken);
    model.record_operation(
        crate::operations::recorder::RecordedOperation::new(op_kind)
            .with_parameters(parameters)
            .with_input_solids([a as u64, b as u64])
            .with_output_solids([result as u64])
            .with_deleted_solids(deleted)
            .with_deleted_refs(pruned_refs),
    );
    Ok(())
}
