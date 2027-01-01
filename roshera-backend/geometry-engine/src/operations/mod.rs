//! B-Rep Operations Module.
//!
//! Standard CAD operations on B-Rep models. All operations work on exact
//! analytical geometry (no tessellation).
//!
//! # Design Principles
//!
//! 1. Analytical precision: operations act on exact NURBS/analytical surfaces
//! 2. Topological integrity: maintain watertight B-Rep invariants
//! 3. Thread-safety: operations are safe to parallelize
//! 4. History tracking: each operation records a timeline event

// Core operation modules
pub mod blend;
pub mod boolean;
pub mod boolean_general;
pub mod chamfer;
mod coaxial_rim;
pub mod deep_clone;
pub mod delete;
pub mod draft;
mod edge_room;
pub mod extrude;
mod face_move;
pub mod fillet;
mod fillet_clearance;
mod fillet_order;
pub mod fillet_robust;
mod freeform_end;
pub mod g2_blending;
pub mod geometry_validity;
pub mod height_field;
pub mod loft;
pub mod merge_coplanar;
pub mod mixed_corner;
pub mod modify;
pub mod mould;
mod narrow_face;
pub mod nurbs_loft;
pub mod offset;
// The exact round of a straight edge between walls straight along it.
mod parallel_walls;
mod path_frames;
pub mod path_sweep;
pub mod pattern;
pub mod profile_check;
pub(crate) mod result_names;
pub mod revolve;
// A round beside a face too narrow for it: the ball rides the rim beyond.
mod rim_ride;
mod rolled;
pub mod scaled_loft;
// The shapes a blend can have square to its edge: conic and G2 sections.
pub mod section_round;
// One ball over a whole face: between two faces that do not touch, and full rounds.
pub mod strip_round;
// Corners where three fillets stop short and one smooth patch takes over.
mod set_back_corner;
mod set_back_smooth;
// Chamfer corners where every edge has a distance of its own.
mod slanted_end;
pub mod sweep;
pub mod thread;
mod touching;
pub mod transform;
mod uneven_corner;
mod varying_round;
mod wedge;

// Utility modules
pub mod imprint;
pub mod intersect;
pub mod project;
pub mod section;
mod section_fill;
mod section_flank;
mod section_graph;
pub mod sew;

// F7-α trim/sew carrier types. `TrimCurve` is the wire shape that
// future F7 slices feed into `imprint::imprint_curves_on_face` — one
// trimming curve + the face it cuts + the parameter ranges that are
// live + which partition survives. Pure data carrier; the trim
// application lives in F7-β (fillet's `update_adjacent_faces`).
pub mod trim;

// F2-α edge-classification cache: stamps {manifold_kind, dihedral,
// convexity, smoothness} onto EdgeAttributes at construction time so
// downstream consumers (blend graph, sewing, healing) can branch on
// edge topology without re-walking the shell. Public so api-server
// and timeline-engine can drive the cache lifecycle.
pub mod edge_classification;

// F2-β blend graph: read-only view of a fillet/chamfer edge
// selection — vertex incidence, chain ids (union-find), and per-
// vertex corner classification (Smooth / ConvexCorner / ConcaveCorner
// / Mixed / Cliff). Consumes the F2-α classification cache and feeds
// F2-γ (setback computation) plus F3/F5 (spine + corner patches).
// Which side is first along a smooth run of bevels, and how far in one can start.
mod bevel_run;
pub mod blend_graph;

// F2-δ validation lifecycle: pre-flight `validate_can_apply` +
// transactional `with_rollback` wrapper. Together with the
// F2-δ.1 `ModelSnapshot` primitive these promote every kernel op
// entry point to a "commit a valid model or leave it untouched"
// contract. Folds in F2-γ.1 (setback-aware corner compatibility)
// via the same pre-flight dispatch.
pub mod lifecycle;

// Diagnostics-α: structured taxonomy for blend (fillet / chamfer /
// sew) failure modes. `BlendFailure` replaces the free-form strings
// downstream of validate / spine / sew / corner-patch with a tagged
// enum carrying edge / vertex / parameter context so agents can
// branch on the failure variant. Phase-1 lands the taxonomy and the
// `From<BlendFailure> for OperationError` bridge; future slices swap
// call sites to `Err(blend_failure.into())`.
pub mod diagnostics;

// F6-α radius vs. curvature feasibility gate: pre-flight check that
// runs after `lifecycle::validate_can_apply` and rejects fillets
// whose requested radius would not fit a rolling ball against the
// adjacent faces' analytic curvature. First production consumer of
// `OperationError::BlendFailed` (Diagnostics-α Phase-2 typed
// surface). Cone / Ruled / NURBS surfaces are MVP pass-through;
// sampling-based curvature is F6-β.
pub mod feasibility;

// Internal helpers for boolean face splitting (DCEL-based planar arrangement).
// Not part of the public API — used by `boolean::split_face_by_curves` only.
pub(crate) mod face_arrangement;

// Internal helper for 2D polygon-polygon clipping used by the
// coplanar-face overlap branch of the boolean pipeline (Slice E
// imprint-merge). Not part of the public API.
pub(crate) mod polygon_clip;

// Internal helper for fillet/chamfer topology surgery — re-stitches the
// 4-face neighbourhood (F1, F2, F3, F4) around a freshly created blend
// face so the resulting B-Rep is watertight.
pub(crate) mod edge_blend_topology;

// #70 — analytic termination of a chamfer chain against an existing
// fillet's cylindrical surface (rail retrims + plane×cylinder ellipse cap).
pub(crate) mod chamfer_fillet_crossing;

// Shared face-orientation helpers. Every face-construction site that
// builds a lateral / side-wall / blend surface must call
// `orient_face_for_outward` to pick the `FaceOrientation` flag that
// makes `surface.normal_at × orientation.sign()` point away from the
// solid material. See `orientation.rs` doc comment for the full
// rationale. Slice 1 of the comprehensive face-orientation fix.
pub(crate) mod orientation;

// Recording abstraction (dependency-inversion for timeline / audit log)
pub mod recorder;

// F3-α spine and rail computation: explicit dispatch on the
// (face_a, face_b, edge, radius_schedule) tuple. Plane/plane closed
// form lands here; cylinder/sphere arms follow in F3-β, marching
// solver in F3-γ. Replaces the always-sampled bisector hack in
// `fillet::compute_rolling_ball_positions` incrementally — F3-α is
// parallel-deployment-safe (non-plane/plane requests fall through
// to the legacy path).
pub mod spine_solver;

// F4-α.1 — analytic-when-possible blend surface carrier. Derives a
// typed `BlendSurfaceCarrier` from the spine solver's `solver_kind`
// + per-station radius constancy, replacing the discrete-sample
// heuristic the fillet pipeline used to make routing decisions on.
// Dispatch table is pinned by `tests/fillet_analytic_surface_contract.rs`.
pub mod blend_surface_carrier;

// CF-β.3 — eager-cap synthesizer for mixed-kind corners. A vertex
// whose incident edges carry a mix of fillet and chamfer blends is
// closed by a single planar cap face emitted by the *second* of two
// kind-mismatched calls. See the module-level doc comment for the
// algorithm. Dispatch wiring (the chamfer.rs / fillet.rs entry hooks)
// lands in CF-β.3.4 alongside the surgery-flag extension that
// preserves the corner vertex during the first call.
pub mod mixed_kind_corner_cap;
// CF-γ.2 — opt-in G1 NURBS cap synthesizer; dispatched from the
// chamfer / fillet mixed-kind dispatcher arms when the caller
// selects `SeamContinuity::G1`. Default `C0` routes to the
// CF-β planar synthesizer above.
pub mod mixed_kind_corner_cap_g1;
// CF-γ — verify-only audit of face-adjacent seam continuity between
// chamfer-face and fillet-face at mixed-kind corners. Pure
// inspection (no geometry mutation); reports per-corner angular
// residuals so callers can either log them or escalate via
// `BlendFailure::MixedKindSeamResidualExceeded`.
pub mod mixed_kind_seam_audit;

// AI integration
pub mod ai_operations_registry;

// Re-export commonly used types
pub use blend::{blend_faces, BlendOptions};
pub use boolean::{boolean_operation, BooleanOp, BooleanOptions};
pub use chamfer::{chamfer_edges, ChamferOptions};
pub use draft::{apply_draft, DraftOptions};
pub use extrude::{extrude_face, extrude_profile, ExtrudeOptions};
pub use fillet::{fillet_edges, FilletOptions};
pub use g2_blending::{BlendingComplexity, G2BlendingOperations, G2QualityReport};
pub use loft::{compute_planar_surface_from_edges, loft_profiles, LoftOptions};
pub use offset::{offset_face, offset_solid, OffsetOptions};
pub use pattern::{create_pattern, PatternOptions, PatternType};
pub use recorder::{NullRecorder, OperationRecorder, RecordedOperation, RecorderError};
pub use revolve::{revolve_face, revolve_profile, RevolveOptions};
pub use sweep::{sweep_profile, SweepOptions};
pub use transform::{
    mirror, rotate, scale, transform_edges, transform_faces, transform_solid, translate,
    TransformOptions, TransformResult,
};

use crate::math::Tolerance;

/// Common result type for all operations
pub type OperationResult<T> = Result<T, OperationError>;

/// Comprehensive error types for B-Rep operations
#[derive(Debug, Clone, PartialEq)]
pub enum OperationError {
    /// Invalid input geometry
    InvalidGeometry(String),

    /// Topology error (non-manifold, etc.)
    TopologyError(String),

    /// Numerical computation error
    NumericalError(String),

    /// Operation would create self-intersection
    SelfIntersection,

    /// Operation would create invalid B-Rep
    InvalidBRep(String),

    /// The operation's result is the empty solid — a geometrically valid
    /// outcome that this kernel does not materialise as a zero-shell body.
    /// Raised by a Boolean whose face selection is empty: `A ∖ B` where
    /// `A ⊆ B` (the whole of A is removed), or `A ∩ B` where A and B are
    /// disjoint. Callers should treat this as "the result is nothing",
    /// distinct from a malformed-input / failed-construction error.
    EmptyResult,

    /// `A ∖ B` where the tool B never touches the target A: no face–face
    /// intersection curve exists and no B-derived face survives selection,
    /// so the "result" would be A returned unchanged. The kernel refuses to
    /// report a mutation that mutated nothing — a subtract that removes zero
    /// material is a caller positioning error (the canonical producer is a
    /// drill bore ringed around the wrong center, missing the part entirely),
    /// and silently succeeding here is exactly the "holes: N, volume
    /// unchanged" lie the self-certification contract forbids. The operands
    /// are rolled back intact. Sibling of [`OperationError::EmptyResult`]:
    /// that variant is "the answer is nothing", this one is "the cut would
    /// change nothing".
    DisjointDifference,

    /// Feature too small for tolerance
    FeatureTooSmall,

    /// Operation not yet implemented
    NotImplemented(String),

    /// Internal algorithm error
    InternalError(String),

    /// Intersection computation failed
    IntersectionFailed,

    /// Cannot create blend/fillet with given radius
    InvalidRadius(f64),

    /// Profile is not closed for solid operations
    OpenProfile,

    /// Incompatible profiles for lofting
    IncompatibleProfiles,

    /// Invalid pattern parameters
    InvalidPattern(String),

    /// Invalid input provided
    InvalidInput {
        parameter: String,
        expected: String,
        received: String,
    },

    /// Operation hit a coplanar-face case it cannot yet resolve as a clean
    /// curve-intersection. Callers should route to an imprint-then-merge path
    /// or report the limitation to the user.
    CoplanarFaces(String),

    /// Structured blend (fillet / chamfer / sew) failure carrying the
    /// full [`diagnostics::BlendFailure`] taxonomy rather than a
    /// stringified payload. Diagnostics-α Phase-2: this is the typed
    /// surface call sites should migrate to over time. The legacy
    /// `From<BlendFailure>` bridge in `diagnostics.rs` still flattens
    /// onto `InvalidInput` / `InvalidGeometry` / `NumericalError` for
    /// source-compatibility with Phase-1 callers; new sites that want
    /// agents and the REST surface to receive the structured variant
    /// should construct this directly via
    /// `OperationError::BlendFailed(Box::new(failure))`.
    BlendFailed(Box<diagnostics::BlendFailure>),

    /// A plane section the kernel cannot decide: a face the plane cannot be
    /// intersected with, or cut pieces that do not close into loops. The
    /// faces are named so the caller reports the section as not drawn,
    /// rather than drawing what closed or nothing (which reads as "the plane
    /// misses the part").
    SectionUndecided {
        /// The faces whose cut could not be decided.
        faces: Vec<crate::primitives::face::FaceId>,
        /// What could not be decided, in the kernel's words.
        reason: String,
    },

    /// A sketch-based extrude or revolve built a valid solid that is NOT
    /// the one its profile describes: fewer bodies or holes than its
    /// regions, or a volume other than the profile sweeps. Every
    /// disagreement is named; the model is left as it was (see
    /// [`profile_check`]).
    ProfileMismatch(Box<profile_check::ProfileCheck>),
}

/// Holds a solid an operation just made to the kernel's own validation; `what`
/// is the operation, for the refusal.
fn validate_made(
    model: &crate::primitives::topology_builder::BRepModel,
    solid: crate::primitives::solid::SolidId,
    what: &str,
) -> OperationResult<()> {
    use crate::primitives::validation::{validate_solid_scoped, ValidationLevel};
    let tolerance = crate::math::Tolerance::default();
    let report = validate_solid_scoped(model, solid, tolerance, ValidationLevel::Standard);
    if report.is_valid {
        return Ok(());
    }
    Err(OperationError::InvalidBRep(format!(
        "{what} result invalid: {:?}",
        report.errors
    )))
}

impl From<crate::math::MathError> for OperationError {
    fn from(err: crate::math::MathError) -> Self {
        OperationError::NumericalError(format!("{:?}", err))
    }
}

impl std::fmt::Display for OperationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OperationError::InvalidGeometry(msg) => write!(f, "Invalid geometry: {}", msg),
            OperationError::TopologyError(msg) => write!(f, "Topology error: {}", msg),
            OperationError::NumericalError(msg) => write!(f, "Numerical error: {}", msg),
            OperationError::SelfIntersection => {
                write!(f, "Operation would create self-intersection")
            }
            OperationError::InvalidBRep(msg) => write!(f, "Invalid B-Rep: {}", msg),
            OperationError::EmptyResult => write!(f, "Operation result is the empty solid"),
            OperationError::DisjointDifference => write!(
                f,
                "Difference tool does not intersect the target: the operands are \
                 disjoint, so the cut would remove nothing (target returned unchanged \
                 is not a result this kernel reports as success)"
            ),
            OperationError::FeatureTooSmall => write!(f, "Feature too small for current tolerance"),
            OperationError::NotImplemented(msg) => write!(f, "Not implemented: {}", msg),
            OperationError::InternalError(msg) => write!(f, "Internal error: {}", msg),
            OperationError::IntersectionFailed => write!(f, "Intersection computation failed"),
            OperationError::InvalidRadius(r) => write!(f, "Invalid radius: {}", r),
            OperationError::OpenProfile => write!(f, "Profile must be closed for solid operations"),
            OperationError::IncompatibleProfiles => {
                write!(f, "Profiles are incompatible for lofting")
            }
            OperationError::InvalidPattern(msg) => write!(f, "Invalid pattern: {}", msg),
            OperationError::InvalidInput {
                parameter,
                expected,
                received,
            } => write!(
                f,
                "Invalid input for '{}': expected {}, received {}",
                parameter, expected, received
            ),
            OperationError::CoplanarFaces(msg) => write!(f, "Coplanar faces: {}", msg),
            OperationError::BlendFailed(failure) => write!(f, "Blend failed: {}", failure),
            OperationError::SectionUndecided { faces, reason } => {
                write!(f, "Section undecided at faces {:?}: {}", faces, reason)
            }
            OperationError::ProfileMismatch(check) => write!(f, "{check}"),
        }
    }
}

impl std::error::Error for OperationError {}

/// Options common to many operations
#[derive(Debug, Clone)]
pub struct CommonOptions {
    /// Tolerance for the operation
    pub tolerance: Tolerance,

    /// F2-δ pre-flight: when true, [`lifecycle::validate_can_apply`]
    /// runs before the op body. Defaults to `true`. Callers running
    /// in a hot path that has already validated its inputs (push-pull
    /// preview, batched fillet retries) may opt out.
    pub validate_before: bool,

    /// Whether to validate result
    pub validate_result: bool,

    /// Whether to merge coincident entities
    pub merge_entities: bool,

    /// Whether to track operation in history
    pub track_history: bool,
}

impl Default for CommonOptions {
    fn default() -> Self {
        use crate::math::tolerance::NORMAL_TOLERANCE;
        Self {
            tolerance: NORMAL_TOLERANCE,
            validate_before: true,
            validate_result: true,
            merge_entities: true,
            track_history: true,
        }
    }
}

// Re-export commonly used types and functions
pub use delete::{
    delete_edge, delete_entities, delete_face, delete_solid, DeleteOptions, DeleteResult,
    DeleteTarget,
};
pub use modify::{apply_modification, ModifyOptions, ModifyResult, ModifyType};
