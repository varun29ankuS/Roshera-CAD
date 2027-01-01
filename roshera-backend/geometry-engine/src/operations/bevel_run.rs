//! Bevels that run on: which face the first distance goes to on every edge of a
//! smooth run, a run that would stop part of the way, and how far in a bevel can
//! start where its edge bends towards it.

use super::diagnostics::BlendFailure;
use super::mixed_corner::joint::{self, Around};
use super::{OperationError, OperationResult};
use crate::math::{Tolerance, Vector3};
use crate::primitives::edge::{Edge, EdgeId};
use crate::primitives::face::FaceId;
use crate::primitives::fillet_surfaces::straight_round;
use crate::primitives::solid::SolidId;
use crate::primitives::surface::{Cone, Plane};
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Where two of `edges`, and no third, run on smoothly into one another.
fn meetings(model: &BRepModel, edges: &[EdgeId]) -> BTreeMap<VertexId, [EdgeId; 2]> {
    let mut met: BTreeMap<VertexId, Vec<EdgeId>> = BTreeMap::new();
    for &id in edges {
        let Some(e) = model.edges.get(id).filter(|e| !e.is_loop()) else {
            continue;
        };
        for v in [e.start_vertex, e.end_vertex] {
            met.entry(v).or_default().push(id);
        }
    }
    met.into_iter()
        .filter_map(|(v, two)| Some((v, <[EdgeId; 2]>::try_from(two).ok()?)))
        .filter(|&(v, two)| joint::in_line(model, v, two))
        .collect()
}

/// Names the face the first distance is measured on for every edge of `run` that
/// runs on smoothly from one of the `asked` ones. The sides a caller named are
/// followed first, then those of the other edges asked for, which are what
/// `first` gives.
pub(super) fn carry_first_faces(
    model: &BRepModel,
    solid: SolidId,
    (asked, run): (&[EdgeId], &[EdgeId]),
    named: &mut HashMap<EdgeId, FaceId>,
    first: &dyn Fn(EdgeId) -> Option<FaceId>,
) {
    let met = meetings(model, run);
    if met.is_empty() {
        return;
    }
    let around = Around::read(model, solid, &|v| met.contains_key(&v));
    let mut next: Vec<EdgeId> = run
        .iter()
        .copied()
        .filter(|e| named.contains_key(e))
        .collect();
    let mut asked = asked.iter().copied();
    loop {
        while let Some(edge) = next.pop() {
            let (Some(&face), Some(e)) = (named.get(&edge), model.edges.get(edge)) else {
                continue;
            };
            for v in [e.start_vertex, e.end_vertex] {
                let Some(&[a, b]) = met.get(&v) else {
                    continue;
                };
                let on = if a == edge { b } else { a };
                if named.contains_key(&on) {
                    continue;
                }
                let sides = joint::sides_of(model, &around, v, [edge, on]);
                let side = sides.and_then(|s| s.into_iter().find(|s| s.faces()[0] == face));
                if let Some(side) = side {
                    named.insert(on, side.faces()[1]);
                    next.push(on);
                }
            }
        }
        let Some(edge) = asked.by_ref().find(|e| !named.contains_key(e)) else {
            return;
        };
        if let Some(face) = first(edge) {
            named.insert(edge, face);
            next.push(edge);
        }
    }
}

/// Refuses a run of smoothly joined `edges` of which only those in `kept` would be
/// bevelled: it would stop part of the way.
pub(super) fn whole_runs(
    model: &BRepModel,
    edges: &[EdgeId],
    kept: &HashSet<EdgeId>,
) -> OperationResult<()> {
    let cut = meetings(model, edges)
        .into_iter()
        .find(|(_, [a, b])| kept.contains(a) != kept.contains(b));
    let Some((vertex, [a, b])) = cut else {
        return Ok(());
    };
    let (made, left) = if kept.contains(&a) { (a, b) } else { (b, a) };
    Err(OperationError::InvalidGeometry(format!(
        "the chamfer on edge {made} runs on smoothly into edge {left} at vertex {vertex}, and that \
         one cannot be made: chamfer edge {made} on its own, or see to edge {left} first"
    )))
}

/// Refuses a bevel that starts `distance` in on `face` from an `edge` that bends
/// towards it tighter than that: its border there would fold over. `into` is the
/// way into the face, along it and square to the edge, at a parameter of the edge.
///
/// Read off on the faces that unroll flat, where a border that far in is the edge
/// moved square to itself.
pub(super) fn check_bend(
    model: &BRepModel,
    (id, edge): (EdgeId, &Edge),
    face: FaceId,
    distance: f64,
    into: &dyn Fn(f64) -> OperationResult<Vector3>,
) -> OperationResult<()> {
    const LOOKS: usize = 32;
    let flat = model
        .faces
        .get(face)
        .and_then(|f| model.surfaces.get(f.surface_id))
        .is_some_and(|s| {
            let any = s.as_any();
            any.is::<Plane>() || any.is::<Cone>() || straight_round(s).is_some()
        });
    let Some(curve) = model.curves.get(edge.curve_id) else {
        return Ok(());
    };
    if !flat || curve.is_linear(Tolerance::default()) {
        return Ok(());
    }
    // How sharply it bends towards the inside of the face.
    let bend = |t: f64| -> OperationResult<f64> {
        let at = curve.evaluate(edge.edge_to_curve_parameter(t))?;
        let (speed, turn) = (at.derivative1.magnitude_squared(), at.derivative2);
        match turn {
            Some(turn) if speed > 0.0 => Ok(turn.dot(&into(t)?) / speed),
            _ => Ok(0.0),
        }
    };
    let (mut at, mut most) = (0.0, f64::NEG_INFINITY);
    for i in 0..=LOOKS {
        let t = i as f64 / LOOKS as f64;
        let b = bend(t)?;
        if b > most {
            (at, most) = (t, b);
        }
    }
    // The sharpest place between two looks, closed in on by thirds.
    let step = 1.0 / LOOKS as f64;
    let (mut low, mut high) = (f64::max(at - step, 0.0), f64::min(at + step, 1.0));
    while high - low > 1e-6 {
        let third = (high - low) / 3.0;
        let (a, b) = (bend(low + third)?, bend(high - third)?);
        if a.max(b) > most {
            (at, most) = if a >= b {
                (low + third, a)
            } else {
                (high - third, b)
            };
        }
        if a >= b {
            high -= third;
        } else {
            low += third;
        }
    }
    if most <= 0.0 || distance < 1.0 / most - model.tolerance.distance() {
        return Ok(());
    }
    Err(OperationError::BlendFailed(Box::new(
        BlendFailure::RadiusExceedsCurvature {
            edge: id,
            station: at,
            r_requested: distance,
            r_max: 1.0 / most,
        },
    )))
}
