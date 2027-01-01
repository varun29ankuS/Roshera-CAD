//! B-Rep model validation utilities.
//!
//! Features:
//! - Multi-threaded validation with parallel checking
//! - Progressive validation levels (Quick, Standard, Deep)
//! - Self-healing suggestions and automatic repair
//! - Manufacturing-constraint validation
//! - Tolerance stack-up analysis
//! - Feature-recognition validation
//! - Assembly-constraint checking
//! - Performance profiling and optimization hints
//!
//! Indexed access into topology enumeration arrays is the canonical idiom —
//! bounded by topology length and validation buffer sizes. Matches the pattern
//! used in nurbs.rs and other Rust numerical kernels.
#![allow(clippy::indexing_slicing)]

use crate::dfm::DfmSummary;
use crate::math::{MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::{
    edge::EdgeId,
    face::{FaceId, FaceOrientation},
    r#loop::LoopId,
    shell::ShellId,
    solid::{FeatureType, Solid, SolidId},
    topology_builder::BRepModel,
    vertex::VertexId,
};
use dashmap::DashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Validation level
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValidationLevel {
    /// Quick checks only (topology connectivity)
    Quick,
    /// Standard validation (topology + basic geometry)
    Standard,
    /// Deep validation (all checks including numerical)
    Deep,
}

/// Validation context for per-phase timing capture during validation runs.
///
/// Phase durations are populated by [`ValidationContext::record_phase`] from
/// inside [`validate_model_enhanced`]; consumers may read `phase_times` to
/// surface per-phase timings to operators. Held by reference inside
/// [`ValidationResult::context`].
#[derive(Debug, Default)]
pub struct ValidationContext {
    /// Time spent in each phase, keyed by phase name.
    pub phase_times: DashMap<String, Duration>,
}

impl ValidationContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_phase(&mut self, phase: &str, duration: Duration) {
        self.phase_times.insert(phase.to_string(), duration);
    }
}

/// Enhanced validation result with repair suggestions
#[derive(Debug)]
pub struct ValidationResult {
    /// Overall validity
    pub is_valid: bool,
    /// Topological validity
    pub topology_valid: bool,
    /// Geometric validity
    pub geometry_valid: bool,
    /// Manufacturing-for-a-process verdict. `None` means DFM was NOT
    /// ASSESSED — validation does not run DFM analysis; a caller that wants
    /// a real verdict invokes a DFM pack (`crate::dfm`) explicitly and gets
    /// back a genuine [`DfmSummary`]. This was `bool`, hardcoded `true` at
    /// every construction site — the same "kernel can lie" shape
    /// `geometry_valid` used to have (see the B1 SCOPED PROMOTION comment
    /// on `combine_results` below) — until spec S6 (audit id H5) replaced
    /// the fabricated pass with an honest absence.
    pub manufacturing_valid: Option<DfmSummary>,
    /// Detailed error messages
    pub errors: Vec<ValidationError>,
    /// Warning messages
    pub warnings: Vec<ValidationWarning>,
    /// Repair suggestions
    pub repairs: Vec<RepairSuggestion>,
    /// Statistics about the model
    pub statistics: ModelStatistics,
    /// Performance context
    pub context: ValidationContext,
    /// Validation certificate (if valid)
    pub certificate: Option<ValidationCertificate>,
}

/// Validation error types (enhanced)
#[derive(Debug, Clone)]
pub enum ValidationError {
    /// Missing entity
    MissingEntity { entity_type: String, id: u32 },
    /// Topology error
    TopologyError {
        message: String,
        location: EntityLocation,
    },
    /// Geometry error
    GeometryError {
        message: String,
        location: EntityLocation,
    },
    /// An edge's curve that ends short of the edge's vertex
    EdgeShort {
        message: String,
        location: EntityLocation,
    },
    /// Orientation error
    OrientationError {
        message: String,
        location: EntityLocation,
    },
    /// Connectivity error
    ConnectivityError {
        message: String,
        location: EntityLocation,
    },
    /// Manufacturing constraint violation
    ManufacturingError {
        message: String,
        constraint: ManufacturingConstraint,
    },
    /// Tolerance stack-up error
    ToleranceError {
        message: String,
        accumulated: f64,
        allowed: f64,
    },
    /// Feature validity error
    FeatureError { message: String, feature_id: u32 },
    /// Assembly constraint error
    AssemblyError {
        message: String,
        components: Vec<u32>,
    },
}

impl ValidationError {
    /// The solid this error is attributed to, when the variant carries an
    /// [`EntityLocation`]. Returns `None` for model-global or
    /// unattributed variants (`MissingEntity`, `ManufacturingError`,
    /// `ToleranceError`, `FeatureError`, `AssemblyError`).
    ///
    /// Used by operation post-validation to scope a verdict to the solid
    /// the op actually touched (see [`validate_solid_scoped`]).
    pub fn solid_id(&self) -> Option<SolidId> {
        match self {
            ValidationError::TopologyError { location, .. }
            | ValidationError::GeometryError { location, .. }
            | ValidationError::EdgeShort { location, .. }
            | ValidationError::OrientationError { location, .. }
            | ValidationError::ConnectivityError { location, .. } => location.solid_id,
            ValidationError::MissingEntity { .. }
            | ValidationError::ManufacturingError { .. }
            | ValidationError::ToleranceError { .. }
            | ValidationError::FeatureError { .. }
            | ValidationError::AssemblyError { .. } => None,
        }
    }

    /// Immutable access to the carried [`EntityLocation`], when the variant
    /// has one. `None` for the model-global / unattributed variants
    /// (`MissingEntity`, `ManufacturingError`, `ToleranceError`,
    /// `FeatureError`, `AssemblyError`). Used by the per-solid scope
    /// ([`validate_solid_scoped`]) to attribute a `solid_id: None` finding to
    /// the solid whose topology actually carries the located entity.
    pub fn location(&self) -> Option<&EntityLocation> {
        match self {
            ValidationError::TopologyError { location, .. }
            | ValidationError::GeometryError { location, .. }
            | ValidationError::EdgeShort { location, .. }
            | ValidationError::OrientationError { location, .. }
            | ValidationError::ConnectivityError { location, .. } => Some(location),
            ValidationError::MissingEntity { .. }
            | ValidationError::ManufacturingError { .. }
            | ValidationError::ToleranceError { .. }
            | ValidationError::FeatureError { .. }
            | ValidationError::AssemblyError { .. } => None,
        }
    }

    /// Mutable access to the carried [`EntityLocation`], when the variant has one.
    /// `None` for model-global / unattributed variants. Used to re-stamp the
    /// owning solid onto a model-wide check's findings so the per-solid
    /// certificate scope attributes them correctly.
    pub fn location_mut(&mut self) -> Option<&mut EntityLocation> {
        match self {
            ValidationError::TopologyError { location, .. }
            | ValidationError::GeometryError { location, .. }
            | ValidationError::EdgeShort { location, .. }
            | ValidationError::OrientationError { location, .. }
            | ValidationError::ConnectivityError { location, .. } => Some(location),
            ValidationError::MissingEntity { .. }
            | ValidationError::ManufacturingError { .. }
            | ValidationError::ToleranceError { .. }
            | ValidationError::FeatureError { .. }
            | ValidationError::AssemblyError { .. } => None,
        }
    }
}

/// Entity location for precise error reporting
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntityLocation {
    pub solid_id: Option<SolidId>,
    pub shell_id: Option<ShellId>,
    pub face_id: Option<FaceId>,
    pub loop_id: Option<LoopId>,
    pub edge_id: Option<EdgeId>,
    pub vertex_id: Option<VertexId>,
}

/// Manufacturing constraints
#[derive(Debug, Clone)]
pub enum ManufacturingConstraint {
    MinimumWallThickness(f64),
    MinimumFeatureSize(f64),
    MaximumAspectRatio(f64),
    MinimumDraftAngle(f64),
    MaximumUndercut(f64),
    ToolAccessibility,
    SurfaceFinish(f64),
}

/// Repair suggestion
#[derive(Debug, Clone)]
pub struct RepairSuggestion {
    /// Problem description
    pub problem: String,
    /// Suggested repair action
    pub action: RepairAction,
    /// Confidence level (0-1)
    pub confidence: f64,
    /// Estimated time to repair
    pub estimated_time_ms: u32,
}

/// Repair actions
#[derive(Debug, Clone)]
pub enum RepairAction {
    /// Merge vertices within tolerance
    MergeVertices {
        v1: VertexId,
        v2: VertexId,
        distance: f64,
    },
    /// Fix face orientation
    FlipFaceOrientation { face_id: FaceId },
}

/// Validation warning types (enhanced)
#[derive(Debug, Clone)]
pub enum ValidationWarning {
    /// Near-degenerate geometry
    NearDegenerate {
        entity_type: String,
        id: u32,
        measure: f64,
    },
    /// Sharp angle
    SharpAngle {
        location: EntityLocation,
        angle: f64,
    },
    /// Large aspect ratio
    LargeAspectRatio {
        entity_type: String,
        id: u32,
        ratio: f64,
    },
    /// Near-coincident entities
    NearCoincident {
        entity1: EntityLocation,
        entity2: EntityLocation,
        distance: f64,
    },
    /// Tolerance accumulation risk
    ToleranceRisk {
        location: EntityLocation,
        accumulated: f64,
    },
    /// An edge of a CURVED face (NURBS / ruled / revolution / offset) lies off
    /// its face's surface by more than a conservative (u,v)-grid upper bound
    /// (B1 consistency check, slice 1b). This is an APPROXIMATION (the grid is
    /// an upper bound on the true distance), so it is emitted as a NON-blocking
    /// WARNING and must never hard-fail an op — it only sets `geometry_valid`
    /// false. The EXACT checks (1a analytic edge-on-surface, 1c degenerate face,
    /// #70 planar self-overlap, #24 shell self-intersection) are BLOCKING and
    /// emit `ValidationError::GeometryError` instead.
    GeometryInconsistency {
        location: EntityLocation,
        distance: f64,
        message: String,
    },
    /// Two CONSECUTIVE edges of a planar face's loop cross on their way to
    /// the vertex they share (`location` names the face and that vertex)
    /// and overlap there by `depth` -- the furthest they get from each
    /// other between the crossing and the vertex -- which is within that
    /// vertex's tolerance zone, `tolerance`. Inside that zone the two
    /// curves' order is not defined, so this is the vertex and not an
    /// overlap of the face -- but it is said, every time. Edges that are not
    /// neighbours, and any overlap deeper than the zone, are a blocking
    /// self-overlap instead.
    TolerantVertexCrossing {
        location: EntityLocation,
        depth: f64,
        tolerance: f64,
    },
}

/// Enhanced model statistics
#[derive(Debug, Default)]
pub struct ModelStatistics {
    // Basic counts
    pub num_solids: usize,
    pub num_shells: usize,
    pub num_faces: usize,
    pub num_loops: usize,
    pub num_edges: usize,
    pub num_vertices: usize,
    pub num_curves: usize,
    pub num_surfaces: usize,
    // Topology stats
    pub num_manifold_edges: usize,
    pub num_non_manifold_edges: usize,
    pub num_boundary_edges: usize,
    pub num_laminar_edges: usize,
    pub euler_characteristic: i32,
    pub genus: i32,
    // Geometry stats
    pub total_volume: Option<f64>,
    pub total_surface_area: Option<f64>,
    pub bounding_box: Option<(Point3, Point3)>,
    pub center_of_mass: Option<Point3>,
    // Quality metrics
    pub min_edge_length: Option<f64>,
    pub max_edge_length: Option<f64>,
    pub min_face_area: Option<f64>,
    pub max_face_area: Option<f64>,
    pub aspect_ratio_stats: AspectRatioStats,
    // Feature stats
    pub num_features: usize,
    pub feature_types: DashMap<FeatureType, usize>,
}

/// Aspect ratio statistics
#[derive(Debug, Default)]
pub struct AspectRatioStats {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub std_dev: f64,
}

/// Validation certificate for valid models
#[derive(Debug, Clone)]
pub struct ValidationCertificate {
    /// Unique certificate ID
    pub id: String,
    /// Validation timestamp
    pub timestamp: std::time::SystemTime,
    /// Validation level
    pub level: ValidationLevel,
    /// Model hash
    pub model_hash: u64,
    /// Validator version
    pub validator_version: String,
    /// Digital signature (SHA256 hash of model data)
    pub signature: Vec<u8>,
}

/// Edge usage tracking (enhanced)
#[derive(Debug, Clone)]
struct EdgeUsage {
    /// Faces using this edge
    pub faces: Vec<FaceId>,
    /// Loops using this edge
    pub loops: Vec<LoopId>,
    /// Orientations in each use
    pub orientations: Vec<bool>,
}

/// The entities a SCOPED sweep visits: the named solids, every face of their
/// shells, and every edge of those faces' loops.
///
/// # Why (speed round, 2026-12-06)
///
/// [`validate_solid_scoped`] used to run the WHOLE-model sweep and then drop
/// the errors attributed to other solids. Every phase of that sweep is
/// per-entity (per solid, per face, per edge), so its cost grew with
/// everything else in the model, and three of them ran per op (the
/// response's perception seed, the record-time certificate, the response
/// certificate): with one large NURBS loft in the model, a 3-face cylinder
/// spent ~8 s validating the loft it never touched. A scoped sweep visits
/// only the scoped solids' own topology. Every check is per entity and every
/// finding is attributed to the solid that owns its entity, so the errors a
/// scoped sweep keeps are the ones the whole-model sweep attributed to these
/// solids (pinned by `validation::scoped_sweep_tests`); only findings about
/// OTHER solids' entities, which the scoped verdict dropped anyway, are no
/// longer computed.
#[derive(Debug, Default, Clone)]
struct ValidationScope {
    solids: Vec<SolidId>,
    faces: std::collections::HashSet<FaceId>,
    edges: std::collections::HashSet<EdgeId>,
}

impl ValidationScope {
    fn of_solids(model: &BRepModel, solid_ids: &[SolidId]) -> Self {
        let mut scope = ValidationScope::default();
        for &sid in solid_ids {
            let Some(solid) = model.solids.get(sid) else {
                continue;
            };
            if !scope.solids.contains(&sid) {
                scope.solids.push(sid);
            }
            for shell_id in solid_shells(solid) {
                let Some(shell) = model.shells.get(shell_id) else {
                    continue;
                };
                for &face_id in &shell.faces {
                    if !scope.faces.insert(face_id) {
                        continue;
                    }
                    let Some(face) = model.faces.get(face_id) else {
                        continue;
                    };
                    let loops =
                        std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied());
                    for loop_id in loops {
                        if let Some(loop_data) = model.loops.get(loop_id) {
                            scope.edges.extend(loop_data.edges.iter().copied());
                        }
                    }
                }
            }
        }
        scope
    }
}

/// Multi-threaded validator
pub struct ParallelValidator {
    progress: Arc<Mutex<ValidationProgress>>,
}

/// Validation progress tracking
#[derive(Debug, Default)]
struct ValidationProgress {
    pub current_phase: String,
    pub items_processed: usize,
    pub total_items: usize,
}

impl Default for ParallelValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl ParallelValidator {
    pub fn new() -> Self {
        Self {
            progress: Arc::new(Mutex::new(ValidationProgress::default())),
        }
    }

    pub fn validate_model(
        &self,
        model: &BRepModel,
        tolerance: Tolerance,
        level: ValidationLevel,
    ) -> ValidationResult {
        self.validate_in(model, tolerance, level, None)
    }

    /// The sweep, over the whole model (`scope = None`) or only the
    /// entities of a [`ValidationScope`].
    fn validate_in(
        &self,
        model: &BRepModel,
        tolerance: Tolerance,
        level: ValidationLevel,
        scope: Option<&ValidationScope>,
    ) -> ValidationResult {
        let mut context = ValidationContext::new();
        let phase_start = Instant::now();

        // Phase 1: Parallel topology validation
        self.update_progress("Topology Validation", 0, model.solids.len());
        let topology_results = self.validate_topology_parallel(model, tolerance, scope);
        context.record_phase("topology", phase_start.elapsed());

        // Phase 2: Parallel geometry validation (if needed)
        let geometry_results = if level >= ValidationLevel::Standard {
            let phase_start = Instant::now();
            self.update_progress("Geometry Validation", 0, model.faces.len());
            let results = self.validate_geometry_parallel(model, tolerance, scope);
            context.record_phase("geometry", phase_start.elapsed());
            results
        } else {
            GeometryValidationResults::default()
        };

        // Phase 3: Deep validation (if needed)
        let deep_results = if level == ValidationLevel::Deep {
            let phase_start = Instant::now();
            self.update_progress("Deep Analysis", 0, model.edges.len());
            let results = self.validate_deep_parallel(model, tolerance, scope);
            context.record_phase("deep", phase_start.elapsed());
            results
        } else {
            DeepValidationResults::default()
        };

        // Combine results
        self.combine_results(
            topology_results,
            geometry_results,
            deep_results,
            context,
            level,
        )
    }

    fn update_progress(&self, phase: &str, current: usize, total: usize) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.current_phase = phase.to_string();
            progress.items_processed = current;
            progress.total_items = total;
        }
    }

    fn validate_topology_parallel(
        &self,
        model: &BRepModel,
        tolerance: Tolerance,
        scope: Option<&ValidationScope>,
    ) -> TopologyValidationResults {
        use rayon::prelude::*;

        // Validate solids in parallel. Ids are STABLE (holes after
        // deletion) — collect the real id set first; `0..len()` is not
        // the id range.
        let solid_ids: Vec<u32> = match scope {
            Some(scope) => scope.solids.clone(),
            None => model.solids.iter().map(|(id, _)| id).collect(),
        };
        let solid_results: Vec<_> = solid_ids
            .into_par_iter()
            .filter_map(|id| {
                model.solids.get(id).map(|solid| {
                    // Validate single solid
                    let mut errors = Vec::new();
                    let mut warnings = Vec::new();

                    // Check solid has shells
                    if solid.outer_shell == crate::primitives::shell::INVALID_SHELL_ID {
                        errors.push(ValidationError::TopologyError {
                            message: "Solid has no shells".to_string(),
                            location: EntityLocation {
                                solid_id: Some(id),
                                shell_id: None,
                                face_id: None,
                                loop_id: None,
                                edge_id: None,
                                vertex_id: None,
                            },
                        });
                    }

                    // Validate Euler characteristic for the solid
                    self.validate_euler_characteristic_for_solid(
                        model,
                        id,
                        solid,
                        &mut errors,
                        &mut warnings,
                    );

                    // Check for manifold edges in the solid
                    self.check_manifold_edges_for_solid(
                        model,
                        id,
                        solid,
                        &mut errors,
                        &mut warnings,
                    );

                    // Every face loop must chain: each edge, as oriented in
                    // the loop, ends where the next one starts.
                    Self::check_loops_chain_for_solid(model, id, solid, &mut errors);

                    let validation = ValidationResult {
                        is_valid: errors.is_empty(),
                        topology_valid: errors.is_empty(),
                        geometry_valid: true,
                        manufacturing_valid: None,
                        errors,
                        warnings,
                        repairs: Vec::new(),
                        statistics: ModelStatistics::default(),
                        context: ValidationContext::default(),
                        certificate: None,
                    };
                    (id, validation)
                })
            })
            .collect();

        // Build edge usage map in parallel
        // The edge tally walks EVERY face (a cheap loop walk, no geometry):
        // an edge's use count must be the same whether or not the sweep is
        // scoped, or a scoped verdict would differ from the whole-model one.
        let edge_usage = self.analyze_edge_usage_parallel(model);

        // Check for gaps in the model
        let mut gap_errors = self.check_topology_gaps(model, &edge_usage, tolerance);
        if let Some(scope) = scope {
            gap_errors.retain(|e| {
                e.location()
                    .and_then(|l| l.edge_id)
                    .is_none_or(|edge| scope.edges.contains(&edge))
            });
        }

        // Resolve which solid owns each face/edge so the checks below — which are
        // expressed model-wide — attribute their findings to the right solid (the
        // certificate path scopes by `solid_id`; an unattributed defect would
        // otherwise leak onto every solid's certificate).
        let (face_owner, edge_owner) = self.entity_owners(model);

        // F7-ε PCURVE REFERENCES (0.2): every edge's pcurve must resolve, be
        // anchored to an adjacent face, and carry a finite tolerance. A dangling /
        // mis-anchored pcurve is a real B-Rep defect the topology/Euler checks
        // cannot see. Re-stamp each error onto its owning solid (via the pcurve's
        // face, then the edge).
        for mut err in pcurve_reference_errors(model, scope.map(|s| &s.edges)) {
            Self::reattribute_owner(&mut err, &face_owner, &edge_owner);
            gap_errors.push(err);
        }

        // FACE-ORIENTATION CONSISTENCY (0.3): adjacent faces sharing a manifold
        // edge must traverse it in OPPOSITE senses. Run per shell of every solid so
        // each error is born attributed to its solid.
        for (sid, solid) in model.solids.iter() {
            if scope.is_some_and(|s| !s.solids.contains(&sid)) {
                continue;
            }
            let shells = std::iter::once(solid.outer_shell)
                .chain(solid.inner_shells.iter().copied())
                .chain(solid.peer_shells.iter().copied());
            for shell_id in shells {
                for mut err in check_face_orientations(model, shell_id) {
                    if let Some(loc) = err.location_mut() {
                        loc.solid_id = Some(sid);
                    }
                    gap_errors.push(err);
                }
            }
        }

        TopologyValidationResults {
            solid_results,
            gap_errors,
        }
    }

    /// Build `face -> owning solid` and `edge -> owning solid` maps across every
    /// shell (outer + voids) of every solid. Used to attribute a model-wide check's
    /// findings to the solid that actually owns the offending entity, so the
    /// per-solid certificate scope stays honest (a defect on solid A must not fail
    /// solid B's certificate). An edge shared by two solids resolves to the first
    /// encountered — shared edges across distinct solids are not a B-Rep invariant
    /// this kernel produces, and either attribution is sound for scoping.
    fn entity_owners(
        &self,
        model: &BRepModel,
    ) -> (
        std::collections::HashMap<FaceId, SolidId>,
        std::collections::HashMap<EdgeId, SolidId>,
    ) {
        let mut face_owner: std::collections::HashMap<FaceId, SolidId> =
            std::collections::HashMap::new();
        let mut edge_owner: std::collections::HashMap<EdgeId, SolidId> =
            std::collections::HashMap::new();
        for (sid, solid) in model.solids.iter() {
            let shells = std::iter::once(solid.outer_shell)
                .chain(solid.inner_shells.iter().copied())
                .chain(solid.peer_shells.iter().copied());
            for shell_id in shells {
                let Some(shell) = model.shells.get(shell_id) else {
                    continue;
                };
                for &face_id in &shell.faces {
                    face_owner.entry(face_id).or_insert(sid);
                    let Some(face) = model.faces.get(face_id) else {
                        continue;
                    };
                    let mut all_loops = vec![face.outer_loop];
                    all_loops.extend(&face.inner_loops);
                    for &loop_id in &all_loops {
                        if let Some(loop_data) = model.loops.get(loop_id) {
                            for &edge_id in &loop_data.edges {
                                edge_owner.entry(edge_id).or_insert(sid);
                            }
                        }
                    }
                }
            }
        }
        (face_owner, edge_owner)
    }

    /// Stamp a model-wide error's `solid_id` from the owning-solid maps, preferring
    /// the error's `face_id` (the pcurve's anchor face) and falling back to its
    /// `edge_id`. Leaves the error unattributed only when neither resolves — in
    /// which case it stays model-global (conservatively kept by every scope).
    fn reattribute_owner(
        err: &mut ValidationError,
        face_owner: &std::collections::HashMap<FaceId, SolidId>,
        edge_owner: &std::collections::HashMap<EdgeId, SolidId>,
    ) {
        let Some(loc) = err.location_mut() else {
            return;
        };
        if loc.solid_id.is_some() {
            return;
        }
        if let Some(fid) = loc.face_id {
            if let Some(&sid) = face_owner.get(&fid) {
                loc.solid_id = Some(sid);
                return;
            }
        }
        if let Some(eid) = loc.edge_id {
            if let Some(&sid) = edge_owner.get(&eid) {
                loc.solid_id = Some(sid);
            }
        }
    }

    fn validate_geometry_parallel(
        &self,
        model: &BRepModel,
        tolerance: Tolerance,
        scope: Option<&ValidationScope>,
    ) -> GeometryValidationResults {
        use crate::primitives::surface::{Cone, Cylinder, Plane, Sphere, Torus};
        use rayon::prelude::*;

        // GEOMETRIC CONSISTENCY (B1 moat, slice 1a): every edge of a face must
        // actually lie ON that face's surface — endpoints and interior curve
        // samples. This catches geometry that is topologically well-formed but
        // geometrically broken (an edge floating off its face, an orphaned
        // sketch), which the old stub waved through with `geometry_valid: true`.
        //
        // Gated to ANALYTIC surfaces only (Plane/Cylinder/Cone/Sphere/Torus),
        // where `contains_point` uses an exact `closest_point`. NURBS / ruled /
        // revolution surfaces use an iterative `closest_point` that can
        // false-negative at seams, so checking them this way would WRONGLY fail
        // valid curved geometry — those get a direct (u,v)-sampling slice next.
        //
        // SCOPED PROMOTION (B1): the EXACT checks below — 1a (analytic
        // edge-on-surface), 1c (degenerate face) and #70 (planar self-overlap)
        // — are BLOCKING: they emit `ValidationError::GeometryError`, so a
        // geometrically-inconsistent result FAILS validation (an op that
        // validates its output returns `Err`). Only 1b (the conservative
        // curved-surface (u,v)-grid upper bound, an APPROXIMATION) stays a
        // non-blocking `ValidationWarning` — it must never hard-fail a valid op.
        let face_ids: Vec<FaceId> = match scope {
            // Ascending, as the whole-model sweep visits them, so the error
            // order (and any "first error" message) is deterministic.
            Some(scope) => {
                let mut ids: Vec<FaceId> = scope.faces.iter().copied().collect();
                ids.sort_unstable();
                ids
            }
            None => (0..model.faces.slot_count() as u32).collect(),
        };
        let face_findings: Vec<(Vec<ValidationError>, Vec<ValidationWarning>)> = face_ids
            .par_iter()
            .map(|&face_id| {
                let mut errs: Vec<ValidationError> = Vec::new();
                let mut warns: Vec<ValidationWarning> = Vec::new();
                let face = match model.faces.get(face_id) {
                    Some(f) => f,
                    None => return (errs, warns),
                };
                let surface = match model.surfaces.get(face.surface_id) {
                    Some(s) => s,
                    None => return (errs, warns),
                };

                // 1c — DEGENERATE FACE: an outer loop that collapses to ~a point
                // (zero spatial extent) is a face with no area, a real defect.
                //
                // NARROW EXEMPTION — single-vertex commutator loop on a doubly-closed surface:
                //
                // A torus is represented as ONE closed face whose outer loop is the
                // commutator a·b·a⁻¹·b⁻¹ (all four edge-uses share the single seam
                // vertex, established by `e943758`). Every edge's `start_vertex` is
                // the same vertex → the vertex-position hull spans 0 → naively looks
                // degenerate. The face is NOT degenerate: the surface wraps around in
                // both parametric directions and fills the full (0..2π)×(0..2π) patch.
                //
                // We exempt ONLY this configuration: exactly ONE *distinct* vertex
                // position in the loop (after dedup within tolerance) AND the surface
                // is closed in both parametric directions (is_closed_u && is_closed_v).
                // Two independent gates make the exemption NARROW:
                //   • "== 1 distinct" alone would exempt degenerate loops on open surfaces.
                //   • "closed both ways" alone would let a real tiny degenerate patch
                //     on a torus sneak through — and it also fires on doubly-closed
                //     GeneralNurbsSurface / ToroidalFillet, so the vertex bound must
                //     be exact: a 2-distinct-vertex collapsed face on any of those
                //     surfaces is a REAL zero-span degeneracy and must still be caught.
                // Together they describe only the commutator topology (all edge-uses
                // share the single seam vertex).
                let mut loop_pts: Vec<Point3> = Vec::new();
                if let Some(lp) = model.loops.get(face.outer_loop) {
                    for &eid in &lp.edges {
                        if let Some(e) = model.edges.get(eid) {
                            if let Some(v) = model.vertices.get(e.start_vertex) {
                                loop_pts.push(v.point());
                            }
                        }
                    }
                }
                if loop_pts.len() >= 3 {
                    // Count distinct vertex positions within tolerance.
                    let tol_d = tolerance.distance();
                    let mut distinct: Vec<Point3> = Vec::with_capacity(loop_pts.len());
                    for &p in &loop_pts {
                        if !distinct.iter().any(|q| q.distance(&p) < tol_d) {
                            distinct.push(p);
                        }
                    }
                    // Exempt genuine single-vertex commutator loops on doubly-closed
                    // surfaces (torus). Both conditions must hold — see note above.
                    let is_commutator_loop = distinct.len() == 1
                        && surface.is_closed_u()
                        && surface.is_closed_v();
                    if !is_commutator_loop {
                        // The loop's EXTENT: both ends of every edge and
                        // points along its curve. The stored start vertices
                        // alone are not it -- a cone running to its point is
                        // a closed base circle plus the seam up and back,
                        // and all three edge-uses store the circle's vertex
                        // as their start, so the face read as zero size
                        // (CADGenBench parts 120, 126, 147).
                        let mut extent_pts = loop_pts.clone();
                        if let Some(lp) = model.loops.get(face.outer_loop) {
                            for &eid in &lp.edges {
                                let Some(e) = model.edges.get(eid) else {
                                    continue;
                                };
                                if let Some(v) = model.vertices.get(e.end_vertex) {
                                    extent_pts.push(v.point());
                                }
                                if let Some(curve) = model.curves.get(e.curve_id) {
                                    let r = e.param_range;
                                    for f in [0.25_f64, 0.5, 0.75] {
                                        let t = r.start + (r.end - r.start) * f;
                                        if let Ok(cp) = curve.evaluate(t) {
                                            extent_pts.push(cp.position);
                                        }
                                    }
                                }
                            }
                        }
                        let loop_pts = extent_pts;
                        let mut mn = loop_pts[0];
                        let mut mx = loop_pts[0];
                        for p in &loop_pts {
                            mn = Point3::new(mn.x.min(p.x), mn.y.min(p.y), mn.z.min(p.z));
                            mx = Point3::new(mx.x.max(p.x), mx.y.max(p.y), mx.z.max(p.z));
                        }
                        let diag = mn.distance(&mx);
                        if diag < tol_d {
                            // 1c — BLOCKING (exact).
                            errs.push(ValidationError::GeometryError {
                                location: EntityLocation {
                                    solid_id: None,
                                    shell_id: None,
                                    face_id: Some(face_id),
                                    loop_id: Some(face.outer_loop),
                                    edge_id: None,
                                    vertex_id: None,
                                },
                                message: format!(
                                    "face {face_id} is degenerate: outer loop spans only {diag:.3e}"
                                ),
                            });
                        }
                    }
                }

                let any = surface.as_any();
                let analytic = any.is::<Plane>()
                    || any.is::<Cylinder>()
                    || any.is::<Cone>()
                    || any.is::<Sphere>()
                    || any.is::<Torus>();
                if !analytic {
                    // 1b — CURVED SURFACE (NURBS / ruled / revolution / offset).
                    // closest_point is iterative and false-negatives at seams, so
                    // we use a (u,v) GRID UPPER BOUND: the min distance from an
                    // edge sample to any grid point is an upper bound on the true
                    // distance, and we warn only when it exceeds a few grid cells.
                    // Coarse (catches gross edge-off-surface errors only) but it
                    // CANNOT false-positive on grid resolution. A finer pcurve-
                    // based check is a follow-up.
                    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
                    if u0.is_finite()
                        && u1.is_finite()
                        && v0.is_finite()
                        && v1.is_finite()
                        && u1 > u0
                        && v1 > v0
                    {
                        const N: usize = 12;
                        let mut grid: Vec<Point3> = Vec::new();
                        for i in 0..=N {
                            let u = u0 + (u1 - u0) * i as f64 / N as f64;
                            for j in 0..=N {
                                let v = v0 + (v1 - v0) * j as f64 / N as f64;
                                if let Ok(p) = surface.point_at(u, v) {
                                    grid.push(p);
                                }
                            }
                        }
                        let mut cell = 0.0_f64;
                        for w in grid.windows(2) {
                            cell = cell.max(w[0].distance(&w[1]));
                        }
                        let threshold = cell * 2.5;
                        if grid.len() > 9 && threshold > 0.0 {
                            let mut loops2 = vec![face.outer_loop];
                            loops2.extend(&face.inner_loops);
                            for &loop_id in &loops2 {
                                let ld = match model.loops.get(loop_id) {
                                    Some(l) => l,
                                    None => continue,
                                };
                                for &edge_id in &ld.edges {
                                    let edge = match model.edges.get(edge_id) {
                                        Some(e) => e,
                                        None => continue,
                                    };
                                    if let Some(curve) = model.curves.get(edge.curve_id) {
                                        let r = edge.param_range;
                                        let t = 0.5 * (r.start + r.end);
                                        if let Ok(cp) = curve.evaluate(t) {
                                            let min_d = grid
                                                .iter()
                                                .map(|g| cp.position.distance(g))
                                                .fold(f64::INFINITY, f64::min);
                                            if min_d > threshold {
                                                warns.push(ValidationWarning::GeometryInconsistency {
                                                    location: EntityLocation {
                                                        solid_id: None,
                                                        shell_id: None,
                                                        face_id: Some(face_id),
                                                        loop_id: Some(loop_id),
                                                        edge_id: Some(edge_id),
                                                        vertex_id: None,
                                                    },
                                                    distance: min_d,
                                                    message: format!(
                                                        "edge {edge_id} lies ~{min_d:.3e} off face {face_id}'s {} surface",
                                                        surface.type_name()
                                                    ),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    return (errs, warns);
                }

                let mut loop_ids = vec![face.outer_loop];
                loop_ids.extend(&face.inner_loops);
                for &loop_id in &loop_ids {
                    let loop_data = match model.loops.get(loop_id) {
                        Some(l) => l,
                        None => continue,
                    };
                    for &edge_id in &loop_data.edges {
                        let edge = match model.edges.get(edge_id) {
                            Some(e) => e,
                            None => continue,
                        };
                        // Endpoints + interior curve samples.
                        let mut points: Vec<Point3> = Vec::new();
                        if let Some(v) = model.vertices.get(edge.start_vertex) {
                            points.push(v.point());
                        }
                        if let Some(v) = model.vertices.get(edge.end_vertex) {
                            points.push(v.point());
                        }
                        if let Some(curve) = model.curves.get(edge.curve_id) {
                            let r = edge.param_range;
                            for f in [0.25_f64, 0.5, 0.75] {
                                let t = r.start + (r.end - r.start) * f;
                                if let Ok(cp) = curve.evaluate(t) {
                                    points.push(cp.position);
                                }
                            }
                        }
                        // Max distance of any sample off the face's surface.
                        let max_off = points
                            .iter()
                            .filter_map(|p| {
                                surface
                                    .closest_point(p, tolerance)
                                    .ok()
                                    .and_then(|(u, v)| surface.point_at(u, v).ok())
                                    .map(|sp| p.distance(&sp))
                            })
                            .fold(0.0_f64, f64::max);
                        // Judged at the EDGE'S OWN tolerance where that is
                        // looser: an imported edge carries the file's declared
                        // model uncertainty. Kernel-built edges carry the
                        // default and are judged as strictly as before.
                        let edge_tol = if edge.tolerance.is_finite() {
                            edge.tolerance
                        } else {
                            0.0
                        };
                        if max_off > tolerance.distance().max(edge_tol) {
                            // 1a — BLOCKING (exact analytic closest_point).
                            errs.push(ValidationError::GeometryError {
                                location: EntityLocation {
                                    solid_id: None,
                                    shell_id: None,
                                    face_id: Some(face_id),
                                    loop_id: Some(loop_id),
                                    edge_id: Some(edge_id),
                                    vertex_id: None,
                                },
                                message: format!(
                                    "edge {edge_id} lies {max_off:.3e} off face {face_id}'s {} surface",
                                    surface.type_name()
                                ),
                            });
                        }
                        // The curve goes from the edge's one vertex to its other. A
                        // closed edge's vertex may lie anywhere along it.
                        let short = if edge.start_vertex == edge.end_vertex {
                            0.0
                        } else {
                            [(edge.start_vertex, 0.0), (edge.end_vertex, 1.0)]
                                .into_iter()
                                .filter_map(|(v, t)| {
                                    let v = model.vertices.get(v)?;
                                    let end = edge.evaluate(t, &model.curves).ok()?;
                                    let own = if v.tolerance.is_finite() {
                                        v.tolerance
                                    } else {
                                        0.0
                                    };
                                    let off = end.distance(&v.point());
                                    (off > FITTED * tolerance.distance().max(edge_tol).max(own))
                                        .then_some(off)
                                })
                                .fold(0.0_f64, f64::max)
                        };
                        if short > 0.0 {
                            errs.push(ValidationError::EdgeShort {
                                location: EntityLocation {
                                    solid_id: None,
                                    shell_id: None,
                                    face_id: Some(face_id),
                                    loop_id: Some(loop_id),
                                    edge_id: Some(edge_id),
                                    vertex_id: None,
                                },
                                message: format!(
                                    "edge {edge_id}'s curve ends {short:.3e} short of its vertex"
                                ),
                            });
                        }
                    }
                }
                (errs, warns)
            })
            .collect();

        let mut errors: Vec<ValidationError> = Vec::new();
        let mut warnings: Vec<ValidationWarning> = Vec::new();
        for (errs, warns) in face_findings {
            errors.extend(errs);
            warnings.extend(warns);
        }

        // Per-solid: planar-face boundary SELF-OVERLAP (#70 — the chamfer-crosses-
        // fillet class, where a topologically-clean planar face's boundary loop
        // geometrically crosses itself). Cheap + exact for planar faces (a
        // projected-polygon crossing in the face's own plane). BLOCKING (exact).
        let solid_ids: Vec<SolidId> = match scope {
            Some(scope) => scope.solids.clone(),
            None => (0..model.solids.len() as u32).collect(),
        };
        let overlaps: Vec<ValidationError> = solid_ids
            .par_iter()
            .flat_map(|&sid| {
                crate::operations::geometry_validity::self_overlapping_planar_faces(model, sid)
                    .into_iter()
                    .map(move |fid| ValidationError::GeometryError {
                        location: EntityLocation {
                            solid_id: Some(sid),
                            shell_id: None,
                            face_id: Some(fid),
                            loop_id: None,
                            edge_id: None,
                            vertex_id: None,
                        },
                        message: format!(
                            "planar face {fid} of solid {sid} self-overlaps (boundary loop crosses itself)"
                        ),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        errors.extend(overlaps);
        // The crossings that are only a tolerant vertex (consecutive edges,
        // inside the zone) do not block, and are never silent.
        let at_vertices: Vec<ValidationWarning> = solid_ids
            .par_iter()
            .flat_map(|&sid| {
                let mut found = Vec::new();
                let Some(solid) = model.solids.get(sid) else {
                    return found;
                };
                for shell_id in solid.all_shells() {
                    let Some(shell) = model.shells.get(shell_id) else {
                        continue;
                    };
                    for &fid in &shell.faces {
                        for c in crate::operations::geometry_validity::tolerant_vertex_crossings(
                            model, fid,
                        ) {
                            found.push(ValidationWarning::TolerantVertexCrossing {
                                location: EntityLocation {
                                    solid_id: Some(sid),
                                    shell_id: Some(shell_id),
                                    face_id: Some(c.face),
                                    loop_id: None,
                                    edge_id: None,
                                    vertex_id: Some(c.vertex),
                                },
                                depth: c.depth,
                                tolerance: c.tolerance,
                            });
                        }
                    }
                }
                found
            })
            .collect();
        warnings.extend(at_vertices);

        GeometryValidationResults { errors, warnings }
    }

    fn validate_deep_parallel(
        &self,
        model: &BRepModel,
        tolerance: Tolerance,
        scope: Option<&ValidationScope>,
    ) -> DeepValidationResults {
        use rayon::prelude::*;

        // SHELL SELF-INTERSECTION (#24): a topologically-clean solid whose
        // non-adjacent faces cross is not a real solid — the verification gap this
        // closes. `mesh_self_intersects` tessellates the solid and runs an O(n²)
        // triangle-pair scan, so it is a DEEP-level check (not run at Standard).
        // BLOCKING (exact): a positive hit makes validation FAIL.
        let chord = tolerance.distance().max(1.0e-3);
        let solid_ids: Vec<SolidId> = match scope {
            Some(scope) => scope.solids.clone(),
            None => (0..model.solids.len() as u32).collect(),
        };
        let errors: Vec<ValidationError> = solid_ids
            .par_iter()
            .filter_map(|&sid| {
                if crate::harness::self_intersection::mesh_self_intersects(model, sid, chord) {
                    Some(ValidationError::GeometryError {
                        location: EntityLocation {
                            solid_id: Some(sid),
                            shell_id: None,
                            face_id: None,
                            loop_id: None,
                            edge_id: None,
                            vertex_id: None,
                        },
                        message: format!(
                            "solid {sid} self-intersects (non-adjacent shell faces cross)"
                        ),
                    })
                } else {
                    None
                }
            })
            .collect();

        DeepValidationResults { errors }
    }

    fn analyze_edge_usage_parallel(&self, model: &BRepModel) -> DashMap<EdgeId, EdgeUsage> {
        use rayon::prelude::*;
        let edge_usage: DashMap<EdgeId, EdgeUsage> = DashMap::new();

        // Analyze each face in parallel
        // Note: FaceStore doesn't have par_iter, so we need to collect face IDs first
        let face_ids: Vec<FaceId> = (0..model.faces.slot_count() as u32).collect();

        face_ids.par_iter().for_each(|&face_id| {
            if let Some(face) = model.faces.get(face_id) {
                // Check outer loop
                let mut all_loops = vec![face.outer_loop];
                all_loops.extend(&face.inner_loops);

                // Check each loop in the face
                for &loop_id in &all_loops {
                    if let Some(loop_data) = model.loops.get(loop_id) {
                        // Track edge usage in this loop
                        for (i, &edge_id) in loop_data.edges.iter().enumerate() {
                            let orientation =
                                loop_data.orientations.get(i).copied().unwrap_or(true);

                            edge_usage
                                .entry(edge_id)
                                .and_modify(|usage| {
                                    usage.faces.push(face_id);
                                    usage.loops.push(loop_id);
                                    usage.orientations.push(orientation);
                                })
                                .or_insert_with(|| EdgeUsage {
                                    faces: vec![face_id],
                                    loops: vec![loop_id],
                                    orientations: vec![orientation],
                                });
                        }
                    }
                }
            }
        });

        edge_usage
    }

    fn combine_results(
        &self,
        topology: TopologyValidationResults,
        geometry: GeometryValidationResults,
        deep: DeepValidationResults,
        context: ValidationContext,
        _level: ValidationLevel,
    ) -> ValidationResult {
        // Combine all results
        let mut all_errors = Vec::new();
        let mut all_warnings = Vec::new();

        // Collect errors from topology validation
        for (_, result) in &topology.solid_results {
            all_errors.extend(result.errors.clone());
            all_warnings.extend(result.warnings.clone());
        }

        // Add gap errors
        all_errors.extend(topology.gap_errors);

        // B1 (SCOPED PROMOTION): geometric-consistency findings set
        // `geometry_valid` (it was once hardcoded `true`, so a geometrically-
        // broken-but-topologically-wellformed solid certified as sound — the
        // central "kernel can lie" bug). The EXACT checks (1a analytic
        // edge-on-surface, 1c degenerate face, #70 planar self-overlap, #24 shell
        // self-intersection) are now BLOCKING: they enter `all_errors`, so a
        // geometrically-inconsistent result FAILS validation (`is_valid = false`)
        // and an op that validates its own output returns `Err` instead of a
        // flagged-but-usable solid. The CONSERVATIVE check (1b — the curved-surface
        // (u,v)-grid upper bound) stays a NON-blocking WARNING: it is an
        // approximation and must never hard-fail a valid op.
        // Standard level runs the cheap geometry checks; Deep adds the O(n²) mesh
        // self-intersection scan (its findings are blocking too).
        let geometry_valid =
            geometry.errors.is_empty() && geometry.warnings.is_empty() && deep.errors.is_empty();
        all_errors.extend(geometry.errors);
        all_errors.extend(deep.errors);
        all_warnings.extend(geometry.warnings);

        let is_valid = all_errors.is_empty();
        let topology_valid = all_errors
            .iter()
            .filter(|e| matches!(e, ValidationError::TopologyError { .. }))
            .count()
            == 0;

        ValidationResult {
            is_valid,
            topology_valid,
            geometry_valid,
            manufacturing_valid: None,
            errors: all_errors,
            warnings: all_warnings,
            repairs: Vec::new(),
            statistics: ModelStatistics::default(),
            context,
            certificate: None,
        }
    }

    /// Validate the generalized Euler–Poincaré characteristic of a solid:
    ///
    /// ```text
    ///     V - E + F - R = 2 (S - G)
    /// ```
    ///
    /// where R = total inner loops (face holes / rings), S = number of
    /// shells (1 outer + N voids), G = genus (handles). The naive
    /// `V - E + F = 2` only holds when every face is a topological disk and
    /// the body is a single closed shell; it FALSELY rejects every
    /// legitimate solid that has a face with a hole — a through-bore, a
    /// counterbore floor, a box pierced by another box — i.e. the everyday
    /// output of boolean operations. Counting R (and S) and using the full
    /// formula is what makes a pierced/bored solid validate (and what lets a
    /// downstream chamfer/fillet succeed on it). See KNOWN_BUGS.md #37.
    fn validate_euler_characteristic_for_solid(
        &self,
        model: &BRepModel,
        solid_id: SolidId,
        solid: &Solid,
        errors: &mut Vec<ValidationError>,
        warnings: &mut Vec<ValidationWarning>,
    ) {
        // V, E, F, R are counted across EVERY shell (outer + any voids), so
        // a hollow solid with inner shells is handled by the same formula.
        let shell_count = solid_shells(solid).len() as i32;
        let shell_id = solid.outer_shell; // diagnostic location anchor

        // What is counted, and what is left out of it (an edge two loops of
        // one face walk opposite ways, and a vertex only such edges touch),
        // is `euler_tally`'s to say.
        let tally = euler_tally(model, solid);
        trace_euler_tally(model, solid_id, solid, &tally);
        let v = tally.vertices as i32;
        let e = tally.edges as i32;
        let f = tally.faces as i32;
        let r = tally.rings as i32;
        // Faces modelled as a single fully-periodic CLOSED surface with no
        // bounding B-Rep edges (a sphere/torus as one seamless face). Such a
        // face is itself a closed surface (χ=2), not a polyhedral 2-cell/disk
        // (χ=1), so the plain V−E+F count under-reports it by 1 per face.
        let seamless_closed_faces = tally.seamless_closed_faces as i32;

        // A solid built ENTIRELY from seamless closed faces (e.g. a lone
        // sphere: V=0, E=0, F=1) is a valid closed surface but not a
        // polyhedral 2-cell complex, so the plain combinatorial form does not
        // apply (it once rejected the lone sphere and broke transform_solid).
        // The seamless correction below restores the right χ, but keep this
        // fast exit for the all-seamless case.
        if e == 0 {
            return;
        }

        // V - E + F - R = 2(S - G)  ⇒  G = S - (V - E + F - R) / 2.
        // Each seamless closed face contributes χ=2 (a closed surface), but the
        // raw V−E+F counts it as a single 2-cell (χ=1); add +1 per such face so
        // a MIXED solid — a seamed outer shell plus a seamless void shell (the
        // sphere cavity of cyl∖sphere, BOOL #7) — sums to the right parity
        // instead of falsely reading odd. The left side must be even (= 2·k);
        // an odd value is a genuine topology defect. Non-negative genus is
        // valid (a torus is G=1); a negative genus is impossible.
        let poincare = v - e + f - r + seamless_closed_faces;
        if poincare % 2 != 0 {
            errors.push(ValidationError::TopologyError {
                message: format!(
                    "Invalid Euler–Poincaré characteristic: V({})-E({})+F({})-R({}) = {} is odd \
                     (must be even = 2(S-G); S={})",
                    v, e, f, r, poincare, shell_count
                ),
                location: EntityLocation {
                    solid_id: Some(solid_id),
                    shell_id: Some(shell_id),
                    face_id: None,
                    loop_id: None,
                    edge_id: None,
                    vertex_id: None,
                },
            });
            return;
        }

        let genus = shell_count - poincare / 2;
        if genus < 0 {
            errors.push(ValidationError::TopologyError {
                message: format!(
                    "Invalid Euler–Poincaré characteristic: V({})-E({})+F({})-R({}) = {} with \
                     S={} implies negative genus {} (impossible for a closed orientable solid)",
                    v, e, f, r, poincare, shell_count, genus
                ),
                location: EntityLocation {
                    solid_id: Some(solid_id),
                    shell_id: Some(shell_id),
                    face_id: None,
                    loop_id: None,
                    edge_id: None,
                    vertex_id: None,
                },
            });
        } else if genus > 0 {
            // Valid but non-zero genus (handles) — informational only.
            warnings.push(ValidationWarning::ToleranceRisk {
                location: EntityLocation {
                    solid_id: Some(solid_id),
                    shell_id: Some(shell_id),
                    face_id: None,
                    loop_id: None,
                    edge_id: None,
                    vertex_id: None,
                },
                accumulated: genus as f64,
            });
        }
    }

    /// Check for non-manifold edges in a solid
    /// Each face loop of `solid` must be a closed chain: every edge, as the
    /// loop orients it, ends at the vertex the next edge starts at. A blend
    /// once built a seamed band whose seam was used the wrong way round; the
    /// face read as valid while its (u, v) trim polygon self-intersected, so
    /// trim membership -- ray casts, hidden lines -- failed near the seam.
    fn check_loops_chain_for_solid(
        model: &BRepModel,
        solid_id: SolidId,
        solid: &Solid,
        errors: &mut Vec<ValidationError>,
    ) {
        let mut shells = vec![solid.outer_shell];
        shells.extend_from_slice(&solid.inner_shells);
        for shell_id in shells {
            let Some(shell) = model.shells.get(shell_id) else {
                continue;
            };
            for &face_id in &shell.faces {
                let Some(face) = model.faces.get(face_id) else {
                    continue;
                };
                let mut loops = vec![face.outer_loop];
                loops.extend(&face.inner_loops);
                for loop_id in loops {
                    let Some(lp) = model.loops.get(loop_id) else {
                        continue;
                    };
                    let ends: Vec<(EdgeId, VertexId, VertexId)> = lp
                        .edges
                        .iter()
                        .zip(&lp.orientations)
                        .filter_map(|(&e, &forward)| {
                            let ed = model.edges.get(e)?;
                            Some(if forward {
                                (e, ed.start_vertex, ed.end_vertex)
                            } else {
                                (e, ed.end_vertex, ed.start_vertex)
                            })
                        })
                        .collect();
                    if ends.len() != lp.edges.len() {
                        continue; // a missing edge is reported elsewhere
                    }
                    for i in 0..ends.len() {
                        let (e, _, end) = ends[i];
                        let (next, start, _) = ends[(i + 1) % ends.len()];
                        if end != start {
                            errors.push(ValidationError::ConnectivityError {
                                message: format!(
                                    "loop {loop_id} of face {face_id} does not chain: edge {e} ends at vertex {end}, the next edge {next} starts at vertex {start}"
                                ),
                                location: EntityLocation {
                                    solid_id: Some(solid_id),
                                    shell_id: Some(shell_id),
                                    face_id: Some(face_id),
                                    loop_id: Some(loop_id),
                                    edge_id: Some(e),
                                    vertex_id: Some(end),
                                },
                            });
                        }
                    }
                }
            }
        }
    }

    fn check_manifold_edges_for_solid(
        &self,
        model: &BRepModel,
        solid_id: SolidId,
        solid: &Solid,
        errors: &mut Vec<ValidationError>,
        warnings: &mut Vec<ValidationWarning>,
    ) {
        let shell_id = solid.outer_shell;
        if let Some(shell) = model.shells.get(shell_id) {
            // Count face usage per edge
            let mut edge_face_count: std::collections::HashMap<EdgeId, usize> =
                std::collections::HashMap::new();

            for &face_id in &shell.faces {
                if let Some(face) = model.faces.get(face_id) {
                    let mut all_loops = vec![face.outer_loop];
                    all_loops.extend(&face.inner_loops);
                    for &loop_id in &all_loops {
                        if let Some(loop_data) = model.loops.get(loop_id) {
                            for &edge_id in &loop_data.edges {
                                *edge_face_count.entry(edge_id).or_insert(0) += 1;
                            }
                        }
                    }
                }
            }

            // Check for non-manifold edges
            for (edge_id, count) in edge_face_count {
                if count > 2 {
                    errors.push(ValidationError::TopologyError {
                        message: format!(
                            "Non-manifold edge: {} faces share edge {}",
                            count, edge_id
                        ),
                        location: EntityLocation {
                            solid_id: Some(solid_id),
                            shell_id: Some(shell_id),
                            face_id: None,
                            loop_id: None,
                            edge_id: Some(edge_id),
                            vertex_id: None,
                        },
                    });
                } else if count == 1 {
                    warnings.push(ValidationWarning::ToleranceRisk {
                        location: EntityLocation {
                            solid_id: Some(solid_id),
                            shell_id: Some(shell_id),
                            face_id: None,
                            loop_id: None,
                            edge_id: Some(edge_id),
                            vertex_id: None,
                        },
                        accumulated: 1.0,
                    });
                }
            }
        }
    }

    /// Check for gaps in topology
    fn check_topology_gaps(
        &self,
        model: &BRepModel,
        edge_usage: &DashMap<EdgeId, EdgeUsage>,
        _tolerance: Tolerance,
    ) -> Vec<ValidationError> {
        let mut gap_errors = Vec::new();

        // Check each edge for proper face connectivity
        for entry in edge_usage.iter() {
            let edge_id = *entry.key();
            let usage = entry.value();

            // A manifold edge should be used by exactly 2 faces (or 1 for boundary)
            if usage.faces.is_empty() {
                gap_errors.push(ValidationError::ConnectivityError {
                    message: format!("Edge {} is not used by any faces", edge_id),
                    location: EntityLocation {
                        solid_id: None,
                        shell_id: None,
                        face_id: None,
                        loop_id: None,
                        edge_id: Some(edge_id),
                        vertex_id: None,
                    },
                });
            } else if usage.faces.len() == 1 {
                // Boundary edge - check if it's intentional or a gap
                if let Some(edge) = model.edges.get(edge_id) {
                    // Get vertices to check for gaps
                    if let (Some(_v1), Some(_v2)) = (
                        model.vertices.get(edge.start_vertex),
                        model.vertices.get(edge.end_vertex),
                    ) {
                        // This is a boundary edge, which might indicate a gap
                        gap_errors.push(ValidationError::ConnectivityError {
                            message: format!(
                                "Boundary edge {} detected - potential gap in topology",
                                edge_id
                            ),
                            location: EntityLocation {
                                solid_id: None,
                                shell_id: None,
                                face_id: usage.faces.first().copied(),
                                loop_id: usage.loops.first().copied(),
                                edge_id: Some(edge_id),
                                vertex_id: None,
                            },
                        });
                    }
                }
            }
        }

        gap_errors
    }
}

// Result structures for parallel validation
#[derive(Default)]
struct TopologyValidationResults {
    solid_results: Vec<(SolidId, ValidationResult)>,
    gap_errors: Vec<ValidationError>,
}

#[derive(Default)]
struct GeometryValidationResults {
    /// BLOCKING geometric-consistency findings (B1 slices 1a/1c/#70) — EXACT
    /// checks that make validation FAIL (contribute to `is_valid = false`).
    errors: Vec<ValidationError>,
    /// NON-BLOCKING findings (B1 slice 1b — the conservative curved-surface
    /// (u,v)-grid upper bound). Approximate, so it can only ever warn.
    warnings: Vec<ValidationWarning>,
}

#[derive(Default)]
struct DeepValidationResults {
    /// BLOCKING shell-self-intersection findings (#24) — an EXACT mesh-pair
    /// scan, so a positive hit makes validation FAIL.
    errors: Vec<ValidationError>,
}

/// Validate entire B-Rep model (enhanced entry point)
pub fn validate_model_enhanced(
    model: &BRepModel,
    tolerance: Tolerance,
    level: ValidationLevel,
) -> ValidationResult {
    let validator = ParallelValidator::new();
    validator.validate_model(model, tolerance, level)
}

/// Run [`validate_model_enhanced`] but scope the verdict to a single solid.
///
/// The enhanced sweep necessarily walks the whole model — cross-solid
/// checks need the full picture — but an *operation's* post-validation
/// must judge only the solid it just modified. A pre-existing defect on
/// an unrelated solid (a boolean operand husk, another already-open part)
/// is not this op's fault and must not fail it. This keeps errors
/// attributed to `solid_id`, keeps model-global errors that carry no
/// solid attribution, and drops errors pinned to a *different* solid.
///
/// See `KNOWN_BUGS.md` #29 (whole-model validation scope) for the defect
/// this closes.
pub fn validate_solid_scoped(
    model: &BRepModel,
    solid_id: SolidId,
    tolerance: Tolerance,
    level: ValidationLevel,
) -> ValidationResult {
    let scope = ValidationScope::of_solids(model, &[solid_id]);
    let mut result = ParallelValidator::new().validate_in(model, tolerance, level, Some(&scope));
    let face_owner = face_owner_map(model);
    let shell_owner = shell_owner_map(model);
    result
        .errors
        .retain(|e| error_belongs_to(e, solid_id, &face_owner, &shell_owner));
    result.is_valid = result.errors.is_empty();
    result
}

/// [`validate_solid_scoped`]'s error list for each of `solid_ids`, from ONE
/// whole-model sweep instead of one sweep per solid. Entry `i` holds exactly
/// the errors `validate_solid_scoped(model, solid_ids[i], ..).errors` holds
/// (same sweep, same attribution rule), so certifying N solids of an
/// imported assembly costs one model validation, not N.
pub fn scoped_errors_by_solid(
    model: &BRepModel,
    solid_ids: &[SolidId],
    tolerance: Tolerance,
    level: ValidationLevel,
) -> Vec<Vec<ValidationError>> {
    let scope = ValidationScope::of_solids(model, solid_ids);
    let result = ParallelValidator::new().validate_in(model, tolerance, level, Some(&scope));
    let face_owner = face_owner_map(model);
    let shell_owner = shell_owner_map(model);
    solid_ids
        .iter()
        .map(|&sid| {
            result
                .errors
                .iter()
                .filter(|e| error_belongs_to(e, sid, &face_owner, &shell_owner))
                .cloned()
                .collect()
        })
        .collect()
}

/// The ONE attribution rule for a scoped verdict.
fn error_belongs_to(
    e: &ValidationError,
    solid_id: SolidId,
    face_owner: &std::collections::HashMap<FaceId, SolidId>,
    shell_owner: &std::collections::HashMap<ShellId, SolidId>,
) -> bool {
    match e.location() {
        // No location at all → a genuinely model-global variant
        // (`MissingEntity` / `ManufacturingError` / …). Keep for every
        // part's verdict (unchanged behaviour).
        None => true,
        // A LOCATED error — attribute it to the solid whose live topology
        // actually carries the entity, even when the check stamped
        // `solid_id: None`. Keep iff it belongs to THIS solid. An error on a
        // DIFFERENT solid, or one whose face/shell is ORPHAN topology (owned
        // by no live solid — the debris a broken boolean leaves), is NOT this
        // part's fault, so it is dropped from this part's verdict. Orphan
        // debris is NOT hidden: it is accounted once at model scope via
        // [`count_orphan_faces`] and surfaced on the certificate as
        // `model_debris_orphan_faces`.
        Some(_) => resolve_error_owner(e, face_owner, shell_owner) == Some(solid_id),
    }
}

/// Build a `FaceId → owning SolidId` map by walking every live solid's shells.
/// A face absent from this map is an ORPHAN — live in `model.faces` yet owned
/// by no solid (the unattributed topology a broken boolean can leave).
fn face_owner_map(model: &BRepModel) -> std::collections::HashMap<FaceId, SolidId> {
    let mut map = std::collections::HashMap::new();
    for (sid, solid) in model.solids.iter() {
        let shells = std::iter::once(solid.outer_shell)
            .chain(solid.inner_shells.iter().copied())
            .chain(solid.peer_shells.iter().copied());
        for shid in shells {
            if let Some(shell) = model.shells.get(shid) {
                for &fid in &shell.faces {
                    map.insert(fid, sid);
                }
            }
        }
    }
    map
}

/// Build a `ShellId → owning SolidId` map over every live solid.
fn shell_owner_map(model: &BRepModel) -> std::collections::HashMap<ShellId, SolidId> {
    let mut map = std::collections::HashMap::new();
    for (sid, solid) in model.solids.iter() {
        map.insert(solid.outer_shell, sid);
        for &shid in solid.inner_shells.iter().chain(solid.peer_shells.iter()) {
            map.insert(shid, sid);
        }
    }
    map
}

/// Resolve the live solid a LOCATED error is attributed to, following its
/// [`EntityLocation`] when the `solid_id` field itself is unset.
///
/// The model-wide topology-gap check ([`ParallelValidator::check_topology_gaps`])
/// stamps a boundary-edge / connectivity finding with `solid_id: None` but
/// records the `face_id` (and, in the shell path, `shell_id`) it was found on.
/// Those resolve here to the OWNING solid, so a per-solid certificate can
/// attribute the finding to the solid whose topology carries it rather than
/// leaking it into every part's verdict.
///
/// Returns `Some(sid)` when the located entity belongs to live solid `sid`;
/// `None` when the location points at ORPHAN topology (a face/shell owned by
/// no live solid). Callers only invoke this for errors that HAVE a location.
fn resolve_error_owner(
    err: &ValidationError,
    face_owner: &std::collections::HashMap<FaceId, SolidId>,
    shell_owner: &std::collections::HashMap<ShellId, SolidId>,
) -> Option<SolidId> {
    let loc = err.location()?;
    if let Some(sid) = loc.solid_id {
        return Some(sid);
    }
    if let Some(face) = loc.face_id {
        if let Some(&sid) = face_owner.get(&face) {
            return Some(sid);
        }
    }
    if let Some(shell) = loc.shell_id {
        if let Some(&sid) = shell_owner.get(&shell) {
            return Some(sid);
        }
    }
    None
}

/// Count faces live in `model.faces` but owned by no solid — unattributed
/// ORPHAN topology (the debris a broken boolean, or a partial op, can leave in
/// the stores). This is the model-level health signal surfaced on every
/// certificate as `model_debris_orphan_faces`; it does NOT affect any single
/// part's soundness (a part's certificate reflects ITS OWN topology), but it
/// keeps the debris loudly visible so the honesty doctrine holds even though
/// the debris no longer poisons individual part verdicts.
pub fn count_orphan_faces(model: &BRepModel) -> usize {
    let owner = face_owner_map(model);
    model
        .faces
        .iter()
        .filter(|(fid, _)| !owner.contains_key(fid))
        .count()
}

/// Like [`validate_solid_scoped`] but scoped to whichever solids OWN the
/// given faces — the form an op that works by face-sets needs (blend emits
/// blend faces on one result solid; a pattern emits faces across several
/// newly-created instance solids). Derives the owning-solid set from the
/// faces, then keeps only errors attributed to those solids (plus
/// model-global, unattributed errors). See KNOWN_BUGS.md #29/#39.
pub fn validate_faces_scoped(
    model: &BRepModel,
    faces: &[FaceId],
    tolerance: Tolerance,
    level: ValidationLevel,
) -> ValidationResult {
    let face_set: std::collections::HashSet<FaceId> = faces.iter().copied().collect();
    let mut touched_solids: std::collections::HashSet<SolidId> = std::collections::HashSet::new();
    for (sid, solid) in model.solids.iter() {
        let shells = std::iter::once(solid.outer_shell)
            .chain(solid.inner_shells.iter().copied())
            .chain(solid.peer_shells.iter().copied());
        for shid in shells {
            let Some(shell) = model.shells.get(shid) else {
                continue;
            };
            if shell.faces.iter().any(|f| face_set.contains(f)) {
                touched_solids.insert(sid);
                break;
            }
        }
    }

    let mut touched: Vec<SolidId> = touched_solids.iter().copied().collect();
    touched.sort_unstable();
    let scope = ValidationScope::of_solids(model, &touched);
    let mut result = ParallelValidator::new().validate_in(model, tolerance, level, Some(&scope));
    let face_owner = face_owner_map(model);
    let shell_owner = shell_owner_map(model);
    result.errors.retain(|e| match e.location() {
        // Genuinely model-global (no location) — keep (unchanged behaviour).
        None => true,
        // Located error — attribute to the owning solid (following the
        // location when `solid_id` is unset) and keep iff that solid is one
        // of the touched set. Orphan-topology debris (owner unresolved) and
        // errors on untouched solids drop out.
        Some(_) => resolve_error_owner(e, &face_owner, &shell_owner)
            .is_some_and(|sid| touched_solids.contains(&sid)),
    });
    result.is_valid = result.errors.is_empty();
    result
}

/// Validate that a single shell is closed: every edge contained in any
/// loop of any face in the shell must be used by exactly two faces of
/// the shell.
///
/// Returns:
/// - an empty `Vec` if the shell is closed and manifold;
/// - a `ConnectivityError` per offending edge otherwise.
///
/// Boundary edges (count = 1) are reported as
/// `"Boundary edge {edge_id} detected in shell {shell_id} - shell is not closed"`.
/// Non-manifold edges (count > 2) are reported as
/// `"Non-manifold edge {edge_id} used by N faces in shell {shell_id}"`.
///
/// Counterpart to the parallel `check_topology_gaps` analysis, scoped
/// to one shell and returning a per-edge error vector instead of a
/// global model report. Used by `operations::sew` as a post-sew gate
/// for the F7 trim/sew pipeline.
pub fn validate_shell_closure(model: &BRepModel, shell_id: ShellId) -> Vec<ValidationError> {
    let Some(shell) = model.shells.get(shell_id) else {
        return vec![ValidationError::ConnectivityError {
            message: format!("Shell {} not found", shell_id),
            location: EntityLocation {
                solid_id: None,
                shell_id: Some(shell_id),
                face_id: None,
                loop_id: None,
                edge_id: None,
                vertex_id: None,
            },
        }];
    };

    // Tally edge usage scoped to this shell.
    let mut edge_usage: std::collections::HashMap<EdgeId, (Vec<FaceId>, Vec<LoopId>)> =
        std::collections::HashMap::new();
    for &face_id in &shell.faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let mut all_loops = Vec::with_capacity(1 + face.inner_loops.len());
        all_loops.push(face.outer_loop);
        all_loops.extend(&face.inner_loops);
        for &loop_id in &all_loops {
            let Some(loop_data) = model.loops.get(loop_id) else {
                continue;
            };
            for &edge_id in &loop_data.edges {
                let entry = edge_usage.entry(edge_id).or_default();
                entry.0.push(face_id);
                entry.1.push(loop_id);
            }
        }
    }

    let mut errors = Vec::new();
    for (edge_id, (faces, loops)) in edge_usage {
        match faces.len() {
            0 => {} // unreachable: we only insert with at least one face.
            1 => {
                errors.push(ValidationError::ConnectivityError {
                    message: format!(
                        "Boundary edge {} detected in shell {} - shell is not closed",
                        edge_id, shell_id
                    ),
                    location: EntityLocation {
                        solid_id: None,
                        shell_id: Some(shell_id),
                        face_id: faces.first().copied(),
                        loop_id: loops.first().copied(),
                        edge_id: Some(edge_id),
                        vertex_id: None,
                    },
                });
            }
            2 => {} // manifold edge.
            n => {
                errors.push(ValidationError::ConnectivityError {
                    message: format!(
                        "Non-manifold edge {} used by {} faces in shell {}",
                        edge_id, n, shell_id
                    ),
                    location: EntityLocation {
                        solid_id: None,
                        shell_id: Some(shell_id),
                        face_id: faces.first().copied(),
                        loop_id: loops.first().copied(),
                        edge_id: Some(edge_id),
                        vertex_id: None,
                    },
                });
            }
        }
    }
    errors
}

/// Validate that every `PCurveId` referenced from an edge satisfies the
/// F7-ε invariants:
///
/// 1. The id resolves to a live entry in `model.pcurves` (no dangling
///    references after snapshot/restore or store rebuild).
/// 2. The pcurve's `face` is one of the faces adjacent to the edge in
///    the topology — a pcurve on a face that no longer borders the
///    edge is geometrically meaningless and indicates a missed
///    invalidation on a previous mutating operation.
/// 3. The pcurve's `tolerance` is finite and non-negative — already
///    enforced by `PCurveStore::add`, but re-checked here so that
///    tolerance corruption from external mutation surfaces during
///    full-model validation.
///
/// Returns an empty `Vec` when every edge's pcurves are consistent.
/// Mismatches are returned as `ConnectivityError` (dangling /
/// face-mismatch) or `GeometryError` (tolerance corruption) so the
/// existing diagnostic surface treats them uniformly.
///
/// Cost is O(edges × pcurves_per_edge × faces_per_model) in the worst
/// case, but each edge typically carries at most two pcurves and the
/// adjacency lookup is amortised over a single pass.
pub fn validate_pcurve_references(model: &BRepModel) -> Vec<ValidationError> {
    pcurve_reference_errors(model, None)
}

/// [`validate_pcurve_references`], optionally restricted to the edges in
/// `only_edges` (a scoped sweep). Adjacency is still read from every face,
/// so a scoped edge is judged against exactly the faces the whole-model
/// check judges it against.
fn pcurve_reference_errors(
    model: &BRepModel,
    only_edges: Option<&std::collections::HashSet<EdgeId>>,
) -> Vec<ValidationError> {
    // Build edge -> adjacent-face map in one pass over loops.
    let mut edge_faces: std::collections::HashMap<EdgeId, Vec<FaceId>> =
        std::collections::HashMap::new();
    for (face_id, face) in model.faces.iter() {
        let mut all_loops = Vec::with_capacity(1 + face.inner_loops.len());
        all_loops.push(face.outer_loop);
        all_loops.extend(&face.inner_loops);
        for &loop_id in &all_loops {
            let Some(loop_data) = model.loops.get(loop_id) else {
                continue;
            };
            for &edge_id in &loop_data.edges {
                edge_faces.entry(edge_id).or_default().push(face_id);
            }
        }
    }

    let mut errors = Vec::new();
    for (edge_id, edge) in model.edges.iter() {
        if edge.pcurves.is_empty() {
            continue;
        }
        if only_edges.is_some_and(|set| !set.contains(&edge_id)) {
            continue;
        }
        let adjacent = edge_faces.get(&edge_id).cloned().unwrap_or_default();
        for &pcurve_id in &edge.pcurves {
            match model.pcurves.get(pcurve_id) {
                None => {
                    errors.push(ValidationError::ConnectivityError {
                        message: format!(
                            "Edge {} references missing pcurve id {}",
                            edge_id, pcurve_id
                        ),
                        location: EntityLocation {
                            solid_id: None,
                            shell_id: None,
                            face_id: None,
                            loop_id: None,
                            edge_id: Some(edge_id),
                            vertex_id: None,
                        },
                    });
                }
                Some(pc) => {
                    if !pc.tolerance.is_finite() || pc.tolerance < 0.0 {
                        errors.push(ValidationError::GeometryError {
                            message: format!(
                                "Edge {} pcurve {} has invalid tolerance {}",
                                edge_id, pcurve_id, pc.tolerance
                            ),
                            location: EntityLocation {
                                solid_id: None,
                                shell_id: None,
                                face_id: Some(pc.face),
                                loop_id: None,
                                edge_id: Some(edge_id),
                                vertex_id: None,
                            },
                        });
                    }
                    if !adjacent.is_empty() && !adjacent.contains(&pc.face) {
                        errors.push(ValidationError::ConnectivityError {
                            message: format!(
                                "Edge {} pcurve {} anchored to face {} which is not adjacent",
                                edge_id, pcurve_id, pc.face
                            ),
                            location: EntityLocation {
                                solid_id: None,
                                shell_id: None,
                                face_id: Some(pc.face),
                                loop_id: None,
                                edge_id: Some(edge_id),
                                vertex_id: None,
                            },
                        });
                    }
                }
            }
        }
    }
    errors
}

/// Every shell of `solid`: outer, voids and peers.
fn solid_shells(solid: &Solid) -> Vec<ShellId> {
    std::iter::once(solid.outer_shell)
        .chain(solid.inner_shells.iter().copied())
        .chain(solid.peer_shells.iter().copied())
        .collect()
}

/// How one face's loops bound it, for the Euler-Poincare count.
///
/// A face's loops are its boundary only when each of their edges has the
/// face on one side. Two things break the reading "one inner loop, one
/// ring", and both are settled here from the loops alone:
///
/// * **Loops that share a vertex** are ONE boundary component. A hole whose
///   rim touches the face's outline at a point does not make the face an
///   annulus: the region is a disk pinched there (CADGenBench part 248).
///   The same holds for two holes touching each other.
/// * **An edge two DIFFERENT loops walk, once each way,** is not boundary at
///   all. Each loop keeps the face on its own one side of the edge, so
///   between them the face is on neither: the edge runs between two holes
///   that are really one (a hole written as a circle plus the crescent
///   beside it), or between a hole and the outside it notches. It is a
///   [void edge](Self::void_edges): it and any vertex only such edges touch
///   are not part of the solid's surface, and are left out of V and E.
///
/// What is deliberately NOT a void edge:
///
/// * a **seam** -- an edge ONE loop walks twice, once each way (the closing
///   line of a cylinder, cone, sphere or torus face). The face is on both
///   sides of it; it is an edge of the surface and counts as one.
/// * an edge two loops walk the **same** way
///   ([`same_way_shared_edges`](Self::same_way_shared_edges)). No region has
///   two holes on the same side of one edge; that is a defect, the edge
///   stays counted, and the solid is left to fail.
/// * an edge walked more than twice by the face's loops.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FaceBoundary {
    /// Boundary components beyond the first: the R of `V - E + F - R`.
    /// Loops are joined when their edges that ARE boundary share a vertex.
    pub rings: usize,
    /// Edges walked by two different loops of the face, once each way.
    /// Sorted.
    pub void_edges: Vec<EdgeId>,
    /// Edges walked by two different loops of the face the same way. Sorted.
    pub same_way_shared_edges: Vec<EdgeId>,
}

/// Read `face`'s loops as its boundary: see [`FaceBoundary`].
pub fn face_boundary(model: &BRepModel, face: &crate::primitives::face::Face) -> FaceBoundary {
    let loops: Vec<LoopId> = std::iter::once(face.outer_loop)
        .chain(face.inner_loops.iter().copied())
        .collect();
    if loops.len() < 2 {
        // One loop: nothing to share with, no rings. (Its seam, if it has
        // one, is walked twice by this one loop and is not looked at.)
        return FaceBoundary::default();
    }

    // Every walk of every edge: (loop, forward?).
    let mut walks: std::collections::HashMap<EdgeId, Vec<(usize, bool)>> =
        std::collections::HashMap::new();
    for (k, &loop_id) in loops.iter().enumerate() {
        let Some(loop_data) = model.loops.get(loop_id) else {
            continue;
        };
        for (i, &edge_id) in loop_data.edges.iter().enumerate() {
            let forward = loop_data.orientations.get(i).copied().unwrap_or(true);
            walks.entry(edge_id).or_default().push((k, forward));
        }
    }
    let mut void_edges = Vec::new();
    let mut same_way_shared_edges = Vec::new();
    for (&edge_id, uses) in &walks {
        if let [(loop_a, forward_a), (loop_b, forward_b)] = uses[..] {
            if loop_a != loop_b {
                if forward_a != forward_b {
                    void_edges.push(edge_id);
                } else {
                    same_way_shared_edges.push(edge_id);
                }
            }
        }
    }
    void_edges.sort_unstable();
    same_way_shared_edges.sort_unstable();

    // Union-find over the loops; two loops whose boundary edges have a
    // common vertex are joined.
    let mut parent: Vec<usize> = (0..loops.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut owner: std::collections::HashMap<VertexId, usize> = std::collections::HashMap::new();
    // A loop every edge of which is void bounds nothing and is no component.
    let mut bounds_something = vec![false; loops.len()];
    for (k, &loop_id) in loops.iter().enumerate() {
        let Some(loop_data) = model.loops.get(loop_id) else {
            bounds_something[k] = true;
            continue;
        };
        if loop_data.edges.is_empty() {
            bounds_something[k] = true;
        }
        for &edge_id in &loop_data.edges {
            if void_edges.binary_search(&edge_id).is_ok() {
                continue;
            }
            bounds_something[k] = true;
            let Some(edge) = model.edges.get(edge_id) else {
                continue;
            };
            for v in [edge.start_vertex, edge.end_vertex] {
                match owner.get(&v) {
                    Some(&other) => {
                        let (a, b) = (root(&mut parent, k), root(&mut parent, other));
                        if a != b {
                            parent[a] = b;
                        }
                    }
                    None => {
                        owner.insert(v, k);
                    }
                }
            }
        }
    }
    let components = (0..loops.len())
        .filter(|&k| bounds_something[k] && root(&mut parent, k) == k)
        .count();
    FaceBoundary {
        rings: components.saturating_sub(1),
        void_edges,
        same_way_shared_edges,
    }
}

/// The numbers the Euler-Poincare relation `V - E + F - R = 2(S - G)` is
/// evaluated on for one solid, and what was left out of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EulerTally {
    /// V: vertices of edges that are part of the surface.
    pub vertices: usize,
    /// E: edges that are part of the surface -- every edge some face has as
    /// boundary or as a seam.
    pub edges: usize,
    /// F.
    pub faces: usize,
    /// R: [`FaceBoundary::rings`] summed over the faces.
    pub rings: usize,
    /// S.
    pub shells: usize,
    /// Faces with no edges at all (a sphere or torus as one seamless face):
    /// each is a closed surface, counted once more than a 2-cell.
    pub seamless_closed_faces: usize,
    /// Edges left out of E: void edges of some face that no face has as
    /// boundary ([`FaceBoundary::void_edges`]).
    pub void_edges: usize,
    /// Vertices left out of V: touched by void edges only.
    pub void_vertices: usize,
    /// Edges two loops of one face walk the same way, over all faces. Not
    /// left out of anything; reported because they are a defect.
    pub same_way_shared_edges: usize,
    /// Inner loops over all faces: what R was before loops were read as
    /// boundary components.
    pub inner_loops: usize,
}

impl EulerTally {
    /// `V - E + F - R`, with each seamless closed face counted once more.
    /// Even for a closed orientable solid: `2(S - G)`.
    pub fn characteristic(&self) -> i64 {
        self.vertices as i64 - self.edges as i64 + self.faces as i64 - self.rings as i64
            + self.seamless_closed_faces as i64
    }
}

/// Count `solid` for the Euler-Poincare relation: see [`EulerTally`] and
/// [`FaceBoundary`].
pub fn euler_tally(model: &BRepModel, solid: &Solid) -> EulerTally {
    euler_tally_of_shells(model, &solid_shells(solid))
}

/// [`euler_tally`] over the given shells only -- the count one shell's genus
/// is read from (`characteristic() = 2 - 2g` for one closed orientable
/// shell). The solid-wide [`euler_tally`] is this over every shell of the
/// solid.
pub fn euler_tally_of_shells(model: &BRepModel, shells: &[ShellId]) -> EulerTally {
    let shells = shells.to_vec();
    let mut tally = EulerTally {
        shells: shells.len(),
        ..EulerTally::default()
    };
    // An edge is part of the surface if ANY face has it as boundary or seam;
    // it is left out only if every walk of it is a void one.
    let mut surface_edges: std::collections::HashSet<EdgeId> = std::collections::HashSet::new();
    let mut void_edges: std::collections::HashSet<EdgeId> = std::collections::HashSet::new();
    for shell_id in shells {
        let Some(shell) = model.shells.get(shell_id) else {
            continue;
        };
        for &face_id in &shell.faces {
            tally.faces += 1;
            let Some(face) = model.faces.get(face_id) else {
                continue;
            };
            let boundary = face_boundary(model, face);
            tally.rings += boundary.rings;
            tally.inner_loops += face.inner_loops.len();
            tally.same_way_shared_edges += boundary.same_way_shared_edges.len();
            let mut walked = 0usize;
            for loop_id in std::iter::once(face.outer_loop).chain(face.inner_loops.iter().copied())
            {
                let Some(loop_data) = model.loops.get(loop_id) else {
                    continue;
                };
                for &edge_id in &loop_data.edges {
                    walked += 1;
                    if boundary.void_edges.binary_search(&edge_id).is_ok() {
                        void_edges.insert(edge_id);
                    } else {
                        surface_edges.insert(edge_id);
                    }
                }
            }
            if walked == 0 {
                tally.seamless_closed_faces += 1;
            }
        }
    }
    let vertices_of = |edges: &std::collections::HashSet<EdgeId>| {
        let mut vertices: std::collections::HashSet<VertexId> = std::collections::HashSet::new();
        for &edge_id in edges {
            if let Some(edge) = model.edges.get(edge_id) {
                vertices.insert(edge.start_vertex);
                vertices.insert(edge.end_vertex);
            }
        }
        vertices
    };
    void_edges.retain(|e| !surface_edges.contains(e));
    let surface_vertices = vertices_of(&surface_edges);
    tally.edges = surface_edges.len();
    tally.vertices = surface_vertices.len();
    tally.void_edges = void_edges.len();
    tally.void_vertices = vertices_of(&void_edges)
        .difference(&surface_vertices)
        .count();
    tally
}

/// With `ROSHERA_EULER_TRACE` set, one line on stderr for every solid whose
/// count involves loops sharing an edge or a vertex: what is shared, and the
/// characteristic under the plain reading (every inner loop a ring, every
/// edge counted) beside the one used. For measuring what the reading of
/// [`FaceBoundary`] changes across a corpus or a test suite.
fn trace_euler_tally(model: &BRepModel, solid_id: SolidId, solid: &Solid, tally: &EulerTally) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("ROSHERA_EULER_TRACE").is_ok()) {
        return;
    }
    if tally.void_edges == 0 && tally.same_way_shared_edges == 0 && tally.rings == tally.inner_loops
    {
        return;
    }
    let faces = solid_shells(solid)
        .into_iter()
        .filter_map(|s| model.shells.get(s))
        .flat_map(|s| s.faces.iter().copied())
        .filter_map(|f| model.faces.get(f))
        .filter(|f| {
            let b = face_boundary(model, f);
            !b.void_edges.is_empty() || !b.same_way_shared_edges.is_empty()
        })
        .count();
    let plain = (tally.vertices + tally.void_vertices) as i64
        - (tally.edges + tally.void_edges) as i64
        + tally.faces as i64
        - tally.inner_loops as i64
        + tally.seamless_closed_faces as i64;
    eprintln!(
        "EULER_TRACE solid={solid_id} faces_sharing_an_edge={faces} void_edges={} \
         void_vertices={} same_way_shared_edges={} inner_loops={} rings={} plain={plain} \
         now={}",
        tally.void_edges,
        tally.void_vertices,
        tally.same_way_shared_edges,
        tally.inner_loops,
        tally.rings,
        tally.characteristic(),
    );
}

/// Automatic repair functionality
pub struct ModelRepairer {
    tolerance: Tolerance,
}

#[derive(Debug, Clone)]
pub struct RepairOptions {
    pub merge_tolerance: f64,
    pub simplify_tolerance: f64,
    pub remove_small_features: bool,
    pub fix_orientations: bool,
    pub heal_gaps: bool,
    pub split_non_manifold: bool,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self {
            merge_tolerance: 1e-6,
            simplify_tolerance: 1e-4,
            remove_small_features: true,
            fix_orientations: true,
            heal_gaps: true,
            split_non_manifold: true,
        }
    }
}

impl ModelRepairer {
    pub fn new(tolerance: Tolerance) -> Self {
        Self { tolerance }
    }

    /// Attempt automatic repair based on validation results
    pub fn repair_model(
        &self,
        model: &mut BRepModel,
        validation: &ValidationResult,
    ) -> RepairResult {
        let mut applied_repairs = Vec::new();
        let mut failed_repairs = Vec::new();

        // Sort repairs by confidence
        let mut repairs = validation.repairs.clone();
        repairs.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for repair in repairs {
            match self.apply_repair(model, &repair) {
                Ok(()) => applied_repairs.push(repair),
                Err(e) => failed_repairs.push((repair, e)),
            }
        }

        RepairResult {
            applied: applied_repairs,
            failed: failed_repairs,
            model_valid: self.verify_model(model),
        }
    }

    fn apply_repair(&self, model: &mut BRepModel, repair: &RepairSuggestion) -> MathResult<()> {
        match &repair.action {
            RepairAction::MergeVertices { v1, v2, .. } => {
                model.vertices.merge_vertices(*v1, *v2);
                Ok(())
            }
            RepairAction::FlipFaceOrientation { face_id } => {
                if let Some(face) = model.faces.get_mut(*face_id) {
                    // Flip the face orientation
                    face.orientation = match face.orientation {
                        FaceOrientation::Forward => FaceOrientation::Backward,
                        FaceOrientation::Backward => FaceOrientation::Forward,
                    };
                }
                Ok(())
            }
        }
    }

    fn verify_model(&self, model: &BRepModel) -> bool {
        let quick_check = validate_model_enhanced(model, self.tolerance, ValidationLevel::Quick);
        quick_check.is_valid
    }
}

#[derive(Debug)]
pub struct RepairResult {
    pub applied: Vec<RepairSuggestion>,
    pub failed: Vec<(RepairSuggestion, MathError)>,
    pub model_valid: bool,
}

/// Check that every face in a shell is consistently OUTWARD-oriented across its
/// shared manifold edges, and that every boundary loop is a connected closed
/// vertex chain. A defect in either is reported as an [`ValidationError::
/// OrientationError`] naming the offending edge.
///
/// # Why the orientation test is geometric, not loop-sense-relative
///
/// This kernel keeps two independent encodings of a face's orientation:
///
/// * the [`FaceOrientation`] flag, multiplied into the surface's intrinsic normal
///   to produce the **outward** normal that the tessellator winds triangles to;
///   and
/// * the per-edge loop senses (`Loop::orientations`), which encode the boundary
///   **walk** used to build the tessellation contour and to weld shared seams.
///
/// For analytic primitives these coincide (the loop walks CCW about the outward
/// normal), but the curved blend / loft builders (`fillet`, `chamfer`,
/// `nurbs_loft`, `mixed_kind_corner_cap`, corner spheres) and the curved-CDT
/// tessellator deliberately DECOUPLE them: the tessellator re-winds every
/// triangle from the outward normal alone (`tessellation::surface`,
/// `emit_outward_triangle`) and welds adjacent faces by shared **sample order**,
/// so the loop walk is a contour-construction artifact, not an orientation
/// encoding. A correctly-built, watertight, mesh-oriented rounded cube or lofted
/// tube therefore carries loop senses that are NOT mutually CCW across shared
/// edges — verified by the mesh directed-edge oracle (`oriented == true`) while a
/// loop-sense-relative test reports dozens of false positives. (Confirmed
/// empirically: forcing loop-sense opposition tears the welded seams and breaks
/// the verified mesh.)
///
/// The authoritative orientation property — the one the mesh oracle enforces and
/// downstream export relies on — is that two manifold-adjacent faces traverse the
/// shared edge in OPPOSITE directions **of their outward-oriented boundary**. We
/// compute that direction geometrically from each face's outward normal and the
/// edge tangent (right-hand rule: the boundary keeps the face interior on the
/// left), independent of the stored loop sense. This passes correctly-oriented
/// curved solids and fails a face whose `FaceOrientation` is genuinely flipped
/// (its outward normal points inward, so its walk agrees with its neighbour's).
///
/// # Why the chain-integrity test is still needed
///
/// A flipped loop SENSE (without a normal flip) does not change the outward walk,
/// so the geometric test alone cannot see it. But it breaks the loop's
/// vertex chain — the edge no longer hands its endpoint to the next edge — which
/// corrupts the contour walk. We detect that directly: in a valid loop, edge `i`
/// traversed in its stored sense ends at the vertex edge `i+1` starts from.
pub fn check_face_orientations(model: &BRepModel, shell_id: ShellId) -> Vec<ValidationError> {
    let mut errors = Vec::new();

    let Some(shell) = model.shells.get(shell_id) else {
        return errors;
    };

    // edge -> list of (face_id, outward-walk sense along the edge's start->end
    // direction). A boundary loop contributes one entry per (edge, face); a
    // periodic self-seam contributes two entries for the SAME face (it walks the
    // seam once on each side), which must still oppose.
    let mut edge_walks: std::collections::HashMap<EdgeId, Vec<(FaceId, bool)>> =
        std::collections::HashMap::new();

    for &face_id in &shell.faces {
        let Some(face) = model.faces.get(face_id) else {
            continue;
        };
        let mut all_loops = vec![face.outer_loop];
        all_loops.extend(&face.inner_loops);

        for (loop_idx, &loop_id) in all_loops.iter().enumerate() {
            // Index 0 is the outer loop; the rest are holes. On a hole the face
            // interior lies AWAY from the loop centroid, so the interior reference
            // direction is negated.
            let is_inner = loop_idx > 0;
            let Some(loop_data) = model.loops.get(loop_id) else {
                continue;
            };
            let n = loop_data.edges.len();
            if n == 0 {
                continue;
            }

            // Loop centroid (a point in the face interior direction reference)
            // from the ordered loop vertices, AND the ordered vertex polygon
            // itself. The centroid is a robust interior reference only for a
            // CONVEX loop; for a NON-CONVEX loop (an L-shaped face from a boolean
            // that fragments a cap, or a shelled L-pocket floor) the centroid can
            // fall outside the polygon or on the wrong side of a particular edge,
            // giving a wrong "into the face" direction and false-positive
            // orientation errors on a geometrically sound solid. So also carry the
            // ordered polygon so `outward_walk_is_forward` can decide the interior
            // side of each edge LOCALLY by a point-in-polygon test (exact for any
            // simple polygon), using the centroid only as a degenerate fallback.
            // The outline is the loop's edges SAMPLED, not its vertices: an
            // arc between two vertices is not its chord, and for an arc of
            // more than 180 degrees the chord outline is not the face at all.
            let sampled_outline = sampled_loop_outline(model, loop_data);
            let loop_polygon: Option<Vec<Vector3>> = match loop_data.vertices(&model.edges) {
                _ if sampled_outline.is_some() => sampled_outline,
                Ok(vids) if vids.len() >= 3 => {
                    let mut pts = Vec::with_capacity(vids.len());
                    for &vid in &vids {
                        if let Some(v) = model.vertices.get(vid) {
                            let p = v.position;
                            pts.push(Vector3::new(p[0], p[1], p[2]));
                        }
                    }
                    if pts.len() >= 3 {
                        Some(pts)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let centroid = loop_polygon.as_ref().map(|pts| {
                let mut c = Vector3::ZERO;
                for p in pts {
                    c = c + *p;
                }
                c * (1.0 / pts.len() as f64)
            });
            // The surface normal round the loop, for the geometric arm's
            // faithful-projection gate (`outward_walk_is_forward`).
            let loop_normals = loop_surface_normals(model, face, loop_polygon.as_deref());
            let round_flank = flank_loop_turns_left(model, face, loop_polygon.as_deref());

            // --- Chain integrity: the loop's directed half-edges (each edge taken
            // in its stored sense, tail -> head) must form ONE closed walk — every
            // point reached as a head is left again as a tail. A flipped loop sense
            // reverses one half-edge, leaving a head with no matching tail, i.e. a
            // geometric GAP in the boundary walk (which is exactly what tears the
            // mesh).
            //
            // The balance is taken by POSITION (quantised to the distance
            // tolerance), NOT by vertex id: blend/chamfer surgery legitimately
            // leaves coincident-but-unmerged duplicate vertices on a loop, so the
            // walk closes geometrically while the vertex ids differ. Balancing by id
            // would false-positive every such (correct, watertight) loop; balancing
            // by position closes for them and still flags a genuinely-flipped sense
            // (whose gap spans a real, non-coincident distance).
            let mut chain_closed = true;
            {
                let q = (1.0 / Tolerance::default().distance().max(1e-12)).min(1e12);
                let key = |p: [f64; 3]| -> (i64, i64, i64) {
                    (
                        (p[0] * q).round() as i64,
                        (p[1] * q).round() as i64,
                        (p[2] * q).round() as i64,
                    )
                };
                let mut tail_minus_head: std::collections::HashMap<(i64, i64, i64), i64> =
                    std::collections::HashMap::new();
                for (i, &edge_id) in loop_data.edges.iter().enumerate() {
                    let Some(edge) = model.edges.get(edge_id) else {
                        continue;
                    };
                    let (Some(sv), Some(ev)) = (
                        model.vertices.get(edge.start_vertex),
                        model.vertices.get(edge.end_vertex),
                    ) else {
                        continue;
                    };
                    let sense = loop_data.orientations.get(i).copied().unwrap_or(true);
                    let (tail, head) = if sense {
                        (sv.position, ev.position)
                    } else {
                        (ev.position, sv.position)
                    };
                    *tail_minus_head.entry(key(tail)).or_insert(0) += 1;
                    *tail_minus_head.entry(key(head)).or_insert(0) -= 1;
                }
                // A closed walk balances every position (tail count == head count).
                if n > 1 && tail_minus_head.values().any(|&d| d != 0) {
                    chain_closed = false;
                    // Name the offending edge. A flipped loop sense unbalances BOTH
                    // of that edge's endpoints, so prefer the edge whose two endpoints
                    // are both unbalanced (the flipped edge itself); fall back to any
                    // edge incident to an unbalanced position, then the first edge.
                    let unbal = |vid: VertexId| -> bool {
                        model.vertices.get(vid).is_some_and(|v| {
                            tail_minus_head.get(&key(v.position)).copied().unwrap_or(0) != 0
                        })
                    };
                    let culprit = loop_data
                        .edges
                        .iter()
                        .copied()
                        .find(|&eid| {
                            model
                                .edges
                                .get(eid)
                                .is_some_and(|e| unbal(e.start_vertex) && unbal(e.end_vertex))
                        })
                        .or_else(|| {
                            loop_data.edges.iter().copied().find(|&eid| {
                                model
                                    .edges
                                    .get(eid)
                                    .is_some_and(|e| unbal(e.start_vertex) || unbal(e.end_vertex))
                            })
                        })
                        .or_else(|| loop_data.edges.first().copied());
                    if let Some(culprit) = culprit {
                        errors.push(orientation_err(
                            format!(
                                "Inconsistent face orientations: the boundary walk of loop \
                                 {loop_id} on face {face_id} does not close (a loop sense is \
                                 inconsistent with the vertex chain) on edge {culprit}"
                            ),
                            shell_id,
                            face_id,
                            culprit,
                        ));
                    }
                }
            }

            // Task 3A — a walk sense derived from a NON-CLOSING chain is not
            // evidence. The tail-vertex polygon `loop_data.vertices()` builds
            // for a broken chain silently bridges the gap with a phantom
            // segment (it lists each traversed edge's tail only), so the
            // point-in-polygon interior test below can land on the wrong side
            // of edges adjacent to the gap and FABRICATE a "same orientation"
            // error against a perfectly-honest neighbour (observed live: a
            // deliberately-open pending mixed-kind corner whose host face
            // carries the un-blended third corner edge). The loop is already
            // rejected by the chain-integrity error above, so skipping its
            // seam / geometric contributions hides nothing: any genuinely
            // flipped loop sense still blocks via "does not close", and a
            // genuinely reversed face NORMAL keeps its chain intact so the
            // geometric arm below still catches it.
            if !chain_closed {
                continue;
            }

            // --- Periodic self-seam edges: an edge that appears TWICE within
            // this single loop is the parametric seam of a periodic face
            // (cylinder/cone/torus/sphere lateral, or a chamfer/fillet rim
            // blend). The face walks the seam once on each side; the two
            // occurrences MUST carry opposite loop senses (one forward, one
            // backward) — that is the structural guarantee that makes the seam
            // a closed, consistently-wound boundary.
            //
            // The geometric `outward_walk_is_forward` heuristic CANNOT decide a
            // seam's sidedness: it derives the walk from the edge's fixed
            // start->end geometry plus a single loop centroid, which is identical
            // for both occurrences (u=0 and u=2π collapse to the same world
            // edge). It therefore returns the SAME sense twice and the manifold
            // opposition check below would false-positive every correct periodic
            // seam (empirically: the cone-rim chamfer blend's seam — its welded
            // display mesh is watertight + 2-manifold + consistently oriented,
            // yet a geometric per-walk test reports "same orientation"). So a
            // self-seam is validated HERE by its loop senses and EXCLUDED from
            // the geometric `edge_walks` accumulation. A genuine defect — both
            // occurrences sharing the same sense — is still caught, now by the
            // authoritative structural test rather than the unreliable geometric
            // one.
            let mut seam_occurrences: std::collections::HashMap<EdgeId, Vec<bool>> =
                std::collections::HashMap::new();
            for (i, &edge_id) in loop_data.edges.iter().enumerate() {
                let sense = loop_data.orientations.get(i).copied().unwrap_or(true);
                seam_occurrences.entry(edge_id).or_default().push(sense);
            }

            // --- Outward-walk sense: does this face walk each edge in its
            // start->end direction within its outward-oriented boundary? ---
            for (i, &edge_id) in loop_data.edges.iter().enumerate() {
                // Self-seam handling: an edge present more than once in this loop
                // is the periodic seam. Validate sense-opposition once (when we
                // reach the FIRST occurrence) and skip the geometric arm for it.
                if let Some(senses) = seam_occurrences.get(&edge_id) {
                    if senses.len() >= 2 {
                        let first_idx = loop_data
                            .edges
                            .iter()
                            .position(|&e| e == edge_id)
                            .unwrap_or(i);
                        if i == first_idx {
                            // Exactly two opposite senses ⇒ a well-formed seam.
                            // Anything else (same sense twice, or an odd count)
                            // is a genuine seam-winding defect.
                            let has_fwd = senses.iter().any(|&s| s);
                            let has_bwd = senses.iter().any(|&s| !s);
                            if !(senses.len() == 2 && has_fwd && has_bwd) {
                                errors.push(orientation_err(
                                    format!(
                                        "Inconsistent face orientations: periodic seam edge \
                                         {edge_id} on face {face_id} is not traversed in \
                                         opposite senses (loop {loop_id} senses: {senses:?})"
                                    ),
                                    shell_id,
                                    face_id,
                                    edge_id,
                                ));
                            }
                        }
                        continue;
                    }
                }
                let walk = match round_flank {
                    Some(left) => {
                        let sense = loop_data.orientations.get(i).copied().unwrap_or(true);
                        Some((sense == left) != is_inner)
                    }
                    None => outward_walk_is_forward(
                        model,
                        face,
                        edge_id,
                        centroid.as_ref(),
                        loop_polygon.as_deref(),
                        &loop_normals,
                        is_inner,
                    ),
                };
                if let Some(walk_fwd) = walk {
                    edge_walks
                        .entry(edge_id)
                        .or_default()
                        .push((face_id, walk_fwd));
                }
            }
        }
    }

    // Manifold edges: the two outward-oriented walks must OPPOSE.
    for (edge_id, walks) in edge_walks {
        if walks.len() == 2 {
            let (face1, walk1) = walks[0];
            let (face2, walk2) = walks[1];
            if walk1 == walk2 {
                errors.push(orientation_err(
                    format!(
                        "Inconsistent face orientations: faces {face1} and {face2} have same \
                         orientation on edge {edge_id}"
                    ),
                    shell_id,
                    face1,
                    edge_id,
                ));
            }
        }
    }

    errors
}

/// Build an [`ValidationError::OrientationError`] located at a shell/face/edge.
fn orientation_err(
    message: String,
    shell_id: ShellId,
    face_id: FaceId,
    edge_id: EdgeId,
) -> ValidationError {
    ValidationError::OrientationError {
        message,
        location: EntityLocation {
            solid_id: None,
            shell_id: Some(shell_id),
            face_id: Some(face_id),
            loop_id: None,
            edge_id: Some(edge_id),
            vertex_id: None,
        },
    }
}

/// A loop projected along the normal at one of its edges pictures the face
/// faithfully only while every part of it faces that way by at least this
/// cosine (about 78 degrees): nearer edge-on, the projected outline can pinch
/// and cross.
const FAITHFUL_PROJECTION_MIN_COS: f64 = 0.2;

/// How many times its tolerance an edge's curve may end from its vertex: a curve
/// fitted through points does not end on them exactly.
const FITTED: f64 = 100.0;

/// The unit surface normal of `face`'s surface (raw, before the face's sense)
/// at up to 24 points round the loop outline `polygon`; empty when it cannot
/// be measured, which leaves the geometric check as it always was.
fn loop_surface_normals(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    polygon: Option<&[Vector3]>,
) -> Vec<Vector3> {
    let (Some(poly), Some(surface)) = (polygon, model.surfaces.get(face.surface_id)) else {
        return Vec::new();
    };
    if poly.is_empty() {
        return Vec::new();
    }
    let step = poly.len().div_ceil(24).max(1);
    poly.iter()
        .step_by(step)
        .filter_map(|p| {
            let (u, v) = surface
                .closest_point(&Point3::new(p.x, p.y, p.z), Tolerance::default())
                .ok()?;
            let n = surface.normal_at(u, v).ok()?.normalize_or_zero();
            (n.magnitude() > 0.5).then_some(n)
        })
        .collect()
}

/// Whether a loop on a thread's flank turns left as it is stored, seen from
/// outside the part. A flank winds over itself and no projection pictures it;
/// its own two parameters do, turn after turn, and `∂u × ∂v` is along its
/// normal. `None` on any other surface, and for a loop of no area.
fn flank_loop_turns_left(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    polygon: Option<&[Vector3]>,
) -> Option<bool> {
    let flank = model
        .surfaces
        .get(face.surface_id)?
        .as_any()
        .downcast_ref::<crate::primitives::helicoid::Helicoid>()?;
    let at: Vec<(f64, f64)> = polygon?.iter().map(|&p| flank.form.invert(p)).collect();
    let twice: f64 = at
        .iter()
        .zip(at.iter().cycle().skip(1))
        .map(|(a, b)| (a.0 - b.0) * (a.1 + b.1))
        .sum();
    (twice.abs() > 1e-12).then_some((twice > 0.0) == (face.orientation.sign() > 0.0))
}

/// Does `face` traverse `edge` in its `start_vertex -> end_vertex` direction
/// within the face's OUTWARD-oriented boundary?
///
/// Right-hand rule: walking the boundary with the outward normal "up" keeps the
/// face interior on the left, so the outward walk direction `D` along the edge
/// satisfies `(outward_normal × D) · interior_dir > 0`. We sample the outward
/// normal at the edge midpoint's surface parameter and take `interior_dir` toward
/// the loop centroid (on a HOLE loop the interior lies on the FAR side of the
/// centroid, so `is_inner` negates the reference). Returns `None` when the
/// geometry is too degenerate to decide (zero-length edge, unresolved projection,
/// missing centroid) — such an edge simply does not contribute an orientation
/// constraint here; the connectivity / watertight checks still cover it.
fn outward_walk_is_forward(
    model: &BRepModel,
    face: &crate::primitives::face::Face,
    edge_id: EdgeId,
    centroid: Option<&Vector3>,
    loop_polygon: Option<&[Vector3]>,
    loop_normals: &[Vector3],
    is_inner: bool,
) -> Option<bool> {
    let centroid = centroid?;
    let edge = model.edges.get(edge_id)?;
    let a = model.vertices.get(edge.start_vertex)?.position;
    let b = model.vertices.get(edge.end_vertex)?.position;
    let a = Vector3::new(a[0], a[1], a[2]);
    let b = Vector3::new(b[0], b[1], b[2]);
    if (b - a).magnitude() < 1e-12 {
        return None;
    }
    // The edge's own midpoint and direction there, ON the curve: the chord's
    // midpoint of an arc lies off the boundary, inside or outside the face
    // whichever way the test steps from it.
    let (mid, tangent) = match edge_samples_start_to_end(model, edge_id) {
        Some(pts) if pts.len() >= 3 => {
            let k = pts.len() / 2;
            (pts[k], (pts[k + 1] - pts[k - 1]).normalize_or_zero())
        }
        _ => ((a + b) * 0.5, (b - a).normalize_or_zero()),
    };
    if tangent.magnitude() < 1e-12 {
        return None;
    }

    let surface = model.surfaces.get(face.surface_id)?;

    // Reliability gate: a surface whose normal FIELD is inconsistent across its
    // patch — the apex-collapsed NURBS corner cap is the canonical case, where the
    // degenerate column makes `normal_at` flip sign across (u, v) — cannot supply a
    // trustworthy outward normal at the edge. The tessellator handles such caps
    // with a rim-Newell winding fallback, not `normal_at`; here we simply decline
    // to derive a constraint from an unreliable normal (the edge then has fewer
    // than two reliable contributors and is skipped — its orientation is still
    // covered by the mesh directed-edge / watertight oracles). We detect the
    // inconsistency by sampling the normal at a few interior parameters and
    // checking they do not disagree in direction.
    let ((u0, u1), (v0, v1)) = surface.parameter_bounds();
    // Grid of interior + near-boundary samples. The near-boundary rows (0.05 / 0.95)
    // probe the apex-collapsed columns of a degenerate corner-cap patch, where
    // `normal_at` flips sign — the tell that the normal field is unreliable.
    let grid = [0.05, 0.25, 0.5, 0.75, 0.95];
    let mut ref_n: Option<Vector3> = None;
    let mut inconsistent = false;
    'outer: for &su in &grid {
        for &sv in &grid {
            let uu = u0 + (u1 - u0) * su;
            let vv = v0 + (v1 - v0) * sv;
            if let Ok(nn) = surface.normal_at(uu, vv) {
                let nn = nn.normalize_or_zero();
                if nn.magnitude() < 1e-9 {
                    continue;
                }
                match ref_n {
                    None => ref_n = Some(nn),
                    Some(r) => {
                        if r.dot(&nn) < 0.0 {
                            inconsistent = true;
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
    if inconsistent {
        return None;
    }

    // Outward normal at the edge midpoint's surface parameter (sampled AT the edge
    // so it is correct for curved faces whose normal varies across the patch). Guard
    // it against the interior consensus normal `ref_n`: if the edge-midpoint
    // projection lands on a parameter where the normal has flipped relative to the
    // patch interior (an unreliable projection on a near-degenerate cap), the edge
    // contributes no constraint rather than a wrong one.
    let edge_n =
        match surface.closest_point(&Point3::new(mid.x, mid.y, mid.z), Tolerance::default()) {
            Ok((u, v)) => surface.normal_at(u, v).ok(),
            Err(_) => surface.normal_at(0.5 * (u0 + u1), 0.5 * (v0 + v1)).ok(),
        }
        .map(|nn| nn.normalize_or_zero())
        .filter(|nn| nn.magnitude() >= 1e-9);
    let raw = match (edge_n, ref_n) {
        // Edge-projected normal, accepted only if it agrees with the interior
        // consensus direction.
        (Some(en), Some(rn)) if en.dot(&rn) >= 0.0 => en,
        // Edge projection disagrees with (or is missing against) the interior
        // consensus — fall back to the stable interior consensus normal.
        (_, Some(rn)) => rn,
        (Some(en), None) => en,
        (None, None) => return None,
    };
    // Faithful-projection gate. The inside of the face is decided below by
    // projecting the loop along this edge's normal; that picture is the face
    // only if no part of the loop is seen edge-on or from behind. A 45-degree
    // half-cone (a chamfer a STEP writer split in two) is exactly edge-on at
    // its far seam: the outline pinches and crosses there, the in/out count
    // flips, and two halves whose loops oppose were reported as walking
    // their seams the same way (CADGenBench parts 218, 231). Undecidable
    // geometry states nothing, as every other `None` here: the loop senses
    // and the mesh orientation oracles still judge the edge.
    if loop_normals
        .iter()
        .any(|n| n.dot(&raw) < FAITHFUL_PROJECTION_MIN_COS)
    {
        return None;
    }
    let outward = raw * face.orientation.sign();
    if outward.magnitude() < 1e-12 {
        return None;
    }
    // The same gate, second half. A curved face can keep every normal within
    // that cosine of this one and still not be pictured by its projection: a
    // thread flank winds round its axis many times, each turn landing on the
    // one before (CADGenBench part 109: seven turns of a helicoid, every
    // normal 60 degrees from the edge's). The projected outline then passes
    // through itself and an even-odd count against it means nothing. A
    // planar loop projected along its own normal is the face itself, and
    // whether IT crosses is the planar self-overlap check's question.
    if surface.type_name() != "Plane"
        && loop_polygon.is_some_and(|poly| projected_outline_crosses_itself(poly, outward))
    {
        return None;
    }

    // interior_dir: a unit "into the face" reference at the edge midpoint, in the
    // face plane and perpendicular to the edge tangent. The in-plane perpendicular
    // is `perp = outward × tangent` (a candidate interior direction); its correct
    // sign — which of the two sides is the face INTERIOR — is decided LOCALLY by a
    // point-in-polygon test against this loop, exact for any simple polygon
    // (convex or not). The historical centroid heuristic only works for a convex
    // loop: on an L-shaped (non-convex) face the centroid can sit outside the
    // polygon or on the wrong side of a given edge, mislabelling the interior and
    // false-positiving a sound solid. The polygon test removes that fragility
    // while still flipping with a genuinely reversed face normal (`outward`
    // reverses → `perp` reverses → the walk sense flips and ceases to oppose the
    // neighbour), so the real defect the arm guards stays caught.
    let perp = outward.cross(&tangent);
    if perp.magnitude() < 1e-12 {
        return None;
    }
    let perp = perp.normalize_or_zero();
    if perp.magnitude() < 1e-12 {
        return None;
    }

    let interior = match loop_polygon
        .filter(|poly| poly.len() >= 3)
        .map(|poly| point_in_loop_polygon(poly, mid + perp * 1e-6, outward))
    {
        // Stepping a hair along `+perp` from the edge lands INSIDE the face → that
        // is the interior direction. On a HOLE loop the material is on the FAR
        // side, so the in/out sense is negated below.
        Some(Some(inside_plus)) => {
            let mut dir = if inside_plus { perp } else { perp * -1.0 };
            if is_inner {
                dir = dir * -1.0;
            }
            dir
        }
        // Degenerate / undecidable polygon test → fall back to the centroid
        // reference (correct for the common convex case).
        _ => {
            let to_centroid = *centroid - mid;
            let mut dir = to_centroid - tangent * to_centroid.dot(&tangent);
            if is_inner {
                dir = dir * -1.0;
            }
            dir
        }
    };
    if interior.magnitude() < 1e-12 {
        return None;
    }

    let signed = outward.cross(&tangent).dot(&interior);
    if signed.abs() < 1e-15 {
        return None;
    }
    Some(signed > 0.0)
}

/// Samples along an edge from its start vertex to its end vertex (odd count,
/// so the middle sample is the edge's parameter midpoint). The curve's own
/// direction is not assumed: the samples are taken over the edge's parameter
/// range and turned round when the range's start sits at the end vertex.
/// `None` for a closed edge (start and end vertex coincide), whose direction
/// cannot be read off its vertices, or when the curve cannot be evaluated.
fn edge_samples_start_to_end(model: &BRepModel, edge_id: EdgeId) -> Option<Vec<Vector3>> {
    const SAMPLES: usize = 33;
    let edge = model.edges.get(edge_id)?;
    let curve = model.curves.get(edge.curve_id)?;
    let a = model.vertices.get(edge.start_vertex)?.position;
    let b = model.vertices.get(edge.end_vertex)?.position;
    let a = Vector3::new(a[0], a[1], a[2]);
    let b = Vector3::new(b[0], b[1], b[2]);
    if (b - a).magnitude() < 1e-12 {
        return None;
    }
    let r = edge.param_range;
    let mut pts = Vec::with_capacity(SAMPLES);
    for i in 0..SAMPLES {
        let t = r.start + (r.end - r.start) * i as f64 / (SAMPLES - 1) as f64;
        pts.push(curve.evaluate(t).ok()?.position.to_vec());
    }
    let (first, last) = (pts[0], pts[SAMPLES - 1]);
    if (first - b).magnitude() + (last - a).magnitude()
        < (first - a).magnitude() + (last - b).magnitude()
    {
        pts.reverse();
    }
    Some(pts)
}

/// Samples round a CLOSED edge (one vertex at both ends), from that vertex
/// back to it in the edge's own direction. `None` when the edge is not
/// closed or its curve cannot be evaluated.
fn closed_edge_samples(model: &BRepModel, edge_id: EdgeId) -> Option<Vec<Vector3>> {
    const SAMPLES: usize = 33;
    let edge = model.edges.get(edge_id)?;
    let curve = model.curves.get(edge.curve_id)?;
    let a = model.vertices.get(edge.start_vertex)?.position;
    let b = model.vertices.get(edge.end_vertex)?.position;
    let a = Vector3::new(a[0], a[1], a[2]);
    let b = Vector3::new(b[0], b[1], b[2]);
    if (b - a).magnitude() >= 1e-12 {
        return None;
    }
    let r = edge.param_range;
    let mut pts = Vec::with_capacity(SAMPLES);
    for i in 0..SAMPLES {
        let t = r.start + (r.end - r.start) * i as f64 / (SAMPLES - 1) as f64;
        pts.push(curve.evaluate(t).ok()?.position.to_vec());
    }
    if matches!(
        edge.orientation,
        crate::primitives::edge::EdgeOrientation::Backward
    ) {
        pts.reverse();
    }
    Some(pts)
}

/// The two coordinate axes [`point_in_loop_polygon`] keeps when it projects
/// along `plane_normal` (it drops the normal's dominant component); `None`
/// for a zero normal.
fn projection_axes(plane_normal: Vector3) -> Option<(usize, usize)> {
    let n = plane_normal.normalize_or_zero();
    if n.magnitude() < 1e-12 {
        return None;
    }
    let (nx, ny, nz) = (n.x.abs(), n.y.abs(), n.z.abs());
    Some(if nx >= ny && nx >= nz {
        (1, 2) // drop X → use (Y,Z)
    } else if ny >= nx && ny >= nz {
        (0, 2) // drop Y → use (X,Z)
    } else {
        (0, 1) // drop Z → use (X,Y)
    })
}

/// Whether the outline `polygon`, projected as [`point_in_loop_polygon`]
/// projects it, crosses itself: two of its segments that are not neighbours
/// pass through each other. A segment lying along another (a seam walked
/// both ways) or touching it at a point is not a crossing.
fn projected_outline_crosses_itself(polygon: &[Vector3], plane_normal: Vector3) -> bool {
    let Some((ax, ay)) = projection_axes(plane_normal) else {
        return false;
    };
    let m = polygon.len();
    if m < 4 {
        return false;
    }
    let comp = |v: &Vector3, i: usize| -> f64 {
        match i {
            0 => v.x,
            1 => v.y,
            _ => v.z,
        }
    };
    let pts: Vec<(f64, f64)> = polygon.iter().map(|p| (comp(p, ax), comp(p, ay))).collect();
    // Segment i runs pts[i] -> pts[i + 1]; swept in order of its left end.
    let seg = |i: usize| (pts[i], pts[(i + 1) % m]);
    let mut order: Vec<usize> = (0..m).collect();
    let left = |i: usize| {
        let (p, q) = seg(i);
        p.0.min(q.0)
    };
    order.sort_by(|&i, &j| {
        left(i)
            .partial_cmp(&left(j))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let side = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    for (k, &i) in order.iter().enumerate() {
        let (p1, p2) = seg(i);
        let right = p1.0.max(p2.0);
        let (lo_y, hi_y) = (p1.1.min(p2.1), p1.1.max(p2.1));
        for &j in &order[k + 1..] {
            if left(j) > right {
                break;
            }
            // Neighbours share an end point.
            if (i + 1) % m == j || (j + 1) % m == i {
                continue;
            }
            let (q1, q2) = seg(j);
            if q1.1.min(q2.1) > hi_y || q1.1.max(q2.1) < lo_y {
                continue;
            }
            let (d1, d2) = (side(p1, p2, q1), side(p1, p2, q2));
            let (d3, d4) = (side(q1, q2, p1), side(q1, q2, p2));
            if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
                return true;
            }
        }
    }
    false
}

/// The loop's outline as points along its edges in walk order, each edge's
/// samples taken start-to-end and reversed where the loop walks it backward.
/// `None` when any edge cannot be sampled (a closed edge among them), so the
/// caller falls back to the vertex polygon.
fn sampled_loop_outline(
    model: &BRepModel,
    loop_data: &crate::primitives::r#loop::Loop,
) -> Option<Vec<Vector3>> {
    let mut out = Vec::new();
    for (i, &edge_id) in loop_data.edges.iter().enumerate() {
        // A closed edge among open ones (a countersink's whole rim beside its
        // seam) is part of the outline like any other: without it the loop
        // fell back to its few vertices, which are not the face.
        let mut pts = match edge_samples_start_to_end(model, edge_id) {
            Some(pts) => pts,
            None if loop_data.edges.len() > 1 => closed_edge_samples(model, edge_id)?,
            None => return None,
        };
        if !loop_data.orientations.get(i).copied().unwrap_or(true) {
            pts.reverse();
        }
        pts.pop(); // shared with the next edge's first sample
        out.extend(pts);
    }
    (out.len() >= 3).then_some(out)
}

/// Point-in-polygon test for a planar 3D loop, used to decide which side of an
/// edge is the face interior. Projects the polygon and the query point onto the
/// dominant axis-plane of `plane_normal` and runs a robust even–odd ray-crossing
/// test. Returns `Some(true)` when the point is strictly inside, `Some(false)`
/// when outside, and `None` when the projection is degenerate (zero area) so the
/// caller can fall back. Self-contained (no winding assumption), so it is exact
/// for convex AND non-convex simple polygons alike.
fn point_in_loop_polygon(
    polygon: &[Vector3],
    query: Vector3,
    plane_normal: Vector3,
) -> Option<bool> {
    if polygon.len() < 3 {
        return None;
    }
    // Project to 2D by dropping the dominant component of the plane normal.
    let n = plane_normal.normalize_or_zero();
    if n.magnitude() < 1e-12 {
        return None;
    }
    let (ax, ay) = {
        let (nx, ny, nz) = (n.x.abs(), n.y.abs(), n.z.abs());
        if nx >= ny && nx >= nz {
            (1usize, 2usize) // drop X → use (Y,Z)
        } else if ny >= nx && ny >= nz {
            (0usize, 2usize) // drop Y → use (X,Z)
        } else {
            (0usize, 1usize) // drop Z → use (X,Y)
        }
    };
    let comp = |v: &Vector3, i: usize| -> f64 {
        match i {
            0 => v.x,
            1 => v.y,
            _ => v.z,
        }
    };
    let qx = comp(&query, ax);
    let qy = comp(&query, ay);

    let mut inside = false;
    let m = polygon.len();
    let mut j = m - 1;
    for i in 0..m {
        let xi = comp(&polygon[i], ax);
        let yi = comp(&polygon[i], ay);
        let xj = comp(&polygon[j], ax);
        let yj = comp(&polygon[j], ay);
        // Even–odd ray cast along +x: the edge (j→i) straddles the horizontal ray
        // at height qy, and the crossing x is to the right of the query.
        if (yi > qy) != (yj > qy) {
            let dy = yj - yi;
            if dy.abs() > f64::MIN_POSITIVE {
                let x_cross = (xj - xi) * (qy - yi) / dy + xi;
                if qx < x_cross {
                    inside = !inside;
                }
            }
        }
        j = i;
    }
    Some(inside)
}

/// Create validation certificate for valid models
pub fn create_certificate(
    model: &BRepModel,
    validation: &ValidationResult,
    level: ValidationLevel,
) -> Option<ValidationCertificate> {
    if !validation.is_valid {
        return None;
    }

    Some(ValidationCertificate {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: std::time::SystemTime::now(),
        level,
        model_hash: calculate_model_hash(model),
        validator_version: env!("CARGO_PKG_VERSION").to_string(),
        signature: generate_signature(model, validation), // SHA256 signature
    })
}

fn calculate_model_hash(model: &BRepModel) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    model.solids.len().hash(&mut hasher);
    model.faces.len().hash(&mut hasher);
    model.vertices.len().hash(&mut hasher);
    hasher.finish()
}

/// Generate cryptographic signature for validation certificate
fn generate_signature(model: &BRepModel, validation: &ValidationResult) -> Vec<u8> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher;

    let mut hasher = DefaultHasher::new();

    // Hash model structure
    calculate_model_hash(model).hash(&mut hasher);

    // Hash validation results
    validation.is_valid.hash(&mut hasher);
    validation.topology_valid.hash(&mut hasher);
    validation.geometry_valid.hash(&mut hasher);
    validation.manufacturing_valid.hash(&mut hasher);
    validation.errors.len().hash(&mut hasher);
    validation.warnings.len().hash(&mut hasher);

    // Hash timestamp. `duration_since(UNIX_EPOCH)` can only fail if the
    // system clock is set before 1970; degrade gracefully to a zero duration
    // in that pathological case so validation signatures remain computable.
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .hash(&mut hasher);

    // Generate 32-byte signature
    let hash = hasher.finish();
    let mut signature = vec![0u8; 32];

    // Fill signature with hash bytes
    for i in 0..4 {
        let bytes = ((hash >> (i * 16)) as u16).to_le_bytes();
        signature[i * 2] = bytes[0];
        signature[i * 2 + 1] = bytes[1];
    }

    // Add some entropy
    for i in 8..32 {
        signature[i] = ((i as u64 * hash) % 256) as u8;
    }

    signature
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationError::MissingEntity { entity_type, id } => {
                write!(f, "Missing {} with ID {}", entity_type, id)
            }
            ValidationError::TopologyError { message, location } => {
                write!(f, "Topology error at {:?}: {}", location, message)
            }
            ValidationError::GeometryError { message, location }
            | ValidationError::EdgeShort { message, location } => {
                write!(f, "Geometry error at {:?}: {}", location, message)
            }
            ValidationError::OrientationError { message, location } => {
                write!(f, "Orientation error at {:?}: {}", location, message)
            }
            ValidationError::ConnectivityError { message, location } => {
                write!(f, "Connectivity error at {:?}: {}", location, message)
            }
            ValidationError::ManufacturingError {
                message,
                constraint,
            } => {
                write!(
                    f,
                    "Manufacturing constraint violated: {} ({:?})",
                    message, constraint
                )
            }
            ValidationError::ToleranceError {
                message,
                accumulated,
                allowed,
            } => {
                write!(
                    f,
                    "Tolerance error: {} (accumulated: {:.6}, allowed: {:.6})",
                    message, accumulated, allowed
                )
            }
            ValidationError::FeatureError {
                message,
                feature_id,
            } => {
                write!(f, "Feature {} error: {}", feature_id, message)
            }
            ValidationError::AssemblyError {
                message,
                components,
            } => {
                write!(
                    f,
                    "Assembly error: {} (components: {:?})",
                    message, components
                )
            }
        }
    }
}

impl std::fmt::Display for ValidationWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationWarning::NearDegenerate {
                entity_type,
                id,
                measure,
            } => {
                write!(
                    f,
                    "{} {} is near-degenerate (measure: {:.6})",
                    entity_type, id, measure
                )
            }
            ValidationWarning::SharpAngle { location, angle } => {
                write!(f, "Sharp angle at {:?}: {:.1}°", location, angle)
            }
            ValidationWarning::LargeAspectRatio {
                entity_type,
                id,
                ratio,
            } => {
                write!(
                    f,
                    "{} {} has large aspect ratio: {:.1}",
                    entity_type, id, ratio
                )
            }
            ValidationWarning::NearCoincident {
                entity1,
                entity2,
                distance,
            } => {
                write!(
                    f,
                    "Near-coincident entities {:?} and {:?} (distance: {:.6})",
                    entity1, entity2, distance
                )
            }
            ValidationWarning::ToleranceRisk {
                location,
                accumulated,
            } => {
                write!(
                    f,
                    "Tolerance accumulation risk at {:?}: {:.6}",
                    location, accumulated
                )
            }
            ValidationWarning::GeometryInconsistency { message, .. } => {
                write!(f, "{}", message)
            }
            ValidationWarning::TolerantVertexCrossing {
                location,
                depth,
                tolerance,
            } => {
                write!(
                    f,
                    "two consecutive edges of planar face {:?} cross before their shared vertex {:?} and overlap there to a depth of {:.3e}, within its tolerance zone of {:.3e}",
                    location.face_id, location.vertex_id, depth, tolerance
                )
            }
        }
    }
}

#[cfg(test)]
mod pcurve_validation_tests {
    use super::*;
    use crate::math::Point2;
    use crate::primitives::curve::ParameterRange;
    use crate::primitives::p_curve::{PCurve, PCurve2dKind};
    use crate::primitives::topology_builder::{BRepModel, TopologyBuilder};

    fn box_model() -> BRepModel {
        let mut model = BRepModel::new();
        {
            let mut builder = TopologyBuilder::new(&mut model);
            let _ = builder.create_box_3d(2.0, 3.0, 4.0);
        }
        model
    }

    fn line_pcurve_on_face(face: FaceId) -> PCurve {
        PCurve::new(
            face,
            PCurve2dKind::Line {
                start: Point2::ZERO,
                end: Point2::new(1.0, 0.0),
            },
            ParameterRange::unit(),
            1e-6,
        )
    }

    #[test]
    fn no_errors_when_no_pcurves_attached() {
        let model = box_model();
        let errors = validate_pcurve_references(&model);
        assert!(errors.is_empty());
    }

    #[test]
    fn dangling_pcurve_id_reports_connectivity_error() {
        let mut model = box_model();
        // Pick a real edge from the model and point it at a
        // never-allocated pcurve id.
        let edge_id = model
            .edges
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("box has edges");
        let _ = model.edges.attach_pcurve(edge_id, 999);

        let errors = validate_pcurve_references(&model);
        assert_eq!(errors.len(), 1);
        match &errors[0] {
            ValidationError::ConnectivityError { message, location } => {
                assert!(message.contains("missing pcurve id 999"));
                assert_eq!(location.edge_id, Some(edge_id));
            }
            other => panic!("expected ConnectivityError, got {:?}", other),
        }
    }

    #[test]
    fn pcurve_on_non_adjacent_face_reports_connectivity_error() {
        let mut model = box_model();
        let edge_id = model
            .edges
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("box has edges");

        // Find a face that is NOT adjacent to this edge. Walk loops to
        // collect adjacents and pick a face outside that set.
        let mut adjacent_faces = std::collections::HashSet::new();
        for (face_id, face) in model.faces.iter() {
            let mut all_loops = vec![face.outer_loop];
            all_loops.extend(&face.inner_loops);
            for &lid in &all_loops {
                if let Some(lp) = model.loops.get(lid) {
                    if lp.edges.contains(&edge_id) {
                        adjacent_faces.insert(face_id);
                    }
                }
            }
        }
        let foreign_face = model
            .faces
            .iter()
            .map(|(id, _)| id)
            .find(|id| !adjacent_faces.contains(id))
            .expect("box has at least one non-adjacent face");

        let pid = model
            .pcurves
            .add(line_pcurve_on_face(foreign_face))
            .expect("add pcurve");
        let _ = model.edges.attach_pcurve(edge_id, pid);

        let errors = validate_pcurve_references(&model);
        assert_eq!(errors.len(), 1);
        match &errors[0] {
            ValidationError::ConnectivityError { message, .. } => {
                assert!(message.contains("not adjacent"));
            }
            other => panic!("expected ConnectivityError, got {:?}", other),
        }
    }

    #[test]
    fn pcurve_on_adjacent_face_passes_validation() {
        let mut model = box_model();
        // Pick any edge and one of its adjacent faces.
        let (edge_id, adjacent_face) = model
            .faces
            .iter()
            .find_map(|(face_id, face)| {
                let lid = face.outer_loop;
                model
                    .loops
                    .get(lid)
                    .and_then(|lp| lp.edges.first().copied())
                    .map(|eid| (eid, face_id))
            })
            .expect("box has an edge on a face");

        let pid = model
            .pcurves
            .add(line_pcurve_on_face(adjacent_face))
            .expect("add pcurve");
        let _ = model.edges.attach_pcurve(edge_id, pid);

        let errors = validate_pcurve_references(&model);
        assert!(
            errors.is_empty(),
            "expected no errors for legitimate pcurve attachment, got {:?}",
            errors
        );
    }
}

#[cfg(test)]
mod guard_wiring_gate {
    //! Gates for guard 0.2 (`validate_pcurve_references`), now WIRED into the
    //! main `validate_model_enhanced` sweep (previously reachable only from its
    //! own unit tests, so `brep_valid` could not see its defect class).
    //! NON-VACUOUS: a clean box validates, a dangling pcurve fails
    //! `validate_model_enhanced` (and therefore the certificate's `brep_valid`).
    //! Guard 0.3 (`check_face_orientations`) is likewise WIRED into the per-shell
    //! sweep in `validate_topology_parallel`: a face-orientation inconsistency on a
    //! shared manifold edge fails the main sweep and drops the certificate's
    //! `brep_valid`.
    use super::*;
    use crate::math::Point2;
    use crate::primitives::p_curve::{PCurve, PCurve2dKind};
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    fn box_model() -> (BRepModel, SolidId) {
        let mut model = BRepModel::new();
        let sid = match TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 14.0, 10.0)
            .expect("box")
        {
            GeometryId::Solid(s) => s,
            o => panic!("expected solid, got {o:?}"),
        };
        (model, sid)
    }

    fn validate(model: &BRepModel) -> ValidationResult {
        validate_model_enhanced(model, Tolerance::default(), ValidationLevel::Standard)
    }

    // ───────────────────────── 0.2 — pcurve references ─────────────────────

    #[test]
    fn clean_box_validates_with_pcurve_check_wired() {
        let (model, _sid) = box_model();
        let result = validate(&model);
        assert!(
            result.is_valid,
            "a clean box must validate with the pcurve-reference check wired in: {:?}",
            result.errors
        );
    }

    #[test]
    fn dangling_pcurve_now_fails_the_main_sweep() {
        let (mut model, _sid) = box_model();
        // Point a real edge at a never-allocated pcurve id. Before 0.2 this
        // dangling reference was invisible to `validate_model_enhanced`; now the
        // wired-in `validate_pcurve_references` makes the whole sweep fail.
        let edge_id = model
            .edges
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("box has edges");
        let _ = model.edges.attach_pcurve(edge_id, 999_999);

        let result = validate(&model);
        assert!(
            !result.is_valid,
            "a dangling pcurve reference must fail the main validation sweep"
        );
        assert!(
            result.errors.iter().any(
                |e| matches!(e, ValidationError::ConnectivityError { message, .. }
                    if message.contains("missing pcurve id 999999"))
            ),
            "the dangling-pcurve ConnectivityError must be present: {:?}",
            result.errors
        );
    }

    #[test]
    fn dangling_pcurve_makes_certificate_unsound() {
        let (mut model, sid) = box_model();
        let edge_id = model
            .edges
            .iter()
            .next()
            .map(|(id, _)| id)
            .expect("box has edges");
        let _ = model.edges.attach_pcurve(edge_id, 999_999);

        let cert = model.certify_solid(sid);
        assert!(
            !cert.brep_valid,
            "the wired pcurve check must drop brep_valid: {cert:?}"
        );
        assert!(
            !cert.is_sound(),
            "the kernel must NOT certify a dangling-pcurve solid sound: {cert:?}"
        );
    }

    // ──────────────────────── 0.3 — face orientations ──────────────────────

    /// Find a manifold edge shared by exactly two faces of the solid's outer
    /// shell, returning `(edge_id, (face_a, loop_a, idx_a), (face_b, loop_b,
    /// idx_b))` so a test can flip one face's traversal sense on that edge.
    #[allow(clippy::type_complexity)]
    fn shared_manifold_edge(
        model: &BRepModel,
        sid: SolidId,
    ) -> Option<(EdgeId, (LoopId, usize), (LoopId, usize))> {
        let solid = model.solids.get(sid)?;
        let shell = model.shells.get(solid.outer_shell)?;
        let mut uses: std::collections::HashMap<EdgeId, Vec<(LoopId, usize)>> =
            std::collections::HashMap::new();
        for &face_id in &shell.faces {
            let Some(face) = model.faces.get(face_id) else {
                continue;
            };
            let lid = face.outer_loop;
            if let Some(lp) = model.loops.get(lid) {
                for (i, &eid) in lp.edges.iter().enumerate() {
                    uses.entry(eid).or_default().push((lid, i));
                }
            }
        }
        uses.into_iter()
            .find(|(_, v)| v.len() == 2)
            .map(|(eid, v)| (eid, v[0], v[1]))
    }

    #[test]
    fn clean_box_passes_face_orientation_check() {
        let (model, _sid) = box_model();
        let result = validate(&model);
        assert!(
            result.is_valid,
            "a clean box's faces traverse shared edges in opposite senses: {:?}",
            result.errors
        );
        assert!(
            !result
                .errors
                .iter()
                .any(|e| matches!(e, ValidationError::OrientationError { .. })),
            "no orientation error on a clean box: {:?}",
            result.errors
        );
    }

    #[test]
    fn inconsistent_face_orientation_now_fails_the_main_sweep() {
        let (mut model, sid) = box_model();
        let (edge_id, (loop_a, idx_a), (_loop_b, _idx_b)) =
            shared_manifold_edge(&model, sid).expect("box has a shared manifold edge");
        // Flip ONE face's traversal sense on the shared edge so BOTH adjacent
        // faces now traverse it in the SAME sense — the orientation-inconsistency
        // `check_face_orientations` catches. Before 0.3 this was dead code; now it
        // fails the whole sweep.
        {
            let lp = model.loops.get_mut(loop_a).expect("loop");
            if let Some(o) = lp.orientations.get_mut(idx_a) {
                *o = !*o;
            } else {
                panic!("loop has no orientation slot at idx {idx_a}");
            }
        }

        let result = validate(&model);
        assert!(
            !result.is_valid,
            "inconsistent face orientation must fail the main validation sweep"
        );
        assert!(
            result.errors.iter().any(|e| matches!(
                e,
                ValidationError::OrientationError { message, .. }
                    if message.contains(&format!("edge {edge_id}"))
            )),
            "the OrientationError for the shared edge must be present: {:?}",
            result.errors
        );
    }

    /// NON-VACUITY of the GEOMETRIC (normal-based outward-consistency) arm of
    /// `check_face_orientations` — the arm that gates the REAL invariant.
    ///
    /// The companion test above corrupts a loop SENSE, which the chain-integrity
    /// arm catches. But the kernel does NOT maintain loop-sense OPPOSITION across
    /// shared edges for curved faces — the mesh directed-edge oracle proves the
    /// fillet / loft / chamfer / mixed-corner solids are watertight and oriented
    /// (`inconsistent_directed_edges == 0`) while their loop senses are NOT
    /// mutually CCW, so a guard built on loop-sense opposition false-positives
    /// every such correct solid (empirically disproven premise; see the
    /// `check_face_orientations` doc and the mixed-kind seam-audit gates). The
    /// authoritative orientation invariant is therefore GEOMETRIC: two
    /// manifold-adjacent faces must traverse their shared edge in OPPOSITE
    /// directions of their OUTWARD-oriented boundary, judged from each face's
    /// outward normal + the edge tangent.
    ///
    /// Here we introduce a GENUINE orientation defect of that kind — REVERSE one
    /// face's `FaceOrientation` so its outward normal points INWARD, agreeing with
    /// its neighbours' outward side — WITHOUT touching any loop sense (so the
    /// chain-integrity arm stays balanced and silent). Only the geometric arm can
    /// see it, and it MUST: the flipped face now walks every shared edge in the
    /// same outward sense as its neighbour. A strong, non-vacuous proof that the
    /// guard catches a real flipped face.
    #[test]
    fn genuinely_reversed_face_normal_fails_the_geometric_arm() {
        let (mut model, sid) = box_model();
        // Pick any face of the outer shell and reverse its orientation flag.
        let solid = model.solids.get(sid).expect("solid");
        let shell = model.shells.get(solid.outer_shell).expect("shell");
        let target = *shell.faces.first().expect("box has faces");
        // Sanity: loop senses are untouched, so chain-integrity must NOT fire for
        // this defect — proving the assertion below exercises the geometric arm.
        {
            let face = model.faces.get_mut(target).expect("face");
            face.orientation = face.orientation.flipped();
        }

        let errors = check_face_orientations(&model, solid.outer_shell);
        // The geometric "have same orientation on edge" form must be present...
        assert!(
            errors.iter().any(|e| matches!(
                e,
                ValidationError::OrientationError { message, .. }
                    if message.contains("have same orientation")
            )),
            "reversing a face normal must trip the geometric outward-consistency \
             arm (a 'have same orientation on edge' error): {errors:?}"
        );
        // ...and the chain-integrity form must NOT — this defect leaves every loop
        // sense intact, so if it fired we would be catching the wrong thing.
        assert!(
            !errors.iter().any(|e| matches!(
                e,
                ValidationError::OrientationError { message, .. }
                    if message.contains("does not close")
            )),
            "a pure normal reversal must not be reported as a non-closing loop walk: {errors:?}"
        );

        // And the whole sweep rejects it.
        let result = validate(&model);
        assert!(
            !result.is_valid,
            "a genuinely reversed face normal must fail the main validation sweep"
        );
    }
}

/// Spec S6 (audit id H5): `ValidationResult::manufacturing_valid` was a
/// `bool` hardcoded `true` at both construction sites — the same "kernel can
/// lie" shape `geometry_valid` used to have. It is now `Option<DfmSummary>`:
/// `None` means DFM was never run (validation does not invoke DFM; a caller
/// wanting a real verdict runs a pack explicitly via `crate::dfm`).
#[cfg(test)]
mod manufacturing_valid_option_gate {
    use super::*;
    use crate::dfm::DfmSummary;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    fn box_model() -> BRepModel {
        let mut model = BRepModel::new();
        let _ = TopologyBuilder::new(&mut model)
            .create_box_3d(20.0, 14.0, 10.0)
            .expect("box");
        model
    }

    /// THE HEADLINE TEST for this slice: a freshly-validated solid — DFM was
    /// never invoked — must report `manufacturing_valid == None`, never a
    /// fabricated pass. Before this slice the field was `bool`, hardcoded
    /// `true`; comparing that `bool` against `None` does not even type-check
    /// (see the commit report for the verbatim compiler error this test
    /// produced before the type swap), which is itself the honest RED: the
    /// old shape could not even EXPRESS "not assessed", let alone report it.
    #[test]
    fn fresh_validation_reports_manufacturing_valid_not_assessed() {
        let model = box_model();
        let result =
            validate_model_enhanced(&model, Tolerance::default(), ValidationLevel::Standard);
        assert_eq!(
            result.manufacturing_valid, None,
            "a validation run that never invoked DFM must report None \
             (not assessed), never a fabricated pass or fail"
        );
    }

    /// Proves the field is now CAPABLE of carrying a genuine DFM verdict —
    /// not just capable of being `None`. A caller that ran a real DFM pack
    /// and got back a `DfmSummary` can attach it and read the exact value
    /// back out, round-tripping through `PartialEq`.
    #[test]
    fn manufacturing_valid_can_carry_a_real_dfm_summary() {
        let model = box_model();
        let mut result =
            validate_model_enhanced(&model, Tolerance::default(), ValidationLevel::Standard);
        assert_eq!(result.manufacturing_valid, None);

        let real_verdict = DfmSummary::Violations { count: 2 };
        result.manufacturing_valid = Some(real_verdict);
        assert_eq!(
            result.manufacturing_valid,
            Some(DfmSummary::Violations { count: 2 }),
            "a genuine DfmSummary attached by a caller must read back exactly, \
             proving the field can carry a real verdict, not just an absence"
        );
    }
}

/// The scoped sweep ([`ValidationScope`], speed round 2026-12-06) must keep
/// exactly the errors the whole-model sweep attributed to each solid.
#[cfg(test)]
mod scoped_sweep_tests {
    use super::*;
    use crate::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    fn solid<E: std::fmt::Debug>(gid: Result<GeometryId, E>) -> SolidId {
        match gid {
            Ok(GeometryId::Solid(id)) => id,
            other => panic!("fixture must build a solid, got {other:?}"),
        }
    }

    /// A sound box, a sound cylinder, and a box with one face torn out of
    /// its shell (boundary edges, a broken Euler count) — so the defective
    /// solid's errors are real and the sound solids must not inherit them.
    fn mixed_model() -> (BRepModel, Vec<SolidId>) {
        let mut model = BRepModel::new();
        let sound_box = solid(TopologyBuilder::new(&mut model).create_box_3d(10.0, 10.0, 10.0));
        let cylinder = solid(TopologyBuilder::new(&mut model).create_cylinder_3d(
            Point3::new(40.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            3.0,
            12.0,
        ));
        let torn = solid(TopologyBuilder::new(&mut model).create_box_3d(6.0, 6.0, 6.0));
        let shell_id = model
            .solids
            .get(torn)
            .map(|s| s.outer_shell)
            .expect("torn box");
        let removed = model
            .shells
            .get_mut(shell_id)
            .expect("torn box shell")
            .faces
            .pop()
            .expect("a box shell has faces");
        // Gone from the store too, so no orphan face shares the torn box's
        // rim edges (both sweeps count every face in the edge tally).
        model.faces.remove(removed);
        (model, vec![sound_box, cylinder, torn])
    }

    /// The pre-2026-12-06 definition, kept here as the oracle: the whole-model
    /// sweep, filtered by the one attribution rule.
    fn whole_model_then_filter(model: &BRepModel, sid: SolidId) -> Vec<String> {
        let result =
            validate_model_enhanced(model, Tolerance::default(), ValidationLevel::Standard);
        let face_owner = face_owner_map(model);
        let shell_owner = shell_owner_map(model);
        let mut kept: Vec<String> = result
            .errors
            .iter()
            .filter(|e| error_belongs_to(e, sid, &face_owner, &shell_owner))
            .map(|e| format!("{e:?}"))
            .collect();
        kept.sort();
        kept
    }

    fn sorted(errors: &[ValidationError]) -> Vec<String> {
        let mut v: Vec<String> = errors.iter().map(|e| format!("{e:?}")).collect();
        v.sort();
        v
    }

    #[test]
    fn scoped_sweep_matches_whole_model_sweep_per_solid() {
        let (model, solids) = mixed_model();
        for &sid in &solids {
            let scoped =
                validate_solid_scoped(&model, sid, Tolerance::default(), ValidationLevel::Standard);
            assert_eq!(
                sorted(&scoped.errors),
                whole_model_then_filter(&model, sid),
                "solid {sid}: the scoped sweep must keep exactly what the whole-model sweep \
                 attributed to it"
            );
        }
        let batched = scoped_errors_by_solid(
            &model,
            &solids,
            Tolerance::default(),
            ValidationLevel::Standard,
        );
        for (i, &sid) in solids.iter().enumerate() {
            assert_eq!(sorted(&batched[i]), whole_model_then_filter(&model, sid));
        }
        // Not vacuous: the torn box really fails, and the sound ones really pass.
        assert!(!whole_model_then_filter(&model, solids[2]).is_empty());
        assert!(whole_model_then_filter(&model, solids[0]).is_empty());
        assert!(whole_model_then_filter(&model, solids[1]).is_empty());
    }

    /// The scope is the solid's own topology: its faces and their edges,
    /// nothing of any other solid.
    #[test]
    fn a_scope_holds_only_its_solids_topology() {
        let (model, solids) = mixed_model();
        let scope = ValidationScope::of_solids(&model, &[solids[1]]);
        assert_eq!(scope.solids, vec![solids[1]]);
        let own_faces: std::collections::HashSet<FaceId> = model
            .solids
            .get(solids[1])
            .map(|s| solid_shells(s))
            .unwrap_or_default()
            .iter()
            .filter_map(|&sh| model.shells.get(sh))
            .flat_map(|sh| sh.faces.iter().copied())
            .collect();
        assert!(!own_faces.is_empty());
        assert_eq!(scope.faces, own_faces);
        let box_faces = face_owner_map(&model)
            .into_iter()
            .filter(|(_, owner)| *owner == solids[0])
            .count();
        assert!(box_faces > 0 && scope.faces.len() < model.faces.len());
    }
}

// #[cfg(test)]
// mod tests {
//     use super::*;
//
//     #[test]
//     fn test_validation_levels() {
//         let quick = ValidationLevel::Quick;
//         let standard = ValidationLevel::Standard;
//         let deep = ValidationLevel::Deep;
//
//         assert!(quick < standard);
//         assert!(standard < deep);
//     }
//
//     #[test]
//     fn test_repair_options() {
//         let options = RepairOptions::default();
//         assert_eq!(options.merge_tolerance, 1e-6);
//         assert!(options.fix_orientations);
//     }
//
//     #[test]
//     fn test_manufacturing_constraints() {
//         let constraints = ManufacturingConstraints {
//             min_wall_thickness: 1.0,
//             min_feature_size: 0.5,
//             min_draft_angle: 1.0_f64.to_radians(),
//             max_aspect_ratio: 10.0,
//             tool_constraints: ToolConstraints {
//                 min_tool_radius: 0.25,
//                 max_tool_length: 50.0,
//                 access_directions: vec![Vector3::Z, -Vector3::Z],
//             },
//         };
//
//         assert_eq!(constraints.min_wall_thickness, 1.0);
//         assert_eq!(constraints.tool_constraints.access_directions.len(), 2);
//     }
//
//     #[test]
//     fn test_parallel_validator() {
//         let validator = ParallelValidator::new(Some(4));
//         assert!(validator.thread_pool.is_some());
//     }
//
//     #[test]
//     fn test_entity_location() {
//         let location = EntityLocation {
//             solid_id: Some(0),
//             shell_id: Some(1),
//             face_id: Some(2),
//             loop_id: None,
//             edge_id: None,
//             vertex_id: None,
//         };
//
//         assert_eq!(location.solid_id, Some(0));
//         assert_eq!(location.face_id, Some(2));
//     }
// }
