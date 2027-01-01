//! Fillets of one call made in turn, and what a fillet leaves in the history.

use super::blend_graph::{BlendRadius, EdgeFilletProfile};
use super::fillet::{
    edge_pid_value, fillet_edges_unguarded, FilletOptions, FilletReport, FilletType,
};
use super::mixed_corner::{uprights, MixedCornerShape, Upright};
use super::recorder::RecordedOperation;
use super::section_round::Section;
use super::strip_round::Bridge;
use super::{OperationError, OperationResult};
use crate::primitives::edge::EdgeId;
use crate::primitives::face::FaceId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::primitives::vertex::VertexId;
use std::collections::HashMap;

/// The recorded event of a fillet call.
pub(super) struct Recorded<'a> {
    pub solid: SolidId,
    pub options: &'a FilletOptions,
    /// The radius applied, and one radius or course of radii per edge where that
    /// does not say them all.
    pub radius: f64,
    pub edge_radii: Option<Vec<serde_json::Value>>,
    /// The edges built, with their persistent ids from before.
    pub edges: &'a [EdgeId],
    pub pids: &'a [serde_json::Value],
    pub report: &'a FilletReport,
}

impl Recorded<'_> {
    pub(super) fn record(self, model: &BRepModel) {
        let options = self.options;
        // The corners left open after this call: a replay's checks have to make
        // the same allowance. Sorted, like the caller's own list, so that one call
        // is always written one way.
        let mut pending: Vec<u64> = model
            .solids
            .get(self.solid)
            .map(|s| {
                s.pending_mixed_kind_corners()
                    .keys()
                    .map(|&v| u64::from(v))
                    .collect()
            })
            .unwrap_or_default();
        pending.sort_unstable();
        let partial = options.partial_corner_vertices.iter();
        let mut partial: Vec<u64> = partial.map(|&v| u64::from(v)).collect();
        partial.sort_unstable();
        model.record_operation(
            RecordedOperation::new("fillet_edges")
                .with_parameters(serde_json::json!({
                    "solid_id": self.solid,
                    "fillet_type": format!("{:?}", options.fillet_type),
                    "radius": self.radius,
                    "propagation": format!("{:?}", options.propagation),
                    "graceful_corner_skip": options.graceful_corner_skip,
                    "mixed_corner": options.mixed_corner.name(),
                    "section": options.section.name(),
                    "rho": options.section.rho(),
                    "center_radius": options.section.center_radius(),
                    "reach": options.reach,
                    "setback": options.setback,
                    "ride_rims": options.ride_rims,
                    "holds_freeform": options.holds_freeform,
                    "deviation": self.report.deviation,
                    "edge_radii": self.edge_radii,
                    "preserve_edges": options.preserve_edges,
                    "quality": format!("{:?}", options.quality),
                    "pending_mixed_kind_corners": pending,
                    "partial_corner_vertices": partial,
                    "edge_pids": self.pids,
                    "skipped_edges": serde_json::to_value(&self.report.skipped_edges)
                        .unwrap_or(serde_json::Value::Null),
                }))
                .with_input_solids([u64::from(self.solid)])
                .with_input_edges(self.edges.iter().map(|&e| u64::from(e)))
                .with_output_solids([u64::from(self.solid)])
                .with_output_faces(self.report.faces.iter().map(|&f| u64::from(f))),
        );
    }
}

/// The edges of `edges` that have to go first; none where the call is made at
/// once.
pub(super) fn first(
    model: &BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> Vec<Upright> {
    let plain = matches!(options.section, Section::Circular)
        && options.bridge == Bridge::None
        && options.reach.is_none()
        && options.setback.is_none()
        && options.partial_corner_vertices.is_empty()
        && options.mixed_corner != MixedCornerShape::Refuse
        && !options.graceful_corner_skip;
    if !plain || edges.len() < 3 {
        return Vec::new();
    }
    let radius_of = |e: EdgeId| match &options.fillet_type {
        FilletType::Constant(r) => Some(*r),
        FilletType::PerEdgeConstant(radii) => radii.get(&e).copied(),
        _ => None,
    };
    uprights(model, solid, edges, &radius_of)
}

/// Rounds `edges` in two goes, the `first` ones before the rest: one call, one
/// recorded event.
pub(super) fn in_turn(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: FilletOptions,
    first: &[Upright],
) -> OperationResult<FilletReport> {
    let pids: Vec<serde_json::Value> = edges.iter().map(|&e| edge_pid_value(model, e)).collect();
    let recorder = model.attach_recorder(None);
    let made = both(model, solid, edges, &options, first);
    let _ = model.attach_recorder(recorder);
    let report = made?;
    let (radius, edge_radii) = match &options.fillet_type {
        FilletType::Constant(r) => (*r, None),
        FilletType::PerEdgeConstant(radii) => {
            let of = |e: &EdgeId| radii.get(e).map(|r| serde_json::json!(r));
            (options.radius, edges.iter().map(of).collect())
        }
        _ => (options.radius, None),
    };
    Recorded {
        solid,
        options: &options,
        radius,
        edge_radii,
        edges,
        pids: &pids,
        report: &report,
    }
    .record(model);
    Ok(report)
}

fn both(
    model: &mut BRepModel,
    solid: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    first: &[Upright],
) -> OperationResult<FilletReport> {
    let goes_first = |e: &EdgeId| first.iter().any(|u| u.edge == *e);
    let (before, after): (Vec<EdgeId>, Vec<EdgeId>) = edges.iter().partition(|e| goes_first(e));
    let of = |chosen: &[EdgeId], more: &[(EdgeId, BlendRadius)]| {
        let mut o = options.clone();
        if let FilletType::PerEdgeConstant(radii) = &options.fillet_type {
            let own = chosen.iter().filter_map(|e| Some((*e, *radii.get(e)?)));
            let own = own.map(|(e, r)| (e, BlendRadius::Constant(r)));
            let all: Vec<(EdgeId, BlendRadius)> = own.chain(more.iter().cloned()).collect();
            let one = |(e, r): &(EdgeId, BlendRadius)| match r {
                BlendRadius::Constant(r) => Some((*e, *r)),
                _ => None,
            };
            let each: Option<HashMap<EdgeId, f64>> = all.iter().map(one).collect();
            o.fillet_type = each.map_or_else(
                || {
                    let all = all.into_iter();
                    let all = all.map(|(e, r)| (e, EdgeFilletProfile::Radius(r)));
                    FilletType::PerEdgeProfile(all.collect())
                },
                FilletType::PerEdgeConstant,
            );
        }
        o
    };
    let with_uprights = of(&before, &[]);
    let uprights = fillet_edges_unguarded(model, solid, before, with_uprights)?;

    // Where a round ends on a face between two of the rest, they run on round it,
    // from the radius of the one to that of the other.
    let mut round: Vec<(EdgeId, BlendRadius)> = Vec::new();
    for &level in first.iter().flat_map(|u| &u.ends) {
        for e in edges_of(model, level) {
            let beside = |f: &FaceId| edges_of(model, *f).contains(&e);
            if uprights.faces.iter().any(beside) && !round.iter().any(|(r, _)| *r == e) {
                let course = between(model, e, &after, &options.fillet_type).ok_or_else(|| {
                    OperationError::InternalError(format!(
                        "fillet: edge {e}, round a corner made first, does not run between two \
                         edges of the call"
                    ))
                })?;
                round.push((e, course));
            }
        }
    }
    let mut rest = after.clone();
    rest.extend(round.iter().map(|r| r.0));
    let with_rest = of(&after, &round);
    let rims = fillet_edges_unguarded(model, solid, rest, with_rest)?;

    let built: HashMap<EdgeId, ()> = uprights
        .built_edges
        .iter()
        .chain(&rims.built_edges)
        .map(|e| (*e, ()))
        .collect();
    if let Some(e) = edges.iter().find(|e| !built.contains_key(e)) {
        return Err(OperationError::InternalError(format!(
            "fillet: edge {e} was left out of a call made in two goes"
        )));
    }
    let mut own = edges.to_vec();
    let made_between = |e: &EdgeId| edges.contains(e) || round.iter().any(|r| r.0 == *e);
    let mut added: Vec<EdgeId> = built.into_keys().filter(|e| !made_between(e)).collect();
    added.sort_unstable();
    own.extend(added);
    Ok(FilletReport {
        faces: uprights.faces.into_iter().chain(rims.faces).collect(),
        built_edges: own,
        skipped_edges: Vec::new(),
        deviation: match (uprights.deviation, rims.deviation) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        },
    })
}

/// The radius on `edge`, from that of the one of `beside` it starts at to that of the
/// one it ends at.
fn between(
    model: &BRepModel,
    edge: EdgeId,
    beside: &[EdgeId],
    kind: &FilletType,
) -> Option<BlendRadius> {
    let radii = match kind {
        FilletType::Constant(r) => return Some(BlendRadius::Constant(*r)),
        FilletType::PerEdgeConstant(radii) => radii,
        _ => return None,
    };
    let own = model.edges.get(edge)?;
    let at = |v: VertexId| {
        let ends = |e: &&EdgeId| {
            let e = model.edges.get(**e);
            e.is_some_and(|e| e.start_vertex == v || e.end_vertex == v)
        };
        radii.get(beside.iter().find(ends)?).copied()
    };
    let [start, end] = [at(own.start_vertex)?, at(own.end_vertex)?];
    Some(if start == end {
        BlendRadius::Constant(start)
    } else {
        BlendRadius::Eased { start, end }
    })
}

fn edges_of(model: &BRepModel, face: FaceId) -> Vec<EdgeId> {
    let loops = model.faces.get(face).map(|f| f.all_loops());
    let loops = loops.into_iter().flatten();
    loops
        .filter_map(|l| model.loops.get(l))
        .flat_map(|l| l.edges.iter().copied())
        .collect()
}
