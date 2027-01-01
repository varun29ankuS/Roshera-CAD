//! Fillet Operations for B-Rep Models
//!
//! Creates smooth rounded transitions between faces (edge fillets) and
//! at vertices (vertex fillets/balls).
//!
//! # References
//! - Choi, B.K. & Ju, S.Y. (1989). Constant-radius blending in surface modeling. CAD.
//! - Vida, J. et al. (1994). A survey of blending methods using parametric surfaces. CAD.
//!
//! Indexed access into edge-list and surface-sample arrays is the canonical
//! idiom for fillet construction — all `arr[i]` sites use indices bounded
//! by edge count or sample density. Matches the numerical-kernel pattern
//! used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::blend_graph::{
    self, eased, BlendGraph, BlendRadius, BlendVertexKind, EdgeFilletProfile,
};
use super::chamfer::unit_dir_from_vertex;
use super::coaxial_rim::{self, Size};
use super::diagnostics::{
    BlendEdgeSkipReason, BlendFailure, MixedKindRejectDetail, SkippedBlendEdge, VertexBlendKindSet,
    VertexBlendUnsupportedReason,
};
use super::edge_blend_topology::{
    coalesce_smooth_cocurve_chains, into_own_shells, resolve_coalesced, splice_blend_edge,
    third_face_candidate_count, BlendEdgeSurgery,
};
use super::edge_room::{no_room_beside, short_across, short_beside, Short};
use super::feasibility;
use super::lifecycle::{self, OpSpec};
use super::mixed_kind_corner_cap::SeamContinuity;
use super::narrow_face::{close_strips, swallow};
use super::orientation::{orient_face_for_outward, orient_face_for_outward_at};
use super::section_round::{self, Section};
use super::{CommonOptions, OperationError, OperationResult};
use crate::math::{Matrix3, Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::{Arc, Curve, Line, ParameterRange},
    edge::{Edge, EdgeId, EdgeOrientation},
    face::{Face, FaceId},
    fillet_surfaces::{BallSection, CylindricalFillet, ToroidalFillet, VariableRadiusFillet},
    r#loop::{Loop, LoopType},
    solid::{BlendKind, SolidId},
    surface::{Cylinder, Sphere, Surface},
    topology_builder::BRepModel,
    vertex::VertexId,
};
use std::collections::{HashMap, HashSet};

// Import robust numerical methods
use super::fillet_clearance::{hole_under, into_face};
use super::fillet_order::{self, Recorded};
use super::fillet_robust::*;
use super::freeform_end::put_caps;
use super::mixed_corner::{too_narrow, Corners, MixedCornerShape, Swallowed};
use super::set_back_corner;
use super::slanted_end::{ends_on_its_faces, leaves_no_sliver, run_to_end_faces, Caps};
use super::strip_round::{self, Bridge};
use super::varying_round::{self, Course};
use super::wedge::{drop_swallowed, hidden_under, Swallowed as Hidden, Wedge};

/// Options for fillet operations
#[derive(Debug, Clone)]
pub struct FilletOptions {
    /// Common operation options
    pub common: CommonOptions,

    /// Type of fillet
    pub fillet_type: FilletType,

    /// Convenience radius field for constant fillets
    pub radius: f64,

    /// Propagation mode for edge selection
    pub propagation: PropagationMode,

    /// Whether to preserve sharp edges where fillets meet
    pub preserve_edges: bool,

    /// Quality level (affects tessellation)
    pub quality: FilletQuality,

    /// CF-β.5.2-A — opt-in: convex corner vertices at which the caller
    /// intends to leave a *partial-mixed* selection — i.e. fewer
    /// edges of this call's blend kind than the vertex's incident
    /// degree, knowing that a follow-up call of the opposite kind
    /// will close the corner. Listing a vertex here:
    ///
    /// 1. Carves the vertex out of the F2-γ.1 setback-aware corner
    ///    compatibility gate (otherwise the gate would reject this
    ///    selection as a same-corner multi-edge clash).
    /// 2. Stamps `original_v?_corner_shared = true` on every
    ///    `BlendEdgeSurgery` whose surgery endpoint matches an
    ///    opt-in vertex, so `splice_blend_edge` skips the V-side
    ///    cap insertion + corner-vertex removal at that endpoint
    ///    (V is preserved for the follow-up call to reference).
    /// 3. Registers the vertex into `Solid::pending_mixed_kind_corners`
    ///    on success so the post-flight `validate_result` carve-out
    ///    filters non-manifold-edge errors at these intentionally-
    ///    open intermediate corners (CF-β.4.2).
    ///
    /// Empty by default; standard single-edge / fully-selected
    /// multi-edge selections continue to operate exactly as
    /// before. The second of the two kind-mismatched calls
    /// auto-detects the partial-mixed corner via the
    /// `pending_mixed_kind_corners` set + the opposite-kind
    /// records on `Solid::blended_vertices`, so the caller does
    /// not need to repeat the opt-in there.
    pub partial_corner_vertices: Vec<VertexId>,

    /// CF-γ.1 — caller-selectable seam continuity at the mixed-kind
    /// cap's rim. Defaults to
    /// [`SeamContinuity::C0`] (planar N-gon cap — CF-β behaviour).
    /// Selecting [`SeamContinuity::G1`] opts into the CF-γ
    /// degenerate-bicubic NURBS cap whose tangent plane matches each
    /// neighbour at every rim sample. The flag is consulted at the
    /// mixed-kind dispatch site in `create_fillet_transitions`; on
    /// non-mixed-kind corners (homogeneous all-fillet corners that
    /// flow through `apply_apex_sphere_corner` /
    /// `apply_triangular_nurbs_corner`) it has no effect.
    pub seam_continuity: SeamContinuity,

    /// ALL-edges "round what it can" opt-in (live-dogfood fix,
    /// 2026-07-12). Set by the `fillet ALL edges` caller (the MCP
    /// tool / api-server when the request omits an explicit
    /// `edge_ids` list). When `true`, edges incident to a corner
    /// whose same-kind corner-patch synthesis is **not yet
    /// implemented** — a `ConcaveCorner { degree: 1 | 2 }`, a
    /// `Mixed` / `Cliff` corner, or a single-edge termination that
    /// is not a clean 3-valent corner — are PRE-DETECTED and
    /// SKIPPED before any pre-flight refusal or destructive surgery,
    /// and the rest of the selection is rounded. The skipped
    /// corners are reported through the `geometry_engine::blend`
    /// tracing target (never silently dropped).
    ///
    /// When `false` (the default), the EXPLICIT-`edge_ids` contract
    /// is unchanged: a selection that lands on an unsupported shared
    /// corner is HONEST-REFUSED up front by
    /// [`lifecycle::validate_corner_compatibility`] with a typed,
    /// specific reason. This flag does NOT relax that gate for
    /// explicit selections — it only routes the all-edges request to
    /// the graceful pre-filter.
    pub graceful_corner_skip: bool,

    /// The shape taken where convex and concave filleted edges meet at one
    /// vertex. Default [`MixedCornerShape::Hollow`]. Recorded in the event.
    pub mixed_corner: MixedCornerShape,

    /// What the blend is square to its edge: the ball's arc by default. Another
    /// one starts on each face where the ball of the edge's radius touches it.
    pub section: Section,

    /// How far in along each face from the edge the blend starts, in place of a
    /// radius: with it the sizes in `fillet_type` are not read.
    pub reach: Option<f64>,

    /// Whether the two edges given are the sides of a face that one ball goes
    /// over, resting on the faces beyond.
    pub bridge: Bridge,

    /// How far short of a corner where three of the edges meet their fillets stop,
    /// one smooth patch closing it. `None` closes it with the ball that rolled
    /// along them.
    pub setback: Option<f64>,

    /// Whether a round beside a face too narrow for it may rest on the rim where
    /// that face ends. An event recorded before it could was refused there.
    pub ride_rims: bool,
    /// Refuse a blend whose edges come off a freeform face it ends on or runs
    /// beside. `false` lets one through, as every blend recorded before this was
    /// measured was.
    pub holds_freeform: bool,
}

impl Default for FilletOptions {
    fn default() -> Self {
        Self {
            common: CommonOptions::default(),
            fillet_type: FilletType::Constant(5.0),
            radius: 5.0,
            propagation: PropagationMode::Tangent,
            preserve_edges: true,
            quality: FilletQuality::Standard,
            partial_corner_vertices: Vec::new(),
            seam_continuity: SeamContinuity::default(),
            graceful_corner_skip: false,
            mixed_corner: MixedCornerShape::default(),
            section: Section::default(),
            reach: None,
            bridge: Bridge::default(),
            setback: None,
            ride_rims: true,
            holds_freeform: true,
        }
    }
}

/// Type of fillet
pub enum FilletType {
    /// Constant radius along edge
    Constant(f64),
    /// Variable radius interpolated linearly between the start and end
    /// of the edge. Equivalent to `VariableStations(vec![(0.0, start),
    /// (1.0, end)])`; kept as a distinct variant because the linear
    /// case is by far the most common and avoids a heap allocation.
    Variable(f64, f64),
    /// Variable radius with explicit control stations along the edge
    /// parameter. Each entry is `(station, radius)` with `station ∈
    /// [0, 1]`. The kernel interpolates linearly between adjacent
    /// stations. F3-ε.1 plumbs this through `spine_solver`; F3-ε.2
    /// exposes it on the kernel surface so timeline / REST / AI can
    /// drive a true per-station variable fillet (e.g. a tear-drop
    /// where the radius peaks mid-edge instead of monotonically
    /// growing).
    ///
    /// Invariants enforced by `validate_fillet_inputs`:
    /// - Non-empty.
    /// - Stations strictly increasing.
    /// - First station ≥ 0.0, last ≤ 1.0.
    /// - Every radius > 0.
    VariableStations(Vec<(f64, f64)>),
    /// Per-edge constant radii. Each entry in the map binds a single
    /// selected edge to its own constant radius. F5-β.5 lifts the
    /// public-API restriction that forced every edge in a single
    /// `fillet_edges` call to share the same radius; this is the
    /// minimal variant — one constant value per edge.
    ///
    /// Invariants enforced by `validate_fillet_inputs`:
    /// - Map contains exactly one entry per edge in the selection.
    /// - No "extra" entries for edges not in the selection.
    /// - Every radius is finite, strictly positive, and exceeds the
    ///   caller-supplied `Tolerance::distance()`.
    ///
    /// Mixed-radii three-edge corners feed `apply_triangular_nurbs_
    /// corner` via the existing F5-β.3 dispatch in
    /// `create_fillet_transitions`; equal-radii corners still route
    /// to `apply_apex_sphere_corner`. Variable / chord per-edge mixes
    /// land in F5-β.5.6+.
    PerEdgeConstant(HashMap<EdgeId, f64>),
    /// Per-edge variable profiles. Each edge can carry its own
    /// [`EdgeFilletProfile`] — wrapping a `BlendRadius`
    /// (`Constant` / `Linear` / `Variable`) or a raw chord length
    /// (`Chord`). Used when a single fillet call mixes different
    /// *kinds* of radii across edges (F5-β.5.6) or mixes chord
    /// profiles with radius profiles (F5-β.5.7). The all-Constant
    /// case stays on [`FilletType::PerEdgeConstant`] to keep the
    /// cheap single-`f64` shape; this variant is reserved for
    /// selections that include at least one non-Constant or chord
    /// profile.
    ///
    /// Invariants enforced by `validate_fillet_inputs`:
    /// - Map contains exactly one entry per edge in the selection.
    /// - No extra entries for edges not in the selection.
    /// - Each `Radius(Constant(r))` is finite, > 0, and >
    ///   `Tolerance::distance`.
    /// - Each `Radius(Linear { start, end })` has both endpoints
    ///   finite, strictly positive, and > tolerance.
    /// - Each `Radius(Variable(samples))` satisfies the same
    ///   invariants as [`FilletType::VariableStations`] (delegated
    ///   to `validate_variable_stations`).
    /// - Each `Chord(c)` is finite, > 0, and > `Tolerance::distance`.
    ///
    /// The dispatcher in `create_fillet_chain` fans each edge out
    /// to the matching legacy creation function:
    /// - `Radius(Constant)` → `create_constant_radius_fillet`
    /// - `Radius(Linear)` and `Radius(Variable)` → `create_changing_fillet`
    /// - `Chord` → the constant-radius path, at the radius
    ///   `resolve_chord_radii` measured for that edge
    PerEdgeProfile(HashMap<EdgeId, EdgeFilletProfile>),
    /// Radius function along edge parameter.
    ///
    /// Held as a shared `Arc` rather than a `Box` so [`Clone`] can
    /// hand back *the same* radius schedule. A `Box` cannot be
    /// cloned, and the historical workaround — substituting
    /// `Constant(5.0)` — silently turned one fillet into a
    /// different one; a kernel that cannot copy a request must say
    /// so, not answer a question nobody asked. `Send + Sync` is
    /// required so the whole [`FilletType`] stays `Send + Sync`
    /// (closures over shared data are the only thing this variant
    /// ever carries).
    ///
    /// The function is sampled at `FUNCTION_RADIUS_SAMPLES + 1`
    /// stations over the edge parameter `t ∈ [0, 1]`
    /// ([`sample_radius_function`]) before ANY gate runs, so the
    /// half-neighbour-length bound and the F6-α curvature bound see
    /// the radii the surgery will actually build.
    Function(std::sync::Arc<dyn Fn(f64) -> f64 + Send + Sync>),
    /// Chord length fillet.
    ///
    /// The chord is **not** a radius: a chord `c` across a dihedral
    /// whose normal-turn angle is `θ` is the chord of a circle of
    /// radius `c / (2 sin(θ/2))`. The conversion runs once per edge
    /// in [`resolve_chord_radii`], before the blend graph and before
    /// every gate; nothing downstream ever sees a raw chord length.
    /// `θ` is measured at the edge midpoint, so the conversion is
    /// exact on a constant-dihedral edge and a midpoint approximation
    /// otherwise. A CONCAVE edge is refused by name rather than
    /// converted — the sign convention there is undecided.
    Chord(f64),
}

/// Number of intervals the edge parameter is divided into when a
/// [`FilletType::Function`] radius schedule is looked at before anything is
/// built: whether each value is a radius, and which is the largest. The round
/// itself takes as many as it needs ([`varying_round`]).
const FUNCTION_RADIUS_SAMPLES: usize = 20;

/// A radius function's values over the edge, both ends included, whatever they
/// are: the caller says whether one that is no radius is a refusal.
fn sample_radius_function(radius_fn: &dyn Fn(f64) -> f64) -> Vec<f64> {
    (0..=FUNCTION_RADIUS_SAMPLES)
        .map(|i| radius_fn(i as f64 / FUNCTION_RADIUS_SAMPLES as f64))
        .collect()
}

/// The largest FINITE sample of a radius function, or `0.0` when the
/// schedule produces no finite value. Used by the gates that need a
/// conservative upper bound (F6-α curvature, the closed rim
/// pre-filter). `0.0` degrades those gates to a no-op and leaves the
/// rejection to `radius_refusal`, which names the
/// offending station.
fn max_finite_function_radius(radius_fn: &dyn Fn(f64) -> f64) -> f64 {
    sample_radius_function(radius_fn)
        .into_iter()
        .filter(|r| r.is_finite())
        .fold(0.0_f64, f64::max)
}

impl std::fmt::Debug for FilletType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FilletType::Constant(r) => f.debug_tuple("Constant").field(r).finish(),
            FilletType::Variable(r1, r2) => f.debug_tuple("Variable").field(r1).field(r2).finish(),
            FilletType::VariableStations(samples) => {
                f.debug_tuple("VariableStations").field(samples).finish()
            }
            FilletType::PerEdgeConstant(map) => {
                // Iterate in sorted edge-id order so the Debug output
                // is stable across runs (HashMap iteration order is
                // randomised). The recorded-operation JSON uses this
                // formatter, and timeline replay diffs are easier
                // when the textual form is deterministic.
                let mut entries: Vec<(&EdgeId, &f64)> = map.iter().collect();
                entries.sort_by_key(|(eid, _)| **eid);
                f.debug_tuple("PerEdgeConstant").field(&entries).finish()
            }
            FilletType::PerEdgeProfile(map) => {
                // Same determinism rationale as `PerEdgeConstant`:
                // sort by edge id so recorded-operation JSON and
                // timeline replay diffs are stable regardless of
                // HashMap insertion order.
                let mut entries: Vec<(&EdgeId, &EdgeFilletProfile)> = map.iter().collect();
                entries.sort_by_key(|(eid, _)| **eid);
                f.debug_tuple("PerEdgeProfile").field(&entries).finish()
            }
            FilletType::Function(_) => f.debug_tuple("Function").field(&"<function>").finish(),
            FilletType::Chord(c) => f.debug_tuple("Chord").field(c).finish(),
        }
    }
}

impl Clone for FilletType {
    fn clone(&self) -> Self {
        match self {
            FilletType::Constant(r) => FilletType::Constant(*r),
            FilletType::Variable(r1, r2) => FilletType::Variable(*r1, *r2),
            FilletType::VariableStations(samples) => FilletType::VariableStations(samples.clone()),
            FilletType::PerEdgeConstant(map) => FilletType::PerEdgeConstant(map.clone()),
            FilletType::PerEdgeProfile(map) => FilletType::PerEdgeProfile(map.clone()),
            // The clone is the SAME schedule, not a stand-in for it:
            // `Arc::clone` shares the caller's closure. The historical
            // `Constant(5.0)` fallback answered a different question
            // than the one asked and never said so.
            FilletType::Function(f) => FilletType::Function(std::sync::Arc::clone(f)),
            FilletType::Chord(c) => FilletType::Chord(*c),
        }
    }
}

/// How to propagate fillet selection
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropagationMode {
    /// No propagation
    None,
    /// Propagate along tangent edges
    Tangent,
    /// Propagate along smooth (G1) edges
    Smooth,
    /// Propagate all connected edges
    All,
}

/// Fillet quality/tessellation level
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilletQuality {
    /// Fast computation, lower quality
    Draft,
    /// Standard quality
    Standard,
    /// High quality for final models
    High,
}

/// What a fillet call actually did — the faces it built, the edges they
/// round, and every requested edge it did not round with the reason.
///
/// `built_edges` is derived from the surgery's own edge → blend-face map,
/// never from the request: an edge is listed iff a blend face was built
/// for it. Ids are the ids the caller passed (an edge the kernel healed
/// into a longer co-curve edge before blending is reported under the
/// caller's id). Edges a `Tangent`/`Smooth`/`All` propagation pulled in and
/// built are appended after the requested ones.
///
/// For an explicit list (`graceful_corner_skip == false`) `skipped_edges`
/// never names a requested edge: such a list either builds every requested
/// edge or is refused with [`BlendFailure::EdgesNotBuildable`]. It can name
/// an edge propagation pulled in and could not build.
#[derive(Debug, Clone, PartialEq)]
pub struct FilletReport {
    /// Blend faces created (roll faces, then corner patches).
    pub faces: Vec<FaceId>,
    /// Edges a blend face was built for.
    pub built_edges: Vec<EdgeId>,
    /// Requested (or propagated) edges that were not built, with reasons.
    pub skipped_edges: Vec<super::diagnostics::SkippedBlendEdge>,
    /// How far at most a face that had to be fitted is off the shape it stands
    /// for, measured; `None` where every face is exact.
    pub deviation: Option<f64>,
}

/// Apply fillet to edges
///
/// Returns the blend faces. Callers that must tell an agent which edges
/// were rounded — the api-server's `/api/geometry/fillet` endpoint — use
/// [`fillet_edges_reported`], which returns the same call's
/// [`FilletReport`].
pub fn fillet_edges(
    model: &mut BRepModel,
    solid_id: SolidId,
    edges: Vec<EdgeId>,
    options: FilletOptions,
) -> OperationResult<Vec<FaceId>> {
    fillet_edges_reported(model, solid_id, edges, options).map(|r| r.faces)
}

/// [`fillet_edges`], returning the full [`FilletReport`]: the faces, the
/// edges actually built and the edges skipped with their reasons.
pub fn fillet_edges_reported(
    model: &mut BRepModel,
    solid_id: SolidId,
    edges: Vec<EdgeId>,
    options: FilletOptions,
) -> OperationResult<FilletReport> {
    if options.bridge != Bridge::None {
        return strip_round::bridge(model, solid_id, &edges, &options);
    }
    super::touching::refuse_shared(model, solid_id, &edges, options.common.tolerance)?;
    // All or nothing: a refused fillet leaves the model exactly as it was.
    // The healing pass below (and any partial surgery) changes topology
    // before the blend can refuse; left in place, that change is in the live
    // model but in no recorded event, so the model and its replay disagree.
    let before = crate::primitives::snapshot::ModelSnapshot::take(model);
    // Weld only to this part's own vertices: a coincident vertex of another
    // part (an identical bracket in the same place) is never reused.
    let prior_scope = model.begin_vertex_reuse_scope(&[solid_id]);
    let result = fillet_edges_unguarded(model, solid_id, edges.clone(), options.clone());
    model.end_vertex_reuse_scope(prior_scope);
    result.or_else(|refusal| {
        before.restore(model);
        tracing::debug!(target: "geometry_engine::blend", "edges {edges:?}, one way: {refusal}");
        let told = match super::rim_ride::ride(model, solid_id, &edges, &options) {
            Ok(made) => return Ok(made),
            Err(told) => told,
        };
        let why = match super::rolled::round(model, solid_id, &edges, &options) {
            Some(Ok(made)) => return Ok(made),
            Some(Err(why)) => {
                tracing::debug!(target: "geometry_engine::blend", "edges {edges:?}: {why}");
                Some(why)
            }
            None => None,
        };
        Err({
            match (told, refusal) {
                // One that names a size, or what is in the way, says more.
                (
                    Some(told),
                    OperationError::NotImplemented(_) | OperationError::BlendFailed(_),
                ) => told,
                (_, refusal) => {
                    let told =
                        super::rim_ride::or_largest(model, solid_id, &edges, &options, refusal);
                    match (told, why) {
                        // What is in its way, for no more than that no way is known.
                        (OperationError::NotImplemented(_), Some(why)) => why,
                        (told, _) => told,
                    }
                }
            }
        })
    })
}

pub(super) fn fillet_edges_unguarded(
    model: &mut BRepModel,
    solid_id: SolidId,
    mut edges: Vec<EdgeId>,
    mut options: FilletOptions,
) -> OperationResult<FilletReport> {
    // Heal over-split topology before blending: a boolean can split one smooth
    // curve (e.g. a drilled hole's rim circle) into several co-curve arcs joined
    // at 2-valent smooth vertices, which the per-edge blend surgery cannot
    // coordinate. Coalescing them back to the canonical single edge lets the
    // existing (closed-)rim blend handle it; the selection is remapped onto the
    // survivors. No-op on already-canonical topology.
    //
    // `caller_ids` maps each working (post-coalesce) id back to the id(s) the
    // caller passed, so the report and every refusal name the caller's edges.
    let mut caller_ids: HashMap<EdgeId, Vec<EdgeId>> = HashMap::new();
    let coalesced = coalesce_smooth_cocurve_chains(model, solid_id);
    {
        let mut seen = HashSet::new();
        let mut working = Vec::with_capacity(edges.len());
        for e in edges {
            let r = if coalesced.is_empty() {
                e
            } else {
                resolve_coalesced(&coalesced, e)
            };
            let ids = caller_ids.entry(r).or_default();
            if !ids.contains(&e) {
                ids.push(e);
            }
            if seen.insert(r) {
                working.push(r);
            }
        }
        edges = working;
    }
    let first = fillet_order::first(model, solid_id, &edges, &options);
    if !first.is_empty() {
        let mut report = fillet_order::in_turn(model, solid_id, &edges, options, &first)?;
        let caller = |e: EdgeId| caller_ids.get(&e).cloned().unwrap_or_else(|| vec![e]);
        report.built_edges = report.built_edges.into_iter().flat_map(caller).collect();
        return Ok(report);
    }
    section_round::check(&options)?;
    set_back_corner::check(&options)?;
    let unmeasured = section_round::measure_reach(model, solid_id, &mut edges, &mut options)?;
    // A face too narrow for the rounds of both its edges: the round goes over
    // it. The edge that is no more keeps its place in the recorded event.
    let mut bridged: Vec<(EdgeId, EdgeId, serde_json::Value)> = Vec::new();
    {
        let pids: HashMap<EdgeId, serde_json::Value> = edges
            .iter()
            .map(|&e| (e, edge_pid_value(model, e)))
            .collect();
        let kind = options.fillet_type.clone();
        let circular = options.section == Section::Circular;
        let radius = |e: EdgeId| match &kind {
            _ if !circular => None,
            FilletType::Constant(r) => Some(*r),
            FilletType::PerEdgeConstant(radii) => radii.get(&e).copied(),
            _ => None,
        };
        for (gone, kept) in swallow(model, solid_id, &edges, &radius, options.common.tolerance)? {
            edges.retain(|e| *e != gone);
            if let FilletType::PerEdgeConstant(radii) = &mut options.fillet_type {
                radii.remove(&gone);
            }
            let names = caller_ids.remove(&gone).unwrap_or_default();
            caller_ids.entry(kept).or_default().extend(names);
            // The kept edge may stand for others, and give way in its turn.
            for (_, over, _) in bridged.iter_mut().filter(|(_, over, _)| *over == gone) {
                *over = kept;
            }
            let pid = pids.get(&gone).cloned().unwrap_or_default();
            bridged.push((gone, kept, pid));
        }
    }
    // The requested edges in working ids, in request order — the set the
    // "never report an edge it did not build" contract is checked against.
    let requested: Vec<EdgeId> = edges.clone();
    let explicit = !options.graceful_corner_skip;
    // Edges this call will not build, with reasons (working ids). Under the
    // explicit contract every entry naming a REQUESTED edge is a refusal.
    let mut skipped: Vec<(EdgeId, BlendEdgeSkipReason)> = unmeasured
        .into_iter()
        .map(|e| (e, BlendEdgeSkipReason::ChordUnmeasurable))
        .collect();
    section_round::stand_alone(model, &edges, &options)?;

    // AUDIT 2026-09-03 — the chord → radius seam. Runs FIRST, before
    // any pre-filter, gate, graph build or surgery, so that from this
    // line on every fillet dimension in flight is a radius. See
    // `resolve_chord_radii`. Empty (and free) for every fillet type
    // that carries no chord. Propagation can widen the selection
    // later, so the map is topped up once more after
    // `propagate_edge_selection`.
    let mut chord_radii: HashMap<EdgeId, f64> = HashMap::new();
    {
        let unmeasurable = resolve_chord_radii(
            model,
            solid_id,
            &edges,
            &options.fillet_type,
            options.common.tolerance,
            options.graceful_corner_skip,
            &mut chord_radii,
        )?;
        if !unmeasurable.is_empty() {
            let kept = edges.len() - unmeasurable.len();
            if kept == 0 {
                // Nothing convertible — refuse cleanly (the model is
                // untouched here) naming an offending edge, rather
                // than letting a chord masquerade as a radius through
                // every gate below.
                return Err(OperationError::InvalidGeometry(format!(
                    "fillet: no chord length in the selection converts to a radius (edge {}): \
                     the dihedral is tangent-flat or could not be measured.",
                    unmeasurable[0]
                )));
            }
            tracing::warn!(
                target: "geometry_engine::blend",
                "fillet (all-edges): skipping {} edge(s) {:?} whose dihedral does not convert \
                 a chord length into a radius (tangent-flat / unmeasurable — a concave edge \
                 is refused outright, never skipped); rounding {} of {} candidate edge(s)",
                unmeasurable.len(),
                unmeasurable,
                kept,
                edges.len(),
            );
            skipped.extend(
                unmeasurable
                    .iter()
                    .map(|&e| (e, BlendEdgeSkipReason::ChordUnmeasurable)),
            );
            edges.retain(|e| !unmeasurable.contains(e));
        }
    }

    // Round what can be rounded: drop the edges that cannot be, each named with
    // its reason, before anything looks at the rest.
    if options.graceful_corner_skip && edges.len() > 1 {
        edges = roundable(model, solid_id, edges, &options, &chord_radii, &mut skipped)?;
    }
    // A skipped edge takes its own radius with it; a radius for an edge nobody
    // asked for is still refused below.
    for (e, _) in &skipped {
        match &mut options.fillet_type {
            FilletType::PerEdgeConstant(map) => drop(map.remove(e)),
            FilletType::PerEdgeProfile(map) => drop(map.remove(e)),
            _ => {}
        }
    }

    // F2-δ pre-flight: cheap input validation + setback-aware
    // corner compatibility (replaces the historical
    // `validate_no_shared_corners` blanket reject). Atomic — the
    // model is untouched if pre-flight fails.
    if options.common.validate_before {
        // A ball too big for a face it would lie in is refused before anything
        // about corners: no corner is made of it at any rate, and the refusal
        // carries the radius that face allows.
        fits_its_round_faces(model, solid_id, &edges, &edges, &options, &chord_radii)?;

        // Corners of convex and concave edges: made as planned, or refused by
        // name. Those that can be made need no other corner check.
        let mixed = mixed_corners(model, solid_id, &edges, &options, &chord_radii);
        if explicit {
            if let Some(refusal) = mixed.refusal() {
                // A corner speaks for its own edges only. Where all it wants is
                // room, the size to name is the one the faces have room for too.
                if mixed.wants_room() {
                    let mut short =
                        radius_refusals(model, solid_id, &edges, &options, &chord_radii);
                    let mut named: Vec<_> = edges
                        .iter()
                        .filter_map(|e| Some((*e, short.remove(e)?.0)))
                        .collect();
                    if !named.is_empty() {
                        skipped.append(&mut named);
                        return Err(edges_not_buildable(&requested, &caller_ids, skipped));
                    }
                }
                return Err(refusal);
            }
        }
        let mut cleared_corners = options.partial_corner_vertices.clone();
        cleared_corners.extend(mixed.vertices());
        // An edge that runs on into others the call will add ends on no earlier
        // round there, though it starts on one.
        let all = run_of(model, edges.clone(), &options)?;
        let mut on_the_way = None;
        if all.len() > edges.len() {
            let along = mixed_corners(model, solid_id, &all, &options, &chord_radii);
            cleared_corners.extend(along.vertices().filter(|&v| along.runs_on(v)));
            on_the_way = along.refusal();
        }

        let applies = lifecycle::validate_can_apply(
            model,
            OpSpec::FilletEdges {
                solid_id,
                edges: &edges,
                partial_corner_vertices: &cleared_corners,
                // How far a round comes along the edges beside it is measured
                // edge by edge further on; here only one that starts on an
                // earlier round is told apart.
                setback: 0.0,
                graceful_corner_skip: options.graceful_corner_skip,
            },
        );
        // What is in the way of the run says more than that it starts on a round.
        applies.map_err(|e| on_the_way.unwrap_or(e))?;
    }

    // F2-δ transactional wrapper: any Err out of the body restores
    // the pre-call snapshot so the caller sees an unchanged model.
    lifecycle::with_rollback(model, move |model| {
        // Validate inputs
        validate_fillet_inputs(model, solid_id, &edges, &options)?;

        // Capture input edges before `edges` is consumed by the
        // propagation step below — needed for the recorder payload.
        let input_edges_for_record: Vec<u32> = edges.clone();
        // Capture each referenced edge's persistent-id (if any) at the SAME
        // pre-mutation point, aligned 1:1 with `input_edges_for_record`. #27:
        // replay binds the fillet to its edge by this durable PID (Kripac name),
        // so a topology-changing upstream mould that renumbers or consumes the
        // named edge is caught as a typed DanglingReference instead of silently
        // filleting a different edge. `null` for an edge with no PID (older
        // op outputs) — replay falls back to transient-id remap there.
        let input_edge_pids_for_record: Vec<serde_json::Value> = input_edges_for_record
            .iter()
            .map(|&e| edge_pid_value(model, e))
            .collect();

        // CF-α: snapshot endpoint vertex IDs of every requested edge
        // *before* `splice_blend_edge` destroys the edge (and, when
        // `corner_shared` is not set, the vertex too). After surgery
        // we test each ID against `model.vertices` to record only the
        // vertices that survived, populating
        // `Solid::blended_vertices` so the CF-α pre-flight gate can
        // detect shared-corner cross-kind conflicts in subsequent
        // blend calls.
        let input_edge_endpoints: Vec<(EdgeId, VertexId)> = edges
            .iter()
            .filter_map(|&eid| model.edges.get(eid).map(|e| (eid, e)))
            .flat_map(|(eid, e)| [(eid, e.start_vertex), (eid, e.end_vertex)])
            .collect();

        // CF-β.5.2-B — capture each opt-in partial-mixed corner's
        // incident-edge degree on the *pre-surgery* model. The
        // `splice_blend_edge` loop downstream destroys some of those
        // edges, so a post-surgery count would underflow the typed
        // `MixedKindUnsupported { DegreeUnsupported { degree } }`
        // payload that the second call's feasibility pre-flight emits.
        // Mirrors chamfer.rs:153-168.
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

        // Additional robust validation. For variable-radius fillets we
        // must check both endpoint radii — the linear interpolant means
        // either end can independently violate the half-edge-length bound,
        // and rejecting only `r1` (as the original loop did) lets a
        // pathological `r2` slip through to surgery time where it would
        // surface a less actionable error.
        // Per-station shape requires structural validation before
        // we walk the radii: empty list, out-of-order stations,
        // stations outside [0, 1], or non-positive radii must surface
        // as `InvalidInput` here (caller-side problem), not deep in
        // the surgery loop where the diagnostic would point at the
        // wrong layer.
        if let FilletType::VariableStations(samples) = &options.fillet_type {
            validate_variable_stations(samples)?;
        }

        // RESILIENT pre-flight: collect the edges that can actually be
        // blended at their requested radius and DROP the rest, instead of
        // aborting the whole fillet on the first un-blendable edge. A
        // `fillet all edges` request on a real (booleaned) part routinely
        // mixes blendable edges with ones whose radius overruns a short
        // neighbour; we round everything we can. If NOTHING is blendable the
        // first concrete per-edge reason is surfaced (single-edge contract).
        let mut feasible: Vec<EdgeId> = Vec::with_capacity(edges.len());
        let mut first_reject: Option<OperationError> = None;
        let mut preflight_rejects: Vec<(EdgeId, BlendEdgeSkipReason)> = Vec::new();
        let mut refused = radius_refusals(model, solid_id, &edges, &options, &chord_radii);
        for &edge_id in &edges {
            match refused.remove(&edge_id) {
                Some((reason, e)) => {
                    preflight_rejects.push((edge_id, reason));
                    first_reject.get_or_insert(e);
                }
                None => feasible.push(edge_id),
            }
        }
        if explicit && edges.len() > 1 && !preflight_rejects.is_empty() {
            // An explicit list of several edges, some without the room: every
            // one of those is named with its reason, before the corners they
            // would leave behind are looked at.
            skipped.extend(preflight_rejects);
            return Err(edges_not_buildable(&requested, &caller_ids, skipped));
        }
        if feasible.is_empty() {
            // Nothing in the selection is buildable: the single-edge
            // contract surfaces the first concrete per-edge refusal.
            return Err(first_reject.unwrap_or_else(|| {
                OperationError::InvalidGeometry(
                    "fillet: no blendable edges in the selection".to_string(),
                )
            }));
        }
        // Some, not all, of the list is buildable: the round-what-it-can mode
        // builds the rest and returns these as skipped.
        skipped.extend(preflight_rejects);
        edges = feasible;

        // Get radius value(s)
        let radius = match &options.fillet_type {
            FilletType::Constant(r) => *r,
            FilletType::Variable(r1, _) => *r1, // Use start radius for validation
            // Use the first station's radius as the representative
            // value for the legacy `radius` validation gate. The
            // full curve has already been bounds-checked above; this
            // path only guards against the `radius <= 0` rejection
            // that comes next.
            FilletType::VariableStations(samples) => {
                samples.first().map(|&(_, r)| r).unwrap_or(0.0)
            }
            // F5-β.5: pick the smallest per-edge radius as the
            // representative for the legacy `radius > 0.0` gate.
            // Smallest, not largest, so a single zero / negative
            // entry can't be masked by a larger sibling — every
            // per-edge entry has already been individually
            // bounds-checked above against the half-edge-length
            // limit. Empty maps short-circuit to 0.0, which
            // triggers the `radius <= 0.0` rejection two lines
            // below; structurally the empty case is also rejected
            // earlier by `validate_fillet_inputs`.
            FilletType::PerEdgeConstant(map) => {
                if map.is_empty() {
                    0.0
                } else {
                    map.values().copied().fold(f64::INFINITY, f64::min)
                }
            }
            // F5-β.5.6: smallest per-edge profile minimum. Folding
            // `min_value()` (not `max_value()`) ensures a single
            // zero / negative sample anywhere on any edge's profile
            // can't be masked by a larger sibling — each profile
            // has already been individually bounds-checked above.
            // Empty maps short-circuit to 0.0, which trips the
            // `radius <= 0.0` rejection below; the empty case is
            // also rejected structurally by `validate_fillet_inputs`.
            FilletType::PerEdgeProfile(map) => {
                if map.is_empty() {
                    0.0
                } else {
                    map.iter()
                        .map(|(eid, p)| match p {
                            EdgeFilletProfile::Radius(_) => p.min_radius_bound(),
                            // The measured radius, not the `c/2`
                            // lower bound: the seam has already
                            // turned the chord into the exact value.
                            EdgeFilletProfile::Chord(_) => {
                                resolved_chord_radius(&chord_radii, *eid)
                            }
                        })
                        .fold(f64::INFINITY, f64::min)
                }
            }
            // AUDIT 2026-09-03: the smallest sample of the schedule,
            // mirroring the `PerEdgeProfile` min-fold — a single
            // non-positive station cannot be masked by a larger
            // sibling, and every station has already been bounds-
            // checked above. The old `0.0` ("will validate per point")
            // fell straight into the `radius <= 0.0` rejection two
            // lines below, so EVERY function fillet was refused with
            // `InvalidRadius(0.0)`: the variant was unreachable from
            // this entry point, and the refusal named a radius the
            // caller never asked for.
            FilletType::Function(f) => sample_radius_function(f.as_ref())
                .into_iter()
                .fold(f64::INFINITY, f64::min),
            FilletType::Chord(_) => edges
                .iter()
                .map(|&e| resolved_chord_radius(&chord_radii, e))
                .fold(f64::INFINITY, f64::min),
        };

        // Check radius validity
        if radius <= 0.0 {
            return Err(OperationError::InvalidRadius(radius));
        }

        // Propagate edge selection if requested
        let mut selected_edges = run_of(model, edges, &options)?;

        // Propagation (the DEFAULT is `Tangent`) can widen the
        // selection beyond the edges the seam measured at entry. Top
        // the map up for the newcomers — already-measured edges are
        // skipped — so the graph below still never sees a chord.
        {
            let unmeasurable = resolve_chord_radii(
                model,
                solid_id,
                &selected_edges,
                &options.fillet_type,
                options.common.tolerance,
                options.graceful_corner_skip,
                &mut chord_radii,
            )?;
            if !unmeasurable.is_empty() {
                let kept = selected_edges.len() - unmeasurable.len();
                if kept == 0 {
                    return Err(OperationError::InvalidGeometry(format!(
                        "fillet: no chord length in the propagated selection converts to a \
                         radius (edge {}): the dihedral is tangent-flat or could not be \
                         measured.",
                        unmeasurable[0]
                    )));
                }
                tracing::warn!(
                    target: "geometry_engine::blend",
                    "fillet (all-edges): skipping {} propagated edge(s) {:?} whose dihedral \
                     does not convert a chord length into a radius; rounding {} of {}",
                    unmeasurable.len(),
                    unmeasurable,
                    kept,
                    selected_edges.len(),
                );
                selected_edges.retain(|e| !unmeasurable.contains(e));
            }
        }

        section_round::stand_alone(model, &selected_edges, &options)?;
        if explicit {
            // The edges propagation added had no say before.
            let all = &selected_edges;
            fits_its_round_faces(model, solid_id, all, all, &options, &chord_radii)?;
        }

        // Persistent ids of the edges propagation added, taken before surgery
        // like those of the requested ones.
        let propagated: Vec<(EdgeId, serde_json::Value)> = selected_edges
            .iter()
            .filter(|e| !input_edges_for_record.contains(e))
            .map(|&e| (e, edge_pid_value(model, e)))
            .collect();

        // F3-δ.4: build the F2-β blend graph for the full selection.
        // The graph carries per-edge convexity / dihedral / manifold-
        // kind (F2-α cached classification), plus the per-corner
        // setbacks computed by F2-γ. The constant-radius spine path
        // consults it to retract spine endpoints at shared corners.
        // For today's selections (no shared corners — still rejected
        // by `validate_no_shared_corners` until F5 lands corner
        // patches) every BlendEdge has setbacks = None, so the trim
        // collapses to ParamTrim::FULL and behaviour is identical
        // to the pre-F3-δ.4 path. The wiring is the foundation that
        // F4/F5 corner-blending will activate.
        let blend_selection: Vec<(EdgeId, BlendRadius)> = selected_edges
            .iter()
            .map(|&eid| {
                (
                    eid,
                    fillet_type_to_blend_radius(&options.fillet_type, eid, &chord_radii),
                )
            })
            .collect();
        let mut blend_graph = blend_graph::build(model, &blend_selection)?;

        // RESILIENT corner pre-flight (live-dogfood fix, 2026-07-10): a
        // `fillet all edges` request on a booleaned part (e.g. a corner-notched
        // box) mixes edges whose shared corners the kernel CAN synthesize
        // (degree-3 convex / concave apex spheres) with corners it CANNOT yet
        // (Mixed convexity, Cliff, degree-2 sharp, degree≥4). The per-edge
        // surgery removes a shared vertex on the FIRST incident edge's splice
        // unless that vertex is flagged corner-shared (only degree-3 apex kinds
        // are), so a later incident edge's `splice_blend_edge` referencing that
        // now-consumed vertex failed validation with
        // `BlendEdgeSurgery original_v? N missing from model` — a surgery
        // bookkeeping crash / 500, not the graceful behaviour the `fillet_edges`
        // contract promises ("seams / over-radius edges are SKIPPED — it rounds
        // everything it can rather than refusing the whole op").
        //
        // Honour that contract by DROPPING the incident edges of every
        // unsupported multi-edge corner up front (before any destructive
        // surgery), rounding the rest. `classify_vertex_kind` is a pure function
        // of the SELECTED edges' cached convexity, so the drop is a combinatorial
        // fixpoint over the selection (dropping one edge can demote a neighbour
        // corner's degree — e.g. a degree-3 box apex whose third edge fed a
        // Mixed corner becomes an unsupported degree-2 — so we iterate to
        // stability). No model mutation happens here; the reduced selection then
        // flows through the normal pipeline, whose surgery only ever removes a
        // shared vertex at a degree-3 apex it will re-cap.
        // Corners handled by the mixed-kind (fillet+chamfer) machinery are NOT
        // dropped: their shared vertex is preserved through surgery
        // (`corner_shared = true`) and closed by the partial-mixed cap path, so
        // the classifier's "unsupported sharp/mixed" verdict does not apply.
        //
        // Review ⚠ (Finding 1) — the exemption set must mirror the surgery
        // `corner_shared` condition EXACTLY, never looser. The surgery site
        // (`create_fillet_chain`, see the `original_v*_corner_shared` stamp)
        // sets `corner_shared = true` for exactly three cases: a degree-3 apex
        // (`is_three_edge_apex_corner`), a vertex opted-in on THIS call
        // (`options.partial_corner_vertices`), and a vertex already carrying an
        // opposite-kind (chamfer) blend from a first call (`v?_prior_chamfer`).
        // The apex case needs no exemption — it is already synthesizable per
        // `is_synthesizable_corner`, so the fixpoint keeps it. That leaves the
        // opt-in and prior-chamfer triggers, and those alone.
        //
        // Exempting every `pending_mixed_kind_corners` vertex (as before) was
        // strictly LOOSER: a corner left pending by a first *fillet* opt-in call
        // carries a prior *Fillet* (not Chamfer), and on a later fillet call
        // WITHOUT opt-in it is neither opt-in nor prior-chamfer — so surgery
        // stamps `corner_shared = false`, yet the pending exemption carved it
        // out of the fixpoint. That unshared-but-exempt corner reaches the
        // destructive splice and crashes (the exact 1dc1d12 bug). Over-exempting
        // is the UNSAFE direction; dropping the pending carve-out aligns the two
        // predicates. On the default public path the D-1
        // `validate_same_kind_scar_adjacency` pre-flight already refuses that
        // sequence, but the fixpoint must be sound on its own.
        let exempt_vertices: HashSet<VertexId> = {
            let mut ex: HashSet<VertexId> =
                options.partial_corner_vertices.iter().copied().collect();
            if let Some(solid) = model.solids.get(solid_id) {
                for &eid in &selected_edges {
                    if let Some(edge) = model.edges.get(eid) {
                        for vid in [edge.start_vertex, edge.end_vertex] {
                            if solid
                                .vertex_blend_set(vid)
                                .map(|set| set.contains(BlendKind::Chamfer))
                                .unwrap_or(false)
                            {
                                ex.insert(vid);
                            }
                        }
                    }
                }
            }
            ex
        };

        // Only edges the graph accepted as FILLETABLE (manifold + defined
        // dihedral) reach surgery — `blend_graph::build` already drops seam /
        // open-boundary edges (a drilled-hole wall seam, etc.) and they never
        // touch a shared corner. Confine the corner fixpoint to that universe so
        // a seam edge's missing dihedral is not misread as a `Cliff` that would
        // spuriously drop the real rim edges around it.
        let filletable: HashSet<EdgeId> = blend_graph.edges.keys().copied().collect();
        // Selected edges the graph refused (seam / open boundary: no
        // dihedral). They are not built, so they are named, and taken out
        // of the selection so no surgery is attempted on them.
        {
            let not_filletable: Vec<EdgeId> = selected_edges
                .iter()
                .copied()
                .filter(|e| !filletable.contains(e))
                .collect();
            if !not_filletable.is_empty() {
                // A propagated edge that is not on this solid (an orphan of a
                // consumed operand) is not this fillet's business; the
                // grounded filter below drops it as before.
                for &e in &not_filletable {
                    if requested.contains(&e) || get_adjacent_faces(model, solid_id, e).is_ok() {
                        skipped.push((e, BlendEdgeSkipReason::NotFilletable));
                    }
                }
                selected_edges.retain(|e| filletable.contains(e));
            }
        }
        // Which corner of convex and concave edges an edge fell to.
        let mut fell: HashMap<EdgeId, VertexId> = HashMap::new();
        let mut retained = filletable.clone();
        let mixed = loop {
            let mut now: Vec<EdgeId> = retained.iter().copied().collect();
            now.sort_unstable();
            let mut mixed = mixed_corners(model, solid_id, &now, &options, &chord_radii);
            if mixed.unmade.is_empty() {
                let mut exempt = exempt_vertices.clone();
                exempt.extend(mixed.vertices());
                let kept = retain_synthesizable_corner_edges(
                    model,
                    &retained,
                    &exempt,
                    is_synthesizable_corner,
                );
                if kept.len() < retained.len() {
                    retained = kept.into_iter().collect();
                    continue;
                }
                blend_graph =
                    blend_graph_of(model, solid_id, &now, &options, &chord_radii, &mixed)?;
                mixed.give_up_crowded(model, &blend_graph);
                if mixed.unmade.is_empty() {
                    break mixed;
                }
            }
            if explicit && retained.len() == filletable.len() {
                if let Some(refusal) = mixed.refusal() {
                    return Err(refusal);
                }
            }
            for &v in mixed.unmade.keys() {
                for &e in now.iter().filter(|&&e| touches(model, e, &[v])) {
                    fell.entry(e).or_insert(v);
                    retained.remove(&e);
                }
            }
        };
        let exempt_vertices: HashSet<VertexId> = exempt_vertices
            .into_iter()
            .chain(mixed.vertices())
            .collect();
        if retained.len() < filletable.len() {
            if retained.is_empty() {
                // Every filletable edge is incident to an unsupported corner —
                // nothing can be rounded. Refuse cleanly (transactional via the
                // enclosing `with_rollback`) with a typed reason naming an
                // offending corner, never a surgery crash.
                let (vertex, kind) = first_unsupported_corner(
                    model,
                    &filletable,
                    &exempt_vertices,
                    is_synthesizable_corner,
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
            // Name every dropped edge with the corner that dropped it.
            let mut dropped: Vec<EdgeId> = selected_edges
                .iter()
                .copied()
                .filter(|e| filletable.contains(e) && !retained.contains(e))
                .collect();
            dropped.sort_unstable();
            for e in dropped {
                let (vertex, corner) = match fell.get(&e) {
                    Some(&v) => (v, BlendVertexKind::Mixed),
                    None => unsupported_corner_of_edge(model, e, &filletable, &exempt_vertices),
                };
                skipped.push((e, BlendEdgeSkipReason::UnsupportedCorner { vertex, corner }));
            }
            selected_edges.retain(|e| retained.contains(e));
        }

        // Edges that propagation added go on from those asked for, and need the
        // same room.
        let added = |e: &EdgeId| !input_edges_for_record.contains(e);
        let runs_on = !mixed.joints.is_empty() || !mixed.swallowed.is_empty();
        if runs_on && selected_edges.iter().any(added) {
            let mut short =
                radius_refusals(model, solid_id, &selected_edges, &options, &chord_radii);
            let first = selected_edges.iter().find_map(|e| short.remove(e));
            if let Some((_, refusal)) = first {
                return Err(refusal);
            }
        }

        // F5-α: snapshot the original sharp-vertex position for every
        // BlendGraph corner *before* per-edge fillets retract their
        // spines and `update_adjacent_faces` splices the neighbourhood.
        // After the chain pass the original vertex may still exist in
        // the model but with disconnected incident edges; reading the
        // position now keeps the apex-sphere outward direction stable
        // regardless of how the surgery resolves the corner cleanup.
        let corner_positions: HashMap<VertexId, Point3> = blend_graph
            .corners()
            .filter_map(|c| {
                model.vertices.get(c.id).map(|v| {
                    let p = v.position;
                    (c.id, Point3::new(p[0], p[1], p[2]))
                })
            })
            .collect();

        let edge_lines = set_back_corner::lines_of(model, &selected_edges);
        let mut hidden = Hidden::default();
        for &e in &selected_edges {
            let under = voids_under(model, solid_id, e, &selected_edges, &options, &chord_radii);
            hidden.join(under.map_err(OperationError::InvalidGeometry)?);
        }

        // Resolve every selected edge's two adjacent faces ONCE, up front,
        // against the ORIGINAL topology. Two things are handled here:
        //   * Edges that resolve to NO face on this solid are DROPPED, not
        //     fatal. `propagate_edge_selection` walks the edge store by shared
        //     vertex, so it can pull in ORPHANED edges left behind by a
        //     consumed boolean operand (e.g. a drilled hole's cutter cylinder,
        //     whose edges still linger sharing the rim vertices) — those are
        //     not part of THIS solid's boundary and must not abort the fillet.
        //   * The surviving (edge → faces) map is resolved BEFORE the chain
        //     loop, so one chain's blend cannot strand a later chain's edge by
        //     trimming a shared face out from under it. A blend surface depends
        //     only on the carrier surfaces of its two faces (not their trimmed
        //     loops), so pre-mutation resolution is correct; the topology
        //     splice is deferred to `update_adjacent_faces` below.
        let mut edge_face_map: HashMap<EdgeId, (FaceId, FaceId)> =
            HashMap::with_capacity(selected_edges.len());
        let mut grounded_edges: Vec<EdgeId> = Vec::with_capacity(selected_edges.len());
        for &e in &selected_edges {
            if let Ok(faces) = get_adjacent_faces(model, solid_id, e) {
                edge_face_map.insert(e, faces);
                grounded_edges.push(e);
            } else if requested.contains(&e) {
                // A REQUESTED edge off this solid is named; a propagated
                // orphan (see above) is not this call's edge at all.
                skipped.push((e, BlendEdgeSkipReason::NotOnSolid));
            }
        }

        // THE EXPLICIT CONTRACT. Every requested edge either reaches the
        // surgery below or is named here, and an explicit list that cannot
        // build every requested edge is refused — typed, every edge with its
        // reason, before any surgery (the enclosing rollback and the entry
        // snapshot leave the model as it was). Only the round-what-it-can
        // mode goes on to build a subset, and it returns the rest as skipped.
        if explicit {
            let refused: Vec<(EdgeId, BlendEdgeSkipReason)> = skipped
                .iter()
                .filter(|(e, _)| requested.contains(e))
                .cloned()
                .collect();
            if !refused.is_empty() {
                return Err(edges_not_buildable(&requested, &caller_ids, refused));
            }
        }
        if grounded_edges.is_empty() {
            return Err(OperationError::InvalidGeometry(
                "fillet: no selected edge lies on the solid's boundary".to_string(),
            ));
        }

        // Group edges into fillet chains; what a ball too big for a round corner
        // leaves there is made once the rounds beside it are in.
        let swallowed = |e: &EdgeId| mixed.swallowed.iter().any(|s| s.edge() == *e);
        grounded_edges.retain(|e| !swallowed(e));
        let edge_chains = group_edges_into_chains(model, &grounded_edges)?;

        // Create fillet surfaces for each chain
        let mut fillet_faces: Vec<FaceId> = Vec::new();
        let mut edge_to_face: HashMap<EdgeId, FaceId> = HashMap::new();
        let mut surgeries = Vec::new();
        for chain in edge_chains {
            let (chain_edge_faces, chain_surgeries) = create_fillet_chain(
                model,
                solid_id,
                chain,
                &options,
                &blend_graph,
                &edge_face_map,
                &chord_radii,
            )?;
            for (edge_id, face_id) in &chain_edge_faces {
                edge_to_face.insert(*edge_id, *face_id);
                fillet_faces.push(*face_id);
            }
            surgeries.extend(chain_surgeries);
        }
        for s in &mut surgeries {
            s.original_v0_corner_shared |= mixed.has(s.original_v0);
            s.original_v1_corner_shared |= mixed.has(s.original_v1);
        }

        // Re-stitch the surrounding topology and add fillet faces to the
        // outer shell so the resulting B-Rep is watertight.
        update_adjacent_faces(model, solid_id, &fillet_faces, &surgeries)?;

        // CF-β.5.2-B — register each surgery's cap-arc edges under the
        // original corner vertex when the corner is preserved. Mirrors
        // the chamfer-side block in `chamfer_edges`. The cap arc edge
        // constructed in `create_fillet_chain` connects the *offset*
        // vertices (`v_t1_start/v_t2_start` at radius `r` from V), not
        // V itself, so the mixed-kind cap synthesizer cannot recover
        // the rim from V's edge incidence. The registry provides an
        // O(1) lookup from V to its surviving cap arcs.
        if let Some(solid) = model.solids.get_mut(solid_id) {
            for s in &surgeries {
                if s.original_v0_corner_shared && !mixed.has(s.original_v0) {
                    solid.record_corner_cap_edge(s.original_v0, s.cap_v0_edge, BlendKind::Fillet);
                }
                if s.original_v1_corner_shared && !mixed.has(s.original_v1) {
                    solid.record_corner_cap_edge(s.original_v1, s.cap_v1_edge, BlendKind::Fillet);
                }
            }
        }

        // CF-β.5.2-A — register every opt-in partial-mixed corner
        // vertex in the host solid's `pending_mixed_kind_corners`
        // set BEFORE the `validate_result` gate runs. Mirrors the
        // chamfer-side registration in `chamfer::chamfer_edges`;
        // the β.4.2 carve-out inside `validate_filleted_solid`
        // consults this set via `filter_pending_corner_errors` to
        // drop non-manifold-edge errors at intentionally-open
        // corners. Vertices that no longer survive surgery (e.g.
        // the corner closed through one of the homogeneous paths
        // and V was removed) are filtered out.
        //
        // Task 3B — registration happens BEFORE the corner-blend
        // dispatch (was after) so `create_fillet_transitions` can
        // recognise the fillet-first FIRST call of a mixed pair
        // (pending + no prior chamfer) and retract the partial
        // corner's cap rims off the host planes. Behaviour for every
        // other path is unchanged: the finalize arm additionally
        // requires a prior opposite-kind blend at V, which an opt-in
        // first call never has.
        if !options.partial_corner_vertices.is_empty() {
            let alive_partial: Vec<VertexId> = options
                .partial_corner_vertices
                .iter()
                .copied()
                .filter(|&vid| model.vertices.get(vid).is_some())
                .collect();
            if let Some(solid) = model.solids.get_mut(solid_id) {
                for vid in alive_partial {
                    // CF-β.5.2-B — original degree captured pre-surgery
                    // (see `partial_corner_original_degrees` above);
                    // 0 fallback is defensive — the alive_partial
                    // filter above already excludes missing vertices.
                    let original_degree = partial_corner_original_degrees
                        .get(&vid)
                        .copied()
                        .unwrap_or(0);
                    solid.mark_pending_mixed_kind_corner(vid, original_degree);
                }
            }
        }

        // F5-α: corner-blend dispatch. After per-edge fillets have been
        // spliced in (so their cap arcs are committed to the shell),
        // emit the corner-sphere face for every BlendGraph corner the
        // dispatcher recognises (today: ConvexCorner{degree:3} with
        // equal radius + concurrent axes). Other corner kinds pass
        // through; supported kinds outside today's MVP surface as
        // typed BlendFailure::VertexBlendUnsupported.
        let corner_faces = create_fillet_transitions(
            model,
            solid_id,
            &blend_graph,
            &edge_to_face,
            &corner_positions,
            options.seam_continuity,
        )?;
        fillet_faces.extend(corner_faces);
        for plan in &mixed.plans {
            fillet_faces.extend(plan.build(model, solid_id, &surgeries, &edge_to_face)?);
        }
        for corner in &mixed.balls {
            fillet_faces.extend(corner.build(model, solid_id, &surgeries, &edge_to_face)?);
        }
        for pair in &mixed.bent {
            pair.build(model, solid_id, &surgeries, &edge_to_face)?;
        }
        for end in &mixed.ends {
            fillet_faces.extend(end.build(model, solid_id, &surgeries, &edge_to_face)?);
        }
        for pair in &mixed.pairs {
            pair.build(model, solid_id, &surgeries, &edge_to_face)?;
        }
        for joint in &mixed.joints {
            joint.build(model, solid_id, &surgeries, &edge_to_face)?;
        }
        for corner in &mixed.swallowed {
            let face = corner.build(model, solid_id, &surgeries, &edge_to_face)?;
            edge_to_face.insert(corner.edge(), face);
            fillet_faces.push(face);
        }
        into_own_shells(model, solid_id, &fillet_faces)?;
        drop_swallowed(model, solid_id, &hidden);
        let deviation = set_back_corner::set_back(
            model,
            solid_id,
            &edge_to_face,
            &edge_lines,
            &mut fillet_faces,
            &options,
        )?;

        // Persistent-id lineage (#11, slice 40-E): each roll face derives from
        // its source edge (via the two faces it bordered), corner patches from
        // the host solid PID. The re-trimmed neighbour faces keep their FaceId
        // and pre-fillet PID, so an agent's "the fillet on edge e" and a mate /
        // label anchored to a filleted-and-adjacent face both survive.
        assign_fillet_pids(
            model,
            solid_id,
            &edge_to_face,
            &edge_face_map,
            &fillet_faces,
        );

        // Task 3A (3B review finding M2) — pending registration now
        // happens BEFORE the dispatch above, so a vertex marked
        // pending and then consumed by this same call's transitions
        // (e.g. a redundant opt-in on a corner whose three edges were
        // all filleted here — the homogeneous apex-sphere path closes
        // the corner and drops V) would leave a permanently-stale
        // entry whose mere existence keeps the shell-scoped
        // Invalid-Euler carve-out arm active on every future
        // validation of this solid. Sweep the corpses before the
        // validate gate runs.
        let _ = super::mixed_kind_corner_cap::sweep_dead_pending_corners(model, solid_id);

        close_strips(model, solid_id, &fillet_faces)?;
        ends_on_its_faces(model, solid_id, &fillet_faces, options.holds_freeform)?;
        leaves_no_sliver(model, solid_id, &fillet_faces)?;
        if options.holds_freeform {
            super::freeform_end::meet_at_corners(model, solid_id, &fillet_faces)?;
        }

        // Validate result if requested
        if options.common.validate_result {
            validate_filleted_solid(model, solid_id, options.holds_freeform)?;
        }

        // What was BUILT is read off the surgery's own edge → blend-face
        // map, never off the request. A requested edge that reached this
        // point without a blend face is a silent drop by some path above;
        // the explicit contract refuses it (rolling everything back), the
        // round-what-it-can mode reports it.
        let built: HashSet<EdgeId> = edge_to_face.keys().copied().collect();
        {
            let named: HashSet<EdgeId> = skipped.iter().map(|(e, _)| *e).collect();
            let unbuilt: Vec<(EdgeId, BlendEdgeSkipReason)> = requested
                .iter()
                .copied()
                .filter(|e| !built.contains(e) && !named.contains(e))
                .map(|e| (e, BlendEdgeSkipReason::NotBuilt))
                .collect();
            if explicit && !unbuilt.is_empty() {
                return Err(edges_not_buildable(&requested, &caller_ids, unbuilt));
            }
            skipped.extend(unbuilt);
        }
        // Requested edges that were built, in request order (working ids):
        // the recorded event's inputs, so a replay asks for exactly the
        // edges this call rounded. When the radius is not one number, each edge
        // has its own beside it, and then the edges propagation added are
        // listed too: nothing else in the event says theirs.
        let one_radius = matches!(options.fillet_type, FilletType::Constant(_));
        let mut recorded: Vec<(EdgeId, serde_json::Value)> = input_edges_for_record
            .iter()
            .copied()
            .zip(input_edge_pids_for_record.iter().cloned())
            .collect();
        if !one_radius {
            recorded.extend(propagated);
        }
        recorded.retain(|(e, _)| built.contains(e));
        for (gone, kept, pid) in &bridged {
            if built.contains(kept) {
                recorded.push((*gone, pid.clone()));
            }
        }
        let (recorded_edges, recorded_pids): (Vec<EdgeId>, Vec<serde_json::Value>) =
            recorded.into_iter().unzip();

        // CF-α: populate the per-solid blend registry. Edges are
        // recorded by their pre-surgery IDs (they no longer exist in
        // `model.edges` — `splice_blend_edge` destroyed them — but
        // the registry uses the ID as a stable key for the
        // `validate_blend_conflict` gate, which fires *before*
        // `check_edges_exist`). Endpoint vertices are recorded only
        // when they survived surgery (the F5-α `corner_shared` path);
        // others were also destroyed and would never be re-queried.
        // Pre-collect the surviving vertex set under an immutable
        // borrow so the subsequent `solids.get_mut` doesn't fight
        // the borrow checker.
        let surviving_endpoints: Vec<VertexId> = {
            let mut seen: HashSet<VertexId> = HashSet::new();
            input_edge_endpoints
                .iter()
                .filter(|(eid, _)| built.contains(eid))
                .map(|&(_, vid)| vid)
                .filter(|vid| seen.insert(*vid))
                .filter(|vid| model.vertices.get(*vid).is_some())
                .collect()
        };
        if let Some(solid) = model.solids.get_mut(solid_id) {
            // Only edges a blend face was built for: recording a skipped
            // edge here made a retry fail "conflicting blend" and made
            // `select_edge` call a sharp edge blended.
            let mut built_sorted: Vec<EdgeId> = built.iter().copied().collect();
            built_sorted.sort_unstable();
            for eid in built_sorted {
                solid.record_blended_edge(eid, BlendKind::Fillet);
            }
            for vid in surviving_endpoints {
                solid.record_blended_vertex(vid, BlendKind::Fillet);
            }
            // CF-β.3 — tag every emitted fillet face (transition +
            // corner patch) with `BlendKind::Fillet` so the
            // mixed-kind corner cap synthesizer can locate the
            // surviving fillet faces at a shared corner without
            // re-deriving the classification from surface geometry.
            for &fid in &fillet_faces {
                solid.record_blend_face(fid, BlendKind::Fillet);
            }
        }

        // Record for attached recorders. `inputs` lists the user-supplied
        // edges (not the propagated superset — that's a derived detail).
        // `outputs` leads with `solid_id` so the lineage graph treats this
        // fillet as the new "producer" of the modified body — downstream
        // ops (shell-after-fillet, chamfer-after-fillet, …) then parent to
        // this event instead of jumping past it back to the primitive. The
        // generated fillet faces follow so the recorded op still names the
        // topology it introduced.
        model.set_solid_provenance(
            solid_id,
            crate::primitives::provenance::OperationKind::Fillet,
            Vec::new(),
        );
        // The radius the call ACTUALLY applied. `validate_fillet_inputs` and
        // the blend surgery both read the radius out of `options.fillet_type`;
        // `options.radius` is a secondary field callers routinely leave at the
        // `FilletOptions::default()` value of 5.0 while passing the real radius
        // in `fillet_type` (every `/api/geometry/fillet` uniform-constant
        // request does exactly that). Recording the untouched field made the
        // event LIE about the operation it describes, and replay — which reads
        // `radius` — rebuilt a 5.0 fillet: on the measured flange that is
        // geometrically infeasible, so the event broke with `Invalid radius: 5`
        // and quarantined the document; on a part where 5.0 happens to fit it
        // would have silently rebuilt a wrong-sized blend. Non-constant profile
        // types keep `options.radius`; their radii are in `edge_radii`, which
        // is what replay builds from.
        let applied_radius = match &options.fillet_type {
            FilletType::Constant(r) => *r,
            _ => options.radius,
        };
        // The report, in the caller's edge ids.
        let report_skipped = to_caller_skips(&caller_ids, &skipped);
        let report_built: Vec<EdgeId> = {
            let mut out: Vec<EdgeId> = Vec::new();
            for &e in &requested {
                if built.contains(&e) {
                    for &c in caller_ids.get(&e).map(Vec::as_slice).unwrap_or(&[e]) {
                        if !out.contains(&c) {
                            out.push(c);
                        }
                    }
                }
            }
            let mut extra: Vec<EdgeId> = built
                .iter()
                .copied()
                .filter(|e| !requested.contains(e))
                .collect();
            extra.sort_unstable();
            out.extend(extra);
            out
        };
        // `inputs` / `edge_pids` name the edges this call BUILT (a skipped
        // edge is not an input of the geometry it produced, and replaying it
        // would ask the kernel for work it never did). `propagation` and
        // `graceful_corner_skip` are recorded so replay re-runs the same
        // call; `skipped_edges` keeps the call's honest account in the log.
        // One radius, or course of radii, per edge of `inputs`: `radius` alone
        // cannot say those.
        let edge_radii: Option<Vec<serde_json::Value>> = if one_radius {
            None
        } else {
            recorded_edges
                .iter()
                .map(|&e| {
                    let made = bridged.iter().find(|(gone, ..)| *gone == e);
                    let made = made.map_or(e, |(_, kept, _)| *kept);
                    radius_record(&options.fillet_type, made, &chord_radii)
                })
                .collect()
        };
        // Given edge by edge and all the same, it is the one radius.
        let applied_radius = match edge_radii.as_deref() {
            Some([first, rest @ ..]) if rest.iter().all(|r| r == first) => {
                first.as_f64().unwrap_or(applied_radius)
            }
            _ => applied_radius,
        };
        let report = FilletReport {
            faces: fillet_faces,
            built_edges: report_built,
            skipped_edges: report_skipped,
            deviation,
        };
        Recorded {
            solid: solid_id,
            options: &options,
            radius: applied_radius,
            edge_radii,
            edges: &recorded_edges,
            pids: &recorded_pids,
            report: &report,
        }
        .record(model);

        // Drop the solid's cached mass-properties — volume, surface area,
        // COM and inertia tensor all changed when the blend faces were
        // spliced in. Without this, `calculate_solid_volume` returns the
        // pre-fillet figure, and `/api/agent/parts/{id}/mass` reports
        // stale data until the solid is rebuilt.
        if let Some(solid) = model.solids.get_mut(solid_id) {
            solid.invalidate_mass_props_cache();
        }

        Ok(report)
    })
}

/// Translate working-id skips into the caller's edge ids (an edge healed
/// into a co-curve survivor is reported under every id the caller used
/// for it), keeping the first reason per edge, in first-seen order.
fn to_caller_skips(
    caller_ids: &HashMap<EdgeId, Vec<EdgeId>>,
    skipped: &[(EdgeId, BlendEdgeSkipReason)],
) -> Vec<SkippedBlendEdge> {
    let mut out: Vec<SkippedBlendEdge> = Vec::new();
    for (e, reason) in skipped {
        let ids: &[EdgeId] = caller_ids
            .get(e)
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(e));
        for &c in ids {
            if !out.iter().any(|s| s.edge == c) {
                out.push(SkippedBlendEdge {
                    edge: c,
                    reason: reason.clone(),
                });
            }
        }
    }
    out
}

/// The explicit-list refusal: every requested edge in `unbuildable`, named
/// in the caller's ids, in request order.
fn edges_not_buildable(
    requested: &[EdgeId],
    caller_ids: &HashMap<EdgeId, Vec<EdgeId>>,
    mut unbuildable: Vec<(EdgeId, BlendEdgeSkipReason)>,
) -> OperationError {
    unbuildable.sort_by_key(|(e, _)| requested.iter().position(|r| r == e));
    OperationError::BlendFailed(Box::new(BlendFailure::EdgesNotBuildable {
        edges: to_caller_skips(caller_ids, &unbuildable),
    }))
}

/// The corner that made the fixpoint drop `edge`: the first endpoint (in
/// start, end order) whose incident edges in `universe` classify as a corner
/// fillet cannot synthesize. When neither endpoint fails on the full
/// universe (the edge fell to a cascade — a neighbour's drop demoted its
/// corner), the start vertex's classification is reported.
fn unsupported_corner_of_edge(
    model: &BRepModel,
    edge: EdgeId,
    universe: &HashSet<EdgeId>,
    exempt: &HashSet<VertexId>,
) -> (VertexId, BlendVertexKind) {
    let incidence = incident_edges_by_vertex(model, universe);
    let Some(ed) = model.edges.get(edge) else {
        return (0, BlendVertexKind::Cliff);
    };
    let classify = |v: VertexId| -> Option<BlendVertexKind> {
        incidence
            .get(&v)
            .map(|inc| blend_graph::classify_vertex_kind(model, inc))
    };
    for v in [ed.start_vertex, ed.end_vertex] {
        if exempt.contains(&v) {
            continue;
        }
        if let (Some(kind), Some(inc)) = (classify(v), incidence.get(&v)) {
            if inc.len() >= 2 && !is_synthesizable_corner(kind, inc.len()) {
                return (v, kind);
            }
        }
    }
    (
        ed.start_vertex,
        classify(ed.start_vertex).unwrap_or(BlendVertexKind::Cliff),
    )
}

/// The chord length this fillet type asks for on `edge_id`, or `None`
/// when the edge's profile is a radius schedule rather than a chord.
fn edge_chord_length(fillet_type: &FilletType, edge_id: EdgeId) -> Option<f64> {
    match fillet_type {
        FilletType::Chord(c) => Some(*c),
        FilletType::PerEdgeProfile(map) => match map.get(&edge_id) {
            Some(EdgeFilletProfile::Chord(c)) => Some(*c),
            _ => None,
        },
        _ => None,
    }
}

/// `true` when `fillet_type` carries a chord length anywhere.
fn carries_chord(fillet_type: &FilletType) -> bool {
    match fillet_type {
        FilletType::Chord(_) => true,
        FilletType::PerEdgeProfile(map) => map
            .values()
            .any(|p| matches!(p, EdgeFilletProfile::Chord(_))),
        _ => false,
    }
}

/// **The chord → radius seam.** Convert every chord length in
/// `fillet_type` into a rolling-ball radius, once per edge, before
/// anything downstream reads a radius.
///
/// A chord is not a radius. A chord of length `c` laid across an edge
/// whose faces turn their normals through `θ` is the chord of a circle
/// of radius
///
/// ```text
///     r = c / (2 · sin(θ/2))
/// ```
///
/// **`θ` is measured at the edge MIDPOINT (`t = 0.5`)**, by
/// `compute_face_angle`. The conversion is therefore EXACT for an edge
/// of constant dihedral - every planar-planar edge, every straight
/// prism edge, the plane/cylinder rims this kernel blends - and is a
/// midpoint approximation on an edge whose dihedral varies along its
/// length. It is not "the true radius" in general, and this doc does
/// not claim to be; it is the radius the requested chord implies at
/// the midpoint, which is the only place the kernel measures.
///
/// — the same formula the old `create_chord_fillet` applied at surgery
/// time, hoisted here so it runs *before* `blend_graph::build`,
/// `compute_setbacks`, the F6-α curvature gate, the half-neighbour
/// bound and the closed-rim pre-filter. Every one of
/// those consumed the raw chord as if it were a radius: on a 90° box
/// edge that overstated the radius by 41 %, and on a shallow dihedral
/// it *understated* it without bound (`θ → 0 ⇒ r → ∞`), which is
/// precisely why the curvature gate was disabled for chords.
///
/// Fills `out` for every edge in `edges` that carries a chord and is
/// not already present; edges whose profile is a radius schedule are
/// left out (their radius needs no conversion).
///
/// **Errors / refusals.** Three distinct outcomes, deliberately not
/// collapsed into one message:
///
/// * An edge that is not on `solid_id`'s boundary is skipped silently
///   — the existing `grounded_edges` filter owns that rejection and
///   names it properly.
/// * An edge whose dihedral cannot be measured, or which is
///   TANGENT-FLAT (`|sin(θ/2)| < tol.parallel_threshold()`, i.e. its
///   face normals coincide), has no radius: under `graceful` it joins
///   the drop list (mirroring the sibling all-edges pre-filters),
///   otherwise it is a typed refusal naming the edge and the angle.
/// * A CONCAVE edge (`sin(θ/2) < 0`) is refused UNCONDITIONALLY, in
///   both modes and for both request shapes. See the gate below for
///   why a capability gap may be skipped and a semantic gap may not.
///
/// The kernel never invents a radius for an edge whose geometry does
/// not determine one, and never records a negative one.
fn resolve_chord_radii(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    fillet_type: &FilletType,
    tol: Tolerance,
    graceful: bool,
    out: &mut HashMap<EdgeId, f64>,
) -> OperationResult<Vec<EdgeId>> {
    if !carries_chord(fillet_type) {
        return Ok(Vec::new());
    }
    let mut unmeasurable: Vec<EdgeId> = Vec::new();
    for &edge_id in edges {
        if out.contains_key(&edge_id) {
            continue;
        }
        let Some(chord) = edge_chord_length(fillet_type, edge_id) else {
            continue;
        };
        // Not on this solid's boundary — `grounded_edges` drops it and
        // reports the concrete reason; converting it here would only
        // shadow that with a chord-flavoured message.
        let Ok((face1_id, face2_id)) = get_adjacent_faces(model, solid_id, edge_id) else {
            continue;
        };
        let angle = match compute_face_angle(model, edge_id, face1_id, face2_id) {
            Ok(a) => a,
            Err(e) => {
                if graceful {
                    unmeasurable.push(edge_id);
                    continue;
                }
                return Err(e);
            }
        };
        // AUDIT-H1 tangent-flat gate, carried over from
        // `create_chord_fillet`: `half_sin = sin(θ/2)`, compared in
        // sin-space against the caller's angular tolerance
        // (`parallel_threshold() = sin(angle())`), which stays
        // numerically robust at small angles.
        //
        // The message it used to carry said "flat or reflex". It only
        // ever caught FLAT: the test is `|sin(θ/2)| < tol`, true at
        // θ ≈ 0 (face normals coincident) and at nothing else a real
        // B-Rep produces. Reflex is the `half_sin < 0` branch below,
        // which this string was quietly taking credit for.
        let half_sin = (angle / 2.0).sin();
        if half_sin.abs() < tol.parallel_threshold() {
            if graceful {
                unmeasurable.push(edge_id);
                continue;
            }
            return Err(OperationError::InvalidGeometry(format!(
                "fillet: edge {edge_id} is tangent-flat (dihedral {:.6} deg, |sin(theta/2)| \
                 below the angular tolerance): its faces meet with coincident normals, so a \
                 chord laid across it lies on no circle and determines no radius.",
                angle.to_degrees()
            )));
        }
        // CONCAVE CHORD: a NAMED REFUSAL, never a negative "radius".
        //
        // `robust_face_angle` returns a SIGNED normal-turn angle -
        // positive convex, negative concave - so `c / (2 sin(theta/2))`
        // comes out negative on a concave edge. That is not a small
        // radius; it is not a radius. Which sign convention a concave
        // chord should use has never been decided here, and a kernel
        // that cannot answer must say so rather than pass a negative
        // number downstream, where it re-disables the F6-alpha gate
        // through `fold(0.0, f64::max)`, no-ops the rim pre-filters
        // (they skip unless `r > 0.0`), and finally surfaces as
        // `InvalidRadius(-0.707)` - a message telling the caller to
        // shrink a radius they never supplied.
        //
        // Unconditional: NOT gated on `graceful`. The sibling
        // pre-filters skip an edge whose CORNER the kernel cannot yet
        // synthesise - a capability gap, where rounding the rest is
        // still honest. This is a semantic gap: there is no radius at
        // any size. Skipping it would round only the convex half of a
        // `fillet all edges` chord request and report success, and it
        // would make the two request shapes disagree again - the
        // top-level `Chord` selection dropping the edge in the
        // feasibility loop while `PerEdgeProfile` hard-refuses through
        // its representative min-fold.
        if half_sin < 0.0 {
            // Assembled with `concat!`, not `\` line continuations.
            // rustfmt reflows a continued literal onto ONE physical
            // line and the continuation's leading indentation then
            // survives INSIDE the string, so the refusal a caller
            // reads carries an 18-space gap mid-sentence. That is not
            // cosmetic: this message is the kernel's entire answer for
            // this request, and it is what an agent parses. `concat!`
            // has no continuation for rustfmt to fuse, so the runtime
            // text cannot drift from the source again.
            // `chord_fillet_on_concave_edge_refuses_by_name` asserts
            // the message holds no double space.
            return Err(OperationError::InvalidGeometry(format!(
                concat!(
                    "fillet: edge {edge_id} is concave (dihedral {degrees:.6} deg) and its ",
                    "chord length {chord} determines no radius here: the chord sign ",
                    "convention for concave edges is undecided in this kernel. Supply an ",
                    "explicit radius for this edge instead of a chord."
                ),
                edge_id = edge_id,
                degrees = angle.to_degrees(),
                chord = chord,
            )));
        }
        out.insert(edge_id, chord / (2.0 * half_sin));
    }
    Ok(unmeasurable)
}

/// This edge's converted chord radius, or `0.0` when the seam did not
/// record one. Coverage is guaranteed for every chord-carrying edge
/// that reaches this point ([`resolve_chord_radii`] runs on the
/// original selection and again after propagation); the `0.0` fallback
/// is defensive and propagates as an `InvalidRadius(0.0)` refusal
/// rather than a fabricated radius — the same shape the
/// `PerEdgeConstant` / `PerEdgeProfile` missing-key fallbacks use.
fn resolved_chord_radius(chord_radii: &HashMap<EdgeId, f64>, edge_id: EdgeId) -> f64 {
    chord_radii.get(&edge_id).copied().unwrap_or(0.0)
}

/// Create a fillet chain along connected edges.
///
/// Returns the new fillet face IDs alongside the per-edge
/// `BlendEdgeSurgery` data (one entry per 4-sided fillet face — the
/// 3-sided degenerate path returns no surgery). The surgery list is
/// passed downstream to `update_adjacent_faces` for topology
/// re-stitching.
/// Translate a [`FilletType`] into the [`BlendRadius`] shape that
/// [`blend_graph::build`] expects. F3-δ.4 wires the BlendGraph into
/// the constant-radius spine path; non-constant types are passed
/// through with their BlendRadius mapping so the graph classification
/// (convexity / dihedral / manifold-kind) still covers every selected
/// edge, even though the variable / function / chord paths don't yet
/// consult the graph for setback retraction.
///
/// Every value handed to the graph is a RADIUS. `chord_radii` carries
/// the per-edge conversions [`resolve_chord_radii`] measured before
/// the graph was built, so a `Chord` profile arrives here already in
/// radius units; a `Function` schedule is sampled at the surgery's own
/// density rather than reported as a placeholder.
pub(super) fn fillet_type_to_blend_radius(
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
) -> BlendRadius {
    match fillet_type {
        FilletType::Constant(r) => BlendRadius::Constant(*r),
        FilletType::Variable(r1, r2) => BlendRadius::Linear {
            start: *r1,
            end: *r2,
        },
        // F3-ε.2: per-station variable radius maps directly to the
        // kernel's `BlendRadius::Variable` shape, which `spine_solver`
        // already consumes (F3-ε.1). The samples are passed verbatim;
        // structural invariants (non-empty, monotone, in [0,1])
        // were enforced upstream by `validate_variable_stations`.
        FilletType::VariableStations(samples) => BlendRadius::Variable(samples.clone()),
        // F5-β.5: per-edge constant looked up by edge id. Missing
        // keys are rejected by `validate_fillet_inputs` upstream;
        // the fallback to `Constant(0.0)` here is defensive and
        // would propagate as an `InvalidRadius(0.0)` downstream.
        FilletType::PerEdgeConstant(map) => {
            BlendRadius::Constant(map.get(&edge_id).copied().unwrap_or(0.0))
        }
        // F5-β.5.6/.7: per-edge profile. For `Radius(_)` we forward
        // the inner `BlendRadius` so the graph classifies the edge
        // by its actual schedule. A `Chord` entry is reported as the
        // TRUE radius `resolve_chord_radii` measured for this edge —
        // the graph never sees a chord length.
        // Missing keys are rejected by `validate_fillet_inputs`
        // upstream; the fallback to `Constant(0.0)` here is
        // defensive and would propagate as an `InvalidRadius(0.0)`
        // downstream.
        FilletType::PerEdgeProfile(map) => match map.get(&edge_id) {
            Some(EdgeFilletProfile::Radius(b)) => b.clone(),
            Some(EdgeFilletProfile::Chord(_)) => {
                BlendRadius::Constant(resolved_chord_radius(chord_radii, edge_id))
            }
            None => BlendRadius::Constant(0.0),
        },
        // A radius function is sampled at the surgery's own density
        // and folded to its LARGEST value: the graph uses this to
        // classify the edge and to size corner setbacks, and a
        // setback that under-reaches leaves the spine long enough to
        // collide with its neighbour. Taking the max is the
        // conservative direction. (`BlendRadius::Variable` is
        // deliberately not used here: its stations are edge-parameter
        // stations of the *selected* schedule, and F4 owns wiring a
        // sampled function into the graph as a varying schedule.)
        FilletType::Function(f) => BlendRadius::Constant(max_finite_function_radius(f.as_ref())),
        // The chord was converted to a true radius at the seam
        // (`resolve_chord_radii`) before this graph was built.
        FilletType::Chord(_) => BlendRadius::Constant(resolved_chord_radius(chord_radii, edge_id)),
    }
}

/// The radius of `edge_id` when it is one number along the whole edge.
fn constant_radius(
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Option<f64> {
    if matches!(fillet_type, FilletType::Function(_)) {
        return None;
    }
    match fillet_type_to_blend_radius(fillet_type, edge_id, chord_radii) {
        BlendRadius::Constant(r) if r > 0.0 => Some(r),
        _ => None,
    }
}

/// The radius `edge_id` has where it ends at `vertex`, when it comes there without a
/// slope: a round that starts there with the same one runs on from it smoothly.
fn radius_at_end(
    model: &BRepModel,
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
    vertex: VertexId,
) -> Option<f64> {
    if let FilletType::PerEdgeProfile(map) = fillet_type {
        if let Some(EdgeFilletProfile::Radius(BlendRadius::Eased { start, end })) =
            map.get(&edge_id)
        {
            let at_start = model.edges.get(edge_id)?.start_vertex == vertex;
            return Some(if at_start { *start } else { *end });
        }
    }
    constant_radius(fillet_type, edge_id, chord_radii)
}

/// The radius along `edge_id` as the recorded event states it: a number, or
/// `{"linear": [start, end]}`, or `{"stations": [[parameter, radius], ...]}`. A
/// radius given as a function cannot be written down.
pub(super) fn radius_record(
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Option<serde_json::Value> {
    if matches!(fillet_type, FilletType::Function(_)) {
        return None;
    }
    Some(
        match fillet_type_to_blend_radius(fillet_type, edge_id, chord_radii) {
            BlendRadius::Constant(r) => serde_json::json!(r),
            BlendRadius::Linear { start, end } => serde_json::json!({ "linear": [start, end] }),
            BlendRadius::Variable(stations) => serde_json::json!({ "stations": stations }),
            BlendRadius::Eased { start, end } => serde_json::json!({ "eased": [start, end] }),
        },
    )
}

pub(super) fn edge_pid_value(model: &BRepModel, edge: EdgeId) -> serde_json::Value {
    model.edge_pid(edge).map_or(serde_json::Value::Null, |p| {
        serde_json::Value::String(p.as_u128().to_string())
    })
}

/// The corners of `edges` where convex and concave edges meet, planned.
fn mixed_corners(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Corners {
    let left_open = &options.partial_corner_vertices;
    Corners::plan(
        model,
        solid_id,
        edges,
        &|e| constant_radius(&options.fillet_type, e, chord_radii),
        &|e, v| radius_at_end(model, &options.fillet_type, e, chord_radii, v),
        left_open,
        options.mixed_corner,
    )
}

/// The edges of a round-what-it-can request that can be rounded, the others
/// named in `skipped`. An edge dropped for one reason can leave a corner without
/// one of its edges, so the checks repeat until nothing more goes.
fn roundable(
    model: &BRepModel,
    solid_id: SolidId,
    mut edges: Vec<EdgeId>,
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    skipped: &mut Vec<(EdgeId, BlendEdgeSkipReason)>,
) -> OperationResult<Vec<EdgeId>> {
    loop {
        edges = without_unmade_corners(model, solid_id, edges, options, chord_radii, skipped)?;
        let whole = edges.len();
        edges = without_unmade_rims(model, edges, options, chord_radii, skipped)?;

        // A straight edge with a hole where its round would lie, or a radius the
        // edge has no room for. When that is every edge left, the checks further
        // on say so.
        let mixed = mixed_corners(model, solid_id, &edges, options, chord_radii);
        let mut blocked: Vec<(EdgeId, BlendEdgeSkipReason)> = Vec::new();
        let mut refused = radius_refusals(model, solid_id, &edges, options, chord_radii);
        for &e in &edges {
            let radius = edge_representative_radius(options, chord_radii, e);
            if let Some(face) = hole_in_the_way(model, e, radius, &mixed) {
                let detail =
                    format!("a fillet of radius {radius} would run over a hole in face {face}");
                blocked.push((e, BlendEdgeSkipReason::Refused { detail }));
            } else if let Err(detail) =
                voids_under(model, solid_id, e, &edges, options, chord_radii)
            {
                blocked.push((e, BlendEdgeSkipReason::Refused { detail }));
            } else if let Some((reason, _)) = refused.remove(&e) {
                blocked.push((e, reason));
            }
        }
        if blocked.len() < edges.len() {
            edges.retain(|e| !blocked.iter().any(|(b, _)| b == e));
            skipped.extend(blocked);
        }
        if edges.len() == whole {
            return Ok(edges);
        }
    }
}

/// Whether `edge` ends at one of `vertices`.
fn touches(model: &BRepModel, edge: EdgeId, vertices: &[VertexId]) -> bool {
    model
        .edges
        .get(edge)
        .is_some_and(|e| vertices.contains(&e.start_vertex) || vertices.contains(&e.end_vertex))
}

/// ALL-edges "round what it can" pre-filter (live-dogfood fix,
/// 2026-07-12). When the caller opts into `graceful_corner_skip` (the
/// `fillet ALL edges` path — no explicit `edge_ids`), DROP up front every
/// edge incident to a corner whose same-kind patch synthesis is not yet
/// implemented (`ConcaveCorner { degree: 1 | 2 }` — e.g. a blind bore rim
/// meeting a pocket floor — `Mixed` / `Cliff`, non-apex convex degrees)
/// AND every single-edge termination that is not a clean 3-valent corner
/// (surgery's `find_third_face_at_vertex` would 500 with "No face
/// perpendicular to blend … requires a 3-valent corner"). Rounding the
/// rest honours the `fillet_edges` contract ("seams / over-radius edges
/// are SKIPPED — it rounds everything it can rather than refusing the
/// whole op"); without this, ONE unsupported corner made the entry-point
/// `validate_corner_compatibility` (or later corner surgery) refuse the
/// ENTIRE operation. Skipped corners are reported, never silently
/// dropped. The EXPLICIT-`edge_ids` contract (`graceful_corner_skip ==
/// false`) is untouched: it still honest-refuses via the pre-flight.
fn without_unmade_corners(
    model: &BRepModel,
    solid_id: SolidId,
    mut edges: Vec<EdgeId>,
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    skipped: &mut Vec<(EdgeId, BlendEdgeSkipReason)>,
) -> OperationResult<Vec<EdgeId>> {
    let mut keep: HashSet<EdgeId> = edges.iter().copied().collect();
    let mut skipped_corners: Vec<(VertexId, BlendVertexKind)> = Vec::new();
    // Why the first corner given up cannot be made, unless its kind says it.
    let mut why: Option<OperationError> = None;
    while !keep.is_empty() {
        let now: Vec<EdgeId> = edges.iter().copied().filter(|e| keep.contains(e)).collect();
        // Corners of convex and concave edges that can be made are no reason
        // to skip anything; one that cannot be takes all its edges with it.
        let mut mixed = mixed_corners(model, solid_id, &now, options, chord_radii);
        if mixed.unmade.is_empty() {
            let mut spared = options.partial_corner_vertices.clone();
            spared.extend(mixed.vertices());
            let (kept, corners) =
                retain_all_mode_synthesizable_edges(model, solid_id, &now, &spared);
            skipped_corners.extend(corners);
            if kept.len() < keep.len() {
                keep = kept;
                continue;
            }
            if !mixed.plans.is_empty() {
                // What the corners at an edge's two ends take of it.
                let mut probe = BRepModel::new();
                crate::primitives::snapshot::ModelSnapshot::take(model).restore(&mut probe);
                let graph =
                    blend_graph_of(&mut probe, solid_id, &now, options, chord_radii, &mixed);
                if let Ok(graph) = graph {
                    mixed.give_up_crowded(&probe, &graph);
                }
            }
            if mixed.unmade.is_empty() {
                break;
            }
        }
        if skipped_corners.is_empty() {
            why = mixed.refusal();
        }
        let gone: Vec<VertexId> = mixed.unmade.keys().copied().collect();
        skipped_corners.extend(gone.iter().map(|&v| (v, BlendVertexKind::Mixed)));
        keep.retain(|&e| !touches(model, e, &gone));
    }
    if keep.len() < edges.len() {
        if keep.is_empty() {
            // Nothing is roundable — refuse cleanly (transactionally: the
            // model is untouched here) with a typed reason naming an
            // offending corner rather than a surgery crash.
            if let Some(why) = why {
                return Err(why);
            }
            let (vertex, kind) = skipped_corners
                .first()
                .copied()
                .unwrap_or((0, BlendVertexKind::Cliff));
            return Err(OperationError::BlendFailed(Box::new(
                BlendFailure::VertexBlendUnsupported {
                    vertex,
                    kind,
                    reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                },
            )));
        }
        tracing::warn!(
            target: "geometry_engine::blend",
            "fillet (all-edges): skipping {} corner(s) whose patch synthesis is \
             unimplemented — {:?}; rounding {} of {} candidate edge(s)",
            skipped_corners.len(),
            skipped_corners,
            keep.len(),
            edges.len(),
        );
        for &e in edges.iter().filter(|e| !keep.contains(e)) {
            // Name the skipped corner at one of this edge's endpoints;
            // an edge with no such corner was dropped because the
            // blend graph does not accept it (seam / open boundary).
            let corner = model.edges.get(e).and_then(|ed| {
                skipped_corners
                    .iter()
                    .find(|(v, _)| *v == ed.start_vertex || *v == ed.end_vertex)
                    .copied()
            });
            let reason = match corner {
                Some((vertex, corner)) => BlendEdgeSkipReason::UnsupportedCorner { vertex, corner },
                None => BlendEdgeSkipReason::NotFilletable,
            };
            skipped.push((e, reason));
        }
        edges.retain(|e| keep.contains(e));
    }
    Ok(edges)
}

/// The edges without the closed rims whose round does not fit, each named with
/// why. One at a time: a rim left sharp leaves its neighbours the more room.
fn without_unmade_rims(
    model: &BRepModel,
    mut edges: Vec<EdgeId>,
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    skipped: &mut Vec<(EdgeId, BlendEdgeSkipReason)>,
) -> OperationResult<Vec<EdgeId>> {
    let tol = options.common.tolerance;
    let round = |e: EdgeId| Size::Round(edge_representative_radius(options, chord_radii, e));
    let mut unmade: Vec<(EdgeId, OperationError)> = Vec::new();
    for &e in &edges {
        if !model.edges.get(e).is_some_and(Edge::is_loop) {
            continue;
        }
        let Ok((f1, f2)) = get_adjacent_faces_safe(model, e) else {
            continue;
        };
        let moves = |other: EdgeId, face: FaceId| {
            if !edges.contains(&other) || unmade.iter().any(|(u, _)| *u == other) {
                return 0.0;
            }
            let Ok((a, b)) = get_adjacent_faces_safe(model, other) else {
                return 0.0;
            };
            let radius = edge_representative_radius(options, chord_radii, other);
            coaxial_rim::reach(model, other, [a, b], round(other), face, tol)
                .or_else(|| flat_reach(model, other, radius).map(|(_, _, reach)| reach))
                .unwrap_or(radius)
        };
        let radius = edge_representative_radius(options, chord_radii, e);
        let fits = coaxial_rim::round_fits(model, e, [f1, f2], radius, tol)
            .unwrap_or_else(|| coaxial_rim::check(model, e, [f1, f2], round(e), &moves, tol));
        if let Err(why) = fits {
            unmade.push((e, why));
        }
    }
    if unmade.len() == edges.len() {
        // Nothing to round: the first of the reasons, and the model as it was.
        return unmade
            .into_iter()
            .next()
            .map_or(Ok(edges), |(_, why)| Err(why));
    }
    if !unmade.is_empty() {
        tracing::warn!(
            target: "geometry_engine::blend",
            "fillet (all-edges): {} rim(s) of {} candidate edge(s) have no room for their round",
            unmade.len(),
            edges.len(),
        );
        edges.retain(|e| !unmade.iter().any(|(u, _)| u == e));
        skipped.extend(unmade.into_iter().map(|(e, why)| {
            let detail = why.to_string();
            (e, BlendEdgeSkipReason::Refused { detail })
        }));
    }
    Ok(edges)
}

/// The `edges` of a call that have no room for their radii, and why. Where some
/// have none by themselves it is those: the others may have it without them.
fn radius_refusals(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> HashMap<EdgeId, (BlendEdgeSkipReason, OperationError)> {
    let of = |e: EdgeId, edges: &[EdgeId]| {
        radius_refusal(model, solid_id, e, edges, options, chord_radii).map(|why| (e, why))
    };
    let together: HashMap<_, _> = edges.iter().filter_map(|&e| of(e, edges)).collect();
    let alone: HashMap<_, _> = edges
        .iter()
        .filter(|&e| together.contains_key(e))
        .filter_map(|&e| of(e, &[e]))
        .collect();
    if alone.is_empty() {
        together
    } else {
        alone
    }
}

/// The radii a fillet asks for along `edge_id`: all of them, but for a function,
/// which is looked at often.
fn radii_on(
    edge_id: EdgeId,
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Vec<f64> {
    match &options.fillet_type {
        FilletType::Constant(r) => vec![*r],
        FilletType::Variable(r1, r2) => vec![*r1, *r2],
        FilletType::VariableStations(samples) => samples.iter().map(|&(_, r)| r).collect(),
        // F5-β.5: pick this edge's per-edge radius out of the
        // map for half-edge-length bounds-checking. Missing
        // keys are rejected by `validate_fillet_inputs`
        // upstream; the fallback to the legacy
        // `options.radius` here is purely defensive — if
        // validation passes, the key is present.
        FilletType::PerEdgeConstant(map) => {
            vec![map.get(&edge_id).copied().unwrap_or(options.radius)]
        }
        // F5-β.5.6/.7: per-edge profile — feed every sample
        // of *this* edge's profile (not the global max) into
        // the half-edge-length bounds check. `Radius(Constant)`
        // → one sample, `Radius(Linear)` → two endpoints,
        // `Radius(Variable)` → every station radius, `Chord`
        // → the radius the seam measured for this edge (the
        // raw chord value used to be fed here, which is a
        // different quantity: on a 90° dihedral it overstates
        // the radius by 41 %, on a shallow one it understates
        // it without bound).
        // Missing keys are rejected by `validate_fillet_inputs`
        // upstream; the fallback to `options.radius` here is
        // purely defensive — if validation passes, the key is
        // present.
        FilletType::PerEdgeProfile(map) => match map.get(&edge_id) {
            Some(EdgeFilletProfile::Radius(BlendRadius::Constant(r))) => vec![*r],
            Some(EdgeFilletProfile::Radius(
                BlendRadius::Linear { start, end } | BlendRadius::Eased { start, end },
            )) => {
                vec![*start, *end]
            }
            Some(EdgeFilletProfile::Radius(BlendRadius::Variable(samples))) => {
                samples.iter().map(|&(_, r)| r).collect()
            }
            Some(EdgeFilletProfile::Chord(_)) => {
                vec![resolved_chord_radius(chord_radii, edge_id)]
            }
            None => vec![options.radius],
        },
        // Every sample of the schedule, not one of them.
        FilletType::Function(f) => sample_radius_function(f.as_ref()),
        FilletType::Chord(_) => vec![resolved_chord_radius(chord_radii, edge_id)],
    }
}

/// Whether the ball of each open edge of `of`, among the `edges` of a call, goes
/// into the hollow of every round face beside it, or past a round corner it is too
/// big for. A closed rim is measured where it is made.
fn fits_its_round_faces(
    model: &BRepModel,
    solid_id: SolidId,
    of: &[EdgeId],
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> OperationResult<()> {
    let radius_of = |e: EdgeId| constant_radius(&options.fillet_type, e, chord_radii);
    for &e in of {
        if model.edges.get(e).is_some_and(Edge::is_loop) {
            continue;
        }
        let radii = radii_on(e, options, chord_radii);
        let largest = radii.into_iter().fold(0.0, f64::max);
        let Err(f) = feasibility::validate_radius_against_curvature(model, &[e], largest) else {
            continue;
        };
        if options.mixed_corner != MixedCornerShape::Refuse {
            let all = run_of(model, edges.to_vec(), options)?;
            if Swallowed::of(model, solid_id, &all, e, &radius_of).is_some() {
                continue;
            }
        }
        return Err(OperationError::BlendFailed(Box::new(f)));
    }
    Ok(())
}

/// Why `edge_id`, one of the `edges` of a call, has no room for its radius, if it
/// has none: what the ball takes of the edges beside it, with the others.
fn radius_refusal(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Option<(BlendEdgeSkipReason, OperationError)> {
    for radius in radii_on(edge_id, options, chord_radii) {
        if let Err(e) = validate_fillet_radius(radius) {
            let detail = e.to_string();
            return Some((BlendEdgeSkipReason::Refused { detail }, e));
        }
    }
    let (face1, face2) = get_adjacent_faces_safe(model, edge_id).ok()?;
    let radius_at = |e: EdgeId, v: VertexId| {
        if !edges.contains(&e) {
            return None;
        }
        let at_start = model.edges.get(e)?.start_vertex == v;
        let t = if at_start { 0.0 } else { 1.0 };
        Some(radius_along(&options.fillet_type, e, chord_radii, t))
    };
    let tol = options.common.tolerance;
    let fits = fits_its_round_faces(model, solid_id, &[edge_id], edges, options, chord_radii);
    if let Err(refusal) = fits {
        let detail = refusal.to_string();
        return Some((BlendEdgeSkipReason::Refused { detail }, refusal));
    }
    let course = |e: EdgeId, t: f64| {
        edges
            .contains(&e)
            .then(|| radius_along(&options.fillet_type, e, chord_radii, t))
    };
    let stations = stations_of(&options.fillet_type, edge_id, chord_radii);
    let beside = short_beside(model, edge_id, [face1, face2], &radius_at, tol);
    let across = short_across(model, edge_id, [face1, face2], &course, &stations, tol);
    // The tighter of the two: the size named has to pass both.
    let short = beside
        .into_iter()
        .chain(across)
        .min_by(|a, b| (a.largest / a.radius).total_cmp(&(b.largest / b.radius)))?;
    let refusal = no_room_beside(&match options.reach {
        // Said in what the caller gave: on one edge the two go up and down alike.
        Some(reach) => Short {
            radius: reach,
            largest: reach * short.largest / short.radius,
            ..short
        },
        None => short,
    });
    let reason = if short.across.is_some() || options.reach.is_some() {
        BlendEdgeSkipReason::Refused {
            detail: refusal.to_string(),
        }
    } else {
        BlendEdgeSkipReason::RadiusExceedsNeighbour {
            radius: short.radius,
            neighbour_edge: Some(short.border),
            neighbour_length: Some(short.length),
            largest_radius: Some(short.largest),
        }
    };
    Some((reason, refusal))
}

/// Parameters of `edge_id` between which its radius changes evenly.
fn stations_of(
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Vec<f64> {
    const LOOKS: usize = 64;
    if matches!(fillet_type, FilletType::Function(_)) {
        return (0..=LOOKS).map(|i| i as f64 / LOOKS as f64).collect();
    }
    let mut at = vec![0.0, 1.0];
    match fillet_type_to_blend_radius(fillet_type, edge_id, chord_radii) {
        BlendRadius::Variable(stations) => at.extend(stations.iter().map(|&(t, _)| t)),
        BlendRadius::Eased { .. } => at.extend((1..LOOKS).map(|i| i as f64 / LOOKS as f64)),
        BlendRadius::Constant(_) | BlendRadius::Linear { .. } => {}
    }
    at
}

/// The radius `edge_id` has at `t` of it.
fn radius_along(
    fillet_type: &FilletType,
    edge_id: EdgeId,
    chord_radii: &HashMap<EdgeId, f64>,
    t: f64,
) -> f64 {
    if let FilletType::Function(f) = fillet_type {
        return f(t);
    }
    match fillet_type_to_blend_radius(fillet_type, edge_id, chord_radii) {
        BlendRadius::Constant(r) => r,
        BlendRadius::Linear { start, end } => start + (end - start) * t,
        BlendRadius::Variable(stations) => piecewise_linear_radius(&stations, t),
        BlendRadius::Eased { start, end } => eased(start, end, t),
    }
}

/// The blend graph of `edges` with what the corner at each end takes of every
/// edge.
fn blend_graph_of(
    model: &mut BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    mixed: &Corners,
) -> OperationResult<BlendGraph> {
    let selection: Vec<(EdgeId, BlendRadius)> = edges
        .iter()
        .map(|&e| {
            let radius = fillet_type_to_blend_radius(&options.fillet_type, e, chord_radii);
            (e, radius)
        })
        .collect();
    let mut blend_graph = blend_graph::build(model, &selection)?;
    // The mixed corners are trimmed and closed by their own plan; the graph
    // keeps only the corners the steps below know.
    blend_graph.vertices.retain(|v, _| !mixed.has(*v));
    blend_graph.joints = mixed.vertices().filter(|&v| mixed.ends_square(v)).collect();
    blend_graph::compute_setbacks(model, &mut blend_graph)?;
    for (vertex, e, setback) in mixed.setbacks() {
        let at_start = model
            .edges
            .get(e)
            .is_some_and(|ed| ed.start_vertex == vertex);
        if let Some(b) = blend_graph.edges.get_mut(&e) {
            if at_start {
                b.start_setback = Some(setback);
            } else {
                b.end_setback = Some(setback);
            }
        }
    }
    // F5-α.3: refine setbacks at `ConvexCorner { degree: 3 }`
    // apex corners. The Hoffmann smooth-closure value from
    // `compute_setbacks` is correct for a two-edge corner whose
    // adjacent cylinders meet tangentially; for apex-sphere
    // termination each cylinder spine must retract all the way
    // to the rolling-ball centre `C` so the V-side cap arc lands
    // on the apex. For a rectilinear box corner this overrides
    // `r·cos(π/4) ≈ 0.707·r` with `r`; corners outside the
    // F5-α scope (non-planar adjacencies, mixed radii, rank-
    // deficient axes) are silently left at the Hoffmann
    // baseline.
    blend_graph::compute_apex_setbacks(model, &mut blend_graph)?;

    // CF-β.5.2-B — clear Hoffmann / apex setbacks at partial-mixed
    // corners so each fillet arc's V-end trims to the simple
    // offset point `V + r·u` along the face-boundary tangent
    // direction, matching the chamfer's `offset == r` convention.
    // Without this, the 3-edge partial-mixed cap loop fails to
    // close because the fillet arc endpoints sit at the Hoffmann
    // retraction `r·cos(θ/2)` (≈ 0.71·r for orthogonal corners)
    // while the chamfer cap-edge endpoints sit at `r` along the
    // non-chamfered adjacent edges — the two conventions produce
    // genuinely different points and the cap-walker cannot dedup
    // them. Two sources of partial-mixed vertices are unioned:
    //   1. Explicit opt-in via `options.partial_corner_vertices`
    //      (first call of a kind-mismatched pair).
    //   2. Auto-detected via `solid.is_mixed_kind_corner_pending`
    //      (second call after an opposite-kind first call left V
    //      registered in `pending_mixed_kind_corners`).
    // Both signals point to the same geometric fact: the V-end of
    // this fillet arc terminates at a chamfer face, not at a
    // smooth-closure tangent / apex-sphere.
    {
        let mut partial_corners: Vec<VertexId> = options.partial_corner_vertices.clone();
        if let Some(solid) = model.solids.get(solid_id) {
            for vid in blend_graph.vertices.keys() {
                if solid.is_mixed_kind_corner_pending(*vid) && !partial_corners.contains(vid) {
                    partial_corners.push(*vid);
                }
            }
        }
        blend_graph::clear_setbacks_at(&mut blend_graph, model, &partial_corners);
    }
    Ok(blend_graph)
}

/// Validate the structural invariants of a
/// `FilletType::VariableStations` payload. Failure surfaces as
/// `OperationError::InvalidInput` because the problem is in the
/// caller-supplied selection, not in the topology.
///
/// Rules:
/// - Non-empty.
/// - Stations strictly increasing.
/// - First station ≥ 0.0, last ≤ 1.0.
/// - Every radius > 0 and finite.
fn validate_variable_stations(samples: &[(f64, f64)]) -> OperationResult<()> {
    validate_variable_stations_labelled(samples, "fillet_type.VariableStations")
}

/// Same structural checks as [`validate_variable_stations`] but with
/// a caller-supplied `label` so the `parameter` field on the
/// resulting `InvalidInput` error reads
/// `<label>[<i>].station` instead of
/// `fillet_type.VariableStations[<i>].station`.
///
/// Used by `PerEdgeProfile` validation so the failing parameter
/// names the offending edge (e.g.
/// `fillet_type.PerEdgeProfile[42].Variable[3].station`) rather
/// than the generic VariableStations label.
fn validate_variable_stations_labelled(samples: &[(f64, f64)], label: &str) -> OperationResult<()> {
    if samples.is_empty() {
        return Err(OperationError::InvalidInput {
            parameter: label.into(),
            expected: "non-empty list of (station, radius) samples".into(),
            received: "empty list".into(),
        });
    }
    for (i, &(s, r)) in samples.iter().enumerate() {
        if !s.is_finite() || !r.is_finite() {
            return Err(OperationError::InvalidInput {
                parameter: format!("{label}[{i}]"),
                expected: "finite station and radius".into(),
                received: format!("station={s}, radius={r}"),
            });
        }
        if r <= 0.0 {
            return Err(OperationError::InvalidInput {
                parameter: format!("{label}[{i}].radius"),
                expected: "> 0".into(),
                received: format!("{r}"),
            });
        }
    }
    if samples[0].0 < 0.0 {
        return Err(OperationError::InvalidInput {
            parameter: format!("{label}[0].station"),
            expected: "≥ 0.0".into(),
            received: format!("{}", samples[0].0),
        });
    }
    let last_station = samples[samples.len() - 1].0;
    if last_station > 1.0 {
        return Err(OperationError::InvalidInput {
            parameter: format!("{label}[last].station"),
            expected: "≤ 1.0".into(),
            received: format!("{last_station}"),
        });
    }
    for window in samples.windows(2) {
        if window[1].0 <= window[0].0 {
            return Err(OperationError::InvalidInput {
                parameter: format!("{label}.station"),
                expected: "strictly increasing".into(),
                received: format!("{} → {}", window[0].0, window[1].0),
            });
        }
    }
    Ok(())
}

/// Evaluate a piecewise-linear radius profile at parameter `u`.
///
/// `samples` must satisfy the invariants enforced by
/// `validate_variable_stations`: non-empty, stations strictly
/// increasing, first ≥ 0, last ≤ 1, every radius > 0 and finite.
///
/// Out-of-range `u` is clamped to the nearest endpoint (constant
/// extension). This is the same convention used by `BlendRadius`'s
/// internal sampler in `blend_graph.rs` so the kernel-layer fillet
/// dispatch and the spine-solver sampling agree on the radius
/// profile shape.
fn piecewise_linear_radius(samples: &[(f64, f64)], u: f64) -> f64 {
    // Invariants: samples non-empty, monotone. Endpoints clamp.
    if u <= samples[0].0 {
        return samples[0].1;
    }
    let last = samples.len() - 1;
    if u >= samples[last].0 {
        return samples[last].1;
    }
    // Locate the interval (linear scan is fine — station counts
    // are small, typically 2-8).
    for window in samples.windows(2) {
        let (s0, r0) = window[0];
        let (s1, r1) = window[1];
        if u >= s0 && u <= s1 {
            // Strictly increasing guarantees s1 > s0.
            let t = (u - s0) / (s1 - s0);
            return r0 + t * (r1 - r0);
        }
    }
    // Unreachable given the invariants — kept as a safety net so
    // a future violation surfaces with a defined value rather
    // than panicking.
    samples[last].1
}

/// F5-α.2 (+ Task #82 Slice 1) — true when `vertex` is classified by
/// `blend_graph` as a 3-edge apex corner that routes through the
/// apex-sphere synthesizer: either a `ConvexCorner { degree: 3 }` or a
/// re-entrant `ConcaveCorner { degree: 3 }` (three same-convexity blend
/// edges in this pass share this vertex). When true, `BlendEdgeSurgery`
/// flags this side of the edge as corner-shared so [`splice_blend_edge`]
/// skips the V-side rewires + cap insertion + vertex removal, leaving that
/// work to [`apply_apex_sphere_corner`] after every per-edge splice has
/// run. Without this flag the FIRST edge's splice at the corner drops the
/// shared vertex, and the remaining two edges' surgeries fail validation
/// with `BlendEdgeSurgery original_v? N missing from model`.
///
/// Returns `false` for any other classification (degree ≠ 3, mixed,
/// smooth, cliff, or absent from the graph).
fn is_three_edge_apex_corner(blend_graph: &BlendGraph, vertex: VertexId) -> bool {
    matches!(
        blend_graph.vertex(vertex).map(|v| v.kind),
        Some(BlendVertexKind::ConvexCorner { degree: 3 })
            | Some(BlendVertexKind::ConcaveCorner { degree: 3 })
    )
}

/// A vertex shared by ≥2 selected blend edges is only SAFE for the per-edge
/// surgery + corner-transition pipeline when the kernel can synthesize its
/// corner patch. Today that is exactly the degree-3 convex / concave apex
/// sphere (Task #82 Slice 1), plus the tangent-smooth degree-2 chain interior
/// (`Smooth`), which carries the spine through continuously and needs no patch.
/// Every other multi-edge classification (`Mixed`, `Cliff`, sharp degree-2,
/// degree ≥ 4) has no patch synthesizer: filleting its incident edges runs the
/// destructive splice that consumes the shared vertex and crashes the corner's
/// remaining edges. Degree-1 vertices (a single incident edge) are always safe
/// — the per-edge cylinder fillet closes its own termination.
fn is_synthesizable_corner(kind: BlendVertexKind, kept_degree: usize) -> bool {
    if kept_degree <= 1 {
        return true;
    }
    matches!(
        kind,
        BlendVertexKind::ConvexCorner { degree: 3 }
            | BlendVertexKind::ConcaveCorner { degree: 3 }
            | BlendVertexKind::Smooth
    )
}

/// Map every vertex touched by `edges` to the subset of `edges` incident to it.
pub(crate) fn incident_edges_by_vertex(
    model: &BRepModel,
    edges: &HashSet<EdgeId>,
) -> HashMap<VertexId, Vec<EdgeId>> {
    let mut out: HashMap<VertexId, Vec<EdgeId>> = HashMap::new();
    for &eid in edges {
        if let Some(edge) = model.edges.get(eid) {
            out.entry(edge.start_vertex).or_default().push(eid);
            if edge.end_vertex != edge.start_vertex {
                out.entry(edge.end_vertex).or_default().push(eid);
            }
        }
    }
    out
}

/// Combinatorial fixpoint: drop every edge incident to an unsupported multi-edge
/// corner, iterating until the retained selection has ONLY synthesizable corners.
/// Pure — reads cached edge classification via
/// [`blend_graph::classify_vertex_kind`] and mutates nothing in `model`. The
/// returned survivors are unordered — the caller re-derives selection order by
/// filtering its own ordered edge list against this set.
///
/// `is_synth(kind, kept_degree)` is the op-specific "can this corner be
/// synthesized?" predicate — fillet passes [`is_synthesizable_corner`] (degree-3
/// apex + Smooth), chamfer passes its own broader convex-degree predicate (see
/// `chamfer::chamfer_is_synthesizable_corner`). This is the SHARED graceful-skip
/// helper wired by both blend ops (Finding 1b): the fixpoint skeleton is
/// op-agnostic, only the synthesizable verdict differs.
pub(crate) fn retain_synthesizable_corner_edges<F>(
    model: &BRepModel,
    universe: &HashSet<EdgeId>,
    exempt: &HashSet<VertexId>,
    is_synth: F,
) -> Vec<EdgeId>
where
    F: Fn(BlendVertexKind, usize) -> bool,
{
    let mut keep: HashSet<EdgeId> = universe.clone();
    loop {
        let incidence = incident_edges_by_vertex(model, &keep);
        let mut to_drop: HashSet<EdgeId> = HashSet::new();
        for (vid, inc) in &incidence {
            if inc.len() < 2 || exempt.contains(vid) {
                continue;
            }
            let kind = blend_graph::classify_vertex_kind(model, inc);
            if !is_synth(kind, inc.len()) {
                to_drop.extend(inc.iter().copied());
            }
        }
        if to_drop.is_empty() {
            break;
        }
        keep.retain(|e| !to_drop.contains(e));
        if keep.is_empty() {
            break;
        }
    }
    keep.into_iter().collect()
}

/// Locate the first vertex in `universe` whose corner the kernel cannot
/// synthesize, for a typed refusal when NOTHING is roundable. Returns the
/// vertex id and its classification. `is_synth` is the same op-specific
/// predicate threaded into [`retain_synthesizable_corner_edges`].
pub(crate) fn first_unsupported_corner<F>(
    model: &BRepModel,
    universe: &HashSet<EdgeId>,
    exempt: &HashSet<VertexId>,
    is_synth: F,
) -> Option<(VertexId, BlendVertexKind)>
where
    F: Fn(BlendVertexKind, usize) -> bool,
{
    let incidence = incident_edges_by_vertex(model, universe);
    // Deterministic: scan vertices in ascending id order.
    let mut vids: Vec<VertexId> = incidence.keys().copied().collect();
    vids.sort_unstable();
    for vid in vids {
        let inc = &incidence[&vid];
        if inc.len() < 2 || exempt.contains(&vid) {
            continue;
        }
        let kind = blend_graph::classify_vertex_kind(model, inc);
        if !is_synth(kind, inc.len()) {
            return Some((vid, kind));
        }
    }
    None
}

/// ALL-edges "round what it can" pre-filter (live-dogfood fix, 2026-07-12).
///
/// Reduce a fillet-ALL selection to the subset the pipeline can actually
/// synthesise, PRE-DETECTING — before the `validate_corner_compatibility`
/// pre-flight or any destructive surgery — the two unsupported-corner
/// classes that otherwise hard-500 the whole op:
///
///   1. **Multi-edge corners** whose same-kind patch synthesis is not
///      implemented — `ConcaveCorner { degree: 1 | 2 }`, `Mixed`, `Cliff`,
///      and non-apex convex degrees. This is the same verdict
///      [`is_synthesizable_corner`] + [`blend_graph::classify_vertex_kind`]
///      feed the in-body fixpoint and that
///      [`lifecycle::validate_corner_compatibility`] rejects on. A blind
///      bore whose rim meets a pocket floor surfaces here as the
///      `ConcaveCorner { degree: 1 }` the pre-flight refused live.
///   2. **Single-edge terminations** at a vertex that is not a clean
///      3-valent corner — surgery's [`find_third_face_at_vertex`] finds
///      zero ("No face perpendicular to blend … requires a 3-valent
///      corner") or ≥2 faces and errors. A pocket-opening corner where
///      one filleted edge runs out surfaces here. Detected read-only via
///      [`third_face_candidate_count`] over the same outer-shell walk the
///      surgery uses.
///
/// Runs on a scratch copy (so `model` is untouched) whose blend graph
/// gives both the filletable universe and the cached F2-α edge
/// classification `classify_vertex_kind` reads. Iterates to a combinatorial
/// fixpoint: dropping an edge can demote a neighbour corner (a degree-3
/// apex losing its third edge becomes an unsupported degree-2) or open a
/// new termination, so both rules re-run until stable.
///
/// Returns the retained edge id set and the deduplicated `(vertex, kind)`
/// list of corners that were skipped, for honest reporting by the caller.
/// On a blend-graph build failure the selection is returned unchanged (the
/// normal pipeline + `with_rollback` then own the outcome) rather than
/// guessing.
fn retain_all_mode_synthesizable_edges(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    partial: &[VertexId],
) -> (HashSet<EdgeId>, Vec<(VertexId, BlendVertexKind)>) {
    let all: HashSet<EdgeId> = edges.iter().copied().collect();

    // Scratch classification view — build the blend graph on a deep copy so
    // the caller's model is never mutated (mirrors
    // `validate_corner_compatibility`'s probe pattern).
    let scratch = crate::primitives::snapshot::ModelSnapshot::take(model);
    let mut probe = BRepModel::new();
    scratch.restore(&mut probe);
    let selection: Vec<(EdgeId, BlendRadius)> = edges
        .iter()
        .map(|&e| (e, BlendRadius::Constant(1.0)))
        .collect();
    let graph = match blend_graph::build(&mut probe, &selection) {
        Ok(g) => g,
        // Cannot classify — leave the selection intact and let the normal
        // (transactional) pipeline decide.
        Err(_) => return (all, Vec::new()),
    };

    let exempt: HashSet<VertexId> = partial.iter().copied().collect();
    let mut keep: HashSet<EdgeId> = graph.edges.keys().copied().collect();
    let mut skipped: Vec<(VertexId, BlendVertexKind)> = Vec::new();

    loop {
        let incidence = incident_edges_by_vertex(&probe, &keep);
        let mut to_drop: HashSet<EdgeId> = HashSet::new();
        for (&vid, inc) in &incidence {
            if exempt.contains(&vid) {
                continue;
            }
            let kind = blend_graph::classify_vertex_kind(&probe, inc);
            if inc.len() >= 2 {
                // Multi-edge corner: same verdict as the in-body fixpoint.
                if !is_synthesizable_corner(kind, inc.len()) {
                    to_drop.extend(inc.iter().copied());
                    skipped.push((vid, kind));
                }
            } else if let Some(&e) = inc.first() {
                // Single-edge termination. A closed edge (rim circle) has no
                // corner endpoint and is handled by the closed-rim path;
                // only OPEN terminations reach `find_third_face_at_vertex`.
                let open = probe
                    .edges
                    .get(e)
                    .map(|ed| ed.start_vertex != ed.end_vertex)
                    .unwrap_or(false);
                if open {
                    if let Ok((f1, f2)) = get_adjacent_faces(&probe, solid_id, e) {
                        // Surgery closes the cap iff exactly one other
                        // outer-shell face touches the vertex.
                        let cnt = third_face_candidate_count(&probe, solid_id, vid, &[f1, f2])
                            .unwrap_or(0);
                        if cnt != 1 {
                            to_drop.insert(e);
                            skipped.push((vid, kind));
                        }
                    }
                }
            }
        }
        if to_drop.is_empty() {
            break;
        }
        keep.retain(|e| !to_drop.contains(e));
        if keep.is_empty() {
            break;
        }
    }

    // Deduplicate skipped corners by vertex, preserving first-seen order.
    let mut seen: HashSet<VertexId> = HashSet::new();
    skipped.retain(|(v, _)| seen.insert(*v));

    // `keep` holds the surviving FILLETABLE edges only; non-filletable seams
    // / open-boundary edges the graph never accepted are intentionally
    // dropped from the selection here (the downstream pipeline would drop
    // them anyway, and removing them up front stops the corner-compatibility
    // pre-flight from pairing a seam with a survivor at a skipped corner).
    (keep, skipped)
}

fn create_fillet_chain(
    model: &mut BRepModel,
    solid_id: SolidId,
    edges: Vec<EdgeId>,
    options: &FilletOptions,
    blend_graph: &BlendGraph,
    edge_face_map: &HashMap<EdgeId, (FaceId, FaceId)>,
    // Per-edge chord -> radius conversions measured at the
    // `resolve_chord_radii` seam. A `Chord` profile is dispatched
    // through the ordinary constant-radius surgery with the radius
    // recorded here; the chord length itself never reaches surgery.
    chord_radii: &HashMap<EdgeId, f64>,
) -> OperationResult<(Vec<(EdgeId, FaceId)>, Vec<BlendEdgeSurgery>)> {
    let mut edge_faces: Vec<(EdgeId, FaceId)> = Vec::new();
    let mut surgeries = Vec::new();

    // AUDIT-H1: thread the caller's tolerance into every leaf helper.
    // Previously these helpers hardcoded `1e-9` / `1e-6` literals at
    // distance- and angle-comparison sites; with this plumbed through,
    // setting `FilletOptions::common.tolerance` actually influences
    // the kernel's near-degenerate gates and the surface-classifier's
    // straight/constant decisions.
    let tol = options.common.tolerance;

    // Look each edge's two adjacent faces up from the caller's pre-resolved
    // map, built against the ORIGINAL topology before any chain mutated a
    // shared face (see the call site in `fillet_edges`). Resolving here would
    // re-read the now-mutated model and fail with "edge not found in any face"
    // on a cross-chain edge an earlier chain trimmed out of its loop.
    for &edge_id in &edges {
        let (face1_id, face2_id) = edge_face_map.get(&edge_id).copied().ok_or_else(|| {
            OperationError::InternalError(format!(
                "create_fillet_chain: edge {} missing from the pre-resolved face map",
                edge_id
            ))
        })?;

        // Create fillet surface between the faces
        let (fillet_face, surgery) = match &options.fillet_type {
            // Beside a set-back corner the section goes in when the corner does.
            _ if options.section != Section::Circular && options.setback.is_none() => {
                create_sectioned_fillet(
                    model,
                    edge_id,
                    [face1_id, face2_id],
                    options,
                    chord_radii,
                    blend_graph,
                )?
            }
            FilletType::Constant(radius) => create_constant_radius_fillet(
                model,
                edge_id,
                face1_id,
                face2_id,
                *radius,
                blend_graph,
                tol,
                options.holds_freeform,
            )?,
            FilletType::Variable(r1, r2) => create_changing_fillet(
                model,
                edge_id,
                face1_id,
                face2_id,
                &Course {
                    at: &|t| r1 + (r2 - r1) * t,
                    bends: Vec::new(),
                    close: 1.0,
                },
                blend_graph,
                tol,
                options.holds_freeform,
            )?,
            FilletType::VariableStations(samples) => {
                // Their shape was checked by `validate_variable_stations`.
                create_changing_fillet(
                    model,
                    edge_id,
                    face1_id,
                    face2_id,
                    &course_through(samples, &|t| piecewise_linear_radius(samples, t)),
                    blend_graph,
                    tol,
                    options.holds_freeform,
                )?
            }
            FilletType::PerEdgeConstant(map) => {
                // F5-β.5: route each edge through the constant-radius
                // path with its own per-edge value. Coverage is
                // guaranteed by `validate_fillet_inputs` (every
                // selected edge has a map entry); the missing-key
                // path here surfaces as `InternalError` because by
                // this point validation has already passed and any
                // mismatch is a kernel-internal logic violation.
                let r = map.get(&edge_id).copied().ok_or_else(|| {
                    OperationError::InternalError(format!(
                        "PerEdgeConstant: edge {} has no radius entry after validation",
                        edge_id
                    ))
                })?;
                create_constant_radius_fillet(
                    model,
                    edge_id,
                    face1_id,
                    face2_id,
                    r,
                    blend_graph,
                    tol,
                    options.holds_freeform,
                )?
            }
            FilletType::PerEdgeProfile(map) => {
                // F5-β.5.6/.7: per-edge profile fan-out. Each edge
                // picks the surgery route that matches its profile
                // shape — Radius(Constant) → kpart constant path;
                // Radius(Linear) → legacy two-endpoint variable
                // path; Radius(Variable) → piecewise-linear function
                // path (same builder the VariableStations arm above
                // uses); Chord → the constant-radius path at the
                // radius `resolve_chord_radii` measured for that
                // edge before the graph was built. Coverage is
                // guaranteed by
                // `validate_fillet_inputs`; the missing-key fallback
                // surfaces as `InternalError` because at this point
                // validation has passed.
                let profile = map.get(&edge_id).ok_or_else(|| {
                    OperationError::InternalError(format!(
                        "PerEdgeProfile: edge {} has no profile entry after validation",
                        edge_id
                    ))
                })?;
                match profile {
                    EdgeFilletProfile::Radius(BlendRadius::Constant(r)) => {
                        create_constant_radius_fillet(
                            model,
                            edge_id,
                            face1_id,
                            face2_id,
                            *r,
                            blend_graph,
                            tol,
                            options.holds_freeform,
                        )?
                    }
                    EdgeFilletProfile::Radius(BlendRadius::Linear { start, end }) => {
                        create_changing_fillet(
                            model,
                            edge_id,
                            face1_id,
                            face2_id,
                            &Course {
                                at: &|t| start + (end - start) * t,
                                bends: Vec::new(),
                                close: 1.0,
                            },
                            blend_graph,
                            tol,
                            options.holds_freeform,
                        )?
                    }
                    EdgeFilletProfile::Radius(BlendRadius::Eased { start, end }) => {
                        create_changing_fillet(
                            model,
                            edge_id,
                            face1_id,
                            face2_id,
                            &Course {
                                at: &|t| eased(*start, *end, t),
                                bends: Vec::new(),
                                close: 1.0 / 64.0,
                            },
                            blend_graph,
                            tol,
                            options.holds_freeform,
                        )?
                    }
                    EdgeFilletProfile::Radius(BlendRadius::Variable(samples)) => {
                        create_changing_fillet(
                            model,
                            edge_id,
                            face1_id,
                            face2_id,
                            &course_through(samples, &|t| piecewise_linear_radius(samples, t)),
                            blend_graph,
                            tol,
                            options.holds_freeform,
                        )?
                    }
                    // The chord was turned into a radius once, at
                    // the `resolve_chord_radii` seam, before the
                    // blend graph existed; surgery is the ordinary
                    // constant-radius path. A missing entry after
                    // validation is a kernel-internal logic
                    // violation, not a caller error — same shape as
                    // the `PerEdgeConstant` arm above.
                    EdgeFilletProfile::Chord(_) => {
                        let r = chord_radii.get(&edge_id).copied().ok_or_else(|| {
                            OperationError::InternalError(format!(
                                "PerEdgeProfile: chord edge {} has no measured radius after the chord -> radius seam",
                                edge_id
                            ))
                        })?;
                        create_constant_radius_fillet(
                            model,
                            edge_id,
                            face1_id,
                            face2_id,
                            r,
                            blend_graph,
                            tol,
                            options.holds_freeform,
                        )?
                    }
                }
            }
            FilletType::Function(f) => create_changing_fillet(
                model,
                edge_id,
                face1_id,
                face2_id,
                &Course {
                    at: f.as_ref(),
                    bends: Vec::new(),
                    close: 1.0,
                },
                blend_graph,
                tol,
                options.holds_freeform,
            )?,
            // See the `EdgeFilletProfile::Chord` arm above: the
            // conversion happened once, at the seam.
            FilletType::Chord(_) => {
                let r = chord_radii.get(&edge_id).copied().ok_or_else(|| {
                    OperationError::InternalError(format!(
                        "Chord: edge {} has no measured radius after the chord -> radius seam",
                        edge_id
                    ))
                })?;
                create_constant_radius_fillet(
                    model,
                    edge_id,
                    face1_id,
                    face2_id,
                    r,
                    blend_graph,
                    tol,
                    options.holds_freeform,
                )?
            }
        };

        edge_faces.push((edge_id, fillet_face));
        if let Some(mut s) = surgery {
            // F5-α.2 — stamp corner-shared flags on the freshly built
            // surgery so `splice_blend_edge` skips the V0/V1-side
            // pred/succ rewires, third-face cap insertion, and vertex
            // removal at any endpoint that the BlendGraph classifies as
            // a 3-edge convex apex shared with two sibling fillets in
            // this same pass. `apply_apex_sphere_corner` takes over the
            // cap insertion (via the sphere face's loop) and the
            // corner-vertex removal once the per-edge splices have all
            // run.
            //
            // CF-β.4.4 — also retain V when the current call only
            // selects 1 or 2 of V's incident edges *and* V is already
            // recorded in `blended_vertices` with the opposite kind
            // (chamfer). Without this, the partial-mixed first call
            // (e.g. `fillet(B)` then `chamfer(A,C)` at the same
            // corner) would remove V during the splice and the
            // chamfer-second call's synthesizer would find no
            // anchor. The flag preserves V across the splice pass;
            // the later opposite-kind call's dispatch hook routes to
            // `synthesize_mixed_kind_corner_cap` which closes the
            // heterogeneous loop and removes V then.
            let v0_prior_chamfer = model
                .solids
                .get(solid_id)
                .and_then(|sol| sol.vertex_blend_set(s.original_v0))
                .map(|set| set.contains(BlendKind::Chamfer))
                .unwrap_or(false);
            let v1_prior_chamfer = model
                .solids
                .get(solid_id)
                .and_then(|sol| sol.vertex_blend_set(s.original_v1))
                .map(|set| set.contains(BlendKind::Chamfer))
                .unwrap_or(false);
            // CF-β.5.2-A — opt-in partial-mixed: caller explicitly
            // listed this corner vertex, declaring intent to leave
            // the corner open for a follow-up opposite-kind call.
            // OR'd alongside the BlendGraph 3-corner classifier and
            // the prior-chamfer auto-detect so the stamp fires
            // whether the partial-mixed corner is opt-in (first
            // call of two) or auto-detected on the closing call.
            let v0_partial_opt_in = options.partial_corner_vertices.contains(&s.original_v0);
            let v1_partial_opt_in = options.partial_corner_vertices.contains(&s.original_v1);
            s.original_v0_corner_shared = is_three_edge_apex_corner(blend_graph, s.original_v0)
                || v0_prior_chamfer
                || v0_partial_opt_in;
            s.original_v1_corner_shared = is_three_edge_apex_corner(blend_graph, s.original_v1)
                || v1_prior_chamfer
                || v1_partial_opt_in;
            surgeries.push(s);
        }
    }

    // F5-α: corner-sphere emission has moved out of the per-chain
    // pipeline into `fillet_edges`. The BlendGraph is global to the
    // selection, and a single corner's three incident edges may
    // straddle multiple chains — the dispatcher must see all chain
    // results before walking corners.

    Ok((edge_faces, surgeries))
}

/// Create a constant radius fillet
fn create_constant_radius_fillet(
    model: &mut BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    radius: f64,
    blend_graph: &BlendGraph,
    tol: Tolerance,
    freeform: bool,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    // Get edge and face data
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?
        .clone();

    // A closed edge has no ends to cap: its round goes all the way about the axis
    // of its two faces.
    if edge.is_loop() {
        let faces = [face1_id, face2_id];
        if let Some(face) = coaxial_rim::round_whole(model, edge_id, faces, radius, tol)? {
            return Ok((face, None));
        }
        return coaxial_rim::blend(model, edge_id, faces, Size::Round(radius), tol)
            .map(|face| (face, None));
    }
    // One that runs on into another round and goes round an axis is part of such a
    // rim.
    let joined = |v: VertexId| blend_graph.joints.contains(&v);
    let faces = [face1_id, face2_id];
    let part = coaxial_rim::round_part(model, edge_id, faces, radius, &joined, tol)?;
    let part = match part {
        None => coaxial_rim::blend_part(model, edge_id, faces, Size::Round(radius), &joined, tol)?,
        made => made,
    };
    if let Some((face, surgery)) = part {
        return Ok((face, Some(surgery)));
    }

    // F3-δ.5: route every constant-radius chain through the spine
    // solver. With F3-δ.2's `enable_marching: true` default and
    // F3-δ.1's planar-RuledSurface promotion, every surface-pair
    // tuple is claimed by either an analytic arm or the marched
    // arm — `solve_spine_for_chain` returning `Ok(None)` for a
    // single-edge chain is now an internal-consistency failure
    // (the only other `Ok(None)` path is the multi-edge sentinel
    // which we provably don't trigger here). The legacy bisector
    // (`compute_rolling_ball_positions` + `adaptive_rolling_ball_sampling`)
    // is deleted in this slice.
    let spine_options = super::spine_solver::SpineOptions::default();
    let mut spine_rail =
        super::spine_solver::solve_spine_for_chain(model, &[edge_id], blend_graph, &spine_options)?
            .ok_or_else(|| {
                OperationError::InternalError(format!(
                    "spine solver returned no rail for single-edge chain (edge {})",
                    edge_id
                ))
            })?;
    let sides = [face1_id, face2_id];
    let ended = run_to_end_faces(
        model,
        edge_id,
        sides,
        blend_graph,
        &mut spine_rail,
        freeform,
    )?;
    let (caps, free) = ended.map_or((None, Vec::new()), |(caps, free)| (Some(caps), free));
    let rolling_ball_data = rolling_ball_data_from_spine_rail(&spine_rail);

    // F4-α: route through the typed BlendSurfaceCarrier derived from
    // `spine_rail.solver_kind` + per-station radius constancy.
    //
    // * F4-α.1 landed the dispatch enum + table.
    // * F4-α.2 (this slice) routes the analytic carriers through
    //   `*::from_analytic_kpart` constructors that consume the
    //   spine_solver's analytic-exact curves directly — no 20-sample
    //   frame derivation, no 3-point circumscribed-circle estimate.
    //   The dispatcher reads the major radius for the toroidal
    //   arms from the spine's analytic [`Arc`] descriptor, with a
    //   cross-check against the supporting Cylinder/Sphere axis so
    //   FP drift in the spine fit cannot promote a wrong-radius
    //   torus into a watertight model.
    let carrier = super::blend_surface_carrier::BlendSurfaceCarrier::from_spine_rail(
        &spine_rail,
        &spine_options.tolerance,
    );
    let fillet_surface = create_blend_surface_for_carrier(
        carrier,
        &spine_rail,
        &rolling_ball_data,
        model,
        face1_id,
        face2_id,
    )?;
    // What a spline fits only at its stations ends in its own borders; the
    // others in the ball's trails and its arcs.
    let own = fillet_surface
        .as_any()
        .downcast_ref::<VariableRadiusFillet>()
        .map(|f| {
            let [start, end] = f.end_sections()?;
            let feet = [f.contact1.clone_box(), f.contact2.clone_box()];
            let caps: Caps = (Box::new(start), Box::new(end));
            Ok::<_, crate::math::MathError>((feet, caps))
        })
        .transpose()?;
    let surface_id = model.surfaces.add(fillet_surface);
    let (feet, caps) = match own {
        Some((feet, own)) => (feet, Some(caps.unwrap_or(own))),
        None => (
            [
                trail(&rolling_ball_data.contacts1)?,
                trail(&rolling_ball_data.contacts2)?,
            ],
            caps,
        ),
    };
    let ends = [spine_rail.samples.first(), spine_rail.samples.last()];
    let [Some(first), Some(last)] = ends else {
        return Err(OperationError::InvalidGeometry(
            "Rolling-ball centers empty".to_string(),
        ));
    };
    // On a curved edge the ball's own arc is not square to the line between the
    // edge's ends.
    let curved = !spine_rail.spine.is_linear(tol);
    let caps = match caps {
        None if curved && [edge.start_vertex, edge.end_vertex].into_iter().any(joined) => {
            let arc = |s: &super::spine_solver::SpineRailSample, a: Point3, b: Point3| {
                coaxial_rim::ball_arc(s.center, s.radius, a, b)
            };
            Some((
                Box::new(arc(first, first.contact_b, first.contact_a)?) as Box<dyn Curve>,
                Box::new(arc(last, last.contact_a, last.contact_b)?) as Box<dyn Curve>,
            ))
        }
        caps => caps,
    };
    let (face, surgery) = create_trimmed_fillet_face(
        model,
        surface_id,
        edge_id,
        face1_id,
        face2_id,
        feet,
        [first, last].map(|s| (s.center, s.radius)),
        caps,
    )?;
    if let Some(surgery) = &surgery {
        put_caps(model, face, surgery, free)?;
    }
    Ok((face, surgery))
}

/// The round of `edge_id` with its radius after `course`.
fn create_changing_fillet(
    model: &mut BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    course: &Course<'_>,
    blend_graph: &BlendGraph,
    tol: Tolerance,
    freeform: bool,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    if let Some(radius) = course.constant(tol) {
        return create_constant_radius_fillet(
            model,
            edge_id,
            face1_id,
            face2_id,
            radius,
            blend_graph,
            tol,
            freeform,
        );
    }
    if model.edges.get(edge_id).is_some_and(Edge::is_loop) {
        let [from, to] = [0.0, 1.0].map(|t| (course.at)(t));
        if (from - to).abs() > tol.distance() {
            return Err(OperationError::InvalidInput {
                parameter: "radius".to_string(),
                expected: format!("one radius where edge {edge_id} closes on itself"),
                received: format!("{from} and {to}: a closed edge has no ends to go between"),
            });
        }
        return Err(OperationError::NotImplemented(format!(
            "a radius that changes along a closed edge (edge {edge_id}) is not made yet: use one \
             radius"
        )));
    }
    let made = varying_round::round(
        model,
        edge_id,
        [face1_id, face2_id],
        course,
        blend_graph,
        tol,
    )?;
    let surface_id = model.surfaces.add(made.surface);
    create_trimmed_fillet_face(
        model,
        surface_id,
        edge_id,
        face1_id,
        face2_id,
        made.feet,
        made.ends,
        Some(made.caps),
    )
}

/// The blend of `edge_id` with the section of `options`.
fn create_sectioned_fillet(
    model: &mut BRepModel,
    edge_id: EdgeId,
    sides: [FaceId; 2],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    blend_graph: &BlendGraph,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    let (section, tol) = (options.section, options.common.tolerance);
    let radius = constant_radius(&options.fillet_type, edge_id, chord_radii)
        .ok_or_else(|| section_round::changing(section))?;
    let asked = options.reach.unwrap_or(radius);
    if model.edges.get(edge_id).is_some_and(Edge::is_loop) {
        let size = Size::Shaped {
            radius,
            section,
            asked,
        };
        return coaxial_rim::blend(model, edge_id, sides, size, tol).map(|face| (face, None));
    }
    let made = section_round::round(
        model,
        edge_id,
        sides,
        section,
        [radius, asked],
        blend_graph,
        tol,
    )?;
    let surface_id = model.surfaces.add(made.surface);
    create_trimmed_fillet_face(
        model,
        surface_id,
        edge_id,
        sides[0],
        sides[1],
        made.feet,
        made.ends,
        Some(made.caps),
    )
}

/// The radius along an edge given at stations, straight between them.
fn course_through<'a>(samples: &[(f64, f64)], at: &'a dyn Fn(f64) -> f64) -> Course<'a> {
    Course {
        at,
        bends: samples.iter().map(|s| s.0).collect(),
        close: 1.0,
    }
}

/// The representative fillet radius for a single edge under `options`, used by
/// the ALL-edges closed-rim pre-filter. Conservative (the largest radius
/// the edge could see) so a rim is skipped whenever ANY station would collapse
/// the wall; the common `Constant` case is exact.
fn edge_representative_radius(
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
    edge_id: EdgeId,
) -> f64 {
    match &options.fillet_type {
        FilletType::Constant(r) => *r,
        FilletType::Variable(r1, r2) => r1.max(*r2),
        FilletType::VariableStations(s) => s.iter().map(|&(_, r)| r).fold(0.0_f64, f64::max),
        FilletType::PerEdgeConstant(m) => m.get(&edge_id).copied().unwrap_or(options.radius),
        // A `Chord` entry's bound is the radius the seam measured for
        // THIS edge, not the chord length and not the `max_radius_bound`
        // 0.0 skip — a rim's wall-height budget is spent in radius
        // units.
        FilletType::PerEdgeProfile(m) => match m.get(&edge_id) {
            Some(EdgeFilletProfile::Radius(b)) => b.max_value(),
            Some(EdgeFilletProfile::Chord(_)) => resolved_chord_radius(chord_radii, edge_id),
            None => options.radius,
        },
        FilletType::Chord(_) => resolved_chord_radius(chord_radii, edge_id),
        // The largest radius the schedule actually asks for, sampled
        // at the surgery's own density — `options.radius` is a
        // convenience field the function path never reads, so using it
        // here reported a bound unrelated to the request.
        FilletType::Function(f) => max_finite_function_radius(f.as_ref()),
    }
}

/// The two flat faces beside an edge, and how far in a round of `radius` starts
/// on each.
fn flat_reach(model: &BRepModel, edge_id: EdgeId, radius: f64) -> Option<(FaceId, FaceId, f64)> {
    use crate::primitives::surface::Plane;
    let (f1, f2) = get_adjacent_faces_safe(model, edge_id).ok()?;
    let flat = |f: FaceId| -> Option<Vector3> {
        let face = model.faces.get(f)?;
        let plane = model.surfaces.get(face.surface_id)?;
        let plane = plane.as_any().downcast_ref::<Plane>()?;
        Some(plane.normal * face.orientation.sign())
    };
    let turn = flat(f1)?.dot(&flat(f2)?).clamp(-1.0, 1.0).acos();
    Some((f1, f2, radius * (0.5 * turn).tan()))
}

/// The voids and tunnels a round of `edge_id`, one of `edges`, takes with it, or why what is
/// hidden there is in its way.
fn voids_under(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
    edges: &[EdgeId],
    options: &FilletOptions,
    chord_radii: &HashMap<EdgeId, f64>,
) -> Result<Hidden, String> {
    let radius = edge_representative_radius(options, chord_radii, edge_id);
    let Some((f1, f2, reach)) = flat_reach(model, edge_id, radius) else {
        return Ok(Hidden::default());
    };
    let wedge = Wedge {
        edge: edge_id,
        sides: [(f1, reach), (f2, reach)],
        // Any other section lies between the chord of its contacts and the edge.
        radius: (options.section == Section::Circular).then_some(radius),
    };
    let ends_at = |v: VertexId| edges.iter().filter(|&&e| touches(model, e, &[v])).count() == 1;
    let voids = hidden_under(model, solid_id, &wedge, &ends_at)?;
    if !voids.is_empty() && options.section != Section::Circular {
        return Err(format!(
            "a fillet with a {} section on edge {edge_id} would cut into a hole inside the solid",
            options.section.name()
        ));
    }
    if !voids.is_empty() && constant_radius(&options.fillet_type, edge_id, chord_radii).is_none() {
        return Err(format!(
            "a fillet of changing radius on edge {edge_id} would cut into a hole inside the solid"
        ));
    }
    Ok(voids)
}

/// A flat face beside the straight edge `edge_id` with another of its boundaries
/// under the strip the fillet takes of it. At a corner of convex and concave
/// edges the strip stops where the corner's plan says.
fn hole_in_the_way(
    model: &BRepModel,
    edge_id: EdgeId,
    radius: f64,
    mixed: &Corners,
) -> Option<FaceId> {
    let edge = model.edges.get(edge_id)?;
    let curve = model.curves.get(edge.curve_id)?;
    if edge.is_loop() || !curve.is_linear(model.tolerance) {
        return None;
    }
    let (f1, f2, reach) = flat_reach(model, edge_id, radius)?;
    let a = edge.evaluate(0.0, &model.curves).ok()?;
    let b = edge.evaluate(1.0, &model.curves).ok()?;
    let along = (b - a).normalize().ok()?;
    let taken = |v: VertexId, f: FaceId| mixed.taken(v, edge_id, f).unwrap_or(0.0);
    [f1, f2].into_iter().find(|&f| {
        let Some(across) = into_face(model, f, edge_id, along) else {
            return false;
        };
        let from = a + along * taken(edge.start_vertex, f);
        let to = b - along * taken(edge.end_vertex, f);
        let strip = [from, to, to + across * reach, from + across * reach];
        (to - from).dot(&along) > 0.0 && hole_under(model, f, &[edge_id], &strip)
    })
}

/// Whether a closed rim runs round `axis`, seen from its own vertex in the
/// direction `out`. A boolean leaves the rims of a hole running either way.
pub(super) fn runs_round(
    model: &BRepModel,
    rim: EdgeId,
    axis: Vector3,
    out: Vector3,
) -> OperationResult<bool> {
    let edge = model
        .edges
        .get(rim)
        .ok_or_else(|| OperationError::InvalidGeometry("Rim edge not found".to_string()))?;
    let tangent = edge
        .tangent_at(0.0, &model.curves)
        .map_err(|e| OperationError::NumericalError(format!("rim tangent: {e}")))?;
    Ok(tangent.dot(&axis.cross(&out)) > 0.0)
}

/// Describes one filleted edge-blend surface adjacent to a vertex.
///
/// A constant-radius edge fillet between two faces is realized in the
/// kernel as a cylindrical face whose axis is the rolling-ball spine
/// (an offset of the original edge curve). For vertex-blend purposes
/// we only need the axis line and radius: the sphere center lies on
/// the axis line of every incident edge-blend, and the sphere radius
/// must equal the edge-blend radius (a constant-radius vertex blend
/// across N edge fillets is well-posed only when all radii agree).
///
/// Variable-radius (toroidal) and offset-NURBS edge fillets are not
/// classified by slice 1 — those surface kinds report `None` from
/// `classify_blend_for_edge` so the caller raises NotImplemented.
#[derive(Debug, Clone)]
struct EdgeBlendDescriptor {
    /// The cylindrical fillet face adjacent to the vertex. Consumed by
    /// slice 2 (Task #82) to re-trim the fillet face against the sphere.
    #[allow(dead_code)]
    face_id: FaceId,
    /// Unit axis direction of the fillet cylinder.
    axis: Vector3,
    /// A point on the fillet-cylinder axis (the cylinder's `origin`).
    axis_origin: Point3,
    /// Radius of the fillet cylinder.
    radius: f64,
}

/// One incident edge at the vertex, optionally classified as a blend.
///
/// `adjacent_faces` is the pair of original B-Rep faces meeting at this
/// edge. After `fillet_edges` has run, exactly one of these face pairs
/// per filleted incident is replaced by a cylindrical fillet face whose
/// descriptor is captured in `blend`. Non-filleted incident edges
/// (which the caller has not asked to be rounded) carry
/// `blend == None`; they bound the spherical patch only via the
/// sphere/face intersection on the original face, not through a fillet
/// surface.
#[derive(Debug, Clone)]
struct IncidentEdgeClassification {
    edge_id: EdgeId,
    /// The original face pair across this edge. Consumed by slice 2 to
    /// stitch the sphere patch into the adjacent shell faces.
    #[allow(dead_code)]
    adjacent_faces: (FaceId, FaceId),
    /// `Some` if at least one of the adjacent faces is a cylindrical
    /// edge-fillet that we recognize as a blend; otherwise `None`.
    blend: Option<EdgeBlendDescriptor>,
}

/// Classify the surface pair `(face1, face2)` adjacent to one edge.
///
/// Returns `Some(EdgeBlendDescriptor)` when exactly one of the two
/// faces is a recognised cylindrical edge-blend — that face is the
/// fillet just produced by `fillet_edges`, and its axis carries the
/// information needed to place the corner sphere. Two surface kinds
/// qualify:
///
///   * Raw [`Cylinder`] — produced by the pre-F4-α path and by
///     a handful of specialised closed-edge specialisations
///     (`coaxial_rim`).
///   * [`CylindricalFillet`] — the F4-α analytic dispatch output
///     for plane/plane and straight edges between walls straight along them. Even
///     though it reports `SurfaceType::Cylinder`, it is a distinct
///     wrapper type carrying spine + per-station frame fields; the
///     vertex-blend classifier reads the cylinder axis/origin/radius
///     out of those fields.
///
/// Returns `None` when neither face is a recognised blend (the
/// incident edge was not filleted) and when both faces are cylindrical
/// blends (ambiguous — a fillet-of-fillet scenario, deferred to Task
/// #102).
fn classify_blend_for_edge(
    model: &BRepModel,
    face1: FaceId,
    face2: FaceId,
) -> Option<EdgeBlendDescriptor> {
    let f1 = model.faces.get(face1)?;
    let f2 = model.faces.get(face2)?;
    let s1 = model.surfaces.get(f1.surface_id)?;
    let s2 = model.surfaces.get(f2.surface_id)?;

    // Extract (axis, axis_origin, radius) from either a raw Cylinder
    // or a CylindricalFillet. Returns None when the surface is neither.
    let extract = |surf: &dyn Surface| -> Option<(Vector3, Point3, f64)> {
        if let Some(c) = surf.as_any().downcast_ref::<Cylinder>() {
            return Some((c.axis, c.origin, c.radius));
        }
        if let Some(f) = surf.as_any().downcast_ref::<CylindricalFillet>() {
            // For the analytic plane/plane and parallel-wall kparts
            // the axis is constant along the spine, so axis_field[0]
            // gives the cylinder direction. A point on the axis is
            // any spine sample; the start of the spine curve is the
            // simplest exact choice. Both bits are debug-asserted as
            // unit-norm / on-spine in `from_analytic_kpart`.
            let axis = *f.axis_field.first()?;
            let axis_origin = f.spine.evaluate(0.0).ok()?.position;
            return Some((axis, axis_origin, f.radius));
        }
        None
    };

    let blend1 = extract(s1);
    let blend2 = extract(s2);
    match (blend1, blend2) {
        (Some((axis, axis_origin, radius)), None) => Some(EdgeBlendDescriptor {
            face_id: face1,
            axis,
            axis_origin,
            radius,
        }),
        (None, Some((axis, axis_origin, radius))) => Some(EdgeBlendDescriptor {
            face_id: face2,
            axis,
            axis_origin,
            radius,
        }),
        // Two cylindrical blends or two non-cylindrical surfaces both
        // opt out of F5-α classification; F5-β / Task #102 will
        // broaden this to cover fillet-of-fillet.
        _ => None,
    }
}

/// Walk `fillet_face_id`'s outer loop and return the `EdgeId` of the
/// cap arc whose underlying [`Arc`] is centred on `sphere_center`
/// within `1e-6` (plane units).
///
/// A cylindrical edge fillet's outer loop has four edges: two `trim`
/// edges on the adjacent original faces (the rolling-ball contact
/// rails) plus two `cap` edges (the rolling-ball cross-section arcs
/// at each end of the edge). Both caps are [`Arc`] primitives;
/// their centres sit at the two rolling-ball centres along the edge.
/// For the equal-radius F5-α corner case, the V-side cap's centre
/// coincides exactly with the sphere centre C (geometric uniqueness
/// of the rolling ball tangent to both adjacent original faces at
/// radius r), so a centre-coincidence test identifies the right cap.
///
/// Returns `None` if the face is missing, its outer loop is missing,
/// no edge of the loop carries an `Arc`, or no Arc centre is within
/// tolerance of `sphere_center`.
pub(crate) fn find_cap_arc_edge_at_vertex(
    model: &BRepModel,
    fillet_face_id: FaceId,
    sphere_center: Point3,
) -> Option<EdgeId> {
    const CENTER_TOL_SQ: f64 = 1.0e-12; // (1e-6)^2 in squared distance
    let face = model.faces.get(fillet_face_id)?;
    let outer_loop = model.loops.get(face.outer_loop)?;
    for &edge_id in &outer_loop.edges {
        let edge = model.edges.get(edge_id)?;
        let curve = model.curves.get(edge.curve_id)?;
        if let Some(arc) = curve.as_any().downcast_ref::<Arc>() {
            let d = arc.center - sphere_center;
            if d.x * d.x + d.y * d.y + d.z * d.z <= CENTER_TOL_SQ {
                return Some(edge_id);
            }
        }
    }
    None
}

/// F5-β cap-arc lookup keyed by the cylinder's axis line.
///
/// Mixed-radii corners break the F5-α
/// [`find_cap_arc_edge_at_vertex`] invariant that every cap arc on
/// every incident fillet face shares the same centre point (the apex
/// sphere centre). For a 3-edge corner with `r_0 ≠ r_1 ≠ r_2` the
/// three V-side cap centres `C_i` are pairwise distinct: each lies
/// on its own cylinder axis at the foot of the perpendicular from
/// the apex point `A`. The legacy centre-coincidence test rejects
/// every cap.
///
/// This helper matches a cap arc by the *cylinder axis line* it
/// belongs to instead:
///
/// 1. `arc.normal` must be parallel (or anti-parallel) to
///    `cylinder_axis`. Tolerance: `|arc.normal × cylinder_axis| <
///    1.0e-9` (both are unit vectors).
/// 2. `arc.center` must lie on the cylinder axis line through
///    `cylinder_origin` with direction `cylinder_axis`. Tolerance:
///    point-to-line distance `≤ 1.0e-7`.
///
/// A cylindrical fillet face has two cap arcs (V-side and far-side
/// caps). Both pass conditions 1 and 2, so the helper picks the cap
/// whose centre is closer to `corner_apex` — the V-side cap is by
/// construction the one nearest the corner.
///
/// Returns `None` when the face is missing, its outer loop is
/// missing, or no qualifying arc is found.
fn find_cap_arc_edge_by_cylinder_axis(
    model: &BRepModel,
    fillet_face_id: FaceId,
    cylinder_origin: Point3,
    cylinder_axis: Vector3,
    corner_apex: Point3,
) -> Option<EdgeId> {
    const NORMAL_PARALLEL_TOL_SQ: f64 = 1.0e-18; // (1e-9)^2
    const AXIS_DISTANCE_TOL_SQ: f64 = 1.0e-14; // (1e-7)^2

    let face = model.faces.get(fillet_face_id)?;
    let outer_loop = model.loops.get(face.outer_loop)?;

    let mut best: Option<(EdgeId, f64)> = None;
    for &edge_id in &outer_loop.edges {
        let edge = model.edges.get(edge_id)?;
        let curve = model.curves.get(edge.curve_id)?;
        let arc = match curve.as_any().downcast_ref::<Arc>() {
            Some(a) => a,
            None => continue,
        };

        // Parallel-normal check: |arc.normal × cylinder_axis|² below tol.
        let cross = arc.normal.cross(&cylinder_axis);
        let cross_sq = cross.x * cross.x + cross.y * cross.y + cross.z * cross.z;
        if cross_sq > NORMAL_PARALLEL_TOL_SQ {
            continue;
        }

        // Axis-line distance check: dist² = |v|² − (v·u)² (u is unit).
        let v = arc.center - cylinder_origin;
        let dot = v.x * cylinder_axis.x + v.y * cylinder_axis.y + v.z * cylinder_axis.z;
        let v_sq = v.x * v.x + v.y * v.y + v.z * v.z;
        let dist_sq = (v_sq - dot * dot).max(0.0);
        if dist_sq > AXIS_DISTANCE_TOL_SQ {
            continue;
        }

        // Prefer the cap nearest the corner apex (the V-side cap).
        let d = arc.center - corner_apex;
        let d_apex_sq = d.x * d.x + d.y * d.y + d.z * d.z;
        match best {
            None => best = Some((edge_id, d_apex_sq)),
            Some((_, prev)) if d_apex_sq < prev => best = Some((edge_id, d_apex_sq)),
            _ => {}
        }
    }
    best.map(|(eid, _)| eid)
}

/// Reason a pair of V-side cap circles failed to intersect.
///
/// Returned by [`intersect_two_caps`]; the caller maps each variant
/// onto a typed `BlendFailure` with full vertex / kind context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntersectCapsError {
    /// `u_i × u_j ≈ 0`: cylinder axes parallel — the two cap planes
    /// are parallel (or identical) so no transverse intersection.
    AxesParallel,
    /// Quadratic discriminant negative — the two circles lie in
    /// transverse planes but do not meet (gap exceeds `r_i + r_j` or
    /// circles are too far apart laterally).
    NoIntersection,
    /// Linear-system solve for the plane-plane line anchor was
    /// singular (should not happen if `AxesParallel` is rejected
    /// first; defensive).
    LinearSystemSingular,
}

/// Intersect two V-side cap circles `cap_i` and `cap_j` of a mixed-
/// radii 3-edge corner.
///
/// `cap_i` lies in the plane through `c_i` perpendicular to `u_i`,
/// with radius `r_i`; same for `cap_j`. The two planes are distinct
/// when `u_i ∦ u_j` (the rectilinear-corner precondition), so their
/// intersection is a line `L_ij`. Each cap is a circle on its own
/// plane; the corner-patch vertex `P_{ij}` is one of the at-most-
/// two points where the two cap circles cross.
///
/// # Algorithm
///
/// 1. Set `d_ij = (u_i × u_j).normalize()`. This is the direction of
///    `L_ij`.
/// 2. Anchor `P_0` on `L_ij` by solving the 3×3 system
///    ```text
///    u_i  · P_0 = u_i  · c_i
///    u_j  · P_0 = u_j  · c_j
///    d_ij · P_0 = d_ij · ((c_i + c_j) / 2)
///    ```
///    The third row picks the unique anchor on `L_ij` closest in
///    `d_ij` parameter to the midpoint of `c_i, c_j` — purely a
///    parameterisation choice, the resulting `x(s) = P_0 + s · d_ij`
///    covers `L_ij` for all `s ∈ ℝ`. The matrix has rows
///    `[u_i; u_j; d_ij]`; it is invertible iff `{u_i, u_j, u_i × u_j}`
///    spans ℝ³, i.e. iff `u_i ∦ u_j`.
/// 3. Substitute into `|x − c_i|² = r_i²`. Since `d_ij ⊥ u_i` by
///    construction, the quadratic is
///    ```text
///    s² + 2 s ((P_0 − c_i) · d_ij) + (|P_0 − c_i|² − r_i²) = 0
///    ```
/// 4. `Δ = ((P_0 − c_i) · d_ij)² − (|P_0 − c_i|² − r_i²)`. If
///    `Δ < 0` the cap circles do not intersect — return
///    [`IntersectCapsError::NoIntersection`].
/// 5. Numerical sanity: each candidate must also lie on the second
///    circle (`|x − c_j|² ≈ r_j²` within `1.0e-9`). Mathematically
///    automatic; the check catches gross floating-point drift.
/// 6. Pick the root maximising `(x − vertex) · vertex_outward` — the
///    V-side of the corner. No positivity gate: for typical
///    perpendicular-cube corners both candidates sit *inside* the
///    cube (negative score), and the relevant criterion is "which is
///    closer to V" — i.e. the *larger* (least-negative) score wins.
///    A no-intersection geometry has already been caught by the
///    discriminant gate at step 4.
#[allow(clippy::too_many_arguments)]
fn intersect_two_caps(
    c_i: Point3,
    u_i: Vector3,
    r_i: f64,
    c_j: Point3,
    u_j: Vector3,
    r_j: f64,
    vertex: Point3,
    vertex_outward: Vector3,
) -> Result<Point3, IntersectCapsError> {
    const AXES_PARALLEL_TOL_SQ: f64 = 1.0e-18; // (1e-9)^2
    const CIRCLE_SANITY_TOL: f64 = 1.0e-9;

    // Step 1 — direction of the plane-plane intersection line.
    let d_raw = u_i.cross(&u_j);
    let d_norm_sq = d_raw.x * d_raw.x + d_raw.y * d_raw.y + d_raw.z * d_raw.z;
    if d_norm_sq <= AXES_PARALLEL_TOL_SQ {
        return Err(IntersectCapsError::AxesParallel);
    }
    let d_norm = d_norm_sq.sqrt();
    let d_ij = Vector3::new(d_raw.x / d_norm, d_raw.y / d_norm, d_raw.z / d_norm);

    // Step 2 — anchor P_0 on L_ij via 3×3 solve.
    let mat = Matrix3::from_rows(&u_i, &u_j, &d_ij);
    let m = Vector3::new(
        (c_i.x + c_j.x) * 0.5,
        (c_i.y + c_j.y) * 0.5,
        (c_i.z + c_j.z) * 0.5,
    );
    let rhs = Vector3::new(
        u_i.x * c_i.x + u_i.y * c_i.y + u_i.z * c_i.z,
        u_j.x * c_j.x + u_j.y * c_j.y + u_j.z * c_j.z,
        d_ij.x * m.x + d_ij.y * m.y + d_ij.z * m.z,
    );
    let inv = mat
        .inverse()
        .map_err(|_| IntersectCapsError::LinearSystemSingular)?;
    let p0_vec = inv.transform_vector(&rhs);
    let p0 = Point3::new(p0_vec.x, p0_vec.y, p0_vec.z);

    // Step 3 — quadratic coefficients (a = 1 since d_ij is unit).
    let w = p0 - c_i;
    let b_half = w.x * d_ij.x + w.y * d_ij.y + w.z * d_ij.z;
    let w_sq = w.x * w.x + w.y * w.y + w.z * w.z;
    let c_coeff = w_sq - r_i * r_i;

    // Step 4 — discriminant.
    let disc = b_half * b_half - c_coeff;
    if disc < 0.0 {
        return Err(IntersectCapsError::NoIntersection);
    }
    let sqrt_disc = disc.sqrt();
    let s_plus = -b_half + sqrt_disc;
    let s_minus = -b_half - sqrt_disc;

    let make_candidate =
        |s: f64| -> Point3 { Point3::new(p0.x + s * d_ij.x, p0.y + s * d_ij.y, p0.z + s * d_ij.z) };
    let on_second_circle = |x: Point3| -> bool {
        let dx = x.x - c_j.x;
        let dy = x.y - c_j.y;
        let dz = x.z - c_j.z;
        ((dx * dx + dy * dy + dz * dz).sqrt() - r_j).abs() <= CIRCLE_SANITY_TOL
    };
    let v_side_score = |x: Point3| -> f64 {
        (x.x - vertex.x) * vertex_outward.x
            + (x.y - vertex.y) * vertex_outward.y
            + (x.z - vertex.z) * vertex_outward.z
    };

    let cand_plus = make_candidate(s_plus);
    let cand_minus = make_candidate(s_minus);

    // Step 5 — numerical sanity on the second circle.
    let plus_ok = on_second_circle(cand_plus);
    let minus_ok = on_second_circle(cand_minus);
    if !plus_ok && !minus_ok {
        return Err(IntersectCapsError::NoIntersection);
    }

    // Step 6 — pick V-side candidate maximising the outward score.
    let plus_score = v_side_score(cand_plus);
    let minus_score = v_side_score(cand_minus);

    let best_point = if plus_ok && (!minus_ok || plus_score >= minus_score) {
        cand_plus
    } else {
        cand_minus
    };
    Ok(best_point)
}

/// Verify that the three cap-arc edges `cap_arc_edges` form a closed
/// triangular cycle in the BRep, and recover both the corner-vertex
/// sequence (A, B, C) and the per-edge "follow start→end?" flag for
/// the new sphere-face loop.
///
/// The cycle is found by:
///   1. Anchor `A = edges[0].start_vertex`, `B = edges[0].end_vertex`.
///   2. Find which of `edges[1]`, `edges[2]` is incident to `B`; the
///      matching edge's other endpoint is `C`, and its forward flag
///      is `true` iff its `start_vertex == B`.
///   3. The remaining edge must connect `C → A`; its forward flag is
///      `true` iff its `start_vertex == C`.
///
/// `forwards[i]` is the flag for `cap_arc_edges[i]` in the input
/// order — the caller adds edges to the new sphere-face loop in that
/// same order.
pub(crate) fn verify_cap_arcs_form_closed_triangle(
    model: &BRepModel,
    cap_arc_edges: &[EdgeId; 3],
) -> Result<([VertexId; 3], [bool; 3]), BlendFailure> {
    let mut endpoints = [(0u32, 0u32); 3];
    for (i, &edge_id) in cap_arc_edges.iter().enumerate() {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| BlendFailure::TopologyViolation {
                detail: format!(
                    "cap-arc edge {:?} missing from model during corner-blend cycle check",
                    edge_id
                ),
            })?;
        endpoints[i] = (edge.start_vertex, edge.end_vertex);
    }

    let a = endpoints[0].0;
    let b = endpoints[0].1;

    // Which of edges 1, 2 carries B as an endpoint?
    let pick_middle = |i: usize| -> Option<(bool, VertexId)> {
        if endpoints[i].0 == b {
            Some((true, endpoints[i].1))
        } else if endpoints[i].1 == b {
            Some((false, endpoints[i].0))
        } else {
            None
        }
    };
    let (next_idx, last_idx, next_forward, c) = if let Some((fwd, c)) = pick_middle(1) {
        (1usize, 2usize, fwd, c)
    } else if let Some((fwd, c)) = pick_middle(2) {
        (2usize, 1usize, fwd, c)
    } else {
        return Err(BlendFailure::TopologyViolation {
            detail: format!(
                "corner cap-arc edges do not form a closed triangle: edge 0 ends at \
                 vertex {:?} but neither of the other two cap arcs is incident to it",
                b
            ),
        });
    };

    let last_forward = if endpoints[last_idx].0 == c && endpoints[last_idx].1 == a {
        true
    } else if endpoints[last_idx].1 == c && endpoints[last_idx].0 == a {
        false
    } else {
        return Err(BlendFailure::TopologyViolation {
            detail: format!(
                "corner cap-arc edges do not form a closed triangle: a={:?}, b={:?}, \
                 c={:?}, but the remaining cap arc has endpoints {:?} — does not \
                 close the cycle",
                a, b, c, endpoints[last_idx]
            ),
        });
    };

    let mut forwards = [true; 3];
    forwards[0] = true;
    forwards[next_idx] = next_forward;
    forwards[last_idx] = last_forward;

    Ok(([a, b, c], forwards))
}

/// The three arcs round a corner's patch in the order they are walked, with
/// the patch on the left seen from outside. The arcs join up either way round;
/// walked the other way they bound the rest of the ball and not the corner.
fn corner_ring(
    model: &BRepModel,
    arcs: &[EdgeId; 3],
    corners: [VertexId; 3],
    outward: Vector3,
) -> OperationResult<[(EdgeId, bool); 3]> {
    let broken = |detail: String| {
        OperationError::BlendFailed(Box::new(BlendFailure::TopologyViolation { detail }))
    };
    let at = |v: VertexId| {
        let p = model.vertices.get_position(v);
        p.map(Point3::from)
            .ok_or_else(|| broken(format!("corner vertex {v} is missing")))
    };
    let [a, b, c] = corners;
    let (pa, pb, pc) = (at(a)?, at(b)?, at(c)?);
    let left = (pb - pa).cross(&(pc - pa)).dot(&outward) > 0.0;
    let [a, b, c] = if left { [a, b, c] } else { [a, c, b] };
    let run = |from: VertexId, to: VertexId| {
        arcs.iter()
            .find_map(|&id| {
                let e = model.edges.get(id)?;
                match (e.start_vertex, e.end_vertex) {
                    ends if ends == (from, to) => Some((id, true)),
                    ends if ends == (to, from) => Some((id, false)),
                    _ => None,
                }
            })
            .ok_or_else(|| broken(format!("no arc joins corner vertices {from} and {to}")))
    };
    Ok([run(a, b)?, run(b, c)?, run(c, a)?])
}

/// Solve for the point closest to every axis line `(q_i, u_i)`.
///
/// Each filleted incident contributes an axis line `L_i = { q_i + t·u_i }`.
/// A point C lies on `L_i` iff its projection onto the plane through
/// `q_i` perpendicular to `u_i` coincides with `q_i`. The orthogonal
/// projector onto that plane is `M_i = I − u_i u_iᵀ`, so the
/// condition is `M_i (C − q_i) = 0`. Stacking that condition across
/// every filleted incident gives an over-determined system whose
/// normal equations are
///
/// ```text
///     ( Σ M_i ) C = Σ M_i q_i
/// ```
///
/// The 3×3 matrix `A = Σ M_i` is positive-semidefinite. It is
/// invertible iff the axis directions `{u_i}` span ℝ³ — i.e. the
/// filleted edges are not all parallel and not all coplanar. The
/// rank-deficient cases are exactly the geometrically degenerate
/// vertex-blend inputs (one or two filleted edges, or three parallel
/// fillets); they are caught here by the `inverse()` error and turned
/// into a precise `InvalidGeometry` upstream.
fn compute_concurrent_axes_center(
    filleted: &[IncidentEdgeClassification],
    vertex_id: VertexId,
) -> OperationResult<Point3> {
    // Σ M_i and Σ M_i q_i.
    let mut a = [0.0_f64; 9]; // column-major 3x3 accumulator
    let mut b = Vector3::new(0.0, 0.0, 0.0);

    for incident in filleted {
        let blend = incident.blend.as_ref().ok_or_else(|| {
            OperationError::InvalidGeometry(
                "compute_concurrent_axes_center received an unclassified incident edge".to_string(),
            )
        })?;
        let u = blend.axis;
        let q = blend.axis_origin;

        // M = I - u uᵀ. Column-major: m[col*3 + row].
        let m00 = 1.0 - u.x * u.x;
        let m11 = 1.0 - u.y * u.y;
        let m22 = 1.0 - u.z * u.z;
        let m01 = -u.x * u.y;
        let m02 = -u.x * u.z;
        let m12 = -u.y * u.z;

        // Accumulate A += M. Symmetric, six unique entries.
        a[0] += m00;
        a[4] += m11;
        a[8] += m22;
        a[3] += m01; // col=1,row=0
        a[1] += m01; // col=0,row=1
        a[6] += m02; // col=2,row=0
        a[2] += m02; // col=0,row=2
        a[7] += m12; // col=2,row=1
        a[5] += m12; // col=1,row=2

        // M·q = q − (u·q) u.
        let dot = u.x * q.x + u.y * q.y + u.z * q.z;
        let mq = Vector3::new(q.x - dot * u.x, q.y - dot * u.y, q.z - dot * u.z);
        b.x += mq.x;
        b.y += mq.y;
        b.z += mq.z;
    }

    let mat = Matrix3::from_cols(a);

    // Rank-deficiency check tailored to the projector-sum problem.
    //
    // `Matrix3::inverse()` uses `f64::EPSILON` (~2.22e-16) as its
    // singularity cutoff, which is too permissive here: a rank-2
    // projector sum can have a floating-point-noise determinant of
    // ~1e-17, sneak past that gate, and yield a nonsense pseudo-
    // inverse. For our well-conditioned input scale (each M_i has
    // trace 2, so A has trace 2·n_filleted ≤ ~20 for any realistic
    // vertex) a rank-3 A has |det| on the order of 1.0; values
    // below 1e-9 unambiguously signal linear dependence among the
    // axis directions.
    let det = mat.determinant();
    if det.abs() < 1.0e-9 {
        return Err(OperationError::InvalidGeometry(format!(
            "vertex {:?}: filleted-edge axes span at most 2 dimensions (|det| = \
             {:.3e} below the 1e-9 rank-deficiency threshold) — corner sphere \
             placement requires axes that span ℝ³",
            vertex_id, det
        )));
    }

    let inv = mat.inverse().map_err(|_| {
        OperationError::InvalidGeometry(format!(
            "vertex {:?}: filleted-edge normal-equations matrix is singular \
             — corner sphere placement is undefined",
            vertex_id
        ))
    })?;

    let c = inv.transform_vector(&b);
    Ok(Point3::new(c.x, c.y, c.z))
}

/// Apex-sphere corner emission for the F5-α three-edge convex
/// equal-radius case.
///
/// Called from [`create_fillet_transitions`] once per
/// `BlendVertexKind::ConvexCorner { degree: 3 }` after the per-edge
/// cylinder fillets have been spliced in. The caller supplies the
/// pre-computed sphere geometry (centre / radius derived from
/// `compute_concurrent_axes_center` over the three cylindrical-
/// fillet axes) and the three fillet `FaceId`s; this helper performs
/// the surgery that closes the triangular hole:
///
/// 1. Locate the three V-side cap arcs on the incident fillet
///    faces. Each cap arc's centre coincides exactly with the
///    sphere centre by the F5-α invariant (rolling-ball tangent to
///    two original faces at radius `r` is geometrically unique on
///    a flat dihedral), so [`find_cap_arc_edge_at_vertex`] picks
///    out the right cap by centre-coincidence. Failure surfaces as
///    `BlendFailure::TopologyViolation` — that means the upstream
///    concurrent-axes promise was violated by a numerically off-
///    circle cap.
/// 2. Verify the three cap arcs form a closed triangular cycle
///    `P_A → P_B → P_C → P_A` and recover the per-arc forward /
///    backward orientation flag for the new sphere-face loop.
/// 3. Build a [`Sphere`] surface at `(sphere_center, sphere_radius)`,
///    pick an outward-pointing orientation, add a new face backed
///    by that surface and the three-edge loop, and register the
///    face on the solid's outer shell.
///
/// Per-corner Euler delta: ΔV = 0, ΔE = 0, ΔF = +1. The three cap
/// arcs were boundary edges (each used by exactly one fillet face's
/// loop); the new sphere face turns them into interior edges shared
/// between the sphere face and one fillet face each. V − E + F goes
/// from `2 − 1 = 1` (open triangular hole) to `2`, restoring
/// watertightness.
#[allow(clippy::too_many_arguments)]
fn apply_apex_sphere_corner(
    model: &mut BRepModel,
    solid_id: SolidId,
    vertex_id: VertexId,
    corner_kind: BlendVertexKind,
    fillet_face_ids: &[FaceId; 3],
    sphere_center: Point3,
    sphere_radius: f64,
    vertex_outward: Vector3,
) -> OperationResult<FaceId> {
    // Step 1 — locate the three V-side cap arcs.
    let mut cap_arc_edges: [EdgeId; 3] = [0; 3];
    for (i, &face_id) in fillet_face_ids.iter().enumerate() {
        cap_arc_edges[i] =
            find_cap_arc_edge_at_vertex(model, face_id, sphere_center).ok_or_else(|| {
                OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                    vertex: vertex_id,
                    kind: corner_kind,
                    reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                }))
            })?;
    }

    // Step 2 — verify the cap arcs close a triangle and recover the corner
    // vertices in TRAVERSAL (cycle) order.
    let (corner_vertices, _loop_forwards) =
        verify_cap_arcs_form_closed_triangle(model, &cap_arc_edges)
            .map_err(|e| OperationError::BlendFailed(Box::new(e)))?;

    // Step 3 — build the sphere surface, pick an outward face
    // orientation, add the face and register it on the outer shell.
    let sphere = Sphere::new(sphere_center, sphere_radius).map_err(|e| {
        OperationError::NumericalError(format!("corner sphere construction failed: {:?}", e))
    })?;

    // Orient by sampling the sphere normal AT the octant patch — the point in
    // the `vertex_outward` direction from the centre — NOT at the full-sphere
    // parameter midpoint. The midpoint lands on an unrelated part of the sphere
    // whose radial normal is ~perpendicular to `vertex_outward` (the corner
    // diagonal), so `normal · vertex_outward` sat near zero and flipped sign
    // under the sub-ulp FP drift in `sphere_center` (descriptor summation
    // order) — making the corner-patch orientation NON-DETERMINISTIC and wrong
    // for ~half the corners, so the all-edges fillet's spherical-octant volume
    // cancelled to ~0 (FILLET-MULTIEDGE-VOLUME). At the octant the dot is ±1, so
    // the pick is robust and run-to-run stable.
    //
    // The corner-patch octant always sits on the VERTEX side of the sphere
    // (toward the original sharp / re-entrant corner). For a CONVEX corner
    // that side coincides with `vertex_outward` (the face outward normal
    // points out through the rounded corner). For a CONCAVE corner the
    // material wraps the sphere from OUTSIDE and `vertex_outward` was flipped
    // by the caller to point INTO the void — the OPPOSITE of the cap-patch
    // side. Sample the surface normal on the cap-patch side (`cap_side`) so
    // the orientation pick reads the true patch normal (dot ≈ ±1, robust),
    // while keeping the orientation TARGET as `vertex_outward` (the desired
    // face-outward direction). For a convex corner `cap_side == vertex_outward`
    // so this is byte-identical to the pre-#82 path.
    let cap_side = if matches!(corner_kind, BlendVertexKind::ConcaveCorner { .. }) {
        Vector3::new(-vertex_outward.x, -vertex_outward.y, -vertex_outward.z)
    } else {
        vertex_outward
    };
    let octant_point = sphere_center + cap_side * sphere_radius;
    let (u_oct, v_oct) = sphere
        .closest_point(&octant_point, Tolerance::default())
        .unwrap_or((0.0, 0.0));
    let orientation = orient_face_for_outward_at(&sphere, vertex_outward, u_oct, v_oct)?;
    let surface_id = model.surfaces.add(Box::new(sphere));

    // The order the arcs were found in is not the order they are walked in.
    let mut blend_loop = Loop::new(0, LoopType::Outer);
    for (edge, forward) in corner_ring(model, &cap_arc_edges, corner_vertices, vertex_outward)? {
        blend_loop.add_edge(edge, forward);
    }
    let loop_id = model.loops.add(blend_loop);

    let mut face = Face::new(0, surface_id, loop_id, orientation);
    face.outer_loop = loop_id;
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    super::edge_blend_topology::file_in_shells(model, solid_id, &[face_id])?;

    // F5-α.2 — drop the original sharp corner vertex.
    //
    // Each per-edge splice for the three corner edges kept `vertex_id`
    // alive because its `original_v*_corner_shared` flag was set (see
    // [`splice_blend_edge`]). After every cylindrical fillet's trim
    // arc has been spliced in and the apex sphere face has been added
    // to the outer shell, no edge in the model references `vertex_id`:
    //
    // * The three corner edges themselves are removed during their
    //   own [`splice_blend_edge`] calls.
    // * Each adjacent face's loop now references the apex-side
    //   P-vertex (P_a / P_b / P_c) where the two corresponding trim
    //   arcs meet, courtesy of `VertexStore::add_or_find`'s
    //   tolerance dedup at trim-arc construction time. The sharp
    //   corner is geometrically replaced by these three tangent
    //   points.
    //
    // We defensively scan the live edge store and only drop the
    // vertex if no edge still references it. If something upstream
    // diverged from the invariant — e.g. a fourth, non-corner blend
    // edge happened to share the vertex — leaving the vertex in the
    // store is safe; dropping it would invalidate that fourth edge.
    let still_referenced = model
        .edges
        .iter()
        .any(|(_, e)| e.start_vertex == vertex_id || e.end_vertex == vertex_id);
    if !still_referenced {
        model.vertices.remove(vertex_id);
    }

    Ok(face_id)
}

/// F5-β triangular-NURBS corner emission — mixed-radii path.
///
/// Called from [`create_fillet_transitions`] for a degree-3 convex
/// corner whose three incident fillet radii are not all equal. The
/// equal-radius case still routes through [`apply_apex_sphere_corner`].
///
/// # Steps
///
/// 1. Locate the V-side cap-arc edge on each incident fillet face by
///    cylinder-axis match ([`find_cap_arc_edge_by_cylinder_axis`]).
///    Failure → `NonManifoldNeighbourhood`.
/// 2. Compute per-cylinder cap centre
///    `C_i = q_i + ((A − q_i) · u_i) · u_i` for each i. Pure
///    arithmetic — cannot fail.
/// 3. Compute pairwise intersection points `P_{ij}` for `(i, j) ∈
///    {(0, 1), (1, 2), (2, 0)}` via [`intersect_two_caps`]. Failure
///    (axes parallel, no intersection, or singular linear solve) →
///    `NonManifoldNeighbourhood`.
/// 4. Trim each cap-arc edge in place so its endpoints sit at the
///    two `P_{ij}` it owns. [`trim_cap_arc_in_place`] inserts a new
///    `Arc` curve, rebinds the edge's `curve_id`, and replaces its
///    start/end vertices with deduped `VertexStore::add_or_find`
///    calls — so cap arcs `i` and `j` that share `P_{ij}` end up
///    referencing the same `VertexId`.
/// 5. Re-anchor every straight seam edge on each cylindrical fillet
///    face whose endpoint was the cap arc's old apex-side vertex —
///    rebuild that seam as a fresh `Line` from its unchanged far
///    end to the freshly-deduped `P_{ij}` vertex.
/// 6. Build a rational bi-quadratic NURBS surface with a degenerate
///    `u = 1` column collapsed to `P_{12}`. Each of the three
///    boundary cap arcs reproduces *exactly* on an isoparametric
///    line via Piegl-Tiller §7.5 eq. 7.31; the interior control
///    point and weight are the symmetric average of the three
///    off-arc tangent-intersection controls.
/// 7. Orient the new face via [`orient_face_for_outward`] sampled at
///    a non-degenerate `(u, v)` (avoid the `u = 1` collapsed
///    boundary). Build a 3-edge outer loop in the cycle order
///    recovered by [`verify_cap_arcs_form_closed_triangle`]. Add
///    the face to `model.faces` and register it on the solid's
///    outer shell.
/// 8. Drop the original sharp corner vertex if no edge in the live
///    model still references it (defensive — the F5-α surgery
///    pattern is preserved).
///
/// Per-corner Euler delta: ΔV = 0 (three new `P_{ij}` vertices
/// added during trim, three old apex-side vertices dropped when
/// their last seam reference disappears), ΔE = 0 (three cap arcs
/// re-parameterised, six seam edges re-anchored — no edges
/// added/removed), ΔF = +1 (the corner patch). V − E + F goes
/// from `2 − 1 = 1` (three-sided open hole) to `2`.
#[allow(clippy::too_many_arguments)]
fn apply_triangular_nurbs_corner(
    model: &mut BRepModel,
    solid_id: SolidId,
    vertex_id: VertexId,
    vertex_pos: Point3,
    fillet_face_ids: &[FaceId; 3],
    cylinder_axes: &[(Point3, Vector3, f64); 3],
    corner_apex: Point3,
    vertex_outward: Vector3,
) -> OperationResult<FaceId> {
    use crate::math::nurbs::NurbsSurface;
    use crate::primitives::face::FaceOrientation;
    use crate::primitives::surface::GeneralNurbsSurface;

    // Step 1 — locate the three V-side cap-arc edges by cylinder axis.
    let mut cap_arc_edges: [EdgeId; 3] = [0; 3];
    for i in 0..3 {
        let (q, u, _r) = cylinder_axes[i];
        cap_arc_edges[i] =
            find_cap_arc_edge_by_cylinder_axis(model, fillet_face_ids[i], q, u, corner_apex)
                .ok_or_else(|| {
                    OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                        vertex: vertex_id,
                        kind: BlendVertexKind::ConvexCorner { degree: 3 },
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    }))
                })?;
    }

    // Step 2 — per-cylinder cap centres C_i = q_i + ((A − q_i) · u_i) u_i.
    let mut cap_centres = [Point3::new(0.0, 0.0, 0.0); 3];
    for i in 0..3 {
        let (q, u, _) = cylinder_axes[i];
        let v = corner_apex - q;
        let t = v.x * u.x + v.y * u.y + v.z * u.z;
        cap_centres[i] = Point3::new(q.x + t * u.x, q.y + t * u.y, q.z + t * u.z);
    }

    // Step 3 — pairwise cap-circle intersection points.
    //
    // Convention: `p_ij[k]` is the intersection of caps `pairs[k].0`
    // and `pairs[k].1`. After trim, cap-arc `i`'s two endpoints are
    // the two `p_ij[k]` whose pair contains `i`:
    //
    //   * cap 0 owns P_{01} = p_ij[0] (pair 0-1) and P_{20} = p_ij[2] (pair 2-0)
    //   * cap 1 owns P_{12} = p_ij[1] (pair 1-2) and P_{01} = p_ij[0] (pair 0-1)
    //   * cap 2 owns P_{20} = p_ij[2] (pair 2-0) and P_{12} = p_ij[1] (pair 1-2)
    let pairs: [(usize, usize); 3] = [(0, 1), (1, 2), (2, 0)];
    let mut p_ij = [Point3::new(0.0, 0.0, 0.0); 3];
    for (k, &(i, j)) in pairs.iter().enumerate() {
        let (_, u_i, r_i) = cylinder_axes[i];
        let (_, u_j, r_j) = cylinder_axes[j];
        p_ij[k] = intersect_two_caps(
            cap_centres[i],
            u_i,
            r_i,
            cap_centres[j],
            u_j,
            r_j,
            vertex_pos,
            vertex_outward,
        )
        .map_err(|_| {
            OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                vertex: vertex_id,
                kind: BlendVertexKind::ConvexCorner { degree: 3 },
                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
            }))
        })?;
    }

    // Step 4 — trim cap arcs in place. Each cap arc keeps its centre
    // / axis / radius / x_axis frame; only `start_angle` /
    // `sweep_angle` and the two endpoint vertex ids change.
    //
    // Convention: cap-arc-i is trimmed from `p_prev_pair` (the
    // `P_{ki}` it shares with cap-arc-k where k = (i + 2) mod 3) to
    // `p_next_pair` (the `P_{ij}` it shares with cap-arc-j where
    // j = (i + 1) mod 3). This gives a consistent cycle:
    //
    //   cap 0: P_{20} → P_{01}
    //   cap 1: P_{01} → P_{12}
    //   cap 2: P_{12} → P_{20}    (intentionally reversed —
    //                              keeps the cycle direction
    //                              consistent so the new loop
    //                              traversal is non-twisted)
    //
    // The actual orientation of each cap arc within the patch's
    // loop is recovered by `verify_cap_arcs_form_closed_triangle`
    // below, so the trim direction here only needs to keep both
    // endpoints on the same circle — `trim_cap_arc_in_place` then
    // picks the V-side short/long sweep by midpoint-outward score.
    let endpoint_tolerance = Tolerance::default().distance();
    let mut old_vertex_pairs: [(VertexId, VertexId); 3] = [(0, 0); 3];
    let mut new_vertex_pairs: [(VertexId, VertexId); 3] = [(0, 0); 3];
    for i in 0..3 {
        let prev_pair_index = (i + 2) % 3; // P_{ki} pair
        let next_pair_index = i; // P_{ij} pair: pairs[i] = (i, i+1)
        let p_start_new = p_ij[prev_pair_index];
        let p_end_new = p_ij[next_pair_index];

        // Snapshot the cap arc's current endpoint vertex ids — the
        // seam edges in the same fillet face still reference these
        // and must be re-anchored to the new ids that
        // `trim_cap_arc_in_place` is about to install.
        let pre_trim_edge = model.edges.get(cap_arc_edges[i]).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "apply_triangular_nurbs_corner: cap arc edge {} missing before trim",
                cap_arc_edges[i]
            ))
        })?;
        old_vertex_pairs[i] = (pre_trim_edge.start_vertex, pre_trim_edge.end_vertex);

        trim_cap_arc_in_place(
            model,
            cap_arc_edges[i],
            p_start_new,
            p_end_new,
            vertex_pos,
            vertex_outward,
            endpoint_tolerance,
        )?;

        let post_trim_edge = model.edges.get(cap_arc_edges[i]).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "apply_triangular_nurbs_corner: cap arc edge {} missing after trim",
                cap_arc_edges[i]
            ))
        })?;
        new_vertex_pairs[i] = (post_trim_edge.start_vertex, post_trim_edge.end_vertex);
    }

    // Step 5 — re-anchor seam edges on each cylindrical fillet face.
    //
    // Cap arc i's old `(α_i, β_i)` are replaced by new `(γ_i, δ_i)`
    // (via `add_or_find` inside trim). The seam edges on the same
    // fillet face that referenced α_i or β_i must now reference
    // the matching new vertex; otherwise the fillet face's outer
    // loop is broken at the cap arc joints.
    for i in 0..3 {
        let (old_alpha, old_beta) = old_vertex_pairs[i];
        let (new_alpha, new_beta) = new_vertex_pairs[i];
        if old_alpha != new_alpha {
            reanchor_seam_edges_at_cap_arc_endpoint(
                model,
                fillet_face_ids[i],
                old_alpha,
                new_alpha,
            )?;
        }
        if old_beta != new_beta {
            reanchor_seam_edges_at_cap_arc_endpoint(model, fillet_face_ids[i], old_beta, new_beta)?;
        }
    }

    // Step 6 — build the rational bi-quadratic NURBS patch.
    //
    // Each trimmed cap arc gives a rational-quadratic Bezier triple
    // (P_start, T_mid, P_end) with weights [1, cos(θ/2), 1]. The
    // 3×3 control net layout:
    //
    //     P[0][0] = cap_0.start  P[0][1] = cap_0.T_mid  P[0][2] = cap_0.end
    //     P[1][0] = cap_2.T_mid  P[1][1] = M_center     P[1][2] = cap_1.T_mid
    //     P[2][0] = cap_2.end    P[2][1] = degen P_12   P[2][2] = degen P_12
    //
    // where the v=0 / v=1 / u=0 boundaries reproduce cap-arc-2 /
    // cap-arc-1 / cap-arc-0 exactly, and the u=1 column collapses
    // to a single point (the shared `P_{12}`). M_center is the
    // simple average of the three T_mids, weighted by the simple
    // average of the three rational weights — this gives a
    // symmetric G0 corner patch with each cap arc on its assigned
    // isoparametric boundary.
    let mut cap_controls: [([Point3; 3], [f64; 3]); 3] =
        [([Point3::new(0.0, 0.0, 0.0); 3], [1.0; 3]); 3];
    for i in 0..3 {
        let edge = model.edges.get(cap_arc_edges[i]).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "apply_triangular_nurbs_corner: cap arc edge {} missing for control extraction",
                cap_arc_edges[i]
            ))
        })?;
        let curve_box = model.curves.get(edge.curve_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "apply_triangular_nurbs_corner: trimmed cap arc {}'s curve {} missing",
                cap_arc_edges[i], edge.curve_id
            ))
        })?;
        let arc = curve_box.as_any().downcast_ref::<Arc>().ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "apply_triangular_nurbs_corner: trimmed cap edge {} is no longer an Arc",
                cap_arc_edges[i]
            ))
        })?;
        cap_controls[i] = arc_to_rational_quadratic_controls(arc)?;
    }

    // cap-arc-0 was trimmed P_{20} → P_{01}; its rational-quad
    // controls are (P_{20}, T_0, P_{01}). cap-arc-1 was P_{01} →
    // P_{12}: (P_{01}, T_1, P_{12}). cap-arc-2 was P_{12} → P_{20}:
    // (P_{12}, T_2, P_{20}). The patch wants (P_{20}, T_2, P_{12})
    // along v=0, so we read cap-2's controls reversed.
    let (cap0_ctrl, cap0_w) = cap_controls[0];
    let (cap1_ctrl, cap1_w) = cap_controls[1];
    let (cap2_ctrl, cap2_w) = cap_controls[2];

    // p_20 / p_01 / p_12 are reproducible from the trimmed cap arcs
    // for assertion purposes; the actual patch uses the cap-arc
    // controls so any sub-tolerance drift between `p_ij[k]` and
    // the trimmed arc endpoint stays on the arc.
    let p_20 = cap0_ctrl[0];
    let p_01 = cap0_ctrl[2];
    let p_12 = cap1_ctrl[2];

    let t_0 = cap0_ctrl[1];
    let t_1 = cap1_ctrl[1];
    let t_2 = cap2_ctrl[1];
    let w_0 = cap0_w[1];
    let w_1 = cap1_w[1];
    let w_2 = cap2_w[1];

    let m_center = Point3::new(
        (t_0.x + t_1.x + t_2.x) / 3.0,
        (t_0.y + t_1.y + t_2.y) / 3.0,
        (t_0.z + t_1.z + t_2.z) / 3.0,
    );
    let w_center = (w_0 + w_1 + w_2) / 3.0;

    let control_points: Vec<Vec<Point3>> = vec![
        vec![p_20, t_0, p_01],
        vec![t_2, m_center, t_1],
        vec![p_12, p_12, p_12],
    ];
    let weights: Vec<Vec<f64>> = vec![
        vec![1.0, w_0, 1.0],
        vec![w_2, w_center, w_1],
        vec![1.0, 1.0, 1.0],
    ];
    let knots_open = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let nurbs = NurbsSurface::new(
        control_points,
        weights,
        knots_open.clone(),
        knots_open,
        2,
        2,
    )
    .map_err(|e| {
        OperationError::NumericalError(format!("F5-β triangular NURBS construction failed: {}", e))
    })?;
    let corner_surface = GeneralNurbsSurface { nurbs };

    // Step 7 — orient the patch and stitch it into the topology.
    //
    // The parametric midpoint (u=0.5, v=0.5) is well-defined for
    // this patch (away from the u=1 degenerate column) and gives
    // a reliable interior normal sample.
    let orientation = crate::operations::orientation::orient_face_for_outward_at(
        &corner_surface,
        vertex_outward,
        0.5,
        0.5,
    )
    .unwrap_or(FaceOrientation::Forward);

    let (corners, _) = verify_cap_arcs_form_closed_triangle(model, &cap_arc_edges)
        .map_err(|e| OperationError::BlendFailed(Box::new(e)))?;
    let ring = corner_ring(model, &cap_arc_edges, corners, vertex_outward)?;

    let surface_id = model.surfaces.add(Box::new(corner_surface));
    let mut blend_loop = Loop::new(0, LoopType::Outer);
    for (edge, forward) in ring {
        blend_loop.add_edge(edge, forward);
    }
    let loop_id = model.loops.add(blend_loop);

    let mut face = Face::new(0, surface_id, loop_id, orientation);
    face.outer_loop = loop_id;
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    super::edge_blend_topology::file_in_shells(model, solid_id, &[face_id])?;

    // Step 8 — drop the original sharp corner vertex if no edge
    // still references it. Same defensive pattern as
    // `apply_apex_sphere_corner` (Step 8 there).
    let still_referenced = model
        .edges
        .iter()
        .any(|(_, e)| e.start_vertex == vertex_id || e.end_vertex == vertex_id);
    if !still_referenced {
        model.vertices.remove(vertex_id);
    }

    // Defensive: also drop any of the *old* cap-arc apex-side
    // vertices that are now orphaned by the trim+reanchor pass.
    // Each `old_vertex_pairs[i]` slot may have been replaced via
    // `add_or_find` returning a new id; the originals are then
    // orphaned unless a non-corner edge happens to share them.
    let mut to_drop: HashSet<VertexId> = HashSet::new();
    for (old_alpha, old_beta) in &old_vertex_pairs {
        to_drop.insert(*old_alpha);
        to_drop.insert(*old_beta);
    }
    // Don't drop the same vertex we just kept above.
    to_drop.remove(&vertex_id);
    for vid in to_drop {
        // Only drop if no edge references it AND it wasn't reused
        // by add_or_find for one of the new endpoints.
        let reused = new_vertex_pairs.iter().any(|(a, b)| *a == vid || *b == vid);
        if reused {
            continue;
        }
        let referenced = model
            .edges
            .iter()
            .any(|(_, e)| e.start_vertex == vid || e.end_vertex == vid);
        if !referenced {
            model.vertices.remove(vid);
        }
    }

    Ok(face_id)
}

/// Trim `arc_edge_id` so its 3D extent runs from `p_start_new` to
/// `p_end_new`, preserving the arc's center / normal / radius / x_axis
/// frame.
///
/// F5-β.2 surgery primitive. The cap arc on a cylindrical fillet face
/// is a sub-arc of the V-side cap circle (radius `r_i`, centred at
/// `C_i`, in the plane perpendicular to the cylinder axis `u_i`).
/// F5-α leaves the cap as a quarter-arc anchored at the apex; F5-β
/// re-anchors it to the pairwise intersection points `P_{ij}`,
/// `P_{ki}` computed by [`intersect_two_caps`].
///
/// Algorithm:
///
/// 1. Read the existing arc through `model.curves.get`. Use the stored
///    frame `(center, normal, x_axis)` directly. The `y_axis` is
///    `normal × x_axis` (matches `Arc::y_axis()` internally).
/// 2. Project each endpoint onto the frame:
///    `θ_P = atan2((P − C) · y_axis, (P − C) · x_axis)`.
/// 3. Sweep direction disambiguation. Take the *short-way* sweep
///    `Δθ = wrap_pi(θ_end − θ_start)`. Sample the midpoint of the
///    candidate arc at parameter `t = 0.5`. If
///    `(midpoint − vertex) · vertex_outward ≥ 0` the V-side test
///    passes — keep the short sweep. Otherwise flip to the long way
///    by adding `2π · sign(Δθ)` (so the midpoint lies on the opposite
///    side of the chord, which by construction is the V-side).
/// 4. Construct a fresh `Arc` *by direct struct literal* (not via
///    `Arc::new`, which would canonicalise `x_axis` and invalidate
///    the angle computations from step 2).
/// 5. Insert the new arc into `model.curves`, rebind `edge.curve_id`,
///    and replace `edge.start_vertex` / `edge.end_vertex` via
///    `VertexStore::add_or_find(x, y, z, tolerance)` so any other
///    consumer of the same intersection point shares the vertex id.
///
/// Returns `Err(OperationError::InvalidGeometry)` if either endpoint
/// is more than `tolerance` off the existing cap circle — that
/// indicates the upstream [`intersect_two_caps`] result was applied
/// to the wrong cap arc.
fn trim_cap_arc_in_place(
    model: &mut BRepModel,
    arc_edge_id: EdgeId,
    p_start_new: Point3,
    p_end_new: Point3,
    vertex: Point3,
    vertex_outward: Vector3,
    tolerance: f64,
) -> OperationResult<()> {
    // 1 — read the existing arc.
    let edge = model.edges.get(arc_edge_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "trim_cap_arc_in_place: edge {} not found",
            arc_edge_id
        ))
    })?;
    let curve_id = edge.curve_id;
    let edge_tolerance = edge.tolerance;

    let curve_box = model.curves.get(curve_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "trim_cap_arc_in_place: curve {} not found for edge {}",
            curve_id, arc_edge_id
        ))
    })?;
    let arc = curve_box.as_any().downcast_ref::<Arc>().ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "trim_cap_arc_in_place: edge {} does not back an Arc curve",
            arc_edge_id
        ))
    })?;
    let center = arc.center;
    let normal = arc.normal;
    let x_axis = arc.x_axis;
    let radius = arc.radius;
    let range = arc.range.clone();

    // y_axis = normal × x_axis (matches Arc::y_axis()).
    let y_axis = normal.cross(&x_axis);

    // 2 — project both new endpoints onto the frame, verify on-circle.
    let project = |p: Point3| -> OperationResult<(f64, f64, f64)> {
        let d = Vector3::new(p.x - center.x, p.y - center.y, p.z - center.z);
        let cx = d.x * x_axis.x + d.y * x_axis.y + d.z * x_axis.z;
        let cy = d.x * y_axis.x + d.y * y_axis.y + d.z * y_axis.z;
        let cz = d.x * normal.x + d.y * normal.y + d.z * normal.z;
        // Tolerance gate: in-plane radial deviation + out-of-plane
        // deviation. Both must fit within the caller-supplied
        // `tolerance` (typed kernel tolerance, not a hard literal).
        let radial = (cx * cx + cy * cy).sqrt();
        if (radial - radius).abs() > tolerance || cz.abs() > tolerance {
            return Err(OperationError::InvalidGeometry(format!(
                "trim_cap_arc_in_place: endpoint deviates from cap circle by \
                 radial = {:.3e}, axial = {:.3e} (tolerance = {:.3e})",
                (radial - radius).abs(),
                cz.abs(),
                tolerance
            )));
        }
        Ok((cx, cy, cz))
    };
    let (sx, sy, _) = project(p_start_new)?;
    let (ex, ey, _) = project(p_end_new)?;

    let theta_start = sy.atan2(sx);
    let theta_end = ey.atan2(ex);

    // 3 — sweep-direction disambiguation. Compute the two candidate
    // sweeps (short way + long way) and pick whichever midpoint scores
    // higher against `vertex_outward`. We do NOT gate on
    // `score >= 0` — F5-α's cube-corner geometry yields both midpoints
    // with negative outward scores (the cap circle radius is smaller
    // than the corner-to-centre distance), but the *less negative*
    // score still correctly identifies the V-side sub-arc. This
    // matches the convention in [`intersect_two_caps`].
    let mut sweep_short = theta_end - theta_start;
    while sweep_short > std::f64::consts::PI {
        sweep_short -= std::f64::consts::TAU;
    }
    while sweep_short <= -std::f64::consts::PI {
        sweep_short += std::f64::consts::TAU;
    }
    let sweep_long = if sweep_short >= 0.0 {
        sweep_short - std::f64::consts::TAU
    } else {
        sweep_short + std::f64::consts::TAU
    };

    let outward_score_for = |sweep: f64| -> f64 {
        let mid_angle = theta_start + 0.5 * sweep;
        let (sin_m, cos_m) = mid_angle.sin_cos();
        let mid_offset_x = radius * cos_m;
        let mid_offset_y = radius * sin_m;
        let midpoint = Point3::new(
            center.x + mid_offset_x * x_axis.x + mid_offset_y * y_axis.x,
            center.y + mid_offset_x * x_axis.y + mid_offset_y * y_axis.y,
            center.z + mid_offset_x * x_axis.z + mid_offset_y * y_axis.z,
        );
        (midpoint.x - vertex.x) * vertex_outward.x
            + (midpoint.y - vertex.y) * vertex_outward.y
            + (midpoint.z - vertex.z) * vertex_outward.z
    };
    let sweep = if outward_score_for(sweep_short) >= outward_score_for(sweep_long) {
        sweep_short
    } else {
        sweep_long
    };

    // 4 — construct the trimmed arc by direct struct literal to
    // preserve the existing x_axis frame (Arc::new canonicalises it).
    let trimmed = Arc {
        center,
        normal,
        x_axis,
        radius,
        start_angle: theta_start,
        sweep_angle: sweep,
        range,
    };

    // 5 — commit: insert curve, rebind, retarget vertices.
    let new_curve_id = model.curves.add(Box::new(trimmed));
    let new_start_vertex =
        model
            .vertices
            .add_or_find(p_start_new.x, p_start_new.y, p_start_new.z, tolerance);
    let new_end_vertex =
        model
            .vertices
            .add_or_find(p_end_new.x, p_end_new.y, p_end_new.z, tolerance);

    let edge_mut = model.edges.get_mut(arc_edge_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "trim_cap_arc_in_place: edge {} disappeared between read and write",
            arc_edge_id
        ))
    })?;
    edge_mut.curve_id = new_curve_id;
    edge_mut.start_vertex = new_start_vertex;
    edge_mut.end_vertex = new_end_vertex;
    if edge_mut.tolerance < edge_tolerance {
        edge_mut.tolerance = edge_tolerance;
    }
    Ok(())
}

/// Re-anchor every non-arc edge in `fillet_face_id`'s outer loop that
/// terminated at `old_p_vertex` to terminate at `new_p_vertex` instead.
///
/// F5-β.2 sibling of [`trim_cap_arc_in_place`]. After a cap arc on a
/// cylindrical fillet face is trimmed so its endpoint moves from the
/// F5-α apex P-vertex to the F5-β intersection point `P_{ij}`, the
/// two seam edges on the same fillet face that shared the old apex
/// vertex must be retargeted so the face's outer loop stays closed.
///
/// Cylindrical fillet faces in the kernel use straight-line seam
/// edges (cylinder generators along the axis direction). The
/// re-anchor therefore preserves the far end of each seam and
/// replaces the V-side end with the new `P_{ij}` position — a fresh
/// `Line` curve with the same `(far, near)` orientation as the
/// original.
///
/// No-op for edges in the loop whose endpoints don't reference
/// `old_p_vertex`; safe to call once per cap-arc endpoint.
fn reanchor_seam_edges_at_cap_arc_endpoint(
    model: &mut BRepModel,
    fillet_face_id: FaceId,
    old_p_vertex: VertexId,
    new_p_vertex: VertexId,
) -> OperationResult<()> {
    let face = model.faces.get(fillet_face_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "reanchor_seam_edges_at_cap_arc_endpoint: face {} not found",
            fillet_face_id
        ))
    })?;
    let outer_loop_id = face.outer_loop;
    let loop_ref = model.loops.get(outer_loop_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "reanchor_seam_edges_at_cap_arc_endpoint: loop {} not found",
            outer_loop_id
        ))
    })?;
    let edge_ids: Vec<EdgeId> = loop_ref.edges.clone();

    let new_pos = model.vertices.get_position(new_p_vertex).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "reanchor_seam_edges_at_cap_arc_endpoint: new vertex {} not found",
            new_p_vertex
        ))
    })?;
    let new_point = Point3::new(new_pos[0], new_pos[1], new_pos[2]);

    for edge_id in edge_ids {
        let edge = match model.edges.get(edge_id) {
            Some(e) => e,
            None => continue,
        };
        let curve = match model.curves.get(edge.curve_id) {
            Some(c) => c,
            None => continue,
        };
        // Skip arc edges — those are the cap arcs themselves and are
        // handled by `trim_cap_arc_in_place`. Only refresh straight
        // seam edges (cylinder generators).
        if curve.as_any().downcast_ref::<Line>().is_none() {
            continue;
        }
        let replaces_start = edge.start_vertex == old_p_vertex;
        let replaces_end = edge.end_vertex == old_p_vertex;
        if !replaces_start && !replaces_end {
            continue;
        }
        // Read the far-end position before we touch anything else.
        let far_vertex = if replaces_start {
            edge.end_vertex
        } else {
            edge.start_vertex
        };
        let far_pos = model.vertices.get_position(far_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "reanchor_seam_edges_at_cap_arc_endpoint: far vertex {} of edge \
                 {} not found",
                far_vertex, edge_id
            ))
        })?;
        let far_point = Point3::new(far_pos[0], far_pos[1], far_pos[2]);

        // Preserve start→end direction. If the old apex vertex was the
        // edge's start, the new line goes new_point → far_point; if it
        // was the end, far_point → new_point.
        let (line_start, line_end) = if replaces_start {
            (new_point, far_point)
        } else {
            (far_point, new_point)
        };
        let new_curve_id = model.curves.add(Box::new(Line::new(line_start, line_end)));

        let edge_mut = model.edges.get_mut(edge_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "reanchor_seam_edges_at_cap_arc_endpoint: edge {} disappeared",
                edge_id
            ))
        })?;
        edge_mut.curve_id = new_curve_id;
        if replaces_start {
            edge_mut.start_vertex = new_p_vertex;
        } else {
            edge_mut.end_vertex = new_p_vertex;
        }
    }
    Ok(())
}

/// Build the 1C2F mixed corner cap as a SINGLE rational bi-quadratic
/// NURBS patch (degenerate `u = 1` column = apex), mirroring the
/// watertight all-fillet [`apply_triangular_nurbs_corner`] patch —
/// generalised to two fillet arc rims + one chamfer line rim.
///
/// # Why a single patch (vs the 3-sub-patch G1 synthesizer)
///
/// The retracted inner triangle is small. The 3-sub-patch G1
/// synthesizer's bicubic patches are fragile at that scale — the
/// curved-CDT NURBS boundary inversion over-tessellates them (thousands
/// of triangles) and occasionally emits an empty mesh on one sub-patch,
/// fragmenting the corner. The single rational bi-quadratic patch is
/// exactly what the all-fillet mixed-radii corner already ships and the
/// curved-CDT path tessellates it robustly (it reproduces each boundary
/// rim exactly on an isoparametric line, Piegl-Tiller §7.5 eq. 7.31).
///
/// Each rim's rational-quadratic Bezier triple `(P_start, T_mid, P_end)`
/// with weights `[1, w_mid, 1]` is read from the rim edge: an arc via
/// [`arc_to_rational_quadratic_controls`]; a line via its straight
/// `(start, midpoint, end)` triple with unit weights (a degree-2 Bezier
/// that reproduces the segment).
pub(crate) fn apply_mixed_corner_single_patch_cap(
    model: &mut BRepModel,
    solid_id: SolidId,
    cap_edges_with_kind: &[(EdgeId, super::mixed_kind_corner_cap::RimKind)],
    vertex_outward: Vector3,
) -> OperationResult<Vec<FaceId>> {
    use crate::math::nurbs::NurbsSurface;
    use crate::primitives::face::FaceOrientation;
    use crate::primitives::surface::GeneralNurbsSurface;

    if cap_edges_with_kind.len() != 3 {
        return Err(OperationError::InvalidGeometry(format!(
            "apply_mixed_corner_single_patch_cap: expected 3 rims, got {}",
            cap_edges_with_kind.len()
        )));
    }
    let rim_edges: [EdgeId; 3] = [
        cap_edges_with_kind[0].0,
        cap_edges_with_kind[1].0,
        cap_edges_with_kind[2].0,
    ];

    // Cycle order (a → b → c → a) + per-edge forward flag.
    let (corners, forwards) = verify_cap_arcs_form_closed_triangle(model, &rim_edges)
        .map_err(|e| OperationError::BlendFailed(Box::new(e)))?;

    // Per-rim rational-quadratic controls, oriented along the cycle
    // direction of that rim (so rim 0 runs corner[0]→corner[1], rim 1
    // corner[1]→corner[2], rim 2 corner[2]→corner[0]).
    let mut ctrl: [[Point3; 3]; 3] = [[Point3::new(0.0, 0.0, 0.0); 3]; 3];
    let mut wts: [[f64; 3]; 3] = [[1.0; 3]; 3];
    let mut ctrl_edge_endpoints: [(VertexId, VertexId); 3] = [(0, 0); 3];
    for i in 0..3 {
        let (edge_id, kind) = cap_edges_with_kind[i];
        ctrl_edge_endpoints[i] = cap_arc_endpoint_vertices(model, edge_id)?;
        let (mut c3, w3) = rim_rational_quadratic_controls(model, edge_id, kind)?;
        // `verify_cap_arcs_form_closed_triangle` returns forwards[i]
        // such that the edge, read with that flag, runs corner[i] →
        // corner[i+1]. The control triple is in the edge's start→end
        // order, so reverse it when the edge is traversed backward.
        if !forwards[i] {
            c3.reverse();
        }
        // Weights are symmetric (`[1, w, 1]`), so no reversal needed.
        ctrl[i] = c3;
        wts[i] = w3;
    }

    // Order the three rim edges into the cycle traversal a → b → c → a.
    // `verify_cap_arcs_form_closed_triangle` fixes the cycle to START at
    // input edge 0 (forward), but may visit the OTHER two edges in either
    // input order: the edge incident to `b` comes second, the closing
    // edge (c → a) third. Because the per-rim control triples `ctrl[..]`
    // and weights `wts[..]` are indexed by INPUT order, the cap net must
    // be read through this cycle permutation — NOT by raw input index.
    //
    // Reading `c = ctrl[1][2]` directly assumes input edge 1 is always the
    // second cycle rim (b → c). When the caller happens to pass the two
    // arc rims in the opposite order, input edge 1 is instead the CLOSING
    // rim (c → a), so `ctrl[1][2]` evaluates to `a` — collapsing the
    // patch's `u = 1` apex row onto corner `a` (the a ≡ c self-fold that
    // makes the cap a non-injective, un-tessellatable surface). Indexing
    // through `order` below makes the cap correct for any input rim order.
    let traversal_ends = |i: usize| -> (VertexId, VertexId) {
        // (leading, trailing) vertex of edge i under forwards[i].
        let (s, e) = (ctrl_edge_endpoints[i].0, ctrl_edge_endpoints[i].1);
        if forwards[i] {
            (s, e)
        } else {
            (e, s)
        }
    };
    let mut order = [0usize; 3];
    let mut used = [false; 3];
    order[0] = 0;
    used[0] = true;
    let mut trailing = traversal_ends(0).1;
    for slot in 1..3 {
        let mut picked = None;
        for j in 0..3 {
            if used[j] {
                continue;
            }
            if traversal_ends(j).0 == trailing {
                picked = Some(j);
                break;
            }
        }
        let j = picked.ok_or_else(|| {
            OperationError::InvalidGeometry(
                "apply_mixed_corner_single_patch_cap: cap rim edges do not chain into a cycle"
                    .to_string(),
            )
        })?;
        order[slot] = j;
        used[j] = true;
        trailing = traversal_ends(j).1;
    }

    // The three cycle corners (a, b, c), read through the permutation.
    // Cycle rim 0 (input `order[0]`, always 0) runs a → b; cycle rim 1
    // (`order[1]`) runs b → c; cycle rim 2 (`order[2]`) runs c → a. Patch
    // layout mirrors apply_triangular_nurbs_corner:
    //   v=0 row  : cycle rim 0 (a → b)         = (a, T0, b)
    //   v=1 row  : cycle rim 1 (b → c) reversed read for u=1 collapse
    //   u=0 col  : cycle rim 2 (c → a)
    //   u=1 col  : collapsed to corner c
    let (r0, r1, r2) = (order[0], order[1], order[2]);
    let a = ctrl[r0][0];
    let b = ctrl[r0][2];
    let c = ctrl[r1][2];
    let t0 = ctrl[r0][1];
    let t1 = ctrl[r1][1];
    let t2 = ctrl[r2][1];
    let w0 = wts[r0][1];
    let w1 = wts[r1][1];
    let w2 = wts[r2][1];
    let _ = corners;

    let m_center = Point3::new(
        (t0.x + t1.x + t2.x) / 3.0,
        (t0.y + t1.y + t2.y) / 3.0,
        (t0.z + t1.z + t2.z) / 3.0,
    );
    let w_center = (w0 + w1 + w2) / 3.0;

    // Control net: rim 0 along v=0 (a, T0, b); the u=1 column collapses
    // to c; rim 2 (c → a) along u=0; rim 1 (b → c) along v=1.
    let control_points: Vec<Vec<Point3>> =
        vec![vec![a, t0, b], vec![t2, m_center, t1], vec![c, c, c]];
    let weights: Vec<Vec<f64>> = vec![
        vec![1.0, w0, 1.0],
        vec![w2, w_center, w1],
        vec![1.0, 1.0, 1.0],
    ];
    let knots_open = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let nurbs = NurbsSurface::new(
        control_points,
        weights,
        knots_open.clone(),
        knots_open,
        2,
        2,
    )
    .map_err(|e| {
        OperationError::NumericalError(format!(
            "1C2F single-patch cap NURBS construction failed: {}",
            e
        ))
    })?;
    let corner_surface = GeneralNurbsSurface { nurbs };

    let orientation = crate::operations::orientation::orient_face_for_outward_at(
        &corner_surface,
        vertex_outward,
        0.5,
        0.5,
    )
    .unwrap_or(FaceOrientation::Forward);

    // The closed-loop traversal order (`order`, computed above from the
    // same cycle chaining) also drives the boundary loop: consecutive
    // edges must share a vertex (brep-integrity requires a closed loop),
    // and `order` visits them in exactly that cycle sequence.
    let surface_id = model.surfaces.add(Box::new(corner_surface));
    let mut blend_loop = Loop::new(0, LoopType::Outer);
    for &i in &order {
        blend_loop.add_edge(rim_edges[i], forwards[i]);
    }
    let loop_id = model.loops.add(blend_loop);

    let mut face = Face::new(0, surface_id, loop_id, orientation);
    face.outer_loop = loop_id;
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);

    // Record the patch apex (collapsed `u = 1` corner) so the
    // tessellator's CF-γ.7 apex-fan path can mesh this degenerate-column
    // cap robustly (curved-CDT's UV inversion is singular at the apex).
    model.cap_apex_hint.insert(face_id, c);

    super::edge_blend_topology::file_in_shells(model, solid_id, &[face_id])?;

    Ok(vec![face_id])
}

/// Rational-quadratic Bezier controls `([P_start, T_mid, P_end],
/// [1, w_mid, 1])` for one cap rim, dispatching on its rim kind: an
/// arc via [`arc_to_rational_quadratic_controls`]; a line via its
/// straight `(start, midpoint, end)` triple with unit weights.
fn rim_rational_quadratic_controls(
    model: &BRepModel,
    edge_id: EdgeId,
    kind: super::mixed_kind_corner_cap::RimKind,
) -> OperationResult<([Point3; 3], [f64; 3])> {
    use super::mixed_kind_corner_cap::RimKind;
    let edge = model.edges.get(edge_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "rim_rational_quadratic_controls: edge {} missing",
            edge_id
        ))
    })?;
    let curve = model.curves.get(edge.curve_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "rim_rational_quadratic_controls: curve {} missing for edge {}",
            edge.curve_id, edge_id
        ))
    })?;
    match kind {
        RimKind::ArcRim => {
            let arc = curve.as_any().downcast_ref::<Arc>().ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "rim_rational_quadratic_controls: edge {} declared ArcRim is not an Arc",
                    edge_id
                ))
            })?;
            arc_to_rational_quadratic_controls(arc)
        }
        RimKind::LinearRim => {
            let line = curve.as_any().downcast_ref::<Line>().ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "rim_rational_quadratic_controls: edge {} declared LinearRim is not a Line",
                    edge_id
                ))
            })?;
            let s = line.start;
            let e = line.end;
            let mid = Point3::new(0.5 * (s.x + e.x), 0.5 * (s.y + e.y), 0.5 * (s.z + e.z));
            Ok(([s, mid, e], [1.0, 1.0, 1.0]))
        }
    }
}

/// Rebuild `arc_edge_id` as a fresh circular `Arc` on the circle
/// `(centre, axis, radius)`, spanning `p_start_new → p_end_new` on the
/// V-side (the shorter / outward-scoring sweep).
///
/// Unlike [`trim_cap_arc_in_place`] — which re-parameterises an arc
/// **on its existing circle** and so cannot move the circle — this
/// places the arc on a *different* circle (the apex-retracted V-cap
/// circle, axially displaced from the live V-level cap circle). Used
/// by the 1C2F retraction to move each fillet cap arc off the cube
/// plane onto the inner triangle. The endpoints must lie on the target
/// circle within `tolerance` (radial + axial), else the caller's
/// retracted-corner solve disagrees with the live cylinder and we
/// surface the mismatch rather than emit an off-circle arc.
#[allow(clippy::too_many_arguments)]
fn place_cap_arc_on_circle(
    model: &mut BRepModel,
    arc_edge_id: EdgeId,
    centre: Point3,
    axis: Vector3,
    radius: f64,
    p_start_new: Point3,
    p_end_new: Point3,
    vertex: Point3,
    vertex_outward: Vector3,
    tolerance: f64,
) -> OperationResult<()> {
    let edge_tolerance = {
        let edge = model.edges.get(arc_edge_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "place_cap_arc_on_circle: edge {} not found",
                arc_edge_id
            ))
        })?;
        edge.tolerance
    };

    // Frame of the target circle. `axis` is the circle normal. Align the
    // in-plane x-axis with the *start* endpoint's radial direction so the
    // rebuilt arc's `start_angle` is 0 — a canonical frame matching how
    // the kernel's other cap arcs are stored. (A frame-independent
    // x-axis leaves `start_angle` at an arbitrary value; the
    // tessellation sample-count probe is mildly start_angle-sensitive,
    // so two geometrically-identical quarter arcs could otherwise get
    // different sample counts and fail to weld at the shared seam.)
    let normal = axis;
    let start_radial = Vector3::new(
        p_start_new.x - centre.x,
        p_start_new.y - centre.y,
        p_start_new.z - centre.z,
    );
    // Project the start radial into the circle plane and normalise; fall
    // back to a generic perpendicular if the start endpoint is degenerate.
    let start_in_plane = start_radial - normal * start_radial.dot(&normal);
    let x_axis = start_in_plane
        .normalize()
        .or_else(|_| normal.perpendicular().normalize())
        .map_err(|_| {
            OperationError::InvalidGeometry(
                "place_cap_arc_on_circle: degenerate circle axis".to_string(),
            )
        })?;
    let y_axis = normal.cross(&x_axis);

    // Project + verify each endpoint lies on the circle, and recover its
    // polar angle in the frame.
    let project = |p: Point3| -> OperationResult<f64> {
        let d = Vector3::new(p.x - centre.x, p.y - centre.y, p.z - centre.z);
        let cx = d.x * x_axis.x + d.y * x_axis.y + d.z * x_axis.z;
        let cy = d.x * y_axis.x + d.y * y_axis.y + d.z * y_axis.z;
        let cz = d.x * normal.x + d.y * normal.y + d.z * normal.z;
        let radial = (cx * cx + cy * cy).sqrt();
        if (radial - radius).abs() > tolerance || cz.abs() > tolerance {
            return Err(OperationError::InvalidGeometry(format!(
                "place_cap_arc_on_circle: endpoint off target circle by \
                 radial = {:.3e}, axial = {:.3e} (tolerance = {:.3e})",
                (radial - radius).abs(),
                cz.abs(),
                tolerance
            )));
        }
        Ok(cy.atan2(cx))
    };
    let theta_start = project(p_start_new)?;
    let theta_end = project(p_end_new)?;

    // Short-way sweep, flipped to the long way if the midpoint scores
    // worse against `vertex_outward` (same V-side disambiguation as
    // `trim_cap_arc_in_place`).
    let mut sweep_short = theta_end - theta_start;
    while sweep_short > std::f64::consts::PI {
        sweep_short -= std::f64::consts::TAU;
    }
    while sweep_short <= -std::f64::consts::PI {
        sweep_short += std::f64::consts::TAU;
    }
    let sweep_long = if sweep_short >= 0.0 {
        sweep_short - std::f64::consts::TAU
    } else {
        sweep_short + std::f64::consts::TAU
    };
    let outward_score_for = |sweep: f64| -> f64 {
        let mid_angle = theta_start + 0.5 * sweep;
        let (sin_m, cos_m) = mid_angle.sin_cos();
        let mid_offset_x = radius * cos_m;
        let mid_offset_y = radius * sin_m;
        let midpoint = Point3::new(
            centre.x + mid_offset_x * x_axis.x + mid_offset_y * y_axis.x,
            centre.y + mid_offset_x * x_axis.y + mid_offset_y * y_axis.y,
            centre.z + mid_offset_x * x_axis.z + mid_offset_y * y_axis.z,
        );
        (midpoint.x - vertex.x) * vertex_outward.x
            + (midpoint.y - vertex.y) * vertex_outward.y
            + (midpoint.z - vertex.z) * vertex_outward.z
    };
    let sweep = if outward_score_for(sweep_short) >= outward_score_for(sweep_long) {
        sweep_short
    } else {
        sweep_long
    };

    // Build the fresh arc by direct struct literal (preserve the chosen
    // frame; `Arc::new` would canonicalise x_axis).
    let rebuilt = Arc {
        center: centre,
        normal,
        x_axis,
        radius,
        start_angle: theta_start,
        sweep_angle: sweep,
        range: ParameterRange::new(0.0, 1.0),
    };
    let new_curve_id = model.curves.add(Box::new(rebuilt));
    let new_start_vertex =
        model
            .vertices
            .add_or_find(p_start_new.x, p_start_new.y, p_start_new.z, tolerance);
    let new_end_vertex =
        model
            .vertices
            .add_or_find(p_end_new.x, p_end_new.y, p_end_new.z, tolerance);

    let edge_mut = model.edges.get_mut(arc_edge_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "place_cap_arc_on_circle: edge {} disappeared",
            arc_edge_id
        ))
    })?;
    edge_mut.curve_id = new_curve_id;
    edge_mut.start_vertex = new_start_vertex;
    edge_mut.end_vertex = new_end_vertex;
    edge_mut.param_range = ParameterRange::new(0.0, 1.0);
    if edge_mut.tolerance < edge_tolerance {
        edge_mut.tolerance = edge_tolerance;
    }
    edge_mut.invalidate_length_cache();
    Ok(())
}

/// CF-γ.7 — axially retract a 1C2F mixed corner's cap rims off the
/// cube-face planes, mirroring the watertight all-fillet apex
/// retraction ([`apply_triangular_nurbs_corner`]) for the mixed case.
///
/// # Why this exists
///
/// The live chamfer-first/fillet-second (1C2F) path leaves each
/// fillet's V-cap arc on the cube-face plane it bounds (e.g. the cap
/// arc of the `x = 5` fillet lies in `x = 5`). Each rim is then wanted
/// by three faces (cap + fillet + cube), which is irreducibly
/// non-manifold to excise — the cap is topologically closed yet the
/// cube faces geometrically self-overlap (the #70 / `[3, 5]` defect).
///
/// The gold-standard all-fillet 3-corner is watertight precisely
/// because it **axially retracts** each fillet V-cap arc inboard along
/// its cylinder axis to an inner apex triangle whose corners sit off
/// the cube edges; the cap rims become shared cap∧fillet only and the
/// cube faces close with straight cut edges. This helper performs the
/// same retraction for the mixed corner: two cylinder-fillet rails are
/// retracted exactly as the all-fillet case (cap-arc trim + V-terminal
/// re-anchor), and the one planar chamfer-bevel rail re-anchors to the
/// retracted triangle corners (a fresh `Line`).
///
/// # Effect
///
/// On return, the three cap-rim edges (`fillet_cap_arcs[0]`,
/// `fillet_cap_arcs[1]`, `chamfer_rim_edge`) and the four fillet
/// boundary tracks have been retrimmed so:
///
/// * `fillet_cap_arcs[0]` runs `P_12 → K_1` on `fillet_faces[0]`'s
///   apex-retracted cap circle (off every cube plane),
/// * `fillet_cap_arcs[1]` runs `P_12 → K_2` on `fillet_faces[1]`'s,
/// * `chamfer_rim_edge` is a fresh `Line` `K_1 → K_2` in the bevel
///   plane,
/// * each cube face's corner notch has cut back to the matching
///   retracted corner (the shared boundary tracks were retrimmed in
///   place, so both the fillet face and the cube face see the cut).
///
/// The cap synthesizer the caller invokes next rebuilds the cap on
/// these retracted rims (now a clean inner triangle), and the cube
/// faces close with straight cut edges via
/// [`super::edge_blend_topology::insert_cap_into_face_loop`].
///
/// Gated to 1C2F mixed corners only by its caller; pure-chamfer and
/// all-fillet corners never reach here.
///
/// Task 3B — **idempotent on already-retracted arcs**: in the
/// fillet-first ordering the first call performs the partial-corner
/// retraction ([`retract_partial_two_fillet_corner`]), so by finalize
/// time the two cap arcs already sit on the apex-retracted triangle.
/// When both arcs' endpoints match the solved `{P_12, K_i}` corners
/// within `tolerance`, the arc/track moves are skipped and only the
/// freshly-created chamfer rim (+ its bevel side tracks) is
/// re-anchored onto the same triangle.
pub(crate) fn retract_mixed_1c2f_corner(
    model: &mut BRepModel,
    vertex_pos: Point3,
    fillet_face_ids: &[FaceId; 2],
    fillet_cap_arcs: &[EdgeId; 2],
    chamfer_rim_edge: EdgeId,
    tolerance: f64,
) -> OperationResult<()> {
    use crate::operations::edge_classification::find_adjacent_faces;

    // --- 1. Locate the chamfer bevel face (the RuledSurface neighbour
    //        of the chamfer rim edge). ---------------------------------
    let bevel_face = find_adjacent_faces(model, chamfer_rim_edge)
        .into_iter()
        .find(|&fid| {
            model
                .faces
                .get(fid)
                .and_then(|f| model.surfaces.get(f.surface_id))
                .map(|s| s.type_name() == "RuledSurface")
                .unwrap_or(false)
        })
        .ok_or_else(|| {
            OperationError::InvalidGeometry(
                "retract_mixed_1c2f_corner: chamfer bevel face not found".to_string(),
            )
        })?;

    // --- 2. Solve the apex-retracted inner triangle. ------------------
    let tri = blend_graph::solve_retracted_corner_triangle(
        model,
        vertex_pos,
        bevel_face,
        *fillet_face_ids,
    )
    .map_err(|e| {
        OperationError::InvalidGeometry(format!(
            "retract_mixed_1c2f_corner: retracted-triangle solve failed: {:?}",
            e
        ))
    })?;

    // Guard add_or_find dedup collisions: the three retracted corners
    // must be pairwise separated by more than the dedup tolerance, else
    // two would collapse to one vertex and tear the cap triangle.
    let corners = [tri.p12, tri.k1, tri.k2];
    for a in 0..3 {
        for b in (a + 1)..3 {
            if (corners[a] - corners[b]).magnitude() <= tolerance {
                return Err(OperationError::InvalidGeometry(format!(
                    "retract_mixed_1c2f_corner: retracted corners {:?} and {:?} \
                     collide within tolerance {:.3e}",
                    corners[a], corners[b], tolerance
                )));
            }
        }
    }

    let outward = (vertex_pos - tri.apex).normalize().map_err(|_| {
        OperationError::InvalidGeometry(
            "retract_mixed_1c2f_corner: degenerate apex→vertex direction".to_string(),
        )
    })?;

    // --- 2b. Task 3B idempotency gate: are the arcs already on the
    //         retracted triangle? (fillet-first ordering — the first
    //         call's partial retraction already placed them.) ---------
    let endpoint_positions = |m: &BRepModel, eid: EdgeId| -> OperationResult<(Point3, Point3)> {
        let (sv, ev) = cap_arc_endpoint_vertices(m, eid)?;
        let sp = m.vertices.get_position(sv).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_mixed_1c2f_corner: vertex {} missing",
                sv
            ))
        })?;
        let ep = m.vertices.get_position(ev).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_mixed_1c2f_corner: vertex {} missing",
                ev
            ))
        })?;
        Ok((
            Point3::new(sp[0], sp[1], sp[2]),
            Point3::new(ep[0], ep[1], ep[2]),
        ))
    };
    let matches_unordered = |pair: (Point3, Point3), a: Point3, b: Point3| -> bool {
        let (s, e) = pair;
        ((s - a).magnitude() <= tolerance && (e - b).magnitude() <= tolerance)
            || ((s - b).magnitude() <= tolerance && (e - a).magnitude() <= tolerance)
    };
    let arc0_pts = endpoint_positions(model, fillet_cap_arcs[0])?;
    let arc1_pts = endpoint_positions(model, fillet_cap_arcs[1])?;
    let arc0_retracted = matches_unordered(arc0_pts, tri.p12, tri.k1);
    let arc1_retracted = matches_unordered(arc1_pts, tri.p12, tri.k2);
    if arc0_retracted != arc1_retracted {
        return Err(OperationError::InvalidGeometry(
            "retract_mixed_1c2f_corner: inconsistent retraction state — one cap arc \
             is apex-retracted and the other is not"
                .to_string(),
        ));
    }
    let already_retracted = arc0_retracted && arc1_retracted;

    if !already_retracted {
        retract_1c2f_fillet_arcs(
            model,
            vertex_pos,
            fillet_face_ids,
            fillet_cap_arcs,
            &tri,
            outward,
            tolerance,
        )?;
    }

    // --- 5. Re-anchor the chamfer-bevel rail to (K_1, K_2). -----------
    // The planar bevel has no cylinder axis to retract along; its V-end
    // re-anchors to the retracted triangle corners via the proven R1
    // move — re-anchor the rim's endpoint vertices and REPLACE the
    // cap-chord edge with a fresh `Line` K_1 → K_2 (loop-edge
    // replacement, not in-place param-retrim; the planar bevel tolerates
    // this).
    let (old_chord_start, old_chord_end) = cap_arc_endpoint_vertices(model, chamfer_rim_edge)?;
    let (new_chord_start, new_chord_end) =
        reanchor_chamfer_rim(model, chamfer_rim_edge, tri.k1, tri.k2, tolerance)?;

    // The bevel face's two side tracks (each shared with a cube face)
    // still terminate at the OLD chord endpoints. Retrim them in place
    // to the new K corners — the retracted corner lies on each straight
    // side track, so this is exact and cuts the adjacent cube-face notch
    // back to the same corner. Without it the bevel face and its two
    // cube faces stay open at the V-corner.
    if old_chord_start != new_chord_start {
        retract_boundary_tracks(
            model,
            bevel_face,
            chamfer_rim_edge,
            old_chord_start,
            new_chord_start,
        )?;
    }
    if old_chord_end != new_chord_end {
        retract_boundary_tracks(
            model,
            bevel_face,
            chamfer_rim_edge,
            old_chord_end,
            new_chord_end,
        )?;
    }

    Ok(())
}

/// The arc/track half of [`retract_mixed_1c2f_corner`]: rebuild each
/// fillet cap arc on its apex-retracted cap circle and retrim the
/// boundary tracks that shared its endpoints. Split out so the
/// idempotency gate can skip exactly this half when the first call
/// already performed the retraction.
fn retract_1c2f_fillet_arcs(
    model: &mut BRepModel,
    vertex_pos: Point3,
    fillet_face_ids: &[FaceId; 2],
    fillet_cap_arcs: &[EdgeId; 2],
    tri: &blend_graph::RetractedCornerTriangle,
    outward: Vector3,
    tolerance: f64,
) -> OperationResult<()> {
    // --- 3. Identify the shared fillet∧fillet vertex (old p12). -------
    // Each fillet cap arc has two endpoints: one shared with the OTHER
    // fillet cap arc (the un-retracted p12, → K_i after retraction) and
    // one shared with the chamfer (the un-retracted j_i, → P_12).
    let arc0_vs = cap_arc_endpoint_vertices(model, fillet_cap_arcs[0])?;
    let arc1_vs = cap_arc_endpoint_vertices(model, fillet_cap_arcs[1])?;
    let shared_pp = if arc0_vs.0 == arc1_vs.0 || arc0_vs.0 == arc1_vs.1 {
        arc0_vs.0
    } else if arc0_vs.1 == arc1_vs.0 || arc0_vs.1 == arc1_vs.1 {
        arc0_vs.1
    } else {
        return Err(OperationError::InvalidGeometry(
            "retract_mixed_1c2f_corner: fillet cap arcs share no vertex (old p12)".to_string(),
        ));
    };

    // --- 4. Retract each fillet cap arc + its two boundary tracks. ----
    // For fillet i: the endpoint == shared_pp maps to K_i; the other
    // endpoint maps to P_12. The retracted corners sit on the
    // APEX-level cap circle (centred at the foot of the apex on the
    // cylinder axis), which is axially displaced from the live V-level
    // cap arc — so we REBUILD the arc on the retracted circle (a plain
    // in-circle trim cannot move the circle axially). The rebuild
    // replaces the arc's start/end vertices via add_or_find matched to
    // the current (start, end) endpoint order so each boundary track
    // re-anchors onto the freshly deduped vertex.
    let k_for = [tri.k1, tri.k2];
    for i in 0..2 {
        let descriptor =
            extract_fillet_cylinder_descriptor(model, fillet_face_ids[i]).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_mixed_1c2f_corner: fillet face {} has no cylinder descriptor",
                    fillet_face_ids[i]
                ))
            })?;
        let axis = descriptor.axis.normalize().map_err(|_| {
            OperationError::InvalidGeometry(
                "retract_mixed_1c2f_corner: degenerate fillet axis".to_string(),
            )
        })?;
        // Apex-retracted cap-circle centre: foot of the apex on the
        // cylinder axis line.
        let w = tri.apex - descriptor.axis_origin;
        let t = w.dot(&axis);
        let centre = Point3::new(
            descriptor.axis_origin.x + t * axis.x,
            descriptor.axis_origin.y + t * axis.y,
            descriptor.axis_origin.z + t * axis.z,
        );

        let (old_start, old_end) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[i])?;
        let new_start = if old_start == shared_pp {
            k_for[i]
        } else {
            tri.p12
        };
        let new_end = if old_end == shared_pp {
            k_for[i]
        } else {
            tri.p12
        };

        place_cap_arc_on_circle(
            model,
            fillet_cap_arcs[i],
            centre,
            axis,
            descriptor.radius,
            new_start,
            new_end,
            vertex_pos,
            outward,
            tolerance,
        )?;

        let (post_start, post_end) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[i])?;
        // Re-anchor the two boundary tracks that shared the old cap-arc
        // endpoints onto the new (retracted) ones. The tracks are shared
        // with the adjacent cube faces, so retrimming them in place cuts
        // the cube-face notch back to the same retracted corner.
        if old_start != post_start {
            retract_boundary_tracks(
                model,
                fillet_face_ids[i],
                fillet_cap_arcs[i],
                old_start,
                post_start,
            )?;
        }
        if old_end != post_end {
            retract_boundary_tracks(
                model,
                fillet_face_ids[i],
                fillet_cap_arcs[i],
                old_end,
                post_end,
            )?;
        }
    }

    Ok(())
}

/// Task 3B — retract a 2C1F mixed corner's cap rims off the host-face
/// planes: one cylinder-fillet rail + two planar chamfer-bevel rails,
/// mirroring [`retract_mixed_1c2f_corner`] with the rail kinds
/// swapped.
///
/// On return the three cap-rim edges bound the apex-retracted inner
/// triangle `(A_1, A_2, Q_12)` solved by
/// [`blend_graph::solve_retracted_corner_triangle_2c1f`]:
///
/// * `fillet_cap_arc` runs `A_1 → A_2` on the fillet's apex-retracted
///   cap circle (off every host plane),
/// * `chamfer_rim_edges[i]` is a fresh `Line` `A_i → Q_12` in its
///   bevel plane,
/// * every boundary track that terminated at an old rim endpoint has
///   been retrimmed to the matching retracted corner (shared tracks,
///   so the host faces' notches close at the same points).
pub(crate) fn retract_mixed_2c1f_corner(
    model: &mut BRepModel,
    vertex_pos: Point3,
    fillet_face_id: FaceId,
    fillet_cap_arc: EdgeId,
    chamfer_rim_edges: &[EdgeId; 2],
    tolerance: f64,
) -> OperationResult<()> {
    use crate::operations::edge_classification::find_adjacent_faces;

    // --- 1. Locate each chamfer rim's bevel face (its RuledSurface
    //        neighbour). --------------------------------------------
    let mut bevel_faces: [FaceId; 2] = [0; 2];
    for (i, &rim) in chamfer_rim_edges.iter().enumerate() {
        bevel_faces[i] = find_adjacent_faces(model, rim)
            .into_iter()
            .find(|&fid| {
                model
                    .faces
                    .get(fid)
                    .and_then(|f| model.surfaces.get(f.surface_id))
                    .map(|s| s.type_name() == "RuledSurface")
                    .unwrap_or(false)
            })
            .ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_mixed_2c1f_corner: chamfer bevel face not found for rim {}",
                    rim
                ))
            })?;
    }

    // --- 2. Solve the apex-retracted inner triangle. -----------------
    let tri = blend_graph::solve_retracted_corner_triangle_2c1f(
        model,
        vertex_pos,
        bevel_faces,
        [chamfer_rim_edges[0], chamfer_rim_edges[1]],
        fillet_face_id,
    )
    .map_err(|e| {
        OperationError::InvalidGeometry(format!(
            "retract_mixed_2c1f_corner: retracted-triangle solve failed: {:?}",
            e
        ))
    })?;

    let corners = [tri.a1, tri.a2, tri.q12];
    for a in 0..3 {
        for b in (a + 1)..3 {
            if (corners[a] - corners[b]).magnitude() <= tolerance {
                return Err(OperationError::InvalidGeometry(format!(
                    "retract_mixed_2c1f_corner: retracted corners {:?} and {:?} \
                     collide within tolerance {:.3e}",
                    corners[a], corners[b], tolerance
                )));
            }
        }
    }

    let outward = (vertex_pos - tri.apex).normalize().map_err(|_| {
        OperationError::InvalidGeometry(
            "retract_mixed_2c1f_corner: degenerate apex→vertex direction".to_string(),
        )
    })?;

    // --- 2b. Task 3A idempotency gate: are the chamfer rims already
    //         on the retracted triangle? (chamfer-first ordering — the
    //         first call's partial retraction
    //         [`retract_partial_two_chamfer_corner`] already placed
    //         them.) Mirrors the 1C2F arc gate in
    //         [`retract_mixed_1c2f_corner`].
    let endpoint_positions = |m: &BRepModel, eid: EdgeId| -> OperationResult<(Point3, Point3)> {
        let (sv, ev) = cap_arc_endpoint_vertices(m, eid)?;
        let sp = m.vertices.get_position(sv).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_mixed_2c1f_corner: vertex {} missing",
                sv
            ))
        })?;
        let ep = m.vertices.get_position(ev).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_mixed_2c1f_corner: vertex {} missing",
                ev
            ))
        })?;
        Ok((
            Point3::new(sp[0], sp[1], sp[2]),
            Point3::new(ep[0], ep[1], ep[2]),
        ))
    };
    let matches_unordered = |pair: (Point3, Point3), a: Point3, b: Point3| -> bool {
        let (s, e) = pair;
        ((s - a).magnitude() <= tolerance && (e - b).magnitude() <= tolerance)
            || ((s - b).magnitude() <= tolerance && (e - a).magnitude() <= tolerance)
    };
    let rim0_pts = endpoint_positions(model, chamfer_rim_edges[0])?;
    let rim1_pts = endpoint_positions(model, chamfer_rim_edges[1])?;
    let rim0_retracted = matches_unordered(rim0_pts, tri.a1, tri.q12);
    let rim1_retracted = matches_unordered(rim1_pts, tri.a2, tri.q12);
    if rim0_retracted != rim1_retracted {
        return Err(OperationError::InvalidGeometry(
            "retract_mixed_2c1f_corner: inconsistent retraction state — one chamfer rim \
             is apex-retracted and the other is not"
                .to_string(),
        ));
    }
    let rims_already_retracted = rim0_retracted && rim1_retracted;

    let descriptor =
        extract_fillet_cylinder_descriptor(model, fillet_face_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_mixed_2c1f_corner: fillet face {} has no cylinder descriptor",
                fillet_face_id
            ))
        })?;
    let axis = descriptor.axis.normalize().map_err(|_| {
        OperationError::InvalidGeometry(
            "retract_mixed_2c1f_corner: degenerate fillet axis".to_string(),
        )
    })?;

    // --- 3. Map the arc's endpoints. Each old endpoint is the V-level
    //        junction with one chamfer rim (shared vertex); after
    //        retraction the fillet-track generator through it lands on
    //        the corner shared with the OTHER bevel (the triangle
    //        "rotates", exactly like the 1C2F shared-vertex swap).
    //
    //        Task 3A — chamfer-first ordering: the rims were already
    //        retracted by the first call, so the fresh V-level fillet
    //        arc shares NO vertex with them. Map each arc endpoint by
    //        sliding it along its cylinder ruling (the fillet axis) to
    //        the apex's axial station and snapping to the nearer
    //        retracted fillet∧bevel corner {A_1, A_2}. Exact for the
    //        equal-displacement family (the slid point IS the corner);
    //        the pre-existing d ≠ r caveat of the #72 retraction
    //        design applies unchanged.
    let rim0 = cap_arc_endpoint_vertices(model, chamfer_rim_edges[0])?;
    let rim1 = cap_arc_endpoint_vertices(model, chamfer_rim_edges[1])?;
    let (arc_start, arc_end) = cap_arc_endpoint_vertices(model, fillet_cap_arc)?;
    let (new_start_p, new_end_p) = if rims_already_retracted {
        let slide_snap = |vid: VertexId| -> OperationResult<Point3> {
            let p = model.vertices.get_position(vid).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_mixed_2c1f_corner: vertex {} missing",
                    vid
                ))
            })?;
            let p = Point3::new(p[0], p[1], p[2]);
            let s = (tri.apex - p).dot(&axis);
            let q = Point3::new(p.x + s * axis.x, p.y + s * axis.y, p.z + s * axis.z);
            Ok(if (q - tri.a1).magnitude() <= (q - tri.a2).magnitude() {
                tri.a1
            } else {
                tri.a2
            })
        };
        let ns = slide_snap(arc_start)?;
        let ne = slide_snap(arc_end)?;
        if (ns - ne).magnitude() <= tolerance {
            return Err(OperationError::InvalidGeometry(
                "retract_mixed_2c1f_corner: both fillet cap-arc endpoints snap to the \
                 same retracted corner"
                    .to_string(),
            ));
        }
        (ns, ne)
    } else {
        let map_endpoint = |v: VertexId| -> OperationResult<Point3> {
            if v == rim0.0 || v == rim0.1 {
                Ok(tri.a2)
            } else if v == rim1.0 || v == rim1.1 {
                Ok(tri.a1)
            } else {
                Err(OperationError::InvalidGeometry(format!(
                    "retract_mixed_2c1f_corner: fillet cap-arc endpoint {} shares no \
                     vertex with either chamfer rim",
                    v
                )))
            }
        };
        (map_endpoint(arc_start)?, map_endpoint(arc_end)?)
    };
    let w = tri.apex - descriptor.axis_origin;
    let t = w.dot(&axis);
    let centre = Point3::new(
        descriptor.axis_origin.x + t * axis.x,
        descriptor.axis_origin.y + t * axis.y,
        descriptor.axis_origin.z + t * axis.z,
    );

    place_cap_arc_on_circle(
        model,
        fillet_cap_arc,
        centre,
        axis,
        descriptor.radius,
        new_start_p,
        new_end_p,
        vertex_pos,
        outward,
        tolerance,
    )?;

    let (post_start, post_end) = cap_arc_endpoint_vertices(model, fillet_cap_arc)?;
    if arc_start != post_start {
        retract_boundary_tracks(model, fillet_face_id, fillet_cap_arc, arc_start, post_start)?;
    }
    if arc_end != post_end {
        retract_boundary_tracks(model, fillet_face_id, fillet_cap_arc, arc_end, post_end)?;
    }

    // --- 4. Re-anchor each chamfer-bevel rail to (A_i, Q_12). --------
    // Task 3A — skipped when the first call already retracted the
    // rims: their endpoints (and every boundary track anchored to
    // them) are already on the solved triangle, and a redundant
    // re-anchor would only churn curve ids.
    if !rims_already_retracted {
        let a_for = [tri.a1, tri.a2];
        for (i, &rim) in chamfer_rim_edges.iter().enumerate() {
            let (old_s, old_e) = cap_arc_endpoint_vertices(model, rim)?;
            let (new_s, new_e) = reanchor_chamfer_rim(model, rim, a_for[i], tri.q12, tolerance)?;
            if old_s != new_s {
                retract_boundary_tracks(model, bevel_faces[i], rim, old_s, new_s)?;
            }
            if old_e != new_e {
                retract_boundary_tracks(model, bevel_faces[i], rim, old_e, new_e)?;
            }
        }
    }

    Ok(())
}

/// Task 3B — first-call retraction of a **partial** two-fillet mixed
/// corner (fillet-first ordering, 1C2F): the opt-in first call blends
/// two of the three corner edges, leaving the third for a follow-up
/// chamfer. Without retraction the two V-cap arcs lie *in* the
/// host-face planes and the host face that lost both its corner edges
/// genuinely self-overlaps — the exact defect class the B1/fort
/// validators (correctly) reject (burndown-diag-cf.md sub-group A).
///
/// The fix retracts the two rims that exist at first-call time: each
/// cap-arc endpoint slides along its boundary-track generator (the
/// cylinder ruling through it) to the apex's axial station. The two
/// far endpoints land on the SAME point (`P_12`, the crossing of the
/// doubly-notched host face's two tracks — closing that face
/// watertight at `P_12`), and each shared-side endpoint lands on the
/// host-plane tangency point of its apex circle (`K_i`). For the
/// equal-displacement family these are exactly the corners the
/// finalize-time triangle solve reproduces, so
/// [`retract_mixed_1c2f_corner`]'s idempotency gate skips the arc
/// moves at the second call.
///
/// The corner remains deliberately open at V (faces adjacent to the
/// un-blended third edge keep boundary edges near V) — precisely the
/// boundary-edge / does-not-close / Euler forms the CF-β.4.2
/// carve-out already covers.
fn retract_partial_two_fillet_corner(
    model: &mut BRepModel,
    vertex_pos: Point3,
    fillet_face_ids: &[FaceId; 2],
    fillet_cap_arcs: &[EdgeId; 2],
    tolerance: f64,
) -> OperationResult<()> {
    let apex =
        blend_graph::solve_fillet_pair_apex(model, vertex_pos, *fillet_face_ids).map_err(|e| {
            OperationError::InvalidGeometry(format!(
                "retract_partial_two_fillet_corner: apex solve failed: {:?}",
                e
            ))
        })?;
    let outward = (vertex_pos - apex).normalize().map_err(|_| {
        OperationError::InvalidGeometry(
            "retract_partial_two_fillet_corner: degenerate apex→vertex direction".to_string(),
        )
    })?;

    for i in 0..2 {
        let descriptor =
            extract_fillet_cylinder_descriptor(model, fillet_face_ids[i]).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_partial_two_fillet_corner: fillet face {} has no cylinder descriptor",
                    fillet_face_ids[i]
                ))
            })?;
        let axis = descriptor.axis.normalize().map_err(|_| {
            OperationError::InvalidGeometry(
                "retract_partial_two_fillet_corner: degenerate fillet axis".to_string(),
            )
        })?;
        // Apex-retracted cap-circle centre: foot of the apex on the
        // cylinder axis line.
        let w = apex - descriptor.axis_origin;
        let t = w.dot(&axis);
        let centre = Point3::new(
            descriptor.axis_origin.x + t * axis.x,
            descriptor.axis_origin.y + t * axis.y,
            descriptor.axis_origin.z + t * axis.z,
        );

        let (old_start, old_end) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[i])?;
        // Slide each endpoint along the boundary-track generator
        // through it (direction = the cylinder axis) to the apex's
        // axial station. Exact: both arc endpoints of a partial
        // two-fillet corner sit on this fillet's own straight tracks,
        // which are cylinder rulings.
        let slide = |vid: VertexId| -> OperationResult<Point3> {
            let p = model.vertices.get_position(vid).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_partial_two_fillet_corner: vertex {} missing",
                    vid
                ))
            })?;
            let p = Point3::new(p[0], p[1], p[2]);
            let s = (apex - p).dot(&axis);
            Ok(Point3::new(
                p.x + s * axis.x,
                p.y + s * axis.y,
                p.z + s * axis.z,
            ))
        };
        let new_start_p = slide(old_start)?;
        let new_end_p = slide(old_end)?;

        place_cap_arc_on_circle(
            model,
            fillet_cap_arcs[i],
            centre,
            axis,
            descriptor.radius,
            new_start_p,
            new_end_p,
            vertex_pos,
            outward,
            tolerance,
        )?;

        let (post_start, post_end) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[i])?;
        if old_start != post_start {
            retract_boundary_tracks(
                model,
                fillet_face_ids[i],
                fillet_cap_arcs[i],
                old_start,
                post_start,
            )?;
        }
        if old_end != post_end {
            retract_boundary_tracks(
                model,
                fillet_face_ids[i],
                fillet_cap_arcs[i],
                old_end,
                post_end,
            )?;
        }
    }

    // Honesty guard: the two far endpoints must have merged into one
    // shared P_12 vertex — that is what closes the doubly-notched host
    // face. If they didn't dedup, the retraction solved two different
    // stations and the state would still be dishonest.
    let (s0, e0) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[0])?;
    let (s1, e1) = cap_arc_endpoint_vertices(model, fillet_cap_arcs[1])?;
    let shares_vertex = s0 == s1 || s0 == e1 || e0 == s1 || e0 == e1;
    if !shares_vertex {
        return Err(OperationError::InvalidGeometry(
            "retract_partial_two_fillet_corner: retracted cap arcs share no P_12 vertex \
             — apex stations disagree"
                .to_string(),
        ));
    }

    Ok(())
}

/// Task 3A — first-call retraction of a **partial** two-chamfer mixed
/// corner (chamfer-first ordering, 2C1F): the opt-in first call blends
/// two of the three corner edges, leaving the third for a follow-up
/// fillet. The mirror of [`retract_partial_two_fillet_corner`] with
/// the rail kinds swapped (burndown-diag-cf.md sub-group A).
///
/// Un-retracted, each chamfer's V-side cap rim is a `Line` lying *in*
/// the plane of the host face that lost both its corner edges, and
/// that face's boundary chain is left open between the two rims' track
/// endpoints — the loop-walk / same-orientation defects the B1/fort
/// validators (correctly) reject at the first call.
///
/// The fix retracts the two rims that exist at first-call time: each
/// rim endpoint slides along its bevel's *spine* (the intersection
/// line of the two offset host planes — the direction of every
/// boundary track of that bevel, so the slide stays on the tracks) to
/// the apex's axial station, where the apex is the least-squares
/// concurrent point of the two chamfer spines
/// ([`blend_graph::solve_chamfer_pair_apex`]). The two far endpoints
/// land on the SAME point (`Q_12`, the crossing of the doubly-notched
/// host face's two tracks — closing that face watertight), and each
/// shared-side endpoint lands on the surviving-host-plane corner of
/// its retracted rim (`A_i`). For the equal-displacement family these
/// are exactly the corners the finalize-time
/// [`blend_graph::solve_retracted_corner_triangle_2c1f`] reproduces,
/// so [`retract_mixed_2c1f_corner`]'s idempotency gate skips the rim
/// moves at the second call.
///
/// The corner remains deliberately open at V (faces adjacent to the
/// un-blended third edge keep boundary edges near V) — precisely the
/// boundary-edge / does-not-close / Euler forms the CF-β.4.2
/// carve-out already covers.
pub(crate) fn retract_partial_two_chamfer_corner(
    model: &mut BRepModel,
    chamfer_rim_edges: &[EdgeId; 2],
    tolerance: f64,
) -> OperationResult<()> {
    use crate::operations::edge_classification::find_adjacent_faces;

    // Locate each rim's bevel face (its RuledSurface neighbour) —
    // same discovery as `retract_mixed_2c1f_corner` step 1.
    let mut bevel_faces: [FaceId; 2] = [0; 2];
    for (i, &rim) in chamfer_rim_edges.iter().enumerate() {
        bevel_faces[i] = find_adjacent_faces(model, rim)
            .into_iter()
            .find(|&fid| {
                model
                    .faces
                    .get(fid)
                    .and_then(|f| model.surfaces.get(f.surface_id))
                    .map(|s| s.type_name() == "RuledSurface")
                    .unwrap_or(false)
            })
            .ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_partial_two_chamfer_corner: chamfer bevel face not found \
                     for rim {}",
                    rim
                ))
            })?;
    }

    let (apex, spines) = blend_graph::solve_chamfer_pair_apex(
        model,
        bevel_faces,
        [chamfer_rim_edges[0], chamfer_rim_edges[1]],
    )
    .map_err(|e| {
        OperationError::InvalidGeometry(format!(
            "retract_partial_two_chamfer_corner: apex solve failed: {:?}",
            e
        ))
    })?;

    for i in 0..2 {
        let (_, spine_dir) = spines[i];
        let (old_start, old_end) = cap_arc_endpoint_vertices(model, chamfer_rim_edges[i])?;
        // Slide each endpoint along its bevel's spine direction to the
        // apex's axial station. Exact: both rim endpoints of a partial
        // two-chamfer corner sit on this bevel's own straight boundary
        // tracks, which run parallel to the spine.
        let slide = |vid: VertexId| -> OperationResult<Point3> {
            let p = model.vertices.get_position(vid).ok_or_else(|| {
                OperationError::InvalidGeometry(format!(
                    "retract_partial_two_chamfer_corner: vertex {} missing",
                    vid
                ))
            })?;
            let p = Point3::new(p[0], p[1], p[2]);
            let s = (apex - p).dot(&spine_dir);
            Ok(Point3::new(
                p.x + s * spine_dir.x,
                p.y + s * spine_dir.y,
                p.z + s * spine_dir.z,
            ))
        };
        let new_start_p = slide(old_start)?;
        let new_end_p = slide(old_end)?;

        let (new_start, new_end) = reanchor_chamfer_rim(
            model,
            chamfer_rim_edges[i],
            new_start_p,
            new_end_p,
            tolerance,
        )?;
        if old_start != new_start {
            retract_boundary_tracks(
                model,
                bevel_faces[i],
                chamfer_rim_edges[i],
                old_start,
                new_start,
            )?;
        }
        if old_end != new_end {
            retract_boundary_tracks(
                model,
                bevel_faces[i],
                chamfer_rim_edges[i],
                old_end,
                new_end,
            )?;
        }
    }

    // Honesty guard: the two far endpoints must have merged into one
    // shared Q_12 vertex — that is what closes the doubly-notched host
    // face. If they didn't dedup, the retraction solved two different
    // stations and the state would still be dishonest.
    let (s0, e0) = cap_arc_endpoint_vertices(model, chamfer_rim_edges[0])?;
    let (s1, e1) = cap_arc_endpoint_vertices(model, chamfer_rim_edges[1])?;
    let shares_vertex = s0 == s1 || s0 == e1 || e0 == s1 || e0 == e1;
    if !shares_vertex {
        return Err(OperationError::InvalidGeometry(
            "retract_partial_two_chamfer_corner: retracted cap rims share no Q_12 vertex \
             — apex stations disagree"
                .to_string(),
        ));
    }

    Ok(())
}

/// The (start, end) endpoint vertex ids of `edge_id`.
fn cap_arc_endpoint_vertices(
    model: &BRepModel,
    edge_id: EdgeId,
) -> OperationResult<(VertexId, VertexId)> {
    let e = model.edges.get(edge_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "retract_mixed_1c2f_corner: edge {} missing",
            edge_id
        ))
    })?;
    Ok((e.start_vertex, e.end_vertex))
}

/// Retrim every boundary track of `fillet_face_id` (any non-cap-arc
/// loop edge whose endpoint is `old_vertex`) so it terminates at
/// `new_vertex` instead, shortening the track's parameter window in
/// place so the underlying curve geometry — and therefore the shared
/// adjacent cube face's boundary — is preserved.
///
/// The retracted corner lies **on** each straight boundary track's
/// curve (the inner-triangle corners are the points where the
/// apex-retracted cap circle meets the cube-face plane the track lives
/// in), so projecting it onto the curve and clamping the parameter
/// range is exact. Because the track edge is shared between the fillet
/// face and the adjacent cube face, this single retrim cuts the cube
/// face's corner notch back to the same point — no separate cube-face
/// edit is needed for the tracks.
fn retract_boundary_tracks(
    model: &mut BRepModel,
    fillet_face_id: FaceId,
    cap_arc_edge: EdgeId,
    old_vertex: VertexId,
    new_vertex: VertexId,
) -> OperationResult<()> {
    let face = model.faces.get(fillet_face_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "retract_boundary_tracks: face {} missing",
            fillet_face_id
        ))
    })?;
    let loop_ref = model.loops.get(face.outer_loop).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "retract_boundary_tracks: loop for face {} missing",
            fillet_face_id
        ))
    })?;
    let edge_ids: Vec<EdgeId> = loop_ref.edges.clone();

    let new_pos = model.vertices.get_position(new_vertex).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "retract_boundary_tracks: new vertex {} missing",
            new_vertex
        ))
    })?;
    let new_point = Point3::new(new_pos[0], new_pos[1], new_pos[2]);

    for edge_id in edge_ids {
        if edge_id == cap_arc_edge {
            continue; // the cap arc is handled by its own arc rebuild
        }
        let (far_vertex, replaces_start) = {
            let edge = match model.edges.get(edge_id) {
                Some(e) => e,
                None => continue,
            };
            let rs = edge.start_vertex == old_vertex;
            let re = edge.end_vertex == old_vertex;
            if !rs && !re {
                continue;
            }
            // The far end (the one we keep) anchors the rebuilt straight
            // segment.
            let far = if rs {
                edge.end_vertex
            } else {
                edge.start_vertex
            };
            (far, rs)
        };

        let far_pos = model.vertices.get_position(far_vertex).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_boundary_tracks: far vertex {} missing",
                far_vertex
            ))
        })?;
        let far_point = Point3::new(far_pos[0], far_pos[1], far_pos[2]);

        // Each boundary track at the corner is a straight cylinder
        // generator / cube-face edge: the retracted corner lies on it,
        // so replacing the segment with a fresh `Line(far → corner)` is
        // exact AND welds bit-exactly with the adjacent cube face (both
        // faces consume the same edge via the canonical sample cache).
        // A loop-edge replacement (vs an in-place NURBS param-retrim)
        // avoids any param/geometry drift along the shared seam.
        let (line_start, line_end) = if replaces_start {
            (new_point, far_point)
        } else {
            (far_point, new_point)
        };
        let new_curve_id = model.curves.add(Box::new(Line::new(line_start, line_end)));

        let edge_mut = model.edges.get_mut(edge_id).ok_or_else(|| {
            OperationError::InvalidGeometry(format!(
                "retract_boundary_tracks: edge {} disappeared",
                edge_id
            ))
        })?;
        edge_mut.curve_id = new_curve_id;
        if replaces_start {
            edge_mut.start_vertex = new_vertex;
        } else {
            edge_mut.end_vertex = new_vertex;
        }
        edge_mut.param_range = ParameterRange::new(0.0, 1.0);
        edge_mut.invalidate_length_cache();
    }
    Ok(())
}

/// Re-anchor the chamfer cap-rim edge to the retracted corners
/// `(k1, k2)` and replace its curve with a fresh `Line`.
///
/// The R1 move (Stage 0): the planar chamfer bevel tolerates a
/// loop-edge replacement of its V-end chord (vs an in-place param
/// retrim), because its surface is planar and the rebuilt chord still
/// lies in the bevel plane. The new endpoint vertices are deduped via
/// `add_or_find` so they coincide with the fillet cap arcs' retracted
/// endpoints (`k1` shared with `fillet_cap_arcs[0]`, `k2` with
/// `fillet_cap_arcs[1]`), closing the cap triangle.
fn reanchor_chamfer_rim(
    model: &mut BRepModel,
    chamfer_rim_edge: EdgeId,
    k1: Point3,
    k2: Point3,
    tolerance: f64,
) -> OperationResult<(VertexId, VertexId)> {
    let (old_start, old_end) = cap_arc_endpoint_vertices(model, chamfer_rim_edge)?;
    let start_pos = model.vertices.get_position(old_start).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "reanchor_chamfer_rim: start vertex {} missing",
            old_start
        ))
    })?;
    let start_point = Point3::new(start_pos[0], start_pos[1], start_pos[2]);

    // Map the rim's start endpoint to whichever retracted chamfer
    // corner (k1 / k2) it is nearer; the end endpoint takes the other.
    // Returning the new vertices in (start, end) order lets the caller
    // map each OLD chord endpoint onto the matching bevel side track.
    let d_k1 = (start_point - k1).magnitude();
    let d_k2 = (start_point - k2).magnitude();
    let (new_start_p, new_end_p) = if d_k1 <= d_k2 { (k1, k2) } else { (k2, k1) };

    let new_start_v =
        model
            .vertices
            .add_or_find(new_start_p.x, new_start_p.y, new_start_p.z, tolerance);
    let new_end_v = model
        .vertices
        .add_or_find(new_end_p.x, new_end_p.y, new_end_p.z, tolerance);

    let new_curve_id = model
        .curves
        .add(Box::new(Line::new(new_start_p, new_end_p)));

    let edge_mut = model.edges.get_mut(chamfer_rim_edge).ok_or_else(|| {
        OperationError::InvalidGeometry(format!(
            "reanchor_chamfer_rim: edge {} disappeared",
            chamfer_rim_edge
        ))
    })?;
    edge_mut.curve_id = new_curve_id;
    edge_mut.start_vertex = new_start_v;
    edge_mut.end_vertex = new_end_v;
    edge_mut.param_range = ParameterRange::new(0.0, 1.0);
    edge_mut.invalidate_length_cache();
    let _ = old_end;
    Ok((new_start_v, new_end_v))
}

/// Rational-quadratic Bezier control net + weights for the arc
/// `arc`. Piegl-Tiller §7.5 eq. 7.31.
///
/// Returns `([P_start, T_mid, P_end], [1.0, cos(half_sweep), 1.0])`.
/// `T_mid` is the intersection of the two end-tangents — placed at
/// `C + (r / cos(half_sweep)) · (cos(α+θ/2) · x_axis + sin(α+θ/2) ·
/// y_axis)`. The resulting rational quadratic reproduces the arc
/// *exactly* on its parameter domain (not an approximation).
///
/// **Precondition**: `|arc.sweep_angle| < π`. For sweeps that meet or
/// exceed a half-circle the weight `cos(θ/2)` vanishes and `T_mid`
/// diverges; the arc must be split into multiple rational-quadratic
/// segments first. F5-β cap arcs always satisfy this — they start as
/// quarter-arcs (sweep ≤ π/2) and trim can only shrink them — so the
/// helper guards instead of splitting. Callers see
/// `Err(OperationError::InvalidGeometry)` when the precondition
/// fails.
fn arc_to_rational_quadratic_controls(arc: &Arc) -> OperationResult<([Point3; 3], [f64; 3])> {
    let sweep = arc.sweep_angle;
    if !sweep.is_finite() || sweep.abs() >= std::f64::consts::PI {
        return Err(OperationError::InvalidGeometry(format!(
            "arc_to_rational_quadratic_controls: sweep_angle = {:.6} rad must \
             satisfy 0 < |sweep| < π for a single rational-quadratic segment",
            sweep
        )));
    }
    let half = 0.5 * sweep;
    let w_mid = half.cos();
    if w_mid <= 0.0 {
        return Err(OperationError::InvalidGeometry(format!(
            "arc_to_rational_quadratic_controls: weight cos(sweep/2) = {:.3e} \
             is non-positive — arc sweep crosses ±π singularity",
            w_mid
        )));
    }

    let center = arc.center;
    let x_axis = arc.x_axis;
    let y_axis = arc.normal.cross(&arc.x_axis);
    let radius = arc.radius;

    let alpha = arc.start_angle;
    let beta = alpha + sweep;
    let theta_mid = alpha + half;

    let (sin_a, cos_a) = alpha.sin_cos();
    let (sin_b, cos_b) = beta.sin_cos();
    let (sin_m, cos_m) = theta_mid.sin_cos();

    // P_start, P_end exactly on the circle.
    let p_start = Point3::new(
        center.x + radius * (cos_a * x_axis.x + sin_a * y_axis.x),
        center.y + radius * (cos_a * x_axis.y + sin_a * y_axis.y),
        center.z + radius * (cos_a * x_axis.z + sin_a * y_axis.z),
    );
    let p_end = Point3::new(
        center.x + radius * (cos_b * x_axis.x + sin_b * y_axis.x),
        center.y + radius * (cos_b * x_axis.y + sin_b * y_axis.y),
        center.z + radius * (cos_b * x_axis.z + sin_b * y_axis.z),
    );
    // T_mid = C + (r / w_mid) · (cos(mid)·x + sin(mid)·y).
    let r_over_w = radius / w_mid;
    let t_mid = Point3::new(
        center.x + r_over_w * (cos_m * x_axis.x + sin_m * y_axis.x),
        center.y + r_over_w * (cos_m * x_axis.y + sin_m * y_axis.y),
        center.z + r_over_w * (cos_m * x_axis.z + sin_m * y_axis.z),
    );
    Ok(([p_start, t_mid, p_end], [1.0, w_mid, 1.0]))
}

// `gather_vertex_blend_context` and `create_vertex_blend` were the
// pre-F5-α scaffolding for the standalone `fillet_vertices` public
// API. F5-α moves corner emission inline into `fillet_edges` via
// `create_fillet_transitions` walking the BlendGraph, so the
// standalone API and both helpers are gone. The surgery they
// performed survives, factored as `apply_apex_sphere_corner` above
// and the unchanged `find_cap_arc_edge_at_vertex` /
// `verify_cap_arcs_form_closed_triangle` /
// `compute_concurrent_axes_center` helpers above.

/// Look up `edge_id` in `face_id`'s outer + inner loops and return the
/// orientation sign (+1.0 if the edge appears forward in the loop,
/// -1.0 if backward). `None` if the edge is not present in any of the
/// face's loops — that indicates a topology bug upstream.
///
/// Used to project the edge curve's parameter-direction tangent into
/// the loop-traversal direction of `face_id`. The signed dihedral
/// returned by `robust_face_angle` is only a geometric invariant
/// (positive ⇒ convex, negative ⇒ concave) when the tangent it sees
/// is the loop tangent of one of the two adjacent faces. The raw
/// curve tangent flips sign across edges that happen to be
/// parameterized against face1's CCW loop, so a classifier built on
/// `angle.signum()` with the curve tangent is wrong for ~half of
/// edges in any given solid.
pub(crate) fn edge_orientation_in_face(
    model: &BRepModel,
    face_id: FaceId,
    edge_id: EdgeId,
) -> Option<f64> {
    let face = model.faces.get(face_id)?;
    for loop_id in face.all_loops() {
        let lp = model.loops.get(loop_id)?;
        for (i, &eid) in lp.edges.iter().enumerate() {
            if eid == edge_id {
                return Some(if lp.orientations[i] { 1.0 } else { -1.0 });
            }
        }
    }
    None
}

/// Pure sign-counting kernel for inflection detection.
///
/// Returns `true` iff `signs` contains at least one entry strictly
/// greater than `+threshold` AND at least one entry strictly less
/// than `-threshold`. Entries with `|s| <= threshold` are treated as
/// indeterminate (numerical noise near zero) and never contribute to
/// classification.
///
/// Factored out so the sign-flip logic can be unit-tested independent
/// of the BRep geometry machinery that feeds it.
fn signs_indicate_inflection(signs: &[f64], threshold: f64) -> bool {
    let has_pos = signs.iter().any(|&s| s > threshold);
    let has_neg = signs.iter().any(|&s| s < -threshold);
    has_pos && has_neg
}

/// Detect a dihedral-sign inflection along `edge_id` between
/// `face1_id` and `face2_id` (Task #98 slice 1).
///
/// Samples the signed dihedral at `sample_count` parameter values
/// uniformly spaced over `[0, 1]` and asks `signs_indicate_inflection`
/// whether the resulting sign vector flips. The angle at each sample
/// is computed the same way `compute_rolling_ball_positions` computes
/// its midpoint angle — surface normals projected at the edge point,
/// edge tangent rotated into `face1`'s loop direction, fed through
/// `robust_face_angle`. The sign-flip threshold is `0.05 rad ≈ 2.86°`,
/// well below the existing near-tangent gate's `0.1 rad ≈ 5.73°`,
/// so an edge whose dihedral straddles zero by more than the noise
/// floor is classified as inflection.
///
/// The current rolling-ball pipeline classifies an edge as convex or
/// concave based on a *single* midpoint sample of the dihedral and
/// commits the ball offset to that side for the whole edge. An
/// inflection edge — convex at one end, concave at the other — fed
/// to this pipeline produces a blend surface that caves outward on
/// the convex segment and inward on the concave segment, meeting in
/// a singular self-intersecting fold at the inflection parameter.
/// Slice 1 detects this case and rejects it with a clear diagnostic;
/// slice 2 will split the edge at the inflection parameter and
/// fillet each sub-segment with its sign-appropriate orientation.
fn detect_dihedral_inflection(
    model: &BRepModel,
    edge: &Edge,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    sample_count: usize,
) -> OperationResult<bool> {
    // Need ≥ 2 distinct parameter samples to spot a sign change.
    // Caller passes 11 by default; clamp defensively here so an
    // accidental 0 or 1 just no-ops to "no inflection found".
    if sample_count < 2 {
        return Ok(false);
    }

    // The face/surface stores are still consulted here only for the
    // existence check — actual normal evaluation goes through
    // `get_face_oriented_normal` which re-fetches both per call so
    // it can apply the face's orientation sign.
    let _ = model
        .faces
        .get(face1_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {} missing", face1_id)))?;
    let _ = model
        .faces
        .get(face2_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {} missing", face2_id)))?;
    // Fix A: a single per-edge tangent handedness, derived from face1's
    // outward normal + interior geometry at the midpoint rather than the
    // (Difference-stale) loop flag. The per-sample raw tangent below is
    // multiplied by this constant sign exactly as it previously was by the
    // loop flag. See `edge_classification::geometry_loop_tangent_sign`.
    let edge_midpoint = edge.evaluate(0.5, &model.curves)?;
    let face1_mid_normal = get_face_oriented_normal(model, face1_id, &edge_midpoint)?;
    let face1_loop_sign = crate::operations::edge_classification::geometry_loop_tangent_sign(
        model,
        edge_id,
        face1_id,
        &face1_mid_normal,
        &edge_midpoint,
    )?;

    let tol = Tolerance::default();
    let mut signs = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        // Uniform sweep across the parameter interval: t = i / (n-1).
        let t = i as f64 / (sample_count - 1) as f64;
        let p = edge.evaluate(t, &model.curves)?;
        let n1 = get_face_oriented_normal(model, face1_id, &p)?;
        let n2 = get_face_oriented_normal(model, face2_id, &p)?;
        let tangent = edge.tangent_at(t, &model.curves)? * face1_loop_sign;
        let angle = robust_face_angle(&n1, &n2, &tangent, &tol)?;
        signs.push(angle);
    }

    // 0.05 rad (~2.86°) noise floor — below the near-tangent gate's
    // 0.1 rad but well above floating-point noise on the angle
    // computation. Edges that straddle zero by less than this are
    // treated as "effectively tangent at that sample" and skipped
    // rather than being miscounted as a sign flip.
    Ok(signs_indicate_inflection(&signs, 0.05))
}

/// Data for rolling ball fillet computation
struct RollingBallData {
    /// Center positions of rolling ball along edge
    centers: Vec<Point3>,
    /// Contact points on first face
    contacts1: Vec<Point3>,
    /// Contact points on second face
    contacts2: Vec<Point3>,
    /// Parameter values along edge
    parameters: Vec<f64>,
    /// Radius at each position
    radii: Vec<f64>,
}

/// Convert a F3-α [`SpineRail`](super::spine_solver::SpineRail) into the
/// legacy [`RollingBallData`] shape so the existing downstream pipeline
/// (the blend surface, the trim curves, the caps) consumes analytic-arm output without modification.
///
/// This is the parallel-deployment bridge: F3-α produces a richer
/// `SpineRail` (with explicit `solver_kind` + spine/rail curves), but
/// the downstream code still reads sample arrays. F3-δ will replace
/// the downstream readers with `SpineRail` consumers directly and
/// delete this converter.
fn rolling_ball_data_from_spine_rail(
    spine_rail: &super::spine_solver::SpineRail,
) -> RollingBallData {
    let n = spine_rail.samples.len();
    let mut data = RollingBallData {
        centers: Vec::with_capacity(n),
        contacts1: Vec::with_capacity(n),
        contacts2: Vec::with_capacity(n),
        parameters: Vec::with_capacity(n),
        radii: Vec::with_capacity(n),
    };
    for s in &spine_rail.samples {
        data.parameters.push(s.edge_parameter);
        data.radii.push(s.radius);
        data.centers.push(s.center);
        data.contacts1.push(s.contact_a);
        data.contacts2.push(s.contact_b);
    }
    data
}

/// Get the face's outward-oriented surface normal at a 3D point.
///
/// Half the faces of any solid have `FaceOrientation::Backward` —
/// the kernel records the surface's parametric normal (from `du × dv`)
/// and a per-face sign that says "this face flips it" so the *outward*
/// normal is consistent across the solid. `Face::normal_at(u, v, …)`
/// applies that flip; this helper does the same for code that has a
/// `Point3` rather than `(u, v)`.
///
/// Every fillet path that computes a signed dihedral or a rolling-ball
/// bisector relies on **outward** normals — calling
/// `robust_surface_normal` directly on the raw surface was a latent
/// bug that silently produced correct fillets for the half of faces
/// whose orientation happens to be `Forward` and concave-flipped
/// fillets for the other half. The user-visible symptom was "one edge
/// fillets convex, the next is concave" on a freshly extruded box.
pub(crate) fn get_face_oriented_normal(
    model: &BRepModel,
    face_id: FaceId,
    point: &Point3,
) -> OperationResult<Vector3> {
    let face = model
        .faces
        .get(face_id)
        .ok_or_else(|| OperationError::InvalidGeometry(format!("Face {} not found", face_id)))?;
    let surface = model.surfaces.get(face.surface_id).ok_or_else(|| {
        OperationError::InvalidGeometry(format!("Surface {} not found", face.surface_id))
    })?;
    let tolerance = &Tolerance::default();
    // Seed the Newton projection from the surface's analytic footpoint
    // (`closest_point`) rather than a hardcoded (0.5,0.5). For a Plane the
    // footpoint is exact, so planar callers are byte-identical; for a periodic
    // surface (Cylinder/Cone/Sphere) the fixed seed left the far side of the
    // parametric domain basin-trapped — the query point at u=π converged to a
    // ~180°-flipped normal, stamping a co-circular bore-rim arc as false
    // concave. The analytic seed lands Newton in the correct basin. If the
    // analytic solve fails, fall back to the previous fixed seed.
    let seed = surface
        .closest_point(point, *tolerance)
        .unwrap_or((0.5, 0.5));
    let (u, v) = project_point_to_surface(point, surface, seed, tolerance, 100)?;
    let normal = robust_surface_normal(surface, u, v, tolerance).map_err(|e| {
        OperationError::NumericalError(format!("Surface normal evaluation failed: {:?}", e))
    })?;
    Ok(normal * face.orientation.sign())
}

/// F4-α — carrier-driven blend surface construction.
///
/// Route the [`BlendSurfaceCarrier`] derived from the
/// [`super::spine_solver::SpineRail`] to the appropriate surface
/// constructor.
///
/// * **F4-α.1** landed the carrier enum + dispatch table.
/// * **F4-α.2** (this version) splits the dispatch by both the
///   carrier *and* the underlying [`SolverKind`]: analytic arms route
///   through `*::from_analytic_kpart` constructors that consume the
///   spine solver's analytic-exact curves directly (no 20-sample
///   frame derivation, no 3-point circumscribed-circle estimate),
///   mirroring OCCT's `ChFiKPart_ComputeData` shape. The marching arm
///   and any analytic case whose face surfaces fail to downcast fall
///   back to the legacy sample-based constructors.
///
/// The dispatcher reads supporting-face analytic data
/// (`Plane.normal`, `Cylinder.axis/radius`, `Sphere.center/radius`)
/// directly from `model.surfaces`, then computes:
///
/// * Toroidal `major_radius` — taken from the spine [`Arc`]'s exact
///   `radius` field when the spine downcasts, cross-checked against
///   `r_cyl ± r_fillet` (plane/cylinder) or the closed-form
///   `√(R² − d² + 2r(R + d))` (plane/sphere). A discrepancy beyond
///   `2·tolerance.distance()` is a spine-solver bug; we fall back to
///   the legacy sample-based constructor and let downstream
///   verification flag the inconsistency rather than silently
///   building a wrong-radius torus.
/// * Toroidal `angle_bounds` — `(0, π − |dihedral|)` for convex,
///   `(0, |dihedral|)` for concave, with the dihedral re-derived from
///   the supporting face normals at the edge midpoint.
fn create_blend_surface_for_carrier(
    carrier: super::blend_surface_carrier::BlendSurfaceCarrier,
    spine_rail: &super::spine_solver::SpineRail,
    data: &RollingBallData,
    model: &BRepModel,
    face_a_id: FaceId,
    face_b_id: FaceId,
) -> OperationResult<Box<dyn Surface>> {
    use super::blend_surface_carrier::BlendSurfaceCarrier;
    use super::spine_solver::SolverKind;

    match carrier {
        BlendSurfaceCarrier::Cylindrical => match spine_rail.solver_kind {
            SolverKind::AnalyticPlanePlane | SolverKind::AnalyticParallelWalls => {
                build_cylindrical_kpart_from_spine(spine_rail, data)
            }
            _ => create_cylindrical_fillet_surface(data),
        },
        BlendSurfaceCarrier::Toroidal => match spine_rail.solver_kind {
            SolverKind::AnalyticPlaneCylinder => {
                build_toroidal_kpart_plane_cylinder(spine_rail, data, model, face_a_id, face_b_id)
            }
            SolverKind::AnalyticPlaneSphere => {
                build_toroidal_kpart_plane_sphere(spine_rail, data, model, face_a_id, face_b_id)
            }
            _ => create_toroidal_fillet_surface(data),
        },
        BlendSurfaceCarrier::GeneralNurbs => create_nurbs_fillet_surface(data),
    }
}

/// F4-α.2 — cylindrical kpart construction for the analytic plane/
/// plane and parallel-wall arms.
///
/// Clones the spine_rail's analytic-exact curves (a [`Line`] for both
/// arms in the constant-radius case) and feeds them to
/// [`CylindricalFillet::from_analytic_kpart`]. That constructor reads
/// the (z, x, y) frame once at the spine midpoint rather than 20×.
///
/// If any of the curve clones or the radius is malformed the
/// dispatcher falls back to the legacy sample-based path. The fall-
/// back path is observably distinguishable in tests via the
/// `axis_field`/`frame_x_field` length (2 for kpart, 20 for legacy);
/// the integration suite asserts the kpart path is taken for the
/// analytic test models.
fn build_cylindrical_kpart_from_spine(
    spine_rail: &super::spine_solver::SpineRail,
    data: &RollingBallData,
) -> OperationResult<Box<dyn Surface>> {
    let radius = match data.radii.first() {
        Some(&r) if r > 0.0 => r,
        _ => return create_cylindrical_fillet_surface(data),
    };
    let spine = spine_rail.spine.clone_box();
    let contact1 = spine_rail.rail_a.clone_box();
    let contact2 = spine_rail.rail_b.clone_box();
    match CylindricalFillet::from_analytic_kpart(spine, radius, contact1, contact2) {
        Ok(fillet) => Ok(Box::new(fillet)),
        Err(_) => create_cylindrical_fillet_surface(data),
    }
}

/// F4-α.2 — toroidal kpart construction for the analytic plane/
/// cylinder arm.
///
/// Reads the supporting [`Cylinder`] surface from the model, extracts
/// the spine [`crate::primitives::curve::Arc`] descriptor, and
/// validates that the spine arc's radius matches the closed-form
/// `r_cyl ± r_fillet` value to within `2·tolerance`. The closed-form
/// value (computed from the spine midpoint's signed offset from the
/// cylinder axis) is used as the torus major radius — this is exact
/// to f64 precision and decoupled from the spine fit's sample density.
///
/// `angle_bounds` is recovered from the spine arc's `sweep_angle`
/// (always (0, π/2) for a 90° dihedral, generalised here so that
/// non-perpendicular plane/cylinder cases route through the same
/// kpart entry point). Falls back to the legacy 3-point sampling
/// constructor on any downcast / inconsistency.
fn build_toroidal_kpart_plane_cylinder(
    spine_rail: &super::spine_solver::SpineRail,
    data: &RollingBallData,
    model: &BRepModel,
    face_a_id: FaceId,
    face_b_id: FaceId,
) -> OperationResult<Box<dyn Surface>> {
    use crate::primitives::curve::Arc;

    let fillet_radius = match data.radii.first() {
        Some(&r) if r > 0.0 => r,
        _ => return create_toroidal_fillet_surface(data),
    };

    // Locate the cylinder face. Either of face_a/face_b can carry it.
    let cylinder = match read_cylinder_face(model, face_a_id, face_b_id) {
        Some(cyl) => cyl,
        None => return create_toroidal_fillet_surface(data),
    };

    // Major radius read from the spine arc's analytic descriptor when
    // available, cross-checked against `|r_cyl ± r_fillet|` via the
    // signed distance from spine midpoint to cylinder axis.
    let spine_arc = spine_rail.spine.as_any().downcast_ref::<Arc>();
    let spine_mid = match spine_rail.spine.evaluate(0.5) {
        Ok(p) => p.position,
        Err(_) => return create_toroidal_fillet_surface(data),
    };
    let offset = spine_mid - cylinder.origin;
    let axial = offset.dot(&cylinder.axis);
    let radial_vec = offset - cylinder.axis * axial;
    let major_radius_from_axis = radial_vec.magnitude();
    let major_radius = match spine_arc {
        Some(arc) => {
            // Cross-check: spine arc radius and the cylinder-axis
            // distance must agree to ~tolerance. They are the same
            // geometric quantity computed two ways.
            let drift = (arc.radius - major_radius_from_axis).abs();
            let tol = 1e-6_f64.max(arc.radius * 1e-9);
            if drift > tol {
                // Spine solver and cylinder geometry disagree — bail
                // to legacy path so the inconsistency surfaces in
                // sew/verify rather than as a wrong-radius torus.
                return create_toroidal_fillet_surface(data);
            }
            arc.radius
        }
        None => major_radius_from_axis,
    };
    if major_radius <= 0.0 || !major_radius.is_finite() {
        return create_toroidal_fillet_surface(data);
    }

    // Angle bounds. For the standard 90° dihedral the rolling-ball
    // sweep is exactly π/2; non-perpendicular plane/cylinder cases
    // still route through the same analytic arm, so honour the spine
    // arc's `sweep_angle` when readable, otherwise default to π/2.
    let angle_bounds = match spine_arc {
        Some(arc) if arc.sweep_angle > 0.0 && arc.sweep_angle.is_finite() => {
            (0.0, std::f64::consts::FRAC_PI_2.min(arc.sweep_angle.abs()))
        }
        _ => (0.0, std::f64::consts::FRAC_PI_2),
    };

    let center_curve = spine_rail.spine.clone_box();
    let contact1 = spine_rail.rail_a.clone_box();
    let contact2 = spine_rail.rail_b.clone_box();
    match ToroidalFillet::from_analytic_kpart(
        center_curve,
        fillet_radius,
        contact1,
        contact2,
        major_radius,
        angle_bounds,
    ) {
        Ok(fillet) => Ok(Box::new(fillet)),
        Err(_) => create_toroidal_fillet_surface(data),
    }
}

/// F4-α.2 — toroidal kpart construction for the analytic plane/
/// sphere arm.
///
/// Reads the supporting [`Sphere`] surface from the model and uses
/// the closed-form spine-circle radius
/// `√(R² − d² + 2·r·(R + d))` for the convex blend / `√(R² − d² − 2·r·(R − d))`
/// for the concave blend, where `R` is the sphere radius, `r` the
/// fillet radius, and `d` the signed distance from the sphere centre
/// to the plane. The convex/concave sign is recovered from the
/// spine arc midpoint's offset against the sphere centre + plane
/// normal. Cross-checks against the spine arc's `radius` field; any
/// drift beyond `2·tolerance` routes back to the legacy constructor.
fn build_toroidal_kpart_plane_sphere(
    spine_rail: &super::spine_solver::SpineRail,
    data: &RollingBallData,
    model: &BRepModel,
    face_a_id: FaceId,
    face_b_id: FaceId,
) -> OperationResult<Box<dyn Surface>> {
    use crate::primitives::curve::Arc;

    let fillet_radius = match data.radii.first() {
        Some(&r) if r > 0.0 => r,
        _ => return create_toroidal_fillet_surface(data),
    };

    let sphere = match read_sphere_face(model, face_a_id, face_b_id) {
        Some(s) => s,
        None => return create_toroidal_fillet_surface(data),
    };

    // Spine arc midpoint — exact for the analytic arm where the spine
    // is an `Arc` in the (plane offset by ±r_fillet) plane.
    let spine_mid = match spine_rail.spine.evaluate(0.5) {
        Ok(p) => p.position,
        Err(_) => return create_toroidal_fillet_surface(data),
    };

    // Distance from spine midpoint to sphere centre. The rolling ball
    // centre sits at distance `R + r_fillet` (convex) or `|R − r_fillet|`
    // (concave) from the sphere centre by definition.
    let to_sphere = spine_mid - sphere.center;
    let centre_dist = to_sphere.magnitude();
    if centre_dist < 1e-12 {
        return create_toroidal_fillet_surface(data);
    }
    let is_convex = centre_dist > sphere.radius;
    let expected_centre_dist = if is_convex {
        sphere.radius + fillet_radius
    } else {
        (sphere.radius - fillet_radius).abs()
    };
    // Consistency: ball-centre distance must equal R ± r_fillet up to
    // tolerance. A mismatch means the spine arm produced a spine in
    // the wrong locus — defer to legacy.
    let consistency_drift = (centre_dist - expected_centre_dist).abs();
    let consistency_tol = 1e-6_f64.max(sphere.radius * 1e-9 + fillet_radius * 1e-9);
    if consistency_drift > consistency_tol {
        return create_toroidal_fillet_surface(data);
    }

    let spine_arc = spine_rail.spine.as_any().downcast_ref::<Arc>();
    let major_radius = match spine_arc {
        Some(arc) if arc.radius > 0.0 && arc.radius.is_finite() => arc.radius,
        _ => return create_toroidal_fillet_surface(data),
    };
    if major_radius <= 0.0 || !major_radius.is_finite() {
        return create_toroidal_fillet_surface(data);
    }

    let angle_bounds = match spine_arc {
        Some(arc) if arc.sweep_angle > 0.0 && arc.sweep_angle.is_finite() => {
            (0.0, std::f64::consts::FRAC_PI_2.min(arc.sweep_angle.abs()))
        }
        _ => (0.0, std::f64::consts::FRAC_PI_2),
    };

    let center_curve = spine_rail.spine.clone_box();
    let contact1 = spine_rail.rail_a.clone_box();
    let contact2 = spine_rail.rail_b.clone_box();
    match ToroidalFillet::from_analytic_kpart(
        center_curve,
        fillet_radius,
        contact1,
        contact2,
        major_radius,
        angle_bounds,
    ) {
        Ok(fillet) => Ok(Box::new(fillet)),
        Err(_) => create_toroidal_fillet_surface(data),
    }
}

/// Helper: look up a [`Cylinder`] surface on either of the two given
/// faces. Returns `None` if neither face's underlying surface is a
/// `Cylinder`, which signals "fall back to legacy sample-based
/// construction" at the call site.
fn read_cylinder_face(
    model: &BRepModel,
    face_a_id: FaceId,
    face_b_id: FaceId,
) -> Option<crate::primitives::surface::Cylinder> {
    use crate::primitives::surface::Cylinder;
    for &fid in &[face_a_id, face_b_id] {
        let face = model.faces.get(fid)?;
        let surface = model.surfaces.get(face.surface_id)?;
        if let Some(cyl) = surface.as_any().downcast_ref::<Cylinder>() {
            return Some(*cyl);
        }
    }
    None
}

/// Helper: look up a [`crate::primitives::surface::Sphere`] surface
/// on either of the two given faces. Returns `None` if neither face
/// is sphere-backed.
fn read_sphere_face(
    model: &BRepModel,
    face_a_id: FaceId,
    face_b_id: FaceId,
) -> Option<crate::primitives::surface::Sphere> {
    use crate::primitives::surface::Sphere;
    for &fid in &[face_a_id, face_b_id] {
        let face = model.faces.get(fid)?;
        let surface = model.surfaces.get(face.surface_id)?;
        if let Some(sph) = surface.as_any().downcast_ref::<Sphere>() {
            return Some(*sph);
        }
    }
    None
}

/// Create cylindrical fillet surface
fn create_cylindrical_fillet_surface(data: &RollingBallData) -> OperationResult<Box<dyn Surface>> {
    // Create spine curve from edge centers
    let spine = create_spine_curve_from_points(&data.centers)?;

    // Create contact curves
    let contact1 = create_curve_from_points(&data.contacts1)?;
    let contact2 = create_curve_from_points(&data.contacts2)?;

    let fillet = CylindricalFillet::new(spine, data.radii[0], contact1, contact2).map_err(|e| {
        OperationError::NumericalError(format!("Failed to create cylindrical fillet: {:?}", e))
    })?;

    Ok(Box::new(fillet))
}

/// Create toroidal fillet surface
fn create_toroidal_fillet_surface(data: &RollingBallData) -> OperationResult<Box<dyn Surface>> {
    // Create center curve
    let center_curve = create_spine_curve_from_points(&data.centers)?;

    // Create contact curves
    let contact1 = create_curve_from_points(&data.contacts1)?;
    let contact2 = create_curve_from_points(&data.contacts2)?;

    let fillet =
        ToroidalFillet::new(center_curve, data.radii[0], contact1, contact2).map_err(|e| {
            OperationError::NumericalError(format!("Failed to create toroidal fillet: {:?}", e))
        })?;

    Ok(Box::new(fillet))
}

/// Create the spline surface through the ball's arcs.
fn create_nurbs_fillet_surface(data: &RollingBallData) -> OperationResult<Box<dyn Surface>> {
    let feet = data.contacts1.iter().zip(&data.contacts2);
    let balls: Vec<BallSection> = data
        .parameters
        .iter()
        .zip(&data.centers)
        .zip(feet)
        .map(|((&at, &centre), (&a, &b))| BallSection {
            at,
            centre,
            feet: [a, b],
        })
        .collect();
    let fillet = VariableRadiusFillet::through_balls(&[balls]).map_err(|e| {
        OperationError::NumericalError(format!("Failed to create variable radius fillet: {e:?}"))
    })?;
    Ok(Box::new(fillet))
}

/// Fit a curve through the given sample points.
///
/// Two points → exact `Line`. Three or more points → degree-min(3, n-1)
/// clamped NURBS curve fit through the points, preserving curvature along
/// the rolling-ball spine and contact trails for non-circular fillets.
/// A straight line through the endpoints would discard intermediate
/// curvature and silently misplace the fillet surface for any non-planar
/// edge.
fn create_curve_from_points(points: &[Point3]) -> OperationResult<Box<dyn Curve>> {
    use crate::primitives::curve::NurbsCurve;

    if points.len() < 2 {
        return Err(OperationError::InvalidGeometry(
            "Need at least 2 points for curve".to_string(),
        ));
    }

    if points.len() == 2 {
        return Ok(Box::new(Line::new(points[0], points[points.len() - 1])));
    }

    let tolerance = Tolerance::default();
    let nurbs = NurbsCurve::fit_to_points(points, 3, tolerance.distance())
        .map_err(|e| OperationError::NumericalError(format!("fillet curve fit failed: {:?}", e)))?;
    Ok(Box::new(nurbs))
}

/// Create spine curve from edge center points
fn create_spine_curve_from_points(points: &[Point3]) -> OperationResult<Box<dyn Curve>> {
    create_curve_from_points(points)
}

/// Build a circular-arc cap edge that closes the fillet face's outer
/// loop at one end of the original edge.
///
/// The arc lies in the plane perpendicular to `axis_dir` through
/// `arc_center`, has radius `radius`, and is oriented so that
/// `arc.point_at(0) ≈ trim_a` and `arc.point_at(1) ≈ trim_b`. The arc
/// is the cylinder/torus cross-section the rolling ball traces at the
/// V0 (or V1) end of its sweep — using it (rather than the chord
/// between the two trim endpoints) keeps the loop boundary on the
/// fillet surface, eliminating the triangular gap a chord would leave.
fn build_cap_arc(
    arc_center: Point3,
    axis_dir: Vector3,
    radius: f64,
    trim_a: Point3,
    trim_b: Point3,
) -> OperationResult<crate::primitives::curve::Arc> {
    use crate::primitives::curve::Arc;
    use std::f64::consts::PI;

    // Construct a seed arc so we can read the canonical `x_axis` the
    // Arc primitive uses for angle measurement; the angle convention
    // depends on `axis_dir` orientation, so we match it exactly.
    let seed = Arc::new(arc_center, axis_dir, radius, 0.0, 1.0)
        .map_err(|e| OperationError::NumericalError(format!("Cap arc seed: {:?}", e)))?;
    let x_axis = seed.x_axis;
    let normal = axis_dir.normalize().map_err(|e| {
        OperationError::NumericalError(format!("Cap axis normalize failed: {:?}", e))
    })?;
    let y_axis = normal.cross(&x_axis);

    let project = |p: Point3| -> (f64, f64) {
        let v = p - arc_center;
        (v.dot(&x_axis), v.dot(&y_axis))
    };
    let (ax, ay) = project(trim_a);
    let (bx, by) = project(trim_b);
    let alpha_a = ay.atan2(ax);
    let alpha_b = by.atan2(bx);

    // Pick the short arc (|sweep| ≤ π). For the canonical convex 90°
    // fillet this gives the +π/2 arc through the corner side, exactly
    // matching the natural cylindrical cross-section the rolling ball
    // traces. Concave dihedrals likewise produce the supplement angle.
    let two_pi = 2.0 * PI;
    let mut sweep = alpha_b - alpha_a;
    while sweep > PI {
        sweep -= two_pi;
    }
    while sweep <= -PI {
        sweep += two_pi;
    }

    Arc::new(arc_center, axis_dir, radius, alpha_a, sweep)
        .map_err(|e| OperationError::NumericalError(format!("Cap arc construction: {:?}", e)))
}

/// The curve through the points a ball touches a face in.
fn trail(points: &[Point3]) -> OperationResult<Box<dyn Curve>> {
    use crate::math::surface_intersection::{intersection_curve_to_nurbs, IntersectionCurve};
    use crate::primitives::curve::NurbsCurve;

    let failed = |e: String| OperationError::NumericalError(format!("fillet trim curve: {e}"));
    let curve = intersection_curve_to_nurbs(
        &IntersectionCurve {
            points: points.to_vec(),
            params1: vec![(0.0, 0.0); points.len()],
            params2: vec![(0.0, 0.0); points.len()],
            tangents: vec![Vector3::X; points.len()],
            is_closed: false,
        },
        3,
    )
    .map_err(|e| failed(format!("{e:?}")))?;
    let curve = NurbsCurve::new(
        curve.degree,
        curve.control_points,
        curve.weights,
        curve.knots.values().to_vec(),
    )
    .map_err(|e| failed(e.to_string()))?;
    Ok(Box::new(curve))
}

/// Where a curve starts and ends.
fn curve_ends(curve: &dyn Curve) -> OperationResult<[Point3; 2]> {
    let range = curve.parameter_range();
    Ok([curve.point_at(range.start)?, curve.point_at(range.end)?])
}

/// Create trimmed fillet face.
///
/// Returns `(face_id, surgery)` where `surgery` is `Some(BlendEdgeSurgery)`
/// in the 4-sided case (the production path on convex/concave dihedrals)
/// and `None` in the 3-sided degenerate case (zero-radius limit, where
/// trim curves collapse onto the original edge endpoints and no F3/F4
/// cap insertion is needed).
///
/// `feet` are the curves the ball touches the first and the second face in, from
/// the edge's start; `ends` its centre and radius at the two ends. `caps` are the
/// curves it ends in, at the start from the second face to the first and at the
/// end back; without them it ends square to the edge, in the ball's own arcs.
fn create_trimmed_fillet_face(
    model: &mut BRepModel,
    surface_id: u32,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
    feet: [Box<dyn Curve>; 2],
    ends: [(Point3, f64); 2],
    caps: Option<Caps>,
) -> OperationResult<(FaceId, Option<BlendEdgeSurgery>)> {
    use crate::primitives::r#loop::Loop;

    let [(cap_v0_center, cap_v0_radius), (cap_v1_center, cap_v1_radius)] = ends;

    // Get the original edge for start/end vertices
    let original_edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

    // Extract values from edge before mutable borrows
    let start_vertex = original_edge.start_vertex;
    let end_vertex = original_edge.end_vertex;

    let [foot1, foot2] = feet;
    let [trim1_first, trim1_last] = curve_ends(foot1.as_ref())?;
    let [trim2_first, trim2_last] = curve_ends(foot2.as_ref())?;
    let curve1_id = model.curves.add(foot1);
    let curve2_id = model.curves.add(foot2);

    // Trim-curve endpoints + original-edge vertex positions drive the
    // 3-vs-4-sided decision. Both branches need the same data, so
    // compute once.
    let endpoint_tol = Tolerance::default().distance().max(1e-6);
    let start_pos = model
        .vertices
        .get(start_vertex)
        .ok_or_else(|| OperationError::InvalidGeometry("Start vertex not found".to_string()))?
        .position;
    let end_pos = model
        .vertices
        .get(end_vertex)
        .ok_or_else(|| OperationError::InvalidGeometry("End vertex not found".to_string()))?
        .position;
    let dist = |a: [f64; 3], b: Point3| -> f64 {
        ((a[0] - b.x).powi(2) + (a[1] - b.y).powi(2) + (a[2] - b.z).powi(2)).sqrt()
    };
    let three_sided_ok = dist(start_pos, trim1_first) < endpoint_tol
        && dist(end_pos, trim1_last) < endpoint_tol
        && dist(start_pos, trim2_first) < endpoint_tol
        && dist(end_pos, trim2_last) < endpoint_tol;

    let (loop_id, surgery) = if three_sided_ok {
        // 3-sided fillet topology: the rolling-ball radius vanishes at
        // both edge endpoints so the trim curves on F1, F2 meet exactly
        // at V0 and V1. This is the canonical sharp-edge limiting case
        // (effectively zero-radius). Loop has 3 edges:
        //   trim1 (V0→V1) → original_edge (V1→V0 via Backward) → trim2 (V0→V1 reversed)
        let edge1 = Edge::new(
            0,
            start_vertex,
            end_vertex,
            curve1_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge1_id = model.edges.add(edge1);
        let edge2 = Edge::new(
            0,
            end_vertex,
            start_vertex,
            curve2_id,
            EdgeOrientation::Backward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge2_id = model.edges.add(edge2);
        let mut fillet_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
        fillet_loop.add_edge(edge1_id, true);
        fillet_loop.add_edge(edge_id, true);
        fillet_loop.add_edge(edge2_id, true);
        // 3-sided is the zero-radius degenerate: trim curves coincide
        // with the original edge, the new fillet face shares the
        // original edge with F1/F2, and no cap insertion at V0/V1 is
        // required. Surgery is therefore None — the caller skips it.
        (model.loops.add(fillet_loop), None)
    } else {
        // 4-sided fillet topology: the trim curves on F1 and F2 do not
        // reach V0/V1 — the rolling-ball envelope lifts off each face
        // at a positive distance from the original edge endpoints. The
        // fillet face boundary is therefore a quadrilateral:
        //
        //   v_t1_start ──[trim1 fwd]──▶ v_t1_end
        //        ▲                           │
        //  [cap_V0 fwd]                 [cap_V1 fwd]
        //        │                           ▼
        //   v_t2_start ◀──[trim2 rev]── v_t2_end
        //
        // The two cap edges close the loop at the rolling-ball cross-
        // section at V0 and V1. The cross-section is a circular arc on
        // the fillet surface centered at the rolling-ball center
        // (`cap_v0_center` / `cap_v1_center`), of radius equal to the
        // rolling-ball radius at that end (`cap_v0_radius` /
        // `cap_v1_radius`), in the plane perpendicular to the edge axis
        // direction. Building the cap edges as arcs (not chords) makes
        // the loop boundary coincide with the fillet face's natural
        // boundary so tessellation does not leak triangles into the
        // chord-arc gap.
        //
        // The returned `BlendEdgeSurgery` carries every new ID so
        // `update_adjacent_faces` can re-stitch F1, F2, F3, F4 around
        // the freshly-built blend face.
        let v_t1_start =
            model
                .vertices
                .add_or_find(trim1_first.x, trim1_first.y, trim1_first.z, endpoint_tol);
        let v_t1_end =
            model
                .vertices
                .add_or_find(trim1_last.x, trim1_last.y, trim1_last.z, endpoint_tol);
        let v_t2_start =
            model
                .vertices
                .add_or_find(trim2_first.x, trim2_first.y, trim2_first.z, endpoint_tol);
        let v_t2_end =
            model
                .vertices
                .add_or_find(trim2_last.x, trim2_last.y, trim2_last.z, endpoint_tol);

        let edge_trim1 = Edge::new(
            0,
            v_t1_start,
            v_t1_end,
            curve1_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge_trim1_id = model.edges.add(edge_trim1);

        let edge_trim2 = Edge::new(
            0,
            v_t2_start,
            v_t2_end,
            curve2_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge_trim2_id = model.edges.add(edge_trim2);

        // Edge axis direction (V0 → V1). The cap arcs lie in planes
        // perpendicular to this direction — the cylinder/torus
        // cross-section at each end of the rolling-ball sweep. Only
        // used where the caller gave no caps.
        let (cap_v0_curve, cap_v1_curve): (Box<dyn Curve>, Box<dyn Curve>) =
            if let Some((c0, c1)) = caps {
                (c0, c1)
            } else {
                let axis_dir = (Point3::new(end_pos[0], end_pos[1], end_pos[2])
                    - Point3::new(start_pos[0], start_pos[1], start_pos[2]))
                .normalize()
                .map_err(|e| {
                    OperationError::NumericalError(format!("Edge axis normalize failed: {:?}", e))
                })?;
                let v1_arc = build_cap_arc(
                    cap_v1_center,
                    axis_dir,
                    cap_v1_radius,
                    trim1_last,
                    trim2_last,
                )?;
                let v0_arc = build_cap_arc(
                    cap_v0_center,
                    axis_dir,
                    cap_v0_radius,
                    trim2_first,
                    trim1_first,
                )?;
                (Box::new(v0_arc), Box::new(v1_arc))
            };

        let cap_v1_curve_id = model.curves.add(cap_v1_curve);
        let edge_cap_v1 = Edge::new(
            0,
            v_t1_end,
            v_t2_end,
            cap_v1_curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge_cap_v1_id = model.edges.add(edge_cap_v1);

        let cap_v0_curve_id = model.curves.add(cap_v0_curve);
        let edge_cap_v0 = Edge::new(
            0,
            v_t2_start,
            v_t1_start,
            cap_v0_curve_id,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        );
        let edge_cap_v0_id = model.edges.add(edge_cap_v0);

        // Loop traversal:
        //   v_t1_start →[trim1 fwd]→ v_t1_end →[cap_V1 fwd]→ v_t2_end
        //              →[trim2 rev]→ v_t2_start →[cap_V0 fwd]→ v_t1_start
        let mut fillet_loop = Loop::new(0, crate::primitives::r#loop::LoopType::Outer);
        fillet_loop.add_edge(edge_trim1_id, true);
        fillet_loop.add_edge(edge_cap_v1_id, true);
        fillet_loop.add_edge(edge_trim2_id, false);
        fillet_loop.add_edge(edge_cap_v0_id, true);
        let lid = model.loops.add(fillet_loop);

        let surgery = BlendEdgeSurgery {
            original_edge: edge_id,
            original_v0: start_vertex,
            original_v1: end_vertex,
            face1: face1_id,
            face2: face2_id,
            trim1_edge: edge_trim1_id,
            trim2_edge: edge_trim2_id,
            trim1_curve: curve1_id,
            trim2_curve: curve2_id,
            cap_v0_edge: edge_cap_v0_id,
            cap_v1_edge: edge_cap_v1_id,
            v_t1_start,
            v_t1_end,
            v_t2_start,
            v_t2_end,
            // F5-α.2 — defaults; the caller (`create_fillet_chain`) sets
            // these to `true` after construction when the BlendGraph
            // classifies the corresponding endpoint as a
            // `ConvexCorner { degree: 3 }` apex shared with two other
            // blend edges in this pass. `create_trimmed_fillet_face` does
            // not consult the BlendGraph directly.
            original_v0_corner_shared: false,
            original_v1_corner_shared: false,
        };
        (lid, Some(surgery))
    };

    // Pick the fillet face's orientation so its oriented outward normal
    // points away from the rolling-ball trajectory. The rolling-ball
    // center at the surface's parametric midpoint is approximately the
    // midpoint of the two cap centers (which are the rolling-ball
    // positions at the V0 and V1 ends). The surface midpoint sample
    // gives us the geometric point on the blend face there; their
    // difference is the geometric outward target.
    let surface_ref = model
        .surfaces
        .get(surface_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Fillet surface not found".to_string()))?;
    let ((u_min, u_max), (v_min, v_max)) = surface_ref.parameter_bounds();
    let u_mid = 0.5 * (u_min + u_max);
    let v_mid = 0.5 * (v_min + v_max);
    let surface_mid_pt = surface_ref.point_at(u_mid, v_mid).map_err(|e| {
        OperationError::NumericalError(format!(
            "Fillet surface midpoint evaluation failed: {:?}",
            e
        ))
    })?;
    let rolling_ball_mid = Point3::new(
        0.5 * (cap_v0_center.x + cap_v1_center.x),
        0.5 * (cap_v0_center.y + cap_v1_center.y),
        0.5 * (cap_v0_center.z + cap_v1_center.z),
    );
    let outward_target = surface_mid_pt - rolling_ball_mid;
    // Bisector of the two adjacent faces' ORIENTED outward normals at
    // the edge midpoint. Because both normals point away from the
    // material, their sum points into the material-free region for any
    // dihedral (convex wedge OR concave notch) short of the degenerate
    // 180° case.
    let edge_mid = Point3::new(
        0.5 * (start_pos[0] + end_pos[0]),
        0.5 * (start_pos[1] + end_pos[1]),
        0.5 * (start_pos[2] + end_pos[2]),
    );
    let n1 = get_face_oriented_normal(model, face1_id, &edge_mid).unwrap_or(Vector3::ZERO);
    let n2 = get_face_oriented_normal(model, face2_id, &edge_mid).unwrap_or(Vector3::ZERO);
    let bisector = n1 + n2;
    let outward_target = if outward_target.magnitude_squared() > 1e-20 {
        // CONCAVITY SIGN (surfaced by the Family 4.5 extrude fix, which
        // made non-convex prisms valid enough to reach this code):
        // `surface_mid − ball_mid` points away from the material only
        // for CONVEX edges, where the rolling ball travels inside the
        // material. At a concave (reflex) edge the ball rolls in the
        // void and the material lies on the ball side of the blend —
        // the outward direction is TOWARD the ball. The bisector
        // arbitrates: flip the (co-located, well-scaled) ball target
        // when it lands on the material side. Convex results are
        // untouched — their ball target already agrees with the
        // bisector.
        if bisector.magnitude_squared() > 1e-20 && outward_target.dot(&bisector) < 0.0 {
            -outward_target
        } else {
            outward_target
        }
    } else if bisector.magnitude_squared() > 1e-20 {
        // Surface midpoint coincides with the rolling-ball midpoint
        // (radius collapses to 0, degenerate three-sided limit): the
        // bisector itself is the outward direction.
        bisector
    } else {
        Vector3::Z
    };
    let surface_ref = model
        .surfaces
        .get(surface_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Fillet surface not found".to_string()))?;
    let orientation = orient_face_for_outward(surface_ref, outward_target)?;
    let face = Face::new(0, surface_id, loop_id, orientation);
    let face_id = model.faces.add(face);
    // Measure the minted face's parametric domain from its own boundary
    // loop - see `measure_and_set_face_uv_bounds`.
    crate::tessellation::surface::measure_and_set_face_uv_bounds(model, face_id);
    Ok((face_id, surgery))
}

/// Extract `(axis, axis_origin, radius)` from a freshly created
/// cylindrical-fillet face. Mirrors the inner closure of
/// [`classify_blend_for_edge`] but applies to a single known face
/// rather than searching a pair. Returns `None` if the face's
/// surface is neither a raw [`Cylinder`] nor a [`CylindricalFillet`]
/// — F5-α only supports the cylindrical edge-blend case.
fn extract_fillet_cylinder_descriptor(
    model: &BRepModel,
    face_id: FaceId,
) -> Option<EdgeBlendDescriptor> {
    let face = model.faces.get(face_id)?;
    let surf = model.surfaces.get(face.surface_id)?;
    if let Some(c) = surf.as_any().downcast_ref::<Cylinder>() {
        return Some(EdgeBlendDescriptor {
            face_id,
            axis: c.axis,
            axis_origin: c.origin,
            radius: c.radius,
        });
    }
    if let Some(f) = surf.as_any().downcast_ref::<CylindricalFillet>() {
        let axis = *f.axis_field.first()?;
        let axis_origin = f.spine.evaluate(0.0).ok()?.position;
        return Some(EdgeBlendDescriptor {
            face_id,
            axis,
            axis_origin,
            radius: f.radius,
        });
    }
    None
}

/// Emit corner-sphere transition faces at every BlendGraph corner
/// the F5-α dispatcher recognises.
///
/// MVP scope (F5-α / Task #10):
/// - `BlendVertexKind::ConvexCorner { degree: 3 }`
/// - all three incident blend edges produced a cylindrical fillet
///   face (raw `Cylinder` or `CylindricalFillet`)
/// - radii agree within `1e-9`
/// - the three cylinder axes are concurrent (least-squares residual
///   from [`compute_concurrent_axes_center`] ≤ `1e-6`)
///
/// When all four conditions hold this calls
/// [`apply_apex_sphere_corner`] which:
///   1. locates the V-side cap arcs on each incident fillet face by
///      centre-coincidence with the apex sphere centre
///   2. verifies the three caps close a triangle
///   3. emits a [`Sphere`] face with the cap-arc loop as its outer
///      boundary, registers it on the outer shell
///
/// Out-of-MVP variants surface as typed
/// `BlendFailure::VertexBlendUnsupported` so callers can branch on
/// the structured reason:
/// - degree ≠ 3 → `DegreeTooHigh`
/// - mismatched radii → `MixedRadii`
/// - non-concurrent axes → `NonManifoldNeighbourhood`
/// - one of the incident edges had no fillet face produced (e.g.
///   propagation dropped it) → corner is silently skipped — its
///   neighbourhood is not three-cylinder anyway and the shell stays
///   watertight without a sphere
///
/// `ConcaveCorner` / `Mixed` / `Cliff` are filtered out by the
/// `BlendGraph::corners()` iterator's classification — F5-δ widens
/// coverage to those. `Smooth` vertices never reach
/// `corners()` (their dihedral is continuous so no patch is needed).
fn create_fillet_transitions(
    model: &mut BRepModel,
    solid_id: SolidId,
    blend_graph: &BlendGraph,
    edge_to_face: &HashMap<EdgeId, FaceId>,
    corner_positions: &HashMap<VertexId, Point3>,
    seam_continuity: SeamContinuity,
) -> OperationResult<Vec<FaceId>> {
    const RADIUS_TOL: f64 = 1.0e-9;
    const AXES_RESIDUAL_TOL: f64 = 1.0e-6;

    let mut new_faces: Vec<FaceId> = Vec::new();

    for corner in blend_graph.corners() {
        // `corner_kind` is carried forward so the apex-sphere dispatch and
        // its typed error variants report the corner's TRUE convexity rather
        // than a hardcoded `ConvexCorner`. Task #82 Slice 1 admits the
        // re-entrant `ConcaveCorner { degree: 3 }` corner onto the same
        // apex-sphere path (equal-radius arm): its geometry is the point
        // reflection of the convex case — the rolling-ball centre lands in the
        // void, so the synthesized sphere face's outward normal points into
        // the pocket (handled by the flipped `vertex_outward` at the dispatch
        // and the cap-side octant sampling inside `apply_apex_sphere_corner`).
        let (corner_kind, degree) = match corner.kind {
            k @ BlendVertexKind::ConvexCorner { degree } => (k, degree),
            k @ BlendVertexKind::ConcaveCorner { degree: 3 } => (k, 3),
            // Higher/lower-degree concave, Mixed and Cliff corners remain
            // F5-δ / F5-γ territory. The lifecycle gate already rejects them
            // with the right typed surface; nothing for the transitions pass
            // to do.
            _ => continue,
        };

        // CF-β.5.2-B — partial-mixed corner dispatch (degree ≠ 3).
        //
        // When V is registered in `pending_mixed_kind_corners` and
        // carries a prior `Chamfer` blend, the current fillet call
        // selects only the remaining (un-chamfered) edges. The
        // BlendGraph reports `degree == N - k` (N = original corner
        // degree, k = chamfered edges) — typically `degree == 2` for
        // a 3-edge box corner with one chamfered edge. The corner
        // boundary is the heterogeneous loop:
        //   `chamfer_linear_rims (from corner_cap_rim_edges registry)
        //    ∪ fillet_arc_rims (V-side cap arcs of this call)`.
        // Route to the eager-cap synthesizer so a single mixed cap
        // closes the corner watertight; the same-kind degree-3 path
        // below is unchanged for non-partial-mixed corners.
        let is_partial_mixed = model
            .solids
            .get(solid_id)
            .map(|s| {
                s.is_mixed_kind_corner_pending(corner.id)
                    && s.vertex_blend_set(corner.id)
                        .map(|set| set.contains(BlendKind::Chamfer))
                        .unwrap_or(false)
            })
            .unwrap_or(false);

        if is_partial_mixed && degree != 3 {
            // Resolve the fillet face per incident blend edge.
            let mut partial_face_ids: Vec<FaceId> = Vec::with_capacity(degree);
            let mut all_present = true;
            for eid in &corner.incident_blend_edges {
                match edge_to_face.get(eid) {
                    Some(f) => partial_face_ids.push(*f),
                    None => {
                        all_present = false;
                        break;
                    }
                }
            }
            if !all_present {
                continue;
            }

            // V is preserved at the original corner position (β.5.2-A
            // V-retention via partial_corner_vertices opt-in or via
            // `or v?_prior_chamfer` extension). Snapshot lookup is
            // robust even if surgery orphaned V.
            let vertex_pos = corner_positions.get(&corner.id).copied().ok_or_else(|| {
                OperationError::InternalError(format!(
                    "partial-mixed corner vertex {} missing from snapshot",
                    corner.id
                ))
            })?;

            // V-side cap arcs of each fillet face. Pull cylinder
            // descriptors per incident edge — the by-axis lookup
            // identifies the V-side cap without requiring an apex
            // sphere centre (which is rank-deficient at degree-2).
            // The corner_apex hint disambiguates V-side vs far-side
            // for each cap; V_pos itself is the obvious hint (V-side
            // cap centre sits a half-radius offset from V along the
            // cylinder axis).
            let mut fillet_rim_arcs: Vec<EdgeId> = Vec::with_capacity(degree);
            for fid in partial_face_ids.iter() {
                let descriptor =
                    extract_fillet_cylinder_descriptor(model, *fid).ok_or_else(|| {
                        OperationError::BlendFailed(Box::new(
                            BlendFailure::VertexBlendUnsupported {
                                vertex: corner.id,
                                kind: BlendVertexKind::ConvexCorner { degree },
                                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                            },
                        ))
                    })?;
                let arc = find_cap_arc_edge_by_cylinder_axis(
                    model,
                    *fid,
                    descriptor.axis_origin,
                    descriptor.axis,
                    vertex_pos,
                )
                .ok_or_else(|| {
                    OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                        vertex: corner.id,
                        kind: BlendVertexKind::ConvexCorner { degree },
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    }))
                })?;
                fillet_rim_arcs.push(arc);
            }

            // Chamfer linear rims at V come from the
            // `corner_cap_rim_edges` registry written by the prior
            // chamfer surgery — chamfer cap edges connect *offset*
            // vertices and are not reachable via V's incidence.
            let chamfer_rim_lines = super::mixed_kind_corner_cap::find_blend_cap_edges_at_vertex(
                model,
                solid_id,
                corner.id,
                BlendKind::Chamfer,
            );

            let mut cap_edges_with_kind: Vec<(EdgeId, super::mixed_kind_corner_cap::RimKind)> =
                fillet_rim_arcs
                    .iter()
                    .map(|&e| (e, super::mixed_kind_corner_cap::RimKind::ArcRim))
                    .collect();
            for line_eid in &chamfer_rim_lines {
                cap_edges_with_kind
                    .push((*line_eid, super::mixed_kind_corner_cap::RimKind::LinearRim));
            }

            // Task 3B — degree-3 mixed corners (1C2F and 2C1F) route
            // through the ONE kind-agnostic retracted-cap constructor
            // shared with the chamfer-side finalize
            // (`handle_chamfer_vertices`): apex retraction + single
            // rational bi-quadratic collapsed-apex cap. Both call
            // orders reduce to the same constructor on the same
            // retracted rim set, so order invariance holds by
            // construction (burndown-diag-cf.md sub-group B).
            let mixed_degree3_shape = matches!(
                (fillet_rim_arcs.len(), chamfer_rim_lines.len()),
                (2, 1) | (1, 2)
            );
            let cap_face_ids: Vec<FaceId> = if mixed_degree3_shape {
                super::mixed_kind_corner_cap::retract_and_cap_mixed_corner(
                    model,
                    solid_id,
                    corner.id,
                    vertex_pos,
                    &cap_edges_with_kind,
                    BlendKind::Fillet,
                    seam_continuity,
                    Tolerance::default().distance(),
                )?
            } else {
                // Outward direction at V — derive from the cap-endpoint
                // centroid. The cap face will sit roughly under V (cap
                // edges connect to vertices offset inward from V by the
                // chamfer + fillet displacements), so the vector from
                // cap centroid to V points outward. This recipe is
                // robust without needing pre-surgery face adjacency
                // (the spine edge ids are gone after splice, so
                // `get_adjacent_faces` would fail) and without needing
                // a degree-3 apex (rank-deficient at degree 2).
                let mut centroid_acc = Vector3::new(0.0, 0.0, 0.0);
                let mut centroid_count: usize = 0;
                for &(eid, _) in &cap_edges_with_kind {
                    if let Some(edge) = model.edges.get(eid) {
                        for vid in [edge.start_vertex, edge.end_vertex] {
                            if let Some(v) = model.vertices.get(vid) {
                                centroid_acc.x += v.position[0];
                                centroid_acc.y += v.position[1];
                                centroid_acc.z += v.position[2];
                                centroid_count += 1;
                            }
                        }
                    }
                }
                if centroid_count == 0 {
                    return Err(OperationError::BlendFailed(Box::new(
                        BlendFailure::VertexBlendUnsupported {
                            vertex: corner.id,
                            kind: BlendVertexKind::ConvexCorner { degree },
                            reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                        },
                    )));
                }
                let inv = 1.0 / (centroid_count as f64);
                let centroid = Point3::new(
                    centroid_acc.x * inv,
                    centroid_acc.y * inv,
                    centroid_acc.z * inv,
                );
                let outward_raw = vertex_pos - centroid;
                let vertex_outward = outward_raw.normalize().map_err(|_| {
                    OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                        vertex: corner.id,
                        kind: BlendVertexKind::ConvexCorner { degree },
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    }))
                })?;
                // CF-γ.6.2 dispatcher (partial-mixed arm). `C0` keeps
                // CF-β planar cap synthesis (single FaceId wrapped in a
                // 1-element Vec). `G1` routes through the 3-sub-patch C0
                // synthesizer in `synthesize_mixed_kind_corner_cap_g1`;
                // CF-γ.6.3 lifts the seed CPs to the coupled solver.
                match seam_continuity {
                    SeamContinuity::C0 => {
                        // #70 fix: a flat planar cap cannot bound fillet (arc) rims.
                        // A unit fillet's V-side cap arc bulges ~0.24 out of the plane
                        // through the three corner endpoints, so the planar cap face's
                        // own edges leave its surface AND the bulge self-overlaps the
                        // adjacent planar faces (the chamfer-crosses-fillet class). When
                        // ANY rim is an arc, build the curved cap, which interpolates
                        // the arc rims exactly. An all-linear (pure-chamfer) corner
                        // stays a correct flat planar cap.
                        if cap_edges_with_kind.iter().any(|(_, k)| {
                            matches!(k, super::mixed_kind_corner_cap::RimKind::ArcRim)
                        }) {
                            super::mixed_kind_corner_cap_g1::synthesize_mixed_kind_corner_cap_g1(
                                model,
                                solid_id,
                                corner.id,
                                &cap_edges_with_kind,
                                vertex_outward,
                                Tolerance::default().distance(),
                                BlendKind::Fillet,
                            )?
                        } else {
                            vec![
                                super::mixed_kind_corner_cap::synthesize_mixed_kind_corner_cap(
                                    model,
                                    solid_id,
                                    corner.id,
                                    &cap_edges_with_kind,
                                    vertex_outward,
                                    Tolerance::default().distance(),
                                    BlendKind::Fillet,
                                )?,
                            ]
                        }
                    }
                    SeamContinuity::G1 => {
                        super::mixed_kind_corner_cap_g1::synthesize_mixed_kind_corner_cap_g1(
                            model,
                            solid_id,
                            corner.id,
                            &cap_edges_with_kind,
                            vertex_outward,
                            Tolerance::default().distance(),
                            BlendKind::Fillet,
                        )?
                    }
                }
            };
            new_faces.extend(cap_face_ids);
            continue;
        }

        // Task 3B — FIRST-CALL partial retraction (fillet-first
        // ordering, burndown-diag-cf.md sub-group A, interim cut).
        //
        // The opt-in first call of a fillet-first mixed pair blends
        // two of the three edges of an original degree-3 corner with
        // no prior chamfer at V. Un-retracted, the two V-cap arcs lie
        // in the host-face planes and the host face that lost both
        // corner edges self-overlaps — the B1/fort validators
        // (correctly) reject the call. Retract the two rims that
        // exist NOW to the apex-level cap circles
        // (`retract_partial_two_fillet_corner`): the doubly-notched
        // host face closes watertight at P_12 and the corner is a
        // genuinely manifold-with-boundary open corner whose only
        // validation deltas are the boundary-edge / does-not-close /
        // Euler forms the CF-β.4.2 carve-out covers. The follow-up
        // chamfer's finalize re-solves the same triangle
        // (idempotently, for the equal-displacement family) and caps
        // it via the shared constructor. Gated to pending corners of
        // original degree 3 so exotic opt-ins (e.g. a degree-4
        // pyramid apex) keep their pre-existing behaviour.
        let is_partial_first_call = degree == 2
            && !is_partial_mixed
            && model
                .solids
                .get(solid_id)
                .and_then(|s| s.pending_mixed_kind_corners().get(&corner.id).copied())
                .map(|original_degree| original_degree == 3)
                .unwrap_or(false);
        if is_partial_first_call {
            let mut partial_face_ids: Vec<FaceId> = Vec::with_capacity(2);
            let mut all_present = true;
            for eid in &corner.incident_blend_edges {
                match edge_to_face.get(eid) {
                    Some(f) => partial_face_ids.push(*f),
                    None => {
                        all_present = false;
                        break;
                    }
                }
            }
            if !all_present || partial_face_ids.len() != 2 {
                continue;
            }
            let vertex_pos = corner_positions.get(&corner.id).copied().ok_or_else(|| {
                OperationError::InternalError(format!(
                    "partial-mixed first-call corner vertex {} missing from snapshot",
                    corner.id
                ))
            })?;
            let mut fillet_rim_arcs: Vec<EdgeId> = Vec::with_capacity(2);
            for fid in partial_face_ids.iter() {
                let descriptor =
                    extract_fillet_cylinder_descriptor(model, *fid).ok_or_else(|| {
                        OperationError::BlendFailed(Box::new(
                            BlendFailure::VertexBlendUnsupported {
                                vertex: corner.id,
                                kind: BlendVertexKind::ConvexCorner { degree },
                                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                            },
                        ))
                    })?;
                let arc = find_cap_arc_edge_by_cylinder_axis(
                    model,
                    *fid,
                    descriptor.axis_origin,
                    descriptor.axis,
                    vertex_pos,
                )
                .ok_or_else(|| {
                    OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                        vertex: corner.id,
                        kind: BlendVertexKind::ConvexCorner { degree },
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    }))
                })?;
                fillet_rim_arcs.push(arc);
            }
            let face_pair = [partial_face_ids[0], partial_face_ids[1]];
            let arc_pair = [fillet_rim_arcs[0], fillet_rim_arcs[1]];
            retract_partial_two_fillet_corner(
                model,
                vertex_pos,
                &face_pair,
                &arc_pair,
                Tolerance::default().distance(),
            )?;
            // No cap, no registry mutation: the corner stays pending
            // (deliberately open) until the opposite-kind call closes
            // it through the shared constructor.
            continue;
        }

        if degree != 3 {
            // Non-degree-3 ConvexCorner vertices reach this iterator
            // legitimately during single-edge fillets (degree 1, the
            // edge's endpoint) and two-edge non-shared-vertex
            // selections (degree 1 at every endpoint). Those cases
            // need no corner patch — the per-edge cylinder fillet
            // already closes the topology. Multi-edge shared corners
            // with degree ≠ 3 (e.g. a four-edge prism apex, F5-γ
            // territory) are pre-rejected by
            // `lifecycle::validate_corner_compatibility`; if a
            // degree-2/4/… corner somehow surfaced here it should
            // skip silently rather than poison an otherwise valid
            // multi-edge pass.
            continue;
        }

        if corner.incident_blend_edges.len() != 3 {
            // The classifier promised degree 3 but the incidence
            // list disagrees — should not happen given BlendGraph's
            // own consistency invariant; treat as non-manifold and
            // skip this corner so the rest of the dispatch can
            // proceed.
            continue;
        }

        // Resolve the three fillet face ids. If any incident edge
        // is missing a face (shouldn't happen for a degree-3 corner
        // unless propagation dropped a member), skip the corner —
        // there is nothing to seal because the cylindrical fillets
        // simply do not all exist.
        let mut face_ids = [0u32; 3];
        let mut all_present = true;
        for (i, eid) in corner.incident_blend_edges.iter().enumerate() {
            match edge_to_face.get(eid) {
                Some(f) => face_ids[i] = *f,
                None => {
                    all_present = false;
                    break;
                }
            }
        }
        if !all_present {
            continue;
        }

        // Pull cylinder descriptors from each fillet face surface.
        let mut descriptors: Vec<EdgeBlendDescriptor> = Vec::with_capacity(3);
        for fid in &face_ids {
            match extract_fillet_cylinder_descriptor(model, *fid) {
                Some(d) => descriptors.push(d),
                None => {
                    // A fillet face whose surface isn't a cylinder
                    // means the F5-α MVP doesn't apply here — bail
                    // with a typed unsupported reason rather than
                    // silently corrupting the shell.
                    return Err(OperationError::BlendFailed(Box::new(
                        BlendFailure::VertexBlendUnsupported {
                            vertex: corner.id,
                            kind: corner_kind,
                            reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                        },
                    )));
                }
            }
        }

        // F5-β dispatcher — branch on per-edge radius equality.
        // Equal radii (`F5-α MVP`) route through
        // `apply_apex_sphere_corner` and emit a spherical apex face.
        // Mixed radii route through the F5-β triangular-NURBS skeleton
        // (still emits the structured `MixedRadii` failure at the end
        // of F5-β.1; F5-β.3 lifts that).
        let r0 = descriptors[0].radius;
        let radii_equal = descriptors
            .iter()
            .all(|d| (d.radius - r0).abs() <= RADIUS_TOL);

        // Assemble classifications and solve for the corner apex
        // point. `compute_concurrent_axes_center` is radius-
        // independent — it returns the least-squares closest point
        // to all three cylinder axis lines. For equal radii this is
        // the apex sphere centre; for mixed radii this is the F5-β
        // corner anchor `A` used to derive per-cylinder cap centres.
        let classifications: Vec<IncidentEdgeClassification> = corner
            .incident_blend_edges
            .iter()
            .zip(face_ids.iter())
            .zip(descriptors.iter())
            .map(|((eid, fid), descriptor)| IncidentEdgeClassification {
                edge_id: *eid,
                adjacent_faces: (*fid, *fid),
                blend: Some(descriptor.clone()),
            })
            .collect();

        let corner_apex = compute_concurrent_axes_center(&classifications, corner.id)?;

        // Residual check: distance from the solved apex to each axis
        // line. For mixed radii the residual can legitimately exceed
        // zero even at a perfectly rectilinear corner (the axes are
        // not concurrent when `r_i` differ), so the residual gate
        // only applies to the equal-radius branch where the apex IS
        // the sphere centre and must coincide with every axis. Mixed
        // radii fall to the F5-β LS interpretation: `A` is the
        // closest point, not a point ON every axis.
        if radii_equal {
            let max_residual = descriptors
                .iter()
                .map(|d| {
                    let q = d.axis_origin;
                    let u = d.axis;
                    let v = corner_apex - q;
                    let dot = v.x * u.x + v.y * u.y + v.z * u.z;
                    let perp = Vector3::new(v.x - dot * u.x, v.y - dot * u.y, v.z - dot * u.z);
                    (perp.x * perp.x + perp.y * perp.y + perp.z * perp.z).sqrt()
                })
                .fold(0.0_f64, f64::max);
            if max_residual > AXES_RESIDUAL_TOL {
                return Err(OperationError::BlendFailed(Box::new(
                    BlendFailure::VertexBlendUnsupported {
                        vertex: corner.id,
                        kind: corner_kind,
                        reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                    },
                )));
            }
        }

        // Outward direction at the corner: the original sharp vertex
        // sits *outside* the corner cavity — the segment from corner
        // apex to vertex points away from the solid material.
        // `corner_positions` snapshotted the vertex position before
        // per-edge surgery so the read is well-defined regardless of
        // whether the splice has since orphaned the vertex.
        let vertex_pos = corner_positions.get(&corner.id).copied().ok_or_else(|| {
            OperationError::InternalError(format!(
                "corner vertex {} missing from snapshot taken before fillet chains ran",
                corner.id
            ))
        })?;
        let outward_raw = vertex_pos - corner_apex;
        let mut vertex_outward = outward_raw.normalize().map_err(|_| {
            OperationError::BlendFailed(Box::new(BlendFailure::VertexBlendUnsupported {
                vertex: corner.id,
                kind: corner_kind,
                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
            }))
        })?;
        // Convexity sign of the corner-patch outward normal. For a CONVEX
        // corner the rolling-ball centre `corner_apex` sits INSIDE the
        // material and `vertex_pos - corner_apex` points out through the
        // rounded corner into free space — the correct face-outward
        // direction. For a CONCAVE (re-entrant) corner the ball centre lands
        // in the VOID (the removed pocket), so `vertex_pos - corner_apex`
        // points from the void back INTO the surrounding material; the cap's
        // outward normal must instead point INTO the pocket. Flip it. The
        // resulting sphere-face orientation is adjudicated by the watertight
        // + oriented certificate and the pocket-direction assertion in
        // `fillet_concave_three_edge_corner.rs`.
        if matches!(corner_kind, BlendVertexKind::ConcaveCorner { .. }) {
            vertex_outward = Vector3::new(-vertex_outward.x, -vertex_outward.y, -vertex_outward.z);
        }

        // CF-β.3.4 — mixed-kind dispatch. If `corner.id` already
        // carries a recorded *chamfer* blend on this solid (fillet-
        // second ordering), the corner's boundary is the heterogeneous
        // loop fillet-arc-rims ∪ chamfer-linear-rims. Route to the
        // eager-cap synthesizer rather than the apex-sphere or
        // triangular-NURBS path so a single mixed cap closes both
        // sides. Same-kind corners (the typical F5-α / F5-β paths)
        // fall through unchanged. Only the equal-radius arm of the
        // dispatcher routes through the synthesizer today; mixed
        // radii × mixed kinds is CF-β follow-up work.
        let has_prior_chamfer = model
            .solids
            .get(solid_id)
            .and_then(|s| s.vertex_blend_set(corner.id))
            .map(|set| set.contains(BlendKind::Chamfer))
            .unwrap_or(false);

        // Task #82 Slice 1 (whole-branch review MUST-FIX, cannot-lie hardening):
        // the CF-β.3.4 mixed-kind synthesizer below is derived for CONVEX corners
        // and would consume the concave-flipped `vertex_outward` (above) into
        // convex-tuned cap geometry. This concave + prior-chamfer combination is
        // unreachable today (lifecycle admits only pure ConcaveCorner{degree:3};
        // a vertex also carrying a chamfer classifies mixed-kind), but guard it
        // explicitly so a future scope widening cannot silently emit a corrupt
        // cap — refuse honestly instead.
        if has_prior_chamfer && matches!(corner_kind, BlendVertexKind::ConcaveCorner { .. }) {
            return Err(OperationError::BlendFailed(Box::new(
                BlendFailure::VertexBlendUnsupported {
                    vertex: corner.id,
                    kind: corner_kind,
                    reason: VertexBlendUnsupportedReason::MixedKindUnsupported {
                        existing: VertexBlendKindSet::single(BlendKind::Chamfer),
                        requested: BlendKind::Fillet,
                        detail: MixedKindRejectDetail::ConcaveOrCliff,
                    },
                },
            )));
        }

        if radii_equal && has_prior_chamfer {
            // Task 3B/3C review finding M4 — this CF-β.3.4 arm handles
            // the (3 arc, N line) rim mix: a fillet call that blends
            // ALL THREE corner edges at a vertex still carrying prior
            // chamfer cap rims in the side-registry (a degree > 3 cap
            // loop). It PREDATES the Task 3B shared retracted-cap
            // constructor (`retract_and_cap_mixed_corner`) and is
            // outside its (2,1)/(1,2) degree-3 contract, so it still
            // routes through the legacy synthesize/G1 dispatcher below
            // — including its pre-#72 un-retracted cap geometry.
            // Documented as-is; unifying the (3,N) mix onto the shared
            // constructor is follow-up work, not a Task 3C behaviour
            // change.
            //
            // Collect the per-fillet-face V-side cap arcs of this
            // call. For equal radii the sphere centre coincides with
            // `corner_apex`, so `find_cap_arc_edge_at_vertex` matches
            // by centre-coincidence and picks exactly the V-side cap.
            let mut fillet_rim_arcs: Vec<EdgeId> = Vec::with_capacity(face_ids.len());
            for fid in face_ids.iter() {
                let arc =
                    find_cap_arc_edge_at_vertex(model, *fid, corner_apex).ok_or_else(|| {
                        OperationError::BlendFailed(Box::new(
                            BlendFailure::VertexBlendUnsupported {
                                vertex: corner.id,
                                kind: corner_kind,
                                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
                            },
                        ))
                    })?;
                fillet_rim_arcs.push(arc);
            }
            let chamfer_rim_lines = super::mixed_kind_corner_cap::find_blend_cap_edges_at_vertex(
                model,
                solid_id,
                corner.id,
                BlendKind::Chamfer,
            );
            let mut cap_edges_with_kind: Vec<(EdgeId, super::mixed_kind_corner_cap::RimKind)> =
                fillet_rim_arcs
                    .iter()
                    .map(|&e| (e, super::mixed_kind_corner_cap::RimKind::ArcRim))
                    .collect();
            for line_eid in &chamfer_rim_lines {
                cap_edges_with_kind
                    .push((*line_eid, super::mixed_kind_corner_cap::RimKind::LinearRim));
            }
            // CF-γ.6.2 dispatcher (degree-3 mixed arm — fillet
            // closing a corner with a prior chamfer). `C0` keeps
            // CF-β planar cap synthesis (single FaceId wrapped in a
            // 1-element Vec). `G1` routes through the 3-sub-patch C0
            // synthesizer; CF-γ.6.3 lifts the seed CPs to the
            // coupled solver.
            let cap_face_ids: Vec<FaceId> = match seam_continuity {
                SeamContinuity::C0 => vec![
                    super::mixed_kind_corner_cap::synthesize_mixed_kind_corner_cap(
                        model,
                        solid_id,
                        corner.id,
                        &cap_edges_with_kind,
                        vertex_outward,
                        Tolerance::default().distance(),
                        BlendKind::Fillet,
                    )?,
                ],
                SeamContinuity::G1 => {
                    super::mixed_kind_corner_cap_g1::synthesize_mixed_kind_corner_cap_g1(
                        model,
                        solid_id,
                        corner.id,
                        &cap_edges_with_kind,
                        vertex_outward,
                        Tolerance::default().distance(),
                        BlendKind::Fillet,
                    )?
                }
            };
            new_faces.extend(cap_face_ids);
        } else if radii_equal {
            let face_id = apply_apex_sphere_corner(
                model,
                solid_id,
                corner.id,
                corner_kind,
                &face_ids,
                corner_apex,
                r0,
                vertex_outward,
            )?;
            new_faces.push(face_id);
        } else if matches!(corner_kind, BlendVertexKind::ConcaveCorner { .. }) {
            // Task #82 Slice 1 covers ONLY the equal-radius apex-sphere arm
            // for a re-entrant corner. The mixed-radii triangular-NURBS path
            // below is derived for the CONVEX octant and has not been
            // generalized to the re-entrant case; admitting a concave corner
            // there would risk emitting an incorrectly-oriented / mis-shaped
            // patch. Refuse with the true kind so `with_rollback` restores the
            // model rather than committing a corrupt shell.
            return Err(OperationError::BlendFailed(Box::new(
                BlendFailure::VertexBlendUnsupported {
                    vertex: corner.id,
                    kind: corner_kind,
                    reason: VertexBlendUnsupportedReason::MixedRadii,
                },
            )));
        } else {
            let cylinder_axes: [(Point3, Vector3, f64); 3] = [
                (
                    descriptors[0].axis_origin,
                    descriptors[0].axis,
                    descriptors[0].radius,
                ),
                (
                    descriptors[1].axis_origin,
                    descriptors[1].axis,
                    descriptors[1].radius,
                ),
                (
                    descriptors[2].axis_origin,
                    descriptors[2].axis,
                    descriptors[2].radius,
                ),
            ];
            let face_id = apply_triangular_nurbs_corner(
                model,
                solid_id,
                corner.id,
                vertex_pos,
                &face_ids,
                &cylinder_axes,
                corner_apex,
                vertex_outward,
            )?;
            new_faces.push(face_id);
        }
    }

    Ok(new_faces)
}

/// Re-stitch the topology around freshly created fillet faces.
///
/// Two-step pass:
/// 1. For each 4-sided fillet, run [`splice_blend_edge`] to:
///    - Replace the original edge `E` in F1's loop with `trim1` and
///      re-vertex F1's V0/V1 neighbours onto `v_t1_start`/`v_t1_end`.
///    - Symmetrically splice F2 with `trim2`.
///    - Insert `cap_v0` into F3 (the third face at V0) and `cap_v1`
///      into F4 (the third face at V1).
///    - Remove the now-orphaned original edge and original V0/V1
///      vertices from the model.
/// 2. File every new face in the shell of the faces beside it, so it takes part
///    in shell traversal (face-list, validation, etc.).
///
/// The 3-sided (zero-radius degenerate) path produces no surgery and is
/// correct as built — `create_trimmed_fillet_face` returns `None` in
/// that case and the loop here simply skips it.
fn update_adjacent_faces(
    model: &mut BRepModel,
    solid_id: SolidId,
    fillet_faces: &[FaceId],
    surgeries: &[BlendEdgeSurgery],
) -> OperationResult<()> {
    // Step 1 — register the new faces, and splice each blend edge.
    super::edge_blend_topology::file_in_shells(model, solid_id, fillet_faces)?;
    for surgery in surgeries {
        splice_blend_edge(model, solid_id, surgery)?;
    }

    // Step 2 — file the new faces in the shell of the faces beside them.
    super::edge_blend_topology::file_in_shells(model, solid_id, fillet_faces)
}

/// Assign persistent-id lineage to a fillet's output faces (#11, slice 40-E).
///
/// Each roll face derives from its source EDGE's canonical identity via
/// [`Role::FilletRoll`]; the edge identity in turn derives (via
/// [`BRepModel::blend_edge_source_pid`]) from the two faces it bordered, ordered
/// by PID. So the roll PID is stable across a radius MOULD — the neighbour face
/// PIDs do not move — and distinct per filleted edge. Corner patch faces,
/// synthesized at shared vertices with no single source edge, take a
/// deterministic [`Role::Generic`] PID from the host solid PID + an ordinal, so
/// replay reproduces them. The re-trimmed adjacent faces keep their FaceId
/// (splice mutates loops in place), so their pre-fillet PIDs survive untouched
/// and are intentionally NOT reassigned — that is what lets a mate or label
/// anchored to a filleted-and-adjacent face survive the operation.
fn assign_fillet_pids(
    model: &mut BRepModel,
    solid_id: SolidId,
    edge_to_face: &HashMap<EdgeId, FaceId>,
    edge_face_map: &HashMap<EdgeId, (FaceId, FaceId)>,
    fillet_faces: &[FaceId],
) {
    use crate::primitives::persistent_id::{PersistentId, Role};

    let mut roll_faces: HashSet<FaceId> = HashSet::with_capacity(edge_to_face.len());
    // Deterministic order over the filleted edges so any incidental minting
    // (a neighbour face without a prior PID) is replay-stable.
    let mut edges: Vec<(EdgeId, FaceId)> = edge_to_face.iter().map(|(&e, &f)| (e, f)).collect();
    edges.sort_unstable_by_key(|&(e, _)| e);
    for (edge_id, roll_face) in edges {
        let edge_pid = match edge_face_map.get(&edge_id) {
            Some(&(fa, fb)) => model.blend_edge_source_pid(fa, fb),
            None => {
                // No resolved neighbour pair (grounded edges always have one;
                // this is a defensive fallback) — a face-keyed root still gives
                // the roll a durable, distinct id.
                let seed = model.next_root_seed(&format!("fillet_edge:{edge_id}"));
                PersistentId::root(&seed)
            }
        };
        let fpid = PersistentId::derive(
            &[edge_pid],
            "fillet_edges",
            &Role::FilletRoll {
                source_edge_pid: edge_pid,
            },
        );
        model.set_face_pid(roll_face, fpid);
        roll_faces.insert(roll_face);
    }

    // Corner patch faces: no single source edge. Derive from the solid PID + a
    // stable ordinal (fillet_faces is built in a fixed construction order).
    let solid_pid = model.solid_pid(solid_id).unwrap_or_else(|| {
        let seed = model.next_root_seed("fillet_solid");
        PersistentId::root(&seed)
    });
    let mut ordinal = 0u32;
    for &f in fillet_faces {
        if roll_faces.contains(&f) || model.face_pid(f).is_some() {
            continue;
        }
        let role = Role::Generic {
            source_pid: solid_pid,
            label: format!("fillet_corner{ordinal}"),
        };
        let fpid = PersistentId::derive(&[solid_pid], "fillet_edges", &role);
        model.set_face_pid(f, fpid);
        ordinal += 1;
    }
}

/// By id: the order edges are blended in numbers the new faces, and a replay has
/// to number them the same.
fn in_order(edges: HashSet<EdgeId>) -> Vec<EdgeId> {
    let mut edges: Vec<EdgeId> = edges.into_iter().collect();
    edges.sort_unstable();
    edges
}

/// The edges a call for `edges` rounds: those, and what its propagation adds. A
/// tangent run stops where the next edge bends the other way, convex after concave or
/// the reverse, and where the next is a crease between two earlier rounds that the ball
/// is too big for; a fillet recorded before corners of both kinds were made goes on.
pub(super) fn run_of(
    model: &BRepModel,
    edges: Vec<EdgeId>,
    options: &FilletOptions,
) -> OperationResult<Vec<EdgeId>> {
    let one_way = options.mixed_corner != MixedCornerShape::Refuse;
    match options.propagation {
        PropagationMode::Tangent if one_way => propagate_tangent_edges(model, edges, &|e, next| {
            let r = constant_radius(&options.fillet_type, e, &HashMap::new());
            super::edge_classification::runs_on(model, e, next)
                && !r.is_some_and(|r| too_narrow(model, next, r))
        }),
        mode => propagate_edge_selection(model, edges, mode),
    }
}

/// Propagate edge selection based on mode
pub(super) fn propagate_edge_selection(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
    mode: PropagationMode,
) -> OperationResult<Vec<EdgeId>> {
    match mode {
        PropagationMode::None => Ok(initial_edges),
        PropagationMode::Tangent => propagate_tangent_edges(model, initial_edges, &|_, _| true),
        PropagationMode::Smooth => propagate_smooth_edges(model, initial_edges),
        PropagationMode::All => propagate_all_edges(model, initial_edges),
    }
}

/// Propagate along tangent edges, from one to the next where the ball `goes_on`.
fn propagate_tangent_edges(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
    goes_on: &dyn Fn(EdgeId, EdgeId) -> bool,
) -> OperationResult<Vec<EdgeId>> {
    let mut result = HashSet::new();
    let mut to_process: Vec<EdgeId> = initial_edges.clone();

    // Add initial edges
    for &edge in &initial_edges {
        result.insert(edge);
    }

    while let Some(current_edge_id) = to_process.pop() {
        let current_edge = model
            .edges
            .get(current_edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

        // Get vertices of current edge
        let vertices = [current_edge.start_vertex, current_edge.end_vertex];

        for vertex_id in vertices {
            // Find all edges connected to this vertex
            let connected_edges = find_edges_at_vertex(model, vertex_id)?;

            for &connected_edge_id in &connected_edges {
                if !result.contains(&connected_edge_id) {
                    // Check if edges are tangent
                    if are_edges_tangent(model, current_edge_id, connected_edge_id)?
                        && goes_on(current_edge_id, connected_edge_id)
                    {
                        result.insert(connected_edge_id);
                        to_process.push(connected_edge_id);
                    }
                }
            }
        }
    }

    Ok(in_order(result))
}

/// Whether an edge goes straight on into another at a corner they share: out of the
/// corner they go opposite ways, to about 5.7 degrees. Two that leave it side by side
/// meet in a cusp, and neither goes on into the other.
fn are_edges_tangent(
    model: &BRepModel,
    edge1_id: EdgeId,
    edge2_id: EdgeId,
) -> OperationResult<bool> {
    let missing = |which| OperationError::InvalidGeometry(format!("{which} not found"));
    let edge1 = model.edges.get(edge1_id).ok_or_else(|| missing("Edge1"))?;
    let edge2 = model.edges.get(edge2_id).ok_or_else(|| missing("Edge2"))?;
    for corner in [edge1.start_vertex, edge1.end_vertex] {
        if corner != edge2.start_vertex && corner != edge2.end_vertex {
            continue;
        }
        let out1 = unit_dir_from_vertex(model, edge1_id, corner)?;
        let out2 = unit_dir_from_vertex(model, edge2_id, corner)?;
        if (-out1).angle(&out2).is_ok_and(|a| a < 0.1) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Find all edges connected to a vertex
fn find_edges_at_vertex(model: &BRepModel, vertex_id: VertexId) -> OperationResult<Vec<EdgeId>> {
    // Use the efficient edges_at_vertex method
    let edges = model.edges.edges_at_vertex(vertex_id).to_vec();

    Ok(edges)
}

/// Propagate along smooth edges
fn propagate_smooth_edges(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
) -> OperationResult<Vec<EdgeId>> {
    let mut result = HashSet::new();
    let mut to_process: Vec<EdgeId> = initial_edges.clone();

    // Add initial edges
    for &edge in &initial_edges {
        result.insert(edge);
    }

    while let Some(current_edge_id) = to_process.pop() {
        // Get faces adjacent to current edge
        let (face1_id, face2_id) = match get_adjacent_faces_safe(model, current_edge_id) {
            Ok(faces) => faces,
            Err(_) => continue, // Skip boundary edges
        };

        // Find edges that share faces with current edge
        let connected_edges =
            find_smooth_connected_edges(model, current_edge_id, face1_id, face2_id)?;

        for connected_edge_id in connected_edges {
            if !result.contains(&connected_edge_id) {
                // Check G1 continuity
                if check_g1_continuity(model, current_edge_id, connected_edge_id)? {
                    result.insert(connected_edge_id);
                    to_process.push(connected_edge_id);
                }
            }
        }
    }

    Ok(in_order(result))
}

/// Get adjacent faces (safe version that doesn't error on boundary edges)
pub(super) fn get_adjacent_faces_safe(
    model: &BRepModel,
    edge_id: EdgeId,
) -> OperationResult<(FaceId, FaceId)> {
    // Linear face scan: O(F) per call, but the caller invokes this once
    // per filleted edge and the model rarely exceeds a few thousand
    // faces. A face-edge incidence index would shave this to O(1) but
    // adds maintenance overhead on every topology mutation; the trade
    // is not worthwhile until profiling proves otherwise.
    let mut adjacent_faces = Vec::new();

    // Iterate through all faces by index
    for face_id in 0..model.faces.slot_count() as u32 {
        if let Some(face) = model.faces.get(face_id) {
            if face_contains_edge(model, face, edge_id)? {
                adjacent_faces.push(face_id);
            }
        }
    }

    match adjacent_faces.len() {
        2 => Ok((adjacent_faces[0], adjacent_faces[1])),
        _ => Err(OperationError::InvalidGeometry(
            "Not an interior edge".to_string(),
        )),
    }
}

/// Find edges connected through smooth faces
fn find_smooth_connected_edges(
    model: &BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
) -> OperationResult<Vec<EdgeId>> {
    let mut connected_edges = Vec::new();

    // Get all edges of both faces
    let face1 = model
        .faces
        .get(face1_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Face1 not found".to_string()))?;
    let face2 = model
        .faces
        .get(face2_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Face2 not found".to_string()))?;

    // Get edges from face loops
    let mut face_edges = HashSet::new();

    // Add edges from face1
    if let Some(outer_loop) = model.loops.get(face1.outer_loop) {
        for &e in &outer_loop.edges {
            if e != edge_id {
                face_edges.insert(e);
            }
        }
    }

    // Add edges from face2
    if let Some(outer_loop) = model.loops.get(face2.outer_loop) {
        for &e in &outer_loop.edges {
            if e != edge_id {
                face_edges.insert(e);
            }
        }
    }

    connected_edges.extend(face_edges);
    Ok(connected_edges)
}

/// Check G1 continuity between edges
fn check_g1_continuity(
    model: &BRepModel,
    edge1_id: EdgeId,
    edge2_id: EdgeId,
) -> OperationResult<bool> {
    // Get faces adjacent to each edge
    let (face1a, face1b) = match get_adjacent_faces_safe(model, edge1_id) {
        Ok(faces) => faces,
        Err(_) => return Ok(false),
    };

    let (face2a, face2b) = match get_adjacent_faces_safe(model, edge2_id) {
        Ok(faces) => faces,
        Err(_) => return Ok(false),
    };

    // Check if they share a face
    let shared_face = if face1a == face2a || face1a == face2b {
        Some(face1a)
    } else if face1b == face2a || face1b == face2b {
        Some(face1b)
    } else {
        None
    };

    if shared_face.is_some() {
        // If edges share a face and are connected, check tangent continuity
        are_edges_tangent(model, edge1_id, edge2_id)
    } else {
        Ok(false)
    }
}

/// Propagate to all connected edges
fn propagate_all_edges(
    model: &BRepModel,
    initial_edges: Vec<EdgeId>,
) -> OperationResult<Vec<EdgeId>> {
    let mut result = HashSet::new();
    let mut to_process: Vec<EdgeId> = initial_edges.clone();

    // Add initial edges
    for &edge in &initial_edges {
        result.insert(edge);
    }

    while let Some(current_edge_id) = to_process.pop() {
        let current_edge = model
            .edges
            .get(current_edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

        // Get vertices of current edge
        let vertices = [current_edge.start_vertex, current_edge.end_vertex];

        for vertex_id in vertices {
            // Find all edges connected to this vertex
            let connected_edges = find_edges_at_vertex(model, vertex_id)?;

            for &connected_edge_id in &connected_edges {
                if !result.contains(&connected_edge_id) {
                    result.insert(connected_edge_id);
                    to_process.push(connected_edge_id);
                }
            }
        }
    }

    Ok(in_order(result))
}

/// Group edges into continuous chains by shared vertices.
///
/// Two edges in `edges` are in the same chain when they share a start or end
/// vertex (transitive closure). Implemented via union-find on the input
/// edges, indexed by vertex incidence. Edges that do not connect to any
/// other input edge are returned as singleton chains.
///
/// Chains preserve no particular order within themselves — `create_fillet_chain`
/// re-resolves edge adjacency per-edge anyway. This grouping ensures multi-edge
/// fillet runs (e.g., all 12 edges of a box selected together) emit a single
/// fillet patch family rather than 12 disjoint cylinders that don't share
/// transition surfaces.
fn group_edges_into_chains(
    model: &BRepModel,
    edges: &[EdgeId],
) -> OperationResult<Vec<Vec<EdgeId>>> {
    if edges.is_empty() {
        return Ok(Vec::new());
    }

    // Build vertex -> list of edge indices incidence map.
    let mut vertex_to_edges: HashMap<VertexId, Vec<usize>> = HashMap::new();
    for (idx, &edge_id) in edges.iter().enumerate() {
        let edge = model
            .edges
            .get(edge_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
        vertex_to_edges
            .entry(edge.start_vertex)
            .or_default()
            .push(idx);
        vertex_to_edges
            .entry(edge.end_vertex)
            .or_default()
            .push(idx);
    }

    // Union-find over edge indices.
    let mut parent: Vec<usize> = (0..edges.len()).collect();
    fn find(parent: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while parent[r] != r {
            r = parent[r];
        }
        // Path compression.
        let mut cur = x;
        while parent[cur] != r {
            let next = parent[cur];
            parent[cur] = r;
            cur = next;
        }
        r
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[ra] = rb;
        }
    }
    for incident in vertex_to_edges.values() {
        if let Some(&first) = incident.first() {
            for &other in &incident[1..] {
                union(&mut parent, first, other);
            }
        }
    }

    // Bucket edge indices by their root, in the order the chains first occur.
    let mut place: HashMap<usize, usize> = HashMap::new();
    let mut chains: Vec<Vec<EdgeId>> = Vec::new();
    for (idx, &edge_id) in edges.iter().enumerate() {
        let root = find(&mut parent, idx);
        let at = *place.entry(root).or_insert(chains.len());
        match chains.get_mut(at) {
            Some(chain) => chain.push(edge_id),
            None => chains.push(vec![edge_id]),
        }
    }
    Ok(chains)
}

/// Get faces adjacent to an edge in a solid
pub(super) fn get_adjacent_faces(
    model: &BRepModel,
    solid_id: SolidId,
    edge_id: EdgeId,
) -> OperationResult<(FaceId, FaceId)> {
    // Get the solid.
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Solid not found".to_string()))?;

    // Search this solid's OUTER shell and every INNER (void) shell for the
    // faces that use this edge. A boolean — e.g. a drilled through-hole — can
    // place a blend edge's face on an inner shell; the old outer-shell-only
    // scan then found zero faces and aborted the whole fillet with "edge not
    // found in any face". Scoping to THIS solid's shells (rather than the
    // entire face store) excludes consumed-operand orphan faces that would
    // otherwise over-count the edge's incidence.
    let mut shell_ids = Vec::with_capacity(1 + solid.inner_shells.len());
    shell_ids.push(solid.outer_shell);
    shell_ids.extend_from_slice(&solid.inner_shells);
    shell_ids.extend_from_slice(&solid.peer_shells);

    let mut adjacent_faces = Vec::new();
    for shell_id in shell_ids {
        let Some(shell) = model.shells.get(shell_id) else {
            continue;
        };
        for &face_id in &shell.faces {
            let face = model
                .faces
                .get(face_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;
            if face_contains_edge(model, face, edge_id)? {
                adjacent_faces.push(face_id);
            }
        }
    }

    // An edge should be shared by exactly two faces in a manifold solid
    match adjacent_faces.len() {
        2 => Ok((adjacent_faces[0], adjacent_faces[1])),
        0 => Err(OperationError::InvalidGeometry(
            "Edge not found in any face".to_string(),
        )),
        1 => Err(OperationError::InvalidGeometry(
            "Edge is boundary - only one adjacent face".to_string(),
        )),
        n => Err(OperationError::InvalidGeometry(format!(
            "Non-manifold edge with {} adjacent faces",
            n
        ))),
    }
}

/// Check if a face contains a specific edge
fn face_contains_edge(
    model: &BRepModel,
    face: &Face,
    target_edge_id: EdgeId,
) -> OperationResult<bool> {
    // Check outer loop
    let outer_loop = model
        .loops
        .get(face.outer_loop)
        .ok_or_else(|| OperationError::InvalidGeometry("Outer loop not found".to_string()))?;

    for &edge_id in &outer_loop.edges {
        if edge_id == target_edge_id {
            return Ok(true);
        }
    }

    // Check inner loops (holes)
    for &inner_loop_id in &face.inner_loops {
        let inner_loop = model
            .loops
            .get(inner_loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Inner loop not found".to_string()))?;

        for &edge_id in &inner_loop.edges {
            if edge_id == target_edge_id {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// Get edges connected to a vertex in a solid.
///
/// Walks the solid's shells, scans each face's outer and inner loops,
/// and collects every edge that has the given vertex as either its start or
/// end vertex. Result is deduplicated.
fn get_edges_at_vertex(
    model: &BRepModel,
    solid_id: SolidId,
    vertex_id: VertexId,
) -> OperationResult<Vec<EdgeId>> {
    let solid = model
        .solids
        .get(solid_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Solid not found".to_string()))?;

    let mut seen: HashSet<EdgeId> = HashSet::new();
    let visit_loop = |loop_id: crate::primitives::r#loop::LoopId,
                      seen: &mut HashSet<EdgeId>|
     -> OperationResult<()> {
        let l = model
            .loops
            .get(loop_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Loop not found".to_string()))?;
        for &edge_id in &l.edges {
            let edge = model
                .edges
                .get(edge_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;
            if edge.start_vertex == vertex_id || edge.end_vertex == vertex_id {
                seen.insert(edge_id);
            }
        }
        Ok(())
    };

    // The first shell with any: the outer one, a void's, or another body's.
    for shell_id in solid.all_shells() {
        let shell = model
            .shells
            .get(shell_id)
            .ok_or_else(|| OperationError::InvalidGeometry("Shell not found".to_string()))?;
        for &face_id in &shell.faces {
            let face = model
                .faces
                .get(face_id)
                .ok_or_else(|| OperationError::InvalidGeometry("Face not found".to_string()))?;
            for loop_id in face.all_loops() {
                visit_loop(loop_id, &mut seen)?;
            }
        }
        if !seen.is_empty() {
            break;
        }
    }

    Ok(seen.into_iter().collect())
}

/// Compute the signed dihedral angle between two faces at an edge.
///
/// The sign of the returned angle is a geometric invariant of the
/// edge — positive ⇒ convex (solid sticks out), negative ⇒ concave
/// (interior corner) — **iff** the inputs to `robust_face_angle` are
/// (a) the outward face normals (not the raw surface normals) and
/// (b) the edge tangent rotated into one face's CCW loop direction.
/// Both corrections are applied here: normals come from
/// `get_face_oriented_normal` which multiplies by
/// `face.orientation.sign()`, and the tangent is oriented into `face1`'s
/// CCW loop direction by `edge_classification::geometry_signed_edge_tangent`
/// — which derives the handedness from `face1`'s outward normal + interior
/// geometry rather than the stored loop-winding flag (Fix A), so a boolean
/// Difference that left the loop flag inconsistent with the flipped normal
/// no longer mis-signs the dihedral.
pub(super) fn compute_face_angle(
    model: &BRepModel,
    edge_id: EdgeId,
    face1_id: FaceId,
    face2_id: FaceId,
) -> OperationResult<f64> {
    let edge = model
        .edges
        .get(edge_id)
        .ok_or_else(|| OperationError::InvalidGeometry("Edge not found".to_string()))?;

    let edge_midpoint = edge.evaluate(0.5, &model.curves)?;
    let face1_normal = get_face_oriented_normal(model, face1_id, &edge_midpoint)?;
    let face2_normal = get_face_oriented_normal(model, face2_id, &edge_midpoint)?;

    // Fix A: tangent handedness from face1's outward normal + interior
    // geometry, not the (Difference-stale) loop flag. See
    // `edge_classification::geometry_signed_edge_tangent`.
    let edge_tangent = crate::operations::edge_classification::geometry_signed_edge_tangent(
        model,
        edge_id,
        face1_id,
        &face1_normal,
        &edge_midpoint,
    )?;

    robust_face_angle(
        &face1_normal,
        &face2_normal,
        &edge_tangent,
        &Tolerance::default(),
    )
    .map_err(|e| OperationError::NumericalError(format!("Failed to compute face angle: {:?}", e)))
}

/// Validate fillet inputs
fn validate_fillet_inputs(
    model: &BRepModel,
    solid_id: SolidId,
    edges: &[EdgeId],
    options: &FilletOptions,
) -> OperationResult<()> {
    // Check solid exists
    if model.solids.get(solid_id).is_none() {
        return Err(OperationError::InvalidGeometry(format!(
            "validate_fillet_inputs: solid {} not found",
            solid_id
        )));
    }

    // Reject empty edge lists up front — every fillet operation requires at
    // least one edge to round.
    if edges.is_empty() {
        return Err(OperationError::InvalidGeometry(
            "validate_fillet_inputs: edges list is empty".to_string(),
        ));
    }

    // Check edges exist
    for &edge_id in edges {
        if model.edges.get(edge_id).is_none() {
            return Err(OperationError::InvalidGeometry(format!(
                "validate_fillet_inputs: edge {} not found",
                edge_id
            )));
        }
    }

    // Validate option-driven parameters: radius must exceed tolerance to be
    // geometrically meaningful, otherwise the resulting blend collapses to a
    // numerical artifact rather than a real round.
    let tol = options.common.tolerance.distance();
    if !options.radius.is_finite() || options.radius <= tol {
        return Err(OperationError::InvalidGeometry(format!(
            "validate_fillet_inputs: radius {:.6} is not greater than tolerance {:.3e}",
            options.radius, tol
        )));
    }

    // For variable-radius / chord-based / setback fillets, defer per-segment
    // radius validation to the variant-specific code paths; constant fillets
    // are already covered above.
    match &options.fillet_type {
        FilletType::Constant(r) => {
            if !r.is_finite() || *r <= tol {
                return Err(OperationError::InvalidGeometry(format!(
                    "validate_fillet_inputs: Constant fillet radius {:.6} \
                     is not greater than tolerance {:.3e}",
                    r, tol
                )));
            }
        }
        FilletType::PerEdgeConstant(map) => {
            // F5-β.5: structural validation for the per-edge variant.
            // Surfaces as `InvalidInput` because every failure mode
            // here is caller-side (wrong DTO shape, missing or extra
            // edges, non-finite or non-positive radius).
            if map.is_empty() {
                return Err(OperationError::InvalidInput {
                    parameter: "fillet_type.PerEdgeConstant".into(),
                    expected: "non-empty per-edge radius map".into(),
                    received: "empty map".into(),
                });
            }
            // Coverage: every selected edge must have an entry.
            let selection: HashSet<EdgeId> = edges.iter().copied().collect();
            for &edge_id in edges {
                if !map.contains_key(&edge_id) {
                    return Err(OperationError::InvalidInput {
                        parameter: "fillet_type.PerEdgeConstant".into(),
                        expected: "radius entry for every selected edge".into(),
                        received: format!("edge {} has no radius entry", edge_id),
                    });
                }
            }
            // No extras: every map key must correspond to a selected
            // edge. Catches typos in caller-supplied edge ids and
            // stale entries from interactive UIs that mutate the
            // selection after the radius dictionary was built.
            for &mapped_id in map.keys() {
                if !selection.contains(&mapped_id) {
                    return Err(OperationError::InvalidInput {
                        parameter: "fillet_type.PerEdgeConstant".into(),
                        expected: "no extra map entries beyond the selection".into(),
                        received: format!(
                            "edge {} has a radius entry but is not in the selection",
                            mapped_id
                        ),
                    });
                }
            }
            // Per-entry radius validity. Tolerance-aware so a
            // sub-tolerance "round" can't slip past as 1e-15 and
            // collapse into a numerical artifact downstream.
            for (&edge_id, &r) in map.iter() {
                if !r.is_finite() || r <= tol {
                    return Err(OperationError::InvalidInput {
                        parameter: format!("fillet_type.PerEdgeConstant[{}]", edge_id),
                        expected: format!("finite radius > tolerance ({:.3e})", tol),
                        received: format!("{r}"),
                    });
                }
            }
        }
        FilletType::PerEdgeProfile(map) => {
            // F5-β.5.6: structural validation for the per-edge
            // mixed-kind variant. Same coverage / no-extras
            // contract as `PerEdgeConstant`, but each entry is
            // a `BlendRadius` profile so the per-entry validity
            // check needs to descend into the variant.
            if map.is_empty() {
                return Err(OperationError::InvalidInput {
                    parameter: "fillet_type.PerEdgeProfile".into(),
                    expected: "non-empty per-edge profile map".into(),
                    received: "empty map".into(),
                });
            }
            // Coverage: every selected edge must have an entry.
            let selection: HashSet<EdgeId> = edges.iter().copied().collect();
            for &edge_id in edges {
                if !map.contains_key(&edge_id) {
                    return Err(OperationError::InvalidInput {
                        parameter: "fillet_type.PerEdgeProfile".into(),
                        expected: "profile entry for every selected edge".into(),
                        received: format!("edge {} has no profile entry", edge_id),
                    });
                }
            }
            // No extras: every map key must correspond to a
            // selected edge.
            for &mapped_id in map.keys() {
                if !selection.contains(&mapped_id) {
                    return Err(OperationError::InvalidInput {
                        parameter: "fillet_type.PerEdgeProfile".into(),
                        expected: "no extra map entries beyond the selection".into(),
                        received: format!(
                            "edge {} has a profile entry but is not in the selection",
                            mapped_id
                        ),
                    });
                }
            }
            // Per-entry profile validity. Radius(Constant) +
            // Radius(Linear) share a finite/positive/tolerance
            // check; Radius(Variable) delegates to the per-station
            // validator with a per-edge label so the failing
            // parameter names the offending edge. F5-β.5.7: Chord
            // gets its own finite/positive/tolerance gate using
            // the raw chord length (the radius derivation happens
            // at the `resolve_chord_radii` seam, which needs the
            // dihedral this validator does not measure, but a
            // non-positive chord is meaningless on its face).
            for (&edge_id, profile) in map.iter() {
                match profile {
                    EdgeFilletProfile::Radius(BlendRadius::Constant(r)) => {
                        if !r.is_finite() || *r <= tol {
                            return Err(OperationError::InvalidInput {
                                parameter: format!(
                                    "fillet_type.PerEdgeProfile[{}].Constant",
                                    edge_id
                                ),
                                expected: format!("finite radius > tolerance ({:.3e})", tol),
                                received: format!("{r}"),
                            });
                        }
                    }
                    EdgeFilletProfile::Radius(
                        BlendRadius::Linear { start, end } | BlendRadius::Eased { start, end },
                    ) => {
                        if !start.is_finite() || *start <= tol {
                            return Err(OperationError::InvalidInput {
                                parameter: format!(
                                    "fillet_type.PerEdgeProfile[{}].Linear.start",
                                    edge_id
                                ),
                                expected: format!("finite radius > tolerance ({:.3e})", tol),
                                received: format!("{start}"),
                            });
                        }
                        if !end.is_finite() || *end <= tol {
                            return Err(OperationError::InvalidInput {
                                parameter: format!(
                                    "fillet_type.PerEdgeProfile[{}].Linear.end",
                                    edge_id
                                ),
                                expected: format!("finite radius > tolerance ({:.3e})", tol),
                                received: format!("{end}"),
                            });
                        }
                    }
                    EdgeFilletProfile::Radius(BlendRadius::Variable(samples)) => {
                        let label = format!("fillet_type.PerEdgeProfile[{}].Variable", edge_id);
                        validate_variable_stations_labelled(samples, &label)?;
                    }
                    EdgeFilletProfile::Chord(c) => {
                        if !c.is_finite() || *c <= tol {
                            return Err(OperationError::InvalidInput {
                                parameter: format!("fillet_type.PerEdgeProfile[{}].Chord", edge_id),
                                expected: format!("finite chord length > tolerance ({:.3e})", tol),
                                received: format!("{c}"),
                            });
                        }
                    }
                }
            }
        }
        _ => {
            // Variant-specific validators handle their own radius checks.
        }
    }

    Ok(())
}

/// Validate filleted solid via the kernel's parallel B-Rep validator.
///
/// Runs `Standard`-level validation (topology connectivity + basic geometry
/// checks) on the solid that just received fillet faces. Returns
/// `OperationError::TopologyError` when validation fails so callers can
/// surface the issue rather than silently produce a malformed solid. An edge
/// that ends short of its vertex is one only for a blend that `holds` to the
/// faces it ends on: those recorded before that was measured replay as they
/// were made.
pub(super) fn validate_filleted_solid(
    model: &BRepModel,
    solid_id: SolidId,
    holds: bool,
) -> OperationResult<()> {
    // Solid existence is a precondition here; if the caller passed an
    // unknown id, treat that as an internal logic error.
    if model.solids.get(solid_id).is_none() {
        return Err(OperationError::InvalidGeometry(format!(
            "validate_filleted_solid: solid {} not found",
            solid_id
        )));
    }
    // #29 — scope the verdict to the filleted solid (see chamfer's
    // mirror of this and `validate_solid_scoped`). An unrelated solid's
    // pre-existing defect must not fail this fillet.
    let mut result = crate::primitives::validation::validate_solid_scoped(
        model,
        solid_id,
        Tolerance::default(),
        crate::primitives::validation::ValidationLevel::Standard,
    );
    if !holds {
        result.errors.retain(|e| {
            !matches!(
                e,
                crate::primitives::validation::ValidationError::EdgeShort { .. }
            )
        });
        result.is_valid = result.errors.is_empty();
    }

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
        return Err(OperationError::TopologyError(format!(
            "filleted solid failed validation ({} error(s)): {}",
            result.errors.len(),
            summary
        )));
    }

    // D-1 (dogfood-diag-api-blend, divergence site #2) — GEOMETRIC
    // closure gate. The combinatorial validation above accepts a solid
    // whose loops all close and whose B-Rep Euler count is legal while
    // the trim GEOMETRY is self-crossing — the sequential-adjacent
    // fillet family tessellates to an open sliver mess (mesh χ = 0,
    // hundreds of boundary chords) yet sailed through here. Require
    // mesh-level closure at a COARSE chord (0.1 — the same chord the
    // `certify_solid` watertight dimension uses, far coarser than the
    // 0.001 display default, so this stays cheap and op-accepts can
    // never contradict the certificate's watertight verdict). Runs
    // inside the op on one solid — NOT as an ambient sync certificate
    // under the write lock (autocert-perf-regression constraint).
    //
    // Skipped while a partial-mixed corner is pending: the protocol's
    // intermediate state is EXPECTEDLY open at the corner (the same
    // carve-out the CF-β.4 error filter above applies).
    if pending.is_empty() {
        validate_blend_geometric_closure(model, solid_id, "filleted")?;
    }
    Ok(())
}

/// D-1 — shared mesh-level closure gate for the blend post-flights.
///
/// A blend result must tessellate to a CLOSED mesh at coarse chord;
/// boundary chords mean the surgery emitted self-crossing / gapped trim
/// geometry (combinatorially valid, geometrically open). Erring here
/// hands control back to `with_rollback`, which restores the pre-call
/// model — the caller gets a typed refusal instead of a corrupt solid.
pub(super) fn validate_blend_geometric_closure(
    model: &BRepModel,
    solid_id: SolidId,
    op_label: &str,
) -> OperationResult<()> {
    match crate::harness::watertight::manifold_report(model, solid_id, 0.1, 1e-6) {
        Some(r) => blend_closure_verdict(&r, op_label, solid_id),
        None => Err(OperationError::InvalidBRep(format!(
            "{op_label} solid {} tessellates to an empty mesh — the blend result \
             has no renderable geometry; the operation is refused and rolled back",
            solid_id
        ))),
    }
}

/// The closure decision itself, split out from the tessellation so it can be
/// driven from a report a test builds directly.
///
/// It has ONE production call site, [`validate_blend_geometric_closure`] above.
/// Gating on `closed` rather than on `boundary_edges` is what makes the
/// post-flight agree with the certificate: `ManifoldReport::closed` is false
/// both when the mesh leaks AND when the tessellator's weld could not address
/// some vertices, and a blend that produced the latter must be rolled back
/// rather than handed back. Both counts are named in the refusal so a
/// refusal-only failure never reports "0 boundary mesh edge(s)" as its reason.
fn blend_closure_verdict(
    report: &crate::harness::watertight::ManifoldReport,
    op_label: &str,
    solid_id: SolidId,
) -> OperationResult<()> {
    if report.closed {
        return Ok(());
    }
    Err(OperationError::InvalidBRep(format!(
        concat!(
            "{} solid {} is combinatorially valid but geometrically OPEN: ",
            "{} boundary mesh edge(s) and {} vertices the weld could not address, ",
            "at coarse-chord tessellation (mesh χ = {}). The blend surgery ",
            "produced self-crossing or gapped trim geometry, or samples the weld ",
            "grid cannot index; the operation is refused and rolled back"
        ),
        op_label,
        solid_id,
        report.boundary_edges,
        report.refused_weld_vertices,
        report.euler_characteristic
    )))
}

/// Whether `radius` is one: more than nothing, and a number.
fn validate_fillet_radius(radius: f64) -> OperationResult<()> {
    if radius.is_finite() && radius > 0.0 {
        Ok(())
    } else {
        Err(OperationError::InvalidRadius(radius))
    }
}

#[cfg(test)]
mod blend_closure_verdict_tests {
    //! The blend post-flight's closure decision, one case per outcome.
    //!
    //! `blend_closure_verdict` has ONE production call site,
    //! [`super::validate_blend_geometric_closure`], which is the post-flight
    //! every fillet and chamfer runs before handing a solid back. The decision
    //! is split out from the tessellation precisely so the refusal-only case is
    //! constructible: no B-Rep solid tessellates to a mesh with refused weld
    //! vertices (it takes a NaN coordinate or a part wider than 7.2e10 mm), so
    //! driving the gate through `validate_blend_geometric_closure` could never
    //! reach that arm. Building the report directly does.
    use super::blend_closure_verdict;
    use crate::harness::watertight::ManifoldReport;

    /// A report that is closed and clean apart from the fields a case sets.
    fn clean_report() -> ManifoldReport {
        ManifoldReport {
            triangles: 4,
            degenerate_triangles: 0,
            welded_vertices: 4,
            undirected_edges: 6,
            boundary_edges: 0,
            nonmanifold_edges: 0,
            inconsistent_directed_edges: 0,
            components: 1,
            euler_characteristic: 2,
            boundary_edges_by_face: Vec::new(),
            nonmanifold_edges_by_face: Vec::new(),
            inconsistent_edges_by_face: Vec::new(),
            refused_weld_vertices: 0,
            closed: true,
            manifold: true,
            oriented: true,
            component_tallies: Vec::new(),
            triangle_component: Vec::new(),
        }
    }

    #[test]
    fn a_closed_report_passes_the_post_flight() {
        assert!(
            blend_closure_verdict(&clean_report(), "filleted", 1).is_ok(),
            "a closed blend result must be handed back"
        );
    }

    /// The arm this task added: no boundary edge at all, but the weld could not
    /// address a vertex, so the mesh's index topology is weaker than the count
    /// suggests. The blend must be REFUSED, and the reason must name the
    /// refusal - reporting "0 boundary mesh edge(s)" and nothing else would be
    /// an unactionable verdict.
    #[test]
    fn a_refusal_only_report_is_refused_and_says_why() {
        let report = ManifoldReport {
            refused_weld_vertices: 1,
            closed: false,
            ..clean_report()
        };
        let err = blend_closure_verdict(&report, "filleted", 7);
        let msg = match err {
            Ok(()) => String::new(),
            Err(e) => format!("{e}"),
        };
        assert!(
            !msg.is_empty(),
            "a report the weld could not fully address must be refused, not passed"
        );
        assert!(
            msg.contains("0 boundary mesh edge(s) and 1 vertices the weld could not address"),
            "the refusal must name the refused count beside the edge count: {msg}"
        );
        assert!(
            !msg.contains("  "),
            "the refusal must not carry a run of spaces: {msg}"
        );
    }

    /// The pre-existing arm still reads the same way.
    #[test]
    fn an_open_report_is_refused_naming_the_boundary_edges() {
        let report = ManifoldReport {
            boundary_edges: 47,
            closed: false,
            ..clean_report()
        };
        let msg = match blend_closure_verdict(&report, "chamfered", 3) {
            Ok(()) => String::new(),
            Err(e) => format!("{e}"),
        };
        assert!(
            msg.contains("47 boundary mesh edge(s)"),
            "an open mesh must still be named by its boundary count: {msg}"
        );
        assert!(
            msg.contains("chamfered"),
            "the op label must survive: {msg}"
        );
        assert!(!msg.contains("  "), "no run of spaces: {msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::Line;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Build a 1m × 1m × 1m box and return its solid id.
    fn build_unit_box(model: &mut BRepModel) -> SolidId {
        let mut builder = TopologyBuilder::new(model);
        match builder.create_box_3d(1.0, 1.0, 1.0).expect("box") {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid, got {other:?}"),
        }
    }

    /// Add a line edge between two new vertices and return its id along
    /// with both vertex ids.
    fn add_simple_edge(
        model: &mut BRepModel,
        from: Point3,
        to: Point3,
    ) -> (EdgeId, VertexId, VertexId) {
        let v0 = model.vertices.add(from.x, from.y, from.z);
        let v1 = model.vertices.add(to.x, to.y, to.z);
        let line = Line::new(from, to);
        let curve_id = model.curves.add(Box::new(line));
        let edge = Edge::new_auto_range(0, v0, v1, curve_id, EdgeOrientation::Forward);
        let edge_id = model.edges.add(edge);
        (edge_id, v0, v1)
    }

    // -------------------------------------------------------------------
    // FilletOptions / FilletType / PropagationMode / FilletQuality
    // -------------------------------------------------------------------

    #[test]
    fn fillet_options_default_radius_is_five() {
        let opts = FilletOptions::default();
        assert!((opts.radius - 5.0).abs() < 1e-12);
        assert!(matches!(opts.fillet_type, FilletType::Constant(r) if (r - 5.0).abs() < 1e-12));
        assert_eq!(opts.propagation, PropagationMode::Tangent);
        assert!(opts.preserve_edges);
        assert_eq!(opts.quality, FilletQuality::Standard);
    }

    /// AUDIT 2026-09-03 — this test used to be
    /// `fillet_type_function_clone_falls_back_to_constant_five`, and
    /// it pinned a lie: cloning a `Function` produced
    /// `Constant(5.0)`, a DIFFERENT fillet, with nothing anywhere
    /// saying so. `FilletOptions` derives `Clone` and the recorder /
    /// replay paths clone it, so the substitution was reachable.
    /// A clone is now the same schedule (`Arc::clone`), sampled to
    /// prove it — not merely the same variant.
    #[test]
    fn cloned_function_fillet_is_the_same_fillet() {
        let f = FilletType::Function(std::sync::Arc::new(|t: f64| 1.0 + t));
        let cloned = f.clone();
        match (&f, &cloned) {
            (FilletType::Function(orig), FilletType::Function(copy)) => {
                for i in 0..=FUNCTION_RADIUS_SAMPLES {
                    let t = i as f64 / FUNCTION_RADIUS_SAMPLES as f64;
                    assert!(
                        (copy(t) - orig(t)).abs() < 1e-12,
                        "clone diverges from the original at t={t}: {} vs {}",
                        copy(t),
                        orig(t)
                    );
                    assert!(
                        (copy(t) - (1.0 + t)).abs() < 1e-12,
                        "clone is not the caller's schedule at t={t}: got {}",
                        copy(t)
                    );
                }
            }
            (_, other) => panic!("clone changed variant: got {other:?}"),
        }
    }

    /// `FilletOptions` is the shape the recorder and the timeline
    /// replay clone. A cloned OPTIONS block must carry the same
    /// radius schedule, not a substituted constant.
    #[test]
    fn cloned_fillet_options_preserve_the_radius_function() {
        let opts = FilletOptions {
            fillet_type: FilletType::Function(std::sync::Arc::new(|t: f64| 2.0 + 3.0 * t)),
            ..Default::default()
        };
        match &opts.clone().fillet_type {
            FilletType::Function(f) => {
                assert!((f(0.0) - 2.0).abs() < 1e-12, "got {}", f(0.0));
                assert!((f(1.0) - 5.0).abs() < 1e-12, "got {}", f(1.0));
            }
            other => panic!("expected Function, got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_constant_clone_round_trips() {
        let f = FilletType::Constant(2.5);
        if let FilletType::Constant(r) = f.clone() {
            assert!((r - 2.5).abs() < 1e-12);
        } else {
            panic!("clone changed variant");
        }
    }

    #[test]
    fn fillet_type_variable_clone_round_trips() {
        let f = FilletType::Variable(1.0, 3.0);
        if let FilletType::Variable(a, b) = f.clone() {
            assert!((a - 1.0).abs() < 1e-12);
            assert!((b - 3.0).abs() < 1e-12);
        } else {
            panic!("clone changed variant");
        }
    }

    #[test]
    fn fillet_type_chord_clone_round_trips() {
        let f = FilletType::Chord(0.7);
        if let FilletType::Chord(c) = f.clone() {
            assert!((c - 0.7).abs() < 1e-12);
        } else {
            panic!("clone changed variant");
        }
    }

    #[test]
    fn fillet_type_debug_format_includes_value() {
        let s = format!("{:?}", FilletType::Constant(2.0));
        assert!(s.contains("Constant"));
        let s = format!(
            "{:?}",
            FilletType::Function(std::sync::Arc::new(|_: f64| 0.0))
        );
        assert!(s.contains("Function"));
    }

    #[test]
    fn propagation_mode_variants_distinct() {
        assert_ne!(PropagationMode::None, PropagationMode::Tangent);
        assert_ne!(PropagationMode::Tangent, PropagationMode::Smooth);
        assert_ne!(PropagationMode::Smooth, PropagationMode::All);
    }

    // =================================================================
    // F3-ε.2 kernel-layer harness: FilletType::VariableStations
    // =================================================================
    //
    // These tests pin (a) the structural invariants the kernel
    // enforces on a per-station payload, (b) the piecewise-linear
    // evaluator's correctness against hand-computed reference
    // values, and (c) the `FilletType → BlendRadius` bridge so the
    // shape passed downstream to spine_solver / BlendGraph is
    // exactly what the spec says.

    #[test]
    fn variable_stations_validator_accepts_minimal_two_point() {
        let samples = vec![(0.0, 1.0), (1.0, 2.0)];
        assert!(validate_variable_stations(&samples).is_ok());
    }

    #[test]
    fn variable_stations_validator_accepts_full_unit_range_with_interior() {
        let samples = vec![(0.0, 1.0), (0.25, 1.5), (0.5, 2.0), (0.75, 1.5), (1.0, 1.0)];
        assert!(validate_variable_stations(&samples).is_ok());
    }

    #[test]
    fn variable_stations_validator_rejects_empty() {
        let err = validate_variable_stations(&[]).unwrap_err();
        match err {
            OperationError::InvalidInput { parameter, .. } => {
                assert!(
                    parameter.contains("VariableStations"),
                    "parameter must name the offending field; got {parameter}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn variable_stations_validator_rejects_non_increasing_stations() {
        let samples = vec![(0.5, 1.0), (0.5, 2.0)]; // equal stations
        let err = validate_variable_stations(&samples).unwrap_err();
        assert!(matches!(err, OperationError::InvalidInput { .. }));

        let samples = vec![(0.6, 1.0), (0.4, 2.0)]; // decreasing
        let err = validate_variable_stations(&samples).unwrap_err();
        assert!(matches!(err, OperationError::InvalidInput { .. }));
    }

    #[test]
    fn variable_stations_validator_rejects_station_below_zero() {
        let samples = vec![(-0.1, 1.0), (1.0, 2.0)];
        let err = validate_variable_stations(&samples).unwrap_err();
        match err {
            OperationError::InvalidInput { parameter, .. } => {
                assert!(parameter.contains("station"));
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn variable_stations_validator_rejects_station_above_one() {
        let samples = vec![(0.0, 1.0), (1.5, 2.0)];
        let err = validate_variable_stations(&samples).unwrap_err();
        assert!(matches!(err, OperationError::InvalidInput { .. }));
    }

    #[test]
    fn variable_stations_validator_rejects_non_positive_radius() {
        let samples = vec![(0.0, 0.0), (1.0, 1.0)];
        let err = validate_variable_stations(&samples).unwrap_err();
        match err {
            OperationError::InvalidInput {
                parameter,
                expected,
                ..
            } => {
                assert!(parameter.contains("radius"));
                assert_eq!(expected, "> 0");
            }
            other => panic!("expected InvalidInput on radius, got {other:?}"),
        }

        let samples = vec![(0.0, 1.0), (1.0, -1.0)];
        let err = validate_variable_stations(&samples).unwrap_err();
        assert!(matches!(err, OperationError::InvalidInput { .. }));
    }

    #[test]
    fn variable_stations_validator_rejects_non_finite() {
        let samples = vec![(0.0, f64::NAN), (1.0, 2.0)];
        assert!(validate_variable_stations(&samples).is_err());
        let samples = vec![(f64::INFINITY, 1.0), (1.0, 2.0)];
        assert!(validate_variable_stations(&samples).is_err());
    }

    #[test]
    fn piecewise_linear_radius_endpoint_clamps() {
        let samples = vec![(0.0, 1.0), (1.0, 3.0)];
        // u below first station clamps to first radius.
        assert!((piecewise_linear_radius(&samples, -0.1) - 1.0).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 0.0) - 1.0).abs() < 1e-12);
        // u above last clamps to last radius.
        assert!((piecewise_linear_radius(&samples, 1.5) - 3.0).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 1.0) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn piecewise_linear_radius_midpoint_is_linear_mean() {
        let samples = vec![(0.0, 1.0), (1.0, 3.0)];
        assert!((piecewise_linear_radius(&samples, 0.5) - 2.0).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 0.25) - 1.5).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 0.75) - 2.5).abs() < 1e-12);
    }

    #[test]
    fn piecewise_linear_radius_non_monotone_profile() {
        // Tear-drop profile: peak at u=0.5.
        let samples = vec![(0.0, 1.0), (0.5, 3.0), (1.0, 1.0)];
        assert!((piecewise_linear_radius(&samples, 0.0) - 1.0).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 0.5) - 3.0).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 1.0) - 1.0).abs() < 1e-12);
        // Midpoint of first segment.
        assert!((piecewise_linear_radius(&samples, 0.25) - 2.0).abs() < 1e-12);
        // Midpoint of second segment.
        assert!((piecewise_linear_radius(&samples, 0.75) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn piecewise_linear_radius_single_sample_returns_constant() {
        let samples = vec![(0.5, 2.5)];
        // All u values clamp to the single sample's radius.
        assert!((piecewise_linear_radius(&samples, 0.0) - 2.5).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 0.5) - 2.5).abs() < 1e-12);
        assert!((piecewise_linear_radius(&samples, 1.0) - 2.5).abs() < 1e-12);
    }

    #[test]
    fn fillet_type_to_blend_radius_maps_variable_stations_to_variable() {
        let samples = vec![(0.0, 1.0), (0.5, 2.0), (1.0, 1.5)];
        let ft = FilletType::VariableStations(samples.clone());
        match fillet_type_to_blend_radius(&ft, 0, &HashMap::new()) {
            BlendRadius::Variable(out) => assert_eq!(out, samples),
            other => panic!("expected BlendRadius::Variable, got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_to_blend_radius_constant_still_maps_to_constant() {
        // Regression pin: adding VariableStations / PerEdgeConstant
        // must not alter the existing Constant → Constant / Variable(2)
        // → Linear mappings used by every legacy fillet path.
        match fillet_type_to_blend_radius(&FilletType::Constant(2.0), 0, &HashMap::new()) {
            BlendRadius::Constant(r) => assert!((r - 2.0).abs() < 1e-12),
            other => panic!("expected BlendRadius::Constant, got {other:?}"),
        }
        match fillet_type_to_blend_radius(&FilletType::Variable(1.0, 3.0), 0, &HashMap::new()) {
            BlendRadius::Linear { start, end } => {
                assert!((start - 1.0).abs() < 1e-12);
                assert!((end - 3.0).abs() < 1e-12);
            }
            other => panic!("expected BlendRadius::Linear, got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_variable_stations_clones_independently() {
        let original = FilletType::VariableStations(vec![(0.0, 1.0), (1.0, 2.0)]);
        let copy = original.clone();
        // Both Debug to the same string; the underlying samples
        // are owned by independent Vecs (Clone == deep on Vec).
        let s_orig = format!("{:?}", original);
        let s_copy = format!("{:?}", copy);
        assert_eq!(s_orig, s_copy);
        assert!(s_orig.contains("VariableStations"));
    }

    #[test]
    fn fillet_type_variable_stations_debug_includes_samples() {
        let ft = FilletType::VariableStations(vec![(0.25, 1.5), (0.75, 2.5)]);
        let s = format!("{:?}", ft);
        assert!(s.contains("VariableStations"));
        assert!(s.contains("0.25"));
        assert!(s.contains("1.5"));
        assert!(s.contains("0.75"));
        assert!(s.contains("2.5"));
    }

    #[test]
    fn fillet_quality_variants_distinct() {
        assert_ne!(FilletQuality::Draft, FilletQuality::Standard);
        assert_ne!(FilletQuality::Standard, FilletQuality::High);
    }

    // -------------------------------------------------------------------
    // validate_fillet_inputs
    // -------------------------------------------------------------------

    #[test]
    fn validate_fillet_inputs_rejects_unknown_solid() {
        let model = BRepModel::new();
        let opts = FilletOptions::default();
        let result = validate_fillet_inputs(&model, 99_999, &[0], &opts);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn validate_fillet_inputs_rejects_empty_edge_list() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let opts = FilletOptions::default();
        let result = validate_fillet_inputs(&model, solid_id, &[], &opts);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn validate_fillet_inputs_rejects_unknown_edge() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let opts = FilletOptions::default();
        let result = validate_fillet_inputs(&model, solid_id, &[99_999], &opts);
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(msg.contains("edge"), "msg = {msg}");
            }
            other => panic!("expected InvalidGeometry, got {other:?}"),
        }
    }

    #[test]
    fn validate_fillet_inputs_rejects_radius_below_tolerance() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let (edge_id, _, _) =
            add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let opts = FilletOptions {
            radius: 1e-15, // below default tolerance
            fillet_type: FilletType::Constant(1e-15),
            ..Default::default()
        };
        let result = validate_fillet_inputs(&model, solid_id, &[edge_id], &opts);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn validate_fillet_inputs_rejects_non_finite_radius() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let (edge_id, _, _) =
            add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let opts = FilletOptions {
            radius: f64::NAN,
            fillet_type: FilletType::Constant(0.5),
            ..Default::default()
        };
        let result = validate_fillet_inputs(&model, solid_id, &[edge_id], &opts);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    #[test]
    fn validate_fillet_inputs_accepts_valid_constant_radius() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let (edge_id, _, _) =
            add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(2.0, 0.0, 0.0));
        let opts = FilletOptions {
            radius: 0.1,
            fillet_type: FilletType::Constant(0.1),
            ..Default::default()
        };
        assert!(validate_fillet_inputs(&model, solid_id, &[edge_id], &opts).is_ok());
    }

    #[test]
    fn validate_fillet_inputs_accepts_chord_variant_with_valid_options_radius() {
        // Variant-specific (non-Constant) types skip the inner radius
        // check; only the outer options.radius must clear tolerance.
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let (edge_id, _, _) =
            add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(2.0, 0.0, 0.0));
        let opts = FilletOptions {
            radius: 0.5,
            fillet_type: FilletType::Chord(0.3),
            ..Default::default()
        };
        assert!(validate_fillet_inputs(&model, solid_id, &[edge_id], &opts).is_ok());
    }

    // -------------------------------------------------------------------
    // validate_fillet_radius
    // -------------------------------------------------------------------

    #[test]
    fn a_radius_is_a_number_above_nothing() {
        for r in [-1.0, 0.0, f64::NAN, f64::INFINITY] {
            let refused = validate_fillet_radius(r);
            assert!(matches!(refused, Err(OperationError::InvalidRadius(_))));
        }
        assert!(validate_fillet_radius(1e-3).is_ok());
    }

    /// #38 REGRESSION: a fillet radius is bounded by adjacent-face room,
    /// not the filleted edge's own length. A 30 mm-deep slab (200×120×30)
    /// has short 30 mm edges between large faces; an R20 fillet fits with
    /// ample margin and must both pass validation AND construct a
    /// watertight solid. The old `edge_length * 0.5` gate rejected it
    /// ("Invalid radius: 20") though it is geometrically valid.
    #[test]
    fn fillet_large_radius_on_short_edge_between_large_faces_38() {
        use crate::harness::watertight::manifold_report;
        let mut model = BRepModel::new();
        let solid = match TopologyBuilder::new(&mut model)
            .create_box_3d(200.0, 120.0, 30.0)
            .expect("box creation succeeds")
        {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid, got {other:?}"),
        };
        let tol = Tolerance::default();
        // A 30 mm edge (along the depth axis) between two large faces.
        let short_edge = model
            .edges
            .iter()
            .find(|(_, e)| {
                !e.is_loop()
                    && e.compute_arc_length(&model.curves, tol)
                        .map(|l| (l - 30.0).abs() < 1e-6)
                        .unwrap_or(false)
            })
            .map(|(id, _)| id)
            .expect("box must have a 30 mm edge");

        let faces_before = model.faces.len();
        fillet_edges(
            &mut model,
            solid,
            vec![short_edge],
            FilletOptions {
                radius: 20.0,
                fillet_type: FilletType::Constant(20.0),
                propagation: PropagationMode::None,
                ..Default::default()
            },
        )
        .expect("#38: R20 fillet on a 30mm edge between large faces must construct");
        assert!(
            model.faces.len() > faces_before,
            "fillet must add a blend face"
        );
        let r = manifold_report(&mut model, solid, 0.5, 1e-6).expect("manifold report");
        assert!(
            r.manifold && r.closed && r.oriented,
            "#38: R20 fillet result must be watertight (open={}, nm={})",
            r.boundary_edges,
            r.nonmanifold_edges
        );
    }

    // -------------------------------------------------------------------
    // group_edges_into_chains
    // -------------------------------------------------------------------

    #[test]
    fn group_edges_into_chains_empty_input_yields_empty_output() {
        let model = BRepModel::new();
        let chains = group_edges_into_chains(&model, &[]).expect("group");
        assert!(chains.is_empty());
    }

    #[test]
    fn group_edges_into_chains_single_edge_yields_single_chain() {
        let mut model = BRepModel::new();
        let (e, _, _) = add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let chains = group_edges_into_chains(&model, &[e]).expect("group");
        assert_eq!(chains.len(), 1);
        assert_eq!(chains[0], vec![e]);
    }

    #[test]
    fn group_edges_into_chains_disconnected_pair_yields_two_chains() {
        let mut model = BRepModel::new();
        let (e1, _, _) = add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let (e2, _, _) = add_simple_edge(
            &mut model,
            Point3::new(10.0, 10.0, 0.0),
            Point3::new(11.0, 10.0, 0.0),
        );
        let chains = group_edges_into_chains(&model, &[e1, e2]).expect("group");
        assert_eq!(chains.len(), 2);
    }

    #[test]
    fn group_edges_into_chains_three_connected_edges_yields_one_chain() {
        // Build a 3-edge connected chain v0-v1-v2-v3 sharing vertices.
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(2.0, 0.0, 0.0);
        let v3 = model.vertices.add(3.0, 0.0, 0.0);
        let l1 = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let l2 = Line::new(Point3::new(1.0, 0.0, 0.0), Point3::new(2.0, 0.0, 0.0));
        let l3 = Line::new(Point3::new(2.0, 0.0, 0.0), Point3::new(3.0, 0.0, 0.0));
        let c1 = model.curves.add(Box::new(l1));
        let c2 = model.curves.add(Box::new(l2));
        let c3 = model.curves.add(Box::new(l3));
        let e1 = model.edges.add(Edge::new_auto_range(
            0,
            v0,
            v1,
            c1,
            EdgeOrientation::Forward,
        ));
        let e2 = model.edges.add(Edge::new_auto_range(
            0,
            v1,
            v2,
            c2,
            EdgeOrientation::Forward,
        ));
        let e3 = model.edges.add(Edge::new_auto_range(
            0,
            v2,
            v3,
            c3,
            EdgeOrientation::Forward,
        ));
        let chains = group_edges_into_chains(&model, &[e1, e2, e3]).expect("group");
        assert_eq!(chains.len(), 1);
        assert_eq!(chains[0].len(), 3);
    }

    #[test]
    fn group_edges_into_chains_rejects_unknown_edge() {
        let model = BRepModel::new();
        let result = group_edges_into_chains(&model, &[99_999]);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    // -------------------------------------------------------------------
    // are_edges_tangent
    // -------------------------------------------------------------------

    #[test]
    fn are_edges_tangent_collinear_edges_are_tangent() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(2.0, 0.0, 0.0);
        let l1 = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let l2 = Line::new(Point3::new(1.0, 0.0, 0.0), Point3::new(2.0, 0.0, 0.0));
        let c1 = model.curves.add(Box::new(l1));
        let c2 = model.curves.add(Box::new(l2));
        let e1 = model.edges.add(Edge::new_auto_range(
            0,
            v0,
            v1,
            c1,
            EdgeOrientation::Forward,
        ));
        let e2 = model.edges.add(Edge::new_auto_range(
            0,
            v1,
            v2,
            c2,
            EdgeOrientation::Forward,
        ));
        assert!(are_edges_tangent(&model, e1, e2).expect("tangent"));
    }

    #[test]
    fn are_edges_tangent_orthogonal_edges_are_not_tangent() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(1.0, 1.0, 0.0);
        let l1 = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let l2 = Line::new(Point3::new(1.0, 0.0, 0.0), Point3::new(1.0, 1.0, 0.0));
        let c1 = model.curves.add(Box::new(l1));
        let c2 = model.curves.add(Box::new(l2));
        let e1 = model.edges.add(Edge::new_auto_range(
            0,
            v0,
            v1,
            c1,
            EdgeOrientation::Forward,
        ));
        let e2 = model.edges.add(Edge::new_auto_range(
            0,
            v1,
            v2,
            c2,
            EdgeOrientation::Forward,
        ));
        assert!(!are_edges_tangent(&model, e1, e2).expect("tangent"));
    }

    /// A line and an arc that leave a corner side by side meet in a cusp: neither goes
    /// on into the other. The arc that leaves it the other way does.
    #[test]
    fn a_cusp_is_not_a_chain() {
        use crate::primitives::curve::Arc;
        use std::f64::consts::FRAC_PI_2;
        let along = Point3::new(3.0, 0.0, 0.0);
        for way in [EdgeOrientation::Forward, EdgeOrientation::Backward] {
            // Both touch the line's beginning: one from there on, one up to there.
            for (from, corner_first, goes_on) in
                [(-FRAC_PI_2, true, false), (-FRAC_PI_2 - 0.8, false, true)]
            {
                let mut model = BRepModel::new();
                let (line, corner, _) = add_simple_edge(&mut model, Point3::ORIGIN, along);
                let middle = Point3::new(0.0, 2.0, 0.0);
                let arc = Arc::new(middle, Vector3::Z, 2.0, from, 0.8).expect("arc");
                let far = if corner_first { 1.0 } else { 0.0 };
                let far = arc.point_at(far).expect("end");
                let far = model.vertices.add(far.x, far.y, far.z);
                let curve = model.curves.add(Box::new(arc));
                let forward = way == EdgeOrientation::Forward;
                let (start, end) = if corner_first == forward {
                    (corner, far)
                } else {
                    (far, corner)
                };
                let edge = Edge::new_auto_range(0, start, end, curve, way);
                let other = model.edges.add(edge);
                let chain = |a, b| are_edges_tangent(&model, a, b).expect("tangent");
                assert_eq!(chain(line, other), goes_on, "{way:?} {from}");
                assert_eq!(chain(other, line), goes_on, "{way:?} {from}");
            }
        }
    }

    #[test]
    fn are_edges_tangent_disconnected_edges_are_not_tangent() {
        let mut model = BRepModel::new();
        let (e1, _, _) = add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let (e2, _, _) = add_simple_edge(
            &mut model,
            Point3::new(10.0, 10.0, 0.0),
            Point3::new(11.0, 10.0, 0.0),
        );
        assert!(!are_edges_tangent(&model, e1, e2).expect("tangent"));
    }

    #[test]
    fn are_edges_tangent_rejects_unknown_first_edge() {
        let mut model = BRepModel::new();
        let (e2, _, _) = add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let result = are_edges_tangent(&model, 99_999, e2);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    // -------------------------------------------------------------------
    // find_edges_at_vertex
    // -------------------------------------------------------------------

    #[test]
    fn find_edges_at_vertex_returns_incident_edges() {
        let mut model = BRepModel::new();
        let v0 = model.vertices.add(0.0, 0.0, 0.0);
        let v1 = model.vertices.add(1.0, 0.0, 0.0);
        let v2 = model.vertices.add(0.0, 1.0, 0.0);
        let l1 = Line::new(Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let l2 = Line::new(Point3::ORIGIN, Point3::new(0.0, 1.0, 0.0));
        let c1 = model.curves.add(Box::new(l1));
        let c2 = model.curves.add(Box::new(l2));
        let e1 = model.edges.add(Edge::new_auto_range(
            0,
            v0,
            v1,
            c1,
            EdgeOrientation::Forward,
        ));
        let e2 = model.edges.add(Edge::new_auto_range(
            0,
            v0,
            v2,
            c2,
            EdgeOrientation::Forward,
        ));
        let edges = find_edges_at_vertex(&model, v0).expect("edges");
        assert!(edges.contains(&e1));
        assert!(edges.contains(&e2));
    }

    #[test]
    fn find_edges_at_vertex_returns_empty_for_isolated_vertex() {
        let mut model = BRepModel::new();
        let v = model.vertices.add(0.0, 0.0, 0.0);
        let edges = find_edges_at_vertex(&model, v).expect("edges");
        assert!(edges.is_empty());
    }

    // -------------------------------------------------------------------
    // face_contains_edge
    // -------------------------------------------------------------------

    #[test]
    fn face_contains_edge_returns_true_for_edge_in_outer_loop() {
        // Use a unit-box face — pick one of its edges.
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let solid = model.solids.get(solid_id).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("shell");
        let face_id = *shell.faces.first().expect("face");
        let face = model.faces.get(face_id).expect("face data").clone();
        let outer_loop = model.loops.get(face.outer_loop).expect("loop");
        let edge_in_face = *outer_loop.edges.first().expect("edge");
        assert!(face_contains_edge(&model, &face, edge_in_face).expect("contains"));
    }

    #[test]
    fn face_contains_edge_returns_false_for_unrelated_edge() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let solid = model.solids.get(solid_id).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("shell");
        let face_id = *shell.faces.first().expect("face");
        let face = model.faces.get(face_id).expect("face data").clone();
        // Synthesise a fresh edge unrelated to the box.
        let (foreign_edge, _, _) = add_simple_edge(
            &mut model,
            Point3::new(50.0, 50.0, 50.0),
            Point3::new(51.0, 50.0, 50.0),
        );
        assert!(!face_contains_edge(&model, &face, foreign_edge).expect("contains"));
    }

    // -------------------------------------------------------------------
    // get_adjacent_faces / get_adjacent_faces_safe
    // -------------------------------------------------------------------

    #[test]
    fn get_adjacent_faces_returns_two_faces_for_box_edge() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let solid = model.solids.get(solid_id).expect("solid").clone();
        let shell = model.shells.get(solid.outer_shell).expect("shell").clone();
        let face = model.faces.get(shell.faces[0]).expect("face").clone();
        let outer_loop = model.loops.get(face.outer_loop).expect("loop");
        let edge = outer_loop.edges[0];
        let (a, b) = get_adjacent_faces(&model, solid_id, edge).expect("adjacent");
        assert_ne!(a, b);
    }

    #[test]
    fn get_adjacent_faces_safe_returns_two_for_interior_box_edge() {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let solid = model.solids.get(solid_id).expect("solid").clone();
        let shell = model.shells.get(solid.outer_shell).expect("shell").clone();
        let face = model.faces.get(shell.faces[0]).expect("face").clone();
        let outer_loop = model.loops.get(face.outer_loop).expect("loop");
        let edge = outer_loop.edges[0];
        let result = get_adjacent_faces_safe(&model, edge);
        assert!(result.is_ok());
    }

    #[test]
    fn get_adjacent_faces_safe_errors_for_orphan_edge() {
        let mut model = BRepModel::new();
        let _ = build_unit_box(&mut model);
        let (foreign, _, _) = add_simple_edge(
            &mut model,
            Point3::new(99.0, 99.0, 99.0),
            Point3::new(100.0, 99.0, 99.0),
        );
        let result = get_adjacent_faces_safe(&model, foreign);
        assert!(matches!(result, Err(OperationError::InvalidGeometry(_))));
    }

    // -------------------------------------------------------------------
    // propagate_edge_selection - PropagationMode::None passthrough
    // -------------------------------------------------------------------

    #[test]
    fn propagate_edge_selection_none_returns_input_unchanged() {
        let mut model = BRepModel::new();
        let (e1, _, _) = add_simple_edge(&mut model, Point3::ORIGIN, Point3::new(1.0, 0.0, 0.0));
        let result =
            propagate_edge_selection(&model, vec![e1], PropagationMode::None).expect("propagate");
        assert_eq!(result, vec![e1]);
    }

    // ------------------------------------------------------------------
    // Vertex-blend slice-1 (Task #104) math: concurrent-axes center.
    //
    // These tests target the pure-math helper `compute_concurrent_axes_center`
    // directly, without any topology setup. The helper is the load-bearing
    // numerical primitive for slice 2 (sphere/cylinder SSI) and any future
    // multi-axis corner-blend variants.
    // ------------------------------------------------------------------

    fn make_incident(axis_origin: Point3, axis: Vector3) -> IncidentEdgeClassification {
        IncidentEdgeClassification {
            edge_id: 0,
            adjacent_faces: (0, 0),
            blend: Some(EdgeBlendDescriptor {
                face_id: 0,
                axis,
                axis_origin,
                radius: 0.5,
            }),
        }
    }

    /// Three mutually-perpendicular axes that all pass through (3.5, 3.5, 3.5)
    /// — the canonical "convex corner of a box at (4,4,4) with edge fillets
    /// of r=0.5" scenario. The corner sphere center must land exactly on
    /// that point.
    #[test]
    fn concurrent_axes_center_box_corner() {
        // Axis 1: parallel to X, offset from corner by (0, -0.5, -0.5)
        //   → passes through (anything, 3.5, 3.5).
        // Axis 2: parallel to Y, passes through (3.5, anything, 3.5).
        // Axis 3: parallel to Z, passes through (3.5, 3.5, anything).
        let incidents = vec![
            make_incident(Point3::new(0.0, 3.5, 3.5), Vector3::new(1.0, 0.0, 0.0)),
            make_incident(Point3::new(3.5, 0.0, 3.5), Vector3::new(0.0, 1.0, 0.0)),
            make_incident(Point3::new(3.5, 3.5, 0.0), Vector3::new(0.0, 0.0, 1.0)),
        ];
        let center = compute_concurrent_axes_center(&incidents, 0)
            .expect("three orthogonal axes through a common point must yield a center");
        assert!((center.x - 3.5).abs() < 1e-9, "x = {}", center.x);
        assert!((center.y - 3.5).abs() < 1e-9, "y = {}", center.y);
        assert!((center.z - 3.5).abs() < 1e-9, "z = {}", center.z);
    }

    /// Three non-orthogonal but linearly-independent axes through (1, 2, 3).
    /// The projector-matrix least-squares solver must recover the exact
    /// concurrent point regardless of axis orientation, as long as the
    /// directions span ℝ³.
    #[test]
    fn concurrent_axes_center_skew_axes() {
        let p = Point3::new(1.0, 2.0, 3.0);
        let dirs = [
            Vector3::new(1.0, 1.0, 0.0),
            Vector3::new(0.0, 1.0, 1.0),
            Vector3::new(1.0, 0.0, 1.0),
        ];
        let mut incidents = Vec::new();
        for d in &dirs {
            let n = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
            let u = Vector3::new(d.x / n, d.y / n, d.z / n);
            // Pick an axis_origin = p + (offset along u), so the line
            // passes through p but axis_origin is not p itself.
            let q = Point3::new(p.x + 0.3 * u.x, p.y + 0.3 * u.y, p.z + 0.3 * u.z);
            incidents.push(make_incident(q, u));
        }
        let center = compute_concurrent_axes_center(&incidents, 0)
            .expect("three skew non-coplanar axes through a common point must solve");
        assert!((center.x - 1.0).abs() < 1e-9, "x = {}", center.x);
        assert!((center.y - 2.0).abs() < 1e-9, "y = {}", center.y);
        assert!((center.z - 3.0).abs() < 1e-9, "z = {}", center.z);
    }

    /// Three parallel axes (all in the Z direction) leave the projector
    /// sum rank-deficient (A has a Z-direction null space). The 3×3
    /// inverse must fail; the helper turns that into InvalidGeometry.
    #[test]
    fn concurrent_axes_center_rejects_parallel_axes() {
        let incidents = vec![
            make_incident(Point3::new(0.0, 0.0, 0.0), Vector3::new(0.0, 0.0, 1.0)),
            make_incident(Point3::new(1.0, 0.0, 5.0), Vector3::new(0.0, 0.0, 1.0)),
            make_incident(Point3::new(0.0, 1.0, -2.0), Vector3::new(0.0, 0.0, 1.0)),
        ];
        let err = compute_concurrent_axes_center(&incidents, 42)
            .expect_err("parallel axes must be rejected as rank-deficient");
        match err {
            OperationError::InvalidGeometry(msg) => {
                assert!(
                    msg.contains("rank-deficiency") || msg.contains("span ℝ³"),
                    "expected rank-deficiency / span-ℝ³ diagnostic; got: {msg}"
                );
            }
            other => panic!("expected InvalidGeometry; got {other:?}"),
        }
    }

    /// Two non-parallel axes (X and Y through origin) form a rank-3
    /// projector sum: A = M_X + M_Y = diag(1, 1, 2), invertible. The
    /// helper therefore *succeeds* and returns the least-squares-best
    /// center — which, for axes that genuinely meet, is the exact
    /// intersection. Slice 1's "≥3 incidents" rule is enforced by the
    /// caller (`gather_vertex_blend_context`), not by the math helper.
    #[test]
    fn concurrent_axes_center_two_axes_solves_when_intersecting() {
        let incidents = vec![
            make_incident(Point3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0)),
            make_incident(Point3::new(0.0, 0.0, 0.0), Vector3::new(0.0, 1.0, 0.0)),
        ];
        let center = compute_concurrent_axes_center(&incidents, 0)
            .expect("two intersecting axes form an invertible normal-equations matrix");
        assert!(center.x.abs() < 1e-12);
        assert!(center.y.abs() < 1e-12);
        assert!(center.z.abs() < 1e-12);
    }

    // ------------------------------------------------------------------
    // Vertex-blend slice-1 property tests (Task #105).
    //
    // These exercise `compute_concurrent_axes_center` across the full
    // input envelope rather than a fixed scenario. Each property
    // encodes an *invariant* that must hold for every input drawn from
    // the strategy:
    //
    //   1. **Round-trip recovery**: for any common point P and any
    //      three linearly-independent unit axes through P, the solver
    //      must recover P to within 1e-9. This catches sign errors,
    //      transposed accumulators, and column/row major confusion in
    //      the projector-matrix code.
    //
    //   2. **Rank-deficiency rejection**: for any set of axes all
    //      parallel to a common direction, the solver must fail with
    //      InvalidGeometry. Catches accidental regularization that
    //      would silently produce a fake answer in the degenerate case.
    //
    //   3. **Translation invariance**: shifting every (axis_origin, P)
    //      by the same vector must shift the recovered center by the
    //      same vector. Catches absolute-position bias in the
    //      least-squares formulation.
    //
    //   4. **Residual identity**: when the input axes really are
    //      concurrent, the per-axis residual (distance from recovered
    //      center to each axis line) must be ≤ 1e-9 — the same bound
    //      the slice-1 wrapper's gate uses, with 3 orders of magnitude
    //      of headroom over the 1e-6 production gate.
    // ------------------------------------------------------------------

    use proptest::prelude::*;

    /// Strategy for a finite, well-conditioned 3D point in [-50, 50]³.
    fn arb_point() -> impl Strategy<Value = Point3> {
        (-50.0_f64..50.0, -50.0_f64..50.0, -50.0_f64..50.0)
            .prop_map(|(x, y, z)| Point3::new(x, y, z))
    }

    /// Strategy for a unit vector whose components are not so small
    /// that normalization loses precision. We reject candidates with
    /// magnitude below 0.25 to keep the unit direction stable.
    fn arb_unit_vector() -> impl Strategy<Value = Vector3> {
        (-1.0_f64..1.0, -1.0_f64..1.0, -1.0_f64..1.0)
            .prop_filter("reject near-zero vectors", |(x, y, z)| {
                let m = (x * x + y * y + z * z).sqrt();
                m > 0.25
            })
            .prop_map(|(x, y, z)| {
                let m = (x * x + y * y + z * z).sqrt();
                Vector3::new(x / m, y / m, z / m)
            })
    }

    /// Strategy for three unit vectors whose Gram determinant exceeds
    /// 0.1 — i.e. they span ℝ³ with a healthy margin. Filtering on
    /// |det| > 0.1 prevents the least-squares system from being ill-
    /// conditioned (which would still solve, but with a larger
    /// numerical-rounding residual).
    fn arb_three_independent_axes() -> impl Strategy<Value = (Vector3, Vector3, Vector3)> {
        (arb_unit_vector(), arb_unit_vector(), arb_unit_vector()).prop_filter(
            "axes must span ℝ³ with |det| > 0.1",
            |(u, v, w)| {
                // Determinant of the matrix [u | v | w] (column-stacked).
                let det = u.x * (v.y * w.z - v.z * w.y) - u.y * (v.x * w.z - v.z * w.x)
                    + u.z * (v.x * w.y - v.y * w.x);
                det.abs() > 0.1
            },
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            max_global_rejects: 4096,
            ..ProptestConfig::default()
        })]

        /// Property 1: round-trip recovery. For any common point P and
        /// three linearly-independent unit directions, build three
        /// incidents whose lines all pass through P. The solver must
        /// return P to within 1e-9.
        #[test]
        fn prop_axes_through_common_point_recover_it(
            p in arb_point(),
            (u1, u2, u3) in arb_three_independent_axes(),
            t1 in -10.0_f64..10.0,
            t2 in -10.0_f64..10.0,
            t3 in -10.0_f64..10.0,
        ) {
            // Each axis_origin = P + t·u so the line through it in
            // direction u definitionally passes through P.
            let q1 = Point3::new(p.x + t1 * u1.x, p.y + t1 * u1.y, p.z + t1 * u1.z);
            let q2 = Point3::new(p.x + t2 * u2.x, p.y + t2 * u2.y, p.z + t2 * u2.z);
            let q3 = Point3::new(p.x + t3 * u3.x, p.y + t3 * u3.y, p.z + t3 * u3.z);
            let incidents = vec![
                make_incident(q1, u1),
                make_incident(q2, u2),
                make_incident(q3, u3),
            ];
            let center = compute_concurrent_axes_center(&incidents, 0)
                .expect("axes through a common point are always rank-3");
            prop_assert!(
                (center.x - p.x).abs() < 1e-9,
                "x recovered={} expected={}", center.x, p.x,
            );
            prop_assert!(
                (center.y - p.y).abs() < 1e-9,
                "y recovered={} expected={}", center.y, p.y,
            );
            prop_assert!(
                (center.z - p.z).abs() < 1e-9,
                "z recovered={} expected={}", center.z, p.z,
            );
        }

        /// Property 2: rank-deficiency. Any three axes that all share
        /// the same direction (regardless of axis_origin) must be
        /// rejected with InvalidGeometry. Catches accidental
        /// regularization or silent fall-through paths.
        #[test]
        fn prop_parallel_axes_always_rejected(
            u in arb_unit_vector(),
            q1 in arb_point(),
            q2 in arb_point(),
            q3 in arb_point(),
        ) {
            let incidents = vec![
                make_incident(q1, u),
                make_incident(q2, u),
                make_incident(q3, u),
            ];
            let result = compute_concurrent_axes_center(&incidents, 0);
            match result {
                Err(OperationError::InvalidGeometry(_)) => {}
                Err(other) => prop_assert!(
                    false,
                    "expected InvalidGeometry for parallel axes; got {other:?}"
                ),
                Ok(c) => prop_assert!(
                    false,
                    "expected rejection for parallel axes; got center {:?}", c
                ),
            }
        }

        /// Property 3: translation invariance. Translating every
        /// (axis_origin) by a constant vector δ must translate the
        /// recovered center by the same δ. Catches absolute-position
        /// bias in the least-squares formulation — the normal
        /// equations are affine-invariant, so a translation of the
        /// inputs must come out as a translation of the output, with
        /// no residual error introduced.
        #[test]
        fn prop_translation_invariance(
            p in arb_point(),
            (u1, u2, u3) in arb_three_independent_axes(),
            delta in arb_point(),
        ) {
            let q1 = p;
            let q2 = p;
            let q3 = p;
            let incidents_base = vec![
                make_incident(q1, u1),
                make_incident(q2, u2),
                make_incident(q3, u3),
            ];
            let center_base = compute_concurrent_axes_center(&incidents_base, 0)
                .expect("concurrent axes always solve");

            let q1p = Point3::new(q1.x + delta.x, q1.y + delta.y, q1.z + delta.z);
            let q2p = Point3::new(q2.x + delta.x, q2.y + delta.y, q2.z + delta.z);
            let q3p = Point3::new(q3.x + delta.x, q3.y + delta.y, q3.z + delta.z);
            let incidents_shifted = vec![
                make_incident(q1p, u1),
                make_incident(q2p, u2),
                make_incident(q3p, u3),
            ];
            let center_shifted = compute_concurrent_axes_center(&incidents_shifted, 0)
                .expect("translated concurrent axes still solve");

            prop_assert!(
                (center_shifted.x - center_base.x - delta.x).abs() < 1e-7,
                "Δx invariance violated: {} vs {}",
                center_shifted.x - center_base.x,
                delta.x,
            );
            prop_assert!(
                (center_shifted.y - center_base.y - delta.y).abs() < 1e-7,
                "Δy invariance violated: {} vs {}",
                center_shifted.y - center_base.y,
                delta.y,
            );
            prop_assert!(
                (center_shifted.z - center_base.z - delta.z).abs() < 1e-7,
                "Δz invariance violated: {} vs {}",
                center_shifted.z - center_base.z,
                delta.z,
            );
        }

        /// Property 4: residual identity. When the input axes really
        /// are concurrent through P, the recovered center must lie on
        /// every axis line. We measure this as the perpendicular
        /// distance from `center` to each axis line; all three must
        /// be ≤ 1e-9.
        #[test]
        fn prop_residual_zero_for_concurrent_inputs(
            p in arb_point(),
            (u1, u2, u3) in arb_three_independent_axes(),
        ) {
            let incidents = vec![
                make_incident(p, u1),
                make_incident(p, u2),
                make_incident(p, u3),
            ];
            let center = compute_concurrent_axes_center(&incidents, 0)
                .expect("concurrent axes always solve");

            for (u, q) in [(u1, p), (u2, p), (u3, p)] {
                let dx = center.x - q.x;
                let dy = center.y - q.y;
                let dz = center.z - q.z;
                let proj = u.x * dx + u.y * dy + u.z * dz;
                let perpx = dx - proj * u.x;
                let perpy = dy - proj * u.y;
                let perpz = dz - proj * u.z;
                let dist = (perpx * perpx + perpy * perpy + perpz * perpz).sqrt();
                prop_assert!(
                    dist < 1e-9,
                    "residual {:.3e} exceeds 1e-9 for axis through {:?} in direction {:?}",
                    dist, q, u,
                );
            }
        }
    }

    /// Two skew (non-intersecting, non-parallel) axes still solve, but
    /// the result is the least-squares best point — the midpoint of
    /// the common perpendicular. The residual check in
    /// `gather_vertex_blend_context` rejects this case downstream; here
    /// we only verify the helper does not panic and returns a finite
    /// answer.
    #[test]
    fn concurrent_axes_center_two_skew_axes_returns_midpoint() {
        // L1: x-axis through z = -1.
        // L2: y-axis through z = +1.
        // Common perpendicular is the z-axis; midpoint is the origin.
        let incidents = vec![
            make_incident(Point3::new(0.0, 0.0, -1.0), Vector3::new(1.0, 0.0, 0.0)),
            make_incident(Point3::new(0.0, 0.0, 1.0), Vector3::new(0.0, 1.0, 0.0)),
        ];
        let center = compute_concurrent_axes_center(&incidents, 0)
            .expect("two skew non-parallel axes give an invertible system");
        assert!(center.x.abs() < 1e-12, "x = {}", center.x);
        assert!(center.y.abs() < 1e-12, "y = {}", center.y);
        assert!(center.z.abs() < 1e-12, "z = {}", center.z);
        // Residual: distance from (0,0,0) to L1 is 1.0; the slice-1
        // wrapper's 1e-6 residual gate would reject this case.
    }

    // ------------------------------------------------------------------
    // Task #98 slice 1: dihedral inflection sign-counting kernel
    // ------------------------------------------------------------------

    #[test]
    fn signs_indicate_inflection_all_positive_returns_false() {
        // A consistently convex edge: every sample is > +threshold.
        assert!(!signs_indicate_inflection(&[0.5, 1.0, 1.2, 0.8, 0.3], 0.05));
    }

    #[test]
    fn signs_indicate_inflection_all_negative_returns_false() {
        // A consistently concave edge: every sample is < -threshold.
        assert!(!signs_indicate_inflection(
            &[-0.5, -1.0, -1.2, -0.8, -0.3],
            0.05
        ));
    }

    #[test]
    fn signs_indicate_inflection_mixed_signs_returns_true() {
        // The defining case: at least one sample is convex, at least
        // one is concave, both clear the threshold.
        assert!(signs_indicate_inflection(
            &[0.5, 0.3, 0.1, -0.2, -0.4],
            0.05
        ));
    }

    #[test]
    fn signs_indicate_inflection_endpoint_flip_returns_true() {
        // Inflection at the edge endpoints — the easy detection case.
        assert!(signs_indicate_inflection(&[0.4, 0.2, -0.3], 0.05));
    }

    #[test]
    fn signs_indicate_inflection_below_threshold_treated_as_indeterminate() {
        // Mixed magnitudes but only one side clears the noise floor.
        // The other side is below threshold → indeterminate, not a
        // sign flip. Without this gate, floating-point noise around
        // a tangent-coincident region would generate false positives.
        assert!(!signs_indicate_inflection(&[0.4, 0.3, -0.01, -0.02], 0.05));
        assert!(!signs_indicate_inflection(&[0.02, 0.01, -0.4, -0.3], 0.05));
    }

    #[test]
    fn signs_indicate_inflection_pure_zeros_returns_false() {
        // Degenerate: all-zero (or all-near-zero) sign vector. Neither
        // pos nor neg side has a sample above threshold → no
        // inflection claim. The near-tangent gate that runs alongside
        // catches this case via a different diagnostic.
        assert!(!signs_indicate_inflection(&[0.0, 0.0, 0.0], 0.05));
        assert!(!signs_indicate_inflection(&[0.04, -0.04, 0.03], 0.05));
    }

    #[test]
    fn signs_indicate_inflection_threshold_is_strict() {
        // Threshold comparison is strict (`> threshold`, not `>=`),
        // so a sample exactly at +/- threshold does NOT count. This
        // matches the comparator semantics; the helper's behaviour
        // at the boundary should be deterministic, not flicker.
        assert!(!signs_indicate_inflection(&[0.05, -0.05], 0.05));
        // A hair past the threshold on both sides DOES count.
        assert!(signs_indicate_inflection(&[0.051, -0.051], 0.05));
    }

    #[test]
    fn detect_dihedral_inflection_clamps_below_two_samples() {
        // Sample counts of 0 and 1 cannot represent a sign change;
        // the helper short-circuits to false without touching the
        // model. We use a bogus EdgeId/FaceId because the function
        // must return before any lookups.
        let model = BRepModel::new();
        let edge = Edge::new_auto_range(0, 0, 1, 0, EdgeOrientation::Forward);
        assert!(
            !detect_dihedral_inflection(&model, &edge, 999_u32, 999_u32, 999_u32, 0)
                .expect("sample_count = 0 must short-circuit to Ok(false)")
        );
        assert!(
            !detect_dihedral_inflection(&model, &edge, 999_u32, 999_u32, 999_u32, 1)
                .expect("sample_count = 1 must short-circuit to Ok(false)")
        );
    }

    // -------------------------------------------------------------------
    // Regression: face-oriented normals across all 12 edges of a box
    //
    // Pins the fix for the "fillet rounds one direction wrong" bug:
    // `get_face_oriented_normal` must apply `face.orientation.sign()` so
    // that faces with `FaceOrientation::Backward` produce outward
    // normals — otherwise half of the edges of an extruded box yield
    // negative signed dihedrals and classify as concave, inverting the
    // rolling-ball offset.
    //
    // Invariant exercised:
    //   For a convex polyhedron (cube), every edge must have a positive
    //   signed dihedral angle (`compute_face_angle > 0`) with magnitude
    //   π/2 (perpendicular adjacent faces).
    // -------------------------------------------------------------------
    #[test]
    fn unit_box_every_edge_classifies_as_convex_ninety_degrees() {
        use std::collections::HashSet;

        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);

        // Collect the unique edge ids of the box by walking every face's
        // outer loop. Each of the 12 edges appears twice (once per
        // adjacent face) — the HashSet deduplicates.
        let solid = model.solids.get(solid_id).expect("solid").clone();
        let shell = model.shells.get(solid.outer_shell).expect("shell").clone();

        let mut edge_ids: HashSet<EdgeId> = HashSet::new();
        for face_id in &shell.faces {
            let face = model.faces.get(*face_id).expect("face").clone();
            let outer_loop = model.loops.get(face.outer_loop).expect("loop").clone();
            for e in &outer_loop.edges {
                edge_ids.insert(*e);
            }
        }
        assert_eq!(
            edge_ids.len(),
            12,
            "unit box must have exactly 12 unique edges, got {}",
            edge_ids.len()
        );

        // Every box edge: adjacent faces meet at a 90° convex angle. The
        // pre-fix code returned the wrong sign on roughly half of the
        // edges because backward-oriented faces fed their parametric
        // (non-outward) normal into `robust_face_angle`.
        for edge_id in &edge_ids {
            let (face1_id, face2_id) = get_adjacent_faces(&model, solid_id, *edge_id)
                .unwrap_or_else(|e| panic!("adjacency for edge {edge_id}: {e:?}"));

            let angle = compute_face_angle(&model, *edge_id, face1_id, face2_id)
                .unwrap_or_else(|e| panic!("face angle for edge {edge_id}: {e:?}"));

            assert!(
                angle > 0.0,
                "edge {edge_id} (faces {face1_id} & {face2_id}): expected positive \
                 (convex) signed dihedral, got {angle}. This is the regression the \
                 face-oriented-normal fix prevents."
            );

            let pi_over_two = std::f64::consts::FRAC_PI_2;
            assert!(
                (angle - pi_over_two).abs() < 1e-6,
                "edge {edge_id} (faces {face1_id} & {face2_id}): expected π/2 = \
                 {pi_over_two}, got {angle} (delta = {})",
                (angle - pi_over_two).abs()
            );
        }
    }

    // ------------------------------------------------------------------
    // F5-β.1 (Task #88) — circle-circle cap intersection +
    // per-cylinder cap-arc lookup helpers.
    //
    // `intersect_two_caps` is a pure-math primitive — these tests pin
    // its discriminant, axis-parallel rejection, V-side
    // disambiguation, and mixed-radii correctness on hand-crafted
    // inputs whose intersection points are derivable in closed form.
    //
    // `find_cap_arc_edge_by_cylinder_axis` is exercised against a
    // hand-built BRep with one fillet face carrying one or two Arc
    // edges; the test confirms parallel-normal + axis-distance
    // gating and the "pick closer to apex" tie-break.
    // ------------------------------------------------------------------

    fn vec3(x: f64, y: f64, z: f64) -> Vector3 {
        Vector3::new(x, y, z)
    }

    fn pt(x: f64, y: f64, z: f64) -> Point3 {
        Point3::new(x, y, z)
    }

    fn approx_eq_pt(a: Point3, b: Point3, tol: f64) -> bool {
        (a.x - b.x).abs() <= tol && (a.y - b.y).abs() <= tol && (a.z - b.z).abs() <= tol
    }

    #[test]
    fn intersect_two_caps_equal_radii_perpendicular_picks_v_side() {
        // Two unit circles centred at origin, one in plane y=0 with
        // normal +y, one in plane x=0 with normal +x. They cross at
        // (0, 0, +1) and (0, 0, -1). vertex_outward = +z picks the
        // +z candidate.
        let p = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 0.0),
            vec3(1.0, 0.0, 0.0),
            1.0,
            pt(0.0, 0.0, 2.0),   // vertex along +z
            vec3(0.0, 0.0, 1.0), // outward +z
        )
        .expect("two unit caps must intersect");
        assert!(
            approx_eq_pt(p, pt(0.0, 0.0, 1.0), 1.0e-9),
            "expected (0,0,1) got {:?}",
            p
        );
    }

    #[test]
    fn intersect_two_caps_v_side_flip_picks_opposite_candidate() {
        // Same geometry as above, but vertex_outward = -z must pick
        // (0, 0, -1) instead of (0, 0, +1).
        let p = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 0.0),
            vec3(1.0, 0.0, 0.0),
            1.0,
            pt(0.0, 0.0, -2.0),
            vec3(0.0, 0.0, -1.0),
        )
        .expect("two unit caps must intersect");
        assert!(
            approx_eq_pt(p, pt(0.0, 0.0, -1.0), 1.0e-9),
            "outward flip must select -z candidate; got {:?}",
            p
        );
    }

    #[test]
    fn intersect_two_caps_mixed_radii_known_intersection() {
        // Cap 0: centre (3, 0, 4), normal +y, radius 5 — passes
        //        through (0, 0, 0) and (0, 0, 8) on line L = {x=0, y=0}.
        // Cap 1: centre (0, 1, 4), normal +x, radius sqrt(17) — also
        //        passes through (0, 0, 0) and (0, 0, 8).
        // Radii are unmistakably mixed (5 ≠ sqrt(17) ≈ 4.123).
        // vertex at (0, 0, 10), outward = +z: max (P-V)·outward
        // selects (0, 0, 8) (score = -2) over (0, 0, 0) (score = -10).
        let r1 = (17.0_f64).sqrt();
        let p = intersect_two_caps(
            pt(3.0, 0.0, 4.0),
            vec3(0.0, 1.0, 0.0),
            5.0,
            pt(0.0, 1.0, 4.0),
            vec3(1.0, 0.0, 0.0),
            r1,
            pt(0.0, 0.0, 10.0),
            vec3(0.0, 0.0, 1.0),
        )
        .expect("mixed-radii caps intersect at (0,0,0) and (0,0,8)");
        assert!(
            approx_eq_pt(p, pt(0.0, 0.0, 8.0), 1.0e-9),
            "expected (0,0,8) (the +z candidate); got {:?}",
            p
        );
    }

    #[test]
    fn intersect_two_caps_axes_parallel_rejected() {
        // Same-direction axes ⇒ d_ij = u_i × u_j = 0 ⇒ AxesParallel.
        let err = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 5.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 10.0),
            vec3(0.0, 0.0, 1.0),
        )
        .expect_err("parallel cylinder axes must reject");
        assert_eq!(err, IntersectCapsError::AxesParallel);
    }

    #[test]
    fn intersect_two_caps_anti_parallel_axes_rejected() {
        // u_i and u_j antiparallel ⇒ cross product still zero ⇒
        // AxesParallel.
        let err = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 5.0),
            vec3(0.0, -1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 10.0),
            vec3(0.0, 0.0, 1.0),
        )
        .expect_err("antiparallel cylinder axes must reject");
        assert_eq!(err, IntersectCapsError::AxesParallel);
    }

    #[test]
    fn intersect_two_caps_no_intersection_when_caps_too_far() {
        // Two unit caps in perpendicular planes, but C_0 and C_1
        // separated along L_ij by ~10 — distance from P_0 to C_i on
        // the line is large, |P_0 − C_i|² − r_i² > b_half² so
        // discriminant negative.
        let err = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 10.0),
            vec3(1.0, 0.0, 0.0),
            1.0,
            pt(0.0, 0.0, 5.0),
            vec3(0.0, 0.0, 1.0),
        )
        .expect_err("caps separated by ~10 with unit radii cannot meet");
        assert_eq!(err, IntersectCapsError::NoIntersection);
    }

    #[test]
    fn intersect_two_caps_sanity_filter_rejects_off_circle_candidate() {
        // Cap 0: centre (0,0,0) radius 1 in plane y=0 → meets line
        //        L_ij = {x=0, y=0} at z = ±1.
        // Cap 1: centre (0,0,2) radius 1 in plane x=0 → meets L_ij at
        //        z = 1 and z = 3.
        // The discriminant solve produces two candidates on the
        // y=0/x=0 line; only (0, 0, 1) lies on both circles. The
        // sanity check at step 5 must drop the (0, 0, -1) candidate
        // (off cap 1) so the V-side selection picks (0, 0, 1).
        let p = intersect_two_caps(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            pt(0.0, 0.0, 2.0),
            vec3(1.0, 0.0, 0.0),
            1.0,
            pt(0.0, 0.0, 5.0),
            vec3(0.0, 0.0, 1.0),
        )
        .expect("caps share exactly one common point at (0,0,1)");
        assert!(
            approx_eq_pt(p, pt(0.0, 0.0, 1.0), 1.0e-7),
            "expected (0,0,1) after off-circle candidate filtered; got {:?}",
            p
        );
    }

    // -------- find_cap_arc_edge_by_cylinder_axis tests --------

    /// Build a minimal BRep face holding `arcs` as outer-loop edges.
    /// Surface is a placeholder Sphere — the lookup helper only reads
    /// the loop's curves, not the surface.
    fn build_face_with_arcs(model: &mut BRepModel, arcs: Vec<Arc>) -> FaceId {
        use crate::primitives::face::FaceOrientation;
        let surface_id = model.surfaces.add(Box::new(
            Sphere::new(pt(0.0, 0.0, 0.0), 1.0).expect("sphere"),
        ));
        let mut lp = Loop::new(0, LoopType::Outer);
        for arc in arcs {
            let v0 = model.vertices.add(0.0, 0.0, 0.0);
            let v1 = model.vertices.add(0.0, 0.0, 0.0);
            let curve_id = model.curves.add(Box::new(arc));
            let edge = Edge::new_auto_range(0, v0, v1, curve_id, EdgeOrientation::Forward);
            let edge_id = model.edges.add(edge);
            lp.add_edge(edge_id, true);
        }
        let loop_id = model.loops.add(lp);
        let mut face = Face::new(0, surface_id, loop_id, FaceOrientation::Forward);
        face.outer_loop = loop_id;
        model.faces.add(face)
    }

    #[test]
    fn find_cap_arc_edge_by_cylinder_axis_picks_unique_match() {
        let mut model = BRepModel::new();
        // Arc centred on cylinder axis (line x=0, z=0, varies y),
        // normal aligned with axis +y, radius 1.
        let arc = Arc::new(
            pt(0.0, 2.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let face_id = build_face_with_arcs(&mut model, vec![arc]);
        let found = find_cap_arc_edge_by_cylinder_axis(
            &model,
            face_id,
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            pt(0.0, 0.0, 0.0),
        );
        assert!(found.is_some(), "matching arc must be located");
    }

    #[test]
    fn find_cap_arc_edge_by_cylinder_axis_prefers_nearest_to_apex() {
        let mut model = BRepModel::new();
        // Two arcs both on cylinder axis (line x=0, z=0): one at
        // y=1 (V-side cap, nearer apex at origin), one at y=10
        // (far-side cap). The helper must return the y=1 one.
        let v_side = Arc::new(
            pt(0.0, 1.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("v-side arc");
        let far_side = Arc::new(
            pt(0.0, 10.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("far-side arc");
        let face_id = build_face_with_arcs(&mut model, vec![v_side, far_side]);

        let found_edge_id = find_cap_arc_edge_by_cylinder_axis(
            &model,
            face_id,
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            pt(0.0, 0.0, 0.0),
        )
        .expect("at least one arc must match");

        // Resolve the arc behind the returned edge and verify its
        // centre is the V-side one.
        let edge = model.edges.get(found_edge_id).expect("edge");
        let curve = model.curves.get(edge.curve_id).expect("curve");
        let arc = curve
            .as_any()
            .downcast_ref::<Arc>()
            .expect("matched edge must carry an Arc");
        assert!(
            (arc.center.y - 1.0).abs() < 1.0e-9,
            "expected V-side arc at y=1, got centre {:?}",
            arc.center
        );
    }

    #[test]
    fn find_cap_arc_edge_by_cylinder_axis_rejects_off_axis_centre() {
        let mut model = BRepModel::new();
        // Arc centred at (5, 0, 0) with normal +y — normal is OK
        // (parallel to axis) but centre is 5 units off the line
        // x=0, z=0. Helper must reject.
        let arc = Arc::new(
            pt(5.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let face_id = build_face_with_arcs(&mut model, vec![arc]);
        let found = find_cap_arc_edge_by_cylinder_axis(
            &model,
            face_id,
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            pt(0.0, 0.0, 0.0),
        );
        assert!(
            found.is_none(),
            "arc centred 5 units off axis must not match"
        );
    }

    #[test]
    fn find_cap_arc_edge_by_cylinder_axis_rejects_perpendicular_normal() {
        let mut model = BRepModel::new();
        // Arc on the cylinder axis line but with normal perpendicular
        // to the cylinder axis — wrong cap orientation.
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(1.0, 0.0, 0.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let face_id = build_face_with_arcs(&mut model, vec![arc]);
        let found = find_cap_arc_edge_by_cylinder_axis(
            &model,
            face_id,
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
            pt(0.0, 0.0, 0.0),
        );
        assert!(
            found.is_none(),
            "arc normal perpendicular to axis must not match"
        );
    }

    // ------------------------------------------------------------------
    // F5-β.2 (Task #89) — cap-arc trimming + arc → rational-quadratic
    // Bezier control-net helpers.
    //
    // `trim_cap_arc_in_place` is exercised on a single-edge BRep that
    // carries one Arc curve. Each test trims the arc to a new sub-
    // range, then reads the result back from `model.edges` /
    // `model.curves` and asserts: new endpoints land at the requested
    // points, sweep direction obeys the V-side disambiguation rule,
    // and the arc's stored `x_axis` frame is preserved (Arc::new
    // would canonicalise it; direct struct construction must not).
    //
    // `arc_to_rational_quadratic_controls` is a pure-math primitive.
    // Tests pin the closed-form Piegl-Tiller §7.5 eq. 7.31 control
    // net for the quarter-arc, endpoint exactness, and the precondition
    // gate at the ±π singularity.
    // ------------------------------------------------------------------

    /// Build a minimal BRep edge carrying `arc` as its curve. Returns
    /// the new edge id. Vertices are placed at the arc's evaluated
    /// start / end positions so the edge is geometrically consistent
    /// from the outset.
    fn build_single_arc_edge(model: &mut BRepModel, arc: Arc) -> EdgeId {
        let start_pt = arc.evaluate(0.0).expect("arc start evaluable").position;
        let end_pt = arc.evaluate(1.0).expect("arc end evaluable").position;
        let v0 = model.vertices.add(start_pt.x, start_pt.y, start_pt.z);
        let v1 = model.vertices.add(end_pt.x, end_pt.y, end_pt.z);
        let curve_id = model.curves.add(Box::new(arc));
        let edge = Edge::new_auto_range(0, v0, v1, curve_id, EdgeOrientation::Forward);
        model.edges.add(edge)
    }

    #[test]
    fn trim_cap_arc_in_place_quarter_to_eighth_short_way() {
        // Quarter arc on the +z normal plane centred at origin,
        // sweep 0 → π/2 (i.e. (1,0,0) → (0,1,0)). Trim to (1,0,0) →
        // (cos π/4, sin π/4, 0). vertex at (1, 1, 0) outward (1,1,0)/√2
        // — midpoint of the short-way sub-arc sits at angle π/8, well
        // inside the +x/+y quadrant, so the V-side score is positive
        // and the short sweep is kept.
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let mut model = BRepModel::new();
        let edge_id = build_single_arc_edge(&mut model, arc);

        let new_start = pt(1.0, 0.0, 0.0);
        let new_end = pt(
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        trim_cap_arc_in_place(
            &mut model,
            edge_id,
            new_start,
            new_end,
            pt(1.0, 1.0, 0.0),
            vec3(
                std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            1.0e-9,
        )
        .expect("trim succeeds");

        let edge = model.edges.get(edge_id).expect("edge");
        let trimmed = model
            .curves
            .get(edge.curve_id)
            .expect("curve")
            .as_any()
            .downcast_ref::<Arc>()
            .expect("Arc")
            .clone();
        assert!(
            (trimmed.start_angle - 0.0).abs() < 1.0e-12,
            "start_angle expected 0, got {}",
            trimmed.start_angle
        );
        assert!(
            (trimmed.sweep_angle - std::f64::consts::FRAC_PI_4).abs() < 1.0e-12,
            "sweep_angle expected π/4 (short way), got {}",
            trimmed.sweep_angle
        );
    }

    #[test]
    fn trim_cap_arc_in_place_v_side_flip_picks_long_way() {
        // Same quarter-arc as above, requested same endpoints, but
        // vertex_outward points into −x − y so the +x/+y quadrant
        // midpoint scores negative — algorithm must flip to the
        // 2π − π/4 = 7π/4 sweep (long way around, signed negative).
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let mut model = BRepModel::new();
        let edge_id = build_single_arc_edge(&mut model, arc);

        let new_start = pt(1.0, 0.0, 0.0);
        let new_end = pt(
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        trim_cap_arc_in_place(
            &mut model,
            edge_id,
            new_start,
            new_end,
            pt(-1.0, -1.0, 0.0),
            vec3(
                -std::f64::consts::FRAC_1_SQRT_2,
                -std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            1.0e-9,
        )
        .expect("trim succeeds");

        let edge = model.edges.get(edge_id).expect("edge");
        let trimmed = model
            .curves
            .get(edge.curve_id)
            .expect("curve")
            .as_any()
            .downcast_ref::<Arc>()
            .expect("Arc")
            .clone();
        // Long way: sweep should be π/4 − 2π = −7π/4.
        let expected = std::f64::consts::FRAC_PI_4 - std::f64::consts::TAU;
        assert!(
            (trimmed.sweep_angle - expected).abs() < 1.0e-12,
            "expected long-way sweep {}, got {}",
            expected,
            trimmed.sweep_angle
        );
    }

    #[test]
    fn trim_cap_arc_in_place_preserves_frame_after_replace() {
        // Build an arc with a deliberately non-canonical x_axis (rotate
        // the default +X by π/8). Arc::new canonicalises x_axis to +X
        // for a +Z normal, so we hand-build the Arc via struct literal
        // here to make the test meaningful — the helper must NOT call
        // Arc::new during replace.
        let half = std::f64::consts::FRAC_PI_4 / 2.0; // π/8
        let (sin_h, cos_h) = half.sin_cos();
        let custom_x = vec3(cos_h, sin_h, 0.0);
        let original = Arc {
            center: pt(0.0, 0.0, 0.0),
            normal: vec3(0.0, 0.0, 1.0),
            x_axis: custom_x,
            radius: 1.0,
            start_angle: 0.0,
            sweep_angle: std::f64::consts::FRAC_PI_2,
            range: crate::primitives::curve::ParameterRange::unit(),
        };

        let mut model = BRepModel::new();
        // We cannot use build_single_arc_edge because that path
        // evaluates the arc directly and uses VertexStore::add — which
        // is fine, but we hand-build here for explicit control over
        // the start / end positions.
        let start = original.evaluate(0.0).expect("start eval").position;
        let end = original.evaluate(1.0).expect("end eval").position;
        let v0 = model.vertices.add(start.x, start.y, start.z);
        let v1 = model.vertices.add(end.x, end.y, end.z);
        let curve_id = model.curves.add(Box::new(original));
        let edge = Edge::new_auto_range(0, v0, v1, curve_id, EdgeOrientation::Forward);
        let edge_id = model.edges.add(edge);

        trim_cap_arc_in_place(
            &mut model,
            edge_id,
            start,
            end,
            pt(1.0, 1.0, 0.0),
            vec3(
                std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            1.0e-9,
        )
        .expect("trim succeeds (same endpoints)");

        let edge = model.edges.get(edge_id).expect("edge");
        let trimmed = model
            .curves
            .get(edge.curve_id)
            .expect("curve")
            .as_any()
            .downcast_ref::<Arc>()
            .expect("Arc")
            .clone();
        // The custom x_axis must survive — Arc::new would have
        // canonicalised it to +X for a +Z normal.
        assert!(
            (trimmed.x_axis.x - custom_x.x).abs() < 1.0e-12
                && (trimmed.x_axis.y - custom_x.y).abs() < 1.0e-12,
            "x_axis frame mutated: was {:?}, got {:?}",
            custom_x,
            trimmed.x_axis
        );
    }

    #[test]
    fn trim_cap_arc_in_place_rejects_off_circle_endpoint() {
        // Endpoint half a unit off the unit circle → must trip the
        // tolerance gate inside trim_cap_arc_in_place.
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let mut model = BRepModel::new();
        let edge_id = build_single_arc_edge(&mut model, arc);

        let result = trim_cap_arc_in_place(
            &mut model,
            edge_id,
            pt(1.0, 0.0, 0.0),
            pt(0.5, 0.5, 0.0), // |·| = √0.5 ≠ 1, off the circle
            pt(1.0, 1.0, 0.0),
            vec3(
                std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            1.0e-9,
        );
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(
                    msg.contains("deviates from cap circle"),
                    "expected diagnostic about off-circle endpoint, got: {}",
                    msg
                );
            }
            other => panic!(
                "expected InvalidGeometry for off-circle endpoint, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn arc_to_rational_quadratic_controls_endpoints_lie_on_arc() {
        // Quarter arc (0 → π/2) on unit circle: control net P_0, P_1, P_2
        // — endpoints must coincide with the arc's geometric endpoints.
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let (pts, ws) = arc_to_rational_quadratic_controls(&arc).expect("controls");
        assert!(approx_eq_pt(pts[0], pt(1.0, 0.0, 0.0), 1.0e-12));
        assert!(approx_eq_pt(pts[2], pt(0.0, 1.0, 0.0), 1.0e-12));
        // Weights for quarter-arc: cos(π/4) = √2/2.
        assert!((ws[0] - 1.0).abs() < 1.0e-12);
        assert!((ws[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1.0e-12);
        assert!((ws[2] - 1.0).abs() < 1.0e-12);
    }

    #[test]
    fn arc_to_rational_quadratic_controls_quarter_arc_midpoint_reproduces_circle() {
        // The rational-quadratic Bezier evaluated at u = 0.5 must land
        // on the geometric mid-arc point (cos π/4, sin π/4, 0). Eval
        // formula: R(u) = Σ w_i B_i^2(u) P_i / Σ w_i B_i^2(u), with
        // Bernstein basis B_0^2 = (1-u)², B_1^2 = 2u(1-u), B_2^2 = u².
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc");
        let (pts, ws) = arc_to_rational_quadratic_controls(&arc).expect("controls");

        let u = 0.5;
        let b = [(1.0 - u) * (1.0 - u), 2.0 * u * (1.0 - u), u * u];
        let denom = ws[0] * b[0] + ws[1] * b[1] + ws[2] * b[2];
        let num_x = ws[0] * b[0] * pts[0].x + ws[1] * b[1] * pts[1].x + ws[2] * b[2] * pts[2].x;
        let num_y = ws[0] * b[0] * pts[0].y + ws[1] * b[1] * pts[1].y + ws[2] * b[2] * pts[2].y;
        let num_z = ws[0] * b[0] * pts[0].z + ws[1] * b[1] * pts[1].z + ws[2] * b[2] * pts[2].z;
        let mid = pt(num_x / denom, num_y / denom, num_z / denom);
        let expected = pt(
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        assert!(
            approx_eq_pt(mid, expected, 1.0e-12),
            "rational-quadratic midpoint {:?} ≠ analytical {:?}",
            mid,
            expected
        );
    }

    #[test]
    fn arc_to_rational_quadratic_controls_rejects_half_circle_or_more() {
        // Sweep = π (half-circle) hits the weight-zero singularity.
        // A single rational-quadratic segment cannot represent it
        // (T_mid → ∞); helper must return InvalidGeometry, not silently
        // emit a control net with a degenerate weight or NaN point.
        let arc = Arc::new(
            pt(0.0, 0.0, 0.0),
            vec3(0.0, 0.0, 1.0),
            1.0,
            0.0,
            std::f64::consts::PI,
        )
        .expect("arc");
        let result = arc_to_rational_quadratic_controls(&arc);
        match result {
            Err(OperationError::InvalidGeometry(msg)) => {
                assert!(
                    msg.contains("rational-quadratic")
                        || msg.contains("π")
                        || msg.contains("PI")
                        || msg.contains("sweep"),
                    "diagnostic should reference sweep / π / rational-quadratic, got: {}",
                    msg
                );
            }
            other => panic!(
                "expected InvalidGeometry for half-circle sweep, got {:?}",
                other
            ),
        }
    }

    // -------------------------------------------------------------------
    // F5-β.5.1 — FilletType::PerEdgeConstant
    //
    // Coverage:
    //   - Clone / Debug invariants on the new variant.
    //   - `validate_fillet_inputs` accepts a fully-covered, finite-and-
    //     positive radius map and rejects every structural / numeric
    //     mismatch (empty, missing entry, extra entry, non-finite,
    //     zero, sub-tolerance).
    //   - `fillet_type_to_blend_radius` looks up by edge id.
    //   - Eight proptests stress the validator over randomised maps,
    //     mutations, and permutations.
    // -------------------------------------------------------------------

    /// Helper: build a model with `n` distinct line edges and return
    /// the solid id plus the list of edge ids. Each edge sits on its
    /// own pair of unit-displaced vertices so half-edge-length bounds
    /// always permit a radius of 0.1.
    fn build_n_edge_model(n: usize) -> (BRepModel, SolidId, Vec<EdgeId>) {
        let mut model = BRepModel::new();
        let solid_id = build_unit_box(&mut model);
        let mut edges = Vec::with_capacity(n);
        for i in 0..n {
            let from = Point3::new(i as f64 * 10.0, 0.0, 0.0);
            let to = Point3::new(i as f64 * 10.0 + 4.0, 0.0, 0.0);
            let (eid, _, _) = add_simple_edge(&mut model, from, to);
            edges.push(eid);
        }
        (model, solid_id, edges)
    }

    fn per_edge_map(entries: &[(EdgeId, f64)]) -> HashMap<EdgeId, f64> {
        entries.iter().copied().collect()
    }

    fn opts_with_per_edge(map: HashMap<EdgeId, f64>) -> FilletOptions {
        FilletOptions {
            radius: 1.0,
            fillet_type: FilletType::PerEdgeConstant(map),
            ..Default::default()
        }
    }

    #[test]
    fn per_edge_constant_clone_preserves_map() {
        let mut m = HashMap::new();
        m.insert(7_u32 as EdgeId, 1.25);
        m.insert(11_u32 as EdgeId, 2.5);
        let ft = FilletType::PerEdgeConstant(m.clone());
        let cloned = ft.clone();
        match cloned {
            FilletType::PerEdgeConstant(c) => {
                assert_eq!(c.len(), m.len());
                for (k, v) in m.iter() {
                    assert!((c.get(k).copied().unwrap_or(0.0) - v).abs() < 1e-12);
                }
            }
            other => panic!("expected PerEdgeConstant, got {other:?}"),
        }
    }

    #[test]
    fn per_edge_constant_debug_includes_entries_and_label() {
        let mut m = HashMap::new();
        m.insert(3_u32 as EdgeId, 0.75);
        let ft = FilletType::PerEdgeConstant(m);
        let s = format!("{:?}", ft);
        assert!(s.contains("PerEdgeConstant"), "missing label: {s}");
        assert!(s.contains("3"), "missing edge id: {s}");
        assert!(s.contains("0.75"), "missing radius: {s}");
    }

    #[test]
    fn per_edge_constant_debug_is_deterministic_across_insertion_order() {
        // HashMap iteration order is randomised; the Debug impl
        // must sort by edge id so timeline replay diffs are
        // stable. We build two maps with the same logical entries
        // inserted in opposite order and assert their Debug strings
        // match exactly.
        let mut a = HashMap::new();
        a.insert(2_u32 as EdgeId, 1.0);
        a.insert(5_u32 as EdgeId, 2.0);
        a.insert(11_u32 as EdgeId, 3.0);

        let mut b = HashMap::new();
        b.insert(11_u32 as EdgeId, 3.0);
        b.insert(2_u32 as EdgeId, 1.0);
        b.insert(5_u32 as EdgeId, 2.0);

        assert_eq!(
            format!("{:?}", FilletType::PerEdgeConstant(a)),
            format!("{:?}", FilletType::PerEdgeConstant(b)),
        );
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_accepts_full_coverage() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        let map = per_edge_map(&[(edges[0], 0.5), (edges[1], 0.75), (edges[2], 1.0)]);
        let opts = opts_with_per_edge(map);
        assert!(validate_fillet_inputs(&model, solid_id, &edges, &opts).is_ok());
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_empty_map() {
        let (model, solid_id, edges) = build_n_edge_model(1);
        let opts = opts_with_per_edge(HashMap::new());
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeConstant"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_missing_edge() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        // Two edges in the selection, only one in the map.
        let map = per_edge_map(&[(edges[0], 1.0)]);
        let opts = opts_with_per_edge(map);
        let result = validate_fillet_inputs(&model, solid_id, &edges[..2], &opts);
        match result {
            Err(OperationError::InvalidInput { received, .. }) => {
                assert!(received.contains("no radius entry"), "{received}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_extra_map_entry() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        // Selection has 1 edge; map has 2 — one extra beyond the
        // selection. Catches stale UI dictionary entries.
        let map = per_edge_map(&[(edges[0], 1.0), (edges[1], 0.5)]);
        let opts = opts_with_per_edge(map);
        let result = validate_fillet_inputs(&model, solid_id, &edges[..1], &opts);
        match result {
            Err(OperationError::InvalidInput { received, .. }) => {
                assert!(received.contains("not in the selection"), "{received}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_non_finite_radius() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_map(&[(edges[0], 1.0), (edges[1], f64::NAN)]);
        let opts = opts_with_per_edge(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeConstant"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }

        let map = per_edge_map(&[(edges[0], 1.0), (edges[1], f64::INFINITY)]);
        let opts = opts_with_per_edge(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { .. }) => {}
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_zero_or_negative_radius() {
        let (model, solid_id, edges) = build_n_edge_model(2);

        let map = per_edge_map(&[(edges[0], 1.0), (edges[1], 0.0)]);
        let opts = opts_with_per_edge(map);
        assert!(matches!(
            validate_fillet_inputs(&model, solid_id, &edges, &opts),
            Err(OperationError::InvalidInput { .. })
        ));

        let map = per_edge_map(&[(edges[0], 1.0), (edges[1], -0.5)]);
        let opts = opts_with_per_edge(map);
        assert!(matches!(
            validate_fillet_inputs(&model, solid_id, &edges, &opts),
            Err(OperationError::InvalidInput { .. })
        ));
    }

    #[test]
    fn validate_fillet_inputs_per_edge_constant_rejects_sub_tolerance_radius() {
        let (model, solid_id, edges) = build_n_edge_model(1);
        let tol = Tolerance::default().distance();
        // Half of the default tolerance is definitely below the gate
        // and well above the 0.0 short-circuit, exercising the
        // `r <= tol` arm specifically.
        let r_sub = tol * 0.5;
        let map = per_edge_map(&[(edges[0], r_sub)]);
        let opts = opts_with_per_edge(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeConstant"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_to_blend_radius_per_edge_constant_returns_edge_value() {
        let mut m = HashMap::new();
        m.insert(7_u32 as EdgeId, 2.0);
        m.insert(13_u32 as EdgeId, 3.5);
        let ft = FilletType::PerEdgeConstant(m);
        match fillet_type_to_blend_radius(&ft, 13, &HashMap::new()) {
            BlendRadius::Constant(r) => assert!((r - 3.5).abs() < 1e-12),
            other => panic!("expected BlendRadius::Constant(3.5), got {other:?}"),
        }
        match fillet_type_to_blend_radius(&ft, 7, &HashMap::new()) {
            BlendRadius::Constant(r) => assert!((r - 2.0).abs() < 1e-12),
            other => panic!("expected BlendRadius::Constant(2.0), got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_to_blend_radius_per_edge_constant_missing_key_falls_back_to_zero() {
        // Defensive fallback only — by the time this is called,
        // `validate_fillet_inputs` has already enforced coverage.
        // The fallback exists so the kernel never panics on a logic
        // violation and the downstream `InvalidRadius(0.0)` gate
        // surfaces a typed error instead.
        let mut m = HashMap::new();
        m.insert(7_u32 as EdgeId, 2.0);
        let ft = FilletType::PerEdgeConstant(m);
        match fillet_type_to_blend_radius(&ft, 99, &HashMap::new()) {
            BlendRadius::Constant(r) => assert!(r == 0.0),
            other => panic!("expected BlendRadius::Constant(0.0), got {other:?}"),
        }
    }

    // -------------------------------------------------------------------
    // F5-β.5.6 — FilletType::PerEdgeProfile (mixed-kind per-edge radii)
    //
    // Coverage:
    //   - Clone / Debug invariants on the mixed-kind variant
    //     (sorted-by-edge-id Debug for replay determinism).
    //   - `validate_fillet_inputs` accepts mixed-kind maps and
    //     rejects every structural / per-profile failure.
    //   - `fillet_type_to_blend_radius` returns the exact profile
    //     shape for each edge.
    // -------------------------------------------------------------------

    fn per_edge_profile_map(
        entries: &[(EdgeId, EdgeFilletProfile)],
    ) -> HashMap<EdgeId, EdgeFilletProfile> {
        entries.iter().cloned().collect()
    }

    fn opts_with_per_edge_profile(map: HashMap<EdgeId, EdgeFilletProfile>) -> FilletOptions {
        FilletOptions {
            radius: 1.0,
            fillet_type: FilletType::PerEdgeProfile(map),
            ..Default::default()
        }
    }

    #[test]
    fn per_edge_profile_debug_is_sorted() {
        // Insert in shuffled order; the Debug output must list
        // entries in ascending edge-id order so replay diffs of
        // recorded-operation JSON are stable.
        let mut a = HashMap::new();
        a.insert(
            11_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(3.0)),
        );
        a.insert(
            2_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
        );
        a.insert(
            5_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Linear {
                start: 0.5,
                end: 2.0,
            }),
        );

        let mut b = HashMap::new();
        b.insert(
            5_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Linear {
                start: 0.5,
                end: 2.0,
            }),
        );
        b.insert(
            2_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
        );
        b.insert(
            11_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(3.0)),
        );

        assert_eq!(
            format!("{:?}", FilletType::PerEdgeProfile(a)),
            format!("{:?}", FilletType::PerEdgeProfile(b)),
        );
    }

    #[test]
    fn per_edge_profile_clone_preserves_map() {
        let mut m = HashMap::new();
        m.insert(
            7_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(1.25)),
        );
        m.insert(
            11_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Variable(vec![(0.0, 0.5), (1.0, 1.5)])),
        );
        let ft = FilletType::PerEdgeProfile(m.clone());
        let cloned = ft.clone();
        match cloned {
            FilletType::PerEdgeProfile(c) => {
                assert_eq!(c.len(), m.len());
                assert_eq!(
                    c.get(&7),
                    Some(&EdgeFilletProfile::Radius(BlendRadius::Constant(1.25)))
                );
                assert_eq!(
                    c.get(&11),
                    Some(&EdgeFilletProfile::Radius(BlendRadius::Variable(vec![
                        (0.0, 0.5),
                        (1.0, 1.5)
                    ])))
                );
            }
            other => panic!("expected PerEdgeProfile, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_accepts_mixed_kinds() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)),
            ),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Linear {
                    start: 0.3,
                    end: 0.8,
                }),
            ),
            (
                edges[2],
                EdgeFilletProfile::Radius(BlendRadius::Variable(vec![
                    (0.0, 0.4),
                    (0.5, 0.6),
                    (1.0, 0.4),
                ])),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        assert!(validate_fillet_inputs(&model, solid_id, &edges, &opts).is_ok());
    }

    #[test]
    fn validate_per_edge_profile_rejects_empty_map() {
        let (model, solid_id, edges) = build_n_edge_model(1);
        let opts = opts_with_per_edge_profile(HashMap::new());
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_missing_edge() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        // Three edges selected, only two in the map.
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)),
            ),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.75)),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { received, .. }) => {
                assert!(received.contains("no profile entry"), "{received}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_extra_entry() {
        let (model, solid_id, edges) = build_n_edge_model(3);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)),
            ),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.75)),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges[..1], &opts) {
            Err(OperationError::InvalidInput { received, .. }) => {
                assert!(received.contains("not in the selection"), "{received}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_negative_constant() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
            ),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Constant(-0.5)),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Constant"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_zero_linear_endpoint() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
            ),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Linear {
                    start: 0.0,
                    end: 1.0,
                }),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Linear"), "{parameter}");
                assert!(parameter.contains("start"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_non_monotone_variable_stations() {
        let (model, solid_id, edges) = build_n_edge_model(1);
        // Stations [0.0, 0.5, 0.3] — third station regresses.
        let map = per_edge_profile_map(&[(
            edges[0],
            EdgeFilletProfile::Radius(BlendRadius::Variable(vec![
                (0.0, 0.5),
                (0.5, 0.7),
                (0.3, 0.6),
            ])),
        )]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Variable"), "{parameter}");
                assert!(parameter.contains("station"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn fillet_type_to_blend_radius_per_edge_profile_picks_entry() {
        let mut m = HashMap::new();
        m.insert(
            7_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(2.0)),
        );
        m.insert(
            13_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Linear {
                start: 0.5,
                end: 1.5,
            }),
        );
        m.insert(
            19_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Variable(vec![(0.0, 0.3), (1.0, 0.8)])),
        );
        let ft = FilletType::PerEdgeProfile(m);
        assert_eq!(
            fillet_type_to_blend_radius(&ft, 7, &HashMap::new()),
            BlendRadius::Constant(2.0)
        );
        assert_eq!(
            fillet_type_to_blend_radius(&ft, 13, &HashMap::new()),
            BlendRadius::Linear {
                start: 0.5,
                end: 1.5,
            }
        );
        assert_eq!(
            fillet_type_to_blend_radius(&ft, 19, &HashMap::new()),
            BlendRadius::Variable(vec![(0.0, 0.3), (1.0, 0.8)])
        );
    }

    #[test]
    fn fillet_type_to_blend_radius_per_edge_profile_missing_key_falls_back_to_zero() {
        // Defensive fallback only — by the time this is called,
        // `validate_fillet_inputs` has already enforced coverage.
        let mut m = HashMap::new();
        m.insert(
            7_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(2.0)),
        );
        let ft = FilletType::PerEdgeProfile(m);
        assert_eq!(
            fillet_type_to_blend_radius(&ft, 99, &HashMap::new()),
            BlendRadius::Constant(0.0)
        );
    }

    // -------------------------------------------------------------------
    // F5-β.5.7 — chord-in-per-edge-profile coverage
    //
    // Each new test pins one invariant of the new
    // `EdgeFilletProfile::Chord(_)` variant inside the
    // `FilletType::PerEdgeProfile` map shape:
    //   - Clone / Debug behave the same way as for radius entries.
    //   - `validate_fillet_inputs` rejects non-positive / non-finite
    //     chords with a parameter name that includes `Chord`.
    //   - A chord-and-radius mix is accepted (the variant is
    //     designed exactly for this).
    //   - `fillet_type_to_blend_radius` reports `Constant(c)` for
    //     a Chord entry (placeholder for the graph; the surgery
    //     time conversion uses the local dihedral).
    //   - `EdgeFilletProfile::max_radius_bound` / `min_radius_bound`
    //     report 0.0 / c/2 for Chord and delegate to the inner
    //     `BlendRadius` for `Radius(_)`.
    // -------------------------------------------------------------------

    #[test]
    fn per_edge_profile_chord_clone_is_deep() {
        let mut m = HashMap::new();
        m.insert(3_u32 as EdgeId, EdgeFilletProfile::Chord(0.5));
        m.insert(
            5_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(0.25)),
        );
        let ft = FilletType::PerEdgeProfile(m.clone());
        let cloned = ft.clone();
        if let FilletType::PerEdgeProfile(c) = cloned {
            assert_eq!(c, m);
        } else {
            panic!("expected PerEdgeProfile");
        }
    }

    #[test]
    fn per_edge_profile_chord_debug_is_sorted() {
        let mut m = HashMap::new();
        m.insert(11_u32 as EdgeId, EdgeFilletProfile::Chord(0.7));
        m.insert(
            2_u32 as EdgeId,
            EdgeFilletProfile::Radius(BlendRadius::Constant(0.25)),
        );
        m.insert(7_u32 as EdgeId, EdgeFilletProfile::Chord(0.4));
        let ft = FilletType::PerEdgeProfile(m);
        let s = format!("{:?}", ft);
        // edges 2, 7, 11 must appear in that order in the Debug output.
        let p2 = s.find("2").expect("edge 2 in debug");
        let p7 = s.find("7").expect("edge 7 in debug");
        let p11 = s.find("11").expect("edge 11 in debug");
        assert!(p2 < p7 && p7 < p11, "Debug output not sorted: {}", s);
    }

    #[test]
    fn validate_per_edge_profile_rejects_negative_chord() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
            ),
            (edges[1], EdgeFilletProfile::Chord(-0.5)),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Chord"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_zero_chord() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
            ),
            (edges[1], EdgeFilletProfile::Chord(0.0)),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Chord"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_rejects_non_finite_chord() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (
                edges[0],
                EdgeFilletProfile::Radius(BlendRadius::Constant(1.0)),
            ),
            (edges[1], EdgeFilletProfile::Chord(f64::NAN)),
        ]);
        let opts = opts_with_per_edge_profile(map);
        match validate_fillet_inputs(&model, solid_id, &edges, &opts) {
            Err(OperationError::InvalidInput { parameter, .. }) => {
                assert!(parameter.contains("PerEdgeProfile"), "{parameter}");
                assert!(parameter.contains("Chord"), "{parameter}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validate_per_edge_profile_accepts_chord_and_radius_mix() {
        let (model, solid_id, edges) = build_n_edge_model(2);
        let map = per_edge_profile_map(&[
            (edges[0], EdgeFilletProfile::Chord(0.4)),
            (
                edges[1],
                EdgeFilletProfile::Radius(BlendRadius::Constant(0.3)),
            ),
        ]);
        let opts = opts_with_per_edge_profile(map);
        assert!(validate_fillet_inputs(&model, solid_id, &edges, &opts).is_ok());
    }

    #[test]
    /// AUDIT 2026-09-03 — this test used to be
    /// `..._chord_returns_constant` and asserted `Constant(0.6)` for
    /// `Chord(0.6)`: it pinned the chord length being handed to the
    /// blend graph as if it were a radius. The graph now receives the
    /// radius the `resolve_chord_radii` seam measured, and receives
    /// `Constant(0.0)` — a refusal that surfaces downstream as
    /// `InvalidRadius(0.0)` — when no measurement was recorded.
    fn fillet_type_to_blend_radius_per_edge_profile_chord_returns_measured_radius() {
        let mut m = HashMap::new();
        let chord_edge = 7_u32 as EdgeId;
        m.insert(chord_edge, EdgeFilletProfile::Chord(0.6));
        let ft = FilletType::PerEdgeProfile(m);

        // A 90° dihedral: r = 0.6 / (2 sin 45°) = 0.6/√2.
        let measured = 0.6 / 2.0_f64.sqrt();
        let mut chord_radii = HashMap::new();
        chord_radii.insert(chord_edge, measured);
        assert_eq!(
            fillet_type_to_blend_radius(&ft, chord_edge, &chord_radii),
            BlendRadius::Constant(measured)
        );
        assert_ne!(
            fillet_type_to_blend_radius(&ft, chord_edge, &chord_radii),
            BlendRadius::Constant(0.6),
            "the chord length must never reach the graph as a radius"
        );

        // No measurement: refuse with 0.0 rather than guess.
        assert_eq!(
            fillet_type_to_blend_radius(&ft, chord_edge, &HashMap::new()),
            BlendRadius::Constant(0.0)
        );
    }

    #[test]
    fn edge_fillet_profile_max_radius_bound_chord_is_zero() {
        // Conservative: chord can produce arbitrarily large radii at
        // small dihedrals, so F6-α gate must be skipped.
        assert_eq!(EdgeFilletProfile::Chord(0.5).max_radius_bound(), 0.0);
    }

    #[test]
    fn edge_fillet_profile_min_radius_bound_chord_is_half() {
        let v = EdgeFilletProfile::Chord(0.6).min_radius_bound();
        assert!((v - 0.3).abs() < 1e-12);
    }

    #[test]
    fn edge_fillet_profile_radius_bounds_delegate_to_inner() {
        let p = EdgeFilletProfile::Radius(BlendRadius::Linear {
            start: 0.1,
            end: 0.5,
        });
        assert!((p.max_radius_bound() - 0.5).abs() < 1e-12);
        assert!((p.min_radius_bound() - 0.1).abs() < 1e-12);
    }

    // -------------------------------------------------------------------
    // Proptest harness for `validate_fillet_inputs` with PerEdgeConstant.
    //
    // Strategy:
    //   - `arb_radius_finite_positive`: finite radius in (tol, 100).
    //   - `arb_selection_size`: 1..=8 edges per case.
    //   - For each case, build a model with N edges, derive a
    //     correctly-shaped map, and run a focused mutation.
    //
    // Each property is *deterministic* given its random inputs: the
    // validator's expected return value is computable from the
    // mutation, not from a re-implementation of the validator. This
    // catches drift between the validator's logic and its
    // specification.
    // -------------------------------------------------------------------

    fn arb_radius_finite_positive() -> impl Strategy<Value = f64> {
        // (tol, 100). Default tolerance is ~1e-6, so 1e-3 is a safe
        // floor that always passes the `r > tol` gate without
        // collapsing into the NumericalError regime.
        (1e-3_f64..100.0_f64).prop_filter("must be finite", |r| r.is_finite())
    }

    fn arb_selection_size() -> impl Strategy<Value = usize> {
        1usize..=8
    }

    /// Build one of the three `BlendRadius` variants with a non-
    /// trivial, validation-passing shape from a `seed`. The variant
    /// kind is picked by `kind % 3`. Radii are deterministically
    /// derived from the seed so prop-test minimisation produces
    /// reproducible cases. Variable stations are fixed monotone
    /// `[0.0, 0.5, 1.0]`; radii vary by seed.
    fn build_arb_blend_radius(seed: u64, kind: u8) -> BlendRadius {
        let r0 = 0.1 + ((seed % 4000) as f64) / 1000.0;
        let r1 = 0.1 + (((seed >> 7) % 4000) as f64) / 1000.0;
        let r2 = 0.1 + (((seed >> 13) % 4000) as f64) / 1000.0;
        match kind % 3 {
            0 => BlendRadius::Constant(r0),
            1 => BlendRadius::Linear { start: r0, end: r1 },
            _ => BlendRadius::Variable(vec![(0.0, r0), (0.5, r1), (1.0, r2)]),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 96,
            max_global_rejects: 4096,
            ..ProptestConfig::default()
        })]

        /// Any correctly-shaped per-edge map (every selected edge
        /// has exactly one entry, every radius finite-positive)
        /// must be accepted by `validate_fillet_inputs`.
        #[test]
        fn prop_validate_fillet_inputs_per_edge_constant_accepts_any_valid_coverage(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            // Derive deterministic radii from the seed so every
            // edge gets a distinct, finite-positive value.
            let mut map: HashMap<EdgeId, f64> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                // Map seed+index → (0.1, 5.1) deterministically.
                let bits = seed.wrapping_add(i as u64);
                let r = 0.1 + ((bits % 5000) as f64) / 1000.0;
                map.insert(e, r);
            }
            let opts = opts_with_per_edge(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_ok(), "expected Ok, got {result:?}");
        }

        /// Removing any single edge's entry from an otherwise-valid
        /// map always trips the coverage check.
        #[test]
        fn prop_validate_fillet_inputs_rejects_any_missing_edge(
            n in 2usize..=8,
            drop_index in 0usize..8,
            r in arb_radius_finite_positive(),
        ) {
            let drop_index = drop_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, f64> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == drop_index { continue; }
                map.insert(e, r);
            }
            let opts = opts_with_per_edge(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(
                matches!(result, Err(OperationError::InvalidInput { .. })),
                "expected InvalidInput for missing edge, got {result:?}",
            );
        }

        /// Adding an extra map key not in the selection always
        /// trips the "no extras" check.
        #[test]
        fn prop_validate_fillet_inputs_rejects_any_extra_key(
            n in arb_selection_size(),
            r in arb_radius_finite_positive(),
            extra_offset in 1u32..=1024,
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, f64> = edges
                .iter()
                .map(|&e| (e, r))
                .collect();
            // Inject an edge id guaranteed not in the selection.
            let max_eid: EdgeId = *edges.iter().max().expect("non-empty by strategy");
            let extra: EdgeId = max_eid + extra_offset;
            // Re-verify it's not already in the map (only true if
            // the model happened to allocate that id, which our
            // helper doesn't — but be defensive).
            prop_assume!(!map.contains_key(&extra));
            map.insert(extra, r);
            let opts = opts_with_per_edge(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(
                matches!(result, Err(OperationError::InvalidInput { .. })),
                "expected InvalidInput for extra key, got {result:?}",
            );
        }

        /// Replacing any one edge's radius with zero or negative
        /// must reject. Catches misses where the validator skips
        /// per-entry numeric checks after coverage passes.
        #[test]
        fn prop_validate_fillet_inputs_rejects_any_non_positive_radius(
            n in arb_selection_size(),
            bad_index in 0usize..8,
            good_r in arb_radius_finite_positive(),
            bad_r in -50.0_f64..=0.0,
        ) {
            let bad_index = bad_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, f64> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let r = if i == bad_index { bad_r } else { good_r };
                map.insert(e, r);
            }
            let opts = opts_with_per_edge(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(
                matches!(result, Err(OperationError::InvalidInput { .. })),
                "expected InvalidInput for non-positive radius, got {result:?}",
            );
        }

        /// Non-finite radii (NaN, +∞) at any position are rejected.
        #[test]
        fn prop_validate_fillet_inputs_rejects_any_non_finite_radius(
            n in arb_selection_size(),
            bad_index in 0usize..8,
            good_r in arb_radius_finite_positive(),
            use_nan in any::<bool>(),
        ) {
            let bad_index = bad_index % n;
            let bad_r = if use_nan { f64::NAN } else { f64::INFINITY };
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, f64> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let r = if i == bad_index { bad_r } else { good_r };
                map.insert(e, r);
            }
            let opts = opts_with_per_edge(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(
                matches!(result, Err(OperationError::InvalidInput { .. })),
                "expected InvalidInput for non-finite radius, got {result:?}",
            );
        }

        /// Lookup faithfulness: `fillet_type_to_blend_radius` must
        /// return exactly the map's value (as `Constant(r)`) for
        /// every present key.
        #[test]
        fn prop_fillet_type_to_blend_radius_returns_map_value_for_existing_key(
            n in arb_selection_size(),
            r in arb_radius_finite_positive(),
        ) {
            let (_, _, edges) = build_n_edge_model(n);
            let map: HashMap<EdgeId, f64> = edges.iter().map(|&e| (e, r)).collect();
            let ft = FilletType::PerEdgeConstant(map);
            for &e in &edges {
                match fillet_type_to_blend_radius(&ft, e, &HashMap::new()) {
                    BlendRadius::Constant(out) => prop_assert!(
                        (out - r).abs() < 1e-12,
                        "out={out} r={r}",
                    ),
                    other => prop_assert!(
                        false,
                        "expected Constant({r}), got {other:?}",
                    ),
                }
            }
        }

        /// Clone round-trip: cloning a PerEdgeConstant variant
        /// preserves every entry exactly.
        #[test]
        fn prop_per_edge_constant_clone_round_trip(
            n in arb_selection_size(),
            r in arb_radius_finite_positive(),
        ) {
            let (_, _, edges) = build_n_edge_model(n);
            let original: HashMap<EdgeId, f64> =
                edges.iter().map(|&e| (e, r)).collect();
            let ft = FilletType::PerEdgeConstant(original.clone());
            let cloned = ft.clone();
            match cloned {
                FilletType::PerEdgeConstant(c) => {
                    prop_assert_eq!(c.len(), original.len());
                    for (k, v) in &original {
                        let got = c.get(k).copied().unwrap_or(f64::NAN);
                        prop_assert!((got - v).abs() < 1e-12);
                    }
                }
                other => prop_assert!(
                    false,
                    "expected PerEdgeConstant, got {other:?}",
                ),
            }
        }

        /// Debug output is permutation-invariant: two maps with the
        /// same entries inserted in any order produce identical
        /// Debug strings. The recorded-operation JSON depends on
        /// this for stable timeline diffs.
        #[test]
        fn prop_per_edge_constant_debug_is_deterministic_under_permutations(
            entries in proptest::collection::vec(
                (0u32..1024, arb_radius_finite_positive()),
                1..=8,
            ),
        ) {
            // Dedupe by edge id — HashMap insertion would otherwise
            // collapse duplicates non-deterministically depending on
            // order.
            let mut dedup: HashMap<EdgeId, f64> = HashMap::new();
            for (e, r) in &entries {
                dedup.insert(*e as EdgeId, *r);
            }
            let mut sorted: Vec<(EdgeId, f64)> = dedup.iter().map(|(&k, &v)| (k, v)).collect();
            sorted.sort_by_key(|(k, _)| *k);
            let mut reversed = sorted.clone();
            reversed.reverse();

            let map_a: HashMap<EdgeId, f64> = sorted.into_iter().collect();
            let map_b: HashMap<EdgeId, f64> = reversed.into_iter().collect();
            prop_assert_eq!(
                format!("{:?}", FilletType::PerEdgeConstant(map_a)),
                format!("{:?}", FilletType::PerEdgeConstant(map_b)),
            );
        }

        // -------------------------------------------------------------
        // F5-β.5.6 — `PerEdgeProfile` prop tests
        //
        // Mirrors the `PerEdgeConstant` prop suite above but reaches
        // one level deeper into the per-edge profile. Each prop pins
        // an invariant of the new variant under randomised inputs.
        // The `build_arb_blend_radius` helper lives outside the
        // `proptest!` block (the macro doesn't admit free function
        // definitions inside its body).
        // -------------------------------------------------------------

        /// Every valid per-edge profile map (one entry per selected
        /// edge, finite-positive radii, valid Variable stations) is
        /// accepted by `validate_fillet_inputs`.
        #[test]
        fn prop_validate_per_edge_profile_accepts_any_valid_coverage(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let s = seed.wrapping_add(i as u64);
                map.insert(
                    e,
                    EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                );
            }
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_ok(), "expected Ok, got {result:?}");
        }

        /// Removing any single edge's entry from an otherwise-valid
        /// per-edge-profile map always trips the coverage check.
        #[test]
        fn prop_validate_per_edge_profile_rejects_any_missing_edge(
            n in 2usize..=8,
            drop_index in 0usize..8,
            seed in any::<u64>(),
        ) {
            let drop_index = drop_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == drop_index { continue; }
                let s = seed.wrapping_add(i as u64);
                map.insert(
                    e,
                    EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                );
            }
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_err(), "expected Err, got {result:?}");
        }

        /// Adding any extra (non-selected) edge entry to an otherwise-
        /// valid map trips the no-extras check.
        #[test]
        fn prop_validate_per_edge_profile_rejects_any_extra_key(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let s = seed.wrapping_add(i as u64);
                map.insert(
                    e,
                    EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                );
            }
            // Inject a guaranteed-extra key. `build_n_edge_model`
            // generates edge ids densely from EdgeStore allocation,
            // so a u32 well above any plausibly-allocated id will
            // not collide with the selection.
            let extra: EdgeId = 999_999_u32 as EdgeId;
            map.insert(extra, EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)));
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_err(), "expected Err, got {result:?}");
        }

        /// A negative `Constant` radius on any single edge is always
        /// rejected.
        #[test]
        fn prop_validate_per_edge_profile_rejects_negative_constant_anywhere(
            n in 1usize..=6,
            bad_index in 0usize..8,
            r_neg in -10.0f64..=-1e-6f64,
            seed in any::<u64>(),
        ) {
            let bad_index = bad_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == bad_index {
                    map.insert(e, EdgeFilletProfile::Radius(BlendRadius::Constant(r_neg)));
                } else {
                    let s = seed.wrapping_add(i as u64);
                    map.insert(
                        e,
                        EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                    );
                }
            }
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_err(), "expected Err, got {result:?}");
        }

        /// A `Linear { start, end }` with a non-finite or non-positive
        /// endpoint on any single edge is always rejected.
        #[test]
        fn prop_validate_per_edge_profile_rejects_invalid_linear_endpoint(
            n in 1usize..=6,
            bad_index in 0usize..8,
            // Cover the three failure modes deterministically.
            mode in 0u8..3,
            seed in any::<u64>(),
        ) {
            let bad_index = bad_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == bad_index {
                    let bad = match mode {
                        0 => BlendRadius::Linear { start: 0.0, end: 1.0 },
                        1 => BlendRadius::Linear { start: 1.0, end: -0.5 },
                        _ => BlendRadius::Linear {
                            start: f64::NAN,
                            end: 1.0,
                        },
                    };
                    map.insert(e, EdgeFilletProfile::Radius(bad));
                } else {
                    let s = seed.wrapping_add(i as u64);
                    map.insert(
                        e,
                        EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                    );
                }
            }
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_err(), "expected Err, got {result:?}");
        }

        /// A `Variable` profile with non-monotone stations on any
        /// single edge is always rejected. We perturb a fixed
        /// 3-sample template so the offending edge has stations
        /// `[0.0, 0.5, p]` with `p ≤ 0.5`.
        #[test]
        fn prop_validate_per_edge_profile_rejects_non_monotone_variable(
            n in 1usize..=6,
            bad_index in 0usize..8,
            p_third in 0.0f64..=0.5f64,
            seed in any::<u64>(),
        ) {
            let bad_index = bad_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == bad_index {
                    map.insert(
                        e,
                        EdgeFilletProfile::Radius(BlendRadius::Variable(vec![
                            (0.0, 0.4),
                            (0.5, 0.6),
                            (p_third, 0.4),
                        ])),
                    );
                } else {
                    let s = seed.wrapping_add(i as u64);
                    map.insert(
                        e,
                        EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                    );
                }
            }
            let opts = FilletOptions {
                radius: 1.0,
                fillet_type: FilletType::PerEdgeProfile(map),
                ..Default::default()
            };
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_err(), "expected Err, got {result:?}");
        }

        /// `fillet_type_to_blend_radius` returns the map's stored
        /// profile *unchanged* for every present key. No variant
        /// transmutation, no radius drift.
        #[test]
        fn prop_fillet_type_to_blend_radius_per_edge_profile_round_trip(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (_, _, edges) = build_n_edge_model(n);
            // Keep the inner `BlendRadius` map for round-trip
            // comparison against `fillet_type_to_blend_radius`, and
            // build the matching `EdgeFilletProfile` map by wrapping
            // each entry in `Radius(_)` for the `FilletType` value.
            let mut original: HashMap<EdgeId, BlendRadius> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let s = seed.wrapping_add(i as u64);
                original.insert(e, build_arb_blend_radius(s, (s & 0xff) as u8));
            }
            let profile_map: HashMap<EdgeId, EdgeFilletProfile> = original
                .iter()
                .map(|(&k, v)| (k, EdgeFilletProfile::Radius(v.clone())))
                .collect();
            let ft = FilletType::PerEdgeProfile(profile_map);
            for &e in &edges {
                let expected = original.get(&e).cloned();
                let got = fillet_type_to_blend_radius(&ft, e, &HashMap::new());
                prop_assert_eq!(
                    expected.as_ref(),
                    Some(&got),
                    "edge {:?}: expected {:?}, got {:?}",
                    e,
                    expected,
                    got,
                );
            }
        }

        /// Cloning a `PerEdgeProfile` variant preserves every entry
        /// exactly — including the *kind* of each `BlendRadius`. We
        /// build mixed-kind maps and assert per-entry equality via
        /// `PartialEq` (already derived on `BlendRadius`).
        #[test]
        fn prop_per_edge_profile_clone_preserves_mixed_kinds(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (_, _, edges) = build_n_edge_model(n);
            let mut original: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let s = seed.wrapping_add(i as u64);
                original.insert(
                    e,
                    EdgeFilletProfile::Radius(build_arb_blend_radius(s, (s & 0xff) as u8)),
                );
            }
            let ft = FilletType::PerEdgeProfile(original.clone());
            let cloned = ft.clone();
            match cloned {
                FilletType::PerEdgeProfile(c) => {
                    prop_assert_eq!(c.len(), original.len());
                    for (k, v) in &original {
                        prop_assert_eq!(c.get(k), Some(v));
                    }
                }
                other => prop_assert!(
                    false,
                    "expected PerEdgeProfile, got {other:?}",
                ),
            }
        }

        /// Debug output is permutation-invariant: two maps with the
        /// same entries inserted in any order produce identical
        /// Debug strings. Required for stable timeline replay diffs.
        #[test]
        fn prop_per_edge_profile_debug_is_deterministic_under_permutations(
            entries in proptest::collection::vec(
                (0u32..1024, 0u8..3, any::<u64>()),
                1..=6,
            ),
        ) {
            // Dedupe by edge id so HashMap collisions don't make
            // the two orderings disagree about which value survived.
            let mut dedup: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (e, kind, seed) in &entries {
                dedup.insert(
                    *e as EdgeId,
                    EdgeFilletProfile::Radius(build_arb_blend_radius(*seed, *kind)),
                );
            }
            let mut sorted: Vec<(EdgeId, EdgeFilletProfile)> = dedup
                .iter()
                .map(|(&k, v)| (k, v.clone()))
                .collect();
            sorted.sort_by_key(|(k, _)| *k);
            let mut reversed = sorted.clone();
            reversed.reverse();
            let map_a: HashMap<EdgeId, EdgeFilletProfile> = sorted.into_iter().collect();
            let map_b: HashMap<EdgeId, EdgeFilletProfile> = reversed.into_iter().collect();
            prop_assert_eq!(
                format!("{:?}", FilletType::PerEdgeProfile(map_a)),
                format!("{:?}", FilletType::PerEdgeProfile(map_b)),
            );
        }

        // ----- F5-β.5.7 chord-focused property tests -----

        /// `EdgeFilletProfile::Chord(c).min_radius_bound()` is `c/2`
        /// for every positive finite chord — this is the worst-case
        /// (flat dihedral, θ=π) radius derived from a chord, and the
        /// representative-radius > 0 gate relies on it being a
        /// closed-form lower bound. Verified for any `c > 0`.
        #[test]
        fn prop_edge_fillet_profile_chord_min_bound_is_half_for_any_positive_chord(
            c in 1e-9_f64..1e6_f64,
        ) {
            let bound = EdgeFilletProfile::Chord(c).min_radius_bound();
            prop_assert!(
                (bound - c / 2.0).abs() < 1e-12,
                "Chord({c}).min_radius_bound() = {bound}, expected {expected}",
                expected = c / 2.0,
            );
        }

        /// `EdgeFilletProfile::Chord(c).max_radius_bound()` is `0.0`
        /// for any chord. The radius a chord produces at dihedral θ
        /// is `c / (2 sin(θ/2))`, unbounded as θ → 0, and this type
        /// carries no dihedral — so 0.0 here is a REFUSAL TO GUESS,
        /// pinned as such.
        ///
        /// AUDIT 2026-09-03 — it is no longer an F6-α opt-out. The
        /// curvature gate in `fillet_edges` bypasses this method for
        /// `Chord` entries and reads the radius `resolve_chord_radii`
        /// measured from the real edge instead, so chord requests ARE
        /// pre-screened now. This property guards the method's own
        /// contract, not the gate's behaviour.
        #[test]
        fn prop_edge_fillet_profile_chord_max_bound_is_zero_for_any_chord(
            c in 1e-9_f64..1e6_f64,
        ) {
            let bound = EdgeFilletProfile::Chord(c).max_radius_bound();
            prop_assert_eq!(bound, 0.0);
        }

        /// Wrapping any `BlendRadius` profile in
        /// `EdgeFilletProfile::Radius(...)` preserves both
        /// `min_radius_bound` and `max_radius_bound` — they delegate
        /// to the inner schedule's `min_value` / `max_value`. The
        /// chord arm is the only asymmetric path; everything else
        /// must be pass-through.
        #[test]
        fn prop_edge_fillet_profile_radius_bounds_delegate_to_inner_for_any_kind(
            seed in any::<u64>(),
            kind in 0u8..3u8,
        ) {
            let inner = build_arb_blend_radius(seed, kind);
            let wrapped = EdgeFilletProfile::Radius(inner.clone());
            prop_assert!(
                (wrapped.max_radius_bound() - inner.max_value()).abs() < 1e-12,
                "max_radius_bound mismatch: wrapped={}, inner={}",
                wrapped.max_radius_bound(),
                inner.max_value(),
            );
            prop_assert!(
                (wrapped.min_radius_bound() - inner.min_value()).abs() < 1e-12,
                "min_radius_bound mismatch: wrapped={}, inner={}",
                wrapped.min_radius_bound(),
                inner.min_value(),
            );
        }

        /// Random per-edge map where every entry is `Chord(c_i)` with
        /// `c_i` finite-positive must validate clean. Pins the
        /// chord-only fast path through the validator.
        #[test]
        fn prop_validate_per_edge_profile_accepts_any_valid_chord_only_coverage(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let bits = seed.wrapping_add(i as u64);
                let c = 0.1 + ((bits % 5000) as f64) / 1000.0;
                map.insert(e, EdgeFilletProfile::Chord(c));
            }
            let opts = opts_with_per_edge_profile(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_ok(), "expected Ok, got {result:?}");
        }

        /// Random per-edge map where every entry is *either* a valid
        /// chord *or* a valid radius profile must validate clean.
        /// Pins the mixed chord+radius path — the variant that F5-β.5.7
        /// exists to enable.
        #[test]
        fn prop_validate_per_edge_profile_accepts_any_valid_chord_radius_mix(
            n in arb_selection_size(),
            seed in any::<u64>(),
        ) {
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                let bits = seed.wrapping_add(i as u64);
                // Cycle the kind: chord on every 4th edge, otherwise
                // a deterministic radius profile.
                if i % 4 == 0 {
                    let c = 0.1 + ((bits % 5000) as f64) / 1000.0;
                    map.insert(e, EdgeFilletProfile::Chord(c));
                } else {
                    let r = build_arb_blend_radius(bits, (i % 3) as u8);
                    map.insert(e, EdgeFilletProfile::Radius(r));
                }
            }
            let opts = opts_with_per_edge_profile(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            prop_assert!(result.is_ok(), "expected Ok, got {result:?}");
        }

        /// Injecting a non-positive chord at any single position of an
        /// otherwise-valid mixed map must trip the per-edge chord
        /// positivity check. The failing parameter must mention
        /// `Chord` so callers can localise the bad entry.
        #[test]
        fn prop_validate_per_edge_profile_rejects_non_positive_chord_anywhere(
            n in 1usize..=8,
            bad_index in 0usize..8,
            bad_value in proptest::sample::select(vec![0.0_f64, -1e-6, -0.5, -42.0]),
        ) {
            prop_assume!(n >= 1);
            let bad_index = bad_index % n;
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == bad_index {
                    map.insert(e, EdgeFilletProfile::Chord(bad_value));
                } else {
                    map.insert(e, EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)));
                }
            }
            let opts = opts_with_per_edge_profile(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            match result {
                Err(OperationError::InvalidInput { parameter, .. }) => {
                    prop_assert!(
                        parameter.contains("Chord"),
                        "expected parameter to mention Chord, got {parameter}",
                    );
                }
                other => prop_assert!(
                    false,
                    "expected InvalidInput citing Chord, got {other:?}",
                ),
            }
        }

        /// Injecting a non-finite chord (NaN / +∞ / -∞) at any single
        /// position must trip the finite check. Mirrors the
        /// `..._non_finite_constant_anywhere` test for the chord arm.
        #[test]
        fn prop_validate_per_edge_profile_rejects_non_finite_chord_anywhere(
            n in 1usize..=8,
            bad_index in 0usize..8,
            mode in 0u8..3u8,
        ) {
            let bad_index = bad_index % n;
            let bad_value = match mode {
                0 => f64::NAN,
                1 => f64::INFINITY,
                _ => f64::NEG_INFINITY,
            };
            let (model, solid_id, edges) = build_n_edge_model(n);
            let mut map: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (i, &e) in edges.iter().enumerate() {
                if i == bad_index {
                    map.insert(e, EdgeFilletProfile::Chord(bad_value));
                } else {
                    map.insert(e, EdgeFilletProfile::Radius(BlendRadius::Constant(0.5)));
                }
            }
            let opts = opts_with_per_edge_profile(map);
            let result = validate_fillet_inputs(&model, solid_id, &edges, &opts);
            match result {
                Err(OperationError::InvalidInput { parameter, .. }) => {
                    prop_assert!(
                        parameter.contains("Chord"),
                        "expected parameter to mention Chord, got {parameter}",
                    );
                }
                other => prop_assert!(
                    false,
                    "expected InvalidInput citing Chord, got {other:?}",
                ),
            }
        }

        /// For any per-edge chord entry, `fillet_type_to_blend_radius`
        /// returns `BlendRadius::Constant(c)` — the placeholder used
        /// to feed `blend_graph::build`'s edge classification.
        /// Required so chord edges still appear in the blend graph
        /// (and therefore in the surgery pipeline) on equal footing
        /// with constant-radius edges.
        ///
        /// AUDIT 2026-09-03 — the value is the RADIUS the
        /// `resolve_chord_radii` seam measured for that edge, never
        /// the chord length. The two differ by `2 sin(θ/2)`, which is
        /// 1 only at a 60° dihedral; the old form of this property
        /// asserted `Constant(c)` and so pinned the defect.
        #[test]
        fn prop_fillet_type_to_blend_radius_chord_per_edge_returns_measured_radius(
            c in 1e-9_f64..1e6_f64,
            theta in 0.05_f64..std::f64::consts::PI,
            eid in 0u32..1024,
        ) {
            let mut m = HashMap::new();
            m.insert(eid as EdgeId, EdgeFilletProfile::Chord(c));
            let ft = FilletType::PerEdgeProfile(m);
            let expected = c / (2.0 * (theta / 2.0).sin());
            let mut chord_radii = HashMap::new();
            chord_radii.insert(eid as EdgeId, expected);
            match fillet_type_to_blend_radius(&ft, eid as EdgeId, &chord_radii) {
                BlendRadius::Constant(out) => prop_assert!(
                    (out - expected).abs() <= 1e-9 * expected.abs().max(1.0),
                    "expected Constant({expected}), got Constant({out})",
                ),
                other => prop_assert!(
                    false,
                    "expected Constant({expected}), got {other:?}",
                ),
            }
            // No measurement recorded => a refusal-shaped 0.0, never
            // the chord length dressed up as a radius.
            match fillet_type_to_blend_radius(&ft, eid as EdgeId, &HashMap::new()) {
                BlendRadius::Constant(out) => prop_assert!(
                    out == 0.0,
                    "expected Constant(0.0) with no measurement, got Constant({out})",
                ),
                other => prop_assert!(false, "expected Constant(0.0), got {other:?}"),
            }
        }

        /// Cloning a `PerEdgeProfile` map that mixes chord + radius
        /// entries preserves every value (deep clone semantics). The
        /// pre-F5-β.5.7 prop test only covered radius profiles; this
        /// extends it to the new chord arm.
        #[test]
        fn prop_per_edge_profile_chord_clone_preserves_mixed_kinds(
            entries in proptest::collection::vec(
                (0u32..1024, 0u8..4, any::<u64>()),
                1..=8,
            ),
        ) {
            let mut original: HashMap<EdgeId, EdgeFilletProfile> = HashMap::new();
            for (e, kind, seed) in &entries {
                let profile = if *kind == 3 {
                    // Map kind=3 to chord; the other three kinds go
                    // through the existing arbitrary BlendRadius
                    // builder.
                    let c = 0.1 + ((seed % 5000) as f64) / 1000.0;
                    EdgeFilletProfile::Chord(c)
                } else {
                    EdgeFilletProfile::Radius(build_arb_blend_radius(*seed, *kind))
                };
                original.insert(*e as EdgeId, profile);
            }
            let ft = FilletType::PerEdgeProfile(original.clone());
            let cloned = ft.clone();
            match cloned {
                FilletType::PerEdgeProfile(c) => {
                    prop_assert_eq!(c.len(), original.len());
                    for (k, v) in &original {
                        prop_assert_eq!(c.get(k), Some(v));
                    }
                }
                other => prop_assert!(
                    false,
                    "expected PerEdgeProfile, got {other:?}",
                ),
            }
        }
    }

    // -------------------------------------------------------------------
    // F5-β.5.5 — synthetic non-orthogonal three-cylinder corner fixture
    //
    // The mixed-radii NURBS triangular-patch emission path inside
    // `apply_triangular_nurbs_corner` cannot fire end-to-end through
    // `fillet_edges` today: rectilinear box corners overdetermine the
    // pairwise cap-circle intersection (proof + worked example in the
    // module-doc of `tests/fillet_three_edge_corner_mixed_radii.rs`),
    // and `TopologyBuilder` does not yet construct tetrahedral / skew-
    // prism solids whose three corner edges are non-orthogonal.
    //
    // This fixture hand-builds the *output* of the per-edge fillet
    // pass (three cylindrical fillet faces with V-side cap arcs) on a
    // synthetic three-cylinder corner whose axes are non-coplanar:
    //
    //     u_0 = +Y           q_0 = C_0 = (3, 0, 4)   r_0 = 5
    //     u_1 = +X           q_1 = C_1 = (0, 1, 4)   r_1 = √17
    //     u_2 = (1,1,1)/√3   q_2 = C_2 = (3, 1, 4)   r_2 = √26
    //
    // with corner_apex A = (0, 0, 8) — the unique intersection of the
    // three cap planes y=0, x=0, x+y+z=8. The pairwise cap-circle
    // intersections (V-side, picked against vertex_pos=(3,2,4) and
    // vertex_outward=-Z) are exact rational points:
    //
    //     P_{01} = (0, 0, 0)    [cap0 ∩ cap1]
    //     P_{12} = (0, 5, 3)    [cap1 ∩ cap2]
    //     P_{20} = (7, 0, 1)    [cap2 ∩ cap0]
    //
    // All six radial-distance and axial-projection checks satisfy
    // |Δ| = 0 exactly, so the fixture never lands on
    // `trim_cap_arc_in_place`'s tolerance gate.
    //
    // The far-side cap arcs + seam Lines exist only so each fillet
    // face's outer loop is closeable; they sit at C_i + 100·u_i so
    // `find_cap_arc_edge_by_cylinder_axis` (which prefers the cap
    // nearest `corner_apex`) reliably picks the V-side.
    // -------------------------------------------------------------------

    /// Returns `(model, solid_id, vertex_id, vertex_pos, [fillet_face;3],
    /// [(q_i,u_i,r_i);3], corner_apex, vertex_outward)` ready to feed
    /// into [`apply_triangular_nurbs_corner`].
    #[allow(clippy::too_many_lines)]
    fn build_synthetic_three_cylinder_corner() -> (
        BRepModel,
        SolidId,
        VertexId,
        Point3,
        [FaceId; 3],
        [(Point3, Vector3, f64); 3],
        Point3,
        Vector3,
    ) {
        use crate::primitives::face::FaceOrientation;
        use crate::primitives::shell::{Shell, ShellType};
        use crate::primitives::solid::Solid;
        use crate::primitives::surface::Cylinder;

        let mut model = BRepModel::new();

        // Three cylinder axes (q_i = C_i picks t=0 on the axis line so
        // the function's recomputed C_i = q + ((A-q)·u)·u lands on q
        // exactly — verified by (A-C_i)·u_i = 0 for all three).
        let u_0 = Vector3::new(0.0, 1.0, 0.0);
        let u_1 = Vector3::new(1.0, 0.0, 0.0);
        let inv_sqrt3 = 1.0 / 3.0_f64.sqrt();
        let u_2 = Vector3::new(inv_sqrt3, inv_sqrt3, inv_sqrt3);
        let c_0 = Point3::new(3.0, 0.0, 4.0);
        let c_1 = Point3::new(0.0, 1.0, 4.0);
        let c_2 = Point3::new(3.0, 1.0, 4.0);
        let r_0 = 5.0;
        let r_1 = 17.0_f64.sqrt();
        let r_2 = 26.0_f64.sqrt();

        let cylinder_axes: [(Point3, Vector3, f64); 3] =
            [(c_0, u_0, r_0), (c_1, u_1, r_1), (c_2, u_2, r_2)];
        let corner_apex = Point3::new(0.0, 0.0, 8.0);
        let vertex_pos = Point3::new(3.0, 2.0, 4.0);
        let vertex_outward = Vector3::new(0.0, 0.0, -1.0);
        let corner_vertex = model.vertices.add(vertex_pos.x, vertex_pos.y, vertex_pos.z);

        // Register the three cylindrical surfaces.
        let mut fillet_face_ids = [0u32; 3];
        let far_offset = 100.0;

        for i in 0..3 {
            let (q, u, r) = cylinder_axes[i];
            let cyl = Cylinder::new(q, u, r).expect("synthetic cylinder");
            let surface_id = model.surfaces.add(Box::new(cyl));

            // V-side cap arc: full 90° sweep at center C_i (the cap is
            // the circle in the plane through C_i perpendicular to u_i,
            // radius r_i). Pre-trim sweep is irrelevant — the trim
            // pass overwrites both start and sweep — but the arc must
            // exist with the right (center, normal, radius).
            let arc_v = Arc::new(q, u, r, 0.0, std::f64::consts::FRAC_PI_2)
                .expect("synthetic V-side cap arc");
            // Pre-trim arc endpoints (will be discarded by trim, but
            // the seam Lines need to anchor at the right positions
            // so the outer loop closes geometrically).
            let p_v_start = arc_v.evaluate(0.0).expect("V-arc start").position;
            let p_v_end = arc_v.evaluate(1.0).expect("V-arc end").position;
            let curve_v = model.curves.add(Box::new(arc_v));

            // Far-side cap arc: at q + far_offset·u, same normal +
            // radius. Sits beyond the V-side cap so the
            // nearest-to-corner_apex tie-breaker in
            // `find_cap_arc_edge_by_cylinder_axis` always picks the
            // V-side cap.
            let far_center = Point3::new(
                q.x + far_offset * u.x,
                q.y + far_offset * u.y,
                q.z + far_offset * u.z,
            );
            let arc_far = Arc::new(far_center, u, r, 0.0, std::f64::consts::FRAC_PI_2)
                .expect("synthetic far-side cap arc");
            let p_f_start = arc_far.evaluate(0.0).expect("far-arc start").position;
            let p_f_end = arc_far.evaluate(1.0).expect("far-arc end").position;
            let curve_far = model.curves.add(Box::new(arc_far));

            // V-side vertices.
            let v_start = model.vertices.add(p_v_start.x, p_v_start.y, p_v_start.z);
            let v_end = model.vertices.add(p_v_end.x, p_v_end.y, p_v_end.z);
            // Far-side vertices.
            let f_start = model.vertices.add(p_f_start.x, p_f_start.y, p_f_start.z);
            let f_end = model.vertices.add(p_f_end.x, p_f_end.y, p_f_end.z);

            // V-side cap arc edge.
            let v_edge = model.edges.add(Edge::new_auto_range(
                0,
                v_start,
                v_end,
                curve_v,
                EdgeOrientation::Forward,
            ));
            // Far-side cap arc edge.
            let f_edge = model.edges.add(Edge::new_auto_range(
                0,
                f_start,
                f_end,
                curve_far,
                EdgeOrientation::Forward,
            ));

            // Two straight seam Lines connecting V-side to far-side.
            // seam_a: v_end → f_end (one cylinder generator).
            let seam_a_line = Line::new(p_v_end, p_f_end);
            let seam_a_curve = model.curves.add(Box::new(seam_a_line));
            let seam_a = model.edges.add(Edge::new_auto_range(
                0,
                v_end,
                f_end,
                seam_a_curve,
                EdgeOrientation::Forward,
            ));
            // seam_b: f_start → v_start (closes the loop).
            let seam_b_line = Line::new(p_f_start, p_v_start);
            let seam_b_curve = model.curves.add(Box::new(seam_b_line));
            let seam_b = model.edges.add(Edge::new_auto_range(
                0,
                f_start,
                v_start,
                seam_b_curve,
                EdgeOrientation::Forward,
            ));

            // Outer loop: V-cap (fwd) → seam_a (fwd) → far-cap (rev)
            // → seam_b (fwd). The far-cap is traversed backwards
            // because v_end→f_end→f_start→v_start is the cycle.
            let mut outer = Loop::new(0, LoopType::Outer);
            outer.add_edge(v_edge, true);
            outer.add_edge(seam_a, true);
            outer.add_edge(f_edge, false);
            outer.add_edge(seam_b, true);
            let loop_id = model.loops.add(outer);

            let face = Face::new(0, surface_id, loop_id, FaceOrientation::Forward);
            fillet_face_ids[i] = model.faces.add(face);
        }

        // Outer shell + solid wrapping the three fillet faces. The
        // shell is `Open` because the fixture is not a closed
        // manifold; `apply_triangular_nurbs_corner` does not require
        // closure, only that `solid.outer_shell` exists.
        let mut shell = Shell::new(0, ShellType::Open);
        for &face_id in &fillet_face_ids {
            shell.add_face(face_id);
        }
        let shell_id = model.shells.add(shell);
        let solid = Solid::new(0, shell_id);
        let solid_id = model.solids.add(solid);

        (
            model,
            solid_id,
            corner_vertex,
            vertex_pos,
            fillet_face_ids,
            cylinder_axes,
            corner_apex,
            vertex_outward,
        )
    }

    /// Precondition: the three cap circles pairwise intersect at the
    /// derived exact-rational points `(0,0,0)`, `(0,5,3)`, `(7,0,1)`.
    /// If this fails the fixture geometry is wrong; everything
    /// downstream depending on it is moot.
    #[test]
    fn synthetic_three_cylinder_corner_fixture_satisfies_pairwise_caps() {
        let (_, _, _, vertex_pos, _, cylinder_axes, corner_apex, vertex_outward) =
            build_synthetic_three_cylinder_corner();

        // Compute cap centres exactly as apply_triangular_nurbs_corner
        // does at Step 2.
        let mut cap_centres = [Point3::new(0.0, 0.0, 0.0); 3];
        for i in 0..3 {
            let (q, u, _) = cylinder_axes[i];
            let v = corner_apex - q;
            let t = v.x * u.x + v.y * u.y + v.z * u.z;
            cap_centres[i] = Point3::new(q.x + t * u.x, q.y + t * u.y, q.z + t * u.z);
        }
        let (_, u_0, r_0) = cylinder_axes[0];
        let (_, u_1, r_1) = cylinder_axes[1];
        let (_, u_2, r_2) = cylinder_axes[2];

        let p_01 = intersect_two_caps(
            cap_centres[0],
            u_0,
            r_0,
            cap_centres[1],
            u_1,
            r_1,
            vertex_pos,
            vertex_outward,
        )
        .expect("cap 0 ∩ cap 1 must intersect");
        let p_12 = intersect_two_caps(
            cap_centres[1],
            u_1,
            r_1,
            cap_centres[2],
            u_2,
            r_2,
            vertex_pos,
            vertex_outward,
        )
        .expect("cap 1 ∩ cap 2 must intersect");
        let p_20 = intersect_two_caps(
            cap_centres[2],
            u_2,
            r_2,
            cap_centres[0],
            u_0,
            r_0,
            vertex_pos,
            vertex_outward,
        )
        .expect("cap 2 ∩ cap 0 must intersect");

        let approx_eq = |a: Point3, b: Point3| -> bool {
            (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9 && (a.z - b.z).abs() < 1e-9
        };
        assert!(
            approx_eq(p_01, Point3::new(0.0, 0.0, 0.0)),
            "p_01 = {:?}, expected (0,0,0)",
            p_01
        );
        assert!(
            approx_eq(p_12, Point3::new(0.0, 5.0, 3.0)),
            "p_12 = {:?}, expected (0,5,3)",
            p_12
        );
        assert!(
            approx_eq(p_20, Point3::new(7.0, 0.0, 1.0)),
            "p_20 = {:?}, expected (7,0,1)",
            p_20
        );

        // The three intersection points must form a non-degenerate
        // triangle (no two coincide).
        assert!(!approx_eq(p_01, p_12));
        assert!(!approx_eq(p_12, p_20));
        assert!(!approx_eq(p_20, p_01));
    }

    /// Precondition: each of the three fillet faces has exactly one
    /// V-side cap arc resolvable by
    /// `find_cap_arc_edge_by_cylinder_axis`. If the lookup ever
    /// returns the far-side arc instead, the trim pass writes to the
    /// wrong edge and the test below silently corrupts the topology.
    #[test]
    fn synthetic_three_cylinder_corner_fixture_cap_arcs_resolvable() {
        let (model, _, _, _, fillet_face_ids, cylinder_axes, corner_apex, _) =
            build_synthetic_three_cylinder_corner();

        for i in 0..3 {
            let (q, u, _r) = cylinder_axes[i];
            let edge_id =
                find_cap_arc_edge_by_cylinder_axis(&model, fillet_face_ids[i], q, u, corner_apex)
                    .unwrap_or_else(|| panic!("cap arc lookup failed on synthetic face {}", i));
            // The picked arc's centre must be the V-side cap centre
            // (= q, since we placed q at C_i), not the far-side one
            // (q + 100·u).
            let edge = model.edges.get(edge_id).expect("edge");
            let curve = model.curves.get(edge.curve_id).expect("curve");
            let arc = curve
                .as_any()
                .downcast_ref::<Arc>()
                .expect("cap arc must be an Arc curve");
            let dx = arc.center.x - q.x;
            let dy = arc.center.y - q.y;
            let dz = arc.center.z - q.z;
            assert!(
                dx * dx + dy * dy + dz * dz < 1e-18,
                "cap arc lookup picked the far-side arc on face {} \
                 (centre = {:?}, expected V-side at {:?})",
                i,
                arc.center,
                q
            );
        }
    }

    /// F5-β.5.5 — the headline test. Feeds the synthetic non-
    /// orthogonal three-cylinder corner directly into
    /// `apply_triangular_nurbs_corner` and pins the four invariants
    /// of a successful NURBS-emission path:
    ///
    /// 1. Exactly one new face is added to the model.
    /// 2. The new face is backed by a `GeneralNurbsSurface`.
    /// 3. The new face's outer loop has exactly three edges (the
    ///    three trimmed cap arcs).
    /// 4. The new face is registered on the solid's outer shell.
    ///
    /// Together (1-4) prove the kernel can close a mixed-radii
    /// triangular corner hole with a rational bi-quadratic NURBS
    /// patch. End-to-end coverage through `fillet_edges` is deferred
    /// to whenever `TopologyBuilder` grows a non-rectilinear solid
    /// constructor (tetrahedron / skew wedge) — see the
    /// `#[ignore]` reason on
    /// `mixed_radii_synthetic_corner_emits_general_nurbs_face` in
    /// `tests/fillet_three_edge_corner_mixed_radii.rs`.
    #[test]
    fn apply_triangular_nurbs_corner_emits_general_nurbs_face_on_synthetic_corner() {
        use crate::primitives::surface::GeneralNurbsSurface;

        let (
            mut model,
            solid_id,
            vertex_id,
            vertex_pos,
            fillet_face_ids,
            cylinder_axes,
            corner_apex,
            vertex_outward,
        ) = build_synthetic_three_cylinder_corner();

        let pre_face_count = model.faces.len();

        let new_face_id = apply_triangular_nurbs_corner(
            &mut model,
            solid_id,
            vertex_id,
            vertex_pos,
            &fillet_face_ids,
            &cylinder_axes,
            corner_apex,
            vertex_outward,
        )
        .expect("synthetic three-cylinder corner must emit a NURBS face");

        // (1) ΔF = +1.
        assert_eq!(
            model.faces.len(),
            pre_face_count + 1,
            "expected exactly one new face after NURBS-corner emission"
        );

        // (2) New face's surface is GeneralNurbsSurface.
        let new_face = model.faces.get(new_face_id).expect("new face exists");
        let surf = model
            .surfaces
            .get(new_face.surface_id)
            .expect("new face surface exists");
        assert!(
            surf.as_any()
                .downcast_ref::<GeneralNurbsSurface>()
                .is_some(),
            "corner face must be backed by GeneralNurbsSurface"
        );

        // (3) Outer loop has exactly three edges (one per trimmed
        // cap arc).
        let outer_loop = model
            .loops
            .get(new_face.outer_loop)
            .expect("new face outer loop exists");
        assert_eq!(
            outer_loop.edges.len(),
            3,
            "corner-patch outer loop must hold three cap-arc edges"
        );

        // (4) The new face is registered on the solid's outer shell.
        let solid = model.solids.get(solid_id).expect("solid exists");
        let shell = model
            .shells
            .get(solid.outer_shell)
            .expect("outer shell exists");
        assert!(
            shell.faces.contains(&new_face_id),
            "new corner face must be registered on solid's outer shell"
        );
    }

    // ===================================================================
    // AUDIT 2026-09-03 — chord and function fillets fed as radii
    // ===================================================================
    //
    // Three defects, one theme: a dimension that is NOT a radius was
    // handed to every gate and to the blend graph as if it were one.
    //
    //   * `FilletType::Chord(c)` reached `blend_graph::build`,
    //     `compute_setbacks` and the F6-α curvature gate as
    //     `BlendRadius::Constant(c)`. The true rolling-ball radius is
    //     `c / (2 sin(θ/2))` — for a 90° box edge that is `c/√2`
    //     (41 % smaller), for a shallow 10° dihedral it is `5.7·c`.
    //     The graph therefore retracted every corner setback by the
    //     wrong distance, and the curvature gate was disabled outright
    //     (`max_radius = 0.0`).
    //   * `FilletType::Function(f)` was never sampled before the
    //     gates: `vec![1.0]` went to the radius check,
    //     `Constant(1.0)` to the graph, `0.0` to the curvature gate.
    //   * `Clone` of a `Function` substituted `Constant(5.0)` — a
    //     silently different fillet.
    //
    // -------------------------------------------------------------------

    /// A cube of side `size`, centred on the origin.
    fn build_cube(model: &mut BRepModel, size: f64) -> SolidId {
        let mut builder = TopologyBuilder::new(model);
        match builder.create_box_3d(size, size, size).expect("cube") {
            GeometryId::Solid(id) => id,
            other => panic!("expected solid, got {other:?}"),
        }
    }

    /// The vertex at `(x, y, z)`; panics when absent.
    fn vertex_at_position(model: &BRepModel, x: f64, y: f64, z: f64) -> VertexId {
        for (id, vertex) in model.vertices.iter() {
            let p = vertex.position;
            if (p[0] - x).abs() < 1.0e-9 && (p[1] - y).abs() < 1.0e-9 && (p[2] - z).abs() < 1.0e-9 {
                return id;
            }
        }
        panic!("no vertex at ({x}, {y}, {z})");
    }

    /// Every edge incident to `vertex` (start or end).
    fn edges_incident_to(model: &BRepModel, vertex: VertexId) -> Vec<EdgeId> {
        model
            .edges
            .iter()
            .filter(|(_, e)| e.start_vertex == vertex || e.end_vertex == vertex)
            .map(|(id, _)| id)
            .collect()
    }

    fn corner_fillet_options(fillet_type: FilletType, radius: f64) -> FilletOptions {
        FilletOptions {
            fillet_type,
            radius,
            propagation: PropagationMode::None,
            ..Default::default()
        }
    }

    /// Extrude the closed CCW polygon `ring` (at z = 0) along +Z.
    fn extrude_polygon(model: &mut BRepModel, ring: &[(f64, f64)], height: f64) -> SolidId {
        use crate::operations::extrude::{extrude_profile, ExtrudeOptions};
        let verts: Vec<VertexId> = ring
            .iter()
            .map(|&(x, y)| model.vertices.add(x, y, 0.0))
            .collect();
        let mut edges = Vec::with_capacity(verts.len());
        for i in 0..verts.len() {
            let a = verts[i];
            let b = verts[(i + 1) % verts.len()];
            let pa = model.vertices.get(a).expect("vertex a").position;
            let pb = model.vertices.get(b).expect("vertex b").position;
            let line = Line::new(
                Point3::new(pa[0], pa[1], pa[2]),
                Point3::new(pb[0], pb[1], pb[2]),
            );
            let curve_id = model.curves.add(Box::new(line));
            edges.push(model.edges.add(Edge::new_auto_range(
                0,
                a,
                b,
                curve_id,
                EdgeOrientation::Forward,
            )));
        }
        let opts = ExtrudeOptions {
            direction: Vector3::Z,
            distance: height,
            cap_ends: true,
            ..Default::default()
        };
        extrude_profile(model, edges, opts).expect("polygon extrusion succeeds")
    }

    /// The edge whose endpoints are `a` and `b` (either order).
    fn edge_between(model: &BRepModel, a: Point3, b: Point3) -> EdgeId {
        let at = |v: VertexId, p: Point3| {
            model
                .vertices
                .get(v)
                .map(|vx| {
                    (vx.position[0] - p.x).abs() < 1.0e-6
                        && (vx.position[1] - p.y).abs() < 1.0e-6
                        && (vx.position[2] - p.z).abs() < 1.0e-6
                })
                .unwrap_or(false)
        };
        for (id, e) in model.edges.iter() {
            if (at(e.start_vertex, a) && at(e.end_vertex, b))
                || (at(e.start_vertex, b) && at(e.end_vertex, a))
            {
                return id;
            }
        }
        panic!("no edge between {a:?} and {b:?}");
    }

    /// **The chord is not a radius, and the corner setback is where
    /// that shows.**
    ///
    /// A prism whose vertical edge turns its face normals through
    /// only 10°: a chord of 2 mm laid across that edge is the chord
    /// of a circle of radius `2 / (2 sin 5°) = 11.47 mm` — 5.7× the
    /// chord. `compute_setbacks` stamps `r · cos(θ_min/2)` at every
    /// corner, where `θ_min` is the tightest angle between outgoing
    /// blend tangents (90° here — the vertical edge meeting a
    /// top-cap edge), so the setback must be
    /// `11.47 · cos 45° = 8.113 mm`.
    ///
    /// Before the fix the graph was handed the chord LENGTH, so the
    /// stamped setback was `2 · cos 45° = 1.414 mm` — the spine was
    /// retracted less than a fifth of the distance its own rolling
    /// ball occupies. The 5.7× separation between the two numbers is
    /// why a shallow dihedral is the fixture: on a 90° box edge the
    /// same defect is only a 41 % error.
    #[test]
    fn chord_fillet_setback_uses_true_radius() {
        use std::f64::consts::PI;

        const CHORD: f64 = 2.0;
        const HEIGHT: f64 = 30.0;
        let ten_deg = 10.0_f64.to_radians();

        // Convex CCW pentagon whose vertex at (40, 0) turns the
        // outline by exactly 10°; every other turn is 80° or 90°.
        let apex = (40.0_f64, 0.0_f64);
        let next = (apex.0 + 40.0 * ten_deg.cos(), apex.1 + 40.0 * ten_deg.sin());
        let ring = [(0.0, 0.0), apex, next, (next.0, 60.0), (0.0, 60.0)];

        let mut model = BRepModel::new();
        let solid = extrude_polygon(&mut model, &ring, HEIGHT);

        let apex_bottom = Point3::new(apex.0, apex.1, 0.0);
        let apex_top = Point3::new(apex.0, apex.1, HEIGHT);
        let next_top = Point3::new(next.0, next.1, HEIGHT);
        let vertical = edge_between(&model, apex_bottom, apex_top);
        let top = edge_between(&model, apex_top, next_top);

        // (1) The fixture really is a 10° dihedral — measured, not
        //     assumed, so the expected radius below is anchored to
        //     the geometry that was built.
        let (f1, f2) = get_adjacent_faces(&model, solid, vertical).expect("vertical edge faces");
        let dihedral = compute_face_angle(&model, vertical, f1, f2).expect("dihedral");
        assert!(
            (dihedral.abs() - ten_deg).abs() < 1.0e-6,
            "fixture must present a 10 degree dihedral; measured {} degrees",
            dihedral.to_degrees()
        );

        // (2) The seam converts the chord with that dihedral.
        let tol = Tolerance::default();
        let fillet_type = FilletType::Chord(CHORD);
        let mut chord_radii: HashMap<EdgeId, f64> = HashMap::new();
        let dropped = resolve_chord_radii(
            &model,
            solid,
            &[vertical, top],
            &fillet_type,
            tol,
            false,
            &mut chord_radii,
        )
        .expect("a measurable dihedral converts");
        assert!(dropped.is_empty(), "nothing to drop: {dropped:?}");

        let expected_vertical_radius = CHORD / (2.0 * (dihedral / 2.0).sin());
        assert!(
            (expected_vertical_radius.abs() - 11.473_713_4).abs() < 1.0e-6,
            "c/(2 sin(theta/2)) for c=2, theta=10 degrees is 11.4737; got {expected_vertical_radius}"
        );
        let measured = chord_radii
            .get(&vertical)
            .copied()
            .expect("the vertical edge is measured");
        assert!(
            (measured - expected_vertical_radius).abs() < 1.0e-9,
            "seam radius {measured} != c/(2 sin(theta/2)) {expected_vertical_radius}"
        );
        assert!(
            (measured.abs() - CHORD).abs() > 1.0,
            "the seam must not hand the chord length ({CHORD}) on as a radius; got {measured}"
        );

        // (3) The graph is built from radii, and `compute_setbacks`
        //     stamps `r * cos(theta_min/2)` with the TRUE radius.
        let selection: Vec<(EdgeId, BlendRadius)> = [vertical, top]
            .iter()
            .map(|&eid| {
                (
                    eid,
                    fillet_type_to_blend_radius(&fillet_type, eid, &chord_radii),
                )
            })
            .collect();
        let mut graph = blend_graph::build(&mut model, &selection).expect("blend graph builds");
        blend_graph::compute_setbacks(&model, &mut graph).expect("setbacks compute");

        // theta_min at the shared top vertex is 90 degrees: the
        // vertical edge's outgoing tangent points down the prism, the
        // top-cap edge's runs horizontally along the rim.
        let expected_setback = expected_vertical_radius * (PI / 4.0).cos();
        let be = graph.edges.get(&vertical).expect("vertical edge in graph");
        let stamped = be
            .start_setback
            .or(be.end_setback)
            .expect("the 90 degree corner stamps a setback on the vertical edge");
        assert!(
            (stamped - expected_setback).abs() < 1.0e-6,
            "setback must be r*cos(theta_min/2) = {expected_setback} for the TRUE radius \
             {expected_vertical_radius}; got {stamped}. A value near {} means the raw chord \
             length reached the graph again.",
            CHORD * (PI / 4.0).cos()
        );
    }

    /// A chord `c` on a 90° box edge is the chord of a circle of
    /// radius `c / (2 sin 45°) = c/√2`, so `Chord(c)` and
    /// `Constant(c/√2)` must produce the SAME solid — same face
    /// count, same volume. The discriminator is the three-edge
    /// convex corner (F5-α apex sphere): the corner sphere's radius
    /// and each spine's setback are read from the BlendGraph, which
    /// is exactly where the raw chord used to be planted. On a
    /// single isolated edge the graph radius never bites, so this
    /// test deliberately selects all three edges of one corner.
    #[test]
    fn chord_fillet_on_box_edge_matches_equivalent_radius_fillet() {
        const SIZE: f64 = 10.0;
        const HALF: f64 = SIZE / 2.0;
        const CHORD: f64 = 1.0;
        let equivalent_radius = CHORD / 2.0_f64.sqrt();

        let mut chord_model = BRepModel::new();
        let chord_solid = build_cube(&mut chord_model, SIZE);
        let chord_edges = edges_incident_to(
            &chord_model,
            vertex_at_position(&chord_model, HALF, HALF, HALF),
        );
        assert_eq!(chord_edges.len(), 3, "a box corner has three edges");
        let chord_faces = fillet_edges(
            &mut chord_model,
            chord_solid,
            chord_edges,
            corner_fillet_options(FilletType::Chord(CHORD), CHORD),
        )
        .expect("chord fillet on a three-edge box corner succeeds");

        let mut radius_model = BRepModel::new();
        let radius_solid = build_cube(&mut radius_model, SIZE);
        let radius_edges = edges_incident_to(
            &radius_model,
            vertex_at_position(&radius_model, HALF, HALF, HALF),
        );
        let radius_faces = fillet_edges(
            &mut radius_model,
            radius_solid,
            radius_edges,
            corner_fillet_options(FilletType::Constant(equivalent_radius), equivalent_radius),
        )
        .expect("equivalent-radius fillet on a three-edge box corner succeeds");

        assert_eq!(
            chord_faces.len(),
            radius_faces.len(),
            "Chord({CHORD}) must produce the same faces as Constant({equivalent_radius})"
        );

        let chord_volume = chord_model
            .calculate_solid_volume(chord_solid)
            .expect("chord solid volume");
        let radius_volume = radius_model
            .calculate_solid_volume(radius_solid)
            .expect("radius solid volume");
        assert!(
            (chord_volume - radius_volume).abs() <= 1.0e-9 * radius_volume.abs().max(1.0),
            "Chord({CHORD}) on a 90° edge must equal Constant({equivalent_radius}); \
             got chord volume {chord_volume} vs radius volume {radius_volume} \
             (difference {})",
            chord_volume - radius_volume
        );
    }

    /// The AGENT-REACHABLE chord shape, end to end.
    ///
    /// A per-edge chord from the wire
    /// (`BlendRadiusDto::Chord` inside `per_edge_overrides`) never
    /// becomes `FilletType::Chord` — `api-server`'s
    /// `blend_radius_dto_to_edge_profile` and timeline-engine's
    /// `build_fillet_type_from_overrides` both produce
    /// `PerEdgeProfile({edge: EdgeFilletProfile::Chord(c)})`. That is
    /// a DIFFERENT set of arms through the seam, the curvature gate,
    /// the feasibility loop, the representative-radius fold, the graph
    /// mapping and the surgery dispatch, and none of them is exercised
    /// by the top-level `Chord` test above. If the seam failed to
    /// populate the map for this shape, surgery would refuse with
    /// `InternalError` and every agent per-edge chord request would
    /// 500.
    ///
    /// All three configurations describe the same geometry on a 90°
    /// corner (`c` and `c/√2` are the chord and radius of one circle),
    /// so all three must produce the same solid.
    #[test]
    fn per_edge_profile_chord_dispatches_end_to_end_like_the_equivalent_radius() {
        const SIZE: f64 = 10.0;
        const HALF: f64 = SIZE / 2.0;
        const CHORD: f64 = 1.0;
        let equivalent_radius = CHORD / 2.0_f64.sqrt();

        // Build the corner, fillet it under `make_type`, and report
        // (produced face count, resulting solid volume).
        let run = |make_type: &dyn Fn(&[EdgeId]) -> FilletType| -> (usize, f64) {
            let mut model = BRepModel::new();
            let solid = build_cube(&mut model, SIZE);
            let edges = edges_incident_to(&model, vertex_at_position(&model, HALF, HALF, HALF));
            assert_eq!(edges.len(), 3, "a box corner has three edges");
            let faces = fillet_edges(
                &mut model,
                solid,
                edges.clone(),
                corner_fillet_options(make_type(&edges), equivalent_radius),
            )
            .expect("three-edge corner fillet succeeds");
            let volume = model
                .calculate_solid_volume(solid)
                .expect("filleted solid volume");
            (faces.len(), volume)
        };

        let reference = run(&|_| FilletType::Constant(equivalent_radius));
        let all_chord = run(&|edges| {
            FilletType::PerEdgeProfile(
                edges
                    .iter()
                    .map(|&e| (e, EdgeFilletProfile::Chord(CHORD)))
                    .collect(),
            )
        });
        // A chord profile and a radius profile that describe the same
        // circle, mixed in one selection — the case
        // `PerEdgeProfile` exists for.
        let mixed = run(&|edges| {
            FilletType::PerEdgeProfile(
                edges
                    .iter()
                    .enumerate()
                    .map(|(i, &e)| {
                        let p = if i == 0 {
                            EdgeFilletProfile::Radius(BlendRadius::Constant(equivalent_radius))
                        } else {
                            EdgeFilletProfile::Chord(CHORD)
                        };
                        (e, p)
                    })
                    .collect(),
            )
        });

        for (label, got) in [("all-chord", all_chord), ("chord+radius mix", mixed)] {
            assert_eq!(
                got.0, reference.0,
                "{label} PerEdgeProfile must produce the same faces as \
                 Constant({equivalent_radius})"
            );
            assert!(
                (got.1 - reference.1).abs() <= 1.0e-9 * reference.1.abs().max(1.0),
                "{label} PerEdgeProfile with Chord({CHORD}) on 90° edges must equal \
                 Constant({equivalent_radius}); got volume {} vs {} (difference {})",
                got.1,
                reference.1,
                got.1 - reference.1
            );
        }
    }

    /// **A concave chord edge is a NAMED REFUSAL, not a negative
    /// radius.**
    ///
    /// `compute_face_angle` returns a SIGNED normal-turn angle:
    /// positive on a convex edge, negative on a concave one. The
    /// chord formula `c / (2 sin(theta/2))` therefore yields a
    /// NEGATIVE number on a concave edge - and a negative number is
    /// not a small radius, it is not a radius at all. Which sign
    /// convention a concave chord ought to use has never been
    /// decided in this kernel, so the honest answer is to say so.
    ///
    /// Before this fix the negative value flowed on: it reached
    /// the radius check and came back as
    /// `InvalidRadius(-0.707)`, a message that invites the caller to
    /// shrink a radius they never asked for; it re-disabled the
    /// F6-alpha gate through `fold(0.0, f64::max)`; it no-op'd the
    /// rim pre-filters, which skip on `r > 0.0`; and - worst - it
    /// made the two request SHAPES disagree. A top-level `Chord`
    /// selection quietly DROPPED the concave edge in the feasibility
    /// loop under a "radius overran the available corner room" debug
    /// line and rounded the rest, while the same geometry sent as
    /// `PerEdgeProfile` hard-refused, because its representative
    /// min-fold reads every map entry including the dropped one.
    /// Both shapes must answer the same way; now both refuse, and
    /// the refusal names the edge and the measured angle.
    #[test]
    fn chord_fillet_on_concave_edge_refuses_by_name() {
        const LEG: f64 = 40.0;
        const WALL: f64 = 15.0;
        const HEIGHT: f64 = 30.0;
        const CHORD: f64 = 1.0;

        // L-bracket: CCW outline with exactly one reflex corner, at
        // (WALL, WALL). Its vertical edge is concave.
        let ring = [
            (0.0, 0.0),
            (LEG, 0.0),
            (LEG, WALL),
            (WALL, WALL),
            (WALL, LEG),
            (0.0, LEG),
        ];
        let inside_bottom = Point3::new(WALL, WALL, 0.0);
        let inside_top = Point3::new(WALL, WALL, HEIGHT);
        // A convex vertical edge on the same solid, for the
        // partial-success check below.
        let convex_bottom = Point3::new(LEG, 0.0, 0.0);
        let convex_top = Point3::new(LEG, 0.0, HEIGHT);

        // (1) The fixture really is concave - the sign convention this
        //     refusal depends on is measured, not assumed.
        {
            let mut model = BRepModel::new();
            let solid = extrude_polygon(&mut model, &ring, HEIGHT);
            let concave = edge_between(&model, inside_bottom, inside_top);
            let (f1, f2) = get_adjacent_faces(&model, solid, concave).expect("faces");
            let theta = compute_face_angle(&model, concave, f1, f2).expect("dihedral");
            assert!(
                theta < 0.0,
                "fixture must present a concave (negative signed) dihedral; measured {} degrees",
                theta.to_degrees()
            );
            let convex = edge_between(&model, convex_bottom, convex_top);
            let (g1, g2) = get_adjacent_faces(&model, solid, convex).expect("faces");
            let phi = compute_face_angle(&model, convex, g1, g2).expect("dihedral");
            assert!(
                phi > 0.0,
                "the control edge must be convex; measured {} degrees",
                phi.to_degrees()
            );
        }

        // (2) Both request shapes refuse, by name, for the concave
        //     edge alone.
        let shapes: [(&str, &dyn Fn(EdgeId) -> FilletType); 2] = [
            ("top-level Chord", &|_e: EdgeId| FilletType::Chord(CHORD)),
            ("PerEdgeProfile Chord", &|e: EdgeId| {
                let mut m = HashMap::new();
                m.insert(e, EdgeFilletProfile::Chord(CHORD));
                FilletType::PerEdgeProfile(m)
            }),
        ];
        for (label, make_type) in shapes {
            let mut model = BRepModel::new();
            let solid = extrude_polygon(&mut model, &ring, HEIGHT);
            let concave = edge_between(&model, inside_bottom, inside_top);
            let (f1, f2) = get_adjacent_faces(&model, solid, concave).expect("faces");
            let theta = compute_face_angle(&model, concave, f1, f2).expect("dihedral");
            let result = fillet_edges(
                &mut model,
                solid,
                vec![concave],
                corner_fillet_options(make_type(concave), CHORD),
            );
            match result {
                Err(OperationError::InvalidGeometry(msg)) => {
                    assert!(
                        msg.contains("concave"),
                        "{label}: the refusal must say the edge is concave; got {msg}"
                    );
                    assert!(
                        msg.contains("undecided"),
                        "{label}: the refusal must say the sign convention is undecided \
                         rather than invent one; got {msg}"
                    );
                    assert!(
                        msg.contains(&format!("{concave}")),
                        "{label}: the refusal must name the offending edge {concave}; got {msg}"
                    );
                    // The MEASURED angle, formatted exactly as the
                    // refusal formats it. Without this the message
                    // could name a placeholder angle and still pass.
                    let degrees = format!("{:.6}", theta.to_degrees());
                    assert!(
                        msg.contains(&degrees),
                        "{label}: the refusal must report the measured dihedral {degrees} deg; \
                         got {msg}"
                    );
                    // A `\`-continued literal that rustfmt reflows onto
                    // one physical line keeps the continuation indent
                    // INSIDE the string. The source then reads correct
                    // and the runtime message reads broken - which is
                    // exactly what happened here once. `concat!` is the
                    // fix; this is the guard that it stays fixed.
                    assert!(
                        !msg.contains("  "),
                        "{label}: the refusal must not carry fused continuation whitespace; \
                         got {msg:?}"
                    );
                }
                other => panic!("{label}: expected a named InvalidGeometry refusal, got {other:?}"),
            }
        }

        // (3) A mixed selection must NOT partially succeed. This is
        //     the divergence: the top-level shape used to round the
        //     convex edge and drop the concave one behind a debug
        //     line.
        for (label, make_type) in shapes {
            let mut model = BRepModel::new();
            let solid = extrude_polygon(&mut model, &ring, HEIGHT);
            let concave = edge_between(&model, inside_bottom, inside_top);
            let convex = edge_between(&model, convex_bottom, convex_top);
            let ft = match make_type(concave) {
                FilletType::PerEdgeProfile(mut m) => {
                    m.insert(convex, EdgeFilletProfile::Chord(CHORD));
                    FilletType::PerEdgeProfile(m)
                }
                other => other,
            };
            let result = fillet_edges(
                &mut model,
                solid,
                vec![concave, convex],
                corner_fillet_options(ft, CHORD),
            );
            match result {
                Err(OperationError::InvalidGeometry(msg)) => assert!(
                    msg.contains("concave") && msg.contains("undecided"),
                    "{label} (mixed): expected the concave refusal; got {msg}"
                ),
                other => panic!(
                    "{label} (mixed): a concave chord edge must refuse the whole operation, \
                     not be dropped so the convex sibling can round; got {other:?}"
                ),
            }
        }
    }

    /// `Function(|_| 40.0)` on a 10 mm cube asks for a 40 mm radius
    /// where the shortest neighbouring edge is 10 mm. It must be
    /// refused with the OFFENDING radius, 40, and the largest that fits.
    ///
    /// The `40.0` in the assertion is load-bearing. Before the fix
    /// the Function arm of the representative-radius match reported
    /// `0.0` ("will validate per point" — it never did), so the very
    /// next `radius <= 0.0` gate refused EVERY function fillet with
    /// `InvalidRadius(0.0)`. A bare `is_err()` / `matches!(…,
    /// InvalidRadius(_))` assertion passes on that bug: right verdict,
    /// wrong reason, and it would keep passing with the sampling
    /// removed again.
    #[test]
    fn function_fillet_exceeding_edge_length_refuses() {
        const SIZE: f64 = 10.0;
        const HALF: f64 = SIZE / 2.0;

        let mut model = BRepModel::new();
        let solid = build_cube(&mut model, SIZE);
        let edge = edges_incident_to(&model, vertex_at_position(&model, HALF, HALF, HALF))[0];

        let result = fillet_edges(
            &mut model,
            solid,
            vec![edge],
            corner_fillet_options(
                FilletType::Function(std::sync::Arc::new(|_: f64| 40.0)),
                40.0,
            ),
        );

        match result {
            Err(OperationError::InvalidGeometry(why)) => assert!(
                why.contains("40") && why.contains("just under "),
                "the refusal must name the sampled radius 40, not a placeholder; got {why}"
            ),
            other => panic!("expected a refusal of 40 for want of room, got {other:?}"),
        }
    }

    /// A GENUINELY VARYING schedule through the top-level `Function`
    /// variant, at the `fillet_edges` entry point.
    ///
    /// `function_fillet_within_bounds_is_applied` uses `|_| 1.0`,
    /// which `create_changing_fillet` recognises as constant
    /// within 1 % and diverts to the cylindrical fast path - so it
    /// proves the GATES let a function through and proves nothing
    /// about the varying-radius surgery. `|t| 0.5 + t` spans 0.5 mm
    /// to 1.5 mm (a 3x ratio, far outside the 1 % band), so it takes
    /// the NURBS `VariableRadiusFillet` path.
    ///
    /// The invariant asserted is EQUIVALENCE: `Function(|t| 0.5 + t)`
    /// and `VariableStations([(0, 0.5), (1, 1.5)])` are the same
    /// request written two ways, so `fillet_edges` must answer them
    /// identically - same branch, same message. `VariableStations`
    /// has always been reachable; the top-level `Function` variant
    /// was not, because the entry gate refused every function fillet
    /// with `InvalidRadius(0.0)`. Asserting the two agree is what
    /// pins the newly-opened path onto the existing one.
    ///
    /// Both used to REFUSE. On a box edge the varying-radius surgery
    /// produced a combinatorially valid but geometrically OPEN solid
    /// and the D-1 post-flight rolled it back (`InvalidBRep`,
    /// "47 boundary mesh edge(s)"). That was a TESSELLATION defect,
    /// not a surgery one: `tessellate_fillet_face` resampled whichever
    /// cap cache was shorter up to the longer cap's count, landing
    /// vertices in the middle of the neighbouring face's chords.
    /// Task #37 replaced that with a conforming stitch, so this test
    /// now asserts what it always wanted to: both spellings SUCCEED
    /// and agree on the resulting solid.
    ///
    /// The volume is checked against the closed form for a cube with
    /// one edge rounded by a linear ramp,
    /// `V = L^3 - (1 - pi/4) * L * (r0^2 + r0 r1 + r1^2) / 3`, so a
    /// silent collapse to either endpoint radius fails here rather
    /// than passing. `fillet_variable_radius_closure.rs` carries the
    /// same invariant for the non-`Function` spellings.
    #[test]
    fn varying_function_fillet_matches_the_equivalent_variable_stations() {
        const SIZE: f64 = 10.0;
        const HALF: f64 = SIZE / 2.0;

        let run = |ft: FilletType| -> Result<(usize, f64), OperationError> {
            let mut model = BRepModel::new();
            let solid = build_cube(&mut model, SIZE);
            let edge = edges_incident_to(&model, vertex_at_position(&model, HALF, HALF, HALF))[0];
            let faces = fillet_edges(
                &mut model,
                solid,
                vec![edge],
                corner_fillet_options(ft, 1.0),
            )?;
            let volume = model
                .calculate_solid_volume(solid)
                .ok_or_else(|| OperationError::InvalidGeometry("no volume".into()))?;
            Ok((faces.len(), volume))
        };

        let from_function = run(FilletType::Function(std::sync::Arc::new(|t: f64| 0.5 + t)))
            .unwrap_or_else(|e| {
                panic!(
                    concat!(
                        "a varying Function fillet whose samples all fit must APPLY. ",
                        "`InvalidRadius` would mean the entry gate turned it away and ",
                        "`Function` is dead again; `InvalidBRep` would mean the varying-",
                        "radius blend no longer closes. Got {:?}"
                    ),
                    e
                )
            });
        let from_stations = run(FilletType::VariableStations(vec![(0.0, 0.5), (1.0, 1.5)]))
            .unwrap_or_else(|e| {
                panic!("the equivalent VariableStations schedule must apply too; got {e:?}")
            });

        assert_eq!(
            from_function.0, from_stations.0,
            concat!(
                "Function(|t| 0.5+t) and VariableStations([(0,0.5),(1,1.5)]) are the same ",
                "request; they must produce the same faces"
            )
        );
        assert!(
            (from_function.1 - from_stations.1).abs() <= 1.0e-9 * from_stations.1.abs().max(1.0),
            "same request, same solid: volumes {} vs {}",
            from_function.1,
            from_stations.1
        );

        // Closed form for a cube with one edge rounded by a linear
        // 0.5 -> 1.5 ramp: V = L^3 - (1 - pi/4) * L * (r0^2 + r0 r1 +
        // r1^2) / 3. Pinning the VALUE (not just the agreement) is what
        // stops a silent collapse to a constant radius from passing:
        // 0.5 constant gives 999.46 and 1.5 constant gives 995.17,
        // both outside the 0.1 % band around 997.675.
        let (r0, r1) = (0.5_f64, 1.5_f64);
        let expected = SIZE.powi(3)
            - (1.0 - std::f64::consts::PI / 4.0) * SIZE * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
        let rel = (from_function.1 - expected).abs() / expected;
        assert!(
            rel <= 1.0e-3,
            concat!(
                "a 0.5 mm -> 1.5 mm blend on a 10 mm cube edge encloses {:.5}; got {:.5} ",
                "({:.4} % off, budget 0.1 %)"
            ),
            expected,
            from_function.1,
            rel * 100.0
        );
    }

    /// The positive control for the test above: a function whose
    /// samples all fit must be APPLIED, not refused. Without this,
    /// `function_fillet_exceeding_edge_length_refuses` is satisfied
    /// by a kernel that refuses every function fillet.
    #[test]
    fn function_fillet_within_bounds_is_applied() {
        const SIZE: f64 = 10.0;
        const HALF: f64 = SIZE / 2.0;

        let mut model = BRepModel::new();
        let solid = build_cube(&mut model, SIZE);
        let edge = edges_incident_to(&model, vertex_at_position(&model, HALF, HALF, HALF))[0];

        let faces = fillet_edges(
            &mut model,
            solid,
            vec![edge],
            corner_fillet_options(FilletType::Function(std::sync::Arc::new(|_: f64| 1.0)), 1.0),
        )
        .expect("a function fillet whose every sample fits must be applied");
        assert!(
            !faces.is_empty(),
            "an applied fillet returns at least one new face"
        );
    }
}
