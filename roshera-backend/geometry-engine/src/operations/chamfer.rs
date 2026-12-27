//! Chamfer Operations for B-Rep Models
//!
//! Creates beveled transitions between faces by cutting edges at specified angles or distances.
//!
//! Indexed access into edge/face buffers and surface-sample arrays is the
//! canonical idiom — all `arr[i]` sites use indices bounded by topology
//! enumeration. Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::blend_graph::BlendVertexKind;
use super::diagnostics::{BlendFailure, VertexBlendUnsupportedReason};
use super::edge_blend_topology::{
    coalesce_smooth_cocurve_chains, resolve_coalesced, splice_blend_edge, BlendEdgeSurgery,
};
use super::fillet::{bore_rim_room, face_axial_extent, get_face_oriented_normal, runs_round};
use super::lifecycle::{self, OpSpec};
use super::mixed_corner::{Blend, Corners};
use super::mixed_kind_corner_cap::SeamContinuity;
use super::orientation::{orient_face_for_outward, orient_face_for_outward_at};
use super::slanted_end::{ends_on_flat_faces, leaves_no_sliver, run_bevel_to_end_faces};
use super::wedge::{drop_voids, hidden_under, Wedge};
use super::{CommonOptions, OperationError, OperationResult};
use crate::math::{Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::Curve,
    edge::{Edge, EdgeId, EdgeOrientation, ManifoldKind},
    face::{Face, FaceId, FaceOrientation},
    r#loop::{Loop, LoopType},
    shell::ShellId,
    solid::{BlendKind, SolidId},
    surface::Surface,
    topology_builder::BRepModel,
    vertex::VertexId,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Options for chamfer operations
#[derive(Debug, Clone)]
pub struct ChamferOptions {
    /// Common operation options
    pub common: CommonOptions,

    /// Type of chamfer
    pub chamfer_type: ChamferType,

    /// Distance from edge on first face
    pub distance1: f64,

    /// Distance from edge on second face
    pub distance2: f64,

    /// Whether chamfer is symmetric (equal distances)
    pub symmetric: bool,

    /// Propagation mode for edge selection
    pub propagation: PropagationMode,

    /// Whether to preserve original edges in special cases
    pub preserve_edges: bool,

    /// CF-β.5.2-A — opt-in: convex corner vertices at which the caller
    /// intends to leave a *partial-mixed* selection, knowing that a
    /// follow-up `fillet_edges` call will close the corner. See
    /// [`crate::operations::fillet::FilletOptions::partial_corner_vertices`]
    /// for the full contract; the chamfer side carries identical
    /// semantics.
    pub partial_corner_vertices: Vec<VertexId>,

    /// CF-γ.1 — caller-selectable seam continuity at the mixed-kind
    /// cap's rim. Defaults to
    /// [`SeamContinuity::C0`] (planar N-gon cap — CF-β behaviour).
    /// Selecting [`SeamContinuity::G1`] opts into the CF-γ
    /// degenerate-bicubic NURBS cap whose tangent plane matches each
    /// neighbour at every rim sample. The flag is consulted at the
    /// mixed-kind dispatch site in `handle_chamfer_vertices`; on
    /// non-mixed-kind corners it has no effect.
    pub seam_continuity: SeamContinuity,

    /// The face an edge's first distance (and its angle) is measured on. An
    /// edge not named here takes the first of its faces in the shell's order.
    pub first_faces: HashMap<EdgeId, FaceId>,

    /// Two chamfers that meet where a third edge stays sharp run on and are cut
    /// against each other. `false` refuses such a corner, as every chamfer
    /// recorded before this existed did.
    pub join_corners: bool,
}

impl Default for ChamferOptions {
    fn default() -> Self {
        Self {
            common: CommonOptions::default(),
            chamfer_type: ChamferType::EqualDistance(1.0),
            distance1: 1.0,
            distance2: 1.0,
            symmetric: true,
            propagation: PropagationMode::None,
            preserve_edges: false,
            partial_corner_vertices: Vec::new(),
            seam_continuity: SeamContinuity::default(),
            first_faces: HashMap::new(),
            join_corners: true,
        }
    }
}

/// Type of chamfer
#[derive(Debug, Clone)]
pub enum ChamferType {
    /// Equal distance from edge on both faces
    EqualDistance(f64),
    /// Different distances on each face
    TwoDistances(f64, f64),
    /// Distance and angle
    DistanceAngle(f64, f64),
    /// Symmetric at specified angle (45° default)
    Angle(f64),
}

/// How to propagate chamfer selection
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropagationMode {
    /// No propagation
    None,
    /// Propagate along tangent edges
    Tangent,
    /// Propagate along smooth edges
    Smooth,
}

/// Chamfer's synthesizable-corner predicate for the SHARED graceful-skip
/// fixpoint ([`super::fillet::retain_synthesizable_corner_edges`], Finding 1b).
///
/// Chamfer caps a broader convex-degree set than fillet: the planar N-gon miter
/// cap (Chamfer-β) closes any `ConvexCorner { degree >= 3 }`, the generalized
/// planar cap (Task #82 Slice 1) closes the re-entrant `ConcaveCorner
/// { degree: 3 }`, and a `Smooth` tangent chain needs no cap. A single-edge
/// (`kept_degree <= 1`) vertex closes its own chamfer termination. Every other
/// classification — `Mixed` convexity, `Cliff`, non-apex `ConcaveCorner`,
/// convex degree < 3 — has no cap synthesizer; its incident edges are dropped
/// up front so the per-edge surgery never leaves an uncappable open corner.
///
/// Contrast with fillet's [`super::fillet::is_synthesizable_corner`], which
/// admits only the degree-3 convex/concave apex (fillet has no N-gon miter cap).
fn chamfer_is_synthesizable_corner(kind: BlendVertexKind, kept_degree: usize) -> bool {
    if kept_degree <= 1 {
        return true;
    }
    match kind {
        BlendVertexKind::ConvexCorner { degree } => degree >= 3,
        BlendVertexKind::ConcaveCorner { degree } => degree == 3,
        BlendVertexKind::Smooth => true,
        _ => false,
    }
}

/// Apply chamfer to edges
pub fn chamfer_edges(
    model: &mut BRepModel,
    solid_id: SolidId,
    edges: Vec<EdgeId>,
    options: ChamferOptions,
) -> OperationResult<Vec<FaceId>> {
    // All or nothing: a refused chamfer leaves the model exactly as it was.
    // The healing pass below (and any partial surgery) changes topology
    // before the blend can refuse; left in place, that change is in the live
    // model but in no recorded event, so the model and its replay disagree.
    let before = crate::primitives::snapshot::ModelSnapshot::take(model);
    // Weld only to this part's own vertices (see VertexReuseScope).
    let prior_scope = model.begin_vertex_reuse_scope(&[solid_id]);
    let result = chamfer_edges_unguarded(model, solid_id, edges, options);
    model.end_vertex_reuse_scope(prior_scope);
    if result.is_err() {
        before.restore(model);
    }
    result
}

fn chamfer_edges_unguarded(
    model: &mut BRepModel,
    solid_id: SolidId,
    mut edges: Vec<EdgeId>,
    options: ChamferOptions,
) -> OperationResult<Vec<FaceId>> {
    // Heal over-split topology before the corner pre-flight — the SAME
    // shared healing `fillet_edges` runs at its own entry point. A boolean
    // Difference (e.g. a drilled through-hole) splits one smooth rim circle
    // into several co-curve arcs joined at 2-valent smooth vertices. Without
    // healing, those 2-valent joints read as shared CORNER vertices, so the
    // F2-δ corner pre-flight below refuses the rim with a `NotImplemented`
    // same-kind corner-patch message — exactly the fillet/chamfer parity gap
    // this closes. Coalescing merges each arc chain back into the single
    // canonical closed rim edge, which `create_edge_chamfer` then routes to
    // `create_closed_edge_chamfer` (the cone-frustum rim blend). The selection
    // is remapped onto the surviving edges. No-op on already-canonical
    // topology (clean boxes, prisms, single-edge rims), so the common path is
    // untouched; when it DOES merge arcs the result is strictly canonical
    // topology, so the pre-flight's atomicity contract still holds — a later
    // refusal leaves a sound, normalized solid, never a torn one.
    let coalesced = coalesce_smooth_cocurve_chains(model, solid_id);
    if !coalesced.is_empty() {
        let mut seen = HashSet::new();
        edges = edges
            .into_iter()
            .map(|e| resolve_coalesced(&coalesced, e))
            .filter(|&e| seen.insert(e))
            .collect();
    }

    // F2-δ pre-flight: cheap input validation + setback-aware
    // corner compatibility (replaces the historical
    // `validate_no_shared_corners` blanket reject). Atomic — the
    // model is untouched if pre-flight fails.
    if options.common.validate_before {
        let pairs = pair_corners(model, solid_id, &edges, &options);
        if let Some(refusal) = pairs.refusal() {
            return Err(refusal);
        }
        let mut cleared = options.partial_corner_vertices.clone();
        cleared.extend(pairs.vertices());
        // D-1 — the request's largest setback distance, driving the
        // same-kind blend-scar proximity gate inside
        // `validate_can_apply`. Conservative upper bound across the
        // chamfer-type variants; the `Angle` fallback consults the
        // resolved distance fields.
        let max_setback = match &options.chamfer_type {
            ChamferType::EqualDistance(d) => *d,
            ChamferType::TwoDistances(d1, d2) => d1.max(*d2),
            ChamferType::DistanceAngle(d, a) => d.max(*d * a.tan().abs()),
            ChamferType::Angle(_) => options.distance1.max(options.distance2),
        };
        lifecycle::validate_can_apply(
            model,
            OpSpec::ChamferEdges {
                solid_id,
                edges: &edges,
                partial_corner_vertices: &cleared,
                setback: max_setback,
            },
        )?;
    }

    // F2-δ transactional wrapper: any Err out of the body restores
    // the pre-call snapshot so the caller sees an unchanged model.
    lifecycle::with_rollback(model, move |model| {
        // Validate inputs
        validate_chamfer_inputs(model, solid_id, &edges, &options)?;

        // CF-α: snapshot endpoint vertex IDs of every requested edge
        // *before* `splice_blend_edge` destroys the edge. After
        // surgery we record only surviving vertices on
        // `Solid::blended_vertices`, so the pre-flight conflict gate
        // (`lifecycle::validate_blend_conflict`) can detect shared-
        // corner cross-kind clashes in subsequent blend calls.
        let input_edge_endpoints: Vec<VertexId> = edges
            .iter()
            .filter_map(|&eid| model.edges.get(eid))
            .flat_map(|e| [e.start_vertex, e.end_vertex])
            .collect();

        // CF-β.5.2-B — capture each opt-in partial-mixed corner's
        // incident-edge degree on the *pre-surgery* model. The
        // `splice_blend_edge` loop downstream destroys some of those
        // edges, so a post-surgery count would underflow the typed
        // `MixedKindUnsupported { DegreeUnsupported { degree } }`
        // payload that the second call's feasibility pre-flight emits.
        // Recorded into `Solid::pending_mixed_kind_corners` below
        // alongside `mark_pending_mixed_kind_corner`.
        let partial_corner_original_degrees: HashMap<VertexId, usize> = {
            let mut out: HashMap<VertexId, usize> = HashMap::new();
            for &vid in &options.partial_corner_vertices {
                if model.vertices.get(vid).is_none() {
                    continue;
                }
                let mut degree: usize = 0;
                for (_eid, edge) in model.edges.iter() {
                    if edge.start_vertex == vid || edge.end_vertex == vid {
                        degree += 1;
                    }
                }
                out.insert(vid, degree);
            }
            out
        };

        // Propagate edge selection if requested
        let selected_edges = propagate_edge_selection(model, edges, options.propagation)?;

        // Finding 1b — RESILIENT corner pre-flight for chamfer-ALL, mirroring
        // the fillet-side graceful skip. A `chamfer all edges` request on a
        // booleaned part (e.g. a corner-notched box) mixes corners chamfer CAN
        // cap (convex degree-N planar miter caps, the concave degree-3
        // re-entrant apex) with corners it CANNOT (Mixed convexity, Cliff,
        // non-apex configurations). The V-retention gate in
        // `identify_chamfer_corners` keeps a Mixed corner's vertex alive through
        // surgery (so the multi-edge splice does not crash) but then SKIPS its
        // cap — leaving the shell geometrically OPEN, which the closure gate
        // refuses and `with_rollback` rolls back: sound, but it rounds NOTHING.
        // Honour the "round everything it can" contract by DROPPING the incident
        // edges of every unsupported multi-edge corner up front via the shared
        // graceful-skip fixpoint, parameterized by chamfer's synthesizable
        // predicate. No model mutation happens here; the reduced selection then
        // flows through the normal pipeline (identify + surgery + cap).
        //
        // Exempt exactly the corners chamfer's surgery + cap machinery genuinely
        // closes despite an unsupported classification, mirroring the surgery
        // `corner_shared` triggers that route to a real cap: explicit opt-in
        // partial-mixed corners, and corners already carrying an opposite-kind
        // (fillet) blend from a first call (the mixed-kind cap synthesizer
        // stitches those). This deliberately does NOT include the whole
        // `corner_ids` V-retention set — that set keeps uncappable Mixed corners
        // alive, and those are exactly what the fixpoint must drop.
        //
        // Confine the fixpoint universe to open, manifold, defined-dihedral
        // edges so a rim/seam edge's undefined dihedral is not misread as a
        // `Cliff` that would spuriously drop good edges; loop rims and
        // non-chamferable edges are kept as-is (they never touch a shared
        // multi-edge corner and their inline surgery cannot crash on one).
        //
        // `dropped_unsupported_corners` records whether the fixpoint removed any
        // edge — it steers the post-flight validation failure onto a TYPED
        // refusal (see the `validate_result` gate below) so the -all path never
        // leaks a raw open-geometry `InvalidBRep`.
        let (selected_edges, dropped_unsupported_corners, pairs) = {
            // Ensure edge convexity / dihedral attributes are cached before the
            // classifier reads them (mirrors `blend_graph::build`, which
            // classifies every blend edge up front). Non-destructive — stamps
            // cached attributes only; boundary/seam edges resolve to
            // `dihedral_angle == None` and are excluded from `chamferable`
            // below. A classification error leaves the edge unclassified, which
            // the `dihedral_angle.is_some()` filter also excludes.
            for &eid in &selected_edges {
                let _ = super::edge_classification::classify_and_cache(model, eid);
            }
            let pairs = pair_corners(model, solid_id, &selected_edges, &options);
            let exempt_vertices: HashSet<VertexId> = {
                let mut ex: HashSet<VertexId> =
                    options.partial_corner_vertices.iter().copied().collect();
                if let Some(solid) = model.solids.get(solid_id) {
                    for &eid in &selected_edges {
                        if let Some(edge) = model.edges.get(eid) {
                            for vid in [edge.start_vertex, edge.end_vertex] {
                                if solid
                                    .vertex_blend_set(vid)
                                    .map(|set| set.contains(BlendKind::Fillet))
                                    .unwrap_or(false)
                                {
                                    ex.insert(vid);
                                }
                            }
                        }
                    }
                }
                ex.extend(pairs.vertices());
                ex
            };
            let chamferable: HashSet<EdgeId> = selected_edges
                .iter()
                .copied()
                .filter(|&eid| {
                    model
                        .edges
                        .get(eid)
                        .map(|e| {
                            !e.is_loop()
                                && matches!(e.attributes.manifold_kind, ManifoldKind::Manifold)
                                && e.attributes.dihedral_angle.is_some()
                        })
                        .unwrap_or(false)
                })
                .collect();
            let retained = super::fillet::retain_synthesizable_corner_edges(
                model,
                &chamferable,
                &exempt_vertices,
                chamfer_is_synthesizable_corner,
            );
            if retained.len() < chamferable.len() {
                if retained.is_empty() {
                    if let Some(refusal) = pairs.refusal() {
                        return Err(refusal);
                    }
                    // Every chamferable edge is incident to an unsupported
                    // corner — nothing can be bevelled. Refuse cleanly
                    // (transactional via the enclosing `with_rollback`) with a
                    // typed reason naming an offending corner, never a whole-op
                    // open-geometry rollback.
                    let (vertex, kind) = super::fillet::first_unsupported_corner(
                        model,
                        &chamferable,
                        &exempt_vertices,
                        chamfer_is_synthesizable_corner,
                    )
                    .unwrap_or((0, BlendVertexKind::Cliff));
                    return Err(OperationError::BlendFailed(Box::new(
                        BlendFailure::VertexBlendUnsupported {
                            vertex,
                            kind,
                            reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                        },
                    )));
                }
                tracing::debug!(
                    target: "geometry_engine::blend",
                    "chamfer: dropped {} edge(s) incident to unsupported (Mixed / Cliff / \
                     non-apex) corners; bevelling {} of {} chamferable",
                    chamferable.len() - retained.len(),
                    retained.len(),
                    chamferable.len(),
                );
                // Keep non-chamferable selected edges as-is; drop only the
                // problematic chamferable ones.
                let keep_chamferable: HashSet<EdgeId> = retained.iter().copied().collect();
                let reduced: Vec<EdgeId> = selected_edges
                    .into_iter()
                    .filter(|e| keep_chamferable.contains(e) || !chamferable.contains(e))
                    .collect();
                // A corner that lost an edge is not the corner planned.
                let left = pair_corners(model, solid_id, &reduced, &options);
                if let Some(refusal) = left.refusal() {
                    return Err(refusal);
                }
                (reduced, true, left)
            } else {
                (selected_edges, false, pairs)
            }
        };

        // Chamfer-α — identify degree-3 convex planar uniform-offset
        // corners BEFORE the per-edge surgery loop runs. The pre-surgery
        // model still carries the original edges and the corner vertex
        // intact, so adjacent-face lookup and convexity classification
        // are well-defined. The set drives two things:
        //   1. `original_v*_corner_shared` stamping on each
        //      `BlendEdgeSurgery` below — so `splice_blend_edge` skips
        //      the V-side cap insertion + corner-vertex removal at any
        //      endpoint flagged as a shared corner. This parallels the
        //      F5-α flow in fillet.rs:910-911 exactly.
        //   2. The cap synthesis pass at the end (post-splice) — see
        //      [`handle_chamfer_vertices`].
        let corner_set = identify_chamfer_corners(model, solid_id, &selected_edges, &options)?;

        // Chamfer-β — pre-compute per-(edge, corner vertex, shared
        // face) miter overrides for every degree-≥4 convex corner.
        // For degree-3 corners and for non-corner edges the override
        // map is empty (or `None` is passed downstream), preserving
        // legacy behaviour exactly. The miter pass only fires for
        // uniform-offset chamfers (`identify_chamfer_corners` gates
        // `corner_set.corners` on that), and the canonical offset is
        // the one distance of the chamfer.
        let miter_map = if let (ChamferType::EqualDistance(distance), false) =
            (&options.chamfer_type, corner_set.corners.is_empty())
        {
            compute_corner_miter_overrides(
                model,
                solid_id,
                &corner_set,
                &selected_edges,
                *distance,
                options.common.tolerance,
            )?
        } else {
            MiterOverrideMap::new()
        };
        let miter_overrides: Option<&MiterOverrideMap> = if miter_map.is_empty() {
            None
        } else {
            Some(&miter_map)
        };

        // #27: the event names the edges bevelled (propagation adds some, a
        // corner that cannot be made drops some), each with its persistent id if
        // it has one, so that replay binds to the edge itself and a changed part
        // is caught as a dangling reference.
        let edge_pids: Vec<serde_json::Value> = selected_edges
            .iter()
            .map(|&e| serde_json::json!(model.edge_pid(e).map(|p| p.as_u128().to_string())))
            .collect();

        // Where the two sides differ, the event has to say which face takes the
        // first distance, for every edge.
        let sided: Option<SidedEdges> = match options.chamfer_type {
            ChamferType::EqualDistance(_) => None,
            _ => Some(sided_edges(model, solid_id, &selected_edges, &options)?),
        };

        // Persistent-id lineage (#11, slice 40-E): resolve each selected edge's
        // two adjacent faces on the PRE-surgery topology, so a bevel face can
        // derive its PID from its source edge's canonical identity even after
        // `create_edge_chamfer` consumes the edge. `get_adjacent_faces` may
        // legitimately fail for an orphan edge; those are simply absent from the
        // map and fall back to a face-keyed root in `assign_chamfer_pids`.
        let chamfer_edge_face_map: HashMap<EdgeId, (FaceId, FaceId)> = {
            let mut map = HashMap::with_capacity(selected_edges.len());
            for &e in &selected_edges {
                if let Ok(faces) = get_adjacent_faces(model, solid_id, e) {
                    map.insert(e, faces);
                }
            }
            map
        };

        let mut voids: Vec<ShellId> = Vec::new();
        for &e in &selected_edges {
            let under = voids_under(model, solid_id, e, &selected_edges, &options);
            voids.extend(under.map_err(OperationError::InvalidGeometry)?);
        }

        // Create chamfer faces for each edge. Closed-edge (rim) chamfers
        // perform their topology surgery inline and return `None`; open
        // edges return `Some(surgery)` for the 4-face splice below.
        let mut chamfer_faces = Vec::new();
        let mut surgeries: Vec<BlendEdgeSurgery> = Vec::new();
        for &edge_id in &selected_edges {
            let (face_id, surgery) = create_edge_chamfer(
                model,
                solid_id,
                edge_id,
                &selected_edges,
                &options,
                miter_overrides,
            )?;
            chamfer_faces.push(face_id);
            if let Some(mut s) = surgery {
                // Chamfer-α — stamp corner-shared flags. With the flag
                // set, `splice_blend_edge` leaves the corner vertex
                // alive and skips third-face cap insertion at that
                // endpoint; `apply_planar_chamfer_cap` takes over both
                // responsibilities post-splice.
                //
                // CF-β.5.2-A — OR with the opt-in partial-mixed
                // corner set so V is also preserved when the caller
                // declares this corner will be closed later by the
                // opposite blend kind. Mirrors the fillet-side stamp
                // in fillet.rs::create_fillet_chain.
                let v0_partial_opt_in = options.partial_corner_vertices.contains(&s.original_v0);
                let v1_partial_opt_in = options.partial_corner_vertices.contains(&s.original_v1);
                s.original_v0_corner_shared = corner_set.is_corner(s.original_v0)
                    || v0_partial_opt_in
                    || pairs.has(s.original_v0);
                s.original_v1_corner_shared = corner_set.is_corner(s.original_v1)
                    || v1_partial_opt_in
                    || pairs.has(s.original_v1);
                surgeries.push(s);
            }
        }

        // Re-stitch surrounding topology and add chamfer faces to outer shell.
        update_adjacent_faces_for_chamfer(model, solid_id, &chamfer_faces, &surgeries)?;

        // CF-β.5.2-B — register each surgery's cap-rim edges under the
        // original corner vertex when the corner is preserved. The cap
        // edge constructed in `create_edge_chamfer` connects the
        // *offset* vertices (`v_t1_start/v_t2_start` or
        // `v_t1_end/v_t2_end`), not V, so the mixed-kind cap
        // synthesizer cannot recover the rim from V's edge incidence.
        // This registry stores the (V, cap_edge) link directly so
        // `find_blend_cap_edges_at_vertex` is O(1) per corner.
        if let Some(solid) = model.solids.get_mut(solid_id) {
            for s in &surgeries {
                if s.original_v0_corner_shared && !pairs.has(s.original_v0) {
                    solid.record_corner_cap_edge(s.original_v0, s.cap_v0_edge, BlendKind::Chamfer);
                }
                if s.original_v1_corner_shared && !pairs.has(s.original_v1) {
                    solid.record_corner_cap_edge(s.original_v1, s.cap_v1_edge, BlendKind::Chamfer);
                }
            }
        }

        // Chamfer-α corner closure — walks the pre-computed corner set
        // (vertex IDs survive surgery because their `corner_shared`
        // flags suppressed removal) and emits one planar triangular
        // patch per qualifying corner. Cap face IDs join the returned
        // vec so callers can reference them in the timeline event +
        // verify shell membership.
        if !corner_set.corners.is_empty() {
            let cap_faces = handle_chamfer_vertices(
                model,
                solid_id,
                &corner_set,
                &selected_edges,
                &surgeries,
                options.seam_continuity,
            )?;
            chamfer_faces.extend(cap_faces);
        }
        if !pairs.pairs.is_empty() {
            let bevel_of: HashMap<EdgeId, FaceId> = selected_edges
                .iter()
                .copied()
                .zip(chamfer_faces.iter().copied())
                .collect();
            for pair in &pairs.pairs {
                pair.build(model, solid_id, &surgeries, &bevel_of)?;
            }
        }
        drop_voids(model, solid_id, &voids);

        // Persistent-id lineage (#11, slice 40-E): the first `selected_edges`
        // faces in `chamfer_faces` are the per-edge bevels (one pushed per edge,
        // in order); any faces beyond that are corner caps. Assign now, after
        // all faces exist and before the validate gate.
        assign_chamfer_pids(
            model,
            solid_id,
            &selected_edges,
            &chamfer_edge_face_map,
            &chamfer_faces,
        );

        // Task 3A — FIRST-CALL partial retraction (chamfer-first
        // ordering, burndown-diag-cf.md sub-group A; the mirror of the
        // fillet-side arm in `create_fillet_transitions`).
        //
        // The opt-in first call of a chamfer-first mixed pair bevels
        // two of the three edges of an original degree-3 corner with
        // no prior fillet at V. Un-retracted, the two V-side cap rims
        // lie in the plane of the host face that lost both its corner
        // edges, and that face's boundary chain is open between the
        // rims' track endpoints — the loop-walk / same-orientation
        // defects the B1/fort validators (correctly) reject. Retract
        // the two rims that exist NOW to the apex station along each
        // bevel's spine (`retract_partial_two_chamfer_corner`): the
        // doubly-notched host face closes watertight at Q_12 and the
        // corner becomes a genuinely manifold-with-boundary open
        // corner whose only validation deltas are the boundary-edge /
        // does-not-close / Euler forms the CF-β.4.2 carve-out covers.
        // The follow-up fillet's finalize re-solves the same triangle
        // (idempotently, for the equal-displacement family) and caps
        // it via the shared constructor. Gated to opt-in corners of
        // original degree 3 with exactly two chamfer rims and no
        // prior fillet, so every other path (single-edge first calls,
        // finalize calls, exotic degree-4 opt-ins) is untouched.
        for &vid in &options.partial_corner_vertices {
            if model.vertices.get(vid).is_none() {
                continue;
            }
            if partial_corner_original_degrees.get(&vid).copied() != Some(3) {
                continue;
            }
            let has_prior_fillet = model
                .solids
                .get(solid_id)
                .and_then(|s| s.vertex_blend_set(vid))
                .map(|set| set.contains(BlendKind::Fillet))
                .unwrap_or(false);
            if has_prior_fillet {
                continue;
            }
            let mut rims = super::mixed_kind_corner_cap::find_blend_cap_edges_at_vertex(
                model,
                solid_id,
                vid,
                BlendKind::Chamfer,
            );
            if rims.len() != 2 {
                continue;
            }
            // The registry hands back a set — order it for
            // deterministic vertex/curve id assignment across runs.
            rims.sort_unstable();
            super::fillet::retract_partial_two_chamfer_corner(
                model,
                &[rims[0], rims[1]],
                Tolerance::default().distance(),
            )?;
        }

        // CF-β.5.2-A — register every opt-in partial-mixed corner
        // vertex in the host solid's `pending_mixed_kind_corners`
        // set BEFORE the `validate_result` gate runs. The β.4.2
        // carve-out inside `validate_chamfered_solid` consults this
        // set via `filter_pending_corner_errors` to drop the
        // non-manifold-edge errors at intentionally-open corners.
        // Vertices that no longer exist (e.g. surgery removed them
        // because the opt-in was redundant with a fully-closed
        // 3-corner) are filtered out — pending is a vertex-id
        // index, the membership API requires a live id.
        if !options.partial_corner_vertices.is_empty() {
            let alive_partial: Vec<VertexId> = options
                .partial_corner_vertices
                .iter()
                .copied()
                .filter(|&vid| model.vertices.get(vid).is_some())
                .collect();
            if let Some(solid) = model.solids.get_mut(solid_id) {
                for vid in alive_partial {
                    // CF-β.5.2-B — original degree captured
                    // pre-surgery (see `partial_corner_original_degrees`
                    // above). Falls back to 0 only if the vertex was
                    // already gone at function entry (defensive — the
                    // alive_partial filter above already excludes that).
                    let original_degree = partial_corner_original_degrees
                        .get(&vid)
                        .copied()
                        .unwrap_or(0);
                    solid.mark_pending_mixed_kind_corner(vid, original_degree);
                }
            }
        }

        ends_on_flat_faces(model, solid_id, &chamfer_faces)?;
        leaves_no_sliver(model, solid_id, &chamfer_faces)?;

        // Validate result if requested.
        if options.common.validate_result {
            if let Err(e) = validate_chamfered_solid(model, solid_id) {
                if dropped_unsupported_corners {
                    // Finding 1b — the graceful-skip fixpoint already removed
                    // every corner chamfer cannot cap, so a remaining validation
                    // failure means the supported-corner SUBSET still exceeds
                    // chamfer's current corner-surgery capability (fillet blends
                    // the identical subset watertight; chamfer's miter/planar-cap
                    // surgery at supported corners bordering a re-entrant notch
                    // wall does not yet — an F5-δ chamfer-surgery gap, not a
                    // graceful-skip defect). Refuse with a TYPED reason and let
                    // the enclosing `with_rollback` restore the pre-op solid,
                    // rather than leaking the raw open-geometry `InvalidBRep` the
                    // caller cannot act on. This honours the -all contract: no
                    // 500, no open-geometry rollback — a typed refusal instead.
                    return Err(OperationError::BlendFailed(Box::new(
                        BlendFailure::TopologyViolation {
                            detail: format!(
                                "chamfer-all dropped the unsupported (Mixed / non-apex) \
                                 corners up front, but chamfer's corner surgery could not \
                                 close the remaining supported subset soundly (F5-δ gap; \
                                 fillet handles this subset). Refused and rolled back. \
                                 Underlying validation: {e}"
                            ),
                        },
                    )));
                }
                return Err(e);
            }
        }

        // CF-α: populate the per-solid blend registry. Mirrors the
        // fillet writer — edges keyed by their pre-surgery IDs, only
        // surviving endpoint vertices recorded. See
        // `fillet::fillet_edges` for the full rationale.
        let surviving_endpoints: Vec<VertexId> = {
            let mut seen: HashSet<VertexId> = HashSet::new();
            input_edge_endpoints
                .iter()
                .copied()
                .filter(|vid| seen.insert(*vid))
                .filter(|vid| model.vertices.get(*vid).is_some())
                .collect()
        };
        if let Some(solid) = model.solids.get_mut(solid_id) {
            for &eid in &selected_edges {
                solid.record_blended_edge(eid, BlendKind::Chamfer);
            }
            for vid in surviving_endpoints {
                solid.record_blended_vertex(vid, BlendKind::Chamfer);
            }
            // CF-β.3 — tag every emitted chamfer face (trim + cap)
            // with `BlendKind::Chamfer` so the mixed-kind corner cap
            // synthesizer can locate the surviving chamfer faces at
            // a shared corner without re-deriving the classification
            // from surface geometry.
            for &fid in &chamfer_faces {
                solid.record_blend_face(fid, BlendKind::Chamfer);
            }
        }

        // Record the operation for timeline / event-sourcing consumers.
        // `outputs` leads with `solid_id` so that downstream modify ops
        // (fillet-after-chamfer, shell-after-chamfer, …) resolve their
        // parent edge to this event rather than skipping past it to the
        // primitive that originally produced `solid_id`. The chamfer face
        // ids follow so the lineage graph still records *what* topology
        // the op produced.
        //
        // CF-β.4 — snapshot the post-call `pending_mixed_kind_corners`
        // set into the event payload. Timeline replay reconstructs the
        // intermediate-state expectation from this so the
        // `validate_result` gate at the replayed call's boundary
        // applies the same carve-out. Sorted for stable serialisation.
        let pending_after_call: Vec<u64> = {
            let mut v: Vec<u64> = model
                .solids
                .get(solid_id)
                .map(|s| {
                    s.pending_mixed_kind_corners()
                        .keys()
                        .map(|&vid| vid as u64)
                        .collect()
                })
                .unwrap_or_default();
            v.sort_unstable();
            v
        };
        // CF-β.5.2-A — caller's opt-in partial-mixed corner
        // declaration. Sorted for stable replay-determinism
        // (matching the `pending_mixed_kind_corners` shape).
        // Computed outside the `json!` macro because the macro
        // cannot parse the `Vec<u64>` turbofish.
        let partial_corner_vertices_payload: Vec<u64> = {
            let mut v: Vec<u64> = options
                .partial_corner_vertices
                .iter()
                .map(|&vid| vid as u64)
                .collect();
            v.sort_unstable();
            v
        };
        model.set_solid_provenance(
            solid_id,
            crate::primitives::provenance::OperationKind::Chamfer,
            Vec::new(),
        );
        // Each size once, where the chamfer has it: what `chamfer_type` says.
        let (distance1, distance2, angle) = match options.chamfer_type {
            ChamferType::EqualDistance(d) => (Some(d), Some(d), None),
            ChamferType::TwoDistances(d1, d2) => (Some(d1), Some(d2), None),
            ChamferType::DistanceAngle(d, a) => (Some(d), None, Some(a)),
            ChamferType::Angle(a) => (None, None, Some(a)),
        };
        let (first_faces, first_face_pids) = match sided {
            None => (None, None),
            Some(s) => (Some(s.first_faces), Some(s.first_face_pids)),
        };
        model.record_operation(
            crate::operations::recorder::RecordedOperation::new("chamfer_edges")
                .with_parameters(serde_json::json!({
                    "solid_id": solid_id,
                    "chamfer_type": format!("{:?}", options.chamfer_type),
                    "distance1": distance1,
                    "distance2": distance2,
                    "angle": angle,
                    "first_faces": first_faces,
                    "first_face_pids": first_face_pids,
                    "symmetric": options.symmetric,
                    "propagation": format!("{:?}", options.propagation),
                    "preserve_edges": options.preserve_edges,
                    "pending_mixed_kind_corners": pending_after_call,
                    "partial_corner_vertices": partial_corner_vertices_payload,
                    "join_corners": options.join_corners,
                    "edge_pids": edge_pids,
                }))
                .with_input_solids([solid_id as u64])
                .with_input_edges(selected_edges.iter().map(|&e| e as u64))
                .with_output_solids([solid_id as u64])
                .with_output_faces(chamfer_faces.iter().map(|&f| f as u64)),
        );

        // Drop the solid's cached mass-properties — the splice changed
        // volume, surface area, COM and inertia. Without this the next
        // mass / surface-area query returns the pre-chamfer figure.
        if let Some(solid) = model.solids.get_mut(solid_id) {
            solid.invalidate_mass_props_cache();
        }

        Ok(chamfer_faces)
    })
}

/// The corners where two of `edges` meet an edge that stays sharp, planned.
fn pair_corners(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> Corners {
    if !options.join_corners {
        return Corners::default();
    }
    let bevel = |e: EdgeId| {
        let (first, other) = first_and_second_face(model, solid_id, e, options).ok()?;
        let (on_first, on_other) = setbacks(model, e, first, other, &options.chamfer_type).ok()?;
        Some(Blend::Bevel {
            first,
            on_first,
            on_other,
        })
    };
    let left_open = &options.partial_corner_vertices;
    Corners::of_pairs(model, solid_id, edges, &bevel, left_open)
}

/// The voids the bevel of `edge_id`, one of `edges`, takes with it, or why what
/// is hidden there is in its way.
fn voids_under(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> Result<Vec<ShellId>, String> {
    let Ok((first, other)) = first_and_second_face(model, solid_id, edge_id, options) else {
        return Ok(Vec::new());
    };
    let Ok((d1, d2)) = setbacks(model, edge_id, first, other, &options.chamfer_type) else {
        return Ok(Vec::new());
    };
    let wedge = Wedge {
        edge: edge_id,
        sides: [(first, d1), (other, d2)],
        radius: None,
    };
    let ends_at = |v: VertexId| {
        let touch = |e: &&EdgeId| {
            let e = model.edges.get(**e);
            e.is_some_and(|e| e.start_vertex == v || e.end_vertex == v)
        };
        edges.iter().filter(touch).count() == 1
    };
    hidden_under(model, solid_id, &wedge, &ends_at)
}

/// The faces an event names for a chamfer whose two sides differ: per edge, the
/// one its first distance is measured on.
struct SidedEdges {
    first_faces: Vec<FaceId>,
    first_face_pids: Vec<serde_json::Value>,
}

fn sided_edges(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> OperationResult<SidedEdges> {
    let pid = |p: Option<crate::primitives::persistent_id::PersistentId>| {
        serde_json::json!(p.map(|p| p.as_u128().to_string()))
    };
    let first_faces = edges
        .iter()
        .map(|&e| first_and_second_face(model, solid_id, e, options).map(|(first, _)| first))
        .collect::<OperationResult<Vec<FaceId>>>()?;
    Ok(SidedEdges {
        first_face_pids: first_faces
            .iter()
            .map(|&f| pid(model.face_pid(f)))
            .collect(),
        first_faces,
    })
}

/// Create chamfer for a single edge.
///
/// Returns `(FaceId, Option<BlendEdgeSurgery>)`. For open edges the
/// surgery is `Some(...)` and consumed by
/// [`update_adjacent_faces_for_chamfer`] to splice the four-face
/// neighbourhood around V0/V1. For closed (rim) edges the surgery is
/// `None` because the rim-blend pipeline performs its surgery
/// inline (no V0≠V1 to splice).
fn create_edge_chamfer(
    model: &mut BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    bevelled: &[EdgeId],
    options: &ChamferOptions,
    miter_overrides: Option<&MiterOverrideMap>,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    // Get adjacent faces
    let (face1_id, face2_id) = first_and_second_face(model, solid_id, edge_id, options)?;

    // Closed (rim/seam) edges — `start_vertex == end_vertex` — need a
    // distinct topology. The shared `create_chamfer_face` helper assumes
    // V0 != V1 and produces straight cap edges between distinct V0/V1
    // chamfer vertices; on a closed edge both caps collapse to a single
    // point and the chamfer face has no usable boundary. Upstream of
    // that, `compute_chamfer_offsets` derives an edge axis via
    // `(p1 - p0).normalize()` which is zero-length and surfaces as a
    // cryptic `DivisionByZero` from the math layer.
    //
    // Dispatch closed cylinder rims to the cone-frustum blend pipeline
    // — mirrors `create_closed_edge_fillet` in operations/fillet.rs but
    // produces a truncated cone instead of a torus (chamfer's straight
    // cross-section vs fillet's circular cross-section).
    let is_closed = model
        .edges
        .get(edge_id)
        .map(|e| e.is_loop())
        .unwrap_or(false);
    if is_closed {
        let (d_lat, d_cap) = chamfer_distances_for_closed_edge(
            model,
            edge_id,
            face1_id,
            face2_id,
            &options.chamfer_type,
        )?;
        return create_closed_edge_chamfer(
            model,
            edge_id,
            face1_id,
            face2_id,
            d_lat,
            d_cap,
            options.common.tolerance,
        );
    }

    let (first, other) = setbacks(model, edge_id, face1_id, face2_id, &options.chamfer_type)?;
    create_two_distance_chamfer(
        model,
        solid_id,
        edge_id,
        face1_id,
        face2_id,
        first,
        other,
        bevelled,
        miter_overrides,
        &options.partial_corner_vertices,
    )
    .map(|(f, s)| (f, Some(s)))
}

/// How far in a chamfer starts on the first and on the second face of an open
/// edge.
fn setbacks(
    model: &BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    chamfer_type: &ChamferType,
) -> OperationResult<(f64, f64)> {
    match *chamfer_type {
        ChamferType::EqualDistance(d) => Ok((d, d)),
        ChamferType::TwoDistances(d1, d2) => Ok((d1, d2)),
        ChamferType::DistanceAngle(distance, angle) => {
            let face_angle = compute_face_angle(model, edge_id, face1_id, face2_id)?;
            Ok((
                distance,
                distance * (angle.sin() / (face_angle - angle).sin()),
            ))
        }
        ChamferType::Angle(angle) => {
            let face_angle = compute_face_angle(model, edge_id, face1_id, face2_id)?;
            if angle <= 0.0 || angle >= face_angle {
                return Err(OperationError::InvalidGeometry(format!(
                    "Chamfer angle {} rad must be in (0, {}) rad (dihedral)",
                    angle, face_angle
                )));
            }

            // Derive face1 width from the edge's arc length so the chamfer
            // scales with the feature instead of being a hardcoded constant.
            // 1/10 of edge length is a conservative default that keeps the
            // chamfer well within the adjacent faces for typical geometry.
            let mut edge = model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?
                .clone();
            let edge_length = edge
                .length(&model.curves, Tolerance::default())
                .map_err(|e| OperationError::NumericalError(format!("Edge length: {:?}", e)))?;
            if !edge_length.is_finite() || edge_length <= 0.0 {
                return Err(OperationError::FeatureTooSmall);
            }
            let distance1 = (edge_length * 0.1).max(Tolerance::default().distance() * 10.0);
            let denom = (face_angle - angle).sin();
            if denom.abs() < 1e-12 {
                return Err(OperationError::NumericalError(
                    "Degenerate chamfer triangle (face_angle − angle ≈ 0)".to_string(),
                ));
            }
            Ok((distance1, distance1 * angle.sin() / denom))
        }
    }
}

/// Create two-distance chamfer — the shared open-edge pipeline every
/// [`ChamferType`] funnels into (equal-distance is `d1 == d2`;
/// distance-angle / angle resolve their second distance first).
///
/// Pipeline: perpendicular rail offsets → #70 fillet-crossing planning
/// (analytic rail retrims onto an adjacent fillet's boundary, when a
/// chain endpoint terminates against a fillet cylinder) → ruled wall
/// surface → wall face + surgery → crossing cap swap (straight V-side
/// chord → exact plane×cylinder [`crate::primitives::curve::Ellipse`]
/// arc). See `operations::chamfer_fillet_crossing`.
#[allow(clippy::too_many_arguments)]
fn create_two_distance_chamfer(
    model: &mut BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    distance1: f64,
    distance2: f64,
    bevelled: &[EdgeId],
    miter_overrides: Option<&MiterOverrideMap>,
    partial_corner_vertices: &[VertexId],
) -> OperationResult<(FaceId, BlendEdgeSurgery)> {
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?
        .clone();

    let mut chamfer_data = compute_chamfer_offsets(
        model,
        &edge,
        edge_id,
        face1_id,
        face2_id,
        distance1,
        distance2,
        miter_overrides,
    )?;

    // #70 — fillet-crossing terminations. Detects chain endpoints that
    // terminate against an existing straight-spine cylindrical fillet,
    // retrims the rail endpoints onto the fillet's boundary curves
    // (mutating `chamfer_data` in place), and returns the planned
    // elliptical caps. Non-crossing endpoints are untouched; infeasible
    // crossings refuse typed (`BlendFailure::FilletCrossingInfeasible`)
    // before any model mutation.
    let crossing_plans = super::chamfer_fillet_crossing::plan_fillet_crossings(
        model,
        solid_id,
        edge_id,
        face1_id,
        face2_id,
        &mut chamfer_data.offset_points1,
        &mut chamfer_data.offset_points2,
        partial_corner_vertices,
    )?;
    run_bevel_to_end_faces(
        model,
        edge_id,
        [face1_id, face2_id],
        [distance1, distance2],
        bevelled,
        [
            &mut chamfer_data.offset_points1,
            &mut chamfer_data.offset_points2,
        ],
    )?;

    let chamfer_surface = create_ruled_chamfer_surface(model, &chamfer_data)?;
    let surface_id = model.surfaces.add(chamfer_surface);

    let (face_id, surgery) = create_chamfer_face(
        model,
        surface_id,
        edge_id,
        face1_id,
        face2_id,
        &chamfer_data,
    )?;

    // #70 — swap each planned crossing's straight V-side cap chord for
    // the exact wall-plane × fillet-cylinder elliptical arc. Must run
    // before `splice_blend_edge` consumes the surgery.
    super::chamfer_fillet_crossing::apply_crossing_caps(model, &surgery, &crossing_plans)?;

    Ok((face_id, surgery))
}

/// Resolve `(d_lat, d_cap)` distances for a closed-rim chamfer, where
/// `d_lat` is the axial pullback along the cylinder and `d_cap` is the
/// radial pullback on the cap face. Cylinder rims always have a π/2
/// dihedral between cap and lateral, which fixes the geometry for
/// `DistanceAngle` and `Angle` chamfer types.
///
/// Mapping of the four [`ChamferType`] variants:
///
///   * `EqualDistance(d)` → `(d, d)`.
///   * `TwoDistances(d1, d2)` — `d1` is the pullback on `face1`; we
///     route it to `d_lat` or `d_cap` depending on which face is the
///     cylinder.
///   * `DistanceAngle(d, a)` — by law of sines in the chamfer triangle
///     with a π/2 dihedral, the second distance is `d · tan(a)`. The
///     base distance `d` is on `face1` (same orientation convention as
///     [`setbacks`]).
///   * `Angle(a)` — the base distance defaults to one-tenth of the
///     edge arc-length (matching [`setbacks`]); the second
///     follows by `tan(a)` as above. For a closed rim
///     `edge_length = 2π·R`, so `Angle` typically requires a small
///     cylinder radius to keep `d_cap < R`.
fn chamfer_distances_for_closed_edge(
    model: &BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    chamfer_type: &ChamferType,
) -> OperationResult<(f64, f64)> {
    use crate::primitives::surface::Cylinder;
    use std::f64::consts::FRAC_PI_2;

    let face1 = model
        .faces
        .get(face1_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {face1_id} not found")))?;
    let face2 = model
        .faces
        .get(face2_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {face2_id} not found")))?;
    let surf1 = model.surfaces.get(face1.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface {} not found", face1.surface_id))
    })?;
    let surf2 = model.surfaces.get(face2.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface {} not found", face2.surface_id))
    })?;

    let face1_is_cylinder = surf1.as_any().downcast_ref::<Cylinder>().is_some();
    let face2_is_cylinder = surf2.as_any().downcast_ref::<Cylinder>().is_some();

    if face1_is_cylinder == face2_is_cylinder {
        // Either both faces are cylinders (impossible for a manifold
        // rim) or neither is — closed-edge chamfer only supports a
        // Plane–Cylinder pair in this slice.
        return Err(OperationError::NotImplemented(format!(
            "Closed-edge chamfer (edge {edge_id}) currently supports only \
             Plane–Cylinder rims (cylinder caps). Other rim topologies \
             (cone, torus, revolve seams) are tracked as follow-ups."
        )));
    }

    // `face1`'s distance is the user's `distance1` slot; route to
    // (d_lat, d_cap) per which face is the cylinder.
    let route = |d1_for_face1: f64, d2_for_face2: f64| -> (f64, f64) {
        if face1_is_cylinder {
            (d1_for_face1, d2_for_face2) // face1=lat, face2=cap
        } else {
            (d2_for_face2, d1_for_face1) // face1=cap, face2=lat → swap
        }
    };

    match chamfer_type {
        ChamferType::EqualDistance(d) => {
            if !d.is_finite() || *d <= 0.0 {
                return Err(OperationError::InvalidRadius(*d));
            }
            Ok((*d, *d))
        }
        ChamferType::TwoDistances(d1, d2) => {
            if !d1.is_finite() || *d1 <= 0.0 {
                return Err(OperationError::InvalidRadius(*d1));
            }
            if !d2.is_finite() || *d2 <= 0.0 {
                return Err(OperationError::InvalidRadius(*d2));
            }
            Ok(route(*d1, *d2))
        }
        ChamferType::DistanceAngle(d, angle) => {
            if !d.is_finite() || *d <= 0.0 {
                return Err(OperationError::InvalidRadius(*d));
            }
            if !angle.is_finite() || *angle <= 0.0 || *angle >= FRAC_PI_2 {
                return Err(OperationError::InvalidGeometry(format!(
                    "Chamfer angle {angle} rad must be in (0, π/2) rad for a \
                     cylinder-rim chamfer (dihedral = π/2)"
                )));
            }
            // π/2 dihedral: d2 = d * sin(a) / sin(π/2 − a) = d · tan(a).
            let d_other = *d * angle.tan();
            Ok(route(*d, d_other))
        }
        ChamferType::Angle(angle) => {
            if !angle.is_finite() || *angle <= 0.0 || *angle >= FRAC_PI_2 {
                return Err(OperationError::InvalidGeometry(format!(
                    "Chamfer angle {angle} rad must be in (0, π/2) rad for a \
                     cylinder-rim chamfer (dihedral = π/2)"
                )));
            }
            // Match `setbacks`' default: distance1 = 1/10
            // of the underlying edge's arc-length. For a closed rim
            // that's 2π·R / 10. We cannot reach `length()` without a
            // mutable handle to curves here, so derive it from the
            // cylinder radius directly.
            // `Edge::length` is `&mut self` (caches the result), so we
            // clone before measuring — chamfer_distances_for_closed_edge
            // borrows `model` immutably and must not mutate the store.
            let mut edge = model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?
                .clone();
            let edge_length = edge
                .length(&model.curves, Tolerance::default())
                .map_err(|e| OperationError::NumericalError(format!("Rim length: {:?}", e)))?;
            if !edge_length.is_finite() || edge_length <= 0.0 {
                return Err(OperationError::FeatureTooSmall);
            }
            let d1 = (edge_length * 0.1).max(Tolerance::default().distance() * 10.0);
            let d2 = d1 * angle.tan();
            Ok(route(d1, d2))
        }
    }
}

/// Build a cone-frustum chamfer that replaces a cylinder rim.
///
/// Mirrors `cylinder_rim_fillet` in `operations/fillet.rs`. The only
/// surface-level difference is the chamfer surface — a truncated cone
/// — versus the fillet's quarter-torus. Both produce the same loop
/// topology (lateral trim circle + cap trim circle + two seam
/// traversals), and both perform inline topology surgery (no
/// [`BlendEdgeSurgery`] is returned because the rim has no V0/V1 pair
/// to splice).
///
/// Returns `(blend_face_id, None)`. The `None` tells
/// [`update_adjacent_faces_for_chamfer`] to skip the open-edge splice.
#[allow(clippy::too_many_lines)] // mirrors cylinder_rim_fillet's structure for maintainability
/// Largest radial distance of any vertex on a face's OUTER loop, used to
/// gate a bore-rim chamfer so the growing hole can't reach the cap edge.
fn chamfer_face_outer_loop_max_radius(
    model: &BRepModel,
    face_id: FaceId,
    origin: Point3,
    axis: Vector3,
) -> f64 {
    let mut max_r = 0.0_f64;
    let Some(face) = model.faces.get(face_id) else {
        return max_r;
    };
    if let Some(l) = model.loops.get(face.outer_loop) {
        for &e in &l.edges {
            if let Some(ed) = model.edges.get(e) {
                for v in [ed.start_vertex, ed.end_vertex] {
                    if let Some(p) = model.vertices.get_position(v) {
                        let d = Point3::new(p[0], p[1], p[2]) - origin;
                        let radial = d - axis * d.dot(&axis);
                        max_r = max_r.max(radial.magnitude());
                    }
                }
            }
        }
    }
    max_r
}

fn create_closed_edge_chamfer(
    model: &mut BRepModel,
    rim_edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    d_lat: f64,
    d_cap: f64,
    tol: Tolerance,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    use crate::primitives::curve::{Arc, Line, ParameterRange};
    use crate::primitives::r#loop::{Loop, LoopType};
    use crate::primitives::surface::{Cone, Cylinder, Plane};
    use std::collections::HashMap;

    // ---------- step 0: identify cap (Plane) vs lateral (Cylinder). ----------
    let face1 = model
        .faces
        .get(face1_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {face1_id} not found")))?
        .clone();
    let face2 = model
        .faces
        .get(face2_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {face2_id} not found")))?
        .clone();
    let surf1 = model.surfaces.get(face1.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface {} not found", face1.surface_id))
    })?;
    let surf2 = model.surfaces.get(face2.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface {} not found", face2.surface_id))
    })?;

    let plane1 = surf1.as_any().downcast_ref::<Plane>();
    let cyl1 = surf1.as_any().downcast_ref::<Cylinder>();
    let plane2 = surf2.as_any().downcast_ref::<Plane>();
    let cyl2 = surf2.as_any().downcast_ref::<Cylinder>();

    let (cap_face_id, lat_face_id, plane, cylinder) = if let (Some(p), Some(c)) = (plane1, cyl2) {
        (face1_id, face2_id, *p, *c)
    } else if let (Some(c), Some(p)) = (cyl1, plane2) {
        (face2_id, face1_id, *p, *c)
    } else {
        return Err(OperationError::NotImplemented(format!(
            "Closed-edge chamfer (edge {rim_edge_id}) currently supports only \
             Plane–Cylinder rims (cylinder caps)."
        )));
    };

    let axis = cylinder.axis;
    let big_r = cylinder.radius;
    let origin = cylinder.origin;
    // θ = 0 of the chamfer is where the rim's seam vertex actually IS, not
    // the surface's stored `ref_dir`: a surface rebuilt by an earlier blend
    // (an R3 fillet at the cylinder's other end) carries a fresh ref_dir a
    // quarter turn from the seam, and the new seam, trim circles and cone
    // all landed off the existing seam ("edge lies 6.59 off face's Cylinder
    // surface"). The surface's ref_dir is only the fallback for a vertex on
    // the axis, which a rim of a finite-radius cylinder never has.
    let ref_dir = model
        .edges
        .get(rim_edge_id)
        .and_then(|e| model.vertices.get_position(e.start_vertex))
        .and_then(|p| {
            let r = Point3::new(p[0], p[1], p[2]) - origin;
            (r - axis * r.dot(&axis)).normalize().ok()
        })
        .unwrap_or(cylinder.ref_dir);
    // The wall is as tall as its face, not as its surface says: a boolean leaves
    // the uncut tool's limits on it.
    let (h_low, h_high) = face_axial_extent(model, lat_face_id, origin, axis).ok_or_else(|| {
        OperationError::InvalidGeometry("Lateral face has no vertices".to_string())
    })?;
    let height = h_high - h_low;

    // ---------- step 0b: rim sign. ----------
    // sign = +1 for the rim at the cylinder's HIGH axial end (h_high),
    //      = -1 for the rim at the LOW axial end (h_low).
    //
    // This must be derived from the rim's actual axial position, NOT from
    // `plane.normal.dot(&axis)`. A `Plane`'s stored `normal` is the raw
    // surface normal as constructed and is NOT guaranteed to be the
    // OUTWARD-oriented normal — face orientation is carried separately by
    // `FaceOrientation`. In particular `revolve` (and `revolve_meridian`)
    // stores BOTH the bottom (z = h_low) and the top (z = h_high) annular
    // cap planes with the SAME +axis normal, so the dot test mis-classifies
    // the bottom rim as a top rim and pulls the whole chamfer to the wrong
    // end of the cylinder (cap circle, lateral seam, and cone apex all land
    // off their host faces → "edge lies off surface" validation failure).
    //
    // The rim circle lies in the cap plane; project any rim vertex onto the
    // cylinder axis to recover its axial height and compare to the two
    // cylinder ends. Whichever end it coincides with fixes the sign
    // unambiguously, independent of how the cap surface was constructed.
    let sign: f64 = {
        let rim_v = model
            .edges
            .get(rim_edge_id)
            .map(|e| e.start_vertex)
            .ok_or_else(|| OperationError::InvalidGeometry("Rim edge not found".to_string()))?;
        let rim_pos = model.vertices.get_position(rim_v).ok_or_else(|| {
            OperationError::InvalidGeometry("Rim vertex position missing".to_string())
        })?;
        let h_rim = (Point3::new(rim_pos[0], rim_pos[1], rim_pos[2]) - origin).dot(&axis);
        if (h_rim - h_high).abs() <= (h_rim - h_low).abs() {
            1.0
        } else {
            -1.0
        }
    };

    // ---------- step 0c: outer vs bore rim. ----------
    // An annular cap (tube/washer/flange) carries the bore rim in one of
    // its inner loops. The two cases mirror radially: an outer rim pulls
    // the cap edge in to R−d_cap; a bore rim pushes the hole out to
    // R+d_cap, and the chamfer cone opens the other way (apex on the far
    // side of the cap).
    let (cap_loop_id, radial_out) = {
        let cap_face = model
            .faces
            .get(cap_face_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Cap face missing".to_string()))?;
        let has_rim = |lid| -> bool {
            model
                .loops
                .get(lid)
                .is_some_and(|l| l.edges.contains(&rim_edge_id))
        };
        if has_rim(cap_face.outer_loop) {
            (cap_face.outer_loop, 1.0_f64)
        } else if let Some(&inner) = cap_face.inner_loops.iter().find(|&&lid| has_rim(lid)) {
            (inner, -1.0_f64)
        } else {
            return Err(OperationError::InvalidGeometry(
                "Rim edge not found in cap loop".to_string(),
            ));
        }
    };
    let inner = radial_out < 0.0;
    // Cap circle radius after the chamfer: R−d_cap (outer) or R+d_cap (bore).
    let cap_r = big_r - radial_out * d_cap;

    // ---------- step 0d: geometric preconditions. ----------
    // d_lat < height keeps the shortened lateral cylinder non-degenerate
    // (both kinds). The radial gate differs: an outer rim's cap circle
    // must stay off the axis (d_cap < R); a bore rim's growing hole must
    // not reach the cap's outer edge.
    // AUDIT-H1: safety margins use the caller-supplied tolerance.
    let margin = tol.distance();
    if d_lat >= height - margin {
        return Err(OperationError::InvalidGeometry(format!(
            "Chamfer lateral distance {d_lat} is too large for cylinder rim: \
             exceeds available cylinder height ({height}); the lateral \
             surface would collapse."
        )));
    }
    if inner {
        let cap_outer_r = chamfer_face_outer_loop_max_radius(model, cap_face_id, origin, axis);
        if cap_r >= cap_outer_r - margin {
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer cap distance {d_cap} too large for bore rim: the chamfered \
                 bore (R+d_cap = {cap_r}) would reach the cap's outer edge ({cap_outer_r})."
            )));
        }
        if let Some(room) =
            bore_rim_room(model, rim_edge_id, &|_| 0.0).filter(|&r| d_cap >= r - margin)
        {
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer cap distance {d_cap} too large for bore rim: the widened circle \
                 (R+d_cap = {cap_r}) would run over the cap's edge or another hole in it; the \
                 largest size that fits is just under {room}."
            )));
        }
    } else if d_cap >= big_r - margin {
        return Err(OperationError::InvalidGeometry(format!(
            "Chamfer cap distance {d_cap} is too large for cylinder rim: must \
             be strictly less than the cylinder radius ({big_r}); the inner \
             cap circle would collapse to (or invert through) the axis."
        )));
    }

    let cap_h = if sign > 0.0 { h_high } else { h_low };
    let lat_seam_h = cap_h - sign * d_lat;

    let new_height_limits = if sign > 0.0 {
        [h_low, lat_seam_h]
    } else {
        [lat_seam_h, h_high]
    };

    // World-frame positions of the two new rim seam vertices.
    //   v_lat (= old rim seam vertex, repurposed) lives on the lateral
    //   cylinder at the new shorter height.
    //   v_cap (= newly created) lives on the cap at the reduced radius.
    let lat_seam_pos = origin + axis * lat_seam_h + ref_dir * big_r;
    let cap_seam_pos = origin + axis * cap_h + ref_dir * cap_r;

    // ---------- step 0d: cone geometry. ----------
    // Walking the chamfer line in (radial, axial) coordinates from
    // (big_r, lat_seam_h) toward (big_r - d_cap, cap_h), the line hits
    // the axis (r = 0) at axial height `cap_h + sign * h_a` where
    //   h_a = d_lat * (big_r - d_cap) / d_cap.
    // That intercept is the cone apex; the cone half-angle is
    // atan2(d_cap, d_lat) (cap pullback over axial pullback). The
    // cone's natural v-direction runs from the apex outward into the
    // cylinder; v = h_a coincides with the cap seam circle (smaller
    // radius), v = h_a + d_lat with the lateral seam circle (radius
    // = big_r).
    // `h_a` is the signed axial offset of the apex from the cap plane.
    // For an outer rim it is positive (apex beyond the cap, cone narrows
    // toward the axis); for a bore rim it is negative (apex on the far
    // side, cone widens away from the axis). `cone_v_*` are the unsigned
    // distances from the apex to each circle; for a bore rim the cap is
    // FARTHER than the lateral, so the v-ordering flips.
    let h_a = d_lat * cap_r / (radial_out * d_cap);
    let cone_apex = origin + axis * (cap_h + sign * h_a);
    let cone_axis = axis * (-sign) * radial_out;
    let cone_half_angle = (d_cap / d_lat).atan();
    let cone_v_cap = cap_r * d_lat / d_cap;
    let cone_v_lat = big_r * d_lat / d_cap;

    // ---------- step 1: snapshot the rim edge. ----------
    let rim_edge = model
        .edges
        .get(rim_edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Rim edge not found".to_string()))?
        .clone();
    if rim_edge.start_vertex != rim_edge.end_vertex {
        return Err(OperationError::InvalidGeometry(
            "Closed-edge chamfer invariant violated: rim edge is not a loop".to_string(),
        ));
    }
    let v_lat = rim_edge.start_vertex;

    // ---------- step 2: locate the cap and lateral loops. ----------
    let lat_loop_id = model
        .faces
        .get(lat_face_id)
        .map(|f| f.outer_loop)
        .ok_or_else(|| OperationError::InvalidGeometry("Lateral face missing".to_string()))?;
    // (cap_loop_id was resolved in step 0c — outer loop for an outer rim,
    // the matching inner loop for a bore rim.)

    // The lateral seam edge appears twice in the lateral loop (once
    // forward, once backward) — same "seamed face" pattern the fillet
    // uses. Find both occurrences so they can be replaced together
    // with a fresh shorter seam.
    let (rim_idx_in_lat, seam_edge_id, seam_idx_first, seam_idx_second) = {
        let lat_loop = model
            .loops
            .get(lat_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Lateral loop missing".to_string()))?;
        let mut counts: HashMap<EdgeId, Vec<usize>> = HashMap::new();
        for (i, &e) in lat_loop.edges.iter().enumerate() {
            counts.entry(e).or_default().push(i);
        }
        let mut rim_idx: Option<usize> = None;
        let mut seam_id: Option<EdgeId> = None;
        let mut seam_first: Option<usize> = None;
        let mut seam_second: Option<usize> = None;
        for (i, &e) in lat_loop.edges.iter().enumerate() {
            if e == rim_edge_id {
                rim_idx = Some(i);
                break;
            }
        }
        for (e, idxs) in &counts {
            if idxs.len() == 2 {
                seam_id = Some(*e);
                seam_first = Some(idxs[0]);
                seam_second = Some(idxs[1]);
                break;
            }
        }
        (
            rim_idx.ok_or_else(|| {
                OperationError::InvalidGeometry("Rim edge not found in lateral loop".to_string())
            })?,
            seam_id.ok_or_else(|| {
                OperationError::InvalidGeometry(
                    "Lateral seam edge not found (no duplicate edge in loop)".to_string(),
                )
            })?,
            seam_first.ok_or_else(|| {
                OperationError::InvalidGeometry("Seam first occurrence missing".to_string())
            })?,
            seam_second.ok_or_else(|| {
                OperationError::InvalidGeometry("Seam second occurrence missing".to_string())
            })?,
        )
    };

    let rim_runs_round = runs_round(model, rim_edge_id, axis, ref_dir)?;
    let seam_edge = model
        .edges
        .get(seam_edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Seam edge not found".to_string()))?
        .clone();

    // ---------- step 3: move v_lat to its shortened-rim position. ----------
    // Every edge that referenced v_lat (rim, seam) is being rewritten
    // in this same pass, so the move is safe.
    if !model
        .vertices
        .set_position(v_lat, lat_seam_pos.x, lat_seam_pos.y, lat_seam_pos.z)
    {
        return Err(OperationError::InvalidGeometry(format!(
            "Failed to move lateral seam vertex {v_lat} to new rim position"
        )));
    }

    // ---------- step 4: create v_cap at the reduced cap radius. ----------
    let tol = Tolerance::default().distance();
    let v_cap = model
        .vertices
        .add_or_find(cap_seam_pos.x, cap_seam_pos.y, cap_seam_pos.z, tol);

    // ---------- step 5: build the new curves. ----------
    // Cap and lateral trim circles run round the cylinder's axis, whichever way
    // the rim did: `rim_runs_round` puts that right in the loops' flags.
    // Each starts at the seam vertex, wherever the part is turned to.
    let mut cap_trim_circle = Arc::circle(origin + axis * cap_h, axis, cap_r)
        .map_err(|e| OperationError::NumericalError(format!("cap trim circle: {e}")))?;
    cap_trim_circle.x_axis = ref_dir;
    let mut lat_trim_circle = Arc::circle(origin + axis * lat_seam_h, axis, big_r)
        .map_err(|e| OperationError::NumericalError(format!("lat trim circle: {e}")))?;
    lat_trim_circle.x_axis = ref_dir;

    // Chamfer cross-section is a straight slant — a Line from the
    // lateral seam vertex to the cap seam vertex. (Fillet uses an Arc
    // here; that's the only surface-shape difference.)
    let cone_seam_line = Line::new(lat_seam_pos, cap_seam_pos);

    // New (shorter) lateral seam line. Vertex IDs are preserved; only
    // the position of v_lat has moved (step 3).
    let new_seam_start_pos = {
        let v = model.vertices.get(seam_edge.start_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry("Seam start vertex missing".to_string())
        })?;
        Point3::new(v.position[0], v.position[1], v.position[2])
    };
    let new_seam_end_pos = {
        let v = model.vertices.get(seam_edge.end_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry("Seam end vertex missing".to_string())
        })?;
        Point3::new(v.position[0], v.position[1], v.position[2])
    };
    let new_seam_line = Line::new(new_seam_start_pos, new_seam_end_pos);

    let cap_trim_curve_id = model.curves.add(Box::new(cap_trim_circle));
    let lat_trim_curve_id = model.curves.add(Box::new(lat_trim_circle));
    let cone_seam_curve_id = model.curves.add(Box::new(cone_seam_line));
    let new_seam_line_id = model.curves.add(Box::new(new_seam_line));

    // ---------- step 6: build the new edges. ----------
    // ParameterRange::new(0.0, 1.0) matches `Arc`'s and `Line`'s unit
    // parameterisation — same convention as the fillet path.
    // F7-α: rail/cap/seam edges thread the caller's tolerance so the
    // F7-δ sew pass can compare gaps against the same value the edge
    // was built with. `Tolerance::default().distance()` matches the
    // historical 1e-6 hardcode — no semantic change vs. pre-F7-α.
    let rail_tol = crate::math::Tolerance::default().distance();
    let cap_trim_edge_id = model.edges.add(Edge::new_with_tolerance(
        0,
        v_cap,
        v_cap,
        cap_trim_curve_id,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
        rail_tol,
    ));
    let lat_trim_edge_id = model.edges.add(Edge::new_with_tolerance(
        0,
        v_lat,
        v_lat,
        lat_trim_curve_id,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
        rail_tol,
    ));
    let cone_seam_edge_id = model.edges.add(Edge::new_with_tolerance(
        0,
        v_lat,
        v_cap,
        cone_seam_curve_id,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
        rail_tol,
    ));
    let new_seam_edge_id = model.edges.add(Edge::new_with_tolerance(
        0,
        seam_edge.start_vertex,
        seam_edge.end_vertex,
        new_seam_line_id,
        EdgeOrientation::Forward,
        ParameterRange::new(0.0, 1.0),
        rail_tol,
    ));

    // ---------- step 7: replace the rim slot in the cap loop. ----------
    // The cap loop is a single closed circle: it keeps its direction.
    let cap_orientation = {
        let cap_loop = model
            .loops
            .get(cap_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Cap loop missing".to_string()))?;
        let mut orient = None;
        for (i, &e) in cap_loop.edges.iter().enumerate() {
            if e == rim_edge_id {
                orient = Some(cap_loop.orientations[i]);
                break;
            }
        }
        orient.ok_or_else(|| {
            OperationError::InvalidGeometry("Rim edge not found in cap loop".to_string())
        })?
    };
    {
        let cap_loop = model
            .loops
            .get_mut(cap_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Cap loop missing (mut)".to_string()))?;
        for (i, edge) in cap_loop.edges.iter_mut().enumerate() {
            if *edge == rim_edge_id {
                *edge = cap_trim_edge_id;
                cap_loop.orientations[i] = cap_orientation == rim_runs_round;
                break;
            }
        }
    }

    // ---------- step 8: replace rim + both seam slots in lateral loop. ----------
    {
        let lat_loop = model.loops.get_mut(lat_loop_id).ok_or_else(|| {
            OperationError::InvalidGeometry("Lateral loop missing (mut)".to_string())
        })?;
        let rim_orient = lat_loop.orientations[rim_idx_in_lat] == rim_runs_round;
        let s1 = lat_loop.orientations[seam_idx_first];
        let s2 = lat_loop.orientations[seam_idx_second];
        lat_loop.edges[rim_idx_in_lat] = lat_trim_edge_id;
        lat_loop.orientations[rim_idx_in_lat] = rim_orient;
        lat_loop.edges[seam_idx_first] = new_seam_edge_id;
        lat_loop.orientations[seam_idx_first] = s1;
        lat_loop.edges[seam_idx_second] = new_seam_edge_id;
        lat_loop.orientations[seam_idx_second] = s2;
    }

    // ---------- step 9: shorten the lateral cylinder. ----------
    // On a surface of its own: other faces may lie on the old one.
    let new_height = new_height_limits[1] - new_height_limits[0];
    let new_origin = origin + axis * new_height_limits[0];
    let mut new_cylinder = Cylinder::new_finite(new_origin, axis, big_r, new_height)
        .map_err(|e| OperationError::NumericalError(format!("Shortened cylinder: {e}")))?;
    // Preserve the ORIGINAL cylinder's angular reference direction. The new
    // seam vertices (lat_seam_pos / cap_seam_pos in steps 3-4) and the cone
    // surface (step 10) were all placed using `ref_dir` for θ = 0. But
    // `Cylinder::new_finite` derives a FRESH ref_dir from `axis.perpendicular()`
    // — which for a +Z axis is NOT +X. If left default, the lateral surface's
    // θ = 0 generator would point in a different direction than where the seam
    // vertices were placed. On a SINGLE rim chamfer the seam vertices and the
    // shortened cylinder are not re-read together so the mismatch is latent;
    // but a SECOND closed-edge chamfer on the SAME cylinder (e.g. the opposite
    // rim) reads this surface's ref_dir to place its own seam vertex, landing
    // it at the wrong angle (≈ −90°) while the first chamfer's seam vertex is
    // still at θ = 0 — so the shared lateral seam edge cuts diagonally across
    // the cylinder ("edge lies off Cylinder surface"). Carrying ref_dir
    // forward keeps every chamfer's angular frame consistent.
    new_cylinder.ref_dir = ref_dir;
    let new_lat_surface = model.surfaces.add(Box::new(new_cylinder));
    model
        .faces
        .get_mut(lat_face_id)
        .ok_or_else(|| {
            OperationError::InvalidGeometry("Lateral face missing for surface swap".to_string())
        })?
        .surface_id = new_lat_surface;

    // ---------- step 10: build the cone surface + blend face. ----------
    // height_limits expects ascending [bottom, top]; for a bore rim the
    // cap distance exceeds the lateral distance, so order them.
    let (v_lo, v_hi) = if cone_v_cap <= cone_v_lat {
        (cone_v_cap, cone_v_lat)
    } else {
        (cone_v_lat, cone_v_cap)
    };
    let mut cone = Cone::truncated(cone_apex, cone_axis, cone_half_angle, v_lo, v_hi)
        .map_err(|e| OperationError::NumericalError(format!("Cone blend: {e}")))?;
    // Anchor u=0 to the cylinder's ref_dir so the cone's seam aligns
    // with the new lateral seam edge.
    cone.ref_dir = ref_dir;
    cone.angle_limits = Some([0.0, std::f64::consts::TAU]);
    // Outward is between the two faces' own outward directions at the seam,
    // whether the rim is raised (a boss's top, a hole's mouth) or hollow (a
    // boss's foot, a blind hole's floor).
    let (cap, wall) = if cap_face_id == face1_id {
        (&face1, &face2)
    } else {
        (&face2, &face1)
    };
    let outward = plane.normal * cap.orientation.sign() + ref_dir * wall.orientation.sign();
    let blend_orientation = orient_face_for_outward_at(&cone, outward, 0.0, 0.5 * (v_lo + v_hi))?;
    let cone_surface_id = model.surfaces.add(Box::new(cone));

    // Loop sequence — same convention as `cylinder_rim_fillet`:
    //   lat_trim forward, seam forward, cap_trim backward, seam backward.
    // The two trim circles are stored with cylinder-axis orientation
    // (CCW from +axis) and the seam line walks lat → cap forward.
    // Stored-edge orientations match the fillet exactly; the cone's
    // parametric chirality differs from the torus's, which the kernel
    // tolerates because `FaceOrientation::Forward` plus the loop's
    // closed cycle uniquely determines the boundary regardless of the
    // surface's natural normal direction.
    // Bore rim flips the lateral/cap slots (same as the fillet's inner
    // branch) because the lateral circle is now the FARTHER v boundary.
    let mut blend_loop = Loop::new(0, LoopType::Outer);
    if inner {
        // The seam runs lateral -> cap (`v_lat` to the cap vertex). After the
        // cap rim (closed at the cap vertex) the loop goes UP the seam (cap ->
        // lateral: reversed), back along the lateral rim, and DOWN the seam
        // (forward). Using it forward first broke the chain -- the loop
        // walked from the cap vertex onto an edge starting at the lateral
        // one -- and the face's (u, v) trim polygon self-intersected: a ray
        // near the seam passed straight through a concave hub fillet.
        blend_loop.add_edge(cap_trim_edge_id, true);
        blend_loop.add_edge(cone_seam_edge_id, false);
        blend_loop.add_edge(lat_trim_edge_id, false);
        blend_loop.add_edge(cone_seam_edge_id, true);
    } else {
        blend_loop.add_edge(lat_trim_edge_id, true);
        blend_loop.add_edge(cone_seam_edge_id, true);
        blend_loop.add_edge(cap_trim_edge_id, false);
        blend_loop.add_edge(cone_seam_edge_id, false);
    }
    let blend_loop_id = model.loops.add(blend_loop);

    let mut blend_face = Face::new(0, cone_surface_id, blend_loop_id, blend_orientation);
    blend_face.outer_loop = blend_loop_id;
    let blend_face_id = model.faces.add(blend_face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, blend_face_id);

    // ---------- step 11: cleanup. ----------
    // The original rim edge and old seam edge are no longer referenced
    // by any loop. Curves are append-only; the orphaned circle/line
    // curves remain in the curve store (same trade-off as the fillet).
    model.edges.remove(rim_edge_id);
    model.edges.remove(seam_edge_id);

    Ok((blend_face_id, None))
}

/// Data for chamfer computation
struct ChamferData {
    /// Points on first face offset curve
    offset_points1: Vec<Point3>,
    /// Points on second face offset curve
    offset_points2: Vec<Point3>,
    /// Parameter values along edge
    parameters: Vec<f64>,
    /// Normal directions on faces
    normals1: Vec<Vector3>,
    normals2: Vec<Vector3>,
}

/// Compute chamfer offset curves
fn compute_chamfer_offsets(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    distance1: f64,
    distance2: f64,
    miter_overrides: Option<&MiterOverrideMap>,
) -> OperationResult<ChamferData> {
    // Sample count for the offset trails. Ten intervals (eleven points) is the
    // historical figure and remains exact for a straight edge, whose trail is a
    // segment however coarsely it is sampled. A CURVED trail is only as good as
    // the interpolating rail built from these samples, so the curved branch
    // below refines until that rail reproduces the trail within tolerance —
    // see `REFINED_SAMPLE_CEILING`.
    const BASE_SAMPLES: usize = 10;
    /// Ceiling on the refinement doubling. 160 intervals resolve a full-turn
    /// trail to well inside the distance tolerance; a trail that still cannot
    /// be represented at that density is refused by name rather than shipped.
    const REFINED_SAMPLE_CEILING: usize = 160;

    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Curve not found".to_string()))?;

    // Each adjacent face traverses the shared edge in its own loop
    // direction. The chamfer offset on a face must lie IN that face's
    // plane and point INTO that face's interior (perpendicular to the
    // edge). The canonical right-hand-rule construction for
    // "in-face-inward perpendicular to edge" is `n × t_loop`, where
    // `t_loop` is the edge tangent oriented along the face's loop
    // traversal — NOT the curve's parameter direction. The two
    // adjacent faces always traverse the edge in opposite directions
    // in a closed manifold shell, so the resulting offset directions
    // are NOT colinear; both correctly point toward each face's
    // interior.
    //
    // Fix C: derive the loop-tangent SIGN from GEOMETRY, never the stored
    // loop-winding flag. Boolean Difference flips a tool face's normal to
    // `Backward` WITHOUT reversing its loop winding, so on tool-derived faces
    // the raw `edge_orientation_in_face` flag disagrees with the
    // (proven-correct) outward normal — the old `edge_dir_sign * loop_sign`
    // product then points the offset OUTSIDE the face polygon, putting the
    // chamfer surface outside the solid. `geometry_signed_edge_tangent` (the
    // shared Fix-A helper, also used by the fillet + classifier sites) returns
    // the edge tangent oriented CCW around the face's OUTWARD normal from an
    // edge-local face-membership test — robust for annular / holed / curved
    // faces alike. The loop-orientation sign is CONSTANT along the edge, so
    // resolve it ONCE at the midpoint here and apply it per sample below.
    //
    // Frame note: this function walks the CURVE tangent directly
    // (`edge_tangent = curve.tangent_at(t)`), whereas the helper's returned
    // tangent is built from `Edge::tangent_at` (= curve tangent ×
    // `edge.orientation.sign()`). Dotting the helper's geometry-correct loop
    // tangent against the raw curve tangent at the midpoint yields the sign
    // that maps THIS function's curve-tangent frame onto the loop direction,
    // absorbing the `edge.orientation` composition automatically. On a
    // consistent primitive face this reproduces `edge.orientation.sign() *
    // loop_sign` exactly (byte-identical convex path); on a boolean-Difference
    // tool face it corrects it.
    // The edge's OWN midpoint, not the carrier curve's: `edge_to_curve_parameter`
    // maps the edge's normalised parameter onto `Edge::param_range` (and reverses
    // it for a `Backward` edge). On an edge that is its own curve over [0, 1] this
    // is `0.5` unchanged; on a rim arc trimmed out of a full `Circle` by a boolean
    // it is the middle of the ARC, which is the only point where the face normals
    // and the loop-membership test below have anything to read.
    let mid_curve_param = edge.edge_to_curve_parameter(0.5);
    let mid_point = curve.point_at(mid_curve_param).map_err(|e| {
        OperationError::NumericalError(format!("Edge midpoint evaluation failed: {:?}", e))
    })?;
    let raw_mid_tangent = curve.tangent_at(mid_curve_param).map_err(|e| {
        OperationError::NumericalError(format!("Edge midpoint tangent failed: {:?}", e))
    })?;
    let mid_normal1 = face_normal_at_point(model, face1_id, &mid_point)?;
    let mid_normal2 = face_normal_at_point(model, face2_id, &mid_point)?;
    let t_geo1 = super::edge_classification::geometry_signed_edge_tangent(
        model,
        edge_id,
        face1_id,
        &mid_normal1,
        &mid_point,
    )?;
    let t_geo2 = super::edge_classification::geometry_signed_edge_tangent(
        model,
        edge_id,
        face2_id,
        &mid_normal2,
        &mid_point,
    )?;
    let face1_loop_sign = if t_geo1.dot(&raw_mid_tangent) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    let face2_loop_sign = if t_geo2.dot(&raw_mid_tangent) >= 0.0 {
        1.0
    } else {
        -1.0
    };

    // One station of both offset trails, at curve parameter `t`. Factored out
    // of the sampling loop so the curved branch can re-sample at a finer
    // density and can evaluate the TRUE trail between samples to measure the
    // interpolating rail against it. The arithmetic is the pre-fix loop body
    // verbatim, so a straight edge's samples are unchanged bit for bit.
    let sample_at = |t: f64| -> OperationResult<(Point3, Point3, Vector3, Vector3)> {
        // `t` is the EDGE's normalised parameter; the curve underneath may carry
        // far more than this edge. `edge_to_curve_parameter` maps [0, 1] onto
        // `Edge::param_range`, reversing it for a `Backward` edge, so the walk
        // covers the edge and nothing but the edge. Sampling `curve.point_at(t)`
        // directly (as this did) walks a boolean-trimmed rim arc's WHOLE circle
        // and builds a chamfer for material the edge does not span.
        //
        // The frame stays the raw CURVE tangent: `face1_loop_sign` /
        // `face2_loop_sign` were resolved against that same frame at the edge
        // midpoint above, so the composition is unchanged.
        let curve_param = edge.edge_to_curve_parameter(t);

        // Get point on edge
        let edge_point = curve.point_at(curve_param).map_err(|e| {
            OperationError::NumericalError(format!("Edge evaluation failed: {:?}", e))
        })?;

        // Get edge tangent at this parameter
        let edge_tangent = curve
            .tangent_at(curve_param)
            .map_err(|e| OperationError::NumericalError(format!("Edge tangent failed: {:?}", e)))?;

        // Get face normals at edge point
        let face_normal1 = face_normal_at_point(model, face1_id, &edge_point)?;
        let face_normal2 = face_normal_at_point(model, face2_id, &edge_point)?;

        // Orient this sample's curve tangent along each face's loop
        // direction. The loop-orientation sign was resolved once from
        // geometry at the edge midpoint above (constant along the edge);
        // apply it directly to the per-sample curve tangent.
        let t_loop1 = edge_tangent * face1_loop_sign;
        let t_loop2 = edge_tangent * face2_loop_sign;

        let offset_dir1 = face_normal1.cross(&t_loop1).normalize().map_err(|e| {
            OperationError::NumericalError(format!(
                "Offset direction normalization failed: {:?}",
                e
            ))
        })?;
        let offset_dir2 = face_normal2.cross(&t_loop2).normalize().map_err(|e| {
            OperationError::NumericalError(format!(
                "Offset direction normalization failed: {:?}",
                e
            ))
        })?;

        Ok((
            edge_point + offset_dir1 * distance1,
            edge_point + offset_dir2 * distance2,
            face_normal1,
            face_normal2,
        ))
    };

    let fill = |intervals: usize| -> OperationResult<ChamferData> {
        let mut filled = ChamferData {
            offset_points1: Vec::with_capacity(intervals + 1),
            offset_points2: Vec::with_capacity(intervals + 1),
            parameters: Vec::with_capacity(intervals + 1),
            normals1: Vec::with_capacity(intervals + 1),
            normals2: Vec::with_capacity(intervals + 1),
        };
        for i in 0..=intervals {
            let t = i as f64 / intervals as f64;
            let (p1, p2, n1, n2) = sample_at(t)?;
            filled.parameters.push(t);
            filled.offset_points1.push(p1);
            filled.offset_points2.push(p2);
            filled.normals1.push(n1);
            filled.normals2.push(n2);
        }
        Ok(filled)
    };

    let mut data = fill(BASE_SAMPLES)?;

    let tolerance = crate::math::Tolerance::default().distance();

    // A trail whose first and last samples COINCIDE is closed, and a closed
    // trail has no chord: `rail_is_straight` cannot measure anything against a
    // zero-length direction, and `build_rail_curve`'s straight branch would
    // mint a zero-length `Line` as the face's carrier surface rail under an
    // eleven-point boundary — the loop off its face at full scale, the very
    // defect this operation exists to prevent, wearing the shape of a
    // successful chamfer.
    //
    // `sample_at` now walks `Edge::param_range`, so an offset trail can only
    // close when the edge's own two ends land within tolerance of each other.
    // The kernel does not know WHY that happened — a seam-less rim walked over
    // its curve's whole period is one way, but such a rim normally routes to
    // `create_closed_edge_chamfer` long before reaching here, so a degenerate
    // or sub-tolerance-short edge is at least as likely. Report the
    // MEASUREMENT (sample count, chord, tolerance) and name both readings
    // rather than asserting a cause the measurement does not establish.
    for (side, points) in [(1, &data.offset_points1), (2, &data.offset_points2)] {
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer edge {edge_id}: offset trail {side} produced no samples"
            )));
        };
        let chord = first.distance(last);
        if chord <= tolerance {
            return Err(OperationError::NotImplemented(format!(
                concat!(
                    "Chamfer edge {}: the offset trail on face {} closes on itself, ",
                    "so it has no chord to build a rail along. Measured: {} samples, ",
                    "whose first and last stand {} apart, at or under the {} distance ",
                    "tolerance. Two readings fit that measurement and this operation ",
                    "cannot tell them apart: the edge may span its curve's whole ",
                    "period (a seam-less closed rim, which normally routes to the ",
                    "closed-edge pipeline before reaching here), or it may be ",
                    "degenerate — shorter than the tolerance, or carrying a corrupt ",
                    "parameter range. Chamfering it through the open-edge path is not ",
                    "implemented."
                ),
                edge_id,
                if side == 1 { face1_id } else { face2_id },
                points.len(),
                chord,
                tolerance
            )));
        }
    }

    // A straight edge's offset trails are segments: the interpolating rail
    // through eleven collinear samples IS the segment, so nothing is gained by
    // refining and the historical sample set is kept untouched.
    //
    // A CURVED trail is a different matter. The chamfer face's surface and its
    // boundary are both built from these samples (`create_ruled_chamfer_surface`
    // / `create_offset_curve`), so an under-sampled trail yields a rail that
    // bows off the adjacent face it is supposed to trim — at eleven samples a
    // 90° arc of r=10 misses its own cylinder by 3.9e-6 mm, which the kernel's
    // result validation rejects, correctly. Refine until the rail reproduces
    // the trail at the sample MIDPOINTS, or refuse.
    //
    // The midpoint residual is a PROXY, not a bound: it is where a cubic
    // interpolant of a smooth trail is worst, but nothing here proves the true
    // maximum lies at a midpoint, and on a trail with structure finer than the
    // sample spacing it does not. Read the loop as "the rail agrees with the
    // trail everywhere it is checked", not as a certified error bound.
    let mut intervals = BASE_SAMPLES;
    while !rail_is_straight(&data.offset_points1) || !rail_is_straight(&data.offset_points2) {
        let mut worst = 0.0_f64;
        for side in 0..2 {
            let points = if side == 0 {
                &data.offset_points1
            } else {
                &data.offset_points2
            };
            if rail_is_straight(points) {
                continue;
            }
            let rail = interpolate_rail(points)?;
            for i in 0..intervals {
                // Uniform parameterisation: sample `i` sits at `u = i/n` on the
                // rail, so a midpoint of the sample grid is a midpoint of the
                // rail's own parameter domain.
                let t = (i as f64 + 0.5) / intervals as f64;
                let (p1, p2, _, _) = sample_at(t)?;
                let truth = if side == 0 { p1 } else { p2 };
                let fitted = rail.point_at(t).map_err(|e| {
                    OperationError::NumericalError(format!(
                        "Chamfer rail evaluation at t={t} failed: {:?}",
                        e
                    ))
                })?;
                worst = worst.max(truth.distance(&fitted));
            }
        }
        if worst <= tolerance {
            break;
        }
        if intervals >= REFINED_SAMPLE_CEILING {
            return Err(OperationError::NotImplemented(format!(
                "Chamfer edge {edge_id}: the curved offset trail is still {worst} \
                 from its interpolating rail at {intervals} intervals (tolerance \
                 {tolerance}). The chamfer face's surface and its boundary are \
                 both that rail, so shipping it would mean a face whose loop is \
                 not on it; edges this sharply curved relative to the setback are \
                 not implemented."
            )));
        }
        intervals *= 2;
        data = fill(intervals)?;
    }

    // Chamfer-β — apply corner-miter overrides on the cap-side offset
    // endpoints (V0 end at index 0 and V1 end at the last index), then
    // re-interpolate intermediate samples linearly between the
    // possibly-overridden endpoints. The pre-override interior samples
    // already lie on a straight line (planar adjacent face × straight
    // edge × constant offset direction), so replacing a single endpoint
    // would leave the trim curve off the planar chamfer surface. Linear
    // re-interp keeps the trim curve flush with the surface.
    if let Some(map) = miter_overrides {
        // Straightness is read from the RAW perpendicular-offset polylines,
        // BEFORE any override moves an endpoint: a moved endpoint changes the
        // chord the samples are measured against, so classifying afterwards
        // could report a straight rail as curved (or the reverse) purely
        // because of the override.
        let rail1_was_straight = rail_is_straight(&data.offset_points1);
        let rail2_was_straight = rail_is_straight(&data.offset_points2);

        // Sample index 0 is the EDGE's parameter t = 0, which is its
        // `start_vertex` by definition — `edge_to_curve_parameter` already
        // absorbed `Edge::orientation` when the trails were filled, so no
        // second orientation test belongs here. (Before the trails honoured
        // `param_range`, index 0 was the CURVE's t = 0 and this mapping had to
        // undo the orientation; on a `Backward` edge it then disagreed with
        // `create_chamfer_face`, which pairs `offset_points*[0]` with
        // `edge.start_vertex` unconditionally.)
        let v_at_t0 = edge.start_vertex;
        let v_at_t1 = edge.end_vertex;

        let mut face1_overridden = false;
        let mut face2_overridden = false;

        if let Some(p) = map.get(&MiterKey {
            edge: edge_id,
            vertex: v_at_t0,
            face: face1_id,
        }) {
            data.offset_points1[0] = *p;
            face1_overridden = true;
        }
        if let Some(p) = map.get(&MiterKey {
            edge: edge_id,
            vertex: v_at_t1,
            face: face1_id,
        }) {
            let last = data.offset_points1.len() - 1;
            data.offset_points1[last] = *p;
            face1_overridden = true;
        }
        if let Some(p) = map.get(&MiterKey {
            edge: edge_id,
            vertex: v_at_t0,
            face: face2_id,
        }) {
            data.offset_points2[0] = *p;
            face2_overridden = true;
        }
        if let Some(p) = map.get(&MiterKey {
            edge: edge_id,
            vertex: v_at_t1,
            face: face2_id,
        }) {
            let last = data.offset_points2.len() - 1;
            data.offset_points2[last] = *p;
            face2_overridden = true;
        }

        // Re-interpolate interior samples linearly between the
        // (possibly-overridden) endpoints. Only touches the sequences
        // that had at least one endpoint overridden; unaffected edges
        // keep their raw perpendicular-offset polyline.
        //
        // The linear re-interp is only sound on a rail that was ALREADY
        // straight: it replaces every interior sample with a point on the
        // endpoint chord, which on a curved rail would discard the curvature
        // the chamfer surface and its boundary are both built from — the exact
        // flattening this operation now refuses everywhere else. A mitered
        // corner on a curved edge needs the offset trail re-solved against the
        // neighbour's chamfer plane, not chorded; until that exists the kernel
        // refuses by name rather than shipping a flattened rail.
        if face1_overridden {
            if !rail1_was_straight {
                return Err(OperationError::NotImplemented(format!(
                    concat!(
                        "Chamfer edge {}: corner-miter override on the CURVED offset ",
                        "rail of face {}. Re-interpolating that rail between the ",
                        "mitered endpoints would flatten it to a chord and pull the ",
                        "chamfer boundary off its own surface; mitered corners on ",
                        "curved edges are not implemented."
                    ),
                    edge_id, face1_id
                )));
            }
            let last = data.offset_points1.len() - 1;
            if last >= 2 {
                let p0 = data.offset_points1[0];
                let pn = data.offset_points1[last];
                for i in 1..last {
                    let t = i as f64 / last as f64;
                    data.offset_points1[i] = p0 + (pn - p0) * t;
                }
            }
        }
        if face2_overridden {
            if !rail2_was_straight {
                return Err(OperationError::NotImplemented(format!(
                    concat!(
                        "Chamfer edge {}: corner-miter override on the CURVED offset ",
                        "rail of face {}. Re-interpolating that rail between the ",
                        "mitered endpoints would flatten it to a chord and pull the ",
                        "chamfer boundary off its own surface; mitered corners on ",
                        "curved edges are not implemented."
                    ),
                    edge_id, face2_id
                )));
            }
            let last = data.offset_points2.len() - 1;
            if last >= 2 {
                let p0 = data.offset_points2[0];
                let pn = data.offset_points2[last];
                for i in 1..last {
                    let t = i as f64 / last as f64;
                    data.offset_points2[i] = p0 + (pn - p0) * t;
                }
            }
        }
    }

    Ok(data)
}

/// Does every sampled offset point lie on the chord between the first and the
/// last one — i.e. is this rail a straight segment?
///
/// A chamfer rail is straight exactly when the chamfered edge is: every sample
/// is the same rigid offset applied to a collinear point set, so the measured
/// deviation on a box edge is at the rounding floor (~1e-16). A curved edge's
/// rail leaves its chord by the offset trail's sagitta — a fraction of the
/// radius, millimetres on any real part. There is no band between those two
/// populations, so the kernel's distance tolerance separates them cleanly.
///
/// This is what keeps every straight-edge chamfer BIT-identical across the
/// curved-rail fix: the straight branch of both consumers is the pre-fix code
/// verbatim.
///
/// **There is a same-named sibling in
/// [`super::chamfer_fillet_crossing`] (`chamfer_fillet_crossing.rs:196-213`)
/// and the two are NOT interchangeable — do not consolidate them.** That one
/// takes an explicit `tol`, skips fewer than three samples, and returns
/// `false` on a degenerate chord, because its caller slides a rail endpoint
/// along the rail's carrier LINE and must refuse when no line exists. This one
/// answers "may the carrier be a `Line` at all", where a degenerate chord is a
/// separate condition its caller rejects before asking (see the closed-trail
/// refusal in [`compute_chamfer_offsets`]) — which is why the branch below is
/// unreachable from production and exists only to keep this function total.
fn rail_is_straight(points: &[Point3]) -> bool {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        // Fewer than one point cannot bend; an empty rail is rejected by the
        // callers on its own terms.
        return true;
    };
    let chord = *last - *first;
    let chord_len_sq = chord.dot(&chord);
    if chord_len_sq <= 0.0 {
        // Degenerate chord — a closed or point-like rail. Unreachable from the
        // chamfer pipeline: `compute_chamfer_offsets` refuses a closed trail
        // (`NotImplemented`) before any consumer classifies it, precisely
        // because answering "straight" here would let `build_rail_curve` mint
        // a zero-length `Line` as a face's carrier surface. Kept so the
        // predicate is total for a direct caller, never as a live branch.
        return true;
    }
    let tol = crate::math::Tolerance::default().distance();
    points.iter().all(|p| {
        let t = ((*p - *first).dot(&chord) / chord_len_sq).clamp(0.0, 1.0);
        (*p - (*first + chord * t)).magnitude() <= tol
    })
}

/// The interpolating NURBS through EVERY sampled offset point of one rail.
///
/// Degree 3 (dropping to `n − 1` when fewer than four samples survive), global
/// interpolation (Piegl & Tiller A9.1 via
/// [`crate::math::nurbs::interpolate_nurbs_curve`]) — not
/// `NurbsCurve::fit_to_points`, which places the data points as CONTROL points
/// and therefore only touches the endpoints.
///
/// **Uniform parameterisation, deliberately.** `compute_chamfer_offsets` samples
/// the edge at uniform curve parameters `t = i/10` and offsets each of those
/// samples onto both adjacent faces, so `offset_points1[i]` and
/// `offset_points2[i]` are the two ends of the chamfer's cross-section at ONE
/// edge station. Interpolating both rails at the same uniform parameters keeps
/// them paired, so every ruling of [`RuledSurface`] is a real cross-section. A
/// chord-length parameterisation would desynchronise the rails wherever they
/// curve differently and skew the rulings.
///
/// Called from BOTH [`create_ruled_chamfer_surface`] (the face's carrier
/// surface) and [`create_offset_curve`] (the face's boundary) on the same
/// sample array, so the two agree bit for bit and the boundary lies on the
/// surface by construction rather than by luck.
fn interpolate_rail(points: &[Point3]) -> OperationResult<crate::primitives::curve::NurbsCurve> {
    use crate::math::nurbs::{interpolate_nurbs_curve, ParameterizationType};

    let degree = 3.min(points.len().saturating_sub(1));
    let fitted =
        interpolate_nurbs_curve(points, degree, ParameterizationType::Uniform).map_err(|e| {
            OperationError::NotImplemented(format!(
                "Chamfer of a curved edge whose {} sampled offset points admit no \
                 degree-{degree} interpolating curve ({e}). The chamfer face's \
                 surface and its boundary must be the SAME curve; the kernel \
                 refuses rather than substituting a chord the boundary would then \
                 float off.",
                points.len()
            ))
        })?;

    crate::primitives::curve::NurbsCurve::new(
        fitted.degree,
        fitted.control_points,
        fitted.weights,
        fitted.knots.to_vec(),
    )
    .map_err(|e| {
        OperationError::NumericalError(format!("chamfer rail curve construction failed: {e:?}"))
    })
}

/// Check the convention that the chamfer face's BOUNDARY curves and its
/// carrier surface's RAILS are the same geometry.
///
/// Only the curved case is checkable by identity: there the boundary and the
/// rail are both `interpolate_rail` over the same slice, so their control
/// points must agree exactly (same inputs, same code, no tolerance involved).
/// In the straight case the rail is a `Line` and the boundary is the
/// `fit_to_points` curve over collinear samples — different representations of
/// the same segment, so identity is the wrong question and the endpoints are
/// compared instead.
///
/// Cost is a control-point walk (tens of points) once per chamfer face.
fn verify_boundary_matches_rails(
    model: &BRepModel,
    surface_id: u32,
    boundary1: u32,
    boundary2: u32,
) -> OperationResult<()> {
    use crate::primitives::curve::NurbsCurve;
    use crate::primitives::surface::RuledSurface;

    let Some(surface) = model.surfaces.get(surface_id) else {
        return Err(OperationError::InvalidGeometry(format!(
            "Chamfer surface {surface_id} not found"
        )));
    };
    // Only the ruled chamfer surface makes this claim; a caller that supplied
    // some other carrier is outside this convention and is left alone.
    let Some(ruled) = surface.as_any().downcast_ref::<RuledSurface>() else {
        return Ok(());
    };

    for (side, rail, boundary_id) in [
        (1u8, &ruled.curve1, boundary1),
        (2u8, &ruled.curve2, boundary2),
    ] {
        let Some(rail_nurbs) = rail.as_any().downcast_ref::<NurbsCurve>() else {
            // Straight rail: representations differ by design (see above).
            continue;
        };
        let Some(boundary) = model.curves.get(boundary_id) else {
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer boundary curve {boundary_id} not found"
            )));
        };
        let Some(boundary_nurbs) = boundary.as_any().downcast_ref::<NurbsCurve>() else {
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer face boundary {side} is a {} while its carrier rail is \
                 an interpolated curve; the loop would not lie on the face",
                boundary.type_name()
            )));
        };
        if boundary_nurbs.degree != rail_nurbs.degree
            || boundary_nurbs.control_points != rail_nurbs.control_points
        {
            // Name the FIRST disagreement. Equal counts with different
            // positions is the likely shape — a boundary built by a different
            // fit over the same samples — and a bare count comparison would
            // read as though nothing were wrong.
            let first_diff = boundary_nurbs
                .control_points
                .iter()
                .zip(rail_nurbs.control_points.iter())
                .position(|(b, r)| b != r);
            let where_ = match first_diff {
                Some(i) => format!(
                    "; they first differ at control point {i}: boundary {:?} vs \
                     rail {:?}",
                    boundary_nurbs.control_points[i], rail_nurbs.control_points[i]
                ),
                None => String::new(),
            };
            return Err(OperationError::InvalidGeometry(format!(
                "Chamfer face boundary {side} is not its own carrier rail: \
                 boundary is degree {} over {} control points, rail is degree \
                 {} over {}{where_}. The two must be the identical \
                 interpolation of the identical offset samples, or the face's \
                 loop does not lie on the face.",
                boundary_nurbs.degree,
                boundary_nurbs.control_points.len(),
                rail_nurbs.degree,
                rail_nurbs.control_points.len()
            )));
        }
    }

    Ok(())
}

/// One rail of the chamfer surface, from its sampled offset points.
///
/// Straight rail → the endpoint [`Line`](crate::primitives::curve::Line), which
/// is what every pre-fix chamfer built and what keeps straight-edge results
/// bit-identical. Curved rail → the interpolating curve through every sample.
fn build_rail_curve(points: &[Point3]) -> OperationResult<Box<dyn Curve>> {
    use crate::primitives::curve::Line;

    let first = *points.first().ok_or_else(|| {
        OperationError::InvalidGeometry("Chamfer offset rail is empty".to_string())
    })?;
    let last = *points.last().ok_or_else(|| {
        OperationError::InvalidGeometry("Chamfer offset rail is empty".to_string())
    })?;

    if rail_is_straight(points) {
        Ok(Box::new(Line::new(first, last)))
    } else {
        Ok(Box::new(interpolate_rail(points)?))
    }
}

/// Create a RuledSurface for the chamfer face, interpolating between the two
/// offset curves.
///
/// Each rail is built by [`build_rail_curve`] from the SAME sample array
/// [`create_offset_curve`] threads the face's boundary through. Before this,
/// the rails were `Line::new(first, last)` unconditionally: on a curved edge
/// that discarded the nine interior samples, and the boundary — fitted through
/// all eleven — then bowed off its own carrier surface by the offset trail's
/// sagitta (up to the edge's radius). The face's loop was not on the face.
fn create_ruled_chamfer_surface(
    _model: &mut BRepModel,
    data: &ChamferData,
) -> OperationResult<Box<dyn Surface>> {
    use crate::primitives::surface::RuledSurface;

    if data.offset_points1.is_empty() || data.offset_points2.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "Chamfer offset curves are empty".to_string(),
        ));
    }

    let curve1 = build_rail_curve(&data.offset_points1)?;
    let curve2 = build_rail_curve(&data.offset_points2)?;

    Ok(Box::new(RuledSurface::new(curve1, curve2)))
}

/// G5 — decide the chamfer face's [`FaceOrientation`] from the two
/// adjacent faces' outward normals at the edge midpoint (`n1`, `n2`).
/// `n1`/`n2` are `None` when [`get_face_oriented_normal`] failed to
/// resolve that face's normal (e.g. a missing vertex, or a surface
/// evaluation failure at the sample point).
///
/// Every degenerate path returns the operation's typed error, naming
/// the offending edge/faces, instead of guessing
/// `FaceOrientation::Forward`:
///
/// - either adjacent normal is unavailable (`n1`/`n2` is `None`);
/// - the outward target `n1 + n2` cancels (near-180° dihedral, where
///   the two faces' outward normals are anti-parallel);
/// - [`orient_face_for_outward`] itself fails (e.g. the chamfer's own
///   ruled surface has a degenerate normal at its parametric
///   midpoint).
///
/// Pre-G5 all three cases silently fell back to `Forward` — the exact
/// default that produced CHAMFER-MULTIEDGE-VOLUME (a non-right
/// dihedral's bevel normal pointing inward, over-reporting removed
/// volume ~22× once mass properties started routing through the
/// mesh). Factored out of [`create_chamfer_face`] so the decision is
/// unit-testable without constructing a real degenerate B-Rep edge —
/// the `1e-20` magnitude gate demands `n1`/`n2` be anti-parallel to
/// within ~1e-10 rad, which is not reliably reachable through public
/// construction ops without also tripping other tolerance guards
/// (minimum feature size, vertex welding) first.
fn chamfer_face_orientation(
    surface: &dyn Surface,
    n1: Option<Vector3>,
    n2: Option<Vector3>,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
) -> OperationResult<FaceOrientation> {
    let target = match (n1, n2) {
        (Some(n1), Some(n2)) => n1 + n2,
        _ => {
            return Err(OperationError::NumericalError(format!(
                "chamfer face orientation at edge {edge_id}: outward normal unavailable for \
                 face {face1_id} or face {face2_id}; refusing to default to Forward orientation"
            )));
        }
    };
    if target.magnitude_squared() <= 1e-20 {
        return Err(OperationError::NumericalError(format!(
            "chamfer face orientation at edge {edge_id} (faces {face1_id}, {face2_id}) is \
             degenerate: adjacent outward normals cancel (near-180\u{b0} dihedral); refusing \
             to default to Forward orientation, which previously caused \
             CHAMFER-MULTIEDGE-VOLUME (~22x volume misreport)"
        )));
    }
    orient_face_for_outward(surface, target)
}

/// Create chamfer face with boundaries.
///
/// Returns `(face_id, surgery)` — the surgery captures every new
/// vertex/edge/face ID needed by `update_adjacent_faces_for_chamfer`
/// to splice F1, F2, F3, F4 around the new chamfer face.
#[allow(clippy::expect_used)] // offset_points{1,2} non-empty: is_empty() guard at fn entry
fn create_chamfer_face(
    model: &mut BRepModel,
    surface_id: u32,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    data: &ChamferData,
) -> OperationResult<(FaceId, BlendEdgeSurgery)> {
    // Capture original edge endpoints up-front; they're consumed by
    // the surgery and are needed before any mutable borrows.
    let (original_v0, original_v1) = {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
        (edge.start_vertex, edge.end_vertex)
    };

    // Validate chamfer data has non-empty offset point sequences.
    // Upstream `compute_chamfer_offsets` always populates these via a
    // `for i in 0..=num_samples` loop, but we guard here defensively
    // since `create_chamfer_face` is callable independently.
    if data.offset_points1.is_empty() || data.offset_points2.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "Chamfer offset point sequences must be non-empty".to_string(),
        ));
    }

    // Create offset edge curves — the face's BOUNDARY.
    //
    // Boundary/rail identity is held BY CONVENTION, not by construction: this
    // function and `create_ruled_chamfer_surface` are separate calls that each
    // run `interpolate_rail` over the same `data.offset_points*` slice and rely
    // on it being deterministic. Nothing in the types enforces that the surface
    // passed in as `surface_id` was built from the same samples — a future
    // caller that recomputes, retrims or reorders them between the two calls
    // would silently reopen exactly the defect this pairing closes (the loop
    // off its own face). So the convention is checked, once, here.
    let offset_curve1 = create_offset_curve(model, &data.offset_points1)?;
    let offset_curve2 = create_offset_curve(model, &data.offset_points2)?;
    verify_boundary_matches_rails(model, surface_id, offset_curve1, offset_curve2)?;

    // Capture last-point references once; validated non-empty above.
    let last1 = data
        .offset_points1
        .last()
        .expect("offset_points1 non-empty: validated above");
    let last2 = data
        .offset_points2
        .last()
        .expect("offset_points2 non-empty: validated above");

    // Create vertices at ends. Naming aligns with the surgery contract:
    //   v_t1_start = chamfer-vertex on F1 near V0
    //   v_t1_end   = chamfer-vertex on F1 near V1
    //   v_t2_start = chamfer-vertex on F2 near V0
    //   v_t2_end   = chamfer-vertex on F2 near V1
    //
    // Chamfer-α — switched from `add` to `add_or_find` so the V-side
    // offset endpoints from sibling chamfer faces meeting at a 3-edge
    // corner dedup to the same VertexId. For single-edge or two-edge
    // non-corner chamfers no other chamfer face's offset point sits at
    // the same position, so `add_or_find` returns a fresh id — same
    // observable behaviour as the legacy `add`. Mirrors fillet.rs
    // (lines 4525-4543) where the F5-α corner closure relies on
    // identical dedup.
    let dedup_tol = Tolerance::default().distance();
    let v_t1_start = model.vertices.add_or_find(
        data.offset_points1[0].x,
        data.offset_points1[0].y,
        data.offset_points1[0].z,
        dedup_tol,
    );
    let v_t1_end = model
        .vertices
        .add_or_find(last1.x, last1.y, last1.z, dedup_tol);
    let v_t2_start = model.vertices.add_or_find(
        data.offset_points2[0].x,
        data.offset_points2[0].y,
        data.offset_points2[0].z,
        dedup_tol,
    );
    let v_t2_end = model
        .vertices
        .add_or_find(last2.x, last2.y, last2.z, dedup_tol);

    // Trim edge on F1: start = v_t1_start, end = v_t1_end, Forward.
    // F7-α: rail tolerance threaded explicitly; value matches
    // `NORMAL_TOLERANCE.distance()` so no semantic change.
    let rail_tol = crate::math::Tolerance::default().distance();
    let trim1 = Edge::new_with_tolerance_auto_range(
        0,
        v_t1_start,
        v_t1_end,
        offset_curve1,
        EdgeOrientation::Forward,
        rail_tol,
    );
    let trim1_edge = model.edges.add(trim1);

    // Cap edge at V1: v_t1_end → v_t2_end. The straight-line cap is a
    // chord across the chamfer cross-section at V1.
    let cap_v1_edge = create_straight_edge(model, v_t1_end, v_t2_end)?;

    // Trim edge on F2: start = v_t2_start, end = v_t2_end, Forward —
    // same orientation contract as trim1 / fillet's trim2. Loop
    // traversal at this site is reversed (`add_edge(_, false)` below),
    // so the rectangular boundary still walks
    //   v_t1_start → v_t1_end → v_t2_end → v_t2_start → v_t1_start.
    let trim2 = Edge::new_with_tolerance_auto_range(
        0,
        v_t2_start,
        v_t2_end,
        offset_curve2,
        EdgeOrientation::Forward,
        rail_tol,
    );
    let trim2_edge = model.edges.add(trim2);

    // Cap edge at V0: v_t2_start → v_t1_start.
    let cap_v0_edge = create_straight_edge(model, v_t2_start, v_t1_start)?;

    // Create loop. Traversal:
    //   trim1 fwd: v_t1_start → v_t1_end
    //   cap_v1 fwd: v_t1_end → v_t2_end
    //   trim2 rev: v_t2_end → v_t2_start
    //   cap_v0 fwd: v_t2_start → v_t1_start
    let mut chamfer_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
    chamfer_loop.add_edge(trim1_edge, true);
    chamfer_loop.add_edge(cap_v1_edge, true);
    chamfer_loop.add_edge(trim2_edge, false);
    chamfer_loop.add_edge(cap_v0_edge, true);
    let loop_id = model.loops.add(chamfer_loop);

    // Orientation: pick the FaceOrientation whose oriented outward normal
    // points away from the solid material. The geometric outward target is
    // the sum of the two adjacent faces' outward normals at the edge
    // midpoint (n1 + n2): it points out of the dihedral for a convex edge
    // and into the open notch for a reflex edge — in both cases the side the
    // chamfer's exposed bevel must face.
    //
    // Previously this was hardcoded `FaceOrientation::Forward`, relying on the
    // `create_ruled_chamfer_surface` u × v normal plus `orientation.sign()`
    // workarounds in the *analytical* mass-properties divergence integral.
    // That path is no longer the volume source — `compute_solid_mass_
    // properties` always routes through the mesh — so the bevel's intrinsic
    // normal pointing inward for non-right dihedrals (e.g. a 108° pentagon
    // edge) made the tessellation render it inverted, over-reporting removed
    // volume ~22× (CHAMFER-MULTIEDGE-VOLUME). Orienting outward at
    // construction, like every other blend face, fixes the mesh volume;
    // reflex behaviour is preserved because n1 + n2 already flips into the
    // notch there.
    //
    // G5 — every degenerate path here (missing vertex/normal, n1 + n2
    // cancelling near a 180° dihedral, or `orient_face_for_outward` itself
    // failing) used to fall back to `FaceOrientation::Forward` silently —
    // the exact default that produced CHAMFER-MULTIEDGE-VOLUME. None of
    // them guess anymore: `chamfer_face_orientation` returns the typed
    // error, naming the edge/faces, instead.
    let (n1, n2) = match (
        model.vertices.get(original_v0).map(|v| v.position),
        model.vertices.get(original_v1).map(|v| v.position),
    ) {
        (Some(a), Some(b)) => {
            let mid = Point3::new(
                0.5 * (a[0] + b[0]),
                0.5 * (a[1] + b[1]),
                0.5 * (a[2] + b[2]),
            );
            (
                get_face_oriented_normal(model, face1_id, &mid).ok(),
                get_face_oriented_normal(model, face2_id, &mid).ok(),
            )
        }
        _ => (None, None),
    };
    let surface_ref = model.surfaces.get(surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "chamfer surface {surface_id} missing while orienting the face at edge {edge_id}"
        ))
    })?;
    let orientation = chamfer_face_orientation(surface_ref, n1, n2, edge_id, face1_id, face2_id)?;
    let face = Face::new(0, surface_id, loop_id, orientation);
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    let surgery = BlendEdgeSurgery {
        original_edge: edge_id,
        original_v0,
        original_v1,
        face1: face1_id,
        face2: face2_id,
        trim1_edge,
        trim2_edge,
        trim1_curve: offset_curve1,
        trim2_curve: offset_curve2,
        cap_v0_edge,
        cap_v1_edge,
        v_t1_start,
        v_t1_end,
        v_t2_start,
        v_t2_end,
        // Chamfer-α — default both flags to `false`. The caller in
        // [`chamfer_edges`] overwrites them after this surgery is
        // built, stamping `true` on any endpoint that is a
        // Chamfer-α-admissible degree-3 convex planar uniform-offset
        // corner (see [`identify_chamfer_corners`]). With the flag
        // set, `splice_blend_edge` leaves the corner vertex alive
        // and skips third-face cap insertion at that endpoint;
        // [`apply_planar_chamfer_cap`] takes over both
        // responsibilities post-splice. For non-corner endpoints
        // (single-edge / two-edge non-corner / closed-edge rim
        // chamfers) the flag stays `false` and the legacy V-side
        // splice runs unchanged.
        original_v0_corner_shared: false,
        original_v1_corner_shared: false,
    };

    Ok((face_id, surgery))
}

/// Create an offset curve through a sequence of sample points — the chamfer
/// face's BOUNDARY on one adjacent face.
///
/// Two points → exact `Line`.
///
/// Three or more, straight rail → the historical `fit_to_points` curve. On
/// collinear samples that curve is exactly the segment, so it lies on the
/// `Line` rail [`build_rail_curve`] gives the surface; leaving this branch
/// untouched is what keeps every straight-edge chamfer bit-identical.
///
/// Three or more, curved rail → [`interpolate_rail`], the SAME curve
/// [`create_ruled_chamfer_surface`] uses as that side's rail. Identical inputs,
/// identical construction, so the boundary lies on the carrier surface exactly
/// — where `fit_to_points` (data points as CONTROL points, hence
/// approximating) left the boundary off the very surface it bounds: measured
/// 4.1e-2 mm off a r=10 cylinder for a 90° arc at eleven samples, which the
/// kernel's own result validation rejects.
fn create_offset_curve(model: &mut BRepModel, points: &[Point3]) -> OperationResult<u32> {
    use crate::primitives::curve::{Line, NurbsCurve};

    let first = points.first().ok_or_else(|| {
        OperationError::InvalidGeometry("Offset curve requires at least one point".to_string())
    })?;

    if points.len() < 2 {
        return Err(OperationError::InvalidGeometry(
            "Offset curve requires at least two points".to_string(),
        ));
    }

    if points.len() == 2 {
        let last = points.last().ok_or_else(|| {
            OperationError::InvalidGeometry("Offset curve requires at least two points".to_string())
        })?;
        let line = Line::new(*first, *last);
        return Ok(model.curves.add(Box::new(line)));
    }

    // 3+ points on a CURVED rail: the interpolating curve, shared with the
    // carrier surface's rail.
    if !rail_is_straight(points) {
        return Ok(model.curves.add(Box::new(interpolate_rail(points)?)));
    }

    // 3+ collinear points: fit a clamped NURBS curve. Tolerance is
    // informational for `fit_to_points`; we pass the kernel default.
    let tolerance = crate::math::Tolerance::default();
    let nurbs = NurbsCurve::fit_to_points(points, 3, tolerance.distance())
        .map_err(|e| OperationError::NumericalError(format!("offset curve fit failed: {:?}", e)))?;
    Ok(model.curves.add(Box::new(nurbs)))
}

/// Create straight edge between vertices
fn create_straight_edge(
    model: &mut BRepModel,
    start: VertexId,
    end: VertexId,
) -> OperationResult<EdgeId> {
    use crate::primitives::curve::Line;

    let start_vertex = model
        .vertices
        .get(start)
        .ok_or_else(|| OperationError::InvalidGeometry("Start vertex not found".to_string()))?;
    let end_vertex = model
        .vertices
        .get(end)
        .ok_or_else(|| OperationError::InvalidGeometry("End vertex not found".to_string()))?;

    let line = Line::new(
        Point3::from(start_vertex.position),
        Point3::from(end_vertex.position),
    );
    let curve_id = model.curves.add(Box::new(line));

    // F7-α: cap/connector edges thread the kernel default tolerance
    // explicitly. Value matches the historical 1e-6 — no semantic
    // change for any existing chamfer test.
    let edge = Edge::new_with_tolerance_auto_range(
        0, // Will be assigned by store
        start,
        end,
        curve_id,
        EdgeOrientation::Forward,
        crate::math::Tolerance::default().distance(),
    );
    let edge_id = model.edges.add(edge);

    Ok(edge_id)
}

/// Assign persistent-id lineage to a chamfer's output faces (#11, slice 40-E).
///
/// Mirrors `fillet::assign_fillet_pids`. Each bevel face derives from its source
/// EDGE via [`Role::ChamferBevel`]; the edge identity derives (via
/// [`BRepModel::blend_edge_source_pid`]) from the two faces it bordered, ordered
/// by PID, so the bevel PID is stable across a setback MOULD and distinct per
/// edge. `chamfer_faces[0..selected_edges.len()]` are the per-edge bevels (one
/// pushed per edge, in order); anything beyond is a corner cap and takes a
/// deterministic [`Role::Generic`] PID from the host solid PID + an ordinal. The
/// re-trimmed neighbour faces keep their FaceId and pre-chamfer PID — a
/// mate/label anchored to a chamfered-and-adjacent face survives.
fn assign_chamfer_pids(
    model: &mut BRepModel,
    solid_id: SolidId,
    selected_edges: &[EdgeId],
    edge_face_map: &HashMap<EdgeId, (FaceId, FaceId)>,
    chamfer_faces: &[FaceId],
) {
    use crate::primitives::persistent_id::{PersistentId, Role};

    let n_bevels = selected_edges.len().min(chamfer_faces.len());
    for (i, &edge_id) in selected_edges.iter().enumerate().take(n_bevels) {
        let bevel_face = chamfer_faces[i];
        let edge_pid = match edge_face_map.get(&edge_id) {
            Some(&(fa, fb)) => model.blend_edge_source_pid(fa, fb),
            None => {
                let seed = model.next_root_seed(&format!("chamfer_edge:{edge_id}"));
                PersistentId::root(&seed)
            }
        };
        let fpid = PersistentId::derive(
            &[edge_pid],
            "chamfer_edges",
            &Role::ChamferBevel {
                source_edge_pid: edge_pid,
            },
        );
        model.set_face_pid(bevel_face, fpid);
    }

    // Corner cap faces (indices >= n_bevels): no single source edge.
    let solid_pid = model.solid_pid(solid_id).unwrap_or_else(|| {
        let seed = model.next_root_seed("chamfer_solid");
        PersistentId::root(&seed)
    });
    let mut ordinal = 0u32;
    for &f in chamfer_faces.iter().skip(n_bevels) {
        if model.face_pid(f).is_some() {
            continue;
        }
        let role = Role::Generic {
            source_pid: solid_pid,
            label: format!("chamfer_corner{ordinal}"),
        };
        let fpid = PersistentId::derive(&[solid_pid], "chamfer_edges", &role);
        model.set_face_pid(f, fpid);
        ordinal += 1;
    }
}

/// Re-stitch the topology around freshly created chamfer faces.
///
/// Two-step pass:
/// 1. Add every new chamfer face to the solid's outer shell so it
///    participates in shell traversal (face-list, validation, etc.).
/// 2. For each chamfer, run [`splice_blend_edge`] to:
///    - Replace the original edge `E` in F1's loop with `trim1` and
///      re-vertex F1's V0/V1 neighbours onto `v_t1_start`/`v_t1_end`.
///    - Symmetrically splice F2 with `trim2`.
///    - Insert `cap_v0` into F3 (the third face at V0) and `cap_v1`
///      into F4 (the third face at V1).
///    - Remove the now-orphaned original edge and original V0/V1
///      vertices from the model.
///
/// Mirrors `fillet::update_adjacent_faces`; the surgery helper is
/// shared in `super::edge_blend_topology`.
fn update_adjacent_faces_for_chamfer(
    model: &mut BRepModel,
    solid_id: SolidId,
    chamfer_faces: &[FaceId],
    surgeries: &[BlendEdgeSurgery],
) -> OperationResult<()> {
    // Step 1 — register chamfer faces with the outer shell.
    let shell_id = {
        let solid = model.solids.get(solid_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!("Solid {} not found", solid_id))
        })?;
        solid.outer_shell
    };
    {
        let shell = model.shells.get_mut(shell_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!("Outer shell {} not found", shell_id))
        })?;
        for &face_id in chamfer_faces {
            shell.add_face(face_id);
        }
    }

    // Step 2 — splice each blend edge.
    for surgery in surgeries {
        splice_blend_edge(model, solid_id, surgery)?;
    }

    Ok(())
}

/// Chamfer-α corner record.
///
/// One entry per degree-3 convex planar uniform-offset corner that
/// passes [`identify_chamfer_corners`]'s admissibility gates. Built
/// pre-surgery (when adjacent-face normals and the original vertex
/// position are still well-defined) and consumed post-surgery by
/// [`handle_chamfer_vertices`] / [`apply_planar_chamfer_cap`].
#[derive(Debug, Clone)]
struct ChamferCorner {
    /// Original corner vertex id. Preserved across surgery because the
    /// caller stamps `original_v*_corner_shared = true` on every
    /// incident `BlendEdgeSurgery`.
    vertex_id: VertexId,
    /// Pre-surgery corner position. Used by
    /// [`find_cap_edge_at_vertex_for_chamfer`] to locate the V-side cap
    /// edge on each chamfer face by endpoint proximity.
    position: Point3,
    /// Indices into the caller's `selected_edges` / `chamfer_faces`
    /// slices — the N chamfer faces incident to this corner. N ≥ 3,
    /// with N=3 the degree-3 box-corner case (Chamfer-α) and N ≥ 4
    /// the polyhedral apex case (Chamfer-β).
    edge_indices: Vec<usize>,
    /// Outward direction at the corner (sum of the three adjacent
    /// original face normals, normalised). Drives the planar-cap
    /// orientation via [`orient_face_for_outward`].
    outward: Vector3,
    /// Convexity classification of the corner — `ConvexCorner { degree }`
    /// for an ordinary protruding corner, `ConcaveCorner { degree }` for a
    /// re-entrant (pocket) corner (Task #82 Slice 1). Used ONLY to label
    /// this corner's typed error variants honestly; it never steers the cap
    /// geometry, which is convexity-agnostic (the planar cap's outward
    /// orientation is fixed by `outward`). See
    /// [`classify_planar_corner_kind`].
    kind: BlendVertexKind,
}

/// Collection of admissible Chamfer-α corners + a `VertexId` set for
/// O(1) lookup by [`chamfer_edges`] when stamping
/// `original_v*_corner_shared` flags on each `BlendEdgeSurgery`.
#[derive(Debug, Default)]
struct ChamferCornerSet {
    corners: Vec<ChamferCorner>,
    corner_ids: HashSet<VertexId>,
}

impl ChamferCornerSet {
    fn is_corner(&self, v: VertexId) -> bool {
        self.corner_ids.contains(&v)
    }
}

/// Chamfer-α — true iff every per-edge offset is a single value
/// (`ChamferType::EqualDistance`).
///
/// `TwoDistances`, `DistanceAngle`, and `Angle` modes are deferred to
/// Chamfer-β.5. The kernel still emits the per-edge chamfer faces in
/// those modes — the cap synthesis pass simply skips them.
fn chamfer_offsets_uniform(options: &ChamferOptions) -> bool {
    matches!(options.chamfer_type, ChamferType::EqualDistance(_))
}

/// Chamfer-α/β — true iff every adjacent original face around the
/// corner vertex (gathered via [`get_adjacent_faces`] for each of the
/// N ≥ 3 incident chamfered edges) carries a `Plane` surface.
/// Cylinder / sphere / NURBS-adjacent corners are deferred to
/// Chamfer-δ.
fn corner_adjacent_faces_planar(model: &BRepModel, adjacent_face_ids: &[FaceId]) -> bool {
    for &fid in adjacent_face_ids {
        let Some(face) = model.faces.get(fid) else {
            return false;
        };
        let Some(surface) = model.surfaces.get(face.surface_id) else {
            return false;
        };
        if surface
            .as_any()
            .downcast_ref::<crate::primitives::surface::Plane>()
            .is_none()
        {
            return false;
        }
    }
    true
}

/// Chamfer-α — sum the three adjacent face normals evaluated at the
/// corner position, then normalise.
///
/// For a convex 3-edge corner on a planar-faced solid the three
/// outward face normals span ℝ³ and their sum points strictly outward.
/// The function returns a unit vector or surfaces the underlying
/// normalisation failure as `NumericalError`.
pub(crate) fn compute_corner_outward_normal(
    model: &BRepModel,
    vertex_position: Point3,
    adjacent_face_ids: &[FaceId],
) -> OperationResult<Vector3> {
    let mut sum = Vector3::new(0.0, 0.0, 0.0);
    for &fid in adjacent_face_ids {
        let n = face_normal_at_point(model, fid, &vertex_position)?;
        sum = sum + n;
    }
    sum.normalize().map_err(|e| {
        OperationError::NumericalError(format!(
            "Chamfer corner outward normal degenerate (faces' normals cancel): {:?}",
            e
        ))
    })
}

/// Chamfer-α — planar-cap admissibility test: every adjacent face
/// normal agrees in sign with the candidate outward direction
/// (`n_i · outward > 0`).
///
/// NOTE (Task #82 Slice 1): despite the historical name this does NOT
/// isolate *convex* corners. `outward` is the normalised sum of the
/// adjacent face normals, so for three mutually-orthogonal planar faces
/// `n_i · outward = 1 > 0` holds for a re-entrant (concave) corner just
/// as it does for a protruding (convex) one — the test admits BOTH, and
/// that is intentional: the planar corner cap is convexity-agnostic
/// (`apply_planar_chamfer_cap` orients the cap purely from `outward`, which
/// already points into free space for either sign). What this gate really
/// rejects is a genuine mixed-sign "cliff" neighbourhood where some
/// adjacent normal points back across the corner (`n_i · outward <= 0`).
/// The authoritative convex/concave split is made by
/// [`classify_planar_corner_kind`] (used only for honest error labelling)
/// and, upstream, by `blend_graph::classify_vertex_kind` in the lifecycle
/// pre-flight.
fn is_convex_corner(
    model: &BRepModel,
    vertex_position: Point3,
    adjacent_face_ids: &[FaceId],
    outward: Vector3,
) -> OperationResult<bool> {
    for &fid in adjacent_face_ids {
        let n = face_normal_at_point(model, fid, &vertex_position)?;
        if n.dot(&outward) <= 0.0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Task #82 Slice 1 — classify an admissible planar corner as convex or
/// concave for HONEST typed-error reporting.
///
/// [`is_convex_corner`] cannot tell the two apart (all adjacent face
/// normals agree with their own sum in BOTH cases), so a corner that has
/// passed that gate is disambiguated here by its outgoing edge tangents.
/// At a CONVEX corner the incident edges run into the solid, opposite the
/// outward face-normal sum (`Σ tᵢ · outward < 0`); at a re-entrant CONCAVE
/// corner they border the removed pocket and run along it
/// (`Σ tᵢ · outward > 0`). Degenerate / unreadable tangents fall back to
/// `ConvexCorner`, preserving the pre-#82 label.
///
/// The returned kind is threaded into the corner's typed error variants
/// (`apply_planar_chamfer_cap`, the surgery-lookup failures in
/// [`handle_chamfer_vertices`]) so a refusal names the corner's TRUE
/// convexity rather than a hardcoded `ConvexCorner`. It never influences
/// the synthesized cap geometry.
fn classify_planar_corner_kind(
    model: &BRepModel,
    vertex_id: VertexId,
    edge_ids: &[EdgeId],
    outward: Vector3,
) -> BlendVertexKind {
    let degree = edge_ids.len();
    let mut tangent_sum = Vector3::new(0.0, 0.0, 0.0);
    for &eid in edge_ids {
        match unit_dir_from_vertex(model, eid, vertex_id) {
            Ok(t) => tangent_sum = tangent_sum + t,
            Err(_) => return BlendVertexKind::ConvexCorner { degree },
        }
    }
    if tangent_sum.dot(&outward) > 0.0 {
        BlendVertexKind::ConcaveCorner { degree }
    } else {
        BlendVertexKind::ConvexCorner { degree }
    }
}

/// Chamfer-β — pre-surgery corner detection.
///
/// Walks every vertex incident to two or more selected chamfer edges
/// and admits the degree-N (N ≥ 3) convex planar uniform-offset
/// subset. Builds a [`ChamferCornerSet`] consumed in two places:
///
/// 1. By [`chamfer_edges`] immediately after each `create_edge_chamfer`
///    call to stamp `original_v*_corner_shared = true` on the matching
///    `BlendEdgeSurgery` — this suppresses the legacy V-side cap
///    insertion + corner-vertex removal in `splice_blend_edge`.
/// 2. By [`handle_chamfer_vertices`] post-splice to emit a planar
///    N-gon cap face per qualifying corner.
///
/// Two distinct gates are applied:
///
/// 1. **`corner_ids` (V-retention gate)** — populated for *every*
///    degree-≥3 vertex where three or more selected chamfer edges
///    meet, regardless of offset uniformity or face planarity. This
///    drives `original_v*_corner_shared` stamping on the
///    `BlendEdgeSurgery` so `splice_blend_edge` leaves V alive: at
///    an N-edge corner the second through Nth splices would
///    otherwise look up V (already removed by the first splice) and
///    fail with `BlendEdgeSurgery original_v0 N missing from model`.
/// 2. **`corners` (cap-emit gate)** — additionally requires uniform
///    offsets (`EqualDistance(d)` with `distance1 == distance2`),
///    N planar adjacent faces, and a convex corner. Non-cap-emit
///    modes leave V alive but skip cap synthesis (Chamfer-β.5 /
///    γ / δ).
fn identify_chamfer_corners(
    model: &BRepModel,
    solid_id: SolidId,
    selected_edges: &[EdgeId],
    options: &ChamferOptions,
) -> OperationResult<ChamferCornerSet> {
    let cap_synthesis_enabled = chamfer_offsets_uniform(options);

    // Vertex → indices into `selected_edges` of incident chamfered edges.
    let mut vertex_incidence: BTreeMap<VertexId, Vec<usize>> = BTreeMap::new();
    for (idx, &edge_id) in selected_edges.iter().enumerate() {
        let edge = model.edges.get(edge_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "Chamfer edge {} missing during corner detection",
                edge_id
            ))
        })?;
        vertex_incidence
            .entry(edge.start_vertex)
            .or_default()
            .push(idx);
        vertex_incidence
            .entry(edge.end_vertex)
            .or_default()
            .push(idx);
    }

    let mut corners: Vec<ChamferCorner> = Vec::new();
    let mut corner_ids: HashSet<VertexId> = HashSet::new();

    for (vertex_id, edge_indices) in &vertex_incidence {
        // CF-β.4 — partial-mixed admission gate. The default Chamfer-β
        // gate requires N ≥ 3 chamfered edges at V before treating V
        // as a corner. CF-β extends that: if V is already recorded in
        // `blended_vertices` with the opposite kind (fillet), the
        // dispatch hook in `handle_chamfer_vertices` routes to
        // `mixed_kind_corner_cap::synthesize_mixed_kind_corner_cap`
        // which assembles a heterogeneous cap (current chamfer rims
        // + prior fillet rims). The synthesizer needs only ≥ 1
        // chamfer edge at V from the current call; the prior fillet
        // call contributed the remaining cap edges.
        let has_prior_fillet = model
            .solids
            .get(solid_id)
            .and_then(|s| s.vertex_blend_set(*vertex_id))
            .map(|set| set.contains(crate::primitives::solid::BlendKind::Fillet))
            .unwrap_or(false);

        // Vertices with 1 or 2 incident selected edges *and* no prior
        // opposite-kind blend never need V-retention — `splice_blend_edge`
        // handles them correctly via the default `corner_shared = false`
        // path.
        if edge_indices.len() < 3 && !has_prior_fillet {
            continue;
        }

        // V-retention gate fires for every degree-≥3 vertex AND every
        // partial-mixed V. The splice ordering means the second of N
        // splices crashes if it can't find V; flagging V as corner-
        // shared on all incident surgeries keeps it alive across the
        // entire splice pass — even at partial-mixed corners where
        // the current chamfer call only selects 1 or 2 of V's edges.
        corner_ids.insert(*vertex_id);

        // Cap-emit gates from here on. Non-uniform / non-planar /
        // non-convex / non-coplanar corners leave V alive (above)
        // but skip cap synthesis — the shell carries a deliberate
        // N-sided hole until the matching later slice fills it.
        if !cap_synthesis_enabled {
            continue;
        }

        // CF-β.4 partial-mixed corner — bypass the same-kind
        // adjacent-face-count, planarity, and convexity gates: those
        // checks duplicate (and are stricter than) the synthesizer's
        // own coplanarity/orientation logic in
        // `synthesize_mixed_kind_corner_cap`. Push a `ChamferCorner`
        // with the current chamfer edges only; the dispatch hook in
        // `handle_chamfer_vertices` (CF-β.3.4) detects
        // `has_prior_fillet` and routes the heterogeneous cap loop
        // assembly to the synthesizer.
        if has_prior_fillet {
            let vertex = match model.vertices.get(*vertex_id) {
                Some(v) => v,
                None => continue,
            };
            let position = Point3::new(vertex.position[0], vertex.position[1], vertex.position[2]);
            // Outward normal from the V-incident adjacent original
            // faces (subset of the full corner umbrella; for a convex
            // manifold corner the subset normals point consistently
            // outward).
            let mut adjacent_set: BTreeSet<FaceId> = BTreeSet::new();
            for &eidx in edge_indices {
                let (f1, f2) = get_adjacent_faces(model, solid_id, selected_edges[eidx])?;
                adjacent_set.insert(f1);
                adjacent_set.insert(f2);
            }
            let adjacent_face_ids: Vec<FaceId> = adjacent_set.into_iter().collect();
            let outward = match compute_corner_outward_normal(model, position, &adjacent_face_ids) {
                Ok(v) => v,
                Err(_) => continue,
            };
            // Partial-mixed (fillet∪chamfer) corner. Its heterogeneous cap is
            // built by the mixed-kind synthesizer, not `apply_planar_chamfer_cap`;
            // keep the pre-#82 `ConvexCorner` label on this corner's error
            // variants (the true kind is Mixed, which `classify_planar_corner_kind`
            // does not model — labelling it Concave would be a new, different
            // untruth). Byte-identical behaviour on the mixed-kind path.
            let kind = BlendVertexKind::ConvexCorner {
                degree: edge_indices.len(),
            };
            corners.push(ChamferCorner {
                vertex_id: *vertex_id,
                position,
                edge_indices: edge_indices.clone(),
                outward,
                kind,
            });
            continue;
        }

        // Collect the unique adjacent original faces around V. For a
        // convex degree-N manifold corner each pair of consecutive
        // incident edges shares exactly one adjacent face, so the
        // adjacent face count equals the edge count. Mismatch
        // indicates a non-manifold neighbourhood (e.g. two of the
        // chamfered edges share both their adjacent faces — a
        // degenerate fold) — defer.
        let mut adjacent_set: BTreeSet<FaceId> = BTreeSet::new();
        for &eidx in edge_indices {
            let (f1, f2) = get_adjacent_faces(model, solid_id, selected_edges[eidx])?;
            adjacent_set.insert(f1);
            adjacent_set.insert(f2);
        }
        if adjacent_set.len() != edge_indices.len() {
            continue;
        }
        let adjacent_face_ids: Vec<FaceId> = adjacent_set.into_iter().collect();

        // Planarity gate — Chamfer-δ handles curved-adjacent corners.
        if !corner_adjacent_faces_planar(model, &adjacent_face_ids) {
            continue;
        }

        // Corner position from the pre-surgery vertex store.
        let vertex = match model.vertices.get(*vertex_id) {
            Some(v) => v,
            None => continue,
        };
        let position = Point3::new(vertex.position[0], vertex.position[1], vertex.position[2]);

        // Outward normal + convexity gate (Chamfer-γ handles concave).
        let outward = match compute_corner_outward_normal(model, position, &adjacent_face_ids) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !is_convex_corner(model, position, &adjacent_face_ids, outward)? {
            continue;
        }

        // Honest convex/concave classification for this corner's typed
        // error variants (Task #82 Slice 1). Never steers cap geometry.
        let corner_edge_ids: Vec<EdgeId> =
            edge_indices.iter().map(|&ei| selected_edges[ei]).collect();
        let kind = classify_planar_corner_kind(model, *vertex_id, &corner_edge_ids, outward);

        // edge_indices is the vertex's chamfered-edge incidence list
        // (length N ≥ 3, gated above).
        corners.push(ChamferCorner {
            vertex_id: *vertex_id,
            position,
            edge_indices: edge_indices.clone(),
            outward,
            kind,
        });
    }

    Ok(ChamferCornerSet {
        corners,
        corner_ids,
    })
}

/// Chamfer-β — keyed override for a single chamfer offset endpoint.
///
/// One entry per `(chamfered edge, shared corner vertex, shared adjacent
/// face)` triple where N ≥ 4 corner mitering needs to replace the raw
/// perpendicular-in-face offset with the mitered position. After the
/// override fires, adjacent chamfer faces' cap endpoints on the shared
/// face are coincident → the `add_or_find` dedup in [`create_chamfer_face`]
/// unifies them into a single `VertexId` → the N cap edges form a closed
/// polygon → the planar n-gon cap synthesis runs to completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MiterKey {
    edge: EdgeId,
    vertex: VertexId,
    face: FaceId,
}

/// Chamfer-β — table of per-(edge, vertex, face) miter overrides.
///
/// Empty for degree-3 corners (the legacy box-corner path relies on
/// natural perpendicular-offset coincidence by cube symmetry and is
/// left untouched to keep `chamfer_three_edge_corner_box_emits_planar_cap`
/// green). Empty for every non-corner chamfer call as well.
type MiterOverrideMap = HashMap<MiterKey, Point3>;

/// Chamfer-β — walk an N-edge convex corner in cyclic order around V.
///
/// Returns a `Vec<(edge_id, shared_face_with_next)>` of length N in
/// face-umbrella traversal order, where `shared_face_with_next[i]` is
/// the face that `edge[i]` and `edge[(i+1) % N]` both bound at V.
///
/// Returns `None` if the umbrella fails to close after N steps (non-
/// manifold neighbourhood). The caller leaves miter overrides empty
/// for that corner and the downstream cap-polygon walker surfaces a
/// typed [`BlendFailure::TopologyViolation`].
fn cyclic_order_at_corner(
    model: &BRepModel,
    solid_id: SolidId,
    corner: &ChamferCorner,
    selected_edges: &[EdgeId],
) -> Option<Vec<(EdgeId, FaceId)>> {
    let n = corner.edge_indices.len();
    if n < 3 {
        return None;
    }

    // Build edge_id -> (face_a, face_b) lookup for every chamfered
    // edge incident to V. Both faces are guaranteed distinct on a
    // manifold solid; `identify_chamfer_corners` already enforced
    // `adjacent_set.len() == edge_indices.len()` so each shared face
    // appears exactly twice across the N edge entries.
    let mut edge_faces: HashMap<EdgeId, (FaceId, FaceId)> = HashMap::with_capacity(n);
    for &eidx in &corner.edge_indices {
        let eid = selected_edges[eidx];
        let (f1, f2) = get_adjacent_faces(model, solid_id, eid).ok()?;
        edge_faces.insert(eid, (f1, f2));
    }

    // Seed the walk with the first incident edge; advance along its
    // face2 arbitrarily (either choice produces a cyclic permutation
    // of the same N-tuple).
    let start_eid = selected_edges[corner.edge_indices[0]];
    let (_f_back, mut f_forward) = *edge_faces.get(&start_eid)?;

    let mut order: Vec<(EdgeId, FaceId)> = Vec::with_capacity(n);
    let mut current = start_eid;

    for _step in 0..n {
        order.push((current, f_forward));

        // Find the unique other chamfered edge at V that shares
        // f_forward as one of its adjacent faces.
        let advance = corner.edge_indices.iter().find_map(|&eidx| {
            let eid = selected_edges[eidx];
            if eid == current {
                return None;
            }
            let (a, b) = *edge_faces.get(&eid)?;
            if a == f_forward {
                Some((eid, b))
            } else if b == f_forward {
                Some((eid, a))
            } else {
                None
            }
        });
        let (next_eid, next_forward) = advance?;
        current = next_eid;
        f_forward = next_forward;
    }

    // Walk must return to the start; otherwise the umbrella does
    // not close (non-manifold).
    if current != start_eid {
        return None;
    }
    Some(order)
}

/// Chamfer-β — unit direction from `v_id` along `edge_id`.
///
/// Probes the curve tangent at the matching parameter endpoint
/// (`0` if `v_id` sits at the curve's parameter origin, `1` otherwise)
/// and flips its sign so the resulting vector points AWAY from V into
/// the edge interior. Curve parameter mapping accounts for
/// `Edge::orientation`.
fn unit_dir_from_vertex(
    model: &BRepModel,
    edge_id: EdgeId,
    v_id: VertexId,
) -> OperationResult<Vector3> {
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Edge {edge_id} missing")))?;
    let curve = model.curves.get(edge.curve_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Curve for edge {edge_id} missing"))
    })?;

    // Work in the EDGE's parameter: t = 0 is `start_vertex`, t = 1 is
    // `end_vertex`, by definition. `edge_to_curve_parameter` maps that onto
    // `Edge::param_range` (reversing it for a `Backward` edge), so a rim arc
    // trimmed out of a full `Circle` is read at its OWN ends rather than at the
    // circle's parametric origin. Reading `curve.tangent_at(0.0 / 1.0)`, as this
    // did, returned the tangent at a point the edge does not contain whenever
    // the range was a strict sub-range.
    let (t_at_v, into_edge_sign) = if v_id == edge.start_vertex {
        (0.0_f64, 1.0_f64)
    } else {
        (1.0_f64, -1.0_f64)
    };
    let curve_param = edge.edge_to_curve_parameter(t_at_v);

    // The curve's tangent points along INCREASING curve parameter. The edge
    // walks that axis forwards or backwards depending on its orientation and on
    // whether its range is stored reversed, so compose both signs to get the
    // direction of increasing EDGE parameter.
    let walk_sign = if edge.orientation.is_forward() {
        1.0_f64
    } else {
        -1.0_f64
    } * if edge.param_range.span() >= 0.0 {
        1.0_f64
    } else {
        -1.0_f64
    };

    let tangent = curve.tangent_at(curve_param).map_err(|e| {
        OperationError::NumericalError(format!("Tangent at vertex failed: {:?}", e))
    })?;
    let dir = tangent * walk_sign * into_edge_sign;
    dir.normalize()
        .map_err(|e| OperationError::NumericalError(format!("Edge direction degenerate: {:?}", e)))
}

/// Chamfer-β — compute miter overrides for every convex degree-≥4
/// corner in `corner_set`.
///
/// For each consecutive pair (e_i, e_{i+1}) of chamfered edges in
/// cyclic order at V sharing face F:
///
/// ```text
///     M = V + (d / sin(θ/2)) · normalize(v_i + v_{i+1})
/// ```
///
/// where `d` is the uniform chamfer offset, `θ` is the angle at V
/// measured between the two edges on F, and `v_*` are unit directions
/// from V along each edge. Both `v_i` and `v_{i+1}` lie in F (each
/// edge bounds F at V), so the bisector lies in F and M is a point on
/// F at the standard 2D street-corner miter offset from V.
///
/// Both edges' cap-side offset endpoint on F is set to the same M.
/// The dedup at [`create_chamfer_face`] then unifies them into one
/// `VertexId`, so the N cap edges share N corner vertices and the
/// cap-polygon walker closes the loop.
///
/// Degree-3 corners are deliberately skipped — the legacy box-corner
/// path is pinned by `chamfer_three_edge_corner_box_emits_planar_cap`
/// and depends on perpendicular-offset coincidence by cube symmetry.
fn compute_corner_miter_overrides(
    model: &BRepModel,
    solid_id: SolidId,
    corner_set: &ChamferCornerSet,
    selected_edges: &[EdgeId],
    distance: f64,
    tol: Tolerance,
) -> OperationResult<MiterOverrideMap> {
    let mut overrides: MiterOverrideMap = HashMap::new();

    for corner in &corner_set.corners {
        if corner.edge_indices.len() < 3 {
            continue;
        }
        let cyclic = match cyclic_order_at_corner(model, solid_id, corner, selected_edges) {
            Some(c) => c,
            None => continue,
        };
        let n = cyclic.len();
        for i in 0..n {
            let (e_i, f_shared) = cyclic[i];
            let (e_next, _) = cyclic[(i + 1) % n];

            let v_dir_i = unit_dir_from_vertex(model, e_i, corner.vertex_id)?;
            let v_dir_next = unit_dir_from_vertex(model, e_next, corner.vertex_id)?;

            let cos_theta = v_dir_i.dot(&v_dir_next).clamp(-1.0, 1.0);
            let theta = cos_theta.acos();
            let half = theta * 0.5;
            let s = half.sin();
            // Near-collinear adjacent edges → miter blows up. Skip;
            // downstream coplanarity / cap-walker surfaces the issue
            // as a typed BlendFailure.
            //
            // AUDIT-H1: `s = sin(theta/2)`; compare against
            // `tol.parallel_threshold()` (= sin(angle())) so the
            // caller's angular tolerance configuration governs which
            // near-collinear corners get skipped.
            if s.abs() < tol.parallel_threshold() {
                continue;
            }

            let bisector = match (v_dir_i + v_dir_next).normalize() {
                Ok(b) => b,
                Err(_) => continue,
            };

            let miter_dist = distance / s;
            let m_pt: Point3 = corner.position + bisector * miter_dist;

            overrides.insert(
                MiterKey {
                    edge: e_i,
                    vertex: corner.vertex_id,
                    face: f_shared,
                },
                m_pt,
            );
            overrides.insert(
                MiterKey {
                    edge: e_next,
                    vertex: corner.vertex_id,
                    face: f_shared,
                },
                m_pt,
            );
        }
    }
    Ok(overrides)
}

/// Chamfer-β — verify N cap edges close a polygon and recover
/// per-edge loop-forward flags.
///
/// Endpoint-only greedy chain walk over N edges. Generalises the
/// degree-3 triangle verifier (Chamfer-α) to arbitrary N ≥ 3. The
/// `Arc` vs `Line` underlying curve distinction is invisible at this
/// layer.
///
/// Returns `(vertices_in_traversal_order, forwards_in_input_order)`.
/// The caller assembles the cap loop by iterating `cap_edges` in
/// input order and applying `forwards_in_input_order[i]` to each.
pub(crate) fn verify_cap_edges_form_closed_polygon(
    model: &BRepModel,
    cap_edges: &[EdgeId],
) -> Result<(Vec<VertexId>, Vec<bool>), BlendFailure> {
    let n = cap_edges.len();
    if n < 3 {
        return Err(BlendFailure::TopologyViolation {
            detail: format!(
                "chamfer cap loop has {} edges; need ≥ 3 to form a closed polygon",
                n
            ),
        });
    }

    let mut endpoints: Vec<(VertexId, VertexId)> = Vec::with_capacity(n);
    for &edge_id in cap_edges {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| BlendFailure::TopologyViolation {
                detail: format!(
                    "chamfer cap edge {:?} missing from model during corner-cap cycle check",
                    edge_id
                ),
            })?;
        endpoints.push((edge.start_vertex, edge.end_vertex));
    }

    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut forwards_walk: Vec<bool> = Vec::with_capacity(n);
    let mut used = vec![false; n];
    let mut verts: Vec<VertexId> = Vec::with_capacity(n);

    // Seed the walk with edge 0 in forward orientation.
    order.push(0);
    forwards_walk.push(true);
    used[0] = true;
    verts.push(endpoints[0].0);
    let mut running = endpoints[0].1;

    for _ in 1..n {
        let mut found = false;
        for j in 0..n {
            if used[j] {
                continue;
            }
            if endpoints[j].0 == running {
                order.push(j);
                forwards_walk.push(true);
                used[j] = true;
                verts.push(running);
                running = endpoints[j].1;
                found = true;
                break;
            }
            if endpoints[j].1 == running {
                order.push(j);
                forwards_walk.push(false);
                used[j] = true;
                verts.push(running);
                running = endpoints[j].0;
                found = true;
                break;
            }
        }
        if !found {
            return Err(BlendFailure::TopologyViolation {
                detail: format!(
                    "chamfer cap loop does not close: walked {} of {} edges, \
                     stuck at vertex {:?} with no unused incident cap edge",
                    verts.len(),
                    n,
                    running
                ),
            });
        }
    }

    // The cycle must return to the starting vertex of edge 0.
    if running != verts[0] {
        return Err(BlendFailure::TopologyViolation {
            detail: format!(
                "chamfer cap loop does not close: ended at vertex {:?}, expected {:?}",
                running, verts[0]
            ),
        });
    }

    // Permute forwards back into input edge order.
    let mut forwards_in_input_order = vec![true; n];
    for (k, &orig_idx) in order.iter().enumerate() {
        forwards_in_input_order[orig_idx] = forwards_walk[k];
    }

    Ok((verts, forwards_in_input_order))
}

/// Chamfer-β — verify N cap-loop corner positions are coplanar within
/// `tol` of the plane defined by the first three.
///
/// N ≤ 3 is vacuously coplanar (three points always lie on a plane).
/// For N ≥ 4 we build a unit normal from `(p1 − p0) × (p2 − p0)` and
/// project each remaining point's offset from `p0` onto it; the
/// absolute value of that projection is the signed distance to the
/// candidate plane.
///
/// Returns `false` if the first three points are collinear (zero
/// cross-product) — that case is geometrically degenerate and
/// surfaces as a `BlendFailure` at the caller.
pub(crate) fn cap_vertices_coplanar(positions: &[Point3], tol: f64) -> bool {
    if positions.len() <= 3 {
        return true;
    }
    let ab = positions[1] - positions[0];
    let ac = positions[2] - positions[0];
    let normal = match ab.cross(&ac).normalize() {
        Ok(n) => n,
        Err(_) => return false,
    };
    for p in &positions[3..] {
        let offset = *p - positions[0];
        if offset.dot(&normal).abs() > tol {
            return false;
        }
    }
    true
}

/// Chamfer-β — emit one planar N-gon cap face at a qualifying corner.
///
/// Mirrors `apply_apex_sphere_corner` (fillet.rs:2626-2714) with
/// `Sphere` substituted for `Plane` and the degree-3 special case
/// generalised to arbitrary N ≥ 3. The N V-side cap edges already
/// exist (created per-edge by [`create_chamfer_face`]) and are
/// resolved deterministically by the caller via
/// `BlendEdgeSurgery::cap_v{0,1}_edge`; this function:
///
/// 1. Verifies the supplied cap edges close a polygon and recovers
///    loop-forward flags via [`verify_cap_edges_form_closed_polygon`].
/// 2. Verifies all N corner positions are coplanar within tolerance
///    via [`cap_vertices_coplanar`]; non-coplanar caps surface as
///    `BlendFailure::VertexBlendUnsupported` (curved-adjacent path,
///    deferred to Chamfer-γ).
/// 3. Builds a `Plane` from the first three corner positions.
/// 4. Orients the plane outward via [`orient_face_for_outward`] and
///    registers the new face on the outer shell.
/// 5. Drops the original sharp corner vertex if no edge still
///    references it (same defensive scan as F5-α).
///
/// The synthesis is convexity-agnostic: `vertex_outward` (the adjacent
/// face-normal sum) already points into free space for a protruding
/// (convex) corner AND into the removed pocket for a re-entrant (concave)
/// corner, so a re-entrant degree-3 corner (Task #82 Slice 1) flows through
/// this same path unchanged and its cap normal correctly points into the
/// pocket. `corner_kind` is carried in only so the typed error variants
/// report the corner's TRUE convexity instead of a hardcoded `ConvexCorner`;
/// it never affects the emitted geometry.
fn apply_planar_chamfer_cap(
    model: &mut BRepModel,
    solid_id: SolidId,
    vertex_id: VertexId,
    corner_kind: BlendVertexKind,
    cap_edges: &[EdgeId],
    vertex_outward: Vector3,
    tolerance: f64,
) -> OperationResult<FaceId> {
    // Step 1 — verify the cap edges close a polygon and recover the
    // per-edge loop-forward flag. The caller resolves cap edge ids via
    // `BlendEdgeSurgery::cap_v{0,1}_edge` so no geometric search is
    // performed here; mitered (Chamfer-β) and raw-perpendicular
    // (Chamfer-α) endpoints flow through the same path.
    let (corner_vertices, _loop_forwards) = verify_cap_edges_form_closed_polygon(model, cap_edges)
        .map_err(|e| OperationError::BlendFailed(Box::new(e)))?;

    // Step 2 — read the N corner vertex positions in traversal order
    // and verify coplanarity. The first three positions define the
    // candidate plane; the remaining N-3 must lie within `tolerance`
    // of it (vacuous when N == 3).
    let mut positions: Vec<Point3> = Vec::with_capacity(corner_vertices.len());
    for &vid in &corner_vertices {
        let v = model.vertices.get(vid).ok_or_else(|| {
            OperationError::InvalidGeometry(format!("Chamfer cap corner vertex {} missing", vid))
        })?;
        positions.push(Point3::new(v.position[0], v.position[1], v.position[2]));
    }
    if !cap_vertices_coplanar(&positions, tolerance) {
        return Err(OperationError::BlendFailed(Box::new(
            BlendFailure::VertexBlendUnsupported {
                vertex: vertex_id,
                kind: corner_kind,
                reason: VertexBlendUnsupportedReason::CurvedAdjacent,
            },
        )));
    }

    // Step 3 — build the plane from the first three corner positions.
    // `(B - A) × (C - A)` gives an admissible normal (sign resolved by
    // `orient_face_for_outward` below).
    let p_a = positions[0];
    let p_b = positions[1];
    let p_c = positions[2];

    let ab = p_b - p_a;
    let ac = p_c - p_a;
    let normal = ab.cross(&ac).normalize().map_err(|e| {
        OperationError::NumericalError(format!(
            "Chamfer corner cap plane normal degenerate (cap vertices collinear): {:?}",
            e
        ))
    })?;
    let u_dir = ab.normalize().map_err(|e| {
        OperationError::NumericalError(format!(
            "Chamfer corner cap u-direction degenerate: {:?}",
            e
        ))
    })?;
    let plane = crate::primitives::surface::Plane::new(p_a, normal, u_dir).map_err(|e| {
        OperationError::NumericalError(format!(
            "Chamfer corner cap plane construction failed: {:?}",
            e
        ))
    })?;

    // Step 4 — outward orientation and shell registration.
    let orientation = orient_face_for_outward(&plane, vertex_outward)?;
    let surface_id = model.surfaces.add(Box::new(plane));

    // Build the cap loop in the TRAVERSAL (cyclic) order that
    // `verify_cap_edges_form_closed_polygon` recovered (`corner_vertices`), NOT
    // in the arbitrary input order of `cap_edges`. The input order only happens
    // to be cyclic by coincidence (e.g. unmitered cube symmetry); once the trim
    // edges are mitered at degree-3 corners the input order no longer matches
    // the boundary walk, so building in input order produced a non-closed loop
    // (open box-face / cap loops → non-conforming, leaky tessellation —
    // CHAMFER-MULTIEDGE-VOLUME). Reconstruct each loop edge from the consecutive
    // corner-vertex pair it joins, deriving the loop-forward flag from the
    // edge's own start/end so it is correct regardless of input order.
    let mut cap_loop = Loop::new(0, LoopType::Outer);
    let n = corner_vertices.len();
    for k in 0..n {
        let va = corner_vertices[k];
        let vb = corner_vertices[(k + 1) % n];
        let joined = cap_edges.iter().copied().find_map(|ce| {
            let e = model.edges.get(ce)?;
            if e.start_vertex == va && e.end_vertex == vb {
                Some((ce, true))
            } else if e.start_vertex == vb && e.end_vertex == va {
                Some((ce, false))
            } else {
                None
            }
        });
        match joined {
            Some((ce, fwd)) => cap_loop.add_edge(ce, fwd),
            None => {
                return Err(OperationError::BlendFailed(Box::new(
                    BlendFailure::TopologyViolation {
                        detail: format!(
                            "chamfer corner cap loop: no cap edge joins consecutive \
                             corner vertices {va} -> {vb}"
                        ),
                    },
                )))
            }
        }
    }
    let loop_id = model.loops.add(cap_loop);

    let mut face = Face::new(0, surface_id, loop_id, orientation);
    face.outer_loop = loop_id;
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    let shell_id = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Solid {} not found", solid_id)))?
        .outer_shell;
    let shell = model.shells.get_mut(shell_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Outer shell {} not found", shell_id))
    })?;
    shell.add_face(face_id);

    // Step 5 — drop the original sharp corner vertex if unreferenced.
    //
    // Each per-edge `splice_blend_edge` for the N corner edges left
    // `vertex_id` alive (its `original_v*_corner_shared` flag was
    // set by `chamfer_edges`). After every chamfer face's trim edges
    // have been spliced in and this cap has been added to the outer
    // shell, no edge in the model should still reference `vertex_id`:
    //
    // * The N corner edges themselves are removed during their own
    //   `splice_blend_edge` calls.
    // * Each adjacent face's loop now references the V-side cap
    //   endpoints (deduplicated via `VertexStore::add_or_find` in
    //   `create_chamfer_face`). The sharp corner is geometrically
    //   replaced by these three offset points + the cap triangle.
    //
    // Defensive: if some upstream invariant slipped (e.g. a fourth
    // unrelated edge happened to share the vertex), leave the vertex
    // in place.
    let still_referenced = model
        .edges
        .iter()
        .any(|(_, e)| e.start_vertex == vertex_id || e.end_vertex == vertex_id);
    if !still_referenced {
        model.vertices.remove(vertex_id);
    }

    Ok(face_id)
}

/// Handle vertices where chamfered edges meet — Chamfer-β planar
/// N-gon cap synthesis.
///
/// Iterates the `corner_set` built pre-surgery by
/// [`identify_chamfer_corners`] and emits one planar N-gon cap face
/// per admissible corner via [`apply_planar_chamfer_cap`]. The
/// degree-3 case (Chamfer-α, triangular cap) and the degree-≥4 case
/// (Chamfer-β, N-gon cap) flow through the same path; only the cap
/// loop length differs. Non-admissible corners (degree < 3,
/// non-planar adjacent, non-convex, non-uniform offset,
/// non-coplanar cap vertices) never enter the set — those branches
/// land in later slices (Chamfer-β.2 / β.5 / γ / δ).
fn handle_chamfer_vertices(
    model: &mut BRepModel,
    solid_id: SolidId,
    corner_set: &ChamferCornerSet,
    selected_edges: &[EdgeId],
    surgeries: &[BlendEdgeSurgery],
    seam_continuity: SeamContinuity,
) -> OperationResult<Vec<FaceId>> {
    let mut cap_faces: Vec<FaceId> = Vec::new();
    if corner_set.corners.is_empty() {
        return Ok(cap_faces);
    }

    let tolerance = Tolerance::default().distance();

    for corner in &corner_set.corners {
        let degree = corner.edge_indices.len();
        // Resolve the N V-side cap edges by surgery lookup rather than
        // by geometric proximity search. Each chamfered edge produced a
        // `BlendEdgeSurgery` carrying both V0 and V1 cap edge ids; the
        // one we want at this corner is `cap_v0_edge` if the corner
        // vertex matches `surgery.original_v0`, else `cap_v1_edge`.
        // The proximity-based fallback was retired because mitered
        // cap endpoints (Chamfer-β) sit at distance `d / sin(θ/2)`
        // from V — substantially larger than the legacy `d·√2` search
        // bound for sharp corners. The surgery already stores the
        // exact `EdgeId` so no geometric search is required.
        let mut cap_edges_at_vertex: Vec<EdgeId> = Vec::with_capacity(degree);
        for &ei in &corner.edge_indices {
            let eid = selected_edges[ei];
            let surgery = surgeries
                .iter()
                .find(|s| s.original_edge == eid)
                .ok_or_else(|| {
                    OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                        vertex: corner.vertex_id,
                        kind: corner.kind,
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    }))
                })?;
            let cap_edge = if surgery.original_v0 == corner.vertex_id {
                surgery.cap_v0_edge
            } else if surgery.original_v1 == corner.vertex_id {
                surgery.cap_v1_edge
            } else {
                return Err(OperationError::BlendFailed(Box::new(
                    BlendFailure::VertexBlendUnsupported {
                        vertex: corner.vertex_id,
                        kind: corner.kind,
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    },
                )));
            };
            cap_edges_at_vertex.push(cap_edge);
        }
        // CF-β.3.4 — mixed-kind dispatch. If `corner.vertex_id`
        // already carries a recorded *fillet* blend on this solid
        // (chamfer-second ordering), the corner's boundary is the
        // heterogeneous loop chamfer-linear-rims ∪ fillet-arc-rims.
        // Route to the eager-cap synthesizer instead of the chamfer-
        // only planar N-gon path so a single mixed cap closes both
        // sides. Same-kind corners (the typical chamfer-only path)
        // fall through to `apply_planar_chamfer_cap` unchanged.
        let has_prior_fillet = model
            .solids
            .get(solid_id)
            .and_then(|s| s.vertex_blend_set(corner.vertex_id))
            .map(|set| set.contains(BlendKind::Fillet))
            .unwrap_or(false);

        let cap_face_ids: Vec<FaceId> = if has_prior_fillet {
            let fillet_rim_arcs = super::mixed_kind_corner_cap::find_blend_cap_edges_at_vertex(
                model,
                solid_id,
                corner.vertex_id,
                BlendKind::Fillet,
            );
            let mut cap_edges_with_kind: Vec<(EdgeId, super::mixed_kind_corner_cap::RimKind)> =
                cap_edges_at_vertex
                    .iter()
                    .map(|&e| (e, super::mixed_kind_corner_cap::RimKind::LinearRim))
                    .collect();
            for arc_eid in &fillet_rim_arcs {
                cap_edges_with_kind.push((*arc_eid, super::mixed_kind_corner_cap::RimKind::ArcRim));
            }
            // Task 3B — degree-3 mixed corners (1C2F: 2 prior fillet
            // arcs + this call's 1 chamfer rim; 2C1F: 1 prior fillet
            // arc + this call's 2 chamfer rims) route through the ONE
            // kind-agnostic retracted-cap constructor shared with the
            // fillet-side finalize (`create_fillet_transitions`):
            // apex retraction + single rational bi-quadratic
            // collapsed-apex cap. Before this, the chamfer-side
            // finalize still ran the pre-#72 synthesis on
            // un-retracted rims — chamfer-first and fillet-first
            // orders converged to different topologies (the WL-hash
            // lie) and the fort validators rejected the chamfer-side
            // final state (burndown-diag-cf.md sub-group B).
            let mixed_degree3_shape = matches!(
                (fillet_rim_arcs.len(), cap_edges_at_vertex.len()),
                (2, 1) | (1, 2)
            );
            if mixed_degree3_shape {
                super::mixed_kind_corner_cap::retract_and_cap_mixed_corner(
                    model,
                    solid_id,
                    corner.vertex_id,
                    corner.position,
                    &cap_edges_with_kind,
                    BlendKind::Chamfer,
                    seam_continuity,
                    tolerance,
                )?
            } else {
                // CF-γ.6.2 dispatcher: branch on caller-selected seam
                // continuity. `C0` keeps CF-β planar cap synthesis
                // byte-identical (the historical path, single FaceId
                // returned as a 1-element Vec). `G1` routes through the
                // 3-sub-patch C0 synthesizer in
                // `synthesize_mixed_kind_corner_cap_g1` — three bicubic
                // NURBS sub-patches sharing a central apex vertex, each
                // sub-patch owning one rim. CF-γ.6.3 lifts the seed CPs
                // to the coupled rim-G1 + internal-C1 solver; γ.6.2 ships
                // the watertight topology with planar-fairing CPs so the
                // dispatcher contract stabilises before the solver lands.
                match seam_continuity {
                    SeamContinuity::C0 => vec![
                        super::mixed_kind_corner_cap::synthesize_mixed_kind_corner_cap(
                            model,
                            solid_id,
                            corner.vertex_id,
                            &cap_edges_with_kind,
                            corner.outward,
                            tolerance,
                            BlendKind::Chamfer,
                        )?,
                    ],
                    SeamContinuity::G1 => {
                        super::mixed_kind_corner_cap_g1::synthesize_mixed_kind_corner_cap_g1(
                            model,
                            solid_id,
                            corner.vertex_id,
                            &cap_edges_with_kind,
                            corner.outward,
                            tolerance,
                            BlendKind::Chamfer,
                        )?
                    }
                }
            }
        } else {
            vec![apply_planar_chamfer_cap(
                model,
                solid_id,
                corner.vertex_id,
                corner.kind,
                &cap_edges_at_vertex,
                corner.outward,
                tolerance,
            )?]
        };
        cap_faces.extend(cap_face_ids);
    }
    Ok(cap_faces)
}

/// Propagate edge selection
fn propagate_edge_selection(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
    mode: PropagationMode,
) -> OperationResult<Vec<EdgeId>> {
    match mode {
        PropagationMode::None => Ok(initial_edges),
        PropagationMode::Tangent => propagate_tangent_edges(model, initial_edges),
        PropagationMode::Smooth => propagate_smooth_edges(model, initial_edges),
    }
}

/// Propagate along tangent-continuous edges.
///
/// Walks outward from each seed edge, adding any edge that shares a
/// vertex with an already-selected edge AND whose tangent direction at
/// the shared vertex is parallel (within `Tolerance::default().angle()`)
/// to the seed's tangent. Iterates until no new edges are added.
fn propagate_tangent_edges(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
) -> OperationResult<Vec<EdgeId>> {
    propagate_by_continuity(model, initial_edges, ContinuityKind::Tangent)
}

/// Propagate along smoothly-connected edges.
///
/// Smooth = tangent-continuous AND the curvature on either side of the
/// shared vertex matches within tolerance (G2-like). For the chamfer
/// selector this is currently equivalent to tangent propagation since
/// curvature comparisons across edges of different curve families are
/// not meaningful for chamfer fan-out; the function delegates with the
/// same predicate but is exposed separately so the API distinction
/// remains stable.
fn propagate_smooth_edges(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
) -> OperationResult<Vec<EdgeId>> {
    propagate_by_continuity(model, initial_edges, ContinuityKind::Smooth)
}

#[derive(Copy, Clone)]
enum ContinuityKind {
    Tangent,
    Smooth,
}

fn propagate_by_continuity(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
    kind: ContinuityKind,
) -> OperationResult<Vec<EdgeId>> {
    use std::collections::{HashMap, HashSet, VecDeque};

    // Build vertex → incident edges adjacency over the model.
    let mut vertex_edges: HashMap<VertexId, Vec<EdgeId>> = HashMap::new();
    for (eid, edge) in model.edges.iter() {
        vertex_edges.entry(edge.start_vertex).or_default().push(eid);
        vertex_edges.entry(edge.end_vertex).or_default().push(eid);
    }

    let angle_tol = Tolerance::default().angle().max(1e-6);
    let mut selected: HashSet<EdgeId> = initial_edges.iter().copied().collect();
    let mut queue: VecDeque<EdgeId> = initial_edges.iter().copied().collect();

    while let Some(eid) = queue.pop_front() {
        let edge = match model.edges.get(eid) {
            Some(e) => e,
            None => continue,
        };
        for &v in &[edge.start_vertex, edge.end_vertex] {
            let neighbors = match vertex_edges.get(&v) {
                Some(ns) => ns,
                None => continue,
            };
            // Tangent of `edge` at vertex v
            let t_seed = edge_tangent_at_vertex(model, edge, v).unwrap_or(Vector3::ZERO);
            if t_seed.magnitude() < 1e-12 {
                continue;
            }
            for &nid in neighbors {
                if nid == eid || selected.contains(&nid) {
                    continue;
                }
                let nedge = match model.edges.get(nid) {
                    Some(e) => e,
                    None => continue,
                };
                let t_n = match edge_tangent_at_vertex(model, nedge, v) {
                    Some(t) => t,
                    None => continue,
                };
                if t_n.magnitude() < 1e-12 {
                    continue;
                }
                let cos = t_seed
                    .normalize()
                    .unwrap_or(Vector3::X)
                    .dot(&t_n.normalize().unwrap_or(Vector3::X));
                // Accept either co-directional or anti-directional
                // tangent (edges may be oriented oppositely at the
                // shared vertex).
                let aligned = cos.abs() >= (angle_tol).cos();
                if !aligned {
                    continue;
                }
                if matches!(kind, ContinuityKind::Smooth) {
                    // Reserved for future curvature-match check; tangent
                    // alignment is sufficient for the chamfer selector
                    // because chamfered faces inherit the seed edge's
                    // local frame, not its curvature.
                }
                selected.insert(nid);
                queue.push_back(nid);
            }
        }
    }

    // In id order, so that one call gives one result.
    let mut selected: Vec<EdgeId> = selected.into_iter().collect();
    selected.sort_unstable();
    Ok(selected)
}

/// Curve tangent of `edge` at vertex `v`, oriented along the edge's own walk
/// direction (increasing edge parameter). Returns `None` if the curve cannot
/// be evaluated.
///
/// The vertex ↦ parameter mapping goes through
/// [`Edge::edge_to_curve_parameter`], the same route
/// [`unit_dir_from_vertex`] takes, so the two helpers always read the SAME
/// end of the edge. Reading `param_range.start` for `start_vertex` (as this
/// did) is only right on a `Forward` edge: a `Backward` edge's `start_vertex`
/// sits at `param_range.end`, so the old mapping evaluated the tangent at the
/// far end of the edge — the trailing `* -1.0` corrects the DIRECTION, never
/// the point, and on a curved sub-range those are different tangents
/// entirely.
fn edge_tangent_at_vertex(model: &BRepModel, edge: &Edge, v: VertexId) -> Option<Vector3> {
    let curve = model.curves.get(edge.curve_id)?;
    let t_edge = if v == edge.start_vertex { 0.0 } else { 1.0 };
    let tan = curve
        .tangent_at(edge.edge_to_curve_parameter(t_edge))
        .ok()?;
    // The curve's tangent points along INCREASING curve parameter; the edge
    // walks that axis forwards or backwards depending on its orientation and
    // on whether its range is stored reversed. Same composition as
    // `unit_dir_from_vertex`.
    let walk_sign = if edge.orientation.is_forward() {
        1.0
    } else {
        -1.0
    } * if edge.param_range.span() >= 0.0 {
        1.0
    } else {
        -1.0
    };
    Some(tan * walk_sign)
}
/// The two faces of an edge, the one its first distance is measured on first.
fn first_and_second_face(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    options: &ChamferOptions,
) -> OperationResult<(FaceId, FaceId)> {
    let (a, b) = get_adjacent_faces(model, solid_id, edge_id)?;
    match options.first_faces.get(&edge_id) {
        Some(&first) if first == b => Ok((b, a)),
        Some(&first) if first != a => Err(OperationError::InvalidGeometry(format!(
            "face {first} is not a face of edge {edge_id}, so no distance is measured on it"
        ))),
        _ => Ok((a, b)),
    }
}

/// Get adjacent faces for an edge by scanning all faces in the solid's shells
fn get_adjacent_faces(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
) -> OperationResult<(FaceId, FaceId)> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Solid not found".to_string()))?;

    let mut adjacent_faces: Vec<FaceId> = Vec::new();

    // Collect all shell IDs first to avoid borrowing issues
    let mut shell_ids = vec![solid.outer_shell];
    shell_ids.extend_from_slice(&solid.inner_shells);
    shell_ids.extend_from_slice(&solid.peer_shells);

    for shell_id in shell_ids {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Shell not found".to_string()))?;

        for &face_id in &shell.faces {
            let face = model
                .faces
                .get(face_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;

            // Check outer loop and inner loops for the target edge
            let loop_ids: Vec<_> = std::iter::once(face.outer_loop)
                .chain(face.inner_loops.iter().copied())
                .collect();

            'face_check: for loop_id in loop_ids {
                if let Some(loop_data) = model.loops.get(loop_id) {
                    for &e_id in &loop_data.edges {
                        if e_id == edge_id {
                            adjacent_faces.push(face_id);
                            break 'face_check;
                        }
                    }
                }
            }

            if adjacent_faces.len() == 2 {
                return Ok((adjacent_faces[0], adjacent_faces[1]));
            }
        }
    }

    if adjacent_faces.len() < 2 {
        return Err(OperationError::InvalidGeometry(format!(
            "Edge {:?} is not shared by two faces (found {})",
            edge_id,
            adjacent_faces.len()
        )));
    }

    Ok((adjacent_faces[0], adjacent_faces[1]))
}

/// Compute the **interior** dihedral angle between two adjacent faces
/// at a shared edge, measured inside the solid material.
///
/// The return value lies in `(0, 2π)`:
/// - flat pair (faces coplanar): `π`
/// - convex 90° (e.g. box edge): `π/2`
/// - concave 90° (interior of an "L" or pocket): `3π/2`
///
/// This is the angle the chamfer-triangle's law-of-sines wants
/// (`d2 = d1 · sin(angle) / sin(face_angle − angle)`): the apex
/// angle at the edge vertex.
///
/// The previous formulation used the unsigned `π − acos(n1·n2)`,
/// which yields the same value for convex and concave edges with
/// equal `|signed_dihedral|` and would silently give wrong distances
/// when chamfering a concave edge with `DistanceAngle` / `Angle`
/// modes. We now derive the signed dihedral via
/// `fillet_robust::robust_face_angle` (right-hand rule about the
/// loop-corrected edge tangent) and convert: `interior = π − signed`.
fn compute_face_angle(
    model: &BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
) -> OperationResult<f64> {
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?
        .clone();

    let curve = model
        .curves
        .get(edge.curve_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Curve not found".to_string()))?;
    // The EDGE's midpoint. `curve.point_at(0.5)` is the midpoint of the carrier
    // curve, which for a boolean-trimmed rim arc is a point the solid may not
    // even contain — and the face normals below are then read off geometry that
    // is not on this edge.
    let mid_point = curve
        .point_at(edge.edge_to_curve_parameter(0.5))
        .map_err(|e| {
            OperationError::NumericalError(format!("Edge midpoint evaluation failed: {:?}", e))
        })?;

    // Face-oriented outward normals (the helper already applies
    // FaceOrientation::Backward → negate, so this is the canonical
    // outward direction independent of which side of the surface the
    // face occupies).
    let n1 = face_normal_at_point(model, face1_id, &mid_point)?;
    let n2 = face_normal_at_point(model, face2_id, &mid_point)?;

    // Edge tangent in face1's loop direction. `robust_face_angle`
    // measures the signed angle via the right-hand rule about the
    // input tangent — using the *loop* direction (rather than the raw
    // curve direction) makes the sign convention "positive = convex"
    // independent of how the underlying curve was parameterized.
    //
    // Fix A: the handedness is derived from face1's outward normal +
    // edge-local interior geometry, NOT the stored loop-winding flag (which
    // boolean Difference can leave inconsistent with the flipped normal on
    // tool-derived faces). Shared with the fillet + classifier sites via
    // `edge_classification::geometry_signed_edge_tangent` — one copy of the
    // sign math.
    let edge_tangent = super::edge_classification::geometry_signed_edge_tangent(
        model, edge_id, face1_id, &n1, &mid_point,
    )?;

    let signed =
        super::fillet_robust::robust_face_angle(&n1, &n2, &edge_tangent, &Tolerance::default())
            .map_err(|e| {
                OperationError::NumericalError(format!("Signed face angle failed: {:?}", e))
            })?;

    Ok(std::f64::consts::PI - signed)
}

/// Get face surface normal at a given 3D point by finding the closest UV parameters
fn face_normal_at_point(
    model: &BRepModel,
    face_id: FaceId,
    point: &Point3,
) -> OperationResult<Vector3> {
    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;

    let surface = model
        .surfaces
        .get(face.surface_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Surface not found".to_string()))?;

    // Use closest_point to find UV, then evaluate normal
    let tolerance = Tolerance::default();
    let (u, v) = surface.closest_point(point, tolerance).map_err(|e| {
        OperationError::NumericalError(format!("Closest point on surface failed: {:?}", e))
    })?;

    let mut normal = surface.normal_at(u, v).map_err(|e| {
        OperationError::NumericalError(format!("Surface normal evaluation failed: {:?}", e))
    })?;

    // Flip normal if face orientation is backward
    if face.orientation == FaceOrientation::Backward {
        normal *= -1.0;
    }

    Ok(normal)
}

/// Validate chamfer inputs
fn validate_chamfer_inputs(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &ChamferOptions,
) -> OperationResult<()> {
    // Check solid exists
    if model.solids.get(solid_id).is_none() {
        return Err(OperationError::InvalidGeometry(
            "Solid not found".to_string(),
        ));
    }

    // Check edges exist
    for &edge_id in edges {
        if model.edges.get(edge_id).is_none() {
            return Err(OperationError::InvalidGeometry(
                "Edge not found".to_string(),
            ));
        }
    }

    // Validate chamfer parameters
    match &options.chamfer_type {
        ChamferType::EqualDistance(d) => {
            if *d <= 0.0 {
                return Err(OperationError::InvalidGeometry(
                    "Distance must be positive".to_string(),
                ));
            }
        }
        ChamferType::TwoDistances(d1, d2) => {
            if *d1 <= 0.0 || *d2 <= 0.0 {
                return Err(OperationError::InvalidGeometry(
                    "Distances must be positive".to_string(),
                ));
            }
        }
        ChamferType::DistanceAngle(d, a) => {
            if *d <= 0.0 {
                return Err(OperationError::InvalidGeometry(
                    "Distance must be positive".to_string(),
                ));
            }
            if *a <= 0.0 || *a >= std::f64::consts::PI {
                return Err(OperationError::InvalidGeometry(
                    "Angle must be between 0 and π".to_string(),
                ));
            }
        }
        ChamferType::Angle(a) => {
            if *a <= 0.0 || *a >= std::f64::consts::PI {
                return Err(OperationError::InvalidGeometry(
                    "Angle must be between 0 and π".to_string(),
                ));
            }
        }
    }

    Ok(())
}

/// Validate chamfered solid by running the full B-Rep validation suite.
fn validate_chamfered_solid(model: &BRepModel, solid_id: SolidId) -> OperationResult<()> {
    if model.solids.get(solid_id).is_none() {
        return Err(OperationError::InvalidBRep(format!(
            "validate_chamfered_solid: solid {} not found",
            solid_id
        )));
    }
    // #29 — scope the verdict to the chamfered solid. The enhanced sweep
    // walks every solid, but a pre-existing defect on an UNRELATED solid
    // (a boolean operand husk, another open part) is not this chamfer's
    // fault and must not fail it. `validate_solid_scoped` keeps errors on
    // `solid_id` plus model-global errors and drops other solids'.
    let mut result = crate::primitives::validation::validate_solid_scoped(
        model,
        solid_id,
        Tolerance::default(),
        crate::primitives::validation::ValidationLevel::Standard,
    );

    // CF-β.4 — partially-blended corners left open by the first of two
    // kind-mismatched calls produce expected non-manifold-edge and
    // Euler-deficit errors at the corner's local neighbourhood. Drop
    // those before re-evaluating validity; every other defect still
    // surfaces.
    let pending: HashSet<VertexId> = model
        .solids
        .get(solid_id)
        .map(|s| s.pending_mixed_kind_corners().keys().copied().collect())
        .unwrap_or_default();
    if !pending.is_empty() {
        result.errors = super::mixed_kind_corner_cap::filter_pending_corner_errors(
            model,
            &pending,
            std::mem::take(&mut result.errors),
        );
        result.is_valid = result.errors.is_empty();
    }

    if !result.is_valid {
        let summary = result
            .errors
            .iter()
            .take(3)
            .map(|e| format!("{:?}", e))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(OperationError::InvalidBRep(format!(
            "Chamfered solid failed validation ({} errors): {}",
            result.errors.len(),
            summary
        )));
    }

    // NOTE (#71 reverted): a geometric self-overlap guard once rejected here via
    // `geometry_validity::self_overlapping_planar_faces`. It was too aggressive —
    // it also rejected the *legitimate* fillet+chamfer mixed-kind corner that the
    // CF-β / CF-γ `mixed_kind_corner_cap` synthesizer is designed to produce
    // (cf_beta_* / cf_gamma_* tests). A correctness guard that breaks a real,
    // tested feature can't ship, so the hard reject is removed. The detector
    // remains available as a diagnostic (used by the integration harness), and the
    // niche chamfer-crosses-fillet case (#70) stays documented there; the real fix
    // is the junction reconstruction (#72), not a blanket reject.

    // PHYSICAL-SOUNDNESS GATE — the acceptance predicate must run the SAME
    // mesh-soundness check that the mass-properties REFUSE gate enforces
    // downstream (`topology_builder::mesh_based_mass_properties_at` →
    // `check_mass_properties_physical`). A chamfer that passes the B-Rep
    // structural check but produces a non-physical inertia tensor (negative
    // principal moment, asymmetric tensor) has introduced a geometric defect
    // — typically: the chamfer setback crossed an existing blend scar (the
    // fillet-scar family, #70) producing a partially-cancelled mesh whose
    // divergence-theorem integration yields a non-physical result.
    //
    // `audit_mass_properties` runs the same Tonon (2004) integration +
    // physical-validity gate as the downstream path, at `default()` resolution
    // (cheaper than `fine()`; the gate's principal-moment check is robust at
    // this quality). A `None` return means the gate fired — the solid is not
    // certifiable — and the chamfer must be refused here so the
    // `with_rollback` wrapper restores the pre-call model.
    //
    // Skip this gate for partially-blended corners (`pending` non-empty):
    // those intentionally have an open corner topology (mid-blend, not a
    // final state) whose mesh is legitimately non-closed, so mass-props will
    // fail for an expected structural reason unrelated to the scar-crossing
    // defect this gate targets.
    if pending.is_empty() {
        // D-1 (dogfood-diag-api-blend) — GEOMETRIC closure gate. See
        // `fillet::validate_blend_geometric_closure`: combinatorial
        // validity does not imply mesh-level closure; the sequential-
        // adjacent blend family is combinatorially legal yet open at
        // tessellation. Coarse chord (0.1), one solid, inside the op —
        // deterministic replacement for the fragile inertia-tensor
        // catch below (which stays as defense-in-depth for
        // partially-cancelled-but-closed meshes).
        super::fillet::validate_blend_geometric_closure(model, solid_id, "chamfered")?;

        if model.audit_mass_properties(solid_id).is_none() {
            return Err(OperationError::InvalidBRep(format!(
                "Chamfered solid {} is structurally valid but produces a \
                 non-physical inertia tensor (negative principal moment or \
                 non-finite volume) — the chamfer setback likely crossed an \
                 existing blend scar; the operation is refused to prevent \
                 emitting an unsound solid",
                solid_id
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::topology_builder::TopologyBuilder;

    /// Adjacent faces of `solid` incident to `vid` (deduplicated).
    fn faces_at_vertex(model: &BRepModel, solid: SolidId, vid: VertexId) -> Vec<FaceId> {
        let mut out = Vec::new();
        let Some(s) = model.solids.get(solid) else {
            return out;
        };
        let Some(shell) = model.shells.get(s.outer_shell) else {
            return out;
        };
        for &fid in &shell.faces {
            let Some(face) = model.faces.get(fid) else {
                continue;
            };
            let touches = face.all_loops().iter().any(|&lid| {
                model.loops.get(lid).is_some_and(|lp| {
                    lp.edges.iter().any(|&e| {
                        model
                            .edges
                            .get(e)
                            .is_some_and(|ed| ed.start_vertex == vid || ed.end_vertex == vid)
                    })
                })
            });
            if touches {
                out.push(fid);
            }
        }
        out
    }

    /// Edges of `solid` incident to `vid`.
    fn edges_at_vertex(model: &BRepModel, solid: SolidId, vid: VertexId) -> Vec<EdgeId> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let Some(s) = model.solids.get(solid) else {
            return out;
        };
        let Some(shell) = model.shells.get(s.outer_shell) else {
            return out;
        };
        for &fid in &shell.faces {
            let Some(face) = model.faces.get(fid) else {
                continue;
            };
            for lid in face.all_loops() {
                if let Some(lp) = model.loops.get(lid) {
                    for &e in &lp.edges {
                        let incident = model
                            .edges
                            .get(e)
                            .is_some_and(|ed| ed.start_vertex == vid || ed.end_vertex == vid);
                        if incident && seen.insert(e) {
                            out.push(e);
                        }
                    }
                }
            }
        }
        out
    }

    fn vertex_near(model: &BRepModel, x: f64, y: f64, z: f64) -> VertexId {
        model
            .vertices
            .iter()
            .find(|(_, v)| {
                (v.position[0] - x).abs() < 1e-6
                    && (v.position[1] - y).abs() < 1e-6
                    && (v.position[2] - z).abs() < 1e-6
            })
            .map(|(id, _)| id)
            .expect("vertex at requested position")
    }

    /// G5 — a near-180° dihedral (the two adjacent faces' outward
    /// normals anti-parallel, so `n1 + n2` cancels) must refuse typed
    /// instead of silently building a `Forward`-oriented bevel. This
    /// is the exact degenerate input that pre-G5 defaulted to
    /// `FaceOrientation::Forward` and produced
    /// CHAMFER-MULTIEDGE-VOLUME. Exercises `chamfer_face_orientation`
    /// directly with synthetic normals — see the function's doc
    /// comment for why constructing a real B-Rep edge whose adjacent
    /// normals cancel to within the `1e-20` magnitude-squared gate
    /// (~1e-10 rad of exact anti-parallel) is not a reliable path
    /// through public construction ops.
    #[test]
    fn chamfer_face_orientation_refuses_when_normals_cancel() {
        let plane = crate::primitives::surface::Plane::from_point_normal(
            Point3::ZERO,
            Vector3::new(0.0, 0.0, 1.0),
        )
        .expect("plane");
        let n1 = Vector3::new(1.0, 0.0, 0.0);
        let n2 = Vector3::new(-1.0, 0.0, 0.0);
        let result = chamfer_face_orientation(&plane, Some(n1), Some(n2), 7, 1, 2);
        match result {
            Err(OperationError::NumericalError(msg)) => {
                assert!(
                    msg.contains('7') && msg.contains('1') && msg.contains('2'),
                    "error should name the edge/faces, got: {msg}"
                );
            }
            other => panic!("expected NumericalError refusing to guess, got {other:?}"),
        }
    }

    /// G5 — when either adjacent face's outward normal could not be
    /// resolved at all (`get_face_oriented_normal` failed), the
    /// orientation decision must also refuse rather than silently
    /// defaulting to `Forward`.
    #[test]
    fn chamfer_face_orientation_refuses_when_a_normal_is_missing() {
        let plane = crate::primitives::surface::Plane::from_point_normal(
            Point3::ZERO,
            Vector3::new(0.0, 0.0, 1.0),
        )
        .expect("plane");
        let n2 = Vector3::new(0.0, 1.0, 0.0);
        let result = chamfer_face_orientation(&plane, None, Some(n2), 9, 3, 4);
        assert!(
            matches!(result, Err(OperationError::NumericalError(_))),
            "expected NumericalError, got {result:?}"
        );
    }

    /// Mutation-proof companion to the two refusal tests above: a
    /// genuinely non-degenerate target (`n1 + n2` well away from
    /// zero) must still resolve to a real orientation, not refuse.
    /// Flipping the `<=` in the magnitude gate to `<` (or otherwise
    /// widening the degenerate branch) would make this false-refuse;
    /// this test is the canary for that mutation.
    #[test]
    fn chamfer_face_orientation_accepts_well_conditioned_target() {
        let plane = crate::primitives::surface::Plane::from_point_normal(
            Point3::ZERO,
            Vector3::new(0.0, 0.0, 1.0),
        )
        .expect("plane");
        let n1 = Vector3::new(0.0, 0.0, 1.0);
        let n2 = Vector3::new(0.0, 0.0, 1.0);
        let result = chamfer_face_orientation(&plane, Some(n1), Some(n2), 1, 1, 2)
            .expect("well-conditioned target must resolve, not refuse");
        assert_eq!(result, FaceOrientation::Forward);
    }

    /// Task #82 Slice 1 — `classify_planar_corner_kind` must return the corner's
    /// TRUE convexity, not a hardcoded `ConvexCorner`. A protruding box corner is
    /// convex; the re-entrant corner of a notched box is concave. This pins the
    /// honesty of the label threaded into the corner's typed error variants
    /// (`apply_planar_chamfer_cap` / `handle_chamfer_vertices`).
    #[test]
    fn classify_planar_corner_kind_distinguishes_convex_from_concave() {
        // Convex: the (+,+,+) corner of a centred 10³ box at (5,5,5).
        let mut convex_m = BRepModel::new();
        let box_solid = match TopologyBuilder::new(&mut convex_m).create_box_3d(10.0, 10.0, 10.0) {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("box"),
        };
        let cvx_v = vertex_near(&convex_m, 5.0, 5.0, 5.0);
        let cvx_faces = faces_at_vertex(&convex_m, box_solid, cvx_v);
        let cvx_pos = {
            let v = convex_m.vertices.get(cvx_v).expect("v");
            Point3::new(v.position[0], v.position[1], v.position[2])
        };
        let cvx_outward =
            compute_corner_outward_normal(&convex_m, cvx_pos, &cvx_faces).expect("convex outward");
        let cvx_edges = edges_at_vertex(&convex_m, box_solid, cvx_v);
        assert_eq!(cvx_edges.len(), 3, "box corner has 3 edges");
        assert_eq!(
            classify_planar_corner_kind(&convex_m, cvx_v, &cvx_edges, cvx_outward),
            BlendVertexKind::ConvexCorner { degree: 3 },
            "protruding box corner must classify convex"
        );

        // Concave: the re-entrant origin corner of a 40³ box with a 20³ notch
        // removed from the (+,+,+) octant.
        let mut cm = BRepModel::new();
        let base = match TopologyBuilder::new(&mut cm).create_box_3d(40.0, 40.0, 40.0) {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("base"),
        };
        let tool = match TopologyBuilder::new(&mut cm).create_box_3d(20.0, 20.0, 20.0) {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("tool"),
        };
        use crate::operations::transform::{translate, TransformOptions};
        translate(
            &mut cm,
            vec![tool],
            Vector3::X,
            10.0,
            TransformOptions::default(),
        )
        .expect("tx");
        translate(
            &mut cm,
            vec![tool],
            Vector3::Y,
            10.0,
            TransformOptions::default(),
        )
        .expect("ty");
        translate(
            &mut cm,
            vec![tool],
            Vector3::Z,
            10.0,
            TransformOptions::default(),
        )
        .expect("tz");
        let notched = crate::operations::boolean::boolean_operation(
            &mut cm,
            base,
            tool,
            crate::operations::boolean::BooleanOp::Difference,
            crate::operations::boolean::BooleanOptions::default(),
        )
        .expect("notch");
        let ccv_v = vertex_near(&cm, 0.0, 0.0, 0.0);
        let ccv_faces = faces_at_vertex(&cm, notched, ccv_v);
        let ccv_outward =
            compute_corner_outward_normal(&cm, Point3::ZERO, &ccv_faces).expect("concave outward");
        // The face-normal sum at the re-entrant corner must already point into
        // the pocket (+,+,+) — the property that makes the planar cap
        // convexity-agnostic.
        assert!(
            ccv_outward.dot(&Vector3::new(1.0, 1.0, 1.0)) > 0.0,
            "re-entrant corner outward must point into the pocket; got {ccv_outward:?}"
        );
        let ccv_edges = edges_at_vertex(&cm, notched, ccv_v);
        assert_eq!(ccv_edges.len(), 3, "re-entrant corner has 3 edges");
        assert_eq!(
            classify_planar_corner_kind(&cm, ccv_v, &ccv_edges, ccv_outward),
            BlendVertexKind::ConcaveCorner { degree: 3 },
            "re-entrant notch corner must classify concave"
        );
    }

    #[test]
    fn test_chamfer_validation_rejects_zero_distance() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let result = builder.create_box_3d(10.0, 10.0, 10.0);
        let solid_id = match result {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("Failed to create box"),
        };

        // Get any edge from the model
        let edges: Vec<EdgeId> = model.edges.iter().map(|(id, _)| id).collect();
        assert!(!edges.is_empty(), "Box should have edges");

        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(0.0),
            ..Default::default()
        };

        let result = chamfer_edges(&mut model, solid_id, vec![edges[0]], options);
        assert!(result.is_err(), "Zero distance should be rejected");
    }

    #[test]
    fn test_chamfer_validation_rejects_negative_distance() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let result = builder.create_box_3d(10.0, 10.0, 10.0);
        let solid_id = match result {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("Failed to create box"),
        };

        let edges: Vec<EdgeId> = model.edges.iter().map(|(id, _)| id).collect();

        let options = ChamferOptions {
            chamfer_type: ChamferType::EqualDistance(-1.0),
            ..Default::default()
        };

        let result = chamfer_edges(&mut model, solid_id, vec![edges[0]], options);
        assert!(result.is_err(), "Negative distance should be rejected");
    }

    #[test]
    fn test_chamfer_validation_rejects_invalid_angle() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let result = builder.create_box_3d(10.0, 10.0, 10.0);
        let solid_id = match result {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("Failed to create box"),
        };

        let edges: Vec<EdgeId> = model.edges.iter().map(|(id, _)| id).collect();

        // Angle >= π should be rejected
        let options = ChamferOptions {
            chamfer_type: ChamferType::Angle(std::f64::consts::PI),
            ..Default::default()
        };

        let result = chamfer_edges(&mut model, solid_id, vec![edges[0]], options);
        assert!(result.is_err(), "Angle >= π should be rejected");
    }

    #[test]
    fn test_chamfer_validation_nonexistent_solid() {
        let mut model = BRepModel::new();
        let fake_solid = SolidId::from(999u32);
        let fake_edge = EdgeId::from(0u32);

        let options = ChamferOptions::default();
        let result = chamfer_edges(&mut model, fake_solid, vec![fake_edge], options);
        assert!(result.is_err(), "Nonexistent solid should be rejected");
    }

    #[test]
    fn test_get_adjacent_faces_finds_shared_edge() {
        let mut model = BRepModel::new();
        let mut builder = TopologyBuilder::new(&mut model);
        let result = builder.create_box_3d(10.0, 10.0, 10.0);
        let solid_id = match result {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            _ => panic!("Failed to create box"),
        };

        // Get an edge that should be shared by exactly 2 faces
        let edges: Vec<EdgeId> = model.edges.iter().map(|(id, _)| id).collect();
        if edges.is_empty() {
            return; // Skip if box creation didn't produce edges
        }

        let result = get_adjacent_faces(&model, solid_id, edges[0]);
        match result {
            Ok((f1, f2)) => {
                assert_ne!(f1, f2, "Adjacent faces must be different");
            }
            Err(_) => {
                // Edge may not be in a face loop depending on box topology builder
                // This is acceptable — the function correctly reports the error
            }
        }
    }

    #[test]
    fn test_compute_face_angle_perpendicular_box() {
        use crate::primitives::surface::Plane;

        let mut model = BRepModel::new();

        // Create two perpendicular planes (like box faces)
        let plane1 = Plane::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            Vector3::new(1.0, 0.0, 0.0),
        )
        .unwrap();
        let plane2 = Plane::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
        )
        .unwrap();

        let s1 = model.surfaces.add(Box::new(plane1));
        let s2 = model.surfaces.add(Box::new(plane2));

        // Create a shared edge along x-axis
        use crate::primitives::curve::Line;
        let line = Line::new(Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0));
        let curve_id = model.curves.add(Box::new(line));

        let v1 = model.vertices.add(0.0, 0.0, 0.0);
        let v2 = model.vertices.add(10.0, 0.0, 0.0);

        let edge = Edge::new_auto_range(0, v1, v2, curve_id, EdgeOrientation::Forward);
        let edge_id = model.edges.add(edge);

        // Loop orientations representing a *convex* 90° edge under
        // the right-hand-rule convention `robust_face_angle` enforces.
        // For the +Z and +Y faces of a notional box sharing the edge
        // along +X: walking the +Z face's outer loop CCW (viewed from
        // +Z) traverses this edge in −X, and walking the +Y face's
        // loop CCW (viewed from +Y) traverses it in +X. The curve is
        // parameterized in +X, so loop1 carries it backward and loop2
        // carries it forward.
        //
        // The previous test set both loops in the inverse orientation,
        // which under the new signed-dihedral formulation models a
        // concave (interior-of-an-L) corner. The unsigned `π−acos`
        // formula returned `π/2` regardless of orientation, masking
        // the mistake.
        let mut loop1 = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
        loop1.add_edge(edge_id, false);
        let loop1_id = model.loops.add(loop1);

        let mut loop2 = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
        loop2.add_edge(edge_id, true);
        let loop2_id = model.loops.add(loop2);

        let face1 = Face::new(0, s1, loop1_id, FaceOrientation::Forward);
        let face1_id = model.faces.add(face1);

        let face2 = Face::new(0, s2, loop2_id, FaceOrientation::Forward);
        let face2_id = model.faces.add(face2);

        // Interior dihedral of a convex 90° corner is π/2 — the apex
        // angle of the chamfer triangle sitting in the solid material
        // between the two faces. `compute_face_angle` returns
        // `π − signed_dihedral`, so signed = +π/2 (convex) yields π/2.
        let angle = compute_face_angle(&model, edge_id, face1_id, face2_id).unwrap();
        let expected = std::f64::consts::FRAC_PI_2;
        assert!(
            (angle - expected).abs() < 1e-6,
            "Convex perpendicular faces: expected π/2 ({expected:.6}), got {angle:.6}"
        );
    }

    #[test]
    fn test_ruled_chamfer_surface_creation() {
        let mut model = BRepModel::new();

        let data = ChamferData {
            offset_points1: vec![
                Point3::new(0.0, 0.0, 1.0),
                Point3::new(5.0, 0.0, 1.0),
                Point3::new(10.0, 0.0, 1.0),
            ],
            offset_points2: vec![
                Point3::new(0.0, 1.0, 0.0),
                Point3::new(5.0, 1.0, 0.0),
                Point3::new(10.0, 1.0, 0.0),
            ],
            parameters: vec![0.0, 0.5, 1.0],
            normals1: vec![Vector3::new(0.0, 0.0, 1.0); 3],
            normals2: vec![Vector3::new(0.0, 1.0, 0.0); 3],
        };

        let surface = create_ruled_chamfer_surface(&mut model, &data).unwrap();

        // At v=0 (curve1): should be near offset_points1
        let p0 = surface.point_at(0.0, 0.0).unwrap();
        assert!(
            (p0.x - 0.0).abs() < 1e-10 && (p0.z - 1.0).abs() < 1e-10,
            "v=0, u=0 should be on curve1 start"
        );

        // At v=1 (curve2): should be near offset_points2
        let p1 = surface.point_at(0.0, 1.0).unwrap();
        assert!(
            (p1.y - 1.0).abs() < 1e-10 && (p1.z - 0.0).abs() < 1e-10,
            "v=1, u=0 should be on curve2 start"
        );

        // At v=0.5: midpoint interpolation
        let pm = surface.point_at(0.5, 0.5).unwrap();
        assert!(
            (pm.x - 5.0).abs() < 1e-10,
            "Midpoint x should be 5.0, got {}",
            pm.x
        );
    }

    /// The ruled chamfer surface must pass through EVERY sampled offset point,
    /// not just the two endpoints.
    ///
    /// `test_ruled_chamfer_surface_creation` above cannot see this: its three
    /// samples are collinear, so a chord through the endpoints hits them all.
    /// This fixture is the real shape — eleven samples on a 90° arc, exactly
    /// what `compute_chamfer_offsets` produces for a chamfered arc edge (it
    /// takes `num_samples = 10`, hence eleven points, at uniform curve
    /// parameters). Pre-fix, `point_at(0.5, 0.0)` returned the CHORD midpoint,
    /// a full sagitta (2.6 mm on this r=9 trail) away from `offset_points1[5]`.
    ///
    /// The uniform parameterisation is what makes sample `i` land at `u = i/10`
    /// on both rails, so the assertion sweeps every station rather than only
    /// the middle one.
    #[test]
    fn ruled_chamfer_surface_passes_through_sampled_arc_points() {
        use std::f64::consts::FRAC_PI_2;

        const SAMPLES: usize = 11;
        // Cap-side rail: the r=9 trail 1 mm inside an r=10 quarter rim at
        // z = 20. Wall-side rail: the r=10 quarter rim itself, 1 mm down.
        let ring = |radius: f64, z: f64| -> Vec<Point3> {
            (0..SAMPLES)
                .map(|i| {
                    let a = FRAC_PI_2 * (i as f64 / (SAMPLES - 1) as f64);
                    Point3::new(radius * a.cos(), radius * a.sin(), z)
                })
                .collect()
        };
        let offset_points1 = ring(9.0, 20.0);
        let offset_points2 = ring(10.0, 19.0);

        let mut model = BRepModel::new();
        let data = ChamferData {
            offset_points1: offset_points1.clone(),
            offset_points2: offset_points2.clone(),
            parameters: (0..SAMPLES)
                .map(|i| i as f64 / (SAMPLES - 1) as f64)
                .collect(),
            normals1: vec![Vector3::new(0.0, 0.0, 1.0); SAMPLES],
            normals2: vec![Vector3::new(1.0, 0.0, 0.0); SAMPLES],
        };

        let surface = match create_ruled_chamfer_surface(&mut model, &data) {
            Ok(s) => s,
            Err(e) => panic!("curved-rail chamfer surface must build: {e:?}"),
        };
        let tol = crate::math::Tolerance::default().distance();

        // The headline: the middle sample, where a chord is furthest from the
        // arc it replaced.
        let mid = match surface.point_at(0.5, 0.0) {
            Ok(p) => p,
            Err(e) => panic!("surface evaluation at (0.5, 0.0) failed: {e:?}"),
        };
        let expected_mid = offset_points1[SAMPLES / 2];
        assert!(
            mid.distance(&expected_mid) <= tol,
            "surface(u=0.5, v=0) must be offset_points1[5] {expected_mid:?}; got \
             {mid:?} ({} away). A chord rail returns the chord midpoint, one \
             sagitta off the arc.",
            mid.distance(&expected_mid)
        );

        // Every station on both rails.
        for i in 0..SAMPLES {
            let u = i as f64 / (SAMPLES - 1) as f64;
            let on_rail1 = match surface.point_at(u, 0.0) {
                Ok(p) => p,
                Err(e) => panic!("surface evaluation at (u={u}, v=0) failed: {e:?}"),
            };
            let on_rail2 = match surface.point_at(u, 1.0) {
                Ok(p) => p,
                Err(e) => panic!("surface evaluation at (u={u}, v=1) failed: {e:?}"),
            };
            assert!(
                on_rail1.distance(&offset_points1[i]) <= tol,
                "v=0 rail must pass through offset_points1[{i}] \
                 {:?}; got {on_rail1:?}",
                offset_points1[i]
            );
            assert!(
                on_rail2.distance(&offset_points2[i]) <= tol,
                "v=1 rail must pass through offset_points2[{i}] \
                 {:?}; got {on_rail2:?}",
                offset_points2[i]
            );
        }
    }

    /// A rail sampled on a straight edge must still be classified straight, so
    /// `create_ruled_chamfer_surface` keeps `Line::new(first, last)` and every
    /// straight-edge chamfer stays bit-identical.
    #[test]
    fn collinear_offset_samples_still_produce_a_line_rail() {
        use crate::primitives::curve::Line;
        use crate::primitives::surface::RuledSurface;

        let straight: Vec<Point3> = (0..11).map(|i| Point3::new(i as f64, 0.0, 1.0)).collect();
        let straight2: Vec<Point3> = (0..11).map(|i| Point3::new(i as f64, 1.0, 0.0)).collect();
        assert!(
            rail_is_straight(&straight),
            "samples along a line must classify as a straight rail"
        );

        let mut model = BRepModel::new();
        let data = ChamferData {
            offset_points1: straight.clone(),
            offset_points2: straight2.clone(),
            parameters: (0..11).map(|i| i as f64 / 10.0).collect(),
            normals1: vec![Vector3::new(0.0, 0.0, 1.0); 11],
            normals2: vec![Vector3::new(0.0, 1.0, 0.0); 11],
        };
        let surface = match create_ruled_chamfer_surface(&mut model, &data) {
            Ok(s) => s,
            Err(e) => panic!("straight-rail chamfer surface must build: {e:?}"),
        };
        let ruled = match surface.as_any().downcast_ref::<RuledSurface>() {
            Some(r) => r,
            None => panic!("chamfer surface must be a RuledSurface"),
        };
        for (which, rail) in [(1u8, &ruled.curve1), (2u8, &ruled.curve2)] {
            let line = match rail.as_any().downcast_ref::<Line>() {
                Some(l) => l,
                None => panic!(
                    "rail {which} of a straight-edge chamfer must stay a Line, not \
                     an interpolated curve — straight-edge results must not move"
                ),
            };
            let src = if which == 1 { &straight } else { &straight2 };
            assert_eq!(line.start, src[0], "rail {which} start");
            assert_eq!(line.end, src[10], "rail {which} end");
        }
    }

    /// The classifier must not call an arc straight. Without this, the fix
    /// silently degrades to the pre-fix chord on any edge whose sagitta is
    /// small but real.
    #[test]
    fn arc_samples_are_not_classified_straight() {
        use std::f64::consts::FRAC_PI_2;
        let arc: Vec<Point3> = (0..11)
            .map(|i| {
                let a = FRAC_PI_2 * (i as f64 / 10.0);
                Point3::new(9.0 * a.cos(), 9.0 * a.sin(), 0.0)
            })
            .collect();
        assert!(
            !rail_is_straight(&arc),
            "samples on a 90° arc of r=9 stand 2.6 mm off their chord — that is \
             a curved rail"
        );
    }

    /// A 90° pie slice (r=10) extruded 20 mm, and its top arc edge — the
    /// smallest solid carrying an OPEN curved edge with a well-formed
    /// four-face neighbourhood. Mirrors the fixture in
    /// `tests/chamfer_curved_edge.rs`, kept here so these unit tests drive
    /// `compute_chamfer_offsets` directly rather than through the whole op.
    fn pie_slice_with_top_arc(model: &mut BRepModel) -> (SolidId, EdgeId) {
        use crate::operations::{extrude_profile, ExtrudeOptions};
        use crate::primitives::curve::{Arc, Line, ParameterRange};
        use crate::primitives::edge::{Edge, EdgeOrientation};
        use std::f64::consts::FRAC_PI_2;

        const R: f64 = 10.0;
        const H: f64 = 20.0;

        let centre = model.vertices.add(0.0, 0.0, 0.0);
        let start = model.vertices.add(R, 0.0, 0.0);
        let end_p = Point3::new(R * FRAC_PI_2.cos(), R * FRAC_PI_2.sin(), 0.0);
        let end = model.vertices.add(end_p.x, end_p.y, end_p.z);

        let arc = match Arc::new(Point3::ORIGIN, Vector3::Z, R, 0.0, FRAC_PI_2) {
            Ok(a) => a,
            Err(e) => panic!("quarter arc: {e:?}"),
        };
        let arc_curve = model.curves.add(Box::new(arc));
        let e_arc = model.edges.add(Edge::new(
            0,
            start,
            end,
            arc_curve,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        let r1 = model.curves.add(Box::new(Line::new(end_p, Point3::ORIGIN)));
        let e_r1 = model.edges.add(Edge::new(
            0,
            end,
            centre,
            r1,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        let r2 = model.curves.add(Box::new(Line::new(
            Point3::ORIGIN,
            Point3::new(R, 0.0, 0.0),
        )));
        let e_r2 = model.edges.add(Edge::new(
            0,
            centre,
            start,
            r2,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));

        let solid = match extrude_profile(
            model,
            vec![e_arc, e_r1, e_r2],
            ExtrudeOptions {
                direction: Vector3::Z,
                distance: H,
                ..Default::default()
            },
        ) {
            Ok(s) => s,
            Err(e) => panic!("extrude the pie slice: {e:?}"),
        };

        // The top arc: the one non-straight edge with both ends at z = H.
        let mut found: Vec<EdgeId> = Vec::new();
        for (eid, edge) in model.edges.iter() {
            if edge.is_loop() {
                continue;
            }
            let (Some(v0), Some(v1)) = (
                model.vertices.get(edge.start_vertex),
                model.vertices.get(edge.end_vertex),
            ) else {
                continue;
            };
            if (v0.position[2] - H).abs() > 1e-9 || (v1.position[2] - H).abs() > 1e-9 {
                continue;
            }
            let is_curved = model
                .curves
                .get(edge.curve_id)
                .is_some_and(|c| c.type_name() != "Line");
            if is_curved {
                found.push(eid);
            }
        }
        assert_eq!(
            found.len(),
            1,
            "the extruded pie slice must expose exactly one curved top edge; got {found:?}"
        );
        (solid, found[0])
    }

    /// A corner miter override on a CURVED offset rail must be refused, not
    /// chorded.
    ///
    /// The miter path replaces one endpoint of a rail and then re-interpolates
    /// every interior sample LINEARLY between the endpoints. On a straight rail
    /// that is exact. On a curved one it is the chord flattening this whole
    /// change exists to remove, applied after the fact — the boundary would
    /// come back off its own face.
    ///
    /// The same call WITHOUT the override is asserted to succeed first, so the
    /// refusal is attributable to the override and not to the edge.
    #[test]
    fn miter_override_on_a_curved_rail_is_refused() {
        let mut model = BRepModel::new();
        let (solid, arc) = pie_slice_with_top_arc(&mut model);
        let (face1, face2) = match get_adjacent_faces(&model, solid, arc) {
            Ok(f) => f,
            Err(e) => panic!("adjacent faces of the top arc: {e:?}"),
        };
        let edge = match model.edges.get(arc) {
            Some(e) => e.clone(),
            None => panic!("top arc edge"),
        };

        // Control: the same edge, same distances, no overrides.
        let clean = match compute_chamfer_offsets(&model, &edge, arc, face1, face2, 1.0, 1.0, None)
        {
            Ok(d) => d,
            Err(e) => panic!("the curved edge itself must offset cleanly: {e:?}"),
        };
        assert!(
            !rail_is_straight(&clean.offset_points1),
            "precondition: face {face1}'s offset rail must be curved"
        );

        // A plausible mitered endpoint: the natural offset endpoint, nudged.
        let v_at_t0 = if edge.orientation.is_forward() {
            edge.start_vertex
        } else {
            edge.end_vertex
        };
        let mitered = clean.offset_points1[0] + Vector3::new(0.1, 0.0, 0.0);
        let mut overrides: MiterOverrideMap = HashMap::new();
        overrides.insert(
            MiterKey {
                edge: arc,
                vertex: v_at_t0,
                face: face1,
            },
            mitered,
        );

        match compute_chamfer_offsets(&model, &edge, arc, face1, face2, 1.0, 1.0, Some(&overrides))
        {
            Err(OperationError::NotImplemented(msg)) => {
                assert!(
                    msg.contains(&arc.to_string()) && msg.contains(&face1.to_string()),
                    "the refusal must name the edge ({arc}) and the face ({face1}); got: {msg}"
                );
                assert!(
                    msg.contains("CURVED"),
                    "the refusal must say WHY it refuses; got: {msg}"
                );
                assert!(
                    !msg.contains("  "),
                    "the refusal must not ship runs of absorbed indentation; got: {msg}"
                );
            }
            Err(other) => panic!(
                "a miter override on a curved rail must refuse as NotImplemented; got {other:?}"
            ),
            Ok(data) => panic!(
                "a miter override on a curved rail was ACCEPTED and the rail chorded: \
                 {} samples, straight = {}",
                data.offset_points1.len(),
                rail_is_straight(&data.offset_points1)
            ),
        }
    }

    /// An offset trail that closes on itself must be refused, not handed to
    /// the straight branch — and a boolean-trimmed sub-arc must no longer
    /// produce one.
    ///
    /// The fixture is a cylinder with a chord cut off it by a boolean, whose
    /// surviving top rim is an OPEN edge still carried by the full `Circle`.
    /// Two things are asserted on it, in order:
    ///
    /// 1. **The sub-arc offsets, and its trail does NOT close.** `sample_at`
    ///    walks `Edge::param_range`, so the trail spans the arc the solid
    ///    actually has. Before that fix the walk went all the way round the
    ///    circle and the trail returned to its own start — measured 2.2e-15
    ///    apart — which is what drove this refusal on an edge that had done
    ///    nothing wrong.
    /// 2. **An edge that genuinely spans its curve's full period still
    ///    refuses.** The same edge, cloned with `param_range` widened to
    ///    `[0, 1]`, is a seam-less closed rim arriving at the open-edge path.
    ///    Its trail has no chord: `rail_is_straight` has no direction to
    ///    measure against, answers "straight", and `build_rail_curve` would
    ///    mint a ZERO-LENGTH `Line` as the carrier rail under a full boundary
    ///    — a wrong answer wearing the shape of a successful chamfer. Closed
    ///    rims have their own pipeline (`create_closed_edge_chamfer`); this
    ///    path refuses by name.
    #[test]
    fn an_offset_trail_that_closes_on_itself_is_refused() {
        use crate::math::Matrix4;
        use crate::operations::{
            boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
        };

        const R: f64 = 10.0;
        const H: f64 = 20.0;

        let mut model = BRepModel::new();
        let cyl = match TopologyBuilder::new(&mut model).create_cylinder_3d(
            Point3::ORIGIN,
            Vector3::Z,
            R,
            H,
        ) {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            other => panic!("cylinder: {other:?}"),
        };
        let cutter = match TopologyBuilder::new(&mut model).create_box_3d(33.0, 60.0, H + 10.0) {
            Ok(crate::primitives::topology_builder::GeometryId::Solid(id)) => id,
            other => panic!("cutter box: {other:?}"),
        };
        if let Err(e) = transform_solid(
            &mut model,
            cutter,
            Matrix4::from_translation(&Vector3::new(23.5, 0.0, 0.5 * H)),
            TransformOptions::default(),
        ) {
            panic!("translate cutter: {e:?}");
        }
        let cut = match boolean_operation(
            &mut model,
            cyl,
            cutter,
            BooleanOp::Difference,
            BooleanOptions::default(),
        ) {
            Ok(s) => s,
            Err(e) => panic!("chord difference: {e:?}"),
        };

        // An OPEN rim edge whose carrier is the full circle.
        let mut target: Option<EdgeId> = None;
        for (eid, edge) in model.edges.iter() {
            if edge.is_loop() {
                continue;
            }
            let (Some(v0), Some(v1)) = (
                model.vertices.get(edge.start_vertex),
                model.vertices.get(edge.end_vertex),
            ) else {
                continue;
            };
            if (v0.position[2] - H).abs() > 1e-9 || (v1.position[2] - H).abs() > 1e-9 {
                continue;
            }
            if model
                .curves
                .get(edge.curve_id)
                .is_some_and(|c| c.type_name() == "Circle")
            {
                target = Some(eid);
                break;
            }
        }
        let Some(target) = target else {
            panic!("fixture must leave an open rim edge carried by a full Circle")
        };
        let edge = match model.edges.get(target) {
            Some(e) => e.clone(),
            None => panic!("target edge"),
        };
        assert!(
            edge.param_range.start > 0.0 || edge.param_range.end < 1.0,
            "precondition: the target must be a TRIMMED sub-arc of its circle; \
             range is [{}, {}]",
            edge.param_range.start,
            edge.param_range.end
        );
        let (face1, face2) = match get_adjacent_faces(&model, cut, target) {
            Ok(f) => f,
            Err(e) => panic!("adjacent faces of the rim arc: {e:?}"),
        };

        // 1. The trimmed sub-arc offsets, and its trail is OPEN.
        let open =
            match compute_chamfer_offsets(&model, &edge, target, face1, face2, 1.0, 1.0, None) {
                Ok(d) => d,
                Err(e) => panic!(
                    "the boolean-trimmed rim sub-arc must offset over its OWN parameter \
                 range, not refuse; got {e:?}"
                ),
            };
        let first = open.offset_points1[0];
        let last = open.offset_points1[open.offset_points1.len() - 1];
        assert!(
            first.distance(&last) > 1.0,
            "the sub-arc's offset trail must span the arc the solid HAS, so its \
             ends stand apart; they are {} apart over {} samples. A trail that \
             returns to its own start means the walk went round the whole circle.",
            first.distance(&last),
            open.offset_points1.len()
        );

        // 2. The SAME edge widened to its curve's full period still refuses.
        let mut closed = edge.clone();
        closed.param_range = crate::primitives::curve::ParameterRange::new(0.0, 1.0);
        closed.invalidate_length_cache();

        match compute_chamfer_offsets(&model, &closed, target, face1, face2, 1.0, 1.0, None) {
            Err(OperationError::NotImplemented(msg)) => {
                assert!(
                    msg.contains(&target.to_string()) && msg.contains("closes on"),
                    "the refusal must name the edge ({target}) and the closed trail; got: {msg}"
                );
                // The refusal's job is to report what was MEASURED, not to
                // assert a cause: the sample count, the chord it measured and
                // the tolerance it compared against must all be in the text.
                let tol = crate::math::Tolerance::default().distance();
                assert!(
                    msg.contains("11 samples"),
                    "the refusal must report the sample count it measured; got: {msg}"
                );
                assert!(
                    msg.contains(&tol.to_string()) && msg.contains("tolerance"),
                    "the refusal must report the tolerance it compared against \
                     ({tol}); got: {msg}"
                );
                assert!(
                    msg.contains(" apart"),
                    "the refusal must report the chord it measured; got: {msg}"
                );
                assert!(
                    msg.contains("degenerate"),
                    "the refusal must offer the degenerate-edge reading alongside \
                     the closed-rim one, not assert a single cause; got: {msg}"
                );
                assert!(
                    !msg.contains("  "),
                    "the refusal must not ship runs of absorbed indentation; got: {msg}"
                );
            }
            Err(other) => {
                panic!("a closed offset trail must refuse as NotImplemented; got {other:?}")
            }
            Ok(data) => {
                let first = data.offset_points1[0];
                let last = data.offset_points1[data.offset_points1.len() - 1];
                panic!(
                    "a closed offset trail was ACCEPTED: {} samples whose ends are \
                     {} apart, classified straight = {}. A rail that returns to its \
                     own start carries no chord to build a carrier surface along.",
                    data.offset_points1.len(),
                    first.distance(&last),
                    rail_is_straight(&data.offset_points1),
                )
            }
        }
    }

    /// Re-express the pie slice's top arc as a SUB-RANGE of a full circle,
    /// exactly as a boolean-trimmed rim edge is carried, and hand back the
    /// quarter's angular span.
    ///
    /// The point set does not move: the edge keeps its vertices, its faces and
    /// its surfaces, and every point it evaluates. Only the PARAMETERISATION
    /// changes — from an `Arc` that is its own curve over `[0, 1]` to a
    /// `Circle` walked over `param_range` `[0, 0.25]`. That is the single
    /// variable under test, so anything that changes in the chamfer is caused
    /// by the parameterisation and by nothing else.
    ///
    /// The swap is VERIFIED, not asserted by construction: the rebuilt
    /// (curve, range, orientation) triple is measured against the edge's own
    /// `evaluate` at eleven stations before the fixture is handed out. A
    /// fixture that silently re-shaped the edge would fail here rather than
    /// mint a green test on different geometry.
    fn retarget_top_arc_onto_a_full_circle(
        model: &mut BRepModel,
        arc_id: EdgeId,
        height: f64,
        radius: f64,
    ) -> (f64, f64) {
        use crate::primitives::curve::{Circle, ParameterRange};

        let before: Vec<Point3> = (0..=10)
            .map(|i| {
                let t = i as f64 / 10.0;
                match model.edges.get(arc_id) {
                    Some(e) => match e.evaluate(t, &model.curves) {
                        Ok(p) => p,
                        Err(err) => panic!("edge {arc_id} evaluate at t={t}: {err:?}"),
                    },
                    None => panic!("edge {arc_id} missing"),
                }
            })
            .collect();

        let circle = match Circle::new(Point3::new(0.0, 0.0, height), Vector3::Z, radius) {
            Ok(c) => c,
            Err(e) => panic!("full circle: {e:?}"),
        };
        let circle_id = model.curves.add(Box::new(circle));

        let Some(edge) = model.edges.get_mut(arc_id) else {
            panic!("edge {arc_id} missing")
        };
        edge.curve_id = circle_id;
        edge.orientation = EdgeOrientation::Forward;
        edge.param_range = ParameterRange::new(0.0, 0.25);
        edge.invalidate_length_cache();

        for (i, expected) in before.iter().enumerate() {
            let t = i as f64 / 10.0;
            let got = match model.edges.get(arc_id) {
                Some(e) => match e.evaluate(t, &model.curves) {
                    Ok(p) => p,
                    Err(err) => panic!("re-expressed edge evaluate at t={t}: {err:?}"),
                },
                None => panic!("edge {arc_id} missing"),
            };
            assert!(
                got.distance(expected) < 1e-12,
                "the re-expressed edge must trace the SAME points: at t={t} it \
                 gives {got:?}, the original gave {expected:?}"
            );
        }

        (0.0, std::f64::consts::FRAC_PI_2)
    }

    /// Angle of `p` about the +Z axis, normalised to `[0, 2π)`.
    fn polar_angle(p: &Point3) -> f64 {
        let a = p.y.atan2(p.x);
        if a < 0.0 {
            a + std::f64::consts::TAU
        } else {
            a
        }
    }

    /// **The offset trails must stay inside the edge's parameter range.**
    ///
    /// `compute_chamfer_offsets` samples `t = i/n` and used to hand that
    /// straight to the edge's CURVE. For an edge that is its own curve over
    /// `[0, 1]` those agree; for a rim arc trimmed out of a full `Circle` by a
    /// boolean — the ordinary case — `t` walks the WHOLE circle and the
    /// chamfer is built for material the edge does not span.
    ///
    /// The fixture is the pie slice whose top arc has been re-expressed as
    /// `param_range = [0, 0.25]` on a full circle. Same solid, same points,
    /// same faces; only the parameterisation differs, and the chamfer must not
    /// notice.
    #[test]
    fn chamfer_offsets_stay_inside_the_edges_parameter_range() {
        const R: f64 = 10.0;
        const H: f64 = 20.0;

        let mut model = BRepModel::new();
        let (solid, arc) = pie_slice_with_top_arc(&mut model);

        // The reference answer, from the edge that IS its own curve.
        let (face1, face2) = match get_adjacent_faces(&model, solid, arc) {
            Ok(f) => f,
            Err(e) => panic!("adjacent faces of the top arc: {e:?}"),
        };
        let arc_edge = match model.edges.get(arc) {
            Some(e) => e.clone(),
            None => panic!("top arc edge"),
        };
        let reference =
            match compute_chamfer_offsets(&model, &arc_edge, arc, face1, face2, 1.0, 1.0, None) {
                Ok(d) => d,
                Err(e) => panic!("the arc-carried edge must offset cleanly: {e:?}"),
            };

        let (span_start, span_end) = retarget_top_arc_onto_a_full_circle(&mut model, arc, H, R);
        let trimmed = match model.edges.get(arc) {
            Some(e) => e.clone(),
            None => panic!("top arc edge"),
        };
        assert!(
            model
                .curves
                .get(trimmed.curve_id)
                .is_some_and(|c| c.type_name() == "Circle"),
            "precondition: the target must now be carried by a FULL circle"
        );
        assert!(
            trimmed.param_range.start < trimmed.param_range.end,
            "precondition: a non-wrapping sub-range; got [{}, {}]",
            trimmed.param_range.start,
            trimmed.param_range.end
        );

        let data =
            match compute_chamfer_offsets(&model, &trimmed, arc, face1, face2, 1.0, 1.0, None) {
                Ok(d) => d,
                Err(e) => panic!(
                    "the SAME edge, re-expressed as a sub-range of its circle, must \
                     offset the same way; got {e:?}"
                ),
            };

        // 1. Every sample of both trails lies inside the edge's angular span.
        let tol = 1e-9;
        for (side, points) in [(1, &data.offset_points1), (2, &data.offset_points2)] {
            for (i, p) in points.iter().enumerate() {
                let a = polar_angle(p);
                assert!(
                    a >= span_start - tol && a <= span_end + tol,
                    "offset trail {side} sample {i} sits at {a:.4} rad, outside the \
                     edge's span [{span_start:.4}, {span_end:.4}] rad. The edge spans \
                     a QUARTER of its circle; sampling the curve over [0, 1] walks \
                     all four."
                );
            }
        }

        // 2. Same count, and the same points, as the arc-carried edge: a
        //    re-parameterisation is not allowed to move the chamfer at all.
        assert_eq!(
            data.offset_points1.len(),
            reference.offset_points1.len(),
            "re-expressing the edge must not change the sample count"
        );
        for (i, (got, want)) in data
            .offset_points1
            .iter()
            .zip(reference.offset_points1.iter())
            .enumerate()
        {
            assert!(
                got.distance(want) < 1e-9,
                "offset trail 1 sample {i}: {got:?} from the circle-carried edge, \
                 {want:?} from the arc-carried one"
            );
        }
        for (i, (got, want)) in data
            .offset_points2
            .iter()
            .zip(reference.offset_points2.iter())
            .enumerate()
        {
            assert!(
                got.distance(want) < 1e-9,
                "offset trail 2 sample {i}: {got:?} from the circle-carried edge, \
                 {want:?} from the arc-carried one"
            );
        }
    }

    /// **The two sibling edge-walkers must read the EDGE, not its carrier.**
    ///
    /// `unit_dir_from_vertex` took `curve.tangent_at(0.0 / 1.0)` and
    /// `compute_face_angle` took `curve.point_at(0.5)`. Neither is
    /// `i as f64 / n`-shaped, so neither turned up in the sampling grep, but
    /// both are the same defect: on an edge that is a strict sub-range of its
    /// curve they read a parameter the edge does not contain. Here the
    /// re-expressed quarter's `t = 1` end sits at circle parameter 0.25 while
    /// the carrier's own `t = 1` is a full turn away, back at the start point,
    /// and its midpoint is diametrically opposite the arc.
    ///
    /// The arc-carried edge supplies the reference answers, so nothing here is
    /// a hand-computed expectation - except the two that are, and those are
    /// stated as geometry: the into-edge direction at a CCW quarter's far end
    /// is `+x`, and a convex 90 degree cap/wall edge has an interior angle of
    /// `pi/2`.
    #[test]
    fn sibling_edge_walkers_read_the_edges_own_parameter_range() {
        const R: f64 = 10.0;
        const H: f64 = 20.0;

        let mut model = BRepModel::new();
        let (solid, arc) = pie_slice_with_top_arc(&mut model);
        let edge = match model.edges.get(arc) {
            Some(e) => e.clone(),
            None => panic!("top arc edge"),
        };
        let (face1, face2) = match get_adjacent_faces(&model, solid, arc) {
            Ok(f) => f,
            Err(e) => panic!("adjacent faces of the top arc: {e:?}"),
        };

        let dir_start_ref = match unit_dir_from_vertex(&model, arc, edge.start_vertex) {
            Ok(d) => d,
            Err(e) => panic!("into-edge direction at the start vertex: {e:?}"),
        };
        let dir_end_ref = match unit_dir_from_vertex(&model, arc, edge.end_vertex) {
            Ok(d) => d,
            Err(e) => panic!("into-edge direction at the end vertex: {e:?}"),
        };
        let angle_ref = match compute_face_angle(&model, arc, face1, face2) {
            Ok(a) => a,
            Err(e) => panic!("face angle of the arc-carried edge: {e:?}"),
        };

        // The reference answers are the geometry, not just each other: the
        // quarter runs counter-clockwise from (R, 0) to (0, R), so walking INTO
        // it from its far end heads towards +x.
        assert!(
            (dir_end_ref - Vector3::new(1.0, 0.0, 0.0)).magnitude() < 1e-9,
            "into-edge direction at the quarter's far end must be +x; got {dir_end_ref:?}"
        );
        assert!(
            (angle_ref - std::f64::consts::FRAC_PI_2).abs() < 1e-9,
            "a convex 90 degree cap/wall edge has interior angle pi/2; got {angle_ref}"
        );

        let _ = retarget_top_arc_onto_a_full_circle(&mut model, arc, H, R);

        let dir_start = match unit_dir_from_vertex(&model, arc, edge.start_vertex) {
            Ok(d) => d,
            Err(e) => panic!("into-edge direction at the start vertex: {e:?}"),
        };
        let dir_end = match unit_dir_from_vertex(&model, arc, edge.end_vertex) {
            Ok(d) => d,
            Err(e) => panic!("into-edge direction at the end vertex: {e:?}"),
        };
        let angle = match compute_face_angle(&model, arc, face1, face2) {
            Ok(a) => a,
            Err(e) => panic!("face angle of the circle-carried edge: {e:?}"),
        };

        assert!(
            (dir_start - dir_start_ref).magnitude() < 1e-9,
            "into-edge direction at the START vertex must not depend on how the \
             edge is parameterised: {dir_start:?} from the circle-carried edge, \
             {dir_start_ref:?} from the arc-carried one"
        );
        assert!(
            (dir_end - dir_end_ref).magnitude() < 1e-9,
            "into-edge direction at the END vertex must not depend on how the \
             edge is parameterised: {dir_end:?} from the circle-carried edge, \
             {dir_end_ref:?} from the arc-carried one. The carrier's t = 1 is a \
             full turn on from the edge's own end."
        );
        assert!(
            (angle - angle_ref).abs() < 1e-9,
            "the dihedral must be measured at the EDGE's midpoint: {angle} from \
             the circle-carried edge, {angle_ref} from the arc-carried one"
        );
    }

    /// **The two vertex-tangent helpers must read the SAME end of the edge.**
    ///
    /// `unit_dir_from_vertex` and `edge_tangent_at_vertex` sit thirty lines
    /// apart and answer the same question in different words: what does the
    /// curve do at this edge's vertex. `edge_tangent_at_vertex` mapped
    /// `start_vertex` to `param_range.start`, which is only the start of the
    /// WALK on a `Forward` edge - a `Backward` edge begins at
    /// `param_range.end`. Its trailing `* -1.0` corrects the direction and
    /// never the evaluation point, so on a curved sub-range it reported the
    /// tangent at the far end of the arc.
    ///
    /// The fixture is the smallest thing that can tell the difference: one
    /// `Backward` edge over `[0, 0.25]` of a full circle, running from the
    /// 90-degree point to the 0-degree point. The two ends have PERPENDICULAR
    /// tangents (+/-x at 90 degrees, +/-y at 0 degrees), so reading the wrong
    /// end is not a sign error that a dot product can absorb - it is a right
    /// angle. The fixture verifies its own traversal before asserting
    /// anything.
    #[test]
    fn the_vertex_tangent_helpers_read_the_same_end_of_a_backward_edge() {
        use crate::primitives::curve::{Circle, ParameterRange};

        const R: f64 = 10.0;

        let mut model = BRepModel::new();
        let circle = match Circle::new(Point3::ORIGIN, Vector3::Z, R) {
            Ok(c) => c,
            Err(e) => panic!("full circle: {e:?}"),
        };
        let circle_id = model.curves.add(Box::new(circle));

        // t = 0 is the 90-degree point, t = 1 the 0-degree point: with
        // `Backward`, `edge_to_curve_parameter(t)` = `denormalize(1 - t)` =
        // `0.25 * (1 - t)`.
        let v90 = model.vertices.add(0.0, R, 0.0);
        let v0 = model.vertices.add(R, 0.0, 0.0);
        let eid = model.edges.add(Edge::new(
            0,
            v90,
            v0,
            circle_id,
            EdgeOrientation::Backward,
            ParameterRange::new(0.0, 0.25),
        ));
        let edge = match model.edges.get(eid) {
            Some(e) => e.clone(),
            None => panic!("edge {eid}"),
        };

        // The fixture verifies its own traversal: t = 0 must BE the start
        // vertex and t = 1 the end vertex, or the assertions below would be
        // measuring a differently-shaped edge.
        for (t, want) in [
            (0.0, Point3::new(0.0, R, 0.0)),
            (1.0, Point3::new(R, 0.0, 0.0)),
        ] {
            let got = match edge.evaluate(t, &model.curves) {
                Ok(p) => p,
                Err(e) => panic!("edge evaluate at t={t}: {e:?}"),
            };
            assert!(
                got.distance(&want) < 1e-12,
                "precondition: the edge must run from its start vertex at t = 0 to \
                 its end vertex at t = 1; at t={t} it gives {got:?}, wanted {want:?}"
            );
        }

        for (label, v) in [("start", edge.start_vertex), ("end", edge.end_vertex)] {
            let walk = match edge_tangent_at_vertex(&model, &edge, v) {
                Some(t) => t,
                None => panic!("edge_tangent_at_vertex at the {label} vertex"),
            };
            let into = match unit_dir_from_vertex(&model, eid, v) {
                Ok(d) => d,
                Err(e) => panic!("unit_dir_from_vertex at the {label} vertex: {e:?}"),
            };
            let cos = match (walk.normalize(), into.normalize()) {
                (Ok(a), Ok(b)) => a.dot(&b),
                _ => panic!("degenerate tangent at the {label} vertex"),
            };
            assert!(
                cos.abs() > 1.0 - 1e-9,
                "the two helpers must evaluate at the SAME end of the edge: at the \
                 {label} vertex `edge_tangent_at_vertex` gives {walk:?} and \
                 `unit_dir_from_vertex` gives {into:?}, which stand at cos = {cos} \
                 to each other. This edge's two ends have perpendicular tangents, \
                 so a cos near zero means one of them read the wrong end."
            );
        }

        // And the values themselves, as geometry: walking this edge means
        // leaving the 90-degree point towards +x and arriving at the
        // 0-degree point travelling towards -y.
        let walk_start = match edge_tangent_at_vertex(&model, &edge, edge.start_vertex) {
            Some(t) => t,
            None => panic!("walk tangent at the start vertex"),
        };
        let walk_end = match edge_tangent_at_vertex(&model, &edge, edge.end_vertex) {
            Some(t) => t,
            None => panic!("walk tangent at the end vertex"),
        };
        assert!(
            (walk_start - Vector3::new(1.0, 0.0, 0.0)).magnitude() < 1e-9,
            "the walk direction at the 90-degree end is +x; got {walk_start:?}"
        );
        assert!(
            (walk_end - Vector3::new(0.0, -1.0, 0.0)).magnitude() < 1e-9,
            "the walk direction at the 0-degree end is -y; got {walk_end:?}"
        );
    }

    // -------------------------------------------------------------------
    // Regression: EqualDistance chamfer must succeed on every edge of a
    // box independent of which adjacent face is FaceOrientation::Backward.
    //
    // Mirrors the fillet regression
    // `unit_box_every_edge_classifies_as_convex_ninety_degrees`. Unlike
    // fillet's old broken state, chamfer's `face_normal_at_point` already
    // applies the orientation flip and `compute_chamfer_offsets` derives
    // its in-face perpendicular via `n × t_loop` (not via the dihedral
    // sign), so the failure mode is not expected — this test pins that
    // good state and catches any future regression that re-introduces an
    // orientation-blind helper.
    //
    // Each iteration uses a freshly-built box; TopologyBuilder assigns
    // edge ids monotonically and deterministically, so the same id maps
    // to the same edge of every fresh box. The post-chamfer solid is
    // validated by `validate_chamfered_solid` (toggled on via
    // `common.validate_result`); any orientation, face-loop, or surgery
    // bug that produces a non-manifold result is caught there.
    // -------------------------------------------------------------------
    // Pin the convex-vs-concave behaviour of compute_face_angle under
    // the signed-dihedral formulation. The two test configurations
    // share *identical geometry* — same planes, same shared edge —
    // and differ only in loop orientation, which is what carries the
    // information about which side of the corner is solid material.
    //
    // The previous unsigned formula returned π/2 for both, silently
    // collapsing the convex and concave cases. That would have given
    // the DistanceAngle / Angle chamfer modes a wrong magnitude on
    // any concave edge they were applied to.
    #[test]
    fn compute_face_angle_distinguishes_convex_from_concave() {
        use crate::primitives::curve::Line;
        use crate::primitives::surface::Plane;

        // Shared geometry: two perpendicular planes meeting on the X
        // axis. Plane1 lies in the XY plane (normal +Z); Plane2 lies
        // in the XZ plane (normal +Y).
        let build = |loop1_forward: bool, loop2_forward: bool| -> f64 {
            let mut model = BRepModel::new();
            let plane1 = Plane::new(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                Vector3::new(1.0, 0.0, 0.0),
            )
            .unwrap();
            let plane2 = Plane::new(
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(1.0, 0.0, 0.0),
            )
            .unwrap();
            let s1 = model.surfaces.add(Box::new(plane1));
            let s2 = model.surfaces.add(Box::new(plane2));
            let line = Line::new(Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0));
            let curve_id = model.curves.add(Box::new(line));
            let v1 = model.vertices.add(0.0, 0.0, 0.0);
            let v2 = model.vertices.add(10.0, 0.0, 0.0);
            let edge = Edge::new_auto_range(0, v1, v2, curve_id, EdgeOrientation::Forward);
            let edge_id = model.edges.add(edge);

            let mut loop1 = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
            loop1.add_edge(edge_id, loop1_forward);
            let loop1_id = model.loops.add(loop1);
            let mut loop2 = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
            loop2.add_edge(edge_id, loop2_forward);
            let loop2_id = model.loops.add(loop2);

            let face1 = Face::new(0, s1, loop1_id, FaceOrientation::Forward);
            let face1_id = model.faces.add(face1);
            let face2 = Face::new(0, s2, loop2_id, FaceOrientation::Forward);
            let face2_id = model.faces.add(face2);

            compute_face_angle(&model, edge_id, face1_id, face2_id).unwrap()
        };

        // Convex configuration (canonical box edge): loop1 backward,
        // loop2 forward. Interior dihedral = π/2.
        let convex = build(false, true);
        assert!(
            (convex - std::f64::consts::FRAC_PI_2).abs() < 1e-6,
            "Convex 90° must give interior dihedral π/2, got {convex}"
        );

        // Concave configuration (interior of an L): loop1 forward,
        // loop2 backward. Interior dihedral = 3π/2. The signed
        // dihedral flips sign with loop orientation, and `π − signed`
        // moves the result into the (π, 2π) half-plane.
        let concave = build(true, false);
        let three_pi_over_two = 3.0 * std::f64::consts::FRAC_PI_2;
        assert!(
            (concave - three_pi_over_two).abs() < 1e-6,
            "Concave 90° must give interior dihedral 3π/2 \
             ({three_pi_over_two:.6}), got {concave}"
        );
    }

    #[test]
    fn unit_box_each_edge_chamfers_with_validation() {
        use std::collections::HashSet;

        // Collect unique edge ids for a 10×10×10 box (matches the rest
        // of the file's box scale, so the 0.5 chamfer distance stays
        // well under half the edge length validator).
        let probe_edges: Vec<EdgeId> = {
            let mut model = BRepModel::new();
            let mut builder = TopologyBuilder::new(&mut model);
            let solid_id = match builder.create_box_3d(10.0, 10.0, 10.0).unwrap() {
                crate::primitives::topology_builder::GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            };
            let solid = model.solids.get(solid_id).unwrap().clone();
            let shell = model.shells.get(solid.outer_shell).unwrap().clone();
            let mut seen: HashSet<EdgeId> = HashSet::new();
            for fid in &shell.faces {
                let face = model.faces.get(*fid).unwrap().clone();
                let outer_loop = model.loops.get(face.outer_loop).unwrap().clone();
                for e in &outer_loop.edges {
                    seen.insert(*e);
                }
            }
            assert_eq!(seen.len(), 12, "unit box has 12 edges, got {}", seen.len());
            seen.into_iter().collect()
        };

        // Chamfer each edge on a fresh box. The whole-solid validation
        // catches any orientation-induced non-manifold output.
        for edge_id in &probe_edges {
            let mut model = BRepModel::new();
            let mut builder = TopologyBuilder::new(&mut model);
            let solid_id = match builder.create_box_3d(10.0, 10.0, 10.0).unwrap() {
                crate::primitives::topology_builder::GeometryId::Solid(id) => id,
                other => panic!("expected solid, got {other:?}"),
            };

            let opts = ChamferOptions {
                common: CommonOptions {
                    validate_result: true,
                    ..CommonOptions::default()
                },
                chamfer_type: ChamferType::EqualDistance(0.5),
                distance1: 0.5,
                distance2: 0.5,
                symmetric: true,
                propagation: PropagationMode::None,
                preserve_edges: false,
                partial_corner_vertices: Vec::new(),
                seam_continuity: SeamContinuity::C0,
                first_faces: HashMap::new(),
                join_corners: true,
            };

            let result = chamfer_edges(&mut model, solid_id, vec![*edge_id], opts);
            assert!(
                result.is_ok(),
                "EqualDistance chamfer on edge {edge_id} failed: {result:?}. \
                 This is the regression class an orientation-blind face-normal \
                 helper would introduce — see fillet.rs::get_face_oriented_normal \
                 for the canonical pattern."
            );
            let chamfer_faces = result.unwrap();
            assert_eq!(
                chamfer_faces.len(),
                1,
                "EqualDistance chamfer of one edge produces exactly one face"
            );
        }
    }
}
