//! Sketch ↔ constraint-solver bridge.
//!
//! [`ConstraintSolver`] is a freestanding Newton-Raphson engine that
//! operates on `EntityRef → EntityState` parameter vectors and a flat
//! list of [`Constraint`] records. [`Sketch`] is the CAD-facing
//! container that owns parametric entities (`ParametricPoint2d`,
//! `ParametricLine2d`, `ParametricCircle2d`, …) and a `ConstraintStore`.
//!
//! The two were never wired together: `Sketch::add_constraint` records
//! constraints but does not invoke the solver, and the api-server /
//! AI surfaces have no path to trigger a solve. This module is that
//! wiring.
//!
//! # Coverage
//!
//! [`solve`] translates the sketch's points, lines, circles, arcs,
//! rectangles, ellipses, and splines (both non-rational B-Spline
//! and rational NURBS) into solver `EntityState`s, runs the
//! existing solver, and writes the result back onto the parametric
//! entities. Polylines pass through unsolved (slice C-5 lifts the
//! remaining kind).
//!
//! For LEGACY arcs (no shared refs) the bridge solves the 5-parameter
//! state `[center.x, center.y, radius, start_angle, end_angle]`.
//! Shared-variable arcs and circles (SKETCH-DCM #45 Slice 1) register
//! as derived entities instead: an endpoint-derived arc owns one
//! chord-offset parameter (see `EntityState::arc_between`), a
//! shared-center arc owns `[r, a0, a1]`, and a shared-center circle
//! owns `[r]` — the referenced points carry the positional DOFs. In
//! every case the `ccw` orientation bit is preserved across solve
//! cycles in [`apply_solver_result`] — it is not a
//! continuously-varying parameter the solver could differentiate
//! over.
//!
//! # Identity preservation
//!
//! `solve` does NOT touch entity IDs. After a successful solve, a
//! point's `Point2dId` is unchanged; only its `position` field is
//! updated. Same for line segments (`start` / `end` rewritten on the
//! existing id) and circles (`center` / `radius` rewritten). This
//! matches the broader "identity-preserving modify ops" architecture
//! shipped in slice 1 of body-modify (chamfer/fillet/mirror/shell/
//! extrude_face emit `ObjectUpdated`, not delete+create).
//!
//! # Fixed mask
//!
//! Per-entity fixed flags map straight through to the solver's
//! `fixed_mask`:
//!
//! - `ParametricPoint2d::is_fixed = true` → both x and y are pinned.
//! - Other entities have no per-DOF fix flags today; their parameters
//!   are all free unless the solver receives a `Fix`-style constraint
//!   (e.g., `XCoordinate(v)` + `YCoordinate(v)` for a point).
//!
//! [Slice C]: see project roadmap

use super::arc2d::ParametricArc2d;
use super::circle2d::ParametricCircle2d;
use super::constraint_solver::{
    ConstraintDiagnosis, ConstraintSolver, EntityState, EntityUpdate, SolverResult, SolverStatus,
};
use super::constraints::{ConstraintId, EntityRef};
use super::ellipse2d::{Ellipse2d, ParametricEllipse2d};
use super::line2d::{LineGeometry, ParametricLine2d};
use super::point2d::ParametricPoint2d;
use super::polyline2d::Polyline2d;
use super::rectangle2d::{ParametricRectangle2d, Rectangle2d};
use super::sketch::Sketch;
use super::spline2d::{BSpline2d, NurbsCurve2d, ParametricSpline2d, Spline2d};
use super::{Circle2d, Line2d, LineSegment2d, Point2d, Ray2d, Vector2d};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use thiserror::Error;

/// Tag for an entity the bridge skipped because the solver does not yet
/// have a public `EntityState` constructor for its kind.
///
/// Surfaced in [`SketchSolveReport::entities_skipped`] so the UI can
/// highlight specifically which polylines will remain unsolved until
/// slice C-5 lands.
/// Reporting the [`EntityRef`] (not just a count) lets downstream
/// callers cross-reference against the sketch's entity stores.
pub type SkippedEntity = EntityRef;

/// Drag target supplied to [`solve_drag`].
///
/// The shape of the target is keyed to the kind of the dragged
/// entity. Slice B-2 supports dragging a [`EntityRef::Point`] to a
/// 2D location; lines, circles, and arcs will gain drag targets
/// when the frontend grows handles for them. Mismatched (entity,
/// target) pairs are rejected up-front by [`solve_drag`] with
/// [`SketchSolveError::DragTargetKindMismatch`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum DragTarget {
    /// Pull a point toward `(x, y)` via least-squares X/Y residuals.
    Point(Point2d),
}

impl DragTarget {
    /// Human-readable kind tag (matches the EntityRef variant the
    /// target binds to). Used in error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            DragTarget::Point(_) => "Point",
        }
    }
}

/// Tunables for a single solve invocation.
///
/// Defaults match `ConstraintSolver::new()`:
/// - `max_iterations = 100`
/// - `tolerance = 1e-10`
/// - `damping_factor = 0.5`
///
/// [`SolveOptions::for_drag`] returns a preset tuned for live-drag
/// re-solve at ~60 fps: looser tolerance (`1e-6`, sub-pixel at
/// reasonable zoom) and fewer iterations (`30`).
///
/// The solve itself is Levenberg-Marquardt (2026-12-13): it damps its
/// own steps, adaptively, and keeps a step only when it lowers the
/// error. `damping_factor` no longer scales those steps; it scales
/// only the rigid-cluster placement step of the decomposition plan.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SolveOptions {
    /// Cap on kept solver steps before the solve stops where it is.
    pub max_iterations: usize,
    /// Stop when `‖residual‖₂ < tolerance`.
    pub tolerance: f64,
    /// Step fraction (0 < d ≤ 1) of the decomposition plan's
    /// rigid-cluster placement step. The main solve's steps are damped
    /// adaptively (Levenberg-Marquardt) and do not read it.
    pub damping_factor: f64,
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            max_iterations: 100,
            tolerance: 1e-10,
            damping_factor: 0.5,
        }
    }
}

impl SolveOptions {
    /// Construct an options bundle.
    pub fn new(max_iterations: usize, tolerance: f64, damping_factor: f64) -> Self {
        Self {
            max_iterations,
            tolerance,
            damping_factor,
        }
    }

    /// Preset tuned for live-drag re-solve at interactive framerates.
    ///
    /// `tolerance = 1e-6` is sub-pixel at every reasonable sketch
    /// zoom level, so converging tighter buys nothing the user can
    /// see while spending iteration budget. `max_iterations = 30`
    /// caps worst-case drag latency at ~3× the average solve cost
    /// (most drag frames converge in 2-5 iterations from the prior
    /// frame's warm start). `damping_factor = 0.8` takes the plan's
    /// cluster placements in larger steps than the 0.5 default.
    pub fn for_drag() -> Self {
        Self {
            max_iterations: 30,
            tolerance: 1.0e-6,
            damping_factor: 0.8,
        }
    }
}

/// Errors surfaced by the sketch ↔ solver bridge.
///
/// Solver-internal status values (`Unstable`, `OverConstrained`,
/// `UnderConstrained`) are surfaced in [`SketchSolveReport::status`]
/// rather than promoted to errors — those are valid analytical
/// outcomes the caller may want to display in the UI, not bugs.
/// Errors here are reserved for inputs the bridge itself can reject
/// before invoking the solver.
#[derive(Debug, Error, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SketchSolveError {
    /// `SolveOptions::damping_factor` is outside (0, 1].
    #[error("invalid damping_factor {value}: must be in (0.0, 1.0]")]
    InvalidDamping { value: f64 },
    /// `SolveOptions::tolerance` is not strictly positive.
    #[error("invalid tolerance {value}: must be > 0")]
    InvalidTolerance { value: f64 },
    /// `SolveOptions::max_iterations` is zero.
    #[error("invalid max_iterations: must be > 0")]
    InvalidMaxIterations,
    /// The `EntityRef` passed to [`solve_drag`] does not resolve to a
    /// live entity in the sketch's entity stores.
    #[error("drag entity {entity:?} not found in sketch")]
    DragEntityNotFound { entity: EntityRef },
    /// The dragged entity's kind has no compatible [`DragTarget`]
    /// variant in this slice. Slice B-2 supports dragging
    /// [`EntityRef::Point`] only; lines and circles will gain drag
    /// targets when the frontend grows handles for them.
    #[error(
        "drag entity kind unsupported: {entity:?} cannot be dragged with a {target_kind} target \
         in slice B-2"
    )]
    DragTargetKindMismatch {
        entity: EntityRef,
        target_kind: String,
    },
    /// The dragged entity is pinned by its own `is_fixed` flag.
    /// Dragging a locked point is a user error: the soft X/Y pull
    /// would fight the fixed flag and produce a misleading
    /// over-constrained verdict. Refusing up-front keeps the UI
    /// honest — modern parametric sketchers (Fusion / Onshape /
    /// SolidWorks) all treat a locked sketch entity as undraggable.
    #[error("drag entity {entity:?} is locked (is_fixed = true); unlock it before dragging")]
    DragEntityFixed { entity: EntityRef },
}

/// Snapshot of one solve invocation.
///
/// Value object — callers destructure it or use the convenience
/// accessors. The report carries everything a UI needs to draw a
/// "Fully constrained / 3 DOF / 12 iterations / 0.42 ms" status badge
/// without having to pattern-match the raw [`SolverStatus`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SketchSolveReport {
    /// Newton-Raphson outcome.
    pub status: SolverStatus,
    /// Residuals that remained above tolerance at solver exit. Empty
    /// when `status == Converged`. Each entry pairs the offending
    /// constraint id with its scalar error magnitude `‖residual‖₂`.
    pub violations: Vec<(ConstraintId, f64)>,
    /// Wall-clock cost of the solve, in milliseconds.
    pub solve_time_ms: f64,
    /// Number of entities the bridge registered with the solver
    /// before invoking it (= points + lines + circles + arcs +
    /// rectangles).
    pub entities_solved: usize,
    /// Number of constraints registered with the solver. Includes
    /// constraints whose entity kind is unsupported in v1 (they are
    /// no-ops inside the solver but still counted).
    pub constraints_solved: usize,
    /// Entity references the bridge could not address through the
    /// public `EntityState` constructors and therefore excluded from
    /// the solve. As of slice C-4 the remaining unsupported kind is
    /// polylines (slice C-5).
    /// Reporting the [`EntityRef`] (not just a count) lets the UI
    /// highlight exactly which entities went unsolved.
    pub entities_skipped: Vec<SkippedEntity>,
    /// The sketch's DOF analysis at the solved configuration — the
    /// structural tally adjudicated by the Jacobian's rank, with the
    /// redundant and conflicting constraints named ([`analyze_dofs`]).
    /// Over the sketch's own constraints: a drag's temporary pull is
    /// not part of it. `None` only on payloads recorded before SK-C4.
    #[serde(default)]
    pub dof: Option<DofReport>,
    /// Whether the whole result was written into the sketch.
    ///
    /// True when every one of the sketch's OWN constraints holds at the
    /// solver's result (a drag's temporary pull may stay unmet: that is
    /// how a drag toward an unreachable cursor lands on the nearest
    /// reachable point). False when any of them is left violated: that
    /// constraint's connected component has no solution to write, so
    /// its entities keep the geometry they had, while components that
    /// share no variable with it and did settle are written. `status`
    /// and `violations` say what the attempt could not hold. Payloads
    /// recorded before this field read `true`, which is what those
    /// solves did.
    #[serde(default = "applied_by_default")]
    pub applied: bool,
}

fn applied_by_default() -> bool {
    true
}

impl SketchSolveReport {
    /// Convenience: did the solver find a configuration that
    /// satisfies every constraint to within tolerance?
    ///
    /// True for `SolverStatus::Converged`. Also true for
    /// `SolverStatus::UnderConstrained` when `violations.is_empty()`:
    /// the constraint solver runs Tikhonov-regularised Newton even
    /// on under-constrained systems (see
    /// [`ConstraintSolver::solve`] doc), so a degenerate Jacobian
    /// still yields a minimum-norm step that can drive every
    /// residual under `self.tolerance` — at which point
    /// `get_violations` returns the empty list. This is the
    /// "Solved" state in Onshape / SolidWorks / Fusion parlance
    /// (distinct from "Fully Defined", which additionally requires
    /// zero remaining DOFs — see [`Self::is_fully_constrained`]).
    pub fn converged(&self) -> bool {
        match self.status {
            SolverStatus::Converged { .. } => true,
            SolverStatus::UnderConstrained { .. } => self.violations.is_empty(),
            SolverStatus::OverConstrained { .. }
            | SolverStatus::NotConverged { .. }
            | SolverStatus::Unstable => false,
        }
    }

    /// Convenience: is the sketch fully constrained (converged with
    /// no remaining degrees of freedom)?
    ///
    /// In Onshape / SolidWorks / Fusion parlance this is the "fully
    /// defined" state that turns the sketch border green. Strictly
    /// stronger than [`Self::converged`]: an under-constrained
    /// sketch can be "Solved" (all residuals satisfied) without
    /// being "Fully Defined" (free DOFs remain).
    pub fn is_fully_constrained(&self) -> bool {
        matches!(self.status, SolverStatus::Converged { .. })
    }

    /// Convenience: did the solver report an under-constrained system?
    pub fn is_under_constrained(&self) -> bool {
        matches!(self.status, SolverStatus::UnderConstrained { .. })
    }

    /// Convenience: did the solver report an over-constrained system?
    pub fn is_over_constrained(&self) -> bool {
        matches!(self.status, SolverStatus::OverConstrained { .. })
    }

    /// Convenience: did the solver report numerical instability
    /// (singular or near-singular Jacobian, NaN propagation)?
    pub fn is_unstable(&self) -> bool {
        matches!(self.status, SolverStatus::Unstable)
    }

    /// Newton-Raphson iteration count when available
    /// (`Converged` / `NotConverged`). `None` for early-rejected
    /// statuses (under/over-constrained, unstable).
    pub fn iterations(&self) -> Option<usize> {
        match self.status {
            SolverStatus::Converged { iterations, .. }
            | SolverStatus::NotConverged { iterations, .. } => Some(iterations),
            _ => None,
        }
    }

    /// `‖residual‖₂` at solver exit when available
    /// (`Converged` / `NotConverged`).
    pub fn final_error(&self) -> Option<f64> {
        match self.status {
            SolverStatus::Converged { final_error, .. }
            | SolverStatus::NotConverged { final_error, .. } => Some(final_error),
            _ => None,
        }
    }

    /// Remaining degrees of freedom reported by the under-constrained
    /// detector. `Some(n)` only when `status == UnderConstrained{…}`.
    pub fn degrees_of_freedom(&self) -> Option<usize> {
        match self.status {
            SolverStatus::UnderConstrained { degrees_of_freedom } => Some(degrees_of_freedom),
            _ => None,
        }
    }

    /// Conflicting-constraint count from the over-constrained
    /// detector. `Some(n)` only when `status == OverConstrained{…}`.
    pub fn conflicting_constraints(&self) -> Option<usize> {
        match self.status {
            SolverStatus::OverConstrained {
                conflicting_constraints,
            } => Some(conflicting_constraints),
            _ => None,
        }
    }

    /// Count of entities the bridge could not register with the
    /// solver because their kind has no public `EntityState`
    /// constructor yet (polyline).
    /// Equivalent to `entities_skipped.len()`.
    pub fn skipped_count(&self) -> usize {
        self.entities_skipped.len()
    }
}

/// Structural-DOF classification independent of the Newton-Raphson
/// solve outcome.
///
/// `FullyConstrained` means free DOFs equals constraint DOFs removed;
/// no residual freedom remains in the system. `UnderConstrained {
/// dofs }` means the sketch has `dofs` more free parameters than
/// constraints to pin them — the system has a manifold of valid
/// solutions. `OverConstrained { conflicting_constraints }` means
/// the system has `conflicting_constraints` more constraint DOFs
/// than the sketch can absorb — at least that many constraints will
/// fight each other.
///
/// This is the same DOF accounting the solver performs internally
/// (`check_constraint_count`), but exposed without running the
/// Newton-Raphson iteration, so the UI can update a "DOF: 3" badge
/// reactively as constraints are added or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DofStatus {
    /// `total_free_dofs == constraint_dofs_removed`.
    FullyConstrained,
    /// `total_free_dofs > constraint_dofs_removed`. `dofs` is the
    /// difference.
    UnderConstrained { dofs: usize },
    /// `total_free_dofs < constraint_dofs_removed`. `conflicting_constraints`
    /// is the difference.
    OverConstrained { conflicting_constraints: usize },
}

/// Per-component DOF accounting (SKETCH-DCM #45 slice H4).
///
/// One entry per connected component of the constraint graph — the
/// same partition [`decompose::connected_components`](super::decompose::connected_components)
/// produces from the entity set and the shared-ref / constraint edges
/// [`ConstraintSolver::split_components`](super::constraint_solver::ConstraintSolver)
/// uses internally. `component` is the 0-based index of the entry,
/// ascending by the component's smallest entity — the same
/// deterministic ordering `ConstraintSolver::component_probes` uses
/// for `EntityStatus::component`, so the two can be cross-referenced
/// by index for the overwhelming majority of sketches (the one
/// documented divergence is a legacy line whose `endpoints` is `Some`
/// but whose geometry is not `LineGeometry::Segment` — an existing,
/// pre-H4 edge case in the derived-segment classifier, out of scope
/// here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDof {
    /// 0-based index of this component, ascending by smallest entity.
    pub component: usize,
    /// Number of entities in this component.
    pub entities: usize,
    /// Number of (supported) constraints assigned to this component.
    pub constraints: usize,
    /// This component's OWN, uncancelled DOF verdict — computed the
    /// same way the whole-sketch verdict used to be (before slice
    /// H4), just scoped to this component's entities/constraints
    /// alone. Two components can never coincidentally cancel each
    /// other's imbalance here — that is exactly the defect this slice
    /// fixes.
    pub status: DofStatus,
}

/// Output of [`analyze_dofs`].
///
/// Carries the raw DOF tallies for diagnostics on top of the
/// derived [`DofStatus`] verdict. Mirrors the shape of
/// [`SketchSolveReport`] for entity counting so the UI can use a
/// single render path for "pre-solve summary" and "post-solve
/// summary" panels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DofReport {
    /// Total degrees of freedom across all analysable entities.
    ///
    /// Points contribute 2 (x, y), 0 if `is_fixed`.
    /// Lines contribute 4 (px, py, dx, dy); endpoint-derived
    /// segments contribute 0 (their geometry IS their points).
    /// Circles contribute 3 (cx, cy, r); shared-center circles
    /// contribute 1 (radius only — the center is the point's).
    /// Arcs contribute 5 (cx, cy, r, start_angle, end_angle);
    /// endpoint-derived arcs contribute 1 (chord offset) and
    /// shared-center arcs 3 (r, a0, a1) — SKETCH-DCM #45 Slice 1.
    /// Rectangles contribute 5 (cx, cy, width, height, rotation).
    /// Ellipses contribute 5 (cx, cy, semi_major, semi_minor, rotation).
    /// Splines (B-Spline and NURBS) contribute 2n where n is the
    /// control-point count — knots and weights are pinned as
    /// structural metadata, so only CP coordinates are free DOFs.
    /// Entities listed in `entities_skipped` contribute 0 — slice
    /// C-5 lifts this for polylines.
    ///
    /// GLOBAL tally (sum across every component). Does NOT by itself
    /// determine `status` as of slice H4 — see `status`'s own doc.
    pub total_free_dofs: usize,
    /// Sum of `degrees_of_freedom_removed()` across constraints
    /// whose entire entity set is supported by the current bridge
    /// (points, lines, circles, arcs). Constraints that reference
    /// any unsupported entity are excluded from this tally —
    /// counting them while excluding the unsupported entity's own
    /// free DOFs would produce a phantom over-constrained verdict.
    /// See `constraints_skipped` for the count of such constraints.
    ///
    /// GLOBAL tally (sum across every component). Does NOT by itself
    /// determine `status` as of slice H4 — see `status`'s own doc.
    pub constraint_dofs_removed: usize,
    /// Derived verdict over the supported subset.
    ///
    /// SKETCH-DCM #45 slice H4: this is a PRECEDENCE FOLD over
    /// `components`, not a comparison of the two GLOBAL tallies above.
    /// A naive `constraint_dofs_removed.cmp(&total_free_dofs)` can
    /// cancel — one component +1 over-constrained and a disjoint
    /// component -1 under-constrained sum to a balanced global count,
    /// which used to report `FullyConstrained` while an entity still
    /// slides freely. The fold instead asks each component for its
    /// OWN uncancelled verdict and never reports `FullyConstrained`
    /// unless every component is: any component over-constrained wins
    /// (`OverConstrained { conflicting_constraints }` sums only the
    /// over-constrained components' excess — a conflict is a
    /// soundness problem); else any component under-constrained
    /// reports `UnderConstrained { dofs }` (sum of the under
    /// components' deficits — slack is an incompleteness problem, but
    /// still real freedom the fold must not hide); else
    /// `FullyConstrained`. See `components` for the per-component
    /// breakdown this is folded from.
    pub status: DofStatus,
    /// Per-component DOF accounting (slice H4). Additive — empty on
    /// pre-H4 payloads (there is no pre-H4 payload in this codebase;
    /// the empty case is the honest answer for a sketch with zero
    /// entities). The scalar `status` above is a PRECEDENCE FOLD of
    /// these entries: when components disagree (one over, one under)
    /// the scalar reports the over-constraint and THIS field carries
    /// the complete picture. A consumer that needs the whole truth
    /// reads this, not the scalar.
    #[serde(default)]
    pub components: Vec<ComponentDof>,
    /// Count of entities the analysis registered (points + lines +
    /// circles + arcs, fixed or free).
    pub entities_analysed: usize,
    /// Count of constraints that contributed to `constraint_dofs_removed`.
    pub constraints_analysed: usize,
    /// Count of constraints excluded from the DOF accounting because
    /// at least one referenced entity is in `entities_skipped`.
    /// Non-zero values tell the UI the verdict is over a partial
    /// view of the sketch — slice C-5 lifts the remaining gap for
    /// polylines.
    pub constraints_skipped: usize,
    /// Entities that cannot contribute DOFs in slice B-2 — same
    /// list semantics as [`SketchSolveReport::entities_skipped`].
    pub entities_skipped: Vec<SkippedEntity>,
    /// Constraints whose Jacobian rows are linearly dependent on
    /// earlier rows **and** whose post-solve residual is within
    /// tolerance. Safe-to-remove duplicates: the system still has a
    /// solution, but this constraint contributes no new information.
    ///
    /// Always populated: the rank pass runs on every call. It used to
    /// be skipped whenever every component's structural tally
    /// balanced — which is exactly the case the tally cannot
    /// adjudicate, because a DOF removed twice and two DOFs removed
    /// count the same.
    ///
    /// Order is deterministic for any given constraint ordering: the
    /// list reflects the first time each redundant constraint was
    /// encountered while scanning rows of the Jacobian.
    #[serde(default)]
    pub redundant: Vec<ConstraintId>,
    /// Constraints whose Jacobian rows are linearly dependent on
    /// earlier rows **and** whose post-solve residual exceeds
    /// tolerance. These are part of an inconsistent subset — the
    /// sketch cannot satisfy them simultaneously with the
    /// independent constraints that came before.
    ///
    /// Same population rules as `redundant`. The classification is
    /// order-dependent: a true global minimum-cardinality unsat
    /// subset (MUS) requires QuickXplain-style search, deferred to a
    /// follow-up slice.
    #[serde(default)]
    pub conflicts: Vec<ConstraintId>,
    /// Constraints the kernel REFUSED because their entity shape --
    /// arity and entity kinds -- is not one it defines a residual for
    /// (`Constraint::shape_is_defined`).
    ///
    /// Their own bucket, deliberately, and they are removed from
    /// `conflicts` and `redundant` before this report is returned. A
    /// refused constraint DOES produce a linearly dependent row (its
    /// residual is the constant `UNSUPPORTED_CONSTRAINT_RESIDUAL`,
    /// whose gradient is zero at every configuration), so the rank
    /// pass classifies it as a conflict -- and a caller reading
    /// `conflicts` goes hunting for the contradicting PARTNER
    /// constraint that does not exist. The contradiction is not
    /// between two constraints; it is between one constraint and the
    /// kernel's vocabulary. Nothing here is repaired by deleting some
    /// other constraint: the fix is to restate this one, or delete it.
    ///
    /// Non-empty means the DOF verdict is over a sketch carrying a
    /// demand the kernel cannot enforce, however the verdict reads.
    #[serde(default)]
    pub unsupported: Vec<ConstraintId>,
    /// The constraint system is SINGULAR at the sketch's current
    /// configuration: its Jacobian has lower rank here than it has at
    /// a generic configuration.
    ///
    /// The shape can still be uniquely determined -- that is exactly
    /// what makes this worth reporting rather than downgrading the
    /// verdict. A slot's semicircular cap pins its own radius only to
    /// SECOND order (`R = h/2 + c^2/(8h)` gives `dR/dh = 1/2 -
    /// c^2/(8h^2)`, which is zero at `h = c/2`); a circle tangent to
    /// the line that pins it is the same story. The sketch is
    /// `FullyConstrained` and this flag is `true`: determined, but
    /// standing on a point where the linearised system cannot see it,
    /// so a solver stepping from here has no first-order restoring
    /// direction and a downstream Newton pass may crawl.
    ///
    /// `false` on every ordinary sketch, including every
    /// under-constrained one.
    #[serde(default)]
    pub singular_configuration: bool,
    /// Indices into `components` whose rank could NOT be read, because
    /// one of their constraints was absent from the rank pass's block
    /// map.
    ///
    /// That means the two decompositions disagreed -- the sketch-side
    /// `decompose::connected_components` this function folds over, and
    /// the solver-side `ConstraintSolver::split_components` the rank
    /// scan blocks by. Both derive their coupling from the same
    /// classifiers, so it should be unreachable; it is reported rather
    /// than defaulted because "we could not measure it" and "we
    /// measured zero" are different answers, and only one of them may
    /// be called fully constrained.
    ///
    /// A listed component is never reported `FullyConstrained`. Its
    /// status falls back to `UnderConstrained` over its whole free-DOF
    /// count -- the maximally conservative reading, since no DOF can be
    /// certified as removed by an independent row.
    #[serde(default)]
    pub unverified_components: Vec<usize>,
}

impl DofReport {
    /// Convenience: is the sketch structurally fully constrained?
    pub fn is_fully_constrained(&self) -> bool {
        matches!(self.status, DofStatus::FullyConstrained)
    }
    /// Convenience: is the sketch structurally under-constrained?
    pub fn is_under_constrained(&self) -> bool {
        matches!(self.status, DofStatus::UnderConstrained { .. })
    }
    /// Convenience: is the sketch structurally over-constrained?
    pub fn is_over_constrained(&self) -> bool {
        matches!(self.status, DofStatus::OverConstrained { .. })
    }
    /// True when the DOF verdict is computed over a partial view of
    /// the sketch (one or more constraints excluded because they
    /// touch a kind unsupported by slice B-2). UIs should show a
    /// "partial DOF accounting" hint when this is true.
    pub fn has_skipped_constraints(&self) -> bool {
        self.constraints_skipped > 0
    }
    /// Remaining DOFs when under-constrained; `None` otherwise.
    pub fn remaining_dofs(&self) -> Option<usize> {
        match self.status {
            DofStatus::UnderConstrained { dofs } => Some(dofs),
            _ => None,
        }
    }
    /// Excess constraints when over-constrained; `None` otherwise.
    pub fn excess_constraints(&self) -> Option<usize> {
        match self.status {
            DofStatus::OverConstrained {
                conflicting_constraints,
            } => Some(conflicting_constraints),
            _ => None,
        }
    }
}

// ── Public entry points ────────────────────────────────────────────

/// Solve a sketch's constraint system in place using default options.
///
/// Equivalent to [`solve_with_options`] with [`SolveOptions::default`].
pub fn solve(sketch: &Sketch) -> Result<SketchSolveReport, SketchSolveError> {
    solve_with_options(sketch, SolveOptions::default())
}

/// Solve a sketch's constraint system in place with custom options.
///
/// Procedure:
/// 1. Validate `options`.
/// 2. Snapshot every supported entity into the solver as an
///    `EntityState`. Fixed flags propagate to the solver's `fixed_mask`.
/// 3. Hand the sketch's full `Constraint` list to the solver.
/// 4. Invoke `solver.solve()`.
/// 5. For every `EntityUpdate` the solver returned, write the new
///    parameters back into the sketch's parametric entity. Entity IDs
///    are preserved.
///
/// The sketch is mutated through its `DashMap`-backed entity stores
/// via `&self`; no exclusive ownership is required, matching the
/// rest of the `Sketch` public surface (e.g. `Sketch::add_constraint`
/// also takes `&self`).
pub fn solve_with_options(
    sketch: &Sketch,
    options: SolveOptions,
) -> Result<SketchSolveReport, SketchSolveError> {
    solve_internal(sketch, options, Vec::new())
}

/// Build the exact `ConstraintSolver` instance `solve_with_options`
/// would run — same entity registration, same constraint list, same
/// tunables — WITHOUT solving and WITHOUT ever writing back to the
/// sketch.
///
/// Diagnostics / benchmarking surface (SKETCH-DCM #45 Slice 2): the
/// caller can flip solver-level switches the bridge does not expose —
/// e.g. `ConstraintSolver::set_decomposition_enabled(false)` for a
/// dense one-big-system baseline — and time `solve()` in isolation.
/// The `sketch_solver` criterion bench and the Slice-2 equivalence
/// tests are the intended consumers. Entity updates from a solve on
/// the returned instance stay inside it; use [`solve_with_options`]
/// when the sketch should receive the solution.
pub fn build_solver(
    sketch: &Sketch,
    options: SolveOptions,
) -> Result<ConstraintSolver, SketchSolveError> {
    validate_options(&options)?;
    let mut solver = ConstraintSolver::new();
    solver.set_max_iterations(options.max_iterations);
    solver.set_tolerance(options.tolerance);
    solver.set_damping_factor(options.damping_factor);
    populate_solver(sketch, &solver);
    solver.set_constraints(sketch.all_constraints());
    Ok(solver)
}

/// Build an isolated diagnostic solver over the sketch with the GIVEN
/// constraint set and default tunables (SKETCH-DCM #45 Slice 4).
///
/// Infallible sibling of [`build_solver`]: no caller-supplied options
/// to validate. The certificate uses it twice — once over the full
/// constraint set and once per QuickXplain oracle call over a
/// candidate subset. Solving the returned instance never writes back
/// to the sketch.
///
/// Rows are ordered by [`Constraint::sequence`] — the constraint's
/// insertion order in its sketch — matching [`analyze_dofs`]'s
/// deterministic-diagnosis convention. The sort is STABLE and the key
/// is the sequence ALONE: constraints that never entered a store share
/// `UNSEQUENCED`, and for those the caller's own vector order survives
/// intact rather than being replaced by a uuid order the caller cannot
/// predict.
pub(crate) fn build_diagnostic_solver(
    sketch: &Sketch,
    mut constraints: Vec<super::constraints::Constraint>,
) -> ConstraintSolver {
    let mut solver = ConstraintSolver::new();
    populate_solver(sketch, &solver);
    constraints.sort_by_key(|c| c.sequence);
    solver.set_constraints(constraints);
    solver
}

/// Drag a single entity toward a target position while honouring
/// every other constraint in the sketch.
///
/// Uses [`SolveOptions::for_drag`] — the framerate-tuned preset
/// (1e-6 tolerance, 30 iterations, 0.8 damping). Use
/// [`solve_drag_with_options`] to override.
///
/// The drag is implemented as weighted least-squares: a temporary
/// `Low`-priority `XCoordinate(target.x)` and `YCoordinate(target.y)`
/// pair is added to the constraint set for this solve invocation
/// only — they are not persisted into the sketch's
/// `ConstraintStore`. Because they are `Low` priority, the solver's
/// priority weighting subordinates them to any pre-existing
/// `Required`/`High` constraint: if the cursor target is reachable
/// the dragged point lands on it, but if not (e.g. the point is
/// constrained to a fixed circle and the cursor is off the circle),
/// Newton-Raphson honours the rigid constraint exactly and lands on
/// the closest reachable point in the direction of the drag. This
/// matches the drag behaviour every modern parametric sketcher
/// implements.
///
/// Returns the standard [`SketchSolveReport`]; the achieved
/// position is read from the sketch's entity store after the call.
pub fn solve_drag(
    sketch: &Sketch,
    dragged: EntityRef,
    target: DragTarget,
) -> Result<SketchSolveReport, SketchSolveError> {
    solve_drag_with_options(sketch, dragged, target, SolveOptions::for_drag())
}

/// Drag with custom solver options. See [`solve_drag`].
pub fn solve_drag_with_options(
    sketch: &Sketch,
    dragged: EntityRef,
    target: DragTarget,
    options: SolveOptions,
) -> Result<SketchSolveReport, SketchSolveError> {
    let extra = build_drag_constraints(sketch, dragged, target)?;
    // `build_drag_constraints` has refused every pair but point/point.
    let EntityRef::Point(point) = dragged else {
        return Err(SketchSolveError::DragTargetKindMismatch {
            entity: dragged,
            target_kind: target.kind().to_string(),
        });
    };
    let DragTarget::Point(at) = target;
    let before = sketch.snapshot_entity_geometry();
    let place = |fixed: bool| {
        if let Some(mut entry) = sketch.points().get_mut(&point) {
            entry.value_mut().position = at;
            if fixed {
                entry.value_mut().fix();
            } else {
                entry.value_mut().unfix();
            }
        }
    };

    // 1. HOLD (SolidCraft's drag, ported 2026-12-13): the dragged point
    //    sits exactly on the cursor and everything else solves around
    //    it. Exact whenever the cursor is reachable, and no weak pull
    //    row for the damping to creep along -- a spiral of a dozen
    //    points turns to the cursor in one solve.
    place(true);
    let held = solve_settling(sketch, options, Vec::new());
    place(false);
    if let Ok((_, held_back)) = &held {
        if !held_back.contains(&dragged) {
            // Report the sketch as it now stands, the point free again:
            // a plain solve from a configuration that already holds
            // takes no step, and its DOF count is the sketch's own.
            return solve_internal(sketch, options, Vec::new());
        }
    }
    sketch.restore_entity_geometry(&before);

    // 2. PULL: the cursor is not reachable with the point held there.
    //    A soft pull toward it lands on the closest reachable place in
    //    the drag's direction, when the sketch's own constraints hold.
    let (pulled, held_back) = solve_settling(sketch, options, extra)?;
    if !held_back.contains(&dragged) {
        return Ok(pulled);
    }

    // 3. SETTLE: start from the cursor, point free, and solve the
    //    sketch's own constraints alone. The minimum-norm steps take
    //    the nearest configuration that holds them -- a point held on
    //    a circle lands where the circle meets the line to the cursor.
    //    If even that cannot settle, the sketch goes back exactly as it
    //    was and the pull's report says why.
    let before = sketch.snapshot_entity_geometry();
    place(false);
    let (settled, still_held) = solve_settling(sketch, options, Vec::new())?;
    if !still_held.contains(&dragged) {
        return Ok(settled);
    }
    sketch.restore_entity_geometry(&before);
    Ok(pulled)
}

/// The outcome of [`edit_dimension`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionEdit {
    /// Whether the sketch now carries the new value and its solution.
    /// When false the sketch is exactly as it was: geometry and value.
    pub kept: bool,
    /// The kept solve, or the refused attempt's report (the direct
    /// attempt, which names what could not hold).
    pub report: SketchSolveReport,
    /// Constraints whose mirror choice the refused attempt turned over
    /// (a triangle of distances turned the other way, a point or a
    /// tangent circle on the other side of its line). Empty when kept,
    /// and when the attempt failed for another reason.
    pub folded: Vec<ConstraintId>,
    /// How many solves the value was walked in: 1 is the edit taken at
    /// once; 2, 4, 8 or 16 stepped it from the old value, each solve
    /// starting from the last, to keep every mirror choice.
    pub steps: usize,
}

/// Why [`edit_dimension`] could not run at all (as opposed to running
/// and refusing the edit, which is a [`DimensionEdit`] with
/// `kept: false`).
#[derive(Debug, thiserror::Error)]
pub enum DimensionEditError {
    /// The constraint is missing, not dimensional, or the value is
    /// outside its domain.
    #[error(transparent)]
    Update(#[from] super::constraints::DimensionalUpdateError),
    /// The solve options are invalid.
    #[error(transparent)]
    Solve(#[from] SketchSolveError),
}

/// Change a dimension's value and re-solve, keeping the sketch the
/// design it was.
///
/// Records the mirror choices the sketch has made ([`super::fold`]),
/// sets the value and solves. The edit is kept when every constraint
/// holds and no choice turned over. When the direct solve fails or turns
/// one over, the value is walked from the old to the new in 2, 4, 8 and
/// 16 steps, each solve starting from the last -- a large edit reached
/// in small ones stays on the side it started (the continuation of
/// SolidCraft's `solve_in_steps`, MIT OR Apache-2.0; implemented here on
/// Roshera's solve). If none keeps every choice, the sketch goes back
/// exactly as it was, value included, and the outcome names the
/// constraints the edit would have turned over: a different design is
/// refused, never shown as the edited one.
pub fn edit_dimension(
    sketch: &Sketch,
    id: &ConstraintId,
    value: f64,
    options: SolveOptions,
) -> Result<DimensionEdit, DimensionEditError> {
    use super::constraints::{ConstraintType, DimensionalUpdateError};
    validate_options(&options)?;
    let existing = sketch
        .all_constraints()
        .into_iter()
        .find(|c| c.id == *id)
        .ok_or(DimensionalUpdateError::NotFound(*id))?;
    let ConstraintType::Dimensional(dim) = &existing.constraint_type else {
        return Err(DimensionalUpdateError::NotDimensional(*id).into());
    };
    let old = dim
        .scalar()
        .ok_or(DimensionalUpdateError::UnsupportedVariant {
            variant: "CenterOfMass",
        })?;
    // Domain check before anything moves: a value the constraint
    // refuses leaves the sketch untouched.
    let mut probe = dim.clone();
    probe.set_scalar(value)?;

    let recorded = super::fold::orientations(sketch);
    let before = sketch.snapshot_entity_geometry();
    // Walk the value from `old` to `value` in `steps` solves, from the
    // configuration as it was; the last solve's report, and the mirror
    // choices it turned over (only judged when every constraint held).
    let attempt =
        |steps: usize| -> Result<(SketchSolveReport, Vec<ConstraintId>), DimensionEditError> {
            sketch.restore_entity_geometry(&before);
            let mut k = 1usize;
            loop {
                let at = if k == steps {
                    value
                } else {
                    old + (value - old) * (k as f64) / (steps as f64)
                };
                sketch.update_dimensional_value(id, at)?;
                let report = solve_internal(sketch, options, Vec::new())?;
                if !report.applied {
                    return Ok((report, Vec::new()));
                }
                if k == steps {
                    let folded = super::fold::flipped(sketch, &recorded);
                    return Ok((report, folded));
                }
                k += 1;
            }
        };
    let kept =
        |report: &SketchSolveReport, folded: &[ConstraintId]| report.applied && folded.is_empty();

    let (report, folded) = attempt(1)?;
    if kept(&report, &folded) {
        return Ok(DimensionEdit {
            kept: true,
            report,
            folded,
            steps: 1,
        });
    }
    for steps in [2usize, 4, 8, 16] {
        let (stepped, stepped_folded) = attempt(steps)?;
        if kept(&stepped, &stepped_folded) {
            return Ok(DimensionEdit {
                kept: true,
                report: stepped,
                folded: stepped_folded,
                steps,
            });
        }
    }
    // Nothing kept the design: back exactly as it was, and the direct
    // attempt says why.
    sketch.restore_entity_geometry(&before);
    sketch.update_dimensional_value(id, old)?;
    Ok(DimensionEdit {
        kept: false,
        report,
        folded,
        steps: 1,
    })
}

/// Analyse the sketch's degrees of freedom.
///
/// Returns a [`DofReport`] containing the same DOF accounting the
/// solver does in its over/under-constrained detector, adjudicated by
/// the Jacobian's numerical rank.
///
/// Two passes run on every call:
///
/// 1. a structural tally, O(entities + constraints), that sums
///    `degrees_of_freedom_removed()` per connected component; and
/// 2. the rank pass ([`diagnose_constraints`]) — an isolated
///    Newton solve plus a modified Gram-Schmidt scan of the Jacobian,
///    which is where `redundant` / `conflicts` come from and which
///    holds the veto over a `FullyConstrained` verdict (the tally
///    alone cannot tell "two DOFs removed" from "one DOF removed
///    twice").
///
/// The rank pass costs more than the tally, and three things keep the
/// gap bounded: the scan runs per block (the components below own
/// disjoint parameters, so the Jacobian is block-diagonal and a
/// per-block scan is bit-identical to a whole-matrix one),
/// differentiation is scoped to the perturbed parameter's own
/// component, and the Newton solve runs only when a dependent row
/// exists to classify. Measured (unoptimised build, best of five) on
/// the dimensioned plate in `tests/common/mod.rs`, the largest sketch
/// fixture in the suite — tally-only against the whole function:
///
/// | constraints | tally only | this function |
/// |-------------|------------|---------------|
/// | 30          | 0.11 ms    | 0.77 ms       |
/// | 100         | 0.22 ms    | 2.24 ms       |
/// | 300         | 0.60 ms    | 16.4 ms       |
///
/// `GET /api/csketch/{id}/dof` and `psketch_dof` pay that on every
/// call. It is paid deliberately: a fast verdict that cannot tell a
/// solved sketch from a contradictory one is not a verdict. The
/// remaining term at 300 constraints is the NUMERICAL Jacobian
/// (`params x rows` residual evaluations per component); analytic
/// gradients are the only route below it. The budgets that guard these
/// numbers live in `tests/sketch_dof_rank_scale.rs`.
///
/// Does not mutate the sketch.
pub fn analyze_dofs(sketch: &Sketch) -> DofReport {
    analyze_dofs_with_diagnosis(sketch, None)
}

/// [`analyze_dofs`], optionally reusing a [`ConstraintDiagnosis`] the
/// caller already computed.
///
/// `certify_sketch` runs the rank pass anyway, for its per-constraint
/// roles and conflict witnesses; handing that result in here is what
/// stops one certificate from paying for two identical scans of the
/// same Jacobian -- and, more importantly, is what makes
/// `cert.dof.status` and `cert.redundant_constraints` two readings of
/// ONE diagnosis instead of two that can disagree.
///
/// The supplied diagnosis is used only when the analysis skips no
/// entity. `collect_unsupported` returns an empty list today, so the
/// two solvers are the same solver over the same constraint set; the
/// guard is there so that stops being an assumption the moment a kind
/// becomes unsupported again.
pub(crate) fn analyze_dofs_with_diagnosis(
    sketch: &Sketch,
    supplied: Option<&ConstraintDiagnosis>,
) -> DofReport {
    use std::cmp::Ordering;
    use std::collections::HashMap;

    let mut total_free_dofs: usize = 0;
    let mut entities_analysed: usize = 0;

    // SKETCH-DCM #45 slice H4: alongside the per-kind DOF tally below,
    // build the connected-component graph directly — every analysed
    // entity is a node, `free_dofs_by_entity` remembers its own
    // per-kind count, and `shared_ref_edges` carries the SAME
    // shared-variable pairs `ConstraintSolver::split_components` uses
    // (derived segment/arc endpoints, shared circle/arc centers,
    // shared spline control points), read from the SAME classifiers
    // (`circle_shared_center`, `arc_solver_mode`,
    // `spline_shared_control_points`) this function already calls.
    //
    // This function is deliberately NOT routed through
    // `ConstraintSolver::component_probes()` (which is available,
    // `pub(crate)`, and already used by `sketch_certificate.rs`):
    // `component_probes` runs `dr_plan::plan_component` +
    // `analyze_constrainment` — a Fudos-Hoffmann discovery loop — per
    // component, which would break this function's own documented
    // contract ("computed in O(entities + constraints) so the UI can
    // react to constraint additions in real time", backing
    // `GET /api/csketch/{id}/dof`). `decompose::connected_components`
    // is the pure O(entities + constraints) union-find that gives
    // exactly the partition needed without paying for placement
    // discovery this endpoint never asked for.
    let mut nodes: Vec<EntityRef> = Vec::new();
    let mut shared_ref_edges: Vec<(EntityRef, EntityRef)> = Vec::new();
    let mut free_dofs_by_entity: HashMap<EntityRef, usize> = HashMap::new();

    // Points: 2 DOFs (x, y); 0 when fixed.
    for entry in sketch.points().iter() {
        entities_analysed += 1;
        let id = EntityRef::Point(*entry.key());
        nodes.push(id);
        let dofs = if entry.value().is_fixed { 0 } else { 2 };
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
    }
    // Lines: 4 DOFs (px, py, dx, dy) for an INDEPENDENT line. A segment
    // derived from two endpoint points (the shared-variable model,
    // `endpoints = Some(..)`) owns ZERO independent DOF — its geometry IS its
    // endpoints, already counted above. Counting a derived segment as 4 phantom
    // DOF left every sketch that contains a segment perpetually 4-DOF
    // under-constrained, so `FullyConstrained` could never be reported. The
    // solver's `populate_solver` already treats derived segments as parameter-
    // free, so this aligns the DOF count with what Newton-Raphson iterates.
    for entry in sketch.lines().iter() {
        entities_analysed += 1;
        let id = EntityRef::Line(*entry.key());
        nodes.push(id);
        let dofs = if entry.value().endpoints.is_none() {
            4
        } else {
            0
        };
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
        if let Some((start, end)) = entry.value().endpoints {
            shared_ref_edges.push((id, EntityRef::Point(start)));
            shared_ref_edges.push((id, EntityRef::Point(end)));
        }
    }
    // Circles: 3 DOFs (cx, cy, r) for an INDEPENDENT circle. A circle
    // whose center is a shared point (SKETCH-DCM #45 Slice 1,
    // `center_point = Some(..)` and the point still exists) owns ONE
    // private DOF — the radius; its center coordinates are counted
    // once, in the point, above. The classification is shared with
    // `populate_solver` (`circle_shared_center`) so the structural
    // count matches the solver's parameter vector exactly.
    for entry in sketch.circles().iter() {
        entities_analysed += 1;
        let id = EntityRef::Circle(*entry.key());
        nodes.push(id);
        let dofs = if let Some(center) = circle_shared_center(sketch, entry.value()) {
            shared_ref_edges.push((id, EntityRef::Point(center)));
            1
        } else {
            3
        };
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
    }
    // Arcs: 5 DOFs (cx, cy, r, start_angle, end_angle) for an
    // INDEPENDENT arc. Shared-variable arcs (SKETCH-DCM #45 Slice 1)
    // contribute only their PRIVATE parameters — the shared points
    // are counted above:
    //   - endpoint-derived arc: 1 DOF (center offset along the
    //     chord's perpendicular bisector; radius/center/angles all
    //     derive from the two shared points + that offset);
    //   - shared-center arc: 3 DOF (r, a0, a1).
    // Counting a shared arc as 5 would double-book its endpoint /
    // center coordinates and leave every slot profile permanently
    // "under-constrained" — the same phantom-DOF bug the derived
    // segment fix above killed for lines. The classification is
    // `arc_solver_mode`, shared with `populate_solver`, so the count
    // matches what Newton-Raphson actually iterates. `ccw` is not a
    // solver DOF — orientation is a discrete bit.
    for entry in sketch.arcs().iter() {
        entities_analysed += 1;
        let id = EntityRef::Arc(*entry.key());
        nodes.push(id);
        let dofs = match arc_solver_mode(sketch, entry.value()) {
            ArcSolverMode::SharedEndpoints { start, end, .. } => {
                shared_ref_edges.push((id, EntityRef::Point(start)));
                shared_ref_edges.push((id, EntityRef::Point(end)));
                1
            }
            ArcSolverMode::SharedCenter { center } => {
                shared_ref_edges.push((id, EntityRef::Point(center)));
                3
            }
            ArcSolverMode::Legacy => 5,
        };
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
    }
    // Rectangles: 5 DOFs (cx, cy, width, height, rotation). Matches
    // the solver-side `EntityState::rectangle` parameter layout
    // introduced in slice C-2. `ParametricRectangle2d` carries no
    // per-DOF fix flag today; the four corners are derived from
    // (center, width, height, rotation) on every read.
    for entry in sketch.rectangles().iter() {
        entities_analysed += 1;
        let id = EntityRef::Rectangle(*entry.key());
        nodes.push(id);
        total_free_dofs += 5;
        free_dofs_by_entity.insert(id, 5);
    }
    // Ellipses: 5 DOFs (cx, cy, semi_major, semi_minor, rotation).
    // Matches the solver-side `EntityState::ellipse` parameter
    // layout introduced in slice C-3. Counted as 5 regardless of
    // orientation — `ParametricEllipse2d::degrees_of_freedom`
    // returns 4 for axis-aligned ellipses, but the solver always
    // carries 5 free parameters and a user who wants axis-alignment
    // adds an explicit Horizontal constraint on the major axis. The
    // alternative — branching on a near-zero rotation — would
    // produce a flicker in the DOF badge as the rotation drifts
    // across the tolerance boundary during solving.
    for entry in sketch.ellipses().iter() {
        entities_analysed += 1;
        let id = EntityRef::Ellipse(*entry.key());
        nodes.push(id);
        total_free_dofs += 5;
        free_dofs_by_entity.insert(id, 5);
    }
    // Splines (B-Spline and NURBS): 2 DOFs per control point for a
    // LEGACY (parameter-carrying) spline. A shared-CP spline
    // (SKETCH-DCM #45 Slice 7, `control_point_ids = Some(..)` with
    // every point alive) owns ZERO private DOF — its geometry IS its
    // points, already counted above. Counting a shared spline as 2n
    // would double-book every control point and leave any organic
    // profile permanently "under-constrained" — the same phantom-DOF
    // bug the derived-segment (A.2) and shared-arc (Slice 1) fixes
    // killed. The classification is `spline_shared_control_points`,
    // shared with `populate_solver`, so the count matches what
    // Newton-Raphson actually iterates. Knots and (for NURBS)
    // weights are pinned in `SplineMetadata` either way.
    for entry in sketch.splines().iter() {
        entities_analysed += 1;
        let id = EntityRef::Spline(*entry.key());
        nodes.push(id);
        if let Some(cps) = spline_shared_control_points(sketch, entry.value()) {
            for cp in cps {
                shared_ref_edges.push((id, EntityRef::Point(cp)));
            }
            free_dofs_by_entity.insert(id, 0);
            continue;
        }
        let cp_count = match &entry.value().spline {
            Spline2d::BSpline(bs) => bs.control_points.len(),
            Spline2d::Nurbs(nurbs) => nurbs.control_points.len(),
        };
        let dofs = 2 * cp_count;
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
    }
    // Polylines: 2 DOFs per vertex.
    // Mirrors the solver-side `EntityState::polyline` parameter pack
    // registered by `populate_solver` — `is_closed` is pinned in
    // `PolylineMetadata` and never becomes a free DOF of
    // Newton-Raphson. The 2n count exactly matches
    // `ParametricPolyline2d::degrees_of_freedom`.
    for entry in sketch.polylines().iter() {
        entities_analysed += 1;
        let id = EntityRef::Polyline(*entry.key());
        nodes.push(id);
        let dofs = 2 * entry.value().polyline.vertices.len();
        total_free_dofs += dofs;
        free_dofs_by_entity.insert(id, dofs);
    }

    let entities_skipped = collect_unsupported(sketch);
    // HashSet for O(1) membership checks while iterating constraints.
    let skipped_set: std::collections::HashSet<EntityRef> =
        entities_skipped.iter().copied().collect();

    let all_constraints = sketch.all_constraints();
    let mut constraint_dofs_removed: usize = 0;
    let mut constraints_analysed: usize = 0;
    let mut constraints_skipped: usize = 0;
    let mut supported_constraints: Vec<&super::constraints::Constraint> = Vec::new();
    for c in &all_constraints {
        if c.entities.iter().any(|e| skipped_set.contains(e)) {
            // Constraint references at least one kind we can't yet
            // analyse — excluding it keeps the DOF arithmetic
            // mathematically honest (we'd otherwise subtract DOFs
            // from a system whose other side contributed 0).
            constraints_skipped += 1;
            continue;
        }
        constraint_dofs_removed += c.degrees_of_freedom_removed();
        constraints_analysed += 1;
        supported_constraints.push(c);
    }

    // SKETCH-DCM #45 slice H4: split into connected components and
    // fold PER COMPONENT — see `DofReport::status`'s doc for the full
    // rationale. `total_free_dofs` / `constraint_dofs_removed` above
    // are GLOBAL sums (kept for diagnostics/back-compat); they
    // partition exactly onto the components below (every node and
    // every supported constraint lands in exactly one component), so
    // summing the per-component tallies reproduces them — but `status`
    // is no longer derived by comparing those two globals directly.
    let constraint_entities: Vec<&[EntityRef]> = supported_constraints
        .iter()
        .map(|c| c.entities.as_slice())
        .collect();
    let graph_components =
        super::decompose::connected_components(&nodes, &shared_ref_edges, &constraint_entities);

    // The numerical rank pass runs UNCONDITIONALLY.
    //
    // A per-component DOF tally is a COUNT: it adds
    // `degrees_of_freedom_removed()` per constraint and compares the
    // sum to the component's free DOFs. It cannot tell "two DOFs
    // removed" from "one DOF removed twice" — a free point carrying
    // `XCoordinate(0.0)` TWICE reads 2 removed vs 2 free and folds to
    // `FullyConstrained` while y is untouched; the same point carrying
    // `XCoordinate(5.0)` + `XCoordinate(7.0)` reads identically on a
    // system with no solution at all. Skipping the diagnosis exactly
    // when the tally balances therefore skipped it in the one case the
    // tally cannot adjudicate. Only the Jacobian's rank can: it counts
    // INDEPENDENT rows, which is what "constrained" actually means.
    //
    // The earlier `has_invisible` gate (a constraint removing zero
    // structural DOF — a refused MomentOfInertia / unsupported-shape
    // Offset, or a violated one-sided inequality between fixed
    // geometry — is invisible to the count and must never hide behind
    // a balanced one) is subsumed: an always-on pass needs no such
    // trigger, and the zero-DOF constraint's verdict now reaches
    // `status`, not just the lists.
    //
    // The diagnostic builds an isolated `ConstraintSolver` populated
    // from the sketch's *current* entity state (which may or may not
    // be a converged solution). The solver's own DashMap is the only
    // mutable surface; the sketch is never written back. This keeps
    // `analyze_dofs` side-effect-free, matching its documented
    // contract.
    let diagnosis = match supplied {
        Some(d) if entities_skipped.is_empty() => d.clone(),
        _ => diagnose_constraints(sketch, &skipped_set),
    };
    // Constraints refused for their SHAPE get their own bucket and are
    // taken out of the rank pass's two lists. Their zero-gradient row
    // IS dependent, so the pass is right to flag it -- but reporting a
    // shape refusal as a "conflict" sends the reader looking for a
    // contradicting partner constraint that does not exist. See
    // `DofReport::unsupported`. They are equally excluded from
    // `comp_conflicting` below: a refusal must not be counted as
    // over-constraint excess, which would put a NUMBER on a conflict
    // set that has no second member.
    let unsupported: Vec<ConstraintId> = supported_constraints
        .iter()
        .filter(|c| !c.shape_is_defined())
        .map(|c| c.id)
        .collect();
    let unsupported_set: std::collections::HashSet<ConstraintId> =
        unsupported.iter().copied().collect();
    let redundant: Vec<ConstraintId> = diagnosis
        .redundant
        .iter()
        .copied()
        .filter(|id| !unsupported_set.contains(id))
        .collect();
    let conflicts: Vec<ConstraintId> = diagnosis
        .conflicts
        .iter()
        .copied()
        .filter(|id| !unsupported_set.contains(id))
        .collect();
    let conflict_set: std::collections::HashSet<ConstraintId> = conflicts.iter().copied().collect();
    // Per-constraint lookup of (block index, that block's DEFICIENCY):
    // how many of the block's parameters no independent constraint row
    // pins. The block INDEX is carried so a component spanning more
    // than one block sums each block exactly once -- blocks own
    // disjoint parameters, so their deficiencies add, and reading only
    // the first would under-report in the one direction a
    // `FullyConstrained` verdict must never be permissive about.
    let deficiency_of: HashMap<ConstraintId, (usize, usize)> = diagnosis
        .block_ranks
        .iter()
        .enumerate()
        .flat_map(|(index, b)| {
            b.constraints
                .iter()
                .map(move |id| (*id, (index, b.deficiency())))
        })
        .collect();

    let mut components: Vec<ComponentDof> = Vec::with_capacity(graph_components.len());
    let mut unverified_components: Vec<usize> = Vec::new();
    let mut any_over = false;
    let mut any_under = false;
    let mut over_excess: usize = 0;
    let mut under_deficit: usize = 0;
    for (index, component) in graph_components.iter().enumerate() {
        let comp_free_dofs: usize = component
            .entities
            .iter()
            .map(|e| free_dofs_by_entity.get(e).copied().unwrap_or(0))
            .sum();
        // One pass over the component's own constraints: the
        // structural tally, the conflicts the rank pass found among
        // them, and the deficiency its block reported.
        let mut comp_dofs_removed: usize = 0;
        let mut comp_conflicting: usize = 0;
        let mut comp_deficiency: usize = 0;
        let mut counted_blocks: Vec<usize> = Vec::new();
        let mut unverified = false;
        for c in component
            .constraint_indices
            .iter()
            .filter_map(|&i| supported_constraints.get(i))
        {
            comp_dofs_removed += c.degrees_of_freedom_removed();
            if conflict_set.contains(&c.id) {
                comp_conflicting += 1;
            }
            match deficiency_of.get(&c.id) {
                Some(&(block, deficiency)) => {
                    if !counted_blocks.contains(&block) {
                        counted_blocks.push(block);
                        comp_deficiency += deficiency;
                    }
                }
                // This component owns a constraint the rank pass never
                // blocked. Its deficiency is UNKNOWN, not zero.
                None => unverified = true,
            }
        }
        if unverified {
            unverified_components.push(index);
        }
        let structural = match comp_dofs_removed.cmp(&comp_free_dofs) {
            Ordering::Equal => DofStatus::FullyConstrained,
            Ordering::Less => DofStatus::UnderConstrained {
                dofs: comp_free_dofs - comp_dofs_removed,
            },
            Ordering::Greater => DofStatus::OverConstrained {
                conflicting_constraints: comp_dofs_removed - comp_free_dofs,
            },
        };
        // `FullyConstrained` is the one verdict the count may only
        // make with the rank pass's consent. The count asserts that as
        // many DOFs were removed as exist; only the rank says whether
        // they were removed by INDEPENDENT rows. The measure is the
        // block's DEFICIENCY (parameters minus rank), NOT the presence
        // of a redundant constraint: a system can carry redundant
        // EQUATIONS — more rows than parameters, some of them
        // dependent — and still pin every parameter, which is the
        // ordinary state of a patterned sketch whose instances repeat
        // an `Equal`. Counting flagged constraints instead mistakes a
        // spare equation for a free direction.
        //
        // Over outranks under here for the same reason it does in the
        // fold below — an unsatisfiable subset is a soundness
        // problem, slack is an incompleteness problem. The other two
        // verdicts are left as the structural count made them: they
        // already report the sketch as incomplete or surplus, and
        // re-deriving their magnitude would change numbers this slice
        // was not asked to change.
        let comp_status = match structural {
            DofStatus::FullyConstrained if comp_conflicting > 0 => DofStatus::OverConstrained {
                conflicting_constraints: comp_conflicting,
            },
            // Unmeasured is not measured-zero. A component whose rank
            // the pass could not read is refused the verdict outright
            // and falls back to claiming nothing was pinned.
            DofStatus::FullyConstrained if unverified => DofStatus::UnderConstrained {
                dofs: comp_free_dofs,
            },
            DofStatus::FullyConstrained if comp_deficiency > 0 => DofStatus::UnderConstrained {
                dofs: comp_deficiency,
            },
            other => other,
        };
        match comp_status {
            DofStatus::OverConstrained {
                conflicting_constraints,
            } => {
                any_over = true;
                over_excess += conflicting_constraints;
            }
            DofStatus::UnderConstrained { dofs } => {
                any_under = true;
                under_deficit += dofs;
            }
            DofStatus::FullyConstrained => {}
        }
        components.push(ComponentDof {
            component: index,
            entities: component.entities.len(),
            constraints: component.constraint_indices.len(),
            status: comp_status,
        });
    }

    // Precedence fold (spec: over ranks under — a conflict is a
    // soundness problem, slack is an incompleteness problem). Can
    // NEVER report `FullyConstrained` while any component is broken —
    // that is the property that kills the cancellation lie.
    let status = if any_over {
        DofStatus::OverConstrained {
            conflicting_constraints: over_excess,
        }
    } else if any_under {
        DofStatus::UnderConstrained {
            dofs: under_deficit,
        }
    } else {
        DofStatus::FullyConstrained
    };

    DofReport {
        total_free_dofs,
        constraint_dofs_removed,
        status,
        components,
        entities_analysed,
        constraints_analysed,
        constraints_skipped,
        entities_skipped,
        singular_configuration: diagnosis.singular_configuration(),
        unverified_components,
        redundant,
        conflicts,
        unsupported,
    }
}

/// Build a non-mutating `ConstraintSolver` snapshot of the sketch
/// and run its rank-revealing diagnosis. Only constraints whose
/// entire entity set is supported by the bridge are fed to the
/// solver — the rest contribute neither rows nor verdict so the
/// classification stays consistent with the DOF accounting above.
///
/// Returns the solver's [`ConstraintDiagnosis`] — the redundant and
/// conflicting id lists plus the Jacobian's rank and row count.
fn diagnose_constraints(
    sketch: &Sketch,
    skipped_set: &std::collections::HashSet<EntityRef>,
) -> ConstraintDiagnosis {
    let mut solver = ConstraintSolver::new();
    populate_solver(sketch, &solver);

    let mut diagnosable: Vec<super::constraints::Constraint> = Vec::new();
    for c in sketch.all_constraints().iter() {
        if c.entities.iter().any(|e| skipped_set.contains(e)) {
            continue;
        }
        diagnosable.push(c.clone());
    }
    if diagnosable.is_empty() {
        return ConstraintDiagnosis::default();
    }
    // The diagnosis is order-dependent: the FIRST row of a linearly
    // dependent set is the "essential" one and the rest are flagged.
    // So the row order is the answer, and it has to be a key two
    // PROCESSES agree on, not merely two calls. `ConstraintId` is a
    // random v4 uuid: sorting by it was stable within a run and
    // arbitrary between runs, so the same sketch named a different
    // redundant constraint on the next start — a certificate whose
    // witness moves is not a certificate. `Constraint::sequence` is
    // the sketch's own insertion order, which two processes building
    // the sketch the same way both reproduce.
    //
    // `sketch.all_constraints()` already returns this order; the sort
    // is kept so the invariant holds locally and does not depend on a
    // caller's choice of accessor.
    diagnosable.sort_by_key(|c| c.sequence);
    solver.set_constraints(diagnosable);

    // Rank the system FIRST, at the sketch's own configuration — that
    // is the configuration the report describes, and the scan is what
    // decides whether the rest of the work is needed at all.
    let profile = solver.rank_profile();

    // Newton-Raphson runs only when the scan found a generically
    // dependent row. It is needed for those: a constraint that happens
    // to be satisfied by the initial guess (residual = 0) would be
    // classified *redundant* even when it belongs to an inconsistent
    // set — three `XCoordinate` constraints with values {3, 7, 9} on a
    // point initially at x=3. Solving first pushes the point to the
    // regularised least-squares minimum, so every dependent row
    // carries a non-zero residual and the conflict classifier produces
    // the same count regardless of which row the caller inserted
    // first.
    //
    // When nothing is dependent there is nothing to split by residual:
    // `redundant` and `conflicts` are empty whatever the geometry says,
    // and the solve is pure cost. That is the common case (a correctly
    // dimensioned sketch), and skipping it there is the single largest
    // saving in this function.
    //
    // The solver mutates only its internal `entity_state`; the sketch
    // is never written back, so `analyze_dofs` stays side-effect-free.
    if profile.has_dependent_rows() {
        let _ = solver.solve();
    }
    solver.diagnose_from(&profile)
}

// ── Internal: shared solve path + drag-constraint synthesis ────────

/// Run the bridge with an optional list of additional constraints
/// stacked on top of the sketch's persisted constraint set.
///
/// Extras are NOT persisted into the sketch — they exist for the
/// duration of this call only, which is what makes least-squares
/// drag transparent: the user's drag pull does not pollute the
/// sketch's `ConstraintStore`.
fn solve_internal(
    sketch: &Sketch,
    options: SolveOptions,
    extra_constraints: Vec<super::constraints::Constraint>,
) -> Result<SketchSolveReport, SketchSolveError> {
    solve_settling(sketch, options, extra_constraints).map(|(report, _)| report)
}

/// [`solve_internal`], also naming the entities whose geometry was
/// held back (see below) so a drag can tell whether its own point was.
fn solve_settling(
    sketch: &Sketch,
    options: SolveOptions,
    extra_constraints: Vec<super::constraints::Constraint>,
) -> Result<(SketchSolveReport, HashSet<EntityRef>), SketchSolveError> {
    validate_options(&options)?;

    let mut solver = ConstraintSolver::new();
    solver.set_max_iterations(options.max_iterations);
    solver.set_tolerance(options.tolerance);
    solver.set_damping_factor(options.damping_factor);

    let entities_solved = populate_solver(sketch, &solver);
    let entities_skipped = collect_unsupported(sketch);

    // A drag's temporary pull rows may stay unmet (that is what an
    // unreachable cursor means); the sketch's own constraints may not.
    let pull_ids: HashSet<ConstraintId> = extra_constraints.iter().map(|c| c.id).collect();
    let mut constraints = sketch.all_constraints();
    constraints.extend(extra_constraints);
    let constraints_solved = constraints.len();
    solver.set_constraints(constraints);

    let mut result: SolverResult = solver.solve();

    // Only a solution enters the sketch. A component that leaves one
    // of the sketch's own constraints violated — a conflict's
    // least-squares compromise, an iteration cap hit half way, a pull
    // that bent a rigid constraint — has no solution to write, so its
    // entities keep the geometry they had. Components share no
    // variable, so every other component's result is a solution of its
    // own and is written. `Unstable` writes nothing at all: a
    // non-finite residual does not compare above tolerance, so it
    // cannot show as a violation.
    let violated: HashSet<ConstraintId> = result
        .violations
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !pull_ids.contains(id))
        .collect();
    let unstable = matches!(result.status, SolverStatus::Unstable);
    let held_back: HashSet<EntityRef> = if unstable {
        result.entity_updates.keys().copied().collect()
    } else {
        solver.entities_sharing_a_component_with(&violated)
    };
    result
        .entity_updates
        .retain(|entity, _| !held_back.contains(entity));
    apply_solver_result(sketch, &result);
    let applied = violated.is_empty() && !unstable;
    let dof = analyze_dofs(sketch);
    let status = rank_verdict(result.status, &result.violations, &dof);

    Ok((
        SketchSolveReport {
            status,
            violations: result.violations,
            solve_time_ms: result.solve_time_ms,
            entities_solved,
            constraints_solved,
            entities_skipped,
            dof: Some(dof),
            applied,
        },
        held_back,
    ))
}

/// The solve verdict a caller sees (SK-C4): Newton's outcome where the
/// solve failed, the Jacobian-RANK verdict where it held.
///
/// `ConstraintSolver::solve` grades a converged system by COUNT, which
/// cannot tell two DOFs removed from one DOF removed twice: a free point
/// carrying `XCoordinate(0)` twice read `Converged` — fully constrained —
/// while its y slid freely. The DOF report's verdict is the count
/// adjudicated by rank (`analyze_dofs`), so once every constraint holds
/// it decides: `UnderConstrained` and `OverConstrained` take the rank's
/// numbers; `FullyConstrained` keeps the solver's own status. On a plain
/// solve that is `Converged`, with its iteration count (rank fully
/// constrained implies the count balanced). On a drag the solver's count
/// also holds the temporary pull rows, so a drag that lands exactly on a
/// fully constrained sketch keeps the count's word; the `dof` report
/// beside it is the sketch's own.
///
/// A failed solve — `Unstable`, `NotConverged`, or a residual left on a
/// conflicting over-constrained set (violations present) — keeps its own
/// status: no DOF verdict may present an unsolved sketch as solved.
fn rank_verdict(
    solver_status: SolverStatus,
    violations: &[(ConstraintId, f64)],
    dof: &DofReport,
) -> SolverStatus {
    let held = match solver_status {
        SolverStatus::Unstable | SolverStatus::NotConverged { .. } => false,
        SolverStatus::Converged { .. }
        | SolverStatus::UnderConstrained { .. }
        | SolverStatus::OverConstrained { .. } => violations.is_empty(),
    };
    if !held {
        return solver_status;
    }
    match dof.status {
        DofStatus::FullyConstrained => solver_status,
        DofStatus::UnderConstrained { dofs } => SolverStatus::UnderConstrained {
            degrees_of_freedom: dofs,
        },
        DofStatus::OverConstrained {
            conflicting_constraints,
        } => SolverStatus::OverConstrained {
            conflicting_constraints,
        },
    }
}

/// Validate the (entity, target) pair and synthesise the temporary
/// X/Y-coordinate constraints that pull `dragged` toward `target`.
fn build_drag_constraints(
    sketch: &Sketch,
    dragged: EntityRef,
    target: DragTarget,
) -> Result<Vec<super::constraints::Constraint>, SketchSolveError> {
    use super::constraints::{Constraint, ConstraintPriority, DimensionalConstraint};

    match (dragged, target) {
        (EntityRef::Point(point_id), DragTarget::Point(target_pos)) => {
            let entry = sketch
                .points()
                .get(&point_id)
                .ok_or(SketchSolveError::DragEntityNotFound { entity: dragged })?;
            if entry.value().is_fixed {
                return Err(SketchSolveError::DragEntityFixed { entity: dragged });
            }
            // Drop the DashMap read guard before constructing the
            // returned vector so we don't hold it across the alloc.
            drop(entry);
            // Synthesised drag constraints are intentionally `Low`
            // priority — soft pulls, not rigid pins. The constraint
            // solver's priority-weighted least-squares treats them
            // as dominated by any `Required`/`High` constraint the
            // sketch already carries, so a drag toward an
            // unreachable cursor lands on the closest reachable
            // point (e.g. the intersection of the drag direction
            // with a distance circle). This matches Fusion /
            // SolveSpace drag semantics.
            let x_constraint = Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(target_pos.x),
                vec![EntityRef::Point(point_id)],
                ConstraintPriority::Low,
            );
            let y_constraint = Constraint::new_dimensional(
                DimensionalConstraint::YCoordinate(target_pos.y),
                vec![EntityRef::Point(point_id)],
                ConstraintPriority::Low,
            );
            Ok(vec![x_constraint, y_constraint])
        }
        // Slice B-2 only supports dragging points. Lines/circles
        // will gain drag targets when the frontend grows handles
        // for them; for now we reject the call rather than silently
        // produce a no-op solve.
        (entity, _) => Err(SketchSolveError::DragTargetKindMismatch {
            entity,
            target_kind: target.kind().to_string(),
        }),
    }
}

// ── Internal helpers ───────────────────────────────────────────────

fn validate_options(options: &SolveOptions) -> Result<(), SketchSolveError> {
    if options.max_iterations == 0 {
        return Err(SketchSolveError::InvalidMaxIterations);
    }
    if !(options.tolerance > 0.0) {
        return Err(SketchSolveError::InvalidTolerance {
            value: options.tolerance,
        });
    }
    if !(options.damping_factor > 0.0 && options.damping_factor <= 1.0) {
        return Err(SketchSolveError::InvalidDamping {
            value: options.damping_factor,
        });
    }
    Ok(())
}

/// How the solver bridge registers an arc (SKETCH-DCM #45 Slice 1).
///
/// The classifier is THE single source of truth shared by
/// [`populate_solver`] (which parameters the solver iterates) and
/// [`analyze_dofs`] (how many DOFs the arc contributes) — computing
/// the mode in one place is what keeps the structural DOF count and
/// the Jacobian's column count in lock-step.
enum ArcSolverMode {
    /// Endpoints are shared points: 1 private DOF (the center's
    /// signed offset along the chord's perpendicular bisector —
    /// see `EntityState::arc_between`).
    SharedEndpoints {
        start: super::Point2dId,
        end: super::Point2dId,
        center_offset: f64,
    },
    /// Center is a shared point: 3 private DOF (r, a0, a1).
    SharedCenter { center: super::Point2dId },
    /// No shared refs (or refs unusable): private 5-parameter arc,
    /// byte-identical to pre-Slice-1 behaviour.
    Legacy,
}

/// Classify an arc's solver registration mode.
///
/// Shared endpoints take PRECEDENCE over a shared center (both set is
/// unreachable through the creation API; honouring both would need an
/// implicit equidistance residual — refused, see
/// `ParametricArc2d::center_point`). A shared ref degrades to the
/// next mode when its point has been deleted, or — for endpoints —
/// when the chord is degenerate (points coincident within
/// `STRICT_TOLERANCE`), because the chord-offset parameterization has
/// no frame there.
fn arc_solver_mode(sketch: &Sketch, arc: &ParametricArc2d) -> ArcSolverMode {
    use crate::math::tolerance::STRICT_TOLERANCE;

    if let Some((start_id, end_id)) = arc.endpoints {
        if let (Some(s), Some(e)) = (sketch.get_point(&start_id), sketch.get_point(&end_id)) {
            let chord = Vector2d::new(e.x - s.x, e.y - s.y);
            let chord_len = chord.magnitude();
            if chord_len >= STRICT_TOLERANCE.distance() {
                // Project the CURRENT center onto the chord frame to
                // seed the offset parameter: t = (C − M) · p̂ with
                // p̂ the chord's left-hand unit perpendicular. The
                // round-trip (write-back computes C = M + t·p̂) is the
                // identity for a center already on the bisector, and
                // snaps a stale center onto it otherwise — the arc
                // cannot disagree with its shared points.
                let u = Vector2d::new(chord.x / chord_len, chord.y / chord_len);
                let perp = Vector2d::new(-u.y, u.x);
                let mid_x = (s.x + e.x) / 2.0;
                let mid_y = (s.y + e.y) / 2.0;
                let center_offset =
                    (arc.arc.center.x - mid_x) * perp.x + (arc.arc.center.y - mid_y) * perp.y;
                return ArcSolverMode::SharedEndpoints {
                    start: start_id,
                    end: end_id,
                    center_offset,
                };
            }
        }
    }
    if let Some(center_id) = arc.center_point {
        if sketch.points().contains_key(&center_id) {
            return ArcSolverMode::SharedCenter { center: center_id };
        }
    }
    ArcSolverMode::Legacy
}

/// Shared-center ref of a circle, iff the referenced point still
/// exists. Shared by [`populate_solver`] and [`analyze_dofs`] — same
/// lock-step rationale as [`arc_solver_mode`].
fn circle_shared_center(sketch: &Sketch, circle: &ParametricCircle2d) -> Option<super::Point2dId> {
    circle
        .center_point
        .filter(|id| sketch.points().contains_key(id))
}

/// Shared control-point ids of a spline, iff EVERY referenced point
/// still exists and the count matches the stored geometry (SKETCH-DCM
/// #45 Slice 7). Shared by [`populate_solver`] and [`analyze_dofs`] —
/// the lock-step classifier keeps the structural DOF count and the
/// solver's Jacobian columns from ever drifting apart. A spline whose
/// linkage is broken (deleted point, count mismatch) degrades to the
/// legacy parameter-carrying path.
fn spline_shared_control_points(
    sketch: &Sketch,
    spline: &ParametricSpline2d,
) -> Option<Vec<super::Point2dId>> {
    let ids = spline.control_point_ids.as_ref()?;
    if ids.len() != spline.spline.control_point_count() {
        return None;
    }
    if !ids.iter().all(|id| sketch.points().contains_key(id)) {
        return None;
    }
    Some(ids.clone())
}

/// Register every supported entity with the solver, IN THE ORDER THE
/// SKETCH RECEIVED THEM.
///
/// Returns the count of entities registered. Points, lines, circles,
/// and arcs are supported; other kinds are skipped (see
/// [`collect_unsupported`]).
///
/// # Why the order is part of the contract (Task 48)
///
/// [`ConstraintSolver::add_entity`] stamps each entity with the
/// solver's own insertion sequence, and that sequence is what orders
/// the Jacobian's COLUMNS. Columns are not a listing key: the
/// rank-revealing Gram-Schmidt sums its projection over them, and the
/// Newton step's elimination pivots on `JT.J`, so a permuted column
/// order changes both in the last bits. Registering in the walk order
/// of the sketch's eight uuid-keyed `DashMap`s would therefore hand
/// the solver a fresh column layout on every process, which is exactly
/// the reproducibility the certificate claims.
///
/// So the per-kind arms below COLLECT rather than register, and the
/// single registration pass at the end sorts what they collected by
/// [`Sketch::entity_sequence`] before calling `add_entity`. The
/// collection order is still the maps' hash order; that sort is what
/// removes it. It is stable and keyed on the sketch sequence alone, so
/// entities the sketch never stamped (none today -- every insertion
/// site stamps) would land together at the end in map order rather
/// than displacing a stamped entity.
fn populate_solver(sketch: &Sketch, solver: &ConstraintSolver) -> usize {
    let mut registered = 0usize;
    let mut pending: Vec<(EntityRef, EntityState)> = Vec::new();
    let mut register = |entity: EntityRef, state: EntityState| pending.push((entity, state));

    for entry in sketch.points().iter() {
        let id = *entry.key();
        let p: &ParametricPoint2d = entry.value();
        register(
            EntityRef::Point(id),
            EntityState::point(p.position, p.is_fixed),
        );
        registered += 1;
    }

    for entry in sketch.lines().iter() {
        let id = *entry.key();
        let line: &ParametricLine2d = entry.value();
        // SHARED-VARIABLE MODEL (SKETCH-DCM A.2): a segment that knows
        // its endpoint points registers as a DERIVED entity — zero own
        // DOF, geometry computed from the points' live solver state.
        // This is what couples Horizontal(line) to Distance(point,
        // point): both now differentiate against the same variables.
        // Guard on both points still existing; a segment whose points
        // were deleted degrades to the legacy private-geometry path.
        if let (LineGeometry::Segment(_), Some((start_id, end_id))) =
            (&line.geometry, line.endpoints)
        {
            if sketch.points().contains_key(&start_id) && sketch.points().contains_key(&end_id) {
                register(
                    EntityRef::Line(id),
                    EntityState::segment_between(
                        EntityRef::Point(start_id),
                        EntityRef::Point(end_id),
                    ),
                );
                registered += 1;
                continue;
            }
        }
        let (point, direction) = line_to_point_direction(&line.geometry);
        // Lines have no per-DOF fix flags today; pass `false` so the
        // solver treats all four params as free unless an explicit
        // dimensional/positional constraint pins them.
        register(
            EntityRef::Line(id),
            EntityState::line(point, direction, false, false),
        );
        registered += 1;
    }

    for entry in sketch.circles().iter() {
        let id = *entry.key();
        let circle: &ParametricCircle2d = entry.value();
        // SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 1): a circle
        // that knows its center point registers as a DERIVED entity —
        // one private DOF (the radius), center read from the point's
        // live solver state. This is what makes two circles on the
        // same point concentric BY CONSTRUCTION, and a drag of the
        // point move every circle centered on it. A circle whose
        // center point was deleted degrades to the legacy 3-parameter
        // path.
        if let Some(center_id) = circle_shared_center(sketch, circle) {
            register(
                EntityRef::Circle(id),
                EntityState::circle_centered(EntityRef::Point(center_id), circle.circle.radius),
            );
            registered += 1;
            continue;
        }
        register(
            EntityRef::Circle(id),
            EntityState::circle(circle.circle.center, circle.circle.radius, false, false),
        );
        registered += 1;
    }

    for entry in sketch.arcs().iter() {
        let id = *entry.key();
        let arc: &ParametricArc2d = entry.value();
        // SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 1): arcs with
        // shared refs register as DERIVED entities — see
        // [`arc_solver_mode`] for the classification and
        // `EntityState::arc_between` for the chord-offset
        // parameterization. `ccw` is never a solver parameter
        // (orientation is a discrete bit, not a continuously-varying
        // scalar); the bridge preserves it across solve cycles in
        // [`apply_solver_result`].
        match arc_solver_mode(sketch, arc) {
            ArcSolverMode::SharedEndpoints {
                start,
                end,
                center_offset,
            } => {
                register(
                    EntityRef::Arc(id),
                    EntityState::arc_between(
                        EntityRef::Point(start),
                        EntityRef::Point(end),
                        center_offset,
                    )
                    .with_arc_ccw(arc.arc.ccw),
                );
            }
            ArcSolverMode::SharedCenter { center } => {
                register(
                    EntityRef::Arc(id),
                    EntityState::arc_centered(
                        EntityRef::Point(center),
                        arc.arc.radius,
                        arc.arc.start_angle,
                        arc.arc.end_angle,
                    )
                    .with_arc_ccw(arc.arc.ccw),
                );
            }
            ArcSolverMode::Legacy => {
                // Arcs have no per-DOF fix flags today — pass `false`
                // for every group so the solver treats
                // center/radius/angles as free unless a dimensional
                // or positional constraint pins them.
                register(
                    EntityRef::Arc(id),
                    EntityState::arc(
                        arc.arc.center,
                        arc.arc.radius,
                        arc.arc.start_angle,
                        arc.arc.end_angle,
                        false,
                        false,
                        false,
                    )
                    .with_arc_ccw(arc.arc.ccw),
                );
            }
        }
        registered += 1;
    }

    for entry in sketch.rectangles().iter() {
        let id = *entry.key();
        let rect: &ParametricRectangle2d = entry.value();
        // Rectangles have no per-DOF fix flags on the parametric
        // wrapper (only `is_construction`), matching the line / circle
        // / arc convention. All five DOFs (center.x, center.y, width,
        // height, rotation) start free; explicit dimensional or
        // positional constraints can pin them downstream.
        register(
            EntityRef::Rectangle(id),
            EntityState::rectangle(
                rect.rectangle.center,
                rect.rectangle.width,
                rect.rectangle.height,
                rect.rectangle.rotation,
                false,
                false,
                false,
                false,
            ),
        );
        registered += 1;
    }

    for entry in sketch.ellipses().iter() {
        let id = *entry.key();
        let ellipse: &ParametricEllipse2d = entry.value();
        // Ellipses have no per-DOF fix flags on the parametric
        // wrapper (only `is_construction`), matching every other
        // supported kind. All five DOFs (center.x, center.y,
        // semi_major, semi_minor, rotation) start free; explicit
        // dimensional or positional constraints can pin them
        // downstream. The `semi_major >= semi_minor` convention is
        // enforced only on write-back through `Ellipse2d::new`, not
        // inside the solver — keeping the two axes independent
        // floats during iteration keeps the Jacobian well-conditioned.
        register(
            EntityRef::Ellipse(id),
            EntityState::ellipse(
                ellipse.ellipse.center,
                ellipse.ellipse.semi_major,
                ellipse.ellipse.semi_minor,
                ellipse.ellipse.rotation,
                false,
                false,
                false,
                false,
            ),
        );
        registered += 1;
    }

    for entry in sketch.splines().iter() {
        let id = *entry.key();
        let spline: &ParametricSpline2d = entry.value();
        // SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 7): a spline
        // whose control points are shared point entities registers as
        // a DERIVED entity — zero own DOF, geometry computed from the
        // points' live solver state. This is what makes a Distance
        // dimension on a control point and a PointOnCurve residual on
        // the spline pull on the SAME unknowns, and what lets a
        // control-point drag reshape the curve. A broken linkage
        // degrades to the legacy parameter-carrying path below.
        if let Some(ids) = spline_shared_control_points(sketch, spline) {
            let (degree, knots, weights) = match &spline.spline {
                Spline2d::BSpline(bs) => (bs.degree, bs.knots.clone(), None),
                Spline2d::Nurbs(nurbs) => (
                    nurbs.degree,
                    nurbs.knots.clone(),
                    Some(nurbs.weights.clone()),
                ),
            };
            register(
                EntityRef::Spline(id),
                EntityState::spline_shared(
                    degree,
                    knots,
                    weights,
                    ids.into_iter().map(EntityRef::Point).collect(),
                ),
            );
            registered += 1;
            continue;
        }
        // Spline registration (slice C-4-b). The solver's parameter
        // pack is 2n entries regardless of rationality — weights and
        // knots are pinned in `SplineMetadata`, so the solver only
        // moves control-point coordinates. NURBS uses the rational
        // dispatch path (`NurbsCurve2d::closest_point` + `tangent`);
        // B-Spline uses the non-rational path. Per-CP fix flags are
        // not yet exposed; every CP starts free and can be pinned by
        // explicit Coincident-to-fixed-point constraints downstream.
        let state = match &spline.spline {
            Spline2d::BSpline(bs) => EntityState::spline_bspline(
                bs.degree,
                bs.control_points.clone(),
                bs.knots.clone(),
                false,
            ),
            Spline2d::Nurbs(nurbs) => EntityState::spline_nurbs(
                nurbs.degree,
                nurbs.control_points.clone(),
                nurbs.weights.clone(),
                nurbs.knots.clone(),
                false,
            ),
        };
        register(EntityRef::Spline(id), state);
        registered += 1;
    }

    for entry in sketch.polylines().iter() {
        let id = *entry.key();
        let polyline = entry.value();
        // Polyline registration (slice C-5). The solver's parameter
        // pack is 2n entries for n vertices; `is_closed` is pinned in
        // `PolylineMetadata` because flipping it is a structural edit
        // (adds or removes the wrap-around segment). Per-vertex fix
        // flags are not yet exposed; every vertex starts free and can
        // be pinned by explicit Coincident-to-fixed-point constraints
        // downstream.
        let state = EntityState::polyline(
            polyline.polyline.vertices.clone(),
            polyline.polyline.is_closed,
            false,
        );
        register(EntityRef::Polyline(id), state);
        registered += 1;
    }

    // The one registration pass. `register` above is a pure collector,
    // so this sort is the ONLY thing that decides the solver's entity
    // sequence -- and therefore its Jacobian column layout. The
    // collector's borrow of `pending` ends at its last call above.
    pending.sort_by_key(|(entity, _)| sketch.entity_sequence(entity));
    for (entity, state) in pending {
        solver.add_entity(entity, state);
    }

    registered
}

/// Collect `EntityRef`s for entities whose kinds are unsupported by
/// the current bridge.
///
/// As of slice C-5 every sketch-entity kind (Point, Line, Circle, Arc,
/// Rectangle, Ellipse, Spline, Polyline) has an `EntityState`
/// constructor and a registration arm in
/// [`populate_solver`] — this function therefore returns an empty
/// vector. The infrastructure (collection + propagation through
/// `entities_skipped` and `constraints_skipped`) is kept so a future
/// new kind can be added without re-introducing the plumbing: a
/// single `for entry in sketch.<new_kind>s().iter()` push into
/// `skipped` is all that's needed.
///
/// The `_sketch` parameter is intentionally unused right now; renaming
/// the argument (rather than removing it) keeps the signature stable
/// for the future-new-kind path so callers don't need to change.
fn collect_unsupported(_sketch: &Sketch) -> Vec<EntityRef> {
    Vec::new()
}

/// Translate a `LineGeometry` variant into the (point, direction)
/// pair the solver's `EntityState::line` expects.
///
/// The solver stores 4 scalars per line: `[px, py, dx, dy]`. The
/// "direction" component is treated as a raw vector by every
/// constraint evaluator in the solver — it is not assumed to be
/// unit-length. For segments we therefore pass `direction = end - start`
/// so reconstructing the segment after the solve is loss-free
/// (see [`apply_solver_result`]).
fn line_to_point_direction(geometry: &LineGeometry) -> (Point2d, Vector2d) {
    match geometry {
        LineGeometry::Infinite(l) => (l.point, l.direction),
        LineGeometry::Ray(r) => (r.origin, r.direction),
        LineGeometry::Segment(s) => (
            s.start,
            Vector2d::new(s.end.x - s.start.x, s.end.y - s.start.y),
        ),
    }
}

/// Write solver outputs back onto the sketch's parametric entities.
///
/// Entity IDs are preserved; only the geometric fields are updated.
/// For arcs the `ccw` orientation bit is preserved as well — the
/// solver does not own it. Shared-variable circles/arcs (SKETCH-DCM
/// #45 Slice 1) arrive through the same `EntityUpdate::Circle` /
/// `EntityUpdate::Arc` arms, but their payloads were COMPUTED from
/// the shared points' solved state inside the solver
/// (`get_entity_updates`), so the written-back geometry agrees with
/// the points by construction — the same single-source-of-truth
/// contract the derived-segment sync pass below enforces for lines.
/// Updates for kinds the bridge did not register (polyline) cannot
/// appear here because we never called `add_entity` for them;
/// defensive matches are still in place to avoid panics if the
/// solver ever starts returning them.
fn apply_solver_result(sketch: &Sketch, result: &SolverResult) {
    for (entity_ref, update) in &result.entity_updates {
        match (entity_ref, update) {
            (EntityRef::Point(id), EntityUpdate::Point(new_pos)) => {
                if let Some(mut entry) = sketch.points().get_mut(id) {
                    entry.value_mut().position = *new_pos;
                }
            }
            (EntityRef::Line(id), EntityUpdate::Line(point, direction)) => {
                if let Some(mut entry) = sketch.lines().get_mut(id) {
                    let new_geometry =
                        apply_line_update(&entry.value().geometry, *point, *direction);
                    entry.value_mut().geometry = new_geometry;
                }
            }
            (EntityRef::Circle(id), EntityUpdate::Circle(center, radius)) => {
                if let Some(mut entry) = sketch.circles().get_mut(id) {
                    entry.value_mut().circle = Circle2d {
                        center: *center,
                        radius: *radius,
                    };
                }
            }
            (EntityRef::Arc(id), EntityUpdate::Arc(center, radius, start_angle, end_angle)) => {
                if let Some(mut entry) = sketch.arcs().get_mut(id) {
                    // ID and `ccw` flag are preserved — the solver
                    // does not own the orientation bit (see
                    // `EntityState::arc` doc) and the bridge keeps
                    // it stable across solve cycles.
                    let arc = &mut entry.value_mut().arc;
                    arc.center = *center;
                    arc.radius = *radius;
                    arc.start_angle = *start_angle;
                    arc.end_angle = *end_angle;
                }
            }
            (
                EntityRef::Rectangle(id),
                EntityUpdate::Rectangle(center, width, height, rotation),
            ) => {
                if let Some(mut entry) = sketch.rectangles().get_mut(id) {
                    // Use `Rectangle2d::new_rotated` rather than
                    // mutating the struct in place so the
                    // width > tolerance / height > tolerance
                    // invariants live in one place. If the solver
                    // pushes the dimensions through zero (which would
                    // happen on a wildly under-constrained sketch),
                    // the constructor returns Err and we leave the
                    // prior geometry intact — better UX than a
                    // panic and aligns with the "preserve identity,
                    // never poison the store" convention.
                    if let Ok(updated) =
                        Rectangle2d::new_rotated(*center, *width, *height, *rotation)
                    {
                        entry.value_mut().rectangle = updated;
                    }
                }
            }
            (EntityRef::Spline(id), EntityUpdate::Parameters(params)) => {
                if let Some(mut entry) = sketch.splines().get_mut(id) {
                    // Solver returns a flat `[x0, y0, x1, y1, …]`
                    // pack — same layout the registration loop
                    // packed control points into. Degree, knots, and
                    // (for NURBS) weights are pinned in
                    // `SplineMetadata` on the solver side, so they
                    // are preserved here by reading them from the
                    // prior geometry rather than the update payload.
                    //
                    // A parameter-count mismatch (e.g. the solver
                    // returning fewer/more floats than the current
                    // CP count) or a curve-validation failure on
                    // reconstruction leaves the prior geometry
                    // intact — same "preserve identity, never poison
                    // the store" convention used for rectangle /
                    // ellipse write-back.
                    if params.len() % 2 != 0 {
                        continue;
                    }
                    let expected_cps = params.len() / 2;
                    let mut new_ctrl = Vec::with_capacity(expected_cps);
                    for i in 0..expected_cps {
                        let base = i * 2;
                        new_ctrl.push(Point2d::new(params[base], params[base + 1]));
                    }
                    let updated = match &entry.value().spline {
                        Spline2d::BSpline(bs) => {
                            if new_ctrl.len() != bs.control_points.len() {
                                None
                            } else {
                                BSpline2d::new(bs.degree, new_ctrl, bs.knots.clone())
                                    .ok()
                                    .map(Spline2d::BSpline)
                            }
                        }
                        Spline2d::Nurbs(nurbs) => {
                            if new_ctrl.len() != nurbs.control_points.len() {
                                None
                            } else {
                                NurbsCurve2d::new(
                                    nurbs.degree,
                                    new_ctrl,
                                    nurbs.weights.clone(),
                                    nurbs.knots.clone(),
                                )
                                .ok()
                                .map(Spline2d::Nurbs)
                            }
                        }
                    };
                    if let Some(s) = updated {
                        entry.value_mut().spline = s;
                    }
                }
            }
            (EntityRef::Polyline(id), EntityUpdate::Parameters(params)) => {
                if let Some(mut entry) = sketch.polylines().get_mut(id) {
                    // Solver returns a flat `[x0, y0, x1, y1, …]`
                    // pack — same layout the registration loop
                    // packed vertices into. `is_closed` is pinned in
                    // `PolylineMetadata` on the solver side, so it is
                    // preserved here by reading it from the prior
                    // geometry rather than the update payload.
                    //
                    // A parameter-count mismatch (e.g. the solver
                    // returning fewer/more floats than the current
                    // vertex count) or a `Polyline2d::new` validation
                    // failure (coincident consecutive vertices that
                    // the solver drifted into) leaves the prior
                    // geometry intact — same "preserve identity,
                    // never poison the store" convention used for
                    // rectangle / ellipse / spline write-back.
                    if params.len() % 2 != 0 {
                        continue;
                    }
                    let expected = params.len() / 2;
                    let current_len = entry.value().polyline.vertices.len();
                    if expected != current_len {
                        continue;
                    }
                    let mut new_vertices = Vec::with_capacity(expected);
                    for i in 0..expected {
                        let base = i * 2;
                        new_vertices.push(Point2d::new(params[base], params[base + 1]));
                    }
                    let is_closed = entry.value().polyline.is_closed;
                    if let Ok(updated) = Polyline2d::new(new_vertices, is_closed) {
                        entry.value_mut().polyline = updated;
                    }
                }
            }
            (
                EntityRef::Ellipse(id),
                EntityUpdate::Ellipse(center, semi_major, semi_minor, rotation),
            ) => {
                if let Some(mut entry) = sketch.ellipses().get_mut(id) {
                    // Use `Ellipse2d::new` rather than mutating the
                    // struct in place so the
                    // semi_major > tolerance / semi_minor > tolerance
                    // invariants live in one place. If the solver
                    // pushes either axis through zero (which would
                    // happen on a wildly under-constrained sketch),
                    // the constructor returns Err and we leave the
                    // prior geometry intact — same "preserve
                    // identity, never poison the store" convention
                    // used for rectangle write-back. The
                    // `semi_major >= semi_minor` normalisation (and
                    // the 90° rotation adjust when the swap fires)
                    // is also handled by the constructor, so the
                    // store never carries an un-normalised ellipse.
                    if let Ok(updated) =
                        Ellipse2d::new(*center, *semi_major, *semi_minor, *rotation)
                    {
                        entry.value_mut().ellipse = updated;
                    }
                }
            }
            // The remaining entity kinds are not registered by
            // `populate_solver` and therefore cannot legitimately
            // appear in `entity_updates`. If a future revision of
            // the solver ever surfaces one of them we drop it on the
            // floor rather than panicking — the unsolved entity
            // retains its prior geometry.
            _ => {}
        }
    }

    // SHARED-VARIABLE MODEL (SKETCH-DCM A.2): after every point update
    // has landed, rebuild each endpoint-linked segment's geometry from
    // its points' SOLVED positions. Derived lines emit no
    // EntityUpdate::Line (they own no parameters), so this pass is the
    // single writer of their geometry — the line cannot disagree with
    // its endpoints, which is the accuracy contract the csketch
    // extrude bridge and every downstream consumer rely on.
    for mut entry in sketch.lines().iter_mut() {
        let Some((start_id, end_id)) = entry.value().endpoints else {
            continue;
        };
        let (Some(a), Some(b)) = (
            sketch.points().get(&start_id).map(|p| p.value().position),
            sketch.points().get(&end_id).map(|p| p.value().position),
        ) else {
            continue;
        };
        if let Ok(segment) = LineSegment2d::new(a, b) {
            entry.value_mut().geometry = LineGeometry::Segment(segment);
        }
    }

    // SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 7): rebuild each
    // shared-CP spline's stored geometry from its points' SOLVED
    // positions — same single-writer contract as the segment pass
    // above. Shared splines emit no `EntityUpdate` (they own no
    // parameters), so this pass is the only writer of their geometry;
    // the stored control points are BITWISE the shared points'
    // positions. A broken linkage (deleted point, count mismatch)
    // leaves the prior geometry intact.
    for mut entry in sketch.splines().iter_mut() {
        let Some(ids) = entry.value().control_point_ids.clone() else {
            continue;
        };
        let mut cps = Vec::with_capacity(ids.len());
        let mut complete = true;
        for id in &ids {
            match sketch.points().get(id).map(|p| p.value().position) {
                Some(p) => cps.push(p),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete {
            continue;
        }
        let updated = match &entry.value().spline {
            Spline2d::BSpline(bs) if cps.len() == bs.control_points.len() => {
                BSpline2d::new(bs.degree, cps, bs.knots.clone())
                    .ok()
                    .map(Spline2d::BSpline)
            }
            Spline2d::Nurbs(nurbs) if cps.len() == nurbs.control_points.len() => NurbsCurve2d::new(
                nurbs.degree,
                cps,
                nurbs.weights.clone(),
                nurbs.knots.clone(),
            )
            .ok()
            .map(Spline2d::Nurbs),
            _ => None,
        };
        if let Some(spline) = updated {
            entry.value_mut().spline = spline;
        }
    }
}

/// Reconstruct a `LineGeometry` from solved `(point, direction)`.
///
/// For `Infinite` and `Ray` the parameters map straight back. For
/// `Segment` the bridge stored `direction = end - start`, so the
/// reconstructed end is `start + direction`.
fn apply_line_update(prior: &LineGeometry, point: Point2d, direction: Vector2d) -> LineGeometry {
    match prior {
        LineGeometry::Infinite(_) => LineGeometry::Infinite(Line2d { point, direction }),
        LineGeometry::Ray(_) => LineGeometry::Ray(Ray2d {
            origin: point,
            direction,
        }),
        LineGeometry::Segment(_) => LineGeometry::Segment(LineSegment2d {
            start: point,
            end: Point2d::new(point.x + direction.x, point.y + direction.y),
        }),
    }
}

// ── Tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    //! Bridge-level coverage for `solve()`.
    //!
    //! Unit tests exercise:
    //! - Option validation (`SolveOptions` rejection paths).
    //! - Entity population (counts match the sketch state).
    //! - Constraint propagation (sketch constraints reach the solver).
    //! - Write-back correctness (entities receive solved parameters
    //!   without changing their IDs).
    //! - Status mapping (`Converged` / `UnderConstrained` / …).
    //!
    //! Convergence-quality tests beyond these (e.g., difficult
    //! initial guesses, near-singular Jacobians) live in
    //! `constraint_solver::tests` and are not re-asserted here.
    #![allow(clippy::float_cmp)]
    #![allow(clippy::expect_used)]
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::sketch2d::constraints::{
        Constraint, ConstraintId, ConstraintPriority, DimensionalConstraint, GeometricConstraint,
    };
    use crate::sketch2d::line2d::{Line2d, LineSegment2d};
    use crate::sketch2d::sketch::{Sketch, SketchAnchor};
    use crate::sketch2d::Vector2d;

    fn fresh_sketch() -> Sketch {
        Sketch::new("test".to_string(), SketchAnchor::xy())
    }

    // ── Option validation ──────────────────────────────────────────

    #[test]
    fn options_default_is_valid() {
        assert!(validate_options(&SolveOptions::default()).is_ok());
    }

    #[test]
    fn options_zero_iterations_rejected() {
        let opts = SolveOptions::new(0, 1e-10, 0.5);
        assert!(matches!(
            solve_with_options(&fresh_sketch(), opts),
            Err(SketchSolveError::InvalidMaxIterations),
        ));
    }

    #[test]
    fn options_zero_tolerance_rejected() {
        let opts = SolveOptions::new(50, 0.0, 0.5);
        assert!(matches!(
            solve_with_options(&fresh_sketch(), opts),
            Err(SketchSolveError::InvalidTolerance { .. }),
        ));
    }

    #[test]
    fn options_negative_tolerance_rejected() {
        let opts = SolveOptions::new(50, -1e-6, 0.5);
        assert!(matches!(
            solve_with_options(&fresh_sketch(), opts),
            Err(SketchSolveError::InvalidTolerance { .. }),
        ));
    }

    #[test]
    fn options_damping_zero_rejected() {
        let opts = SolveOptions::new(50, 1e-10, 0.0);
        assert!(matches!(
            solve_with_options(&fresh_sketch(), opts),
            Err(SketchSolveError::InvalidDamping { .. }),
        ));
    }

    #[test]
    fn options_damping_above_one_rejected() {
        let opts = SolveOptions::new(50, 1e-10, 1.5);
        assert!(matches!(
            solve_with_options(&fresh_sketch(), opts),
            Err(SketchSolveError::InvalidDamping { .. }),
        ));
    }

    #[test]
    fn options_damping_at_one_accepted() {
        // 1.0 is the upper bound of the valid range and corresponds
        // to an undamped Newton step. The solver now exposes a real
        // setter so the bridge passes the value through; the smoke
        // test asserts that a 1.0 damping factor does not get
        // rejected upstream.
        let opts = SolveOptions::new(50, 1e-10, 1.0);
        let report = solve_with_options(&fresh_sketch(), opts)
            .expect("damping 1.0 is in (0, 1] and must be accepted");
        let _ = report.status;
    }

    #[test]
    fn options_damping_propagates_into_solver() {
        // 0.25 is in range and distinct from the solver's default
        // 0.5; calling solve with it must not error.
        let opts = SolveOptions::new(50, 1e-10, 0.25);
        let report =
            solve_with_options(&fresh_sketch(), opts).expect("damping 0.25 in (0, 1] is accepted");
        let _ = report.status;
    }

    // ── Population counts ──────────────────────────────────────────

    #[test]
    fn empty_sketch_solves_with_zero_entities() {
        let sketch = fresh_sketch();
        let report = solve(&sketch).expect("empty solve");
        assert_eq!(report.entities_solved, 0);
        assert_eq!(report.constraints_solved, 0);
        assert!(report.entities_skipped.is_empty());
        assert_eq!(report.skipped_count(), 0);
    }

    #[test]
    fn single_point_registers_once() {
        let sketch = fresh_sketch();
        sketch.add_point(Point2d::new(1.0, 2.0));
        let report = solve(&sketch).expect("solve");
        assert_eq!(report.entities_solved, 1);
    }

    #[test]
    fn mixed_kinds_register_all_supported() {
        let sketch = fresh_sketch();
        sketch.add_point(Point2d::new(0.0, 0.0));
        sketch.add_circle(Point2d::new(1.0, 1.0), 0.5).expect("c");
        sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(2.0, 1.0))
            .expect("rect");
        sketch
            .add_ellipse(Point2d::new(3.0, 3.0), 2.0, 1.0, 0.0)
            .expect("ellipse");
        let _polyline_id = sketch
            .add_polyline(
                vec![
                    Point2d::new(0.0, 0.0),
                    Point2d::new(1.0, 0.0),
                    Point2d::new(1.0, 1.0),
                ],
                false,
            )
            .expect("polyline");

        let report = solve(&sketch).expect("solve");
        // 1 point + 1 circle + 1 rectangle + 1 ellipse + 1 polyline =
        // 5 supported; nothing skipped after slice C-5.
        assert_eq!(report.entities_solved, 5);
        assert_eq!(report.skipped_count(), 0);
        assert!(report.entities_skipped.is_empty());
    }

    // ── Write-back correctness ─────────────────────────────────────

    #[test]
    fn coincident_constraint_moves_free_point_onto_fixed_point() {
        let sketch = fresh_sketch();
        let fixed_id = sketch.add_point(Point2d::new(5.0, 7.0));
        let free_id = sketch.add_point(Point2d::new(0.0, 0.0));

        // Pin the first point.
        if let Some(mut entry) = sketch.points().get_mut(&fixed_id) {
            entry.value_mut().fix();
        } else {
            panic!("fixed_id missing");
        }

        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![EntityRef::Point(fixed_id), EntityRef::Point(free_id)],
            ConstraintPriority::High,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);

        // ID of free point unchanged.
        let entry = sketch.points().get(&free_id).expect("free point survives");
        let new_pos = entry.value().position;
        assert!((new_pos.x - 5.0).abs() < 1e-8, "x = {}", new_pos.x);
        assert!((new_pos.y - 7.0).abs() < 1e-8, "y = {}", new_pos.y);
    }

    #[test]
    fn distance_constraint_separates_two_points() {
        let sketch = fresh_sketch();
        let a_id = sketch.add_point(Point2d::new(0.0, 0.0));
        let b_id = sketch.add_point(Point2d::new(1.0, 1.0));

        // Pin the origin so the system is determinate enough for
        // the solver to drive the free point onto a circle of radius
        // 5 around it. Coordinate-based constraints pin the origin.
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(a_id)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Point(a_id)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a_id), EntityRef::Point(b_id)],
            ConstraintPriority::High,
        ));

        let report = solve(&sketch).expect("solve");
        // System has 1 DOF left (rotation around origin) — this is
        // under-constrained by 1, but the solver still produces a
        // point on the circle of radius 5. Accept either status as
        // long as the distance is achieved.
        let a = sketch.points().get(&a_id).expect("a").value().position;
        let b = sketch.points().get(&b_id).expect("b").value().position;
        let d = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        assert!(
            (d - 5.0).abs() < 1e-6,
            "distance after solve = {}, status = {:?}",
            d,
            report.status,
        );
    }

    #[test]
    fn point_ids_preserved_across_solve() {
        let sketch = fresh_sketch();
        let id1 = sketch.add_point(Point2d::new(1.0, 0.0));
        let id2 = sketch.add_point(Point2d::new(2.0, 0.0));

        let _ = solve(&sketch).expect("solve");

        assert!(sketch.points().contains_key(&id1));
        assert!(sketch.points().contains_key(&id2));
    }

    #[test]
    fn circle_geometry_round_trips_unchanged_with_no_constraints() {
        let sketch = fresh_sketch();
        let id = sketch
            .add_circle(Point2d::new(3.0, -4.0), 2.5)
            .expect("circle");

        let _ = solve(&sketch).expect("solve");

        let entry = sketch.circles().get(&id).expect("circle survives");
        let c = &entry.value().circle;
        assert_eq!(c.center.x, 3.0);
        assert_eq!(c.center.y, -4.0);
        assert_eq!(c.radius, 2.5);
    }

    #[test]
    fn arc_geometry_round_trips_unchanged_with_no_constraints() {
        // Slice C-1: arcs are first-class solver entities. With no
        // constraints the bridge must register the arc, run the
        // solver (which converges trivially), and write back the
        // identical parameters — preserving id, center, radius,
        // angles, and the `ccw` orientation bit.
        let sketch = fresh_sketch();
        let id = sketch
            .add_arc_center_angles(
                Point2d::new(1.5, -0.25),
                0.75,
                0.0,
                std::f64::consts::PI / 2.0,
            )
            .expect("arc");

        let report = solve(&sketch).expect("solve");
        // No more arc-skipped entry — slice C-1 lifted the
        // limitation.
        assert!(
            !report
                .entities_skipped
                .iter()
                .any(|e| matches!(e, EntityRef::Arc(_))),
            "arc must not appear in entities_skipped: {:?}",
            report.entities_skipped,
        );
        assert_eq!(report.entities_solved, 1);

        let entry = sketch.arcs().get(&id).expect("arc survives");
        let a = &entry.value().arc;
        assert!((a.center.x - 1.5).abs() < 1e-10);
        assert!((a.center.y - (-0.25)).abs() < 1e-10);
        assert!((a.radius - 0.75).abs() < 1e-10);
        assert!((a.start_angle - 0.0).abs() < 1e-10);
        assert!((a.end_angle - std::f64::consts::PI / 2.0).abs() < 1e-10);
        // `ccw` is not a solver parameter — must be preserved.
        assert!(a.ccw);
    }

    #[test]
    fn arc_contributes_five_dofs_to_analysis() {
        // Per `ParametricArc2d::degrees_of_freedom`: center.x,
        // center.y, radius, start_angle, end_angle. `ccw` is
        // discrete and not counted.
        let sketch = fresh_sketch();
        sketch
            .add_arc_center_angles(Point2d::new(0.0, 0.0), 1.0, 0.0, 1.0)
            .expect("arc");
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 5);
        assert_eq!(report.entities_analysed, 1);
        // No skipped arcs after slice C-1.
        assert!(report.entities_skipped.is_empty());
    }

    #[test]
    fn mixed_kinds_with_arc_register_arc_as_supported() {
        // Sanity check: every entity kind now lands as supported
        // (slice C-5 finished the matrix). One point + one arc + one
        // polyline = 3 supported, 0 skipped.
        let sketch = fresh_sketch();
        sketch.add_point(Point2d::new(0.0, 0.0));
        sketch
            .add_arc_center_angles(Point2d::new(0.0, 0.0), 1.0, 0.0, 1.0)
            .expect("arc");
        let _polyline_id = sketch
            .add_polyline(
                vec![
                    Point2d::new(2.0, 0.0),
                    Point2d::new(3.0, 0.0),
                    Point2d::new(3.0, 1.0),
                ],
                false,
            )
            .expect("polyline");
        let report = solve(&sketch).expect("solve");
        assert_eq!(report.entities_solved, 3);
        assert!(report.entities_skipped.is_empty());
    }

    // ── C-2: rectangle bridge ──────────────────────────────────────

    #[test]
    fn rectangle_geometry_round_trips_unchanged_with_no_constraints() {
        // Slice C-2: rectangles are first-class solver entities.
        // With no constraints the bridge must register the rectangle,
        // run the solver (which converges trivially), and write back
        // the identical parameters — preserving id, center, width,
        // height, and rotation.
        let sketch = fresh_sketch();
        let id = sketch
            .add_rectangle_rotated(
                Point2d::new(2.0, -1.0),
                3.0,
                1.5,
                std::f64::consts::PI / 6.0,
            )
            .expect("rect");

        let report = solve(&sketch).expect("solve");
        assert!(
            !report
                .entities_skipped
                .iter()
                .any(|e| matches!(e, EntityRef::Rectangle(_))),
            "rectangle must not appear in entities_skipped: {:?}",
            report.entities_skipped,
        );
        assert_eq!(report.entities_solved, 1);

        let entry = sketch.rectangles().get(&id).expect("rect survives");
        let r = &entry.value().rectangle;
        assert!((r.center.x - 2.0).abs() < 1e-10);
        assert!((r.center.y - (-1.0)).abs() < 1e-10);
        assert!((r.width - 3.0).abs() < 1e-10);
        assert!((r.height - 1.5).abs() < 1e-10);
        assert!((r.rotation - std::f64::consts::PI / 6.0).abs() < 1e-10);
    }

    #[test]
    fn rectangle_contributes_five_dofs_to_analysis() {
        // EntityState::rectangle parameter layout:
        // [center.x, center.y, width, height, rotation] → 5 DOFs.
        let sketch = fresh_sketch();
        sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(2.0, 1.0))
            .expect("rect");
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 5);
        assert_eq!(report.entities_analysed, 1);
        assert!(report.entities_skipped.is_empty());
    }

    #[test]
    fn rectangle_center_pinned_by_x_and_y_coordinate_dimensions() {
        // Drive the rectangle's center to (3, -2) using a pair of
        // dimensional constraints. EntityState::rectangle places
        // center at params[0..2] so the solver's generic
        // `get_point_position` path applies without dispatch
        // changes.
        let sketch = fresh_sketch();
        let id = sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(1.0, 1.0))
            .expect("rect");
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Rectangle(id)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(-2.0),
            vec![EntityRef::Rectangle(id)],
            ConstraintPriority::Required,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);

        let entry = sketch.rectangles().get(&id).expect("rect");
        let r = &entry.value().rectangle;
        assert!((r.center.x - 3.0).abs() < 1e-8);
        assert!((r.center.y - (-2.0)).abs() < 1e-8);
    }

    #[test]
    fn coincident_of_two_rectangles_is_refused_not_centre_aligned() {
        // REVERSED. This test used to assert that `Coincident` over
        // two rectangles collapses their CENTRES, on the strength of
        // `get_point_position` reading `parameters[0..2]` off any
        // entity. The centre semantic survives -- but only for the
        // pairing that earns it: a POINT plus a point, circle or arc
        // (which is what `sketch_ops::pattern_anchor` mints). Two
        // centre-bearing entities is `Concentric` said badly, and the
        // door now says so instead of quietly reinterpreting it.
        let sketch = fresh_sketch();
        let pinned = sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(1.0, 1.0))
            .expect("a");
        let free = sketch
            .add_rectangle(Point2d::new(4.0, 5.0), Point2d::new(6.0, 7.0))
            .expect("b");
        let con = Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![EntityRef::Rectangle(pinned), EntityRef::Rectangle(free)],
            ConstraintPriority::High,
        );
        let msg = con
            .validate_shape()
            .expect_err("two rectangles are not a coincidence")
            .to_string();
        assert!(msg.contains("Concentric"), "names the alternative: {msg}");
        assert!(!msg.contains("  "), "no absorbed indentation: {msg}");
        assert_eq!(con.degrees_of_freedom_removed(), 0);

        // Concentric IS defined for that pair, and still collapses the
        // two centres -- the behaviour this test was protecting has a
        // home, it is just no longer spelled `Coincident`.
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Rectangle(pinned)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Rectangle(pinned)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Concentric,
            vec![EntityRef::Rectangle(pinned), EntityRef::Rectangle(free)],
            ConstraintPriority::High,
        ));
        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);
        let centre = sketch
            .rectangles()
            .get(&free)
            .map(|e| e.value().rectangle.center)
            .expect("rect survives");
        assert!(
            centre.x.abs() < 1e-6 && centre.y.abs() < 1e-6,
            "Concentric collapses the centres, got {centre:?}"
        );
    }

    #[test]
    fn equal_constraint_collapses_rectangle_dimensions() {
        // Equal(Rectangle, Rectangle) is a 2-residual constraint
        // (width AND height must match — rotation is independent).
        // Pin the first rectangle's dimensions via two distance-style
        // dimensional constraints would be circular; instead we
        // assert the converged solution agrees on (width, height)
        // without prescribing the absolute value.
        let sketch = fresh_sketch();
        let a = sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(3.0, 2.0))
            .expect("a");
        let b = sketch
            .add_rectangle(Point2d::new(10.0, 10.0), Point2d::new(15.0, 12.0))
            .expect("b");
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![EntityRef::Rectangle(a), EntityRef::Rectangle(b)],
            ConstraintPriority::Required,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);

        let ra = sketch.rectangles().get(&a).expect("a");
        let rb = sketch.rectangles().get(&b).expect("b");
        let ra = &ra.value().rectangle;
        let rb = &rb.value().rectangle;
        assert!(
            (ra.width - rb.width).abs() < 1e-8,
            "widths diverged: {} vs {}",
            ra.width,
            rb.width,
        );
        assert!(
            (ra.height - rb.height).abs() < 1e-8,
            "heights diverged: {} vs {}",
            ra.height,
            rb.height,
        );
    }

    // ── C-3: ellipse bridge ───────────────────────────────────────

    #[test]
    fn ellipse_geometry_round_trips_unchanged_with_no_constraints() {
        // Slice C-3: ellipses are first-class solver entities. With
        // no constraints the bridge must register the ellipse, run
        // the solver (which converges trivially), and write back the
        // identical parameters — preserving id, centre, semi_major,
        // semi_minor, and rotation. The write-back goes through
        // `Ellipse2d::new`, which re-applies the `semi_major >=
        // semi_minor` invariant; we author the inputs in that order
        // so the round-trip is exact.
        let sketch = fresh_sketch();
        let id = sketch
            .add_ellipse(
                Point2d::new(2.0, -1.0),
                3.0,
                1.5,
                std::f64::consts::PI / 6.0,
            )
            .expect("ellipse");

        let report = solve(&sketch).expect("solve");
        assert!(
            !report
                .entities_skipped
                .iter()
                .any(|e| matches!(e, EntityRef::Ellipse(_))),
            "ellipse must not appear in entities_skipped: {:?}",
            report.entities_skipped,
        );
        assert_eq!(report.entities_solved, 1);

        let entry = sketch.ellipses().get(&id).expect("ellipse survives");
        let e = &entry.value().ellipse;
        assert!((e.center.x - 2.0).abs() < 1e-10);
        assert!((e.center.y - (-1.0)).abs() < 1e-10);
        assert!((e.semi_major - 3.0).abs() < 1e-10);
        assert!((e.semi_minor - 1.5).abs() < 1e-10);
        assert!((e.rotation - std::f64::consts::PI / 6.0).abs() < 1e-10);
    }

    #[test]
    fn ellipse_contributes_five_dofs_to_analysis() {
        // EntityState::ellipse parameter layout:
        // [center.x, center.y, semi_major, semi_minor, rotation] →
        // 5 DOFs. The bridge always reports 5 even for an axis-aligned
        // ellipse (where ParametricEllipse2d::degrees_of_freedom would
        // say 4) to avoid the DOF-badge flickering as the solver
        // nudges rotation across the tolerance threshold.
        let sketch = fresh_sketch();
        sketch
            .add_ellipse(Point2d::new(0.0, 0.0), 2.0, 1.0, 0.0)
            .expect("ellipse");
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 5);
        assert_eq!(report.entities_analysed, 1);
        assert!(report.entities_skipped.is_empty());
    }

    #[test]
    fn ellipse_center_pinned_by_x_and_y_coordinate_dimensions() {
        // Drive the ellipse's centre to (3, -2) using a pair of
        // dimensional constraints. EntityState::ellipse places centre
        // at params[0..2] so the solver's generic
        // `get_point_position` path applies without dispatch changes.
        let sketch = fresh_sketch();
        let id = sketch
            .add_ellipse(Point2d::new(0.0, 0.0), 2.0, 1.0, 0.0)
            .expect("ellipse");
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Ellipse(id)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(-2.0),
            vec![EntityRef::Ellipse(id)],
            ConstraintPriority::Required,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);

        let entry = sketch.ellipses().get(&id).expect("ellipse");
        let e = &entry.value().ellipse;
        assert!((e.center.x - 3.0).abs() < 1e-8);
        assert!((e.center.y - (-2.0)).abs() < 1e-8);
    }

    #[test]
    fn equal_constraint_collapses_ellipse_axes() {
        // Equal(Ellipse, Ellipse) is a 2-residual constraint
        // (semi_major AND semi_minor must match — rotation is
        // independent). Assert the converged solution agrees on
        // (semi_major, semi_minor) without prescribing the absolute
        // value.
        let sketch = fresh_sketch();
        let a = sketch
            .add_ellipse(Point2d::new(0.0, 0.0), 3.0, 2.0, 0.0)
            .expect("a");
        let b = sketch
            .add_ellipse(Point2d::new(10.0, 10.0), 5.0, 1.0, 0.0)
            .expect("b");
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![EntityRef::Ellipse(a), EntityRef::Ellipse(b)],
            ConstraintPriority::Required,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(report.converged(), "status was {:?}", report.status);

        let ea = sketch.ellipses().get(&a).expect("a");
        let eb = sketch.ellipses().get(&b).expect("b");
        let ea = &ea.value().ellipse;
        let eb = &eb.value().ellipse;
        assert!(
            (ea.semi_major - eb.semi_major).abs() < 1e-8,
            "semi_majors diverged: {} vs {}",
            ea.semi_major,
            eb.semi_major,
        );
        assert!(
            (ea.semi_minor - eb.semi_minor).abs() < 1e-8,
            "semi_minors diverged: {} vs {}",
            ea.semi_minor,
            eb.semi_minor,
        );
    }

    #[test]
    fn line_segment_geometry_preserves_kind() {
        let sketch = fresh_sketch();
        let p0 = sketch.add_point(Point2d::new(0.0, 0.0));
        let p1 = sketch.add_point(Point2d::new(3.0, 4.0));
        let id = sketch.add_line(p0, p1).expect("seg");

        let _ = solve(&sketch).expect("solve");

        let entry = sketch.lines().get(&id).expect("line survives");
        match &entry.value().geometry {
            LineGeometry::Segment(s) => {
                assert!((s.start.x - 0.0).abs() < 1e-10);
                assert!((s.start.y - 0.0).abs() < 1e-10);
                assert!((s.end.x - 3.0).abs() < 1e-10);
                assert!((s.end.y - 4.0).abs() < 1e-10);
            }
            other => panic!("expected Segment, got {:?}", other),
        }
    }

    // ── Status surfacing ───────────────────────────────────────────

    #[test]
    fn no_constraints_yields_a_status() {
        let sketch = fresh_sketch();
        sketch.add_point(Point2d::new(0.0, 0.0));
        let report = solve(&sketch).expect("solve");
        // Exact status is solver-defined for an empty constraint
        // set; what we assert is that the bridge produced *some*
        // report and didn't panic.
        let _ = report.status;
    }

    #[test]
    fn report_records_constraint_count() {
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(1.0, 0.0));
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::High,
        ));
        let report = solve(&sketch).expect("solve");
        assert_eq!(report.constraints_solved, 1);
    }

    // ── Line → (point, direction) translation ──────────────────────

    #[test]
    fn line_segment_translation_uses_endpoint_delta() {
        let seg = LineGeometry::Segment(LineSegment2d {
            start: Point2d::new(1.0, 2.0),
            end: Point2d::new(4.0, 6.0),
        });
        let (p, d) = line_to_point_direction(&seg);
        assert_eq!(p.x, 1.0);
        assert_eq!(p.y, 2.0);
        assert_eq!(d.x, 3.0);
        assert_eq!(d.y, 4.0);
    }

    #[test]
    fn infinite_line_translation_passes_through() {
        let inf = LineGeometry::Infinite(Line2d {
            point: Point2d::new(0.0, 0.0),
            direction: Vector2d::new(1.0, 0.0),
        });
        let (p, d) = line_to_point_direction(&inf);
        assert_eq!(p.x, 0.0);
        assert_eq!(d.x, 1.0);
    }

    // ── Convenience accessors on SketchSolveReport ─────────────────

    fn report_with_status(status: SolverStatus) -> SketchSolveReport {
        SketchSolveReport {
            status,
            violations: Vec::new(),
            solve_time_ms: 0.0,
            entities_solved: 0,
            constraints_solved: 0,
            entities_skipped: Vec::new(),
            dof: None,
            applied: true,
        }
    }

    #[test]
    fn report_converged_status_maps_through() {
        let r = report_with_status(SolverStatus::Converged {
            iterations: 7,
            final_error: 1e-12,
        });
        assert!(r.converged());
        assert!(r.is_fully_constrained());
        assert!(!r.is_under_constrained());
        assert!(!r.is_over_constrained());
        assert!(!r.is_unstable());
        assert_eq!(r.iterations(), Some(7));
        assert!(r.final_error().expect("err") < 1e-10);
        assert_eq!(r.degrees_of_freedom(), None);
        assert_eq!(r.conflicting_constraints(), None);
    }

    #[test]
    fn report_under_constrained_exposes_dof() {
        // Inject one violation so `converged()` correctly returns
        // false — an under-constrained sketch with a still-unsatisfied
        // residual is genuinely not solved. The empty-violations
        // case (= solver did satisfy every residual) is exercised
        // by `report_under_constrained_with_no_violations_is_solved`.
        let mut r = report_with_status(SolverStatus::UnderConstrained {
            degrees_of_freedom: 3,
        });
        r.violations.push((ConstraintId(uuid::Uuid::new_v4()), 1.0));
        assert!(!r.converged());
        assert!(r.is_under_constrained());
        assert!(!r.is_fully_constrained());
        assert_eq!(r.degrees_of_freedom(), Some(3));
        assert_eq!(r.iterations(), None);
        assert_eq!(r.final_error(), None);
        assert_eq!(r.conflicting_constraints(), None);
    }

    #[test]
    fn report_under_constrained_with_no_violations_is_solved() {
        // Tikhonov-regularised Newton can drive an under-constrained
        // system's residuals under tolerance — at which point
        // `converged()` reports true ("Solved" in Onshape parlance)
        // even though `is_fully_constrained()` stays false
        // (free DOFs remain).
        let r = report_with_status(SolverStatus::UnderConstrained {
            degrees_of_freedom: 3,
        });
        assert!(r.converged());
        assert!(r.is_under_constrained());
        assert!(!r.is_fully_constrained());
        assert_eq!(r.degrees_of_freedom(), Some(3));
    }

    #[test]
    fn report_over_constrained_exposes_conflicting_count() {
        let r = report_with_status(SolverStatus::OverConstrained {
            conflicting_constraints: 2,
        });
        assert!(r.is_over_constrained());
        assert_eq!(r.conflicting_constraints(), Some(2));
        assert_eq!(r.degrees_of_freedom(), None);
        assert_eq!(r.iterations(), None);
    }

    #[test]
    fn report_unstable_status_recognised() {
        let r = report_with_status(SolverStatus::Unstable);
        assert!(r.is_unstable());
        assert!(!r.converged());
        assert_eq!(r.iterations(), None);
        assert_eq!(r.degrees_of_freedom(), None);
    }

    #[test]
    fn report_not_converged_exposes_iterations() {
        let r = report_with_status(SolverStatus::NotConverged {
            iterations: 100,
            final_error: 0.42,
        });
        assert!(!r.converged());
        assert_eq!(r.iterations(), Some(100));
        assert_eq!(r.final_error(), Some(0.42));
    }

    #[test]
    fn apply_line_update_round_trip_for_segment() {
        let prior = LineGeometry::Segment(LineSegment2d {
            start: Point2d::ORIGIN,
            end: Point2d::new(1.0, 0.0),
        });
        let updated = apply_line_update(&prior, Point2d::new(2.0, 3.0), Vector2d::new(0.0, 5.0));
        match updated {
            LineGeometry::Segment(s) => {
                assert_eq!(s.start, Point2d::new(2.0, 3.0));
                assert_eq!(s.end, Point2d::new(2.0, 8.0));
            }
            _ => panic!("kind changed"),
        }
    }

    // ── B-2: drag preset ────────────────────────────────────────────

    #[test]
    fn for_drag_preset_uses_framerate_tuned_values() {
        let opts = SolveOptions::for_drag();
        assert_eq!(opts.max_iterations, 30);
        assert_eq!(opts.tolerance, 1.0e-6);
        assert_eq!(opts.damping_factor, 0.8);
        // The preset is required to validate.
        assert!(validate_options(&opts).is_ok());
    }

    // ── B-2: build_drag_constraints (synthesis + rejection) ─────────

    #[test]
    fn drag_constraints_synthesise_x_and_y_soft_for_point() {
        // Drag constraints are synthesised at `Low` priority so the
        // weighted-least-squares solver treats them as soft pulls —
        // any pre-existing `Required`/`High` constraint dominates,
        // and the dragged point lands on the closest reachable
        // location instead of forcibly snapping to an infeasible
        // cursor target.
        use super::super::constraints::{
            ConstraintPriority, ConstraintType, DimensionalConstraint,
        };
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));

        let extras = build_drag_constraints(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(2.5, -3.0)),
        )
        .expect("drag constraint synthesis succeeds for live point");

        assert_eq!(extras.len(), 2, "expected X+Y pair");
        for c in &extras {
            assert_eq!(c.priority, ConstraintPriority::Low);
            assert_eq!(c.entities.len(), 1);
            assert_eq!(c.entities[0], EntityRef::Point(p));
            match &c.constraint_type {
                ConstraintType::Dimensional(DimensionalConstraint::XCoordinate(x)) => {
                    assert_eq!(*x, 2.5);
                }
                ConstraintType::Dimensional(DimensionalConstraint::YCoordinate(y)) => {
                    assert_eq!(*y, -3.0);
                }
                other => panic!("unexpected drag constraint kind: {:?}", other),
            }
        }
    }

    #[test]
    fn drag_rejects_missing_point_with_entity_not_found() {
        use crate::sketch2d::point2d::Point2dId;

        let sketch = fresh_sketch();
        // Allocate an id without inserting the point so the bridge
        // can detect the dangling reference.
        let ghost = Point2dId::new();
        let err = build_drag_constraints(
            &sketch,
            EntityRef::Point(ghost),
            DragTarget::Point(Point2d::new(0.0, 0.0)),
        )
        .expect_err("ghost point must be rejected");

        match err {
            SketchSolveError::DragEntityNotFound { entity } => {
                assert_eq!(entity, EntityRef::Point(ghost));
            }
            other => panic!("expected DragEntityNotFound, got {:?}", other),
        }
    }

    #[test]
    fn drag_rejects_non_point_entity_with_kind_mismatch() {
        let sketch = fresh_sketch();
        let cid = sketch
            .add_circle(Point2d::new(0.0, 0.0), 1.0)
            .expect("circle");
        let err = build_drag_constraints(
            &sketch,
            EntityRef::Circle(cid),
            DragTarget::Point(Point2d::new(2.0, 0.0)),
        )
        .expect_err("dragging a circle with a Point target must be rejected");
        match err {
            SketchSolveError::DragTargetKindMismatch {
                entity,
                target_kind,
            } => {
                assert_eq!(entity, EntityRef::Circle(cid));
                assert_eq!(target_kind, "Point");
            }
            other => panic!("expected DragTargetKindMismatch, got {:?}", other),
        }
    }

    // ── B-2: solve_drag end-to-end ──────────────────────────────────

    #[test]
    fn solve_drag_pulls_free_point_onto_target() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));

        let report = solve_drag(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(4.0, -2.0)),
        )
        .expect("drag solve");
        assert!(report.converged(), "status was {:?}", report.status);

        let pos = sketch.points().get(&p).expect("p").value().position;
        assert!((pos.x - 4.0).abs() < 1e-5, "x = {}", pos.x);
        assert!((pos.y - (-2.0)).abs() < 1e-5, "y = {}", pos.y);
    }

    #[test]
    fn solve_drag_does_not_persist_drag_constraints() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        let before = sketch.all_constraints().len();
        let _ = solve_drag(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(1.0, 1.0)),
        )
        .expect("drag");
        let after = sketch.all_constraints().len();
        assert_eq!(
            before, after,
            "drag must not pollute the sketch ConstraintStore"
        );
    }

    #[test]
    fn solve_drag_respects_existing_distance_constraint() {
        // Pin `a` at the origin, constrain |ab|=5, then drag `b`
        // toward (10, 0). The cursor is unreachable (10>5), so the
        // solver should land `b` on the circle of radius 5 — the
        // closest reachable point in the direction of the drag.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(1.0, 0.0));
        if let Some(mut e) = sketch.points().get_mut(&a) {
            e.value_mut().fix();
        } else {
            panic!("a missing");
        }
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::High,
        ));

        let _ = solve_drag(
            &sketch,
            EntityRef::Point(b),
            DragTarget::Point(Point2d::new(10.0, 0.0)),
        )
        .expect("drag");

        let pa = sketch.points().get(&a).expect("a").value().position;
        let pb = sketch.points().get(&b).expect("b").value().position;
        let d = ((pb.x - pa.x).powi(2) + (pb.y - pa.y).powi(2)).sqrt();
        assert!(
            (d - 5.0).abs() < 1e-4,
            "|ab| should remain 5.0 (closest reachable), got {}",
            d
        );
        // `a` must stay pinned at origin.
        assert!(pa.x.abs() < 1e-10);
        assert!(pa.y.abs() < 1e-10);
    }

    // ── B-2: analyze_dofs ───────────────────────────────────────────

    #[test]
    fn analyze_dofs_empty_sketch_is_fully_constrained() {
        let sketch = fresh_sketch();
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 0);
        assert_eq!(report.constraint_dofs_removed, 0);
        assert_eq!(report.entities_analysed, 0);
        assert_eq!(report.constraints_analysed, 0);
        assert!(report.entities_skipped.is_empty());
        assert!(report.is_fully_constrained());
        assert!(!report.is_under_constrained());
        assert!(!report.is_over_constrained());
        assert_eq!(report.remaining_dofs(), None);
        assert_eq!(report.excess_constraints(), None);
    }

    #[test]
    fn analyze_dofs_counts_two_per_free_point() {
        let sketch = fresh_sketch();
        sketch.add_point(Point2d::new(0.0, 0.0));
        sketch.add_point(Point2d::new(1.0, 0.0));
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 4);
        assert_eq!(report.entities_analysed, 2);
        // 4 free, 0 removed → 4 DOF under-constrained.
        assert!(report.is_under_constrained());
        assert_eq!(report.remaining_dofs(), Some(4));
    }

    #[test]
    fn analyze_dofs_fixed_points_contribute_zero_dofs() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        if let Some(mut e) = sketch.points().get_mut(&p) {
            e.value_mut().fix();
        } else {
            panic!("p missing");
        }
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 0);
        assert_eq!(report.entities_analysed, 1);
        assert!(report.is_fully_constrained());
    }

    #[test]
    fn analyze_dofs_fully_constrained_point_with_x_and_y() {
        // Free point + XCoordinate + YCoordinate = 2 DOFs, 2 removed.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(4.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 2);
        assert_eq!(report.constraint_dofs_removed, 2);
        assert!(report.is_fully_constrained());
        assert_eq!(report.constraints_analysed, 2);
    }

    #[test]
    fn analyze_dofs_over_constrained_when_constraints_exceed_freedom() {
        // 1 free point (2 DOF) + 3 dimensional constraints (3 DOF
        // removed) → over-constrained by 1.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        for v in [0.0, 1.0, 2.0] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(v),
                vec![EntityRef::Point(p)],
                ConstraintPriority::Required,
            ));
        }
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 2);
        assert_eq!(report.constraint_dofs_removed, 3);
        assert!(report.is_over_constrained());
        assert_eq!(report.excess_constraints(), Some(1));
    }

    #[test]
    fn analyze_dofs_counts_polylines_as_supported() {
        // Slice C-5: polylines contribute 2 DOFs per vertex and are
        // surfaced as analysed (not skipped). A 3-vertex polyline
        // therefore contributes 6 free DOFs.
        let sketch = fresh_sketch();
        sketch
            .add_polyline(
                vec![
                    Point2d::new(0.0, 0.0),
                    Point2d::new(1.0, 0.0),
                    Point2d::new(1.0, 1.0),
                ],
                false,
            )
            .expect("polyline");
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 6);
        assert_eq!(report.entities_analysed, 1);
        assert!(report.entities_skipped.is_empty());
        assert_eq!(report.constraints_skipped, 0);
        assert!(!report.has_skipped_constraints());
    }

    // ── H: constraint diagnosis (redundancy + conflicts) ───────────

    #[test]
    fn analyze_dofs_fully_constrained_has_no_redundancy_or_conflicts() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(4.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        let report = analyze_dofs(&sketch);
        assert!(report.is_fully_constrained());
        // The rank pass runs here too and agrees with the count:
        // two independent rows over two free DOFs.
        assert!(report.redundant.is_empty());
        assert!(report.conflicts.is_empty());
    }

    #[test]
    fn analyze_dofs_flags_redundant_duplicate_x_constraint() {
        // 1 free point + 3 XCoordinate(3.0): structurally
        // over-constrained (3 DOFs removed vs 2 free). Two of the
        // three X-constraints are linearly dependent on the first
        // (in sorted-by-id order) AND their residuals are zero →
        // both are redundant; the third is essential.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 0.0));
        let c1 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let c2 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let c3 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let ids = [c1.id, c2.id, c3.id];
        sketch.add_constraint(c1);
        sketch.add_constraint(c2);
        sketch.add_constraint(c3);

        let report = analyze_dofs(&sketch);
        assert!(report.is_over_constrained());
        assert!(report.conflicts.is_empty(), "got {:?}", report.conflicts);
        // Exactly two of the three are redundant; the third (the one
        // with the smallest uuid by sort order) is the essential
        // representative — but we don't pin which from the outside.
        assert_eq!(report.redundant.len(), 2);
        for rid in &report.redundant {
            assert!(ids.contains(rid), "redundant id {rid:?} not in sketch");
        }
    }

    #[test]
    fn analyze_dofs_flags_conflicting_inconsistent_x_constraints() {
        // 1 free point at (3,0) + 3× XCoordinate(3.0/7.0/9.0).
        // Same Jacobian row for all three, different RHS — two of
        // them are linearly dependent on the essential one and their
        // residuals cannot all be zero. The two non-essential rows
        // must be classified as conflicts (not redundant).
        //
        // Diagnose runs only when the structural verdict is non-fully-
        // constrained, so we need ≥3 constraints on 2 DOFs to trigger
        // the over-constrained path.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 0.0));
        let c1 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let c2 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(7.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let c3 = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(9.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        );
        let ids = [c1.id, c2.id, c3.id];
        sketch.add_constraint(c1);
        sketch.add_constraint(c2);
        sketch.add_constraint(c3);

        let report = analyze_dofs(&sketch);
        assert!(report.is_over_constrained());
        // Two of the three are dependent rows with non-zero residuals
        // → conflicts. The third (smallest uuid by sort order) is
        // essential. We don't pin which from the outside.
        assert_eq!(
            report.conflicts.len(),
            2,
            "expected 2 conflicts, got {:?}",
            report.conflicts
        );
        for cid in &report.conflicts {
            assert!(ids.contains(cid), "conflict id {cid:?} not in sketch");
        }
        assert!(report.redundant.is_empty(), "got {:?}", report.redundant);
    }

    #[test]
    fn analyze_dofs_under_constrained_sketch_has_no_conflicts() {
        // 2 free points + 1 distance: structurally
        // under-constrained (4 free DOFs - 1 removed = 3 free).
        // The lone distance row is independent → no redundancy,
        // no conflict.
        let sketch = fresh_sketch();
        let p1 = sketch.add_point(Point2d::new(0.0, 0.0));
        let p2 = sketch.add_point(Point2d::new(1.0, 0.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(1.0),
            vec![EntityRef::Point(p1), EntityRef::Point(p2)],
            ConstraintPriority::Required,
        ));
        let report = analyze_dofs(&sketch);
        assert!(report.is_under_constrained());
        assert!(report.redundant.is_empty());
        assert!(report.conflicts.is_empty());
    }

    // ── H4: per-component DOF fold ──────────────────────────────────
    //
    // Fixture shared by the headline RED and the mixed-visibility
    // test: two DISCONNECTED components (no shared entity, no
    // constraint spans both).
    //
    //   Component A: points a, b + Distance(5.0) + X(a)=1 + Y(a)=2 +
    //   X(b)=6 + Y(b)=2. Free DOFs = 4 (two points). Removed = 5
    //   (Distance + 4 coordinate pins). Over-constrained by 1 — and
    //   CONSISTENT (a=(1,2), b=(6,2) really is 5.0 apart), so the
    //   surplus constraint is redundant, not a numeric conflict; the
    //   structural fold reports it regardless.
    //
    //   Component B: lone point c with only Y(c)=0. Free DOFs = 2,
    //   removed = 1. Under-constrained by 1.
    //
    // Global (pre-H4) tallies: free 4+2=6, removed 5+1=6 → cancel to
    // `Equal` → the lie (`FullyConstrained`) the whole slice exists to
    // kill.
    fn two_component_cancellation_fixture() -> Sketch {
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(1.0, 2.0));
        let b = sketch.add_point(Point2d::new(6.0, 2.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(1.0),
            vec![EntityRef::Point(a)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(2.0),
            vec![EntityRef::Point(a)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(6.0),
            vec![EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(2.0),
            vec![EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));

        let c = sketch.add_point(Point2d::new(3.0, 0.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Point(c)],
            ConstraintPriority::Required,
        ));
        sketch
    }

    #[test]
    fn analyze_dofs_headline_cancellation_is_not_hidden_as_fully_constrained() {
        // THE RED this slice exists to fix: pre-H4, the two
        // components' opposite imbalances cancel in the global sum
        // (6 free == 6 removed) and `analyze_dofs` reports
        // `FullyConstrained` — the lie — even though component A has
        // a real (if redundant) surplus and component B still has a
        // free point. Post-fix the per-component fold must report
        // `OverConstrained{1}` (over outranks under) and must NEVER
        // report `FullyConstrained` here.
        let sketch = two_component_cancellation_fixture();
        let report = analyze_dofs(&sketch);
        assert!(
            !report.is_fully_constrained(),
            "cancellation must never present as FullyConstrained, got {:?}",
            report.status
        );
        assert_eq!(
            report.status,
            DofStatus::OverConstrained {
                conflicting_constraints: 1
            },
            "over-constrained component must outrank the under-constrained one, got {:?}",
            report.status
        );
    }

    #[test]
    fn analyze_dofs_mixed_visibility_shows_both_components_in_the_additive_field() {
        // The scalar folds away which component is under; `components`
        // must not — it is the field a consumer reads for the whole
        // truth.
        let sketch = two_component_cancellation_fixture();
        let report = analyze_dofs(&sketch);
        assert_eq!(
            report.components.len(),
            2,
            "expected 2 disconnected components, got {:?}",
            report.components
        );
        let over_count = report
            .components
            .iter()
            .filter(|c| matches!(c.status, DofStatus::OverConstrained { .. }))
            .count();
        let under_count = report
            .components
            .iter()
            .filter(|c| matches!(c.status, DofStatus::UnderConstrained { .. }))
            .count();
        assert_eq!(
            over_count, 1,
            "exactly one component must report over-constrained, got {:?}",
            report.components
        );
        assert_eq!(
            under_count, 1,
            "exactly one component must report under-constrained, got {:?}",
            report.components
        );
        let over_component = report
            .components
            .iter()
            .find(|c| matches!(c.status, DofStatus::OverConstrained { .. }))
            .expect("over component");
        assert_eq!(over_component.entities, 2, "component A has 2 points");
        assert_eq!(
            over_component.status,
            DofStatus::OverConstrained {
                conflicting_constraints: 1
            }
        );
        let under_component = report
            .components
            .iter()
            .find(|c| matches!(c.status, DofStatus::UnderConstrained { .. }))
            .expect("under component");
        assert_eq!(under_component.entities, 1, "component B has 1 point");
        assert_eq!(
            under_component.status,
            DofStatus::UnderConstrained { dofs: 1 }
        );
    }

    #[test]
    fn analyze_dofs_fold_canary_all_components_fully_constrained() {
        // Mutation-proof canary: no component is broken → the fold
        // must report `FullyConstrained` AND every entry in
        // `components` must itself be `FullyConstrained`. Two
        // disconnected, individually-balanced components (a pinned
        // point + a fully dimensioned 2-point pair).
        //
        // b sits directly right of a=(1,2), so the circle about a is
        // TANGENT to the line x=6: the pair is uniquely determined and
        // the Jacobian is nonetheless rank 3 of 4 there. The rank pass
        // judges dependence at GENERIC position, which is why that
        // costs the component nothing -- the verdict stays
        // `FullyConstrained` -- and the tangency is reported through
        // `singular_configuration` instead. Asserted below, so a
        // regression that judges dependence at the sketch's own
        // configuration turns this canary red.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(4.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));

        let a = sketch.add_point(Point2d::new(1.0, 2.0));
        let b = sketch.add_point(Point2d::new(6.0, 2.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(1.0),
            vec![EntityRef::Point(a)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(2.0),
            vec![EntityRef::Point(a)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(6.0),
            vec![EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));

        let report = analyze_dofs(&sketch);
        assert!(report.is_fully_constrained(), "got {:?}", report.status);
        assert!(
            report.redundant.is_empty() && report.conflicts.is_empty(),
            "a tangency is not a redundancy: {report:?}"
        );
        assert!(
            report.singular_configuration,
            "the tangent pair must be reported singular, not silently fully constrained: {report:?}"
        );
        assert_eq!(report.components.len(), 2, "got {:?}", report.components);
        for c in &report.components {
            assert_eq!(
                c.status,
                DofStatus::FullyConstrained,
                "every component must itself be fully constrained, got {:?}",
                report.components
            );
        }
    }

    #[test]
    fn analyze_dofs_fold_canary_two_under_constrained_components_sum() {
        // Mutation-proof canary: two components under-constrained by
        // 2 and 3 respectively (no over-constrained component at
        // all) must fold to `UnderConstrained{5}` — same-sign sums
        // are not where the H4 defect lives (that requires opposite
        // signs to cancel), but this pins the fold's arithmetic and
        // is exactly the shape a "swap the precedence" mutation must
        // NOT be able to flip (there is no over-constrained component
        // for a swapped precedence to wrongly promote).
        let sketch = fresh_sketch();
        // Component A: 2 free points, 0 constraints → under by 4...
        // trim to under-by-2 with one Distance constraint.
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(1.0, 0.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(1.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(a)],
            ConstraintPriority::Required,
        ));
        // Component A: free 4, removed 2 → under by 2.

        // Component B: lone free point → under by 2; add one
        // dimensional pin so it is under by exactly 1... instead use
        // TWO disconnected lone points for a clean under-by-3
        // (free 4, removed 1).
        let c = sketch.add_point(Point2d::new(5.0, 5.0));
        let d = sketch.add_point(Point2d::new(6.0, 6.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(2.0),
            vec![EntityRef::Point(c), EntityRef::Point(d)],
            ConstraintPriority::Required,
        ));
        // Component B: free 4, removed 1 → under by 3.

        let report = analyze_dofs(&sketch);
        assert!(!report.is_over_constrained(), "got {:?}", report.status);
        assert_eq!(
            report.status,
            DofStatus::UnderConstrained { dofs: 5 },
            "2 + 3 under-constrained components must sum, got {:?}",
            report.status
        );
        assert_eq!(report.components.len(), 2, "got {:?}", report.components);
    }

    // ── Rank pass runs unconditionally ─────────────────────────────
    //
    // A per-component tally that BALANCES is not proof of rank: two
    // identical constraints remove the same DOF twice, and the count
    // cannot tell "2 removed" from "1 removed twice". Skipping the
    // numerical pass exactly when the tally balances is therefore the
    // one case where the count's blind spot goes unexamined.

    #[test]
    fn duplicate_coordinate_constraints_are_not_fully_constrained() {
        // One free point (2 DOF) + XCoordinate(0.0) TWICE. The tally
        // balances (2 removed vs 2 free) and every component is
        // "FullyConstrained" by count — while y is untouched and one
        // of the two X rows is linearly dependent on the other.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        for _ in 0..2 {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(0.0),
                vec![EntityRef::Point(p)],
                ConstraintPriority::Required,
            ));
        }

        let report = analyze_dofs(&sketch);
        assert_eq!(
            report.total_free_dofs, 2,
            "one free point carries 2 DOF: {report:?}"
        );
        assert_eq!(
            report.constraint_dofs_removed, 2,
            "the structural tally balances — that is the trap: {report:?}"
        );
        assert_eq!(
            report.redundant.len(),
            1,
            concat!(
                "the second XCoordinate row is linearly dependent and ",
                "satisfied — exactly one redundant constraint, got {:?}"
            ),
            report.redundant
        );
        assert!(
            report.conflicts.is_empty(),
            "two IDENTICAL values cannot conflict, got {:?}",
            report.conflicts
        );
        assert_eq!(
            report.status,
            DofStatus::UnderConstrained { dofs: 1 },
            concat!(
                "y is free — the balanced count must not report ",
                "FullyConstrained, got {:?}"
            ),
            report.status
        );
        for c in &report.components {
            assert_ne!(
                c.status,
                DofStatus::FullyConstrained,
                concat!(
                    "the component owning the duplicate must not read fully ",
                    "constrained either: {:?}"
                ),
                report.components
            );
        }
    }

    #[test]
    fn contradictory_coordinate_constraints_report_a_conflict() {
        // One free point + XCoordinate(5.0) + XCoordinate(7.0). The
        // tally balances identically to the duplicate case above, but
        // the dependent row's residual cannot be driven to zero — the
        // system is inconsistent, and a balanced count must never
        // present it as fully constrained.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        for v in [5.0, 7.0] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(v),
                vec![EntityRef::Point(p)],
                ConstraintPriority::Required,
            ));
        }

        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 2, "{report:?}");
        assert_eq!(
            report.constraint_dofs_removed, 2,
            "the structural tally balances — that is the trap: {report:?}"
        );
        assert_eq!(
            report.conflicts.len(),
            1,
            concat!(
                "x cannot be both 5 and 7 — the dependent row is a ",
                "conflict, got {:?}"
            ),
            report.conflicts
        );
        assert!(
            report.redundant.is_empty(),
            "a violated dependent row is a conflict, not redundancy, got {:?}",
            report.redundant
        );
        assert!(
            !report.is_fully_constrained(),
            "a contradictory system is never fully constrained, got {:?}",
            report.status
        );
        assert_eq!(
            report.status,
            DofStatus::OverConstrained {
                conflicting_constraints: 1
            },
            "over outranks under in the fold, got {:?}",
            report.status
        );
    }

    #[test]
    fn genuinely_fully_constrained_triangle_stays_fully_constrained() {
        // CONTROL for the two REDs above: a non-degenerate triangle
        // pinned by 4 coordinate constraints + 2 distances. 6 free
        // DOF, 6 removed, and the Jacobian really is rank 6 — the
        // unconditional rank pass must confirm the count, not
        // contradict it, and both diagnosis lists must stay empty.
        //
        // The apex is deliberately OFF the a–b carrier line: a
        // colinear apex makes both distance gradients parallel, which
        // is rank-deficient at the solution even though the solution
        // is unique.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(4.0, 0.0));
        let c = sketch.add_point(Point2d::new(1.0, 3.0));
        let pin = |v, e| {
            sketch.add_constraint(Constraint::new_dimensional(
                v,
                e,
                ConstraintPriority::Required,
            ));
        };
        pin(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::XCoordinate(4.0),
            vec![EntityRef::Point(b)],
        );
        pin(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Point(b)],
        );
        pin(
            DimensionalConstraint::Distance(10.0f64.sqrt()),
            vec![EntityRef::Point(a), EntityRef::Point(c)],
        );
        pin(
            DimensionalConstraint::Distance(18.0f64.sqrt()),
            vec![EntityRef::Point(b), EntityRef::Point(c)],
        );

        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 6, "{report:?}");
        assert_eq!(report.constraint_dofs_removed, 6, "{report:?}");
        assert!(
            report.redundant.is_empty(),
            "a rank-6 system has nothing redundant, got {:?}",
            report.redundant
        );
        assert!(
            report.conflicts.is_empty(),
            "a consistent system has no conflicts, got {:?}",
            report.conflicts
        );
        assert_eq!(
            report.status,
            DofStatus::FullyConstrained,
            "the control must survive the unconditional rank pass, got {:?}",
            report.status
        );
    }

    // ── Singular configurations ────────────────────────────────
    //
    // Some geometry is uniquely determined by constraints whose
    // gradients vanish where it stands. Reporting that as
    // under-constrained would be false; reporting it as plainly
    // fully constrained would hide that a solver stepping from here
    // has no first-order restoring direction. Both facts ship.

    /// Two points 5 apart, one pinned, the other pinned in x only --
    /// with b directly right of a, so the circle about a is TANGENT to
    /// the line x=6. `b.y` is determined (only y=2 satisfies both) and
    /// the Distance row's gradient in `b.y` is exactly zero.
    fn tangent_pair_sketch() -> Sketch {
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(1.0, 2.0));
        let b = sketch.add_point(Point2d::new(6.0, 2.0));
        let mut pin = |v, e| {
            sketch.add_constraint(Constraint::new_dimensional(
                v,
                e,
                ConstraintPriority::Required,
            ));
        };
        pin(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
        );
        pin(
            DimensionalConstraint::XCoordinate(1.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::YCoordinate(2.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::XCoordinate(6.0),
            vec![EntityRef::Point(b)],
        );
        drop(pin);
        sketch
    }

    #[test]
    fn a_tangent_configuration_is_fully_constrained_and_flagged_singular() {
        let sketch = tangent_pair_sketch();
        let report = analyze_dofs(&sketch);
        assert_eq!(
            report.status,
            DofStatus::FullyConstrained,
            concat!(
                "the pair is uniquely determined \u{2014} a vanishing gradient is ",
                "not a free DOF: {:?}"
            ),
            report
        );
        assert!(
            report.redundant.is_empty(),
            "dependence is judged at generic position, got {:?}",
            report.redundant
        );
        assert!(
            report.conflicts.is_empty(),
            "the pair is satisfiable, got {:?}",
            report.conflicts
        );
        assert!(
            report.singular_configuration,
            concat!(
                "the Jacobian is rank 3 of 4 here \u{2014} that must be reported, ",
                "not swallowed: {:?}"
            ),
            report
        );
    }

    #[test]
    fn an_ordinary_fully_constrained_sketch_is_not_flagged_singular() {
        // MIRROR of the test above, same constraints, same 3-4-5
        // distance -- only b moved off the tangent point. Without this
        // pair a `singular_configuration` hard-wired to `true` would
        // pass the tangent test.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(1.0, 2.0));
        let b = sketch.add_point(Point2d::new(4.0, 6.0));
        let mut pin = |v, e| {
            sketch.add_constraint(Constraint::new_dimensional(
                v,
                e,
                ConstraintPriority::Required,
            ));
        };
        pin(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
        );
        pin(
            DimensionalConstraint::XCoordinate(1.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::YCoordinate(2.0),
            vec![EntityRef::Point(a)],
        );
        pin(
            DimensionalConstraint::XCoordinate(4.0),
            vec![EntityRef::Point(b)],
        );
        drop(pin);

        let report = analyze_dofs(&sketch);
        assert_eq!(report.status, DofStatus::FullyConstrained, "{report:?}");
        assert!(
            !report.singular_configuration,
            "a generic configuration is not singular: {report:?}"
        );
    }

    #[test]
    fn a_structurally_duplicated_constraint_stays_redundant_at_generic_position() {
        // The guard on the guard: judging dependence at generic
        // position must NOT rescue a genuine duplicate. Two identical
        // `XCoordinate` rows are dependent at every configuration, so
        // the perturbation changes nothing and the verdict stands.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        for _ in 0..2 {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(0.0),
                vec![EntityRef::Point(p)],
                ConstraintPriority::Required,
            ));
        }
        let report = analyze_dofs(&sketch);
        assert_eq!(report.redundant.len(), 1, "{report:?}");
        assert_eq!(
            report.status,
            DofStatus::UnderConstrained { dofs: 1 },
            "{report:?}"
        );
        assert!(
            !report.singular_configuration,
            concat!(
                "a duplicate is dependent everywhere \u{2014} the actual and ",
                "generic ranks agree: {:?}"
            ),
            report
        );
    }

    #[test]
    fn redundant_equations_do_not_make_a_component_under_constrained() {
        // A patterned sketch carries MORE residual rows than it has
        // parameters: every instance repeats the source's `Equal`, and
        // the web that places the instances already implies it. Those
        // spare rows are linearly dependent and genuinely redundant --
        // and the sketch is still fully constrained, because every
        // parameter is pinned by an INDEPENDENT row.
        //
        // The measure is therefore the rank DEFICIENCY (parameters
        // minus rank), not the presence of a redundant constraint. An
        // earlier cut of this gate downgraded any balanced component
        // that owned a flagged constraint, and turned this ring --
        // three quarter-arcs on a fixed hub, fully dimensioned -- into
        // `UnderConstrained{2}`.
        let sketch = fresh_sketch();
        let hub = sketch.add_point(Point2d::new(0.0, 0.0));
        if let Some(mut e) = sketch.points().get_mut(&hub) {
            e.value_mut().fix();
        } else {
            panic!("hub missing");
        }
        let e1 = sketch.add_point(Point2d::new(10.0, 0.0));
        let e2 = sketch.add_point(Point2d::new(0.0, 10.0));
        let src = sketch
            .add_arc(e1, e2, 10.0, true, false)
            .expect("source arc");
        let mut pin = |v, e| {
            sketch.add_constraint(Constraint::new_dimensional(
                v,
                e,
                ConstraintPriority::Required,
            ));
        };
        pin(
            DimensionalConstraint::XCoordinate(10.0),
            vec![EntityRef::Point(e1)],
        );
        pin(
            DimensionalConstraint::YCoordinate(0.0),
            vec![EntityRef::Point(e1)],
        );
        pin(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(e2)],
        );
        pin(
            DimensionalConstraint::YCoordinate(10.0),
            vec![EntityRef::Point(e2)],
        );
        pin(
            DimensionalConstraint::Radius(10.0),
            vec![EntityRef::Arc(src)],
        );
        drop(pin);
        super::super::sketch_ops::circular_pattern(
            &sketch,
            &[EntityRef::Arc(src)],
            &hub,
            3,
            std::f64::consts::FRAC_PI_2,
        )
        .expect("arc-source pattern");

        let report = analyze_dofs(&sketch);
        assert_eq!(
            report.total_free_dofs, report.constraint_dofs_removed,
            "the structural tally balances: {report:?}"
        );
        assert_eq!(
            report.status,
            DofStatus::FullyConstrained,
            concat!(
                "a spare equation is not a free direction \u{2014} every parameter ",
                "is pinned by an independent row: {:?}"
            ),
            report
        );
        // The fixture must actually carry dependent rows, or it proves
        // nothing. Assert that on the RANK, not on `redundant.len()`:
        // constraint ids are random uuids and the rows are scanned in
        // id order, so which constraint of a dependent set ends up
        // flagged varies between processes (a set landing on a 2-row
        // `Coincident` leaves it unflagged, since a constraint is
        // flagged only when ALL its rows are dependent). Rows-over-rank
        // is the same fact without the lottery.
        let diagnosis = build_diagnostic_solver(&sketch, sketch.all_constraints()).diagnose();
        assert!(
            diagnosis.jacobian_rows > diagnosis.jacobian_rank,
            concat!(
                "the fixture must carry dependent rows, or it proves ",
                "nothing: {:?}"
            ),
            diagnosis
        );
        assert!(
            report.conflicts.is_empty(),
            "the ring is satisfiable: {:?}",
            report.conflicts
        );
    }

    #[test]
    fn the_two_decompositions_partition_constraints_identically() {
        // `analyze_dofs` folds over the SKETCH-side components
        // (`decompose::connected_components`) and reads each one's rank
        // deficiency off a SOLVER-side block
        // (`ConstraintSolver::split_components`), matched through
        // constraint ids. The two are separate code paths over the same
        // classifiers. If they ever disagreed, a component would read a
        // neighbour's deficiency and a `FullyConstrained` verdict would
        // rest on the wrong block.
        //
        // Assert the partitions agree at scale: 20 disconnected pinned
        // pairs, a 10-point dimension chain, and one entirely
        // unconstrained point (which is a component with no
        // constraints, so it owns NO block -- the counts must account
        // for that asymmetry rather than assume 1:1).
        let sketch = fresh_sketch();
        let mut pin = |v, e| {
            sketch.add_constraint(Constraint::new_dimensional(
                v,
                e,
                ConstraintPriority::Required,
            ));
        };
        for k in 0..20 {
            let x = 100.0 * f64::from(k);
            let a = sketch.add_point(Point2d::new(x, 0.0));
            let b = sketch.add_point(Point2d::new(x + 3.0, 4.0));
            pin(
                DimensionalConstraint::Distance(5.0),
                vec![EntityRef::Point(a), EntityRef::Point(b)],
            );
            pin(
                DimensionalConstraint::XCoordinate(x),
                vec![EntityRef::Point(a)],
            );
        }
        let mut previous: Option<crate::sketch2d::Point2dId> = None;
        for k in 0..10 {
            let id = sketch.add_point(Point2d::new(-10.0 * f64::from(k), -50.0));
            if let Some(prev) = previous {
                pin(
                    DimensionalConstraint::Distance(10.0),
                    vec![EntityRef::Point(prev), EntityRef::Point(id)],
                );
            }
            pin(
                DimensionalConstraint::YCoordinate(-50.0),
                vec![EntityRef::Point(id)],
            );
            previous = Some(id);
        }
        sketch.add_point(Point2d::new(999.0, 999.0));
        drop(pin);

        let report = analyze_dofs(&sketch);
        let diagnosis = build_diagnostic_solver(&sketch, sketch.all_constraints()).diagnose();

        let constrained_components = report
            .components
            .iter()
            .filter(|c| c.constraints > 0)
            .count();
        assert_eq!(
            report.components.len(),
            constrained_components + 1,
            "exactly one component (the loose point) owns no constraint: {:?}",
            report.components
        );
        assert_eq!(
            constrained_components, diagnosis.jacobian_blocks,
            concat!(
                "every constraint-bearing sketch component must be exactly one ",
                "solver block: {} components vs {} blocks"
            ),
            constrained_components, diagnosis.jacobian_blocks
        );
        assert!(
            report.unverified_components.is_empty(),
            "every component's rank must be readable: {:?}",
            report.unverified_components
        );
        // And the whole constraint set is accounted for exactly once
        // across the blocks -- no constraint in two, none in none.
        let mut blocked: Vec<ConstraintId> = diagnosis
            .block_ranks
            .iter()
            .flat_map(|b| b.constraints.iter().copied())
            .collect();
        let total = blocked.len();
        blocked.sort_by_key(|c| c.0);
        blocked.dedup();
        assert_eq!(
            blocked.len(),
            total,
            "no constraint may appear in two blocks"
        );
        assert_eq!(
            total,
            sketch.all_constraints().len(),
            "every constraint must appear in exactly one block"
        );
    }

    // ── B-2 hardening: dragging a fixed point is rejected ──────────

    #[test]
    fn drag_rejects_fixed_point_up_front() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        if let Some(mut e) = sketch.points().get_mut(&p) {
            e.value_mut().fix();
        } else {
            panic!("p missing");
        }
        let err = solve_drag(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(1.0, 1.0)),
        )
        .expect_err("dragging a fixed point must be rejected");
        match err {
            SketchSolveError::DragEntityFixed { entity } => {
                assert_eq!(entity, EntityRef::Point(p));
            }
            other => panic!("expected DragEntityFixed, got {:?}", other),
        }
        // Position must not have moved (drag rejected before solve).
        let pos = sketch.points().get(&p).expect("p").value().position;
        assert_eq!(pos.x, 0.0);
        assert_eq!(pos.y, 0.0);
    }

    #[test]
    fn drag_preserves_entity_id_across_call() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        let _ = solve_drag(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(5.0, 5.0)),
        )
        .expect("drag");
        // Identity preservation: the id we started with still
        // resolves after the drag. Matches the body-modify
        // architecture (chamfer/fillet/mirror/shell/extrude_face
        // also emit ObjectUpdated rather than delete+create).
        assert!(
            sketch.points().contains_key(&p),
            "drag must preserve entity id"
        );
    }

    // ── C-4-b: spline registration + write-back ────────────────────

    /// Build the clamped-uniform B-spline used by the spline bridge
    /// tests: degree-2, four control points at (0,0), (1,2), (2,0),
    /// (3,2), open-uniform knot vector `[0,0,0,0.5,1,1,1]`. Mirrors
    /// the `sample_bspline_state` helper in `constraint_solver.rs`
    /// so the bridge-level tests exercise the same curve shape as
    /// the unit-level `point_on_bspline_*` tests.
    fn sample_bspline_inputs() -> (usize, Vec<Point2d>, Vec<f64>) {
        let control_points = vec![
            Point2d::new(0.0, 0.0),
            Point2d::new(1.0, 2.0),
            Point2d::new(2.0, 0.0),
            Point2d::new(3.0, 2.0),
        ];
        let knots = vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0];
        (2, control_points, knots)
    }

    #[test]
    fn bspline_registers_into_solver_not_skipped() {
        // C-4-b promotes splines from `entities_skipped` to
        // `entities_solved`. Empty constraint set → solve trivially
        // converges; the only assertion is that the spline made it
        // through the bridge.
        let sketch = fresh_sketch();
        let (degree, ctrl, knots) = sample_bspline_inputs();
        sketch
            .add_bspline(degree, ctrl, knots)
            .expect("add_bspline");
        let report = solve(&sketch).expect("solve");
        assert_eq!(report.entities_solved, 1);
        assert_eq!(report.skipped_count(), 0);
        assert!(report.entities_skipped.is_empty());
    }

    #[test]
    fn bspline_contributes_two_dofs_per_control_point() {
        // 4 CPs × 2 free coords = 8 DOFs (knots are pinned in
        // `SplineMetadata`, so only control-point coordinates move).
        // Matches `ParametricSpline2d::degrees_of_freedom` for the
        // non-rational case.
        let sketch = fresh_sketch();
        let (degree, ctrl, knots) = sample_bspline_inputs();
        sketch
            .add_bspline(degree, ctrl, knots)
            .expect("add_bspline");
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 8);
        assert_eq!(report.entities_analysed, 1);
        assert!(report.entities_skipped.is_empty());
    }

    #[test]
    fn bspline_writeback_preserves_id_and_structural_metadata() {
        // Solve a sketch carrying just a B-spline (no constraints
        // means no parameter pull — but the write-back path still
        // runs on every solve via `apply_solver_result`). After the
        // solve, the spline id, degree, and knot vector must be
        // untouched; only control-point coordinates are permitted
        // to change, and even those should be at numerical-noise
        // distance from the originals when no constraint pulls on
        // them.
        let sketch = fresh_sketch();
        let (degree, ctrl, knots) = sample_bspline_inputs();
        let id = sketch
            .add_bspline(degree, ctrl.clone(), knots.clone())
            .expect("add_bspline");
        let _ = solve(&sketch).expect("solve");
        let entry = sketch.splines().get(&id).expect("spline survives id");
        match &entry.value().spline {
            Spline2d::BSpline(bs) => {
                assert_eq!(bs.degree, degree);
                assert_eq!(bs.knots, knots);
                assert_eq!(bs.control_points.len(), ctrl.len());
                for (got, want) in bs.control_points.iter().zip(ctrl.iter()) {
                    assert!((got.x - want.x).abs() < 1e-9);
                    assert!((got.y - want.y).abs() < 1e-9);
                }
            }
            Spline2d::Nurbs(_) => panic!("BSpline must round-trip as BSpline"),
        }
    }

    #[test]
    fn dcm_plate_squares_from_sloppy_input_with_shared_variables() {
        // SKETCH-DCM A.2 acceptance. Four deliberately sloppy corners,
        // four endpoint-linked lines, H/V on the lines plus two driving
        // distances on the points, one pinned corner. Pre-A.2 the lines
        // carried PRIVATE (point, direction) geometry, so Horizontal /
        // Vertical pulled on the lines' copies while Distance pulled on
        // the points: the live run reported under-constrained with ~16
        // phantom DOFs and the "solved" sketch was incoherent. With the
        // shared-variable model the line constraints differentiate
        // against the point variables and the plate squares exactly.
        let sketch = fresh_sketch();
        let p1 = sketch.add_point(Point2d::new(0.0, 0.0));
        let p2 = sketch.add_point(Point2d::new(82.0, 3.0));
        let p3 = sketch.add_point(Point2d::new(79.0, 48.0));
        let p4 = sketch.add_point(Point2d::new(-2.0, 51.0));
        sketch
            .points()
            .get_mut(&p1)
            .expect("p1 exists")
            .value_mut()
            .fix();
        let bottom = sketch.add_line(p1, p2).expect("bottom line");
        let right = sketch.add_line(p2, p3).expect("right line");
        let top = sketch.add_line(p3, p4).expect("top line");
        let left = sketch.add_line(p4, p1).expect("left line");

        for line in [bottom, top] {
            sketch.add_constraint(Constraint::new_geometric(
                GeometricConstraint::Horizontal,
                vec![EntityRef::Line(line)],
                ConstraintPriority::High,
            ));
        }
        for line in [right, left] {
            sketch.add_constraint(Constraint::new_geometric(
                GeometricConstraint::Vertical,
                vec![EntityRef::Line(line)],
                ConstraintPriority::High,
            ));
        }
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(80.0),
            vec![EntityRef::Point(p1), EntityRef::Point(p2)],
            ConstraintPriority::High,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(50.0),
            vec![EntityRef::Point(p1), EntityRef::Point(p4)],
            ConstraintPriority::High,
        ));

        let report = solve(&sketch).expect("solve");
        assert!(
            report.converged(),
            "plate must converge, got {:?}",
            report.status
        );

        let pos = |id| sketch.points().get(&id).expect("point").value().position;
        let tol = 1e-6;
        let (q1, q2, q3, q4) = (pos(p1), pos(p2), pos(p3), pos(p4));
        assert!(
            q1.x.abs() < tol && q1.y.abs() < tol,
            "p1 pinned, got {q1:?}"
        );
        assert!(
            (q2.x - 80.0).abs() < tol && q2.y.abs() < tol,
            "p2 must square to (80, 0), got {q2:?}"
        );
        assert!(
            (q3.x - 80.0).abs() < tol && (q3.y - 50.0).abs() < tol,
            "p3 must square to (80, 50), got {q3:?}"
        );
        assert!(
            (q4.x.abs() < tol) && (q4.y - 50.0).abs() < tol,
            "p4 must square to (0, 50), got {q4:?}"
        );

        // Coherence contract: every line's stored geometry must agree
        // EXACTLY with its endpoint points after the solve (the bridge
        // sync pass is the single writer of derived-segment geometry).
        for (line_id, a, b) in [
            (bottom, q1, q2),
            (right, q2, q3),
            (top, q3, q4),
            (left, q4, q1),
        ] {
            let entry = sketch.lines().get(&line_id).expect("line exists");
            let LineGeometry::Segment(seg) = entry.value().geometry else {
                panic!("expected segment geometry");
            };
            assert!(
                seg.start.distance_to(&a) < 1e-12 && seg.end.distance_to(&b) < 1e-12,
                "line {line_id:?} geometry detached from its points: {seg:?} vs ({a:?}, {b:?})"
            );
        }
    }

    // ── RED: a mismatched constraint must not buy DOFs (Task 16) ──

    #[test]
    fn equal_rectangles_remove_two_dofs() {
        // Two free rectangles own 5 DOF each (cx, cy, w, h, rotation)
        // = 10. `Equal` on the pair equates width AND height — two
        // independent rows, and `constraint_error_count` has always
        // budgeted 2 — so 8 DOF remain. `degrees_of_freedom_removed`
        // said 1, which left the pair permanently reading 9: one
        // phantom DOF that no constraint could ever close, because the
        // constraint that closed it was only being counted once.
        let sketch = fresh_sketch();
        let a = sketch
            .add_rectangle(Point2d::new(0.0, 0.0), Point2d::new(4.0, 2.0))
            .expect("rect a");
        let b = sketch
            .add_rectangle(Point2d::new(10.0, 10.0), Point2d::new(16.0, 15.0))
            .expect("rect b");
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![EntityRef::Rectangle(a), EntityRef::Rectangle(b)],
            ConstraintPriority::Required,
        ));
        let report = analyze_dofs(&sketch);
        assert_eq!(report.total_free_dofs, 10, "two free rectangles");
        assert_eq!(
            report.constraint_dofs_removed, 2,
            "width AND height, matching the 2-row residual"
        );
        assert_eq!(report.remaining_dofs(), Some(8));
    }

    #[test]
    fn a_refused_constraint_lands_in_the_unsupported_bucket_not_the_conflicts() {
        // The Task-15 interaction, measured rather than reasoned
        // about. A fully pinned point (X and Y) plus one constraint
        // whose SHAPE the kernel does not define: the refused
        // constraint contributes a CONSTANT residual row with a zero
        // gradient, so the rank pass must see it as dependent and name
        // it a conflict — and the verdict must not read
        // `FullyConstrained` on the strength of a constraint that
        // pins nothing.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        let c = sketch
            .add_circle(Point2d::new(0.0, 0.0), 2.0)
            .expect("circle");
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(4.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        // Horizontal takes exactly one LINE. A circle has no direction.
        let bad = Constraint::new_geometric(
            GeometricConstraint::Horizontal,
            vec![EntityRef::Circle(c)],
            ConstraintPriority::Required,
        );
        let bad_id = bad.id;
        assert!(
            bad.validate_shape().is_err(),
            "the checked door refuses this shape"
        );
        // Deliberately through the UNCHECKED door: this test is about
        // what the report says when such a constraint is already in
        // the store.
        sketch.add_constraint(bad);

        let report = analyze_dofs(&sketch);
        // THE load-bearing assertion: the refused constraint bought no
        // DOF. Only the two coordinate dimensions debit.
        assert_eq!(
            report.constraint_dofs_removed, 2,
            "a refused constraint must debit nothing; only X and Y did"
        );
        assert!(
            !report.is_fully_constrained(),
            "the circle's 3 DOF are untouched: {:?}",
            report.status
        );
        // It is named, and named as what it IS. The rank pass does see
        // a dependent row (a constant residual has a zero gradient at
        // every configuration), but reporting that as a CONFLICT sends
        // the reader hunting for a contradicting partner constraint
        // that does not exist.
        assert!(
            report.unsupported.contains(&bad_id),
            "the refusal belongs in its own bucket: unsupported {:?}",
            report.unsupported
        );
        assert!(
            !report.conflicts.contains(&bad_id),
            "and NOT among the conflict witnesses: conflicts {:?}",
            report.conflicts
        );
        assert!(
            !report.redundant.contains(&bad_id),
            "nor among the safe-to-delete duplicates: redundant {:?}",
            report.redundant
        );
        // The raw rank pass still flags the row - the bucketing is
        // this function's reading of it, not a change to the pass.
        let diagnosis = diagnose_constraints(&sketch, &std::collections::HashSet::new());
        assert!(
            diagnosis.conflicts.contains(&bad_id),
            "the row IS dependent: conflicts {:?}",
            diagnosis.conflicts
        );
        assert!(
            !diagnosis.singular_configuration(),
            "a refusal is not a singular CONFIGURATION - moving the geometry \
             cannot make an undefined shape enforceable"
        );
    }

    // ── A failed solve leaves the sketch as it found it ────────────

    fn pin(sketch: &Sketch, p: crate::sketch2d::Point2dId, x: f64, y: f64) {
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(x),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(y),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
    }

    #[test]
    fn a_solve_that_cannot_hold_every_constraint_writes_nothing_back() {
        // One free point told to sit at x = 0 and at x = 10: no
        // configuration holds both. The solver's least-squares
        // compromise (x = 5) is not a solution, so the sketch must
        // keep the geometry it had, and the report must still say why.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(10.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        let report = solve(&sketch).expect("solve runs");
        assert!(
            !report.converged(),
            "a conflict cannot converge: {:?}",
            report.status
        );
        assert!(
            !report.violations.is_empty(),
            "the report names what failed"
        );
        assert!(
            !report.applied,
            "the report says the geometry was left alone"
        );
        let pos = sketch.points().get(&p).expect("p").value().position;
        assert_eq!(
            (pos.x, pos.y),
            (3.0, 4.0),
            "geometry must be bit-identical to before"
        );
    }

    #[test]
    fn a_drag_to_an_unreachable_target_still_lands_on_the_nearest_reachable_point() {
        // b is held 5 from a fixed centre a; the cursor asks for (20, 0),
        // which no configuration reaches. The drag's own pull is the
        // only thing left unmet, so the drag must still move b onto
        // the circle toward the cursor: (5, 0).
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(0.0, 5.0));
        pin(&sketch, a, 0.0, 0.0);
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(a), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        let report = solve_drag(
            &sketch,
            EntityRef::Point(b),
            DragTarget::Point(Point2d::new(20.0, 0.0)),
        )
        .expect("drag runs");
        assert!(
            report.applied,
            "the sketch's own constraints held: {:?}",
            report.violations
        );
        let pb = sketch.points().get(&b).expect("b").value().position;
        assert!(
            (pb.x - 5.0).abs() < 1e-3 && pb.y.abs() < 1e-3,
            "b should reach (5, 0), got ({}, {})",
            pb.x,
            pb.y
        );
    }

    #[test]
    fn a_conflict_in_one_group_holds_back_that_group_only() {
        // p carries a conflict; q, sharing nothing with p, is simply
        // pinned. q's group is a solution on its own and is written;
        // p's group has none and keeps its geometry exactly.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        let q = sketch.add_point(Point2d::new(7.0, 7.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(10.0),
            vec![EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        pin(&sketch, q, 1.0, 2.0);
        let report = solve(&sketch).expect("solve runs");
        assert!(!report.applied);
        let pp = sketch.points().get(&p).expect("p").value().position;
        assert_eq!(
            (pp.x, pp.y),
            (3.0, 4.0),
            "the conflicted group keeps its geometry"
        );
        let pq = sketch.points().get(&q).expect("q").value().position;
        assert!(
            (pq.x - 1.0).abs() < 1e-9 && (pq.y - 2.0).abs() < 1e-9,
            "the group that settled is written: ({}, {})",
            pq.x,
            pq.y
        );
    }

    #[test]
    fn a_solve_that_holds_every_constraint_writes_its_result_back() {
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(3.0, 4.0));
        pin(&sketch, p, 1.0, 2.0);
        let report = solve(&sketch).expect("solve runs");
        assert!(report.converged() && report.applied, "{:?}", report.status);
        let pos = sketch.points().get(&p).expect("p").value().position;
        assert!((pos.x - 1.0).abs() < 1e-9 && (pos.y - 2.0).abs() < 1e-9);
    }

    // ── Round–round tangency and point–line distance ───────────────
    // The sketch bench offered both and the kernel refused both
    // (2026-12-13 study). Now they are kernel constraints.

    fn circle_at(
        sketch: &Sketch,
        x: f64,
        y: f64,
        r: f64,
        radius_fixed: bool,
    ) -> (crate::sketch2d::Point2dId, crate::sketch2d::Circle2dId) {
        let c = sketch.add_point(Point2d::new(x, y));
        pin(sketch, c, x, y);
        let circle = sketch.add_circle_centered(c, r).expect("circle");
        if radius_fixed {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Radius(r),
                vec![EntityRef::Circle(circle)],
                ConstraintPriority::Required,
            ));
        }
        (c, circle)
    }

    fn radius_of(sketch: &Sketch, id: crate::sketch2d::Circle2dId) -> f64 {
        sketch
            .circles()
            .get(&id)
            .expect("circle")
            .value()
            .circle
            .radius
    }

    #[test]
    fn two_circles_apart_are_made_tangent_from_outside() {
        let sketch = fresh_sketch();
        let (_, a) = circle_at(&sketch, 0.0, 0.0, 2.0, true);
        let (_, b) = circle_at(&sketch, 7.0, 0.0, 1.5, false);
        sketch
            .try_add_constraint(Constraint::new_geometric(
                GeometricConstraint::Tangent,
                vec![EntityRef::Circle(a), EntityRef::Circle(b)],
                ConstraintPriority::Required,
            ))
            .expect("a circle pair is a defined tangency");
        let report = solve(&sketch).expect("solve");
        assert!(
            report.applied && report.violations.is_empty(),
            "{:?}",
            report.violations
        );
        assert!(
            (radius_of(&sketch, b) - 5.0).abs() < 1e-6,
            "touches from outside: r = {}",
            radius_of(&sketch, b)
        );
    }

    #[test]
    fn a_circle_inside_another_is_made_tangent_from_inside() {
        let sketch = fresh_sketch();
        let (_, outer) = circle_at(&sketch, 0.0, 0.0, 5.0, true);
        let (_, inner) = circle_at(&sketch, 1.5, 0.0, 1.0, false);
        sketch
            .try_add_constraint(Constraint::new_geometric(
                GeometricConstraint::Tangent,
                vec![EntityRef::Circle(outer), EntityRef::Circle(inner)],
                ConstraintPriority::Required,
            ))
            .expect("defined");
        let report = solve(&sketch).expect("solve");
        assert!(
            report.applied && report.violations.is_empty(),
            "{:?}",
            report.violations
        );
        // Inside, touching: r = 5 - 1.5.
        assert!(
            (radius_of(&sketch, inner) - 3.5).abs() < 1e-6,
            "touches from inside: r = {}",
            radius_of(&sketch, inner)
        );
    }

    #[test]
    fn a_point_is_held_at_a_distance_from_a_line_in_either_order() {
        for point_first in [true, false] {
            let sketch = fresh_sketch();
            let s0 = sketch.add_point(Point2d::new(0.0, 0.0));
            let s1 = sketch.add_point(Point2d::new(10.0, 0.0));
            pin(&sketch, s0, 0.0, 0.0);
            pin(&sketch, s1, 10.0, 0.0);
            let line = sketch.add_line(s0, s1).expect("line");
            let q = sketch.add_point(Point2d::new(3.0, 5.0));
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(3.0),
                vec![EntityRef::Point(q)],
                ConstraintPriority::Required,
            ));
            let pair = if point_first {
                vec![EntityRef::Point(q), EntityRef::Line(line)]
            } else {
                vec![EntityRef::Line(line), EntityRef::Point(q)]
            };
            sketch
                .try_add_constraint(Constraint::new_dimensional(
                    DimensionalConstraint::Distance(2.0),
                    pair,
                    ConstraintPriority::Required,
                ))
                .expect("a point and a line is a defined distance");
            let report = solve(&sketch).expect("solve");
            assert!(
                report.applied && report.violations.is_empty(),
                "{:?}",
                report.violations
            );
            let pq = sketch.points().get(&q).expect("q").value().position;
            assert!(
                (pq.y - 2.0).abs() < 1e-6,
                "2 from the line, on its side: y = {}",
                pq.y
            );
        }
    }

    #[test]
    fn a_circle_and_a_line_is_still_no_defined_distance() {
        // Centre or rim? The kernel does not guess.
        let sketch = fresh_sketch();
        let (_, c) = circle_at(&sketch, 0.0, 5.0, 1.0, true);
        let s0 = sketch.add_point(Point2d::new(0.0, 0.0));
        let s1 = sketch.add_point(Point2d::new(10.0, 0.0));
        let line = sketch.add_line(s0, s1).expect("line");
        assert!(sketch
            .try_add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(2.0),
                vec![EntityRef::Circle(c), EntityRef::Line(line)],
                ConstraintPriority::Required,
            ))
            .is_err());
    }

    // ── The solve converges in few iterations (LM, 2026-12-13) ─────
    // Iterations are a work count: a bound on them cannot flake the way
    // a wall-clock bound does.

    fn iterations_of(report: &SketchSolveReport) -> usize {
        match report.status {
            SolverStatus::Converged { iterations, .. } => iterations,
            ref other => panic!(
                "expected Converged, got {other:?}; violations {:?}",
                report.violations
            ),
        }
    }

    fn dimensioned_rectangle_started_off() -> Sketch {
        let sketch = fresh_sketch();
        let p: Vec<_> = [(0.0, 0.0), (13.0, 1.0), (12.0, 7.0), (-1.0, 6.0)]
            .iter()
            .map(|&(x, y)| sketch.add_point(Point2d::new(x, y)))
            .collect();
        let l: Vec<_> = (0..4)
            .map(|i| sketch.add_line(p[i], p[(i + 1) % 4]).expect("line"))
            .collect();
        pin(&sketch, p[0], 0.0, 0.0);
        for (i, kind) in [
            GeometricConstraint::Horizontal,
            GeometricConstraint::Vertical,
        ]
        .iter()
        .cycle()
        .take(4)
        .enumerate()
        {
            sketch.add_constraint(Constraint::new_geometric(
                *kind,
                vec![EntityRef::Line(l[i])],
                ConstraintPriority::Required,
            ));
        }
        for (a, b, d) in [(0, 1, 10.0), (1, 2, 5.0)] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(d),
                vec![EntityRef::Point(p[a]), EntityRef::Point(p[b])],
                ConstraintPriority::Required,
            ));
        }
        sketch
    }

    fn point_on_circle_started_near_centre() -> Sketch {
        let sketch = fresh_sketch();
        let c = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(0.5, 0.3));
        pin(&sketch, c, 0.0, 0.0);
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.0),
            vec![EntityRef::Point(c), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch
    }

    fn triangle_from_three_sides() -> Sketch {
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(9.0, 1.5));
        let c = sketch.add_point(Point2d::new(2.0, 6.0));
        pin(&sketch, a, 0.0, 0.0);
        let ab = sketch.add_line(a, b).expect("ab");
        sketch.add_constraint(Constraint::new_geometric(
            GeometricConstraint::Horizontal,
            vec![EntityRef::Line(ab)],
            ConstraintPriority::Required,
        ));
        for (u, v, d) in [(a, b, 12.0), (b, c, 9.0), (c, a, 7.0)] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(d),
                vec![EntityRef::Point(u), EntityRef::Point(v)],
                ConstraintPriority::Required,
            ));
        }
        sketch
    }

    fn triangle_started_nearly_flat() -> Sketch {
        // The top corner starts a hair above the base: the first full
        // Gauss-Newton step throws it far off, so it is refused and λ
        // climbs; the solve is quick only if λ comes back down.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(12.0, 0.0));
        let c = sketch.add_point(Point2d::new(6.0, 0.001));
        pin(&sketch, a, 0.0, 0.0);
        pin(&sketch, b, 12.0, 0.0);
        for (u, v, d) in [(b, c, 9.0), (c, a, 7.0)] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(d),
                vec![EntityRef::Point(u), EntityRef::Point(v)],
                ConstraintPriority::Required,
            ));
        }
        sketch
    }

    fn long_lines_at_an_angle() -> Sketch {
        // Metre-long lines: an angle's derivative is about 1/length, so
        // its rows are weak beside the distance rows. The damping must
        // shrink below their scale for the angle to close.
        let sketch = fresh_sketch();
        let o = sketch.add_point(Point2d::new(0.0, 0.0));
        let a = sketch.add_point(Point2d::new(1000.0, 0.0));
        let b = sketch.add_point(Point2d::new(900.0, 300.0));
        pin(&sketch, o, 0.0, 0.0);
        pin(&sketch, a, 1000.0, 0.0);
        let oa = sketch.add_line(o, a).expect("oa");
        let ob = sketch.add_line(o, b).expect("ob");
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(1000.0),
            vec![EntityRef::Point(o), EntityRef::Point(b)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Angle(30f64.to_radians()),
            vec![EntityRef::Line(oa), EntityRef::Line(ob)],
            ConstraintPriority::Required,
        ));
        sketch
    }

    #[test]
    fn well_posed_sketches_converge_in_few_iterations() {
        let mut taken = Vec::new();
        for (name, sketch) in [
            ("rectangle", dimensioned_rectangle_started_off()),
            ("point on circle", point_on_circle_started_near_centre()),
            ("triangle", triangle_from_three_sides()),
            ("long lines at an angle", long_lines_at_an_angle()),
            (
                "triangle started nearly flat",
                triangle_started_nearly_flat(),
            ),
        ] {
            let report = solve(&sketch).expect("solve");
            taken.push((name, iterations_of(&report)));
        }
        // A fixed half-step (the Gauss-Newton loop before LM) took
        // 36 on each here: linear convergence, halving the error per
        // iteration. LM takes nearly full steps from the start: 3, 4, 4,
        // 4 for the metre-long lines, 6 for the flat start (whose first
        // full step is refused).
        assert!(taken.iter().all(|&(_, n)| n <= 8), "iterations: {taken:?}");
    }

    #[test]
    fn a_solve_that_cannot_hold_its_constraints_never_ends_worse_than_it_started() {
        // A point asked to sit 5 from (0, 0) and 5 from (20, 0): no point
        // does. Every kept step lowers the error, so the run ends at the
        // least-squares compromise -- midway, (10, 0), error sqrt(50) --
        // and never above where it began.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(20.0, 0.0));
        let q = sketch.add_point(Point2d::new(10.0, 3.0));
        // Fixed points, not pinning constraints: only q may move, so the
        // compromise is q's alone.
        for centre in [a, b] {
            sketch
                .points()
                .get_mut(&centre)
                .expect("centre")
                .value_mut()
                .fix();
        }
        for centre in [a, b] {
            sketch.add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(5.0),
                vec![EntityRef::Point(centre), EntityRef::Point(q)],
                ConstraintPriority::Required,
            ));
        }
        let start = 2f64.sqrt() * (109f64.sqrt() - 5.0);
        let report = solve(&sketch).expect("solve runs");
        let final_error = match report.status {
            SolverStatus::NotConverged { final_error, .. } => final_error,
            ref other => panic!("cannot converge: {other:?}"),
        };
        assert!(
            final_error <= start,
            "ended at {final_error}, began at {start}"
        );
        assert!(
            (final_error - 50f64.sqrt()).abs() < 1e-6,
            "the least-squares compromise has error sqrt(50): {final_error}"
        );
    }

    #[test]
    fn a_free_point_dragged_lands_on_the_cursor_with_the_drag_preset() {
        // The cursor pull is a Low-priority row (weight 1e-3, so 1e-6 in
        // the normal equations). Damping must shrink below that scale
        // within the drag's 30 iterations, or the point creeps.
        let sketch = fresh_sketch();
        let p = sketch.add_point(Point2d::new(0.0, 0.0));
        let report = solve_drag(
            &sketch,
            EntityRef::Point(p),
            DragTarget::Point(Point2d::new(40.0, -25.0)),
        )
        .expect("drag");
        assert!(report.applied);
        // The drag held the point on the cursor to solve; the report is
        // the sketch's own, the point free again: both its freedoms.
        assert_eq!(
            report.dof.as_ref().map(|d| d.status),
            Some(DofStatus::UnderConstrained { dofs: 2 }),
            "{:?}",
            report.dof
        );
        let at = sketch.points().get(&p).expect("p").value().position;
        assert!(
            (at.x - 40.0).abs() < 1e-6 && (at.y + 25.0).abs() < 1e-6,
            "landed at ({}, {})",
            at.x,
            at.y
        );
    }

    // ── Dimension edits keep the design (fold refusal, 2026-12-13) ──

    /// A point held 4 from a fixed centre (3, -2) and dimensioned 1 from
    /// the x axis, above it. The circle reaches y = 2 at most, so any
    /// distance above 2 can only be met BELOW the axis.
    fn point_on_circle_dimensioned_from_a_line(
    ) -> (Sketch, crate::sketch2d::Point2dId, ConstraintId) {
        let sketch = fresh_sketch();
        let s0 = sketch.add_point(Point2d::new(0.0, 0.0));
        let s1 = sketch.add_point(Point2d::new(10.0, 0.0));
        let centre = sketch.add_point(Point2d::new(3.0, -2.0));
        for q in [s0, s1, centre] {
            sketch
                .points()
                .get_mut(&q)
                .expect("fixed")
                .value_mut()
                .fix();
        }
        let axis = sketch.add_line(s0, s1).expect("axis");
        let p = sketch.add_point(Point2d::new(3.0 + 7f64.sqrt(), 1.0));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(4.0),
            vec![EntityRef::Point(centre), EntityRef::Point(p)],
            ConstraintPriority::Required,
        ));
        let from_axis = sketch
            .try_add_constraint(Constraint::new_dimensional(
                DimensionalConstraint::Distance(1.0),
                vec![EntityRef::Point(p), EntityRef::Line(axis)],
                ConstraintPriority::Required,
            ))
            .expect("point-line distance");
        (sketch, p, from_axis)
    }

    fn value_of(sketch: &Sketch, id: ConstraintId) -> f64 {
        let c = sketch
            .all_constraints()
            .into_iter()
            .find(|c| c.id == id)
            .expect("constraint");
        match c.constraint_type {
            crate::sketch2d::constraints::ConstraintType::Dimensional(d) => {
                d.scalar().expect("scalar")
            }
            _ => panic!("not dimensional"),
        }
    }

    #[test]
    fn a_dimension_edit_only_the_other_side_of_a_line_could_meet_is_refused_and_changes_nothing() {
        let (sketch, p, from_axis) = point_on_circle_dimensioned_from_a_line();
        let before = sketch.points().get(&p).expect("p").value().position;
        let edit =
            edit_dimension(&sketch, &from_axis, 5.0, SolveOptions::default()).expect("edit runs");
        assert!(
            !edit.kept,
            "only below the axis holds 5: a different design"
        );
        // Only below the axis holds 5. The solve from above cannot cross
        // (the distance is unsigned: it stalls at the circle's top, 2),
        // so the edit is refused as one the design cannot meet; had a
        // solve landed below, `folded` would name `from_axis` instead.
        // Either way nothing changes.
        assert!(
            edit.folded.is_empty() || edit.folded == vec![from_axis],
            "{:?}",
            edit.folded
        );
        let after = sketch.points().get(&p).expect("p").value().position;
        assert_eq!(
            (after.x, after.y),
            (before.x, before.y),
            "geometry exactly as it was"
        );
        assert_eq!(value_of(&sketch, from_axis), 1.0, "and the value too");
    }

    #[test]
    fn a_dimension_edit_the_design_can_take_is_kept_on_its_side() {
        let (sketch, p, from_axis) = point_on_circle_dimensioned_from_a_line();
        let edit =
            edit_dimension(&sketch, &from_axis, 1.5, SolveOptions::default()).expect("edit runs");
        assert!(edit.kept && edit.folded.is_empty(), "{edit:?}");
        let at = sketch.points().get(&p).expect("p").value().position;
        assert!(
            (at.y - 1.5).abs() < 1e-9,
            "still above the axis: y = {}",
            at.y
        );
        assert_eq!(value_of(&sketch, from_axis), 1.5);
    }

    #[test]
    fn a_dimension_edit_nothing_can_meet_is_refused_and_changes_nothing() {
        // A triangle with a 10 base: sides 5.5 and 2 cannot reach.
        let sketch = fresh_sketch();
        let a = sketch.add_point(Point2d::new(0.0, 0.0));
        let b = sketch.add_point(Point2d::new(10.0, 0.0));
        for q in [a, b] {
            sketch
                .points()
                .get_mut(&q)
                .expect("fixed")
                .value_mut()
                .fix();
        }
        let c = sketch.add_point(Point2d::new(2.0, 4.0));
        let ca = sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(5.5),
            vec![EntityRef::Point(a), EntityRef::Point(c)],
            ConstraintPriority::Required,
        ));
        sketch.add_constraint(Constraint::new_dimensional(
            DimensionalConstraint::Distance(7.0),
            vec![EntityRef::Point(b), EntityRef::Point(c)],
            ConstraintPriority::Required,
        ));
        solve(&sketch).expect("solve");
        let before = sketch.points().get(&c).expect("c").value().position;
        let edit = edit_dimension(&sketch, &ca, 2.0, SolveOptions::default()).expect("edit runs");
        assert!(
            !edit.kept && edit.folded.is_empty() && !edit.report.applied,
            "{edit:?}"
        );
        let after = sketch.points().get(&c).expect("c").value().position;
        assert_eq!((after.x, after.y), (before.x, before.y));
        assert_eq!(value_of(&sketch, ca), 5.5);
    }
}
